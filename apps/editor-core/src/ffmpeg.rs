//! Canonical ffmpeg-family program resolution and stderr-tail helper
//! (T844): the single home for two helpers previously duplicated across
//! the native shell with slightly different env chains.
//!
//! Program resolution consolidates four native variants:
//! `export.rs::ffmpeg_program` (`OPENREEL_FFMPEG` ->
//! `OPENREEL_FFMPEG_PATH` -> bare), `preview.rs::ffmpeg_path` (the same
//! plus `OPENEDITOR_FFMPEG_PATH`), `audio_out.rs::ffplay_program`
//! (`OPENREEL_FFPLAY` -> bare) and the ffprobe-first sub-chain of
//! `media_pool.rs::duration_probe_programs` (`OPENREEL_FFPROBE` ->
//! `OPENREEL_FFPROBE_PATH` -> ...). Existing callers are intentionally
//! untouched by this change; they migrate to these helpers separately
//! (see the integrator notes in the T844 report).
//!
//! [`stderr_tail`] is the canonical home for the whitespace-collapsing,
//! char-boundary-safe tail previously copied in `preview.rs` (line 613)
//! and `playback.rs` (line 371): same semantics, with the hard-coded
//! 1600-byte budget generalised to the `max_bytes` parameter.
//!
//! ONLY pure text/env-getter logic here: no process spawn, no I/O beyond
//! the caller's injected env getter ([`find_program_from_env`] wraps
//! `std::env::var`).

/// Which ffmpeg-family program to resolve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FfmpegKind {
    /// The encoder/player workhorse (`ffmpeg`).
    Ffmpeg,
    /// The probe tool (`ffprobe`).
    Ffprobe,
    /// The playback tool (`ffplay`).
    Ffplay,
}

/// Bare program name for `kind`, as found on `PATH` by the OS when no
/// env override applies: `"ffmpeg"` / `"ffprobe"` / `"ffplay"`.
pub fn program_name(kind: FfmpegKind) -> &'static str {
    match kind {
        FfmpegKind::Ffmpeg => "ffmpeg",
        FfmpegKind::Ffprobe => "ffprobe",
        FfmpegKind::Ffplay => "ffplay",
    }
}

/// Env vars consulted for `kind`, in precedence order. The `_PATH`
/// spellings are retained where an existing variant honoured them
/// (`OPENREEL_FFMPEG_PATH` in export/preview/media_pool,
/// `OPENREEL_FFPROBE_PATH` in media_pool); `OPENEDITOR_FFMPEG_PATH`
/// (preview's third tier) applies to ffmpeg only. `ffplay` never had a
/// legacy second variable (`audio_out` mirrors export minus it), so
/// none is invented for it here.
fn env_keys(kind: FfmpegKind) -> &'static [&'static str] {
    match kind {
        FfmpegKind::Ffmpeg => &[
            "OPENREEL_FFMPEG",
            "OPENREEL_FFMPEG_PATH",
            "OPENEDITOR_FFMPEG_PATH",
        ],
        FfmpegKind::Ffprobe => &["OPENREEL_FFPROBE", "OPENREEL_FFPROBE_PATH"],
        FfmpegKind::Ffplay => &["OPENREEL_FFPLAY"],
    }
}

/// Resolve the program to spawn for `kind` via `env_getter`.
///
/// Precedence (first set, non-blank value wins):
///
/// - `Ffmpeg`: `OPENREEL_FFMPEG`, then `OPENREEL_FFMPEG_PATH`, then
///   `OPENEDITOR_FFMPEG_PATH`, then bare `"ffmpeg"`.
/// - `Ffprobe`: `OPENREEL_FFPROBE`, then `OPENREEL_FFPROBE_PATH`, then
///   bare `"ffprobe"`.
/// - `Ffplay`: `OPENREEL_FFPLAY`, then bare `"ffplay"`.
///
/// A kind only ever consults its own variables: ffprobe never falls
/// back to an ffmpeg variable (media_pool's multi-program candidate
/// list, which tries ffmpeg programs after ffprobe ones, is a caller
/// policy built on top of this single-kind resolution, not part of
/// it). Values are trimmed; empty or whitespace-only values count as
/// unset and the next tier is tried. (Trimming matches
/// `preview::ffmpeg_path` / media_pool's candidate push; export and
/// audio_out returned their `OsString` values untrimmed -- a canonical
/// `String` API trims instead.) `env_getter` is injectable so tests
/// pin the precedence without mutating the process environment.
pub fn find_program<F: Fn(&str) -> Option<String>>(kind: FfmpegKind, env_getter: F) -> String {
    for key in env_keys(kind) {
        if let Some(value) = env_getter(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    program_name(kind).to_string()
}

/// Resolve the program to spawn for `kind` from the process
/// environment (`std::env::var`); see [`find_program`] for precedence.
/// A variable that is unset or not valid Unicode counts as unset
/// (unlike the `OsString` variants in export/audio_out, which could
/// pass non-Unicode values through).
pub fn find_program_from_env(kind: FfmpegKind) -> String {
    find_program(kind, |key| std::env::var(key).ok())
}

/// Last `max_bytes` bytes of `text`, whitespace-collapsed for one-line
/// errors: the canonical copy of `preview.rs::stderr_tail` (line 613,
/// post-T665 P5 fix) / `playback.rs::stderr_tail` (line 371).
///
/// Semantics, exactly as in those copies apart from the budget, which
/// was the hard-coded `1600` there: trim `text`, start
/// `text.len().saturating_sub(max_bytes)` bytes in, advance the start
/// past any multi-byte char it lands inside (so the result never
/// panics on a mid-char cut and -- unlike the pre-fix
/// `get(start..).unwrap_or(text)` fallback -- never silently returns
/// the whole text), take that tail, then collapse its whitespace runs
/// to single spaces. The result is therefore at most `max_bytes` long
/// (usually shorter, after the boundary advance and the collapse);
/// `max_bytes == 0` yields `""`, as do empty / whitespace-only inputs.
///
/// The preview/playback originals took `&[u8]` and lossy-decoded it
/// first; this canonical form takes `&str`, so callers decode:
/// `stderr_tail(&String::from_utf8_lossy(bytes), 1600)`.
pub fn stderr_tail(text: &str, max_bytes: usize) -> String {
    let text = text.trim();
    let mut start = text.len().saturating_sub(max_bytes);
    // `start` is a byte index: advance past any multi-byte char it lands
    // inside. (The previous `get(start..).unwrap_or(text)` fallback
    // silently returned the *entire* stderr in that case.)
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    let tail = &text[start..];
    tail.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fake env getter over fixed (key, value) pairs.
    fn getter<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    #[test]
    fn program_names_are_the_bare_names() {
        assert_eq!(program_name(FfmpegKind::Ffmpeg), "ffmpeg");
        assert_eq!(program_name(FfmpegKind::Ffprobe), "ffprobe");
        assert_eq!(program_name(FfmpegKind::Ffplay), "ffplay");
    }

    #[test]
    fn ffmpeg_precedence_primary_then_path_then_openeditor_then_bare() {
        // Primary OPENREEL_FFMPEG wins over both legacy spellings
        // (preview/export order).
        let env = getter(&[
            ("OPENREEL_FFMPEG", "/opt/ff-a"),
            ("OPENREEL_FFMPEG_PATH", "/opt/ff-b"),
            ("OPENEDITOR_FFMPEG_PATH", "/opt/ff-c"),
        ]);
        assert_eq!(find_program(FfmpegKind::Ffmpeg, env), "/opt/ff-a");

        // OPENREEL_FFMPEG_PATH (retained: export, preview and
        // media_pool all honour it) wins over OPENEDITOR_FFMPEG_PATH
        // (preview's third tier).
        let env = getter(&[
            ("OPENREEL_FFMPEG_PATH", "/opt/ff-b"),
            ("OPENEDITOR_FFMPEG_PATH", "/opt/ff-c"),
        ]);
        assert_eq!(find_program(FfmpegKind::Ffmpeg, env), "/opt/ff-b");

        let env = getter(&[("OPENEDITOR_FFMPEG_PATH", "/opt/ff-c")]);
        assert_eq!(find_program(FfmpegKind::Ffmpeg, env), "/opt/ff-c");

        let env = getter(&[]);
        assert_eq!(find_program(FfmpegKind::Ffmpeg, env), "ffmpeg");
    }

    #[test]
    fn ffprobe_precedence_and_no_cross_kind_fallback() {
        let env = getter(&[
            ("OPENREEL_FFPROBE", "/opt/fp-a"),
            ("OPENREEL_FFPROBE_PATH", "/opt/fp-b"),
        ]);
        assert_eq!(find_program(FfmpegKind::Ffprobe, env), "/opt/fp-a");

        let env = getter(&[("OPENREEL_FFPROBE_PATH", "/opt/fp-b")]);
        assert_eq!(find_program(FfmpegKind::Ffprobe, env), "/opt/fp-b");

        // Single-kind resolution: ffmpeg variables (which media_pool
        // tries as *separate candidate programs*) are not consulted.
        let env = getter(&[
            ("OPENREEL_FFMPEG", "/opt/ff-a"),
            ("OPENEDITOR_FFMPEG_PATH", "/opt/ff-c"),
        ]);
        assert_eq!(find_program(FfmpegKind::Ffprobe, env), "ffprobe");

        let env = getter(&[]);
        assert_eq!(find_program(FfmpegKind::Ffprobe, env), "ffprobe");
    }

    #[test]
    fn ffplay_precedence_and_no_cross_kind_fallback() {
        // audio_out semantics: OPENREEL_FFPLAY only, no legacy tier.
        let env = getter(&[("OPENREEL_FFPLAY", "/opt/fplay-a")]);
        assert_eq!(find_program(FfmpegKind::Ffplay, env), "/opt/fplay-a");

        // Neither the ffmpeg variables nor an invented
        // OPENREEL_FFPLAY_PATH spelling is consulted.
        let env = getter(&[
            ("OPENREEL_FFMPEG", "/opt/ff-a"),
            ("OPENEDITOR_FFMPEG_PATH", "/opt/ff-c"),
            ("OPENREEL_FFPLAY_PATH", "/opt/fplay-b"),
        ]);
        assert_eq!(find_program(FfmpegKind::Ffplay, env), "ffplay");

        let env = getter(&[]);
        assert_eq!(find_program(FfmpegKind::Ffplay, env), "ffplay");
    }

    #[test]
    fn blank_env_values_are_treated_as_unset() {
        // Empty and whitespace-only values fall through every tier.
        let env = getter(&[
            ("OPENREEL_FFMPEG", ""),
            ("OPENREEL_FFMPEG_PATH", "   "),
            ("OPENEDITOR_FFMPEG_PATH", "\t\n"),
        ]);
        assert_eq!(find_program(FfmpegKind::Ffmpeg, env), "ffmpeg");

        let env = getter(&[
            ("OPENREEL_FFPROBE", "  "),
            ("OPENREEL_FFPROBE_PATH", ""),
        ]);
        assert_eq!(find_program(FfmpegKind::Ffprobe, env), "ffprobe");

        let env = getter(&[("OPENREEL_FFPLAY", " \t ")]);
        assert_eq!(find_program(FfmpegKind::Ffplay, env), "ffplay");

        // A blank primary does not shadow a set legacy value.
        let env = getter(&[
            ("OPENREEL_FFMPEG", "   "),
            ("OPENREEL_FFMPEG_PATH", "/opt/ff-b"),
        ]);
        assert_eq!(find_program(FfmpegKind::Ffmpeg, env), "/opt/ff-b");
    }

    #[test]
    fn padded_env_values_are_trimmed() {
        // Preview/media_pool trimmed; inner spaces are preserved.
        let env = getter(&[("OPENREEL_FFMPEG", "  /opt/my ffmpeg  ")]);
        assert_eq!(find_program(FfmpegKind::Ffmpeg, env), "/opt/my ffmpeg");
    }

    #[test]
    fn find_program_from_env_always_returns_a_program() {
        // Delegates to std::env; whatever the CI environment holds,
        // the result is a usable non-blank program name/path.
        for kind in [FfmpegKind::Ffmpeg, FfmpegKind::Ffprobe, FfmpegKind::Ffplay] {
            let program = find_program_from_env(kind);
            assert!(!program.trim().is_empty(), "{kind:?} resolved blank");
        }
    }

    #[test]
    fn stderr_tail_under_limit_collapses_whitespace() {
        // Mirrors preview.rs's short-input cases, at its 1600 budget.
        assert_eq!(stderr_tail("  hello \n world  ", 1600), "hello world");
        assert_eq!(stderr_tail("  line one\n\tline   two  ", 1600), "line one line two");
        assert_eq!(stderr_tail("", 1600), "");
        assert_eq!(stderr_tail(" \n\t ", 1600), "");
        // Exact-limit and over-limit budgets are unchanged text-wise.
        assert_eq!(stderr_tail("abc", 3), "abc");
        assert_eq!(stderr_tail("abc", 100), "abc");
    }

    #[test]
    fn stderr_tail_over_limit_takes_ascii_tail() {
        assert_eq!(stderr_tail("abcdef", 3), "def");
        // Trim first, then tail, then collapse: a cut through leading
        // words leaves a clean collapsed remainder.
        assert_eq!(stderr_tail("xx yy\nzz end", 4), "end");
        // "one two three" (13 bytes) at budget 7 starts at byte 6:
        // the partial word "o" of "two" is kept, then collapsed.
        assert_eq!(stderr_tail("one two three", 7), "o three");
    }

    #[test]
    fn stderr_tail_mid_char_cut_advances_to_next_boundary() {
        // 'é' is 2 bytes; boundaries at 0, 2, 4, 6.
        let text = "ééé";
        // Budget 3: naive cut at byte 3 is inside the middle 'é';
        // advance to byte 4 (never panic, never whole text).
        assert_eq!(stderr_tail(text, 3), "é");
        assert_eq!(stderr_tail(text, 4), "éé");
        assert_eq!(stderr_tail(text, 5), "éé");
        assert_eq!(stderr_tail(text, 6), "ééé");

        // '😀' is 4 bytes; boundaries at 0, 4, 8, 12.
        let text = "😀😀😀";
        assert_eq!(stderr_tail(text, 5), "😀");
        assert_eq!(stderr_tail(text, 4), "😀");
        assert_eq!(stderr_tail(text, 12), "😀😀😀");
    }

    #[test]
    fn stderr_tail_preview_regression_case() {
        // The exact case pinned in preview.rs (line 2295): byte
        // length 2004 with a naive cut at 404 inside an 'é' at bytes
        // 403..405 must start at byte 405, not return the whole text.
        let mut text = String::from("a");
        for _ in 0..1000 {
            text.push('é');
        }
        text.push_str("zzz");
        assert_eq!(text.len(), 2004);
        let tail = stderr_tail(&text, 1600);
        assert!(tail.len() <= 1600, "tail len {}", tail.len());
        assert!(tail.starts_with('é'), "tail start: {:?}", &tail[..tail.len().min(8)]);
        assert_ne!(tail.len(), text.len(), "whole text must not be returned");
    }

    #[test]
    fn stderr_tail_zero_budget_is_empty() {
        assert_eq!(stderr_tail("anything", 0), "");
        assert_eq!(stderr_tail("", 0), "");
        assert_eq!(stderr_tail("éé", 0), "");
    }
}
