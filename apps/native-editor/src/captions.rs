//! Captions panel prototype (T536): cue list, selected-cue text editing,
//! add-at-playhead with next-cue clamping, delete, and style-preset state.
//!
//! The view model is [`CaptionCueView`] (start/end seconds, text, optional
//! speaker, the read-only `hidden` flag, the read-only per-cue
//! `style` carrier cloned from `model::Subtitle::style`, and the
//! read-only `caption_track_id` carrier cloned from
//! `model::Subtitle::caption_track_id` — T3011);
//! [`crate::model::Subtitle`] is the persistence model. Mapping
//! is field-for-field on those fields (`start_time`/`end_time`/`text`/
//! `speaker`/`hidden`/`style`/`caption_track_id`); everything else on
//! `Subtitle` (id, words, language, `extra`, ...) is preserved by
//! [`CaptionCueView::apply_to_model`], which overwrites only the four
//! panel fields on a clone of an existing subtitle (so it also preserves
//! the base subtitle's `style` verbatim, like `hidden` and
//! `caption_track_id`). The carried `hidden`, `style`, and
//! `caption_track_id` values are not panel-editable (style presets
//! still queue through `pending_style_cards` onto the model); they only
//! steer export derivation: `style` feeds per-cue burn-in styling in
//! [`build_ass_with_style`] when the panel ASS style is untouched,
//! burn-in ASS ([`build_ass_with_style`]) plus the CEA-608 SEI schedule
//! ([`caption_frame_schedule`]) skip hidden cues, and
//! `caption_track_id` feeds per-track derivation ([`pick_caption_track`]
//! and the `*_for_caption_track` builder variants, T3011). The panel's
//! canonical `cues` vec still flattens all tracks (see
//! [`CaptionsPanelState::from_model`]); T3015 adds a display-only track
//! filter over it ([`CaptionsPanelState::track_filter`]):
//! [`CaptionsPanelState::display_cue_indices`] derives the visible rows
//! while keeping each row's index into the full vec, so selection,
//! batch, style cards and the positional
//! [`apply_captions_to_model`] write-back (which truncates a filtered
//! slice — see its docs) all keep addressing the same cues. The
//! filtered list must never be substituted for `cues` itself.
//! T3079: the panel's Copy SRT/VTT/ASS actions are the derivation that
//! follows the filter — they use [`CaptionsPanelState::sanitized_track_filter`]
//! via the `*_for_caption_track` builders when a non-empty filter is
//! active (see [`CaptionsPanelState::copy_srt_text`]), else the legacy
//! whole-list builders byte-identically. Find/replace and the QC
//! section remain whole-list regardless of the filter (T3015 scope
//! exclusions, unchanged by T3079).
//! [`CaptionCueView::to_model`] mints a fresh subtitle with a placeholder
//! empty id — at the persistence boundary prefer `to_model_with_id` or
//! `apply_to_model` so ids are not lost. The view carries no
//! `words` (nor id/...), so `to_model` necessarily yields
//! `words: None`: that loss is inherent to a fresh conversion from the
//! view alone, and the preserving paths are `apply_to_model` (single cue)
//! and [`apply_captions_to_model`] (whole `project.timeline.subtitles`
//! vec, index-matched — see its docs), paired with
//! [`captions_from_project`] for reading the vec back into views.
//!
//! Style presets ([`CaptionStylePreset`]) are the panel's style cards:
//! [`style_card_to_model`] maps each onto `Subtitle.style` (a
//! `model::SubtitleStyle`), and the style row queues cards for the
//! selected/batch cue(s) in `pending_style_cards` for the integrator to
//! apply onto the model (preview rendering of the mapped style is still
//! separate; burn-in rendering is [`build_ass_with_style`]'s per-cue
//! resolution below).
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
//! Change tracking (T1247): the mutating panel methods and the
//! selected-cue text edit in [`render_captions_panel`] set
//! [`CaptionsPanelState::changed`] only when a cue value actually
//! differs, while [`CaptionsPanelState::from_model`] seeding and
//! `Default` start clean. After rendering, the integrator polls
//! [`CaptionsPanelState::take_changed`]; on `true` it writes the cues
//! back with [`apply_captions_to_model`] and marks the project dirty
//! (the `app.rs` captions window is that integrator).
//!
//! Times are `f64` seconds throughout, matching `model::Subtitle` and
//! `preview::TransportState`. New caption cues span
//! [`DEFAULT_CUE_DURATION_SEC`] (**3.0s** — this module's caption-cue
//! default) from the playhead, with the end clamped to the next cue's
//! start so the new cue never overlaps it (see [`clamped_end_sec`]). This
//! 3.0s caption default is distinct from the text-clip/title default of
//! 5.0s (`crate::text_clip::DEFAULT_DURATION_SEC` in `text_clip.rs`).
//!
//! Pure export builders ([`build_srt`] / [`build_vtt`] / [`build_ass`] /
//! [`build_ass_with_style`]) render a cue slice as SRT
//! (`HH:MM:SS,mmm`), WebVTT (`HH:MM:SS.mmm`), or SubStation Alpha
//! (`H:MM:SS.cc`, see [`ass_timecode`]) documents; saving the returned
//! string to a file is the caller's job. ASS output is parameterized by
//! [`AssStyle`] (whose `Default` is the former fixed T722 style, so
//! [`build_ass`] is byte-identical to before for unstyled cues). Style
//! precedence in [`build_ass_with_style`] (T2988, audit G2): an explicit
//! (non-default) panel style wins byte-identically for every cue; an
//! untouched default panel style instead defers to each cue's carried
//! `style` (mapped via `crate::export::ass_style_from_subtitle`, web
//! `drawCaption`'s per-cue `subtitle.style ?? {}` — see that builder).
//! [`to_srt`] / [`to_vtt`]
//! are the import/export pair names for the SRT/WebVTT builders and
//! delegate to [`build_srt`] / [`build_vtt`] unchanged.
//!
//! Pure import parsers ([`parse_srt`] / [`parse_vtt`] / [`parse_ass`])
//! invert the SRT / WebVTT / ASS builders: they take file text and return
//! cues (or a `String` error naming the offending block), touch no panel
//! state (in particular not the T1247 `changed` flag — an integrator that
//! loads parsed cues into a [`CaptionsPanelState`] owns the flag itself),
//! and write no files. Speaker handling is asymmetric, matching the
//! formats: SRT is plain text, so [`parse_srt`] always yields
//! `speaker: None` (the `Speaker: ` prefix [`to_srt`] emits is parsed
//! back as ordinary text — documented loss), while WebVTT
//! `<v Name>…</v>` voice tags round-trip through [`to_vtt`] /
//! [`parse_vtt`] and [`parse_ass`] mirrors [`build_ass`] (a structural
//! `Speaker` Format field when present, otherwise the builder's
//! `Speaker: ` text prefix — see its docs). Degenerate imported cues
//! (sanitized end at/before start, or blank text) are dropped, mirroring
//! `exportable_cues`, and file order is preserved (no sorting).
//!
//! File IO wrappers ([`cues_from_srt_file`] / [`cues_from_vtt_file`] /
//! [`cues_from_ass_file`] / [`write_srt_file`] / [`write_vtt_file`] /
//! [`write_ass_file`] / [`write_txt_file`], plus the extension-dispatching
//! [`write_cues_file`] / [`cues_from_file`] and the typed-format
//! [`write_cues_file_with_format`], dispatching on [`CaptionFileFormat`]
//! as parsed from an extension by [`caption_format_from_extension`]) are
//! the thin path-based counterparts of those builders/parsers: reads delegate to
//! [`parse_srt`] / [`parse_vtt`] / [`parse_ass`], writes create missing
//! parent directories and write [`to_srt`] / [`to_vtt`] /
//! [`build_ass`] output, and every IO or parse failure names the path.
//! They take a path directly — picking one via a native file dialog is
//! the app/integrator follow-up — and, like the parsers, touch no panel
//! state. Speaker handling is inherited from the parsers/builders: SRT
//! stays lossy (see above), WebVTT voice tags round-trip, and ASS's
//! builder-written `Speaker: ` text prefix is recovered as the speaker
//! by [`parse_ass`] (the builder's sanitizing aside — see
//! [`build_ass_with_style`]). TXT is write-only here: there is no
//! `cues_from_txt_file`, deliberately — the whole-second plain-text
//! format [`crate::transcript::build_txt`] emits carries start times
//! only (no end times) and preserves multiline cue text as untimestamped
//! continuation lines, so any reader would have to invent end times and
//! guess cue boundaries/speakers rather than parse unambiguously (see
//! [`write_txt_file`]). The dispatchers keep that asymmetry:
//! [`write_cues_file`] accepts `.txt` (delegating to [`write_txt_file`]),
//! while [`cues_from_file`] rejects `.txt` alongside unknown/missing
//! extensions rather than inventing cues from it.
//! [`write_cues_file_with_format`] takes the format explicitly instead
//! of from the path, so it writes in that format whatever extension
//! (if any) `path` carries.
//!
//! Pure cue-timing ops ([`shift_cues`] / [`trim_cues_to_range`] /
//! [`nudge_cue_times`]) retime cues in place without touching text or
//! speaker: shift preserves each cue's duration (clamping the applied
//! delta per cue so no start goes below zero), trim keeps only the part
//! of each cue overlapping a range, and a single-edge nudge is rejected
//! when it would leave a cue shorter than [`MIN_CUE_DURATION_SEC`].
//! [`split_cue_at`] splits one cue into two at a strictly interior time,
//! dividing its words proportionally by the time fraction (with a
//! full-text-duplication fallback for single-word cues — `CaptionCueView`
//! carries no per-word timings, only `text` + `speaker`).
//! [`merge_cues`] merges two *adjacent* cues (`second == first + 1` only)
//! into the left cue: trimmed texts joined with a single space, times
//! spanning left-start to right-end (sanitized, degenerate spans kept),
//! and the left speaker unless it is blank.
//! [`shifted_cues`] is the Vec-returning single-set shift (delegating to
//! the in-place [`shift_cues`] on a clone, then sanitizing bounds) and
//! [`merge_cue_sets`] combines a base set with an offset extra set:
//! blank/degenerate cues dropped via `exportable_cues`, stable-sorted by
//! (start, end) with base before extra on exact ties, and overlapping
//! pairs both kept for caller QC to flag.
//! [`CaptionsPanelState`] wraps them (`shift_cues` / `shift_selected` /
//! `nudge_selected_edge` / `trim_cues_to_range` /
//! `split_selected_at_playhead` / `merge_selected_with_next`) keeping the
//! selection valid; the selected-cue inspector wires Split / Merge /
//! Nudge-left / Nudge-right buttons to the split/merge/shift wrappers.
//!
//! Pure translation application ([`apply_translations`] /
//! [`translated_cues_with_fallback`]) replaces cue texts positionally
//! with caller-supplied translations, preserving times and speaker (and,
//! in the fallback variant, an original text wherever a translation is
//! missing or blank). The prompt/parser pair ([`build_translation_prompt`] /
//! [`parse_translation_reply`], over [`TRANSLATION_LANGUAGES`] and
//! [`DEFAULT_TRANSLATION_LANGUAGE`]) mirrors web
//! `packages/core/src/captions/caption-translate.ts:151-186`: cues travel
//! as a JSON array of strings and must return as one of the same length.
//! Parsing is strict (a length mismatch is an `Err`, never padded or
//! truncated — T2324), so [`translated_cues_with_fallback`] after a
//! successful parse only guards blank entries. Sending the prompt to a
//! provider — the translation engine transport — is the caller's
//! follow-up; batching stays caller-side too.
//!
//! Pure caption find & replace ([`CaptionSearchOptions`] /
//! [`count_caption_matches`] / [`replace_caption_matches`]) mirrors the
//! web `createCaptionSearch` in `apps/web/src/utils/caption-search.ts`
//! (used by `CaptionEditorPanel.tsx`): the query is a **literal** string
//! (web escapes every regex metacharacter, so punctuation and `$` in the
//! query/replacement are never syntax), matching is non-overlapping
//! left-to-right, `match_case` selects exact vs `to_lowercase` folding,
//! and `whole_word` requires non-word neighbours. The panel find row in
//! [`render_captions_panel`] drives the same ops via
//! [`CaptionsPanelState::caption_search`] / `replacement`.
//!
//! Pure caption QC ([`run_caption_qc`] / [`qc_summary`] /
//! [`render_caption_qc_section`]) mirrors web `checkCaptions` in
//! `packages/core/src/captions/caption-qc.ts` (`DEFAULT_CAPTION_QC` at
//! its lines 66-75): at most 17 chars/sec and 180 words/min, 2 rows of
//! 42 chars, 5/6s..7s duration, and a 2-frame (at 25fps) minimum gap
//! between cues. Adaptations for the native view type: issues carry a
//! 0-based [`CaptionQcIssue::cue_index`] into the input slice (web's
//! `cueId` + 1-based time-order `cueIndex` have no native home —
//! [`CaptionCueView`] has no id, and although it now carries
//! `caption_track_id` read-only (T3011), the web track filter and
//! custom-limit overrides are still not ported here: a caller wanting
//! per-track QC passes [`pick_caption_track`]'s output in itself,
//! and `cue_index` then indexes that picked slice), while issue
//! *messages* keep web's 1-based time-order cue numbers verbatim. There
//! is deliberately no inverted-time kind (web has none): a zero or
//! negative duration surfaces as [`CaptionQcKind::VeryShortDuration`]
//! (cps/wpm are skipped for `duration <= 0`, exactly as web's
//! `duration > 0` guard), and severity is not carried by the native
//! issue struct.
//!
//! Pure CEA-608 SEI builders ([`build_sei_caption_payload`] /
//! [`build_cc_data_payload`] / [`build_cea608_sei_nal`] /
//! [`sei_payload_hex`]) mirror web `buildCcDataPayload` /
//! `buildCea608SeiNal` in `packages/core/src/captions/cea608-sei.ts`
//! (ATSC A/53 `cc_data` in a `user_data_registered_itu_t_t35` SEI, the
//! x264 `-a53cc` shape; goldens from `cea608-sei.test.ts`). The web
//! input is CEA-608 byte pairs ([`Cc608Pair`]), not a cue: the SCC
//! encoder port ([`encode_scc`] / [`caption_frame_schedule`], mirroring
//! `captions/scc.ts` + `sccToFrameSchedule` in `cea608-sei.ts`, over
//! the CEA-608 byte tables in `cea608-tables.ts` and the timecode
//! helpers in `caption-timecode.ts`) derives parity-applied pairs
//! from cue text/times and schedules one pair per frame, matching
//! web's `encodeScc` slot map. Adaptations: [`CaptionCueView`] now
//! carries `caption_track_id` read-only (T3011), so
//! [`pick_caption_track`] / [`caption_frame_schedule_for_caption_track`]
//! can select one track, while the legacy [`caption_frame_schedule`]
//! still takes all (visible) cues; and the view has
//! no cue id (issues carry a 0-based input `cue_index`), cue selection
//! reuses the native sanitized-time rule of `exportable_cues`, and
//! the speaker field is not written into SCC text (web's encoder
//! likewise encodes `text` only). Invalid pair counts (0 or >
//! [`CEA608_SEI_MAX_PAIRS`]) yield an empty payload/NAL/hex instead
//! of web's throw. Inserting a
//! built SEI NAL into an AVCC sample is ported as
//! [`insert_sei_into_avcc_sample`] (4-byte length prefixes) /
//! [`insert_sei_into_avcc_sample_with_length_size`] (web's avcC
//! `lengthSize` parameter, `cea608-sei.ts:169-196`): `Some` only
//! when the SEI was inserted directly before the first VCL NAL,
//! `None` for web's unchanged cases (already-A53 / no-VCL /
//! malformed-before-VCL). The file-level MP4 pass
//! (`export/caption-sei-embed.ts`, box/sample-table patching around
//! the same call at its line 271) remains the integrator's muxing.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::Path;

use egui::Ui;
use serde::{Deserialize, Serialize};

use crate::model;

/// Default duration (seconds) of a newly created caption cue: **3.0s**.
///
/// This is the caption-cue default only — [`clamped_end_sec`] uses it for
/// add-at-playhead cues (subject to next-cue clamping). It is distinct
/// from the text-clip/title default of 5.0s
/// (`crate::text_clip::DEFAULT_DURATION_SEC` in `text_clip.rs`); do not
/// assume parity from similarly named constants across modules. There is
/// intentionally no `DEFAULT_DURATION_SEC` alias in this module: that name
/// in `text_clip.rs` means 5.0s, so re-exporting it here for 3.0s would
/// invite the wrong import.
pub const DEFAULT_CUE_DURATION_SEC: f64 = 3.0;

/// Text used for a cue added from the panel when the draft field is blank.
pub const DEFAULT_NEW_CUE_TEXT: &str = "New caption";

/// Minimum cue duration (seconds) a single-edge nudge
/// ([`nudge_cue_times`]) may leave behind: a nudge whose result would
/// be shorter than this is rejected, cue untouched. **0.1s**, matching
/// the house minimum clip/transition duration
/// (`crate::timeline::MIN_CLIP_DURATION_SEC`,
/// `crate::transitions::MIN_DURATION_SEC`); this module previously had
/// no minimum-duration constant, so this defines it. Only nudges are
/// floored: [`shift_cues`] preserves durations whatever they are and
/// [`trim_cues_to_range`] keeps any positive-length overlap.
pub const MIN_CUE_DURATION_SEC: f64 = 0.1;

/// Alias for [`MIN_CUE_DURATION_SEC`] (same **0.1s** value, without the
/// `_SEC` suffix).
pub const MIN_CUE_DURATION: f64 = MIN_CUE_DURATION_SEC;

/// Step (seconds) of the selected-cue inspector's "Nudge left/right"
/// buttons: a whole-cue shift by this amount via
/// [`CaptionsPanelState::shift_selected`] (both edges, duration kept),
/// distinct from the single-edge [`CaptionsPanelState::nudge_selected_edge`].
pub const CUE_NUDGE_STEP_SEC: f64 = 0.1;

/// Maximum length (in `char`s) of a sanitized panel track-filter value
/// ([`CaptionsPanelState::set_track_filter`] /
/// [`CaptionsPanelState::sanitized_track_filter`], T3015): real track
/// ids are short (`"en"`, `"es-2"`, `"cap-1"`), so 64 is generous
/// headroom while keeping a direct setter call from storing an
/// unbounded string. Selector options come from ids already present on
/// cues; an id longer than this would be capped on selection and then
/// match no cue (see the setter docs).
pub const MAX_CAPTION_TRACK_FILTER_LEN: usize = 64;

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
/// the subset of [`model::Subtitle`] the panel edits, plus the model's
/// `hidden` flag, per-cue `style`, and `caption_track_id`, all carried
/// read-only for export derivation (the panel never toggles/edits them
/// directly: [`Self::apply_to_model`] preserves the model's values, and
/// [`Self::from_model`] is the only production constructor that sets
/// them); see the module docs for how the remaining model fields survive
/// a round trip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptionCueView {
    pub start_sec: f64,
    pub end_sec: f64,
    pub text: String,
    pub speaker: Option<String>,
    /// Mirrors `model::Subtitle::hidden`: `Some(true)` maps to `true`,
    /// `None`/`Some(false)` map to `false` (serde-defaulted so pre-field
    /// payloads still deserialize as visible). Hidden cues are excluded
    /// from burn-in ASS ([`build_ass_with_style`]) and from the CEA-608
    /// SEI schedule ([`caption_frame_schedule`]) — web parity with
    /// `burnedInSubtitles` (`caption-export.ts:66`, `!cue.hidden`) — but
    /// remain in the panel list and in the SRT/VTT builders.
    #[serde(default)]
    pub hidden: bool,
    /// Mirrors `model::Subtitle::style` verbatim (T2988): copied by
    /// [`Self::from_model`], minted back by [`Self::to_model_with_id`],
    /// and preserved from the base by [`Self::apply_to_model`] (so a
    /// manually edited `view.style` is *not* written through that path —
    /// the model's style stays owned by the preset-card write-back,
    /// exactly like `hidden`). The panel never edits it directly.
    ///
    /// Its only consumer is burn-in style resolution in
    /// [`build_ass_with_style`]: with an untouched (default) panel
    /// [`AssStyle`] the cue's style is mapped via
    /// `crate::export::ass_style_from_subtitle` into a per-cue ASS
    /// `Style:` line; with an explicit panel style it is ignored there.
    /// `None` (the [`Self::new`] / import / add-at-playhead value) renders
    /// with the panel/default style exactly as before this field existed.
    ///
    /// Serde: defaulted (pre-field payloads deserialize as `None`) and
    /// skipped when `None`, mirroring `model::Subtitle::style`, so
    /// unstyled-cue payloads are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<model::SubtitleStyle>,
    /// Mirrors `model::Subtitle::caption_track_id` verbatim (T3011):
    /// copied by [`Self::from_model`], minted back by
    /// [`Self::to_model_with_id`], and preserved from the base by
    /// [`Self::apply_to_model`] (so a manually retagged `view` is *not*
    /// written through that path — the panel never edits it directly,
    /// exactly like `hidden`/`style`). `None` is an untagged cue on the
    /// default track; `Some("")` is the same default track under web's
    /// `cue.captionTrackId ?? ""` normalization
    /// (`caption-formats.ts:511`).
    ///
    /// Its only consumer is per-track derivation: [`pick_caption_track`]
    /// (and the `*_for_caption_track` builders built on it) matches a
    /// requested non-empty track id against this field exactly. The
    /// panel's canonical cue list still flattens every track (see
    /// [`CaptionsPanelState::from_model`]); the T3015 header selector
    /// filters only the *displayed* rows by this field (see
    /// [`CaptionsPanelState::display_cue_indices`]), and per-track
    /// panel seeding remains available via
    /// [`CaptionsPanelState::from_model_for_caption_track`] (not used
    /// by the selector, whose flattened seeding keeps positional
    /// write-back safe).
    ///
    /// Serde: defaulted (pre-field payloads deserialize as `None`) and
    /// skipped when `None`, mirroring `model::Subtitle::caption_track_id`,
    /// so untagged-cue payloads are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption_track_id: Option<String>,
}

impl CaptionCueView {
    /// Faithful constructor: fields are stored as given (no sanitizing), so
    /// a view built from a model value converts back unchanged. The cue is
    /// visible (`hidden: false`), unstyled (`style: None` — signature
    /// unchanged, so existing `::new` callers keep compiling; assign
    /// `style` afterwards or use [`Self::from_model`] for a styled cue),
    /// and untagged (`caption_track_id: None`, the default track);
    /// use [`make_caption_at_playhead`] for playhead-based creation, which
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
            hidden: false,
            style: None,
            caption_track_id: None,
        }
    }

    /// View from a persistence-model subtitle (copies the four panel fields
    /// plus `hidden`, via `subtitle.hidden.unwrap_or(false)`, the
    /// per-cue `style` verbatim — the pass-through the burn-in path
    /// relies on: callers deriving views from `model::Subtitle`s, as the
    /// app's `BurnInPlan` sites do, need no extra style plumbing — and
    /// `caption_track_id` verbatim, the pass-through per-track
    /// derivation ([`pick_caption_track`]) relies on).
    pub fn from_model(subtitle: &model::Subtitle) -> Self {
        Self {
            start_sec: subtitle.start_time,
            end_sec: subtitle.end_time,
            text: subtitle.text.clone(),
            speaker: subtitle.speaker.clone(),
            hidden: subtitle.hidden.unwrap_or(false),
            style: subtitle.style.clone(),
            caption_track_id: subtitle.caption_track_id.clone(),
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
    ///
    /// Limitation (words): `CaptionCueView` has no `words` field — it
    /// carries only start/end/text/speaker/hidden/style/caption_track_id —
    /// so there is nothing to map from and `words` is hard-coded `None`
    /// here; likewise `id` is the caller's, and
    /// animation/speaker_base/language/cue_settings/`extra` are all
    /// empty. The carried model-only fields that do round-trip are
    /// `style` and `caption_track_id` (verbatim clones) and `hidden`,
    /// lossily: `Some(true)` iff the view is hidden, `None` otherwise
    /// (so a visible view mints exactly the model value it minted before
    /// the field existed). This conversion therefore cannot
    /// preserve a source subtitle's words.
    /// To preserve them, apply onto the existing subtitle instead:
    /// [`Self::apply_to_model`] for one cue, or
    /// [`apply_captions_to_model`] for a whole project vec.
    pub fn to_model_with_id(&self, id: impl Into<String>) -> model::Subtitle {
        model::Subtitle {
            id: id.into(),
            text: self.text.clone(),
            start_time: self.start_sec,
            end_time: self.end_sec,
            style: self.style.clone(),
            words: None,
            animation_style: None,
            speaker: self.speaker.clone(),
            speaker_base: None,
            language: None,
            caption_track_id: self.caption_track_id.clone(),
            hidden: if self.hidden { Some(true) } else { None },
            cue_settings: None,
            extra: BTreeMap::new(),
        }
    }

    /// Clone `base` with the four panel fields overwritten from this view.
    /// Every other field of `base` (id, style, words, language,
    /// `caption_track_id`, `extra`, ...) is preserved — including `style`
    /// and `caption_track_id`: this view's carried `style` /
    /// `caption_track_id` are *not* written through here (the `hidden`
    /// precedent; preset cards reach the model via the integrator's
    /// `apply_pending_style_cards` path, and retagging a cue is likewise
    /// a model-side write, not a panel edit). So
    /// `view.apply_to_model(original) == original` whenever the view came
    /// from `original` via [`Self::from_model`] and was not edited.
    pub fn apply_to_model(&self, base: &model::Subtitle) -> model::Subtitle {
        model::Subtitle {
            start_time: self.start_sec,
            end_time: self.end_sec,
            text: self.text.clone(),
            speaker: self.speaker.clone(),
            ..base.clone()
        }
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

    /// Precise per-row meta label for this cue (speaker prefix when
    /// present + SRT-format `start → end` times); see [`cue_meta_label`].
    pub fn meta_label(&self) -> String {
        cue_meta_label(self)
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

/// Whether a cue carrying `cue_track_id` belongs to the track requested
/// by `requested` (the shared core of [`pick_caption_track`] and the
/// model-side derivation helpers). Native legacy rule (T3011):
/// `requested` `None` *or* `Some("")` selects every cue; a non-empty
/// `Some(id)` selects only cues whose carried id is exactly
/// `Some(id)` — untagged (`None`) and empty-tagged (`Some("")`) cues
/// are excluded. Web diverges on `""` only: there `""` selects just
/// the default track (`(c.captionTrackId ?? "") === ""`,
/// `scc.ts:459`); see [`pick_caption_track`]. Pure.
fn caption_track_matches(cue_track_id: Option<&str>, requested: Option<&str>) -> bool {
    match requested {
        None | Some("") => true,
        Some(id) => cue_track_id == Some(id),
    }
}

/// Views for the subtitles of one caption track, in slice order: the
/// model-side counterpart of [`pick_caption_track`] (same matching
/// rule, via `caption_track_matches` on
/// `model::Subtitle::caption_track_id`). `None`/`Some("")` keeps every
/// subtitle, so `views_from_model_for_caption_track(subs, None)` equals
/// [`views_from_model`]; a non-empty `Some(id)` keeps only that
/// track's subtitles. No sorting (cf. [`CaptionsPanelState::from_model`],
/// which sorts). Pure.
pub fn views_from_model_for_caption_track(
    subtitles: &[model::Subtitle],
    caption_track_id: Option<&str>,
) -> Vec<CaptionCueView> {
    subtitles
        .iter()
        .filter(|subtitle| {
            caption_track_matches(subtitle.caption_track_id.as_deref(), caption_track_id)
        })
        .map(CaptionCueView::from_model)
        .collect()
}

/// One caption track's summary: port of web `CaptionTrackSummary`
/// (`caption-formats.ts:501-506`). `id` is the normalized track id
/// (`""` = the default track, i.e. untagged cues); `language` is the
/// first non-empty `model::Subtitle::language` seen on the track, if
/// any (always `None` for summaries built from [`CaptionCueView`]s,
/// which carry no language); `cue_count` counts every cue on the
/// track (blank/degenerate cues included, as web counts them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionTrackSummary {
    pub id: String,
    pub language: Option<String>,
    pub cue_count: usize,
}

/// Distinct caption tracks in `subtitles`, sorted by track id: port of
/// web `listCaptionTracks` (`caption-formats.ts:508-518`), grouping on
/// `captionTrackId ?? ""` so untagged and empty-tagged cues share the
/// default track (`""`, which sorts first). Web sorts with
/// `localeCompare`; native sorts by byte order — identical for ASCII
/// ids (`""`, `"en"`, `"es"`, …), possibly different for ids whose
/// collation order differs from byte order. Empty input yields an
/// empty vec. Pure.
pub fn list_caption_tracks(subtitles: &[model::Subtitle]) -> Vec<CaptionTrackSummary> {
    let mut tracks: BTreeMap<String, CaptionTrackSummary> = BTreeMap::new();
    for subtitle in subtitles {
        let id = subtitle.caption_track_id.clone().unwrap_or_default();
        let entry = tracks
            .entry(id.clone())
            .or_insert_with(|| CaptionTrackSummary {
                id,
                language: None,
                cue_count: 0,
            });
        entry.cue_count += 1;
        if entry.language.is_none() {
            if let Some(language) = subtitle.language.as_deref() {
                if !language.is_empty() {
                    entry.language = Some(language.to_string());
                }
            }
        }
    }
    tracks.into_values().collect()
}

/// Sanitize a panel track-filter value (T3015): `None` stays `None`;
/// `Some(raw)` is trimmed (Unicode whitespace, like
/// [`CaptionSearchOptions::sanitized`]) and capped at
/// [`MAX_CAPTION_TRACK_FILTER_LEN`] chars; an empty/whitespace-only
/// result becomes `None` (all tracks), matching
/// [`pick_caption_track`]'s native rule that `""` selects every cue.
/// Interior characters are preserved verbatim (matching stays exact).
/// Pure.
fn sanitize_caption_track_filter(filter: Option<&str>) -> Option<String> {
    let raw = filter?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(
            trimmed
                .chars()
                .take(MAX_CAPTION_TRACK_FILTER_LEN)
                .collect(),
        )
    }
}

/// Display label for a panel track-filter value (T3015): sanitized via
/// the same rule as [`CaptionsPanelState::set_track_filter`], so
/// `None`/empty/whitespace yields `"All tracks"` and `Some(id)` yields
/// the (trimmed/capped) id verbatim. Pure.
pub fn caption_track_filter_label(filter: Option<&str>) -> String {
    match sanitize_caption_track_filter(filter) {
        None => "All tracks".to_string(),
        Some(id) => id,
    }
}

/// Display label for one caption-track summary in the panel track
/// selector (T3015): the track id, with the summary's language appended
/// as `"{id} ({language})"` when a non-empty one is present — note
/// summaries built panel-side ([`CaptionsPanelState::caption_tracks`])
/// always carry `language: None` ([`CaptionCueView`] has no language
/// field), so panel labels are the bare id, while model-side summaries
/// from [`list_caption_tracks`] can show it. The default track
/// (`id == ""`) labels as its language when present, else
/// `"Default track"`; the selector does not offer it as a choice (see
/// [`CaptionsPanelState::selectable_caption_tracks`]). Pure.
pub fn caption_track_summary_label(summary: &CaptionTrackSummary) -> String {
    let language = summary
        .language
        .as_deref()
        .map(str::trim)
        .filter(|language| !language.is_empty());
    match (summary.id.as_str(), language) {
        ("", Some(language)) => language.to_string(),
        ("", None) => "Default track".to_string(),
        (id, Some(language)) => format!("{id} ({language})"),
        (id, None) => id.to_string(),
    }
}

/// Caption cue views for `project.timeline.subtitles`, in stored order:
/// a thin wrapper over [`views_from_model`] on that vec. Model-only fields
/// (id, words, language, `extra`, ...) are not carried by the view (its
/// per-cue `style` *is* carried, read-only — see [`CaptionCueView`]);
/// pair this with [`apply_captions_to_model`] to write edits back
/// without losing the rest. Pure.
pub fn captions_from_project(project: &model::Project) -> Vec<CaptionCueView> {
    views_from_model(&project.timeline.subtitles)
}

/// Caption cue views for one track of `project.timeline.subtitles`, in
/// stored order: [`views_from_model_for_caption_track`] on that vec.
/// `None`/`Some("")` is the legacy all-tracks view — exactly
/// [`captions_from_project`]. Pure.
pub fn captions_from_project_for_caption_track(
    project: &model::Project,
    caption_track_id: Option<&str>,
) -> Vec<CaptionCueView> {
    views_from_model_for_caption_track(&project.timeline.subtitles, caption_track_id)
}

/// Write `cues` back into `project.timeline.subtitles`, preserving every
/// model-only field of matched subtitles.
///
/// Matching strategy — **index-based, not id-based**:
/// [`CaptionCueView`] has no `id` field (only start/end/text/speaker), so
/// id matching is impossible. Pairing is positional: `cues[i]` is applied
/// to the existing `subtitles[i]`, on the assumption that the cue was
/// derived from that subtitle (e.g. via [`captions_from_project`] /
/// [`views_from_model`]) and the two lists have not been reordered
/// relative to each other. Model-only fields stay with the *position*,
/// not with cue content: if a caller sorts or reorders cues before
/// write-back, a cue inherits the words/id/`extra` of whichever subtitle
/// previously sat at its index, which may then be stale for its text.
///
/// Length reconciliation, in order:
///
/// * Matched pairs (`i < min(old_len, cues.len())`): the existing
///   subtitle at `i` is cloned and only the four panel fields are
///   overwritten from `cues[i]` (via [`CaptionCueView::apply_to_model`]):
///   `text`, `start_time`, `end_time`, `speaker`. Everything else is
///   preserved verbatim: `id`, `style`, `words` (including each word's
///   own `extra`), `animation_style`, `speaker_base`, `language`,
///   `caption_track_id`, `hidden`, `cue_settings`, and the subtitle-level
///   `extra`. Note the words are preserved *verbatim* even when the
///   panel edit changed the text or times they were timed against —
///   retiming/regenerating words is outside this view's vocabulary, so
///   callers that need fresh word timings must update `words` on the
///   model subtitles separately afterwards.
/// * Appended cues (`cues.len() > old_len`): each cue beyond the old
///   length becomes a fresh subtitle via [`CaptionCueView::to_model`] —
///   placeholder empty `id`, `words: None`, all other optionals `None`,
///   empty `extra`. The persistence boundary should mint real ids for
///   these afterwards (no id supply exists in this bulk API).
/// * Truncated cues (`cues.len() < old_len`): the stored vec is truncated
///   to `cues.len()`, dropping the tail subtitles (and their words/
///   `extra`/...) — this is the deletion path, so passing a partial or
///   filtered cue slice intentionally deletes the tail; an empty `cues`
///   slice clears `project.timeline.subtitles` entirely.
///
/// Other project/timeline fields are untouched. Round-trip: applying
/// `captions_from_project(project)` back unedited leaves
/// `project.timeline.subtitles` exactly equal to the original vec.
pub fn apply_captions_to_model(project: &mut model::Project, cues: &[CaptionCueView]) {
    let subtitles = &mut project.timeline.subtitles;
    let common_len = subtitles.len().min(cues.len());
    for index in 0..common_len {
        let updated = cues[index].apply_to_model(&subtitles[index]);
        subtitles[index] = updated;
    }
    if cues.len() > common_len {
        subtitles.extend(cues[common_len..].iter().map(CaptionCueView::to_model));
    } else if subtitles.len() > common_len {
        subtitles.truncate(common_len);
    }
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

/// `"{start} → {end}"` label for a cue's time range at millisecond
/// precision, each bound formatted by [`format_srt_timestamp`]
/// (`HH:MM:SS,mmm` — the exact formatting SRT export uses via
/// [`build_srt`], hours included), so panel rows can show precise
/// timings (unlike [`timecode_range`]'s tenth-second `mm:ss.s`).
/// Non-finite/negative bounds sanitize to zero via that formatter.
/// Pure.
pub fn format_cue_times(start_sec: f64, end_sec: f64) -> String {
    format!(
        "{} → {}",
        format_srt_timestamp(start_sec),
        format_srt_timestamp(end_sec)
    )
}

/// Per-row meta line for `cue`: [`format_cue_times`] prefixed with
/// `"{speaker}: "` when `speaker` is `Some` and non-blank after
/// trimming (the speaker is trimmed and CR/LF flattened to spaces,
/// mirroring [`build_srt`]'s speaker sanitizing), otherwise just the
/// times. Pure.
pub fn cue_meta_label(cue: &CaptionCueView) -> String {
    let times = format_cue_times(cue.start_sec, cue.end_sec);
    match cue.speaker.as_deref() {
        Some(speaker) if !speaker.trim().is_empty() => {
            let speaker = speaker.trim().replace(['\r', '\n'], " ");
            format!("{speaker}: {times}")
        }
        _ => times,
    }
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

/// Earliest start / latest end across `cues`: `(min start, max end)` over
/// the valid cues, each edge passed through `sanitize_sec` (non-positive
/// times become `0.0` — but see the validity rules below). Order
/// independent; `cues` is neither mutated nor sorted. Pure.
///
/// A cue counts only when both of its times are usable:
///
/// * **Both raw times finite**, checked *before* sanitizing (the same
///   raw-`is_finite` guard [`next_cue_start_after`] applies to starts,
///   extended to both edges). This pre-check matters: `sanitize_sec`
///   maps a non-finite time to `0.0`, so a NaN-start cue would otherwise
///   drag the minimum to `0.0`, and a valid start paired with a
///   non-finite end would still claim its start. If either raw time is
///   NaN or infinite the whole cue is skipped.
/// * **Sanitized end strictly after sanitized start** — the temporal
///   half of `exportable_cues`' rule, so zero-duration, inverted, and
///   negative-clamped-to-a-point (`0.0..0.0`) cues are skipped and the
///   returned span can never invert. Finite negative times that survive
///   this rule clamp to `0.0` (e.g. `-2.0..6.0` contributes a `0.0`
///   start).
///
/// Text and speaker are ignored: unlike `exportable_cues`, a blank-text
/// cue still occupies its time range, because this is a span of cue
/// *times*, not an export selection.
///
/// Returns `(0.0, 0.0)` when no cue is valid (empty slice, or every cue
/// skipped above) — read that as "no span"; a valid span always has
/// `end > start >= 0.0`, so it stays distinguishable from this fallback.
pub fn cues_time_span(cues: &[CaptionCueView]) -> (f64, f64) {
    let mut span: Option<(f64, f64)> = None;
    for cue in cues {
        if !cue.start_sec.is_finite() || !cue.end_sec.is_finite() {
            continue;
        }
        let start = sanitize_sec(cue.start_sec);
        let end = sanitize_sec(cue.end_sec);
        if end <= start {
            continue;
        }
        span = Some(match span {
            Some((min_start, max_end)) => (min_start.min(start), max_end.max(end)),
            None => (start, end),
        });
    }
    span.unwrap_or((0.0, 0.0))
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
/// [`clamped_end_sec`] end, `speaker: None`, `style: None`,
/// `caption_track_id: None` (a new cue lands untagged, on the default
/// track — retagging it for a per-track panel is the app follow-up).
/// Does not mutate `existing`.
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
        hidden: false,
        style: None,
        caption_track_id: None,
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

/// Stable-sort permutation of `cues` by `start_sec`, using the same
/// comparator as [`sort_cues`]: `order[new_index]` is the old index now at
/// `new_index`. Lets callers track a specific cue (by old index, not by
/// value equality, so identical duplicates stay distinct) across a sort.
fn sorted_order(cues: &[CaptionCueView]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..cues.len()).collect();
    order.sort_by(|&a, &b| {
        cues[a]
            .start_sec
            .partial_cmp(&cues[b].start_sec)
            .unwrap_or(Ordering::Equal)
    });
    order
}

/// Reorder `cues` according to a [`sorted_order`] permutation.
fn apply_order(cues: &mut Vec<CaptionCueView>, order: &[usize]) {
    let old = std::mem::take(cues);
    *cues = order.iter().map(|&idx| old[idx].clone()).collect();
}

/// Whether two cues carry identical panel values. Times compare by
/// `to_bits` rather than `==` so a pre-existing non-finite time (where
/// `NaN != NaN`) does not make an unchanged snapshot look different —
/// used for the [`CaptionsPanelState::changed`] snapshot compares in
/// the sort / trim / replace-all wrappers.
fn same_cue_values(a: &CaptionCueView, b: &CaptionCueView) -> bool {
    a.start_sec.to_bits() == b.start_sec.to_bits()
        && a.end_sec.to_bits() == b.end_sec.to_bits()
        && a.text == b.text
        && a.speaker == b.speaker
        && a.caption_track_id == b.caption_track_id
}

/// Whether two cue slices carry identical panel values, element-wise
/// (see [`same_cue_values`]).
fn same_cues(a: &[CaptionCueView], b: &[CaptionCueView]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_cue_values(x, y))
}

/// Whether `order` is a valid permutation of `0..len`: its length matches
/// `len`, every index is `< len`, and no index repeats (tracked with a
/// seen-`bool` vec, so a duplicate necessarily means some index is
/// missing). The empty order is valid exactly when `len` is `0`. Pure.
pub(crate) fn is_valid_permutation(order: &[usize], len: usize) -> bool {
    if order.len() != len {
        return false;
    }
    let mut seen = vec![false; len];
    for &idx in order {
        if idx >= len || seen[idx] {
            return false;
        }
        seen[idx] = true;
    }
    true
}

/// Reorder `cues` according to `order`, validating the permutation first
/// (see `is_valid_permutation`).
///
/// The private `apply_order` underneath trusts its caller: an
/// out-of-bounds index panics, and a duplicate/missing index silently
/// drops one cue and duplicates another. This wrapper removes that
/// trust:
///
/// * Valid permutation: applied exactly as `apply_order` would, and
///   `true` is returned.
/// * Invalid permutation (wrong length, out-of-bounds index, or a
///   duplicate/missing index): `order` is not applied at all. Instead
///   `cues` is sorted by start via [`sort_cues`] (the documented
///   fallback, so the list is left in a sane sorted state rather than
///   corrupted or panicked) and `false` is returned so the caller
///   learns the intended order was *not* applied — the fallback may
///   differ from the intended order whenever that order was not itself
///   the sorted order, which is exactly the caller bug the `false`
///   surfaces instead of masking.
///
/// The internal callers pass a fresh `sorted_order` permutation, for
/// which the valid path is taken and the fallback coincides with the
/// intended sorted order even if it were ever reached.
pub fn validated_apply_order(cues: &mut Vec<CaptionCueView>, order: &[usize]) -> bool {
    if is_valid_permutation(order, cues.len()) {
        apply_order(cues, order);
        true
    } else {
        sort_cues(cues);
        false
    }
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
// Pure helpers: cue timing (shift / trim-to-range / single-edge nudge)
// ---------------------------------------------------------------------------

/// Shift every cue in `cues` by `delta_sec`, returning how many cues
/// actually moved. Both times move together, so each cue's duration is
/// preserved, and the slice order is kept (never re-sorted).
///
/// * Sanitizing: a non-finite or zero `delta_sec` (including `-0.0`) is
///   a no-op returning `0` with every cue untouched. A cue whose start
///   or end is non-finite is skipped (untouched, not counted), as is a
///   cue whose shifted times would overflow to a non-finite value.
/// * Clamping at zero is per cue, via the *applied* delta
///   `applied = max(delta_sec, -start_sec)`: when the raw delta would
///   push a start below `0.0`, that cue moves only by `applied` (landing
///   its start exactly on `0.0`) and its end moves by the same
///   `applied`, so the duration survives the clamp. A cue already at
///   `0.0` under a negative delta has `applied == 0.0` and is not
///   counted as shifted. Pure.
pub fn shift_cues(cues: &mut [CaptionCueView], delta_sec: f64) -> usize {
    if !delta_sec.is_finite() || delta_sec == 0.0 {
        return 0;
    }
    let mut shifted = 0;
    for cue in cues.iter_mut() {
        if !cue.start_sec.is_finite() || !cue.end_sec.is_finite() {
            continue;
        }
        let applied = delta_sec.max(-cue.start_sec);
        if applied == 0.0 {
            continue;
        }
        let new_start_sec = cue.start_sec + applied;
        let new_end_sec = cue.end_sec + applied;
        if !new_start_sec.is_finite() || !new_end_sec.is_finite() {
            continue;
        }
        cue.start_sec = new_start_sec;
        cue.end_sec = new_end_sec;
        shifted += 1;
    }
    shifted
}

/// Sanitized `[range_start, range_end]` for [`trim_cues_to_range`]:
/// `None` (invalid range) when either bound is non-finite or when the
/// sanitized end is not strictly after the sanitized start. Finite
/// negative bounds sanitize to `0.0` via `sanitize_sec`.
fn sanitized_trim_range(range_start: f64, range_end: f64) -> Option<(f64, f64)> {
    if !range_start.is_finite() || !range_end.is_finite() {
        return None;
    }
    let range_start = sanitize_sec(range_start);
    let range_end = sanitize_sec(range_end);
    if range_end <= range_start {
        return None;
    }
    Some((range_start, range_end))
}

/// Trim `cues` to `[range_start, range_end]`, returning how many cues
/// were removed. Each surviving cue is clamped to the range
/// (`start = max(start, range_start)`, `end = min(end, range_end)`);
/// text and speaker are preserved and the surviving order is the
/// original order (never re-sorted). A cue is dropped when it does not
/// overlap the range or is invalid after clamping — including cues
/// merely touching a range edge (clamped to zero length), zero-length /
/// backwards cues, and cues with a non-finite time. Any
/// positive-length overlap survives, however small: unlike
/// [`nudge_cue_times`] this op applies no minimum-duration floor.
///
/// Invalid range = no-op: a non-finite bound, or a sanitized end not
/// strictly after the sanitized start (see `sanitized_trim_range`),
/// leaves `cues` completely untouched and returns `0` — it does *not*
/// clear the list. Finite negative bounds sanitize to `0.0`. Pure.
pub fn trim_cues_to_range(
    cues: &mut Vec<CaptionCueView>,
    range_start: f64,
    range_end: f64,
) -> usize {
    let Some((range_start, range_end)) = sanitized_trim_range(range_start, range_end) else {
        return 0;
    };
    let original_len = cues.len();
    let mut kept: Vec<CaptionCueView> = Vec::with_capacity(original_len);
    for mut cue in cues.drain(..) {
        if !cue.start_sec.is_finite() || !cue.end_sec.is_finite() {
            continue;
        }
        let start_sec = cue.start_sec.max(range_start);
        let end_sec = cue.end_sec.min(range_end);
        if end_sec > start_sec {
            cue.start_sec = start_sec;
            cue.end_sec = end_sec;
            kept.push(cue);
        }
    }
    *cues = kept;
    original_len - cues.len()
}

/// Which edge of a cue [`nudge_cue_times`] moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CueEdge {
    /// The `start_sec` edge; the end stays put.
    #[default]
    Start,
    /// The `end_sec` edge; the start stays put.
    End,
}

/// Move one edge of `cue` by `delta_sec`, returning `true` iff the edge
/// actually changed. The other edge, text and speaker are untouched.
///
/// * Guard (reject, don't clamp): a result whose duration would drop
///   below [`MIN_CUE_DURATION_SEC`] (`end < start + MIN`, i.e. the
///   surviving duration must be at least the minimum) is rejected —
///   `false` and the cue completely untouched, never clamped onto the
///   boundary. The one clamp is the timeline bound: a `Start` nudge
///   past zero lands the start on `0.0` (still subject to the duration
///   guard; if the clamped start equals the current start, nothing
///   changed and the result is `false`).
/// * Sanitizing: a non-finite or zero `delta_sec`, a cue with a
///   non-finite start or end, or a candidate time that overflows to a
///   non-finite value are all rejected (`false`, cue untouched). Pure.
pub fn nudge_cue_times(cue: &mut CaptionCueView, edge: CueEdge, delta_sec: f64) -> bool {
    if !delta_sec.is_finite() || delta_sec == 0.0 {
        return false;
    }
    if !cue.start_sec.is_finite() || !cue.end_sec.is_finite() {
        return false;
    }
    match edge {
        CueEdge::Start => {
            let new_start_sec = (cue.start_sec + delta_sec).max(0.0);
            if !new_start_sec.is_finite() || new_start_sec == cue.start_sec {
                return false;
            }
            if cue.end_sec - new_start_sec < MIN_CUE_DURATION_SEC {
                return false;
            }
            cue.start_sec = new_start_sec;
            true
        }
        CueEdge::End => {
            let new_end_sec = cue.end_sec + delta_sec;
            if !new_end_sec.is_finite() {
                return false;
            }
            if new_end_sec - cue.start_sec < MIN_CUE_DURATION_SEC {
                return false;
            }
            cue.end_sec = new_end_sec;
            true
        }
    }
}

// ---------------------------------------------------------------------------
// Pure helpers: split cue at a time
// ---------------------------------------------------------------------------

/// Split the cue at `index` into two cues at `at_sec`, returning `true`
/// iff the split happened. The left half keeps `index` (its `end_sec`
/// becomes `at_sec`); the right half is inserted at `index + 1` with
/// `start_sec = at_sec`, the original `end_sec`, and the same speaker,
/// `hidden` flag, carried `style`, and carried `caption_track_id`
/// (both halves keep the source cue's style and track). The list is
/// never re-sorted, so all other cues keep their order.
///
/// * Guard (reject, don't clamp): `at_sec` must be finite and strictly
///   interior (`start_sec < at_sec < end_sec`). An out-of-bounds
///   `index`, a non-finite `at_sec`, a cue with a non-finite start/end,
///   or an at on/outside either edge leaves `cues` completely untouched
///   and returns `false`.
/// * Text split: [`CaptionCueView`] carries only `text` + `speaker`
///   (there are no per-word timings on the view), so words are derived
///   with `split_whitespace`. For `n >= 2` words the left word count is
///   `round((at - start) / (end - start) * n)` clamped to `1..=n-1`, so
///   both halves always get at least one word; each half's text is its
///   words joined with a single space (whitespace runs in the original
///   are normalized away in this case). For `n < 2` words (a single
///   word, empty, or whitespace-only text) there is no word boundary to
///   split at, so the documented fallback duplicates the full original
///   text verbatim into both halves. Pure.
pub fn split_cue_at(cues: &mut Vec<CaptionCueView>, index: usize, at_sec: f64) -> bool {
    if !at_sec.is_finite() {
        return false;
    }
    let Some(cue) = cues.get(index) else {
        return false;
    };
    let start_sec = cue.start_sec;
    let end_sec = cue.end_sec;
    if !start_sec.is_finite() || !end_sec.is_finite() {
        return false;
    }
    if !(start_sec < at_sec && at_sec < end_sec) {
        return false;
    }
    // Guaranteed positive and finite-bounded by the strict check above;
    // still verify the fraction before touching anything (an overflowing
    // duration could otherwise yield a non-finite fraction).
    let fraction = (at_sec - start_sec) / (end_sec - start_sec);
    if !fraction.is_finite() {
        return false;
    }
    let (left_text, right_text, speaker, hidden, style, caption_track_id) = {
        let words: Vec<&str> = cue.text.split_whitespace().collect();
        let speaker = cue.speaker.clone();
        let hidden = cue.hidden;
        let style = cue.style.clone();
        let caption_track_id = cue.caption_track_id.clone();
        if words.len() < 2 {
            (
                cue.text.clone(),
                cue.text.clone(),
                speaker,
                hidden,
                style,
                caption_track_id,
            )
        } else {
            let n = words.len();
            let left_count = (fraction * n as f64)
                .round()
                .clamp(1.0, (n - 1) as f64) as usize;
            (
                words[..left_count].join(" "),
                words[left_count..].join(" "),
                speaker,
                hidden,
                style,
                caption_track_id,
            )
        }
    };
    cues[index].end_sec = at_sec;
    cues[index].text = left_text;
    cues.insert(
        index + 1,
        CaptionCueView {
            start_sec: at_sec,
            end_sec,
            text: right_text,
            speaker,
            hidden,
            style,
            caption_track_id,
        },
    );
    true
}

// ---------------------------------------------------------------------------
// Pure helpers: merge adjacent cues
// ---------------------------------------------------------------------------

/// Merge the cue at `second_index` into the cue at `first_index`, returning
/// `true` iff the merge happened. The right cue is removed and the left cue
/// is mutated in place, keeping its index; the list is never re-sorted, so
/// all other cues keep their order.
///
/// * Adjacent only: `second_index` must be exactly `first_index + 1`.
///   Any other pairing — same index, reversed indices, or a gap
///   (`second_index > first_index + 1`) — is rejected (`false`, cues
///   completely untouched). Out-of-bounds indices (including either index
///   on an empty list) likewise reject untouched; this op never panics,
///   and an overflowing `first_index` (`usize::MAX`) cannot trick the
///   adjacency check.
/// * Text: each side is trimmed ([`str::trim`]) and joined with a single
///   space (`"{left} {right}"`), so interior whitespace is preserved
///   verbatim. When one side trims to empty, the other side's trimmed text
///   is used as-is (no leading/trailing joining space); when both trim to
///   empty the merged text is empty.
/// * Times: `start_sec` is the left cue's start and `end_sec` is the right
///   cue's end, each passed through `sanitize_sec` (non-finite or negative
///   becomes `0.0`). A merged end at or before the merged start — from
///   reversed/overlapping hand-built cues, or from sanitizing collapsing
///   both bounds to `0.0` — is *not* rejected: the merge still happens and
///   the degenerate (zero/negative-duration) cue is kept as built, unlike
///   [`split_cue_at`]'s strict-interior guard (exporters already skip such
///   cues via `exportable_cues`).
/// * Speaker: the left cue's speaker when it is non-blank (`Some` with a
///   non-empty trim), otherwise the right cue's speaker verbatim (which
///   may itself be `None` or blank). The kept speaker is never trimmed.
/// * Track: the left cue is mutated in place, so the merged cue keeps
///   the left cue's `caption_track_id` (and `hidden`/`style`) verbatim;
///   merging cues from different tracks is the caller's error to avoid
///   — this op does not check it.
pub fn merge_cues(
    cues: &mut Vec<CaptionCueView>,
    first_index: usize,
    second_index: usize,
) -> bool {
    if second_index.checked_sub(first_index) != Some(1) {
        return false;
    }
    // `second_index == first_index + 1` here, so bounding the second index
    // bounds the first too.
    if second_index >= cues.len() {
        return false;
    }
    let (merged_text, start_sec, end_sec, speaker) = {
        let left = &cues[first_index];
        let right = &cues[second_index];
        let left_text = left.text.trim();
        let right_text = right.text.trim();
        let merged_text = if left_text.is_empty() {
            right_text.to_string()
        } else if right_text.is_empty() {
            left_text.to_string()
        } else {
            format!("{left_text} {right_text}")
        };
        let speaker = match &left.speaker {
            Some(speaker) if !speaker.trim().is_empty() => Some(speaker.clone()),
            _ => right.speaker.clone(),
        };
        (
            merged_text,
            sanitize_sec(left.start_sec),
            sanitize_sec(right.end_sec),
            speaker,
        )
    };
    cues[first_index].start_sec = start_sec;
    cues[first_index].end_sec = end_sec;
    cues[first_index].text = merged_text;
    cues[first_index].speaker = speaker;
    cues.remove(second_index);
    true
}

// ---------------------------------------------------------------------------
// Pure helpers: Vec-returning single-set shift + merge two cue sets
// ---------------------------------------------------------------------------

/// Return `cues` shifted by `offset_sec` as a new vec: the single-set
/// Vec-returning counterpart of the in-place [`shift_cues`] (whose
/// `&mut [CaptionCueView] -> usize` signature is preserved unchanged, so
/// this copy-returning form needs its own name). [`shift_cue_set`] is an
/// alias for this fn.
///
/// * Delegation: the clone is retimed by [`shift_cues`] itself, so the
///   timing rules are identical — both edges move together (duration
///   preserved) and a negative shift applies only
///   `max(offset_sec, -start_sec)` per cue, landing a cue that would
///   cross zero exactly on `start_sec == 0.0` with its duration intact.
/// * Offset sanitizing: a non-finite `offset_sec` behaves as `0.0`
///   (finite negative offsets are kept).
/// * Bound sanitizing: afterwards every bound passes through
///   `sanitize_sec` (non-finite or negative -> `0.0`), so output starts
///   are always `>= 0.0`. For ordinary finite, non-negative cues this is
///   the identity after the shift; it only floors pre-existing
///   negative/non-finite bounds (including the `offset_sec == 0.0` case,
///   where [`shift_cues`] is a no-op).
/// * No filtering, no sorting: cue count, order, text and speaker are
///   preserved verbatim (blank/degenerate cues survive here;
///   [`merge_cue_sets`] drops them via `exportable_cues`). The input
///   slice is untouched. Pure.
pub fn shifted_cues(cues: &[CaptionCueView], offset_sec: f64) -> Vec<CaptionCueView> {
    let offset_sec = if offset_sec.is_finite() {
        offset_sec
    } else {
        0.0
    };
    let mut shifted = cues.to_vec();
    shift_cues(&mut shifted, offset_sec);
    for cue in &mut shifted {
        cue.start_sec = sanitize_sec(cue.start_sec);
        cue.end_sec = sanitize_sec(cue.end_sec);
    }
    shifted
}

/// Alias for [`shifted_cues`] (the Vec-returning single-set shift),
/// named in parallel with [`merge_cue_sets`]. Delegates unchanged.
pub fn shift_cue_set(cues: &[CaptionCueView], offset_sec: f64) -> Vec<CaptionCueView> {
    shifted_cues(cues, offset_sec)
}

/// Merge `base` and `extra` into one sorted cue vec, shifting only
/// `extra` by `offset_sec` via [`shifted_cues`] (a non-finite
/// `offset_sec` behaves as `0.0`); `base` is unshifted (it passes
/// through `shifted_cues(.., 0.0)` only so its times sanitize
/// identically to the shifted extra cues).
///
/// * Filtering reuses `exportable_cues`: blank-text cues (trimmed-empty
///   `text`) are dropped, as are degenerate cues whose sanitized end is
///   at/before their sanitized start. Surviving text/speaker are
///   preserved verbatim on clones (no trimming).
/// * Sorting is by `(start_sec, end_sec)` (times are sanitized before
///   the sort, so raw and sanitized keys agree) and is *stable*: the
///   concatenation is base-then-extra, so exact `(start, end)` ties
///   keep base before extra (and each set's internal order), while a
///   differing end breaks a start tie before stability applies. The
///   sort always runs, even with one side empty.
/// * Overlapping pairs are **both kept**: no dedupe, no clamping and no
///   merging of overlaps (unlike [`merge_cues`]) — the caller flags
///   them afterwards, e.g. [`run_caption_qc`]'s
///   [`CaptionQcKind::OverlappingCues`].
///
/// The input slices are untouched. Pure.
pub fn merge_cue_sets(
    base: &[CaptionCueView],
    extra: &[CaptionCueView],
    offset_sec: f64,
) -> Vec<CaptionCueView> {
    let offset_sec = if offset_sec.is_finite() {
        offset_sec
    } else {
        0.0
    };
    // Base first, so the stable sort in `exportable_cues` keeps base
    // before extra on exact (start, end) ties.
    let mut combined = shifted_cues(base, 0.0);
    combined.extend(shifted_cues(extra, offset_sec));
    exportable_cues(&combined).into_iter().cloned().collect()
}

// ---------------------------------------------------------------------------
// Pure helpers: apply per-cue translations to cue texts
// ---------------------------------------------------------------------------

/// Apply `translations` to `cues` positionally: `translations[i]`
/// replaces `cues[i].text` on a clone, preserving each cue's start/end
/// times and speaker and the slice order/count. The input slice is
/// untouched. Pure.
///
/// This is only the *application* step. Producing one translation per
/// cue (the translation engine) is the caller's follow-up — this helper
/// takes the finished `Vec<String>` and pairs it index-for-index.
///
/// * Replacement is verbatim: a non-blank translation replaces the text
///   exactly as given (never trimmed); trimming is used only to decide
///   blankness (below). Supplying each cue's current text therefore
///   round-trips: the result equals `cues`.
/// * Errors are exact `String`s, checked in this order, with no partial
///   result:
///   1. Length mismatch: ``translations len {a} != cues len {b}`` where
///      `a` is `translations.len()` and `b` is `cues.len()` (e.g.
///      `"translations len 1 != cues len 2"`).
///   2. Blank translation: `blank translation at index {i}`, where `i`
///      is the 0-based index of the *first* translation whose trimmed
///      ([`str::trim`]) text is empty. A blank is an error here — never a
///      silent keep of the original text (that lenient behaviour is
///      [`translated_cues_with_fallback`]'s job).
///
/// Empty `cues` with empty `translations` is `Ok(vec![])`.
pub fn apply_translations(
    cues: &[CaptionCueView],
    translations: &[String],
) -> Result<Vec<CaptionCueView>, String> {
    if translations.len() != cues.len() {
        return Err(format!(
            "translations len {} != cues len {}",
            translations.len(),
            cues.len()
        ));
    }
    for (index, translation) in translations.iter().enumerate() {
        if translation.trim().is_empty() {
            return Err(format!("blank translation at index {index}"));
        }
    }
    Ok(cues
        .iter()
        .zip(translations.iter())
        .map(|(cue, translation)| CaptionCueView {
            text: translation.clone(),
            ..cue.clone()
        })
        .collect())
}

/// Lenient variant of [`apply_translations`]: apply `translations`
/// positionally as there, but never fail. The result always has
/// `cues.len()` cues (start/end times, speaker, order preserved; inputs
/// untouched), resolving each cue independently:
///
/// * present and non-blank (`translations.get(i)` exists and its
///   trimmed text is non-empty): the translation, verbatim (never
///   trimmed), replaces the cue's text;
/// * missing (a short `translations` slice ends before `i`) or blank
///   (trimmed-empty, [`str::trim`]): the cue's original text is kept.
///
/// Translations beyond `cues.len()` are ignored. When the lengths match
/// and no translation is blank, this returns exactly the `Ok` value of
/// [`apply_translations`]; empty `translations` returns a plain clone
/// of `cues`. Pure.
pub fn translated_cues_with_fallback(
    cues: &[CaptionCueView],
    translations: &[String],
) -> Vec<CaptionCueView> {
    cues.iter()
        .enumerate()
        .map(|(index, cue)| match translations.get(index) {
            Some(translation) if !translation.trim().is_empty() => CaptionCueView {
                text: translation.clone(),
                ..cue.clone()
            },
            _ => cue.clone(),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Pure helpers: translation prompt / reply parsing (web parity)
// ---------------------------------------------------------------------------

/// Target languages offered for caption translation, as `(code, label)`
/// pairs in web order: the 22 codes of `TRANSLATION_LANGUAGES` in
/// `apps/web/src/components/editor/CaptionTranslateSection.tsx:10-12`
/// (`en es fr de it pt nl sv pl tr ru uk ar hi bn id vi th ja ko zh
/// zh-Hant` — count and codes verified against that line), paired with
/// the English label web shows for each code, `languageName(code)`
/// (`CaptionTranslateSection.tsx:108-111` renders
/// `{languageName(code)} ({code})`). Web's `languageName`
/// (`apps/web/src/services/caption-translator.ts:44-50`) is
/// `Intl.DisplayNames(["en"], { type: "language" }).of(code) ?? code`
/// (falling back to the raw code on error); Rust has no `Intl`, so the
/// labels here are a static snapshot of that English `DisplayNames`
/// output (e.g. `bn` -> `"Bangla"`, `zh-Hant` -> `"Traditional
/// Chinese"`), verified against Node's ICU. Order is the web list
/// order, unchanged.
pub const TRANSLATION_LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("nl", "Dutch"),
    ("sv", "Swedish"),
    ("pl", "Polish"),
    ("tr", "Turkish"),
    ("ru", "Russian"),
    ("uk", "Ukrainian"),
    ("ar", "Arabic"),
    ("hi", "Hindi"),
    ("bn", "Bangla"),
    ("id", "Indonesian"),
    ("vi", "Vietnamese"),
    ("th", "Thai"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("zh", "Chinese"),
    ("zh-Hant", "Traditional Chinese"),
];

/// Default target language for caption translation: `"es"`, the web
/// panel's initial state (`useState("es")`,
/// `CaptionTranslateSection.tsx:25`). A member of
/// [`TRANSLATION_LANGUAGES`].
pub const DEFAULT_TRANSLATION_LANGUAGE: &str = "es";

/// Build the `(system, user)` prompt for an LLM-backed caption
/// translator over one batch of cue `texts`, porting web
/// `buildTranslationPrompt` (`caption-translate.ts:151-164`) string for
/// string. Pure; batching stays caller-side (web batches in
/// `translateCaptionTrack`, `caption-translate.ts:97-114`; here the
/// caller slices `texts`).
///
/// * `system` is web's concatenated instruction verbatim
///   (`caption-translate.ts:157-159`): translate faithfully/concisely,
///   keep line breaks, speaker names, music notes and bracketed sound
///   cues, and reply with ONLY a JSON array of strings, one per input
///   caption, in the same order and at exactly the same length — no
///   commentary, no code fences. No per-cue numbering is added: the
///   ordering/length contract is that sentence plus the JSON array.
/// * `user` is web's layout (`caption-translate.ts:160-162`):
///   `Source language: …\nTarget language: …\n\n` followed by
///   `JSON.stringify(texts)` — here `serde_json::to_string(texts)`,
///   the same compact JSON array of strings (embedded line breaks etc.
///   stay inside their JSON string, so cues survive the round trip).
///
/// Signature adaptation: web takes an options object
/// `{ sourceLanguage?, targetLanguage, targetName? }`
/// (`caption-translate.ts:153-155`, formatting the target as
/// `` `${targetName} (${targetLanguage})` `` when a name is given, else
/// the bare code); this port takes the single already-formatted
/// `target` string verbatim, so pass `"Spanish (es)"` to reproduce
/// web's named-target line (its test at `caption-translate.test.ts:121`
/// uses `targetName: "Spanish"`) or a bare code such as `"es"` /
/// [`DEFAULT_TRANSLATION_LANGUAGE`] for the code-only line. The source
/// line is therefore always web's no-source default `"auto-detect"`
/// (`caption-translate.ts:161`, the `?? "auto-detect"` branch), even
/// though web's AI translator passes `languageName(sourceLanguage)`
/// when a source is known (`caption-translator.ts:90-91`) — this
/// two-argument helper has no source parameter, so a caller needing
/// that named-source line must build it outside this helper.
pub fn build_translation_prompt(texts: &[String], target: &str) -> (String, String) {
    let system = "You translate video captions. Translate each caption faithfully and concisely into the target language, keeping line breaks, speaker names, music notes and sound cues in brackets. Reply with ONLY a JSON array of strings, one per input caption, in the same order and with exactly the same length. No commentary, no code fences.".to_string();
    // `JSON.stringify(texts)` (web line 162): compact array, no spaces.
    // Serializing a `Vec<String>` slice cannot fail, but stay total.
    let texts_json = serde_json::to_string(texts).unwrap_or_else(|_| "[]".to_string());
    let user = format!("Source language: auto-detect\nTarget language: {target}\n\n{texts_json}");
    (system, user)
}

/// Strip one surrounding Markdown code fence from a trimmed model
/// reply, mirroring web's anchored fence regex at
/// `caption-translate.ts:168-169` (three opening backticks, an
/// optional case-insensitive `json` tag, lazily everything, then the
/// closing fence at the very end). No fence (or an unterminated one)
/// leaves `body` untouched — the bracket slicing in
/// [`parse_translation_reply`] then applies to the whole reply, exactly
/// as web falls through with `body` unchanged. The surrounding
/// `\s*` needs no handling here: anything outside the first `[`…last
/// `]` is sliced away next either way.
fn strip_translation_code_fence(body: &str) -> &str {
    // At least opening + closing fences (6 ASCII bytes, char-safe cuts).
    if body.len() < 6 || !body.starts_with("```") || !body.ends_with("```") {
        return body;
    }
    let mut inner = &body[3..body.len() - 3];
    // Optional `json` tag, case-insensitive (web's `i` flag). `get`
    // (not indexing) so a multi-byte char straddling byte 4 is a miss,
    // not a panic.
    if let Some(tag) = inner.get(..4) {
        if tag.eq_ignore_ascii_case("json") {
            inner = &inner[4..];
        }
    }
    inner
}

/// Parse a model reply into one translation per expected caption,
/// porting web `parseTranslationReply` (`caption-translate.ts:166-186`).
/// Pure. **Strict** (T2324 decision, matching web): the reply must
/// yield exactly `expected` strings or this is an `Err` — never padded,
/// truncated, or silently kept. Feed an `Ok` result to
/// [`translated_cues_with_fallback`], which then only has to guard
/// blank entries (a blank string parses fine here; web likewise keeps
/// the source text for a blank translation,
/// `caption-translate.ts:130`).
///
/// Steps, mirroring web line by line:
///
/// 1. Trim the reply, then unwrap one fenced block if present
///    (lines 167-169; see `strip_translation_code_fence`).
/// 2. Slice from the first `[` to the last `]` inclusive (lines
///    170-171), so a preamble (`"Sure: […]"`) or trailing prose is
///    tolerated. No `[`, no `]`, or `]` before `[` ->
///    `Err("The model did not return a translation.")` (line 172).
/// 3. JSON-parse that slice (lines 174-178); malformed JSON ->
///    `Err("The model's translation could not be read.")`.
/// 4. Require an array of *only strings* (lines 179-181); a non-array
///    or any non-string entry (e.g. `[1]`) -> the same
///    `"The model's translation could not be read."` error. This check
///    runs **before** the length check, as on web.
/// 5. Require `len == expected` (lines 182-184); otherwise
///    `Err("The model returned {len} lines for {expected} captions.")`
///    (web wording verbatim, including `"1 lines"`).
///
/// `expected == 0` mirrors web: `"[]"` parses to `Ok(vec![])`, while
/// `"nope"` is still the no-translation error (step 2 has no brackets
/// to slice). Returned strings are verbatim from the JSON (JSON
/// escapes such as `\n` are decoded by the parser, as web's
/// `JSON.parse` does; the parser here is `serde_json`, so a lone
/// surrogate `\uXXXX` escape — accepted by JS but unrepresentable in a
/// Rust `String` — is a could-not-be-read error instead).
pub fn parse_translation_reply(reply: &str, expected: usize) -> Result<Vec<String>, String> {
    let body = strip_translation_code_fence(reply.trim());
    let (Some(start), Some(end)) = (body.find('['), body.rfind(']')) else {
        return Err("The model did not return a translation.".to_string());
    };
    if end < start {
        return Err("The model did not return a translation.".to_string());
    }
    // `[`/`]` are ASCII, so `start`/`end + 1` are char boundaries.
    let slice = &body[start..end + 1];
    let parsed: serde_json::Value = serde_json::from_str(slice)
        .map_err(|_| "The model's translation could not be read.".to_string())?;
    let serde_json::Value::Array(items) = parsed else {
        return Err("The model's translation could not be read.".to_string());
    };
    let mut translations = Vec::with_capacity(items.len());
    for item in items {
        match item {
            serde_json::Value::String(text) => translations.push(text),
            _ => return Err("The model's translation could not be read.".to_string()),
        }
    }
    if translations.len() != expected {
        return Err(format!(
            "The model returned {} lines for {} captions.",
            translations.len(),
            expected
        ));
    }
    Ok(translations)
}

// ---------------------------------------------------------------------------
// Pure helpers: caption find & replace (literal search, web parity)
// ---------------------------------------------------------------------------

/// Options for [`count_caption_matches`] / [`replace_caption_matches`]:
/// the find query plus the web captions panel's two toggles
/// (`CaptionEditorPanel.tsx` "Match case" / "Whole words", backed by
/// `createCaptionSearch` in `caption-search.ts`).
///
/// The query is always a **literal** string, never a regex: web escapes
/// `[.*+?^${}()|[\]\\]` before building its `RegExp` ("punctuation and
/// replacement dollar signs are never regex syntax",
/// `caption-search.ts:3-5`), and this module has no regex at all, so
/// e.g. `$5.00 (today)` matches only that exact text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CaptionSearchOptions {
    /// Literal substring to find in cue texts. Leading/trailing
    /// whitespace is insignificant: [`Self::sanitized`] trims it (the
    /// count/replace ops sanitize internally too, so a raw options
    /// value works and a whitespace-only query behaves as empty).
    /// Interior whitespace is preserved and significant. Note web does
    /// *not* trim its find text; trimming here only changes queries
    /// with edge whitespace, which the native panel treats as typos.
    pub query: String,
    /// `true`: exact case-sensitive match. `false` (web default):
    /// case-insensitive via per-char `to_lowercase` folding of both
    /// text and query (full Unicode, e.g. `Ä` folds to `ä`; per-char,
    /// so `Σ` folds to `σ` everywhere like web's Unicode `i` flag,
    /// rather than the whole-string final-sigma `ς` rule).
    pub match_case: bool,
    /// `true`: a candidate occurrence counts only when both neighbouring
    /// characters (if any) are non-word characters. A *word character*
    /// is `char::is_alphanumeric()` (Unicode letters/numbers) or `'_'`
    /// — underscore is a word char even though it is not alphanumeric,
    /// so `action_foo` / `_action` are not whole-word `action` hits,
    /// while `action,` / `(action)` are. Start/end of the cue text
    /// count as boundaries. The check looks only at the neighbours,
    /// never at the query's own edge characters, mirroring the web
    /// `accepted()` probe (`caption-search.ts:6-8`): web's class is
    /// `[\p{L}\p{N}\p{M}_]`; std has no `\p{M}` (combining marks), so a
    /// mark that is neither alphabetic nor numeric in Rust would be a
    /// boundary here but a word char on web — the one documented
    /// approximation. `false` (web default): plain substring.
    pub whole_word: bool,
}

impl CaptionSearchOptions {
    /// Options with explicit flags (stored as given; see
    /// [`Self::sanitized`] for the trimming rule).
    pub fn new(query: impl Into<String>, match_case: bool, whole_word: bool) -> Self {
        Self {
            query: query.into(),
            match_case,
            whole_word,
        }
    }

    /// Copy with the query trimmed ([`str::trim`], Unicode whitespace);
    /// flags unchanged. Idempotent. An all-whitespace query sanitizes
    /// to empty, which the count/replace ops treat as "no search"
    /// (0 matches / unchanged), mirroring web's empty-query behaviour
    /// (`caption-search.ts:11,17`). Pure.
    pub fn sanitized(&self) -> Self {
        Self {
            query: self.query.trim().to_string(),
            match_case: self.match_case,
            whole_word: self.whole_word,
        }
    }

    /// Whether the (sanitized) query is empty — i.e. no search.
    pub fn is_empty(&self) -> bool {
        self.query.trim().is_empty()
    }
}

/// Whether `c` is a word character for [`CaptionSearchOptions::whole_word`]:
/// Unicode alphanumeric or `'_'` (see the field docs for the `\p{M}`
/// approximation vs web).
fn is_caption_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whole-word boundary check for the occurrence `text[start..end]`:
/// the immediately preceding and following characters (when present)
/// must both be non-word characters. Pure.
fn whole_word_boundaries_ok(text: &str, start: usize, end: usize) -> bool {
    let before_ok = match text[..start].chars().next_back() {
        Some(c) => !is_caption_word_char(c),
        None => true,
    };
    let after_ok = match text[end..].chars().next() {
        Some(c) => !is_caption_word_char(c),
        None => true,
    };
    before_ok && after_ok
}

/// Lowercase-fold `s` char-by-char with `to_lowercase` when
/// `match_case` is false; identity when true. Used for the needle.
fn fold_for_search(s: &str, match_case: bool) -> String {
    if match_case {
        s.to_string()
    } else {
        s.chars().flat_map(|c| c.to_lowercase()).collect()
    }
}

/// Accepted occurrences of `opts`' query in a single cue `text`, as
/// `(start, end)` byte ranges into the *original* text, in
/// left-to-right order. `opts` need not be pre-sanitized (its query is
/// trimmed here). Pure.
///
/// Occurrence definition (mirrors web's global-regex scan in
/// `caption-search.ts`): scan left-to-right for the next literal
/// candidate; after **every** candidate — accepted or rejected by the
/// whole-word check — resume scanning at that candidate's end, so
/// occurrences never overlap (`"aa"` in `"aaa"` is 1 occurrence, in
/// `"aaaa"` is 2) and a rejected whole-word candidate still consumes
/// its span, exactly like JS `matchAll`/`replace` advancing
/// `lastIndex` past a match the `accepted()` probe then vetoes.
///
/// Case folding maps each original char through `to_lowercase`
/// (expansions such as `İ` -> `i` + combining dot included); a search
/// hit whose folded span does not align with original char boundaries
/// (only possible mid-expansion) is not an occurrence here. The
/// whole-word neighbours are always read from the original text.
fn caption_search_occurrences(text: &str, opts: &CaptionSearchOptions) -> Vec<(usize, usize)> {
    let query = opts.query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    // Folded haystack plus, for each folded byte offset that ends an
    // original char, the original byte offset it maps back to.
    let mut haystack = String::with_capacity(text.len());
    let mut boundary: BTreeMap<usize, usize> = BTreeMap::new();
    boundary.insert(0, 0);
    for (orig_pos, ch) in text.char_indices() {
        if opts.match_case {
            haystack.push(ch);
        } else {
            haystack.extend(ch.to_lowercase());
        }
        boundary.insert(haystack.len(), orig_pos + ch.len_utf8());
    }
    let needle = fold_for_search(query, opts.match_case);
    if needle.is_empty() {
        return Vec::new();
    }
    let mut occurrences = Vec::new();
    let mut pos = 0usize;
    while pos < haystack.len() {
        let Some(rel) = haystack[pos..].find(needle.as_str()) else {
            break;
        };
        let folded_start = pos + rel;
        let folded_end = folded_start + needle.len();
        if let (Some(&start), Some(&end)) =
            (boundary.get(&folded_start), boundary.get(&folded_end))
        {
            if !opts.whole_word || whole_word_boundaries_ok(text, start, end) {
                occurrences.push((start, end));
            }
        }
        // Non-overlapping scan: resume past this candidate whether it
        // was accepted, boundary-rejected, or unaligned (needle is
        // non-empty, so `folded_end > pos` and the loop progresses).
        pos = folded_end;
    }
    occurrences
}

/// Total number of occurrences of `opts`' query across all cue texts:
/// the sum over cues of `caption_search_occurrences` (non-overlapping
/// substring occurrences, left-to-right), **not** the number of cues
/// containing a match. Only `CaptionCueView::text` is searched —
/// speaker names are ignored, as on web where the search runs over
/// caption text only (`CaptionEditorPanel.tsx:74,104`). Empty
/// (trimmed) query -> `0`. Pure; `opts` is sanitized internally.
pub fn count_caption_matches(cues: &[CaptionCueView], opts: &CaptionSearchOptions) -> usize {
    cues.iter()
        .map(|cue| caption_search_occurrences(&cue.text, opts).len())
        .sum()
}

/// Replace every occurrence of `opts`' query in every cue text with
/// `replacement`, returning the number of occurrences replaced (the
/// same count [`count_caption_matches`] reported for the same inputs).
/// Only `text` changes: start/end times, speaker, cue count and order
/// are all preserved, so a selection index into the list stays valid.
///
/// Mirrors web exactly (`caption-search.ts:16-19` plus
/// `CaptionEditorPanel.tsx:174-186`): the replacement is inserted
/// **verbatim** — never trimmed, never rescanned (a replacement
/// containing the query does not re-match, and `$` sequences such as
/// `$&` stay literal because web's replacer is a function), and an
/// empty replacement deletes the matched text. The resulting cue text
/// is likewise **not** trimmed or whitespace-collapsed: deleting
/// `"hello"` from `"a hello b"` yields `"a  b"` (double space), and
/// deleting a whole cue's match may leave a blank/space-only text
/// (exporters already skip blank cues). Empty (trimmed) query -> `0`
/// with every cue untouched. `opts` is sanitized internally.
pub fn replace_caption_matches(
    cues: &mut [CaptionCueView],
    opts: &CaptionSearchOptions,
    replacement: &str,
) -> usize {
    if opts.query.trim().is_empty() {
        return 0;
    }
    let mut replaced = 0usize;
    for cue in cues.iter_mut() {
        let occurrences = caption_search_occurrences(&cue.text, opts);
        if occurrences.is_empty() {
            continue;
        }
        let mut text = String::with_capacity(cue.text.len());
        let mut last = 0usize;
        for (start, end) in occurrences {
            text.push_str(&cue.text[last..start]);
            text.push_str(replacement);
            last = end;
            replaced += 1;
        }
        text.push_str(&cue.text[last..]);
        cue.text = text;
    }
    replaced
}

// ---------------------------------------------------------------------------
// Pure caption QC (web `checkCaptions` parity)
// ---------------------------------------------------------------------------
//
// Web reference, verbatim (`packages/core/src/captions/caption-qc.ts`):
//
// * `DEFAULT_CAPTION_QC` (lines 66-75): `frameRate: 25`, `maxCps: 17`,
//   `maxWpm: 180`, `maxLines: 2`, `maxCharsPerLine: 42`,
//   `minDuration: 5 / 6`, `maxDuration: 7`, `minGapFrames: 2` — mirrored
//   one-to-one by the `CAPTION_QC_*` constants below.
// * `CaptionQcCode` (lines 31-40): `"empty" | "cps" | "wpm" |
//   "max-lines" | "max-chars" | "min-duration" | "max-duration" |
//   "gap" | "overlap"` — these nine are *all* the kinds web checks, so
//   [`CaptionQcKind`] has exactly these nine (in web's order, see
//   [`CaptionQcKind::code`]). In particular web has no
//   negative/inverted-time code and no total-text-length code: an
//   inverted duration is caught by the minimum-duration rule alone, and
//   "too long text" on web means a row over 42 chars
//   ([`CaptionQcKind::TooLongText`]) or more than 2 rows
//   ([`CaptionQcKind::TooManyLines`]).
// * `checkCaptions` (lines 92-230): cues are sorted by start then end;
//   `visibleRows` strips `<...>` tags and `{\...}` blocks, trims rows
//   and drops blank ones; an empty cue yields only the `empty` issue
//   (web `return`s, so it also never updates the latest-end tracking
//   for gap/overlap); cps/wpm are checked only when `duration > 0`;
//   durations use a `1e-9` epsilon around the bounds; overlap/gap are
//   measured against the *latest end among earlier cues* (not just the
//   immediate predecessor), with overlap taking precedence over the
//   minimum-gap warning; issues are finally sorted by cue time, then
//   cue position. All of that is reproduced below, including the exact
//   message templates (web uses 1-based time-order cue numbers there).
//
// Native adaptations (documented divergence, not silent):
//
// * [`CaptionCueView`] carries no `id`, and although it carries
//   `caption_track_id` read-only since T3011, web's `cueId`,
//   `captionTrackId` filter and the severity/value/limit report fields
//   are still not ported here (per-track QC = pass
//   [`pick_caption_track`]'s output in): [`CaptionQcIssue`] is exactly
//   `{cue_index, kind, message}`, where `cue_index` is the 0-based
//   index into the *input* slice (so a caller can index straight back
//   into its own cues, even when the input is unsorted — the sort only
//   affects processing/message numbering). Web's editable limits and
//   project frame rate are likewise not ported; [`run_caption_qc`]
//   always uses the `CAPTION_QC_*` defaults, which are web's defaults.
// * Only `CaptionCueView::text` is measured (speaker names are never
//   counted, matching web counting `Subtitle.text` rows only), and QC
//   never sanitizes times: comparisons run on the raw seconds, so a
//   non-finite time simply fails every `>`/`<` comparison (in both JS
//   and Rust) instead of becoming `0.0` the way the exporters treat it.

/// Web QC default frame rate (**25**, `caption-qc.ts:67`): only used to
/// turn [`CAPTION_QC_MIN_GAP_FRAMES`] into seconds.
pub const CAPTION_QC_FRAME_RATE: f64 = 25.0;

/// Web QC reading-speed limit in characters per second, spaces
/// included (**17**, `caption-qc.ts:15,68` — "adult content").
pub const CAPTION_QC_MAX_CPS: f64 = 17.0;

/// Web QC reading-speed limit in words per minute (**180**,
/// `caption-qc.ts:17,69`).
pub const CAPTION_QC_MAX_WPM: f64 = 180.0;

/// Web QC maximum rows (lines) per cue (**2**, `caption-qc.ts:19,70`).
pub const CAPTION_QC_MAX_LINES: usize = 2;

/// Web QC maximum characters per row (**42**, `caption-qc.ts:21,71`),
/// counted in Unicode scalar values like web's `[...row].length`.
pub const CAPTION_QC_MAX_CHARS_PER_LINE: usize = 42;

/// Web QC minimum cue duration in seconds (**5/6s** ≈ 0.833s,
/// `caption-qc.ts:23-24,72` — "20 frames at 24").
pub const CAPTION_QC_MIN_DURATION_SEC: f64 = 5.0 / 6.0;

/// Web QC maximum cue duration in seconds (**7**, `caption-qc.ts:25,73`).
pub const CAPTION_QC_MAX_DURATION_SEC: f64 = 7.0;

/// Web QC minimum gap between cues, in frames (**2**,
/// `caption-qc.ts:27-28,74`): at [`CAPTION_QC_FRAME_RATE`] that is
/// 0.08s. A smaller non-overlapping gap is [`CaptionQcKind::GapTooShort`].
pub const CAPTION_QC_MIN_GAP_FRAMES: f64 = 2.0;

/// How many issues [`render_caption_qc_section`] lists before folding
/// the rest into a "… and N more" line.
pub const CAPTION_QC_MAX_LISTED_ISSUES: usize = 20;

/// The kind of a caption-QC issue: the native names for web's nine
/// `CaptionQcCode`s (`caption-qc.ts:31-40`), in web's order. See
/// [`Self::code`] for the web string of each kind. There is no
/// inverted/negative-time kind — web has none (see the section docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptionQcKind {
    /// Web `"empty"`: the cue has no visible text (markup/blank only).
    EmptyText,
    /// Web `"cps"`: reading faster than [`CAPTION_QC_MAX_CPS`] chars/sec.
    TooFastReading,
    /// Web `"wpm"`: reading faster than [`CAPTION_QC_MAX_WPM`] words/min.
    TooFastWords,
    /// Web `"max-lines"`: more than [`CAPTION_QC_MAX_LINES`] rows.
    TooManyLines,
    /// Web `"max-chars"`: a row longer than
    /// [`CAPTION_QC_MAX_CHARS_PER_LINE`] characters (not total text —
    /// web has no total-length rule).
    TooLongText,
    /// Web `"min-duration"`: on screen shorter than
    /// [`CAPTION_QC_MIN_DURATION_SEC`] (also how inverted/zero
    /// durations surface).
    VeryShortDuration,
    /// Web `"max-duration"`: on screen longer than
    /// [`CAPTION_QC_MAX_DURATION_SEC`].
    VeryLongDuration,
    /// Web `"gap"`: starts less than [`CAPTION_QC_MIN_GAP_FRAMES`]
    /// frames after an earlier cue ends, without overlapping it.
    GapTooShort,
    /// Web `"overlap"`: starts before an earlier cue ends (the cue
    /// with the latest end among earlier cues).
    OverlappingCues,
}

impl CaptionQcKind {
    /// Web `CaptionQcCode` string for this kind (`caption-qc.ts:31-40`),
    /// e.g. `EmptyText.code() == "empty"`. Pure.
    pub const fn code(self) -> &'static str {
        match self {
            CaptionQcKind::EmptyText => "empty",
            CaptionQcKind::TooFastReading => "cps",
            CaptionQcKind::TooFastWords => "wpm",
            CaptionQcKind::TooManyLines => "max-lines",
            CaptionQcKind::TooLongText => "max-chars",
            CaptionQcKind::VeryShortDuration => "min-duration",
            CaptionQcKind::VeryLongDuration => "max-duration",
            CaptionQcKind::GapTooShort => "gap",
            CaptionQcKind::OverlappingCues => "overlap",
        }
    }
}

/// One caption-QC issue found by [`run_caption_qc`].
///
/// `cue_index` is the **0-based index into the input slice** passed to
/// [`run_caption_qc`] (web's report instead carries `cueId` plus a
/// 1-based time-order `cueIndex`, neither of which the native view can
/// supply; the issue *messages* keep web's 1-based time-order numbers,
/// so on an unsorted input the message number and `cue_index + 1` can
/// legitimately differ). `message` is web's template text verbatim,
/// e.g. `"Cue 2 reads at 18 characters/second (limit 17)."`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionQcIssue {
    /// 0-based index of the offending cue in the slice given to
    /// [`run_caption_qc`].
    pub cue_index: usize,
    /// Which web rule fired (see [`CaptionQcKind::code`]).
    pub kind: CaptionQcKind,
    /// Human-readable issue text (web message template, verbatim).
    pub message: String,
}

/// Visible text rows of a cue for QC counting, mirroring web
/// `visibleRows` (`caption-qc.ts:82-90`): `<...>` tags are removed
/// (a `<` with no later `>`, or an empty `<>`, stays — the regex is
/// `<[^>]+>`), `{\...}` override blocks are removed, the remainder is
/// split on `\n`/`\r\n`, each row is trimmed, and blank rows drop out.
/// Character counting elsewhere is over these rows' `char`s, matching
/// web's `[...row].length` code-point count. Pure.
pub fn caption_qc_visible_rows(text: &str) -> Vec<String> {
    // Pass 1 (web's `<[^>]+>`): drop `<`, at least one non-`>`, `>`.
    let chars: Vec<char> = text.chars().collect();
    let mut without_tags: Vec<char> = Vec::with_capacity(chars.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '<' {
            if let Some(rel) = chars[i + 1..].iter().position(|&c| c == '>') {
                let close = i + 1 + rel;
                if close > i + 1 {
                    i = close + 1;
                    continue;
                }
            }
        }
        without_tags.push(chars[i]);
        i += 1;
    }
    // Pass 2 (web's `/\{\\[^}]*\}/`): drop `{\`, up to the first `}`.
    let mut stripped: Vec<char> = Vec::with_capacity(without_tags.len());
    let mut i = 0usize;
    while i < without_tags.len() {
        if without_tags[i] == '{' && without_tags.get(i + 1) == Some(&'\\') {
            if let Some(rel) = without_tags[i + 2..].iter().position(|&c| c == '}') {
                i = i + 2 + rel + 1;
                continue;
            }
        }
        stripped.push(without_tags[i]);
        i += 1;
    }
    let stripped: String = stripped.iter().collect();
    stripped
        .lines()
        .map(|row| row.trim().to_string())
        .filter(|row| !row.is_empty())
        .collect()
}

/// Number of words in one cue, counted over its visible rows via
/// [`caption_qc_visible_rows`]: `<...>` markup tags and `{\...}`
/// override blocks are stripped first (so they are never counted as
/// words), blank rows drop out, and words are the whitespace-separated
/// runs across the rows joined with one space. This matches the word
/// count [`run_caption_qc`] uses internally for its WPM check, so
/// e.g. `"<b>hello world</b>"` counts as 2. Only `text` is measured;
/// the speaker is ignored. Empty or markup-only text counts as 0.
/// Pure.
pub fn cue_word_count(cue: &CaptionCueView) -> usize {
    caption_qc_visible_rows(&cue.text)
        .join(" ")
        .split_whitespace()
        .count()
}

/// Total number of words across `cues`: the sum of [`cue_word_count`]
/// over every cue. Empty slice counts as 0. Pure.
pub fn cues_total_words(cues: &[CaptionCueView]) -> usize {
    cues.iter().map(cue_word_count).sum()
}

/// JS `Math.round(n * 10^places) / 10^places` (`caption-qc.ts:77-80`):
/// rounds half up via `floor(x + 0.5)` (so `-0.5` rounds to `0`, unlike
/// Rust's half-away-from-zero `f64::round`). Pure.
fn qc_round(value: f64, places: i32) -> f64 {
    let factor = 10f64.powi(places);
    ((value * factor) + 0.5).floor() / factor
}

/// Queue one issue, keeping the cue's start time and time-order
/// position alongside for web's final issue sort (`caption-qc.ts:217`).
fn push_qc_issue(
    timed: &mut Vec<(f64, usize, CaptionQcIssue)>,
    cue_start: f64,
    sorted_pos: usize,
    cue_index: usize,
    kind: CaptionQcKind,
    message: String,
) {
    timed.push((
        cue_start,
        sorted_pos,
        CaptionQcIssue {
            cue_index,
            kind,
            message,
        },
    ));
}

/// Run the web caption-QC rules over `cues` and return every issue,
/// sorted by cue start time then time-order position (web
/// `caption-qc.ts:217`). Pure: `cues` is never mutated or reordered —
/// a sorted copy of the indices drives the checks.
///
/// Rules and thresholds (web `checkCaptions`, `caption-qc.ts:115-215`,
/// defaults in the `CAPTION_QC_*` constants):
///
/// * **Empty** ([`CaptionQcKind::EmptyText`]): no visible rows (see
///   [`caption_qc_visible_rows`]). Web returns early for such a cue, so
///   it gets no other issue and does not update the latest-end
///   tracking below — reproduced exactly.
/// * **Reading speed** (only when `duration > 0`): chars/sec over
///   [`CAPTION_QC_MAX_CPS`] → [`CaptionQcKind::TooFastReading`];
///   words/min over [`CAPTION_QC_MAX_WPM`] → [`CaptionQcKind::TooFastWords`].
///   Chars are code points summed over visible rows (so multi-row
///   newlines themselves are not counted); words are whitespace runs
///   over the rows joined with one space. Speaker is ignored.
/// * **Rows**: more than [`CAPTION_QC_MAX_LINES`] rows →
///   [`CaptionQcKind::TooManyLines`]; longest row over
///   [`CAPTION_QC_MAX_CHARS_PER_LINE`] → [`CaptionQcKind::TooLongText`].
/// * **Duration**: `< min - 1e-9` → [`CaptionQcKind::VeryShortDuration`]
///   (zero/negative durations land here — there is no separate
///   inverted-time kind on web); `> max + 1e-9` →
///   [`CaptionQcKind::VeryLongDuration`].
/// * **Gap/overlap**: against the latest end among earlier
///   (time-ordered, non-empty) cues — `gap < -1e-9` →
///   [`CaptionQcKind::OverlappingCues`], else `gap` under
///   [`CAPTION_QC_MIN_GAP_FRAMES`] frames (0.08s at 25fps, so touching
///   cues *are* flagged) → [`CaptionQcKind::GapTooShort`]. A gap of
///   exactly 2 frames is fine.
///
/// Each issue's `cue_index` is the 0-based index into the input slice;
/// `message` numbers cues 1-based in time order, verbatim from web.
pub fn run_caption_qc(cues: &[CaptionCueView]) -> Vec<CaptionQcIssue> {
    // Time-order processing copy (web sorts by start, then end —
    // `caption-qc.ts:104`); the input slice itself is untouched.
    let mut order: Vec<usize> = (0..cues.len()).collect();
    order.sort_by(|&a, &b| {
        cues[a]
            .start_sec
            .partial_cmp(&cues[b].start_sec)
            .unwrap_or(Ordering::Equal)
            .then_with(|| {
                cues[a]
                    .end_sec
                    .partial_cmp(&cues[b].end_sec)
                    .unwrap_or(Ordering::Equal)
            })
    });

    let frame = 1.0 / CAPTION_QC_FRAME_RATE;
    let mut timed: Vec<(f64, usize, CaptionQcIssue)> = Vec::new();
    // Latest end among earlier non-empty cues (web `latestEnd` /
    // `latestEndIndex`, `caption-qc.ts:112-113,188-194`); the index is
    // web's 1-based time-order number, hence the `0` before any cue.
    let mut latest_end = f64::NEG_INFINITY;
    let mut latest_end_n = 0usize;

    for (sorted_pos, &cue_index) in order.iter().enumerate() {
        let cue = &cues[cue_index];
        let n = sorted_pos + 1;
        let rows = caption_qc_visible_rows(&cue.text);
        let duration = cue.end_sec - cue.start_sec;
        if rows.is_empty() {
            // Web `return` (`caption-qc.ts:120-123`): only this issue,
            // and the cue never reaches the latest-end update below.
            push_qc_issue(
                &mut timed,
                cue.start_sec,
                sorted_pos,
                cue_index,
                CaptionQcKind::EmptyText,
                format!("Cue {n} has no text."),
            );
            continue;
        }

        let chars: usize = rows.iter().map(|row| row.chars().count()).sum();
        let words = rows.join(" ").split_whitespace().count();
        if duration > 0.0 {
            let cps = chars as f64 / duration;
            if cps > CAPTION_QC_MAX_CPS {
                push_qc_issue(
                    &mut timed,
                    cue.start_sec,
                    sorted_pos,
                    cue_index,
                    CaptionQcKind::TooFastReading,
                    format!(
                        "Cue {n} reads at {} characters/second (limit {}).",
                        qc_round(cps, 1),
                        CAPTION_QC_MAX_CPS
                    ),
                );
            }
            let wpm = (words as f64 / duration) * 60.0;
            if wpm > CAPTION_QC_MAX_WPM {
                push_qc_issue(
                    &mut timed,
                    cue.start_sec,
                    sorted_pos,
                    cue_index,
                    CaptionQcKind::TooFastWords,
                    format!(
                        "Cue {n} reads at {} words/minute (limit {}).",
                        qc_round(wpm, 0),
                        CAPTION_QC_MAX_WPM
                    ),
                );
            }
        }

        if rows.len() > CAPTION_QC_MAX_LINES {
            push_qc_issue(
                &mut timed,
                cue.start_sec,
                sorted_pos,
                cue_index,
                CaptionQcKind::TooManyLines,
                format!(
                    "Cue {n} has {} rows (limit {}).",
                    rows.len(),
                    CAPTION_QC_MAX_LINES
                ),
            );
        }
        let longest = rows.iter().map(|row| row.chars().count()).max().unwrap_or(0);
        if longest > CAPTION_QC_MAX_CHARS_PER_LINE {
            push_qc_issue(
                &mut timed,
                cue.start_sec,
                sorted_pos,
                cue_index,
                CaptionQcKind::TooLongText,
                format!(
                    "Cue {n} has a row of {longest} characters (limit {}).",
                    CAPTION_QC_MAX_CHARS_PER_LINE
                ),
            );
        }

        if duration < CAPTION_QC_MIN_DURATION_SEC - 1e-9 {
            push_qc_issue(
                &mut timed,
                cue.start_sec,
                sorted_pos,
                cue_index,
                CaptionQcKind::VeryShortDuration,
                format!(
                    "Cue {n} is on screen for {}s (minimum {}s).",
                    qc_round(duration, 2),
                    qc_round(CAPTION_QC_MIN_DURATION_SEC, 2)
                ),
            );
        }
        if duration > CAPTION_QC_MAX_DURATION_SEC + 1e-9 {
            push_qc_issue(
                &mut timed,
                cue.start_sec,
                sorted_pos,
                cue_index,
                CaptionQcKind::VeryLongDuration,
                format!(
                    "Cue {n} is on screen for {}s (maximum {}s).",
                    qc_round(duration, 2),
                    qc_round(CAPTION_QC_MAX_DURATION_SEC, 2)
                ),
            );
        }

        // Gap/overlap against the latest earlier end. Web snapshots
        // the previous latest end *before* folding in the current cue
        // (`caption-qc.ts:188-197`), so replicate that ordering.
        let has_previous = sorted_pos > 0;
        let previous_n = latest_end_n;
        let previous_end = latest_end;
        if cue.end_sec > latest_end {
            latest_end = cue.end_sec;
            latest_end_n = n;
        }
        if has_previous {
            let gap = cue.start_sec - previous_end;
            if gap < -1e-9 {
                push_qc_issue(
                    &mut timed,
                    cue.start_sec,
                    sorted_pos,
                    cue_index,
                    CaptionQcKind::OverlappingCues,
                    format!(
                        "Cue {n} starts {}s before cue {previous_n} ends.",
                        qc_round(-gap, 2)
                    ),
                );
            } else if gap < CAPTION_QC_MIN_GAP_FRAMES * frame - 1e-9 {
                push_qc_issue(
                    &mut timed,
                    cue.start_sec,
                    sorted_pos,
                    cue_index,
                    CaptionQcKind::GapTooShort,
                    format!(
                        "Only {} frame(s) between cue {previous_n} and cue {n} \
                         (minimum {}).",
                        qc_round(gap / frame, 0),
                        CAPTION_QC_MIN_GAP_FRAMES
                    ),
                );
            }
        }
    }

    timed.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });
    timed.into_iter().map(|(_, _, issue)| issue).collect()
}

/// One-line summary of a QC report: exactly `"No issues"` for an empty
/// report, otherwise `"{n} caption issues"` (always plural, including
/// for `n == 1` — the native summary has no singular special case).
/// Pure.
pub fn qc_summary(issues: &[CaptionQcIssue]) -> String {
    if issues.is_empty() {
        "No issues".to_string()
    } else {
        format!("{} caption issues", issues.len())
    }
}

/// At most [`CAPTION_QC_MAX_LISTED_ISSUES`] display lines for `issues`:
/// the cue's timecode range (via [`timecode_range`], resolved through
/// each issue's input-slice `cue_index`) followed by the issue message;
/// an out-of-range index (impossible for issues from [`run_caption_qc`]
/// on the same slice) degrades to the bare message. Pure.
fn caption_qc_display_lines(
    cues: &[CaptionCueView],
    issues: &[CaptionQcIssue],
) -> Vec<String> {
    issues
        .iter()
        .take(CAPTION_QC_MAX_LISTED_ISSUES)
        .map(|issue| match cues.get(issue.cue_index) {
            Some(cue) => format!("{} {}", cue.timecode_range(), issue.message),
            None => issue.message.clone(),
        })
        .collect()
}

/// Render the stateless caption-QC section: a "Run caption QC" button,
/// the [`qc_summary`] line, and the first
/// [`CAPTION_QC_MAX_LISTED_ISSUES`] issues as timecode + message labels
/// (plus a "… and N more" line when truncated).
///
/// Stateless by design: nothing is stored anywhere (no panel-state
/// field, no egui memory) — [`run_caption_qc`] runs on the current
/// `cues` *every frame* (it is a cheap linear pass), so the button
/// click has no stored effect; it is the section's discoverable
/// re-run affordance, mirroring web's always-live `checkCaptions`
/// report (`CaptionQcPanel.tsx:79`). The section is appended at the
/// end of [`render_captions_panel`]; integrators that want it
/// standalone can call this directly.
pub fn render_caption_qc_section(ui: &mut Ui, cues: &[CaptionCueView]) {
    // Deliberately no state latch: the issues below are recomputed
    // from `cues` on every frame (see the doc comment).
    let _ = ui.button("Run caption QC").clicked();
    let issues = run_caption_qc(cues);
    ui.label(qc_summary(&issues));
    for line in caption_qc_display_lines(cues, &issues) {
        ui.label(line);
    }
    if issues.len() > CAPTION_QC_MAX_LISTED_ISSUES {
        ui.label(format!(
            "... and {} more",
            issues.len() - CAPTION_QC_MAX_LISTED_ISSUES
        ));
    }
}

// ---------------------------------------------------------------------------
// Export: pure SRT / WebVTT / ASS string builders
// ---------------------------------------------------------------------------

/// Split `sec` into `(hours, minutes, seconds, milliseconds)` from the total
/// millisecond count, rounded to the nearest millisecond so carries (e.g.
/// 59.9999s -> 60.000s) land in the next unit. Non-finite/negative input
/// sanitizes to zero (see `sanitize_sec`). Pure.
fn split_timestamp(sec: f64) -> (u64, u64, u64, u64) {
    let total_ms = (sanitize_sec(sec) * 1000.0).round() as u64;
    (
        total_ms / 3_600_000,
        (total_ms / 60_000) % 60,
        (total_ms / 1_000) % 60,
        total_ms % 1_000,
    )
}

/// SRT timestamp `HH:MM:SS,mmm` for `sec` (hours may exceed 99). Pure;
/// mirrors `formatSrtTime` in `caption-formats.ts` / `transcript.rs`.
pub fn format_srt_timestamp(sec: f64) -> String {
    let (h, m, s, ms) = split_timestamp(sec);
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

/// WebVTT timestamp `HH:MM:SS.mmm` for `sec` (hours always present, as in
/// `formatVttTime` in `caption-formats.ts` / `transcript.rs`). Pure.
pub fn format_vtt_timestamp(sec: f64) -> String {
    let (h, m, s, ms) = split_timestamp(sec);
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

/// Cue payload cleanup shared by both exporters: drop blank
/// (whitespace-only) lines, so a paragraph break inside a cue cannot
/// terminate the SRT/VTT block early. Pure.
fn collapse_blank_lines(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Escape `&`, `<`, `>` for WebVTT payload text (in that order). Pure.
fn escape_vtt_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Cues eligible for export, sorted by (sanitized) start then end:
/// non-blank text and sanitized end strictly after sanitized start.
/// Mirrors `select()` in `caption-formats.ts` / `transcript.rs`. Pure.
fn exportable_cues(cues: &[CaptionCueView]) -> Vec<&CaptionCueView> {
    let mut selected: Vec<&CaptionCueView> = cues
        .iter()
        .filter(|cue| {
            !cue.text.trim().is_empty()
                && sanitize_sec(cue.end_sec) > sanitize_sec(cue.start_sec)
        })
        .collect();
    selected.sort_by(|a, b| {
        sanitize_sec(a.start_sec)
            .partial_cmp(&sanitize_sec(b.start_sec))
            .unwrap_or(Ordering::Equal)
            .then_with(|| {
                sanitize_sec(a.end_sec)
                    .partial_cmp(&sanitize_sec(b.end_sec))
                    .unwrap_or(Ordering::Equal)
            })
    });
    selected
}

/// Build an SRT document from `cues`: blocks numbered from 1, each
/// `<n>\nHH:MM:SS,mmm --> HH:MM:SS,mmm\n<text>`, blocks separated by a
/// blank line, with a trailing newline after the last block. A cue with a
/// non-blank speaker prefixes its body with `Speaker: ` (SRT has no
/// standard speaker field). Returns an empty string when no cue is
/// selectable. Pure; writes no files.
pub fn build_srt(cues: &[CaptionCueView]) -> String {
    let blocks: Vec<String> = exportable_cues(cues)
        .iter()
        .enumerate()
        .map(|(index, cue)| {
            let body = collapse_blank_lines(&cue.text);
            let body = match &cue.speaker {
                Some(speaker) if !speaker.trim().is_empty() => {
                    // Sanitize like the VTT path: trim padding and replace
                    // CR/LF with spaces so a newline (e.g. "\n\n") in the
                    // speaker name cannot break the SRT block.
                    let speaker = speaker.trim().replace(['\r', '\n'], " ");
                    format!("{speaker}: {body}")
                }
                _ => body,
            };
            format!(
                "{}\n{} --> {}\n{}",
                index + 1,
                format_srt_timestamp(cue.start_sec),
                format_srt_timestamp(cue.end_sec),
                body
            )
        })
        .collect();
    if blocks.is_empty() {
        String::new()
    } else {
        format!("{}\n", blocks.join("\n\n"))
    }
}

/// Build a WebVTT document from `cues`: a `WEBVTT` header line, a blank
/// line, then cues numbered from 1 as
/// `<n>\nHH:MM:SS.mmm --> HH:MM:SS.mmm\n<payload>`, blocks separated by a
/// blank line, with a trailing newline after the last block. A cue with a
/// non-blank speaker wraps its (escaped, `-->`-neutralized) payload in a
/// `<v Speaker>` voice tag. With no selectable cues the result is exactly
/// the header (`"WEBVTT\n\n"`). Pure; writes no files.
pub fn build_vtt(cues: &[CaptionCueView]) -> String {
    let blocks: Vec<String> = exportable_cues(cues)
        .iter()
        .enumerate()
        .map(|(index, cue)| {
            let body = collapse_blank_lines(&cue.text).replace("-->", "->");
            let body = escape_vtt_text(&body);
            let payload = match &cue.speaker {
                Some(speaker) if !speaker.trim().is_empty() => {
                    let name = escape_vtt_text(&speaker.replace(['\r', '\n'], " "));
                    format!("<v {name}>{body}</v>")
                }
                _ => body,
            };
            format!(
                "{}\n{} --> {}\n{}",
                index + 1,
                format_vtt_timestamp(cue.start_sec),
                format_vtt_timestamp(cue.end_sec),
                payload
            )
        })
        .collect();
    if blocks.is_empty() {
        "WEBVTT\n\n".to_string()
    } else {
        format!("WEBVTT\n\n{}\n", blocks.join("\n\n"))
    }
}

// ---------------------------------------------------------------------------
// Import/export: pure SRT / WebVTT parsers (+ `to_srt` / `to_vtt` aliases)
// ---------------------------------------------------------------------------

/// Serialize `cues` as an SRT document. This is the import/export pair
/// name for [`build_srt`] and delegates to it unchanged (same cue
/// selection, sorting, timestamps, and `Speaker: ` text prefixes).
///
/// Speaker round-trip note: that prefix is plain SRT text, so
/// [`parse_srt`] does **not** recover it as `speaker` (documented
/// loss; cues with `speaker: None` round-trip exactly). Pure; writes
/// no files.
pub fn to_srt(cues: &[CaptionCueView]) -> String {
    build_srt(cues)
}

/// Serialize `cues` as a WebVTT document. This is the import/export
/// pair name for [`build_vtt`] and delegates to it unchanged (same cue
/// selection, sorting, timestamps, and `<v Speaker>` voice-tag
/// wrapping for a non-blank speaker).
///
/// Speaker round-trip note: unlike SRT, the voice tag carries the
/// speaker structurally, so [`parse_vtt`] recovers it (trimmed and
/// entity-unescaped). Pure; writes no files.
pub fn to_vtt(cues: &[CaptionCueView]) -> String {
    build_vtt(cues)
}

/// Cloned [`pick_caption_track`] output: the owned subset the
/// `*_for_caption_track` builder variants delegate on, so each legacy
/// builder runs unchanged (selection, sorting, formatting) on exactly
/// the picked cues. Private. Pure.
fn pick_caption_track_cloned(
    cues: &[CaptionCueView],
    caption_track_id: Option<&str>,
) -> Vec<CaptionCueView> {
    pick_caption_track(cues, caption_track_id)
        .into_iter()
        .cloned()
        .collect()
}

/// Build an SRT document from one caption track (T3011): [`build_srt`]
/// over [`pick_caption_track`]'s selection. `None`/`Some("")` keeps
/// every cue, so the output is byte-identical to [`build_srt`]; a
/// non-empty `Some(id)` builds only that track's cues (numbering
/// restarts at 1 over the picked subset, as in web's per-track
/// `exportSrt`, `caption-formats.ts:265-276`). Hidden cues are *not*
/// filtered here (the SRT builder never filtered them). Pure; writes
/// no files.
pub fn build_srt_for_caption_track(
    cues: &[CaptionCueView],
    caption_track_id: Option<&str>,
) -> String {
    build_srt(&pick_caption_track_cloned(cues, caption_track_id))
}

/// [`build_srt_for_caption_track`] under the pair name [`to_srt`]
/// mirrors. Pure; writes no files.
pub fn to_srt_for_caption_track(
    cues: &[CaptionCueView],
    caption_track_id: Option<&str>,
) -> String {
    build_srt_for_caption_track(cues, caption_track_id)
}

/// Build a WebVTT document from one caption track (T3011):
/// [`build_vtt`] over [`pick_caption_track`]'s selection.
/// `None`/`Some("")` is byte-identical to [`build_vtt`]; a non-empty
/// `Some(id)` builds only that track's cues (web's per-track
/// `exportVtt` selecting on `captionTrackId`,
/// `caption-formats.ts:258-263`). Hidden cues are not filtered (the
/// VTT builder never filtered them). Pure; writes no files.
pub fn build_vtt_for_caption_track(
    cues: &[CaptionCueView],
    caption_track_id: Option<&str>,
) -> String {
    build_vtt(&pick_caption_track_cloned(cues, caption_track_id))
}

/// [`build_vtt_for_caption_track`] under the pair name [`to_vtt`]
/// mirrors. Pure; writes no files.
pub fn to_vtt_for_caption_track(
    cues: &[CaptionCueView],
    caption_track_id: Option<&str>,
) -> String {
    build_vtt_for_caption_track(cues, caption_track_id)
}

/// Parse one numeric component of an import timestamp (see
/// [`parse_import_timestamp`]), naming the whole token on failure.
fn parse_timestamp_component(
    value: &str,
    token: &str,
    name: &str,
) -> Result<u64, String> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!(
            "timestamp {token:?} has an invalid {name} part {value:?}"
        ));
    }
    value
        .parse::<u64>()
        .map_err(|_| format!("timestamp {token:?} {name} part {value:?} is out of range"))
}

/// Parse one SRT (`HH:MM:SS,mmm`) or WebVTT (`HH:MM:SS.mmm`) timestamp
/// token into seconds. The millisecond separator is format-specific
/// (`,` for SRT, `.` for WebVTT) and must be followed by exactly three
/// digits. Hours may have any number of digits; an `MM:SS.mmm` /
/// `MM:SS,mmm` token without hours is also accepted (hours = 0).
/// Minutes and seconds must be two digits and below 60. Pure.
fn parse_import_timestamp(token: &str, millis_sep: char) -> Result<f64, String> {
    let token = token.trim();
    let (main, millis) = token.split_once(millis_sep).ok_or_else(|| {
        format!("timestamp {token:?} is missing the {millis_sep:?} millisecond separator")
    })?;
    if millis.contains(millis_sep)
        || millis.len() != 3
        || !millis.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(format!(
            "timestamp {token:?} millisecond part {millis:?} must be exactly three digits"
        ));
    }
    let millis_part = millis.parse::<u64>().map_err(|_| {
        format!("timestamp {token:?} millisecond part {millis:?} is out of range")
    })?;
    let parts: Vec<&str> = main.split(':').collect();
    let (hours_part, minutes_part, seconds_part) = match parts.len() {
        3 => (parts[0], parts[1], parts[2]),
        2 => ("0", parts[0], parts[1]),
        _ => {
            return Err(format!(
                "timestamp {token:?} must be HH:MM:SS{millis_sep}mmm or MM:SS{millis_sep}mmm"
            ));
        }
    };
    let hours = parse_timestamp_component(hours_part, token, "hours")?;
    let minutes = parse_timestamp_component(minutes_part, token, "minutes")?;
    let seconds = parse_timestamp_component(seconds_part, token, "seconds")?;
    if minutes_part.len() != 2 || seconds_part.len() != 2 {
        return Err(format!(
            "timestamp {token:?} minutes and seconds parts must be two digits"
        ));
    }
    if minutes >= 60 || seconds >= 60 {
        return Err(format!(
            "timestamp {token:?} minutes and seconds must be below 60"
        ));
    }
    Ok(hours as f64 * 3600.0
        + minutes as f64 * 60.0
        + seconds as f64
        + millis_part as f64 / 1000.0)
}

/// Parse a `<start> --> <end>` timing line whose timestamps use
/// `millis_sep` (`,` for SRT, `.` for WebVTT). Any tokens after the
/// end timestamp (WebVTT cue settings, SRT positioning) are ignored.
/// Returned times are sanitized via `sanitize_sec`. Pure.
fn parse_timing_line(line: &str, millis_sep: char) -> Result<(f64, f64), String> {
    let (start_raw, end_raw) = line
        .split_once("-->")
        .ok_or_else(|| format!("timestamp line {line:?} is missing '-->'"))?;
    let start_sec = parse_import_timestamp(start_raw, millis_sep)?;
    let end_token = end_raw
        .split_whitespace()
        .next()
        .ok_or_else(|| format!("timestamp line {line:?} is missing an end timestamp"))?;
    let end_sec = parse_import_timestamp(end_token, millis_sep)?;
    Ok((sanitize_sec(start_sec), sanitize_sec(end_sec)))
}

/// Split import text into blocks separated by blank lines. CRLF, CR,
/// and LF line endings all normalize to LF, a leading byte-order mark
/// is dropped, and leading/trailing/repeated blank lines (including
/// whitespace-only lines) yield no blocks. Text lines are otherwise
/// kept verbatim. Every returned block is non-empty. Pure.
fn import_blocks(text: &str) -> Vec<Vec<String>> {
    let normalized = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut blocks: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    for line in normalized.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            current.push(line.to_string());
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

/// Build an imported cue, or `None` when it must be dropped: blank
/// (whitespace-only) text, or a sanitized end not strictly after the
/// sanitized start — the same selection rule as `exportable_cues`,
/// applied on parse so a loaded file never yields a degenerate cue.
/// Pure.
fn imported_cue(
    start_sec: f64,
    end_sec: f64,
    text: String,
    speaker: Option<String>,
) -> Option<CaptionCueView> {
    let start_sec = sanitize_sec(start_sec);
    let end_sec = sanitize_sec(end_sec);
    if end_sec <= start_sec || text.trim().is_empty() {
        return None;
    }
    Some(CaptionCueView {
        start_sec,
        end_sec,
        text,
        speaker,
        hidden: false,
        // Imported cues carry no per-cue style (ASS style lines are
        // ignored by `parse_ass`; SRT/VTT have none to carry).
        style: None,
        // Imported cues are untagged (default track); assigning a
        // track on import is the caller's model-side follow-up.
        caption_track_id: None,
    })
}

/// Undo [`escape_vtt_text`]: `&lt;`/`&gt;` decode before `&amp;`, so
/// an escaped literal such as `&amp;lt;` decodes once to `&lt;`
/// rather than double-decoding to `<`. Pure.
fn unescape_vtt_text(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Locate the first `<v …>` voice opening tag in `text`, returning
/// `(start, past_gt)`: the byte index of `<` and the index just past
/// the closing `>`. `<v` only counts when followed by whitespace or
/// `>` (so e.g. `<video>` is not a voice tag); an opening `<v` with
/// no later `>` is not a tag. Pure.
fn find_vtt_voice_open(text: &str) -> Option<(usize, usize)> {
    let mut search_from = 0usize;
    while search_from < text.len() {
        let rel = text[search_from..].find("<v")?;
        let start = search_from + rel;
        let after_v = start + 2;
        match text[after_v..].chars().next() {
            Some(c) if c.is_whitespace() || c == '>' => {
                let gt_rel = text[after_v..].find('>')?;
                return Some((start, after_v + gt_rel + 1));
            }
            _ => search_from = after_v,
        }
    }
    None
}

/// Extract the speaker from a WebVTT cue payload's `<v Name>…</v>`
/// voice tags, returning `(speaker, plain_text)`. Every voice opening
/// tag and its corresponding `</v>` closing tag are removed (text
/// around/between them is concatenated); the first non-blank voice
/// name (trimmed, entity-unescaped) becomes the single `speaker`,
/// since `CaptionCueView` carries only one. An unclosed opening tag
/// still yields its speaker and the remaining text. Other markup
/// tags are left in the text untouched. The returned text is
/// entity-unescaped via [`unescape_vtt_text`]. Pure.
fn extract_vtt_voice(payload: &str) -> (Option<String>, String) {
    let mut speaker: Option<String> = None;
    let mut text = String::with_capacity(payload.len());
    let mut rest = payload;
    while let Some((start, open_end)) = find_vtt_voice_open(rest) {
        text.push_str(&rest[..start]);
        if speaker.is_none() {
            let name = unescape_vtt_text(rest[start + 2..open_end - 1].trim());
            if !name.is_empty() {
                speaker = Some(name);
            }
        }
        rest = &rest[open_end..];
        match rest.find("</v>") {
            Some(close) => {
                text.push_str(&rest[..close]);
                rest = &rest[close + "</v>".len()..];
            }
            None => {
                text.push_str(rest);
                rest = "";
            }
        }
    }
    text.push_str(rest);
    (speaker, unescape_vtt_text(&text))
}

/// Parse an SRT document into cues. Pure: reads no files and touches
/// no panel state (see the module docs on `changed`).
///
/// * Blocks are separated by blank lines; CRLF/CR/LF endings, a
///   leading byte-order mark, and leading/trailing/repeated blank
///   lines are tolerated. Each block is an optional all-digits index
///   line (its value is ignored — numbering need not be sequential),
///   a `HH:MM:SS,mmm --> HH:MM:SS,mmm` timing line (extra tokens
///   after the end time are ignored), then one or more text lines
///   joined with `\n` verbatim.
/// * A missing/malformed timing line is an `Err` naming the block
///   (1-based position among blocks, plus the declared SRT index
///   when present) and the offending line.
/// * Cues whose sanitized end is at/before their start, or whose
///   text is blank, are dropped (the `exportable_cues` rule). File
///   order is preserved; no sorting is done.
/// * Speaker is always `None`: SRT is plain text with no speaker
///   field, so a `Speaker: ` prefix emitted by [`to_srt`] parses back
///   as ordinary text (documented loss).
/// * Empty/whitespace-only input yields an empty vec.
pub fn parse_srt(text: &str) -> Result<Vec<CaptionCueView>, String> {
    let blocks = import_blocks(text);
    let mut cues: Vec<CaptionCueView> = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let block_no = index + 1;
        let mut lines = block.iter().map(|line| line.as_str());
        let mut timing_line = lines.next().unwrap_or("");
        let mut declared_index: Option<&str> = None;
        let first = timing_line.trim();
        if !first.is_empty() && first.bytes().all(|byte| byte.is_ascii_digit()) {
            declared_index = Some(first);
            timing_line = lines.next().unwrap_or("");
        }
        let (start_sec, end_sec) =
            parse_timing_line(timing_line, ',').map_err(|error| match declared_index {
                Some(declared) => {
                    format!("SRT block {block_no} (index {declared}): {error}")
                }
                None => format!("SRT block {block_no}: {error}"),
            })?;
        let body = lines.collect::<Vec<_>>().join("\n");
        if let Some(cue) = imported_cue(start_sec, end_sec, body, None) {
            cues.push(cue);
        }
    }
    Ok(cues)
}

/// Parse a WebVTT document into cues. Pure: reads no files and
/// touches no panel state (see the module docs on `changed`).
///
/// * The `WEBVTT` header is required: the first non-blank line must
///   be `WEBVTT` optionally followed by a space/tab and a comment
///   (a leading byte-order mark is tolerated). Anything else —
///   including empty input — is an `Err` reporting the missing
///   header.
/// * `NOTE` blocks (first line `NOTE` or `NOTE` followed by a
///   space/tab) are skipped, as are the non-cue `REGION` and `STYLE`
///   blocks (first line exactly that keyword). An optional
///   cue-identifier line may precede the timing line. Cue settings
///   after the end timestamp are ignored. Timestamps are
///   `HH:MM:SS.mmm` (or `MM:SS.mmm`). CRLF/CR/LF endings and repeated
///   blank lines are tolerated.
/// * `<v Name>…</v>` voice tags yield `speaker` (see
///   `extract_vtt_voice`); `&lt;`/`&gt;`/`&amp;` entities in the
///   name and text are unescaped. Multiline payloads join with `\n`.
/// * A missing/malformed timing line is an `Err` naming the cue
///   block (1-based among cue blocks, skipped blocks not counted)
///   and the offending line.
/// * Cues whose sanitized end is at/before their start, or whose
///   text is blank, are dropped (the `exportable_cues` rule). File
///   order is preserved; no sorting is done. A header-only document
///   yields an empty vec.
pub fn parse_vtt(text: &str) -> Result<Vec<CaptionCueView>, String> {
    let normalized = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut lines = normalized.lines();
    let Some(header) = lines.find(|line| !line.trim().is_empty()) else {
        return Err(
            "VTT: missing WEBVTT header (input is empty or all blank)".to_string(),
        );
    };
    let header = header.trim();
    let header_ok = header == "WEBVTT"
        || header
            .strip_prefix("WEBVTT")
            .is_some_and(|rest| rest.starts_with(' ') || rest.starts_with('\t'));
    if !header_ok {
        return Err(format!(
            "VTT: missing WEBVTT header (first line is {header:?})"
        ));
    }
    let rest = lines.collect::<Vec<_>>().join("\n");
    let blocks = import_blocks(&rest);
    let mut cues: Vec<CaptionCueView> = Vec::new();
    let mut cue_block_no = 0usize;
    for block in &blocks {
        // `import_blocks` only yields non-empty blocks.
        let first_line = block[0].trim();
        if first_line == "NOTE"
            || first_line.starts_with("NOTE ")
            || first_line.starts_with("NOTE\t")
            || first_line == "REGION"
            || first_line == "STYLE"
        {
            continue;
        }
        cue_block_no += 1;
        let timing_index = if block[0].contains("-->") {
            0
        } else if block
            .get(1)
            .is_some_and(|line| line.contains("-->"))
        {
            1
        } else {
            return Err(format!(
                "VTT block {cue_block_no}: malformed timestamp line {:?}",
                block[0]
            ));
        };
        let (start_sec, end_sec) =
            parse_timing_line(&block[timing_index], '.').map_err(|error| {
                format!("VTT block {cue_block_no}: {error}")
            })?;
        let payload = block[timing_index + 1..].join("\n");
        let (speaker, payload) = extract_vtt_voice(&payload);
        if let Some(cue) = imported_cue(start_sec, end_sec, payload, speaker) {
            cues.push(cue);
        }
    }
    Ok(cues)
}

// ---------------------------------------------------------------------------
// File IO wrappers: SRT / WebVTT / ASS / TXT files (path-in, path-out;
// TXT is path-out only — see `write_txt_file`)
// ---------------------------------------------------------------------------

/// Create `path`'s parent directory (and any missing ancestors), when it
/// has a non-empty one. A bare relative file name (empty parent) needs
/// no creation. Failures name both the parent directory and `path`.
fn create_parent_dirs(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "failed to create parent directory {} for {}: {err}",
                    parent.display(),
                    path.display()
                )
            })?;
        }
    }
    Ok(())
}

/// Load cues from the SRT file at `path`: read it as UTF-8 text and
/// delegate to [`parse_srt`]. Both read and parse failures name `path`
/// (parse failures keep the parser's block-naming message).
///
/// Speaker caveat (inherited from [`parse_srt`]): the returned cues
/// always carry `speaker: None`; a `Speaker: ` prefix written by
/// [`to_srt`] comes back as ordinary text. Touches no panel state —
/// loading the cues into a [`CaptionsPanelState`] (and its `changed`
/// flag) is the caller's job, as is choosing `path` (file dialogs are
/// an app follow-up).
pub fn cues_from_srt_file(path: &Path) -> Result<Vec<CaptionCueView>, String> {
    let text = std::fs::read_to_string(path).map_err(|err| {
        format!("failed to read SRT file {}: {err}", path.display())
    })?;
    parse_srt(&text)
        .map_err(|err| format!("failed to parse SRT file {}: {err}", path.display()))
}

/// Load cues from the WebVTT file at `path`: read it as UTF-8 text and
/// delegate to [`parse_vtt`]. Both read and parse failures name `path`
/// (parse failures keep the parser's block-naming message).
///
/// Speaker caveat (inherited from [`parse_vtt`]): `<v Name>…</v>`
/// voice tags written by [`to_vtt`] come back as `speaker`, so WebVTT
/// speaker round-trips (unlike SRT). Touches no panel state — loading
/// the cues into a [`CaptionsPanelState`] (and its `changed` flag) is
/// the caller's job, as is choosing `path` (file dialogs are an app
/// follow-up).
pub fn cues_from_vtt_file(path: &Path) -> Result<Vec<CaptionCueView>, String> {
    let text = std::fs::read_to_string(path).map_err(|err| {
        format!("failed to read WebVTT file {}: {err}", path.display())
    })?;
    parse_vtt(&text)
        .map_err(|err| format!("failed to parse WebVTT file {}: {err}", path.display()))
}

/// Write `cues` to the SRT file at `path` as [`to_srt`] output: missing
/// parent directories are created first, then the file is written
/// (truncating any existing file). Cue selection/sorting and the
/// `Speaker: ` text prefixes are exactly [`to_srt`]'s (blank/degenerate
/// cues dropped, sorted by start then end). Every failure names `path`.
/// Choosing `path` (file dialogs) is an app follow-up; no panel state
/// is touched.
pub fn write_srt_file(path: &Path, cues: &[CaptionCueView]) -> Result<(), String> {
    create_parent_dirs(path)?;
    std::fs::write(path, to_srt(cues)).map_err(|err| {
        format!("failed to write SRT file {}: {err}", path.display())
    })
}

/// Write `cues` to the WebVTT file at `path` as [`to_vtt`] output:
/// missing parent directories are created first, then the file is
/// written (truncating any existing file). Cue selection/sorting and
/// `<v Speaker>` voice-tag wrapping are exactly [`to_vtt`]'s
/// (blank/degenerate cues dropped, sorted by start then end). Every
/// failure names `path`. Choosing `path` (file dialogs) is an app
/// follow-up; no panel state is touched.
pub fn write_vtt_file(path: &Path, cues: &[CaptionCueView]) -> Result<(), String> {
    create_parent_dirs(path)?;
    std::fs::write(path, to_vtt(cues)).map_err(|err| {
        format!("failed to write WebVTT file {}: {err}", path.display())
    })
}

/// Load cues from the ASS file at `path`: read it as UTF-8 text and
/// delegate to [`parse_ass`]. Both read and parse failures name `path`
/// (parse failures keep the parser's line-naming message).
///
/// Speaker caveat (inherited from [`parse_ass`]): [`build_ass`] writes
/// the speaker as a `Speaker: ` prefix in the Dialogue `Text` field
/// (its Format has no `Speaker` field and its `Name` field is left
/// empty), and [`parse_ass`] recovers that prefix as `speaker` — so,
/// unlike SRT, the speaker round-trips through the file (a structural
/// `Speaker` Format field in files from other writers takes
/// precedence). The builder's lossy sanitizing still applies (braces
/// parenthesized, speaker newlines flattened — see
/// [`build_ass_with_style`]). Touches no panel state — loading the
/// cues into a [`CaptionsPanelState`] (and its `changed` flag) is the
/// caller's job, as is choosing `path` (file dialogs are an app
/// follow-up).
pub fn cues_from_ass_file(path: &Path) -> Result<Vec<CaptionCueView>, String> {
    let text = std::fs::read_to_string(path).map_err(|err| {
        format!("failed to read ASS file {}: {err}", path.display())
    })?;
    parse_ass(&text)
        .map_err(|err| format!("failed to parse ASS file {}: {err}", path.display()))
}

/// Write `cues` to the ASS file at `path` as [`build_ass`] output:
/// missing parent directories are created first, then the file is
/// written (truncating any existing file). Cue selection/sorting and
/// the `Speaker: ` text prefixes are exactly [`build_ass`]'s
/// (blank/degenerate cues dropped, sorted by start then end, times
/// rounded to centiseconds). Every failure names `path`. Choosing
/// `path` (file dialogs) is an app follow-up; no panel state is
/// touched.
pub fn write_ass_file(path: &Path, cues: &[CaptionCueView]) -> Result<(), String> {
    create_parent_dirs(path)?;
    std::fs::write(path, build_ass(cues)).map_err(|err| {
        format!("failed to write ASS file {}: {err}", path.display())
    })
}

/// Write `cues` to the plain-text (TXT) file at `path`: missing parent
/// directories are created first, then the file is written (truncating
/// any existing file). Every failure names `path`. Choosing `path`
/// (file dialogs) is an app follow-up; no panel state is touched.
///
/// Builder note (verified signature): this module has no `build_txt`
/// of its own — the whole-second plain-text exporter lives in
/// `crate::transcript` as
/// `build_txt(&[TranscriptCueView], include_timestamps, include_speakers)`.
/// Each [`CaptionCueView`] is therefore mapped field-for-field onto a
/// `crate::transcript::TranscriptCueView` (empty id, no words — the
/// builder emits cue `text`, never a words join) and the output of
/// `crate::transcript::build_txt(.., true, true)` is written: one
/// `[HH:MM:SS] Speaker: text` line per selectable cue (`Speaker: `
/// omitted for a missing/blank-after-sanitizing speaker, blank and
/// degenerate cues dropped, sorted by start then end), the timestamp
/// being the cue's sanitized *start* at whole-second resolution
/// (sub-seconds dropped). An empty selection yields an empty file.
///
/// There is deliberately **no** `cues_from_txt_file` reader: that
/// format is not parseable back into [`CaptionCueView`]s
/// unambiguously. It carries no end times at all (any end in a reader
/// would be invented — next-start, a fixed duration, or a reading-speed
/// estimate), internal line breaks of a cue's text are preserved as
/// untimestamped continuation lines (indistinguishable from a malformed
/// line or text that itself begins `[HH:MM:SS]`), and the
/// `Speaker: ` prefix cannot be told apart from speakerless text
/// beginning `Word: `. On top of that the whole-second starts are
/// lossy. A future reader would need to pick and document those
/// conventions explicitly; this wrapper does not guess them.
pub fn write_txt_file(path: &Path, cues: &[CaptionCueView]) -> Result<(), String> {
    create_parent_dirs(path)?;
    let transcript_cues: Vec<crate::transcript::TranscriptCueView> = cues
        .iter()
        .map(|cue| {
            crate::transcript::TranscriptCueView::new(
                String::new(),
                cue.start_sec,
                cue.end_sec,
                cue.text.clone(),
                cue.speaker.clone(),
                Vec::new(),
            )
        })
        .collect();
    std::fs::write(
        path,
        crate::transcript::build_txt(&transcript_cues, true, true),
    )
    .map_err(|err| format!("failed to write TXT file {}: {err}", path.display()))
}

/// Extension of `path` as written, for the dispatchers below: the
/// [`Path::extension`] converted lossily to a string (non-UTF-8 bytes
/// become replacement characters), or the empty string when `path` has
/// no extension. Matching in the dispatchers is case-insensitive; the
/// unsupported-extension errors report this original form.
fn caption_file_extension(path: &Path) -> String {
    path.extension()
        .map(|ext| ext.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Caption file format, as written by [`write_cues_file_with_format`]
/// and as parsed from a file extension by
/// [`caption_format_from_extension`] (which [`write_cues_file`] uses
/// to dispatch). TXT is a write format only: there is deliberately no
/// TXT reader (see [`write_txt_file`]), so [`cues_from_file`] rejects
/// `.txt` even though this enum parses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptionFileFormat {
    /// SubRip (`srt`), written by [`write_srt_file`].
    Srt,
    /// WebVTT (`vtt`), written by [`write_vtt_file`].
    Vtt,
    /// SubStation Alpha (`ass`), written by [`write_ass_file`].
    Ass,
    /// Plain text (`txt`), written by [`write_txt_file`].
    Txt,
}

/// Parse a caption file extension into its [`CaptionFileFormat`]:
/// `srt` / `vtt` / `ass` / `txt`, matched ASCII case-insensitively
/// (`"SRT"`, `"VtT"`, ... all match), with a single leading `.`
/// optional (`"srt"` and `".srt"` both parse). Everything else —
/// the empty string, a bare `"."`, an unknown extension, a doubled
/// leading dot — yields `None`. Pure.
pub fn caption_format_from_extension(ext: &str) -> Option<CaptionFileFormat> {
    let ext = ext.strip_prefix('.').unwrap_or(ext);
    if ext.eq_ignore_ascii_case("srt") {
        Some(CaptionFileFormat::Srt)
    } else if ext.eq_ignore_ascii_case("vtt") {
        Some(CaptionFileFormat::Vtt)
    } else if ext.eq_ignore_ascii_case("ass") {
        Some(CaptionFileFormat::Ass)
    } else if ext.eq_ignore_ascii_case("txt") {
        Some(CaptionFileFormat::Txt)
    } else {
        None
    }
}

/// Write `cues` to `path`, dispatching on its extension
/// (case-insensitive): `.srt` delegates to [`write_srt_file`], `.vtt` to
/// [`write_vtt_file`], `.ass` to [`write_ass_file`], and `.txt` to
/// [`write_txt_file`]. The extension is resolved through
/// [`caption_format_from_extension`] and the write itself through
/// [`write_cues_file_with_format`], so the two spellings of a format
/// cannot drift apart. Everything else about the write — creating
/// missing parent directories, cue selection/sorting and speaker
/// handling inherited from each builder, and failures naming `path` —
/// is exactly the delegated writer's; this dispatcher only picks it.
///
/// An unknown or missing extension is rejected without touching the
/// filesystem with exactly
/// `Err(format!("unsupported caption file extension: {}", ext))`, where
/// `ext` is the path's extension as written (see
/// `caption_file_extension`; empty when there is none, so a path with
/// no extension yields `"unsupported caption file extension: "`).
/// Choosing `path` (file dialogs) is an app follow-up; no panel state
/// is touched.
pub fn write_cues_file(path: &Path, cues: &[CaptionCueView]) -> Result<(), String> {
    let ext = caption_file_extension(path);
    match caption_format_from_extension(&ext) {
        Some(format) => write_cues_file_with_format(path, cues, format),
        None => Err(format!("unsupported caption file extension: {}", ext)),
    }
}

/// Write `cues` to `path` in the explicitly given `format`, delegating
/// to the matching per-format writer: [`CaptionFileFormat::Srt`] to
/// [`write_srt_file`], [`CaptionFileFormat::Vtt`] to
/// [`write_vtt_file`], [`CaptionFileFormat::Ass`] to
/// [`write_ass_file`], and [`CaptionFileFormat::Txt`] to
/// [`write_txt_file`]. Unlike [`write_cues_file`], the format comes
/// from `format`, not from `path`: the path's extension (known,
/// unknown, or missing) is ignored, so this never returns the
/// extension dispatcher's unsupported-extension error. Everything
/// else — creating missing parent directories, cue selection/sorting
/// and speaker handling inherited from each builder, and failures
/// naming `path` — is exactly the delegated writer's. Choosing `path`
/// (file dialogs) is an app follow-up; no panel state is touched.
pub fn write_cues_file_with_format(
    path: &Path,
    cues: &[CaptionCueView],
    format: CaptionFileFormat,
) -> Result<(), String> {
    match format {
        CaptionFileFormat::Srt => write_srt_file(path, cues),
        CaptionFileFormat::Vtt => write_vtt_file(path, cues),
        CaptionFileFormat::Ass => write_ass_file(path, cues),
        CaptionFileFormat::Txt => write_txt_file(path, cues),
    }
}

/// Load cues from `path`, dispatching on its extension
/// (case-insensitive): `.srt` delegates to [`cues_from_srt_file`],
/// `.vtt` to [`cues_from_vtt_file`], and `.ass` to
/// [`cues_from_ass_file`]. Everything else — read/parse failures naming
/// `path` and the per-format speaker caveats (SRT lossy, WebVTT voice
/// tags and the ASS `Speaker: ` prefix recovered) — is exactly the
/// delegated reader's; this dispatcher only picks it. No panel state
/// is touched.
///
/// There is deliberately **no `.txt` reader here**, mirroring the
/// absence of a `cues_from_txt_file` (see [`write_txt_file`]): TXT is
/// write-only because [`crate::transcript::build_txt`] emits
/// whole-second start times only (no end times), preserves multiline
/// cue text as untimestamped continuation lines, and writes speakers
/// as an ambiguous `Speaker: ` prefix — lossy and ambiguous to read
/// back without inventing end times and guessing cue boundaries and
/// speakers. A `.txt` path is therefore rejected (even though
/// [`write_cues_file`] accepts `.txt` for writing), on the same terms
/// as any other unknown or missing extension: exactly
/// `Err(format!("unsupported caption file extension: {}", ext))`
/// (empty `ext` when the path has none), before any file access. The
/// rationale above — not the error string — is where the lossy /
/// ambiguous write-only status of TXT is documented.
pub fn cues_from_file(path: &Path) -> Result<Vec<CaptionCueView>, String> {
    let ext = caption_file_extension(path);
    // No "txt" arm: TXT is write-only (lossy/ambiguous to read back —
    // see the docs above and `write_txt_file`), so it falls through to
    // the same unsupported-extension error as unknown extensions.
    match ext.to_ascii_lowercase().as_str() {
        "srt" => cues_from_srt_file(path),
        "vtt" => cues_from_vtt_file(path),
        "ass" => cues_from_ass_file(path),
        _ => Err(format!("unsupported caption file extension: {}", ext)),
    }
}

/// ASS `PlayResX`: the horizontal resolution all style coordinates
/// (font size, outline width, margins) are authored against. Fixed at
/// **1920** so the exported style is resolution-independent — players
/// scale `PlayResX`/`PlayResY` to the actual video size.
pub const ASS_PLAY_RES_X: u32 = 1920;

/// ASS `PlayResY`: the vertical resolution all style coordinates are
/// authored against. Fixed at **1080** (see [`ASS_PLAY_RES_X`]); paired
/// with it, [`ASS_FONT_SIZE`] (48) is ~4.4% of the frame height at the
/// authored resolution and scales proportionally in the player.
pub const ASS_PLAY_RES_Y: u32 = 1080;

/// Font size in the default ASS style: **48** at
/// [`ASS_PLAY_RES_X`]×[`ASS_PLAY_RES_Y`], for the scaling reason above.
/// This is `AssStyle::default()`'s value; [`AssStyle::sanitized`] clamps
/// sizes to `12..=200`.
pub const ASS_FONT_SIZE: u32 = 48;

/// Font name in the default ASS style (**Arial**); also the fallback
/// [`AssStyle::sanitized`] substitutes for a blank font name.
pub const ASS_DEFAULT_FONT_NAME: &str = "Arial";

/// Name of the default (panel) style [`build_ass_with_style`] always
/// emits first; unstyled cues reference it, as does every cue under an
/// explicit panel style (per-cue `CueStyle<N>` lines may follow it when
/// the panel style is this default — see [`build_ass_with_style`]).
pub const ASS_DEFAULT_STYLE_NAME: &str = "Default";

/// `Outline` (border width, in PlayRes units) of the default ASS style.
pub const ASS_OUTLINE_WIDTH: u32 = 2;

/// `Alignment` of the default ASS style, in the numpad layout:
/// **2 = bottom-center**.
pub const ASS_ALIGNMENT: u32 = 2;

/// Parameterized ASS style for [`build_ass_with_style`]: the fields of
/// the emitted `Default` `Style:` line (and the `PlayResX`/`PlayResY`
/// header) that T722 previously hard-coded.
///
/// `AssStyle::default()` is exactly the former fixed style — Arial at
/// [`ASS_FONT_SIZE`] (48), opaque white primary, [`ASS_OUTLINE_WIDTH`]
/// (2), [`ASS_ALIGNMENT`] (2, bottom-center), [`ASS_PLAY_RES_X`]×
/// [`ASS_PLAY_RES_Y`] (1920x1080) — so [`build_ass`], which delegates
/// with the default, is byte-identical to the pre-parameterization
/// output for unstyled cues (the golden test in this module locks
/// that; styled cues resolve per-cue under the default — see
/// [`build_ass_with_style`]). Construct a custom style with a struct
/// literal over `..AssStyle::default()`;
/// [`build_ass_with_style`] sanitizes it internally, and
/// [`Self::sanitized`] is available standalone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssStyle {
    /// `Fontname` field of the `Style:` line.
    pub font_name: String,
    /// `Fontsize` field, in PlayRes units (default [`ASS_FONT_SIZE`]).
    pub font_size: u32,
    /// `PrimaryColour` as `(red, green, blue)` bytes, rendered in ASS
    /// `&HAABBGGRR` byte order (see [`Self::primary_color_ass`]);
    /// default opaque white `(255, 255, 255)`.
    pub primary_color: (u8, u8, u8),
    /// `Outline` field (border width, in PlayRes units; default
    /// [`ASS_OUTLINE_WIDTH`]).
    pub outline_width: u8,
    /// `Alignment` field, in the numpad layout (default
    /// [`ASS_ALIGNMENT`], 2 = bottom-center).
    pub alignment: u8,
    /// `PlayResX` header value (default [`ASS_PLAY_RES_X`]).
    pub play_res_x: u32,
    /// `PlayResY` header value (default [`ASS_PLAY_RES_Y`]).
    pub play_res_y: u32,
}

impl Default for AssStyle {
    /// The former fixed T722 style, exactly: Arial, 48, opaque white,
    /// outline 2, alignment 2, 1920x1080.
    fn default() -> Self {
        Self {
            font_name: ASS_DEFAULT_FONT_NAME.to_string(),
            font_size: ASS_FONT_SIZE,
            primary_color: (255, 255, 255),
            outline_width: ASS_OUTLINE_WIDTH as u8,
            alignment: ASS_ALIGNMENT as u8,
            play_res_x: ASS_PLAY_RES_X,
            play_res_y: ASS_PLAY_RES_Y,
        }
    }
}

impl AssStyle {
    /// Copy with every field brought into its valid range. Pure and
    /// idempotent; `self` is not mutated.
    ///
    /// * `font_name`: trimmed, with whitespace runs collapsed to single
    ///   spaces and `,`/CR/LF neutralized to spaces (a comma or newline
    ///   would corrupt the comma-separated 23-field `Style:` line); a
    ///   blank result falls back to [`ASS_DEFAULT_FONT_NAME`] (Arial).
    /// * `font_size`: clamped to `12..=200`.
    /// * `alignment`: kept when in `1..=9` (numpad layout); any other
    ///   value (`0`, `10..=255`) falls back to `2` (bottom-center) —
    ///   deliberately *not* clamped to the nearest edge.
    /// * `outline_width`: clamped down to at most `16` (`0` = no
    ///   outline is valid and kept).
    /// * `play_res_x`: clamped to `320..=7680`; `play_res_y`: clamped
    ///   to `240..=4320`.
    /// * `primary_color`: already bytes, always valid, unchanged.
    pub fn sanitized(&self) -> Self {
        let font_name = self.font_name.trim().replace([',', '\r', '\n'], " ");
        let font_name = font_name.split_whitespace().collect::<Vec<_>>().join(" ");
        Self {
            font_name: if font_name.is_empty() {
                ASS_DEFAULT_FONT_NAME.to_string()
            } else {
                font_name
            },
            font_size: self.font_size.clamp(12, 200),
            primary_color: self.primary_color,
            outline_width: self.outline_width.min(16),
            alignment: if (1..=9).contains(&self.alignment) {
                self.alignment
            } else {
                2
            },
            play_res_x: self.play_res_x.clamp(320, 7680),
            play_res_y: self.play_res_y.clamp(240, 4320),
        }
    }

    /// `PrimaryColour` field for this style in ASS `&HAABBGGRR` form:
    /// opaque (`AA` = `00`), then blue, green, red as two-digit
    /// uppercase hex each — e.g. white `(255, 255, 255)` ->
    /// `&H00FFFFFF`, red `(255, 0, 0)` -> `&H000000FF`, blue
    /// `(0, 0, 255)` -> `&H00FF0000`. Pure.
    pub fn primary_color_ass(&self) -> String {
        format_ass_primary_color(self.primary_color)
    }
}

/// Format an `(red, green, blue)` byte triple as an opaque ASS colour
/// `&H00BBGGRR` (see [`AssStyle::primary_color_ass`]). Pure.
fn format_ass_primary_color((red, green, blue): (u8, u8, u8)) -> String {
    format!("&H00{blue:02X}{green:02X}{red:02X}")
}

/// ASS timestamp `H:MM:SS.cc` for `sec` (hours unpadded and allowed to
/// exceed 99, minutes/seconds/centiseconds zero-padded: ASS has
/// centisecond resolution, unlike the millisecond SRT/VTT formats).
/// Rounded to the nearest centisecond so carries land in the next unit
/// (59.999 -> `0:01:00.00`). Non-finite/negative input sanitizes to
/// zero (`0:00:00.00`), via `sanitize_sec`. Pure.
pub fn ass_timecode(sec: f64) -> String {
    let total_cs = (sanitize_sec(sec) * 100.0).round() as u64;
    let (h, m, s, cs) = (
        total_cs / 360_000,
        (total_cs / 6_000) % 60,
        (total_cs / 100) % 60,
        total_cs % 100,
    );
    format!("{h}:{m:02}:{s:02}.{cs:02}")
}

/// ASS Dialogue text escaping. Pure.
///
/// * `{`/`}` become `(`/`)`: in ASS a `{...}` run in cue text is an
///   override block (positioning/styling commands), and ASS has no
///   standard backslash escape for braces. Parentheses keep the
///   characters readable while making override injection impossible.
/// * Newlines become the ASS hard line-break `\N` (`\r\n`, `\n`, and a
///   lone `\r` all count). Unlike SRT/VTT (where a blank line would end
///   the cue block, hence `collapse_blank_lines`), a Dialogue is a
///   single physical line, so interior blank lines are preserved as
///   empty `\N` segments; only leading/trailing blank lines are dropped.
fn escape_ass_text(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let mut start = 0;
    while start < lines.len() && lines[start].trim().is_empty() {
        start += 1;
    }
    let mut end = lines.len();
    while end > start && lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    lines[start..end]
        .iter()
        .map(|line| line.replace('{', "(").replace('}', ")"))
        .collect::<Vec<_>>()
        .join(r"\N")
}

/// Speaker prefix for ASS cue text: trim padding, replace CR/LF with a
/// space each (the same single-line rule as the SRT builder, so a
/// newline in the name cannot break the one-line Dialogue), and apply
/// the same brace neutralization as `escape_ass_text`, since the
/// prefix lands in the Dialogue `Text` field. Pure.
fn sanitize_ass_speaker(speaker: &str) -> String {
    speaker
        .trim()
        .replace(['\r', '\n'], " ")
        .replace('{', "(")
        .replace('}', ")")
}

/// Build a SubStation Alpha (ASS) document from `cues` with the
/// default style (`AssStyle::default()`). Delegates to
/// [`build_ass_with_style`], so unstyled cues render byte-identical to
/// the former fixed-style T722 builder (styled cues now resolve per-cue
/// there — see its precedence rules). Pure; writes no files.
pub fn build_ass(cues: &[CaptionCueView]) -> String {
    build_ass_with_style(cues, &AssStyle::default())
}

/// Render one ASS `Style:` line (23 fields, Format order, trailing
/// newline) for `name` from `style`: font name/size/primary colour
/// (&HAABBGGRR), yellow secondary and black outline/back colours, no
/// bold/italic/underline/strikeout, 100% scale, no spacing/angle,
/// border style 1, the style's outline width, shadow 0, the style's
/// alignment, 10-unit margins, encoding 1. Byte-identical to the line
/// this builder formerly inlined for its single `Default` style. Pure.
fn ass_style_line(name: &str, style: &AssStyle) -> String {
    format!(
        "Style: {name},{},{},{},&H0000FFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,{},0,{},10,10,10,1\n",
        style.font_name,
        style.font_size,
        style.primary_color_ass(),
        style.outline_width,
        style.alignment,
    )
}

/// Build a SubStation Alpha (ASS) document from `cues` with `style`,
/// with valid `[Script Info]` / `[V4+ Styles]` / `[Events]` sections.
/// `style` is sanitized internally ([`AssStyle::sanitized`]), so any
/// raw value yields a valid document.
///
/// * `[Script Info]`: `Title: Captions`, `ScriptType: v4.00+`, and
///   `PlayResX`/`PlayResY` from the (sanitized) style — coordinates
///   are authored at that resolution and players scale them to the
///   video.
/// * `[V4+ Styles]`: a `Default` style whose Fontname, Fontsize,
///   PrimaryColour, Outline and Alignment fields come from the style
///   (primary colour in ASS `&HAABBGGRR` order, see
///   [`AssStyle::primary_color_ass`]); yellow secondary and black
///   outline/back colours, no bold/italic/underline/strikeout, 100%
///   scale, no spacing/angle, border style 1, shadow 0 and 10-unit
///   margins are fixed. The `Style:` line keeps the exact Format
///   field order and count (23 fields) of the fixed builder, with the
///   style values substituted. Extra per-cue `Style:` lines may follow
///   (see the precedence bullet below); `Default` is always first and
///   unchanged in shape.
/// * Style precedence (T2988; audit G2 — chosen presets/per-cue styles
///   formerly never reached burn-in): detection is on the *sanitized*
///   panel style, `style.sanitized() == AssStyle::default()` (Arial 48,
///   opaque white, outline 2, alignment 2, 1920x1080 — so a raw style
///   that merely sanitizes to the default still counts as untouched,
///   while any real deviation, including a font-size-only panel drag,
///   counts as explicit). **Explicit (non-default) panel style wins
///   wholly**: per-cue styles are ignored and the output is
///   byte-identical to the pre-T2988 builder (single `Default`). When
///   the panel style is the default, each selectable cue's carried
///   `CaptionCueView::style` is mapped with
///   `crate::export::ass_style_from_subtitle` (font family/size, text
///   colour, stroke width → outline and position → alignment; the
///   model fields with no `AssStyle` counterpart keep this builder's
///   fixed values, and model font size is taken at face value in
///   PlayRes units with no points scaling — web-sized cues such as the
///   22–32pt presets therefore render at that size on the 1920x1080
///   PlayRes, see `ass_style_from_subtitle`'s docs). Each *distinct*
///   mapped style that differs from the default gets one extra
///   `Style: CueStyle<N>,…` line, numbered from 1 in first-appearance
///   order over the sorted selectable cues, and that cue's `Dialogue:`
///   Style field names it instead of `Default`; unstyled cues (and
///   cues whose mapped style equals the default) stay on `Default`,
///   so a fully unstyled slice is byte-identical to before. Web has
///   no panel ASS style to override with: its export path
///   `drawCaption` (`caption-layout.ts:215-225`) draws every cue from
///   its own `subtitle.style ?? {}` (per-cue font size at `:218`,
///   colour at `:225`, position via `layoutCaption` at `:102,144`),
///   which is exactly the untouched-panel behaviour above; the
///   explicit-panel-wins rule is the native-only guard for a style the
///   user deliberately set in this panel (the font-size drag / Copy
///   ASS style), so it is never silently overridden per cue.
/// * `[Events]`: one `Dialogue:` line per selectable cue,
///   `Dialogue: 0,<start>,<end>,Default,,0,0,0,,<text>` (or the cue's
///   `CueStyle<N>` name under the precedence rule above), timestamps via
///   [`ass_timecode`]. The speaker goes in the `Text` field as a
///   `Speaker: ` prefix (sanitized via `sanitize_ass_speaker`) rather
///   than the `Name` field, mirroring SRT; the `Name` field is left
///   empty. Commas need no escaping anywhere in the body: `Text` is
///   the tenth Dialogue field, so everything after the ninth comma is
///   text. Newlines become `\N` and braces are parenthesized — see
///   `escape_ass_text`.
///
/// Cue selection and ordering mirror [`build_srt`] exactly (both go
/// through `exportable_cues`): blank-text cues and cues whose
/// sanitized end is not strictly after their sanitized start are
/// skipped, and the rest are sorted by start, then end — with one
/// burn-in-only addition: hidden cues (`cue.hidden`, from
/// `model::Subtitle::hidden`) are skipped here, mirroring web's
/// `burnedInSubtitles` (`caption-export.ts:66`), so a hidden
/// translated/other track is never drawn into the picture. The SRT/VTT
/// builders do not apply this filter. With no selectable cues the
/// result is the bare document (headers and an empty `[Events]`
/// section) with a trailing newline. Pure; writes no files (the caller
/// saves the returned UTF-8 string, e.g. as `.ass`).
pub fn build_ass_with_style(cues: &[CaptionCueView], style: &AssStyle) -> String {
    let style = style.sanitized();
    // Selectable cues first: per-cue style lines (numbered in
    // first-appearance order over this sorted order) must be emitted
    // in [V4+ Styles], before any Dialogue references them.
    let visible: Vec<&CaptionCueView> = exportable_cues(cues)
        .into_iter()
        .filter(|cue| !cue.hidden)
        .collect();
    // Style resolution (see the precedence bullet in the docs above):
    // only an untouched (sanitized-default) panel style defers to the
    // per-cue styles; an explicit panel style keeps the legacy
    // single-`Default` output byte-identical.
    let panel_is_default = style == AssStyle::default();
    let mut cue_styles: Vec<(AssStyle, String)> = Vec::new();
    let mut dialogue_styles: Vec<String> = Vec::with_capacity(visible.len());
    for cue in &visible {
        let mapped = if panel_is_default {
            cue.style
                .as_ref()
                .map(crate::export::ass_style_from_subtitle)
        } else {
            None
        };
        match mapped {
            // A styled cue mapping to the panel default needs no extra
            // line: it renders on `Default` like an unstyled cue.
            Some(mapped) if mapped != style => {
                if let Some((_, name)) = cue_styles.iter().find(|(known, _)| *known == mapped) {
                    dialogue_styles.push(name.clone());
                } else {
                    let name = format!("CueStyle{}", cue_styles.len() + 1);
                    cue_styles.push((mapped, name.clone()));
                    dialogue_styles.push(name);
                }
            }
            _ => dialogue_styles.push(ASS_DEFAULT_STYLE_NAME.to_string()),
        }
    }
    let mut out = String::new();
    out.push_str("[Script Info]\n");
    out.push_str("Title: Captions\n");
    out.push_str("ScriptType: v4.00+\n");
    out.push_str(&format!("PlayResX: {}\n", style.play_res_x));
    out.push_str(&format!("PlayResY: {}\n", style.play_res_y));
    out.push_str("\n[V4+ Styles]\n");
    out.push_str(
        "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
         OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, \
         ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, \
         Alignment, MarginL, MarginR, MarginV, Encoding\n",
    );
    // Style fields, in Format order (23 fields): the style name, font
    // name/size/primary colour (&HAABBGGRR), yellow secondary, black
    // outline/back, no bold/italic/underline/strikeout, 100% scale, no
    // spacing/angle, border style 1 (outline + shadow), the style's
    // outline width, shadow 0, the style's alignment, 10-unit margins,
    // encoding 1 (see `ass_style_line`). `Default` (the panel style)
    // is always first; per-cue styles follow in first-appearance order.
    out.push_str(&ass_style_line(ASS_DEFAULT_STYLE_NAME, &style));
    for (mapped, name) in &cue_styles {
        out.push_str(&ass_style_line(name, mapped));
    }
    out.push_str("\n[Events]\n");
    out.push_str(
        "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
    );
    for (cue, style_name) in visible.iter().zip(dialogue_styles.iter()) {
        let body = escape_ass_text(&cue.text);
        let body = match &cue.speaker {
            Some(speaker) if !speaker.trim().is_empty() => {
                format!("{}: {body}", sanitize_ass_speaker(speaker))
            }
            _ => body,
        };
        out.push_str(&format!(
            "Dialogue: 0,{},{},{style_name},,0,0,0,,{body}\n",
            ass_timecode(cue.start_sec),
            ass_timecode(cue.end_sec),
        ));
    }
    out
}

/// Build an ASS document from one caption track with the default
/// style (T3011): [`build_ass_with_style_for_caption_track`] under
/// [`AssStyle::default()`]. Pure; writes no files.
pub fn build_ass_for_caption_track(
    cues: &[CaptionCueView],
    caption_track_id: Option<&str>,
) -> String {
    build_ass_with_style_for_caption_track(cues, &AssStyle::default(), caption_track_id)
}

/// Build a SubStation Alpha document from one caption track (T3011,
/// the burn-in derivation): [`build_ass_with_style`] over
/// [`pick_caption_track`]'s selection, so style precedence, per-cue
/// `CueStyle<N>` numbering (in first-appearance order over the picked
/// subset) and the hidden-cue skip all behave exactly as the legacy
/// builder — track picking runs first, hidden skipping second, so a
/// hidden cue on the picked track still never burns in.
/// `None`/`Some("")` keeps every cue and is byte-identical to
/// [`build_ass_with_style`]. Pure; writes no files (the caller saves
/// the returned string, e.g. as the burn-in sidecar).
pub fn build_ass_with_style_for_caption_track(
    cues: &[CaptionCueView],
    style: &AssStyle,
    caption_track_id: Option<&str>,
) -> String {
    build_ass_with_style(&pick_caption_track_cloned(cues, caption_track_id), style)
}

// ---------------------------------------------------------------------------
// ASS import: pure parse_ass (mirrors build_ass / build_ass_with_style)
// ---------------------------------------------------------------------------

/// Parse one ASS timestamp token `H:MM:SS.cc` into seconds — the exact
/// shape [`ass_timecode`] emits: hours with any number of digits,
/// minutes/seconds exactly two digits and below 60, and centiseconds
/// exactly two digits (ASS has centisecond, not millisecond,
/// resolution). Pure.
fn parse_ass_timestamp(token: &str) -> Result<f64, String> {
    let token = token.trim();
    let (main, centis) = token
        .split_once('.')
        .ok_or_else(|| format!("timestamp {token:?} must be H:MM:SS.cc"))?;
    if centis.len() != 2 || !centis.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!(
            "timestamp {token:?} centiseconds part {centis:?} must be exactly two digits"
        ));
    }
    let centis_part = centis.parse::<u64>().map_err(|_| {
        format!("timestamp {token:?} centiseconds part {centis:?} is out of range")
    })?;
    let parts: Vec<&str> = main.split(':').collect();
    if parts.len() != 3 {
        return Err(format!("timestamp {token:?} must be H:MM:SS.cc"));
    }
    let (hours_part, minutes_part, seconds_part) = (parts[0], parts[1], parts[2]);
    if minutes_part.len() != 2 || seconds_part.len() != 2 {
        return Err(format!(
            "timestamp {token:?} minutes and seconds parts must be two digits"
        ));
    }
    let hours = parse_timestamp_component(hours_part, token, "hours")?;
    let minutes = parse_timestamp_component(minutes_part, token, "minutes")?;
    let seconds = parse_timestamp_component(seconds_part, token, "seconds")?;
    if minutes >= 60 || seconds >= 60 {
        return Err(format!(
            "timestamp {token:?} minutes and seconds must be below 60"
        ));
    }
    Ok(hours as f64 * 3600.0
        + minutes as f64 * 60.0
        + seconds as f64
        + centis_part as f64 / 100.0)
}

/// Remove well-formed ASS override blocks `{\...}` (a `{`, a backslash,
/// then everything up to and including the first `}`) from `text` — the
/// same pass as `caption_qc_visible_rows`. A `{` that opens no such
/// block (no backslash, or no later `}`) is left as literal text.
/// [`build_ass_with_style`] emits no override blocks (its braces are
/// parenthesized instead, so they survive this strip as parentheses);
/// this handles files from other ASS writers. Pure.
fn strip_ass_override_tags(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut stripped: Vec<char> = Vec::with_capacity(chars.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '{' && chars.get(i + 1) == Some(&'\\') {
            if let Some(rel) = chars[i + 2..].iter().position(|&c| c == '}') {
                i = i + 2 + rel + 1;
                continue;
            }
        }
        stripped.push(chars[i]);
        i += 1;
    }
    stripped.iter().collect()
}

/// Split off the `Speaker: ` prefix [`build_ass_with_style`] writes into
/// the Dialogue `Text` field, returning `(speaker, body)`. The builder
/// emits the prefix only for a non-blank speaker (trimmed, single-line),
/// so recovery takes the text up to the first `: ` as the speaker when
/// it is a single non-blank line and a non-blank body follows; otherwise
/// the text is returned whole with `speaker: None`. This is inherently
/// ambiguous for source text that merely begins `Word: ` — such text is
/// read back as a speaker, which is exactly the builder's own encoding.
/// Pure.
fn split_ass_speaker_prefix(text: &str) -> (Option<String>, String) {
    if let Some(pos) = text.find(": ") {
        let candidate = text[..pos].trim();
        let body = &text[pos + 2..];
        if !candidate.is_empty() && !candidate.contains('\n') && !body.trim().is_empty() {
            return (Some(candidate.to_string()), body.to_string());
        }
    }
    (None, text.to_string())
}

/// Parse a SubStation Alpha (ASS) document into cues, mirroring the
/// output shape of [`build_ass`] / [`build_ass_with_style`]. Pure: reads
/// no files and touches no panel state (see the module docs on
/// `changed`).
///
/// * The `[Events]` section is required (recognized case-insensitively);
///   its absence — including empty input — is an `Err`. Everything
///   outside `[Events]` (including the `[V4+ Styles]` `Format:` line),
///   `;` comment lines, and `Comment:` events inside it are ignored.
/// * Dialogue fields are mapped by **name** from the `[Events]`
///   `Format:` line (names trimmed and matched case-insensitively), not
///   by fixed indices, so a reordered Format parses correctly.
///   `Start`, `End`, and `Text` are required; a Format missing one is an
///   `Err` naming the Format line. With no Format line in `[Events]`,
///   the standard order `build_ass` emits (Layer, Start, End, Style,
///   Name, MarginL, MarginR, MarginV, Effect, Text) is assumed.
/// * Commas in `Text` survive: the fields before `Text` are split off
///   first and the fields after it (when Text is not last) are carved
///   from the end of the line, so the remainder rejoined with its commas
///   is the text — with the builder's Text-last order that is simply
///   splitting into `n_fields - 1` fields plus the text remainder. A
///   `Dialogue:` line with fewer commas than the Format needs is an
///   `Err` naming its line.
/// * Timestamps are `H:MM:SS.cc` (see `parse_ass_timestamp`); a
///   malformed Start/End token is an `Err` naming the 1-based line
///   number in the file and the token.
/// * `\N` in text becomes a newline; well-formed `{\...}` override
///   blocks are stripped (see `strip_ass_override_tags` — `build_ass`
///   emits none, parenthesizing braces instead, so builder braces come
///   back as parentheses).
/// * Speaker, in precedence order: a non-blank structural `Speaker`
///   Format field when the Format includes one; otherwise the
///   `Speaker: ` prefix recovery in `split_ass_speaker_prefix`,
///   mirroring the builder, which writes no speaker field at all (its
///   Format has no `Speaker` field and its `Name` field is left empty —
///   the sanitized speaker is prefixed onto the Text). When neither is
///   present, `speaker` is `None`.
/// * Cues whose sanitized end is at/before their start, or whose text is
///   blank, are dropped (the `exportable_cues` rule). File order is
///   preserved; no sorting is done.
pub fn parse_ass(text: &str) -> Result<Vec<CaptionCueView>, String> {
    let normalized = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut in_events = false;
    let mut events_found = false;
    let mut format_fields: Option<Vec<String>> = None;
    let mut format_line_no: Option<usize> = None;
    let mut dialogues: Vec<(usize, String)> = Vec::new();

    for (index, line) in normalized.lines().enumerate() {
        let line_no = index + 1;
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let section = trimmed[1..trimmed.len() - 1].trim();
            in_events = section.eq_ignore_ascii_case("events");
            if in_events {
                events_found = true;
            }
            continue;
        }
        if !in_events || trimmed.is_empty() || trimmed.starts_with(';') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("format") {
            // The first Format line in [Events] wins.
            if format_fields.is_none() {
                format_fields = Some(
                    value
                        .split(',')
                        .map(|field| field.trim().to_ascii_lowercase())
                        .collect(),
                );
                format_line_no = Some(line_no);
            }
        } else if key.trim().eq_ignore_ascii_case("dialogue") {
            let content = value
                .strip_prefix(' ')
                .or_else(|| value.strip_prefix('\t'))
                .unwrap_or(value);
            dialogues.push((line_no, content.to_string()));
        }
        // `Comment:` events and any other [Events] lines are ignored.
    }

    if !events_found {
        return Err("ASS: missing [Events] section".to_string());
    }

    // No Format line: assume the standard order build_ass emits.
    let default_fields: Vec<String> = [
        "layer", "start", "end", "style", "name", "marginl", "marginr", "marginv", "effect",
        "text",
    ]
    .iter()
    .map(|field| field.to_string())
    .collect();
    let fields = format_fields.unwrap_or(default_fields);
    let start_idx = fields.iter().position(|field| field == "start");
    let end_idx = fields.iter().position(|field| field == "end");
    let text_idx = fields.iter().position(|field| field == "text");
    let speaker_idx = fields.iter().position(|field| field == "speaker");
    let mut missing: Vec<&str> = Vec::new();
    if start_idx.is_none() {
        missing.push("Start");
    }
    if end_idx.is_none() {
        missing.push("End");
    }
    if text_idx.is_none() {
        missing.push("Text");
    }
    if !missing.is_empty() {
        let names = missing.join(", ");
        return Err(match format_line_no {
            Some(line_no) => {
                format!("ASS line {line_no}: [Events] Format is missing required {names} field(s)")
            }
            None => format!("ASS: [Events] Format is missing required {names} field(s)"),
        });
    }
    let (start_idx, end_idx, text_idx) = (
        start_idx.unwrap(),
        end_idx.unwrap(),
        text_idx.unwrap(),
    );
    let n_fields = fields.len();

    let mut cues: Vec<CaptionCueView> = Vec::new();
    for (line_no, content) in &dialogues {
        let field_count_err = || {
            format!(
                "ASS line {line_no}: Dialogue has fewer fields than the {n_fields}-field Format"
            )
        };
        // Fields before Text split off the front; fields after Text are
        // carved from the end, so commas inside Text are rejoined into
        // the Text value (with Text last, the remainder after the first
        // n_fields - 1 commas is the text, verbatim).
        let mut values: Vec<String> = vec![String::new(); n_fields];
        let mut rest: &str = content.as_str();
        for idx in 0..text_idx {
            let Some(pos) = rest.find(',') else {
                return Err(field_count_err());
            };
            values[idx] = rest[..pos].to_string();
            rest = &rest[pos + 1..];
        }
        let after_count = n_fields - text_idx - 1;
        let mut trailing: Vec<String> = Vec::with_capacity(after_count);
        let mut text_part = rest;
        for _ in 0..after_count {
            let Some(pos) = text_part.rfind(',') else {
                return Err(field_count_err());
            };
            trailing.push(text_part[pos + 1..].to_string());
            text_part = &text_part[..pos];
        }
        trailing.reverse();
        values[text_idx] = text_part.to_string();
        for (offset, value) in trailing.into_iter().enumerate() {
            values[text_idx + 1 + offset] = value;
        }

        let start_sec = parse_ass_timestamp(&values[start_idx])
            .map_err(|error| format!("ASS line {line_no}: {error}"))?;
        let end_sec = parse_ass_timestamp(&values[end_idx])
            .map_err(|error| format!("ASS line {line_no}: {error}"))?;
        let raw_text = strip_ass_override_tags(&values[text_idx]).replace(r"\N", "\n");
        let (speaker, text) = match speaker_idx {
            Some(idx) if !values[idx].trim().is_empty() => {
                (Some(values[idx].trim().to_string()), raw_text)
            }
            _ => split_ass_speaker_prefix(&raw_text),
        };
        if let Some(cue) = imported_cue(start_sec, end_sec, text, speaker) {
            cues.push(cue);
        }
    }
    Ok(cues)
}

// ---------------------------------------------------------------------------
// Pure CEA-608 SEI payload builders (ATSC A/53 cc_data, web parity)
// ---------------------------------------------------------------------------

/// One CEA-608 field-1 (CC1) byte pair: the two bytes sent with one
/// video frame, each already carrying its odd-parity bit as produced
/// by an SCC encoder. Mirrors web `Cc608Pair`
/// (`packages/core/src/captions/cea608-sei.ts:20`). Pure type alias.
pub type Cc608Pair = (u8, u8);

/// Maximum byte pairs one `cc_data` payload can carry: the count
/// rides in the 5-bit `cc_count` field (`0x40 | count`), so 31 is
/// the ceiling. Mirrors web's guard in `buildCcDataPayload`
/// (`cea608-sei.ts:80`, "cc_data carries 1 to 31 byte pairs").
pub const CEA608_SEI_MAX_PAIRS: usize = 31;

/// Build the ATSC A/53 `cc_data()` payload (the bytes inside the
/// T.35 wrapper) for `pairs`, mirroring web `buildCcDataPayload`
/// (`cea608-sei.ts:79-100`) byte for byte:
///
/// `B5 00 31 'G' 'A' '9' '4' 03 (0x40 | count) FF`, then per pair
/// `FC a b` (marker bits + cc_valid + cc_type 0 = NTSC line 21,
/// field 1; the pair bytes are copied verbatim, parity included),
/// then a trailing `FF` marker byte. The result is
/// `11 + 3 * pairs.len()` bytes.
///
/// * Input is byte pairs, not a [`CaptionCueView`]: web derives the
///   pairs from cue text through its SCC encoder and schedules one
///   pair per frame (`sccToFrameSchedule`, `cea608-sei.ts:39-76`);
///   native now does the same via [`caption_frame_schedule`], and —
///   like web — this builder takes the resulting pairs directly.
///   Callers embedding into video send one pair per frame as its own
///   payload (see [`build_cea608_sei_nal`]).
/// * Invalid counts (0 pairs, or more than [`CEA608_SEI_MAX_PAIRS`])
///   yield an empty vec: web throws `"cc_data carries 1 to 31 byte
///   pairs."` (`cea608-sei.ts:80`); this module's pure builders
///   return empty instead of panicking — callers must chunk longer
///   pair runs into payloads of at most 31 pairs. Pure; writes no
///   files.
pub fn build_sei_caption_payload(pairs: &[Cc608Pair]) -> Vec<u8> {
    if pairs.is_empty() || pairs.len() > CEA608_SEI_MAX_PAIRS {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(11 + pairs.len() * 3);
    // itu_t_t35_country_code 0xB5 (United States), provider_code
    // 0x00 0x31 (ATSC), 'G' 'A' '9' '4', user_data_type_code 0x03
    // (cc_data) — the T.35 header web writes at cea608-sei.ts:83-90.
    out.extend_from_slice(&[0xb5, 0x00, 0x31, 0x47, 0x41, 0x39, 0x34, 0x03]);
    out.push(0x40 | pairs.len() as u8); // process_cc_data_flag + cc_count
    out.push(0xff); // em_data
    for &(a, b) in pairs {
        out.push(0xfc); // marker bits + cc_valid + cc_type 0 (field 1)
        out.push(a);
        out.push(b);
    }
    out.push(0xff); // marker_bits
    out
}

/// The ATSC A/53 `cc_data()` payload for `pairs` under web's name
/// (`buildCcDataPayload`, `cea608-sei.ts:79`). Delegates to
/// [`build_sei_caption_payload`] unchanged. Pure.
pub fn build_cc_data_payload(pairs: &[Cc608Pair]) -> Vec<u8> {
    build_sei_caption_payload(pairs)
}

/// Lowercase hex (two chars per byte, no separators) of the
/// [`build_sei_caption_payload`] bytes for `pairs` — e.g. the web
/// golden pair `[(0x94, 0x2c), (0xc8, 0xc5)]` renders as
/// `"b50031474139340342fffc942cfcc8c5ff"`. Web has no payload-hex
/// helper (its `hex4` in `scc.ts` formats single SCC words); this
/// is the native convenience over the same payload bytes, not a
/// second wire format. Empty for invalid pair counts, exactly like
/// the payload builder. Pure.
pub fn sei_payload_hex(pairs: &[Cc608Pair]) -> String {
    let payload = build_sei_caption_payload(pairs);
    let mut hex = String::with_capacity(payload.len() * 2);
    for byte in payload {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// RBSP -> NAL payload: insert an emulation-prevention `0x03` after
/// two consecutive zero bytes when the next byte is `<= 0x03`, so no
/// start code can appear inside the NAL. Port of web `escapeRbsp`
/// (`cea608-sei.ts:103-115`). Pure.
fn escape_rbsp(rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len());
    let mut zeros = 0usize;
    for &byte in rbsp {
        if zeros >= 2 && byte <= 3 {
            out.push(0x03);
            zeros = 0;
        }
        out.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    out
}

/// Build one complete SEI NAL unit (header `0x06`, no length prefix
/// or start code) carrying the [`build_sei_caption_payload`] for
/// `pairs`, mirroring web `buildCea608SeiNal` (`cea608-sei.ts:118-128`):
/// payloadType `0x04` (`user_data_registered_itu_t_t35`), the
/// payloadSize in the 255-run encoding (a `0xFF` byte per full 255,
/// then the remainder — unreachable for valid payloads here, whose
/// 14..=104 byte sizes fit one byte, but kept for web parity), the
/// payload, `0x80` rbsp_trailing_bits, and emulation-prevention
/// escaping via `escape_rbsp`.
///
/// Invalid pair counts yield an empty vec (see
/// [`build_sei_caption_payload`]). Inserting the NAL before the
/// first VCL NAL of an AVCC sample is a separate step —
/// [`insert_sei_into_avcc_sample`] /
/// [`insert_sei_into_avcc_sample_with_length_size`] (web's
/// `insertSeiIntoAvccSample`); the file-level embed pass remains
/// the integrator's muxing step. Pure; writes no files.
pub fn build_cea608_sei_nal(pairs: &[Cc608Pair]) -> Vec<u8> {
    let payload = build_sei_caption_payload(pairs);
    if payload.is_empty() {
        return Vec::new();
    }
    let mut rbsp = Vec::with_capacity(payload.len() + 3);
    rbsp.push(0x04); // payloadType: user_data_registered_itu_t_t35
    let mut size = payload.len();
    while size >= 255 {
        rbsp.push(0xff);
        size -= 255;
    }
    rbsp.push(size as u8);
    rbsp.extend_from_slice(&payload);
    rbsp.push(0x80); // rbsp_trailing_bits
    let mut nal = Vec::with_capacity(rbsp.len() + 1);
    nal.push(0x06); // SEI NAL unit header (forbidden_zero_bit 0, nal_ref_idc 0, type 6)
    nal.extend_from_slice(&escape_rbsp(&rbsp));
    nal
}

// ---------------------------------------------------------------------------
// Insert a SEI NAL into an AVCC sample (web parity)
// ---------------------------------------------------------------------------

/// Big-endian length prefix of `length_size` bytes at `at`, accumulated
/// exactly as web does (`length = length * 256 + sample[at + i]`,
/// `cea608-sei.ts:136` / `:175`). Callers guarantee `length_size` in
/// `1..=4` and `at + length_size <= sample.len()`, so the indexing
/// here cannot panic.
fn avcc_length_at(sample: &[u8], at: usize, length_size: usize) -> usize {
    let mut length = 0usize;
    for i in 0..length_size {
        length = length * 256 + sample[at + i] as usize;
    }
    length
}

/// True when `sample` already carries an A/53 cc_data SEI, mirroring
/// web `hasA53Sei` (`cea608-sei.ts:145-162`): walk the length-prefixed
/// NALs (stopping at a zero/overrunning length, exactly as web), and
/// inside each type-6 (SEI) NAL raw-scan for the T.35 signature
/// `B5 00 31 'G' 'A' '9' '4'` starting after the NAL header. Web's scan
/// bound is kept bug-for-bug: `i + 7 < nal_end`, so a signature ending
/// on the very last NAL byte is *not* detected (and emulation
/// prevention is not decoded — the raw bytes are scanned). Callers
/// guarantee `length_size` in `1..=4`. Private: only the insert below
/// needs it. Pure.
fn has_a53_sei(sample: &[u8], length_size: usize) -> bool {
    // itu_t_t35_country_code (US), provider_code (ATSC), 'G' 'A' '9' '4'.
    const A53_SIGNATURE: [u8; 7] = [0xb5, 0x00, 0x31, 0x47, 0x41, 0x39, 0x34];
    let mut at = 0usize;
    // Web: `while (at + lengthSize < sample.length)` — at least one NAL
    // payload byte must remain after the prefix. `at <= sample.len()`
    // is an invariant here, so the subtraction form cannot underflow.
    while sample.len() - at > length_size {
        let length = avcc_length_at(sample, at, length_size);
        let nal_start = at + length_size;
        // Web breaks before looking at the NAL type when the length is
        // zero or runs past the end of the sample (`cea608-sei.ts:152`).
        let nal_end = match nal_start.checked_add(length) {
            Some(end) if length > 0 && end <= sample.len() => end,
            _ => break,
        };
        if sample[nal_start] & 0x1f == 6 {
            let scan_end = nal_end.saturating_sub(7);
            let mut i = nal_start + 1;
            while i < scan_end {
                if sample[i..i + 7] == A53_SIGNATURE {
                    return true;
                }
                i += 1;
            }
        }
        at = nal_end;
    }
    false
}

/// Insert `sei_nal` (a complete SEI NAL unit *without* a length
/// prefix, e.g. from [`build_cea608_sei_nal`]) into an AVCC sample
/// whose NALs carry `length_size`-byte big-endian length prefixes,
/// mirroring web `insertSeiIntoAvccSample`
/// (`packages/core/src/captions/cea608-sei.ts:169-196`):
///
/// * **Position:** directly before the first VCL NAL unit
///   (`nal_unit_type` 1..=5, web `:179`), i.e. after any access unit
///   delimiter (9), SPS (7), PPS (8) or earlier SEI (6), as the
///   standard requires for an SEI of the primary picture (web
///   `:164-167`). The inserted bytes are
///   `sample[..insert_at] ++ BE(length_size, sei_nal.len()) ++
///   sei_nal ++ sample[insert_at..]`, so the output is
///   `sample.len() + length_size + sei_nal.len()` bytes.
/// * **Return mapping (the `Option` adaptation):** `Some(out)` iff
///   the SEI was inserted. `None` exactly where web returns the
///   sample *unchanged* (`:170`, `:185`): the sample already carries
///   an A/53 cc_data SEI anywhere (`has_a53_sei`, web `:145-162` —
///   checked before the insertion scan, so even an A53 SEI *after*
///   the first slice suppresses insertion), or no VCL NAL is reached
///   because the scan ends or breaks first. Callers treat `None`
///   like web's file-level embed treating `next === old` as "skip
///   this sample" (`export/caption-sei-embed.ts:271-272`).
/// * **Malformed samples:** the scan breaks (=> `None`, no output)
///   on a truncated length header (fewer than `length_size + 1`
///   bytes remain, web's `while` condition `:173`), a zero NAL
///   length, or a claimed length running past the sample end
///   (`:177`) — all *before* the type check, so a VCL header whose
///   claimed length overruns the sample is not inserted before
///   either. Bytes after the first VCL are never examined (web
///   breaks at `:182`) and are copied verbatim, so trailing
///   malformation does not suppress an insertion.
/// * **Native guards (documented deviations where web would emit
///   corrupt bytes):** an empty `sei_nal` (e.g. the builders' output
///   for invalid pair counts) yields `None` instead of web's
///   zero-length NAL; `length_size` outside `1..=4` yields `None`
///   (the avcC `lengthSizeMinusOne` field is 2 bits, so web's
///   `avcLengthSize` at `cea608-sei.ts:198-205` only ever yields
///   1..=4); and an SEI longer than the prefix can represent yields
///   `None` instead of web's modulo-`256^length_size` truncation of
///   the length (`:189-191`).
///
/// Pure: `sample` and `sei_nal` are borrowed and untouched; writes
/// no files. The caller supplies `length_size` from the stream's
/// avcC (`caption-sei-embed.ts:184`).
pub fn insert_sei_into_avcc_sample_with_length_size(
    sample: &[u8],
    length_size: usize,
    sei_nal: &[u8],
) -> Option<Vec<u8>> {
    // Largest SEI length representable in `length_size` bytes.
    let max_sei_len = match length_size {
        1 => u8::MAX as usize,
        2 => u16::MAX as usize,
        3 => (1 << 24) - 1,
        4 => u32::MAX as usize,
        _ => return None,
    };
    if sei_nal.is_empty() || sei_nal.len() > max_sei_len {
        return None;
    }
    // Web returns the sample unchanged when it already carries an
    // A/53 SEI (`cea608-sei.ts:170`, `hasA53Sei` at `:145-162`).
    if has_a53_sei(sample, length_size) {
        return None;
    }
    let mut at = 0usize;
    let mut insert_at = None;
    // Web: `while (at + lengthSize < sample.length)` (`:173`); the
    // subtraction form is equivalent under `at <= sample.len()`.
    while sample.len() - at > length_size {
        let length = avcc_length_at(sample, at, length_size);
        let nal_start = at + length_size;
        // Web breaks on `length <= 0 || nalStart + length >
        // sample.length` BEFORE checking the NAL type (`:177-178`).
        let nal_end = match nal_start.checked_add(length) {
            Some(end) if length > 0 && end <= sample.len() => end,
            _ => break,
        };
        // First VCL NAL (types 1..=5, `:179`): insert at the start
        // of its length prefix (`:180-181`).
        if (1..=5).contains(&(sample[nal_start] & 0x1f)) {
            insert_at = Some(at);
            break;
        }
        at = nal_end;
    }
    // No VCL reached (or a guard broke the scan first): web returns
    // the sample unchanged (`:185`), native `None`.
    let insert_at = insert_at?;
    let total_len = sample
        .len()
        .checked_add(length_size)?
        .checked_add(sei_nal.len())?;
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&sample[..insert_at]);
    // Length prefix, written backwards exactly as web does
    // (`cea608-sei.ts:188-192`); the `max_sei_len` guard above means
    // nothing is truncated away here.
    let mut prefix = vec![0u8; length_size];
    let mut n = sei_nal.len();
    for i in (0..length_size).rev() {
        prefix[i] = (n & 0xff) as u8;
        n /= 256;
    }
    out.extend_from_slice(&prefix);
    out.extend_from_slice(sei_nal);
    out.extend_from_slice(&sample[insert_at..]);
    Some(out)
}

/// Insert `sei_nal` into `sample` assuming **4-byte** NAL length
/// prefixes — the common avcC shape and web `avcLengthSize`'s
/// fallback (`cea608-sei.ts:198-205`; the file-level embed passes
/// the avcC-derived size, usually 4, at
/// `caption-sei-embed.ts:184,271`). Thin delegate to
/// [`insert_sei_into_avcc_sample_with_length_size`] with
/// `length_size == 4`: same insertion point (directly before the
/// first VCL NAL) and same `Some` = inserted / `None` =
/// web-unchanged mapping (see that fn). Streams whose avcC declares
/// a 1-, 2- or 3-byte prefix must use the sized variant — this fn
/// would misparse them. Pure.
pub fn insert_sei_into_avcc_sample(sample: &[u8], sei_nal: &[u8]) -> Option<Vec<u8>> {
    insert_sei_into_avcc_sample_with_length_size(sample, 4, sei_nal)
}

// ---------------------------------------------------------------------------
// CEA-608 byte tables + parity (web cea608-tables.ts)
// ---------------------------------------------------------------------------

/// Basic-set bytes that are not ASCII: byte -> character. Port of web
/// `BASIC_OVERRIDES` (`cea608-tables.ts:21-24`) as a const slice of
/// `(byte, char)` pairs (web: `ReadonlyMap<number, string>`). The
/// ASCII symbols at these bytes (`*`, `\`, `^`, `_`, `` ` ``, `{`,
/// `|`, `}`, `~`) are reachable through the extended sets instead.
pub const CEA608_BASIC_OVERRIDES: &[(u8, char)] = &[
    (0x2a, 'á'),
    (0x5c, 'é'),
    (0x5e, 'í'),
    (0x5f, 'ó'),
    (0x60, 'ú'),
    (0x7b, 'ç'),
    (0x7c, '÷'),
    (0x7d, 'Ñ'),
    (0x7e, 'ñ'),
    (0x7f, '█'),
];

/// Special characters at bytes `0x11, 0x30..0x3F`, in index order.
/// Port of web `SPECIAL` (`cea608-tables.ts:27`); index 9 is the
/// transparent space, kept for index fidelity (the SCC encoder skips
/// it, exactly as web's `ENCODE` build skips `i === 9`).
pub const CEA608_SPECIAL_CHARS: [char; 16] = [
    '®', '°', '½', '¿', '™', '¢', '£', '♪', 'à', ' ', 'è', 'â', 'ê', 'î', 'ô', 'û',
];

/// Extended set 1 (`0x12, 0x20..0x3F`, Spanish/French/misc), in index
/// order. Port of web `EXTENDED_12` (`cea608-tables.ts:30-33`).
pub const CEA608_EXTENDED_12_CHARS: [char; 32] = [
    'Á', 'É', 'Ó', 'Ú', 'Ü', 'ü', '‘', '¡', '*', '’', '—', '©', '℠', '•', '“', '”', 'À', 'Â', 'Ç',
    'È', 'Ê', 'Ë', 'ë', 'Î', 'Ï', 'ï', 'Ô', 'Ù', 'ù', 'Û', '«', '»',
];

/// Extended set 2 (`0x13, 0x20..0x3F`, Portuguese/German), in index
/// order. Port of web `EXTENDED_13` (`cea608-tables.ts:34-37`).
pub const CEA608_EXTENDED_13_CHARS: [char; 32] = [
    'Ã', 'ã', 'Í', 'Ì', 'ì', 'Ò', 'ò', 'Õ', 'õ', '{', '}', '\\', '^', '_', '|', '~', 'Ä', 'ä', 'Ö',
    'ö', 'ß', '¥', '¤', '│', 'Å', 'å', 'Ø', 'ø', '┌', '┐', '└', '┘',
];

/// CEA-608 picture rows (`ROWS`, `cea608-tables.ts:39`).
pub const CEA608_ROWS: u32 = 15;

/// CEA-608 caption columns (`COLS`, `cea608-tables.ts:40`).
pub const CEA608_COLS: u32 = 32;

/// First PAC row for each PAC first byte (channel 1):
/// `(first_byte, first_row)`. Port of web `PAC_FIRST_ROW`
/// (`cea608-tables.ts:41`; the encoder below uses the fuller
/// row-by-row table web keeps in `scc.ts:181-185`).
pub const CEA608_PAC_FIRST_ROW: &[(u8, u8)] = &[
    (0x11, 1),
    (0x12, 3),
    (0x15, 5),
    (0x16, 7),
    (0x17, 9),
    (0x10, 11),
    (0x13, 12),
    (0x14, 14),
];

/// Add the odd-parity bit (bit 7) to a 7-bit CEA-608 byte exactly as
/// web `withOddParity` (`cea608-tables.ts:3-10`, re-exported from
/// `scc.ts`): the bit is set iff the 7-bit value has an even popcount.
pub fn with_odd_parity(byte: u8) -> u8 {
    let b = byte & 0x7f;
    let mut p = b;
    p ^= p >> 4;
    p ^= p >> 2;
    p ^= p >> 1;
    if p & 1 == 1 {
        b
    } else {
        b | 0x80
    }
}

/// True when `byte` carries odd parity, mirroring web
/// `hasOddParity` (`cea608-tables.ts:12-18`). Pure.
pub fn has_odd_parity(byte: u8) -> bool {
    let mut p = byte;
    p ^= p >> 4;
    p ^= p >> 2;
    p ^= p >> 1;
    p & 1 == 1
}

// ---------------------------------------------------------------------------
// Caption frame-rate / timecode helpers (web caption-timecode.ts)
// ---------------------------------------------------------------------------

/// NTSC colour frame rate `30000 / 1001` (`caption-timecode.ts:9`).
pub const NTSC_FPS: f64 = 30000.0 / 1001.0;

/// Resolved caption frame rate: real `fps`, timecode-base `nominal`,
/// and the `drop_frame` label mode. Port of web `CaptionFrameRate`
/// (`caption-timecode.ts:11-17`); fields keep the web names in
/// snake_case (`dropFrame` -> `drop_frame`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaptionFrameRate {
    pub fps: f64,
    pub nominal: u32,
    pub drop_frame: bool,
}

/// Resolve a frame rate into timecode parameters, mirroring web
/// `resolveCaptionFrameRate` (`caption-timecode.ts:20-30`):
///
/// * a non-finite or non-positive `fps` (web's `undefined`) falls
///   back to NTSC (`30000/1001`);
/// * rates above 30.5 are halved until they are not (50/59.94/60 fps
///   timelines use half rate, since broadcast caption timecode tops
///   out at a 30-frame base);
/// * a rate within 0.01 of NTSC snaps to the exact NTSC value and
///   defaults to drop-frame (`drop_frame.unwrap_or(true)`); every
///   other rate is non-drop. `nominal` is `fps.round()`.
pub fn resolve_caption_frame_rate(fps: f64, drop_frame: Option<bool>) -> CaptionFrameRate {
    let mut rate = if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        NTSC_FPS
    };
    while rate > 30.5 {
        rate /= 2.0;
    }
    let ntsc = (rate - NTSC_FPS).abs() < 0.01;
    CaptionFrameRate {
        fps: if ntsc { NTSC_FPS } else { rate },
        nominal: rate.round() as u32,
        drop_frame: if ntsc { drop_frame.unwrap_or(true) } else { false },
    }
}

/// Labels skipped per minute (except every tenth) by drop-frame:
/// 2 at 29.97, 4 at 59.94. Port of `dropLabelsPerMinute`
/// (`caption-timecode.ts:33`). Pure.
pub fn drop_labels_per_minute(rate: &CaptionFrameRate) -> u32 {
    if rate.nominal >= 60 {
        4
    } else {
        2
    }
}

/// `(hh, mm, ss, ff)` parts of a timecode such as `H:MM:SS<sep>FF`.
type TimecodeParts = (u32, u32, u32, u32);

/// Scan 1..=`max` ASCII digits starting at `start`, returning the
/// value and the index just past them (the caller then checks the
/// following byte, so over-long fields fail there, as the web regex
/// `^(\d{1,2}):(\d{2}):(\d{2})([:;.,])(\d{2})$` anchors require).
fn scan_timecode_digits(bytes: &[u8], start: usize, min: usize, max: usize) -> Option<(u32, usize)> {
    let mut value = 0u32;
    let mut i = start;
    let mut count = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() && count < max {
        value = value * 10 + (bytes[i] - b'0') as u32;
        i += 1;
        count += 1;
    }
    if count < min {
        None
    } else {
        Some((value, i))
    }
}

/// Scan a timecode *prefix* `H:MM:SS<sep>FF` (hour 1-2 digits, the
/// rest exactly 2, separator one of `: ; . ,`) at the start of `s`,
/// returning `((hh, mm, ss, ff), separator, byte index just past
/// the frame digits)`. ASCII digits only, like JS `\d`. Pure.
fn scan_timecode_prefix(s: &str) -> Option<(TimecodeParts, char, usize)> {
    let bytes = s.as_bytes();
    let (hh, i) = scan_timecode_digits(bytes, 0, 1, 2)?;
    if bytes.get(i) != Some(&b':') {
        return None;
    }
    let (mm, i) = scan_timecode_digits(bytes, i + 1, 2, 2)?;
    if bytes.get(i) != Some(&b':') {
        return None;
    }
    let (ss, i) = scan_timecode_digits(bytes, i + 1, 2, 2)?;
    let sep = *bytes.get(i)?;
    if !(sep == b':' || sep == b';' || sep == b'.' || sep == b',') {
        return None;
    }
    let (ff, i) = scan_timecode_digits(bytes, i + 1, 2, 2)?;
    Some(((hh, mm, ss, ff), sep as char, i))
}

/// Parse a whole (trimmed) timecode string: the prefix scan plus
/// end-of-string, mirroring the anchored web regex. Pure.
fn parse_timecode_exact(s: &str) -> Option<(TimecodeParts, char)> {
    let trimmed = s.trim();
    let (parts, sep, end) = scan_timecode_prefix(trimmed)?;
    if end != trimmed.len() {
        return None;
    }
    Some((parts, sep))
}

/// Convert `(hh, mm, ss, ff)` parts to a frame count at `rate`,
/// mirroring the range/drop checks and drop-frame subtraction of
/// web `timecodeToFrames` (`caption-timecode.ts:75-88`). Pure.
fn timecode_parts_to_frames(parts: TimecodeParts, rate: &CaptionFrameRate) -> Option<i64> {
    let (hh, mm, ss, ff) = parts;
    if mm > 59 || ss > 59 || ff >= rate.nominal {
        return None;
    }
    if is_dropped_label(mm, ss, ff, rate) {
        return None;
    }
    let base = rate.nominal as i64;
    let mut frames = ((hh as i64 * 60 + mm as i64) * 60 + ss as i64) * base + ff as i64;
    if rate.drop_frame {
        let total_minutes = hh as i64 * 60 + mm as i64;
        frames -=
            drop_labels_per_minute(rate) as i64 * (total_minutes - total_minutes / 10);
    }
    Some(frames)
}

/// Frame count -> `"HH:MM:SS:FF"` (`"HH:MM:SS;FF"` when drop-frame),
/// mirroring web `framesToTimecode` (`caption-timecode.ts:38-54`):
/// negative counts clamp to 0, and drop-frame adds back the skipped
/// labels (2 per minute, none in every tenth). Native guard: a
/// degenerate `nominal` of 0 (only from a sub-0.5 fps resolve, where
/// web divides by zero) uses base 30 instead of panicking. Pure.
pub fn frames_to_timecode(frames: i64, rate: &CaptionFrameRate) -> String {
    let mut f = frames.max(0);
    let base = if rate.nominal == 0 {
        30
    } else {
        rate.nominal as i64
    };
    if rate.drop_frame {
        let drop = drop_labels_per_minute(rate) as i64;
        let per10 = base * 600 - 9 * drop;
        let per_min = base * 60 - drop;
        let tens = f / per10;
        let rem = f % per10;
        f += 9 * drop * tens
            + if rem < drop {
                0
            } else {
                drop * ((rem - drop) / per_min)
            };
    }
    let ff = f % base;
    let ss = (f / base) % 60;
    let mm = (f / (base * 60)) % 60;
    let hh = f / (base * 3600);
    format!(
        "{hh:02}:{mm:02}:{ss:02}{}{ff:02}",
        if rate.drop_frame { ';' } else { ':' }
    )
}

/// True for a label drop-frame skips: frames 00-01 (00-03 at 59.94)
/// of second 0 in every minute but each tenth. Port of
/// `isDroppedLabel` (`caption-timecode.ts:57-59`). Pure.
pub fn is_dropped_label(mm: u32, ss: u32, ff: u32, rate: &CaptionFrameRate) -> bool {
    rate.drop_frame && ss == 0 && mm % 10 != 0 && ff < drop_labels_per_minute(rate)
}

/// Why a timecode label cannot be read at `rate`, or `None` when it
/// is valid. Port of `timecodeProblem`
/// (`caption-timecode.ts:62-70`); messages are verbatim (including
/// the untrimmed input) and the dropped-label check precedes the
/// range check, exactly as web. Pure.
pub fn timecode_problem(timecode: &str, rate: &CaptionFrameRate) -> Option<String> {
    let Some(((_, mm, ss, ff), _sep)) = parse_timecode_exact(timecode) else {
        return Some(format!("\"{timecode}\" is not a timecode."));
    };
    if is_dropped_label(mm, ss, ff, rate) {
        return Some(format!(
            "\"{timecode}\" is a dropped drop-frame label: frames 0-{} do not exist at the start of a minute that is not a multiple of ten.",
            drop_labels_per_minute(rate) - 1
        ));
    }
    if mm > 59 || ss > 59 || ff >= rate.nominal {
        return Some(format!(
            "\"{timecode}\" is out of range for {} fps.",
            rate.nominal
        ));
    }
    None
}

/// `"HH:MM:SS:FF"` / `"HH:MM:SS;FF"` -> frame count, or `None` when
/// malformed, out of range, or a dropped drop-frame label. Port of
/// `timecodeToFrames` (`caption-timecode.ts:75-88`). Pure.
pub fn timecode_to_frames(timecode: &str, rate: &CaptionFrameRate) -> Option<i64> {
    let (parts, _sep) = parse_timecode_exact(timecode)?;
    timecode_parts_to_frames(parts, rate)
}

/// Seconds -> frame count at `rate.fps`, using JS `Math.round`
/// semantics (`floor(x + 0.5)`, web `secondsToFrames`,
/// `caption-timecode.ts:90-91`) so half-frame ties match web even
/// for negative inputs. Native guard: non-finite seconds yield 0
/// (web propagates `NaN`). Pure.
pub fn seconds_to_frames(seconds: f64, rate: &CaptionFrameRate) -> i64 {
    if !seconds.is_finite() {
        return 0;
    }
    (seconds * rate.fps + 0.5).floor() as i64
}

/// Frame count -> seconds at `rate.fps` (web `framesToSeconds`,
/// `caption-timecode.ts:93`). Pure.
pub fn frames_to_seconds(frames: i64, rate: &CaptionFrameRate) -> f64 {
    frames as f64 / rate.fps
}

// ---------------------------------------------------------------------------
// SCC encoding options / issues (web scc.ts types)
// ---------------------------------------------------------------------------

/// Where captions sit vertically (`SccOptions.position`,
/// `scc.ts:62`): web `"top" | "bottom"`, default bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SccPosition {
    Top,
    #[default]
    Bottom,
}

impl SccPosition {
    /// Web string value (`"top"` / `"bottom"`).
    pub fn as_str(self) -> &'static str {
        match self {
            SccPosition::Top => "top",
            SccPosition::Bottom => "bottom",
        }
    }
}

/// Line alignment inside the safe area (`SccOptions.align`,
/// `scc.ts:64`): web `"center" | "left"`, default center.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SccAlign {
    #[default]
    Center,
    Left,
}

impl SccAlign {
    /// Web string value (`"center"` / `"left"`).
    pub fn as_str(self) -> &'static str {
        match self {
            SccAlign::Center => "center",
            SccAlign::Left => "left",
        }
    }
}

/// Issue severity (`CaptionFormatIssue.severity`, `scc.ts:42`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptionFormatSeverity {
    Error,
    Warning,
    Info,
}

impl CaptionFormatSeverity {
    /// Web string value (`"error"` / `"warning"` / `"info"`).
    pub fn as_str(self) -> &'static str {
        match self {
            CaptionFormatSeverity::Error => "error",
            CaptionFormatSeverity::Warning => "warning",
            CaptionFormatSeverity::Info => "info",
        }
    }
}

/// One SCC encode issue. Port of web `CaptionFormatIssue`
/// (`scc.ts:41-46`) with one adaptation: web carries `cueId`, native
/// cues have no id, so the issue carries a 0-based `cue_index` into
/// the caller's input slice instead (the same adaptation the QC port
/// in this module uses). `code`/`message` are verbatim web strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionFormatIssue {
    pub severity: CaptionFormatSeverity,
    pub code: String,
    pub message: String,
    pub cue_index: Option<usize>,
}

fn scc_issue(
    severity: CaptionFormatSeverity,
    code: &str,
    message: String,
    cue_index: usize,
) -> CaptionFormatIssue {
    CaptionFormatIssue {
        severity,
        code: code.to_string(),
        message,
        cue_index: Some(cue_index),
    }
}

/// SCC export options. Port of web `SccOptions` (`scc.ts:48-65`) with
/// native field types: `caption_track_id` (`string | undefined` ->
/// `Option<String>`; see [`pick_caption_track`] for the native
/// `None`/`""` legacy rule), `frame_rate`/`drop_frame` optional like web,
/// `offset_seconds` defaulting to 0, and `max_columns`/`max_rows`
/// as the web-clamped integers (32 / 4 by default; [`encode_scc`]
/// clamps into web's 8..=32 and 1..=4 ranges).
#[derive(Debug, Clone, PartialEq)]
pub struct SccOptions {
    pub caption_track_id: Option<String>,
    pub frame_rate: Option<f64>,
    pub drop_frame: Option<bool>,
    pub offset_seconds: f64,
    pub max_columns: usize,
    pub max_rows: usize,
    pub position: SccPosition,
    pub align: SccAlign,
}

impl Default for SccOptions {
    fn default() -> Self {
        Self {
            caption_track_id: None,
            frame_rate: None,
            drop_frame: None,
            offset_seconds: 0.0,
            max_columns: 32,
            max_rows: 4,
            position: SccPosition::Bottom,
            align: SccAlign::Center,
        }
    }
}

/// Result of [`encode_scc`]. Port of web `SccExportResult`
/// (`scc.ts:67-77`) with snake_case fields; `dropped_count` counts
/// cues that passed selection but whose text has no encodable lines
/// (web's `droppedCount`), and cues failing selection never enter
/// either count — exactly as web.
#[derive(Debug, Clone, PartialEq)]
pub struct SccExportResult {
    pub content: String,
    pub issues: Vec<CaptionFormatIssue>,
    pub cue_count: usize,
    pub dropped_count: usize,
    pub max_row_width: usize,
    pub delayed_cues: usize,
}

/// Pick the cues of one caption track, in input order. Web has no
/// standalone pick function: `encodeScc` filters inline on
/// `(c.captionTrackId ?? "") === options.captionTrackId`
/// (`scc.ts:459`, the same predicate in `caption-formats.ts:260`
/// `select()` and `caption-qc.ts:102`), with `undefined` selecting
/// all cues and `""` selecting only the default (untagged) track.
///
/// Native matching (T3011, via `caption_track_matches` on each cue's
/// carried [`CaptionCueView::caption_track_id`]):
///
/// * `caption_track_id` `None` **or** `Some("")` selects every cue —
///   the legacy behaviour every pre-T3011 caller relied on (the
///   parameter was previously ignored entirely), so existing
///   derivations stay byte-identical. This is a deliberate divergence
///   from web on `""` only: web's `""` means default-track-only,
///   native's still means all tracks (there is therefore no way to
///   ask this helper for the default track alone; filter on
///   `cue.caption_track_id` being `None`/`Some("")` directly, or use
///   [`list_caption_tracks`]' empty-id entry, until an app-side track
///   choice threads a richer selector through).
/// * `Some(id)` with non-empty `id` selects only cues whose carried
///   id is exactly `Some(id)` (case-sensitive): untagged (`None`) and
///   empty-tagged (`Some("")`) cues are excluded, as are other
///   tracks' cues — web parity for every non-empty id.
///
/// Hidden cues are *not* filtered here: the SEI derivation excludes
/// them in [`caption_frame_schedule`] (and burn-in in
/// [`build_ass_with_style`]), while the SCC file encoder keeps web's
/// track-only selection. Callers deriving from panel views should
/// note the carried track reflects the cue's source subtitle; the
/// positional model write-back ([`apply_captions_to_model`]) keeps
/// track ids with positions, so re-deriving from the model is
/// authoritative after a reordered write-back. Pure.
pub fn pick_caption_track<'a>(
    cues: &'a [CaptionCueView],
    caption_track_id: Option<&str>,
) -> Vec<&'a CaptionCueView> {
    cues.iter()
        .filter(|cue| caption_track_matches(cue.caption_track_id.as_deref(), caption_track_id))
        .collect()
}

// ---------------------------------------------------------------------------
// SCC character encoding (web scc.ts character sets)
// ---------------------------------------------------------------------------

/// Which CEA-608 character set a char code came from (web
/// `CharCode.kind`, `scc.ts:95-99`). Private: byte emission is the
/// only consumer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharKind {
    Basic,
    Special,
    Extended,
}

/// One encodable CEA-608 code: a single basic byte, or a two-byte
/// special/extended pair (web `CharCode.bytes`).
#[derive(Debug, Clone, Copy)]
struct SccCharCode {
    kind: CharKind,
    bytes: [u8; 2],
}

impl SccCharCode {
    fn basic(byte: u8) -> Self {
        Self {
            kind: CharKind::Basic,
            bytes: [byte, 0],
        }
    }

    fn pair(first: u8, second: u8, kind: CharKind) -> Self {
        Self {
            kind,
            bytes: [first, second],
        }
    }
}

/// Direct `ENCODE` lookup for one char, mirroring web's map build
/// (`scc.ts:101-112`): basic bytes `0x20..=0x7F` (with
/// [`CEA608_BASIC_OVERRIDES`] replacing the ASCII char at each byte),
/// then special (skipping the transparent space at index 9), then
/// extended 0x12, then extended 0x13 — later sets overwrite earlier
/// ones in web's map, so this searches in reverse insertion order.
/// Pure.
fn direct_scc_char_code(ch: char) -> Option<SccCharCode> {
    for (i, &c) in CEA608_EXTENDED_13_CHARS.iter().enumerate() {
        if c == ch {
            return Some(SccCharCode::pair(0x13, 0x20 + i as u8, CharKind::Extended));
        }
    }
    for (i, &c) in CEA608_EXTENDED_12_CHARS.iter().enumerate() {
        if c == ch {
            return Some(SccCharCode::pair(0x12, 0x20 + i as u8, CharKind::Extended));
        }
    }
    for (i, &c) in CEA608_SPECIAL_CHARS.iter().enumerate() {
        if i == 9 {
            continue; // transparent space is not text (scc.ts:108)
        }
        if c == ch {
            return Some(SccCharCode::pair(0x11, 0x30 + i as u8, CharKind::Special));
        }
    }
    for byte in 0x20..=0x7f {
        let c = CEA608_BASIC_OVERRIDES
            .iter()
            .find(|&&(b, _)| b == byte)
            .map(|&(_, ch)| ch)
            .unwrap_or(byte as char);
        if c == ch {
            return Some(SccCharCode::basic(byte));
        }
    }
    None
}

/// Stand-ins for characters 608 cannot show directly (web
/// `SUBSTITUTES`, `scc.ts:115-120`): `None` when `ch` has none.
/// Pure.
fn scc_substitute(ch: char) -> Option<&'static str> {
    Some(match ch {
        '`' => "'",
        '\u{a0}' => " ",
        '\t' => " ",
        '\u{2013}' | '\u{2010}' | '\u{2011}' => "-",
        '\u{2026}' => "...",
        '\u{2032}' | '\u{201a}' | '\u{b4}' => "'",
        '\u{2033}' | '\u{201e}' => "\"",
        '\u{20ac}' => "E",
        '\u{153}' => "oe",
        '\u{152}' => "OE",
        '\u{e6}' => "ae",
        '\u{c6}' => "AE",
        '\u{f0}' => "d",
        '\u{d0}' => "D",
        '\u{fe}' => "th",
        '\u{de}' => "Th",
        '\u{d7}' => "x",
        '\u{a9}' => "(c)",
        '\u{2028}' => " ",
        _ => return None,
    })
}

/// Base ASCII letter of a precomposed Latin letter: the single char
/// left after NFD decomposition and removal of combining marks in
/// `U+0300..=U+036F`, for the Latin-1 / Latin Extended-A ranges web's
/// strip-diacritics fallback (`scc.ts:154`) can land on an encodable
/// base. This is std's stand-in for JS `String.normalize("NFD")`
/// (no Unicode-normalization dependency is available): characters
/// outside `U+00C0..=U+017F`, and precomposed chars whose stripped
/// base is a non-ASCII letter (e.g. Vietnamese `ề` -> `ê`), yield
/// `None` where web would compute a base — documented deviation;
/// every such base is either unencodable in CEA-608 anyway or a
/// rare multi-mark letter. Pure.
fn decomposed_ascii_base(ch: char) -> Option<char> {
    let base = match ch {
        '\u{c0}'..='\u{c5}' | '\u{100}' | '\u{102}' | '\u{104}' => 'A',
        '\u{e0}'..='\u{e5}' | '\u{101}' | '\u{103}' | '\u{105}' => 'a',
        '\u{c7}' | '\u{106}' | '\u{108}' | '\u{10a}' | '\u{10c}' => 'C',
        '\u{e7}' | '\u{107}' | '\u{109}' | '\u{10b}' | '\u{10d}' => 'c',
        '\u{10e}' => 'D',
        '\u{10f}' => 'd',
        '\u{c8}'..='\u{cb}' | '\u{112}' | '\u{114}' | '\u{116}' | '\u{118}' | '\u{11a}' => 'E',
        '\u{e8}'..='\u{eb}' | '\u{113}' | '\u{115}' | '\u{117}' | '\u{119}' | '\u{11b}' => 'e',
        '\u{11c}' | '\u{11e}' | '\u{120}' | '\u{122}' => 'G',
        '\u{11d}' | '\u{11f}' | '\u{121}' | '\u{123}' => 'g',
        '\u{124}' => 'H',
        '\u{125}' => 'h',
        '\u{cc}'..='\u{cf}' | '\u{128}' | '\u{12a}' | '\u{12c}' | '\u{12e}' | '\u{130}' => 'I',
        '\u{ec}'..='\u{ef}' | '\u{129}' | '\u{12b}' | '\u{12d}' | '\u{12f}' => 'i',
        '\u{134}' => 'J',
        '\u{135}' => 'j',
        '\u{136}' => 'K',
        '\u{137}' => 'k',
        '\u{139}' | '\u{13b}' | '\u{13d}' => 'L',
        '\u{13a}' | '\u{13c}' | '\u{13e}' => 'l',
        '\u{d1}' | '\u{143}' | '\u{145}' | '\u{147}' => 'N',
        '\u{f1}' | '\u{144}' | '\u{146}' | '\u{148}' => 'n',
        '\u{d2}'..='\u{d6}' | '\u{14c}' | '\u{14e}' | '\u{150}' => 'O',
        '\u{f2}'..='\u{f6}' | '\u{14d}' | '\u{14f}' | '\u{151}' => 'o',
        '\u{154}' | '\u{156}' | '\u{158}' => 'R',
        '\u{155}' | '\u{157}' | '\u{159}' => 'r',
        '\u{15a}' | '\u{15c}' | '\u{15e}' | '\u{160}' => 'S',
        '\u{15b}' | '\u{15d}' | '\u{15f}' | '\u{161}' => 's',
        '\u{162}' | '\u{164}' => 'T',
        '\u{163}' | '\u{165}' => 't',
        '\u{d9}'..='\u{dc}' | '\u{168}' | '\u{16a}' | '\u{16c}' | '\u{16e}' | '\u{170}' | '\u{172}' => 'U',
        '\u{f9}'..='\u{fc}' | '\u{169}' | '\u{16b}' | '\u{16d}' | '\u{16f}' | '\u{171}' | '\u{173}' => 'u',
        '\u{174}' => 'W',
        '\u{175}' => 'w',
        '\u{dd}' | '\u{176}' | '\u{178}' => 'Y',
        '\u{fd}' | '\u{ff}' | '\u{177}' => 'y',
        '\u{179}' | '\u{17b}' | '\u{17d}' => 'Z',
        '\u{17a}' | '\u{17c}' | '\u{17e}' => 'z',
        _ => return None,
    };
    Some(base)
}

/// First char of the NFD decomposition of `ch` (web
/// `ch.normalize("NFD").charAt(0)` in `extendedFallback`,
/// `scc.ts:129`), via [`decomposed_ascii_base`]; undecomposed chars
/// return themselves. Pure.
fn nfd_first_char(ch: char) -> char {
    decomposed_ascii_base(ch).unwrap_or(ch)
}

/// Fallback cell shown by receivers that do not know an extended
/// character (web `extendedFallback`, `scc.ts:127-137`): the fixed
/// ASCII stand-ins first, then the NFD base letter when it is
/// ASCII-alphabetic, then the quote/dash/chevron stand-ins, else
/// `"?"`. Pure.
fn scc_extended_fallback(ch: char) -> char {
    match ch {
        '*' => '+',
        '\\' => '/',
        '^' => '\'',
        '_' => '-',
        '|' => '/',
        '{' => '(',
        '}' => ')',
        '~' => '-',
        _ => {
            let base = nfd_first_char(ch);
            if base.is_ascii_alphabetic() {
                return base;
            }
            match ch {
                '\u{2018}' | '\u{2019}' => '\'',
                '\u{201c}' | '\u{201d}' => '"',
                '\u{2014}' => '-',
                '\u{a1}' => '!',
                '\u{ab}' | '\u{bb}' => '"',
                _ => '?',
            }
        }
    }
}

/// Map one input char to the SCC char code(s) that carry it, with a
/// `substituted` flag per code (web `encodeChar`, `scc.ts:140-160`):
/// direct `ENCODE` hit first, then the [`scc_substitute`] stand-ins
/// (every char of the stand-in must encode directly, else `None`),
/// then the strip-diacritics fallback. JS iterates UTF-16 code units
/// and requires the stripped base to have `length === 1`, so only
/// BMP chars take the strip branch; native `char`s are scalar
/// values (lone surrogates cannot occur — documented deviation, no
/// observable difference for BMP text), and the same BMP guard is
/// applied. `None` means nothing sensible exists (caller emits `?`
/// and warns). Pure.
fn encode_scc_char(ch: char) -> Option<Vec<(SccCharCode, bool)>> {
    if let Some(code) = direct_scc_char_code(ch) {
        return Some(vec![(code, false)]);
    }
    if let Some(sub) = scc_substitute(ch) {
        let mut out = Vec::with_capacity(sub.len());
        for c in sub.chars() {
            out.push((direct_scc_char_code(c)?, true));
        }
        return Some(out);
    }
    if (ch as u32) <= 0xffff {
        if let Some(base) = decomposed_ascii_base(ch) {
            if base != ch {
                if let Some(code) = direct_scc_char_code(base) {
                    return Some(vec![(code, true)]);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Styled text -> row items -> tokens -> byte pairs (web scc.ts)
// ---------------------------------------------------------------------------

/// One styled character of cue text (web `Cell`, `scc.ts:199-203`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StyledCell {
    ch: char,
    italic: bool,
    underline: bool,
}

/// Style tag recognised by [`parse_styled_lines`] (web's regex
/// `<\/?(i|u|b|em|strong)\s*>`, `scc.ts:210`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StyleTag {
    Italic,
    Underline,
    Other,
}

/// Try to scan a style tag at `chars[start] == '<'`, returning
/// `(tag, is_open, chars_consumed)`. Mirrors the regex token:
/// optional `/`, a tag name, whitespace, `>`. `<em>` counts as
/// italic; `<b>`/`<strong>` are consumed but change no state (web
/// sets only `i`/`em`/`u`). `None` means the `<` is literal text.
/// Pure.
fn scan_style_tag(chars: &[char], start: usize) -> Option<(StyleTag, bool, usize)> {
    let mut i = start + 1;
    let mut open = true;
    if chars.get(i) == Some(&'/') {
        open = false;
        i += 1;
    }
    let name_start = i;
    while i < chars.len() && chars[i].is_ascii_alphabetic() {
        i += 1;
    }
    if i == name_start {
        return None;
    }
    let name: String = chars[name_start..i].iter().collect::<String>().to_ascii_lowercase();
    let tag = match name.as_str() {
        "i" | "em" => StyleTag::Italic,
        "u" => StyleTag::Underline,
        "b" | "strong" => StyleTag::Other,
        _ => return None,
    };
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    if chars.get(i) != Some(&'>') {
        return None;
    }
    Some((tag, open, i + 1 - start))
}

/// Split cue text into lines of styled cells: `<i>`/`<u>` (and
/// `<em>`) toggle style state, `<b>`/`<strong>` tags are dropped,
/// newlines start a new line, and a lone `<` is literal text (web
/// `parseStyledLines`, `scc.ts:206-226`). A lone `\r` matches no
/// regex alternative in web and is skipped without a line break;
/// `\r\n` is a single break. Pure.
fn parse_styled_lines(text: &str) -> Vec<Vec<StyledCell>> {
    let chars: Vec<char> = text.chars().collect();
    let mut lines: Vec<Vec<StyledCell>> = vec![Vec::new()];
    let mut italic = false;
    let mut underline = false;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '<' {
            if let Some((tag, open, consumed)) = scan_style_tag(&chars, i) {
                match tag {
                    StyleTag::Italic => italic = open,
                    StyleTag::Underline => underline = open,
                    StyleTag::Other => {}
                }
                i += consumed;
                continue;
            }
            if let Some(current) = lines.last_mut() {
                current.push(StyledCell {
                    ch: '<',
                    italic,
                    underline,
                });
            }
            i += 1;
            continue;
        }
        if ch == '\r' {
            if chars.get(i + 1) == Some(&'\n') {
                lines.push(Vec::new());
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if ch == '\n' {
            lines.push(Vec::new());
            i += 1;
            continue;
        }
        if let Some(current) = lines.last_mut() {
            current.push(StyledCell {
                ch,
                italic,
                underline,
            });
        }
        i += 1;
    }
    lines
}

/// One row item to pack into tokens (web `Item`, `scc.ts:228`):
/// either a display character or a mid-row style code. A mid-row
/// code occupies one cell (displays as a space).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowItem {
    Char(char),
    Mid { italic: bool, underline: bool },
}

/// Fold styled cells into row items, inserting mid-row codes at
/// style changes (web `buildRowItems`, `scc.ts:232-257`): an
/// underline-only run at the very start of a row rides the PAC
/// instead (caller passes `starts_underlined`), a mid-row code
/// replaces a preceding space cell, and a space that opens a style
/// change is consumed when items already exist. Pure.
fn build_row_items(cells: &[StyledCell]) -> Vec<RowItem> {
    let mut items: Vec<RowItem> = Vec::new();
    let mut italic = false;
    let mut underline = false;
    let mut first = true;
    for cell in cells {
        if cell.italic != italic || cell.underline != underline {
            let pac_carries = first && !cell.italic && cell.underline;
            if !pac_carries {
                if matches!(items.last(), Some(&RowItem::Char(' '))) {
                    items.pop();
                }
                items.push(RowItem::Mid {
                    italic: cell.italic,
                    underline: cell.underline,
                });
            }
            italic = cell.italic;
            underline = cell.underline;
            first = false;
            // Web: `cell.ch === " " && !pacCarriesFlag(items)` where
            // pacCarriesFlag is `items.length === 0` (`scc.ts:230,251`).
            if cell.ch == ' ' && !items.is_empty() {
                continue;
            }
        }
        items.push(RowItem::Char(cell.ch));
        first = false;
    }
    items
}

/// Row width in cells: every item (mid-row codes included) is one
/// cell (web `itemWidth`, `scc.ts:259`). Pure.
fn item_width(items: &[RowItem]) -> usize {
    items.len()
}

/// Whether the row opens underline-only, so its PAC can carry the
/// underline flag (web `startsUnderlined`, `scc.ts:261-263`).
/// Pure.
fn starts_underlined(cells: &[StyledCell]) -> bool {
    cells.first().is_some_and(|c| !c.italic && c.underline)
}

/// Side-channel from [`wrap_cells`] (web's optional `flags` object,
/// `scc.ts:266`).
#[derive(Debug, Default)]
struct WrapFlags {
    hard_split: bool,
}

/// Wrap a cell run into rows no wider than `max` columns, greedy at
/// spaces (web `wrapCells`, `scc.ts:266-291`): repeatedly take the
/// longest fitting prefix, back up to its last space when there is
/// one (else flag a hard split), and trim trailing spaces. Leading
/// spaces of each continuation are dropped. Pure (given `flags`).
fn wrap_cells(cells: &[StyledCell], max: usize, flags: &mut WrapFlags) -> Vec<Vec<StyledCell>> {
    let mut rows: Vec<Vec<StyledCell>> = Vec::new();
    let mut rest: Vec<StyledCell> = cells.to_vec();
    loop {
        while rest.first().is_some_and(|c| c.ch == ' ') {
            rest.remove(0);
        }
        if rest.is_empty() {
            break;
        }
        if item_width(&build_row_items(&rest)) <= max {
            rows.push(rest);
            break;
        }
        let mut end = rest.len();
        while end > 1 && item_width(&build_row_items(&rest[..end])) > max {
            end -= 1;
        }
        let mut cut = end;
        if end < rest.len() {
            let space = rest[..=end].iter().rposition(|c| c.ch == ' ');
            match space {
                Some(idx) if idx > 0 => cut = idx,
                _ => flags.hard_split = true,
            }
        }
        let mut row: Vec<StyledCell> = rest[..cut].to_vec();
        while row.last().is_some_and(|c| c.ch == ' ') {
            row.pop();
        }
        rows.push(row);
        rest = rest[cut..].to_vec();
    }
    rows
}

/// One packing token (web `Token`, `scc.ts:296-298`): a single
/// display byte, or a two-byte control/special/extended code that
/// must stay together on a pair boundary.
#[derive(Debug, Clone, Copy)]
enum Token {
    Ch(u8),
    Code(u8, u8),
}

/// Push a control pair twice, as CEA-608 requires for control codes
/// (web `pushControl`, `scc.ts:300-302`). Pure (given `tokens`).
fn push_control(tokens: &mut Vec<Token>, pair: (u8, u8)) {
    tokens.push(Token::Code(pair.0, pair.1));
    tokens.push(Token::Code(pair.0, pair.1));
}

/// Pack tokens into byte pairs, keeping every two-byte code on a
/// pair boundary (web `packPairs`, `scc.ts:310-330`): a lone char
/// before a code is padded with a null in the *second* byte (a null
/// first byte is invalid field data), and a trailing lone char gets
/// the same pad. Returned bytes carry no parity yet (web applies
/// parity only when formatting SCC hex words). Pure.
fn pack_pairs(tokens: &[Token]) -> Vec<Cc608Pair> {
    let mut pairs: Vec<Cc608Pair> = Vec::new();
    let mut pending: Option<u8> = None;
    for token in tokens {
        match *token {
            Token::Ch(b) => {
                if let Some(first) = pending.take() {
                    pairs.push((first, b));
                } else {
                    pending = Some(b);
                }
            }
            Token::Code(a, b) => {
                if let Some(first) = pending.take() {
                    pairs.push((first, 0x00));
                }
                pairs.push((a, b));
            }
        }
    }
    if let Some(first) = pending.take() {
        pairs.push((first, 0x00));
    }
    pairs
}

/// PAC first bytes (channel 1) per row 1..=15 with whether the row
/// uses the upper (`0x60`) or lower (`0x40`) half (web `PAC_ROW`,
/// `scc.ts:181-185`).
const SCC_PAC_ROW: [(u8, bool); 15] = [
    (0x11, false),
    (0x11, true),
    (0x12, false),
    (0x12, true),
    (0x15, false),
    (0x15, true),
    (0x16, false),
    (0x16, true),
    (0x17, false),
    (0x17, true),
    (0x10, false),
    (0x13, false),
    (0x13, true),
    (0x14, false),
    (0x14, true),
];

/// PAC bytes for `row` (1..=15) at an indent multiple of 4 (web
/// `pacBytes`, `scc.ts:187-190`). Pure.
fn pac_bytes(row: usize, indent: usize, underline: bool) -> (u8, u8) {
    let (b1, upper) = SCC_PAC_ROW[row - 1];
    (
        b1,
        (if upper { 0x60 } else { 0x40 })
            | (((8 + indent / 4) << 1) as u8)
            | if underline { 1 } else { 0 },
    )
}

/// Mid-row code second byte (first byte `0x11`): white/italic x
/// underline/none = `0x20`/`0x21`/`0x2E`/`0x2F` (web `midRowByte`,
/// `scc.ts:193-194`). Pure.
fn mid_row_byte(italic: bool, underline: bool) -> u8 {
    if italic {
        if underline {
            0x2f
        } else {
            0x2e
        }
    } else if underline {
        0x21
    } else {
        0x20
    }
}

/// Channel-1 misc control codes used here (web `MISC`,
/// `scc.ts:166-178`): Resume Caption Loading, Erase Non-Displayed
/// Memory, End Of Caption, Erase Displayed Memory.
const SCC_RCL: (u8, u8) = (0x14, 0x20);
const SCC_ENM: (u8, u8) = (0x14, 0x2e);
const SCC_EOC: (u8, u8) = (0x14, 0x2f);
const SCC_EDM: (u8, u8) = (0x14, 0x2c);

/// Resolved (clamped) encode options (web's inline `opts` object,
/// `scc.ts:451-456`). Private.
struct ResolvedSccOptions {
    rate: CaptionFrameRate,
    offset_seconds: f64,
    max_columns: usize,
    max_rows: usize,
    position: SccPosition,
    align: SccAlign,
}

fn resolve_scc_options(options: &SccOptions) -> ResolvedSccOptions {
    ResolvedSccOptions {
        rate: resolve_caption_frame_rate(options.frame_rate.unwrap_or(0.0), options.drop_frame),
        // Web: `offsetSeconds ?? 0`; a non-finite offset would poison
        // every frame number, so native treats it as 0 (documented).
        offset_seconds: if options.offset_seconds.is_finite() {
            options.offset_seconds
        } else {
            0.0
        },
        max_columns: options.max_columns.clamp(8, 32),
        max_rows: options.max_rows.clamp(1, 4),
        position: options.position,
        align: options.align,
    }
}

/// One encoded caption before scheduling (web `EncodedCaption`
/// minus its unused `rows` count, `scc.ts:332-336`). Pairs carry no
/// parity yet.
struct EncodedCaption {
    pairs: Vec<Cc608Pair>,
    max_width: usize,
}

/// Encode one cue's text into loading byte pairs (web
/// `encodeCaption`, `scc.ts:338-443`): styled lines are trimmed of
/// spaces/tabs, wrapped to `max_columns`, re-flowed as one paragraph
/// when explicit breaks push past `max_rows`, and truncated to
/// `max_rows` with an error issue (web's overflow behaviour).
/// Rows are pop-on: `RCL`, `ENM`, one PAC (plus tab offset for the
/// centring remainder) per row, then the row items; extended chars
/// are preceded by their fallback char token. `None` when the text
/// has no non-blank styled line. Issue `code`/`message` strings are
/// verbatim web; `cue_index` is the 0-based input-slice index.
fn encode_caption(
    text: &str,
    opts: &ResolvedSccOptions,
    issues: &mut Vec<CaptionFormatIssue>,
    cue_index: usize,
) -> Option<EncodedCaption> {
    let lines = parse_styled_lines(text);
    let mut trimmed: Vec<Vec<StyledCell>> = Vec::new();
    for line in &lines {
        let mut a = 0;
        let mut b = line.len();
        while a < b && (line[a].ch == ' ' || line[a].ch == '\t') {
            a += 1;
        }
        while b > a && (line[b - 1].ch == ' ' || line[b - 1].ch == '\t') {
            b -= 1;
        }
        if b > a {
            trimmed.push(line[a..b].to_vec());
        }
    }
    if trimmed.is_empty() {
        return None;
    }

    let mut flags = WrapFlags::default();
    let mut rows: Vec<Vec<StyledCell>> = Vec::new();
    for line in &trimmed {
        rows.extend(wrap_cells(line, opts.max_columns, &mut flags));
    }
    let wrapped = rows.len() > trimmed.len();
    if rows.len() > opts.max_rows && trimmed.len() > 1 {
        // Re-flow the whole caption: explicit breaks may be what
        // pushed it over (scc.ts:357-363).
        let mut joined: Vec<StyledCell> = Vec::new();
        for (n, line) in trimmed.iter().enumerate() {
            if n > 0 {
                joined.push(StyledCell {
                    ch: ' ',
                    italic: line[0].italic,
                    underline: line[0].underline,
                });
            }
            joined.extend(line.iter().copied());
        }
        rows = wrap_cells(&joined, opts.max_columns, &mut flags);
    }
    if rows.len() > opts.max_rows {
        issues.push(scc_issue(
            CaptionFormatSeverity::Error,
            "scc-too-many-lines",
            format!(
                "Caption needs {} rows but CEA-608 allows {}; the extra {} row(s) were dropped.",
                rows.len(),
                opts.max_rows,
                rows.len() - opts.max_rows
            ),
            cue_index,
        ));
        rows.truncate(opts.max_rows);
    } else if wrapped {
        issues.push(scc_issue(
            CaptionFormatSeverity::Warning,
            "scc-line-wrapped",
            format!(
                "A line was longer than {} characters and was wrapped.",
                opts.max_columns
            ),
            cue_index,
        ));
    }
    if flags.hard_split {
        issues.push(scc_issue(
            CaptionFormatSeverity::Warning,
            "scc-word-split",
            format!(
                "A word is longer than {} columns and was split.",
                opts.max_columns
            ),
            cue_index,
        ));
    }

    let first_row: i64 = if opts.position == SccPosition::Top {
        1
    } else {
        15 - rows.len() as i64 + 1
    };
    let mut tokens: Vec<Token> = Vec::new();
    push_control(&mut tokens, SCC_RCL);
    push_control(&mut tokens, SCC_ENM);
    let mut max_width = 0usize;
    // Ordered-unique char lists, matching JS `Set` iteration order
    // in the issue messages (scc.ts:393-395, 433, 440).
    let mut substituted: Vec<char> = Vec::new();
    let mut unsupported: Vec<char> = Vec::new();

    for (index, row) in rows.iter().enumerate() {
        let items = build_row_items(row);
        let width = item_width(&items);
        max_width = max_width.max(width);
        let col: i64 = if opts.align == SccAlign::Left {
            0
        } else {
            // Web: `Math.max(0, Math.floor((32 - width) / 2))`;
            // div_euclid is floor division for the negative case.
            ((32 - width as i64).div_euclid(2)).max(0)
        };
        let indent = ((col / 4) * 4) as usize;
        push_control(
            &mut tokens,
            pac_bytes(first_row as usize + index, indent, starts_underlined(row)),
        );
        if col - indent as i64 > 0 {
            push_control(&mut tokens, (0x17, 0x20 + (col - indent as i64) as u8));
        }
        for item in &items {
            match *item {
                RowItem::Mid {
                    italic,
                    underline,
                } => tokens.push(Token::Code(0x11, mid_row_byte(italic, underline))),
                RowItem::Char(ch) => {
                    let Some(mapped) = encode_scc_char(ch) else {
                        if !unsupported.contains(&ch) {
                            unsupported.push(ch);
                        }
                        tokens.push(Token::Ch(0x3f)); // '?'
                        continue;
                    };
                    for (code, was_substituted) in mapped {
                        if was_substituted && !substituted.contains(&ch) {
                            substituted.push(ch);
                        }
                        match code.kind {
                            CharKind::Basic => tokens.push(Token::Ch(code.bytes[0])),
                            CharKind::Special => {
                                tokens.push(Token::Code(code.bytes[0], code.bytes[1]))
                            }
                            CharKind::Extended => {
                                // The extended code overwrites the
                                // previous cell, so a fallback char
                                // precedes it (scc.ts:420-424).
                                let fallback_byte = match encode_scc_char(scc_extended_fallback(ch))
                                    .and_then(|mapped| mapped.into_iter().next())
                                {
                                    Some((fallback_code, _))
                                        if fallback_code.kind == CharKind::Basic =>
                                    {
                                        fallback_code.bytes[0]
                                    }
                                    _ => 0x3f,
                                };
                                tokens.push(Token::Ch(fallback_byte));
                                tokens.push(Token::Code(code.bytes[0], code.bytes[1]));
                            }
                        }
                    }
                }
            }
        }
    }
    if !unsupported.is_empty() {
        issues.push(scc_issue(
            CaptionFormatSeverity::Warning,
            "scc-unsupported-char",
            format!(
                "Characters not available in CEA-608 were replaced with \"?\": {}",
                unsupported
                    .iter()
                    .map(|c| c.to_string())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            cue_index,
        ));
    }
    if !substituted.is_empty() {
        issues.push(scc_issue(
            CaptionFormatSeverity::Info,
            "scc-substituted-char",
            format!(
                "Characters replaced by CEA-608 equivalents: {}",
                substituted
                    .iter()
                    .map(|c| c.to_string())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            cue_index,
        ));
    }
    Some(EncodedCaption {
        pairs: pack_pairs(&tokens),
        max_width,
    })
}

// ---------------------------------------------------------------------------
// SCC frame scheduling (web encodeScc slots) + SCC text formatting
// ---------------------------------------------------------------------------

/// Core of [`encode_scc`]: the pre-parity frame slots plus encode
/// statistics (web `encodeScc`'s `slots` map, `scc.ts:463`). Both
/// the SCC text formatter and [`caption_frame_schedule`] consume
/// this one scheduling implementation. Private.
struct SccSlotEncoding {
    slots: BTreeMap<i64, Cc608Pair>,
    rate: CaptionFrameRate,
    issues: Vec<CaptionFormatIssue>,
    cue_count: usize,
    dropped_count: usize,
    max_row_width: usize,
    delayed_cues: usize,
}

/// Schedule encoded captions onto frames (web `encodeScc`,
/// `scc.ts:448-538`, minus SCC text formatting): the loading pairs
/// are pre-rolled one pair per frame so the `EOC` lands on the cue
/// start frame, delaying the EOC (`scc-delayed`) when the channel
/// is still busy; the previous caption's `EDM` is interleaved only
/// when it fits before this EOC; a final `EDM` closes the last
/// caption. Selection adaptation: web filters raw `end > start`
/// times after the track filter and sorts by raw start/end; native
/// reuses `exportable_cues`' sanitized rule (see the module docs),
/// stable-sorted by (sanitized start, end). Pair bytes in `slots`
/// carry no parity yet (web applies it in `hex4` at output).
fn encode_scc_slots(cues: &[CaptionCueView], options: &SccOptions) -> SccSlotEncoding {
    let opts = resolve_scc_options(options);
    let rate = opts.rate;
    let offset = opts.offset_seconds;
    // Track filter via the shared `caption_track_matches` predicate
    // (the same rule `pick_caption_track` applies), but enumerated
    // over the *input* slice so issue `cue_index` values stay
    // input-slice indices even when the filter drops earlier cues.
    let mut selected: Vec<(usize, &CaptionCueView)> = Vec::new();
    for (index, cue) in cues.iter().enumerate() {
        if !caption_track_matches(
            cue.caption_track_id.as_deref(),
            options.caption_track_id.as_deref(),
        ) {
            continue;
        }
        if !cue.text.trim().is_empty()
            && sanitize_sec(cue.end_sec) > sanitize_sec(cue.start_sec)
        {
            selected.push((index, cue));
        }
    }
    selected.sort_by(|a, b| {
        sanitize_sec(a.1.start_sec)
            .partial_cmp(&sanitize_sec(b.1.start_sec))
            .unwrap_or(Ordering::Equal)
            .then_with(|| {
                sanitize_sec(a.1.end_sec)
                    .partial_cmp(&sanitize_sec(b.1.end_sec))
                    .unwrap_or(Ordering::Equal)
            })
    });

    let mut slots: BTreeMap<i64, Cc608Pair> = BTreeMap::new();
    let mut issues: Vec<CaptionFormatIssue> = Vec::new();
    // Previous written caption as (end_frame, eoc_frame); web also
    // stores its start, which the scheduling never reads.
    let mut prev: Option<(i64, i64)> = None;
    let mut max_row_width = 0usize;
    let mut written = 0usize;
    let mut dropped = 0usize;
    let mut delayed_cues = 0usize;

    for &(cue_index, cue) in &selected {
        let Some(caption) = encode_caption(&cue.text, &opts, &mut issues, cue_index) else {
            dropped += 1;
            continue;
        };
        max_row_width = max_row_width.max(caption.max_width);
        let n = caption.pairs.len() as i64;
        let wanted = seconds_to_frames(sanitize_sec(cue.start_sec) + offset, &rate);
        let end_frame =
            (wanted + 2).max(seconds_to_frames(sanitize_sec(cue.end_sec) + offset, &rate));
        if let Some((prev_end, _)) = prev {
            if wanted < prev_end {
                issues.push(scc_issue(
                    CaptionFormatSeverity::Warning,
                    "scc-overlap",
                    "Captions overlap; pop-on captions cannot be shown together.".to_string(),
                    cue_index,
                ));
            }
        }

        let mut eoc = wanted.max(prev.map_or(0, |(_, prev_eoc)| prev_eoc + 2));
        loop {
            // The previous caption's EDM, if it still fits before
            // this EOC (scc.ts:490-492).
            let edm_frame = match prev {
                Some((prev_end, prev_eoc))
                    if prev_end >= prev_eoc + 2 && prev_end + 1 < eoc =>
                {
                    Some(prev_end)
                }
                _ => None,
            };
            let floor = prev.map_or(0, |(_, prev_eoc)| prev_eoc + 2);
            let mut need = n;
            let mut load_frames: Vec<i64> = Vec::new();
            let mut f = eoc - 1;
            while need > 0 && f >= floor {
                // Web sentinel: `f !== (edmFrame ?? -9) + 1`, i.e.
                // -8 when there is no EDM (scc.ts:498).
                let edm_plus_one = edm_frame.map_or(-8, |e| e + 1);
                if Some(f) != edm_frame && f != edm_plus_one {
                    load_frames.push(f);
                    need -= 1;
                }
                f -= 1;
            }
            if need == 0 {
                load_frames.reverse();
                if let Some(edm_at) = edm_frame {
                    slots.insert(edm_at, SCC_EDM);
                    slots.insert(edm_at + 1, SCC_EDM);
                }
                for (idx, pair) in caption.pairs.iter().enumerate() {
                    slots.insert(load_frames[idx], *pair);
                }
                break;
            }
            eoc += 1;
        }
        slots.insert(eoc, SCC_EOC);
        slots.insert(eoc + 1, SCC_EOC);
        if eoc != wanted {
            delayed_cues += 1;
            issues.push(scc_issue(
                CaptionFormatSeverity::Warning,
                "scc-delayed",
                format!(
                    "Caption appears {} frame(s) late: the CEA-608 channel was still busy loading text (each byte pair takes one frame).",
                    eoc - wanted
                ),
                cue_index,
            ));
        }
        prev = Some((end_frame, eoc));
        written += 1;
    }
    // Final EDM for the last caption (scc.ts:531-538).
    if let Some((prev_end, prev_eoc)) = prev {
        if prev_end >= prev_eoc + 2 {
            let mut at = prev_end;
            while slots.contains_key(&at) || slots.contains_key(&(at + 1)) {
                at += 1;
            }
            slots.insert(at, SCC_EDM);
            slots.insert(at + 1, SCC_EDM);
        }
    }

    SccSlotEncoding {
        slots,
        rate,
        issues,
        cue_count: written,
        dropped_count: dropped,
        max_row_width,
        delayed_cues,
    }
}

/// One SCC hex word: both bytes with odd parity, lowercase
/// 4-hex (web `hex4`, `scc.ts:89-90`). Pure.
fn scc_hex4(a: u8, b: u8) -> String {
    format!(
        "{:04x}",
        ((with_odd_parity(a) as u16) << 8) | (with_odd_parity(b) as u16)
    )
}

/// Encode `cues` as an SCC (`Scenarist_SCC V1.0`) document, port of
/// web `encodeScc` (`scc.ts:448-557`): consecutive scheduled frames
/// are grouped into runs under their drop/non-drop timecode, pairs
/// rendered as parity-applied hex words. Empty string when nothing
/// was written. The speaker field is not emitted (web encodes
/// subtitle `text` only). Pure; writes no files.
pub fn encode_scc(cues: &[CaptionCueView], options: &SccOptions) -> SccExportResult {
    let enc = encode_scc_slots(cues, options);
    let frames: Vec<i64> = enc.slots.keys().copied().collect();
    let mut lines: Vec<String> = Vec::new();
    let mut i = 0;
    while i < frames.len() {
        let start = frames[i];
        let mut words: Vec<String> = Vec::new();
        let mut j = i;
        while j < frames.len() && frames[j] == start + (j - i) as i64 {
            let (a, b) = enc.slots[&frames[j]];
            words.push(scc_hex4(a, b));
            j += 1;
        }
        lines.push(format!(
            "{}\t{}",
            frames_to_timecode(start, &enc.rate),
            words.join(" ")
        ));
        i = j;
    }
    let content = if lines.is_empty() {
        String::new()
    } else {
        format!("Scenarist_SCC V1.0\n\n{}\n", lines.join("\n\n"))
    };
    SccExportResult {
        content,
        issues: enc.issues,
        cue_count: enc.cue_count,
        dropped_count: enc.dropped_count,
        max_row_width: enc.max_row_width,
        delayed_cues: enc.delayed_cues,
    }
}

/// The SCC document for `cues` under `options` (web `exportScc`,
/// `scc.ts:561-563`). Pure; writes no files.
pub fn export_scc(cues: &[CaptionCueView], options: &SccOptions) -> String {
    encode_scc(cues, options).content
}

// ---------------------------------------------------------------------------
// CEA-608 frame schedules (web cea608-sei.ts schedule parts)
// ---------------------------------------------------------------------------

/// Frame rates the in-stream CEA-608 SEI supports (web
/// `CEA608_SEI_FRAME_RATES`, `cea608-sei.ts:18`): SCC timing is
/// defined at 29.97 / 30 fps, one byte pair per frame.
pub const CEA608_SEI_FRAME_RATES: [f64; 2] = [29.97, 30.0];

/// True when `fps` is within 0.02 of a supported CEA-608 SEI frame
/// rate (web `isSupportedCea608Rate`, `cea608-sei.ts:32`). Pure.
pub fn is_supported_cea608_rate(fps: f64) -> bool {
    CEA608_SEI_FRAME_RATES
        .iter()
        .any(|rate| (rate - fps).abs() < 0.02)
}

/// Per-frame CEA-608 schedule. Port of web `Cc608FrameSchedule`
/// (`cea608-sei.ts:22-30`): `pairs` mirrors web's
/// `ReadonlyMap<number, Cc608Pair>` (frame index -> field-1 pair)
/// as a `BTreeMap<u64, Cc608Pair>` — sorted by frame (web maps keep
/// insertion/run order, which is chronological for SCC input),
/// with `u64` keys because negative frames are dropped (see
/// [`scc_to_frame_schedule`]). Pair bytes carry odd parity, exactly
/// as parsed from SCC hex words.
#[derive(Debug, Clone, PartialEq)]
pub struct Cc608FrameSchedule {
    pub pairs: BTreeMap<u64, Cc608Pair>,
    pub rate: CaptionFrameRate,
    pub pair_count: usize,
    pub last_frame: u64,
    pub warnings: Vec<String>,
}

/// Options for [`scc_to_frame_schedule`], mirroring web's inline
/// `{ frameRate: number; offsetSeconds?: number }`
/// (`cea608-sei.ts:41`). `Default` is NTSC at offset 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SccFrameScheduleOptions {
    pub frame_rate: f64,
    pub offset_seconds: f64,
}

impl Default for SccFrameScheduleOptions {
    fn default() -> Self {
        Self {
            frame_rate: NTSC_FPS,
            offset_seconds: 0.0,
        }
    }
}

/// True when a (trimmed) SCC line starts with a drop-frame
/// timecode followed by whitespace (web's `hasDrop` scan,
/// `cea608-sei.ts:47`). Pure.
fn scc_line_has_drop(line: &str) -> bool {
    let trimmed = line.trim();
    let Some((_parts, sep, end)) = scan_timecode_prefix(trimmed) else {
        return false;
    };
    sep == ';'
        && trimmed[end..]
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace())
}

/// Read an SCC document's byte pairs as a frame schedule. Port of
/// web `sccToFrameSchedule` (`cea608-sei.ts:39-76`): each timecode
/// line starts a run whose n-th 4-hex word lands on frame
/// `start + n - offset_frames`; `offset_seconds` is subtracted (an
/// SCC starting at `01:00:00;00` with offset 3600 maps to frame 0);
/// drop-frame is detected from `;` separators in the file, then the
/// rate is resolved with that flag. Error texts are web's verbatim
/// throws: the missing-header error, and
/// `"CEA-608 in the video stream supports 29.97 and 30 fps (SCC
/// timing); this project is {fps} fps."` for unsupported rates
/// (checked on the *resolved* rate, so 59.94 halved/snapped to NTSC
/// is supported, exactly as web). Unreadable timecode lines and
/// overlapping runs become `warnings` (web strings verbatim), and
/// pairs at negative frames are skipped.
pub fn scc_to_frame_schedule(
    scc: &str,
    options: &SccFrameScheduleOptions,
) -> Result<Cc608FrameSchedule, String> {
    let mut warnings: Vec<String> = Vec::new();
    let text = scc.strip_prefix('\u{feff}').unwrap_or(scc);
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let first = lines.first().copied().unwrap_or("");
    if !first
        .trim_start()
        .to_lowercase()
        .starts_with("scenarist_scc")
    {
        return Err(
            "Not an SCC file: the \"Scenarist_SCC V1.0\" header is missing.".to_string(),
        );
    }
    let has_drop = lines.iter().any(|line| scc_line_has_drop(line));
    let rate = resolve_caption_frame_rate(options.frame_rate, Some(has_drop));
    if !is_supported_cea608_rate(rate.fps) {
        return Err(format!(
            "CEA-608 in the video stream supports 29.97 and 30 fps (SCC timing); this project is {} fps.",
            rate.fps
        ));
    }
    let offset_frames = seconds_to_frames(options.offset_seconds, &rate);
    let mut pairs: BTreeMap<u64, Cc608Pair> = BTreeMap::new();
    let mut last_frame: u64 = 0;
    let mut overlaps = 0usize;
    for (idx, line) in lines.iter().enumerate().skip(1) {
        let trimmed = line.trim();
        let Some((parts, _sep, end)) = scan_timecode_prefix(trimmed) else {
            continue;
        };
        let rest = &trimmed[end..];
        if !rest.chars().next().is_some_and(|c| c.is_whitespace()) {
            continue;
        }
        let tc_str = &trimmed[..end];
        let Some(start) = timecode_parts_to_frames(parts, &rate) else {
            warnings.push(format!(
                "Line {}: unreadable timecode \"{}\" skipped.",
                idx + 1,
                tc_str
            ));
            continue;
        };
        let words: Vec<&str> = rest
            .split_whitespace()
            .filter(|word| {
                word.len() == 4 && word.bytes().all(|b| b.is_ascii_hexdigit())
            })
            .collect();
        for (n, word) in words.iter().enumerate() {
            let frame = start + n as i64 - offset_frames;
            if frame < 0 {
                continue;
            }
            let pair = (
                u8::from_str_radix(&word[..2], 16).expect("filtered hex word"),
                u8::from_str_radix(&word[2..], 16).expect("filtered hex word"),
            );
            let frame_u64 = frame as u64;
            if pairs.contains_key(&frame_u64) {
                overlaps += 1;
            }
            pairs.insert(frame_u64, pair);
            if frame_u64 > last_frame {
                last_frame = frame_u64;
            }
        }
    }
    if overlaps > 0 {
        warnings.push(format!(
            "{overlaps} byte pair(s) overlapped a later run and were replaced."
        ));
    }
    Ok(Cc608FrameSchedule {
        pair_count: pairs.len(),
        pairs,
        rate,
        last_frame,
        warnings,
    })
}

/// Schedule `cues` as a per-frame CEA-608 pair map at `fps`: the
/// cue-direct equivalent of web's `encodeScc` -> `sccToFrameSchedule`
/// pipeline (`cea608-sei.ts:39-76` as used by the file-level embed).
/// The returned `BTreeMap<u64, Cc608Pair>` mirrors web's
/// `Map<number, Cc608Pair>` schedule (frame index from time 0 ->
/// parity-applied field-1 pair), sorted by frame; feeding each
/// frame's pair to [`build_cea608_sei_nal`] reproduces the web
/// in-stream captions byte for byte.
///
/// fps handling mirrors `sccToFrameSchedule` exactly: the rate is
/// resolved via [`resolve_caption_frame_rate`] with web's defaults
/// (non-finite/non-positive -> NTSC 29.97 drop-frame; >30.5 halved;
/// near-NTSC snapped), and unsupported resolved rates fail with
/// web's verbatim error (`"CEA-608 in the video stream supports
/// 29.97 and 30 fps (SCC timing); this project is {fps} fps."`) —
/// checked before encoding, so even an empty cue list errors at an
/// unsupported rate. At 29.97 drop-frame labels are used
/// internally; at 30 fps the schedule is non-drop (frame counts are
/// identical either way — drop-frame only relabels). All cues are
/// taken regardless of track (the legacy flattened derivation; see
/// [`pick_caption_track`] and
/// [`caption_frame_schedule_for_caption_track`] for the per-track
/// form); cue selection, wrapping/overflow truncation, EOC pre-roll
/// and delays follow [`encode_scc`] (whose issues this entry does not
/// return). Empty/blank/degenerate cues simply contribute no pairs.
/// Hidden cues (`cue.hidden`) contribute no pairs either: the SEI
/// embed is a flattened, no-track-selection derivation, so — like
/// burn-in ([`build_ass_with_style`], web `burnedInSubtitles`) — it
/// must never carry a hidden translated/other track into the stream.
/// The fps check still runs first, so an all-hidden cue list errors
/// at an unsupported rate exactly like an empty one, and yields an
/// empty schedule at a supported rate.
pub fn caption_frame_schedule(
    cues: &[CaptionCueView],
    fps: f64,
) -> Result<BTreeMap<u64, Cc608Pair>, String> {
    let rate = resolve_caption_frame_rate(fps, None);
    if !is_supported_cea608_rate(rate.fps) {
        return Err(format!(
            "CEA-608 in the video stream supports 29.97 and 30 fps (SCC timing); this project is {} fps.",
            rate.fps
        ));
    }
    let options = SccOptions {
        frame_rate: Some(fps),
        ..SccOptions::default()
    };
    // SEI-only hidden filter (see the docs above): clone the visible
    // cues so `encode_scc_slots` — shared with the SCC file encoder,
    // which keeps web's track-only selection — stays untouched.
    let visible: Vec<CaptionCueView> = cues
        .iter()
        .filter(|cue| !cue.hidden)
        .cloned()
        .collect();
    let enc = encode_scc_slots(&visible, &options);
    let mut schedule: BTreeMap<u64, Cc608Pair> = BTreeMap::new();
    for (frame, (a, b)) in &enc.slots {
        // Sanitized cues at offset 0 keep frames >= 0; the guard
        // mirrors sccToFrameSchedule's `frame < 0` skip.
        if *frame < 0 {
            continue;
        }
        schedule.insert(
            *frame as u64,
            (with_odd_parity(*a), with_odd_parity(*b)),
        );
    }
    Ok(schedule)
}

/// Schedule one caption track as a per-frame CEA-608 pair map at
/// `fps` (T3011): [`caption_frame_schedule`] over
/// [`pick_caption_track`]'s selection. Track picking runs first, the
/// hidden-cue skip inside the delegate second, so a hidden cue on the
/// picked track still contributes no pairs and a visible cue on
/// another track contributes none either. `None`/`Some("")` keeps
/// every cue and is byte-identical to [`caption_frame_schedule`]
/// (including the verbatim unsupported-fps error, which the delegate
/// still raises before encoding). Pure.
pub fn caption_frame_schedule_for_caption_track(
    cues: &[CaptionCueView],
    fps: f64,
    caption_track_id: Option<&str>,
) -> Result<BTreeMap<u64, Cc608Pair>, String> {
    caption_frame_schedule(
        &pick_caption_track_cloned(cues, caption_track_id),
        fps,
    )
}

// ---------------------------------------------------------------------------
// Style presets (panel cards + model mapping)
// ---------------------------------------------------------------------------

/// Caption style presets (the panel's three style cards). Selecting one
/// records the choice in [`CaptionsPanelState::style_preset`] and, via
/// [`CaptionsPanelState::apply_style_card_to_selected`] /
/// [`CaptionsPanelState::apply_style_card_to_batch`], queues it in
/// `pending_style_cards` for the selected/batch cue(s); the model-side
/// mapping is [`style_card_to_model`] / [`apply_style_card`].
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

/// Map a style card onto the persistence model (`model::Subtitle::style`
/// is `Option<model::SubtitleStyle>` — a custom struct, not JSON), returning
/// the bare style value. Only the five required fields are set (font
/// family/size, text colour, background colour, position `bottom`); every
/// optional field is `None` and `extra` is empty.
///
/// Values: `Minimal`/`Bold` are verbatim from web core's
/// `SUBTITLE_STYLE_PRESETS` in `packages/core/src/text/subtitle-engine.ts`
/// (Roboto 22 white/transparent; Impact 32 `#ffff00` on
/// `rgba(0, 0, 0, 0.8)`). `Pop` has no core preset, so it takes the web
/// `pop-words` reference colours from `reference-caption-style.ts`
/// (Inter base, `#111111` on `#f5d547`) at size 28. Pure.
pub fn style_card_to_model(card: CaptionStylePreset) -> model::SubtitleStyle {
    let (font_family, font_size, color, background_color) = match card {
        CaptionStylePreset::Pop => ("Inter", 28.0, "#111111", "#f5d547"),
        CaptionStylePreset::Minimal => ("Roboto", 22.0, "#ffffff", "transparent"),
        CaptionStylePreset::Bold => ("Impact", 32.0, "#ffff00", "rgba(0, 0, 0, 0.8)"),
    };
    model::SubtitleStyle {
        font_family: font_family.to_string(),
        font_size,
        color: color.to_string(),
        background_color: background_color.to_string(),
        position: "bottom".to_string(),
        highlight_color: None,
        upcoming_color: None,
        stroke_color: None,
        stroke_width: None,
        shadow_color: None,
        shadow_blur: None,
        shadow_offset_x: None,
        shadow_offset_y: None,
        box_padding_x: None,
        box_padding_y: None,
        box_radius: None,
        safe_margin: None,
        extra: BTreeMap::new(),
    }
}

/// Apply a style card to a persistence-model subtitle: `style` is replaced
/// wholesale with [`style_card_to_model`] (so any previous optional fields
/// or `extra` entries on the old style are dropped); every other field of
/// `subtitle` is untouched.
pub fn apply_style_card(subtitle: &mut model::Subtitle, card: CaptionStylePreset) {
    subtitle.style = Some(style_card_to_model(card));
}

/// Index into [`CaptionStylePreset::ALL`] of the card whose mapped fields
/// match `subtitle.style`, or `None` when the subtitle has no style or its
/// style matches no card. Matching compares only the fields
/// [`style_card_to_model`] sets (font family/size, colours, position,
/// `font_size` by exact `==` of the mapped literal), so a style that adds
/// optional fields (stroke, shadow, ...) on top of a card's core fields
/// still reports that card.
pub fn style_card_selected_index(subtitle: &model::Subtitle) -> Option<usize> {
    let style = subtitle.style.as_ref()?;
    CaptionStylePreset::ALL.iter().position(|&card| {
        let mapped = style_card_to_model(card);
        style.font_family == mapped.font_family
            && style.font_size == mapped.font_size
            && style.color == mapped.color
            && style.background_color == mapped.background_color
            && style.position == mapped.position
    })
}

/// Apply a style card to every cue in `batch`, returning how many cues
/// were styled. `batch` is treated as a set: it is sorted and deduplicated
/// internally, indices outside `cues` are skipped (never panics), and the
/// remaining cues get [`apply_style_card`]. Pure index semantics, matching
/// [`apply_captions_to_model`]'s positional pairing.
pub fn apply_style_to_batch(
    cues: &mut [model::Subtitle],
    batch: &[usize],
    card: CaptionStylePreset,
) -> usize {
    let mut indices: Vec<usize> = batch.to_vec();
    indices.sort_unstable();
    indices.dedup();
    let mut applied = 0usize;
    for index in indices {
        if let Some(subtitle) = cues.get_mut(index) {
            apply_style_card(subtitle, card);
            applied += 1;
        }
    }
    applied
}

// ---------------------------------------------------------------------------
// Panel state
// ---------------------------------------------------------------------------

/// State for the captions panel prototype: the cue list, the selected cue
/// index, the chosen style preset, the draft text for the
/// add-at-playhead row, the find & replace options/replacement, and
/// the ASS export style (`ass_style`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CaptionsPanelState {
    pub cues: Vec<CaptionCueView>,
    /// Index into `cues` of the selected cue, if any. Mutating methods on
    /// this type keep it in bounds (it follows the cue across sorts and is
    /// clamped/cleared on delete), but because the fields are `pub` direct
    /// external mutation of `cues`/`selected` can leave it stale — accessors
    /// guard with `.get()`/bounds checks.
    pub selected: Option<usize>,
    /// Batch (multi) selection: cue indices ticked via the cue-list
    /// checkboxes, kept sorted ascending and deduplicated by
    /// [`Self::toggle_batch_select`]. Additive to — never replaces — the
    /// single [`Self::selected`] index above. Like `selected`, indices
    /// are plain positions into `cues`: direct external mutation of
    /// `cues` can leave them stale; consumers skip out-of-bounds entries
    /// (see [`Self::apply_style_card_to_batch`]).
    pub batch_selection: Vec<usize>,
    pub style_preset: CaptionStylePreset,
    /// Style cards queued against cue indices by the style row (see
    /// [`Self::apply_style_card_to_selected`]), keyed by cue index at
    /// click time. The view's carried `style` is read-only and is *not*
    /// updated when a card is queued here, so this remains the
    /// panel-side bridge to `model::Subtitle::style`: the integrator
    /// consumes it on `take_changed()` via
    /// [`Self::apply_pending_style_cards`] (app.rs follow-up), then
    /// [`Self::clear_pending_style_cards`]. Out-of-bounds keys are
    /// skipped when applied.
    pub pending_style_cards: BTreeMap<usize, CaptionStylePreset>,
    /// Draft text for the next added cue; blank falls back to
    /// [`DEFAULT_NEW_CUE_TEXT`]. Cleared after a successful add.
    pub draft_text: String,
    /// Find options for the panel's find row: `caption_search.query`
    /// is the search text, plus the match-case / whole-word toggles
    /// (web defaults both off). See [`CaptionSearchOptions`].
    pub caption_search: CaptionSearchOptions,
    /// Replacement draft for "Replace all"; inserted verbatim (never
    /// trimmed) by [`Self::replace_all_matches`], so empty deletes the
    /// matched text. Mirrors web's `replacement` state
    /// (`CaptionEditorPanel.tsx:62`).
    pub replacement: String,
    /// ASS export style used by the panel's "Copy ASS" button (via
    /// [`CaptionsPanelState::copy_ass_text`], i.e. [`build_ass_with_style`]
    /// or its per-track variant under an active filter; it sanitizes
    /// internally). The default
    /// is the former fixed T722 style (`AssStyle::default()`): an
    /// untouched panel defers to each cue's carried style there (T2988),
    /// so unstyled cues copy byte-identical output to the old
    /// `build_ass`. The export row edits `font_size` only — note that
    /// dragging it off 48 makes this an *explicit* (non-default) panel
    /// style, which then wins over every per-cue style in burn-in /
    /// Copy ASS (see [`build_ass_with_style`]'s precedence rule); drag
    /// it back to the sanitized default to restore per-cue styling.
    pub ass_style: AssStyle,
    /// Display track filter (T3015): `None` shows every cue; a
    /// non-empty `Some(id)` shows only cues whose carried
    /// `caption_track_id` is exactly `Some(id)` (the
    /// [`pick_caption_track`] rule). Preferred writes go through
    /// [`Self::set_track_filter`], which trims/caps the id and
    /// normalizes empty to `None`; direct `pub` assignment bypasses
    /// that, so derivation always re-sanitizes on read via
    /// [`Self::sanitized_track_filter`] (a directly assigned
    /// `Some("")`/`Some("  es  ")` therefore reads as all/`"es"`).
    ///
    /// Display-only by design (the T3015 edit-mapping decision):
    /// `cues` stays the full flattened list and every mutating
    /// operation keeps addressing it by full-list index —
    /// [`Self::selected`], [`Self::batch_selection`] and
    /// `pending_style_cards` are all full-list indices, and the
    /// integrator's write-back ([`apply_captions_to_model`] over the
    /// full `cues`) is positional, so passing it a filtered slice
    /// would remap model-only fields onto the wrong subtitles and
    /// truncate the hidden tracks away. [`CaptionCueView`] carries no
    /// cue id, so there is no id lookup to fall back on; the
    /// original index is the identity the panel edits by. Changing
    /// the filter never sets [`Self::changed`] (panel-only field, like
    /// `ass_style`) and never clears the selection/batch: a selected
    /// cue on another track simply has no editor until the filter
    /// changes back (see [`render_captions_panel`]). T3079 exception:
    /// the Copy SRT/VTT/ASS derivations follow this filter
    /// ([`Self::copy_srt_text`] et al.); find/replace and QC do not.
    pub track_filter: Option<String>,
    /// Whether `cues` was actually mutated through this panel's
    /// methods or render edits since seeding ([`Self::from_model`] /
    /// `Default` start clean) or the last [`Self::take_changed`] /
    /// [`Self::mark_clean`]. Set only on an actual value change:
    /// successful add/delete/split/merge, a shift/nudge that moved a
    /// time, a sort/trim/replace whose snapshot differs, a text
    /// edit to a different string, and a style card queued for a cue
    /// whose pending card differs. Selection-only moves (including batch
    /// toggles) and panel-only fields (`draft_text`, find/replacement,
    /// `style_preset` on its own, `ass_style`, `track_filter`) never set it. `pub` like
    /// the other fields here, but
    /// prefer [`Self::has_changed`] / [`Self::take_changed`]; direct
    /// mutation of the pub `cues` vec bypasses this flag by design.
    pub changed: bool,
}

impl CaptionsPanelState {
    /// Panel state seeded from persistence-model subtitles (converted via
    /// [`views_from_model`] and sorted by start).
    ///
    /// This deliberately seeds **all tracks flattened** into one sorted
    /// list (the long-standing panel behaviour, with its positional
    /// write-back hazards documented on [`apply_captions_to_model`]);
    /// T3011 does not change it, and the T3015 track selector does not
    /// either — it filters the display over this flattened list (see
    /// [`Self::display_cue_indices`]) with `track_filter: None`.
    /// Per-track seeding is available via
    /// [`Self::from_model_for_caption_track`], but seeding a filtered
    /// vec into the panel is unsafe for the positional write-back
    /// (other tracks would truncate), so the selector never reseeds.
    pub fn from_model(subtitles: &[model::Subtitle]) -> Self {
        Self::from_model_for_caption_track(subtitles, None)
    }

    /// Panel state seeded from one caption track's subtitles (converted
    /// via [`views_from_model_for_caption_track`] and sorted by start,
    /// otherwise identical to [`Self::from_model`]):
    /// `None`/`Some("")` is exactly [`Self::from_model`] (flattened);
    /// a non-empty `Some(id)` seeds only that track's cues. Seeding
    /// starts clean (`changed: false`) like [`Self::from_model`], and
    /// records the (sanitized) seed track as the initial
    /// [`Self::track_filter`] so the display filter matches the seeded
    /// cues (`None`/`Some("")` flatten to all-tracks). The panel
    /// selector UI does not call this (it filters in place over the
    /// flattened [`Self::from_model`] seeding). Pure.
    pub fn from_model_for_caption_track(
        subtitles: &[model::Subtitle],
        caption_track_id: Option<&str>,
    ) -> Self {
        let mut cues = views_from_model_for_caption_track(subtitles, caption_track_id);
        sort_cues(&mut cues);
        Self {
            cues,
            selected: None,
            batch_selection: Vec::new(),
            style_preset: CaptionStylePreset::default(),
            pending_style_cards: BTreeMap::new(),
            draft_text: String::new(),
            caption_search: CaptionSearchOptions::default(),
            replacement: String::new(),
            ass_style: AssStyle::default(),
            track_filter: sanitize_caption_track_filter(caption_track_id),
            changed: false,
        }
    }

    /// This panel's cues of one caption track, in panel order:
    /// [`pick_caption_track`] over [`Self::cues`]. The panel list
    /// itself stays flattened (see [`Self::from_model`]); this is the
    /// derivation a per-track consumer (export/QC) uses without
    /// reseeding. `None`/`Some("")` returns every cue. Pure.
    pub fn cues_for_caption_track(
        &self,
        caption_track_id: Option<&str>,
    ) -> Vec<&CaptionCueView> {
        pick_caption_track(&self.cues, caption_track_id)
    }

    /// Distinct caption tracks among this panel's cues, sorted by
    /// track id (byte order; `""` first): the view-side counterpart of
    /// [`list_caption_tracks`] feeding the header track selector.
    /// `language` is always `None` (the view carries no language);
    /// use [`list_caption_tracks`] on the model subtitles for language
    /// summaries. Pure.
    pub fn caption_tracks(&self) -> Vec<CaptionTrackSummary> {
        let mut tracks: BTreeMap<String, CaptionTrackSummary> = BTreeMap::new();
        for cue in &self.cues {
            let id = cue.caption_track_id.clone().unwrap_or_default();
            let entry = tracks
                .entry(id.clone())
                .or_insert_with(|| CaptionTrackSummary {
                    id,
                    language: None,
                    cue_count: 0,
                });
            entry.cue_count += 1;
        }
        tracks.into_values().collect()
    }

    /// Tracks the header selector offers (T3015): [`Self::caption_tracks`]
    /// minus the default track (`id == ""`, untagged/empty-tagged
    /// cues). The default track is deliberately not selectable on its
    /// own: under [`pick_caption_track`]'s native rule `Some("")`
    /// selects *every* cue (see its docs — there is no selector value
    /// for default-track-only), so untagged cues are reachable only
    /// under All tracks (`None`). Sorted by track id, like
    /// [`Self::caption_tracks`]. Pure.
    pub fn selectable_caption_tracks(&self) -> Vec<CaptionTrackSummary> {
        self.caption_tracks()
            .into_iter()
            .filter(|track| !track.id.is_empty())
            .collect()
    }

    /// Set the display track filter (T3015), sanitized: trimmed,
    /// capped at [`MAX_CAPTION_TRACK_FILTER_LEN`] chars, and
    /// empty/whitespace/`None` normalized to `None` (all tracks).
    /// Returns the sanitized value now stored. Never touches `cues`,
    /// the selection/batch, or [`Self::changed`] (panel-only field) —
    /// a selected cue on another track is retained and its editor
    /// reappears when the filter changes back. Note an existing cue
    /// id longer than the cap (or with edge whitespace) would be
    /// mangled by the cap/trim and then match no cue; real ids are
    /// short, and the cap guards direct setter input, not selector
    /// data (see [`MAX_CAPTION_TRACK_FILTER_LEN`]).
    pub fn set_track_filter(&mut self, filter: Option<&str>) -> Option<String> {
        self.track_filter = sanitize_caption_track_filter(filter);
        self.track_filter.clone()
    }

    /// Clear the display track filter back to all tracks (`None`).
    /// Selection-only in effect: never sets [`Self::changed`].
    pub fn clear_track_filter(&mut self) {
        self.track_filter = None;
    }

    /// The stored [`Self::track_filter`] re-sanitized on read
    /// (trim/cap/empty-to-`None`, as [`Self::set_track_filter`]), so a
    /// direct `pub` field assignment bypassing the setter still
    /// derives correctly. Pure.
    pub fn sanitized_track_filter(&self) -> Option<String> {
        sanitize_caption_track_filter(self.track_filter.as_deref())
    }

    /// Indices into [`Self::cues`] of the cues the panel displays
    /// under the current [`Self::sanitized_track_filter`] (T3015), in
    /// panel order: the index-preserving form of
    /// [`pick_caption_track`] (same `caption_track_matches` predicate
    /// it applies, enumerated over `cues` so each visible row keeps
    /// its original index — the identity every panel edit and the
    /// positional [`apply_captions_to_model`] write-back address).
    /// `None` (all tracks) yields `0..cues.len()`. Pure.
    pub fn display_cue_indices(&self) -> Vec<usize> {
        let filter = self.sanitized_track_filter();
        self.cues
            .iter()
            .enumerate()
            .filter(|(_, cue)| {
                caption_track_matches(cue.caption_track_id.as_deref(), filter.as_deref())
            })
            .map(|(index, _)| index)
            .collect()
    }

    /// The cues the panel displays under the current track filter
    /// (T3015), in panel order: [`Self::display_cue_indices`] resolved
    /// against [`Self::cues`]. Identical in content/order to
    /// [`pick_caption_track`] over `cues` with the sanitized filter
    /// (the tests pin this equivalence). Pure.
    pub fn display_cues(&self) -> Vec<&CaptionCueView> {
        self.display_cue_indices()
            .into_iter()
            .map(|index| &self.cues[index])
            .collect()
    }

    /// SRT text for the panel's "Copy SRT" action (T3079): the exact
    /// string the handler passes to `ui.ctx().copy_text`. With a
    /// non-empty [`Self::sanitized_track_filter`], [`build_srt_for_caption_track`]
    /// over the full [`Self::cues`] (numbering restarts over the picked
    /// track); with no filter, the legacy [`build_srt`] over the whole
    /// list, byte-identical to before. Hidden cues are *not* filtered
    /// (the SRT builder never filtered them). Pure: copies no
    /// clipboard text itself and never sets [`Self::changed`].
    pub fn copy_srt_text(&self) -> String {
        match self.sanitized_track_filter() {
            Some(track_id) => build_srt_for_caption_track(&self.cues, Some(&track_id)),
            None => build_srt(&self.cues),
        }
    }

    /// WebVTT text for the panel's "Copy VTT" action (T3079): see
    /// [`Self::copy_srt_text`] — [`build_vtt_for_caption_track`] under
    /// an active sanitized filter, else legacy [`build_vtt`] over the
    /// whole list byte-identically. Hidden cues are not filtered (the
    /// VTT builder never filtered them). Pure.
    pub fn copy_vtt_text(&self) -> String {
        match self.sanitized_track_filter() {
            Some(track_id) => build_vtt_for_caption_track(&self.cues, Some(&track_id)),
            None => build_vtt(&self.cues),
        }
    }

    /// ASS text for the panel's "Copy ASS" action (T3079): see
    /// [`Self::copy_srt_text`] — [`build_ass_with_style_for_caption_track`]
    /// with [`Self::ass_style`] under an active sanitized filter, else
    /// legacy [`build_ass_with_style`] with that style over the whole
    /// list byte-identically (style precedence unchanged). Unlike
    /// SRT/VTT, hidden cues *are* skipped (inside the ASS builder,
    /// after track picking). Pure.
    pub fn copy_ass_text(&self) -> String {
        match self.sanitized_track_filter() {
            Some(track_id) => build_ass_with_style_for_caption_track(
                &self.cues,
                &self.ass_style,
                Some(&track_id),
            ),
            None => build_ass_with_style(&self.cues, &self.ass_style),
        }
    }

    /// Whether the cue at full-list `index` is shown under the current
    /// track filter (T3015): `false` when out of bounds. Pure.
    pub fn is_cue_displayed(&self, index: usize) -> bool {
        let filter = self.sanitized_track_filter();
        match self.cues.get(index) {
            Some(cue) => {
                caption_track_matches(cue.caption_track_id.as_deref(), filter.as_deref())
            }
            None => false,
        }
    }

    /// Whether the selected cue (if any) is shown under the current
    /// track filter (T3015); `false` with no/out-of-bounds selection.
    /// Pure.
    pub fn selected_is_displayed(&self) -> bool {
        match self.selected {
            Some(index) => self.is_cue_displayed(index),
            None => false,
        }
    }

    /// Whether "Merge with next" may run on the selected cue under the
    /// current track filter (T3015): the selection must be displayed
    /// and its next *displayed* cue must be the immediately following
    /// cue in the full list (`selected + 1`). [`merge_cues`] requires
    /// exactly adjacent indices and warns that merging across tracks
    /// is the caller's error (the left track id wins), so under a
    /// filter the panel gates the button to the same-track adjacency
    /// case instead of merging into the next full-list cue when that
    /// cue is on another track. With no filter this is exactly "a
    /// next cue exists". Pure.
    pub fn can_merge_selected_with_next_in_display(&self) -> bool {
        let Some(selected) = self.selected else {
            return false;
        };
        if !self.is_cue_displayed(selected) {
            return false;
        }
        let display = self.display_cue_indices();
        match display.iter().position(|&index| index == selected) {
            Some(position) => display.get(position + 1) == Some(&(selected + 1)),
            None => false,
        }
    }

    /// Whether `cues` actually changed since seeding or the last
    /// [`Self::take_changed`] / [`Self::mark_clean`] (see the `changed`
    /// field docs for exactly which ops set it).
    pub fn has_changed(&self) -> bool {
        self.changed
    }

    /// Return the [`Self::has_changed`] flag and clear it, so the
    /// integrator can poll once per frame after rendering: on `true`,
    /// write back via [`apply_captions_to_model`] and mark the project
    /// dirty; the flag stays clean until the next actual cue edit.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// Clear the [`Self::has_changed`] flag without reporting it (e.g.
    /// after an integrator-side write-back done some other way).
    pub fn mark_clean(&mut self) {
        self.changed = false;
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

    /// Toggle `index` in the batch selection, returning whether it is
    /// selected afterwards. Maintains [`Self::batch_selection`] sorted
    /// ascending with no duplicates (assuming it started valid/empty, as
    /// seeding leaves it). An out-of-bounds `index` changes nothing and
    /// reports its current membership (`false` for a normally maintained
    /// batch). Never touches the single [`Self::selected`] index or the
    /// `changed` flag (selection-only).
    pub fn toggle_batch_select(&mut self, index: usize) -> bool {
        if index >= self.cues.len() {
            return self.batch_selection.contains(&index);
        }
        match self.batch_selection.binary_search(&index) {
            Ok(pos) => {
                self.batch_selection.remove(pos);
                false
            }
            Err(pos) => {
                self.batch_selection.insert(pos, index);
                true
            }
        }
    }

    /// Whether `index` is currently in the batch selection.
    pub fn is_batch_selected(&self, index: usize) -> bool {
        self.batch_selection.contains(&index)
    }

    /// Number of indices in [`Self::batch_selection`] (raw length; direct
    /// external mutation of `cues` can leave stale out-of-bounds entries
    /// counted here until [`Self::clear_batch`] — batch consumers skip
    /// them).
    pub fn batch_count(&self) -> usize {
        self.batch_selection.len()
    }

    /// Empty the batch selection. The single [`Self::selected`] index and
    /// any queued `pending_style_cards` are left untouched.
    pub fn clear_batch(&mut self) {
        self.batch_selection.clear();
    }

    /// Queue `card` for the selected cue (see the `pending_style_cards`
    /// field docs) and record it as the current [`Self::style_preset`].
    /// Returns `false` (preset still recorded) when nothing valid is
    /// selected; a stale out-of-bounds selection is cleared, matching
    /// [`Self::update_selected_text`]. Sets `changed` only when the queued
    /// card for that cue actually differs from the card already queued.
    pub fn apply_style_card_to_selected(&mut self, card: CaptionStylePreset) -> bool {
        self.style_preset = card;
        let idx = match self.selected.filter(|idx| *idx < self.cues.len()) {
            Some(idx) => idx,
            None => {
                self.selected = None;
                return false;
            }
        };
        if self.pending_style_cards.get(&idx) != Some(&card) {
            self.pending_style_cards.insert(idx, card);
            self.changed = true;
        }
        true
    }

    /// Queue `card` for every in-bounds cue in [`Self::batch_selection`]
    /// (deduplicated; out-of-bounds entries skipped) and record it as the
    /// current [`Self::style_preset`]. Returns how many distinct cues were
    /// queued. Sets `changed` only when at least one cue's queued card
    /// actually differs from the card already queued for it.
    pub fn apply_style_card_to_batch(&mut self, card: CaptionStylePreset) -> usize {
        self.style_preset = card;
        let mut indices: Vec<usize> = self
            .batch_selection
            .iter()
            .copied()
            .filter(|&idx| idx < self.cues.len())
            .collect();
        indices.sort_unstable();
        indices.dedup();
        let mut applied = 0usize;
        for idx in indices {
            if self.pending_style_cards.get(&idx) != Some(&card) {
                self.pending_style_cards.insert(idx, card);
                self.changed = true;
            }
            applied += 1;
        }
        applied
    }

    /// Apply every queued pending style card onto `subtitles` (model
    /// side, via [`apply_style_card`]), skipping out-of-bounds cue indices
    /// and returning how many subtitles were styled. Pure read of the
    /// queue — clear it afterwards with
    /// [`Self::clear_pending_style_cards`]. Integrator follow-up: the
    /// app's captions window calls this on `take_changed()` alongside
    /// `apply_captions_to_model` (which itself preserves the old style).
    pub fn apply_pending_style_cards(&self, subtitles: &mut [model::Subtitle]) -> usize {
        let mut applied = 0usize;
        for (&idx, &card) in &self.pending_style_cards {
            if let Some(subtitle) = subtitles.get_mut(idx) {
                apply_style_card(subtitle, card);
                applied += 1;
            }
        }
        applied
    }

    /// Drop all queued pending style cards without applying them.
    pub fn clear_pending_style_cards(&mut self) {
        self.pending_style_cards.clear();
    }

    /// Replace the selected cue's text (the panel's edit field writes
    /// straight into the cue). Returns `false` when nothing valid is
    /// selected. Sets [`Self::changed`] only when the new text actually
    /// differs from the cue's current text; re-committing the same
    /// text returns `true` (valid selection) but stays clean.
    pub fn update_selected_text(&mut self, text: impl Into<String>) -> bool {
        let text = text.into();
        let differs = match self.selected.and_then(|idx| self.cues.get_mut(idx)) {
            Some(cue) => {
                let differs = cue.text != text;
                if differs {
                    cue.text = text;
                }
                differs
            }
            None => return false,
        };
        if differs {
            self.changed = true;
        }
        true
    }

    /// Add a cue at the playhead using `draft_text` (or
    /// [`DEFAULT_NEW_CUE_TEXT`] when blank), end clamped to the next cue
    /// via [`make_caption_at_playhead`]; the new cue becomes the selection
    /// and the draft is cleared. Returns the new cue. The selection tracks
    /// the inserted cue by its pre-sort index (not by value equality), so a
    /// duplicate of an existing cue selects the new copy, not the first
    /// equal one. Under an active track filter (T3015) the new cue is
    /// tagged with the sanitized filter id before insertion, so it
    /// lands on the displayed track (and stays selectable/visible);
    /// with no filter it keeps [`make_caption_at_playhead`]'s untagged
    /// default-track landing.
    pub fn add_caption_at_playhead(&mut self, playhead_sec: f64) -> CaptionCueView {
        let text = if self.draft_text.trim().is_empty() {
            DEFAULT_NEW_CUE_TEXT.to_string()
        } else {
            self.draft_text.clone()
        };
        let mut cue = make_caption_at_playhead(playhead_sec, text, &self.cues);
        if let Some(track_id) = self.sanitized_track_filter() {
            cue.caption_track_id = Some(track_id);
        }
        self.cues.push(cue.clone());
        let inserted_idx = self.cues.len() - 1;
        let order = sorted_order(&self.cues);
        self.selected = order.iter().position(|&idx| idx == inserted_idx);
        validated_apply_order(&mut self.cues, &order);
        self.draft_text.clear();
        self.changed = true;
        cue
    }

    /// Delete the selected cue and return it (`None` when nothing valid is
    /// selected; a stale out-of-bounds selection is cleared in that case).
    /// Selection moves to the cue that took the deleted cue's index, or to
    /// the new last cue, or `None` when the list is empty.
    pub fn delete_selected(&mut self) -> Option<CaptionCueView> {
        let idx = match self.selected.filter(|idx| *idx < self.cues.len()) {
            Some(idx) => idx,
            None => {
                self.selected = None;
                return None;
            }
        };
        let removed = delete_cue(&mut self.cues, idx)?;
        self.changed = true;
        self.selected = if self.cues.is_empty() {
            None
        } else if idx < self.cues.len() {
            Some(idx)
        } else {
            Some(self.cues.len() - 1)
        };
        Some(removed)
    }

    /// Sort the cue list by start (see [`sort_cues`]). The selection follows
    /// the selected cue to its new index (tracked by pre-sort index, so
    /// identical duplicates stay distinct); a stale out-of-bounds selection
    /// is cleared.
    pub fn sort_cues(&mut self) {
        let before = self.cues.clone();
        let selected = self.selected.filter(|idx| *idx < self.cues.len());
        let order = sorted_order(&self.cues);
        self.selected = selected.and_then(|idx| order.iter().position(|&i| i == idx));
        validated_apply_order(&mut self.cues, &order);
        if !same_cues(&self.cues, &before) {
            self.changed = true;
        }
    }

    /// Shift every cue by `delta_sec` (see [`shift_cues`] for the
    /// per-cue clamp-at-zero semantics), returning the shifted count.
    /// The cue count and order are unchanged, so a valid selection
    /// stays exactly as-is; a stale out-of-bounds selection is cleared
    /// (as in [`Self::delete_selected`]). An invalid delta shifts
    /// nothing and returns `0`.
    pub fn shift_cues(&mut self, delta_sec: f64) -> usize {
        let selected = self.selected.filter(|idx| *idx < self.cues.len());
        let shifted = shift_cues(&mut self.cues, delta_sec);
        self.selected = selected;
        if shifted > 0 {
            self.changed = true;
        }
        shifted
    }

    /// Shift only the selected cue by `delta_sec` (both edges, same
    /// per-cue applied-delta clamp as [`shift_cues`]), returning `true`
    /// iff the selected cue actually moved. The cue count and order
    /// are unchanged, so the selection index stays valid and is kept
    /// as-is; a stale out-of-bounds selection is cleared and reported
    /// as `false`, as is having no selection.
    pub fn shift_selected(&mut self, delta_sec: f64) -> bool {
        let idx = match self.selected.filter(|idx| *idx < self.cues.len()) {
            Some(idx) => idx,
            None => {
                self.selected = None;
                return false;
            }
        };
        let shifted = shift_cues(&mut self.cues[idx..idx + 1], delta_sec) == 1;
        if shifted {
            self.changed = true;
        }
        shifted
    }

    /// Nudge one edge of the selected cue (see [`nudge_cue_times`]),
    /// returning `true` iff that edge actually changed. A stale
    /// out-of-bounds selection is cleared and reported as `false`, as
    /// is having no selection; a valid selection is kept as-is (the
    /// cue count and order are unchanged).
    pub fn nudge_selected_edge(&mut self, edge: CueEdge, delta_sec: f64) -> bool {
        let idx = match self.selected.filter(|idx| *idx < self.cues.len()) {
            Some(idx) => idx,
            None => {
                self.selected = None;
                return false;
            }
        };
        let nudged = nudge_cue_times(&mut self.cues[idx], edge, delta_sec);
        if nudged {
            self.changed = true;
        }
        nudged
    }

    /// Split the selected cue at `playhead_sec` (see [`split_cue_at`]),
    /// returning `true` iff the split happened. On success the selection
    /// is clamped to the left half: it stays at the split cue's index
    /// (the right half is the new cue at `index + 1`). A playhead on or
    /// outside the selected cue's edges (or non-finite) is a `false`
    /// no-op with the cues untouched and a valid selection kept. No
    /// selection reports `false`; a stale out-of-bounds selection is
    /// cleared and reported as `false` (the [`Self::nudge_selected_edge`]
    /// pattern).
    pub fn split_selected_at_playhead(&mut self, playhead_sec: f64) -> bool {
        let idx = match self.selected.filter(|idx| *idx < self.cues.len()) {
            Some(idx) => idx,
            None => {
                self.selected = None;
                return false;
            }
        };
        let split = split_cue_at(&mut self.cues, idx, playhead_sec);
        if split {
            // Left half keeps the split cue's index, so the selection
            // is already clamped onto it.
            self.selected = Some(idx);
            self.changed = true;
        }
        split
    }

    /// Merge the selected cue with the next cue (see [`merge_cues`]),
    /// returning `true` iff the merge happened. On success the selection
    /// stays on the merged cue's index (it keeps the left cue's index;
    /// the right cue is removed). No selection reports `false`; a stale
    /// out-of-bounds selection is cleared and reported as `false` (the
    /// [`Self::split_selected_at_playhead`] pattern). Selecting the last
    /// cue has no next cue to merge with, so it is a `false` no-op with
    /// the cues untouched and the (valid) selection kept.
    pub fn merge_selected_with_next(&mut self) -> bool {
        let idx = match self.selected.filter(|idx| *idx < self.cues.len()) {
            Some(idx) => idx,
            None => {
                self.selected = None;
                return false;
            }
        };
        let merged = merge_cues(&mut self.cues, idx, idx + 1);
        if merged {
            // The merged cue keeps the left cue's index, so the selection
            // is already on it.
            self.selected = Some(idx);
            self.changed = true;
        }
        merged
    }

    /// Trim the cue list to `[range_start, range_end]` (see
    /// [`trim_cues_to_range`]), returning how many cues were removed.
    /// Selection follows [`Self::delete_selected`]'s clamp pattern: a
    /// previously valid selection is kept at its numeric index clamped
    /// to the new last cue (`None` when the list is now empty) — it is
    /// *not* tracked to the same cue across removals — while a stale
    /// out-of-bounds selection is cleared outright. An invalid range
    /// is a complete no-op (`0`, cues and selection untouched).
    pub fn trim_cues_to_range(&mut self, range_start: f64, range_end: f64) -> usize {
        if sanitized_trim_range(range_start, range_end).is_none() {
            return 0;
        }
        let before = self.cues.clone();
        let selected = self.selected.filter(|idx| *idx < self.cues.len());
        let removed = trim_cues_to_range(&mut self.cues, range_start, range_end);
        self.selected = match selected {
            Some(idx) if !self.cues.is_empty() => Some(idx.min(self.cues.len() - 1)),
            _ => None,
        };
        // A clamp-only trim removes nothing yet still changes times, so
        // compare the snapshot rather than trusting `removed` alone.
        if !same_cues(&self.cues, &before) {
            self.changed = true;
        }
        removed
    }

    /// The panel's current search text (`caption_search.query`).
    pub fn search_query(&self) -> &str {
        &self.caption_search.query
    }

    /// Total occurrences of the current find options across all cue
    /// texts (see [`count_caption_matches`]); `0` for an empty query.
    pub fn caption_match_count(&self) -> usize {
        count_caption_matches(&self.cues, &self.caption_search)
    }

    /// `(total occurrences, cues containing at least one)` for the
    /// current find options — the web count label's
    /// `"{m} matches in {k} captions"` pair
    /// (`CaptionEditorPanel.tsx:104-105,253`).
    pub fn find_totals(&self) -> (usize, usize) {
        let mut matches = 0usize;
        let mut cues = 0usize;
        for cue in &self.cues {
            let count = caption_search_occurrences(&cue.text, &self.caption_search).len();
            if count > 0 {
                cues += 1;
                matches += count;
            }
        }
        (matches, cues)
    }

    /// Replace every current match with `replacement` (verbatim, via
    /// [`replace_caption_matches`]), returning the replaced count.
    /// Cue count, order, times and speakers never change, so a valid
    /// selection index stays exactly as-is; a stale out-of-bounds
    /// selection is cleared (the [`Self::shift_cues`] /
    /// [`Self::trim_cues_to_range`] pattern). An empty query replaces
    /// nothing and returns `0`.
    pub fn replace_all_matches(&mut self) -> usize {
        let before = self.cues.clone();
        let selected = self.selected.filter(|idx| *idx < self.cues.len());
        let opts = self.caption_search.sanitized();
        let replacement = self.replacement.clone();
        let replaced = replace_caption_matches(&mut self.cues, &opts, &replacement);
        self.selected = selected;
        // `replaced > 0` with replacement == query leaves every text
        // identical, so gate on the snapshot, not the count alone.
        if !same_cues(&self.cues, &before) {
            self.changed = true;
        }
        replaced
    }

    /// Render the panel into `ui`; see [`render_captions_panel`].
    pub fn ui(&mut self, ui: &mut Ui, playhead_sec: f64) -> Option<f64> {
        render_captions_panel(ui, self, playhead_sec)
    }
}

// ---------------------------------------------------------------------------
// Panel rendering
// ---------------------------------------------------------------------------

/// User-visible hint under the export row's ASS font-size drag (T2994,
/// from the T2988 precedence note): font size is the panel's only ASS
/// style control, so any value off the sanitized default ([`ASS_FONT_SIZE`],
/// 48) makes the panel style explicit and overrides per-cue styles in
/// [`build_ass_with_style`]; untouched defers to per-cue styles.
const ASS_FONT_SIZE_HINT: &str = "Font size is the only panel style control; \
    any value off 48 overrides per-cue styles. \
    Untouched = per-cue styles burn in.";

/// Render the captions panel: track-selector row (T3015: "All tracks"
/// plus each selectable track id from
/// [`CaptionsPanelState::selectable_caption_tracks`], writing
/// [`CaptionsPanelState::track_filter`] through its sanitized setter;
/// the cue list and selected-cue editor below then show only that
/// track's cues, still addressed by full-list index — see
/// [`CaptionsPanelState::display_cue_indices`]), style-preset row,
/// draft + "Add caption at
/// playhead" row, the find & replace row (find field, match-case /
/// whole-word checkboxes, `"{m} matches in {k} captions"` count label,
/// replacement field and "Replace all" button over
/// [`CaptionsPanelState::caption_search`] / `replacement`, applying
/// [`CaptionsPanelState::replace_all_matches`]), the cue list (per-cue
/// vertical block: a small weak meta line with the speaker (when
/// non-blank) and precise `start → end` times via [`cue_meta_label`],
/// above the cue text; clicking the text selects it), and — for the
/// selected cue — a multiline text edit field, Split/Merge/Nudge-left/
/// Nudge-right buttons, plus "Delete cue" (each cue-list row also carries
/// a batch-selection checkbox bound to
/// [`CaptionsPanelState::toggle_batch_select`], and clicking a style card
/// queues that card for the batch when one is ticked, else the selected
/// cue). A final export row copies cues as SRT, WebVTT, or ASS
/// ("Copy SRT" / "Copy VTT" / "Copy ASS") to the clipboard via
/// `ui.ctx().copy_text`, deriving each text from
/// [`CaptionsPanelState::copy_srt_text`] / `copy_vtt_text` /
/// `copy_ass_text`: under an active sanitized track filter (T3079)
/// only that track copies, with no filter the legacy whole-list
/// output is byte-identical. Find/replace above and the QC section
/// below remain whole-list regardless of the filter. The row also
/// carries an ASS font-size drag value over
/// [`CaptionsPanelState::ass_style`]. A
/// small weak `ASS_FONT_SIZE_HINT` line under the row spells out that
/// font size is the panel's only style control and that any value off
/// 48 overrides per-cue styles (untouched defers to them). A
/// stateless caption-QC section ([`render_caption_qc_section`]) closes
/// the panel.
///
/// `playhead_sec` is the current transport playhead, used by the add
/// button and the split-at-playhead op. Returns `Some(start_sec)` when a
/// cue row was clicked this frame: the seek target for the caller.
pub fn render_captions_panel(
    ui: &mut Ui,
    state: &mut CaptionsPanelState,
    playhead_sec: f64,
) -> Option<f64> {
    let mut seek_target: Option<f64> = None;

    ui.heading("Captions");

    // Track selector (T3015): All tracks + each distinct non-empty
    // track id present on the cues (labels via
    // `caption_track_summary_label`; panel-side summaries carry no
    // language, so labels are bare ids). The default/untagged track
    // (`""`) is not offered — `Some("")` means all tracks under
    // `pick_caption_track`'s native rule, so untagged cues show under
    // All tracks only (see `selectable_caption_tracks`). The choice
    // is latched into a local and applied through the sanitized
    // setter after the combo closes; changing it is selection-only
    // (never sets `changed`, never clears selection/batch).
    ui.horizontal(|ui| {
        ui.label("Track:");
        let tracks = state.selectable_caption_tracks();
        let selected_text =
            caption_track_filter_label(state.sanitized_track_filter().as_deref());
        let mut chosen: Option<Option<String>> = None;
        egui::ComboBox::from_id_salt("Caption track filter")
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(
                        state.sanitized_track_filter().is_none(),
                        "All tracks",
                    )
                    .clicked()
                {
                    chosen = Some(None);
                }
                for track in &tracks {
                    let is_current = state.sanitized_track_filter().as_deref()
                        == sanitize_caption_track_filter(Some(&track.id)).as_deref();
                    if ui
                        .selectable_label(
                            is_current,
                            caption_track_summary_label(track),
                        )
                        .clicked()
                    {
                        chosen = Some(Some(track.id.clone()));
                    }
                }
            });
        if let Some(chosen_filter) = chosen {
            state.set_track_filter(chosen_filter.as_deref());
        }
    });

    // Style cards: clicking one queues it for the batch when a batch
    // selection is ticked, otherwise for the selected cue (both record
    // `style_preset`; the model-side mapping is `apply_style_card`).
    ui.horizontal(|ui| {
        ui.label("Style:");
        for preset in CaptionStylePreset::ALL {
            let clicked = ui
                .selectable_label(state.style_preset == preset, preset.label())
                .clicked();
            if clicked {
                if state.batch_count() > 0 {
                    state.apply_style_card_to_batch(preset);
                } else {
                    state.apply_style_card_to_selected(preset);
                }
            }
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

    // Find & replace row (web `CaptionEditorPanel.tsx:242-259`): find
    // field + match-case/whole-word toggles + count label + replacement
    // field + Replace All. T3015 scope note: the track filter scopes
    // only the cue-list display + selected-cue editor below (and, by
    // T3079, the copy row); find/replace remains whole-list as before,
    // so "Replace all" still edits cues on filtered-out tracks. The
    // QC section below likewise remains whole-list. The replacement
    // is applied verbatim via `replace_all_matches`.
    ui.horizontal(|ui| {
        ui.label("Find:");
        ui.add(
            egui::TextEdit::singleline(&mut state.caption_search.query)
                .hint_text("Find in captions"),
        );
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut state.caption_search.match_case, "Match case");
        ui.checkbox(&mut state.caption_search.whole_word, "Whole words");
    });
    let (match_count, matched_cues) = state.find_totals();
    ui.horizontal(|ui| {
        ui.label("Replace:");
        ui.add(egui::TextEdit::singleline(&mut state.replacement).hint_text("Replace with"));
        if ui
            .add_enabled(match_count > 0, egui::Button::new("Replace all"))
            .clicked()
        {
            state.replace_all_matches();
        }
    });
    ui.label(format!("{match_count} matches in {matched_cues} captions"));

    // Cue list: click selects the cue and yields its seek target.
    // T3015: rows are the display derivation's full-list indices
    // (`display_cue_indices`), so click/batch still address the
    // canonical flattened `cues` vec (and its positional write-back)
    // exactly — the filtered rows are never a substitute vec.
    egui::ScrollArea::vertical()
        .max_height(180.0)
        .show(ui, |ui| {
            let display_indices = state.display_cue_indices();
            if display_indices.is_empty() {
                if state.cues.is_empty() {
                    ui.label("No captions");
                } else {
                    ui.label("No captions on this track");
                }
            }
            for idx in display_indices {
                let (meta_label, text_label, is_selected) = {
                    let cue = &state.cues[idx];
                    let text = if cue.text.trim().is_empty() {
                        "<empty>"
                    } else {
                        cue.text.as_str()
                    };
                    (
                        cue_meta_label(cue),
                        text.to_string(),
                        state.selected == Some(idx),
                    )
                };
                // Per-row vertical block (T2338): a small weak meta line
                // (speaker when present + precise `start → end`, see
                // [`cue_meta_label`]) above the cue text, so timing and
                // speaker are visible without selecting the cue. The
                // meta label is non-interactive; selection/seek and
                // batch-toggle behaviour are unchanged (the selectable
                // text row still calls `click_cue` on click).
                let mut row_clicked = false;
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(meta_label).small().weak());
                    ui.horizontal(|ui| {
                        // Batch checkbox: the widget flips a local copy, the
                        // state vec (source of truth) toggles to match.
                        let mut checked = state.is_batch_selected(idx);
                        if ui.checkbox(&mut checked, "").changed() {
                            state.toggle_batch_select(idx);
                        }
                        if ui.selectable_label(is_selected, text_label).clicked() {
                            row_clicked = true;
                        }
                    });
                });
                if row_clicked {
                    seek_target = state.click_cue(idx);
                }
            }
        });

    // Selected-cue editor + delete. T3015: shown only when the
    // selected cue is in the displayed track; a valid selection on
    // another track keeps its (full-list) index and gets the
    // off-track note below instead of an editor — never cleared by
    // the filter. All ops here still address the full `cues` vec by
    // the selected original index.
    let selected_hidden = matches!(state.selected, Some(idx) if idx < state.cues.len())
        && !state.selected_is_displayed();
    match state
        .selected
        .filter(|idx| *idx < state.cues.len() && state.is_cue_displayed(*idx))
    {
        Some(idx) => {
            ui.label("Selected caption");
            // Same precise meta line as the cue-list rows, repeated
            // above the text edit so the selected cue's timing/speaker
            // stay visible while editing/nudging (T2338).
            let selected_meta = cue_meta_label(&state.cues[idx]);
            ui.label(egui::RichText::new(selected_meta).small().weak());
            // The only direct cue-field edit in this panel (there are
            // no time/speaker widgets here; time edits go through the
            // wrappers above). Snapshot-compare so a re-commit of the
            // same text does not dirty the panel.
            let text_before = state.cues[idx].text.clone();
            let response = ui.add(egui::TextEdit::multiline(&mut state.cues[idx].text));
            if response.changed() && state.cues[idx].text != text_before {
                state.changed = true;
            }
            // Split/merge/nudge ops on the selected cue. Disabled states
            // mirror the ops' own guards: split needs the playhead
            // strictly inside the cue, merge needs the next *displayed*
            // cue to be the immediately following full-list cue (T3015:
            // no cross-track merge under a filter — see
            // `can_merge_selected_with_next_in_display`), and a
            // whole-cue nudge left needs a finite start above zero.
            let (can_split, can_nudge_left, can_nudge_right) = {
                let cue = &state.cues[idx];
                (
                    cue.start_sec.is_finite()
                        && cue.end_sec.is_finite()
                        && playhead_sec.is_finite()
                        && cue.start_sec < playhead_sec
                        && playhead_sec < cue.end_sec,
                    cue.start_sec.is_finite() && cue.start_sec > 0.0,
                    cue.start_sec.is_finite() && cue.end_sec.is_finite(),
                )
            };
            let has_next = state.can_merge_selected_with_next_in_display();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(can_split, egui::Button::new("Split at playhead"))
                    .clicked()
                {
                    state.split_selected_at_playhead(playhead_sec);
                }
                if ui
                    .add_enabled(has_next, egui::Button::new("Merge with next"))
                    .clicked()
                {
                    state.merge_selected_with_next();
                }
                if ui
                    .add_enabled(can_nudge_left, egui::Button::new("Nudge left"))
                    .clicked()
                {
                    state.shift_selected(-CUE_NUDGE_STEP_SEC);
                }
                if ui
                    .add_enabled(can_nudge_right, egui::Button::new("Nudge right"))
                    .clicked()
                {
                    state.shift_selected(CUE_NUDGE_STEP_SEC);
                }
            });
            if ui.button("Delete cue").clicked() {
                state.delete_selected();
            }
        }
        None => {
            if selected_hidden {
                // Valid full-list selection on a filtered-out track:
                // retained (not cleared like a stale selection), so
                // switching the selector back restores this editor.
                ui.label(
                    egui::RichText::new("Selected caption is on another track")
                        .small()
                        .weak(),
                );
            } else {
                state.selected = None;
                ui.label("Select a caption to edit");
            }
        }
    }

    // Copy-to-clipboard export row (SRT/VTT/ASS): each button copies
    // via the egui context the corresponding `copy_*_text` derivation
    // (clipboard write unchanged; only the source derivation changed).
    // T3079: under an active sanitized track filter the derivation
    // uses the `*_for_caption_track` builders, so only that track
    // copies; with no filter it is the legacy whole-list output
    // byte-identically. Find/replace and QC remain whole-list (out of
    // scope). Saving to a file remains the caller's job. The
    // font-size drag value edits `ass_style.font_size` in place (clamped
    // to the sanitized range, as `build_ass_with_style` also sanitizes),
    // and "Copy ASS" exports with the panel's style. Font-size-only UI
    // note (T2988, shown to the user since T2994 as the small weak
    // `ASS_FONT_SIZE_HINT` line under this row): this drag is the
    // panel's only ASS-style control, and any value off the sanitized
    // default makes the panel style explicit — it then overrides
    // per-cue styles in `build_ass_with_style`; untouched (48) defers
    // to each cue's carried style.
    ui.horizontal(|ui| {
        ui.label("Export:");
        if ui.button("Copy SRT").clicked() {
            ui.ctx().copy_text(state.copy_srt_text());
        }
        if ui.button("Copy VTT").clicked() {
            ui.ctx().copy_text(state.copy_vtt_text());
        }
        ui.label("Font size:");
        ui.add(egui::DragValue::new(&mut state.ass_style.font_size).speed(1.0));
        state.ass_style.font_size = state.ass_style.font_size.clamp(12, 200);
        if ui.button("Copy ASS").clicked() {
            ui.ctx().copy_text(state.copy_ass_text());
        }
    });
    // User-visible font-size-only note (T2994): sits under the export
    // row / font-size drag, in the same small weak style as cue meta.
    ui.label(egui::RichText::new(ASS_FONT_SIZE_HINT).small().weak());

    // Caption QC section (stateless: recomputed from the current cues
    // every frame, lists the first 20 issues). Whole flattened list
    // regardless of the track filter — T3079 out of scope, like
    // find/replace (only the copy row above follows the filter).
    render_caption_qc_section(ui, &state.cues);

    seek_target
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap as Map;

    fn cue(start_sec: f64, end_sec: f64, text: &str) -> CaptionCueView {
        CaptionCueView::new(start_sec, end_sec, text, None)
    }

    fn hidden_cue(start_sec: f64, end_sec: f64, text: &str) -> CaptionCueView {
        CaptionCueView {
            hidden: true,
            ..cue(start_sec, end_sec, text)
        }
    }

    fn styled_cue(
        start_sec: f64,
        end_sec: f64,
        text: &str,
        style: model::SubtitleStyle,
    ) -> CaptionCueView {
        CaptionCueView {
            style: Some(style),
            ..cue(start_sec, end_sec, text)
        }
    }

    fn tracked_cue(
        start_sec: f64,
        end_sec: f64,
        text: &str,
        caption_track_id: Option<&str>,
    ) -> CaptionCueView {
        CaptionCueView {
            caption_track_id: caption_track_id.map(str::to_string),
            ..cue(start_sec, end_sec, text)
        }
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
        let view = CaptionCueView {
            text: "Edited".to_string(),
            end_sec: 6.0,
            ..CaptionCueView::from_model(&original)
        };
        let edited = view.apply_to_model(&original);
        assert_eq!(edited.text, "Edited");
        assert_eq!(edited.end_time, 6.0);
        // Untouched model fields survive the edit.
        assert_eq!(edited.id, original.id);
        assert_eq!(edited.language, original.language);
        assert_eq!(edited.caption_track_id, original.caption_track_id);
        assert_eq!(edited.extra, original.extra);
    }

    #[test]
    fn conversion_hidden_flag_maps_between_model_and_view() {
        // `Some(false)` fixture and `None` both read as visible.
        assert!(!CaptionCueView::from_model(&model_subtitle()).hidden);
        let mut hidden_model = model_subtitle();
        hidden_model.hidden = Some(true);
        let hidden_view = CaptionCueView::from_model(&hidden_model);
        assert!(hidden_view.hidden);
        // Fresh-model round trip: hidden -> `Some(true)`, visible -> `None`
        // (the pre-field behaviour, so visible-only projects are unchanged).
        let minted_hidden = hidden_view.to_model_with_id("sub-hidden");
        assert_eq!(minted_hidden.hidden, Some(true));
        assert_eq!(CaptionCueView::from_model(&minted_hidden), hidden_view);
        let visible_view = CaptionCueView::from_model(&model_subtitle());
        assert_eq!(visible_view.to_model_with_id("sub-vis").hidden, None);
        let mut unset_model = model_subtitle();
        unset_model.hidden = None;
        assert!(!CaptionCueView::from_model(&unset_model).hidden);
        // `apply_to_model` preserves the model's flag verbatim either way.
        assert_eq!(hidden_view.apply_to_model(&hidden_model), hidden_model);
        assert_eq!(
            visible_view.apply_to_model(&hidden_model).hidden,
            Some(true)
        );
        // Split keeps both halves on the source cue's track visibility.
        let mut cues = vec![hidden_cue(0.0, 4.0, "one two three four")];
        assert!(split_cue_at(&mut cues, 0, 2.0));
        assert!(cues.iter().all(|cue| cue.hidden), "{cues:?}");
    }

    // -- caption-track carrier + per-track derivation (T3011) ----------------

    #[test]
    fn caption_track_id_carrier_roundtrips_model_conversions() {
        // `model_subtitle()` carries `caption_track_id: Some("cap-1")`.
        let original = model_subtitle();
        let view = CaptionCueView::from_model(&original);
        assert_eq!(view.caption_track_id, Some("cap-1".to_string()));
        assert_eq!(view.caption_track_id, original.caption_track_id);
        // Unedited round trip through the preserving path is exact.
        assert_eq!(view.apply_to_model(&original), original);
        // Fresh minting carries the track back losslessly.
        let minted = view.to_model_with_id("sub-tracked");
        assert_eq!(minted.caption_track_id, Some("cap-1".to_string()));
        assert_eq!(CaptionCueView::from_model(&minted), view);
        // `::new` cues are untagged, and mint untagged.
        assert_eq!(cue(0.0, 1.0, "x").caption_track_id, None);
        assert_eq!(cue(0.0, 1.0, "x").to_model().caption_track_id, None);
        // `apply_to_model` preserves the *base* track even when the
        // view's carrier was cleared (the `hidden`/`style` precedent).
        let cleared = CaptionCueView {
            caption_track_id: None,
            ..view.clone()
        };
        assert_eq!(
            cleared.apply_to_model(&original).caption_track_id,
            original.caption_track_id
        );
        // Split keeps the source track on both halves.
        let mut cues = vec![tracked_cue(0.0, 4.0, "one two three four", Some("es"))];
        assert!(split_cue_at(&mut cues, 0, 2.0));
        assert_eq!(cues.len(), 2);
        assert!(cues
            .iter()
            .all(|cue| cue.caption_track_id.as_deref() == Some("es")), "{cues:?}");
    }

    #[test]
    fn pick_caption_track_filter_table_matching_none_empty_untagged() {
        let cues = vec![
            tracked_cue(0.0, 1.0, "Hello EN", Some("en")),
            tracked_cue(1.0, 2.0, "Hello default", None),
            tracked_cue(2.0, 3.0, "Hola", Some("es")),
            tracked_cue(3.0, 4.0, "Second EN", Some("en")),
            tracked_cue(4.0, 5.0, "Empty tagged", Some("")),
        ];
        let texts = |track_id: Option<&str>| -> Vec<&str> {
            pick_caption_track(&cues, track_id)
                .iter()
                .map(|cue| cue.text.as_str())
                .collect()
        };
        let all = vec![
            "Hello EN",
            "Hello default",
            "Hola",
            "Second EN",
            "Empty tagged",
        ];
        // Legacy rows: `None` and `""` both select every cue, in
        // input order (native divergence from web on `""` only —
        // web's `""` is default-track-only, `scc.ts:459`).
        assert_eq!(texts(None), all);
        assert_eq!(texts(Some("")), all);
        // Matching rows: only exact (case-sensitive) tag matches;
        // untagged and empty-tagged cues are excluded.
        assert_eq!(texts(Some("en")), vec!["Hello EN", "Second EN"]);
        assert_eq!(texts(Some("es")), vec!["Hola"]);
        assert_eq!(texts(Some("fr")), Vec::<&str>::new());
        assert_eq!(texts(Some("EN")), Vec::<&str>::new());
    }

    #[test]
    fn per_track_builders_legacy_byte_identical_and_filtered() {
        let en = tracked_cue(0.0, 1.5, "Hello", Some("en"));
        let untagged = cue(2.0, 3.0, "Default");
        let es = tracked_cue(3.0, 4.0, "Hola", Some("es"));
        let cues = vec![en.clone(), untagged.clone(), es.clone()];

        // Legacy: `None` (and `""`) are byte-identical to the
        // unfiltered builders for SRT / VTT / ASS / SEI alike.
        assert_eq!(build_srt_for_caption_track(&cues, None), build_srt(&cues));
        assert_eq!(
            build_srt_for_caption_track(&cues, Some("")),
            build_srt(&cues)
        );
        assert_eq!(
            to_srt_for_caption_track(&cues, None),
            to_srt(&cues)
        );
        assert_eq!(build_vtt_for_caption_track(&cues, None), build_vtt(&cues));
        assert_eq!(
            build_vtt_for_caption_track(&cues, Some("")),
            build_vtt(&cues)
        );
        assert_eq!(
            to_vtt_for_caption_track(&cues, None),
            to_vtt(&cues)
        );
        assert_eq!(
            build_ass_for_caption_track(&cues, None),
            build_ass(&cues)
        );
        assert_eq!(
            build_ass_with_style_for_caption_track(&cues, &AssStyle::default(), None),
            build_ass_with_style(&cues, &AssStyle::default())
        );
        assert_eq!(
            build_ass_with_style_for_caption_track(&cues, &AssStyle::default(), Some("")),
            build_ass_with_style(&cues, &AssStyle::default())
        );
        assert_eq!(
            caption_frame_schedule_for_caption_track(&cues, 29.97, None)
                .expect("legacy schedule"),
            caption_frame_schedule(&cues, 29.97).expect("legacy schedule")
        );
        assert_eq!(
            caption_frame_schedule_for_caption_track(&cues, 29.97, Some(""))
                .expect("legacy schedule"),
            caption_frame_schedule(&cues, 29.97).expect("legacy schedule")
        );

        // Filtered: only the picked track's cues render (numbering
        // restarts over the picked subset).
        let srt_es = build_srt_for_caption_track(&cues, Some("es"));
        assert!(srt_es.contains("Hola"), "{srt_es:?}");
        assert!(srt_es.contains("1\n00:00:03,000"), "{srt_es:?}");
        assert!(!srt_es.contains("Hello"), "{srt_es:?}");
        assert!(!srt_es.contains("Default"), "{srt_es:?}");
        let vtt_es = build_vtt_for_caption_track(&cues, Some("es"));
        assert!(vtt_es.contains("Hola"), "{vtt_es:?}");
        assert!(!vtt_es.contains("Hello"), "{vtt_es:?}");
        let ass_es = build_ass_with_style_for_caption_track(
            &cues,
            &AssStyle::default(),
            Some("es"),
        );
        assert!(ass_es.contains(
            "Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,Hola"
        ), "{ass_es:?}");
        assert_eq!(ass_es.matches("Dialogue:").count(), 1, "{ass_es:?}");
        assert_eq!(
            caption_frame_schedule_for_caption_track(&cues, 29.97, Some("es"))
                .expect("es schedule"),
            caption_frame_schedule(&[es], 29.97).expect("es-only schedule")
        );
        // The unsupported-fps gate still precedes cue selection.
        assert!(caption_frame_schedule_for_caption_track(&cues, 24.0, Some("es")).is_err());

        // Track picking runs before the hidden skip: a hidden cue on
        // the picked track still never burns in / schedules.
        let hidden_es = CaptionCueView {
            hidden: true,
            ..tracked_cue(3.0, 4.0, "Bonjour cache", Some("es"))
        };
        let visible_es = tracked_cue(3.0, 4.0, "Hola", Some("es"));
        let mixed_es = vec![hidden_es, visible_es.clone()];
        let ass = build_ass_for_caption_track(&mixed_es, Some("es"));
        assert!(ass.contains("Hola"), "{ass:?}");
        assert!(!ass.contains("Bonjour"), "{ass:?}");
        assert_eq!(
            caption_frame_schedule_for_caption_track(&mixed_es, 29.97, Some("es"))
                .expect("es schedule"),
            caption_frame_schedule(&[visible_es], 29.97).expect("visible schedule")
        );
        // Sanity: the en/untagged fixtures really are other tracks.
        assert_eq!(pick_caption_track(&cues, Some("en")).len(), 1);
        assert_eq!(pick_caption_track(&cues, Some("es"))[0].text, "Hola");
        let _ = (en, untagged);
    }

    #[test]
    fn list_caption_tracks_and_model_derivation_helpers() {
        let mut untagged_en = model_subtitle();
        untagged_en.caption_track_id = None;
        untagged_en.language = Some("en".to_string());
        untagged_en.text = "Default".to_string();
        let mut es_first = model_subtitle();
        es_first.caption_track_id = Some("es".to_string());
        es_first.language = Some("es".to_string());
        es_first.text = "Hola".to_string();
        let mut empty_tagged = model_subtitle();
        empty_tagged.caption_track_id = Some(String::new());
        empty_tagged.language = None;
        empty_tagged.text = "Also default".to_string();
        let mut es_second = model_subtitle();
        es_second.caption_track_id = Some("es".to_string());
        es_second.language = Some("fr".to_string());
        es_second.text = "Hola again".to_string();
        // Slice order is scrambled on purpose: listing sorts by id,
        // counts follow the cues, first non-empty language wins.
        let subtitles = vec![
            es_first.clone(),
            untagged_en.clone(),
            es_second.clone(),
            empty_tagged.clone(),
        ];

        assert_eq!(
            list_caption_tracks(&subtitles),
            vec![
                CaptionTrackSummary {
                    id: String::new(),
                    language: Some("en".to_string()),
                    cue_count: 2,
                },
                CaptionTrackSummary {
                    id: "es".to_string(),
                    language: Some("es".to_string()),
                    cue_count: 2,
                },
            ]
        );
        assert!(list_caption_tracks(&[]).is_empty());

        // Model-side derivation: legacy rows equal the flattened
        // helpers; a non-empty id keeps only that track, in order.
        assert_eq!(
            views_from_model_for_caption_track(&subtitles, None),
            views_from_model(&subtitles)
        );
        assert_eq!(
            views_from_model_for_caption_track(&subtitles, Some("")),
            views_from_model(&subtitles)
        );
        let es_views = views_from_model_for_caption_track(&subtitles, Some("es"));
        assert_eq!(
            es_views.iter().map(|cue| cue.text.as_str()).collect::<Vec<_>>(),
            vec!["Hola", "Hola again"]
        );
        let project = project_with_subtitles(subtitles.clone());
        assert_eq!(
            captions_from_project_for_caption_track(&project, None),
            captions_from_project(&project)
        );
        assert_eq!(
            captions_from_project_for_caption_track(&project, Some("es")).len(),
            2
        );

        // Panel seeding: `from_model` still flattens every track
        // (unchanged); the per-track seeder matches it on legacy rows.
        let flattened = CaptionsPanelState::from_model(&subtitles);
        assert_eq!(flattened.cues.len(), 4);
        assert_eq!(
            CaptionsPanelState::from_model_for_caption_track(&subtitles, None),
            flattened
        );
        assert_eq!(
            CaptionsPanelState::from_model_for_caption_track(&subtitles, Some("")),
            flattened
        );
        let es_panel = CaptionsPanelState::from_model_for_caption_track(
            &subtitles,
            Some("es"),
        );
        assert_eq!(es_panel.cues.len(), 2);
        assert!(!es_panel.changed);
        assert_eq!(
            flattened
                .cues_for_caption_track(Some("es"))
                .iter()
                .map(|cue| cue.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Hola", "Hola again"]
        );
        assert_eq!(flattened.cues_for_caption_track(None).len(), 4);
        // View-side track listing: same ids/counts, language always
        // `None` (views carry no language).
        assert_eq!(
            flattened.caption_tracks(),
            vec![
                CaptionTrackSummary {
                    id: String::new(),
                    language: None,
                    cue_count: 2,
                },
                CaptionTrackSummary {
                    id: "es".to_string(),
                    language: None,
                    cue_count: 2,
                },
            ]
        );
    }

    #[test]
    fn encode_scc_filters_by_track_and_keeps_input_indices() {
        // Web parity case (`scc.test.ts:321-324`): one track per call.
        let en = tracked_cue(5.0, 7.0, "english", Some("en"));
        let es = tracked_cue(1.0, 3.0, "x \u{4e2d}", Some("es"));
        let cues = vec![en, es.clone()];
        let es_options = SccOptions {
            caption_track_id: Some("es".to_string()),
            ..scc_ndf_options()
        };
        let filtered = encode_scc(&cues, &es_options);
        assert_eq!(filtered.cue_count, 1, "{:?}", filtered.issues);
        assert_eq!(filtered.dropped_count, 0);
        // Byte-identical to encoding the es cue alone.
        assert_eq!(
            filtered.content,
            encode_scc(&[es], &scc_ndf_options()).content
        );
        // The unsupported-char issue still points at the cue's index
        // in the *input* slice (1), not its picked position (0).
        assert!(filtered.issues.iter().any(|issue| {
            issue.code == "scc-unsupported-char" && issue.cue_index == Some(1)
        }), "{:?}", filtered.issues);
        // Legacy rows keep both cues.
        assert_eq!(encode_scc(&cues, &scc_ndf_options()).cue_count, 2);
        let empty_options = SccOptions {
            caption_track_id: Some(String::new()),
            ..scc_ndf_options()
        };
        assert_eq!(encode_scc(&cues, &empty_options).cue_count, 2);
    }

    // -- project-level write-back: apply_captions_to_model (T1133) -----------

    /// `model_subtitle()` plus sentinel `words` (with per-word `extra`),
    /// a sentinel subtitle-level `extra` entry, and a `speaker_base`.
    fn model_subtitle_with_words(
        id: &str,
        text: &str,
        start_time: f64,
        end_time: f64,
    ) -> model::Subtitle {
        let mut subtitle = model::Subtitle {
            id: id.to_string(),
            text: text.to_string(),
            start_time,
            end_time,
            words: Some(vec![
                model::SubtitleWord {
                    text: "Hello".to_string(),
                    start_time,
                    end_time: start_time + 0.5,
                    extra: Map::from([(
                        "confidence".to_string(),
                        serde_json::json!(0.9),
                    )]),
                },
                model::SubtitleWord {
                    text: "world".to_string(),
                    start_time: start_time + 0.5,
                    end_time,
                    extra: Map::from([(
                        "confidence".to_string(),
                        serde_json::json!(0.8),
                    )]),
                },
            ]),
            speaker_base: Some(serde_json::json!({"profile": id})),
            ..model_subtitle()
        };
        subtitle.extra.insert(
            "sentinel".to_string(),
            serde_json::json!({"subtitleId": id}),
        );
        subtitle
    }

    /// Minimal `Project` (via serde, as in `shapes.rs` tests) with
    /// `timeline.subtitles` replaced by `subtitles`.
    fn project_with_subtitles(subtitles: Vec<model::Subtitle>) -> model::Project {
        let mut project: model::Project = serde_json::from_value(serde_json::json!({
            "id": "p1",
            "name": "Captions Project",
            "createdAt": 0,
            "modifiedAt": 0,
            "settings": {
                "width": 1920,
                "height": 1080,
                "frameRate": 30.0,
                "sampleRate": 48000,
                "channels": 2,
            },
            "mediaLibrary": {},
            "timeline": {},
        }))
        .expect("minimal project JSON");
        project.timeline.subtitles = subtitles;
        project
    }

    #[test]
    fn apply_captions_to_model_preserves_words_and_extra_at_matched_index() {
        let first = model_subtitle_with_words("sub-1", "Hello world", 1.5, 4.5);
        let second = model_subtitle_with_words("sub-2", "Second cue", 5.0, 8.0);
        let mut project =
            project_with_subtitles(vec![first.clone(), second.clone()]);

        let mut cues = captions_from_project(&project);
        assert_eq!(cues.len(), 2);
        cues[0].text = "Edited text".to_string();
        cues[0].start_sec = 1.0;
        cues[0].end_sec = 3.0;
        cues[0].speaker = None;
        cues[1].text = "Second edited".to_string();

        apply_captions_to_model(&mut project, &cues);

        let subtitles = &project.timeline.subtitles;
        assert_eq!(subtitles.len(), 2);
        // Panel fields overwritten from the cues.
        assert_eq!(subtitles[0].text, "Edited text");
        assert_eq!(subtitles[0].start_time, 1.0);
        assert_eq!(subtitles[0].end_time, 3.0);
        assert_eq!(subtitles[0].speaker, None);
        assert_eq!(subtitles[1].text, "Second edited");
        // Model-only fields preserved verbatim at the same index: words
        // (incl. per-word extra), subtitle extra, id, and the optional
        // offsets the view does not carry.
        assert_eq!(subtitles[0].words, first.words);
        assert_eq!(subtitles[0].extra, first.extra);
        assert_eq!(subtitles[0].id, first.id);
        assert_eq!(subtitles[0].language, first.language);
        assert_eq!(subtitles[0].caption_track_id, first.caption_track_id);
        assert_eq!(subtitles[0].animation_style, first.animation_style);
        assert_eq!(subtitles[0].speaker_base, first.speaker_base);
        assert_eq!(subtitles[0].hidden, first.hidden);
        // Second index kept its own words/extra (index pairing, no crosstalk).
        assert_eq!(subtitles[1].words, second.words);
        assert_eq!(subtitles[1].extra, second.extra);
        assert_eq!(subtitles[1].id, "sub-2");
    }

    #[test]
    fn apply_captions_to_model_appends_new_cues_with_words_none() {
        let existing = model_subtitle_with_words("sub-1", "Hello world", 1.5, 4.5);
        let mut project = project_with_subtitles(vec![existing.clone()]);

        let mut cues = captions_from_project(&project);
        cues.push(CaptionCueView::new(
            9.0,
            12.0,
            "Brand new",
            Some("Bob".to_string()),
        ));

        apply_captions_to_model(&mut project, &cues);

        let subtitles = &project.timeline.subtitles;
        assert_eq!(subtitles.len(), 2);
        // Matched index 0 is preserved, not re-minted.
        assert_eq!(subtitles[0].words, existing.words);
        assert_eq!(subtitles[0].id, "sub-1");
        // Appended cue is a fresh `to_model`: words None, empty extra,
        // placeholder empty id, other optionals None (documented).
        assert_eq!(subtitles[1].text, "Brand new");
        assert_eq!(subtitles[1].start_time, 9.0);
        assert_eq!(subtitles[1].end_time, 12.0);
        assert_eq!(subtitles[1].speaker, Some("Bob".to_string()));
        assert_eq!(subtitles[1].words, None);
        assert!(subtitles[1].extra.is_empty());
        assert_eq!(subtitles[1].id, String::new());
        assert!(subtitles[1].style.is_none());
        assert!(subtitles[1].language.is_none());
    }

    #[test]
    fn apply_captions_to_model_truncates_when_cues_shorter() {
        let first = model_subtitle_with_words("sub-1", "Hello world", 1.5, 4.5);
        let second = model_subtitle_with_words("sub-2", "Second cue", 5.0, 8.0);
        let mut project =
            project_with_subtitles(vec![first.clone(), second]);

        let mut cues = captions_from_project(&project);
        cues.pop();
        cues[0].text = "Only cue".to_string();

        apply_captions_to_model(&mut project, &cues);

        let subtitles = &project.timeline.subtitles;
        assert_eq!(subtitles.len(), 1);
        assert_eq!(subtitles[0].text, "Only cue");
        assert_eq!(subtitles[0].words, first.words);
        assert_eq!(subtitles[0].id, "sub-1");

        // Empty cues truncate everything (the deletion path taken to zero).
        apply_captions_to_model(&mut project, &[]);
        assert!(project.timeline.subtitles.is_empty());
    }

    #[test]
    fn captions_from_project_roundtrips_unedited_subtitles_exactly() {
        let subtitles = vec![
            model_subtitle_with_words("sub-1", "Hello world", 1.5, 4.5),
            model_subtitle_with_words("sub-2", "Second cue", 5.0, 8.0),
        ];
        let mut project = project_with_subtitles(subtitles.clone());

        let cues = captions_from_project(&project);
        assert_eq!(cues, views_from_model(&project.timeline.subtitles));

        apply_captions_to_model(&mut project, &cues);
        assert_eq!(project.timeline.subtitles, subtitles);
    }

    #[test]
    fn to_model_words_limitation_view_carries_no_words() {
        // Documented limitation: CaptionCueView has no words field, so a
        // fresh `to_model` conversion cannot preserve words (words: None
        // is inherent there, not a silent drop on the preserving path).
        let original = model_subtitle_with_words("sub-1", "Hello world", 1.5, 4.5);
        let view = CaptionCueView::from_model(&original);
        assert_eq!(view.to_model().words, None);
        assert_eq!(view.to_model_with_id("sub-1").words, None);
        // Applying onto the existing subtitle preserves them verbatim.
        assert_eq!(view.apply_to_model(&original).words, original.words);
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

    // -- cues_time_span ------------------------------------------------------

    #[test]
    fn cues_time_span_single_and_unsorted_min_max() {
        assert_eq!(cues_time_span(&[cue(3.0, 7.0, "only")]), (3.0, 7.0));
        // Unsorted / overlapping: earliest start and latest end win,
        // wherever they sit in the slice.
        let cues = vec![cue(10.0, 12.0, "b"), cue(2.0, 4.0, "a"), cue(5.0, 20.0, "c")];
        assert_eq!(cues_time_span(&cues), (2.0, 20.0));
    }

    #[test]
    fn cues_time_span_empty_and_all_invalid_is_zero() {
        assert_eq!(cues_time_span(&[]), (0.0, 0.0));
        // Every entry invalid: non-finite raw times, zero-duration,
        // inverted, and negative-clamped-to-a-point cues all skip.
        let invalid = vec![
            cue(f64::NAN, 8.0, "nan start"),
            cue(2.0, f64::INFINITY, "inf end"),
            cue(5.0, 5.0, "zero"),
            cue(8.0, 3.0, "inverted"),
            cue(-2.0, -1.0, "negative"),
        ];
        assert_eq!(cues_time_span(&invalid), (0.0, 0.0));
    }

    #[test]
    fn cues_time_span_skips_nonfinite_cues_before_sanitizing() {
        // A non-finite time would sanitize to 0.0 and drag the minimum
        // to 0.0 (or claim a start whose end is unusable); the whole cue
        // is skipped instead, on either edge.
        let cues = vec![
            cue(f64::NAN, 100.0, "nan start"),
            cue(1.0, f64::NAN, "nan end"),
            cue(f64::NEG_INFINITY, 9.0, "-inf start"),
            cue(2.0, f64::INFINITY, "inf end"),
            cue(4.0, 6.0, "valid"),
        ];
        assert_eq!(cues_time_span(&cues), (4.0, 6.0));
    }

    #[test]
    fn cues_time_span_sanitizes_finite_negative_times() {
        // Finite negatives clamp to 0.0 via sanitize_sec when the
        // sanitized end still exceeds the start...
        let cues = vec![cue(-2.0, 6.0, "neg start"), cue(10.0, 12.0, "later")];
        assert_eq!(cues_time_span(&cues), (0.0, 12.0));
        // ...but a cue clamped to the point 0.0..0.0 is degenerate and
        // skipped rather than pulling the span to 0.0.
        let cues = vec![cue(-5.0, -1.0, "neg both"), cue(4.0, 6.0, "valid")];
        assert_eq!(cues_time_span(&cues), (4.0, 6.0));
    }

    #[test]
    fn cues_time_span_ignores_text_content() {
        // Time span only: a blank-text cue still occupies its range
        // (unlike exportable_cues, which would drop it from exports).
        let cues = vec![cue(1.0, 9.0, ""), cue(4.0, 6.0, "hi")];
        assert_eq!(cues_time_span(&cues), (1.0, 9.0));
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
    fn state_add_at_playhead_duplicate_selects_new_cue_not_first_equal() {
        // Existing cue identical to the one about to be added (same start,
        // clamped end, text, speaker None). Searching by value equality
        // (`position`) would select the old copy at 0; tracking the inserted
        // cue's index through the sort must select the new copy at 1.
        let mut state = CaptionsPanelState {
            cues: vec![cue(0.0, 3.0, "dup")],
            draft_text: "dup".to_string(),
            ..CaptionsPanelState::default()
        };
        let added = state.add_caption_at_playhead(0.0);
        assert_eq!(added, cue(0.0, 3.0, "dup"));
        assert_eq!(state.cues.len(), 2);
        assert_eq!(state.cues[0], added);
        assert_eq!(state.cues[1], added);
        assert_eq!(
            state.selected,
            Some(1),
            "new duplicate cue is selected, not the first equal cue"
        );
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
    fn state_sort_cues_selection_follows_cue_to_new_index() {
        // Selected cue "c" starts at index 0 in the unsorted list and must
        // still be the selection after sorting moves it to index 2 (keeping
        // the numeric index would silently point at "a").
        let mut state = CaptionsPanelState {
            cues: vec![
                cue(10.0, 12.0, "c"),
                cue(0.0, 2.0, "a"),
                cue(5.0, 7.0, "b"),
            ],
            selected: Some(0),
            ..CaptionsPanelState::default()
        };
        state.sort_cues();
        assert_eq!(
            state.cues.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            vec!["a", "b", "c"]
        );
        assert_eq!(state.selected, Some(2));
        assert_eq!(state.selected_cue().map(|c| c.text.as_str()), Some("c"));

        // A stale out-of-bounds selection (only reachable by pub-field
        // mutation between calls) is cleared by sort, not kept.
        state.selected = Some(99);
        state.sort_cues();
        assert_eq!(state.selected, None);
        assert_eq!(state.cues.len(), 3);
    }

    // -- validated_apply_order / is_valid_permutation --------------------

    #[test]
    fn is_valid_permutation_checks_length_bounds_and_duplicates() {
        assert!(is_valid_permutation(&[0, 1, 2], 3));
        assert!(is_valid_permutation(&[2, 0, 1], 3));
        // Out-of-bounds index.
        assert!(!is_valid_permutation(&[0, 1, 3], 3));
        assert!(!is_valid_permutation(&[0, 1, 99], 3));
        // Duplicate index (which also means an index is missing).
        assert!(!is_valid_permutation(&[0, 0, 2], 3));
        assert!(!is_valid_permutation(&[1, 1, 2], 3));
        // Wrong length, both directions.
        assert!(!is_valid_permutation(&[0, 1], 3));
        assert!(!is_valid_permutation(&[0, 1, 2, 3], 3));
        // Empty is valid only for len 0.
        assert!(is_valid_permutation(&[], 0));
        assert!(!is_valid_permutation(&[0], 0));
        assert!(!is_valid_permutation(&[], 1));
    }

    #[test]
    fn validated_apply_order_applies_valid_permutation() {
        let mut cues = vec![
            cue(10.0, 12.0, "c"),
            cue(0.0, 2.0, "a"),
            cue(5.0, 7.0, "b"),
        ];
        // Deliberately not the sorted order, so this proves the
        // permutation itself is applied (not a sort).
        assert!(validated_apply_order(&mut cues, &[2, 0, 1]));
        assert_eq!(
            cues.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            vec!["b", "c", "a"]
        );
        assert_eq!(cues.len(), 3);
    }

    #[test]
    fn validated_apply_order_oob_falls_back_to_sorted() {
        let mut cues = vec![
            cue(10.0, 12.0, "c"),
            cue(0.0, 2.0, "a"),
            cue(5.0, 7.0, "b"),
        ];
        // Index 99 would panic in the private apply_order.
        assert!(!validated_apply_order(&mut cues, &[0, 1, 99]));
        assert_eq!(
            cues.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            vec!["a", "b", "c"],
            "invalid order falls back to sort_cues"
        );
        assert_eq!(cues.len(), 3, "no cue dropped or duplicated");
    }

    #[test]
    fn validated_apply_order_duplicate_falls_back_to_sorted() {
        let mut cues = vec![
            cue(10.0, 12.0, "c"),
            cue(0.0, 2.0, "a"),
            cue(5.0, 7.0, "b"),
        ];
        // Duplicate 0 / missing 1 would silently duplicate "c" and drop
        // "a" in the private apply_order.
        assert!(!validated_apply_order(&mut cues, &[0, 0, 2]));
        assert_eq!(
            cues.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            vec!["a", "b", "c"],
            "invalid order falls back to sort_cues"
        );
        assert_eq!(cues.len(), 3, "no cue dropped or duplicated");
    }

    #[test]
    fn validated_apply_order_wrong_length_falls_back_to_sorted() {
        for order in [vec![2, 0], vec![0, 1, 2, 0]] {
            let mut cues = vec![
                cue(10.0, 12.0, "c"),
                cue(0.0, 2.0, "a"),
                cue(5.0, 7.0, "b"),
            ];
            assert!(!validated_apply_order(&mut cues, &order));
            assert_eq!(
                cues.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
                vec!["a", "b", "c"],
                "invalid order falls back to sort_cues"
            );
            assert_eq!(cues.len(), 3, "no cue dropped or duplicated");
        }
    }

    #[test]
    fn validated_apply_order_empty_vec_and_order() {
        let mut cues: Vec<CaptionCueView> = Vec::new();
        // Empty order is the valid permutation of an empty list.
        assert!(validated_apply_order(&mut cues, &[]));
        assert!(cues.is_empty());
        // A non-empty order on an empty list is invalid: documented
        // fallback (sort of nothing) and false, never a panic.
        assert!(!validated_apply_order(&mut cues, &[0]));
        assert!(cues.is_empty());
    }

    #[test]
    fn state_delete_selected_clears_stale_selection_and_clamps_last_cue() {
        // Stale OOB selection: delete returns None and clears the selection
        // instead of leaving it pointing past the end of the list.
        let mut state = CaptionsPanelState {
            cues: vec![cue(0.0, 2.0, "a"), cue(5.0, 7.0, "b")],
            selected: Some(99),
            ..CaptionsPanelState::default()
        };
        assert!(state.delete_selected().is_none());
        assert_eq!(state.selected, None);
        assert_eq!(state.cues.len(), 2, "nothing deleted");

        // Deleting the last cue: selection clamps to the new last cue.
        state.selected = Some(1);
        let removed = state.delete_selected().expect("selected cue removed");
        assert_eq!(removed.text, "b");
        assert_eq!(state.selected, Some(0));
        assert_eq!(state.selected_cue().map(|c| c.text.as_str()), Some("a"));

        // Deleting the final remaining cue: selection clears to None.
        assert!(state.delete_selected().is_some());
        assert_eq!(state.selected, None);
        assert!(state.cues.is_empty());
    }

    #[test]
    fn state_from_model_converts_and_sorts() {
        let late = model::Subtitle {
            id: "sub-2".to_string(),
            start_time: 20.0,
            end_time: 22.0,
            ..model_subtitle()
        };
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
    fn style_card_mapping_roundtrip_for_every_card() {
        // Core-preset values are locked to web `SUBTITLE_STYLE_PRESETS`.
        let bold = style_card_to_model(CaptionStylePreset::Bold);
        assert_eq!(
            (bold.font_family.as_str(), bold.font_size, bold.color.as_str(), bold.background_color.as_str(), bold.position.as_str()),
            ("Impact", 32.0, "#ffff00", "rgba(0, 0, 0, 0.8)", "bottom")
        );
        let minimal = style_card_to_model(CaptionStylePreset::Minimal);
        assert_eq!(
            (minimal.font_family.as_str(), minimal.font_size, minimal.color.as_str(), minimal.background_color.as_str()),
            ("Roboto", 22.0, "#ffffff", "transparent")
        );
        // Every card is distinct and round-trips through the model.
        for (index, card) in CaptionStylePreset::ALL.iter().enumerate() {
            let mut subtitle = model_subtitle();
            let before = subtitle.clone();
            apply_style_card(&mut subtitle, *card);
            assert_eq!(subtitle.style, Some(style_card_to_model(*card)), "{card:?}");
            assert_eq!(style_card_selected_index(&subtitle), Some(index), "{card:?}");
            // Only `style` changes; every other model field survives.
            assert_eq!(subtitle.id, before.id);
            assert_eq!(subtitle.text, before.text);
            assert_eq!(subtitle.extra, before.extra);
            assert_eq!(subtitle.animation_style, before.animation_style);
            assert_eq!(subtitle.words, before.words);
        }
    }

    #[test]
    fn style_card_selected_index_none_and_lenient_cases() {
        // No style at all -> no card.
        assert_eq!(style_card_selected_index(&model_subtitle()), None);
        // A core-field mismatch (font size off the mapped literal) -> none.
        let mut subtitle = model_subtitle();
        apply_style_card(&mut subtitle, CaptionStylePreset::Pop);
        subtitle.style.as_mut().expect("styled").font_size += 1.0;
        assert_eq!(style_card_selected_index(&subtitle), None);
        // Extra optional fields on top of a card's core fields still match.
        let mut subtitle = model_subtitle();
        apply_style_card(&mut subtitle, CaptionStylePreset::Pop);
        let style = subtitle.style.as_mut().expect("styled");
        style.stroke_color = Some("#000000".to_string());
        style.stroke_width = Some(2.0);
        assert_eq!(style_card_selected_index(&subtitle), Some(0));
    }

    #[test]
    fn apply_style_to_batch_skips_oob_dedupes_and_counts() {
        let mut subtitles = vec![model_subtitle(), model_subtitle(), model_subtitle()];
        // Unsorted, duplicated, and out-of-bounds indices in one batch.
        let applied = apply_style_to_batch(
            &mut subtitles,
            &[2, 99, 0, 2, 5],
            CaptionStylePreset::Bold,
        );
        assert_eq!(applied, 2);
        let bold = Some(style_card_to_model(CaptionStylePreset::Bold));
        assert_eq!(subtitles[0].style, bold);
        assert_eq!(subtitles[1].style, None, "untouched cue keeps its style");
        assert_eq!(subtitles[2].style, bold);
        assert_eq!(
            apply_style_to_batch(&mut subtitles, &[], CaptionStylePreset::Pop),
            0
        );
        assert_eq!(
            apply_style_to_batch(&mut subtitles, &[42], CaptionStylePreset::Pop),
            0
        );
    }

    #[test]
    fn batch_toggle_keeps_sorted_unique_and_clear_resets() {
        let mut state = CaptionsPanelState {
            cues: vec![cue(0.0, 1.0, "a"), cue(2.0, 3.0, "b"), cue(4.0, 5.0, "c")],
            selected: Some(1),
            ..CaptionsPanelState::default()
        };
        assert!(state.batch_selection.is_empty());
        assert_eq!(state.batch_count(), 0);
        // Insert out of order: the vec stays sorted ascending.
        assert!(state.toggle_batch_select(2));
        assert!(state.toggle_batch_select(0));
        assert_eq!(state.batch_selection, vec![0, 2]);
        assert!(state.is_batch_selected(0) && state.is_batch_selected(2));
        assert!(!state.is_batch_selected(1));
        assert_eq!(state.batch_count(), 2);
        // Toggling a ticked index removes it (never duplicates).
        assert!(!state.toggle_batch_select(2));
        assert_eq!(state.batch_selection, vec![0]);
        // Out-of-bounds toggle is a no-op.
        assert!(!state.toggle_batch_select(99));
        assert_eq!(state.batch_selection, vec![0]);
        // Batch ops never disturb the single selection or the dirty flag.
        assert_eq!(state.selected, Some(1));
        assert!(!state.has_changed());
        state.clear_batch();
        assert!(state.batch_selection.is_empty());
        assert_eq!(state.batch_count(), 0);
        assert_eq!(state.selected, Some(1));
    }

    #[test]
    fn pending_style_cards_selected_batch_and_model_apply() {
        let mut state = CaptionsPanelState {
            cues: vec![cue(0.0, 1.0, "a"), cue(2.0, 3.0, "b"), cue(4.0, 5.0, "c")],
            selected: Some(0),
            ..CaptionsPanelState::default()
        };
        // Selected-cue queueing dirties once; re-queueing the same card is clean.
        assert!(state.apply_style_card_to_selected(CaptionStylePreset::Bold));
        assert_eq!(state.style_preset, CaptionStylePreset::Bold);
        assert!(state.has_changed());
        state.mark_clean();
        assert!(state.apply_style_card_to_selected(CaptionStylePreset::Bold));
        assert!(!state.has_changed(), "identical queued card is a no-op");
        // Batch queueing covers every ticked cue, distinct-counted.
        state.toggle_batch_select(0);
        state.toggle_batch_select(2);
        assert_eq!(
            state.apply_style_card_to_batch(CaptionStylePreset::Minimal),
            2
        );
        assert_eq!(state.pending_style_cards.len(), 2);
        assert_eq!(
            state.pending_style_cards.get(&2),
            Some(&CaptionStylePreset::Minimal)
        );
        // Consuming the queue styles the model cues; cue 1 is untouched.
        let mut subtitles = vec![model_subtitle(), model_subtitle(), model_subtitle()];
        assert_eq!(state.apply_pending_style_cards(&mut subtitles), 2);
        assert_eq!(subtitles[0].style, Some(style_card_to_model(CaptionStylePreset::Minimal)));
        assert_eq!(subtitles[1].style, None);
        assert_eq!(subtitles[2].style, Some(style_card_to_model(CaptionStylePreset::Minimal)));
        state.clear_pending_style_cards();
        assert!(state.pending_style_cards.is_empty());
        assert_eq!(state.apply_pending_style_cards(&mut subtitles), 0);
        // Nothing selected: preset is recorded, nothing queued.
        let mut empty = CaptionsPanelState::default();
        assert!(!empty.apply_style_card_to_selected(CaptionStylePreset::Pop));
        assert_eq!(empty.style_preset, CaptionStylePreset::Pop);
        assert!(empty.pending_style_cards.is_empty());
    }

    #[test]
    fn render_panel_ops_smoke_headless() {
        // Headless egui smoke (house pattern): rendering the full panel —
        // style row, batch checkboxes, selected-cue Split/Merge/Nudge
        // buttons — with no input events must not panic and must not
        // mutate the cues (buttons only fire on real clicks).
        // Pin the user-visible hint rendered under the export row's
        // font-size drag (T2994/T2988) so its wording cannot drift.
        assert_eq!(
            ASS_FONT_SIZE_HINT,
            "Font size is the only panel style control; any value off 48 \
             overrides per-cue styles. Untouched = per-cue styles burn in."
        );
        let ctx = egui::Context::default();
        let mut state = CaptionsPanelState {
            cues: vec![cue(0.0, 2.0, "hello world"), cue(3.0, 5.0, "next cue")],
            selected: Some(0),
            ..CaptionsPanelState::default()
        };
        let before = state.cues.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = render_captions_panel(ui, &mut state, 1.0);
            });
        });
        assert_eq!(state.cues, before, "render without clicks mutates nothing");
        assert_eq!(state.selected, Some(0));
        // Empty panel renders too.
        let mut empty = CaptionsPanelState::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = render_captions_panel(ui, &mut empty, 0.0);
            });
        });
        assert!(empty.cues.is_empty());
    }

    // -- panel track filter (T3015) -----------------------------------------
    //
    // Decision pinned here: the filter is display-only over the
    // canonical flattened `cues`. `CaptionCueView` has no cue id and
    // `apply_captions_to_model` pairs positionally (truncating a
    // filtered slice), so rows/edits keep addressing cues by their
    // full-list index — never by display position. (T3079 exception:
    // the non-mutating Copy derivations do follow the filter — see
    // `copy_source_derivation_table_none_filtered_and_hidden_rules`.)

    #[test]
    fn track_filter_setter_sanitizes_and_round_trips_selector_state() {
        let mut state = CaptionsPanelState::default();
        assert_eq!(state.track_filter, None);
        assert_eq!(state.sanitized_track_filter(), None);
        // Trim + store; getter and label round-trip the same value.
        assert_eq!(
            state.set_track_filter(Some("  es  ")),
            Some("es".to_string())
        );
        assert_eq!(state.track_filter, Some("es".to_string()));
        assert_eq!(state.sanitized_track_filter(), Some("es".to_string()));
        assert_eq!(
            caption_track_filter_label(state.sanitized_track_filter().as_deref()),
            "es"
        );
        // Empty / whitespace / None all normalize to All tracks.
        for input in [Some(""), Some("   "), None] {
            assert_eq!(state.set_track_filter(input), None, "{input:?}");
            assert_eq!(state.track_filter, None);
            assert_eq!(caption_track_filter_label(input), "All tracks");
        }
        // Cap: an overlong id is capped at MAX_CAPTION_TRACK_FILTER_LEN.
        let long = "x".repeat(100);
        state.set_track_filter(Some(&long));
        let stored = state.track_filter.clone().expect("capped id stored");
        assert_eq!(stored.chars().count(), MAX_CAPTION_TRACK_FILTER_LEN);
        assert!(stored.chars().all(|ch| ch == 'x'));
        // Direct pub-field assignment is re-sanitized on read.
        state.track_filter = Some("  fr ".to_string());
        assert_eq!(state.sanitized_track_filter(), Some("fr".to_string()));
        state.track_filter = Some(String::new());
        assert_eq!(state.sanitized_track_filter(), None);
        // Clearing is panel-only: the changed flag is untouched.
        state.track_filter = Some("es".to_string());
        state.clear_track_filter();
        assert_eq!(state.track_filter, None);
        assert!(!state.has_changed());
        // Summary labels: id, id+language, and the default track.
        let summary = |id: &str, language: Option<&str>| CaptionTrackSummary {
            id: id.to_string(),
            language: language.map(str::to_string),
            cue_count: 2,
        };
        assert_eq!(
            caption_track_summary_label(&summary("es", Some("Spanish"))),
            "es (Spanish)"
        );
        assert_eq!(caption_track_summary_label(&summary("en", None)), "en");
        assert_eq!(
            caption_track_summary_label(&summary("", None)),
            "Default track"
        );
    }

    #[test]
    fn panel_track_display_derivation_table_matches_pick() {
        let cues = vec![
            tracked_cue(0.0, 1.0, "untagged", None),
            tracked_cue(1.0, 2.0, "empty-tagged", Some("")),
            tracked_cue(2.0, 3.0, "english", Some("en")),
            tracked_cue(3.0, 4.0, "spanish one", Some("es")),
            tracked_cue(4.0, 5.0, "spanish two", Some("es")),
        ];
        // (directly assigned field, expected full-list display indices)
        let cases: Vec<(Option<String>, Vec<usize>)> = vec![
            (None, vec![0, 1, 2, 3, 4]),
            // Some("") reads as all tracks (pick's native rule).
            (Some(String::new()), vec![0, 1, 2, 3, 4]),
            (Some("en".to_string()), vec![2]),
            (Some("es".to_string()), vec![3, 4]),
            (Some("missing".to_string()), vec![]),
            // Case-sensitive, like pick_caption_track.
            (Some("ES".to_string()), vec![]),
        ];
        for (filter, expected) in cases {
            let state = CaptionsPanelState {
                cues: cues.clone(),
                track_filter: filter.clone(),
                ..CaptionsPanelState::default()
            };
            assert_eq!(
                state.display_cue_indices(),
                expected,
                "filter {filter:?}"
            );
            // Display refs are exactly pick_caption_track's output
            // under the sanitized filter (index-preserving form).
            let shown: Vec<&str> = state
                .display_cues()
                .iter()
                .map(|cue| cue.text.as_str())
                .collect();
            let picked: Vec<&str> = pick_caption_track(
                &state.cues,
                state.sanitized_track_filter().as_deref(),
            )
            .iter()
            .map(|cue| cue.text.as_str())
            .collect();
            assert_eq!(shown, picked, "filter {filter:?}");
            for index in 0..state.cues.len() {
                assert_eq!(
                    state.is_cue_displayed(index),
                    expected.contains(&index),
                    "filter {filter:?} index {index}"
                );
            }
            assert!(!state.is_cue_displayed(99));
        }
        // Selector options: distinct ids present, default track excluded.
        let state = CaptionsPanelState {
            cues,
            ..CaptionsPanelState::default()
        };
        let binding = state.caption_tracks();
        let all_ids: Vec<&str> = binding
            .iter()
            .map(|track| track.id.as_str())
            .collect();
        assert_eq!(all_ids, ["", "en", "es"]);
        let binding = state.selectable_caption_tracks();
        let selectable_ids: Vec<&str> = binding
            .iter()
            .map(|track| track.id.as_str())
            .collect();
        assert_eq!(selectable_ids, ["en", "es"]);
    }

    #[test]
    fn panel_track_filter_edits_use_original_indices_and_write_back_safely() {
        let interleaved = vec![
            tracked_cue(0.0, 1.0, "en one", Some("en")),
            tracked_cue(2.0, 3.0, "es one", Some("es")),
            tracked_cue(4.0, 5.0, "en two", Some("en")),
            tracked_cue(6.0, 7.0, "es two", Some("es")),
        ];
        let mut state = CaptionsPanelState {
            cues: interleaved.clone(),
            ..CaptionsPanelState::default()
        };
        state.set_track_filter(Some("es"));
        assert_eq!(state.display_cue_indices(), [1, 3]);
        // Clicking the first displayed row selects by original index
        // (1), not display position (0), and seeks to that cue.
        assert_eq!(state.click_cue(state.display_cue_indices()[0]), Some(2.0));
        assert_eq!(state.selected, Some(1));
        assert!(state.selected_is_displayed());
        // Text edit lands on cues[1] only.
        assert!(state.update_selected_text("es edited"));
        assert_eq!(state.cues[1].text, "es edited");
        assert_eq!(state.cues[0].text, "en one");
        assert_eq!(state.cues[2].text, "en two");
        // Batch + style cards likewise key by original index.
        assert!(state.toggle_batch_select(3));
        assert_eq!(state.batch_selection, [3]);
        assert_eq!(state.apply_style_card_to_batch(CaptionStylePreset::Bold), 1);
        assert_eq!(
            state.pending_style_cards.keys().copied().collect::<Vec<_>>(),
            [3]
        );
        // Merge gating: selected es cue's next full-list cue is the en
        // cue at 2 (not displayed-adjacent), so no cross-track merge;
        // the last displayed cue has no merge either.
        assert!(!state.can_merge_selected_with_next_in_display());
        state.selected = Some(3);
        assert!(!state.can_merge_selected_with_next_in_display());
        state.clear_track_filter();
        state.selected = Some(1);
        assert!(state.can_merge_selected_with_next_in_display());
        // Hidden-track selection: retained, not displayed, no merge.
        state.set_track_filter(Some("es"));
        state.selected = Some(0);
        assert!(!state.selected_is_displayed());
        assert!(!state.can_merge_selected_with_next_in_display());
        // Write-back over the FULL vec: no truncation, model-only
        // fields (id, track) stay with their positions, edit at [1].
        let mut subtitles: Vec<model::Subtitle> = Vec::new();
        for (index, cue) in interleaved.iter().enumerate() {
            let mut subtitle = model_subtitle();
            subtitle.id = format!("sub-{index}");
            subtitle.text = cue.text.clone();
            subtitle.start_time = cue.start_sec;
            subtitle.end_time = cue.end_sec;
            subtitle.caption_track_id = cue.caption_track_id.clone();
            subtitles.push(subtitle);
        }
        let mut project = project_with_subtitles(subtitles);
        apply_captions_to_model(&mut project, &state.cues);
        assert_eq!(project.timeline.subtitles.len(), 4);
        let written = &project.timeline.subtitles;
        assert_eq!(written[0].id, "sub-0");
        assert_eq!(written[0].text, "en one");
        assert_eq!(written[1].id, "sub-1");
        assert_eq!(written[1].text, "es edited");
        assert_eq!(written[1].caption_track_id.as_deref(), Some("es"));
        assert_eq!(written[2].id, "sub-2");
        assert_eq!(written[2].text, "en two");
        assert_eq!(written[3].id, "sub-3");
        assert_eq!(written[3].text, "es two");
    }

    #[test]
    fn panel_track_filter_tags_cues_added_at_playhead() {
        let mut state = CaptionsPanelState {
            cues: vec![tracked_cue(10.0, 13.0, "later es", Some("es"))],
            draft_text: "Hola".to_string(),
            ..CaptionsPanelState::default()
        };
        state.set_track_filter(Some("es"));
        let added = state.add_caption_at_playhead(2.0);
        assert_eq!(added.caption_track_id, Some("es".to_string()));
        assert!(state.selected_is_displayed());
        let selected = state.selected.expect("added cue selected");
        assert_eq!(state.cues[selected], added);
        assert!(state.display_cue_indices().contains(&selected));
        // No filter: the pre-existing untagged landing is unchanged.
        let mut plain = CaptionsPanelState::default();
        let added_plain = plain.add_caption_at_playhead(0.0);
        assert_eq!(added_plain.caption_track_id, None);
    }

    #[test]
    fn render_panel_with_track_filter_smoke_retains_hidden_selection() {
        // Headless: a selected cue on a filtered-out track renders
        // without an editor and keeps its selection; no click mutates.
        let ctx = egui::Context::default();
        let mut state = CaptionsPanelState {
            cues: vec![
                tracked_cue(0.0, 2.0, "english", Some("en")),
                tracked_cue(3.0, 5.0, "spanish", Some("es")),
            ],
            selected: Some(0),
            ..CaptionsPanelState::default()
        };
        state.set_track_filter(Some("es"));
        let before = state.cues.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = render_captions_panel(ui, &mut state, 1.0);
            });
        });
        assert_eq!(state.cues, before, "render without clicks mutates nothing");
        assert_eq!(state.selected, Some(0), "hidden selection retained");
        assert_eq!(state.track_filter, Some("es".to_string()));
        // Displayed selection likewise retained under the filter.
        state.selected = Some(1);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = render_captions_panel(ui, &mut state, 1.0);
            });
        });
        assert_eq!(state.cues, before);
        assert_eq!(state.selected, Some(1));
    }

    #[test]
    fn copy_source_derivation_table_none_filtered_and_hidden_rules() {
        // T3079: `copy_*_text` is the exact source the Copy SRT/VTT/ASS
        // handlers pass to `ui.ctx().copy_text`. Table: no filter ->
        // legacy whole-list byte-identical; sanitized `Some(es)` ->
        // only that track; hidden cues follow each builder's own rule
        // (SRT/VTT keep them, ASS skips them).
        let cues = vec![
            tracked_cue(0.0, 1.0, "Hello EN", Some("en")),
            cue(1.0, 2.0, "Hello default"),
            tracked_cue(2.0, 3.0, "Hola", Some("es")),
            CaptionCueView {
                hidden: true,
                ..tracked_cue(3.0, 4.0, "Hola oculto", Some("es"))
            },
            CaptionCueView {
                hidden: true,
                ..tracked_cue(4.0, 5.0, "Secret EN", Some("en"))
            },
        ];
        let mut state = CaptionsPanelState {
            cues: cues.clone(),
            ..CaptionsPanelState::default()
        };

        // None -> all tracks, byte-identical to the legacy builders.
        assert_eq!(state.copy_srt_text(), build_srt(&cues));
        assert_eq!(state.copy_vtt_text(), build_vtt(&cues));
        assert_eq!(
            state.copy_ass_text(),
            build_ass_with_style(&cues, &state.ass_style)
        );
        // Hidden rules unfiltered: SRT/VTT keep hidden cues, ASS drops
        // both (3 visible Dialogues remain).
        assert!(state.copy_srt_text().contains("Hola oculto"));
        assert!(state.copy_srt_text().contains("Secret EN"));
        assert!(state.copy_vtt_text().contains("Hola oculto"));
        let ass_all = state.copy_ass_text();
        assert!(!ass_all.contains("Hola oculto"), "{ass_all:?}");
        assert!(!ass_all.contains("Secret EN"), "{ass_all:?}");
        assert_eq!(ass_all.matches("Dialogue:").count(), 3, "{ass_all:?}");

        // Empty/whitespace directly assigned -> sanitized to None ->
        // still the legacy whole-list output.
        state.track_filter = Some("   ".to_string());
        assert_eq!(state.copy_srt_text(), build_srt(&cues));
        assert_eq!(state.copy_vtt_text(), build_vtt(&cues));

        // Padded direct assignment re-sanitizes on read to "es", so
        // derivation follows the sanitized filter, not the raw field.
        state.track_filter = Some("  es  ".to_string());
        assert_eq!(
            state.copy_srt_text(),
            build_srt_for_caption_track(&cues, Some("es"))
        );

        // Some(es) via the setter -> filtered to the es track only.
        state.set_track_filter(Some("es"));
        let srt_es = state.copy_srt_text();
        assert_eq!(srt_es, build_srt_for_caption_track(&cues, Some("es")));
        // Numbering restarts over the picked subset; the hidden es
        // cue is kept by SRT (and excluded en/default cues are gone).
        assert!(
            srt_es.contains("1\n00:00:02,000 --> 00:00:03,000\nHola"),
            "{srt_es:?}"
        );
        assert!(srt_es.contains("Hola oculto"), "{srt_es:?}");
        assert!(!srt_es.contains("Hello EN"), "{srt_es:?}");
        assert!(!srt_es.contains("Hello default"), "{srt_es:?}");
        assert!(!srt_es.contains("Secret EN"), "{srt_es:?}");
        let vtt_es = state.copy_vtt_text();
        assert_eq!(vtt_es, build_vtt_for_caption_track(&cues, Some("es")));
        assert!(vtt_es.contains("Hola oculto"), "{vtt_es:?}");
        assert!(!vtt_es.contains("Hello EN"), "{vtt_es:?}");
        // ASS: filtered AND hidden-skipped — only visible "Hola".
        let ass_es = state.copy_ass_text();
        assert_eq!(
            ass_es,
            build_ass_with_style_for_caption_track(&cues, &state.ass_style, Some("es"))
        );
        assert!(ass_es.contains(
            "Dialogue: 0,0:00:02.00,0:00:03.00,Default,,0,0,0,,Hola"
        ), "{ass_es:?}");
        assert!(!ass_es.contains("Hola oculto"), "{ass_es:?}");
        assert_eq!(ass_es.matches("Dialogue:").count(), 1, "{ass_es:?}");

        // Panel ASS style still applies under a filter, and the
        // unfiltered ASS derivation stays byte-identical with it.
        let mut style = AssStyle::default();
        style.font_size = 60;
        state.ass_style = style.clone();
        assert_eq!(
            state.copy_ass_text(),
            build_ass_with_style_for_caption_track(&cues, &style, Some("es"))
        );
        state.clear_track_filter();
        assert_eq!(
            state.copy_ass_text(),
            build_ass_with_style(&cues, &style)
        );

        // Active filter matching no track -> each builder's empty doc.
        state.set_track_filter(Some("fr"));
        assert_eq!(state.copy_srt_text(), "");
        assert_eq!(state.copy_vtt_text(), "WEBVTT\n\n");
        let ass_fr = state.copy_ass_text();
        assert_eq!(ass_fr.matches("Dialogue:").count(), 0, "{ass_fr:?}");
        assert!(ass_fr.contains("[Events]"), "{ass_fr:?}");

        // Derivation is pure source selection: cues and the changed
        // flag are untouched by every row above.
        assert_eq!(state.cues, cues);
        assert!(!state.has_changed());
    }

    #[test]
    fn timecode_range_formats_both_ends() {
        let c = cue(65.5, 68.0, "hi");
        assert_eq!(c.timecode_range(), "01:05.5 – 01:08.0");
        assert_eq!(timecode_range(&c), c.timecode_range());
    }

    #[test]
    fn format_cue_times_mirrors_srt_timestamps() {
        // Each bound is exactly `format_srt_timestamp` (HH:MM:SS,mmm):
        // millisecond precision and hours, unlike `timecode_range`.
        assert_eq!(format_cue_times(0.0, 0.0), "00:00:00,000 → 00:00:00,000");
        assert_eq!(format_cue_times(1.5, 65.25), "00:00:01,500 → 00:01:05,250");
        assert_eq!(
            format_cue_times(3661.25, 3662.5),
            "01:01:01,250 → 01:01:02,500"
        );
        // Rounding carries into the next unit; bad inputs sanitize to 0.
        assert_eq!(
            format_cue_times(59.9999, f64::INFINITY),
            "00:01:00,000 → 00:00:00,000"
        );
        assert_eq!(format_cue_times(-2.0, f64::NAN), "00:00:00,000 → 00:00:00,000");
    }

    #[test]
    fn cue_meta_label_prefixes_nonblank_speaker_only() {
        // No speaker: bare times.
        let no_speaker = cue(0.0, 2.0, "hi");
        assert_eq!(cue_meta_label(&no_speaker), "00:00:00,000 → 00:00:02,000");
        assert_eq!(no_speaker.meta_label(), cue_meta_label(&no_speaker));

        // Non-blank speaker: `"{speaker}: {start} → {end}"`, trimmed.
        let ada = CaptionCueView::new(0.0, 2.0, "hi", Some("Ada".to_string()));
        assert_eq!(cue_meta_label(&ada), "Ada: 00:00:00,000 → 00:00:02,000");
        let padded = CaptionCueView::new(0.0, 2.0, "hi", Some("  Ada  ".to_string()));
        assert_eq!(
            cue_meta_label(&padded),
            "Ada: 00:00:00,000 → 00:00:02,000"
        );
        // Interior CR/LF flatten to a space (as in `build_srt`).
        let newline = CaptionCueView::new(0.0, 2.0, "hi", Some("Ada\nLovelace".to_string()));
        assert_eq!(
            cue_meta_label(&newline),
            "Ada Lovelace: 00:00:00,000 → 00:00:02,000"
        );

        // Blank/empty speakers never prefix.
        for speaker in [Some(String::new()), Some("   ".to_string())] {
            let c = CaptionCueView::new(0.0, 2.0, "hi", speaker);
            assert_eq!(cue_meta_label(&c), "00:00:00,000 → 00:00:02,000");
        }
    }

    // -- SRT / VTT export -----------------------------------------------------

    #[test]
    fn export_timestamps_format_hours_minutes_and_milliseconds() {
        assert_eq!(format_srt_timestamp(0.0), "00:00:00,000");
        assert_eq!(format_srt_timestamp(1.5), "00:00:01,500");
        assert_eq!(format_srt_timestamp(65.25), "00:01:05,250");
        assert_eq!(format_srt_timestamp(3661.25), "01:01:01,250");
        // Rounding to the nearest millisecond carries into the next unit.
        assert_eq!(format_srt_timestamp(59.9999), "00:01:00,000");
        assert_eq!(format_srt_timestamp(3599.9999), "01:00:00,000");
        // Bad inputs sanitize to zero.
        assert_eq!(format_srt_timestamp(-2.0), "00:00:00,000");
        assert_eq!(format_srt_timestamp(f64::NAN), "00:00:00,000");
        assert_eq!(format_srt_timestamp(f64::INFINITY), "00:00:00,000");

        assert_eq!(format_vtt_timestamp(0.0), "00:00:00.000");
        assert_eq!(format_vtt_timestamp(65.5), "00:01:05.500");
        assert_eq!(format_vtt_timestamp(3661.25), "01:01:01.250");
        assert_eq!(format_vtt_timestamp(-1.0), "00:00:00.000");
    }

    #[test]
    fn build_srt_multi_cue_sorts_numbers_and_formats_timestamps() {
        let cues = vec![cue(2.0, 4.0, "Second"), cue(0.5, 1.5, "First")];
        assert_eq!(
            build_srt(&cues),
            "1\n00:00:00,500 --> 00:00:01,500\nFirst\n\n\
             2\n00:00:02,000 --> 00:00:04,000\nSecond\n"
        );
    }

    #[test]
    fn build_vtt_multi_cue_sorts_numbers_and_formats_timestamps() {
        let cues = vec![cue(3.0, 4.25, "Second"), cue(0.0, 1.5, "First")];
        assert_eq!(
            build_vtt(&cues),
            "WEBVTT\n\n1\n00:00:00.000 --> 00:00:01.500\nFirst\n\n\
             2\n00:00:03.000 --> 00:00:04.250\nSecond\n"
        );
    }

    #[test]
    fn build_srt_and_vtt_prefix_speaker() {
        let cues = vec![
            CaptionCueView::new(0.0, 1.0, "hello", Some("Ada".to_string())),
            CaptionCueView::new(1.5, 2.5, "hi", Some("  ".to_string())),
            cue(3.0, 4.0, "anon"),
        ];
        assert_eq!(
            build_srt(&cues),
            "1\n00:00:00,000 --> 00:00:01,000\nAda: hello\n\n\
             2\n00:00:01,500 --> 00:00:02,500\nhi\n\n\
             3\n00:00:03,000 --> 00:00:04,000\nanon\n"
        );
        assert_eq!(
            build_vtt(&cues),
            "WEBVTT\n\n1\n00:00:00.000 --> 00:00:01.000\n<v Ada>hello</v>\n\n\
             2\n00:00:01.500 --> 00:00:02.500\nhi\n\n\
             3\n00:00:03.000 --> 00:00:04.000\nanon\n"
        );
    }

    #[test]
    fn build_srt_sanitizes_speaker_prefix_newlines_and_padding() {
        let cues = vec![
            CaptionCueView::new(
                0.0,
                1.0,
                "hello",
                Some("  Ada\nLovelace  ".to_string()),
            ),
            CaptionCueView::new(1.5, 2.5, "hi", Some("Bob\n\nSmith".to_string())),
        ];
        let srt = build_srt(&cues);
        // Padding trimmed and newline replaced with a space.
        assert!(
            srt.contains("Ada Lovelace: hello"),
            "speaker prefix sanitized: {srt:?}"
        );
        assert_eq!(srt.lines().nth(2), Some("Ada Lovelace: hello"));
        // A blank line inside the speaker must not terminate the SRT block:
        // the only "\n\n" in the document is the block separator.
        assert!(
            srt.contains("Smith: hi"),
            "second block intact: {srt:?}"
        );
        assert!(!srt.contains("Ada\nLovelace"), "{srt:?}");
        assert!(!srt.contains("Bob\n"), "{srt:?}");
        assert_eq!(srt.matches("\n\n").count(), 1, "{srt:?}");
    }

    #[test]
    fn build_srt_and_vtt_handle_empty_and_unselectable_cues() {
        assert_eq!(build_srt(&[]), "");
        assert_eq!(build_vtt(&[]), "WEBVTT\n\n");

        // Blank-text and non-positive-duration cues are dropped; if none
        // remain the outputs are the same empty documents as above.
        let cues = vec![
            cue(0.0, 1.0, "   "),
            cue(2.0, 2.0, "nope"),
            cue(3.0, 1.0, "backwards"),
        ];
        assert_eq!(build_srt(&cues), "");
        assert_eq!(build_vtt(&cues), "WEBVTT\n\n");
    }

    // -- SRT / VTT import: parse_srt / parse_vtt / to_srt / to_vtt ----------

    #[test]
    fn parse_srt_golden_roundtrip_multiline() {
        let input = concat!(
            "1\n00:00:00,500 --> 00:00:01,500\nFirst line\nsecond line\n\n",
            "2\n00:01:05,250 --> 01:01:01,250\nLater\n",
        );
        let parsed = parse_srt(input).expect("golden SRT parses");
        assert_eq!(
            parsed,
            vec![
                cue(0.5, 1.5, "First line\nsecond line"),
                cue(65.25, 3661.25, "Later"),
            ]
        );
        // Serializing the parsed cues reproduces the golden document.
        assert_eq!(to_srt(&parsed), input);
        // `to_srt` sorts like `build_srt`, so reversed input is the same.
        let reversed: Vec<CaptionCueView> = parsed.iter().rev().cloned().collect();
        assert_eq!(to_srt(&reversed), input);
    }

    #[test]
    fn parse_srt_tolerates_bom_crlf_extra_blank_lines_and_missing_index() {
        let input = concat!(
            "\u{feff}\r\n\r\n",
            "1\r\n00:00:00,000 --> 00:00:01,000\r\nHello\r\n",
            "\r\n\r\n\r\n",
            "00:00:02,000 --> 00:00:03,500\r\nNo index",
        );
        assert_eq!(
            parse_srt(input).expect("CRLF SRT parses"),
            vec![cue(0.0, 1.0, "Hello"), cue(2.0, 3.5, "No index")]
        );
    }

    #[test]
    fn parse_srt_malformed_timestamp_names_block() {
        // Single-dash arrow in the second block.
        let err = parse_srt(
            "1\n00:00:00,000 --> 00:00:01,000\nok\n\n\
             2\n00:00:02,000 -> 00:00:03,000\nbad arrow\n",
        )
        .unwrap_err();
        assert!(err.contains("block 2"), "{err:?}");
        assert!(err.contains("00:00:02,000 ->"), "{err:?}");

        // Garbage start timestamp in the first block.
        let err = parse_srt("1\nzero --> 00:00:01,000\nx\n").unwrap_err();
        assert!(err.contains("block 1"), "{err:?}");

        // Index line with no timing line after it.
        let err = parse_srt("7\n").unwrap_err();
        assert!(err.contains("block 1"), "{err:?}");
        assert!(err.contains("index 7"), "{err:?}");
    }

    #[test]
    fn parse_srt_drops_degenerate_and_blank_and_loses_speaker() {
        let input = concat!(
            // Kept, out of chronological order: file order is preserved
            // and the SRT `Speaker: ` prefix stays plain text.
            "1\n00:00:05,000 --> 00:00:06,000\nAda: later\n\n",
            "2\n00:00:03,000 --> 00:00:02,000\nbackwards\n\n",
            "3\n00:00:04,000 --> 00:00:04,000\nzero length\n\n",
            "4\n00:00:07,000 --> 00:00:08,000\n   \n\n",
            "5\n00:00:00,000 --> 00:00:01,000\nearly\n",
        );
        let parsed = parse_srt(input).expect("degenerate SRT parses");
        assert_eq!(
            parsed,
            vec![cue(5.0, 6.0, "Ada: later"), cue(0.0, 1.0, "early")]
        );
        assert_eq!(parsed[0].speaker, None);
    }

    #[test]
    fn to_srt_and_to_vtt_match_builders_and_empty_documents() {
        let cues = vec![
            CaptionCueView::new(1.5, 2.5, "hi", Some("Ada".to_string())),
            cue(0.0, 1.0, "hello"),
        ];
        assert_eq!(to_srt(&cues), build_srt(&cues));
        assert_eq!(to_vtt(&cues), build_vtt(&cues));
        assert_eq!(to_srt(&[]), "");
        assert_eq!(to_vtt(&[]), "WEBVTT\n\n");

        // Documented SRT speaker loss: the prefix is not recovered.
        let reparsed = parse_srt(&to_srt(&cues[..1])).expect("own SRT parses");
        assert_eq!(reparsed, vec![cue(1.5, 2.5, "Ada: hi")]);
    }

    #[test]
    fn parse_vtt_golden_roundtrip_voice_tags_and_entities() {
        let input = concat!(
            "WEBVTT\n\n",
            "1\n00:00:00.000 --> 00:00:01.500\n<v Ada Lovelace>Hello &amp; welcome</v>\n\n",
            "2\n00:00:02.000 --> 00:00:03.250\nFish &amp; Chips &lt;3 &amp;lt; literally\n\n",
            "3\n00:00:04.000 --> 00:00:05.500\n<v Bob>first\nsecond</v>\n",
        );
        let parsed = parse_vtt(input).expect("golden VTT parses");
        assert_eq!(
            parsed,
            vec![
                CaptionCueView::new(
                    0.0,
                    1.5,
                    "Hello & welcome",
                    Some("Ada Lovelace".to_string()),
                ),
                // `&amp;lt;` decodes once, to `&lt;`, not to `<`.
                cue(2.0, 3.25, "Fish & Chips <3 &lt; literally"),
                CaptionCueView::new(4.0, 5.5, "first\nsecond", Some("Bob".to_string())),
            ]
        );
        // Voice tags and entities survive the serialize round trip.
        assert_eq!(to_vtt(&parsed), input);
    }

    #[test]
    fn parse_vtt_skips_notes_ignores_cue_settings_and_tolerates_crlf() {
        let input = concat!(
            "WEBVTT - a title follows the header\r\n\r\n",
            "NOTE this block is skipped\r\nstill skipped\r\n\r\n",
            "NOTE\r\na multiline note\r\n\r\n",
            "REGION\r\nid:fred\r\n\r\n",
            "STYLE\r\n::cue { color: lime }\r\n\r\n",
            "cue-1\r\n00:00:01.000 --> 00:00:02.500 align:start position:0%\r\nStyled\r\n\r\n",
            "00:03.000 --> 00:04.500\r\nsecond cue without identifier",
        );
        assert_eq!(
            parse_vtt(input).expect("CRLF VTT parses"),
            vec![cue(1.0, 2.5, "Styled"), cue(3.0, 4.5, "second cue without identifier")]
        );
    }

    #[test]
    fn parse_vtt_requires_header_and_malformed_timestamp_names_block() {
        for missing in [
            "",
            "   \n\n",
            "00:00:01.000 --> 00:00:02.000\nno header\n",
            "WEBVTTX\n\n00:00:01.000 --> 00:00:02.000\nx\n",
        ] {
            let err = parse_vtt(missing).unwrap_err();
            assert!(err.contains("missing WEBVTT header"), "{missing:?}: {err:?}");
        }
        // Header-only documents (with BOM) are valid and empty.
        assert_eq!(parse_vtt("WEBVTT\n\n").unwrap(), vec![]);
        assert_eq!(
            parse_vtt("\u{feff}WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHi\n").unwrap(),
            vec![cue(0.0, 1.0, "Hi")]
        );

        // Comma millis are malformed in WebVTT: the second cue block.
        let err = parse_vtt(
            "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nok\n\n\
             cue-2\n00:00:03,000 --> 00:00:04,000\nbad millis\n",
        )
        .unwrap_err();
        assert!(err.contains("block 2"), "{err:?}");
    }

    #[test]
    fn parse_vtt_drops_degenerate_and_blank_and_handles_partial_voice() {
        let input = concat!(
            "WEBVTT\n\n",
            "00:00:02.000 --> 00:00:01.000\nbackwards\n\n",
            "00:00:03.000 --> 00:00:03.000\nzero length\n\n",
            "00:00:04.000 --> 00:00:05.000\n\n\n",
            "00:00:07.000 --> 00:00:08.000\nSay <v Ada>hello</v> now\n\n",
            "00:00:09.000 --> 00:00:10.000\n<v >anon</v>\n",
        );
        assert_eq!(
            parse_vtt(input).expect("degenerate VTT parses"),
            vec![
                CaptionCueView::new(
                    7.0,
                    8.0,
                    "Say hello now",
                    Some("Ada".to_string()),
                ),
                cue(9.0, 10.0, "anon"),
            ]
        );
    }

    #[test]
    fn parse_srt_empty_input_is_empty_cues() {
        assert_eq!(parse_srt("").unwrap(), vec![]);
        assert_eq!(parse_srt("\n \n\r\n").unwrap(), vec![]);
    }

    // -- SRT / VTT file IO wrappers: cues_from_*_file / write_*_file ----------

    /// Unique empty directory under the OS temp dir for one test (the
    /// crate has no `tempfile` dev-dependency; same pattern as
    /// `project_io`'s / `waveform`'s tests).
    fn caption_files_temp_dir(tag: &str) -> std::path::PathBuf {
        let unique = format!(
            "openreel-native-editor-{tag}-caption-files-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// One speaker cue plus one speakerless cue, already in start order
    /// (the builders sort, so file round-trips keep this order).
    fn caption_files_sample_cues() -> Vec<CaptionCueView> {
        vec![
            CaptionCueView::new(0.5, 1.5, "Hello world", Some("Ada".to_string())),
            cue(2.0, 3.5, "No speaker"),
        ]
    }

    #[test]
    fn srt_file_write_read_roundtrip_speaker_prefix_is_lossy_text() {
        let dir = caption_files_temp_dir("srt-roundtrip");
        let cues = caption_files_sample_cues();
        let path = dir.join("captions.srt");

        write_srt_file(&path, &cues).expect("write SRT file");
        // The file holds exactly the pure builder's output.
        assert_eq!(
            std::fs::read_to_string(&path).expect("read written SRT file"),
            to_srt(&cues)
        );

        let parsed = cues_from_srt_file(&path).expect("read SRT file");
        // Lossy pin (T1661): `speaker` always parses back as `None`, and
        // the `Ada: ` prefix `to_srt` emitted is ordinary text now. The
        // speakerless cue and every time round-trip exactly.
        assert_eq!(
            parsed,
            vec![cue(0.5, 1.5, "Ada: Hello world"), cue(2.0, 3.5, "No speaker")]
        );
        assert_eq!(parsed[0].speaker, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vtt_file_write_read_roundtrip_recovers_speaker() {
        let dir = caption_files_temp_dir("vtt-roundtrip");
        let cues = caption_files_sample_cues();
        let path = dir.join("captions.vtt");

        write_vtt_file(&path, &cues).expect("write WebVTT file");
        // The file holds exactly the pure builder's output.
        assert_eq!(
            std::fs::read_to_string(&path).expect("read written WebVTT file"),
            to_vtt(&cues)
        );

        // Unlike SRT, the `<v Ada>` voice tag round-trips the speaker,
        // so the cues come back exactly as written.
        let parsed = cues_from_vtt_file(&path).expect("read WebVTT file");
        assert_eq!(parsed, cues);
        assert_eq!(parsed[0].speaker, Some("Ada".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ass_file_write_read_roundtrip_recovers_speaker_prefix() {
        let dir = caption_files_temp_dir("ass-roundtrip");
        let cues = caption_files_sample_cues();
        let path = dir.join("captions.ass");

        write_ass_file(&path, &cues).expect("write ASS file");
        // The file holds exactly the pure builder's output.
        assert_eq!(
            std::fs::read_to_string(&path).expect("read written ASS file"),
            build_ass(&cues)
        );

        // Unlike SRT (lossy), the `Ada: ` text prefix `build_ass`
        // emits is parsed back as the speaker (`parse_ass` prefix
        // recovery), so the cues come back exactly as written; the
        // sample times are already centisecond-exact.
        let parsed = cues_from_ass_file(&path).expect("read ASS file");
        assert_eq!(parsed, cues);
        assert_eq!(parsed[0].speaker, Some("Ada".to_string()));

        // The file round-trip inherits the builder/parser loss
        // verbatim: braces are parenthesized on export and stay
        // parenthesized on import (speaker included).
        let lossy = vec![CaptionCueView::new(
            0.0,
            1.0,
            "{now}",
            Some("{Ada}".to_string()),
        )];
        let lossy_path = dir.join("lossy.ass");
        write_ass_file(&lossy_path, &lossy).expect("write lossy ASS file");
        assert_eq!(
            cues_from_ass_file(&lossy_path).expect("read lossy ASS file"),
            vec![CaptionCueView::new(
                0.0,
                1.0,
                "(now)",
                Some("(Ada)".to_string())
            )]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn caption_files_missing_file_err_names_path() {
        let dir = caption_files_temp_dir("missing");

        let missing_srt = dir.join("missing.srt");
        let err = cues_from_srt_file(&missing_srt).unwrap_err();
        assert!(
            err.contains(&missing_srt.display().to_string()),
            "{err:?}"
        );
        assert!(err.contains("failed to read SRT file"), "{err:?}");

        let missing_vtt = dir.join("missing.vtt");
        let err = cues_from_vtt_file(&missing_vtt).unwrap_err();
        assert!(
            err.contains(&missing_vtt.display().to_string()),
            "{err:?}"
        );
        assert!(err.contains("failed to read WebVTT file"), "{err:?}");

        let missing_ass = dir.join("missing.ass");
        let err = cues_from_ass_file(&missing_ass).unwrap_err();
        assert!(
            err.contains(&missing_ass.display().to_string()),
            "{err:?}"
        );
        assert!(err.contains("failed to read ASS file"), "{err:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn caption_files_malformed_err_names_path_and_block() {
        let dir = caption_files_temp_dir("malformed");

        let srt_path = dir.join("bad.srt");
        std::fs::write(&srt_path, "1\n00:00:02,000 -> 00:00:03,000\nbad arrow\n")
            .expect("write malformed SRT fixture");
        let err = cues_from_srt_file(&srt_path).unwrap_err();
        assert!(err.contains(&srt_path.display().to_string()), "{err:?}");
        assert!(err.contains("block 1"), "{err:?}");

        let vtt_path = dir.join("bad.vtt");
        std::fs::write(&vtt_path, "00:00:01.000 --> 00:00:02.000\nno header\n")
            .expect("write malformed WebVTT fixture");
        let err = cues_from_vtt_file(&vtt_path).unwrap_err();
        assert!(err.contains(&vtt_path.display().to_string()), "{err:?}");
        assert!(err.contains("missing WEBVTT header"), "{err:?}");

        let ass_path = dir.join("bad.ass");
        std::fs::write(
            &ass_path,
            concat!(
                "[Events]\n",
                "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
                "Dialogue: 0,0:00:01.00,bogus,Default,,0,0,0,,x\n",
            ),
        )
        .expect("write malformed ASS fixture");
        let err = cues_from_ass_file(&ass_path).unwrap_err();
        assert!(err.contains(&ass_path.display().to_string()), "{err:?}");
        assert!(err.contains("failed to parse ASS file"), "{err:?}");
        assert!(err.contains("line 3"), "{err:?}");
        assert!(err.contains("bogus"), "{err:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_srt_and_vtt_files_create_parent_dirs() {
        let dir = caption_files_temp_dir("create-parent");
        let cues = caption_files_sample_cues();

        // Neither nested parent exists yet; the writes must create them.
        let srt_path = dir.join("nested").join("deeper").join("captions.srt");
        assert!(!srt_path.parent().unwrap().exists());
        write_srt_file(&srt_path, &cues).expect("write SRT into new parent dirs");
        assert!(srt_path.is_file());
        // Readable back through the matching reader (lossy speaker, as above).
        assert_eq!(
            cues_from_srt_file(&srt_path).expect("read SRT from new parent dirs"),
            vec![cue(0.5, 1.5, "Ada: Hello world"), cue(2.0, 3.5, "No speaker")]
        );

        let vtt_path = dir.join("other").join("nested").join("captions.vtt");
        assert!(!vtt_path.parent().unwrap().exists());
        write_vtt_file(&vtt_path, &cues).expect("write WebVTT into new parent dirs");
        assert!(vtt_path.is_file());
        assert_eq!(
            cues_from_vtt_file(&vtt_path).expect("read WebVTT from new parent dirs"),
            cues
        );

        let ass_path = dir.join("third").join("nested").join("captions.ass");
        assert!(!ass_path.parent().unwrap().exists());
        write_ass_file(&ass_path, &cues).expect("write ASS into new parent dirs");
        assert!(ass_path.is_file());
        // Readable back through the matching reader (speaker prefix
        // recovered, as in the round-trip test above).
        assert_eq!(
            cues_from_ass_file(&ass_path).expect("read ASS from new parent dirs"),
            cues
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn txt_file_write_creates_parent_dirs_and_writes_timed_speaker_lines() {
        let dir = caption_files_temp_dir("txt-write");
        let cues = caption_files_sample_cues();
        let path = dir.join("nested").join("deeper").join("captions.txt");
        assert!(!path.parent().unwrap().exists());

        write_txt_file(&path, &cues).expect("write TXT into new parent dirs");
        assert!(path.is_file());
        // Exact `crate::transcript::build_txt(.., true, true)` output:
        // whole-second starts (0.5s -> `[00:00:00]`), `Ada: ` prefix on
        // the speaker cue only. There is no matching reader by design
        // (see `write_txt_file`), so this pins the written bytes only.
        assert_eq!(
            std::fs::read_to_string(&path).expect("read written TXT file"),
            "[00:00:00] Ada: Hello world\n[00:00:02] No speaker\n"
        );

        // Multiline cue text keeps its internal line break as an
        // untimestamped continuation line — one of the reasons the
        // format has no unambiguous reader.
        let multi_path = dir.join("multi.txt");
        let multi = vec![CaptionCueView::new(
            1.0,
            2.0,
            "line one\nline two",
            None,
        )];
        write_txt_file(&multi_path, &multi).expect("write multiline TXT file");
        assert_eq!(
            std::fs::read_to_string(&multi_path).expect("read multiline TXT file"),
            "[00:00:01] line one\nline two\n"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn txt_file_write_empty_selection_is_empty_and_err_names_path() {
        let dir = caption_files_temp_dir("txt-empty");

        // No selectable cues (empty input, and blank/degenerate-only)
        // inherits `build_txt`'s rule: an empty file.
        let empty_path = dir.join("empty.txt");
        write_txt_file(&empty_path, &[]).expect("write empty TXT file");
        assert_eq!(
            std::fs::read_to_string(&empty_path).expect("read empty TXT file"),
            ""
        );
        let unselectable = vec![cue(0.0, 1.0, "   "), cue(1.0, 1.0, "nope")];
        write_txt_file(&empty_path, &unselectable).expect("rewrite TXT file");
        assert_eq!(
            std::fs::read_to_string(&empty_path).expect("read rewritten TXT file"),
            ""
        );

        // Writing onto an existing directory fails and names the path.
        let err = write_txt_file(&dir, &caption_files_sample_cues()).unwrap_err();
        assert!(err.contains(&dir.display().to_string()), "{err:?}");
        assert!(err.contains("failed to write TXT file"), "{err:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_cues_file_dispatches_by_extension_case_insensitively() {
        let dir = caption_files_temp_dir("dispatch-write");
        let cues = caption_files_sample_cues();
        let txt_expected = "[00:00:00] Ada: Hello world\n[00:00:02] No speaker\n";

        let srt_path = dir.join("captions.srt");
        write_cues_file(&srt_path, &cues).expect("dispatch SRT write");
        assert_eq!(
            std::fs::read_to_string(&srt_path).expect("read dispatched SRT file"),
            to_srt(&cues)
        );

        let vtt_path = dir.join("captions.vtt");
        write_cues_file(&vtt_path, &cues).expect("dispatch WebVTT write");
        assert_eq!(
            std::fs::read_to_string(&vtt_path).expect("read dispatched WebVTT file"),
            to_vtt(&cues)
        );

        let ass_path = dir.join("captions.ass");
        write_cues_file(&ass_path, &cues).expect("dispatch ASS write");
        assert_eq!(
            std::fs::read_to_string(&ass_path).expect("read dispatched ASS file"),
            build_ass(&cues)
        );

        let txt_path = dir.join("captions.txt");
        write_cues_file(&txt_path, &cues).expect("dispatch TXT write");
        assert_eq!(
            std::fs::read_to_string(&txt_path).expect("read dispatched TXT file"),
            txt_expected
        );

        // Extension matching is case-insensitive.
        let upper_srt = dir.join("CAPTIONS.SRT");
        write_cues_file(&upper_srt, &cues).expect("dispatch uppercase SRT write");
        assert_eq!(
            std::fs::read_to_string(&upper_srt).expect("read uppercase SRT file"),
            to_srt(&cues)
        );
        let mixed_vtt = dir.join("captions.VtT");
        write_cues_file(&mixed_vtt, &cues).expect("dispatch mixed-case WebVTT write");
        assert_eq!(
            std::fs::read_to_string(&mixed_vtt).expect("read mixed-case WebVTT file"),
            to_vtt(&cues)
        );
        let upper_ass = dir.join("captions.Ass");
        write_cues_file(&upper_ass, &cues).expect("dispatch mixed-case ASS write");
        assert_eq!(
            std::fs::read_to_string(&upper_ass).expect("read mixed-case ASS file"),
            build_ass(&cues)
        );
        let upper_txt = dir.join("captions.TXT");
        write_cues_file(&upper_txt, &cues).expect("dispatch uppercase TXT write");
        assert_eq!(
            std::fs::read_to_string(&upper_txt).expect("read uppercase TXT file"),
            txt_expected
        );

        // Parent-directory creation is inherited from the delegated writers.
        let nested = dir.join("nested").join("deeper").join("captions.srt");
        write_cues_file(&nested, &cues).expect("dispatch SRT write into new parent dirs");
        assert!(nested.is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cues_from_file_dispatches_by_extension() {
        let dir = caption_files_temp_dir("dispatch-read");
        let cues = caption_files_sample_cues();

        let srt_path = dir.join("captions.srt");
        write_cues_file(&srt_path, &cues).expect("write SRT for dispatch read");
        // SRT stays lossy through the dispatcher, as through its own reader.
        assert_eq!(
            cues_from_file(&srt_path).expect("dispatch SRT read"),
            vec![cue(0.5, 1.5, "Ada: Hello world"), cue(2.0, 3.5, "No speaker")]
        );

        let vtt_path = dir.join("captions.vtt");
        write_cues_file(&vtt_path, &cues).expect("write WebVTT for dispatch read");
        assert_eq!(cues_from_file(&vtt_path).expect("dispatch WebVTT read"), cues);

        let ass_path = dir.join("captions.ass");
        write_cues_file(&ass_path, &cues).expect("write ASS for dispatch read");
        assert_eq!(cues_from_file(&ass_path).expect("dispatch ASS read"), cues);

        // Extension matching is case-insensitive on the read side too.
        let upper_vtt = dir.join("CAPTIONS.VTT");
        write_cues_file(&upper_vtt, &cues).expect("write uppercase WebVTT");
        assert_eq!(
            cues_from_file(&upper_vtt).expect("dispatch uppercase WebVTT read"),
            cues
        );
        let upper_srt = dir.join("CAPTIONS.SRT");
        write_cues_file(&upper_srt, &cues).expect("write uppercase SRT");
        assert_eq!(
            cues_from_file(&upper_srt).expect("dispatch uppercase SRT read"),
            vec![cue(0.5, 1.5, "Ada: Hello world"), cue(2.0, 3.5, "No speaker")]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn caption_file_dispatch_rejects_unknown_missing_extension_and_txt_reads() {
        let dir = caption_files_temp_dir("dispatch-unknown");
        let cues = caption_files_sample_cues();

        // Unknown extension: exact documented error, and no file is created.
        let unknown = dir.join("captions.xyz");
        assert_eq!(
            write_cues_file(&unknown, &cues).unwrap_err(),
            "unsupported caption file extension: xyz"
        );
        assert!(!unknown.exists());
        assert_eq!(
            cues_from_file(&unknown).unwrap_err(),
            "unsupported caption file extension: xyz"
        );

        // No extension: the same error with an empty `ext`.
        let no_ext = dir.join("captions");
        assert_eq!(
            write_cues_file(&no_ext, &cues).unwrap_err(),
            "unsupported caption file extension: "
        );
        assert!(!no_ext.exists());
        assert_eq!(
            cues_from_file(&no_ext).unwrap_err(),
            "unsupported caption file extension: "
        );

        // The error reports the extension as written (case preserved).
        let upper_unknown = dir.join("captions.XYZ");
        assert_eq!(
            write_cues_file(&upper_unknown, &cues).unwrap_err(),
            "unsupported caption file extension: XYZ"
        );
        assert!(!upper_unknown.exists());

        // TXT dispatches for writing but is rejected for reading: it is
        // write-only (lossy/ambiguous — see `write_txt_file`).
        let txt_path = dir.join("captions.txt");
        write_cues_file(&txt_path, &cues).expect("dispatch TXT write");
        assert!(txt_path.is_file());
        assert_eq!(
            cues_from_file(&txt_path).unwrap_err(),
            "unsupported caption file extension: txt"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn caption_format_from_extension_table_case_insensitive_dot_optional() {
        for (ext, expected) in [
            ("srt", CaptionFileFormat::Srt),
            (".srt", CaptionFileFormat::Srt),
            ("SRT", CaptionFileFormat::Srt),
            (".SRT", CaptionFileFormat::Srt),
            ("sRt", CaptionFileFormat::Srt),
            ("vtt", CaptionFileFormat::Vtt),
            (".vtt", CaptionFileFormat::Vtt),
            ("VTT", CaptionFileFormat::Vtt),
            (".VtT", CaptionFileFormat::Vtt),
            ("ass", CaptionFileFormat::Ass),
            (".ass", CaptionFileFormat::Ass),
            ("ASS", CaptionFileFormat::Ass),
            (".Ass", CaptionFileFormat::Ass),
            ("txt", CaptionFileFormat::Txt),
            (".txt", CaptionFileFormat::Txt),
            ("TXT", CaptionFileFormat::Txt),
            (".TxT", CaptionFileFormat::Txt),
        ] {
            assert_eq!(
                caption_format_from_extension(ext),
                Some(expected),
                "{ext:?}"
            );
        }

        for ext in [
            "", ".", "xyz", ".xyz", "..srt", "srt.", "sr", "srtx", ".srtx", "assx",
        ] {
            assert_eq!(caption_format_from_extension(ext), None, "{ext:?}");
        }
    }

    #[test]
    fn write_cues_file_with_format_dispatch_equivalence() {
        let dir = caption_files_temp_dir("dispatch-format");
        let cues = caption_files_sample_cues();
        let txt_expected = "[00:00:00] Ada: Hello world\n[00:00:02] No speaker\n";

        for (format, dispatched_name, explicit_name, expected) in [
            (
                CaptionFileFormat::Srt,
                "captions.srt",
                "explicit-srt.ignored",
                to_srt(&cues),
            ),
            (
                CaptionFileFormat::Vtt,
                "captions.vtt",
                "explicit-vtt.ignored",
                to_vtt(&cues),
            ),
            (
                CaptionFileFormat::Ass,
                "captions.ass",
                "explicit-ass.ignored",
                build_ass(&cues),
            ),
            (
                CaptionFileFormat::Txt,
                "captions.txt",
                "explicit-txt.ignored",
                txt_expected.to_string(),
            ),
        ] {
            // The extension parser agrees with the dispatched filename.
            let dispatched_ext = dispatched_name.rsplit('.').next().unwrap();
            assert_eq!(
                caption_format_from_extension(dispatched_ext),
                Some(format),
                "{format:?}"
            );

            // Extension dispatch and the typed-format dispatch write
            // byte-identical content for the same format.
            let dispatched = dir.join(dispatched_name);
            write_cues_file(&dispatched, &cues).expect("extension-dispatch write");
            let dispatched_content =
                std::fs::read_to_string(&dispatched).expect("read extension-dispatch file");
            assert_eq!(dispatched_content, expected, "{format:?} via extension");

            // The explicit format ignores the path extension: `.ignored`
            // is unknown to `write_cues_file`, yet the typed dispatch
            // writes exactly the same bytes.
            let explicit = dir.join(explicit_name);
            write_cues_file_with_format(&explicit, &cues, format)
                .expect("typed-format write");
            assert_eq!(
                std::fs::read_to_string(&explicit).expect("read typed-format file"),
                dispatched_content,
                "{format:?} via explicit format"
            );
        }

        // Parent-directory creation is inherited from the delegated writers.
        let nested = dir.join("nested").join("deeper").join("captions.ignored");
        write_cues_file_with_format(&nested, &cues, CaptionFileFormat::Srt)
            .expect("typed-format write into new parent dirs");
        assert_eq!(
            std::fs::read_to_string(&nested).expect("read nested typed-format file"),
            to_srt(&cues)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- ASS export -----------------------------------------------------------

    #[test]
    fn ass_timecode_table_rounds_to_centiseconds_and_sanitizes() {
        assert_eq!(ass_timecode(0.0), "0:00:00.00");
        assert_eq!(ass_timecode(0.004), "0:00:00.00");
        assert_eq!(ass_timecode(0.006), "0:00:00.01");
        assert_eq!(ass_timecode(1.5), "0:00:01.50");
        assert_eq!(ass_timecode(65.25), "0:01:05.25");
        // Rounding to the nearest centisecond carries into the next unit.
        assert_eq!(ass_timecode(59.994), "0:00:59.99");
        assert_eq!(ass_timecode(59.999), "0:01:00.00");
        assert_eq!(ass_timecode(3599.999), "1:00:00.00");
        // Hours are unpadded and may exceed 9 / 99.
        assert_eq!(ass_timecode(3600.0), "1:00:00.00");
        assert_eq!(ass_timecode(3661.25), "1:01:01.25");
        assert_eq!(ass_timecode(7325.5), "2:02:05.50");
        assert_eq!(ass_timecode(36000.0), "10:00:00.00");
        // Bad inputs sanitize to zero.
        assert_eq!(ass_timecode(-1.0), "0:00:00.00");
        assert_eq!(ass_timecode(f64::NAN), "0:00:00.00");
        assert_eq!(ass_timecode(f64::INFINITY), "0:00:00.00");
        assert_eq!(ass_timecode(f64::NEG_INFINITY), "0:00:00.00");
    }

    #[test]
    fn build_ass_empty_document_has_all_sections_and_no_dialogue() {
        let doc = build_ass(&[]);
        for needle in [
            "[Script Info]",
            "Title: Captions",
            "ScriptType: v4.00+",
            "PlayResX: 1920",
            "PlayResY: 1080",
            "[V4+ Styles]",
            "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
             OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, \
             ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, \
             Alignment, MarginL, MarginR, MarginV, Encoding",
            "[Events]",
            "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text",
        ] {
            assert!(doc.contains(needle), "missing {needle:?} in {doc:?}");
        }
        assert_eq!(doc.matches("Dialogue:").count(), 0, "{doc:?}");
        assert!(doc.ends_with('\n'), "{doc:?}");
        // Constants and the rendered header agree.
        assert_eq!(ASS_PLAY_RES_X, 1920);
        assert_eq!(ASS_PLAY_RES_Y, 1080);
        assert_eq!(ASS_FONT_SIZE, 48);
        assert_eq!(ASS_OUTLINE_WIDTH, 2);
        assert_eq!(ASS_ALIGNMENT, 2);
    }

    #[test]
    fn build_ass_default_style_line_fields() {
        let doc = build_ass(&[]);
        let style = doc
            .lines()
            .find(|line| line.starts_with("Style: "))
            .expect("one default Style line");
        assert_eq!(
            style,
            "Style: Default,Arial,48,&H00FFFFFF,&H0000FFFF,&H00000000,&H00000000,\
             0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1"
        );
        let fields: Vec<&str> = style.trim_start_matches("Style: ").split(',').collect();
        assert_eq!(fields.len(), 23, "V4+ Style field count: {fields:?}");
        assert_eq!(fields[1], "Arial", "font name");
        assert_eq!(fields[2], "48", "font size at 1920x1080 PlayRes");
        assert_eq!(fields[3], "&H00FFFFFF", "primary colour (opaque white)");
        assert_eq!(fields[16], "2", "outline width");
        assert_eq!(fields[18], "2", "alignment (bottom-center)");
    }

    #[test]
    fn build_ass_golden_single_cue_document() {
        let expected = [
            "[Script Info]",
            "Title: Captions",
            "ScriptType: v4.00+",
            "PlayResX: 1920",
            "PlayResY: 1080",
            "",
            "[V4+ Styles]",
            "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
             OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, \
             ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, \
             Alignment, MarginL, MarginR, MarginV, Encoding",
            "Style: Default,Arial,48,&H00FFFFFF,&H0000FFFF,&H00000000,&H00000000,\
             0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1",
            "",
            "[Events]",
            "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text",
            "Dialogue: 0,0:00:00.00,0:00:01.50,Default,,0,0,0,,Hello",
        ]
        .join("\n")
            + "\n";
        assert_eq!(build_ass(&[cue(0.0, 1.5, "Hello")]), expected);
    }

    #[test]
    fn build_ass_with_style_excludes_hidden_cues_visible_only_unchanged() {
        // Burn-in derivation (web `burnedInSubtitles`, caption-export.ts:66):
        // a hidden cue — e.g. a translated track — must not reach the ASS
        // sidecar the ffmpeg `subtitles=` filter burns in.
        let visible = cue(0.0, 1.5, "Hello");
        let hidden = hidden_cue(2.0, 3.5, "Bonjour secret");
        let mixed = vec![hidden.clone(), visible.clone()];
        let doc = build_ass_with_style(&mixed, &AssStyle::default());
        assert!(doc.contains("Hello"), "{doc:?}");
        assert!(!doc.contains("Bonjour"), "{doc:?}");
        // Visible-only output is byte-identical, with and without the
        // hidden cue present in the input slice.
        assert_eq!(doc, build_ass(&[visible.clone()]));
        assert_eq!(
            doc,
            build_ass_with_style(&[visible], &AssStyle::default())
        );
        // All-hidden input degrades to the bare (empty-input) document.
        assert_eq!(
            build_ass_with_style(&[hidden.clone()], &AssStyle::default()),
            build_ass(&[])
        );
        // Scope pin: the sidecar *file* builders are not burn-in
        // derivation and keep hidden cues.
        assert!(build_srt(&[hidden.clone()]).contains("Bonjour secret"));
        assert!(build_vtt(&[hidden]).contains("Bonjour secret"));
    }

    #[test]
    fn build_ass_sorts_prefixes_speaker_and_converts_newlines() {
        let cues = vec![
            CaptionCueView::new(
                2.0,
                4.0,
                "Second, with\ntwo lines",
                Some("Ada\nLovelace".to_string()),
            ),
            cue(0.5, 1.5, "First"),
        ];
        let doc = build_ass(&cues);
        let dialogues: Vec<&str> = doc
            .lines()
            .filter(|line| line.starts_with("Dialogue:"))
            .collect();
        assert_eq!(dialogues.len(), 2, "{doc:?}");
        // Sorted by start (mirroring build_srt), centisecond timestamps,
        // speaker single-line prefix, comma preserved in the Text field
        // (it is the tenth field), newline converted to \N.
        assert_eq!(
            dialogues[0],
            "Dialogue: 0,0:00:00.50,0:00:01.50,Default,,0,0,0,,First"
        );
        assert_eq!(
            dialogues[1],
            "Dialogue: 0,0:00:02.00,0:00:04.00,Default,,0,0,0,,Ada Lovelace: Second, with\\Ntwo lines"
        );
        assert!(!doc.contains("Ada\nLovelace"), "{doc:?}");
    }

    #[test]
    fn build_ass_neutralizes_braces_in_text_and_speaker() {
        let cues = vec![CaptionCueView::new(
            0.0,
            2.0,
            "{\\pos(1920,1080)}Boom {now}",
            Some("  {Ada} Lovelace  ".to_string()),
        )];
        let doc = build_ass(&cues);
        // Braces would open ASS override blocks: both are parenthesized,
        // in the speaker prefix and in the body alike.
        assert!(
            doc.contains("(Ada) Lovelace: (\\pos(1920,1080))Boom (now)"),
            "{doc:?}"
        );
        assert!(!doc.contains('{'), "{doc:?}");
        assert!(!doc.contains('}'), "{doc:?}");
    }

    #[test]
    fn build_ass_preserves_interior_blank_lines_but_trims_the_edges() {
        let doc = build_ass(&[cue(0.0, 2.0, "\n\na\r\n\r\nb\r\n")]);
        assert!(doc.contains("a\\N\\Nb"), "{doc:?}");
        let dialogues: Vec<&str> = doc
            .lines()
            .filter(|line| line.starts_with("Dialogue:"))
            .collect();
        assert_eq!(dialogues.len(), 1, "still a single physical line: {doc:?}");
        assert!(dialogues[0].ends_with(",,a\\N\\Nb"), "{:?}", dialogues[0]);
    }

    #[test]
    fn build_ass_skips_invalid_and_blank_cues_like_srt() {
        let cues = vec![
            cue(0.0, 1.0, "kept"),
            cue(1.0, 1.0, "zero-length"),
            cue(3.0, 2.0, "backwards"),
            cue(4.0, 5.0, "   "),
            cue(5.0, 6.0, "also kept"),
        ];
        let doc = build_ass(&cues);
        assert_eq!(doc.matches("Dialogue:").count(), 2, "{doc:?}");
        assert!(doc.contains("kept"), "{doc:?}");
        assert!(doc.contains("also kept"), "{doc:?}");
        assert!(!doc.contains("zero-length"), "{doc:?}");
        assert!(!doc.contains("backwards"), "{doc:?}");

        // Nothing selectable: bare document, zero Dialogue lines.
        let doc = build_ass(&cues[1..4]);
        assert!(doc.contains("[Events]"), "{doc:?}");
        assert_eq!(doc.matches("Dialogue:").count(), 0, "{doc:?}");
    }

    // -- ASS style parameterization -------------------------------------------

    #[test]
    fn ass_style_default_is_former_fixed_style_and_build_ass_delegates() {
        let style = AssStyle::default();
        assert_eq!(style.font_name, ASS_DEFAULT_FONT_NAME);
        assert_eq!(style.font_name, "Arial");
        assert_eq!(style.font_size, ASS_FONT_SIZE);
        assert_eq!(style.font_size, 48);
        assert_eq!(style.primary_color, (255, 255, 255), "opaque white");
        assert_eq!(style.outline_width, ASS_OUTLINE_WIDTH as u8);
        assert_eq!(style.outline_width, 2);
        assert_eq!(style.alignment, ASS_ALIGNMENT as u8);
        assert_eq!(style.alignment, 2);
        assert_eq!(style.play_res_x, ASS_PLAY_RES_X);
        assert_eq!(style.play_res_y, ASS_PLAY_RES_Y);
        assert_eq!((style.play_res_x, style.play_res_y), (1920, 1080));

        // `build_ass` delegates with the default; the unchanged golden
        // test above (`build_ass_golden_single_cue_document`) therefore
        // still locks byte-identical output for `build_ass`.
        let cues = vec![cue(0.0, 1.5, "Hello"), cue(2.0, 3.0, "Again")];
        assert_eq!(
            build_ass(&cues),
            build_ass_with_style(&cues, &AssStyle::default())
        );
        assert_eq!(build_ass(&[]), build_ass_with_style(&[], &style));

        // Panel state carries the default from both constructors.
        assert_eq!(CaptionsPanelState::default().ass_style, style);
        assert_eq!(
            CaptionsPanelState::from_model(&[model_subtitle()]).ass_style,
            style
        );
    }

    #[test]
    fn ass_style_sanitized_matrix() {
        // Everything out of range at once; primary colour untouched.
        let raw = AssStyle {
            font_name: "  ".to_string(),
            font_size: 0,
            primary_color: (1, 2, 3),
            outline_width: 255,
            alignment: 0,
            play_res_x: 0,
            play_res_y: u32::MAX,
        };
        let sanitized = raw.sanitized();
        assert_eq!(
            (
                sanitized.font_name.as_str(),
                sanitized.font_size,
                sanitized.primary_color,
                sanitized.outline_width,
                sanitized.alignment,
                sanitized.play_res_x,
                sanitized.play_res_y,
            ),
            ("Arial", 12, (1, 2, 3), 16, 2, 320, 4320)
        );
        // Sanitizing does not mutate the source and is idempotent.
        assert_eq!(raw.font_name, "  ");
        assert_eq!(raw.font_size, 0);
        assert_eq!(sanitized.sanitized(), sanitized);

        // Font: trimmed, whitespace collapsed, comma/CR/LF neutralized
        // (they would break the 23-field Style line), blank -> Arial.
        for (input, expected) in [
            ("  JetBrains   Mono\t", "JetBrains Mono"),
            ("Bad,Font\nName", "Bad Font Name"),
            ("Arial", "Arial"),
            ("", "Arial"),
            ("   ", "Arial"),
            (",\n", "Arial"),
        ] {
            let style = AssStyle {
                font_name: input.to_string(),
                ..AssStyle::default()
            };
            assert_eq!(style.sanitized().font_name, expected, "font {input:?}");
        }

        // Font size: clamp 12..=200 (edges kept).
        for (input, expected) in [
            (0, 12),
            (11, 12),
            (12, 12),
            (48, 48),
            (200, 200),
            (201, 200),
            (u32::MAX, 200),
        ] {
            let style = AssStyle {
                font_size: input,
                ..AssStyle::default()
            };
            assert_eq!(style.sanitized().font_size, expected, "size {input}");
        }

        // Alignment: 1..=9 kept, anything else falls back to 2 (not
        // clamped to the nearest edge).
        for (input, expected) in [(0, 2), (1, 1), (5, 5), (9, 9), (10, 2), (255, 2)] {
            let style = AssStyle {
                alignment: input,
                ..AssStyle::default()
            };
            assert_eq!(style.sanitized().alignment, expected, "alignment {input}");
        }

        // PlayRes: x clamped to 320..=7680, y to 240..=4320.
        for (input, expected) in [
            (0, 320),
            (319, 320),
            (320, 320),
            (7680, 7680),
            (7681, 7680),
            (u32::MAX, 7680),
        ] {
            let style = AssStyle {
                play_res_x: input,
                ..AssStyle::default()
            };
            assert_eq!(style.sanitized().play_res_x, expected, "play_res_x {input}");
        }
        for (input, expected) in [
            (0, 240),
            (239, 240),
            (240, 240),
            (4320, 4320),
            (4321, 4320),
            (u32::MAX, 4320),
        ] {
            let style = AssStyle {
                play_res_y: input,
                ..AssStyle::default()
            };
            assert_eq!(style.sanitized().play_res_y, expected, "play_res_y {input}");
        }

        // Outline: capped at 16; 0 (no outline) is valid and kept.
        for (input, expected) in [(0, 0), (2, 2), (16, 16), (17, 16), (255, 16)] {
            let style = AssStyle {
                outline_width: input,
                ..AssStyle::default()
            };
            assert_eq!(style.sanitized().outline_width, expected, "outline {input}");
        }
    }

    #[test]
    fn ass_primary_color_formats_bbggrr() {
        // ASS colour bytes are &HAABBGGRR: opaque 00, then blue, green,
        // red — so pure red lands in the last byte pair and pure blue
        // in the first colour pair.
        for (rgb, expected) in [
            ((255, 255, 255), "&H00FFFFFF"),
            ((255, 0, 0), "&H000000FF"),
            ((0, 255, 0), "&H0000FF00"),
            ((0, 0, 255), "&H00FF0000"),
            ((0, 0, 0), "&H00000000"),
            ((0x12, 0x34, 0x56), "&H00563412"),
        ] {
            let style = AssStyle {
                primary_color: rgb,
                ..AssStyle::default()
            };
            assert_eq!(style.primary_color_ass(), expected, "RGB {rgb:?}");
            assert_eq!(format_ass_primary_color(rgb), expected, "RGB {rgb:?}");
        }
    }

    #[test]
    fn build_ass_with_style_custom_style_line_and_playres_exact() {
        let style = AssStyle {
            font_name: "Courier New".to_string(),
            font_size: 72,
            primary_color: (255, 0, 0),
            outline_width: 5,
            alignment: 8,
            play_res_x: 1280,
            play_res_y: 720,
        };
        let expected = [
            "[Script Info]",
            "Title: Captions",
            "ScriptType: v4.00+",
            "PlayResX: 1280",
            "PlayResY: 720",
            "",
            "[V4+ Styles]",
            "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
             OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, \
             ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, \
             Alignment, MarginL, MarginR, MarginV, Encoding",
            "Style: Default,Courier New,72,&H000000FF,&H0000FFFF,&H00000000,&H00000000,\
             0,0,0,0,100,100,0,0,1,5,0,8,10,10,10,1",
            "",
            "[Events]",
            "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text",
            "Dialogue: 0,0:00:00.00,0:00:01.50,Default,,0,0,0,,Hello",
        ]
        .join("\n")
            + "\n";
        let doc = build_ass_with_style(&[cue(0.0, 1.5, "Hello")], &style);
        assert_eq!(doc, expected);

        // Same 23-field Style line, values substituted in place.
        let style_line = doc
            .lines()
            .find(|line| line.starts_with("Style: "))
            .expect("one Style line");
        let fields: Vec<&str> = style_line.trim_start_matches("Style: ").split(',').collect();
        assert_eq!(fields.len(), 23, "V4+ Style field count: {fields:?}");
        assert_eq!(fields[1], "Courier New", "font name");
        assert_eq!(fields[2], "72", "font size");
        assert_eq!(fields[3], "&H000000FF", "primary colour (opaque red, BBGGRR)");
        assert_eq!(fields[16], "5", "outline width");
        assert_eq!(fields[18], "8", "alignment");
    }

    #[test]
    fn build_ass_with_style_sanitizes_invalid_style_before_rendering() {
        let style = AssStyle {
            font_name: "   ".to_string(),
            font_size: 9999,
            primary_color: (0, 0, 255),
            outline_width: 99,
            alignment: 0,
            play_res_x: 1,
            play_res_y: 99_999,
        };
        let doc = build_ass_with_style(&[], &style);
        assert!(doc.contains("PlayResX: 320"), "{doc:?}");
        assert!(doc.contains("PlayResY: 4320"), "{doc:?}");
        let style_line = doc
            .lines()
            .find(|line| line.starts_with("Style: "))
            .expect("one Style line");
        assert_eq!(
            style_line,
            "Style: Default,Arial,200,&H00FF0000,&H0000FFFF,&H00000000,&H00000000,\
             0,0,0,0,100,100,0,0,1,16,0,2,10,10,10,1"
        );
        let fields: Vec<&str> = style_line.trim_start_matches("Style: ").split(',').collect();
        assert_eq!(fields.len(), 23, "V4+ Style field count: {fields:?}");
    }

    // -- ASS per-cue style resolution (T2988, audit G2) -----------------------

    #[test]
    fn build_ass_default_panel_style_carries_per_cue_styles() {
        // Bold preset tweaked to top + a stroke, so every mapped field
        // (font Impact, size 32, #ffff00 -> &H0000FFFF BBGGRR, outline
        // 5, alignment 8) is exercised; Minimal maps Roboto 22 white.
        // Input order is scrambled: numbering follows the builder's
        // sorted (start, end) order, not slice order.
        let mut bold = style_card_to_model(CaptionStylePreset::Bold);
        bold.position = "top".to_string();
        bold.stroke_width = Some(5.0);
        let cues = vec![
            styled_cue(4.0, 5.0, "Minimal cue", style_card_to_model(CaptionStylePreset::Minimal)),
            cue(2.0, 3.0, "Plain"),
            styled_cue(0.0, 1.5, "Styled", bold.clone()),
            styled_cue(3.0, 4.0, "Styled again", bold),
        ];
        let doc = build_ass_with_style(&cues, &AssStyle::default());
        // Default line unchanged and first; distinct mapped styles get
        // CueStyle1/2 in first-appearance (sorted) order; the repeated
        // Bold style reuses CueStyle1 (no CueStyle3).
        assert!(doc.contains(
            "Style: Default,Arial,48,&H00FFFFFF,&H0000FFFF,&H00000000,&H00000000,\
             0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1"
        ), "{doc:?}");
        assert!(doc.contains(
            "Style: CueStyle1,Impact,32,&H0000FFFF,&H0000FFFF,&H00000000,&H00000000,\
             0,0,0,0,100,100,0,0,1,5,0,8,10,10,10,1"
        ), "{doc:?}");
        assert!(doc.contains(
            "Style: CueStyle2,Roboto,22,&H00FFFFFF,&H0000FFFF,&H00000000,&H00000000,\
             0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1"
        ), "{doc:?}");
        assert_eq!(
            doc.lines().filter(|line| line.starts_with("Style: ")).count(),
            3,
            "{doc:?}"
        );
        assert!(!doc.contains("CueStyle3"), "{doc:?}");
        // PlayRes still comes from the (default) panel style.
        assert!(doc.contains("PlayResX: 1920"), "{doc:?}");
        assert!(doc.contains("PlayResY: 1080"), "{doc:?}");
        // Each Dialogue names its resolved style; plain stays Default.
        for dialogue in [
            "Dialogue: 0,0:00:00.00,0:00:01.50,CueStyle1,,0,0,0,,Styled",
            "Dialogue: 0,0:00:02.00,0:00:03.00,Default,,0,0,0,,Plain",
            "Dialogue: 0,0:00:03.00,0:00:04.00,CueStyle1,,0,0,0,,Styled again",
            "Dialogue: 0,0:00:04.00,0:00:05.00,CueStyle2,,0,0,0,,Minimal cue",
        ] {
            assert!(doc.contains(dialogue), "missing {dialogue:?} in {doc:?}");
        }
        // Detection is on the sanitized panel style: a raw style that
        // merely sanitizes to the default still defers per cue.
        let sanitized_default = AssStyle {
            font_name: "  Arial  ".to_string(),
            ..AssStyle::default()
        };
        assert_eq!(build_ass_with_style(&cues, &sanitized_default), doc);
        // `build_ass` is the default-panel delegate, so it agrees.
        assert_eq!(build_ass(&cues), doc);
    }

    #[test]
    fn build_ass_explicit_panel_style_ignores_per_cue_styles_unchanged() {
        let cues = vec![
            styled_cue(0.0, 1.5, "Styled", style_card_to_model(CaptionStylePreset::Bold)),
            cue(2.0, 3.0, "Plain"),
        ];
        let unstyled: Vec<CaptionCueView> = cues
            .iter()
            .map(|cue| CaptionCueView {
                style: None,
                ..cue.clone()
            })
            .collect();
        // Fully explicit panel style (the pre-T2988 custom golden).
        let explicit = AssStyle {
            font_name: "Courier New".to_string(),
            font_size: 72,
            primary_color: (255, 0, 0),
            outline_width: 5,
            alignment: 8,
            play_res_x: 1280,
            play_res_y: 720,
        };
        let doc = build_ass_with_style(&cues, &explicit);
        assert_eq!(doc, build_ass_with_style(&unstyled, &explicit));
        assert!(!doc.contains("CueStyle"), "{doc:?}");
        assert!(doc.contains(
            "Style: Default,Courier New,72,&H000000FF,&H0000FFFF,&H00000000,&H00000000,\
             0,0,0,0,100,100,0,0,1,5,0,8,10,10,10,1"
        ), "{doc:?}");
        assert!(doc.contains("Dialogue: 0,0:00:00.00,0:00:01.50,Default,,0,0,0,,Styled"), "{doc:?}");
        // Font-size-only deviation (the panel drag off 48) is likewise
        // explicit: it wins over per-cue styles, byte-identically.
        let font_size_only = AssStyle {
            font_size: 72,
            ..AssStyle::default()
        };
        let doc = build_ass_with_style(&cues, &font_size_only);
        assert_eq!(doc, build_ass_with_style(&unstyled, &font_size_only));
        assert!(!doc.contains("CueStyle"), "{doc:?}");
        assert!(doc.contains("Style: Default,Arial,72,&H00FFFFFF"), "{doc:?}");
    }

    #[test]
    fn build_ass_unstyled_and_default_mapping_cues_unchanged() {
        // No carried style anywhere: single Default line, every
        // Dialogue on Default (the pre-T2988 shape).
        let cues = vec![cue(0.0, 1.5, "Hello"), cue(2.0, 3.0, "Again")];
        let doc = build_ass_with_style(&cues, &AssStyle::default());
        assert_eq!(doc, build_ass(&cues));
        assert!(!doc.contains("CueStyle"), "{doc:?}");
        assert_eq!(
            doc.lines().filter(|line| line.starts_with("Style: ")).count(),
            1,
            "{doc:?}"
        );
        assert!(doc.contains("Dialogue: 0,0:00:00.00,0:00:01.50,Default,,0,0,0,,Hello"), "{doc:?}");
        assert!(doc.contains("Dialogue: 0,0:00:02.00,0:00:03.00,Default,,0,0,0,,Again"), "{doc:?}");

        // A carried style that maps exactly onto the default (Arial 48
        // white bottom, no stroke) needs no extra line either.
        let mut default_like = style_card_to_model(CaptionStylePreset::Pop);
        default_like.font_family = "Arial".to_string();
        default_like.font_size = 48.0;
        default_like.color = "#ffffff".to_string();
        default_like.position = "bottom".to_string();
        let cues = vec![styled_cue(0.0, 1.5, "Hello", default_like)];
        let doc = build_ass_with_style(&cues, &AssStyle::default());
        assert!(!doc.contains("CueStyle"), "{doc:?}");
        assert_eq!(
            doc.lines().filter(|line| line.starts_with("Style: ")).count(),
            1,
            "{doc:?}"
        );
        assert!(doc.contains("Dialogue: 0,0:00:00.00,0:00:01.50,Default,,0,0,0,,Hello"), "{doc:?}");
    }

    #[test]
    fn caption_cue_view_style_carrier_roundtrips_model_conversions() {
        let mut original = model_subtitle();
        original.style = Some(style_card_to_model(CaptionStylePreset::Pop));
        let view = CaptionCueView::from_model(&original);
        assert_eq!(view.style, original.style);
        // Unedited round trip through the preserving path is exact.
        assert_eq!(view.apply_to_model(&original), original);
        // Fresh minting carries the style (and hidden) back losslessly.
        let minted = view.to_model_with_id("sub-styled");
        assert_eq!(minted.style, original.style);
        assert_eq!(CaptionCueView::from_model(&minted), view);
        // `::new` cues are unstyled, and mint unstyled.
        assert_eq!(cue(0.0, 1.0, "x").style, None);
        assert_eq!(cue(0.0, 1.0, "x").to_model().style, None);
        // `apply_to_model` preserves the *base* style even when the
        // view's carrier was cleared (the `hidden` precedent).
        let cleared = CaptionCueView {
            style: None,
            ..view.clone()
        };
        assert_eq!(cleared.apply_to_model(&original).style, original.style);
        // Split keeps the source style on both halves.
        let pop = style_card_to_model(CaptionStylePreset::Pop);
        let mut cues = vec![styled_cue(0.0, 4.0, "one two three four", pop.clone())];
        assert!(split_cue_at(&mut cues, 0, 2.0));
        assert_eq!(cues.len(), 2);
        assert!(cues.iter().all(|cue| cue.style == Some(pop.clone())), "{cues:?}");
    }

    // -- ASS import: parse_ass ------------------------------------------------

    #[test]
    fn parse_ass_roundtrips_build_ass_speaker_times_and_text() {
        // Already sorted with centisecond-exact times (the builder sorts
        // and rounds to centiseconds, so those are the semantics a
        // round trip preserves).
        let cues = vec![
            CaptionCueView::new(0.5, 1.5, "Hello, world", Some("Ada Lovelace".to_string())),
            cue(2.0, 4.0, "Second\n\nthird line"),
            CaptionCueView::new(65.25, 66.0, "Later", Some("Bob".to_string())),
        ];
        let doc = build_ass(&cues);
        let parsed = parse_ass(&doc).expect("own ASS parses");
        // Speaker (builder's Text prefix), times, and text (comma and
        // \N newlines included) all survive.
        assert_eq!(parsed, cues);
        assert_eq!(build_ass(&parsed), doc);
        assert_eq!(parse_ass(&build_ass(&[])).unwrap(), vec![]);

        // Builder-semantics loss: braces are parenthesized on export and
        // cannot be un-parenthesized on import.
        let lossy = vec![CaptionCueView::new(
            0.0,
            1.0,
            "{now}",
            Some("{Ada}".to_string()),
        )];
        assert_eq!(
            parse_ass(&build_ass(&lossy)).expect("lossy ASS parses"),
            vec![CaptionCueView::new(
                0.0,
                1.0,
                "(now)",
                Some("(Ada)".to_string())
            )]
        );
    }

    #[test]
    fn parse_ass_maps_format_fields_by_name_with_speaker_field_and_overrides() {
        // Start/End swapped around a non-last Text, plus a structural
        // Speaker field, a [V4+ Styles] Format that must be ignored, a
        // {\...} override, a comma inside the override and in the text,
        // and a \N break. Field/key name case is mixed.
        let input = concat!(
            "[Script Info]\nTitle: ignore me\n\n",
            "[V4+ Styles]\nFormat: Name, Fontname\nStyle: Default,Arial\n\n",
            "[Events]\n",
            "FORMAT: End, TEXT, Start, Speaker, Style, Layer\n",
            "Dialogue: 0:00:02.50,Hello, {\\pos(10,20)}world\\Nnext,0:00:01.00,Ada Lovelace,Default,0\n",
            // Blank Speaker field falls back to the builder's prefix.
            "dialogue: 0:00:04.00,Bob: second, cue,0:00:03.00,,Default,0\n",
        );
        assert_eq!(
            parse_ass(input).expect("reordered ASS parses"),
            vec![
                CaptionCueView::new(
                    1.0,
                    2.5,
                    "Hello, world\nnext",
                    Some("Ada Lovelace".to_string()),
                ),
                CaptionCueView::new(3.0, 4.0, "second, cue", Some("Bob".to_string())),
            ]
        );
    }

    #[test]
    fn parse_ass_missing_events_and_malformed_timestamps_name_lines() {
        for missing in [
            "",
            "   \n\n",
            "[Script Info]\nTitle: x\n",
            "[V4+ Styles]\nFormat: Name, Fontname\n",
        ] {
            let err = parse_ass(missing).unwrap_err();
            assert!(err.contains("missing"), "{missing:?}: {err:?}");
            assert!(err.contains("[Events]"), "{missing:?}: {err:?}");
        }
        // An [Events] section with no Dialogue lines is valid and empty.
        assert_eq!(parse_ass("[Events]\n").unwrap(), vec![]);

        // The malformed token is on file line 4.
        let err = parse_ass(
            "[Events]\n\
             Format: Layer, Start, End, Text\n\
             Dialogue: 0,0:00:00.00,0:00:01.00,ok\n\
             Dialogue: 0,0:00:02.00,bogus,bad\n",
        )
        .unwrap_err();
        assert!(err.contains("line 4"), "{err:?}");
        assert!(err.contains("bogus"), "{err:?}");

        // Each malformed Start token sits on file line 3.
        for token in ["0:00:01", "0:00:01.0", "0:00:01.000", "0:60:01.00", "00:01.00"] {
            let input = format!(
                "[Events]\nFormat: Start, End, Text\nDialogue: {token},0:00:02.00,x\n"
            );
            let err = parse_ass(&input).unwrap_err();
            assert!(err.contains("line 3"), "{token:?}: {err:?}");
            assert!(err.contains(token), "{token:?}: {err:?}");
        }

        // A Format missing the required Text field names its own line.
        let err = parse_ass("[Events]\nFormat: Start, End\nDialogue: 0:00:01.00,0:00:02.00,x\n")
            .unwrap_err();
        assert!(err.contains("line 2"), "{err:?}");
        assert!(err.contains("Text"), "{err:?}");

        // Fewer commas than the Format needs names the Dialogue line.
        let err =
            parse_ass("[Events]\nFormat: Start, End, Text\nDialogue: 0:00:01.00,0:00:02.00\n")
                .unwrap_err();
        assert!(err.contains("line 3"), "{err:?}");
        assert!(err.contains("Dialogue"), "{err:?}");
    }

    #[test]
    fn parse_ass_drops_degenerate_and_blank_ignores_comments_and_defaults_format() {
        // No Format line in [Events]: the standard builder order is
        // assumed. File order is preserved (no sorting).
        let input = concat!(
            "[Events]\n",
            "; a comment line\n",
            "Comment: 0,0:00:09.00,0:00:10.00,commented out\n",
            "Dialogue: 0,0:00:05.00,0:00:06.00,Default,,0,0,0,,kept first in file\n",
            "Dialogue: 0,0:00:03.00,0:00:02.00,Default,,0,0,0,,backwards\n",
            "Dialogue: 0,0:00:04.00,0:00:04.00,Default,,0,0,0,,zero length\n",
            "Dialogue: 0,0:00:07.00,0:00:08.00,Default,,0,0,0,,   \n",
            "Dialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,early\n",
        );
        let expected = vec![cue(5.0, 6.0, "kept first in file"), cue(0.0, 1.0, "early")];
        assert_eq!(
            parse_ass(input).expect("default-format ASS parses"),
            expected
        );
        // BOM and CRLF endings are tolerated identically.
        let crlf = format!("\u{feff}{}", input.replace('\n', "\r\n"));
        assert_eq!(parse_ass(&crlf).expect("CRLF ASS parses"), expected);
    }

    // -- CEA-608 SEI payload (web cea608-sei.test.ts goldens) ------------------

    #[test]
    fn sei_payload_matches_web_golden_and_hex() {
        // Golden from cea608-sei.test.ts:32-41 (buildCcDataPayload): the
        // B5 00 31 'GA94' 03 header, count byte 0x42 (0x40 | 2), em_data
        // 0xFF, one FC triplet per pair, trailing 0xFF marker.
        let expected: Vec<u8> = vec![
            0xb5, 0x00, 0x31, 0x47, 0x41, 0x39, 0x34, 0x03, 0x42, 0xff, 0xfc, 0x94, 0x2c, 0xfc,
            0xc8, 0xc5, 0xff,
        ];
        let pairs = [(0x94, 0x2c), (0xc8, 0xc5)];
        assert_eq!(build_sei_caption_payload(&pairs), expected);
        // The web name delegates unchanged.
        assert_eq!(build_cc_data_payload(&pairs), expected);
        assert_eq!(
            sei_payload_hex(&pairs),
            "b50031474139340342fffc942cfcc8c5ff"
        );
    }

    #[test]
    fn cea608_sei_nal_matches_web_golden() {
        // Golden from cea608-sei.test.ts:43-49 (buildCea608SeiNal with
        // [[0x94, 0x2c]]): NAL header 0x06, payload type 4, payload size
        // 14 (11 + 3), the cc_data payload, rbsp trailing bits 0x80.
        let nal = build_cea608_sei_nal(&[(0x94, 0x2c)]);
        assert_eq!(
            nal,
            vec![
                0x06, 0x04, 0x0e, 0xb5, 0x00, 0x31, 0x47, 0x41, 0x39, 0x34, 0x03, 0x41, 0xff,
                0xfc, 0x94, 0x2c, 0xff, 0x80,
            ]
        );
        assert_eq!(nal[0], 0x06);
        assert_eq!(nal[1], 0x04);
        assert_eq!(nal[2], 14);
        assert_eq!(*nal.last().unwrap(), 0x80);
    }

    #[test]
    fn cea608_sei_nal_has_no_start_code_sequence_like_web() {
        // Port of cea608-sei.test.ts:51-56: emulation prevention means
        // no 00 00 0x00..=0x03 triple may appear inside the NAL, and
        // the 0x03 user_data_type_code byte is present in the payload.
        let nal = build_cea608_sei_nal(&[(0x00, 0x00), (0x00, 0x01)]);
        assert!(
            !nal.windows(3).any(|w| w[0] == 0 && w[1] == 0 && w[2] <= 3),
            "{nal:?}"
        );
        assert!(nal.contains(&0x03), "{nal:?}");
        assert_eq!(nal[2], 17, "payload size 11 + 2*3: {nal:?}");
    }

    #[test]
    fn sei_payload_pair_count_limits_match_web_throw() {
        // Web throws "cc_data carries 1 to 31 byte pairs."
        // (cea608-sei.ts:80, asserted at cea608-sei.test.ts:40);
        // native builders yield empty instead of panicking.
        assert!(build_sei_caption_payload(&[]).is_empty());
        assert!(build_cc_data_payload(&[]).is_empty());
        assert!(build_cea608_sei_nal(&[]).is_empty());
        assert_eq!(sei_payload_hex(&[]), "");
        // The 31-pair ceiling is exact: 11 + 31*3 = 104 bytes and
        // the count byte is 0x40 | 31 = 0x5f.
        let max_pairs = vec![(0x00u8, 0x00u8); CEA608_SEI_MAX_PAIRS];
        let payload = build_sei_caption_payload(&max_pairs);
        assert_eq!(payload.len(), 104);
        assert_eq!(payload[8], 0x5f);
        assert_eq!(build_cea608_sei_nal(&max_pairs).len(), 104 + 4);
        // 32 pairs exceed the 5-bit cc_count: empty everywhere.
        let too_many = vec![(0x00u8, 0x00u8); CEA608_SEI_MAX_PAIRS + 1];
        assert!(build_sei_caption_payload(&too_many).is_empty());
        assert!(build_cea608_sei_nal(&too_many).is_empty());
        assert_eq!(sei_payload_hex(&too_many), "");
    }

    // -- CEA-608 SEI insertion into AVCC samples ------------------------------
    //
    // Test-local mirrors of web `cea608-sei.test.ts:59` (`nal(...)`)
    // and `avccNalTypes` (`cea608-sei.ts:130-143`), generalized to any
    // prefix width. Native `None` below maps web's "return sample
    // unchanged" (same reference) results; `Some(out)` maps web's new
    // array with the SEI inserted.

    fn avcc_sample_nal(length_size: usize, header: u8, size: usize) -> Vec<u8> {
        let mut nal = Vec::with_capacity(length_size + size);
        for shift in (0..length_size).rev() {
            nal.push(((size >> (8 * shift)) & 0xff) as u8);
        }
        nal.push(header);
        nal.extend(std::iter::repeat(0x55).take(size - 1));
        nal
    }

    fn avcc_sample_nal_types(sample: &[u8], length_size: usize) -> Vec<u8> {
        let mut types = Vec::new();
        let mut at = 0usize;
        while at + length_size < sample.len() {
            let mut length = 0usize;
            for i in 0..length_size {
                length = length * 256 + sample[at + i] as usize;
            }
            at += length_size;
            if length == 0 || at + length > sample.len() {
                break;
            }
            types.push(sample[at] & 0x1f);
            at += length;
        }
        types
    }

    #[test]
    fn insert_sei_matches_web_golden_before_first_picture_nal() {
        // Transcription of cea608-sei.test.ts:58-68: AUD(9), SPS(7),
        // PPS(8), IDR slice(5); the SEI lands before the slice, once.
        let sample: Vec<u8> = [
            avcc_sample_nal(4, 0x09, 2),
            avcc_sample_nal(4, 0x67, 4),
            avcc_sample_nal(4, 0x68, 3),
            avcc_sample_nal(4, 0x65, 6),
        ]
        .concat();
        let sei = build_cea608_sei_nal(&[(0x94, 0x20)]);
        assert_eq!(
            sei,
            vec![
                0x06, 0x04, 0x0e, 0xb5, 0x00, 0x31, 0x47, 0x41, 0x39, 0x34, 0x03, 0x41, 0xff,
                0xfc, 0x94, 0x20, 0xff, 0x80,
            ]
        );
        let out = insert_sei_into_avcc_sample(&sample, &sei).expect("SEI inserted");
        assert_eq!(avcc_sample_nal_types(&out, 4), vec![9, 7, 8, 6, 5]);
        assert_eq!(out.len(), sample.len() + 4 + sei.len());
        // Full byte golden: the sample up to the slice (offset 21),
        // the 4-byte big-endian SEI length (18 = 0x12), the SEI NAL,
        // then the slice NAL verbatim.
        let expected: Vec<u8> = vec![
            0, 0, 0, 2, 0x09, 0x55, // AUD
            0, 0, 0, 4, 0x67, 0x55, 0x55, 0x55, // SPS
            0, 0, 0, 3, 0x68, 0x55, 0x55, // PPS
            0, 0, 0, 0x12, // SEI length prefix (18)
            0x06, 0x04, 0x0e, 0xb5, 0x00, 0x31, 0x47, 0x41, 0x39, 0x34, 0x03, 0x41, 0xff,
            0xfc, 0x94, 0x20, 0xff, 0x80, // SEI NAL
            0, 0, 0, 6, 0x65, 0x55, 0x55, 0x55, 0x55, 0x55, // IDR slice
        ];
        assert_eq!(out, expected);
        // Web test line 66: re-inserting returns the same sample
        // (`toBe(out)`) because hasA53Sei now matches. Native maps
        // web's unchanged return to None.
        assert_eq!(insert_sei_into_avcc_sample(&out, &sei), None);
        // Web test line 67: SPS-only sample (8 bytes, no picture NAL)
        // is unchanged in web; native None.
        let sps_only = avcc_sample_nal(4, 0x67, 4);
        assert_eq!(sps_only.len(), 8);
        assert_eq!(insert_sei_into_avcc_sample(&sps_only, &sei), None);
        // hasA53Sei scans the whole sample before the insertion scan
        // (web :170 before :173), so an A53 SEI *after* the slice
        // also suppresses insertion.
        let mut sei_after_slice = avcc_sample_nal(4, 0x65, 6);
        sei_after_slice.extend_from_slice(&[0, 0, 0, 18]);
        sei_after_slice.extend_from_slice(&sei);
        assert_eq!(insert_sei_into_avcc_sample(&sei_after_slice, &sei), None);
    }

    #[test]
    fn insert_sei_lands_after_earlier_nals_directly_before_first_vcl() {
        let sei = build_cea608_sei_nal(&[(0x94, 0x20)]);
        // An earlier non-A53 SEI (type 6, 0x55 filler: no signature)
        // stays before the inserted SEI. Insertion is directly
        // before the first VCL NAL (types 1..=5; here a type-1 slice,
        // header 0x41), after AUD/SPS/PPS/earlier SEI (web :164-167).
        let slice = avcc_sample_nal(4, 0x41, 5);
        let sample: Vec<u8> = [
            avcc_sample_nal(4, 0x09, 2),
            avcc_sample_nal(4, 0x06, 3),
            slice.clone(),
        ]
        .concat();
        let out = insert_sei_into_avcc_sample(&sample, &sei).expect("SEI inserted");
        assert_eq!(avcc_sample_nal_types(&out, 4), vec![9, 6, 6, 1]);
        let insert_at = sample.len() - slice.len();
        assert_eq!(&out[..insert_at], &sample[..insert_at]);
        assert_eq!(&out[insert_at..insert_at + 4], &[0u8, 0, 0, 18]);
        assert_eq!(
            &out[insert_at + 4..insert_at + 4 + sei.len()],
            sei.as_slice()
        );
        assert_eq!(&out[out.len() - slice.len()..], slice.as_slice());

        // The A53 signature inside a non-SEI NAL (here an SPS payload)
        // does not count as an existing caption SEI: only type-6 NALs
        // are scanned (web :153).
        let mut sample2 = vec![0, 0, 0, 9, 0x67];
        sample2.extend_from_slice(&[0xb5, 0x00, 0x31, 0x47, 0x41, 0x39, 0x34, 0x55]);
        sample2.extend_from_slice(&avcc_sample_nal(4, 0x65, 6));
        let out2 = insert_sei_into_avcc_sample(&sample2, &sei).expect("SEI inserted");
        assert_eq!(avcc_sample_nal_types(&out2, 4), vec![7, 6, 5]);

        // VCL as the very first NAL: insertion at offset 0.
        let first_slice = avcc_sample_nal(4, 0x65, 6);
        let out3 = insert_sei_into_avcc_sample(&first_slice, &sei).expect("SEI inserted");
        assert_eq!(avcc_sample_nal_types(&out3, 4), vec![6, 5]);
        assert_eq!(&out3[..4], &[0u8, 0, 0, 18]);
        assert_eq!(&out3[4 + sei.len()..], first_slice.as_slice());
    }

    #[test]
    fn insert_sei_with_length_size_prefixes_sei_at_web_width() {
        // Web's caller passes the avcC-derived length size
        // (`caption-sei-embed.ts:184,271`); only 4 is the default.
        let sei = build_cea608_sei_nal(&[(0x94, 0x20)]); // 18 bytes
        let slice2 = avcc_sample_nal(2, 0x65, 6);
        let sample2: Vec<u8> = [
            avcc_sample_nal(2, 0x09, 2),
            avcc_sample_nal(2, 0x67, 4),
            slice2.clone(),
        ]
        .concat();
        let out = insert_sei_into_avcc_sample_with_length_size(&sample2, 2, &sei)
            .expect("SEI inserted");
        assert_eq!(avcc_sample_nal_types(&out, 2), vec![9, 7, 6, 5]);
        assert_eq!(out.len(), sample2.len() + 2 + sei.len());
        let insert_at2 = sample2.len() - slice2.len();
        assert_eq!(&out[..insert_at2], &sample2[..insert_at2]);
        assert_eq!(&out[insert_at2..insert_at2 + 2], &[0u8, 18]);
        assert_eq!(
            &out[insert_at2 + 2..insert_at2 + 2 + sei.len()],
            sei.as_slice()
        );
        assert_eq!(&out[out.len() - slice2.len()..], slice2.as_slice());

        // 1-byte prefixes, exact bytes with a hand-built tiny SEI.
        let sample1 = vec![2, 0x09, 0x55, 3, 0x65, 0x55, 0x55];
        let tiny_sei = vec![0x06, 0x04, 0x80];
        assert_eq!(
            insert_sei_into_avcc_sample_with_length_size(&sample1, 1, &tiny_sei),
            Some(vec![2, 0x09, 0x55, 3, 0x06, 0x04, 0x80, 3, 0x65, 0x55, 0x55])
        );
        // 255 bytes exactly fits a 1-byte prefix; 256 does not. Web
        // would silently truncate the length to its low byte
        // (`cea608-sei.ts:189-191`); native returns None instead.
        let slice1 = vec![2, 0x65, 0x55];
        let out_max = insert_sei_into_avcc_sample_with_length_size(
            &slice1,
            1,
            &vec![0x06u8; 255],
        )
        .expect("SEI inserted");
        assert_eq!(out_max[0], 255);
        assert_eq!(out_max.len(), 1 + 255 + slice1.len());
        assert_eq!(
            insert_sei_into_avcc_sample_with_length_size(&slice1, 1, &vec![0x06u8; 256]),
            None
        );
        // Outside avcC's 1..=4 length sizes, and an empty SEI (the
        // builders' invalid-pair-count output), insert nothing.
        assert_eq!(
            insert_sei_into_avcc_sample_with_length_size(&sample1, 0, &tiny_sei),
            None
        );
        assert_eq!(
            insert_sei_into_avcc_sample_with_length_size(&sample1, 5, &tiny_sei),
            None
        );
        assert_eq!(
            insert_sei_into_avcc_sample(&avcc_sample_nal(4, 0x65, 6), &[]),
            None
        );
    }

    #[test]
    fn insert_sei_returns_none_when_scan_breaks_before_first_vcl() {
        // Every case below makes web break its scan before finding a
        // VCL (:173/:177 guards) and return the sample unchanged
        // (:185); native maps that unchanged return to None.
        let sei = build_cea608_sei_nal(&[(0x94, 0x20)]);
        let slice = avcc_sample_nal(4, 0x65, 6);
        // Empty sample and truncated length header (fewer than
        // length_size + 1 bytes: the `while` condition fails at once).
        assert_eq!(insert_sei_into_avcc_sample(&[], &sei), None);
        assert_eq!(insert_sei_into_avcc_sample(&[0, 0, 0], &sei), None);
        // Valid SPS, then a truncated trailing length header.
        let mut trailing = avcc_sample_nal(4, 0x67, 4);
        trailing.extend_from_slice(&[0, 0]);
        assert_eq!(insert_sei_into_avcc_sample(&trailing, &sei), None);
        // Zero-length NAL before the slice: web breaks on
        // `length <= 0` and never reaches the slice.
        let mut zero_len = vec![0, 0, 0, 0];
        zero_len.extend_from_slice(&slice);
        assert_eq!(insert_sei_into_avcc_sample(&zero_len, &sei), None);
        // Claimed length overruns the sample (SPS claiming 100).
        assert_eq!(
            insert_sei_into_avcc_sample(&[0, 0, 0, 100, 0x67, 0x55], &sei),
            None
        );
        // Slice claiming 6 bytes with only 3 present: the length
        // check runs BEFORE the type check (web :177-178), so even a
        // visible VCL header is not inserted before.
        assert_eq!(
            insert_sei_into_avcc_sample(&[0, 0, 0, 6, 0x65, 0x55, 0x55], &sei),
            None
        );
        // Valid SPS, then an overrunning slice header.
        let mut overrun = avcc_sample_nal(4, 0x67, 4);
        overrun.extend_from_slice(&[0, 0, 0, 100, 0x65, 0x55]);
        assert_eq!(insert_sei_into_avcc_sample(&overrun, &sei), None);
    }

    #[test]
    fn insert_sei_still_inserts_when_bytes_after_first_vcl_are_malformed() {
        // Faithful web behaviour: the scan breaks at the first VCL
        // (`cea608-sei.ts:179-182`) and the rest of the sample is
        // copied verbatim, so malformation *after* that NAL does not
        // suppress insertion (contrast the previous test).
        let sei = build_cea608_sei_nal(&[(0x94, 0x20)]);
        let mut sample = avcc_sample_nal(4, 0x65, 6);
        sample.extend_from_slice(&[0, 0, 0, 100, 0x67]); // claims 100, has 1
        let out = insert_sei_into_avcc_sample(&sample, &sei).expect("SEI inserted");
        assert_eq!(avcc_sample_nal_types(&out, 4), vec![6, 5]);
        assert_eq!(out.len(), sample.len() + 4 + sei.len());
        assert_eq!(&out[..4], &[0u8, 0, 0, 18]);
        assert_eq!(&out[4 + sei.len()..], sample.as_slice());
    }

    // -- cue timing: shift ----------------------------------------------------

    // -- CEA-608 tables / parity + caption timecode (web goldens) ------------

    fn scc_ndf_options() -> SccOptions {
        // Web tests' NDF: 29.97 non-drop (scc.test.ts:21).
        SccOptions {
            frame_rate: Some(29.97),
            drop_frame: Some(false),
            ..SccOptions::default()
        }
    }

    #[test]
    fn cea608_parity_and_tables_match_web() {
        // Golden from scc.test.ts:24-32 (odd parity).
        assert_eq!(with_odd_parity(0x14), 0x94);
        assert_eq!(with_odd_parity(0x20), 0x20);
        assert_eq!(with_odd_parity(0x2f), 0x2f);
        assert_eq!(with_odd_parity(0x2c), 0x2c);
        assert_eq!(with_odd_parity(0x48), 0xc8);
        assert_eq!(with_odd_parity(0x00), 0x80);
        for b in 0..128u8 {
            assert!(has_odd_parity(with_odd_parity(b)), "byte {b:#x}");
        }
        // Table shapes from cea608-tables.ts:21-41.
        assert_eq!(CEA608_BASIC_OVERRIDES.len(), 10);
        assert!(CEA608_BASIC_OVERRIDES.contains(&(0x2a, 'á')));
        assert!(CEA608_BASIC_OVERRIDES.contains(&(0x7e, 'ñ')));
        assert_eq!(CEA608_SPECIAL_CHARS.len(), 16);
        assert_eq!(CEA608_SPECIAL_CHARS[9], ' ', "transparent space index");
        assert_eq!(CEA608_EXTENDED_12_CHARS.len(), 32);
        assert_eq!(CEA608_EXTENDED_13_CHARS.len(), 32);
        assert_eq!(CEA608_ROWS, 15);
        assert_eq!(CEA608_COLS, 32);
        assert!(CEA608_PAC_FIRST_ROW.contains(&(0x11, 1)));
        assert!(CEA608_PAC_FIRST_ROW.contains(&(0x14, 14)));
    }

    #[test]
    fn caption_timecode_drop_frame_boundaries_match_web() {
        // Goldens from scc.test.ts:35-55 + caption-timecode.test.ts:9-67.
        let df = resolve_caption_frame_rate(29.97, Some(true));
        assert!(df.drop_frame);
        assert_eq!(df.nominal, 30);
        assert_eq!(frames_to_timecode(0, &df), "00:00:00;00");
        assert_eq!(frames_to_timecode(1799, &df), "00:00:59;29");
        assert_eq!(frames_to_timecode(1800, &df), "00:01:00;02");
        assert_eq!(frames_to_timecode(1800 + 1798, &df), "00:02:00;02");
        assert_eq!(frames_to_timecode(17982, &df), "00:10:00;00");
        assert_eq!(frames_to_timecode(107892, &df), "01:00:00;00");
        assert_eq!(timecode_to_frames("00:10:00;00", &df), Some(17982));
        assert_eq!(timecode_to_frames("01:00:00;00", &df), Some(107892));
        for f in (0..18000).step_by(7) {
            assert_eq!(timecode_to_frames(&frames_to_timecode(f, &df), &df), Some(f));
        }
        // Dropped labels are rejected, with web's verbatim problem text.
        assert_eq!(timecode_to_frames("00:01:00;00", &df), None);
        assert_eq!(timecode_to_frames("00:01:00;01", &df), None);
        assert_eq!(
            timecode_problem("00:01:00;01", &df),
            Some(
                "\"00:01:00;01\" is a dropped drop-frame label: frames 0-1 do not exist at the start of a minute that is not a multiple of ten."
                    .to_string()
            )
        );
        assert_eq!(timecode_problem("00:01:00;02", &df), None);
        assert_eq!(
            timecode_problem("nope", &df),
            Some("\"nope\" is not a timecode.".to_string())
        );
        // Non-drop + halved rates (caption-timecode.test.ts:53-63).
        let ndf = resolve_caption_frame_rate(29.97, Some(false));
        assert!(!ndf.drop_frame);
        assert_eq!(frames_to_timecode(1800, &ndf), "00:01:00:00");
        assert_eq!(timecode_to_frames("00:00:03:00", &ndf), Some(90));
        assert_eq!(timecode_to_frames("00:00:00:30", &ndf), None);
        assert_eq!(timecode_to_frames("nope", &ndf), None);
        let at30 = resolve_caption_frame_rate(30.0, None);
        assert!(!at30.drop_frame);
        assert_eq!(frames_to_timecode(1800, &at30), "00:01:00:00");
        let halved = resolve_caption_frame_rate(59.94, Some(true));
        assert_eq!(halved.nominal, 30);
        assert!(halved.drop_frame);
        assert_eq!(resolve_caption_frame_rate(50.0, None).nominal, 25);
        assert_eq!(drop_labels_per_minute(&df), 2);
    }

    #[test]
    fn caption_frame_schedule_basic_cue_matches_web_golden() {
        // Web fixture (scc.test.ts:63-76): "Hello" 1.00-3.00s renders
        // as the loading pairs below (first pair at frame 19 =
        // 30 - 11 pre-roll), EOC on frames 30-31, EDM on 90-91.
        let cues = [cue(1.0, 3.0, "Hello")];
        let expected_words: [(u64, (u8, u8)); 15] = [
            (19, (0x94, 0x20)),
            (20, (0x94, 0x20)),
            (21, (0x94, 0xae)),
            (22, (0x94, 0xae)),
            (23, (0x94, 0x76)),
            (24, (0x94, 0x76)),
            (25, (0x97, 0xa1)),
            (26, (0x97, 0xa1)),
            (27, (0xc8, 0xe5)),
            (28, (0xec, 0xec)),
            (29, (0xef, 0x80)),
            (30, (0x94, 0x2f)),
            (31, (0x94, 0x2f)),
            (90, (0x94, 0x2c)),
            (91, (0x94, 0x2c)),
        ];
        let mut expected: Map<u64, Cc608Pair> = Map::new();
        for (frame, pair) in expected_words {
            expected.insert(frame, pair);
        }
        // 29.97 drop-frame (web default) and the direct schedule entry.
        let schedule = caption_frame_schedule(&cues, 29.97).expect("29.97 schedule");
        assert_eq!(schedule, expected);
        assert_eq!(schedule.get(&19), Some(&(0x94, 0x20)), "golden first pair");
        // The SCC text form is byte-identical to the web fixture (NDF).
        let result = encode_scc(&cues, &scc_ndf_options());
        assert!(result.issues.is_empty(), "{:?}", result.issues);
        assert_eq!(result.cue_count, 1);
        assert_eq!(result.dropped_count, 0);
        assert_eq!(result.delayed_cues, 0);
        assert_eq!(result.max_row_width, 5);
        assert_eq!(
            result.content,
            "Scenarist_SCC V1.0\n\n00:00:00:19\t9420 9420 94ae 94ae 9476 9476 97a1 97a1 c8e5 ecec ef80 942f 942f\n\n00:00:03:00\t942c 942c\n"
        );
        // Parsing that SCC text back yields the same schedule
        // (cea608-sei.test.ts:76-84 shape).
        let parsed = scc_to_frame_schedule(
            &result.content,
            &SccFrameScheduleOptions {
                frame_rate: 29.97,
                offset_seconds: 0.0,
            },
        )
        .expect("schedule from SCC text");
        assert_eq!(parsed.pairs, expected);
        assert_eq!(parsed.pair_count, 15);
        assert_eq!(parsed.last_frame, 91);
        assert!(parsed.warnings.is_empty());
        assert!(!parsed.rate.drop_frame);
    }

    #[test]
    fn caption_frame_schedule_drop_frame_and_30fps() {
        // Drop-frame minute rollover: cue at 61s (scc.test.ts:78-81
        // uses the `;` separator). Frame counts stay continuous
        // (wanted = round(61 * 30000/1001) = 1828) while labels skip
        // ;00/;01, so the first loading frame 1819 labels 00:01:00;21.
        let cues = [cue(61.0, 63.0, "Hi")];
        let schedule = caption_frame_schedule(&cues, 29.97).expect("drop-frame schedule");
        assert_eq!(schedule.get(&1828), Some(&(0x94, 0x2f)), "EOC on start frame");
        assert_eq!(schedule.get(&1829), Some(&(0x94, 0x2f)));
        assert_eq!(schedule.get(&1888), Some(&(0x94, 0x2c)), "EDM at end frame");
        let content = export_scc(
            &cues,
            &SccOptions {
                frame_rate: Some(29.97),
                ..SccOptions::default()
            },
        );
        assert!(
            content.contains("\n00:01:00;21\t"),
            "drop-frame label: {content}"
        );
        // 30 fps non-drop: same frame counts for whole-second cues,
        // `:` labels.
        let schedule30 = caption_frame_schedule(&[cue(1.0, 3.0, "Hello")], 30.0)
            .expect("30 fps schedule");
        assert_eq!(schedule30.len(), 15);
        assert_eq!(schedule30.get(&19), Some(&(0x94, 0x20)));
        assert_eq!(schedule30.get(&30), Some(&(0x94, 0x2f)));
        let content30 = export_scc(
            &[cue(1.0, 3.0, "Hello")],
            &SccOptions {
                frame_rate: Some(30.0),
                ..SccOptions::default()
            },
        );
        assert!(content30.contains("\n00:00:00:19\t"), "{content30}");
    }

    #[test]
    fn caption_frame_schedule_empty_blank_and_speaker_ignored() {
        assert!(caption_frame_schedule(&[], 29.97)
            .expect("empty schedule")
            .is_empty());
        let cues = vec![
            cue(1.0, 2.0, "   "),  // blank text: not selected
            cue(3.0, 3.0, "x"),    // zero duration: not selected
            cue(5.0, 4.0, "y"),    // backwards: not selected
        ];
        assert!(caption_frame_schedule(&cues, 29.97)
            .expect("blank schedule")
            .is_empty());
        // Pick (T3011): these cues are untagged, so a non-empty track
        // id picks none of them; `None`/`""` keep the legacy all-cues
        // pick (see pick_caption_track's filter table test).
        assert_eq!(pick_caption_track(&cues, Some("es")).len(), 0);
        assert_eq!(pick_caption_track(&cues, Some("")).len(), 3);
        assert_eq!(pick_caption_track(&cues, None).len(), 3);
        // Speaker is never written into SCC (web encodes text only).
        let with_speaker = vec![CaptionCueView::new(1.0, 3.0, "Hello", Some("Ada".to_string()))];
        assert_eq!(
            caption_frame_schedule(&with_speaker, 29.97).unwrap(),
            caption_frame_schedule(&[cue(1.0, 3.0, "Hello")], 29.97).unwrap()
        );
        // Text with no encodable styled line drops like web (scc.ts:472).
        let dropped = encode_scc(&[cue(1.0, 2.0, "<i></i>")], &scc_ndf_options());
        assert_eq!(dropped.cue_count, 0);
        assert_eq!(dropped.dropped_count, 1);
        assert_eq!(dropped.content, "");
    }

    #[test]
    fn caption_frame_schedule_excludes_hidden_cues() {
        // SEI derivation is flattened with no track selection, so hidden
        // cues (e.g. a translated track overlapping the visible source)
        // must contribute no CEA-608 pairs — the schedule is exactly the
        // visible-only schedule, byte for byte.
        let visible = cue(1.0, 3.0, "Hello");
        let hidden = hidden_cue(1.0, 3.0, "Bonjour");
        let mixed = vec![visible.clone(), hidden.clone()];
        assert_eq!(
            caption_frame_schedule(&mixed, 29.97).expect("mixed schedule"),
            caption_frame_schedule(&[visible], 29.97).expect("visible schedule")
        );
        // All-hidden at a supported rate: empty schedule (app/export
        // empty-gates then fire); at an unsupported rate the verbatim
        // fps error still precedes cue selection.
        assert!(caption_frame_schedule(&[hidden.clone()], 29.97)
            .expect("all-hidden schedule")
            .is_empty());
        assert!(caption_frame_schedule(&[hidden.clone()], 24.0).is_err());
        // Per-track selection (T3011, superseding the T2983 pin that
        // left the track-id parameter ignored): `pick_caption_track`
        // now filters on the carried `caption_track_id` — both cues
        // here are untagged, so `Some("es")` picks none — but it still
        // does not filter hidden cues: hidden exclusion lives in this
        // SEI derivation (and burn-in), not in track picking.
        assert_eq!(pick_caption_track(&mixed, Some("es")).len(), 0);
        assert_eq!(pick_caption_track(&mixed, Some("")).len(), 2);
        assert_eq!(pick_caption_track(&mixed, None).len(), 2);
        // Scope pin: the SCC *file* encoder keeps web's track-only
        // selection (no hidden filter in web `scc.ts` either), so the
        // same hidden cue still encodes there.
        let scc = encode_scc(&[hidden], &scc_ndf_options());
        assert_eq!(scc.cue_count, 1, "{:?}", scc.issues);
        assert_eq!(scc.dropped_count, 0);
    }

    #[test]
    fn caption_frame_schedule_invalid_fps_errors_verbatim_and_nan_defaults() {
        // Web throws (cea608-sei.test.ts:86): rate check precedes cues.
        let cues = [cue(1.0, 3.0, "Hello")];
        assert_eq!(
            caption_frame_schedule(&cues, 25.0),
            Err("CEA-608 in the video stream supports 29.97 and 30 fps (SCC timing); this project is 25 fps.".to_string())
        );
        assert_eq!(
            caption_frame_schedule(&cues, 24.0),
            Err("CEA-608 in the video stream supports 29.97 and 30 fps (SCC timing); this project is 24 fps.".to_string())
        );
        assert!(caption_frame_schedule(&[], 24.0).is_err());
        assert!(is_supported_cea608_rate(29.97));
        assert!(is_supported_cea608_rate(30.0));
        assert!(!is_supported_cea608_rate(25.0));
        // Web resolveCaptionFrameRate treats non-finite as undefined
        // -> NTSC default, so NaN mirrors 29.97 rather than erroring.
        assert_eq!(
            caption_frame_schedule(&cues, f64::NAN).unwrap(),
            caption_frame_schedule(&cues, 29.97).unwrap()
        );
    }

    #[test]
    fn scc_encode_goldens_for_extended_special_and_styled_text() {
        // Goldens from scc.test.ts:83-135 (all at 29.97 non-drop).
        let content_for = |text: &str| encode_scc(&[cue(2.0, 4.0, text)], &scc_ndf_options()).content;
        // Extended char after fallback cell, never doubled (Á).
        let content = content_for("\u{c1}");
        assert!(content.contains("c180 9220"), "{content}");
        assert!(!content.contains("9220 9220"), "{content}");
        assert!(!content.contains(" 80"), "{content}");
        // ASCII '*' goes through the extended set (fallback cell).
        let content = content_for("a*b");
        assert!(content.contains("92a8"), "{content}");
        assert!(
            content.split_whitespace().all(|w| !w.starts_with("2a")),
            "{content}"
        );
        // Special character as a standalone 0x11 pair (♪).
        assert!(content_for("\u{266a} ok").contains("9137"));
        // Basic-set letter ñ as a plain parity byte (0xfe).
        assert!(content_for("ni\u{f1}o").contains("fe"));
        // Italics mid-row code replaces the preceding space.
        assert!(content_for("a <i>b</i>").contains("6180 91ae 6280"));
        // Underline at line start rides the PAC; later change is mid-row.
        let content = content_for("<u>ab</u> c");
        assert!(content.contains("94f7 94f7"), "{content}");
        assert!(content.contains("9120"), "{content}");
        // Two lines on rows 14/15 with their own PACs.
        let content = encode_scc(&[cue(5.0, 7.0, "AB\nCD")], &scc_ndf_options()).content;
        assert!(content.contains("9476 9476 9723 9723"), "{content}");
        assert!(
            content.split_whitespace().any(|w| w == "94d6"),
            "{content}"
        );
        // Unsupported characters warn (scc-unsupported-char).
        let result = encode_scc(&[cue(2.0, 4.0, "x \u{4e2d}")], &scc_ndf_options());
        assert!(result.issues.iter().any(|i| {
            i.code == "scc-unsupported-char" && i.severity == CaptionFormatSeverity::Warning
        }));
    }

    #[test]
    fn scc_encode_wraps_overflows_and_delays_like_web() {
        // Wrap: >32-column line wraps at spaces and warns
        // (scc.test.ts:139-147).
        let text = "This line is clearly longer than thirty two characters wide";
        let result = encode_scc(&[cue(2.0, 6.0, text)], &scc_ndf_options());
        assert!(result.max_row_width <= 32, "{}", result.max_row_width);
        assert!(result.issues.iter().any(|i| {
            i.code == "scc-line-wrapped" && i.severity == CaptionFormatSeverity::Warning
        }));
        // Overflow: six explicit lines re-flow to 6 rows > 4 allowed;
        // extras dropped with web's exact error (scc.ts:365-371).
        let text = (0..6)
            .map(|i| format!("abcdefghij abcdefghij {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let result = encode_scc(&[cue(2.0, 6.0, &text)], &scc_ndf_options());
        let issue = result
            .issues
            .iter()
            .find(|i| i.code == "scc-too-many-lines")
            .expect("too-many-lines issue");
        assert_eq!(issue.severity, CaptionFormatSeverity::Error);
        assert_eq!(issue.cue_index, Some(0));
        assert_eq!(
            issue.message,
            "Caption needs 6 rows but CEA-608 allows 4; the extra 2 row(s) were dropped."
        );
        // Hard split: a word longer than the row is cut mid-word.
        let result = encode_scc(&[cue(2.0, 6.0, &"a".repeat(40))], &scc_ndf_options());
        assert!(result.max_row_width <= 32);
        assert!(result
            .issues
            .iter()
            .any(|i| i.code == "scc-word-split" && i.severity == CaptionFormatSeverity::Warning));
        // Delay: no room to pre-roll at 0.2s; with a 3600s offset it fits
        // (scc.test.ts:155-164). 14 loading pairs push the EOC 6 -> 14.
        let delayed = encode_scc(&[cue(0.2, 2.0, "Hello there")], &scc_ndf_options());
        assert_eq!(delayed.delayed_cues, 1);
        assert!(delayed
            .issues
            .iter()
            .any(|i| i.code == "scc-delayed" && i.severity == CaptionFormatSeverity::Warning));
        let offset_options = SccOptions {
            offset_seconds: 3600.0,
            ..scc_ndf_options()
        };
        assert_eq!(
            encode_scc(&[cue(0.2, 2.0, "Hello there")], &offset_options).delayed_cues,
            0
        );
        let schedule = caption_frame_schedule(&[cue(0.2, 2.0, "Hello there")], 29.97).unwrap();
        assert_eq!(schedule.get(&14), Some(&(0x94, 0x2f)), "delayed EOC frame");
    }

    #[test]
    fn scc_schedule_skips_edm_when_next_caption_replaces() {
        // scc.test.ts:166-170: back-to-back cues show only the final EDM.
        let cues = [cue(5.0, 7.0, "one"), cue(7.0, 9.0, "two")];
        let result = encode_scc(&cues, &scc_ndf_options());
        assert_eq!(result.content.matches("942c 942c").count(), 1, "{}", result.content);
        let schedule = caption_frame_schedule(&cues, 29.97).unwrap();
        assert_eq!(
            schedule.values().filter(|&&p| p == (0x94, 0x2c)).count(),
            2,
            "only the final EDM pair of frames: {schedule:?}"
        );
    }

    #[test]
    fn scc_to_frame_schedule_offset_roundtrip_and_warnings() {
        // cea608-sei.test.ts:76-89 shape, via the native encoder.
        let cues = [
            cue(1.0, 2.5, "HELLO WORLD"),
            cue(3.0, 3.8, "SECOND CAPTION"),
        ];
        let plain_scc = export_scc(
            &cues,
            &SccOptions {
                frame_rate: Some(29.97),
                ..SccOptions::default()
            },
        );
        let plain = scc_to_frame_schedule(
            &plain_scc,
            &SccFrameScheduleOptions {
                frame_rate: 29.97,
                offset_seconds: 0.0,
            },
        )
        .expect("plain schedule");
        assert!(plain.pair_count > 20, "{}", plain.pair_count);
        assert_eq!(plain.pair_count, plain.pairs.len());
        assert!((plain.rate.fps - 29.97).abs() < 0.01);
        assert!(plain.rate.drop_frame);
        // The cue-direct entry agrees with the SCC-text route exactly.
        assert_eq!(caption_frame_schedule(&cues, 29.97).unwrap(), plain.pairs);
        // A 3600s-shifted SCC schedules identically after offset removal.
        let shifted_scc = export_scc(
            &cues,
            &SccOptions {
                frame_rate: Some(29.97),
                offset_seconds: 3600.0,
                ..SccOptions::default()
            },
        );
        let back = scc_to_frame_schedule(
            &shifted_scc,
            &SccFrameScheduleOptions {
                frame_rate: 29.97,
                offset_seconds: 3600.0,
            },
        )
        .expect("shifted schedule");
        assert_eq!(back.pairs, plain.pairs);
        // Verbatim web throws.
        assert_eq!(
            scc_to_frame_schedule(
                "nope",
                &SccFrameScheduleOptions {
                    frame_rate: 29.97,
                    offset_seconds: 0.0,
                }
            ),
            Err("Not an SCC file: the \"Scenarist_SCC V1.0\" header is missing.".to_string())
        );
        assert_eq!(
            scc_to_frame_schedule(
                &plain_scc,
                &SccFrameScheduleOptions {
                    frame_rate: 24.0,
                    offset_seconds: 0.0,
                }
            ),
            Err("CEA-608 in the video stream supports 29.97 and 30 fps (SCC timing); this project is 24 fps.".to_string())
        );
        // Unreadable (dropped-label) lines warn instead of throwing.
        let sched = scc_to_frame_schedule(
            "Scenarist_SCC V1.0\n\n00:01:00;01\t9420 9420\n\n00:01:00;02\t9420 9420\n",
            &SccFrameScheduleOptions {
                frame_rate: 29.97,
                offset_seconds: 0.0,
            },
        )
        .expect("warning schedule");
        assert_eq!(
            sched.warnings,
            vec!["Line 3: unreadable timecode \"00:01:00;01\" skipped.".to_string()]
        );
        assert_eq!(sched.pair_count, 2);
        assert_eq!(sched.pairs.get(&1800), Some(&(0x94, 0x20)));
        assert_eq!(sched.last_frame, 1801);
        // Overlapping runs: the later pair replaces the earlier (web).
        let sched = scc_to_frame_schedule(
            "Scenarist_SCC V1.0\n\n00:00:01:00\t9420 9420\n\n00:00:01:01\t94ae\n",
            &SccFrameScheduleOptions {
                frame_rate: 29.97,
                offset_seconds: 0.0,
            },
        )
        .expect("overlap schedule");
        assert_eq!(
            sched.warnings,
            vec!["1 byte pair(s) overlapped a later run and were replaced.".to_string()]
        );
        assert_eq!(sched.pairs.get(&31), Some(&(0x94, 0xae)));
    }

    #[test]
    fn shift_moves_both_times_preserves_duration_and_order() {
        // Deliberately unsorted: shifting must keep the slice order,
        // not re-sort it.
        let mut cues = vec![cue(5.0, 7.0, "b"), cue(0.0, 2.0, "a")];
        assert_eq!(shift_cues(&mut cues, 1.5), 2);
        assert_eq!(cues[0].text, "b");
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (6.5, 8.5));
        assert_eq!((cues[1].start_sec, cues[1].end_sec), (1.5, 3.5));
        assert_eq!(cues[0].duration_sec(), 2.0);
        assert_eq!(cues[1].duration_sec(), 2.0);
    }

    #[test]
    fn shift_negative_clamps_per_cue_with_applied_delta() {
        // applied = max(delta, -start) per cue:
        // - "a" (start 1) under -2 applies only -1 -> lands on 0,
        //   and its end moves by the same -1 (duration preserved).
        // - "b" (start 5) applies the full -2.
        // - "c" (start 0) applies 0 -> untouched and not counted.
        let mut cues = vec![cue(1.0, 3.0, "a"), cue(5.0, 7.0, "b"), cue(0.0, 2.0, "c")];
        assert_eq!(shift_cues(&mut cues, -2.0), 2);
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (0.0, 2.0));
        assert_eq!(cues[0].duration_sec(), 2.0, "clamp must not shrink the cue");
        assert_eq!((cues[1].start_sec, cues[1].end_sec), (3.0, 5.0));
        assert_eq!((cues[2].start_sec, cues[2].end_sec), (0.0, 2.0));
    }

    #[test]
    fn shift_invalid_delta_is_noop_and_empty_is_zero() {
        let original = vec![cue(0.0, 2.0, "a"), cue(5.0, 7.0, "b")];
        for bad in [0.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut cues = original.clone();
            assert_eq!(shift_cues(&mut cues, bad), 0, "delta {bad}");
            assert_eq!(cues, original, "delta {bad} must leave cues untouched");
        }
        assert_eq!(shift_cues(&mut [], 1.0), 0);
    }

    #[test]
    fn shift_skips_non_finite_cues_without_counting_them() {
        let mut cues = vec![cue(f64::NAN, 2.0, "bad"), cue(1.0, 2.0, "ok")];
        assert_eq!(shift_cues(&mut cues, 1.0), 1);
        assert!(cues[0].start_sec.is_nan(), "non-finite cue untouched");
        assert_eq!(cues[0].end_sec, 2.0);
        assert_eq!((cues[1].start_sec, cues[1].end_sec), (2.0, 3.0));
    }

    // -- cue timing: trim to range ---------------------------------------------

    #[test]
    fn trim_keeps_overlaps_clamps_edges_and_counts_removed() {
        let mut cues = vec![
            cue(0.0, 2.0, "before"),
            CaptionCueView::new(2.0, 4.0, "left", Some("Ada".to_string())),
            cue(4.0, 6.0, "inside"),
            cue(6.0, 8.0, "right"),
            cue(9.0, 10.0, "after"),
        ];
        assert_eq!(trim_cues_to_range(&mut cues, 3.0, 7.0), 2);
        assert_eq!(cues.len(), 3);
        // Left partial clamped at range start, speaker/text preserved.
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (3.0, 4.0));
        assert_eq!(cues[0].text, "left");
        assert_eq!(cues[0].speaker, Some("Ada".to_string()));
        // Fully inside: unchanged.
        assert_eq!((cues[1].start_sec, cues[1].end_sec), (4.0, 6.0));
        // Right partial clamped at range end. Original order preserved.
        assert_eq!((cues[2].start_sec, cues[2].end_sec), (6.0, 7.0));
        assert_eq!(
            cues.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            vec!["left", "inside", "right"]
        );
    }

    #[test]
    fn trim_drops_touching_zero_length_and_backwards_cues() {
        let mut cues = vec![
            cue(0.0, 2.0, "touching-start"),
            cue(2.5, 3.5, "kept"),
            cue(3.0, 3.0, "zero-length"),
            cue(4.5, 4.0, "backwards"),
            cue(5.0, 7.0, "touching-end"),
        ];
        assert_eq!(trim_cues_to_range(&mut cues, 2.0, 5.0), 4);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "kept");
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (2.5, 3.5));
    }

    #[test]
    fn trim_invalid_range_is_noop_not_clear() {
        let original = vec![cue(0.0, 2.0, "a"), cue(5.0, 7.0, "b")];
        for (range_start, range_end) in [
            (2.0, 2.0),
            (5.0, 2.0),
            (f64::NAN, 5.0),
            (2.0, f64::NAN),
            (2.0, f64::INFINITY),
            (f64::NEG_INFINITY, 5.0),
        ] {
            let mut cues = original.clone();
            assert_eq!(
                trim_cues_to_range(&mut cues, range_start, range_end),
                0,
                "range ({range_start}, {range_end})"
            );
            assert_eq!(cues, original, "invalid range must be a no-op");
        }
    }

    #[test]
    fn trim_sanitizes_negative_range_start_and_handles_empty_and_non_finite() {
        // Finite negative bound sanitizes to 0.0 (valid range).
        let mut cues = vec![cue(0.0, 2.0, "a"), cue(2.0, 6.0, "b")];
        assert_eq!(trim_cues_to_range(&mut cues, -5.0, 3.0), 0);
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (0.0, 2.0));
        assert_eq!((cues[1].start_sec, cues[1].end_sec), (2.0, 3.0));

        // Empty list: nothing to remove.
        let mut empty: Vec<CaptionCueView> = Vec::new();
        assert_eq!(trim_cues_to_range(&mut empty, 0.0, 5.0), 0);
        assert!(empty.is_empty());

        // A non-finite cue is invalid-after-clamp: dropped and counted.
        let mut cues = vec![cue(f64::NAN, 1.0, "bad"), cue(1.0, 2.0, "ok")];
        assert_eq!(trim_cues_to_range(&mut cues, 0.0, 5.0), 1);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "ok");
    }

    // -- cue timing: single-edge nudge ------------------------------------------

    #[test]
    fn nudge_moves_single_edge_only() {
        let mut c = CaptionCueView::new(2.0, 5.0, "hi", Some("Ada".to_string()));
        assert!(nudge_cue_times(&mut c, CueEdge::Start, -0.5));
        assert_eq!((c.start_sec, c.end_sec), (1.5, 5.0));
        assert!(nudge_cue_times(&mut c, CueEdge::End, 1.0));
        assert_eq!((c.start_sec, c.end_sec), (1.5, 6.0));
        assert!(nudge_cue_times(&mut c, CueEdge::Start, 0.5));
        assert_eq!((c.start_sec, c.end_sec), (2.0, 6.0));
        assert_eq!(c.text, "hi");
        assert_eq!(c.speaker, Some("Ada".to_string()));
    }

    #[test]
    fn nudge_min_duration_guard_rejects_and_leaves_cue_untouched() {
        // Start edge pushed to within MIN_CUE_DURATION_SEC of the end
        // is allowed (0.2s survives); anything shorter is rejected.
        let mut c = cue(2.0, 5.0, "hi");
        assert!(!nudge_cue_times(&mut c, CueEdge::Start, 2.95));
        assert_eq!((c.start_sec, c.end_sec), (2.0, 5.0), "rejected nudge is a no-op");
        assert!(nudge_cue_times(&mut c, CueEdge::Start, 2.8));
        assert_eq!((c.start_sec, c.end_sec), (4.8, 5.0));

        // End edge likewise: -2.95 would leave 0.05s (< MIN 0.1s).
        let mut c = cue(2.0, 5.0, "hi");
        assert!(!nudge_cue_times(&mut c, CueEdge::End, -2.95));
        assert_eq!((c.start_sec, c.end_sec), (2.0, 5.0), "rejected nudge is a no-op");
        assert!(nudge_cue_times(&mut c, CueEdge::End, -2.8));
        assert_eq!((c.start_sec, c.end_sec), (2.0, 2.2));
        assert_eq!(MIN_CUE_DURATION_SEC, 0.1);
        assert_eq!(MIN_CUE_DURATION, MIN_CUE_DURATION_SEC);
    }

    #[test]
    fn nudge_start_clamps_at_zero() {
        let mut c = cue(1.0, 3.0, "hi");
        assert!(nudge_cue_times(&mut c, CueEdge::Start, -5.0));
        assert_eq!((c.start_sec, c.end_sec), (0.0, 3.0));

        // Already at zero: clamping changes nothing -> false, untouched.
        let mut c = cue(0.0, 3.0, "hi");
        assert!(!nudge_cue_times(&mut c, CueEdge::Start, -1.0));
        assert_eq!((c.start_sec, c.end_sec), (0.0, 3.0));
    }

    #[test]
    fn nudge_invalid_inputs_are_noop() {
        for bad in [0.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for edge in [CueEdge::Start, CueEdge::End] {
                let mut c = cue(2.0, 5.0, "hi");
                assert!(!nudge_cue_times(&mut c, edge, bad), "delta {bad} {edge:?}");
                assert_eq!((c.start_sec, c.end_sec), (2.0, 5.0));
            }
        }
        // Non-finite stored times reject either edge, untouched.
        let mut c = cue(f64::NAN, 5.0, "hi");
        assert!(!nudge_cue_times(&mut c, CueEdge::End, 1.0));
        assert!(c.start_sec.is_nan());
        assert_eq!(c.end_sec, 5.0);

        let mut c = cue(1.0, f64::INFINITY, "hi");
        assert!(!nudge_cue_times(&mut c, CueEdge::Start, 1.0));
        assert_eq!(c.start_sec, 1.0);
        assert!(c.end_sec.is_infinite());
    }

    // -- cue timing: panel-state wrappers ----------------------------------------

    #[test]
    fn state_shift_selected_and_shift_all_keep_valid_selection() {
        let mut state = CaptionsPanelState {
            cues: vec![cue(1.0, 3.0, "a"), cue(5.0, 7.0, "b")],
            selected: Some(1),
            ..CaptionsPanelState::default()
        };
        // Per-cue clamp applies to the selected cue alone; the other
        // cue is untouched and the selection index is unchanged.
        assert!(state.shift_selected(-2.0));
        assert_eq!((state.cues[0].start_sec, state.cues[0].end_sec), (1.0, 3.0));
        assert_eq!((state.cues[1].start_sec, state.cues[1].end_sec), (3.0, 5.0));
        assert_eq!(state.selected, Some(1));

        // Invalid deltas move nothing and report false.
        assert!(!state.shift_selected(0.0));
        assert!(!state.shift_selected(f64::NAN));
        assert_eq!((state.cues[1].start_sec, state.cues[1].end_sec), (3.0, 5.0));

        // All-cues wrapper returns the shifted count; selection kept.
        assert_eq!(state.shift_cues(1.0), 2);
        assert_eq!((state.cues[0].start_sec, state.cues[0].end_sec), (2.0, 4.0));
        assert_eq!((state.cues[1].start_sec, state.cues[1].end_sec), (4.0, 6.0));
        assert_eq!(state.selected, Some(1));

        // No selection: shift_selected is a false no-op.
        state.selected = None;
        assert!(!state.shift_selected(1.0));
        assert_eq!((state.cues[0].start_sec, state.cues[0].end_sec), (2.0, 4.0));

        // Stale selection: cleared by both wrappers (delete_selected
        // pattern), while the all-cues shift still applies.
        state.selected = Some(99);
        assert!(!state.shift_selected(1.0));
        assert_eq!(state.selected, None);
        state.selected = Some(99);
        assert_eq!(state.shift_cues(1.0), 2);
        assert_eq!(state.selected, None);
    }

    #[test]
    fn state_nudge_selected_edge_guards_and_clears_stale_selection() {
        let mut state = CaptionsPanelState {
            cues: vec![cue(2.0, 5.0, "a"), cue(6.0, 8.0, "b")],
            selected: Some(0),
            ..CaptionsPanelState::default()
        };
        assert!(state.nudge_selected_edge(CueEdge::End, 1.0));
        assert_eq!((state.cues[0].start_sec, state.cues[0].end_sec), (2.0, 6.0));
        assert_eq!(state.selected, Some(0));

        // Min-duration guard rejection leaves cue and selection alone.
        assert!(!state.nudge_selected_edge(CueEdge::Start, 10.0));
        assert_eq!((state.cues[0].start_sec, state.cues[0].end_sec), (2.0, 6.0));
        assert_eq!(state.selected, Some(0));

        state.selected = None;
        assert!(!state.nudge_selected_edge(CueEdge::End, 1.0));
        state.selected = Some(99);
        assert!(!state.nudge_selected_edge(CueEdge::End, 1.0));
        assert_eq!(state.selected, None, "stale selection cleared");
        assert_eq!((state.cues[1].start_sec, state.cues[1].end_sec), (6.0, 8.0));
    }

    #[test]
    fn state_trim_clamps_selection_like_delete_selected() {
        // Selected last cue removed: selection clamps to the new last.
        let mut state = CaptionsPanelState {
            cues: vec![
                cue(0.0, 1.0, "a"),
                cue(1.0, 2.0, "b"),
                cue(2.0, 3.0, "c"),
                cue(3.0, 4.0, "d"),
            ],
            selected: Some(3),
            ..CaptionsPanelState::default()
        };
        assert_eq!(state.trim_cues_to_range(0.0, 2.0), 2);
        assert_eq!(state.cues.len(), 2);
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.selected_cue().map(|c| c.text.as_str()), Some("b"));

        // Earlier cue removed: numeric index clamped into bounds.
        let mut state = CaptionsPanelState {
            cues: vec![cue(0.0, 1.0, "a"), cue(5.0, 6.0, "b"), cue(10.0, 11.0, "c")],
            selected: Some(2),
            ..CaptionsPanelState::default()
        };
        assert_eq!(state.trim_cues_to_range(4.0, 12.0), 1);
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.selected_cue().map(|c| c.text.as_str()), Some("c"));

        // Everything removed: selection clears.
        assert_eq!(state.trim_cues_to_range(100.0, 101.0), 2);
        assert!(state.cues.is_empty());
        assert_eq!(state.selected, None);

        // Stale selection is cleared outright, not clamped to last.
        let mut state = CaptionsPanelState {
            cues: vec![cue(0.0, 1.0, "a"), cue(5.0, 6.0, "b")],
            selected: Some(99),
            ..CaptionsPanelState::default()
        };
        assert_eq!(state.trim_cues_to_range(0.0, 3.0), 1);
        assert_eq!(state.selected, None);

        // Invalid range: complete no-op, valid selection preserved.
        let mut state = CaptionsPanelState {
            cues: vec![cue(0.0, 1.0, "a"), cue(5.0, 6.0, "b")],
            selected: Some(1),
            ..CaptionsPanelState::default()
        };
        let before = state.cues.clone();
        assert_eq!(state.trim_cues_to_range(5.0, 5.0), 0);
        assert_eq!(state.cues, before);
        assert_eq!(state.selected, Some(1));
    }

    // -- cue split at a time -----------------------------------------------------

    #[test]
    fn split_mid_two_word_cue_splits_text_into_halves() {
        let mut cues = vec![
            CaptionCueView::new(0.0, 4.0, "hello world", Some("Ada".to_string())),
            cue(6.0, 8.0, "next"),
        ];
        // Fraction 2/4 = 0.5 * 2 words = 1 word left, 1 word right.
        assert!(split_cue_at(&mut cues, 0, 2.0));
        assert_eq!(cues.len(), 3);
        // Left half keeps index 0, start and speaker; text is first word.
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (0.0, 2.0));
        assert_eq!(cues[0].text, "hello");
        assert_eq!(cues[0].speaker, Some("Ada".to_string()));
        // Right half inserted at index 1 with the original end/speaker.
        assert_eq!((cues[1].start_sec, cues[1].end_sec), (2.0, 4.0));
        assert_eq!(cues[1].text, "world");
        assert_eq!(cues[1].speaker, Some("Ada".to_string()));
        // Following cue shifted to index 2, untouched.
        assert_eq!(cues[2], cue(6.0, 8.0, "next"));
    }

    #[test]
    fn split_word_count_is_proportional_and_clamped_to_both_halves() {
        // Early split: round(0.1 * 4) = 0, clamped to 1 word on the left.
        let mut cues = vec![cue(0.0, 10.0, "one two three four")];
        assert!(split_cue_at(&mut cues, 0, 1.0));
        assert_eq!(cues[0].text, "one");
        assert_eq!(cues[1].text, "two three four");

        // Late split: round(0.9 * 4) = 4, clamped to n - 1 = 3 words left.
        let mut cues = vec![cue(0.0, 10.0, "one two three four")];
        assert!(split_cue_at(&mut cues, 0, 9.0));
        assert_eq!(cues[0].text, "one two three");
        assert_eq!(cues[1].text, "four");

        // Mid split of four words: round(0.5 * 4) = 2 words per half, and
        // whitespace runs in the original collapse to single spaces.
        let mut cues = vec![cue(0.0, 10.0, "one   two\nthree four")];
        assert!(split_cue_at(&mut cues, 0, 5.0));
        assert_eq!(cues[0].text, "one two");
        assert_eq!(cues[1].text, "three four");
    }

    #[test]
    fn split_single_word_cue_duplicates_full_text_fallback() {
        let mut cues = vec![CaptionCueView::new(
            1.0,
            5.0,
            "hello",
            Some("Ada".to_string()),
        )];
        assert!(split_cue_at(&mut cues, 0, 3.0));
        assert_eq!(cues.len(), 2);
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (1.0, 3.0));
        assert_eq!((cues[1].start_sec, cues[1].end_sec), (3.0, 5.0));
        // Documented fallback: the full text appears in both halves.
        assert_eq!(cues[0].text, "hello");
        assert_eq!(cues[1].text, "hello");
        assert_eq!(cues[1].speaker, Some("Ada".to_string()));

        // Empty / whitespace-only text (0 words) duplicates verbatim too.
        for text in ["", "   "] {
            let mut cues = vec![cue(0.0, 2.0, text)];
            assert!(split_cue_at(&mut cues, 0, 1.0), "text {text:?}");
            assert_eq!(cues[0].text, text);
            assert_eq!(cues[1].text, text);
        }
    }

    #[test]
    fn split_boundary_rejects_leave_cues_untouched() {
        let original = vec![cue(2.0, 6.0, "hello world"), cue(8.0, 9.0, "next")];
        // at == start, at < start, at == end, at > end, and non-finite at
        // all reject with the list completely untouched.
        for at in [2.0, 1.0, 6.0, 7.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut cues = original.clone();
            assert!(!split_cue_at(&mut cues, 0, at), "at {at}");
            assert_eq!(cues, original, "at {at} must leave cues untouched");
        }
        // Zero-length and backwards cues have no strictly interior time.
        for degenerate in [cue(3.0, 3.0, "zero"), cue(5.0, 2.0, "backwards")] {
            let mut cues = vec![degenerate.clone()];
            assert!(!split_cue_at(&mut cues, 0, 3.0));
            assert_eq!(cues, vec![degenerate]);
        }
        // A cue with a non-finite time rejects too, untouched.
        let mut cues = vec![cue(f64::NAN, 5.0, "hi")];
        assert!(!split_cue_at(&mut cues, 0, 2.0));
        assert!(cues[0].start_sec.is_nan());
        assert_eq!((cues[0].end_sec, cues[0].text.as_str()), (5.0, "hi"));
        assert_eq!(cues.len(), 1);
    }

    #[test]
    fn split_invalid_index_rejects_and_leaves_cues_untouched() {
        let original = vec![cue(0.0, 4.0, "hello world")];
        for index in [1usize, 99] {
            let mut cues = original.clone();
            assert!(!split_cue_at(&mut cues, index, 2.0), "index {index}");
            assert_eq!(cues, original, "index {index} must be a no-op");
        }
        let mut empty: Vec<CaptionCueView> = Vec::new();
        assert!(!split_cue_at(&mut empty, 0, 2.0));
        assert!(empty.is_empty());
    }

    #[test]
    fn state_split_selected_at_playhead_clamps_selection_to_left_half() {
        let mut state = CaptionsPanelState {
            cues: vec![
                cue(0.0, 2.0, "a"),
                CaptionCueView::new(2.0, 6.0, "hello world", Some("Ada".to_string())),
                cue(8.0, 10.0, "c"),
            ],
            selected: Some(1),
            ..CaptionsPanelState::default()
        };
        assert!(state.split_selected_at_playhead(4.0));
        assert_eq!(state.cues.len(), 4);
        // Selection stays on the left half (index 1), not the new cue.
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.selected_cue().map(|c| c.text.as_str()), Some("hello"));
        assert_eq!((state.cues[1].start_sec, state.cues[1].end_sec), (2.0, 4.0));
        assert_eq!((state.cues[2].start_sec, state.cues[2].end_sec), (4.0, 6.0));
        assert_eq!(state.cues[2].text, "world");
        assert_eq!(state.cues[2].speaker, Some("Ada".to_string()));
        assert_eq!(state.cues[3], cue(8.0, 10.0, "c"));

        // Playhead at the selected cue's start (or non-finite): a false
        // no-op, cues untouched and the valid selection kept.
        let before = state.cues.clone();
        assert!(!state.split_selected_at_playhead(2.0));
        assert!(!state.split_selected_at_playhead(f64::NAN));
        assert_eq!(state.cues, before);
        assert_eq!(state.selected, Some(1));

        // No selection: false no-op.
        state.selected = None;
        assert!(!state.split_selected_at_playhead(3.0));
        assert_eq!(state.cues, before);

        // Stale selection: cleared and reported false, cues untouched.
        state.selected = Some(99);
        assert!(!state.split_selected_at_playhead(3.0));
        assert_eq!(state.selected, None);
        assert_eq!(state.cues, before);
    }

    // -- cue merge (adjacent only) --------------------------------------------

    #[test]
    fn merge_adjacent_normal_joins_trimmed_text_and_spans_times() {
        let mut cues = vec![
            CaptionCueView::new(0.0, 2.0, "  hello ", Some("Ada".to_string())),
            CaptionCueView::new(2.0, 5.0, " world  ", Some("Bob".to_string())),
            cue(6.0, 7.0, "next"),
        ];
        assert!(merge_cues(&mut cues, 0, 1));
        assert_eq!(cues.len(), 2);
        // Left start to right end; trimmed halves joined with one space;
        // the left speaker wins over the right.
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (0.0, 5.0));
        assert_eq!(cues[0].text, "hello world");
        assert_eq!(cues[0].speaker, Some("Ada".to_string()));
        // The following cue is shifted down untouched.
        assert_eq!(cues[1], cue(6.0, 7.0, "next"));
    }

    #[test]
    fn merge_speaker_precedence_left_non_blank_else_right() {
        let cases: [(Option<&str>, Option<&str>, Option<&str>); 6] = [
            // Left non-blank wins, even over a non-blank right.
            (Some("Ada"), Some("Bob"), Some("Ada")),
            (Some("Ada"), None, Some("Ada")),
            // No left speaker: fall back to the right's.
            (None, Some("Bob"), Some("Bob")),
            // Blank left speakers (empty / whitespace-only) fall back too.
            (Some(""), Some("Bob"), Some("Bob")),
            (Some("  "), Some("Bob"), Some("Bob")),
            (None, None, None),
        ];
        for (left, right, expected) in cases {
            let mut cues = vec![
                CaptionCueView::new(0.0, 1.0, "a", left.map(|s| s.to_string())),
                CaptionCueView::new(1.0, 2.0, "b", right.map(|s| s.to_string())),
            ];
            assert!(merge_cues(&mut cues, 0, 1), "left {left:?} right {right:?}");
            assert_eq!(cues.len(), 1);
            assert_eq!(
                cues[0].speaker.as_deref(),
                expected,
                "left {left:?} right {right:?}"
            );
        }
    }

    #[test]
    fn merge_empty_text_sides_use_other_side_trimmed_verbatim() {
        let cases: [(&str, &str, &str); 6] = [
            ("", " right ", "right"),
            (" left ", "", "left"),
            ("   ", " right ", "right"),
            (" left ", "   ", "left"),
            ("", "", ""),
            ("   ", "  ", ""),
        ];
        for (left, right, expected) in cases {
            let mut cues = vec![cue(0.0, 1.0, left), cue(1.0, 2.0, right)];
            assert!(merge_cues(&mut cues, 0, 1), "left {left:?} right {right:?}");
            assert_eq!(cues.len(), 1);
            assert_eq!(cues[0].text, expected, "left {left:?} right {right:?}");
        }
        // Both sides non-empty: only the edges trim — interior whitespace
        // runs survive verbatim around the single joining space.
        let mut cues = vec![cue(0.0, 1.0, "  a  b "), cue(1.0, 2.0, " c  d  ")];
        assert!(merge_cues(&mut cues, 0, 1));
        assert_eq!(cues[0].text, "a  b c  d");
    }

    #[test]
    fn merge_non_adjacent_rejects_leave_cues_untouched() {
        let original = vec![
            cue(0.0, 1.0, "a"),
            cue(1.0, 2.0, "b"),
            cue(2.0, 3.0, "c"),
        ];
        // Same index, reversed pair, and gaps all reject: only first + 1
        // merges, even though every index here is in bounds.
        for (first, second) in [(0usize, 0usize), (1, 1), (1, 0), (2, 0), (0, 2)] {
            let mut cues = original.clone();
            assert!(
                !merge_cues(&mut cues, first, second),
                "first {first} second {second}"
            );
            assert_eq!(cues, original, "first {first} second {second} must be untouched");
        }
    }

    #[test]
    fn merge_oob_rejects_leave_cues_untouched() {
        let original = vec![cue(0.0, 1.0, "a"), cue(1.0, 2.0, "b")];
        // Adjacent pairs running off the end, and far out-of-bounds pairs.
        for (first, second) in [(1usize, 2usize), (2, 3), (99, 100)] {
            let mut cues = original.clone();
            assert!(
                !merge_cues(&mut cues, first, second),
                "first {first} second {second}"
            );
            assert_eq!(cues, original, "first {first} second {second} must be untouched");
        }
        // Single cue: there is no next cue to merge with.
        let mut single = vec![cue(0.0, 1.0, "only")];
        assert!(!merge_cues(&mut single, 0, 1));
        assert_eq!(single, vec![cue(0.0, 1.0, "only")]);
        // Empty list, and an overflowing first index (no panic, no merge).
        let mut empty: Vec<CaptionCueView> = Vec::new();
        assert!(!merge_cues(&mut empty, 0, 1));
        assert!(empty.is_empty());
        let mut cues = original.clone();
        assert!(!merge_cues(&mut cues, usize::MAX, 0));
        assert!(!merge_cues(&mut cues, usize::MAX, usize::MAX));
        assert_eq!(cues, original);
    }

    #[test]
    fn merge_degenerate_times_still_merge_with_sanitized_bounds() {
        // Reversed hand-built cues: sanitized end (3.0) <= start (5.0) is
        // kept degenerate rather than rejected.
        let mut cues = vec![cue(5.0, 6.0, "a"), cue(1.0, 3.0, "b")];
        assert!(merge_cues(&mut cues, 0, 1));
        assert_eq!(cues.len(), 1);
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (5.0, 3.0));
        assert_eq!(cues[0].text, "a b");

        // Negative / non-finite bounds sanitize to 0.0 via sanitize_sec,
        // collapsing this merge to a zero-length cue — still merged.
        let mut cues = vec![
            CaptionCueView::new(-2.0, 1.0, "a", None),
            CaptionCueView::new(1.0, f64::NAN, "b", None),
        ];
        assert!(merge_cues(&mut cues, 0, 1));
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (0.0, 0.0));
        assert_eq!(cues[0].text, "a b");
    }

    #[test]
    fn state_merge_selected_with_next_keeps_selection_on_merged_cue() {
        let mut state = CaptionsPanelState {
            cues: vec![
                cue(0.0, 1.0, "a"),
                CaptionCueView::new(1.0, 3.0, "b", Some("Ada".to_string())),
                CaptionCueView::new(3.0, 6.0, "c", Some("Bob".to_string())),
                cue(7.0, 8.0, "d"),
            ],
            selected: Some(1),
            ..CaptionsPanelState::default()
        };
        assert!(state.merge_selected_with_next());
        assert_eq!(state.cues.len(), 3);
        // Selection stays on the merged cue at the left cue's index.
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.selected_cue().map(|c| c.text.as_str()), Some("b c"));
        assert_eq!((state.cues[1].start_sec, state.cues[1].end_sec), (1.0, 6.0));
        assert_eq!(state.cues[1].speaker, Some("Ada".to_string()));
        assert_eq!(state.cues[0], cue(0.0, 1.0, "a"));
        assert_eq!(state.cues[2], cue(7.0, 8.0, "d"));

        // Last cue selected: no next cue, false no-op, selection kept.
        state.selected = Some(2);
        let before = state.cues.clone();
        assert!(!state.merge_selected_with_next());
        assert_eq!(state.cues, before);
        assert_eq!(state.selected, Some(2));

        // No selection: false no-op.
        state.selected = None;
        assert!(!state.merge_selected_with_next());
        assert_eq!(state.cues, before);
        assert_eq!(state.selected, None);

        // Stale selection: cleared and reported false, cues untouched.
        state.selected = Some(99);
        assert!(!state.merge_selected_with_next());
        assert_eq!(state.selected, None);
        assert_eq!(state.cues, before);
    }

    // -- cue set merge: shifted_cues / merge_cue_sets (T1776) ------------------

    #[test]
    fn shifted_cues_offset_math_preserves_duration_text_speaker_and_input() {
        let cues = vec![
            CaptionCueView::new(1.0, 3.0, "a", Some("Ada".to_string())),
            cue(5.0, 6.0, "b"),
            cue(7.0, 8.0, "   "),
        ];
        let shifted = shifted_cues(&cues, 2.5);
        // Alias delegates unchanged.
        assert_eq!(shift_cue_set(&cues, 2.5), shifted);
        assert_eq!(shifted.len(), 3, "shift alone never filters (blank kept)");
        assert_eq!((shifted[0].start_sec, shifted[0].end_sec), (3.5, 5.5));
        assert_eq!(shifted[0].duration_sec(), 2.0);
        assert_eq!(shifted[0].speaker, Some("Ada".to_string()));
        assert_eq!((shifted[1].start_sec, shifted[1].end_sec), (7.5, 8.5));
        assert_eq!((shifted[2].start_sec, shifted[2].end_sec), (9.5, 10.5));
        // Input untouched; non-finite offset is identity (after sanitize).
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (1.0, 3.0));
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(shifted_cues(&cues, bad), cues, "offset {bad}");
        }
    }

    #[test]
    fn shifted_cues_negative_shift_clamps_start_to_zero_via_sanitize() {
        // Applied-delta clamp in shift_cues lands "a" on 0 with its
        // duration intact; sanitize_sec then floors bounds at 0.0.
        let cues = vec![cue(1.0, 3.0, "a"), cue(0.0, 2.0, "b")];
        let shifted = shifted_cues(&cues, -5.0);
        assert_eq!((shifted[0].start_sec, shifted[0].end_sec), (0.0, 2.0));
        assert_eq!(shifted[0].duration_sec(), 2.0);
        assert_eq!((shifted[1].start_sec, shifted[1].end_sec), (0.0, 2.0));
        assert!(shifted.iter().all(|c| c.start_sec >= 0.0));
        // Pre-existing negative bound floors to 0.0 via sanitize_sec even at offset 0.
        let shifted = shifted_cues(&[cue(-2.0, 3.0, "neg")], 0.0);
        assert_eq!((shifted[0].start_sec, shifted[0].end_sec), (0.0, 3.0));
    }

    #[test]
    fn merge_cue_sets_offsets_extra_sorts_and_keeps_overlaps_and_speakers() {
        let base = vec![
            CaptionCueView::new(8.0, 10.0, "late", Some("Ada".to_string())),
            CaptionCueView::new(0.0, 4.0, "base", Some("Ada".to_string())),
        ];
        let extra = vec![
            CaptionCueView::new(0.0, 1.0, "shifted", Some("Bob".to_string())),
            cue(5.0, 6.0, "mid"),
        ];
        let merged = merge_cue_sets(&base, &extra, 2.0);
        // Extra +2: "shifted" -> (2,3), "mid" -> (7,8); combined by (start,end).
        assert_eq!(
            merged.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            vec!["base", "shifted", "mid", "late"]
        );
        assert_eq!(
            merged
                .iter()
                .map(|c| (c.start_sec, c.end_sec))
                .collect::<Vec<_>>(),
            vec![(0.0, 4.0), (2.0, 3.0), (7.0, 8.0), (8.0, 10.0)]
        );
        // Overlapping pair BOTH kept (no dedupe/clamp): "base" (0,4) contains "shifted" (2,3).
        assert_eq!(merged.len(), 4);
        assert_eq!(merged[1].speaker, Some("Bob".to_string()));
        assert_eq!(merged[3].speaker, Some("Ada".to_string()));
        // Inputs untouched (extra not shifted in place).
        assert_eq!((extra[0].start_sec, extra[0].end_sec), (0.0, 1.0));
        assert_eq!((base[0].start_sec, base[0].end_sec), (8.0, 10.0));
    }

    #[test]
    fn merge_cue_sets_stable_sort_base_before_extra_on_exact_ties() {
        let base = vec![cue(1.0, 3.0, "base"), cue(0.0, 1.0, "base-early")];
        let extra = vec![cue(1.0, 3.0, "extra"), cue(1.0, 2.0, "extra-shorter")];
        let merged = merge_cue_sets(&base, &extra, 0.0);
        // (start,end) order; end breaks the start=1 tie first
        // ("extra-shorter" end 2 before end-3 cues), and the exact
        // (1,3) tie keeps base before extra (stable sort over the
        // base-then-extra concatenation).
        assert_eq!(
            merged.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            vec!["base-early", "extra-shorter", "base", "extra"]
        );
    }

    #[test]
    fn merge_cue_sets_drops_blank_and_degenerate_cues() {
        let base = vec![
            cue(0.0, 1.0, "   "),
            cue(1.0, 2.0, "keep"),
            cue(2.0, 2.0, "zero-length"),
            cue(3.0, 2.0, "backwards"),
        ];
        let extra = vec![
            cue(0.0, 1.0, ""),
            CaptionCueView::new(4.0, 5.0, "  padded  ", Some("Bob".to_string())),
            cue(5.0, 6.0, " \t\n"),
        ];
        let merged = merge_cue_sets(&base, &extra, 0.0);
        // Blank-text cues drop (and, via exportable_cues reuse,
        // degenerate end<=start cues drop too); surviving text is
        // verbatim, padding included.
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].text, "keep");
        assert_eq!(merged[1].text, "  padded  ");
        assert_eq!(merged[1].speaker, Some("Bob".to_string()));
    }

    #[test]
    fn merge_cue_sets_negative_offset_clamps_extra_start_to_zero() {
        let extra = vec![cue(1.0, 3.0, "x"), cue(10.0, 11.0, "y")];
        let merged = merge_cue_sets(&[], &extra, -5.0);
        assert_eq!(
            merged
                .iter()
                .map(|c| (c.start_sec, c.end_sec))
                .collect::<Vec<_>>(),
            vec![(0.0, 2.0), (5.0, 6.0)]
        );
        assert!(merged.iter().all(|c| c.start_sec >= 0.0));
        // Non-finite offset sanitizes to 0.0 (identity apart from filtering/sorting).
        for bad in [f64::NAN, f64::INFINITY] {
            assert_eq!(
                merge_cue_sets(&[], &[cue(1.0, 2.0, "x")], bad),
                vec![cue(1.0, 2.0, "x")],
                "offset {bad}"
            );
        }
    }

    #[test]
    fn merge_cue_sets_empty_inputs() {
        assert!(merge_cue_sets(&[], &[], 1.0).is_empty());
        // Offset applies only to extra: base alone is unshifted (still sorted/filtered).
        assert_eq!(
            merge_cue_sets(&[cue(2.0, 3.0, "a")], &[], 99.0),
            vec![cue(2.0, 3.0, "a")]
        );
        assert_eq!(
            merge_cue_sets(&[], &[cue(2.0, 3.0, "a")], 0.0),
            vec![cue(2.0, 3.0, "a")]
        );
    }

    // -- caption find & replace: options + count ------------------------------

    fn search_opts(query: &str, match_case: bool, whole_word: bool) -> CaptionSearchOptions {
        CaptionSearchOptions::new(query, match_case, whole_word)
    }

    fn cues_with_texts(texts: &[&str]) -> Vec<CaptionCueView> {
        texts
            .iter()
            .enumerate()
            .map(|(i, &text)| cue((i as f64) * 2.0, (i as f64) * 2.0 + 1.0, text))
            .collect()
    }

    #[test]
    fn search_sanitized_trims_query_and_preserves_flags() {
        let opts = search_opts("  hello world\t", true, true);
        let sanitized = opts.sanitized();
        assert_eq!(sanitized.query, "hello world");
        assert!(sanitized.match_case);
        assert!(sanitized.whole_word);
        assert_eq!(opts.query, "  hello world\t", "sanitized() does not mutate");
        assert!(search_opts("   ", false, false).sanitized().is_empty());
        assert!(search_opts("", false, false).is_empty());
        assert!(!opts.is_empty());
        // The ops sanitize internally, so a raw padded query still finds.
        let cues = cues_with_texts(&["say hello world now"]);
        assert_eq!(count_caption_matches(&cues, &opts), 1);
    }

    #[test]
    fn search_count_case_on_off_across_cues_and_ignores_speaker() {
        let cues = vec![
            CaptionCueView::new(0.0, 1.0, "Edit edit EDIT", Some("edit speaker".into())),
            cue(2.0, 3.0, "no hit"),
            cue(4.0, 5.0, "another EDIT here"),
        ];
        // Occurrences summed across cues (speaker text is not searched),
        // mirroring web `search.count` + panel totals.
        assert_eq!(count_caption_matches(&cues, &search_opts("Edit", false, false)), 4);
        assert_eq!(count_caption_matches(&cues, &search_opts("Edit", true, false)), 1);
        assert_eq!(count_caption_matches(&cues, &search_opts("edit", true, false)), 1);
        assert_eq!(
            count_caption_matches(&cues, &CaptionSearchOptions::default()),
            0,
            "default (empty) query matches nothing, like web"
        );
    }

    #[test]
    fn search_count_whole_word_boundaries_punctuation_and_underscore() {
        // Whole-word hits: "action," "action!" "(action)" and the final
        // bare "action" (end of text). Digits and '_' are word chars, so
        // "action123" "123action" "action_foo" "foo_action" "_action"
        // "action_" are all rejected.
        let cues = cues_with_texts(&[
            "action, action! (action) action123 123action action_foo foo_action _action action_ action",
        ]);
        assert_eq!(
            count_caption_matches(&cues, &search_opts("action", false, true)),
            4
        );
        assert_eq!(
            count_caption_matches(&cues, &search_opts("action", false, false)),
            10,
            "without whole-word every token contains one substring hit"
        );
        // Start and end of the cue text themselves are boundaries.
        assert_eq!(
            count_caption_matches(
                &cues_with_texts(&["action"]),
                &search_opts("action", false, true)
            ),
            1
        );
    }

    #[test]
    fn search_count_whole_word_uses_unicode_word_boundaries() {
        // Mirrors caption-search.test.ts:14-18 (`ação`): `reação` hides the
        // hit behind letters, `ação123`/`ação_ação` behind digits/underscore.
        let cues = cues_with_texts(&["ação, reação, ação! ação123 ação_ação"]);
        assert_eq!(
            count_caption_matches(&cues, &search_opts("ação", false, true)),
            2
        );
    }

    #[test]
    fn search_count_occurrences_are_non_overlapping() {
        // Spec definition: scan resumes past each candidate, so "aa" in
        // "aaa" is 1 (not 2 overlapping), in "aaaa" is 2.
        assert_eq!(
            count_caption_matches(&cues_with_texts(&["aaa"]), &search_opts("aa", false, false)),
            1
        );
        let cues = cues_with_texts(&["aaa", "aaaa", "aaaaa"]);
        assert_eq!(
            count_caption_matches(&cues, &search_opts("aa", false, false)),
            5,
            "1 + 2 + 2 across cues"
        );
        assert_eq!(
            count_caption_matches(&cues, &search_opts("hello!", false, false)),
            0,
            "query longer than any text"
        );
    }

    #[test]
    fn search_empty_or_blank_query_counts_and_replaces_nothing() {
        let cues = cues_with_texts(&["anything", ""]);
        assert_eq!(count_caption_matches(&cues, &search_opts("", false, false)), 0);
        assert_eq!(count_caption_matches(&cues, &search_opts("   ", true, true)), 0);
        let mut cues = cues.clone();
        assert_eq!(
            replace_caption_matches(&mut cues, &search_opts("   ", false, false), "wrong"),
            0
        );
        assert_eq!(cues, cues_with_texts(&["anything", ""]));
    }

    #[test]
    fn search_count_unicode_case_folding() {
        // Ä/ä: full Unicode folding, not ASCII-only.
        let cues = cues_with_texts(&["Äpfel äpfel ÄPFEL"]);
        assert_eq!(count_caption_matches(&cues, &search_opts("ä", false, false)), 3);
        assert_eq!(count_caption_matches(&cues, &search_opts("ä", true, false)), 1);
        // Mirrors caption-search.test.ts:4-8 (`edição`, hard line break kept
        // in the text; counting is per cue text).
        let cues = cues_with_texts(&["A EDIÇÃO\nprecisa de edição."]);
        assert_eq!(
            count_caption_matches(&cues, &search_opts("edição", false, false)),
            2
        );
    }

    // -- caption find & replace: replace ----------------------------------------

    #[test]
    fn search_replace_is_literal_and_dollars_are_not_syntax() {
        // Mirrors caption-search.test.ts:9-13: the query is escaped on web
        // (literal here), and the function replacer keeps "$&" verbatim.
        let mut cues = cues_with_texts(&["$5.00 (today) and $5X00 today"]);
        let opts = search_opts("$5.00 (today)", false, false);
        assert_eq!(count_caption_matches(&cues, &opts), 1);
        assert_eq!(replace_caption_matches(&mut cues, &opts, "$&"), 1);
        assert_eq!(cues[0].text, "$& and $5X00 today");
    }

    #[test]
    fn search_replace_preserves_speaker_times_and_respects_toggles() {
        let mut cues = vec![
            CaptionCueView::new(1.0, 2.5, "Edit edit EDIT edited", Some("Ada".into())),
            cue(3.0, 4.0, "nothing"),
            CaptionCueView::new(5.0, 6.0, "an EDIT here", None),
        ];
        let opts = search_opts("Edit", false, true);
        // Case-insensitive whole-word: 3 in cue 0 ("edited" rejected — the
        // candidate is followed by 'e') + 1 in cue 2.
        assert_eq!(replace_caption_matches(&mut cues, &opts, "Fix"), 4);
        assert_eq!(cues.len(), 3, "replace never adds/removes cues");
        assert_eq!(cues[0].text, "Fix Fix Fix edited");
        assert_eq!(cues[0].speaker, Some("Ada".to_string()));
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (1.0, 2.5));
        assert_eq!(cues[1].text, "nothing");
        assert_eq!(cues[2].text, "an Fix here");

        // Match-case on: only the exact-case occurrence is replaced.
        let mut cues = cues_with_texts(&["Edit edit EDIT"]);
        assert_eq!(
            replace_caption_matches(&mut cues, &search_opts("Edit", true, false), "Fix"),
            1
        );
        assert_eq!(cues[0].text, "Fix edit EDIT");
    }

    #[test]
    fn search_replace_inserts_verbatim_without_trimming_or_rescanning() {
        // Empty replacement deletes the matched text; surrounding spaces
        // survive exactly (web parity — no trim/collapse, see the
        // `replace_caption_matches` docs).
        let mut cues = cues_with_texts(&["a hello b", "hello world hello"]);
        let opts = search_opts("hello", false, false);
        assert_eq!(replace_caption_matches(&mut cues, &opts, ""), 3);
        assert_eq!(cues[0].text, "a  b", "double space preserved");
        assert_eq!(cues[1].text, " world ", "edge spaces preserved");

        // Non-overlapping on the *original* text; replacement not rescanned.
        let mut cues = cues_with_texts(&["aaa"]);
        assert_eq!(
            replace_caption_matches(&mut cues, &search_opts("aa", false, false), "b"),
            1
        );
        assert_eq!(cues[0].text, "ba");
        let mut cues = cues_with_texts(&["a a"]);
        assert_eq!(
            replace_caption_matches(&mut cues, &search_opts("a", false, false), "aa"),
            2
        );
        assert_eq!(cues[0].text, "aa aa", "replacement containing the query is not re-matched");
    }

    #[test]
    fn state_search_defaults_from_model_and_replace_all_keeps_selection() {
        let mut state = CaptionsPanelState::default();
        assert_eq!(state.caption_search, CaptionSearchOptions::default());
        assert!(state.replacement.is_empty());
        assert_eq!(state.search_query(), "");
        assert_eq!(state.find_totals(), (0, 0));
        let from_model = CaptionsPanelState::from_model(&[model_subtitle()]);
        assert_eq!(from_model.caption_search, CaptionSearchOptions::default());
        assert!(from_model.replacement.is_empty());

        state.cues = vec![
            CaptionCueView::new(0.0, 1.0, "hello HELLO", Some("Ada".into())),
            cue(2.0, 3.0, "say hello"),
        ];
        state.selected = Some(1);
        state.caption_search = search_opts("hello", false, false);
        state.replacement = "bye".to_string();
        assert_eq!(state.search_query(), "hello");
        assert_eq!(state.caption_match_count(), 3);
        assert_eq!(state.find_totals(), (3, 2));
        assert_eq!(state.replace_all_matches(), 3);
        assert_eq!(state.cues[0].text, "bye bye");
        assert_eq!(state.cues[0].speaker, Some("Ada".to_string()));
        assert_eq!((state.cues[0].start_sec, state.cues[0].end_sec), (0.0, 1.0));
        assert_eq!(state.cues[1].text, "say bye");
        // Replace never changes the cue count, so the index stays valid.
        assert_eq!(state.selected, Some(1));

        // Stale selection is cleared (trim-wrapper pattern) while the
        // replacement still applies to all cues.
        state.selected = Some(99);
        state.caption_search.query = "bye".to_string();
        state.replacement = "hi".to_string();
        assert_eq!(state.replace_all_matches(), 3);
        assert_eq!(state.selected, None);
        assert_eq!(state.cues[0].text, "hi hi");
        assert_eq!(state.cues[1].text, "say hi");

        // Blank query: complete no-op through the wrapper too.
        state.caption_search.query = "  ".to_string();
        assert_eq!(state.replace_all_matches(), 0);
        assert_eq!(state.cues[0].text, "hi hi");
        assert_eq!(state.cues[1].text, "say hi");
    }

    // -- change tracking (T1247): `changed` / take / has / mark_clean ---------

    #[test]
    fn changed_flag_default_and_from_model_seed_clean_take_and_mark_clean_clear() {
        // Both constructors start clean, field and accessor alike.
        assert!(!CaptionsPanelState::default().changed);
        assert!(!CaptionsPanelState::default().has_changed());
        let seeded = CaptionsPanelState::from_model(&[model_subtitle()]);
        assert!(!seeded.changed);
        assert!(!seeded.has_changed());
        assert!(!CaptionsPanelState::from_model(&[]).has_changed());

        // A real edit sets the flag; take_changed reports then clears
        // it, and a second take finds nothing.
        let mut state = CaptionsPanelState {
            cues: vec![cue(0.0, 2.0, "a"), cue(3.0, 5.0, "b")],
            selected: Some(0),
            ..CaptionsPanelState::default()
        };
        assert!(!state.has_changed());
        assert!(state.update_selected_text("a-edited"));
        assert!(state.changed);
        assert!(state.has_changed());
        assert!(state.take_changed(), "take returns the previous value");
        assert!(!state.has_changed());
        assert!(!state.take_changed(), "second take finds nothing to report");

        // mark_clean clears without reporting.
        assert!(state.update_selected_text("a-again"));
        assert!(state.has_changed());
        state.mark_clean();
        assert!(!state.has_changed());
        assert!(!state.take_changed());
    }

    #[test]
    fn changed_flag_noop_text_edit_and_missing_selection_do_not_set() {
        // Re-committing the same text is a valid edit (returns true)
        // but not an actual change, so the flag stays clean. The
        // render multiline edit uses the same snapshot-diff gate (the
        // egui widget itself needs a live Context to exercise, so the
        // differs check is the testable seam here).
        let mut state = CaptionsPanelState {
            cues: vec![cue(0.0, 2.0, "a")],
            selected: Some(0),
            ..CaptionsPanelState::default()
        };
        assert!(state.update_selected_text("a"));
        assert!(!state.has_changed(), "same-text re-commit must not dirty");
        assert_eq!(state.cues[0].text, "a");

        // No selection / out-of-bounds selection: false and clean.
        state.selected = None;
        assert!(!state.update_selected_text("b"));
        assert!(!state.has_changed());
        state.selected = Some(99);
        assert!(!state.update_selected_text("b"));
        assert!(!state.has_changed());
        assert_eq!(state.cues[0].text, "a", "failed edits never touch the cue");
    }

    #[test]
    fn changed_flag_add_delete_split_merge_set_only_on_success() {
        // Add always inserts a cue -> dirty; take clears it.
        let mut state = CaptionsPanelState {
            cues: vec![cue(10.0, 12.0, "later")],
            draft_text: "new".to_string(),
            ..CaptionsPanelState::default()
        };
        assert!(!state.has_changed());
        state.add_caption_at_playhead(0.0);
        assert!(state.has_changed());
        assert!(state.take_changed());

        // Delete with no selection is a clean no-op; a real delete
        // dirties.
        state.selected = None;
        assert!(state.delete_selected().is_none());
        assert!(!state.has_changed());
        state.selected = Some(0);
        assert!(state.delete_selected().is_some());
        assert!(state.has_changed());
        state.mark_clean();

        // Split: a playhead on the cue edge rejects and stays clean;
        // a strictly interior split dirties. Merge back dirties too,
        // and merging the resulting last cue (no next) stays clean.
        let mut state = CaptionsPanelState {
            cues: vec![CaptionCueView::new(
                0.0,
                4.0,
                "hello world",
                Some("Ada".to_string()),
            )],
            selected: Some(0),
            ..CaptionsPanelState::default()
        };
        assert!(!state.split_selected_at_playhead(0.0));
        assert!(!state.has_changed());
        assert!(state.split_selected_at_playhead(2.0));
        assert!(state.has_changed());
        assert!(state.take_changed());

        assert!(state.merge_selected_with_next());
        assert!(state.has_changed());
        state.mark_clean();
        assert!(!state.merge_selected_with_next(), "only cue has no next");
        assert!(!state.has_changed());
        state.selected = None;
        assert!(!state.split_selected_at_playhead(1.0));
        assert!(!state.has_changed());
    }

    #[test]
    fn changed_flag_shift_nudge_trim_replace_sort_set_only_on_actual_change() {
        let mut state = CaptionsPanelState {
            cues: vec![cue(1.0, 3.0, "a"), cue(5.0, 7.0, "b")],
            selected: Some(0),
            ..CaptionsPanelState::default()
        };
        // Shift wrappers: zero/invalid deltas stay clean, a real move
        // dirties.
        assert!(!state.shift_selected(0.0));
        assert!(!state.has_changed());
        assert!(state.shift_selected(1.0));
        assert!(state.has_changed());
        state.mark_clean();
        assert_eq!(state.shift_cues(0.0), 0);
        assert!(!state.has_changed());
        assert_eq!(state.shift_cues(1.0), 2);
        assert!(state.has_changed());
        state.mark_clean();

        // Nudge: a min-duration rejection stays clean; a real edge
        // move dirties. Cues are now "a" (3.0, 5.0), "b" (6.0, 8.0).
        assert!(!state.nudge_selected_edge(CueEdge::Start, 10.0));
        assert!(!state.has_changed());
        assert!(state.nudge_selected_edge(CueEdge::End, 1.0));
        assert!(state.has_changed());
        state.mark_clean();

        // Selection-only moves never dirty.
        assert_eq!(state.click_cue(1), Some(6.0));
        assert!(!state.has_changed());

        // Trim: a range covering every cue unchanged stays clean, an
        // invalid range stays clean, but a clamp-only trim (removed
        // == 0, cue times changed) dirties.
        assert_eq!(state.trim_cues_to_range(0.0, 100.0), 0);
        assert!(!state.has_changed());
        assert_eq!(state.trim_cues_to_range(5.0, 5.0), 0);
        assert!(!state.has_changed());
        assert_eq!(state.trim_cues_to_range(4.0, 100.0), 0);
        assert!(state.has_changed(), "clamped start is an actual change");
        state.mark_clean();

        // Sort: already-sorted is clean; actually reordering dirties,
        // and re-sorting the sorted list stays clean.
        state.sort_cues();
        assert!(!state.has_changed());
        let mut unsorted = CaptionsPanelState {
            cues: vec![cue(5.0, 7.0, "b"), cue(0.0, 2.0, "a")],
            selected: Some(0),
            ..CaptionsPanelState::default()
        };
        unsorted.sort_cues();
        assert!(unsorted.has_changed());
        unsorted.mark_clean();
        unsorted.sort_cues();
        assert!(!unsorted.has_changed());

        // Replace-all: replacing text with itself replaces matches but
        // changes nothing, so it stays clean; a different replacement
        // dirties, and a no-match replace stays clean.
        let mut state = CaptionsPanelState {
            cues: vec![cue(0.0, 1.0, "hello hello"), cue(2.0, 3.0, "nothing")],
            selected: Some(0),
            caption_search: search_opts("hello", false, false),
            replacement: "hello".to_string(),
            ..CaptionsPanelState::default()
        };
        assert_eq!(state.replace_all_matches(), 2);
        assert!(!state.has_changed(), "identical replacement is a no-op");
        state.replacement = "bye".to_string();
        assert_eq!(state.replace_all_matches(), 2);
        assert!(state.has_changed());
        state.mark_clean();
        state.caption_search.query = "zzz".to_string();
        assert_eq!(state.replace_all_matches(), 0);
        assert!(!state.has_changed());
    }

    // -- caption QC: web `checkCaptions` parity ----------------------------

    fn qc_kinds(cues: &[CaptionCueView]) -> Vec<CaptionQcKind> {
        run_caption_qc(cues).iter().map(|issue| issue.kind).collect()
    }

    #[test]
    fn caption_qc_constants_and_kind_codes_match_web_defaults() {
        // `DEFAULT_CAPTION_QC` verbatim (`caption-qc.ts:66-75`).
        assert_eq!(CAPTION_QC_FRAME_RATE, 25.0);
        assert_eq!(CAPTION_QC_MAX_CPS, 17.0);
        assert_eq!(CAPTION_QC_MAX_WPM, 180.0);
        assert_eq!(CAPTION_QC_MAX_LINES, 2);
        assert_eq!(CAPTION_QC_MAX_CHARS_PER_LINE, 42);
        assert_eq!(CAPTION_QC_MIN_DURATION_SEC, 5.0 / 6.0);
        assert_eq!(CAPTION_QC_MAX_DURATION_SEC, 7.0);
        assert_eq!(CAPTION_QC_MIN_GAP_FRAMES, 2.0);
        assert_eq!(CAPTION_QC_MAX_LISTED_ISSUES, 20);
        // Web's nine `CaptionQcCode`s, in web's declaration order.
        let codes: Vec<&str> = [
            CaptionQcKind::EmptyText,
            CaptionQcKind::TooFastReading,
            CaptionQcKind::TooFastWords,
            CaptionQcKind::TooManyLines,
            CaptionQcKind::TooLongText,
            CaptionQcKind::VeryShortDuration,
            CaptionQcKind::VeryLongDuration,
            CaptionQcKind::GapTooShort,
            CaptionQcKind::OverlappingCues,
        ]
        .iter()
        .map(|&kind| kind.code())
        .collect();
        assert_eq!(
            codes,
            [
                "empty",
                "cps",
                "wpm",
                "max-lines",
                "max-chars",
                "min-duration",
                "max-duration",
                "gap",
                "overlap"
            ]
        );
    }

    #[test]
    fn caption_qc_empty_cues_clean_cues_and_summary_strings() {
        assert_eq!(run_caption_qc(&[]), vec![]);
        assert_eq!(qc_summary(&[]), "No issues");

        // Web's well-formed fixture (`caption-qc.test.ts:16-21`).
        let clean = vec![
            cue(1.0, 3.5, "A calm sentence."),
            cue(4.0, 6.5, "Another one here."),
        ];
        assert_eq!(run_caption_qc(&clean), vec![]);
        assert_eq!(qc_summary(&run_caption_qc(&clean)), "No issues");

        // Exact summary templates: always plural "issues", even for 1.
        let one = vec![CaptionQcIssue {
            cue_index: 0,
            kind: CaptionQcKind::EmptyText,
            message: "Cue 1 has no text.".to_string(),
        }];
        assert_eq!(qc_summary(&one), "1 caption issues");
        let mut three = one.clone();
        three.extend(one.iter().cloned());
        three.extend(one.iter().cloned());
        assert_eq!(qc_summary(&three), "3 caption issues");
    }

    #[test]
    fn caption_qc_empty_text_is_only_issue_and_markup_is_ignored() {
        let issues = run_caption_qc(&[cue(1.0, 3.0, "  \n ")]);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].cue_index, 0);
        assert_eq!(issues[0].kind, CaptionQcKind::EmptyText);
        assert_eq!(issues[0].message, "Cue 1 has no text.");

        // `visibleRows` parity: tags and `{\...}` blocks stripped,
        // rows trimmed, blank rows dropped (`caption-qc.test.ts:66`).
        assert_eq!(
            caption_qc_visible_rows("<i>a</i>\n{\\an8}b"),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(
            caption_qc_visible_rows("a\n\n b \r\nc"),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
        // Markup does not count toward cps (`caption-qc.test.ts:67`):
        // 30 visible chars over 2s is 15cps, under the 17 limit.
        let marked = format!("<i>{}</i>", "x".repeat(30));
        assert_eq!(qc_kinds(&[cue(1.0, 3.0, &marked)]), vec![]);

        // Web early-return quirk: an empty cue never updates the
        // latest-end tracking, so the following cue sees no gap or
        // overlap from it (`caption-qc.ts:120-123` returns first).
        let cues = vec![cue(0.0, 10.0, ""), cue(11.0, 13.0, "ok")];
        assert_eq!(qc_kinds(&cues), vec![CaptionQcKind::EmptyText]);
    }

    #[test]
    fn cue_word_count_and_cues_total_words() {
        // Plain text: whitespace runs across the cue.
        assert_eq!(cue_word_count(&cue(0.0, 1.0, "hello world")), 2);
        assert_eq!(cue_word_count(&cue(0.0, 1.0, "one")), 1);
        assert_eq!(cue_word_count(&cue(0.0, 1.0, "")), 0);
        assert_eq!(cue_word_count(&cue(0.0, 1.0, "  \n\t  ")), 0);
        // Runs of whitespace (incl. newlines) split words, never
        // produce empty ones; all visible rows contribute.
        assert_eq!(cue_word_count(&cue(0.0, 1.0, "a  b\nc\r\nd")), 4);
        // Markup tags are not words: counting goes through
        // `caption_qc_visible_rows`, as the QC WPM check does.
        assert_eq!(cue_word_count(&cue(0.0, 1.0, "<b>hello world</b>")), 2);
        assert_eq!(
            cue_word_count(&cue(0.0, 1.0, "<i>hello</i> {\\an8}world\nagain")),
            3
        );
        assert_eq!(cue_word_count(&cue(0.0, 1.0, "<b></b>")), 0);
        // Speaker is never counted, matching QC.
        let spoken = CaptionCueView::new(0.0, 1.0, "hello", Some("Ada Lovelace".to_string()));
        assert_eq!(cue_word_count(&spoken), 1);

        // Total is the sum over cues; empty slice is 0.
        assert_eq!(cues_total_words(&[]), 0);
        assert_eq!(cues_total_words(&[cue(0.0, 1.0, "hello world")]), 2);
        let cues = vec![
            cue(0.0, 1.0, "<b>hello world</b>"),
            cue(1.0, 2.0, ""),
            cue(2.0, 3.0, "one\ntwo three"),
        ];
        assert_eq!(cues_total_words(&cues), 5);
    }

    #[test]
    fn caption_qc_cps_threshold_boundary_and_message() {
        // 36 chars / 2s = 18cps > 17 (web warning fixture, minus the
        // severity the native struct does not carry).
        let fast = [cue(0.0, 2.0, &"x".repeat(36))];
        let issues = run_caption_qc(&fast);
        assert_eq!(qc_kinds(&fast), vec![CaptionQcKind::TooFastReading]);
        assert_eq!(
            issues[0].message,
            "Cue 1 reads at 18 characters/second (limit 17)."
        );
        // Exactly at the limit (34 / 2s = 17cps) is not flagged.
        assert_eq!(qc_kinds(&[cue(0.0, 2.0, &"x".repeat(34))]), vec![]);
    }

    #[test]
    fn caption_qc_wpm_threshold_boundary_and_message() {
        // 7 words / 2s = 210wpm > 180, at only 6.5cps.
        let fast = [cue(0.0, 2.0, "a b c d e f g")];
        let issues = run_caption_qc(&fast);
        assert_eq!(qc_kinds(&fast), vec![CaptionQcKind::TooFastWords]);
        assert_eq!(
            issues[0].message,
            "Cue 1 reads at 210 words/minute (limit 180)."
        );
        // Exactly 180wpm (6 words / 2s) is not flagged.
        assert_eq!(qc_kinds(&[cue(0.0, 2.0, "a b c d e f")]), vec![]);
    }

    #[test]
    fn caption_qc_max_lines_and_chars_boundaries() {
        // Long durations below also trip max-duration (8s > 7s); assert
        // on the specific kind, as web's test does with `toContain`.
        let issues = run_caption_qc(&[cue(1.0, 9.0, "one\ntwo\nthree")]);
        assert!(issues
            .iter()
            .any(|i| i.kind == CaptionQcKind::TooManyLines));
        assert_eq!(
            issues
                .iter()
                .find(|i| i.kind == CaptionQcKind::TooManyLines)
                .expect("max-lines issue")
                .message,
            "Cue 1 has 3 rows (limit 2)."
        );
        // Exactly 2 rows is fine.
        assert_eq!(qc_kinds(&[cue(1.0, 4.0, "one\ntwo")]), vec![]);

        let issues = run_caption_qc(&[cue(1.0, 9.0, &"x".repeat(43))]);
        assert_eq!(
            issues
                .iter()
                .find(|i| i.kind == CaptionQcKind::TooLongText)
                .expect("max-chars issue")
                .message,
            "Cue 1 has a row of 43 characters (limit 42)."
        );
        // Exactly 42 chars in a row is fine (`caption-qc.test.ts:43`).
        assert!(!qc_kinds(&[cue(1.0, 9.0, &"x".repeat(42))])
            .contains(&CaptionQcKind::TooLongText));
    }

    #[test]
    fn caption_qc_duration_boundaries() {
        let issues = run_caption_qc(&[cue(1.0, 1.5, "ok")]);
        assert_eq!(qc_kinds(&[cue(1.0, 1.5, "ok")]), vec![CaptionQcKind::VeryShortDuration]);
        assert_eq!(
            issues[0].message,
            "Cue 1 is on screen for 0.5s (minimum 0.83s)."
        );
        // Exactly 5/6s is not flagged; just under it is.
        assert!(!qc_kinds(&[cue(1.0, 1.0 + 5.0 / 6.0, "ok")])
            .contains(&CaptionQcKind::VeryShortDuration));
        assert!(qc_kinds(&[cue(1.0, 1.0 + 5.0 / 6.0 - 0.01, "ok")])
            .contains(&CaptionQcKind::VeryShortDuration));

        let issues = run_caption_qc(&[cue(1.0, 9.0, "ok")]);
        assert_eq!(qc_kinds(&[cue(1.0, 9.0, "ok")]), vec![CaptionQcKind::VeryLongDuration]);
        assert_eq!(
            issues[0].message,
            "Cue 1 is on screen for 8s (maximum 7s)."
        );
        // Exactly 7s is not flagged; just over it is.
        assert_eq!(qc_kinds(&[cue(1.0, 8.0, "ok")]), vec![]);
        assert!(qc_kinds(&[cue(1.0, 8.01, "ok")]).contains(&CaptionQcKind::VeryLongDuration));
    }

    #[test]
    fn caption_qc_gap_and_overlap_boundaries() {
        // 1 frame (0.04s at 25fps) and touching (0 frames) are both
        // under the 2-frame minimum; exactly 2 frames is fine
        // (`caption-qc.test.ts:52-62`).
        let near = vec![cue(1.0, 3.0, "one"), cue(3.0 + 1.0 / 25.0, 5.0, "two")];
        let issues = run_caption_qc(&near);
        assert_eq!(qc_kinds(&near), vec![CaptionQcKind::GapTooShort]);
        assert_eq!(
            issues[0].message,
            "Only 1 frame(s) between cue 1 and cue 2 (minimum 2)."
        );

        let touching = vec![cue(1.0, 3.0, "one"), cue(3.0, 5.0, "two")];
        let issues = run_caption_qc(&touching);
        assert_eq!(qc_kinds(&touching), vec![CaptionQcKind::GapTooShort]);
        assert_eq!(
            issues[0].message,
            "Only 0 frame(s) between cue 1 and cue 2 (minimum 2)."
        );

        let ok = vec![cue(1.0, 3.0, "one"), cue(3.0 + 2.0 / 25.0, 5.0, "two")];
        assert_eq!(qc_kinds(&ok), vec![]);

        let over = vec![cue(1.0, 3.0, "one"), cue(2.5, 5.0, "two")];
        let issues = run_caption_qc(&over);
        assert_eq!(qc_kinds(&over), vec![CaptionQcKind::OverlappingCues]);
        assert_eq!(issues[0].cue_index, 1);
        assert_eq!(issues[0].message, "Cue 2 starts 0.5s before cue 1 ends.");

        // Overlap is measured against the *latest* earlier end, not
        // the immediate predecessor: cue 3 still overlaps the long
        // cue 1 (web `caption-qc.ts:111`).
        let long = vec![
            cue(0.0, 10.0, "one"),
            cue(1.0, 2.0, "two"),
            cue(5.0, 6.0, "three"),
        ];
        let binding = run_caption_qc(&long);
        let overlaps: Vec<&str> = binding
            .iter()
            .filter(|i| i.kind == CaptionQcKind::OverlappingCues)
            .map(|i| i.message.as_str())
            .collect();
        assert_eq!(
            overlaps,
            [
                "Cue 2 starts 9s before cue 1 ends.",
                "Cue 3 starts 5s before cue 1 ends."
            ]
        );
    }

    #[test]
    fn caption_qc_inverted_and_zero_durations_surface_as_too_short() {
        // No inverted-time kind exists on web (or here): a negative or
        // zero duration is simply under the 5/6s minimum, and cps/wpm
        // are skipped by web's `duration > 0` guard.
        let inverted = run_caption_qc(&[cue(3.0, 2.0, "ok")]);
        assert_eq!(
            inverted.iter().map(|i| i.kind).collect::<Vec<_>>(),
            vec![CaptionQcKind::VeryShortDuration]
        );
        assert_eq!(
            inverted[0].message,
            "Cue 1 is on screen for -1s (minimum 0.83s)."
        );
        assert_eq!(
            qc_kinds(&[cue(2.0, 2.0, "ok")]),
            vec![CaptionQcKind::VeryShortDuration]
        );
    }

    #[test]
    fn caption_qc_sorts_by_time_but_keeps_input_cue_index() {
        // Input is deliberately reverse-chronological. Processing (and
        // the 1-based numbers in messages) follow time order, issues
        // come back sorted by cue time, but `cue_index` stays the
        // 0-based index into this input slice.
        let cues = vec![cue(10.0, 10.5, "late"), cue(4.0, 4.5, "early")];
        let issues = run_caption_qc(&cues);
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].cue_index, 1);
        assert_eq!(
            issues[0].message,
            "Cue 1 is on screen for 0.5s (minimum 0.83s)."
        );
        assert_eq!(issues[1].cue_index, 0);
        assert_eq!(
            issues[1].message,
            "Cue 2 is on screen for 0.5s (minimum 0.83s)."
        );
        // Pure: the input order is untouched.
        assert_eq!(cues[0].start_sec, 10.0);
        assert_eq!(cues[1].start_sec, 4.0);
        // Display lines resolve the timecode through the input index.
        let lines = caption_qc_display_lines(&cues, &issues);
        assert_eq!(
            lines[0],
            format!("{} {}", cues[1].timecode_range(), issues[0].message)
        );
    }

    #[test]
    fn caption_qc_display_lines_cap_at_twenty() {
        let cues: Vec<CaptionCueView> = (0..25)
            .map(|i| cue(i as f64 * 2.0, i as f64 * 2.0 + 0.5, "ok"))
            .collect();
        let issues = run_caption_qc(&cues);
        assert_eq!(issues.len(), 25);
        assert_eq!(qc_summary(&issues), "25 caption issues");
        let lines = caption_qc_display_lines(&cues, &issues);
        assert_eq!(lines.len(), CAPTION_QC_MAX_LISTED_ISSUES);
        assert!(lines[0].starts_with(&cues[0].timecode_range()));
    }

    // -- translation application -------------------------------------------

    #[test]
    fn apply_translations_replaces_text_preserving_times_and_speaker() {
        let cues = vec![
            CaptionCueView::new(1.0, 2.5, "Hello", Some("Ada".to_string())),
            CaptionCueView::new(3.0, 4.0, "World", None),
        ];
        let translations = vec!["Bonjour".to_string(), "  Monde  ".to_string()];
        let applied = apply_translations(&cues, &translations).expect("valid translations");
        assert_eq!(applied.len(), 2);
        // Verbatim replacement (no trimming); times/speaker preserved.
        assert_eq!(applied[0].text, "Bonjour");
        assert_eq!(applied[1].text, "  Monde  ");
        assert_eq!(applied[0].start_sec, 1.0);
        assert_eq!(applied[0].end_sec, 2.5);
        assert_eq!(applied[0].speaker, Some("Ada".to_string()));
        assert_eq!(applied[1].start_sec, 3.0);
        assert_eq!(applied[1].end_sec, 4.0);
        assert_eq!(applied[1].speaker, None);
        // Pure: the input slice is untouched.
        assert_eq!(cues[0].text, "Hello");
        assert_eq!(cues[1].text, "World");
    }

    #[test]
    fn apply_translations_roundtrips_current_texts_and_empty() {
        let cues = vec![
            cue(0.0, 1.0, "Hello"),
            CaptionCueView::new(1.0, 2.0, "World", Some("Ada".to_string())),
        ];
        let translations: Vec<String> = cues.iter().map(|cue| cue.text.clone()).collect();
        assert_eq!(apply_translations(&cues, &translations), Ok(cues.clone()));
        assert_eq!(apply_translations(&[], &[]), Ok(vec![]));
    }

    #[test]
    fn apply_translations_length_mismatch_exact_error() {
        let cues = vec![cue(0.0, 1.0, "one"), cue(1.0, 2.0, "two")];
        assert_eq!(
            apply_translations(&cues, &["only".to_string()]),
            Err("translations len 1 != cues len 2".to_string())
        );
        assert_eq!(
            apply_translations(
                &cues,
                &["a".to_string(), "b".to_string(), "c".to_string()]
            ),
            Err("translations len 3 != cues len 2".to_string())
        );
        assert_eq!(
            apply_translations(&[], &["extra".to_string()]),
            Err("translations len 1 != cues len 0".to_string())
        );
    }

    #[test]
    fn apply_translations_blank_exact_error_no_silent_keep() {
        let cues = vec![
            cue(0.0, 1.0, "one"),
            cue(1.0, 2.0, "two"),
            cue(2.0, 3.0, "three"),
        ];
        assert_eq!(
            apply_translations(
                &cues,
                &["uno".to_string(), "".to_string(), "tres".to_string()]
            ),
            Err("blank translation at index 1".to_string())
        );
        // Whitespace-only counts as blank; the first blank wins.
        assert_eq!(
            apply_translations(
                &cues,
                &[" \t\n".to_string(), "".to_string(), "tres".to_string()]
            ),
            Err("blank translation at index 0".to_string())
        );
        // Length is checked before blankness.
        assert_eq!(
            apply_translations(&cues, &["".to_string()]),
            Err("translations len 1 != cues len 3".to_string())
        );
    }

    #[test]
    fn translated_cues_with_fallback_matches_strict_when_complete() {
        let cues = vec![
            CaptionCueView::new(0.0, 1.0, "Hello", Some("Ada".to_string())),
            cue(1.0, 2.0, "World"),
        ];
        let translations = vec!["Bonjour".to_string(), "Monde".to_string()];
        assert_eq!(
            translated_cues_with_fallback(&cues, &translations),
            apply_translations(&cues, &translations).expect("valid translations")
        );
        // Identity translations round-trip to the original cues.
        let identity: Vec<String> = cues.iter().map(|cue| cue.text.clone()).collect();
        assert_eq!(translated_cues_with_fallback(&cues, &identity), cues);
    }

    #[test]
    fn translated_cues_with_fallback_per_index_on_mismatch_and_blank() {
        let cues = vec![
            CaptionCueView::new(0.0, 1.0, "one", Some("Ada".to_string())),
            cue(1.0, 2.0, "two"),
            cue(2.0, 3.0, "three"),
        ];
        // Blank at 0 keeps the original, valid at 1 replaces, and the
        // missing translation at 2 (short slice) keeps the original.
        let applied =
            translated_cues_with_fallback(&cues, &["  ".to_string(), "dos".to_string()]);
        assert_eq!(applied.len(), 3);
        assert_eq!(applied[0].text, "one");
        assert_eq!(applied[1].text, "dos");
        assert_eq!(applied[2].text, "three");
        assert_eq!(applied[0].start_sec, 0.0);
        assert_eq!(applied[0].end_sec, 1.0);
        assert_eq!(applied[0].speaker, Some("Ada".to_string()));
        assert_eq!(applied[1].start_sec, 1.0);
        assert_eq!(applied[2].end_sec, 3.0);
        // Extra translations beyond the cue count are ignored.
        let extra = translated_cues_with_fallback(
            &cues,
            &[
                "uno".to_string(),
                "dos".to_string(),
                "tres".to_string(),
                "cuatro".to_string(),
            ],
        );
        assert_eq!(extra.len(), 3);
        assert_eq!(
            extra.iter().map(|cue| cue.text.as_str()).collect::<Vec<_>>(),
            vec!["uno", "dos", "tres"]
        );
        // No translations at all is a plain clone; input untouched.
        assert_eq!(translated_cues_with_fallback(&cues, &[]), cues);
        assert_eq!(cues[1].text, "two");
    }

    #[test]
    fn translation_languages_match_web_list_and_default() {
        // Web `TRANSLATION_LANGUAGES` (`CaptionTranslateSection.tsx:10-12`):
        // exactly these 22 codes, in this order.
        assert_eq!(TRANSLATION_LANGUAGES.len(), 22);
        let codes: Vec<&str> = TRANSLATION_LANGUAGES.iter().map(|(code, _)| *code).collect();
        assert_eq!(
            codes,
            vec![
                "en", "es", "fr", "de", "it", "pt", "nl", "sv", "pl", "tr", "ru", "uk", "ar",
                "hi", "bn", "id", "vi", "th", "ja", "ko", "zh", "zh-Hant",
            ]
        );
        // Labels are web `languageName(code)` (English `Intl.DisplayNames`).
        assert_eq!(TRANSLATION_LANGUAGES[0], ("en", "English"));
        assert_eq!(TRANSLATION_LANGUAGES[1], ("es", "Spanish"));
        assert!(TRANSLATION_LANGUAGES.contains(&("bn", "Bangla")));
        assert!(TRANSLATION_LANGUAGES.contains(&("zh", "Chinese")));
        assert_eq!(
            *TRANSLATION_LANGUAGES.last().expect("22 languages"),
            ("zh-Hant", "Traditional Chinese")
        );
        // Web panel default target (`CaptionTranslateSection.tsx:25`).
        assert_eq!(DEFAULT_TRANSLATION_LANGUAGE, "es");
        assert!(TRANSLATION_LANGUAGES
            .iter()
            .any(|(code, _)| *code == DEFAULT_TRANSLATION_LANGUAGE));
    }

    #[test]
    fn build_translation_prompt_mirrors_web_wording_and_json() {
        // Web test (`caption-translate.test.ts:120-124`): the cues are in
        // the user message as a JSON array, next to the target language.
        // Web formats a named target as "Spanish (es)" (line 155); this
        // port takes that formatted string as `target` verbatim.
        let (system, user) = build_translation_prompt(&["Hi".to_string()], "Spanish (es)");
        assert_eq!(
            system,
            "You translate video captions. Translate each caption faithfully and concisely into the target language, keeping line breaks, speaker names, music notes and sound cues in brackets. Reply with ONLY a JSON array of strings, one per input caption, in the same order and with exactly the same length. No commentary, no code fences."
        );
        assert_eq!(
            user,
            "Source language: auto-detect\nTarget language: Spanish (es)\n\n[\"Hi\"]"
        );
        assert!(user.contains("Spanish (es)"));
        assert!(user.contains("[\"Hi\"]"));
        // Bare-code target (web's code-only branch) and JSON escaping of
        // an embedded line break, like `JSON.stringify` (web line 162).
        let (_, user) =
            build_translation_prompt(&["a\nb".to_string(), "c".to_string()], "es");
        assert_eq!(
            user,
            "Source language: auto-detect\nTarget language: es\n\n[\"a\\nb\",\"c\"]"
        );
        // No texts still yields the header plus an empty JSON array.
        let (_, user) = build_translation_prompt(&[], DEFAULT_TRANSLATION_LANGUAGE);
        assert_eq!(
            user,
            "Source language: auto-detect\nTarget language: es\n\n[]"
        );
    }

    #[test]
    fn parse_translation_reply_plain_fenced_and_preamble() {
        let pair = vec!["a".to_string(), "b".to_string()];
        // Plain array.
        assert_eq!(parse_translation_reply("[\"a\", \"b\"]", 2), Ok(pair.clone()));
        // Fenced array (web test `caption-translate.test.ts:112`), with and
        // without the `json` tag, and with an upper-case tag (web `i` flag,
        // `caption-translate.ts:168`).
        assert_eq!(
            parse_translation_reply("```json\n[\"a\",\"b\"]\n```", 2),
            Ok(pair.clone())
        );
        assert_eq!(parse_translation_reply("```\n[\"a\",\"b\"]\n```", 2), Ok(pair));
        assert_eq!(
            parse_translation_reply("```JSON\n[\"a\"]\n```", 1),
            Ok(vec!["a".to_string()])
        );
        // Preamble before the array (web test line 113), with the JSON
        // `\n` escape inside a string decoded to a real line break.
        assert_eq!(
            parse_translation_reply("Sure: [\"a\\nb\"]", 1),
            Ok(vec!["a\nb".to_string()])
        );
        // Surrounding whitespace is trimmed first (web line 167).
        assert_eq!(
            parse_translation_reply("  [\"a\"]  \n", 1),
            Ok(vec!["a".to_string()])
        );
    }

    #[test]
    fn parse_translation_reply_errors_mirror_web_messages() {
        // No brackets to slice (web line 172; web test line 117).
        assert_eq!(
            parse_translation_reply("nope", 1),
            Err("The model did not return a translation.".to_string())
        );
        assert_eq!(
            parse_translation_reply("][", 1),
            Err("The model did not return a translation.".to_string())
        );
        // Non-string entries (web lines 179-181; web test line 118): the
        // could-not-be-read error, checked before length (so `[1]` with
        // the wrong expected count is still this error, not a mismatch).
        let unreadable = Err("The model's translation could not be read.".to_string());
        assert_eq!(parse_translation_reply("[1]", 1), unreadable);
        assert_eq!(parse_translation_reply("[\"a\", 2]", 2), unreadable);
        assert_eq!(parse_translation_reply("[1]", 2), unreadable);
        assert_eq!(parse_translation_reply("[null]", 1), unreadable);
        // Malformed JSON inside the brackets (web lines 174-178).
        assert_eq!(parse_translation_reply("[\"a\",]", 1), unreadable);
        // Strict length mismatch (web lines 182-184; web test line 116):
        // exact message, web's "1 lines" grammar verbatim.
        assert_eq!(
            parse_translation_reply("[\"a\"]", 2),
            Err("The model returned 1 lines for 2 captions.".to_string())
        );
        assert_eq!(
            parse_translation_reply("[\"a\",\"b\",\"c\"]", 2),
            Err("The model returned 3 lines for 2 captions.".to_string())
        );
    }

    #[test]
    fn parse_translation_reply_empty_expected_zero() {
        // Web behaviour (lines 182-185): `[]` has length 0, so an expected
        // count of 0 is an `Ok` empty vec — plain and fenced alike.
        assert_eq!(parse_translation_reply("[]", 0), Ok(vec![]));
        assert_eq!(parse_translation_reply("```json\n[]\n```", 0), Ok(vec![]));
        // …but 0-for-1 is a strict length mismatch, and no-brackets stays
        // the no-translation error even at expected 0.
        assert_eq!(
            parse_translation_reply("[]", 1),
            Err("The model returned 0 lines for 1 captions.".to_string())
        );
        assert_eq!(
            parse_translation_reply("nope", 0),
            Err("The model did not return a translation.".to_string())
        );
    }

    #[test]
    fn parse_translation_reply_strict_then_fallback_guards_blanks_only() {
        // T2324 pipeline: strict parse first (length mismatch is an Err
        // and never reaches the fallback), then
        // `translated_cues_with_fallback` guards blank entries only — a
        // blank string is a valid parse result but keeps the source text.
        let cues = vec![cue(0.0, 1.0, "Hello"), cue(1.0, 2.0, "World")];
        let parsed = parse_translation_reply("[\"\", \"Mundo\"]", 2)
            .expect("blank string is still a string of the right length");
        let applied = translated_cues_with_fallback(&cues, &parsed);
        assert_eq!(applied[0].text, "Hello");
        assert_eq!(applied[1].text, "Mundo");
        assert_eq!(
            parse_translation_reply("[\"Hola\"]", 2),
            Err("The model returned 1 lines for 2 captions.".to_string())
        );
    }
}
