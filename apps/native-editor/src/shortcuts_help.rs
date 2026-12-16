//! Keyboard shortcuts help window (T541).
//!
//! [`SHORTCUTS`] mirrors the keys *actually handled* in this crate:
//!
//! - `transport::handle_shortcuts` (exact modifiers; ignored while a text
//!   field wants keyboard input): plain `Space` play/pause, `J`/`K`/`L`
//!   shuttle reverse/stop/forward, `Left`/`Right` frame step, `Home`/`End`
//!   seek to start/end, and `=`/`-` timeline zoom (plus the `Shift+=`
//!   `+` zoom alias); and the Shift-only chords `Shift+L` toggle loop and
//!   `Shift+Left`/`Shift+Right` seek ∓1s. `Alt+[`/`Alt+]` (Alt required,
//!   `Ctrl`/`Cmd` disqualify; `Shift` multiplies by 10) expand the loop
//!   in/out point earlier/later by 0.1s/1s (`loop_nudge_key`); other
//!   `Alt`/`Ctrl`/`Cmd` combos never match here, so e.g. `Ctrl/Cmd+=`
//!   does not zoom.
//! - The timeline editing keys dispatched by
//!   `timeline::apply_timeline_editing_key_presses` from
//!   `timeline::timeline_ui_readonly` (exact modifiers; only while the
//!   timeline canvas is hovered or focused and no text field wants input):
//!   plain `Delete` deletes the selected clip, `Shift+Delete` ripple-
//!   deletes it (following same-track clips shift left by its duration),
//!   `Ctrl`/`Cmd+D` duplicates it, and `Ctrl`/`Cmd+B` splits at the
//!   playhead. Delete/ripple-delete/duplicate additionally require a
//!   selection; split does not. `Ctrl+Shift+D` does nothing (it is not
//!   duplicate), and `Alt` on these chords is a no-op. The same widget
//!   key block also dispatches (T1240 audit of the T900/T1044/T1067
//!   wiring): `Alt+Left`/`Alt+Right` nudge the selected clip by one
//!   frame (`timeline::keyboard_alt_nudge_delta_sec`; since T3028
//!   the `Alt+Shift+Left`/`Alt+Shift+Right` forms are no longer a
//!   ±1s nudge here — the app playhead poll consumes them as
//!   five-frame playhead seeks, see the playhead bullet below, and
//!   their rows are reworded in place; plain/`Shift` arrows
//!   nudge likewise when transport yields them, their rows above
//!   describing the transport step/seek), plain `N` toggles snap
//!   (`timeline::snap_toggle_requested`; plain `[`/`]` no longer
//!   cycle the selection here — T2967 rebinds them as playhead
//!   edit-point jumps, see the playhead bullet below), plain
//!   `B` toggles the Select <-> Blade tool (`blade_toggle_requested` /
//!   `tool_after_blade_key`), and plain `Escape` returns the tool to
//!   Select (`select_tool_requested` / `tool_after_escape_key`; the
//!   `Escape` row below names this scope). The plain Alt nudge
//!   requires a selection; snap and the blade keys do not (nor does
//!   the T3028 `Alt+Shift` seek below).
//! - The app-level chords in `app::NativeEditorApp::handle_app_shortcuts`
//!   (classified by `app::app_shortcut_for`; ignored while a text field
//!   wants keyboard input): `Ctrl`/`Cmd+O` open, `Ctrl`/`Cmd+S` save,
//!   `Ctrl`/`Cmd+Shift+S` save-as, `Ctrl`/`Cmd+E` export, `Ctrl`/`Cmd+Z`
//!   undo, `Ctrl`/`Cmd+Shift+Z` / `Ctrl`/`Cmd+Y` redo, and (T2190)
//!   `Ctrl`/`Cmd+N` new (go to the Welcome screen, same as File > New
//!   Project), `Ctrl`/`Cmd+A` select all clips, and `Ctrl`/`Cmd+J`
//!   toggle the Collaboration window, plus (T2535) `Ctrl`/`Cmd+X` cut,
//!   `Ctrl`/`Cmd+C` copy and `Ctrl`/`Cmd+V` paste the selected clips
//!   (paste at the playhead, non-ripple; backed by the clip clipboard
//!   via `cut_selected_clips` / `copy_selected_clips` / `paste_clips`),
//!   plus (T2939) `Ctrl`/`Cmd+0` fit the timeline and `Ctrl`/`Cmd+I`
//!   import media (both editor screen only; plain `I` stays the
//!   playhead loop-in mark below, whose exact-plain-modifier rule
//!   keeps the two `I` chords disjoint).
//!   A command modifier (`Ctrl`, `Cmd`
//!   or `mac_cmd`) is required and `Alt` never matches; Shift is
//!   required for save-as / Shift+Z redo and rejected for the plain
//!   Open/Export/Y/New/SelectAll/ToggleCollab/Cut/Copy/Paste and
//!   (T2939) Fit/Import chords, so
//!   e.g. `Ctrl+Shift+N` does nothing and there is no
//!   `Ctrl`/`Cmd+Shift+V` paste-insert chord.
//! - The split-edit chords in `app::NativeEditorApp::poll_split_edit_cut_key`
//!   (classified by `app::split_edit_cut_kind_for_chord`; exact `Alt`
//!   only — no `Ctrl`/`Cmd`/`Shift`, editor screen, ignored while a
//!   text field has focus): `Alt+J` makes the audio cut lead the
//!   reference (video) cut and `Alt+L` makes it trail, both by the
//!   session frame count from the reference cut — 12 frames by
//!   default (`timeline_ops::DEFAULT_SPLIT_EDIT_FRAMES`, clamped
//!   `1..=300` at apply time), never from the playhead, which only
//!   picks the edge when no same-track neighbour touches it
//!   (`timeline_ops::split_edit_cut_offset`). Plain `E` (exact plain
//!   modifiers only, classified by `app::extend_edit_for_chord` and
//!   polled by `app::poll_extend_edit_key`, same editor/text-focus
//!   gates) extends the selected edit's nearest edge to the
//!   playhead (the T2573 extend core over
//!   `timeline_ops::split_edit_extend_to`, re-chorded here in
//!   T3031 Hybrid-A). Plain `J`/`L` above stay transport shuttle,
//!   and `Ctrl/Cmd+J` above stays ToggleCollab. Plain `E` is
//!   disjoint from the `Ctrl/Cmd+E` Export chord above by modifier,
//!   and `Shift+E`/`Alt+E` (web's side-filtered extends) deliberately
//!   do not classify in v1 (D2) — neither has a row below.
//! - The multicam angle chords in `app::poll_multicam_angle_key`
//!   (classified by `app::multicam_angle_index_for_key`; plain `1`-`9`
//!   only — no modifiers or OS repeats, editor screen with the
//!   Multicam tab active, ignored while a text field has focus):
//!   digit `N` switches the multicam clip's active angle to angle `N`
//!   (while a live-cut recording pass is open, it instead appends a
//!   cut to that angle). Each digit has its own row below.
//! - The playhead keys in `app::NativeEditorApp::poll_playhead_keys`
//!   (classified by `app::playhead_key_action_for`; exact plain
//!   modifiers only — no Shift/Alt/Ctrl/Cmd, no repeats, editor
//!   screen only, ignored while a text field has focus — plus, from
//!   T2948, exact-`Shift`-only marker jumps and, from T2957,
//!   exact-`Shift` `Shift+I`/`Shift+O` go-to-loop-in/out,
//!   exact-`Alt` `Alt+X` clear-loop, from T3028 exact-
//!   `Alt+Shift` five-frame arrow-seeks, from T3039,
//!   exact-`Shift` `Shift+Q`/`Shift+W` ripple-trim aliases
//!   and, from T3053, exact-`Alt` `Alt+M` edit-marker,
//!   exact-`Cmd+Alt` `Ctrl/Cmd+Alt+M` clear-marker-at-playhead
//!   and exact-`Cmd+Alt+Shift` `Ctrl/Cmd+Alt+Shift+M`
//!   clear-all-markers exceptions, and, from T3088,
//!   exact-`Alt+Shift` `Alt+Shift+M` add-clip-marker below):
//!   plain
//!   `Up`/`Down` seek ∓5s and stop (also yielding to a focused
//!   non-timeline widget, like transport's Left/Right), plain
//!   `I`/`O` mark the loop in/out point at the playhead, plain
//!   `Q`/`W` ripple-trim the target clip's start/end to the
//!   playhead (T2915; firing regardless of non-text focus, like
//!   `I`/`O`), and plain `M` adds a marker at the playhead (T2948;
//!   likewise firing regardless of non-text focus). T2948 also adds
//!   exact-`Shift` `Shift+Up`/`Shift+Down` to jump to the
//!   previous/next marker (a marker exactly at the playhead is
//!   skipped, and with no marker in that direction nothing moves;
//!   a found target seeks and stops) — like the plain arrows they
//!   yield to a focused non-timeline widget, and any Alt/Ctrl/Cmd
//!   alongside the Shift refuses. T2957 (catalogued here T2960)
//!   adds exact-`Shift` `Shift+I`/`Shift+O` to go to the loop
//!   in/out point (seek to the stored endpoint and stop; an
//!   unset endpoint is a silent no-op) and exact-`Alt` `Alt+X`
//!   to clear both loop-range endpoints (the loop-enabled flag,
//!   playhead and playback untouched) — editor screen only, and
//!   like the other letters firing regardless of non-text focus;
//!   any Alt/Ctrl/Cmd alongside the Shift refuses the go-to
//!   chords, and any Shift/Ctrl/Cmd alongside the Alt refuses
//!   `Alt+X`, like the split-edit chords above. T2967 (catalogued
//!   here) adds exact-plain `[`/`]` previous/next edit-point jumps
//!   (web `playback.prevClip`/`playback.nextClip`) to the same poll:
//!   a hit seeks to the nearest clip start/end strictly before/
//!   after the playhead (across all tracks) and stops, a miss moves
//!   nothing, and like the other letters they fire regardless of
//!   non-text focus. Every modified bracket form is refused here
//!   (`Alt+[`/`]` ±Shift stay transport's loop-nudge chords), and
//!   the poll consumes every exact-plain bracket press before the
//!   timeline widget renders, so the widget's former plain-bracket
//!   selection cycling never fires in the running app. T3028 adds
//!   exact-`Alt+Shift` `Alt+Shift+Left`/`Alt+Shift+Right` five-frame
//!   seeks to the same poll (web's five-frame
//!   `alt+shift+arrowleft/right` nudge-edits, taken natively as
//!   playhead seeks): they seek ∓five frames at the project rate
//!   (`5 / fps`, 1/6s at 30fps) and stop, like the marker jumps —
//!   editor screen only, ignored while a text field has focus, and
//!   like the other playhead arrows yielding to a focused
//!   non-timeline widget. When the seek may dispatch the poll
//!   consumes the press (repeats included), superseding the
//!   timeline widget's former `Alt+Shift` ±1s clip-nudge rows in
//!   the timeline block above (reworded in place below, keeping
//!   their position); plain `Alt+Left`/`Right` keep their
//!   one-frame clip-nudge rows and Shift-only arrows keep
//!   transport's ±1s seeks, all disjoint by exact modifier.
//!   T3039 (T3033 audit, Option A) adds exact-`Shift` `Shift+Q`/
//!   `Shift+W` to the same poll, classifying to the same
//!   ripple-trim actions as plain `Q`/`W` (a native leniency
//!   alias — the web app binds plain `q`/`w` only and has no
//!   `Shift+Q`/`Shift+W` chord): same targets, one undo step and
//!   status strings, firing regardless of non-text focus like the
//!   plain letters; every other modified `Q`/`W` form stays
//!   unclassified.
//!   T3053 (web marker suite slice b1) adds exact-`Alt`
//!   `Alt+M` (web `tools.editMarker`: select the marker at or
//!   nearest before the playhead in the markers panel and open
//!   the markers window; with none there, `"No marker to edit"`
//!   on the status line), exact-`Cmd+Alt` `Ctrl/Cmd+Alt+M`
//!   (web `tools.clearMarker`: delete only the marker at the
//!   playhead, through the panel remove + write-back; with none
//!   there, `"No marker at the playhead"` on the status line)
//!   and exact-`Cmd+Alt+Shift` `Ctrl/Cmd+Alt+Shift+M`
//!   (web `tools.clearAllMarkers`: delete every marker through
//!   the same single write-back) — `Cmd` here is any command
//!   form (`ctrl || command || mac_cmd`), editor screen only,
//!   ignored while a text field has focus, and like plain `M`
//!   firing regardless of non-text focus. `Shift+M` and
//!   `Ctrl/Cmd+M` alone stay inert (web binds neither).
//!   T3088 adds exact-`Alt+Shift` `Alt+Shift+M` (web
//!   `tools.addClipMarker`: add a clip marker on the
//!   selected/topmost clip covering the playhead, at its source
//!   time; no covering clip → `"No clip at the playhead …"` on
//!   the status line, mirror-only → `"Clip markers need a typed
//!   project"`) — disjoint from the Cmd-bearing clear-all chord
//!   above, which requires a command form. `Ctrl/Cmd+O`
//!   stays the app-level Open chord above. The plain arrows share
//!   the single scoped `Up Arrow`/`Down Arrow` rows below with the
//!   Welcome recents navigation (the History-`Enter` sharing
//!   precedent: one row per chord, scopes named in the action), so
//!   only `I`/`O`, the T2957 `Shift+I`/`Shift+O`/`Alt+X`, `Q`/`W`,
//!   the T3039 `Shift+Q`/`Shift+W` aliases and the T2948
//!   `M`/`Shift+Up`/`Shift+Down` add rows of their
//!   own, in the loop cluster after `Shift+L` (`Shift+I`/
//!   `Shift+O`/`Alt+X` immediately after `I`/`O`, `Q`/`W`
//!   immediately after them, the `Shift+Q`/`Shift+W` alias rows
//!   immediately after `Q`/`W`, the marker rows immediately after
//!   them, with the T3053 `Alt+M`/`Ctrl/Cmd+Alt+M`/
//!   `Ctrl/Cmd+Alt+Shift+M` rows immediately after `M` and the
//!   T3088 `Alt+Shift+M` clip-marker row immediately after them);
//!   the
//!   T2967 bracket jumps add no row — their
//!   pre-existing `[`/`]` rows keep their timeline-block position
//!   below, reworded to the edit-point actions. T3028 likewise adds
//!   no row: its `Alt+Shift+Left Arrow`/`Alt+Shift+Right Arrow`
//!   rows are the pre-existing timeline-block rows reworded in
//!   place to the five-frame seeks (count unchanged). The T2952
//!   add-edit rows (next bullet) sit immediately after the marker
//!   jumps.
//! - The add-edit chords in `app::NativeEditorApp::poll_add_edit_keys`
//!   (classified by `app::add_edit_key_action_for`; Shift required,
//!   Alt never, editor screen only, no repeats, ignored while a text
//!   field has focus, firing regardless of non-text focus like the
//!   playhead letters): exact-`Shift` `Shift+K` adds an edit at the
//!   playhead on the targeted tracks (natively the tracks of the
//!   current selection, falling back to every unlocked track when
//!   nothing is targeted) and `Ctrl/Cmd+Shift+K` (any command form:
//!   `ctrl || command || mac_cmd` alongside Shift) adds an edit at
//!   the playhead on every unlocked track (T2952, web
//!   `editing.addEdit`/`editing.addEditAllTracks`; both split the
//!   clips straddling the playhead, locked tracks never split).
//!   Plain `K` stays transport's shuttle stop above and
//!   `Ctrl/Cmd+K` without Shift stays unclassified (Alt forms too:
//!   `Alt+Shift+K` never classifies); no app-level chord binds `K`
//!   in any form, so the command+Shift form cannot collide with
//!   `handle_app_shortcuts`. Their rows sit in the playhead/edit
//!   cluster after the marker jumps, before the Alt-bracket trim.
//! - This help window itself (T793, D7): plain `?` opens it, via the
//!   pure classifier [`help_open_key_pressed`] polled by `app` in
//!   `update` before the help window renders, gated by
//!   [`should_block_help_key`] so typing `?` in a text field never
//!   opens the panel. Shift is deliberately ignored
//!   for `?`: on many layouts `?` *is* `Shift+/`, and egui's
//!   `Key::Questionmark` already accounts for the layout — requiring
//!   Shift either way would break one family of layouts. The plain
//!   `Escape` close classifier [`help_close_key_pressed`] exists but
//!   is not polled by `app` yet (T2904 audit): the panel closes via
//!   its window close box / Close button, so the help close has no
//!   separate row — a second `Escape` row would duplicate the scoped
//!   `Escape` row below.
//! - Scoped widget-local handlers (listed with their scope): `Escape`
//!   cancels a voiceover countdown/recording (voiceover panel only) and
//!   returns the timeline tool to Select (timeline only, plain
//!   modifiers), `Enter` sends the AI-chat draft (AI chat panel only),
//!   steps to the next transcript search match (transcript search field
//!   only), opens the selected recent project (Welcome screen only),
//!   starts the export (export dialog output field only, gated like the
//!   Export button), creates a new bin (Media Pool new-bin name
//!   field only), and saves a version under the typed name (History
//!   window version-name field only) — all six share the single
//!   `Enter` row, as the timeline-select `Escape` shares the
//!   voiceover row —
//!   `Shift+Enter` steps to the previous transcript search match
//!   (transcript panel only; `transcript::render_transcript_panel`),
//!   plain `Backspace` deletes the selected keyframe (Keyframes panel
//!   only; `keyframes::delete_key_pressed`, plain `Delete` there too
//!   but that label is the timeline clip row above), and plain
//!   `Up`/`Down` arrows move the Welcome recents selection (Welcome
//!   screen only; `welcome::show_welcome_with_thumb_loader`) and
//!   seek ∓5s and stop in the editor (editor only;
//!   `app::poll_playhead_keys`, T2902) — both scopes share the
//!   single `Up Arrow`/`Down Arrow` rows.
//!
//! Add entries here only together with the handler that implements them.
//!
//! Rendering follows the `settings.rs` pattern: the raw-English entry
//! point [`render_shortcuts_help`] delegates to
//! [`render_shortcuts_help_with`], which takes a `t` closure mapping
//! English source strings to translations (e.g. `|key| i18n.t(key, &[])`
//! from `crate::i18n`). Key labels and action descriptions are passed
//! through `t`; dictionary misses fall back to the source string, so
//! single-letter/symbol keys normally pass through unchanged.
//!
//! Filtering (T895): [`filter_shortcuts`] is the pure row filter
//! (trimmed, case-insensitive substring over the combined
//! `key action` text; a blank query returns every row), and
//! [`ShortcutsHelpState`] carries the window's `open` flag plus the
//! search-box `query` between frames. [`render_shortcuts_help_window_with`]
//! is the stateful entry point rendering the search box; the older
//! `&mut bool` entries remain as compatibility shims showing the full
//! unfiltered list, since a bare flag has nowhere to keep typed text.
//!
//! Copy export (T1008): [`shortcuts_to_plain_text`] and
//! [`shortcuts_to_markdown`] serialise the full [`SHORTCUTS`] list for
//! pasting elsewhere. The panel's Copy buttons live in the shared
//! inner render, so both the stateful window and the legacy `&mut bool`
//! shims offer them; they always copy the full list, even when the
//! search query filters the rows on screen.
//!
//! Duplicate-chord detection (T1800): [`find_shortcut_conflicts`]
//! groups catalog rows by their trimmed, lowercased chord label
//! (the same trim/case normalization [`filter_shortcuts`] applies)
//! and reports only chords bound to more than one row, sorted by
//! chord.
//!
//! Shortcut lookup (T1847): [`shortcut_for_chord`] returns the first
//! action description bound to a chord (normalized exactly as
//! [`find_shortcut_conflicts`] normalizes), and
//! [`shortcut_chords_for_action`] returns the chord labels whose
//! action description contains a given substring.
//!
//! Shortcut count (T2141): [`shortcut_count`] returns the number of
//! rows in [`SHORTCUTS`], and [`shortcut_count_for`] returns the
//! number of rows in any [`ShortcutEntryType`] slice (so
//! `shortcut_count_for(SHORTCUTS) == shortcut_count()`).
//!
//! Guided tour (Migration 3.12.5, partial): [`HELP_TOUR_STEPS`] and
//! [`HelpTourState`] are the pure tour catalog/state (navigation
//! clamps at both ends; [`HelpTourState::finish`] records the current
//! step in `seen`). Each step's `anchor` is the real native UI label
//! a future overlay will highlight — overlay positioning in `app` is
//! a follow-up, not done here. The stateful window carries the tour
//! in [`ShortcutsHelpState::tour`] and renders it below the shortcuts
//! list via [`render_help_tour`]; the `&mut bool` shims pass a
//! throwaway tour state (same limitation as their missing search
//! query), so a tour started from a shim does not persist.

use egui::{Context, RichText, TextEdit, Ui, Window};

/// `(key, action)` rows shown in the help window, in display order.
///
/// Transport rows mirror `transport::handle_shortcuts` (including the
/// `Alt+[`/`Alt+]` loop trim), timeline rows mirror
/// `timeline::apply_timeline_editing_key_presses`, app-level rows
/// mirror `app::app_shortcut_for`/`handle_app_shortcuts` (including
/// the T2535 `Ctrl/Cmd+X`/`C`/`V` clipboard chords and the T2939
/// `Ctrl/Cmd+0` fit / `Ctrl/Cmd+I` import chords, editor only) plus
/// the `?` help opener ([`help_open_key_pressed`], polled in
/// `app::update`;
/// the plain-`Escape` [`help_close_key_pressed`] classifier is not
/// polled there, so the help close has no row of its own); the
/// `Alt+J`/`Alt+L` fixed-frame J/L-cut rows mirror
/// `app::poll_split_edit_cut_key` (T3031) and the plain `E` extend
/// row immediately after them mirrors `app::poll_extend_edit_key`
/// (T3031, the T2573 extend core re-chorded from `Alt+J`/`Alt+L`),
/// the plain `1`-`9` rows mirror `app::poll_multicam_angle_key`
/// (T2456, Multicam tab only), the `I`/`O` loop-mark, the T2957
/// exact-`Shift` `Shift+I`/`Shift+O` go-to-loop-in/out and
/// exact-`Alt` `Alt+X` clear-loop rows, and `Q`/`W`
/// ripple-trim rows (plus the T3039 exact-`Shift` `Shift+Q`/
/// `Shift+W` alias rows immediately after them) mirror
/// `app::playhead_key_action_for`/`poll_playhead_keys` (T2902/T2915/T2957/T3039,
/// editor only, in the loop cluster after `Shift+L`, the T2957
/// go-to/clear rows immediately after `I`/`O` and `Q`/`W`
/// immediately after them; the same poll's `Up`/`Down` ±5s seeks
/// share the scoped Welcome rows below rather than duplicating
/// those chords, and the T2967 plain `[`/`]` previous/next
/// edit-point jump rows — pre-existing rows reworded in place,
/// keeping their timeline-block position below; the T3028
/// exact-`Alt+Shift` five-frame seek rows likewise reword the
/// pre-existing `Alt+Shift+Left Arrow`/`Alt+Shift+Right Arrow`
/// timeline-block rows in place, immediately after the plain Alt
/// nudges), plus the T2948 `M` add-marker-at-playhead and
/// exact-`Shift` `Shift+Up Arrow`/`Shift+Down Arrow` previous/next
/// marker-jump rows immediately after the `Shift+Q`/`Shift+W`
/// alias rows in the same cluster, plus the T3053 exact-`Alt`
/// `Alt+M` edit-marker, exact-`Cmd+Alt` `Ctrl/Cmd+Alt+M`
/// clear-marker-at-playhead and exact-`Cmd+Alt+Shift`
/// `Ctrl/Cmd+Alt+Shift+M` clear-all-markers rows immediately
/// after `M` (web `tools.editMarker`/`tools.clearMarker`/
/// `tools.clearAllMarkers`), plus the T3088 exact-`Alt+Shift`
/// `Alt+Shift+M` add-clip-marker row immediately after them
/// (web `tools.addClipMarker`),
/// plus the T2952 `Shift+K` targeted-tracks and
/// `Ctrl/Cmd+Shift+K` every-unlocked-track add-edit rows (mirroring
/// `app::add_edit_key_action_for`/`poll_add_edit_keys`, editor only)
/// immediately after the marker jumps in the same cluster,
/// and the last six
/// are scoped handlers whose labels name their panel/scope (the
/// transcript next-match, Welcome recents, export-dialog, Media
/// Pool new-bin and History version-name `Enter`s share the
/// AI-chat `Enter` row, and the timeline blade-select `Escape`
/// shares the voiceover row). Timeline rows also cover the
/// plain Alt-arrow nudge, `N` snap toggle and `B`
/// blade toggle dispatched by the same timeline widget key block
/// (the `Alt+Shift`+arrow rows after the plain nudges and the
/// `[`/`]` rows between them and `N` mirror the T3028/T2967
/// playhead poll instead — see above). See
/// the module docs for the modifier-exact and gating rules behind
/// these rows.
pub static SHORTCUTS: &[(&str, &str)] = &[
    ("Space", "Play / pause"),
    ("J", "Shuttle reverse"),
    ("K", "Shuttle stop"),
    ("L", "Shuttle forward"),
    ("Alt+J", "J-cut (audio leads)"),
    ("Alt+L", "L-cut (audio trails)"),
    ("E", "Extend edit to playhead"),
    ("Shift+L", "Toggle loop"),
    ("I", "Mark loop in point at playhead (editor only)"),
    ("O", "Mark loop out point at playhead (editor only)"),
    ("Shift+I", "Go to loop in point (editor only)"),
    ("Shift+O", "Go to loop out point (editor only)"),
    ("Alt+X", "Clear loop range (editor only)"),
    ("Q", "Ripple trim start to playhead (editor only)"),
    ("W", "Ripple trim end to playhead (editor only)"),
    ("Shift+Q", "Ripple trim start to playhead (editor only)"),
    ("Shift+W", "Ripple trim end to playhead (editor only)"),
    ("M", "Add marker at playhead (editor only)"),
    (
        "Alt+M",
        "Edit the marker at or nearest before the playhead (editor only)",
    ),
    (
        "Ctrl/Cmd+Alt+M",
        "Delete the marker at the playhead (editor only)",
    ),
    (
        "Ctrl/Cmd+Alt+Shift+M",
        "Delete every marker (editor only)",
    ),
    (
        "Alt+Shift+M",
        "Add a marker to the selected clip at the playhead (editor only)",
    ),
    ("Shift+Up Arrow", "Go to previous marker (editor only)"),
    ("Shift+Down Arrow", "Go to next marker (editor only)"),
    ("Shift+K", "Add edit at playhead on targeted tracks (editor only)"),
    (
        "Ctrl/Cmd+Shift+K",
        "Add edit at playhead on every unlocked track (editor only)",
    ),
    ("Alt+[", "Expand loop in point earlier by 0.1s"),
    ("Alt+]", "Expand loop out point later by 0.1s"),
    ("Alt+Shift+[", "Expand loop in point earlier by 1s"),
    ("Alt+Shift+]", "Expand loop out point later by 1s"),
    ("Left Arrow", "Step one frame back"),
    ("Right Arrow", "Step one frame forward"),
    ("Shift+Left Arrow", "Seek back 1 second and stop"),
    ("Shift+Right Arrow", "Seek forward 1 second and stop"),
    ("Home", "Seek to start and stop"),
    ("End", "Seek to end and stop"),
    ("+ / =", "Zoom timeline in"),
    ("-", "Zoom timeline out"),
    ("Delete", "Delete selected clip"),
    (
        "Shift+Delete",
        "Ripple-delete selected clip (following same-track clips shift left by its duration)",
    ),
    ("Ctrl/Cmd+D", "Duplicate selected clip"),
    ("Ctrl/Cmd+B", "Split clip at playhead"),
    (
        "Alt+Left Arrow",
        "Nudge selected clip one frame back (timeline only)",
    ),
    (
        "Alt+Right Arrow",
        "Nudge selected clip one frame forward (timeline only)",
    ),
    (
        "Alt+Shift+Left Arrow",
        "Seek back five frames and stop (editor only)",
    ),
    (
        "Alt+Shift+Right Arrow",
        "Seek forward five frames and stop (editor only)",
    ),
    ("[", "Jump to previous edit point (editor only)"),
    ("]", "Jump to next edit point (editor only)"),
    ("N", "Toggle snap (timeline only)"),
    ("B", "Toggle Blade tool (timeline only)"),
    ("Ctrl/Cmd+O", "Open project"),
    ("Ctrl/Cmd+S", "Save project"),
    ("Ctrl/Cmd+Shift+S", "Save project as..."),
    ("Ctrl/Cmd+E", "Export MP4"),
    ("Ctrl/Cmd+Z", "Undo"),
    ("Ctrl/Cmd+Shift+Z", "Redo"),
    ("Ctrl/Cmd+Y", "Redo"),
    ("Ctrl/Cmd+N", "New project (go to Welcome)"),
    ("Ctrl/Cmd+A", "Select all clips"),
    ("Ctrl/Cmd+J", "Toggle Collaboration window"),
    ("Ctrl/Cmd+X", "Cut selected clips"),
    ("Ctrl/Cmd+C", "Copy selected clips"),
    ("Ctrl/Cmd+V", "Paste clips at playhead"),
    ("Ctrl/Cmd+0", "Fit timeline (editor only)"),
    ("Ctrl/Cmd+I", "Import media (editor only)"),
    ("1", "Switch multicam angle 1 (Multicam tab only)"),
    ("2", "Switch multicam angle 2 (Multicam tab only)"),
    ("3", "Switch multicam angle 3 (Multicam tab only)"),
    ("4", "Switch multicam angle 4 (Multicam tab only)"),
    ("5", "Switch multicam angle 5 (Multicam tab only)"),
    ("6", "Switch multicam angle 6 (Multicam tab only)"),
    ("7", "Switch multicam angle 7 (Multicam tab only)"),
    ("8", "Switch multicam angle 8 (Multicam tab only)"),
    ("9", "Switch multicam angle 9 (Multicam tab only)"),
    ("?", "Open shortcuts help"),
    (
        "Escape",
        "Cancel voiceover countdown/recording (voiceover panel only); return timeline tool to Select (timeline only)",
    ),
    (
        "Up Arrow",
        "Move Welcome recents selection up (Welcome screen only); seek back 5 seconds and stop (editor only)",
    ),
    (
        "Down Arrow",
        "Move Welcome recents selection down (Welcome screen only); seek forward 5 seconds and stop (editor only)",
    ),
    (
        "Enter",
        "Send AI chat message (AI chat panel only); next transcript search match (transcript panel only); open selected recent project (Welcome screen only); start export (export dialog output field only); create new bin (Media Pool new-bin name field only); save version (History version-name field only)",
    ),
    (
        "Shift+Enter",
        "Previous transcript search match (transcript panel only)",
    ),
    ("Backspace", "Delete selected keyframe (Keyframes panel only)"),
];

/// Persistent state for the shortcuts help window (T895): whether the
/// window is open, plus the search-box text filtering the displayed
/// rows via [`filter_shortcuts`].
///
/// There was previously no local state struct — the app owned a bare
/// `shortcuts_open: bool` and passed `&mut bool` to
/// [`render_shortcuts_help_with`]. That entry point remains as a
/// compatibility shim (full list, no search box: a `&mut bool` cannot
/// retain a query between frames); the app should hold one of these
/// and call [`render_shortcuts_help_window_with`] so typed queries
/// persist.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ShortcutsHelpState {
    /// Whether the help window is showing (its close box binds here).
    pub open: bool,
    /// Raw search-box text; blank (after trimming) shows every row.
    pub query: String,
    /// Guided-tour state (Migration 3.12.5, partial): `current` is
    /// `Some(step)` while the tour section below the shortcuts list
    /// is showing that step; `None` shows the "Take a tour" button.
    pub tour: HelpTourState,
}

/// Rows of [`SHORTCUTS`] matching `query` (T895), in display order.
///
/// The query is trimmed and lowercased, then matched as a substring of
/// each row's combined `"{key} {action}"` text (also lowercased), so
/// matching is case-insensitive and can hit the key label (`"ctrl"`),
/// the action (`"redo"`), or text spanning the join. A blank query
/// returns every row; a query matching nothing returns an empty vec
/// (the panel renders its "No shortcuts match" label).
pub fn filter_shortcuts(query: &str) -> Vec<(&'static str, &'static str)> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return SHORTCUTS.to_vec();
    }
    SHORTCUTS
        .iter()
        .copied()
        .filter(|(key, action)| format!("{key} {action}").to_lowercase().contains(&needle))
        .collect()
}

/// Serialise every [`SHORTCUTS`] row as plain text (T1008), for pasting
/// into notes, docs, or bug reports outside the panel.
///
/// The first line is the header `OpenEditor Native shortcuts (N)`
/// (with `N` = `SHORTCUTS.len()`), followed by one `Key — Action` line
/// per row, in display order. Lines are joined by `\n` with no
/// trailing newline, so the output has exactly `SHORTCUTS.len() + 1`
/// lines.
pub fn shortcuts_to_plain_text() -> String {
    // The const list is the panel's source of truth and is non-empty
    // by construction (asserted in the tests); a header-only export
    // would mean that invariant broke.
    assert!(!SHORTCUTS.is_empty(), "SHORTCUTS must not be empty");
    let mut out = format!("OpenEditor Native shortcuts ({})", SHORTCUTS.len());
    for (key, action) in SHORTCUTS {
        out.push_str(&format!("\n{key} — {action}"));
    }
    out
}

/// Serialise every [`SHORTCUTS`] row as a Markdown table (T1008), for
/// pasting into docs or issues.
///
/// The first line is the header `| Key | Action |`, the second is the
/// separator row `| --- | --- |`, then one `| Key | Action |` line per
/// row, in display order. Lines are joined by `\n` with no trailing
/// newline, so the output has exactly `SHORTCUTS.len() + 2` lines.
pub fn shortcuts_to_markdown() -> String {
    assert!(!SHORTCUTS.is_empty(), "SHORTCUTS must not be empty");
    let mut out = String::from("| Key | Action |\n| --- | --- |");
    for (key, action) in SHORTCUTS {
        out.push_str(&format!("\n| {key} | {action} |"));
    }
    out
}

/// One row of the shortcuts catalog: `(chord label, action description)`.
///
/// This is the representation [`SHORTCUTS`] already uses — there is
/// no separate key/modifiers struct in this file: the first element
/// is the fully composed chord label, with modifiers joined by
/// `+` (e.g. `"Ctrl/Cmd+Shift+S"`, `"Alt+Shift+Left Arrow"`, and
/// the unmodified `"Space"`), and the second is its action
/// description. The alias names that tuple so
/// [`find_shortcut_conflicts`] can accept [`SHORTCUTS`] directly.
pub type ShortcutEntryType = (&'static str, &'static str);

/// A chord bound to more than one catalog row (T1800).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutConflict {
    /// Normalized chord label: trimmed and lowercased (see
    /// [`find_shortcut_conflicts`]).
    pub chord: String,
    /// Action descriptions of every row bound to `chord`, in the
    /// order the rows appear in the input entries.
    pub descriptions: Vec<String>,
}

/// Group `entries` by normalized chord label and report the chords
/// bound to more than one row (T1800), sorted by chord.
///
/// There is no chord-formatting helper in this file to reuse and
/// no separate key/modifiers fields to compose: each entry's first
/// element (see [`ShortcutEntryType`]) is already the composed
/// chord label, e.g. `"Ctrl/Cmd+Shift+S"`. Normalization follows
/// the catalog's existing convention — the same trim + lowercase
/// [`filter_shortcuts`] applies to its query — so `"Ctrl/Cmd+S"`,
/// `"ctrl/cmd+s"` and `" Ctrl/Cmd+S "` all group together (internal
/// spacing such as the `"+ / ="` zoom label is part of the label
/// and is left as-is). Only groups with more than one entry are
/// reported; singleton chords are omitted. Within a conflict,
/// descriptions keep input order.
pub fn find_shortcut_conflicts(entries: &[ShortcutEntryType]) -> Vec<ShortcutConflict> {
    use std::collections::BTreeMap;

    // BTreeMap iteration is in sorted chord order, so the result
    // comes out sorted by chord with no separate sort pass.
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for &(key, action) in entries {
        grouped
            .entry(key.trim().to_lowercase())
            .or_default()
            .push(action.to_owned());
    }
    grouped
        .into_iter()
        .filter(|(_, descriptions)| descriptions.len() > 1)
        .map(|(chord, descriptions)| ShortcutConflict {
            chord,
            descriptions,
        })
        .collect()
}

/// First action description bound to `chord` in `entries` (T1847),
/// or `None` when no row matches.
///
/// Both `chord` and each entry's chord label are normalized with
/// the exact rule [`find_shortcut_conflicts`] uses — `trim()` then
/// `to_lowercase()` (internal spacing such as the `"+ / ="` zoom
/// label is left as-is) — so `"Ctrl/Cmd+S"`, `"ctrl/cmd+s"` and
/// `" Ctrl/Cmd+S "` all match the same row. Matching is whole-label
/// equality after normalization, not substring: `"Ctrl/Cmd+Shift"`
/// matches nothing even though `"Ctrl/Cmd+Shift+S"` exists. When
/// several rows share the normalized chord (a conflict in
/// [`find_shortcut_conflicts`] terms), the first row in input
/// order wins and later duplicates are ignored.
pub fn shortcut_for_chord(
    entries: &[ShortcutEntryType],
    chord: &str,
) -> Option<&'static str> {
    let needle = chord.trim().to_lowercase();
    entries
        .iter()
        .find(|(key, _)| key.trim().to_lowercase() == needle)
        .map(|(_, action)| *action)
}

/// Chord labels of the rows in `entries` whose action description
/// contains `action_substring` (T1847), in input order.
///
/// The substring is trimmed and lowercased and each action text is
/// lowercased, so matching is case-insensitive (with surrounding
/// whitespace ignored); only the action text is searched, never
/// the chord labels. One label is returned per matching row, so
/// duplicate rows yield duplicate labels. A blank (after trimming)
/// substring is contained in every action, so it returns every
/// row's chord, mirroring [`filter_shortcuts`]' blank-query rule;
/// a substring matching nothing returns an empty vec.
pub fn shortcut_chords_for_action(
    entries: &[ShortcutEntryType],
    action_substring: &str,
) -> Vec<&'static str> {
    let needle = action_substring.trim().to_lowercase();
    entries
        .iter()
        .filter(|(_, action)| action.to_lowercase().contains(&needle))
        .map(|(key, _)| *key)
        .collect()
}

/// Number of rows in the [`SHORTCUTS`] catalog (T2141).
///
/// This is exactly `SHORTCUTS.len()` — the count of `(chord, action)`
/// rows the help window displays — exposed as a named helper so
/// callers need not reach for the static directly. The catalog is
/// non-empty by construction (asserted in the tests), so the result
/// is always greater than zero for the shipped catalog.
pub fn shortcut_count() -> usize {
    SHORTCUTS.len()
}

/// Number of rows in `entries` (T2141): exactly `entries.len()`.
///
/// `entries` uses the [`ShortcutEntryType`] alias (T1800) — the
/// `(chord label, action description)` tuple [`SHORTCUTS`] already
/// uses — so `shortcut_count_for(SHORTCUTS)` is
/// [`shortcut_count`]() and any synthetic catalog can be counted the
/// same way. This counts rows as given: every entry counts once,
/// including duplicates (unlike [`find_shortcut_conflicts`], which
/// groups by chord), and an empty slice counts as zero. No
/// filtering or normalization is applied.
pub fn shortcut_count_for(entries: &[ShortcutEntryType]) -> usize {
    entries.len()
}

/// Whether a key press should open this help window (T793, D7): plain
/// `?` — `egui::Key::Questionmark` with no `Ctrl`/`Alt`/`Cmd` (`command`
/// or `mac_cmd`).
///
/// Shift is deliberately *not* required in either direction. On many
/// layouts `?` is `Shift+/`, so egui reports `Key::Questionmark` with
/// `shift == true`; on layouts where `?` is an unshifted key it reports
/// the same `Key::Questionmark` with `shift == false`. egui's key
/// already accounts for the layout, so requiring — or forbidding —
/// Shift would break one family of layouts. Only the
/// `ctrl`/`alt`/`command`/`mac_cmd` modifiers disqualify the press
/// (mirroring the transport/app chord rules, where those combos belong
/// to other handlers and must not fall through to plain-key actions).
///
/// Pure classifier: the caller (`app::update`, via the integrator
/// snippet) polls it per key-press event and sets its
/// `shortcuts_open` flag; gate the poll with [`should_block_help_key`]
/// so typing `?` into a text field does not open the panel.
pub fn help_open_key_pressed(key: egui::Key, modifiers: egui::Modifiers) -> bool {
    key == egui::Key::Questionmark
        && !modifiers.ctrl
        && !modifiers.alt
        && !modifiers.command
        && !modifiers.mac_cmd
}

/// Whether a key press should close this help window (T793, D7): plain
/// `Escape` — `egui::Key::Escape` with no `Ctrl`/`Alt`/`Cmd` (`command`
/// or `mac_cmd`), mirroring the voiceover panel's Esc-cancel precedent
/// (`voiceover.rs`: `key_pressed(Key::Escape)` cancels the
/// countdown/recording) but with the app-level modifier guard the
/// transport/app chords use, so a modified Escape never closes the
/// panel. Shift is ignored, as in [`help_open_key_pressed`]'s rule.
///
/// Pure classifier defined for a future `app::update` poll alongside
/// [`help_open_key_pressed`] (T2904 audit: `app` does not currently
/// poll it — only the opener is polled, in `poll_help_open_key` — so
/// the panel actually closes via its window close box / Close
/// button). Gate a future poll with [`should_block_help_key`] too,
/// like the opener. The panel has no separate `Escape` row in
/// [`SHORTCUTS`]: its key label would duplicate the scoped
/// voiceover-`Escape` row (the uniqueness the tests enforce), and the
/// module docs describe the unpolled close classifier instead.
pub fn help_close_key_pressed(key: egui::Key, modifiers: egui::Modifiers) -> bool {
    key == egui::Key::Escape
        && !modifiers.ctrl
        && !modifiers.alt
        && !modifiers.command
        && !modifiers.mac_cmd
}

/// Whether the widget currently holding keyboard focus is a text-editing
/// widget (T2272): the only focus state that blocks app-level shortcuts.
///
/// egui 0.29.1's [`Context::wants_keyboard_input`] is simply
/// `focused().is_some()` (`egui/src/context.rs`), i.e. *any* focused
/// widget counts — a button, slider or canvas retaining focus after a
/// click would therefore suppress every app chord and the `?` help key
/// until focus cleared. A real `TextEdit` (and anything embedding one,
/// e.g. `DragValue`) instead stores a persisted `TextEditState` under
/// its focus id every frame it is created (`text_edit/builder.rs`:
/// `state.store(...)` in egui 0.29.1), so probing for that state under
/// the focused id distinguishes text focus from non-text focus — the
/// same probe as transport's private `focused_is_text_edit`
/// (`transport.rs`, T962; lifting that probe to `pub(crate)` and sharing
/// it is a dedupe follow-up). A miss (no such state) safely reads as
/// non-text. `pub(crate)` for `app::handle_app_shortcuts`, which already
/// depends on this module; this module stays a leaf (no `app` import),
/// so there is no cycle.
pub(crate) fn focused_widget_is_text_edit(ctx: &egui::Context) -> bool {
    match ctx.memory(|m| m.focused()) {
        Some(focused_id) => {
            egui::widgets::text_edit::TextEditState::load(ctx, focused_id).is_some()
        }
        None => false,
    }
}

/// Whether the `?`/`Escape` help keys must be suppressed for this frame
/// (T793, D7; T2272): exactly [`focused_widget_is_text_edit`].
///
/// This is the text-field gate the other shortcut handlers apply
/// (`transport::handle_shortcuts`, `app::handle_app_shortcuts`): while
/// a *text* field has focus, `?` is ordinary typed text and `Escape`
/// belongs to the field, so neither may open/close this panel, whereas
/// a focused button/slider/canvas no longer suppresses `?` (egui 0.29's
/// [`Context::wants_keyboard_input`] is any-focus, not text-only, so it
/// cannot serve as this guard). Kept as a named wrapper so the
/// integrator's `app::update` poll reads as one documented gate.
pub fn should_block_help_key(ctx: &egui::Context) -> bool {
    focused_widget_is_text_edit(ctx)
}

/// One step of the guided help tour (Migration 3.12.5, partial).
///
/// `anchor` is the real native UI label a future overlay will
/// highlight to point at the relevant panel or control; overlay
/// positioning in `app` is a follow-up — this data only names the
/// label (e.g. `"Import media"`, `"Timeline"`, `"Inspector"`,
/// `"Export MP4..."`), it does not position anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelpTourStep {
    /// Stable, unique step id (recorded in [`HelpTourState::seen`]).
    pub id: &'static str,
    /// Short heading shown for the step.
    pub title: &'static str,
    /// Explanatory copy shown under the title.
    pub body: &'static str,
    /// Exact native UI label this step refers to (for a future
    /// highlight overlay; unused by the in-panel render).
    pub anchor: &'static str,
}

/// The guided-tour steps, in display order (Migration 3.12.5,
/// partial): welcome/import, timeline basics, preview transport,
/// inspector, export. Copy names the real native UI labels it
/// refers to — the welcome screen's `"OpenEditor"` heading and
/// `"New project"` label, the `"Media Pool"` panel's `"Import
/// media"` button (`media_pool`), the `"Timeline"` heading
/// (`app`), the preview's `"Play"`/`"Pause"` and `"Step -"` /
/// `"Step +"` buttons (`preview`), the `"Inspector"` heading
/// (`inspector`), and File > `"Export MP4..."` plus the
/// `"Export Video"` save dialog / `"Export"` button (`app`,
/// `export_dialog`).
pub const HELP_TOUR_STEPS: &[HelpTourStep] = &[
    HelpTourStep {
        id: "welcome-import",
        title: "Welcome and import",
        body: "Start on the welcome screen under the \"OpenEditor\" heading: create a \"New project\" or open a recent project. In the editor, use the \"Media Pool\" panel and its \"Import media\" button to bring media in.",
        anchor: "Import media",
    },
    HelpTourStep {
        id: "timeline-basics",
        title: "Timeline basics",
        body: "The \"Timeline\" panel at the bottom holds your clips left to right. Select a clip, drag it along its track, and use the playhead to position edits; hover or focus the timeline canvas for its keyboard shortcuts.",
        anchor: "Timeline",
    },
    HelpTourStep {
        id: "preview-transport",
        title: "Preview transport",
        body: "The central preview plays the timeline at the playhead. Use its \"Play\"/\"Pause\" button, or \"Step -\"/\"Step +\" to move one frame at a time; Space toggles playback.",
        anchor: "Play",
    },
    HelpTourStep {
        id: "inspector",
        title: "Inspector",
        body: "Select a clip and edit its properties in the right-hand \"Inspector\" panel. With nothing selected it shows \"No clip selected.\"",
        anchor: "Inspector",
    },
    HelpTourStep {
        id: "export",
        title: "Export",
        body: "When the edit is ready, choose File > \"Export MP4...\" (Ctrl+E), then pick the destination in the \"Export Video\" save dialog and confirm with the \"Export\" button.",
        anchor: "Export MP4...",
    },
];

/// State of the guided help tour (Migration 3.12.5, partial): the
/// step currently showing (`None` = tour not showing) plus the ids
/// of steps the user finished on ([`finish`](Self::finish)),
/// deduplicated, in the order finished.
///
/// Navigation clamps instead of wrapping or overflowing: `next` at
/// the last step and `prev` at the first step stay put, and a
/// hand-set out-of-range `current` resolves to the last step.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HelpTourState {
    /// Index into [`HELP_TOUR_STEPS`] of the showing step, or
    /// `None` when the tour is not showing.
    pub current: Option<usize>,
    /// Ids of steps finished via [`finish`](Self::finish), in
    /// order, without duplicates.
    pub seen: Vec<String>,
}

impl HelpTourState {
    /// `current` clamped into the catalog: `None` stays `None`, an
    /// out-of-range index resolves to the last step.
    fn resolved_index(&self) -> Option<usize> {
        if HELP_TOUR_STEPS.is_empty() {
            return None;
        }
        self.current
            .map(|index| index.min(HELP_TOUR_STEPS.len() - 1))
    }

    /// Begin (or restart) the tour at the first step. Does not
    /// clear [`seen`](Self::seen).
    pub fn start(&mut self) {
        if !HELP_TOUR_STEPS.is_empty() {
            self.current = Some(0);
        }
    }

    /// The step currently showing, with `current` clamped into the
    /// catalog; `None` when the tour is not showing.
    pub fn current_step(&self) -> Option<&'static HelpTourStep> {
        self.resolved_index()
            .and_then(|index| HELP_TOUR_STEPS.get(index))
    }

    /// Advance one step: from `None` this starts the tour at the
    /// first step; at the last step it stays put (no wrap, no
    /// auto-finish — call [`finish`](Self::finish)).
    pub fn next(&mut self) {
        if HELP_TOUR_STEPS.is_empty() {
            self.current = None;
            return;
        }
        self.current = Some(match self.resolved_index() {
            None => 0,
            Some(index) => (index + 1).min(HELP_TOUR_STEPS.len() - 1),
        });
    }

    /// Go back one step: at the first step it stays put, and from
    /// `None` it stays `None` (back cannot start the tour).
    pub fn prev(&mut self) {
        self.current = self.resolved_index().map(|index| index.saturating_sub(1));
    }

    /// Finish the tour: record the current step's id in
    /// [`seen`](Self::seen) (once, even on repeated calls) and hide
    /// the tour (`current` becomes `None`). From `None` it records
    /// nothing.
    pub fn finish(&mut self) {
        if let Some(step) = self.current_step() {
            if !self.seen.iter().any(|seen| seen == step.id) {
                self.seen.push(step.id.to_owned());
            }
        }
        self.current = None;
    }

    /// Skip the tour: hide it (`current` becomes `None`) without
    /// recording the current step as seen.
    pub fn skip(&mut self) {
        self.current = None;
    }

    /// Forget the tour entirely: hide it and clear
    /// [`seen`](Self::seen).
    pub fn reset(&mut self) {
        self.current = None;
        self.seen.clear();
    }

    /// Whether the showing step is the first step.
    pub fn is_first(&self) -> bool {
        self.resolved_index() == Some(0)
    }

    /// Whether the showing step is the last step.
    pub fn is_last(&self) -> bool {
        !HELP_TOUR_STEPS.is_empty()
            && self.resolved_index() == Some(HELP_TOUR_STEPS.len() - 1)
    }
}

/// `(current, total)` tour progress (Migration 3.12.5, partial):
/// `total` is the len of [`HELP_TOUR_STEPS`]; `current` is the 1-based
/// index of the showing step, or `0` when the tour is not showing.
/// An out-of-range `current` clamps to the last step.
pub fn tour_progress(state: &HelpTourState) -> (usize, usize) {
    let total = HELP_TOUR_STEPS.len();
    let current = state.resolved_index().map_or(0, |index| index + 1);
    (current, total)
}

/// Render the guided tour into `ui` (Migration 3.12.5, partial).
///
/// While [`state.current`](HelpTourState::current) is `Some`, this
/// shows the current step's title and body, a `"Step n of m"`
/// progress label, and Back / Next / Finish / Skip buttons (Back
/// disabled on the first step, Next disabled on the last; Finish
/// records the step as seen via [`HelpTourState::finish`], Skip
/// hides the tour via [`HelpTourState::skip`]). When the tour is
/// not showing, this shows a single "Take a tour" button that
/// starts it at the first step. Overlay highlighting of a step's
/// `anchor` in the main window is a follow-up; this render is
/// in-panel only.
pub fn render_help_tour(ui: &mut Ui, state: &mut HelpTourState) {
    let Some(step) = state.current_step() else {
        if ui.button("Take a tour").clicked() {
            state.start();
        }
        return;
    };
    let (current, total) = tour_progress(state);
    ui.label(RichText::new(step.title).strong());
    ui.label(step.body);
    ui.label(format!("Step {current} of {total}"));
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!state.is_first(), egui::Button::new("Back"))
            .clicked()
        {
            state.prev();
        }
        if ui
            .add_enabled(!state.is_last(), egui::Button::new("Next"))
            .clicked()
        {
            state.next();
        }
        if ui.button("Finish").clicked() {
            state.finish();
        }
        if ui.button("Skip").clicked() {
            state.skip();
        }
    });
}

/// Show the shortcuts help window with raw English strings.
///
/// `open` is bound to the window's close box: while it is `false` this
/// is a no-op, and closing the window (close box or the Close button)
/// sets it to `false`.
///
/// Compatibility shim (T895): a bare `&mut bool` has nowhere to keep
/// the search query (or, Migration 3.12.5, the guided-tour state)
/// between frames, so this entry renders the full unfiltered list
/// with no search box and a throwaway tour state. Prefer
/// [`render_shortcuts_help_window`] with a [`ShortcutsHelpState`] so
/// the filter (and tour) persists.
pub fn render_shortcuts_help(ctx: &Context, open: &mut bool) {
    render_shortcuts_help_with(ctx, open, &|key: &str| key.to_owned());
}

/// Show the shortcuts help window, translating displayed strings with `t`.
///
/// `t` maps an English source string to its translation (e.g.
/// `&|key| i18n.t(key, &[])`); pass `&|key| key.to_owned()` for raw
/// English. See [`render_shortcuts_help`] for the `open` behaviour —
/// and for why this `&mut bool` shim has no search box (T895): use
/// [`render_shortcuts_help_window_with`] with a [`ShortcutsHelpState`]
/// for the filtered panel.
pub fn render_shortcuts_help_with(ctx: &Context, open: &mut bool, t: &dyn Fn(&str) -> String) {
    // Throwaway tour state for this frame only (Migration 3.12.5,
    // partial): same shim limitation as the missing search query —
    // a tour started here does not persist. Use
    // [`render_shortcuts_help_window_with`] for a persistent tour.
    let mut tour = HelpTourState::default();
    render_shortcuts_help_inner(ctx, open, None, &mut tour, t);
}

/// Show the shortcuts help window with raw English strings, keeping
/// the search query in `state` (T895).
///
/// `state.open` drives the window's close box exactly like the `open`
/// flag of [`render_shortcuts_help`]; `state.query` backs the search
/// box at the top of the panel and filters the rows via
/// [`filter_shortcuts`] (a blank query shows every row; a query with
/// no matches shows a "No shortcuts match" label). The caller owns
/// `state` (e.g. a field on the app struct) so typed text persists
/// across frames; `state.tour` likewise carries the guided-tour
/// step/seen history between frames (rendered below the list).
pub fn render_shortcuts_help_window(ctx: &Context, state: &mut ShortcutsHelpState) {
    render_shortcuts_help_window_with(ctx, state, &|key: &str| key.to_owned());
}

/// Show the shortcuts help window, translating displayed strings with
/// `t`, keeping the search query in `state.query` (T895).
///
/// `t` maps an English source string to its translation (e.g.
/// `&|key| i18n.t(key, &[])`); pass `&|key| key.to_owned()` for raw
/// English. See [`render_shortcuts_help_window`] for the state and
/// query behaviour.
pub fn render_shortcuts_help_window_with(
    ctx: &Context,
    state: &mut ShortcutsHelpState,
    t: &dyn Fn(&str) -> String,
) {
    let ShortcutsHelpState {
        open,
        query,
        tour,
    } = state;
    render_shortcuts_help_inner(ctx, open, Some(query), tour, t);
}

/// Shared rendering behind the `&mut bool` shims and the stateful
/// [`render_shortcuts_help_window_with`]; `query` is `Some` only for
/// the latter, which is the only path showing the search box (a shim
/// has nowhere persistent to store the typed text).
fn render_shortcuts_help_inner(
    ctx: &Context,
    open: &mut bool,
    mut query: Option<&mut String>,
    tour: &mut HelpTourState,
    t: &dyn Fn(&str) -> String,
) {
    if !*open {
        return;
    }

    // The Close button cannot write `*open` directly: the `Window`
    // already holds the `&mut bool` for its close box. Flag it here and
    // apply it once `show` (and the window) has returned.
    let mut close_requested = false;
    Window::new(t("Keyboard Shortcuts"))
        .id(egui::Id::new("openeditor.shortcuts"))
        .open(open)
        .default_width(380.0)
        .show(ctx, |ui| {
            // Search box at the panel top (T895). The query is
            // snapshotted (cloned) after the edit widget runs, so the
            // grid below filters by this frame's text — edits and
            // Clear apply immediately — without holding the
            // `&mut String` borrow across the grid.
            let mut query_string = String::new();
            if let Some(query) = &mut query {
                ui.horizontal(|ui| {
                    ui.label(t("Search:"));
                    ui.add(
                        TextEdit::singleline(&mut **query)
                            .hint_text(t("Filter shortcuts"))
                            .desired_width(200.0),
                    );
                    if !query.is_empty() && ui.button(t("Clear")).clicked() {
                        query.clear();
                    }
                });
                ui.add_space(4.0);
                query_string = (**query).clone();
            }
            let filtered = filter_shortcuts(&query_string);

            egui::Grid::new("shortcuts_help_grid")
                .num_columns(2)
                .spacing([16.0, 4.0])
                .show(ui, |ui| {
                    ui.label(RichText::new(t("Shortcut")).strong());
                    ui.label(RichText::new(t("Action")).strong());
                    ui.end_row();
                    if filtered.is_empty() {
                        ui.label(t("No shortcuts match"));
                        ui.end_row();
                    }
                    for &(key, action) in &filtered {
                        ui.monospace(t(key));
                        ui.label(t(action));
                        ui.end_row();
                    }
                });

            ui.separator();
            // Guided tour (Migration 3.12.5, partial): below the
            // shortcuts list. While `tour.current` is `Some` this
            // renders the current step (title/body, "Step n of m"
            // progress, Back/Next/Finish/Skip buttons); otherwise
            // the "Take a tour" button that starts the tour.
            render_help_tour(ui, &mut *tour);
            ui.add_space(4.0);
            // Modifier-exact and gating rules (T754): timeline keys need
            // the canvas hovered/focused (and a selection for
            // Delete/Duplicate); extra modifiers do not fall through to
            // the plain actions above.
            ui.label(t(
                "Timeline keys only work while the timeline canvas is hovered or focused; Delete, Shift+Delete, Duplicate and the Alt-arrow nudges also need a selected clip (Split, B and N do not).",
            ));
            ui.label(t(
                "Modifiers are exact: Ctrl+Shift+D does nothing (not duplicate), Alt+Left/Right (+Shift) nudge the selected timeline clip, Alt+[ / Alt+] (+Shift) expand the loop trim in transport and Alt+J / Alt+L (exact Alt only) make the fixed-frame J-cut / L-cut in the editor (the audio cut leads / trails the reference cut by the session frame count, 12 frames by default) while plain E (exact plain only) extends the selected edit to the playhead in the editor, Shift+I / Shift+O (exact Shift only) go to the loop in/out point and Alt+X (exact Alt only) clears the loop range in the editor, Shift+K (exact Shift only) adds an edit at the playhead on targeted tracks and Ctrl/Cmd+Shift+K on every unlocked track in the editor, other Alt combinations trigger none of these shortcuts, and Ctrl/Cmd+= / Ctrl/Cmd+- do not zoom (use + / = and -).",
            ));
            ui.label(t(
                "Shortcuts are ignored while a text field has keyboard focus.",
            ));
            ui.separator();
            // Copy export (T1008): both buttons copy the full list via
            // `ctx.copy_text` (the captions/ai_chat panel pattern).
            // They live in this shared inner render, so the stateful
            // window and the legacy `&mut bool` shims alike offer
            // them; the copies always cover every row, even when the
            // search query filters the grid above.
            ui.horizontal(|ui| {
                if ui.button(t("Copy as text")).clicked() {
                    ui.ctx().copy_text(shortcuts_to_plain_text());
                }
                if ui.button(t("Copy as Markdown")).clicked() {
                    ui.ctx().copy_text(shortcuts_to_markdown());
                }
                if ui.button(t("Close")).clicked() {
                    close_requested = true;
                }
            });
        });

    if close_requested {
        *open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_key(key: &str) -> bool {
        SHORTCUTS.iter().any(|(k, _)| *k == key)
    }

    #[test]
    fn shortcuts_list_is_non_empty_and_well_formed() {
        assert!(!SHORTCUTS.is_empty());
        // 35 transport/playhead/add-edit (17 pre-T2902 incl. Shift+L /
        // Shift+arrows + the 4 Alt-bracket loop-trim rows, + the
        // T2902 `I`/`O` loop-mark rows + the T2915 `Q`/`W`
        // ripple-trim rows + the 2 T3039 exact-Shift `Shift+Q`/
        // `Shift+W` alias rows + the T2948 `M` add-marker and
        // `Shift+Up`/`Shift+Down` marker-jump rows + the 3 T3053
        // marker edit/clear rows (`Alt+M` edit, `Ctrl/Cmd+Alt+M`
        // clear-at, `Ctrl/Cmd+Alt+Shift+M` clear-all, editor only)
        // + the T3088 `Alt+Shift+M` clip-marker row (editor only)
        // + the 3 T2957
        // go-to/clear rows (`Shift+I`/`Shift+O` go to loop
        // in/out, `Alt+X` clears the loop range, editor only) in
        // the loop cluster + the 2 T2952 add-edit rows (`Shift+K`
        // targeted tracks, `Ctrl/Cmd+Shift+K` every unlocked track,
        // editor only) after the marker jumps) + 3 split-edit (the
        // 2 fixed-frame J/L-cuts Alt+J/Alt+L + the plain-`E` extend
        // immediately after them, T3031 Hybrid-A re-chording the
        // T2573 Alt+J/Alt+L extend) + 12
        // timeline-block (4 editing + 2 plain Alt-arrow nudges + 2
        // T3028 Alt+Shift five-frame seeks — pre-existing rows
        // reworded in place, count unchanged — + `[`/`]`
        // T2967 edit-point jumps, formerly selection cycling, + `N`
        // snap, T1240 audit, + `B` blade toggle) +
        // 16 app-level (7 pre-existing file/edit chords incl. both
        // Redo chords + the 3 T2190 chords N/A/J, + the 3 T2535
        // clipboard chords X/C/V, + the T793 `?` help opener, + the
        // 2 T2939 fit/import chords `0`/`I`, editor only) + 9
        // multicam digit rows (`1`-`9`, T2456/T2904) + 6 scoped
        // (Escape incl. the timeline blade-select scope, Up/Down
        // Welcome recents incl. the T2902 editor ±5s seek scopes,
        // Enter incl. the transcript/Welcome/export/Media
        // Pool/History scopes, Shift+Enter transcript prev,
        // Backspace keyframes). The T2902 plain arrows add no rows:
        // they share the Up/Down rows (the T2948 Shift+arrows are
        // distinct chords with their own rows).
        assert_eq!(SHORTCUTS.len(), 81);
        for (key, action) in SHORTCUTS {
            assert!(!key.trim().is_empty(), "empty key label");
            assert!(!action.trim().is_empty(), "empty action for key {key:?}");
        }
        // No duplicate key labels, so the table cannot confuse the reader.
        for (index, (key, _)) in SHORTCUTS.iter().enumerate() {
            assert!(
                SHORTCUTS.iter().skip(index + 1).all(|(later, _)| later != key),
                "duplicate shortcut key label: {key:?}"
            );
        }
    }

    #[test]
    fn shortcuts_contain_space_and_jkl_entries() {
        for key in ["Space", "J", "K", "L"] {
            assert!(has_key(key), "missing shortcut entry for {key:?}");
        }
        // The Space/J/K/L actions name their transport behaviour.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_default()
        };
        assert_eq!(action_for("Space"), "Play / pause");
        assert_eq!(action_for("J"), "Shuttle reverse");
        assert_eq!(action_for("K"), "Shuttle stop");
        assert_eq!(action_for("L"), "Shuttle forward");
        // T2573/T3031: the exact-Alt forms are the fixed-frame
        // split-edit J/L-cuts (audio leads / trails the reference
        // cut by the session frame count, 12 frames by default),
        // not shuttle and no longer extends; plain J/L above keep
        // the shuttle actions. Plain `E` (exact plain only) carries
        // the extend-to-playhead behaviour re-chorded here (T3031).
        assert_eq!(action_for("Alt+J"), "J-cut (audio leads)");
        assert_eq!(action_for("Alt+L"), "L-cut (audio trails)");
        assert_eq!(action_for("E"), "Extend edit to playhead");
    }

    #[test]
    fn shortcuts_mirror_implemented_keys_only() {
        // transport::handle_shortcuts: frame step, Home/End, zoom, the
        // exact-modifier Shift chords (toggle loop, ±1s seek), and the
        // Alt-bracket loop trim (`loop_nudge_key`: Alt required,
        // Shift = x10 expand); plus the T2902 app playhead poll's
        // plain `I`/`O` loop marks, the T2915 plain `Q`/`W`
        // ripple trims plus the T3039 exact-Shift `Shift+Q`/
        // `Shift+W` aliases (same actions), the T2948 plain `M` add-marker plus
        // exact-Shift `Shift+Up`/`Shift+Down` marker jumps, the
        // T3053 exact-Alt `Alt+M` edit-marker and exact-`Cmd+Alt`
        // clear-marker chords, the T3088 exact-`Alt+Shift`
        // `Alt+Shift+M` add-clip-marker chord, and
        // the T2957 exact-Shift `Shift+I`/`Shift+O` go-to-loop-
        // in/out plus exact-Alt `Alt+X` clear-loop chords
        // (`playhead_key_action_for`), which sit in the loop
        // cluster after `Shift+L` (`Shift+I`/`Shift+O`/`Alt+X`
        // immediately after `I`/`O`, `Q`/`W` immediately after
        // them, the T3039 `Shift+Q`/`Shift+W` alias rows
        // immediately after `Q`/`W`, the marker rows immediately
        // after them; the
        // plain ±5s arrow seeks share the scoped Up/Down rows,
        // asserted below); plus the T2952 add-edit poll's
        // exact-Shift `Shift+K` targeted-tracks and
        // command+Shift `Ctrl/Cmd+Shift+K` every-unlocked-track
        // chords (`add_edit_key_action_for`/`poll_add_edit_keys`,
        // Alt never, plain `K` staying transport shuttle-stop),
        // immediately after the marker jumps in the same cluster.
        for key in [
            "Left Arrow",
            "Right Arrow",
            "Shift+Left Arrow",
            "Shift+Right Arrow",
            "Shift+L",
            "I",
            "O",
            "Shift+I",
            "Shift+O",
            "Alt+X",
            "Q",
            "W",
            "Shift+Q",
            "Shift+W",
            "M",
            "Alt+M",
            "Ctrl/Cmd+Alt+M",
            "Ctrl/Cmd+Alt+Shift+M",
            "Alt+Shift+M",
            "Shift+Up Arrow",
            "Shift+Down Arrow",
            "Shift+K",
            "Ctrl/Cmd+Shift+K",
            "Alt+[",
            "Alt+]",
            "Alt+Shift+[",
            "Alt+Shift+]",
            "Home",
            "End",
            "+ / =",
            "-",
        ] {
            assert!(has_key(key), "missing transport shortcut {key:?}");
        }
        // timeline.rs editing keys: plain Delete vs Shift+Delete ripple.
        for key in ["Delete", "Shift+Delete", "Ctrl/Cmd+D", "Ctrl/Cmd+B"] {
            assert!(has_key(key), "missing timeline shortcut {key:?}");
        }
        // app.rs split-edit polls (T3031 Hybrid-A:
        // `split_edit_cut_kind_for_chord` exact Alt only for the
        // cuts, `extend_edit_for_chord` exact plain only for `E`):
        // Alt+J makes the audio cut lead the reference cut and
        // Alt+L makes it trail, both by the session frame count
        // (12 frames by default) measured from the reference cut;
        // plain `E` extends the selected edit's nearest edge to
        // the playhead. Plain J/L above stay shuttle, and plain
        // `E` is modifier-distinct from the `Ctrl/Cmd+E` Export
        // chord below. `Shift+E`/`Alt+E` (web's side-filtered
        // extends) deliberately do not classify in v1 (D2) and
        // must have no rows.
        for key in ["Alt+J", "Alt+L", "E"] {
            assert!(has_key(key), "missing split-edit shortcut {key:?}");
        }
        for key in ["Shift+E", "Alt+E"] {
            assert!(
                !has_key(key),
                "deferred side-filtered extend chord {key:?} must have no row"
            );
        }
        // timeline.rs widget key block (T900/T1044/T1067, T1240 audit):
        // plain Alt-arrow nudges; the Alt+Shift rows in this same
        // list now mirror the T3028 app playhead poll's five-frame
        // seeks instead (consumed there, superseding the widget's
        // former Alt+Shift ±1s nudge — pinned exactly by
        // `shortcuts_mirror_t3028_alt_shift_five_frame_rows`); plain
        // `N` snap toggle, and plain `B` blade toggle
        // (`blade_toggle_requested`).
        for key in [
            "Alt+Left Arrow",
            "Alt+Right Arrow",
            "Alt+Shift+Left Arrow",
            "Alt+Shift+Right Arrow",
            "N",
            "B",
        ] {
            assert!(has_key(key), "missing timeline shortcut {key:?}");
        }
        // app.rs playhead poll (T2967, `playhead_key_action_for`:
        // exact-plain only, editor only): plain `[`/`]` jump to the
        // previous/next edit point — the poll consumes the press, so
        // the timeline widget's former temporal selection cycling
        // never fires in the running app. Their rows keep the
        // timeline-block position above (`[`/`]` between the nudges
        // and `N`), pinned exactly by
        // `shortcuts_mirror_t2967_edit_point_rows`.
        for key in ["[", "]"] {
            assert!(has_key(key), "missing edit-point shortcut {key:?}");
        }
        // app.rs app-level chords (T750): Open/Save/SaveAs/Export and
        // Undo/Redo (both Ctrl/Cmd+Shift+Z and Ctrl/Cmd+Y forms), plus
        // the T2190 chords (app.rs `app_shortcut_for`): Ctrl/Cmd+N new
        // (Welcome switch), Ctrl/Cmd+A select all clips, Ctrl/Cmd+J
        // toggle Collaboration, plus the T2535 clipboard chords
        // Ctrl/Cmd+X/C/V (T2904), plus the T2939 editor-only
        // Ctrl/Cmd+0 fit / Ctrl/Cmd+I import chords — and the T793
        // `?` help opener (polled
        // in `app::update` via `help_open_key_pressed`; the
        // plain-Escape `help_close_key_pressed` classifier is defined
        // but not polled there, so it has no row of its own — see
        // `help_key_classifiers_truth_table`).
        for key in [
            "Ctrl/Cmd+O",
            "Ctrl/Cmd+S",
            "Ctrl/Cmd+Shift+S",
            "Ctrl/Cmd+E",
            "Ctrl/Cmd+Z",
            "Ctrl/Cmd+Shift+Z",
            "Ctrl/Cmd+Y",
            "Ctrl/Cmd+N",
            "Ctrl/Cmd+A",
            "Ctrl/Cmd+J",
            "Ctrl/Cmd+X",
            "Ctrl/Cmd+C",
            "Ctrl/Cmd+V",
            "Ctrl/Cmd+0",
            "Ctrl/Cmd+I",
            "?",
        ] {
            assert!(has_key(key), "missing app shortcut {key:?}");
        }
        // app.rs multicam poll (T2456, `poll_multicam_angle_key` /
        // `multicam_angle_index_for_key`): plain digits `1`-`9` only
        // (Multicam tab only), one row per digit.
        for key in ["1", "2", "3", "4", "5", "6", "7", "8", "9"] {
            assert!(has_key(key), "missing multicam shortcut {key:?}");
        }
        // Scoped handlers, labelled with their panel scope. The single
        // `Enter` row covers the AI-chat send, (transcript.rs) the next
        // transcript search match, (welcome.rs) opening the selected
        // recent, (export_dialog.rs) starting the export from the
        // output field, (media_pool.rs) creating a bin from the
        // new-bin name field, and (app.rs History) saving a version
        // from the version-name field (T2904); `Shift+Enter` is the
        // previous transcript match. `Backspace` is the
        // Keyframes-panel keyframe delete and plain Up/Down are the
        // Welcome recents navigation.
        for key in [
            "Escape",
            "Up Arrow",
            "Down Arrow",
            "Enter",
            "Shift+Enter",
            "Backspace",
        ] {
            assert!(has_key(key), "missing scoped shortcut {key:?}");
        }
        let enter_action = SHORTCUTS
            .iter()
            .find(|(k, _)| *k == "Enter")
            .map(|(_, action)| *action)
            .expect("missing scoped `Enter` row");
        for scope in [
            "transcript",
            "Welcome screen only",
            "export dialog output field only",
            "Media Pool new-bin name field only",
            "History version-name field only",
        ] {
            assert!(
                enter_action.contains(scope),
                "Enter row must name scope {scope:?}: {enter_action:?}"
            );
        }
        assert_eq!(
            SHORTCUTS.iter().filter(|(k, _)| *k == "Enter").count(),
            1,
            "transcript Enter must share the single scoped Enter row"
        );
        let escape_action = SHORTCUTS
            .iter()
            .find(|(k, _)| *k == "Escape")
            .map(|(_, action)| *action)
            .expect("missing scoped `Escape` row");
        assert!(
            escape_action.contains("return timeline tool to Select (timeline only)"),
            "Escape row must name the timeline blade-select scope: {escape_action:?}"
        );
        // T2902: the editor ±5s arrow seeks share the single scoped
        // Up/Down rows with the Welcome recents navigation (the
        // History-`Enter` sharing precedent), so each arrow chord
        // appears exactly once and names both scopes.
        for (key, seek_scope) in [
            (
                "Up Arrow",
                "seek back 5 seconds and stop (editor only)",
            ),
            (
                "Down Arrow",
                "seek forward 5 seconds and stop (editor only)",
            ),
        ] {
            let arrow_action = SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing scoped `{key}` row"));
            assert!(
                arrow_action.contains(seek_scope),
                "{key} row must name the editor seek scope {seek_scope:?}: {arrow_action:?}"
            );
            assert!(
                arrow_action.contains("(Welcome screen only)"),
                "{key} row must keep its Welcome recents scope: {arrow_action:?}"
            );
            assert_eq!(
                SHORTCUTS.iter().filter(|(k, _)| *k == key).count(),
                1,
                "editor arrow seek must share the single scoped {key} row"
            );
        }
        // No-op modifier variants must not be advertised as rows; the
        // window's footnotes explain that they do nothing instead.
        // `Alt+arrows` are real timeline nudge rows (above), so Alt is
        // only forbidden compounded with a command modifier here.
        // The Alt prefixes are matched exactly (bare prefix-only rows
        // such as `Cmd+Alt+` alone), not as substrings: the T3053
        // implemented `Ctrl/Cmd+Alt+M` / `Ctrl/Cmd+Alt+Shift+M` rows
        // legitimately contain `Cmd+Alt+` after the `Ctrl/` prefix.
        for (key, _) in SHORTCUTS {
            for chord in ["Ctrl+Shift+D", "Ctrl/Cmd+Shift+D"] {
                assert!(
                    !key.contains(chord),
                    "no-op modifier variant {chord:?} must not be listed as a shortcut row"
                );
            }
            for chord in ["Ctrl+Alt+", "Cmd+Alt+"] {
                assert_ne!(
                    *key, chord,
                    "no-op modifier variant {chord:?} must not be listed as a shortcut row"
                );
            }
        }
    }

    #[test]
    fn shortcuts_mirror_t2190_app_chords_exactly() {
        // T2190 follow-up to `app::app_shortcut_for` (app.rs:1023-1041)
        // and its dispatch in `handle_app_shortcuts` (app.rs:8938-8951):
        // the full app chord table, pinned label-for-label.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing app shortcut {key:?}"))
        };
        // Pre-existing chords (unchanged by T2190).
        assert_eq!(action_for("Ctrl/Cmd+O"), "Open project");
        assert_eq!(action_for("Ctrl/Cmd+S"), "Save project");
        assert_eq!(action_for("Ctrl/Cmd+Shift+S"), "Save project as...");
        assert_eq!(action_for("Ctrl/Cmd+E"), "Export MP4");
        assert_eq!(action_for("Ctrl/Cmd+Z"), "Undo");
        assert_eq!(action_for("Ctrl/Cmd+Shift+Z"), "Redo");
        assert_eq!(action_for("Ctrl/Cmd+Y"), "Redo");
        // T2190: N is the File > New Project Welcome switch (it does
        // not itself create a project), A is `select_all_clips`, J
        // toggles `collab_open`.
        assert_eq!(action_for("Ctrl/Cmd+N"), "New project (go to Welcome)");
        assert_eq!(action_for("Ctrl/Cmd+A"), "Select all clips");
        assert_eq!(action_for("Ctrl/Cmd+J"), "Toggle Collaboration window");
        // The lookup helper resolves the new chords too.
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "ctrl/cmd+a"),
            Some("Select all clips")
        );
        // T2535 (superseding T2190's unclassified note, catalogued
        // T2904): Cut/Copy/Paste classify in `app_shortcut_for` and
        // are backed by the clip clipboard, so the plain X/C/V rows
        // are advertised — but only the plain forms (below).
        assert_eq!(action_for("Ctrl/Cmd+X"), "Cut selected clips");
        assert_eq!(action_for("Ctrl/Cmd+C"), "Copy selected clips");
        assert_eq!(action_for("Ctrl/Cmd+V"), "Paste clips at playhead");
        // T2939 (T2888 audit slices 8/10, catalogued here): the web
        // `cmd+0` fit and `cmd+i` import classify in
        // `app_shortcut_for` (`Num0`/`I`, plain forms) and dispatch
        // editor-screen only in `handle_app_shortcuts` (fit latches
        // `pending_timeline_fit`; import opens the media picker).
        // Plain `I` stays the playhead loop-in mark, so the two `I`
        // chords are disjoint by modifier, not by label.
        assert_eq!(action_for("Ctrl/Cmd+0"), "Fit timeline (editor only)");
        assert_eq!(action_for("Ctrl/Cmd+I"), "Import media (editor only)");
        // Exact-modifier rule: Shift is rejected for the plain
        // N/A/J (and O/E/Y, the T2535 X/C/V, and the T2939 0/I)
        // chords, so their
        // Shift forms (which do nothing — there is no Shift+V
        // paste-insert) must not be advertised either.
        for key in [
            "Ctrl/Cmd+Shift+N",
            "Ctrl/Cmd+Shift+A",
            "Ctrl/Cmd+Shift+J",
            "Ctrl/Cmd+Shift+O",
            "Ctrl/Cmd+Shift+E",
            "Ctrl/Cmd+Shift+Y",
            "Ctrl/Cmd+Shift+X",
            "Ctrl/Cmd+Shift+C",
            "Ctrl/Cmd+Shift+V",
            "Ctrl/Cmd+Shift+0",
            "Ctrl/Cmd+Shift+I",
        ] {
            assert!(!has_key(key), "Shift-rejected chord {key:?} must have no row");
        }
    }

    #[test]
    fn shortcuts_mirror_t2273_audit9_additions_exactly() {
        // T2273 (ui-audit-keyboard-a11y #9): rows added/verified against
        // transport::loop_nudge_key (Alt+[ / Alt+] expand the loop
        // in/out point by 0.1s, Alt+Shift by 1s), timeline plain `B`
        // (`blade_toggle_requested`), keyframes plain `Backspace`
        // (`delete_key_pressed`), and welcome Up/Down recents
        // navigation — pinned label-for-label. The shared `Enter` and
        // `Escape` rows carry their extra scopes in their text.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing shortcut {key:?}"))
        };
        assert_eq!(action_for("Alt+["), "Expand loop in point earlier by 0.1s");
        assert_eq!(action_for("Alt+]"), "Expand loop out point later by 0.1s");
        assert_eq!(
            action_for("Alt+Shift+["),
            "Expand loop in point earlier by 1s"
        );
        assert_eq!(
            action_for("Alt+Shift+]"),
            "Expand loop out point later by 1s"
        );
        assert_eq!(action_for("B"), "Toggle Blade tool (timeline only)");
        assert_eq!(
            action_for("Backspace"),
            "Delete selected keyframe (Keyframes panel only)"
        );
        // T2902 appended the editor ±5s seek clause to each shared
        // row (Welcome clause first, `; `-joined like Enter/Escape).
        assert_eq!(
            action_for("Up Arrow"),
            "Move Welcome recents selection up (Welcome screen only); seek back 5 seconds and stop (editor only)"
        );
        assert_eq!(
            action_for("Down Arrow"),
            "Move Welcome recents selection down (Welcome screen only); seek forward 5 seconds and stop (editor only)"
        );
        assert_eq!(
            action_for("Enter"),
            "Send AI chat message (AI chat panel only); next transcript search match (transcript panel only); open selected recent project (Welcome screen only); start export (export dialog output field only); create new bin (Media Pool new-bin name field only); save version (History version-name field only)"
        );
        assert!(
            action_for("Escape").contains("return timeline tool to Select (timeline only)")
        );
    }

    #[test]
    fn shortcuts_mirror_t2904_clipboard_multicam_and_history_rows() {
        // T2904 (T2888 audit §5): catalog sync for chords implemented
        // but previously absent — the T2535 clipboard chords
        // (`app_shortcut_for` Cut/Copy/Paste) and the T2456 multicam
        // digit poll (`multicam_angle_index_for_key`) — plus the
        // History version-name scope on the shared `Enter` row.
        // Unimplemented modifier variants must not be advertised.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing shortcut {key:?}"))
        };
        assert_eq!(action_for("Ctrl/Cmd+X"), "Cut selected clips");
        assert_eq!(action_for("Ctrl/Cmd+C"), "Copy selected clips");
        assert_eq!(action_for("Ctrl/Cmd+V"), "Paste clips at playhead");
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "ctrl/cmd+x"),
            Some("Cut selected clips")
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "paste clips"),
            vec!["Ctrl/Cmd+V"]
        );
        for digit in 1..=9 {
            let key = digit.to_string();
            let expected = format!("Switch multicam angle {digit} (Multicam tab only)");
            assert_eq!(action_for(&key), expected.as_str());
        }
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "multicam angle"),
            vec!["1", "2", "3", "4", "5", "6", "7", "8", "9"]
        );
        // Plain/modifier-exact only: no Shift clipboard forms (no
        // Shift+V paste-insert) and no modified multicam digits.
        for key in [
            "Ctrl/Cmd+Shift+X",
            "Ctrl/Cmd+Shift+C",
            "Ctrl/Cmd+Shift+V",
            "Shift+1",
            "Ctrl/Cmd+1",
            "Alt+1",
        ] {
            assert!(
                !has_key(key),
                "unimplemented chord {key:?} must have no row"
            );
        }
        // History Enter shares the single Enter row (no new row).
        assert_eq!(
            SHORTCUTS
                .iter()
                .filter(|(k, _)| *k == "Enter")
                .count(),
            1,
            "History Enter must share the single scoped Enter row"
        );
        assert!(
            action_for("Enter").contains("save version (History version-name field only)"),
            "Enter row must name the History scope: {:?}",
            action_for("Enter")
        );
        // 48 pre-T2904 rows + 3 clipboard + 9 multicam digits = 60
        // at T2904; T2902 then added the `I`/`O` loop marks (its
        // arrow seeks share the Up/Down rows), for 62; T2915 then
        // added the plain `Q`/`W` ripple trims on the same playhead
        // poll (after `I`/`O`), for 64; T2939 then added the
        // `Ctrl/Cmd+0` fit / `Ctrl/Cmd+I` import chords, for 66;
        // T2948 then added the `M`/`Shift+Up`/`Shift+Down` marker
        // rows on the same poll, for 69; T2957 then added the
        // `Shift+I`/`Shift+O`/`Alt+X` go-to/clear-loop rows on
        // the same poll (catalogued T2960), for 72; T2952 then
        // added the `Shift+K` targeted / `Ctrl/Cmd+Shift+K`
        // all-unlocked add-edit rows, for 74; T3031 then added
        // the plain `E` extend row, for 75; T3039 then added
        // the `Shift+Q`/`Shift+W` alias rows, for 77;
        // T3053 then added the `Alt+M`/`Ctrl/Cmd+Alt+M`/
        // `Ctrl/Cmd+Alt+Shift+M` marker edit/clear rows, for 80; T3088 then added the
        // `Alt+Shift+M` clip-marker row, for 81.
        assert_eq!(SHORTCUTS.len(), 81);
        assert_eq!(shortcut_count(), 81);
    }

    #[test]
    fn shortcuts_mirror_t2902_playhead_rows() {
        // T2902 (T2888 audit slices 1-2): the app playhead poll
        // (`playhead_key_action_for` / `poll_playhead_keys`) —
        // plain `Up`/`Down` seek ∓5s and stop in the editor,
        // plain `I`/`O` mark the loop in/out point at the playhead.
        // Exact plain modifiers only, editor screen only, ignored
        // while a text field has focus; the arrows additionally
        // yield to a focused non-timeline widget.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing shortcut {key:?}"))
        };
        assert_eq!(
            action_for("I"),
            "Mark loop in point at playhead (editor only)"
        );
        assert_eq!(
            action_for("O"),
            "Mark loop out point at playhead (editor only)"
        );
        // The arrow seeks share the single Welcome-scoped rows
        // (History-`Enter` precedent): no duplicate chord rows,
        // each row names both scopes, Welcome clause first.
        assert_eq!(
            action_for("Up Arrow"),
            "Move Welcome recents selection up (Welcome screen only); seek back 5 seconds and stop (editor only)"
        );
        assert_eq!(
            action_for("Down Arrow"),
            "Move Welcome recents selection down (Welcome screen only); seek forward 5 seconds and stop (editor only)"
        );
        for key in ["Up Arrow", "Down Arrow", "I", "O"] {
            assert_eq!(
                SHORTCUTS.iter().filter(|(k, _)| *k == key).count(),
                1,
                "exactly one row for {key:?}"
            );
        }
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "i"),
            Some("Mark loop in point at playhead (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " O "),
            Some("Mark loop out point at playhead (editor only)")
        );
        // Loop-cluster lookup order: mark rows precede the
        // Alt-bracket expand rows for the same endpoint, with the
        // T2957 go-to rows (`Shift+I`/`Shift+O`) immediately after
        // their mark rows.
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "loop in point"),
            vec!["I", "Shift+I", "Alt+[", "Alt+Shift+["]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "loop out point"),
            vec!["O", "Shift+O", "Alt+]", "Alt+Shift+]"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "5 seconds"),
            vec!["Up Arrow", "Down Arrow"]
        );
        // Filter hits: the mark rows together, and each shared
        // arrow row by its editor clause.
        let mark_keys: Vec<&str> = filter_shortcuts("mark loop")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(mark_keys, ["I", "O"]);
        for query in ["seek back 5", "SEEK FORWARD 5"] {
            let filtered = filter_shortcuts(query);
            assert_eq!(filtered.len(), 1, "query {query:?}");
        }
        assert_eq!(
            filter_shortcuts("seek back 5")[0].0,
            "Up Arrow",
            "filter must reach the shared Up Arrow row"
        );
        assert_eq!(
            filter_shortcuts("seek forward 5")[0].0,
            "Down Arrow",
            "filter must reach the shared Down Arrow row"
        );
        // Exact-plain-modifier rule: modified marks stay
        // unclassified in `playhead_key_action_for` — none may be
        // advertised as playhead rows. `Ctrl/Cmd+O` remains the
        // app-level Open chord and `Ctrl/Cmd+I` the T2939
        // app-level Import chord, disjoint from plain `I` by
        // modifier. (T2948 superseded the old blanket rejection
        // of `Shift+Up Arrow`/`Shift+Down Arrow`: its exact-Shift
        // prev/next-marker jumps now have their own rows, pinned
        // by `shortcuts_mirror_t2948_marker_rows`; T2957 likewise
        // superseded the blanket rejection of the Shift forms of
        // `I`/`O`: exact-Shift `Shift+I`/`Shift+O` go-to-loop-
        // in/out now have their own rows, pinned by
        // `shortcuts_mirror_t2957_loop_go_to_clear_rows`; the Alt
        // mark forms stay unclassified.)
        for key in ["Alt+I", "Alt+O", "Alt+Up Arrow", "Alt+Down Arrow"] {
            assert!(
                !has_key(key),
                "unclassified playhead chord {key:?} must have no row"
            );
        }
        assert_eq!(action_for("Ctrl/Cmd+O"), "Open project");
        assert_eq!(action_for("Ctrl/Cmd+I"), "Import media (editor only)");
        // 60 rows at T2904 + `I`/`O` (arrows share existing rows)
        // = 62 at T2902; T2915 then added `Q`/`W` on the same
        // playhead poll, for 64; T2939 then added the
        // `Ctrl/Cmd+0`/`Ctrl/Cmd+I` fit/import chords, for 66;
        // T2948 then added the `M`/`Shift+Up`/`Shift+Down` marker
        // rows on the same poll, for 69; T2957 then added the
        // `Shift+I`/`Shift+O`/`Alt+X` go-to/clear-loop rows on
        // the same poll (catalogued T2960), for 72; T2952 then
        // added the 2 add-edit rows, for 74; T3031 then added
        // the plain `E` extend row, for 75; T3039 then added
        // the `Shift+Q`/`Shift+W` alias rows, for 77;
        // T3053 then added the `Alt+M`/`Ctrl/Cmd+Alt+M`/
        // `Ctrl/Cmd+Alt+Shift+M` marker edit/clear rows, for 80; T3088 then added the
        // `Alt+Shift+M` clip-marker row, for 81.
        assert_eq!(SHORTCUTS.len(), 81);
        assert_eq!(shortcut_count(), 81);
    }

    #[test]
    fn shortcuts_mirror_t2915_ripple_trim_rows() {
        // T2915: the same app playhead poll
        // (`playhead_key_action_for` / `poll_playhead_keys`) adds
        // plain `Q`/`W` ripple trims to the playhead — `Q` trims
        // the target clip's start to the playhead, `W` its end,
        // followers shifting by the removed amount. Exact plain
        // modifiers only, editor screen only, ignored while a text
        // field has focus, firing regardless of non-text focus
        // like `I`/`O`; no other native handler binds plain `Q`/`W`.
        // T3039 (T3033 audit, Option A): exact-`Shift` `Shift+Q`/
        // `Shift+W` classify to the same ripple-trim variants and
        // carry the same action text — a native leniency alias
        // (web binds plain `q`/`w` only, no `Shift+Q`/`Shift+W`
        // chord); every other modified `Q`/`W` form stays
        // unclassified and unadvertised.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing shortcut {key:?}"))
        };
        assert_eq!(
            action_for("Q"),
            "Ripple trim start to playhead (editor only)"
        );
        assert_eq!(
            action_for("W"),
            "Ripple trim end to playhead (editor only)"
        );
        // T3039: the Shift aliases carry the identical action text.
        assert_eq!(
            action_for("Shift+Q"),
            "Ripple trim start to playhead (editor only)"
        );
        assert_eq!(
            action_for("Shift+W"),
            "Ripple trim end to playhead (editor only)"
        );
        for key in ["Shift+Q", "Shift+W"] {
            assert!(has_key(key), "missing Shift-alias shortcut entry for {key:?}");
        }
        for key in ["Q", "W", "Shift+Q", "Shift+W"] {
            assert_eq!(
                SHORTCUTS.iter().filter(|(k, _)| *k == key).count(),
                1,
                "exactly one row for {key:?}"
            );
        }
        // Lookup helpers resolve the plain and Shift-alias chords
        // (case/trim normalized exactly like the conflict finder).
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "q"),
            Some("Ripple trim start to playhead (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " W "),
            Some("Ripple trim end to playhead (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "shift+q"),
            Some("Ripple trim start to playhead (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "Shift+W"),
            Some("Ripple trim end to playhead (editor only)")
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "ripple trim"),
            vec!["Q", "W", "Shift+Q", "Shift+W"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "ripple trim start"),
            vec!["Q", "Shift+Q"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "ripple trim end"),
            vec!["W", "Shift+W"]
        );
        let trim_keys: Vec<&str> = filter_shortcuts("ripple trim")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(trim_keys, ["Q", "W", "Shift+Q", "Shift+W"]);
        // Modifier rule: plain `Q`/`W` and the T3039 exact-Shift
        // aliases classify in `playhead_key_action_for`; every
        // other modified `Q`/`W` form stays unclassified, so none
        // may be advertised (none bound these chords before, and
        // the conflict finder stays clean).
        for key in [
            "Ctrl/Cmd+Q",
            "Ctrl/Cmd+W",
            "Alt+Q",
            "Alt+W",
        ] {
            assert!(
                !has_key(key),
                "unclassified ripple-trim chord {key:?} must have no row"
            );
        }
        assert!(
            find_shortcut_conflicts(SHORTCUTS).is_empty(),
            "`Q`/`W`/`Shift+Q`/`Shift+W` must not duplicate any existing chord"
        );
        // 62 rows at T2902 + `Q`/`W` = 64; T2939 then added the
        // `Ctrl/Cmd+0`/`Ctrl/Cmd+I` fit/import chords, for 66;
        // T2948 then added the `M`/`Shift+Up`/`Shift+Down` marker
        // rows on the same poll, for 69; T2957 then added the
        // `Shift+I`/`Shift+O`/`Alt+X` go-to/clear-loop rows on
        // the same poll (catalogued T2960), for 72; T2952 then
        // added the 2 add-edit rows, for 74; T3031 then added
        // the plain `E` extend row, for 75; T3039 then added
        // the `Shift+Q`/`Shift+W` alias rows, for 77;
        // T3053 then added the `Alt+M`/`Ctrl/Cmd+Alt+M`/
        // `Ctrl/Cmd+Alt+Shift+M` marker edit/clear rows, for 80; T3088 then added the
        // `Alt+Shift+M` clip-marker row, for 81.
        assert_eq!(SHORTCUTS.len(), 81);
        assert_eq!(shortcut_count(), 81);
    }

    #[test]
    fn shortcuts_mirror_t2939_fit_import_rows() {
        // T2939 (T2888 audit slices 8/10): the app-level classifier
        // (`app_shortcut_for`) adds the web `cmd+0` fit and `cmd+i`
        // import chords — command required (`ctrl || command ||
        // mac_cmd`, spelled as the combined `Ctrl/Cmd+` label like
        // every other app chord), Alt rejected, Shift rejected for
        // both plain forms, editor screen only, and ignored while a
        // text field wants keyboard input like every app chord.
        // Plain `I` stays the playhead loop-in mark
        // (`playhead_key_action_for`'s exact-plain rule), so
        // `Ctrl/Cmd+I` and plain `I` are disjoint by modifier; plain
        // `0` is nothing (the multicam digits are plain `1`-`9`).
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing shortcut {key:?}"))
        };
        assert_eq!(action_for("Ctrl/Cmd+0"), "Fit timeline (editor only)");
        assert_eq!(action_for("Ctrl/Cmd+I"), "Import media (editor only)");
        for key in ["Ctrl/Cmd+0", "Ctrl/Cmd+I"] {
            assert_eq!(
                SHORTCUTS.iter().filter(|(k, _)| *k == key).count(),
                1,
                "exactly one row for {key:?}"
            );
        }
        // Lookup helpers resolve the combined chords (trim/case
        // normalized exactly like the conflict finder), while plain
        // `I` still resolves to the loop-in mark and plain `0` to
        // nothing.
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "ctrl/cmd+0"),
            Some("Fit timeline (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " Ctrl/Cmd+I "),
            Some("Import media (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "i"),
            Some("Mark loop in point at playhead (editor only)")
        );
        assert_eq!(shortcut_for_chord(SHORTCUTS, "0"), None);
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "fit timeline"),
            vec!["Ctrl/Cmd+0"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "import media"),
            vec!["Ctrl/Cmd+I"]
        );
        let fit_keys: Vec<&str> = filter_shortcuts("fit timeline")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(fit_keys, ["Ctrl/Cmd+0"]);
        let import_keys: Vec<&str> = filter_shortcuts("import media")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(import_keys, ["Ctrl/Cmd+I"]);
        // Exact-modifier rule: the Shift forms stay unclassified in
        // `app_shortcut_for`, and bare `0` never matches there (nor
        // as a multicam digit) — none may be advertised.
        for key in ["Ctrl/Cmd+Shift+0", "Ctrl/Cmd+Shift+I", "0"] {
            assert!(
                !has_key(key),
                "unclassified fit/import chord {key:?} must have no row"
            );
        }
        assert!(
            find_shortcut_conflicts(SHORTCUTS).is_empty(),
            "`Ctrl/Cmd+0`/`Ctrl/Cmd+I` must not duplicate any existing chord"
        );
        // 64 rows at T2915 + the 2 T2939 fit/import chords = 66;
        // T2948 then added the `M`/`Shift+Up`/`Shift+Down` marker
        // rows, for 69; T2957 then added the `Shift+I`/`Shift+O`/
        // `Alt+X` go-to/clear-loop rows (catalogued T2960), for 72;
        // T2952 then added the 2 add-edit rows, for 74; T3031
        // then added the plain `E` extend row, for 75; T3039 then added
        // the `Shift+Q`/`Shift+W` alias rows, for 77;
        // T3053 then added the `Alt+M`/`Ctrl/Cmd+Alt+M`/
        // `Ctrl/Cmd+Alt+Shift+M` marker edit/clear rows, for 80; T3088 then added the
        // `Alt+Shift+M` clip-marker row, for 81.
        assert_eq!(SHORTCUTS.len(), 81);
        assert_eq!(shortcut_count(), 81);
    }

    #[test]
    fn shortcuts_mirror_t2948_marker_rows() {
        // T2948 (T2888 audit slice 7, markers): the same app
        // playhead poll (`playhead_key_action_for` /
        // `poll_playhead_keys`) adds plain `M` add-marker-at-
        // playhead (web `tools.addMarker`) and exact-Shift
        // `Shift+ArrowUp`/`Shift+ArrowDown` previous/next-marker
        // jumps (web `tools.prevMarker`/`tools.nextMarker`).
        // Editor screen only and ignored while a text field has
        // focus, like every playhead key; `M` follows the
        // exact-plain letters and fires regardless of non-text
        // focus like `I`/`O`/`Q`/`W`, while the Shift+arrows are
        // the classifier's one exact-Shift exception (Shift alone,
        // no Alt/Ctrl/Cmd — `Ctrl+Shift+ArrowUp` and friends never
        // classify) and yield to a focused non-timeline widget
        // like the plain arrows. A marker exactly at the playhead
        // is skipped by the jumps, and with no marker in that
        // direction nothing moves; a found target seeks and stops.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing shortcut {key:?}"))
        };
        assert_eq!(action_for("M"), "Add marker at playhead (editor only)");
        assert_eq!(
            action_for("Shift+Up Arrow"),
            "Go to previous marker (editor only)"
        );
        assert_eq!(
            action_for("Shift+Down Arrow"),
            "Go to next marker (editor only)"
        );
        for key in ["M", "Shift+Up Arrow", "Shift+Down Arrow"] {
            assert_eq!(
                SHORTCUTS.iter().filter(|(k, _)| *k == key).count(),
                1,
                "exactly one row for {key:?}"
            );
        }
        // Lookup helpers resolve the new chords (trim/case
        // normalized exactly like the conflict finder), while the
        // plain arrows still resolve to the shared Welcome rows —
        // the Shift+arrows are disjoint chords, not scopes on
        // those rows.
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "m"),
            Some("Add marker at playhead (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " M "),
            Some("Add marker at playhead (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "shift+up arrow"),
            Some("Go to previous marker (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " Shift+Down Arrow "),
            Some("Go to next marker (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "Up Arrow"),
            Some(
                "Move Welcome recents selection up (Welcome screen only); seek back 5 seconds and stop (editor only)"
            )
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "marker"),
            vec![
                "M",
                "Alt+M",
                "Ctrl/Cmd+Alt+M",
                "Ctrl/Cmd+Alt+Shift+M",
                "Alt+Shift+M",
                "Shift+Up Arrow",
                "Shift+Down Arrow"
            ]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "add marker"),
            vec!["M"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "previous marker"),
            vec!["Shift+Up Arrow"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "next marker"),
            vec!["Shift+Down Arrow"]
        );
        let marker_keys: Vec<&str> = filter_shortcuts("marker")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(
            marker_keys,
            [
                "M",
                "Alt+M",
                "Ctrl/Cmd+Alt+M",
                "Ctrl/Cmd+Alt+Shift+M",
                "Alt+Shift+M",
                "Shift+Up Arrow",
                "Shift+Down Arrow"
            ]
        );
        let previous_keys: Vec<&str> = filter_shortcuts("previous marker")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(previous_keys, ["Shift+Up Arrow"]);
        // Exact-modifier rules: `Shift+M` and `Ctrl/Cmd+M` alone
        // stay unclassified in `playhead_key_action_for` (web
        // binds neither), so none may be advertised; the T3053
        // `Alt+M`/`Ctrl/Cmd+Alt+M`/`Ctrl/Cmd+Alt+Shift+M` rows
        // and the T3088 exact-`Alt+Shift+M` row above are the
        // classified forms. The Shift+arrows classify only with
        // Shift alone — any Alt/Ctrl/Cmd alongside refuses.
        for key in [
            "Shift+M",
            "Ctrl/Cmd+M",
            "Ctrl/Cmd+Shift+M",
            "Alt+Up Arrow",
            "Alt+Down Arrow",
            "Ctrl/Cmd+Up Arrow",
            "Ctrl/Cmd+Down Arrow",
            "Ctrl/Cmd+Shift+Up Arrow",
            "Ctrl/Cmd+Shift+Down Arrow",
            "Alt+Shift+Up Arrow",
            "Alt+Shift+Down Arrow",
        ] {
            assert!(
                !has_key(key),
                "unclassified marker chord {key:?} must have no row"
            );
        }
        assert!(
            find_shortcut_conflicts(SHORTCUTS).is_empty(),
            "`M`/`Shift+Up Arrow`/`Shift+Down Arrow` must not duplicate any existing chord"
        );
        // 66 rows at T2939 + the 3 T2948 marker chords = 69;
        // T2957 then added the `Shift+I`/`Shift+O`/`Alt+X`
        // go-to/clear-loop rows (catalogued T2960), for 72;
        // T2952 then added the 2 add-edit rows, for 74; T3031
        // then added the plain `E` extend row, for 75; T3039 then added
        // the `Shift+Q`/`Shift+W` alias rows, for 77;
        // T3053 then added the `Alt+M`/`Ctrl/Cmd+Alt+M`/
        // `Ctrl/Cmd+Alt+Shift+M` marker edit/clear rows, for 80; T3088 then added the
        // `Alt+Shift+M` clip-marker row, for 81.
        assert_eq!(SHORTCUTS.len(), 81);
        assert_eq!(shortcut_count(), 81);
    }

    #[test]
    fn shortcuts_mirror_t3053_marker_edit_clear_rows() {
        // T3053 (web marker suite slice b1): the same app
        // playhead poll (`playhead_key_action_for` /
        // `poll_playhead_keys`) adds exact-`Alt` `Alt+M`
        // edit-marker-at/nearest-before-playhead (web
        // `tools.editMarker`: select the marker in the panel and
        // open the markers window; none → "No marker to edit"
        // on the status line), exact-`Cmd+Alt` `Ctrl/Cmd+Alt+M`
        // clear-marker-at-playhead (web `tools.clearMarker`:
        // delete only the marker at the playhead through the
        // panel remove + write-back; none → "No marker at the
        // playhead") and exact-`Cmd+Alt+Shift`
        // `Ctrl/Cmd+Alt+Shift+M` clear-all-markers (web
        // `tools.clearAllMarkers`, same single write-back).
        // `Cmd` is any command form (`ctrl || command ||
        // mac_cmd`), hence the `Ctrl/Cmd+` label prefix like
        // every other command chord here. Editor screen only,
        // ignored while a text field has focus, firing
        // regardless of non-text focus like plain `M`. The
        // `Alt+M` action wording deliberately omits web's
        // "(also M twice)": native plain `M` stacks a second
        // marker instead of editing (T2948 reading), so the
        // parenthetical would misdescribe the native chord.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing shortcut {key:?}"))
        };
        assert_eq!(
            action_for("Alt+M"),
            "Edit the marker at or nearest before the playhead (editor only)"
        );
        assert_eq!(
            action_for("Ctrl/Cmd+Alt+M"),
            "Delete the marker at the playhead (editor only)"
        );
        assert_eq!(
            action_for("Ctrl/Cmd+Alt+Shift+M"),
            "Delete every marker (editor only)"
        );
        for key in ["Alt+M", "Ctrl/Cmd+Alt+M", "Ctrl/Cmd+Alt+Shift+M"] {
            assert_eq!(
                SHORTCUTS.iter().filter(|(k, _)| *k == key).count(),
                1,
                "exactly one row for {key:?}"
            );
        }
        // Lookup helpers resolve the new chords (trim/case
        // normalized exactly like the conflict finder).
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "alt+m"),
            Some("Edit the marker at or nearest before the playhead (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "ctrl/cmd+alt+m"),
            Some("Delete the marker at the playhead (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " Ctrl/Cmd+Alt+Shift+M "),
            Some("Delete every marker (editor only)")
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "edit the marker"),
            vec!["Alt+M"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "delete the marker"),
            vec!["Ctrl/Cmd+Alt+M"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "delete every marker"),
            vec!["Ctrl/Cmd+Alt+Shift+M"]
        );
        // Exact-modifier rules: `Shift+M` and `Ctrl/Cmd+M` alone
        // stay unclassified (web binds neither) — none may be
        // advertised. (The web `Alt+Shift+M` add-clip-marker chord
        // this test once pinned as deferred has its row since
        // T3088 — see `shortcuts_mirror_t3088_add_clip_marker_row`.)
        for key in ["Shift+M", "Ctrl/Cmd+M", "Ctrl/Cmd+Shift+M"] {
            assert!(
                !has_key(key),
                "unclassified marker chord {key:?} must have no row"
            );
        }
        assert!(
            find_shortcut_conflicts(SHORTCUTS).is_empty(),
            "`Alt+M`/`Ctrl/Cmd+Alt+M`/`Ctrl/Cmd+Alt+Shift+M` must not duplicate any existing chord"
        );
        assert_eq!(SHORTCUTS.len(), 81);
        assert_eq!(shortcut_count(), 81);
    }

    #[test]
    fn shortcuts_mirror_t3088_add_clip_marker_row() {
        // T3088 (T3054 audit §S2): the same app playhead poll
        // (`playhead_key_action_for` / `poll_playhead_keys`) adds
        // exact-`Alt+Shift` `Alt+Shift+M` add-clip-marker-at-
        // playhead (web `tools.addClipMarker`: a marker on the
        // selected/topmost clip covering the playhead, at its
        // source time; no covering clip → "No clip at the
        // playhead …" on the status line, mirror-only → "Clip
        // markers need a typed project"). This flips the T3053
        // deferral pin: the chord now classifies and has its row.
        // `Alt`+`Shift` with NO command form is the whole gate
        // (`exact_alt_shift_only`), so `Ctrl/Cmd+Alt+Shift+M`
        // stays the T3053 clear-all chord and `Shift+M`/
        // `Ctrl/Cmd+M` stay inert — all disjoint by modifier.
        // Action wording follows the web `en.json` literal
        // ("Add a marker to the selected clip at the playhead
        // (master-clip marker in the Source monitor)",
        // `packages/i18n/src/en.json`) with two catalog
        // adaptations, both precedented (cf. the T3053 `Alt+M`
        // row dropping web's "(also M twice)"): the Source-monitor
        // parenthetical is dropped because native has no Source
        // monitor (audit D1 — the chord never writes master-clip
        // markers), and the "(editor only)" suffix every other
        // playhead-poll row carries is appended.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing shortcut {key:?}"))
        };
        assert_eq!(
            action_for("Alt+Shift+M"),
            "Add a marker to the selected clip at the playhead (editor only)"
        );
        assert_eq!(
            SHORTCUTS.iter().filter(|(k, _)| *k == "Alt+Shift+M").count(),
            1,
            "exactly one row for `Alt+Shift+M`"
        );
        // Lookup helpers resolve the new chord (trim/case
        // normalized exactly like the conflict finder), while the
        // disjoint neighbours keep their own actions.
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "alt+shift+m"),
            Some("Add a marker to the selected clip at the playhead (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " Alt+Shift+M "),
            Some("Add a marker to the selected clip at the playhead (editor only)")
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "selected clip at the playhead"),
            vec!["Alt+Shift+M"]
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "ctrl/cmd+alt+shift+m"),
            Some("Delete every marker (editor only)"),
            "the Cmd-bearing neighbour stays clear-all"
        );
        assert!(!has_key("Shift+M"), "`Shift+M` stays inert (web binds neither)");
        assert!(!has_key("Ctrl/Cmd+M"), "`Ctrl/Cmd+M` stays inert (web binds neither)");
        assert!(
            find_shortcut_conflicts(SHORTCUTS).is_empty(),
            "`Alt+Shift+M` must not duplicate any existing chord"
        );
        assert_eq!(SHORTCUTS.len(), 81);
        assert_eq!(shortcut_count(), 81);
    }

    #[test]
    fn shortcuts_mirror_t2957_loop_go_to_clear_rows() {
        // T2957 (T2888 audit slice, loop navigation/clear;
        // catalogued here T2960): the same app playhead poll
        // (`playhead_key_action_for` / `poll_playhead_keys`) adds
        // exact-`Shift` `Shift+I`/`Shift+O` go-to-loop-in/out
        // (web `playback.goToIn`/`playback.goToOut`) and
        // exact-`Alt` `Alt+X` clear-loop-range (web `alt+x`
        // clear-sequence-In/Out). Editor screen only and ignored
        // while a text field has focus, like every playhead key;
        // the go-tos seek to the stored endpoint and stop (an
        // unset endpoint is a silent no-op), `Alt+X` clears both
        // endpoints (loop-enabled flag, playhead and playback
        // untouched), and like the other letters all three fire
        // regardless of non-text focus.
        // The Shift chords classify only with Shift alone — any
        // Alt/Ctrl/Cmd alongside refuses, so `Alt+Shift+I`/
        // `Alt+Shift+O` and the Ctrl/Cmd+Shift forms never
        // classify — and `Alt+X` only with Alt alone (no
        // Shift/Ctrl/Cmd, like the split-edit chords), so
        // `Alt+Shift+X` never classifies. Plain `I`/`O` stay the
        // loop marks, `Ctrl/Cmd+I` stays the T2939 Import chord,
        // `Ctrl/Cmd+O` stays Open, and `Ctrl/Cmd+X` stays Cut —
        // all disjoint by modifier, none shadowed.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing shortcut {key:?}"))
        };
        assert_eq!(action_for("Shift+I"), "Go to loop in point (editor only)");
        assert_eq!(
            action_for("Shift+O"),
            "Go to loop out point (editor only)"
        );
        assert_eq!(action_for("Alt+X"), "Clear loop range (editor only)");
        for key in ["Shift+I", "Shift+O", "Alt+X"] {
            assert_eq!(
                SHORTCUTS.iter().filter(|(k, _)| *k == key).count(),
                1,
                "exactly one row for {key:?}"
            );
        }
        // Lookup helpers resolve the new chords (trim/case
        // normalized exactly like the conflict finder), while the
        // neighbouring chords keep their own actions.
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "shift+i"),
            Some("Go to loop in point (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " Shift+O "),
            Some("Go to loop out point (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "ALT+X"),
            Some("Clear loop range (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "alt+x"),
            Some("Clear loop range (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "i"),
            Some("Mark loop in point at playhead (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "o"),
            Some("Mark loop out point at playhead (editor only)")
        );
        assert_eq!(action_for("Ctrl/Cmd+I"), "Import media (editor only)");
        assert_eq!(action_for("Ctrl/Cmd+O"), "Open project");
        assert_eq!(action_for("Ctrl/Cmd+X"), "Cut selected clips");
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "go to loop in"),
            vec!["Shift+I"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "go to loop out"),
            vec!["Shift+O"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "clear loop"),
            vec!["Alt+X"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "loop in point"),
            vec!["I", "Shift+I", "Alt+[", "Alt+Shift+["]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "loop out point"),
            vec!["O", "Shift+O", "Alt+]", "Alt+Shift+]"]
        );
        let go_to_keys: Vec<&str> = filter_shortcuts("go to loop")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(go_to_keys, ["Shift+I", "Shift+O"]);
        let clear_keys: Vec<&str> = filter_shortcuts("clear loop")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(clear_keys, ["Alt+X"]);
        // Exact-modifier rules: the go-to chords classify only
        // with Shift alone and `Alt+X` only with Alt alone — the
        // compounded Alt+Shift / command forms (and plain or
        // Shift-only `X`, which binds nothing here) must have no
        // row. The plain command forms above keep their own
        // disjoint rows and are deliberately not in this list.
        for key in [
            "Alt+I",
            "Alt+O",
            "Alt+Shift+I",
            "Alt+Shift+O",
            "Ctrl/Cmd+Shift+I",
            "Ctrl/Cmd+Shift+O",
            "Ctrl/Cmd+Alt+I",
            "Ctrl/Cmd+Alt+O",
            "X",
            "Shift+X",
            "Alt+Shift+X",
            "Ctrl/Cmd+Shift+X",
            "Ctrl/Cmd+Alt+X",
        ] {
            assert!(
                !has_key(key),
                "unclassified loop-navigation chord {key:?} must have no row"
            );
        }
        assert!(
            find_shortcut_conflicts(SHORTCUTS).is_empty(),
            "`Shift+I`/`Shift+O`/`Alt+X` must not duplicate any existing chord"
        );
        // 69 rows at T2948 + the 3 T2957 go-to/clear chords = 72;
        // T2952 then added the 2 add-edit rows, for 74; T3031
        // then added the plain `E` extend row, for 75; T3039 then added
        // the `Shift+Q`/`Shift+W` alias rows, for 77;
        // T3053 then added the `Alt+M`/`Ctrl/Cmd+Alt+M`/
        // `Ctrl/Cmd+Alt+Shift+M` marker edit/clear rows, for 80; T3088 then added the
        // `Alt+Shift+M` clip-marker row, for 81.
        assert_eq!(SHORTCUTS.len(), 81);
        assert_eq!(shortcut_count(), 81);
    }

    #[test]
    fn shortcuts_mirror_t2967_edit_point_rows() {
        // T2967 (T2888 audit ranked slice 3; catalogued here): the
        // same app playhead poll (`playhead_key_action_for` /
        // `poll_playhead_keys`, via `jump_to_adjacent_edit_point`)
        // rebinds plain `[`/`]` from the timeline widget's temporal
        // selection cycling to previous/next edit-point jumps (web
        // `playback.prevClip`/`playback.nextClip`): a hit seeks to
        // the nearest clip start/end strictly before/after the
        // playhead (across all tracks) and stops, a miss moves
        // nothing. Exact-plain only, editor screen only, ignored
        // while a text field has focus, and like the other playhead
        // letters firing regardless of non-text focus. The poll
        // CONSUMES every exact-plain bracket press before the
        // timeline widget renders, so the former cycling never
        // fires in the running app (hits, misses and held-key
        // repeats alike); modified brackets stay modifier-distinct
        // — `Alt+[`/`]` (±Shift) remain transport's loop-nudge rows
        // below. The rows are reworded in place (timeline-block
        // position kept): no row added, removed or moved.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing shortcut {key:?}"))
        };
        assert_eq!(
            action_for("["),
            "Jump to previous edit point (editor only)"
        );
        assert_eq!(action_for("]"), "Jump to next edit point (editor only)");
        for key in ["[", "]"] {
            assert_eq!(
                SHORTCUTS.iter().filter(|(k, _)| *k == key).count(),
                1,
                "exactly one row for {key:?}"
            );
        }
        // Lookup helpers resolve the plain brackets (trim/case
        // normalized exactly like the conflict finder), and the
        // stale selection-cycling wording is gone.
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "["),
            Some("Jump to previous edit point (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " ] "),
            Some("Jump to next edit point (editor only)")
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "edit point"),
            vec!["[", "]"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "previous edit point"),
            vec!["["]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "next edit point"),
            vec!["]"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "jump to previous edit point"),
            vec!["["]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "jump to next edit point"),
            vec!["]"]
        );
        assert!(
            shortcut_chords_for_action(SHORTCUTS, "select previous clip").is_empty(),
            "stale T1067 cycling wording must not survive on the `[` row"
        );
        assert!(
            shortcut_chords_for_action(SHORTCUTS, "temporal order").is_empty(),
            "stale T1067 cycling wording must not survive on the `]` row"
        );
        let edit_point_keys: Vec<&str> = filter_shortcuts("edit point")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(edit_point_keys, ["[", "]"]);
        let previous_keys: Vec<&str> = filter_shortcuts("PREVIOUS EDIT POINT")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(previous_keys, ["["]);
        let next_keys: Vec<&str> = filter_shortcuts("next edit point")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(next_keys, ["]"]);
        // Neighbouring Alt-bracket rows keep their transport loop
        // actions — disjoint from the plain jumps by modifier.
        assert_eq!(action_for("Alt+["), "Expand loop in point earlier by 0.1s");
        assert_eq!(action_for("Alt+]"), "Expand loop out point later by 0.1s");
        assert_eq!(
            action_for("Alt+Shift+["),
            "Expand loop in point earlier by 1s"
        );
        assert_eq!(
            action_for("Alt+Shift+]"),
            "Expand loop out point later by 1s"
        );
        // Exact-plain rule: every other modified bracket form stays
        // unclassified in `playhead_key_action_for` (Shift/Ctrl/Cmd
        // forms and combinations) — none may be advertised as an
        // edit-point row. The Alt forms above are deliberately not
        // in this list: they keep their own loop-nudge rows.
        for key in [
            "Shift+[",
            "Shift+]",
            "Ctrl/Cmd+[",
            "Ctrl/Cmd+]",
            "Ctrl/Cmd+Shift+[",
            "Ctrl/Cmd+Shift+]",
            "Ctrl/Cmd+Alt+[",
            "Ctrl/Cmd+Alt+]",
        ] {
            assert!(
                !has_key(key),
                "unclassified edit-point chord {key:?} must have no row"
            );
        }
        assert!(
            find_shortcut_conflicts(SHORTCUTS).is_empty(),
            "`[`/`]` must not duplicate any existing chord"
        );
        // 72 rows at T2957; T2967 rewords the pre-existing `[`/`]`
        // rows in place, so that change alone left the count at 72;
        // T2952 then added the 2 add-edit rows, for 74; T3031
        // then added the plain `E` extend row, for 75; T3039 then added
        // the `Shift+Q`/`Shift+W` alias rows, for 77;
        // T3053 then added the `Alt+M`/`Ctrl/Cmd+Alt+M`/
        // `Ctrl/Cmd+Alt+Shift+M` marker edit/clear rows, for 80; T3088 then added the
        // `Alt+Shift+M` clip-marker row, for 81.
        assert_eq!(SHORTCUTS.len(), 81);
        assert_eq!(shortcut_count(), 81);
    }

    #[test]
    fn shortcuts_mirror_t3028_alt_shift_five_frame_rows() {
        // T3028 (T2888 audit divergence; catalogued here): the same
        // app playhead poll (`playhead_key_action_for` /
        // `poll_playhead_keys`) rebinds exact-`Alt+Shift`
        // `ArrowLeft`/`ArrowRight` from the timeline widget's ±1s
        // clip nudge to five-frame playhead seeks (web's five-frame
        // `alt+shift+arrowleft/right` chords,
        // `editing.nudgeLeftLarge`/`nudgeRightLarge`): the seek is
        // ∓five frames at the project rate (`5 / fps`, 1/6s at
        // 30fps) and stops, like the marker jumps — editor screen
        // only, ignored while a text field has focus, and like the
        // other playhead arrows yielding to a focused non-timeline
        // widget. When the seek may dispatch the poll CONSUMES the
        // press (repeats included) before the timeline widget
        // renders, so the former ±1s nudge never fires in the
        // running app. The neighbouring chords are disjoint by
        // exact modifier and keep their rows/actions: plain
        // `Alt+Left`/`Right` stay the widget's one-frame clip
        // nudges, Shift-only arrows stay transport's ±1s seeks,
        // and `Shift+Up`/`Shift+Down` stay the T2948 marker jumps.
        // The rows are reworded in place (timeline-block position
        // kept, immediately after the plain Alt nudges): no row
        // added, removed or moved.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing shortcut {key:?}"))
        };
        assert_eq!(
            action_for("Alt+Shift+Left Arrow"),
            "Seek back five frames and stop (editor only)"
        );
        assert_eq!(
            action_for("Alt+Shift+Right Arrow"),
            "Seek forward five frames and stop (editor only)"
        );
        for key in ["Alt+Shift+Left Arrow", "Alt+Shift+Right Arrow"] {
            assert_eq!(
                SHORTCUTS.iter().filter(|(k, _)| *k == key).count(),
                1,
                "exactly one row for {key:?}"
            );
        }
        // Disjoint neighbours keep their pre-existing actions.
        assert_eq!(
            action_for("Alt+Left Arrow"),
            "Nudge selected clip one frame back (timeline only)"
        );
        assert_eq!(
            action_for("Alt+Right Arrow"),
            "Nudge selected clip one frame forward (timeline only)"
        );
        assert_eq!(action_for("Shift+Left Arrow"), "Seek back 1 second and stop");
        assert_eq!(
            action_for("Shift+Right Arrow"),
            "Seek forward 1 second and stop"
        );
        assert_eq!(
            action_for("Shift+Up Arrow"),
            "Go to previous marker (editor only)"
        );
        assert_eq!(
            action_for("Shift+Down Arrow"),
            "Go to next marker (editor only)"
        );
        // Lookup helpers resolve the Alt+Shift chords (trim/case
        // normalized exactly like the conflict finder), and the
        // stale ±1s-nudge wording is gone.
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "alt+shift+left arrow"),
            Some("Seek back five frames and stop (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " Alt+Shift+Right Arrow "),
            Some("Seek forward five frames and stop (editor only)")
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "five frames"),
            vec!["Alt+Shift+Left Arrow", "Alt+Shift+Right Arrow"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "seek back five frames"),
            vec!["Alt+Shift+Left Arrow"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "seek forward five frames"),
            vec!["Alt+Shift+Right Arrow"]
        );
        assert!(
            shortcut_chords_for_action(SHORTCUTS, "nudge selected clip back 1 second").is_empty(),
            "stale T1044 ±1s-nudge wording must not survive on the Alt+Shift+Left row"
        );
        assert!(
            shortcut_chords_for_action(SHORTCUTS, "nudge selected clip forward 1 second").is_empty(),
            "stale T1044 ±1s-nudge wording must not survive on the Alt+Shift+Right row"
        );
        let seek_keys: Vec<&str> = filter_shortcuts("five frames")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(seek_keys, ["Alt+Shift+Left Arrow", "Alt+Shift+Right Arrow"]);
        let back_keys: Vec<&str> = filter_shortcuts("SEEK BACK FIVE")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(back_keys, ["Alt+Shift+Left Arrow"]);
        // Position kept: immediately after the plain Alt nudges,
        // before the `[`/`]` edit-point jumps.
        let index_of = |key: &str| {
            SHORTCUTS
                .iter()
                .position(|(k, _)| *k == key)
                .unwrap_or_else(|| panic!("missing shortcut entry for {key:?}"))
        };
        assert!(
            index_of("Alt+Left Arrow") < index_of("Alt+Shift+Left Arrow"),
            "plain Alt nudge before T3028 back-seek"
        );
        assert!(
            index_of("Alt+Shift+Left Arrow") < index_of("Alt+Shift+Right Arrow"),
            "T3028 back-seek before forward-seek"
        );
        assert!(
            index_of("Alt+Shift+Right Arrow") < index_of("["),
            "T3028 seeks before `[`/`]` edit-point jumps"
        );
        // Exact-Alt+Shift rule: Alt+Shift on the vertical arrows
        // and every Ctrl/Cmd-bearing Alt+Shift form stay
        // unclassified in `playhead_key_action_for` — none may be
        // advertised as a five-frame row.
        for key in [
            "Alt+Shift+Up Arrow",
            "Alt+Shift+Down Arrow",
            "Ctrl/Cmd+Alt+Shift+Left Arrow",
            "Ctrl/Cmd+Alt+Shift+Right Arrow",
        ] {
            assert!(
                !has_key(key),
                "unclassified five-frame chord {key:?} must have no row"
            );
        }
        assert!(
            find_shortcut_conflicts(SHORTCUTS).is_empty(),
            "`Alt+Shift+Left Arrow`/`Alt+Shift+Right Arrow` must not duplicate any existing chord"
        );
        // Recounted at edit time (T3028): the catalog already held
        // 74 rows (72 at T2957/T2967 + the 2 T2952 add-edit rows);
        // T3028 rewords the pre-existing Alt+Shift rows in place,
        // so that change alone left the count at 74; T3031 then
        // added the plain `E` extend row (and re-chorded the
        // Alt+J/Alt+L rows in place), for 75; T3039 then added
        // the `Shift+Q`/`Shift+W` alias rows, for 77;
        // T3053 then added the `Alt+M`/`Ctrl/Cmd+Alt+M`/
        // `Ctrl/Cmd+Alt+Shift+M` marker edit/clear rows, for 80; T3088 then added the
        // `Alt+Shift+M` clip-marker row, for 81.
        assert_eq!(SHORTCUTS.len(), 81);
        assert_eq!(shortcut_count(), 81);
    }

    #[test]
    fn shortcuts_mirror_t2952_add_edit_rows() {
        // T2952 (T2888 audit slice, add-edit at playhead): the
        // separate `add_edit_key_action_for` /
        // `poll_add_edit_keys` poll (not `playhead_key_action_for`)
        // adds exact-`Shift` `Shift+K` add-edit on the targeted
        // tracks (web `editing.addEdit`) and command+Shift
        // `Ctrl/Cmd+Shift+K` add-edit on every unlocked track (web
        // `editing.addEditAllTracks`). Shift is required for both;
        // any command form (`ctrl || command || mac_cmd`) selects
        // the all-tracks variant and Shift alone the targeted one,
        // while Alt never matches. Editor screen only, no repeats,
        // ignored while a text field has focus, and like the
        // playhead letters firing regardless of non-text focus.
        // Both split the clips straddling the playhead (locked
        // tracks never split): natively the targeted tracks are
        // the tracks of the current selection, falling back to
        // every unlocked track when nothing is targeted. Plain
        // `K` stays transport's shuttle stop
        // (`transport::shuttle_key_for` accepts only the
        // exact-plain chord and leaves `Shift+K` a no-op there),
        // and no app-level chord binds `K` in any form
        // (`app_shortcut_for`), so the command+Shift form cannot
        // collide with `handle_app_shortcuts`.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_else(|| panic!("missing shortcut {key:?}"))
        };
        assert_eq!(
            action_for("Shift+K"),
            "Add edit at playhead on targeted tracks (editor only)"
        );
        assert_eq!(
            action_for("Ctrl/Cmd+Shift+K"),
            "Add edit at playhead on every unlocked track (editor only)"
        );
        for key in ["Shift+K", "Ctrl/Cmd+Shift+K"] {
            assert_eq!(
                SHORTCUTS.iter().filter(|(k, _)| *k == key).count(),
                1,
                "exactly one row for {key:?}"
            );
        }
        // Plain `K` is a different chord with its own pre-existing
        // transport row: it must stay the shuttle stop, never an
        // add-edit row, and the three `K` labels are distinct.
        assert_eq!(action_for("K"), "Shuttle stop");
        assert_eq!(
            SHORTCUTS.iter().filter(|(k, _)| *k == "K").count(),
            1,
            "exactly one row for plain `K` (transport shuttle stop)"
        );
        // Lookup helpers resolve the new chords (trim/case
        // normalized exactly like the conflict finder), while
        // plain `k` still resolves to the shuttle stop.
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "shift+k"),
            Some("Add edit at playhead on targeted tracks (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " SHIFT+K "),
            Some("Add edit at playhead on targeted tracks (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "ctrl/cmd+shift+k"),
            Some("Add edit at playhead on every unlocked track (editor only)")
        );
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " Ctrl/Cmd+Shift+K "),
            Some("Add edit at playhead on every unlocked track (editor only)")
        );
        assert_eq!(shortcut_for_chord(SHORTCUTS, "k"), Some("Shuttle stop"));
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "add edit"),
            vec!["Shift+K", "Ctrl/Cmd+Shift+K"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "targeted tracks"),
            vec!["Shift+K"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "every unlocked track"),
            vec!["Ctrl/Cmd+Shift+K"]
        );
        let add_edit_keys: Vec<&str> = filter_shortcuts("add edit")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(add_edit_keys, ["Shift+K", "Ctrl/Cmd+Shift+K"]);
        let targeted_keys: Vec<&str> = filter_shortcuts("targeted tracks")
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(targeted_keys, ["Shift+K"]);
        // Exact-modifier rules: Shift is required (command-only
        // `Ctrl/Cmd+K` never classifies, and plain `K` above is
        // shuttle, not add-edit) and Alt never matches in either
        // variant — none of these compounded forms may be
        // advertised. The two classified forms above are
        // deliberately not in this list.
        for key in [
            "Ctrl/Cmd+K",
            "Alt+K",
            "Alt+Shift+K",
            "Ctrl/Cmd+Alt+K",
            "Ctrl/Cmd+Alt+Shift+K",
        ] {
            assert!(
                !has_key(key),
                "unclassified add-edit chord {key:?} must have no row"
            );
        }
        assert!(
            find_shortcut_conflicts(SHORTCUTS).is_empty(),
            "`K`/`Shift+K`/`Ctrl/Cmd+Shift+K` are distinct chords and must not duplicate any existing chord"
        );
        // 72 rows at T2960/T2967 + the 2 T2952 add-edit chords
        // (after the marker jumps, before the Alt-bracket trim)
        // = 74; T3031 then added the plain `E` extend row, for 75; T3039 then added
        // the `Shift+Q`/`Shift+W` alias rows, for 77;
        // T3053 then added the `Alt+M`/`Ctrl/Cmd+Alt+M`/
        // `Ctrl/Cmd+Alt+Shift+M` marker edit/clear rows, for 80; T3088 then added the
        // `Alt+Shift+M` clip-marker row, for 81.
        assert_eq!(SHORTCUTS.len(), 81);
        assert_eq!(shortcut_count(), 81);
    }

    #[test]
    fn shortcuts_entries_sorted_or_grouped() {
        // Display order is grouped by scope (transport, then timeline,
        // then app-level chords, then scoped handlers); the T1240
        // timeline additions (and the T2273 `B` blade toggle) sit inside
        // the timeline block, after the editing keys and before the
        // first app chord, and the T2273 Alt-bracket loop trim sits in
        // the transport block after `Shift+L`, with the T2902 `I`/`O`
        // loop marks, the T2957 `Shift+I`/`Shift+O`/`Alt+X`
        // go-to/clear rows and the T2915 `Q`/`W` ripple trims
        // between them (same loop cluster; the T2957 rows
        // immediately after `I`/`O`, `Q`/`W` immediately after
        // them, the T3039 `Shift+Q`/`Shift+W` alias rows
        // immediately after `Q`/`W`), and the T2948
        // `M`/`Shift+Up`/`Shift+Down` marker rows immediately
        // after them (with the T3053 `Alt+M`/`Ctrl/Cmd+Alt+M`/
        // `Ctrl/Cmd+Alt+Shift+M` edit/clear rows immediately
        // after `M` and the T3088 `Alt+Shift+M` clip-marker row
        // immediately after them), followed by the T2952
        // `Shift+K`/`Ctrl/Cmd+Shift+K` add-edit rows, before the
        // Alt-bracket trim.
        // The T2939 `Ctrl/Cmd+0` fit / `Ctrl/Cmd+I` import chords sit in
        // the app-level block immediately after the T2535 clipboard
        // chords (classifier tail order: `0` then `I`) and before the
        // multicam digits. The T2902
        // arrow seeks add no rows: they share the scoped Welcome
        // `Up Arrow`/`Down Arrow` rows further down, whose position
        // is pinned at the end of this test.
        let index_of = |key: &str| {
            SHORTCUTS
                .iter()
                .position(|(k, _)| *k == key)
                .unwrap_or_else(|| panic!("missing shortcut entry for {key:?}"))
        };
        assert!(index_of("Space") < index_of("Delete"), "transport before timeline");
        assert!(
            index_of("Alt+L") < index_of("E"),
            "T3031 L-cut before plain-`E` extend"
        );
        assert!(
            index_of("E") < index_of("Shift+L"),
            "T3031 plain-`E` extend before loop toggle"
        );
        assert!(
            index_of("Shift+L") < index_of("I"),
            "loop toggle before T2902 loop-in mark"
        );
        assert!(index_of("I") < index_of("O"), "loop-in mark before loop-out mark");
        assert!(
            index_of("O") < index_of("Shift+I"),
            "loop-out mark before T2957 go-to-loop-in"
        );
        assert!(
            index_of("Shift+I") < index_of("Shift+O"),
            "go-to-loop-in before go-to-loop-out"
        );
        assert!(
            index_of("Shift+O") < index_of("Alt+X"),
            "go-to-loop-out before T2957 clear-loop"
        );
        assert!(
            index_of("Alt+X") < index_of("Q"),
            "clear-loop before T2915 ripple-trim start"
        );
        assert!(
            index_of("O") < index_of("Q"),
            "loop-out mark before T2915 ripple-trim start"
        );
        assert!(
            index_of("Q") < index_of("W"),
            "ripple-trim start before ripple-trim end"
        );
        assert!(
            index_of("W") < index_of("M"),
            "ripple trims before T2948 add-marker `M`"
        );
        assert!(
            index_of("M") < index_of("Shift+Up Arrow"),
            "add-marker before T2948 previous-marker jump"
        );
        assert!(
            index_of("M") < index_of("Alt+M"),
            "add-marker before T3053 edit-marker `Alt+M`"
        );
        assert!(
            index_of("Alt+M") < index_of("Ctrl/Cmd+Alt+M"),
            "T3053 edit-marker before clear-at `Ctrl/Cmd+Alt+M`"
        );
        assert!(
            index_of("Ctrl/Cmd+Alt+M") < index_of("Ctrl/Cmd+Alt+Shift+M"),
            "clear-at before T3053 clear-all `Ctrl/Cmd+Alt+Shift+M`"
        );
        assert!(
            index_of("Ctrl/Cmd+Alt+Shift+M") < index_of("Alt+Shift+M"),
            "T3053 clear-all before T3088 add-clip-marker `Alt+Shift+M`"
        );
        assert!(
            index_of("Alt+Shift+M") < index_of("Shift+Up Arrow"),
            "T3088 add-clip-marker row before T2948 marker jumps"
        );
        assert!(
            index_of("Shift+Up Arrow") < index_of("Shift+Down Arrow"),
            "previous-marker jump before next-marker jump"
        );
        assert!(
            index_of("Shift+Down Arrow") < index_of("Shift+K"),
            "marker jumps before T2952 targeted add-edit `Shift+K`"
        );
        assert!(
            index_of("Shift+K") < index_of("Ctrl/Cmd+Shift+K"),
            "targeted add-edit before T2952 all-unlocked add-edit"
        );
        assert!(
            index_of("Ctrl/Cmd+Shift+K") < index_of("Alt+["),
            "T2952 add-edit rows before Alt-bracket loop trim"
        );
        assert!(
            index_of("Shift+Down Arrow") < index_of("Alt+["),
            "marker jumps before Alt-bracket loop trim"
        );
        assert!(index_of("Alt+[") < index_of("Alt+]"), "`Alt+[` before `Alt+]`");
        assert!(
            index_of("Alt+]") < index_of("Alt+Shift+["),
            "Alt brackets before Alt+Shift brackets"
        );
        assert!(
            index_of("Alt+Shift+[") < index_of("Alt+Shift+]"),
            "`Alt+Shift+[` before `Alt+Shift+]`"
        );
        assert!(
            index_of("Alt+Shift+]") < index_of("Left Arrow"),
            "loop trim before frame step"
        );
        assert!(
            index_of("Ctrl/Cmd+B") < index_of("Alt+Left Arrow"),
            "editing keys before Alt nudges"
        );
        assert!(
            index_of("Alt+Shift+Right Arrow") < index_of("["),
            "Alt nudges before `[`/`]` edit-point jumps"
        );
        assert!(index_of("[") < index_of("]"), "`[` before `]`");
        assert!(
            index_of("]") < index_of("N"),
            "edit-point jumps before snap toggle"
        );
        assert!(index_of("N") < index_of("B"), "snap toggle before blade toggle");
        assert!(
            index_of("B") < index_of("Ctrl/Cmd+O"),
            "timeline block before app chords"
        );
        assert!(
            index_of("Ctrl/Cmd+Y") < index_of("Ctrl/Cmd+N"),
            "pre-existing app chords before T2190 N"
        );
        assert!(
            index_of("Ctrl/Cmd+N") < index_of("Ctrl/Cmd+A"),
            "T2190 N before A"
        );
        assert!(
            index_of("Ctrl/Cmd+A") < index_of("Ctrl/Cmd+J"),
            "T2190 A before J"
        );
        assert!(
            index_of("Ctrl/Cmd+J") < index_of("Ctrl/Cmd+X"),
            "T2190 J before T2535 X"
        );
        assert!(
            index_of("Ctrl/Cmd+X") < index_of("Ctrl/Cmd+C"),
            "cut before copy"
        );
        assert!(
            index_of("Ctrl/Cmd+C") < index_of("Ctrl/Cmd+V"),
            "copy before paste"
        );
        assert!(
            index_of("Ctrl/Cmd+V") < index_of("Ctrl/Cmd+0"),
            "clipboard chords before T2939 fit"
        );
        assert!(
            index_of("Ctrl/Cmd+0") < index_of("Ctrl/Cmd+I"),
            "T2939 fit (`0`) before import (`I`)"
        );
        assert!(
            index_of("Ctrl/Cmd+I") < index_of("1"),
            "T2939 chords before multicam digits"
        );
        assert!(index_of("1") < index_of("2"), "multicam `1` before `2`");
        assert!(index_of("8") < index_of("9"), "multicam `8` before `9`");
        assert!(
            index_of("9") < index_of("?"),
            "multicam digits before `?` opener"
        );
        assert!(
            index_of("Ctrl/Cmd+J") < index_of("?"),
            "app chords before `?` opener"
        );
        assert!(index_of("?") < index_of("Escape"), "opener before scoped rows");
        assert!(
            index_of("Escape") < index_of("Up Arrow"),
            "scoped Escape before Welcome Up"
        );
        assert!(
            index_of("Up Arrow") < index_of("Down Arrow"),
            "Welcome Up before Down"
        );
        assert!(
            index_of("Down Arrow") < index_of("Enter"),
            "Welcome arrows before Enter"
        );
        assert!(
            index_of("Enter") < index_of("Shift+Enter"),
            "Enter before Shift+Enter"
        );
        assert!(
            index_of("Shift+Enter") < index_of("Backspace"),
            "Shift+Enter before keyframes Backspace"
        );
        assert_eq!(
            index_of("Backspace"),
            SHORTCUTS.len() - 1,
            "keyframes Backspace is the last scoped row"
        );
        // Count grew from the pre-audit 27 by the 8 T1240 rows plus
        // the 3 T2190 app chords plus the 8 T2273 rows (4 Alt-bracket
        // loop trim, `B`, Backspace, Welcome Up/Down) plus the 12
        // T2904 rows (3 T2535 clipboard chords + 9 multicam digits)
        // plus the 2 T2902 rows (`I`/`O` loop marks; the ±5s arrow
        // seeks share the Welcome Up/Down rows, so add no rows)
        // plus the 2 T2915 rows (`Q`/`W` ripple trims on the same
        // playhead poll) plus the 2 T2939 rows (`Ctrl/Cmd+0` fit /
        // `Ctrl/Cmd+I` import, editor only, after the clipboard
        // chords) plus the 3 T2948 rows (`M` add-marker and
        // `Shift+Up`/`Shift+Down` marker jumps on the same playhead
        // poll, after `Q`/`W`) plus the 3 T2957 rows
        // (`Shift+I`/`Shift+O` go-to-loop-in/out and `Alt+X`
        // clear-loop on the same playhead poll, after `I`/`O`,
        // catalogued T2960) plus the 2 T2952 rows (`Shift+K`
        // targeted-tracks and `Ctrl/Cmd+Shift+K` every-unlocked-
        // track add-edit on their own poll, after the marker
        // jumps) plus the 1 T3031 row (plain `E` extend, between
        // the Alt+L cut and `Shift+L`) plus the 2 T3039 rows
        // (`Shift+Q`/`Shift+W` ripple-trim aliases on the same
        // playhead poll, after `Q`/`W`) plus the 3 T3053 rows
        // (`Alt+M` edit-marker, `Ctrl/Cmd+Alt+M` clear-at-playhead
        // and `Ctrl/Cmd+Alt+Shift+M` clear-all on the same
        // playhead poll, immediately after `M`) plus the 1 T3088
        // row (`Alt+Shift+M` add-clip-marker on the same playhead
        // poll, immediately after the T3053 rows), pinned exactly
        // by the length asserts above.
        assert!(
            SHORTCUTS.len() > 72,
            "T1240/T2190/T2273/T2904/T2902/T2915/T2939/T2948/T2957/T2952/T3031 additions must grow the list past 72"
        );
    }

    #[test]
    fn help_key_classifiers_truth_table() {
        use egui::{Key, Modifiers};

        // Modifier variants, spelled the `transport`/`app` test way.
        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let alt = Modifiers {
            alt: true,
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

        // Open: plain `?`, with or without Shift (on many layouts `?`
        // IS Shift+/ and egui reports Questionmark either way — Shift
        // must decide nothing), and only that.
        assert!(help_open_key_pressed(Key::Questionmark, Modifiers::NONE));
        assert!(help_open_key_pressed(Key::Questionmark, shift));
        assert!(!help_open_key_pressed(Key::Questionmark, ctrl));
        assert!(!help_open_key_pressed(Key::Questionmark, alt));
        assert!(!help_open_key_pressed(Key::Questionmark, command));
        assert!(!help_open_key_pressed(Key::Questionmark, mac_cmd));
        // Bare `/` is a different egui key, and the classifiers are
        // disjoint.
        assert!(!help_open_key_pressed(Key::Slash, Modifiers::NONE));
        assert!(!help_open_key_pressed(Key::Escape, Modifiers::NONE));
        assert!(!help_open_key_pressed(Key::F1, Modifiers::NONE));

        // Close: plain Escape (voiceover Esc precedent) only.
        assert!(help_close_key_pressed(Key::Escape, Modifiers::NONE));
        assert!(!help_close_key_pressed(Key::Escape, ctrl));
        assert!(!help_close_key_pressed(Key::Escape, alt));
        assert!(!help_close_key_pressed(Key::Escape, command));
        assert!(!help_close_key_pressed(Key::Escape, mac_cmd));
        assert!(!help_close_key_pressed(Key::Questionmark, Modifiers::NONE));

        // F-keys (and other plain keys) open/close nothing.
        for key in [Key::F1, Key::F5, Key::F12] {
            assert!(!help_open_key_pressed(key, Modifiers::NONE), "{key:?}");
            assert!(!help_close_key_pressed(key, Modifiers::NONE), "{key:?}");
            assert!(!help_open_key_pressed(key, shift), "{key:?}");
            assert!(!help_close_key_pressed(key, shift), "{key:?}");
        }

        // The `?` row advertises exactly the open action, and the
        // (defined but unpolled) Escape-close classifier has no row
        // of its own — the single scoped `Escape` row stands alone
        // (see module docs).
        let question_action = SHORTCUTS
            .iter()
            .find(|(k, _)| *k == "?")
            .map(|(_, action)| *action)
            .expect("missing `?` help-opener row");
        assert_eq!(question_action, "Open shortcuts help");
        assert_eq!(
            SHORTCUTS.iter().filter(|(k, _)| *k == "Escape").count(),
            1,
            "help-close Escape must not duplicate the scoped Escape row"
        );
    }

    #[test]
    fn should_block_help_key_is_false_without_text_input_focus() {
        // No widget focused: the gate is open.
        let ctx = Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(!should_block_help_key(ctx));
            assert!(!focused_widget_is_text_edit(ctx));
        });
    }

    #[test]
    fn should_block_help_key_blocks_only_text_edit_focus() {
        // T2272 poll-level regression harness, mirroring transport's
        // focused-widget tests (`request_focus()` in one frame, gate
        // read at the top of the next, before the panel re-renders):
        // egui 0.29's `wants_keyboard_input` is true for *any* focused
        // widget, but the help gate must block only for a text edit.
        let ctx = Context::default();

        // Focused button: any-focus is true, yet `?` is not blocked.
        let mut button_id = None;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.button("Activate");
                button_id = Some(response.id);
                response.request_focus();
            });
        });
        let mut focused_at_gate = None;
        let mut wants_any_focus = false;
        let mut blocked = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            focused_at_gate = ctx.memory(|m| m.focused());
            wants_any_focus = ctx.wants_keyboard_input();
            blocked = should_block_help_key(ctx);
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
        assert!(!blocked, "focused button must not block the help keys");

        // Focused text edit: the gate blocks, exactly as before.
        let mut text = String::from("hi");
        let mut text_id = None;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.add(TextEdit::singleline(&mut text));
                text_id = Some(response.id);
                response.request_focus();
            });
        });
        focused_at_gate = None;
        blocked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            focused_at_gate = ctx.memory(|m| m.focused());
            blocked = should_block_help_key(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = ui.add(TextEdit::singleline(&mut text));
            });
        });
        assert_eq!(
            focused_at_gate, text_id,
            "harness: text edit must hold focus at the gate"
        );
        assert!(blocked, "focused text edit must block the help keys");
    }

    #[test]
    fn render_closed_window_is_a_noop_and_open_window_renders() {
        let ctx = Context::default();

        let mut open = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_shortcuts_help(ctx, &mut open);
        });
        assert!(!open, "closed help window must stay closed");

        let mut open = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_shortcuts_help_with(ctx, &mut open, &|key: &str| key.to_owned());
        });
        assert!(open, "rendering without a close click keeps the window open");
    }

    #[test]
    fn filter_shortcuts_blank_query_returns_all_rows() {
        // Blank/whitespace-only queries show the full list, order intact
        // (`SHORTCUTS` itself is unchanged: still 81 rows, asserted by
        // `shortcuts_list_is_non_empty_and_well_formed`).
        for query in ["", "   ", "\t\n"] {
            let filtered = filter_shortcuts(query);
            assert_eq!(filtered.len(), SHORTCUTS.len(), "blank query {query:?}");
            assert_eq!(filtered, SHORTCUTS.to_vec(), "blank query {query:?}");
        }
    }

    #[test]
    fn filter_shortcuts_matches_key_substring_case_insensitively() {
        // Every Ctrl/Cmd chord row, matched on the key label, in
        // display order, whatever the query's case.
        let expected_keys = [
            "Ctrl/Cmd+Alt+M",
            "Ctrl/Cmd+Alt+Shift+M",
            "Ctrl/Cmd+Shift+K",
            "Ctrl/Cmd+D",
            "Ctrl/Cmd+B",
            "Ctrl/Cmd+O",
            "Ctrl/Cmd+S",
            "Ctrl/Cmd+Shift+S",
            "Ctrl/Cmd+E",
            "Ctrl/Cmd+Z",
            "Ctrl/Cmd+Shift+Z",
            "Ctrl/Cmd+Y",
            "Ctrl/Cmd+N",
            "Ctrl/Cmd+A",
            "Ctrl/Cmd+J",
            "Ctrl/Cmd+X",
            "Ctrl/Cmd+C",
            "Ctrl/Cmd+V",
            "Ctrl/Cmd+0",
            "Ctrl/Cmd+I",
        ];
        for query in ["ctrl", "CTRL", "Ctrl"] {
            let filtered = filter_shortcuts(query);
            let keys: Vec<&str> = filtered.iter().map(|(key, _)| *key).collect();
            assert_eq!(keys, expected_keys, "query {query:?}");
        }
    }

    #[test]
    fn filter_shortcuts_matches_action_substring_case_insensitively() {
        // Both Redo chords, in display order; query case and
        // surrounding whitespace do not matter.
        let expected: Vec<(&'static str, &'static str)> =
            vec![("Ctrl/Cmd+Shift+Z", "Redo"), ("Ctrl/Cmd+Y", "Redo")];
        for query in ["redo", "REDO", "Redo", "  redo  "] {
            assert_eq!(filter_shortcuts(query), expected, "query {query:?}");
        }
        // Single-row action hit.
        assert_eq!(
            filter_shortcuts("play / pause"),
            vec![("Space", "Play / pause")]
        );
        // Key+action combined haystack: the join space lets a query
        // span the `Ctrl/Cmd+D` key label into its `Duplicate...` action.
        assert_eq!(
            filter_shortcuts("d duplicate"),
            vec![("Ctrl/Cmd+D", "Duplicate selected clip")]
        );
    }

    #[test]
    fn filter_shortcuts_no_match_is_empty() {
        assert!(filter_shortcuts("zzzz-not-a-shortcut").is_empty());
        assert!(filter_shortcuts("ctrl+alt+shift+meta").is_empty());
    }

    #[test]
    fn shortcuts_help_state_defaults_to_closed_with_empty_query() {
        let state = ShortcutsHelpState::default();
        assert!(!state.open);
        assert_eq!(state.query, "");
        // Migration 3.12.5: the tour also starts idle and unseen.
        assert_eq!(state.tour, HelpTourState::default());
        assert_eq!(state.tour.current, None);
    }

    #[test]
    fn render_stateful_window_keeps_open_and_query() {
        let ctx = Context::default();

        let mut state = ShortcutsHelpState {
            open: true,
            query: "redo".to_owned(),
            tour: HelpTourState::default(),
        };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_shortcuts_help_window_with(ctx, &mut state, &|key: &str| key.to_owned());
        });
        assert!(
            state.open,
            "rendering without a close click keeps the window open"
        );
        assert_eq!(state.query, "redo", "rendering must not clear the query");

        // A matching-nothing query renders (no panic) and is kept too.
        let mut no_match = ShortcutsHelpState {
            open: true,
            query: "zzzz-not-a-shortcut".to_owned(),
            tour: HelpTourState::default(),
        };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_shortcuts_help_window(ctx, &mut no_match);
        });
        assert!(no_match.open);
        assert_eq!(no_match.query, "zzzz-not-a-shortcut");

        let mut closed = ShortcutsHelpState::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_shortcuts_help_window(ctx, &mut closed);
        });
        assert!(!closed.open, "closed help window must stay closed");
        assert_eq!(closed.query, "");
    }

    #[test]
    fn shortcuts_to_plain_text_exact_format_for_full_list() {
        // Empty export is impossible: the const list is non-empty.
        assert!(
            !SHORTCUTS.is_empty(),
            "SHORTCUTS const must be non-empty (T1008 export invariant)"
        );

        // Build the expected output dynamically from the const, so a
        // row added to SHORTCUTS extends both the export and this
        // test instead of breaking a hard-coded literal.
        let header = format!("OpenEditor Native shortcuts ({})", SHORTCUTS.len());
        let mut expected = header.clone();
        for (key, action) in SHORTCUTS {
            expected.push_str(&format!("\n{key} — {action}"));
        }

        let text = shortcuts_to_plain_text();
        assert_eq!(text, expected);

        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines.len(),
            SHORTCUTS.len() + 1,
            "header plus one `Key — Action` line per SHORTCUTS row"
        );
        assert_eq!(lines[0], header);

        let (first_key, first_action) = SHORTCUTS.first().copied().expect("non-empty list");
        assert_eq!(lines[1], format!("{first_key} — {first_action}"));
        let (last_key, last_action) = SHORTCUTS.last().copied().expect("non-empty list");
        assert_eq!(
            lines[lines.len() - 1],
            format!("{last_key} — {last_action}")
        );

        for (key, action) in SHORTCUTS {
            assert!(
                text.contains(&format!("{key} — {action}")),
                "plain-text export is missing row for {key:?}"
            );
        }
    }

    #[test]
    fn shortcuts_to_markdown_exact_format_for_full_list() {
        assert!(
            !SHORTCUTS.is_empty(),
            "SHORTCUTS const must be non-empty (T1008 export invariant)"
        );

        let mut expected = String::from("| Key | Action |\n| --- | --- |");
        for (key, action) in SHORTCUTS {
            expected.push_str(&format!("\n| {key} | {action} |"));
        }

        let markdown = shortcuts_to_markdown();
        assert_eq!(markdown, expected);

        let lines: Vec<&str> = markdown.lines().collect();
        assert_eq!(
            lines.len(),
            SHORTCUTS.len() + 2,
            "header + separator + one table row per SHORTCUTS row"
        );
        assert_eq!(lines[0], "| Key | Action |");
        // Exactly one header separator row, directly under the header.
        assert_eq!(lines[1], "| --- | --- |");
        assert_eq!(
            lines
                .iter()
                .filter(|line| **line == "| --- | --- |")
                .count(),
            1,
            "exactly one markdown separator row"
        );

        let (first_key, first_action) = SHORTCUTS.first().copied().expect("non-empty list");
        assert_eq!(lines[2], format!("| {first_key} | {first_action} |"));
        let (last_key, last_action) = SHORTCUTS.last().copied().expect("non-empty list");
        assert_eq!(
            lines[lines.len() - 1],
            format!("| {last_key} | {last_action} |")
        );

        for (key, action) in SHORTCUTS {
            assert!(
                markdown.contains(&format!("| {key} | {action} |")),
                "markdown export is missing row for {key:?}"
            );
        }
    }

    #[test]
    fn help_tour_catalog_ids_unique_and_cover_required_areas() {
        // welcome/import, timeline basics, preview transport,
        // inspector, export — one step each, in that order.
        let ids: Vec<&str> = HELP_TOUR_STEPS.iter().map(|step| step.id).collect();
        assert_eq!(
            ids,
            [
                "welcome-import",
                "timeline-basics",
                "preview-transport",
                "inspector",
                "export"
            ]
        );
        for (index, step) in HELP_TOUR_STEPS.iter().enumerate() {
            assert!(!step.title.trim().is_empty(), "empty title for {index}");
            assert!(!step.body.trim().is_empty(), "empty body for {}", step.id);
            assert!(!step.anchor.trim().is_empty(), "empty anchor for {}", step.id);
            assert!(
                HELP_TOUR_STEPS.iter().skip(index + 1).all(|later| later.id != step.id),
                "duplicate tour step id: {:?}",
                step.id
            );
        }
        // Anchors are the exact native UI labels grep-verified in
        // `app`/`media_pool`/`preview`/`inspector`/`export_dialog`:
        // the "Import media" button, the "Timeline" heading, the
        // preview "Play" button, the "Inspector" heading, and the
        // File-menu "Export MP4..." item.
        let anchors: Vec<&str> = HELP_TOUR_STEPS.iter().map(|step| step.anchor).collect();
        assert_eq!(
            anchors,
            ["Import media", "Timeline", "Play", "Inspector", "Export MP4..."]
        );
        // Bodies name those same real labels (quoted), not invented
        // panel names.
        let body_for = |id: &str| {
            HELP_TOUR_STEPS
                .iter()
                .find(|step| step.id == id)
                .map(|step| step.body)
                .unwrap_or_else(|| panic!("missing tour step {id:?}"))
        };
        assert!(body_for("welcome-import").contains("\"Media Pool\""));
        assert!(body_for("welcome-import").contains("\"Import media\""));
        assert!(body_for("timeline-basics").contains("\"Timeline\""));
        assert!(body_for("preview-transport").contains("\"Play\"/\"Pause\""));
        assert!(body_for("preview-transport").contains("\"Step -\"/\"Step +\""));
        assert!(body_for("inspector").contains("\"Inspector\""));
        assert!(body_for("inspector").contains("\"No clip selected.\""));
        assert!(body_for("export").contains("\"Export MP4...\""));
        assert!(body_for("export").contains("\"Export Video\""));
        assert!(body_for("export").contains("\"Export\""));
    }

    #[test]
    fn help_tour_navigation_bounds_and_progress() {
        let total = HELP_TOUR_STEPS.len();
        assert_eq!(total, 5);

        let mut state = HelpTourState::default();
        assert_eq!(state.current, None);
        assert_eq!(tour_progress(&state), (0, total));
        assert!(!state.is_first());
        assert!(!state.is_last());
        assert!(state.current_step().is_none());

        // Back from idle cannot start the tour; Next from idle does.
        state.prev();
        assert_eq!(state.current, None);
        state.next();
        assert_eq!(state.current, Some(0));
        assert!(state.is_first());
        assert!(!state.is_last());
        assert_eq!(tour_progress(&state), (1, total));
        assert_eq!(state.current_step().map(|step| step.id), Some("welcome-import"));

        // Back at the first step stays put (no wrap to the end).
        state.prev();
        assert_eq!(state.current, Some(0));

        // Walk to the last step; progress tracks the 1-based index.
        while !state.is_last() {
            state.next();
        }
        assert_eq!(state.current, Some(total - 1));
        assert_eq!(tour_progress(&state), (total, total));
        assert_eq!(state.current_step().map(|step| step.id), Some("export"));

        // Next at the last step stays put (no wrap, no auto-finish).
        state.next();
        assert_eq!(state.current, Some(total - 1));
        assert!(state.seen.is_empty(), "navigation alone records nothing as seen");

        state.prev();
        assert_eq!(state.current, Some(total - 2));
        assert_eq!(tour_progress(&state), (total - 1, total));

        // A hand-set out-of-range index clamps to the last step.
        state.current = Some(999);
        assert!(state.is_last());
        assert_eq!(tour_progress(&state), (total, total));
        state.next();
        assert_eq!(state.current, Some(total - 1));
        state.current = Some(999);
        state.prev();
        assert_eq!(state.current, Some(total - 2));
    }

    #[test]
    fn help_tour_finish_marks_seen_skip_does_not_and_reset_clears() {
        let mut state = HelpTourState::default();

        // Finish from idle records nothing.
        state.finish();
        assert_eq!(state.current, None);
        assert!(state.seen.is_empty());

        // Finish records the current step once and hides the tour.
        state.start();
        assert_eq!(state.current, Some(0));
        state.next();
        state.finish();
        assert_eq!(state.current, None);
        assert_eq!(state.seen, ["timeline-basics"]);

        // Re-finishing the same step on a later pass does not
        // duplicate the seen entry.
        state.start();
        state.next();
        state.finish();
        assert_eq!(state.seen, ["timeline-basics"]);

        // Skip hides the tour without marking the current step.
        state.start();
        state.next();
        state.next();
        state.skip();
        assert_eq!(state.current, None);
        assert_eq!(state.seen, ["timeline-basics"]);

        // Finish on the last step records that step too.
        state.start();
        while !state.is_last() {
            state.next();
        }
        state.finish();
        assert_eq!(state.seen, ["timeline-basics", "export"]);

        // Reset forgets both the position and the seen history.
        state.start();
        state.reset();
        assert_eq!(state.current, None);
        assert!(state.seen.is_empty());
        assert_eq!(tour_progress(&state), (0, HELP_TOUR_STEPS.len()));
    }

    #[test]
    fn render_help_tour_smoke_idle_and_mid_tour() {
        let ctx = Context::default();

        // Idle: renders the "Take a tour" branch; with no click
        // simulated the tour stays idle.
        let mut idle = HelpTourState::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_help_tour(ui, &mut idle);
            });
        });
        assert_eq!(idle.current, None);

        // Mid-tour: renders the current step; no click simulated,
        // so the position and seen history are unchanged.
        let mut mid = HelpTourState::default();
        mid.start();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_help_tour(ui, &mut mid);
            });
        });
        assert_eq!(mid.current, Some(0));
        assert!(mid.seen.is_empty());

        // Last step renders too (Finish branch, Next disabled).
        mid.current = Some(HELP_TOUR_STEPS.len() - 1);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_help_tour(ui, &mut mid);
            });
        });
        assert!(mid.is_last());
    }

    #[test]
    fn render_help_window_with_tour_keeps_tour_state() {
        let ctx = Context::default();

        // Tour showing a step: the window renders the tour section
        // below the shortcuts list and leaves the tour untouched
        // when no button is clicked.
        let mut state = ShortcutsHelpState {
            open: true,
            query: String::new(),
            tour: HelpTourState {
                current: Some(1),
                seen: Vec::new(),
            },
        };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_shortcuts_help_window(ctx, &mut state);
        });
        assert!(state.open);
        assert_eq!(state.tour.current, Some(1));
        assert!(state.tour.seen.is_empty());

        // Tour idle: the window renders its "Take a tour" branch
        // and stays idle without a click.
        let mut idle_state = ShortcutsHelpState {
            open: true,
            ..ShortcutsHelpState::default()
        };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_shortcuts_help_window(ctx, &mut idle_state);
        });
        assert!(idle_state.open);
        assert_eq!(idle_state.tour.current, None);
    }

    #[test]
    fn find_shortcut_conflicts_real_catalog_has_none() {
        // T1800: inspected all 81 SHORTCUTS chord labels by hand
        // (Space, J/K/L, Alt+J/Alt+L, the T3031 plain `E` extend,
        // Shift+L, the T2902 plain
        // `I`/`O` loop marks, the T2957 exact-Shift
        // `Shift+I`/`Shift+O` go-to marks and exact-Alt `Alt+X`
        // clear, the T2915 plain `Q`/`W` ripple trims and the
        // T3039 exact-`Shift` `Shift+Q`/`Shift+W` alias rows,
        // the T2948 plain `M` add-marker, the T3053 exact-Alt
        // `Alt+M` edit-marker and exact-`Cmd+Alt(+Shift)`
        // clear-marker chords, the T3088 exact-`Alt+Shift`
        // `Alt+Shift+M` add-clip-marker chord, and exact-Shift
        // `Shift+Up Arrow`/`Shift+Down Arrow` marker jumps,
        // the T2952 `Shift+K` targeted and `Ctrl/Cmd+Shift+K`
        // every-unlocked-track add-edit chords,
        // Alt(+Shift)+`[`/`]`, the
        // arrow/Home/End/zoom rows, Delete vs Shift+Delete, every
        // Ctrl/Cmd+ chord incl. Ctrl/Cmd+Z vs Ctrl/Cmd+Shift+Z vs
        // Ctrl/Cmd+Y, the T2190 Ctrl/Cmd+N/A/J, the T2535
        // Ctrl/Cmd+X/C/V and the T2939 Ctrl/Cmd+0/I, the plain
        // multicam digits `1`-`9`,
        // Alt(+Shift)+arrows, `[`/`]`, N, B, `?`, Escape, the single
        // shared Up/Down Arrow rows (Welcome + editor scopes),
        // Enter, Shift+Enter, Backspace): every label is distinct
        // even after trimming/lowercasing — near-misses such as
        // `L`/`Shift+L`, `K`/`Shift+K`/`Ctrl/Cmd+Shift+K`,
        // `Ctrl/Cmd+O`/`O`, `Ctrl/Cmd+I`/`I`, `E`/`Ctrl/Cmd+E`,
        // `I`/`Shift+I`, `O`/`Shift+O`, `Q`/`Shift+Q`, `W`/`Shift+W`,
        // `Ctrl/Cmd+X`/`Alt+X`,
        // `Up Arrow`/`Shift+Up Arrow` and
        // `Ctrl/Cmd+Z`/`Ctrl/Cmd+Shift+Z` differ in the chord
        // itself — so the pinned conflict count is 0. (The deferred
        // `Shift+E`/`Alt+E` side-filtered extends have no rows, so
        // plain `E` collides with nothing.)
        let conflicts = find_shortcut_conflicts(SHORTCUTS);
        assert_eq!(
            conflicts.len(),
            0,
            "real SHORTCUTS catalog must have no duplicate chords"
        );
        assert!(conflicts.is_empty());
        assert_eq!(conflicts, Vec::<ShortcutConflict>::new());
    }

    #[test]
    fn find_shortcut_conflicts_detects_normalized_duplicates_sorted() {
        // Synthetic catalog: case/whitespace variants of a chord are
        // one conflict, a singleton (`J`) is not reported, conflicts
        // sort by normalized chord (`ctrl/cmd+o` < `ctrl/cmd+s` <
        // `space`), and descriptions keep input order within a group.
        let entries: [ShortcutEntryType; 8] = [
            ("Ctrl/Cmd+S", "Save project"),
            (" space ", "Play / pause (duplicate row)"),
            ("Ctrl/Cmd+O", "Open project"),
            ("ctrl/cmd+s", "Save again"),
            ("SPACE", "Play again"),
            ("Ctrl/Cmd+O ", "Open again"),
            ("J", "Shuttle reverse"),
            (" ctrl/cmd+o", "Open third"),
        ];
        assert_eq!(
            find_shortcut_conflicts(&entries),
            vec![
                ShortcutConflict {
                    chord: "ctrl/cmd+o".to_owned(),
                    descriptions: vec![
                        "Open project".to_owned(),
                        "Open again".to_owned(),
                        "Open third".to_owned(),
                    ],
                },
                ShortcutConflict {
                    chord: "ctrl/cmd+s".to_owned(),
                    descriptions: vec!["Save project".to_owned(), "Save again".to_owned()],
                },
                ShortcutConflict {
                    chord: "space".to_owned(),
                    descriptions: vec![
                        "Play / pause (duplicate row)".to_owned(),
                        "Play again".to_owned(),
                    ],
                },
            ]
        );
    }

    #[test]
    fn find_shortcut_conflicts_empty_and_singleton_inputs_are_empty() {
        let empty: &[ShortcutEntryType] = &[];
        assert!(find_shortcut_conflicts(empty).is_empty());

        let distinct: [ShortcutEntryType; 3] = [
            ("Space", "Play / pause"),
            ("K", "Shuttle stop"),
            ("Shift+K", "Distinct chord example"),
        ];
        assert!(find_shortcut_conflicts(&distinct).is_empty());
    }

    #[test]
    fn shortcut_for_chord_real_catalog_and_whitespace_case_variants() {
        // T1847: verified against the real catalog above —
        // ("Ctrl/Cmd+S", "Save project") is a SHORTCUTS row.
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, "Ctrl/Cmd+S"),
            Some("Save project")
        );
        // Same trim + lowercase normalization find_shortcut_conflicts
        // uses, applied to both the query and each row's label.
        for chord in ["ctrl/cmd+s", "CTRL/CMD+S", " Ctrl/Cmd+S ", "\tCtrl/Cmd+s\n"] {
            assert_eq!(
                shortcut_for_chord(SHORTCUTS, chord),
                Some("Save project"),
                "chord {chord:?}"
            );
        }
        // Another real row, for the same variants.
        assert_eq!(shortcut_for_chord(SHORTCUTS, "space"), Some("Play / pause"));
        assert_eq!(
            shortcut_for_chord(SHORTCUTS, " SHIFT+DELETE "),
            Some(
                "Ripple-delete selected clip (following same-track clips shift left by its duration)"
            )
        );
    }

    #[test]
    fn shortcut_for_chord_miss_is_none_and_match_is_not_substring() {
        // No such chord in the real catalog.
        assert_eq!(shortcut_for_chord(SHORTCUTS, "Ctrl/Cmd+Q"), None);
        assert_eq!(shortcut_for_chord(SHORTCUTS, "F1"), None);
        // Blank queries match no real row (none has a blank label).
        assert_eq!(shortcut_for_chord(SHORTCUTS, ""), None);
        assert_eq!(shortcut_for_chord(SHORTCUTS, "   "), None);
        // Whole-label equality, not substring: prefixes/suffixes of
        // real chords miss even though a row contains them.
        assert_eq!(shortcut_for_chord(SHORTCUTS, "Ctrl/Cmd+Shift"), None);
        assert_eq!(shortcut_for_chord(SHORTCUTS, "Ctrl/Cmd"), None);
        assert_eq!(shortcut_for_chord(SHORTCUTS, "Shift"), None);
        // Empty catalog never matches.
        let empty: &[ShortcutEntryType] = &[];
        assert_eq!(shortcut_for_chord(empty, "Ctrl/Cmd+S"), None);
    }

    #[test]
    fn shortcut_for_chord_first_match_wins_on_duplicate_chords() {
        // Rows conflicting under find_shortcut_conflicts also collide
        // here; the first in input order is the documented winner.
        let entries: [ShortcutEntryType; 3] = [
            ("Ctrl/Cmd+S", "Save project"),
            (" ctrl/cmd+s ", "Save again"),
            ("J", "Shuttle reverse"),
        ];
        assert_eq!(shortcut_for_chord(&entries, "CTRL/CMD+S"), Some("Save project"));
        // A later duplicate is reachable only when it comes first.
        let reversed: [ShortcutEntryType; 2] = [
            ("ctrl/cmd+s", "Save again"),
            ("Ctrl/Cmd+S", "Save project"),
        ];
        assert_eq!(shortcut_for_chord(&reversed, "Ctrl/Cmd+S"), Some("Save again"));
    }

    #[test]
    fn shortcut_chords_for_action_real_catalog_substring_hits() {
        // Both Redo chords, in catalog order — the action-substring
        // counterpart of filter_shortcuts' action hits.
        let redo = vec!["Ctrl/Cmd+Shift+Z", "Ctrl/Cmd+Y"];
        for needle in ["redo", "REDO", "Redo", "  redo  "] {
            assert_eq!(
                shortcut_chords_for_action(SHORTCUTS, needle),
                redo,
                "needle {needle:?}"
            );
        }
        // Substring (not whole-action) matching: "Save project" also
        // prefixes "Save project as...", so both save rows hit.
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "save project"),
            vec!["Ctrl/Cmd+S", "Ctrl/Cmd+Shift+S"]
        );
        assert_eq!(
            shortcut_chords_for_action(SHORTCUTS, "Play / Pause"),
            vec!["Space"]
        );
        // Action text only: chord-label text that appears in no
        // action ("ctrl") matches nothing here.
        assert!(shortcut_chords_for_action(SHORTCUTS, "ctrl").is_empty());
        assert!(shortcut_chords_for_action(SHORTCUTS, "ctrl/cmd+s").is_empty());
    }

    #[test]
    fn shortcut_chords_for_action_miss_blank_and_input_order() {
        // Misses return an empty vec, not a panic.
        assert!(shortcut_chords_for_action(SHORTCUTS, "zzzz-not-an-action").is_empty());
        let empty: &[ShortcutEntryType] = &[];
        assert!(shortcut_chords_for_action(empty, "redo").is_empty());
        assert!(shortcut_chords_for_action(empty, "").is_empty());

        // Blank needle: contained in every action, so every chord
        // in input order (mirrors filter_shortcuts' blank rule).
        let all_keys: Vec<&'static str> = SHORTCUTS.iter().map(|(key, _)| *key).collect();
        for needle in ["", "   "] {
            assert_eq!(
                shortcut_chords_for_action(SHORTCUTS, needle),
                all_keys,
                "blank needle {needle:?}"
            );
        }

        // Input order preserved (not sorted), one label per row.
        let entries: [ShortcutEntryType; 3] = [
            ("Zed", "Alpha redo"),
            ("J", "Shuttle reverse"),
            ("Aye", "redo thing"),
        ];
        assert_eq!(
            shortcut_chords_for_action(&entries, "REDO"),
            vec!["Zed", "Aye"]
        );
    }

    #[test]
    fn shortcut_count_matches_shortcuts_len_directly_and_is_nonempty() {
        // T2141: consistency with the static itself (not a pinned
        // literal), and the catalog must never be empty.
        assert!(shortcut_count() > 0, "T2141: shortcut_count() must be > 0");
        assert_eq!(shortcut_count(), SHORTCUTS.len());
        assert!(SHORTCUTS.len() > 0);
    }

    #[test]
    fn shortcut_count_for_matches_len_for_shortcuts_and_synthetic_entries() {
        // T2141: the T1800 alias accepts SHORTCUTS directly, and the
        // count agrees with both shortcut_count() and the direct len.
        assert!(shortcut_count_for(SHORTCUTS) > 0);
        assert_eq!(shortcut_count_for(SHORTCUTS), SHORTCUTS.len());
        assert_eq!(shortcut_count_for(SHORTCUTS), shortcut_count());

        // Empty slice counts zero rows.
        let empty: &[ShortcutEntryType] = &[];
        assert_eq!(shortcut_count_for(empty), 0);
        assert_eq!(shortcut_count_for(empty), empty.len());

        // Synthetic catalog: row count, duplicates included.
        let entries: [ShortcutEntryType; 3] = [
            ("Ctrl/Cmd+S", "Save project"),
            ("ctrl/cmd+s", "Save again (duplicate chord, still a row)"),
            ("J", "Shuttle reverse"),
        ];
        assert_eq!(shortcut_count_for(&entries), 3);
        assert_eq!(shortcut_count_for(&entries), entries.len());
    }
}
