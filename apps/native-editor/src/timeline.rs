//! Timeline widget prototype (T501, editing tools T524, waveform
//! strips T535, keyframe diamonds T602): ruler with ticks/timecodes,
//! track rows of coloured
//! clips, a playhead, click-to-seek, click-to-select, horizontal
//! drag-to-move with simple snapping, edge-drag trim, and
//! split/delete/duplicate editing, inside a bi-directional
//! [`egui::ScrollArea`] (T2246: track headers are counter-translated
//! so they stay frozen at the left edge while the ruler/track lanes
//! scroll beneath them, and rows scroll vertically).
//!
//! Rendering is painter-based only (`egui::Painter` rects/lines/text);
//! there are no extra dependencies and the pixel/second math lives in
//! small pure helpers ([`x_at_sec`], [`sec_at_x`], [`seek_from_x`],
//! [`zoom_at_cursor`]/[`zoom_at_cursor_clamped`] (T1830 cursor-anchored
//! zoom; wheel wiring is a documented follow-up on [`zoom_at_cursor`]),
//! [`zoom_to_fit_px_per_sec`] (T2105 zoom-to-fit px/sec helper) /
//! [`apply_zoom_to_fit`] (T2156 stateful apply: stores the fit zoom
//! and resets the scroll to the start),
//! [`drag_delta_sec`], [`moved_start_sec`], [`snap_start_sec`],
//! [`track_at_y`]/[`track_at_y_in_layout`]/[`track_row_top_y`],
//! [`drag_preview_track`] (T2019 drag-preview track resolution),
//! [`move_clip_to_track`] (T1740 vertical/cross-track move helpers;
//! wired into the widget drag in T2188 — see the behaviour bullet),
//! [`trim_edge_at_x`], [`trim_left_start_sec`], [`trim_right_end_sec`],
//! [`split_at_playhead`], [`freeze_frame_at`], [`delete_selected`],
//! [`duplicate_selected`], [`copy_clips_to_clipboard`]/
//! [`paste_clips_from_clipboard`]/[`ClipClipboard`] (T2195 detached
//! clip clipboard for the later app Cut/Copy/Paste wiring),
//! [`linked_indices`]/
//! [`clip_is_selection_outlined`] (T2056 selection-outline
//! predicate),
//! [`selection_range_indices`]/[`selection_range_inclusive_count`]/
//! [`clips_between_indices`] (T1900 range-selection indices) and
//! [`SelectionSet`] (T1979 multi-select state; stored on
//! [`TimelineState::selection_set`] and wired into clip clicks
//! since T2047 — see [`SelectionSet`]),
//! [`clear_clip_selection`]/[`has_multi_selection`] (T2077
//! clear/query helpers over that selection),
//! [`selection_anchor`]/[`single_selection`] (T2119
//! primary/anchor and single-selection query helpers),
//! [`ripple_delete_at`], [`ripple_delete_selected`], [`ripple_trim_clip`],
//! [`roll_edit`], [`slide_clip`], [`slip_clip`]/[`SlipState`],
//! [`keyboard_nudge_delta_sec`], [`keyboard_alt_nudge_delta_sec`],
//! [`cycled_selection`]/[`keyboard_selection_cycle_target`],
//! [`cycled_selection_temporal`]/[`selection_temporal_index`]/
//! [`keyboard_selection_cycle_target_temporal`],
//! [`snap_toggle_requested`], [`nudged_start_sec`],
//! [`nudge_selected_by_keyboard`],
//! [`TimelineTool`]/[`blade_split_time_at`]/
//! [`blade_split_time_at_with_epsilon`]/[`blade_edge_epsilon_sec`]/
//! [`blade_toggle_requested`]/[`tool_after_blade_key`]/
//! [`tool_after_escape_key`] (blade tool, MIGRATION 3.4.3) and
//! [`header_button_style`]/[`HeaderButtonKind`]/
//! [`tool_header_button_style`]/[`toggle_header_button_style`]
//! (T2695 header tool-radio vs toggle style descriptors),
//! [`find_clips`]/[`FindState`],
//! [`format_timecode`], [`choose_tick_step_sec`],
//! [`ruler_label_step_sec`], [`visible_time_range`],
//! [`intersects_viewport`], [`clip_interaction_needed`],
//! [`first_tick_at_or_after`], [`marker_x`],
//! [`marker_x_positions`], [`marker_hover_text`],
//! [`beat_marker_time_sec`]/[`beat_marker_x`]/
//! [`beat_marker_tick_points`]/[`beat_marker_paint_color`] (T2626
//! beat-marker ruler ticks),
//! [`clip_tooltip_text`], [`truncate_clip_label`],
//! [`peaks_for_clip_range`], [`peak_bar_rects`], [`for_each_peak_bar_rect`],
//! [`cell_rects`], [`for_each_cell_rect`], [`keyframe_diamond_points`],
//! [`for_each_keyframe_diamond`],
//! [`TimelineClip::effective_end`]/[`TimelineClip::speed_badge`])
//! that are unit-tested without a `Context`.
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
//! dragging, `moved_clip`/`trimmed_clip` on release; a discrete
//! keyboard nudge sets `preview_move` and `moved_clip` together in
//! the same frame — see the editing-keys bullet below) without
//! mutating the clips; it still paints the dragged clip at its preview position,
//! so a readonly caller only has to apply the reported range to see
//! persistent movement. Length-changing edits (split/delete/duplicate)
//! cannot be applied to a slice: use [`timeline_ui_vec`], which takes
//! `&mut Vec<TimelineClip>`, applies moves/trims live, and applies any
//! requested split/delete/duplicate through the pure helpers, reporting
//! the affected index in the outcome. Linked selection (T615): clips
//! sharing a non-empty [`TimelineClip::group_id`] select together when
//! [`TimelineState::linked_selection`] is on (the default) — see
//! [`linked_indices`]. The slice/readonly variants still
//! detect the editing keys and report them as
//! `delete_requested`/`ripple_delete_requested`/`duplicate_requested`/
//! `split_requested` for the caller to apply with [`delete_selected`]/
//! [`ripple_delete_selected`]/[`duplicate_selected`]/
//! [`split_at_playhead`].
//!
//! # Behaviour / limitations (prototype scope)
//!
//! - Ruler: minor ticks every second while zoomed in enough
//!   (`px_per_sec >= 10`), major ticks + `MM:SS`/`HH:MM:SS` labels at an
//!   adaptive label step ([`ruler_label_step_sec`], via the `f32`
//!   wrapper [`choose_tick_step_sec`]; T2395) so labels stay at least
//!   48px apart and readable when zoomed out. Clicking or dragging on
//!   the ruler seeks.
//!   Markers (T601) in [`TimelineState::markers`] paint as diamonds
//!   on the ruler at their times ([`marker_x`]); hovering a
//!   diamond's ruler column shows its label ([`marker_hover_text`])
//!   via the hover response. Markers past the painted timeline end
//!   are skipped.
//! - Clips (T2399/T2446): painted labels appear from
//!   [`CLIP_LABEL_MIN_WIDTH_PX`] (24px) wide, truncated with `…` to
//!   fit via [`truncate_clip_label`] (was a `> 44.0`px gate that
//!   left low-zoom clips anonymous bars), and hovering a clip shows
//!   [`clip_tooltip_text`] (its painted
//!   [`TimelineClip::display_label`], duration, and 1-based track)
//!   via the clip interact response, so clips below the painted
//!   gate are still identifiable at low zoom.
//! - Transition spans (T2329): `(start_sec, end_sec, track)` entries
//!   in [`TimelineState::transition_spans`] paint as translucent
//!   amber overlays (with edge lines at both ends) on their track
//!   rows, after the clips and before the playhead (see
//!   [`transition_span_rect`]). The caller derives the spans, e.g.
//!   via `crate::transitions::transition_window_at_cut` per each
//!   stored cut's alignment (centred
//!   `[cut - duration / 2, cut + duration / 2]` for Center cuts,
//!   `[cut, cut + duration]` for Start, `[cut - duration, cut]`
//!   for End — T2413); empty (the default) paints nothing. The
//!   movable span edges are also draggable handles (T2507, MIGRATION
//!   3.6.4): grips of [`TRANSITION_HANDLE_W_PX`] at the span's
//!   left/right ends (see [`transition_handle_rects`]) — both edges
//!   for Center cuts, only the right edge for Start and only the
//!   left for End, mirroring the pinned side of the aligned window.
//!   The cut/alignment a span belongs to is resolved timeline-locally
//!   from the neighbouring clip pair on its track (see
//!   [`resolve_transition_span`]); dragging a grip reports the new
//!   duration live as [`TimelineOutcome::preview_transition_duration`]
//!   and on release as
//!   [`TimelineOutcome::transition_duration_changed`] (the caller
//!   applies it — this widget owns no transition cuts), clamped by
//!   [`transition_duration_at_handle`].
//! - Clip fades (T2623, MIGRATION 3.4.12 remainder):
//!   [`TimelineClip::fade_in_sec`] / [`TimelineClip::fade_out_sec`]
//!   (the mirror of `model::ClipFade`, seeded/applied by the caller —
//!   see the apply snippet below) paint as an envelope overlay over
//!   the clip fill/peaks (see [`fade_envelope_points`]: the
//!   piecewise-linear minimum of the two ramps, web
//!   `AudioClipFade`/`getClipFadeEnvelopePoints` semantics minus
//!   origin/transition ramps), and the clip's top corners carry
//!   draggable grips ([`FADE_HANDLE_W_PX`] × [`FADE_HANDLE_H_PX`],
//!   see [`fade_handle_rects`]) — a native affordance following the
//!   T2507 transition-grip precedent (web has no fade drag handles;
//!   its inspector sliders cap each side at `clip.duration / 2`,
//!   which is also this drag's clamp — see
//!   [`fade_duration_at_handle`]). Dragging a grip reports the pair
//!   live as [`TimelineOutcome::preview_fade_changed`] and on release
//!   as [`TimelineOutcome::fade_duration_changed`]; the mutating
//!   variants apply both to the mirror fields (like a trim) while
//!   `timeline_ui_readonly` only reports. Only the top corner band
//!   fade-drags — the full-height trim zones below it are unchanged.
//!   STOP-report (app.rs apply, deliberately not done here — this
//!   widget owns no model clips): (1) seed at the mirror rebuild
//!   (`app.rs` `TimelineClip::new(..).with_keyframes(..)
//!   .with_speed_rate(..)` chain): add
//!   `.with_fades(clip.fade.as_ref().map_or(0.0, |f| f.fade_in as f32),
//!   clip.fade.as_ref().map_or(0.0, |f| f.fade_out as f32))` —
//!   `origin` is not mirrored (a native drag always writes
//!   clip-local durations). (2) apply beside the trim block, on
//!   `outcome.fade_duration_changed` only (never the preview): resolve
//!   `clip_media[changed.clip_index].model_clip_id`, find that clip in
//!   `project_file.project.timeline.tracks`, and write
//!   `clip.fade = Some(model::ClipFade { fade_in: changed
//!   .new_fade_in_sec as f64, fade_out: changed.new_fade_out_sec as
//!   f64, origin: <existing origin with `fade_in` set `Some(false)` if
//!   the in value changed, likewise `fade_out`; `None` when both are
//!   `Some(false)`>, extra: <existing extra or default> })` — the web
//!   `audio/setFade` executor's origin rule — then `mark_dirty()`.
//!   The mirror fields are already applied by `timeline_ui`, so the
//!   app must not re-write them from the outcome.
//! - Clip gain line (T2708, MIGRATION 3.4.12 remainder; native slice
//!   of web `ClipGainLine.tsx`): [`TimelineClip::volume`] (the linear
//!   clip gain, mirror of `model::Clip.volume` — seeded/applied by
//!   the caller, see the STOP-report below) paints as a horizontal
//!   line across the clip body (see [`clip_gain_line_points`]) on the
//!   web's dB scale: unity (`1.0` = 0 dB) sits 40% down the body,
//!   +12 dB at the top and −60 dB at the bottom with a logarithmic
//!   knee below unity (web `clip-gain-geometry.ts` `dbToFraction` /
//!   `packages/core` `volumeToDb`/`dbToVolume`; *not* a linear
//!   `gain / 4` fraction — see [`clip_gain_line_y`]). Dragging the
//!   line vertically (hit band ±[`GAIN_LINE_HIT_BAND_PX`], see
//!   [`clip_gain_line_hit_test`]) reports the gain live as
//!   [`TimelineOutcome::preview_gain_changed`] and on release as
//!   [`TimelineOutcome::gain_changed`]; the mutating variants apply
//!   both to the mirror field (like a trim) while
//!   `timeline_ui_readonly` only reports. Only the line band
//!   gain-drags — the rest of the clip body still moves/trims.
//!   Divergences from web (documented, deliberate for this slice):
//!   the web line is the clip's volume-*automation* curve (points +
//!   segment drags committing `audio/addAutomation` via
//!   `clip-gain-edit.ts`), painted only on audio clips on tracks
//!   whose gain line is toggled visible; this slice edits the scalar
//!   `clip.volume` and paints on every mirror clip (the mirror
//!   carries no clip kind). STOP-report (app.rs apply, deliberately
//!   not done here — this widget owns no model clips): (1) seed at
//!   the mirror rebuild beside `.with_fades(..)`: add
//!   `.with_volume(clip.volume as f32)` — `with_volume` clamps to
//!   `0..=4` (the web automation ceiling; the model field itself is
//!   only non-finite-sanitized at load, see `model::Clip::volume`).
//!   (2) apply beside the fade block, on
//!   `outcome.gain_changed` only (never the preview): resolve
//!   `clip_media[changed.clip_index].model_clip_id`, find that clip
//!   in `project_file.project.timeline.tracks`, and write
//!   `clip.volume = changed.new_volume as f64`, then `mark_dirty()`.
//!   The mirror field is already applied by `timeline_ui`, so the
//!   app must not re-write it from the outcome.
//! - Peer playheads (T2383, struct form T2581): [`PeerPlayhead`]
//!   entries in [`TimelineState::peer_playheads`] paint as a 1.5px
//!   coloured line down the track rows (below the ruler) plus a
//!   playhead-sized triangle on the ruler, after the
//!   clips/transition spans and before the overview/headers and the
//!   local playhead (which still paints last). A peer's explicit
//!   `color_rgb` wins; otherwise colour is a deterministic label
//!   hash into [`PEER_PLAYHEAD_COLORS`] (see [`peer_color_index`]).
//!   A non-empty label paints as a small name flag at the top of
//!   its line, truncated to [`PEER_PLAYHEAD_FLAG_MAX_CHARS`] chars
//!   and to the canvas edge (see [`peer_playhead_flag_text`] /
//!   [`peer_playhead_flag_rect`]). The caller feeds the whole vec
//!   each frame (see [`TimelineState::feed_peer_playheads`] /
//!   [`TimelineState::feed_peer_playhead_snapshot`]); empty (the
//!   default) paints nothing.
//! - Beat markers (T2626, MIGRATION 3.4.12 remainder):
//!   [`crate::markers::BeatMarker`] entries (the persistence carrier
//!   `model::TimelineBeatMarker`: `time`/`strength`/`index`/
//!   `is_downbeat`, stored on `Timeline.beat_markers`) in
//!   [`TimelineState::beat_markers`] paint as small subtle triangles
//!   on the ruler baseline at their times ([`beat_marker_x`] /
//!   [`beat_marker_tick_points`]); downbeats paint a larger triangle
//!   plus a dot at its apex, on the stronger step of the web
//!   `BeatMarkerOverlay` orange ramp ([`beat_marker_paint_color`]).
//!   The carrier is typed and populated today — by manual beats (the
//!   markers panel's beat section, T2100), by loaded projects, and by
//!   [`crate::markers::beats_from_times`] grids — but there is NO
//!   native beat-detection engine yet (`Timeline::beat_analysis` is
//!   still an unported `Option<Value>`; cf. web
//!   `BeatDetectionEngine`/`beat-sync-bridge`), and the app.rs feed
//!   of `project.timeline.beat_markers` into this state is NOT wired
//!   yet (the one-line site is documented on
//!   [`TimelineState::beat_markers`]). Empty (the default) paints
//!   nothing. Divergence from web: the web overlay paints full-height
//!   lines down the timeline; this slice paints ruler ticks only
//!   (strength/index are carried but not painted — web's overlay
//!   likewise keys only on time/downbeat).
//! - Track automation lanes (T2635, MIGRATION 3.4.12 remainder;
//!   native slice of web `TrackAutomationLanes.tsx`):
//!   [`TimelineAutomationLane`] entries in
//!   [`TimelineState::automation_lanes`] for tracks in
//!   [`TimelineState::automation_expanded`] paint as a lane strip at
//!   the bottom of their track row — the lane line plus one disc per
//!   point (see [`automation_lane_line_points`] /
//!   [`automation_point_pos`]) — for [`AutomationLaneKind::Volume`]
//!   (model absolute linear gain `0..=4`, rest `1.0`) and
//!   [`AutomationLaneKind::Pan`] (`-1..=1`, rest `0.0`) alike. Rows
//!   keep their uniform [`TRACK_HEIGHT`] pitch (the strip overlays
//!   the row; the web inserts lane rows — a documented divergence,
//!   and at most one kind per track should be expanded at a time
//!   since both kinds share the strip). Points drag (time+value,
//!   clamped — see [`automation_point_at_pointer`]), a click on the
//!   strip adds a point, and `Alt`-click / right-click on a point
//!   deletes it, all gated on an unlocked track and reported as
//!   preview/final intents mirroring the trim pair
//!   ([`TimelineOutcome::preview_automation_point_changed`] /
//!   [`TimelineOutcome::automation_point_changed`] /
//!   [`TimelineOutcome::automation_point_removed`]); this widget
//!   never writes the points itself. Honest wiring status (T2635):
//!   the carriers are real today (model `Track.automation`, fed via
//!   [`TimelineState::feed_automation_lanes_from_model`]; the
//!   mixer-side dB-offset lanes + list editor exist in
//!   `crate::mixer`), but app.rs does not feed or apply this field
//!   yet, and neither export nor the mixdown extractor reads
//!   automation lanes at all — see the field docs on
//!   [`TimelineState::automation_lanes`]. Empty/collapsed (the
//!   default) paints and interacts exactly as before T2635.
//! - Viewport culling (painting since PERF-AUDIT-T742 §1, clip
//!   interaction since T1210/INTERACTION-CULL-DESIGN Option A):
//!   ticks, markers and clips outside the visible time range
//!   ([`visible_time_range`]) are not formed/painted each frame, and
//!   fully-offscreen clips are not given a `ui.interact`/
//!   `context_menu` either ([`clip_interaction_needed`]) — except a
//!   clip being dragged, the selected clip while its context menu
//!   is open, or the egui-focused clip (decision D1(ii); see the
//!   predicate's docs for the focus cascades). Edge-touching items
//!   still paint/interact (inclusive bounds, see
//!   [`intersects_viewport`]), and the playhead still paints
//!   (clipped by the painter when off-screen).
//! - Clips are painted per track row (`clip.track`, rows derived from
//!   the slice, at least one row). Clicking selects (white outline;
//!   `Ctrl`/`Cmd` toggles and `Shift` extends in
//!   [`TimelineState::selection_set`], exact modifiers — see the
//!   range/multi-select bullet below);
//!   dragging the body moves horizontally and, since T2188, across
//!   track rows: the `DragMode::Move` arm resolves a preview track
//!   per frame via [`drag_preview_track`] (T2019 `None`-fallback),
//!   the preview paints on that row, and [`ClipMove`] carries the
//!   track on preview/drop. Same-track moves still permit overlap;
//!   a cross-track drop applies via [`apply_clip_move`]/
//!   [`move_clip_to_track`] (T1740/T2061) and is rejected untouched
//!   when it would overlap a clip already on the target track.
//!   While dragging within
//!   [`TRIM_EDGE_PX`] of the left/right edge
//!   trims that edge (minimum [`MIN_CLIP_DURATION_SEC`], clamped to the
//!   neighbouring clip on the same track). Clips on a track locked
//!   via its header Lock button (T1767, [`can_edit_track`]) start no
//!   drag/trim and no blade split, and `Delete`/`Shift+Delete` (key
//!   or [`delete_selected`]/[`ripple_delete_selected`]) leave them
//!   untouched; click-selection still works. `Delete` deletes the
//!   selection, `Shift+Delete` ripple-deletes it (closing the gap),
//!   `Ctrl`/`Cmd+D` duplicates it and `Ctrl`/`Cmd+B` splits at the
//!   playhead, each only while the timeline is hovered or any
//!   timeline widget (canvas, a clip, the ruler, a track header) is
//!   focused ([`timeline_keys_allowed`]) and no *text edit* has
//!   focus ([`focused_widget_is_text_edit`]; egui's
//!   `wants_keyboard_input` is any-focus, not text-only, so it must
//!   not be passed as that gate). `Delete`/`Shift+Delete` are
//!   additionally scoped to the canvas itself — hovered or focused
//!   ([`timeline_delete_allowed`]) — so a clip/header/ruler holding
//!   focus cannot double-fire a delete the keyframes panel also
//!   answers (T2275, audit P1 #4). Modifiers are
//!   exact (T749): `Alt`/`Ctrl`/`Cmd`+`Delete`, and `Shift`/`Alt` on
//!   the `Ctrl`/`Cmd+D`/`B` chords, are no-ops rather than falling
//!   through to the plain actions. Keyboard move (T900, A11Y P1#2;
//!   Alt rewire T1044, KEYBOARD-OPS-DESIGN Phase 1):
//!   `Alt+Left`/`Right` nudges the selected clip by one frame
//!   (`1/fps`, fps sanitized with a 30 fps fallback; the widget has no
//!   fps field yet, so it passes [`crate::transport::DEFAULT_FPS`])
//!   and `Alt+Shift+Left`/`Right` by one second (see
//!   [`keyboard_alt_nudge_delta_sec`]). The Alt path is tried first
//!   when `Alt` is held: transport never consumes Alt chords, so it
//!   reaches the widget whether the canvas itself is focused/hovered
//!   or a clip/ruler/header is. Without `Alt`, the original T900 rows
//!   still apply (see [`keyboard_nudge_delta_sec`]): plain
//!   `Left`/`Right` by one frame, `Shift+Left`/`Right` by one second
//!   (transport-seek parity) — those reach the widget only when
//!   transport yields them (T962: a non-canvas timeline widget holds
//!   focus). `Ctrl`/`Cmd` with either arrow is a no-op on both paths.
//!   Selection cycling (Phase 1; temporal order T1067): plain
//!   `[`/`]` select the previous/next clip in temporal order
//!   (`start_sec`, then slice index), clamped at the temporally
//!   first/last clip (no wrap; from no selection `]` selects the
//!   temporally first clip and `[` the temporally last — see
//!   [`cycled_selection_temporal`] / [`selection_temporal_index`] /
//!   [`keyboard_selection_cycle_target_temporal`]; the older
//!   slice-index [`cycled_selection`] helper is retained); the new selection is
//!   written to [`TimelineState::selected`] like a click-select, so
//!   `outcome.selected`/`selection_changed` report it the same frame.
//!   Plain `N` toggles [`TimelineState::snap_enabled`] (see
//!   [`snap_toggle_requested`]); `Shift+N`/`Alt+N`/`Ctrl`/`Cmd+N` are
//!   no-ops (exact modifiers — `Shift+N` is reserved for the deferred
//!   roll tool mode). Held-key repeats never re-toggle `N`/`B`/`Esc`
//!   (T2275: the widget feeds only non-repeat presses to those
//!   toggles — see [`key_pressed_non_repeat`]). Blade tool (MIGRATION 3.4.3 PARTIAL): plain `B`
//!   toggles [`TimelineState::tool`] between [`TimelineTool::Select`]
//!   and [`TimelineTool::Blade`] and plain `Esc` returns to `Select`
//!   (exact modifiers, mirroring the selection-cycling rows above;
//!   `Ctrl`/`Cmd+B` split-at-playhead is unchanged and disjoint), and
//!   in `Blade` mode a primary click on a clip splits that clip at the
//!   click time instead of starting a move/trim drag (see
//!   [`blade_split_time_at`]; clicks within the snap epsilon of an
//!   edge are a no-op). Other tool modes (`R`/`Y`/`U` …) are the
//!   stateful mode system of Phase 3 and are intentionally not bound
//!   here. A
//!   nudge is discrete (no drag), so
//!   it reports the same [`ClipMove`] as both `preview_move` and
//!   `moved_clip` in one frame: the slice/`Vec` variants apply it once
//!   via `apply_move_and_trim` (idempotent), readonly callers apply
//!   `moved_clip`, and callers that build undo from `moved_clip`
//!   (as `app.rs` does for drag ends) see the nudge the same frame.
//! - Linked selection (T615): when [`TimelineState::linked_selection`]
//!   is on (the default), every clip sharing the selected clip's
//!   non-empty `group_id` (see [`TimelineClip::with_group_id`]) is
//!   highlighted alongside it, across tracks ([`linked_indices`]).
//!   Drags/trims and the delete/duplicate keys still act on the single
//!   primary selected clip; callers wanting multi-clip edits apply
//!   [`TimelineState::linked_indices`] themselves.
//! - Header tool/toggle distinction (T2695, T2632 N6): the app-owned
//!   panel header paints Select/Blade as a radio group and
//!   Snap/Linked as independent toggles; [`header_button_style`]
//!   gives each state a distinct descriptor — the active tool keeps
//!   the filled accent, an on toggle gets accent text plus an
//!   underline indicator with no rest fill (soft fill only on
//!   hover) — so tools and toggles never paint as identical blue
//!   states. This widget paints no header buttons itself (see
//!   [`TimelineTool`]); hit areas and click behaviour are the
//!   caller's and are unchanged by the descriptor.
//! - Range selection (T1900) and multi-select state (T1979,
//!   wired into the widget T2047): the pure
//!   [`selection_range_indices`] /
//!   [`selection_range_inclusive_count`] / [`clips_between_indices`]
//!   helpers compute the inclusive slice-index range between an
//!   anchor and a target clip (order-independent), clamped to the
//!   clips slice in the clip-aware variant, and [`SelectionSet`]
//!   stores a multi-selection of slice indices
//!   (`select`/`toggle`/`extend_range`/`retain_within`).
//!   [`TimelineState::selection_set`] now holds that set alongside
//!   the single primary [`TimelineState::selected`]
//!   `Option<usize>` (UNCHANGED as the primary/anchor index and
//!   outcome source): a plain primary clip click selects only
//!   ([`TimelineState::select_clip_only`]), a `Ctrl`/`Cmd`-only
//!   click toggles ([`TimelineState::toggle_clip_selection`]), and
//!   a `Shift`-only click extends the range from the primary
//!   ([`TimelineState::extend_selection_to`]) — exact modifiers
//!   like the blade/snap key helpers, with any other chord
//!   (e.g. `Alt`, `Ctrl`/`Cmd`+`Shift`) falling back to the plain
//!   single-select it was before. Only the click branch is wired:
//!   drag-start, secondary-click and keyboard-cycling selection
//!   still single-select via [`TimelineState::select_clip`]
//!   (which now also resets the set, keeping the two in sync).
//!   The set is pruned with `retain_within(clips.len())` at the
//!   readonly frame start and, in [`timeline_ui_vec`], after the
//!   reported edits have been applied to the `Vec` (it drops
//!   out-of-range indices only; it does not renumber middle
//!   insert/delete shifts). Painting outlines the primary
//!   `selected`, its linked group, and every `selection_set`
//!   member (outline only — see [`clip_is_selection_outlined`],
//!   T2056; no dimming of the rest), and drags/trims and
//!   delete/duplicate still act on the single primary clip —
//!   multi-clip edits remain a follow-up (see [`SelectionSet`]).
//! - Track headers (T616, Automation T2707) paint in a left gutter
//!   ([`TRACK_HEADER_WIDTH`] wide; time zero starts to its right):
//!   per track row the header name (custom
//!   [`TimelineState::track_names`] entry or the `Track N` fallback)
//!   plus M/S/Lock/Eye/Auto mini buttons whose active state follows
//!   [`TimelineState::track_header_button_active`]. Clicking a button
//!   applies its `toggle_track_*` toggle and reports it as
//!   [`TimelineOutcome::header_toggled`]; the Auto button instead
//!   toggles [`TimelineState::automation_expanded`] for its track
//!   (gated on no clip/transition/fade/automation-point drag in
//!   progress, mirroring the T2640 toolbar-chip gate) and still
//!   reports `header_toggled`; clips on a hidden (Eye off) track
//!   paint dimmed. A secondary click on a clip selects it
//!   (linked-aware) and opens its context menu (T617,
//!   [`ClipContextAction::ALL`]); a chosen item sets the matching
//!   outcome request flag via [`apply_clip_context_action`].
//! - An empty timeline (no clips, T2222) paints a centred muted
//!   hint in the track-row area ([`empty_timeline_hint`]) instead of
//!   a blank void under the ruler; the track-header mini buttons
//!   also carry full-word hover tooltips
//!   ([`TrackHeaderButton::tooltip`]).
//! - A clip with `peaks: Some(..)` (see `TimelineClip::peaks`) also
//!   paints a waveform strip: dark mini-bars of the precomputed peaks
//!   stretched across the clip rect, on top of the clip fill and under
//!   the label/selection outline. This is an approximation — peaks are
//!   computed once for the whole clip, so trims/scrolling do not crop
//!   them (see [`peaks_for_clip_range`]).
//! - A clip with `thumb: Some(..)` (see `TimelineClip::thumb`) also
//!   paints a filmstrip (T612): the one stored texture repeated across
//!   segment cells ([`cell_rects`], about [`THUMB_CELL_WIDTH_PX`] each)
//!   over the clip fill and under the waveform bars/label. The clip
//!   stores only the texture id; the caller keeps the owning
//!   `TextureHandle` alive (see the `thumb` field).
//! - A clip with a non-empty `keyframe_secs` (see
//!   `TimelineClip::with_keyframes`) also paints a small diamond per
//!   keyframe along the bottom edge of the clip rect (T602, see
//!   [`keyframe_diamond_points`]), on top of the fill/waveform and
//!   under the selection outline.
//!   Times are clip-local seconds (`0.0` = clip start); non-finite or
//!   out-of-range times paint nothing, and during a trim preview the
//!   diamonds stretch with the painted rect like the peaks above.
//! - A clip whose `speed_rate` is not `1.0` (see
//!   [`TimelineClip::with_speed_rate`]) paints a `×2.0`-style badge
//!   after its label ([`TimelineClip::display_label`]); the rate is
//!   clamped to `0.1..=4.0` by `crate::speed::clamp_rate`.
//!   [`TimelineClip::effective_end`] is the rate-aware end-time math
//!   (`start + duration / rate`, as in `crate::speed`), used by
//!   [`effective_duration_sec`] for the total length; painting and
//!   trim/split duration math still use the raw `duration_sec` span
//!   (prototype limitation, as with peaks above).
//! - Snapping is intentionally simple: while dragging (and
//!   [`TimelineState::snap_enabled`] is on, the default), the clip's
//!   start edge snaps to time 0, to the playhead, or to the end of the
//!   timeline, and its end edge snaps to the playhead, within
//!   [`SNAP_THRESHOLD_PX`] worth of seconds ([`snap_start_sec`]). With
//!   snapping disabled the drag passes a zero threshold, so only
//!   clamping applies.
//! - Scrolling is a both-axis [`egui::ScrollArea`] (T2246): ruler
//!   and track lanes scroll horizontally *and* vertically together,
//!   so rows beyond the panel height are reachable (the ruler
//!   scrolls away vertically with the rows — it is not pinned). The
//!   track-header gutter is counter-translated by the horizontal
//!   offset egui applies at `begin` (see
//!   [`frozen_header_scroll_offset_px`]), so headers stay frozen at
//!   the viewport's left edge and scroll only vertically, with their
//!   rows. Content width is `effective_duration * px_per_sec`, but
//!   at least the viewport width so a short timeline still fills the
//!   panel; ruler *ticks* stay bounded by the real duration (see
//!   [`ruler_tick_end_sec`]). The horizontal offset is plumbed
//!   through [`TimelineState`] (T944): [`TimelineState::scroll_x_px`]
//!   captures the offset egui ended the last frame with, and
//!   [`TimelineState::request_scroll_x`] queues a pending offset
//!   (see [`clamp_scroll_x`]) that the widget applies on the next
//!   frame — the app-side feed that drives it (e.g. follow-playhead)
//!   is a follow-up. There is deliberately no stored vertical
//!   offset: headers share the rows' content coordinates, so egui's
//!   own persisted vertical state keeps them aligned with no
//!   counter-offset needed.
//! - One timeline instance per window: egui ids for the ruler/clips are
//!   fixed strings, which is fine for a single bottom panel.

use egui::{
    Align2, Color32, CursorIcon, FontId, Id, Key, Pos2, Rect, Rounding, Sense, Shape, Stroke,
    TextureId, Ui, Vec2, Visuals,
};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use crate::mixer::TrackMixerState;

/// Default zoom: pixels per second of timeline time.
pub const DEFAULT_PX_PER_SEC: f32 = 80.0;
/// Smallest zoom kept by [`sanitize_px_per_sec`].
pub const MIN_PX_PER_SEC: f32 = 1.0;
/// Largest zoom kept by [`sanitize_px_per_sec`].
pub const MAX_PX_PER_SEC: f32 = 1000.0;
/// Height of the ruler strip at the top of the widget, in points.
pub const RULER_HEIGHT: f32 = 28.0;
/// Height of the waveform overview strip above the ruler, in points
/// (T1487): the ruler and track rows paint below it (see
/// [`overview_strip_rect`] and [`timeline_content_height`]).
pub const OVERVIEW_HEIGHT: f32 = 28.0;
/// Height of one track row, in points.
pub const TRACK_HEIGHT: f32 = 36.0;
/// Vertical gap between track rows (and around the row block), in points.
pub const TRACK_GAP: f32 = 4.0;
/// Drag-snapping threshold, in pixels (converted to seconds per zoom).
pub const SNAP_THRESHOLD_PX: f32 = 8.0;
/// Default blade edge epsilon in seconds (MIGRATION 3.4.3): the snap
/// threshold ([`SNAP_THRESHOLD_PX`]) worth of seconds at the default
/// zoom ([`DEFAULT_PX_PER_SEC`]), i.e. `0.1`s. [`blade_split_time_at`]
/// rejects clicks within this distance of either clip edge; the widget
/// recomputes it per zoom via [`blade_edge_epsilon_sec`].
pub const BLADE_EDGE_EPSILON_SEC: f64 = (SNAP_THRESHOLD_PX / DEFAULT_PX_PER_SEC) as f64;
/// Width of the left/right trim grab zones at a clip's edges, in points.
pub const TRIM_EDGE_PX: f32 = 6.0;
/// Width of the draggable grip at each movable edge of a painted
/// transition span, in points (T2507): the handle rects
/// [`transition_handle_rects`] returns sit inside the span rect at
/// its left/right ends. Wider than [`TRIM_EDGE_PX`] because a span
/// edge is a thin line over a clip body, so its grab zone needs the
/// extra room to win the pointer over the clip trim/move zones
/// underneath it.
pub const TRANSITION_HANDLE_W_PX: f32 = 8.0;
/// Shortest duration a trim can produce, in seconds. Clips already
/// shorter than this keep their current duration as the floor, so a
/// trim never shrinks them further (see [`trim_left_start_sec`]).
pub const MIN_CLIP_DURATION_SEC: f32 = 0.1;
/// Width of the left track-header gutter, in points. The gutter holds
/// one header per track row (name + M/S/Lock/Eye/Auto mini buttons,
/// see [`track_header_button_rect`]); the ruler/track area to its
/// right starts at time zero. Width budget (T2707): five buttons now
/// share the unchanged frozen width — `176 - 2*6` padding `- 4*4`
/// gaps leaves `148` points, i.e. `29.6` points per button (down from
/// `38` with four buttons: `176 - 12 - 3*4 = 152`); padding and gaps
/// are unchanged and the row still ends exactly at the gutter edge,
/// so no wider gutter is needed. The gutter's *content* rects live
/// inside the both-axis scroll area but are counter-translated by the frame's
/// horizontal scroll offset ([`frozen_track_header_rect`], T2246), so
/// the painted gutter stays frozen at the viewport's left edge while
/// the timeline scrolls beneath it; vertically it scrolls with its
/// rows. The ruler's left strip above the gutter is the header corner.
pub const TRACK_HEADER_WIDTH: f32 = 176.0;
/// Height of one track-header mini button (M/S/Lock/Eye/Auto), in points.
pub const TRACK_HEADER_BUTTON_HEIGHT: f32 = 18.0;
/// Horizontal padding at both edges of a track header, in points.
const TRACK_HEADER_PADDING_PX: f32 = 6.0;
/// Gap between adjacent track-header mini buttons, in points.
const TRACK_HEADER_BUTTON_GAP_PX: f32 = 4.0;
/// Padding below the track-header mini-button row, in points.
const TRACK_HEADER_BUTTON_BOTTOM_PAD_PX: f32 = 4.0;

/// Hard cap on painted ruler ticks, so a huge duration at high zoom
/// cannot turn into an unbounded loop.
const MAX_TICKS: usize = 10_000;
/// Minimum on-screen spacing targeted between labelled ruler ticks.
const MIN_LABEL_SPACING_PX: f32 = 48.0;
/// Tolerance for treating a sanitized `speed_rate` as normal (`1.0`)
/// speed in [`TimelineClip::speed_badge`].
const SPEED_RATE_EPSILON: f32 = 1e-6;

// ---------------------------------------------------------------------------
// Clip model
// ---------------------------------------------------------------------------

/// Serialize a [`Color32`] as its premultiplied `[r, g, b, a]` byte
/// array (the `color` field of [`TimelineClip`]): `Color32` has no
/// serde impls in this build because egui's `serde` feature is off
/// (the resolved `ecolor`/`epaint` crates carry no `serde`
/// dependency), so the derive cannot go through the type itself.
/// `to_array` / `from_rgba_premultiplied` are exact inverses —
/// including alpha `0`, the additive colour — so the round-trip is
/// lossless.
fn serialize_timeline_clip_color<S>(color: &Color32, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    color.to_array().serialize(serializer)
}

/// Inverse of [`serialize_timeline_clip_color`]: read a
/// premultiplied `[r, g, b, a]` byte array back into a [`Color32`].
fn deserialize_timeline_clip_color<'de, D>(deserializer: D) -> Result<Color32, D::Error>
where
    D: Deserializer<'de>,
{
    let [r, g, b, a] = <[u8; 4]>::deserialize(deserializer)?;
    Ok(Color32::from_rgba_premultiplied(r, g, b, a))
}

/// Serde default for [`TimelineClip::volume`] (T2708): unity gain
/// ([`CLIP_GAIN_DEFAULT`]), so pre-T2708 JSON without the field
/// deserializes at rest level instead of silence (`0.0`).
fn default_clip_gain() -> f32 {
    CLIP_GAIN_DEFAULT
}

/// One clip on the timeline: a coloured block on one track row.
///
/// Times are `f32` seconds (see the module docs for the `f64` transport
/// boundary). [`TimelineClip::new`] sanitizes: a non-finite or negative
/// `start_sec` becomes `0.0`, a non-finite or negative `duration_sec`
/// becomes `0.0`, and `peaks`/`group_id`/`thumb` start as `None` (attach
/// peaks with [`TimelineClip::with_peaks`], a link group with
/// [`TimelineClip::with_group_id`], a filmstrip thumbnail with
/// [`TimelineClip::with_thumb`]); `keyframe_secs` starts empty
/// (attach keyframe times with [`TimelineClip::with_keyframes`]);
/// `speed_rate` starts at `1.0`
/// (normal speed — attach a rate with [`TimelineClip::with_speed_rate`]);
/// `fade_in_sec`/`fade_out_sec` start at `0.0` (no fades — attach
/// durations with [`TimelineClip::with_fades`]); `volume` starts at
/// `1.0` (unity clip gain — attach a level with
/// [`TimelineClip::with_volume`]).
///
/// Serde (T2585): derives `Serialize`/`Deserialize` so
/// `undo::NamedVersions<TimelineClip>` persistence
/// (`to_json`/`from_json`/`save_to_path`/`load_from_path`, which
/// need `C: Clone + Serialize + DeserializeOwned`) is available for
/// the History window's named versions. There is no pre-existing
/// wire format for this mirror type (it is not the `model.rs`
/// project model, and its `keyframe_secs` are plain clip-local
/// `f32` times — no keyframe enum types are stored here), so the
/// JSON shape is simply the field names and values below, with two
/// exceptions:
///
/// - `color` goes through `serialize_timeline_clip_color` /
///   `deserialize_timeline_clip_color` as a premultiplied
///   `[r, g, b, a]` byte array (see those fns for why the derive
///   cannot go through `Color32` itself in this build).
/// - `thumb` is `#[serde(skip)]` (see the field): a texture id is
///   session/GPU state and does not round-trip across a restart.
///   Round-trip equality therefore applies to clips whose `thumb`
///   is `None`; a clip *with* a thumb deserializes with `thumb:
///   None` (the caller re-attaches a live handle's id when
///   painting).
///
/// Caveat: the `f32` fields serialize verbatim, and `serde_json`
/// writes non-finite floats as `null`, which does not deserialize
/// back into `f32`. Clips built via [`TimelineClip::new`] and the
/// sanitizing builders are finite; `peaks`/`keyframe_secs` attached
/// verbatim via `with_peaks`/`with_keyframes` round-trip only when
/// their values are finite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineClip {
    /// Track row index (0-based from the top row under the ruler).
    pub track: usize,
    /// Start time on the timeline, in seconds.
    pub start_sec: f32,
    /// Length of the clip on the timeline, in seconds.
    pub duration_sec: f32,
    /// Text painted inside the clip when it is wide enough.
    pub label: String,
    /// Fill colour of the clip block. Serialized as a
    /// premultiplied `[r, g, b, a]` byte array (see
    /// `serialize_timeline_clip_color`); round-trips exactly.
    #[serde(
        serialize_with = "serialize_timeline_clip_color",
        deserialize_with = "deserialize_timeline_clip_color"
    )]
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
    /// Filmstrip thumbnail texture for this clip (T612), or `None` (the
    /// [`TimelineClip::new`] default) to paint no strip. Attached with
    /// [`TimelineClip::with_thumb`]; when present, painting repeats this
    /// one texture across segment cells over the clip fill (see
    /// [`cell_rects`]).
    ///
    /// This is deliberately a plain [`TextureId`], *not* an
    /// `egui::TextureHandle` (contrast the `thumb` field of
    /// `media_pool::MediaItem`, which needs manual `Debug`/`Clone`/
    /// `PartialEq` because a handle has no `Debug` impl): `TextureId` is
    /// `Copy + Debug + PartialEq`, so this struct's derives keep working.
    /// The trade-off is ownership — a clip does not keep the texture
    /// allocated, so the caller must keep the `TextureHandle` it took
    /// the id from (`handle.id()`) alive for as long as the clip paints
    /// it; dropping the last handle frees the managed texture and the
    /// strip then paints nothing. A [`TimelineClip`] also stores no
    /// per-frame filmstrip frames: the same texture repeats in every
    /// cell, like the whole-clip peaks approximation.
    ///
    /// Serde: `#[serde(skip)]` — omitted from any serialized form
    /// and restored as `None` (the `Option` default). A
    /// `TextureId` names a texture allocated in *this* session
    /// (`Managed` ids are handed out by the running texture
    /// manager; `User` ids are the caller's own), so persisting it
    /// in a named version would restore a dangling or wrong
    /// texture after a restart; the caller re-attaches a live
    /// handle's id after a restore when it wants the filmstrip
    /// back. (In this build it also has no serde impl — egui's
    /// `serde` feature is off — but semantics, not availability,
    /// is the reason for skipping: unlike `color`, there is no
    /// lossless adapter worth having.)
    #[serde(skip)]
    pub thumb: Option<TextureId>,
    /// Keyframe times for this clip, in **clip-local** seconds
    /// (`0.0` is the clip's first instant, `duration_sec` its end —
    /// the time base of `crate::keyframes` views and of model
    /// keyframes once the caller has subtracted the clip start at
    /// the panel boundary). Empty (the [`TimelineClip::new`]
    /// default, attach times with [`TimelineClip::with_keyframes`])
    /// paints a plain clip; each finite time in
    /// `0.0..=duration_sec` paints one small diamond along the
    /// bottom edge of the clip rect (see
    /// [`keyframe_diamond_points`]). Times are stored verbatim
    /// (unsorted, duplicates kept); non-finite or out-of-range
    /// times are stored as-is but paint nothing.
    pub keyframe_secs: Vec<f32>,
    /// Link-group id for linked selection (T615): clips sharing the
    /// same non-empty `group_id` select together across tracks when
    /// [`TimelineState::linked_selection`] is on (see
    /// [`linked_indices`]). `None` (the [`TimelineClip::new`] default)
    /// means ungrouped — ungrouped clips never link to each other, and
    /// an empty id (only reachable by direct assignment; the
    /// [`TimelineClip::with_group_id`] builder stores it as `None`)
    /// likewise selects only itself.
    pub group_id: Option<String>,
    /// Playback rate multiplier (`1.0` = normal speed; above `1.0`
    /// plays faster, below plays slower). The
    /// [`TimelineClip::new`] default is `1.0`; set it with the
    /// [`TimelineClip::with_speed_rate`] builder, which clamps via
    /// [`sanitize_speed_rate`] (reusing `crate::speed::clamp_rate`:
    /// `0.1..=4.0`, non-finite falls back to `1.0`). A rate assigned
    /// directly to this pub field is clamped on the fly by the
    /// getters ([`TimelineClip::sanitized_speed_rate`],
    /// [`TimelineClip::effective_end`], [`TimelineClip::speed_badge`]),
    /// never mutating the clip. Rates other than `1.0` paint a
    /// `×2.0`-style badge after the label (see
    /// [`TimelineClip::display_label`]).
    pub speed_rate: f32,
    /// Fade-in duration in seconds (T2623, MIGRATION 3.4.12 remainder):
    /// the timeline mirror of the model clip's
    /// `fade.fadeIn` (`model::ClipFade::fade_in`). `0.0` (the
    /// [`TimelineClip::new`] default) means no fade-in; set it with
    /// [`TimelineClip::with_fade_in_sec`] / [`TimelineClip::with_fades`],
    /// which clamp via [`sanitize_fade_duration_sec`] to the web
    /// inspector's range (`0.0..=clip.duration / 2`, pair-clamped — see
    /// that helper). A duration assigned directly to this pub field is
    /// read back through [`TimelineClip::sanitized_fade_durations_sec`]
    /// (finite `>= 0.0`, otherwise `0.0`) by the paint/drag helpers, so
    /// legacy overlapping fades (in + out past the clip duration, which
    /// the web envelope renders as the minimum of the two ramps) still
    /// paint faithfully. Serde: `#[serde(default)]` so pre-T2623 JSON
    /// without the field deserializes as `0.0`.
    #[serde(default)]
    pub fade_in_sec: f32,
    /// Fade-out duration in seconds (T2623): the mirror of
    /// `fade.fadeOut` (`model::ClipFade::fade_out`); see
    /// [`TimelineClip::fade_in_sec`] for the full contract. `0.0` (the
    /// [`TimelineClip::new`] default) means no fade-out.
    #[serde(default)]
    pub fade_out_sec: f32,
    /// Clip gain as a linear volume scalar (T2708, MIGRATION 3.4.12
    /// remainder): the timeline mirror of the model clip's
    /// `volume` (`model::Clip::volume`, `f64`, serde default `1.0`).
    /// `1.0` (the [`TimelineClip::new`] default, and the serde
    /// default via [`default_clip_gain`] so pre-T2708 JSON without
    /// the field deserializes at unity, never silence) is rest
    /// level (0 dB); set it with [`TimelineClip::with_volume`],
    /// which clamps via [`sanitize_clip_gain`] to `0.0..=4.0` (the
    /// web volume ceiling — `clampVolume` in
    /// `packages/core/src/audio/volume-automation.ts`; the model
    /// field itself is only non-finite-sanitized to `1.0` at load
    /// (`model::sanitize_project`), and the native inspector's
    /// slider narrows it further to `0..=1` — see
    /// `crate::inspector::clamp_volume`). A value assigned directly
    /// to this pub field is read back through
    /// [`TimelineClip::sanitized_volume`] (finite values clamped to
    /// `0.0..=4.0`, non-finite -> `1.0`) by the paint/drag helpers.
    /// Painted as the clip gain line (see [`clip_gain_line_points`]);
    /// dragging it reports [`TimelineOutcome::gain_changed`] — the
    /// caller writes it back to `model::Clip::volume` (web instead
    /// commits volume-automation points; see the module docs for
    /// the documented divergence and the app.rs apply snippet).
    #[serde(default = "default_clip_gain")]
    pub volume: f32,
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
            thumb: None,
            keyframe_secs: Vec::new(),
            group_id: None,
            speed_rate: 1.0,
            fade_in_sec: 0.0,
            fade_out_sec: 0.0,
            volume: CLIP_GAIN_DEFAULT,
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

    /// Attach a filmstrip thumbnail texture id (see the `thumb` field)
    /// and return the clip, for chaining off [`Self::new`] (and
    /// combinable with [`Self::with_peaks`]):
    /// `TimelineClip::new(..).with_thumb(texture_handle.id())`.
    /// The signature of [`Self::new`] is unchanged, so existing callers
    /// keep compiling and simply get `thumb: None`. The caller must
    /// keep the owning `TextureHandle` alive while the id is painted
    /// (see the `thumb` field).
    pub fn with_thumb(mut self, thumb: TextureId) -> Self {
        self.thumb = Some(thumb);
        self
    }

    /// Attach keyframe times (see the `keyframe_secs` field:
    /// clip-local seconds) and return the clip, for chaining off
    /// [`Self::new`]:
    /// `TimelineClip::new(..).with_keyframes(vec![0.0, 1.5])`.
    /// The signature of [`Self::new`] is unchanged, so existing
    /// callers keep compiling and simply get `keyframe_secs: vec![]`
    /// (no diamonds painted). Times are stored verbatim — unsorted,
    /// duplicates and out-of-range values included; painting (see
    /// [`keyframe_diamond_points`]) skips anything non-finite or
    /// outside `0.0..=duration_sec`.
    pub fn with_keyframes(mut self, keyframe_secs: Vec<f32>) -> Self {
        self.keyframe_secs = keyframe_secs;
        self
    }

    /// Alias for [`Self::with_keyframes`], named after the field:
    /// `TimelineClip::new(..).with_keyframe_secs(vec![0.0, 1.5])`.
    pub fn with_keyframe_secs(self, keyframe_secs: Vec<f32>) -> Self {
        self.with_keyframes(keyframe_secs)
    }

    /// Attach a link-group id (see the `group_id` field) and return the
    /// clip, for chaining off [`Self::new`]:
    /// `TimelineClip::new(..).with_group_id("av-1")`. The signature of
    /// [`Self::new`] is unchanged, so existing callers simply get
    /// `group_id: None`. An empty id stores `None` (ungrouped) so `""`
    /// can never link clips together; any other id is stored verbatim.
    pub fn with_group_id(mut self, group_id: impl Into<String>) -> Self {
        let group_id = group_id.into();
        self.group_id = if group_id.is_empty() {
            None
        } else {
            Some(group_id)
        };
        self
    }

    /// Set the playback rate (see the `speed_rate` field) and return
    /// the clip, for chaining off [`Self::new`]:
    /// `TimelineClip::new(..).with_speed_rate(2.0)`. The signature of
    /// [`Self::new`] is unchanged, so existing callers simply get
    /// `speed_rate: 1.0` (normal speed, no badge). The rate is clamped
    /// via [`sanitize_speed_rate`] (reusing
    /// `crate::speed::clamp_rate`: `0.1..=4.0`, non-finite -> `1.0`).
    pub fn with_speed_rate(mut self, speed_rate: f32) -> Self {
        self.speed_rate = sanitize_speed_rate(speed_rate);
        self
    }

    /// Set the fade-in duration (see the `fade_in_sec` field) and
    /// return the clip, for chaining off [`Self::new`]:
    /// `TimelineClip::new(..).with_fade_in_sec(0.5)`. The signature of
    /// [`Self::new`] is unchanged, so existing callers simply get
    /// `fade_in_sec: 0.0` (no fade). The value is clamped via
    /// [`sanitize_fade_duration_sec`] against this clip's duration and
    /// its current (sanitized) fade-out, so a builder-made clip is
    /// always inside the web inspector's range.
    pub fn with_fade_in_sec(mut self, fade_in_sec: f32) -> Self {
        let other = sanitize_non_negative(self.fade_out_sec);
        let duration = sanitize_non_negative(self.duration_sec);
        self.fade_in_sec = sanitize_fade_duration_sec(fade_in_sec, duration, other);
        self
    }

    /// Set the fade-out duration (see the `fade_out_sec` field) and
    /// return the clip, for chaining off [`Self::new`]; the mirror of
    /// [`Self::with_fade_in_sec`] against the current fade-in.
    pub fn with_fade_out_sec(mut self, fade_out_sec: f32) -> Self {
        let other = sanitize_non_negative(self.fade_in_sec);
        let duration = sanitize_non_negative(self.duration_sec);
        self.fade_out_sec = sanitize_fade_duration_sec(fade_out_sec, duration, other);
        self
    }

    /// Set both fade durations at once (see the `fade_in_sec` /
    /// `fade_out_sec` fields) and return the clip, for chaining off
    /// [`Self::new`] — the seeding shape `app.rs` uses when it mirrors
    /// a model clip's `fade`. Fade-in is clamped first
    /// ([`sanitize_fade_duration_sec`] against a zero fade-out), then
    /// fade-out against the clamped fade-in, so the pair always lands
    /// in range even when both inputs are oversized. Non-finite inputs
    /// become `0.0`.
    pub fn with_fades(mut self, fade_in_sec: f32, fade_out_sec: f32) -> Self {
        let duration = sanitize_non_negative(self.duration_sec);
        let fade_in = sanitize_fade_duration_sec(fade_in_sec, duration, 0.0);
        self.fade_in_sec = fade_in;
        self.fade_out_sec = sanitize_fade_duration_sec(fade_out_sec, duration, fade_in);
        self
    }

    /// The clip's fade durations as paint/drag math reads them
    /// (T2623): `(fade_in_sec, fade_out_sec)` with each sanitized to
    /// finite `>= 0.0` (non-finite/negative -> `0.0`, via
    /// [`sanitize_non_negative`]), without mutating the clip. Unlike
    /// the builders this does *not* clamp to half the duration, so a
    /// legacy/pasted pair whose ramps overlap still paints exactly as
    /// the web envelope (`min` of the two ramps) draws it; only the
    /// drag clamp ([`fade_duration_at_handle`]) enforces half/pair.
    pub fn sanitized_fade_durations_sec(&self) -> (f32, f32) {
        (
            sanitize_non_negative(self.fade_in_sec),
            sanitize_non_negative(self.fade_out_sec),
        )
    }

    /// Set the clip gain (see the `volume` field) and return the
    /// clip, for chaining off [`Self::new`] — the seeding shape
    /// `app.rs` uses beside `with_fades` when it mirrors a model
    /// clip's `volume`:
    /// `TimelineClip::new(..).with_volume(clip.volume as f32)`. The
    /// signature of [`Self::new`] is unchanged, so existing callers
    /// simply get `volume: 1.0` (unity, no level change). The value
    /// is clamped via [`sanitize_clip_gain`] to `0.0..=4.0`
    /// (non-finite -> `1.0`), so a builder-made clip always lands
    /// inside the web volume ceiling.
    pub fn with_volume(mut self, volume: f32) -> Self {
        self.volume = sanitize_clip_gain(volume);
        self
    }

    /// The clip's [`Self::volume`] as paint/drag math reads it
    /// (T2708): clamped to `0.0..=4.0` via [`sanitize_clip_gain`]
    /// (non-finite -> `1.0`), without mutating the clip — so a gain
    /// written straight into the pub field still reads back safely,
    /// exactly like [`Self::sanitized_speed_rate`].
    pub fn sanitized_volume(&self) -> f32 {
        sanitize_clip_gain(self.volume)
    }

    /// End time on the timeline (`start_sec + duration_sec`), ignoring
    /// [`Self::speed_rate`] (see [`Self::effective_end`] for the
    /// rate-aware end).
    pub fn end_sec(&self) -> f32 {
        self.start_sec + self.duration_sec
    }

    /// Rate-aware end time on the timeline:
    /// `start_sec + duration_sec / clamped_rate`, using the same
    /// source/rate math as `crate::speed::effective_duration` (the
    /// rate is clamped on the fly via [`sanitize_speed_rate`], so an
    /// unsanitised `speed_rate` of `100.0` behaves as `4.0×`).
    /// E.g. a 4s clip starting at 2s ends at 4s at `2.0×` and at 10s
    /// at `0.5×`. At `1.0×` (including a non-finite rate) this equals
    /// [`Self::end_sec`]. A negative/non-finite start or duration
    /// counts as `0.0` (as in [`sanitize_non_negative`]).
    ///
    /// Prototype limitation: painting and trim/split math still work
    /// in the raw `duration_sec` span; this helper (and
    /// [`effective_duration_sec`], which uses it for the total
    /// length) is the rate-aware math for callers laying sped clips
    /// out by their timeline occupancy.
    pub fn effective_end(&self) -> f32 {
        let start_sec = sanitize_non_negative(self.start_sec) as f64;
        let duration_sec = sanitize_non_negative(self.duration_sec) as f64;
        let rate = self.sanitized_speed_rate() as f64;
        (start_sec + crate::speed::effective_duration(duration_sec, rate)) as f32
    }

    /// Whether `sec` lies in `[start_sec, end_sec)`.
    pub fn contains_sec(&self, sec: f32) -> bool {
        sec >= self.start_sec && sec < self.end_sec()
    }

    /// The clip's [`Self::speed_rate`] clamped into `0.1..=4.0`
    /// (non-finite -> `1.0`) via [`sanitize_speed_rate`], without
    /// mutating the clip — so a rate written straight into the pub
    /// field still reads back safely.
    pub fn sanitized_speed_rate(&self) -> f32 {
        sanitize_speed_rate(self.speed_rate)
    }

    /// Speed badge text for this clip: `Some("×2.0")` at `2.0×`,
    /// `Some("×0.5")` at `0.5×`, and `None` at normal (`1.0`) speed
    /// (within [`SPEED_RATE_EPSILON`], including a non-finite rate).
    /// The rate is formatted to two decimals with trailing zeros
    /// trimmed (keeping at least one decimal), so presets read
    /// verbatim: `0.25` -> `"×0.25"`, `1.5` -> `"×1.5"`, `4.0` ->
    /// `"×4.0"`.
    pub fn speed_badge(&self) -> Option<String> {
        let rate = self.sanitized_speed_rate();
        if (rate - 1.0).abs() <= SPEED_RATE_EPSILON {
            return None;
        }
        let formatted = format!("{rate:.2}");
        let trimmed = formatted.trim_end_matches('0');
        let trimmed = if trimmed.ends_with('.') {
            format!("{trimmed}0")
        } else {
            trimmed.to_string()
        };
        Some(format!("×{trimmed}"))
    }

    /// Label as painted on the timeline: the `label` plus the
    /// [`Self::speed_badge`] when the clip plays at a non-normal rate
    /// (`"Intro ×2.0"`), the bare badge when the label is empty
    /// (`"×2.0"`), and the plain label otherwise. At a normal rate
    /// this borrows `label` ([`Cow::Borrowed`], no allocation); a
    /// rated clip owns its formatted badge text.
    pub fn display_label(&self) -> Cow<'_, str> {
        match self.speed_badge() {
            Some(badge) if self.label.is_empty() => Cow::Owned(badge),
            Some(badge) => Cow::Owned(format!("{} {badge}", self.label)),
            None => Cow::Borrowed(&self.label),
        }
    }
}

// ---------------------------------------------------------------------------
// Clip kind label (T1922, pure helper, unit-tested below)
// ---------------------------------------------------------------------------

/// Human-readable kind label for a [`TimelineClip`]: `"Video"`,
/// `"Audio"`, `"Image"` or `"Text"` for a recognised kind colour, and
/// `"Unknown"` otherwise. The four recognised strings are
/// inspector-identical: they are returned via
/// `crate::inspector::ClipKind::<variant>::label()`, never re-spelled
/// here.
///
/// Representation note (T1922 finding): [`TimelineClip`] has *no*
/// kind field — neither an enum nor a string. Its fields are track,
/// times, `label`, `color`, `peaks`, `thumb`, `keyframe_secs`,
/// `group_id` and `speed_rate`, so kind survives only implicitly in
/// `color` at the construction sites: `media_pool` clips take
/// `media_pool::timeline_color_for_kind(MediaKind)` (`VIDEO_` /
/// `AUDIO_` / `IMAGE_` / `UNKNOWN_CLIP_COLOR`), while the app's
/// project mirror takes its private `color_for_kind(ClipKind)`.
/// There is no `TimelineClip -> ClipKind` (or `-> MediaKind`)
/// conversion fn to reuse — the only conversions are the reverse,
/// kind -> colour, at those two call sites — so this helper is an
/// own match on `clip.color`, not a reuse-via-conversion.
///
/// Duplication risk: the two palettes already diverge (Audio is
/// `AUDIO_CLIP_COLOR` in `media_pool` but `(60, 180, 120)` in
/// `app.rs`; Image is `IMAGE_CLIP_COLOR` but `(170, 110, 220)`),
/// `Text` exists only in the app palette and `Unknown` grey only in
/// the `media_pool` palette, so both spellings are matched below
/// (the same seven colours enumerated by
/// `text_color_for_default_kind_colours_meet_wcag_aa`). If either
/// palette changes, a re-coloured kind silently degrades to
/// `"Unknown"` here rather than mislabelling — the honest fallback
/// for the many clips built with arbitrary/custom colours, which
/// carry no decodable kind at all. `"Unknown"` itself matches
/// `media_pool::MediaKind::Unknown.label()`; the inspector's
/// `ClipKind` has no `Unknown` variant. Pure.
pub fn timeline_clip_kind_label(clip: &TimelineClip) -> &'static str {
    if clip.color == crate::media_pool::VIDEO_CLIP_COLOR {
        // Shared by both palettes: (80, 140, 220).
        crate::inspector::ClipKind::Video.label()
    } else if clip.color == crate::media_pool::AUDIO_CLIP_COLOR
        || clip.color == Color32::from_rgb(60, 180, 120)
    {
        // `media_pool` Audio, or the app palette's Audio.
        crate::inspector::ClipKind::Audio.label()
    } else if clip.color == crate::media_pool::IMAGE_CLIP_COLOR
        || clip.color == Color32::from_rgb(170, 110, 220)
    {
        // `media_pool` Image, or the app palette's Image.
        crate::inspector::ClipKind::Image.label()
    } else if clip.color == Color32::from_rgb(240, 200, 80) {
        // App palette Text (text-clip mirror); no `media_pool` entry.
        crate::inspector::ClipKind::Text.label()
    } else {
        // `UNKNOWN_CLIP_COLOR` grey and every custom colour.
        crate::media_pool::MediaKind::Unknown.label()
    }
}

// ---------------------------------------------------------------------------
// Track headers (pure helpers, unit-tested below)
// ---------------------------------------------------------------------------

/// One mini button in a track header (T616; Automation added T2707),
/// left to right: mute, solo, lock, eye, automation. The M/S buttons
/// drive [`TrackMixerState`]; Lock and Eye drive the `track_locked` /
/// `track_hidden` maps on [`TimelineState`] (mirroring the project
/// model's `Track.locked` / `Track.hidden`); Automation drives
/// [`TimelineState::automation_expanded`] (see
/// [`TimelineState::toggle_automation_expanded`]) via the header
/// interaction pass, which handles it specially (drag-gated) rather
/// than through [`TimelineState::toggle_track_header_button`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackHeaderButton {
    /// Mute toggle (`TrackMixerState::muted`).
    Mute,
    /// Solo toggle (`TrackMixerState::soloed`).
    Solo,
    /// Lock toggle (`TimelineState::track_locked`).
    Lock,
    /// Show/hide toggle (`TimelineState::track_hidden`; on = visible).
    Eye,
    /// Automation-lane expand toggle (`TimelineState::automation_expanded`;
    /// on = expanded; T2707).
    Automation,
}

impl TrackHeaderButton {
    /// All five header buttons, in left-to-right painting order.
    pub const ALL: [TrackHeaderButton; 5] = [
        TrackHeaderButton::Mute,
        TrackHeaderButton::Solo,
        TrackHeaderButton::Lock,
        TrackHeaderButton::Eye,
        TrackHeaderButton::Automation,
    ];

    /// Left-to-right position (0..=4) of this button in the header row.
    pub fn index(self) -> usize {
        match self {
            TrackHeaderButton::Mute => 0,
            TrackHeaderButton::Solo => 1,
            TrackHeaderButton::Lock => 2,
            TrackHeaderButton::Eye => 3,
            TrackHeaderButton::Automation => 4,
        }
    }

    /// Short painted label: `M`, `S`, `Lock`, `Eye`, `Auto`. `Auto`
    /// is the Automation abbreviation that fits the shared button
    /// width alongside the four-character `Lock`/`Eye` labels (the
    /// full word appears only in the tooltip);
    /// `M`/`S` stay single letters like `Mute`/`Solo` abbreviate.
    pub fn label(self) -> &'static str {
        match self {
            TrackHeaderButton::Mute => "M",
            TrackHeaderButton::Solo => "S",
            TrackHeaderButton::Lock => "Lock",
            TrackHeaderButton::Eye => "Eye",
            TrackHeaderButton::Automation => "Auto",
        }
    }

    /// Hover tooltip explaining this button, in full words (the
    /// painted labels are the terse `M`/`S`/`Lock`/`Eye`/`Auto`):
    /// Mute toggles `TrackMixerState::muted`, Solo toggles
    /// `TrackMixerState::soloed`, Lock toggles `track_locked`
    /// (while locked, [`can_edit_track`] is false so edits to that
    /// track's clips are blocked), Eye toggles `track_hidden`
    /// (on = visible), and Automation toggles
    /// [`TimelineState::automation_expanded`] for the track (the
    /// T2640 toolbar-chip wording without its track number — this
    /// tooltip is track-agnostic, like the others).
    pub fn tooltip(self) -> &'static str {
        match self {
            TrackHeaderButton::Mute => "Mute track",
            TrackHeaderButton::Solo => "Solo track",
            TrackHeaderButton::Lock => "Lock track (edits blocked)",
            TrackHeaderButton::Eye => "Show/hide track",
            TrackHeaderButton::Automation => "Show/hide automation lanes",
        }
    }
}

/// A track-header mini button pressed during one widget frame,
/// reported via [`TimelineOutcome::header_toggled`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackHeaderPress {
    /// Track row whose header was pressed.
    pub track: usize,
    /// Which mini button was pressed.
    pub button: TrackHeaderButton,
}

/// Former name of [`TrackHeaderPress`], kept as an alias for callers
/// written against the earlier T616 helper layer.
pub type TrackHeaderToggle = TrackHeaderPress;

/// Y of track row `track`'s top edge for a canvas whose origin is at
/// `canvas_min_y` (T1740): below the waveform overview strip
/// ([`OVERVIEW_HEIGHT`]) and the ruler ([`RULER_HEIGHT`]), one
/// [`TRACK_GAP`] down, then `track` pitches of
/// [`TRACK_HEIGHT`] + [`TRACK_GAP`] each. Every row painted by the
/// widget uses this formula — the track-header gutter
/// ([`track_header_rect`]) and the track-row rects in
/// `timeline_ui_readonly` both derive from it — so
/// [`track_at_y_in_layout`] hit-tests exactly the rows that paint.
/// Pure arithmetic (a non-finite `canvas_min_y` propagates).
pub fn track_row_top_y(canvas_min_y: f32, track: usize) -> f32 {
    canvas_min_y
        + OVERVIEW_HEIGHT
        + RULER_HEIGHT
        + TRACK_GAP
        + track as f32 * (TRACK_HEIGHT + TRACK_GAP)
}

/// Paint rect for one track row's header in the left gutter: the
/// [`TRACK_HEADER_WIDTH`]-wide strip at the left of the row starting
/// at `canvas_min` (the widget canvas origin, as passed from
/// `timeline_ui_readonly`), below the waveform overview strip and
/// the ruler. Pure; a non-finite origin yields an empty rect at the
/// origin.
pub fn track_header_rect(canvas_min: Pos2, track: usize) -> Rect {
    if !canvas_min.x.is_finite() || !canvas_min.y.is_finite() {
        return Rect::from_min_max(Pos2::ZERO, Pos2::ZERO);
    }
    Rect::from_min_size(
        Pos2::new(canvas_min.x, track_row_top_y(canvas_min.y, track)),
        Vec2::new(TRACK_HEADER_WIDTH, TRACK_HEIGHT),
    )
}

/// Horizontal counter-offset (px) that keeps the track-header gutter
/// frozen at the scroll viewport's left edge (T2246,
/// ui-audit-timeline #1): the offset egui applies when it *begins*
/// the scroll area this frame — a pending
/// [`TimelineState::request_scroll_x`] request if one was just taken,
/// else the captured [`TimelineState::scroll_x_px`] (last frame's end
/// offset, which egui persisted and reloads at `begin`). Translating
/// header rects by `+offset` in content coordinates cancels the
/// scroll translation egui applies to the content, so they paint and
/// hit-test at the viewport's left edge regardless of `offset`.
/// Sanitized like [`clamp_scroll_x`] (non-finite/negative reads as
/// `0.0`) and saturated to `f32::MAX` so the widget's cast matches
/// the builder's. Pure.
pub(crate) fn frozen_header_scroll_offset_px(
    pending_scroll_x_px: Option<f64>,
    captured_scroll_x_px: f64,
) -> f32 {
    let offset = sanitize_scroll_x_px(pending_scroll_x_px.unwrap_or(captured_scroll_x_px));
    offset.min(f64::from(f32::MAX)) as f32
}

/// Frozen-header paint/hit rect for `track` (T2246): the ordinary
/// [`track_header_rect`] in content coordinates, translated right by
/// `header_offset_x_px` (see [`frozen_header_scroll_offset_px`]) so
/// the header stays pinned to the scroll viewport's left edge while
/// the ruler/track lanes scroll horizontally beneath it. The y
/// coordinate is untouched: headers scroll *vertically* with their
/// rows inside the both-axis area, so no vertical counter-offset
/// (and no stored `scroll_y`) is needed. A non-finite/negative
/// offset reads as `0.0` (the ordinary scrolling rect); a
/// non-finite canvas origin keeps [`track_header_rect`]'s
/// empty-at-the-origin result (translated, still empty). Pure.
pub fn frozen_track_header_rect(canvas_min: Pos2, track: usize, header_offset_x_px: f32) -> Rect {
    let offset = if header_offset_x_px.is_finite() && header_offset_x_px > 0.0 {
        header_offset_x_px
    } else {
        0.0
    };
    track_header_rect(canvas_min, track).translate(Vec2::new(offset, 0.0))
}

/// Paint rect for the waveform overview strip (T1487): from
/// `(origin_x, canvas_min.y)` — only the y of `canvas_min` is used —
/// spanning `width` points across and [`OVERVIEW_HEIGHT`] down, so
/// the ruler strip below it starts at `canvas_min.y + OVERVIEW_HEIGHT`.
/// Pure; a non-finite `canvas_min.y`/`origin_x`/`width`, or a negative
/// `width`, yields an empty rect at the origin (as in
/// [`track_header_rect`]).
pub fn overview_strip_rect(canvas_min: Pos2, origin_x: f32, width: f32) -> Rect {
    if !canvas_min.y.is_finite()
        || !origin_x.is_finite()
        || !width.is_finite()
        || width < 0.0
    {
        return Rect::from_min_max(Pos2::ZERO, Pos2::ZERO);
    }
    Rect::from_min_size(
        Pos2::new(origin_x, canvas_min.y),
        Vec2::new(width, OVERVIEW_HEIGHT),
    )
}

/// Total canvas height in [`timeline_ui_readonly`] (T1487): the
/// waveform overview strip plus the ruler, one
/// `TRACK_HEIGHT + TRACK_GAP` row per track, and the trailing
/// [`TRACK_GAP`]. Pure.
pub(crate) fn timeline_content_height(rows: usize) -> f32 {
    OVERVIEW_HEIGHT + RULER_HEIGHT + rows as f32 * (TRACK_HEIGHT + TRACK_GAP) + TRACK_GAP
}

/// Paint rect for `button` inside a track `header` rect: five equal
/// buttons in a row along the header's bottom edge (the name sits
/// above them), in [`TrackHeaderButton::index`] order. Pure. A
/// non-finite or inverted `header` yields an empty rect at the
/// origin; a header narrower/shorter than the standard layout clamps
/// the buttons instead of overflowing the header width. Width budget
/// (T2707): the horizontal layout is `padding + button + gap` between
/// buttons, so the button row uses 4 gaps (was 3 for four buttons);
/// at [`TRACK_HEADER_WIDTH`] that is `176 - 2*6 - 4*4 = 148` points
/// split five ways (`29.6` each, down from `38` four ways) — the five
/// rects still fit the unchanged frozen header width exactly, with
/// the last button ending one padding inset from its right edge.
pub fn track_header_button_rect(header: Rect, button: TrackHeaderButton) -> Rect {
    if !header.min.x.is_finite()
        || !header.min.y.is_finite()
        || !header.max.x.is_finite()
        || !header.max.y.is_finite()
        || header.max.x < header.min.x
        || header.max.y < header.min.y
    {
        return Rect::from_min_max(Pos2::ZERO, Pos2::ZERO);
    }
    let available_w =
        (header.width() - 2.0 * TRACK_HEADER_PADDING_PX - 4.0 * TRACK_HEADER_BUTTON_GAP_PX)
            .max(0.0);
    let button_w = available_w / 5.0;
    let button_h = TRACK_HEADER_BUTTON_HEIGHT.min(header.height()).max(0.0);
    let x = header.min.x
        + TRACK_HEADER_PADDING_PX
        + button.index() as f32 * (button_w + TRACK_HEADER_BUTTON_GAP_PX);
    let y = (header.max.y - TRACK_HEADER_BUTTON_BOTTOM_PAD_PX - button_h).max(header.min.y);
    Rect::from_min_size(Pos2::new(x, y), Vec2::new(button_w, button_h))
}

/// Fallback header name for a track without a custom entry:
/// `"Track 1"`, `"Track 2"`, … (same convention as the mixer panel).
pub fn default_track_name(track: usize) -> String {
    format!("Track {}", track + 1)
}

/// Header name for `track`: the custom entry in `names` when present
/// and non-blank, else [`default_track_name`]. Pure.
pub fn track_display_name(names: &BTreeMap<usize, String>, track: usize) -> String {
    match names.get(&track) {
        Some(name) if !name.trim().is_empty() => name.clone(),
        _ => default_track_name(track),
    }
}

/// Whether `tracks[track]` is muted. Out-of-range tracks read as
/// unmuted. Pure.
pub fn track_is_muted(tracks: &[TrackMixerState], track: usize) -> bool {
    tracks.get(track).is_some_and(|t| t.muted)
}

/// Whether `tracks[track]` is soloed. Out-of-range tracks read as
/// unsoloed. Pure.
pub fn track_is_soloed(tracks: &[TrackMixerState], track: usize) -> bool {
    tracks.get(track).is_some_and(|t| t.soloed)
}

/// Toggle `tracks[track].muted` and return the new value, or `None`
/// (slice unchanged) when `track` is out of range. Only that one
/// track's mute flag changes — its gain/solo and every other track
/// are untouched. Pure.
pub fn toggle_track_mute(tracks: &mut [TrackMixerState], track: usize) -> Option<bool> {
    let track_state = tracks.get_mut(track)?;
    track_state.muted = !track_state.muted;
    Some(track_state.muted)
}

/// Toggle `tracks[track].soloed` and return the new value, or `None`
/// (slice unchanged) when `track` is out of range. Only that one
/// track's solo flag changes. Pure.
pub fn toggle_track_solo(tracks: &mut [TrackMixerState], track: usize) -> Option<bool> {
    let track_state = tracks.get_mut(track)?;
    track_state.soloed = !track_state.soloed;
    Some(track_state.soloed)
}

/// Whether `track` is locked in a lock map (missing entry = unlocked). Pure.
pub fn track_is_locked(locked: &BTreeMap<usize, bool>, track: usize) -> bool {
    locked.get(&track).copied().unwrap_or(false)
}

/// Toggle `track` in a lock map and return the new value. Only that
/// track's entry changes. Pure.
pub fn toggle_track_locked(locked: &mut BTreeMap<usize, bool>, track: usize) -> bool {
    let new_value = !track_is_locked(locked, track);
    locked.insert(track, new_value);
    new_value
}

/// Whether `track` is locked in `state` (T1767, AUDIT-TIMELINE-34
/// G2): reads the `track_locked` map behind the track headers' Lock
/// buttons. Pure.
///
/// Out-of-range choice (documented): a track with no entry in the
/// map — including one beyond `track_mixer` or any clip list —
/// reads as *unlocked* (`false`). That mirrors the existing
/// `track_is_locked`/`track_is_muted` missing-entry-is-off
/// precedent and keeps default-state callers that never call
/// `ensure_track_headers` editable; a fail-closed-by-mixer-length
/// rule would block every edit on a fresh state. An explicit
/// `true` entry blocks even when `track` is beyond the mixer vec.
pub fn track_locked(state: &TimelineState, track: usize) -> bool {
    track_is_locked(&state.track_locked, track)
}

/// Whether clips on `track` may be edited in `state` (T1767): the
/// negation of [`track_locked`]. This is the single predicate the
/// widget's drag/trim start, blade split, keyboard delete/nudge
/// emission and the [`delete_selected`] /
/// [`ripple_delete_selected`] backstops all gate on, so the Lock
/// toggle is no longer display-only. Pure; same out-of-range rule
/// as [`track_locked`] (no lock entry = editable).
pub fn can_edit_track(state: &TimelineState, track: usize) -> bool {
    !track_locked(state, track)
}

/// Whether `track` is hidden in a hidden map (missing entry = visible). Pure.
pub fn track_is_hidden(hidden: &BTreeMap<usize, bool>, track: usize) -> bool {
    hidden.get(&track).copied().unwrap_or(false)
}

/// Whether `track` is visible: the negation of [`track_is_hidden`]
/// (the Eye button's on state). Pure.
pub fn track_is_visible(hidden: &BTreeMap<usize, bool>, track: usize) -> bool {
    !track_is_hidden(hidden, track)
}

/// Toggle `track` in a hidden map and return the new *hidden* value
/// (`true` = eye off). Only that track's entry changes. Pure.
pub fn toggle_track_hidden(hidden: &mut BTreeMap<usize, bool>, track: usize) -> bool {
    let new_value = !track_is_hidden(hidden, track);
    hidden.insert(track, new_value);
    new_value
}

/// Toggle `track`'s visibility in a hidden map and return the new
/// *visible* value (the Eye button). Pure.
pub fn toggle_track_visible(hidden: &mut BTreeMap<usize, bool>, track: usize) -> bool {
    !toggle_track_hidden(hidden, track)
}

/// Name text actually painted in a header: names longer than
/// [`TRACK_HEADER_NAME_MAX_CHARS`] characters are cut with an ellipsis
/// so a long custom name cannot paint over the buttons below it.
const TRACK_HEADER_NAME_MAX_CHARS: usize = 24;

/// Fill colour of an active (on) track-header mini button: red for
/// Mute, green for Solo, amber for Lock, blue for Eye, violet for
/// Automation (T2707 — distinct from Eye's blue; its label ink comes
/// from [`text_color_for`], which meets WCAG AA on any fill);
/// inactive buttons paint [`track_header_button_inactive_color()`]
/// (see the header painting in [`timeline_ui_readonly`]). Pure.
pub fn track_header_button_active_color(button: TrackHeaderButton) -> Color32 {
    match button {
        TrackHeaderButton::Mute => Color32::from_rgb(196, 74, 56),
        TrackHeaderButton::Solo => Color32::from_rgb(62, 160, 84),
        TrackHeaderButton::Lock => Color32::from_rgb(198, 150, 52),
        TrackHeaderButton::Eye => Color32::from_rgb(72, 124, 210),
        TrackHeaderButton::Automation => Color32::from_rgb(128, 72, 196),
    }
}

/// Fill colour of an inactive (off) track-header mini button: dark
/// grey for every button (see the header painting in
/// [`timeline_ui_readonly`]). Pure.
///
/// The widget now paints inactive buttons from
/// [`TimelinePalette::header_button_inactive`] (T2235), which equals
/// this value in the dark branch and follows
/// [`Visuals::code_bg_color`] in light; this fn remains the
/// standalone dark value (and the text-contrast pin below).
pub fn track_header_button_inactive_color() -> Color32 {
    Color32::from_rgb(52, 52, 60)
}

/// Theme-aware chrome colours for the timeline widget (T2235, theme
/// audit finding 2): canvas, ruler, track-header gutter, grid lines
/// and tick/label text — everything the widget used to hardcode as
/// a dark palette, so the timeline no longer stays a dark island in
/// the light theme. Semantic colours are deliberately NOT in here:
/// the red playhead, the white selection outline/keyframe diamonds,
/// clip and marker fills (caller/content colours) and the active
/// M/S/Lock/Eye/Auto indicator hues
/// ([`track_header_button_active_color`]) keep their hues in both
/// themes, as do the alpha-black/white overlay strokes (header and
/// clip outlines, trim handles), which read on either background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TimelinePalette {
    /// Whole-canvas background.
    pub(crate) canvas_bg: Color32,
    /// Ruler strip background; also the header corner above the
    /// gutter and the waveform-overview strip background (all three
    /// shared this colour in the legacy dark paint).
    pub(crate) ruler_bg: Color32,
    /// Track-header row background in the left gutter.
    pub(crate) header_bg: Color32,
    /// Alternating (even) track-row background.
    pub(crate) track_row_alt: Color32,
    /// Track-row separator strokes.
    pub(crate) grid_line: Color32,
    /// Ruler baseline and gutter separator strokes.
    pub(crate) border: Color32,
    /// Ruler timecode label text.
    pub(crate) tick_label: Color32,
    /// Minor ruler tick strokes.
    pub(crate) minor_tick: Color32,
    /// Major ruler tick strokes.
    pub(crate) major_tick: Color32,
    /// Track-header name text.
    pub(crate) header_text: Color32,
    /// Empty-timeline hint text.
    pub(crate) hint_text: Color32,
    /// Inactive track-header mini-button fill.
    pub(crate) header_button_inactive: Color32,
}

/// Chrome palette for `visuals` (T2235): the dark branch returns the
/// EXACT legacy hardcoded colours (pixel-identical dark rendering,
/// pinned by `timeline_palette_dark_branch_equals_legacy_constants`)
/// regardless of any customised dark [`Visuals`] fields; the light
/// branch seeds every field from the live visuals so a customised
/// light theme flows through — `panel_fill` for the canvas,
/// `code_bg_color` (darkened) for ruler/header/button surfaces,
/// `window_stroke.color` (darkened) for grid/border/ticks,
/// `text_color()` for tick labels and header names, and
/// `weak_text_color()` (darkened, so the muted hint keeps contrast
/// on the light canvas) for the empty-timeline hint. Pure.
pub(crate) fn timeline_palette(visuals: &Visuals) -> TimelinePalette {
    if visuals.dark_mode {
        TimelinePalette {
            canvas_bg: Color32::from_rgb(28, 28, 32),
            ruler_bg: Color32::from_rgb(38, 38, 44),
            header_bg: Color32::from_rgb(32, 32, 37),
            track_row_alt: Color32::from_rgb(34, 34, 39),
            grid_line: Color32::from_rgb(52, 52, 60),
            border: Color32::from_rgb(70, 70, 80),
            tick_label: Color32::from_rgb(190, 190, 200),
            minor_tick: Color32::from_rgb(110, 110, 122),
            major_tick: Color32::from_rgb(170, 170, 182),
            header_text: Color32::from_rgb(200, 200, 210),
            hint_text: Color32::from_rgb(150, 150, 162),
            header_button_inactive: Color32::from_rgb(52, 52, 60),
        }
    } else {
        TimelinePalette {
            canvas_bg: visuals.panel_fill,
            ruler_bg: darken(visuals.code_bg_color, 0.06),
            header_bg: darken(visuals.code_bg_color, 0.10),
            track_row_alt: darken(visuals.panel_fill, 0.07),
            grid_line: visuals.window_stroke.color,
            border: darken(visuals.window_stroke.color, 0.25),
            tick_label: visuals.text_color(),
            minor_tick: darken(visuals.window_stroke.color, 0.08),
            major_tick: darken(visuals.window_stroke.color, 0.32),
            header_text: visuals.text_color(),
            hint_text: darken(visuals.weak_text_color(), 0.25),
            header_button_inactive: visuals.code_bg_color,
        }
    }
}

fn header_name_text(name: &str) -> String {
    if name.chars().count() <= TRACK_HEADER_NAME_MAX_CHARS {
        name.to_string()
    } else {
        let head: String = name.chars().take(TRACK_HEADER_NAME_MAX_CHARS - 1).collect();
        format!("{head}…")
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
    /// Track row the clip is being dragged to (T2188 cross-track
    /// drag): initialised to `clip.track` at drag start and updated
    /// per frame in the `DragMode::Move` arm via
    /// [`drag_preview_track`]; trim arms leave it untouched.
    pub preview_track: usize,
    /// Move vs. edge-trim for this drag.
    mode: DragMode,
}

/// Which edge of a painted transition span a handle grip sits on
/// (T2507): the span's left (start) or right (end) end — see
/// [`transition_handle_rects`]. For a `Center`-aligned span both
/// edges move symmetrically about the cut; for `Start` the left
/// edge is pinned at the cut and only this `Right` edge is a grip,
/// and for `End` vice versa (see
/// [`transition_handle_edge_draggable`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionHandleEdge {
    /// Grip at the span's left end (`span_rect.min.x`).
    Left,
    /// Grip at the span's right end (`span_rect.max.x`).
    Right,
}

impl TransitionHandleEdge {
    /// Stable small index for egui widget ids (`Left` 0, `Right` 1).
    fn index(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Right => 1,
        }
    }
}

/// An in-progress drag of one transition-span handle grip (T2507),
/// anchored at grab time — the cut, alignment and neighbour spans
/// are snapshotted so a caller-side span/clip refresh mid-drag
/// cannot feed back into the drag math, exactly as [`ClipDrag`]
/// anchors its clip. The preview duration is recomputed per frame
/// from the pointer via [`transition_duration_at_handle`]; the span
/// paints at its preview window (see
/// [`transition_span_window_for_duration`]) while this is active.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TransitionDrag {
    /// Index into [`TimelineState::transition_spans`] being dragged.
    span_index: usize,
    /// Track row of the span (its cut's track).
    track: usize,
    /// Cut index on that track (see [`ResolvedTransitionSpan`]).
    cut_index: usize,
    /// Slice index of the clip after the cut.
    after_clip_index: usize,
    /// Which grip started the drag (latched; the other Center grip
    /// follows symmetrically through the duration math).
    edge: TransitionHandleEdge,
    /// Alignment resolved at grab time for this span.
    alignment: crate::transitions::TransitionAlignment,
    /// Cut time in seconds (`before_clip.end_sec()` at grab time);
    /// the fixed anchor every duration formula measures from.
    cut_sec: f32,
    /// Neighbour clip spans at grab time, `(start_sec, end_sec)` —
    /// the duration clamp's inputs (see
    /// [`transition_duration_at_handle`]).
    prev_clip_span: Option<(f32, f32)>,
    next_clip_span: Option<(f32, f32)>,
    /// Current clamped duration the grip is being dragged to
    /// (initialised to the span's duration at grab time).
    preview_duration_sec: f32,
}

/// Which clip corner a fade handle sits on (T2623): the head
/// (fade-in, [`TimelineClip::fade_in_sec`]) grip at the clip rect's
/// top-left corner or the tail (fade-out,
/// [`TimelineClip::fade_out_sec`]) grip at its top-right corner —
/// see [`fade_handle_rect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FadeHandleEdge {
    /// Grip at the clip's head (top-left corner): sets the fade-in.
    Head,
    /// Grip at the clip's tail (top-right corner): sets the fade-out.
    Tail,
}

impl FadeHandleEdge {
    /// Stable small index for egui widget ids (`Head` 0, `Tail` 1).
    fn index(self) -> usize {
        match self {
            Self::Head => 0,
            Self::Tail => 1,
        }
    }
}

/// An in-progress drag of one clip fade handle (T2623), anchored at
/// grab time — the clip's start/duration and both original fade
/// durations are snapshotted so a caller-side clip refresh mid-drag
/// cannot feed back into the drag math, exactly as [`ClipDrag`] /
/// [`TransitionDrag`] anchor theirs. The preview durations are
/// recomputed per frame from the pointer via
/// [`fade_duration_at_handle`] (the untouched side keeps its
/// original), reported live as
/// [`TimelineOutcome::preview_fade_changed`], and painted in place
/// of the clip's stored fades while active. Disjoint from
/// [`ClipDrag`] / [`TransitionDrag`]: at most one drag of any kind
/// latches (the widget checks each against the others).
#[derive(Debug, Clone, Copy, PartialEq)]
struct FadeDrag {
    /// Index into the clips slice being fade-dragged.
    clip_index: usize,
    /// Track row of the clip at grab time.
    track: usize,
    /// Which corner grip started the drag (latched).
    edge: FadeHandleEdge,
    /// Clip start (sanitized) at grab time; the head anchor every
    /// fade-in formula measures from.
    clip_start_sec: f32,
    /// Clip duration (sanitized) at grab time; the clamp's input.
    clip_duration_sec: f32,
    /// Fade-in duration (sanitized) at grab time.
    original_fade_in_sec: f32,
    /// Fade-out duration (sanitized) at grab time.
    original_fade_out_sec: f32,
    /// Current clamped fade-in the grip is being dragged to
    /// (initialised to the clip's fade-in at grab time).
    preview_fade_in_sec: f32,
    /// Current clamped fade-out the grip is being dragged to
    /// (initialised to the clip's fade-out at grab time).
    preview_fade_out_sec: f32,
}

/// An in-progress drag of one clip's gain line (T2708), anchored at
/// grab time — the clip's painted rect is snapshotted so a
/// caller-side clip refresh mid-drag cannot feed back into the drag
/// math, exactly as [`FadeDrag`] anchors its clip span. The preview
/// gain is recomputed per frame from the pointer's y via
/// [`clip_gain_at_y`] against the grab-time rect (the clip itself
/// never moves during a gain drag — disjoint latch — so the rect is
/// stable), reported live as
/// [`TimelineOutcome::preview_gain_changed`], and painted in place
/// of the clip's stored volume while active. Disjoint from
/// [`ClipDrag`] / [`TransitionDrag`] / [`FadeDrag`]: at most one
/// drag of any kind latches (the widget checks each against the
/// others).
#[derive(Debug, Clone, Copy, PartialEq)]
struct GainDrag {
    /// Index into the clips slice being gain-dragged.
    clip_index: usize,
    /// Track row of the clip at grab time.
    track: usize,
    /// Clip rect (painted pixels) at grab time; the vertical span
    /// every pointer-y gain formula measures against.
    clip_rect: Rect,
    /// Current clamped gain the line is being dragged to
    /// (initialised to the clip's sanitized gain at grab time).
    preview_volume: f32,
}

/// An in-progress drag of one track-automation point (T2635),
/// anchored at grab time — the lane identity (`track` + `kind`,
/// not a vec index, so a caller-side lane refresh mid-drag cannot
/// feed back into the math), the point's index into the *sanitized*
/// lane at grab time, and its original point are snapshotted; the
/// preview point is recomputed per frame from the pointer via
/// [`automation_point_at_pointer`] and painted in place of the
/// original (see [`automation_points_with_preview`]). Disjoint
/// from [`ClipDrag`] / [`TransitionDrag`] (at most one drag of any
/// kind latches).
#[derive(Debug, Clone, Copy, PartialEq)]
struct AutomationPointDrag {
    /// Track row of the lane being edited.
    track: usize,
    /// Which lane (`Volume`/`Pan`) on that track.
    kind: AutomationLaneKind,
    /// Index of the dragged point in the sanitized lane (see
    /// [`sanitized_timeline_automation_points`]) at grab time.
    point_index: usize,
    /// The point as grabbed (the intents' `previous`).
    original: TimelineAutomationPoint,
    /// Current clamped point the drag is pointing at.
    preview: TimelineAutomationPoint,
}

/// Active timeline tool (MIGRATION 3.4.3 PARTIAL, blade/split):
/// [`Self::Select`] (the default — click selects, drag moves/trims)
/// or [`Self::Blade`] (a primary clip click splits the clicked clip
/// at the click time; see [`blade_split_time_at`]). Plain `B` toggles
/// between the two and plain `Esc` returns to `Select` in the widget
/// (see [`tool_after_blade_key`] / [`tool_after_escape_key`]).
///
/// No toolbar button is painted here: the panel header is owned by
/// `app.rs`. Integrator snippet for that header (inside the timeline
/// panel chrome, where `state` is the `TimelineState`):
/// `ui.selectable_label(state.tool == TimelineTool::Select, "Select")`
/// / `ui.selectable_label(state.tool.is_blade(), "Blade")` clicked
/// handlers assigning `state.tool = TimelineTool::Select` /
/// `state.tool.toggled()` respectively. The tools keep that
/// `selectable_label` filled-accent paint (the
/// [`HeaderButtonKind::ToolRadio`] pressed row of
/// [`header_button_style`]); the Snap/Linked toggles beside them
/// must NOT reuse `selectable_label(on, ..)` — paint them from the
/// [`HeaderButtonKind::Toggle`] rows (accent text + underline when
/// on, no rest fill, soft fill on hover) so a selected tool and an
/// on toggle are visually distinct (T2695, T2632 N6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimelineTool {
    /// Selection/move/trim tool (default).
    #[default]
    Select,
    /// Blade tool: clip clicks split at the click time.
    Blade,
}

impl TimelineTool {
    /// Whether this is the blade tool.
    pub fn is_blade(self) -> bool {
        matches!(self, TimelineTool::Blade)
    }

    /// The other tool: `Select` <-> `Blade`. Pure.
    pub fn toggled(self) -> Self {
        match self {
            TimelineTool::Select => TimelineTool::Blade,
            TimelineTool::Blade => TimelineTool::Select,
        }
    }

    /// Short painted label for toolbar buttons (`"Select"`/`"Blade"`).
    pub fn label(self) -> &'static str {
        match self {
            TimelineTool::Select => "Select",
            TimelineTool::Blade => "Blade",
        }
    }
}

/// Kind of a timeline panel-header button (T2695, T2632 N6).
///
/// The header conflated two different control kinds behind one
/// accent-filled paint: the Select/Blade tool radio group (exactly
/// one pressed) and the independent Snap/Linked toggles (each
/// pressed on its own). The kinds now resolve to different
/// [`HeaderButtonStyle`] rows via [`header_button_style`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderButtonKind {
    /// Tool radio button (Select/Blade): exactly one of the group is
    /// pressed at a time. Pressed paints the filled accent (the
    /// current `selectable_label` look).
    ToolRadio,
    /// Independent toggle button (Snap/Linked): pressed stands
    /// alone. On paints accent text plus an underline indicator and
    /// no rest fill — never the tool's solid accent fill.
    Toggle,
}

/// Resting fill treatment of a header button in
/// [`HeaderButtonStyle`]. Pure descriptor; the caller maps each
/// variant to its theme colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderButtonFill {
    /// No fill at rest (transparent / panel background).
    None,
    /// Soft accent tint (the web active-button background token):
    /// used only as the hover fill for inactive tools and for
    /// toggles in either state.
    SoftAccent,
    /// Solid accent fill, reserved for the pressed tool radio.
    Accent,
}

/// Text colour treatment of a header button in
/// [`HeaderButtonStyle`]. Pure descriptor; the caller maps each
/// variant to its theme colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderButtonText {
    /// The caller's default (unpressed) text colour.
    Default,
    /// Accent-coloured text: the on-toggle treatment, mirroring the
    /// web `TLTool` active `text-accent` class.
    Accent,
    /// Text readable on the solid accent fill (pressed tool radio).
    OnAccent,
}

/// Extra indicator painted inside a header button's rect in
/// [`HeaderButtonStyle`]. Pure descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderButtonIndicator {
    /// No extra indicator.
    None,
    /// A line along the inside bottom of the button rect (see
    /// [`HEADER_TOGGLE_INDICATOR_THICKNESS_PX`]), inset from the
    /// bottom edge by its own thickness. Painted only in accent.
    Underline,
}

/// Thickness of the on-toggle underline indicator
/// ([`HeaderButtonIndicator::Underline`]), in points (T2695).
pub const HEADER_TOGGLE_INDICATOR_THICKNESS_PX: f32 = 2.0;

/// Visual treatment of one timeline panel-header button (T2695,
/// T2632 N6): the pure result of [`header_button_style`]. Semantic
/// only — no theme colours — so the app-owned header (see
/// [`TimelineTool`]) maps `fill`/`hover_fill`/`text`/`indicator`
/// onto its live visuals while keeping its existing widget, hit
/// rect, hover text and click assignment unchanged.
///
/// Web evidence: web `TLTool` (`Timeline.tsx`) is a ghost button
/// whose `active` state is accent text (`text-accent`,
/// `aria-pressed`) over a soft accent background
/// (`--accent-soft`, `reference-workspace.css`), with divider spans
/// separating the tool radio group from the Snap/Linked toggles.
/// Natively the solid accent fill stays reserved for the pressed
/// tool (the existing `selectable_label` paint); an on toggle takes
/// the web's accent text plus an underline instead, and the web's
/// soft tint is demoted to the toggle's hover fill — so at rest a
/// selected tool and an on toggle can never read as the same blue
/// state. Pure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderButtonStyle {
    /// Which control kind this treatment belongs to.
    pub kind: HeaderButtonKind,
    /// Whether the button is pressed (tool selected / toggle on).
    pub pressed: bool,
    /// Fill painted at rest.
    pub fill: HeaderButtonFill,
    /// Text colour treatment.
    pub text: HeaderButtonText,
    /// Extra indicator painted inside the button rect.
    pub indicator: HeaderButtonIndicator,
    /// Fill painted while hovered (the pressed tool keeps its solid
    /// accent; every other state takes the soft accent tint).
    pub hover_fill: HeaderButtonFill,
}

/// Style descriptor for one timeline panel-header button (T2695,
/// T2632 N6): tool radio vs toggle, pressed vs not. Pure — see
/// [`HeaderButtonStyle`] for the treatment table and web evidence.
///
/// | kind | pressed | fill | text | indicator | hover fill |
/// |---|---|---|---|---|---|
/// | tool radio | yes | accent | on-accent | none | accent |
/// | tool radio | no | none | default | none | soft accent |
/// | toggle | yes (on) | none | accent | underline | soft accent |
/// | toggle | no (off) | none | default | none | soft accent |
pub fn header_button_style(kind: HeaderButtonKind, pressed: bool) -> HeaderButtonStyle {
    match (kind, pressed) {
        (HeaderButtonKind::ToolRadio, true) => HeaderButtonStyle {
            kind,
            pressed,
            fill: HeaderButtonFill::Accent,
            text: HeaderButtonText::OnAccent,
            indicator: HeaderButtonIndicator::None,
            hover_fill: HeaderButtonFill::Accent,
        },
        (HeaderButtonKind::ToolRadio, false) => HeaderButtonStyle {
            kind,
            pressed,
            fill: HeaderButtonFill::None,
            text: HeaderButtonText::Default,
            indicator: HeaderButtonIndicator::None,
            hover_fill: HeaderButtonFill::SoftAccent,
        },
        (HeaderButtonKind::Toggle, true) => HeaderButtonStyle {
            kind,
            pressed,
            fill: HeaderButtonFill::None,
            text: HeaderButtonText::Accent,
            indicator: HeaderButtonIndicator::Underline,
            hover_fill: HeaderButtonFill::SoftAccent,
        },
        (HeaderButtonKind::Toggle, false) => HeaderButtonStyle {
            kind,
            pressed,
            fill: HeaderButtonFill::None,
            text: HeaderButtonText::Default,
            indicator: HeaderButtonIndicator::None,
            hover_fill: HeaderButtonFill::SoftAccent,
        },
    }
}

/// Style for one Select/Blade header button given the current tool
/// (T2695): the [`HeaderButtonKind::ToolRadio`] row, pressed exactly
/// when `button` is `tool`. Pure.
pub fn tool_header_button_style(tool: TimelineTool, button: TimelineTool) -> HeaderButtonStyle {
    header_button_style(HeaderButtonKind::ToolRadio, tool == button)
}

/// Style for a Snap/Linked-style header toggle (T2695): the
/// [`HeaderButtonKind::Toggle`] row for `on`. Pure.
pub fn toggle_header_button_style(on: bool) -> HeaderButtonStyle {
    header_button_style(HeaderButtonKind::Toggle, on)
}

/// One painted transition span: `(start_sec, end_sec, track)` —
/// the triple stored in [`TimelineState::transition_spans`] and
/// matched to its cut pair by [`resolve_transition_span`].
pub type TransitionSpan = (f32, f32, usize);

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
    /// Whether clip drags snap to nearby targets (see
    /// [`snap_start_sec`]). Defaults to `true`; when `false`, drags
    /// use a zero snap threshold (see
    /// [`TimelineState::snap_threshold_sec`]) so clips move freely,
    /// subject only to clamping. Plain `N` while the timeline keys
    /// are active flips this in the widget (see
    /// [`snap_toggle_requested`]); a caller may also set it directly
    /// in its own panel chrome, like the zoom slider described above.
    pub snap_enabled: bool,
    /// Timeline markers painted on the ruler as diamonds at their
    /// [`crate::markers::MarkerView::time_sec`] (see [`marker_x`]),
    /// with the label shown on hover. Empty by default (nothing
    /// painted); the caller owns the list (e.g. mirroring
    /// `markers::MarkersPanelState::markers`, converted from
    /// `f64` model times at this boundary) and may set/replace it
    /// between frames. Marker times are sanitized when painted
    /// (non-finite/negative read as `0.0`; past the painted timeline
    /// end are skipped), so no invariant is required of the caller.
    pub markers: Vec<crate::markers::MarkerView>,
    /// Transition spans to paint over their track rows (T2329,
    /// MIGRATION 3.6.4): `(start_sec, end_sec, track)` triples
    /// locating one transition zone per entry, painted as a
    /// translucent overlay with edge lines at both ends after the
    /// clips and before the playhead (see [`transition_span_rect`]).
    /// Empty by default (nothing painted, exactly the pre-T2329
    /// behaviour); the caller owns the list and may set/replace it
    /// between frames (e.g. `app.rs` derives one aligned span per
    /// stored cut of `crate::transitions::TransitionsState` via
    /// `crate::transitions::transition_window_at_cut(cut, duration,
    /// cut.alignment)` — centred
    /// `[cut - duration / 2, cut + duration / 2]` for Center cuts,
    /// `[cut, cut + duration]` for Start, `[cut - duration, cut]`
    /// for End; T2413). Spans are sanitized when
    /// painted: a span on a track at/past the painted row count, or
    /// with non-finite/empty/inverted bounds, is skipped, and the
    /// painted rect is clipped to the widget canvas — so no
    /// invariant is required of the caller. Since T2507 the movable
    /// edges of each painted span are also draggable grips (see
    /// [`transition_handle_rects`]): the cut/alignment behind a
    /// span is resolved from the clip pair on its track at grab
    /// time ([`resolve_transition_span`]), so a span with no
    /// resolvable neighbouring pair still paints but grows no
    /// grips, and drags report through
    /// [`TimelineOutcome::preview_transition_duration`] /
    /// [`TimelineOutcome::transition_duration_changed`].
    pub transition_spans: Vec<TransitionSpan>,
    /// Remote peers' playheads to paint on the timeline (T2383,
    /// struct form T2581): one [`PeerPlayhead`] per remote
    /// collaborator (the collab convention: `f64` seconds, e.g. the
    /// smoothed snapshot `app.rs` ticks into its own
    /// `peer_playheads` field every frame). Each entry paints as a
    /// 1.5px line in that peer's paint colour
    /// ([`PeerPlayhead::paint_color`]: its explicit `color_rgb`
    /// when set, else the deterministic label hash
    /// [`peer_playhead_color`]) down the track rows below the ruler
    /// plus a [`PLAYHEAD_TRIANGLE_HALF_WIDTH_PX`] ×
    /// [`PLAYHEAD_TRIANGLE_HEIGHT_PX`] triangle at the top of the
    /// ruler, after the clips and before the local playhead (see
    /// [`peer_playhead_x`]); a non-empty label paints as a small
    /// name flag at the top of the line (see
    /// [`peer_playhead_flag_rect`]). Empty by default (nothing
    /// painted, exactly the pre-T2383 behaviour); the caller owns
    /// the list and replaces it wholesale each frame via
    /// [`Self::feed_peer_playheads`] (or
    /// [`Self::feed_peer_playhead_snapshot`] for the collab
    /// `(name, f64)` snapshot shape) — stale peers therefore prune
    /// themselves. Entries are sanitized when painted: a
    /// non-finite/negative second, or a second whose x lands left
    /// of the frozen header gutter or outside the canvas, is
    /// skipped — so no invariant is required of the caller.
    pub peer_playheads: Vec<PeerPlayhead>,
    /// Beat markers to paint on the ruler (T2626, MIGRATION 3.4.12
    /// remainder; native slice of web `BeatMarkerOverlay.tsx`): the
    /// typed persistence carrier [`crate::markers::BeatMarker`]
    /// (`model::TimelineBeatMarker` — `time`/`strength`/`index`/
    /// `is_downbeat`, no `id`), i.e. exactly
    /// `project.timeline.beat_markers`' element type. Each entry
    /// paints as a small subtle triangle on the ruler baseline at
    /// its time (see [`beat_marker_x`] / [`beat_marker_tick_points`]),
    /// downbeats larger with a dot at the apex
    /// ([`beat_marker_paint_color`]). Empty by default (nothing
    /// painted); the caller owns the list and replaces it wholesale
    /// via [`Self::feed_beat_markers`] (or
    /// [`Self::feed_beat_markers_from_model`] for the model's
    /// `Option<Vec<..>>` carrier shape). Entries are stored verbatim
    /// and sanitized when painted: a non-finite/negative time, a
    /// time past the painted timeline end or outside the visible
    /// range, or an x left of the frozen header gutter / outside
    /// the canvas is skipped — so no invariant is required of the
    /// caller; `strength`/`index` are carried but not painted.
    ///
    /// Wiring status (honest, T2626): the carrier is real — manual
    /// beats from the markers panel (T2100), loaded projects and
    /// [`crate::markers::beats_from_times`] all land in
    /// `Timeline.beat_markers` — but there is NO native
    /// beat-detection engine (no `BeatDetectionEngine` port;
    /// `Timeline.beat_analysis` remains an unported `Option<Value>`),
    /// and app.rs does not feed this field yet. The integrator site
    /// is one line beside its `feed_peer_playheads` call:
    /// `self.timeline.feed_beat_markers_from_model(
    /// project.timeline.beat_markers.as_deref())` (empty when there
    /// is no typed project); detection, if wanted, would run as an
    /// audio-analysis worker mirroring app.rs's
    /// `spawn_multicam_audio_analysis` / `spawn_waveform` patterns
    /// and write results into `Timeline.beat_markers` — all app.rs
    /// work, deliberately not done in this module.
    pub beat_markers: Vec<crate::markers::BeatMarker>,
    /// Track automation lanes to paint/edit (T2635, MIGRATION 3.4.12
    /// remainder): [`TimelineAutomationLane`] entries (one per
    /// `(track, kind)` the caller wants on the timeline), values in
    /// *model* semantics converted to `f32` at this boundary —
    /// volume is the absolute linear gain nominally `0..=4` (rest
    /// `1.0`) and pan `-1..=1` (rest `0.0`), i.e. exactly
    /// `model::Track::automation` (`TrackAutomation {volume, pan}`
    /// of `model::AutomationPoint {time, value}`) narrowed to
    /// `f32`. Distinct from the mixer-side lanes in
    /// `crate::mixer` (`AutomationPoint {time_sec, value_db}` dB
    /// *offsets* against the fader, per *audio-only mixer row*):
    /// timeline track indices are model track indices (the same
    /// numbering as [`TimelineClip::track`]), and a caller bridging
    /// to the mixer must convert with the row's fader as base (see
    /// `crate::mixer::model_volume_to_automation_offsets_with_base`)
    /// and translate through its `TrackMixerBinding`s; pan has no
    /// mixer lane at all (`Track.automation_mode` likewise paints
    /// nothing here). A lane only paints/interacts while its track
    /// is in [`Self::automation_expanded`]; entries are stored
    /// verbatim and sanitized when painted/hit-tested (see
    /// [`sanitized_timeline_automation_points`]), so no invariant is
    /// required of the caller. Empty by default (nothing painted);
    /// the caller owns the list and replaces it wholesale via
    /// [`Self::feed_automation_lanes`] (or
    /// [`Self::feed_automation_lanes_from_model`] for the model
    /// carrier shape).
    ///
    /// Wiring status (honest, T2635): this carrier and the lane
    /// paint/drag/add/delete intents below are real, but app.rs
    /// does not feed this field yet and does not apply the outcome
    /// intents (write them onto `Track.automation` points + refresh
    /// the mixer lanes + expand/collapse chrome are the app-side
    /// follow-ups — see the T2635 STOP-report). Until then an
    /// external caller can still drive the lane headlessly from
    /// `feed_automation_lanes_from_model` and read the intents.
    pub automation_lanes: Vec<TimelineAutomationLane>,
    /// Tracks whose automation lane strip is expanded (T2635):
    /// only these tracks' lanes paint (and interact) — see
    /// [`Self::automation_lanes`]. Missing entries read as
    /// collapsed. The caller sets/replaces it (e.g. from its own
    /// per-track chrome) or flips it via
    /// [`Self::toggle_automation_expanded`] /
    /// [`Self::set_automation_expanded`]; since T2707 this widget
    /// also paints its own expand toggle — the track headers'
    /// Automation (`Auto`) button, handled specially (drag-gated)
    /// in the header interaction pass. Empty by default = every
    /// lane collapsed = the pre-T2635 timeline exactly.
    pub automation_expanded: BTreeSet<usize>,
    /// Selected clip as an index into the clips slice, if any.
    /// This remains the primary/anchor selection: the widget's
    /// drags, trims, delete/duplicate/split keys, context menu and
    /// [`TimelineOutcome::selected`] reporting all act on and
    /// mirror this single index, exactly as before T2047.
    pub selected: Option<usize>,
    /// Multi-clip selection state (T1979, wired in T2047): the set
    /// of selected slice indices maintained alongside the primary
    /// [`Self::selected`]. The widget's clip-click branch writes
    /// it via [`Self::select_clip_only`] (plain click),
    /// [`Self::toggle_clip_selection`] (`Ctrl`/`Cmd`-only click)
    /// and [`Self::extend_selection_to`] (`Shift`-only click), and
    /// [`Self::select_clip`] (drag-start, secondary click and
    /// keyboard cycling) resets it to the singleton `{index}` so
    /// those single-select paths stay in sync. Invariant when
    /// those helpers mediate: `selected` is `Some(i)` only when
    /// `i` is in the set, and `None` exactly when the set is
    /// empty. Assigning the pub `selected` field directly (as
    /// `app.rs` does at its mirror sites) bypasses that sync —
    /// such a caller must route through the helpers (or accept a
    /// stale set, pruned only by [`SelectionSet::retain_within`]
    /// at the widget frame start / after [`timeline_ui_vec`]
    /// applies its edits; that prune drops indices
    /// `>= clips.len()` and never renumbers middle
    /// insert/delete shifts). Painting outlines the primary
    /// `selected`, its linked group, and every set member
    /// (outline only, T2056 — see [`clip_is_selection_outlined`]);
    /// read the full multi-selection via
    /// [`SelectionSet::selected_sorted`].
    pub selection_set: SelectionSet,
    /// Active tool (MIGRATION 3.4.3): [`TimelineTool::Select`] (the
    /// default) or [`TimelineTool::Blade`]. The caller may set it
    /// directly (e.g. from its own panel-chrome toolbar button — see
    /// [`TimelineTool`]); in the widget, plain `B` toggles it and
    /// plain `Esc` returns to `Select` (see [`tool_after_blade_key`] /
    /// [`tool_after_escape_key`]).
    pub tool: TimelineTool,
    /// Linked selection (T615): when `true` (the default), selecting a
    /// clip also selects every clip sharing its non-empty
    /// [`TimelineClip::group_id`] (see [`TimelineState::linked_indices`]
    /// and the free [`linked_indices`] helper). When `false`, selection
    /// is always the single [`Self::selected`] clip.
    pub linked_selection: bool,
    /// Per-track mixer state for the track headers (T616): one
    /// [`TrackMixerState`] per track row, indexed by track. This is
    /// the timeline-side owner of the headers' M/S buttons — the
    /// caller mirrors it into `mixer::MixerState` (or the project
    /// model) when it needs fader gains. Sized by
    /// [`Self::ensure_track_headers`] (called every frame from
    /// [`timeline_ui_readonly`]); grows with default entries and
    /// never shrinks, so a temporarily empty track keeps its toggles.
    pub track_mixer: Vec<TrackMixerState>,
    /// Per-track lock flags for the headers' Lock buttons, keyed by
    /// track index (model `Track.locked`). A missing entry (or
    /// `false`) means unlocked. Since T1767 a locked track's clips
    /// cannot be drag-moved/trimmed, blade-split or deleted from
    /// this widget (see [`can_edit_track`]); locking still only
    /// toggles this flag — selection and playback are unaffected.
    pub track_locked: BTreeMap<usize, bool>,
    /// Per-track hidden flags for the headers' Eye buttons, keyed by
    /// track index (model `Track.hidden`): `true` means the track is
    /// hidden (eye off), so clips on it paint dimmed. A missing entry
    /// (or `false`) means visible.
    pub track_hidden: BTreeMap<usize, bool>,
    /// Custom per-track header names, keyed by track index. Missing
    /// or empty entries fall back to [`default_track_name`].
    pub track_names: BTreeMap<usize, String>,
    /// Minimum number of track rows to paint (T2318): the widget
    /// paints `max(track_count(clips), min_track_rows)` rows (see
    /// [`effective_track_rows`]), so typed model tracks that have no
    /// clips yet still get a row + header instead of being invisible
    /// until a clip lands on them. `0` (the default) derives the row
    /// count from the clips alone, exactly as before. The caller sets
    /// this before each frame (e.g. `app.rs` from
    /// `project.timeline.tracks.len()`, `0` when there is no typed
    /// project — the clip-derived count then applies unchanged).
    pub min_track_rows: usize,
    /// Horizontal scroll offset in px (T944): the offset the timeline
    /// widget's [`egui::ScrollArea`] ended the last frame with
    /// (`ScrollAreaOutput.state.offset.x`, positive = scrolled
    /// right), captured by [`timeline_ui_readonly`] after every
    /// render and clamped via [`clamp_scroll_x`]. The widget writes
    /// it; callers should read (not assign) it — assign via
    /// [`Self::request_scroll_x`] instead.
    pub scroll_x_px: f64,
    /// Pending horizontal scroll request in px (T944), set via
    /// [`Self::request_scroll_x`] (sanitized to finite `>= 0.0`) and
    /// applied by the widget before its next
    /// [`egui::ScrollArea::show`] (`horizontal_scroll_offset`). `None` when no
    /// request is outstanding; the widget clears it after the apply
    /// attempt, whether or not egui's own end-of-frame clamp kept
    /// the requested offset in range.
    pub pending_scroll_x_px: Option<f64>,
    /// Active clip drag, if the pointer is currently dragging one.
    drag: Option<ClipDrag>,
    /// Active transition-span handle drag (T2507), if the pointer
    /// is currently dragging a span grip. Disjoint from `drag`: a
    /// grip press starts at most one of the two (the widget checks
    /// each against the other before latching either).
    transition_drag: Option<TransitionDrag>,
    /// Active automation-point drag (T2635), if the pointer is
    /// currently dragging a lane point. Disjoint from `drag` /
    /// `transition_drag` the same way (the widget checks each
    /// against the others before latching any).
    automation_drag: Option<AutomationPointDrag>,
    /// Active clip fade-handle drag (T2623), if the pointer is
    /// currently dragging a clip corner grip. Disjoint from `drag` /
    /// `transition_drag` / `automation_drag` (the widget checks each
    /// against the others before latching any).
    fade_drag: Option<FadeDrag>,
    /// Active clip gain-line drag (T2708), if the pointer is
    /// currently dragging a clip's gain line. Disjoint from `drag` /
    /// `transition_drag` / `fade_drag` / `automation_drag` (the
    /// widget checks each against the others before latching any).
    gain_drag: Option<GainDrag>,
}

impl Default for TimelineState {
    fn default() -> Self {
        Self {
            px_per_sec: DEFAULT_PX_PER_SEC,
            playhead_sec: 0.0,
            duration_sec: 0.0,
            snap_enabled: true,
            markers: Vec::new(),
            transition_spans: Vec::new(),
            peer_playheads: Vec::new(),
            beat_markers: Vec::new(),
            automation_lanes: Vec::new(),
            automation_expanded: BTreeSet::new(),
            selected: None,
            selection_set: SelectionSet::default(),
            tool: TimelineTool::Select,
            linked_selection: true,
            track_mixer: Vec::new(),
            track_locked: BTreeMap::new(),
            track_hidden: BTreeMap::new(),
            track_names: BTreeMap::new(),
            min_track_rows: 0,
            scroll_x_px: 0.0,
            pending_scroll_x_px: None,
            drag: None,
            transition_drag: None,
            fade_drag: None,
            gain_drag: None,
            automation_drag: None,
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

    /// Feed this frame's remote peer playheads (T2581): replaces
    /// [`Self::peer_playheads`] wholesale, so a peer absent from
    /// `peers` (left / disconnected / presence pruned upstream)
    /// stops painting immediately — the caller owns identity and
    /// pruning and feeds the full current set every frame (app.rs
    /// mirrors its smoothed collab snapshot here before the widget
    /// call). Entries are stored verbatim; painting sanitizes
    /// (non-finite/negative/off-canvas seconds skip).
    pub(crate) fn feed_peer_playheads(
        &mut self,
        peers: impl IntoIterator<Item = PeerPlayhead>,
    ) {
        self.peer_playheads = peers.into_iter().collect();
    }

    /// Feed peer playheads from the collab smoothed snapshot shape
    /// (`(name, current_sec)` pairs, e.g.
    /// `CollabSession::peer_playheads_snapshot` mirrored by app.rs)
    /// (T2581): the snapshot bridge for [`Self::feed_peer_playheads`]
    /// — each pair becomes a [`PeerPlayhead`] with `color_rgb: None`
    /// (paint colour falls back to the deterministic label hash, see
    /// [`peer_color_index`]), in snapshot order. Like the canonical
    /// feed this replaces the whole vec, pruning stale peers; feed
    /// an empty snapshot to clear. Callers holding presence colours
    /// should build [`PeerPlayhead`]s directly (see
    /// [`PeerPlayhead::with_color_rgb`]) and use
    /// [`Self::feed_peer_playheads`] instead.
    pub(crate) fn feed_peer_playhead_snapshot(&mut self, snapshot: &[(String, f64)]) {
        self.feed_peer_playheads(
            snapshot
                .iter()
                .map(|(name, sec)| PeerPlayhead::new(*sec, name.clone())),
        );
    }

    /// Feed this frame's beat markers (T2626): replaces
    /// [`Self::beat_markers`] wholesale, mirroring
    /// [`Self::feed_peer_playheads`] — a beat absent from `markers`
    /// (deleted in the markers panel, project switched) stops
    /// painting immediately, so the caller feeds the full current
    /// set every frame (app.rs would mirror
    /// `project.timeline.beat_markers` here before the widget call;
    /// that wiring is NOT done yet — see the [`Self::beat_markers`]
    /// field docs). Entries are stored verbatim; painting sanitizes
    /// (non-finite/negative/off-canvas times skip).
    pub(crate) fn feed_beat_markers(
        &mut self,
        markers: impl IntoIterator<Item = crate::markers::BeatMarker>,
    ) {
        self.beat_markers = markers.into_iter().collect();
    }

    /// Feed beat markers from the persistence carrier shape
    /// (`Timeline.beat_markers: Option<Vec<BeatMarker>>`, T2626):
    /// the model bridge for [`Self::feed_beat_markers`] — `Some`
    /// clones the slice in order, `None` (no typed project / no
    /// beats stored) clears, exactly like feeding an empty iterator.
    /// This is the intended app.rs wiring one-liner (see the
    /// [`Self::beat_markers`] field docs).
    pub(crate) fn feed_beat_markers_from_model(
        &mut self,
        markers: Option<&[crate::markers::BeatMarker]>,
    ) {
        self.feed_beat_markers(markers.unwrap_or(&[]).iter().cloned());
    }

    /// Feed this frame's track automation lanes (T2635): replaces
    /// [`Self::automation_lanes`] wholesale, mirroring
    /// [`Self::feed_peer_playheads`] — a lane absent from `lanes`
    /// stops painting immediately, so the caller feeds the full
    /// current set every frame. Entries are stored verbatim;
    /// painting/hit-testing sanitizes (see
    /// [`sanitized_timeline_automation_points`]). Expanded state
    /// ([`Self::automation_expanded`]) is NOT touched: a lane only
    /// paints while its track stays expanded across feeds.
    pub(crate) fn feed_automation_lanes(
        &mut self,
        lanes: impl IntoIterator<Item = TimelineAutomationLane>,
    ) {
        self.automation_lanes = lanes.into_iter().collect();
    }

    /// Feed track automation lanes from the model carrier shape
    /// (T2635): [`automation_lanes_from_model_tracks`] over
    /// `tracks` — `track.automation.volume` / `.pan` become
    /// `Volume` / `Pan` lanes keyed by the track's slice index
    /// (the timeline track numbering, see
    /// [`TimelineClip::track`]), `f64` times/values narrowed to
    /// `f32` verbatim (painting sanitizes). `None` automation (or
    /// an absent volume/pan lane) produces no lane for that
    /// kind/track; `automation_mode` is ignored (no read-mode
    /// gating is modelled timeline-side). This is the intended
    /// app.rs wiring one-liner (see the [`Self::automation_lanes`]
    /// field docs; NOT wired there yet).
    pub(crate) fn feed_automation_lanes_from_model(&mut self, tracks: &[crate::model::Track]) {
        self.automation_lanes = automation_lanes_from_model_tracks(tracks);
    }

    /// Whether `track`'s automation lane strip is expanded
    /// (T2635, see [`Self::automation_expanded`]). Pure: never
    /// mutates.
    pub fn automation_expanded_for(&self, track: usize) -> bool {
        self.automation_expanded.contains(&track)
    }

    /// Set whether `track`'s automation lane strip is expanded
    /// (T2635): inserts/removes `track` in
    /// [`Self::automation_expanded`]. Only that track's flag
    /// changes.
    pub fn set_automation_expanded(&mut self, track: usize, expanded: bool) {
        if expanded {
            self.automation_expanded.insert(track);
        } else {
            self.automation_expanded.remove(&track);
        }
    }

    /// Flip `track`'s automation-lane expanded flag (T2635) and
    /// return the new value — the caller-chrome toggle handler and,
    /// since T2707, the handler the track headers' Automation button
    /// calls (drag-gated there; see the header interaction pass).
    pub fn toggle_automation_expanded(&mut self, track: usize) -> bool {
        let expanded = !self.automation_expanded_for(track);
        self.set_automation_expanded(track, expanded);
        expanded
    }

    /// Request a horizontal scroll to `x` px (T944): records a
    /// pending offset in [`Self::pending_scroll_x_px`], sanitized to
    /// finite `>= 0.0` with the same rules as [`clamp_scroll_x`]'s
    /// value sanitization (negative or non-finite `x` becomes `0.0`,
    /// i.e. scroll to the start). No upper clamp is applied here —
    /// the widget does not know the scrollable maximum before egui
    /// lays the content out; the next [`timeline_ui_readonly`] call
    /// applies the request via `ScrollArea::horizontal_scroll_offset`, egui
    /// clamps its persisted offset to the scrollable range at the
    /// end of the frame, and the resulting offset is captured into
    /// [`Self::scroll_x_px`]. Does not itself change `scroll_x_px`;
    /// a later request overwrites an unconsumed earlier one.
    pub fn request_scroll_x(&mut self, x: f64) {
        self.pending_scroll_x_px = Some(sanitize_scroll_x_px(x));
    }

    /// Take the pending horizontal scroll request (T944), leaving
    /// [`Self::pending_scroll_x_px`] as `None`. Returns whatever was
    /// stored verbatim — requests made through
    /// [`Self::request_scroll_x`] are already sanitized to finite
    /// `>= 0.0`, but a value assigned directly to the pub field is
    /// returned as-is (the widget sanitizes again before applying
    /// it). The widget consumes the request itself every frame via
    /// this method; callers normally only need it to inspect/cancel
    /// an outstanding request.
    pub fn take_pending_scroll_x(&mut self) -> Option<f64> {
        self.pending_scroll_x_px.take()
    }

    /// Whether a clip drag is currently in progress.
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Index of the clip being dragged, if any.
    pub fn dragging_clip(&self) -> Option<usize> {
        self.drag.map(|drag| drag.clip_index)
    }

    /// Whether a transition-span handle drag is currently in
    /// progress (T2507).
    pub fn is_dragging_transition_handle(&self) -> bool {
        self.transition_drag.is_some()
    }

    /// Whether a clip fade-handle drag is currently in progress
    /// (T2623).
    pub fn is_dragging_fade_handle(&self) -> bool {
        self.fade_drag.is_some()
    }

    /// Whether a clip gain-line drag is currently in progress
    /// (T2708).
    pub fn is_dragging_gain_line(&self) -> bool {
        self.gain_drag.is_some()
    }

    /// Whether a track-automation point drag is currently in
    /// progress (T2635).
    pub fn is_dragging_automation_point(&self) -> bool {
        self.automation_drag.is_some()
    }

    /// Indices selected together with [`Self::selected`] (T615): when
    /// [`Self::linked_selection`] is on, delegates to the free
    /// [`linked_indices`] helper (every clip sharing the selected
    /// clip's non-empty `group_id`, in slice order); when it is off,
    /// just the selected clip itself. Empty when nothing is selected
    /// or the selection is stale (past the end of `clips`).
    pub fn linked_indices(&self, clips: &[TimelineClip]) -> Vec<usize> {
        if !self.linked_selection {
            return match self.selected {
                Some(index) if index < clips.len() => vec![index],
                _ => Vec::new(),
            };
        }
        linked_indices(clips, self.selected)
    }

    /// Select the clip at `index` (the widget's drag-start,
    /// context-menu and keyboard-cycling entry point — the primary
    /// click branch uses [`Self::select_clip_only`] instead, to
    /// dispatch on click modifiers): sets the primary
    /// [`Self::selected`] clip, from which
    /// [`Self::linked_indices`] derives the linked group when
    /// [`Self::linked_selection`] is on, and resets
    /// [`Self::selection_set`] to exactly `{index}` (T2047, via
    /// [`Self::select_clip_only`]) so these single-select paths
    /// never leave a stale multi-selection behind. Returns `true`
    /// when the index is in range; an out-of-range index leaves
    /// both selections unchanged and returns `false`.
    pub fn select_clip(&mut self, clips: &[TimelineClip], index: usize) -> bool {
        if index >= clips.len() {
            return false;
        }
        self.select_clip_only(index);
        true
    }

    /// Select exactly `index` and nothing else (T2047, the
    /// plain-click primitive): [`Self::selection_set`] becomes
    /// `{index}` and [`Self::selected`] becomes `Some(index)`.
    /// Like the [`SelectionSet`] primitives it consults no clips
    /// slice, so any `usize` may be stored (the widget only calls
    /// it with an enumerated, in-range index; prune with
    /// [`SelectionSet::retain_within`] once a slice length is
    /// known). Contrast [`Self::select_clip`], the bounds-checked
    /// variant taking a slice.
    pub fn select_clip_only(&mut self, index: usize) {
        self.selection_set.select(index);
        self.selected = Some(index);
    }

    /// Toggle `index` in the multi-selection (T2047, the
    /// `Ctrl`/`Cmd`-click primitive): delegates to
    /// [`SelectionSet::toggle`], then re-derives the primary
    /// [`Self::selected`] as follows — when `index` is now
    /// selected, `selected` tracks the last clicked index
    /// (`Some(index)`, even when it is not the largest selected
    /// index); when `index` was toggled off, `selected` becomes
    /// `selection_set.selected_sorted().last()` — the largest
    /// remaining selected index, or `None` when the set is now
    /// empty. (So toggling off a non-primary member still moves
    /// the primary to that largest remaining index; that is the
    /// documented rule, pinned by tests.) No clips slice is
    /// consulted, so any `usize` may be toggled.
    pub fn toggle_clip_selection(&mut self, index: usize) {
        if self.selection_set.toggle(index) {
            self.selected = Some(index);
        } else {
            self.selected = self.selection_set.selected_sorted().last().copied();
        }
    }

    /// Extend the multi-selection from the primary selection to
    /// `target` (T2047, the `Shift`-click primitive): the anchor
    /// is the current [`Self::selected`] (or `target` itself when
    /// nothing is selected), the inclusive slice-index range
    /// `anchor..=target` is unioned into [`Self::selection_set`]
    /// via [`SelectionSet::extend_range`] (indices already
    /// selected outside the range are kept — this extends, it
    /// does not replace-with-range), and `selected` becomes
    /// `Some(target)`. Because the primary moves to `target`, a
    /// second extend anchors at the previous target (chained
    /// extends), not at the original anchor. No clips slice is
    /// consulted: the range is not clamped to any clip list, so
    /// indices past the end are stored until
    /// [`SelectionSet::retain_within`] prunes them.
    pub fn extend_selection_to(&mut self, target: usize) {
        let anchor = self.selected.unwrap_or(target);
        self.selection_set.extend_range(anchor, target);
        self.selected = Some(target);
    }

    fn sanitized_px_per_sec(&mut self) -> f32 {
        self.px_per_sec = sanitize_px_per_sec(self.px_per_sec);
        self.px_per_sec
    }

    /// Snap threshold in seconds for a drag at zoom `px_per_sec`:
    /// [`SNAP_THRESHOLD_PX`] worth of seconds while
    /// [`snap_enabled`](Self::snap_enabled) is on, and `0.0` -- which
    /// disables snapping in [`snap_start_sec`] (clamping still
    /// applies) -- when it is off or `px_per_sec` is invalid.
    pub fn snap_threshold_sec(&self, px_per_sec: f32) -> f32 {
        if !self.snap_enabled || !px_per_sec_is_valid(px_per_sec) {
            0.0
        } else {
            SNAP_THRESHOLD_PX / px_per_sec
        }
    }

    // -- track headers (T616) -------------------------------------------
    // Thin wrappers over the free pure helpers below, applied to this
    // state's own `track_mixer` / lock / hidden / name collections.
    // Every toggle touches only its own track: muting track A never
    // changes track B's gain, mute, solo, lock or hidden flags.

    /// Grow [`Self::track_mixer`] with default entries until it covers
    /// `track_count` tracks. Existing entries (and all map entries)
    /// are preserved verbatim; the vec never shrinks.
    pub fn ensure_track_headers(&mut self, track_count: usize) {
        while self.track_mixer.len() < track_count {
            self.track_mixer.push(TrackMixerState::default());
        }
    }

    /// Header name for `track`: the custom [`Self::track_names`]
    /// entry when present and non-empty, else [`default_track_name`].
    pub fn track_name(&self, track: usize) -> String {
        track_display_name(&self.track_names, track)
    }

    /// Set (or, for an empty name, clear) the custom header name of
    /// `track`. Other tracks' names are untouched.
    pub fn set_track_name(&mut self, track: usize, name: impl Into<String>) {
        let name = name.into();
        if name.is_empty() {
            self.track_names.remove(&track);
        } else {
            self.track_names.insert(track, name);
        }
    }

    /// Whether `track` is muted (its header M button). Tracks past
    /// the end of [`Self::track_mixer`] read as unmuted.
    pub fn track_muted(&self, track: usize) -> bool {
        track_is_muted(&self.track_mixer, track)
    }

    /// Whether `track` is soloed (its header S button).
    pub fn track_soloed(&self, track: usize) -> bool {
        track_is_soloed(&self.track_mixer, track)
    }

    /// Whether `track` is locked (its header Lock button). Missing
    /// map entries read as unlocked.
    pub fn track_locked(&self, track: usize) -> bool {
        track_is_locked(&self.track_locked, track)
    }

    /// Whether clips on `track` may be edited (T1767): the negation
    /// of [`Self::track_locked`]. See the free [`can_edit_track`]
    /// helper for the out-of-range rule (no lock entry = editable).
    pub fn can_edit_track(&self, track: usize) -> bool {
        !self.track_locked(track)
    }

    /// Whether `track` is hidden (its header Eye button off).
    /// Missing map entries read as visible.
    pub fn track_hidden(&self, track: usize) -> bool {
        track_is_hidden(&self.track_hidden, track)
    }

    /// Whether `track` is visible — the negation of
    /// [`Self::track_hidden`], i.e. the Eye button's on state.
    pub fn track_visible(&self, track: usize) -> bool {
        !self.track_hidden(track)
    }

    /// Toggle `track`'s mute flag in [`Self::track_mixer`], growing
    /// the vec with defaults first when needed. Returns the new
    /// muted value. No other track (or flag) is affected.
    pub fn toggle_track_mute(&mut self, track: usize) -> bool {
        self.ensure_track_headers(track + 1);
        toggle_track_mute(&mut self.track_mixer, track).unwrap_or(false)
    }

    /// Toggle `track`'s solo flag in [`Self::track_mixer`], growing
    /// the vec with defaults first when needed. Returns the new
    /// soloed value. No other track (or flag) is affected.
    pub fn toggle_track_solo(&mut self, track: usize) -> bool {
        self.ensure_track_headers(track + 1);
        toggle_track_solo(&mut self.track_mixer, track).unwrap_or(false)
    }

    /// Toggle `track`'s entry in [`Self::track_locked`]. Returns the
    /// new locked value. No other track is affected.
    pub fn toggle_track_locked(&mut self, track: usize) -> bool {
        toggle_track_locked(&mut self.track_locked, track)
    }

    /// Toggle `track`'s entry in [`Self::track_hidden`] (the Eye
    /// button). Returns the new hidden value (`true` = eye off).
    /// No other track is affected.
    pub fn toggle_track_hidden(&mut self, track: usize) -> bool {
        toggle_track_hidden(&mut self.track_hidden, track)
    }

    /// Toggle `track`'s visibility (the Eye button). Returns the new
    /// visible value — the negation of [`Self::toggle_track_hidden`]'s
    /// return.
    pub fn toggle_track_eye(&mut self, track: usize) -> bool {
        !self.toggle_track_hidden(track)
    }

    /// Whether header `button` of `track` is in its on/active state
    /// (the highlighted paint state): Mute = [`Self::track_muted`],
    /// Solo = [`Self::track_soloed`], Lock = [`Self::track_locked`],
    /// Eye = [`Self::track_visible`] (on = visible), Automation =
    /// [`Self::automation_expanded_for`] (on = lane strip expanded,
    /// T2707). Pure.
    pub fn track_header_button_active(&self, track: usize, button: TrackHeaderButton) -> bool {
        match button {
            TrackHeaderButton::Mute => self.track_muted(track),
            TrackHeaderButton::Solo => self.track_soloed(track),
            TrackHeaderButton::Lock => self.track_locked(track),
            TrackHeaderButton::Eye => self.track_visible(track),
            TrackHeaderButton::Automation => self.automation_expanded_for(track),
        }
    }

    /// Toggle header `button` of `track` via the matching
    /// `toggle_track_*` method and return the button's new active
    /// state (see [`Self::track_header_button_active`]; for Eye that
    /// is the new *visible* value). No other track (or flag) is
    /// affected. Automation is deliberately a NO-OP here (T2707): it
    /// returns the track's current expanded state unchanged, because
    /// the widget's header interaction pass handles that button
    /// specially — [`Self::toggle_automation_expanded`] gated on no
    /// clip/transition/fade/automation-point drag being in progress
    /// (the T2640 gate) — so a direct call must not bypass the gate.
    pub fn toggle_track_header_button(&mut self, track: usize, button: TrackHeaderButton) -> bool {
        match button {
            TrackHeaderButton::Mute => self.toggle_track_mute(track),
            TrackHeaderButton::Solo => self.toggle_track_solo(track),
            TrackHeaderButton::Lock => self.toggle_track_locked(track),
            TrackHeaderButton::Eye => self.toggle_track_eye(track),
            TrackHeaderButton::Automation => self.automation_expanded_for(track),
        }
    }
}

/// What a primary clip click does to the selection (T2047), by
/// exact modifiers — see [`clip_click_selection_action`]. Private:
/// the widget's click branch is the only consumer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipClickSelectionAction {
    /// Plain single-select: [`TimelineState::select_clip_only`].
    SelectOnly,
    /// Toggle membership: [`TimelineState::toggle_clip_selection`].
    Toggle,
    /// Extend the range from the primary:
    /// [`TimelineState::extend_selection_to`].
    Extend,
}

/// Pure exact-modifier dispatch for a primary clip click (T2047):
/// the [`ClipClickSelectionAction`] for one click whose modifiers
/// the caller read from egui's input, with `cmd` collapsed as
/// `ctrl || command || mac_cmd` (the convention at the
/// editing-key site in `timeline_ui_readonly` and in
/// [`apply_timeline_editing_key_presses`]).
///
/// | Modifiers | Action |
/// |---|---|
/// | none | `SelectOnly` |
/// | `Ctrl`/`Cmd` only | `Toggle` |
/// | `Shift` only | `Extend` |
/// | `Alt` present, or `Ctrl`/`Cmd`+`Shift` (any others) | `SelectOnly` |
///
/// The last row is the documented fallback, mirroring the blade
/// helpers' exactness (`Ctrl`/`Cmd` and `Shift` are each
/// recognised only alone; see [`snap_toggle_requested`]) while
/// preserving the pre-T2047 behaviour that every primary clip
/// click selected the clicked clip: an unrecognised chord
/// single-selects instead of toggling/extending, so a click
/// never *deselects* by falling through. Pure.
fn clip_click_selection_action(cmd: bool, alt: bool, shift: bool) -> ClipClickSelectionAction {
    if cmd && !alt && !shift {
        ClipClickSelectionAction::Toggle
    } else if shift && !alt && !cmd {
        ClipClickSelectionAction::Extend
    } else {
        ClipClickSelectionAction::SelectOnly
    }
}

/// A clip move reported by the widget: clip `clip_index` should start
/// at `start_sec` on track `track` (T2188: equal to the clip's current
/// track for same-track moves and keyboard nudges). Readonly callers
/// should apply it via [`apply_clip_move`] rather than writing
/// `start_sec`/`track` blindly, so a cross-track drop overlapping the
/// target track is rejected untouched.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipMove {
    pub clip_index: usize,
    pub start_sec: f32,
    /// Target track row (T2188 cross-track drags).
    pub track: usize,
}

/// A clip trim reported by the widget: clip `clip_index` should span
/// `[start_sec, start_sec + duration_sec)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipTrim {
    pub clip_index: usize,
    pub start_sec: f32,
    pub duration_sec: f32,
}

/// A transition-duration edit reported by the widget (T2507): the
/// transition at cut `cut_index` on track `track` should last
/// `new_duration_sec` seconds. Reported live while a span grip is
/// dragged as [`TimelineOutcome::preview_transition_duration`] and
/// once more on release as
/// [`TimelineOutcome::transition_duration_changed`], mirroring the
/// `preview_trim`/`trimmed_clip` pair. This widget owns no
/// transition cuts, so no variant applies it to the clips slice:
/// the caller maps it onto its transition state (e.g. `app.rs`
/// stores it on the cut at `cut_index` of `transitions_track` and
/// writes it back through its existing transition write-back).
///
/// `new_duration_sec` is already clamped timeline-side (panel/
/// per-kind bounds and the neighbours' aligned handles — see
/// [`transition_duration_at_handle`]), in this module's `f32`
/// seconds; callers holding `f64` durations cast once at that
/// boundary. [`TimelineClip`] carries no clip id, so the clip after
/// the cut is identified by its slice index (`after_clip_index`,
/// the pair's second clip in [`ResolvedTransitionSpan`]) rather
/// than by id; `cut_index` (the pair's index among the track's
/// clips, in slice order) is the id the transition state keys on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionDurationChanged {
    /// Track row of the cut.
    pub track: usize,
    /// Cut index on that track: pair `cut_index`/`cut_index + 1` of
    /// the track's clips in slice order (see
    /// [`resolve_transition_span`]).
    pub cut_index: usize,
    /// Slice index of the clip immediately after the cut.
    pub after_clip_index: usize,
    /// New transition duration in seconds, clamped (see the struct
    /// docs).
    pub new_duration_sec: f32,
}

/// A clip fade-duration edit reported by the widget (T2623): clip
/// `clip_index` on track `track` should fade in over
/// `new_fade_in_sec` seconds and out over `new_fade_out_sec` seconds.
/// Reported live while a corner grip is dragged as
/// [`TimelineOutcome::preview_fade_changed`] and once more on release
/// as [`TimelineOutcome::fade_duration_changed`], mirroring the
/// `preview_trim`/`trimmed_clip` pair and the transition-grip pair.
///
/// Both durations are always carried (the pair is absolute seconds,
/// not a delta): the side whose grip was grabbed moves, the other
/// side repeats its grab-time value, so applying a report is an
/// idempotent field write. Both are already clamped timeline-side
/// (`0.0..=duration / 2`, pair-clamped — see
/// [`fade_duration_at_handle`]), in this module's `f32` seconds; a
/// caller holding the `f64` model (`model::ClipFade`) casts once at
/// its boundary. [`timeline_ui`] / [`timeline_ui_vec`] apply the
/// report to the mirror clip's `fade_in_sec` / `fade_out_sec` live
/// (like a trim); [`timeline_ui_readonly`] only reports it. Writing
/// either report through to the typed model is the caller's job —
/// this widget owns no model clips, so no variant does it (see the
/// module docs for the exact `app.rs` apply snippet).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipFadeDurationChanged {
    /// Slice index of the faded clip.
    pub clip_index: usize,
    /// Track row of the clip at grab time.
    pub track: usize,
    /// New fade-in duration in seconds, clamped (see the struct docs).
    pub new_fade_in_sec: f32,
    /// New fade-out duration in seconds, clamped (see the struct docs).
    pub new_fade_out_sec: f32,
}

/// A clip gain edit reported by the widget (T2708): clip
/// `clip_index` on track `track` should play at linear gain
/// `new_volume`. Reported live while the clip's gain line is
/// dragged as [`TimelineOutcome::preview_gain_changed`] and once
/// more on release as [`TimelineOutcome::gain_changed`], mirroring
/// the `preview_fade_changed` / `fade_duration_changed` pair.
///
/// `new_volume` is an absolute linear gain (rest `1.0` = unity),
/// already clamped timeline-side to `0.0..=4.0` (see
/// [`sanitize_clip_gain`]), in this module's `f32`; a caller holding
/// the `f64` model (`model::Clip::volume`) casts once at its
/// boundary. [`timeline_ui`] / [`timeline_ui_vec`] apply the report
/// to the mirror clip's `volume` live (like a fade);
/// [`timeline_ui_readonly`] only reports it. Writing the final
/// value through to the typed model is the caller's job — this
/// widget owns no model clips, so no variant does it (see the
/// module docs for the exact `app.rs` apply snippet). Divergence
/// from web: the web gain line edits volume-*automation points*,
/// not this scalar (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipGainChanged {
    /// Slice index of the gained clip.
    pub clip_index: usize,
    /// Track row of the clip at grab time.
    pub track: usize,
    /// New linear clip gain, clamped (see the struct docs).
    pub new_volume: f32,
}

/// An automation-point edit reported by the widget (T2635): on
/// track `track`'s [`AutomationLaneKind`] lane, the point
/// `previous` (the grabbed point; `None` = a point *added* by a
/// lane click) should now be `current`. Reported live while a
/// point is dragged as
/// [`TimelineOutcome::preview_automation_point_changed`] and once
/// more on release as
/// [`TimelineOutcome::automation_point_changed`] (a discrete
/// lane click reports only the final form, same frame), mirroring
/// the `preview_trim`/`trimmed_clip` pair. This widget owns no
/// model points, so no variant applies it to the clips slice: the
/// caller maps it onto `model::Track::automation` for `track`
/// (`tracks[track].automation[kind]`, creating the
/// `TrackAutomation`/lane when absent) — replace the point
/// nearest `previous.time_sec` (within
/// [`AUTOMATION_POINT_EPS_SEC`]) with `current`, or insert
/// `current` keeping the lane sorted when `previous` is `None`
/// (the `crate::mixer::add_automation_point` /
/// `remove_automation_point` replace-nearest-by-time protocol,
/// in model `f64` seconds/values) — and refreshes the mixer-side
/// dB-offset lane from the converted model lane if it bridges
/// them (conversion needs the track fader as base; see
/// `crate::mixer::model_volume_to_automation_offsets_with_base`).
/// That apply step lives in app.rs and is NOT wired yet.
///
/// Times/values are this module's `f32` timeline seconds in
/// *model* semantics (volume absolute linear `0..=4` rest `1.0`,
/// pan `-1..=1` rest `0.0` — see [`AutomationLaneKind`]), already
/// clamped timeline-side to the kind range and to
/// `[0, duration]` time when a duration is known; callers holding
/// `f64` model points cast once at that boundary. `previous` is
/// carried by value (not slice index) because the lane indices
/// here are sanitized-copy positions, which a caller-side
/// sort/dedupe may renumber — time-nearest matching is the stable
/// identity, exactly as the mixer lane edits key on time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutomationPointChanged {
    /// Track row (model track index) of the lane.
    pub track: usize,
    /// Which lane on that track.
    pub kind: AutomationLaneKind,
    /// The point as grabbed/added-over; `None` for an added point.
    pub previous: Option<TimelineAutomationPoint>,
    /// The point's new (already clamped) time/value.
    pub current: TimelineAutomationPoint,
}

/// An automation-point deletion reported by the widget (T2635):
/// `point` on track `track`'s [`AutomationLaneKind`] lane was
/// `Alt`-clicked / right-clicked in the expanded lane strip and
/// should be removed. Reported as
/// [`TimelineOutcome::automation_point_removed`] on the click
/// frame (a discrete gesture — no preview/final pair). The caller
/// removes the point nearest `point.time_sec` (within
/// [`AUTOMATION_POINT_EPS_SEC`]) from the model's lane and
/// refreshes the mixer lane — app.rs follow-up, not wired yet
/// (see [`AutomationPointChanged`] for the apply protocol).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutomationPointRemoved {
    /// Track row (model track index) of the lane.
    pub track: usize,
    /// Which lane on that track.
    pub kind: AutomationLaneKind,
    /// The point as painted when deleted (its time is the
    /// caller's removal key).
    pub point: TimelineAutomationPoint,
}

/// A blade-tool click asking for the clicked clip to be split at the
/// click time (MIGRATION 3.4.3): `clip_index` is the clicked clip and
/// `at_sec` the split time in seconds (from [`blade_split_time_at`],
/// already edge-checked). Reported by [`timeline_ui_readonly`] /
/// [`timeline_ui`] as [`TimelineOutcome::blade_split_requested`];
/// [`timeline_ui_vec`] applies it via [`split_clip_at_time`] and
/// reports the first piece as [`TimelineOutcome::split_clip`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BladeSplitRequest {
    /// Index of the clicked clip to split.
    pub clip_index: usize,
    /// Split time on the timeline, in seconds.
    pub at_sec: f32,
}

/// A media-pool item dropped onto the timeline canvas this frame
/// (T2439, Parity R5): the dragged [`crate::media_pool::MediaId`]
/// released at `start_sec` on `track` (both from
/// [`pool_drop_target`]). Reported only — no widget variant applies
/// it (the widget cannot build the model/`clip_media` entries a new
/// clip needs); the caller (app.rs `add_pool_item_at`) inserts the
/// clip at that position, or rejects it with an honest status when
/// the interval overlaps a clip already on the track or the track
/// is locked. [`crate::media_pool::PoolDragPayload`] is the egui
/// drag payload this is decoded from on the release frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PoolItemDrop {
    /// Pooled item that was dropped.
    pub media_id: crate::media_pool::MediaId,
    /// Drop position in seconds (the clip start).
    pub start_sec: f32,
    /// Drop track row.
    pub track: usize,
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
    /// with [`timeline_ui`] it is already applied. A discrete keyboard
    /// nudge (T900) also sets this, together with `moved_clip` carrying
    /// the same value, in the frame the key lands — there is no drag
    /// in progress to preview.
    pub preview_move: Option<ClipMove>,
    /// Final position of a clip whose drag ended this frame, or of a
    /// discrete keyboard nudge applied this frame (T900; then equal to
    /// `preview_move`). With [`timeline_ui`] it is already applied to
    /// the slice.
    pub moved_clip: Option<ClipMove>,
    /// Live trim range while an edge is being dragged. With
    /// [`timeline_ui`]/[`timeline_ui_vec`] it is already applied.
    pub preview_trim: Option<ClipTrim>,
    /// Final range of a clip whose trim drag ended this frame. With
    /// [`timeline_ui`]/[`timeline_ui_vec`] it is already applied.
    pub trimmed_clip: Option<ClipTrim>,
    /// Live duration while a transition-span grip is being dragged
    /// (T2507, the trim pair's preview half). Reported only in
    /// every variant — the widget owns no transition cuts; the
    /// caller applies its final value from
    /// `transition_duration_changed` on release (or previews from
    /// this one while the drag runs).
    pub preview_transition_duration: Option<TransitionDurationChanged>,
    /// Final duration of a transition-span grip drag that ended
    /// this frame (T2507, the trim pair's final half). The caller
    /// applies it to its transition state for
    /// [`TransitionDurationChanged::track`] /
    /// [`TransitionDurationChanged::cut_index`] (see that struct).
    pub transition_duration_changed: Option<TransitionDurationChanged>,
    /// Live fade durations while a clip corner grip is being dragged
    /// (T2623, the trim pair's preview half). With
    /// [`timeline_ui`]/[`timeline_ui_vec`] the preview is already
    /// applied to the mirror clip's `fade_in_sec`/`fade_out_sec`;
    /// [`timeline_ui_readonly`] callers apply it themselves if they
    /// want a live model preview. Writing the final value to the
    /// typed model is the caller's job in every variant (apply
    /// `fade_duration_changed` on release — see
    /// [`ClipFadeDurationChanged`]).
    pub preview_fade_changed: Option<ClipFadeDurationChanged>,
    /// Final fade durations of a corner-grip drag that ended this
    /// frame (T2623, the trim pair's final half). The caller writes
    /// `new_fade_in_sec`/`new_fade_out_sec` onto the model clip behind
    /// `clip_index` (resolved via its index-aligned glue, e.g.
    /// `app.rs`'s `clip_media[].model_clip_id`) — see
    /// [`ClipFadeDurationChanged`] and the module-docs apply snippet.
    pub fade_duration_changed: Option<ClipFadeDurationChanged>,
    /// Live gain while a clip's gain line is being dragged (T2708,
    /// the fade pair's preview half). With
    /// [`timeline_ui`]/[`timeline_ui_vec`] the preview is already
    /// applied to the mirror clip's `volume`;
    /// [`timeline_ui_readonly`] callers apply it themselves if they
    /// want a live model preview. Writing the final value to the
    /// typed model is the caller's job in every variant (apply
    /// `gain_changed` on release — see [`ClipGainChanged`]).
    pub preview_gain_changed: Option<ClipGainChanged>,
    /// Final gain of a gain-line drag that ended this frame (T2708,
    /// the fade pair's final half). The caller writes `new_volume`
    /// onto the model clip behind `clip_index` (resolved via its
    /// index-aligned glue, e.g. `app.rs`'s
    /// `clip_media[].model_clip_id`) — see [`ClipGainChanged`] and
    /// the module-docs apply snippet.
    pub gain_changed: Option<ClipGainChanged>,
    /// Live point while an automation point is being dragged
    /// (T2635, the trim pair's preview half). Reported only in
    /// every variant — the widget owns no model points; the caller
    /// previews from this (or ignores it, like
    /// `preview_transition_duration`) and applies the final value
    /// from `automation_point_changed` on release. `previous` is
    /// the grabbed point; see [`AutomationPointChanged`].
    pub preview_automation_point_changed: Option<AutomationPointChanged>,
    /// Final point of an automation-point drag that ended this
    /// frame (T2635, the trim pair's final half), *or* a point
    /// added by a discrete click on an expanded lane strip this
    /// frame (`previous: None` — a click is not a drag, so no
    /// preview precedes it; it lands in the same field on the
    /// click frame). The caller applies it to the model's
    /// `Track.automation` lane for
    /// [`AutomationPointChanged::track`] /
    /// [`AutomationPointChanged::kind`] (replace the point nearest
    /// `previous.time_sec`, or add when `previous` is `None`) and
    /// refreshes any mixer-side lane from it — that apply step is
    /// app.rs work, not wired yet (see
    /// [`TimelineState::automation_lanes`]).
    pub automation_point_changed: Option<AutomationPointChanged>,
    /// An automation point deleted this frame by `Alt`-click or
    /// right-click on the point in an expanded lane strip (T2635).
    /// The caller removes the point nearest
    /// [`AutomationPointRemoved::point`]'s time (within
    /// [`AUTOMATION_POINT_EPS_SEC`], mirroring
    /// `crate::mixer::remove_automation_point`) from the model's
    /// lane and refreshes the mixer lane — also app.rs follow-up.
    pub automation_point_removed: Option<AutomationPointRemoved>,
    /// `Delete` was pressed while the canvas was hovered/focused with a
    /// clip selected. [`timeline_ui_vec`] has already applied it via
    /// [`delete_selected`]; slice/readonly callers apply it themselves.
    pub delete_requested: bool,
    /// `Shift+Delete` was pressed (same conditions as
    /// `delete_requested`). [`timeline_ui_vec`] has already applied it
    /// via [`ripple_delete_selected`] (which delegates to
    /// [`ripple_delete_at`]) on the selected clip — see `deleted_clip`;
    /// slice/readonly callers apply it themselves.
    pub ripple_delete_requested: bool,
    /// `Ctrl`/`Cmd+D` was pressed (same conditions as
    /// `delete_requested`). Applied by [`timeline_ui_vec`] via
    /// [`duplicate_selected`] (see `duplicated_clip`).
    pub duplicate_requested: bool,
    /// `Ctrl`/`Cmd+B` was pressed (same conditions, but no selection is
    /// required). Applied by [`timeline_ui_vec`] via
    /// [`split_at_playhead`] (see `split_clip`).
    pub split_requested: bool,
    /// A blade-tool (`B`, see [`TimelineTool::Blade`]) clip click this
    /// frame asked to split the clicked clip at the click time
    /// (`Some` only when the click was strictly inside the clip,
    /// outside the edge epsilon — see [`blade_split_time_at`]).
    /// [`timeline_ui_vec`] has already applied it via
    /// [`split_clip_at_time`] (see `split_clip`); slice/readonly
    /// callers apply it themselves. Disjoint from `split_requested`
    /// (`Ctrl`/`Cmd+B` split at the playhead).
    pub blade_split_requested: Option<BladeSplitRequest>,
    /// Index removed by an applied delete (plain or ripple) this frame
    /// ([`timeline_ui_vec`] only; `None` for slice/readonly variants).
    pub deleted_clip: Option<usize>,
    /// Index of the copy inserted by an applied duplicate this frame
    /// ([`timeline_ui_vec`] only; also the new selection).
    pub duplicated_clip: Option<usize>,
    /// Index of the first piece produced by an applied split this
    /// frame ([`timeline_ui_vec`] only; the second piece is at
    /// `split_clip + 1`). `None` also when the playhead was not
    /// strictly inside any clip and the split was a no-op. A blade
    /// split (see `blade_split_requested`) reports the clicked
    /// clip's index here the same way.
    pub split_clip: Option<usize>,
    /// A clip context-menu `Freeze` item was chosen (T617). Like
    /// `delete_requested`/`duplicate_requested` it acts on the selected
    /// clip (the widget selects the right-clicked clip), so there is no
    /// separate target index. [`timeline_ui_vec`] has already applied it
    /// via [`freeze_frame_at`] (see `frozen_clip`); slice/readonly
    /// callers apply it themselves with the chosen time/hold.
    pub freeze_requested: bool,
    /// Index of the held copy inserted by an applied freeze this frame
    /// ([`timeline_ui_vec`] only; `None` for slice/readonly variants and
    /// when the freeze was a no-op, e.g. a zero-duration clip).
    pub frozen_clip: Option<usize>,
    /// A clip context-menu `Properties` item was chosen (T617). This
    /// widget only reports the request (see `properties_clip` for the
    /// right-clicked clip); opening a properties/inspector panel is the
    /// caller's job, in every variant.
    pub properties_requested: bool,
    /// Right-clicked clip index targeted by a `Properties` request this
    /// frame (`Some` only when `properties_requested`); unlike the
    /// editing actions it is carried explicitly because no edit is
    /// applied here for the caller to key off.
    pub properties_clip: Option<usize>,
    /// A track-header mini button (M/S/Lock/Eye/Auto) was clicked this
    /// frame (T616; Auto T2707). The widget has already applied the
    /// matching toggle to its own state (`toggle_track_*` for
    /// Mute/Solo/Lock/Eye; the drag-gated
    /// [`TimelineState::toggle_automation_expanded`] for Automation);
    /// this reports which header was pressed so the caller can mirror
    /// it into the project/mixer model (or just describe it — for
    /// Automation there is no model field to mirror: expansion is
    /// view-local state here). `None` when no header button was
    /// toggled this frame.
    pub header_toggled: Option<TrackHeaderPress>,
    /// A media-pool drag (`crate::media_pool::PoolDragPayload`, set by
    /// the pool row/cell drag source) was released over a valid
    /// canvas drop target this frame (T2439, R5 — see
    /// [`PoolItemDrop`]). Reported on *every* valid-target release,
    /// including intervals that overlap an existing clip or land on
    /// a locked track (the ghost paints blocked either way): the
    /// caller owns the insert-or-reject decision and its status
    /// text, so this widget never silently swallows a drop.
    /// `None` in the default outcome and on every non-release frame.
    pub dropped_pool_item: Option<PoolItemDrop>,
}

// ---------------------------------------------------------------------------
// Clip context menu (T617; pure mapping, unit-tested below)
// ---------------------------------------------------------------------------

/// Held-copy duration a context-menu `Freeze` inserts when
/// [`timeline_ui_vec`] applies it, in seconds.
pub const CLIP_CONTEXT_FREEZE_HOLD_SEC: f32 = 1.0;

/// One item of a clip's right-click context menu, in menu order (see
/// [`ClipContextAction::ALL`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipContextAction {
    /// Split at the playhead (the existing `split_requested` edit; the
    /// clip that splits is the one strictly containing the playhead,
    /// which need not be the right-clicked clip).
    SplitAtPlayhead,
    /// Delete the right-clicked (selected) clip.
    Delete,
    /// Duplicate the right-clicked (selected) clip.
    Duplicate,
    /// Freeze a frame of the right-clicked (selected) clip.
    Freeze,
    /// Show properties of the right-clicked clip (reported only).
    Properties,
}

impl ClipContextAction {
    /// Every menu item, in the order the context menu presents them.
    pub const ALL: [Self; 5] = [
        Self::SplitAtPlayhead,
        Self::Delete,
        Self::Duplicate,
        Self::Freeze,
        Self::Properties,
    ];

    /// Menu button text for this item.
    pub fn label(self) -> &'static str {
        match self {
            Self::SplitAtPlayhead => "Split at playhead",
            Self::Delete => "Delete",
            Self::Duplicate => "Duplicate",
            Self::Freeze => "Freeze",
            Self::Properties => "Properties",
        }
    }
}

/// Pure mapping from a chosen context-menu item to the
/// [`TimelineOutcome`] request flags: `SplitAtPlayhead`/`Delete`/
/// `Duplicate` reuse the editing-key fields (`split_requested`/
/// `delete_requested`/`duplicate_requested`), `Freeze` sets
/// `freeze_requested`, and `Properties` sets `properties_requested`
/// plus `properties_clip = Some(clip_index)`. Other outcome fields are
/// left untouched, so flags already set this frame survive.
///
/// `clip_index` is the right-clicked clip. Delete/duplicate/freeze act
/// on `TimelineState::selected`, and the widget selects the
/// right-clicked clip on secondary click before the menu can be used,
/// so those actions need no separate target here (split ignores the
/// index entirely: it splits at the playhead).
pub fn apply_clip_context_action(
    action: ClipContextAction,
    clip_index: usize,
    outcome: &mut TimelineOutcome,
) {
    match action {
        ClipContextAction::SplitAtPlayhead => outcome.split_requested = true,
        ClipContextAction::Delete => outcome.delete_requested = true,
        ClipContextAction::Duplicate => outcome.duplicate_requested = true,
        ClipContextAction::Freeze => outcome.freeze_requested = true,
        ClipContextAction::Properties => {
            outcome.properties_requested = true;
            outcome.properties_clip = Some(clip_index);
        }
    }
}

/// Whether the widget currently holding keyboard focus is a
/// text-editing widget (T2275, audit P0 #2; mirrors transport's
/// private `focused_is_text_edit`, T962, and `shortcuts_help`'s
/// `focused_widget_is_text_edit`, T2272).
///
/// egui 0.29's [`egui::Context::wants_keyboard_input`] is simply
/// `focused().is_some()` — *any* focused widget counts — so it can
/// never serve as the text guard feeding [`timeline_keys_allowed`]:
/// `any_focused == true` would imply `wants_keyboard_input() ==
/// true` and the T1039 Tab-focus arm could never pass. A real
/// [`egui::TextEdit`] (and anything embedding one, e.g. `DragValue`)
/// instead stores a persisted `TextEditState` under its focus id, so
/// probing for that state under the focused id distinguishes text
/// focus from button/slider/canvas/clip focus. A miss (no such
/// state, or nothing focused) safely reads as non-text.
pub(crate) fn focused_widget_is_text_edit(ctx: &egui::Context) -> bool {
    match ctx.memory(|m| m.focused()) {
        Some(focused_id) => {
            egui::widgets::text_edit::TextEditState::load(ctx, focused_id).is_some()
        }
        None => false,
    }
}

/// Pure gate for the timeline editing + nudge keys (T1039,
/// A11Y-AUDIT §1.1; text probe fixed T2275, audit P0 #2): keys are
/// allowed while the canvas is hovered *or* any timeline widget
/// holds focus (`any_focused` is the OR of the canvas, clip, ruler
/// and track-header responses' `has_focus()` — every one of them is
/// a `Sense::click_and_drag`/`click` widget), and never while a
/// *text edit* has focus (`wants_text` is
/// [`focused_widget_is_text_edit`], so `Delete`/arrows still edit
/// text elsewhere). The caller must not pass egui's
/// `wants_keyboard_input()` here: that is any-focus, so it would
/// cancel the `any_focused` arm unconditionally (a timeline widget
/// holding focus is never a text edit, so in practice the gate
/// reduces to `hovered || any_focused`). Before T1039 the gate was
/// `canvas.hovered() || canvas.has_focus()` only, so Tab-focusing a
/// clip/ruler/header (T962) without the pointer over the canvas
/// left the keys dead. Pure.
pub(crate) fn timeline_keys_allowed(hovered: bool, any_focused: bool, wants_text: bool) -> bool {
    (hovered || any_focused) && !wants_text
}

/// Pure extra scope for the `Delete`/`Shift+Delete` keys only
/// (T2275, audit P1 #4): a timeline delete may fire only while the
/// canvas itself is hovered *or* the canvas itself holds focus —
/// unlike the other editing keys (see [`timeline_keys_allowed`]),
/// a merely clip/ruler/header-focused timeline does not qualify.
/// The keyframes panel independently peeks plain `Delete`/
/// `Backspace` (`keyframes.rs`), so letting any remembered timeline
/// focus answer `Delete` while the pointer/user is in that panel
/// double-fired (clip *and* keyframe deleted on one press). Pure.
pub(crate) fn timeline_delete_allowed(hovered: bool, canvas_focused: bool) -> bool {
    hovered || canvas_focused
}

/// Whether `events` contains a non-repeat press of `key`
/// (T2275, audit P1 #4): read-only scan mirroring the crate's
/// `Event::Key { pressed: true, repeat: false, .. }` consume
/// pattern (`transport::take_key_press` with repeats disallowed,
/// `app::handle_app_shortcuts`). The timeline widget peeks via
/// `input.key_pressed`, which includes OS repeats, so feeding that
/// straight to the `N` snap toggle / plain-`B` blade toggle / plain-
/// `Esc` select-tool made a held key flip-flop on every repeat
/// event; the widget feeds these toggles only presses this helper
/// accepts. Other keys keep `key_pressed` (repeat) semantics (held
/// arrows keep nudging, held `Ctrl`/`Cmd+B` keeps splitting). Pure.
pub(crate) fn key_pressed_non_repeat(events: &[egui::Event], key: Key) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            egui::Event::Key {
                key: ev_key,
                pressed: true,
                repeat: false,
                ..
            } if *ev_key == key
        )
    })
}

/// Pure exact-modifier dispatch for the canvas editing keys (T749,
/// web parity T744 §P0 rows #27–29/#57): set at most one request flag
/// on `outcome` from the raw key presses + modifier state.
///
/// `cmd` is the caller-collapsed `ctrl || command || mac_cmd`. The
/// dispatch table is:
///
/// | Key | Modifiers | Flag |
/// |---|---|---|
/// | `Delete` | none | `delete_requested` |
/// | `Delete` | `Shift` only | `ripple_delete_requested` |
/// | `Delete` | `Ctrl`/`Cmd` and/or `Alt` (any `Shift`) | — (no-op) |
/// | `D` | `Ctrl`/`Cmd` only | `duplicate_requested` |
/// | `D` | `Ctrl`/`Cmd`+`Shift`/`Alt`, or no `Cmd` | — (no-op) |
/// | `B` | `Ctrl`/`Cmd` only | `split_requested` |
/// | `B` | `Ctrl`/`Cmd`+`Shift`/`Alt`, or no `Cmd` | — (no-op) |
///
/// In particular `Shift` on `Ctrl`/`Cmd+D`/`B` does *not* fall through
/// to duplicate/split (web: `Cmd+Shift+D` is apply-default-transition,
/// not duplicate). Delete/ripple-delete/duplicate additionally require
/// `has_selection` (`state.selected.is_some()`); split does not.
/// Priority when several keys land in one frame is unchanged:
/// delete-or-ripple > duplicate > split. The caller keeps the
/// [`timeline_keys_allowed`] hover/any-widget-focus + text-edit
/// ([`focused_widget_is_text_edit`], T2275 — not egui's any-focus
/// `wants_keyboard_input`) gate, the extra canvas-only
/// [`timeline_delete_allowed`] scope on `delete_pressed`, and
/// `key_pressed` (repeat) semantics for these three keys; this
/// helper only sees the resulting booleans.
fn apply_timeline_editing_key_presses(
    delete_pressed: bool,
    d_pressed: bool,
    b_pressed: bool,
    cmd: bool,
    alt: bool,
    shift: bool,
    has_selection: bool,
    outcome: &mut TimelineOutcome,
) {
    if delete_pressed && !cmd && !alt && has_selection {
        if shift {
            outcome.ripple_delete_requested = true;
        } else {
            outcome.delete_requested = true;
        }
    } else if d_pressed && cmd && !alt && !shift && has_selection {
        outcome.duplicate_requested = true;
    } else if b_pressed && cmd && !alt && !shift {
        outcome.split_requested = true;
    }
}

/// Sanitized frame rate for a keyboard nudge: `fps` when finite and
/// `> 0.0`, else [`crate::transport::DEFAULT_FPS`] (30). Pure.
fn sanitized_nudge_fps(fps: f64) -> f64 {
    if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        crate::transport::DEFAULT_FPS
    }
}

/// One-frame duration in seconds at `fps` (sanitized via
/// [`sanitized_nudge_fps`]). An absurd-but-finite rate whose frame
/// duration would overflow/underflow `f32` (`1/fps` non-finite or
/// `0.0` as `f32`) falls back to one frame at the default fps instead
/// of nudging by infinity/nothing. Pure.
fn keyboard_nudge_frame_sec(fps: f64) -> f32 {
    let frame_sec = (1.0 / sanitized_nudge_fps(fps)) as f32;
    if frame_sec.is_finite() && frame_sec > 0.0 {
        frame_sec
    } else {
        (1.0 / crate::transport::DEFAULT_FPS) as f32
    }
}

/// Pure exact-modifier dispatch for the canvas keyboard-nudge keys
/// (T900, A11Y-AUDIT P1#2): the signed delta in seconds for one
/// `Left`/`Right` press, or `None` for no nudge. Additive to (and
/// independent of) `apply_timeline_editing_key_presses`, whose
/// signature/T749 tests are unchanged.
///
/// | Key | Modifiers | Delta |
/// |---|---|---|
/// | `Left`/`Right` | none | `-/+ 1/fps` (one frame) |
/// | `Left`/`Right` | `Shift` only | `-1.0`/`+1.0` s (transport seek parity) |
/// | either | `Alt` and/or `Ctrl`/`Cmd` (`cmd`), any `Shift` | — (no-op) |
/// | both arrows, or neither | any | — (no-op) |
///
/// In the widget this helper is now the non-`Alt` fallback: when
/// `Alt` is held, [`keyboard_alt_nudge_delta_sec`] is tried first
/// (T1044) and this helper's `Alt` no-op row is what keeps the two
/// paths from ever both answering one chord. `fps` is sanitized by
/// `sanitized_nudge_fps` (finite `> 0` kept,
/// else 30 fps); only the plain-arrow row reads it. Key repeat is the
/// caller's concern, exactly as for the editing keys: this helper
/// sees the `key_pressed` booleans, so a held arrow (repeat events
/// included by egui's `key_pressed`) nudges once per press event.
pub fn keyboard_nudge_delta_sec(
    key_left: bool,
    key_right: bool,
    shift: bool,
    alt: bool,
    cmd: bool,
    fps: f64,
) -> Option<f32> {
    if alt || cmd || key_left == key_right {
        return None;
    }
    let direction = if key_right { 1.0 } else { -1.0 };
    if shift {
        Some(direction)
    } else {
        Some(direction * keyboard_nudge_frame_sec(fps))
    }
}

/// Pure exact-modifier dispatch for the `Alt` keyboard-nudge keys
/// (T1044, KEYBOARD-OPS-DESIGN Phase 1 row F5, Select-mode move — the
/// tool-mode system that would reinterpret this delta per mode is
/// Phase 3 and not bound here): the signed delta in seconds for one
/// `Alt+Left`/`Alt+Right` press, or `None` for no nudge. Additive to
/// (and independent of) [`keyboard_nudge_delta_sec`], whose T900
/// signature/tests are unchanged; the parameter order mirrors it
/// (`cmd` is again the caller-collapsed
/// `ctrl || command || mac_cmd`).
///
/// | Key | Modifiers | Delta |
/// |---|---|---|
/// | `Left`/`Right` | `Alt` only | `-/+ 1/fps` (one frame) |
/// | `Left`/`Right` | `Alt+Shift` | `-1.0`/`+1.0` s |
/// | either | no `Alt`, or `Ctrl`/`Cmd` (`cmd`), any `Shift` | — (no-op) |
/// | both arrows, or neither | any | — (no-op) |
///
/// Precedence: the widget tries this helper *first* whenever `Alt` is
/// held and only falls back to [`keyboard_nudge_delta_sec`] without
/// it. That ordering is safe in both directions — this helper returns
/// `None` without `Alt` and the T900 helper returns `None` with it,
/// so exactly one path can answer a given chord. It exists because
/// transport's shortcuts consume plain/Shift arrows before this
/// widget draws (yielded only per T962) but deliberately leave every
/// `Alt` chord unconsumed, so an `Alt` nudge lands while the timeline
/// keys are active (hovered or any timeline widget focused, T1039)
/// regardless of which timeline widget holds focus. `fps` handling
/// (sanitized, 30 fps fallback; only the frame row reads it) is
/// identical to the T900 helper's. Key repeat is the caller's
/// concern, as there.
pub fn keyboard_alt_nudge_delta_sec(
    key_left: bool,
    key_right: bool,
    shift: bool,
    alt: bool,
    cmd: bool,
    fps: f64,
) -> Option<f32> {
    if !alt || cmd || key_left == key_right {
        return None;
    }
    let direction = if key_right { 1.0 } else { -1.0 };
    if shift {
        Some(direction)
    } else {
        Some(direction * keyboard_nudge_frame_sec(fps))
    }
}

/// Selection-cycling index math (T1044, KEYBOARD-OPS-DESIGN Phase 1
/// row F2, as scoped for this change): the slice index selected by
/// stepping `next` (or previous) from `selected` in a timeline of
/// `clip_count` clips, or `None` when there are no clips. The
/// widget's `[`/`]` keys use the temporal variant
/// ([`cycled_selection_temporal`], T1067); this slice-order helper
/// is retained as the pure slice-index math it was scoped as in T1044.
///
/// Semantics — deliberately simpler than the design doc's temporal/
/// wrap/seek sketch, and pinned by tests:
///
/// - **By slice index**, not temporal order: `next` is `index + 1`,
///   previous is `index - 1` (callers keep the slice ordering stable
///   while a selection is active, per the module docs).
/// - **Clamp, no wrap**: stepping past the first/last clip stays on
///   that clip (`Some(selected)` unchanged), so `selection_changed`
///   (an end-of-frame diff of [`TimelineState::selected`]) stays
///   `false` at the boundary.
/// - **From no selection**: `next` selects the first clip (`Some(0)`),
///   previous selects the last (`Some(clip_count - 1)`).
/// - A **stale** `selected` (`>= clip_count`) reads as no selection
///   (the widget prunes it at frame start; the pure helper defines
///   the same reading rather than stepping from out of range).
///
/// Pure; modifiers are [`keyboard_selection_cycle_target`]'s concern.
pub fn cycled_selection(selected: Option<usize>, clip_count: usize, next: bool) -> Option<usize> {
    if clip_count == 0 {
        return None;
    }
    match selected.filter(|index| *index < clip_count) {
        None => Some(if next { 0 } else { clip_count - 1 }),
        Some(index) => Some(if next {
            index.saturating_add(1).min(clip_count - 1)
        } else {
            index.saturating_sub(1)
        }),
    }
}

/// Pure exact-modifier dispatch for the selection-cycling keys
/// (T1044): the target index for one plain `[` (previous) / `]`
/// (next) press — `Key::OpenBracket` / `Key::CloseBracket` in egui
/// 0.29 — over [`cycled_selection`], or `None` for no cycling.
/// Slice-order dispatch; the widget uses
/// [`keyboard_selection_cycle_target_temporal`] (T1067).
///
/// Exact modifiers (the T749 rule): only a *plain* bracket press
/// (no `Shift`/`Alt`/`Ctrl`/`Cmd`-collapsed `cmd`) cycles; any
/// modifier, both brackets at once, or neither bracket is a no-op,
/// as is an empty clip list. At a clamp boundary the target is
/// `Some(selected)` unchanged (see [`cycled_selection`]): the widget
/// still assigns it via [`TimelineState::select_clip`] (mirroring
/// click-select), and the end-of-frame diff leaves
/// `selection_changed` `false`. `cmd` is the caller-collapsed
/// `ctrl || command || mac_cmd`, as for the other dispatch helpers.
/// Pure.
pub fn keyboard_selection_cycle_target(
    bracket_left: bool,
    bracket_right: bool,
    shift: bool,
    alt: bool,
    cmd: bool,
    selected: Option<usize>,
    clip_count: usize,
) -> Option<usize> {
    if shift || alt || cmd || bracket_left == bracket_right {
        return None;
    }
    cycled_selection(selected, clip_count, bracket_right)
}

/// Slice indices of `clips` in temporal order: by sanitized
/// `start_sec` (a non-finite/negative start assigned straight into
/// the pub field reads as `0.0`, as at the other time boundaries in
/// this module), then by slice index — so clips starting together
/// keep their slice order. Pure.
fn temporal_clip_order(clips: &[TimelineClip]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..clips.len()).collect();
    order.sort_by(|&a, &b| {
        sanitize_non_negative(clips[a].start_sec)
            .total_cmp(&sanitize_non_negative(clips[b].start_sec))
            .then_with(|| a.cmp(&b))
    });
    order
}

/// Temporal rank of the selected clip (T1067): `Some(0)` for the
/// temporally first clip (earliest `start_sec`, then slice index —
/// see `temporal_clip_order`), increasing towards the temporally
/// last clip, or `None` when nothing is selected, the selection is
/// stale (`>= clips.len()`), or `clips` is empty. Pure.
pub fn selection_temporal_index(
    clips: &[TimelineClip],
    selected: Option<usize>,
) -> Option<usize> {
    let selected = selected.filter(|index| *index < clips.len())?;
    temporal_clip_order(clips)
        .iter()
        .position(|index| *index == selected)
}

/// Selection-cycling index math, temporal variant (T1067, the part
/// deferred from T1044): the slice index selected by stepping
/// `next` (or previous) from `selected`, where stepping follows
/// temporal order — `(start_sec, slice index)` — instead of slice
/// index. Returns a slice index (the value stored in
/// [`TimelineState::selected`]), or `None` when there are no clips.
///
/// Semantics mirror [`cycled_selection`], re-ordered:
///
/// - **Clamp, no wrap**: stepping past the temporally first/last
///   clip stays on that clip (`Some(selected)` unchanged), so
///   `selection_changed` stays `false` at the boundary.
/// - **From no selection**: `next` selects the temporally first
///   clip, previous the temporally last (not slice `0` / last).
/// - A **stale** `selected` (`>= clips.len()`) reads as no selection.
///
/// On an unsorted slice this diverges from [`cycled_selection`]:
/// e.g. slice `[10s, 0s, 5s]` has temporal order `[1, 2, 0]`, so
/// `next` from slice `2` selects slice `0`, and previous from
/// slice `1` clamps on slice `1`. Pure; modifiers are
/// [`keyboard_selection_cycle_target_temporal`]'s concern.
pub fn cycled_selection_temporal(
    clips: &[TimelineClip],
    selected: Option<usize>,
    next: bool,
) -> Option<usize> {
    if clips.is_empty() {
        return None;
    }
    let order = temporal_clip_order(clips);
    let position = selected
        .filter(|index| *index < clips.len())
        .and_then(|index| order.iter().position(|candidate| *candidate == index));
    match position {
        None => Some(order[if next { 0 } else { order.len() - 1 }]),
        Some(position) => Some(order[if next {
            (position + 1).min(order.len() - 1)
        } else {
            position.saturating_sub(1)
        }]),
    }
}

/// Pure exact-modifier dispatch for the temporal selection-cycling
/// keys (T1067): like [`keyboard_selection_cycle_target`], but over
/// [`cycled_selection_temporal`] — only a *plain* `[` (previous) /
/// `]` (next) press cycles, in temporal order; any modifier, both
/// brackets at once, or neither is a no-op, as is an empty clip
/// list. At a clamp boundary the target is `Some(selected)`
/// unchanged. `clips` takes the place of the slice variant's
/// `clip_count`; `cmd` is the caller-collapsed
/// `ctrl || command || mac_cmd`. Pure.
pub fn keyboard_selection_cycle_target_temporal(
    bracket_left: bool,
    bracket_right: bool,
    shift: bool,
    alt: bool,
    cmd: bool,
    selected: Option<usize>,
    clips: &[TimelineClip],
) -> Option<usize> {
    if shift || alt || cmd || bracket_left == bracket_right {
        return None;
    }
    cycled_selection_temporal(clips, selected, bracket_right)
}

/// Pure exact-modifier predicate for the snap-toggle key (T1044,
/// KEYBOARD-OPS-DESIGN Phase 1 row M6): `true` only for a plain
/// `N` press (no `Shift`/`Alt`/`Ctrl`/`Cmd`-collapsed `cmd`), which
/// the widget applies by flipping
/// [`TimelineState::snap_enabled`]. `Shift+N` is a no-op here — it
/// is reserved for the deferred roll tool mode (Phase 3) — as are
/// the other modified chords. Pure.
pub fn snap_toggle_requested(n_pressed: bool, shift: bool, alt: bool, cmd: bool) -> bool {
    n_pressed && !shift && !alt && !cmd
}

/// Pure exact-modifier predicate for the blade-toggle key (MIGRATION
/// 3.4.3): `true` only for a plain `B` press (no
/// `Shift`/`Alt`/`Ctrl`/`Cmd`-collapsed `cmd`), which the widget
/// applies by toggling [`TimelineState::tool`] via
/// [`TimelineTool::toggled`]. `Ctrl`/`Cmd+B` is *not* a toggle — it is
/// the existing split-at-playhead chord (see
/// `apply_timeline_editing_key_presses`) — and `Shift+B`/`Alt+B` are
/// no-ops, so the two `B` bindings never answer the same press.
/// Mirrors [`snap_toggle_requested`] / the T1067 exact-modifier
/// pattern. Pure.
pub fn blade_toggle_requested(b_pressed: bool, shift: bool, alt: bool, cmd: bool) -> bool {
    b_pressed && !shift && !alt && !cmd
}

/// Pure exact-modifier predicate for the select-tool key (MIGRATION
/// 3.4.3): `true` only for a plain `Esc` press (no
/// `Shift`/`Alt`/`Ctrl`/`Cmd`-collapsed `cmd`), which the widget
/// applies by returning [`TimelineState::tool`] to
/// [`TimelineTool::Select`]. Modified `Esc` chords are no-ops. Pure.
pub fn select_tool_requested(escape_pressed: bool, shift: bool, alt: bool, cmd: bool) -> bool {
    escape_pressed && !shift && !alt && !cmd
}

/// Tool after one frame's blade-toggle key (MIGRATION 3.4.3): plain
/// `B` (see [`blade_toggle_requested`]) toggles `Select` <-> `Blade`;
/// any other press/modifiers leave `tool` unchanged. Pure.
pub fn tool_after_blade_key(
    tool: TimelineTool,
    b_pressed: bool,
    shift: bool,
    alt: bool,
    cmd: bool,
) -> TimelineTool {
    if blade_toggle_requested(b_pressed, shift, alt, cmd) {
        tool.toggled()
    } else {
        tool
    }
}

/// Tool after one frame's select-tool key (MIGRATION 3.4.3): plain
/// `Esc` (see [`select_tool_requested`]) returns `tool` to
/// [`TimelineTool::Select`]; any other press/modifiers leave it
/// unchanged. Pure. The widget applies this after
/// [`tool_after_blade_key`], so if plain `B` and plain `Esc` land in
/// the same frame, `Esc` wins (cancel takes precedence).
pub fn tool_after_escape_key(
    tool: TimelineTool,
    escape_pressed: bool,
    shift: bool,
    alt: bool,
    cmd: bool,
) -> TimelineTool {
    if select_tool_requested(escape_pressed, shift, alt, cmd) {
        TimelineTool::Select
    } else {
        tool
    }
}

/// New start after nudging `start_sec` by `delta_sec`, mirroring
/// `crate::timeline_ops::nudge_clip` exactly: the stored start is
/// sanitized (non-finite/negative counts as `0.0`), the sum is
/// computed in `f64`, clamped to `>= 0.0`, and capped at `f32::MAX`
/// rather than overflowing to infinity. `None` — no move — only when
/// `delta_sec` is non-finite (the ops' rejection). There is no upper
/// timeline bound and no snapping, as in the ops. Pure.
pub fn nudged_start_sec(start_sec: f32, delta_sec: f32) -> Option<f32> {
    if !delta_sec.is_finite() {
        return None;
    }
    let nudged = sanitize_non_negative(start_sec) as f64 + delta_sec as f64;
    Some(if !nudged.is_finite() || nudged <= 0.0 {
        0.0
    } else if nudged > f32::MAX as f64 {
        f32::MAX
    } else {
        nudged as f32
    })
}

/// [`crate::timeline_ops::nudge_selected`] on `state.selected`, for
/// callers holding a `&mut [TimelineClip]` (T900): shifts the selected
/// clip by `delta_sec` clamped to `>= 0.0` (see [`nudged_start_sec`]
/// for the shared math) and returns whether it applied (`false` for
/// no/stale selection or a non-finite delta; a zero delta on a valid
/// index is the ops' `true` no-op).
///
/// The widget's readonly path cannot use this — [`timeline_ui_readonly`]
/// takes `&[TimelineClip]` — so it reports the same move through the
/// outcome instead (see `apply_keyboard_nudge_to_outcome`).
/// [`timeline_ui`]/[`timeline_ui_vec`] already apply that outcome via
/// `apply_move_and_trim`; do not call this helper on the same frame
/// for the same key press or the delta would apply twice.
pub fn nudge_selected_by_keyboard(
    state: &mut TimelineState,
    clips: &mut [TimelineClip],
    delta_sec: f32,
) -> bool {
    crate::timeline_ops::nudge_selected(clips, state.selected, delta_sec)
}

/// Report a discrete keyboard nudge on the selected clip into
/// `outcome` (T900): sets **both** `preview_move` and `moved_clip` to
/// the same [`ClipMove`] (start from [`nudged_start_sec`]) and returns
/// it. Both fields are set together because a key press has no drag
/// lifecycle: `preview_move` carries the move for readonly callers
/// applying previews (and for same-frame painting via the widget's
/// `paint_ranges`), while `moved_clip` is the field `app.rs` keys its
/// undo/dirty bookkeeping off at drag end — emitting only the preview
/// would move the clip in the mutating variants yet leave the app
/// with no undo entry. `apply_move_and_trim` applies the pair
/// idempotently, so the slice/`Vec` variants move the clip once.
///
/// Returns `None` and leaves `outcome` untouched when there is no
/// selection, the selection is stale, `delta_sec` is non-finite, or
/// `delta_sec == 0.0` (unlike the ops' zero-delta `true` no-op, a
/// zero nudge must not fabricate a `moved_clip`). The immutable slice
/// is never mutated; a delta that clamps at `0.0` (clip already at
/// the origin) still reports `Some(start 0.0)`, mirroring a drag
/// released back at its start. Pure.
fn apply_keyboard_nudge_to_outcome(
    selected: Option<usize>,
    clips: &[TimelineClip],
    delta_sec: f32,
    outcome: &mut TimelineOutcome,
) -> Option<ClipMove> {
    if delta_sec == 0.0 || !delta_sec.is_finite() {
        return None;
    }
    let clip_index = selected?;
    let clip = clips.get(clip_index)?;
    let start_sec = nudged_start_sec(clip.start_sec, delta_sec)?;
    let mv = ClipMove {
        clip_index,
        start_sec,
        track: clip.track,
    };
    outcome.preview_move = Some(mv);
    outcome.moved_clip = Some(mv);
    Some(mv)
}

/// Time at which a context-menu `Freeze` of `clip` acts for a given
/// playhead: the (sanitized) playhead clamped into
/// `[clip.start_sec, clip.end_sec]`, so a playhead inside the clip
/// freezes mid-clip and one outside freezes at the nearer edge (the
/// edge cases [`freeze_frame_at`] already handles without producing
/// zero-duration pieces). A non-finite playhead reads as the clip
/// start. Pure.
pub fn clip_context_freeze_at_sec(clip: &TimelineClip, playhead_sec: f32) -> f32 {
    let start_sec = sanitize_non_negative(clip.start_sec);
    let end_sec = sanitize_non_negative(clip.end_sec()).max(start_sec);
    if !playhead_sec.is_finite() {
        return start_sec;
    }
    sanitize_non_negative(playhead_sec).clamp(start_sec, end_sec)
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

/// `value` if finite and `> 0`, else `0.0` (the `f64` twin of
/// `sanitize_non_negative`, for the T944 scroll offsets).
fn sanitize_scroll_x_px(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// Clamp a horizontal scroll offset in px to `0.0..=max_scroll`
/// (T944). Both inputs are sanitized with
/// `sanitize_scroll_x_px` first: a non-finite or negative `x`
/// reads as `0.0` (so `+INFINITY` scrolls to the start, **not** to
/// `max_scroll`), and a non-finite or negative `max_scroll` reads
/// as `0.0` (no scrollable range), so the result is always finite
/// and `>= 0.0`. Pure.
pub fn clamp_scroll_x(x: f64, max_scroll: f64) -> f64 {
    sanitize_scroll_x_px(x).min(sanitize_scroll_x_px(max_scroll))
}

/// Cursor-anchored zoom change (T1830): change the zoom from
/// `old_px_per_sec` to `new_px_per_sec` while keeping the timeline
/// time under the cursor fixed.
///
/// `cursor_x_px` is the cursor's offset from the **left edge of the
/// timeline viewport** (the [`egui::ScrollArea`] viewport), in px —
/// not a screen x. Subtract the viewport's left edge from the
/// pointer position before calling. With
/// `t = (old_scroll_x_px + cursor_x_px) / old_px_per_sec` (the time
/// under the cursor before the zoom), the returned scroll offset is
/// `t * new_px_per_sec - cursor_x_px`, so reconstructing the time
/// under the same cursor offset after the zoom,
/// `(new_scroll_x_px + cursor_x_px) / new_px_per_sec`, yields the
/// same `t`. Returns `(new_px_per_sec, new_scroll_x_px)`.
///
/// Sanitization: every input must be finite and both zooms must be
/// `> 0.0`; otherwise the old pair
/// `(old_px_per_sec, old_scroll_x_px)` is returned verbatim (zoom
/// and scroll both unchanged). The computed scroll is clamped to
/// `>= 0.0` via `sanitize_scroll_x_px` — when that clamp engages
/// (zooming out near the start of the timeline) the anchor time can
/// no longer be held. A computed scroll that overflows to a
/// non-finite value also returns the old pair. Finite negative
/// `old_scroll_x_px`/`cursor_x_px` values are not rejected: the
/// formula applies and the result clamp decides (viewport-relative
/// cursors and captured scroll offsets are `>= 0.0` in practice).
///
/// The new zoom is *not* clamped to
/// [`MIN_PX_PER_SEC`]..=[`MAX_PX_PER_SEC`] here: this helper is the
/// pure `f64` anchor math, so a caller storing the result in
/// [`TimelineState::px_per_sec`] should pass the requested zoom
/// through [`sanitize_px_per_sec`] first (and note the widget
/// re-sanitizes the stored zoom every frame, so choosing the
/// clamped zoom up front keeps the anchor exact).
///
/// # Wheel wiring (follow-up, deliberately not done in T1830)
///
/// No widget input is wired yet; the integrator adds it inside
/// `timeline_ui_readonly` (only while the timeline is hovered),
/// reading the wheel event and the pointer position, then storing
/// the result through the existing T944 scroll plumbing:
///
/// ```ignore
/// let wheel_delta_y = ui.input(|input| {
///     input.events.iter().find_map(|event| match event {
///         egui::Event::MouseWheel { delta, modifiers, .. }
///             if modifiers.ctrl || modifiers.command =>
///         {
///             Some(delta.y)
///         }
///         _ => None,
///     })
/// });
/// if let Some(delta_y) = wheel_delta_y {
///     if let Some(pointer) = ui.input(|input| input.pointer.interact_pos()) {
///         // `viewport_min_x`: left edge of the scroll viewport in
///         // scope at the insertion point.
///         let cursor_x_px = f64::from(pointer.x - viewport_min_x);
///         let factor = 1.1f64.powf(f64::from(delta_y)); // tune per tick
///         let new_px_per_sec = f64::from(sanitize_px_per_sec(
///             (f64::from(state.px_per_sec) * factor) as f32,
///         ));
///         // `max_scroll_x_px` recomputed at the new zoom (new
///         // content width minus viewport width, clamped `>= 0.0`).
///         let (px_per_sec, scroll_x_px) = zoom_at_cursor_clamped(
///             f64::from(state.px_per_sec),
///             state.scroll_x_px,
///             cursor_x_px,
///             new_px_per_sec,
///             max_scroll_x_px,
///         );
///         state.px_per_sec = sanitize_px_per_sec(px_per_sec as f32);
///         state.request_scroll_x(scroll_x_px); // applied next frame
///     }
/// }
/// ```
///
/// Pure.
pub fn zoom_at_cursor(
    old_px_per_sec: f64,
    old_scroll_x_px: f64,
    cursor_x_px: f64,
    new_px_per_sec: f64,
) -> (f64, f64) {
    let old_pair = (old_px_per_sec, old_scroll_x_px);
    if !old_px_per_sec.is_finite()
        || !old_scroll_x_px.is_finite()
        || !cursor_x_px.is_finite()
        || !new_px_per_sec.is_finite()
        || old_px_per_sec <= 0.0
        || new_px_per_sec <= 0.0
    {
        return old_pair;
    }
    let cursor_time_sec = (old_scroll_x_px + cursor_x_px) / old_px_per_sec;
    let new_scroll_x_px = cursor_time_sec * new_px_per_sec - cursor_x_px;
    if !new_scroll_x_px.is_finite() {
        return old_pair;
    }
    (new_px_per_sec, sanitize_scroll_x_px(new_scroll_x_px))
}

/// Cursor-anchored zoom change clamped to a maximum scroll offset
/// (T1830): [`zoom_at_cursor`] followed by [`clamp_scroll_x`] against
/// `max_scroll_x_px` (existing T1814/T944 clamp: both values are
/// sanitized finite `>= 0.0` first, so a degenerate `max_scroll_x_px`
/// means "no scrollable range" and the scroll result is `0.0`).
/// Returns `(new_px_per_sec, new_scroll_x_px)` like
/// [`zoom_at_cursor`]; on degenerate zoom/scroll/cursor input the
/// zoom is the old pair's, with the old scroll still passed through
/// the clamp. When the clamp engages, the cursor-time invariant of
/// [`zoom_at_cursor`] no longer holds. Pure.
pub fn zoom_at_cursor_clamped(
    old_px_per_sec: f64,
    old_scroll_x_px: f64,
    cursor_x_px: f64,
    new_px_per_sec: f64,
    max_scroll_x_px: f64,
) -> (f64, f64) {
    let (new_px_per_sec, new_scroll_x_px) =
        zoom_at_cursor(old_px_per_sec, old_scroll_x_px, cursor_x_px, new_px_per_sec);
    (new_px_per_sec, clamp_scroll_x(new_scroll_x_px, max_scroll_x_px))
}

/// Zoom-to-fit (T2105): the zoom in px/sec at which a timeline of
/// `duration_sec` seconds fills `viewport_width_px` minus
/// `padding_px` (the *total* horizontal padding to subtract, e.g.
/// both sides combined): `(viewport_width_px - padding_px) /
/// duration_sec`, sanitized for storage via [`sanitize_px_per_sec`]
/// (i.e. clamped to [`MIN_PX_PER_SEC`]..=[`MAX_PX_PER_SEC`], returned
/// as `f64` from the stored `f32` zoom).
///
/// Unlike `crate::transport::TimelineViewState::zoom_to_fit` — a
/// stateful `f32` method on the transport view state with no padding
/// concept, which delegates here would have to round-trip through —
/// this is a pure `f64` helper for timeline callers. Sanitization:
/// a non-finite or non-positive `duration_sec` or
/// `viewport_width_px`, a non-finite or negative `padding_px`, or
/// padding that consumes the whole viewport (`padding_px >=
/// viewport_width_px`, like any other non-positive fit ratio) yields
/// [`DEFAULT_PX_PER_SEC`]. Pure.
pub fn zoom_to_fit_px_per_sec(
    duration_sec: f64,
    viewport_width_px: f64,
    padding_px: f64,
) -> f64 {
    if !duration_sec.is_finite()
        || duration_sec <= 0.0
        || !viewport_width_px.is_finite()
        || viewport_width_px <= 0.0
        || !padding_px.is_finite()
        || padding_px < 0.0
    {
        return f64::from(DEFAULT_PX_PER_SEC);
    }
    let available_px = viewport_width_px - padding_px;
    if !available_px.is_finite() || available_px <= 0.0 {
        return f64::from(DEFAULT_PX_PER_SEC);
    }
    f64::from(sanitize_px_per_sec((available_px / duration_sec) as f32))
}

/// Apply zoom-to-fit to `state` (T2156): store the zoom from
/// [`zoom_to_fit_px_per_sec`] in [`TimelineState::px_per_sec`] and
/// reset the horizontal scroll to the start, returning the new
/// stored zoom as `f64` (`f64::from(state.px_per_sec)` after the
/// store).
///
/// The stored zoom is
/// `sanitize_px_per_sec(zoom_to_fit_px_per_sec(duration_sec,
/// viewport_width_px, padding_px) as f32)`: the pure helper already
/// sanitizes (and falls back to [`DEFAULT_PX_PER_SEC`] on invalid
/// input), and the re-sanitize on the `f32` store keeps the stored
/// invariant explicit — so this helper inherits the pure helper's
/// clamping to [`MIN_PX_PER_SEC`]..=[`MAX_PX_PER_SEC`] and its
/// default-zoom fallback (including when `padding_px` consumes the
/// whole viewport).
///
/// Scroll reset (T1814/T944 pending-scroll plumbing): sets
/// [`TimelineState::scroll_x_px`] to `0.0` *and* queues a pending
/// `0.0` via [`TimelineState::request_scroll_x`] (i.e.
/// [`TimelineState::pending_scroll_x_px`] becomes `Some(0.0)`,
/// overwriting any unconsumed earlier request). Both halves are
/// needed: `request_scroll_x` alone does not change `scroll_x_px`
/// (see its docs), so the direct assignment makes the reset read
/// back immediately, while the pending request is what the widget
/// applies via `horizontal_scroll_offset` at the next frame to move egui's
/// persisted offset. The reset happens on every call, including
/// the invalid-input fallback path.
///
/// Only `px_per_sec` and the two scroll fields are touched: the
/// `duration_sec` argument is used for the fit math only and is
/// not stored into [`TimelineState::duration_sec`], and the
/// playhead, selection (including the T2119 primary/anchor
/// [`TimelineState::selected`]), tool and track state are left
/// unchanged.
pub fn apply_zoom_to_fit(
    state: &mut TimelineState,
    duration_sec: f64,
    viewport_width_px: f64,
    padding_px: f64,
) -> f64 {
    state.px_per_sec = sanitize_px_per_sec(
        zoom_to_fit_px_per_sec(duration_sec, viewport_width_px, padding_px) as f32,
    );
    state.scroll_x_px = 0.0;
    state.request_scroll_x(0.0);
    f64::from(state.px_per_sec)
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

/// Clamp a playback rate for storage on a [`TimelineClip`]: reuses
/// `crate::speed::clamp_rate` (`0.1..=4.0`, non-finite falls back to
/// `1.0`) via an exact `f32` -> `f64` -> `f32` round trip.
pub fn sanitize_speed_rate(speed_rate: f32) -> f32 {
    crate::speed::clamp_rate(speed_rate as f64) as f32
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
/// snapping (clamping still applies) -- pass `0.0`, as
/// [`TimelineState::snap_threshold_sec`] does when
/// [`TimelineState::snap_enabled`] is off, to move without snapping.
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
// Vertical (cross-track) moves (T1740; pure helpers, unit-tested below)
// ---------------------------------------------------------------------------
//
// Audit (T1740): the widget drag is horizontal-only. `ClipDrag` carries
// `preview_start_sec`/`preview_duration_sec` and no track, the
// `DragMode::Move` arm derives its preview solely from the pointer's
// x (`pointer_sec`), `paint_ranges` is `(start, duration)` only, and
// `clip_pixel_rect` paints on `clip.track`; `ClipMove` likewise has no
// track field and `apply_move_and_trim` only writes `start_sec`. So a
// vertical drag preview is NOT wired in T1740: it needs (a) a
// `preview_track` on `ClipDrag`, (b) a track-aware paint range, and
// (c) a track-carrying outcome (extending `ClipMove` is an API break
// for `app.rs` constructors) with overlap-reject-on-drop via
// [`move_clip_to_track`]. What ships here is the hit-test + move
// logic those follow-up edits need, plus the exact wiring snippet in
// [`move_clip_to_track`]'s docs. The drag itself is unchanged.

/// Track row under pointer y `y` (T1740): rows are laid out from
/// `header_offset` — the y of row 0's *top edge*, in the same
/// coordinate space as `y` (in the widget:
/// `track_row_top_y(canvas_min_y, 0)`, i.e. below the overview strip
/// and ruler; see [`track_at_y_in_layout`] for the layout-bound
/// form). Row `i` occupies the half-open interval
/// `[top_i, top_i + height_i)`, where each following row starts one
/// [`TRACK_GAP`] below the previous row's bottom and
/// `track_heights[i]` is row `i`'s height (the widget paints every
/// row at [`TRACK_HEIGHT`]).
///
/// Boundaries, deliberately drag-friendly:
///
/// - `y` exactly at a row top is that row; exactly at a row bottom
///   (the start of the [`TRACK_GAP`]) is the *next* row, so a drag
///   crossing the 4pt gap enters the next track without a dead zone
///   and the preview does not flicker off in the gap.
/// - `y` above `header_offset` (overview/ruler/track-header area,
///   per T1740 "skip header") is `None`, as is a `y` at or below the
///   last row's bottom (including its trailing gap), a non-finite
///   `y`/`header_offset`, or an empty `track_heights`. Callers that
///   want clamping (a drag held past the last row previewing *on*
///   the last row) clamp the `None` case themselves — see the
///   follow-up snippet on [`move_clip_to_track`].
/// - A non-finite or non-positive height entry falls back to
///   [`TRACK_HEIGHT`] (the painted row height), so a bogus entry
///   cannot silently shift every following row's hit area.
pub fn track_at_y(y: f32, track_heights: &[f32], header_offset: f32) -> Option<usize> {
    if !y.is_finite()
        || !header_offset.is_finite()
        || track_heights.is_empty()
        || y < header_offset
    {
        return None;
    }
    let last_track = track_heights.len() - 1;
    let mut row_top = header_offset;
    for (track, raw_height) in track_heights.iter().enumerate() {
        let height = if raw_height.is_finite() && *raw_height > 0.0 {
            *raw_height
        } else {
            TRACK_HEIGHT
        };
        let row_bottom = row_top + height;
        if y < row_bottom {
            return Some(track);
        }
        if track == last_track {
            return None;
        }
        // `y` is in this row's trailing gap (or further below): the
        // next iteration resolves it to the next row when it lies
        // above that row's bottom, gap pixels included.
        row_top = row_bottom + TRACK_GAP;
    }
    None
}

/// Track row under pointer y `y` in the widget's actual layout
/// (T1740): `rows` uniform [`TRACK_HEIGHT`] rows starting at
/// `track_row_top_y(canvas_min_y, 0)`, matching the painted track
/// rows and track headers exactly. Equivalent to
/// `track_at_y(y, &[TRACK_HEIGHT; rows], track_row_top_y(canvas_min_y, 0))`
/// (same boundaries: row tops inclusive, row bottoms exclusive into
/// the following gap/next row, `None` above row 0, at/below the last
/// row's bottom, for `rows == 0`, or on non-finite inputs), computed
/// arithmetically without allocating the heights slice.
pub fn track_at_y_in_layout(y: f32, canvas_min_y: f32, rows: usize) -> Option<usize> {
    if !y.is_finite() || !canvas_min_y.is_finite() || rows == 0 {
        return None;
    }
    let offset = track_row_top_y(canvas_min_y, 0);
    if y < offset {
        return None;
    }
    let pitch = TRACK_HEIGHT + TRACK_GAP;
    let rel = y - offset;
    let track = (rel / pitch).floor() as usize;
    if track >= rows {
        return None;
    }
    if rel - track as f32 * pitch < TRACK_HEIGHT {
        Some(track)
    } else if track + 1 < rows {
        // In the gap below `track`: already entering the next row,
        // exactly as in [`track_at_y`].
        Some(track + 1)
    } else {
        None
    }
}

/// Track a vertical clip drag should preview on (T2019): a pure
/// composition of [`track_at_y_in_layout`] with a hold-current
/// fallback. The widget `DragMode::Move` arm calls it per frame
/// since T2188 (see the wiring sketch below, now implemented).
///
/// `track_count` is the painted row count, passed straight through
/// as [`track_at_y_in_layout`]'s `rows`; `current_track` is the
/// caller's current preview track. The result is
/// `track_at_y_in_layout(pointer_y, canvas_min_y, track_count)`
/// `.unwrap_or(current_track)`, then clamped to `< track_count`
/// whenever `track_count > 0` (a hit is already `< track_count`, so
/// the clamp only bites a stale/out-of-range `current_track`
/// fallback, which lands on the last row).
///
/// Boundaries and gaps are inherited exactly from
/// [`track_at_y_in_layout`]: a row top is inclusive, a row bottom
/// is exclusive into the following [`TRACK_GAP`], and gap pixels
/// already resolve to the next row, so a drag crossing a gap
/// enters the next track with no dead zone. Every `None` region
/// instead holds `current_track` (clamped as above): `pointer_y`
/// above row 0 (overview/ruler/track-header area, skipped), at or
/// below the last row's bottom including its trailing gap, or
/// non-finite `pointer_y`/`canvas_min_y`. Note the below-last-row
/// case deliberately does NOT jump to the last row — it holds the
/// current preview track, so the preview neither drops nor jumps
/// while the pointer is outside the painted rows.
///
/// `track_count == 0` is the documented exception to the
/// `< track_count` invariant: there is no valid track to clamp
/// to, so `current_track` is returned verbatim. The widget paints
/// at least one row, so this is unreachable there; pure callers
/// with no rows should treat the result as "no previewable row".
///
/// # Widget wiring (implemented in T2188; sketch as written in T2019)
///
/// 1. `ClipDrag`: add `preview_track: usize`, initialised to
///    `clip.track` where the `ClipDrag { .. }` literal is built at
///    drag start.
/// 2. In the `DragMode::Move` arm of the `response.dragged()` block,
///    next to the existing `snap_start_sec` preview, resolve the
///    preview track from the pointer's y:
///
///    ```ignore
///    if let Some(pos) = ui.input(|input| input.pointer.interact_pos()) {
///        // Pass `drag.preview_track` (the previous preview), not
///        // `clip.track`: on a `None` region this fn then holds the
///        // previous preview instead of snapping back to the origin.
///        let target_track =
///            drag_preview_track(pos.y, canvas.min.y, rows, drag.preview_track);
///        if let Some(active) = state.drag.as_mut() {
///            active.preview_track = target_track;
///        }
///    }
///    ```
///
///    (`rows`/`canvas` are already in scope there; trim arms leave
///    `preview_track` untouched.) Painting the preview on
///    `preview_track` and carrying the track on the drop outcome
///    stay the follow-up steps 3–4 on [`move_clip_to_track`].
pub fn drag_preview_track(
    pointer_y: f32,
    canvas_min_y: f32,
    track_count: usize,
    current_track: usize,
) -> usize {
    if track_count == 0 {
        return current_track;
    }
    track_at_y_in_layout(pointer_y, canvas_min_y, track_count)
        .unwrap_or(current_track)
        .min(track_count - 1)
}

/// Canvas drop target for a media-pool drag (T2439, Parity R5):
/// the `(start_sec, track)` a pool item released at pointer
/// (`pointer_x`, `pointer_y`) would occupy, or `None` when the
/// pointer is not over a droppable track row.
///
/// Pure composition of the widget's existing conversions:
/// horizontal via [`sec_at_x`] (needs `origin_x`, the content-space
/// x of time zero, and a valid `px_per_sec`), vertical via
/// [`track_at_y_in_layout`] (needs `canvas_min_y`, the painted row
/// count `rows` — the widget's `effective_track_rows` value — and
/// inherits its boundaries exactly: row top inclusive, row bottom
/// exclusive into the following [`TRACK_GAP`], gap pixels resolving
/// to the next row except after the last row).
///
/// `None` regions (no ghost, no drop): pointer left of
/// `min_valid_x` or right of `max_valid_x` — the widget passes the
/// timeline-area rect's edges (right of the frozen track-header
/// gutter .. the canvas right edge), so a release over the gutter
/// or outside the canvas never drops — `pointer_y` above row 0
/// (overview/ruler) or at/below the last row's bottom,
/// `rows == 0`, any non-finite coordinate argument, or an invalid
/// `px_per_sec` (see `px_per_sec_is_valid`). Unlike
/// [`drag_preview_track`] there is deliberately no hold-current
/// fallback: outside the rows is simply not a drop target.
pub fn pool_drop_target(
    pointer_x: f32,
    pointer_y: f32,
    origin_x: f32,
    min_valid_x: f32,
    max_valid_x: f32,
    canvas_min_y: f32,
    rows: usize,
    px_per_sec: f32,
) -> Option<(f32, usize)> {
    if !px_per_sec_is_valid(px_per_sec)
        || !pointer_x.is_finite()
        || !pointer_y.is_finite()
        || !origin_x.is_finite()
        || !min_valid_x.is_finite()
        || !max_valid_x.is_finite()
        || !canvas_min_y.is_finite()
        || pointer_x < min_valid_x.max(origin_x)
        || pointer_x > max_valid_x
    {
        return None;
    }
    let track = track_at_y_in_layout(pointer_y, canvas_min_y, rows)?;
    Some((sec_at_x(pointer_x, origin_x, px_per_sec), track))
}

/// Whether `[start_sec, start_sec + duration_sec)` on `track` would
/// collide with an existing clip (T2439, R5): the non-ripple
/// insert test of `timeline_ops::insert_clip_at`, mirrored on this
/// module's slice exactly as [`move_clip_to_track`] mirrors it for
/// cross-track drops — sanitized spans in `f64`, positive-length
/// overlap only (touching an edge is not an overlap), other tracks
/// ignored, a duration sanitizing to `0.0` never overlaps. The
/// widget uses it to paint the pool-drop ghost blocked; the app's
/// `add_pool_item_at` re-checks authoritatively via
/// `insert_clip_at(.., ripple = false)` before inserting.
pub fn pool_drop_overlaps(
    clips: &[TimelineClip],
    start_sec: f32,
    duration_sec: f32,
    track: usize,
) -> bool {
    let duration_sec = sanitize_non_negative(duration_sec);
    if duration_sec <= 0.0 || !start_sec.is_finite() {
        return false;
    }
    let at_sec = sanitize_non_negative(start_sec) as f64;
    let end_sec = at_sec + duration_sec as f64;
    clips.iter().any(|clip| {
        if clip.track != track {
            return false;
        }
        let other_start_sec = sanitize_non_negative(clip.start_sec) as f64;
        let other_end_sec = other_start_sec + sanitize_non_negative(clip.duration_sec) as f64;
        other_start_sec.max(at_sec) < other_end_sec.min(end_sec)
    })
}

/// Move the clip at `clip_index` to `target_track` at `at_time_sec`,
/// logically remove + non-ripple insert (T1740), mirroring
/// `timeline_ops::insert_clip_at(.., ripple = false)` (T1692)
/// semantics on this module's flat `&mut [TimelineClip]` slice
/// (`&mut Vec<TimelineClip>` callers coerce):
///
/// - The moved interval is
///   `[at_time_sec, at_time_sec + duration)` with the clip's
///   *sanitized* duration (`sanitize_non_negative`), all span math
///   in `f64` from sanitized starts — as in `timeline_ops`'
///   `edit_clip_span_sec`. Every other field (label, colour, peaks,
///   thumb, keyframes, `group_id`, `speed_rate`) is carried verbatim;
///   linked partners on other tracks are NOT moved (the T1692
///   linked-group limitation; widget drags likewise act on the single
///   primary clip).
/// - Overlap on the *target* track rejects (positive-length overlap
///   only; touching an edge is allowed), leaving `clips` completely
///   untouched. Clips on other tracks never constrain the move and
///   nothing ripples/shifts.
/// - Physically the move is in place (only `track`, `start_sec` and
///   the sanitized `duration_sec` are written), so slice order and
///   therefore every other index — selection, an in-progress drag,
///   undo records keyed by index — stays valid. (The existing remove
///   helpers here cannot be reused: `delete_selected` needs a
///   `TimelineState` and clears the selection, `ripple_delete_at`
///   ripples same-track followers.) Literal remove+insert would
///   renumber the moved clip to the end of the vec for no benefit.
/// - `target_track` has no upper bound (tracks are derived from the
///   clips, [`track_count`] = highest + 1, so moving to a fresh track
///   number just adds rows — as with `insert_clip_at`'s source
///   track); drag callers clamp to the painted rows themselves.
///
/// Returns `true` when the clip moved. Returns `false`, leaving
/// `clips` untouched, when: `clip_index` is out of range (including
/// an empty vec); `at_time_sec` is non-finite; the clip's duration
/// sanitizes to `0.0`; the target interval overlaps a clip already
/// on `target_track`; or `target_track` is the clip's *current*
/// track — a same-track move is a no-op here even when
/// `at_time_sec` differs (horizontal repositioning is the existing
/// drag/`moved_start_sec` path, which intentionally permits
/// overlap). A finite negative `at_time_sec` clamps to `0.0`, as in
/// `insert_clip_at`.
///
/// # Pointer wiring (implemented in T2188; sketch as written in T1740)
///
/// The widget drag cannot use this yet (see the section audit
/// above). Exact insertion points, all inside
/// `timeline_ui_readonly`:
///
/// 1. `ClipDrag`: add `original_track: usize` and
///    `preview_track: usize`, initialised to `clip.track` where the
///    `ClipDrag { .. }` literal is built at drag start.
/// 2. In the `DragMode::Move` arm of the `response.dragged()` block,
///    next to the existing `snap_start_sec` preview, resolve the
///    target row from the pointer's y with [`drag_preview_track`]
///    (T2019; pass `drag.preview_track` as `current_track` so a
///    `None` region — over the header/ruler above row 0, or at/below
///    the last row's bottom — holds the previous preview track
///    rather than dropping or jumping the preview):
///
///    ```ignore
///    if let Some(pos) = ui.input(|input| input.pointer.interact_pos()) {
///        let target_track =
///            drag_preview_track(pos.y, canvas.min.y, rows, drag.preview_track);
///        if let Some(active) = state.drag.as_mut() {
///            active.preview_track = target_track;
///        }
///    }
///    ```
///
///    (`rows`/`canvas` are already in scope there; trim arms leave
///    `preview_track` untouched.)
/// 3. Paint: widen `paint_ranges` to `(f32, f32, usize)` (start,
///    duration, track — seeded from `clip.track`, from the drag's
///    `preview_track` while dragging) and give `clip_pixel_rect` a
///    track parameter (it currently reads `clip.track`), so the
///    preview paints on the target row. The T1210 interaction cull
///    is time-range based and untouched.
/// 4. Outcome/drop: carry the track on the report — e.g. add
///    `track: usize` to `ClipMove` (breaking for `app.rs`
///    constructors to update in the same change) or a new
///    `ClipTrackMove { clip_index, track, start_sec }` outcome field
///    set alongside `preview_move`/`moved_clip` — then in
///    `apply_move_and_trim` apply a cross-track drop via this
///    helper (its overlap reject is the drop-time collision
///    behaviour; on `false` the clip keeps its old track/start,
///    which the caller sees as "no move this frame"). Readonly
///    callers apply the reported track+start the same way they
///    apply `moved_clip` today.
pub fn move_clip_to_track(
    clips: &mut [TimelineClip],
    clip_index: usize,
    target_track: usize,
    at_time_sec: f32,
) -> bool {
    let Some(subject) = clips.get(clip_index) else {
        return false;
    };
    if !at_time_sec.is_finite() {
        return false;
    }
    if target_track == subject.track {
        return false;
    }
    let duration_sec = sanitize_non_negative(subject.duration_sec);
    if duration_sec <= 0.0 {
        return false;
    }
    let at_sec = sanitize_non_negative(at_time_sec) as f64;
    let end_sec = at_sec + duration_sec as f64;
    for (other_index, clip) in clips.iter().enumerate() {
        if other_index == clip_index || clip.track != target_track {
            continue;
        }
        let other_start_sec = sanitize_non_negative(clip.start_sec) as f64;
        let other_end_sec = other_start_sec + sanitize_non_negative(clip.duration_sec) as f64;
        if other_start_sec.max(at_sec) < other_end_sec.min(end_sec) {
            return false;
        }
    }
    let Some(clip) = clips.get_mut(clip_index) else {
        return false;
    };
    clip.track = target_track;
    clip.start_sec = sanitize_non_negative(at_time_sec);
    clip.duration_sec = duration_sec;
    true
}

/// Apply a combined move/retime to the clip at `index` (T2061):
/// set its start to `new_start_sec`, moving it to `new_track` when
/// that differs from its current track. Dispatches on the track:
///
/// - `new_track == clip.track` (same-track retime): writes only
///   `start_sec = sanitize_non_negative(new_start_sec)`, mirroring
///   exactly how [`move_clip_to_track`] sanitizes `at_time_sec`
///   (a finite negative start clamps to `0.0`). This branch must NOT
///   delegate to [`move_clip_to_track`], which no-ops same-track
///   moves per T1740. Like the existing drag/`moved_clip` path
///   (`apply_move_and_trim` routes the final report through this fn
///   since T2188), it intentionally permits same-track overlap and leaves
///   the duration and every other field verbatim.
/// - `new_track != clip.track` (cross-track move): delegates
///   verbatim to [`move_clip_to_track`] — note the argument-order
///   swap, this fn's `(new_start_sec, new_track)` against the
///   delegate's `(target_track, at_time_sec)` — inheriting its
///   sanitized-duration write, negative-time clamp, and
///   overlap-reject on the target track (touching edges allowed).
///
/// Guards mirror T1740 and run before either branch: an
/// out-of-range `index` (including an empty vec) or a non-finite
/// `new_start_sec` returns `false` with `clips` completely
/// untouched (the finite check precedes sanitizing, since
/// `sanitize_non_negative` alone would clamp `NaN` to `0.0`
/// instead of rejecting it). Cross-track moves additionally
/// inherit the delegate's zero-sanitized-duration reject. The
/// move is in place, so slice order and every other index stay
/// valid. Returns `true` when the clip was retimed/moved.
pub fn apply_clip_move(
    clips: &mut [TimelineClip],
    index: usize,
    new_start_sec: f32,
    new_track: usize,
) -> bool {
    let Some(current_track) = clips.get(index).map(|clip| clip.track) else {
        return false;
    };
    if !new_start_sec.is_finite() {
        return false;
    }
    if new_track == current_track {
        let Some(clip) = clips.get_mut(index) else {
            return false;
        };
        clip.start_sec = sanitize_non_negative(new_start_sec);
        true
    } else {
        move_clip_to_track(clips, index, new_track, new_start_sec)
    }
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

/// Keyframe times (clip-local seconds, see
/// [`TimelineClip::keyframe_secs`]) strictly before `cut_local_sec`,
/// in stored order. Non-finite and negative times are dropped (they
/// paint nothing anyway).
fn keyframe_secs_before(keyframe_secs: &[f32], cut_local_sec: f32) -> Vec<f32> {
    keyframe_secs
        .iter()
        .copied()
        .filter(|sec| sec.is_finite() && *sec >= 0.0 && *sec < cut_local_sec)
        .collect()
}

/// Keyframe times (clip-local seconds) at or after `cut_local_sec`,
/// rebased to the piece starting at the cut by subtracting it: a
/// keyframe exactly at the cut becomes `0.0` of the right-hand
/// piece. Non-finite and negative times are dropped.
fn keyframe_secs_from(keyframe_secs: &[f32], cut_local_sec: f32) -> Vec<f32> {
    keyframe_secs
        .iter()
        .copied()
        .filter(|sec| sec.is_finite() && *sec >= cut_local_sec)
        .map(|sec| sec - cut_local_sec)
        .collect()
}

/// Blade edge epsilon in seconds at zoom `px_per_sec` (MIGRATION
/// 3.4.3): [`SNAP_THRESHOLD_PX`] worth of seconds — the same pixel
/// distance as drag snapping, so a click aimed at a clip's trim edge
/// is never read as a blade cut. An invalid zoom falls back to
/// [`BLADE_EDGE_EPSILON_SEC`] (the default-zoom value). Pure.
pub fn blade_edge_epsilon_sec(px_per_sec: f32) -> f64 {
    if px_per_sec_is_valid(px_per_sec) {
        (SNAP_THRESHOLD_PX / px_per_sec) as f64
    } else {
        BLADE_EDGE_EPSILON_SEC
    }
}

/// Split time for a blade click on `clip` at `click_sec` (MIGRATION
/// 3.4.3): `Some(click_sec)` when the click is strictly inside the
/// clip and more than [`BLADE_EDGE_EPSILON_SEC`] away from both edges,
/// else `None` (a no-op cut). Times are `f64` seconds at this
/// boundary (the widget converts its `f32` pointer time in and the
/// result back out); the clip's sanitized span `[start, end]` is used,
/// as in [`split_clip_at_time`]. Pure; see
/// [`blade_split_time_at_with_epsilon`] for the per-zoom variant the
/// widget uses.
pub fn blade_split_time_at(click_sec: f64, clip: &TimelineClip) -> Option<f64> {
    blade_split_time_at_with_epsilon(click_sec, clip, BLADE_EDGE_EPSILON_SEC)
}

/// [`blade_split_time_at`] with an explicit edge epsilon in seconds:
/// `Some(click_sec)` only when
/// `start + epsilon < click_sec < end - epsilon` (edges *within* the
/// epsilon, inclusive of its boundary, are rejected, so a click
/// exactly at `start + epsilon` or `end - epsilon` is a no-op). A
/// non-finite or negative epsilon reads as `0.0` (strictly-inside
/// only, as in [`split_at_playhead`]); a non-finite `click_sec` never
/// splits. A clip narrower than `2 * epsilon` can never be cut. Pure.
pub fn blade_split_time_at_with_epsilon(
    click_sec: f64,
    clip: &TimelineClip,
    edge_epsilon_sec: f64,
) -> Option<f64> {
    if !click_sec.is_finite() {
        return None;
    }
    let start_sec = sanitize_non_negative(clip.start_sec) as f64;
    let end_sec = sanitize_non_negative(clip.end_sec()) as f64;
    let epsilon_sec = if edge_epsilon_sec.is_finite() && edge_epsilon_sec > 0.0 {
        edge_epsilon_sec
    } else {
        0.0
    };
    if click_sec <= start_sec + epsilon_sec || click_sec >= end_sec - epsilon_sec {
        None
    } else {
        Some(click_sec)
    }
}

/// Split the first clip that strictly contains `playhead_sec` into two
/// same-track clips at the playhead (see [`split_clip_at_time`] for
/// the shared split mechanics — this helper only locates the clip).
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
    split_clip_at_time(clips, index, playhead_sec)
}

/// Split `clips[clip_index]` at timeline time `at_sec` into two
/// same-track clips: the original keeps its index, start, track,
/// colour, label and peaks with a shortened duration, and a new clip
/// (derived label, see `derived_split_label`) is inserted right after
/// it covering `[at_sec, original_end)`. Both pieces keep a copy of
/// the original peaks and group_id (the whole-clip-stretched
/// approximation of [`peaks_for_clip_range`]; neither piece is
/// re-bucketed). Keyframes split at the cut instead: times before
/// it stay (clip-local) on the left piece, times at/after it move
/// to the right piece rebased by the cut (see
/// `keyframe_secs_before`/`keyframe_secs_from`). Returns `true` if
/// a split happened. This is the targeted form of
/// [`split_at_playhead`] (which locates the clip itself), and the op
/// the blade tool applies to the clicked clip.
///
/// No-ops (return `false`, slice unchanged) when `clip_index` is out
/// of range, `at_sec` is non-finite, or `at_sec` is not strictly
/// inside the clip's sanitized span (on either edge, or outside).
/// There is no state/selection parameter: an existing selection
/// index still points at the first piece.
pub fn split_clip_at_time(clips: &mut Vec<TimelineClip>, clip_index: usize, at_sec: f32) -> bool {
    if !at_sec.is_finite() {
        return false;
    }
    let Some(original) = clips.get(clip_index).cloned() else {
        return false;
    };
    let start_sec = sanitize_non_negative(original.start_sec);
    let end_sec = sanitize_non_negative(original.end_sec());
    let playhead = sanitize_non_negative(at_sec);
    if playhead <= start_sec || playhead >= end_sec {
        return false;
    }
    let index = clip_index;
    let mut right_piece = TimelineClip::new(
        original.track,
        playhead,
        end_sec - playhead,
        derived_split_label(&original.label),
        original.color,
    );
    // `new` defaults peaks to None; the right piece keeps the original
    // clip's peaks verbatim (`None` stays `None`), its group_id (so both
    // pieces stay linked to the same group) and its `thumb` id (the
    // `Copy` texture id repeats on both pieces). The left piece keeps
    // its peaks/thumb untouched in `clips[index]`. Keyframes are not
    // copied verbatim: they split at the cut (clip-local), the right
    // piece's rebased to its own local 0 at the cut (see the helpers).
    right_piece.peaks = original.peaks.clone();
    right_piece.thumb = original.thumb;
    right_piece.group_id = original.group_id.clone();
    // The clip gain is a whole-clip scalar (T2708), so both pieces
    // keep the original's level verbatim.
    right_piece.volume = original.volume;
    let cut_local_sec = playhead - start_sec;
    right_piece.keyframe_secs = keyframe_secs_from(&original.keyframe_secs, cut_local_sec);
    clips[index].keyframe_secs = keyframe_secs_before(&original.keyframe_secs, cut_local_sec);
    clips[index].duration_sec = cut_local_sec;
    clips.insert(index + 1, right_piece);
    true
}

/// Ripple-trim `clips[clip_index]` to `new_duration_sec`: set its
/// duration and shift every following clip on the same track by the
/// delta (`new - old`, so shortening pulls followers left and
/// lengthening pushes them right), closing/opening the gap at the
/// trimmed clip's end. Returns `true` if the trim applied.
///
/// "Following" is temporal, not slice position (as in
/// [`ripple_delete_at`]): same-track clips starting at or after the
/// trimmed clip's old end shift — an adjacent follower starting
/// exactly at the old end moves with it — while preceding clips,
/// overlapping clips that start before the old end, and clips on
/// other tracks are untouched, so slice order does not matter.
/// Shifted starts are clamped to `>= 0.0`. Clips shift in place, so
/// their label, colour and `peaks` carry along verbatim.
///
/// No-ops (return `false`, slice unchanged) on an out-of-range
/// `clip_index`, or a `new_duration_sec` that is non-finite or
/// `<= 0.0` (via [`sanitize_non_negative`] it must sanitize to a
/// positive duration). A same-duration trim applies (`true`) and
/// shifts nothing.
pub fn ripple_trim_clip(
    clips: &mut [TimelineClip],
    clip_index: usize,
    new_duration_sec: f32,
) -> bool {
    let new_duration_sec = sanitize_non_negative(new_duration_sec);
    if new_duration_sec <= 0.0 {
        return false;
    }
    let (track, old_end_sec, delta_sec) = {
        let Some(clip) = clips.get(clip_index) else {
            return false;
        };
        let old_duration_sec = sanitize_non_negative(clip.duration_sec);
        (
            clip.track,
            sanitize_non_negative(clip.end_sec()),
            new_duration_sec - old_duration_sec,
        )
    };
    clips[clip_index].duration_sec = new_duration_sec;
    if delta_sec == 0.0 {
        return true;
    }
    for (index, clip) in clips.iter_mut().enumerate() {
        if index == clip_index {
            continue;
        }
        if clip.track != track {
            continue;
        }
        let start_sec = sanitize_non_negative(clip.start_sec);
        if start_sec >= old_end_sec {
            // In-place shift: label, colour and peaks carry along.
            clip.start_sec = sanitize_non_negative(start_sec + delta_sec);
        }
    }
    true
}

/// Freeze-frame `clips[clip_idx]` at `at_sec`: insert a held copy of the
/// clip lasting `hold_sec` seconds and return `true`. The held copy
/// starts at `at_sec`, keeps the clip's track/colour/peaks/thumb, and is
/// labelled with the `"(freeze)"` suffix (see `derived_freeze_label`).
/// `at_sec` is absolute timeline time; the freeze's clip-local time is
/// `at_sec - start_sec`. Keyframes are clip-local, so they follow the
/// split mapping at that local cut: the held copy gets empty
/// `keyframe_secs` (a frozen frame has no keyframed animation over its
/// hold), a truncated left piece keeps `keyframe_secs_before`, and a
/// remainder piece gets `keyframe_secs_from` rebased to its own local
/// zero. At the start edge the remainder is the same clip shifted later
/// (local cut `0.0`, so its valid keyframes carry over unchanged); at
/// the end edge there is no remainder and the intact clip keeps its
/// keyframes verbatim.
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
    // `at_sec` is absolute timeline time (validated against the
    // sanitized `[start_sec, end_sec]` above); keyframes are clip-local,
    // so the freeze cut in local time is `at_sec - start_sec`, exactly
    // as in `split_at_playhead`.
    let freeze_local_sec = at_sec - start_sec;

    let mut freeze = TimelineClip::new(
        original.track,
        at_sec,
        hold_sec,
        derived_freeze_label(&original.label),
        original.color,
    );
    // `new` defaults peaks to None; the held copy keeps the original
    // clip's peaks verbatim (`None` stays `None`), its group_id and its
    // `thumb` id, as in a split.
    freeze.peaks = original.peaks.clone();
    freeze.thumb = original.thumb;
    freeze.group_id = original.group_id.clone();
    // The clip gain is a whole-clip scalar (T2708): the held copy
    // keeps the original's level verbatim.
    freeze.volume = original.volume;
    // Deliberately NOT copied: a frozen frame has no keyframed animation
    // over its hold, so the held copy's `keyframe_secs` stays empty (the
    // `TimelineClip::new` default, stated explicitly here).
    freeze.keyframe_secs = Vec::new();

    if at_sec == end_sec {
        // End edge: no right piece to split off; the freeze simply
        // extends the clip by `hold_sec`. The clip itself is intact (not
        // truncated or rebased), so its keyframes are left verbatim; only
        // the held copy above is empty.
        clips.insert(clip_idx + 1, freeze);
        return true;
    }
    if at_sec == start_sec {
        // Start edge: hold the first frame before the clip plays; the
        // clip itself is unchanged apart from starting `hold_sec` later.
        // That shifted clip is the remainder (same clip, not a new
        // piece): its local origin is unchanged and the local freeze cut
        // is `0.0`, so `keyframe_secs_from(.., 0.0)` carries its valid
        // keyframes over verbatim (the helper drops non-finite/negative
        // times, as for a split's right piece).
        clips[clip_idx].keyframe_secs =
            keyframe_secs_from(&original.keyframe_secs, freeze_local_sec);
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
    right_piece.thumb = original.thumb;
    right_piece.group_id = original.group_id.clone();
    // The clip gain is a whole-clip scalar (T2708): the remainder
    // keeps the original's level verbatim.
    right_piece.volume = original.volume;
    // Split-style keyframe mapping at the local freeze cut (as in
    // `split_at_playhead`): the truncated left piece keeps only times
    // before the cut, and the remainder keeps times at/after it rebased
    // to its own local zero (a keyframe exactly at the cut lands at
    // `0.0`). The held copy inserted between them stays empty (above).
    right_piece.keyframe_secs = keyframe_secs_from(&original.keyframe_secs, freeze_local_sec);
    clips[clip_idx].keyframe_secs = keyframe_secs_before(&original.keyframe_secs, freeze_local_sec);
    clips[clip_idx].duration_sec = at_sec - start_sec;
    clips.insert(clip_idx + 1, freeze);
    clips.insert(clip_idx + 2, right_piece);
    true
}

// ---------------------------------------------------------------------------
// Model freeze-frame (T605): the T555 freeze op mapped to `model::Clip`
// ---------------------------------------------------------------------------

use crate::model;

/// Freeze-frame `clips[clip_idx]` at timeline time `at_sec` on the
/// *project model* (`model::Clip`, `f64` seconds), mirroring
/// [`freeze_frame_at`] (T555) on the view-local `TimelineClip` slice:
/// split the clip at `at_sec`, insert a held copy lasting `hold_sec`,
/// and shift only the remainder later by `hold_sec` (no ripple of
/// later clips, no collision check — as with T555). Returns `true` if
/// a freeze was inserted. On `false` the slice is unchanged.
///
/// TS semantics this maps onto (`packages/core/src/video/speed-engine.ts`,
/// `apps/web/.../SpeedRampSection.tsx`): a freeze is a
/// `FreezeFrame { id, clipId, sourceTime, startTime, duration }` entry
/// whose times are *clip-local* — the UI creates one with
/// `sourceTime == startTime == playhead - clip.startTime`, and playback
/// compares `playbackTime == time - clip.startTime` against
/// `[startTime, startTime + duration)`, returning `sourceTime` inside
/// the window (callers add `clip.inPoint` for the absolute source
/// time). This converter keeps the T555 split/insert shape for the
/// model slice, so the held copy becomes its own clip: it carries a
/// single `FreezeFrame` with `clip_id == freeze_clip_id` and clip-local
/// `source_time == start_time == 0.0` (its held frame is its first
/// frame), `duration == hold_sec`, and `in_point == out_point ==` the
/// source frame at `at_sec` (zero source span pins the frame). Its
/// `speed_keyframes` are cleared (a ramp belongs to the original
/// clip's timeline); its other fields are the original's verbatim.
///
/// The left piece keeps the original id/start and is cut at `at_sec`;
/// the remainder (new id `remainder_clip_id`, only used in the middle
/// case) resumes at `at_sec + hold_sec` with its duration preserved.
/// Source points are linear in the clip's timeline offset (as in TS
/// `createClipFragment`): forward clips map `in_point..out_point`
/// forwards, reversed clips (`reversed` or negative `speed`) map them
/// backwards, and piece `in_point`/`out_point` are the min/max of the
/// mapped endpoints. Pre-existing `freeze_frames`/`speed_keyframes`
/// on the original are retained verbatim on the left/remainder pieces
/// (TS fragments likewise retain nonlinear records; remapping them
/// onto the shifted remainder is separate integration work, as is any
/// keyframe/automation remapping — all other fields are cloned).
///
/// At the edges no zero-duration piece is produced, as in T555:
/// `at_sec == start_time` inserts the freeze at `clip_idx` and shifts
/// the intact original later by `hold_sec`; `at_sec == end` leaves the
/// original unchanged and appends the freeze after it.
///
/// New ids are caller-supplied (this stays pure/deterministic; TS
/// mints `freeze-<Date.now>-<random>` ids inline). No-ops (return
/// `false`) when: any new id that would be used is empty, `freeze_clip_id`
/// / `remainder_clip_id` (middle case) collide with an existing clip id
/// or each other, `freeze_frame_id` collides with an existing freeze
/// frame id in the slice, `clip_idx` is out of range, the clip's
/// `start_time` is non-finite/negative or its `duration` is
/// non-finite/`<= 0.0` (or `in_point`/`out_point` non-finite),
/// `at_sec` is non-finite or outside `[start_time, end]`, or
/// `hold_sec` is non-finite/`<= 0.0`, or the shifted resume time
/// overflows to non-finite.
pub fn freeze_frame_at_model(
    clips: &mut Vec<model::Clip>,
    clip_idx: usize,
    at_sec: f64,
    hold_sec: f64,
    freeze_clip_id: &str,
    remainder_clip_id: &str,
    freeze_frame_id: &str,
) -> bool {
    if !at_sec.is_finite() || !hold_sec.is_finite() || hold_sec <= 0.0 {
        return false;
    }
    if freeze_clip_id.is_empty() || freeze_frame_id.is_empty() {
        return false;
    }
    let Some(original) = clips.get(clip_idx).cloned() else {
        return false;
    };
    let start_sec = original.start_time;
    let duration_sec = original.duration;
    if !start_sec.is_finite()
        || start_sec < 0.0
        || !duration_sec.is_finite()
        || duration_sec <= 0.0
        || !original.in_point.is_finite()
        || !original.out_point.is_finite()
    {
        return false;
    }
    let end_sec = start_sec + duration_sec;
    if !end_sec.is_finite() || at_sec < start_sec || at_sec > end_sec {
        return false;
    }
    let resume_sec = at_sec + hold_sec;
    if !resume_sec.is_finite() {
        return false;
    }
    let middle = at_sec > start_sec && at_sec < end_sec;
    if middle && remainder_clip_id.is_empty() {
        return false;
    }
    if middle && remainder_clip_id == freeze_clip_id {
        return false;
    }
    if clips
        .iter()
        .any(|clip| clip.id == freeze_clip_id || (middle && clip.id == remainder_clip_id))
    {
        return false;
    }
    if clips.iter().any(|clip| {
        clip.freeze_frames
            .as_ref()
            .is_some_and(|frames| frames.iter().any(|frame| frame.id == freeze_frame_id))
    }) {
        return false;
    }

    // Source frame at a clip-local timeline offset, forward or
    // reversed (a zero/degenerate source span holds `in_point`).
    let reversed =
        original.reversed.unwrap_or(false) || original.speed.is_some_and(|speed| speed < 0.0);
    let source_span = original.out_point - original.in_point;
    let source_at = |offset_sec: f64| -> f64 {
        if source_span <= 0.0 {
            original.in_point
        } else {
            let fraction = offset_sec / duration_sec;
            if reversed {
                original.out_point - source_span * fraction
            } else {
                original.in_point + source_span * fraction
            }
        }
    };
    let bounds = |a: f64, b: f64| (a.min(b), a.max(b));

    let held_source = source_at(at_sec - start_sec);
    let mut freeze = original.clone();
    freeze.id = freeze_clip_id.to_owned();
    freeze.start_time = at_sec;
    freeze.duration = hold_sec;
    freeze.in_point = held_source;
    freeze.out_point = held_source;
    freeze.speed_keyframes = None;
    freeze.freeze_frames = Some(vec![model::FreezeFrame {
        id: freeze_frame_id.to_owned(),
        clip_id: freeze_clip_id.to_owned(),
        source_time: 0.0,
        start_time: 0.0,
        duration: hold_sec,
        extra: std::collections::BTreeMap::new(),
    }]);

    if at_sec == end_sec {
        clips.insert(clip_idx + 1, freeze);
        return true;
    }
    if at_sec == start_sec {
        clips[clip_idx].start_time = start_sec + hold_sec;
        clips.insert(clip_idx, freeze);
        return true;
    }

    // Middle: left piece cut at `at_sec`, freeze, then the remainder
    // shifted out by the hold (T555 shape).
    let offset_sec = at_sec - start_sec;
    let (left_in, left_out) = bounds(source_at(0.0), source_at(offset_sec));
    let (right_in, right_out) = bounds(source_at(offset_sec), source_at(duration_sec));
    let mut remainder = original.clone();
    remainder.id = remainder_clip_id.to_owned();
    remainder.start_time = resume_sec;
    remainder.duration = end_sec - at_sec;
    remainder.in_point = right_in;
    remainder.out_point = right_out;

    clips[clip_idx].duration = offset_sec;
    clips[clip_idx].in_point = left_in;
    clips[clip_idx].out_point = left_out;
    clips.insert(clip_idx + 1, freeze);
    clips.insert(clip_idx + 2, remainder);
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
///
/// Track lock (T1767): if the selected clip sits on a locked track
/// ([`can_edit_track`]) this is a no-op returning `false` — the
/// clips, the selection and any drag are all left unchanged (the
/// selection is preserved so unlocking and deleting again works).
pub fn delete_selected(state: &mut TimelineState, clips: &mut Vec<TimelineClip>) -> bool {
    let Some(index) = state.selected else {
        return false;
    };
    if index >= clips.len() {
        state.selected = None;
        return false;
    }
    if !can_edit_track(state, clips[index].track) {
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
///
/// Track lock (T1767): if the selected clip sits on a locked track
/// ([`can_edit_track`]) this is a no-op returning `false` — nothing
/// is removed or shifted and the selection is preserved. (The
/// stateless [`ripple_delete_at`] takes no `TimelineState`, so it
/// cannot read the lock map; this stateful wrapper is the gated
/// entry point the widget uses.)
pub fn ripple_delete_selected(
    state: &mut TimelineState,
    clips: &mut Vec<TimelineClip>,
) -> bool {
    let Some(index) = state.selected else {
        return false;
    };
    let Some(removed) = clips.get(index).cloned() else {
        state.selected = None;
        return false;
    };
    if !can_edit_track(state, removed.track) {
        return false;
    }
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
/// peaks, duration and `keyframe_secs` verbatim, derived `"… copy"`
/// label) starting where the original ends, select the copy, and return
/// its index. Keyframes carry over unchanged — unlike a split or freeze
/// — because the copy has the same duration and clip-local timing, so
/// its animation is identical to the original's. The copy is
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
    // `new` defaults peaks/group_id/thumb to None; the copy keeps the
    // original's peaks, group and `thumb` id verbatim (`None` stays
    // `None`), so a duplicated clip stays linked to its group and keeps
    // its filmstrip. Keyframes are also copied verbatim: the copy has
    // the same duration/timing (clip-local times need no rebasing), so
    // the animation repeats identically.
    copy.peaks = original.peaks.clone();
    copy.thumb = original.thumb;
    copy.group_id = original.group_id.clone();
    copy.keyframe_secs = original.keyframe_secs.clone();
    // The clip gain is a whole-clip scalar (T2708): the copy keeps
    // the original's level verbatim.
    copy.volume = original.volume;
    let new_index = index + 1;
    clips.insert(new_index, copy);
    adjust_drag_after_insert(state, new_index);
    state.selected = Some(new_index);
    Some(new_index)
}

// ---------------------------------------------------------------------------
// T2195: detached clip clipboard (copy/paste, pure helpers)
// ---------------------------------------------------------------------------
//
// `duplicate_selected` above is the stateful single-clip form (it
// needs `&mut TimelineState`, inserts the copy after the original,
// and selects it), and `crate::timeline_ops::duplicate_clips_at_offset`
// (T2071) is the in-place same-vec form (addressed by indices into the
// vec being extended, shifted by a caller offset, minted group ids).
// Neither fits the later app Cut/Copy/Paste wiring: the source clips
// and the paste target may be different vecs (the sources may since
// have been edited, moved or deleted), and a paste target is an
// absolute time, not an offset from each source. So the clipboard is
// a *detached snapshot*: [`copy_clips_to_clipboard`] clones the
// addressed clips into a [`ClipClipboard`] the caller stores, and
// [`paste_clips_from_clipboard`] re-bases those clones onto any
// target vec. This section is pure library code only — no widget or
// key handling and no OS clipboard; the app wiring owns storing the
// `ClipClipboard` and choosing the paste time/track.

/// A detached snapshot of copied timeline clips (T2195), produced by
/// [`copy_clips_to_clipboard`] and consumed by
/// [`paste_clips_from_clipboard`]. `TimelineClip` derives `Clone`, so
/// this container derives `Debug`/`Clone`/`PartialEq` the same way.
///
/// The clones are deep with respect to the clip values (label,
/// peaks, keyframes, group id): editing or deleting the source
/// clips after the copy does not affect the snapshot. A `thumb`
/// texture id is carried verbatim, with the same lifetime caveat as
/// [`TimelineClip::thumb`] (the caller must keep the owning texture
/// handle alive while a pasted clip paints). The pub field also lets
/// callers (and tests) build a clipboard by hand:
/// `ClipClipboard { clips: vec![..] }`.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipClipboard {
    /// The copied clips, stored verbatim (see
    /// [`copy_clips_to_clipboard`] for the ordering/dedup rules) in
    /// the order [`paste_clips_from_clipboard`] appends them.
    pub clips: Vec<TimelineClip>,
}

/// Snapshot the clips at `indices` into a detached [`ClipClipboard`]
/// (T2195): the library half of Copy (and of Cut, whose deletion
/// half stays with the caller/`delete_selected`-style helpers, since
/// no selection state is passed here).
///
/// - **Selection/order.** Valid indices are stored in **ascending
///   slice-index order**, regardless of the order they are given in,
///   and a repeated index copies once — clipboard-as-selection-set
///   semantics, like [`SelectionSet::selected_sorted`]. This
///   deliberately differs from `crate::timeline_ops::duplicate_clips_at_offset`
///   (T2071), which copies in literal input order and copies a
///   repeated index repeatedly: a clipboard snapshot of a selection
///   is a set, and its stored order is what paste appends/returns.
/// - **Validity.** Out-of-range indices (`>= clips.len()`) are
///   skipped and produce nothing. An empty `indices`, an empty
///   `clips`, or all-out-of-range indices yield an empty clipboard.
/// - **Content.** Each stored clip is a verbatim clone of its source
///   — every field carried unchanged, including a stored
///   `start_sec`/`duration_sec` even if unsanitised by direct
///   assignment, the label (no derived `"… copy"` suffix, unlike
///   [`duplicate_selected`]), `group_id`, peaks, thumb, keyframes
///   (clip-local, so no rebasing) and speed rate. Sanitization only
///   happens at paste time, for the start computation. The source
///   slice is borrowed immutably and never modified.
pub fn copy_clips_to_clipboard(clips: &[TimelineClip], indices: &[usize]) -> ClipClipboard {
    let mut valid: Vec<usize> = indices
        .iter()
        .copied()
        .filter(|&index| index < clips.len())
        .collect();
    valid.sort_unstable();
    valid.dedup();
    ClipClipboard {
        clips: valid.into_iter().map(|index| clips[index].clone()).collect(),
    }
}

/// Paste the clips in `clipboard` onto the end of `target`,
/// re-based so the earliest copied clip starts at `at_sec`, and
/// return the new slice indices of the pasted clips (T2195).
///
/// The stored relative offsets are preserved: with `min_start` the
/// smallest sanitized start among the copied clips (each stored
/// start sanitized via `sanitize_non_negative`, so non-finite or
/// negative stored starts count as `0.0`), each pasted clip's start
/// is `original_start - min_start + at_sec`. The arithmetic mirrors
/// `crate::timeline_ops::duplicate_clips_at_offset` (T2071): it goes
/// through [`nudged_start_sec`] (sanitized stored start plus the
/// derived offset, computed in `f64`, clamped to `>= 0.0` and capped
/// at `f32::MAX`) — the same helpers that op uses. `at_sec` itself
/// is sanitized the same way a clip start is: a finite negative
/// value clamps to `0.0` (preserving the relative offsets instead
/// of clamping each clip individually).
///
/// - **Non-finite `at_sec`** (`NaN`/±∞) rejects the paste entirely,
///   mirroring that op's non-finite-offset rejection: an empty vec
///   is returned and `target` is left completely untouched; the
///   value is never coerced to `0.0`. An empty clipboard likewise
///   returns an empty vec untouched.
/// - **Tracks.** With `track_override: Some(track)`, *every* pasted
///   clip lands on that track — relative track offsets are not
///   preserved (a linked audio/video pair collapses onto the one
///   track), and the track is not clamped to any existing track
///   count (rows are derived from the slice, so a new track value
///   pastes onto a new row; track policy is the caller's, as with
///   the other helpers). With `None`, each pasted clip keeps its
///   copied track.
/// - **Content/group/id.** Each pasted clip is a verbatim clone of
///   its clipboard clip apart from `start_sec` (above) and `track`
///   (when overridden): duration, label (no `"… copy"` suffix,
///   unlike [`duplicate_selected`]), colour, peaks, thumb,
///   keyframes and speed rate carry over unchanged, and
///   `group_id` is **preserved verbatim**. That is a deliberate
///   deviation from T2071's duplicate, which mints a fresh id into
///   `group_id` and so breaks source-group linkage: a pasted linked
///   pair stays linked to *each other* — and, as a consequence the
///   caller must know about, to any still-present source clips
///   sharing the same `group_id` (see [`linked_indices`]); clear
///   `group_id` on the returned indices afterwards to unlink.
///   Consistently, there is **no `id_mint` parameter** (another
///   deliberate deviation from the T2071-shaped signature this
///   helper was specified with): a [`TimelineClip`] has no `id`
///   field to mint into — its only identifier field is `group_id`,
///   and overwriting it with minted ids would defeat paste-linking.
/// - **Append order/return.** Pasted clips are pushed onto the end
///   of `target` in clipboard order, after all pre-existing clips,
///   which keep their slice positions and values; the returned vec
///   holds their new indices in that same order
///   (`old_len, old_len + 1, …`) for the caller to select/record.
///   The clipboard is only borrowed, so it can be pasted repeatedly.
/// - **No collision policy.** There is no ripple, snapping or
///   overlap handling (mirroring the duplicate helpers): a pasted
///   clip may land on any existing clip. No selection state is
///   touched (none is passed).
pub fn paste_clips_from_clipboard(
    clipboard: &ClipClipboard,
    target: &mut Vec<TimelineClip>,
    at_sec: f32,
    track_override: Option<usize>,
) -> Vec<usize> {
    if clipboard.clips.is_empty() || !at_sec.is_finite() {
        return Vec::new();
    }
    // Earliest copied start, sanitized the way `TimelineClip::new`
    // and the T2071 duplicate sanitize starts (non-finite/negative
    // counts as 0.0). At least one clip is present (checked above),
    // so the fold always lands on a finite sanitized start.
    let min_start_sec = clipboard
        .clips
        .iter()
        .map(|clip| sanitize_non_negative(clip.start_sec))
        .fold(f32::INFINITY, f32::min);
    let offset_sec = sanitize_non_negative(at_sec) - min_start_sec;
    if !offset_sec.is_finite() {
        return Vec::new();
    }
    // Build the pasted clips first, from an immutable borrow of the
    // clipboard; `target` is only extended once every start has
    // been computed, so a failure above leaves it untouched.
    // `nudged_start_sec` sanitizes each stored start itself and
    // returns `None` only for a non-finite delta (excluded above).
    let mut pasted: Vec<TimelineClip> = Vec::with_capacity(clipboard.clips.len());
    for clip in &clipboard.clips {
        let Some(start_sec) = nudged_start_sec(clip.start_sec, offset_sec) else {
            return Vec::new();
        };
        let mut copy = clip.clone();
        copy.start_sec = start_sec;
        if let Some(track) = track_override {
            copy.track = track;
        }
        pasted.push(copy);
    }
    let base_index = target.len();
    let new_indices: Vec<usize> = (base_index..base_index + pasted.len()).collect();
    target.extend(pasted);
    new_indices
}

// ---------------------------------------------------------------------------
// Linked selection (T615, pure helpers, unit-tested below)
// ---------------------------------------------------------------------------

/// Indices of the clips linked to `selected` (T615), in slice order:
/// `selected` itself plus every clip sharing its non-empty
/// [`TimelineClip::group_id`], across tracks (the usual linked
/// audio/video pair sits on different tracks). This is the
/// unconditional group expansion — it does not consult
/// [`TimelineState::linked_selection`]; use
/// [`TimelineState::linked_indices`] for the flag-gated version, or
/// gate on the flag at the call site.
///
/// An ungrouped selected clip (`group_id: None`, or an empty id set by
/// direct assignment) links to nothing else — in particular two
/// ungrouped clips never link to each other — so the result is just
/// `vec![selected]`. No selection, a stale selection past the end of
/// `clips`, or an empty slice yields an empty vec.
pub fn linked_indices(clips: &[TimelineClip], selected: Option<usize>) -> Vec<usize> {
    let Some(index) = selected else {
        return Vec::new();
    };
    let Some(selected_clip) = clips.get(index) else {
        return Vec::new();
    };
    let group_id = selected_clip
        .group_id
        .as_deref()
        .filter(|group_id| !group_id.is_empty());
    match group_id {
        None => vec![index],
        Some(group_id) => clips
            .iter()
            .enumerate()
            .filter_map(|(clip_index, clip)| {
                (clip.group_id.as_deref() == Some(group_id)).then_some(clip_index)
            })
            .collect(),
    }
}

/// Whether the clip at `index` paints with the selection outline
/// (T2056): `index` is the primary [`TimelineState::selected`],
/// is in the caller-supplied `linked` slice, or is in the
/// multi-selection [`TimelineState::selection_set`]. The widget's
/// clip paint loop passes its flag-gated
/// [`TimelineState::linked_indices`] slice as `linked` (this
/// helper itself recomputes no group expansion and consults no
/// clips slice or `linked_selection` flag) and paints every
/// outlined clip with the same white stroke. The explicit primary
/// check keeps the predicate correct for any `linked` slice —
/// unlike the flag-gated slice the widget passes, it need not
/// already contain the primary. Pure and boundless: a stale
/// `index` still reports outlined when the primary or the set
/// names it (the paint loop only queries enumerated clips, and
/// the widget prunes the set at the frame start). Outline only:
/// this says nothing about the lightened selected fill, the
/// primary-only trim hints, dimming of non-members (none is
/// added), or which clip edits act on.
pub fn clip_is_selection_outlined(
    state: &TimelineState,
    index: usize,
    linked: &[usize],
) -> bool {
    state.selected == Some(index)
        || linked.contains(&index)
        || state.selection_set.contains(index)
}

// ---------------------------------------------------------------------------
// Range selection indices (T1900, pure helpers, unit-tested below)
// ---------------------------------------------------------------------------

/// Number of indices in the inclusive range between `anchor` and
/// `target` (T1900): `abs_diff + 1`, saturating at `usize::MAX`
/// instead of wrapping — so the widest possible range
/// (`0..=usize::MAX`, either way round) counts as `usize::MAX`, and
/// equal endpoints count as `1`. Order-independent. Pure.
///
/// This is the count [`selection_range_indices`] would materialize;
/// check it before calling that helper on untrusted endpoints.
pub fn selection_range_inclusive_count(anchor: usize, target: usize) -> usize {
    anchor.abs_diff(target).saturating_add(1)
}

/// Inclusive, ascending slice-index range between `anchor` and
/// `target` (T1900), order-independent: `(anchor, target)` and
/// `(target, anchor)` give the same vec, from
/// `min(anchor, target)` up to and including `max(anchor, target)`
/// (a single index when the endpoints are equal). Pure.
///
/// No slice is consulted, so the result may contain indices past
/// any particular clip list — use [`clips_between_indices`] for the
/// slice-clamped variant. The vec has
/// [`selection_range_inclusive_count`] entries, so that helper can
/// be used to sanity-check the allocation before materializing.
pub fn selection_range_indices(anchor: usize, target: usize) -> Vec<usize> {
    let lo = anchor.min(target);
    let hi = anchor.max(target);
    (lo..=hi).collect()
}

/// Clip-aware range selection (T1900): the slice indices in
/// `clips` between `anchor` and `target`, inclusive and ascending —
/// the intersection of [`selection_range_indices`] with
/// `0..clips.len()`. Order-independent, like the plain helper.
///
/// Indices are slice indices (the same basis as
/// [`TimelineState::selected`] and [`linked_indices`]), in slice
/// order — not temporal order, and with no linked-group expansion:
/// track, times and `group_id` are ignored. An endpoint past the
/// last clip clamps to that last clip, while endpoints both past
/// the end (or an empty `clips` slice) yield an empty vec; no
/// returned index is ever `>= clips.len()`. Clamping happens
/// before materializing, so a huge `target` cannot force an
/// allocation larger than `clips.len()` entries. Pure.
///
/// Indices only (T1900; state T1979, widget wiring T2047): this
/// helper itself adds no widget wiring, and the widget's
/// `Shift`-click path does not call it — that path is
/// [`TimelineState::extend_selection_to`], which unions the
/// unclamped [`selection_range_indices`] range from the primary
/// `selected` anchor into [`TimelineState::selection_set`] (see
/// [`SelectionSet`]). This clamped variant remains for callers
/// who need the range materialised against a concrete clips
/// slice (e.g. to act on exactly those clips).
pub fn clips_between_indices(clips: &[TimelineClip], anchor: usize, target: usize) -> Vec<usize> {
    if clips.is_empty() {
        return Vec::new();
    }
    let last = clips.len() - 1;
    let lo = anchor.min(target);
    let hi = anchor.max(target).min(last);
    if lo > hi {
        Vec::new()
    } else {
        selection_range_indices(lo, hi)
    }
}

// ---------------------------------------------------------------------------
// Multi-select state (T1979; wired into TimelineState T2047,
// unit-tested below)
// ---------------------------------------------------------------------------

/// Multi-clip selection state (T1979, wired into the widget
/// T2047): a sorted set of selected slice indices, stored on
/// [`TimelineState::selection_set`] alongside the single
/// `Option<usize>` primary selection
/// ([`TimelineState::selected`], UNCHANGED as the primary/anchor
/// index for the existing single-clip paths and outcome
/// reporting).
///
/// Widget wiring (T2047): the primary clip-click branch in
/// `timeline_ui_readonly` dispatches on exact modifiers (see
/// `clip_click_selection_action`) — plain click:
/// [`TimelineState::select_clip_only`] (`select(index)` plus
/// `selected = Some(index)`); `Ctrl`/`Cmd`-only click:
/// [`TimelineState::toggle_clip_selection`]; `Shift`-only click:
/// [`TimelineState::extend_selection_to`], which unions the
/// unclamped range from the primary anchor via
/// [`SelectionSet::extend_range`] (callers needing the range
/// clamped to a slice can materialise [`clips_between_indices`]
/// themselves). Drag-start, secondary-click and keyboard-cycling
/// single-selects go through [`TimelineState::select_clip`],
/// which resets the set to the singleton, so the two selections
/// stay in sync on those paths; direct assignment to the pub
/// `selected` field bypasses the sync (see the field docs).
/// The widget prunes with [`SelectionSet::retain_within`]
/// (`clips.len()`) at the readonly frame start and, in
/// `timeline_ui_vec`, after the reported edits have been
/// applied to the `Vec`.
///
/// Painting (T2056): the widget outlines every index in
/// [`SelectionSet::selected_sorted`] alongside the primary
/// `selected` and its linked group (same white stroke; outline
/// only — no dimming of non-members, and the lightened fill/trim
/// hints stay primary/linked-only; see
/// [`clip_is_selection_outlined`]). Still follow-ups (not this
/// wave): rebuilding/remapping the set when an
/// insert/delete/split shifts slice indices (`retain_within`
/// only drops indices `>= len`; it does not renumber), routing
/// `app.rs`'s direct `selected` assignments through the helpers,
/// and only then letting multi-clip drag/delete/duplicate act
/// on the set instead of the single primary clip. Indices are
/// positional slice indices (the same basis as
/// [`TimelineState::selected`] / [`linked_indices`]); nothing
/// here consults a clips slice, so out-of-range indices can be
/// stored until pruned with [`SelectionSet::retain_within`].
/// Pure value type: no egui, no allocation beyond the set's own
/// nodes (and the vec returned by
/// [`SelectionSet::selected_sorted`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionSet {
    /// Selected slice indices, ascending (the `BTreeSet` iteration
    /// order); duplicates are impossible by construction. Pub so
    /// callers can build/inspect a set directly (e.g.
/// `SelectionSet { indices: BTreeSet::from([1, 3]) }` in tests, or
    /// folding a [`clips_between_indices`] vec in when a caller
    /// needs a slice-clamped range); the methods below are
    /// the intended mutation surface.
    pub indices: std::collections::BTreeSet<usize>,
}

impl Default for SelectionSet {
    fn default() -> Self {
        Self::new()
    }
}

impl SelectionSet {
    /// An empty selection (no selected clips).
    pub fn new() -> Self {
        Self {
            indices: BTreeSet::new(),
        }
    }

    /// An empty selection; alias for [`Self::new`] (and for
    /// [`Default::default`]), for call sites that read better
    /// against an explicit "nothing selected" state.
    pub fn empty() -> Self {
        Self::new()
    }

    /// Toggle `index`: selected becomes unselected, unselected
    /// becomes selected; every other index is untouched. Returns
    /// the new state of `index` (`true` = now selected,
    /// `false` = now deselected) — the Ctrl/Cmd+click primitive.
    /// Pure set operation: no slice is consulted, so any
    /// `usize` may be toggled (prune with
    /// [`Self::retain_within`] once a slice length is known).
    pub fn toggle(&mut self, index: usize) -> bool {
        if self.indices.remove(&index) {
            false
        } else {
            self.indices.insert(index);
            true
        }
    }

    /// Replace the whole selection with exactly `{index}` (the
    /// plain-click primitive), discarding every previously
    /// selected index. Selecting the already-only index is a
    /// no-op. No slice is consulted.
    pub fn select(&mut self, index: usize) {
        self.indices.clear();
        self.indices.insert(index);
    }

    /// Union the inclusive range `anchor..=target` into the
    /// selection (the shift-click *extend* primitive): every
    /// index of [`selection_range_indices`] (order-independent —
    /// `(anchor, target)` and `(target, anchor)` agree) is added,
    /// and indices already selected outside the range are kept.
    /// Contrast [`Self::select`], which replaces everything, and
    /// a leading `select(anchor)` + `extend_range(..)`, which
    /// gives the classic replace-with-range behaviour (the
    /// widget's `Shift`-click instead unions onto the existing
    /// set — see [`TimelineState::extend_selection_to`]).
    ///
    /// No slice is consulted, so the range is NOT clamped to any
    /// clip list (unlike [`clips_between_indices`]): a range past
    /// the end stores indices `>= clips.len()` until
    /// [`Self::retain_within`] prunes them, and the vec has
    /// [`selection_range_inclusive_count`] entries, so check that
    /// count before materializing a range from untrusted
    /// endpoints.
    pub fn extend_range(&mut self, anchor: usize, target: usize) {
        self.indices.extend(selection_range_indices(anchor, target));
    }

    /// Drop every selected index, leaving the empty selection.
    /// Clearing an already-empty set is a no-op.
    pub fn clear(&mut self) {
        self.indices.clear();
    }

    /// Number of selected indices.
    pub fn len(&self) -> usize {
        self.indices.len()
    }

    /// Whether no clip is selected.
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// Whether `index` is currently selected.
    pub fn contains(&self, index: usize) -> bool {
        self.indices.contains(&index)
    }

    /// The selected indices as a vec, ascending. A `BTreeSet`
    /// already iterates in sorted order; this collects that order
    /// for callers (painting, multi-clip edits) that want an
    /// owned slice-ordered list.
    pub fn selected_sorted(&self) -> Vec<usize> {
        self.indices.iter().copied().collect()
    }

    /// Prune every index `>= len` (e.g. the clips slice shrank
    /// under the selection) and return how many indices were
    /// removed. Indices `< len` are kept verbatim, so
    /// `retain_within(clips.len())` after a tail deletion leaves
    /// the surviving prefix selected, `retain_within(0)` clears
    /// the set, and a second call with the same `len` removes
    /// `0`. Does not renumber: callers whose edits shift slice
    /// indices in the middle must rebuild/remap the set
    /// themselves (see the struct-level follow-up).
    pub fn retain_within(&mut self, len: usize) -> usize {
        let before = self.indices.len();
        self.indices.retain(|&index| index < len);
        before - self.indices.len()
    }
}

/// Clear the whole clip selection (T2077): empties
/// [`TimelineState::selection_set`] via [`SelectionSet::clear`]
/// and sets the primary [`TimelineState::selected`] to `None`.
/// This is the clearing counterpart of the T2047 selection
/// helpers ([`TimelineState::select_clip_only`],
/// [`TimelineState::toggle_clip_selection`],
/// [`TimelineState::extend_selection_to`]): when those helpers
/// mediate, the documented invariant is that `selected` is
/// `Some(i)` only when `i` is in the set, and `None` exactly
/// when the set is empty (see the `selection_set` field docs).
/// Clearing both fields restores that invariant trivially —
/// empty set / `None` primary — from any prior state, including
/// one drifted by direct assignment to the pub fields, and
/// clearing an already-empty selection is a no-op. Only the two
/// selection fields are touched; e.g. the playhead, tool and
/// linked-selection flag are unchanged.
pub fn clear_clip_selection(state: &mut TimelineState) {
    state.selection_set.clear();
    state.selected = None;
}

/// Whether the clip selection is a multi-selection (T2077):
/// [`TimelineState::selection_set`] holds more than one index
/// (`len() > 1`). Counts only the set itself — a singleton set
/// (even with a linked group derived from it) and an empty set
/// are not multi-selections, and the primary
/// [`TimelineState::selected`] is not consulted, so a drifted
/// state with a `Some` primary but an empty set reads as `false`
/// and one with two set members but no primary reads as `true`.
pub fn has_multi_selection(state: &TimelineState) -> bool {
    state.selection_set.len() > 1
}

/// Primary/anchor selection index (T2119): the primary
/// [`TimelineState::selected`] `Option<usize>`, returned
/// verbatim. This remains the primary/anchor selection: the
/// widget's drags, trims, delete/duplicate/split keys, context
/// menu and [`TimelineOutcome::selected`] reporting all act on
/// and mirror this single index, exactly as before T2047 (see
/// the `selected` field docs and the range/multi-select bullet
/// in the module docs), and it is the anchor from which
/// [`TimelineState::extend_selection_to`] extends (or `target`
/// itself when nothing is selected; chained extends re-anchor
/// at the previous target because the primary moves there).
/// [`TimelineState::selection_set`] is not consulted, so a
/// drifted state reports whatever the pub `selected` field was
/// assigned directly (`Some(..)` with an empty set, or `None`
/// with a populated set).
pub fn selection_anchor(state: &TimelineState) -> Option<usize> {
    state.selected
}

/// Single-selection index (T2119): the primary
/// [`TimelineState::selected`] when the clip selection is a
/// single selection, `None` otherwise. Delegates the
/// multi-selection decision to [`has_multi_selection`] (T2077):
/// `selected.filter(|_| !has_multi_selection(state))`. When the
/// T2047 helpers mediate, the documented invariant (see the
/// `selection_set` field docs: `selected` is `Some(i)` only
/// when `i` is in the set, and `None` exactly when the set is
/// empty) makes this `Some(i)` exactly for a singleton set
/// (`selection_set.len() == 1`, with `i` its sole member), and
/// `None` for an empty or multi-selection. The returned index
/// is the primary, not a set member derived independently: in
/// a drifted state the set-vs-primary rules above apply
/// literally — a multi-selection reads `None` even with a
/// `Some` primary, `Some` primary with an empty (non-multi)
/// set is kept, and a singleton set with no primary reads
/// `None`.
pub fn single_selection(state: &TimelineState) -> Option<usize> {
    state.selected.filter(|_| !has_multi_selection(state))
}

// ---------------------------------------------------------------------------
// Advanced edit ops: roll / slide / slip (pure helpers, unit-tested below)
// ---------------------------------------------------------------------------

/// Adjacency tolerance (seconds) for the roll/slide neighbour lookup:
/// a neighbour counts as touching when its touching edge is within this
/// distance of the subject clip's edge. Matches the web core's
/// `ADJACENT = 1e-4` in `packages/core/src/editing/timeline-trim-tools.ts`
/// (and `trim-monitor.ts`).
const ADJACENT_EDIT_TOLERANCE_SEC: f32 = 1e-4;

/// Index of the nearest preceding clip on the same track as
/// `clips[clip_index]` (the largest same-track end at or before the
/// subject's start), if any. Mirrors
/// [`previous_same_track_end_sec`], but returns the index so callers can
/// mutate the neighbour; ties keep the first clip in slice order.
fn previous_same_track_clip_index(clips: &[TimelineClip], clip_index: usize) -> Option<usize> {
    let target = clips.get(clip_index)?;
    let start_sec = sanitize_non_negative(target.start_sec);
    let mut best: Option<(usize, f32)> = None;
    for (index, clip) in clips.iter().enumerate() {
        if index == clip_index || clip.track != target.track {
            continue;
        }
        let end_sec = sanitize_non_negative(clip.end_sec());
        if end_sec <= start_sec && best.is_none_or(|(_, current)| end_sec > current) {
            best = Some((index, end_sec));
        }
    }
    best.map(|(index, _)| index)
}

/// Index of the nearest following clip on the same track as
/// `clips[clip_index]` (the smallest same-track start at or after the
/// subject's end), if any. Mirrors [`next_same_track_start_sec`], but
/// returns the index so callers can mutate the neighbour; ties keep the
/// first clip in slice order.
fn next_same_track_clip_index(clips: &[TimelineClip], clip_index: usize) -> Option<usize> {
    let target = clips.get(clip_index)?;
    let end_sec = sanitize_non_negative(target.end_sec());
    let mut best: Option<(usize, f32)> = None;
    for (index, clip) in clips.iter().enumerate() {
        if index == clip_index || clip.track != target.track {
            continue;
        }
        let start_sec = sanitize_non_negative(clip.start_sec);
        if start_sec >= end_sec && best.is_none_or(|(_, current)| start_sec < current) {
            best = Some((index, start_sec));
        }
    }
    best.map(|(index, _)| index)
}

/// Roll the shared edge between `clips[left_index]` and the next clip on
/// the same track by `delta_sec` (positive moves the cut later in time):
/// the left clip's duration grows by the applied delta and the right
/// clip's start moves by it while its duration shrinks, so the right
/// clip's end (and everything after it) stays put. Returns the applied
/// delta after clamping, or `None` when there is no such edit — `left_index`
/// out of range, no following same-track clip, or the following clip's
/// start is not within `ADJACENT_EDIT_TOLERANCE_SEC` of the left clip's
/// end (a gap or overlap there is no shared edge to roll). A non-finite
/// `delta_sec` on a valid pair applies `0.0` and changes nothing.
///
/// The applied delta is clamped so neither clip shrinks below its trim
/// floor (`trim_min_duration_sec`: [`MIN_CLIP_DURATION_SEC`], or the
/// clip's own duration when already shorter, matching the web core's
/// one-frame/`min(frame, duration)` floor). Lengths are sanitized on
/// read, peaks/labels/colours are untouched, and slice order does not
/// matter (the right clip is found temporally, not by index).
///
/// Versus the web tools (`prepareTrimToolEdit` in
/// `packages/core/src/editing/timeline-trim-tools.ts`, dispatched by
/// `prepareTimelineToolEdit` in `timeline-tool-edit.ts`): the web roll
/// is addressed by either side of the cut (`edge: "right"` on the left
/// clip or `edge: "left"` on the right clip) and throws when the cut has
/// no adjacent neighbour, where this helper is indexed by the left clip
/// only (the web `edge: "right"` case) and returns `None` instead. The
/// web planner additionally frame-snaps the delta
/// (`round(delta / frame) * frame`, frame = 1/fps) and clamps it by
/// both clips' source handles (source limit/trim floor, divided by the
/// playback rate, reversed- and generated-aware); a [`TimelineClip`]
/// has no fps, speed, source in/out or media, so this helper applies the
/// delta as-is in timeline seconds and clamps only by duration. Linked
/// clips, captions, transitions and sync-locked tracks, which the web
/// planner moves atomically, are likewise the caller's concern here.
pub fn roll_edit(
    clips: &mut [TimelineClip],
    left_index: usize,
    delta_sec: f32,
) -> Option<f32> {
    let right_index = next_same_track_clip_index(clips, left_index)?;
    let (left_duration_sec, left_min_sec, left_end_sec) = {
        let left = &clips[left_index];
        (
            sanitize_non_negative(left.duration_sec),
            trim_min_duration_sec(left),
            sanitize_non_negative(left.end_sec()),
        )
    };
    let (right_start_sec, right_duration_sec, right_min_sec) = {
        let right = &clips[right_index];
        (
            sanitize_non_negative(right.start_sec),
            sanitize_non_negative(right.duration_sec),
            trim_min_duration_sec(right),
        )
    };
    if (right_start_sec - left_end_sec).abs() > ADJACENT_EDIT_TOLERANCE_SEC {
        return None;
    }
    if !delta_sec.is_finite() {
        return Some(0.0);
    }
    // +delta lengthens the left clip, -delta lengthens the right one;
    // each side's floor bounds the delta in that direction (>= 0 slack).
    let applied = delta_sec.clamp(
        -(left_duration_sec - left_min_sec),
        right_duration_sec - right_min_sec,
    );
    clips[left_index].duration_sec = left_duration_sec + applied;
    clips[right_index].start_sec = right_start_sec + applied;
    clips[right_index].duration_sec = right_duration_sec - applied;
    Some(applied)
}

/// Slide `clips[clip_index]` by `delta_sec` (positive moves it later),
/// keeping its duration and resizing both neighbours to fill: the
/// previous same-track clip grows/shrinks at its right edge, the
/// following one at its left edge, so the three clips stay contiguous
/// and the outer ends (previous start, following end) do not move.
/// Returns the applied delta after clamping, or `None` when slide is
/// not available — `clip_index` out of range, or no preceding/following
/// same-track clip touching the subject within
/// `ADJACENT_EDIT_TOLERANCE_SEC`. A non-finite `delta_sec` with both
/// neighbours present applies `0.0` and changes nothing.
///
/// The applied delta is clamped so neither neighbour shrinks below its
/// trim floor (`trim_min_duration_sec`); the slid clip's own duration
/// never changes, so it imposes no clamp. Other clips, tracks, labels,
/// colours and peaks are untouched, and slice order does not matter
/// (neighbours are found temporally, not by index).
///
/// Versus the web tools (`prepareTrimToolEdit` in
/// `packages/core/src/editing/timeline-trim-tools.ts`): the geometry is
/// the same (primary start += delta, previous right edge += delta,
/// following left edge += delta, primary source window unchanged), and
/// the web planner likewise requires an adjacent clip on *both* sides
/// — but it throws, where this helper returns `None`. The web planner
/// also frame-snaps the delta and clamps it by the neighbours' source
/// handles (rate/reversed/generated-aware); a [`TimelineClip`] carries
/// none of that (no fps, speed, source in/out or media), so this helper
/// applies the delta as-is in timeline seconds and clamps only by the
/// neighbours' durations. Linked clips, captions, transitions and
/// sync-locked tracks are the caller's concern here, as for
/// [`roll_edit`].
pub fn slide_clip(
    clips: &mut [TimelineClip],
    clip_index: usize,
    delta_sec: f32,
) -> Option<f32> {
    let previous_index = previous_same_track_clip_index(clips, clip_index)?;
    let next_index = next_same_track_clip_index(clips, clip_index)?;
    let (clip_start_sec, clip_end_sec) = {
        let clip = &clips[clip_index];
        (
            sanitize_non_negative(clip.start_sec),
            sanitize_non_negative(clip.end_sec()),
        )
    };
    let (previous_duration_sec, previous_min_sec, previous_end_sec) = {
        let previous = &clips[previous_index];
        (
            sanitize_non_negative(previous.duration_sec),
            trim_min_duration_sec(previous),
            sanitize_non_negative(previous.end_sec()),
        )
    };
    let (next_start_sec, next_duration_sec, next_min_sec) = {
        let next = &clips[next_index];
        (
            sanitize_non_negative(next.start_sec),
            sanitize_non_negative(next.duration_sec),
            trim_min_duration_sec(next),
        )
    };
    if (clip_start_sec - previous_end_sec).abs() > ADJACENT_EDIT_TOLERANCE_SEC
        || (next_start_sec - clip_end_sec).abs() > ADJACENT_EDIT_TOLERANCE_SEC
    {
        return None;
    }
    if !delta_sec.is_finite() {
        return Some(0.0);
    }
    // +delta lengthens the previous clip, -delta lengthens the next one.
    let applied = delta_sec.clamp(
        -(previous_duration_sec - previous_min_sec),
        next_duration_sec - next_min_sec,
    );
    clips[previous_index].duration_sec = previous_duration_sec + applied;
    clips[clip_index].start_sec = clip_start_sec + applied;
    clips[next_index].start_sec = next_start_sec + applied;
    clips[next_index].duration_sec = next_duration_sec - applied;
    Some(applied)
}

/// The result of a slip: how far the clip's source window has moved
/// from its base in/out points, in seconds (positive slips the window
/// later in the source). This is a return value only — a
/// [`TimelineClip`] has no source in/out points and no offset field, so
/// nothing here moves a clip on the timeline or mutates one; the caller
/// stores the offset and applies it to the project clip's source bounds
/// (e.g. `inPoint + offset`, `outPoint + offset`) at its own boundary.
///
/// [`SlipState::new`] sanitizes: a non-finite offset becomes `0.0`;
/// negative offsets are kept (slipping earlier than the base window).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SlipState {
    /// Source-window shift relative to the clip's base in/out points,
    /// in seconds.
    pub offset_sec: f32,
}

impl SlipState {
    pub fn new(offset_sec: f32) -> Self {
        Self {
            offset_sec: if offset_sec.is_finite() {
                offset_sec
            } else {
                0.0
            },
        }
    }

    /// Finite offset for math (a struct-literal `NaN`/`inf` reads as 0).
    fn finite_offset_sec(&self) -> f32 {
        if self.offset_sec.is_finite() {
            self.offset_sec
        } else {
            0.0
        }
    }

    /// Source in-point after slipping a clip whose base in-point is
    /// `base_in_sec`: `base + offset`. The base is sanitized like
    /// elsewhere (`>= 0`); the result is *not* clamped — staying inside
    /// the source is the headroom contract of [`slip_clip`], so a
    /// negative result signals an inconsistent base/headroom pair.
    pub fn source_in_sec(&self, base_in_sec: f32) -> f32 {
        sanitize_non_negative(base_in_sec) + self.finite_offset_sec()
    }

    /// Source out-point after slipping (see [`Self::source_in_sec`]).
    pub fn source_out_sec(&self, base_out_sec: f32) -> f32 {
        sanitize_non_negative(base_out_sec) + self.finite_offset_sec()
    }
}

/// One slip headroom for [`slip_clip`]: `+inf` stays unbounded, finite
/// values clamp at `>= 0`, negative/non-finite values are `0.0` (no
/// room to slip that way).
fn sanitize_slip_headroom_sec(value: f32) -> f32 {
    if value.is_infinite() && value > 0.0 {
        value
    } else {
        sanitize_non_negative(value)
    }
}

/// Slip by `delta_sec`: return the new [`SlipState`] with the offset
/// moved by `delta_sec` (positive slips the source window later),
/// clamped to `[-headroom_before_sec, headroom_after_sec]`. The clip's
/// timeline position and duration are untouched by construction — this
/// helper is a pure offset computation and mutates nothing. A
/// non-finite `delta_sec` returns the (sanitized) current offset
/// unchanged, unclamped; with a finite delta the result is always
/// clamped into the headroom range, even if `current` lay outside it.
///
/// The headrooms are the room the *base* source window has to move:
/// `headroom_before_sec` is how far its in-point may decrease and
/// `headroom_after_sec` how far its out-point may increase, in timeline
/// seconds. Pass `f32::INFINITY` for a side with no known bound.
///
/// Versus the web tools (the slip branch of `prepareBaseToolEdit` in
/// `packages/core/src/editing/timeline-tool-edit.ts`, also reached via
/// `timeline-tool-nudge.ts`): the web slip shifts `inPoint`/`outPoint`
/// by `delta * speed`, bounds the delta by
/// `[-(inPoint - trimFloor) / speed, (sourceLimit - outPoint) / speed]`,
/// frame-snaps it, and rejects image/motion clips. This model assumes
/// speed 1 (a [`TimelineClip`] has no speed, source bounds or media
/// kind): the caller passes the already rate-divided headrooms above,
/// no frame snapping is applied, and there is no clip to reject — the
/// returned offset is meant to be added to both base source points
/// (see [`SlipState::source_in_sec`]) by whoever owns them.
pub fn slip_clip(
    current: SlipState,
    delta_sec: f32,
    headroom_before_sec: f32,
    headroom_after_sec: f32,
) -> SlipState {
    let current_offset_sec = current.finite_offset_sec();
    if !delta_sec.is_finite() {
        return SlipState::new(current_offset_sec);
    }
    let before = sanitize_slip_headroom_sec(headroom_before_sec);
    let after = sanitize_slip_headroom_sec(headroom_after_sec);
    SlipState::new((current_offset_sec + delta_sec).clamp(-before, after))
}

// ---------------------------------------------------------------------------
// Find (panel-less search + next/prev cycling, pure state)
// ---------------------------------------------------------------------------

/// Indices (in slice order) of clips whose `label` contains `query` as a
/// case-insensitive substring. The query is trimmed and lower-cased
/// (Unicode-aware, as in `crate::transcript`) and each label is
/// lower-cased before comparing, so `"INTRO"`, `"intro"` and
/// `"  Intro "` all match a clip labelled `"Intro cut"`. Pure: the
/// clips are only read, never mutated, reordered or sorted by
/// time/track — slice order is the order returned (and the order
/// [`FindState`] cycling walks).
///
/// An empty or whitespace-only query matches nothing (an empty needle
/// would otherwise trivially match every label, including empty ones),
/// as does a query no label contains; an empty clip slice yields an
/// empty vec. This is the panel-less search core: there is no text
/// field, button or keyboard shortcut here — the caller owns any find
/// UI and drives [`FindState`] to cycle through the indices returned.
pub fn find_clips(clips: &[TimelineClip], query: &str) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    clips
        .iter()
        .enumerate()
        .filter(|(_, clip)| clip.label.to_lowercase().contains(&needle))
        .map(|(index, _)| index)
        .collect()
}

/// Pure find/cycle state for [`find_clips`]: the current query plus
/// which match is current. Panel-less by design — no widget, focus or
/// keyboard handling lives here; the caller owns the find UI (text
/// field, next/prev buttons or shortcuts) and applies the clip index
/// returned by [`Self::next_match`]/[`Self::prev_match`] (e.g. as the
/// timeline selection, or a seek to that clip's `start_sec`) itself.
/// Nothing here mutates the clips, the selection or the playhead.
///
/// `current_match` is the ordinal position of the current match within
/// [`find_clips`] (slice order), *not* a clip index — resolve it with
/// [`Self::current_clip_index`]. `None` means no match has been
/// selected yet (the state after [`Self::new`]/[`Self::set_query`], or
/// after a cycle call found no matches); the next
/// [`Self::next_match`] then selects the first match and
/// [`Self::prev_match`] the last. A stale ordinal (set by hand, or left
/// over after the clips/query changed) is treated like `None` by the
/// cycling methods and resolves to `None` in
/// [`Self::current_clip_index`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FindState {
    /// Search text, stored verbatim; trimming/case-folding happens at
    /// match time in [`find_clips`].
    pub query: String,
    /// Ordinal position of the current match within
    /// `find_clips(clips, &query)` (see the type docs), if any.
    pub current_match: Option<usize>,
}

impl FindState {
    /// New state for `query` with no match selected yet.
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            current_match: None,
        }
    }

    /// Replace the query and clear the current match: a new search
    /// starts unpositioned, so the next [`Self::next_match`] selects
    /// the first match of the new query.
    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
        self.current_match = None;
    }

    /// All matches for the current query: [`find_clips`] over `clips`.
    pub fn matches(&self, clips: &[TimelineClip]) -> Vec<usize> {
        find_clips(clips, &self.query)
    }

    /// Clip index of the current match: resolves [`Self::current_match`]
    /// against [`Self::matches`]. Pure (never mutates): `None` when no
    /// match is selected or the stored ordinal is stale/out of range.
    pub fn current_clip_index(&self, clips: &[TimelineClip]) -> Option<usize> {
        let matches = self.matches(clips);
        self.current_match
            .and_then(|index| matches.get(index).copied())
    }

    /// Advance to the next match (wrapping from the last back to the
    /// first) and return its clip index. From no/stale current match
    /// this selects the first match. With no matches, clears
    /// `current_match` and returns `None`. Mutates only this state —
    /// `clips` is read-only and no selection/playhead is touched.
    pub fn next_match(&mut self, clips: &[TimelineClip]) -> Option<usize> {
        let matches = self.matches(clips);
        if matches.is_empty() {
            self.current_match = None;
            return None;
        }
        let next = match self.current_match {
            Some(index) if index < matches.len() => (index + 1) % matches.len(),
            _ => 0,
        };
        self.current_match = Some(next);
        Some(matches[next])
    }

    /// Step to the previous match (wrapping from the first back to the
    /// last) and return its clip index. From no/stale current match
    /// this selects the last match. With no matches, clears
    /// `current_match` and returns `None`. Mutates only this state
    /// (see [`Self::next_match`]).
    pub fn prev_match(&mut self, clips: &[TimelineClip]) -> Option<usize> {
        let matches = self.matches(clips);
        if matches.is_empty() {
            self.current_match = None;
            return None;
        }
        let previous = match self.current_match {
            Some(index) if index < matches.len() => {
                (index + matches.len() - 1) % matches.len()
            }
            _ => matches.len() - 1,
        };
        self.current_match = Some(previous);
        Some(matches[previous])
    }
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

/// Major ruler-*label* step in seconds for a zoom (T2395): the
/// smallest step from \[1, 2, 5, 10, 15, 30, 60, 120, 300, 600\]
/// whose on-screen spacing `step * px_per_sec` is at least 48px
/// (`MIN_LABEL_SPACING_PX`), so labels never crowd into mush when
/// zoomed far out (e.g. at `1px/s` the step is `60s`, not every
/// second; at the `80px/s` default it stays `1s`). When no step
/// reaches 48px the largest step (`600.0`) is returned. An invalid
/// zoom (non-finite or `<= 0.0`) yields `1.0` — the historical
/// default step pinned by [`choose_tick_step_sec`] before T2395.
/// Pure; this `f64` form is canonical — the major-tick paint loop
/// in `timeline_ui_readonly` casts through it, while the minor
/// ticks there keep their independent subdivision logic.
pub fn ruler_label_step_sec(px_per_sec: f64) -> f64 {
    if !px_per_sec.is_finite() || px_per_sec <= 0.0 {
        return 1.0;
    }
    const STEPS: [f64; 10] = [
        1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0,
    ];
    for step in STEPS {
        if step * px_per_sec >= MIN_LABEL_SPACING_PX as f64 {
            return step;
        }
    }
    STEPS[STEPS.len() - 1]
}

/// Labelled-tick step in seconds for a zoom: the `f32` wrapper over
/// [`ruler_label_step_sec`] (T2395), kept for existing callers. The
/// smallest step from \[1, 2, 5, 10, 15, 30, 60, 120, 300, 600\]
/// whose on-screen spacing is at least 48px, so labels never crowd.
/// Invalid zoom yields `1.0`.
pub fn choose_tick_step_sec(px_per_sec: f32) -> f32 {
    ruler_label_step_sec(f64::from(px_per_sec)) as f32
}

/// Half-width of the playhead triangle handle painted on the ruler,
/// in points (its apex sits on the playhead x; see the paint pass in
/// `timeline_ui_readonly`).
pub const PLAYHEAD_TRIANGLE_HALF_WIDTH_PX: f32 = 5.0;
/// Height of the playhead triangle handle on the ruler, in points.
pub const PLAYHEAD_TRIANGLE_HEIGHT_PX: f32 = 9.0;
/// Clearance left between the playhead triangle's edge and a shifted
/// ruler label, in points (see [`ruler_tick_label_x`]).
pub const PLAYHEAD_LABEL_CLEARANCE_PX: f32 = 2.0;

/// X at which a ruler tick's timecode label paints (T2246,
/// ui-audit-timeline #8): normally `tick_x + 3.0` (just right of the
/// tick), but when the tick lies within the playhead triangle's
/// half-width of the playhead x, the label shifts right so its first
/// glyph clears the triangle (triangle edge plus
/// [`PLAYHEAD_LABEL_CLEARANCE_PX`]) instead of being struck through
/// by it — the `00:00` label at `t = 0` in the audit screenshot.
/// Non-finite inputs fall back to `tick_x + 3.0` verbatim (painting
/// clips it away). Pure.
pub fn ruler_tick_label_x(tick_x: f32, playhead_x: f32) -> f32 {
    let base_x = tick_x + 3.0;
    if tick_x.is_finite()
        && playhead_x.is_finite()
        && (tick_x - playhead_x).abs() <= PLAYHEAD_TRIANGLE_HALF_WIDTH_PX
    {
        base_x.max(playhead_x + PLAYHEAD_TRIANGLE_HALF_WIDTH_PX + PLAYHEAD_LABEL_CLEARANCE_PX)
    } else {
        base_x
    }
}

// ---------------------------------------------------------------------------
// Viewport culling for ruler/clip/marker painting (PERF-AUDIT-T742 §1;
// pure helpers, unit-tested below)
// ---------------------------------------------------------------------------

/// Time for one viewport x edge inside [`visible_time_range`]: edges
/// left of the origin (and any negative result) clamp to `0.0`, like
/// [`sec_at_x`]; `+INFINITY` (including overflow) is kept unbounded
/// so the far edge never culls. A `NaN` left edge reads as the
/// timeline start (`0.0`) and a `NaN` right edge as unbounded;
/// `-INFINITY` reads as `0.0`. Pure.
fn view_edge_time_sec(edge_x: f32, origin_x: f32, px_per_sec: f32, right_edge: bool) -> f32 {
    if edge_x.is_nan() {
        return if right_edge {
            f32::INFINITY
        } else {
            0.0
        };
    }
    if edge_x == f32::INFINITY {
        return f32::INFINITY;
    }
    if edge_x == f32::NEG_INFINITY {
        return 0.0;
    }
    let raw_sec = (edge_x - origin_x) / px_per_sec;
    if raw_sec.is_nan() || raw_sec <= 0.0 {
        0.0
    } else {
        // Finite positive, or +INFINITY on overflow: kept unbounded.
        raw_sec
    }
}

/// Visible timeline time range `(start_sec, end_sec)` for the screen
/// x span `[view_left_x, view_right_x]` at `origin_x`/`px_per_sec`
/// (the same inputs [`x_at_sec`]/[`sec_at_x`] use), for culling
/// ruler tick, marker and clip *painting* to the viewport instead of
/// the full scroll content.
///
/// Sanitized semantics: finite edges convert exactly like
/// [`sec_at_x`] (edges left of the origin clamp to `0.0`); a finite
/// span passed right-to-left is ordered (swapped); a `NaN` left edge
/// reads as `0.0` and a `NaN` right edge as unbounded. An invalid
/// zoom (non-finite or `<= 0.0`) or a non-finite `origin_x` cannot be
/// converted and yields the *full* range `(0.0, f32::INFINITY)` --
/// i.e. no culling on either side; callers still bound painting by
/// the content duration and their own hard caps. The returned bounds
/// are inclusive: an item exactly at `start_sec` or `end_sec` is
/// visible (see [`intersects_viewport`] and
/// [`first_tick_at_or_after`]). Pure.
pub fn visible_time_range(
    origin_x: f32,
    px_per_sec: f32,
    view_left_x: f32,
    view_right_x: f32,
) -> (f32, f32) {
    if !px_per_sec_is_valid(px_per_sec) || !origin_x.is_finite() {
        return (0.0, f32::INFINITY);
    }
    let left = view_edge_time_sec(view_left_x, origin_x, px_per_sec, false);
    let right = view_edge_time_sec(view_right_x, origin_x, px_per_sec, true);
    if right < left {
        (right, left)
    } else {
        (left, right)
    }
}

/// Whether the time interval `[start_sec, end_sec]` intersects the
/// visible `view` range (as returned by [`visible_time_range`]) --
/// the clip-painting cull test. Bounds are *inclusive on both
/// sides*: an interval ending exactly at the view start, or starting
/// exactly at the view end, still intersects (touching edges paint),
/// as does a zero-duration point on either edge.
///
/// Sanitized like the rest of this module: negative/`NaN` times read
/// as `0.0` (`+INFINITY` is kept, so the full-range view
/// `(0.0, f32::INFINITY)` returned for an invalid zoom intersects
/// every sane interval), an inverted interval collapses to its start
/// point, a reversed `view` is ordered, and a `NaN` view end reads
/// as unbounded. Pure.
pub fn intersects_viewport(start_sec: f32, end_sec: f32, view: (f32, f32)) -> bool {
    let clamp_time = |sec: f32| {
        if sec.is_nan() || sec <= 0.0 {
            0.0
        } else {
            sec
        }
    };
    let start = clamp_time(start_sec);
    let end = clamp_time(end_sec).max(start);
    let view_start = clamp_time(view.0);
    let view_end = if view.1.is_nan() {
        f32::INFINITY
    } else {
        clamp_time(view.1)
    };
    let (view_start, view_end) = if view_end < view_start {
        (view_end, view_start)
    } else {
        (view_start, view_end)
    };
    start <= view_end && end >= view_start
}

/// Whether a clip must be given an interaction widget
/// (`ui.interact` + `Response::context_menu`) this frame: T1210,
/// INTERACTION-CULL-DESIGN Option A (§4) — the interaction
/// counterpart of the painting cull ([`intersects_viewport`]).
/// `start_sec..end_sec` is the clip interval *as it would be
/// interacted this frame* (the drag/trim preview when dragging
/// this clip, else the clip's own range; the caller passes the
/// preview-aware pair) and `view` is the hoisted
/// [`visible_time_range`] shared with painting, so bounds stay
/// inclusive on both sides exactly as for paint.
///
/// Fully-offscreen clips need no widget: egui clips their hit rect
/// to the viewport, so they could never be hovered/clicked/dragged
/// anyway. Three exemptions still create the widget offscreen:
///
/// - *Dragged* (`is_dragged`, mandatory): `dragged()`/
///   `drag_stopped()` are read off the `Response`, so skipping the
///   dragged clip would stick the drag forever. Exempt by identity
///   (callers test `index == drag.clip_index`, freshly each
///   iteration), never by geometry.
/// - *Selected with its context menu open* (`is_selected &&
///   has_open_context_menu`): `Response::context_menu` must be
///   called every frame to keep an open menu painted/alive, and
///   the menu owner is the selected clip in the common path (the
///   secondary click selects before opening). The caller resolves
///   `has_open_context_menu` by owner id, without creating the
///   widget; a menu whose owner is no longer selected (selection
///   cycled away while it was open) is not exempted and vanishes
///   until scroll-back — its root persists in egui memory.
/// - *Focused* (`is_focused`): design decision D1, left open by
///   INTERACTION-CULL-DESIGN §3A (accept focus loss vs exempt);
///   T1210 chooses exemption (ii), detected by the caller via
///   `ctx.memory(|m| m.focused())` against the clip widget id.
///   Without it egui's end-of-pass dead-man's switch clears focus
///   on the first pass a focused clip is not created, cascading
///   into the T1039 editing-key gate (`any_timeline_widget_focused`
///   loses its source while the pointer is off-canvas), Space/
///   Enter activation and Tab/AccessKit focus identity (selection
///   itself is app state and would survive). With it those keep
///   working for an offscreen focused clip, at the price of one
///   invisible interact/AccessKit node and an invisible Tab stop
///   retained — but a culled clip still cannot *gain* focus while
///   offscreen. Transferring focus to the canvas instead (D1(iii))
///   was rejected: canvas-focused changes transport's key
///   consumption (T962).
///
/// Fail-open is inherited from [`intersects_viewport`]: an invalid
/// zoom/non-finite origin makes `visible_time_range` return
/// `(0.0, +INFINITY)`, which intersects every interval, so nothing
/// is culled. Linked-group members are not exempted — focus and
/// context menus only ever attach to the primary clip. Pure.
pub(crate) fn clip_interaction_needed(
    start_sec: f32,
    end_sec: f32,
    view: (f32, f32),
    is_dragged: bool,
    is_selected: bool,
    has_open_context_menu: bool,
    is_focused: bool,
) -> bool {
    is_dragged
        || is_focused
        || (is_selected && has_open_context_menu)
        || intersects_viewport(start_sec, end_sec, view)
}

/// First ruler tick at or after `view_start_sec` on a `step_sec`
/// grid anchored at time zero: `ceil(view_start_sec / step_sec) *
/// step_sec`, so the tick loops in [`timeline_ui_readonly`] can
/// start at the first visible tick instead of accumulating from
/// `0.0` over the whole content. An exactly-aligned view start
/// returns itself (the boundary tick paints; bounds are inclusive).
///
/// A negative/`NaN` view start clamps to `0.0` (first tick `0.0`);
/// `+INFINITY` stays `+INFINITY`, which no finite content bound
/// admits. A non-positive/non-finite step cannot define a grid and
/// yields the sanitized view start itself -- callers pass the steps
/// from [`choose_tick_step_sec`]/[`ruler_label_step_sec`] (always
/// finite and `>= 1.0`) or `1.0`, so this is only a defensive
/// fallback. Pure.
pub fn first_tick_at_or_after(view_start_sec: f32, step_sec: f32) -> f32 {
    let start = if view_start_sec.is_nan() || view_start_sec <= 0.0 {
        0.0
    } else {
        view_start_sec
    };
    if !step_sec.is_finite() || step_sec <= 0.0 {
        return start;
    }
    (start / step_sec).ceil() * step_sec
}

// ---------------------------------------------------------------------------
// Timeline markers on the ruler (T601; pure helpers, unit-tested below)
// ---------------------------------------------------------------------------

/// Half-width/height of the diamond painted for a marker on the ruler,
/// in points.
pub const MARKER_DIAMOND_HALF_SIZE_PX: f32 = 5.0;
/// Half-width of a marker's hover hit rect on the ruler, in points
/// (slightly wider than the painted diamond so the label tooltip is
/// easy to trigger; see [`marker_hit_rect`]).
pub const MARKER_HIT_HALF_WIDTH_PX: f32 = 6.0;
/// Fill used for a marker whose `color` string is not a `#rrggbb`
/// hex value: the web/markers-panel default marker colour
/// (`#3b82f6`, `crate::markers::DEFAULT_MARKER_COLOR`).
pub const DEFAULT_MARKER_PAINT_COLOR: Color32 = Color32::from_rgb(0x3b, 0x82, 0xf6);

/// A marker's time in seconds for timeline math: its
/// [`crate::markers::MarkerView::time_sec`] (`f64`, the model/panel
/// convention) sanitized to `f32` — non-finite or negative times
/// read as `0.0`, huge finite times saturate at `f32::MAX` (painting
/// skips markers past the painted timeline end, so the saturated
/// value never reaches the painter). Pure.
pub fn marker_time_sec(marker: &crate::markers::MarkerView) -> f32 {
    let time_sec = marker.time_sec;
    if !time_sec.is_finite() || time_sec <= 0.0 {
        0.0
    } else if time_sec >= f32::MAX as f64 {
        f32::MAX
    } else {
        time_sec as f32
    }
}

/// Screen x of a marker's diamond centre on the ruler:
/// `origin_x + marker_time_sec(marker) * px_per_sec` (via
/// [`x_at_sec`], so an invalid `px_per_sec` yields `origin_x` and a
/// sanitized `0.0` time lands on the origin). Pure.
pub fn marker_x(marker: &crate::markers::MarkerView, origin_x: f32, px_per_sec: f32) -> f32 {
    x_at_sec(marker_time_sec(marker), origin_x, px_per_sec)
}

/// Screen x of every marker's diamond centre, in slice order (one
/// position per marker, unsanitized/unsorted input included — see
/// [`marker_x`]). Pure.
pub fn marker_x_positions(
    markers: &[crate::markers::MarkerView],
    origin_x: f32,
    px_per_sec: f32,
) -> Vec<f32> {
    markers
        .iter()
        .map(|marker| marker_x(marker, origin_x, px_per_sec))
        .collect()
}

/// Diamond corners (top, right, bottom, left) for a marker centred
/// at `(center_x, center_y)` with the given half-size (see
/// [`MARKER_DIAMOND_HALF_SIZE_PX`]), ready for
/// `Shape::convex_polygon`. Pure.
pub fn marker_diamond_points(center_x: f32, center_y: f32, half_size_px: f32) -> [Pos2; 4] {
    [
        Pos2::new(center_x, center_y - half_size_px),
        Pos2::new(center_x + half_size_px, center_y),
        Pos2::new(center_x, center_y + half_size_px),
        Pos2::new(center_x - half_size_px, center_y),
    ]
}

/// Half-width/height of the diamond painted for a clip keyframe along
/// the clip's bottom edge, in points (slightly smaller than the ruler
/// marker diamond, [`MARKER_DIAMOND_HALF_SIZE_PX`]).
pub const KEYFRAME_DIAMOND_HALF_SIZE_PX: f32 = 4.0;

/// Diamond corners (top, right, bottom, left, ready for
/// `Shape::convex_polygon`) for every keyframe in `keyframe_secs`
/// painted along the bottom edge of `clip_rect` (T602): one diamond
/// per time, centred at `clip_rect.max.y - half_size_px` (inside the
/// rect, hugging its bottom edge) with x scaled across the rect width
/// by `time / duration_sec`. `keyframe_secs` are clip-local seconds
/// (`0.0` = clip start, `duration_sec` = clip end, inclusive on both
/// ends). Pure.
///
/// Non-finite times and times outside `0.0..=duration_sec` are
/// skipped. A non-positive/non-finite `duration_sec`, a non-positive
/// or non-finite `half_size_px`, or a degenerate/non-finite
/// `clip_rect` (zero/negative width or height, inverted, or any
/// non-finite coordinate) invokes `paint_diamond` zero times. Input
/// order is preserved (times are stored unsorted, duplicates kept).
/// Zero-allocation core of [`keyframe_diamond_points`]; paint calls
/// this directly instead of materialising the whole vec per frame.
pub fn for_each_keyframe_diamond(
    clip_rect: Rect,
    duration_sec: f32,
    keyframe_secs: &[f32],
    half_size_px: f32,
    mut paint_diamond: impl FnMut([Pos2; 4]),
) {
    if !duration_sec.is_finite()
        || duration_sec <= 0.0
        || !half_size_px.is_finite()
        || half_size_px <= 0.0
        || !clip_rect.min.x.is_finite()
        || !clip_rect.min.y.is_finite()
        || !clip_rect.max.x.is_finite()
        || !clip_rect.max.y.is_finite()
        || clip_rect.width() <= 0.0
        || clip_rect.height() <= 0.0
    {
        return;
    }
    let center_y = clip_rect.max.y - half_size_px;
    for sec in keyframe_secs
        .iter()
        .copied()
        .filter(|sec| sec.is_finite() && *sec >= 0.0 && *sec <= duration_sec)
    {
        let center_x = clip_rect.min.x + (sec / duration_sec) * clip_rect.width();
        paint_diamond(marker_diamond_points(center_x, center_y, half_size_px));
    }
}

/// Vec-collecting wrapper over [`for_each_keyframe_diamond`] (same
/// inputs, guards and ordering; bad inputs yield an empty vec).
pub fn keyframe_diamond_points(
    clip_rect: Rect,
    duration_sec: f32,
    keyframe_secs: &[f32],
    half_size_px: f32,
) -> Vec<[Pos2; 4]> {
    let mut diamonds = Vec::new();
    for_each_keyframe_diamond(
        clip_rect,
        duration_sec,
        keyframe_secs,
        half_size_px,
        |diamond| {
            diamonds.push(diamond);
        },
    );
    diamonds
}

/// Hover hit rect for a marker at screen `x` on the ruler: spans the
/// full ruler height and [`MARKER_HIT_HALF_WIDTH_PX`] to either side
/// of `x`, so hovering anywhere on the ruler column shows the
/// marker's label (see [`marker_hover_text`]) without giving the
/// marker a click/drag sense of its own (ruler seeking still works).
/// Pure.
pub fn marker_hit_rect(x: f32, ruler_rect: Rect) -> Rect {
    Rect::from_min_max(
        Pos2::new(x - MARKER_HIT_HALF_WIDTH_PX, ruler_rect.min.y),
        Pos2::new(x + MARKER_HIT_HALF_WIDTH_PX, ruler_rect.max.y),
    )
}

/// Paint colour for a marker: its `color` parsed as `#rrggbb` /
/// `rrggbb` hex (the web `MARKER_COLORS` format, same rule as
/// `app::parse_hex_color`), falling back to
/// [`DEFAULT_MARKER_PAINT_COLOR`] for empty/unparseable values.
/// Pure.
pub fn marker_paint_color(marker: &crate::markers::MarkerView) -> Color32 {
    parse_marker_hex_color(&marker.color).unwrap_or(DEFAULT_MARKER_PAINT_COLOR)
}

/// Parse `#rrggbb` / `rrggbb` into a [`Color32`]; `None` for any
/// other shape. Mirrors `app::parse_hex_color` (kept local so this
/// module stays standalone). Pure. As is any non-ASCII text:
/// `len()` is a byte count, so a 6-byte string like `"€€"` has no
/// char boundaries at 2/4 and the `[0..2]`-style slices below
/// would panic without the `is_ascii` guard (mirrors
/// `shapes::parse_hex_color` / `collab::color32_from_hex`).
fn parse_marker_hex_color(text: &str) -> Option<Color32> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let channel = |pair: &str| u8::from_str_radix(pair, 16).ok();
    Some(Color32::from_rgb(
        channel(&hex[0..2])?,
        channel(&hex[2..4])?,
        channel(&hex[4..6])?,
    ))
}

/// Tooltip text for hovering a marker on the ruler: its label plus
/// its (sanitized) timecode, `"Intro (01:05)"`; a blank label shows
/// just the timecode. Pure.
pub fn marker_hover_text(marker: &crate::markers::MarkerView) -> String {
    let timecode = format_timecode(marker_time_sec(marker));
    let label = marker.label.trim();
    if label.is_empty() {
        timecode
    } else {
        format!("{label} ({timecode})")
    }
}

// ---------------------------------------------------------------------------
// Beat markers on the ruler (T2626, MIGRATION 3.4.12 remainder; pure
// helpers, unit-tested below)
// ---------------------------------------------------------------------------

/// Half-width of the small triangle painted for a regular beat on
/// the ruler baseline, in points (T2626; see
/// [`beat_marker_tick_points`]). Narrower than the playhead/marker
/// triangles so a dense beat grid stays a subtle tick row.
pub const BEAT_TICK_HALF_WIDTH_PX: f32 = 3.0;
/// Height of the small triangle painted for a regular beat, in
/// points (T2626): from the ruler baseline up to its apex.
pub const BEAT_TICK_HEIGHT_PX: f32 = 6.0;
/// Half-width of the triangle painted for a downbeat, in points
/// (T2626): wider than a regular beat tick.
pub const BEAT_DOWNBEAT_TICK_HALF_WIDTH_PX: f32 = 4.0;
/// Height of the triangle painted for a downbeat, in points
/// (T2626): taller than a regular beat tick (and no taller than
/// the playhead triangle, [`PLAYHEAD_TRIANGLE_HEIGHT_PX`]).
pub const BEAT_DOWNBEAT_TICK_HEIGHT_PX: f32 = 9.0;
/// Radius of the dot painted at a downbeat triangle's apex, in
/// points (T2626; cf. web `BeatMarkerOverlay`'s 8px downbeat dot):
/// the paint site centres it on the apex point
/// ([`beat_marker_tick_points`] `[2]`).
pub const BEAT_DOWNBEAT_DOT_RADIUS_PX: f32 = 2.5;
/// Paint colour for a beat tick (T2626), mirroring web
/// `BeatMarkerOverlay`'s orange ramp: a regular beat is orange-400
/// at 30% alpha (`bg-orange-400/30`, `#fb923c` ≈ alpha 77) and a
/// downbeat is orange-500 at 60% alpha (`bg-orange-500/60`,
/// `#f97316` ≈ alpha 153) — stronger, still translucent over the
/// ruler. A fn rather than consts because
/// `Color32::from_rgba_unmultiplied` is not `const` in this egui
/// version (same shape as [`transition_span_fill_color`]). Pure.
pub fn beat_marker_paint_color(is_downbeat: bool) -> Color32 {
    if is_downbeat {
        Color32::from_rgba_unmultiplied(249, 115, 22, 153)
    } else {
        Color32::from_rgba_unmultiplied(251, 146, 60, 77)
    }
}

/// A beat's time in seconds for timeline culling: its
/// [`crate::markers::BeatMarker::time`] (`f64`, the model
/// convention) as `f32`, or `None` when the beat paints nothing —
/// non-finite or negative times. `-0.0` reads as `0.0`; a huge
/// finite time saturates at `f32::MAX` (the paint cull then skips
/// it as past the timeline end, instead of wrapping). Unlike
/// [`marker_time_sec`] an invalid beat does NOT collapse to `0.0`:
/// a corrupt beat must not pile onto time zero. Pure.
pub fn beat_marker_time_sec(beat: &crate::markers::BeatMarker) -> Option<f32> {
    let time_sec = beat.time;
    if !time_sec.is_finite() || time_sec < 0.0 {
        None
    } else if time_sec == 0.0 {
        Some(0.0)
    } else if time_sec >= f32::MAX as f64 {
        Some(f32::MAX)
    } else {
        Some(time_sec as f32)
    }
}

/// Screen x at which a beat tick at `beat.time` paints (T2626):
/// `origin_x + time * px_per_sec`, with exactly
/// [`peer_playhead_x`]'s guards (the ruler-overlay skip rules are
/// shared): `None` when the time is non-finite or negative, the
/// zoom is invalid, any geometry input is non-finite, the
/// resulting x is non-finite or outside `canvas` horizontally, or
/// x is left of the frozen header gutter's right edge
/// `frozen_header_right_x`. A beat exactly at time zero sits on
/// `origin_x` and still paints at zero scroll (inclusive bound).
/// Pure.
pub fn beat_marker_x(
    beat: &crate::markers::BeatMarker,
    origin_x: f32,
    px_per_sec: f32,
    canvas: Rect,
    frozen_header_right_x: f32,
) -> Option<f32> {
    peer_playhead_x(
        beat.time,
        origin_x,
        px_per_sec,
        canvas,
        frozen_header_right_x,
    )
}

/// Triangle points (baseline-left, baseline-right, apex) for a beat
/// tick centred at screen `x` on `ruler_rect` (T2626): the base
/// sits on the ruler baseline (`ruler_rect.max.y`,
/// ±[`BEAT_TICK_HALF_WIDTH_PX`]) and the apex rises
/// [`BEAT_TICK_HEIGHT_PX`] above it; a downbeat uses the larger
/// [`BEAT_DOWNBEAT_TICK_HALF_WIDTH_PX`] /
/// [`BEAT_DOWNBEAT_TICK_HEIGHT_PX`]. Ready for
/// `Shape::convex_polygon`; the downbeat dot centres on `[2]`.
/// Pure arithmetic (non-finite inputs propagate, like
/// [`marker_diamond_points`]).
pub fn beat_marker_tick_points(x: f32, ruler_rect: Rect, is_downbeat: bool) -> [Pos2; 3] {
    let (half_width_px, height_px) = if is_downbeat {
        (
            BEAT_DOWNBEAT_TICK_HALF_WIDTH_PX,
            BEAT_DOWNBEAT_TICK_HEIGHT_PX,
        )
    } else {
        (BEAT_TICK_HALF_WIDTH_PX, BEAT_TICK_HEIGHT_PX)
    };
    [
        Pos2::new(x - half_width_px, ruler_rect.max.y),
        Pos2::new(x + half_width_px, ruler_rect.max.y),
        Pos2::new(x, ruler_rect.max.y - height_px),
    ]
}

/// Tooltip text for hovering a clip (T2399): its painted name
/// ([`TimelineClip::display_label`], so a non-normal speed badge
/// rides along), its duration via [`format_timecode`] (truncating
/// fractional seconds, sanitizing negative/non-finite to `00:00`,
/// rolling to `HH:MM:SS` at an hour), and its 1-based track via
/// [`default_track_name`] — `"Intro — 01:05 · Track 2"`. A clip
/// whose display label is blank/whitespace-only falls back to the
/// generic `"Clip"` name. This is the hover identity for clips too
/// narrow to paint their label (the paint pass paints labels from
/// [`CLIP_LABEL_MIN_WIDTH_PX`] wide since T2446; below that the bar
/// alone is anonymous). Pure.
pub fn clip_tooltip_text(clip: &TimelineClip) -> String {
    let display_label = clip.display_label();
    let name = display_label.trim();
    let name = if name.is_empty() { "Clip" } else { name };
    format!(
        "{name} — {} · {}",
        format_timecode(clip.duration_sec),
        default_track_name(clip.track)
    )
}

/// Minimum painted clip-rect width (px) for a clip label (T2446):
/// at/above this the label paints, truncated to fit (see
/// [`truncate_clip_label`]); below it nothing paints, since even a
/// 1-2 char stub would be noise. Replaces the old `> 44.0`px gate,
/// under which low-zoom clips were anonymous bars.
pub const CLIP_LABEL_MIN_WIDTH_PX: f32 = 24.0;
/// Font size (points) of painted clip labels: the paint site uses
/// `FontId::proportional(CLIP_LABEL_FONT_SIZE)` (11.0, the size the
/// clip label has always painted at).
const CLIP_LABEL_FONT_SIZE: f32 = 11.0;
/// Total horizontal inset (px) reserved around a painted clip label:
/// the available label width is `rect.width() - CLIP_LABEL_INSET_PX`
/// (the label starts 6px inside the rect's left edge).
const CLIP_LABEL_INSET_PX: f32 = 8.0;
/// Fallback average glyph width as a fraction of the font size
/// (`0.6 * CLIP_LABEL_FONT_SIZE` px per char), used only when the
/// paint site cannot derive a per-char width from the measured
/// full-label galley width.
const CLIP_LABEL_CHAR_WIDTH_FACTOR: f32 = 0.6;

/// Truncate a clip label to fit `max_width` px at an assumed
/// `char_px` px per char (T2446): the pure core of the low-zoom
/// clip-label paint (see the paint site in `timeline_ui`, which
/// derives `char_px` from the real measured galley width of the
/// label, falling back to `0.6 *` the 11px label font size).
///
/// Pinned rules (all counts are Unicode scalar values via
/// `str::chars`, and the `…` ellipsis counts as one char):
/// - an empty `label` returns `""`;
/// - a non-finite or `<= 0.0` `max_width` or `char_px` returns `""`
///   (no basis to fit anything);
/// - if `char_count * char_px <= max_width` the label returns
///   unchanged (the full label fits — the common `>= 44.0`px case
///   paints exactly as before);
/// - otherwise, with `slots = floor(max_width / char_px)`:
///   `slots == 0` returns `""` (not even the ellipsis fits),
///   `slots == 1` returns `"…"` (ellipsis only), and larger slots
///   return the first `slots - 1` chars plus `"…"`, so the result
///   is at most `slots * char_px <= max_width` px wide. Pure.
pub fn truncate_clip_label(label: &str, max_width: f32, char_px: f32) -> String {
    if label.is_empty()
        || !max_width.is_finite()
        || max_width <= 0.0
        || !char_px.is_finite()
        || char_px <= 0.0
    {
        return String::new();
    }
    let char_count = label.chars().count();
    if (char_count as f32) * char_px <= max_width {
        return label.to_string();
    }
    let slots = (max_width / char_px).floor();
    if slots < 1.0 {
        return String::new();
    }
    if slots < 2.0 {
        return "…".to_string();
    }
    let keep = (slots as usize).saturating_sub(1);
    let mut truncated: String = label.chars().take(keep).collect();
    truncated.push('…');
    truncated
}

/// Timeline length to paint/use: the largest of the declared duration,
/// every clip's rate-aware end ([`TimelineClip::effective_end`], so a
/// sped clip contributes `start + duration / rate`), and `0.0`
/// (invalid values count as `0.0`). At the default `1.0×` rate this
/// is exactly the largest raw clip end.
pub fn effective_duration_sec(declared_sec: f32, clips: &[TimelineClip]) -> f32 {
    let mut duration = sanitize_non_negative(declared_sec);
    for clip in clips {
        duration = duration.max(sanitize_non_negative(clip.effective_end()));
    }
    duration
}

/// Last tick time the ruler paints tick marks/labels at (T2246,
/// ui-audit-timeline #3): the real timeline end — the declared
/// duration widened to the largest clip end ([`effective_duration_sec`],
/// so `0.0` for an empty/zero-duration timeline) — sanitized to
/// finite `>= 0.0`. Unlike the scroll content width (which stays
/// viewport-wide so a short timeline fills the panel), the tick
/// loops bound at this end, so an empty timeline paints only the
/// `00:00` tick instead of phantom labels out to the viewport edge,
/// and a 10s timeline in a wider viewport paints no ticks past
/// `00:10`. The ruler background fill still spans the full painted
/// ruler rect, and the `<=` loop bound admits tick `0.0` at an end
/// of `0.0`. Pure.
pub fn ruler_tick_end_sec(declared_duration_sec: f32) -> f32 {
    sanitize_non_negative(declared_duration_sec)
}

/// Number of track rows to paint: highest used track + 1, and at least
/// one row even for an empty clip list.
pub fn track_count(clips: &[TimelineClip]) -> usize {
    clips.iter().map(|clip| clip.track + 1).max().unwrap_or(1)
}

/// Effective painted row count (T2318): the larger of the clip-derived
/// row count ([`track_count`]) and the caller's declared minimum
/// ([`TimelineState::min_track_rows`]). The minimum lets typed model
/// tracks with no clips yet paint a row + header (named from
/// [`TimelineState::track_names`], else the `Track N` fallback in
/// [`default_track_name`]); with a minimum of `0` this is exactly
/// `clip_rows`, the pre-T2318 behaviour. Pure.
pub fn effective_track_rows(clip_rows: usize, min_rows: usize) -> usize {
    clip_rows.max(min_rows)
}

/// Hint painted in the track-row area of an empty timeline (T2222):
/// `Some` (the exact ≤ 60-char wording painted by
/// `timeline_ui_readonly`) only when `clip_count` is zero, else
/// `None` (a non-empty timeline paints its clips instead). The
/// wording mirrors the media pool's actual buttons ("Import media"
/// / "Add to timeline" in `crate::media_pool`). Pure.
pub fn empty_timeline_hint(clip_count: usize) -> Option<&'static str> {
    if clip_count == 0 {
        Some("No clips yet — import media, then Add to timeline")
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Transition spans on the track rows (T2329)
// ---------------------------------------------------------------------------

/// Fill colour of a painted transition span (T2329): translucent
/// amber over the clips. No transition colour existed in this module
/// or in `crate::transitions` before T2329 (the transitions panel
/// paints no spans), so this is the amber fallback the gap spec
/// calls for. Pure.
pub fn transition_span_fill_color() -> Color32 {
    Color32::from_rgba_unmultiplied(245, 197, 66, 90)
}

/// Edge-line colour of a painted transition span (T2329): the same
/// amber as [`transition_span_fill_color`] at higher alpha, so the
/// span's start/end lines read over any clip fill. Pure.
pub fn transition_span_edge_color() -> Color32 {
    Color32::from_rgba_unmultiplied(245, 197, 66, 210)
}

/// Paint rect for one transition span `(start_sec, end_sec)` on
/// `track` (T2329): the span's time range mapped through
/// [`x_at_sec`] at `origin_x`/`px_per_sec`, vertically the clip
/// inset of that track's row (`track_row_top_y(canvas_min_y, track) +
/// 3.0` down to `+ TRACK_HEIGHT - 3.0`, exactly the inset
/// `clip_pixel_rect` paints clips at), intersected with `canvas`
/// (the widget canvas rect, so a span hanging past either canvas
/// edge is clipped to it). Pure.
///
/// `None` — the span paints nothing — when the zoom is invalid
/// (see `px_per_sec_is_valid`), either bound or any geometry input
/// (`origin_x`, `canvas_min_y`, `canvas` corners) is non-finite,
/// the span is empty/inverted (`end_sec <= start_sec`), both bounds
/// clamp to the same x (e.g. a span wholly before time zero), or
/// the rect does not intersect `canvas` with positive area. Times
/// before zero clamp to `origin_x` via [`x_at_sec`], so a span
/// reaching before the timeline start (e.g. a centred
/// `[cut - duration / 2, cut + duration / 2]` or End-aligned span)
/// still paints its in-range part. The `track`
/// row itself is not range-checked here (this helper knows no row
/// count); the paint pass skips spans on tracks at/past the
/// painted rows.
pub fn transition_span_rect(
    start_sec: f32,
    end_sec: f32,
    track: usize,
    origin_x: f32,
    px_per_sec: f32,
    canvas_min_y: f32,
    canvas: Rect,
) -> Option<Rect> {
    if !px_per_sec_is_valid(px_per_sec)
        || !start_sec.is_finite()
        || !end_sec.is_finite()
        || end_sec <= start_sec
        || !origin_x.is_finite()
        || !canvas_min_y.is_finite()
        || !canvas.min.x.is_finite()
        || !canvas.min.y.is_finite()
        || !canvas.max.x.is_finite()
        || !canvas.max.y.is_finite()
    {
        return None;
    }
    let x0 = x_at_sec(start_sec, origin_x, px_per_sec);
    let x1 = x_at_sec(end_sec, origin_x, px_per_sec);
    if !x0.is_finite() || !x1.is_finite() || x1 <= x0 {
        return None;
    }
    let row_top = track_row_top_y(canvas_min_y, track);
    let rect = Rect::from_min_max(
        Pos2::new(x0, row_top + 3.0),
        Pos2::new(x1, row_top + TRACK_HEIGHT - 3.0),
    );
    let clipped = rect.intersect(canvas);
    if !clipped.min.x.is_finite()
        || !clipped.min.y.is_finite()
        || !clipped.max.x.is_finite()
        || !clipped.max.y.is_finite()
        || clipped.width() <= 0.0
        || clipped.height() <= 0.0
    {
        return None;
    }
    Some(clipped)
}

// ---------------------------------------------------------------------------
// Transition-span drag handles (T2507; pure helpers, unit-tested below)
// ---------------------------------------------------------------------------

/// How close a resolved cut may sit to a span's `[start, end]`
/// interval for the span to belong to that cut, in seconds (T2507):
/// the web `TRANSITION_ADJACENCY_TOLERANCE` (0.05s,
/// `timeline/transition-handles.ts`). Spans the app derives via
/// `transition_window_at_cut` sit exactly on their anchor (Start:
/// cut = span start, Center: cut = midpoint, End: cut = span end),
/// so this only absorbs `f32` cast jitter and hand-fed spans that
/// are near — but not on — a cut.
pub const TRANSITION_SPAN_CUT_TOLERANCE_SEC: f32 = 0.05;

/// Grip rect at one edge of a painted transition span (T2507):
/// [`TRANSITION_HANDLE_W_PX`] wide inside `span_rect` — from its
/// left edge for [`TransitionHandleEdge::Left`], to its right edge
/// for [`TransitionHandleEdge::Right`] — spanning the span's full
/// height. A span narrower than the grip width clamps the grip
/// inside the span, so the two grips overlap (the left hit wins —
/// see [`transition_handle_hit_test`]). Pure geometry; an invalid
/// `span_rect` yields a degenerate rect the hit test rejects.
pub fn transition_handle_rect(span_rect: Rect, edge: TransitionHandleEdge) -> Rect {
    match edge {
        TransitionHandleEdge::Left => Rect::from_min_max(
            span_rect.min,
            Pos2::new(
                (span_rect.min.x + TRANSITION_HANDLE_W_PX).min(span_rect.max.x),
                span_rect.max.y,
            ),
        ),
        TransitionHandleEdge::Right => Rect::from_min_max(
            Pos2::new(
                (span_rect.max.x - TRANSITION_HANDLE_W_PX).max(span_rect.min.x),
                span_rect.min.y,
            ),
            span_rect.max,
        ),
    }
}

/// Both grip rects of a painted transition span, `(left, right)`
/// (T2507 — see [`transition_handle_rect`]). Pure.
pub fn transition_handle_rects(span_rect: Rect) -> (Rect, Rect) {
    (
        transition_handle_rect(span_rect, TransitionHandleEdge::Left),
        transition_handle_rect(span_rect, TransitionHandleEdge::Right),
    )
}

/// Which span grip (if any) `pos` hits on a span painted at
/// `span_rect` (T2507): [`TransitionHandleEdge::Left`] within
/// [`TRANSITION_HANDLE_W_PX`] of the left edge, `Right` within that
/// distance of the right edge (both bounds inclusive, the y range
/// inclusive), otherwise `None`. Left wins on spans narrower than
/// two grip widths, mirroring [`trim_edge_at_x`]. This is pure
/// geometry: it does not know the span's alignment, so whether the
/// hit edge may actually drag is [`transition_handle_edge_draggable`]'s
/// call. Non-finite inputs and empty/inverted rects yield `None`.
pub fn transition_handle_hit_test(span_rect: Rect, pos: Pos2) -> Option<TransitionHandleEdge> {
    if !pos.x.is_finite()
        || !pos.y.is_finite()
        || !span_rect.min.x.is_finite()
        || !span_rect.min.y.is_finite()
        || !span_rect.max.x.is_finite()
        || !span_rect.max.y.is_finite()
        || span_rect.width() <= 0.0
        || span_rect.height() <= 0.0
        || pos.y < span_rect.min.y
        || pos.y > span_rect.max.y
    {
        return None;
    }
    let left_edge_x = (span_rect.min.x + TRANSITION_HANDLE_W_PX).min(span_rect.max.x);
    let right_edge_x = (span_rect.max.x - TRANSITION_HANDLE_W_PX).max(span_rect.min.x);
    if pos.x >= span_rect.min.x && pos.x <= left_edge_x {
        Some(TransitionHandleEdge::Left)
    } else if pos.x >= right_edge_x && pos.x <= span_rect.max.x {
        Some(TransitionHandleEdge::Right)
    } else {
        None
    }
}

/// Whether the grip at `edge` may drag a span of `alignment`
/// (T2507): both edges for `Center` (the window grows/shrinks
/// symmetrically about the cut), only the right edge for `Start`
/// (the window is `[cut, cut + D]` — its left edge is pinned at
/// the cut), and only the left edge for `End` (`[cut - D, cut]`).
/// Pure.
pub fn transition_handle_edge_draggable(
    edge: TransitionHandleEdge,
    alignment: crate::transitions::TransitionAlignment,
) -> bool {
    use crate::transitions::TransitionAlignment;
    match alignment {
        TransitionAlignment::Center => true,
        TransitionAlignment::Start => edge == TransitionHandleEdge::Right,
        TransitionAlignment::End => edge == TransitionHandleEdge::Left,
    }
}

/// The `(start_sec, end_sec)` window a duration of `duration_sec`
/// occupies at `cut_sec` under `alignment` (T2507): the `f32`
/// timeline-side form of
/// `crate::transitions::transition_window_at_cut` (Start
/// `[cut, cut + D]`, Center `[cut - D / 2, cut + D / 2]`, End
/// `[cut - D, cut]`), used to paint a span at its drag-preview
/// duration. Sanitising is inherited (a non-finite cut yields
/// `(0.0, 0.0)`; a non-finite/non-positive duration yields the
/// empty window at the cut). Pure.
pub fn transition_span_window_for_duration(
    cut_sec: f32,
    duration_sec: f32,
    alignment: crate::transitions::TransitionAlignment,
) -> (f32, f32) {
    let (start_sec, end_sec) = crate::transitions::transition_window_at_cut(
        f64::from(cut_sec),
        f64::from(duration_sec),
        alignment,
    );
    (start_sec as f32, end_sec as f32)
}

/// The alignment whose window anchor `cut_sec` nearest matches for
/// a span `[span_start_sec, span_end_sec]` (T2507): `Start` when
/// the cut sits at the span start, `End` at the span end, `Center`
/// at the midpoint — nearest anchor wins, ties keep `Start`, then
/// `Center`, then `End` order. This is how the widget recovers a
/// span's alignment from the resolved cut (the spans themselves
/// carry no alignment — see
/// [`TimelineState::transition_spans`]). `None` for a non-finite
/// input or an empty/inverted span. Pure.
pub fn inferred_transition_alignment(
    span_start_sec: f32,
    span_end_sec: f32,
    cut_sec: f32,
) -> Option<crate::transitions::TransitionAlignment> {
    use crate::transitions::TransitionAlignment;
    if !span_start_sec.is_finite()
        || !span_end_sec.is_finite()
        || !cut_sec.is_finite()
        || span_end_sec <= span_start_sec
    {
        return None;
    }
    let midpoint_sec = span_start_sec + (span_end_sec - span_start_sec) / 2.0;
    let candidates = [
        (
            TransitionAlignment::Start,
            (cut_sec - span_start_sec).abs(),
        ),
        (
            TransitionAlignment::Center,
            (cut_sec - midpoint_sec).abs(),
        ),
        (TransitionAlignment::End, (cut_sec - span_end_sec).abs()),
    ];
    let mut best = candidates[0];
    for candidate in candidates.iter().skip(1) {
        if candidate.1 < best.1 {
            best = *candidate;
        }
    }
    Some(best.0)
}

/// One painted transition span matched to the clip pair whose cut
/// it belongs to (T2507 — the result of [`resolve_transition_span`]):
/// everything a grip drag needs that the span triple
/// `(start_sec, end_sec, track)` alone does not carry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedTransitionSpan {
    /// Track row of the span/cut.
    pub track: usize,
    /// Cut index on that track: the pair's index among the track's
    /// clips in slice order (cut `i` sits between the track's clips
    /// `i` and `i + 1`, the indexing the app's transition state
    /// uses for this track).
    pub cut_index: usize,
    /// Slice index of the clip before the cut.
    pub before_clip_index: usize,
    /// Slice index of the clip after the cut.
    pub after_clip_index: usize,
    /// Cut time in seconds: the before clip's `end_sec()`
    /// (sanitized), the same cut rule `app.rs` derives its spans
    /// from.
    pub cut_sec: f32,
    /// Alignment inferred from where the cut sits inside the span
    /// (see [`inferred_transition_alignment`]).
    pub alignment: crate::transitions::TransitionAlignment,
    /// The span's own bounds, as passed in.
    pub span_start_sec: f32,
    pub span_end_sec: f32,
}

/// Best-candidate row of [`resolve_transition_span`]:
/// `(cut_index, before clip index, after clip index, cut sec,
/// interval distance, anchor distance)`.
type TransitionSpanCutCandidate = (usize, usize, usize, f32, f32, f32);

/// Match a painted span `(span_start_sec, span_end_sec, track)` to
/// the neighbouring clip pair whose cut it belongs to (T2507): the
/// consecutive same-track clips (in slice order — the ordering the
/// app derives spans and cut indices from) whose cut (the before
/// clip's sanitized `end_sec()`) lies nearest the span interval,
/// needing to be within [`TRANSITION_SPAN_CUT_TOLERANCE_SEC`] of it;
/// ties prefer the cut nearest an anchor (span start / midpoint /
/// end, see [`inferred_transition_alignment`]) so a short-clip
/// sequence whose span covers several cuts still resolves to the
/// cut its window is anchored on, then the earliest pair. The
/// alignment is inferred from that cut's position inside the span.
///
/// `None` when the span is empty/inverted/non-finite, when the
/// track holds fewer than two clips, or when no cut lies within
/// the tolerance of the span (an unresolvable span still paints —
/// it just grows no draggable grips). Pure.
pub fn resolve_transition_span(
    clips: &[TimelineClip],
    span_start_sec: f32,
    span_end_sec: f32,
    track: usize,
) -> Option<ResolvedTransitionSpan> {
    if !span_start_sec.is_finite()
        || !span_end_sec.is_finite()
        || span_end_sec <= span_start_sec
    {
        return None;
    }
    let midpoint_sec = span_start_sec + (span_end_sec - span_start_sec) / 2.0;
    // (cut_index, before index, after index, cut_sec, interval
    // distance, anchor distance) of the best pair so far.
    let mut best: Option<TransitionSpanCutCandidate> = None;
    let mut previous_on_track: Option<usize> = None;
    let mut cut_index = 0usize;
    for (index, clip) in clips.iter().enumerate() {
        if clip.track != track {
            continue;
        }
        if let Some(before_index) = previous_on_track {
            let cut_sec = sanitize_non_negative(clips[before_index].end_sec());
            let interval_distance = if cut_sec < span_start_sec {
                span_start_sec - cut_sec
            } else if cut_sec > span_end_sec {
                cut_sec - span_end_sec
            } else {
                0.0
            };
            let anchor_distance = [
                (cut_sec - span_start_sec).abs(),
                (cut_sec - midpoint_sec).abs(),
                (cut_sec - span_end_sec).abs(),
            ]
            .iter()
            .fold(f32::INFINITY, |best, distance| best.min(*distance));
            let is_better = match best {
                None => true,
                Some((_, _, _, _, best_interval, best_anchor)) => {
                    interval_distance < best_interval
                        || (interval_distance == best_interval && anchor_distance < best_anchor)
                }
            };
            if is_better {
                best = Some((
                    cut_index,
                    before_index,
                    index,
                    cut_sec,
                    interval_distance,
                    anchor_distance,
                ));
            }
            cut_index += 1;
        }
        previous_on_track = Some(index);
    }
    let (cut_index, before_clip_index, after_clip_index, cut_sec, interval_distance, _) = best?;
    if interval_distance > TRANSITION_SPAN_CUT_TOLERANCE_SEC {
        return None;
    }
    let alignment = inferred_transition_alignment(span_start_sec, span_end_sec, cut_sec)?;
    Some(ResolvedTransitionSpan {
        track,
        cut_index,
        before_clip_index,
        after_clip_index,
        cut_sec,
        alignment,
        span_start_sec,
        span_end_sec,
    })
}

/// Largest duration `alignment` allows at `cut_sec` inside the
/// neighbour spans, in seconds (T2507): the aligned-handles cap of
/// `crate::transitions::transition_handles_aligned` — `after` for
/// Start, `before` for End, `2 * min(before, after)` for Center
/// (each side's handle is `cut - prev_start` / `next_end - cut`;
/// a missing/non-finite neighbour span is unbounded on its side).
/// The requested duration fed to that helper is irrelevant to the
/// cap (only its `before_sec`/`after_sec` are read). Private: the
/// drag clamp below folds it in. Pure.
fn transition_neighbour_max_duration_sec(
    alignment: crate::transitions::TransitionAlignment,
    cut_sec: f64,
    prev_clip_span: Option<(f64, f64)>,
    next_clip_span: Option<(f64, f64)>,
) -> f64 {
    use crate::transitions::TransitionAlignment;
    let handles = crate::transitions::transition_handles_aligned(
        cut_sec,
        1.0,
        alignment,
        prev_clip_span,
        next_clip_span,
    );
    match alignment {
        TransitionAlignment::Start => handles.after_sec,
        TransitionAlignment::End => handles.before_sec,
        TransitionAlignment::Center => (2.0 * handles.before_sec).min(2.0 * handles.after_sec),
    }
}

/// New transition duration when the grip at `edge` of a span with
/// `alignment` at `cut_sec` is dragged to `pointer_sec` (T2507 —
/// the pure drag-state → intent math): the pointer time comes from
/// [`sec_at_x`] at the widget's zoom, the raw duration from the
/// grabbed edge's distance to the cut (doubled for Center, whose
/// opposite edge mirrors), then clamped, in order, to
/// `kind`'s own `[min, max]` (`crate::transitions::kind_info`;
/// the global [`crate::transitions::MIN_DURATION_SEC`]..=
/// [`crate::transitions::MAX_DURATION_SEC`] when `kind` is `None`
/// — the widget resolves no kind timeline-side) and to the
/// neighbours' aligned-handle cap (see the private cap helper:
/// Center `2 * min(before, after)`, Start `after`, End `before`).
/// The neighbour cap sits outside the kind range: where it is
/// tighter it wins even below the kind minimum (a zero-length
/// neighbour on the reached side yields `0.0`, "no transition" —
/// the same degenerate reading as
/// `crate::transitions::effective_transition_duration_sec`), while
/// dragging the grip onto/past the cut stops at the kind minimum
/// rather than deleting the transition.
///
/// `None` when the grabbed edge is pinned for `alignment` (see
/// [`transition_handle_edge_draggable`]) or `cut_sec`/
/// `pointer_sec` is non-finite. Neighbour spans are
/// `(start_sec, end_sec)` timeline times; `None` (or a non-finite
/// bound, treated whole by the handles helper) leaves that side
/// unbounded. Pure.
pub fn transition_duration_at_handle(
    edge: TransitionHandleEdge,
    alignment: crate::transitions::TransitionAlignment,
    cut_sec: f32,
    pointer_sec: f32,
    prev_clip_span: Option<(f32, f32)>,
    next_clip_span: Option<(f32, f32)>,
    kind: Option<crate::transitions::TransitionKind>,
) -> Option<f32> {
    use crate::transitions::TransitionAlignment;
    if !cut_sec.is_finite()
        || !pointer_sec.is_finite()
        || !transition_handle_edge_draggable(edge, alignment)
    {
        return None;
    }
    let cut = f64::from(cut_sec);
    let pointer = f64::from(pointer_sec);
    let raw_duration_sec = match (alignment, edge) {
        (TransitionAlignment::Center, TransitionHandleEdge::Left) => 2.0 * (cut - pointer),
        (TransitionAlignment::Center, TransitionHandleEdge::Right) => 2.0 * (pointer - cut),
        (TransitionAlignment::Start, TransitionHandleEdge::Right) => pointer - cut,
        (TransitionAlignment::End, TransitionHandleEdge::Left) => cut - pointer,
        // Pinned edges returned `None` above.
        (TransitionAlignment::Start, TransitionHandleEdge::Left)
        | (TransitionAlignment::End, TransitionHandleEdge::Right) => return None,
    };
    if !raw_duration_sec.is_finite() {
        return None;
    }
    let (min_duration_sec, max_duration_sec) = match kind {
        Some(kind) => {
            let info = crate::transitions::kind_info(kind);
            (info.min_duration_sec, info.max_duration_sec)
        }
        None => (
            crate::transitions::MIN_DURATION_SEC,
            crate::transitions::MAX_DURATION_SEC,
        ),
    };
    let neighbour_max_sec = transition_neighbour_max_duration_sec(
        alignment,
        cut,
        prev_clip_span.map(|(start, end)| (f64::from(start), f64::from(end))),
        next_clip_span.map(|(start, end)| (f64::from(start), f64::from(end))),
    );
    let hi_sec = max_duration_sec.min(neighbour_max_sec);
    let clamped_sec = if hi_sec < min_duration_sec {
        hi_sec.max(0.0)
    } else {
        raw_duration_sec.clamp(min_duration_sec, hi_sec)
    };
    // `hi_sec <= max_duration_sec` (finite), so the clamp above is
    // finite and in `f32` range.
    Some(clamped_sec as f32)
}

/// The [`TransitionDurationChanged`] intent a transition grip drag
/// currently points at (T2507): the drag's snapshotted identity
/// plus its preview duration. Used for both the live preview and
/// the release report so the two can never disagree about which
/// cut a duration belongs to.
fn transition_duration_changed_from_drag(
    drag: &TransitionDrag,
) -> TransitionDurationChanged {
    TransitionDurationChanged {
        track: drag.track,
        cut_index: drag.cut_index,
        after_clip_index: drag.after_clip_index,
        new_duration_sec: drag.preview_duration_sec,
    }
}

// ---------------------------------------------------------------------------
// Clip fade handles (T2623, MIGRATION 3.4.12 remainder; pure helpers,
// unit-tested below)
// ---------------------------------------------------------------------------
//
// Audit (T2623): the model carried fades, the timeline did not.
// - Model (persistence): `model::Clip::fade: Option<model::ClipFade>`
//   `{fade_in, fade_out}` (`f64` seconds, serde camelCase
//   `fadeIn`/`fadeOut`) plus an optional `origin` (the pre-split
//   clip's clock). The web write path (`audio/setFade`,
//   `packages/core/src/actions/action-executor.ts`) stores the pair
//   verbatim (validator: finite, `>= 0` only — no upper bound).
// - Web paint (`AudioClipFade.tsx`): a *pointer-events-none* SVG at
//   the clip's bottom — NO draggable corner handles exist on web.
//   Fades are edited there through the inspector sliders
//   (`PrimaryAudioProperties.tsx`: `min 0`, `max clip.duration / 2`,
//   `step 0.1`, per side independently), and painted from
//   `getClipFadeEnvelopePoints` (`clip-fade-envelope.ts`): the
//   piecewise-linear *minimum* of the fade-in ramp (`0 -> 1` over
//   `fadeIn`) and the fade-out ramp (`1 -> 0` over the last
//   `fadeOut`), with ramp-crossing points inserted where the two
//   ramps intersect, so overlapping fades (in + out past the clip
//   duration) still render the audible peak. No easing curves:
//   every ramp is linear (`linearRampToValueAtTime`).
// - Native mirror (this module, before T2623): [`TimelineClip`] had
//   NO fade fields and the clip paint drew no fade overlay or gain
//   line, and `app.rs` seeded no fade into the mirror — so a model
//   fade was invisible on the native timeline. T2623 adds the mirror
//   fields (`fade_in_sec`/`fade_out_sec`), the envelope paint, and
//   draggable top-corner grips (new native affordance, following the
//   T2507 transition-grip precedent for the drag machinery); the
//   `app.rs` seed/apply wiring is the STOP-report snippet in the
//   module docs. The envelope here intentionally ignores
//   `ClipFade::origin` and transition fades (the mirror carries
//   neither): a split clip's fade re-anchors to the piece's own
//   edges, exactly the `origin.fadeIn === false` web reading for a
//   freshly edited fade.

/// Width of a clip fade-corner grip, in points (T2623): wider than
/// [`TRIM_EDGE_PX`] (6.0, the full-height edge trim zones) because a
/// fade grip is only a short top-corner target, so it needs the
/// extra room to win the pointer over the clip body underneath it
/// (the same reasoning as [`TRANSITION_HANDLE_W_PX`]). The grip hit
/// rects are created after the clip widgets, so they win egui
/// hit-testing inside their corner zones.
pub const FADE_HANDLE_W_PX: f32 = 10.0;
/// Height of a clip fade-corner grip, in points (T2623): the top band
/// of the clip rect. Below this band the full-height trim zones
/// keep winning, so trimming by grabbing a clip edge mid-height is
/// unchanged — only the very top corners fade-drag.
pub const FADE_HANDLE_H_PX: f32 = 10.0;
/// Vertical travel of the painted fade-envelope line, in points
/// (T2623): gain `1.0` paints this far above gain `0.0` (clamped to
/// stay inside short clip rects), mirroring the web overlay's
/// fixed 12px travel (`26 - value * 12` in its 28px strip).
pub const FADE_ENVELOPE_TRAVEL_PX: f32 = 12.0;
/// Inset of the painted envelope's base (gain `0.0`) line above the
/// clip rect's bottom edge, in points (T2623; the web strip's
/// `26` in a 28px box).
pub const FADE_ENVELOPE_BOTTOM_INSET_PX: f32 = 2.0;

/// Grip rect at one top corner of a clip painted at `clip_rect`
/// (T2623): [`FADE_HANDLE_W_PX`] × [`FADE_HANDLE_H_PX`] inside the
/// rect at its top-left corner for [`FadeHandleEdge::Head`], its
/// top-right corner for [`FadeHandleEdge::Tail`]. A clip narrower/
/// shorter than the grip clamps the grip inside the rect, so the
/// two grips overlap (the head hit wins — see
/// [`fade_handle_hit_test`]). Pure geometry; an invalid `clip_rect`
/// yields a degenerate rect the hit test rejects.
pub fn fade_handle_rect(clip_rect: Rect, edge: FadeHandleEdge) -> Rect {
    match edge {
        FadeHandleEdge::Head => Rect::from_min_max(
            clip_rect.min,
            Pos2::new(
                (clip_rect.min.x + FADE_HANDLE_W_PX).min(clip_rect.max.x),
                (clip_rect.min.y + FADE_HANDLE_H_PX).min(clip_rect.max.y),
            ),
        ),
        FadeHandleEdge::Tail => Rect::from_min_max(
            Pos2::new(
                (clip_rect.max.x - FADE_HANDLE_W_PX).max(clip_rect.min.x),
                clip_rect.min.y,
            ),
            Pos2::new(
                clip_rect.max.x,
                (clip_rect.min.y + FADE_HANDLE_H_PX).min(clip_rect.max.y),
            ),
        ),
    }
}

/// Both grip rects of a clip painted at `clip_rect`, `(head, tail)`
/// (T2623 — see [`fade_handle_rect`]). Pure.
pub fn fade_handle_rects(clip_rect: Rect) -> (Rect, Rect) {
    (
        fade_handle_rect(clip_rect, FadeHandleEdge::Head),
        fade_handle_rect(clip_rect, FadeHandleEdge::Tail),
    )
}

/// Which fade grip (if any) `pos` hits on a clip painted at
/// `clip_rect` (T2623): [`FadeHandleEdge::Head`] inside the head
/// grip rect, `Tail` inside the tail grip rect (both bounds
/// inclusive, mirroring [`transition_handle_hit_test`]), otherwise
/// `None`. Head wins on clips narrower than two grip widths,
/// mirroring [`trim_edge_at_x`]. The top band only: a pointer below
/// [`FADE_HANDLE_H_PX`] is never a fade grip, so the trim zones
/// below keep their edge. Non-finite inputs and empty/inverted
/// rects yield `None`. Pure.
pub fn fade_handle_hit_test(clip_rect: Rect, pos: Pos2) -> Option<FadeHandleEdge> {
    if !pos.x.is_finite()
        || !pos.y.is_finite()
        || !clip_rect.min.x.is_finite()
        || !clip_rect.min.y.is_finite()
        || !clip_rect.max.x.is_finite()
        || !clip_rect.max.y.is_finite()
        || clip_rect.width() <= 0.0
        || clip_rect.height() <= 0.0
    {
        return None;
    }
    let (head_rect, tail_rect) = fade_handle_rects(clip_rect);
    // Inclusive on both bounds (like `transition_handle_hit_test`),
    // which `Rect::contains` (min-inclusive/max-exclusive) is not.
    let contains_inclusive = |rect: Rect| {
        pos.x >= rect.min.x
            && pos.x <= rect.max.x
            && pos.y >= rect.min.y
            && pos.y <= rect.max.y
    };
    if contains_inclusive(head_rect) {
        Some(FadeHandleEdge::Head)
    } else if contains_inclusive(tail_rect) {
        Some(FadeHandleEdge::Tail)
    } else {
        None
    }
}

/// Corner triangle painted inside grip `edge` of a clip at
/// `clip_rect` (T2623): the right triangle filling the grip's outer
/// top corner — `(min.x, min.y)`, `(min.x + w, min.y)`,
/// `(min.x, min.y + h)` for the head grip (mirrored for the tail),
/// with `w`/`h` the grip rect's clamped size (see
/// [`fade_handle_rect`]), ready for `Shape::convex_polygon`. Pure.
pub fn fade_handle_triangle_points(clip_rect: Rect, edge: FadeHandleEdge) -> [Pos2; 3] {
    let grip = fade_handle_rect(clip_rect, edge);
    match edge {
        FadeHandleEdge::Head => [
            Pos2::new(grip.min.x, grip.min.y),
            Pos2::new(grip.max.x, grip.min.y),
            Pos2::new(grip.min.x, grip.max.y),
        ],
        FadeHandleEdge::Tail => [
            Pos2::new(grip.max.x, grip.min.y),
            Pos2::new(grip.min.x, grip.min.y),
            Pos2::new(grip.max.x, grip.max.y),
        ],
    }
}

/// Hover tooltip for a fade grip (T2623): which fade the corner
/// drags. Pure.
pub fn fade_handle_tooltip(edge: FadeHandleEdge) -> &'static str {
    match edge {
        FadeHandleEdge::Head => "Fade in — drag to resize",
        FadeHandleEdge::Tail => "Fade out — drag to resize",
    }
}

/// Largest fade duration one side of a clip may take, in seconds
/// (T2623): `min(duration / 2, duration - other)`, with the duration
/// and the other side's fade sanitized to finite `>= 0.0` and the
/// other side clamped to the duration first. The `duration / 2` cap
/// is the web inspector's per-side slider max
/// (`PrimaryAudioProperties.tsx`: `max: clip.duration / 2` for both
/// "Fade in" and "Fade out"); the `duration - other` pair room
/// keeps the two ramps from overlapping during a drag (it only
/// bites when `other` already exceeds half the clip — a legacy/
/// restored value the drag then walks back into range). A
/// non-finite/non-positive duration yields `0.0`. Pure.
pub fn max_fade_duration_sec(clip_duration_sec: f32, other_fade_sec: f32) -> f32 {
    let duration = sanitize_non_negative(clip_duration_sec);
    if duration <= 0.0 {
        return 0.0;
    }
    let other = sanitize_non_negative(other_fade_sec).min(duration);
    (duration / 2.0).min((duration - other).max(0.0))
}

/// `candidate` clamped into the legal fade range for one side of a
/// clip (T2623): `0.0..=`[`max_fade_duration_sec`] of
/// (`clip_duration_sec`, `other_fade_sec`). A non-finite candidate
/// yields `0.0` (the [`sanitize_non_negative`] rule the builders
/// share). Pure.
pub fn sanitize_fade_duration_sec(
    candidate: f32,
    clip_duration_sec: f32,
    other_fade_sec: f32,
) -> f32 {
    let candidate = sanitize_non_negative(candidate);
    candidate.min(max_fade_duration_sec(clip_duration_sec, other_fade_sec))
}

/// New fade duration when the grip at `edge` of a clip starting at
/// `clip_start_sec` with duration `clip_duration_sec` is dragged to
/// `pointer_sec` (T2623 — the pure drag-state → intent math): the
/// raw duration is the pointer's distance inside the grabbed edge
/// (`pointer - start` for the head grip, `end - pointer` for the
/// tail grip; `pointer_sec` comes from [`sec_at_x`] at the widget's
/// zoom), then clamped by [`sanitize_fade_duration_sec`] against
/// the *other* side's duration `other_fade_sec` (the grab-time
/// value — the untouched side never moves during a drag). No frame
/// snapping: a [`TimelineClip`] carries no fps, and this module's
/// other duration edits (`roll_edit`/`slide_clip`/`slip_clip`)
/// likewise apply raw timeline seconds; `snap_start_sec` targets
/// clip starts, not durations, so it does not apply here either.
///
/// `None` when `clip_start_sec` or `pointer_sec` is non-finite. A
/// non-finite/non-positive `clip_duration_sec` yields `Some(0.0)`
/// (nowhere for a fade to live). Pure.
pub fn fade_duration_at_handle(
    edge: FadeHandleEdge,
    clip_start_sec: f32,
    clip_duration_sec: f32,
    other_fade_sec: f32,
    pointer_sec: f32,
) -> Option<f32> {
    if !clip_start_sec.is_finite() || !pointer_sec.is_finite() {
        return None;
    }
    let start = sanitize_non_negative(clip_start_sec);
    let duration = sanitize_non_negative(clip_duration_sec);
    let raw = match edge {
        FadeHandleEdge::Head => pointer_sec - start,
        FadeHandleEdge::Tail => (start + duration) - pointer_sec,
    };
    if !raw.is_finite() {
        return None;
    }
    Some(sanitize_fade_duration_sec(raw, duration, other_fade_sec))
}

/// Fade gain at clip-local time `local_sec` for a clip of
/// `clip_duration_sec` with fade-in `fade_in_sec` and fade-out
/// `fade_out_sec` (T2623): the native mirror of the web envelope's
/// per-ramp value (`getClipFadeEnvelopePoints` in
/// `clip-fade-envelope.ts`, minus origin/transition ramps the mirror
/// does not carry) — the *minimum* of the fade-in ramp
/// (`local / fade_in`, clamped `0..=1`; `1.0` when there is no
/// fade-in) and the fade-out ramp (`(duration - local) / fade_out`,
/// clamped; `1.0` when there is no fade-out). Durations are
/// sanitized to finite `>= 0.0` (non-finite -> no ramp); `local_sec`
/// is clamped into `0.0..=duration`. A non-finite/non-positive
/// duration yields `1.0` (no envelope to apply). Pure.
pub fn fade_gain_at_local_time(
    local_sec: f32,
    clip_duration_sec: f32,
    fade_in_sec: f32,
    fade_out_sec: f32,
) -> f32 {
    let duration = sanitize_non_negative(clip_duration_sec);
    if duration <= 0.0 || !local_sec.is_finite() {
        return 1.0;
    }
    let local = local_sec.clamp(0.0, duration);
    let fade_in = sanitize_non_negative(fade_in_sec);
    let fade_out = sanitize_non_negative(fade_out_sec);
    let gain_in = if fade_in > 0.0 {
        (local / fade_in).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let gain_out = if fade_out > 0.0 {
        ((duration - local) / fade_out).clamp(0.0, 1.0)
    } else {
        1.0
    };
    gain_in.min(gain_out)
}

/// Painted fade-envelope polyline points for a clip at `clip_rect`
/// (T2623): the breakpoints of [`fade_gain_at_local_time`] mapped
/// across the rect — x scaled by `local / clip_duration_sec` over
/// the full rect width (the web overlay insets its strip by 4px;
/// the native grips sit on the rect's own corners, so the envelope
/// aligns to them instead), y from the rect's bottom inset
/// ([`FADE_ENVELOPE_BOTTOM_INSET_PX`] above `clip_rect.max.y`,
/// gain `0.0`) up by gain × [`FADE_ENVELOPE_TRAVEL_PX`] (clamped so
/// the top stays inside short rects). Between the ramp boundaries
/// (`0`, `duration`, each ramp's full/zero point clamped into the
/// clip) every ramp is linear, so the two ramps' crossing point is
/// inserted where their clamped values change sign — the web
/// envelope's pairwise-crossing rule, specialized to the in/out
/// pair — keeping an overlapping pair's peak point exact (e.g.
/// fade-in = fade-out = duration peaks at the midpoint, gain
/// `0.5`). Overlapping durations past `duration` sanitize into the
/// same min-of-ramps reading, never a panic.
///
/// Empty when neither fade is positive (the web overlay likewise
/// paints nothing without fades), when the rect/duration is
/// degenerate/non-finite, or when the rect width is `<= 8.0`px (the
/// web `width <= 8` skip). Pure.
pub fn fade_envelope_points(
    clip_rect: Rect,
    clip_duration_sec: f32,
    fade_in_sec: f32,
    fade_out_sec: f32,
) -> Vec<Pos2> {
    let duration = sanitize_non_negative(clip_duration_sec);
    let fade_in = sanitize_non_negative(fade_in_sec);
    let fade_out = sanitize_non_negative(fade_out_sec);
    if duration <= 0.0
        || (fade_in <= 0.0 && fade_out <= 0.0)
        || !clip_rect.min.x.is_finite()
        || !clip_rect.min.y.is_finite()
        || !clip_rect.max.x.is_finite()
        || !clip_rect.max.y.is_finite()
        || clip_rect.width() <= 8.0
        || clip_rect.height() <= 0.0
    {
        return Vec::new();
    }
    // Ramp boundaries inside the clip, sorted + deduped; the web
    // envelope keeps boundaries strictly inside `(start, end)` over
    // its start/end sentinels — here the sentinels are 0/duration.
    let mut boundaries: Vec<f32> = vec![0.0, duration];
    if fade_in > 0.0 {
        boundaries.push(fade_in.min(duration));
    }
    if fade_out > 0.0 {
        boundaries.push((duration - fade_out).clamp(0.0, duration));
    }
    boundaries.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    boundaries.dedup();
    // Crossing insertion (web rule): where the clamped in/out ramp
    // values swap order between consecutive boundaries, both ramps
    // are linear on that interval, so the root is exact.
    let ramp_in = |t: f32| {
        if fade_in > 0.0 {
            (t / fade_in).clamp(0.0, 1.0)
        } else {
            1.0
        }
    };
    let ramp_out = |t: f32| {
        if fade_out > 0.0 {
            (((duration - t) / fade_out).clamp(0.0, 1.0))
        } else {
            1.0
        }
    };
    let mut crossings: Vec<f32> = Vec::new();
    for pair in boundaries.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        let first = ramp_in(start) - ramp_out(start);
        let last = ramp_in(end) - ramp_out(end);
        if (first < 0.0 && last > 0.0) || (first > 0.0 && last < 0.0) {
            crossings.push(start + (end - start) * (first / (first - last)));
        }
    }
    boundaries.extend(crossings);
    boundaries.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    boundaries.dedup();
    let bottom_y = clip_rect.max.y - FADE_ENVELOPE_BOTTOM_INSET_PX;
    let top_y = (bottom_y - FADE_ENVELOPE_TRAVEL_PX).max(clip_rect.min.y + 1.0);
    boundaries
        .iter()
        .map(|&local| {
            let gain = fade_gain_at_local_time(local, duration, fade_in, fade_out);
            Pos2::new(
                clip_rect.min.x + (local / duration) * clip_rect.width(),
                bottom_y - gain * (bottom_y - top_y),
            )
        })
        .collect()
}

/// The [`ClipFadeDurationChanged`] intent a fade grip drag currently
/// points at (T2623): the drag's snapshotted identity plus its
/// preview durations. Used for both the live preview and the release
/// report so the two can never disagree about which clip a fade
/// belongs to.
fn fade_change_from_drag(drag: &FadeDrag) -> ClipFadeDurationChanged {
    ClipFadeDurationChanged {
        clip_index: drag.clip_index,
        track: drag.track,
        new_fade_in_sec: drag.preview_fade_in_sec,
        new_fade_out_sec: drag.preview_fade_out_sec,
    }
}

// ---------------------------------------------------------------------------
// Clip gain line (T2708, MIGRATION 3.4.12 remainder; pure helpers,
// unit-tested below)
// ---------------------------------------------------------------------------
//
// Audit (T2708): the model carried clip volume, the timeline mirror
// did not.
// - Model (persistence): `model::Clip::volume: f64` (serde default
//   `1.0` via `default_one`); `model::sanitize_project` repairs only
//   non-finite values to `1.0` (finite values are preserved verbatim
//   even outside the editor ranges — see `sanitize_linear_gain`).
//   The native inspector slider narrows the same field to `0..=1`
//   (`crate::inspector::clamp_volume`, non-finite -> `1.0`).
// - Web paint/drag (`ClipGainLine.tsx` + `clip-gain-geometry.ts` +
//   `packages/core/src/audio/automation-edit.ts`): the gain line is
//   NOT a plain horizontal volume line — it is the clip's
//   volume-*automation* curve (implicit flat ends at `clip.volume`
//   when no points exist), painted per segment with point discs,
//   only on audio clips, only when the track's gain line is toggled
//   visible (`gainLineTracks`) and the track is at least 48px tall
//   (`GAIN_LINE_MIN_TRACK_HEIGHT`, `ClipComponent.tsx`), and skipped
//   at `width <= 24`. Its vertical scale is dB-based, NOT linear
//   `gain / 4`: `py(value) = dbToFraction(volumeToDb(value)) *
//   height`, with `volumeToDb` = `20*log10` clamped to
//   `-60..=+12` dB (`GAIN_DB_MIN`/`GAIN_DB_MAX`), `dbToVolume` the
//   inverse (`<= -60` dB is silence `0`, else clamped to the volume
//   ceiling `4` by `clampVolume`, `volume-automation.ts`), unity
//   (0 dB) at `UNITY_FROM_BOTTOM = 0.6` (40% down from the top),
//   linear above 0 dB and logarithmic below (knee 6 dB). Segment
//   drags scale the automation points' dB and commit
//   `audio/addAutomation` (via `clip-gain-edit.ts`); a click adds a
//   point. `AudioClipFade.tsx` itself has no gain line (fade
//   envelope only — `ClipGainLine` is its sibling overlay).
// - Native mirror (this module, before T2708): [`TimelineClip`] had
//   NO volume/gain field and no gain-line paint or drag. T2708 adds
//   the mirror field (`volume`, default `1.0`), the scalar gain-line
//   paint on the web dB scale above, and a vertical drag on the line
//   (the fade-drag machinery). Documented divergences: this slice
//   edits the scalar `clip.volume` (the app.rs STOP-report in the
//   module docs writes it directly), not volume-automation points;
//   it paints on every mirror clip (the mirror carries no
//   audio/video kind, exactly like the T2623 fade grips); and the
//   per-track visibility toggle / 48px track-height gate have no
//   mirror state, so the web's `width <= 24` paint skip is the only
//   gate carried over ([`GAIN_LINE_MIN_WIDTH_PX`]).

/// Smallest clip gain this module writes, in linear volume
/// (T2708): silence. Mirrors the web `clampVolume` floor
/// (`VOLUME_MIN = 0`, `volume-automation.ts`) and
/// [`AutomationLaneKind::Volume`]'s `value_min`.
pub const CLIP_GAIN_MIN: f32 = 0.0;
/// Largest clip gain this module writes, in linear volume (T2708):
/// `+12` dB. Mirrors the web volume ceiling (`VOLUME_MAX = 4`,
/// `clampVolume`) and [`AutomationLaneKind::Volume`]'s `value_max`;
/// note the web dB range tops out at +12 dB (≈3.98), so the painted
/// line for gains in `(3.98, 4.0]` sits at the body's top inset.
pub const CLIP_GAIN_MAX: f32 = 4.0;
/// Rest clip gain (T2708): unity (`1.0` = 0 dB). The
/// [`TimelineClip::new`] default, the serde default
/// ([`default_clip_gain`]), and the non-finite fallback of
/// [`sanitize_clip_gain`] — matching `model::Clip::volume`'s serde
/// default and `model::sanitize_linear_gain`.
pub const CLIP_GAIN_DEFAULT: f32 = 1.0;
/// Bottom of the gain line's dB scale (T2708): silence. Mirrors the
/// web `GAIN_DB_MIN` (`automation-edit.ts`).
pub const GAIN_LINE_DB_MIN: f32 = -60.0;
/// Top of the gain line's dB scale (T2708): `+12` dB (≈3.98 linear;
/// the `4.0` ceiling is +12.04 dB and clamps onto this top). Mirrors
/// the web `GAIN_DB_MAX`.
pub const GAIN_LINE_DB_MAX: f32 = 12.0;
/// Fraction of the clip body height, measured up from the bottom,
/// where unity (0 dB) sits (T2708). Mirrors the web
/// `UNITY_FROM_BOTTOM` (`clip-gain-geometry.ts`).
pub const GAIN_LINE_UNITY_FROM_BOTTOM: f32 = 0.6;
/// Half-height of the gain line's drag hit band, in points (T2708):
/// a press within this distance above/below the painted line grabs
/// the line (the press frame itself is decided by egui hit-testing
/// of [`clip_gain_line_hit_rect`]; [`clip_gain_line_hit_test`] is
/// the pure predicate). The web segment hit stroke is wider
/// (`strokeWidth 10`); this slice's narrower band keeps clip-body
/// move/trim grabs intact away from the line.
pub const GAIN_LINE_HIT_BAND_PX: f32 = 3.0;
/// Inset of the gain line's vertical span inside the clip rect, in
/// points (T2708): the painted line (and the drag's inverse span)
/// maps onto `clip_rect` shrunk by this at top and bottom, so the
/// extreme gains (`0` / `4`) still paint a visible line strictly
/// inside the rect instead of on its border.
pub const GAIN_LINE_INSET_PX: f32 = 1.0;
/// Minimum clip rect width for the gain line to paint / be
/// draggable, in points (T2708): at or below this the line is
/// skipped entirely, mirroring the web gain line's
/// `width <= 24` skip (`ClipGainLine.tsx`).
pub const GAIN_LINE_MIN_WIDTH_PX: f32 = 24.0;
/// dB knee of the gain line's below-unity logarithmic scale
/// (T2708): mirrors the web `KNEE_DB` (`clip-gain-geometry.ts`).
const GAIN_LINE_KNEE_DB: f32 = 6.0;

/// `candidate` clamped into the legal clip-gain range
/// `0.0..=4.0` (T2708): finite values clamp (and `-0.0` normalizes
/// to `0.0`); non-finite values fall back to unity `1.0` — the
/// `model::Clip::volume` load-repair and `crate::inspector` rules,
/// and the same clamp [`AutomationLaneKind::Volume`] applies to
/// lane values. Pure.
pub fn sanitize_clip_gain(candidate: f32) -> f32 {
    if candidate.is_finite() {
        let clamped = candidate.clamp(CLIP_GAIN_MIN, CLIP_GAIN_MAX);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    } else {
        CLIP_GAIN_DEFAULT
    }
}

/// Linear clip gain -> dB on the web gain-line scale (T2708):
/// `20 * log10(gain)`, clamped to
/// [`GAIN_LINE_DB_MIN`]..=[`GAIN_LINE_DB_MAX`]; silence (and any
/// non-positive/non-finite input, via [`sanitize_clip_gain`]) reads
/// as the `-60` dB floor — the web `volumeToDb` rule
/// (`automation-edit.ts`). Pure.
fn clip_gain_volume_to_db(volume: f32) -> f32 {
    let volume = sanitize_clip_gain(volume);
    if volume <= 0.0 {
        GAIN_LINE_DB_MIN
    } else {
        (20.0 * volume.log10()).clamp(GAIN_LINE_DB_MIN, GAIN_LINE_DB_MAX)
    }
}

/// dB -> linear clip gain on the web gain-line scale (T2708): the
/// bottom [`GAIN_LINE_DB_MIN`] is silence `0.0` (not −60 dB audio),
/// anything above is `10^(db/20)` clamped to `0.0..=4.0` — the web
/// `dbToVolume` rule. Pure.
fn clip_gain_db_to_volume(db: f32) -> f32 {
    if !db.is_finite() || db <= GAIN_LINE_DB_MIN {
        0.0
    } else {
        sanitize_clip_gain(10f32.powf(db / 20.0))
    }
}

/// Fraction of the body height from the top (`0.0` = top edge,
/// `1.0` = bottom) for a dB value on the web gain-line scale
/// (T2708): unity (0 dB) at `1 - `[`GAIN_LINE_UNITY_FROM_BOTTOM`],
/// linear above 0 dB up to [`GAIN_LINE_DB_MAX`] at the top,
/// logarithmic below (knee [`GAIN_LINE_KNEE_DB`]) down to
/// [`GAIN_LINE_DB_MIN`] at the bottom — the web `dbToFraction`
/// (`clip-gain-geometry.ts`). Pure.
fn clip_gain_db_to_fraction(db: f32) -> f32 {
    let clamped = if db.is_finite() {
        db.clamp(GAIN_LINE_DB_MIN, GAIN_LINE_DB_MAX)
    } else {
        GAIN_LINE_DB_MIN
    };
    let unity_from_top = 1.0 - GAIN_LINE_UNITY_FROM_BOTTOM;
    if clamped >= 0.0 {
        unity_from_top * (1.0 - clamped / GAIN_LINE_DB_MAX)
    } else {
        let log_span = (1.0 + -GAIN_LINE_DB_MIN / GAIN_LINE_KNEE_DB).ln();
        unity_from_top
            + GAIN_LINE_UNITY_FROM_BOTTOM * ((1.0 + -clamped / GAIN_LINE_KNEE_DB).ln() / log_span)
    }
}

/// Inverse of [`clip_gain_db_to_fraction`] (T2708): the fraction is
/// clamped to `0.0..=1.0` first (a pointer dragged past either body
/// edge saturates at the scale's ends) — the web `fractionToDb`.
/// Pure.
fn clip_gain_fraction_to_db(fraction: f32) -> f32 {
    if !fraction.is_finite() {
        return GAIN_LINE_DB_MIN;
    }
    let fraction = fraction.clamp(0.0, 1.0);
    let unity_from_top = 1.0 - GAIN_LINE_UNITY_FROM_BOTTOM;
    if fraction >= 1.0 {
        // Exact floor (the exp/ln round-trip could land a hair
        // above −60 dB in `f32`, which would read as ~0.001 gain
        // instead of silence).
        return GAIN_LINE_DB_MIN;
    }
    if fraction <= unity_from_top {
        GAIN_LINE_DB_MAX * (1.0 - fraction / unity_from_top)
    } else {
        let log_span = (1.0 + -GAIN_LINE_DB_MIN / GAIN_LINE_KNEE_DB).ln();
        let below = (fraction - unity_from_top) / GAIN_LINE_UNITY_FROM_BOTTOM;
        -GAIN_LINE_KNEE_DB * ((below * log_span).exp() - 1.0)
    }
}

/// Vertical span of the gain line inside a clip body: `(top_y,
/// bottom_y)` in painted points (see [`clip_gain_body_span`]).
type GainLineBodySpan = (f32, f32);

/// The gain line's vertical span inside `clip_rect` (T2708):
/// `(top_y, bottom_y)` = the rect shrunk by
/// [`GAIN_LINE_INSET_PX`] at both ends, so the extreme line
/// positions stay visibly inside the clip. `None` when the rect is
/// non-finite, inverted/empty, at or below
/// [`GAIN_LINE_MIN_WIDTH_PX`] wide, or too short to hold the inset
/// span. Pure.
fn clip_gain_body_span(clip_rect: Rect) -> Option<GainLineBodySpan> {
    if !clip_rect.min.x.is_finite()
        || !clip_rect.min.y.is_finite()
        || !clip_rect.max.x.is_finite()
        || !clip_rect.max.y.is_finite()
        || clip_rect.width() <= GAIN_LINE_MIN_WIDTH_PX
    {
        return None;
    }
    let top_y = clip_rect.min.y + GAIN_LINE_INSET_PX;
    let bottom_y = clip_rect.max.y - GAIN_LINE_INSET_PX;
    if bottom_y <= top_y {
        None
    } else {
        Some((top_y, bottom_y))
    }
}

/// Painted y of the gain line for `volume` inside a clip at
/// `clip_rect` (T2708): the web dB scale of
/// [`clip_gain_db_to_fraction`] mapped over the inset body span
/// ([`clip_gain_body_span`]) — unity `1.0` at 40% down the body,
/// `4.0` at the top inset, `0.0` at the bottom inset. `volume` is
/// sanitized first ([`sanitize_clip_gain`]). `None` on the
/// [`clip_gain_body_span`] rejects. Pure.
pub fn clip_gain_line_y(clip_rect: Rect, volume: f32) -> Option<f32> {
    let (top_y, bottom_y) = clip_gain_body_span(clip_rect)?;
    let fraction = clip_gain_db_to_fraction(clip_gain_volume_to_db(volume));
    Some(top_y + fraction * (bottom_y - top_y))
}

/// Painted gain-line segment for a clip at `clip_rect` with
/// `volume` (T2708): the two endpoints of the horizontal line
/// across the full rect width at [`clip_gain_line_y`], ready for
/// `Painter::line_segment`. Empty exactly when
/// [`clip_gain_line_y`] is `None` (the web likewise paints no gain
/// line on too-narrow clips). Pure.
pub fn clip_gain_line_points(clip_rect: Rect, volume: f32) -> Vec<Pos2> {
    match clip_gain_line_y(clip_rect, volume) {
        Some(y) => vec![Pos2::new(clip_rect.min.x, y), Pos2::new(clip_rect.max.x, y)],
        None => Vec::new(),
    }
}

/// Clip gain at pointer y `pointer_y` inside a clip at `clip_rect`
/// (T2708 — the pure drag-state → intent math): the inverse of
/// [`clip_gain_line_y`] over the same inset body span (pointer y
/// outside the span saturates at the scale ends — bottom `0.0`,
/// top ≈3.98 at +12 dB), so a vertical drag of the line is the
/// exact inverse of the paint. `None` on the
/// [`clip_gain_body_span`] rejects or a non-finite `pointer_y`.
/// Pure.
pub fn clip_gain_at_y(clip_rect: Rect, pointer_y: f32) -> Option<f32> {
    let (top_y, bottom_y) = clip_gain_body_span(clip_rect)?;
    if !pointer_y.is_finite() {
        return None;
    }
    let fraction = (pointer_y - top_y) / (bottom_y - top_y);
    Some(clip_gain_db_to_volume(clip_gain_fraction_to_db(fraction)))
}

/// Whether `pos` grabs the gain line of a clip at `clip_rect` with
/// `volume` (T2708): inside the rect's x span (both bounds
/// inclusive, mirroring [`fade_handle_hit_test`]) and within
/// ±[`GAIN_LINE_HIT_BAND_PX`] of the painted line y. `false` on
/// the [`clip_gain_line_y`] rejects (too narrow/short/non-finite)
/// or a non-finite `pos`. Pure.
pub fn clip_gain_line_hit_test(clip_rect: Rect, volume: f32, pos: Pos2) -> bool {
    if !pos.x.is_finite() || !pos.y.is_finite() {
        return false;
    }
    let Some(line_y) = clip_gain_line_y(clip_rect, volume) else {
        return false;
    };
    pos.x >= clip_rect.min.x
        && pos.x <= clip_rect.max.x
        && (pos.y - line_y).abs() <= GAIN_LINE_HIT_BAND_PX
}

/// Drag hit rect of the gain line (T2708): the full clip width by
/// the ±[`GAIN_LINE_HIT_BAND_PX`] band around the painted line at
/// `volume` (unclipped — the widget gutters it like the other
/// handle rects). `None` exactly when [`clip_gain_line_y`] is
/// `None`. Pure.
pub fn clip_gain_line_hit_rect(clip_rect: Rect, volume: f32) -> Option<Rect> {
    let line_y = clip_gain_line_y(clip_rect, volume)?;
    Some(Rect::from_min_max(
        Pos2::new(clip_rect.min.x, line_y - GAIN_LINE_HIT_BAND_PX),
        Pos2::new(clip_rect.max.x, line_y + GAIN_LINE_HIT_BAND_PX),
    ))
}

/// Hover tooltip for the gain line (T2708): what the vertical drag
/// does. Pure.
pub fn clip_gain_tooltip() -> &'static str {
    "Clip gain — drag to adjust volume"
}

/// The [`ClipGainChanged`] intent a gain-line drag currently points
/// at (T2708): the drag's snapshotted identity plus its preview
/// gain. Used for both the live preview and the release report so
/// the two can never disagree about which clip a gain edit belongs
/// to.
fn gain_change_from_drag(drag: &GainDrag) -> ClipGainChanged {
    ClipGainChanged {
        clip_index: drag.clip_index,
        track: drag.track,
        new_volume: drag.preview_volume,
    }
}

// ---------------------------------------------------------------------------
// Track automation lanes (T2635, MIGRATION 3.4.12 remainder; pure
// helpers, unit-tested below)
// ---------------------------------------------------------------------------
//
// Audit (T2635): the carriers existed, the timeline lane did not.
// - Model (persistence): `model::Track::automation:
//   Option<model::TrackAutomation>` `{volume, pan}` lanes of
//   `model::AutomationPoint {time, value}` (`f64`, timeline
//   seconds), plus `Track::automation_mode`. Volume values are
//   absolute *linear* gains nominally `0..=4` (rest `1.0`,
//   *replacing* the rack fader while playing); pan values are
//   `-1..=1` (rest `0.0`). Per-clip equivalents
//   (`model::Clip::automation`) are out of scope here (track
//   lanes only).
// - Mixer (`crate::mixer`): its own *distinct* volume-only lane
//   types (`mixer::AutomationPoint {time_sec, value_db}` dB
//   *offsets* added to the fader, rest `0` dB;
//   `mixer::TrackAutomation` per *audio-only mixer row*) with
//   `sample_automation` / `add_automation_point` /
//   `remove_automation_point` / `effective_gain_db_at`, conversions
//   to/from model volume points (T1687), and a working list editor
//   (`render_automation_lane` behind the mixer panel's per-row
//   "Automation" toggle). But `mixer_state_*_from_tracks` leaves
//   those lanes empty and `apply_*` never reads/writes
//   `Track.automation`: mixer automation is state-only today, and
//   pan / `automation_mode` are unbridged.
// - Timeline (this module, before T2635): no lane paint, no
//   points, no hit/drag — `automation` appeared only in an
//   unrelated comment and a test fixture.
// - Export/mixdown: neither applies lanes today (`audio_mixdown`
//   documents clip/track automation lanes as explicitly not read;
//   `export` delegates its audio mapping to that extractor and
//   lists automation among the not-applied deviations).
//
// This section is the timeline-local half of 3.4.12's remainder:
// the expandable lane strip ([`automation_lane_rect`], overlaid at
// the bottom of the track row so rows keep their uniform
// [`TRACK_HEIGHT`] pitch — the web inserts lane rows, a documented
// divergence), volume+pan line/point paint geometry, and
// drag/add/delete hit+clamp math feeding the outcome intents
// ([`AutomationPointChanged`] / [`AutomationPointRemoved`]).
// Values use the *model* semantics above, narrowed to `f32` at
// this boundary. Writing intents back onto model points and
// refreshing the mixer lanes is the caller's apply step (app.rs,
// not wired yet — see [`TimelineState::automation_lanes`]).

/// Height of the automation lane strip inside a track row, in
/// points (T2635): the strip sits at the row's bottom edge (see
/// [`automation_lane_rect`]), inside the clip inset, so lanes
/// overlay clips without changing the uniform [`TRACK_HEIGHT`]
/// row pitch.
pub const AUTOMATION_LANE_HEIGHT_PX: f32 = 16.0;

/// Painted radius of one automation point disc, in points (T2635).
pub const AUTOMATION_POINT_RADIUS_PX: f32 = 4.0;

/// Pointer distance (px) within which a press grabs an automation
/// point instead of adding/missing (T2635): the hit disc
/// [`automation_point_hit_test`] accepts, inclusive, a little
/// larger than the painted disc so points are grabbable without
/// pixel-hunting.
pub const AUTOMATION_POINT_HIT_RADIUS_PX: f32 = 7.0;

/// Smallest time gap kept between neighbouring automation points,
/// in seconds (T2635): sanitizing collapses points this close
/// together (last one wins), mirroring
/// `crate::mixer::AUTOMATION_POINT_EPS_SEC` (the web lanes'
/// `LANE_POINT_GAP`) in this module's `f32` seconds.
pub const AUTOMATION_POINT_EPS_SEC: f32 = 1e-3;

/// Which lane of a track's [`TimelineAutomationLane`]s (T2635):
/// the model's `TrackAutomation.volume` / `.pan` lanes in this
/// module's `f32` timeline terms. Value ranges are the model
/// semantics: volume is an absolute *linear* gain `0..=4` (rest
/// `1.0`, unity), pan is `-1..=1` (rest `0.0`, centre).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationLaneKind {
    /// Absolute linear volume lane (model rest `1.0`).
    Volume,
    /// Pan lane (model rest `0.0` = centre).
    Pan,
}

impl AutomationLaneKind {
    /// Every lane kind, in painting/interaction order.
    pub const ALL: [AutomationLaneKind; 2] = [AutomationLaneKind::Volume, AutomationLaneKind::Pan];

    /// Stable small index for egui widget ids (`Volume` 0, `Pan` 1).
    pub fn index(self) -> usize {
        match self {
            Self::Volume => 0,
            Self::Pan => 1,
        }
    }

    /// Short painted label: `"Volume"` / `"Pan"`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Volume => "Volume",
            Self::Pan => "Pan",
        }
    }

    /// Smallest lane value: `0.0` (silence) for volume, `-1.0`
    /// (fully left) for pan. Pure.
    pub fn value_min(self) -> f32 {
        match self {
            Self::Volume => 0.0,
            Self::Pan => -1.0,
        }
    }

    /// Largest lane value: `4.0` for volume (the model's
    /// documented `0..=4` gain range), `1.0` (fully right) for
    /// pan. Pure.
    pub fn value_max(self) -> f32 {
        match self {
            Self::Volume => 4.0,
            Self::Pan => 1.0,
        }
    }

    /// Rest value an empty/underrun lane reads as: `1.0` (unity)
    /// for volume, `0.0` (centre) for pan. Pure.
    pub fn rest_value(self) -> f32 {
        match self {
            Self::Volume => 1.0,
            Self::Pan => 0.0,
        }
    }

    /// Clamp `value` into this kind's `[value_min, value_max]`
    /// (T2635): non-finite input falls back to the rest value and
    /// `-0.0` is normalised to `0.0`, mirroring
    /// `crate::mixer::clamp_gain_db` / `clamp_pan`. Pure.
    pub fn clamp_value(self, value: f32) -> f32 {
        if value.is_finite() {
            let clamped = value.clamp(self.value_min(), self.value_max());
            if clamped == 0.0 {
                0.0
            } else {
                clamped
            }
        } else {
            self.rest_value()
        }
    }
}

/// One point of a timeline automation lane (T2635): at
/// `time_sec` (timeline seconds) the lane holds `value` in the
/// lane kind's model semantics (see [`AutomationLaneKind`]).
/// Well-formed points have a finite `time_sec >= 0.0` and a finite
/// `value` within the kind range; the paint/hit helpers tolerate
/// dirty points by sanitizing copies (see
/// [`sanitized_timeline_automation_points`]), so a struct-literal
/// point may be stored verbatim, exactly like
/// [`TimelineClip::keyframe_secs`]. Distinct from
/// `model::AutomationPoint` (`f64` + `extra`) and from
/// `crate::mixer::AutomationPoint` (dB offsets): this is the
/// `f32` timeline-boundary narrowing of the model point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimelineAutomationPoint {
    /// Timeline position in seconds (expected finite, `>= 0.0`).
    pub time_sec: f32,
    /// Lane value in the kind's semantics (expected finite,
    /// within the kind range; clamped by the helpers).
    pub value: f32,
}

impl TimelineAutomationPoint {
    /// A sanitized point (T2635): `time_sec` via
    /// `sanitize_non_negative` (negative/non-finite -> `0.0`),
    /// `value` via [`AutomationLaneKind::clamp_value`]. For
    /// chaining off a lane (`lane.points.push(
    /// TimelineAutomationPoint::new(..))`-style construction);
    /// points assigned as struct literals are clamped on read
    /// instead.
    pub fn new(time_sec: f32, value: f32, kind: AutomationLaneKind) -> Self {
        Self {
            time_sec: sanitize_non_negative(time_sec),
            value: kind.clamp_value(value),
        }
    }
}

/// One track's automation lane as fed to the timeline (T2635):
/// `points` for `kind` on `track` (a model track index — the
/// timeline row numbering, see [`TimelineClip::track`]). Points
/// are stored verbatim (unsorted/dirty tolerated); painting and
/// hit-testing work on the sanitized copy from
/// [`sanitized_timeline_automation_points`] (see
/// [`Self::sanitized_points`]).
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineAutomationLane {
    /// Track row this lane belongs to (model track index).
    pub track: usize,
    /// Which lane (`Volume`/`Pan`) this is.
    pub kind: AutomationLaneKind,
    /// Lane points, stored verbatim.
    pub points: Vec<TimelineAutomationPoint>,
}

impl TimelineAutomationLane {
    /// An empty lane (rest line only when painted) for
    /// `track`/`kind`.
    pub fn new(track: usize, kind: AutomationLaneKind) -> Self {
        Self {
            track,
            kind,
            points: Vec::new(),
        }
    }

    /// A lane from `points`, stored verbatim (see the type
    /// docs); use [`Self::sanitized_points`] for the cleaned
    /// view.
    pub fn with_points(
        track: usize,
        kind: AutomationLaneKind,
        points: Vec<TimelineAutomationPoint>,
    ) -> Self {
        Self {
            track,
            kind,
            points,
        }
    }

    /// Sanitized copy of this lane's points (see
    /// [`sanitized_timeline_automation_points`]).
    pub fn sanitized_points(&self) -> Vec<TimelineAutomationPoint> {
        sanitized_timeline_automation_points(self.kind, &self.points)
    }
}

/// A sanitized copy of automation `points` for `kind` (T2635):
/// points with a non-finite or negative `time_sec` or a
/// non-finite `value` are dropped, `-0.0` times are normalised to
/// `0.0`, finite values are clamped via
/// [`AutomationLaneKind::clamp_value`], the rest are sorted
/// ascending by time, and points within
/// [`AUTOMATION_POINT_EPS_SEC`] of the previous kept point are
/// collapsed keeping the *last* (so the result is strictly more
/// than the epsilon apart) — the timeline-`f32` mirror of the
/// mixer lanes' sanitize rule. Pure and non-mutating; a
/// well-formed lane is unchanged (as a fresh vec).
pub fn sanitized_timeline_automation_points(
    kind: AutomationLaneKind,
    points: &[TimelineAutomationPoint],
) -> Vec<TimelineAutomationPoint> {
    let mut kept: Vec<TimelineAutomationPoint> = points
        .iter()
        .filter(|point| {
            point.time_sec.is_finite() && point.time_sec >= 0.0 && point.value.is_finite()
        })
        .map(|point| TimelineAutomationPoint {
            time_sec: if point.time_sec == 0.0 {
                0.0
            } else {
                point.time_sec
            },
            value: kind.clamp_value(point.value),
        })
        .collect();
    kept.sort_by(|left, right| left.time_sec.total_cmp(&right.time_sec));
    let mut out: Vec<TimelineAutomationPoint> = Vec::with_capacity(kept.len());
    for point in kept {
        match out.last_mut() {
            Some(last) if point.time_sec - last.time_sec <= AUTOMATION_POINT_EPS_SEC => {
                *last = point;
            }
            _ => out.push(point),
        }
    }
    out
}

/// The first lane in `lanes` for `(track, kind)` (T2635), or
/// `None` — mirroring `MixerState::automation_for`'s
/// first-entry-wins read (hand-built duplicates resolve to the
/// first). Pure.
pub fn automation_lane_for<'a>(
    lanes: &'a [TimelineAutomationLane],
    track: usize,
    kind: AutomationLaneKind,
) -> Option<&'a TimelineAutomationLane> {
    lanes
        .iter()
        .find(|lane| lane.track == track && lane.kind == kind)
}

/// Convert model tracks to timeline automation lanes (T2635):
/// for each track (its slice index is the timeline track row,
/// the numbering [`TimelineClip::track`] uses) with
/// `track.automation`, a `Some(volume)` lane becomes a
/// [`AutomationLaneKind::Volume`] lane and a `Some(pan)` lane a
/// [`AutomationLaneKind::Pan`] lane, points narrowed verbatim
/// `f64 -> f32` (`time`/`value` fields; point `extra` and
/// `automation_mode` are not carried — painting sanitizes, see
/// [`sanitized_timeline_automation_points`]). A `Some(empty)`
/// model lane yields a point-less timeline lane (paints the rest
/// line when expanded; a lane click can seed its first point);
/// an absent `automation`/lane yields nothing. Pure.
pub fn automation_lanes_from_model_tracks(
    tracks: &[crate::model::Track],
) -> Vec<TimelineAutomationLane> {
    let mut lanes = Vec::new();
    for (track, model_track) in tracks.iter().enumerate() {
        let Some(automation) = &model_track.automation else {
            continue;
        };
        if let Some(volume) = &automation.volume {
            lanes.push(TimelineAutomationLane {
                track,
                kind: AutomationLaneKind::Volume,
                points: volume
                    .iter()
                    .map(|point| TimelineAutomationPoint {
                        time_sec: point.time as f32,
                        value: point.value as f32,
                    })
                    .collect(),
            });
        }
        if let Some(pan) = &automation.pan {
            lanes.push(TimelineAutomationLane {
                track,
                kind: AutomationLaneKind::Pan,
                points: pan
                    .iter()
                    .map(|point| TimelineAutomationPoint {
                        time_sec: point.time as f32,
                        value: point.value as f32,
                    })
                    .collect(),
            });
        }
    }
    lanes
}

/// Whether `rect` is a usable automation-lane paint/hit rect
/// (T2635): finite corners and positive width/height. Private
/// shared guard for the geometry helpers below. Pure.
fn automation_rect_is_valid(rect: Rect) -> bool {
    rect.min.x.is_finite()
        && rect.min.y.is_finite()
        && rect.max.x.is_finite()
        && rect.max.y.is_finite()
        && rect.width() > 0.0
        && rect.height() > 0.0
}

/// Paint rect for `track`'s automation lane strip (T2635): the
/// bottom [`AUTOMATION_LANE_HEIGHT_PX`] of the track row (2px
/// above the row bottom, inside the clip inset), from time zero
/// (`origin_x`) to the canvas right edge, intersected with
/// `canvas` (the widget canvas rect) — a strip hanging past
/// either canvas edge is clipped to it. Pure.
///
/// `None` — the lane paints/interacts nothing — when any
/// geometry input is non-finite or the clipped rect has no
/// positive area. The `track` row itself is not range-checked
/// here (this helper knows no row count); the widget skips lanes
/// on tracks at/past the painted rows.
pub fn automation_lane_rect(
    track: usize,
    origin_x: f32,
    canvas_min_y: f32,
    canvas: Rect,
) -> Option<Rect> {
    if !origin_x.is_finite()
        || !canvas_min_y.is_finite()
        || !canvas.min.x.is_finite()
        || !canvas.min.y.is_finite()
        || !canvas.max.x.is_finite()
        || !canvas.max.y.is_finite()
    {
        return None;
    }
    let row_top = track_row_top_y(canvas_min_y, track);
    if !row_top.is_finite() {
        return None;
    }
    let bottom = row_top + TRACK_HEIGHT - 2.0;
    let rect = Rect::from_min_max(
        Pos2::new(origin_x, bottom - AUTOMATION_LANE_HEIGHT_PX),
        Pos2::new(canvas.max.x, bottom),
    );
    let clipped = rect.intersect(canvas);
    if !automation_rect_is_valid(clipped) {
        return None;
    }
    Some(clipped)
}

/// Screen y of `value` inside `lane_rect` for `kind` (T2635):
/// the kind range maps linearly across the strip height —
/// `value_max` at the top edge, `value_min` at the bottom — with
/// `value` clamped via [`AutomationLaneKind::clamp_value`] first
/// (so an out-of-range or non-finite value paints at the nearer
/// edge / the rest position instead of overflowing the strip).
/// An invalid rect (see the private validity guard) reads as the
/// rect's centre y. Pure; exact inverse of
/// [`automation_value_at_y`] on valid inputs.
pub fn automation_y_at_value(value: f32, lane_rect: Rect, kind: AutomationLaneKind) -> f32 {
    if !automation_rect_is_valid(lane_rect) {
        return lane_rect.center().y;
    }
    let clamped = kind.clamp_value(value);
    let range = kind.value_max() - kind.value_min();
    if !(range > 0.0) {
        return lane_rect.center().y;
    }
    let progress = (clamped - kind.value_min()) / range;
    lane_rect.max.y - progress * lane_rect.height()
}

/// Lane value at screen y `y` inside `lane_rect` for `kind`
/// (T2635): the inverse of [`automation_y_at_value`] — the y is
/// clamped into the strip (above the top reads `value_max`,
/// below the bottom `value_min`), and a non-finite `y` or an
/// invalid rect reads as the kind's rest value. Pure.
pub fn automation_value_at_y(y: f32, lane_rect: Rect, kind: AutomationLaneKind) -> f32 {
    if !y.is_finite() || !automation_rect_is_valid(lane_rect) {
        return kind.rest_value();
    }
    let range = kind.value_max() - kind.value_min();
    if !(range > 0.0) {
        return kind.rest_value();
    }
    let progress = ((lane_rect.max.y - y) / lane_rect.height()).clamp(0.0, 1.0);
    kind.clamp_value(kind.value_min() + progress * range)
}

/// Screen position of one automation `point` (T2635): x via
/// [`x_at_sec`] at `origin_x`/`px_per_sec`, y via
/// [`automation_y_at_value`] (so a finite out-of-range value
/// clamps into the strip). `None` — the point paints/hits
/// nothing — for a non-finite/negative point time, a non-finite
/// value, an invalid zoom or origin, or an invalid lane rect.
/// Pure.
pub fn automation_point_pos(
    point: TimelineAutomationPoint,
    lane_rect: Rect,
    origin_x: f32,
    px_per_sec: f32,
    kind: AutomationLaneKind,
) -> Option<Pos2> {
    if !px_per_sec_is_valid(px_per_sec)
        || !origin_x.is_finite()
        || !point.time_sec.is_finite()
        || point.time_sec < 0.0
        || !point.value.is_finite()
        || !automation_rect_is_valid(lane_rect)
    {
        return None;
    }
    Some(Pos2::new(
        x_at_sec(point.time_sec, origin_x, px_per_sec),
        automation_y_at_value(point.value, lane_rect, kind),
    ))
}

/// Polyline points painting `points`' lane line inside
/// `lane_rect` (T2635): the sanitized points (see
/// [`sanitized_timeline_automation_points`]) in time order, with
/// the first/last values *held* to the strip's left/right edges
/// (the ends-held sampling rule of
/// `crate::mixer::sample_automation`: before the first point the
/// lane reads its value, likewise after the last). An empty
/// (sanitized) lane paints the rest line across the strip at
/// [`AutomationLaneKind::rest_value`]. An invalid zoom, origin,
/// or rect yields an empty vec (nothing paints). Pure.
pub fn automation_lane_line_points(
    points: &[TimelineAutomationPoint],
    lane_rect: Rect,
    origin_x: f32,
    px_per_sec: f32,
    kind: AutomationLaneKind,
) -> Vec<Pos2> {
    if !px_per_sec_is_valid(px_per_sec)
        || !origin_x.is_finite()
        || !automation_rect_is_valid(lane_rect)
    {
        return Vec::new();
    }
    let sanitized = sanitized_timeline_automation_points(kind, points);
    if sanitized.is_empty() {
        let rest_y = automation_y_at_value(kind.rest_value(), lane_rect, kind);
        return vec![
            Pos2::new(lane_rect.min.x, rest_y),
            Pos2::new(lane_rect.max.x, rest_y),
        ];
    }
    let mut line = Vec::with_capacity(sanitized.len() + 2);
    line.push(Pos2::new(
        lane_rect.min.x,
        automation_y_at_value(sanitized[0].value, lane_rect, kind),
    ));
    for point in &sanitized {
        line.push(Pos2::new(
            x_at_sec(point.time_sec, origin_x, px_per_sec),
            automation_y_at_value(point.value, lane_rect, kind),
        ));
    }
    let last = sanitized[sanitized.len() - 1];
    line.push(Pos2::new(
        lane_rect.max.x,
        automation_y_at_value(last.value, lane_rect, kind),
    ));
    line
}

/// Index of the automation point under pointer `pos` (T2635):
/// the nearest sanitized point (see
/// [`sanitized_timeline_automation_points`] — the returned index
/// is into that sanitized order, which is also the order drags
/// snapshot, see [`AutomationPointDrag`]) whose centre is within
/// [`AUTOMATION_POINT_HIT_RADIUS_PX`] of `pos` (Euclidean,
/// inclusive; ties resolve to the later point, mirroring
/// `crate::mixer::remove_automation_point`). `None` when no
/// point is within the radius or any geometry input
/// (pointer/origin/zoom/rect) is invalid. Pure.
pub fn automation_point_hit_test(
    points: &[TimelineAutomationPoint],
    lane_rect: Rect,
    origin_x: f32,
    px_per_sec: f32,
    kind: AutomationLaneKind,
    pos: Pos2,
) -> Option<usize> {
    if !pos.x.is_finite()
        || !pos.y.is_finite()
        || !px_per_sec_is_valid(px_per_sec)
        || !origin_x.is_finite()
        || !automation_rect_is_valid(lane_rect)
    {
        return None;
    }
    let sanitized = sanitized_timeline_automation_points(kind, points);
    let radius_sq = AUTOMATION_POINT_HIT_RADIUS_PX * AUTOMATION_POINT_HIT_RADIUS_PX;
    let mut best: Option<(usize, f32)> = None;
    for (index, point) in sanitized.iter().enumerate() {
        let Some(center) = automation_point_pos(*point, lane_rect, origin_x, px_per_sec, kind)
        else {
            continue;
        };
        let dx = pos.x - center.x;
        let dy = pos.y - center.y;
        let dist_sq = dx * dx + dy * dy;
        if dist_sq <= radius_sq && best.is_none_or(|(_, best_sq)| dist_sq <= best_sq) {
            best = Some((index, dist_sq));
        }
    }
    best.map(|(index, _)| index)
}

/// Sanitized `points` with the point at sanitized-index
/// `point_index` replaced by `preview` (T2635) — the paint-time
/// lane while that point is being dragged (its line/points then
/// follow the drag without mutating the caller's lane). The
/// replacement is re-sanitized (clamped/sorted/collapsed), so a
/// preview dragged onto a neighbour collapses onto it exactly as
/// a stored lane would; an out-of-range `point_index` returns the
/// sanitized lane unchanged. Pure.
pub fn automation_points_with_preview(
    points: &[TimelineAutomationPoint],
    kind: AutomationLaneKind,
    point_index: usize,
    preview: TimelineAutomationPoint,
) -> Vec<TimelineAutomationPoint> {
    let mut sanitized = sanitized_timeline_automation_points(kind, points);
    if let Some(slot) = sanitized.get_mut(point_index) {
        *slot = preview;
    }
    sanitized_timeline_automation_points(kind, &sanitized)
}

/// The automation point a pointer at `pos` would create/drag to
/// (T2635 — the pure drag-state → intent math): time via
/// [`seek_from_x`] at `origin_x`/`px_per_sec` (clamped to
/// `duration_sec` when finite/positive, unbounded when `0.0`),
/// value via [`automation_value_at_y`] (clamped into the strip
/// and the kind range). The pointer need not be inside
/// `lane_rect`: a drag that leaves the strip clamps to its
/// edges rather than freezing, and a time left of the origin
/// clamps to `0.0`. `None` only for non-finite
/// pointer/origin/rect inputs or an invalid zoom. Pure.
pub fn automation_point_at_pointer(
    pos: Pos2,
    lane_rect: Rect,
    origin_x: f32,
    px_per_sec: f32,
    kind: AutomationLaneKind,
    duration_sec: f32,
) -> Option<TimelineAutomationPoint> {
    if !pos.x.is_finite()
        || !pos.y.is_finite()
        || !origin_x.is_finite()
        || !px_per_sec_is_valid(px_per_sec)
        || !automation_rect_is_valid(lane_rect)
    {
        return None;
    }
    Some(TimelineAutomationPoint {
        time_sec: seek_from_x(pos.x, origin_x, px_per_sec, duration_sec),
        value: automation_value_at_y(pos.y, lane_rect, kind),
    })
}

/// Whether a lane-point click deletes the point (T2635): an
/// `Alt`-click (`alt_clicked` — Alt held on a *click*, so an
/// Alt-press that merely starts can still be released into the
/// delete) or a right-click (`secondary_clicked`) on the point.
/// Pure decision point for the widget's delete gestures; the
/// caller (widget) still gates on the hit test and track lock.
pub fn automation_delete_gesture(alt_clicked: bool, secondary_clicked: bool) -> bool {
    alt_clicked || secondary_clicked
}

/// Line colour of a painted automation lane (T2635): amber for
/// volume (the transition-span amber family, [`transition_span_edge_color`]),
/// sky for pan (the peer-playhead palette's first hue) — distinct
/// from each other and from the playhead red. Pure.
pub fn automation_lane_line_color(kind: AutomationLaneKind) -> Color32 {
    match kind {
        AutomationLaneKind::Volume => Color32::from_rgb(245, 197, 66),
        AutomationLaneKind::Pan => Color32::from_rgb(80, 180, 255),
    }
}

/// Fill colour of a painted automation lane strip (T2635):
/// translucent black over the clips/row so the lane line and
/// points read on any clip colour. Pure.
pub fn automation_lane_fill_color() -> Color32 {
    Color32::from_rgba_unmultiplied(0, 0, 0, 80)
}

/// The [`AutomationPointChanged`] intent a point drag currently
/// points at (T2635): the drag's snapshotted identity plus its
/// preview point (`previous` = the grabbed point). Used for both
/// the live preview and the release report so the two can never
/// disagree about which point an edit belongs to.
fn automation_point_changed_from_drag(
    drag: &AutomationPointDrag,
) -> AutomationPointChanged {
    AutomationPointChanged {
        track: drag.track,
        kind: drag.kind,
        previous: Some(drag.original),
        current: drag.preview,
    }
}

// ---------------------------------------------------------------------------
// Peer playheads on the timeline (T2383; struct/flag form T2581; pure
// helpers, unit-tested below)
// ---------------------------------------------------------------------------

/// One remote collaborator's playhead as fed to
/// [`TimelineState::peer_playheads`] (T2581, struct form of the T2383
/// `(name, sec)` pairs): the peer's timeline position, their paint
/// colour when the caller knows one, and their display label.
///
/// Shape mirrors what collab presence actually carries today:
/// presence identity is a sanitized *name* (there is no per-peer id
/// — `collab::Participant` is `{ name, color: #rrggbb hex, is_self }`
/// and the smoothed playhead map is keyed by that name), so `label`
/// is the peer name and doubles as the colour-hash input, while
/// `color_rgb` is the presence hex colour widened to RGB when the
/// caller joined it, or `None` (the [`PeerPlayhead::new`] default)
/// for the deterministic hash fallback. Times are `f64` seconds
/// (the collab convention at this boundary, converted by
/// [`peer_playhead_x`]); stored verbatim, sanitized at paint.
#[derive(Debug, Clone, PartialEq)]
pub struct PeerPlayhead {
    /// Peer playhead position on the timeline, in seconds.
    pub time_sec: f64,
    /// Explicit paint colour as `[r, g, b]`, or `None` to fall back
    /// to the deterministic label hash ([`peer_playhead_color`],
    /// see [`PeerPlayhead::paint_color`]).
    pub color_rgb: Option<[u8; 3]>,
    /// Peer display name (the collab/presence name). Painted as a
    /// truncated flag at the top of the line when non-empty (see
    /// [`peer_playhead_flag_text`]); an empty label paints only the
    /// line + triangle, coloured by the empty-name hash.
    pub label: String,
}

impl PeerPlayhead {
    /// A peer playhead with no explicit colour (hash fallback at
    /// paint, see [`Self::paint_color`]): `PeerPlayhead::new(sec,
    /// name)`.
    pub fn new(time_sec: f64, label: impl Into<String>) -> Self {
        Self {
            time_sec,
            color_rgb: None,
            label: label.into(),
        }
    }

    /// A peer playhead with an explicit RGB paint colour (e.g. a
    /// presence `#rrggbb` colour widened to channels): wins over
    /// the label hash at paint (see [`Self::paint_color`]).
    pub fn with_color_rgb(
        time_sec: f64,
        color_rgb: [u8; 3],
        label: impl Into<String>,
    ) -> Self {
        Self {
            time_sec,
            color_rgb: Some(color_rgb),
            label: label.into(),
        }
    }

    /// A peer playhead with an explicit egui paint colour, stored
    /// as its `[r, g, b]` channels (alpha dropped — peer lines
    /// paint opaque, like the local playhead).
    pub fn with_color(time_sec: f64, color: Color32, label: impl Into<String>) -> Self {
        Self::with_color_rgb(time_sec, [color.r(), color.g(), color.b()], label)
    }

    /// Paint colour for this peer's line/triangle/flag (T2581): the
    /// explicit [`Self::color_rgb`] when set, else the
    /// deterministic label hash ([`peer_playhead_color`] over
    /// [`Self::label`]). Both branches stay distinct from the
    /// local playhead red unless the caller explicitly feeds that
    /// red. Pure.
    pub fn paint_color(&self) -> Color32 {
        match self.color_rgb {
            Some([r, g, b]) => Color32::from_rgb(r, g, b),
            None => peer_playhead_color(&self.label),
        }
    }

    /// Flag text painted at the top of this peer's line (T2581):
    /// [`peer_playhead_flag_text`] over [`Self::label`] with
    /// `avail_width_px` px of canvas left from the flag's x.
    /// Empty when the label is empty or nothing fits. Pure.
    pub fn flag_text(&self, avail_width_px: f32) -> String {
        peer_playhead_flag_text(&self.label, avail_width_px)
    }
}

/// Collab snapshot pair `(name, current_sec)` -> [`PeerPlayhead`]
/// with the hash-fallback colour (T2581): the conversion behind
/// [`TimelineState::feed_peer_playhead_snapshot`], so a caller can
/// also map a `Vec<(String, f64)>` snapshot by hand.
impl From<(String, f64)> for PeerPlayhead {
    fn from((label, time_sec): (String, f64)) -> Self {
        Self::new(time_sec, label)
    }
}

/// Borrowed-name variant of `From<(String, f64)> for PeerPlayhead`
/// (T2581).
impl From<(&str, f64)> for PeerPlayhead {
    fn from((label, time_sec): (&str, f64)) -> Self {
        Self::new(time_sec, label)
    }
}

/// Deterministic paint palette for remote peers' playheads (T2383):
/// six hues chosen to read on the dark canvas/ruler and to stay
/// distinct from the local playhead red (`255, 64, 64`) and the
/// transition-span amber ([`transition_span_edge_color`]). Indexed
/// by [`peer_color_index`]; the index is stable for a given name
/// across frames/runs (a pure name hash, no per-session salt), so a
/// peer keeps their colour for the whole session. `#38BDF8` sky,
/// `#34D399` emerald, `#A78BFA` violet, `#FB923C` orange, `#F472B6`
/// pink, `#A3E635` lime.
pub const PEER_PLAYHEAD_COLORS: [Color32; 6] = [
    Color32::from_rgb(56, 189, 248),
    Color32::from_rgb(52, 211, 153),
    Color32::from_rgb(167, 139, 250),
    Color32::from_rgb(251, 146, 60),
    Color32::from_rgb(244, 114, 182),
    Color32::from_rgb(163, 230, 53),
];

/// Palette index for a peer playhead paint colour (T2383):
/// FNV-1a (32-bit) over the peer name's UTF-8 bytes (offset basis
/// `2166136261`, prime `16777619`, multiply after each xor-step),
/// modulo [`PEER_PLAYHEAD_COLORS`]' length. Pure and deterministic:
/// the same name always yields the same index (case-sensitive —
/// `"Bob"` and `"bob"` differ), and the empty name hashes to the
/// bare offset basis (`1` with the current 6-colour palette).
pub fn peer_color_index(name: &str) -> usize {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in name.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash as usize % PEER_PLAYHEAD_COLORS.len()
}

/// Paint colour for a peer playhead: [`PEER_PLAYHEAD_COLORS`] at
/// [`peer_color_index`]. Pure.
pub fn peer_playhead_color(name: &str) -> Color32 {
    PEER_PLAYHEAD_COLORS[peer_color_index(name)]
}

/// Screen x at which a peer playhead at `sec` (T2383, `f64` collab
/// seconds) paints: `origin_x + sec * px_per_sec` via [`x_at_sec`].
/// Pure.
///
/// `None` — the peer paints nothing — when `sec` is non-finite or
/// negative, the zoom is invalid (see `px_per_sec_is_valid`), any
/// geometry input (`origin_x`, `canvas` corners,
/// `frozen_header_right_x`) is non-finite, the resulting x is
/// non-finite (a huge finite `sec` saturating the `f32` cast lands
/// here via overflow), `x` is left of the frozen header gutter's
/// right edge `frozen_header_right_x` (the T2246 skip rule the ruler
/// tick labels and the local playhead use), or `x` is outside
/// `canvas` horizontally. A peer exactly at time zero sits on
/// `origin_x`, which at zero scroll is the gutter edge itself, and
/// still paints (inclusive bound, like the local playhead).
pub fn peer_playhead_x(
    sec: f64,
    origin_x: f32,
    px_per_sec: f32,
    canvas: Rect,
    frozen_header_right_x: f32,
) -> Option<f32> {
    if !sec.is_finite()
        || sec < 0.0
        || !px_per_sec_is_valid(px_per_sec)
        || !origin_x.is_finite()
        || !frozen_header_right_x.is_finite()
        || !canvas.min.x.is_finite()
        || !canvas.min.y.is_finite()
        || !canvas.max.x.is_finite()
        || !canvas.max.y.is_finite()
    {
        return None;
    }
    // Saturate like `marker_time_sec`: a huge finite time becomes
    // `f32::MAX` here and overflows to a non-finite x below (skipped)
    // instead of wrapping.
    let sec = if sec >= f32::MAX as f64 { f32::MAX } else { sec as f32 };
    let x = x_at_sec(sec, origin_x, px_per_sec);
    if !x.is_finite() || x < frozen_header_right_x || x < canvas.min.x || x > canvas.max.x {
        None
    } else {
        Some(x)
    }
}

/// X at which a peer playhead's name label paints next to its ruler
/// triangle (T2383): `x + 3.0` (the same inset ruler tick labels use,
/// see [`ruler_tick_label_x`]) when that point is finite and strictly
/// inside `canvas` horizontally, else `None` (no label — the line
/// and triangle still paint). Pure.
pub fn peer_playhead_label_x(x: f32, canvas: Rect) -> Option<f32> {
    let label_x = x + 3.0;
    if label_x.is_finite()
        && canvas.min.x.is_finite()
        && canvas.max.x.is_finite()
        && label_x >= canvas.min.x
        && label_x < canvas.max.x
    {
        Some(label_x)
    } else {
        None
    }
}

/// Maximum characters (Unicode scalar values) painted in a peer
/// playhead name flag (T2581): a longer label truncates to the
/// first `MAX - 1` chars plus `…` (see
/// [`truncate_peer_playhead_label`]), so flags stay a glanceable
/// tag rather than a ruler takeover.
pub const PEER_PLAYHEAD_FLAG_MAX_CHARS: usize = 12;
/// Font size (points) of the peer playhead name flag text (T2581):
/// the paint site uses `FontId::proportional(PEER_PLAYHEAD_FLAG_FONT_SIZE)`
/// (9.0, the size the T2383 name label has always painted at).
pub const PEER_PLAYHEAD_FLAG_FONT_SIZE: f32 = 9.0;
/// Painted height of a peer playhead name flag, in points (T2581):
/// a 9px glyph line plus padding, spanning the top of the ruler.
const PEER_PLAYHEAD_FLAG_HEIGHT_PX: f32 = 12.0;
/// Horizontal padding at each side of the flag text, in points
/// (T2581).
const PEER_PLAYHEAD_FLAG_PAD_PX: f32 = 3.0;

/// Truncate a peer playhead flag label to at most `max_chars`
/// characters (T2581): pure, char-based (never byte-sliced, so
/// multi-byte names cannot split). Rules:
/// - an empty `label`, or `max_chars == 0`, returns `""`;
/// - a label of at most `max_chars` chars returns unchanged;
/// - `max_chars == 1` returns `"…"` (ellipsis only);
/// - otherwise the first `max_chars - 1` chars plus `"…"`, so the
///   result is exactly `max_chars` chars.
pub fn truncate_peer_playhead_label(label: &str, max_chars: usize) -> String {
    if label.is_empty() || max_chars == 0 {
        return String::new();
    }
    if label.chars().count() <= max_chars {
        return label.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut truncated: String = label.chars().take(max_chars - 1).collect();
    truncated.push('…');
    truncated
}

/// Flag text for a peer playhead label given `avail_width_px` px of
/// canvas from the flag's x to the canvas right edge (T2581): the
/// [`PEER_PLAYHEAD_FLAG_MAX_CHARS`] char cap
/// ([`truncate_peer_playhead_label`]) followed by the same
/// width truncation clip labels use ([`truncate_clip_label`]) at
/// the flag font's fallback per-char width
/// (`CLIP_LABEL_CHAR_WIDTH_FACTOR *` [`PEER_PLAYHEAD_FLAG_FONT_SIZE`],
/// 5.4px). Empty when the label is empty or no width fits. Pure.
pub fn peer_playhead_flag_text(label: &str, avail_width_px: f32) -> String {
    let capped = truncate_peer_playhead_label(label, PEER_PLAYHEAD_FLAG_MAX_CHARS);
    truncate_clip_label(
        &capped,
        avail_width_px,
        CLIP_LABEL_CHAR_WIDTH_FACTOR * PEER_PLAYHEAD_FLAG_FONT_SIZE,
    )
}

/// Paint rect for a peer playhead name flag (T2581): from
/// (`label_x`, `top_y`) — the paint site passes the
/// [`peer_playhead_label_x`] (`peer_x + 3.0`) and the ruler top —
/// spanning the flag text's estimated width (chars × 5.4px, the
/// same fallback per-char width as [`peer_playhead_flag_text`],
/// plus [`PEER_PLAYHEAD_FLAG_PAD_PX`] at each side) by
/// [`PEER_PLAYHEAD_FLAG_HEIGHT_PX`] down, right-clamped to
/// `canvas.max.x`. `None` — no flag paints — for empty text, a
/// non-finite `label_x`/`top_y`/canvas corner, or a label x at/past
/// the canvas right edge (nothing left to clamp into). Pure.
pub fn peer_playhead_flag_rect(
    label_x: f32,
    top_y: f32,
    text: &str,
    canvas: Rect,
) -> Option<Rect> {
    if text.is_empty()
        || !label_x.is_finite()
        || !top_y.is_finite()
        || !canvas.min.x.is_finite()
        || !canvas.min.y.is_finite()
        || !canvas.max.x.is_finite()
        || !canvas.max.y.is_finite()
    {
        return None;
    }
    let char_px = CLIP_LABEL_CHAR_WIDTH_FACTOR * PEER_PLAYHEAD_FLAG_FONT_SIZE;
    let width = text.chars().count() as f32 * char_px + 2.0 * PEER_PLAYHEAD_FLAG_PAD_PX;
    let right = (label_x + width).min(canvas.max.x);
    if right <= label_x {
        return None;
    }
    Some(Rect::from_min_max(
        Pos2::new(label_x, top_y),
        Pos2::new(right, top_y + PEER_PLAYHEAD_FLAG_HEIGHT_PX),
    ))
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
pub fn peaks_for_clip_range(
    peaks: &[f32],
    _clip_start_sec: f32,
    _clip_duration_sec: f32,
    _view_start_sec: f32,
    _view_end_sec: f32,
) -> &[f32] {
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
/// rect at all. An empty slice or a degenerate/non-finite rect invokes
/// `paint_bar` zero times. Zero-allocation core of
/// [`peak_bar_rects`]; paint calls this directly instead of
/// materialising the whole vec per frame.
pub fn for_each_peak_bar_rect(peaks: &[f32], clip_rect: Rect, mut paint_bar: impl FnMut(Rect)) {
    if peaks.is_empty()
        || !clip_rect.min.x.is_finite()
        || !clip_rect.min.y.is_finite()
        || !clip_rect.max.x.is_finite()
        || !clip_rect.max.y.is_finite()
    {
        return;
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
        return;
    }
    let slot_width = inner.width() / peaks.len() as f32;
    // Bars take 75% of their slot, leaving a 25% gutter between buckets
    // (same proportion as `waveform::render_waveform`).
    let bar_width = (slot_width * 0.75).min(slot_width);
    if bar_width <= 0.0 {
        return;
    }
    let center_y = inner.center().y;
    for (index, &peak) in peaks.iter().enumerate() {
        let amplitude = if peak.is_finite() {
            peak.abs().clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut bar_height = amplitude * inner.height();
        if amplitude > 0.0 && bar_height < 1.0 {
            bar_height = 1.0f32.min(inner.height());
        }
        if bar_height <= 0.0 {
            continue;
        }
        let x = inner.min.x + index as f32 * slot_width + (slot_width - bar_width) / 2.0;
        paint_bar(Rect::from_min_size(
            Pos2::new(x, center_y - bar_height / 2.0),
            Vec2::new(bar_width, bar_height),
        ));
    }
}

/// Vec-collecting wrapper over [`for_each_peak_bar_rect`] (same inputs
/// and guards; empty/degenerate inputs yield an empty vec).
pub fn peak_bar_rects(peaks: &[f32], clip_rect: Rect) -> Vec<Rect> {
    let mut rects = Vec::with_capacity(peaks.len());
    for_each_peak_bar_rect(peaks, clip_rect, |rect| {
        rects.push(rect);
    });
    rects
}

// ---------------------------------------------------------------------------
// Filmstrip thumbnails (T612, pure helpers, unit-tested below)
// ---------------------------------------------------------------------------

/// Target width (points) of one filmstrip thumbnail cell painted across
/// a clip with a [`TimelineClip::thumb`], mirroring the web timeline's
/// `floor(width / 60)` thumbnail count in `timeline/ClipComponent.tsx`.
pub const THUMB_CELL_WIDTH_PX: f32 = 60.0;

/// Hard cap on filmstrip cells per clip, so a huge clip rect at a tiny
/// `cell_w` cannot turn into an unbounded allocation/paint loop (the
/// analogue of `MAX_TICKS` for the ruler).
const MAX_THUMB_CELLS: usize = 10_000;

/// Cell rects tiling `clip_rect` for a repeating filmstrip thumbnail:
/// `floor(clip_rect.width() / cell_w)` cells (at least one, at most
/// `MAX_THUMB_CELLS`), laid left-to-right at the full `clip_rect`
/// height. `cell_w` is a *target* width, not an exact one — cells widen
/// slightly (`width / count`) so they tile the rect exactly, with no gap
/// and no sliver remainder cell (mirroring the web's `floor(width / 60)`
/// count with cells stretched to fill), except when the count cap kicks
/// in. A clip narrower than `cell_w` gets a single cell spanning the
/// rect.
///
/// Approximation (intentional, like [`peaks_for_clip_range`]): the same
/// texture repeats in every cell — a [`TimelineClip`] stores one id, no
/// per-frame frames — and each cell stretches the texture to fill it.
/// An empty/inverted/non-finite `clip_rect`, or a non-finite/non-positive
/// `cell_w`, invokes `paint_cell` zero times. Zero-allocation core of
/// [`cell_rects`] (the [`MAX_THUMB_CELLS`] cap lives here); paint calls
/// this directly instead of materialising the whole vec per frame.
pub fn for_each_cell_rect(clip_rect: Rect, cell_w: f32, mut paint_cell: impl FnMut(Rect)) {
    if !clip_rect.min.x.is_finite()
        || !clip_rect.min.y.is_finite()
        || !clip_rect.max.x.is_finite()
        || !clip_rect.max.y.is_finite()
        || clip_rect.width() <= 0.0
        || clip_rect.height() <= 0.0
        || !cell_w.is_finite()
        || cell_w <= 0.0
    {
        return;
    }
    // The float-to-int cast saturates, so the cap clamp also covers an
    // astronomically small `cell_w`; `NaN` is excluded above.
    let count = ((clip_rect.width() / cell_w) as usize).clamp(1, MAX_THUMB_CELLS);
    let cell_width = clip_rect.width() / count as f32;
    for index in 0..count {
        let min_x = clip_rect.min.x + index as f32 * cell_width;
        // Anchor the last cell's right edge on the rect itself so float
        // drift can never overshoot `clip_rect.max.x`.
        let max_x = if index + 1 == count {
            clip_rect.max.x
        } else {
            clip_rect.min.x + (index + 1) as f32 * cell_width
        };
        paint_cell(Rect::from_min_max(
            Pos2::new(min_x, clip_rect.min.y),
            Pos2::new(max_x, clip_rect.max.y),
        ));
    }
}

/// Vec-collecting wrapper over [`for_each_cell_rect`] (same inputs,
/// guards and [`MAX_THUMB_CELLS`] cap; bad inputs yield an empty vec).
pub fn cell_rects(clip_rect: Rect, cell_w: f32) -> Vec<Rect> {
    let mut rects = Vec::new();
    for_each_cell_rect(clip_rect, cell_w, |rect| {
        rects.push(rect);
    });
    rects
}

// ---------------------------------------------------------------------------
// Widget
// ---------------------------------------------------------------------------

/// Apply the outcome's live move/trim reports to a clips slice (the
/// length-preserving edits shared by [`timeline_ui`] and
/// [`timeline_ui_vec`]). Preview and final reports carry the same
/// values on the release frame, so applying both is idempotent.
///
/// Cross-track drags (T2188): a same-track `preview_move` writes
/// `start_sec` live as before, but a cross-track preview does not
/// mutate the clip yet — the widget paints the ghost on the preview
/// row, and only the drop (`moved_clip`) applies, via
/// [`apply_clip_move`], whose target-track overlap reject then
/// leaves the clip at its old track/start untouched. A keyboard
/// nudge reports the clip's current track in both fields, so it is
/// unaffected (preview writes the start, final rewrites the same).
fn apply_move_and_trim(clips: &mut [TimelineClip], outcome: &TimelineOutcome) {
    if let Some(mv) = outcome.preview_move {
        if let Some(clip) = clips.get_mut(mv.clip_index) {
            if mv.track == clip.track {
                clip.start_sec = mv.start_sec;
            }
        }
    }
    if let Some(mv) = outcome.moved_clip {
        apply_clip_move(clips, mv.clip_index, mv.start_sec, mv.track);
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
    // Fade grips (T2623): the pair is absolute mirror durations, so
    // live preview and final writes are the same idempotent assign
    // as a trim's. The typed-model write-back is the caller's job
    // (see `ClipFadeDurationChanged`); this only keeps the mirror —
    // what this widget paints next frame — in step.
    if let Some(fade) = outcome.preview_fade_changed {
        if let Some(clip) = clips.get_mut(fade.clip_index) {
            clip.fade_in_sec = fade.new_fade_in_sec;
            clip.fade_out_sec = fade.new_fade_out_sec;
        }
    }
    if let Some(fade) = outcome.fade_duration_changed {
        if let Some(clip) = clips.get_mut(fade.clip_index) {
            clip.fade_in_sec = fade.new_fade_in_sec;
            clip.fade_out_sec = fade.new_fade_out_sec;
        }
    }
    // Gain line (T2708): the gain is an absolute mirror scalar, so
    // live preview and final writes are the same idempotent assign
    // as a fade's. The typed-model write-back is the caller's job
    // (see `ClipGainChanged`); this only keeps the mirror — what
    // this widget paints next frame — in step.
    if let Some(gain) = outcome.preview_gain_changed {
        if let Some(clip) = clips.get_mut(gain.clip_index) {
            clip.volume = gain.new_volume;
        }
    }
    if let Some(gain) = outcome.gain_changed {
        if let Some(clip) = clips.get_mut(gain.clip_index) {
            clip.volume = gain.new_volume;
        }
    }
}

/// Show the timeline, mutating `clips` in place: ruler seeks update
/// `state.playhead_sec`, clicks update `state.selected`, and clip drags
/// (moves and edge trims) update the slice live (also reported in the
/// outcome). Split/delete/ripple-delete/duplicate cannot change a
/// slice's length, so this variant only *reports* them
/// (`delete_requested`/`ripple_delete_requested` etc. in the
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
/// (`Delete`), ripple delete (`Shift+Delete`, closing the gap),
/// duplicate (`Ctrl`/`Cmd+D`) or split at the playhead
/// (`Ctrl`/`Cmd+B`, no selection required) via [`delete_selected`] /
/// [`ripple_delete_selected`] / [`duplicate_selected`] /
/// [`split_at_playhead`], plus a blade-tool click
/// (`blade_split_requested`, MIGRATION 3.4.3) via
/// [`split_clip_at_time`] on the clicked clip at the click time, plus
/// a context-menu
/// freeze (`freeze_requested`) via [`freeze_frame_at`] at the playhead
/// clamped into the selected clip. The applied index (if
/// any) is reported as `deleted_clip` / `duplicated_clip` / `split_clip` / `frozen_clip`
/// and `selected`/`selection_changed` reflect the post-edit state.
/// After every reported edit above has been applied (those are
/// the only length-changing mutations this fn makes to `clips`),
/// `state.selection_set` is pruned with
/// `retain_within(clips.len())` (T2047): indices past the new
/// end are dropped; middle insert/delete shifts are not
/// renumbered, so the set may then point at shifted clips until
/// a caller rebuilds it (see [`SelectionSet`]).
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
    if outcome.ripple_delete_requested {
        // `Shift+Delete` (T749): ripple-delete the selected clip via
        // `ripple_delete_selected` (delegates to `ripple_delete_at`),
        // shifting same-track followers left by its duration.
        let removed_index = state.selected;
        if ripple_delete_selected(state, clips) {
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
    if let Some(request) = outcome.blade_split_requested {
        // Blade tool (MIGRATION 3.4.3): split the *clicked* clip at
        // the click time (not the first clip containing the
        // playhead). `split_clip_at_time` re-validates strictly
        // inside, so a stale/shifted index is a no-op; the first
        // piece keeps the clicked index, as for a playhead split.
        // Track lock (T1767): a split request for a clip on a locked
        // track is dropped here too (backstop — the widget already
        // declines to emit one for a locked clip; see the blade
        // branch in `timeline_ui_readonly`).
        let blade_track_editable = clips
            .get(request.clip_index)
            .is_some_and(|clip| can_edit_track(state, clip.track));
        if blade_track_editable
            && split_clip_at_time(clips, request.clip_index, request.at_sec)
        {
            outcome.split_clip = Some(request.clip_index);
        }
    }
    if outcome.freeze_requested {
        // Context-menu Freeze (T617): freeze the selected clip at the
        // playhead clamped into it, holding for
        // [`CLIP_CONTEXT_FREEZE_HOLD_SEC`]. `freeze_frame_at` inserts the
        // held copy at the clip index for a start-edge freeze and right
        // after it otherwise, so name it the same way up front and only
        // report it when the freeze actually applied.
        if let Some(clip_index) = state.selected {
            if let Some(clip) = clips.get(clip_index).cloned() {
                let at_sec = clip_context_freeze_at_sec(&clip, state.playhead_sec);
                let frozen_index = if at_sec == sanitize_non_negative(clip.start_sec) {
                    clip_index
                } else {
                    clip_index + 1
                };
                if freeze_frame_at(clips, clip_index, at_sec, CLIP_CONTEXT_FREEZE_HOLD_SEC) {
                    outcome.frozen_clip = Some(frozen_index);
                }
            }
        }
    }

    // T2047 prune: every length-changing outcome application
    // above (delete / ripple-delete / duplicate / split / blade
    // split / freeze) has now mutated `clips`. Drop selected
    // indices past the new end; this does not renumber indices
    // shifted by a middle insert/delete (see `SelectionSet`).
    state.selection_set.retain_within(clips.len());

    outcome.selected = state.selected;
    outcome.selection_changed = outcome.selected != previous_selection;
    outcome
}

/// Painted range of one clip for a frame: `(start_sec,
/// duration_sec, track)` in the widget's paint pass.
type PaintRange = (f32, f32, usize);

/// Pool-drop ghost preview: `(sec, duration_sec, track, blocked)`
/// for the clip a pool drag would insert on release.
type PoolDropPreview = (f32, f32, usize, bool);

/// One waveform-overview span: `(start_sec, duration_sec, peaks)`
/// as fed to `crate::waveform::overview_peaks_from_spans`.
type OverviewPeakSpan<'a> = (f32, f32, &'a [f32]);

/// Show the timeline over a plain `&[TimelineClip]` slice (the spec'd
/// signature): seeks and selection are written into `state`, drags are
/// painted at their preview position/range and reported via
/// [`TimelineOutcome::preview_move`] / [`TimelineOutcome::moved_clip`]
/// and [`TimelineOutcome::preview_trim`] / [`TimelineOutcome::trimmed_clip`]
/// for the caller to apply. Split/delete/ripple-delete/duplicate keys
/// are likewise only reported (`*_requested` flags), as is a blade-tool
/// click (`blade_split_requested`) — see
/// [`timeline_ui_vec`] for a `Vec`-based variant that applies them.
pub fn timeline_ui_readonly(
    ui: &mut Ui,
    state: &mut TimelineState,
    clips: &[TimelineClip],
) -> TimelineOutcome {
    // T2235: theme-aware chrome palette read once at widget entry
    // from the live visuals; the dark branch is the legacy hardcoded
    // palette, so dark rendering is pixel-identical to before. The
    // `Copy` palette is captured by the scroll-area closure below
    // and consumed by the paint pass; semantic colours (playhead,
    // selection, clip/marker fills, active header indicators) are
    // not part of it and stay fixed in both themes.
    let palette = timeline_palette(ui.visuals());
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
    // T2507: the same shrink prune for a transition-grip drag whose
    // span the caller replaced away since the last frame.
    if state
        .transition_drag
        .is_some_and(|drag| drag.span_index >= state.transition_spans.len())
    {
        state.transition_drag = None;
    }
    // T2635: the same prune for an automation-point drag whose
    // lane the caller replaced away since the last frame (lane
    // identity is track+kind, not a vec index).
    if state.automation_drag.is_some_and(|drag| {
        !state
            .automation_lanes
            .iter()
            .any(|lane| lane.track == drag.track && lane.kind == drag.kind)
    }) {
        state.automation_drag = None;
    }
    // T2623: the same shrink prune for a fade-grip drag whose clip a
    // caller-side slice replacement removed since the last frame.
    if state
        .fade_drag
        .is_some_and(|drag| drag.clip_index >= clips.len())
    {
        state.fade_drag = None;
    }
    // T2708: the same shrink prune for a gain-line drag whose clip a
    // caller-side slice replacement removed since the last frame.
    if state
        .gain_drag
        .is_some_and(|drag| drag.clip_index >= clips.len())
    {
        state.gain_drag = None;
    }
    // T2047: the same shrink prune for the multi-selection — a
    // caller-side slice replacement via `timeline_ui` /
    // `timeline_ui_readonly` (which never applies the reported
    // length-changing edits themselves) can leave indices past
    // the end behind. Drops `>= clips.len()` only; no renumber.
    state.selection_set.retain_within(clips.len());
    let declared_duration = effective_duration_sec(state.duration_sec, clips);
    // Clamp to what will actually be painted below: the declared/clip
    // duration, widened to at least the visible viewport (the scroll
    // content is never narrower than the panel). This entry clamp
    // deliberately stays viewport-wide (T2246 #3 only bounds the
    // ruler *ticks* and ruler *scrubbing* at the real end): a
    // transport-driven playhead past the clip end must not snap back
    // here.
    let viewport_duration = declared_duration.max(
        (ui.available_width() - TRACK_HEADER_WIDTH).max(0.0) / px_per_sec,
    );
    state.playhead_sec =
        sanitize_non_negative(state.playhead_sec).min(viewport_duration.max(1.0));

    // T944: consume a pending horizontal scroll request (if any) and
    // apply it to the builder before `show`. egui 0.29 copies a
    // builder offset into the persisted scroll `State` when the area
    // begins, and clamps that state to the scrollable range when it
    // ends, so an out-of-range request lands on the nearest edge
    // instead of sticking. The taken request is sanitized again so a
    // value poked directly into the pub `pending_scroll_x_px` field
    // (bypassing `request_scroll_x`) cannot inject a non-finite
    // offset.
    //
    // T2246 (#1/#2): the area is now `both()` — ruler/track lanes
    // scroll horizontally *and* vertically (rows beyond the panel
    // height become reachable; the ruler scrolls vertically with
    // them, the documented tradeoff of a single both-axis area —
    // pinning it would need a second, synchronised scroll area).
    // Only the x builder offset is set (`horizontal_scroll_offset`),
    // so a pending horizontal request no longer resets the vertical
    // offset to `0.0` the way the old `scroll_offset(Vec2::new(x,
    // 0.0))` would have inside a both-axis area; the y offset lives
    // in egui's persisted state across frames. Headers are frozen
    // horizontally by counter-translating them by the x offset egui
    // will apply at `begin` this frame (pending if just taken, else
    // last frame's captured offset — see
    // [`frozen_header_scroll_offset_px`]); vertically they share the
    // rows' content coordinates, so they stay aligned with no stored
    // `scroll_y` and no interaction-math change (every pointer/time
    // conversion still derives from the allocated `canvas` rect).
    // Known transient: touch drag-to-scroll/kinetic motion applied
    // inside egui's `begin`, after our offset estimate, can leave
    // the frozen headers one frame behind until the captured offset
    // catches up — the same one-frame lag egui itself applies to
    // wheel scrolling.
    let pending_scroll_x_px = state.take_pending_scroll_x().map(sanitize_scroll_x_px);
    let header_offset_x_px =
        frozen_header_scroll_offset_px(pending_scroll_x_px, state.scroll_x_px);
    let mut scroll_area = egui::ScrollArea::both();
    if let Some(pending) = pending_scroll_x_px {
        // Clamp to `f32::MAX` before the cast so a huge finite `f64`
        // request saturates instead of becoming non-finite `f32`
        // infinity (egui then clamps it to the scrollable range).
        scroll_area =
            scroll_area.horizontal_scroll_offset(pending.min(f64::from(f32::MAX)) as f32);
    }
    let scroll_output = scroll_area.show(ui, |ui| {
        let available_width = ui.available_width();
        // The left gutter holds the track headers ([`TRACK_HEADER_WIDTH`]);
        // time zero starts to its right, so the visible timeline width
        // (and the scroll content width) excludes the gutter.
        let visible_sec = if px_per_sec > 0.0 {
            (available_width - TRACK_HEADER_WIDTH).max(0.0) / px_per_sec
        } else {
            0.0
        };
        let content_duration = declared_duration.max(visible_sec).max(1.0);
        let content_width =
            (TRACK_HEADER_WIDTH + content_duration * px_per_sec).max(available_width);
        // T2318: rows derive from the clips, floored at the caller's
        // declared minimum so clip-less typed tracks still paint
        // (row background, header, and drag-preview clamp all read
        // this one `rows`).
        let rows = effective_track_rows(track_count(clips), state.min_track_rows);
        let content_height = timeline_content_height(rows);

        ui.set_min_width(content_width);
        // `Sense::click_and_drag()` (not `hover()`) makes the canvas
        // focusable (`focusable: true` in egui 0.29), so keyboard users
        // can Tab to it — or click empty canvas — and then use the
        // editing keys (gated via [`timeline_keys_allowed`] below:
        // canvas hovered, or the canvas/a clip/the ruler/a header
        // focused) without keeping the pointer over the canvas.
        // Inner widgets
        // (track headers, clips, ruler) are interacted *after* this
        // allocation, so in egui's hit-test they are on top and keep
        // winning their own click/drag rects; the canvas only reports
        // `clicked()` on empty canvas. Clicking another focusable
        // widget (or Tabbing away) surrenders focus by egui default.
        let (canvas, canvas_response) = ui.allocate_exact_size(
            Vec2::new(content_width, content_height),
            Sense::click_and_drag(),
        );
        // T962 (A11Y-AUDIT §1.4): publish the canvas id every frame so
        // `transport::handle_shortcuts` (which runs before this panel)
        // can tell "the timeline canvas itself is focused" — where its
        // Space/arrows/Home/End consumption stays in force — from any
        // other focused widget, whose keys transport must leave alone.
        // `Response::id` is the canvas widget's stable egui id while the
        // layout is stable; re-registering the same value each frame is
        // the intended steady state.
        crate::transport::register_canvas_id(canvas_response.id);
        if canvas_response.clicked() {
            canvas_response.request_focus();
        }
        // T1039: widened editing-key gate — any focusable timeline
        // widget holding focus counts, not just the canvas. Seeded
        // from the canvas here (after `request_focus` above) and
        // OR-ed with each clip/header/ruler response's `has_focus()`
        // at its creation site below, then fed to
        // [`timeline_keys_allowed`] at the key gate.
        let mut any_timeline_widget_focused = canvas_response.has_focus();
        // Time zero (the x origin for ruler ticks, track rows, clips
        // and the playhead alike) starts right of the track-header
        // gutter; the strip above the gutter is the header corner.
        let origin_x = canvas.min.x + TRACK_HEADER_WIDTH;
        let timeline_width = (content_width - TRACK_HEADER_WIDTH).max(0.0);
        // T2246 (#3): ruler ticks/labels bound at the real timeline
        // end (declared duration widened to the largest clip end),
        // not at the viewport-wide `content_duration` used for the
        // scroll content — an empty timeline paints only `00:00`.
        let ruler_end_sec = ruler_tick_end_sec(declared_duration);
        // Screen x of the frozen header gutter's right edge (time
        // zero at zero scroll): content passing left of this x is
        // underneath the frozen headers, so paint/hit guards below
        // clip playhead/markers/labels at it.
        let frozen_header_right_x = canvas.min.x + header_offset_x_px + TRACK_HEADER_WIDTH;
        // Timeline-only screen region (right of the frozen gutter):
        // clip/ruler hit rects are intersected with it below so
        // content passing *under* the frozen headers cannot be
        // clicked/dragged through the header name/corner area
        // (dragged/focused/menu-open clips are exempt — see the clip
        // interaction loop).
        let timeline_area_rect = Rect::from_min_max(
            Pos2::new(frozen_header_right_x, canvas.min.y),
            canvas.max,
        );
        // Waveform overview strip (T1487) at the very top; the ruler
        // starts below it.
        let overview_rect = overview_strip_rect(canvas.min, origin_x, timeline_width);
        let ruler_rect = Rect::from_min_size(
            Pos2::new(origin_x, canvas.min.y + OVERVIEW_HEIGHT),
            Vec2::new(timeline_width, RULER_HEIGHT),
        );
        // Visible time range, hoisted before the interaction pass
        // (T1210, INTERACTION-CULL-DESIGN Option A §4.1; formerly
        // computed in the paint pass): same `ui`, same screen
        // coordinates as `canvas`/`ruler_rect`, and nothing between
        // here and painting mutates the scroll offset, so the
        // interaction cull and the paint cull share this one range.
        // Invalid zoom/non-finite origin fails open to
        // `(0.0, +INFINITY)` via `visible_time_range` (no culling).
        let ruler_view_rect = ui.clip_rect().intersect(ruler_rect);
        let (view_start_sec, view_end_sec) = visible_time_range(
            origin_x,
            px_per_sec,
            ruler_view_rect.min.x,
            ruler_view_rect.max.x,
        );
        let view_time_range = (view_start_sec, view_end_sec);
        // Singleton exemption lookups for the interaction cull,
        // read once per frame (at most one focused widget and one
        // context-menu root exist): the focused widget id, compared
        // per clip against `Id::new(("timeline.clip", index))`
        // (decision D1(ii) — see `clip_interaction_needed`), and
        // the open context menu's owner id. The owner check loads
        // egui 0.29's `BarState` under its context-menu bar id
        // (`__egui::context_menu`, `CONTEXT_MENU_ID_STR` in egui's
        // `menu.rs`, `pub(crate)` there) and reads the root id
        // through the `BarState -> MenuRootManager ->
        // Option<MenuRoot>` deref chain, without creating the
        // owner's widget. If a future egui renames that id the
        // lookup fails closed (no exemption): an open menu whose
        // owner is scrolled offscreen stops painting until
        // scroll-back, when its persisted root reappears — no
        // stuck state. A clip that *gains* focus this pass was
        // necessarily created this pass (visible or exempt), so
        // hoisting the focused id here cannot lose it.
        let focused_widget_id = ui.ctx().memory(|m| m.focused());
        let context_menu_bar_state =
            egui::menu::BarState::load(ui.ctx(), Id::new("__egui::context_menu"));
        let context_menu_owner_id = match &**context_menu_bar_state {
            Some(root) => Some(root.id),
            None => None,
        };
        let track_rect = |track: usize| {
            Rect::from_min_size(
                Pos2::new(origin_x, track_row_top_y(canvas.min.y, track)),
                Vec2::new(timeline_width, TRACK_HEIGHT),
            )
        };
        let clip_pixel_rect = |start_sec: f32, duration_sec: f32, track: usize| {
            let x0 = x_at_sec(start_sec, origin_x, px_per_sec);
            let x1 = x_at_sec(start_sec + duration_sec, origin_x, px_per_sec).max(x0 + 2.0);
            let row = track_rect(track);
            Rect::from_min_max(
                Pos2::new(x0, row.min.y + 3.0),
                Pos2::new(x1, row.max.y - 3.0),
            )
        };
        let pointer_sec = |ui: &Ui| {
            ui.input(|input| input.pointer.interact_pos())
                .map(|pos| sec_at_x(pos.x, origin_x, px_per_sec))
        };
        // Zero when snapping is disabled, so `snap_start_sec` only clamps.
        let snap_threshold_sec = state.snap_threshold_sec(px_per_sec);

        // ---- interaction: clips (select + drag move / edge trim) ----
        // (Track-header interaction runs after this loop — see the
        // T2246 note at its new site below.)
        // Painted ranges for this frame, after interaction. A drag
        // that ended this frame is recorded here so the release frame
        // still paints the clip at its final range.
        let mut paint_ranges: Vec<Option<PaintRange>> = vec![None; clips.len()];
        for (index, clip) in clips.iter().enumerate() {
            let (rect_start, rect_duration) = match state.drag {
                Some(drag) if drag.clip_index == index => {
                    (drag.preview_start_sec, drag.preview_duration_sec)
                }
                _ => (clip.start_sec, clip.duration_sec),
            };
            // Interaction cull (T1210, Option A §4.3): a clip whose
            // preview interval lies fully outside the hoisted view
            // range gets no hover probe, `ui.interact` or
            // `context_menu` this frame — egui clipped its hit rect
            // to empty anyway, so nothing pointer-driven changes.
            // Exemptions are evaluated fresh every iteration (the
            // drag latches mid-loop on `drag_started`, and selection
            // can change on an earlier clip's click): this clip is
            // dragged, is selected with its context menu open
            // (owner check above), or holds egui focus (D1(ii)).
            // `paint_ranges[index]` then stays `None`, exactly as
            // for a clip with no drag activity, and the paint pass
            // applies its own cull to the fallback range.
            let clip_id = Id::new(("timeline.clip", index));
            let clip_is_dragged = state.dragging_clip() == Some(index);
            let clip_has_open_context_menu = state.selected == Some(index)
                && context_menu_owner_id == Some(clip_id);
            let clip_is_focused = focused_widget_id == Some(clip_id);
            if !clip_interaction_needed(
                rect_start,
                rect_start + rect_duration,
                view_time_range,
                clip_is_dragged,
                state.selected == Some(index),
                context_menu_owner_id == Some(clip_id),
                clip_is_focused,
            ) {
                continue;
            }
            // Hit rect stays on `clip.track` even mid-cross-track-drag
            // (T2188): only the painted preview moves rows.
            let clip_rect = clip_pixel_rect(rect_start, rect_duration, clip.track);
            // T2246 (#1): the *interact* rect (only) is clipped to the
            // timeline area right of the frozen gutter, so the part
            // of a clip scrolled underneath the headers cannot be
            // clicked/dragged/blade-cut through the header name area
            // — that area falls through to the canvas (focus) and the
            // header buttons, as in the old disjoint layout. The
            // three `clip_interaction_needed` exemptions keep the
            // full rect: a dragged clip must keep responding while
            // its preview passes under the gutter, a focused clip
            // keeps its widget (D1(ii)), and an open context menu
            // must stay alive. Edge/trim detection below still uses
            // the full `clip_rect`, so no phantom trim edge appears
            // at the gutter boundary. An empty clipped rect (clip
            // fully under the gutter, not exempt) skips exactly like
            // the interaction cull above.
            let clip_interact_rect = if clip_is_dragged || clip_is_focused || clip_has_open_context_menu {
                clip_rect
            } else {
                clip_rect.intersect(timeline_area_rect)
            };
            if clip_interact_rect.width() <= 0.0 || clip_interact_rect.height() <= 0.0 {
                continue;
            }
            // Edge grab zones are judged on the rect painted this frame;
            // once a trim drag starts its mode is latched in `ClipDrag`,
            // so the moving edge does not need re-detection mid-drag.
            // While any drag is active only an active trim keeps the
            // resize cursor (a move in progress must not flip it).
            let active_trim = matches!(
                state.drag,
                Some(drag) if drag.clip_index == index && drag.mode != DragMode::Move
            );
            // Track lock (T1767, AUDIT-TIMELINE-34 G2): a clip on a
            // locked track starts no move/trim drag (the
            // `drag_started` gate below) and claims no trim-edge
            // hover/cursor here; click-selection and the context
            // menu still work on it.
            let clip_editable = can_edit_track(state, clip.track);
            let hovered_edge = if state.drag.is_none() && clip_editable {
                ui.input(|input| input.pointer.interact_pos())
                    .and_then(|pos| trim_edge_at_x(pos.x, clip_rect.min.x, clip_rect.max.x))
            } else {
                None
            };
            // Blade tool (MIGRATION 3.4.3): in `Blade` mode the trim
            // resize cursor is supplanted by the crosshair below and
            // a clip click cuts instead of starting a drag.
            let blade_mode = state.tool.is_blade();
            if !blade_mode && (active_trim || hovered_edge.is_some()) {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
            let response = ui.interact(clip_interact_rect, clip_id, Sense::click_and_drag());
            // Clip hover tooltip (T2399): name + duration + track for
            // bars too narrow to paint their label (see the paint
            // pass's `CLIP_LABEL_MIN_WIDTH_PX` gate, T2446); only
            // while hovered, like the marker tooltip below.
            // `on_hover_text` consumes and
            // returns the response (egui 0.29), so rebind it — the
            // click/drag/context-menu handling below is unchanged.
            let response = if response.hovered() {
                response.on_hover_text(clip_tooltip_text(clip))
            } else {
                response
            };
            if blade_mode && response.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
            }
            if response.has_focus() {
                any_timeline_widget_focused = true;
            }

            // Click selection (T2047): only this `clicked()` branch
            // (a press+release without a drag) is modifier-aware;
            // the `drag_started` selection below is unchanged. A
            // plain click single-selects via `select_clip_only`
            // (the linked-aware primary `selected`, from which
            // `linked_indices` expands the linked group for
            // painting/callers, is set exactly as before), a
            // `Ctrl`/`Cmd`-only click toggles the clip in
            // `selection_set`, and a `Shift`-only click extends
            // the set's range from the primary — exact modifiers
            // (`cmd` collapsed `ctrl || command || mac_cmd`, as
            // at the editing-key site below), with any other
            // chord (e.g. `Alt`, `Ctrl`/`Cmd`+`Shift`) falling
            // back to the plain single-select. See
            // `clip_click_selection_action`.
            if response.clicked() {
                let (cmd, alt, shift) = ui.input(|input| {
                    let modifiers = &input.modifiers;
                    (
                        modifiers.ctrl || modifiers.command || modifiers.mac_cmd,
                        modifiers.alt,
                        modifiers.shift,
                    )
                });
                match clip_click_selection_action(cmd, alt, shift) {
                    ClipClickSelectionAction::Toggle => {
                        state.toggle_clip_selection(index);
                    }
                    ClipClickSelectionAction::Extend => {
                        state.extend_selection_to(index);
                    }
                    ClipClickSelectionAction::SelectOnly => {
                        state.select_clip_only(index);
                    }
                }
                // Track lock (T1767): a blade click on a locked
                // track's clip still selects it (above) but emits no
                // split request.
                if blade_mode && clip_editable {
                    // Split the clicked clip at the click time. The
                    // edge epsilon is the snap distance in pixels at
                    // this zoom ([`blade_edge_epsilon_sec`]), so a
                    // click within it of either edge (or outside the
                    // clip) reports nothing. This readonly variant
                    // only reports the cut; `timeline_ui_vec` applies
                    // it via `split_clip_at_time`.
                    if let Some(click_sec) = pointer_sec(ui) {
                        let epsilon_sec = blade_edge_epsilon_sec(px_per_sec);
                        if let Some(at_sec) = blade_split_time_at_with_epsilon(
                            click_sec as f64,
                            clip,
                            epsilon_sec,
                        ) {
                            outcome.blade_split_requested = Some(BladeSplitRequest {
                                clip_index: index,
                                at_sec: at_sec as f32,
                            });
                        }
                    }
                }
            }
            // In blade mode a press never starts a move/trim drag: the
            // click on release above is the cut. Track lock (T1767):
            // a press on a locked track's clip likewise starts no
            // drag at all — neither `DragMode::Move` nor either trim
            // edge (the mode is chosen from `hovered_edge` inside) —
            // so no preview/final move or trim is ever reported.
            // T2507: a transition-grip drag in progress wins the
            // pointer — never latch a clip drag over it. T2623: the
            // same for a fade-grip drag (its corner widgets are
            // created after this loop, so they win the press frame
            // itself; this stops a mid-drag reclip). T2708: the same
            // for a gain-line drag (its band widgets likewise).
            if response.drag_started()
                && !blade_mode
                && clip_editable
                && state.transition_drag.is_none()
                && state.fade_drag.is_none()
                && state.gain_drag.is_none()
            {
                state.select_clip(clips, index);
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
                        preview_track: clip.track,
                        mode: match hovered_edge {
                            Some(TrimEdge::Left) => DragMode::TrimLeft,
                            Some(TrimEdge::Right) => DragMode::TrimRight,
                            None => DragMode::Move,
                        },
                    });
                }
            }
            // Right-click: select the clip (linked-aware, as above)
            // and offer the context menu (`Response::context_menu`
            // opens it on the secondary click itself, and must be
            // called every frame while it is open); a chosen item maps
            // onto the outcome request flags via
            // `apply_clip_context_action`. Left-click drag/trim above
            // is unaffected (a secondary click is not a primary one).
            if response.secondary_clicked() {
                state.select_clip(clips, index);
            }
            response.context_menu(|menu_ui| {
                let mut chosen_action = None;
                for action in ClipContextAction::ALL {
                    if menu_ui.button(action.label()).clicked() {
                        chosen_action = Some(action);
                        menu_ui.close_menu();
                    }
                }
                if let Some(action) = chosen_action {
                    apply_clip_context_action(action, index, &mut outcome);
                }
            });
            let dragging_this = state
                .drag
                .is_some() && state.drag.map(|drag| drag.clip_index) == Some(index);
            if dragging_this && response.dragged() {
                if let Some(sec) = pointer_sec(ui) {
                    // T1039 (PANIC-WATCHLIST-TRIAGE item 2): graceful
                    // instead of `expect` — `ClipDrag` is `Copy`, so
                    // this snapshots it and the arms below may still
                    // write back via `state.drag.as_mut()`. If a
                    // future refactor clears the drag between the
                    // `dragging_this` guard and here, skipping this
                    // clip this frame is correct (drag already gone).
                    let Some(drag) = state.drag else { continue };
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
                            // Cross-track preview (T2188): resolve the
                            // row under the pointer, holding the
                            // previous preview track on a `None` region
                            // (pass `drag.preview_track`, not
                            // `clip.track`); trim arms leave it untouched.
                            let preview_track = ui
                                .input(|input| input.pointer.interact_pos())
                                .map(|pos| {
                                    drag_preview_track(
                                        pos.y,
                                        canvas.min.y,
                                        rows,
                                        drag.preview_track,
                                    )
                                })
                                .unwrap_or(drag.preview_track);
                            if let Some(active) = state.drag.as_mut() {
                                active.preview_start_sec = preview;
                                active.preview_track = preview_track;
                            }
                            outcome.preview_move = Some(ClipMove {
                                clip_index: index,
                                start_sec: preview,
                                track: preview_track,
                            });
                            paint_ranges[index] =
                                Some((preview, drag.original_duration_sec, preview_track));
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
                            paint_ranges[index] =
                                Some((new_start, new_duration, drag.preview_track));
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
                            paint_ranges[index] = Some((
                                drag.original_start_sec,
                                new_duration,
                                drag.preview_track,
                            ));
                        }
                    }
                }
            }
            if dragging_this && response.drag_stopped() {
                // T1039 (PANIC-WATCHLIST-TRIAGE item 2): graceful
                // `take()` instead of `expect` — if a future refactor
                // clears the drag between the guard and here, there
                // is simply no finished drag to report this frame.
                if let Some(finished) = state.drag.take() {
                    match finished.mode {
                        DragMode::Move => {
                            let (start_sec, track) = outcome
                                .preview_move
                                .filter(|mv| mv.clip_index == index)
                                .map(|mv| (mv.start_sec, mv.track))
                                .unwrap_or((finished.preview_start_sec, finished.preview_track));
                            outcome.moved_clip = Some(ClipMove {
                                clip_index: index,
                                start_sec,
                                track,
                            });
                            paint_ranges[index] =
                                Some((start_sec, finished.original_duration_sec, track));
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
                            paint_ranges[index] =
                                Some((trim.start_sec, trim.duration_sec, finished.preview_track));
                        }
                    }
                }
            }
            if let Some(active) = state.drag {
                if active.clip_index == index {
                    paint_ranges[index] = Some((
                        active.preview_start_sec,
                        active.preview_duration_sec,
                        active.preview_track,
                    ));
                }
            }
        }

        // ---- interaction: transition-span handles (T2507) ----
        // Created after the clip loop so (per the T2246 rationale at
        // the track-header pass below) these later-created widgets
        // win egui hit-testing over the clip rects underneath the
        // span edges. Only movable edges grow a widget (see
        // `transition_handle_edge_draggable`), only for spans that
        // resolve to a clip pair (see `resolve_transition_span`),
        // and a drag may start only outside blade mode, on an
        // unlocked track, and while no clip/transition drag is
        // already latched — the mirror of the clip-loop gates.
        // The duration clamp gets no kind (`None` in
        // `transition_duration_at_handle`): the widget knows no
        // transition kinds, so it applies the global panel range
        // plus the neighbour cap, and the caller's write-back
        // re-clamps per kind when it applies the reported intent.
        let transition_blade_mode = state.tool.is_blade();
        let transition_span_count = state.transition_spans.len();
        for span_index in 0..transition_span_count {
            let (span_start_sec, span_end_sec, span_track) =
                state.transition_spans[span_index];
            if span_track >= rows {
                continue;
            }
            let span_drag = state
                .transition_drag
                .filter(|drag| drag.span_index == span_index);
            let (alignment, resolved) = match span_drag {
                Some(drag) => (drag.alignment, None),
                None => match resolve_transition_span(
                    clips,
                    span_start_sec,
                    span_end_sec,
                    span_track,
                ) {
                    Some(resolved) => (resolved.alignment, Some(resolved)),
                    None => continue,
                },
            };
            let (effective_start_sec, effective_end_sec) = match span_drag {
                Some(drag) => transition_span_window_for_duration(
                    drag.cut_sec,
                    drag.preview_duration_sec,
                    drag.alignment,
                ),
                None => (span_start_sec, span_end_sec),
            };
            let Some(span_rect) = transition_span_rect(
                effective_start_sec,
                effective_end_sec,
                span_track,
                origin_x,
                px_per_sec,
                canvas.min.y,
                canvas,
            ) else {
                continue;
            };
            let span_editable = can_edit_track(state, span_track);
            for edge in [
                TransitionHandleEdge::Left,
                TransitionHandleEdge::Right,
            ] {
                if !transition_handle_edge_draggable(edge, alignment) {
                    continue;
                }
                let dragging_this_edge = matches!(
                    span_drag,
                    Some(drag) if drag.edge == edge
                );
                let full_handle_rect = transition_handle_rect(span_rect, edge);
                // Same gutter clip as the clip hit rects: the part
                // scrolled under the frozen headers cannot be
                // grabbed through them; the active drag keeps its
                // full rect (egui drag capture makes it moot).
                let handle_rect = if dragging_this_edge {
                    full_handle_rect
                } else {
                    full_handle_rect.intersect(timeline_area_rect)
                };
                if handle_rect.width() <= 0.0 || handle_rect.height() <= 0.0 {
                    continue;
                }
                let response = ui.interact(
                    handle_rect,
                    Id::new(("timeline.transition_handle", span_index, edge.index())),
                    Sense::click_and_drag(),
                );
                if response.has_focus() {
                    any_timeline_widget_focused = true;
                }
                if !transition_blade_mode && (dragging_this_edge || response.hovered()) {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                if response.drag_started()
                    && !transition_blade_mode
                    && span_editable
                    && state.drag.is_none()
                    && state.transition_drag.is_none()
                    && state.fade_drag.is_none()
                    && state.gain_drag.is_none()
                {
                    if let Some(resolved) = resolved {
                        let neighbour_span = |clip_index: usize| {
                            clips.get(clip_index).map(|clip| {
                                (
                                    sanitize_non_negative(clip.start_sec),
                                    sanitize_non_negative(clip.end_sec()),
                                )
                            })
                        };
                        state.transition_drag = Some(TransitionDrag {
                            span_index,
                            track: span_track,
                            cut_index: resolved.cut_index,
                            after_clip_index: resolved.after_clip_index,
                            edge,
                            alignment: resolved.alignment,
                            cut_sec: resolved.cut_sec,
                            prev_clip_span: neighbour_span(resolved.before_clip_index),
                            next_clip_span: neighbour_span(resolved.after_clip_index),
                            preview_duration_sec: span_end_sec - span_start_sec,
                        });
                    }
                }
                if response.dragged() {
                    if let Some(drag) = state.transition_drag.filter(|drag| {
                        drag.span_index == span_index && drag.edge == edge
                    }) {
                        if let Some(pointer_sec_now) = pointer_sec(ui) {
                            if let Some(new_duration_sec) =
                                transition_duration_at_handle(
                                    edge,
                                    drag.alignment,
                                    drag.cut_sec,
                                    pointer_sec_now,
                                    drag.prev_clip_span,
                                    drag.next_clip_span,
                                    None,
                                )
                            {
                                if let Some(active) = state.transition_drag.as_mut() {
                                    active.preview_duration_sec = new_duration_sec;
                                    outcome.preview_transition_duration = Some(
                                        transition_duration_changed_from_drag(active),
                                    );
                                }
                            }
                        }
                    }
                }
                if response.drag_stopped()
                    && state
                        .transition_drag
                        .is_some_and(|drag| drag.span_index == span_index && drag.edge == edge)
                {
                    // Graceful take (see the clip trim arm): if the
                    // drag vanished between the guard and here there
                    // is simply nothing to report this frame.
                    if let Some(finished) = state.transition_drag.take() {
                        let intent = outcome
                            .preview_transition_duration
                            .filter(|intent| {
                                intent.track == finished.track
                                    && intent.cut_index == finished.cut_index
                                    && intent.after_clip_index
                                        == finished.after_clip_index
                            })
                            .unwrap_or_else(|| {
                                transition_duration_changed_from_drag(&finished)
                            });
                        outcome.transition_duration_changed = Some(intent);
                    }
                }
            }
        }

        // ---- interaction: clip gain lines (T2708) ----
        // Created after the clip loop and the transition handles but
        // BEFORE the fade handles below, so (per the T2246 rationale
        // at the track-header pass below) the gain band wins
        // egui hit-testing over the clip rects underneath the line,
        // while the later-created fade corner grips still win their
        // top-corner zones where the band crosses them at high
        // gains. A drag may start only outside blade mode, on an
        // unlocked track, and while no
        // clip/transition/fade/gain drag is already latched — the
        // mirror of the fade gates below. The preview gain is
        // recomputed from the pointer's y via [`clip_gain_at_y`]
        // against the grab-time rect snapshotted in [`GainDrag`],
        // reported live as `preview_gain_changed` and on release as
        // `gain_changed` (the caller writes it to the typed model —
        // see `ClipGainChanged`); the clip rect itself never moves
        // during a gain drag (disjoint latch), so the snapshot stays
        // exact. Like a fade drag-start, latching a gain drag
        // single-selects the clip.
        let gain_blade_mode = state.tool.is_blade();
        for (index, clip) in clips.iter().enumerate() {
            let gain_drag_this_clip =
                matches!(state.gain_drag, Some(drag) if drag.clip_index == index);
            // Blade mode gets no gain widget at all (unlike the
            // small fade/transition grips): the band spans the full
            // clip width, so a topmost widget here would swallow
            // blade-split clicks near the line; skipping lets them
            // fall through to the clip's blade click below. An
            // already-latched drag (tool switched mid-drag) keeps
            // its widget so the release still reports.
            if gain_blade_mode && !gain_drag_this_clip {
                continue;
            }
            if !gain_drag_this_clip
                && !intersects_viewport(
                    clip.start_sec,
                    clip.start_sec + clip.duration_sec,
                    view_time_range,
                )
            {
                continue;
            }
            let clip_rect = clip_pixel_rect(clip.start_sec, clip.duration_sec, clip.track);
            let clip_gain_editable = can_edit_track(state, clip.track);
            let paint_volume =
                match state.gain_drag.filter(|drag| drag.clip_index == index) {
                    Some(drag) => drag.preview_volume,
                    None => clip.sanitized_volume(),
                };
            let Some(full_hit_rect) = clip_gain_line_hit_rect(clip_rect, paint_volume) else {
                continue;
            };
            let dragging_this =
                matches!(state.gain_drag, Some(drag) if drag.clip_index == index);
            // Same gutter clip as the clip/fade hit rects: the part
            // scrolled under the frozen headers cannot be grabbed
            // through them; the active drag keeps its full rect
            // (egui drag capture makes it moot).
            let hit_rect = if dragging_this {
                full_hit_rect
            } else {
                full_hit_rect.intersect(timeline_area_rect)
            };
            if hit_rect.width() <= 0.0 || hit_rect.height() <= 0.0 {
                continue;
            }
            let response = ui.interact(
                hit_rect,
                Id::new(("timeline.gain_line", index)),
                Sense::click_and_drag(),
            );
            let response = if response.hovered() {
                response.on_hover_text(clip_gain_tooltip())
            } else {
                response
            };
            if response.has_focus() {
                any_timeline_widget_focused = true;
            }
            if !gain_blade_mode && (dragging_this || response.hovered()) {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            }
            // A plain click on the line (no drag) still selects the
            // clip: unlike the small fade/transition grips, this
            // band spans the full clip width at 6px tall, so without
            // this the band would swallow selection clicks near the
            // line (egui's topmost widget wins the click). A drag
            // release is not a click in egui, so this never fires on
            // top of a gain drag (which already selected at grab).
            if response.clicked() {
                state.select_clip(clips, index);
            }
            if response.drag_started()
                && !gain_blade_mode
                && clip_gain_editable
                && state.drag.is_none()
                && state.transition_drag.is_none()
                && state.fade_drag.is_none()
                && state.gain_drag.is_none()
            {
                state.select_clip(clips, index);
                let volume_at_grab = clip.sanitized_volume();
                state.gain_drag = Some(GainDrag {
                    clip_index: index,
                    track: clip.track,
                    clip_rect,
                    preview_volume: volume_at_grab,
                });
            }
            if response.dragged() {
                if let Some(drag) =
                    state.gain_drag.filter(|drag| drag.clip_index == index)
                {
                    if let Some(pos) = ui.input(|input| input.pointer.interact_pos()) {
                        if let Some(new_volume) = clip_gain_at_y(drag.clip_rect, pos.y) {
                            if let Some(active) = state.gain_drag.as_mut() {
                                active.preview_volume = new_volume;
                                outcome.preview_gain_changed =
                                    Some(gain_change_from_drag(active));
                            }
                        }
                    }
                }
            }
            if response.drag_stopped()
                && state
                    .gain_drag
                    .is_some_and(|drag| drag.clip_index == index)
            {
                // Graceful take (see the clip trim arm): if the drag
                // vanished between the guard and here there is simply
                // nothing to report this frame.
                if let Some(finished) = state.gain_drag.take() {
                    let intent = outcome
                        .preview_gain_changed
                        .filter(|intent| {
                            intent.clip_index == finished.clip_index
                                && intent.track == finished.track
                        })
                        .unwrap_or_else(|| gain_change_from_drag(&finished));
                    outcome.gain_changed = Some(intent);
                }
            }
        }

        // ---- interaction: clip fade handles (T2623) ----
        // Created after the clip loop, the transition handles and
        // the gain lines so
        // (per the T2246 rationale at the track-header pass below)
        // these later-created widgets win egui hit-testing over the
        // clip rects underneath the top corners — the grip zones
        // (see `fade_handle_rect`) sit inside the clips' trim zones,
        // so only the top [`FADE_HANDLE_H_PX`] band fade-drags and
        // the trim zones below it are unchanged. A drag may start
        // only outside blade mode, on an unlocked track, and while
        // no clip/transition/fade/gain drag is already latched — the
        // mirror of the clip-loop gates. The dragged side's preview
        // is recomputed from the pointer via
        // [`fade_duration_at_handle`] against the grab-time clip and
        // the *other* side's grab-time fade, reported live as
        // `preview_fade_changed` and on release as
        // `fade_duration_changed` (the caller writes it to the typed
        // model — see `ClipFadeDurationChanged`); the clip rect
        // itself never moves during a fade drag (disjoint latch), so
        // the grip rects derive from the clip's own range. Like a
        // clip drag-start, latching a fade drag single-selects the
        // clip (the inspector then shows the clip being faded).
        let fade_blade_mode = state.tool.is_blade();
        for (index, clip) in clips.iter().enumerate() {
            let fade_drag_this_clip =
                matches!(state.fade_drag, Some(drag) if drag.clip_index == index);
            if !fade_drag_this_clip
                && !intersects_viewport(
                    clip.start_sec,
                    clip.start_sec + clip.duration_sec,
                    view_time_range,
                )
            {
                continue;
            }
            let clip_rect = clip_pixel_rect(clip.start_sec, clip.duration_sec, clip.track);
            let clip_fade_editable = can_edit_track(state, clip.track);
            for edge in [FadeHandleEdge::Head, FadeHandleEdge::Tail] {
                let dragging_this_edge = matches!(
                    state.fade_drag,
                    Some(drag) if drag.clip_index == index && drag.edge == edge
                );
                let full_handle_rect = fade_handle_rect(clip_rect, edge);
                // Same gutter clip as the clip hit rects: the part
                // scrolled under the frozen headers cannot be
                // grabbed through them; the active drag keeps its
                // full rect (egui drag capture makes it moot).
                let handle_rect = if dragging_this_edge {
                    full_handle_rect
                } else {
                    full_handle_rect.intersect(timeline_area_rect)
                };
                if handle_rect.width() <= 0.0 || handle_rect.height() <= 0.0 {
                    continue;
                }
                let response = ui.interact(
                    handle_rect,
                    Id::new(("timeline.fade_handle", index, edge.index())),
                    Sense::click_and_drag(),
                );
                let response = if response.hovered() {
                    response.on_hover_text(fade_handle_tooltip(edge))
                } else {
                    response
                };
                if response.has_focus() {
                    any_timeline_widget_focused = true;
                }
                if !fade_blade_mode && (dragging_this_edge || response.hovered()) {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                if response.drag_started()
                    && !fade_blade_mode
                    && clip_fade_editable
                    && state.drag.is_none()
                    && state.transition_drag.is_none()
                    && state.fade_drag.is_none()
                    && state.gain_drag.is_none()
                {
                    state.select_clip(clips, index);
                    let (fade_in_at_grab, fade_out_at_grab) =
                        clip.sanitized_fade_durations_sec();
                    state.fade_drag = Some(FadeDrag {
                        clip_index: index,
                        track: clip.track,
                        edge,
                        clip_start_sec: sanitize_non_negative(clip.start_sec),
                        clip_duration_sec: sanitize_non_negative(clip.duration_sec),
                        original_fade_in_sec: fade_in_at_grab,
                        original_fade_out_sec: fade_out_at_grab,
                        preview_fade_in_sec: fade_in_at_grab,
                        preview_fade_out_sec: fade_out_at_grab,
                    });
                }
                if response.dragged() {
                    if let Some(drag) = state.fade_drag.filter(|drag| {
                        drag.clip_index == index && drag.edge == edge
                    }) {
                        if let Some(pointer_sec_now) = pointer_sec(ui) {
                            let other_fade_sec = match edge {
                                FadeHandleEdge::Head => drag.original_fade_out_sec,
                                FadeHandleEdge::Tail => drag.original_fade_in_sec,
                            };
                            if let Some(new_duration_sec) = fade_duration_at_handle(
                                edge,
                                drag.clip_start_sec,
                                drag.clip_duration_sec,
                                other_fade_sec,
                                pointer_sec_now,
                            ) {
                                if let Some(active) = state.fade_drag.as_mut() {
                                    match edge {
                                        FadeHandleEdge::Head => {
                                            active.preview_fade_in_sec = new_duration_sec
                                        }
                                        FadeHandleEdge::Tail => {
                                            active.preview_fade_out_sec = new_duration_sec
                                        }
                                    }
                                    outcome.preview_fade_changed =
                                        Some(fade_change_from_drag(active));
                                }
                            }
                        }
                    }
                }
                if response.drag_stopped()
                    && state
                        .fade_drag
                        .is_some_and(|drag| drag.clip_index == index && drag.edge == edge)
                {
                    // Graceful take (see the clip trim arm): if the
                    // drag vanished between the guard and here there
                    // is simply nothing to report this frame.
                    if let Some(finished) = state.fade_drag.take() {
                        let intent = outcome
                            .preview_fade_changed
                            .filter(|intent| {
                                intent.clip_index == finished.clip_index
                                    && intent.track == finished.track
                            })
                            .unwrap_or_else(|| fade_change_from_drag(&finished));
                        outcome.fade_duration_changed = Some(intent);
                    }
                }
            }
        }

        // ---- interaction: track automation lanes (T2635) ----
        // Created after the clip loop and the transition handles so
        // (per the T2246 rationale at the track-header pass below)
        // these later-created widgets win egui hit-testing over
        // the clip rects underneath the lane strip — only on
        // *expanded* tracks (see `TimelineState::automation_expanded`),
        // only outside blade mode (a blade click on a clip under
        // the strip still splits, exactly as the transition grips
        // yield to blade mode above), and only on unlocked tracks
        // may a point move / be added / be deleted (the
        // `can_edit_track` gate clip drags use; a locked track's
        // lane strip still paints but its clicks do nothing here).
        // One strip widget per lane carries all three gestures,
        // distinguished by the pure hit test: press-drag on a point
        // moves it (`AutomationPointDrag` snapshot, preview via
        // `automation_point_at_pointer`, reported like the trim
        // pair), a plain click off-point adds a point at the
        // pointer, and Alt-click / right-click on a point deletes
        // it (`automation_delete_gesture`). At most one drag of any
        // kind latches: every arm checks `state.drag` /
        // `state.transition_drag` / `state.automation_drag`. The
        // strip rect is gutter-clipped exactly like the clip hit
        // rects (the active drag keeps its full rect); both kinds
        // of one track share the strip rect, so expanding both at
        // once lets the later lane win interaction (documented on
        // `TimelineState::automation_lanes`).
        let automation_lane_count = state.automation_lanes.len();
        for lane_index in 0..automation_lane_count {
            let (lane_track, lane_kind) = {
                let lane = &state.automation_lanes[lane_index];
                (lane.track, lane.kind)
            };
            if lane_track >= rows
                || !state.automation_expanded_for(lane_track)
                || state.tool.is_blade()
            {
                continue;
            }
            let Some(lane_rect) =
                automation_lane_rect(lane_track, origin_x, canvas.min.y, canvas)
            else {
                continue;
            };
            let lane_drag = state
                .automation_drag
                .filter(|drag| drag.track == lane_track && drag.kind == lane_kind);
            let effective_points = match lane_drag {
                Some(drag) => automation_points_with_preview(
                    &state.automation_lanes[lane_index].points,
                    lane_kind,
                    drag.point_index,
                    drag.preview,
                ),
                None => sanitized_timeline_automation_points(
                    lane_kind,
                    &state.automation_lanes[lane_index].points,
                ),
            };
            let lane_editable = can_edit_track(state, lane_track);
            let interact_rect = if lane_drag.is_some() {
                lane_rect
            } else {
                lane_rect.intersect(timeline_area_rect)
            };
            if interact_rect.width() <= 0.0 || interact_rect.height() <= 0.0 {
                continue;
            }
            let response = ui.interact(
                interact_rect,
                Id::new(("timeline.automation_lane", lane_index)),
                Sense::click_and_drag(),
            );
            if response.has_focus() {
                any_timeline_widget_focused = true;
            }
            let alt_held = ui.input(|input| input.modifiers.alt);
            let pointer_pos = ui.input(|input| input.pointer.interact_pos());
            let hit_index = pointer_pos.and_then(|pos| {
                automation_point_hit_test(
                    &effective_points,
                    lane_rect,
                    origin_x,
                    px_per_sec,
                    lane_kind,
                    pos,
                )
            });
            // Delete (Alt-click / right-click on the point): a
            // discrete gesture, reported once on its click frame.
            // Alt is read on the released click, so an Alt-press
            // that starts a would-be drag below is already gated
            // off by `!alt_held` there.
            let alt_clicked = alt_held && response.clicked();
            if lane_editable
                && automation_delete_gesture(alt_clicked, response.secondary_clicked())
                && state.drag.is_none()
                && state.transition_drag.is_none()
                && state.gain_drag.is_none()
                && state.automation_drag.is_none()
            {
                if let Some(point) = hit_index.and_then(|index| {
                    // The effective points are the sanitized lane
                    // (preview-substituted while dragging, but no
                    // drag is latched in this arm), so the hit
                    // index addresses them directly.
                    effective_points.get(index).copied()
                }) {
                    outcome.automation_point_removed = Some(AutomationPointRemoved {
                        track: lane_track,
                        kind: lane_kind,
                        point,
                    });
                }
            }
            // Point drag start: latched once, snapshotting the
            // grabbed point (see `AutomationPointDrag`).
            if response.drag_started()
                && lane_editable
                && !alt_held
                && state.drag.is_none()
                && state.transition_drag.is_none()
                && state.gain_drag.is_none()
                && state.automation_drag.is_none()
            {
                if let Some(point_index) = hit_index {
                    if let Some(original) = effective_points.get(point_index).copied() {
                        state.automation_drag = Some(AutomationPointDrag {
                            track: lane_track,
                            kind: lane_kind,
                            point_index,
                            original,
                            preview: original,
                        });
                    }
                }
            }
            if response.dragged() {
                if let Some(drag) = state.automation_drag.filter(|drag| {
                    drag.track == lane_track && drag.kind == lane_kind
                }) {
                    if let Some(pos) = pointer_pos {
                        if let Some(point) = automation_point_at_pointer(
                            pos,
                            lane_rect,
                            origin_x,
                            px_per_sec,
                            lane_kind,
                            declared_duration,
                        ) {
                            if let Some(active) = state.automation_drag.as_mut() {
                                active.preview = point;
                            }
                            outcome.preview_automation_point_changed =
                                Some(AutomationPointChanged {
                                    track: lane_track,
                                    kind: lane_kind,
                                    previous: Some(drag.original),
                                    current: point,
                                });
                        }
                    }
                }
            }
            if response.drag_stopped()
                && state
                    .automation_drag
                    .is_some_and(|drag| drag.track == lane_track && drag.kind == lane_kind)
            {
                // Graceful take (see the clip trim arm): if the
                // drag vanished between the guard and here there
                // is simply nothing to report this frame.
                if let Some(finished) = state.automation_drag.take() {
                    let intent = outcome
                        .preview_automation_point_changed
                        .filter(|intent| {
                            intent.track == finished.track
                                && intent.kind == finished.kind
                                && intent.previous == Some(finished.original)
                        })
                        .unwrap_or_else(|| automation_point_changed_from_drag(&finished));
                    outcome.automation_point_changed = Some(intent);
                }
            }
            // Add point: a plain click on the strip away from any
            // existing point (a press+drag never adds — egui
            // reports it as a drag, not a click — and an Alt-click
            // is the delete gesture above, never an add).
            if response.clicked()
                && !alt_held
                && lane_editable
                && hit_index.is_none()
                && state.drag.is_none()
                && state.transition_drag.is_none()
                && state.gain_drag.is_none()
                && state.automation_drag.is_none()
            {
                if let Some(pos) = pointer_pos {
                    if let Some(point) = automation_point_at_pointer(
                        pos,
                        lane_rect,
                        origin_x,
                        px_per_sec,
                        lane_kind,
                        declared_duration,
                    ) {
                        outcome.automation_point_changed =
                            Some(AutomationPointChanged {
                                track: lane_track,
                                kind: lane_kind,
                                previous: None,
                                current: point,
                            });
                    }
                }
            }
        }

        // ---- interaction: track headers (M/S/Lock/Eye/Auto) ----
        // T2246 (#1): moved from before the clip loop to *after* it.
        // With headers frozen at the viewport's left edge, a clip
        // scrolled horizontally passes *underneath* the gutter on
        // screen; creating the header widgets after the clips makes
        // the (later-created) header buttons win egui hit-testing
        // over any clip rect overlapping the gutter, exactly as the
        // unfrozen disjoint layout did. They still run before the
        // editing-key gate below, so a focused header button still
        // seeds `any_timeline_widget_focused` (T1039) in the same
        // frame. A header toggle cannot affect this frame's clip
        // interaction: one pointer cannot be over a header button
        // and a clip at once. Header rects are counter-translated by
        // `header_offset_x_px` ([`frozen_track_header_rect`]) so they
        // stay at the viewport's left edge; the y coordinates are the
        // rows' content coordinates, scrolling vertically with them.
        // Clicking a mini button applies the matching
        // `toggle_track_*` toggle to `state` and reports the press in
        // the outcome (the caller mirrors it into the
        // project/mixer model). Buttons are painted in the painting
        // pass below, from the same state. Automation (T2707) is the
        // one exception: it does not go through
        // `toggle_track_header_button` (a documented no-op for that
        // variant) but flips `automation_expanded` via
        // `toggle_automation_expanded`, gated on no drag of any kind
        // being in progress — clip (`is_dragging`), transition handle
        // (`is_dragging_transition_handle`), fade handle
        // (`is_dragging_fade_handle`), gain line
        // (`is_dragging_gain_line`) or automation point
        // (`is_dragging_automation_point`) — the same five-way gate
        // the T2640 toolbar chips used, so a release landing over a
        // header button can never toggle mid-drag; a gated click
        // neither toggles nor reports. An applied Automation toggle
        // still reports `header_toggled` like the other buttons.
        state.ensure_track_headers(rows);
        for track in 0..rows {
            let header_rect = frozen_track_header_rect(canvas.min, track, header_offset_x_px);
            for button in TrackHeaderButton::ALL {
                let button_rect = track_header_button_rect(header_rect, button);
                let header_response = ui.interact(
                    button_rect,
                    Id::new(("timeline.track_header", track, button.index())),
                    Sense::click(),
                );
                if header_response.has_focus() {
                    any_timeline_widget_focused = true;
                }
                let pressed = header_response.clicked();
                header_response.on_hover_text(button.tooltip());
                if pressed {
                    match button {
                        TrackHeaderButton::Automation => {
                            // T2707 (see the pass comment above): the
                            // drag gate is read from `state` here, so
                            // a still-latched drag of any kind blocks
                            // the toggle (and its report).
                            if !state.is_dragging()
                                && !state.is_dragging_transition_handle()
                                && !state.is_dragging_fade_handle()
                                && !state.is_dragging_gain_line()
                                && !state.is_dragging_automation_point()
                            {
                                state.toggle_automation_expanded(track);
                                outcome.header_toggled =
                                    Some(TrackHeaderPress { track, button });
                            }
                        }
                        TrackHeaderButton::Mute
                        | TrackHeaderButton::Solo
                        | TrackHeaderButton::Lock
                        | TrackHeaderButton::Eye => {
                            state.toggle_track_header_button(track, button);
                            outcome.header_toggled = Some(TrackHeaderPress { track, button });
                        }
                    }
                }
            }
        }

        // ---- interaction: ruler (seek) ----
        // T1487 click decision: the waveform overview strip is
        // paint-only — it gets no `interact`/id of its own, and its
        // rect is disjoint from every clip rect (shifted below the
        // ruler) and track-header button rect (left gutter), so a
        // strip click/drag can never select, drag or trim a clip.
        // The canvas `click_and_drag` allocation underneath would
        // only claim focus for such a click. Instead, this ruler
        // interact rect is extended upward to cover the strip
        // (`canvas.min.y .. ruler_rect.max.y`), so clicks/drags on
        // the strip seek exactly like ruler clicks through the same
        // `seek_from_x` path and widget below. Painting still uses
        // `ruler_rect` alone, so ticks/markers stay on the ruler.
        // T2246 (#1): the seek rect starts at the frozen gutter's
        // right edge, not at the (scrolled) time-zero x, so the
        // header corner above the gutter never seeks.
        let ruler_interact_rect = Rect::from_min_max(
            Pos2::new(origin_x.max(frozen_header_right_x), canvas.min.y),
            ruler_rect.max,
        );
        let ruler_response = ui.interact(
            ruler_interact_rect,
            Id::new("timeline.ruler"),
            Sense::click_and_drag(),
        );
        if ruler_response.has_focus() {
            any_timeline_widget_focused = true;
        }
        if ruler_response.clicked() || ruler_response.dragged() {
            if let Some(pos) = ui.input(|input| input.pointer.interact_pos()) {
                // T2246 (#3): scrubbing clamps to the real timeline
                // end (`ruler_end_sec`), not the viewport-wide
                // content width — clicking the blank ruler past the
                // last labelled tick lands on the end, and an empty
                // timeline (end `0.0`) stays at `0.0` instead of
                // seeking into phantom time. (`seek_from_x` itself
                // treats a `0.0` duration as unbounded, hence the
                // explicit empty branch; its pure-helper contract is
                // unchanged.) The entry playhead clamp above stays
                // viewport-wide, so a transport-driven playhead past
                // the clip end is not snapped back here.
                let sec = if ruler_end_sec > 0.0 {
                    seek_from_x(pos.x, origin_x, px_per_sec, ruler_end_sec)
                } else {
                    0.0
                };
                state.playhead_sec = sec;
                outcome.seeked_to = Some(sec);
            }
        }

        // ---- interaction: media-pool drag-and-drop (T2439, R5) ----
        // The pool panel runs before this bottom panel in the app's
        // `editor_ui`, and egui 0.29's payload
        // (`DragAndDrop::set_payload`, armed by the pool row
        // `dnd_set_drag_payload` on its `drag_started` frame)
        // persists in temp data until the pointer is released (or
        // Esc, which egui's end-of-pass clears without re-arming —
        // the source only sets it on the one `drag_started` frame,
        // so Esc cancels the drop). Reading it here therefore sees
        // the payload from the drag-start frame on, and on the
        // release frame — before egui's end-pass clears it — this
        // is the one place that can `take_payload` and report
        // `outcome.dropped_pool_item`. The target comes from the
        // same pointer conversions as clip drags (`pointer_sec` /
        // `drag_preview_track`'s row math, factored as
        // [`pool_drop_target`]); the ghost (painted below, after
        // the clips) is `blocked` when the interval overlaps a clip
        // on that track ([`pool_drop_overlaps`]) or the track is
        // locked ([`can_edit_track`], the same gate clip drags
        // use) — a blocked release is still reported so the caller
        // can reject it with an honest status instead of silence.
        let mut pool_drop_preview: Option<PoolDropPreview> = None;
        if let Some(payload) =
            egui::DragAndDrop::payload::<crate::media_pool::PoolDragPayload>(ui.ctx())
        {
            if let Some(pos) = ui.input(|input| input.pointer.interact_pos()) {
                if let Some((sec, track)) = pool_drop_target(
                    pos.x,
                    pos.y,
                    origin_x,
                    timeline_area_rect.min.x,
                    timeline_area_rect.max.x,
                    canvas.min.y,
                    rows,
                    px_per_sec,
                ) {
                    let duration_sec = {
                        let hinted = sanitize_non_negative(payload.duration_sec);
                        if hinted > 0.0 {
                            hinted
                        } else {
                            crate::media_pool::DEFAULT_MEDIA_CLIP_DURATION_SEC as f32
                        }
                    };
                    let blocked = !can_edit_track(state, track)
                        || pool_drop_overlaps(clips, sec, duration_sec, track);
                    pool_drop_preview = Some((sec, duration_sec, track, blocked));
                    if ui.input(|input| input.pointer.any_released()) {
                        if let Some(released) = egui::DragAndDrop::take_payload::<
                            crate::media_pool::PoolDragPayload,
                        >(ui.ctx())
                        {
                            outcome.dropped_pool_item = Some(PoolItemDrop {
                                media_id: released.media_id,
                                start_sec: sec,
                                track,
                            });
                        }
                    }
                }
            }
        }

        // ---- interaction: editing keys (delete / ripple-delete /
        // duplicate / split) + keyboard nudge (T900/T1044) +
        // selection cycling (T1044/T1067) + snap toggle (T1044) ----
        // Only while the timeline is hovered or any timeline widget
        // (canvas, a clip, the ruler, a track header) is focused
        // (`any_timeline_widget_focused`, T1039 — previously only the
        // canvas counted, so a Tab-focused clip left the keys dead),
        // and never while a *text edit* has focus (T2275, audit P0
        // #2: `focused_widget_is_text_edit`, mirroring transport —
        // egui's `wants_keyboard_input` is any-focus and cancelled
        // the T1039 arm). `Delete` alone is further scoped to the
        // canvas hovered-or-focused (`timeline_delete_allowed`,
        // T2275 audit P1 #4) so it cannot double-fire with the
        // keyframes panel's global Delete peek. At most one request
        // fires per frame, in
        // delete > duplicate > split order. This readonly variant only
        // reports them; `timeline_ui_vec` applies them to its `Vec`.
        // Exact-modifier dispatch (T749): plain `Delete` deletes,
        // `Shift+Delete` ripple-deletes, and `Shift`/`Alt` on the
        // `Ctrl`/`Cmd+D`/`B` chords (or `Ctrl`/`Cmd`/`Alt` on `Delete`)
        // are no-ops — see `apply_timeline_editing_key_presses`.
        // Keyboard nudge (T900, Alt rewire T1044): `Alt+Left`/`Right`
        // moves the selected clip one frame and `Alt+Shift+...` one
        // second (see `keyboard_alt_nudge_delta_sec`); without `Alt`
        // the T900 rows apply (plain arrows one frame, `Shift+...` one
        // second — see `keyboard_nudge_delta_sec`). The Alt helper is
        // tried first when `Alt` is held because transport never
        // consumes Alt chords, while plain/Shift arrows reach this
        // widget only when transport yields them (T962). This variant
        // takes `&[TimelineClip]`, so the move is reported as
        // `preview_move` + `moved_clip` together
        // (`apply_keyboard_nudge_to_outcome`) and painted this frame
        // via `paint_ranges`; the mutating variants apply it via
        // `apply_move_and_trim`. `TimelineState` carries no fps, so the
        // widget passes the 30 fps default. An editing/freeze request
        // or an active/just-finished drag this frame wins over every
        // key below: the nudge never overwrites a drag's preview/final
        // report, whose start the readonly slice does not reflect yet.
        // Within a frame a landed nudge suppresses both of the
        // remaining keys; cycling and the snap toggle are independent
        // state-only flips and may both act on one frame. Plain
        // `[`/`]` cycle the selection in temporal order
        // (`start_sec`, then slice index), clamped with no wrap
        // (see `keyboard_selection_cycle_target_temporal` /
        // `cycled_selection_temporal`; T1067 rewired this from
        // T1044's slice-index cycling),
        // applied to `state.selected` via `select_clip` exactly like a
        // click-select — the end-of-frame outcome diff below then sets
        // `selected`/`selection_changed` (pattern: state mutate +
        // outcome mirror, as `app.rs` already reads `outcome.selected`).
        // Plain `N` flips `state.snap_enabled` (see
        // `snap_toggle_requested`); both are state-only, with no
        // undo/dirty. The `N`/`B`/`Esc` toggles below are fed only
        // non-repeat presses (`key_pressed_non_repeat`, T2275 audit
        // P1 #4) so holding a toggle key cannot flip-flop it on OS
        // repeats; the editing/nudge keys above keep `key_pressed`
        // repeat semantics. Blade tool (MIGRATION 3.4.3): plain `B` toggles
        // `state.tool` Select <-> Blade and plain `Esc` returns it to
        // Select (see `tool_after_blade_key` / `tool_after_escape_key`,
        // exact modifiers like the cycling rows; `Ctrl`/`Cmd+B`
        // above remains split-at-playhead and never toggles). Other
        // tool modes (`R`/`Shift+N`/`U`/`Y`) are Phase 3 and
        // deliberately unbound here.
        let timeline_keys_active = timeline_keys_allowed(
            canvas_response.hovered(),
            any_timeline_widget_focused,
            focused_widget_is_text_edit(ui.ctx()),
        );
        if timeline_keys_active {
            let (
                delete_pressed,
                d_pressed,
                b_pressed,
                b_toggle_pressed,
                left_pressed,
                right_pressed,
                bracket_left_pressed,
                bracket_right_pressed,
                n_pressed,
                escape_pressed,
                cmd,
                alt,
                shift,
            ) = ui.input(|input| {
                let modifiers = &input.modifiers;
                (
                    input.key_pressed(Key::Delete),
                    input.key_pressed(Key::D),
                    // `b_pressed` (repeat-inclusive) feeds only the
                    // `Ctrl`/`Cmd+B` split dispatch below;
                    // `b_toggle_pressed` (non-repeat only, T2275)
                    // feeds the plain-`B` blade toggle, so holding
                    // `B` toggles once instead of flip-flopping.
                    input.key_pressed(Key::B),
                    key_pressed_non_repeat(&input.events, Key::B),
                    input.key_pressed(Key::ArrowLeft),
                    input.key_pressed(Key::ArrowRight),
                    // egui 0.29 names: `[` is `OpenBracket`, `]` is
                    // `CloseBracket` (there are no `BracketLeft/Right`).
                    input.key_pressed(Key::OpenBracket),
                    input.key_pressed(Key::CloseBracket),
                    // T2275 (audit P1 #4): the snap toggle and the
                    // blade->Select `Esc` are toggles/state flips,
                    // so OS repeats must not re-fire them.
                    key_pressed_non_repeat(&input.events, Key::N),
                    key_pressed_non_repeat(&input.events, Key::Escape),
                    modifiers.ctrl || modifiers.command || modifiers.mac_cmd,
                    modifiers.alt,
                    modifiers.shift,
                )
            });
            // T2275 (audit P1 #4): `Delete`/`Shift+Delete` answer
            // only from the canvas itself (hovered or focused, like
            // the pre-T1039 gate), not from any remembered
            // clip/ruler/header focus — otherwise a Delete pressed
            // while the keyframes panel is in use deletes both the
            // selected clip and the selected keyframe. Masking here
            // (before the priority dispatch) leaves duplicate/split
            // untouched.
            let delete_pressed = delete_pressed
                && timeline_delete_allowed(
                    canvas_response.hovered(),
                    canvas_response.has_focus(),
                );
            apply_timeline_editing_key_presses(
                delete_pressed,
                d_pressed,
                b_pressed,
                cmd,
                alt,
                shift,
                state.selected.is_some(),
                &mut outcome,
            );
            // Track lock (T1767): `Delete`/`Shift+Delete` on a
            // locked track's selected clip emit nothing (a stale
            // selection likewise clears the flags). Duplicate/split
            // dispatch above is untouched, and `delete_selected` /
            // `ripple_delete_selected` re-check the lock when the
            // vec variant applies a request.
            if outcome.delete_requested || outcome.ripple_delete_requested {
                let selected_editable = state
                    .selected
                    .and_then(|selected| clips.get(selected))
                    .is_some_and(|clip| can_edit_track(state, clip.track));
                if !selected_editable {
                    outcome.delete_requested = false;
                    outcome.ripple_delete_requested = false;
                }
            }
            if state.drag.is_none()
                && outcome.preview_move.is_none()
                && outcome.moved_clip.is_none()
                && !outcome.delete_requested
                && !outcome.ripple_delete_requested
                && !outcome.duplicate_requested
                && !outcome.split_requested
                && !outcome.freeze_requested
            {
                // Alt nudge first (T1044): transport leaves Alt chords
                // unconsumed, so this path lands whether the canvas or
                // any other timeline widget holds focus. Without Alt,
                // the T900 plain/Shift rows run (they reach the widget
                // when transport yields the arrows, T962). Each helper
                // rejects the other's modifier, so one chord can never
                // nudge twice.
                let delta_sec = if alt {
                    keyboard_alt_nudge_delta_sec(
                        left_pressed,
                        right_pressed,
                        shift,
                        alt,
                        cmd,
                        crate::transport::DEFAULT_FPS,
                    )
                } else {
                    keyboard_nudge_delta_sec(
                        left_pressed,
                        right_pressed,
                        shift,
                        alt,
                        cmd,
                        crate::transport::DEFAULT_FPS,
                    )
                };
                let mut nudged = None;
                // Track lock (T1767): the same trivial keyboard gate
                // as Delete above — a nudge never moves a clip on a
                // locked track (selection cycling below still runs).
                let selected_editable = state
                    .selected
                    .and_then(|selected| clips.get(selected))
                    .is_some_and(|clip| can_edit_track(state, clip.track));
                if let Some(delta) = delta_sec.filter(|_| selected_editable) {
                    nudged = apply_keyboard_nudge_to_outcome(
                        state.selected,
                        clips,
                        delta,
                        &mut outcome,
                    );
                }
                if let Some(mv) = nudged {
                    if let Some(clip) = clips.get(mv.clip_index) {
                        paint_ranges[mv.clip_index] =
                            Some((mv.start_sec, clip.duration_sec, mv.track));
                    }
                } else {
                    // No nudge landed this frame (no arrow chord, a
                    // rejected chord, or nothing selected to nudge):
                    // selection cycling, then the snap toggle and the
                    // blade-tool keys. All are state-only and run
                    // under the same
                    // drag/editing-request guard as the nudge above.
                    // Cycling writes `state.selected` via `select_clip`,
                    // exactly like the click-select in the clip loop;
                    // `outcome.selected`/`selection_changed` are derived
                    // from `state.selected` at the end of this fn (and
                    // re-derived in `timeline_ui_vec`), so `app.rs`
                    // sees the new selection through `outcome.selected`
                    // with no new outcome fields.
                    if let Some(target) = keyboard_selection_cycle_target_temporal(
                        bracket_left_pressed,
                        bracket_right_pressed,
                        shift,
                        alt,
                        cmd,
                        state.selected,
                        clips,
                    ) {
                        state.select_clip(clips, target);
                    }
                    if snap_toggle_requested(n_pressed, shift, alt, cmd) {
                        state.snap_enabled = !state.snap_enabled;
                    }
                    // Blade toggle (MIGRATION 3.4.3): plain `B`
                    // toggles Select <-> Blade, then plain `Esc`
                    // returns to Select (cancel wins if both land in
                    // one frame). State-only, like the snap toggle
                    // above; `Ctrl`/`Cmd+B` never reaches here as a
                    // toggle (it sets `split_requested`, excluded by
                    // this guard, and the helpers reject `cmd`).
                    // Fed the non-repeat `b_toggle_pressed` (T2275):
                    // the repeat-inclusive `b_pressed` above is only
                    // for the split dispatch.
                    state.tool =
                        tool_after_blade_key(state.tool, b_toggle_pressed, shift, alt, cmd);
                    state.tool =
                        tool_after_escape_key(state.tool, escape_pressed, shift, alt, cmd);
                }
            }
        }

        // ---- painting (after interaction, so playhead/selection win) ----
        // Scope the `painter` borrow so it ends before the `&mut Ui`
        // overview painting below (`Ui::painter()` returns `&Painter`
        // in egui 0.29); the playhead re-acquires it afterwards.
        // Paint order is unchanged.
        {
            let painter = ui.painter();
            painter.rect_filled(
                canvas,
                Rounding::same(4.0),
                palette.canvas_bg,
            );

            // Ruler background + baseline.
            painter.rect_filled(
                ruler_rect,
                Rounding::same(4.0),
                palette.ruler_bg,
            );
            painter.line_segment(
                [Pos2::new(ruler_rect.min.x, ruler_rect.max.y), ruler_rect.max],
                Stroke::new(1.0_f32, palette.border),
            );

            // Track row backgrounds.
            for track in 0..rows {
                let row = track_rect(track);
                if track % 2 == 0 {
                    painter.rect_filled(
                        row,
                        Rounding::ZERO,
                        palette.track_row_alt,
                    );
                }
                painter.line_segment(
                    [
                        Pos2::new(row.min.x, row.max.y),
                        Pos2::new(row.max.x, row.max.y),
                    ],
                    Stroke::new(1.0_f32, palette.grid_line),
                );
            }

            // (Track headers/corner/separator paint after the clips
            // and overview below — see the T2246 note at that site.)

            // Visible time range for painting culling
            // (PERF-AUDIT-T742 §1): computed once before the interaction
            // pass (T1210, Option A §4.1 — see the hoist site above)
            // and shared with the interaction cull, which now skips
            // fully-offscreen clips instead of hit-testing every clip.
            // This paint pass consumes `view_time_range` (and its
            // `view_start_sec`/`view_end_sec` parts) unchanged; the
            // recorded `paint_ranges` are untouched by the skips
            // below. Bounds are inclusive on both sides.

            // Ruler ticks + timecode labels. Culling point (ticks): each
            // loop starts at the first tick at/after the view start
            // (aligned up to its step multiple) and stops past the view
            // end, instead of accumulating from 0 over the full content;
            // the `ruler_end_sec` bound (T2246 #3: the real timeline
            // end, not the viewport-wide content width, so an empty
            // timeline paints only the `00:00` tick) and the
            // `MAX_TICKS` hard cap remain as safety bounds (the cap
            // still binds when the view is the unbounded full range of
            // an invalid zoom).
            // T2395: labelled (major) ticks use the canonical f64
            // label step (>= 48px spacing); minor ticks below keep
            // their independent subdivision of that step.
            let major_step = ruler_label_step_sec(f64::from(px_per_sec)) as f32;
            let minor_step = if major_step > 1.0 && px_per_sec >= 10.0 {
                1.0
            } else {
                major_step
            };
            // Playhead x for the label-clearance shift (T2246 #8);
            // the playhead block below recomputes it for its own paint.
            let playhead_x = x_at_sec(state.playhead_sec, origin_x, px_per_sec);
            if minor_step < major_step {
                let mut tick = first_tick_at_or_after(view_start_sec, minor_step);
                let mut count = 0usize;
                while tick <= view_end_sec && tick <= ruler_end_sec && count < MAX_TICKS {
                    let x = x_at_sec(tick, origin_x, px_per_sec);
                    painter.line_segment(
                        [
                            Pos2::new(x, ruler_rect.max.y),
                            Pos2::new(x, ruler_rect.max.y - 5.0),
                        ],
                        Stroke::new(1.0_f32, palette.minor_tick),
                    );
                    tick += minor_step;
                    count += 1;
                }
            }
            {
                let mut tick = first_tick_at_or_after(view_start_sec, major_step);
                let mut count = 0usize;
                while tick <= view_end_sec && tick <= ruler_end_sec && count < MAX_TICKS {
                    let x = x_at_sec(tick, origin_x, px_per_sec);
                    painter.line_segment(
                        [
                            Pos2::new(x, ruler_rect.max.y),
                            Pos2::new(x, ruler_rect.max.y - 10.0),
                        ],
                        Stroke::new(1.0_f32, palette.major_tick),
                    );
                    // T2246 (#8/#1): shift the label clear of the
                    // playhead triangle when the tick is under the
                    // playhead, and skip labels whose tick is hidden
                    // under the frozen header gutter (their glyphs
                    // would otherwise fragment into the timeline at
                    // the gutter edge).
                    let label_x = ruler_tick_label_x(x, playhead_x);
                    if label_x >= frozen_header_right_x {
                        painter.text(
                            Pos2::new(label_x, ruler_rect.min.y + 3.0),
                            Align2::LEFT_TOP,
                            format_timecode(tick),
                            FontId::monospace(10.0),
                            palette.tick_label,
                        );
                    }
                    tick += major_step;
                    count += 1;
                }
            }

            // Markers (T601): a diamond (with a stem to the ruler
            // baseline) at each `state.markers` entry whose sanitized
            // time lies within the painted timeline, in the marker's own
            // colour; hovering the diamond's ruler column shows its
            // label via the hover response's tooltip. The hit rect is
            // hover-sense only, so ruler click/drag seeking underneath
            // is unaffected.
            let marker_center_y = ruler_rect.max.y - MARKER_DIAMOND_HALF_SIZE_PX - 2.0;
            for (index, marker) in state.markers.iter().enumerate() {
                // Culling point (markers): skip markers outside the
                // visible ruler time range (inclusive at both edges)
                // before forming any shape/hover text; the existing
                // content-end and full-ruler x checks remain as safety.
                let marker_sec = marker_time_sec(marker);
                if marker_sec > content_duration
                    || marker_sec < view_start_sec
                    || marker_sec > view_end_sec
                {
                    continue;
                }
                let x = marker_x(marker, origin_x, px_per_sec);
                // `x < frozen_header_right_x` (T2246 #1): a marker
                // scrolled under the frozen gutter must not paint or
                // hover there (its diamond would sit on the headers).
                if !x.is_finite()
                    || x < ruler_rect.min.x
                    || x > ruler_rect.max.x
                    || x < frozen_header_right_x
                {
                    continue;
                }
                let fill = marker_paint_color(marker);
                painter.line_segment(
                    [
                        Pos2::new(x, marker_center_y),
                        Pos2::new(x, ruler_rect.max.y),
                    ],
                    Stroke::new(1.0_f32, fill),
                );
                painter.add(Shape::convex_polygon(
                    marker_diamond_points(x, marker_center_y, MARKER_DIAMOND_HALF_SIZE_PX).to_vec(),
                    fill,
                    Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
                ));
                let response = ui.interact(
                    marker_hit_rect(x, ruler_rect),
                    Id::new(("timeline.marker", index)),
                    Sense::hover(),
                );
                if response.hovered() {
                    response.on_hover_text(marker_hover_text(marker));
                }
            }

            // Beat markers (T2626, MIGRATION 3.4.12 remainder; native
            // slice of web `BeatMarkerOverlay`): a small subtle
            // triangle on the ruler baseline per `state.beat_markers`
            // entry in the visible range, in the web overlay's orange
            // ramp ([`beat_marker_paint_color`]); downbeats paint the
            // larger triangle plus a dot at its apex. Painted here —
            // after the ruler ticks/labels and markers above, before
            // the clips — so ticks stay readable under the triangles
            // and no beat paint enters the track rows (web paints
            // full-height lines; this slice is ruler-only). Culling
            // mirrors the marker loop: invalid times are skipped by
            // [`beat_marker_time_sec`] (never collapsed to zero),
            // times past the painted timeline end or outside the
            // visible range skip, and [`beat_marker_x`] applies the
            // frozen-gutter/canvas rules. An empty `beat_markers`
            // (the default — app.rs does not feed this field yet, see
            // [`TimelineState::beat_markers`]) iterates zero times and
            // paints exactly as before.
            for beat in &state.beat_markers {
                let Some(beat_sec) = beat_marker_time_sec(beat) else {
                    continue;
                };
                if beat_sec > content_duration
                    || beat_sec < view_start_sec
                    || beat_sec > view_end_sec
                {
                    continue;
                }
                let Some(x) = beat_marker_x(
                    beat,
                    origin_x,
                    px_per_sec,
                    canvas,
                    frozen_header_right_x,
                ) else {
                    continue;
                };
                if x < ruler_rect.min.x || x > ruler_rect.max.x {
                    continue;
                }
                let points = beat_marker_tick_points(x, ruler_rect, beat.is_downbeat);
                painter.add(Shape::convex_polygon(
                    points.to_vec(),
                    beat_marker_paint_color(beat.is_downbeat),
                    Stroke::NONE,
                ));
                if beat.is_downbeat {
                    painter.circle_filled(
                        points[2],
                        BEAT_DOWNBEAT_DOT_RADIUS_PX,
                        beat_marker_paint_color(true),
                    );
                }
            }

            // Empty timeline (T2222): with no clips to paint, centre a
            // muted hint in the track-row area (right of the header
            // gutter, below the ruler) instead of leaving a blank void
            // under the ruler for new users. Painted here — before the
            // clip loop below (empty in this branch) and before the
            // playhead, which still paints on top afterwards — so
            // playhead logic is untouched. Style follows the ruler
            // labels above (`FontId` + muted grey), one size up.
            if let Some(hint) = empty_timeline_hint(clips.len()) {
                let hint_rect = Rect::from_min_max(
                    Pos2::new(origin_x, ruler_rect.max.y),
                    Pos2::new(canvas.max.x, canvas.max.y),
                );
                painter.text(
                    hint_rect.center(),
                    Align2::CENTER_CENTER,
                    hint,
                    FontId::proportional(12.0),
                    palette.hint_text,
                );
            }

            // Clips. Linked selection (T615): every clip in the linked
            // group around the primary selection paints highlighted
            // alongside it; the trim grab-zone hints below stay on the
            // primary clip only. Multi-selection (T2056): the outline
            // below additionally covers every `selection_set` member
            // (same white stroke, via `clip_is_selection_outlined`);
            // the lightened fill stays primary/linked-only and
            // non-members are not dimmed.
            let linked = state.linked_indices(clips);
            let mut linked_highlight = vec![false; clips.len()];
            for &linked_index in &linked {
                if linked_index < linked_highlight.len() {
                    linked_highlight[linked_index] = true;
                }
            }
            for (index, clip) in clips.iter().enumerate() {
                let (start_sec, duration_sec, paint_track) = paint_ranges[index]
                    .unwrap_or((clip.start_sec, clip.duration_sec, clip.track));
                // Culling point (clips, painting only): skip clips whose
                // painted-range interval (the drag/trim preview range
                // when present, else the clip's own) lies fully outside
                // the visible time range; edge-touching clips paint.
                // This test is still needed after the T1210 interaction
                // cull: exempt-but-offscreen clips (dragged preview,
                // selected with open menu, focused) were interacted
                // above but must not paint offscreen, exactly as
                // before. Non-exempt offscreen clips reach here with
                // `paint_ranges[index] == None` and cull on their own
                // range.
                if !intersects_viewport(start_sec, start_sec + duration_sec, view_time_range) {
                    continue;
                }
                let rect = clip_pixel_rect(start_sec, duration_sec, paint_track);
                let is_primary = state.selected == Some(index);
                let is_selected = linked_highlight[index];
                // T2056: outline-only multi-selection extension — the
                // `is_selected` fill above is unchanged.
                let is_outlined = clip_is_selection_outlined(state, index, &linked);
                let mut fill = if is_selected {
                    lighten(clip.color, 0.18)
                } else {
                    clip.color
                };
                if state.track_hidden(paint_track) {
                    // Eye off in the (painted) track header: dimmed.
                    fill = darken(fill, 0.45);
                }
                painter.rect_filled(rect, Rounding::same(3.0), fill);
                // Filmstrip thumbnails (T612): the clip's one texture
                // repeated per segment cell across the rect, under the
                // waveform bars and label below (the web filmstrip paints
                // at 70% opacity, hence the tint). The caller keeps the
                // owning `TextureHandle` alive (see the `thumb` field).
                if let Some(thumb) = clip.thumb {
                    for_each_cell_rect(rect, THUMB_CELL_WIDTH_PX, |cell_rect| {
                        painter.image(
                            thumb,
                            cell_rect,
                            // Full-texture UV rect (0..=1); Pos2 has no ONE const in 0.29.
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::from_white_alpha(179),
                        );
                    });
                }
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
                    for_each_peak_bar_rect(visible_peaks, rect, |bar_rect| {
                        painter.rect_filled(bar_rect, Rounding::ZERO, bar_color);
                    });
                }
                // Keyframe diamonds (T602): one small high-contrast diamond
                // per keyframe along the clip's bottom edge, on top of the
                // waveform bars and under the outline below. Fractions are
                // against the clip's own duration, so during a trim preview
                // the diamonds stretch with the painted rect like the peaks.
                for_each_keyframe_diamond(
                    rect,
                    clip.duration_sec,
                    &clip.keyframe_secs,
                    KEYFRAME_DIAMOND_HALF_SIZE_PX,
                    |diamond| {
                        painter.add(Shape::convex_polygon(
                            diamond.to_vec(),
                            Color32::WHITE,
                            Stroke::new(1.0_f32, Color32::from_black_alpha(160)),
                        ));
                    },
                );
                // Fade envelope (T2623): the web `AudioClipFade`
                // overlay — a translucent polygon under the gain
                // line, over the fill/peaks/diamonds and under the
                // outline below. Durations are the drag preview's
                // while this clip's grip is being dragged, else the
                // clip's stored (sanitized) pair; the fraction is
                // against the *painted* duration, so a trim preview
                // stretches the envelope with the rect like the
                // peaks. The polygon closes the polyline down to the
                // rect's bottom corners — the region under a
                // min-of-linear-ramps envelope is convex, so
                // `convex_polygon` triangulates it exactly. Colours
                // mirror web (fill ≈12% opacity, 1.2px line) in white
                // so they read on any clip colour.
                let (paint_fade_in_sec, paint_fade_out_sec) =
                    match state.fade_drag.filter(|drag| drag.clip_index == index) {
                        Some(drag) => (drag.preview_fade_in_sec, drag.preview_fade_out_sec),
                        None => clip.sanitized_fade_durations_sec(),
                    };
                let fade_envelope = fade_envelope_points(
                    rect,
                    duration_sec,
                    paint_fade_in_sec,
                    paint_fade_out_sec,
                );
                if fade_envelope.len() >= 2 {
                    let mut polygon = fade_envelope.clone();
                    polygon.push(Pos2::new(rect.max.x, rect.max.y - 1.0));
                    polygon.push(Pos2::new(rect.min.x, rect.max.y - 1.0));
                    painter.add(Shape::convex_polygon(
                        polygon,
                        Color32::from_white_alpha(31),
                        Stroke::NONE,
                    ));
                    let envelope_stroke =
                        Stroke::new(1.2_f32, Color32::from_white_alpha(204));
                    for segment in fade_envelope.windows(2) {
                        painter.line_segment([segment[0], segment[1]], envelope_stroke);
                    }
                }
                // Gain line (T2708): the web `ClipGainLine` overlay
                // in scalar form — a horizontal line across the clip
                // body at the clip gain's dB-scale height (see
                // `clip_gain_line_points`; no line on too-narrow
                // clips, mirroring the web width skip), over the
                // fade envelope and under the outline below.
                // Durations/ranges are the clip's painted ones (a
                // trim preview stretches the line with the rect like
                // the peaks); the gain is the drag preview's while
                // this clip's line is being dragged, else the clip's
                // stored (sanitized) volume. Painted in white over a
                // thin dark underlay so it reads on any clip colour,
                // at the web line's 1.6px weight.
                let paint_volume =
                    match state.gain_drag.filter(|drag| drag.clip_index == index) {
                        Some(drag) => drag.preview_volume,
                        None => clip.sanitized_volume(),
                    };
                let gain_line = clip_gain_line_points(rect, paint_volume);
                if gain_line.len() >= 2 {
                    painter.line_segment(
                        [gain_line[0], gain_line[1]],
                        Stroke::new(2.6_f32, Color32::from_black_alpha(90)),
                    );
                    painter.line_segment(
                        [gain_line[0], gain_line[1]],
                        Stroke::new(1.6_f32, Color32::from_white_alpha(230)),
                    );
                }
                if is_outlined {
                    painter.rect_stroke(
                        rect,
                        Rounding::same(3.0),
                        Stroke::new(2.0_f32, Color32::WHITE),
                    );
                } else {
                    painter.rect_stroke(
                        rect,
                        Rounding::same(3.0),
                        Stroke::new(1.0_f32, Color32::from_black_alpha(90)),
                    );
                }
                if is_primary {
                    // Trim grab-zone hints just inside both edges.
                    let handle_stroke = Stroke::new(2.0_f32, Color32::from_white_alpha(160));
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
                // Fade grips (T2623): small corner triangles at the
                // clip's top corners (see `fade_handle_triangle_points`),
                // painted on every clip like the transition grips —
                // a side with a fade (or the side being dragged)
                // paints bright, a fadeless side paints faint so the
                // drag-to-create affordance still reads. Interaction
                // (and its lock/blade gates) lives in the fade-handle
                // pass above; painting is ungated, mirroring the
                // transition grips.
                for edge in [FadeHandleEdge::Head, FadeHandleEdge::Tail] {
                    let (edge_fade_sec, is_dragged_edge) = match edge {
                        FadeHandleEdge::Head => (
                            paint_fade_in_sec,
                            matches!(
                                state.fade_drag,
                                Some(drag)
                                    if drag.clip_index == index
                                        && drag.edge == FadeHandleEdge::Head
                            ),
                        ),
                        FadeHandleEdge::Tail => (
                            paint_fade_out_sec,
                            matches!(
                                state.fade_drag,
                                Some(drag)
                                    if drag.clip_index == index
                                        && drag.edge == FadeHandleEdge::Tail
                            ),
                        ),
                    };
                    let grip_alpha = if is_dragged_edge || edge_fade_sec > 0.0 {
                        204
                    } else {
                        70
                    };
                    painter.add(Shape::convex_polygon(
                        fade_handle_triangle_points(rect, edge).to_vec(),
                        Color32::from_white_alpha(grip_alpha),
                        Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
                    ));
                }
                // Label plus the `×2.0`-style speed badge at non-normal
                // rates (see `TimelineClip::display_label`); an empty
                // display text (no label, normal speed) paints nothing.
                // T2446: labels paint from `CLIP_LABEL_MIN_WIDTH_PX`
                // (24px; was a `> 44.0`px gate leaving low-zoom clips
                // anonymous bars), truncated to fit
                // `rect.width() - CLIP_LABEL_INSET_PX` via
                // `truncate_clip_label`. The full label is measured
                // with the real fonts (`Painter::layout_no_wrap`,
                // egui 0.29) and paints byte-identical to the old
                // path when it fits; when it does not, the measured
                // average char width feeds `truncate_clip_label`
                // (falling back to `CLIP_LABEL_CHAR_WIDTH_FACTOR *
                // CLIP_LABEL_FONT_SIZE` px/char), and a short
                // measurement loop drops characters while the
                // truncated candidate still measures too wide (a
                // wide-glyph prefix can exceed the string average).
                if rect.width() >= CLIP_LABEL_MIN_WIDTH_PX {
                    let display_text_cow = clip.display_label();
                    let display_text: &str = &display_text_cow;
                    if !display_text.is_empty() {
                        let font_id = FontId::proportional(CLIP_LABEL_FONT_SIZE);
                        let label_color = text_color_for(fill);
                        let avail_width = rect.width() - CLIP_LABEL_INSET_PX;
                        let full_width = painter
                            .layout_no_wrap(display_text.to_string(), font_id.clone(), label_color)
                            .size()
                            .x;
                        let paint_text: Cow<'_, str> = if full_width <= avail_width {
                            Cow::Borrowed(display_text)
                        } else {
                            let char_count = display_text.chars().count();
                            let char_px = if char_count > 0
                                && full_width.is_finite()
                                && full_width > 0.0
                            {
                                full_width / (char_count as f32)
                            } else {
                                CLIP_LABEL_FONT_SIZE * CLIP_LABEL_CHAR_WIDTH_FACTOR
                            };
                            let mut truncated =
                                truncate_clip_label(display_text, avail_width, char_px);
                            while !truncated.is_empty()
                                && painter
                                    .layout_no_wrap(truncated.clone(), font_id.clone(), label_color)
                                    .size()
                                    .x
                                    > avail_width
                            {
                                match truncated.strip_suffix('…') {
                                    Some(prefix) => {
                                        let mut prefix = prefix.to_string();
                                        prefix.pop();
                                        truncated = if prefix.is_empty() {
                                            String::new()
                                        } else {
                                            prefix + "…"
                                        };
                                    }
                                    None => {
                                        truncated.pop();
                                    }
                                }
                            }
                            Cow::Owned(truncated)
                        };
                        if !paint_text.is_empty() {
                            painter.text(
                                Pos2::new(rect.min.x + 6.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                paint_text.as_ref(),
                                font_id,
                                label_color,
                            );
                        }
                    }
                }
            }

            // Media-pool drop ghost (T2439, R5): translucent rect at
            // the [`pool_drop_target`] the pointer is currently over
            // (computed in the interaction pass above), sized by the
            // payload duration hint via the same `clip_pixel_rect`
            // math as real clips — green when the drop would land,
            // red when it is blocked (overlap on the track or a
            // locked track; a blocked release is still reported for
            // the caller to reject with a status). Painted after
            // the clips so it reads over them, before the transition
            // spans/overview/playhead below. Empty outside a valid
            // target, so non-drag frames paint exactly as before.
            if let Some((start_sec, duration_sec, track, blocked)) = pool_drop_preview {
                let rect = clip_pixel_rect(start_sec, duration_sec, track).intersect(canvas);
                if rect.width() > 0.0 && rect.height() > 0.0 {
                    let (fill, stroke_color) = if blocked {
                        (
                            Color32::from_rgba_unmultiplied(220, 70, 60, 70),
                            Color32::from_rgb(220, 70, 60),
                        )
                    } else {
                        (
                            Color32::from_rgba_unmultiplied(70, 200, 120, 70),
                            Color32::from_rgb(70, 200, 120),
                        )
                    };
                    painter.rect_filled(rect, Rounding::same(3.0), fill);
                    painter.rect_stroke(
                        rect,
                        Rounding::same(3.0),
                        Stroke::new(1.5_f32, stroke_color),
                    );
                }
            }

            // Transition spans (T2329, MIGRATION 3.6.4): a
            // translucent amber overlay (plus edge lines at both
            // ends) per `state.transition_spans` entry, painted
            // after the clips above — so a transition zone crossing
            // a cut boundary is visible over both neighbouring
            // clips (and over any gap between them) instead of
            // being invisible as before — and before the overview,
            // track headers and playhead below, which still paint
            // on top. Spans on a track at/past the painted rows are
            // skipped; the rect itself is clipped to the canvas by
            // `transition_span_rect`. An empty `transition_spans`
            // (the default) iterates zero times and paints exactly
            // as before T2329.
            for (span_index, &(span_start_sec, span_end_sec, span_track)) in
                state.transition_spans.iter().enumerate()
            {
                if span_track >= rows {
                    continue;
                }
                // T2507: the span being grip-dragged paints at its
                // preview window (cut/alignment snapshotted in the
                // drag state) instead of its stored bounds.
                let span_drag = state
                    .transition_drag
                    .filter(|drag| drag.span_index == span_index);
                let (paint_start_sec, paint_end_sec) = match span_drag {
                    Some(drag) => transition_span_window_for_duration(
                        drag.cut_sec,
                        drag.preview_duration_sec,
                        drag.alignment,
                    ),
                    None => (span_start_sec, span_end_sec),
                };
                let Some(rect) = transition_span_rect(
                    paint_start_sec,
                    paint_end_sec,
                    span_track,
                    origin_x,
                    px_per_sec,
                    canvas.min.y,
                    canvas,
                ) else {
                    continue;
                };
                painter.rect_filled(rect, Rounding::same(3.0), transition_span_fill_color());
                let edge_stroke = Stroke::new(1.0_f32, transition_span_edge_color());
                painter.line_segment(
                    [
                        Pos2::new(rect.min.x, rect.min.y),
                        Pos2::new(rect.min.x, rect.max.y),
                    ],
                    edge_stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(rect.max.x, rect.min.y),
                        Pos2::new(rect.max.x, rect.max.y),
                    ],
                    edge_stroke,
                );
                // T2507 grips: the movable edges (both for Center,
                // only the free edge for Start/End) paint as solid
                // edge-colour bars over the span ends so the drag
                // affordance reads at a glance. The alignment comes
                // from the drag snapshot while dragging this span,
                // else from the same resolve the interaction pass
                // uses; an unresolvable span paints no grips.
                let grip_alignment = match span_drag {
                    Some(drag) => Some(drag.alignment),
                    None => resolve_transition_span(
                        clips,
                        span_start_sec,
                        span_end_sec,
                        span_track,
                    )
                    .map(|resolved| resolved.alignment),
                };
                if let Some(grip_alignment) = grip_alignment {
                    for edge in [
                        TransitionHandleEdge::Left,
                        TransitionHandleEdge::Right,
                    ] {
                        if transition_handle_edge_draggable(edge, grip_alignment) {
                            painter.rect_filled(
                                transition_handle_rect(rect, edge),
                                Rounding::same(2.0),
                                transition_span_edge_color(),
                            );
                        }
                    }
                }
            }

            // Track automation lanes (T2635): per expanded track, a
            // translucent strip at the row bottom with the lane's
            // ends-held line (see `automation_lane_line_points`)
            // and one disc per sanitized point, over the clips and
            // transition spans above and under the peer playheads /
            // overview / headers / playhead below. The point being
            // dragged paints at its preview (`AutomationPointDrag`
            // snapshot). Lanes on tracks at/past the painted rows
            // or collapsed (`automation_expanded`) paint nothing;
            // points outside the visible time range are culled
            // (inclusive, like the clips). An empty
            // `automation_lanes` (the default) iterates zero times
            // and paints exactly as before T2635.
            for lane in &state.automation_lanes {
                if lane.track >= rows || !state.automation_expanded_for(lane.track) {
                    continue;
                }
                let Some(lane_rect) =
                    automation_lane_rect(lane.track, origin_x, canvas.min.y, canvas)
                else {
                    continue;
                };
                let lane_drag = state
                    .automation_drag
                    .filter(|drag| drag.track == lane.track && drag.kind == lane.kind);
                let effective_points = match lane_drag {
                    Some(drag) => automation_points_with_preview(
                        &lane.points,
                        lane.kind,
                        drag.point_index,
                        drag.preview,
                    ),
                    None => lane.sanitized_points(),
                };
                painter.rect_filled(
                    lane_rect,
                    Rounding::same(3.0),
                    automation_lane_fill_color(),
                );
                let line_color = automation_lane_line_color(lane.kind);
                let line_points = automation_lane_line_points(
                    &effective_points,
                    lane_rect,
                    origin_x,
                    px_per_sec,
                    lane.kind,
                );
                for segment in line_points.windows(2) {
                    painter.line_segment(
                        [segment[0], segment[1]],
                        Stroke::new(1.5_f32, line_color),
                    );
                }
                for point in &effective_points {
                    if !intersects_viewport(point.time_sec, point.time_sec, view_time_range) {
                        continue;
                    }
                    if let Some(center) = automation_point_pos(
                        *point,
                        lane_rect,
                        origin_x,
                        px_per_sec,
                        lane.kind,
                    ) {
                        painter.circle_filled(center, AUTOMATION_POINT_RADIUS_PX, line_color);
                    }
                }
                // Kind label at the strip's left edge (time zero),
                // skipped once scrolled under the frozen gutter
                // (the headers paint over that area below anyway).
                if lane_rect.min.x >= frozen_header_right_x {
                    painter.text(
                        Pos2::new(lane_rect.min.x + 4.0, lane_rect.center().y),
                        Align2::LEFT_CENTER,
                        lane.kind.label(),
                        FontId::proportional(9.0),
                        palette.hint_text,
                    );
                }
            }

            // Peer playheads (T2383, struct/flag form T2581): one
            // 1.5px line per `state.peer_playheads` entry down the
            // track rows (from the ruler baseline to the canvas
            // bottom) in the peer's paint colour
            // ([`PeerPlayhead::paint_color`]: explicit `color_rgb`
            // else the deterministic label hash), plus a triangle
            // on the ruler reusing the local playhead's dimensions
            // ([`PLAYHEAD_TRIANGLE_HALF_WIDTH_PX`] /
            // [`PLAYHEAD_TRIANGLE_HEIGHT_PX`], apex down from the
            // ruler's top edge exactly like the local marker below)
            // and — for a non-empty label — a name flag just right
            // of the triangle (`x + 3.0`, see
            // [`peer_playhead_label_x`]): text truncated to the
            // remaining canvas width and the flag char cap (see
            // [`peer_playhead_flag_text`]) on a filled flag rect in
            // the peer colour (see [`peer_playhead_flag_rect`]),
            // inked with [`text_color_for`] for contrast. Painted
            // here — after the clips and transition spans above,
            // before the overview strip and track headers
            // (disjoint areas: the line is below the ruler, the
            // triangle/flag in it, and under-gutter x is skipped),
            // and before the local playhead below, which still
            // paints last on top. Entries whose second is
            // non-finite/negative or whose x lands left of the frozen
            // header gutter or outside the canvas are skipped by
            // `peer_playhead_x`; an empty `peer_playheads` (the
            // default) iterates zero times and paints exactly as
            // before T2383.
            for peer in &state.peer_playheads {
                let Some(peer_x) = peer_playhead_x(
                    peer.time_sec,
                    origin_x,
                    px_per_sec,
                    canvas,
                    frozen_header_right_x,
                ) else {
                    continue;
                };
                let peer_color = peer.paint_color();
                painter.line_segment(
                    [
                        Pos2::new(peer_x, ruler_rect.max.y),
                        Pos2::new(peer_x, canvas.max.y),
                    ],
                    Stroke::new(1.5_f32, peer_color),
                );
                painter.add(Shape::convex_polygon(
                    vec![
                        Pos2::new(
                            peer_x - PLAYHEAD_TRIANGLE_HALF_WIDTH_PX,
                            ruler_rect.min.y,
                        ),
                        Pos2::new(
                            peer_x + PLAYHEAD_TRIANGLE_HALF_WIDTH_PX,
                            ruler_rect.min.y,
                        ),
                        Pos2::new(peer_x, ruler_rect.min.y + PLAYHEAD_TRIANGLE_HEIGHT_PX),
                    ],
                    peer_color,
                    Stroke::NONE,
                ));
                if !peer.label.is_empty() {
                    if let Some(label_x) = peer_playhead_label_x(peer_x, canvas) {
                        let flag_text = peer.flag_text(canvas.max.x - label_x);
                        if !flag_text.is_empty() {
                            if let Some(flag_rect) = peer_playhead_flag_rect(
                                label_x,
                                ruler_rect.min.y + 1.0,
                                &flag_text,
                                canvas,
                            ) {
                                painter.rect_filled(
                                    flag_rect,
                                    Rounding::same(2.0),
                                    peer_color,
                                );
                                painter.text(
                                    Pos2::new(
                                        flag_rect.min.x + PEER_PLAYHEAD_FLAG_PAD_PX,
                                        flag_rect.min.y + 1.0,
                                    ),
                                    Align2::LEFT_TOP,
                                    flag_text,
                                    FontId::proportional(PEER_PLAYHEAD_FLAG_FONT_SIZE),
                                    text_color_for(peer_color),
                                );
                            }
                        }
                    }
                }
            }

            // Waveform overview strip (T1487): paint-only mirrored
            // minimap merged from every clip's precomputed peaks (raw
            // `(start_sec, duration_sec)` spans, as clip painting uses),
            // painted after the ruler/clips above so nothing there can
            // overpaint it; the playhead below still paints on top,
            // across the strip. Viewport fractions come from the hoisted
            // `view_time_range` (T1210); the painter clamps them via
            // `overview_viewport_rect`. Bucket count matches the
            // painter's own column formula (`ceil(width)` capped at
            // `MAX_OVERVIEW_COLUMNS`) so merged peaks line up 1:1 with
            // pixel columns. An invalid `content_duration` paints the
            // empty-peaks center line only.
            painter.rect_filled(
                overview_rect,
                Rounding::ZERO,
                palette.ruler_bg,
            );
        }
        if content_duration.is_finite() && content_duration > 0.0 {
            let spans: Vec<OverviewPeakSpan<'_>> = clips
                .iter()
                .filter_map(|clip| {
                    clip.peaks
                        .as_deref()
                        .filter(|peaks| !peaks.is_empty())
                        .map(|peaks| (clip.start_sec, clip.duration_sec, peaks))
                })
                .collect();
            let buckets = (overview_rect.width().ceil() as usize)
                .min(crate::waveform::MAX_OVERVIEW_COLUMNS);
            let overview_peaks = crate::waveform::overview_peaks_from_spans(
                &spans,
                content_duration,
                buckets,
            );
            crate::waveform::paint_waveform_overview_in_rect(
                ui,
                overview_rect,
                &overview_peaks,
                view_start_sec / content_duration,
                view_end_sec / content_duration,
            );
        } else {
            crate::waveform::paint_waveform_overview_in_rect(ui, overview_rect, &[], 0.0, 0.0);
        }

        // Track headers in the left gutter (name + M/S/Lock/Eye/Auto
        // mini buttons; clicks are handled in the interaction pass above),
        // the header corner above them, and the gutter separator at
        // time zero. T2246 (#1): painted *after* the clips and the
        // overview strip above — with the gutter frozen at the
        // viewport's left edge, content (clip fills, overview, ruler
        // ticks) scrolls underneath it on screen, and painting the
        // headers last (but for the playhead) covers that underlay
        // exactly as the old disjoint layout did. Header rects are
        // counter-translated by `header_offset_x_px`
        // ([`frozen_track_header_rect`]); the corner translates by the
        // same offset; the separator pins to the gutter's right edge
        // once time zero has scrolled left of it.
        {
            let painter = ui.painter();
            // Header corner: gutter-width block above the headers,
            // spanning both the overview strip and the ruler heights
            // (T1487) so no canvas background shows beside either strip.
            // Paints `ruler_bg` (the legacy corner colour, distinct
            // from the track-header `header_bg` rows below).
            painter.rect_filled(
                Rect::from_min_size(
                    canvas.min,
                    Vec2::new(TRACK_HEADER_WIDTH, OVERVIEW_HEIGHT + RULER_HEIGHT),
                )
                .translate(Vec2::new(header_offset_x_px, 0.0)),
                Rounding::ZERO,
                palette.ruler_bg,
            );
            for track in 0..rows {
                let header_rect = frozen_track_header_rect(canvas.min, track, header_offset_x_px);
                painter.rect_filled(header_rect, Rounding::ZERO, palette.header_bg);
                painter.rect_stroke(
                    header_rect,
                    Rounding::ZERO,
                    Stroke::new(1.0_f32, Color32::from_black_alpha(90)),
                );
                painter.text(
                    Pos2::new(
                        header_rect.min.x + TRACK_HEADER_PADDING_PX,
                        header_rect.min.y + 2.0,
                    ),
                    Align2::LEFT_TOP,
                    header_name_text(&state.track_name(track)),
                    FontId::proportional(11.0),
                    palette.header_text,
                );
                for button in TrackHeaderButton::ALL {
                    let button_rect = track_header_button_rect(header_rect, button);
                    let active = state.track_header_button_active(track, button);
                    let fill = if active {
                        // Semantic indicator hues (mute/solo/lock/eye/automation)
                        // stay fixed in both themes.
                        track_header_button_active_color(button)
                    } else {
                        palette.header_button_inactive
                    };
                    painter.rect_filled(button_rect, Rounding::same(2.0), fill);
                    painter.rect_stroke(
                        button_rect,
                        Rounding::same(2.0),
                        Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
                    );
                    painter.text(
                        button_rect.center(),
                        Align2::CENTER_CENTER,
                        button.label(),
                        FontId::proportional(10.0),
                        text_color_for(fill),
                    );
                }
            }
            let separator_x = origin_x.max(frozen_header_right_x);
            painter.line_segment(
                [
                    Pos2::new(separator_x, canvas.min.y),
                    Pos2::new(separator_x, canvas.max.y),
                ],
                Stroke::new(1.0_f32, palette.border),
            );
        }

        // Playhead line + ruler marker, painted last (on top).
        // T2246 (#1): a playhead scrolled left of the frozen gutter
        // (`playhead_x < frozen_header_right_x`, i.e. its time is
        // before the visible timeline start) paints nothing instead
        // of striking through the header buttons; at zero scroll the
        // playhead sits exactly on `frozen_header_right_x` (the
        // gutter boundary) and still paints.
        {
            let painter = ui.painter();
            let playhead_x = x_at_sec(state.playhead_sec, origin_x, px_per_sec);
            if playhead_x >= frozen_header_right_x {
                let playhead_color = Color32::from_rgb(255, 64, 64);
                painter.line_segment(
                    [
                        Pos2::new(playhead_x, canvas.min.y),
                        Pos2::new(playhead_x, canvas.max.y),
                    ],
                    Stroke::new(2.0_f32, playhead_color),
                );
                let marker = Shape::convex_polygon(
                    vec![
                        Pos2::new(
                            playhead_x - PLAYHEAD_TRIANGLE_HALF_WIDTH_PX,
                            ruler_rect.min.y,
                        ),
                        Pos2::new(
                            playhead_x + PLAYHEAD_TRIANGLE_HALF_WIDTH_PX,
                            ruler_rect.min.y,
                        ),
                        Pos2::new(playhead_x, ruler_rect.min.y + PLAYHEAD_TRIANGLE_HEIGHT_PX),
                    ],
                    playhead_color,
                    Stroke::NONE,
                );
                painter.add(marker);
            }
        }
    });

    // T944: capture the horizontal offset egui ended the frame with.
    // `ScrollAreaOutput.state` is the persisted scroll `State`
    // (`state.offset.x`, positive = scrolled right, in egui 0.29) —
    // the pre-T944 code discarded the whole output here. Clamp it to
    // the scrollable range implied by the output (`content_size`
    // minus the inner (viewport) width, the same range egui clamps
    // its own state to at the end of `show`) so the stored value is
    // always finite and in range.
    let max_scroll_x_px =
        f64::from(scroll_output.content_size.x - scroll_output.inner_rect.width());
    state.scroll_x_px =
        clamp_scroll_x(f64::from(scroll_output.state.offset.x), max_scroll_x_px);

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

/// WCAG 2.x relative luminance of an (opaque) colour: each sRGB
/// channel is linearised (`c / 12.92` at or below 0.04045, otherwise
/// `((c + 0.055) / 1.055)^2.4`) and combined as
/// `0.2126 R + 0.7152 G + 0.0722 B`. Alpha is ignored — clip fills are
/// opaque `from_rgb` colours. Pure.
fn relative_luminance(color: Color32) -> f32 {
    let linearise = |channel: u8| {
        let c = channel as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linearise(color.r())
        + 0.7152 * linearise(color.g())
        + 0.0722 * linearise(color.b())
}

/// WCAG contrast ratio between two colours,
/// `(lighter + 0.05) / (darker + 0.05)` on their
/// `relative_luminance`s. Symmetric; identical colours give 1.0
/// and black against white gives 21.0. Pure.
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let (l1, l2) = (relative_luminance(a), relative_luminance(b));
    let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (lighter + 0.05) / (darker + 0.05)
}

/// Readable label colour on a fill: pure black or pure white,
/// whichever gives the higher WCAG [`contrast_ratio`] against the
/// fill (maximin). This replaces the old gamma-luma threshold,
/// which left ~31% of colours below the 4.5:1 small-text minimum
/// (A11Y-AUDIT §3.1). With pure black/white inks the better ratio
/// is at least `sqrt(21) ≈ 4.58` for *every* background (the two
/// ratios multiply to 21, so their max is minimised where they are
/// equal, at luminance ≈ 0.179), so the 4.5:1 floor is always met;
/// the sub-4.5 mid-luminance band only existed for the previous
/// near-black/near-white inks. Pure.
pub fn text_color_for(bg: Color32) -> Color32 {
    if contrast_ratio(bg, Color32::BLACK) >= contrast_ratio(bg, Color32::WHITE) {
        Color32::BLACK
    } else {
        Color32::WHITE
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

    #[test]
    fn snap_enabled_defaults_on_and_disabled_zeroes_threshold() {
        let mut state = TimelineState::default();
        assert!(state.snap_enabled);
        // Enabled at the default zoom: SNAP_THRESHOLD_PX worth of
        // seconds (8px / 80px/s = 0.1s), so a drag to 10.05 snaps to
        // the playhead at 10.0.
        approx(
            state.snap_threshold_sec(DEFAULT_PX_PER_SEC),
            SNAP_THRESHOLD_PX / DEFAULT_PX_PER_SEC,
        );
        approx(
            snap_start_sec(
                10.05,
                3.0,
                10.0,
                20.0,
                state.snap_threshold_sec(DEFAULT_PX_PER_SEC),
            ),
            10.0,
        );
        // An invalid zoom also yields a zero (disabled) threshold.
        approx(state.snap_threshold_sec(0.0), 0.0);
        approx(state.snap_threshold_sec(f32::NAN), 0.0);

        // Disabled: threshold is 0, so the same drag is left unsnapped
        // while clamping to the timeline bounds still applies.
        state.snap_enabled = false;
        approx(state.snap_threshold_sec(DEFAULT_PX_PER_SEC), 0.0);
        approx(
            snap_start_sec(
                10.05,
                3.0,
                10.0,
                20.0,
                state.snap_threshold_sec(DEFAULT_PX_PER_SEC),
            ),
            10.05,
        );
        approx(
            snap_start_sec(
                25.0,
                3.0,
                10.0,
                20.0,
                state.snap_threshold_sec(DEFAULT_PX_PER_SEC),
            ),
            17.0,
        );
        // Re-enabling restores the threshold (and the default via new()).
        state.snap_enabled = true;
        approx(
            state.snap_threshold_sec(DEFAULT_PX_PER_SEC),
            SNAP_THRESHOLD_PX / DEFAULT_PX_PER_SEC,
        );
        assert!(TimelineState::new().snap_enabled);
    }

    // -- horizontal scroll plumbing (T944) --------------------------------

    #[test]
    fn clamp_scroll_x_table() {
        // In range and at the bounds.
        assert_eq!(clamp_scroll_x(40.0, 100.0), 40.0);
        assert_eq!(clamp_scroll_x(0.0, 100.0), 0.0);
        assert_eq!(clamp_scroll_x(100.0, 100.0), 100.0);
        // Out of range clamps to the nearest bound.
        assert_eq!(clamp_scroll_x(150.0, 100.0), 100.0);
        assert_eq!(clamp_scroll_x(-5.0, 100.0), 0.0);
        // Non-finite `x` reads as 0.0 (documented) — notably
        // `+INFINITY` goes to the start, not to `max_scroll`.
        assert_eq!(clamp_scroll_x(f64::NAN, 100.0), 0.0);
        assert_eq!(clamp_scroll_x(f64::INFINITY, 100.0), 0.0);
        assert_eq!(clamp_scroll_x(f64::NEG_INFINITY, 100.0), 0.0);
        // A non-finite or non-positive `max_scroll` is "no scrollable
        // range", so everything clamps to 0.0.
        assert_eq!(clamp_scroll_x(10.0, 0.0), 0.0);
        assert_eq!(clamp_scroll_x(10.0, -3.0), 0.0);
        assert_eq!(clamp_scroll_x(10.0, f64::NAN), 0.0);
        assert_eq!(clamp_scroll_x(10.0, f64::INFINITY), 0.0);
        assert_eq!(clamp_scroll_x(0.0, 0.0), 0.0);
    }

    // -- cursor-anchored zoom (T1830) --------------------------------------

    #[test]
    fn zoom_at_cursor_identity_keeps_pair() {
        // Same zoom in as out: pair unchanged at any cursor/scroll.
        assert_eq!(zoom_at_cursor(80.0, 320.0, 200.0, 80.0), (80.0, 320.0));
        assert_eq!(zoom_at_cursor(80.0, 0.0, 0.0, 80.0), (80.0, 0.0));
        assert_eq!(zoom_at_cursor(80.0, 0.0, 400.0, 80.0), (80.0, 0.0));
        // Clamped identity (scroll already within range) is identical.
        assert_eq!(
            zoom_at_cursor_clamped(80.0, 320.0, 200.0, 80.0, 1_000.0),
            (80.0, 320.0)
        );
    }

    #[test]
    fn zoom_at_cursor_keeps_cursor_time_at_center_and_edges() {
        // Zoom-in from 80 to 160 px/s at scroll 400: centre (400px into
        // an 800px viewport) sees t=10s before and after, as do both
        // viewport edges (cursor 0 and cursor 800).
        assert_eq!(zoom_at_cursor(80.0, 400.0, 400.0, 160.0), (160.0, 1_200.0));
        assert_eq!(zoom_at_cursor(80.0, 400.0, 0.0, 160.0), (160.0, 800.0));
        assert_eq!(zoom_at_cursor(80.0, 400.0, 800.0, 160.0), (160.0, 1_600.0));

        // Reconstructed-time invariant across zoom-in/out, centre and
        // edges, including a non-power-of-two zoom/scroll/cursor.
        let cases = [
            (80.0, 400.0, 400.0, 160.0),
            (80.0, 400.0, 0.0, 160.0),
            (80.0, 400.0, 800.0, 160.0),
            (80.0, 400.0, 400.0, 40.0),
            (160.0, 1_200.0, 400.0, 80.0),
            (80.0, 1_600.0, 800.0, 40.0),
            (73.0, 123.0, 301.0, 146.0),
        ];
        for (old_pps, scroll, cursor, new_pps) in cases {
            let t_before = (scroll + cursor) / old_pps;
            let (returned_pps, new_scroll) = zoom_at_cursor(old_pps, scroll, cursor, new_pps);
            assert_eq!(returned_pps, new_pps, "zoom {old_pps} -> {new_pps}");
            assert!(new_scroll >= 0.0, "scroll clamped >= 0, got {new_scroll}");
            let t_after = (new_scroll + cursor) / new_pps;
            approx64(t_after, t_before);
        }
    }

    #[test]
    fn zoom_at_cursor_clamps_negative_scroll_to_zero() {
        // Zooming out at the timeline start would need a negative
        // scroll to hold the anchor (t=1.25s would need -50px); the
        // result clamps to 0.0 instead of going negative.
        assert_eq!(zoom_at_cursor(80.0, 0.0, 100.0, 40.0), (40.0, 0.0));
        assert_eq!(zoom_at_cursor(80.0, 10.0, 100.0, 40.0), (40.0, 0.0));
    }

    #[test]
    fn zoom_at_cursor_degenerate_inputs_return_old_pair() {
        // Degenerate new zoom: old pair verbatim.
        for new_bad in [0.0, -160.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                zoom_at_cursor(80.0, 320.0, 200.0, new_bad),
                (80.0, 320.0),
                "new zoom {new_bad}"
            );
        }
        // Degenerate old zoom (finite cases compare verbatim).
        for old_bad in [0.0, -80.0, f64::INFINITY] {
            assert_eq!(
                zoom_at_cursor(old_bad, 320.0, 200.0, 160.0),
                (old_bad, 320.0),
                "old zoom {old_bad}"
            );
        }
        let (pps, scroll) = zoom_at_cursor(f64::NAN, 320.0, 200.0, 160.0);
        assert!(pps.is_nan());
        assert_eq!(scroll, 320.0);
        // Non-finite scroll / cursor: old pair verbatim.
        let (pps, scroll) = zoom_at_cursor(80.0, f64::NAN, 200.0, 160.0);
        assert_eq!(pps, 80.0);
        assert!(scroll.is_nan());
        assert_eq!(
            zoom_at_cursor(80.0, f64::INFINITY, 200.0, 160.0),
            (80.0, f64::INFINITY)
        );
        for cursor_bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                zoom_at_cursor(80.0, 320.0, cursor_bad, 160.0),
                (80.0, 320.0),
                "cursor {cursor_bad}"
            );
        }
        // Overflow in the anchored-scroll computation: old pair.
        assert_eq!(
            zoom_at_cursor(1e-300, 1e308, 0.0, 1e308),
            (1e-300, 1e308)
        );
    }

    #[test]
    fn zoom_at_cursor_clamped_applies_clamp_scroll_x() {
        // Within range: identical to `zoom_at_cursor`, anchor holds.
        let (pps, scroll) = zoom_at_cursor_clamped(80.0, 400.0, 400.0, 160.0, 5_000.0);
        assert_eq!((pps, scroll), (160.0, 1_200.0));
        approx64((scroll + 400.0) / pps, (400.0 + 400.0) / 80.0);
        // Past the maximum: scroll clamps to `max_scroll_x_px`.
        assert_eq!(
            zoom_at_cursor_clamped(80.0, 400.0, 400.0, 160.0, 1_000.0),
            (160.0, 1_000.0)
        );
        // Degenerate max (incl. `+INFINITY`, sanitized to 0.0 by
        // `clamp_scroll_x`): scroll result is 0.0.
        for max_bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                zoom_at_cursor_clamped(80.0, 400.0, 400.0, 160.0, max_bad),
                (160.0, 0.0),
                "max {max_bad}"
            );
        }
        // Degenerate zoom: old zoom, old scroll through the clamp.
        assert_eq!(
            zoom_at_cursor_clamped(80.0, 320.0, 200.0, 0.0, 100.0),
            (80.0, 100.0)
        );
        assert_eq!(
            zoom_at_cursor_clamped(80.0, 320.0, 200.0, f64::NAN, 1_000.0),
            (80.0, 320.0)
        );
        // Zoom-out at the start clamps to 0.0 in the clamped variant too.
        assert_eq!(
            zoom_at_cursor_clamped(80.0, 0.0, 100.0, 40.0, 1_000.0),
            (40.0, 0.0)
        );
    }

    #[test]
    fn zoom_to_fit_px_per_sec_fits_duration_with_and_without_padding() {
        // Exact fit: (viewport - padding) / duration.
        assert_eq!(zoom_to_fit_px_per_sec(10.0, 1_000.0, 0.0), 100.0);
        assert_eq!(zoom_to_fit_px_per_sec(10.0, 1_000.0, 200.0), 80.0);
        assert_eq!(zoom_to_fit_px_per_sec(4.0, 1_000.0, 0.0), 250.0);
        assert_eq!(zoom_to_fit_px_per_sec(20.0, 900.0, 100.0), 40.0);
        // Non-terminating ratio: routed through the stored f32 zoom.
        let got = zoom_to_fit_px_per_sec(3.0, 1_000.0, 0.0);
        assert!(
            (got - 1_000.0 / 3.0).abs() < 1e-4,
            "expected ~333.33, got {got}"
        );
    }

    #[test]
    fn zoom_to_fit_px_per_sec_clamps_to_stored_zoom_range() {
        assert_eq!(
            zoom_to_fit_px_per_sec(100_000.0, 1_000.0, 0.0),
            f64::from(MIN_PX_PER_SEC),
            "long timeline clamps at MIN_PX_PER_SEC"
        );
        assert_eq!(
            zoom_to_fit_px_per_sec(0.001, 1_000.0, 0.0),
            f64::from(MAX_PX_PER_SEC),
            "short timeline clamps at MAX_PX_PER_SEC"
        );
    }

    #[test]
    fn zoom_to_fit_px_per_sec_invalid_inputs_fall_back_to_default() {
        let default = f64::from(DEFAULT_PX_PER_SEC);
        for duration_bad in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                zoom_to_fit_px_per_sec(duration_bad, 1_000.0, 0.0),
                default,
                "duration {duration_bad}"
            );
        }
        for viewport_bad in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                zoom_to_fit_px_per_sec(10.0, viewport_bad, 0.0),
                default,
                "viewport {viewport_bad}"
            );
        }
        for padding_bad in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                zoom_to_fit_px_per_sec(10.0, 1_000.0, padding_bad),
                default,
                "padding {padding_bad}"
            );
        }
        // Padding consuming the whole viewport (or more) fits nothing.
        for padding in [1_000.0, 1_100.0] {
            assert_eq!(
                zoom_to_fit_px_per_sec(10.0, 1_000.0, padding),
                default,
                "padding {padding}"
            );
        }
    }

    #[test]
    fn apply_zoom_to_fit_stores_fit_zoom_and_resets_scroll() {
        let mut state = TimelineState {
            px_per_sec: 12.0,
            duration_sec: 42.0,
            playhead_sec: 3.5,
            ..Default::default()
        };
        state.select_clip_only(2);
        state.scroll_x_px = 345.0;
        state.request_scroll_x(999.0);
        assert_eq!(state.pending_scroll_x_px, Some(999.0));

        // (1_000 - 200) / 10 = 80 px/sec.
        let got = apply_zoom_to_fit(&mut state, 10.0, 1_000.0, 200.0);
        assert_eq!(got, 80.0);
        assert_eq!(state.px_per_sec, 80.0);
        assert_eq!(got, f64::from(state.px_per_sec));
        assert_eq!(got, zoom_to_fit_px_per_sec(10.0, 1_000.0, 200.0));
        // Scroll reset: captured offset zeroed immediately and a
        // pending 0.0 queued for the next widget frame (overwriting
        // the unconsumed 999.0 request).
        assert_eq!(state.scroll_x_px, 0.0);
        assert_eq!(state.pending_scroll_x_px, Some(0.0));
        // Nothing else is touched: the fit duration argument is not
        // stored, and playhead/selection (T2119 anchor) are kept.
        assert_eq!(state.duration_sec, 42.0);
        assert_eq!(state.playhead_sec, 3.5);
        assert_eq!(selection_anchor(&state), Some(2));
        assert_eq!(state.selection_set.selected_sorted(), vec![2]);
        assert_eq!(state.take_pending_scroll_x(), Some(0.0));
        assert_eq!(state.pending_scroll_x_px, None);

        // Re-dirty the scroll and apply again without padding:
        // 1_000 / 4 = 250 px/sec, scroll reset again.
        state.scroll_x_px = 123.0;
        state.request_scroll_x(456.0);
        let got = apply_zoom_to_fit(&mut state, 4.0, 1_000.0, 0.0);
        assert_eq!(got, 250.0);
        assert_eq!(state.px_per_sec, 250.0);
        assert_eq!(state.scroll_x_px, 0.0);
        assert_eq!(state.pending_scroll_x_px, Some(0.0));

        // Non-terminating ratio routes through the stored f32 zoom.
        let got = apply_zoom_to_fit(&mut state, 3.0, 1_000.0, 0.0);
        assert_eq!(got, f64::from(state.px_per_sec));
        assert!(
            (got - 1_000.0 / 3.0).abs() < 1e-4,
            "expected ~333.33, got {got}"
        );
    }

    #[test]
    fn apply_zoom_to_fit_clamps_and_falls_back_like_zoom_to_fit_px_per_sec() {
        let mut state = TimelineState::default();

        // Clamped to the stored zoom range.
        assert_eq!(
            apply_zoom_to_fit(&mut state, 100_000.0, 1_000.0, 0.0),
            f64::from(MIN_PX_PER_SEC)
        );
        assert_eq!(state.px_per_sec, MIN_PX_PER_SEC);
        assert_eq!(
            apply_zoom_to_fit(&mut state, 0.001, 1_000.0, 0.0),
            f64::from(MAX_PX_PER_SEC)
        );
        assert_eq!(state.px_per_sec, MAX_PX_PER_SEC);

        // Invalid input (including padding consuming the whole
        // viewport) falls back to the default zoom, and the scroll
        // is still reset on every call.
        let default = f64::from(DEFAULT_PX_PER_SEC);
        for (duration_sec, viewport_width_px, padding_px) in [
            (0.0, 1_000.0, 0.0),
            (-1.0, 1_000.0, 0.0),
            (f64::NAN, 1_000.0, 0.0),
            (f64::INFINITY, 1_000.0, 0.0),
            (10.0, 0.0, 0.0),
            (10.0, f64::NAN, 0.0),
            (10.0, f64::INFINITY, 0.0),
            (10.0, 1_000.0, -1.0),
            (10.0, 1_000.0, f64::NAN),
            (10.0, 1_000.0, f64::INFINITY),
            (10.0, 1_000.0, 1_000.0),
            (10.0, 1_000.0, 1_100.0),
        ] {
            state.px_per_sec = 12.0;
            state.scroll_x_px = 77.0;
            state.request_scroll_x(88.0);
            let got = apply_zoom_to_fit(
                &mut state,
                duration_sec,
                viewport_width_px,
                padding_px,
            );
            assert_eq!(
                got, default,
                "duration {duration_sec} viewport {viewport_width_px} padding {padding_px}"
            );
            assert_eq!(state.px_per_sec, DEFAULT_PX_PER_SEC);
            assert_eq!(state.scroll_x_px, 0.0);
            assert_eq!(state.pending_scroll_x_px, Some(0.0));
        }
    }

    #[test]
    fn scroll_x_request_take_lifecycle() {
        let mut state = TimelineState::default();
        assert_eq!(state.scroll_x_px, 0.0);
        assert_eq!(state.pending_scroll_x_px, None);
        assert_eq!(state.take_pending_scroll_x(), None);

        state.request_scroll_x(120.5);
        assert_eq!(state.pending_scroll_x_px, Some(120.5));
        // Requesting alone does not move the captured offset.
        assert_eq!(state.scroll_x_px, 0.0);
        assert_eq!(state.take_pending_scroll_x(), Some(120.5));
        assert_eq!(state.pending_scroll_x_px, None);
        assert_eq!(state.take_pending_scroll_x(), None);

        // Sanitized to finite `>= 0.0`: negative and non-finite
        // requests become a scroll-to-start (`0.0`), still pending.
        for bad in [-42.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            state.request_scroll_x(bad);
            assert_eq!(state.pending_scroll_x_px, Some(0.0), "request {bad}");
            assert_eq!(state.take_pending_scroll_x(), Some(0.0));
        }

        // A later request overwrites an unconsumed earlier one.
        state.request_scroll_x(1.0);
        state.request_scroll_x(2.0);
        assert_eq!(state.take_pending_scroll_x(), Some(2.0));

        // `take_pending_scroll_x` returns a directly assigned pub
        // field verbatim (the sanitizing entry point is
        // `request_scroll_x`; the widget re-sanitizes on apply).
        state.pending_scroll_x_px = Some(7.0);
        assert_eq!(state.take_pending_scroll_x(), Some(7.0));
        assert_eq!(state.pending_scroll_x_px, None);
    }

    #[test]
    fn timeline_widget_consumes_pending_scroll_x_and_captures_offset() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        // A long clip so the content is wider than the panel and a
        // positive scroll offset is in range.
        let clips = vec![clip(0, 0.0, 100.0)];
        let mut state = TimelineState::default();
        state.request_scroll_x(120.0);
        assert_eq!(state.pending_scroll_x_px, Some(120.0));

        // Headless render (same `Context::run` + `CentralPanel`
        // shape as the mixer/app harnesses). The exact captured
        // offset depends on egui's first-frame scroll-bar/layout
        // physics, so this asserts the plumbing contract only: the
        // render does not panic, the pending request is consumed by
        // the apply attempt, and the captured offset is finite and
        // `>= 0.0`.
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(400.0, 300.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    timeline_ui_readonly(ui, &mut state, &clips);
                });
            },
        );
        assert_eq!(
            state.pending_scroll_x_px, None,
            "pending request consumed by the widget apply attempt"
        );
        assert!(
            state.scroll_x_px.is_finite() && state.scroll_x_px >= 0.0,
            "captured scroll_x_px finite and >= 0, got {}",
            state.scroll_x_px
        );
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
        // T2395: the inserted 120s step (120 * 0.5 = 60 >= 48; the
        // pre-T2395 table jumped 60 -> 300 here).
        approx(choose_tick_step_sec(0.5), 120.0);
        approx(choose_tick_step_sec(0.1), 600.0);
        // Invalid zoom falls back to second ticks.
        approx(choose_tick_step_sec(0.0), 1.0);
        approx(choose_tick_step_sec(f32::NAN), 1.0);
    }

    #[test]
    fn ruler_label_step_sec_adapts_to_zoom() {
        // T2395 table: smallest step in
        // [1, 2, 5, 10, 15, 30, 60, 120, 300, 600] with
        // step * px_per_sec >= 48 (the label minimum width).
        let table: [(f64, f64); 10] = [
            (80.0, 1.0),   // 1 * 80 = 80 >= 48 (default zoom, clean 1s labels)
            (48.0, 1.0),   // boundary: 1 * 48 = 48
            (47.0, 2.0),   // 1 * 47 < 48, 2 * 47 = 94
            (24.0, 2.0),   // boundary: 2 * 24 = 48
            (10.0, 5.0),   // 2 * 10 = 20 < 48, 5 * 10 = 50
            (1.0, 60.0),   // 30 * 1 = 30 < 48, 60 * 1 = 60 (not every second)
            (0.8, 60.0),   // boundary: 60 * 0.8 = 48
            (0.5, 120.0),  // 60 * 0.5 = 30 < 48, 120 * 0.5 = 60
            (0.1, 600.0),  // 300 * 0.1 = 30 < 48, 600 * 0.1 = 60
            (0.01, 600.0), // no step reaches 48px: largest step pinned
        ];
        for (px_per_sec, expected) in table {
            assert_eq!(
                ruler_label_step_sec(px_per_sec),
                expected,
                "px_per_sec={px_per_sec}"
            );
        }
        // Invalid/zero zoom -> the current default step (`1.0`),
        // pinned by `choose_tick_step_sec` above.
        assert_eq!(ruler_label_step_sec(0.0), 1.0);
        assert_eq!(ruler_label_step_sec(-5.0), 1.0);
        assert_eq!(ruler_label_step_sec(f64::NAN), 1.0);
        assert_eq!(ruler_label_step_sec(f64::INFINITY), 1.0);
        assert_eq!(ruler_label_step_sec(f64::NEG_INFINITY), 1.0);
    }

    #[test]
    fn ruler_tick_label_x_clears_playhead_triangle() {
        // T2246 (#8): a tick under the playhead shifts its label
        // right of the triangle (edge at playhead +/- 5, plus 2px
        // clearance); ticks clear of the playhead keep `tick + 3`.
        approx(ruler_tick_label_x(100.0, 100.0), 107.0);
        approx(ruler_tick_label_x(103.0, 100.0), 107.0);
        approx(ruler_tick_label_x(97.0, 100.0), 107.0);
        // Just outside the triangle half-width: unshifted.
        approx(ruler_tick_label_x(106.0, 100.0), 109.0);
        approx(ruler_tick_label_x(94.0, 100.0), 97.0);
        approx(ruler_tick_label_x(100.0, 200.0), 103.0);
        // t=0 case from the audit screenshot.
        approx(ruler_tick_label_x(0.0, 0.0), 7.0);
        // Non-finite playhead/tick fall back to `tick + 3` verbatim.
        approx(ruler_tick_label_x(100.0, f32::NAN), 103.0);
        assert!(ruler_tick_label_x(f32::NAN, 0.0).is_nan());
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

    // -- viewport culling (PERF-AUDIT-T742 §1) ----------------------------

    #[test]
    fn visible_time_range_converts_viewport_edges() {
        // Origin 100 at 80 px/s: x=100 -> 0s, x=900 -> 10s.
        let (start, end) = visible_time_range(100.0, 80.0, 100.0, 900.0);
        approx(start, 0.0);
        approx(end, 10.0);
        // Scrolled view: x=500 -> 5s, x=1300 -> 15s.
        let (start, end) = visible_time_range(100.0, 80.0, 500.0, 1300.0);
        approx(start, 5.0);
        approx(end, 15.0);
        // Edges left of the origin clamp to 0 (negative times).
        let (start, end) = visible_time_range(100.0, 80.0, -300.0, 300.0);
        approx(start, 0.0);
        approx(end, 2.5);
        // Reversed finite edges are ordered.
        let (start, end) = visible_time_range(100.0, 80.0, 900.0, 100.0);
        approx(start, 0.0);
        approx(end, 10.0);
    }

    #[test]
    fn visible_time_range_invalid_zoom_is_full_range() {
        // Invalid zoom cannot be converted: full range (no culling).
        for bad_zoom in [0.0, -80.0, f32::NAN, f32::INFINITY] {
            let (start, end) = visible_time_range(100.0, bad_zoom, 500.0, 1300.0);
            approx(start, 0.0);
            assert!(
                end.is_infinite() && end > 0.0,
                "bad zoom {bad_zoom} must not cull the right side"
            );
        }
        // A non-finite origin likewise cannot be converted.
        for bad_origin in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (start, end) = visible_time_range(bad_origin, 80.0, 500.0, 1300.0);
            approx(start, 0.0);
            assert!(end.is_infinite() && end > 0.0);
        }
        // Unknown edges: NaN left -> 0, NaN right -> unbounded.
        let (start, end) = visible_time_range(100.0, 80.0, f32::NAN, 900.0);
        approx(start, 0.0);
        approx(end, 10.0);
        let (start, end) = visible_time_range(100.0, 80.0, 100.0, f32::NAN);
        approx(start, 0.0);
        assert!(end.is_infinite() && end > 0.0);
    }

    #[test]
    fn first_tick_at_or_after_aligns_up_to_step_multiple() {
        approx(first_tick_at_or_after(0.0, 10.0), 0.0);
        // An exactly-aligned view start returns itself (inclusive).
        approx(first_tick_at_or_after(10.0, 10.0), 10.0);
        approx(first_tick_at_or_after(11.0, 10.0), 20.0);
        approx(first_tick_at_or_after(7.5, 5.0), 10.0);
        approx(first_tick_at_or_after(5.2, 1.0), 6.0);
        // Negative/NaN view starts clamp to time zero.
        approx(first_tick_at_or_after(-3.0, 10.0), 0.0);
        approx(first_tick_at_or_after(f32::NAN, 10.0), 0.0);
        // Alignment property: a step multiple in [start, start + step).
        for (start, step) in [
            (0.0, 1.0),
            (3.3, 2.0),
            (59.9, 60.0),
            (3600.0, 600.0),
            (3600.1, 600.0),
        ] {
            let tick = first_tick_at_or_after(start, step);
            approx(tick / step, (tick / step).round());
            assert!(
                tick >= start && tick - step < start,
                "tick {tick} for start {start} step {step}"
            );
        }
        // Invalid steps yield the sanitized view start (no grid).
        for bad_step in [0.0, -5.0, f32::NAN, f32::INFINITY] {
            approx(first_tick_at_or_after(7.5, bad_step), 7.5);
        }
        approx(first_tick_at_or_after(-7.5, 0.0), 0.0);
    }

    #[test]
    fn intersects_viewport_inclusive_touching_table() {
        let view = (10.0, 20.0);
        // Fully outside on either side.
        assert!(!intersects_viewport(0.0, 5.0, view));
        assert!(!intersects_viewport(0.0, 9.999, view));
        assert!(!intersects_viewport(20.001, 30.0, view));
        assert!(!intersects_viewport(25.0, 30.0, view));
        // Touching either edge counts (inclusive bounds).
        assert!(intersects_viewport(0.0, 10.0, view));
        assert!(intersects_viewport(20.0, 30.0, view));
        assert!(intersects_viewport(10.0, 10.0, view));
        assert!(intersects_viewport(20.0, 20.0, view));
        // Overlapping, contained, spanning and exact intervals.
        assert!(intersects_viewport(5.0, 15.0, view));
        assert!(intersects_viewport(12.0, 18.0, view));
        assert!(intersects_viewport(15.0, 25.0, view));
        assert!(intersects_viewport(0.0, 30.0, view));
        assert!(intersects_viewport(10.0, 20.0, view));
        // Zero-duration point inside vs outside.
        assert!(intersects_viewport(15.0, 15.0, view));
        assert!(!intersects_viewport(9.0, 9.0, view));
    }

    #[test]
    fn intersects_viewport_sanitizes_times_and_full_range() {
        // The invalid-zoom full range never culls a sane interval.
        assert!(intersects_viewport(1000.0, 2000.0, (0.0, f32::INFINITY)));
        assert!(intersects_viewport(0.0, 0.0, (0.0, f32::INFINITY)));
        // Negative times clamp to 0: [-5, 5] reads as [0, 5].
        assert!(intersects_viewport(-5.0, 5.0, (0.0, 10.0)));
        assert!(intersects_viewport(-5.0, 5.0, (5.0, 10.0)));
        assert!(!intersects_viewport(-5.0, 4.0, (5.0, 10.0)));
        // NaN start reads as 0; an inverted end collapses to the start.
        assert!(intersects_viewport(f32::NAN, 15.0, (10.0, 20.0)));
        assert!(intersects_viewport(15.0, 12.0, (10.0, 20.0)));
        assert!(!intersects_viewport(25.0, 22.0, (10.0, 20.0)));
    }

    // -- interaction culling (T1210, INTERACTION-CULL-DESIGN Option A) ----

    #[test]
    fn clip_interaction_needed_skips_offscreen_and_keeps_visible() {
        let view = (10.0, 20.0);
        let needed = |start: f32, end: f32| {
            clip_interaction_needed(start, end, view, false, false, false, false)
        };
        // Visible / edge-touching intervals interact with no exemptions
        // (inclusive bounds, exactly like the paint cull).
        assert!(needed(12.0, 18.0));
        assert!(needed(0.0, 10.0));
        assert!(needed(20.0, 30.0));
        assert!(needed(10.0, 10.0));
        // Fully offscreen on either side: culled, no widget created.
        assert!(!needed(0.0, 5.0));
        assert!(!needed(0.0, 9.999));
        assert!(!needed(25.0, 30.0));
        assert!(!needed(20.001, 30.0));
        assert!(!needed(9.0, 9.0));
    }

    #[test]
    fn clip_interaction_needed_drag_exemption_keeps_offscreen_clip() {
        let view = (10.0, 20.0);
        // Mandatory exemption: the dragged clip must keep being
        // created offscreen, or `dragged()`/`drag_stopped()` are
        // never read and the drag sticks. (Identity — index ==
        // drag index — is the caller's test; here it is the bool.)
        assert!(clip_interaction_needed(
            100.0, 110.0, view, true, false, false, false
        ));
        assert!(clip_interaction_needed(
            0.0, 5.0, view, true, false, false, false
        ));
    }

    #[test]
    fn clip_interaction_needed_selected_only_with_open_menu() {
        let view = (10.0, 20.0);
        // Selected + context-menu owner is this clip: kept, so the
        // open menu stays alive when its clip is scrolled offscreen.
        assert!(clip_interaction_needed(
            100.0, 110.0, view, false, true, true, false
        ));
        // Selected alone or menu-owner alone: culled. The latter is
        // the accepted residual where selection cycled away from
        // the menu owner while the menu was open (design R2).
        assert!(!clip_interaction_needed(
            100.0, 110.0, view, false, true, false, false
        ));
        assert!(!clip_interaction_needed(
            100.0, 110.0, view, false, false, true, false
        ));
        assert!(!clip_interaction_needed(
            100.0, 110.0, view, false, false, false, false
        ));
    }

    #[test]
    fn clip_interaction_needed_focused_exemption_keeps_offscreen_clip() {
        let view = (10.0, 20.0);
        // D1(ii): an egui-focused offscreen clip keeps its widget,
        // so focus (and the T1039 editing-key gate sourced from
        // it) is not cleared by egui's dead-man's switch.
        assert!(clip_interaction_needed(
            100.0, 110.0, view, false, false, false, true
        ));
        // Focused + selected (but no open menu) is kept via the
        // focus exemption alone.
        assert!(clip_interaction_needed(
            100.0, 110.0, view, false, true, false, true
        ));
    }

    #[test]
    fn clip_interaction_needed_fail_open_on_invalid_zoom() {
        // Invalid zoom / non-finite origin: `visible_time_range`
        // fails open to the full range, so nothing is culled even
        // with no exemptions.
        for bad_zoom in [0.0, -80.0, f32::NAN, f32::INFINITY] {
            let view = visible_time_range(100.0, bad_zoom, 500.0, 1300.0);
            assert!(
                clip_interaction_needed(1000.0, 2000.0, view, false, false, false, false),
                "bad zoom {bad_zoom} must not cull"
            );
        }
        for bad_origin in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let view = visible_time_range(bad_origin, 80.0, 500.0, 1300.0);
            assert!(clip_interaction_needed(
                1000.0, 2000.0, view, false, false, false, false
            ));
        }
        // The full-range view directly likewise never culls.
        assert!(clip_interaction_needed(
            1000.0,
            2000.0,
            (0.0, f32::INFINITY),
            false,
            false,
            false,
            false
        ));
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
    fn ruler_tick_end_is_real_duration_zero_when_empty() {
        // T2246 (#3): the tick bound is the real end (declared
        // widened to the max clip end) — 0.0 when empty, so only
        // the `00:00` tick paints; sanitized like the durations.
        approx(ruler_tick_end_sec(0.0), 0.0);
        approx(ruler_tick_end_sec(10.0), 10.0);
        approx(ruler_tick_end_sec(-3.0), 0.0);
        approx(ruler_tick_end_sec(f32::NAN), 0.0);
        approx(ruler_tick_end_sec(f32::INFINITY), 0.0);
        let clips = vec![clip(0, 2.0, 4.0), clip(1, 10.0, 2.5)];
        approx(
            ruler_tick_end_sec(effective_duration_sec(0.0, &clips)),
            12.5,
        );
        approx(
            ruler_tick_end_sec(effective_duration_sec(0.0, &[])),
            0.0,
        );
    }

    #[test]
    fn track_count_derives_from_clips_with_one_empty_row() {
        assert_eq!(track_count(&[]), 1);
        assert_eq!(track_count(&[clip(0, 0.0, 1.0)]), 1);
        assert_eq!(track_count(&[clip(0, 0.0, 1.0), clip(2, 0.0, 1.0)]), 3);
    }

    #[test]
    fn effective_track_rows_floors_clip_rows_at_the_minimum() {
        // (clip_rows, min_rows) -> painted rows. A `0` minimum is the
        // pre-T2318 clip-only derivation, unchanged.
        assert_eq!(effective_track_rows(1, 0), 1);
        assert_eq!(effective_track_rows(3, 0), 3);
        assert_eq!(effective_track_rows(0, 0), 0);
        // The minimum wins when it exceeds the clip-derived count —
        // the empty typed-track case (clips only on track 0, three
        // model tracks declared).
        assert_eq!(effective_track_rows(1, 3), 3);
        assert_eq!(effective_track_rows(0, 5), 5);
        // Clip-derived rows win when they exceed the minimum, and an
        // exact match is stable.
        assert_eq!(effective_track_rows(4, 2), 4);
        assert_eq!(effective_track_rows(3, 3), 3);
        // The state default keeps the old behaviour.
        assert_eq!(TimelineState::default().min_track_rows, 0);
    }

    #[test]
    fn timeline_widget_paints_min_track_rows_without_panic() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        // Clips only on track 0, but three rows declared: the two
        // clip-less rows must still get headers (the T2318 UX bug —
        // a just-added empty track was invisible). Observable
        // side effect of the painted row count: `ensure_track_headers`
        // grows the mixer vec to the effective row count.
        let clips = vec![clip(0, 0.0, 4.0)];
        let mut state = TimelineState {
            min_track_rows: 3,
            ..Default::default()
        };
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(400.0, 300.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    timeline_ui_readonly(ui, &mut state, &clips);
                });
            },
        );
        assert_eq!(
            state.track_mixer.len(),
            3,
            "effective rows (max of clip rows and min_track_rows) size the headers"
        );
        // Empty rows fall back to the existing `Track N` header name.
        assert_eq!(state.track_name(2), "Track 3");
    }

    #[test]
    fn transition_span_rect_table() {
        // T2329: the pure paint geometry for one transition span.
        // Baseline geometry: origin_x=100, 10px/s, canvas_min_y=0, so
        // track 0's row top is OVERVIEW+ RULER + GAP = 60 and its
        // clip-inset rect spans y=63..93 (track 1 pitches +40).
        assert!(
            TimelineState::default().transition_spans.is_empty(),
            "default state paints no transition spans (pre-T2329 behaviour)"
        );
        let canvas = Rect::from_min_max(Pos2::ZERO, Pos2::new(500.0, 200.0));
        let rect = |min_x: f32, max_x: f32, track: usize| {
            let top = track_row_top_y(0.0, track) + 3.0;
            Some(Rect::from_min_max(
                Pos2::new(min_x, top),
                Pos2::new(max_x, top + TRACK_HEIGHT - 6.0),
            ))
        };
        // (start_sec, end_sec, track) -> expected rect.
        let cases: [(f32, f32, usize, Option<Rect>); 5] = [
            // A normal centred span on track 0: 1s..3s at 10px/s.
            (1.0, 3.0, 0, rect(110.0, 130.0, 0)),
            // Same span one row down pitches with the track row.
            (1.0, 3.0, 1, rect(110.0, 130.0, 1)),
            // Hanging past the canvas right edge clips to it.
            (39.0, 50.0, 0, rect(490.0, 500.0, 0)),
            // Reaching before time zero clamps to the origin (x_at_sec).
            (-1.0, 1.0, 0, rect(100.0, 110.0, 0)),
            // Wholly past the canvas paints nothing.
            (60.0, 70.0, 0, None),
        ];
        for (start_sec, end_sec, track, expected) in cases {
            assert_eq!(
                transition_span_rect(start_sec, end_sec, track, 100.0, 10.0, 0.0, canvas),
                expected,
                "span {start_sec}..{end_sec} on track {track}"
            );
        }
        // Wholly before a canvas that starts right of the span.
        let right_canvas = Rect::from_min_max(Pos2::new(200.0, 0.0), Pos2::new(500.0, 200.0));
        assert_eq!(
            transition_span_rect(1.0, 3.0, 0, 100.0, 10.0, 0.0, right_canvas),
            None
        );
        // Empty/inverted spans, a span wholly before time zero (both
        // bounds clamp to the origin x), and non-finite bounds.
        for (start_sec, end_sec) in [
            (2.0, 2.0),
            (3.0, 1.0),
            (-2.0, -1.0),
            (f32::NAN, 1.0),
            (1.0, f32::NAN),
            (f32::NEG_INFINITY, 1.0),
            (1.0, f32::INFINITY),
        ] {
            assert_eq!(
                transition_span_rect(start_sec, end_sec, 0, 100.0, 10.0, 0.0, canvas),
                None,
                "degenerate span {start_sec}..{end_sec}"
            );
        }
        // Invalid zoom and non-finite geometry paint nothing.
        for bad_zoom in [0.0, -10.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                transition_span_rect(1.0, 3.0, 0, 100.0, bad_zoom, 0.0, canvas),
                None,
                "bad zoom {bad_zoom}"
            );
        }
        assert_eq!(
            transition_span_rect(1.0, 3.0, 0, f32::NAN, 10.0, 0.0, canvas),
            None
        );
        assert_eq!(
            transition_span_rect(1.0, 3.0, 0, 100.0, 10.0, f32::INFINITY, canvas),
            None
        );
    }

    #[test]
    fn transition_handle_rects_and_hit_test_table() {
        // T2507: grip geometry at a span's left/right edges.
        use crate::transitions::TransitionAlignment;
        assert_eq!(TRANSITION_HANDLE_W_PX, 8.0);
        let span_rect = Rect::from_min_max(Pos2::new(100.0, 60.0), Pos2::new(180.0, 90.0));
        let (left, right) = transition_handle_rects(span_rect);
        assert_eq!(
            left,
            Rect::from_min_max(Pos2::new(100.0, 60.0), Pos2::new(108.0, 90.0))
        );
        assert_eq!(
            right,
            Rect::from_min_max(Pos2::new(172.0, 60.0), Pos2::new(180.0, 90.0))
        );
        assert_eq!(transition_handle_rect(span_rect, TransitionHandleEdge::Left), left);
        assert_eq!(transition_handle_rect(span_rect, TransitionHandleEdge::Right), right);
        let cases: [(Pos2, Option<TransitionHandleEdge>); 11] = [
            (Pos2::new(100.0, 60.0), Some(TransitionHandleEdge::Left)),
            (Pos2::new(108.0, 75.0), Some(TransitionHandleEdge::Left)),
            (Pos2::new(104.0, 90.0), Some(TransitionHandleEdge::Left)),
            (Pos2::new(109.0, 75.0), None),
            (Pos2::new(171.0, 75.0), None),
            (Pos2::new(172.0, 75.0), Some(TransitionHandleEdge::Right)),
            (Pos2::new(180.0, 90.0), Some(TransitionHandleEdge::Right)),
            (Pos2::new(150.0, 59.0), None),
            (Pos2::new(150.0, 91.0), None),
            (Pos2::new(99.0, 75.0), None),
            (Pos2::new(181.0, 75.0), None),
        ];
        for (pos, expected) in cases {
            assert_eq!(
                transition_handle_hit_test(span_rect, pos),
                expected,
                "hit at {pos:?}"
            );
        }
        // Narrower than two grips: grips clamp inside the span and
        // overlap; the left hit wins in the overlap (mirroring
        // `trim_edge_at_x`), the right edge still hits.
        let narrow = Rect::from_min_max(Pos2::new(100.0, 60.0), Pos2::new(110.0, 90.0));
        let (narrow_left, narrow_right) = transition_handle_rects(narrow);
        assert_eq!(
            narrow_left,
            Rect::from_min_max(Pos2::new(100.0, 60.0), Pos2::new(108.0, 90.0))
        );
        assert_eq!(
            narrow_right,
            Rect::from_min_max(Pos2::new(102.0, 60.0), Pos2::new(110.0, 90.0))
        );
        assert_eq!(
            transition_handle_hit_test(narrow, Pos2::new(105.0, 75.0)),
            Some(TransitionHandleEdge::Left)
        );
        assert_eq!(
            transition_handle_hit_test(narrow, Pos2::new(109.0, 75.0)),
            Some(TransitionHandleEdge::Right)
        );
        // Degenerate / non-finite rects hit nothing.
        let empty = Rect::from_min_max(Pos2::new(100.0, 60.0), Pos2::new(100.0, 90.0));
        assert_eq!(transition_handle_hit_test(empty, Pos2::new(100.0, 75.0)), None);
        let nan_rect = Rect::from_min_max(Pos2::new(f32::NAN, 60.0), Pos2::new(180.0, 90.0));
        assert_eq!(
            transition_handle_hit_test(nan_rect, Pos2::new(104.0, 75.0)),
            None
        );
        // Which edges may drag, per alignment.
        assert!(transition_handle_edge_draggable(
            TransitionHandleEdge::Left,
            TransitionAlignment::Center
        ));
        assert!(transition_handle_edge_draggable(
            TransitionHandleEdge::Right,
            TransitionAlignment::Center
        ));
        assert!(!transition_handle_edge_draggable(
            TransitionHandleEdge::Left,
            TransitionAlignment::Start
        ));
        assert!(transition_handle_edge_draggable(
            TransitionHandleEdge::Right,
            TransitionAlignment::Start
        ));
        assert!(transition_handle_edge_draggable(
            TransitionHandleEdge::Left,
            TransitionAlignment::End
        ));
        assert!(!transition_handle_edge_draggable(
            TransitionHandleEdge::Right,
            TransitionAlignment::End
        ));
    }

    #[test]
    fn inferred_transition_alignment_table() {
        use crate::transitions::TransitionAlignment;
        let cases: [(f32, f32, f32, Option<TransitionAlignment>); 7] = [
            (3.0, 5.0, 4.0, Some(TransitionAlignment::Center)),
            (4.0, 6.0, 4.0, Some(TransitionAlignment::Start)),
            (2.0, 4.0, 4.0, Some(TransitionAlignment::End)),
            (0.0, 2.0, 0.1, Some(TransitionAlignment::Start)),
            (0.0, 2.0, 1.9, Some(TransitionAlignment::End)),
            (2.0, 2.0, 2.0, None),
            (f32::NAN, 2.0, 1.0, None),
        ];
        for (start, end, cut, expected) in cases {
            assert_eq!(
                inferred_transition_alignment(start, end, cut),
                expected,
                "span {start}..{end} cut {cut}"
            );
        }
    }

    #[test]
    fn resolve_transition_span_table() {
        use crate::transitions::TransitionAlignment;
        let clips = vec![
            clip(0, 0.0, 4.0),
            clip(0, 4.0, 6.0),
            clip(0, 10.0, 4.0),
            clip(1, 0.0, 4.0),
            clip(1, 4.0, 4.0),
        ];
        // Centered span on the first track-0 cut.
        let resolved = resolve_transition_span(&clips, 3.0, 5.0, 0).expect("center span resolves");
        assert_eq!(resolved.track, 0);
        assert_eq!(resolved.cut_index, 0);
        assert_eq!(resolved.before_clip_index, 0);
        assert_eq!(resolved.after_clip_index, 1);
        approx(resolved.cut_sec, 4.0);
        assert_eq!(resolved.alignment, TransitionAlignment::Center);
        assert_eq!((resolved.span_start_sec, resolved.span_end_sec), (3.0, 5.0));
        // Start/End anchors on the same cut.
        let started = resolve_transition_span(&clips, 4.0, 6.0, 0).expect("start span resolves");
        assert_eq!(started.cut_index, 0);
        assert_eq!(started.alignment, TransitionAlignment::Start);
        let ended = resolve_transition_span(&clips, 2.0, 4.0, 0).expect("end span resolves");
        assert_eq!(ended.cut_index, 0);
        assert_eq!(ended.alignment, TransitionAlignment::End);
        // The second track-0 cut counts per-track, in slice order.
        let second = resolve_transition_span(&clips, 9.0, 11.0, 0).expect("second cut resolves");
        assert_eq!(second.cut_index, 1);
        assert_eq!(second.before_clip_index, 1);
        assert_eq!(second.after_clip_index, 2);
        approx(second.cut_sec, 10.0);
        // Track 1 counts its own cuts from 0.
        let other = resolve_transition_span(&clips, 3.0, 5.0, 1).expect("track 1 resolves");
        assert_eq!(other.cut_index, 0);
        assert_eq!((other.before_clip_index, other.after_clip_index), (3, 4));
        // No pair within tolerance / no pair at all / degenerate spans.
        assert_eq!(resolve_transition_span(&clips, 20.0, 22.0, 0), None);
        assert_eq!(resolve_transition_span(&clips, 0.0, 1.0, 5), None);
        assert_eq!(resolve_transition_span(&clips, 4.0, 4.0, 0), None);
        assert_eq!(resolve_transition_span(&clips, 5.0, 3.0, 0), None);
        assert_eq!(resolve_transition_span(&clips, f32::NAN, 5.0, 0), None);
        let single = vec![clip(0, 0.0, 4.0)];
        assert_eq!(resolve_transition_span(&single, 3.0, 5.0, 0), None);
    }

    #[test]
    fn transition_duration_at_handle_table() {
        use crate::transitions::{TransitionAlignment, TransitionKind};
        let long_prev = Some((0.0, 4.0));
        let long_next = Some((4.0, 10.0));
        // (edge, alignment, cut, pointer, prev, next, kind, expected)
        let cases: [(
            TransitionHandleEdge,
            TransitionAlignment,
            f32,
            f32,
            Option<(f32, f32)>,
            Option<(f32, f32)>,
            Option<TransitionKind>,
            Option<f32>,
        ); 20] = [
            // Center: both edges measure around the cut, doubled.
            (TransitionHandleEdge::Left, TransitionAlignment::Center, 4.0, 3.0, long_prev, long_next, None, Some(2.0)),
            (TransitionHandleEdge::Right, TransitionAlignment::Center, 4.0, 5.0, long_prev, long_next, None, Some(2.0)),
            (TransitionHandleEdge::Right, TransitionAlignment::Center, 4.0, 4.5, long_prev, long_next, None, Some(1.0)),
            (TransitionHandleEdge::Left, TransitionAlignment::Center, 4.0, 3.75, long_prev, long_next, None, Some(0.5)),
            // Global panel max caps a long drag (raw 3.0 -> 2.0).
            (TransitionHandleEdge::Right, TransitionAlignment::Center, 4.0, 5.5, long_prev, long_next, None, Some(2.0)),
            // Onto / past the cut stops at the global minimum.
            (TransitionHandleEdge::Right, TransitionAlignment::Center, 4.0, 4.0, long_prev, long_next, None, Some(0.1)),
            (TransitionHandleEdge::Right, TransitionAlignment::Center, 4.0, 3.0, long_prev, long_next, None, Some(0.1)),
            // Start: only the right edge moves; left is pinned.
            (TransitionHandleEdge::Right, TransitionAlignment::Start, 4.0, 6.0, long_prev, long_next, None, Some(2.0)),
            (TransitionHandleEdge::Right, TransitionAlignment::Start, 4.0, 4.25, long_prev, long_next, None, Some(0.25)),
            (TransitionHandleEdge::Left, TransitionAlignment::Start, 4.0, 6.0, long_prev, long_next, None, None),
            // End: only the left edge moves; right is pinned.
            (TransitionHandleEdge::Left, TransitionAlignment::End, 4.0, 2.0, long_prev, long_next, None, Some(2.0)),
            (TransitionHandleEdge::Right, TransitionAlignment::End, 4.0, 2.0, long_prev, long_next, None, None),
            // Neighbour cap beats the panel max: Center may reach
            // twice the shorter neighbour (next is 0.6s -> 1.2s).
            (TransitionHandleEdge::Right, TransitionAlignment::Center, 4.0, 5.0, long_prev, Some((4.0, 4.6)), None, Some(1.2)),
            // Start is capped by the after handle only (prev ignored).
            (TransitionHandleEdge::Right, TransitionAlignment::Start, 4.0, 6.0, Some((3.9, 4.0)), Some((4.0, 5.0)), None, Some(1.0)),
            // End is capped by the before handle only (next ignored).
            (TransitionHandleEdge::Left, TransitionAlignment::End, 4.0, 2.0, Some((3.5, 4.0)), Some((4.0, 4.1)), None, Some(0.5)),
            // No neighbours: unbounded, panel range only.
            (TransitionHandleEdge::Right, TransitionAlignment::Center, 4.0, 6.0, None, None, None, Some(2.0)),
            // Per-kind bounds: Flash caps at 1.0s, FilmBurn floors at 0.25s.
            (TransitionHandleEdge::Right, TransitionAlignment::Center, 4.0, 5.0, long_prev, long_next, Some(TransitionKind::Flash), Some(1.0)),
            (TransitionHandleEdge::Right, TransitionAlignment::Center, 4.0, 4.0, long_prev, long_next, Some(TransitionKind::FilmBurn), Some(0.25)),
            // Degenerate neighbour below the minimum: the cap wins.
            (TransitionHandleEdge::Right, TransitionAlignment::Center, 4.0, 4.5, long_prev, Some((4.0, 4.04)), None, Some(0.08)),
            // Non-finite inputs drag nothing.
            (TransitionHandleEdge::Right, TransitionAlignment::Center, 4.0, f32::NAN, long_prev, long_next, None, None),
        ];
        for (index, (edge, alignment, cut, pointer, prev, next, kind, expected)) in
            cases.iter().enumerate()
        {
            let got = transition_duration_at_handle(
                *edge,
                *alignment,
                *cut,
                *pointer,
                *prev,
                *next,
                *kind,
            );
            match (*expected, got) {
                (Some(expected), Some(got)) => {
                    assert!((got - expected).abs() < 1e-4, "case {index}: expected {expected}, got {got}")
                }
                (None, None) => {}
                (expected, got) => panic!("case {index}: expected {expected:?}, got {got:?}"),
            }
        }
        // A non-finite cut drags nothing either.
        assert_eq!(
            transition_duration_at_handle(
                TransitionHandleEdge::Right,
                TransitionAlignment::Center,
                f32::NAN,
                5.0,
                long_prev,
                long_next,
                None,
            ),
            None
        );
    }

    #[test]
    fn transition_span_window_for_duration_table() {
        use crate::transitions::TransitionAlignment;
        assert_eq!(
            transition_span_window_for_duration(4.0, 2.0, TransitionAlignment::Center),
            (3.0, 5.0)
        );
        assert_eq!(
            transition_span_window_for_duration(4.0, 2.0, TransitionAlignment::Start),
            (4.0, 6.0)
        );
        assert_eq!(
            transition_span_window_for_duration(4.0, 2.0, TransitionAlignment::End),
            (2.0, 4.0)
        );
        assert_eq!(
            transition_span_window_for_duration(4.0, 0.0, TransitionAlignment::Center),
            (4.0, 4.0)
        );
    }

    #[test]
    fn transition_drag_intent_carries_track_cut_and_duration() {
        use crate::transitions::TransitionAlignment;
        let drag = TransitionDrag {
            span_index: 2,
            track: 1,
            cut_index: 3,
            after_clip_index: 7,
            edge: TransitionHandleEdge::Right,
            alignment: TransitionAlignment::Center,
            cut_sec: 4.0,
            prev_clip_span: Some((0.0, 4.0)),
            next_clip_span: Some((4.0, 10.0)),
            preview_duration_sec: 1.25,
        };
        assert_eq!(
            transition_duration_changed_from_drag(&drag),
            TransitionDurationChanged {
                track: 1,
                cut_index: 3,
                after_clip_index: 7,
                new_duration_sec: 1.25,
            }
        );
        let outcome = TimelineOutcome::default();
        assert_eq!(outcome.preview_transition_duration, None);
        assert_eq!(outcome.transition_duration_changed, None);
        assert!(!TimelineState::default().is_dragging_transition_handle());
    }

    #[test]
    fn fade_handle_geometry_and_hit_test_table() {
        let rect = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(300.0, 230.0));
        let (head, tail) = fade_handle_rects(rect);
        assert_eq!(head, Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(110.0, 210.0)));
        assert_eq!(tail, Rect::from_min_max(Pos2::new(290.0, 200.0), Pos2::new(300.0, 210.0)));
        assert_eq!(
            fade_handle_triangle_points(rect, FadeHandleEdge::Head),
            [
                Pos2::new(100.0, 200.0),
                Pos2::new(110.0, 200.0),
                Pos2::new(100.0, 210.0),
            ]
        );
        assert_eq!(
            fade_handle_triangle_points(rect, FadeHandleEdge::Tail),
            [
                Pos2::new(300.0, 200.0),
                Pos2::new(290.0, 200.0),
                Pos2::new(300.0, 210.0),
            ]
        );
        // (pos, expected): corners inclusive, middle/below-band/outside miss.
        let cases: [(Pos2, Option<FadeHandleEdge>); 11] = [
            (Pos2::new(100.0, 200.0), Some(FadeHandleEdge::Head)),
            (Pos2::new(105.0, 205.0), Some(FadeHandleEdge::Head)),
            (Pos2::new(110.0, 210.0), Some(FadeHandleEdge::Head)),
            (Pos2::new(295.0, 205.0), Some(FadeHandleEdge::Tail)),
            (Pos2::new(300.0, 210.0), Some(FadeHandleEdge::Tail)),
            (Pos2::new(200.0, 205.0), None),
            (Pos2::new(105.0, 211.0), None),
            (Pos2::new(105.0, 229.0), None),
            (Pos2::new(99.0, 205.0), None),
            (Pos2::new(301.0, 205.0), None),
            (Pos2::new(105.0, 199.0), None),
        ];
        for (index, (pos, expected)) in cases.iter().enumerate() {
            assert_eq!(
                fade_handle_hit_test(rect, *pos),
                *expected,
                "case {index}: pos {pos:?}"
            );
        }
        // Narrower than two grips: zones overlap, head wins.
        let narrow = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(115.0, 230.0));
        assert_eq!(
            fade_handle_hit_test(narrow, Pos2::new(107.0, 205.0)),
            Some(FadeHandleEdge::Head)
        );
        assert_eq!(
            fade_handle_hit_test(narrow, Pos2::new(113.0, 205.0)),
            Some(FadeHandleEdge::Tail)
        );
        // Shorter than the grip height: the grip height clamps inside.
        let short = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(300.0, 206.0));
        assert_eq!(fade_handle_rect(short, FadeHandleEdge::Head).max.y, 206.0);
        // Degenerate / non-finite inputs hit nothing.
        let flat = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(100.0, 230.0));
        assert_eq!(fade_handle_hit_test(flat, Pos2::new(100.0, 205.0)), None);
        assert_eq!(fade_handle_hit_test(rect, Pos2::new(f32::NAN, 205.0)), None);
        assert_eq!(fade_handle_tooltip(FadeHandleEdge::Head), "Fade in — drag to resize");
        assert_eq!(fade_handle_tooltip(FadeHandleEdge::Tail), "Fade out — drag to resize");
    }

    #[test]
    fn fade_duration_clamp_table() {
        // (clip_duration, other_fade, expected max): half-clip cap
        // (web inspector slider max), pair room only bites past half.
        let max_cases: [(f32, f32, f32); 9] = [
            (4.0, 0.0, 2.0),
            (4.0, 1.0, 2.0),
            (4.0, 2.0, 2.0),
            (4.0, 3.0, 1.0),
            (4.0, 10.0, 0.0),
            (4.0, f32::NAN, 2.0),
            (5.0, -1.0, 2.5),
            (0.0, 0.0, 0.0),
            (f32::NAN, 0.0, 0.0),
        ];
        for (index, (duration, other, expected)) in max_cases.iter().enumerate() {
            let got = max_fade_duration_sec(*duration, *other);
            assert!(
                (got - expected).abs() < 1e-4,
                "max case {index}: expected {expected}, got {got}"
            );
        }
        // (candidate, clip_duration, other, expected sanitized)
        let sanitize_cases: [(f32, f32, f32, f32); 7] = [
            (1.5, 4.0, 0.0, 1.5),
            (3.0, 4.0, 0.0, 2.0),
            (-1.0, 4.0, 0.0, 0.0),
            (f32::NAN, 4.0, 0.0, 0.0),
            (f32::INFINITY, 4.0, 0.0, 0.0),
            (2.0, 4.0, 3.0, 1.0),
            (0.25, 4.0, 0.0, 0.25),
        ];
        for (index, (candidate, duration, other, expected)) in sanitize_cases.iter().enumerate() {
            let got = sanitize_fade_duration_sec(*candidate, *duration, *other);
            assert!(
                (got - expected).abs() < 1e-4,
                "sanitize case {index}: expected {expected}, got {got}"
            );
        }
    }

    #[test]
    fn fade_duration_at_handle_table() {
        // Clip spans [2, 6]. (edge, start, duration, other, pointer, expected)
        let cases: [(FadeHandleEdge, f32, f32, f32, f32, Option<f32>); 12] = [
            (FadeHandleEdge::Head, 2.0, 4.0, 0.0, 3.0, Some(1.0)),
            (FadeHandleEdge::Head, 2.0, 4.0, 0.0, 1.0, Some(0.0)),
            (FadeHandleEdge::Head, 2.0, 4.0, 0.0, 6.0, Some(2.0)),
            (FadeHandleEdge::Head, 2.0, 4.0, 1.5, 5.0, Some(2.0)),
            (FadeHandleEdge::Head, 2.0, 4.0, 3.0, 4.0, Some(1.0)),
            (FadeHandleEdge::Tail, 2.0, 4.0, 0.0, 5.0, Some(1.0)),
            (FadeHandleEdge::Tail, 2.0, 4.0, 0.0, 7.0, Some(0.0)),
            (FadeHandleEdge::Tail, 2.0, 4.0, 0.0, 2.0, Some(2.0)),
            (FadeHandleEdge::Tail, 2.0, 4.0, 0.5, 2.5, Some(2.0)),
            (FadeHandleEdge::Head, 2.0, 0.0, 0.0, 2.5, Some(0.0)),
            (FadeHandleEdge::Head, 2.0, 4.0, 0.0, f32::NAN, None),
            (FadeHandleEdge::Tail, f32::NAN, 4.0, 0.0, 5.0, None),
        ];
        for (index, (edge, start, duration, other, pointer, expected)) in
            cases.iter().enumerate()
        {
            let got = fade_duration_at_handle(*edge, *start, *duration, *other, *pointer);
            match (*expected, got) {
                (Some(expected), Some(got)) => assert!(
                    (got - expected).abs() < 1e-4,
                    "case {index}: expected {expected}, got {got}"
                ),
                (None, None) => {}
                (expected, got) => panic!("case {index}: expected {expected:?}, got {got:?}"),
            }
        }
    }

    #[test]
    fn fade_gain_and_envelope_table() {
        // (local, duration, fade_in, fade_out, expected gain)
        let gain_cases: [(f32, f32, f32, f32, f32); 9] = [
            (0.0, 4.0, 2.0, 0.0, 0.0),
            (1.0, 4.0, 2.0, 0.0, 0.5),
            (2.0, 4.0, 2.0, 0.0, 1.0),
            (3.0, 4.0, 2.0, 0.0, 1.0),
            (4.0, 4.0, 0.0, 2.0, 0.0),
            (3.0, 4.0, 0.0, 2.0, 0.5),
            (2.5, 5.0, 5.0, 5.0, 0.5),
            (0.0, 0.0, 1.0, 1.0, 1.0),
            (f32::NAN, 4.0, 1.0, 0.0, 1.0),
        ];
        for (index, (local, duration, fade_in, fade_out, expected)) in
            gain_cases.iter().enumerate()
        {
            let got = fade_gain_at_local_time(*local, *duration, *fade_in, *fade_out);
            assert!(
                (got - expected).abs() < 1e-4,
                "gain case {index}: expected {expected}, got {got}"
            );
        }
        // Rect (100,200)-(500,230), D=4: base y=228, top y=216.
        let rect = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(500.0, 230.0));
        let assert_points = |label: &str, got: Vec<Pos2>, expected: [(f32, f32); 4], count: usize| {
            assert_eq!(got.len(), count, "{label}: point count");
            for (index, (expected_x, expected_y)) in expected.iter().take(count).enumerate() {
                let point = got[index];
                assert!(
                    (point.x - expected_x).abs() < 1e-3 && (point.y - expected_y).abs() < 1e-3,
                    "{label} point {index}: expected ({expected_x}, {expected_y}), got {point:?}"
                );
            }
        };
        assert_points(
            "fade-in only",
            fade_envelope_points(rect, 4.0, 1.0, 0.0),
            [(100.0, 228.0), (200.0, 216.0), (500.0, 216.0), (0.0, 0.0)],
            3,
        );
        assert_points(
            "both fades",
            fade_envelope_points(rect, 4.0, 1.0, 1.0),
            [(100.0, 228.0), (200.0, 216.0), (400.0, 216.0), (500.0, 228.0)],
            4,
        );
        // Overlapping legacy pair (in = out = duration): crossing
        // midpoint at gain 0.5, the web envelope's peak point.
        assert_points(
            "overlapping",
            fade_envelope_points(rect, 4.0, 4.0, 4.0),
            [(100.0, 228.0), (300.0, 222.0), (500.0, 228.0), (0.0, 0.0)],
            3,
        );
        // No fades / too narrow / degenerate rects paint nothing.
        assert!(fade_envelope_points(rect, 4.0, 0.0, 0.0).is_empty());
        let narrow = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(108.0, 230.0));
        assert!(fade_envelope_points(narrow, 4.0, 1.0, 0.0).is_empty());
        let nan_rect = Rect::from_min_max(Pos2::new(f32::NAN, 200.0), Pos2::new(500.0, 230.0));
        assert!(fade_envelope_points(nan_rect, 4.0, 1.0, 0.0).is_empty());
        assert!(fade_envelope_points(rect, 0.0, 1.0, 0.0).is_empty());
    }

    #[test]
    fn fade_builders_clamp_and_sanitized_durations_stay_raw() {
        // 4s clip: each side caps at half (2s); pair clamp is sequential.
        let both = clip(0, 0.0, 4.0).with_fades(3.0, 3.0);
        assert_eq!(both.sanitized_fade_durations_sec(), (2.0, 2.0));
        let single = clip(0, 0.0, 4.0).with_fade_in_sec(10.0);
        assert_eq!(single.fade_in_sec, 2.0);
        // Fade-out clamps against the already-stored fade-in (1.5s in
        // leaves the pair room at exactly the half cap, 2.0s).
        let out = clip(0, 0.0, 4.0).with_fade_in_sec(1.5).with_fade_out_sec(3.0);
        assert_eq!(out.sanitized_fade_durations_sec(), (1.5, 2.0));
        let nan_pair = clip(0, 0.0, 4.0).with_fades(f32::NAN, 1.0);
        assert_eq!(nan_pair.sanitized_fade_durations_sec(), (0.0, 1.0));
        // Direct field assignment (legacy overlap) reads back raw —
        // only the drag clamp enforces half/pair.
        let mut legacy = clip(0, 0.0, 4.0);
        legacy.fade_in_sec = 3.0;
        legacy.fade_out_sec = 3.0;
        assert_eq!(legacy.sanitized_fade_durations_sec(), (3.0, 3.0));
        legacy.fade_in_sec = f32::NAN;
        assert_eq!(legacy.sanitized_fade_durations_sec(), (0.0, 3.0));
    }

    #[test]
    fn fade_drag_intent_carries_clip_track_and_pair() {
        let drag = FadeDrag {
            clip_index: 3,
            track: 1,
            edge: FadeHandleEdge::Tail,
            clip_start_sec: 2.0,
            clip_duration_sec: 4.0,
            original_fade_in_sec: 0.5,
            original_fade_out_sec: 0.0,
            preview_fade_in_sec: 0.5,
            preview_fade_out_sec: 1.25,
        };
        assert_eq!(
            fade_change_from_drag(&drag),
            ClipFadeDurationChanged {
                clip_index: 3,
                track: 1,
                new_fade_in_sec: 0.5,
                new_fade_out_sec: 1.25,
            }
        );
        let outcome = TimelineOutcome::default();
        assert_eq!(outcome.preview_fade_changed, None);
        assert_eq!(outcome.fade_duration_changed, None);
        assert!(!TimelineState::default().is_dragging_fade_handle());
    }

    #[test]
    fn apply_move_and_trim_applies_fade_reports() {
        let mut clips = vec![clip(0, 0.0, 4.0)];
        let outcome = TimelineOutcome {
            preview_fade_changed: Some(ClipFadeDurationChanged {
                clip_index: 0,
                track: 0,
                new_fade_in_sec: 1.0,
                new_fade_out_sec: 0.5,
            }),
            ..Default::default()
        };
        apply_move_and_trim(&mut clips, &outcome);
        assert_eq!(clips[0].sanitized_fade_durations_sec(), (1.0, 0.5));
        let outcome = TimelineOutcome {
            fade_duration_changed: Some(ClipFadeDurationChanged {
                clip_index: 0,
                track: 0,
                new_fade_in_sec: 2.0,
                new_fade_out_sec: 0.0,
            }),
            ..Default::default()
        };
        apply_move_and_trim(&mut clips, &outcome);
        assert_eq!(clips[0].sanitized_fade_durations_sec(), (2.0, 0.0));
    }

    #[test]
    fn clip_gain_clamp_and_builder_table() {
        // (candidate, expected sanitized volume): the web
        // `clampVolume` ceiling `0..=4`, non-finite -> unity `1.0`
        // (the `model::Clip::volume` load repair / inspector rule).
        let cases: [(f32, f32); 10] = [
            (-1.0, 0.0),
            (-0.0, 0.0),
            (0.0, 0.0),
            (0.5, 0.5),
            (1.0, 1.0),
            (2.5, 2.5),
            (4.0, 4.0),
            (5.0, 4.0),
            (f32::NAN, 1.0),
            (f32::INFINITY, 1.0),
        ];
        for (index, (candidate, expected)) in cases.iter().enumerate() {
            let got = sanitize_clip_gain(*candidate);
            assert!(
                (got - expected).abs() < 1e-6,
                "sanitize case {index}: expected {expected}, got {got}"
            );
        }
        // The builder clamps onto the stored field; `new` defaults
        // to unity so existing callers simply get rest level.
        assert_eq!(clip(0, 0.0, 4.0).volume, 1.0);
        assert_eq!(clip(0, 0.0, 4.0).with_volume(5.0).volume, 4.0);
        assert_eq!(clip(0, 0.0, 4.0).with_volume(f32::NAN).volume, 1.0);
        assert_eq!(clip(0, 0.0, 4.0).with_volume(0.25).volume, 0.25);
        // Direct field assignment reads back sanitized, without
        // mutating the stored value.
        let mut legacy = clip(0, 0.0, 4.0);
        legacy.volume = 99.0;
        assert_eq!(legacy.sanitized_volume(), 4.0);
        assert_eq!(legacy.volume, 99.0);
        legacy.volume = f32::NAN;
        assert_eq!(legacy.sanitized_volume(), 1.0);
    }

    #[test]
    fn clip_gain_line_geometry_table() {
        // Rect (100,200)-(300,230): inset span y 201..229 (h=28),
        // unity (0 dB) at 40% down -> 212.2; the web dB scale, NOT a
        // linear gain/4 fraction (gain 0.5 would sit at 222.0
        // linearly; the log knee puts it at ~217.07).
        let rect = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(300.0, 230.0));
        let y_cases: [(f32, f32); 6] = [
            (0.0, 229.0),
            (0.5, 217.068_3),
            (1.0, 212.2),
            (2.0, 206.580_77),
            (4.0, 201.0),
            (99.0, 201.0),
        ];
        for (index, (volume, expected_y)) in y_cases.iter().enumerate() {
            let got = clip_gain_line_y(rect, *volume)
                .unwrap_or_else(|| panic!("y case {index}: expected Some(y)"));
            assert!(
                (got - expected_y).abs() < 0.01,
                "y case {index}: volume {volume} expected y {expected_y}, got {got}"
            );
        }
        // Endpoints span the full rect width at the unity height.
        let points = clip_gain_line_points(rect, 1.0);
        assert_eq!(points.len(), 2);
        assert!((points[0].x - 100.0).abs() < 1e-3 && (points[0].y - 212.2).abs() < 0.01);
        assert!((points[1].x - 300.0).abs() < 1e-3 && (points[1].y - 212.2).abs() < 0.01);
        // The web `width <= 24` skip, degenerate and non-finite
        // rects paint nothing.
        let narrow = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(124.0, 230.0));
        assert_eq!(clip_gain_line_y(narrow, 1.0), None);
        assert!(clip_gain_line_points(narrow, 1.0).is_empty());
        let just_wide_enough =
            Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(125.0, 230.0));
        assert!(clip_gain_line_y(just_wide_enough, 1.0).is_some());
        let flat = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(300.0, 201.5));
        assert_eq!(clip_gain_line_y(flat, 1.0), None);
        let nan_rect = Rect::from_min_max(Pos2::new(f32::NAN, 200.0), Pos2::new(300.0, 230.0));
        assert_eq!(clip_gain_line_y(nan_rect, 1.0), None);
        // Non-finite volume paints at unity (sanitized read).
        let nan_y = clip_gain_line_y(rect, f32::NAN).unwrap_or(f32::NAN);
        assert!((nan_y - 212.2).abs() < 0.01, "non-finite volume y: {nan_y}");
    }

    #[test]
    fn clip_gain_at_y_inverts_line_and_saturates() {
        let rect = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(300.0, 230.0));
        // Round-trip through the paint mapping for interior gains
        // (0 and the >= +12 dB top saturate exactly, checked below).
        for volume in [0.1_f32, 0.25, 0.5, 1.0, 2.0, 3.0] {
            let y = clip_gain_line_y(rect, volume)
                .unwrap_or_else(|| panic!("no line y for volume {volume}"));
            let got = clip_gain_at_y(rect, y)
                .unwrap_or_else(|| panic!("no gain at y for volume {volume}"));
            assert!(
                (got - volume).abs() < 1e-3,
                "round-trip volume {volume}: expected {volume}, got {got}"
            );
        }
        // Pointer past either body edge saturates: bottom is
        // silence, top is +12 dB (≈3.981, the dB-scale ceiling —
        // not the 4.0 linear clamp).
        assert_eq!(clip_gain_at_y(rect, 229.0), Some(0.0));
        assert_eq!(clip_gain_at_y(rect, 10_000.0), Some(0.0));
        let top = clip_gain_at_y(rect, 201.0).unwrap_or(f32::NAN);
        assert!((top - 3.981_071_7).abs() < 1e-3, "top gain: {top}");
        let above = clip_gain_at_y(rect, -1_000.0).unwrap_or(f32::NAN);
        assert!((above - 3.981_071_7).abs() < 1e-3, "above-top gain: {above}");
        // Degenerate / non-finite inputs have no gain.
        assert_eq!(clip_gain_at_y(rect, f32::NAN), None);
        let narrow = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(124.0, 230.0));
        assert_eq!(clip_gain_at_y(narrow, 212.2), None);
    }

    #[test]
    fn clip_gain_line_hit_test_and_rect_table() {
        // Unity line at y=212.2 on this rect; band ±3px inclusive.
        let rect = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(300.0, 230.0));
        let cases: [(Pos2, bool); 9] = [
            (Pos2::new(200.0, 212.2), true),
            (Pos2::new(200.0, 209.2), true),
            (Pos2::new(200.0, 215.2), true),
            (Pos2::new(200.0, 209.1), false),
            (Pos2::new(200.0, 215.3), false),
            (Pos2::new(100.0, 212.2), true),
            (Pos2::new(300.0, 212.2), true),
            (Pos2::new(99.0, 212.2), false),
            (Pos2::new(301.0, 212.2), false),
        ];
        for (index, (pos, expected)) in cases.iter().enumerate() {
            assert_eq!(
                clip_gain_line_hit_test(rect, 1.0, *pos),
                *expected,
                "hit case {index}: pos {pos:?}"
            );
        }
        assert!(!clip_gain_line_hit_test(rect, 1.0, Pos2::new(f32::NAN, 212.2)));
        // Too-narrow clips never hit (web width skip).
        let narrow = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(124.0, 230.0));
        assert!(!clip_gain_line_hit_test(narrow, 1.0, Pos2::new(112.0, 212.2)));
        // The hit rect is the full width by the ±3px band.
        let hit_rect = clip_gain_line_hit_rect(rect, 1.0).expect("unity hit rect");
        assert!((hit_rect.min.x - 100.0).abs() < 1e-3);
        assert!((hit_rect.max.x - 300.0).abs() < 1e-3);
        assert!((hit_rect.min.y - 209.2).abs() < 0.01, "band top: {}", hit_rect.min.y);
        assert!((hit_rect.max.y - 215.2).abs() < 0.01, "band bottom: {}", hit_rect.max.y);
        assert_eq!(clip_gain_line_hit_rect(narrow, 1.0), None);
        assert_eq!(clip_gain_tooltip(), "Clip gain — drag to adjust volume");
    }

    #[test]
    fn gain_drag_intent_carries_clip_track_and_volume() {
        let drag = GainDrag {
            clip_index: 3,
            track: 1,
            clip_rect: Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(300.0, 230.0)),
            preview_volume: 0.75,
        };
        assert_eq!(
            gain_change_from_drag(&drag),
            ClipGainChanged {
                clip_index: 3,
                track: 1,
                new_volume: 0.75,
            }
        );
        let outcome = TimelineOutcome::default();
        assert_eq!(outcome.preview_gain_changed, None);
        assert_eq!(outcome.gain_changed, None);
        assert!(!TimelineState::default().is_dragging_gain_line());
    }

    #[test]
    fn apply_move_and_trim_applies_gain_reports() {
        let mut clips = vec![clip(0, 0.0, 4.0)];
        let outcome = TimelineOutcome {
            preview_gain_changed: Some(ClipGainChanged {
                clip_index: 0,
                track: 0,
                new_volume: 0.5,
            }),
            ..Default::default()
        };
        apply_move_and_trim(&mut clips, &outcome);
        assert_eq!(clips[0].volume, 0.5);
        let outcome = TimelineOutcome {
            gain_changed: Some(ClipGainChanged {
                clip_index: 0,
                track: 0,
                new_volume: 2.0,
            }),
            ..Default::default()
        };
        apply_move_and_trim(&mut clips, &outcome);
        assert_eq!(clips[0].volume, 2.0);
        // An out-of-range index applies nothing (and cannot panic).
        let outcome = TimelineOutcome {
            gain_changed: Some(ClipGainChanged {
                clip_index: 9,
                track: 0,
                new_volume: 0.0,
            }),
            ..Default::default()
        };
        apply_move_and_trim(&mut clips, &outcome);
        assert_eq!(clips[0].volume, 2.0);
    }

    #[test]
    fn clip_gain_serde_round_trip_and_legacy_unity_default() {
        let clip = clip(0, 0.0, 4.0).with_volume(0.5);
        let json = serde_json::to_string(&clip).expect("serialize clip with volume");
        assert!(json.contains("\"volume\":0.5"), "volume wire shape: {json}");
        let restored: TimelineClip =
            serde_json::from_str(&json).expect("deserialize clip with volume");
        assert_eq!(restored, clip);
        // Pre-T2708 JSON (no volume field) deserializes at unity,
        // never silence (the `default_clip_gain` serde default).
        let legacy: TimelineClip = serde_json::from_str(
            r#"{"track":0,"start_sec":0.0,"duration_sec":1.0,"label":"x","color":[255,0,0,255],"peaks":null,"keyframe_secs":[],"group_id":null,"speed_rate":1.0}"#,
        )
        .expect("deserialize legacy clip");
        assert_eq!(legacy.volume, 1.0);
        assert_eq!(legacy.sanitized_volume(), 1.0);
    }

    #[test]
    fn fade_serde_round_trip_and_legacy_default() {
        let clip = clip(0, 0.0, 4.0).with_fades(0.5, 1.5);
        let json = serde_json::to_string(&clip).expect("serialize clip with fades");
        assert!(json.contains("\"fade_in_sec\":0.5"), "fade-in wire shape: {json}");
        assert!(json.contains("\"fade_out_sec\":1.5"), "fade-out wire shape: {json}");
        let restored: TimelineClip =
            serde_json::from_str(&json).expect("deserialize clip with fades");
        assert_eq!(restored, clip);
        // Pre-T2623 JSON (no fade fields) deserializes as no fades.
        let legacy: TimelineClip = serde_json::from_str(
            r#"{"track":0,"start_sec":0.0,"duration_sec":1.0,"label":"x","color":[255,0,0,255],"peaks":null,"keyframe_secs":[],"group_id":null,"speed_rate":1.0}"#,
        )
        .expect("deserialize legacy clip");
        assert_eq!(legacy.sanitized_fade_durations_sec(), (0.0, 0.0));
    }

    #[test]
    fn timeline_widget_paints_transition_spans_without_panic() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        // Two adjacent clips on track 0 (one cut between them) plus
        // degenerate/out-of-range spans that must be skipped, not
        // panic: a NaN bound, an inverted span, and a span on a
        // track past the single painted row.
        let clips = vec![clip(0, 0.0, 4.0), clip(0, 4.0, 4.0)];
        let mut state = TimelineState {
            transition_spans: vec![
                (3.5, 4.5, 0),
                (f32::NAN, 1.0, 0),
                (6.0, 5.0, 0),
                (0.0, 1.0, 5),
            ],
            ..Default::default()
        };
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(400.0, 300.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    timeline_ui_readonly(ui, &mut state, &clips);
                });
            },
        );
        // The widget ran its paint pass (one row sized the headers)
        // and left the caller's spans untouched.
        assert_eq!(state.track_mixer.len(), 1);
        assert_eq!(state.transition_spans.len(), 4);
        assert_eq!(state.transition_spans[0], (3.5, 4.5, 0));
    }

    #[test]
    fn peer_color_index_hashes_names_into_the_palette() {
        // T2383: FNV-1a-32 over the name's UTF-8 bytes, modulo the
        // 6-colour palette. The default state paints no peers.
        assert!(
            TimelineState::default().peer_playheads.is_empty(),
            "default state paints no peer playheads (pre-T2383 behaviour)"
        );
        assert_eq!(PEER_PLAYHEAD_COLORS.len(), 6);
        // (name, expected palette index) — computed from the FNV-1a
        // definition in `peer_color_index`'s docs (offset basis
        // 2166136261, prime 16777619).
        let cases: [(&str, usize); 6] = [
            ("", 1),
            ("Ada Lovelace", 0),
            ("Bob", 4),
            ("Dave", 5),
            ("bob", 2),
            ("Grace Hopper", 1),
        ];
        for (name, expected) in cases {
            assert_eq!(peer_color_index(name), expected, "name {name:?}");
            assert_eq!(
                peer_playhead_color(name),
                PEER_PLAYHEAD_COLORS[expected],
                "name {name:?}"
            );
            // Deterministic: a second lookup yields the same index.
            assert_eq!(peer_color_index(name), expected, "name {name:?} (repeat)");
        }
        // Case-sensitive: differing only in case changes the colour.
        assert_ne!(peer_color_index("Bob"), peer_color_index("bob"));
        // The palette itself is six distinct hues.
        for (i, color) in PEER_PLAYHEAD_COLORS.iter().enumerate() {
            assert!(
                !PEER_PLAYHEAD_COLORS[..i].contains(color),
                "palette colour {i} repeats an earlier entry"
            );
        }
    }

    #[test]
    fn peer_playhead_x_skips_out_of_range_seconds() {
        // T2383: baseline geometry origin_x=100 (the frozen gutter
        // edge at zero scroll), 10px/s, canvas 500x200.
        let canvas = Rect::from_min_max(Pos2::ZERO, Pos2::new(500.0, 200.0));
        assert_eq!(peer_playhead_x(0.0, 100.0, 10.0, canvas, 100.0), Some(100.0));
        assert_eq!(peer_playhead_x(1.5, 100.0, 10.0, canvas, 100.0), Some(115.0));
        assert_eq!(peer_playhead_x(40.0, 100.0, 10.0, canvas, 100.0), Some(500.0));
        // Past the canvas right edge paints nothing.
        assert_eq!(peer_playhead_x(41.0, 100.0, 10.0, canvas, 100.0), None);
        assert_eq!(peer_playhead_x(9_999.0, 100.0, 10.0, canvas, 100.0), None);
        // Negative and non-finite seconds paint nothing.
        for bad_sec in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                peer_playhead_x(bad_sec, 100.0, 10.0, canvas, 100.0),
                None,
                "sec {bad_sec}"
            );
        }
        // Left of the frozen header gutter (T2246 rule) paints nothing.
        assert_eq!(peer_playhead_x(1.5, 100.0, 10.0, canvas, 150.0), None);
        // Invalid zoom and non-finite geometry paint nothing.
        for bad_zoom in [0.0, -10.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                peer_playhead_x(1.5, 100.0, bad_zoom, canvas, 100.0),
                None,
                "bad zoom {bad_zoom}"
            );
        }
        assert_eq!(peer_playhead_x(1.5, f32::NAN, 10.0, canvas, 100.0), None);
        assert_eq!(peer_playhead_x(1.5, 100.0, 10.0, canvas, f32::NAN), None);
        // Name-label x: `x + 3.0`, only when strictly inside the canvas.
        assert_eq!(peer_playhead_label_x(110.0, canvas), Some(113.0));
        assert_eq!(peer_playhead_label_x(496.0, canvas), Some(499.0));
        assert_eq!(peer_playhead_label_x(497.0, canvas), None);
        assert_eq!(peer_playhead_label_x(498.5, canvas), None);
        assert_eq!(peer_playhead_label_x(f32::NAN, canvas), None);
    }

    #[test]
    fn timeline_widget_paints_peer_playheads_without_panic() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        // Two adjacent clips plus peer entries covering an in-range
        // peer (sharing the local playhead second, explicit colour),
        // a peer past the timeline end, a NaN-second peer, a
        // negative-second peer, an empty-label peer and a
        // long-label peer (flag truncation path) — the
        // out-of-range entries must be skipped, not panic.
        let clips = vec![clip(0, 0.0, 4.0), clip(0, 4.0, 4.0)];
        let mut state = TimelineState {
            playhead_sec: 2.0,
            peer_playheads: vec![
                PeerPlayhead::with_color_rgb(2.0, [56, 189, 248], "Ada Lovelace"),
                PeerPlayhead::new(9_999.0, "Far Away"),
                PeerPlayhead::new(f64::NAN, "No Time"),
                PeerPlayhead::new(-3.0, "Backwards"),
                PeerPlayhead::new(1.0, ""),
                PeerPlayhead::new(1.5, "A Very Long Peer Name Indeed"),
            ],
            ..Default::default()
        };
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(400.0, 300.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    timeline_ui_readonly(ui, &mut state, &clips);
                });
            },
        );
        // The widget ran its paint pass (one row sized the headers)
        // and left the caller's peer list untouched.
        assert_eq!(state.track_mixer.len(), 1);
        assert_eq!(state.peer_playheads.len(), 6);
        assert_eq!(
            state.peer_playheads[0],
            PeerPlayhead::with_color_rgb(2.0, [56, 189, 248], "Ada Lovelace")
        );
    }

    #[test]
    fn peer_playhead_paint_color_prefers_explicit_rgb_then_hashes_label() {
        // T2581: an explicit colour wins even when the label hash
        // would pick a different palette entry ("Bob" hashes to
        // palette[4]); no explicit colour falls back to the hash.
        let explicit = PeerPlayhead::with_color_rgb(1.0, [10, 20, 30], "Bob");
        assert_eq!(explicit.paint_color(), Color32::from_rgb(10, 20, 30));
        assert_ne!(explicit.paint_color(), peer_playhead_color("Bob"));
        for label in ["Ada Lovelace", "Bob", "Grace Hopper", ""] {
            let peer = PeerPlayhead::new(2.5, label);
            assert_eq!(peer.color_rgb, None, "label {label:?}");
            assert_eq!(
                peer.paint_color(),
                peer_playhead_color(label),
                "label {label:?} falls back to the name hash"
            );
        }
        // `with_color` stores the egui colour's channels (the
        // palette sky, PEER_PLAYHEAD_COLORS[0], for "Ada Lovelace").
        let via_color = PeerPlayhead::with_color(3.0, PEER_PLAYHEAD_COLORS[0], "Ada Lovelace");
        assert_eq!(via_color.color_rgb, Some([56, 189, 248]));
        assert_eq!(via_color.paint_color(), PEER_PLAYHEAD_COLORS[0]);
        // Snapshot-tuple conversions keep (name, sec) order.
        assert_eq!(
            PeerPlayhead::from(("Ada Lovelace".to_string(), 2.0)),
            PeerPlayhead::new(2.0, "Ada Lovelace")
        );
        assert_eq!(
            PeerPlayhead::from(("Bob", 1.5)),
            PeerPlayhead::new(1.5, "Bob")
        );
    }

    #[test]
    fn peer_playhead_flag_label_truncates_by_chars_then_width() {
        // T2581 char cap: at/under the cap unchanged, over it the
        // first cap-1 chars plus `…` (exactly cap chars out).
        assert_eq!(PEER_PLAYHEAD_FLAG_MAX_CHARS, 12);
        let char_cases: [(&str, usize, &str); 8] = [
            ("Ada", 12, "Ada"),
            ("Ada Lovelace", 12, "Ada Lovelace"), // exactly at the cap
            ("Bartholomew X", 12, "Bartholomew…"), // 13 chars -> 11 + …
            ("Ada Lovelace", 5, "Ada …"),
            ("Ada Lovelace", 1, "…"),
            ("Ada Lovelace", 0, ""),
            ("", 12, ""),
            ("héllo wörld!!", 5, "héll…"), // char-based, never byte-sliced
        ];
        for (label, max_chars, expected) in char_cases {
            assert_eq!(
                truncate_peer_playhead_label(label, max_chars),
                expected,
                "label {label:?} max {max_chars}"
            );
        }
        // Width pass (flag char width = 0.6 * 9.0 = 5.4px): a short
        // label in a wide canvas is untouched, a narrow canvas
        // ellipsizes by whole slots, and no-width cases are empty.
        // (Widths chosen off exact 5.4px multiples so float slot
        // floors are unambiguous.)
        assert_eq!(peer_playhead_flag_text("Ada", 500.0), "Ada");
        assert_eq!(peer_playhead_flag_text("Ada Lovelace", 500.0), "Ada Lovelace");
        assert_eq!(peer_playhead_flag_text("Ada Lovelace", 30.0), "Ada …");
        assert_eq!(peer_playhead_flag_text("Ada Lovelace", 10.0), "…");
        assert_eq!(peer_playhead_flag_text("Ada Lovelace", 5.0), "");
        assert_eq!(peer_playhead_flag_text("", 500.0), "");
        assert_eq!(peer_playhead_flag_text("Ada", f32::NAN), "");
        assert_eq!(peer_playhead_flag_text("Ada", -10.0), "");
        // The struct method delegates over its own label.
        assert_eq!(
            PeerPlayhead::new(0.0, "Bartholomew X").flag_text(500.0),
            "Bartholomew…"
        );
    }

    #[test]
    fn peer_playhead_flag_rect_sizes_text_and_clamps_to_canvas() {
        // T2581: "Ada" at 5.4px/char + 3px padding each side is
        // 3 * 5.4 + 6 = 22.2px wide, 12px tall, from (label_x, top).
        let canvas = Rect::from_min_max(Pos2::ZERO, Pos2::new(500.0, 200.0));
        let rect = peer_playhead_flag_rect(113.0, 10.0, "Ada", canvas)
            .expect("in-canvas flag rect");
        approx(rect.min.x, 113.0);
        approx(rect.min.y, 10.0);
        approx(rect.max.x, 135.2);
        approx(rect.max.y, 22.0);
        // Right-edge clamping: the rect stops at the canvas edge
        // instead of running past it.
        let clamped = peer_playhead_flag_rect(496.0, 10.0, "Ada", canvas)
            .expect("edge flag rect clamps, not vanishes");
        approx(clamped.min.x, 496.0);
        approx(clamped.max.x, 500.0);
        // Nothing paints for empty text, a flag x at/past the right
        // edge, or non-finite geometry.
        assert_eq!(peer_playhead_flag_rect(113.0, 10.0, "", canvas), None);
        assert_eq!(peer_playhead_flag_rect(500.0, 10.0, "Ada", canvas), None);
        assert_eq!(peer_playhead_flag_rect(f32::NAN, 10.0, "Ada", canvas), None);
        assert_eq!(peer_playhead_flag_rect(113.0, f32::NAN, "Ada", canvas), None);
    }

    #[test]
    fn feed_peer_playheads_replaces_the_whole_vec_and_prunes_stale_peers() {
        // T2581: app-owned identity — each feed replaces, never
        // appends, so a peer missing from the latest feed (left,
        // disconnected) is pruned rather than painting forever.
        let mut state = TimelineState::default();
        assert!(state.peer_playheads.is_empty());
        state.feed_peer_playheads([
            PeerPlayhead::new(1.0, "Ada Lovelace"),
            PeerPlayhead::with_color_rgb(2.0, [52, 211, 153], "Bob"),
        ]);
        assert_eq!(
            state.peer_playheads,
            vec![
                PeerPlayhead::new(1.0, "Ada Lovelace"),
                PeerPlayhead::with_color_rgb(2.0, [52, 211, 153], "Bob"),
            ]
        );
        state.feed_peer_playheads([PeerPlayhead::new(3.0, "Grace Hopper")]);
        assert_eq!(
            state.peer_playheads,
            vec![PeerPlayhead::new(3.0, "Grace Hopper")],
            "second feed prunes both stale peers"
        );
        // The snapshot bridge maps (name, sec) pairs in order with
        // hash-fallback colours, and an empty snapshot clears.
        state.feed_peer_playhead_snapshot(&[
            ("Ada Lovelace".to_string(), 4.0),
            ("Bob".to_string(), 5.5),
        ]);
        assert_eq!(
            state.peer_playheads,
            vec![
                PeerPlayhead::new(4.0, "Ada Lovelace"),
                PeerPlayhead::new(5.5, "Bob"),
            ]
        );
        state.feed_peer_playhead_snapshot(&[]);
        assert!(state.peer_playheads.is_empty());
        state.feed_peer_playheads([PeerPlayhead::new(0.5, "Ada Lovelace")]);
        state.feed_peer_playheads([]);
        assert!(state.peer_playheads.is_empty());
    }

    #[test]
    fn beat_marker_x_and_time_skip_out_of_range_times() {
        // T2626: baseline geometry origin_x=100 (the frozen gutter
        // edge at zero scroll), 10px/s, canvas 500x200 — the same
        // shape as `peer_playhead_x_skips_out_of_range_seconds`,
        // since `beat_marker_x` shares its guards.
        let beat = |time: f64, is_downbeat: bool| crate::markers::BeatMarker {
            time,
            strength: 1.0,
            index: 0,
            is_downbeat,
            extra: std::collections::BTreeMap::new(),
        };
        let canvas = Rect::from_min_max(Pos2::ZERO, Pos2::new(500.0, 200.0));
        assert_eq!(
            beat_marker_x(&beat(0.0, true), 100.0, 10.0, canvas, 100.0),
            Some(100.0)
        );
        assert_eq!(
            beat_marker_x(&beat(1.5, false), 100.0, 10.0, canvas, 100.0),
            Some(115.0)
        );
        assert_eq!(
            beat_marker_x(&beat(40.0, false), 100.0, 10.0, canvas, 100.0),
            Some(500.0)
        );
        // Past the canvas right edge paints nothing.
        assert_eq!(
            beat_marker_x(&beat(41.0, false), 100.0, 10.0, canvas, 100.0),
            None
        );
        assert_eq!(
            beat_marker_x(&beat(9_999.0, false), 100.0, 10.0, canvas, 100.0),
            None
        );
        // Negative and non-finite times paint nothing — and, unlike
        // markers, never collapse onto time zero.
        for bad_sec in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                beat_marker_x(&beat(bad_sec, false), 100.0, 10.0, canvas, 100.0),
                None,
                "sec {bad_sec}"
            );
            assert_eq!(beat_marker_time_sec(&beat(bad_sec, false)), None);
        }
        // Left of the frozen header gutter (T2246 rule) paints nothing.
        assert_eq!(
            beat_marker_x(&beat(1.5, false), 100.0, 10.0, canvas, 150.0),
            None
        );
        // Invalid zoom and non-finite geometry paint nothing.
        for bad_zoom in [0.0, -10.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                beat_marker_x(&beat(1.5, false), 100.0, bad_zoom, canvas, 100.0),
                None,
                "bad zoom {bad_zoom}"
            );
        }
        assert_eq!(
            beat_marker_x(&beat(1.5, false), f32::NAN, 10.0, canvas, 100.0),
            None
        );
        assert_eq!(
            beat_marker_x(&beat(1.5, false), 100.0, 10.0, canvas, f32::NAN),
            None
        );
        // Time sanitization: valid times convert, `-0.0` reads as
        // `0.0`, huge finite times saturate instead of wrapping.
        assert_eq!(beat_marker_time_sec(&beat(1.5, false)), Some(1.5));
        assert_eq!(beat_marker_time_sec(&beat(-0.0, false)), Some(0.0));
        assert_eq!(beat_marker_time_sec(&beat(1.0e300, false)), Some(f32::MAX));
    }

    #[test]
    fn beat_marker_tick_points_and_paint_color_by_downbeat() {
        // T2626: ruler 500x28, tick centred at x=100 on the baseline
        // (y=28). Regular: half-width 3, height 6 (apex y=22).
        // Downbeat: half-width 4, height 9 (apex y=19), dot on apex.
        let ruler_rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(500.0, 28.0));
        let regular = beat_marker_tick_points(100.0, ruler_rect, false);
        approx(regular[0].x, 100.0 - BEAT_TICK_HALF_WIDTH_PX);
        approx(regular[0].y, 28.0);
        approx(regular[1].x, 100.0 + BEAT_TICK_HALF_WIDTH_PX);
        approx(regular[1].y, 28.0);
        approx(regular[2].x, 100.0);
        approx(regular[2].y, 28.0 - BEAT_TICK_HEIGHT_PX);
        let downbeat = beat_marker_tick_points(100.0, ruler_rect, true);
        approx(downbeat[0].x, 100.0 - BEAT_DOWNBEAT_TICK_HALF_WIDTH_PX);
        approx(downbeat[1].x, 100.0 + BEAT_DOWNBEAT_TICK_HALF_WIDTH_PX);
        approx(downbeat[2].y, 28.0 - BEAT_DOWNBEAT_TICK_HEIGHT_PX);
        assert!(BEAT_DOWNBEAT_TICK_HEIGHT_PX > BEAT_TICK_HEIGHT_PX);
        assert!(BEAT_DOWNBEAT_TICK_HALF_WIDTH_PX > BEAT_TICK_HALF_WIDTH_PX);
        assert!(BEAT_DOWNBEAT_DOT_RADIUS_PX > 0.0);
        // Colours mirror the web overlay ramp: orange-400/30 regular,
        // orange-500/60 downbeat — the downbeat stays the stronger.
        assert_eq!(
            beat_marker_paint_color(false),
            Color32::from_rgba_unmultiplied(251, 146, 60, 77)
        );
        assert_eq!(
            beat_marker_paint_color(true),
            Color32::from_rgba_unmultiplied(249, 115, 22, 153)
        );
        assert!(beat_marker_paint_color(true).a() > beat_marker_paint_color(false).a());
    }

    #[test]
    fn feed_beat_markers_replaces_wholesale_and_from_model_clears_on_none() {
        // T2626: mirroring `feed_peer_playheads` — each feed replaces,
        // never appends, so a removed beat prunes instead of painting
        // forever; the model bridge maps the carrier's `Option`.
        let beat = |time: f64, index: i64, is_downbeat: bool| crate::markers::BeatMarker {
            time,
            strength: 0.8,
            index,
            is_downbeat,
            extra: std::collections::BTreeMap::new(),
        };
        let mut state = TimelineState::default();
        assert!(state.beat_markers.is_empty());
        state.feed_beat_markers([beat(0.5, 0, true), beat(1.0, 1, false)]);
        assert_eq!(
            state.beat_markers,
            vec![beat(0.5, 0, true), beat(1.0, 1, false)]
        );
        state.feed_beat_markers([beat(2.0, 2, false)]);
        assert_eq!(
            state.beat_markers,
            vec![beat(2.0, 2, false)],
            "second feed prunes the stale beats"
        );
        let model_beats = vec![beat(3.0, 3, true), beat(3.5, 4, false)];
        state.feed_beat_markers_from_model(Some(&model_beats));
        assert_eq!(state.beat_markers, model_beats);
        state.feed_beat_markers_from_model(None);
        assert!(state.beat_markers.is_empty());
        state.feed_beat_markers([beat(0.25, 5, false)]);
        state.feed_beat_markers([]);
        assert!(state.beat_markers.is_empty());
    }

    #[test]
    fn timeline_widget_paints_beat_markers_without_panic() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        // Two adjacent clips plus beat entries covering an in-range
        // downbeat, an in-range regular beat, a beat past the
        // timeline end, a NaN-time beat and a negative-time beat —
        // the out-of-range entries must be skipped, not panic, and
        // the caller's list must be left untouched.
        let beat = |time: f64, index: i64, is_downbeat: bool| crate::markers::BeatMarker {
            time,
            strength: 1.0,
            index,
            is_downbeat,
            extra: std::collections::BTreeMap::new(),
        };
        let clips = vec![clip(0, 0.0, 4.0), clip(0, 4.0, 4.0)];
        let mut state = TimelineState {
            beat_markers: vec![
                beat(1.0, 0, true),
                beat(2.0, 1, false),
                beat(9_999.0, 2, false),
                beat(f64::NAN, 3, false),
                beat(-3.0, 4, true),
            ],
            ..Default::default()
        };
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(400.0, 300.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    timeline_ui_readonly(ui, &mut state, &clips);
                });
            },
        );
        assert_eq!(state.track_mixer.len(), 1);
        assert_eq!(state.beat_markers.len(), 5);
        assert_eq!(state.beat_markers[0], beat(1.0, 0, true));
        assert!(state.beat_markers[0].is_downbeat);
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
        assert!(state.snap_enabled);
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

    #[test]
    fn split_at_playhead_splits_keyframes_at_cut_and_rebases_right_piece() {
        let color = Color32::from_rgb(10, 20, 30);
        // Clip starts at t=1 and lasts 3s; the playhead at t=3 is a
        // clip-local cut of 2s, so 2.5 rebases to 0.5 on the right piece.
        let mut clips = vec![
            TimelineClip::new(0, 1.0, 3.0, "KF", color).with_keyframes(vec![0.5, 1.5, 2.5]),
        ];
        assert!(split_at_playhead(&mut clips, 3.0));
        assert_eq!(clips.len(), 2);
        approx(clips[0].duration_sec, 2.0);
        assert_eq!(clips[0].keyframe_secs, vec![0.5, 1.5]);
        approx(clips[1].start_sec, 3.0);
        approx(clips[1].duration_sec, 1.0);
        assert_eq!(clips[1].keyframe_secs, vec![0.5]);
    }

    #[test]
    fn split_at_playhead_keyframe_exactly_at_cut_goes_to_right_piece_at_zero() {
        let color = Color32::from_rgb(10, 20, 30);
        let mut clips = vec![
            TimelineClip::new(0, 0.0, 3.0, "KF", color).with_keyframes(vec![0.5, 2.0, 2.5]),
        ];
        assert!(split_at_playhead(&mut clips, 2.0));
        assert_eq!(clips[0].keyframe_secs, vec![0.5]);
        assert_eq!(clips[1].keyframe_secs, vec![0.0, 0.5]);
    }

    #[test]
    fn split_at_playhead_without_keyframes_leaves_both_pieces_empty() {
        let mut clips = vec![clip(0, 0.0, 3.0)];
        assert!(split_at_playhead(&mut clips, 1.0));
        assert_eq!(clips.len(), 2);
        assert!(clips[0].keyframe_secs.is_empty());
        assert!(clips[1].keyframe_secs.is_empty());
    }

    // -- editing: blade tool (MIGRATION 3.4.3) ------------------------------

    #[test]
    fn blade_split_time_at_inside_edges_and_outside() {
        // Clip spans [2, 6); the default edge epsilon is the snap
        // threshold at the default zoom (8px / 80px/s = 0.1s).
        let clip = clip(0, 2.0, 4.0);
        // Strictly inside, clear of both edges: the click time itself.
        assert_eq!(blade_split_time_at(4.0, &clip), Some(4.0));
        assert_eq!(blade_split_time_at(2.5, &clip), Some(2.5));
        assert_eq!(blade_split_time_at(5.5, &clip), Some(5.5));
        // Just beyond the epsilon from either edge still cuts.
        assert_eq!(blade_split_time_at(2.11, &clip), Some(2.11));
        assert_eq!(blade_split_time_at(5.89, &clip), Some(5.89));
        // Exact edges and everything outside never cut.
        for click in [0.0, 1.9, 2.0, 6.0, 6.1, 100.0, -1.0] {
            assert_eq!(blade_split_time_at(click, &clip), None, "click {click}");
        }
        // Within the epsilon of an edge (inclusive of its boundary):
        // no cut, so a trim-edge aim is never a blade cut.
        for click in [2.05, 2.1, 5.9, 5.95] {
            assert_eq!(blade_split_time_at(click, &clip), None, "click {click}");
        }
        // Non-finite clicks never cut.
        for click in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(blade_split_time_at(click, &clip), None, "click {click}");
        }
        // A zero-duration clip has no inside.
        let empty = TimelineClip::new(0, 3.0, 0.0, "clip", Color32::from_rgb(80, 140, 220));
        assert_eq!(blade_split_time_at(3.0, &empty), None);
    }

    #[test]
    fn blade_split_time_at_with_epsilon_and_edge_epsilon_sec() {
        let clip = clip(0, 2.0, 4.0);
        // Zero epsilon: strictly-inside only (the split_at_playhead rule).
        assert_eq!(blade_split_time_at_with_epsilon(2.001, &clip, 0.0), Some(2.001));
        assert_eq!(blade_split_time_at_with_epsilon(2.0, &clip, 0.0), None);
        assert_eq!(blade_split_time_at_with_epsilon(6.0, &clip, 0.0), None);
        // A wide epsilon rejects clicks near the edges.
        assert_eq!(blade_split_time_at_with_epsilon(2.5, &clip, 1.0), None);
        assert_eq!(blade_split_time_at_with_epsilon(3.5, &clip, 1.0), Some(3.5));
        assert_eq!(blade_split_time_at_with_epsilon(5.5, &clip, 1.0), None);
        // Non-finite/negative epsilons read as 0.0.
        for epsilon in [f64::NAN, f64::INFINITY, -1.0] {
            assert_eq!(
                blade_split_time_at_with_epsilon(2.001, &clip, epsilon),
                Some(2.001),
                "epsilon {epsilon}"
            );
            assert_eq!(blade_split_time_at_with_epsilon(2.0, &clip, epsilon), None);
        }
        // Per-zoom epsilon: SNAP_THRESHOLD_PX worth of seconds; invalid
        // zooms fall back to the default-zoom epsilon.
        let approx_eps = |actual: f64, expected: f64| {
            assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
        };
        approx_eps(blade_edge_epsilon_sec(80.0), 0.1);
        approx_eps(blade_edge_epsilon_sec(40.0), 0.2);
        approx_eps(blade_edge_epsilon_sec(160.0), 0.05);
        for bad_zoom in [0.0, -80.0, f32::NAN, f32::INFINITY] {
            approx_eps(blade_edge_epsilon_sec(bad_zoom), BLADE_EDGE_EPSILON_SEC);
        }
        approx_eps(BLADE_EDGE_EPSILON_SEC, 0.1);
    }

    #[test]
    fn split_clip_at_time_splits_only_the_target_clip() {
        let color = Color32::from_rgb(10, 20, 30);
        // Clip 0 also contains t=4, but the targeted clip 1 is the one
        // that splits (unlike `split_at_playhead`'s first-containing).
        let mut clips = vec![
            clip(0, 0.0, 10.0),
            TimelineClip::new(1, 2.0, 4.0, "Intro", color).with_keyframes(vec![0.5, 2.5]),
        ];
        assert!(split_clip_at_time(&mut clips, 1, 4.0));
        assert_eq!(clips.len(), 3);
        approx(clips[0].start_sec, 0.0);
        approx(clips[0].duration_sec, 10.0);
        approx(clips[1].start_sec, 2.0);
        approx(clips[1].duration_sec, 2.0);
        assert_eq!(clips[1].label, "Intro");
        assert_eq!(clips[1].track, 1);
        assert_eq!(clips[1].keyframe_secs, vec![0.5]);
        approx(clips[2].start_sec, 4.0);
        approx(clips[2].duration_sec, 2.0);
        assert_eq!(clips[2].label, "Intro (2)");
        assert_eq!(clips[2].keyframe_secs, vec![0.5]);

        // Edges, outside, non-finite and bad index are no-ops.
        let base = vec![clip(0, 2.0, 4.0)];
        for at_sec in [2.0, 6.0, 1.0, 7.0, f32::NAN, f32::INFINITY] {
            let mut clips = base.clone();
            assert!(!split_clip_at_time(&mut clips, 0, at_sec), "at {at_sec}");
            assert_eq!(clips, base, "at {at_sec}");
        }
        let mut clips = base.clone();
        assert!(!split_clip_at_time(&mut clips, 9, 4.0));
        assert_eq!(clips, base);
    }

    // -- editing: freeze-frame (T555) -----------------------------------------

    #[test]
    fn freeze_frame_at_middle_splits_and_inserts_held_copy() {
        let color = Color32::from_rgb(10, 20, 30);
        let peaks = vec![0.2, 0.8];
        let mut clips = vec![
            // Also covers t=4, but is not the targeted clip: untouched.
            clip(0, 0.0, 10.0),
            TimelineClip::new(1, 2.0, 4.0, "Intro", color).with_peaks(peaks.clone()),
        ];
        assert!(freeze_frame_at(&mut clips, 1, 4.0, 1.5));
        assert_eq!(clips.len(), 4);
        // The overlapping non-target clip is unchanged.
        approx(clips[0].start_sec, 0.0);
        approx(clips[0].duration_sec, 10.0);
        // Left piece keeps index/start/track/colour/label/peaks, cut at 4.
        approx(clips[1].start_sec, 2.0);
        approx(clips[1].duration_sec, 2.0);
        assert_eq!(clips[1].track, 1);
        assert_eq!(clips[1].label, "Intro");
        assert_eq!(clips[1].color, color);
        assert_eq!(clips[1].peaks, Some(peaks.clone()));
        // Held copy: starts at the freeze point, lasts the hold, keeps
        // track/colour/peaks, and carries the "(freeze)" label.
        approx(clips[2].start_sec, 4.0);
        approx(clips[2].duration_sec, 1.5);
        assert_eq!(clips[2].track, 1);
        assert_eq!(clips[2].label, "Intro (freeze)");
        assert_eq!(clips[2].color, color);
        assert_eq!(clips[2].peaks, Some(peaks.clone()));
        // Remainder resumes right after the hold, duration preserved,
        // derived split label; the clip's end moved out by the hold.
        approx(clips[3].start_sec, 5.5);
        approx(clips[3].duration_sec, 2.0);
        assert_eq!(clips[3].track, 1);
        assert_eq!(clips[3].label, "Intro (2)");
        assert_eq!(clips[3].color, color);
        assert_eq!(clips[3].peaks, Some(peaks));
        approx(clips[1].end_sec(), clips[2].start_sec);
        approx(clips[2].end_sec(), clips[3].start_sec);
        approx(clips[3].end_sec(), 7.5);
    }

    #[test]
    fn freeze_frame_at_edges_inserts_without_zero_duration_pieces() {
        let color = Color32::from_rgb(10, 20, 30);
        // At the clip start: freeze first, then the intact clip shifted
        // later by the hold.
        let mut at_start = vec![TimelineClip::new(0, 2.0, 4.0, "Intro", color)];
        assert!(freeze_frame_at(&mut at_start, 0, 2.0, 1.0));
        assert_eq!(at_start.len(), 2);
        approx(at_start[0].start_sec, 2.0);
        approx(at_start[0].duration_sec, 1.0);
        assert_eq!(at_start[0].label, "Intro (freeze)");
        approx(at_start[1].start_sec, 3.0);
        approx(at_start[1].duration_sec, 4.0);
        assert_eq!(at_start[1].label, "Intro");
        approx(at_start[1].end_sec(), 7.0);

        // At the clip end: clip intact, freeze extends it by the hold.
        let mut at_end = vec![TimelineClip::new(0, 2.0, 4.0, "Intro", color)];
        assert!(freeze_frame_at(&mut at_end, 0, 6.0, 2.0));
        assert_eq!(at_end.len(), 2);
        approx(at_end[0].start_sec, 2.0);
        approx(at_end[0].duration_sec, 4.0);
        assert_eq!(at_end[0].label, "Intro");
        approx(at_end[1].start_sec, 6.0);
        approx(at_end[1].duration_sec, 2.0);
        assert_eq!(at_end[1].label, "Intro (freeze)");
        approx(at_end[1].end_sec(), 8.0);

        // No zero-duration pieces at either edge.
        assert!(at_start.iter().all(|clip| clip.duration_sec > 0.0));
        assert!(at_end.iter().all(|clip| clip.duration_sec > 0.0));
    }

    #[test]
    fn freeze_frame_at_is_noop_for_invalid_index_time_or_hold() {
        let base = vec![clip(0, 2.0, 4.0), clip(0, 8.0, 2.0)];
        // (clip_idx, at_sec, hold_sec)
        let noop_cases: [(usize, f32, f32); 10] = [
            (99, 4.0, 1.0),
            (0, 1.9, 1.0),
            (0, 6.1, 1.0),
            (0, -1.0, 1.0),
            (0, f32::NAN, 1.0),
            (0, f32::INFINITY, 1.0),
            (0, 4.0, 0.0),
            (0, 4.0, -1.0),
            (0, 4.0, f32::NAN),
            (0, 4.0, f32::INFINITY),
        ];
        for (clip_idx, at_sec, hold_sec) in noop_cases {
            let mut clips = base.clone();
            assert!(
                !freeze_frame_at(&mut clips, clip_idx, at_sec, hold_sec),
                "idx {clip_idx} at {at_sec} hold {hold_sec}"
            );
            assert_eq!(clips, base, "idx {clip_idx} at {at_sec} hold {hold_sec}");
        }

        // Empty list and a zero-duration clip (no frame to hold) no-op.
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!freeze_frame_at(&mut empty, 0, 0.0, 1.0));
        assert!(empty.is_empty());
        let mut zero = vec![clip(0, 2.0, 0.0)];
        let zero_before = zero.clone();
        assert!(!freeze_frame_at(&mut zero, 0, 2.0, 1.0));
        assert_eq!(zero, zero_before);
    }

    #[test]
    fn freeze_frame_at_middle_splits_keyframes_and_held_copy_is_empty() {
        let color = Color32::from_rgb(10, 20, 30);
        // Clip starts at t=1 and lasts 3s; freezing at t=3 is a
        // clip-local cut of 2s, so 2.5 rebases to 0.5 on the remainder.
        let mut clips = vec![
            TimelineClip::new(0, 1.0, 3.0, "KF", color).with_keyframes(vec![0.5, 1.5, 2.5]),
        ];
        assert!(freeze_frame_at(&mut clips, 0, 3.0, 1.0));
        assert_eq!(clips.len(), 3);
        // Left piece is truncated at the freeze point, split-style.
        approx(clips[0].duration_sec, 2.0);
        assert_eq!(clips[0].keyframe_secs, vec![0.5, 1.5]);
        // Held copy: a frozen frame has no keyframed animation.
        approx(clips[1].start_sec, 3.0);
        approx(clips[1].duration_sec, 1.0);
        assert!(clips[1].keyframe_secs.is_empty());
        // Remainder resumes after the hold, keyframes rebased.
        approx(clips[2].start_sec, 4.0);
        approx(clips[2].duration_sec, 1.0);
        assert_eq!(clips[2].keyframe_secs, vec![0.5]);
    }

    #[test]
    fn freeze_frame_at_keyframe_exactly_at_freeze_goes_to_remainder_at_zero() {
        let color = Color32::from_rgb(10, 20, 30);
        let mut clips = vec![
            TimelineClip::new(0, 0.0, 3.0, "KF", color).with_keyframes(vec![0.5, 2.0, 2.5]),
        ];
        assert!(freeze_frame_at(&mut clips, 0, 2.0, 0.5));
        assert_eq!(clips.len(), 3);
        assert_eq!(clips[0].keyframe_secs, vec![0.5]);
        assert!(clips[1].keyframe_secs.is_empty());
        assert_eq!(clips[2].keyframe_secs, vec![0.0, 0.5]);
    }

    #[test]
    fn freeze_frame_at_start_edge_held_empty_and_remainder_keeps_keyframes() {
        let color = Color32::from_rgb(10, 20, 30);
        // Freeze at the clip start (local 0): the remainder is the same
        // clip shifted later by the hold, so its keyframes carry over.
        let mut clips = vec![
            TimelineClip::new(0, 2.0, 4.0, "KF", color).with_keyframes(vec![0.5, 1.5, 2.5]),
        ];
        assert!(freeze_frame_at(&mut clips, 0, 2.0, 1.0));
        assert_eq!(clips.len(), 2);
        approx(clips[0].start_sec, 2.0);
        approx(clips[0].duration_sec, 1.0);
        assert!(clips[0].keyframe_secs.is_empty());
        approx(clips[1].start_sec, 3.0);
        approx(clips[1].duration_sec, 4.0);
        assert_eq!(clips[1].keyframe_secs, vec![0.5, 1.5, 2.5]);
    }

    #[test]
    fn freeze_frame_at_end_edge_held_empty_and_original_keeps_keyframes() {
        let color = Color32::from_rgb(10, 20, 30);
        // Freeze at the clip end: no remainder piece is produced and the
        // intact clip keeps its keyframes; only the held copy is empty.
        let mut clips = vec![
            TimelineClip::new(0, 2.0, 4.0, "KF", color).with_keyframes(vec![0.5, 1.5, 2.5]),
        ];
        assert!(freeze_frame_at(&mut clips, 0, 6.0, 1.0));
        assert_eq!(clips.len(), 2);
        approx(clips[0].duration_sec, 4.0);
        assert_eq!(clips[0].keyframe_secs, vec![0.5, 1.5, 2.5]);
        approx(clips[1].start_sec, 6.0);
        assert!(clips[1].keyframe_secs.is_empty());
    }

    #[test]
    fn freeze_frame_at_without_keyframes_leaves_all_pieces_empty() {
        let mut clips = vec![clip(0, 0.0, 3.0)];
        assert!(freeze_frame_at(&mut clips, 0, 1.0, 1.0));
        assert_eq!(clips.len(), 3);
        assert!(clips.iter().all(|clip| clip.keyframe_secs.is_empty()));
    }

    // -- editing: freeze-frame on the project model (T605) --------------------

    fn approx64(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    fn model_clip(
        id: &str,
        start_time: f64,
        duration: f64,
        in_point: f64,
        out_point: f64,
    ) -> crate::model::Clip {
        use std::collections::BTreeMap;
        crate::model::Clip {
            id: id.to_owned(),
            media_id: "media-1".to_owned(),
            track_id: "track-1".to_owned(),
            start_time,
            duration,
            in_point,
            out_point,
            effects: Vec::new(),
            audio_effects: Vec::new(),
            transform: crate::model::Transform {
                position: crate::model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                scale: crate::model::Point { extra: std::collections::BTreeMap::new(), x: 1.0, y: 1.0 },
                rotation: 0.0,
                anchor: crate::model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                opacity: 1.0,
                border_radius: None,
                fit_mode: None,
                rotate_3d: None,
                perspective: None,
                transform_style: None,
                crop: None,
                extra: BTreeMap::new(),
            },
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
            label: Some("red".to_owned()),
            markers: None,
            metadata: None,
            group_id: None,
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn freeze_frame_at_model_middle_splits_and_inserts_held_clip() {
        use std::collections::BTreeMap;
        // A pre-existing freeze entry is retained verbatim on both
        // playing pieces, and replaced on the held copy.
        let existing = crate::model::FreezeFrame {
            id: "ff-existing".to_owned(),
            clip_id: "clip-a".to_owned(),
            source_time: 0.5,
            start_time: 0.5,
            duration: 1.0,
            extra: BTreeMap::new(),
        };
        let mut target = model_clip("clip-a", 2.0, 4.0, 10.0, 14.0);
        target.freeze_frames = Some(vec![existing.clone()]);
        let mut clips = vec![model_clip("clip-other", 0.0, 10.0, 0.0, 10.0), target];
        assert!(freeze_frame_at_model(
            &mut clips, 1, 4.0, 1.5, "clip-freeze", "clip-right", "ff-new"
        ));
        assert_eq!(clips.len(), 4);
        // Non-target clip untouched.
        assert_eq!(clips[0], model_clip("clip-other", 0.0, 10.0, 0.0, 10.0));
        // Left piece keeps id/start/label, cut at t=4 (source 10..12).
        assert_eq!(clips[1].id, "clip-a");
        approx64(clips[1].start_time, 2.0);
        approx64(clips[1].duration, 2.0);
        approx64(clips[1].in_point, 10.0);
        approx64(clips[1].out_point, 12.0);
        assert_eq!(clips[1].label.as_deref(), Some("red"));
        assert_eq!(clips[1].freeze_frames, Some(vec![existing.clone()]));
        // Held copy: zero source span at the frozen frame (source 12),
        // single clip-local freeze entry per TS semantics.
        assert_eq!(clips[2].id, "clip-freeze");
        assert_eq!(clips[2].media_id, "media-1");
        assert_eq!(clips[2].track_id, "track-1");
        approx64(clips[2].start_time, 4.0);
        approx64(clips[2].duration, 1.5);
        approx64(clips[2].in_point, 12.0);
        approx64(clips[2].out_point, 12.0);
        assert_eq!(clips[2].speed_keyframes, None);
        let held = clips[2].freeze_frames.as_ref().expect("freeze entry");
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].id, "ff-new");
        assert_eq!(held[0].clip_id, "clip-freeze");
        approx64(held[0].source_time, 0.0);
        approx64(held[0].start_time, 0.0);
        approx64(held[0].duration, 1.5);
        // Remainder resumes after the hold, source 12..14 preserved.
        assert_eq!(clips[3].id, "clip-right");
        approx64(clips[3].start_time, 5.5);
        approx64(clips[3].duration, 2.0);
        approx64(clips[3].in_point, 12.0);
        approx64(clips[3].out_point, 14.0);
        assert_eq!(clips[3].freeze_frames, Some(vec![existing]));
        approx64(clips[1].start_time + clips[1].duration, clips[2].start_time);
        approx64(clips[2].start_time + clips[2].duration, clips[3].start_time);
        approx64(clips[3].start_time + clips[3].duration, 7.5);
    }

    #[test]
    fn freeze_frame_at_model_reversed_maps_source_backwards() {
        let mut target = model_clip("clip-a", 0.0, 4.0, 10.0, 18.0);
        target.reversed = Some(true);
        target.speed = Some(-2.0);
        let mut clips = vec![target];
        assert!(freeze_frame_at_model(
            &mut clips, 0, 2.0, 1.0, "clip-freeze", "clip-right", "ff-1"
        ));
        assert_eq!(clips.len(), 3);
        // Halfway through a reversed clip the source frame is the
        // midpoint (18 - 8 * 0.5 = 14); pieces are min/max bounds.
        approx64(clips[0].in_point, 14.0);
        approx64(clips[0].out_point, 18.0);
        approx64(clips[1].in_point, 14.0);
        approx64(clips[1].out_point, 14.0);
        approx64(clips[2].in_point, 10.0);
        approx64(clips[2].out_point, 14.0);
        approx64(clips[2].start_time, 3.0);
        approx64(clips[2].duration, 2.0);
    }

    #[test]
    fn freeze_frame_at_model_edges_inserts_without_zero_duration_pieces() {
        // At the clip start: freeze first (holding the in frame), then
        // the intact clip shifted later by the hold.
        let mut at_start = vec![model_clip("clip-a", 2.0, 4.0, 10.0, 14.0)];
        assert!(freeze_frame_at_model(
            &mut at_start, 0, 2.0, 1.0, "clip-freeze", "clip-right", "ff-1"
        ));
        assert_eq!(at_start.len(), 2);
        assert_eq!(at_start[0].id, "clip-freeze");
        approx64(at_start[0].start_time, 2.0);
        approx64(at_start[0].duration, 1.0);
        approx64(at_start[0].in_point, 10.0);
        approx64(at_start[0].out_point, 10.0);
        assert_eq!(at_start[1].id, "clip-a");
        approx64(at_start[1].start_time, 3.0);
        approx64(at_start[1].duration, 4.0);
        approx64(at_start[1].in_point, 10.0);
        approx64(at_start[1].out_point, 14.0);
        assert_eq!(at_start[1].freeze_frames, None);

        // At the clip end: clip intact, freeze extends it by the hold
        // (holding the out frame).
        let mut at_end = vec![model_clip("clip-a", 2.0, 4.0, 10.0, 14.0)];
        assert!(freeze_frame_at_model(
            &mut at_end, 0, 6.0, 2.0, "clip-freeze", "clip-right", "ff-1"
        ));
        assert_eq!(at_end.len(), 2);
        assert_eq!(at_end[0].id, "clip-a");
        approx64(at_end[0].duration, 4.0);
        assert_eq!(at_end[1].id, "clip-freeze");
        approx64(at_end[1].start_time, 6.0);
        approx64(at_end[1].duration, 2.0);
        approx64(at_end[1].in_point, 14.0);
        approx64(at_end[1].out_point, 14.0);

        assert!(at_start.iter().all(|clip| clip.duration > 0.0));
        assert!(at_end.iter().all(|clip| clip.duration > 0.0));
    }

    #[test]
    fn freeze_frame_at_model_is_noop_for_invalid_inputs() {
        use std::collections::BTreeMap;
        let mut target = model_clip("clip-a", 2.0, 4.0, 10.0, 14.0);
        target.freeze_frames = Some(vec![crate::model::FreezeFrame {
            id: "ff-existing".to_owned(),
            clip_id: "clip-a".to_owned(),
            source_time: 0.5,
            start_time: 0.5,
            duration: 1.0,
            extra: BTreeMap::new(),
        }]);
        let base = vec![target, model_clip("clip-b", 8.0, 2.0, 0.0, 2.0)];
        // (clip_idx, at_sec, hold_sec, freeze_clip_id, remainder_clip_id, freeze_frame_id)
        let noop_cases: [(usize, f64, f64, &str, &str, &str); 13] = [
            (99, 4.0, 1.0, "clip-freeze", "clip-right", "ff-new"),
            (0, 1.9, 1.0, "clip-freeze", "clip-right", "ff-new"),
            (0, 6.1, 1.0, "clip-freeze", "clip-right", "ff-new"),
            (0, f64::NAN, 1.0, "clip-freeze", "clip-right", "ff-new"),
            (0, 4.0, 0.0, "clip-freeze", "clip-right", "ff-new"),
            (0, 4.0, -1.0, "clip-freeze", "clip-right", "ff-new"),
            (0, 4.0, f64::NAN, "clip-freeze", "clip-right", "ff-new"),
            (0, 4.0, f64::INFINITY, "clip-freeze", "clip-right", "ff-new"),
            (0, 4.0, 1.0, "", "clip-right", "ff-new"),
            (0, 4.0, 1.0, "clip-freeze", "", "ff-new"),
            (0, 4.0, 1.0, "clip-freeze", "clip-right", ""),
            (0, 4.0, 1.0, "clip-b", "clip-right", "ff-new"),
            (0, 4.0, 1.0, "clip-freeze", "clip-freeze", "ff-new"),
        ];
        for (idx, at, hold, freeze_id, remainder_id, frame_id) in noop_cases {
            let mut clips = base.clone();
            assert!(
                !freeze_frame_at_model(
                    &mut clips, idx, at, hold, freeze_id, remainder_id, frame_id
                ),
                "idx {idx} at {at} hold {hold} ids {freeze_id}/{remainder_id}/{frame_id}"
            );
            assert_eq!(clips, base, "idx {idx} at {at} hold {hold}");
        }
        // Duplicate freeze-frame id already on the slice.
        let mut clips = base.clone();
        assert!(!freeze_frame_at_model(
            &mut clips, 0, 4.0, 1.0, "clip-freeze", "clip-right", "ff-existing"
        ));
        assert_eq!(clips, base);

        // Empty list, zero-duration clip, and negative start no-op.
        let mut empty: Vec<crate::model::Clip> = Vec::new();
        assert!(!freeze_frame_at_model(
            &mut empty, 0, 0.0, 1.0, "clip-freeze", "clip-right", "ff-new"
        ));
        assert!(empty.is_empty());
        let mut zero = vec![model_clip("clip-z", 2.0, 0.0, 10.0, 10.0)];
        let zero_before = zero.clone();
        assert!(!freeze_frame_at_model(
            &mut zero, 0, 2.0, 1.0, "clip-freeze", "clip-right", "ff-new"
        ));
        assert_eq!(zero, zero_before);
        let mut negative = vec![model_clip("clip-n", -1.0, 4.0, 0.0, 4.0)];
        let negative_before = negative.clone();
        assert!(!freeze_frame_at_model(
            &mut negative, 0, 0.0, 1.0, "clip-freeze", "clip-right", "ff-new"
        ));
        assert_eq!(negative, negative_before);
    }

    // -- editing: delete ------------------------------------------------------

    #[test]
    fn delete_selected_removes_clip_and_clears_selection() {
        let mut clips = vec![clip(0, 0.0, 2.0), clip(0, 4.0, 2.0), clip(1, 9.0, 2.0)];
        let mut state = TimelineState {
            selected: Some(1),
            ..Default::default()
        };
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
        let mut state = TimelineState {
            selected: Some(0),
            drag: Some(ClipDrag {
                clip_index: 2,
                grab_pointer_sec: 10.0,
                original_start_sec: 9.0,
                original_duration_sec: 2.0,
                preview_start_sec: 9.0,
                preview_duration_sec: 2.0,
                preview_track: 0,
                mode: DragMode::Move,
            }),
            ..Default::default()
        };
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
        let mut state = TimelineState {
            selected: Some(1),
            ..Default::default()
        };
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
        let mut state = TimelineState {
            selected: Some(2),
            ..Default::default()
        };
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
        let mut state = TimelineState {
            selected: Some(1),
            drag: Some(ClipDrag {
                clip_index: 2,
                grab_pointer_sec: 5.0,
                original_start_sec: 4.0,
                original_duration_sec: 2.0,
                preview_start_sec: 4.0,
                preview_duration_sec: 2.0,
                preview_track: 0,
                mode: DragMode::Move,
            }),
            ..Default::default()
        };
        assert!(ripple_delete_selected(&mut state, &mut clips));
        approx(clips[1].start_sec, 2.0);
        assert_eq!(state.dragging_clip(), Some(1));
        let drag = state.drag.expect("drag on the follower survives");
        approx(drag.original_start_sec, 2.0);
        approx(drag.preview_start_sec, 2.0);
    }

    // -- track lock gating (T1767, AUDIT-TIMELINE-34 G2) ----------------------
    // No egui harness exists for `timeline_ui_readonly` in this module
    // (T749/T900 precedent), so the widget drag/trim/blade/keyboard
    // emission gates — which all read `can_edit_track` at their sites —
    // are covered by driving that predicate on the exact clip tracks,
    // plus the stateful ops the vec variant applies through.

    #[test]
    fn track_locked_and_can_edit_track_table_including_oob() {
        let mut state = TimelineState::default();
        // Default/unlocked table: missing entries (incl. OOB tracks
        // beyond the empty mixer vec) read unlocked/editable — see
        // the documented out-of-range choice on `track_locked`.
        for track in [0, 1, 2, 999] {
            assert!(!track_locked(&state, track), "track {track}");
            assert!(!state.track_locked(track), "track {track}");
            assert!(can_edit_track(&state, track), "track {track}");
            assert!(state.can_edit_track(track), "track {track}");
        }
        // An explicit `false` entry is unlocked.
        state.track_locked.insert(2, false);
        assert!(can_edit_track(&state, 2));

        // Locking one track blocks only it; the free helper, the
        // method and `can_edit_track` all agree.
        assert!(state.toggle_track_locked(1));
        assert!(track_locked(&state, 1));
        assert!(state.track_locked(1));
        assert!(!can_edit_track(&state, 1));
        assert!(!state.can_edit_track(1));
        assert!(can_edit_track(&state, 0));
        assert!(can_edit_track(&state, 2));

        // An explicit locked entry blocks even beyond the (still
        // empty) mixer vec.
        assert!(state.toggle_track_locked(999));
        assert!(!can_edit_track(&state, 999));

        // Unlocking restores editability; other tracks untouched.
        assert!(!state.toggle_track_locked(1));
        assert!(can_edit_track(&state, 1));
        assert!(!can_edit_track(&state, 999));

        // The exact predicate the widget's drag-start, trim-edge and
        // blade sites read for a clip: locked clip -> no drag/split.
        let locked_clip = clip(999, 0.0, 2.0);
        assert!(!can_edit_track(&state, locked_clip.track));
        let free_clip = clip(1, 0.0, 2.0);
        assert!(can_edit_track(&state, free_clip.track));
    }

    #[test]
    fn delete_selected_on_locked_track_is_noop() {
        let mut clips = vec![clip(0, 0.0, 2.0), clip(1, 4.0, 2.0), clip(0, 9.0, 2.0)];
        let mut state = TimelineState {
            selected: Some(0),
            ..Default::default()
        };
        assert!(state.toggle_track_locked(0));
        let before = clips.clone();
        assert!(!delete_selected(&mut state, &mut clips));
        assert_eq!(clips, before);
        // Selection preserved (unlock + delete again works below).
        assert_eq!(state.selected, Some(0));

        // A lock on another track does not block this delete.
        state.selected = Some(1);
        assert!(delete_selected(&mut state, &mut clips));
        assert_eq!(clips.len(), 2);

        // After unlocking, the previously locked clip deletes.
        state.selected = Some(0);
        assert!(!state.toggle_track_locked(0));
        assert!(delete_selected(&mut state, &mut clips));
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].track, 0);
        approx(clips[0].start_sec, 9.0);
    }

    #[test]
    fn ripple_delete_selected_on_locked_track_is_noop() {
        let mut clips = vec![
            clip(0, 0.0, 2.0),
            clip(0, 2.0, 2.0),
            clip(0, 10.0, 2.0),
            clip(1, 10.0, 2.0),
        ];
        let mut state = TimelineState {
            selected: Some(1),
            ..Default::default()
        };
        assert!(state.toggle_track_locked(0));
        let before = clips.clone();
        assert!(!ripple_delete_selected(&mut state, &mut clips));
        // Nothing removed and no follower shifted.
        assert_eq!(clips, before);
        assert_eq!(state.selected, Some(1));

        // Unlock: the ripple applies exactly as before.
        assert!(!state.toggle_track_locked(0));
        assert!(ripple_delete_selected(&mut state, &mut clips));
        assert_eq!(clips.len(), 3);
        approx(clips[1].start_sec, 8.0);
        assert_eq!(state.selected, None);
    }

    #[test]
    fn shift_delete_dispatch_on_locked_track_applied_like_timeline_ui_vec_is_noop() {
        // Same no-harness composition as
        // `shift_delete_dispatch_applied_like_timeline_ui_vec_ripples_followers`:
        // dispatch sets the flag, the vec variant applies via
        // `ripple_delete_selected`, whose lock gate makes it a no-op
        // (the widget additionally clears the flag at emission).
        let mut clips = vec![clip(0, 0.0, 2.0), clip(0, 2.0, 2.0), clip(0, 4.0, 2.0)];
        let mut state = TimelineState {
            selected: Some(1),
            ..Default::default()
        };
        assert!(state.toggle_track_locked(0));
        let mut outcome = TimelineOutcome::default();
        apply_timeline_editing_key_presses(
            true,
            false,
            false,
            false,
            false,
            true,
            state.selected.is_some(),
            &mut outcome,
        );
        assert!(outcome.ripple_delete_requested);
        let before = clips.clone();
        let removed_index = state.selected;
        if outcome.ripple_delete_requested && ripple_delete_selected(&mut state, &mut clips) {
            outcome.deleted_clip = removed_index;
        }
        assert_eq!(outcome.deleted_clip, None);
        assert_eq!(clips, before);
        assert_eq!(state.selected, Some(1));
    }

    // -- editing: duplicate ---------------------------------------------------

    #[test]
    fn duplicate_selected_copies_offset_by_duration_and_selects_copy() {
        let color = Color32::from_rgb(200, 40, 40);
        let mut clips = vec![
            TimelineClip::new(1, 2.0, 3.0, "Intro", color),
            clip(0, 0.0, 10.0),
        ];
        let mut state = TimelineState {
            selected: Some(0),
            ..Default::default()
        };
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
    fn duplicate_selected_preserves_keyframes_exactly() {
        let color = Color32::from_rgb(200, 40, 40);
        // Unsorted with a duplicate on purpose: the copy is a verbatim
        // clone (same duration/timing, no rebasing or filtering).
        let keyframes = vec![2.5, 0.5, 0.5, 1.5];
        let mut clips = vec![
            TimelineClip::new(1, 2.0, 3.0, "Intro", color).with_keyframes(keyframes.clone()),
        ];
        let mut state = TimelineState {
            selected: Some(0),
            ..Default::default()
        };
        assert_eq!(duplicate_selected(&mut state, &mut clips), Some(1));
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0].keyframe_secs, keyframes);
        assert_eq!(clips[1].keyframe_secs, keyframes);
    }

    #[test]
    fn duplicate_selected_without_keyframes_leaves_copy_empty() {
        let mut clips = vec![clip(0, 0.0, 3.0)];
        let mut state = TimelineState {
            selected: Some(0),
            ..Default::default()
        };
        assert_eq!(duplicate_selected(&mut state, &mut clips), Some(1));
        assert!(clips[0].keyframe_secs.is_empty());
        assert!(clips[1].keyframe_secs.is_empty());
    }

    // -- editing: clip clipboard (T2195) ------------------------------------

    #[test]
    fn copy_clips_to_clipboard_stores_valid_indices_ascending_deduped_and_verbatim() {
        let color = Color32::from_rgb(200, 40, 40);
        let clips = vec![
            TimelineClip::new(0, 2.0, 3.0, "a", color)
                .with_peaks(vec![0.1, 0.2])
                .with_thumb(TextureId::User(7))
                .with_keyframes(vec![0.0, 1.5])
                .with_group_id("av-1")
                .with_speed_rate(2.0),
            TimelineClip::new(1, 5.0, 2.0, "b", color),
            TimelineClip::new(2, 9.0, 1.0, "c", color),
        ];
        let before = clips.clone();
        // Input order is deliberately descending, with repeats and
        // out-of-range entries interleaved: the snapshot is stored
        // in ascending slice-index order, each valid clip once.
        let clipboard = copy_clips_to_clipboard(&clips, &[2, 0, 99, 2, usize::MAX, 0]);
        assert_eq!(
            clipboard.clips,
            vec![clips[0].clone(), clips[2].clone()],
            "ascending, deduped, verbatim (peaks/thumb/keyframes/group/speed included)"
        );
        let labels: Vec<&str> = clipboard
            .clips
            .iter()
            .map(|clip| clip.label.as_str())
            .collect();
        assert_eq!(labels, vec!["a", "c"]);
        assert_eq!(clips, before, "source slice untouched");
    }

    #[test]
    fn copy_clips_to_clipboard_empty_inputs_yield_empty_clipboard() {
        let clips = vec![clip(0, 0.0, 2.0)];
        let empty_indices: &[usize] = &[];
        let all_oob: &[usize] = &[1, 99, usize::MAX];
        for indices in [empty_indices, all_oob] {
            assert_eq!(
                copy_clips_to_clipboard(&clips, indices),
                ClipClipboard { clips: Vec::new() },
                "indices {indices:?}"
            );
        }
        // An empty source slice has no valid indices either way.
        assert!(copy_clips_to_clipboard(&[], &[0]).clips.is_empty());
        assert!(copy_clips_to_clipboard(&[], &[]).clips.is_empty());
    }

    #[test]
    fn paste_clips_from_clipboard_rebases_on_earliest_copied_clip_and_appends() {
        let color = Color32::from_rgb(80, 140, 220);
        let source = vec![
            TimelineClip::new(0, 2.0, 2.0, "a", color).with_group_id("av-1"),
            TimelineClip::new(1, 5.0, 3.0, "b", color).with_group_id("av-1"),
            TimelineClip::new(0, 9.0, 1.0, "c", color),
        ];
        // Given in descending order; stored ascending (a, then b),
        // which is the order paste appends and returns.
        let clipboard = copy_clips_to_clipboard(&source, &[1, 0]);
        let clipboard_before = clipboard.clone();

        let mut target = vec![clip(0, 0.0, 1.0)];
        let before = target.clone();
        let new_indices = paste_clips_from_clipboard(&clipboard, &mut target, 10.0, None);
        assert_eq!(new_indices, vec![1, 2]);
        assert_eq!(target.len(), 3);
        assert_eq!(&target[..1], &before[..], "pre-existing clips untouched");
        // a: 2 - 2 + 10 = 10; b: 5 - 2 + 10 = 13 (the 3s gap between
        // the copied clips is preserved), tracks/durations kept,
        // and the verbatim group id keeps the pasted pair linked.
        let mut expected_a = source[0].clone();
        expected_a.start_sec = 10.0;
        assert_eq!(target[1], expected_a);
        let mut expected_b = source[1].clone();
        expected_b.start_sec = 13.0;
        assert_eq!(target[2], expected_b);
        assert_eq!(clipboard, clipboard_before, "clipboard only borrowed");
    }

    #[test]
    fn paste_clips_from_clipboard_track_override_puts_every_paste_on_one_track() {
        let clips = vec![
            TimelineClip::new(0, 2.0, 2.0, "a", Color32::WHITE),
            TimelineClip::new(1, 5.0, 2.0, "b", Color32::WHITE),
        ];
        let clipboard = copy_clips_to_clipboard(&clips, &[0, 1]);
        let mut target: Vec<TimelineClip> = Vec::new();

        let new_indices =
            paste_clips_from_clipboard(&clipboard, &mut target, 0.0, Some(3));
        assert_eq!(new_indices, vec![0, 1]);
        // Re-based at 0 with relative offsets kept (0 and 3), but
        // both clips collapsed onto the override track.
        approx(target[0].start_sec, 0.0);
        approx(target[1].start_sec, 3.0);
        assert_eq!(target[0].track, 3);
        assert_eq!(target[1].track, 3);

        // The same clipboard pasted again with no override keeps
        // each copied clip's own track (and is not consumed).
        let new_indices = paste_clips_from_clipboard(&clipboard, &mut target, 10.0, None);
        assert_eq!(new_indices, vec![2, 3]);
        assert_eq!(target[2].track, 0);
        assert_eq!(target[3].track, 1);
        approx(target[2].start_sec, 10.0);
        approx(target[3].start_sec, 13.0);
    }

    #[test]
    fn paste_clips_from_clipboard_empty_clipboard_and_non_finite_at_are_noops() {
        let mut target = vec![clip(0, 0.0, 1.0)];
        let before = target.clone();

        // Empty clipboard: nothing pasted, target untouched.
        let empty = ClipClipboard { clips: Vec::new() };
        assert_eq!(
            paste_clips_from_clipboard(&empty, &mut target, 5.0, None),
            Vec::<usize>::new()
        );
        assert_eq!(target, before);

        // Non-finite paste times reject like T2071's non-finite
        // offset: empty result, target untouched (never coerced to
        // 0), whatever the track override.
        let clipboard = copy_clips_to_clipboard(&target, &[0]);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                paste_clips_from_clipboard(&clipboard, &mut target, bad, Some(2)),
                Vec::<usize>::new(),
                "at_sec {bad}"
            );
            assert_eq!(target, before, "at_sec {bad}");
        }
    }

    #[test]
    fn paste_clips_from_clipboard_clamps_negative_at_and_sanitizes_stored_starts() {
        // A NaN stored start counts as 0.0 for the min-start and
        // start computations (sanitize_non_negative), without the
        // clipboard's stored values being rewritten.
        let mut unsanitised = clip(0, 0.0, 2.0);
        unsanitised.label = "x".to_owned();
        unsanitised.start_sec = f32::NAN;
        let mut later = clip(1, 4.0, 2.0);
        later.label = "y".to_owned();
        let clipboard = ClipClipboard {
            clips: vec![unsanitised, later],
        };
        let mut target: Vec<TimelineClip> = Vec::new();

        // A finite negative `at_sec` clamps to 0.0 as a whole, so
        // the sanitized relative offset (4s from the NaN clip) is
        // preserved rather than clamped per clip.
        let new_indices =
            paste_clips_from_clipboard(&clipboard, &mut target, -5.0, None);
        assert_eq!(new_indices, vec![0, 1]);
        approx(target[0].start_sec, 0.0);
        approx(target[1].start_sec, 4.0);
        assert!(
            clipboard.clips[0].start_sec.is_nan(),
            "clipboard stored start untouched"
        );

        // A pasted sum past f32::MAX caps there (via
        // nudged_start_sec) instead of overflowing to infinity.
        let mut first = clip(0, 0.0, 1.0);
        first.label = "first".to_owned();
        let mut at_max = clip(0, f32::MAX, 1.0);
        at_max.label = "at-max".to_owned();
        let clipboard = ClipClipboard {
            clips: vec![first, at_max],
        };
        let mut target: Vec<TimelineClip> = Vec::new();
        assert_eq!(
            paste_clips_from_clipboard(&clipboard, &mut target, f32::MAX, None),
            vec![0, 1]
        );
        assert_eq!(target[1].start_sec, f32::MAX);
        assert!(target[1].start_sec.is_finite());
    }

    #[test]
    fn clipboard_snapshot_is_detached_from_source_edits_and_paste_is_repeatable() {
        let mut source = vec![TimelineClip::new(
            0,
            2.0,
            2.0,
            "a",
            Color32::WHITE,
        )];
        let clipboard = copy_clips_to_clipboard(&source, &[0]);
        // Editing the source after the copy must not leak into the
        // snapshot: the clipboard holds its own clones.
        source[0].label = "mutated".to_owned();
        source[0].start_sec = 99.0;

        let mut target: Vec<TimelineClip> = Vec::new();
        assert_eq!(
            paste_clips_from_clipboard(&clipboard, &mut target, 10.0, None),
            vec![0]
        );
        assert_eq!(target[0].label, "a");
        approx(target[0].start_sec, 10.0);

        // The clipboard is borrowed, so a second paste (before or
        // after) replays the same relaid-out clips.
        assert_eq!(
            paste_clips_from_clipboard(&clipboard, &mut target, 20.0, None),
            vec![1]
        );
        assert_eq!(target[1].label, "a");
        approx(target[1].start_sec, 20.0);
        assert_eq!(clipboard.clips.len(), 1);
        assert_eq!(clipboard.clips[0].label, "a");
        approx(clipboard.clips[0].start_sec, 2.0);
    }

    // -- editing: roll / slide / slip (T557) ------------------------------

    #[test]
    fn roll_edit_moves_the_shared_edge_both_ways() {
        // Left clip 0..4, right clip 4..7 on track 0.
        let mut clips = vec![clip(0, 0.0, 4.0), clip(0, 4.0, 3.0)];
        let applied = roll_edit(&mut clips, 0, 1.5).unwrap();
        approx(applied, 1.5);
        // Left grows by the delta; right starts later and shrinks, its
        // end (7) and the left start (0) stay put.
        approx(clips[0].start_sec, 0.0);
        approx(clips[0].duration_sec, 5.5);
        approx(clips[1].start_sec, 5.5);
        approx(clips[1].duration_sec, 1.5);
        approx(clips[1].end_sec(), 7.0);

        let mut clips = vec![clip(0, 0.0, 4.0), clip(0, 4.0, 3.0)];
        let applied = roll_edit(&mut clips, 0, -1.0).unwrap();
        approx(applied, -1.0);
        approx(clips[0].duration_sec, 3.0);
        approx(clips[1].start_sec, 3.0);
        approx(clips[1].duration_sec, 4.0);
        approx(clips[1].end_sec(), 7.0);
    }

    #[test]
    fn roll_edit_clamps_to_minimum_durations() {
        // Rolling right is bounded by the right clip's floor:
        // applied = 3 - 0.1 = 2.9.
        let mut clips = vec![clip(0, 0.0, 4.0), clip(0, 4.0, 3.0)];
        let applied = roll_edit(&mut clips, 0, 100.0).unwrap();
        approx(applied, 2.9);
        approx(clips[0].duration_sec, 6.9);
        approx(clips[1].start_sec, 6.9);
        approx(clips[1].duration_sec, MIN_CLIP_DURATION_SEC);

        // Rolling left is bounded by the left clip's floor:
        // applied = -(4 - 0.1) = -3.9.
        let mut clips = vec![clip(0, 0.0, 4.0), clip(0, 4.0, 3.0)];
        let applied = roll_edit(&mut clips, 0, -100.0).unwrap();
        approx(applied, -3.9);
        approx(clips[0].duration_sec, MIN_CLIP_DURATION_SEC);
        approx(clips[1].start_sec, 0.1);
        approx(clips[1].duration_sec, 6.9);

        // A clip already shorter than the minimum keeps its duration as
        // the floor (trim_min_duration_sec), so it cannot shrink at all.
        let mut clips = vec![clip(0, 0.0, 0.05), clip(0, 0.05, 2.0)];
        let applied = roll_edit(&mut clips, 0, -1.0).unwrap();
        approx(applied, 0.0);
        approx(clips[0].duration_sec, 0.05);
        approx(clips[1].start_sec, 0.05);
        approx(clips[1].duration_sec, 2.0);
    }

    #[test]
    fn roll_edit_requires_an_adjacent_same_track_neighbour() {
        // A gap at the cut is not a shared edge.
        let mut gapped = vec![clip(0, 0.0, 2.0), clip(0, 3.0, 2.0)];
        let before = gapped.clone();
        assert_eq!(roll_edit(&mut gapped, 0, 1.0), None);
        assert_eq!(gapped, before);

        // A touching clip on another track does not count.
        let mut cross_track = vec![clip(0, 0.0, 2.0), clip(1, 2.0, 2.0)];
        assert_eq!(roll_edit(&mut cross_track, 0, 1.0), None);

        // No following clip, bad index and empty slice.
        let mut lone = vec![clip(0, 0.0, 2.0)];
        assert_eq!(roll_edit(&mut lone, 0, 1.0), None);
        assert_eq!(roll_edit(&mut lone, 9, 1.0), None);
        assert_eq!(roll_edit(&mut [], 0, 1.0), None);

        // Non-finite delta on a valid pair applies nothing.
        let mut clips = vec![clip(0, 0.0, 4.0), clip(0, 4.0, 3.0)];
        let before = clips.clone();
        approx(roll_edit(&mut clips, 0, f32::NAN).unwrap(), 0.0);
        approx(roll_edit(&mut clips, 0, f32::INFINITY).unwrap(), 0.0);
        assert_eq!(clips, before);
    }

    #[test]
    fn roll_edit_finds_the_right_clip_temporally_not_by_index() {
        // Right clip first in the slice: left_index still addresses the
        // temporal left clip, and the temporal right one moves.
        let mut clips = vec![clip(0, 4.0, 3.0), clip(0, 0.0, 4.0)];
        let applied = roll_edit(&mut clips, 1, 1.0).unwrap();
        approx(applied, 1.0);
        approx(clips[1].duration_sec, 5.0);
        approx(clips[0].start_sec, 5.0);
        approx(clips[0].duration_sec, 2.0);

        // Within the 1e-4 adjacency tolerance counts as touching; a
        // wider gap does not.
        let mut near = vec![clip(0, 0.0, 2.0), clip(0, 2.000_05, 2.0)];
        approx(roll_edit(&mut near, 0, 0.5).unwrap(), 0.5);
        approx(near[0].duration_sec, 2.5);
        approx(near[1].start_sec, 2.500_05);
        let mut far = vec![clip(0, 0.0, 2.0), clip(0, 2.001, 2.0)];
        assert_eq!(roll_edit(&mut far, 0, 0.5), None);
    }

    #[test]
    fn slide_clip_moves_the_clip_and_resizes_both_neighbours() {
        // Previous 0..2, subject 2..5, next 5..9 on track 0.
        let mut clips = vec![clip(0, 0.0, 2.0), clip(0, 2.0, 3.0), clip(0, 5.0, 4.0)];
        let applied = slide_clip(&mut clips, 1, 1.0).unwrap();
        approx(applied, 1.0);
        // Previous grows to fill, subject moves (duration unchanged),
        // next starts later and shrinks; outer ends (0 and 9) stay put.
        approx(clips[0].start_sec, 0.0);
        approx(clips[0].duration_sec, 3.0);
        approx(clips[1].start_sec, 3.0);
        approx(clips[1].duration_sec, 3.0);
        approx(clips[2].start_sec, 6.0);
        approx(clips[2].duration_sec, 3.0);
        approx(clips[2].end_sec(), 9.0);

        let mut clips = vec![clip(0, 0.0, 2.0), clip(0, 2.0, 3.0), clip(0, 5.0, 4.0)];
        let applied = slide_clip(&mut clips, 1, -0.5).unwrap();
        approx(applied, -0.5);
        approx(clips[0].duration_sec, 1.5);
        approx(clips[1].start_sec, 1.5);
        approx(clips[1].duration_sec, 3.0);
        approx(clips[2].start_sec, 4.5);
        approx(clips[2].duration_sec, 4.5);
        approx(clips[2].end_sec(), 9.0);
    }

    #[test]
    fn slide_clip_clamps_to_neighbour_minimum_durations() {
        // Sliding right is bounded by the following clip's floor:
        // applied = 4 - 0.1 = 3.9.
        let mut clips = vec![clip(0, 0.0, 2.0), clip(0, 2.0, 3.0), clip(0, 5.0, 4.0)];
        let applied = slide_clip(&mut clips, 1, 100.0).unwrap();
        approx(applied, 3.9);
        approx(clips[0].duration_sec, 5.9);
        approx(clips[1].start_sec, 5.9);
        approx(clips[1].duration_sec, 3.0);
        approx(clips[2].start_sec, 8.9);
        approx(clips[2].duration_sec, MIN_CLIP_DURATION_SEC);

        // Sliding left is bounded by the previous clip's floor:
        // applied = -(2 - 0.1) = -1.9.
        let mut clips = vec![clip(0, 0.0, 2.0), clip(0, 2.0, 3.0), clip(0, 5.0, 4.0)];
        let applied = slide_clip(&mut clips, 1, -100.0).unwrap();
        approx(applied, -1.9);
        approx(clips[0].duration_sec, MIN_CLIP_DURATION_SEC);
        approx(clips[1].start_sec, 0.1);
        approx(clips[1].duration_sec, 3.0);
        approx(clips[2].start_sec, 3.1);
        approx(clips[2].duration_sec, 5.9);
    }

    #[test]
    fn slide_clip_requires_adjacent_neighbours_on_both_sides() {
        let base = vec![clip(0, 0.0, 2.0), clip(0, 2.0, 3.0), clip(0, 5.0, 4.0)];
        // First clip has no previous neighbour, last has no next one.
        let mut clips = base.clone();
        assert_eq!(slide_clip(&mut clips, 0, 1.0), None);
        assert_eq!(slide_clip(&mut clips, 2, 1.0), None);
        assert_eq!(slide_clip(&mut clips, 9, 1.0), None);
        assert_eq!(clips, base);

        // A gap on either side breaks the slide.
        let mut gap_after = vec![clip(0, 0.0, 2.0), clip(0, 2.0, 3.0), clip(0, 6.0, 4.0)];
        let before = gap_after.clone();
        assert_eq!(slide_clip(&mut gap_after, 1, 1.0), None);
        assert_eq!(gap_after, before);
        let mut gap_before = vec![clip(0, 0.0, 1.0), clip(0, 2.0, 3.0), clip(0, 5.0, 4.0)];
        assert_eq!(slide_clip(&mut gap_before, 1, 1.0), None);

        // Non-finite delta with both neighbours present applies nothing.
        let mut clips = base.clone();
        approx(slide_clip(&mut clips, 1, f32::NAN).unwrap(), 0.0);
        assert_eq!(clips, base);
    }

    #[test]
    fn slip_clip_returns_an_offset_without_moving_any_clip() {
        // Slip is a pure offset computation: the clip it conceptually
        // applies to is not passed in and cannot move.
        let subject = clip(0, 2.0, 3.0);
        let slipped = slip_clip(SlipState::default(), 2.0, 5.0, 5.0);
        approx(slipped.offset_sec, 2.0);
        approx(subject.start_sec, 2.0);
        approx(subject.duration_sec, 3.0);
        // The offset applies equally to both base source points.
        approx(slipped.source_in_sec(10.0), 12.0);
        approx(slipped.source_out_sec(13.0), 15.0);

        // Slipping back earlier than the base window.
        let slipped = slip_clip(slipped, -3.0, 5.0, 5.0);
        approx(slipped.offset_sec, -1.0);
        approx(slipped.source_in_sec(10.0), 9.0);
        approx(slipped.source_out_sec(13.0), 12.0);
    }

    #[test]
    fn slip_clip_clamps_to_the_headrooms() {
        // Offset is clamped to [-before, after] of the base window.
        let state = SlipState::new(2.0);
        approx(slip_clip(state, 100.0, 5.0, 3.0).offset_sec, 3.0);
        approx(slip_clip(state, -100.0, 5.0, 3.0).offset_sec, -5.0);
        // ...even when the current offset already lies outside it.
        approx(slip_clip(SlipState::new(10.0), 0.0, 5.0, 3.0).offset_sec, 3.0);
        // Infinite headroom is unbounded; invalid headrooms are zero room.
        approx(
            slip_clip(state, 1000.0, f32::INFINITY, f32::INFINITY).offset_sec,
            1002.0,
        );
        approx(
            slip_clip(SlipState::default(), 1.0, f32::NAN, -1.0).offset_sec,
            0.0,
        );
        // Non-finite delta leaves the sanitized current offset unchanged
        // (unclamped), and a struct-literal NaN offset reads as zero.
        approx(slip_clip(SlipState::new(10.0), f32::NAN, 5.0, 3.0).offset_sec, 10.0);
        approx(
            slip_clip(SlipState { offset_sec: f32::NAN }, 1.0, 5.0, 5.0).offset_sec,
            1.0,
        );

        // SlipState::new sanitizes non-finite offsets but keeps negatives;
        // source helpers sanitize a negative/non-finite base to 0.
        approx(SlipState::new(f32::NAN).offset_sec, 0.0);
        approx(SlipState::new(f32::INFINITY).offset_sec, 0.0);
        approx(SlipState::new(-1.5).offset_sec, -1.5);
        approx(SlipState::new(2.0).source_in_sec(-5.0), 2.0);
        approx(SlipState::new(2.0).source_out_sec(f32::NAN), 2.0);
    }

    // -- find (T624) ----------------------------------------------------------

    fn labelled_clip(label: &str) -> TimelineClip {
        TimelineClip::new(0, 0.0, 1.0, label, Color32::from_rgb(80, 140, 220))
    }

    #[test]
    fn find_clips_matches_label_case_insensitively_by_substring() {
        let clips = vec![
            labelled_clip("Intro"),
            labelled_clip("B-roll"),
            labelled_clip("INTRO CUT"),
            labelled_clip("outro"),
            labelled_clip(""),
        ];
        // Case-insensitive on both sides, substring (not just prefix),
        // indices in slice order; empty labels never match a real query.
        assert_eq!(find_clips(&clips, "intro"), vec![0, 2]);
        assert_eq!(find_clips(&clips, "INTRO"), vec![0, 2]);
        assert_eq!(find_clips(&clips, "IntRo Cu"), vec![2]);
        assert_eq!(find_clips(&clips, "tro"), vec![0, 2, 3]);
        // Surrounding whitespace in the query is ignored.
        assert_eq!(find_clips(&clips, "  b-Roll\t"), vec![1]);
        // Unicode case folding (`to_lowercase`), not ASCII-only.
        let accented = vec![labelled_clip("Café"), labelled_clip("CAFE")];
        assert_eq!(find_clips(&accented, "CAFÉ"), vec![0]);
        // Slice order wins over time order: results are not re-sorted.
        let color = Color32::from_rgb(10, 20, 30);
        let out_of_order = vec![
            TimelineClip::new(0, 30.0, 1.0, "hit later", color),
            TimelineClip::new(0, 0.0, 1.0, "hit sooner", color),
        ];
        assert_eq!(find_clips(&out_of_order, "hit"), vec![0, 1]);
    }

    #[test]
    fn find_clips_empty_query_and_no_match_yield_no_indices() {
        let clips = vec![labelled_clip("Intro"), labelled_clip("")];
        assert!(find_clips(&clips, "").is_empty());
        assert!(find_clips(&clips, "   \t ").is_empty());
        assert!(find_clips(&clips, "missing").is_empty());
        assert!(find_clips(&[], "intro").is_empty());
    }

    #[test]
    fn find_state_next_and_prev_cycle_through_matches_and_wrap() {
        let clips = vec![
            labelled_clip("Intro"),
            labelled_clip("B-roll"),
            labelled_clip("Intro alt"),
            labelled_clip("Outro"),
            labelled_clip("intro final"),
        ];
        let mut state = FindState::new("INTRO");
        assert_eq!(state.query, "INTRO");
        assert_eq!(state.current_match, None);
        assert_eq!(state.current_clip_index(&clips), None);
        assert_eq!(state.matches(&clips), vec![0, 2, 4]);

        // Next from no current match selects the first match, then
        // walks forward and wraps from the last back to the first.
        // `current_match` is the ordinal in the match list, and the
        // returned value is the clip index to select/highlight.
        assert_eq!(state.next_match(&clips), Some(0));
        assert_eq!(state.current_match, Some(0));
        assert_eq!(state.next_match(&clips), Some(2));
        assert_eq!(state.current_match, Some(1));
        assert_eq!(state.next_match(&clips), Some(4));
        assert_eq!(state.current_clip_index(&clips), Some(4));
        assert_eq!(state.next_match(&clips), Some(0));

        // Prev wraps the other way (first -> last).
        assert_eq!(state.prev_match(&clips), Some(4));
        assert_eq!(state.prev_match(&clips), Some(2));
        assert_eq!(state.current_match, Some(1));

        // Prev from no current match selects the last match.
        let mut fresh = FindState::default();
        fresh.set_query("intro");
        assert_eq!(fresh.prev_match(&clips), Some(4));
        assert_eq!(fresh.current_match, Some(2));

        // A single match stays put under both next and prev.
        let mut single = FindState::new("b-roll");
        assert_eq!(single.next_match(&clips), Some(1));
        assert_eq!(single.next_match(&clips), Some(1));
        assert_eq!(single.prev_match(&clips), Some(1));
        assert_eq!(single.current_match, Some(0));
    }

    #[test]
    fn find_state_no_matches_stale_current_and_query_reset() {
        let clips = vec![labelled_clip("Intro"), labelled_clip("B-roll")];

        // No matches: cycling returns None and clears the position.
        let mut state = FindState {
            query: "missing".to_string(),
            current_match: Some(0),
        };
        assert_eq!(state.next_match(&clips), None);
        assert_eq!(state.current_match, None);
        assert_eq!(state.prev_match(&clips), None);
        assert_eq!(state.current_clip_index(&clips), None);
        // Empty query and empty clip list behave the same.
        let mut empty_query = FindState::new("");
        assert_eq!(empty_query.next_match(&clips), None);
        assert_eq!(empty_query.prev_match(&[]), None);
        assert_eq!(empty_query.current_match, None);

        // A stale ordinal (past the end of the match list) resolves to
        // None read-only, and cycling treats it as "no current match":
        // next selects the first match, prev the last (here the only).
        let mut stale = FindState {
            query: "intro".to_string(),
            current_match: Some(9),
        };
        assert_eq!(stale.current_clip_index(&clips), None);
        assert_eq!(stale.next_match(&clips), Some(0));
        assert_eq!(stale.current_match, Some(0));
        let mut stale = FindState {
            query: "intro".to_string(),
            current_match: Some(9),
        };
        assert_eq!(stale.prev_match(&clips), Some(0));

        // Changing the query resets the position for the new search.
        let mut state = FindState::new("intro");
        assert_eq!(state.next_match(&clips), Some(0));
        state.set_query("b-roll");
        assert_eq!(state.query, "b-roll");
        assert_eq!(state.current_match, None);
        assert_eq!(state.next_match(&clips), Some(1));
    }

    #[test]
    fn paint_helpers_pick_readable_colours() {
        assert_eq!(lighten(Color32::BLACK, 0.0), Color32::BLACK);
        assert_eq!(lighten(Color32::BLACK, 1.0), Color32::WHITE);
        assert_eq!(lighten(Color32::WHITE, 0.5), Color32::WHITE);
        // Bright fill -> black text; dark fill -> white text.
        assert_eq!(text_color_for(Color32::from_rgb(240, 240, 240)), Color32::BLACK);
        assert_eq!(text_color_for(Color32::from_rgb(20, 20, 60)), Color32::WHITE);
    }

    #[test]
    fn contrast_ratio_known_pairs() {
        // Black/white is the maximum, 21:1; identical colours are 1:1.
        let bw = contrast_ratio(Color32::BLACK, Color32::WHITE);
        assert!((bw - 21.0).abs() < 1e-3, "black/white = {bw}");
        approx(contrast_ratio(Color32::WHITE, Color32::BLACK), bw);
        for colour in [
            Color32::BLACK,
            Color32::WHITE,
            Color32::from_rgb(80, 140, 220),
            Color32::from_rgb(128, 128, 128),
        ] {
            approx(contrast_ratio(colour, colour), 1.0);
        }
        // Symmetry on a non-trivial pair.
        let a = Color32::from_rgb(80, 140, 220);
        let b = Color32::from_rgb(240, 200, 80);
        approx(contrast_ratio(a, b), contrast_ratio(b, a));
        // Mid grey 128: luminance ~= 0.216, so ~5.32:1 vs black and
        // ~3.95:1 vs white (computed via the WCAG formula).
        let grey = Color32::from_rgb(128, 128, 128);
        let vs_black = contrast_ratio(grey, Color32::BLACK);
        let vs_white = contrast_ratio(grey, Color32::WHITE);
        assert!((vs_black - 5.32).abs() < 0.02, "grey128/black = {vs_black}");
        assert!((vs_white - 3.95).abs() < 0.02, "grey128/white = {vs_white}");
        // The two ratios against pure black/white multiply to 21.
        assert!((vs_black * vs_white - 21.0).abs() < 0.05);
    }

    #[test]
    fn text_color_for_picks_higher_contrast_ink() {
        // Dark/light/mid fills pick the expected ink.
        assert_eq!(text_color_for(Color32::BLACK), Color32::WHITE);
        assert_eq!(text_color_for(Color32::WHITE), Color32::BLACK);
        assert_eq!(text_color_for(Color32::from_rgb(20, 20, 60)), Color32::WHITE);
        assert_eq!(text_color_for(Color32::from_rgb(240, 240, 240)), Color32::BLACK);
        assert_eq!(text_color_for(Color32::from_rgb(80, 140, 220)), Color32::BLACK);
        assert_eq!(text_color_for(Color32::from_rgb(128, 128, 128)), Color32::BLACK);
        // Property: for every fill the chosen ink is black or white
        // and is at least as good as the alternative.
        for fill in [
            Color32::from_rgb(0, 204, 51),
            Color32::from_rgb(60, 180, 120),
            Color32::from_rgb(170, 110, 220),
            Color32::from_rgb(240, 200, 80),
            Color32::from_rgb(10, 10, 10),
            Color32::from_rgb(250, 250, 250),
        ] {
            let chosen = text_color_for(fill);
            assert!(chosen == Color32::BLACK || chosen == Color32::WHITE);
            let other = if chosen == Color32::BLACK {
                Color32::WHITE
            } else {
                Color32::BLACK
            };
            assert!(
                contrast_ratio(fill, chosen) >= contrast_ratio(fill, other),
                "{fill:?}: chosen {chosen:?} must beat {other:?}"
            );
        }
    }

    #[test]
    fn text_color_for_default_kind_colours_meet_wcag_aa() {
        // The A11Y-AUDIT §3.1 failing default-kind fills (both the
        // `app.rs` and `media_pool.rs` constant sets) now reach the
        // 4.5:1 small-text floor with the maximin ink: Video blue
        // 6.13, Audio-app 7.99, Audio-pool 8.85, Image 5.97 / 5.76,
        // Text 13.08, Unknown grey 5.32 (all vs black).
        for fill in [
            Color32::from_rgb(80, 140, 220),
            Color32::from_rgb(60, 180, 120),
            Color32::from_rgb(80, 190, 90),
            Color32::from_rgb(170, 110, 220),
            Color32::from_rgb(170, 105, 220),
            Color32::from_rgb(240, 200, 80),
            Color32::from_rgb(128, 128, 128),
        ] {
            let ink = text_color_for(fill);
            let ratio = contrast_ratio(fill, ink);
            assert!(ratio >= 4.5, "{fill:?} with {ink:?} = {ratio:.2} < 4.5");
        }
        // Guarantee spot-check over a grey ramp: the better of
        // black/white is always >= sqrt(21) ~= 4.58, hence >= 4.5.
        for step in 0..=255u8 {
            let fill = Color32::from_rgb(step, step, step);
            let ratio = contrast_ratio(fill, text_color_for(fill));
            assert!(ratio >= 4.5, "grey {step} = {ratio:.2} < 4.5");
        }
    }

    #[test]
    fn text_color_for_track_header_button_fills_meet_wcag_aa() {
        // T859: header button labels paint with `text_color_for(fill)`
        // in both states (previously unconditional WHITE when active:
        // Solo 3.30, Lock 2.69 and Eye 4.13 all failed WCAG AA). The
        // fills come from the actual colour fns, not copies. Maximin
        // ratios: Mute (white) 4.79, Solo (black) 6.36, Lock (black)
        // 7.81, Eye (black) 5.09, Automation (white) 5.77, inactive
        // (white) 12.34.
        for button in TrackHeaderButton::ALL {
            let fill = track_header_button_active_color(button);
            let ink = text_color_for(fill);
            let ratio = contrast_ratio(fill, ink);
            assert!(
                ratio >= 4.5,
                "{button:?} active {fill:?} with {ink:?} = {ratio:.2} < 4.5"
            );
        }
        let inactive = track_header_button_inactive_color();
        let ink = text_color_for(inactive);
        let ratio = contrast_ratio(inactive, ink);
        assert!(
            ratio >= 4.5,
            "inactive {inactive:?} with {ink:?} = {ratio:.2} < 4.5"
        );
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

    // -- serde round-trip (T2585) ------------------------------------------

    #[test]
    fn timeline_clip_serde_round_trip_preserves_all_persisted_fields() {
        // Every persisted field populated (peaks, keyframe times,
        // link group, speed rate), with a non-opaque premultiplied
        // colour so the alpha channel of the `[r, g, b, a]` colour
        // adapter is exercised, not just `from_rgb`'s opaque 255.
        let clip = TimelineClip::new(
            2,
            1.5,
            4.25,
            "Intro",
            Color32::from_rgba_premultiplied(80, 140, 220, 200),
        )
        .with_peaks(vec![0.25, 0.5, 1.0])
        .with_keyframes(vec![0.0, 1.5, 4.25])
        .with_group_id("av-1")
        .with_speed_rate(2.0);
        assert_eq!(clip.thumb, None);

        let json = serde_json::to_string(&clip).expect("serialize TimelineClip");
        // Wire shape: colour as a byte array, `thumb` absent (skip).
        assert!(
            json.contains("\"color\":[80,140,220,200]"),
            "colour wire shape: {json}"
        );
        assert!(!json.contains("\"thumb\""), "thumb must be skipped: {json}");

        let restored: TimelineClip =
            serde_json::from_str(&json).expect("deserialize TimelineClip");
        assert_eq!(restored, clip);
    }

    #[test]
    fn timeline_clip_serde_skips_thumb_and_round_trips_plain_clip() {
        // The one lossy field: a clip carrying a filmstrip texture
        // id serializes without it and deserializes with `None`
        // (the `#[serde(skip)]` default) — the caller re-attaches
        // a live handle's id after a restore. Everything else is
        // untouched.
        let with_thumb = clip(0, 0.0, 1.0).with_thumb(TextureId::User(7));
        let json = serde_json::to_string(&with_thumb).expect("serialize clip with thumb");
        assert!(!json.contains("\"thumb\""), "thumb must be skipped: {json}");
        let restored: TimelineClip =
            serde_json::from_str(&json).expect("deserialize clip with thumb");
        assert_eq!(restored.thumb, None);
        let mut expected = with_thumb.clone();
        expected.thumb = None;
        assert_eq!(restored, expected);

        // A plain `new` clip (peaks/group `None`, keyframes empty,
        // normal speed) also round-trips exactly.
        let plain = clip(1, 2.0, 3.0);
        let plain_json = serde_json::to_string(&plain).expect("serialize plain clip");
        let restored_plain: TimelineClip =
            serde_json::from_str(&plain_json).expect("deserialize plain clip");
        assert_eq!(restored_plain, plain);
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
    fn for_each_peak_bar_rect_matches_peak_bar_rects() {
        let collect = |peaks: &[f32], rect: Rect| {
            let mut rects = Vec::new();
            for_each_peak_bar_rect(peaks, rect, |bar_rect| rects.push(bar_rect));
            rects
        };
        let rect = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(300.0, 230.0));
        // Normal case (silence skipped, over-unity clamped) and pure
        // silence (NaN/inf/zero): callback output equals the Vec wrapper.
        assert_eq!(
            collect(&[0.0, 0.5, 1.0, 2.0], rect),
            peak_bar_rects(&[0.0, 0.5, 1.0, 2.0], rect)
        );
        assert_eq!(
            collect(&[f32::NAN, f32::INFINITY, 0.0], rect),
            peak_bar_rects(&[f32::NAN, f32::INFINITY, 0.0], rect)
        );
        assert_eq!(collect(&[], rect), peak_bar_rects(&[], rect));
        // Degenerate rects (no room for the inset, non-finite): no callbacks.
        let tiny = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(5.0, 5.0));
        assert_eq!(collect(&[1.0], tiny), peak_bar_rects(&[1.0], tiny));
        let nan_rect = Rect::from_min_max(Pos2::new(f32::NAN, 0.0), Pos2::new(100.0, 30.0));
        assert_eq!(collect(&[1.0], nan_rect), peak_bar_rects(&[1.0], nan_rect));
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

        let mut state = TimelineState {
            selected: Some(0),
            ..Default::default()
        };
        let copy_index = duplicate_selected(&mut state, &mut clips).expect("duplicate");
        assert_eq!(clips[copy_index].peaks, Some(peaks));

        // `None` stays `None` through both operations.
        let mut plain = vec![clip(0, 0.0, 4.0)];
        assert!(split_at_playhead(&mut plain, 1.0));
        assert_eq!(plain[0].peaks, None);
        assert_eq!(plain[1].peaks, None);
    }

    // -- filmstrip thumbnails (T612) ----------------------------------------

    #[test]
    fn clip_new_defaults_thumb_to_none_and_with_thumb_builder_attaches_it() {
        let plain = clip(1, 2.0, 3.0);
        assert_eq!(plain.thumb, None);
        let direct = TimelineClip::new(0, 0.0, 4.0, "Intro", Color32::from_rgb(80, 140, 220));
        assert_eq!(direct.thumb, None);

        let thumb = TextureId::User(7);
        let built = clip(1, 2.0, 3.0).with_thumb(thumb);
        assert_eq!(built.thumb, Some(thumb));
        // The rest of the clip is untouched by the builder.
        assert_eq!(built.track, 1);
        approx(built.start_sec, 2.0);
        approx(built.duration_sec, 3.0);
        assert_eq!(built.label, "clip");
        assert_eq!(built.color, Color32::from_rgb(80, 140, 220));
        assert_eq!(built.peaks, None);
        // `TextureId` is Copy/Debug/PartialEq, so the derived traits on
        // the clip keep working with a thumb attached (no manual impls
        // like `TextureHandle` in `media_pool`).
        assert_eq!(built, built.clone());
        assert!(format!("{built:?}").contains("User(7)"));

        // The builders compose, and the pub field can be cleared again
        // by direct assignment.
        let both = clip(0, 0.0, 1.0).with_peaks(vec![0.5]).with_thumb(thumb);
        assert_eq!(both.peaks, Some(vec![0.5]));
        assert_eq!(both.thumb, Some(thumb));
        let mut cleared = clip(0, 0.0, 1.0).with_thumb(thumb);
        cleared.thumb = None;
        assert_eq!(cleared.thumb, None);
    }

    #[test]
    fn cell_rects_exact_multiple_tiles_at_cell_width() {
        // 120 wide at a 60 target: two exact 60-wide cells, full height.
        let rect = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(220.0, 230.0));
        let cells = cell_rects(rect, 60.0);
        assert_eq!(cells.len(), 2);
        approx(cells[0].min.x, 100.0);
        approx(cells[0].max.x, 160.0);
        approx(cells[0].width(), 60.0);
        approx(cells[1].min.x, 160.0);
        approx(cells[1].max.x, 220.0);
        for cell in &cells {
            approx(cell.min.y, 200.0);
            approx(cell.max.y, 230.0);
            approx(cell.height(), 30.0);
        }
    }

    #[test]
    fn cell_rects_remainder_widens_cells_to_tile_exactly() {
        // floor(130 / 60) = 2 cells widened to 65 each: no gap, no sliver.
        let rect = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(130.0, 30.0));
        let cells = cell_rects(rect, 60.0);
        assert_eq!(cells.len(), 2);
        approx(cells[0].width(), 65.0);
        approx(cells[1].width(), 65.0);
        approx(cells[0].min.x, 0.0);
        approx(cells[0].max.x, cells[1].min.x);
        approx(cells[1].max.x, 130.0);
        // The count floors rather than rounds: 179 / 60 floors to 2 cells.
        let wide = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(179.0, 30.0));
        let cells = cell_rects(wide, 60.0);
        assert_eq!(cells.len(), 2);
        approx(cells[0].width(), 89.5);
        approx(cells[1].max.x, 179.0);
    }

    #[test]
    fn cell_rects_narrower_than_one_cell_is_a_single_cell() {
        // At least one cell even when the clip is narrower than `cell_w`.
        let rect = Rect::from_min_max(Pos2::new(10.0, 5.0), Pos2::new(40.0, 35.0));
        let cells = cell_rects(rect, THUMB_CELL_WIDTH_PX);
        assert_eq!(cells.len(), 1);
        approx(cells[0].min.x, 10.0);
        approx(cells[0].max.x, 40.0);
        approx(cells[0].min.y, 5.0);
        approx(cells[0].max.y, 35.0);
    }

    #[test]
    fn cell_rects_rejects_invalid_cell_widths_and_degenerate_rects() {
        let rect = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(120.0, 30.0));
        for bad_width in [0.0, -60.0, f32::NAN, f32::INFINITY] {
            assert!(cell_rects(rect, bad_width).is_empty(), "cell_w {bad_width}");
        }
        // Degenerate rects (zero/inverted size) paint nothing.
        let flat = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(120.0, 0.0));
        let skinny = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(0.0, 30.0));
        let inverted = Rect::from_min_max(Pos2::new(120.0, 30.0), Pos2::new(0.0, 0.0));
        let nan_rect = Rect::from_min_max(Pos2::new(f32::NAN, 0.0), Pos2::new(120.0, 30.0));
        assert!(cell_rects(flat, 60.0).is_empty());
        assert!(cell_rects(skinny, 60.0).is_empty());
        assert!(cell_rects(inverted, 60.0).is_empty());
        assert!(cell_rects(nan_rect, 60.0).is_empty());
    }

    #[test]
    fn cell_rects_caps_the_cell_count() {
        // A tiny `cell_w` on a huge rect caps at MAX_THUMB_CELLS cells
        // instead of allocating one rect per point.
        let rect = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(200_000.0, 30.0));
        let cells = cell_rects(rect, 1.0);
        assert_eq!(cells.len(), MAX_THUMB_CELLS);
        approx(cells[0].min.x, 0.0);
        approx(cells[0].width(), 20.0);
        approx(cells[cells.len() - 1].max.x, 200_000.0);
    }

    #[test]
    fn for_each_cell_rect_matches_cell_rects_and_caps_count() {
        let collect = |rect: Rect, cell_w: f32| {
            let mut rects = Vec::new();
            for_each_cell_rect(rect, cell_w, |cell_rect| rects.push(cell_rect));
            rects
        };
        // Exact-multiple tiling, remainder widening, and narrower-than-one:
        // callback output equals the Vec wrapper in every case.
        let exact = Rect::from_min_max(Pos2::new(100.0, 200.0), Pos2::new(220.0, 230.0));
        assert_eq!(collect(exact, 60.0), cell_rects(exact, 60.0));
        let remainder = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(130.0, 30.0));
        assert_eq!(collect(remainder, 60.0), cell_rects(remainder, 60.0));
        let narrow = Rect::from_min_max(Pos2::new(10.0, 5.0), Pos2::new(40.0, 35.0));
        assert_eq!(
            collect(narrow, THUMB_CELL_WIDTH_PX),
            cell_rects(narrow, THUMB_CELL_WIDTH_PX)
        );
        // Bad cell widths and degenerate rects: zero callbacks.
        for bad_width in [0.0, -60.0, f32::NAN, f32::INFINITY] {
            assert_eq!(collect(exact, bad_width), cell_rects(exact, bad_width));
        }
        let flat = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(120.0, 0.0));
        assert_eq!(collect(flat, 60.0), cell_rects(flat, 60.0));
        let nan_rect = Rect::from_min_max(Pos2::new(f32::NAN, 0.0), Pos2::new(120.0, 30.0));
        assert_eq!(collect(nan_rect, 60.0), cell_rects(nan_rect, 60.0));
        // Cap without allocating the vec: exactly MAX_THUMB_CELLS callbacks
        // on a huge rect at a tiny cell width.
        let huge = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(200_000.0, 30.0));
        let mut count = 0usize;
        for_each_cell_rect(huge, 1.0, |_cell_rect| count += 1);
        assert_eq!(count, MAX_THUMB_CELLS);
    }

    #[test]
    fn split_duplicate_and_freeze_preserve_thumb() {
        let thumb = TextureId::Managed(3);
        // Split: both pieces keep the id (like peaks).
        let mut clips = vec![clip(0, 0.0, 4.0).with_thumb(thumb)];
        assert!(split_at_playhead(&mut clips, 2.0));
        assert_eq!(clips[0].thumb, Some(thumb));
        assert_eq!(clips[1].thumb, Some(thumb));

        // Duplicate: the copy keeps the id.
        let mut state = TimelineState {
            selected: Some(0),
            ..Default::default()
        };
        let copy_index = duplicate_selected(&mut state, &mut clips).expect("duplicate");
        assert_eq!(clips[copy_index].thumb, Some(thumb));

        // Freeze-frame in the middle: left piece, held copy and
        // remainder all keep the id.
        let mut frozen = vec![clip(0, 0.0, 4.0).with_thumb(thumb)];
        assert!(freeze_frame_at(&mut frozen, 0, 2.0, 1.0));
        assert_eq!(frozen.len(), 3);
        assert!(frozen.iter().all(|c| c.thumb == Some(thumb)));

        // `None` stays `None` through split/duplicate/freeze.
        let mut plain = vec![clip(0, 0.0, 4.0)];
        assert!(split_at_playhead(&mut plain, 1.0));
        assert_eq!(plain[0].thumb, None);
        assert_eq!(plain[1].thumb, None);
        assert!(freeze_frame_at(&mut plain, 0, 0.5, 1.0));
        assert!(plain.iter().all(|c| c.thumb.is_none()));
    }

    // -- ruler markers (T601) ---------------------------------------------

    fn marker(time_sec: f64, label: &str, color: &str) -> crate::markers::MarkerView {
        crate::markers::MarkerView::new(time_sec, label, color)
    }

    #[test]
    fn state_defaults_to_no_markers_and_holds_caller_supplied_ones() {
        let mut state = TimelineState::default();
        assert!(state.markers.is_empty(), "nothing painted by default");
        state.markers = vec![marker(2.5, "Intro", "#ef4444")];
        assert_eq!(state.markers.len(), 1);
        assert_eq!(state.markers[0].label, "Intro");
        approx(marker_time_sec(&state.markers[0]), 2.5);
    }

    #[test]
    fn marker_time_sec_sanitizes_f64_times() {
        approx(marker_time_sec(&marker(2.5, "x", "")), 2.5);
        approx(marker_time_sec(&marker(0.0, "x", "")), 0.0);
        approx(marker_time_sec(&marker(-3.0, "x", "")), 0.0);
        approx(marker_time_sec(&marker(f64::NAN, "x", "")), 0.0);
        approx(marker_time_sec(&marker(f64::INFINITY, "x", "")), 0.0);
        approx(marker_time_sec(&marker(f64::NEG_INFINITY, "x", "")), 0.0);
        // Huge finite times saturate instead of wrapping to a small x.
        approx(marker_time_sec(&marker(1e300, "x", "")), f32::MAX);
    }

    #[test]
    fn marker_x_positions_map_marker_times_onto_the_ruler() {
        let markers = vec![
            marker(0.0, "start", ""),
            marker(2.5, "mid", ""),
            marker(10.0, "end", ""),
        ];
        assert_eq!(
            marker_x_positions(&markers, 100.0, 80.0),
            vec![100.0, 300.0, 900.0]
        );
        // Slice order is preserved (painting does not sort markers).
        let unsorted = vec![marker(10.0, "b", ""), marker(0.0, "a", "")];
        assert_eq!(marker_x_positions(&unsorted, 100.0, 80.0), vec![900.0, 100.0]);
        // Singular helper agrees with the plural positions.
        approx(marker_x(&markers[1], 100.0, 80.0), 300.0);
        // No markers: no positions. Invalid zoom: everything at origin.
        assert!(marker_x_positions(&[], 100.0, 80.0).is_empty());
        assert_eq!(marker_x_positions(&markers, 100.0, 0.0), vec![100.0, 100.0, 100.0]);
        // Negative/non-finite marker times sanitize onto the origin.
        let broken = vec![marker(-1.0, "x", ""), marker(f64::NAN, "y", "")];
        assert_eq!(marker_x_positions(&broken, 100.0, 80.0), vec![100.0, 100.0]);
    }

    #[test]
    fn marker_diamond_points_are_the_cardinal_corners() {
        let points = marker_diamond_points(100.0, 20.0, MARKER_DIAMOND_HALF_SIZE_PX);
        assert_eq!(points[0], Pos2::new(100.0, 15.0), "top");
        assert_eq!(points[1], Pos2::new(105.0, 20.0), "right");
        assert_eq!(points[2], Pos2::new(100.0, 25.0), "bottom");
        assert_eq!(points[3], Pos2::new(95.0, 20.0), "left");
        // A zero half-size collapses every corner onto the centre.
        assert!(marker_diamond_points(7.0, 9.0, 0.0).iter().all(|p| *p == Pos2::new(7.0, 9.0)));
    }

    #[test]
    fn marker_hit_rect_spans_the_ruler_at_the_hit_width() {
        let ruler = Rect::from_min_max(Pos2::new(100.0, 0.0), Pos2::new(500.0, RULER_HEIGHT));
        let hit = marker_hit_rect(300.0, ruler);
        approx(hit.min.x, 300.0 - MARKER_HIT_HALF_WIDTH_PX);
        approx(hit.max.x, 300.0 + MARKER_HIT_HALF_WIDTH_PX);
        approx(hit.min.y, ruler.min.y);
        approx(hit.max.y, ruler.max.y);
        assert!(hit.contains(Pos2::new(300.0, 14.0)), "diamond centre column");
    }

    #[test]
    fn marker_paint_color_parses_hex_and_falls_back_to_the_default() {
        assert_eq!(
            marker_paint_color(&marker(0.0, "x", "#ef4444")),
            Color32::from_rgb(239, 68, 68)
        );
        assert_eq!(
            marker_paint_color(&marker(0.0, "x", "00ff00")),
            Color32::from_rgb(0, 255, 0)
        );
        assert_eq!(
            marker_paint_color(&marker(0.0, "x", "  #FF8000  ")),
            Color32::from_rgb(255, 128, 0)
        );
        // The fallback is the markers-panel default colour (#3b82f6).
        assert_eq!(DEFAULT_MARKER_PAINT_COLOR, Color32::from_rgb(0x3b, 0x82, 0xf6));
        for bad in ["", "red", "#fff", "#gggggg", "#12345", "#1234567"] {
            assert_eq!(
                marker_paint_color(&marker(0.0, "x", bad)),
                DEFAULT_MARKER_PAINT_COLOR,
                "{bad:?}"
            );
        }
        // T960/T818 (mirrors `shapes.rs` T854): `len()` is a byte
        // count, so these are all exactly 6 bytes after the `#`
        // strip (`#€€` included: `trim_start_matches('#')` strips
        // it) and passed the old len-only guard — for all but
        // `"ééé"` the char boundaries do not fall at 2/4, so
        // slicing `[0..2]` / `[2..4]` / `[4..6]` panicked
        // (`"ééé"` is boundary-aligned and merely failed the
        // radix parse). Reachable unsanitized from a project
        // file via `markers.rs` `color` (see `marker_paint_color`).
        for bad in ["€€", "😀ab", "a€bc", "1€ab", "#€€", "ééé"] {
            assert_eq!(
                bad.trim_start_matches('#').len(),
                6,
                "{bad:?} is 6 bytes"
            );
            assert_eq!(parse_marker_hex_color(bad), None, "{bad:?}");
            assert_eq!(
                marker_paint_color(&marker(0.0, "x", bad)),
                DEFAULT_MARKER_PAINT_COLOR,
                "{bad:?}"
            );
        }
        // Mixed string with a byte length other than 6 (8 bytes
        // here): already caught by the len guard.
        assert_eq!(parse_marker_hex_color("12€456"), None);
        assert_eq!(
            marker_paint_color(&marker(0.0, "x", "12€456")),
            DEFAULT_MARKER_PAINT_COLOR
        );
        // Valid six-digit colours are unchanged.
        assert_eq!(
            parse_marker_hex_color("#3b82f6"),
            Some(Color32::from_rgb(0x3b, 0x82, 0xf6))
        );
        assert_eq!(
            marker_paint_color(&marker(0.0, "x", "#3b82f6")),
            Color32::from_rgb(0x3b, 0x82, 0xf6)
        );
    }

    #[test]
    fn marker_hover_text_shows_label_and_sanitized_timecode() {
        assert_eq!(marker_hover_text(&marker(65.0, "Intro", "")), "Intro (01:05)");
        // Fractional seconds truncate like the ruler labels.
        assert_eq!(marker_hover_text(&marker(65.9, "Intro", "")), "Intro (01:05)");
        // Blank labels show just the timecode; bad times read as 00:00.
        assert_eq!(marker_hover_text(&marker(65.0, "", "")), "01:05");
        assert_eq!(marker_hover_text(&marker(65.0, "  ", "")), "01:05");
        assert_eq!(marker_hover_text(&marker(-1.0, "Intro", "")), "Intro (00:00)");
        assert_eq!(marker_hover_text(&marker(f64::NAN, "Intro", "")), "Intro (00:00)");
    }

    #[test]
    fn clip_tooltip_text_shows_label_duration_and_track() {
        // T2399 table: named clip — trimmed display label, duration
        // via `format_timecode`, 1-based track (`default_track_name`).
        let named = TimelineClip::new(1, 10.0, 65.0, "Intro", Color32::BLACK);
        assert_eq!(clip_tooltip_text(&named), "Intro — 01:05 · Track 2");
        // Surrounding whitespace in the label is trimmed.
        let padded = TimelineClip::new(0, 0.0, 5.0, "  Intro  ", Color32::BLACK);
        assert_eq!(clip_tooltip_text(&padded), "Intro — 00:05 · Track 1");
        // Absent/blank name falls back to the generic "Clip".
        let unnamed = TimelineClip::new(2, 0.0, 5.0, "", Color32::BLACK);
        assert_eq!(clip_tooltip_text(&unnamed), "Clip — 00:05 · Track 3");
        let blank = TimelineClip::new(0, 0.0, 5.0, "   ", Color32::BLACK);
        assert_eq!(clip_tooltip_text(&blank), "Clip — 00:05 · Track 1");
        // Duration formatting reuses `format_timecode`: fractional
        // truncation, minute/hour rollover.
        let table: [(f32, &str); 4] = [
            (0.0, "clip — 00:00 · Track 1"),
            (59.9, "clip — 00:59 · Track 1"),
            (60.0, "clip — 01:00 · Track 1"),
            (3600.0, "clip — 01:00:00 · Track 1"),
        ];
        for (duration_sec, expected) in table {
            let c = TimelineClip::new(0, 0.0, duration_sec, "clip", Color32::BLACK);
            assert_eq!(clip_tooltip_text(&c), expected, "duration_sec={duration_sec}");
        }
        // Negative/non-finite durations (direct pub-field writes,
        // bypassing `new`'s sanitizer) read as 00:00.
        let mut bad_duration = clip(0, 0.0, 5.0);
        bad_duration.duration_sec = -30.0;
        assert_eq!(clip_tooltip_text(&bad_duration), "clip — 00:00 · Track 1");
        bad_duration.duration_sec = f32::NAN;
        assert_eq!(clip_tooltip_text(&bad_duration), "clip — 00:00 · Track 1");
        // The painted speed badge rides along via `display_label`.
        let rated =
            TimelineClip::new(2, 0.0, 4.0, "Intro", Color32::BLACK).with_speed_rate(2.0);
        assert_eq!(clip_tooltip_text(&rated), "Intro ×2.0 — 00:04 · Track 3");
    }

    #[test]
    fn truncate_clip_label_fits_truncates_and_sanitizes() {
        // T2446 table at a clean 10px/char: fits unchanged (exact fit
        // included), truncation keeps `slots - 1` chars plus `…`
        // (`slots = floor(max_width / char_px)`), empty stays empty,
        // a single slot is the ellipsis alone, and a sub-char width
        // or an invalid input paints nothing.
        let table: [(&str, f32, f32, &str); 12] = [
            // (label, max_width, char_px, expected)
            ("Intro", 100.0, 10.0, "Intro"), // roomy fit
            ("Intro", 50.0, 10.0, "Intro"),  // exact fit: 5 * 10 <= 50
            ("IntroClip", 50.0, 10.0, "Intr…"), // 9*10 > 50, slots=5
            ("IntroClip", 55.0, 10.0, "Intr…"), // floor(5.5) = 5 slots
            ("IntroClip", 59.0, 10.0, "Intr…"), // floor(5.9) = 5 slots
            ("", 50.0, 10.0, ""),            // empty label
            ("Intro", 15.0, 10.0, "…"),      // one slot: ellipsis only
            ("Intro", 9.0, 10.0, ""),        // zero slots: not even `…`
            ("Intro", 0.0, 10.0, ""),        // zero width
            ("Intro", 50.0, 0.0, ""),        // zero char width
            ("café", 40.0, 10.0, "café"),    // 4 chars (not 5 bytes) fit
            ("caféMenu", 40.0, 10.0, "caf…"), // multibyte-safe truncation
        ];
        for (label, max_width, char_px, expected) in table {
            assert_eq!(
                truncate_clip_label(label, max_width, char_px),
                expected,
                "label={label:?} max_width={max_width} char_px={char_px}"
            );
        }
        // Negative / non-finite inputs paint nothing.
        assert_eq!(truncate_clip_label("Intro", -5.0, 10.0), "");
        assert_eq!(truncate_clip_label("Intro", f32::NAN, 10.0), "");
        assert_eq!(truncate_clip_label("Intro", 50.0, f32::NAN), "");
        assert_eq!(truncate_clip_label("Intro", 50.0, -10.0), "");
        // Paint-scale case: at the 24px gate the available width is
        // 24 - 8 = 16px and the fallback char width is 0.6 * 11px,
        // so a rated label truncates to its first char plus `…`.
        assert_eq!(CLIP_LABEL_MIN_WIDTH_PX, 24.0);
        let fallback_char_px = CLIP_LABEL_FONT_SIZE * CLIP_LABEL_CHAR_WIDTH_FACTOR;
        assert_eq!(
            truncate_clip_label(
                "Intro ×2.0",
                CLIP_LABEL_MIN_WIDTH_PX - CLIP_LABEL_INSET_PX,
                fallback_char_px
            ),
            "I…"
        );
        // A label that fits at the old `> 44.0`px gate width paints
        // unchanged at the new gate too (avail = 45 - 8 = 37px here).
        assert_eq!(truncate_clip_label("Intro", 37.0, fallback_char_px), "Intro");
    }

    // -- keyframe diamonds (T602) -------------------------------------------

    #[test]
    fn keyframe_diamond_points_map_times_across_the_bottom_edge() {
        let rect = Rect::from_min_max(Pos2::new(100.0, 10.0), Pos2::new(300.0, 40.0));
        let diamonds =
            keyframe_diamond_points(rect, 4.0, &[0.0, 1.0, 2.0, 4.0], KEYFRAME_DIAMOND_HALF_SIZE_PX);
        assert_eq!(diamonds.len(), 4);
        // Centres hug the bottom edge (y = 40 - 4 = 36) and scale across
        // the width by time / duration: 0s -> x=100, 1s -> 150, 2s -> 200,
        // 4s (the inclusive end) -> 300.
        for (diamond, expected_x) in diamonds.iter().zip([100.0, 150.0, 200.0, 300.0]) {
            approx(diamond[0].x, expected_x);
            approx(diamond[0].y, 32.0);
            approx(diamond[1].x, expected_x + KEYFRAME_DIAMOND_HALF_SIZE_PX);
            approx(diamond[1].y, 36.0);
            approx(diamond[2].x, expected_x);
            approx(diamond[2].y, 40.0);
            approx(diamond[3].x, expected_x - KEYFRAME_DIAMOND_HALF_SIZE_PX);
            approx(diamond[3].y, 36.0);
        }
        // Input order (and duplicates) are preserved.
        let unsorted = keyframe_diamond_points(rect, 4.0, &[2.0, 0.0, 2.0], 4.0);
        assert_eq!(unsorted.len(), 3);
        approx(unsorted[0][0].x, 200.0);
        approx(unsorted[1][0].x, 100.0);
        approx(unsorted[2][0].x, 200.0);
    }

    #[test]
    fn keyframe_diamond_points_skip_invalid_times_and_bad_inputs() {
        let rect = Rect::from_min_max(Pos2::new(100.0, 10.0), Pos2::new(300.0, 40.0));
        // Only the in-range finite time paints.
        let diamonds = keyframe_diamond_points(
            rect,
            4.0,
            &[-1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 4.1, 1.0],
            4.0,
        );
        assert_eq!(diamonds.len(), 1);
        approx(diamonds[0][0].x, 150.0);
        // No keyframes: nothing to paint.
        assert!(keyframe_diamond_points(rect, 4.0, &[], 4.0).is_empty());
        // Bad durations and half-sizes paint nothing.
        for bad_duration in [0.0, -2.0, f32::NAN, f32::INFINITY] {
            assert!(
                keyframe_diamond_points(rect, bad_duration, &[1.0], 4.0).is_empty(),
                "duration {bad_duration}"
            );
        }
        for bad_half in [0.0, -4.0, f32::NAN, f32::INFINITY] {
            assert!(
                keyframe_diamond_points(rect, 4.0, &[1.0], bad_half).is_empty(),
                "half {bad_half}"
            );
        }
        // Degenerate / inverted / non-finite rects paint nothing.
        let flat = Rect::from_min_size(Pos2::new(100.0, 10.0), Vec2::new(200.0, 0.0));
        let skinny = Rect::from_min_size(Pos2::new(100.0, 10.0), Vec2::new(0.0, 30.0));
        let inverted = Rect::from_min_max(Pos2::new(300.0, 40.0), Pos2::new(100.0, 10.0));
        let nan_rect = Rect::from_min_max(Pos2::new(f32::NAN, 10.0), Pos2::new(300.0, 40.0));
        for bad_rect in [flat, skinny, inverted, nan_rect] {
            assert!(keyframe_diamond_points(bad_rect, 4.0, &[1.0], 4.0).is_empty());
        }
    }

    #[test]
    fn for_each_keyframe_diamond_matches_keyframe_diamond_points() {
        let collect = |rect: Rect, duration: f32, secs: &[f32], half: f32| {
            let mut diamonds = Vec::new();
            for_each_keyframe_diamond(rect, duration, secs, half, |diamond| {
                diamonds.push(diamond);
            });
            diamonds
        };
        let rect = Rect::from_min_max(Pos2::new(100.0, 10.0), Pos2::new(300.0, 40.0));
        // Normal (inclusive endpoints) and unsorted-with-duplicates inputs.
        assert_eq!(
            collect(rect, 4.0, &[0.0, 1.0, 2.0, 4.0], KEYFRAME_DIAMOND_HALF_SIZE_PX),
            keyframe_diamond_points(rect, 4.0, &[0.0, 1.0, 2.0, 4.0], KEYFRAME_DIAMOND_HALF_SIZE_PX)
        );
        assert_eq!(
            collect(rect, 4.0, &[2.0, 0.0, 2.0], 4.0),
            keyframe_diamond_points(rect, 4.0, &[2.0, 0.0, 2.0], 4.0)
        );
        // Out-of-range / non-finite times are skipped identically.
        let mixed = [-1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 4.1, 1.0];
        assert_eq!(
            collect(rect, 4.0, &mixed, 4.0),
            keyframe_diamond_points(rect, 4.0, &mixed, 4.0)
        );
        assert_eq!(collect(rect, 4.0, &[], 4.0), keyframe_diamond_points(rect, 4.0, &[], 4.0));
        // Bad durations, half-sizes and degenerate rects: zero callbacks.
        for bad_duration in [0.0, -2.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                collect(rect, bad_duration, &[1.0], 4.0),
                keyframe_diamond_points(rect, bad_duration, &[1.0], 4.0)
            );
        }
        for bad_half in [0.0, -4.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                collect(rect, 4.0, &[1.0], bad_half),
                keyframe_diamond_points(rect, 4.0, &[1.0], bad_half)
            );
        }
        let flat = Rect::from_min_size(Pos2::new(100.0, 10.0), Vec2::new(200.0, 0.0));
        let skinny = Rect::from_min_size(Pos2::new(100.0, 10.0), Vec2::new(0.0, 30.0));
        let inverted = Rect::from_min_max(Pos2::new(300.0, 40.0), Pos2::new(100.0, 10.0));
        let nan_rect = Rect::from_min_max(Pos2::new(f32::NAN, 10.0), Pos2::new(300.0, 40.0));
        for bad_rect in [flat, skinny, inverted, nan_rect] {
            assert_eq!(
                collect(bad_rect, 4.0, &[1.0], 4.0),
                keyframe_diamond_points(bad_rect, 4.0, &[1.0], 4.0)
            );
        }
    }

    // -- linked selection (T615) ---------------------------------------------

    #[test]
    fn select_clip_is_linked_aware_and_rejects_out_of_range() {
        let mut clips = vec![
            clip(0, 0.0, 2.0).with_group_id("av-1"),
            clip(1, 0.0, 2.0).with_group_id("av-1"),
            clip(0, 3.0, 2.0),
            clip(1, 3.0, 2.0).with_group_id("other"),
        ];
        let mut state = TimelineState::default();
        assert!(state.linked_selection, "linked selection defaults on");
        // Selecting one grouped clip selects its whole group.
        assert!(state.select_clip(&clips, 0));
        assert_eq!(state.selected, Some(0));
        assert_eq!(state.linked_indices(&clips), vec![0, 1]);
        assert_eq!(linked_indices(&clips, Some(1)), vec![0, 1]);
        // An ungrouped clip links only to itself.
        assert!(state.select_clip(&clips, 2));
        assert_eq!(state.linked_indices(&clips), vec![2]);
        // With linked selection off, the group does not expand.
        state.linked_selection = false;
        assert!(state.select_clip(&clips, 1));
        assert_eq!(state.linked_indices(&clips), vec![1]);
        state.linked_selection = true;
        // Out-of-range selection is rejected and leaves the selection be.
        assert!(!state.select_clip(&clips, 99));
        assert_eq!(state.selected, Some(1));
        // Empty group ids (direct assignment only) never link together.
        clips[2].group_id = Some(String::new());
        clips[3].group_id = Some(String::new());
        assert_eq!(linked_indices(&clips, Some(2)), vec![2]);
        assert_eq!(linked_indices(&clips, Some(3)), vec![3]);
        assert_eq!(linked_indices(&clips, None), Vec::<usize>::new());
        assert_eq!(linked_indices(&clips, Some(99)), Vec::<usize>::new());
    }

    // -- selection outline predicate (T2056) ---------------------------------

    /// One selection-outline table row (T2056): `(primary selected,
    /// selection_set indices, linked slice, index, outlined?)`.
    type SelectionOutlineCase<'a> = (Option<usize>, &'a [usize], &'a [usize], usize, bool);

    #[test]
    fn clip_is_selection_outlined_table_primary_linked_and_set() {
        let cases: &[SelectionOutlineCase<'_>] = &[
            // Nothing selected anywhere.
            (None, &[], &[], 0, false),
            (None, &[], &[], 1, false),
            // Primary only (even with an empty linked slice / set).
            (Some(1), &[], &[], 1, true),
            (Some(1), &[], &[], 0, false),
            (Some(1), &[], &[], 2, false),
            // Linked only (caller-supplied slice; not primary, not in set).
            (Some(1), &[], &[1, 2], 2, true),
            (Some(1), &[], &[1, 2], 1, true),
            (Some(1), &[], &[1, 2], 0, false),
            (None, &[], &[2], 2, true),
            // Multi-selection set only (not primary, not linked).
            (None, &[0, 2], &[], 0, true),
            (None, &[0, 2], &[], 2, true),
            (None, &[0, 2], &[], 1, false),
            (None, &[0, 2], &[3], 3, true),
            (None, &[0, 2], &[3], 1, false),
            // Combined (the widget case): primary + linked + set-only member.
            (Some(0), &[0, 3], &[0, 1], 0, true),
            (Some(0), &[0, 3], &[0, 1], 1, true),
            (Some(0), &[0, 3], &[0, 1], 2, false),
            (Some(0), &[0, 3], &[0, 1], 3, true),
            (Some(0), &[0, 3], &[0, 1], 4, false),
            // No bounds/slice consulted: a stale index still reports
            // outlined (the paint loop only queries enumerated clips).
            (Some(99), &[99], &[], 99, true),
            (Some(99), &[99], &[], 0, false),
        ];
        for &(selected, set, linked, index, expected) in cases {
            let mut state = TimelineState {
                selected,
                ..Default::default()
            };
            state.selection_set.indices = set.iter().copied().collect();
            assert_eq!(
                clip_is_selection_outlined(&state, index, linked),
                expected,
                "selected {selected:?} set {set:?} linked {linked:?} index {index}"
            );
        }
        // Widget-shaped case: `linked` is the flag-gated
        // `TimelineState::linked_indices` slice, so a grouped partner
        // outlines via `linked`, a set-only member via the set, and an
        // unrelated clip via neither.
        let clips = vec![
            clip(0, 0.0, 2.0).with_group_id("av-1"),
            clip(1, 0.0, 2.0).with_group_id("av-1"),
            clip(0, 3.0, 2.0),
            clip(1, 3.0, 2.0),
        ];
        let mut state = TimelineState {
            selected: Some(0),
            ..Default::default()
        };
        state.selection_set.indices = [0, 3].into_iter().collect();
        let linked = state.linked_indices(&clips);
        assert_eq!(linked, vec![0, 1]);
        for (index, expected) in [(0, true), (1, true), (2, false), (3, true)] {
            assert_eq!(
                clip_is_selection_outlined(&state, index, &linked),
                expected,
                "widget-shaped index {index}"
            );
        }
    }

    // -- range selection indices (T1900) -------------------------------------

    #[test]
    fn selection_range_indices_equal_forward_reversed_and_adjacent_table() {
        let cases: &[(usize, usize, &[usize])] = &[
            (0, 0, &[0]),
            (2, 2, &[2]),
            (0, 1, &[0, 1]),
            (1, 0, &[0, 1]),
            (1, 4, &[1, 2, 3, 4]),
            (4, 1, &[1, 2, 3, 4]),
            (4, 5, &[4, 5]),
            (5, 4, &[4, 5]),
            (3, 0, &[0, 1, 2, 3]),
        ];
        for &(anchor, target, expected) in cases {
            assert_eq!(
                selection_range_indices(anchor, target),
                expected.to_vec(),
                "anchor {anchor} target {target}"
            );
            // Order-independent: swapping the endpoints is identical.
            assert_eq!(selection_range_indices(target, anchor), expected.to_vec());
            assert_eq!(
                selection_range_inclusive_count(anchor, target),
                expected.len(),
                "count anchor {anchor} target {target}"
            );
        }
    }

    #[test]
    fn selection_range_indices_large_and_count_saturates() {
        let forward = selection_range_indices(0, 999);
        assert_eq!(forward.len(), 1_000);
        assert_eq!(forward.first(), Some(&0));
        assert_eq!(forward.last(), Some(&999));
        assert_eq!(selection_range_indices(999, 0), forward);
        // Large offset, not just from zero.
        let offset = vec![10_000, 10_001, 10_002, 10_003];
        assert_eq!(selection_range_indices(10_000, 10_003), offset);
        assert_eq!(selection_range_indices(10_003, 10_000), offset);

        let count_cases = [
            (0, 0, 1),
            (2, 2, 1),
            (1, 4, 4),
            (4, 1, 4),
            (0, 999, 1_000),
            (999, 0, 1_000),
            (10_000, 10_003, 4),
            (usize::MAX, usize::MAX, 1),
            (usize::MAX - 1, usize::MAX, 2),
            // Widest possible range saturates instead of wrapping to 0.
            (0, usize::MAX, usize::MAX),
            (usize::MAX, 0, usize::MAX),
        ];
        for (anchor, target, expected) in count_cases {
            assert_eq!(
                selection_range_inclusive_count(anchor, target),
                expected,
                "count anchor {anchor} target {target}"
            );
        }
    }

    #[test]
    fn clips_between_indices_table_equal_forward_reversed_and_clamped() {
        let clips: Vec<TimelineClip> =
            (0..5).map(|index| clip(0, index as f32 * 2.0, 2.0)).collect();
        let cases: &[(usize, usize, &[usize])] = &[
            (0, 0, &[0]),
            (2, 2, &[2]),
            (4, 4, &[4]),
            (1, 3, &[1, 2, 3]),
            (3, 1, &[1, 2, 3]),
            (0, 4, &[0, 1, 2, 3, 4]),
            (4, 0, &[0, 1, 2, 3, 4]),
            // An endpoint past the last clip clamps to that clip.
            (2, 99, &[2, 3, 4]),
            (99, 2, &[2, 3, 4]),
            (3, usize::MAX, &[3, 4]),
            (usize::MAX, 3, &[3, 4]),
            (0, usize::MAX, &[0, 1, 2, 3, 4]),
            // Both endpoints past the end: no fabricated indices.
            (99, 99, &[]),
            (99, 100, &[]),
            (100, 99, &[]),
        ];
        for &(anchor, target, expected) in cases {
            assert_eq!(
                clips_between_indices(&clips, anchor, target),
                expected.to_vec(),
                "anchor {anchor} target {target}"
            );
            assert_eq!(
                clips_between_indices(&clips, target, anchor),
                expected.to_vec(),
                "reversed anchor {anchor} target {target}"
            );
        }
        // An empty slice is always empty.
        let empty: Vec<TimelineClip> = Vec::new();
        for (anchor, target) in [(0, 0), (0, 4), (4, 0), (0, usize::MAX)] {
            assert!(clips_between_indices(&empty, anchor, target).is_empty());
        }
    }

    #[test]
    fn clips_between_indices_large_slice_matches_selection_range_in_range() {
        let clips: Vec<TimelineClip> =
            (0..1_000).map(|index| clip(0, index as f32, 1.0)).collect();
        let between = clips_between_indices(&clips, 999, 0);
        assert_eq!(between.len(), 1_000);
        assert_eq!(between.first(), Some(&0));
        assert_eq!(between.last(), Some(&999));
        assert_eq!(between, selection_range_indices(0, 999));
        // In-range endpoints agree with the plain helper either way round.
        for (anchor, target) in [(0, 0), (2, 5), (5, 2), (999, 999), (500, 502)] {
            assert_eq!(
                clips_between_indices(&clips, anchor, target),
                selection_range_indices(anchor, target),
                "anchor {anchor} target {target}"
            );
        }
        // A huge target clamps before materializing: bounded by the slice.
        assert_eq!(clips_between_indices(&clips, 997, usize::MAX), vec![997, 998, 999]);
    }

    // -- multi-select state (T1979) ------------------------------------------

    #[test]
    fn selection_set_new_default_and_empty_are_empty() {
        for set in [
            SelectionSet::new(),
            SelectionSet::empty(),
            SelectionSet::default(),
        ] {
            assert!(set.is_empty());
            assert_eq!(set.len(), 0);
            assert!(!set.contains(0));
            assert_eq!(set.selected_sorted(), Vec::<usize>::new());
            assert!(set.indices.is_empty());
        }
        assert_eq!(SelectionSet::new(), SelectionSet::default());
        assert_eq!(SelectionSet::empty(), SelectionSet::new());
        assert_eq!(SelectionSet::empty(), SelectionSet::default());
    }

    #[test]
    fn selection_set_toggle_flips_membership_table() {
        // (toggled index, now-selected?, expected selection afterwards)
        let cases: &[(usize, bool, &[usize])] = &[
            (3, true, &[3]),
            (1, true, &[1, 3]),
            (3, false, &[1]),
            (1, false, &[]),
            (1, true, &[1]),
            (0, true, &[0, 1]),
            (0, false, &[1]),
        ];
        let mut set = SelectionSet::new();
        for &(index, now_selected, expected) in cases {
            assert_eq!(set.toggle(index), now_selected, "toggle {index}");
            assert_eq!(
                set.selected_sorted(),
                expected.to_vec(),
                "after toggle {index}"
            );
            assert_eq!(set.len(), expected.len(), "len after toggle {index}");
            assert_eq!(set.is_empty(), expected.is_empty());
            assert_eq!(set.contains(index), now_selected, "contains {index}");
            assert!(!set.contains(99), "99 was never toggled");
        }
        // Toggle consults no slice: even the largest index is stored verbatim.
        assert!(set.toggle(usize::MAX));
        assert!(set.contains(usize::MAX));
        assert_eq!(set.selected_sorted(), vec![1, usize::MAX]);
    }

    #[test]
    fn selection_set_select_replaces_all_and_clear_empties_table() {
        let mut set = SelectionSet {
            indices: std::collections::BTreeSet::from([1, 3, 5]),
        };
        // select() is replace-all: exactly {index} afterwards, every time.
        let cases: &[(usize, &[usize])] = &[
            (4, &[4]),
            (4, &[4]),
            (0, &[0]),
            (usize::MAX, &[usize::MAX]),
        ];
        for &(index, expected) in cases {
            set.select(index);
            assert_eq!(set.selected_sorted(), expected.to_vec(), "select {index}");
            assert_eq!(set.len(), 1, "len after select {index}");
            assert!(!set.is_empty());
            assert!(set.contains(index));
        }
        // The last select left only usize::MAX: earlier members are gone.
        for absent in [0, 1, 3, 4, 5] {
            assert!(!set.contains(absent), "{absent} should be replaced away");
        }

        set.clear();
        assert!(set.is_empty());
        assert_eq!(set.len(), 0);
        assert_eq!(set.selected_sorted(), Vec::<usize>::new());
        // Clearing an empty set is a no-op, and select works again after.
        set.clear();
        assert!(set.is_empty());
        set.select(2);
        assert_eq!(set.selected_sorted(), vec![2]);
    }

    #[test]
    fn selection_set_selected_sorted_is_ascending_regardless_of_insertion() {
        let mut set = SelectionSet::new();
        // Duplicates through the pub set field are deduplicated; order is sorted.
        for index in [5, 1, 3, 1, 5, 0] {
            set.indices.insert(index);
        }
        assert_eq!(set.selected_sorted(), vec![0, 1, 3, 5]);
        assert_eq!(
            set.indices.iter().copied().collect::<Vec<_>>(),
            vec![0, 1, 3, 5]
        );
    }

    #[test]
    fn selection_set_extend_range_unions_selection_range_indices_table() {
        // (initial selection, anchor, target, expected afterwards):
        // extend_range UNIONS the range onto the initial set (it does
        // not replace, unlike select), de-duplicates overlaps, is
        // order-independent, and consults no slice (no clamping).
        let cases: &[(&[usize], usize, usize, &[usize])] = &[
            (&[], 1, 3, &[1, 2, 3]),
            (&[], 2, 2, &[2]),
            (&[], 0, 0, &[0]),
            (&[2], 0, 1, &[0, 1, 2]),
            (&[2], 2, 4, &[2, 3, 4]),
            (&[5], 1, 3, &[1, 2, 3, 5]),
            (&[1, 2, 3], 3, 5, &[1, 2, 3, 4, 5]),
            (&[1, 3], 3, 1, &[1, 2, 3]),
            (&[0], 4, 2, &[0, 2, 3, 4]),
            (&[0], 8, 10, &[0, 8, 9, 10]),
        ];
        for &(initial, anchor, target, expected) in cases {
            let mut set = SelectionSet {
                indices: initial.iter().copied().collect(),
            };
            set.extend_range(anchor, target);
            assert_eq!(
                set.selected_sorted(),
                expected.to_vec(),
                "initial {initial:?} extend {anchor}..={target}"
            );
            assert_eq!(set.len(), expected.len());
            // Order-independent: the reversed range lands identically.
            let mut reversed = SelectionSet {
                indices: initial.iter().copied().collect(),
            };
            reversed.extend_range(target, anchor);
            assert_eq!(
                reversed.selected_sorted(),
                expected.to_vec(),
                "initial {initial:?} extend reversed {target}..={anchor}"
            );
        }
        // On an empty set the union is exactly selection_range_indices.
        for (anchor, target) in [(0, 0), (2, 5), (5, 2), (10, 12)] {
            let mut set = SelectionSet::new();
            set.extend_range(anchor, target);
            assert_eq!(
                set.selected_sorted(),
                selection_range_indices(anchor, target),
                "empty extend {anchor}..={target}"
            );
        }
    }

    #[test]
    fn selection_set_retain_within_prunes_at_and_past_len_table() {
        // (initial selection, len, expected afterwards, removed count):
        // indices >= len are pruned, indices < len kept verbatim.
        let cases: &[(&[usize], usize, &[usize], usize)] = &[
            (&[], 0, &[], 0),
            (&[], 5, &[], 0),
            (&[0, 1, 2], 3, &[0, 1, 2], 0),
            (&[0, 1, 2, 3], 3, &[0, 1, 2], 1),
            (&[2], 2, &[], 1),
            (&[0, 2, 5, 9], 4, &[0, 2], 2),
            (&[5, 6], 3, &[], 2),
            (&[0, 1], 0, &[], 2),
            (&[0, 1, 2], usize::MAX, &[0, 1, 2], 0),
            (&[0, usize::MAX], usize::MAX, &[0], 1),
        ];
        for &(initial, len, expected, removed) in cases {
            let mut set = SelectionSet {
                indices: initial.iter().copied().collect(),
            };
            assert_eq!(
                set.retain_within(len),
                removed,
                "initial {initial:?} retain_within {len}"
            );
            assert_eq!(
                set.selected_sorted(),
                expected.to_vec(),
                "initial {initial:?} after retain_within {len}"
            );
            assert_eq!(set.len(), expected.len());
            assert_eq!(set.is_empty(), expected.is_empty());
            // Pruning again at the same bound removes nothing further.
            assert_eq!(set.retain_within(len), 0, "second retain_within {len}");
            assert_eq!(set.selected_sorted(), expected.to_vec());
        }
        // Range-extend then prune (the clips-slice-shrank workflow):
        // extending 0..=9 and retaining within 5 keeps 0..=4, removing 5.
        let mut set = SelectionSet::new();
        set.extend_range(0, 9);
        assert_eq!(set.selected_sorted(), (0..=9).collect::<Vec<_>>());
        assert_eq!(set.retain_within(5), 5);
        assert_eq!(set.selected_sorted(), vec![0, 1, 2, 3, 4]);
    }

    // -- TimelineState multi-select helpers (T2047) --------------------------
    // No egui harness exists for `timeline_ui_readonly` in this module
    // (T749/T1767 precedent above), so the widget click branch itself
    // — including its `retain_within` prunes — is not exercised here;
    // the pure helpers it dispatches to, and the exact-modifier
    // classifier it reads, are pinned by the tables below.

    #[test]
    fn timeline_state_default_starts_with_empty_selection_set() {
        for state in [TimelineState::default(), TimelineState::new()] {
            assert_eq!(state.selected, None);
            assert!(state.selection_set.is_empty());
            assert_eq!(state.selection_set.len(), 0);
            assert_eq!(state.selection_set.selected_sorted(), Vec::<usize>::new());
            assert_eq!(state.selection_set, SelectionSet::default());
        }
        assert_eq!(TimelineState::default(), TimelineState::new());
    }

    #[test]
    fn select_clip_only_replaces_set_and_primary_table() {
        // (clicked index, expected set, expected primary afterwards):
        // every call discards the previous multi-selection.
        let cases: &[(usize, &[usize])] = &[(2, &[2]), (4, &[4]), (4, &[4]), (0, &[0])];
        let mut state = TimelineState::default();
        // Start from a multi-selection to prove the replace.
        state.toggle_clip_selection(1);
        state.toggle_clip_selection(3);
        assert_eq!(state.selection_set.selected_sorted(), vec![1, 3]);
        assert_eq!(state.selected, Some(3));
        for &(index, expected) in cases {
            state.select_clip_only(index);
            assert_eq!(
                state.selection_set.selected_sorted(),
                expected.to_vec(),
                "select_clip_only {index}"
            );
            assert_eq!(state.selected, Some(index), "primary after {index}");
            assert!(state.selection_set.contains(index));
        }
        // No slice is consulted: even the largest index is stored.
        state.select_clip_only(usize::MAX);
        assert_eq!(state.selection_set.selected_sorted(), vec![usize::MAX]);
        assert_eq!(state.selected, Some(usize::MAX));
    }

    #[test]
    fn toggle_clip_selection_tracks_clicked_on_and_last_remaining_off_table() {
        // (toggled index, expected set, expected primary afterwards):
        // on -> primary is the clicked index (not the max); off ->
        // primary is the largest remaining index, or None when empty.
        let cases: &[(usize, &[usize], Option<usize>)] = &[
            (3, &[3], Some(3)),
            (1, &[1, 3], Some(1)),
            (0, &[0, 1, 3], Some(0)),
            (2, &[0, 1, 2, 3], Some(2)),
            // Toggling off a non-primary member still moves the
            // primary to the largest remaining index (3, not the
            // previously primary 2) — the documented rule.
            (0, &[1, 2, 3], Some(3)),
            (3, &[1, 2], Some(2)),
            (1, &[2], Some(2)),
            (2, &[], None),
            (2, &[2], Some(2)),
        ];
        let mut state = TimelineState::default();
        for &(index, expected_set, expected_selected) in cases {
            state.toggle_clip_selection(index);
            assert_eq!(
                state.selection_set.selected_sorted(),
                expected_set.to_vec(),
                "toggle {index}"
            );
            assert_eq!(state.selected, expected_selected, "primary after toggle {index}");
            assert_eq!(
                state.selection_set.contains(index),
                expected_set.contains(&index),
                "contains {index}"
            );
            // Invariant: a present primary is always a set member.
            if let Some(primary) = state.selected {
                assert!(state.selection_set.contains(primary), "primary {primary} in set");
            }
        }
    }

    #[test]
    fn extend_selection_to_anchors_at_primary_chains_and_unions_table() {
        // From no selection the anchor is the target itself.
        let mut state = TimelineState::default();
        state.extend_selection_to(2);
        assert_eq!(state.selection_set.selected_sorted(), vec![2]);
        assert_eq!(state.selected, Some(2));

        // (initial primary via select_clip_only, target, expected set):
        // the range unions onto the existing set, in either
        // direction, and the primary moves to the target.
        let cases: &[(usize, usize, &[usize])] = &[
            (2, 4, &[2, 3, 4]),
            (2, 0, &[0, 1, 2]),
            (2, 2, &[2]),
            (4, 1, &[1, 2, 3, 4]),
            (0, 0, &[0]),
        ];
        for &(anchor, target, expected) in cases {
            let mut state = TimelineState::default();
            state.select_clip_only(anchor);
            state.extend_selection_to(target);
            assert_eq!(
                state.selection_set.selected_sorted(),
                expected.to_vec(),
                "anchor {anchor} extend to {target}"
            );
            assert_eq!(state.selected, Some(target), "primary after extend to {target}");
        }

        // Chained extends anchor at the previous target (the
        // primary moved there), not at the original anchor, and
        // union rather than replace: 2 -> 4 -> 1 keeps 1..=4.
        let mut chained = TimelineState::default();
        chained.select_clip_only(2);
        chained.extend_selection_to(4);
        assert_eq!(chained.selection_set.selected_sorted(), vec![2, 3, 4]);
        assert_eq!(chained.selected, Some(4));
        chained.extend_selection_to(1);
        assert_eq!(chained.selection_set.selected_sorted(), vec![1, 2, 3, 4]);
        assert_eq!(chained.selected, Some(1));

        // Drifted state (pub-field assignment cleared the primary
        // but not the set): the anchor falls back to the target,
        // so only `{target}` is unioned onto the existing set.
        let mut drifted = TimelineState::default();
        drifted.select_clip_only(5);
        drifted.selected = None;
        drifted.extend_selection_to(2);
        assert_eq!(drifted.selection_set.selected_sorted(), vec![2, 5]);
        assert_eq!(drifted.selected, Some(2));

        // No slice is consulted (no clamping): an extended range
        // past a later-known end is stored verbatim until pruned
        // with `retain_within` — the prune the widget applies at
        // its frame start / after `timeline_ui_vec` applies edits.
        let mut unclamped = TimelineState::default();
        unclamped.select_clip_only(0);
        unclamped.extend_selection_to(9);
        assert_eq!(unclamped.selection_set.selected_sorted(), (0..=9).collect::<Vec<_>>());
        assert_eq!(unclamped.selection_set.retain_within(3), 7);
        assert_eq!(unclamped.selection_set.selected_sorted(), vec![0, 1, 2]);
    }

    #[test]
    fn select_clip_resyncs_selection_set_and_rejects_out_of_range() {
        // The bounds-checked single-select path (drag-start,
        // secondary click, keyboard cycling) resets the set to
        // the singleton, so a prior multi-selection cannot leak
        // into those paths; out-of-range leaves both untouched.
        let clips = vec![clip(0, 0.0, 2.0), clip(0, 2.0, 2.0), clip(0, 4.0, 2.0)];
        let mut state = TimelineState::default();
        state.toggle_clip_selection(0);
        state.toggle_clip_selection(2);
        assert_eq!(state.selection_set.selected_sorted(), vec![0, 2]);
        assert_eq!(state.selected, Some(2));

        assert!(state.select_clip(&clips, 1));
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.selection_set.selected_sorted(), vec![1]);

        assert!(!state.select_clip(&clips, 99));
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.selection_set.selected_sorted(), vec![1]);
    }

    #[test]
    fn clear_clip_selection_empties_set_and_primary_and_is_idempotent() {
        // Already-empty (default) state: clearing is a no-op.
        let mut state = TimelineState::default();
        clear_clip_selection(&mut state);
        assert_eq!(state.selected, None);
        assert!(state.selection_set.is_empty());
        assert_eq!(state.selection_set.selected_sorted(), Vec::<usize>::new());
        assert!(!has_multi_selection(&state));

        // Singleton selection: both fields are cleared.
        state.select_clip_only(2);
        assert_eq!(state.selected, Some(2));
        assert_eq!(state.selection_set.selected_sorted(), vec![2]);
        clear_clip_selection(&mut state);
        assert_eq!(state.selected, None);
        assert!(state.selection_set.is_empty());
        assert_eq!(state.selection_set.len(), 0);
        // No clip outlines as selected any more (T2056 predicate).
        assert!(!clip_is_selection_outlined(&state, 2, &[]));

        // Multi-selection built through the T2047 helpers: the
        // whole set goes, not just the primary.
        state.select_clip_only(1);
        state.toggle_clip_selection(3);
        state.extend_selection_to(4);
        assert_eq!(state.selection_set.selected_sorted(), vec![1, 3, 4]);
        assert_eq!(state.selected, Some(4));
        assert!(has_multi_selection(&state));
        state.playhead_sec = 12.5;
        clear_clip_selection(&mut state);
        assert_eq!(state.selected, None);
        assert!(state.selection_set.is_empty());
        assert!(!has_multi_selection(&state));
        // Only the selection fields are touched.
        assert_eq!(state.playhead_sec, 12.5);
        // Clearing again is a no-op, and selection can be rebuilt.
        clear_clip_selection(&mut state);
        assert_eq!(state.selected, None);
        assert!(state.selection_set.is_empty());
        state.select_clip_only(5);
        assert_eq!(state.selected, Some(5));
        assert_eq!(state.selection_set.selected_sorted(), vec![5]);

        // Drifted state (direct pub-field assignment): a primary
        // with no set members, and a set with no primary — either
        // way both fields end empty / `None` (invariant restored).
        let mut drifted_primary_only = TimelineState {
            selected: Some(9),
            ..Default::default()
        };
        clear_clip_selection(&mut drifted_primary_only);
        assert_eq!(drifted_primary_only.selected, None);
        assert!(drifted_primary_only.selection_set.is_empty());

        let mut drifted_set_only = TimelineState::default();
        drifted_set_only.selection_set.extend_range(7, 8);
        assert_eq!(drifted_set_only.selected, None);
        clear_clip_selection(&mut drifted_set_only);
        assert_eq!(drifted_set_only.selected, None);
        assert!(drifted_set_only.selection_set.is_empty());
    }

    #[test]
    fn has_multi_selection_is_selection_set_len_gt_1_table() {
        // Directly built sets of each size: only len > 1 counts.
        let cases: &[(&[usize], bool)] = &[
            (&[], false),
            (&[2], false),
            (&[1, 3], true),
            (&[0, 1, 2], true),
            (&[0, 1, 2, 3], true),
        ];
        for &(indices, expected) in cases {
            let state = TimelineState {
                selection_set: SelectionSet {
                    indices: indices.iter().copied().collect(),
                },
                ..Default::default()
            };
            assert_eq!(
                has_multi_selection(&state),
                expected,
                "selection {indices:?}"
            );
            assert_eq!(has_multi_selection(&state), state.selection_set.len() > 1);
        }

        // Through the T2047 helpers: singleton is not multi (even
        // though linked expansion may name more clips), toggling a
        // second clip on is multi, and toggling back down is not.
        let mut state = TimelineState::default();
        assert!(!has_multi_selection(&state));
        state.select_clip_only(2);
        assert!(!has_multi_selection(&state));
        state.toggle_clip_selection(4);
        assert_eq!(state.selection_set.selected_sorted(), vec![2, 4]);
        assert!(has_multi_selection(&state));
        state.toggle_clip_selection(4);
        assert_eq!(state.selection_set.selected_sorted(), vec![2]);
        assert!(!has_multi_selection(&state));
        state.toggle_clip_selection(2);
        assert!(state.selection_set.is_empty());
        assert!(!has_multi_selection(&state));

        // The primary alone does not count: drifted
        // `selected = Some(..)` with an empty set is not multi,
        // and a two-member set with no primary still is.
        let mut drifted = TimelineState {
            selected: Some(1),
            ..Default::default()
        };
        assert!(!has_multi_selection(&drifted));
        drifted.selection_set.extend_range(0, 1);
        drifted.selected = None;
        assert!(has_multi_selection(&drifted));
    }

    #[test]
    fn selection_anchor_is_primary_selected_through_t2047_helpers() {
        // Default: no primary/anchor.
        let mut state = TimelineState::default();
        assert_eq!(selection_anchor(&state), None);
        assert_eq!(selection_anchor(&state), state.selected);

        // Plain click: anchor is the sole selected clip.
        state.select_clip_only(2);
        assert_eq!(selection_anchor(&state), Some(2));

        // Toggle on: primary tracks the last clicked index.
        state.toggle_clip_selection(4);
        assert_eq!(state.selection_set.selected_sorted(), vec![2, 4]);
        assert_eq!(selection_anchor(&state), Some(4));

        // Shift-extend: the primary moves to the target, so a
        // chained extend would re-anchor there (T2047 docs).
        state.extend_selection_to(1);
        assert_eq!(state.selection_set.selected_sorted(), vec![1, 2, 3, 4]);
        assert_eq!(selection_anchor(&state), Some(1));
        assert_eq!(selection_anchor(&state), state.selected);

        // Clearing the selection (T2077) clears the anchor.
        clear_clip_selection(&mut state);
        assert_eq!(selection_anchor(&state), None);

        // The set is not consulted: drifted pub-field states
        // report the primary field verbatim.
        let mut drifted_primary_only = TimelineState {
            selected: Some(9),
            ..Default::default()
        };
        assert_eq!(selection_anchor(&drifted_primary_only), Some(9));
        drifted_primary_only.selection_set.extend_range(0, 1);
        drifted_primary_only.selected = None;
        assert_eq!(selection_anchor(&drifted_primary_only), None);
    }

    #[test]
    fn single_selection_is_primary_only_when_not_multi_table() {
        // (primary, selection_set indices, expected): singleton
        // helper-mediated states keep the primary, empty and
        // multi-selections read `None`.
        let cases: &[(Option<usize>, &[usize], Option<usize>)] = &[
            (None, &[], None),
            (Some(2), &[2], Some(2)),
            (Some(4), &[2, 4], None),
            (Some(1), &[0, 1, 2], None),
            (Some(3), &[0, 1, 2, 3], None),
        ];
        for &(primary, indices, expected) in cases {
            let state = TimelineState {
                selected: primary,
                selection_set: SelectionSet {
                    indices: indices.iter().copied().collect(),
                },
                ..Default::default()
            };
            assert_eq!(
                single_selection(&state),
                expected,
                "primary {primary:?} selection {indices:?}"
            );
            assert_eq!(
                single_selection(&state),
                state.selected.filter(|_| !has_multi_selection(&state)),
                "primary {primary:?} selection {indices:?}"
            );
        }

        // Through the T2047 helpers under their invariant
        // (`Some(i)` only when `i` is in the set; `None` exactly
        // when the set is empty): singleton keeps the primary,
        // toggling a second clip on and extending both drop it.
        let mut state = TimelineState::default();
        assert_eq!(single_selection(&state), None);
        state.select_clip_only(2);
        assert_eq!(single_selection(&state), Some(2));
        state.toggle_clip_selection(4);
        assert_eq!(single_selection(&state), None);
        state.toggle_clip_selection(4);
        assert_eq!(single_selection(&state), Some(2));
        state.extend_selection_to(0);
        assert_eq!(state.selection_set.selected_sorted(), vec![0, 1, 2]);
        assert_eq!(single_selection(&state), None);
        clear_clip_selection(&mut state);
        assert_eq!(single_selection(&state), None);

        // Drifted states follow the documented delegation
        // literally: the multi decision uses only the set
        // (via `has_multi_selection`), the value is the
        // primary. Empty set + `Some` primary is not multi,
        // so the primary is kept; a singleton set with no
        // primary has no index to return.
        let mut drifted = TimelineState {
            selected: Some(9),
            ..Default::default()
        };
        assert!(!has_multi_selection(&drifted));
        assert_eq!(single_selection(&drifted), Some(9));
        drifted.selection_set.select(3);
        drifted.selected = None;
        assert!(!has_multi_selection(&drifted));
        assert_eq!(single_selection(&drifted), None);
    }

    #[test]
    fn clip_click_selection_action_exact_modifier_table() {
        // (cmd, alt, shift, expected): `cmd` is the caller-collapsed
        // `ctrl || command || mac_cmd`; Ctrl/Cmd and Shift are
        // recognised only alone, every other chord falls back to
        // the plain single-select (the pre-T2047 click behaviour).
        use ClipClickSelectionAction::{Extend, SelectOnly, Toggle};
        let cases: &[(bool, bool, bool, ClipClickSelectionAction)] = &[
            (false, false, false, SelectOnly),
            (true, false, false, Toggle),
            (false, false, true, Extend),
            (true, false, true, SelectOnly),
            (false, true, false, SelectOnly),
            (true, true, false, SelectOnly),
            (false, true, true, SelectOnly),
            (true, true, true, SelectOnly),
        ];
        for &(cmd, alt, shift, expected) in cases {
            assert_eq!(
                clip_click_selection_action(cmd, alt, shift),
                expected,
                "cmd={cmd} alt={alt} shift={shift}"
            );
        }
    }

    // -- speed badge (T603 display label) ------------------------------------

    #[test]
    fn speed_badge_and_display_label_cover_half_double_and_normal_rates() {
        let rated = |label: &str, rate: f32| {
            TimelineClip::new(0, 0.0, 2.0, label, Color32::BLACK).with_speed_rate(rate)
        };
        assert_eq!(rated("c", 0.5).speed_badge().as_deref(), Some("×0.5"));
        assert_eq!(rated("c", 2.0).speed_badge().as_deref(), Some("×2.0"));
        assert_eq!(rated("c", 1.0).speed_badge(), None);
        assert_eq!(clip(0, 0.0, 2.0).speed_badge(), None);
        // Badge-only text when the label is empty.
        assert_eq!(&*rated("", 2.0).display_label(), "×2.0");
        assert_eq!(&*rated("", 0.5).display_label(), "×0.5");
        // Label plus badge; plain label (or empty) at normal speed.
        assert_eq!(&*rated("Intro", 2.0).display_label(), "Intro ×2.0");
        assert_eq!(&*rated("Intro", 1.0).display_label(), "Intro");
        assert_eq!(&*rated("", 1.0).display_label(), "");
        // A rate written straight into the pub field is sanitized on read.
        let mut direct = clip(0, 0.0, 2.0);
        direct.speed_rate = 2.0;
        assert_eq!(direct.speed_badge().as_deref(), Some("×2.0"));
        assert_eq!(&*direct.display_label(), "clip ×2.0");
    }

    #[test]
    fn display_label_borrows_label_at_normal_rate() {
        // Zero-alloc hot path: at normal rate the label is borrowed,
        // not cloned; a rated clip owns its badge text.
        let plain = TimelineClip::new(0, 0.0, 2.0, "Intro", Color32::BLACK);
        assert!(matches!(plain.display_label(), Cow::Borrowed(s) if s == "Intro"));
        let rated_clip =
            TimelineClip::new(0, 0.0, 2.0, "Intro", Color32::BLACK).with_speed_rate(2.0);
        assert!(matches!(rated_clip.display_label(), Cow::Owned(s) if s == "Intro ×2.0"));
        let badge_only =
            TimelineClip::new(0, 0.0, 2.0, "", Color32::BLACK).with_speed_rate(2.0);
        assert!(matches!(badge_only.display_label(), Cow::Owned(s) if s == "×2.0"));
    }

    // -- clip kind label (T1922) -------------------------------------------
    // `TimelineClip` carries no kind field; kind is colour-encoded at
    // construction in two palettes (`media_pool` constants and the
    // app's private `color_for_kind`), so every recognised colour of
    // both palettes is exercised, plus the `Unknown` fallback.

    #[test]
    fn timeline_clip_kind_label_covers_every_kind_variant() {
        let labelled = |color: Color32| TimelineClip::new(0, 0.0, 1.0, "c", color);
        // Video: the one colour both palettes share.
        assert_eq!(
            timeline_clip_kind_label(&labelled(crate::media_pool::VIDEO_CLIP_COLOR)),
            crate::inspector::ClipKind::Video.label()
        );
        assert_eq!(
            timeline_clip_kind_label(&labelled(Color32::from_rgb(80, 140, 220))),
            "Video"
        );
        // Audio, in both palette spellings.
        for color in [
            crate::media_pool::AUDIO_CLIP_COLOR,
            Color32::from_rgb(60, 180, 120),
        ] {
            assert_eq!(
                timeline_clip_kind_label(&labelled(color)),
                crate::inspector::ClipKind::Audio.label()
            );
            assert_eq!(timeline_clip_kind_label(&labelled(color)), "Audio");
        }
        // Image, in both palette spellings.
        for color in [
            crate::media_pool::IMAGE_CLIP_COLOR,
            Color32::from_rgb(170, 110, 220),
        ] {
            assert_eq!(
                timeline_clip_kind_label(&labelled(color)),
                crate::inspector::ClipKind::Image.label()
            );
            assert_eq!(timeline_clip_kind_label(&labelled(color)), "Image");
        }
        // Text: app-palette only (no `media_pool` counterpart).
        assert_eq!(
            timeline_clip_kind_label(&labelled(Color32::from_rgb(240, 200, 80))),
            crate::inspector::ClipKind::Text.label()
        );
        assert_eq!(
            timeline_clip_kind_label(&labelled(Color32::from_rgb(240, 200, 80))),
            "Text"
        );
    }

    #[test]
    fn timeline_clip_kind_label_unknown_for_grey_and_custom_colours() {
        let labelled = |color: Color32| TimelineClip::new(0, 0.0, 1.0, "c", color);
        // `media_pool` Unknown grey: the inspector has no such variant.
        assert_eq!(
            timeline_clip_kind_label(&labelled(crate::media_pool::UNKNOWN_CLIP_COLOR)),
            crate::media_pool::MediaKind::Unknown.label()
        );
        assert_eq!(
            timeline_clip_kind_label(&labelled(Color32::from_rgb(128, 128, 128))),
            "Unknown"
        );
        // Arbitrary/custom fills carry no decodable kind.
        for color in [Color32::RED, Color32::BLACK, Color32::from_rgb(0, 204, 51)] {
            assert_eq!(timeline_clip_kind_label(&labelled(color)), "Unknown");
        }
        // A kind colour assigned straight into the pub field decodes too.
        let mut direct = labelled(Color32::BLACK);
        direct.color = crate::media_pool::VIDEO_CLIP_COLOR;
        assert_eq!(timeline_clip_kind_label(&direct), "Video");
    }

    // -- waveform overview strip layout (T1487) -----------------------------

    #[test]
    fn overview_strip_rect_spans_timeline_width_at_canvas_top() {
        let rect = overview_strip_rect(Pos2::new(10.0, 20.0), 186.0, 300.0);
        assert_eq!(
            rect,
            Rect::from_min_size(Pos2::new(186.0, 20.0), Vec2::new(300.0, OVERVIEW_HEIGHT))
        );
        approx(rect.max.y, 20.0 + OVERVIEW_HEIGHT);
        // A zero width is a degenerate (empty) strip at the right place.
        let empty = overview_strip_rect(Pos2::new(10.0, 20.0), 186.0, 0.0);
        approx(empty.min.x, 186.0);
        approx(empty.min.y, 20.0);
        approx(empty.width(), 0.0);
    }

    #[test]
    fn overview_strip_rect_rejects_non_finite_and_negative_inputs() {
        let empty = Rect::from_min_max(Pos2::ZERO, Pos2::ZERO);
        assert_eq!(overview_strip_rect(Pos2::new(10.0, f32::NAN), 186.0, 300.0), empty);
        assert_eq!(overview_strip_rect(Pos2::new(10.0, 20.0), f32::INFINITY, 300.0), empty);
        assert_eq!(overview_strip_rect(Pos2::new(10.0, 20.0), 186.0, f32::NAN), empty);
        assert_eq!(overview_strip_rect(Pos2::new(10.0, 20.0), 186.0, -1.0), empty);
    }

    #[test]
    fn timeline_content_height_adds_overview_and_ruler_to_track_rows() {
        // 28 (overview) + 28 (ruler) + rows * (36 + 4) + 4 (trailing gap).
        approx(timeline_content_height(0), 60.0);
        approx(timeline_content_height(1), 100.0);
        approx(timeline_content_height(3), 180.0);
        approx(
            timeline_content_height(2),
            OVERVIEW_HEIGHT + RULER_HEIGHT + 2.0 * (TRACK_HEIGHT + TRACK_GAP) + TRACK_GAP,
        );
    }

    #[test]
    fn track_header_rect_sits_below_overview_strip_and_ruler() {
        // canvas_min.y (20) + OVERVIEW_HEIGHT (28) + RULER_HEIGHT (28)
        // + TRACK_GAP (4) = 80 for track 0; each further row adds 40.
        let header0 = track_header_rect(Pos2::new(10.0, 20.0), 0);
        assert_eq!(
            header0,
            Rect::from_min_size(
                Pos2::new(10.0, 20.0 + OVERVIEW_HEIGHT + RULER_HEIGHT + TRACK_GAP),
                Vec2::new(TRACK_HEADER_WIDTH, TRACK_HEIGHT),
            )
        );
        approx(header0.min.y, 80.0);
        let header2 = track_header_rect(Pos2::new(10.0, 20.0), 2);
        approx(header2.min.y, 80.0 + 2.0 * (TRACK_HEIGHT + TRACK_GAP));
        // Non-finite origins still yield the empty rect at the origin.
        assert_eq!(
            track_header_rect(Pos2::new(f32::NAN, 20.0), 0),
            Rect::from_min_max(Pos2::ZERO, Pos2::ZERO)
        );
    }

    #[test]
    fn frozen_header_offset_and_rect_counter_horizontal_scroll() {
        // T2246 (#1): the counter-offset is the pending request when
        // one was just taken, else the last captured offset (the one
        // egui reloads at `begin`); sanitized + saturated like the
        // builder cast.
        approx(frozen_header_scroll_offset_px(None, 120.0), 120.0);
        approx(frozen_header_scroll_offset_px(Some(45.0), 999.0), 45.0);
        approx(frozen_header_scroll_offset_px(Some(0.0), 120.0), 0.0);
        approx(frozen_header_scroll_offset_px(None, -5.0), 0.0);
        approx(frozen_header_scroll_offset_px(None, f64::NAN), 0.0);
        approx(frozen_header_scroll_offset_px(None, f64::INFINITY), 0.0);
        approx(
            frozen_header_scroll_offset_px(Some(1e300), 0.0),
            f32::MAX,
        );
        // The frozen rect is the ordinary header rect translated
        // right by the offset (y untouched, so headers scroll
        // vertically with their rows); zero/bad offsets are the
        // ordinary rect.
        let plain = track_header_rect(Pos2::new(10.0, 20.0), 1);
        let frozen = frozen_track_header_rect(Pos2::new(10.0, 20.0), 1, 120.0);
        approx(frozen.min.x, plain.min.x + 120.0);
        approx(frozen.min.y, plain.min.y);
        approx(frozen.width(), TRACK_HEADER_WIDTH);
        approx(frozen.height(), TRACK_HEIGHT);
        assert_eq!(
            frozen_track_header_rect(Pos2::new(10.0, 20.0), 1, 0.0),
            plain
        );
        assert_eq!(
            frozen_track_header_rect(Pos2::new(10.0, 20.0), 1, f32::NAN),
            plain
        );
        assert_eq!(
            frozen_track_header_rect(Pos2::new(10.0, 20.0), 1, -30.0),
            plain
        );
    }

    // -- track headers (T616) -------------------------------------------------

    #[test]
    fn track_header_button_active_and_toggle_mapping() {
        let mut state = TimelineState::default();
        // Defaults: nothing on except Eye (visible).
        assert!(!state.track_header_button_active(0, TrackHeaderButton::Mute));
        assert!(!state.track_header_button_active(0, TrackHeaderButton::Solo));
        assert!(!state.track_header_button_active(0, TrackHeaderButton::Lock));
        assert!(state.track_header_button_active(0, TrackHeaderButton::Eye));
        assert!(!state.track_header_button_active(0, TrackHeaderButton::Automation));

        // Mute/Solo/Lock/Eye toggles return the new active state and
        // touch only their own track.
        assert!(state.toggle_track_header_button(0, TrackHeaderButton::Mute));
        assert!(state.track_muted(0));
        assert!(!state.track_muted(1));
        assert!(!state.track_header_button_active(0, TrackHeaderButton::Solo));

        assert!(state.toggle_track_header_button(1, TrackHeaderButton::Solo));
        assert!(state.track_soloed(1));
        assert!(!state.track_soloed(0));

        assert!(state.toggle_track_header_button(0, TrackHeaderButton::Lock));
        assert!(state.track_locked(0));
        assert!(!state.track_locked(1));

        // Eye off returns the new *visible* value (false = hidden).
        assert!(!state.toggle_track_header_button(0, TrackHeaderButton::Eye));
        assert!(state.track_hidden(0));
        assert!(!state.track_visible(0));
        assert!(state.track_visible(1));
        assert!(state.toggle_track_header_button(0, TrackHeaderButton::Eye));
        assert!(state.track_visible(0));

        // Automation (T2707): `toggle_track_header_button` is a
        // documented NO-OP for this variant — it returns the current
        // expanded state unchanged, because the header interaction
        // pass toggles via `toggle_automation_expanded` (drag-gated).
        // The active state itself follows `automation_expanded_for`.
        assert!(!state.toggle_track_header_button(0, TrackHeaderButton::Automation));
        assert!(!state.automation_expanded_for(0));
        assert!(state.toggle_automation_expanded(0));
        assert!(state.automation_expanded_for(0));
        assert!(state.track_header_button_active(0, TrackHeaderButton::Automation));
        assert!(!state.track_header_button_active(1, TrackHeaderButton::Automation));
        // Still a no-op once expanded: returns `true`, changes nothing.
        assert!(state.toggle_track_header_button(0, TrackHeaderButton::Automation));
        assert!(state.automation_expanded_for(0));
        assert!(!state.toggle_automation_expanded(0));
        assert!(!state.track_header_button_active(0, TrackHeaderButton::Automation));

        // Toggling mute back off reports inactive again.
        assert!(!state.toggle_track_header_button(0, TrackHeaderButton::Mute));
        assert!(!state.track_muted(0));

        // Active colours differ per button; the press type carries
        // track + button and defaults to no press in the outcome.
        assert_ne!(
            track_header_button_active_color(TrackHeaderButton::Mute),
            track_header_button_active_color(TrackHeaderButton::Solo)
        );
        for button in TrackHeaderButton::ALL {
            if button != TrackHeaderButton::Automation {
                assert_ne!(
                    track_header_button_active_color(TrackHeaderButton::Automation),
                    track_header_button_active_color(button),
                    "Automation active colour must differ from {button:?}"
                );
            }
        }
        let press = TrackHeaderPress {
            track: 2,
            button: TrackHeaderButton::Eye,
        };
        let alias: TrackHeaderToggle = press;
        assert_eq!(alias, press);
        assert_eq!(press.track, 2);
        assert_eq!(press.button, TrackHeaderButton::Eye);
        assert_eq!(TimelineOutcome::default().header_toggled, None);
    }

    #[test]
    fn track_header_button_tooltips_are_full_words() {
        // T2222: full-word tooltips (painted labels stay
        // M/S/Lock/Eye/Auto). Semantics verified against the toggle
        // handlers: Mute -> `track_mixer[].muted`, Solo ->
        // `track_mixer[].soloed`, Lock -> `track_locked` (edits
        // blocked via `can_edit_track`), Eye -> `track_hidden`
        // (on = visible), Automation (T2707) -> `automation_expanded`
        // (on = expanded).
        assert_eq!(TrackHeaderButton::Mute.tooltip(), "Mute track");
        assert_eq!(TrackHeaderButton::Solo.tooltip(), "Solo track");
        assert_eq!(
            TrackHeaderButton::Lock.tooltip(),
            "Lock track (edits blocked)"
        );
        assert_eq!(TrackHeaderButton::Eye.tooltip(), "Show/hide track");
        assert_eq!(
            TrackHeaderButton::Automation.tooltip(),
            "Show/hide automation lanes"
        );
        assert_eq!(TrackHeaderButton::Automation.label(), "Auto");
        assert_eq!(TrackHeaderButton::Automation.index(), 4);
        for button in TrackHeaderButton::ALL {
            assert!(!button.tooltip().is_empty());
            assert_ne!(button.tooltip(), button.label());
        }
    }

    #[test]
    fn track_header_button_rects_five_fit_frozen_header_width() {
        // T2707: five buttons (4 gaps) share the unchanged frozen
        // header width. Standard header: 176 - 2*6 padding - 4*4
        // gaps = 148 points for buttons, 29.6 each (was 38 each for
        // four buttons / 3 gaps), ending one padding inset from the
        // right edge — no wider gutter needed. X offsets below are
        // from the header's left edge: 6 + i * (29.6 + 4).
        assert_eq!(TrackHeaderButton::ALL.len(), 5);
        let header = Rect::from_min_size(
            Pos2::new(10.0, 20.0),
            Vec2::new(TRACK_HEADER_WIDTH, TRACK_HEIGHT),
        );
        let mut previous_max_x: Option<f32> = None;
        for (index, button) in TrackHeaderButton::ALL.into_iter().enumerate() {
            assert_eq!(button.index(), index, "{button:?} position");
            assert_eq!(TrackHeaderButton::ALL[index], button);
            let rect = track_header_button_rect(header, button);
            assert!(
                (rect.width() - 29.6).abs() < 0.01,
                "{button:?} width {} != 29.6",
                rect.width()
            );
            assert!((rect.height() - TRACK_HEADER_BUTTON_HEIGHT).abs() < 0.01);
            let expected_min_x = header.min.x + 6.0 + index as f32 * (29.6 + 4.0);
            assert!(
                (rect.min.x - expected_min_x).abs() < 0.01,
                "{button:?} min.x {} != {expected_min_x}",
                rect.min.x
            );
            assert!(
                (rect.min.y - (header.max.y - 4.0 - TRACK_HEADER_BUTTON_HEIGHT)).abs() < 0.01,
                "{button:?} min.y {}",
                rect.min.y
            );
            // No overlap with the previous button, and every button
            // (including Automation, last) stays inside the padded
            // header width.
            if let Some(previous_max_x) = previous_max_x {
                assert!(
                    rect.min.x >= previous_max_x,
                    "{button:?} overlaps previous button"
                );
            }
            assert!(rect.max.x <= header.max.x - 6.0 + 0.01, "{button:?} rect {rect:?}");
            previous_max_x = Some(rect.max.x);
        }
        let last = track_header_button_rect(header, TrackHeaderButton::Automation);
        assert!(
            (last.max.x - (header.max.x - 6.0)).abs() < 0.01,
            "Automation rect {last:?} must end at the right padding inset"
        );
        // A narrower header still fits all five (buttons shrink via
        // the same available-width formula instead of overflowing).
        let narrow = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(100.0, TRACK_HEIGHT));
        for button in TrackHeaderButton::ALL {
            let rect = track_header_button_rect(narrow, button);
            assert!(rect.width() > 0.0, "{button:?} rect {rect:?}");
            assert!(rect.max.x <= narrow.max.x - 6.0 + 0.01, "{button:?} rect {rect:?}");
            assert!(rect.min.x >= narrow.min.x, "{button:?} rect {rect:?}");
        }
    }

    #[test]
    fn track_header_button_active_state_table() {
        // T2707 active-state table for `track_header_button_active`:
        // defaults are off for every button except Eye (visible),
        // and Automation tracks `automation_expanded_for` exactly,
        // per track, without disturbing the other flags.
        let mut state = TimelineState::default();
        for track in [0usize, 2] {
            assert!(!state.track_header_button_active(track, TrackHeaderButton::Mute));
            assert!(!state.track_header_button_active(track, TrackHeaderButton::Solo));
            assert!(!state.track_header_button_active(track, TrackHeaderButton::Lock));
            assert!(state.track_header_button_active(track, TrackHeaderButton::Eye));
            assert!(!state.track_header_button_active(track, TrackHeaderButton::Automation));
            assert_eq!(
                state.track_header_button_active(track, TrackHeaderButton::Automation),
                state.automation_expanded_for(track)
            );
        }
        state.set_automation_expanded(0, true);
        for track in [0usize, 2] {
            assert_eq!(
                state.track_header_button_active(track, TrackHeaderButton::Automation),
                state.automation_expanded_for(track),
                "track {track}"
            );
        }
        assert!(state.track_header_button_active(0, TrackHeaderButton::Automation));
        assert!(!state.track_header_button_active(2, TrackHeaderButton::Automation));
        // Flipping Automation back off leaves M/S/Lock/Eye untouched.
        assert!(!state.toggle_automation_expanded(0));
        assert!(!state.track_header_button_active(0, TrackHeaderButton::Automation));
        assert!(!state.track_muted(0));
        assert!(!state.track_soloed(0));
        assert!(!state.track_locked(0));
        assert!(state.track_visible(0));
    }

    #[test]
    fn empty_timeline_hint_only_when_zero_clips() {
        // T2222 table: the hint exists exactly for the empty timeline
        // and stays within the documented 60-char budget.
        let hint = empty_timeline_hint(0);
        assert_eq!(
            hint,
            Some("No clips yet — import media, then Add to timeline")
        );
        assert!(hint.unwrap().chars().count() <= 60);
        for count in [1usize, 2, 42, usize::MAX] {
            assert_eq!(empty_timeline_hint(count), None, "clip count {count}");
        }
    }

    #[test]
    fn timeline_widget_paints_empty_timeline_without_panic() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        let clips: Vec<TimelineClip> = Vec::new();
        let mut state = TimelineState::default();
        // Headless render-smoke (mirrors
        // `timeline_widget_consumes_pending_scroll_x_and_captures_offset`):
        // the zero-clip paint path (empty-state hint in the track-row
        // area) must not panic.
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(400.0, 300.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    timeline_ui_readonly(ui, &mut state, &clips);
                });
            },
        );
        assert!(empty_timeline_hint(clips.len()).is_some());
    }

    #[test]
    fn timeline_widget_paints_many_rows_in_short_panel_without_panic() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        // 10 rows of content (60 + 10 * 40 = 460pt) in a 120pt-tall
        // panel: the both-axis scroll area (T2246 #2) must clip and
        // scroll vertically instead of overflowing/panicking, and
        // the frozen-header paint after the clips must not panic.
        let clips = vec![clip(9, 0.0, 10.0)];
        let mut state = TimelineState::default();
        state.request_scroll_x(120.0);
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(400.0, 120.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    timeline_ui_readonly(ui, &mut state, &clips);
                });
            },
        );
        assert_eq!(
            state.pending_scroll_x_px, None,
            "pending request consumed by the widget apply attempt"
        );
        assert!(
            state.scroll_x_px.is_finite() && state.scroll_x_px >= 0.0,
            "captured scroll_x_px finite and >= 0, got {}",
            state.scroll_x_px
        );
    }

    // -- clip context menu (T617 pure mapping) --------------------------------

    #[test]
    fn apply_clip_context_action_maps_every_menu_item() {
        assert_eq!(ClipContextAction::ALL.len(), 5);
        assert!(ClipContextAction::ALL.iter().all(|action| !action.label().is_empty()));

        let mut outcome = TimelineOutcome::default();
        apply_clip_context_action(ClipContextAction::Delete, 3, &mut outcome);
        assert!(outcome.delete_requested);
        assert!(!outcome.ripple_delete_requested);
        assert!(!outcome.duplicate_requested);
        assert!(!outcome.split_requested);
        assert!(!outcome.freeze_requested);
        assert!(!outcome.properties_requested);

        apply_clip_context_action(ClipContextAction::Duplicate, 3, &mut outcome);
        assert!(outcome.duplicate_requested);
        apply_clip_context_action(ClipContextAction::SplitAtPlayhead, 3, &mut outcome);
        assert!(outcome.split_requested);
        apply_clip_context_action(ClipContextAction::Freeze, 3, &mut outcome);
        assert!(outcome.freeze_requested);
        apply_clip_context_action(ClipContextAction::Properties, 7, &mut outcome);
        assert!(outcome.properties_requested);
        assert_eq!(outcome.properties_clip, Some(7));
    }

    // -- editing keys: exact-modifier dispatch (T749) -------------------------

    #[test]
    fn timeline_editing_keys_exact_modifier_dispatch() {
        // (delete, d, b, cmd, alt, shift, has_selection)
        fn dispatch(
            delete: bool,
            d: bool,
            b: bool,
            cmd: bool,
            alt: bool,
            shift: bool,
            has_selection: bool,
        ) -> TimelineOutcome {
            let mut outcome = TimelineOutcome::default();
            apply_timeline_editing_key_presses(
                delete, d, b, cmd, alt, shift, has_selection, &mut outcome,
            );
            outcome
        }
        fn assert_no_request(outcome: &TimelineOutcome) {
            assert!(!outcome.delete_requested, "plain delete");
            assert!(!outcome.ripple_delete_requested, "ripple delete");
            assert!(!outcome.duplicate_requested, "duplicate");
            assert!(!outcome.split_requested, "split");
        }

        // Plain paths unchanged.
        let outcome = dispatch(true, false, false, false, false, false, true);
        assert!(outcome.delete_requested);
        assert!(!outcome.ripple_delete_requested);
        assert!(!outcome.duplicate_requested);
        assert!(!outcome.split_requested);

        let outcome = dispatch(false, true, false, true, false, false, true);
        assert!(outcome.duplicate_requested);
        assert!(!outcome.delete_requested);
        assert!(!outcome.ripple_delete_requested);
        assert!(!outcome.split_requested);

        let outcome = dispatch(false, false, true, true, false, false, true);
        assert!(outcome.split_requested);
        assert!(!outcome.delete_requested);
        assert!(!outcome.ripple_delete_requested);
        assert!(!outcome.duplicate_requested);

        // Shift+Delete is ripple delete (web `editing.rippleDelete`),
        // not plain delete.
        let outcome = dispatch(true, false, false, false, false, true, true);
        assert!(outcome.ripple_delete_requested);
        assert!(!outcome.delete_requested);
        assert!(!outcome.duplicate_requested);
        assert!(!outcome.split_requested);

        // Ctrl/Cmd/Alt+Delete (with or without Shift) is a no-op.
        for (cmd, alt, shift) in [
            (true, false, false),
            (false, true, false),
            (true, false, true),
            (false, true, true),
        ] {
            assert_no_request(&dispatch(true, false, false, cmd, alt, shift, true));
        }

        // Ctrl+Shift+D must not fall through to duplicate (web:
        // apply-default-transition); Ctrl+Alt+D and bare D likewise.
        assert_no_request(&dispatch(false, true, false, true, false, true, true));
        assert_no_request(&dispatch(false, true, false, true, true, false, true));
        assert_no_request(&dispatch(false, true, false, false, false, false, true));
        assert_no_request(&dispatch(false, true, false, false, false, true, true));

        // Ctrl+Shift+B / Ctrl+Alt+B / bare B are no-ops, not split.
        assert_no_request(&dispatch(false, false, true, true, false, true, true));
        assert_no_request(&dispatch(false, false, true, true, true, false, true));
        assert_no_request(&dispatch(false, false, true, false, false, false, true));

        // Selection gating unchanged: delete/ripple/duplicate need a
        // selection, split does not.
        assert_no_request(&dispatch(true, false, false, false, false, false, false));
        assert_no_request(&dispatch(true, false, false, false, false, true, false));
        assert_no_request(&dispatch(false, true, false, true, false, false, false));
        let outcome = dispatch(false, false, true, true, false, false, false);
        assert!(outcome.split_requested);
        assert!(!outcome.delete_requested);
        assert!(!outcome.ripple_delete_requested);
        assert!(!outcome.duplicate_requested);

        // Priority within a frame: duplicate beats split.
        let outcome = dispatch(false, true, true, true, false, false, true);
        assert!(outcome.duplicate_requested);
        assert!(!outcome.split_requested);
    }

    #[test]
    fn timeline_keys_allowed_table_hover_any_focus_and_focused_is_text_edit() {
        // (hovered, any_focused, focused_is_text_edit) -> allowed.
        // Exhaustive over the three booleans, with T2275 semantics:
        // the third argument is now the *text-edit-specific* probe
        // (`focused_widget_is_text_edit`), NOT egui's any-focus
        // `wants_keyboard_input`. So: hover alone (mouse-over, old
        // path) and any-widget (non-text) focus alone — Tab to a
        // canvas/clip/ruler/header, or a focused button elsewhere
        // with the pointer not over the canvas, T1039 widening —
        // both allow; neither hover nor focus denies; a focused
        // *text edit* always suppresses (text fields keep
        // Delete/arrows), hovered or focused. The real invariant
        // the old table missed: `any_focused` from a *timeline*
        // widget implies `focused_is_text_edit == false` (timeline
        // widgets are never text edits), which is exactly the
        // `(false, true, false) -> true` row — with the old
        // `wants_keyboard_input` argument that row was unreachable
        // because any-focus made the third boolean true.
        for (hovered, any_focused, focused_is_text_edit, expected) in [
            // Other-focus (non-text) allows, hovered or not.
            (true, true, false, true),
            (true, false, false, true),
            (false, true, false, true),
            // No focus at all (and not hovered): denied by scope.
            (false, false, false, false),
            // Text-focused blocks, hovered or focused or neither.
            (true, true, true, false),
            (true, false, true, false),
            (false, true, true, false),
            (false, false, true, false),
        ] {
            assert_eq!(
                timeline_keys_allowed(hovered, any_focused, focused_is_text_edit),
                expected,
                "hovered={hovered} any_focused={any_focused} \
                 focused_is_text_edit={focused_is_text_edit}"
            );
        }
    }

    #[test]
    fn timeline_delete_allowed_table_canvas_hovered_or_focused_only() {
        // (hovered, canvas_focused) -> delete may fire (T2275,
        // audit P1 #4). Exhaustive: canvas hovered and/or the
        // canvas itself focused allow; neither denies — in
        // particular a clip/ruler/header holding focus (which the
        // general `timeline_keys_allowed` gate accepts via
        // `any_focused`) does NOT qualify here, so the timeline
        // cannot double-fire `Delete` alongside the keyframes
        // panel while focus sits on one of its widgets.
        for (hovered, canvas_focused, expected) in [
            (true, true, true),
            (true, false, true),
            (false, true, true),
            (false, false, false),
        ] {
            assert_eq!(
                timeline_delete_allowed(hovered, canvas_focused),
                expected,
                "hovered={hovered} canvas_focused={canvas_focused}"
            );
        }
    }

    #[test]
    fn key_pressed_non_repeat_accepts_only_fresh_presses() {
        // T2275 (audit P1 #4): held-key repeats must not re-fire
        // the `N`/`B`/`Esc` toggles.
        let ev = |key: Key, pressed: bool, repeat: bool| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat,
            modifiers: egui::Modifiers::NONE,
        };
        // Fresh press counts; OS repeat and release do not.
        assert!(key_pressed_non_repeat(
            &[ev(Key::B, true, false)],
            Key::B
        ));
        assert!(!key_pressed_non_repeat(
            &[ev(Key::B, true, true)],
            Key::B
        ));
        assert!(!key_pressed_non_repeat(
            &[ev(Key::B, false, false)],
            Key::B
        ));
        // A fresh press of a *different* key does not count, and a
        // repeat mixed with other keys' fresh presses still does
        // not count for this key.
        assert!(!key_pressed_non_repeat(
            &[ev(Key::N, true, false)],
            Key::B
        ));
        assert!(!key_pressed_non_repeat(
            &[ev(Key::N, true, false), ev(Key::B, true, true)],
            Key::B
        ));
        assert!(key_pressed_non_repeat(
            &[ev(Key::B, true, true), ev(Key::B, true, false)],
            Key::B
        ));
        assert!(!key_pressed_non_repeat(&[], Key::Escape));
    }

    #[test]
    fn focused_widget_is_text_edit_blocks_only_text_focus() {
        // T2275 (audit P0 #2) poll-level regression harness,
        // mirroring `shortcuts_help`'s T2272 tests: request focus in
        // one frame, read the probe at the top of the next. egui
        // 0.29's `wants_keyboard_input` is true for *any* focused
        // widget, but the timeline gate must block only for a text
        // edit — a focused button (the stand-in for a focused
        // canvas/clip/ruler/header) must leave the keys allowed.
        use egui::{Context, RawInput};

        let ctx = Context::default();

        // Nothing focused: probe is false, no block.
        let _ = ctx.run(RawInput::default(), |ctx| {
            assert!(!ctx.wants_keyboard_input(), "harness: nothing focused");
            assert!(!focused_widget_is_text_edit(ctx));
        });

        // Focused button: any-focus is true, yet the probe is
        // false and a Tab-focused timeline keeps its keys.
        let mut button_id = None;
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.button("Activate");
                button_id = Some(response.id);
                response.request_focus();
            });
        });
        let mut focused_at_gate = None;
        let mut wants_any_focus = false;
        let mut text_focused = true;
        let _ = ctx.run(RawInput::default(), |ctx| {
            focused_at_gate = ctx.memory(|m| m.focused());
            wants_any_focus = ctx.wants_keyboard_input();
            text_focused = focused_widget_is_text_edit(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = ui.button("Activate");
            });
        });
        assert_eq!(
            focused_at_gate, button_id,
            "harness: button must hold focus at the gate"
        );
        assert!(
            wants_any_focus,
            "harness: a focused button makes egui 0.29 wants_keyboard_input true"
        );
        assert!(!text_focused, "focused button must not read as text focus");
        assert!(
            timeline_keys_allowed(false, true, text_focused),
            "other-focus (non-text) must allow the timeline keys"
        );

        // Focused text edit: the probe blocks, exactly as intended
        // (Delete/arrows keep editing the text).
        let mut text = String::from("hi");
        let mut text_id = None;
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.add(egui::TextEdit::singleline(&mut text));
                text_id = Some(response.id);
                response.request_focus();
            });
        });
        focused_at_gate = None;
        text_focused = false;
        let _ = ctx.run(RawInput::default(), |ctx| {
            focused_at_gate = ctx.memory(|m| m.focused());
            text_focused = focused_widget_is_text_edit(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = ui.add(egui::TextEdit::singleline(&mut text));
            });
        });
        assert_eq!(
            focused_at_gate, text_id,
            "harness: text edit must hold focus at the gate"
        );
        assert!(text_focused, "focused text edit must read as text focus");
        assert!(
            !timeline_keys_allowed(true, true, text_focused),
            "text focus must block the timeline keys even when hovered+focused"
        );
    }

    #[test]
    fn shift_delete_dispatch_applied_like_timeline_ui_vec_ripples_followers() {
        // No egui harness exists for `timeline_ui_vec` in this module,
        // so drive the dispatch helper, then apply its flag exactly as
        // the vec variant does (`ripple_delete_selected`).
        let mut clips = vec![
            clip(0, 0.0, 2.0),
            clip(0, 2.0, 2.0),
            clip(0, 4.0, 2.0),
            clip(1, 4.0, 2.0),
        ];
        let mut state = TimelineState {
            selected: Some(1),
            ..Default::default()
        };
        let mut outcome = TimelineOutcome::default();
        apply_timeline_editing_key_presses(
            true,
            false,
            false,
            false,
            false,
            true,
            state.selected.is_some(),
            &mut outcome,
        );
        assert!(outcome.ripple_delete_requested);
        assert!(!outcome.delete_requested);

        // Same application as `timeline_ui_vec`'s ripple branch.
        let removed_index = state.selected;
        if outcome.ripple_delete_requested && ripple_delete_selected(&mut state, &mut clips) {
            outcome.deleted_clip = removed_index;
        }
        assert_eq!(outcome.deleted_clip, Some(1));
        assert_eq!(clips.len(), 3);
        approx(clips[0].start_sec, 0.0);
        // Follower shifted left by the removed duration, gap closed.
        assert_eq!(clips[1].track, 0);
        approx(clips[1].start_sec, 2.0);
        // Other track untouched.
        assert_eq!(clips[2].track, 1);
        approx(clips[2].start_sec, 4.0);
        assert_eq!(state.selected, None);
    }

    // -- keyboard nudge: delta table + clamp + emission (T900) ----------------
    // No egui harness for `timeline_ui_readonly` in this module (T749
    // precedent), so these drive the pure helpers and apply the
    // outcome exactly as the mutating variants do.

    #[test]
    fn keyboard_nudge_delta_sec_table_exact_modifiers() {
        // (left, right, shift, alt, cmd, fps) -> delta
        fn delta(
            left: bool,
            right: bool,
            shift: bool,
            alt: bool,
            cmd: bool,
            fps: f64,
        ) -> Option<f32> {
            keyboard_nudge_delta_sec(left, right, shift, alt, cmd, fps)
        }
        fn assert_delta(actual: Option<f32>, expected: f32) {
            let actual = actual.expect("expected a nudge delta");
            approx(actual, expected);
        }

        // Plain arrows: one frame at the given fps.
        assert_delta(delta(false, true, false, false, false, 30.0), 1.0 / 30.0);
        assert_delta(delta(true, false, false, false, false, 30.0), -1.0 / 30.0);
        assert_delta(delta(false, true, false, false, false, 25.0), 1.0 / 25.0);
        assert_delta(delta(true, false, false, false, false, 24.0), -1.0 / 24.0);

        // Shift+arrows: one second regardless of fps (transport parity).
        assert_delta(delta(false, true, true, false, false, 30.0), 1.0);
        assert_delta(delta(true, false, true, false, false, 30.0), -1.0);
        assert_delta(delta(false, true, true, false, false, 25.0), 1.0);

        // Alt and/or Cmd (any Shift): no-op, never the plain/shift nudge.
        for (shift, alt, cmd) in [
            (false, true, false),
            (true, true, false),
            (false, false, true),
            (true, false, true),
            (false, true, true),
            (true, true, true),
        ] {
            assert_eq!(
                delta(false, true, shift, alt, cmd, 30.0),
                None,
                "right shift={shift} alt={alt} cmd={cmd}"
            );
            assert_eq!(
                delta(true, false, shift, alt, cmd, 30.0),
                None,
                "left shift={shift} alt={alt} cmd={cmd}"
            );
        }

        // Neither arrow, or both at once: no-op.
        assert_eq!(delta(false, false, false, false, false, 30.0), None);
        assert_eq!(delta(false, false, true, false, false, 30.0), None);
        assert_eq!(delta(true, true, false, false, false, 30.0), None);
        assert_eq!(delta(true, true, true, false, false, 30.0), None);

        // Invalid fps falls back to 30 fps for the plain (frame) row,
        // including absurd finite rates whose 1/fps would overflow or
        // underflow f32; the Shift row never reads fps.
        for bad_fps in [
            0.0,
            -24.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1e308,
            1e-300,
        ] {
            assert_delta(
                delta(false, true, false, false, false, bad_fps),
                1.0 / 30.0,
            );
        }
        assert_delta(delta(false, true, true, false, false, f64::NAN), 1.0);
    }

    #[test]
    fn nudged_start_sec_clamps_and_sanitizes_like_nudge_clip() {
        approx(nudged_start_sec(2.0, 0.5).unwrap(), 2.5);
        approx(nudged_start_sec(2.0, -3.0).unwrap(), 0.0);
        approx(nudged_start_sec(0.0, -1.0 / 30.0).unwrap(), 0.0);
        // Stored start sanitized first (non-finite/negative counts as 0).
        approx(nudged_start_sec(f32::NAN, 1.0).unwrap(), 1.0);
        approx(nudged_start_sec(-5.0, 1.0).unwrap(), 1.0);
        approx(nudged_start_sec(f32::INFINITY, 1.0).unwrap(), 1.0);

        // Non-finite delta is the ops' rejection: no move.
        for bad_delta in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(nudged_start_sec(2.0, bad_delta), None, "delta {bad_delta}");
        }

        // Overflow caps at f32::MAX instead of becoming infinite.
        assert_eq!(nudged_start_sec(f32::MAX, f32::MAX), Some(f32::MAX));

        // Equivalence with the delegated-to ops on sanitized starts:
        // the outcome helper's mirrored clamp must not drift from
        // `timeline_ops::nudge_clip`.
        for (start, delta) in [
            (0.0_f32, 1.0_f32),
            (2.0, -1.0 / 30.0),
            (2.0, -5.0),
            (10.0, 0.25),
        ] {
            let mut clips = vec![clip(0, start, 1.0)];
            assert!(crate::timeline_ops::nudge_clip(&mut clips, 0, delta));
            approx(clips[0].start_sec, nudged_start_sec(start, delta).unwrap());
        }
    }

    #[test]
    fn nudge_selected_by_keyboard_delegates_to_timeline_ops() {
        let mut clips = vec![clip(0, 1.0, 2.0), clip(0, 3.0, 2.0), clip(1, 3.0, 2.0)];
        // Moves only the selected clip.
        let mut state = TimelineState {
            selected: Some(1),
            ..Default::default()
        };
        assert!(nudge_selected_by_keyboard(&mut state, &mut clips, 0.5));
        approx(clips[0].start_sec, 1.0);
        approx(clips[1].start_sec, 3.5);
        approx(clips[2].start_sec, 3.0);

        // Clamps at zero.
        assert!(nudge_selected_by_keyboard(&mut state, &mut clips, -100.0));
        approx(clips[1].start_sec, 0.0);

        // No selection / stale selection / non-finite delta: false,
        // slice untouched.
        let before = clips.clone();
        state.selected = None;
        assert!(!nudge_selected_by_keyboard(&mut state, &mut clips, 1.0));
        state.selected = Some(99);
        assert!(!nudge_selected_by_keyboard(&mut state, &mut clips, 1.0));
        state.selected = Some(0);
        assert!(!nudge_selected_by_keyboard(&mut state, &mut clips, f32::INFINITY));
        assert_eq!(clips, before);

        // Zero delta on a valid index is the ops' true no-op (contrast
        // the widget emission helper, which emits nothing for zero).
        assert!(nudge_selected_by_keyboard(&mut state, &mut clips, 0.0));
        assert_eq!(clips, before);
    }

    #[test]
    fn keyboard_nudge_emission_sets_preview_and_moved_together() {
        let clips = vec![clip(0, 1.0, 2.0), clip(0, 3.0, 2.0), clip(1, 3.0, 2.0)];
        // Delta via the pure dispatch (plain Right at 30 fps), applied
        // to the immutable slice exactly as the widget key section does.
        let mut state = TimelineState {
            selected: Some(1),
            ..Default::default()
        };
        let delta = keyboard_nudge_delta_sec(false, true, false, false, false, 30.0).unwrap();
        let mut outcome = TimelineOutcome::default();
        let mv = apply_keyboard_nudge_to_outcome(state.selected, &clips, delta, &mut outcome)
            .expect("selected clip nudges");
        assert_eq!(mv.clip_index, 1);
        approx(mv.start_sec, 3.0 + 1.0 / 30.0);
        // Discrete nudge: preview and final carry the same value in the
        // same frame, so preview-only readonly callers and moved_clip
        // (undo) callers both see it.
        assert_eq!(outcome.preview_move, Some(mv));
        assert_eq!(outcome.moved_clip, Some(mv));
        // The readonly slice itself is untouched.
        approx(clips[1].start_sec, 3.0);

        // Applying the outcome as `timeline_ui`/`timeline_ui_vec` do
        // (`apply_move_and_trim`) moves the clip exactly once (both
        // fields idempotent) and matches the `&mut` helper's result.
        let mut applied = clips.clone();
        apply_move_and_trim(&mut applied, &outcome);
        approx(applied[1].start_sec, mv.start_sec);
        approx(applied[0].start_sec, 1.0);
        approx(applied[2].start_sec, 3.0);
        let mut direct = clips.clone();
        assert!(nudge_selected_by_keyboard(&mut state, &mut direct, delta));
        assert_eq!(applied, direct);

        // Shift+Left clamps at zero and still reports (drag-release
        // back at the origin reports too).
        let mut outcome = TimelineOutcome::default();
        let delta = keyboard_nudge_delta_sec(true, false, true, false, false, 30.0).unwrap();
        let mv = apply_keyboard_nudge_to_outcome(Some(0), &clips, delta, &mut outcome).unwrap();
        approx(mv.start_sec, 0.0);
        assert_eq!(outcome.preview_move, outcome.moved_clip);

        // No selection, stale selection, non-finite and zero deltas
        // emit nothing and leave the outcome untouched.
        for (selected, bad_delta) in [
            (None, 1.0),
            (Some(99), 1.0),
            (Some(1), f32::NAN),
            (Some(1), f32::INFINITY),
            (Some(1), 0.0),
        ] {
            let mut outcome = TimelineOutcome::default();
            assert_eq!(
                apply_keyboard_nudge_to_outcome(selected, &clips, bad_delta, &mut outcome),
                None,
                "selected={selected:?} delta={bad_delta}"
            );
            assert_eq!(outcome, TimelineOutcome::default());
        }
    }

    // -- Alt nudge + selection cycling + snap toggle (T1044; temporal T1067) ----
    // Same no-egui-harness precedent as T749/T900 above: drive the pure
    // helpers and apply the results exactly as the widget key section does.

    #[test]
    fn keyboard_alt_nudge_delta_sec_table_exact_modifiers() {
        // (left, right, shift, alt, cmd, fps) -> delta
        fn delta(
            left: bool,
            right: bool,
            shift: bool,
            alt: bool,
            cmd: bool,
            fps: f64,
        ) -> Option<f32> {
            keyboard_alt_nudge_delta_sec(left, right, shift, alt, cmd, fps)
        }
        fn assert_delta(actual: Option<f32>, expected: f32) {
            let actual = actual.expect("expected an alt-nudge delta");
            approx(actual, expected);
        }

        // Alt+arrows: one frame at the given fps.
        assert_delta(delta(false, true, false, true, false, 30.0), 1.0 / 30.0);
        assert_delta(delta(true, false, false, true, false, 30.0), -1.0 / 30.0);
        assert_delta(delta(false, true, false, true, false, 25.0), 1.0 / 25.0);
        assert_delta(delta(true, false, false, true, false, 24.0), -1.0 / 24.0);

        // Alt+Shift+arrows: one second regardless of fps (T900 Shift parity).
        assert_delta(delta(false, true, true, true, false, 30.0), 1.0);
        assert_delta(delta(true, false, true, true, false, 30.0), -1.0);
        assert_delta(delta(false, true, true, true, false, 25.0), 1.0);

        // No Alt: never this path (the widget falls back to the T900 rows).
        for shift in [false, true] {
            assert_eq!(
                delta(false, true, shift, false, false, 30.0),
                None,
                "right shift={shift}"
            );
            assert_eq!(
                delta(true, false, shift, false, false, 30.0),
                None,
                "left shift={shift}"
            );
        }

        // Alt+Cmd (caller-collapsed ctrl/command/mac_cmd), any Shift: no-op.
        for shift in [false, true] {
            assert_eq!(
                delta(false, true, shift, true, true, 30.0),
                None,
                "right shift={shift}"
            );
            assert_eq!(
                delta(true, false, shift, true, true, 30.0),
                None,
                "left shift={shift}"
            );
        }

        // Neither arrow, or both at once: no-op.
        assert_eq!(delta(false, false, false, true, false, 30.0), None);
        assert_eq!(delta(false, false, true, true, false, 30.0), None);
        assert_eq!(delta(true, true, false, true, false, 30.0), None);
        assert_eq!(delta(true, true, true, true, false, 30.0), None);

        // Invalid fps falls back to 30 fps on the frame row; the Shift
        // row never reads fps (same rule as the T900 helper).
        for bad_fps in [
            0.0,
            -24.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1e308,
            1e-300,
        ] {
            assert_delta(delta(false, true, false, true, false, bad_fps), 1.0 / 30.0);
        }
        assert_delta(delta(false, true, true, true, false, f64::NAN), 1.0);

        // Precedence vs the T900 helper: exactly one path answers a
        // nudge chord, so the widget's Alt-first order can never
        // double-nudge; Alt+Cmd is answered by neither.
        for (left, right, shift, alt, cmd) in [
            (false, true, false, true, false),
            (true, false, false, true, false),
            (false, true, true, true, false),
            (true, false, true, true, false),
            (false, true, false, false, false),
            (true, false, false, false, false),
            (false, true, true, false, false),
            (true, false, true, false, false),
        ] {
            let alt_delta = keyboard_alt_nudge_delta_sec(left, right, shift, alt, cmd, 30.0);
            let plain_delta = keyboard_nudge_delta_sec(left, right, shift, alt, cmd, 30.0);
            assert!(
                alt_delta.is_some() != plain_delta.is_some(),
                "left={left} right={right} shift={shift} alt={alt} cmd={cmd}"
            );
        }
        assert_eq!(keyboard_alt_nudge_delta_sec(false, true, false, true, true, 30.0), None);
        assert_eq!(keyboard_nudge_delta_sec(false, true, false, true, true, 30.0), None);
    }

    #[test]
    fn keyboard_alt_nudge_emission_sets_preview_and_moved_together() {
        let clips = vec![clip(0, 1.0, 2.0), clip(0, 3.0, 2.0)];

        // Alt+Right at 30 fps, applied exactly as the widget key section
        // does (delta -> apply_keyboard_nudge_to_outcome, Pattern A).
        let delta =
            keyboard_alt_nudge_delta_sec(false, true, false, true, false, 30.0).unwrap();
        let mut outcome = TimelineOutcome::default();
        let mv = apply_keyboard_nudge_to_outcome(Some(1), &clips, delta, &mut outcome)
            .expect("selected clip nudges");
        assert_eq!(mv.clip_index, 1);
        approx(mv.start_sec, 3.0 + 1.0 / 30.0);
        assert_eq!(outcome.preview_move, Some(mv));
        assert_eq!(outcome.moved_clip, Some(mv));
        // The readonly slice itself is untouched.
        approx(clips[1].start_sec, 3.0);

        // Alt+Shift+Left by one second, clamped at the origin.
        let delta =
            keyboard_alt_nudge_delta_sec(true, false, true, true, false, 30.0).unwrap();
        let mut outcome = TimelineOutcome::default();
        let mv = apply_keyboard_nudge_to_outcome(Some(0), &clips, delta, &mut outcome).unwrap();
        approx(mv.start_sec, 0.0);
        assert_eq!(outcome.preview_move, outcome.moved_clip);
    }

    #[test]
    fn cycled_selection_clamps_no_wrap_and_none_starts() {
        // (selected, clip_count, next) -> target
        let cases: [(Option<usize>, usize, bool, Option<usize>); 18] = [
            (None, 3, true, Some(0)),       // from None: ] -> first
            (None, 3, false, Some(2)),      // from None: [ -> last
            (Some(0), 3, true, Some(1)),
            (Some(0), 3, false, Some(0)),   // clamp at first, no wrap
            (Some(1), 3, true, Some(2)),
            (Some(1), 3, false, Some(0)),
            (Some(2), 3, true, Some(2)),    // clamp at last, no wrap
            (Some(2), 3, false, Some(1)),
            (None, 1, true, Some(0)),
            (None, 1, false, Some(0)),
            (Some(0), 1, true, Some(0)),
            (Some(0), 1, false, Some(0)),
            (None, 0, true, None),          // empty timeline: nothing
            (None, 0, false, None),
            (Some(0), 0, true, None),
            // Stale selection reads as no selection (the widget prunes
            // it at frame start; the pure helper defines it the same).
            (Some(99), 3, true, Some(0)),
            (Some(99), 3, false, Some(2)),
            (Some(99), 0, true, None),
        ];
        for (selected, clip_count, next, expected) in cases {
            assert_eq!(
                cycled_selection(selected, clip_count, next),
                expected,
                "selected={selected:?} clip_count={clip_count} next={next}"
            );
        }
    }

    #[test]
    fn keyboard_selection_cycle_target_exact_modifiers_and_applies() {
        fn target(
            bracket_left: bool,
            bracket_right: bool,
            shift: bool,
            alt: bool,
            cmd: bool,
            selected: Option<usize>,
            clip_count: usize,
        ) -> Option<usize> {
            keyboard_selection_cycle_target(
                bracket_left, bracket_right, shift, alt, cmd, selected, clip_count,
            )
        }

        // Plain brackets cycle by index (clamp, no wrap; None starts
        // below in the apply half too).
        assert_eq!(target(false, true, false, false, false, Some(0), 3), Some(1));
        assert_eq!(target(true, false, false, false, false, Some(1), 3), Some(0));
        assert_eq!(target(false, true, false, false, false, None, 3), Some(0));
        assert_eq!(target(true, false, false, false, false, None, 3), Some(2));
        // Boundary targets are Some(selected) unchanged (assigning them
        // via `select_clip` leaves `selection_changed` false, below).
        assert_eq!(target(false, true, false, false, false, Some(2), 3), Some(2));
        assert_eq!(target(true, false, false, false, false, Some(0), 3), Some(0));

        // No bracket, both brackets, or an empty timeline: no target.
        assert_eq!(target(false, false, false, false, false, Some(1), 3), None);
        assert_eq!(target(true, true, false, false, false, Some(1), 3), None);
        assert_eq!(target(false, true, false, false, false, Some(1), 0), None);

        // Any modifier (Shift/Alt/Cmd-collapsed) is a no-op: exact
        // modifiers, T749 rule — no fall-through to the plain cycle.
        for (shift, alt, cmd) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
            (true, true, true),
        ] {
            assert_eq!(
                keyboard_selection_cycle_target(false, true, shift, alt, cmd, Some(1), 3),
                None,
                "] shift={shift} alt={alt} cmd={cmd}"
            );
            assert_eq!(
                keyboard_selection_cycle_target(true, false, shift, alt, cmd, Some(1), 3),
                None,
                "[ shift={shift} alt={alt} cmd={cmd}"
            );
        }

        // Apply exactly as the widget key section does: write the
        // target into `state.selected` via `select_clip` (mirroring
        // click-select), then derive the changed flag the way the
        // readonly frame end does (`outcome.selected` vs the
        // frame-start selection). T1067: the widget now dispatches
        // through the temporal helper, so this apply half does too;
        // the fixture's starts (0s, 2s, 2s) are sorted, so temporal
        // and slice order coincide and the expectations below are
        // unchanged — the unsorted divergence is pinned by
        // `cycled_selection_temporal_*` below.
        let clips = vec![clip(0, 0.0, 2.0), clip(0, 2.0, 2.0), clip(1, 2.0, 2.0)];
        let mut state = TimelineState::default();
        let apply_cycle = |st: &mut TimelineState, left: bool, right: bool| -> bool {
            let previous = st.selected;
            if let Some(target) = keyboard_selection_cycle_target_temporal(
                left, right, false, false, false, st.selected, &clips,
            ) {
                st.select_clip(&clips, target);
            }
            st.selected != previous
        };
        assert!(apply_cycle(&mut state, false, true)); // None -> first (])
        assert_eq!(state.selected, Some(0));
        assert!(apply_cycle(&mut state, false, true)); // first -> second (])
        assert_eq!(state.selected, Some(1));
        assert!(apply_cycle(&mut state, true, false)); // second -> first ([)
        assert_eq!(state.selected, Some(0));
        assert!(!apply_cycle(&mut state, true, false)); // clamp at first: unchanged
        assert_eq!(state.selected, Some(0));
    }

    #[test]
    fn selection_temporal_index_ranks_by_start_then_slice_index() {
        // Slice order is deliberately unsorted: slice is [10s, 0s, 5s],
        // temporal order is [1 (0s), 2 (5s), 0 (10s)].
        let clips = vec![clip(0, 10.0, 2.0), clip(0, 0.0, 2.0), clip(0, 5.0, 2.0)];
        assert_eq!(selection_temporal_index(&clips, Some(1)), Some(0));
        assert_eq!(selection_temporal_index(&clips, Some(2)), Some(1));
        assert_eq!(selection_temporal_index(&clips, Some(0)), Some(2));
        // No selection, a stale selection, and an empty timeline have
        // no temporal rank.
        assert_eq!(selection_temporal_index(&clips, None), None);
        assert_eq!(selection_temporal_index(&clips, Some(99)), None);
        assert_eq!(selection_temporal_index(&[], Some(0)), None);
        assert_eq!(
            selection_temporal_index(&[clip(0, 3.0, 1.0)], Some(0)),
            Some(0)
        );

        // Equal starts tie-break on slice index: temporal order is
        // [1 (0s), 0 (5s), 2 (5s)].
        let tied = vec![clip(0, 5.0, 2.0), clip(1, 0.0, 2.0), clip(0, 5.0, 2.0)];
        assert_eq!(selection_temporal_index(&tied, Some(1)), Some(0));
        assert_eq!(selection_temporal_index(&tied, Some(0)), Some(1));
        assert_eq!(selection_temporal_index(&tied, Some(2)), Some(2));
    }

    #[test]
    fn cycled_selection_temporal_clamps_no_wrap_and_diverges_from_slice() {
        // Unsorted slice: [10s idx0, 0s idx1, 5s idx2]; temporal
        // order [1, 2, 0]. Several rows diverge from the slice-index
        // variant (`cycled_selection`), pinned explicitly below.
        let clips = vec![clip(0, 10.0, 2.0), clip(0, 0.0, 2.0), clip(0, 5.0, 2.0)];
        // (selected, next) -> target slice index
        let cases: [(Option<usize>, bool, Option<usize>); 10] = [
            (None, true, Some(1)),     // ] from none: temporally first (slice: 0)
            (None, false, Some(0)),    // [ from none: temporally last (slice: 2)
            (Some(1), true, Some(2)),  // temporal first -> middle
            (Some(1), false, Some(1)), // clamp at temporal first (slice prev: 0)
            (Some(2), true, Some(0)),  // temporal middle -> last (slice next: clamp 2)
            (Some(2), false, Some(1)),
            (Some(0), true, Some(0)),  // clamp at temporal last, no wrap (slice: 2)
            (Some(0), false, Some(2)), // temporal last -> middle (slice prev: clamp 0)
            (Some(99), true, Some(1)), // stale reads as no selection
            (Some(99), false, Some(0)),
        ];
        for (selected, next, expected) in cases {
            assert_eq!(
                cycled_selection_temporal(&clips, selected, next),
                expected,
                "selected={selected:?} next={next}"
            );
        }
        // Divergence from slice-index cycling on the same unsorted slice.
        assert_ne!(
            cycled_selection_temporal(&clips, Some(2), true),
            cycled_selection(Some(2), clips.len(), true)
        );
        assert_ne!(
            cycled_selection_temporal(&clips, Some(1), false),
            cycled_selection(Some(1), clips.len(), false)
        );
        assert_ne!(
            cycled_selection_temporal(&clips, None, true),
            cycled_selection(None, clips.len(), true)
        );

        // Empty timeline and single clip: no target / always that clip.
        assert_eq!(cycled_selection_temporal(&[], None, true), None);
        assert_eq!(cycled_selection_temporal(&[], Some(0), false), None);
        let single = [clip(0, 3.0, 1.0)];
        assert_eq!(cycled_selection_temporal(&single, None, true), Some(0));
        assert_eq!(cycled_selection_temporal(&single, Some(0), true), Some(0));
        assert_eq!(cycled_selection_temporal(&single, Some(0), false), Some(0));

        // Equal starts step in slice-index order within the tie:
        // temporal [1 (0s), 0 (5s), 2 (5s)].
        let tied = vec![clip(0, 5.0, 2.0), clip(1, 0.0, 2.0), clip(0, 5.0, 2.0)];
        assert_eq!(cycled_selection_temporal(&tied, Some(0), true), Some(2));
        assert_eq!(cycled_selection_temporal(&tied, Some(2), false), Some(0));
        assert_eq!(cycled_selection_temporal(&tied, Some(2), true), Some(2));
    }

    #[test]
    fn keyboard_selection_cycle_target_temporal_exact_modifiers_and_applies() {
        // Unsorted slice again: temporal order [1 (0s), 2 (5s), 0 (10s)].
        let clips = vec![clip(0, 10.0, 2.0), clip(0, 0.0, 2.0), clip(0, 5.0, 2.0)];

        // Plain brackets cycle temporally (clamp, no wrap; None
        // starts at the temporally first/last clip).
        assert_eq!(
            keyboard_selection_cycle_target_temporal(
                false, true, false, false, false, None, &clips
            ),
            Some(1)
        );
        assert_eq!(
            keyboard_selection_cycle_target_temporal(
                true, false, false, false, false, None, &clips
            ),
            Some(0)
        );
        assert_eq!(
            keyboard_selection_cycle_target_temporal(
                false, true, false, false, false, Some(2), &clips
            ),
            Some(0)
        );
        assert_eq!(
            keyboard_selection_cycle_target_temporal(
                true, false, false, false, false, Some(1), &clips
            ),
            Some(1)
        );
        assert_eq!(
            keyboard_selection_cycle_target_temporal(
                false, true, false, false, false, Some(0), &clips
            ),
            Some(0)
        );

        // No bracket, both brackets, or an empty timeline: no target.
        assert_eq!(
            keyboard_selection_cycle_target_temporal(
                false, false, false, false, false, Some(1), &clips
            ),
            None
        );
        assert_eq!(
            keyboard_selection_cycle_target_temporal(
                true, true, false, false, false, Some(1), &clips
            ),
            None
        );
        assert_eq!(
            keyboard_selection_cycle_target_temporal(
                false, true, false, false, false, Some(1), &[]
            ),
            None
        );

        // Any modifier (Shift/Alt/Cmd-collapsed) is a no-op: exact
        // modifiers, T749 rule — no fall-through to the plain cycle.
        for (shift, alt, cmd) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
            (true, true, true),
        ] {
            assert_eq!(
                keyboard_selection_cycle_target_temporal(
                    false, true, shift, alt, cmd, Some(2), &clips
                ),
                None,
                "] shift={shift} alt={alt} cmd={cmd}"
            );
            assert_eq!(
                keyboard_selection_cycle_target_temporal(
                    true, false, shift, alt, cmd, Some(2), &clips
                ),
                None,
                "[ shift={shift} alt={alt} cmd={cmd}"
            );
        }

        // Apply exactly as the widget key section does (temporal
        // dispatch + `select_clip`, mirroring click-select): walk
        // None -> 1 -> 2 -> 0 on `]`, clamp at the temporally last
        // clip, then step back to 2 on `[`.
        let mut state = TimelineState::default();
        let apply_cycle = |st: &mut TimelineState, left: bool, right: bool| -> bool {
            let previous = st.selected;
            if let Some(target) = keyboard_selection_cycle_target_temporal(
                left, right, false, false, false, st.selected, &clips,
            ) {
                st.select_clip(&clips, target);
            }
            st.selected != previous
        };
        assert!(apply_cycle(&mut state, false, true)); // None -> temporal first (])
        assert_eq!(state.selected, Some(1));
        assert!(apply_cycle(&mut state, false, true)); // temporal first -> middle (])
        assert_eq!(state.selected, Some(2));
        assert!(apply_cycle(&mut state, false, true)); // middle -> temporal last (])
        assert_eq!(state.selected, Some(0));
        assert!(!apply_cycle(&mut state, false, true)); // clamp at temporal last
        assert_eq!(state.selected, Some(0));
        assert!(apply_cycle(&mut state, true, false)); // temporal last -> middle ([)
        assert_eq!(state.selected, Some(2));
    }

    #[test]
    fn snap_toggle_requested_plain_n_only_and_flips_snap_enabled() {
        // Plain N only; `Shift+N` (reserved roll mode) and every other
        // modified chord are no-ops (exact modifiers).
        assert!(snap_toggle_requested(true, false, false, false));
        assert!(!snap_toggle_requested(false, false, false, false));
        for (shift, alt, cmd) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
            (true, true, true),
        ] {
            assert!(
                !snap_toggle_requested(true, shift, alt, cmd),
                "shift={shift} alt={alt} cmd={cmd}"
            );
        }

        // Apply exactly as the widget key section does: flip
        // `snap_enabled` (default on), which zero/non-zeroes the drag
        // snap threshold.
        let mut state = TimelineState::default();
        assert!(state.snap_enabled);
        assert!(snap_toggle_requested(true, false, false, false));
        state.snap_enabled = !state.snap_enabled;
        assert!(!state.snap_enabled);
        approx(state.snap_threshold_sec(80.0), 0.0);
        state.snap_enabled = !state.snap_enabled;
        assert!(state.snap_enabled);
        assert!(state.snap_threshold_sec(80.0) > 0.0);
    }

    // -- blade tool keys (MIGRATION 3.4.3) -----------------------------------

    #[test]
    fn timeline_tool_defaults_to_select_and_toggles() {
        assert_eq!(TimelineTool::default(), TimelineTool::Select);
        assert_eq!(TimelineState::default().tool, TimelineTool::Select);
        assert_eq!(TimelineState::new().tool, TimelineTool::Select);
        assert!(!TimelineTool::Select.is_blade());
        assert!(TimelineTool::Blade.is_blade());
        assert_eq!(TimelineTool::Select.toggled(), TimelineTool::Blade);
        assert_eq!(TimelineTool::Blade.toggled(), TimelineTool::Select);
        assert_eq!(
            TimelineTool::Select.toggled().toggled(),
            TimelineTool::Select
        );
        assert_ne!(TimelineTool::Select.label(), TimelineTool::Blade.label());
        // A fresh outcome asks for no blade cut.
        assert_eq!(TimelineOutcome::default().blade_split_requested, None);
    }

    #[test]
    fn header_button_style_distinguishes_tools_from_toggles() {
        // T2695/T2632 N6 style table: tool radio pressed keeps the
        // filled accent; an on toggle never does (accent text +
        // underline, soft fill only on hover).
        let cases = [
            (
                HeaderButtonKind::ToolRadio,
                true,
                HeaderButtonStyle {
                    kind: HeaderButtonKind::ToolRadio,
                    pressed: true,
                    fill: HeaderButtonFill::Accent,
                    text: HeaderButtonText::OnAccent,
                    indicator: HeaderButtonIndicator::None,
                    hover_fill: HeaderButtonFill::Accent,
                },
            ),
            (
                HeaderButtonKind::ToolRadio,
                false,
                HeaderButtonStyle {
                    kind: HeaderButtonKind::ToolRadio,
                    pressed: false,
                    fill: HeaderButtonFill::None,
                    text: HeaderButtonText::Default,
                    indicator: HeaderButtonIndicator::None,
                    hover_fill: HeaderButtonFill::SoftAccent,
                },
            ),
            (
                HeaderButtonKind::Toggle,
                true,
                HeaderButtonStyle {
                    kind: HeaderButtonKind::Toggle,
                    pressed: true,
                    fill: HeaderButtonFill::None,
                    text: HeaderButtonText::Accent,
                    indicator: HeaderButtonIndicator::Underline,
                    hover_fill: HeaderButtonFill::SoftAccent,
                },
            ),
            (
                HeaderButtonKind::Toggle,
                false,
                HeaderButtonStyle {
                    kind: HeaderButtonKind::Toggle,
                    pressed: false,
                    fill: HeaderButtonFill::None,
                    text: HeaderButtonText::Default,
                    indicator: HeaderButtonIndicator::None,
                    hover_fill: HeaderButtonFill::SoftAccent,
                },
            ),
        ];
        for (kind, pressed, expected) in cases {
            assert_eq!(
                header_button_style(kind, pressed),
                expected,
                "{kind:?} pressed={pressed}"
            );
            assert_eq!(expected.kind, kind);
            assert_eq!(expected.pressed, pressed);
        }

        // The gui-30 failure mode: pressed tool and on toggles must
        // not share a descriptor (no three identical blue states).
        let tool_on = header_button_style(HeaderButtonKind::ToolRadio, true);
        let toggle_on = header_button_style(HeaderButtonKind::Toggle, true);
        assert_ne!(tool_on, toggle_on);
        assert_ne!(tool_on.fill, toggle_on.fill);
        assert_eq!(toggle_on.fill, HeaderButtonFill::None);
        assert_eq!(toggle_on.text, HeaderButtonText::Accent);
        assert_eq!(toggle_on.indicator, HeaderButtonIndicator::Underline);
        assert_eq!(toggle_on.hover_fill, HeaderButtonFill::SoftAccent);
        assert!(HEADER_TOGGLE_INDICATOR_THICKNESS_PX > 0.0);

        // Tool wrapper: exactly one radio pressed per current tool.
        for tool in [TimelineTool::Select, TimelineTool::Blade] {
            let select = tool_header_button_style(tool, TimelineTool::Select);
            let blade = tool_header_button_style(tool, TimelineTool::Blade);
            assert_ne!(select.pressed, blade.pressed, "{tool:?}");
            assert_eq!(select.kind, HeaderButtonKind::ToolRadio);
            assert_eq!(
                select,
                header_button_style(HeaderButtonKind::ToolRadio, select.pressed)
            );
            assert_eq!(
                blade,
                header_button_style(HeaderButtonKind::ToolRadio, blade.pressed)
            );
        }
        assert_eq!(
            tool_header_button_style(TimelineTool::Blade, TimelineTool::Blade),
            tool_on
        );

        // Toggle wrapper maps straight onto the toggle rows.
        assert_eq!(toggle_header_button_style(true), toggle_on);
        assert_eq!(
            toggle_header_button_style(false),
            header_button_style(HeaderButtonKind::Toggle, false)
        );

        // Default state (the gui-30 shot: Select + Snap + Linked):
        // the tool is accent-filled, both toggles are underline-only.
        let state = TimelineState::default();
        assert_eq!(
            tool_header_button_style(state.tool, TimelineTool::Select),
            tool_on
        );
        for on in [state.snap_enabled, state.linked_selection] {
            let style = toggle_header_button_style(on);
            assert_eq!(style, toggle_on, "default toggles are on");
            assert_ne!(style.fill, HeaderButtonFill::Accent);
        }
    }

    #[test]
    fn blade_and_escape_tool_keys_exact_modifiers() {
        // Plain B toggles both ways; no B leaves the tool unchanged.
        assert_eq!(
            tool_after_blade_key(TimelineTool::Select, true, false, false, false),
            TimelineTool::Blade
        );
        assert_eq!(
            tool_after_blade_key(TimelineTool::Blade, true, false, false, false),
            TimelineTool::Select
        );
        assert_eq!(
            tool_after_blade_key(TimelineTool::Blade, false, false, false, false),
            TimelineTool::Blade
        );
        assert!(blade_toggle_requested(true, false, false, false));
        assert!(!blade_toggle_requested(false, false, false, false));
        // Any modifier is a no-op: in particular Cmd+B (split at the
        // playhead, see `apply_timeline_editing_key_presses`) and
        // Shift+B/Alt+B never toggle.
        for (shift, alt, cmd) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
            (true, true, true),
        ] {
            assert!(
                !blade_toggle_requested(true, shift, alt, cmd),
                "shift={shift} alt={alt} cmd={cmd}"
            );
            assert_eq!(
                tool_after_blade_key(TimelineTool::Select, true, shift, alt, cmd),
                TimelineTool::Select,
                "shift={shift} alt={alt} cmd={cmd}"
            );
            assert_eq!(
                tool_after_blade_key(TimelineTool::Blade, true, shift, alt, cmd),
                TimelineTool::Blade,
                "shift={shift} alt={alt} cmd={cmd}"
            );
        }

        // Plain Esc returns Blade (and Select) to Select; no Esc or a
        // modified Esc leaves the tool unchanged.
        assert_eq!(
            tool_after_escape_key(TimelineTool::Blade, true, false, false, false),
            TimelineTool::Select
        );
        assert_eq!(
            tool_after_escape_key(TimelineTool::Select, true, false, false, false),
            TimelineTool::Select
        );
        assert_eq!(
            tool_after_escape_key(TimelineTool::Blade, false, false, false, false),
            TimelineTool::Blade
        );
        assert!(select_tool_requested(true, false, false, false));
        assert!(!select_tool_requested(false, false, false, false));
        for (shift, alt, cmd) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
            (true, true, true),
        ] {
            assert!(
                !select_tool_requested(true, shift, alt, cmd),
                "shift={shift} alt={alt} cmd={cmd}"
            );
            assert_eq!(
                tool_after_escape_key(TimelineTool::Blade, true, shift, alt, cmd),
                TimelineTool::Blade,
                "shift={shift} alt={alt} cmd={cmd}"
            );
        }

        // Apply exactly as the widget key section does (blade key,
        // then escape key, on `state.tool`): plain B enters Blade,
        // plain B again leaves it, Esc from Blade returns to Select,
        // and B+Esc in one frame ends at Select (cancel wins).
        let mut state = TimelineState::default();
        state.tool = tool_after_blade_key(state.tool, true, false, false, false);
        assert_eq!(state.tool, TimelineTool::Blade);
        state.tool = tool_after_blade_key(state.tool, true, false, false, false);
        assert_eq!(state.tool, TimelineTool::Select);
        state.tool = tool_after_blade_key(state.tool, true, false, false, false);
        state.tool = tool_after_escape_key(state.tool, true, false, false, false);
        assert_eq!(state.tool, TimelineTool::Select);
        state.tool = tool_after_blade_key(state.tool, true, false, false, false);
        state.tool = tool_after_blade_key(state.tool, true, false, false, false);
        state.tool = tool_after_escape_key(state.tool, true, false, false, false);
        assert_eq!(state.tool, TimelineTool::Select);
    }

    // -- ripple trim ------------------------------------------------------------

    #[test]
    fn ripple_trim_clip_shorten_and_lengthen_shift_same_track_followers() {
        let base = || {
            vec![
                clip(0, 0.0, 4.0),
                clip(0, 4.0, 2.0),
                clip(0, 6.0, 2.0),
                clip(1, 4.0, 2.0),
            ]
        };
        // Shorten 4s -> 2s: same-track followers (including the adjacent
        // one starting exactly at the old end) shift left by 2s; the
        // other track is untouched.
        let mut clips = base();
        assert!(ripple_trim_clip(&mut clips, 0, 2.0));
        approx(clips[0].duration_sec, 2.0);
        approx(clips[1].start_sec, 2.0);
        approx(clips[2].start_sec, 4.0);
        approx(clips[3].start_sec, 4.0);
        approx(clips[3].duration_sec, 2.0);
        // Contiguity is preserved on the trimmed track.
        approx(clips[1].end_sec(), clips[2].start_sec);

        // Lengthen 4s -> 6s: followers shift right by 2s.
        let mut clips = base();
        assert!(ripple_trim_clip(&mut clips, 0, 6.0));
        approx(clips[0].duration_sec, 6.0);
        approx(clips[1].start_sec, 6.0);
        approx(clips[2].start_sec, 8.0);
        approx(clips[3].start_sec, 4.0);

        // Same duration applies and shifts nothing.
        let mut clips = base();
        let before = clips.clone();
        assert!(ripple_trim_clip(&mut clips, 0, 4.0));
        assert_eq!(clips, before);

        // A same-track clip overlapping the trimmed span (starting
        // before its old end) does not shift.
        let mut overlapping = vec![clip(0, 0.0, 4.0), clip(0, 2.0, 2.0), clip(0, 4.0, 2.0)];
        assert!(ripple_trim_clip(&mut overlapping, 0, 2.0));
        approx(overlapping[1].start_sec, 2.0);
        approx(overlapping[2].start_sec, 2.0);
    }

    #[test]
    fn ripple_trim_clip_rejects_bad_index_and_invalid_duration() {
        let base = vec![clip(0, 0.0, 4.0), clip(0, 4.0, 2.0)];
        let mut clips = base.clone();
        assert!(!ripple_trim_clip(&mut clips, 99, 2.0));
        assert_eq!(clips, base);
        for bad_duration in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let mut clips = base.clone();
            assert!(
                !ripple_trim_clip(&mut clips, 0, bad_duration),
                "duration {bad_duration}"
            );
            assert_eq!(clips, base, "duration {bad_duration}");
        }
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!ripple_trim_clip(&mut empty, 0, 2.0));
        assert!(empty.is_empty());
    }

    #[test]
    fn ripple_trim_clip_accepts_a_slice() {
        // The signature takes `&mut [TimelineClip]`, so an array (like a
        // `&mut Vec` at the other call sites, via coercion) works.
        let mut clips = [clip(0, 0.0, 4.0), clip(0, 4.0, 2.0)];
        assert!(ripple_trim_clip(&mut clips, 0, 2.0));
        approx(clips[0].duration_sec, 2.0);
        approx(clips[1].start_sec, 2.0);
    }

    // -- vertical (cross-track) moves (T1740) ----------------------------

    #[test]
    fn track_at_y_row_boundaries_and_gaps() {
        // Rows at [60, 96), [100, 136), [140, 176) with 4pt gaps at
        // [96, 100) and [136, 140): a gap pixel already belongs to the
        // next row, a row bottom is exclusive, a row top inclusive.
        let heights = [TRACK_HEIGHT; 3];
        assert_eq!(track_at_y(0.0, &heights, 60.0), None);
        assert_eq!(track_at_y(59.9, &heights, 60.0), None);
        assert_eq!(track_at_y(60.0, &heights, 60.0), Some(0));
        assert_eq!(track_at_y(95.9, &heights, 60.0), Some(0));
        assert_eq!(track_at_y(96.0, &heights, 60.0), Some(1));
        assert_eq!(track_at_y(99.9, &heights, 60.0), Some(1));
        assert_eq!(track_at_y(100.0, &heights, 60.0), Some(1));
        assert_eq!(track_at_y(135.9, &heights, 60.0), Some(1));
        assert_eq!(track_at_y(136.0, &heights, 60.0), Some(2));
        assert_eq!(track_at_y(139.9, &heights, 60.0), Some(2));
        assert_eq!(track_at_y(140.0, &heights, 60.0), Some(2));
        assert_eq!(track_at_y(175.9, &heights, 60.0), Some(2));
        // At/below the last row's bottom (trailing gap included): None.
        assert_eq!(track_at_y(176.0, &heights, 60.0), None);
        assert_eq!(track_at_y(10_000.0, &heights, 60.0), None);
    }

    #[test]
    fn track_at_y_variable_and_invalid_heights() {
        // Variable heights: rows [0, 10), [14, 34).
        let heights = [10.0, 20.0];
        assert_eq!(track_at_y(0.0, &heights, 0.0), Some(0));
        assert_eq!(track_at_y(9.9, &heights, 0.0), Some(0));
        assert_eq!(track_at_y(10.0, &heights, 0.0), Some(1));
        assert_eq!(track_at_y(13.9, &heights, 0.0), Some(1));
        assert_eq!(track_at_y(33.9, &heights, 0.0), Some(1));
        assert_eq!(track_at_y(34.0, &heights, 0.0), None);
        // A non-finite/non-positive height falls back to TRACK_HEIGHT
        // instead of shifting the following rows' hit areas.
        for bad in [f32::NAN, f32::INFINITY, 0.0, -1.0] {
            let heights = [bad, TRACK_HEIGHT];
            assert_eq!(track_at_y(1.0, &heights, 0.0), Some(0), "height {bad}");
            assert_eq!(track_at_y(37.0, &heights, 0.0), Some(1), "height {bad}");
            assert_eq!(track_at_y(76.0, &heights, 0.0), None, "height {bad}");
        }
    }

    #[test]
    fn track_at_y_rejects_non_finite_and_empty() {
        let heights = [TRACK_HEIGHT; 2];
        assert_eq!(track_at_y(f32::NAN, &heights, 0.0), None);
        assert_eq!(track_at_y(f32::INFINITY, &heights, 0.0), None);
        assert_eq!(track_at_y(1.0, &heights, f32::NAN), None);
        assert_eq!(track_at_y(1.0, &heights, f32::INFINITY), None);
        assert_eq!(track_at_y(1.0, &[], 0.0), None);
    }

    #[test]
    fn track_at_y_in_layout_matches_painted_rows() {
        // Canvas at y=100: rows start at 100 + 28 + 28 + 4 = 160 and
        // pitch by TRACK_HEIGHT + TRACK_GAP = 40.
        for track in 0..3 {
            approx(track_row_top_y(100.0, track), 160.0 + 40.0 * track as f32);
            approx(
                track_row_top_y(100.0, track),
                track_header_rect(Pos2::new(0.0, 100.0), track).min.y,
            );
        }
        assert_eq!(track_at_y_in_layout(159.9, 100.0, 3), None);
        assert_eq!(track_at_y_in_layout(160.0, 100.0, 3), Some(0));
        assert_eq!(track_at_y_in_layout(195.9, 100.0, 3), Some(0));
        assert_eq!(track_at_y_in_layout(196.0, 100.0, 3), Some(1));
        assert_eq!(track_at_y_in_layout(200.0, 100.0, 3), Some(1));
        assert_eq!(track_at_y_in_layout(239.9, 100.0, 3), Some(2));
        assert_eq!(track_at_y_in_layout(240.0, 100.0, 3), Some(2));
        assert_eq!(track_at_y_in_layout(275.9, 100.0, 3), Some(2));
        assert_eq!(track_at_y_in_layout(276.0, 100.0, 3), None);
        assert_eq!(track_at_y_in_layout(160.0, 100.0, 0), None);
        assert_eq!(track_at_y_in_layout(160.0, f32::NAN, 3), None);
        assert_eq!(track_at_y_in_layout(f32::NAN, 100.0, 3), None);
        // The arithmetic layout form agrees with the generic slice form.
        let heights = [TRACK_HEIGHT; 3];
        for y in [160.0, 196.0, 200.0, 240.0, 276.0] {
            assert_eq!(
                track_at_y_in_layout(y, 100.0, 3),
                track_at_y(y, &heights, track_row_top_y(100.0, 0)),
                "y {y}"
            );
        }
    }

    // -- drag-preview track resolution (T2019) ---------------------------

    #[test]
    fn drag_preview_track_resolves_rows_boundaries_and_gaps() {
        // Canvas at y=100: rows [160, 196), [200, 236), [240, 276)
        // with 4pt gaps [196, 200) and [236, 240) that already belong
        // to the next row (as in `track_at_y_in_layout`).
        // Above row 0 (header/ruler skipped): hold `current_track`.
        assert_eq!(drag_preview_track(159.9, 100.0, 3, 1), 1);
        assert_eq!(drag_preview_track(0.0, 100.0, 3, 1), 1);
        // Row 0: top inclusive, bottom exclusive.
        assert_eq!(drag_preview_track(160.0, 100.0, 3, 1), 0);
        assert_eq!(drag_preview_track(195.9, 100.0, 3, 1), 0);
        // Gap below row 0 already previews row 1 (no dead zone),
        // proven with a `current_track` distinct from the gap row.
        assert_eq!(drag_preview_track(196.0, 100.0, 3, 0), 1);
        assert_eq!(drag_preview_track(199.9, 100.0, 3, 0), 1);
        // Row 1 and the gap below it.
        assert_eq!(drag_preview_track(200.0, 100.0, 3, 0), 1);
        assert_eq!(drag_preview_track(235.9, 100.0, 3, 0), 1);
        assert_eq!(drag_preview_track(236.0, 100.0, 3, 0), 2);
        assert_eq!(drag_preview_track(239.9, 100.0, 3, 0), 2);
        // Last row: top inclusive, bottom (incl. trailing gap) is
        // `None`, so the current preview track is held — it does
        // NOT jump to the last row.
        assert_eq!(drag_preview_track(240.0, 100.0, 3, 1), 2);
        assert_eq!(drag_preview_track(275.9, 100.0, 3, 1), 2);
        assert_eq!(drag_preview_track(276.0, 100.0, 3, 1), 1);
        assert_eq!(drag_preview_track(10_000.0, 100.0, 3, 0), 0);
    }

    #[test]
    fn drag_preview_track_fallback_is_clamped_and_hits_override() {
        // A stale `current_track` on a `None` region clamps to the
        // last row (`< track_count` whenever `track_count > 0`).
        assert_eq!(drag_preview_track(159.9, 100.0, 3, 7), 2);
        assert_eq!(drag_preview_track(276.0, 100.0, 3, 7), 2);
        assert_eq!(drag_preview_track(f32::NAN, 100.0, 3, 1), 1);
        assert_eq!(drag_preview_track(f32::INFINITY, 100.0, 3, 1), 1);
        assert_eq!(drag_preview_track(160.0, f32::NAN, 3, 1), 1);
        assert_eq!(drag_preview_track(160.0, f32::INFINITY, 3, 1), 1);
        assert_eq!(drag_preview_track(f32::NAN, 100.0, 3, 7), 2);
        // A hit overrides even a stale `current_track`.
        assert_eq!(drag_preview_track(160.0, 100.0, 3, 7), 0);
        assert_eq!(drag_preview_track(200.0, 100.0, 3, 7), 1);
        // Single row: every outcome is row 0.
        assert_eq!(drag_preview_track(160.0, 100.0, 1, 5), 0);
        assert_eq!(drag_preview_track(9_999.0, 100.0, 1, 5), 0);
        // The result is always `< track_count` for `track_count > 0`,
        // whatever the pointer or the stale fallback.
        for y in [0.0, 159.9, 160.0, 196.0, 240.0, 276.0, f32::NAN] {
            assert!(
                drag_preview_track(y, 100.0, 3, 99) < 3,
                "y {y} must resolve below track_count"
            );
        }
    }

    #[test]
    fn drag_preview_track_empty_track_count_returns_current() {
        // Documented exception: with no rows there is nothing to
        // clamp to, so `current_track` comes back verbatim.
        assert_eq!(drag_preview_track(160.0, 100.0, 0, 0), 0);
        assert_eq!(drag_preview_track(160.0, 100.0, 0, 2), 2);
        assert_eq!(drag_preview_track(0.0, 0.0, 0, 7), 7);
        assert_eq!(drag_preview_track(f32::NAN, f32::NAN, 0, 3), 3);
    }

    #[test]
    fn pool_drop_target_resolves_sec_and_track_rows() {
        // T2439 (R5): canvas_min_y 100 => row 0 is [160, 196), rows
        // pitch 40 with a 4px gap resolving to the next row; origin
        // 300 at 10px/s, valid x in [300, 1000].
        let target = |x: f32, y: f32| pool_drop_target(x, y, 300.0, 300.0, 1000.0, 100.0, 3, 10.0);
        for (x, y, want_sec, want_track) in [
            (300.0, 160.0, 0.0, 0),   // time zero, row 0 top (inclusive)
            (350.0, 170.0, 5.0, 0),   // row 0 interior
            (350.0, 195.9, 5.0, 0),   // row 0 just above its bottom
            (350.0, 196.0, 5.0, 1),   // row 0 bottom / first gap px -> row 1
            (350.0, 200.0, 5.0, 1),   // row 1 top (inclusive)
            (400.0, 239.9, 10.0, 2),  // gap below row 1 -> row 2
            (400.0, 240.0, 10.0, 2),  // row 2 top
            (400.0, 275.9, 10.0, 2),  // row 2 just above its bottom
            (1000.0, 160.0, 70.0, 0), // right valid edge is inclusive
        ] {
            let (sec, track) = target(x, y).unwrap_or_else(|| panic!("({x},{y}) must drop"));
            approx(sec, want_sec);
            assert_eq!(track, want_track, "({x},{y})");
        }
    }

    #[test]
    fn pool_drop_target_rejects_outside_rows_and_canvas() {
        let target = |x: f32, y: f32, min_x: f32, rows: usize, px: f32| {
            pool_drop_target(x, y, 300.0, min_x, 1000.0, 100.0, rows, px)
        };
        // Left of time zero / left of the valid (frozen-gutter) edge.
        assert_eq!(target(299.9, 170.0, 300.0, 3, 10.0), None);
        assert_eq!(target(350.0, 170.0, 400.0, 3, 10.0), None);
        // Right of the canvas.
        assert_eq!(target(1000.1, 170.0, 300.0, 3, 10.0), None);
        // Above row 0 (overview/ruler) and at/below the last row bottom.
        assert_eq!(target(350.0, 159.9, 300.0, 3, 10.0), None);
        assert_eq!(target(350.0, 100.0, 300.0, 3, 10.0), None);
        assert_eq!(target(350.0, 276.0, 300.0, 3, 10.0), None);
        assert_eq!(target(350.0, 10_000.0, 300.0, 3, 10.0), None);
        // No rows, non-finite pointer, invalid zoom.
        assert_eq!(target(350.0, 170.0, 300.0, 0, 10.0), None);
        assert_eq!(target(f32::NAN, 170.0, 300.0, 3, 10.0), None);
        assert_eq!(target(350.0, f32::NAN, 300.0, 3, 10.0), None);
        assert_eq!(target(350.0, 170.0, 300.0, 3, 0.0), None);
        assert_eq!(target(350.0, 170.0, 300.0, 3, f32::NAN), None);
    }

    #[test]
    fn pool_drop_overlaps_mirrors_non_ripple_insert() {
        // Existing clip occupies [2, 6) on track 1.
        let clips = vec![clip(1, 2.0, 4.0), clip(0, 0.0, 10.0)];
        assert!(pool_drop_overlaps(&clips, 5.0, 2.0, 1)); // [5,7) overlaps
        assert!(pool_drop_overlaps(&clips, 1.0, 2.0, 1)); // [1,3) overlaps
        assert!(pool_drop_overlaps(&clips, 3.0, 1.0, 1)); // inside
        assert!(!pool_drop_overlaps(&clips, 0.0, 2.0, 1)); // touches start edge
        assert!(!pool_drop_overlaps(&clips, 6.0, 2.0, 1)); // touches end edge
        assert!(!pool_drop_overlaps(&clips, 6.0, 2.0, 2)); // other track free
        assert!(!pool_drop_overlaps(&clips, 3.0, 0.0, 1)); // zero duration
        assert!(!pool_drop_overlaps(&clips, f32::NAN, 2.0, 1)); // non-finite start
        assert!(!pool_drop_overlaps(&[], 0.0, 5.0, 0)); // empty timeline
    }

    #[test]
    fn pool_item_drop_outcome_defaults_to_none() {
        // T2439: no drop is reported unless a release over a valid
        // target actually happened this frame.
        assert_eq!(TimelineOutcome::default().dropped_pool_item, None);
    }

    #[test]
    fn move_clip_to_track_moves_and_preserves_everything_else() {
        let subject = clip(0, 0.0, 4.0)
            .with_peaks(vec![0.25, 0.75])
            .with_group_id("av-1")
            .with_speed_rate(2.0);
        // The track-2 clip overlaps the destination interval in time
        // but on another track, so it cannot constrain the move.
        let mut clips = vec![subject, clip(1, 10.0, 2.0), clip(2, 2.0, 4.0)];
        let before = clips.clone();
        assert!(move_clip_to_track(&mut clips, 0, 1, 2.0));
        assert_eq!(clips.len(), before.len());
        assert_eq!(clips[0].track, 1);
        approx(clips[0].start_sec, 2.0);
        approx(clips[0].duration_sec, 4.0);
        assert_eq!(clips[0].peaks, before[0].peaks);
        assert_eq!(clips[0].group_id, before[0].group_id);
        approx(clips[0].speed_rate, 2.0);
        assert_eq!(clips[0].label, before[0].label);
        assert_eq!(&clips[1..], &before[1..]);
    }

    #[test]
    fn move_clip_to_track_touching_edges_is_not_overlap() {
        // Destination interval [2, 4) touches the target clip's start.
        let mut clips = vec![clip(0, 0.0, 2.0), clip(1, 4.0, 2.0)];
        assert!(move_clip_to_track(&mut clips, 0, 1, 2.0));
        // Destination interval [6, 8) touches the target clip's end.
        let mut clips = vec![clip(0, 0.0, 2.0), clip(1, 4.0, 2.0)];
        assert!(move_clip_to_track(&mut clips, 0, 1, 6.0));
        approx(clips[0].start_sec, 6.0);
    }

    #[test]
    fn move_clip_to_track_overlap_rejects_and_leaves_clips_untouched() {
        // Target track holds [2, 6); a 4s subject overlaps it from
        // every placement below (head, middle, tail), non-ripple.
        for at_sec in [0.0, 1.0, 4.0, 5.0] {
            let mut clips = vec![clip(0, 0.0, 4.0), clip(1, 2.0, 4.0)];
            let before = clips.clone();
            assert!(!move_clip_to_track(&mut clips, 0, 1, at_sec), "at {at_sec}");
            assert_eq!(clips, before, "at {at_sec}");
        }
    }

    #[test]
    fn move_clip_to_track_same_track_is_a_noop() {
        let mut clips = vec![clip(1, 2.0, 4.0), clip(1, 8.0, 2.0)];
        let before = clips.clone();
        // Even a different time: horizontal repositioning is the drag
        // path, not this cross-track helper.
        assert!(!move_clip_to_track(&mut clips, 0, 1, 20.0));
        assert_eq!(clips, before);
        assert!(!move_clip_to_track(&mut clips, 0, 1, 2.0));
        assert_eq!(clips, before);
    }

    #[test]
    fn move_clip_to_track_rejects_bad_index_time_and_duration() {
        let mut clips = vec![clip(0, 0.0, 4.0)];
        let before = clips.clone();
        assert!(!move_clip_to_track(&mut clips, 99, 1, 0.0));
        assert!(!move_clip_to_track(&mut clips, usize::MAX, 1, 0.0));
        assert_eq!(clips, before);
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!move_clip_to_track(&mut empty, 0, 1, 0.0));
        assert!(empty.is_empty());
        for bad_at in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut clips = before.clone();
            assert!(!move_clip_to_track(&mut clips, 0, 1, bad_at), "at {bad_at}");
            assert_eq!(clips, before, "at {bad_at}");
        }
        // Zero (sanitized) duration mirrors insert_clip_at's reject.
        let mut clips = vec![clip(0, 0.0, 0.0)];
        let before = clips.clone();
        assert!(!move_clip_to_track(&mut clips, 0, 1, 0.0));
        assert_eq!(clips, before);
    }

    #[test]
    fn move_clip_to_track_negative_time_clamps_and_new_track_extends_rows() {
        let mut clips = vec![clip(0, 5.0, 2.0)];
        assert!(move_clip_to_track(&mut clips, 0, 3, -3.0));
        assert_eq!(clips[0].track, 3);
        approx(clips[0].start_sec, 0.0);
        assert_eq!(track_count(&clips), 4);
        // No upper bound on the target track (insert semantics):
        // rows are derived from the clips, so this just adds rows.
        assert!(move_clip_to_track(&mut clips, 0, 9, 1.0));
        assert_eq!(clips[0].track, 9);
        assert_eq!(track_count(&clips), 10);
    }

    #[test]
    fn apply_clip_move_same_track_retimes_start_only() {
        let subject = clip(1, 2.0, 4.0)
            .with_peaks(vec![0.25, 0.75])
            .with_group_id("av-1")
            .with_speed_rate(1.5);
        let mut clips = vec![subject, clip(1, 8.0, 2.0)];
        let before = clips.clone();
        // Same track: retime in place (never the T1740 same-track
        // no-op), preserving every other field and clip.
        assert!(apply_clip_move(&mut clips, 0, 5.0, 1));
        assert_eq!(clips[0].track, 1);
        approx(clips[0].start_sec, 5.0);
        approx(clips[0].duration_sec, 4.0);
        assert_eq!(clips[0].peaks, before[0].peaks);
        assert_eq!(clips[0].group_id, before[0].group_id);
        approx(clips[0].speed_rate, 1.5);
        assert_eq!(clips[0].label, before[0].label);
        assert_eq!(clips[1], before[1]);
        // A finite negative start clamps via sanitize_non_negative,
        // mirroring move_clip_to_track's sanitizing.
        assert!(apply_clip_move(&mut clips, 0, -3.0, 1));
        approx(clips[0].start_sec, 0.0);
        // Same-track retime follows the drag path, which
        // intentionally permits overlap: [7, 11) overlaps the
        // neighbour's [8, 10) and still applies.
        assert!(apply_clip_move(&mut clips, 0, 7.0, 1));
        approx(clips[0].start_sec, 7.0);
        assert_eq!(clips[0].track, 1);
    }

    #[test]
    fn apply_clip_move_cross_track_moves_and_retimes() {
        let subject = clip(0, 0.0, 4.0)
            .with_peaks(vec![0.25, 0.75])
            .with_group_id("av-1")
            .with_speed_rate(2.0);
        let mut clips = vec![subject, clip(1, 10.0, 2.0), clip(2, 2.0, 4.0)];
        let before = clips.clone();
        assert!(apply_clip_move(&mut clips, 0, 2.0, 1));
        assert_eq!(clips.len(), before.len());
        assert_eq!(clips[0].track, 1);
        approx(clips[0].start_sec, 2.0);
        approx(clips[0].duration_sec, 4.0);
        assert_eq!(clips[0].peaks, before[0].peaks);
        assert_eq!(clips[0].group_id, before[0].group_id);
        approx(clips[0].speed_rate, 2.0);
        assert_eq!(clips[0].label, before[0].label);
        assert_eq!(&clips[1..], &before[1..]);
        // Via the delegate: a finite negative time clamps to 0.0
        // and a fresh target track just extends the rows.
        assert!(apply_clip_move(&mut clips, 0, -3.0, 3));
        assert_eq!(clips[0].track, 3);
        approx(clips[0].start_sec, 0.0);
    }

    #[test]
    fn apply_clip_move_cross_track_overlap_rejects_untouched() {
        // Delegate (T1740) semantics: target track holds [2, 6);
        // a 4s subject overlaps it from every placement below.
        for at_sec in [0.0, 1.0, 4.0, 5.0] {
            let mut clips = vec![clip(0, 0.0, 4.0), clip(1, 2.0, 4.0)];
            let before = clips.clone();
            assert!(!apply_clip_move(&mut clips, 0, at_sec, 1), "at {at_sec}");
            assert_eq!(clips, before, "at {at_sec}");
        }
    }

    #[test]
    fn apply_clip_move_rejects_bad_index_and_nonfinite_time() {
        let mut clips = vec![clip(0, 0.0, 4.0), clip(1, 6.0, 2.0)];
        let before = clips.clone();
        // Out-of-range index (including usize::MAX) rejects on both
        // the same-track and cross-track paths, untouched.
        for index in [2, 99, usize::MAX] {
            for new_track in [0, 1, 9] {
                assert!(
                    !apply_clip_move(&mut clips, index, 0.0, new_track),
                    "index {index} track {new_track}"
                );
                assert_eq!(clips, before, "index {index} track {new_track}");
            }
        }
        let mut empty: Vec<TimelineClip> = Vec::new();
        assert!(!apply_clip_move(&mut empty, 0, 0.0, 0));
        assert!(empty.is_empty());
        // Non-finite start rejects before sanitizing (a NaN would
        // otherwise clamp to 0.0), on both paths, untouched.
        for bad_at in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for new_track in [0, 1] {
                let mut clips = before.clone();
                assert!(
                    !apply_clip_move(&mut clips, 0, bad_at, new_track),
                    "at {bad_at} track {new_track}"
                );
                assert_eq!(clips, before, "at {bad_at} track {new_track}");
            }
        }
        // Zero sanitized duration rejects via the T1740 delegate.
        let mut clips = vec![clip(0, 0.0, 0.0)];
        let before = clips.clone();
        assert!(!apply_clip_move(&mut clips, 0, 0.0, 1));
        assert_eq!(clips, before);
    }

    // -- apply_move_and_trim cross-track funnel (T2188) --------------------
    // No egui widget harness exists here (T749/T900 precedent), so the
    // widget drag is covered at the funnel it feeds each frame: a
    // cross-track preview alone mutates nothing, the drop applies via
    // `apply_clip_move`, and an overlapping drop rejects untouched.
    #[test]
    fn apply_move_and_trim_cross_track_preview_defers_and_drop_applies() {
        let mv = ClipMove {
            clip_index: 0,
            start_sec: 2.0,
            track: 1,
        };
        // Preview only: untouched (the widget paints the ghost row).
        let mut clips = vec![clip(0, 0.0, 4.0), clip(1, 10.0, 2.0)];
        let before = clips.clone();
        let mut outcome = TimelineOutcome {
            preview_move: Some(mv),
            ..Default::default()
        };
        apply_move_and_trim(&mut clips, &outcome);
        assert_eq!(clips, before);
        // Drop (preview + final same frame, as on release): applied.
        outcome.moved_clip = Some(mv);
        apply_move_and_trim(&mut clips, &outcome);
        assert_eq!(clips[0].track, 1);
        approx(clips[0].start_sec, 2.0);
        approx(clips[0].duration_sec, 4.0);
        assert_eq!(clips[1], before[1]);
        // Same-track preview still writes the start live.
        let mut clips = vec![clip(0, 0.0, 4.0)];
        let outcome = TimelineOutcome {
            preview_move: Some(ClipMove {
                clip_index: 0,
                start_sec: 3.0,
                track: 0,
            }),
            ..Default::default()
        };
        apply_move_and_trim(&mut clips, &outcome);
        approx(clips[0].start_sec, 3.0);
        assert_eq!(clips[0].track, 0);
        // Overlapping cross-track drop: old track AND start kept.
        let mut clips = vec![clip(0, 0.0, 4.0), clip(1, 2.0, 4.0)];
        let before = clips.clone();
        let outcome = TimelineOutcome {
            preview_move: Some(mv),
            moved_clip: Some(mv),
            ..Default::default()
        };
        apply_move_and_trim(&mut clips, &outcome);
        assert_eq!(clips, before);
    }

    // -- theme chrome palette (T2235) -------------------------------------
    // Dark branch = the exact legacy hardcoded paint colours, so dark
    // rendering is pixel-identical; light branch is seeded from the
    // live `Visuals` fields. egui's default visuals are dark
    // (`Visuals::default() == Visuals::dark()` in 0.29), so the
    // headless widget tests above that paint under a default
    // `Context` keep exercising the dark branch unchanged.

    #[test]
    fn timeline_palette_dark_branch_equals_legacy_constants() {
        let palette = timeline_palette(&Visuals::dark());
        assert_eq!(palette.canvas_bg, Color32::from_rgb(28, 28, 32));
        assert_eq!(palette.ruler_bg, Color32::from_rgb(38, 38, 44));
        assert_eq!(palette.header_bg, Color32::from_rgb(32, 32, 37));
        assert_eq!(palette.track_row_alt, Color32::from_rgb(34, 34, 39));
        assert_eq!(palette.grid_line, Color32::from_rgb(52, 52, 60));
        assert_eq!(palette.border, Color32::from_rgb(70, 70, 80));
        assert_eq!(palette.tick_label, Color32::from_rgb(190, 190, 200));
        assert_eq!(palette.minor_tick, Color32::from_rgb(110, 110, 122));
        assert_eq!(palette.major_tick, Color32::from_rgb(170, 170, 182));
        assert_eq!(palette.header_text, Color32::from_rgb(200, 200, 210));
        assert_eq!(palette.hint_text, Color32::from_rgb(150, 150, 162));
        assert_eq!(
            palette.header_button_inactive,
            track_header_button_inactive_color()
        );
        // Invariant: customised dark visuals fields do not leak into
        // the timeline chrome (the legacy paint ignored visuals).
        let mut custom = Visuals::dark();
        custom.panel_fill = Color32::from_rgb(200, 0, 0);
        custom.code_bg_color = Color32::from_rgb(0, 200, 0);
        assert_eq!(timeline_palette(&custom), palette);
    }

    #[test]
    fn timeline_palette_light_branch_differs_and_is_visuals_seeded() {
        let visuals = Visuals::light();
        let light = timeline_palette(&visuals);
        let dark = timeline_palette(&Visuals::dark());
        assert_ne!(light, dark);
        assert_ne!(light.canvas_bg, dark.canvas_bg);
        assert_ne!(light.ruler_bg, dark.ruler_bg);
        assert_ne!(light.header_bg, dark.header_bg);
        assert_ne!(light.track_row_alt, dark.track_row_alt);
        assert_ne!(light.grid_line, dark.grid_line);
        assert_ne!(light.border, dark.border);
        assert_ne!(light.tick_label, dark.tick_label);
        assert_ne!(light.minor_tick, dark.minor_tick);
        assert_ne!(light.major_tick, dark.major_tick);
        assert_ne!(light.header_text, dark.header_text);
        assert_ne!(light.hint_text, dark.hint_text);
        assert_ne!(light.header_button_inactive, dark.header_button_inactive);
        // Directly seeded fields track the supplied visuals...
        assert_eq!(light.canvas_bg, visuals.panel_fill);
        assert_eq!(light.tick_label, visuals.text_color());
        assert_eq!(light.header_text, visuals.text_color());
        assert_eq!(light.grid_line, visuals.window_stroke.color);
        assert_eq!(light.header_button_inactive, visuals.code_bg_color);
        // ...including a customised light theme (not fixed constants).
        let mut custom = Visuals::light();
        custom.panel_fill = Color32::from_rgb(240, 244, 250);
        assert_eq!(
            timeline_palette(&custom).canvas_bg,
            Color32::from_rgb(240, 244, 250)
        );
        // Structure survives in light: layered surfaces stay distinct
        // and labels keep sane contrast on their backgrounds (stock
        // light tick label ≈ 5.7:1 on the ruler, header text
        // ≈ 5.2:1 on the header, muted hint ≈ 4.0:1 on the canvas).
        assert_ne!(light.tick_label, light.ruler_bg);
        assert_ne!(light.canvas_bg, light.ruler_bg);
        assert!(contrast_ratio(light.tick_label, light.ruler_bg) >= 4.5);
        assert!(contrast_ratio(light.header_text, light.header_bg) >= 4.5);
        assert!(contrast_ratio(light.hint_text, light.canvas_bg) >= 3.5);
        assert!(contrast_ratio(light.minor_tick, light.ruler_bg) > 1.0);
        assert!(contrast_ratio(light.major_tick, light.ruler_bg) > 1.0);
    }

    // -- track automation lanes (T2635) ------------------------------------

    fn auto_pt(time_sec: f32, value: f32) -> TimelineAutomationPoint {
        TimelineAutomationPoint { time_sec, value }
    }

    fn auto_lane_rect() -> Rect {
        // Canvas origin y=0: row 0 top = 28+28+4 = 60, strip = bottom
        // 16px inside the row => y 78..94; origin_x = 100.
        let canvas = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(600.0, 200.0));
        automation_lane_rect(0, 100.0, 0.0, canvas).expect("test lane rect")
    }

    #[test]
    fn automation_kind_ranges_rest_and_clamp_table() {
        use AutomationLaneKind::{Pan, Volume};
        assert_eq!(Volume.value_min(), 0.0);
        assert_eq!(Volume.value_max(), 4.0);
        assert_eq!(Volume.rest_value(), 1.0);
        assert_eq!(Volume.label(), "Volume");
        assert_eq!(Pan.value_min(), -1.0);
        assert_eq!(Pan.value_max(), 1.0);
        assert_eq!(Pan.rest_value(), 0.0);
        assert_eq!(Pan.label(), "Pan");
        assert_eq!(AutomationLaneKind::ALL, [Volume, Pan]);
        assert_eq!(Volume.index(), 0);
        assert_eq!(Pan.index(), 1);

        // Finite values saturate at the nearer bound.
        assert_eq!(Volume.clamp_value(99.0), 4.0);
        assert_eq!(Volume.clamp_value(-3.0), 0.0);
        assert_eq!(Volume.clamp_value(2.5), 2.5);
        assert_eq!(Pan.clamp_value(2.0), 1.0);
        assert_eq!(Pan.clamp_value(-2.0), -1.0);
        assert_eq!(Pan.clamp_value(-0.25), -0.25);
        // Non-finite falls back to the rest value.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(Volume.clamp_value(bad), 1.0, "volume {bad}");
            assert_eq!(Pan.clamp_value(bad), 0.0, "pan {bad}");
        }
        // -0.0 normalises to (positive) 0.0.
        assert_eq!(Pan.clamp_value(-0.0), 0.0);
        assert!(Pan.clamp_value(-0.0).is_sign_positive());

        // Paint colours: distinct per kind, fill translucent black.
        assert_eq!(automation_lane_line_color(Volume), Color32::from_rgb(245, 197, 66));
        assert_eq!(automation_lane_line_color(Pan), Color32::from_rgb(80, 180, 255));
        assert_ne!(automation_lane_line_color(Volume), automation_lane_line_color(Pan));
        assert_eq!(automation_lane_fill_color(), Color32::from_rgba_unmultiplied(0, 0, 0, 80));

        // Constants mirroring the mixer lane gap.
        assert_eq!(
            AUTOMATION_POINT_EPS_SEC,
            crate::mixer::AUTOMATION_POINT_EPS_SEC as f32
        );
        assert!(AUTOMATION_LANE_HEIGHT_PX > 0.0);
        assert!(AUTOMATION_POINT_RADIUS_PX > 0.0);
        assert!(AUTOMATION_POINT_HIT_RADIUS_PX > AUTOMATION_POINT_RADIUS_PX);
    }

    #[test]
    fn automation_point_new_sanitizes_time_and_value() {
        use AutomationLaneKind::{Pan, Volume};
        assert_eq!(
            TimelineAutomationPoint::new(-2.0, 99.0, Volume),
            auto_pt(0.0, 4.0)
        );
        assert_eq!(
            TimelineAutomationPoint::new(f32::NAN, f32::NAN, Pan),
            auto_pt(0.0, 0.0)
        );
        assert_eq!(
            TimelineAutomationPoint::new(1.5, -0.0, Pan),
            auto_pt(1.5, 0.0)
        );
        assert!(TimelineAutomationPoint::new(1.5, -0.0, Pan).value.is_sign_positive());
        assert_eq!(
            TimelineAutomationPoint::new(2.0, 0.5, Volume),
            auto_pt(2.0, 0.5)
        );
    }

    #[test]
    fn sanitized_timeline_automation_points_drops_sorts_clamps_collapses() {
        use AutomationLaneKind::Volume;
        let dirty = vec![
            auto_pt(2.0, 2.0),
            auto_pt(1.0, 99.0),     // clamps to 4.0, then collapsed below
            auto_pt(-1.0, 1.0),     // negative time: dropped
            auto_pt(3.0, f32::NAN), // non-finite value: dropped
            auto_pt(f32::NAN, 1.0), // non-finite time: dropped
            auto_pt(1.0005, 0.5),   // within eps of 1.0: last wins
            auto_pt(-0.0, 0.25),    // -0.0 time normalises to 0.0
        ];
        let cleaned = sanitized_timeline_automation_points(Volume, &dirty);
        assert_eq!(
            cleaned,
            vec![auto_pt(0.0, 0.25), auto_pt(1.0005, 0.5), auto_pt(2.0, 2.0)]
        );
        assert!(cleaned[0].time_sec.is_sign_positive());
        // Pure: the input slice is untouched.
        assert_eq!(dirty.len(), 7);
        assert_eq!(dirty[1], auto_pt(1.0, 99.0));

        // A well-formed lane is unchanged (as a fresh vec).
        let well_formed = vec![auto_pt(0.0, 1.0), auto_pt(1.5, 0.0), auto_pt(4.0, 4.0)];
        assert_eq!(sanitized_timeline_automation_points(Volume, &well_formed), well_formed);
        // Empty in, empty out.
        assert!(sanitized_timeline_automation_points(Volume, &[]).is_empty());

        // Pan clamps to -1..=1 (not the volume range).
        let panned = sanitized_timeline_automation_points(
            AutomationLaneKind::Pan,
            &[auto_pt(1.0, 4.0), auto_pt(2.0, -4.0)],
        );
        assert_eq!(panned, vec![auto_pt(1.0, 1.0), auto_pt(2.0, -1.0)]);
    }

    #[test]
    fn automation_lane_rect_is_row_bottom_strip_clipped_to_canvas() {
        let canvas = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(600.0, 200.0));
        let rect = automation_lane_rect(0, 100.0, 0.0, canvas).expect("lane rect");
        approx(rect.min.x, 100.0);
        approx(rect.min.y, 78.0); // row top 60 + 36 - 2 - 16
        approx(rect.max.x, 600.0);
        approx(rect.max.y, 94.0); // row top 60 + 36 - 2
        approx(rect.height(), AUTOMATION_LANE_HEIGHT_PX);

        // Track 1 pitches down by TRACK_HEIGHT + TRACK_GAP.
        let rect1 = automation_lane_rect(1, 100.0, 0.0, canvas).expect("lane rect 1");
        approx(rect1.min.y, 78.0 + TRACK_HEIGHT + TRACK_GAP);
        approx(rect1.max.y, 94.0 + TRACK_HEIGHT + TRACK_GAP);

        // A canvas ending inside the strip clips it.
        let short = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(600.0, 86.0));
        let clipped = automation_lane_rect(0, 100.0, 0.0, short).expect("clipped lane rect");
        approx(clipped.max.y, 86.0);
        approx(clipped.min.y, 78.0);

        // Invalid geometry paints nothing.
        assert_eq!(automation_lane_rect(0, f32::NAN, 0.0, canvas), None);
        assert_eq!(automation_lane_rect(0, 100.0, f32::INFINITY, canvas), None);
        let zero_width = Rect::from_min_max(Pos2::new(100.0, 0.0), Pos2::new(100.0, 200.0));
        assert_eq!(automation_lane_rect(0, 100.0, 0.0, zero_width), None);
    }

    #[test]
    fn automation_y_and_value_are_clamped_inverses() {
        use AutomationLaneKind::{Pan, Volume};
        let rect = auto_lane_rect(); // y 78..94 (top..bottom)
        // Volume: 4 at the top, 0 at the bottom, rest 1.0 a quarter up.
        approx(automation_y_at_value(4.0, rect, Volume), 78.0);
        approx(automation_y_at_value(0.0, rect, Volume), 94.0);
        approx(automation_y_at_value(1.0, rect, Volume), 90.0);
        approx(automation_y_at_value(99.0, rect, Volume), 78.0); // clamped
        approx(automation_y_at_value(f32::NAN, rect, Volume), 90.0); // rest
        approx(automation_value_at_y(78.0, rect, Volume), 4.0);
        approx(automation_value_at_y(94.0, rect, Volume), 0.0);
        approx(automation_value_at_y(90.0, rect, Volume), 1.0);
        approx(automation_value_at_y(0.0, rect, Volume), 4.0); // above strip
        approx(automation_value_at_y(500.0, rect, Volume), 0.0); // below strip
        approx(automation_value_at_y(f32::NAN, rect, Volume), 1.0); // rest
        for value in [0.0, 0.5, 1.0, 2.5, 4.0] {
            approx(automation_value_at_y(automation_y_at_value(value, rect, Volume), rect, Volume), value);
        }
        // Pan: rest 0.0 at the centre.
        approx(automation_y_at_value(0.0, rect, Pan), 86.0);
        approx(automation_y_at_value(1.0, rect, Pan), 78.0);
        approx(automation_y_at_value(-1.0, rect, Pan), 94.0);
        approx(automation_value_at_y(86.0, rect, Pan), 0.0);
        for value in [-1.0, -0.5, 0.0, 0.25, 1.0] {
            approx(automation_value_at_y(automation_y_at_value(value, rect, Pan), rect, Pan), value);
        }
    }

    #[test]
    fn automation_point_pos_maps_time_and_clamped_value() {
        use AutomationLaneKind::Volume;
        let rect = auto_lane_rect();
        let pos = automation_point_pos(auto_pt(2.5, 1.0), rect, 100.0, 80.0, Volume)
            .expect("point pos");
        approx(pos.x, 300.0); // 100 + 2.5*80
        approx(pos.y, 90.0); // volume rest height
        // Out-of-range finite values clamp into the strip.
        let hot = automation_point_pos(auto_pt(0.0, 99.0), rect, 100.0, 80.0, Volume)
            .expect("hot point");
        approx(hot.y, 78.0);
        // Invalid inputs paint/hit nothing.
        assert_eq!(automation_point_pos(auto_pt(-1.0, 1.0), rect, 100.0, 80.0, Volume), None);
        assert_eq!(automation_point_pos(auto_pt(1.0, f32::NAN), rect, 100.0, 80.0, Volume), None);
        assert_eq!(automation_point_pos(auto_pt(1.0, 1.0), rect, 100.0, 0.0, Volume), None);
        assert_eq!(automation_point_pos(auto_pt(1.0, 1.0), rect, f32::NAN, 80.0, Volume), None);
    }

    #[test]
    fn automation_lane_line_points_hold_ends_and_paint_rest_when_empty() {
        use AutomationLaneKind::{Pan, Volume};
        let rect = auto_lane_rect();
        let points = [auto_pt(1.0, 0.0), auto_pt(2.0, 4.0)];
        let line = automation_lane_line_points(&points, rect, 100.0, 80.0, Volume);
        assert_eq!(line.len(), 4);
        // Held first value from the strip's left edge.
        approx(line[0].x, 100.0);
        approx(line[0].y, 94.0);
        approx(line[1].x, 180.0);
        approx(line[1].y, 94.0);
        approx(line[2].x, 260.0);
        approx(line[2].y, 78.0);
        // Held last value to the strip's right edge.
        approx(line[3].x, 600.0);
        approx(line[3].y, 78.0);
        // Unsorted input sanitizes to the same line.
        assert_eq!(
            automation_lane_line_points(
                &[auto_pt(2.0, 4.0), auto_pt(1.0, 0.0)],
                rect,
                100.0,
                80.0,
                Volume
            ),
            line
        );
        // Empty lanes paint the rest line across the strip.
        let rest = automation_lane_line_points(&[], rect, 100.0, 80.0, Pan);
        assert_eq!(rest.len(), 2);
        approx(rest[0].x, 100.0);
        approx(rest[0].y, 86.0);
        approx(rest[1].x, 600.0);
        approx(rest[1].y, 86.0);
        let rest_vol = automation_lane_line_points(&[], rect, 100.0, 80.0, Volume);
        approx(rest_vol[0].y, 90.0);
        // Invalid zoom/geometry paints nothing.
        assert!(automation_lane_line_points(&points, rect, 100.0, 0.0, Volume).is_empty());
        let bad_rect = Rect::from_min_max(Pos2::ZERO, Pos2::ZERO);
        assert!(automation_lane_line_points(&points, bad_rect, 100.0, 80.0, Volume).is_empty());
    }

    #[test]
    fn automation_point_hit_test_nearest_within_radius_inclusive() {
        use AutomationLaneKind::Volume;
        let rect = auto_lane_rect();
        // Centres: (1s,0) -> (180,94); (2s,4) -> (260,78).
        let points = [auto_pt(1.0, 0.0), auto_pt(2.0, 4.0)];
        let hit = |pos: Pos2| automation_point_hit_test(&points, rect, 100.0, 80.0, Volume, pos);
        assert_eq!(hit(Pos2::new(180.0, 94.0)), Some(0));
        assert_eq!(hit(Pos2::new(182.0, 93.0)), Some(0));
        // Exactly at the hit radius is inclusive; just past it misses.
        assert_eq!(hit(Pos2::new(180.0 + AUTOMATION_POINT_HIT_RADIUS_PX, 94.0)), Some(0));
        assert_eq!(hit(Pos2::new(187.5, 94.0)), None);
        assert_eq!(hit(Pos2::new(260.0, 80.0)), Some(1));
        assert_eq!(hit(Pos2::new(300.0, 86.0)), None);
        // Index is into the *sanitized* order: unsorted input still
        // reports the by-time index of the grabbed point.
        let unsorted = [auto_pt(2.0, 4.0), auto_pt(1.0, 0.0)];
        assert_eq!(
            automation_point_hit_test(&unsorted, rect, 100.0, 80.0, Volume, Pos2::new(180.0, 94.0)),
            Some(0)
        );
        assert_eq!(
            automation_point_hit_test(&unsorted, rect, 100.0, 80.0, Volume, Pos2::new(260.0, 78.0)),
            Some(1)
        );
        // Equidistant tie resolves to the later point: centres
        // (180,90) for (1s,1.0) and (190,89.5) for (1.125s,1.125);
        // the midpoint (185,89.75) is the same distance from both.
        let tied = [auto_pt(1.0, 1.0), auto_pt(1.125, 1.125)];
        assert_eq!(
            automation_point_hit_test(&tied, rect, 100.0, 80.0, Volume, Pos2::new(185.0, 89.75)),
            Some(1)
        );
        // Invalid inputs hit nothing.
        assert_eq!(hit(Pos2::new(f32::NAN, 94.0)), None);
        assert_eq!(
            automation_point_hit_test(&points, rect, 100.0, 0.0, Volume, Pos2::new(180.0, 94.0)),
            None
        );
        assert_eq!(
            automation_point_hit_test(&[], rect, 100.0, 80.0, Volume, Pos2::new(180.0, 94.0)),
            None
        );
    }

    #[test]
    fn automation_point_at_pointer_clamps_time_and_value() {
        use AutomationLaneKind::{Pan, Volume};
        let rect = auto_lane_rect();
        let at = |pos: Pos2, kind: AutomationLaneKind, duration: f32| {
            automation_point_at_pointer(pos, rect, 100.0, 80.0, kind, duration)
        };
        assert_eq!(at(Pos2::new(300.0, 90.0), Volume, 10.0), Some(auto_pt(2.5, 1.0)));
        // Outside the strip vertically clamps to the nearer edge
        // (a drag leaving the strip does not freeze).
        assert_eq!(at(Pos2::new(300.0, 0.0), Volume, 10.0), Some(auto_pt(2.5, 4.0)));
        assert_eq!(at(Pos2::new(300.0, 500.0), Volume, 10.0), Some(auto_pt(2.5, 0.0)));
        // Left of the origin clamps to time zero.
        assert_eq!(at(Pos2::new(50.0, 90.0), Volume, 10.0), Some(auto_pt(0.0, 1.0)));
        // Known duration clamps the time; 0.0 leaves it unbounded.
        assert_eq!(at(Pos2::new(10_000.0, 90.0), Volume, 10.0).map(|p| p.time_sec), Some(10.0));
        assert_eq!(at(Pos2::new(900.0, 90.0), Volume, 0.0).map(|p| p.time_sec), Some(10.0));
        // Pan centre.
        assert_eq!(at(Pos2::new(180.0, 86.0), Pan, 10.0), Some(auto_pt(1.0, 0.0)));
        // Invalid inputs create nothing.
        assert_eq!(at(Pos2::new(f32::NAN, 90.0), Volume, 10.0), None);
        assert_eq!(
            automation_point_at_pointer(Pos2::new(300.0, 90.0), rect, 100.0, 0.0, Volume, 10.0),
            None
        );
        let bad_rect = Rect::from_min_max(Pos2::ZERO, Pos2::ZERO);
        assert_eq!(
            automation_point_at_pointer(Pos2::new(300.0, 90.0), bad_rect, 100.0, 80.0, Volume, 10.0),
            None
        );
    }

    #[test]
    fn automation_points_with_preview_replaces_resorts_and_clamps() {
        use AutomationLaneKind::Volume;
        let points = [auto_pt(1.0, 0.0), auto_pt(2.0, 1.0)];
        // Dragging the first point past the second re-sorts; the
        // out-of-range preview value clamps on re-sanitize.
        assert_eq!(
            automation_points_with_preview(&points, Volume, 0, auto_pt(3.0, 99.0)),
            vec![auto_pt(2.0, 1.0), auto_pt(3.0, 4.0)]
        );
        // In-place preview.
        assert_eq!(
            automation_points_with_preview(&points, Volume, 1, auto_pt(2.0, 3.0)),
            vec![auto_pt(1.0, 0.0), auto_pt(2.0, 3.0)]
        );
        // Out-of-range index: the sanitized lane unchanged.
        assert_eq!(
            automation_points_with_preview(&points, Volume, 9, auto_pt(5.0, 1.0)),
            vec![auto_pt(1.0, 0.0), auto_pt(2.0, 1.0)]
        );
    }

    #[test]
    fn automation_delete_gesture_table() {
        assert!(!automation_delete_gesture(false, false));
        assert!(automation_delete_gesture(true, false)); // Alt-click
        assert!(automation_delete_gesture(false, true)); // right-click
        assert!(automation_delete_gesture(true, true));
    }

    #[test]
    fn automation_lane_for_first_entry_wins() {
        use AutomationLaneKind::{Pan, Volume};
        let lanes = vec![
            TimelineAutomationLane::with_points(0, Volume, vec![auto_pt(1.0, 1.0)]),
            TimelineAutomationLane::with_points(0, Volume, vec![auto_pt(2.0, 2.0)]),
            TimelineAutomationLane::with_points(0, Pan, vec![auto_pt(3.0, 0.5)]),
        ];
        assert_eq!(
            automation_lane_for(&lanes, 0, Volume).map(|lane| lane.points.clone()),
            Some(vec![auto_pt(1.0, 1.0)])
        );
        assert_eq!(
            automation_lane_for(&lanes, 0, Pan).map(|lane| lane.points.clone()),
            Some(vec![auto_pt(3.0, 0.5)])
        );
        assert_eq!(automation_lane_for(&lanes, 1, Volume), None);
        assert_eq!(automation_lane_for(&[], 0, Volume), None);
    }

    fn model_track_with_automation(
        id: &str,
        automation: Option<crate::model::TrackAutomation>,
    ) -> crate::model::Track {
        use std::collections::BTreeMap;
        crate::model::Track {
            id: id.to_owned(),
            track_type: crate::model::TrackType::Audio,
            mode: None,
            role: None,
            name: "A".to_owned(),
            clips: Vec::new(),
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
            automation,
            automation_mode: None,
            sends: None,
            surround_pan: None,
            extra: BTreeMap::new(),
        }
    }

    fn model_auto_point(time: f64, value: f64) -> crate::model::AutomationPoint {
        crate::model::AutomationPoint {
            time,
            value,
            extra: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn automation_lanes_from_model_tracks_maps_both_kinds_by_index() {
        use AutomationLaneKind::{Pan, Volume};
        let tracks = vec![
            model_track_with_automation(
                "t0",
                Some(crate::model::TrackAutomation {
                    volume: Some(vec![model_auto_point(1.0, 2.0), model_auto_point(2.5, 0.5)]),
                    pan: Some(vec![model_auto_point(0.5, -0.5)]),
                    extra: std::collections::BTreeMap::new(),
                }),
            ),
            model_track_with_automation("t1", None),
            model_track_with_automation(
                "t2",
                Some(crate::model::TrackAutomation {
                    volume: None,
                    pan: Some(vec![]),
                    extra: std::collections::BTreeMap::new(),
                }),
            ),
        ];
        let lanes = automation_lanes_from_model_tracks(&tracks);
        assert_eq!(lanes.len(), 3);
        assert_eq!(lanes[0].track, 0);
        assert_eq!(lanes[0].kind, Volume);
        assert_eq!(lanes[0].points, vec![auto_pt(1.0, 2.0), auto_pt(2.5, 0.5)]);
        assert_eq!(lanes[1].track, 0);
        assert_eq!(lanes[1].kind, Pan);
        assert_eq!(lanes[1].points, vec![auto_pt(0.5, -0.5)]);
        // Track 1 has no automation: no lanes. Track 2's empty pan
        // lane still materialises (paints the rest line expanded).
        assert_eq!(lanes[2].track, 2);
        assert_eq!(lanes[2].kind, Pan);
        assert!(lanes[2].points.is_empty());
        assert_eq!(automation_lanes_from_model_tracks(&[]), Vec::new());

        // The state feed stores the same conversion wholesale.
        let mut state = TimelineState::default();
        state.feed_automation_lanes_from_model(&tracks);
        assert_eq!(state.automation_lanes, lanes);
    }

    #[test]
    fn automation_expanded_defaults_collapsed_and_feed_preserves_it() {
        use AutomationLaneKind::Volume;
        let mut state = TimelineState::default();
        assert!(state.automation_lanes.is_empty());
        assert!(!state.automation_expanded_for(0));
        assert!(!state.is_dragging_automation_point());

        assert!(state.toggle_automation_expanded(0));
        assert!(state.automation_expanded_for(0));
        assert!(!state.automation_expanded_for(1));
        assert!(!state.toggle_automation_expanded(0));
        assert!(!state.automation_expanded_for(0));
        state.set_automation_expanded(2, true);
        assert!(state.automation_expanded_for(2));
        state.set_automation_expanded(2, false);
        assert!(!state.automation_expanded_for(2));

        // Feeding lanes replaces them wholesale but leaves the
        // expanded flags alone.
        state.set_automation_expanded(0, true);
        state.feed_automation_lanes([TimelineAutomationLane::with_points(
            0,
            Volume,
            vec![auto_pt(1.0, 1.0)],
        )]);
        assert_eq!(state.automation_lanes.len(), 1);
        assert!(state.automation_expanded_for(0));
        state.feed_automation_lanes(std::iter::empty());
        assert!(state.automation_lanes.is_empty());
        assert!(state.automation_expanded_for(0));
    }

    #[test]
    fn automation_intent_structs_carry_identity_and_preview_from_drag() {
        use AutomationLaneKind::Pan;
        let drag = AutomationPointDrag {
            track: 3,
            kind: Pan,
            point_index: 1,
            original: auto_pt(1.0, 0.25),
            preview: auto_pt(2.0, -0.5),
        };
        assert_eq!(
            automation_point_changed_from_drag(&drag),
            AutomationPointChanged {
                track: 3,
                kind: Pan,
                previous: Some(auto_pt(1.0, 0.25)),
                current: auto_pt(2.0, -0.5),
            }
        );
        // Outcome defaults: no automation intent pending.
        let outcome = TimelineOutcome::default();
        assert_eq!(outcome.preview_automation_point_changed, None);
        assert_eq!(outcome.automation_point_changed, None);
        assert_eq!(outcome.automation_point_removed, None);
        // Removed intent carries the deleted point verbatim.
        let removed = AutomationPointRemoved {
            track: 3,
            kind: Pan,
            point: auto_pt(1.0, 0.25),
        };
        assert_eq!(removed.point, auto_pt(1.0, 0.25));
    }
}
