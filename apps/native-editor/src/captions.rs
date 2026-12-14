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
//! `preview::TransportState`. New caption cues span
//! [`DEFAULT_CUE_DURATION_SEC`] (**3.0s** — this module's caption-cue
//! default) from the playhead, with the end clamped to the next cue's
//! start so the new cue never overlaps it (see [`clamped_end_sec`]). This
//! 3.0s caption default is distinct from the text-clip/title default of
//! 5.0s (`crate::text_clip::DEFAULT_DURATION_SEC` in `text_clip.rs`).
//!
//! Pure export builders ([`build_srt`] / [`build_vtt`] / [`build_ass`])
//! render a cue slice as SRT (`HH:MM:SS,mmm`), WebVTT (`HH:MM:SS.mmm`), or
//! SubStation Alpha (`H:MM:SS.cc`, see [`ass_timecode`]) documents; saving
//! the returned string to a file is the caller's job.

use std::cmp::Ordering;
use std::collections::BTreeMap;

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

/// Font size in the default ASS style: fixed **48** at
/// [`ASS_PLAY_RES_X`]×[`ASS_PLAY_RES_Y`], for the scaling reason above.
pub const ASS_FONT_SIZE: u32 = 48;

/// Name of the single default style [`build_ass`] emits and references
/// from every `Dialogue:` line.
pub const ASS_DEFAULT_STYLE_NAME: &str = "Default";

/// `Outline` (border width, in PlayRes units) of the default ASS style.
pub const ASS_OUTLINE_WIDTH: u32 = 2;

/// `Alignment` of the default ASS style, in the numpad layout:
/// **2 = bottom-center**.
pub const ASS_ALIGNMENT: u32 = 2;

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

/// Build a SubStation Alpha (ASS) document from `cues`, with valid
/// `[Script Info]` / `[V4+ Styles]` / `[Events]` sections:
///
/// * `[Script Info]`: `Title: Captions`, `ScriptType: v4.00+`, and
///   `PlayResX`/`PlayResY` from [`ASS_PLAY_RES_X`]/[`ASS_PLAY_RES_Y`]
///   (1920x1080 — coordinates are authored at that resolution and
///   players scale them to the video).
/// * `[V4+ Styles]`: a single `Default` style — Arial at fixed
///   [`ASS_FONT_SIZE`] (48), primary colour `&H00FFFFFF` (opaque
///   white, in ASS `&HAABBGGRR` order), black outline/back colours,
///   [`ASS_OUTLINE_WIDTH`] (2), [`ASS_ALIGNMENT`] (2, bottom-center),
///   10-unit margins. There is deliberately no font-size parameter:
///   at the fixed PlayRes the size scales with the video in the player.
/// * `[Events]`: one `Dialogue:` line per selectable cue,
///   `Dialogue: 0,<start>,<end>,Default,,0,0,0,,<text>`, timestamps via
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
/// skipped, and the rest are sorted by start, then end. With no
/// selectable cues the result is the bare document (headers and an
/// empty `[Events]` section) with a trailing newline. Pure; writes no
/// files (the caller saves the returned UTF-8 string, e.g. as `.ass`).
pub fn build_ass(cues: &[CaptionCueView]) -> String {
    let mut out = String::new();
    out.push_str("[Script Info]\n");
    out.push_str("Title: Captions\n");
    out.push_str("ScriptType: v4.00+\n");
    out.push_str(&format!("PlayResX: {ASS_PLAY_RES_X}\n"));
    out.push_str(&format!("PlayResY: {ASS_PLAY_RES_Y}\n"));
    out.push_str("\n[V4+ Styles]\n");
    out.push_str(
        "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
         OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, \
         ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, \
         Alignment, MarginL, MarginR, MarginV, Encoding\n",
    );
    // Style fields, in Format order: Default, Arial, 48, opaque white
    // primary (&HAABBGGRR), yellow secondary, black outline/back,
    // no bold/italic/underline/strikeout, 100% scale, no spacing/angle,
    // border style 1 (outline + shadow), outline/shadow/alignment from
    // the constants above, 10-unit margins, encoding 1.
    out.push_str(&format!(
        "Style: {ASS_DEFAULT_STYLE_NAME},Arial,{ASS_FONT_SIZE},&H00FFFFFF,&H0000FFFF,\
         &H00000000,&H00000000,0,0,0,0,100,100,0,0,1,{ASS_OUTLINE_WIDTH},0,{ASS_ALIGNMENT},10,10,10,1\n",
    ));
    out.push_str("\n[Events]\n");
    out.push_str(
        "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
    );
    for cue in exportable_cues(cues) {
        let body = escape_ass_text(&cue.text);
        let body = match &cue.speaker {
            Some(speaker) if !speaker.trim().is_empty() => {
                format!("{}: {body}", sanitize_ass_speaker(speaker))
            }
            _ => body,
        };
        out.push_str(&format!(
            "Dialogue: 0,{},{},{ASS_DEFAULT_STYLE_NAME},,0,0,0,,{body}\n",
            ass_timecode(cue.start_sec),
            ass_timecode(cue.end_sec),
        ));
    }
    out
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
    /// Index into `cues` of the selected cue, if any. Mutating methods on
    /// this type keep it in bounds (it follows the cue across sorts and is
    /// clamped/cleared on delete), but because the fields are `pub` direct
    /// external mutation of `cues`/`selected` can leave it stale — accessors
    /// guard with `.get()`/bounds checks.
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
    /// via [`make_caption_at_playhead`]; the new cue becomes the selection
    /// and the draft is cleared. Returns the new cue. The selection tracks
    /// the inserted cue by its pre-sort index (not by value equality), so a
    /// duplicate of an existing cue selects the new copy, not the first
    /// equal one.
    pub fn add_caption_at_playhead(&mut self, playhead_sec: f64) -> CaptionCueView {
        let text = if self.draft_text.trim().is_empty() {
            DEFAULT_NEW_CUE_TEXT.to_string()
        } else {
            self.draft_text.clone()
        };
        let cue = make_caption_at_playhead(playhead_sec, text, &self.cues);
        self.cues.push(cue.clone());
        let inserted_idx = self.cues.len() - 1;
        let order = sorted_order(&self.cues);
        self.selected = order.iter().position(|&idx| idx == inserted_idx);
        apply_order(&mut self.cues, &order);
        self.draft_text.clear();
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
        let selected = self.selected.filter(|idx| *idx < self.cues.len());
        let order = sorted_order(&self.cues);
        self.selected = selected.and_then(|idx| order.iter().position(|&i| i == idx));
        apply_order(&mut self.cues, &order);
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
/// field plus "Delete cue". A final export row copies the current cue
/// list as SRT, WebVTT, or ASS ("Copy SRT" / "Copy VTT" / "Copy ASS")
/// to the clipboard via `ui.ctx().copy_text`.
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

    // Copy-to-clipboard export row (SRT/VTT/ASS): each button copies the
    // corresponding pure builder's output for the current cue list via
    // the egui context. Saving to a file remains the caller's job.
    ui.horizontal(|ui| {
        ui.label("Export:");
        if ui.button("Copy SRT").clicked() {
            ui.ctx().copy_text(build_srt(&state.cues));
        }
        if ui.button("Copy VTT").clicked() {
            ui.ctx().copy_text(build_vtt(&state.cues));
        }
        if ui.button("Copy ASS").clicked() {
            ui.ctx().copy_text(build_ass(&state.cues));
        }
    });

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
}
