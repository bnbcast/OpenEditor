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
//! Transcription backend seam (T688, wired to the real sidecar in
//! T1062): [`Transcriber`] is the object-safe trait a real Whisper
//! backend implements. The panel's Transcribe button is latch-only
//! (T1526, mirroring the T1485 app-side worker seam): on click it
//! calls [`TranscriptPanelState::begin_transcription`], setting
//! `transcribe_pending` and clearing stale status/error — it no
//! longer constructs a backend or synchronously attempts a
//! transcription with an empty WAV path. The app detects the latch
//! after the render (`transcript_window` in `app.rs` checks
//! `transcribe_pending && transcribe_rx.is_none()`), snapshots source
//! and Whisper settings, spawns the worker, and polls results back
//! into this state (`transcribe_error` / `transcribe_message` /
//! applied cues), so a missing model or missing `whisper-cli` binary
//! shows up as honest error text and no segments are ever fabricated.
//! [`NotWiredTranscriber`] and
//! [`TranscriptPanelState::attempt_transcription`] are retained as
//! pub API for other callers/tests (T1062): the placeholder always
//! fails with [`TranscribeError::NotWired`]. Pure mapping helpers
//! ([`segments_to_cues`] / [`apply_transcription`]) convert backend
//! segments into cue views; remaining real-backend work (model
//! acquisition and audio extraction to WAV) is documented on
//! [`Transcriber`].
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
//!   word texts, or of its speaker name (case-insensitive) — this legacy
//!   substring path ([`cue_matches_search`]) is kept unchanged for
//!   compatibility;
//! - the panel shows only matching cues while a query is active and
//!   highlights matching words (plus the cue header) inside them.
//!
//! Phrase-accurate word search ([`search_transcript_words`]) mirrors the
//! web token matcher (`searchTranscript` in
//! `packages/core/src/captions/transcript.ts`): tokens are normalized by
//! stripping every char that is not alphanumeric or `'`, Unicode-lower-cased,
//! then a multi-token query must equal a run of consecutive word tokens and
//! a lone token matches by substring — so `"quick brown"` matches
//! `"quick, brown"`. The panel's visible set is the union of the legacy
//! substring/speaker matches and the phrase matches. Deliberate narrowing
//! vs web: web searches a flat word list, so its phrases can span cue
//! boundaries; native matches are cue-anchored ([`TranscriptMatch`]), so a
//! phrase split across two cues never matches natively. Match cycling
//! (`next_match` / `prev_match`, wrap-around) is held in the panel
//! state's `match_cursor` field (the `current_match()` accessor
//! returns the match it points at), invalidated whenever the query or
//! cues change via the setters and [`apply_transcription`].
//!
//! Speaker filter prefix (T982): a search whose trimmed text starts
//! with `speaker:` (any casing) restricts matches to cues whose
//! sanitized speaker equals the given name case-insensitively —
//! `speaker:Ann honey` searches `honey` among Ann's cues only, and
//! `speaker:Ann` alone lists all of Ann's cues (no word matches to
//! cycle through). [`parse_speaker_query`] splits such a query into
//! the filter and the text query; see it for the quoted form
//! (`speaker:"Ada Lovelace" honey`) and edge cases. Without the
//! prefix, search behaviour is unchanged (legacy substring /
//! speaker-name search plus phrase search).
//!
//! Optional fuzzy search (T1302, FUZZY-SEARCH-DESIGN.md T1118): when the
//! panel's `Fuzzy` toggle is on (default off), phrase search also accepts
//! normalized tokens within a small char-Levenshtein distance of the query
//! (budget in [`fuzzy_token_budget`]: <=1 edit for query tokens of <=4
//! chars, <=2 for longer; decision D1). A lone query token still matches
//! by substring at score 0; multi-token queries use whole-token fuzzy
//! comparison over consecutive windows within one cue, scores summed.
//! Enumeration is occurrence-complete and non-overlapping per cue
//! (decision D3) — toggling fuzzy on never drops an exact occurrence in
//! the ordinary scan, and exact hits carry `score: 0` on
//! [`TranscriptMatch`]. Guardrails (D4): fuzzy scanning covers at most
//! [`MAX_FUZZY_CUES_SCANNED`] cues and queries of at most
//! [`MAX_FUZZY_QUERY_TOKENS`] tokens; beyond those caps — or for tokens
//! over [`MAX_FUZZY_TOKEN_CHARS`] chars — it falls back to exact matching
//! for the affected cue/query/candidate (exact and legacy paths are never
//! capped). With fuzzy off (the default) search behaviour is byte-for-byte
//! the pre-fuzzy behaviour.
//!
//! Multi-clip search (T1134, T1119 design Phase 1 / Option A): native
//! subtitles are timeline-global (one list per timeline, no per-media
//! store), so [`search_multi_clip`] reuses the phrase/speaker matcher
//! above and derives per-hit clip/media attribution from the timeline
//! overlap between matched-word spans and clip spans. Attribution is
//! derived at index-build time, never persisted; hits over gaps stay
//! unattributed (`media_id: None`) instead of being dropped.
//! [`build_multi_clip_index`] builds the build-once attribution that
//! many searches reuse, and [`TranscriptIndex`] /
//! [`search_project_transcripts`] are the project-level convenience
//! wrappers over `project.timeline` only (per-sequence timelines are
//! not included). Per-media source transcripts (MIGRATION 3.8.3
//! PARTIAL, Option B in the design): [`SourceTranscriptStore`] is an
//! in-memory, session-only per-media segment store (P0) keyed by the
//! media-pool [`crate::media_pool::MediaId`] string form; it is not
//! persisted to the project model and `app.rs` does not own a field
//! for it yet (follow-up). The multi-clip search above remains the
//! timeline-global Option A path and does not consult the store.
//!
//! [`matching_cue_count`] counts the visible set (all cues for an empty
//! query); [`highlighted_cue_count`] counts only cues highlighted by a
//! non-empty query, so the two differ exactly for the empty query.
//!
//! Speaker-run grouping (T774): [`speaker_runs`] merges consecutive cues
//! (in slice order — it does **not** sort; callers pass cues as stored)
//! sharing the same sanitized speaker (`None`/empty/blank speakers group
//! together as `None`) into [`SpeakerRun`]s carrying the cue range,
//! sanitized span, and word count, for display/search grouping. The
//! panel render lists cues flat (T2059, deduped in T2339) but adds a
//! small weak speaker label only when [`speaker_label_for`] reports a
//! change from the previous *visible* cue's speaker — so the label
//! appears once per visible speaker run, and the per-cue header is
//! timecode-only (it no longer repeats the speaker on every cue);
//! `None`/blank speakers get no such label (no fallback label; there is
//! nothing to dedupe), and the label is non-interactive — it never
//! selects or seeks.
//!
//! Playhead sync (T1732, AUDIT-TRANSCRIPT-38 §3.8.1; word-level in
//! T2339): the pure helpers [`cue_index_at_playhead`] /
//! [`word_index_at_playhead`] locate the cue / word whose half-open
//! `[start, end)` span contains a playhead time (sanitized cue/word
//! times; non-finite playheads match nothing; the first match in slice
//! order wins when spans overlap), and [`active_word_index`] is the
//! render's karaoke variant (a containing word wins, otherwise the most
//! recently started word stays active in a gap until the next word
//! ends). The app calls [`render_transcript_panel_with_playhead`] with
//! the transport playhead ([`render_transcript_panel`] is the `None`
//! delegate, signature kept for older callers): when the active cue
//! carries measured word timings (`has_word_timing`), only the active
//! word renders strong (words are individual `selectable_label`s in a
//! wrapped row, so the current word gets strong text rather than a chip
//! background) and the header stays plain; with no timed active word
//! (synthetic/empty words, or the playhead before the first/after the
//! last word) the cue header renders strong as the segment-level
//! fallback. The list scrolls the active cue's header to center only
//! when the active cue changes (`last_sync_cue` on the state; no scroll
//! while the active cue is filtered out by search).
//!
//! Measured word timings (T1732 follow-up, T1833): the sidecar can
//! return them (`whisper_sidecar::SegmentWithWords` via
//! `WhisperSidecarBackend::transcribe_with_words`, T1229), and this
//! module now maps them onto the model —
//! [`subtitle_words_from_timed_words`] converts one segment's timed
//! words to `model::SubtitleWord`s (trimmed, times through
//! `sanitize_sec`, degenerate words dropped) and
//! [`apply_timed_words_to_subtitles`] attaches them to
//! `model::Subtitle`s by index. The app-side worker still calls the
//! trait `transcribe()` (backend `word_timings` defaults to
//! `false`), so generated panel cues still carry the synthetic
//! evenly-spaced words from [`segments_to_cues`]
//! (`has_word_timing: false`); switching the worker channel to
//! `transcribe_with_words` is the app follow-up documented on
//! [`apply_timed_words_to_subtitles`]. Nothing here fabricates
//! timings.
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
//! this view, so VTT cues emit timing + text (+ voice tag) only. The
//! plain-text builder ([`build_txt`]) mirrors the web timed plain-text
//! import layout (`[HH:MM:SS] Speaker: text` in
//! `packages/core/src/captions/plain-transcript.ts` — web ships that
//! parser, no TXT exporter) with optional timestamp/speaker flags, using
//! the same selectable-cue selection and speaker/text sanitizers as SRT.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::ops::Range;

use egui::Ui;

use crate::model;
use crate::whisper_sidecar::SegmentWithWords;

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

/// Normalize one search token the way the web matcher's `normalize`
/// (`packages/core/src/captions/transcript.ts:158-161`, with its
/// `matchCase = false` default) does: drop every char that is not a
/// Unicode letter/number or `'`, then Unicode-lower-case. Rust's
/// `char::is_alphanumeric` (Alphabetic + numeric) is the std stand-in for
/// `\p{L}\p{N}`. Examples: `"Hello,"` -> `"hello"`, `"well-known"` ->
/// `"wellknown"` (stripping concatenates), `"don't"` -> `"don't"`
/// (apostrophes are kept). Pure.
pub fn normalize_search_token(token: &str) -> String {
    token
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'')
        .collect::<String>()
        .to_lowercase()
}

/// Query tokens for the phrase matcher: whitespace-split, each token
/// through [`normalize_search_token`], empty results dropped — so an
/// empty, whitespace-only, or punctuation-only query yields no tokens.
/// Pure.
fn search_query_tokens(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(normalize_search_token)
        .filter(|token| !token.is_empty())
        .collect()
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

/// Plain-text timestamp `HH:MM:SS` (whole seconds) for `sec`. Derived from
/// the same `split_timestamp` helper as the SRT/VTT formatters, with the
/// millisecond field dropped. Pure.
fn format_txt_timestamp(sec: f64) -> String {
    let (h, m, s, _ms) = split_timestamp(sec);
    format!("{h:02}:{m:02}:{s:02}")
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
    let cleaned = speaker.trim().replace(['\r', '\n'], " ");
    if cleaned.trim().is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Trim an optional settings-style value (model path, language): blank
/// after trimming becomes `None`. Pure.
fn sanitize_optional_setting(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Same as [`sanitize_optional_setting`] for an already-optional value.
fn sanitize_optional(value: &Option<String>) -> Option<String> {
    value.as_deref().and_then(sanitize_optional_setting)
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
// Word editing (MIGRATION 3.8.1 PARTIAL): pure word-level edit operations
// over a word vec. These mutate only the handed-in
// `Vec<TranscriptWordView>` (the view projection of
// `model::SubtitleWord` — `text` / `start_sec` / `end_sec`; see
// [`TranscriptWordView::from_model`]); writing edits back to the model
// and refreshing the parent cue's `text` remain the caller's job, while
// the panel render's selected-word row (T1982) wires these ops over the
// state's cue words. The existing click-seek and selected-word
// highlighting ([`word_seek_target`], `TranscriptPanelState::click_word`,
// and the render's `selected_word` check) read the same fields, so they
// keep working over an edited vec unchanged. Every op returns `false`
// and leaves `words` untouched on out-of-bounds / invalid input.
// ---------------------------------------------------------------------------

/// Replace the text of `words[index]` with `new_text` trimmed (MIGRATION
/// 3.8.1 PARTIAL): only the text changes — timings and every other word
/// are untouched, and interior whitespace is preserved. Returns `false`
/// (leaving `words` untouched) when `index` is out of bounds or
/// `new_text` is empty after trimming. Pure state update.
pub fn edit_word_text(
    words: &mut Vec<TranscriptWordView>,
    index: usize,
    new_text: &str,
) -> bool {
    let trimmed = new_text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some(word) = words.get_mut(index) else {
        return false;
    };
    word.text = trimmed.to_string();
    true
}

/// Retime `words[index]` to `[new_start, new_end]` inside its neighbour
/// window (MIGRATION 3.8.1 PARTIAL): the start is clamped to at least the
/// previous word's end (`prev.end_sec`, sanitized via [`sanitize_sec`];
/// `0.0` for the first word) and the end to at most the next word's start
/// (`next.start_sec`, sanitized; unbounded for the last word). Neighbour
/// words themselves are never moved. Input handling:
///
/// - non-finite `new_start`/`new_end` (`NaN`/±infinity) are rejected
///   outright (`false`, untouched) — no time is invented for them;
/// - finite negative inputs sanitize to `0.0` via [`sanitize_sec`]
///   before clamping (the module convention);
/// - the clamped span must still satisfy `end > start`: a request that
///   lands entirely outside the neighbour window, touches a window edge
///   with zero duration, is inverted, or faces overlapping neighbours
///   (`prev.end >= next.start`, an empty window) is degenerate after
///   clamping and returns `false` with `words` untouched.
///
/// An out-of-bounds `index` also returns `false`, untouched. On success
/// only `words[index]`'s timing changes. Pure state update.
pub fn retime_word(
    words: &mut Vec<TranscriptWordView>,
    index: usize,
    new_start: f64,
    new_end: f64,
) -> bool {
    if !new_start.is_finite() || !new_end.is_finite() {
        return false;
    }
    if words.get(index).is_none() {
        return false;
    }
    let lo_sec = if index == 0 {
        0.0
    } else {
        sanitize_sec(words[index - 1].end_sec)
    };
    let hi_sec = if index + 1 >= words.len() {
        f64::INFINITY
    } else {
        sanitize_sec(words[index + 1].start_sec)
    };
    let start_sec = sanitize_sec(new_start).max(lo_sec);
    let end_sec = sanitize_sec(new_end).min(hi_sec);
    if end_sec.partial_cmp(&start_sec) != Some(Ordering::Greater) {
        return false;
    }
    words[index].start_sec = start_sec;
    words[index].end_sec = end_sec;
    true
}

/// Split `words[index]` at `char_offset` **chars** into two adjacent words
/// (MIGRATION 3.8.1 PARTIAL): the first keeps `[start, mid]` and the text
/// before the cut, the second (inserted right after it) takes
/// `[mid, end]` and the remaining text, where
/// `mid = start + (end - start) * (char_offset / char_len)` over the
/// word's stored times (taken as-is, no sanitizing — a degenerate span
/// yields two zero-duration halves at the same instant). `char_offset`
/// counts Unicode scalar values (`chars`), not bytes or grapheme
/// clusters, so a cut can never land inside a multi-byte char. The two
/// text halves are exact slices (not trimmed). Returns `false`
/// (leaving `words` untouched) when `index` is out of bounds or
/// `char_offset` is `0`, the char length, or beyond it — a split must
/// leave both halves non-empty. Pure state update.
pub fn split_word_at(
    words: &mut Vec<TranscriptWordView>,
    index: usize,
    char_offset: usize,
) -> bool {
    let Some((start_sec, end_sec, text)) = words.get(index).map(|word| {
        (word.start_sec, word.end_sec, word.text.clone())
    }) else {
        return false;
    };
    let char_len = text.chars().count();
    if char_offset == 0 || char_offset >= char_len {
        return false;
    }
    let Some((byte_offset, _)) = text.char_indices().nth(char_offset) else {
        return false;
    };
    let mid_sec = start_sec + (end_sec - start_sec) * (char_offset as f64 / char_len as f64);
    let second = TranscriptWordView {
        text: text[byte_offset..].to_string(),
        start_sec: mid_sec,
        end_sec,
    };
    words[index].text = text[..byte_offset].to_string();
    words[index].end_sec = mid_sec;
    words.insert(index + 1, second);
    true
}

/// Merge `words[index]` with the following word (MIGRATION 3.8.1
/// PARTIAL): the texts are joined with a single space after trimming
/// each side (a side that is blank after trimming contributes nothing,
/// so merging `"hello"` with `"  "` yields `"hello"` and two blank words
/// yield `""`), the merged span is the union of the two spans
/// (`min` start, `max` end), and the next word is removed. Returns
/// `false` (leaving `words` untouched) when `index` is out of bounds or
/// there is no next word. Pure state update.
pub fn merge_word_with_next(words: &mut Vec<TranscriptWordView>, index: usize) -> bool {
    let Some(next_index) = index.checked_add(1) else {
        return false;
    };
    if words.get(next_index).is_none() {
        return false;
    }
    let first_text = words[index].text.trim().to_string();
    let second_text = words[next_index].text.trim().to_string();
    let mut joined = first_text;
    if !second_text.is_empty() {
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(&second_text);
    }
    let start_sec = words[index].start_sec.min(words[next_index].start_sec);
    let end_sec = words[index].end_sec.max(words[next_index].end_sec);
    words[index].text = joined;
    words[index].start_sec = start_sec;
    words[index].end_sec = end_sec;
    words.remove(next_index);
    true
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
    /// (case-insensitive). A `speaker:` prefix (see
    /// [`parse_speaker_query`]) additionally requires the cue's
    /// sanitized speaker to equal the filter name. Pure.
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
// Playhead sync (T1732): pure active cue/word lookup
// ---------------------------------------------------------------------------

/// Index of the word whose span contains `playhead_sec`, or `None`.
///
/// A word contains the playhead when
/// `sanitize_sec(word.start_sec) <= playhead_sec < sanitize_sec(word.end_sec)`
/// (half-open: a playhead exactly on a boundary belongs to the *next*
/// word). The playhead itself is **not** sanitized — a negative playhead
/// therefore matches nothing, and a non-finite playhead (`NaN`/±∞)
/// always yields `None`. Degenerate words (`end <= start` after
/// sanitizing, e.g. the zero-duration synthetic words of a degenerate
/// cue) never contain a playhead. When words overlap, the first match
/// in slice order wins (linear scan; the panel lists are small and the
/// scan stays correct for unsorted slices too). Pure.
pub fn word_index_at_playhead(words: &[TranscriptWordView], playhead_sec: f64) -> Option<usize> {
    if !playhead_sec.is_finite() {
        return None;
    }
    words.iter().position(|word| {
        let start_sec = sanitize_sec(word.start_sec);
        let end_sec = sanitize_sec(word.end_sec);
        start_sec <= playhead_sec && playhead_sec < end_sec
    })
}

/// Index of the word the panel highlights strong at `playhead_sec`
/// (T2339), or `None` when no word is active.
///
/// A word is active when its (sanitized) start is `<= playhead_sec` and
/// the playhead is before the next word's end — `start <= playhead <
/// next.end` (for the last word, before its own end). Concretely: a word
/// whose half-open `[start, end)` span contains the playhead wins first
/// (so exact boundaries belong to the next word and overlapping spans
/// resolve to the first match in slice order, exactly like
/// [`word_index_at_playhead`]); in a gap between words the most recently
/// started word stays active until the next word ends, instead of the
/// highlight dropping out between measured words. The playhead itself
/// is **not** sanitized: before the first word, at/after the last word's
/// end, and non-finite playheads (`NaN`/±∞) yield `None`, as does an
/// empty slice. Degenerate (zero-duration) words never contain a
/// playhead in the first step, though a later word starting at the same
/// instant can. This is purely a function of the handed-in word timings
/// — callers gate it on [`TranscriptCueView::has_word_timing`] so
/// synthetic evenly-spaced words are never highlighted as measured sync
/// (the render falls back to the strong cue header for those). Pure.
pub fn active_word_index(words: &[TranscriptWordView], playhead_sec: f64) -> Option<usize> {
    if !playhead_sec.is_finite() || words.is_empty() {
        return None;
    }
    if let Some(index) = word_index_at_playhead(words, playhead_sec) {
        return Some(index);
    }
    // Gap carry-over: the most recently started word (greatest sanitized
    // start `<= playhead_sec`) stays active while the playhead is before
    // the next word's end. No next word means the playhead is past the
    // last word's end (the containing check above already failed).
    let mut candidate: Option<(usize, f64)> = None;
    for (index, word) in words.iter().enumerate() {
        let start_sec = sanitize_sec(word.start_sec);
        if start_sec <= playhead_sec
            && candidate.map_or(true, |(_, best_start)| start_sec >= best_start)
        {
            candidate = Some((index, start_sec));
        }
    }
    let (index, _) = candidate?;
    let next_end_sec = sanitize_sec(words.get(index + 1)?.end_sec);
    (playhead_sec < next_end_sec).then_some(index)
}

/// Index of the cue whose span contains `playhead_sec`, or `None` when
/// the playhead is before the first cue, in a gap between cues, at/after
/// the last cue's end, or non-finite. Same half-open/sanitizing rules
/// as [`word_index_at_playhead`] (cue times sanitized, playhead not);
/// overlapping cues resolve to the first match in slice order —
/// segments are kept overlapping as reported (see [`segments_to_cues`]),
/// and the panel highlights the earliest such cue. Pure.
pub fn cue_index_at_playhead(cues: &[TranscriptCueView], playhead_sec: f64) -> Option<usize> {
    if !playhead_sec.is_finite() {
        return None;
    }
    cues.iter().position(|cue| {
        let start_sec = sanitize_sec(cue.start_sec);
        let end_sec = sanitize_sec(cue.end_sec);
        start_sec <= playhead_sec && playhead_sec < end_sec
    })
}

// ---------------------------------------------------------------------------
// Search: matching / highlighting (pure)
// ---------------------------------------------------------------------------

/// Split a search query into an optional speaker filter and the text
/// query to search for (T982). Returns `(speaker_filter, text_query)`.
///
/// Syntax — a `speaker:` prefix is recognized **only at the start**
/// of the query (after trimming leading whitespace), case-insensitively
/// (`speaker:`, `Speaker:`, `SPEAKER:` all count); a `speaker:` later
/// in the text is ordinary search text:
///
/// - Unquoted: `speaker:Ann honey` -> `(Some("Ann"), "honey")`. The
///   name is the run of non-whitespace immediately after the colon
///   (it must be adjacent — a space after the colon means an empty
///   name, below); the remainder is the text query, trimmed.
/// - Quoted: `speaker:"Ada Lovelace" honey` -> `(Some("Ada
///   Lovelace"), "honey")`. A `"` immediately after the colon opens a
///   quoted name (for names with spaces) that runs to the next `"`;
///   there is no escape processing, so the first `"` closes it, and
///   text right after the closing quote needs no separating space.
/// - Unterminated quote: `speaker:"Ada Lovelace honey` -> `(Some("Ada
///   Lovelace honey"), "")` — everything after the opening quote is
///   the speaker name and the text query is empty.
/// - Speaker only: `speaker:Ann` -> `(Some("Ann"), "")`. The empty
///   text query means "every cue by this speaker" for the legacy /
///   panel-visible path (see [`cue_matches_search`]); the phrase
///   search still yields no word matches for an empty text query.
/// - Empty/blank name: `speaker:`, `speaker: honey`,
///   `speaker:"" honey`, and `speaker:"   " honey` all yield
///   `(None, <text after the name segment>)` — a name that is blank
///   after sanitizing is no filter at all (mirroring the web source
///   search, which omits an empty speaker), but the prefix is still
///   consumed so `speaker:` itself is never searched as text.
/// - No prefix: `(None, query)` with the query returned **verbatim**
///   (untrimmed), so unprefixed searches behave exactly as before.
///
/// The returned speaker name is sanitized with
/// `sanitized_speaker_name` (trimmed; `\r`/`\n` flattened to spaces)
/// and its original casing is preserved; matching folds case later
/// (see [`cue_speaker_matches`]). The returned text query is trimmed.
/// Pure; never panics (the prefix check is byte-safe via `get(..8)`).
pub fn parse_speaker_query(query: &str) -> (Option<String>, String) {
    let trimmed = query.trim();
    let has_prefix = trimmed
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("speaker:"));
    if !has_prefix {
        return (None, query.to_string());
    }
    // Byte 8 is a char boundary: the recognized prefix is pure ASCII.
    let rest = &trimmed[8..];
    let (raw_speaker, text) = if let Some(quoted) = rest.strip_prefix('"') {
        match quoted.find('"') {
            Some(end) => (&quoted[..end], quoted[end + 1..].trim().to_string()),
            // Unterminated quote: the rest of the query is the name.
            None => (quoted, String::new()),
        }
    } else {
        match rest.find(|c: char| c.is_whitespace()) {
            Some(end) => (&rest[..end], rest[end..].trim().to_string()),
            None => (rest, String::new()),
        }
    };
    (sanitized_speaker_name(raw_speaker), text)
}

/// Whether `cue` passes a speaker filter: `None` (or a blank name,
/// which sanitizes to `None`) imposes no restriction and passes every
/// cue; `Some(name)` requires the cue's sanitized speaker (see
/// `sanitized_speaker_name` — trimmed, `\r`/`\n` flattened) to equal
/// the sanitized filter name case-insensitively (Unicode lower-case
/// equality). This is exact equality, not substring: `"Ada"` does not
/// match `"Ada Lovelace"` or `"Adaline"`, and a cue with no/blank
/// speaker never matches a named filter. Pure.
pub fn cue_speaker_matches(cue: &TranscriptCueView, speaker: Option<&str>) -> bool {
    let wanted = match speaker.and_then(sanitized_speaker_name) {
        Some(wanted) => wanted,
        None => return true,
    };
    let wanted = wanted.to_lowercase();
    cue_sanitized_speaker(cue)
        .is_some_and(|actual| actual.to_lowercase() == wanted)
}

/// Whether `cue` matches `query` (see [`TranscriptCueView::matches_search`]).
/// Pure.
///
/// Legacy substring semantics, unchanged when the query has no
/// `speaker:` prefix: the panel still uses this path for speaker-name
/// matches and partial-word cue filtering. With a prefix (see
/// [`parse_speaker_query`]), the cue must first pass the speaker
/// filter ([`cue_speaker_matches`]) and then match the remaining text
/// query by the same legacy substring rule — an empty text query
/// (`speaker:Ann` alone) therefore matches every cue by that speaker.
/// Phrase-accurate matching is [`search_transcript_words`]; the
/// panel's visible set is the union of the two.
pub fn cue_matches_search(cue: &TranscriptCueView, query: &str) -> bool {
    let (speaker, text) = parse_speaker_query(query);
    if !cue_speaker_matches(cue, speaker.as_deref()) {
        return false;
    }
    let normalized = normalize_search_query(&text);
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

/// Whether `cue` is highlighted by `query`: the query is active (a
/// non-empty text query or a non-blank `speaker:` filter) and the cue
/// matches it. A bare `speaker:` (blank name, empty text) activates
/// nothing and highlights no cue. Pure.
pub fn cue_is_highlighted(cue: &TranscriptCueView, query: &str) -> bool {
    let (speaker, text) = parse_speaker_query(query);
    let active = speaker.is_some() || !normalize_search_query(&text).is_empty();
    active && cue_matches_search(cue, query)
}

/// Indices of the cues matching `query`, in slice order. An empty query
/// matches every cue, so this returns `0..cues.len()`. A `speaker:`
/// prefix restricts the result to that speaker's cues (see
/// [`cue_matches_search`]). Pure.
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
/// query). A cue that matches only via its speaker contributes 0. A
/// `speaker:` prefix restricts the count to that speaker's cues and
/// matches the remaining text query (0 for a speaker-only query). Pure.
pub fn matching_word_count(cues: &[TranscriptCueView], query: &str) -> usize {
    let (speaker, text) = parse_speaker_query(query);
    cues.iter()
        .filter(|cue| cue_speaker_matches(cue, speaker.as_deref()))
        .map(|cue| cue.word_match_count(&text))
        .sum()
}

/// Indices of the cues that count as search matches for `query`, in slice
/// order (T1925).
///
/// Matching rule — mirrors the file's existing legacy substring search
/// exactly, via [`cue_is_highlighted`] / [`cue_matches_search`]: the query
/// is trimmed and Unicode-lower-cased ([`normalize_search_query`]), then
/// tested as a case-insensitive substring (`text_matches_normalized`)
/// against the cue text, each word's text, and the speaker name. This is
/// the legacy substring path, **not** the phrase token matcher
/// ([`search_transcript_words`]): no tokenization or punctuation
/// stripping, so `"hell"` matches `"Hello"` and an interior space in the
/// query is part of the substring. A `speaker:` prefix is honoured the
/// same way as elsewhere (see [`parse_speaker_query`]), including a
/// speaker-only query such as `speaker:Ada`, which matches every cue by
/// that speaker.
///
/// Unlike [`matching_cue_indices`] (where an empty query matches every
/// cue / means "no filter"), a blank or whitespace-only query — and a
/// bare `speaker:` with no name or text — is inactive and yields no
/// indices, mirroring [`highlighted_cue_count`]'s empty-query `0`. Pure.
pub fn search_match_cue_indices(cues: &[TranscriptCueView], query: &str) -> Vec<usize> {
    cues.iter()
        .enumerate()
        .filter(|(_, cue)| cue_is_highlighted(cue, query))
        .map(|(index, _)| index)
        .collect()
}

/// Number of cues that count as search matches for `query` (T1925):
/// `search_match_cue_indices(cues, query).len()`. Case-insensitive,
/// trimmed substring matching mirroring [`cue_matches_search`] (see
/// [`search_match_cue_indices`] for the full rule); a blank or
/// whitespace-only query counts `0` cues. Pure.
pub fn count_search_matches(cues: &[TranscriptCueView], query: &str) -> usize {
    search_match_cue_indices(cues, query).len()
}

/// Byte ranges of the case-insensitive substring matches of `query` in
/// `text` (T2159), for highlighting: each `(start, end)` is a half-open
/// byte range into the **original** `text` (always on char boundaries,
/// so `&text[start..end]` is the matched slice in its original casing),
/// in left-to-right order. Pure.
///
/// This is the span-returning counterpart of the legacy boolean matcher
/// ([`text_matches_normalized`]): the query is normalized with
/// [`normalize_search_query`] (trimmed, then Unicode-lower-cased as a
/// whole) and a blank query (empty or whitespace-only, i.e. "no
/// filter") yields no spans, as does empty `text` or a query longer
/// than the text. There is no tokenization/punctuation stripping and
/// no `speaker:` parsing — `query` is plain search text (split a raw
/// panel query with [`parse_speaker_query`] first if needed), and
/// interior whitespace of the trimmed query is part of the needle,
/// exactly like [`cue_matches_search`].
///
/// Method (char-based, documented approximation): byte offsets of a
/// Unicode-lower-cased copy do not line up with the original when
/// lower-casing changes a char's length, so the scan runs on chars,
/// not bytes. Each original char is lower-cased on its own
/// (`char::to_lowercase`, which may expand one char into several,
/// e.g. `'İ'` -> `"i\u{307}"`), building a lowered char vec plus, for
/// every lowered char, the index of the original char it came from.
/// A match is a run of lowered chars equal to the normalized query's
/// chars; its char-index range in the original is then converted to
/// bytes via `char_indices` on `text` (start = first char's byte,
/// end = byte just after the last char). For ASCII (and whenever
/// lower-casing preserves each char's count) the ranges are exact.
/// When a match starts or ends inside the expansion of a single
/// original char, it snaps outward to that whole char, so ranges stay
/// valid char boundaries at the cost of possibly including a whole
/// char that was only partly matched in lowered space. One further
/// divergence from the whole-string `to_lowercase` used by
/// [`text_matches_normalized`]: per-char lowering of the text does
/// not reproduce context-sensitive mappings (e.g. Greek final sigma),
/// so matches that hinge on those may differ from the boolean path.
///
/// Matches are **non-overlapping, left-to-right**: after a hit the
/// scan resumes just past it (in lowered-char space), so `"aa"` in
/// `"aaa"` yields `[(0, 2)]` and in `"aaaa"` yields `[(0, 2), (2, 4)]`.
pub fn search_highlight_spans(text: &str, query: &str) -> Vec<(usize, usize)> {
    let normalized_query = normalize_search_query(query);
    if normalized_query.is_empty() || text.is_empty() {
        return Vec::new();
    }
    let query_chars: Vec<char> = normalized_query.chars().collect();
    if query_chars.is_empty() {
        return Vec::new();
    }
    // Original chars with their byte offsets (for the final
    // char-index -> byte-range conversion), and the text lower-cased
    // char-by-char with a map from each lowered char back to the
    // index of the original char it was lowered from.
    let orig_chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut lowered_chars: Vec<char> = Vec::with_capacity(text.len());
    let mut lowered_to_orig: Vec<usize> = Vec::with_capacity(text.len());
    for (orig_index, (_, ch)) in orig_chars.iter().enumerate() {
        for lowered in ch.to_lowercase() {
            lowered_chars.push(lowered);
            lowered_to_orig.push(orig_index);
        }
    }
    if query_chars.len() > lowered_chars.len() {
        return Vec::new();
    }
    // Char-based scan, non-overlapping left-to-right: on a hit, jump
    // past the matched lowered chars; otherwise advance one char.
    let mut spans = Vec::new();
    let mut start = 0usize;
    while start + query_chars.len() <= lowered_chars.len() {
        if lowered_chars[start..start + query_chars.len()] == query_chars[..] {
            let orig_start = lowered_to_orig[start];
            let orig_last = lowered_to_orig[start + query_chars.len() - 1];
            let byte_start = orig_chars[orig_start].0;
            let byte_end = orig_chars
                .get(orig_last + 1)
                .map_or(text.len(), |(byte, _)| *byte);
            spans.push((byte_start, byte_end));
            start += query_chars.len();
        } else {
            start += 1;
        }
    }
    spans
}

/// One phrase-accurate search hit from [`search_transcript_words`]:
/// `cue_index` indexes the searched cue slice, and `word_range`
/// (`start..end`, end exclusive) indexes that cue's word tokens — its
/// `words` vec when non-empty, otherwise the whitespace tokens of its
/// `text` (the same fallback [`cue_word_count`] uses for speaker runs).
/// A match never spans two cues, so both indices always name real token
/// positions in the one anchored cue. Unlike the web matcher's flat
/// `wordStart`/`wordEnd`, there is no cross-cue representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptMatch {
    pub cue_index: usize,
    pub word_range: Range<usize>,
    /// Total edit distance of the match: `0` for an exact/substring hit,
    /// otherwise the summed per-token Levenshtein distance from a fuzzy
    /// hit (see [`fuzzy_phrase_match`]). Exact search always yields `0`.
    pub score: usize,
}

impl TranscriptMatch {
    /// Faithful constructor: indices are stored as given, `score` is `0`
    /// (an exact hit).
    pub fn new(cue_index: usize, word_range: Range<usize>) -> Self {
        Self {
            cue_index,
            word_range,
            score: 0,
        }
    }

    /// Constructor with an explicit fuzzy `score` (see the `score` field).
    pub fn with_score(cue_index: usize, word_range: Range<usize>, score: usize) -> Self {
        Self {
            cue_index,
            word_range,
            score,
        }
    }

    /// Whether `word_index` (into the anchored cue's word tokens) lies in
    /// this match's `word_range`. Pure.
    pub fn contains_word(&self, word_index: usize) -> bool {
        self.word_range.contains(&word_index)
    }

    /// Number of word tokens in this match (`end - start`, saturating for
    /// a hand-built reversed range). Pure.
    pub fn word_count(&self) -> usize {
        self.word_range.end.saturating_sub(self.word_range.start)
    }
}

/// Normalized word tokens of one cue for phrase search: one token per
/// `words` entry when the vec is non-empty (each entry normalized whole,
/// mirroring the web haystack `words.map(normalize)`), otherwise one token
/// per whitespace-split `text` token. Entries that normalize to `""`
/// (punctuation only) keep their position, exactly like the web haystack,
/// so they block a phrase run instead of being silently skipped. Pure.
fn cue_word_tokens(cue: &TranscriptCueView) -> Vec<String> {
    if cue.words.is_empty() {
        cue.text
            .split_whitespace()
            .map(normalize_search_token)
            .collect()
    } else {
        cue.words
            .iter()
            .map(|word| normalize_search_token(&word.text))
            .collect()
    }
}

/// Phrase-accurate word search over `cues`, mirroring the web token
/// matcher `searchTranscript` in
/// `packages/core/src/captions/transcript.ts:170-200` (with its default
/// case-insensitive folding):
///
/// - Query tokens: whitespace-split, each through
///   [`normalize_search_token`], empties dropped. An empty,
///   whitespace-only, or punctuation-only query yields no tokens and
///   therefore **no matches** (web returns `[]` the same way). Note this
///   intentionally differs from the legacy substring path, where `"!!!"`
///   is a literal needle.
/// - A **lone** token matches a word token by substring (`"tran"` finds
///   `"transcript"`); a **multi-token** query must equal a run of
///   consecutive word tokens exactly, punctuation-insensitively
///   (`"quick brown"` finds `"quick, brown"`).
/// - Hits are **non-overlapping**: after a hit the scan advances past the
///   matched tokens, so `"a a"` in `"a a a"` counts once.
/// - **Within-cue only**: each cue is scanned independently and a
///   [`TranscriptMatch`] anchors to the cue it started in. Web searches
///   one flat word list, so a web phrase *can* span cue boundaries; that
///   is a deliberate, documented narrowing here because the native match
///   type is cue-anchored and a cross-cue hit could not be represented
///   without a misleading out-of-range `word_range`.
/// - Speaker names are **not** searched here (web's matcher ignores them
///   too); the legacy [`cue_matches_search`] path still covers speakers.
///
/// Word tokens come from each cue's `words` vec, falling back to
/// whitespace-split `text` tokens when `words` is empty (see
/// [`TranscriptMatch`]). Matches are returned in cue order, then word
/// order. Pure.
///
/// This entry point searches with no speaker restriction and is kept
/// unchanged for existing callers: it delegates to
/// [`search_transcript_words_filtered`] with `speaker: None`. For a
/// `speaker:`-prefixed query, split it first with
/// [`parse_speaker_query`] and pass both parts to the filtered form.
pub fn search_transcript_words(
    cues: &[TranscriptCueView],
    query: &str,
) -> Vec<TranscriptMatch> {
    search_transcript_words_filtered(cues, query, None)
}

/// [`search_transcript_words`] with an optional speaker prefilter
/// (T982): only cues passing [`cue_speaker_matches`] for `speaker`
/// are scanned — `None` (or a blank name) scans every cue, `Some(name)`
/// scans only cues whose sanitized speaker equals the sanitized name
/// case-insensitively. Non-passing cues contribute no matches, and
/// match indices still address the original `cues` slice.
///
/// `query` is the plain text query (tokenization and phrase rules are
/// exactly [`search_transcript_words`]'s); a `speaker:` prefix inside
/// `query` is **not** parsed here — split a raw query with
/// [`parse_speaker_query`] and pass the text part. A speaker-only
/// search (empty text query) yields no matches, as before; listing
/// the speaker's cues is the legacy path's job
/// ([`cue_matches_search`]). Pure.
pub fn search_transcript_words_filtered(
    cues: &[TranscriptCueView],
    query: &str,
    speaker: Option<&str>,
) -> Vec<TranscriptMatch> {
    // Exact entry point: delegates with `fuzzy: false`, so the exact
    // result set (and every match's `score: 0`) is unchanged.
    search_transcript_words_fuzzy_filtered(cues, query, speaker, false)
}

// ---------------------------------------------------------------------------
// Fuzzy search (T1302, FUZZY-SEARCH-DESIGN.md T1118): opt-in Levenshtein
// token matching over the exact phrase scanner above.
// ---------------------------------------------------------------------------

/// Fuzzy scan cue cap (T1118 §3.7): with fuzzy on, at most the first
/// `MAX_FUZZY_CUES_SCANNED` cues of the input slice are scanned for
/// fuzzy-only hits. Cues past the cap still match exactly (the exact
/// scan is uncapped) — the documented asymmetry of decision D4.
pub const MAX_FUZZY_CUES_SCANNED: usize = 10_000;

/// Fuzzy query-token cap (T1118 §3.7): a query with more than
/// `MAX_FUZZY_QUERY_TOKENS` normalized tokens gets no fuzzy matching at
/// all — fuzzy search falls back to exact matching for the whole query
/// (never a truncated query, which would fabricate phrase matches).
pub const MAX_FUZZY_QUERY_TOKENS: usize = 8;

/// Fuzzy token char cap (T1118 §3.7): fuzzy distance is skipped (the
/// candidate is rejected) when either token exceeds this many chars.
/// Exact equality and the lone-token substring rule are unaffected.
pub const MAX_FUZZY_TOKEN_CHARS: usize = 64;

/// Exact Levenshtein distance over chars (insert/delete/substitute,
/// cost 1), computed with a two-row DP in O(min(len)) space. Char-based,
/// not byte-based, so `edit_distance("café", "cafe") == 1`. Delegates to
/// the bounded core with `max = max(char_len(a), char_len(b))` (an upper
/// bound on any true distance, so the bounded core's sentinel is
/// unreachable here). Pure.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let max = a_chars.len().max(b_chars.len());
    edit_distance_bounded(&a_chars, &b_chars, max)
}

/// Bounded Levenshtein core over chars: returns the exact distance when
/// it is `<= max`, otherwise the sentinel `max + 1`. Exits early when
/// `|len_a - len_b| > max` and as soon as a completed DP row's minimum
/// exceeds `max` (the row-minimum test mirrors the web `editDistance`).
/// Pure.
fn edit_distance_bounded(a: &[char], b: &[char], max: usize) -> usize {
    if a == b {
        return 0;
    }
    if a.len().abs_diff(b.len()) > max {
        return max + 1;
    }
    // Keep the shorter string on the row axis: O(min(n, m)) space.
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    if short.is_empty() {
        // `|long| - 0 <= max` was checked above, so this is the distance.
        return long.len();
    }
    let mut previous: Vec<usize> = (0..=short.len()).collect();
    let mut current = vec![0usize; short.len() + 1];
    for (i, &long_char) in long.iter().enumerate() {
        current[0] = i + 1;
        let mut row_min = current[0];
        for (j, &short_char) in short.iter().enumerate() {
            let cost = if long_char == short_char { 0 } else { 1 };
            let value = (previous[j + 1] + 1)
                .min(current[j] + 1)
                .min(previous[j] + cost);
            current[j + 1] = value;
            if value < row_min {
                row_min = value;
            }
        }
        if row_min > max {
            return max + 1;
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[short.len()]
}

/// Allowed fuzzy edits for a normalized query token, by its **char**
/// length (T1118 §3.2, decision D1): `0` for an empty token, `<= 1` for
/// 1–4 chars, `<= 2` for 5+ chars. (Deliberately looser than the web
/// source-transcript budget `len <= 3 -> 0, len <= 7 -> 1, else 2`;
/// isolated here so flipping the rule is a one-function change.) Pure.
pub fn fuzzy_token_budget(query_token: &str) -> usize {
    match query_token.chars().count() {
        0 => 0,
        len if len <= 4 => 1,
        _ => 2,
    }
}

/// Per-token comparison shared by the fuzzy primitives and the panel
/// scanner: `Some(score)` when `cue_token` matches `query_token`, where
/// score `0` is an exact hit (equality, or — when `allow_substring` —
/// cue-contains-query, the lone-token rule) and any other score is the
/// bounded Levenshtein distance. With `use_fuzzy` false only the exact
/// rules apply (this is the pre-fuzzy token comparison, unchanged).
/// Fuzzy distance is skipped when either token exceeds
/// [`MAX_FUZZY_TOKEN_CHARS`] chars or the length difference alone
/// exceeds [`fuzzy_token_budget`]. Tokens are assumed already
/// normalized (see [`normalize_search_token`]). Pure.
fn token_match_score(
    query_token: &str,
    cue_token: &str,
    allow_substring: bool,
    use_fuzzy: bool,
) -> Option<usize> {
    if query_token.is_empty() {
        return None;
    }
    if allow_substring && cue_token.contains(query_token) {
        return Some(0);
    }
    if cue_token == query_token {
        return Some(0);
    }
    if !use_fuzzy {
        return None;
    }
    let query_len = query_token.chars().count();
    let cue_len = cue_token.chars().count();
    if query_len > MAX_FUZZY_TOKEN_CHARS || cue_len > MAX_FUZZY_TOKEN_CHARS {
        return None;
    }
    let budget = fuzzy_token_budget(query_token);
    if budget == 0 || query_len.abs_diff(cue_len) > budget {
        return None;
    }
    let query_chars: Vec<char> = query_token.chars().collect();
    let cue_chars: Vec<char> = cue_token.chars().collect();
    let distance = edit_distance_bounded(&query_chars, &cue_chars, budget);
    (distance <= budget).then_some(distance)
}

/// Best single-token fuzzy match within one cue's normalized tokens:
/// `(word_range, score)` with `word_range = i..i+1` and score `0` for an
/// exact/substring hit (a cue token containing the query token beats any
/// edit distance), else the edit distance when within
/// [`fuzzy_token_budget`]. Lowest score wins; ties go to the earliest
/// token index. An empty query token or empty `cue_tokens` yields
/// `None`. Tokens are assumed already normalized. Pure.
pub fn fuzzy_token_match(
    query_token: &str,
    cue_tokens: &[String],
) -> Option<(Range<usize>, usize)> {
    if query_token.is_empty() || cue_tokens.is_empty() {
        return None;
    }
    let mut best: Option<(Range<usize>, usize)> = None;
    for (index, cue_token) in cue_tokens.iter().enumerate() {
        let Some(score) = token_match_score(query_token, cue_token, true, true) else {
            continue;
        };
        if best.as_ref().is_none_or(|(_, best_score)| score < *best_score) {
            best = Some((index..index + 1, score));
            if score == 0 {
                break;
            }
        }
    }
    best
}

/// Best consecutive-window fuzzy phrase match within one cue's
/// normalized tokens: every query token must be within its own
/// [`fuzzy_token_budget`] of the aligned cue token (whole-token
/// comparison — the lone-token substring rule does not apply inside a
/// multi-token window), and the score is the summed edit distance.
/// Lowest total wins; ties go to the earliest start. A single query
/// token defers to [`fuzzy_token_match`] scoring (substring = score 0).
/// An empty query, or a query longer than the cue, yields `None`.
/// Tokens are assumed already normalized. Pure.
pub fn fuzzy_phrase_match(
    query_tokens: &[String],
    cue_tokens: &[String],
) -> Option<(Range<usize>, usize)> {
    if query_tokens.is_empty() || cue_tokens.len() < query_tokens.len() {
        return None;
    }
    if query_tokens.len() == 1 {
        return fuzzy_token_match(&query_tokens[0], cue_tokens);
    }
    let mut best: Option<(Range<usize>, usize)> = None;
    for start in 0..=(cue_tokens.len() - query_tokens.len()) {
        let mut total = 0usize;
        let mut qualifies = true;
        for (offset, query_token) in query_tokens.iter().enumerate() {
            match token_match_score(query_token, &cue_tokens[start + offset], false, true) {
                Some(score) => total += score,
                None => {
                    qualifies = false;
                    break;
                }
            }
        }
        if qualifies && best.as_ref().is_none_or(|(_, best_score)| total < *best_score) {
            best = Some((start..start + query_tokens.len(), total));
            if total == 0 {
                break;
            }
        }
    }
    best
}

/// [`search_transcript_words_filtered`] with a `fuzzy` flag (T1118 §4):
/// `fuzzy: false` is identical to [`search_transcript_words_filtered`]
/// (every match scores `0`). With `fuzzy: true` the same scanner —
/// query/cue normalization and the sanitized-equality speaker prefilter
/// of T840/T982, within-cue consecutive windows, non-overlapping
/// left-to-right enumeration (decision D3: every occurrence, not just
/// the best per cue) — compares tokens with the shared per-token
/// fuzzy rule plugged into the token-comparison step, recording the
/// summed distance as each match's `score`.
///
/// Guardrails (T1118 §3.7, applied here so every caller is safe): fuzzy
/// scanning covers at most the first [`MAX_FUZZY_CUES_SCANNED`] cues —
/// later cues are still scanned exactly, so an exact hit past the cap
/// is found while a fuzzy-only hit there is not; a query with more than
/// [`MAX_FUZZY_QUERY_TOKENS`] tokens falls back to exact matching for
/// the whole query (never truncated); tokens over
/// [`MAX_FUZZY_TOKEN_CHARS`] chars never fuzzy-match (exact/substring
/// still apply). Pure.
pub fn search_transcript_words_fuzzy_filtered(
    cues: &[TranscriptCueView],
    query: &str,
    speaker: Option<&str>,
    fuzzy: bool,
) -> Vec<TranscriptMatch> {
    let needle = search_query_tokens(query);
    if needle.is_empty() {
        return Vec::new();
    }
    // Sanitize the filter once; `None` here means "no restriction"
    // (either no filter was given or the name was blank).
    let wanted = speaker
        .and_then(sanitized_speaker_name)
        .map(|name| name.to_lowercase());
    // Over the query-token cap fuzzy is disabled entirely (exact
    // fallback for every cue, uncapped) — see the fn docs.
    let fuzzy_active = fuzzy && needle.len() <= MAX_FUZZY_QUERY_TOKENS;
    let mut matches = Vec::new();
    for (cue_index, cue) in cues.iter().enumerate() {
        if let Some(wanted) = &wanted {
            let passes = cue_sanitized_speaker(cue)
                .is_some_and(|actual| actual.to_lowercase() == *wanted);
            if !passes {
                continue;
            }
        }
        // Past the cue cap this cue is scanned exactly (see fn docs).
        let use_fuzzy = fuzzy_active && cue_index < MAX_FUZZY_CUES_SCANNED;
        let hay = cue_word_tokens(cue);
        if hay.len() < needle.len() {
            continue;
        }
        let mut start = 0;
        while start + needle.len() <= hay.len() {
            let score = if needle.len() == 1 {
                token_match_score(&needle[0], &hay[start], true, use_fuzzy)
            } else {
                let mut total = 0usize;
                let mut qualifies = true;
                for (offset, target) in needle.iter().enumerate() {
                    match token_match_score(target, &hay[start + offset], false, use_fuzzy) {
                        Some(distance) => total += distance,
                        None => {
                            qualifies = false;
                            break;
                        }
                    }
                }
                qualifies.then_some(total)
            };
            if let Some(score) = score {
                matches.push(TranscriptMatch {
                    cue_index,
                    word_range: start..start + needle.len(),
                    score,
                });
                start += needle.len();
            } else {
                start += 1;
            }
        }
    }
    matches
}

/// [`search_transcript_words_filtered`] with fuzzy matching always on
/// (T1118): the speaker-prefiltered fuzzy variant of
/// [`search_transcript_words`]. See
/// [`search_transcript_words_fuzzy_filtered`] for the scoring,
/// enumeration (D3), and guardrail semantics; pass
/// `search_transcript_words_fuzzy_filtered(..., false)` for the exact
/// scanner. Pure.
pub fn search_transcript_words_fuzzy(
    cues: &[TranscriptCueView],
    query: &str,
    speaker: Option<&str>,
) -> Vec<TranscriptMatch> {
    search_transcript_words_fuzzy_filtered(cues, query, speaker, true)
}

// ---------------------------------------------------------------------------
// Multi-clip search (T1134): clip/media attribution over the existing
// timeline-global cue list (T1119 design, Phase 1 / Option A)
// ---------------------------------------------------------------------------

/// One multi-clip search hit (T1134): a [`TranscriptMatch`] expanded
/// with the clip/media attribution derived for its cue (see
/// [`build_multi_clip_index`]). One row is emitted per (cue,
/// overlapping clip) attribution, in clip-slice order for that cue.
///
/// - `media_id` / `media_name` / `clip_id` are `None` for a hit whose
///   cue overlaps no clip (a gap/title-card cue): the hit is kept, not
///   dropped — only [`MultiClipScope::PlacedOnly`] drops it.
/// - `cue_index` indexes the cue slice passed to [`search_multi_clip`]
///   (the same slice the index was built from); `cue_id` is its stable
///   companion, since panels sort cues and indices alone go stale.
/// - `word_range` is end-exclusive, following [`TranscriptMatch`]
///   (not the web matcher's inclusive `wordEnd`).
/// - `timeline_*_sec` are the matched words' programme/timeline span
///   clamped to this clip's overlap with the cue, in sanitized seconds
///   (see [`sanitize_sec`]); always `Some` for hits produced by
///   [`search_multi_clip`].
/// - `source_*_sec` are derived source-media seconds for that clamped
///   span (§2.2 of the T1119 design: forward
///   `in_point + fraction * (out_point - in_point)`, reversed
///   `out_point - fraction * span`, `fraction` over the clip's
///   timeline duration). They are `None` when unattributed, or when
///   the clip carries non-empty `speed_keyframes` — the linear map
///   would be wrong there and the hit type has no "estimated" flag,
///   so timeline attribution is kept and source attribution skipped.
///   For a reversed clip `source_start_sec > source_end_sec`.
/// - `speaker` is the cue's sanitized speaker; `score` is `0` (there
///   is no native fuzzy scoring in phase 1).
#[derive(Debug, Clone, PartialEq)]
pub struct MultiClipHit {
    /// Owning asset; `None` = hit not under any clip.
    pub media_id: Option<String>,
    /// Display snapshot resolved from the media library at index-build
    /// time; `None` when unattributed or the media id is unresolved.
    pub media_name: Option<String>,
    /// Specific placement: one media can be placed repeatedly with
    /// different in/out windows, so media alone is not an attribution.
    pub clip_id: Option<String>,
    /// Index into the searched cue slice the hit came from.
    pub cue_index: usize,
    /// Stable companion to `cue_index` (the subtitle id).
    pub cue_id: String,
    /// Word tokens inside the cue, end-exclusive.
    pub word_range: Range<usize>,
    /// Matched-word timeline seconds, clamped to the clip overlap.
    pub timeline_start_sec: Option<f64>,
    pub timeline_end_sec: Option<f64>,
    /// Derived source-media seconds (see the struct docs).
    pub source_start_sec: Option<f64>,
    pub source_end_sec: Option<f64>,
    pub speaker: Option<String>,
    /// `0` = exact/phrase hit in phase 1 (no fuzzy scoring yet).
    pub score: u32,
}

impl MultiClipHit {
    /// Seek destination for the existing transport-seek path:
    /// the hit's timeline start. Programme cues always carry one
    /// (placed or not), so this is `Some` for [`search_multi_clip`]
    /// hits. Pure.
    pub fn seek_target(&self) -> Option<f64> {
        self.timeline_start_sec
    }

    /// Number of word tokens in this hit (`end - start`, saturating
    /// for a hand-built reversed range). Pure.
    pub fn word_count(&self) -> usize {
        self.word_range.end.saturating_sub(self.word_range.start)
    }
}

/// Build-once clip/media attribution for one cue slice (T1134).
///
/// `by_media` maps a media id to the coalesced `cue_index` ranges in
/// the searched cue slice whose cues overlap at least one placement
/// of that media. `hits_by_cue[i]` holds the attribution templates
/// for cue `i` — one per overlapping clip, or a single unattributed
/// template (`media_id`/`clip_id` `None`) when the cue overlaps no
/// clip. Templates carry the cue-level overlap bounds and a
/// full-cue `word_range` placeholder; [`search_multi_clip`] replaces
/// the word range and clamps the time bounds to the actual match.
/// Bare ranges alone are insufficient (one range can span several
/// placements of the same media), hence the parallel per-cue vec.
///
/// Rebuild whenever the cues or clips change: attribution is derived,
/// never persisted, so a stale index silently misattributes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MultiClipIndex {
    pub by_media: HashMap<String, Vec<Range<usize>>>,
    pub hits_by_cue: Vec<Vec<MultiClipHit>>,
}

impl MultiClipIndex {
    /// [`search_multi_clip`] through this index. Pure.
    pub fn search(
        &self,
        cues: &[TranscriptCueView],
        query: &str,
        opts: &MultiClipSearchOptions<'_>,
    ) -> Vec<MultiClipHit> {
        search_multi_clip(cues, self, query, opts)
    }
}

/// Which hits a multi-clip search keeps (T1134), mirroring the web
/// source-transcript panel's "This clip / All clips" scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultiClipScope<'a> {
    /// Every cue / every media.
    All,
    /// Only hits attributed to this media id (web "This clip").
    Media(&'a str),
    /// Only hits attributed to this one clip placement.
    Clip(&'a str),
    /// Drop unattributed hits (`media_id == None`).
    PlacedOnly,
}

/// Search controls for [`search_multi_clip`] (T1134). `context_words`
/// mirrors the web default (4) and is reserved for future snippet
/// rendering: phase-1 hits carry `word_range` + `cue_index` for the
/// caller to slice context itself, so it does not affect results.
#[derive(Debug, Clone, PartialEq)]
pub struct MultiClipSearchOptions<'a> {
    pub scope: MultiClipScope<'a>,
    pub context_words: usize,
    pub limit: usize,
}

impl Default for MultiClipSearchOptions<'_> {
    /// Web defaults: all media, 4 context words, limit 200.
    fn default() -> Self {
        Self {
            scope: MultiClipScope::All,
            context_words: 4,
            limit: 200,
        }
    }
}

/// Sanitized `[start, end]` timeline span of a cue; a cue whose
/// sanitized end is not after its start collapses to a point at its
/// start. Pure.
fn multi_clip_cue_span(cue: &TranscriptCueView) -> (f64, f64) {
    let start = sanitize_sec(cue.start_sec);
    (start, sanitize_sec(cue.end_sec).max(start))
}

/// Sanitized `[start, end]` timeline span of a clip, or `None` when
/// the clip has no usable span (non-finite start/in/out points, or a
/// non-positive/non-finite effective duration). Pure.
fn multi_clip_clip_span(clip: &model::Clip) -> Option<(f64, f64)> {
    let duration = clip.effective_duration();
    if duration <= 0.0
        || !clip.start_time.is_finite()
        || !clip.in_point.is_finite()
        || !clip.out_point.is_finite()
    {
        return None;
    }
    let start = sanitize_sec(clip.start_time);
    let end = start + duration;
    end.is_finite().then_some((start, end))
}

/// Map a timeline time inside `clip` (starting at sanitized
/// `clip_start`, lasting `duration`) to source-media seconds, per
/// the design's linear rule. Returns `None` for speed-keyframed
/// clips (non-empty `speed_keyframes`): the linear map does not
/// apply and presenting it as exact would be wrong. Pure.
fn multi_clip_timeline_to_source(
    clip: &model::Clip,
    clip_start: f64,
    duration: f64,
    timeline_sec: f64,
) -> Option<f64> {
    if clip
        .speed_keyframes
        .as_ref()
        .is_some_and(|keyframes| !keyframes.is_empty())
    {
        return None;
    }
    if duration <= 0.0 || !clip.in_point.is_finite() || !clip.out_point.is_finite() {
        return None;
    }
    let mut fraction = (timeline_sec - clip_start) / duration;
    if fraction < 0.0 {
        fraction = 0.0;
    } else if fraction > 1.0 {
        fraction = 1.0;
    }
    let span = clip.out_point - clip.in_point;
    let reversed = clip.reversed.unwrap_or(false) || clip.speed.is_some_and(|s| s < 0.0);
    let source = if reversed {
        clip.out_point - fraction * span
    } else {
        clip.in_point + fraction * span
    };
    source.is_finite().then_some(source)
}

/// The single unattributed template for a cue overlapping no clip
/// (or for a stale/missing index entry at search time). Pure.
fn multi_clip_unattributed_template(cue: &TranscriptCueView, cue_index: usize) -> MultiClipHit {
    let (start, end) = multi_clip_cue_span(cue);
    MultiClipHit {
        media_id: None,
        media_name: None,
        clip_id: None,
        cue_index,
        cue_id: cue.id.clone(),
        word_range: 0..cue_word_count(cue),
        timeline_start_sec: Some(start),
        timeline_end_sec: Some(end),
        source_start_sec: None,
        source_end_sec: None,
        speaker: cue_sanitized_speaker(cue),
        score: 0,
    }
}

/// Coalesce ascending cue indices into contiguous end-exclusive
/// ranges. Pure.
fn coalesce_cue_ranges(indices: &[usize]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for &index in indices {
        match ranges.last_mut() {
            Some(range) if range.end == index => range.end = index + 1,
            _ => ranges.push(index..index + 1),
        }
    }
    ranges
}

/// Build the [`MultiClipIndex`] for `cues` from timeline `clips`
/// (T1134, Option A): for each cue, find the clips whose timeline
/// span overlaps the cue span, across all clips in slice order.
/// `media_names` resolves display names by media id (unresolved ids
/// yield `None`). Pure; attribution is derived, never persisted.
///
/// Overlap uses sanitized times ([`sanitize_sec`]). A cue overlaps a
/// clip when the cue span and clip span share a positive-length
/// interval, or when the cue is a degenerate point inside the clip.
/// Clips with no usable span (see `multi_clip_clip_span`) attribute
/// nothing. A cue overlapping nothing gets one unattributed
/// template — programme hits over gaps are never dropped here.
pub fn build_multi_clip_index(
    cues: &[TranscriptCueView],
    clips: &[model::Clip],
    media_names: &HashMap<String, String>,
) -> MultiClipIndex {
    let mut hits_by_cue: Vec<Vec<MultiClipHit>> = Vec::with_capacity(cues.len());
    let mut indices_by_media: HashMap<String, Vec<usize>> = HashMap::new();
    for (cue_index, cue) in cues.iter().enumerate() {
        let (cue_start, cue_end) = multi_clip_cue_span(cue);
        let mut templates: Vec<MultiClipHit> = Vec::new();
        for clip in clips {
            let Some((clip_start, clip_end)) = multi_clip_clip_span(clip) else {
                continue;
            };
            let overlap_start = cue_start.max(clip_start);
            let overlap_end = cue_end.min(clip_end);
            let point_cue_inside = cue_start == cue_end
                && overlap_start == overlap_end
                && cue_start >= clip_start
                && cue_start < clip_end;
            if overlap_start >= overlap_end && !point_cue_inside {
                continue;
            }
            let duration = clip.effective_duration();
            templates.push(MultiClipHit {
                media_id: Some(clip.media_id.clone()),
                media_name: media_names.get(&clip.media_id).cloned(),
                clip_id: Some(clip.id.clone()),
                cue_index,
                cue_id: cue.id.clone(),
                word_range: 0..cue_word_count(cue),
                timeline_start_sec: Some(overlap_start),
                timeline_end_sec: Some(overlap_end),
                source_start_sec: multi_clip_timeline_to_source(
                    clip,
                    clip_start,
                    duration,
                    overlap_start,
                ),
                source_end_sec: multi_clip_timeline_to_source(
                    clip,
                    clip_start,
                    duration,
                    overlap_end,
                ),
                speaker: cue_sanitized_speaker(cue),
                score: 0,
            });
        }
        if templates.is_empty() {
            templates.push(multi_clip_unattributed_template(cue, cue_index));
        }
        // Index each media once per cue, even when the cue overlaps
        // several placements of it.
        let mut seen_media: Vec<&str> = Vec::new();
        for template in &templates {
            if let Some(media_id) = template.media_id.as_deref() {
                if !seen_media.contains(&media_id) {
                    seen_media.push(media_id);
                    indices_by_media
                        .entry(media_id.to_string())
                        .or_default()
                        .push(cue_index);
                }
            }
        }
        hits_by_cue.push(templates);
    }
    let by_media = indices_by_media
        .into_iter()
        .map(|(media_id, indices)| (media_id, coalesce_cue_ranges(&indices)))
        .collect();
    MultiClipIndex {
        by_media,
        hits_by_cue,
    }
}

/// Whether `template` passes `scope`. Pure.
fn multi_clip_scope_allows(scope: &MultiClipScope<'_>, template: &MultiClipHit) -> bool {
    match scope {
        MultiClipScope::All => true,
        MultiClipScope::Media(media_id) => template.media_id.as_deref() == Some(*media_id),
        MultiClipScope::Clip(clip_id) => template.clip_id.as_deref() == Some(*clip_id),
        MultiClipScope::PlacedOnly => template.media_id.is_some(),
    }
}

/// Timeline `[start, end]` span of the words in `word_range` inside
/// `cue`: measured/synthetic word times when the cue carries a
/// `words` vec, otherwise proportionally derived over the cue span
/// from the text-token fallback positions the matcher uses. An
/// empty range (or a token-less cue) yields the whole cue span.
/// Pure.
fn matched_word_timeline_span(cue: &TranscriptCueView, word_range: &Range<usize>) -> (f64, f64) {
    let (cue_start, cue_end) = multi_clip_cue_span(cue);
    if !cue.words.is_empty() {
        if word_range.is_empty() {
            return (cue_start, cue_end);
        }
        let last = cue.words.len() - 1;
        let start_index = word_range.start.min(last);
        let end_index = (word_range.end.saturating_sub(1)).min(last).max(start_index);
        let start = sanitize_sec(cue.words[start_index].start_sec);
        let end = sanitize_sec(cue.words[end_index].end_sec).max(start);
        return (start, end);
    }
    let token_count = cue_word_count(cue);
    if token_count == 0 || word_range.is_empty() {
        return (cue_start, cue_end);
    }
    let span = cue_end - cue_start;
    let count = token_count as f64;
    let start_index = word_range.start.min(token_count) as f64;
    let end_index = word_range.end.min(token_count).max(word_range.start) as f64;
    let start = cue_start + span * start_index / count;
    (start, cue_start + span * end_index / count)
}

/// Whether timeline intervals `[a_start, a_end]` and
/// `[b_start, b_end]` overlap. A shared endpoint of two
/// positive-length intervals does not overlap; a degenerate point
/// inside the other interval does. Pure.
fn timeline_intervals_overlap(a_start: f64, a_end: f64, b_start: f64, b_end: f64) -> bool {
    let overlap_start = a_start.max(b_start);
    let overlap_end = a_end.min(b_end);
    overlap_start < overlap_end
        || (overlap_start == overlap_end && (a_start == a_end || b_start == b_end))
}

/// Clamp `value` into `[lo, hi]` (callers guarantee finite bounds
/// with `lo <= hi`). Pure.
fn clamp_timeline_sec(value: f64, lo: f64, hi: f64) -> f64 {
    if value < lo {
        lo
    } else if value > hi {
        hi
    } else {
        value
    }
}

/// Source-media seconds for `timeline_sec` interpolated through a
/// template's endpoint mapping (its source bounds correspond to its
/// timeline bounds; for a reversed clip they descend). `None` when
/// the template carries no usable mapping. Pure.
fn multi_clip_source_at(template: &MultiClipHit, timeline_sec: f64) -> Option<f64> {
    let (timeline_start, timeline_end, source_start, source_end) = (
        template.timeline_start_sec?,
        template.timeline_end_sec?,
        template.source_start_sec?,
        template.source_end_sec?,
    );
    if !timeline_start.is_finite()
        || !timeline_end.is_finite()
        || !source_start.is_finite()
        || !source_end.is_finite()
    {
        return None;
    }
    let fraction = if timeline_end == timeline_start {
        0.0
    } else {
        clamp_timeline_sec(
            (timeline_sec - timeline_start) / (timeline_end - timeline_start),
            0.0,
            1.0,
        )
    };
    let source = source_start + fraction * (source_end - source_start);
    source.is_finite().then_some(source)
}

/// Search `cues` across clips/media (T1134): the existing matcher
/// plus index expansion — no new matcher.
///
/// Pipeline: [`parse_speaker_query`] splits any `speaker:` prefix,
/// [`search_transcript_words_filtered`] finds the cue-anchored word
/// matches (T840 phrase rules, T982 speaker prefilter), and each
/// match is expanded through `index.hits_by_cue` into one
/// [`MultiClipHit`] per attribution template passing `opts.scope`.
/// A speaker-only query (`speaker:Ann`, empty text) has no phrase
/// matches, so that case additionally enumerates the speaker's cues
/// (via [`cue_speaker_matches`]) as full-cue hits. An empty or
/// punctuation-only query yields no hits, exactly like
/// [`search_transcript_words`].
///
/// Per hit, `word_range` is the match's own range; the timeline
/// bounds are the matched words' span clamped to the template's
/// clip overlap, and the source bounds are interpolated through the
/// template's endpoint mapping. An attributed template whose clip
/// overlap does not touch the matched words (a phrase in the other
/// half of a cue straddling a cut) is dropped for that match; a
/// phrase straddling the cut keeps both rows, clamped per side.
///
/// Ordering is timeline order: match order (cue order, then word
/// order), then template (clip-slice) order — the list is truncated
/// to `opts.limit` in that order (`limit == 0` yields no hits).
///
/// `index` must have been built from the same `cues` slice (see
/// [`build_multi_clip_index`]); a missing or cue-id-mismatched entry
/// degrades to a synthesized unattributed hit for that cue rather
/// than misattributing. Pure.
pub fn search_multi_clip(
    cues: &[TranscriptCueView],
    index: &MultiClipIndex,
    query: &str,
    opts: &MultiClipSearchOptions<'_>,
) -> Vec<MultiClipHit> {
    if opts.limit == 0 {
        return Vec::new();
    }
    let (speaker_filter, text_query) = parse_speaker_query(query);
    let mut matches = search_transcript_words_filtered(cues, &text_query, speaker_filter.as_deref());
    if speaker_filter.is_some() && text_query.trim().is_empty() {
        for (cue_index, cue) in cues.iter().enumerate() {
            if cue_speaker_matches(cue, speaker_filter.as_deref()) {
                matches.push(TranscriptMatch {
                    cue_index,
                    word_range: 0..cue_word_count(cue),
                    score: 0,
                });
            }
        }
    }
    let mut hits: Vec<MultiClipHit> = Vec::new();
    for matched in &matches {
        let Some(cue) = cues.get(matched.cue_index) else {
            continue;
        };
        let synthesized;
        let templates: &[MultiClipHit] = match index.hits_by_cue.get(matched.cue_index) {
            Some(templates) if !templates.is_empty() && templates[0].cue_id == cue.id => {
                templates.as_slice()
            }
            _ => {
                synthesized = vec![multi_clip_unattributed_template(cue, matched.cue_index)];
                synthesized.as_slice()
            }
        };
        let (word_start, word_end) = matched_word_timeline_span(cue, &matched.word_range);
        for template in templates {
            if !multi_clip_scope_allows(&opts.scope, template) {
                continue;
            }
            let (timeline_start, timeline_end, source_start, source_end) =
                match (template.timeline_start_sec, template.timeline_end_sec) {
                    (Some(raw_start), Some(raw_end))
                        if raw_start.is_finite() && raw_end.is_finite() =>
                    {
                        let overlap_start = sanitize_sec(raw_start);
                        let overlap_end = sanitize_sec(raw_end).max(overlap_start);
                        if template.media_id.is_some()
                            && !timeline_intervals_overlap(
                                word_start,
                                word_end,
                                overlap_start,
                                overlap_end,
                            )
                        {
                            continue;
                        }
                        let hit_start = clamp_timeline_sec(word_start, overlap_start, overlap_end);
                        let hit_end =
                            clamp_timeline_sec(word_end, overlap_start, overlap_end).max(hit_start);
                        (
                            Some(hit_start),
                            Some(hit_end),
                            multi_clip_source_at(template, hit_start),
                            multi_clip_source_at(template, hit_end),
                        )
                    }
                    _ => (Some(word_start), Some(word_end), None, None),
                };
            hits.push(MultiClipHit {
                media_id: template.media_id.clone(),
                media_name: template.media_name.clone(),
                clip_id: template.clip_id.clone(),
                cue_index: matched.cue_index,
                cue_id: cue.id.clone(),
                word_range: matched.word_range.clone(),
                timeline_start_sec: timeline_start,
                timeline_end_sec: timeline_end,
                source_start_sec: source_start,
                source_end_sec: source_end,
                speaker: cue_sanitized_speaker(cue),
                score: 0,
            });
            if hits.len() >= opts.limit {
                return hits;
            }
        }
    }
    hits
}

/// Build-once project transcript index (T1134): owns the sorted cue
/// views and the [`MultiClipIndex`] built from a whole
/// [`model::Project`], so many searches reuse one attribution build.
///
/// Scope is `project.timeline` only — the seeded programme timeline
/// whose subtitles the transcript panel already searches. Clips and
/// subtitles living in `project.sequences[].timeline` are not
/// included (design open question 6); media names are resolved from
/// `project.media_library`. Rebuild (call [`Self::new`] again) when
/// the project cues/clips change — the index is derived state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TranscriptIndex {
    /// Cue views from `project.timeline.subtitles`, sorted by start
    /// (the panel's seeding order); hit `cue_index`es address this vec.
    pub cues: Vec<TranscriptCueView>,
    pub multi_clip_index: MultiClipIndex,
}

impl TranscriptIndex {
    /// Build from `project.timeline` + `project.media_library`
    /// (see the struct docs for scope). Clips are collected across
    /// all tracks in track order, then clip order. Pure.
    pub fn new(project: &model::Project) -> Self {
        let mut cues = views_from_model(&project.timeline.subtitles);
        sort_cues(&mut cues);
        let clips: Vec<model::Clip> = project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .cloned()
            .collect();
        let media_names: HashMap<String, String> = project
            .media_library
            .items
            .iter()
            .map(|item| (item.id.clone(), item.name.clone()))
            .collect();
        let multi_clip_index = build_multi_clip_index(&cues, &clips, &media_names);
        Self {
            cues,
            multi_clip_index,
        }
    }

    /// Search with default options ([`MultiClipSearchOptions::default`]:
    /// all media, limit 200). Pure.
    pub fn search(&self, query: &str) -> Vec<MultiClipHit> {
        self.search_with_options(query, &MultiClipSearchOptions::default())
    }

    /// Search with explicit scope/limit options (see
    /// [`search_multi_clip`]). Pure.
    pub fn search_with_options(
        &self,
        query: &str,
        opts: &MultiClipSearchOptions<'_>,
    ) -> Vec<MultiClipHit> {
        search_multi_clip(&self.cues, &self.multi_clip_index, query, opts)
    }
}

/// Search a whole project's timeline transcripts across clips/media
/// (T1134): builds a [`TranscriptIndex`] from `project` and searches
/// it with default options. Prefer holding a [`TranscriptIndex`] for
/// repeated queries; this one-shot form builds attribution per call.
/// Pure.
pub fn search_project_transcripts(project: &model::Project, query: &str) -> Vec<MultiClipHit> {
    TranscriptIndex::new(project).search(query)
}

/// [`search_project_transcripts`] with explicit scope/limit options.
/// Pure.
pub fn search_project_transcripts_with_options(
    project: &model::Project,
    query: &str,
    opts: &MultiClipSearchOptions<'_>,
) -> Vec<MultiClipHit> {
    TranscriptIndex::new(project).search_with_options(query, opts)
}

// ---------------------------------------------------------------------------
// Speaker runs: consecutive same-speaker grouping for display/search (T774)
// ---------------------------------------------------------------------------

/// One maximal run of consecutive cues spoken by the same (sanitized)
/// speaker, as produced by [`speaker_runs`].
///
/// `cue_range` indexes the slice passed to [`speaker_runs`] (`start..end`,
/// end exclusive); runs partition that slice in order. `start_sec` /
/// `end_sec` are the sanitized span over the run's cues (minimum sanitized
/// cue start / maximum sanitized cue end — for cues in time order this is
/// simply the first cue's start and the last cue's end). `word_count` is
/// the sum over the run's cues of their word counts: the `words` vec
/// length when present (real timings or the synthetic words from
/// [`TranscriptCueView::from_model`]), falling back to the cue text's
/// whitespace-token count when `words` is empty (e.g. a cue built with
/// [`TranscriptCueView::new`] and no words).
#[derive(Debug, Clone, PartialEq)]
pub struct SpeakerRun {
    /// Sanitized speaker for the whole run; `None` for anonymous speech
    /// (`None`/empty/blank cue speakers all group here).
    pub speaker: Option<String>,
    /// `start..end` (end exclusive) indices into the cue slice the runs
    /// were built from.
    pub cue_range: Range<usize>,
    /// Sanitized start of the run: minimum `sanitize_sec` cue start.
    pub start_sec: f64,
    /// Sanitized end of the run: maximum `sanitize_sec` cue end.
    pub end_sec: f64,
    /// Total words in the run (see the struct docs for the source).
    pub word_count: usize,
}

impl SpeakerRun {
    /// Number of cues in this run (`end - start`, saturating for a
    /// hand-built reversed range). Pure.
    pub fn cue_count(&self) -> usize {
        self.cue_range.end.saturating_sub(self.cue_range.start)
    }

    /// Whether `cue_index` lies in this run's `cue_range`. Pure.
    pub fn contains_cue(&self, cue_index: usize) -> bool {
        self.cue_range.start <= cue_index && cue_index < self.cue_range.end
    }

    /// Run duration in seconds (`end_sec - start_sec`; stored values).
    pub fn duration_sec(&self) -> f64 {
        self.end_sec - self.start_sec
    }
}

/// Words contributed by one cue to a run's `word_count`: `cue.words.len()`
/// when the vec is non-empty (real timings or the synthetic words from
/// [`TranscriptCueView::from_model`]), otherwise the cue text's
/// whitespace-token count — the same tokens `from_model` would synthesize
/// words from, so a cue built via [`TranscriptCueView::new`] with text but
/// no words still counts its spoken words. Blank text with no words
/// counts 0. Pure.
fn cue_word_count(cue: &TranscriptCueView) -> usize {
    if cue.words.is_empty() {
        cue.text.split_whitespace().count()
    } else {
        cue.words.len()
    }
}

/// Sanitized speaker used for grouping one cue: `cue.speaker` through
/// `sanitized_speaker_name`, so `None`, empty, and whitespace-only
/// speakers all become `None` (and group together). Pure.
fn cue_sanitized_speaker(cue: &TranscriptCueView) -> Option<String> {
    cue.speaker.as_deref().and_then(sanitized_speaker_name)
}

/// Fallback speaker label (T1929) returned by [`segment_speaker_label`]
/// and [`cue_speaker_label`] when the segment/cue carries no usable
/// speaker (`None`, empty, or blank after sanitizing).
pub const FALLBACK_SPEAKER_LABEL: &str = "Speaker";

/// Speaker-only display label for a transcribed `segment` (T1929):
/// the segment's speaker through `sanitized_speaker_name` (trimmed;
/// `\r`/`\n` flattened to spaces; casing preserved), or
/// [`FALLBACK_SPEAKER_LABEL`] when `segment.speaker` is `None` or blank
/// after sanitizing. Deliberately speaker-only — the segment text is
/// NOT included (callers wanting a `"{speaker}: {text}"` line format
/// that themselves from this label plus `segment.text`). Works on
/// hand-built unsanitized segments too (the sanitizer runs here, so
/// [`TranscriptSegment::sanitized`] need not have been called). Pure.
pub fn segment_speaker_label(segment: &TranscriptSegment) -> String {
    segment
        .speaker
        .as_deref()
        .and_then(sanitized_speaker_name)
        .unwrap_or_else(|| FALLBACK_SPEAKER_LABEL.to_string())
}

/// Speaker-only display label for a panel `cue` (T1929): the cue's
/// speaker through `sanitized_speaker_name` (via
/// `cue_sanitized_speaker`; trimmed, `\r`/`\n` flattened, casing
/// preserved), or [`FALLBACK_SPEAKER_LABEL`] when `cue.speaker` is
/// `None` or blank after sanitizing. Deliberately speaker-only —
/// the cue text is NOT included (see [`segment_speaker_label`] for
/// the rationale). Pure.
pub fn cue_speaker_label(cue: &TranscriptCueView) -> String {
    cue_sanitized_speaker(cue).unwrap_or_else(|| FALLBACK_SPEAKER_LABEL.to_string())
}

/// Borrowed raw speaker of `cue`, if present (T2127): a trimmed view of
/// the stored `cue.speaker`, or `None` when it is `None`, empty, or
/// blank after trimming. The returned slice borrows from `cue`.
///
/// Deliberately **raw-trim only**: unlike [`cue_speaker_label`] (which
/// returns an owned sanitized `String` via `sanitized_speaker_name`),
/// interior `\r`/`\n` are preserved as-is — no flattening — and there
/// is no [`FALLBACK_SPEAKER_LABEL`] substitution. A borrowed sanitized
/// return is not possible here because sanitizing allocates (it
/// flattens newlines into a fresh `String`); callers needing the
/// sanitized form should use [`cue_speaker_label`]. Pure.
pub fn cue_speaker_if_present(cue: &TranscriptCueView) -> Option<&str> {
    cue.speaker.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// Speaker label to render for a cue, given the previous visible cue's
/// speaker (T2339): `Some(current)` only when the speaker *changes* —
/// i.e. the current speaker sanitizes to `Some(..)` and differs from
/// the previous speaker — so a run of same-speaker cues renders the
/// label once, above its first visible cue, instead of repeating it on
/// every cue/word.
///
/// Both sides are compared after [`sanitized_speaker_name`] (trimmed,
/// `\r`/`\n` flattened; case-sensitive, like [`speaker_runs`]), and a
/// `None`/blank speaker on either side sanitizes to `None`: an unknown
/// current speaker yields `None` (no label at all — deliberately no
/// [`FALLBACK_SPEAKER_LABEL`], matching the panel's existing
/// `None`-run behaviour; there is nothing to dedupe for anonymous
/// speech, and the cue's own timecode header still renders per cue),
/// while a blank previous speaker counts as "no previous speaker", so
/// the next named speaker always labels. A speaker returning after a
/// different (or anonymous) cue labels again — runs are maximal, not
/// global. The returned slice is `current_speaker` unchanged (pass
/// already-sanitized speakers, e.g. from `cue_sanitized_speaker` /
/// [`speaker_runs`], when the slice is shown verbatim). Pure.
pub fn speaker_label_for<'a>(
    prev_speaker: Option<&'a str>,
    current_speaker: Option<&'a str>,
) -> Option<&'a str> {
    let current = current_speaker.and_then(sanitized_speaker_name)?;
    let prev = prev_speaker.and_then(sanitized_speaker_name);
    if prev.as_deref() == Some(current.as_str()) {
        None
    } else {
        Some(current_speaker?)
    }
}

/// Group `cues` into maximal consecutive same-speaker [`SpeakerRun`]s,
/// for display/search grouping.
///
/// Semantics:
/// - **Slice order is preserved; cues are NOT sorted.** Runs follow the
///   order cues are stored in `cues`, and each run's `cue_range` indexes
///   that slice. Callers wanting time order pass time-sorted cues (as
///   [`TranscriptPanelState::new`] / [`TranscriptPanelState::from_model`]
///   already store them). A speaker returning later starts a new run:
///   `A A B A` yields 3 runs.
/// - Speakers are compared after sanitizing with
///   `sanitized_speaker_name` (trimmed; `\r`/`\n` flattened to spaces):
///   `" Ada "` and `"Ada"` group together, while comparison is
///   case-sensitive (`"ada"` != `"Ada"`). Cues with no speaker (`None`),
///   a blank speaker, or an empty string all sanitize to `None`, group
///   together, and are labeled `None` on the run.
/// - `start_sec`/`end_sec` are the sanitized span over the run's cues
///   (minimum cue start, maximum cue end via `sanitize_sec`); for
///   time-ordered cues this is the first cue's start through the last
///   cue's end.
/// - `word_count` sums the per-cue word count over the run: words-vec
///   length when present (real or synthetic), else the text token count.
///
/// Empty input yields no runs. Pure; does not mutate or reorder `cues`,
/// and does not affect SRT/VTT export or seek targets.
pub fn speaker_runs(cues: &[TranscriptCueView]) -> Vec<SpeakerRun> {
    let mut runs: Vec<SpeakerRun> = Vec::new();
    for (index, cue) in cues.iter().enumerate() {
        let speaker = cue_sanitized_speaker(cue);
        let start_sec = sanitize_sec(cue.start_sec);
        let end_sec = sanitize_sec(cue.end_sec);
        let word_count = cue_word_count(cue);
        if let Some(last) = runs.last_mut() {
            if last.speaker == speaker {
                last.cue_range.end = index + 1;
                if start_sec < last.start_sec {
                    last.start_sec = start_sec;
                }
                if end_sec > last.end_sec {
                    last.end_sec = end_sec;
                }
                last.word_count += word_count;
                continue;
            }
        }
        runs.push(SpeakerRun {
            speaker,
            cue_range: index..index + 1,
            start_sec,
            end_sec,
            word_count,
        });
    }
    runs
}

/// Index into `runs` of the run containing `cue_index`, or `None` when
/// no run contains it (empty `runs`, `cue_index` past the last run's
/// end, before the first run's start, or in a gap between hand-built
/// ranges).
///
/// Binary search (`partition_point` on `cue_range.start`), so `runs`
/// must be ordered by `cue_range.start` ascending — as [`speaker_runs`]
/// yields: contiguous, non-empty ranges partitioning the cue slice in
/// order. Runs produced by `speaker_runs` therefore resolve every cue
/// index in bounds and `None` exactly for out-of-bounds indices. Pure.
pub fn run_index_for_cue(runs: &[SpeakerRun], cue_index: usize) -> Option<usize> {
    let candidate = runs.partition_point(|run| run.cue_range.start <= cue_index);
    if candidate == 0 {
        return None;
    }
    let run_index = candidate - 1;
    match runs.get(run_index) {
        Some(run) if run.contains_cue(cue_index) => Some(run_index),
        _ => None,
    }
}

/// Per-speaker cue counts (T2064): one `(speaker, cue_count)` pair per
/// distinct speaker over **all** cues in `cues`. Unlike the export
/// builders there is no text/timing selection (`selectable_cues`) and
/// no sorting of the input: every cue in the slice is counted exactly
/// once, in whatever order given.
///
/// The grouping key is the cue's speaker through
/// `sanitized_speaker_name` (trimmed; `\r`/`\n` flattened to spaces;
/// casing preserved, so grouping is case-sensitive: `" Ada "` groups
/// with `"Ada"`, but `"ada"` does not), with `None`, empty, and
/// whitespace-only speakers grouped together under
/// [`FALLBACK_SPEAKER_LABEL`] — the same label [`cue_speaker_label`]
/// returns. A speaker literally sanitizing to that label therefore
/// shares the fallback group. (Unlike [`speaker_runs`], where the
/// anonymous group is labeled `None`, the fallback group is labeled
/// here.)
///
/// Ordering (documented tie-break): **count descending, then speaker
/// name ascending** (`String` lexicographic order). Speaker names are
/// unique in the result, so this is a total order and the output is
/// deterministic regardless of slice order. Empty input yields an
/// empty vec. Pure; does not mutate or reorder `cues`.
pub fn cue_speaker_counts(cues: &[TranscriptCueView]) -> Vec<(String, usize)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for cue in cues {
        let speaker = cue
            .speaker
            .as_deref()
            .and_then(sanitized_speaker_name)
            .unwrap_or_else(|| FALLBACK_SPEAKER_LABEL.to_string());
        *counts.entry(speaker).or_insert(0) += 1;
    }
    let mut sorted: Vec<(String, usize)> = counts.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    sorted
}

/// Dominant (most frequent) speaker over `cues` (T2064): the speaker
/// of the first pair of [`cue_speaker_counts`], i.e. the highest cue
/// count, with ties broken by speaker name ascending (see
/// [`cue_speaker_counts`] for the grouping/sanitizing rules). Returns
/// `None` for an empty slice. Pure.
pub fn dominant_speaker(cues: &[TranscriptCueView]) -> Option<String> {
    cue_speaker_counts(cues)
        .into_iter()
        .next()
        .map(|(speaker, _count)| speaker)
}

/// Indices of the cues spoken by `speaker` (T2108): indices into
/// `cues`, in slice order, of every cue whose speaker equals the
/// query speaker after both sides are sanitized with
/// `sanitized_speaker_name` (trimmed; `\r`/`\n` flattened to spaces).
///
/// Comparison is exact equality of the sanitized names, preserving
/// case: `" Ada "` matches `"Ada"`, but `"ada"` does not, and `"Ada"`
/// does not match `"Ada Lovelace"` (no substring matching). A blank
/// query (empty or whitespace-only, sanitizing to `None`) is *not*
/// "no restriction" here — unlike [`cue_speaker_matches`] — it
/// matches only the anonymous cues: those whose sanitized speaker
/// is `None` (`speaker` is `None`, empty, or whitespace-only).
/// Conversely, a non-blank query never matches an anonymous cue.
/// Unknown speakers and empty input yield an empty vec. Pure; does
/// not mutate or reorder `cues`.
pub fn cue_indices_for_speaker(cues: &[TranscriptCueView], speaker: &str) -> Vec<usize> {
    let wanted = sanitized_speaker_name(speaker);
    cues.iter()
        .enumerate()
        .filter(|(_, cue)| cue_sanitized_speaker(cue) == wanted)
        .map(|(index, _)| index)
        .collect()
}

/// References to the cues spoken by `speaker` (T2108), in slice
/// order: the [`cue_indices_for_speaker`] delegation mapped back to
/// references into `cues`, so the sanitized equality, case, and
/// blank-query-matches-anonymous-cues rules are identical (see that
/// function). Pure; does not mutate or reorder `cues`.
pub fn cues_for_speaker<'a>(
    cues: &'a [TranscriptCueView],
    speaker: &str,
) -> Vec<&'a TranscriptCueView> {
    cue_indices_for_speaker(cues, speaker)
        .into_iter()
        .map(|index| &cues[index])
        .collect()
}

// ---------------------------------------------------------------------------
// Export: pure SRT / WebVTT / plain-text string builders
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

/// Project transcript cues onto caption cues for the captions-module
/// exporters (T1903): field-for-field via
/// `crate::captions::CaptionCueView::new(start_sec, end_sec, text,
/// speaker)`. `id`, `language`, `words`, and `has_word_timing` have no
/// counterpart on [`crate::captions::CaptionCueView`] and are dropped;
/// the cue `text` is the export payload, never a `words` join. Pure.
fn caption_cues_from_transcript(
    cues: &[TranscriptCueView],
) -> Vec<crate::captions::CaptionCueView> {
    cues.iter()
        .map(|cue| {
            crate::captions::CaptionCueView::new(
                cue.start_sec,
                cue.end_sec,
                cue.text.clone(),
                cue.speaker.clone(),
            )
        })
        .collect()
}

/// Serialize transcript cues as SRT via the captions-module exporter
/// (T1903): maps each cue to a [`crate::captions::CaptionCueView`] (see
/// `caption_cues_from_transcript`) and delegates unchanged to
/// `crate::captions::to_srt` (T1661), so cue selection, sorting,
/// timestamps, and speaker handling are exactly that builder's. In
/// particular a non-blank speaker becomes a lossy `Speaker: ` plain-text
/// prefix (trimmed, CR/LF flattened) — unlike [`build_srt`], which omits
/// speakers by default; `captions::parse_srt` does not recover the
/// prefix as `speaker`. No selectable cues yields `""`. Pure; writes no
/// files.
pub fn transcript_cues_to_srt(cues: &[TranscriptCueView]) -> String {
    crate::captions::to_srt(&caption_cues_from_transcript(cues))
}

/// Serialize transcript cues as WebVTT via the captions-module exporter
/// (T1903): maps each cue to a [`crate::captions::CaptionCueView`] (see
/// `caption_cues_from_transcript`) and delegates unchanged to
/// `crate::captions::to_vtt` (T1661), so cue selection, sorting,
/// timestamps, escaping, and speaker handling are exactly that
/// builder's. In particular a non-blank speaker wraps the payload in a
/// `<v Speaker>` voice tag (CR/LF flattened and `&`/`<`/`>` escaped, but
/// the name is *not* trimmed by the captions builder — unlike
/// [`build_vtt`]/`sanitized_speaker_name`), which `captions::parse_vtt`
/// recovers as `speaker`. No selectable cues yields `"WEBVTT\n\n"`.
/// Pure; writes no files.
pub fn transcript_cues_to_vtt(cues: &[TranscriptCueView]) -> String {
    crate::captions::to_vtt(&caption_cues_from_transcript(cues))
}

/// Build a plain-text transcript from `cues`: one entry per selectable cue
/// (same selection/sort as [`build_srt`] via `selectable_cues` — blank
/// text and cues whose sanitized end is not after their start are
/// skipped), each line terminated by `\n`; an empty selection yields `""`.
///
/// Line shape by flags:
///
/// - `include_timestamps && include_speakers`: `[HH:MM:SS] Speaker: text`
/// - `include_timestamps` only: `[HH:MM:SS] text`
/// - `include_speakers` only: `Speaker: text`
/// - neither: `text`
///
/// The timestamp is the cue's (sanitized) start as whole-second
/// `HH:MM:SS` in brackets, matching the leading layout the web timed
/// plain-text import parser accepts (`[00:01:02] …` in
/// `packages/core/src/captions/plain-transcript.ts`; web ships that
/// parser only, no TXT exporter, so this output is shaped to round-trip
/// through it). The speaker prefix uses the same sanitizer as the SRT
/// builder (trimmed; `\r`/`\n` flattened to spaces, so a speaker name
/// stays on the cue's single prefix line); a speaker blank after
/// sanitizing gets no prefix even when `include_speakers` is set. Cue
/// text goes through `collapse_blank_lines` like SRT/VTT (blank lines
/// dropped; remaining internal line breaks preserved after the prefix).
///
/// Word-timing deliberation: the cue's `text` is always used — never a
/// `words` join — even for cues with measured `words`
/// (`has_word_timing: true`). The cue text is the canonical payload the
/// SRT/VTT builders emit; word joins can differ in punctuation/spacing
/// and may be synthetic evenly-spaced timings (see
/// [`TranscriptCueView::from_model`]). Pure; writes no files.
pub fn build_txt(
    cues: &[TranscriptCueView],
    include_timestamps: bool,
    include_speakers: bool,
) -> String {
    let mut out = String::new();
    for cue in selectable_cues(cues) {
        let body = collapse_blank_lines(&cue.text);
        if include_timestamps {
            out.push_str(&format!("[{}] ", format_txt_timestamp(cue.start_sec)));
        }
        if include_speakers {
            if let Some(speaker) = cue
                .speaker
                .as_deref()
                .and_then(sanitized_speaker_name)
            {
                out.push_str(&format!("{speaker}: "));
            }
        }
        out.push_str(&body);
        out.push('\n');
    }
    out
}

/// Build a plain-text transcript directly from persistence-model
/// subtitles. See [`build_txt`]. Pure.
pub fn build_txt_from_model(
    subtitles: &[model::Subtitle],
    include_timestamps: bool,
    include_speakers: bool,
) -> String {
    build_txt(
        &views_from_model(subtitles),
        include_timestamps,
        include_speakers,
    )
}

/// One `[{mm:ss.s}] …` line for [`transcript_cues_to_txt`] /
/// [`transcript_segment_to_txt`], without its trailing newline: the
/// timestamp is `crate::preview::format_timecode(start_sec)`
/// (`mm:ss.s`; minutes may exceed 59, and that helper sanitizes
/// negative/non-finite input), the speaker segment (`{speaker}: `) is
/// present only when `speaker` survives `sanitized_speaker_name`
/// (trimmed; `\r`/`\n` flattened to spaces — so `None`, empty, and
/// whitespace-only speakers are omitted entirely, never replaced with
/// a fallback label), and the text is trimmed with every `\r`/`\n`
/// replaced by a space (each character is replaced individually, so a
/// `\r\n` pair yields two spaces, matching `sanitized_speaker_name`).
/// Returns `None` when the text is blank after trimming. Pure.
fn txt_line(start_sec: f64, speaker: Option<&str>, text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let text = trimmed.replace(['\r', '\n'], " ");
    let stamp = crate::preview::format_timecode(start_sec);
    match speaker.and_then(sanitized_speaker_name) {
        Some(speaker) => Some(format!("[{stamp}] {speaker}: {text}")),
        None => Some(format!("[{stamp}] {text}")),
    }
}

/// Serialize `cues` as a plain-text transcript (T2022): one
/// `[{mm:ss.s}] {speaker}: {text}` line per selectable cue (same
/// selection/sort as [`build_srt`] via `selectable_cues` — blank text
/// and cues whose sanitized end is not after their start are skipped),
/// each line terminated by `\n`; an empty selection yields `""`. The
/// `{speaker}: ` segment is omitted when the cue's speaker is `None`
/// or blank after sanitizing (see `txt_line` for the timestamp format
/// and the trimmed, CR/LF-flattened text rule). Unlike [`build_txt`]
/// (optional whole-second `HH:MM:SS` timestamps/speakers, internal
/// line breaks preserved), this builder always emits the one-decimal
/// `mm:ss.s` timestamp, always emits a surviving speaker, and flattens
/// the text onto a single line. The cue `text` is always used — never
/// a `words` join — even for cues with measured `words`. Pure; writes
/// no files.
pub fn transcript_cues_to_txt(cues: &[TranscriptCueView]) -> String {
    let mut out = String::new();
    for cue in selectable_cues(cues) {
        if let Some(line) = txt_line(cue.start_sec, cue.speaker.as_deref(), &cue.text) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// Serialize backend `segments` as a plain-text transcript (T2022):
/// the same `[{mm:ss.s}] {speaker}: {text}` lines as
/// [`transcript_cues_to_txt`] (see `txt_line` for the timestamp,
/// speaker-omission, and trimmed/CR-LF-flattened text rules), mapped
/// directly from each segment's `start_sec`/`speaker`/`text` fields.
/// Segments are emitted in slice order — no sorting, and `end_sec` is
/// not consulted (the line carries only the start) — unlike
/// [`segments_to_cues`], which sanitizes, drops, and sorts. Segments
/// whose text is blank after trimming are skipped; an empty input (or
/// all-blank text) yields `""`. Each line is terminated by `\n`.
/// Pure; writes no files.
pub fn transcript_segment_to_txt(segments: &[TranscriptSegment]) -> String {
    let mut out = String::new();
    for segment in segments {
        if let Some(line) =
            txt_line(segment.start_sec, segment.speaker.as_deref(), &segment.text)
        {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Transcription backend seam (T688): trait + honest not-wired backend
// ---------------------------------------------------------------------------
//
// The panel's real backend is
// [`crate::whisper_sidecar::WhisperSidecarBackend`] (T1062): it spawns
// the whisper.cpp `whisper-cli` binary as a subprocess — no linking
// needed — and validates the model before spawning. Remaining work
// still to land: (b) model acquisition/management — downloading or
// locating a Whisper model file (`model_path` in
// [`TranscribeRequest`] / the panel's `whisper_model_path`), and (c)
// audio extraction — decoding the project's audio to the WAV format
// the backend consumes (candidate: the export-core decode path) plus
// threading/cancellation around the potentially long inference.
// [`NotWiredTranscriber`] remains as a pub-API placeholder whose every
// attempt fails with [`TranscribeError::NotWired`]; no segments are
// ever synthesized by it.

/// One transcribed segment as returned by a [`Transcriber`] backend:
/// a time span plus its text (and speaker, when diarization produced
/// one). This is the backend's output shape, distinct from the panel's
/// [`TranscriptCueView`]; use [`segments_to_cues`] to map between them.
///
/// Sanitizing rule (see [`TranscriptSegment::sanitized`]): times go
/// through the module's `sanitize_sec` (negative/non-finite become
/// `0.0`), text is trimmed, speaker is cleaned via
/// `sanitized_speaker_name` (blank becomes `None`), and a segment whose
/// sanitized end is not strictly after its start, or whose text is
/// blank, is **dropped** (`None`) rather than clamped — clamping would
/// invent a duration the backend never reported.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TranscriptSegment {
    pub start_sec: f64,
    pub end_sec: f64,
    pub text: String,
    pub speaker: Option<String>,
}

impl TranscriptSegment {
    /// Sanitizing constructor: returns `None` when the segment does not
    /// survive sanitizing (blank text, or sanitized end <= start; see
    /// [`Self::sanitized`]).
    pub fn new(
        start_sec: f64,
        end_sec: f64,
        text: impl Into<String>,
        speaker: Option<String>,
    ) -> Option<Self> {
        Self {
            start_sec,
            end_sec,
            text: text.into(),
            speaker,
        }
        .sanitized()
    }

    /// A sanitized copy of this segment, or `None` when it must be
    /// dropped: text blank after trimming, or sanitized end not
    /// strictly after sanitized start. Times are cleaned with the
    /// module's `sanitize_sec` rule (negative/non-finite become `0.0`,
    /// so e.g. a `NaN` start with a valid end becomes `0.0` while a
    /// `NaN` end becomes `0.0` and then drops the segment). Text is
    /// trimmed (internal whitespace/newlines preserved); speaker is
    /// trimmed with `\r`/`\n` flattened to spaces, blank becomes
    /// `None`. Pure.
    pub fn sanitized(&self) -> Option<Self> {
        let start_sec = sanitize_sec(self.start_sec);
        let end_sec = sanitize_sec(self.end_sec);
        let text = self.text.trim().to_string();
        if text.is_empty() || end_sec <= start_sec {
            return None;
        }
        Some(Self {
            start_sec,
            end_sec,
            text,
            speaker: self
                .speaker
                .as_deref()
                .and_then(sanitized_speaker_name),
        })
    }

    /// Whether this segment survives sanitizing (see [`Self::sanitized`]).
    pub fn is_valid(&self) -> bool {
        self.sanitized().is_some()
    }
}

/// Index of the first segment whose sanitized `[start, end)` span
/// contains `time_sec`, or `None` (T2080). This is the
/// [`TranscriptSegment`] counterpart of [`cue_index_at_playhead`] /
/// [`word_index_at_playhead`] for the view types: a boundary time
/// belongs to the *next* segment, a time before the first segment, in
/// a gap, or at/after the last segment's end matches nothing, and
/// when segments overlap the first match in slice order wins (the
/// slice is not sorted; linear scan, like the playhead helpers).
///
/// Each segment is sanitized via [`TranscriptSegment::sanitized`]
/// (times through `sanitize_sec`: negative/non-finite become `0.0`)
/// before its span is tested. Segments that do not survive
/// sanitizing are **skipped** — the scan continues past them to
/// later segments — which covers stored times that are degenerate
/// after sanitizing (sanitized end <= start, e.g. an inverted or
/// zero-length span, or a `NaN`/infinite end collapsing to `0.0`) as
/// well as blank-text segments; the returned index is always into
/// the original `segments` slice. Note the `sanitize_sec` rule cuts
/// both ways: a `NaN`/negative *start* sanitizes to `0.0`, so such a
/// segment can still match `[0.0, end)` when it survives.
///
/// `time_sec` itself is **not** sanitized: a non-finite time
/// (`NaN`/±∞) always yields `None`, and a negative time matches
/// nothing (sanitized starts are never below `0.0`). Pure.
pub fn segment_index_at_time(segments: &[TranscriptSegment], time_sec: f64) -> Option<usize> {
    if !time_sec.is_finite() {
        return None;
    }
    segments.iter().position(|segment| {
        segment
            .sanitized()
            .is_some_and(|clean| clean.start_sec <= time_sec && time_sec < clean.end_sec)
    })
}

/// What a transcription attempt needs: the WAV file to transcribe and
/// the optional language / model overrides. Paths stay plain strings so
/// the trait stays storage-agnostic (same choice as voiceover's
/// `RecordedTake.path`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TranscribeRequest {
    /// WAV file to transcribe (trimmed by [`Self::new`]; `""` when
    /// unset, which a real backend must report as
    /// [`TranscribeError::AudioMissing`]).
    pub wav_path: String,
    /// BCP-47 language override; `None` = backend auto-detect.
    pub language: Option<String>,
    /// Whisper model file; `None` = let the backend pick its default
    /// model. A configured-but-missing path must surface as
    /// [`TranscribeError::ModelMissing`].
    pub model_path: Option<String>,
}

impl TranscribeRequest {
    /// Sanitizing constructor: `wav_path` is trimmed, `language` and
    /// `model_path` are trimmed with blank becoming `None`.
    pub fn new(
        wav_path: impl Into<String>,
        language: Option<String>,
        model_path: Option<String>,
    ) -> Self {
        Self {
            wav_path: wav_path.into().trim().to_string(),
            language: sanitize_optional(&language),
            model_path: sanitize_optional(&model_path),
        }
    }

    /// A sanitized copy of this request (see [`Self::new`]); backends
    /// should work from this so struct-literal requests with padded or
    /// blank fields behave the same as constructor-built ones. Pure.
    pub fn sanitized(&self) -> Self {
        Self::new(
            self.wav_path.clone(),
            self.language.clone(),
            self.model_path.clone(),
        )
    }
}

/// Typed transcription failure. `code()` gives the stable native
/// machine code for logging/UI branching; the wrapped string is the
/// human-readable detail (a generic fallback is shown when blank).
#[derive(Debug, Clone, PartialEq)]
pub enum TranscribeError {
    /// No transcription backend is wired yet (see
    /// [`NotWiredTranscriber`]); the message names the missing pieces.
    NotWired(String),
    /// The configured Whisper model file is missing/unusable.
    ModelMissing(String),
    /// The WAV file to transcribe is missing/unusable.
    AudioMissing(String),
    /// Any other backend failure (decode, inference, IO, ...).
    Failed(String),
}

impl TranscribeError {
    /// Stable native machine code for logging/UI branching.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotWired(_) => "not-wired",
            Self::ModelMissing(_) => "model-missing",
            Self::AudioMissing(_) => "audio-missing",
            Self::Failed(_) => "failed",
        }
    }

    /// The wrapped detail message, as stored (may be blank; `Display`
    /// substitutes a generic fallback for blank messages).
    pub fn message(&self) -> &str {
        match self {
            Self::NotWired(message)
            | Self::ModelMissing(message)
            | Self::AudioMissing(message)
            | Self::Failed(message) => message,
        }
    }
}

impl fmt::Display for TranscribeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotWired(message) => {
                if message.trim().is_empty() {
                    write!(f, "{NOT_WIRED_TRANSCRIBE_MESSAGE}")
                } else {
                    write!(f, "{message}")
                }
            }
            Self::ModelMissing(message) => {
                if message.trim().is_empty() {
                    write!(f, "Whisper model file was not found.")
                } else {
                    write!(f, "{message}")
                }
            }
            Self::AudioMissing(message) => {
                if message.trim().is_empty() {
                    write!(f, "Audio file was not found.")
                } else {
                    write!(f, "{message}")
                }
            }
            Self::Failed(message) => {
                if message.trim().is_empty() {
                    write!(f, "Transcription failed.")
                } else {
                    write!(f, "{message}")
                }
            }
        }
    }
}

impl std::error::Error for TranscribeError {}

/// Backend-agnostic transcription seam. Every method is object-safe,
/// so `Box<dyn Transcriber>` works and the app/panel can hold whichever
/// backend is wired. Implementations must return sanitized-or-dropped
/// segments honestly: failing (not fabricating segments) when the
/// model or audio is missing — see [`TranscribeError`]. The real
/// backend is [`crate::whisper_sidecar::WhisperSidecarBackend`];
/// remaining follow-ups (model acquisition, audio extraction to WAV)
/// are listed at the top of this section.
pub trait Transcriber: Send + Sync {
    /// Short backend name for display/logging, e.g. `"whisper (not wired)"`.
    fn name(&self) -> &str;
    /// Transcribe `req.wav_path` (ideally via `req.sanitized()`) into
    /// segments. Err on not-wired, missing model/audio, or failure.
    fn transcribe(
        &self,
        req: &TranscribeRequest,
    ) -> Result<Vec<TranscriptSegment>, TranscribeError>;
}

/// Honest placeholder message for the not-wired backend: names both
/// missing pieces (the whisper.cpp/rten lane and a model file) so the
/// failure is actionable rather than a dead end.
pub const NOT_WIRED_TRANSCRIBE_MESSAGE: &str = "Whisper transcription is not wired yet: \
    the whisper.cpp/rten backend lane is not linked and no Whisper model file is \
    loaded, so no audio was transcribed and no segments were produced.";

/// Honest placeholder transcriber, retained as pub API: every attempt
/// fails with [`TranscribeError::NotWired`]. The panel no longer
/// constructs it (it wires
/// [`crate::whisper_sidecar::WhisperSidecarBackend`] since T1062), but
/// it stays available for callers/tests that want the not-wired
/// behaviour. Never pretends segments were produced.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotWiredTranscriber;

impl Transcriber for NotWiredTranscriber {
    fn name(&self) -> &str {
        "whisper (not wired)"
    }

    fn transcribe(
        &self,
        _req: &TranscribeRequest,
    ) -> Result<Vec<TranscriptSegment>, TranscribeError> {
        Err(TranscribeError::NotWired(
            NOT_WIRED_TRANSCRIBE_MESSAGE.to_string(),
        ))
    }
}

/// Map backend segments to panel cue views.
///
/// Semantics: each segment is sanitized first (see
/// [`TranscriptSegment::sanitized`]); segments that do not survive
/// (blank text, or sanitized end <= start — including `NaN` ends) are
/// **dropped**. Survivors are sorted by start, then end (stable for
/// ties). **Overlaps are kept as-is**: a cue is never truncated or
/// shifted to avoid overlapping its neighbour — the segment timings
/// are the backend's measured output and downstream exporters already
/// sort/select independently. Ids are deterministic
/// `"transcribed-1"`, `"transcribed-2"`, ... in sorted order (callers
/// appending more than once, e.g. [`apply_transcription`], de-duplicate
/// against existing cues). Words are the module's synthetic
/// evenly-spaced words (`has_word_timing: false`) — segments carry no
/// word timings. Speaker passes through (sanitized); language is
/// `None` (segments carry none). Pure; never panics on bad input.
pub fn segments_to_cues(segments: &[TranscriptSegment]) -> Vec<TranscriptCueView> {
    let mut sanitized: Vec<TranscriptSegment> =
        segments.iter().filter_map(|segment| segment.sanitized()).collect();
    sanitized.sort_by(|a, b| {
        a.start_sec
            .partial_cmp(&b.start_sec)
            .unwrap_or(Ordering::Equal)
            .then_with(|| {
                a.end_sec
                    .partial_cmp(&b.end_sec)
                    .unwrap_or(Ordering::Equal)
            })
    });
    sanitized
        .iter()
        .enumerate()
        .map(|(index, segment)| TranscriptCueView {
            id: format!("transcribed-{}", index + 1),
            start_sec: segment.start_sec,
            end_sec: segment.end_sec,
            text: segment.text.clone(),
            speaker: segment.speaker.clone(),
            language: None,
            words: synthetic_words(&segment.text, segment.start_sec, segment.end_sec),
            has_word_timing: false,
        })
        .collect()
}

/// Append transcribed `segments` to `state`'s cues, then re-sort all
/// cues by start. Returns the number of cues actually added (segments
/// dropped by sanitizing do not count).
///
/// Selection safety: appending + sorting shifts cue indices, so when
/// at least one cue is added the word selection is cleared (a stale
/// `(cue_index, word_index)` could otherwise point at a different
/// word), the playhead-sync cue (`last_sync_cue`, T1732) is cleared for
/// the same reason (the next playhead render recomputes it and scrolls
/// once), the search-match cursor/cache are invalidated for the same
/// reason, and any previous transcribe error is cleared while a
/// `transcribe_message` records the added count. When nothing is
/// added, state — including the selection and any status message — is
/// left untouched. New cue ids are de-duplicated against the cues
/// already present, so applying the same segments twice does not
/// produce duplicate ids. Pure state update.
pub fn apply_transcription(
    state: &mut TranscriptPanelState,
    segments: &[TranscriptSegment],
) -> usize {
    let mut mapped = segments_to_cues(segments);
    if mapped.is_empty() {
        return 0;
    }
    for index in 0..mapped.len() {
        let base = mapped[index].id.clone();
        let mut suffix = 2;
        while state.cues.iter().any(|cue| cue.id == mapped[index].id)
            || mapped[..index].iter().any(|cue| cue.id == mapped[index].id)
        {
            mapped[index].id = format!("{base}-{suffix}");
            suffix += 1;
        }
    }
    let added = mapped.len();
    state.cues.extend(mapped);
    sort_cues(&mut state.cues);
    state.selected_word = None;
    state.last_sync_cue = None;
    state.invalidate_search_matches();
    state.transcribe_error = None;
    state.transcribe_message = Some(format!("Added {added} transcribed cue(s)."));
    added
}

// ---------------------------------------------------------------------------
// Measured word timings (T1833, T1732 follow-up): Whisper segment
// words -> model subtitle words.
// ---------------------------------------------------------------------------

/// Map one segment's measured Whisper word timings to persistence-model
/// words (T1833): `words` is the actual word shape carried by
/// [`crate::whisper_sidecar::SegmentWithWords`] — a tuple per word,
/// `(text, start_sec, end_sec)` — and each surviving tuple becomes a
/// [`model::SubtitleWord`] (`text` / `start_time` / `end_time`, empty
/// `extra`).
///
/// Sanitizing, in input order (the output is never re-sorted, so
/// overlapping or out-of-order measured words stay exactly as
/// reported):
/// - text is trimmed and blank-after-trimming words are dropped
///   (interior whitespace is preserved);
/// - start/end each pass through [`sanitize_sec`] (negative or
///   non-finite becomes `0.0`) — so e.g. a negative or `NaN` start
///   becomes `0.0` and survives when the end is after it, while a
///   `NaN`/infinite end becomes `0.0` and drops below;
/// - words whose sanitized end is not strictly after their start are
///   dropped (never clamped — no duration is invented, matching
///   [`TranscriptSegment::sanitized`]).
///
/// Words are not checked against any cue/segment span here; span
/// coherence is the backend's measured output and the caller's
/// placement logic. Pure.
pub fn subtitle_words_from_timed_words(
    words: &[(String, f64, f64)],
) -> Vec<model::SubtitleWord> {
    words
        .iter()
        .filter_map(|(text, start_sec, end_sec)| {
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            let start_time = sanitize_sec(*start_sec);
            let end_time = sanitize_sec(*end_sec);
            if end_time <= start_time {
                return None;
            }
            Some(model::SubtitleWord {
                text: text.to_string(),
                start_time,
                end_time,
                extra: BTreeMap::new(),
            })
        })
        .collect()
}

/// Attach measured Whisper word timings to model subtitles **by
/// index** (T1833): segment `i`'s words are mapped with
/// [`subtitle_words_from_timed_words`] and stored as
/// `subtitles[i].words`, replacing whatever words the subtitle
/// carried. Only the `words` field is mutated — cue id/text/times and
/// every other field are untouched. Returns the number of subtitles
/// that actually received (non-empty) measured words.
///
/// Index pairing is the whole contract, and keeping the two slices
/// aligned is the caller's job: `subtitles[i]` must be the cue built
/// from `segments[i]` (e.g. both taken in `transcribe_with_words`
/// output order, before any sorting — note [`segments_to_cues`]
/// sorts, so a slice built through it no longer aligns with raw
/// segment order unless the segments were sorted the same way).
/// There is deliberately no text/time matching or fuzzy pairing:
/// a mismatched pairing is a caller bug, not something to guess
/// around.
///
/// Mismatch handling: only the first `min(subtitles.len(),
/// segments.len())` indices are considered. Subtitles beyond
/// `segments.len()` are left completely untouched (any existing
/// `words` preserved); segments beyond `subtitles.len()` are
/// ignored. Within the paired range, a segment with no surviving
/// words (empty list, or every word dropped by
/// [`subtitle_words_from_timed_words`]) leaves its subtitle untouched
/// — prior `words`, if any, are preserved — does not count toward
/// the return value, and does **not** shift later pairings: segment
/// `i` still pairs with subtitle `i`. Pure state update.
///
/// App-side worker follow-up (not wired here; this module is
/// state-only): switch the worker from the trait `transcribe()`
/// path — which drops the measured words — to
/// `transcribe_with_words`, carry `Vec<SegmentWithWords>` back over
/// the channel, build the plain segments for the existing
/// `apply_transcription*` path from `segment.segment`, and attach
/// the words to the model subtitles built in the same order:
///
/// ```ignore
/// // worker (app follow-up): backend must request word timings
/// let backend =
///     WhisperSidecarBackend::new().with_word_timings(true);
/// let segments = backend.transcribe_with_words(&req)?;
/// // existing panel path unchanged, words stripped:
/// let plain: Vec<TranscriptSegment> =
///     segments.iter().map(|s| s.segment.clone()).collect();
/// // model subtitles in the SAME order as `segments`:
/// let attached =
///     apply_timed_words_to_subtitles(&mut subtitles, &segments);
/// ```
pub fn apply_timed_words_to_subtitles(
    subtitles: &mut [model::Subtitle],
    segments: &[SegmentWithWords],
) -> usize {
    let mut attached = 0;
    for (subtitle, segment) in subtitles.iter_mut().zip(segments.iter()) {
        let words = subtitle_words_from_timed_words(&segment.words);
        if !words.is_empty() {
            subtitle.words = Some(words);
            attached += 1;
        }
    }
    attached
}

// ---------------------------------------------------------------------------
// Source-time -> timeline-time mapping (TRANSCRIPT-WAV-SPEC §6, T1390):
// pure helpers that place source-domain transcription segments onto the
// timeline. Constant-offset only: valid for speed-1, forward, unfrozen
// clips — the speed/reverse/freeze guard is the caller's job (spec §6).
// ---------------------------------------------------------------------------

/// Timeline offset for segments measured in source-media seconds of one
/// clip: `sanitize_sec(timeline_start_sec) - sanitize_sec(in_point_sec)`,
/// with each operand sanitized independently (negative/non-finite counts
/// as `0.0`, via [`sanitize_sec`]). The **result is never sanitized**: it
/// is legitimately negative when the in-point is later than the timeline
/// start, and it is always finite (a difference of two sanitized,
/// non-negative values). Mapping (speed 1):
/// `t_timeline = t_source + offset`
/// `= timeline_start + (t_source - in_point)` — e.g. a clip at timeline
/// `12.5s` with `in_point = 30.0s` gives offset `-17.5`, so source
/// `[32.0, 34.5]` lands at `[14.5, 17.0]`. Pure.
pub fn source_to_timeline_offset(timeline_start_sec: f64, in_point_sec: f64) -> f64 {
    sanitize_sec(timeline_start_sec) - sanitize_sec(in_point_sec)
}

/// Shift `segments` (source-media times) by `offset_sec` (see
/// [`source_to_timeline_offset`]) **in place**, preserving order and
/// length. Each segment is pre-sanitized the way
/// [`TranscriptSegment::sanitized`] does (times via [`sanitize_sec`],
/// text trimmed, speaker cleaned), then the offset is added to both ends
/// and the shifted times are sanitized again — so a start shifted below
/// `0.0` clamps to `0.0` (a straddler `[1, 6]` at `-5.0` becomes
/// `[0, 1]`, the same result [`TranscriptSegment::new`] yields).
///
/// There is no minimum-duration clamp: following the module convention
/// (see [`TranscriptSegment::sanitized`] — `end <= start` is dropped,
/// never clamped, so no duration is invented), a segment that the
/// equivalent Vec-returning form in the spec would drop (blank text, or
/// `end <= start` after shifting — e.g. `[1, 2]` at `-5.0` becomes
/// `[0, 0]`) is left in its slot degenerate/blank; downstream
/// [`segments_to_cues`] / [`apply_transcription`] drop it via
/// `sanitized()`. Do not consume the raw fields of shifted segments
/// without that sanitizing step. A non-finite `offset_sec` shifts by
/// `0.0` (identity apart from pre-sanitizing); callers pass the finite
/// result of [`source_to_timeline_offset`] anyway. Pure state update;
/// sorting happens in [`segments_to_cues`].
pub fn shift_segments_to_timeline(segments: &mut [TranscriptSegment], offset_sec: f64) {
    let offset_sec = if offset_sec.is_finite() {
        offset_sec
    } else {
        0.0
    };
    for segment in segments.iter_mut() {
        let start_sec = sanitize_sec(segment.start_sec);
        let end_sec = sanitize_sec(segment.end_sec);
        segment.start_sec = sanitize_sec(start_sec + offset_sec);
        segment.end_sec = sanitize_sec(end_sec + offset_sec);
        segment.text = segment.text.trim().to_string();
        segment.speaker = segment
            .speaker
            .as_deref()
            .and_then(sanitized_speaker_name);
    }
}

/// Clamp `segments` to the span `[span_start, span_end]` (in whatever
/// time domain the segments currently carry — the spec §7.2 worker
/// clamps in *source* times to the used span `[in_point, source_out]`
/// before shifting via [`shift_segments_to_timeline`]), **in place**.
///
/// Span operands are sanitized per-operand via [`sanitize_sec`]
/// (negative/non-finite counts as `0.0`); a span that is degenerate or
/// inverted after sanitizing drops every segment. Each segment is
/// pre-sanitized (see [`TranscriptSegment::sanitized`] — blank/`end <=
/// start` segments are dropped), overlapping edges are clamped to the
/// span, segments wholly outside — including ones merely touching a
/// span edge, which have zero overlap — are dropped, and segments that
/// become degenerate (`end <= start`) after clamping are dropped rather
/// than clamped further, via [`TranscriptSegment::new`]. Order is
/// preserved (no sorting). Pure state update.
pub fn clamp_segments_to_span(
    segments: &mut Vec<TranscriptSegment>,
    span_start: f64,
    span_end: f64,
) {
    let span_start = sanitize_sec(span_start);
    let span_end = sanitize_sec(span_end);
    let mut kept = Vec::with_capacity(segments.len());
    for segment in segments.drain(..) {
        let Some(clean) = segment.sanitized() else {
            continue;
        };
        let start_sec = clean.start_sec.max(span_start);
        let end_sec = clean.end_sec.min(span_end);
        if let Some(clamped) =
            TranscriptSegment::new(start_sec, end_sec, clean.text, clean.speaker)
        {
            kept.push(clamped);
        }
    }
    *segments = kept;
}

/// Whether a constant-offset transcription mapping is honest for a clip
/// (TRANSCRIPT-WAV-SPEC §6 P0 guard, §7.1/§7.2): only a speed-`1.0`,
/// forward clip is expressible as `t_timeline = t_source + offset`
/// (see [`source_to_timeline_offset`]). `speed` is sanitized via
/// [`sanitize_sec`] first (negative/non-finite counts as `0.0`), so
/// only exactly `1.0` passes — `2.0`, `0.5`, `0.0`, negatives, `NaN`
/// and infinities are all unsupported, as is any `reversed` clip.
/// Pure.
///
/// Integrator note (app side): check this *before* spawning the worker,
/// on the clip's effective speed (typed `Clip.speed`, defaulting to
/// `1.0` when absent, and the mirror `speed_rate`); on `false`, surface
/// `TranscribeError::Failed("transcription of sped-up, reversed, or
/// frozen clips is not supported yet")` (spec §7.3) and spawn nothing.
/// Freeze frames cannot be expressed by this two-argument predicate —
/// the caller must additionally reject a clip with `freeze_frames`
/// present. Lifting this guard later means extending the offset math
/// (divide by speed, mirror for reverse), never silently faking cues.
pub fn transcription_supported(speed: f64, reversed: bool) -> bool {
    sanitize_sec(speed) == 1.0 && !reversed
}

/// Composition layer (TRANSCRIPT-WAV-SPEC §7.2 pipeline, T1482): place
/// source-domain `segments` (0 = source-file start, as Whisper returns
/// them) onto the timeline for one clip and apply them to `state` via
/// [`apply_transcription`], returning the number of cues actually
/// added (see that fn for the status/selection semantics when the
/// count is `0` versus non-zero).
///
/// Pipeline order, in the spec §7.2 worker order:
///
/// 1. **Clamp in source times** to the clip's used source span
///    `[clip_in_sec, clip_in_sec + (clip_timeline_end -
///    clip_timeline_start)]` (the preimage of the timeline span under
///    the offset; operands sanitized per-operand via [`sanitize_sec`],
///    as in [`source_to_timeline_offset`]). Speech before the in-point
///    or after the used span drops here, so it can never be shifted
///    onto the timeline head; straddlers clip to the span edges.
/// 2. **Shift** by `source_to_timeline_offset(clip_timeline_start,
///    clip_in_sec)` — note the landed T1390 argument order
///    `(timeline_start, in_point)`, swapped relative to the spec §6
///    snippet's `(in_point, timeline_start)` spelling.
/// 3. **Clamp to the timeline span** `[clip_timeline_start,
///    clip_timeline_end]` — the timeline-domain image of step 1 (this
///    is also exactly the shift-then-clamp reading of the pipeline);
///    kept as a final guard so the applied cues always lie inside
///    the clip's timeline span even if step 2's re-sanitizing moved
///    an edge. A degenerate/inverted timeline span drops everything.
///
/// Then [`apply_transcription`] sanitizes, sorts, de-duplicates ids,
/// and records `"Added {n} transcribed cue(s)."` (clearing any stale
/// error) when `n > 0`; when every segment drops, `n == 0` and the
/// state is left untouched by that fn.
///
/// This fn does **not** touch `transcribe_pending`: the integrator
/// latches it with [`TranscriptPanelState::begin_transcription`]
/// before spawning the worker and clears it with
/// [`TranscriptPanelState::finish_transcription`] on every poll
/// outcome (applied result, worker error, spawn failure, disconnect).
/// Callers must apply the speed/reverse guard
/// ([`transcription_supported`]) before transcribing; this fn assumes
/// a speed-1 forward clip. Pure state update.
pub fn apply_transcription_result(
    state: &mut TranscriptPanelState,
    mut segments: Vec<TranscriptSegment>,
    clip_in_sec: f64,
    clip_timeline_start: f64,
    clip_timeline_end: f64,
) -> usize {
    let in_point_sec = sanitize_sec(clip_in_sec);
    let timeline_start_sec = sanitize_sec(clip_timeline_start);
    let timeline_end_sec = sanitize_sec(clip_timeline_end);
    // T1390 landed arg order: (timeline_start, in_point).
    let offset_sec = source_to_timeline_offset(clip_timeline_start, clip_in_sec);
    // Used source span: the timeline span's preimage under the offset.
    // A degenerate/inverted timeline span gives source_out <= inpoint,
    // which clamp_segments_to_span drops as an empty span.
    let source_out_sec = in_point_sec + (timeline_end_sec - timeline_start_sec);
    clamp_segments_to_span(&mut segments, in_point_sec, source_out_sec);
    shift_segments_to_timeline(&mut segments, offset_sec);
    clamp_segments_to_span(&mut segments, timeline_start_sec, timeline_end_sec);
    apply_transcription(state, &segments)
}

// ---------------------------------------------------------------------------
// Per-media source transcripts (MIGRATION 3.8.3 PARTIAL, P0): an
// in-memory store of source-domain segments keyed by media id.
// ---------------------------------------------------------------------------

/// Store key for a media id in a [`SourceTranscriptStore`]: the
/// identity mapping (the input returned unchanged).
///
/// Identity is deliberate, not an omission: callers pass the media
/// pool's string form — [`crate::media_pool::MediaId`]'s `Display`
/// (`{:016x}`, a zero-padded 16-char hex rendering of the id hash
/// computed by `media_id_for_path`) — which is already a stable,
/// hashed string, so re-hashing, trimming, or case-folding it here
/// would only risk diverging from the id string callers compare
/// against (e.g. clip `media_id`s built from `MediaId::to_string()`).
/// Pass the exact string form (no padding added or removed, no
/// surrounding whitespace): `source_transcript_key("abc")` stays
/// `"abc"` and does not match the padded `"0000000000000abc"`. Pure.
pub fn source_transcript_key(media_id: &str) -> String {
    media_id.to_string()
}

/// In-memory per-media source-transcript store (MIGRATION 3.8.3
/// PARTIAL, P0): source-domain [`TranscriptSegment`]s keyed by media
/// id string (see [`source_transcript_key`]).
///
/// Segments are stored in *source-media* seconds (0 = source-file
/// start, as a [`Transcriber`] backend returns them) — never timeline
/// seconds. Mapping onto the timeline for a clip stays the caller's
/// job via [`clamp_segments_to_span`] / [`shift_segments_to_timeline`]
/// / [`apply_transcription_result`]; display conversion for one
/// media is [`source_cues_for_media`].
///
/// Honest scope: session-only in P0. The store is not serialized into
/// the project model and no `app.rs` field owns one yet — persisting
/// source transcripts per media (and wiring this store into the
/// multi-clip search above, which remains timeline-global) is a
/// follow-up; `app.rs` will own the field when that lands.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SourceTranscriptStore {
    pub by_media: HashMap<String, Vec<TranscriptSegment>>,
}

impl SourceTranscriptStore {
    /// An empty store (same value as `Default::default()`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `segments` for `media_id`, replacing any transcript
    /// already stored for that media.
    ///
    /// Each segment is sanitized via
    /// [`TranscriptSegment::sanitized`] and segments that do not
    /// survive (blank text, or sanitized end not strictly after its
    /// start) are dropped; survivors keep their input order (sorting
    /// happens on conversion, in [`segments_to_cues`]). When nothing
    /// survives — including an empty input — any existing entry for
    /// the media is removed, so the store never holds an empty vec
    /// and [`Self::get`] returning `None` means "no transcript for
    /// this media". The key is [`source_transcript_key`].
    /// Pure state update.
    pub fn record(&mut self, media_id: &str, segments: Vec<TranscriptSegment>) {
        let cleaned: Vec<TranscriptSegment> = segments
            .iter()
            .filter_map(|segment| segment.sanitized())
            .collect();
        let key = source_transcript_key(media_id);
        if cleaned.is_empty() {
            self.by_media.remove(&key);
        } else {
            self.by_media.insert(key, cleaned);
        }
    }

    /// Stored segments for `media_id`, in recorded order, or `None`
    /// when the media has no stored transcript. The key is
    /// [`source_transcript_key`]. Pure.
    pub fn get(&self, media_id: &str) -> Option<&[TranscriptSegment]> {
        self.by_media
            .get(&source_transcript_key(media_id))
            .map(Vec::as_slice)
    }

    /// Remove any transcript stored for `media_id`; returns `true`
    /// when an entry was present (and removed). The key is
    /// [`source_transcript_key`]. Pure state update.
    pub fn remove(&mut self, media_id: &str) -> bool {
        self.by_media
            .remove(&source_transcript_key(media_id))
            .is_some()
    }

    /// Number of media with a stored transcript (entries in
    /// `by_media`; empty transcripts are never stored — see
    /// [`Self::record`]). Pure.
    pub fn len(&self) -> usize {
        self.by_media.len()
    }

    /// Whether no media has a stored transcript. Pure.
    pub fn is_empty(&self) -> bool {
        self.by_media.is_empty()
    }

    /// Drop every stored transcript. Pure state update.
    pub fn clear(&mut self) {
        self.by_media.clear();
    }

    /// [`source_cues_for_media`] through this store. Pure.
    pub fn cues_for_media(&self, media_id: &str) -> Vec<TranscriptCueView> {
        source_cues_for_media(self, media_id)
    }
}

/// Cue views for one media's stored source transcript: the stored
/// segments converted through the same from-segments path the
/// programme transcript uses ([`segments_to_cues`] — sanitize, sort
/// by start then end, synthetic evenly-spaced words with
/// `has_word_timing: false`, ids `"transcribed-1"`, ... in sorted
/// order), so source times and text are preserved exactly as
/// recorded (survivors were already sanitized by
/// [`SourceTranscriptStore::record`]; conversion re-sanitizes
/// harmlessly).
///
/// Unknown media (or a store holding nothing for it) yields an empty
/// vec, never fabricated cues. Cue ids restart per media, so ids
/// from two media can collide — a caller merging several media's
/// cues programme-wide must de-duplicate/re-id itself, the way
/// [`apply_transcription`] does against existing cues. Times stay in
/// source-media seconds; timeline placement is the caller's job (see
/// [`SourceTranscriptStore`]). Pure.
pub fn source_cues_for_media(
    store: &SourceTranscriptStore,
    media_id: &str,
) -> Vec<TranscriptCueView> {
    match store.get(media_id) {
        Some(segments) => segments_to_cues(segments),
        None => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Panel state
// ---------------------------------------------------------------------------

/// State for the transcript panel: the cue views, the raw search text, the
/// phrase-match cursor/cache (invalidated on query/cues change, see
/// [`Self::set_search_text`] / [`apply_transcription`]), a speaker
/// filter derived on the fly from the search text (see
/// [`Self::speaker_filter`]; computed, never stored, so direct field
/// edits stay correct), and
/// the last clicked word as `(cue_index, word_index)` into `cues`, plus
/// the transcription settings/status from the T688 backend seam
/// (`whisper_model_path` / `whisper_language` / `transcribe_message` /
/// `transcribe_error` — added because the panel previously carried no
/// settings or status fields and the Transcribe button needs somewhere
/// honest to report its outcome).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TranscriptPanelState {
    pub cues: Vec<TranscriptCueView>,
    /// Raw search field text (normalization happens on use, see
    /// [`normalize_search_query`]).
    pub search_text: String,
    /// Opt-in fuzzy phrase matching (T1118): `false` (the default in
    /// [`Self::new`] / [`Self::from_model`] / `Default`) is the exact
    /// pre-fuzzy search, unchanged; `true` also accepts tokens within
    /// [`fuzzy_token_budget`] edits (see
    /// [`search_transcript_words_fuzzy_filtered`]). Ephemeral like
    /// `search_text`: not persisted. Prefer [`Self::set_fuzzy`], which
    /// invalidates the match cursor/cache; direct assignment is still
    /// honoured by [`Self::search_matches`] (the cache key includes this
    /// flag, so a stale cursor is reset on the next refresh).
    pub fuzzy: bool,
    /// Cursor into the current phrase matches: `Some(i)` indexes
    /// [`Self::search_matches`] (the match [`Self::current_match`] returns).
    /// `None` until `next_match`/`prev_match` runs, and reset to `None`
    /// whenever the query or cues change through the setters /
    /// [`apply_transcription`].
    pub match_cursor: Option<usize>,
    /// Cached phrase matches for `cached_matches_query`, refreshed by
    /// `next_match`/`prev_match` and the panel render; cleared on
    /// invalidation. [`Self::search_matches`] always recomputes fresh, so
    /// this cache is a convenience snapshot, never the authority.
    pub cached_matches: Vec<TranscriptMatch>,
    /// Raw `search_text` snapshot `cached_matches` were computed for;
    /// a mismatch on refresh means the query changed behind the setters'
    /// back (direct field edit) and also resets the cursor.
    pub cached_matches_query: String,
    /// `fuzzy` snapshot `cached_matches` were computed with; part of the
    /// cache key alongside `cached_matches_query` — a mismatch on
    /// refresh (direct `fuzzy` assignment bypassing
    /// [`Self::set_fuzzy`]) also resets the cursor.
    pub cached_matches_fuzzy: bool,
    /// The word most recently clicked, if any. Kept across searches; the
    /// panel highlights it whenever its cue is visible.
    pub selected_word: Option<(usize, usize)>,
    /// Draft text for editing the selected word (T1982): bound to the
    /// "Edit word" `TextEdit` in the selected-word row under the cue
    /// list, and passed to [`edit_word_text`] by that row's Apply
    /// button (which trims and rejects blank text). Seeded from the
    /// clicked word's text by [`Self::click_word`]; empty in every
    /// constructor (`new` / `from_model` / `Default`). Ephemeral like
    /// the search state: not persisted.
    pub word_edit_draft: String,
    /// Whisper model file for transcription, as configured via
    /// [`Self::set_whisper_model_path`] (trimmed; blank is `None`).
    /// The app-side worker snapshots it when it spawns (the render
    /// only latches `transcribe_pending`; see the module docs), and
    /// [`Self::transcribe_request`] also carries it on the request.
    pub whisper_model_path: Option<String>,
    /// BCP-47 language override for transcription, as configured via
    /// [`Self::set_whisper_language`] (trimmed; blank is `None` =
    /// backend auto-detect).
    pub whisper_language: Option<String>,
    /// Last successful transcription status (e.g. cues added by
    /// [`apply_transcription`]); `None` when there is nothing to report.
    pub transcribe_message: Option<String>,
    /// Last transcription failure, as displayed (see
    /// [`TranscribeError`]'s `Display`); `None` when the last attempt
    /// succeeded or none was made.
    pub transcribe_error: Option<String>,
    /// A transcription job is in flight on an integrator-owned worker
    /// thread (TRANSCRIPT-WAV-SPEC §7.1/§7.2); `false` in every
    /// constructor (`new` / `from_model` / `Default`). Ephemeral like
    /// the search state: not persisted. While `true` the Transcribe
    /// button is disabled (single-flight). Prefer
    /// [`Self::begin_transcription`] / [`Self::finish_transcription`] /
    /// [`Self::is_transcribing`] over assigning it directly, so the
    /// latch semantics live in one place.
    pub transcribe_pending: bool,
    /// Index into `cues` of the cue active at the last playhead render
    /// (T1732 playhead sync; see [`cue_index_at_playhead`]), or `None`
    /// when the last render had no playhead or no cue contained it.
    /// `false`-equivalent default (`None`) in every constructor
    /// (`new` / `from_model` / `Default`); ephemeral like the search
    /// state, not persisted. Updated by
    /// [`render_transcript_panel_with_playhead`] each frame so the list
    /// auto-scrolls only when the active cue *changes*; cleared by
    /// [`apply_transcription`] when cues are appended/re-sorted (index
    /// safety, mirroring `selected_word`).
    pub last_sync_cue: Option<usize>,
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
            fuzzy: false,
            match_cursor: None,
            cached_matches: Vec::new(),
            cached_matches_query: String::new(),
            cached_matches_fuzzy: false,
            selected_word: None,
            word_edit_draft: String::new(),
            whisper_model_path: None,
            whisper_language: None,
            transcribe_message: None,
            transcribe_error: None,
            transcribe_pending: false,
            last_sync_cue: None,
        }
    }

    /// Panel state from already-built cue views, sorted by cue start.
    pub fn new(mut cues: Vec<TranscriptCueView>) -> Self {
        sort_cues(&mut cues);
        Self {
            cues,
            search_text: String::new(),
            fuzzy: false,
            match_cursor: None,
            cached_matches: Vec::new(),
            cached_matches_query: String::new(),
            cached_matches_fuzzy: false,
            selected_word: None,
            word_edit_draft: String::new(),
            whisper_model_path: None,
            whisper_language: None,
            transcribe_message: None,
            transcribe_error: None,
            transcribe_pending: false,
            last_sync_cue: None,
        }
    }

    /// Whether the search field is empty (no filter active).
    pub fn is_search_empty(&self) -> bool {
        normalize_search_query(&self.search_text).is_empty()
    }

    /// The `speaker:` filter derived from the current search text, or
    /// `None` when the query has no (non-blank) speaker prefix
    /// (see [`parse_speaker_query`] for the syntax). Computed on the
    /// fly on every call — there is no stored field to desync, so this
    /// stays correct when `search_text` is assigned directly (as the
    /// render path's `TextEdit` does) as well as via
    /// [`Self::set_search_text`]. Pure.
    pub fn speaker_filter(&self) -> Option<String> {
        parse_speaker_query(&self.search_text).0
    }

    /// Replace the search text (raw; matching normalizes on use). Any
    /// phrase-match cursor/cache is invalidated: a cursor into the old
    /// query's matches must never carry over to the new query. Pure
    /// state update.
    pub fn set_search_text(&mut self, text: impl Into<String>) {
        self.search_text = text.into();
        self.invalidate_search_matches();
    }

    /// Set the opt-in fuzzy toggle (see [`Self::fuzzy`]). Any
    /// phrase-match cursor/cache is invalidated, mirroring
    /// [`Self::set_search_text`]: a cursor into the exact-only match
    /// list must never carry into the fuzzy list, and vice versa. Pure
    /// state update.
    pub fn set_fuzzy(&mut self, fuzzy: bool) {
        self.fuzzy = fuzzy;
        self.invalidate_search_matches();
    }

    /// Clear the search field (all cues visible again, nothing highlighted;
    /// the match cursor resets to `None` and there are no matches).
    pub fn clear_search(&mut self) {
        self.search_text.clear();
        self.invalidate_search_matches();
    }

    /// Drop the phrase-match cursor and cache. Called whenever the query
    /// or the cues change through a setter, so a stale cursor can never
    /// index the new match list. (Cues replaced by direct field assignment
    /// are not seen here; `current_match()` still bounds-checks against a
    /// fresh match list and reports `None` instead of a stale hit.)
    fn invalidate_search_matches(&mut self) {
        self.match_cursor = None;
        self.cached_matches.clear();
        self.cached_matches_query.clear();
        self.cached_matches_fuzzy = false;
    }

    /// Recompute the phrase matches for the current search text, store
    /// them in the cache, and validate the cursor (reset when the query
    /// changed since the cache snapshot, or the cursor fell out of
    /// bounds). Returns the fresh matches. Pure state update.
    fn refresh_match_cache(&mut self) -> Vec<TranscriptMatch> {
        // Parse the `speaker:` prefix fresh each refresh so the cache
        // follows the raw search text however it was edited.
        let (speaker, text) = parse_speaker_query(&self.search_text);
        let matches =
            search_transcript_words_fuzzy_filtered(&self.cues, &text, speaker.as_deref(), self.fuzzy);
        // The cache key is (query text, fuzzy flag): a change to either
        // behind the setters' back (direct field assignment) resets the
        // cursor, exactly as a query change does.
        if self.cached_matches_query != self.search_text || self.cached_matches_fuzzy != self.fuzzy
        {
            self.match_cursor = None;
        }
        if self
            .match_cursor
            .is_some_and(|index| index >= matches.len())
        {
            self.match_cursor = None;
        }
        self.cached_matches = matches.clone();
        self.cached_matches_query = self.search_text.clone();
        self.cached_matches_fuzzy = self.fuzzy;
        matches
    }

    /// Phrase-accurate matches for the current search text (see
    /// [`search_transcript_words`]); empty for an empty/punctuation-only
    /// text query. A `speaker:` prefix in the search text restricts
    /// the matches to that speaker's cues (the query is parsed fresh
    /// via [`parse_speaker_query`] and the parts passed to
    /// [`search_transcript_words_filtered`]); a speaker-only query
    /// (`speaker:Ann`) has an empty text part and therefore no phrase
    /// matches, though its cues still show via
    /// [`Self::visible_cue_indices`]. With [`Self::fuzzy`] on, the fuzzy
    /// scanner ([`search_transcript_words_fuzzy_filtered`]) is used
    /// instead, under the same speaker prefilter. Recomputed fresh on each call —
    /// the panel is small, and this keeps the result correct even if
    /// `cues`/`search_text` were assigned directly. Pure.
    pub fn search_matches(&self) -> Vec<TranscriptMatch> {
        let (speaker, text) = parse_speaker_query(&self.search_text);
        // Dispatch on the `fuzzy` field itself (not only the setter), so
        // direct assignment behaves like direct `search_text` assignment;
        // with `fuzzy: false` this is the exact pre-fuzzy result.
        search_transcript_words_fuzzy_filtered(&self.cues, &text, speaker.as_deref(), self.fuzzy)
    }

    /// The match the cursor currently points at, or `None` when no match
    /// has been stepped to yet (or the cursor is stale/out of bounds).
    /// Pure; does not move the cursor.
    pub fn current_match(&self) -> Option<TranscriptMatch> {
        let index = self.match_cursor?;
        self.search_matches().get(index).cloned()
    }

    /// Advance the match cursor to the next phrase match (wrap-around:
    /// past the last match comes the first again) and return it. From no
    /// cursor (`None`) this selects the first match. With no matches the
    /// cursor stays/resets to `None` and this returns `None`. Pure state
    /// update; does not change the word selection or seek.
    pub fn next_match(&mut self) -> Option<TranscriptMatch> {
        self.step_search_match(true)
    }

    /// Move the match cursor to the previous phrase match (wrap-around:
    /// before the first match comes the last again) and return it. From
    /// no cursor (`None`) this selects the last match. With no matches
    /// the cursor stays/resets to `None` and this returns `None`. Pure
    /// state update; does not change the word selection or seek.
    pub fn prev_match(&mut self) -> Option<TranscriptMatch> {
        self.step_search_match(false)
    }

    /// Shared wrap-around step behind `next_match`/`prev_match`.
    fn step_search_match(&mut self, forward: bool) -> Option<TranscriptMatch> {
        let matches = self.refresh_match_cache();
        if matches.is_empty() {
            self.match_cursor = None;
            return None;
        }
        let index = match self.match_cursor {
            Some(current) if forward => (current + 1) % matches.len(),
            Some(current) => (current + matches.len() - 1) % matches.len(),
            None if forward => 0,
            None => matches.len() - 1,
        };
        self.match_cursor = Some(index);
        matches.get(index).cloned()
    }

    /// Total-count label, preserving the panel's existing display
    /// semantics exactly: `"{N} cues"` for an empty search, otherwise
    /// `"{M} of {N} cues match"` with `M` the legacy highlighted-cue
    /// count ([`Self::highlighted_cue_count`]). Pure.
    pub fn match_count_text(&self) -> String {
        if self.is_search_empty() {
            format!("{} cues", self.cues.len())
        } else {
            format!(
                "{} of {} cues match",
                self.highlighted_cue_count(),
                self.cues.len()
            )
        }
    }

    /// Cursor-position label `"{k} / {n}"` over the phrase matches:
    /// `k` is the 1-based cursor position, or `0` when no match has been
    /// stepped to (or the query has no matches); `n` is the phrase-match
    /// count. Mirrors the web panel's `current/total` readout
    /// (`TranscriptPanel.tsx:597-599`, spaced here). Pure.
    pub fn match_position_text(&self) -> String {
        let total = self.search_matches().len();
        let shown = match self.match_cursor {
            Some(index) if index < total => index + 1,
            _ => 0,
        };
        format!("{shown} / {total}")
    }

    /// Indices of the cues visible under the current search: all cues for
    /// an empty search, otherwise the union (in cue order) of the legacy
    /// substring/speaker matches ([`matching_cue_indices`]) and the cues
    /// holding a phrase-accurate match ([`search_transcript_words`]).
    /// The union only ever *adds* cues the legacy path missed — e.g. a
    /// punctuation-insensitive phrase hit — so every legacy-visible cue
    /// stays visible. With a `speaker:` prefix both sides are gated to
    /// that speaker (legacy via [`cue_matches_search`]'s filter, phrase
    /// via [`Self::search_matches`]), and a speaker-only query lists
    /// exactly that speaker's cues. Pure.
    pub fn visible_cue_indices(&self) -> Vec<usize> {
        let legacy = matching_cue_indices(&self.cues, &self.search_text);
        if self.is_search_empty() {
            return legacy;
        }
        let mut phrase_cues: Vec<usize> = Vec::new();
        for hit in self.search_matches() {
            if !phrase_cues.contains(&hit.cue_index) {
                phrase_cues.push(hit.cue_index);
            }
        }
        if phrase_cues.is_empty() {
            return legacy;
        }
        self.cues
            .iter()
            .enumerate()
            .filter(|(index, _)| legacy.contains(index) || phrase_cues.contains(index))
            .map(|(index, _)| index)
            .collect()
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

    /// Speaker runs over all of this state's cues, in stored cue order
    /// (the search filter does not affect grouping, mirroring export);
    /// see [`speaker_runs`] for the grouping semantics. Recomputed on
    /// each call — the panel is small, and this keeps `runs` always in
    /// sync with `cues` after edits/transcription. Pure.
    pub fn runs(&self) -> Vec<SpeakerRun> {
        speaker_runs(&self.cues)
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
                // Seed the edit draft (T1982) from the clicked word so
                // the selected-word row's TextEdit starts from its
                // current text; cloned out first to end the cues borrow.
                let draft = self
                    .cues
                    .get(cue_index)
                    .and_then(|cue| cue.words.get(word_index))
                    .map(|word| word.text.clone());
                if let Some(draft) = draft {
                    self.word_edit_draft = draft;
                }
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

    /// Plain-text transcript for the state's cues (all of them; the
    /// search filter does not affect export). See [`build_txt`].
    pub fn build_txt(&self, include_timestamps: bool, include_speakers: bool) -> String {
        build_txt(&self.cues, include_timestamps, include_speakers)
    }

    /// Set the Whisper model path setting (trimmed; blank becomes
    /// `None`). Pure state update.
    pub fn set_whisper_model_path(&mut self, path: Option<String>) {
        self.whisper_model_path = sanitize_optional(&path);
    }

    /// Set the Whisper language setting (trimmed; blank becomes
    /// `None`, i.e. backend auto-detect). Pure state update.
    pub fn set_whisper_language(&mut self, language: Option<String>) {
        self.whisper_language = sanitize_optional(&language);
    }

    /// Build a [`TranscribeRequest`] from `wav_path` and this state's
    /// Whisper settings (all sanitized). Pure.
    pub fn transcribe_request(&self, wav_path: impl Into<String>) -> TranscribeRequest {
        TranscribeRequest::new(
            wav_path,
            self.whisper_language.clone(),
            self.whisper_model_path.clone(),
        )
    }

    /// Clear the last transcription status/error. Pure state update.
    pub fn clear_transcribe_status(&mut self) {
        self.transcribe_message = None;
        self.transcribe_error = None;
    }

    /// Latch a transcription job as in flight (see
    /// [`Self::transcribe_pending`]): sets the latch and clears any
    /// stale status/error (the spec §7.1 button-latch behavior), then
    /// returns `true`. Returns `false` — leaving the latch and status
    /// untouched — when a job is already pending, so callers can
    /// single-flight without spawning a second worker. Pure state
    /// update.
    ///
    /// Integrator note: call before spawning the worker (after the
    /// [`transcription_supported`] guard passes); if it returns
    /// `false`, do not spawn. Pair every successful latch with
    /// [`Self::finish_transcription`] on the terminal poll outcome.
    pub fn begin_transcription(&mut self) -> bool {
        if self.transcribe_pending {
            return false;
        }
        self.transcribe_pending = true;
        self.transcribe_message = None;
        self.transcribe_error = None;
        true
    }

    /// Clear the in-flight latch (see [`Self::transcribe_pending`]).
    /// Touches nothing else — cues and status/error are the poll's to
    /// set. Idempotent. Pure state update.
    ///
    /// Integrator note: call on *every* terminal outcome — result
    /// applied via [`apply_transcription_result`], worker/`TranscribeError`
    /// failure, thread-spawn failure, and silent worker death — so a
    /// failed start can never leave the button stuck on "Transcribing…".
    pub fn finish_transcription(&mut self) {
        self.transcribe_pending = false;
    }

    /// Whether a transcription job is currently latched in flight
    /// (see [`Self::transcribe_pending`]). Pure.
    pub fn is_transcribing(&self) -> bool {
        self.transcribe_pending
    }

    /// Append `segments` to this state's cues; see the free
    /// [`apply_transcription`] for the full semantics.
    pub fn apply_transcription(&mut self, segments: &[TranscriptSegment]) -> usize {
        apply_transcription(self, segments)
    }

    /// Attempt a transcription through `transcriber` (any backend,
    /// including a boxed one). On success the segments are applied via
    /// [`apply_transcription`] and the added-cue count is returned;
    /// cues are already sorted and the word selection handled there.
    /// On failure the cues and selection are left untouched, the
    /// error's `Display` text is stored in `transcribe_error` (and any
    /// stale `transcribe_message` cleared), and the typed error is
    /// returned. With [`NotWiredTranscriber`] this always fails
    /// honestly — no segments are faked.
    pub fn attempt_transcription(
        &mut self,
        transcriber: &dyn Transcriber,
        req: &TranscribeRequest,
    ) -> Result<usize, TranscribeError> {
        match transcriber.transcribe(req) {
            Ok(segments) => Ok(apply_transcription(self, &segments)),
            Err(error) => {
                self.transcribe_error = Some(error.to_string());
                self.transcribe_message = None;
                Err(error)
            }
        }
    }

    /// Render the panel into `ui`; see [`render_transcript_panel`].
    pub fn ui(&mut self, ui: &mut Ui) -> Option<f64> {
        render_transcript_panel(ui, self)
    }
}

// ---------------------------------------------------------------------------
// Panel rendering
// ---------------------------------------------------------------------------

/// Render the transcript panel without playhead sync (T1732): delegates
/// to [`render_transcript_panel_with_playhead`] with `playhead_sec: None`,
/// so no cue/word is playhead-highlighted and `last_sync_cue` is cleared.
/// Signature retained for existing callers; the app passes its transport
/// playhead via the `_with_playhead` form.
pub fn render_transcript_panel(ui: &mut Ui, state: &mut TranscriptPanelState) -> Option<f64> {
    render_transcript_panel_with_playhead(ui, state, None)
}

/// Render the transcript panel: a search field with a matching-cue count,
/// then a scrollable list of cues (once-per-run weak speaker label +
/// timecode-only header, words below as clickable labels). The search
/// field accepts a `speaker:`
/// prefix (see [`parse_speaker_query`]) restricting the panel to one
/// speaker's cues. While the search is non-empty only matching
/// cues are shown, matching words and cue headers are highlighted, and the
/// count reads "M of N cues match". Enter in the search field steps to the
/// next phrase match and Shift+Enter to the previous one (wrap-around;
/// Prev/Next buttons do the same), showing a "k / n" position label; a
/// step highlights the matched words, returns the match's first-word seek
/// target, and scrolls that word to the center of the list. Clicking a word selects it and returns
/// its start time in seconds for the caller to seek to; clicking a cue
/// header returns the cue's (sanitized) start time (see
/// [`TranscriptCueView::seek_target`] / [`TranscriptPanelState::click_cue`])
/// without changing the word selection. Returns `None` when neither a
/// word/cue click nor a match step happened this frame. Two singleline
/// fields above the Transcribe button edit the state's
/// `whisper_model_path` / `whisper_language` (blank language = backend
/// auto-detect; see the transcribe section below). The Transcribe button
/// is latch-only (T1526): when idle its click calls
/// [`TranscriptPanelState::begin_transcription`], setting
/// `transcribe_pending` for the app-side worker seam to pick up after
/// the render (see the module docs); while transcribing it renders
/// disabled as "Transcribing…". Status/error text written into state
/// by the app's poll is shown below the button; the render itself
/// never runs a backend or fabricates cues.
///
/// Playhead sync (T1732, word-level T2339): when `playhead_sec` is
/// `Some(t)`, the cue containing `t` ([`cue_index_at_playhead`]) is the
/// active cue. When that cue carries measured word timings
/// ([`TranscriptCueView::has_word_timing`]) and a word is active
/// ([`active_word_index`]), only that word renders strong — words are
/// individual `selectable_label`s in a wrapped row, not chips, so there
/// is no chip background to tint; strong text (the file's only sync
/// style — there is no highlight colour constant) is what the render
/// structure supports — and the header stays plain. With no timed
/// active word (synthetic/empty words, or the playhead before the
/// first/after the last word) the active cue's header renders strong
/// instead: the segment-level fallback. Search/click highlighting is
/// unchanged and composes with either sync form. When the active cue
/// changes (tracked in [`TranscriptPanelState::last_sync_cue`]) and that
/// cue is currently visible, its header is scrolled to the center of
/// the list (`scroll_to_me`, the same egui 0.29 call the match-jump
/// uses below). `None`, a playhead in a gap between cues, or a
/// non-finite playhead highlights nothing extra and clears
/// `last_sync_cue`.
///
/// Speaker-run headers (T2059, deduped T2339): the loop tracks the
/// previous *visible* cue's sanitized speaker and, when
/// [`speaker_label_for`] reports a change to a named (`Some(..)`)
/// speaker, renders a small weak label above that cue — once per
/// visible speaker run, not on every cue. The cue header itself is now
/// timecode-only: it previously repeated the raw speaker on every cue
/// on top of the run-start label. `None`/blank speakers render no
/// label — deliberately no [`FALLBACK_SPEAKER_LABEL`] fallback here,
/// unlike [`cue_speaker_label`] — and reset the tracked speaker, so a
/// named speaker after an anonymous cue labels again. The label is a
/// plain `ui.label` (non-interactive: it never selects, seeks, or
/// highlights), and the existing per-cue header/word click, seek, and
/// highlight behaviour is unchanged. Supersedes T2059's "only when the
/// run's absolute first cue is itself visible" rule: under a search
/// filter the first *visible* cue of a speaker sequence now labels.
///
/// Selected-word ops (T1982): when a word is selected, a small row
/// under the cue list edits its `words` vec via the T1730 ops
/// (Apply/edit, Split word, Merge with next, Nudge earlier/later);
/// with no selection (or a stale out-of-bounds one) no row renders.
pub fn render_transcript_panel_with_playhead(
    ui: &mut Ui,
    state: &mut TranscriptPanelState,
    playhead_sec: Option<f64>,
) -> Option<f64> {
    let mut pending_click: Option<(usize, usize)> = None;
    let mut pending_header_click: Option<usize> = None;
    let mut pending_seek_from_match: Option<f64> = None;
    let mut scroll_to_current_match = false;

    ui.heading("Transcript");

    let has_matches = !state.search_matches().is_empty();
    let search_before = state.search_text.clone();
    let fuzzy_before = state.fuzzy;
    ui.horizontal(|ui| {
        ui.label("Search:");
        let search_response = ui.add(
            egui::TextEdit::singleline(&mut state.search_text)
                .hint_text("Filter transcript (speaker:Ann)"),
        );
        // The TextEdit binds `search_text` directly, bypassing
        // `set_search_text`; a changed value invalidates the match cursor.
        if state.search_text != search_before {
            state.invalidate_search_matches();
        }
        // Opt-in fuzzy toggle (T1118), mirroring the web source-transcript
        // checkbox. It binds `fuzzy` directly, bypassing `set_fuzzy`; a
        // changed value invalidates the match cursor/cache like the
        // TextEdit change above.
        let _ = ui
            .checkbox(&mut state.fuzzy, "Fuzzy")
            .on_hover_text("Match words with small spelling differences");
        if state.fuzzy != fuzzy_before {
            state.invalidate_search_matches();
        }
        // Enter = next match, Shift+Enter = prev (mirrors the web panel),
        // via the same lost-focus + Enter pattern as the ai_chat prompt.
        let mut match_step: Option<bool> = None;
        if search_response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            match_step = Some(!ui.input(|i| i.modifiers.shift));
        }
        if ui
            .add_enabled(has_matches, egui::Button::new("Prev"))
            .clicked()
        {
            match_step = Some(false);
        }
        if ui
            .add_enabled(has_matches, egui::Button::new("Next"))
            .clicked()
        {
            match_step = Some(true);
        }
        if let Some(forward) = match_step {
            let stepped = if forward {
                state.next_match()
            } else {
                state.prev_match()
            };
            if let Some(hit) = stepped {
                // Seek to the match's first word (cue start when the hit
                // came from the text-token fallback) and scroll it into
                // view below, like the web panel's jump-to-match.
                pending_seek_from_match = state
                    .seek_target_for_word(hit.cue_index, hit.word_range.start)
                    .or_else(|| state.seek_target_for_cue(hit.cue_index));
                scroll_to_current_match = true;
            }
        }
        if !state.is_search_empty() {
            ui.label(state.match_position_text());
        }
        if !state.is_search_empty() && ui.button("Clear").clicked() {
            state.clear_search();
        }
    });

    ui.label(state.match_count_text());

    // T688/T1062/T1526: minimal Transcribe row, latch-only. This
    // panel owns no WAV picker / worker (file IO is the integrator's
    // job, per the module docs), so the click must NOT synchronously
    // construct a backend or attempt a transcription (the old T1062
    // path ran with `wav=""`). Instead a successful click latches
    // `transcribe_pending` via `begin_transcription` — the exact
    // trigger the app-side seam polls after this render
    // (`transcript_window` in `app.rs`: `transcribe_pending &&
    // transcribe_rx.is_none()` -> `start_transcribe_worker`, with
    // results written back to `transcribe_error` /
    // `transcribe_message` / cues by `poll_transcribe`). While
    // latched the button is disabled and reads "Transcribing…", so
    // it cannot re-latch; `begin_transcription` additionally refuses
    // a second latch (`false`, state untouched) as a second guard.
    //
    // T1431: Whisper settings fields above the button.
    // `whisper_model_path` / `whisper_language` are `Option<String>`s,
    // which `TextEdit` cannot bind directly, so each gets a local
    // `String` copy seeded from the field (`None` -> empty, shown as
    // the hint) and pushed back through its setter only when the copy
    // changed this frame — mirroring the search field's
    // snapshot-then-compare binding above (`search_before`). The
    // setters trim and map blank to `None` (model: backend picks its
    // default; language: backend auto-detect), so a no-input frame
    // leaves both fields untouched.
    let whisper_model_path_before = state.whisper_model_path.clone().unwrap_or_default();
    let mut whisper_model_path = whisper_model_path_before.clone();
    ui.horizontal(|ui| {
        ui.label("Whisper model:");
        ui.add(
            egui::TextEdit::singleline(&mut whisper_model_path)
                .hint_text("Whisper model (ggml .bin)"),
        );
    });
    if whisper_model_path != whisper_model_path_before {
        state.set_whisper_model_path(Some(whisper_model_path));
    }
    let whisper_language_before = state.whisper_language.clone().unwrap_or_default();
    let mut whisper_language = whisper_language_before.clone();
    ui.horizontal(|ui| {
        ui.label("Language:");
        ui.add(
            egui::TextEdit::singleline(&mut whisper_language)
                .hint_text("Language (blank = auto)"),
        );
    });
    if whisper_language != whisper_language_before {
        state.set_whisper_language(Some(whisper_language));
    }
    let transcribing = state.is_transcribing();
    ui.horizontal(|ui| {
        let label = if transcribing {
            "Transcribing…"
        } else {
            "Transcribe"
        };
        if ui
            .add_enabled(!transcribing, egui::Button::new(label))
            .clicked()
        {
            // Latch only: `begin_transcription` sets the
            // `transcribe_pending` field the app seam polls after
            // this render and clears stale status/error. Its
            // `false` path (already pending) is unreachable via the
            // disabled button but stays the single-flight guard.
            let _ = state.begin_transcription();
        }
    });
    if let Some(message) = &state.transcribe_message {
        ui.label(message.as_str());
    }
    if let Some(error) = &state.transcribe_error {
        ui.label(error.as_str());
    }

    // Word/header highlighting keys off the text part of the query; a
    // `speaker:` prefix gates visibility/phrase matches instead (see
    // `parse_speaker_query`).
    let (speaker_filter, search_text_query) = parse_speaker_query(&state.search_text);
    let query = normalize_search_query(&search_text_query);
    let visible = state.visible_cue_indices();
    // Phrase matches drive word highlighting below (a multi-word query
    // highlights zero words through the legacy whole-query-per-word path).
    // Refresh the cache snapshot for this frame's query/cues.
    let phrase_matches = state.search_matches();
    state.cached_matches = phrase_matches.clone();
    state.cached_matches_query = state.search_text.clone();
    state.cached_matches_fuzzy = state.fuzzy;
    let active_match = state
        .match_cursor
        .and_then(|index| phrase_matches.get(index).cloned());

    // Playhead sync (T1732): resolve the active cue/word once for this
    // frame (absolute indices into `state.cues`), then record it in
    // `last_sync_cue` so the scroll below fires only on a change of cue.
    // A newly active cue filtered out by the current search updates the
    // tracked index without scrolling (the row is not rendered, and
    // clearing the search mid-cue should not yank the list).
    let sync_cue_index = match playhead_sec {
        Some(t) => cue_index_at_playhead(&state.cues, t),
        None => None,
    };
    // T2339: only *measured* word timings drive word-level sync — a cue
    // whose words are synthetic evenly-spaced guesses
    // (`has_word_timing: false`) or absent leaves `sync_word_index`
    // `None`, so its header renders strong as the segment fallback.
    let sync_word_index = match (sync_cue_index, playhead_sec) {
        (Some(cue_index), Some(t)) => state.cues.get(cue_index).and_then(|cue| {
            if cue.has_word_timing {
                active_word_index(&cue.words, t)
            } else {
                None
            }
        }),
        _ => None,
    };
    let scroll_to_sync_cue = sync_cue_index
        .is_some_and(|index| state.last_sync_cue != Some(index) && visible.contains(&index));
    state.last_sync_cue = sync_cue_index;

    // Speaker-run labels (T2059/T774, deduped T2339): the loop below
    // tracks the previous *visible* cue's sanitized speaker and labels
    // a cue only when `speaker_label_for` reports a change to a named
    // speaker — once per visible speaker run. (`state.runs()` /
    // `speaker_runs` over all cues remains the grouping API; the render
    // no longer keys labels off absolute run starts.)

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
            let mut prev_visible_speaker: Option<String> = None;
            for cue_index in &visible {
                let cue = &state.cues[*cue_index];
                // Speaker-run header (T2059, deduped T2339): a small
                // weak label above the cue only when the sanitized
                // speaker changes from the previous visible cue to a
                // named one (`speaker_label_for`); same-speaker cues
                // render no label. `None`/blank speakers render
                // nothing — no fallback label. A plain `ui.label`:
                // non-interactive, so it cannot select, seek, or steal
                // the header/word clicks below.
                let current_speaker = cue_sanitized_speaker(cue);
                if let Some(speaker) = speaker_label_for(
                    prev_visible_speaker.as_deref(),
                    current_speaker.as_deref(),
                ) {
                    ui.label(egui::RichText::new(speaker).small().weak());
                }
                prev_visible_speaker = current_speaker;
                // Timecode-only header (T2339): the speaker used to be
                // repeated here (raw) on *every* cue on top of the
                // run-start label. The run label above is now the only
                // speaker text in the list.
                let header = cue.timecode_range();
                // Highlight the header on a text/speaker-name match, or
                // whenever a speaker filter selected this cue. Playhead
                // sync (T1732/T2339) strong-renders the active cue's
                // header only as the segment-level *fallback* — when no
                // timed word is active to strong-render instead
                // (`sync_word_index` is `Some` only for the sync cue, so
                // the `is_sync_cue` guard scopes it to this cue). With
                // an active timed word the header stays plain (unless a
                // search highlight applies) and only that word is strong.
                let is_sync_cue = sync_cue_index == Some(*cue_index);
                let header_highlighted = cue_is_highlighted(cue, &query)
                    || (speaker_filter.is_some()
                        && cue_speaker_matches(cue, speaker_filter.as_deref()))
                    || (is_sync_cue && sync_word_index.is_none());
                let header_response = if header_highlighted {
                    ui.selectable_label(false, egui::RichText::new(header).strong())
                } else {
                    ui.selectable_label(false, header)
                };
                // Auto-scroll only on the frame the active cue changes
                // to this one (see `scroll_to_sync_cue` above).
                if scroll_to_sync_cue && is_sync_cue {
                    header_response.scroll_to_me(Some(egui::Align::Center));
                }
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
                        // Highlight = legacy whole-query word match, the
                        // clicked selection, or membership in a phrase
                        // match (which includes the current match's range).
                        let in_phrase_match = phrase_matches.iter().any(|hit| {
                            hit.cue_index == *cue_index && hit.contains_word(word_index)
                        });
                        let highlighted = word.matches(&query)
                            || state.selected_word == Some((*cue_index, word_index))
                            || in_phrase_match;
                        // Playhead sync (T1732/T2339): the single active
                        // timed word renders strong; every other word is
                        // plain (apart from search/selection highlight).
                        // Words are plain `selectable_label`s (no chip
                        // background in this structure), so strong text
                        // is the granular highlight available; it
                        // composes with the selected-label background
                        // above when both apply.
                        let is_sync_word = is_sync_cue && sync_word_index == Some(word_index);
                        let word_response = if is_sync_word {
                            ui.selectable_label(
                                highlighted,
                                egui::RichText::new(word.text.as_str()).strong(),
                            )
                        } else {
                            ui.selectable_label(highlighted, word.text.as_str())
                        };
                        // On a jump this frame, scroll the current
                        // match's first word to the center of the list.
                        if scroll_to_current_match {
                            if let Some(hit) = &active_match {
                                if hit.cue_index == *cue_index
                                    && hit.word_range.start == word_index
                                {
                                    word_response.scroll_to_me(Some(egui::Align::Center));
                                }
                            }
                        }
                        if word_response.clicked() && pending_click.is_none() {
                            pending_click = Some((*cue_index, word_index));
                        }
                    }
                });
            }
        });

    // Selected-word ops (T1982): a small row under the cue list, shown
    // only when a word is selected and still in bounds (the words above
    // render per T1732 as `selectable_label`s; clicking one sets
    // `selected_word`). It wires the T1730 word ops over the selected
    // cue's `words` vec: Apply -> [`edit_word_text`] on the
    // `word_edit_draft` bound to the TextEdit below, Split word ->
    // [`split_word_at`] at the midpoint char count, Merge with next ->
    // [`merge_word_with_next`], and the Nudge buttons -> [`retime_word`]
    // shifted by -/+0.1s (the op clamps to the neighbour window).
    // Disabled states mirror each op's preconditions cheaply from a
    // snapshot taken before the TextEdit borrows the draft: Apply needs
    // a non-blank draft, Split needs a mid-word char offset
    // (`0 < midpoint < char_len`), Merge needs a next word, and a nudge
    // needs its clamped span to keep `end > start` (the same
    // sanitize/clamp arithmetic `retime_word` applies). The ops
    // re-check every guard on click, so a stale snapshot can at worst
    // no-op. A no-input frame only renders the row (the headless
    // invariant): no button is clicked, so no op runs. Split/merge/
    // nudge/edit all keep the selection valid at the same index (the
    // first half / merged word / retimed word). Writing edits back to
    // the model and refreshing the parent cue's `text` stay the
    // caller's job (see the ops' section note).
    if let Some((cue_index, word_index)) = state.selected_word {
        // Owned snapshot (text, times, counts, neighbour window) so no
        // reference into `cues` is held while the TextEdit mutably
        // borrows `word_edit_draft` or an op mutably borrows the words.
        let snapshot = state.cues.get(cue_index).and_then(|cue| {
            cue.words.get(word_index).map(|word| {
                (
                    word.text.clone(),
                    word.start_sec,
                    word.end_sec,
                    cue.words.len(),
                    word.text.chars().count(),
                    if word_index == 0 {
                        0.0
                    } else {
                        sanitize_sec(cue.words[word_index - 1].end_sec)
                    },
                    if word_index + 1 >= cue.words.len() {
                        f64::INFINITY
                    } else {
                        sanitize_sec(cue.words[word_index + 1].start_sec)
                    },
                )
            })
        });
        if let Some((
            selected_text,
            word_start_sec,
            word_end_sec,
            word_count,
            char_len,
            lo_sec,
            hi_sec,
        )) = snapshot
        {
            let midpoint = char_len / 2;
            let can_split = midpoint > 0 && midpoint < char_len;
            let can_merge = word_index + 1 < word_count;
            let can_nudge = |delta: f64| -> bool {
                let new_start = word_start_sec + delta;
                let new_end = word_end_sec + delta;
                if !new_start.is_finite() || !new_end.is_finite() {
                    return false;
                }
                sanitize_sec(new_start).max(lo_sec) < sanitize_sec(new_end).min(hi_sec)
            };
            let can_nudge_earlier = can_nudge(-0.1);
            let can_nudge_later = can_nudge(0.1);
            let mut apply_clicked = false;
            let mut split_clicked = false;
            let mut merge_clicked = false;
            let mut earlier_clicked = false;
            let mut later_clicked = false;
            ui.horizontal(|ui| {
                ui.label(format!("Selected word: {selected_text}"));
                ui.label("Edit word:");
                ui.add(
                    egui::TextEdit::singleline(&mut state.word_edit_draft)
                        .hint_text("Edit word"),
                );
                // `edit_word_text` rejects blank-after-trim input, so
                // Apply is disabled exactly while the draft is blank.
                // Read after the TextEdit so a keystroke this frame
                // enables it in the same frame.
                let can_apply = !state.word_edit_draft.trim().is_empty();
                if ui
                    .add_enabled(can_apply, egui::Button::new("Apply"))
                    .clicked()
                {
                    apply_clicked = true;
                }
            });
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(can_split, egui::Button::new("Split word"))
                    .clicked()
                {
                    split_clicked = true;
                }
                if ui
                    .add_enabled(can_merge, egui::Button::new("Merge with next"))
                    .clicked()
                {
                    merge_clicked = true;
                }
                if ui
                    .add_enabled(can_nudge_earlier, egui::Button::new("Nudge word earlier"))
                    .clicked()
                {
                    earlier_clicked = true;
                }
                if ui
                    .add_enabled(can_nudge_later, egui::Button::new("Nudge word later"))
                    .clicked()
                {
                    later_clicked = true;
                }
            });
            // Apply the clicked op after the UI rows: each op re-checks
            // its guards (`false` = untouched) and only the selected
            // cue's words vec is touched. The draft is cloned first so
            // its borrow never overlaps the words borrow.
            if apply_clicked {
                let draft = state.word_edit_draft.clone();
                if let Some(cue) = state.cues.get_mut(cue_index) {
                    let _ = edit_word_text(&mut cue.words, word_index, &draft);
                }
            }
            if split_clicked {
                if let Some(cue) = state.cues.get_mut(cue_index) {
                    let _ = split_word_at(&mut cue.words, word_index, midpoint);
                }
            }
            if merge_clicked {
                if let Some(cue) = state.cues.get_mut(cue_index) {
                    let _ = merge_word_with_next(&mut cue.words, word_index);
                }
            }
            if earlier_clicked {
                if let Some(cue) = state.cues.get_mut(cue_index) {
                    let _ = retime_word(
                        &mut cue.words,
                        word_index,
                        word_start_sec - 0.1,
                        word_end_sec - 0.1,
                    );
                }
            }
            if later_clicked {
                if let Some(cue) = state.cues.get_mut(cue_index) {
                    let _ = retime_word(
                        &mut cue.words,
                        word_index,
                        word_start_sec + 0.1,
                        word_end_sec + 0.1,
                    );
                }
            }
        }
    }

    if let Some((cue_index, word_index)) = pending_click {
        state.click_word(cue_index, word_index)
    } else if let Some(cue_index) = pending_header_click {
        state.click_cue(cue_index)
    } else {
        // Enter/Button jump this frame: seek to the match's first word.
        pending_seek_from_match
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

    // -- word editing (MIGRATION 3.8.1 PARTIAL) -------------------------------

    #[test]
    fn edit_word_text_trims_replaces_text_only_and_guards() {
        let mut words = vec![
            view_word("hello", 0.0, 1.0),
            view_word("world", 1.0, 2.0),
        ];
        assert!(edit_word_text(&mut words, 0, "  café☕  "));
        assert_eq!(
            words,
            vec![
                view_word("café☕", 0.0, 1.0),
                view_word("world", 1.0, 2.0),
            ]
        );
        // Only the ends are trimmed; interior whitespace is preserved.
        assert!(edit_word_text(&mut words, 1, "  big   world "));
        assert_eq!(words[1].text, "big   world");
        assert_eq!((words[1].start_sec, words[1].end_sec), (1.0, 2.0));

        // Blank replacements and out-of-bounds indices: false, untouched.
        let before = words.clone();
        for (index, text) in [(0usize, ""), (0, "   "), (1, "\t\n"), (2, "x"), (99, "x")] {
            assert!(
                !edit_word_text(&mut words, index, text),
                "index={index} text={text:?}"
            );
            assert_eq!(words, before);
        }
        let mut empty: Vec<TranscriptWordView> = Vec::new();
        assert!(!edit_word_text(&mut empty, 0, "x"));
        assert!(empty.is_empty());
    }

    #[test]
    fn retime_word_clamps_to_neighbours_and_guards() {
        let fixture = || {
            vec![
                view_word("a", 0.0, 1.0),
                view_word("b", 1.0, 2.0),
                view_word("c", 2.0, 3.0),
            ]
        };
        // (new_start, new_end, expected_start, expected_end, expected_ok);
        // the middle word's neighbour window is [1.0, 2.0].
        let cases = [
            (1.25, 1.75, 1.25, 1.75, true),
            (0.0, 99.0, 1.0, 2.0, true),
            (0.5, 1.5, 1.0, 1.5, true),
            (1.5, 2.5, 1.5, 2.0, true),
            (-1.0, 1.5, 1.0, 1.5, true),
            (2.5, 2.75, 1.0, 2.0, false),
            (1.0, 1.0, 1.0, 2.0, false),
            (2.0, 2.0, 1.0, 2.0, false),
            (1.75, 1.25, 1.0, 2.0, false),
            (f64::NAN, 1.5, 1.0, 2.0, false),
            (1.5, f64::INFINITY, 1.0, 2.0, false),
            (1.5, f64::NAN, 1.0, 2.0, false),
            (f64::NEG_INFINITY, 1.5, 1.0, 2.0, false),
        ];
        for (new_start, new_end, expected_start, expected_end, expected_ok) in cases {
            let mut words = fixture();
            let before = words.clone();
            assert_eq!(
                retime_word(&mut words, 1, new_start, new_end),
                expected_ok,
                "retime ({new_start}, {new_end})"
            );
            if expected_ok {
                assert_eq!(words[1], view_word("b", expected_start, expected_end));
                assert_eq!(words[0], before[0]);
                assert_eq!(words[2], before[2]);
            } else {
                assert_eq!(words, before, "retime ({new_start}, {new_end})");
            }
        }

        // Edge words have only one neighbour bound (the other side is the
        // 0.0 floor / unbounded).
        let mut words = fixture();
        assert!(retime_word(&mut words, 0, 0.0, 99.0));
        assert_eq!(words[0], view_word("a", 0.0, 1.0));
        let mut words = fixture();
        assert!(retime_word(&mut words, 2, 0.0, 99.0));
        assert_eq!(words[2], view_word("c", 2.0, 99.0));

        let mut single = vec![view_word("only", 5.0, 6.0)];
        assert!(retime_word(&mut single, 0, -2.0, 0.5));
        assert_eq!(single, vec![view_word("only", 0.0, 0.5)]);

        // Overlapping neighbours (prev.end > next.start): the window is
        // empty, so every retime is degenerate after clamping.
        let mut overlapping = vec![
            view_word("a", 0.0, 3.0),
            view_word("b", 1.0, 2.0),
            view_word("c", 2.0, 4.0),
        ];
        let before = overlapping.clone();
        assert!(!retime_word(&mut overlapping, 1, 1.25, 1.75));
        assert_eq!(overlapping, before);

        // Out of bounds: false, untouched.
        let mut words = fixture();
        let before = words.clone();
        for index in [3usize, 99] {
            assert!(!retime_word(&mut words, index, 0.0, 1.0));
            assert_eq!(words, before);
        }
        let mut empty: Vec<TranscriptWordView> = Vec::new();
        assert!(!retime_word(&mut empty, 0, 0.0, 1.0));
        assert!(empty.is_empty());
    }

    #[test]
    fn split_word_at_splits_on_char_boundaries_proportionally() {
        // (offset, first_text, second_text, mid) over "abcd" in [0.0, 2.0].
        let cases = [
            (1usize, "a", "bcd", 0.5_f64),
            (2, "ab", "cd", 1.0),
            (3, "abc", "d", 1.5),
        ];
        for (offset, first, second, mid) in cases {
            let mut words = vec![
                view_word("abcd", 0.0, 2.0),
                view_word("post", 2.0, 3.0),
            ];
            assert!(split_word_at(&mut words, 0, offset), "offset={offset}");
            assert_eq!(
                words,
                vec![
                    view_word(first, 0.0, mid),
                    view_word(second, mid, 2.0),
                    view_word("post", 2.0, 3.0),
                ]
            );
        }

        // Char (not byte) boundaries: "café" is 4 chars / 5 bytes and
        // "éééé" is 4 chars / 8 bytes, so byte-based splitting would
        // panic or mangle the text.
        let mut words = vec![view_word("café", 0.0, 2.0)];
        assert!(split_word_at(&mut words, 0, 3));
        assert_eq!(
            words,
            vec![view_word("caf", 0.0, 1.5), view_word("é", 1.5, 2.0)]
        );

        let mut words = vec![view_word("éééé", 2.0, 4.0)];
        assert!(split_word_at(&mut words, 0, 2));
        assert_eq!(
            words,
            vec![view_word("éé", 2.0, 3.0), view_word("éé", 3.0, 4.0)]
        );

        let mut words = vec![view_word("a☕b☕", 0.0, 1.0)];
        assert!(split_word_at(&mut words, 0, 2));
        assert_eq!(
            words,
            vec![
                view_word("a☕", 0.0, 0.5),
                view_word("b☕", 0.5, 1.0),
            ]
        );

        // offset 0 / len / past len, single-char words, and OOB indices:
        // false, untouched.
        let mut words = vec![view_word("abcd", 0.0, 2.0), view_word("x", 2.0, 3.0)];
        let before = words.clone();
        for (index, offset) in [
            (0usize, 0usize),
            (0, 4),
            (0, 5),
            (0, 99),
            (1, 0),
            (1, 1),
            (1, 2),
            (2, 1),
            (99, 1),
        ] {
            assert!(
                !split_word_at(&mut words, index, offset),
                "index={index} offset={offset}"
            );
            assert_eq!(words, before);
        }
        let mut empty: Vec<TranscriptWordView> = Vec::new();
        assert!(!split_word_at(&mut empty, 0, 1));
        assert!(empty.is_empty());
        let mut blank = vec![view_word("", 0.0, 1.0)];
        assert!(!split_word_at(&mut blank, 0, 0));
        assert!(!split_word_at(&mut blank, 0, 1));
        assert_eq!(blank, vec![view_word("", 0.0, 1.0)]);
    }

    #[test]
    fn merge_word_with_next_joins_trimmed_union_and_guards() {
        let mut words = vec![
            view_word("hello", 0.0, 1.0),
            view_word("world", 1.0, 2.0),
            view_word("again", 2.0, 3.0),
        ];
        assert!(merge_word_with_next(&mut words, 0));
        assert_eq!(
            words,
            vec![
                view_word("hello world", 0.0, 2.0),
                view_word("again", 2.0, 3.0),
            ]
        );
        // Merging the joined word with its new next word chains the union.
        assert!(merge_word_with_next(&mut words, 0));
        assert_eq!(words, vec![view_word("hello world again", 0.0, 3.0)]);

        // Trimmed single-space join table.
        for (first, second, joined) in [
            ("  hello  ", "  world  ", "hello world"),
            ("hello", "   ", "hello"),
            ("   ", "world", "world"),
            ("  ", " ", ""),
            ("big   cat", "sat", "big   cat sat"),
        ] {
            let mut words = vec![view_word(first, 0.0, 1.0), view_word(second, 1.0, 2.0)];
            assert!(
                merge_word_with_next(&mut words, 0),
                "{first:?} + {second:?}"
            );
            assert_eq!(words, vec![view_word(joined, 0.0, 2.0)]);
        }

        // Span union is min-start / max-end even when out of order.
        let mut words = vec![view_word("a", 2.0, 3.0), view_word("b", 0.0, 1.0)];
        assert!(merge_word_with_next(&mut words, 0));
        assert_eq!(words, vec![view_word("a b", 0.0, 3.0)]);

        // Last word, out-of-bounds, single word, empty vec: false, untouched.
        let mut words = vec![view_word("hello", 0.0, 1.0), view_word("world", 1.0, 2.0)];
        let before = words.clone();
        for index in [1usize, 2, 99] {
            assert!(!merge_word_with_next(&mut words, index));
            assert_eq!(words, before);
        }
        let mut single = vec![view_word("only", 0.0, 1.0)];
        assert!(!merge_word_with_next(&mut single, 0));
        assert_eq!(single, vec![view_word("only", 0.0, 1.0)]);
        let mut empty: Vec<TranscriptWordView> = Vec::new();
        assert!(!merge_word_with_next(&mut empty, 0));
        assert!(empty.is_empty());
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
    fn count_search_matches_trims_and_matches_case_insensitive_substring() {
        let cues = search_fixture();
        // Trimmed, case-insensitive substring over the cue text.
        assert_eq!(search_match_cue_indices(&cues, "  WORLD "), vec![0, 1]);
        assert_eq!(count_search_matches(&cues, "  WORLD "), 2);
        // Partial-word substring (legacy rule, not token equality).
        assert_eq!(search_match_cue_indices(&cues, "hell"), vec![0]);
        assert_eq!(count_search_matches(&cues, "wor"), 2);
        assert_eq!(search_match_cue_indices(&cues, "zzz"), Vec::<usize>::new());
        assert_eq!(count_search_matches(&cues, "zzz"), 0);
        // Count is per cue, not per occurrence.
        let repeated = vec![TranscriptCueView::new(
            "r",
            0.0,
            1.0,
            "world world world",
            None,
            Vec::new(),
        )];
        assert_eq!(search_match_cue_indices(&repeated, "world"), vec![0]);
        assert_eq!(count_search_matches(&repeated, "world"), 1);
        // Empty slice never matches.
        let none: Vec<TranscriptCueView> = Vec::new();
        assert_eq!(search_match_cue_indices(&none, "world"), Vec::<usize>::new());
        assert_eq!(count_search_matches(&none, "world"), 0);
    }

    #[test]
    fn count_search_matches_blank_query_is_zero_not_all_cues() {
        let cues = search_fixture();
        for query in ["", "   ", "\t\n"] {
            assert_eq!(search_match_cue_indices(&cues, query), Vec::<usize>::new());
            assert_eq!(count_search_matches(&cues, query), 0);
        }
        // Contrast: the no-filter count treats blank as "every cue".
        assert_eq!(matching_cue_count(&cues, ""), 3);
        // A bare `speaker:` activates nothing either.
        assert_eq!(search_match_cue_indices(&cues, "speaker:"), Vec::<usize>::new());
        assert_eq!(count_search_matches(&cues, "speaker:"), 0);
    }

    #[test]
    fn count_search_matches_mirrors_legacy_speaker_and_word_fields() {
        let cues = search_fixture();
        // Speaker-name substring (legacy `cue_matches_search` field).
        assert_eq!(search_match_cue_indices(&cues, "ada"), vec![0]);
        assert_eq!(count_search_matches(&cues, "ADA"), 1);
        // `speaker:` prefix restricts to that speaker, then substring.
        assert_eq!(search_match_cue_indices(&cues, "speaker:Ada world"), vec![0]);
        assert_eq!(count_search_matches(&cues, "speaker:Bob world"), 0);
        // Speaker-only query matches every cue by that speaker.
        assert_eq!(search_match_cue_indices(&cues, "speaker:Bob"), vec![2]);
        // Word texts are searched even when the cue text differs.
        let edited = vec![TranscriptCueView::new(
            "c9",
            0.0,
            1.0,
            "edited text",
            None,
            vec![view_word("original", 0.0, 1.0)],
        )];
        assert_eq!(search_match_cue_indices(&edited, "ORIGINAL"), vec![0]);
        assert_eq!(count_search_matches(&edited, "original"), 1);
        // Substring, not the phrase token matcher: interior spacing is
        // part of the needle, so a double space does not match.
        assert_eq!(search_match_cue_indices(&cues, "hello world"), vec![0]);
        assert_eq!(search_match_cue_indices(&cues, "hello  world"), Vec::<usize>::new());
        // Count always agrees with the indices helper.
        for query in ["world", "ada", "speaker:Ada", "zzz", ""] {
            assert_eq!(
                count_search_matches(&cues, query),
                search_match_cue_indices(&cues, query).len()
            );
        }
    }

    #[test]
    fn search_highlight_spans_ascii_byte_ranges() {
        // Exact half-open byte ranges into the original text, in order,
        // with the original casing preserved when sliced.
        let text = "Hello hello HELLO";
        let spans = search_highlight_spans(text, "hello");
        assert_eq!(spans, vec![(0, 5), (6, 11), (12, 17)]);
        let slices: Vec<&str> = spans.iter().map(|&(a, b)| &text[a..b]).collect();
        assert_eq!(slices, vec!["Hello", "hello", "HELLO"]);
        // Trimmed + case-insensitive (via `normalize_search_query`).
        assert_eq!(
            search_highlight_spans(text, "  HeLLo\t"),
            vec![(0, 5), (6, 11), (12, 17)]
        );
        // Interior substring, not just whole words.
        assert_eq!(search_highlight_spans("Hello", "ell"), vec![(1, 4)]);
        assert_eq!(&"Hello"[1..4], "ell");
    }

    #[test]
    fn search_highlight_spans_blank_no_match_and_edges() {
        for query in ["", "   ", "\t\n"] {
            assert_eq!(
                search_highlight_spans("hello", query),
                Vec::<(usize, usize)>::new()
            );
        }
        assert_eq!(
            search_highlight_spans("", "hello"),
            Vec::<(usize, usize)>::new()
        );
        assert_eq!(
            search_highlight_spans("hello", "zzz"),
            Vec::<(usize, usize)>::new()
        );
        assert_eq!(
            search_highlight_spans("hi", "hello"),
            Vec::<(usize, usize)>::new()
        );
        // Interior spacing is part of the needle (legacy substring rule).
        assert_eq!(
            search_highlight_spans("hello world", "hello  world"),
            Vec::<(usize, usize)>::new()
        );
        assert_eq!(search_highlight_spans("hello world", "o w"), vec![(4, 7)]);
    }

    #[test]
    fn search_highlight_spans_non_overlapping_left_to_right() {
        assert_eq!(search_highlight_spans("aaaa", "aa"), vec![(0, 2), (2, 4)]);
        // The would-be overlapping hit at offset 1 is skipped.
        assert_eq!(search_highlight_spans("aaa", "aa"), vec![(0, 2)]);
        assert_eq!(search_highlight_spans("ababab", "abab"), vec![(0, 4)]);
        assert_eq!(search_highlight_spans("aaa", "a"), vec![(0, 1), (1, 2), (2, 3)]);
    }

    #[test]
    fn search_highlight_spans_unicode_byte_ranges() {
        // `é`/`É` are 2 bytes each: ranges are byte (not char) offsets
        // into the original, and slicing yields the original casing.
        let text = "Café CAFÉ";
        let spans = search_highlight_spans(text, "café");
        assert_eq!(spans, vec![(0, 5), (6, 11)]);
        let slices: Vec<&str> = spans.iter().map(|&(a, b)| &text[a..b]).collect();
        assert_eq!(slices, vec!["Café", "CAFÉ"]);
        assert_eq!(search_highlight_spans(text, "FÉ"), vec![(2, 5), (8, 11)]);
        // Lower-case expansion: 'İ' (2 bytes) lowers to "i\u{307}", so
        // a query matching only part of the expansion snaps outward to
        // the whole original char (documented approximation). The
        // reverse — query expands, text is the 2-char sequence —
        // matches both chars exactly ('i' 1 byte + combining dot 2).
        assert_eq!(search_highlight_spans("\u{130}", "i"), vec![(0, 2)]);
        assert_eq!(&"\u{130}"[0..2], "\u{130}");
        assert_eq!(search_highlight_spans("i\u{307}", "\u{130}"), vec![(0, 3)]);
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

    // -- phrase-accurate word search (web token-matcher mirror) ----------------

    fn tm(cue_index: usize, start: usize, end: usize) -> TranscriptMatch {
        TranscriptMatch::new(cue_index, start..end)
    }

    #[test]
    fn phrase_search_matches_consecutive_word_tokens() {
        let cues = search_fixture();
        assert_eq!(
            search_transcript_words(&cues, "hello world"),
            vec![tm(0, 0, 2)]
        );
        assert_eq!(
            search_transcript_words(&cues, "hello world")[0].word_count(),
            2
        );
        // Word order matters: the reversed phrase is not consecutive.
        assert!(search_transcript_words(&cues, "world hello").is_empty());
        // Lone token: substring inside a word, like web.
        assert_eq!(search_transcript_words(&cues, "hello"), vec![tm(0, 0, 1)]);
        assert_eq!(
            search_transcript_words(&cues, "world"),
            vec![tm(0, 1, 2), tm(1, 1, 2)]
        );
        assert!(search_transcript_words(&cues, "zzz").is_empty());
    }

    #[test]
    fn phrase_search_is_within_cue_only_documented_divergence_from_web() {
        // Web searches a flat word list (`transcript.ts:181-183`), so its
        // phrase can span cues ("World" ends cue 0, "goodbye" starts
        // cue 1). Native matches are cue-anchored, so this never matches.
        let cues = search_fixture();
        assert!(search_transcript_words(&cues, "world goodbye").is_empty());
    }

    #[test]
    fn phrase_search_tokens_are_punctuation_insensitive() {
        let cues = vec![TranscriptCueView::new(
            "p",
            0.0,
            3.0,
            "Hello, brave world!",
            None,
            vec![
                view_word("Hello,", 0.0, 1.0),
                view_word("brave", 1.0, 2.0),
                view_word("world!", 2.0, 3.0),
            ],
        )];
        assert_eq!(
            search_transcript_words(&cues, "hello brave world"),
            vec![tm(0, 0, 3)]
        );
        assert_eq!(search_transcript_words(&cues, "HELLO"), vec![tm(0, 0, 1)]);

        // Stripping concatenates: "well-known" is one token "wellknown",
        // so the two-token query "well known" does not match it.
        let hyphen = vec![TranscriptCueView::new(
            "h",
            0.0,
            2.0,
            "well-known thing",
            None,
            vec![view_word("well-known", 0.0, 1.0), view_word("thing", 1.0, 2.0)],
        )];
        assert_eq!(
            search_transcript_words(&hyphen, "wellknown thing"),
            vec![tm(0, 0, 2)]
        );
        assert!(search_transcript_words(&hyphen, "well known").is_empty());

        // Apostrophes survive normalization (web keeps `'`).
        let contraction = vec![TranscriptCueView::new(
            "d",
            0.0,
            2.0,
            "don't stop",
            None,
            vec![view_word("don't", 0.0, 1.0), view_word("stop", 1.0, 2.0)],
        )];
        assert_eq!(
            search_transcript_words(&contraction, "don't stop"),
            vec![tm(0, 0, 2)]
        );
        assert!(search_transcript_words(&contraction, "dont stop").is_empty());
    }

    #[test]
    fn search_token_normalization_and_unicode_case_folding() {
        assert_eq!(normalize_search_token("HÉLLO,"), "héllo");
        assert_eq!(normalize_search_token("don't"), "don't");
        assert_eq!(normalize_search_token("well-known"), "wellknown");
        assert_eq!(normalize_search_token("!!!"), "");

        let cues = vec![TranscriptCueView::new(
            "u",
            0.0,
            2.0,
            "CAFÉ NAÏVE",
            None,
            vec![view_word("CAFÉ", 0.0, 1.0), view_word("NAÏVE", 1.0, 2.0)],
        )];
        assert_eq!(
            search_transcript_words(&cues, "café naïve"),
            vec![tm(0, 0, 2)]
        );
        // Lone-token substring is folded too.
        assert_eq!(search_transcript_words(&cues, "CAF"), vec![tm(0, 0, 1)]);
    }

    #[test]
    fn phrase_search_is_non_overlapping_and_multi_token_is_exact() {
        // Web advances past a hit: "a a" in "a a a" counts once.
        let cues = vec![TranscriptCueView::new(
            "a",
            0.0,
            3.0,
            "a a a",
            None,
            vec![
                view_word("a", 0.0, 1.0),
                view_word("a", 1.0, 2.0),
                view_word("a", 2.0, 3.0),
            ],
        )];
        assert_eq!(search_transcript_words(&cues, "a a"), vec![tm(0, 0, 2)]);
        assert_eq!(
            search_transcript_words(&cues, "a"),
            vec![tm(0, 0, 1), tm(0, 1, 2), tm(0, 2, 3)]
        );

        // Multi-token queries compare whole tokens, not substrings;
        // only a lone token searches inside a word.
        let cues = vec![TranscriptCueView::new(
            "t",
            0.0,
            1.0,
            "transcript",
            None,
            vec![view_word("transcript", 0.0, 1.0)],
        )];
        assert!(search_transcript_words(&cues, "tran script").is_empty());
        assert_eq!(search_transcript_words(&cues, "tran"), vec![tm(0, 0, 1)]);
    }

    #[test]
    fn phrase_search_falls_back_to_text_tokens_without_words() {
        // No words vec (e.g. `TranscriptCueView::new` with text only):
        // token positions are the text's whitespace tokens, mirroring
        // the speaker-run word-count fallback.
        let cues = vec![TranscriptCueView::new(
            "f",
            0.0,
            4.0,
            "Hello, brave new world",
            None,
            vec![],
        )];
        assert_eq!(
            search_transcript_words(&cues, "brave new"),
            vec![tm(0, 1, 3)]
        );
        assert_eq!(
            search_transcript_words(&cues, "hello brave new world"),
            vec![tm(0, 0, 4)]
        );
        let blank = vec![TranscriptCueView::new("b", 0.0, 1.0, "  ", None, vec![])];
        assert!(search_transcript_words(&blank, "hello").is_empty());
    }

    #[test]
    fn phrase_search_empty_or_punctuation_only_query_has_no_matches() {
        let cues = search_fixture();
        for query in ["", "   ", "!!!", " , "] {
            assert!(
                search_transcript_words(&cues, query).is_empty(),
                "query {query:?} yields no tokens"
            );
        }
    }

    // -- fuzzy search (T1302, FUZZY-SEARCH-DESIGN.md T1118 §6) -----------------

    fn toks(tokens: &[&str]) -> Vec<String> {
        tokens.iter().map(|token| token.to_string()).collect()
    }

    fn tms(cue_index: usize, start: usize, end: usize, score: usize) -> TranscriptMatch {
        TranscriptMatch::with_score(cue_index, start..end, score)
    }

    #[test]
    fn fuzzy_edit_distance_table() {
        // §6.1 vectors.
        let cases: &[(&str, &str, usize)] = &[
            ("", "", 0),
            ("abc", "", 3),
            ("", "abc", 3),
            ("abc", "abc", 0),
            ("kitten", "sitting", 3),
            ("transcrpt", "transcript", 1),
            ("flaw", "lawn", 2),
            // Char-based proof: a byte-based DP would give 2 here.
            ("café", "cafe", 1),
            ("abcdef", "uvwxyz", 6),
            ("aaa", "aa", 1),
        ];
        for &(a, b, expected) in cases {
            assert_eq!(edit_distance(a, b), expected, "edit_distance({a:?}, {b:?})");
            assert_eq!(edit_distance(b, a), expected, "reversed ({b:?}, {a:?})");
        }
    }

    #[test]
    fn fuzzy_token_budget_follows_d1_char_rule() {
        // §3.2/D1: empty -> 0, 1..=4 chars -> 1, >=5 chars -> 2.
        assert_eq!(fuzzy_token_budget(""), 0);
        assert_eq!(fuzzy_token_budget("a"), 1);
        assert_eq!(fuzzy_token_budget("abcd"), 1);
        assert_eq!(fuzzy_token_budget("abcde"), 2);
        assert_eq!(fuzzy_token_budget("transcript"), 2);
        // Char counts, not bytes: "café" is 4 chars (5 bytes) -> 1.
        assert_eq!(fuzzy_token_budget("café"), 1);
        assert_eq!(fuzzy_token_budget("ééééé"), 2);
    }

    #[test]
    fn fuzzy_token_match_vectors() {
        // §6.2 vectors († rows encode the D1 budget and differ from web).
        let cases: &[(&str, &[&str], Option<(std::ops::Range<usize>, usize)>)] = &[
            ("transcrpt", &["the", "transcript", "editor"], Some((1..2, 1))),
            ("transcript", &["the", "transcript", "editor"], Some((1..2, 0))),
            ("tran", &["transcript"], Some((0..1, 0))),
            ("word", &["ward", "work", "wore"], Some((0..1, 1))),
            ("wrld", &["world"], Some((0..1, 1))),
            ("time", &["tame"], Some((0..1, 1))),
            ("book", &["back"], None),
            ("cat", &["bat"], Some((0..1, 1))),
            ("tho", &["the"], Some((0..1, 1))),
            ("teh", &["the"], None),
            ("editr", &["editor"], Some((0..1, 1))),
            ("world", &["ourld"], Some((0..1, 2))),
            ("transcript", &["trenscrpt"], Some((0..1, 2))),
            ("hello", &["hallo"], Some((0..1, 1))),
            ("zzz", &["the"], None),
            ("transcrpt", &[], None),
            ("", &["the"], None),
        ];
        for (query, cue_tokens, expected) in cases {
            assert_eq!(
                fuzzy_token_match(query, &toks(cue_tokens)),
                *expected,
                "query {query:?} over {cue_tokens:?}"
            );
        }
    }

    #[test]
    fn fuzzy_phrase_match_vectors() {
        // §6.3 vectors.
        let cases: &[(&[&str], &[&str], Option<(std::ops::Range<usize>, usize)>)] = &[
            (
                &["transcrpt", "editr"],
                &["the", "transcript", "editor", "show"],
                Some((1..3, 2)),
            ),
            (
                &["transcrpt", "editr"],
                &["transcript", "show", "editor"],
                None,
            ),
            (&["hello", "wrld"], &["hello", "world"], Some((0..2, 1))),
            (&["hello", "world"], &["hello", "world"], Some((0..2, 0))),
            (&["transcrpt", "zzzzzz"], &["transcript", "editor"], None),
            (&["cat", "dog"], &["bat", "dog", "cat", "bog"], Some((0..2, 1))),
            (&[], &["the"], None),
            (&["a", "b", "c"], &["a", "b"], None),
        ];
        for (query, cue_tokens, expected) in cases {
            assert_eq!(
                fuzzy_phrase_match(&toks(query), &toks(cue_tokens)),
                *expected,
                "query {query:?} over {cue_tokens:?}"
            );
        }
        // Single-token input defers to fuzzy_token_match scoring:
        // substring counts as score 0 (§4).
        assert_eq!(
            fuzzy_phrase_match(&toks(&["tran"]), &toks(&["transcript"])),
            Some((0..1, 0))
        );
    }

    #[test]
    fn fuzzy_search_enumerates_every_occurrence_and_is_superset_of_exact() {
        // D3: occurrence-complete enumeration, not best-per-cue.
        let cues = vec![TranscriptCueView::new(
            "r",
            0.0,
            3.0,
            "transcript editor transcript",
            None,
            vec![
                view_word("transcript", 0.0, 1.0),
                view_word("editor", 1.0, 2.0),
                view_word("transcript", 2.0, 3.0),
            ],
        )];
        let typo_hits = vec![tms(0, 0, 1, 1), tms(0, 2, 3, 1)];
        assert_eq!(
            search_transcript_words_fuzzy_filtered(&cues, "transcrpt", None, true),
            typo_hits
        );
        assert_eq!(
            search_transcript_words_fuzzy(&cues, "transcrpt", None),
            typo_hits
        );
        // Exact entry points find nothing for the typo (regression lock).
        assert!(search_transcript_words(&cues, "transcrpt").is_empty());
        assert!(search_transcript_words_filtered(&cues, "transcrpt", None).is_empty());

        // Monotonic superset at occurrence level for exact queries:
        // every exact range reappears under fuzzy-on, at score 0.
        for query in ["transcript", "transcript editor", "editor"] {
            let exact = search_transcript_words_filtered(&cues, query, None);
            let fuzzy = search_transcript_words_fuzzy_filtered(&cues, query, None, true);
            assert!(!exact.is_empty(), "query {query:?}");
            for hit in &exact {
                assert!(
                    fuzzy.iter().any(|fuzzy_hit| {
                        fuzzy_hit.cue_index == hit.cue_index
                            && fuzzy_hit.word_range == hit.word_range
                            && fuzzy_hit.score == 0
                    }),
                    "query {query:?}: exact hit {hit:?} missing from fuzzy {fuzzy:?}"
                );
            }
        }

        // Fuzzy phrase over the text-token fallback, scores summed.
        let phrase_cues = vec![TranscriptCueView::new(
            "p",
            0.0,
            4.0,
            "the transcript editor show",
            None,
            vec![],
        )];
        assert_eq!(
            search_transcript_words_fuzzy(&phrase_cues, "transcrpt editr", None),
            vec![tms(0, 1, 3, 2)]
        );
    }

    #[test]
    fn fuzzy_search_is_within_cue_and_non_overlapping() {
        // Panel-level §6.3 rows: a phrase split across cues never matches,
        // and a hit advances past its window.
        let split = vec![
            TranscriptCueView::new("a", 0.0, 2.0, "hello transcript", None, vec![]),
            TranscriptCueView::new("b", 2.0, 4.0, "editor show", None, vec![]),
        ];
        assert!(
            search_transcript_words_fuzzy(&split, "transcrpt editr", None).is_empty()
        );

        let triples = vec![TranscriptCueView::new(
            "t",
            0.0,
            3.0,
            "aa aa aa",
            None,
            vec![
                view_word("aa", 0.0, 1.0),
                view_word("aa", 1.0, 2.0),
                view_word("aa", 2.0, 3.0),
            ],
        )];
        assert_eq!(
            search_transcript_words_fuzzy(&triples, "aa aa", None),
            vec![tm(0, 0, 2)]
        );
    }

    #[test]
    fn fuzzy_guardrails_query_token_cap_falls_back_to_exact() {
        assert_eq!(MAX_FUZZY_QUERY_TOKENS, 8);
        // 9 query tokens, each 1 edit from the cue's tokens: over the cap
        // fuzzy is disabled entirely, so the typo query finds nothing —
        // but the exact 9-token query still matches with fuzzy on or off.
        let cue_text = "baaaa cbbbb dcccc edddd feeee gffff hgggg ihhhh jiiii";
        let cues = vec![TranscriptCueView::new("c", 0.0, 9.0, cue_text, None, vec![])];
        let typo_query = "aaaaa bbbbb ccccc ddddd eeeee fffff ggggg hhhhh iiiii";
        assert!(
            search_transcript_words_fuzzy_filtered(&cues, typo_query, None, true).is_empty()
        );
        assert_eq!(
            search_transcript_words_fuzzy_filtered(&cues, cue_text, None, true),
            vec![tm(0, 0, 9)]
        );
        assert_eq!(
            search_transcript_words_fuzzy_filtered(&cues, cue_text, None, false),
            vec![tm(0, 0, 9)]
        );
    }

    #[test]
    fn fuzzy_guardrail_cue_cap_keeps_exact_hits() {
        assert_eq!(MAX_FUZZY_CUES_SCANNED, 10_000);
        // §6.4 cue-cap row: the fuzzy-only hit sits in cue index 10,000
        // (the 10001st cue), past the cap; the exact hit there is found.
        let mut cues: Vec<TranscriptCueView> = (0..10_000)
            .map(|index| {
                TranscriptCueView::new(
                    format!("filler-{index}"),
                    index as f64,
                    index as f64 + 1.0,
                    "filler",
                    None,
                    vec![],
                )
            })
            .collect();
        cues.push(TranscriptCueView::new(
            "last",
            10_000.0,
            10_001.0,
            "transcript",
            None,
            vec![],
        ));
        assert_eq!(cues.len(), 10_001);
        assert!(
            search_transcript_words_fuzzy_filtered(&cues, "transcrpt", None, true).is_empty()
        );
        assert_eq!(
            search_transcript_words_fuzzy_filtered(&cues, "transcript", None, true),
            vec![tm(10_000, 0, 1)]
        );
        assert_eq!(
            search_transcript_words_fuzzy_filtered(&cues, "transcript", None, false),
            vec![tm(10_000, 0, 1)]
        );
    }

    #[test]
    fn fuzzy_guardrail_long_tokens_never_fuzzy_match() {
        assert_eq!(MAX_FUZZY_TOKEN_CHARS, 64);
        // §6.4 long-token row: a 65-char token 1 edit away does not
        // fuzzy-match, but exact/substring hits are unaffected.
        let query = "a".repeat(65);
        let variant = format!("b{}", "a".repeat(64));
        assert_eq!(fuzzy_token_match(&query, &toks(&[&variant])), None);
        assert_eq!(
            fuzzy_token_match(&query, &toks(&[&query])),
            Some((0..1, 0))
        );

        let typo_cue = vec![TranscriptCueView::new("t", 0.0, 1.0, variant.as_str(), None, vec![])];
        assert!(search_transcript_words_fuzzy(&typo_cue, &query, None).is_empty());
        let exact_cue = vec![TranscriptCueView::new("e", 0.0, 1.0, query.as_str(), None, vec![])];
        assert_eq!(
            search_transcript_words_fuzzy(&exact_cue, &query, None),
            vec![tm(0, 0, 1)]
        );
    }

    #[test]
    fn fuzzy_panel_toggle_speaker_gate_and_cache_invalidation() {
        // §6.4 rows: default off, fuzzy on, speaker gate, toggle
        // invalidation, direct assignment, empty/punctuation query.
        let cues = vec![
            TranscriptCueView::new(
                "bob",
                0.0,
                1.0,
                "transcript",
                Some("Bob".to_string()),
                vec![view_word("transcript", 0.0, 1.0)],
            ),
            TranscriptCueView::new(
                "ann",
                1.0,
                2.0,
                "transcript",
                Some("Ann".to_string()),
                vec![view_word("transcript", 1.0, 2.0)],
            ),
        ];
        let mut state = TranscriptPanelState::new(cues);
        assert!(!state.fuzzy);
        assert!(!TranscriptPanelState::default().fuzzy);

        // Fuzzy off (default): the typo query has no matches.
        state.set_search_text("transcrpt");
        assert!(state.search_matches().is_empty());

        // Fuzzy on: both occurrences, score 1, cues visible via the union.
        state.set_fuzzy(true);
        assert!(state.fuzzy);
        assert_eq!(
            state.search_matches(),
            vec![tms(0, 0, 1, 1), tms(1, 0, 1, 1)]
        );
        assert_eq!(state.visible_cue_indices(), vec![0, 1]);

        // Speaker gate: `speaker:Bob` + typo finds only Bob's cue.
        state.set_search_text("speaker:Bob transcrpt");
        assert_eq!(state.search_matches(), vec![tms(0, 0, 1, 1)]);
        assert_eq!(
            search_transcript_words_fuzzy(&state.cues, "transcrpt", Some("Bob")),
            vec![tms(0, 0, 1, 1)]
        );

        // Toggle invalidation: stepping onto a fuzzy hit, then
        // `set_fuzzy(false)`, drops cursor and cache.
        state.set_search_text("transcrpt");
        assert_eq!(state.next_match(), Some(tms(0, 0, 1, 1)));
        assert_eq!(state.match_cursor, Some(0));
        assert!(state.cached_matches_fuzzy);
        assert_eq!(state.cached_matches_query, "transcrpt");
        state.set_fuzzy(false);
        assert_eq!(state.match_cursor, None);
        assert_eq!(state.current_match(), None);
        assert!(state.cached_matches.is_empty());
        assert!(!state.cached_matches_fuzzy);
        assert!(state.search_matches().is_empty());

        // Direct assignment (no setter): dispatch follows the field, and
        // the cache key (query + fuzzy) resets a stale cursor on refresh.
        state.fuzzy = true;
        assert_eq!(
            state.search_matches(),
            vec![tms(0, 0, 1, 1), tms(1, 0, 1, 1)]
        );
        state.set_fuzzy(false);
        state.set_search_text("transcript");
        assert_eq!(state.next_match(), Some(tm(0, 0, 1)));
        assert!(!state.cached_matches_fuzzy);
        state.fuzzy = true;
        assert_eq!(state.next_match(), Some(tms(0, 0, 1, 0)));
        assert_eq!(state.match_cursor, Some(0));
        assert!(state.cached_matches_fuzzy);

        // Empty/punctuation query with fuzzy on: no tokens, no matches.
        state.set_search_text(" !!! ");
        assert!(state.search_matches().is_empty());
    }

    #[test]
    fn match_cycling_wraps_and_reports_position_and_count_text() {
        let mut state = TranscriptPanelState::new(search_fixture());
        // Existing total-count display semantics are preserved.
        assert_eq!(state.match_count_text(), "3 cues");
        state.set_search_text("world");
        assert_eq!(state.match_count_text(), "2 of 3 cues match");

        // No cursor until stepped; field and accessor agree.
        assert_eq!(state.match_cursor, None);
        assert_eq!(state.current_match(), None);
        assert_eq!(state.match_position_text(), "0 / 2");

        assert_eq!(state.next_match(), Some(tm(0, 1, 2)));
        assert_eq!(state.match_cursor, Some(0));
        assert_eq!(state.current_match(), Some(tm(0, 1, 2)));
        assert_eq!(state.match_position_text(), "1 / 2");
        assert_eq!(state.next_match(), Some(tm(1, 1, 2)));
        assert_eq!(state.match_position_text(), "2 / 2");
        // Wrap-around in both directions.
        assert_eq!(state.next_match(), Some(tm(0, 1, 2)));
        assert_eq!(state.prev_match(), Some(tm(1, 1, 2)));
        assert_eq!(state.prev_match(), Some(tm(0, 1, 2)));

        // Prev from no cursor selects the last match.
        let mut fresh = TranscriptPanelState::new(search_fixture());
        fresh.set_search_text("world");
        assert_eq!(fresh.prev_match(), Some(tm(1, 1, 2)));
        assert_eq!(fresh.match_position_text(), "2 / 2");
    }

    #[test]
    fn match_cursor_is_none_and_cycling_empty_for_empty_query() {
        let mut state = TranscriptPanelState::new(search_fixture());
        assert!(state.search_matches().is_empty());
        assert_eq!(state.next_match(), None);
        assert_eq!(state.prev_match(), None);
        assert_eq!(state.match_cursor, None);
        assert_eq!(state.current_match(), None);
        assert_eq!(state.match_position_text(), "0 / 0");
    }

    #[test]
    fn match_cursor_invalidated_on_query_and_cues_change() {
        let mut state = TranscriptPanelState::new(search_fixture());
        state.set_search_text("world");
        assert_eq!(state.next_match(), Some(tm(0, 1, 2)));
        assert_eq!(state.cached_matches, state.search_matches());
        assert_eq!(state.cached_matches_query, "world");

        // Query change: cursor and cache reset, cycling restarts.
        state.set_search_text("hello");
        assert_eq!(state.match_cursor, None);
        assert_eq!(state.current_match(), None);
        assert!(state.cached_matches.is_empty());
        assert_eq!(state.next_match(), Some(tm(0, 0, 1)));

        // Clearing the search: no cursor, no matches.
        state.clear_search();
        assert_eq!(state.match_cursor, None);
        assert_eq!(state.current_match(), None);
        assert_eq!(state.next_match(), None);

        // Cues change via transcription: cursor/cache invalidated.
        state.set_search_text("world");
        assert!(state.next_match().is_some());
        let added = apply_transcription(&mut state, &[segment(8.0, 9.0, "world again", None)]);
        assert_eq!(added, 1);
        assert_eq!(state.match_cursor, None);
        assert_eq!(state.current_match(), None);
        assert!(state.cached_matches.is_empty());
    }

    #[test]
    fn visible_cues_union_legacy_and_phrase_matches() {
        let cues = vec![
            TranscriptCueView::new(
                "q",
                0.0,
                2.0,
                "quick, brown",
                None,
                vec![view_word("quick,", 0.0, 1.0), view_word("brown", 1.0, 2.0)],
            ),
            TranscriptCueView::new(
                "s",
                2.0,
                4.0,
                "other",
                Some("Ada".to_string()),
                vec![view_word("other", 2.0, 4.0)],
            ),
        ];
        // Legacy substring misses the punctuation-insensitive phrase ...
        assert!(!cue_matches_search(&cues[0], "quick brown"));
        let mut state = TranscriptPanelState::new(cues);
        // ... but the panel-visible union includes the phrase cue.
        state.set_search_text("quick brown");
        assert_eq!(state.visible_cue_indices(), vec![0]);
        assert_eq!(state.search_matches(), vec![tm(0, 0, 2)]);
        // Legacy speaker search still works through the same union.
        state.set_search_text("ada");
        assert_eq!(state.visible_cue_indices(), vec![1]);
    }

    // -- T982: speaker: filter ------------------------------------------------

    fn speaker_search_fixture() -> Vec<TranscriptCueView> {
        vec![
            TranscriptCueView::new(
                "a1",
                0.0,
                2.0,
                "honey pot",
                Some("Ada".to_string()),
                vec![view_word("honey", 0.0, 1.0), view_word("pot", 1.0, 2.0)],
            ),
            TranscriptCueView::new(
                "b1",
                2.0,
                4.0,
                "honey pot",
                Some("Bob".to_string()),
                vec![view_word("honey", 2.0, 3.0), view_word("pot", 3.0, 4.0)],
            ),
            TranscriptCueView::new(
                "a2",
                4.0,
                6.0,
                "pot honey",
                Some("  ada ".to_string()),
                vec![view_word("pot", 4.0, 5.0), view_word("honey", 5.0, 6.0)],
            ),
            TranscriptCueView::new(
                "al1",
                6.0,
                8.0,
                "honey",
                Some("Ada Lovelace".to_string()),
                vec![view_word("honey", 6.0, 8.0)],
            ),
            TranscriptCueView::new(
                "n1",
                8.0,
                10.0,
                "honey",
                None,
                vec![view_word("honey", 8.0, 10.0)],
            ),
            TranscriptCueView::new(
                "al2",
                10.0,
                12.0,
                "honey pie",
                Some(" Ada\nLovelace ".to_string()),
                vec![view_word("honey", 10.0, 11.0), view_word("pie", 11.0, 12.0)],
            ),
        ]
    }

    #[test]
    fn parse_speaker_query_table() {
        // (query, expected speaker, expected text)
        let cases: &[(&str, Option<&str>, &str)] = &[
            ("speaker:Ann honey", Some("Ann"), "honey"),
            ("speaker:Ann", Some("Ann"), ""),
            // Prefix casing is irrelevant; name/text casing is preserved.
            ("SPEAKER:Ann honey", Some("Ann"), "honey"),
            ("Speaker:ann HONEY", Some("ann"), "HONEY"),
            ("  speaker:Ann honey  ", Some("Ann"), "honey"),
            ("speaker:Ann   honeymoon  pie", Some("Ann"), "honeymoon  pie"),
            // Quoted names may contain spaces.
            (
                "speaker:\"Ada Lovelace\" honey",
                Some("Ada Lovelace"),
                "honey",
            ),
            ("speaker:\"Ada Lovelace\"", Some("Ada Lovelace"), ""),
            ("speaker:\"Ada Lovelace\"honey", Some("Ada Lovelace"), "honey"),
            // Unterminated quote: the rest of the query is the name.
            (
                "speaker:\"Ada Lovelace honey",
                Some("Ada Lovelace honey"),
                "",
            ),
            ("speaker:\"", None, ""),
            // Empty/blank name = no filter, prefix still consumed.
            ("speaker:", None, ""),
            ("speaker: honey", None, "honey"),
            ("speaker:\"\" honey", None, "honey"),
            ("speaker:\"   \" honey", None, "honey"),
            // No prefix: original query returned verbatim.
            ("honey", None, "honey"),
            ("  honey  ", None, "  honey  "),
            ("speaker honey", None, "speaker honey"),
            ("x speaker:Ann honey", None, "x speaker:Ann honey"),
            ("", None, ""),
        ];
        for &(query, speaker, text) in cases {
            assert_eq!(
                parse_speaker_query(query),
                (speaker.map(str::to_string), text.to_string()),
                "query: {query:?}"
            );
        }
    }

    #[test]
    fn speaker_filtered_search_prefilters_by_sanitized_speaker_equality() {
        let cues = speaker_search_fixture();
        // Exact (sanitized, case-insensitive) equality: "Ada" hits the
        // padded/lower-case "  ada " cue but not "Ada Lovelace".
        let ada_honey = vec![tm(0, 0, 1), tm(2, 1, 2)];
        assert_eq!(
            search_transcript_words_filtered(&cues, "honey", Some("Ada")),
            ada_honey
        );
        assert_eq!(
            search_transcript_words_filtered(&cues, "honey", Some("ADA")),
            ada_honey
        );
        assert_eq!(
            search_transcript_words_filtered(&cues, "honey", Some(" ada ")),
            ada_honey
        );
        // Multi-word names, including the newline-sanitized cue speaker.
        assert_eq!(
            search_transcript_words_filtered(&cues, "honey", Some("Ada Lovelace")),
            vec![tm(3, 0, 1), tm(5, 0, 1)]
        );
        // The phrase rules are unchanged inside the prefilter.
        assert_eq!(
            search_transcript_words_filtered(&cues, "honey pot", Some("Ada")),
            vec![tm(0, 0, 2)]
        );
        assert_eq!(
            search_transcript_words_filtered(&cues, "honey pot", Some("Bob")),
            vec![tm(1, 0, 2)]
        );
        // None and blank both mean "no restriction"; the legacy entry
        // point delegates with None and agrees.
        let all_honey = vec![
            tm(0, 0, 1),
            tm(1, 0, 1),
            tm(2, 1, 2),
            tm(3, 0, 1),
            tm(4, 0, 1),
            tm(5, 0, 1),
        ];
        assert_eq!(search_transcript_words_filtered(&cues, "honey", None), all_honey);
        assert_eq!(
            search_transcript_words_filtered(&cues, "honey", Some("")),
            all_honey
        );
        assert_eq!(search_transcript_words(&cues, "honey"), all_honey);
        // Equality, not substring; unknown speakers match nothing.
        assert!(search_transcript_words_filtered(&cues, "honey", Some("Ad")).is_empty());
        assert!(search_transcript_words_filtered(&cues, "honey", Some("Zed")).is_empty());
        // Speaker-only (empty text query) yields no phrase matches.
        assert!(search_transcript_words_filtered(&cues, "", Some("Ada")).is_empty());

        // The per-cue predicate follows the same rules.
        assert!(cue_speaker_matches(&cues[0], Some("ADA")));
        assert!(!cue_speaker_matches(&cues[3], Some("Ada")));
        assert!(cue_speaker_matches(&cues[4], None));
        assert!(cue_speaker_matches(&cues[4], Some("  ")));
        assert!(!cue_speaker_matches(&cues[4], Some("Ada")));
    }

    #[test]
    fn speaker_prefix_legacy_path_and_panel_state_filter_by_speaker() {
        let cues = search_fixture(); // Ada / anonymous / Bob
        // Legacy path with a prefix: speaker gate + substring text match.
        assert!(cue_matches_search(&cues[0], "speaker:Ada hello"));
        assert!(cue_matches_search(&cues[2], "speaker:Bob nothing"));
        assert!(!cue_matches_search(&cues[2], "speaker:Ada nothing"));
        assert!(cue_matches_search(&cues[0], "speaker:Ada"));
        assert!(!cue_matches_search(&cues[1], "speaker:Ada"));
        assert!(cue_is_highlighted(&cues[0], "speaker:Ada"));
        assert!(!cue_is_highlighted(&cues[0], "speaker:"));
        // No prefix: legacy behaviour unchanged.
        assert!(cue_matches_search(&cues[0], "ADA"));
        assert_eq!(matching_cue_indices(&cues, "speaker:Ada"), vec![0]);
        assert_eq!(matching_cue_indices(&cues, "world"), vec![0, 1]);
        assert_eq!(matching_word_count(&cues, "speaker:Ada world"), 1);
        assert_eq!(matching_word_count(&cues, "world"), 2);
        assert_eq!(highlighted_cue_count(&cues, "speaker:Ada"), 1);

        let mut state = TranscriptPanelState::new(search_fixture());
        state.set_search_text("speaker:Ada world");
        assert_eq!(state.speaker_filter(), Some("Ada".to_string()));
        assert_eq!(state.search_matches(), vec![tm(0, 1, 2)]);
        assert_eq!(state.visible_cue_indices(), vec![0]);
        assert_eq!(state.matching_cue_count(), 1);
        assert_eq!(state.highlighted_cue_count(), 1);
        assert_eq!(state.matching_word_count(), 1);
        assert_eq!(state.match_count_text(), "1 of 3 cues match");
        assert_eq!(state.next_match(), Some(tm(0, 1, 2)));
        assert_eq!(state.cached_matches, state.search_matches());
        assert_eq!(state.cached_matches_query, "speaker:Ada world");

        // Derived on the fly: direct field assignment (as the render
        // TextEdit does) is honoured without going through the setter.
        state.search_text = "SPEAKER:ada WORLD".to_string();
        assert_eq!(state.speaker_filter(), Some("ada".to_string()));
        assert_eq!(state.search_matches(), vec![tm(0, 1, 2)]);
        assert_eq!(state.visible_cue_indices(), vec![0]);

        // Speaker-only: the speaker's cues list; no phrase matches.
        state.set_search_text("speaker:Ada");
        assert_eq!(state.speaker_filter(), Some("Ada".to_string()));
        assert!(state.search_matches().is_empty());
        assert_eq!(state.next_match(), None);
        assert_eq!(state.visible_cue_indices(), vec![0]);
        assert_eq!(state.matching_cue_count(), 1);
        assert_eq!(state.highlighted_cue_count(), 1);
        assert_eq!(state.matching_word_count(), 0);
        assert_eq!(state.match_count_text(), "1 of 3 cues match");

        // No prefix: panel behaviour is exactly the pre-T982 paths.
        state.set_search_text("world");
        assert_eq!(state.speaker_filter(), None);
        assert_eq!(state.visible_cue_indices(), vec![0, 1]);
        assert_eq!(state.search_matches(), vec![tm(0, 1, 2), tm(1, 1, 2)]);
    }

    #[test]
    fn speaker_prefix_quoted_name_with_spaces_filters_panel_search() {
        let mut state = TranscriptPanelState::new(speaker_search_fixture());
        state.set_search_text("speaker:\"Ada Lovelace\" honey");
        assert_eq!(state.speaker_filter(), Some("Ada Lovelace".to_string()));
        assert_eq!(state.search_matches(), vec![tm(3, 0, 1), tm(5, 0, 1)]);
        assert_eq!(state.visible_cue_indices(), vec![3, 5]);

        // Unterminated quote: everything after it is the (non-matching)
        // speaker name and the text query is empty.
        state.set_search_text("speaker:\"Ada Lovelace honey");
        assert_eq!(
            state.speaker_filter(),
            Some("Ada Lovelace honey".to_string())
        );
        assert!(state.search_matches().is_empty());
        assert!(state.visible_cue_indices().is_empty());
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

    // -- Captions-module delegates (T1903): transcript_cues_to_srt / _vtt -----------

    #[test]
    fn transcript_cues_to_srt_golden_delegates_to_captions() {
        // Two cues: one spoken, one not. `id`/`words` drop in the mapping
        // to `CaptionCueView` (text is the payload, never a words join).
        let cues = vec![
            TranscriptCueView::new(
                "a",
                0.5,
                1.5,
                "Hello",
                Some("Ada".to_string()),
                vec![TranscriptWordView::new("ignored", 0.5, 1.5)],
            ),
            TranscriptCueView::new("b", 2.0, 4.0, "World", None, vec![]),
        ];
        // Captions-builder semantics (T1661): SRT speaker handling is a
        // lossy `Speaker: ` plain-text prefix (`parse_srt` reads it back
        // as ordinary text, not `speaker`).
        assert_eq!(
            transcript_cues_to_srt(&cues),
            "1\n00:00:00,500 --> 00:00:01,500\nAda: Hello\n\n\
             2\n00:00:02,000 --> 00:00:04,000\nWorld\n"
        );
        // Pin the delegate directly against a manually built caption vec.
        let mapped = vec![
            crate::captions::CaptionCueView::new(
                0.5,
                1.5,
                "Hello",
                Some("Ada".to_string()),
            ),
            crate::captions::CaptionCueView::new(2.0, 4.0, "World", None),
        ];
        assert_eq!(transcript_cues_to_srt(&cues), crate::captions::to_srt(&mapped));
        assert_eq!(transcript_cues_to_srt(&[]), "");
    }

    #[test]
    fn transcript_cues_to_vtt_golden_delegates_to_captions() {
        let cues = vec![
            TranscriptCueView::new(
                "a",
                0.5,
                1.5,
                "Hello",
                Some("Ada".to_string()),
                vec![TranscriptWordView::new("ignored", 0.5, 1.5)],
            ),
            TranscriptCueView::new("b", 2.0, 4.0, "World", None, vec![]),
        ];
        // Captions-builder semantics (T1661): the speaker is carried
        // structurally in a `<v Speaker>` voice tag, which `parse_vtt`
        // recovers as `speaker` (unlike the lossy SRT prefix).
        assert_eq!(
            transcript_cues_to_vtt(&cues),
            "WEBVTT\n\n1\n00:00:00.500 --> 00:00:01.500\n<v Ada>Hello</v>\n\n\
             2\n00:00:02.000 --> 00:00:04.000\nWorld\n"
        );
        // Pin the delegate directly against a manually built caption vec.
        let mapped = vec![
            crate::captions::CaptionCueView::new(
                0.5,
                1.5,
                "Hello",
                Some("Ada".to_string()),
            ),
            crate::captions::CaptionCueView::new(2.0, 4.0, "World", None),
        ];
        assert_eq!(transcript_cues_to_vtt(&cues), crate::captions::to_vtt(&mapped));
        assert_eq!(transcript_cues_to_vtt(&[]), "WEBVTT\n\n");
    }

    // -- TXT builder --------------------------------------------------------------

    #[test]
    fn build_txt_flag_matrix_exact_strings() {
        let cues = vec![
            TranscriptCueView::new(
                "b",
                3661.0,
                3663.0,
                "World",
                Some("Bob".to_string()),
                vec![],
            ),
            TranscriptCueView::new(
                "a",
                0.5,
                1.5,
                "Hello",
                Some("Ada".to_string()),
                vec![],
            ),
        ];
        assert_eq!(
            build_txt(&cues, true, true),
            "[00:00:00] Ada: Hello\n[01:01:01] Bob: World\n"
        );
        assert_eq!(
            build_txt(&cues, true, false),
            "[00:00:00] Hello\n[01:01:01] World\n"
        );
        assert_eq!(build_txt(&cues, false, true), "Ada: Hello\nBob: World\n");
        assert_eq!(build_txt(&cues, false, false), "Hello\nWorld\n");
    }

    #[test]
    fn build_txt_skips_blank_and_degenerate_cues_and_empty_is_empty() {
        let cues = vec![
            TranscriptCueView::new("blank", 0.0, 1.0, "   ", None, vec![]),
            TranscriptCueView::new("backwards", 3.0, 3.0, "nope", None, vec![]),
            TranscriptCueView::new("kept", 1.0, 2.0, "kept\n\npara", None, vec![]),
        ];
        // Same selectable-cue rule (and blank-line collapse) as SRT.
        assert_eq!(build_txt(&cues, false, false), "kept\npara\n");
        assert_eq!(build_txt(&cues, true, false), "[00:00:01] kept\npara\n");
        assert_eq!(build_txt(&[], true, true), "");
        assert_eq!(build_txt(&[], false, false), "");
        assert_eq!(build_txt(&cues[..2], true, true), "");
    }

    #[test]
    fn build_txt_speaker_prefix_is_trimmed_and_single_line() {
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
        assert_eq!(
            build_txt(&with_speaker(" Ada\n\nBob "), false, true),
            "Ada  Bob: hello\n"
        );
        assert_eq!(
            build_txt(&with_speaker("  Ada  "), true, true),
            "[00:00:00] Ada: hello\n"
        );
        assert_eq!(
            build_txt(&with_speaker("Ada\rBob"), false, true),
            "Ada Bob: hello\n"
        );
        // Blank after sanitizing: no prefix, even when speakers are asked for.
        assert_eq!(
            build_txt(&with_speaker("\n\r\n "), true, true),
            "[00:00:00] hello\n"
        );
        // Speakers off: the name never appears.
        assert_eq!(build_txt(&with_speaker("Ada"), true, false), "[00:00:00] hello\n");
    }

    #[test]
    fn build_txt_uses_cue_text_not_word_join() {
        // Word-timed cue whose words would join differently: TXT (like
        // SRT/VTT) emits the canonical cue text, not the words.
        let cues = vec![TranscriptCueView::new(
            "a",
            0.0,
            2.0,
            "cue text",
            None,
            vec![
                TranscriptWordView::new("wrong", 0.0, 1.0),
                TranscriptWordView::new("join", 1.0, 2.0),
            ],
        )];
        assert!(cues[0].has_word_timing);
        assert_eq!(build_txt(&cues, false, false), "cue text\n");
        assert_eq!(build_txt(&cues, true, false), "[00:00:00] cue text\n");
    }

    #[test]
    fn build_txt_from_model_matches_state_builder() {
        let subtitles = vec![
            model_subtitle("sub-2", 2.0, 4.0, "Second", Some("Bob"), None),
            model_subtitle("sub-1", 0.5, 1.5, "First", Some("Ada"), None),
        ];
        let state = TranscriptPanelState::from_model(&subtitles);
        assert_eq!(
            build_txt_from_model(&subtitles, true, true),
            state.build_txt(true, true)
        );
        assert_eq!(
            state.build_txt(true, true),
            "[00:00:00] Ada: First\n[00:00:02] Bob: Second\n"
        );
        assert_eq!(state.build_txt(false, false), "First\nSecond\n");
    }

    // -- T2022: transcript_cues_to_txt / transcript_segment_to_txt -------------------

    #[test]
    fn transcript_cues_to_txt_golden_sorted_speaker_and_timestamp_format() {
        // Intentionally unsorted input: selectable_cues sorts by start.
        // `3661.0` pins preview::format_timecode's mm:ss.s shape with
        // minutes past 59 ("61:01.0"), unlike build_txt's HH:MM:SS.
        let cues = vec![
            TranscriptCueView::new(
                "b",
                3661.0,
                3663.0,
                "World",
                Some("Bob".to_string()),
                vec![],
            ),
            TranscriptCueView::new(
                "c",
                2.0,
                4.0,
                "No speaker",
                None,
                vec![],
            ),
            TranscriptCueView::new(
                "a",
                0.5,
                1.5,
                "Hello",
                Some("Ada".to_string()),
                vec![],
            ),
        ];
        assert_eq!(
            transcript_cues_to_txt(&cues),
            "[00:00.5] Ada: Hello\n[00:02.0] No speaker\n[61:01.0] Bob: World\n"
        );
        assert_eq!(transcript_cues_to_txt(&[]), "");
    }

    #[test]
    fn transcript_cues_to_txt_speaker_omission_trim_and_cr_lf_flattening() {
        let one = |speaker: Option<&str>, text: &str| {
            vec![TranscriptCueView::new(
                "a",
                0.0,
                1.0,
                text,
                speaker.map(str::to_string),
                vec![],
            )]
        };
        // Text trimmed; no speaker segment for None.
        assert_eq!(
            transcript_cues_to_txt(&one(None, "  hello  ")),
            "[00:00.0] hello\n"
        );
        // Blank-after-sanitizing speaker: omitted, never a fallback label.
        assert_eq!(
            transcript_cues_to_txt(&one(Some(" \n\r\n "), "hello")),
            "[00:00.0] hello\n"
        );
        // Speaker through sanitized_speaker_name: trimmed, each CR/LF
        // flattened to a space (two newlines -> two spaces).
        assert_eq!(
            transcript_cues_to_txt(&one(Some(" Ada\n\nBob "), "hello")),
            "[00:00.0] Ada  Bob: hello\n"
        );
        // Text: trimmed, every CR/LF flattened to a space (\r\n -> two
        // spaces, lone \n -> one), so the payload stays on one line.
        assert_eq!(
            transcript_cues_to_txt(&one(Some("Ada"), "  hello\r\nworld\nagain  ")),
            "[00:00.0] Ada: hello  world again\n"
        );
        // Blank text is not selectable.
        assert_eq!(transcript_cues_to_txt(&one(Some("Ada"), "   ")), "");
        // Degenerate span (end not after start) is not selectable.
        let degenerate = vec![TranscriptCueView::new("x", 3.0, 3.0, "nope", None, vec![])];
        assert_eq!(transcript_cues_to_txt(&degenerate), "");
        // Cue text is the payload, never a words join.
        let word_timed = vec![TranscriptCueView::new(
            "a",
            0.0,
            2.0,
            "cue text",
            None,
            vec![
                TranscriptWordView::new("wrong", 0.0, 1.0),
                TranscriptWordView::new("join", 1.0, 2.0),
            ],
        )];
        assert_eq!(transcript_cues_to_txt(&word_timed), "[00:00.0] cue text\n");
    }

    #[test]
    fn transcript_segment_to_txt_golden_direct_mapping_preserves_order() {
        // Direct field mapping in slice order: deliberately unsorted,
        // and emitted as given (no segments_to_cues sort/drop).
        let segments = vec![
            segment(2.0, 4.0, "World", None),
            segment(0.5, 1.5, "  Hello\nthere  ", Some(" Ada ")),
            segment(3.0, 4.0, "   ", Some("Bob")),
            segment(3661.0, 3662.0, "Later", Some("  ")),
        ];
        // Blank text skipped; blank speaker omitted; speaker padded
        // name sanitized; text trimmed and newline flattened.
        assert_eq!(
            transcript_segment_to_txt(&segments),
            "[00:02.0] World\n[00:00.5] Ada: Hello there\n[61:01.0] Later\n"
        );
        assert_eq!(transcript_segment_to_txt(&[]), "");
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

    // -- T688: transcription backend seam ---------------------------------------

    fn segment(
        start_sec: f64,
        end_sec: f64,
        text: &str,
        speaker: Option<&str>,
    ) -> TranscriptSegment {
        TranscriptSegment {
            start_sec,
            end_sec,
            text: text.to_string(),
            speaker: speaker.map(str::to_string),
        }
    }

    /// Test-only backend proving the seam applies real segments; the
    /// production app-side worker wires `WhisperSidecarBackend`
    /// (T1062/T1526 — the panel render itself is latch-only).
    struct StubTranscriber(Vec<TranscriptSegment>);

    impl Transcriber for StubTranscriber {
        fn name(&self) -> &str {
            "stub"
        }

        fn transcribe(
            &self,
            _req: &TranscribeRequest,
        ) -> Result<Vec<TranscriptSegment>, TranscribeError> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn segment_sanitize_drops_end_not_after_start_and_blank_text() {
        // Drop, never clamp: end <= start is not a segment.
        assert_eq!(TranscriptSegment::new(2.0, 2.0, "x", None), None);
        assert_eq!(TranscriptSegment::new(3.0, 1.0, "x", None), None);
        assert_eq!(TranscriptSegment::new(0.0, 1.0, "   ", None), None);
        assert_eq!(segment(0.0, 1.0, "  ", None).sanitized(), None);
        assert!(!segment(1.0, 1.0, "x", None).is_valid());
        assert!(segment(0.0, 1.0, "x", None).is_valid());
    }

    #[test]
    fn segment_sanitize_cleans_nan_negative_and_speaker() {
        // sanitize_sec rule: negative/non-finite become 0.0 first, then
        // the end > start check decides validity.
        let nan_start = segment(f64::NAN, 2.0, " hi ", Some(" Ada\nBob ")).sanitized();
        assert_eq!(
            nan_start,
            Some(TranscriptSegment {
                start_sec: 0.0,
                end_sec: 2.0,
                text: "hi".to_string(),
                speaker: Some("Ada Bob".to_string()),
            })
        );
        // NaN end -> 0.0 -> end <= start -> dropped.
        assert_eq!(segment(1.0, f64::NAN, "x", None).sanitized(), None);
        assert_eq!(segment(0.0, f64::INFINITY, "x", None).sanitized(), None);
        // Negative start clamps to 0.0 via sanitize_sec.
        let negative = segment(-5.0, 1.5, "x", Some("  ")).sanitized().unwrap();
        assert_eq!(negative.start_sec, 0.0);
        assert_eq!(negative.end_sec, 1.5);
        // Blank speaker becomes None.
        assert_eq!(negative.speaker, None);
    }

    #[test]
    fn segment_index_at_time_boundaries_and_invalid_stored_times() {
        // T2080: sanitized half-open [start, end) spans on
        // TranscriptSegments, mirroring cue_index_at_playhead.
        let segments = vec![
            segment(1.0, 3.0, "one", None),
            segment(5.0, 7.0, "two", None),
            // Degenerate (end == start): never contains a time.
            segment(9.0, 9.0, "flat", None),
        ];
        let cases: [(f64, Option<usize>); 11] = [
            (-1.0, None),       // before first (time not sanitized)
            (0.999, None),      // still before first segment
            (1.0, Some(0)),     // start is inclusive
            (2.999, Some(0)),   // interior, just before end
            (3.0, None),        // end is exclusive (gap)
            (4.0, None),        // gap between segments
            (5.0, Some(1)),     // second segment start
            (6.999, Some(1)),   // second segment interior
            (7.0, None),        // after last real segment's end
            (9.0, None),        // degenerate segment never matches
            (f64::NAN, None),   // non-finite time
        ];
        for (time, expected) in cases {
            assert_eq!(
                segment_index_at_time(&segments, time),
                expected,
                "segment at time {time}"
            );
        }
        assert_eq!(segment_index_at_time(&[], 1.0), None);
        assert_eq!(segment_index_at_time(&segments, f64::INFINITY), None);
        assert_eq!(segment_index_at_time(&segments, f64::NEG_INFINITY), None);
        // Contiguous boundary belongs to the next segment.
        let contiguous = vec![segment(1.0, 3.0, "a", None), segment(3.0, 5.0, "b", None)];
        assert_eq!(segment_index_at_time(&contiguous, 3.0), Some(1));
        // Overlaps: first entry in slice order wins (segments are kept
        // overlapping as reported; see segments_to_cues).
        let overlapping = vec![segment(0.0, 3.0, "wide", None), segment(1.0, 2.0, "narrow", None)];
        assert_eq!(segment_index_at_time(&overlapping, 1.5), Some(0));
        assert_eq!(segment_index_at_time(&overlapping, 2.5), Some(0));
        // Invalid stored times are skipped and the scan continues to
        // a later segment: inverted and zero-length spans, a NaN end
        // and an infinite end (both sanitize to 0.0 -> end <= start),
        // and a blank-text segment (all dropped by sanitized()).
        let with_invalid = vec![
            segment(3.0, 1.0, "inverted", None),
            segment(1.0, 1.0, "flat", None),
            segment(0.0, f64::NAN, "nan end", None),
            segment(0.0, f64::INFINITY, "inf end", None),
            segment(0.0, 4.0, "  ", None),
            segment(1.0, 2.0, "valid", None),
        ];
        assert_eq!(segment_index_at_time(&with_invalid, 1.5), Some(5));
        assert_eq!(segment_index_at_time(&with_invalid, 0.5), None);
        // Negative/NaN starts sanitize to 0.0 via sanitize_sec, so
        // t=0.0 is inside such a surviving segment.
        let negative = vec![segment(-5.0, 1.5, "neg", None)];
        assert_eq!(segment_index_at_time(&negative, 0.0), Some(0));
        assert_eq!(segment_index_at_time(&negative, -1.0), None);
        let nan_start = vec![segment(f64::NAN, 2.0, "nan start", None)];
        assert_eq!(segment_index_at_time(&nan_start, 0.0), Some(0));
        assert_eq!(segment_index_at_time(&nan_start, 1.999), Some(0));
        assert_eq!(segment_index_at_time(&nan_start, 2.0), None);
        // Segment starting exactly at 0.0 contains t=0.0.
        let at_zero = vec![segment(0.0, 1.0, "zero", None)];
        assert_eq!(segment_index_at_time(&at_zero, 0.0), Some(0));
    }

    #[test]
    fn transcribe_request_sanitizes_fields() {
        let req = TranscribeRequest::new(
            "  audio.wav ",
            Some("  en ".to_string()),
            Some("   ".to_string()),
        );
        assert_eq!(req.wav_path, "audio.wav");
        assert_eq!(req.language, Some("en".to_string()));
        assert_eq!(req.model_path, None);
        // Struct literals are cleaned by sanitized() the same way.
        let raw = TranscribeRequest {
            wav_path: "  a.wav\t".to_string(),
            language: Some(" ".to_string()),
            model_path: Some(" m.bin ".to_string()),
        };
        assert_eq!(
            raw.sanitized(),
            TranscribeRequest::new("a.wav", None, Some("m.bin".to_string()))
        );
    }

    #[test]
    fn transcribe_error_codes_and_display_fallbacks() {
        assert_eq!(TranscribeError::NotWired("m".into()).code(), "not-wired");
        assert_eq!(TranscribeError::ModelMissing("m".into()).code(), "model-missing");
        assert_eq!(TranscribeError::AudioMissing("m".into()).code(), "audio-missing");
        assert_eq!(TranscribeError::Failed("m".into()).code(), "failed");
        assert_eq!(TranscribeError::Failed("boom".into()).message(), "boom");
        assert_eq!(TranscribeError::Failed("boom".into()).to_string(), "boom");
        // Blank messages fall back to a generic, specific sentence.
        assert_eq!(
            TranscribeError::NotWired(String::new()).to_string(),
            NOT_WIRED_TRANSCRIBE_MESSAGE
        );
        assert!(TranscribeError::ModelMissing(" ".into())
            .to_string()
            .contains("model"));
        assert!(TranscribeError::AudioMissing(String::new())
            .to_string()
            .contains("Audio"));
        assert_eq!(
            TranscribeError::Failed(String::new()).to_string(),
            "Transcription failed."
        );
    }

    #[test]
    fn not_wired_transcriber_is_honest_and_object_safe() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<NotWiredTranscriber>();

        let backend = NotWiredTranscriber;
        assert_eq!(backend.name(), "whisper (not wired)");
        let req = TranscribeRequest::new("audio.wav", None, None);
        let error = backend.transcribe(&req).unwrap_err();
        assert_eq!(error.code(), "not-wired");
        match &error {
            TranscribeError::NotWired(message) => {
                assert!(message.contains("whisper.cpp"), "names the lane: {message}");
                assert!(message.contains("rten"), "names the lane: {message}");
                assert!(message.contains("model"), "names the model file: {message}");
            }
            other => panic!("expected NotWired, got {other:?}"),
        }
        let as_error: &dyn std::error::Error = &error;
        assert_eq!(as_error.to_string(), NOT_WIRED_TRANSCRIBE_MESSAGE);

        // Object safety: usable through Box<dyn Transcriber>.
        let boxed: Box<dyn Transcriber> = Box::new(NotWiredTranscriber);
        assert_eq!(boxed.name(), "whisper (not wired)");
        assert_eq!(boxed.transcribe(&req).unwrap_err(), error);
    }

    #[test]
    fn segments_to_cues_sorts_skips_invalid_and_passes_speaker() {
        let segments = vec![
            segment(4.0, 6.0, "later", Some("Bob")),
            segment(0.0, 2.0, " Hello world ", Some(" Ada ")),
            segment(2.0, 3.0, "   ", None),
            segment(3.0, 3.0, "nope", None),
            segment(1.0, f64::NAN, "dropped", None),
        ];
        let cues = segments_to_cues(&segments);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].id, "transcribed-1");
        assert_eq!(cues[0].text, "Hello world");
        assert_eq!(cues[0].speaker, Some("Ada".to_string()));
        assert_eq!(cues[0].language, None);
        assert!(!cues[0].has_word_timing, "segment words are synthetic");
        assert_eq!(
            cues[0].words,
            vec![view_word("Hello", 0.0, 1.0), view_word("world", 1.0, 2.0)]
        );
        assert_eq!(cues[1].id, "transcribed-2");
        assert_eq!(cues[1].start_sec, 4.0);
        assert_eq!(cues[1].speaker, Some("Bob".to_string()));
        assert_eq!(segments_to_cues(&[]), Vec::<TranscriptCueView>::new());
    }

    #[test]
    fn segments_to_cues_keeps_overlaps_as_reported() {
        // Defined semantics: overlaps are NOT clamped/truncated away.
        let cues = segments_to_cues(&[
            segment(1.0, 2.0, "second", None),
            segment(0.0, 3.0, "first", None),
        ]);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "first");
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (0.0, 3.0));
        assert_eq!(cues[1].text, "second");
        assert_eq!((cues[1].start_sec, cues[1].end_sec), (1.0, 2.0));
    }

    #[test]
    fn word_and_cue_index_at_playhead_table() {
        // T1732 playhead-sync helpers: half-open [start, end) spans on
        // sanitized times; boundaries belong to the next span; gaps,
        // before-first/after-last, degenerate spans, and non-finite
        // playheads match nothing; overlaps resolve to the first slice
        // entry. Table rows: (playhead, expected cue, expected word
        // within that cue).
        let cues = vec![
            TranscriptCueView::new(
                "g1",
                1.0,
                3.0,
                "one two",
                None,
                vec![view_word("one", 1.0, 2.0), view_word("two", 2.0, 3.0)],
            ),
            TranscriptCueView::new(
                "g2",
                5.0,
                7.0,
                "three",
                None,
                vec![view_word("three", 5.0, 7.0)],
            ),
            // Degenerate cue (end == start): never contains a playhead.
            TranscriptCueView::new("g3", 9.0, 9.0, "flat", None, Vec::new()),
        ];
        let cases: [(f64, Option<usize>, Option<usize>); 12] = [
            (-1.0, None, None),        // before first (playhead not sanitized)
            (0.999, None, None),       // still before first cue
            (1.0, Some(0), Some(0)),   // cue/word start is inclusive
            (1.5, Some(0), Some(0)),   // first word interior
            (2.0, Some(0), Some(1)),   // word boundary -> next word
            (2.999, Some(0), Some(1)), // last word interior
            (3.0, None, None),         // cue end is exclusive (gap)
            (4.0, None, None),         // gap between cues
            (5.0, Some(1), Some(0)),   // second cue start
            (7.0, None, None),         // after last real cue's end
            (9.0, None, None),         // degenerate cue never matches
            (f64::NAN, None, None),    // non-finite playhead
        ];
        for (playhead, expected_cue, expected_word) in cases {
            assert_eq!(
                cue_index_at_playhead(&cues, playhead),
                expected_cue,
                "cue at playhead {playhead}"
            );
            let word = match expected_cue {
                Some(cue_index) => {
                    word_index_at_playhead(&cues[cue_index].words, playhead)
                }
                None => {
                    // No active cue: no word of any cue is active either
                    // (checked against the first cue / empty slice here).
                    word_index_at_playhead(&cues[0].words, playhead)
                }
            };
            assert_eq!(
                word, expected_word,
                "word at playhead {playhead}"
            );
        }
        assert_eq!(word_index_at_playhead(&[], 1.0), None);
        assert_eq!(cue_index_at_playhead(&[], 1.0), None);
        assert_eq!(word_index_at_playhead(&cues[0].words, f64::INFINITY), None);
        assert_eq!(cue_index_at_playhead(&cues, f64::NEG_INFINITY), None);
        // Overlaps: first entry in slice order wins (segments are kept
        // overlapping as reported; see segments_to_cues).
        let overlapping = vec![
            TranscriptCueView::new("o1", 0.0, 3.0, "wide", None, Vec::new()),
            TranscriptCueView::new("o2", 1.0, 2.0, "narrow", None, Vec::new()),
        ];
        assert_eq!(cue_index_at_playhead(&overlapping, 1.5), Some(0));
        assert_eq!(cue_index_at_playhead(&overlapping, 2.5), Some(0));
        // Negative word/cue starts sanitize to 0.0, so t=0.0 is inside.
        let negative = vec![TranscriptCueView::new(
            "n1",
            -5.0,
            1.0,
            "neg",
            None,
            vec![view_word("neg", -5.0, 1.0)],
        )];
        assert_eq!(cue_index_at_playhead(&negative, 0.0), Some(0));
        assert_eq!(word_index_at_playhead(&negative[0].words, 0.0), Some(0));
        assert_eq!(cue_index_at_playhead(&negative, -1.0), None);
    }

    #[test]
    fn active_word_index_table() {
        // T2339: the render's word-level sync helper — a containing word
        // wins (exact boundaries belong to the next word), and in a gap
        // the most recently started word stays active until the next
        // word ends (`start <= playhead < next.end`). Before the first
        // word, at/after the last word's end, for an empty slice, and
        // for non-finite playheads there is no active word (the render
        // then falls back to the strong cue header). Table rows:
        // (playhead, expected active word index).
        let words = vec![
            view_word("one", 1.0, 2.0),
            view_word("two", 2.0, 3.0),
            view_word("three", 4.0, 5.0),
        ];
        let cases: [(f64, Option<usize>); 11] = [
            (-1.0, None),       // before first (playhead not sanitized)
            (0.999, None),      // still before first word
            (1.0, Some(0)),     // first word start is inclusive
            (1.5, Some(0)),     // first word interior
            (2.0, Some(1)),     // exact boundary -> next word
            (2.999, Some(1)),   // second word interior
            (3.0, Some(1)),     // gap after "two": carries to next end (5.0)
            (3.5, Some(1)),     // mid-gap: still "two" (before next end)
            (4.0, Some(2)),     // third word start is inclusive
            (5.0, None),        // last word end is exclusive, no next word
            (5.5, None),        // after last word
        ];
        for (playhead, expected) in cases {
            assert_eq!(
                active_word_index(&words, playhead),
                expected,
                "active word at playhead {playhead}"
            );
        }
        assert_eq!(active_word_index(&[], 1.0), None, "empty words");
        assert_eq!(active_word_index(&words, f64::NAN), None);
        assert_eq!(active_word_index(&words, f64::INFINITY), None);
        assert_eq!(active_word_index(&words, f64::NEG_INFINITY), None);
        // The strict containment helper is unchanged: the same gap that
        // carries over above matches nothing there.
        assert_eq!(word_index_at_playhead(&words, 3.5), None);
        // Degenerate word: a zero-duration word never contains the
        // playhead, but the word starting at the same instant does.
        let degenerate = vec![view_word("flat", 1.0, 1.0), view_word("next", 1.0, 2.0)];
        assert_eq!(active_word_index(&degenerate, 0.999), None);
        assert_eq!(active_word_index(&degenerate, 1.0), Some(1));
        assert_eq!(active_word_index(&degenerate, 1.5), Some(1));
        assert_eq!(active_word_index(&degenerate, 2.0), None);
    }

    #[test]
    fn apply_transcription_appends_sorts_and_resets_selection_safely() {
        let mut state = TranscriptPanelState::new(search_fixture());
        assert_eq!(state.click_word(0, 0), Some(0.0));
        state.last_sync_cue = Some(2); // T1732: cleared on append+resort
        let added = apply_transcription(
            &mut state,
            &[
                segment(1.0, 1.5, "inserted", None),
                segment(9.0, 9.0, "invalid", None),
            ],
        );
        assert_eq!(added, 1);
        assert_eq!(state.cues.len(), 4);
        let starts: Vec<f64> = state.cues.iter().map(|cue| cue.start_sec).collect();
        assert_eq!(starts, vec![0.0, 1.0, 2.0, 4.0]);
        assert_eq!(state.cues[1].text, "inserted");
        // Indices shifted under the sort, so selection must reset.
        assert_eq!(state.selected_word, None);
        assert_eq!(state.last_sync_cue, None);
        assert_eq!(state.transcribe_error, None);
        assert_eq!(
            state.transcribe_message,
            Some("Added 1 transcribed cue(s).".to_string())
        );
    }

    #[test]
    fn apply_transcription_with_no_valid_segments_leaves_state_untouched() {
        let mut state = TranscriptPanelState::new(search_fixture());
        assert_eq!(state.click_word(0, 1), Some(1.0));
        state.transcribe_message = Some("keep".to_string());
        let added = state.apply_transcription(&[segment(0.0, 1.0, "  ", None)]);
        assert_eq!(added, 0);
        assert_eq!(state.cues.len(), 3);
        assert_eq!(state.selected_word, Some((0, 1)));
        assert_eq!(state.transcribe_message, Some("keep".to_string()));
    }

    #[test]
    fn apply_transcription_twice_deduplicates_ids() {
        let mut state = TranscriptPanelState::new(vec![]);
        let segments = vec![
            segment(0.0, 1.0, "one", None),
            segment(1.0, 2.0, "two", None),
        ];
        assert_eq!(apply_transcription(&mut state, &segments), 2);
        assert_eq!(apply_transcription(&mut state, &segments), 2);
        let ids: Vec<&str> = state.cues.iter().map(|cue| cue.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "transcribed-1",
                "transcribed-1-2",
                "transcribed-2",
                "transcribed-2-2"
            ]
        );
    }

    // -- T1833: measured word timings -> model subtitle words -------------

    /// One `SegmentWithWords` for the T1833 tests: the wrapped segment
    /// span is irrelevant to the index attach (only `words` is read),
    /// so it is a fixed placeholder.
    fn timed_segment(
        words: Vec<(&str, f64, f64)>,
    ) -> crate::whisper_sidecar::SegmentWithWords {
        crate::whisper_sidecar::SegmentWithWords::new(
            segment(0.0, 10.0, "segment", None),
            words
                .into_iter()
                .map(|(text, start_sec, end_sec)| (text.to_string(), start_sec, end_sec))
                .collect(),
        )
    }

    #[test]
    fn subtitle_words_from_timed_words_trims_sanitizes_and_drops() {
        // T1833 mapping table: tuple (text, start_sec, end_sec) ->
        // SubtitleWord. Trim ends only; times through sanitize_sec
        // (negative/NaN start -> 0.0 and survives when end > 0;
        // negative/NaN/inf end -> 0.0 and drops); blank text and
        // end <= start drop; input order preserved (no sorting, so
        // the trailing "earlier" word stays last).
        let words: Vec<(String, f64, f64)> = vec![
            ("  hello ".to_string(), 0.0, 0.5),
            ("world".to_string(), 0.5, 1.25),
            ("   ".to_string(), 1.25, 1.5),
            (String::new(), 1.5, 2.0),
            ("flat".to_string(), 2.0, 2.0),
            ("backwards".to_string(), 3.0, 2.5),
            ("neg-start".to_string(), -1.0, 0.75),
            ("neg-end".to_string(), 1.0, -1.0),
            ("nan-start".to_string(), f64::NAN, 2.0),
            ("nan-end".to_string(), 1.0, f64::NAN),
            ("inf".to_string(), f64::INFINITY, f64::INFINITY),
            ("  spaced  out ".to_string(), 2.0, 3.0),
            ("earlier".to_string(), 0.1, 0.2),
        ];
        assert_eq!(
            subtitle_words_from_timed_words(&words),
            vec![
                model_word("hello", 0.0, 0.5),
                model_word("world", 0.5, 1.25),
                model_word("neg-start", 0.0, 0.75),
                model_word("nan-start", 0.0, 2.0),
                model_word("spaced  out", 2.0, 3.0),
                model_word("earlier", 0.1, 0.2),
            ]
        );
        assert!(subtitle_words_from_timed_words(&[]).is_empty());
    }

    #[test]
    fn apply_timed_words_attaches_by_index_and_replaces() {
        let mut subtitles = vec![
            model_subtitle("s1", 0.0, 2.0, "hello world", None, None),
            model_subtitle(
                "s2",
                2.0,
                4.0,
                "again now",
                Some("Ada"),
                Some(vec![model_word("stale", 2.0, 4.0)]),
            ),
        ];
        let segments = vec![
            timed_segment(vec![("hello", 0.0, 1.0), ("world", 1.0, 2.0)]),
            timed_segment(vec![("again", 2.0, 3.0), ("now", 3.0, 4.0)]),
        ];
        assert_eq!(apply_timed_words_to_subtitles(&mut subtitles, &segments), 2);
        assert_eq!(
            subtitles[0].words,
            Some(vec![
                model_word("hello", 0.0, 1.0),
                model_word("world", 1.0, 2.0),
            ])
        );
        // Segment 1 replaces the stale words wholesale.
        assert_eq!(
            subtitles[1].words,
            Some(vec![
                model_word("again", 2.0, 3.0),
                model_word("now", 3.0, 4.0),
            ])
        );
        // Only `words` is mutated.
        assert_eq!(
            (
                subtitles[1].id.as_str(),
                subtitles[1].text.as_str(),
                subtitles[1].start_time,
                subtitles[1].end_time,
            ),
            ("s2", "again now", 2.0, 4.0)
        );
        assert_eq!(subtitles[1].speaker.as_deref(), Some("Ada"));
    }

    #[test]
    fn apply_timed_words_mismatch_attaches_min_and_leaves_rest() {
        // More subtitles than segments: only index 0 pairs; the rest
        // keep exactly their prior words (Some(..) and None alike).
        let mut subtitles = vec![
            model_subtitle("s1", 0.0, 1.0, "one", None, None),
            model_subtitle(
                "s2",
                1.0,
                2.0,
                "two",
                None,
                Some(vec![model_word("keep", 1.0, 2.0)]),
            ),
            model_subtitle("s3", 2.0, 3.0, "three", None, None),
        ];
        let segments = vec![timed_segment(vec![("one", 0.0, 1.0)])];
        assert_eq!(apply_timed_words_to_subtitles(&mut subtitles, &segments), 1);
        assert_eq!(
            subtitles[0].words,
            Some(vec![model_word("one", 0.0, 1.0)])
        );
        assert_eq!(
            subtitles[1].words,
            Some(vec![model_word("keep", 1.0, 2.0)])
        );
        assert_eq!(subtitles[2].words, None);

        // More segments than subtitles: extra segments are ignored
        // and index 0 still pairs with segment 0.
        let mut subtitles =
            vec![model_subtitle("s1", 0.0, 1.0, "one", None, None)];
        let segments = vec![
            timed_segment(vec![("one", 0.0, 1.0)]),
            timed_segment(vec![("ignored", 1.0, 2.0)]),
            timed_segment(vec![("also-ignored", 2.0, 3.0)]),
        ];
        assert_eq!(apply_timed_words_to_subtitles(&mut subtitles, &segments), 1);
        assert_eq!(
            subtitles[0].words,
            Some(vec![model_word("one", 0.0, 1.0)])
        );

        // Empty slices on either side attach nothing, never panic.
        let mut subtitles =
            vec![model_subtitle("s1", 0.0, 1.0, "one", None, None)];
        assert_eq!(apply_timed_words_to_subtitles(&mut subtitles, &[]), 0);
        assert_eq!(subtitles[0].words, None);
        let mut none: Vec<model::Subtitle> = Vec::new();
        assert_eq!(apply_timed_words_to_subtitles(&mut none, &segments), 0);
    }

    #[test]
    fn apply_timed_words_empty_segment_leaves_subtitle_and_keeps_index() {
        // Segment 0 has words but none survive sanitizing: its
        // subtitle keeps prior words, is not counted, and segment 1
        // still pairs with subtitle 1 (no shifting).
        let mut subtitles = vec![
            model_subtitle(
                "s1",
                0.0,
                2.0,
                "hello world",
                None,
                Some(vec![model_word("prior", 0.0, 2.0)]),
            ),
            model_subtitle("s2", 2.0, 4.0, "again now", None, None),
        ];
        let segments = vec![
            timed_segment(vec![("  ", 0.0, 1.0), ("flat", 1.0, 1.0)]),
            timed_segment(vec![("again", 2.0, 3.0), ("now", 3.0, 4.0)]),
        ];
        assert_eq!(apply_timed_words_to_subtitles(&mut subtitles, &segments), 1);
        assert_eq!(
            subtitles[0].words,
            Some(vec![model_word("prior", 0.0, 2.0)])
        );
        assert_eq!(
            subtitles[1].words,
            Some(vec![
                model_word("again", 2.0, 3.0),
                model_word("now", 3.0, 4.0),
            ])
        );
    }

    // -- MIGRATION 3.8.3 PARTIAL: per-media source transcript store (P0) --

    #[test]
    fn source_store_record_get_replace_remove_and_clear() {
        let mut store = SourceTranscriptStore::new();
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
        assert_eq!(store.get("m1"), None);
        assert!(!store.remove("m1"));

        store.record(
            "m1",
            vec![
                segment(0.0, 1.0, "one", None),
                segment(1.0, 2.0, "two", Some("Ada")),
            ],
        );
        assert_eq!(store.len(), 1);
        assert!(!store.is_empty());
        let expected = [
            segment(0.0, 1.0, "one", None),
            segment(1.0, 2.0, "two", Some("Ada")),
        ];
        assert_eq!(store.get("m1"), Some(expected.as_slice()));

        // A second media is independent.
        store.record("m2", vec![segment(5.0, 6.0, "other", None)]);
        assert_eq!(store.len(), 2);
        assert_eq!(store.get("m2").map(|segments| segments.len()), Some(1));

        // Re-recording replaces, never appends.
        store.record("m1", vec![segment(9.0, 10.0, "replaced", None)]);
        assert_eq!(store.len(), 2);
        let expected = [segment(9.0, 10.0, "replaced", None)];
        assert_eq!(store.get("m1"), Some(expected.as_slice()));

        assert!(store.remove("m1"));
        assert_eq!(store.get("m1"), None);
        assert!(!store.remove("m1"), "second remove reports no entry");
        assert_eq!(store.len(), 1);

        store.clear();
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
        assert_eq!(store.get("m2"), None);
        assert!(store.by_media.is_empty());
    }

    #[test]
    fn source_store_record_sanitizes_drops_blank_and_degenerate() {
        let mut store = SourceTranscriptStore::default();
        store.record(
            "m1",
            vec![
                segment(0.0, 2.0, " Hello world ", Some(" Ada ")),
                segment(2.0, 3.0, "   ", None),
                segment(3.0, 3.0, "degenerate", None),
                segment(4.0, 3.0, "inverted", None),
                segment(1.0, f64::NAN, "no end", None),
                segment(5.0, 6.0, "later", Some("  ")),
            ],
        );
        // Blank/degenerate segments drop; survivors are stored
        // sanitized (trimmed text, blank speaker -> None) in input
        // order.
        let expected = [
            segment(0.0, 2.0, "Hello world", Some("Ada")),
            segment(5.0, 6.0, "later", None),
        ];
        assert_eq!(store.get("m1"), Some(expected.as_slice()));

        // Recording nothing that survives replaces the entry with
        // none: no empty vec is stored.
        store.record("m1", vec![segment(0.0, 1.0, "  ", None)]);
        assert_eq!(store.get("m1"), None);
        assert!(store.is_empty());
        store.record("m1", vec![segment(0.0, 1.0, "back", None)]);
        store.record("m1", vec![]);
        assert_eq!(store.get("m1"), None);
        assert!(store.is_empty());
    }

    #[test]
    fn source_store_key_is_identity_and_matches_media_pool_id_string() {
        // Identity: no trimming, padding, case-folding, or re-hashing.
        assert_eq!(source_transcript_key("m1"), "m1");
        assert_eq!(source_transcript_key(""), "");
        assert_eq!(source_transcript_key(" ABC "), " ABC ");

        // The intended caller form is the media-pool MediaId string:
        // Display `{:016x}` (zero-padded 16-char hex of the path hash).
        let media_id = crate::media_pool::MediaId(0xabc);
        let key = media_id.to_string();
        assert_eq!(key, "0000000000000abc");
        assert_eq!(source_transcript_key(&key), key);

        let mut store = SourceTranscriptStore::new();
        store.record(&key, vec![segment(0.0, 1.0, "pooled", None)]);
        assert_eq!(store.get(&key).map(|segments| segments.len()), Some(1));
        // The unpadded form is a different (identity) key: no match.
        assert!(store.get("abc").is_none());
        assert!(store.remove(&key));
    }

    #[test]
    fn source_cues_for_media_preserves_times_text_and_speaker() {
        let mut store = SourceTranscriptStore::new();
        // Unknown media: empty, never fabricated cues.
        assert!(source_cues_for_media(&store, "m1").is_empty());
        assert!(store.cues_for_media("m1").is_empty());

        store.record(
            "m1",
            vec![
                segment(4.0, 6.5, "later line", Some("Bob")),
                segment(0.5, 2.0, " Hello world ", Some(" Ada ")),
            ],
        );
        // Stored in recorded (input) order...
        assert_eq!(
            store.get("m1").map(|segments| segments[0].text.as_str()),
            Some("later line")
        );
        // ...but conversion reuses segments_to_cues, which sorts.
        let cues = source_cues_for_media(&store, "m1");
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].id, "transcribed-1");
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (0.5, 2.0));
        assert_eq!(cues[0].text, "Hello world");
        assert_eq!(cues[0].speaker, Some("Ada".to_string()));
        assert!(!cues[0].has_word_timing, "segment words are synthetic");
        assert_eq!(
            cues[0].words,
            vec![view_word("Hello", 0.5, 1.25), view_word("world", 1.25, 2.0)]
        );
        assert_eq!(cues[1].id, "transcribed-2");
        assert_eq!((cues[1].start_sec, cues[1].end_sec), (4.0, 6.5));
        assert_eq!(cues[1].text, "later line");
        assert_eq!(cues[1].speaker, Some("Bob".to_string()));

        // The store method delegates to the free fn.
        assert_eq!(store.cues_for_media("m1"), cues);
        // Other media are unaffected; unknown media stays empty.
        assert!(source_cues_for_media(&store, "m2").is_empty());
    }

    #[test]
    fn whisper_settings_sanitizers_and_request_builder() {
        let mut state = TranscriptPanelState::new(vec![]);
        state.set_whisper_model_path(Some("  models/ggml.bin ".to_string()));
        assert_eq!(state.whisper_model_path, Some("models/ggml.bin".to_string()));
        state.set_whisper_model_path(Some("   ".to_string()));
        assert_eq!(state.whisper_model_path, None);
        state.set_whisper_language(Some(" de ".to_string()));
        assert_eq!(state.whisper_language, Some("de".to_string()));
        state.set_whisper_language(None);
        assert_eq!(state.whisper_language, None);

        state.set_whisper_language(Some("en".to_string()));
        state.set_whisper_model_path(Some("m.bin".to_string()));
        let req = state.transcribe_request("  a.wav ");
        assert_eq!(
            req,
            TranscribeRequest::new("a.wav", Some("en".to_string()), Some("m.bin".to_string()))
        );
    }

    #[test]
    fn whisper_settings_default_none_and_request_maps_empty_to_none() {
        // T1431: the panel fields pre-exist as `Option<String>` (`None`
        // is the empty/default state, rendered as a blank TextEdit).
        // Every constructor defaults both to `None`, and
        // `transcribe_request` maps `None` (and any blank value) to
        // `None` on the request, while non-empty trimmed values map
        // to `Some` (`TranscribeRequest.language` / `.model_path`).
        for state in [
            TranscriptPanelState::default(),
            TranscriptPanelState::new(vec![]),
            TranscriptPanelState::from_model(&[]),
        ] {
            assert_eq!(state.whisper_model_path, None);
            assert_eq!(state.whisper_language, None);
            let req = state.transcribe_request("a.wav");
            assert_eq!(req.model_path, None);
            assert_eq!(req.language, None);
        }

        let mut state = TranscriptPanelState::new(vec![]);
        // Setters trim; empty/blank input clears back to `None`.
        state.set_whisper_model_path(Some("  models/ggml.bin ".to_string()));
        state.set_whisper_model_path(Some(String::new()));
        assert_eq!(state.whisper_model_path, None);
        state.set_whisper_language(Some("".to_string()));
        assert_eq!(state.whisper_language, None);
        let req = state.transcribe_request("a.wav");
        assert_eq!(req.model_path, None);
        assert_eq!(req.language, None);

        // Non-empty trimmed values become `Some` on the request.
        state.set_whisper_model_path(Some(" models/ggml.bin ".to_string()));
        state.set_whisper_language(Some(" de ".to_string()));
        let req = state.transcribe_request("a.wav");
        assert_eq!(req.model_path.as_deref(), Some("models/ggml.bin"));
        assert_eq!(req.language.as_deref(), Some("de"));

        // Direct field assignment is sanitized at request build too
        // (`TranscribeRequest::new`), so a blank `Some(..)` maps to
        // `None` and a padded value maps to its trimmed `Some`.
        state.whisper_model_path = Some("   ".to_string());
        state.whisper_language = Some(" en ".to_string());
        let req = state.transcribe_request("a.wav");
        assert_eq!(req.model_path, None);
        assert_eq!(req.language.as_deref(), Some("en"));
    }

    #[test]
    fn render_transcript_panel_whisper_fields_headless_smoke() {
        // T1431 render smoke (logical): a no-input headless frame
        // renders the two Whisper TextEdits above Transcribe without
        // panicking, returns no seek, and leaves both settings
        // untouched — the local copies are seeded from the fields and
        // only pushed back through the setters on change, so mere
        // rendering never re-trims or clears a stored value.
        let ctx = egui::Context::default();
        let mut state = TranscriptPanelState::new(search_fixture());
        state.set_whisper_model_path(Some("models/ggml.bin".to_string()));
        state.set_whisper_language(Some("de".to_string()));
        let mut seek = Some(0.0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seek = render_transcript_panel(ui, &mut state);
            });
        });
        assert_eq!(seek, None, "no click in a headless pass");
        assert_eq!(
            state.whisper_model_path.as_deref(),
            Some("models/ggml.bin")
        );
        assert_eq!(state.whisper_language.as_deref(), Some("de"));
        // The preserved settings still drive the request.
        let req = state.transcribe_request("a.wav");
        assert_eq!(req.model_path.as_deref(), Some("models/ggml.bin"));
        assert_eq!(req.language.as_deref(), Some("de"));
    }

    #[test]
    fn render_transcript_panel_pending_headless_no_relatch_or_mutation() {
        // T1526 render smoke (logical): this file's headless harness
        // (`Context::run` + `RawInput::default`, as in the T1431 smoke
        // above) has no click simulation, so the disabled /
        // no-re-latch contract is pinned through the exact
        // predicates/calls the render uses: `is_transcribing()` drives
        // the disabled "Transcribing…" button, and its click handler
        // is precisely `begin_transcription()`. An idle render alone
        // must not latch; a pending render must not mutate latch,
        // status/error, cues, or Whisper settings (the old sync T1062
        // attempt would have overwritten the error with a `wav=""`
        // backend failure); and the pub latch must refuse a second
        // begin while pending, leaving status untouched.
        let ctx = egui::Context::default();
        let mut state = TranscriptPanelState::new(search_fixture());
        state.set_whisper_model_path(Some("models/ggml.bin".to_string()));
        state.set_whisper_language(Some("de".to_string()));
        let cues_before = state.cues.clone();

        // Idle render alone never latches (only a click does).
        let mut seek = Some(0.0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seek = render_transcript_panel(ui, &mut state);
            });
        });
        assert_eq!(seek, None, "no click in a headless pass");
        assert!(!state.is_transcribing());
        assert!(!state.transcribe_pending);

        // The click handler's exact call latches for the app seam
        // (`transcribe_pending` is the field `app.rs` polls after the
        // render), clearing stale status as it does.
        assert!(state.begin_transcription());
        assert!(state.transcribe_pending);
        assert!(state.is_transcribing());
        // Sentinel status written after the latch (as the app poll
        // would on a terminal outcome) must survive both a refused
        // re-begin and a pending render untouched.
        state.transcribe_message = Some("app-wrote message".to_string());
        state.transcribe_error = Some("app-wrote error".to_string());
        assert!(!state.begin_transcription(), "no re-latch while pending");
        assert!(state.is_transcribing());
        assert_eq!(
            state.transcribe_message.as_deref(),
            Some("app-wrote message")
        );
        assert_eq!(
            state.transcribe_error.as_deref(),
            Some("app-wrote error")
        );

        seek = Some(0.0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seek = render_transcript_panel(ui, &mut state);
            });
        });
        assert_eq!(seek, None, "no click in a headless pass");
        assert!(
            state.is_transcribing(),
            "pending render must not clear or re-latch the latch"
        );
        assert!(state.transcribe_pending);
        assert_eq!(state.cues, cues_before);
        assert_eq!(
            state.transcribe_message.as_deref(),
            Some("app-wrote message")
        );
        assert_eq!(
            state.transcribe_error.as_deref(),
            Some("app-wrote error")
        );
        assert_eq!(
            state.whisper_model_path.as_deref(),
            Some("models/ggml.bin")
        );
        assert_eq!(state.whisper_language.as_deref(), Some("de"));

        // Finish (the poll's terminal outcome) releases the latch,
        // after which the next click may latch again.
        state.finish_transcription();
        assert!(!state.is_transcribing());
        assert!(state.begin_transcription());
        state.finish_transcription();
        assert!(!state.is_transcribing());
    }

    #[test]
    fn render_transcript_panel_with_playhead_headless_tracks_sync_cue() {
        // T1732 render smoke (logical): the headless harness cannot
        // assert pixels/scroll offsets, so it pins the state contract
        // the highlight/scroll logic keys off: `last_sync_cue` follows
        // the cue containing the playhead (fixture cues are
        // [0,2) [2,4) [4,6)), stays put on a repeat frame at the same
        // playhead, clears in a gap/after the end, and is cleared by
        // the `None`-delegate `render_transcript_panel`. No click is
        // simulated, so every pass returns no seek and mutates no cues.
        let ctx = egui::Context::default();
        let mut state = TranscriptPanelState::new(search_fixture());
        let cues_before = state.cues.clone();
        assert_eq!(state.last_sync_cue, None);
        let mut seek = Some(0.0);
        let expectations: [(Option<f64>, Option<usize>); 4] = [
            (Some(2.5), Some(1)),
            (Some(2.5), Some(1)),
            (Some(100.0), None),
            (Some(0.5), Some(0)),
        ];
        for (playhead, expected_sync) in expectations {
            seek = Some(0.0);
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    seek = render_transcript_panel_with_playhead(ui, &mut state, playhead);
                });
            });
            assert_eq!(seek, None, "no click in a headless pass");
            assert_eq!(
                state.last_sync_cue, expected_sync,
                "sync cue at playhead {playhead:?}"
            );
            assert_eq!(state.cues, cues_before, "playhead render is read-only");
        }
        // The pre-T1732 delegate passes `None`: sync clears.
        seek = Some(0.0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seek = render_transcript_panel(ui, &mut state);
            });
        });
        assert_eq!(seek, None, "no click in a headless pass");
        assert_eq!(state.last_sync_cue, None);
        assert_eq!(state.cues, cues_before);
    }

    #[test]
    fn render_transcript_panel_selected_word_row_headless_smoke() {
        // T1982 render smoke (logical): the headless harness cannot
        // assert pixels or simulate clicks, so it pins the state
        // contract the selected-word row keys off, for both the
        // selected and unselected cases, plus the no-click invariant:
        // - present: `click_word` selects the fixture's last word of
        //   cue 0 and seeds `word_edit_draft` from it; a headless
        //   render (row's TextEdit + buttons drawn, none clicked)
        //   returns no seek and mutates neither cues, selection, nor
        //   draft — the T1730 ops run only on click, and are
        //   unit-tested separately (`edit_word_text_*` etc.).
        // - absent: no selection (fresh `new`/`Default`/`from_model`
        //   draft is empty) renders with no row and nothing changes.
        // - stale: an out-of-bounds `selected_word` renders no row
        //   (the snapshot misses) and mutates nothing.
        let ctx = egui::Context::default();

        // Present: selected word (last in its cue, so Merge is the
        // disabled-at-the-render path) + seeded draft survive a render.
        let mut state = TranscriptPanelState::new(search_fixture());
        assert_eq!(state.click_word(0, 1), Some(1.0));
        assert_eq!(state.selected_word, Some((0, 1)));
        assert_eq!(state.word_edit_draft, "World");
        assert_eq!(
            state.selected_word_view().map(|word| word.text.as_str()),
            Some("World")
        );
        let cues_before = state.cues.clone();
        let mut seek = Some(0.0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seek = render_transcript_panel(ui, &mut state);
            });
        });
        assert_eq!(seek, None, "no click in a headless pass");
        assert_eq!(state.selected_word, Some((0, 1)));
        assert_eq!(
            state.word_edit_draft, "World",
            "render must not rewrite the draft"
        );
        assert_eq!(state.cues, cues_before, "no button clicked, no op runs");

        // Absent: no selection, empty draft in every constructor.
        let mut state = TranscriptPanelState::new(search_fixture());
        assert_eq!(state.selected_word, None);
        assert!(state.word_edit_draft.is_empty());
        assert!(TranscriptPanelState::default().word_edit_draft.is_empty());
        assert!(TranscriptPanelState::from_model(&[]).word_edit_draft.is_empty());
        let cues_before = state.cues.clone();
        seek = Some(0.0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seek = render_transcript_panel(ui, &mut state);
            });
        });
        assert_eq!(seek, None, "no click in a headless pass");
        assert_eq!(state.selected_word, None);
        assert!(state.word_edit_draft.is_empty());
        assert_eq!(state.cues, cues_before);

        // Stale selection: row snapshot misses, render is a no-op.
        let mut state = TranscriptPanelState::new(search_fixture());
        state.selected_word = Some((99, 0));
        let cues_before = state.cues.clone();
        seek = Some(0.0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seek = render_transcript_panel(ui, &mut state);
            });
        });
        assert_eq!(seek, None, "no click in a headless pass");
        assert_eq!(state.cues, cues_before);
    }

    #[test]
    fn render_transcript_panel_speaker_run_headers_headless_smoke() {
        // T2059 render smoke (logical; label deduped in T2339): the
        // headless harness cannot extract rendered text or pixels, so
        // it pins (a) the run grouping (`state.runs()`: start indices +
        // sanitized `Some` speakers, or `None` for anonymous runs —
        // the render's run label itself now keys off the previous
        // *visible* cue's speaker via `speaker_label_for`, table-tested
        // separately) and (b) the state-unchanged invariant of a
        // no-click render — cues, selection, and the T1982
        // selected-word draft all survive (the label is a plain
        // non-interactive `ui.label`; only a real header/word click
        // could change them). The all-`None` case therefore asserts
        // "no header" only indirectly, via that `None` run plus the
        // unchanged state; label text itself is not extractable here.
        let ctx = egui::Context::default();
        let mut seek = Some(0.0);

        // Two speakers: Ada x2 (second raw-padded, sanitizes/merges),
        // then Bob x2. Run starts are cues 0 and 2 — the only cues
        // that get a run label.
        let mut state = TranscriptPanelState::new(vec![
            run_cue("a1", 0.0, 2.0, Some("Ada"), &["hello", "world"]),
            run_cue("a2", 2.0, 4.0, Some(" Ada "), &["again"]),
            run_cue("b1", 4.0, 6.0, Some("Bob"), &["hey", "you"]),
            run_cue("b2", 6.0, 8.0, Some("Bob"), &["there"]),
        ]);
        let runs = state.runs();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].cue_range, 0..2);
        assert_eq!(runs[0].speaker.as_deref(), Some("Ada"));
        assert_eq!(runs[1].cue_range, 2..4);
        assert_eq!(runs[1].speaker.as_deref(), Some("Bob"));
        // A selection inside the second run (T1982 row) must survive
        // the render untouched.
        assert_eq!(state.click_word(2, 0), Some(4.0));
        assert_eq!(state.word_edit_draft, "hey");
        let cues_before = state.cues.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seek = render_transcript_panel(ui, &mut state);
            });
        });
        assert_eq!(seek, None, "no click in a headless pass");
        assert_eq!(state.cues, cues_before, "run-header render is read-only");
        assert_eq!(state.selected_word, Some((2, 0)));
        assert_eq!(state.word_edit_draft, "hey");

        // Single speaker: one run starting at cue 0.
        let mut state = TranscriptPanelState::new(vec![
            run_cue("a1", 0.0, 2.0, Some("Ada"), &["hello"]),
            run_cue("a2", 2.0, 4.0, Some("Ada"), &["again"]),
        ]);
        let runs = state.runs();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].cue_range, 0..2);
        assert_eq!(runs[0].speaker.as_deref(), Some("Ada"));
        let cues_before = state.cues.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seek = render_transcript_panel(ui, &mut state);
            });
        });
        assert_eq!(seek, None, "no click in a headless pass");
        assert_eq!(state.cues, cues_before);
        assert_eq!(state.selected_word, None);

        // All anonymous (`None`/blank/empty): a single `None` run, so
        // the `Some(non-blank)` guard renders no run label at all.
        let mut state = TranscriptPanelState::new(vec![
            run_cue("n1", 0.0, 2.0, None, &["hello"]),
            run_cue("n2", 2.0, 4.0, Some("   "), &["again"]),
            run_cue("n3", 4.0, 6.0, Some(""), &["more"]),
        ]);
        let runs = state.runs();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].cue_range, 0..3);
        assert_eq!(runs[0].speaker, None);
        let cues_before = state.cues.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seek = render_transcript_panel(ui, &mut state);
            });
        });
        assert_eq!(seek, None, "no click in a headless pass");
        assert_eq!(state.cues, cues_before);
    }

    #[test]
    fn attempt_transcription_not_wired_shows_error_and_preserves_cues() {
        let mut state = TranscriptPanelState::new(search_fixture());
        assert_eq!(state.click_word(0, 0), Some(0.0));
        let boxed: Box<dyn Transcriber> = Box::new(NotWiredTranscriber);
        let req = state.transcribe_request("a.wav");
        let error = state.attempt_transcription(&*boxed, &req).unwrap_err();
        assert_eq!(error.code(), "not-wired");
        assert!(error.to_string().contains("whisper.cpp"));
        // Nothing faked: cues and selection untouched, error surfaced.
        assert_eq!(state.cues.len(), 3);
        assert_eq!(state.selected_word, Some((0, 0)));
        assert_eq!(state.transcribe_message, None);
        let shown = state.transcribe_error.clone().expect("error shown in state");
        assert!(shown.contains("whisper.cpp"), "shown error: {shown}");
        assert!(shown.contains("model"), "shown error: {shown}");
        state.clear_transcribe_status();
        assert_eq!(state.transcribe_error, None);
    }

    #[test]
    fn attempt_transcription_success_stub_applies_segments() {
        let mut state = TranscriptPanelState::new(vec![]);
        state.transcribe_error = Some("stale".to_string());
        let boxed: Box<dyn Transcriber> = Box::new(StubTranscriber(vec![
            segment(0.5, 1.5, "hi there", Some("Ada")),
        ]));
        let req = TranscribeRequest::new("a.wav", None, None);
        assert_eq!(state.attempt_transcription(&*boxed, &req), Ok(1));
        assert_eq!(state.cues.len(), 1);
        assert_eq!(state.cues[0].text, "hi there");
        assert_eq!(state.cues[0].speaker, Some("Ada".to_string()));
        assert_eq!(state.transcribe_error, None);
        assert_eq!(
            state.transcribe_message,
            Some("Added 1 transcribed cue(s).".to_string())
        );
    }

    #[test]
    fn attempt_transcription_sidecar_missing_model_surfaces_model_error_in_state() {
        // T1062: the app-side worker constructs this same backend type
        // (T1526: the panel render itself is latch-only and constructs
        // nothing); exercised here via `attempt_transcription`
        // directly (not egui render). Both the program and the model
        // name things that do not exist; model resolution runs before
        // any spawn/WAV check, so the surfaced error is `ModelMissing`
        // regardless of what is installed locally.
        let mut state = TranscriptPanelState::new(search_fixture());
        assert_eq!(state.click_word(0, 0), Some(0.0));
        let backend = crate::whisper_sidecar::WhisperSidecarBackend::new()
            .with_program("openreel-nonexistent-whisper-cli-t1062")
            .with_model("openreel-nonexistent-ggml-model-t1062.bin");
        let req = state.transcribe_request("a.wav");
        let error = state.attempt_transcription(&backend, &req).unwrap_err();
        assert!(matches!(error, TranscribeError::ModelMissing(_)));
        assert_eq!(error.code(), "model-missing");
        // Nothing faked: cues and selection untouched, message cleared.
        assert_eq!(state.cues.len(), 3);
        assert_eq!(state.selected_word, Some((0, 0)));
        assert_eq!(state.transcribe_message, None);
        let shown = state.transcribe_error.clone().expect("error shown in state");
        assert!(!shown.trim().is_empty(), "shown error must be non-empty");
        assert!(shown.contains("model"), "shown error mentions model: {shown}");
        assert!(
            shown.contains("openreel-nonexistent-ggml-model-t1062.bin"),
            "shown error names the missing model: {shown}"
        );
    }

    // -- TRANSCRIPT-WAV-SPEC §6 (T1390): source -> timeline mapping ----------

    #[test]
    fn source_to_timeline_offset_exact() {
        // Signature is (timeline_start, in_point): offset =
        // timeline_start - in_point (may be negative, never sanitized).
        assert_eq!(source_to_timeline_offset(12.5, 30.0), -17.5);
        assert_eq!(source_to_timeline_offset(0.0, 0.0), 0.0);
        assert_eq!(source_to_timeline_offset(0.0, 5.0), -5.0);
        assert_eq!(source_to_timeline_offset(7.25, 0.0), 7.25);
    }

    #[test]
    fn source_to_timeline_offset_sanitizes_per_operand() {
        // Each operand goes through sanitize_sec (negative/non-finite
        // counts as 0.0); the result is never sanitized and stays finite.
        let cases: [((f64, f64), f64); 9] = [
            ((f64::NAN, 5.0), -5.0),
            ((5.0, f64::NAN), 5.0),
            ((f64::INFINITY, 5.0), -5.0),
            ((5.0, f64::INFINITY), 5.0),
            ((f64::NEG_INFINITY, 5.0), -5.0),
            ((5.0, f64::NEG_INFINITY), 5.0),
            ((-3.0, 5.0), -5.0),
            ((5.0, -3.0), 5.0),
            ((f64::NAN, f64::NAN), 0.0),
        ];
        for ((timeline_start, in_point), expected) in cases {
            let offset = source_to_timeline_offset(timeline_start, in_point);
            assert_eq!(offset, expected, "timeline={timeline_start} in={in_point}");
            assert!(offset.is_finite());
        }
    }

    #[test]
    fn shift_segments_to_timeline_adds_offset() {
        let mut segments = vec![segment(32.0, 34.5, " hello ", Some(" Ada "))];
        shift_segments_to_timeline(&mut segments, -17.5);
        assert_eq!(segments.len(), 1);
        assert_eq!((segments[0].start_sec, segments[0].end_sec), (14.5, 17.0));
        assert_eq!(segments[0].end_sec - segments[0].start_sec, 2.5);
        // Pre-sanitizing trims text and cleans the speaker, as in
        // TranscriptSegment::sanitized.
        assert_eq!(segments[0].text, "hello");
        assert_eq!(segments[0].speaker, Some("Ada".to_string()));
        assert!(segments[0].is_valid());
    }

    #[test]
    fn shift_segments_negative_offset_clamps_and_tombstones() {
        let mut segments = vec![
            segment(1.0, 6.0, "straddler", None),
            segment(1.0, 2.0, "fully before zero", None),
            segment(1.0, 2.0, "   ", None),
        ];
        shift_segments_to_timeline(&mut segments, -5.0);
        // Straddler: start clamps to 0.0 via sanitize_sec, end survives
        // (pins TranscriptSegment::new semantics; no start+MIN clamp).
        assert_eq!((segments[0].start_sec, segments[0].end_sec), (0.0, 1.0));
        assert!(segments[0].is_valid());
        // Fully shifted below 0: both ends sanitize to 0.0. The in-place
        // form cannot drop the slot (the spec Vec form drops it), so it
        // is left degenerate for sanitized()/segments_to_cues to drop.
        assert_eq!((segments[1].start_sec, segments[1].end_sec), (0.0, 0.0));
        assert_eq!(segments[1].sanitized(), None);
        // Blank text stays blank/invalid.
        assert_eq!(segments[2].sanitized(), None);
        // Downstream mapping drops the tombstones, keeps the straddler.
        let cues = segments_to_cues(&segments);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "straddler");
        assert_eq!((cues[0].start_sec, cues[0].end_sec), (0.0, 1.0));
    }

    #[test]
    fn shift_segments_presanitizes_and_nonfinite_offset_is_identity() {
        // Pre-sanitizing (spec §6): a negative raw start counts as 0.0
        // before the offset is added; it is not shifted first ([5, 11],
        // not [4, 11]).
        let mut segments = vec![segment(-1.0, 6.0, "x", None)];
        shift_segments_to_timeline(&mut segments, 5.0);
        assert_eq!((segments[0].start_sec, segments[0].end_sec), (5.0, 11.0));

        // Non-finite offset = identity shift on an already-valid segment.
        let mut valid = vec![segment(1.0, 6.0, "x", None)];
        for offset in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            shift_segments_to_timeline(&mut valid, offset);
            assert_eq!((valid[0].start_sec, valid[0].end_sec), (1.0, 6.0));
        }
    }

    #[test]
    fn shift_then_apply_lands_on_timeline() {
        let mut state = TranscriptPanelState::new(vec![]);
        state.transcribe_error = Some("stale".to_string());
        let mut segments = vec![segment(32.0, 34.5, "hello", None)];
        let offset = source_to_timeline_offset(12.5, 30.0);
        assert_eq!(offset, -17.5);
        shift_segments_to_timeline(&mut segments, offset);
        assert_eq!(apply_transcription(&mut state, &segments), 1);
        assert_eq!(state.cues.len(), 1);
        assert_eq!((state.cues[0].start_sec, state.cues[0].end_sec), (14.5, 17.0));
        assert_eq!(
            state.transcribe_message,
            Some("Added 1 transcribed cue(s).".to_string())
        );
        assert_eq!(state.transcribe_error, None);
    }

    #[test]
    fn clamp_segments_to_span_drops_outside_and_clamps_edges() {
        let mut segments = vec![
            segment(0.0, 5.0, "before", None),
            segment(5.0, 15.0, "straddle left", None),
            segment(12.0, 18.0, "inside", None),
            segment(15.0, 25.0, "straddle right", None),
            segment(25.0, 30.0, "after", None),
            segment(5.0, 10.0, "touch start", None),
            segment(20.0, 25.0, "touch end", None),
            segment(0.0, 30.0, "covering", None),
            segment(11.0, 19.0, "  ", None),
        ];
        clamp_segments_to_span(&mut segments, 10.0, 20.0);
        // Wholly-outside, edge-touching (zero overlap), and blank
        // segments drop; straddlers clamp; order is preserved.
        let spans: Vec<(f64, f64, &str)> = segments
            .iter()
            .map(|existing| (existing.start_sec, existing.end_sec, existing.text.as_str()))
            .collect();
        assert_eq!(
            spans,
            vec![
                (10.0, 15.0, "straddle left"),
                (12.0, 18.0, "inside"),
                (15.0, 20.0, "straddle right"),
                (10.0, 20.0, "covering"),
            ]
        );
    }

    #[test]
    fn clamp_segments_to_span_degenerate_span_drops_all() {
        // Inverted span: degenerate after sanitizing, drops everything.
        let mut segments = vec![segment(12.0, 18.0, "inside", None)];
        clamp_segments_to_span(&mut segments, 20.0, 10.0);
        assert!(segments.is_empty());

        // Span operands sanitize per-operand: NaN start counts as 0.0.
        let mut segments = vec![segment(0.0, 30.0, "covering", None)];
        clamp_segments_to_span(&mut segments, f64::NAN, 20.0);
        assert_eq!(segments.len(), 1);
        assert_eq!((segments[0].start_sec, segments[0].end_sec), (0.0, 20.0));
    }

    #[test]
    fn clamp_then_shift_matches_spec_worker_pipeline() {
        // Spec §7.2 order: clamp in source times to the used span
        // [in_point, source_out], then shift onto the timeline.
        let mut segments = vec![
            segment(28.0, 32.0, "early straddler", None),
            segment(35.0, 50.0, "late straddler", None),
            segment(0.0, 10.0, "before span", None),
        ];
        clamp_segments_to_span(&mut segments, 30.0, 40.0);
        let offset = source_to_timeline_offset(12.5, 30.0);
        shift_segments_to_timeline(&mut segments, offset);
        let spans: Vec<(f64, f64, &str)> = segments
            .iter()
            .map(|existing| (existing.start_sec, existing.end_sec, existing.text.as_str()))
            .collect();
        assert_eq!(
            spans,
            vec![
                (12.5, 14.5, "early straddler"),
                (17.5, 22.5, "late straddler"),
            ]
        );
    }

    // -- T1482: composition layer (§7.2 pipeline) + pending latch + guard ---

    #[test]
    fn apply_transcription_result_shifts_clamps_and_applies() {
        // Clip: in=10 (source), timeline span [100, 110], so the offset
        // is 100 - 10 = 90 and the used source span is [10, 20].
        let mut state = TranscriptPanelState::new(vec![]);
        state.transcribe_error = Some("stale".to_string());
        let applied = apply_transcription_result(
            &mut state,
            vec![
                segment(8.0, 12.0, "early straddle", None),
                segment(12.0, 14.0, "inside", None),
                segment(18.0, 25.0, "late straddle", None),
                // Before the in-point: shifted [92, 94] would land
                // outside the timeline span — dropped, never at 0.
                segment(2.0, 4.0, "before in", None),
                segment(30.0, 32.0, "after span", None),
            ],
            10.0,
            100.0,
            110.0,
        );
        assert_eq!(applied, 3);
        let spans: Vec<(f64, f64, &str)> = state
            .cues
            .iter()
            .map(|cue| (cue.start_sec, cue.end_sec, cue.text.as_str()))
            .collect();
        assert_eq!(
            spans,
            vec![
                (100.0, 102.0, "early straddle"),
                (102.0, 104.0, "inside"),
                (108.0, 110.0, "late straddle"),
            ]
        );
        assert_eq!(
            state.transcribe_message,
            Some("Added 3 transcribed cue(s).".to_string())
        );
        assert_eq!(state.transcribe_error, None);

        // Every segment outside the span: 0 applied, cues untouched.
        let mut dropped = TranscriptPanelState::new(vec![]);
        assert_eq!(
            apply_transcription_result(
                &mut dropped,
                vec![segment(2.0, 4.0, "before in", None)],
                10.0,
                100.0,
                110.0,
            ),
            0
        );
        assert!(dropped.cues.is_empty());

        // Degenerate timeline span (end == start) drops everything.
        let mut degenerate = TranscriptPanelState::new(vec![]);
        assert_eq!(
            apply_transcription_result(
                &mut degenerate,
                vec![segment(12.0, 14.0, "inside", None)],
                10.0,
                100.0,
                100.0,
            ),
            0
        );
        assert!(degenerate.cues.is_empty());
    }

    #[test]
    fn transcribe_pending_latch_defaults_false_and_toggles() {
        // Every constructor starts unlatched (guards the field widening).
        for state in [
            TranscriptPanelState::default(),
            TranscriptPanelState::new(vec![]),
            TranscriptPanelState::from_model(&[]),
        ] {
            assert!(!state.transcribe_pending);
            assert!(!state.is_transcribing());
        }

        let mut state = TranscriptPanelState::new(vec![]);
        state.transcribe_message = Some("stale".to_string());
        state.transcribe_error = Some("stale error".to_string());
        // First begin latches and clears stale status.
        assert!(state.begin_transcription());
        assert!(state.transcribe_pending);
        assert!(state.is_transcribing());
        assert_eq!(state.transcribe_message, None);
        assert_eq!(state.transcribe_error, None);
        // Single-flight: a second begin is refused, latch unchanged.
        assert!(!state.begin_transcription());
        assert!(state.is_transcribing());
        // Finish clears; repeated finish is a no-op; a new job may begin.
        state.finish_transcription();
        assert!(!state.transcribe_pending);
        assert!(!state.is_transcribing());
        state.finish_transcription();
        assert!(state.begin_transcription());
        state.finish_transcription();
        assert!(!state.is_transcribing());
    }

    #[test]
    fn transcription_supported_speed_and_reverse_table() {
        // Only exact speed 1.0, forward, is expressible by a constant
        // offset; speed is sanitized (non-finite/<=0 -> 0 -> unsupported).
        let cases: [(f64, bool, bool); 11] = [
            (1.0, false, true),
            (1.0, true, false),
            (2.0, false, false),
            (2.0, true, false),
            (0.5, false, false),
            (0.999999, false, false),
            (1.000001, false, false),
            (0.0, false, false),
            (-1.0, false, false),
            (f64::NAN, false, false),
            (f64::INFINITY, false, false),
        ];
        for (speed, reversed, expected) in cases {
            assert_eq!(
                transcription_supported(speed, reversed),
                expected,
                "speed={speed} reversed={reversed}"
            );
        }
        assert!(!transcription_supported(f64::NEG_INFINITY, false));
    }

    // -- T774: speaker runs ---------------------------------------------------

    fn run_cue(
        id: &str,
        start_sec: f64,
        end_sec: f64,
        speaker: Option<&str>,
        words: &[&str],
    ) -> TranscriptCueView {
        TranscriptCueView::new(
            id,
            start_sec,
            end_sec,
            words.join(" "),
            speaker.map(str::to_string),
            words
                .iter()
                .enumerate()
                .map(|(index, text)| view_word(text, start_sec + index as f64, end_sec))
                .collect(),
        )
    }

    #[test]
    fn speaker_label_for_table() {
        // T2339: a label only on a change to a named speaker (once per
        // run); same-speaker continuation and unknown/blank current
        // speakers label nothing. Comparison is sanitized
        // (trim/CR-LF-flattened) and case-sensitive, like
        // `speaker_runs`; the returned slice is the current input
        // unchanged. Table rows: (prev, current, expected label).
        let cases: [(Option<&str>, Option<&str>, Option<&str>); 12] = [
            (None, Some("Ada"), Some("Ada")), // first visible cue labels
            (Some("Ada"), Some("Ada"), None), // same run: deduped
            (Some("Ada"), Some("Bob"), Some("Bob")), // speaker change labels
            (Some("Ada"), None, None),        // unknown current: no label
            (None, None, None),               // anonymous run: no label
            (Some("Ada"), Some(" Ada "), None), // padded current dedupes
            (Some(" Ada "), Some("Ada"), None), // padded prev dedupes
            (Some("Ada"), Some(" "), None),   // blank current labels nothing
            (Some(""), Some("Ada"), Some("Ada")), // blank prev = no prev
            (None, Some("  "), None),         // blank current, no prev
            (Some("ada"), Some("Ada"), Some("Ada")), // case-sensitive
            (Some("Bob"), Some("Ada"), Some("Ada")), // returning speaker labels again
        ];
        for (prev, current, expected) in cases {
            assert_eq!(
                speaker_label_for(prev, current),
                expected,
                "speaker label for prev={prev:?} current={current:?}"
            );
        }
        // The returned slice borrows the current input verbatim (the
        // render passes already-sanitized speakers).
        let padded = " Ada ";
        assert_eq!(speaker_label_for(None, Some(padded)), Some(padded));
    }

    #[test]
    fn speaker_runs_group_consecutive_aaba_into_three_runs() {
        // " Ada " sanitizes to "Ada", so it merges with the first cue.
        let cues = vec![
            run_cue("a1", 0.0, 2.0, Some("Ada"), &["hello", "world"]),
            run_cue("a2", 2.0, 4.0, Some(" Ada "), &["again"]),
            run_cue("b1", 4.0, 6.0, Some("Bob"), &["hey", "you", "there"]),
            run_cue("a3", 6.0, 7.0, Some("Ada"), &["back"]),
        ];
        let runs = speaker_runs(&cues);
        assert_eq!(
            runs,
            vec![
                SpeakerRun {
                    speaker: Some("Ada".to_string()),
                    cue_range: 0..2,
                    start_sec: 0.0,
                    end_sec: 4.0,
                    word_count: 3,
                },
                SpeakerRun {
                    speaker: Some("Bob".to_string()),
                    cue_range: 2..3,
                    start_sec: 4.0,
                    end_sec: 6.0,
                    word_count: 3,
                },
                SpeakerRun {
                    speaker: Some("Ada".to_string()),
                    cue_range: 3..4,
                    start_sec: 6.0,
                    end_sec: 7.0,
                    word_count: 1,
                },
            ]
        );
        assert_eq!(runs[0].cue_count(), 2);
        assert_eq!(runs[0].duration_sec(), 4.0);
        assert!(runs[0].contains_cue(0));
        assert!(runs[0].contains_cue(1));
        assert!(!runs[0].contains_cue(2));
    }

    #[test]
    fn speaker_runs_group_none_empty_and_blank_speakers_together() {
        let cues = vec![
            run_cue("n1", 0.0, 1.0, None, &["x"]),
            run_cue("n2", 1.0, 2.0, Some(""), &["y", "z"]),
            run_cue("n3", 2.0, 3.0, Some("   "), &["w"]),
            run_cue("n4", 3.0, 4.0, Some("\n\r"), &[]),
            run_cue("a1", 4.0, 5.0, Some("Ada"), &["a"]),
        ];
        let runs = speaker_runs(&cues);
        assert_eq!(runs.len(), 2);
        // All anonymous spellings sanitize to None and form one run.
        assert_eq!(runs[0].speaker, None);
        assert_eq!(runs[0].cue_range, 0..4);
        assert_eq!((runs[0].start_sec, runs[0].end_sec), (0.0, 4.0));
        assert_eq!(runs[0].word_count, 1 + 2 + 1 + 0);
        assert_eq!(runs[1].speaker, Some("Ada".to_string()));
        assert_eq!(runs[1].cue_range, 4..5);
    }

    #[test]
    fn speaker_runs_empty_and_single_cue() {
        assert_eq!(speaker_runs(&[]), Vec::<SpeakerRun>::new());

        let runs = speaker_runs(&[run_cue("only", 1.5, 2.5, Some("Ada"), &["only"])]);
        assert_eq!(
            runs,
            vec![SpeakerRun {
                speaker: Some("Ada".to_string()),
                cue_range: 0..1,
                start_sec: 1.5,
                end_sec: 2.5,
                word_count: 1,
            }]
        );
    }

    #[test]
    fn speaker_runs_word_count_from_words_synthetic_and_text_fallback() {
        // Words present: the words vec length wins over the text tokens.
        let real = TranscriptCueView::new(
            "real",
            0.0,
            1.0,
            "one two three four",
            Some("Ada".to_string()),
            vec![view_word("one", 0.0, 0.5), view_word("two", 0.5, 1.0)],
        );
        // No model words: from_model synthesizes 3 words from the text.
        let synthetic = TranscriptCueView::from_model(&model_subtitle(
            "synthetic",
            1.0,
            2.0,
            "three tokens here",
            Some("Ada"),
            None,
        ));
        assert!(!synthetic.has_word_timing);
        assert_eq!(synthetic.words.len(), 3);
        // No words vec at all: fall back to the text's token count.
        let fallback = TranscriptCueView::new(
            "fallback",
            2.0,
            3.0,
            "four token text here",
            Some(" Ada ".to_string()),
            vec![],
        );
        // Blank text, no words: contributes 0.
        let blank = TranscriptCueView::new(
            "blank",
            3.0,
            4.0,
            "   ",
            Some("Ada".to_string()),
            vec![],
        );

        let runs = speaker_runs(&[real, synthetic, fallback, blank]);
        assert_eq!(runs.len(), 1, "all four sanitize to speaker Ada");
        assert_eq!(runs[0].cue_range, 0..4);
        assert_eq!(runs[0].word_count, 2 + 3 + 4 + 0);
    }

    #[test]
    fn speaker_runs_preserves_slice_order_without_sorting() {
        // Stored out of time order on purpose: runs follow slice order.
        let cues = vec![
            run_cue("late-bob", 10.0, 11.0, Some("Bob"), &["later"]),
            run_cue("early-ada", 0.0, 1.0, Some("Ada"), &["earlier"]),
            run_cue("ada-again", 1.0, 2.0, Some("Ada"), &["again"]),
        ];
        let runs = speaker_runs(&cues);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].speaker, Some("Bob".to_string()));
        assert_eq!(runs[0].cue_range, 0..1);
        assert_eq!((runs[0].start_sec, runs[0].end_sec), (10.0, 11.0));
        assert_eq!(runs[1].speaker, Some("Ada".to_string()));
        assert_eq!(runs[1].cue_range, 1..3);
    }

    #[test]
    fn speaker_runs_speaker_comparison_is_case_sensitive_after_sanitizing() {
        let cues = vec![
            run_cue("a1", 0.0, 1.0, Some("Ada"), &["x"]),
            run_cue("a2", 1.0, 2.0, Some("ada"), &["y"]),
            run_cue("a3", 2.0, 3.0, Some(" Ada\n"), &["z"]),
        ];
        let runs = speaker_runs(&cues);
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0].speaker, Some("Ada".to_string()));
        assert_eq!(runs[1].speaker, Some("ada".to_string()));
        assert_eq!(runs[2].speaker, Some("Ada".to_string()));
    }

    #[test]
    fn speaker_runs_sanitizes_span_times() {
        let cues = vec![
            run_cue("bad-start", -5.0, 1.0, Some("Ada"), &["x"]),
            run_cue("bad-end", 1.0, f64::NAN, Some("Ada"), &["y"]),
        ];
        let runs = speaker_runs(&cues);
        assert_eq!(runs.len(), 1);
        // sanitize_sec: negative start -> 0.0; NaN end -> 0.0, so the
        // run end is the maximum sanitized end (1.0 from the first cue).
        assert_eq!(runs[0].start_sec, 0.0);
        assert_eq!(runs[0].end_sec, 1.0);
    }

    // -- T1929: speaker labels -------------------------------------------------

    #[test]
    fn segment_speaker_label_none_blank_and_present() {
        // None and every blank spelling fall back to the const.
        assert_eq!(
            segment_speaker_label(&segment(0.0, 1.0, "hi", None)),
            FALLBACK_SPEAKER_LABEL
        );
        for blank in ["", "   ", "\n\r", " \t "] {
            assert_eq!(
                segment_speaker_label(&segment(0.0, 1.0, "hi", Some(blank))),
                FALLBACK_SPEAKER_LABEL,
                "speaker={blank:?}"
            );
        }
        // Present: sanitized via sanitized_speaker_name (trimmed, newline
        // flattened), and speaker-only — the segment text is not included.
        assert_eq!(
            segment_speaker_label(&segment(0.0, 1.0, "hi there", Some(" Ada\nLovelace "))),
            "Ada Lovelace"
        );
    }

    #[test]
    fn cue_speaker_label_none_blank_and_present() {
        assert_eq!(
            cue_speaker_label(&run_cue("n", 0.0, 1.0, None, &["hi"])),
            FALLBACK_SPEAKER_LABEL
        );
        for blank in ["", "   ", "\n\r"] {
            assert_eq!(
                cue_speaker_label(&run_cue("b", 0.0, 1.0, Some(blank), &["hi"])),
                FALLBACK_SPEAKER_LABEL,
                "speaker={blank:?}"
            );
        }
        // Present: trimmed, casing preserved, cue text not included.
        assert_eq!(
            cue_speaker_label(&run_cue("a", 0.0, 1.0, Some(" Ada "), &["hi", "there"])),
            "Ada"
        );
    }

    #[test]
    fn cue_speaker_if_present_none_blank_and_padded() {
        // None and every blank spelling yield None (no fallback label).
        assert_eq!(
            cue_speaker_if_present(&run_cue("n", 0.0, 1.0, None, &["hi"])),
            None
        );
        for blank in ["", "   ", "\n\r", " \t "] {
            assert_eq!(
                cue_speaker_if_present(&run_cue("b", 0.0, 1.0, Some(blank), &["hi"])),
                None,
                "speaker={blank:?}"
            );
        }
        // Padded: outer whitespace trimmed, casing preserved.
        assert_eq!(
            cue_speaker_if_present(&run_cue("a", 0.0, 1.0, Some(" Ada "), &["hi"])),
            Some("Ada")
        );
        assert_eq!(
            cue_speaker_if_present(&run_cue("a", 0.0, 1.0, Some("Ada"), &["hi"])),
            Some("Ada")
        );
        // Raw-trim only: interior newlines are NOT flattened, unlike
        // cue_speaker_label's sanitized "Ada Lovelace".
        assert_eq!(
            cue_speaker_if_present(&run_cue("a", 0.0, 1.0, Some("Ada\nLovelace"), &["hi"])),
            Some("Ada\nLovelace")
        );
    }

    #[test]
    fn run_index_for_cue_boundaries_and_out_of_bounds() {
        let cues = vec![
            run_cue("a1", 0.0, 1.0, Some("Ada"), &["x"]),
            run_cue("a2", 1.0, 2.0, Some("Ada"), &["y"]),
            run_cue("b1", 2.0, 3.0, Some("Bob"), &["z"]),
            run_cue("a3", 3.0, 4.0, Some("Ada"), &["w"]),
        ];
        let runs = speaker_runs(&cues);
        assert_eq!(run_index_for_cue(&runs, 0), Some(0));
        assert_eq!(run_index_for_cue(&runs, 1), Some(0));
        assert_eq!(run_index_for_cue(&runs, 2), Some(1));
        assert_eq!(run_index_for_cue(&runs, 3), Some(2));
        // First index past the last cue, and far out of bounds.
        assert_eq!(run_index_for_cue(&runs, 4), None);
        assert_eq!(run_index_for_cue(&runs, 99), None);
        assert_eq!(run_index_for_cue(&[], 0), None);

        // Hand-built gappy ranges: indices in the gap resolve to None.
        let gappy = vec![
            SpeakerRun {
                speaker: None,
                cue_range: 0..2,
                start_sec: 0.0,
                end_sec: 1.0,
                word_count: 0,
            },
            SpeakerRun {
                speaker: None,
                cue_range: 5..6,
                start_sec: 2.0,
                end_sec: 3.0,
                word_count: 0,
            },
        ];
        assert_eq!(run_index_for_cue(&gappy, 1), Some(0));
        assert_eq!(run_index_for_cue(&gappy, 2), None);
        assert_eq!(run_index_for_cue(&gappy, 4), None);
        assert_eq!(run_index_for_cue(&gappy, 5), Some(1));
        assert_eq!(run_index_for_cue(&gappy, 6), None);
    }

    #[test]
    fn panel_state_runs_delegates_and_ignores_search() {
        assert!(TranscriptPanelState::default().runs().is_empty());

        let mut state = TranscriptPanelState::new(vec![
            run_cue("a1", 0.0, 1.0, Some("Ada"), &["one"]),
            run_cue("a2", 1.0, 2.0, Some("Ada"), &["two", "three"]),
            run_cue("n1", 2.0, 3.0, None, &["four"]),
        ]);
        let runs = state.runs();
        assert_eq!(runs, speaker_runs(&state.cues));
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].cue_range, 0..2);
        assert_eq!(runs[0].word_count, 3);
        assert_eq!(runs[1].speaker, None);
        assert_eq!(runs[1].cue_range, 2..3);
        assert_eq!(runs[1].word_count, 1);

        // Like export, grouping covers all cues regardless of search.
        state.set_search_text("nomatch");
        assert_eq!(state.matching_cue_count(), 0);
        assert_eq!(state.runs(), runs);
    }

    // -- T2064: cue speaker counts / dominant speaker ------------------------

    #[test]
    fn cue_speaker_counts_empty_and_single_cue() {
        assert_eq!(cue_speaker_counts(&[]), Vec::<(String, usize)>::new());
        assert_eq!(dominant_speaker(&[]), None);

        let cues = vec![run_cue("a1", 0.0, 1.0, Some("Ada"), &["x"])];
        assert_eq!(
            cue_speaker_counts(&cues),
            vec![("Ada".to_string(), 1)]
        );
        assert_eq!(dominant_speaker(&cues), Some("Ada".to_string()));
    }

    #[test]
    fn cue_speaker_counts_group_sanitize_fallback_order_and_tie_break() {
        // The fallback group has 3 cues (n1 + n2 + n3), so
        // count-descending puts it ahead of 1-count Carol even though
        // "Carol" < "Speaker". Ada and Bob tie at 2: name ascending
        // puts Ada first, although Bob appears first in the slice.
        let cues = vec![
            run_cue("b1", 0.0, 1.0, Some("Bob"), &["x"]),
            run_cue("a1", 1.0, 2.0, Some("Ada"), &["x"]),
            run_cue("n1", 2.0, 3.0, None, &["x"]),
            run_cue("b2", 3.0, 4.0, Some(" Bob "), &["x"]),
            // " Ada " sanitizes to "Ada" and merges with a1.
            run_cue("a2", 4.0, 5.0, Some(" Ada "), &["x"]),
            // Blank speakers join the None group under the fallback.
            run_cue("n2", 5.0, 6.0, Some("   "), &["x"]),
            run_cue("n3", 6.0, 7.0, Some("\n\r"), &["x"]),
            // Blank text still counts: every cue in the slice counts.
            run_cue("c1", 7.0, 8.0, Some("Carol"), &[]),
        ];
        let counts = cue_speaker_counts(&cues);
        assert_eq!(
            counts,
            vec![
                (FALLBACK_SPEAKER_LABEL.to_string(), 3),
                ("Ada".to_string(), 2),
                ("Bob".to_string(), 2),
                ("Carol".to_string(), 1),
            ]
        );
        assert_eq!(
            counts.iter().map(|(_, count)| *count).sum::<usize>(),
            cues.len()
        );
        assert_eq!(
            dominant_speaker(&cues),
            Some(FALLBACK_SPEAKER_LABEL.to_string())
        );
        // Reordered input (no anonymous group) gives the same order:
        // counts are order-independent, tie-break is by name.
        let reordered = vec![
            run_cue("b2", 3.0, 4.0, Some("Bob"), &["x"]),
            run_cue("b1", 0.0, 1.0, Some("Bob"), &["x"]),
            run_cue("a2", 4.0, 5.0, Some("Ada"), &["x"]),
            run_cue("a1", 1.0, 2.0, Some("Ada"), &["x"]),
        ];
        assert_eq!(
            cue_speaker_counts(&reordered),
            vec![("Ada".to_string(), 2), ("Bob".to_string(), 2)]
        );
        assert_eq!(dominant_speaker(&reordered), Some("Ada".to_string()));
    }

    #[test]
    fn cue_speaker_counts_case_sensitive_and_newline_flattening() {
        // Casing is preserved by the sanitizer, so "Ada" != "ada";
        // on a 1-1 tie, name ascending puts "Ada" first (byte order).
        let cues = vec![
            run_cue("lower", 0.0, 1.0, Some("ada"), &["x"]),
            run_cue("upper", 1.0, 2.0, Some("Ada"), &["x"]),
        ];
        assert_eq!(
            cue_speaker_counts(&cues),
            vec![("Ada".to_string(), 1), ("ada".to_string(), 1)]
        );
        assert_eq!(dominant_speaker(&cues), Some("Ada".to_string()));

        // `\r`/`\n` flatten to spaces: both spellings sanitize to the
        // same speaker and group together.
        let cues = vec![
            run_cue("nl", 0.0, 1.0, Some("Ada\nLovelace"), &["x"]),
            run_cue("sp", 1.0, 2.0, Some(" Ada Lovelace "), &["x"]),
            run_cue("cr", 2.0, 3.0, Some("Ada\rLovelace"), &["x"]),
        ];
        assert_eq!(
            cue_speaker_counts(&cues),
            vec![("Ada Lovelace".to_string(), 3)]
        );
        assert_eq!(dominant_speaker(&cues), Some("Ada Lovelace".to_string()));
    }

    // -- T2108: cues for a speaker -------------------------------------------

    #[test]
    fn cue_indices_for_speaker_sanitized_exact_equality_preserving_case() {
        let cues = vec![
            run_cue("a1", 0.0, 1.0, Some("Ada"), &["x"]),
            run_cue("b1", 1.0, 2.0, Some("Bob"), &["x"]),
            run_cue("a2", 2.0, 3.0, Some(" Ada "), &["x"]),
            run_cue("lower", 3.0, 4.0, Some("ada"), &["x"]),
            run_cue("al1", 4.0, 5.0, Some("Ada\nLovelace"), &["x"]),
            run_cue("n1", 5.0, 6.0, None, &["x"]),
            run_cue("al2", 6.0, 7.0, Some(" Ada Lovelace "), &["x"]),
            run_cue("a3", 7.0, 8.0, Some("Ada"), &["x"]),
        ];
        // Sanitized on both sides (" Ada " cue, padded query), exact
        // equality in slice order: "ada" (case) and the "Ada Lovelace"
        // cues (more than the name) stay out.
        assert_eq!(cue_indices_for_speaker(&cues, "Ada"), vec![0, 2, 7]);
        assert_eq!(cue_indices_for_speaker(&cues, " Ada "), vec![0, 2, 7]);
        // Case is preserved by the sanitizer, so only the lower-case
        // cue matches a lower-case query.
        assert_eq!(cue_indices_for_speaker(&cues, " ada "), vec![3]);
        // `\r`/`\n` flatten to spaces on both sides, so every spelling
        // of the two-word name lands on the same cues.
        assert_eq!(cue_indices_for_speaker(&cues, "Ada Lovelace"), vec![4, 6]);
        assert_eq!(cue_indices_for_speaker(&cues, " Ada\nLovelace "), vec![4, 6]);
        assert_eq!(cue_indices_for_speaker(&cues, "Ada\rLovelace"), vec![4, 6]);
        // Equality, not substring; unknown speakers match nothing.
        assert!(cue_indices_for_speaker(&cues, "Ad").is_empty());
        assert!(cue_indices_for_speaker(&cues, "Zed").is_empty());
        assert!(cue_indices_for_speaker(&[], "Ada").is_empty());
    }

    #[test]
    fn cue_indices_for_speaker_blank_query_matches_only_anonymous_cues() {
        let cues = vec![
            run_cue("a1", 0.0, 1.0, Some("Ada"), &["x"]),
            run_cue("n1", 1.0, 2.0, None, &["x"]),
            run_cue("blank", 2.0, 3.0, Some("   "), &["x"]),
            run_cue("nl", 3.0, 4.0, Some("\n\r"), &["x"]),
            run_cue("b1", 4.0, 5.0, Some("Bob"), &["x"]),
            run_cue("empty", 5.0, 6.0, Some(""), &["x"]),
        ];
        // Blank query sanitizes to None and matches exactly the cues
        // whose sanitized speaker is None — not every cue (unlike the
        // cue_speaker_matches / speaker:-prefix "no restriction" rule).
        for blank in ["", "   ", "\n", " \t\r\n "] {
            assert_eq!(
                cue_indices_for_speaker(&cues, blank),
                vec![1, 2, 3, 5],
                "blank query {blank:?}"
            );
        }
        // Conversely, a named query never sweeps in the anonymous cues.
        assert_eq!(cue_indices_for_speaker(&cues, "Ada"), vec![0]);
        assert!(cue_indices_for_speaker(&[], "").is_empty());
    }

    #[test]
    fn cues_for_speaker_delegates_to_indices_in_slice_order() {
        let cues = vec![
            run_cue("a1", 0.0, 1.0, Some("Ada"), &["x"]),
            run_cue("b1", 1.0, 2.0, Some("Bob"), &["x"]),
            run_cue("a2", 2.0, 3.0, Some(" Ada "), &["x"]),
            run_cue("n1", 3.0, 4.0, None, &["x"]),
            run_cue("blank", 4.0, 5.0, Some("  "), &["x"]),
            run_cue("a3", 5.0, 6.0, Some("Ada"), &["x"]),
        ];
        let got = cues_for_speaker(&cues, "Ada");
        assert_eq!(got, vec![&cues[0], &cues[2], &cues[5]]);
        assert_eq!(
            got.iter().map(|cue| cue.id.as_str()).collect::<Vec<_>>(),
            vec!["a1", "a2", "a3"]
        );
        // Same cues the index helper names, in the same order.
        let indices = cue_indices_for_speaker(&cues, "Ada");
        assert_eq!(
            got,
            indices.iter().map(|&index| &cues[index]).collect::<Vec<_>>()
        );
        // Blank query: only the anonymous cues (see cue_indices_for_speaker).
        assert_eq!(cues_for_speaker(&cues, "  "), vec![&cues[3], &cues[4]]);
        assert!(cues_for_speaker(&cues, "Zed").is_empty());
        assert!(cues_for_speaker(&[], "Ada").is_empty());
        assert!(cues_for_speaker(&[], "").is_empty());
    }

    // -- T1134: multi-clip search (T1119 design, Option A) ------------------

    fn mc_clip(
        id: &str,
        media_id: &str,
        start_time: f64,
        duration: f64,
        in_point: f64,
        out_point: f64,
    ) -> model::Clip {
        let mut clip: model::Clip = serde_json::from_str(
            r#"{"id":"x","mediaId":"m","trackId":"t1","startTime":0,"duration":0,"inPoint":0,"outPoint":0,"transform":{"position":{"x":0.5,"y":0.5},"scale":{"x":1,"y":1},"rotation":0,"anchor":{"x":0.5,"y":0.5},"opacity":1}}"#,
        )
        .expect("minimal clip JSON must parse");
        clip.id = id.to_string();
        clip.media_id = media_id.to_string();
        clip.start_time = start_time;
        clip.duration = duration;
        clip.in_point = in_point;
        clip.out_point = out_point;
        clip
    }

    fn mc_cue(
        id: &str,
        start_sec: f64,
        end_sec: f64,
        speaker: Option<&str>,
        words: &[(&str, f64, f64)],
    ) -> TranscriptCueView {
        TranscriptCueView::new(
            id,
            start_sec,
            end_sec,
            words
                .iter()
                .map(|(text, _, _)| *text)
                .collect::<Vec<_>>()
                .join(" "),
            speaker.map(str::to_string),
            words
                .iter()
                .map(|(text, start, end)| view_word(text, *start, *end))
                .collect(),
        )
    }

    /// clip1 (m1) spans timeline 0..4 in 10..20; clip2 (m2) and a
    /// second m1 placement (clip3) overlap on 4..8; cue c3 sits over
    /// a gap at 10..12 with no clip under it.
    fn mc_fixture() -> (
        Vec<TranscriptCueView>,
        Vec<model::Clip>,
        std::collections::HashMap<String, String>,
    ) {
        let cues = vec![
            mc_cue("c1", 0.0, 2.0, Some("Ada"), &[("hello", 0.0, 1.0), ("world", 1.0, 2.0)]),
            mc_cue("c2", 3.0, 5.0, Some("Bob"), &[("honey", 3.0, 4.0), ("pot", 4.0, 5.0)]),
            mc_cue("c3", 10.0, 12.0, None, &[("gap", 10.0, 11.0), ("words", 11.0, 12.0)]),
        ];
        let clips = vec![
            mc_clip("clip1", "m1", 0.0, 4.0, 10.0, 20.0),
            mc_clip("clip2", "m2", 4.0, 4.0, 0.0, 8.0),
            mc_clip("clip3", "m1", 4.0, 4.0, 100.0, 108.0),
        ];
        let media_names = std::collections::HashMap::from([
            ("m1".to_string(), "A.mov".to_string()),
            ("m2".to_string(), "B.mov".to_string()),
        ]);
        (cues, clips, media_names)
    }

    fn mc_opts<'a>(scope: MultiClipScope<'a>, limit: usize) -> MultiClipSearchOptions<'a> {
        MultiClipSearchOptions {
            scope,
            context_words: 4,
            limit,
        }
    }

    #[test]
    fn multi_clip_index_attributes_overlaps_multiplicity_and_gaps() {
        let (cues, clips, media_names) = mc_fixture();
        let index = build_multi_clip_index(&cues, &clips, &media_names);

        // c1 is wholly under clip1: one template, source 10..15.
        assert_eq!(index.hits_by_cue.len(), 3);
        assert_eq!(index.hits_by_cue[0].len(), 1);
        let first = &index.hits_by_cue[0][0];
        assert_eq!(first.media_id.as_deref(), Some("m1"));
        assert_eq!(first.media_name.as_deref(), Some("A.mov"));
        assert_eq!(first.clip_id.as_deref(), Some("clip1"));
        assert_eq!(first.cue_index, 0);
        assert_eq!(first.cue_id, "c1");
        assert_eq!(first.word_range, 0..2);
        assert_eq!(first.timeline_start_sec, Some(0.0));
        assert_eq!(first.timeline_end_sec, Some(2.0));
        assert_eq!(first.source_start_sec, Some(10.0));
        assert_eq!(first.source_end_sec, Some(15.0));
        assert_eq!(first.speaker.as_deref(), Some("Ada"));
        assert_eq!(first.score, 0);
        assert_eq!(first.seek_target(), Some(0.0));

        // c2 straddles the cut at t=4 and sits under three
        // placements: one row per (cue, clip) overlap, in clip order.
        let c2 = &index.hits_by_cue[1];
        assert_eq!(c2.len(), 3);
        assert_eq!(
            c2.iter().map(|hit| hit.clip_id.as_deref()).collect::<Vec<_>>(),
            vec![Some("clip1"), Some("clip2"), Some("clip3")]
        );
        assert_eq!(
            c2.iter().map(|hit| hit.media_id.as_deref()).collect::<Vec<_>>(),
            vec![Some("m1"), Some("m2"), Some("m1")]
        );
        assert_eq!(
            c2.iter()
                .map(|hit| (hit.timeline_start_sec, hit.timeline_end_sec))
                .collect::<Vec<_>>(),
            vec![(Some(3.0), Some(4.0)), (Some(4.0), Some(5.0)), (Some(4.0), Some(5.0))]
        );
        assert_eq!(
            c2.iter()
                .map(|hit| (hit.source_start_sec, hit.source_end_sec))
                .collect::<Vec<_>>(),
            vec![
                (Some(17.5), Some(20.0)),
                (Some(0.0), Some(2.0)),
                (Some(100.0), Some(102.0)),
            ]
        );

        // c3 overlaps no clip: kept, unattributed, never dropped.
        assert_eq!(index.hits_by_cue[2].len(), 1);
        let gap = &index.hits_by_cue[2][0];
        assert_eq!(gap.media_id, None);
        assert_eq!(gap.media_name, None);
        assert_eq!(gap.clip_id, None);
        assert_eq!(gap.source_start_sec, None);
        assert_eq!(gap.source_end_sec, None);
        assert_eq!(gap.timeline_start_sec, Some(10.0));
        assert_eq!(gap.timeline_end_sec, Some(12.0));

        // Coalesced cue ranges per media (c2 counts once for m1 even
        // though it overlaps two m1 placements).
        assert_eq!(index.by_media.len(), 2);
        assert_eq!(index.by_media.get("m1"), Some(&vec![0..2]));
        assert_eq!(index.by_media.get("m2"), Some(&vec![1..2]));
    }

    #[test]
    fn multi_clip_search_expands_phrase_per_clip_with_clamped_word_bounds() {
        let (cues, clips, media_names) = mc_fixture();
        let index = build_multi_clip_index(&cues, &clips, &media_names);
        let all = MultiClipSearchOptions::default();

        // A phrase straddling the cut at t=4 keeps one row per side,
        // word bounds clamped per overlap.
        let hits = search_multi_clip(&cues, &index, "honey pot", &all);
        assert_eq!(hits.len(), 3);
        assert_eq!(
            hits.iter().map(|hit| hit.clip_id.as_deref()).collect::<Vec<_>>(),
            vec![Some("clip1"), Some("clip2"), Some("clip3")]
        );
        assert!(hits.iter().all(|hit| hit.cue_index == 1 && hit.cue_id == "c2"));
        assert!(hits.iter().all(|hit| hit.word_range == (0..2)));
        assert!(hits.iter().all(|hit| hit.speaker.as_deref() == Some("Bob")));
        assert_eq!(
            hits.iter()
                .map(|hit| (hit.timeline_start_sec, hit.timeline_end_sec))
                .collect::<Vec<_>>(),
            vec![(Some(3.0), Some(4.0)), (Some(4.0), Some(5.0)), (Some(4.0), Some(5.0))]
        );
        assert_eq!(
            hits.iter()
                .map(|hit| (hit.source_start_sec, hit.source_end_sec))
                .collect::<Vec<_>>(),
            vec![
                (Some(17.5), Some(20.0)),
                (Some(0.0), Some(2.0)),
                (Some(100.0), Some(102.0)),
            ]
        );

        // "honey" lies wholly left of the cut: only clip1's row
        // survives (the 4..5 rows touch it at a boundary point).
        let hits = search_multi_clip(&cues, &index, "honey", &all);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].clip_id.as_deref(), Some("clip1"));
        assert_eq!(hits[0].word_range, 0..1);
        assert_eq!(hits[0].timeline_start_sec, Some(3.0));
        assert_eq!(hits[0].source_start_sec, Some(17.5));
        assert_eq!(hits[0].source_end_sec, Some(20.0));

        // Single-word hit uses that word's own times, not the cue's.
        let hits = index.search(&cues, "hello", &all);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].media_name.as_deref(), Some("A.mov"));
        assert_eq!(hits[0].timeline_start_sec, Some(0.0));
        assert_eq!(hits[0].timeline_end_sec, Some(1.0));
        assert_eq!(hits[0].source_start_sec, Some(10.0));
        assert_eq!(hits[0].source_end_sec, Some(12.5));
        assert_eq!(hits[0].seek_target(), Some(0.0));

        // Unattributed programme hits are kept under All.
        let hits = search_multi_clip(&cues, &index, "gap", &all);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].media_id, None);
        assert_eq!(hits[0].clip_id, None);
        assert_eq!(hits[0].source_start_sec, None);
        assert_eq!(hits[0].timeline_start_sec, Some(10.0));
        assert_eq!(hits[0].timeline_end_sec, Some(11.0));
        assert_eq!(hits[0].seek_target(), Some(10.0));
    }

    #[test]
    fn multi_clip_source_mapping_reversed_negative_speed_and_keyframed() {
        let cues = vec![
            mc_cue("r1", 0.0, 4.0, None, &[("reversed", 0.0, 2.0), ("words", 2.0, 4.0)]),
            mc_cue("r2", 4.0, 8.0, None, &[("negative", 4.0, 6.0), ("speed", 6.0, 8.0)]),
            mc_cue("k1", 8.0, 12.0, None, &[("keyframed", 8.0, 10.0), ("clip", 10.0, 12.0)]),
        ];
        let mut keyframed = mc_clip("clipK", "m2", 8.0, 4.0, 0.0, 12.0);
        keyframed.speed_keyframes = Some(vec![model::SpeedKeyframe {
            id: "sk1".to_string(),
            time: 0.0,
            speed: 2.0,
            easing: "linear".to_string(),
            extra: Map::new(),
        }]);
        let mut reversed = mc_clip("clipR", "m1", 0.0, 4.0, 10.0, 20.0);
        reversed.reversed = Some(true);
        let mut negative = mc_clip("clipS", "m1", 4.0, 4.0, 0.0, 8.0);
        negative.speed = Some(-1.0);
        let clips = vec![reversed, negative, keyframed];
        let index = build_multi_clip_index(&cues, &clips, &std::collections::HashMap::new());
        let all = MultiClipSearchOptions::default();

        // Reversed: source bounds descend (20 -> 15 for t=0..2).
        let hits = search_multi_clip(&cues, &index, "reversed", &all);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].source_start_sec, Some(20.0));
        assert_eq!(hits[0].source_end_sec, Some(15.0));

        // Negative speed without the reversed flag maps backwards too.
        let hits = search_multi_clip(&cues, &index, "negative", &all);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].source_start_sec, Some(8.0));
        assert_eq!(hits[0].source_end_sec, Some(4.0));

        // Speed-keyframed: timeline attribution kept, source skipped
        // rather than presented as an exact linear derivation.
        let hits = search_multi_clip(&cues, &index, "keyframed", &all);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].media_id.as_deref(), Some("m2"));
        assert_eq!(hits[0].clip_id.as_deref(), Some("clipK"));
        assert_eq!(hits[0].timeline_start_sec, Some(8.0));
        assert_eq!(hits[0].timeline_end_sec, Some(10.0));
        assert_eq!(hits[0].source_start_sec, None);
        assert_eq!(hits[0].source_end_sec, None);
    }

    #[test]
    fn multi_clip_search_scopes_and_limit() {
        let (cues, clips, media_names) = mc_fixture();
        let index = build_multi_clip_index(&cues, &clips, &media_names);

        let defaults = MultiClipSearchOptions::default();
        assert_eq!(defaults.scope, MultiClipScope::All);
        assert_eq!(defaults.context_words, 4);
        assert_eq!(defaults.limit, 200);

        let hits = search_multi_clip(
            &cues,
            &index,
            "honey pot",
            &mc_opts(MultiClipScope::Media("m1"), 200),
        );
        assert_eq!(
            hits.iter().map(|hit| hit.clip_id.as_deref()).collect::<Vec<_>>(),
            vec![Some("clip1"), Some("clip3")]
        );
        let hits = search_multi_clip(
            &cues,
            &index,
            "honey pot",
            &mc_opts(MultiClipScope::Media("m2"), 200),
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].clip_id.as_deref(), Some("clip2"));
        assert!(search_multi_clip(
            &cues,
            &index,
            "honey pot",
            &mc_opts(MultiClipScope::Media("nope"), 200),
        )
        .is_empty());

        let hits = search_multi_clip(
            &cues,
            &index,
            "honey pot",
            &mc_opts(MultiClipScope::Clip("clip2"), 200),
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].media_id.as_deref(), Some("m2"));

        // PlacedOnly drops the gap hit; All keeps it.
        assert_eq!(
            search_multi_clip(&cues, &index, "honey pot", &mc_opts(MultiClipScope::PlacedOnly, 200))
                .len(),
            3
        );
        assert!(search_multi_clip(
            &cues,
            &index,
            "gap",
            &mc_opts(MultiClipScope::PlacedOnly, 200),
        )
        .is_empty());
        assert_eq!(
            search_multi_clip(&cues, &index, "gap", &mc_opts(MultiClipScope::All, 200)).len(),
            1
        );

        // Limit truncates in timeline/template order; 0 yields none.
        let hits = search_multi_clip(&cues, &index, "honey pot", &mc_opts(MultiClipScope::All, 1));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].clip_id.as_deref(), Some("clip1"));
        assert!(search_multi_clip(&cues, &index, "honey pot", &mc_opts(MultiClipScope::All, 0))
            .is_empty());
    }

    #[test]
    fn multi_clip_speaker_only_enumerates_and_prefix_filters() {
        let (cues, clips, media_names) = mc_fixture();
        let index = build_multi_clip_index(&cues, &clips, &media_names);
        let all = MultiClipSearchOptions::default();

        // Speaker-only: the speaker's cues listed as full-cue hits.
        let hits = search_multi_clip(&cues, &index, "speaker:Ada", &all);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].cue_index, 0);
        assert_eq!(hits[0].word_range, 0..2);
        assert_eq!(hits[0].speaker.as_deref(), Some("Ada"));
        assert_eq!(hits[0].media_id.as_deref(), Some("m1"));
        assert_eq!(hits[0].timeline_start_sec, Some(0.0));
        assert_eq!(hits[0].timeline_end_sec, Some(2.0));
        assert_eq!(hits[0].source_start_sec, Some(10.0));
        assert_eq!(hits[0].source_end_sec, Some(15.0));

        // Prefix + text: T982 prefilter applies before expansion.
        let hits = search_multi_clip(&cues, &index, "speaker:ada hello", &all);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].word_range, 0..1);
        assert!(search_multi_clip(&cues, &index, "speaker:Bob hello", &all).is_empty());
        assert!(search_multi_clip(&cues, &index, "speaker:Ada honey", &all).is_empty());

        // Bare prefix and empty queries match nothing (phrase rules).
        assert!(search_multi_clip(&cues, &index, "speaker:", &all).is_empty());
        assert!(search_multi_clip(&cues, &index, "", &all).is_empty());

        // A stale/empty index degrades to unattributed hits, never
        // to a misattribution.
        let hits = search_multi_clip(&cues, &MultiClipIndex::default(), "hello", &all);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].media_id, None);
        assert_eq!(hits[0].cue_id, "c1");
        assert_eq!(hits[0].timeline_start_sec, Some(0.0));
        assert_eq!(hits[0].source_start_sec, None);
    }

    #[test]
    fn multi_clip_index_without_clips_leaves_every_hit_unattributed() {
        let (cues, _, _) = mc_fixture();
        let index = build_multi_clip_index(&cues, &[], &std::collections::HashMap::new());
        assert!(index.by_media.is_empty());
        assert_eq!(index.hits_by_cue.len(), cues.len());
        assert!(index
            .hits_by_cue
            .iter()
            .all(|templates| templates.len() == 1 && templates[0].media_id.is_none()));
        let hits = search_multi_clip(
            &cues,
            &index,
            "hello",
            &MultiClipSearchOptions::default(),
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].clip_id, None);
        assert_eq!(hits[0].timeline_start_sec, Some(0.0));
        assert_eq!(hits[0].timeline_end_sec, Some(1.0));
    }

    #[test]
    fn transcript_index_from_project_searches_across_clips() {
        // Subtitles are deliberately out of order: the index sorts
        // cues by start, like the panel seeding it mirrors.
        let project: model::Project = serde_json::from_str(
            r#"{
              "id": "p1", "name": "Proj", "createdAt": 0, "modifiedAt": 0,
              "settings": {"width": 1920, "height": 1080, "frameRate": 30, "sampleRate": 48000, "channels": 2},
              "mediaLibrary": {"items": [
                {"id": "m1", "name": "A.mov", "type": "video"},
                {"id": "m2", "name": "B.mov", "type": "video"}
              ]},
              "timeline": {
                "tracks": [{"id": "t1", "type": "video", "name": "V1", "clips": [
                  {"id": "clip1", "mediaId": "m1", "trackId": "t1", "startTime": 0, "duration": 4, "inPoint": 10, "outPoint": 20, "transform": {"position": {"x": 0.5, "y": 0.5}, "scale": {"x": 1, "y": 1}, "rotation": 0, "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1}},
                  {"id": "clip2", "mediaId": "m2", "trackId": "t1", "startTime": 4, "duration": 4, "inPoint": 0, "outPoint": 8, "transform": {"position": {"x": 0.5, "y": 0.5}, "scale": {"x": 1, "y": 1}, "rotation": 0, "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1}}
                ]}],
                "subtitles": [
                  {"id": "c2", "text": "honey pot", "startTime": 3, "endTime": 5, "speaker": "Bob",
                   "words": [{"text": "honey", "startTime": 3, "endTime": 4}, {"text": "pot", "startTime": 4, "endTime": 5}]},
                  {"id": "c1", "text": "hello world", "startTime": 0, "endTime": 2, "speaker": "Ada",
                   "words": [{"text": "hello", "startTime": 0, "endTime": 1}, {"text": "world", "startTime": 1, "endTime": 2}]}
                ],
                "duration": 8, "markers": []
              }
            }"#,
        )
        .expect("minimal project JSON must parse");

        let index = TranscriptIndex::new(&project);
        assert_eq!(
            index.cues.iter().map(|cue| cue.id.as_str()).collect::<Vec<_>>(),
            vec!["c1", "c2"]
        );
        assert_eq!(index.multi_clip_index.by_media.get("m1"), Some(&vec![0..2]));
        assert_eq!(index.multi_clip_index.by_media.get("m2"), Some(&vec![1..2]));

        // Build once, query many: the same index serves every search.
        let hits = index.search("honey pot");
        assert_eq!(
            hits.iter().map(|hit| hit.media_id.as_deref()).collect::<Vec<_>>(),
            vec![Some("m1"), Some("m2")]
        );
        assert_eq!(
            hits.iter().map(|hit| hit.media_name.as_deref()).collect::<Vec<_>>(),
            vec![Some("A.mov"), Some("B.mov")]
        );
        assert_eq!(
            hits.iter()
                .map(|hit| (hit.source_start_sec, hit.source_end_sec))
                .collect::<Vec<_>>(),
            vec![(Some(17.5), Some(20.0)), (Some(0.0), Some(2.0))]
        );
        assert_eq!(index.search("hello"), search_project_transcripts(&project, "hello"));
        assert_eq!(index.search("hello").len(), 1);
        assert_eq!(index.search("hello")[0].source_start_sec, Some(10.0));
        assert_eq!(index.search("hello")[0].source_end_sec, Some(12.5));

        let hits = index.search_with_options(
            "pot",
            &mc_opts(MultiClipScope::Media("m2"), 200),
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].media_name.as_deref(), Some("B.mov"));
        assert_eq!(hits[0].source_start_sec, Some(0.0));
        assert_eq!(hits[0].source_end_sec, Some(2.0));
        assert!(search_project_transcripts_with_options(
            &project,
            "pot",
            &mc_opts(MultiClipScope::Clip("clip1"), 200),
        )
        .is_empty());
    }
}
