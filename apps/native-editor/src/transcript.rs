//! Transcript panel (T561): a read-only, word-level view over the caption
//! cues (`model::Subtitle`), with search filtering/highlighting,
//! click-a-word-or-cue-header-to-seek, and pure SRT/WebVTT string builders.
//!
//! Honest scope: this module is **state-only**. No speech recognition
//! (Whisper or otherwise) runs here and no audio is decoded — word timings
//! are whatever `model::Subtitle::words` already carries (written by
//! whoever transcribed/imported the project). When a subtitle has no
//! `words`, the view synthesizes evenly-spaced word timings from the cue
//! text and flags the cue with `has_word_timing: false`, so synthetic
//! timings are never mistaken for measured ones.
//!
//! The view model is [`TranscriptCueView`] / [`TranscriptWordView`],
//! projected field-for-field from [`model::Subtitle`] /
//! [`model::SubtitleWord`] (`text`, `start_time`, `end_time`, plus the
//! cue's `id`, `speaker`, `language`). The view is read-only: nothing here
//! writes back to the model. `SubtitleWord::extra` is dropped (it is not
//! displayed).
//!
//! Search semantics (query is trimmed + lower-cased before matching):
//! - empty query = no filter: every cue is visible, nothing is highlighted;
//! - a cue matches when the query is a substring of its text, of any of its
//!   word texts, or of its speaker name (case-insensitive);
//! - the panel shows only matching cues while a query is active and
//!   highlights matching words (plus the cue header) inside them.
//! [`matching_cue_count`] counts the visible set (all cues for an empty
//! query); [`highlighted_cue_count`] counts only cues highlighted by a
//! non-empty query, so the two differ exactly for the empty query.
//!
//! Wire-up (integrator owns transport/file IO): hold a
//! [`TranscriptPanelState`] seeded via [`TranscriptPanelState::from_model`]
//! and call [`render_transcript_panel`] each frame; it returns
//! `Some(start_sec)` when a word or a cue header was clicked (a word
//! click seeks to the word's start, a header click to the cue's start),
//! for the caller to apply to the playhead. Export builders are pure
//! string functions — saving the
//! returned string to a `.srt`/`.vtt` file is the caller's job:
//!
//! ```ignore
//! egui::SidePanel::right("transcript_panel").show(ctx, |ui| {
//!     if let Some(seek_sec) = transcript::render_transcript_panel(ui, &mut self.transcript) {
//!         self.transport.playhead_sec = seek_sec;
//!     }
//! });
//! let srt = self.transcript.build_srt(); // pure; save via project_io if wanted
//! ```
//!
//! Export formatting mirrors the TypeScript `exportSrt`/`exportVtt` in
//! `packages/core/src/captions/caption-formats.ts`: cues are selected when
//! their (sanitized) end is after their start and their text is non-blank,
//! sorted by start then end, numbered from 1, blank lines inside a cue
//! collapse to single newlines, SRT timestamps use a comma before the
//! milliseconds, VTT starts with a `WEBVTT` header and wraps the speaker in
//! a `<v Speaker>` voice tag (text escaped, `-->` neutralized). Deliberate
//! narrowing vs the TS exporter: cue settings and styles are not carried by
//! this view, so VTT cues emit timing + text (+ voice tag) only.

use std::cmp::Ordering;

use egui::Ui;

use crate::model;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Same sanitize rule as `captions.rs` / `preview.rs`: non-finite or
/// negative times become `0.0`.
fn sanitize_sec(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

/// Normalize a search query for matching: trim surrounding whitespace and
/// lower-case (Unicode-aware). An empty result means "no filter". Pure.
pub fn normalize_search_query(query: &str) -> String {
    query.trim().to_lowercase()
}

/// Does `haystack` contain the (already normalized) non-empty query,
/// case-insensitively? Internal helper; empty query never matches.
fn text_matches_normalized(haystack: &str, normalized_query: &str) -> bool {
    !normalized_query.is_empty() && haystack.to_lowercase().contains(normalized_query)
}

/// Split `sec` into `(hours, minutes, seconds, milliseconds)` from the
/// total millisecond count, rounded to the nearest millisecond so carries
/// (e.g. 59.9999s -> 60.000s) land in the next unit. Non-finite/negative
/// input sanitizes to zero. Pure.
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
/// mirrors `formatSrtTime` in `caption-formats.ts`.
pub fn format_srt_timestamp(sec: f64) -> String {
    let (h, m, s, ms) = split_timestamp(sec);
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

/// WebVTT timestamp `HH:MM:SS.mmm` for `sec` (hours always present, as in
/// `formatVttTime` in `caption-formats.ts`). Pure.
pub fn format_vtt_timestamp(sec: f64) -> String {
    let (h, m, s, ms) = split_timestamp(sec);
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

/// Cue payload cleanup shared by both exporters: drop blank (whitespace-
/// only) lines, so a paragraph break inside a cue cannot terminate the
/// SRT/VTT block early. Pure.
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

/// Sanitize a speaker name for export (T1): trim surrounding whitespace
/// and replace every `\r`/`\n` with a space, mirroring the WebVTT-path
/// sanitization in `captions.rs` (plus the trim the SRT prefix needs, so
/// padding is not emitted raw). Returns `None` when nothing but
/// whitespace remains, so callers fall back to plain cue text. Pure.
fn sanitized_speaker_name(speaker: &str) -> Option<String> {
    let cleaned = speaker.trim().replace('\r', " ").replace('\n', " ");
    if cleaned.trim().is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

// ---------------------------------------------------------------------------
// Word-level view
// ---------------------------------------------------------------------------

/// One transcript word: the panel's projection of
/// [`model::SubtitleWord`] (`text`, `start_time`, `end_time`). The model's
/// `extra` map is not carried.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TranscriptWordView {
    pub text: String,
    pub start_sec: f64,
    pub end_sec: f64,
}

impl TranscriptWordView {
    /// Faithful constructor: fields are stored as given (no sanitizing), so
    /// a view built from a model value converts back unchanged.
    pub fn new(text: impl Into<String>, start_sec: f64, end_sec: f64) -> Self {
        Self {
            text: text.into(),
            start_sec,
            end_sec,
        }
    }

    /// View from a persistence-model word (copies the three display fields).
    pub fn from_model(word: &model::SubtitleWord) -> Self {
        Self {
            text: word.text.clone(),
            start_sec: word.start_time,
            end_sec: word.end_time,
        }
    }

    /// Word duration in seconds (`end_sec - start_sec`; stored values, no
    /// sanitizing).
    pub fn duration_sec(&self) -> f64 {
        self.end_sec - self.start_sec
    }

    /// Playhead position a click on this word seeks to: its (sanitized)
    /// start time. Pure.
    pub fn seek_target(&self) -> f64 {
        word_seek_target(self)
    }

    /// Whether this word matches `query` (trimmed, case-insensitive
    /// substring). An empty/whitespace query never matches — highlighting
    /// is off. Pure.
    pub fn matches(&self, query: &str) -> bool {
        word_matches(self, query)
    }
}

impl From<&model::SubtitleWord> for TranscriptWordView {
    fn from(word: &model::SubtitleWord) -> Self {
        Self::from_model(word)
    }
}

/// Playhead position a click on `word` seeks to: its (sanitized) start
/// time. Pure.
pub fn word_seek_target(word: &TranscriptWordView) -> f64 {
    sanitize_sec(word.start_sec)
}

/// Whether `word` matches `query` (trimmed, case-insensitive substring;
/// empty query never matches). Pure.
pub fn word_matches(word: &TranscriptWordView, query: &str) -> bool {
    text_matches_normalized(&word.text, &normalize_search_query(query))
}

/// Evenly-spaced synthetic words for a cue whose model subtitle carries no
/// word timings: `text` split on whitespace, the cue's (sanitized) span
/// divided equally between the tokens. A degenerate span (end <= start, or
/// non-finite) yields zero-duration words at the sanitized cue start.
/// Pure; callers must flag the result as synthetic (see
/// [`TranscriptCueView::has_word_timing`]).
fn synthetic_words(text: &str, start_sec: f64, end_sec: f64) -> Vec<TranscriptWordView> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    let start = sanitize_sec(start_sec);
    let end = sanitize_sec(end_sec);
    let span = if end > start { end - start } else { 0.0 };
    let count = tokens.len() as f64;
    tokens
        .iter()
        .enumerate()
        .map(|(index, token)| {
            let index = index as f64;
            TranscriptWordView {
                text: (*token).to_string(),
                start_sec: start + span * index / count,
                end_sec: start + span * (index + 1.0) / count,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Cue view
// ---------------------------------------------------------------------------

/// One caption cue as shown by the transcript panel: the display fields of
/// [`model::Subtitle`] plus its word-level timings (real when the model
/// carried `words`, synthetic otherwise — see [`Self::has_word_timing`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TranscriptCueView {
    pub id: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub text: String,
    pub speaker: Option<String>,
    /// BCP-47 language of the cue text, when the model carried one.
    pub language: Option<String>,
    pub words: Vec<TranscriptWordView>,
    /// `true` when `words` are the model's measured `SubtitleWord` timings;
    /// `false` when they were synthesized from `text` (evenly spaced) or
    /// when the cue has no words at all.
    pub has_word_timing: bool,
}

impl TranscriptCueView {
    /// Faithful constructor: cue fields are stored as given (no
    /// sanitizing), `language` starts as `None`, and `has_word_timing` is
    /// derived as `!words.is_empty()`. For model-faithful construction
    /// (including the synthetic-word fallback) use
    /// [`Self::from_model`].
    pub fn new(
        id: impl Into<String>,
        start_sec: f64,
        end_sec: f64,
        text: impl Into<String>,
        speaker: Option<String>,
        words: Vec<TranscriptWordView>,
    ) -> Self {
        let has_word_timing = !words.is_empty();
        Self {
            id: id.into(),
            start_sec,
            end_sec,
            text: text.into(),
            speaker,
            language: None,
            words,
            has_word_timing,
        }
    }

    /// View from a persistence-model subtitle. Words come from
    /// `subtitle.words` when present and non-empty (`has_word_timing:
    /// true`); otherwise they are synthesized from `text` (see the
    /// `synthetic_words` helper, `has_word_timing: false`). All other display
    /// fields are copied as stored.
    pub fn from_model(subtitle: &model::Subtitle) -> Self {
        let (words, has_word_timing) = match &subtitle.words {
            Some(words) if !words.is_empty() => (
                words.iter().map(TranscriptWordView::from_model).collect(),
                true,
            ),
            _ => (
                synthetic_words(&subtitle.text, subtitle.start_time, subtitle.end_time),
                false,
            ),
        };
        Self {
            id: subtitle.id.clone(),
            start_sec: subtitle.start_time,
            end_sec: subtitle.end_time,
            text: subtitle.text.clone(),
            speaker: subtitle.speaker.clone(),
            language: subtitle.language.clone(),
            words,
            has_word_timing,
        }
    }

    /// Cue duration in seconds (`end_sec - start_sec`; stored values).
    pub fn duration_sec(&self) -> f64 {
        self.end_sec - self.start_sec
    }

    /// Playhead position a click on this cue's header seeks to: its
    /// (sanitized) start time. Pure. The panel renders the header as a
    /// clickable label wired to this target (see
    /// [`TranscriptPanelState::click_cue`]).
    pub fn seek_target(&self) -> f64 {
        sanitize_sec(self.start_sec)
    }

    /// `"mm:ss.s – mm:ss.s"` label for the cue's time range, using
    /// `preview::format_timecode`.
    pub fn timecode_range(&self) -> String {
        timecode_range(self)
    }

    /// Whether this cue matches `query`: an empty/whitespace query matches
    /// every cue (no filter); otherwise the query must be a substring of
    /// the cue text, of some word's text, or of the speaker name
    /// (case-insensitive). Pure.
    pub fn matches_search(&self, query: &str) -> bool {
        cue_matches_search(self, query)
    }

    /// Whether this cue is highlighted by `query`: the query is non-empty
    /// (after trimming) and the cue matches it. Pure.
    pub fn is_highlighted(&self, query: &str) -> bool {
        cue_is_highlighted(self, query)
    }

    /// Indices of this cue's words that match `query` (empty for an
    /// empty query). Pure.
    pub fn matching_word_indices(&self, query: &str) -> Vec<usize> {
        let normalized = normalize_search_query(query);
        self.words
            .iter()
            .enumerate()
            .filter(|(_, word)| text_matches_normalized(&word.text, &normalized))
            .map(|(index, _)| index)
            .collect()
    }

    /// Number of this cue's words that match `query` (0 for an empty
    /// query). Pure.
    pub fn word_match_count(&self, query: &str) -> usize {
        self.matching_word_indices(query).len()
    }
}

impl From<&model::Subtitle> for TranscriptCueView {
    fn from(subtitle: &model::Subtitle) -> Self {
        Self::from_model(subtitle)
    }
}

impl From<model::Subtitle> for TranscriptCueView {
    fn from(subtitle: model::Subtitle) -> Self {
        Self::from_model(&subtitle)
    }
}

/// Views for a slice of persistence-model subtitles, in slice order. Pure.
pub fn views_from_model(subtitles: &[model::Subtitle]) -> Vec<TranscriptCueView> {
    subtitles.iter().map(TranscriptCueView::from_model).collect()
}

/// `"mm:ss.s – mm:ss.s"` label for `cue`'s time range. Pure.
pub fn timecode_range(cue: &TranscriptCueView) -> String {
    format!(
        "{} – {}",
        crate::preview::format_timecode(cue.start_sec),
        crate::preview::format_timecode(cue.end_sec)
    )
}

/// Sort cues by `start_sec` ascending (stable for equal starts; non-finite
/// starts compare equal and keep their relative order).
pub fn sort_cues(cues: &mut [TranscriptCueView]) {
    cues.sort_by(|a, b| {
        a.start_sec
            .partial_cmp(&b.start_sec)
            .unwrap_or(Ordering::Equal)
    });
}

// ---------------------------------------------------------------------------
// Search: matching / highlighting (pure)
// ---------------------------------------------------------------------------

/// Whether `cue` matches `query` (see [`TranscriptCueView::matches_search`]).
/// Pure.
pub fn cue_matches_search(cue: &TranscriptCueView, query: &str) -> bool {
    let normalized = normalize_search_query(query);
    if normalized.is_empty() {
        return true;
    }
    text_matches_normalized(&cue.text, &normalized)
        || cue
            .words
            .iter()
            .any(|word| text_matches_normalized(&word.text, &normalized))
        || cue
            .speaker
            .as_deref()
            .is_some_and(|speaker| text_matches_normalized(speaker, &normalized))
}

/// Whether `cue` is highlighted by `query`: non-empty query and a match.
/// Pure.
pub fn cue_is_highlighted(cue: &TranscriptCueView, query: &str) -> bool {
    !normalize_search_query(query).is_empty() && cue_matches_search(cue, query)
}

/// Indices of the cues matching `query`, in slice order. An empty query
/// matches every cue, so this returns `0..cues.len()`. Pure.
pub fn matching_cue_indices(cues: &[TranscriptCueView], query: &str) -> Vec<usize> {
    cues.iter()
        .enumerate()
        .filter(|(_, cue)| cue_matches_search(cue, query))
        .map(|(index, _)| index)
        .collect()
}

/// Number of cues matching `query` — the visible count. For an empty query
/// this is `cues.len()` (no filter). Pure.
pub fn matching_cue_count(cues: &[TranscriptCueView], query: &str) -> usize {
    matching_cue_indices(cues, query).len()
}

/// Number of cues highlighted by `query` — the matching count for a
/// non-empty query, `0` for an empty one. Pure.
pub fn highlighted_cue_count(cues: &[TranscriptCueView], query: &str) -> usize {
    cues.iter()
        .filter(|cue| cue_is_highlighted(cue, query))
        .count()
}

/// Total number of words matching `query` across all cues (0 for an empty
/// query). A cue that matches only via its speaker contributes 0. Pure.
pub fn matching_word_count(cues: &[TranscriptCueView], query: &str) -> usize {
    cues.iter().map(|cue| cue.word_match_count(query)).sum()
}

// ---------------------------------------------------------------------------
// Export: pure SRT / WebVTT string builders
// ---------------------------------------------------------------------------

/// Cues eligible for export, sorted by (sanitized) start then end:
/// non-blank text and sanitized end strictly after sanitized start.
/// Mirrors `select()` in `caption-formats.ts`. Pure.
fn selectable_cues(cues: &[TranscriptCueView]) -> Vec<&TranscriptCueView> {
    let mut selected: Vec<&TranscriptCueView> = cues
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
/// blank line, with a trailing newline after the last block. Returns an
/// empty string when no cue is selectable. Pure; writes no files.
pub fn build_srt(cues: &[TranscriptCueView]) -> String {
    build_srt_with_speakers(cues, false)
}

/// [`build_srt`] with optional `Speaker: ` prefixes on cue bodies (SRT has
/// no standard speaker field; mirrors the TS `includeSpeakers` option).
/// The speaker name is sanitized first (trimmed; `\r`/`\n` replaced with
/// spaces — see `sanitized_speaker_name`), so a newline in a speaker name
/// stays on the prefix's single line and cannot terminate the SRT block;
/// a speaker that is blank after sanitizing gets no prefix. Pure.
pub fn build_srt_with_speakers(cues: &[TranscriptCueView], include_speakers: bool) -> String {
    let blocks: Vec<String> = selectable_cues(cues)
        .iter()
        .enumerate()
        .map(|(index, cue)| {
            let body = collapse_blank_lines(&cue.text);
            let body = match (
                include_speakers,
                cue.speaker.as_deref().and_then(sanitized_speaker_name),
            ) {
                (true, Some(speaker)) => format!("{speaker}: {body}"),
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

/// Build an SRT document directly from persistence-model subtitles. Pure.
pub fn build_srt_from_model(subtitles: &[model::Subtitle]) -> String {
    build_srt(&views_from_model(subtitles))
}

/// Build a WebVTT document from `cues`: a `WEBVTT` header line, a blank
/// line, then cues numbered from 1 as
/// `<n>\nHH:MM:SS.mmm --> HH:MM:SS.mmm\n<payload>`, blocks separated by a
/// blank line, with a trailing newline after the last block. A cue with a
/// speaker wraps its (escaped, `-->`-neutralized) payload in a
/// `<v Speaker>` voice tag. With no selectable cues the result is exactly
/// the header (`"WEBVTT\n\n"`). Pure; writes no files.
pub fn build_vtt(cues: &[TranscriptCueView]) -> String {
    let blocks: Vec<String> = selectable_cues(cues)
        .iter()
        .enumerate()
        .map(|(index, cue)| {
            let body = collapse_blank_lines(&cue.text).replace("-->", "->");
            let body = escape_vtt_text(&body);
            let payload = match cue.speaker.as_deref().and_then(sanitized_speaker_name) {
                Some(name) => {
                    let name = escape_vtt_text(&name);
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

/// Build a WebVTT document directly from persistence-model subtitles. Pure.
pub fn build_vtt_from_model(subtitles: &[model::Subtitle]) -> String {
    build_vtt(&views_from_model(subtitles))
}

// ---------------------------------------------------------------------------
// Panel state
// ---------------------------------------------------------------------------

/// State for the transcript panel: the cue views, the raw search text, and
/// the last clicked word as `(cue_index, word_index)` into `cues`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TranscriptPanelState {
    pub cues: Vec<TranscriptCueView>,
    /// Raw search field text (normalization happens on use, see
    /// [`normalize_search_query`]).
    pub search_text: String,
    /// The word most recently clicked, if any. Kept across searches; the
    /// panel highlights it whenever its cue is visible.
    pub selected_word: Option<(usize, usize)>,
}

impl TranscriptPanelState {
    /// Panel state seeded from persistence-model subtitles, sorted by cue
    /// start.
    pub fn from_model(subtitles: &[model::Subtitle]) -> Self {
        let mut cues = views_from_model(subtitles);
        sort_cues(&mut cues);
        Self {
            cues,
            search_text: String::new(),
            selected_word: None,
        }
    }

    /// Panel state from already-built cue views, sorted by cue start.
    pub fn new(mut cues: Vec<TranscriptCueView>) -> Self {
        sort_cues(&mut cues);
        Self {
            cues,
            search_text: String::new(),
            selected_word: None,
        }
    }

    /// Whether the search field is empty (no filter active).
    pub fn is_search_empty(&self) -> bool {
        normalize_search_query(&self.search_text).is_empty()
    }

    /// Replace the search text (raw; matching normalizes on use).
    pub fn set_search_text(&mut self, text: impl Into<String>) {
        self.search_text = text.into();
    }

    /// Clear the search field (all cues visible again, nothing highlighted).
    pub fn clear_search(&mut self) {
        self.search_text.clear();
    }

    /// Indices of the cues visible under the current search: all cues for
    /// an empty search, otherwise the matching ones.
    pub fn visible_cue_indices(&self) -> Vec<usize> {
        matching_cue_indices(&self.cues, &self.search_text)
    }

    /// Number of visible cues under the current search (all cues when the
    /// search is empty).
    pub fn matching_cue_count(&self) -> usize {
        self.visible_cue_indices().len()
    }

    /// Number of cues highlighted by the current search (0 when empty).
    pub fn highlighted_cue_count(&self) -> usize {
        highlighted_cue_count(&self.cues, &self.search_text)
    }

    /// Total number of words matching the current search (0 when empty).
    pub fn matching_word_count(&self) -> usize {
        matching_word_count(&self.cues, &self.search_text)
    }

    /// The selected word view, if a word was clicked and its indices are
    /// still in bounds.
    pub fn selected_word_view(&self) -> Option<&TranscriptWordView> {
        let (cue_index, word_index) = self.selected_word?;
        self.cues.get(cue_index)?.words.get(word_index)
    }

    /// Seek target for the word at `(cue_index, word_index)` without
    /// changing the selection; `None` when out of bounds.
    pub fn seek_target_for_word(&self, cue_index: usize, word_index: usize) -> Option<f64> {
        self.cues
            .get(cue_index)
            .and_then(|cue| cue.words.get(word_index))
            .map(word_seek_target)
    }

    /// Click the word at `(cue_index, word_index)`: selects it and returns
    /// its seek target (the caller applies it to the playhead). An
    /// out-of-bounds click clears the selection and returns `None`.
    /// Pure state update.
    pub fn click_word(&mut self, cue_index: usize, word_index: usize) -> Option<f64> {
        match self.seek_target_for_word(cue_index, word_index) {
            Some(target) => {
                self.selected_word = Some((cue_index, word_index));
                Some(target)
            }
            None => {
                self.selected_word = None;
                None
            }
        }
    }

    /// Seek target for the cue at `cue_index` without changing any
    /// selection; `None` when out of bounds. This is the position a
    /// click on the cue's header seeks to (see
    /// [`TranscriptCueView::seek_target`]).
    pub fn seek_target_for_cue(&self, cue_index: usize) -> Option<f64> {
        self.cues.get(cue_index).map(TranscriptCueView::seek_target)
    }

    /// Click the header of the cue at `cue_index`: returns its seek
    /// target (the cue's sanitized start; the caller applies it to the
    /// playhead). Unlike [`Self::click_word`] this does not change
    /// `selected_word` — that field tracks the most recently clicked
    /// *word* only — and an out-of-bounds click returns `None` leaving
    /// the selection unchanged. Pure state update.
    pub fn click_cue(&mut self, cue_index: usize) -> Option<f64> {
        self.seek_target_for_cue(cue_index)
    }

    /// SRT document for the state's cues (all of them; the search filter
    /// does not affect export). See [`build_srt`].
    pub fn build_srt(&self) -> String {
        build_srt(&self.cues)
    }

    /// WebVTT document for the state's cues (all of them; the search
    /// filter does not affect export). See [`build_vtt`].
    pub fn build_vtt(&self) -> String {
        build_vtt(&self.cues)
    }

    /// Render the panel into `ui`; see [`render_transcript_panel`].
    pub fn ui(&mut self, ui: &mut Ui) -> Option<f64> {
        render_transcript_panel(ui, self)
    }
}

// ---------------------------------------------------------------------------
// Panel rendering
// ---------------------------------------------------------------------------

/// Render the transcript panel: a search field with a matching-cue count,
/// then a scrollable list of cues (timecode range + speaker header, words
/// below as clickable labels). While the search is non-empty only matching
/// cues are shown, matching words and cue headers are highlighted, and the
/// count reads "M of N cues match". Clicking a word selects it and returns
/// its start time in seconds for the caller to seek to; clicking a cue
/// header returns the cue's (sanitized) start time (see
/// [`TranscriptCueView::seek_target`] / [`TranscriptPanelState::click_cue`])
/// without changing the word selection. Returns `None` when neither a
/// word nor a cue header was clicked this frame.
pub fn render_transcript_panel(
    ui: &mut Ui,
    state: &mut TranscriptPanelState,
) -> Option<f64> {
    let mut pending_click: Option<(usize, usize)> = None;
    let mut pending_header_click: Option<usize> = None;

    ui.heading("Transcript");

    ui.horizontal(|ui| {
        ui.label("Search:");
        ui.add(
            egui::TextEdit::singleline(&mut state.search_text).hint_text("Filter transcript"),
        );
        if !state.is_search_empty() && ui.button("Clear").clicked() {
            state.clear_search();
        }
    });

    if state.is_search_empty() {
        ui.label(format!("{} cues", state.cues.len()));
    } else {
        ui.label(format!(
            "{} of {} cues match",
            state.highlighted_cue_count(),
            state.cues.len()
        ));
    }

    let query = normalize_search_query(&state.search_text);
    let visible = state.visible_cue_indices();

    egui::ScrollArea::vertical()
        .max_height(220.0)
        .show(ui, |ui| {
            if state.cues.is_empty() {
                ui.label("No transcript yet");
                return;
            }
            if visible.is_empty() {
                ui.label("No cues match the search");
                return;
            }
            for cue_index in &visible {
                let cue = &state.cues[*cue_index];
                let header = match cue
                    .speaker
                    .as_deref()
                    .filter(|speaker| !speaker.trim().is_empty())
                {
                    Some(speaker) => format!("{}  {speaker}", cue.timecode_range()),
                    None => cue.timecode_range(),
                };
                let header_response = if cue_is_highlighted(cue, &query) {
                    ui.selectable_label(false, egui::RichText::new(header).strong())
                } else {
                    ui.selectable_label(false, header)
                };
                if header_response.clicked()
                    && pending_click.is_none()
                    && pending_header_click.is_none()
                {
                    pending_header_click = Some(*cue_index);
                }
                if cue.words.is_empty() {
                    ui.label("<empty>");
                    continue;
                }
                ui.horizontal_wrapped(|ui| {
                    for (word_index, word) in cue.words.iter().enumerate() {
                        let highlighted = word.matches(&query)
                            || state.selected_word == Some((*cue_index, word_index));
                        if ui
                            .selectable_label(highlighted, word.text.as_str())
                            .clicked()
                            && pending_click.is_none()
                        {
                            pending_click = Some((*cue_index, word_index));
                        }
                    }
                });
            }
        });

    if let Some((cue_index, word_index)) = pending_click {
        state.click_word(cue_index, word_index)
    } else if let Some(cue_index) = pending_header_click {
        state.click_cue(cue_index)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap as Map;

    fn view_word(text: &str, start_sec: f64, end_sec: f64) -> TranscriptWordView {
        TranscriptWordView::new(text, start_sec, end_sec)
    }

    fn model_word(text: &str, start_time: f64, end_time: f64) -> model::SubtitleWord {
        model::SubtitleWord {
            text: text.to_string(),
            start_time,
            end_time,
            extra: Map::new(),
        }
    }

    fn model_subtitle(
        id: &str,
        start_time: f64,
        end_time: f64,
        text: &str,
        speaker: Option<&str>,
        words: Option<Vec<model::SubtitleWord>>,
    ) -> model::Subtitle {
        model::Subtitle {
            id: id.to_string(),
            text: text.to_string(),
            start_time,
            end_time,
            style: None,
            words,
            animation_style: None,
            speaker: speaker.map(str::to_string),
            speaker_base: None,
            language: Some("en".to_string()),
            caption_track_id: None,
            hidden: None,
            cue_settings: None,
            extra: Map::new(),
        }
    }

    fn search_fixture() -> Vec<TranscriptCueView> {
        vec![
            TranscriptCueView::new(
                "c1",
                0.0,
                2.0,
                "Hello World",
                Some("Ada".to_string()),
                vec![view_word("Hello", 0.0, 1.0), view_word("World", 1.0, 2.0)],
            ),
            TranscriptCueView::new(
                "c2",
                2.0,
                4.0,
                "goodbye world",
                None,
                vec![view_word("goodbye", 2.0, 3.0), view_word("world", 3.0, 4.0)],
            ),
            TranscriptCueView::new(
                "c3",
                4.0,
                6.0,
                "nothing here",
                Some("Bob".to_string()),
                vec![view_word("nothing", 4.0, 5.0), view_word("here", 5.0, 6.0)],
            ),
        ]
    }

    // -- word-level view from the model -------------------------------------

    #[test]
    fn word_view_reads_model_word_fields_exactly() {
        let word = model_word("hello", 1.25, 1.75);
        let view = TranscriptWordView::from_model(&word);
        assert_eq!(view.text, "hello");
        assert_eq!(view.start_sec, 1.25);
        assert_eq!(view.end_sec, 1.75);
        assert_eq!(view.duration_sec(), 0.5);
        assert_eq!(TranscriptWordView::from(&word), view);
    }

    #[test]
    fn cue_view_uses_model_words_when_present() {
        let subtitle = model_subtitle(
            "sub-1",
            1.0,
            5.0,
            "Hello brave world",
            Some("Ada"),
            Some(vec![
                model_word("Hello", 1.0, 2.0),
                model_word("brave", 2.0, 3.5),
                model_word("world", 3.5, 5.0),
            ]),
        );
        let cue = TranscriptCueView::from_model(&subtitle);
        assert_eq!(cue.id, "sub-1");
        assert_eq!(cue.start_sec, 1.0);
        assert_eq!(cue.end_sec, 5.0);
        assert_eq!(cue.text, "Hello brave world");
        assert_eq!(cue.speaker, Some("Ada".to_string()));
        assert_eq!(cue.language, Some("en".to_string()));
        assert!(cue.has_word_timing);
        assert_eq!(
            cue.words,
            vec![
                view_word("Hello", 1.0, 2.0),
                view_word("brave", 2.0, 3.5),
                view_word("world", 3.5, 5.0),
            ]
        );
        assert_eq!(TranscriptCueView::from(&subtitle), cue);
    }

    #[test]
    fn cue_view_synthesizes_evenly_spaced_words_without_model_words() {
        // words: None -> synthetic, flagged as not measured.
        let subtitle = model_subtitle("sub-2", 1.0, 5.0, "one two three four", None, None);
        let cue = TranscriptCueView::from_model(&subtitle);
        assert!(!cue.has_word_timing);
        assert_eq!(
            cue.words,
            vec![
                view_word("one", 1.0, 2.0),
                view_word("two", 2.0, 3.0),
                view_word("three", 3.0, 4.0),
                view_word("four", 4.0, 5.0),
            ]
        );

        // An empty words vec is treated the same as absent.
        let empty = model_subtitle("sub-3", 0.0, 2.0, "just two", None, Some(vec![]));
        let cue = TranscriptCueView::from_model(&empty);
        assert!(!cue.has_word_timing);
        assert_eq!(cue.words.len(), 2);
        assert_eq!(cue.words[0], view_word("just", 0.0, 1.0));
        assert_eq!(cue.words[1], view_word("two", 1.0, 2.0));
    }

    #[test]
    fn cue_view_synthetic_words_handle_degenerate_spans() {
        // Zero-length cue: words collapse onto the cue start.
        let subtitle = model_subtitle("sub-4", 2.0, 2.0, "one two", None, None);
        let cue = TranscriptCueView::from_model(&subtitle);
        assert_eq!(cue.words, vec![view_word("one", 2.0, 2.0), view_word("two", 2.0, 2.0)]);

        // Blank text: no words at all.
        let blank = model_subtitle("sub-5", 0.0, 3.0, "   ", None, None);
        let cue = TranscriptCueView::from_model(&blank);
        assert!(cue.words.is_empty());
        assert!(!cue.has_word_timing);
    }

    // -- click word seeks -----------------------------------------------------

    #[test]
    fn click_word_seeks_to_word_start_and_selects_it() {
        let mut state = TranscriptPanelState::new(search_fixture());
        assert_eq!(state.click_word(0, 1), Some(1.0));
        assert_eq!(state.selected_word, Some((0, 1)));
        assert_eq!(
            state.selected_word_view(),
            Some(&view_word("World", 1.0, 2.0))
        );

        // Non-mutating lookup agrees and does not move the selection.
        assert_eq!(state.seek_target_for_word(1, 0), Some(2.0));
        assert_eq!(state.selected_word, Some((0, 1)));

        // Out of bounds on either axis: no seek, selection cleared.
        assert_eq!(state.click_word(0, 99), None);
        assert_eq!(state.selected_word, None);
        assert_eq!(state.click_word(99, 0), None);
        assert_eq!(state.seek_target_for_word(99, 0), None);
    }

    #[test]
    fn click_cue_header_seeks_to_cue_start_without_touching_word_selection() {
        // T2: the cue header is clickable and seeks to the cue start (the
        // target `TranscriptCueView::seek_target` documents); the render
        // path queues the header click into `click_cue`.
        let mut state = TranscriptPanelState::new(search_fixture());
        assert_eq!(state.click_word(0, 1), Some(1.0));

        // Non-mutating lookup agrees and does not move the word selection.
        assert_eq!(state.seek_target_for_cue(1), Some(2.0));
        assert_eq!(state.cues[1].seek_target(), 2.0);
        assert_eq!(state.selected_word, Some((0, 1)));

        // Header click seeks to the cue start; word selection untouched.
        assert_eq!(state.click_cue(2), Some(4.0));
        assert_eq!(state.selected_word, Some((0, 1)));

        // Out of bounds: no seek, selection unchanged.
        assert_eq!(state.click_cue(99), None);
        assert_eq!(state.seek_target_for_cue(99), None);
        assert_eq!(state.selected_word, Some((0, 1)));

        // Bad cue starts sanitize to zero, like word seek targets.
        let mut bad = TranscriptPanelState::new(vec![TranscriptCueView::new(
            "bad",
            -3.0,
            1.0,
            "x",
            None,
            vec![],
        )]);
        assert_eq!(bad.click_cue(0), Some(0.0));
    }

    #[test]
    fn word_seek_target_sanitizes_bad_starts() {
        assert_eq!(view_word("x", 2.5, 3.0).seek_target(), 2.5);
        assert_eq!(word_seek_target(&view_word("x", -3.0, 1.0)), 0.0);
        assert_eq!(word_seek_target(&view_word("x", f64::NAN, 1.0)), 0.0);
        assert_eq!(word_seek_target(&view_word("x", f64::INFINITY, 1.0)), 0.0);
    }

    // -- search filter / highlight counts -------------------------------------

    #[test]
    fn search_normalizes_and_matches_case_insensitively() {
        let cues = search_fixture();
        assert_eq!(normalize_search_query("  WoRLd\t"), "world");
        assert_eq!(matching_cue_indices(&cues, "  WORLD "), vec![0, 1]);
        assert_eq!(matching_cue_indices(&cues, "hello"), vec![0]);
        assert_eq!(matching_cue_indices(&cues, "zzz"), Vec::<usize>::new());
        // Speaker names are searchable at cue level.
        assert!(cue_matches_search(&cues[0], "ADA"));
        assert!(!cue_matches_search(&cues[2], "ada"));
        // Words are searchable even when the cue text differs.
        let edited = TranscriptCueView::new(
            "c9",
            0.0,
            1.0,
            "edited text",
            None,
            vec![view_word("original", 0.0, 1.0)],
        );
        assert!(edited.matches_search("ORIGINAL"));
    }

    #[test]
    fn search_empty_query_shows_all_and_highlights_none() {
        let cues = search_fixture();
        assert_eq!(matching_cue_indices(&cues, ""), vec![0, 1, 2]);
        assert_eq!(matching_cue_indices(&cues, "   "), vec![0, 1, 2]);
        assert_eq!(matching_cue_count(&cues, ""), 3);
        assert_eq!(highlighted_cue_count(&cues, ""), 0);
        assert_eq!(highlighted_cue_count(&cues, "  "), 0);
        assert_eq!(matching_word_count(&cues, ""), 0);
        assert!(!view_word("World", 1.0, 2.0).matches(""));
        assert!(!cues[0].is_highlighted(""));
    }

    #[test]
    fn search_counts_matching_cues_and_words() {
        let cues = search_fixture();
        assert_eq!(matching_cue_count(&cues, "world"), 2);
        assert_eq!(highlighted_cue_count(&cues, "world"), 2);
        assert_eq!(matching_word_count(&cues, "world"), 2);
        assert_eq!(cues[0].word_match_count("world"), 1);
        assert_eq!(cues[0].matching_word_indices("world"), vec![1]);
        // A speaker-only match highlights the cue but no words.
        assert_eq!(matching_cue_count(&cues, "ada"), 1);
        assert_eq!(highlighted_cue_count(&cues, "ada"), 1);
        assert_eq!(matching_word_count(&cues, "ada"), 0);
        assert!(cues[0].is_highlighted("ada"));
        assert!(!cues[1].is_highlighted("ada"));
    }

    #[test]
    fn state_search_counts_follow_search_text() {
        let mut state = TranscriptPanelState::new(search_fixture());
        assert!(state.is_search_empty());
        assert_eq!(state.visible_cue_indices(), vec![0, 1, 2]);
        assert_eq!(state.matching_cue_count(), 3);
        assert_eq!(state.highlighted_cue_count(), 0);

        state.set_search_text("WORLD");
        assert!(!state.is_search_empty());
        assert_eq!(state.visible_cue_indices(), vec![0, 1]);
        assert_eq!(state.matching_cue_count(), 2);
        assert_eq!(state.highlighted_cue_count(), 2);
        assert_eq!(state.matching_word_count(), 2);

        state.clear_search();
        assert!(state.is_search_empty());
        assert_eq!(state.matching_cue_count(), 3);
        assert_eq!(state.highlighted_cue_count(), 0);
    }

    #[test]
    fn state_from_model_converts_and_sorts() {
        let late = model_subtitle("sub-2", 20.0, 22.0, "later", None, None);
        let early = model_subtitle("sub-1", 1.0, 3.0, "early bird", Some("Ada"), None);
        let state = TranscriptPanelState::from_model(&[late, early]);
        assert_eq!(state.cues.len(), 2);
        assert_eq!(state.cues[0].id, "sub-1");
        assert_eq!(state.cues[0].words.len(), 2, "synthetic words for 'early bird'");
        assert!(!state.cues[0].has_word_timing);
        assert_eq!(state.cues[1].start_sec, 20.0);
        assert_eq!(state.selected_word, None);
    }

    // -- SRT / VTT timestamps ---------------------------------------------------

    #[test]
    fn srt_timestamp_formats_and_carries() {
        assert_eq!(format_srt_timestamp(0.0), "00:00:00,000");
        assert_eq!(format_srt_timestamp(1.5), "00:00:01,500");
        assert_eq!(format_srt_timestamp(65.25), "00:01:05,250");
        assert_eq!(format_srt_timestamp(3661.25), "01:01:01,250");
        // Rounding to the nearest millisecond carries into the next minute.
        assert_eq!(format_srt_timestamp(59.9999), "00:01:00,000");
        assert_eq!(format_srt_timestamp(3599.9999), "01:00:00,000");
        // Bad inputs sanitize to zero.
        assert_eq!(format_srt_timestamp(-2.0), "00:00:00,000");
        assert_eq!(format_srt_timestamp(f64::NAN), "00:00:00,000");
        assert_eq!(format_srt_timestamp(f64::INFINITY), "00:00:00,000");
    }

    #[test]
    fn vtt_timestamp_formats_with_dot_and_hours() {
        assert_eq!(format_vtt_timestamp(0.0), "00:00:00.000");
        assert_eq!(format_vtt_timestamp(65.5), "00:01:05.500");
        assert_eq!(format_vtt_timestamp(3661.25), "01:01:01.250");
        assert_eq!(format_vtt_timestamp(-1.0), "00:00:00.000");
    }

    // -- SRT builder --------------------------------------------------------------

    #[test]
    fn build_srt_sorts_numbers_and_formats_timestamps() {
        let cues = vec![
            TranscriptCueView::new("b", 2.0, 4.0, "Second", None, vec![]),
            TranscriptCueView::new("a", 0.5, 1.5, "First\n\npara", None, vec![]),
        ];
        assert_eq!(
            build_srt(&cues),
            "1\n00:00:00,500 --> 00:00:01,500\nFirst\npara\n\n\
             2\n00:00:02,000 --> 00:00:04,000\nSecond\n"
        );
    }

    #[test]
    fn build_srt_drops_unselectable_cues_and_handles_empty() {
        let cues = vec![
            TranscriptCueView::new("blank", 0.0, 1.0, "   ", None, vec![]),
            TranscriptCueView::new("backwards", 3.0, 3.0, "nope", None, vec![]),
            TranscriptCueView::new("ok", 1.0, 2.0, "kept", None, vec![]),
        ];
        assert_eq!(build_srt(&cues), "1\n00:00:01,000 --> 00:00:02,000\nkept\n");
        assert_eq!(build_srt(&[]), "");
        assert_eq!(build_srt(&cues[..2]), "");
    }

    #[test]
    fn build_srt_with_speakers_prefixes_only_when_asked() {
        let cues = vec![TranscriptCueView::new(
            "a",
            0.0,
            1.0,
            "hello",
            Some("Ada".to_string()),
            vec![],
        )];
        assert_eq!(build_srt(&cues), "1\n00:00:00,000 --> 00:00:01,000\nhello\n");
        assert_eq!(
            build_srt_with_speakers(&cues, true),
            "1\n00:00:00,000 --> 00:00:01,000\nAda: hello\n"
        );
        assert_eq!(
            build_srt_with_speakers(&cues, false),
            "1\n00:00:00,000 --> 00:00:01,000\nhello\n"
        );
    }

    #[test]
    fn build_srt_speaker_prefix_is_trimmed_and_single_line() {
        // T1: a newline (even a blank line) or padding in the speaker name
        // must not break the SRT block — `\r`/`\n` become spaces and the
        // name is trimmed, mirroring the WebVTT-path sanitization.
        let with_speaker = |speaker: &str| {
            vec![TranscriptCueView::new(
                "a",
                0.0,
                1.0,
                "hello",
                Some(speaker.to_string()),
                vec![],
            )]
        };
        let srt = build_srt_with_speakers(&with_speaker(" Ada\n\nBob "), true);
        assert_eq!(srt, "1\n00:00:00,000 --> 00:00:01,000\nAda  Bob: hello\n");
        assert!(!srt.contains("\n\n"), "blank line would end the SRT block: {srt:?}");
        assert_eq!(
            build_srt_with_speakers(&with_speaker("  Ada  "), true),
            "1\n00:00:00,000 --> 00:00:01,000\nAda: hello\n"
        );
        assert_eq!(
            build_srt_with_speakers(&with_speaker("Ada\rBob"), true),
            "1\n00:00:00,000 --> 00:00:01,000\nAda Bob: hello\n"
        );
        // Blank after sanitizing: no prefix at all.
        assert_eq!(
            build_srt_with_speakers(&with_speaker("\n\r\n "), true),
            "1\n00:00:00,000 --> 00:00:01,000\nhello\n"
        );
        // The shared sanitizer also trims/newline-flattens the VTT voice tag.
        assert_eq!(
            build_vtt(&with_speaker(" Ada\nBob ")),
            "WEBVTT\n\n1\n00:00:00.000 --> 00:00:01.000\n<v Ada Bob>hello</v>\n"
        );
    }

    // -- VTT builder --------------------------------------------------------------

    #[test]
    fn build_vtt_starts_with_webvtt_header() {
        let cues = vec![TranscriptCueView::new("a", 0.5, 1.5, "Hello", None, vec![])];
        let vtt = build_vtt(&cues);
        assert!(vtt.starts_with("WEBVTT\n\n"), "header missing: {vtt:?}");
        assert_eq!(vtt, "WEBVTT\n\n1\n00:00:00.500 --> 00:00:01.500\nHello\n");
        // No selectable cues: header only.
        assert_eq!(build_vtt(&[]), "WEBVTT\n\n");
    }

    #[test]
    fn build_vtt_escapes_text_and_wraps_speaker_voice_tag() {
        let cues = vec![TranscriptCueView::new(
            "a",
            0.0,
            2.0,
            "a <b> & c --> d",
            Some("Ada".to_string()),
            vec![],
        )];
        assert_eq!(
            build_vtt(&cues),
            "WEBVTT\n\n1\n00:00:00.000 --> 00:00:02.000\n\
             <v Ada>a &lt;b&gt; &amp; c -&gt; d</v>\n"
        );
        // No speaker: escaped text without a voice tag.
        let cues = vec![TranscriptCueView::new("a", 0.0, 1.0, "x < y", None, vec![])];
        assert_eq!(
            build_vtt(&cues),
            "WEBVTT\n\n1\n00:00:00.000 --> 00:00:01.000\nx &lt; y\n"
        );
    }

    #[test]
    fn build_vtt_collapses_blank_lines_and_sorts() {
        let cues = vec![
            TranscriptCueView::new("b", 3.0, 4.0, "second", None, vec![]),
            TranscriptCueView::new("a", 1.0, 2.0, "first\n\n\nblock", None, vec![]),
        ];
        assert_eq!(
            build_vtt(&cues),
            "WEBVTT\n\n1\n00:00:01.000 --> 00:00:02.000\nfirst\nblock\n\n\
             2\n00:00:03.000 --> 00:00:04.000\nsecond\n"
        );
    }

    // -- builders from the model + state ------------------------------------------

    #[test]
    fn builders_from_model_match_state_builders() {
        let subtitles = vec![
            model_subtitle("sub-2", 2.0, 4.0, "Second", Some("Bob"), None),
            model_subtitle("sub-1", 0.5, 1.5, "First", Some("Ada"), None),
        ];
        let state = TranscriptPanelState::from_model(&subtitles);
        assert_eq!(build_srt_from_model(&subtitles), state.build_srt());
        assert_eq!(build_vtt_from_model(&subtitles), state.build_vtt());
        assert_eq!(
            state.build_srt(),
            "1\n00:00:00,500 --> 00:00:01,500\nFirst\n\n\
             2\n00:00:02,000 --> 00:00:04,000\nSecond\n"
        );
        assert_eq!(
            state.build_vtt(),
            "WEBVTT\n\n1\n00:00:00.500 --> 00:00:01.500\n<v Ada>First</v>\n\n\
             2\n00:00:02.000 --> 00:00:04.000\n<v Bob>Second</v>\n"
        );
        // Export ignores the search filter.
        let mut state = state;
        state.set_search_text("nomatch");
        assert_eq!(state.matching_cue_count(), 0);
        assert!(state.build_srt().contains("First"));
        assert!(state.build_vtt().starts_with("WEBVTT\n\n"));
    }

    #[test]
    fn cue_timecode_range_uses_preview_format() {
        let cue = TranscriptCueView::new("a", 65.5, 68.0, "hi", None, vec![]);
        assert_eq!(cue.timecode_range(), "01:05.5 – 01:08.0");
        assert_eq!(timecode_range(&cue), cue.timecode_range());
        assert_eq!(cue.seek_target(), 65.5);
        assert_eq!(cue.duration_sec(), 2.5);
    }
}
