//! Canonical ffmpeg-family program resolution and stderr-tail helper
//! (T844): the single home for two helpers previously duplicated across
//! the native shell with slightly different env chains.
//!
//! Program resolution consolidates the native variants:
//! `export.rs::ffmpeg_program` (`OPENREEL_FFMPEG` ->
//! `OPENREEL_FFMPEG_PATH` -> bare), `preview.rs::ffmpeg_path` (the same
//! plus `OPENEDITOR_FFMPEG_PATH`), the `OPENREEL_FFPLAY` -> bare ffplay
//! chain and the ffprobe-first sub-chain of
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
//! [`FfmpegFailure`] / [`classify_ffmpeg_stderr`] (T961) are the pure
//! stderr classifier and §5.3 message templates of
//! `FFMPEG-ERROR-TAXONOMY` (§0, §4, §5.3, §6) -- the same kind of pure
//! text logic as the helpers above.
//!
//! [`ellipsize_middle`] / [`ellipsize_path`] (T1012) are the canonical
//! home of the middle-truncation display helper ported from
//! `export_dialog::ellipsize_middle` in the native shell, for reuse by
//! shells. The native copy stays until the integrator migrates its
//! callers -- avoids breakage in this change, same pattern as above.
//!
//! [`parse_filter_names`] / [`has_filter`] / [`missing_filters`]
//! (T1277) are the pure `ffmpeg -filters` output parsers for runtime
//! filter-availability checks (caption burn-in T1110, stabilization
//! T1266). [`probe_filter_names`] (T1334) is the spawn runner over
//! them: it runs `ffmpeg -hide_banner -filters` and feeds stdout to
//! [`parse_filter_names`]. [`is_filter_available`]
//! / [`lut3d_available`] / [`subtitles_filter_available`] (T2633)
//! are the bool-collapsing conveniences over [`filter_available`]
//! for gates that read any probe failure as "unavailable".
//!
//! [`run_command_timed`] / [`probe_filter_names_with_timeout`] (T1621,
//! `RUNNER-TIMEOUT-POLICY` T1612 §4/§8) are the shared timed-spawn
//! helper and the class-A timed variant of the `-filters` runner,
//! plus the pure §4.3 budget helpers ([`scaled_timeout`],
//! [`runner_timeout_override_with`], [`effective_timeout`]).
//!
//! [`ffmpeg_version`] / [`parse_ffmpeg_version_line`] (T1715) are
//! the diagnostics helpers for `ffmpeg -hide_banner -version`: a
//! bounded (10 s) timed runner over [`run_command_timed`] returning
//! the parsed version token, plus its pure first-line parser.
//!
//! Pure text/env-getter logic here, plus the `-filters` runners and
//! the timed spawn helper: no I/O beyond the caller's injected env
//! getter ([`find_program_from_env`] wraps `std::env::var`), the
//! runners' subprocesses and the helper's optional temp files.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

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
/// legacy second variable, so none is invented for it here.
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
/// `preview::ffmpeg_path` / media_pool's candidate push; export
/// returned its `OsString` values untrimmed -- a canonical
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
/// (unlike the `OsString` variant in export, which could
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

/// Middle-truncate `text` for display to at most `max_chars` characters,
/// keeping both ends (T1012): the canonical home of the helper ported
/// from `export_dialog::ellipsize_middle` in the native shell, for
/// reuse by shells. The native copy stays until the integrator
/// migrates its callers -- avoids breakage in this change.
///
/// A string of length `<= max_chars` is returned unchanged; a longer
/// string becomes `head + '…' + tail` with exactly `max_chars`
/// characters (the single-char ellipsis `…` counts as one). The
/// kept-character budget (`max_chars - 1`) is split tail-biased --
/// head gets `budget / 2`, tail gets the remainder -- so an odd budget
/// gives the extra character to the tail: for a path the suffix (file
/// name and extension) is the most identifying part. Degenerate
/// budgets: `max_chars == 0` yields `""`, `1` yields `"…"`, `2` yields
/// `"…"` plus the last character, `3` yields first char + `"…"` + last
/// char (when the text is longer than the budget). Length is measured
/// in Unicode scalar values (`char`s), not bytes or pixels, and a
/// multi-byte character is never split. Display only: callers
/// keep/store the full string and offer it alongside, such as on hover.
pub fn ellipsize_middle(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let char_count = text.chars().count();
    if char_count <= max_chars {
        return text.to_string();
    }
    let budget = max_chars - 1;
    let head_len = budget / 2;
    let tail_len = budget - head_len;
    let mut out = String::new();
    out.extend(text.chars().take(head_len));
    out.push('…');
    out.extend(text.chars().skip(char_count - tail_len));
    out
}

/// Middle-truncate `path` for display; see [`ellipsize_middle`] for the
/// exact semantics (T1012). This path-named wrapper simply delegates,
/// so call sites that ellipsise a path read naturally while sharing
/// the one implementation.
pub fn ellipsize_path(path: &str, max_chars: usize) -> String {
    ellipsize_middle(path, max_chars)
}

/// Coarse, closed classification of an ffmpeg-family failure (T961;
/// design spec `FFMPEG-ERROR-TAXONOMY` §0/§4/§5.3).
///
/// Unit variants only: no extracted path/encoder payloads -- the
/// caller already knows what it passed to ffmpeg. `Other` is a
/// first-class outcome for unrecognised stderr, not a classifier
/// failure: it must degrade to showing the raw tail, never to a
/// wrong confident message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FfmpegFailure {
    /// The ffmpeg-family program itself was not found: shell text
    /// (`command not found`, program-line `No such file`, ...), or
    /// the empty-stderr + exit 127 tie-break. Direct `Command::spawn`
    /// `io::ErrorKind::NotFound` failures are mapped by callers
    /// directly, without calling [`classify_ffmpeg_stderr`].
    MissingBinary,
    /// The input was not found, or could not be opened.
    InputNotFound,
    /// The input named a protocol ffmpeg must not (or cannot) open
    /// (`Protocol ... not found` after `-protocol_whitelist`).
    UnsupportedProtocol,
    /// The input appears damaged or in an unsupported format.
    CorruptInput,
    /// Access was denied (input or output -- the classifier is
    /// stderr-only and has no path context to tell them apart).
    PermissionDenied,
    /// The encoder this run needs is not available on this system.
    EncoderUnavailable,
    /// No room left on the output/target filesystem.
    OutOfSpace,
    /// Anything else: empty/whitespace stderr, a successful probe's
    /// stderr, bare `Invalid argument`, unknown-option errors, ...
    Other,
}

/// Classify an ffmpeg-family failure from its captured stderr tail:
/// a pure, ordered, case-insensitive substring scan (T961, spec §4).
///
/// Precondition: callers invoke this **only on a failure path**
/// (non-success exit, or -- probe only -- every candidate failed).
/// There is no success variant: feeding it a successful probe's
/// stderr correctly yields [`FfmpegFailure::Other`] (vector V17),
/// which is why the precondition matters.
///
/// Matching: one ASCII-lowercased copy of `stderr` is scanned (the
/// only allocation; callers pass an already-bounded tail such as
/// [`stderr_tail`]'s). Rows are tried in spec §4.2 order (1
/// `MissingBinary` .. 7 `CorruptInput`) and the first hit anywhere
/// wins -- precedence is by row, not by line position. Rows marked
/// `+` in the spec table are line-scoped: both tokens must appear
/// on the **same line**, so e.g. an `ffmpeg` banner line cannot
/// steal a missing-input line, and a `corrupt-` filename cannot
/// become [`FfmpegFailure::CorruptInput`] (no row keys on bare
/// `corrupt`).
///
/// `exit_code` is a tie-breaker only, never a shortcut to a named
/// class (§4.1.4): whitespace-empty stderr with `Some(127)` (the
/// shell "command not found" convention) yields `MissingBinary`;
/// every other no-hit case -- `None`, `Some(0)`, `Some(1)`,
/// `Some(127)` with non-empty unmatched text, ... -- yields
/// [`FfmpegFailure::Other`]. (ffmpeg exits 1 for almost every
/// failure, and for a successful `ffprobe`-style probe, so the code
/// carries no class information in-process.)
pub fn classify_ffmpeg_stderr(stderr: &str, exit_code: Option<i32>) -> FfmpegFailure {
    let lower = stderr.to_ascii_lowercase();
    let has = |pattern: &str| lower.contains(pattern);
    let same_line = |first: &str, second: &str| {
        lower
            .lines()
            .any(|line| line.contains(first) && line.contains(second))
    };

    // Row 1 -- MissingBinary (shell-mediated spawns only; see enum doc).
    let program_line_no_such_file = lower.lines().any(|line| {
        line.contains("no such file")
            && (line.contains("ffmpeg")
                || line.contains("ffprobe")
                || line.contains("ffplay"))
    });
    if has("command not found")
        || has("is not recognized as an internal")
        || has("cannot find the file specified")
        || program_line_no_such_file
    {
        return FfmpegFailure::MissingBinary;
    }

    // Row 2 -- UnsupportedProtocol (post-whitelist, §3.3).
    if has("protocol not found")
        || has("unsupported protocol")
        || has("unknown protocol")
        || same_line("protocol \"", "not found")
    {
        return FfmpegFailure::UnsupportedProtocol;
    }

    // Row 3 -- EncoderUnavailable (every alternative needs the
    // `encoder` token, or the `libcuda` load phrase).
    if has("unknown encoder")
        || has("failed to open encoder")
        || has("could not find encoder")
        || has("cannot load libcuda")
        || same_line("encoder", "not found")
    {
        return FfmpegFailure::EncoderUnavailable;
    }

    // Row 4 -- OutOfSpace.
    if has("no space left on device") || has("enospc") || has("disk quota exceeded") {
        return FfmpegFailure::OutOfSpace;
    }

    // Row 5 -- PermissionDenied.
    if has("permission denied")
        || has("access is denied")
        || has("operation not permitted")
        || has("read-only file system")
        || has("eacces")
        || has("eperm")
    {
        return FfmpegFailure::PermissionDenied;
    }

    // Row 6 -- InputNotFound (before CorruptInput, so a `corrupt-*.mp4`
    // filename in a missing-file line cannot flip the class).
    if has("no such file or directory")
        || has("failed to open input")
        || has("error opening input")
        || has("impossible to open")
        || has("does not exist")
    {
        return FfmpegFailure::InputNotFound;
    }

    // Row 7 -- CorruptInput: the broadest phrases, last named row.
    if has("invalid data found")
        || has("moov atom not found")
        || has("may be corrupted")
        || has("invalid data")
    {
        return FfmpegFailure::CorruptInput;
    }

    // Row 8 / §4.1.4 tie-break: empty (or whitespace-only) stderr
    // plus the shell 127 convention is MissingBinary; every other
    // no-hit case is Other. Empty stderr with a non-zero exit, None,
    // or 0 therefore all yield Other.
    if stderr.trim().is_empty() && exit_code == Some(127) {
        return FfmpegFailure::MissingBinary;
    }
    FfmpegFailure::Other
}

impl FfmpegFailure {
    /// One-line friendly message for `self`, using the spec §5.3
    /// templates verbatim (`{path}` = `path_hint`, when given).
    ///
    /// `path_hint` is trimmed and inserted verbatim -- it is **not**
    /// ellipsised here: callers ellipsise for one-line channels
    /// (e.g. `status_line`) with their existing helper, while
    /// wrapping surfaces may show it whole and keep the raw stderr
    /// tail beside this message (§5.3 channel rule). `Some` holding
    /// only whitespace counts as `None`. `MissingBinary` and
    /// `EncoderUnavailable` ignore the path (same text either way).
    pub fn user_message(&self, path_hint: Option<&str>) -> String {
        let path = path_hint.map(str::trim).filter(|p| !p.is_empty());
        match *self {
            FfmpegFailure::MissingBinary => {
                "ffmpeg was not found. Install ffmpeg or set OPENREEL_FFMPEG to its location."
                    .to_string()
            }
            FfmpegFailure::InputNotFound => match path {
                Some(p) => format!("“{p}” was not found — it may have been moved or deleted."),
                None => "The file was not found — it may have been moved or deleted.".to_string(),
            },
            FfmpegFailure::UnsupportedProtocol => match path {
                Some(p) => format!("Could not open {p} — only local files are supported."),
                None => "Could not open the file — only local files are supported.".to_string(),
            },
            FfmpegFailure::CorruptInput => match path {
                Some(p) => format!(
                    "Could not read {p} — the file appears damaged or in an unsupported format."
                ),
                None => {
                    "Could not read the file — it appears damaged or in an unsupported format."
                        .to_string()
                }
            },
            FfmpegFailure::PermissionDenied => match path {
                Some(p) => format!(
                    "Could not access {p} — check it is not locked and that you have permission."
                ),
                None => {
                    "Could not access the file — check it is not locked and that you have permission."
                        .to_string()
                }
            },
            FfmpegFailure::EncoderUnavailable => {
                "The encoder this export needs is not available on this system. Try a different format or encoder setting."
                    .to_string()
            }
            FfmpegFailure::OutOfSpace => match path {
                Some(p) => format!(
                    "Not enough free disk space to write {p}. Free up space or choose another location."
                ),
                None => {
                    "Not enough free disk space. Free up space or choose another location."
                        .to_string()
                }
            },
            FfmpegFailure::Other => match path {
                Some(p) => {
                    format!("ffmpeg could not process {p}. See details for the technical message.")
                }
                None => "ffmpeg failed. See details for the technical message.".to_string(),
            },
        }
    }
}

/// Parse the filter names listed in `ffmpeg -filters` output (T1277):
/// the pure parser behind runtime filter-availability checks for
/// caption burn-in (T1110, which needs e.g. `subtitles` / `ass` /
/// `drawtext`) and stabilization (T1266, which needs e.g.
/// `vidstabdetect` / `vidstabtransform`). [`probe_filter_names`]
/// spawns `ffmpeg -filters` and passes its stdout here; this
/// function itself does no spawn, I/O, or environment access.
///
/// Assumed (real) line format: leading spaces, a flags token, the
/// filter name, then the input->output direction and a description --
/// e.g. `" TSC subtitles  V->V       Burn subtitles into the video."`,
/// `" T.. afade         A->A       Fade audio in/out."`, or an
/// all-dot flags token such as
/// `" ... subtitles V->V      Burn-in subtitles from ASS"` (T1343:
/// builds with no letter flag set can list burn-in filters with
/// `...` flags). Per line, the name (`fields[1]`) is taken when the
/// line has at least two whitespace-separated fields and `fields[0]`
/// is flags-like:
///
/// - at most 5 characters long,
/// - made up only of ASCII uppercase letters, `.`, and `-`
///   (characters in `[A-Z.-]`), and
/// - either containing at least one of `A`, `V`, `S`, `T`, `C`, or
///   `N`, **or** consisting solely of dots (`.`, `..`, `...`, ... --
///   any length up to 5) on a line with at least three fields.
///
/// The three-field floor for the all-dot arm keeps a stray
/// two-field `... noflagsfilter` junk line skipped, while a real
/// all-dot line carries at least flags + name + direction. Every
/// other line is skipped, which covers the header/banner junk
/// around the real list: the `Filters:` line, blank lines, `---`
/// separator/legend lines (no qualifying letter and not all dots),
/// version banners (lowercase first token), and direction-token
/// lines such as `A->A ...` (`>` is not a flags character). Names
/// are returned verbatim, in output order, one per matching line --
/// no case folding and no de-duplication, so callers apply their
/// own policy via [`has_filter`] / [`missing_filters`].
pub fn parse_filter_names(ffmpeg_filters_output: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in ffmpeg_filters_output.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 2 {
            continue;
        }
        let flags = fields[0];
        if flags.len() > 5
            || !flags
                .chars()
                .all(|c| c.is_ascii_uppercase() || c == '.' || c == '-')
        {
            continue;
        }
        // T1343: letter flags always qualify; an all-dots token
        // (`.`, `..`, `...`, ... -- any len <= 5, already checked
        // above) qualifies only on a >= 3-field line, so a stray
        // two-field `... name` junk line stays skipped.
        let has_flag_letter = flags
            .chars()
            .any(|c| matches!(c, 'A' | 'V' | 'S' | 'T' | 'C' | 'N'));
        let is_all_dots = flags.chars().all(|c| c == '.');
        if !has_flag_letter && !(is_all_dots && fields.len() >= 3) {
            continue;
        }
        names.push(fields[1].to_string());
    }
    names
}

/// Whether `name` is among the filter names from
/// [`parse_filter_names`]: an exact, case-sensitive equality check
/// (T1277) -- `"Subtitles"`, `"subtitle"`, and `"subtitles "` do not
/// match a listed `"subtitles"`. Empty `names` never matches.
pub fn has_filter(names: &[String], name: &str) -> bool {
    names.iter().any(|candidate| candidate == name)
}

/// Whether `needle` is among the filter `names` (T2134): an exact,
/// case-sensitive equality check, except that `needle` is first
/// trimmed of leading and trailing whitespace (unlike
/// [`has_filter`], where `"subtitles "` does not match). A blank
/// needle -- empty or all-whitespace after trimming -- never
/// matches, not even a blank entry in `names`. Candidates in
/// `names` are compared verbatim (not trimmed), so a listed name
/// must equal the trimmed needle exactly.
pub fn filter_names_contain(names: &[String], needle: &str) -> bool {
    let needle = needle.trim();
    if needle.is_empty() {
        return false;
    }
    names.iter().any(|candidate| candidate == needle)
}

/// ASCII case-insensitive variant of [`filter_names_contain`]
/// (T2134): `needle` is trimmed of leading and trailing whitespace
/// and a blank needle never matches (see [`filter_names_contain`]),
/// but the comparison folds ASCII case only
/// (`eq_ignore_ascii_case`) -- `"SUBTITLES"` matches a listed
/// `"subtitles"`, while non-ASCII case pairs do not fold.
pub fn filter_names_contain_ci(names: &[String], needle: &str) -> bool {
    let needle = needle.trim();
    if needle.is_empty() {
        return false;
    }
    names
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(needle))
}

/// The subset of `wanted` filter names absent from `names` (from
/// [`parse_filter_names`]), via [`has_filter`]'s exact check (T1277):
/// callers pass the filters a feature needs (e.g. T1110 burn-in or
/// T1266 stabilization) and get back what this ffmpeg build lacks.
/// `wanted` order and duplicates are preserved -- each wanted entry
/// is reported independently -- and an empty `wanted` (or a fully
/// satisfied one) yields an empty vector.
pub fn missing_filters(names: &[String], wanted: &[&str]) -> Vec<String> {
    wanted
        .iter()
        .filter(|want| !has_filter(names, want))
        .map(|want| (*want).to_string())
        .collect()
}

/// Run `ffmpeg -hide_banner -filters` and return the parsed filter
/// names (T1334): the spawn runner over [`parse_filter_names`]
/// (T1277) for runtime filter-availability checks.
///
/// `ffmpeg` is checked with `ffmpeg.exists()` before spawning, so a
/// missing binary deterministically yields
/// `Err("ffmpeg not found: {path}")` instead of a platform spawn-error
/// string (the loudnorm runner convention in `audio_probe.rs`);
/// callers must therefore pass a path that exists (a bare `"ffmpeg"`
/// resolved only via `PATH` fails this check). A spawn or I/O failure
/// maps to `Err("failed to run ffmpeg at {path}: {e}")`; a nonzero
/// exit maps to an error carrying the last 500 bytes of stderr via
/// [`stderr_tail`] (empty stderr keeps the exit status in the
/// message). On success stdout is lossy-decoded and parsed with
/// [`parse_filter_names`]. No path through this function panics.
/// Unbounded; prefer the timed variant
/// [`probe_filter_names_with_timeout`] (RUNNER-TIMEOUT-POLICY T1612
/// §8 P1-1).
pub fn probe_filter_names(ffmpeg: &Path) -> Result<Vec<String>, String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let output = Command::new(ffmpeg)
        .args(["-hide_banner", "-filters"])
        .output()
        .map_err(|e| format!("failed to run ffmpeg at {}: {e}", ffmpeg.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let tail = stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffmpeg -filters failed with {}", output.status)
        } else {
            format!("ffmpeg -filters failed with {}: {tail}", output.status)
        });
    }
    Ok(parse_filter_names(&String::from_utf8_lossy(&output.stdout)))
}

/// Whether `name` is listed by the ffmpeg at `ffmpeg` (T1334):
/// convenience over [`probe_filter_names`] + [`has_filter`], with
/// the same error mapping. The check is exact and case-sensitive,
/// as in [`has_filter`].
pub fn filter_available(ffmpeg: &Path, name: &str) -> Result<bool, String> {
    Ok(has_filter(&probe_filter_names(ffmpeg)?, name))
}

/// Whether `name` is listed by the ffmpeg at `ffmpeg` (T2633): the
/// bool-collapsing convenience over [`filter_available`] for gates
/// that treat any probe failure exactly like a missing filter --
/// a missing or unspawnable program, or a nonzero `-filters`
/// exit, all read as `false`. This is the shape the native
/// burn-in/LUT gates previously spelled out as
/// `probe_filter_names(...).is_ok_and(|names| has_filter(...))`.
/// Callers that need the failure diagnostic use
/// [`filter_available`] (or [`filter_available_with_timeout`])
/// instead. The check is exact and case-sensitive, as in
/// [`has_filter`].
pub fn is_filter_available(ffmpeg: &Path, name: &str) -> bool {
    filter_available(ffmpeg, name).unwrap_or(false)
}

/// Whether the ffmpeg at `ffmpeg` lists the `lut3d` filter
/// (T2633): [`is_filter_available`] pinned to `"lut3d"`, for the
/// LUT export gate. Any probe failure reads as `false`, exactly
/// as at the native gate this replaces; callers needing the
/// diagnostic use [`filter_available`] with `"lut3d"`.
pub fn lut3d_available(ffmpeg: &Path) -> bool {
    is_filter_available(ffmpeg, "lut3d")
}

/// Whether the ffmpeg at `ffmpeg` lists the `subtitles` filter
/// (T2633): [`is_filter_available`] pinned to `"subtitles"`, for
/// the caption burn-in gate. Any probe failure reads as `false`,
/// exactly as at the native gate this replaces; callers needing
/// the diagnostic use [`filter_available`] with `"subtitles"`.
pub fn subtitles_filter_available(ffmpeg: &Path) -> bool {
    is_filter_available(ffmpeg, "subtitles")
}

// --- Shared timed-spawn helper (RUNNER-TIMEOUT-POLICY T1612 §4) ----------
// One generic bounded one-shot spawn for the class-A (probe) and
// class-B (decode) runners of §1 rows 1-14, generalising the shipped
// T1514 tempfile pattern in `crate::probe`. Existing unbounded runners
// are untouched; production call sites switch to the timed variants
// and compute `opts.timeout` themselves (§5 budgets, §3.4 env
// override) -- this helper never reads the environment, never probes
// for a duration, and never applies an existence policy (§4.2.8).

/// Where one stdio channel of a timed spawn goes (§4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureSink {
    /// `Stdio::null()` -- the channel is discarded.
    Null,
    /// Piped and drained by a reader thread for the whole run.
    /// Stdout is retained in full; stderr retains only its trailing
    /// 64 KiB (the `playback::STDERR_KEEP_BYTES` precedent).
    Capture,
    /// Redirected to a helper-owned temp file the caller reads and
    /// deletes (see [`TimedRunOutput`]); the T1514/T1544 pattern for
    /// unbounded channels (probe JSON, loudnorm statistics).
    TempFile,
}

/// Structured failure of [`run_command_timed`]. Callers format their
/// own legacy `String` from these variants -- the helper imposes no
/// message shape, so golden-pinned runner strings are preserved
/// verbatim (§6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimedRunError {
    /// The child could not be spawned (carries the io error's
    /// display).
    SpawnFailed(String),
    /// `try_wait` failed, or a reader/tempfile operation failed
    /// mid-run (carries context). The child was killed and reaped
    /// where it was still running.
    WaitFailed(String),
    /// The deadline expired (or the timeout was zero, before spawn).
    /// The child was killed and reaped.
    Timeout(Duration),
    /// The cancel flag was set (checked before the deadline at every
    /// poll, and before spawn). The child was killed and reaped.
    Cancelled,
}

/// Successful result of [`run_command_timed`] (§4.1). On `Ok` the
/// child has exited and `status` is always present.
#[derive(Debug)]
pub struct TimedRunOutput {
    /// Exit status of the reaped child.
    pub status: std::process::ExitStatus,
    /// Full stdout -- non-empty only when `stdout == Capture`.
    pub stdout: Vec<u8>,
    /// Trailing at most 64 KiB of stderr -- populated only when
    /// `stderr == Capture`.
    pub stderr_tail: Vec<u8>,
    /// Tempfile holding stdout when `stdout == TempFile`. Ownership
    /// passes to the caller, who deletes it (on every path,
    /// mirroring the T1514 checklist). `None` otherwise.
    pub stdout_file: Option<PathBuf>,
    /// Tempfile holding stderr when `stderr == TempFile`. Same
    /// ownership rule as `stdout_file`.
    pub stderr_file: Option<PathBuf>,
}

/// Options for [`run_command_timed`] (§4.1).
pub struct TimedRunOpts<'a> {
    /// Absolute budget for the whole spawn. `Duration::ZERO` is an
    /// immediate `Timeout` before spawn (T1514 precedent) --
    /// production callers never pass zero; tests use it to prove
    /// no-spawn.
    pub timeout: Duration,
    /// Optional cancellation flag, polled with the deadline.
    pub cancel: Option<&'a AtomicBool>,
    pub stdout: CaptureSink,
    pub stderr: CaptureSink,
    /// `try_wait` poll cadence (house default 10 ms).
    pub poll_interval: Duration,
    /// Windows `CREATE_NO_WINDOW` (0x0800_0000) where the platform
    /// supports it; ignored elsewhere.
    pub no_window: bool,
}

impl<'a> TimedRunOpts<'a> {
    /// Defaults: timeout as given, no cancel, both channels captured,
    /// 10 ms poll, no window flag.
    pub fn new(timeout: Duration) -> Self {
        TimedRunOpts {
            timeout,
            cancel: None,
            stdout: CaptureSink::Capture,
            stderr: CaptureSink::Capture,
            poll_interval: RUNNER_POLL_INTERVAL,
            no_window: false,
        }
    }

    /// Builder-style channel/cancel setters (§4.1).
    pub fn with_cancel(mut self, cancel: &'a AtomicBool) -> Self {
        self.cancel = Some(cancel);
        self
    }

    /// Builder-style channel/cancel setters (§4.1).
    pub fn with_sinks(mut self, stdout: CaptureSink, stderr: CaptureSink) -> Self {
        self.stdout = stdout;
        self.stderr = stderr;
        self
    }

    /// Builder-style channel/cancel setters (§4.1).
    pub fn with_no_window(mut self, yes: bool) -> Self {
        self.no_window = yes;
        self
    }
}

/// The poll cadence every in-tree timed runner uses (§4.1).
pub const RUNNER_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Bytes of trailing stderr retained for a `Capture` stderr sink
/// (§4.2.5).
const STDERR_CAPTURE_KEEP_BYTES: usize = 64 * 1024;

/// Process-wide counter for helper temp files (§4.2.6, the T1514
/// `TEMP_COUNTER` pattern).
static TIMED_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Create a new temp file exclusively (`create_new` -- never
/// following a planted symlink/hardlink, never truncating stale
/// residue), retrying with the next candidate path from `path_fn`
/// on `AlreadyExists`, up to 16 attempts
/// (TIMED-TEMP-CLEANUP-AUDIT P-1/L-2). `path_fn` is called once per
/// attempt, so a caller's counter `fetch_add` inside it keeps
/// incrementing across retries. On ultimate failure the last
/// attempted path and its io error are returned so callers format
/// their existing temp-create error string unchanged.
pub(crate) fn create_unique_temp<F>(
    mut path_fn: F,
) -> Result<(PathBuf, std::fs::File), (PathBuf, std::io::Error)>
where
    F: FnMut() -> PathBuf,
{
    let mut last_collision: Option<(PathBuf, std::io::Error)> = None;
    for _ in 0..16 {
        let path = path_fn();
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_collision = Some((path, e));
            }
            Err(e) => return Err((path, e)),
        }
    }
    // Unreachable in practice (the loop's last iteration either
    // returns or records a collision); the fallback only satisfies
    // the return type without panicking.
    Err(last_collision.unwrap_or_else(|| {
        (
            path_fn(),
            std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "timed temp file: name space exhausted",
            ),
        )
    }))
}

/// `temp_dir()` joined with `openreel-timed-{pid}-{counter}-{suffix}`
/// for one `TempFile` channel (§4.2.6), created exclusively with
/// counter retry ([`create_unique_temp`]).
fn timed_temp_file(suffix: &str) -> Result<(PathBuf, std::fs::File), TimedRunError> {
    create_unique_temp(|| {
        let counter = TIMED_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "openreel-timed-{}-{}-{suffix}",
            std::process::id(),
            counter
        ))
    })
    .map_err(|(path, e)| {
        TimedRunError::WaitFailed(format!(
            "failed to create timed temp file {}: {e}",
            path.display()
        ))
    })
}

fn remove_timed_temp(path: &Path) {
    let _ = std::fs::remove_file(path);
}

fn cleanup_timed_temps(stdout_file: &Option<PathBuf>, stderr_file: &Option<PathBuf>) {
    if let Some(path) = stdout_file {
        remove_timed_temp(path);
    }
    if let Some(path) = stderr_file {
        remove_timed_temp(path);
    }
}

/// Drain a captured stdout pipe to EOF in full (§4.2.4).
fn spawn_stdout_capture<R: Read + Send + 'static>(
    mut reader: R,
) -> std::thread::JoinHandle<Result<Vec<u8>, String>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        Ok(buf)
    })
}

/// Drain a captured stderr pipe, retaining only the trailing
/// `STDERR_CAPTURE_KEEP_BYTES` (§4.2.4/§4.2.5).
fn spawn_stderr_tail_capture<R: Read + Send + 'static>(
    mut reader: R,
) -> std::thread::JoinHandle<Result<Vec<u8>, String>> {
    std::thread::spawn(move || {
        let mut tail: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = reader.read(&mut chunk).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            tail.extend_from_slice(&chunk[..n]);
            if tail.len() > STDERR_CAPTURE_KEEP_BYTES {
                tail.drain(..tail.len() - STDERR_CAPTURE_KEEP_BYTES);
            }
        }
        Ok(tail)
    })
}

/// Spawn `program` with `args`, enforce `opts.timeout`/`opts.cancel`,
/// and return the child's status plus captured channels (§4.1).
/// Stdin is always nulled (every one-shot runner in §1 nulls it; the
/// stdin-feeding encode runners are explicitly not clients).
///
/// Semantics (§4.2): pre-spawn, a set cancel flag yields
/// [`TimedRunError::Cancelled`] and then a zero timeout yields
/// `Timeout(Duration::ZERO)`, neither spawning; the deadline is
/// `Instant::now().checked_add(timeout)` after spawn (overflow means
/// no deadline rather than a panic); each poll checks cancel, then
/// `try_wait`, then the deadline, sleeping
/// `min(poll_interval, deadline - now)`. On timeout, cancel or
/// `try_wait` failure the child is killed and best-effort reaped,
/// helper tempfiles are removed, and the structured error is
/// returned -- the child is never leaked and never bare-waited on an
/// abnormal path. `Capture` channels are drained by reader threads
/// started immediately after spawn and joined only on the
/// natural-exit path; on kill paths the reader handles are dropped
/// (detached). On every error path the helper removes its own
/// tempfiles before returning; on success their ownership transfers
/// via [`TimedRunOutput`]. No environment access, no logging, and
/// no program-existence policy (§4.2.8).
pub fn run_command_timed(
    program: &OsStr,
    args: &[OsString],
    opts: &TimedRunOpts<'_>,
) -> Result<TimedRunOutput, TimedRunError> {
    // §4.2.1 pre-spawn order: cancel first, then zero timeout.
    if let Some(flag) = opts.cancel {
        if flag.load(Ordering::SeqCst) {
            return Err(TimedRunError::Cancelled);
        }
    }
    if opts.timeout.is_zero() {
        return Err(TimedRunError::Timeout(Duration::ZERO));
    }

    // §4.2.6 tempfiles (created only after the pre-spawn checks, so a
    // zero-timeout/cancelled call never creates one).
    let mut stdout_temp_path: Option<PathBuf> = None;
    let mut stdout_temp_file: Option<std::fs::File> = None;
    if opts.stdout == CaptureSink::TempFile {
        match timed_temp_file("stdout") {
            Ok((path, file)) => {
                stdout_temp_path = Some(path);
                stdout_temp_file = Some(file);
            }
            Err(e) => return Err(e),
        }
    }
    let mut stderr_temp_path: Option<PathBuf> = None;
    let mut stderr_temp_file: Option<std::fs::File> = None;
    if opts.stderr == CaptureSink::TempFile {
        match timed_temp_file("stderr") {
            Ok((path, file)) => {
                stderr_temp_path = Some(path);
                stderr_temp_file = Some(file);
            }
            Err(e) => {
                cleanup_timed_temps(&stdout_temp_path, &stderr_temp_path);
                return Err(e);
            }
        }
    }

    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    command.stdout(match opts.stdout {
        CaptureSink::Null => Stdio::null(),
        CaptureSink::Capture => Stdio::piped(),
        CaptureSink::TempFile => match stdout_temp_file.take() {
            Some(file) => Stdio::from(file),
            None => Stdio::null(),
        },
    });
    command.stderr(match opts.stderr {
        CaptureSink::Null => Stdio::null(),
        CaptureSink::Capture => Stdio::piped(),
        CaptureSink::TempFile => match stderr_temp_file.take() {
            Some(file) => Stdio::from(file),
            None => Stdio::null(),
        },
    });
    #[cfg(windows)]
    if opts.no_window {
        command.creation_flags(0x0800_0000);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            cleanup_timed_temps(&stdout_temp_path, &stderr_temp_path);
            return Err(TimedRunError::SpawnFailed(e.to_string()));
        }
    };

    // §4.2.2 deadline after spawn; overflow means no deadline.
    let deadline = Instant::now().checked_add(opts.timeout);

    // §4.2.4 reader threads start immediately after spawn.
    let mut stdout_reader: Option<std::thread::JoinHandle<Result<Vec<u8>, String>>> = None;
    if opts.stdout == CaptureSink::Capture {
        if let Some(pipe) = child.stdout.take() {
            stdout_reader = Some(spawn_stdout_capture(pipe));
        }
    }
    let mut stderr_reader: Option<std::thread::JoinHandle<Result<Vec<u8>, String>>> = None;
    if opts.stderr == CaptureSink::Capture {
        if let Some(pipe) = child.stderr.take() {
            stderr_reader = Some(spawn_stderr_tail_capture(pipe));
        }
    }

    loop {
        // §7 precedence: cancel before `try_wait`, before deadline.
        if let Some(flag) = opts.cancel {
            if flag.load(Ordering::SeqCst) {
                let _ = child.kill();
                let _ = child.wait();
                cleanup_timed_temps(&stdout_temp_path, &stderr_temp_path);
                return Err(TimedRunError::Cancelled);
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // Natural exit: join the reader threads (§4.2.4).
                let stdout = match stdout_reader.take() {
                    Some(handle) => match handle.join() {
                        Ok(Ok(bytes)) => bytes,
                        Ok(Err(e)) => {
                            cleanup_timed_temps(&stdout_temp_path, &stderr_temp_path);
                            return Err(TimedRunError::WaitFailed(e));
                        }
                        Err(_) => {
                            cleanup_timed_temps(&stdout_temp_path, &stderr_temp_path);
                            return Err(TimedRunError::WaitFailed(
                                "timed stdout reader panicked".to_string(),
                            ));
                        }
                    },
                    None => Vec::new(),
                };
                let stderr_tail = match stderr_reader.take() {
                    Some(handle) => match handle.join() {
                        Ok(Ok(bytes)) => bytes,
                        Ok(Err(e)) => {
                            cleanup_timed_temps(&stdout_temp_path, &stderr_temp_path);
                            return Err(TimedRunError::WaitFailed(e));
                        }
                        Err(_) => {
                            cleanup_timed_temps(&stdout_temp_path, &stderr_temp_path);
                            return Err(TimedRunError::WaitFailed(
                                "timed stderr reader panicked".to_string(),
                            ));
                        }
                    },
                    None => Vec::new(),
                };
                return Ok(TimedRunOutput {
                    status,
                    stdout,
                    stderr_tail,
                    stdout_file: stdout_temp_path,
                    stderr_file: stderr_temp_path,
                });
            }
            Ok(None) => match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        cleanup_timed_temps(&stdout_temp_path, &stderr_temp_path);
                        return Err(TimedRunError::Timeout(opts.timeout));
                    }
                    std::thread::sleep(opts.poll_interval.min(deadline - now));
                }
                None => std::thread::sleep(opts.poll_interval),
            },
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                cleanup_timed_temps(&stdout_temp_path, &stderr_temp_path);
                return Err(TimedRunError::WaitFailed(e.to_string()));
            }
        }
    }
}

// --- Policy helpers (RUNNER-TIMEOUT-POLICY T1612 §4.3) --------------------

/// Env var consulted by production call sites (§3.4).
pub const RUNNER_TIMEOUT_ENV_VAR: &str = "OPENREEL_RUNNER_TIMEOUT_SECS";

/// `base + per_media_minute * media_minutes`, clamped to
/// `[base, cap]`; `media_duration_secs == None` (or non-finite /
/// `<= 0`) yields `cap` (§3.2). Pure and panic-free: overflow-prone
/// inputs saturate to `cap` rather than overflowing a `Duration`,
/// and inverted bounds (`base > cap`) yield `cap` instead of the
/// panic a plain `clamp` would raise. The result is never zero when
/// `base` is non-zero (the base is the floor for known durations).
pub fn scaled_timeout(
    base: Duration,
    per_media_minute: Duration,
    media_duration_secs: Option<f64>,
    cap: Duration,
) -> Duration {
    let secs = match media_duration_secs {
        Some(secs) if secs.is_finite() && secs > 0.0 => secs,
        _ => return cap,
    };
    let total_secs = base.as_secs_f64() + per_media_minute.as_secs_f64() * (secs / 60.0);
    if !total_secs.is_finite() || total_secs >= cap.as_secs_f64() {
        return cap;
    }
    // `try_from_secs_f64` (never the panicking `from_secs_f64`):
    // a total below `cap` in `f64` can still round past a huge
    // `Duration`, in which case the cap stands.
    let computed = Duration::try_from_secs_f64(total_secs).unwrap_or(cap);
    computed.max(base).min(cap)
}

/// Parse the override from [`RUNNER_TIMEOUT_ENV_VAR`] via an injected
/// getter (the [`find_program`] pattern): `Some(secs)` iff the value,
/// trimmed, parses as an unsigned integer `> 0`; blank /
/// unparseable / negative / `0` yield `None` (§3.4).
pub fn runner_timeout_override_with(
    getter: &dyn Fn(&str) -> Option<String>,
) -> Option<Duration> {
    let raw = getter(RUNNER_TIMEOUT_ENV_VAR)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.parse::<u64>() {
        Ok(secs) if secs > 0 => Some(Duration::from_secs(secs)),
        _ => None,
    }
}

/// The [`RUNNER_TIMEOUT_ENV_VAR`] override from the process
/// environment (`std::env::var`); see
/// [`runner_timeout_override_with`] for the parsing. Consulted only
/// by production call sites computing a class-A/B budget (§3.4) --
/// [`run_command_timed`] itself never reads the environment.
pub fn runner_timeout_override() -> Option<Duration> {
    runner_timeout_override_with(&|key| std::env::var(key).ok())
}

/// The override, when present, replaces the computed budget
/// outright; otherwise the computed budget stands (§3.4).
pub fn effective_timeout(computed: Duration, override_: Option<Duration>) -> Duration {
    override_.unwrap_or(computed)
}

/// Class-A/B house constants (§5).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// Class-A/B house constants (§5).
pub const DECODE_BASE_TIMEOUT: Duration = Duration::from_secs(30);
/// Class-A/B house constants (§5).
pub const DECODE_PER_MEDIA_MINUTE: Duration = Duration::from_secs(2);
/// Class-A/B house constants (§5).
pub const DECODE_TIMEOUT_CAP: Duration = Duration::from_secs(1800);
/// Class-A/B house constants (§5).
pub const LOUDNORM_BASE_TIMEOUT: Duration = Duration::from_secs(30);
/// Class-A/B house constants (§5).
pub const LOUDNORM_PER_MEDIA_MINUTE: Duration = Duration::from_secs(6);
/// Class-A/B house constants (§5).
pub const LOUDNORM_TIMEOUT_CAP: Duration = Duration::from_secs(1800);

/// Timed counterpart of [`probe_filter_names`] (§8 P1-1): identical
/// validation (the `exists()` pre-check) and nonzero-exit shapes,
/// but the child runs on [`run_command_timed`] with both channels
/// captured (§4.4: stdout is the filter list, stderr keeps its
/// trailing 64 KiB for the 500-byte error tail) and is killed at
/// `timeout`. A timeout yields
/// `Err("ffmpeg -filters timed out after {timeout:?}")` (§6), which
/// the burn-in gate's caller collapses exactly like any other `Err`.
/// Production callers pass [`PROBE_TIMEOUT`], widened only by the
/// §3.4 env override at the call site. No cancel token in v1.
pub fn probe_filter_names_with_timeout(
    ffmpeg: &Path,
    timeout: Duration,
) -> Result<Vec<String>, String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let args: Vec<OsString> = vec![
        OsString::from("-hide_banner"),
        OsString::from("-filters"),
    ];
    let opts = TimedRunOpts::new(timeout)
        .with_sinks(CaptureSink::Capture, CaptureSink::Capture);
    let output = run_command_timed(ffmpeg.as_os_str(), &args, &opts).map_err(|e| match e {
        TimedRunError::Timeout(d) => format!("ffmpeg -filters timed out after {d:?}"),
        TimedRunError::SpawnFailed(msg) | TimedRunError::WaitFailed(msg) => {
            format!("failed to run ffmpeg at {}: {msg}", ffmpeg.display())
        }
        // Unreachable: no cancel flag is ever passed here.
        TimedRunError::Cancelled => "ffmpeg -filters cancelled".to_string(),
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr_tail).into_owned();
        let tail = stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffmpeg -filters failed with {}", output.status)
        } else {
            format!("ffmpeg -filters failed with {}: {tail}", output.status)
        });
    }
    Ok(parse_filter_names(&String::from_utf8_lossy(&output.stdout)))
}

/// Whether `name` is listed by the ffmpeg at `ffmpeg`, timed
/// (§8 P1-1): convenience over [`probe_filter_names_with_timeout`]
/// + [`has_filter`], with the same error mapping. The check is
/// exact and case-sensitive, as in [`has_filter`].
pub fn filter_available_with_timeout(
    ffmpeg: &Path,
    name: &str,
    timeout: Duration,
) -> Result<bool, String> {
    Ok(has_filter(&probe_filter_names_with_timeout(ffmpeg, timeout)?, name))
}

/// Parse the version token from one `ffmpeg -version` output line
/// (T1715): the pure parser behind the [`ffmpeg_version`]
/// diagnostics helper.
///
/// Real output's first line is
/// `"ffmpeg version 6.1.1-essentials_build-www.gyan.dev Copyright
/// (c) 2000-2023 the FFmpeg developers"`: the token after `version`
/// (`"6.1.1-essentials_build-www.gyan.dev"`) is returned verbatim.
/// The line must start with the tokens `ffmpeg` then `version`
/// (leading/trailing whitespace is irrelevant -- fields are split
/// on `split_whitespace()`), and a third token must follow; anything
/// else -- empty/whitespace-only lines, `"ffmpeg"`, `"ffmpeg
/// version"` with no token after it, a missing `ffmpeg`/`version`
/// token, or unrelated junk -- yields `None`.
pub fn parse_ffmpeg_version_line(line: &str) -> Option<String> {
    let mut fields = line.split_whitespace();
    if fields.next()? != "ffmpeg" {
        return None;
    }
    if fields.next()? != "version" {
        return None;
    }
    fields.next().map(|token| token.to_string())
}

/// Run `ffmpeg -hide_banner -version` and return the parsed version
/// token (T1715): the diagnostics counterpart of
/// [`probe_filter_names_with_timeout`], for reporting which ffmpeg
/// build is in use.
///
/// `program` is checked with `program.exists()` before spawning, so
/// a missing binary deterministically yields
/// `Err("ffmpeg not found: {path}")` (the runner convention; a bare
/// `"ffmpeg"` resolved only via `PATH` therefore fails this check).
/// The child runs on [`run_command_timed`] with a fixed 10 s budget
/// and both channels captured (stdout carries the version line); a
/// timeout yields
/// `Err("ffmpeg -version timed out after {timeout:?}: {path}")` and
/// a spawn/wait failure maps to
/// `Err("failed to run ffmpeg at {path}: {e}")`, mirroring
/// [`probe_filter_names_with_timeout`]. A nonzero exit maps like
/// that runner's, carrying the last 500 bytes of stderr via
/// [`stderr_tail`]; a successful exit whose first stdout line does
/// not parse via [`parse_ffmpeg_version_line`] yields a
/// `could not parse ffmpeg version ...` error naming the line. No
/// path through this function panics.
pub fn ffmpeg_version(program: &Path) -> Result<String, String> {
    if !program.exists() {
        return Err(format!("ffmpeg not found: {}", program.display()));
    }
    let timeout = Duration::from_secs(10);
    let args: Vec<OsString> = vec![
        OsString::from("-hide_banner"),
        OsString::from("-version"),
    ];
    let opts = TimedRunOpts::new(timeout)
        .with_sinks(CaptureSink::Capture, CaptureSink::Capture);
    let output = run_command_timed(program.as_os_str(), &args, &opts).map_err(|e| match e {
        TimedRunError::Timeout(d) => {
            format!("ffmpeg -version timed out after {d:?}: {}", program.display())
        }
        TimedRunError::SpawnFailed(msg) | TimedRunError::WaitFailed(msg) => {
            format!("failed to run ffmpeg at {}: {msg}", program.display())
        }
        // Unreachable: no cancel flag is ever passed here.
        TimedRunError::Cancelled => "ffmpeg -version cancelled".to_string(),
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr_tail).into_owned();
        let tail = stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffmpeg -version failed with {}", output.status)
        } else {
            format!("ffmpeg -version failed with {}: {tail}", output.status)
        });
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let first_line = stdout.lines().next().unwrap_or("");
    parse_ffmpeg_version_line(first_line).ok_or_else(|| {
        format!(
            "could not parse ffmpeg version from {}: {first_line:?}",
            program.display()
        )
    })
}

/// Whether `program` names an existing ffmpeg file (T1957): the
/// shared spelling of the existence pre-check the runners in this
/// module ([`ffmpeg_version`], [`probe_filter_names`], ...) do
/// inline, for callers that probe before spawning. Exactly
/// `program.is_file()` -- stricter than the runners' inline
/// `exists()` checks, so an existing directory (which those checks
/// pass through to a spawn failure) yields `false` here, as does a
/// missing path.
///
/// No `PATH` search is performed, so a bare `"ffmpeg"` resolved
/// only via `PATH` returns `false` (mirroring the T1695
/// `resolve_ffmpeg_program` docs in `audio_probe.rs`): callers
/// resolve the program via
/// `crate::audio_probe::resolve_ffmpeg_program` first and pass its
/// `PathBuf` here.
pub fn ffmpeg_program_exists(program: &Path) -> bool {
    program.is_file()
}

/// Require `program` to name an existing ffmpeg file (T1957):
/// `Ok(())` iff [`ffmpeg_program_exists`] holds, else
/// `Err("ffmpeg not found: {path}")` -- verbatim the runners'
/// exists-check message (e.g. [`ffmpeg_version`]'s, T1715), reused
/// so pre-spawn guards report the same deterministic string. A
/// bare `"ffmpeg"` therefore errs the same way; resolve via
/// `crate::audio_probe::resolve_ffmpeg_program` first (see
/// [`ffmpeg_program_exists`]).
pub fn require_ffmpeg_program(program: &Path) -> Result<(), String> {
    if ffmpeg_program_exists(program) {
        Ok(())
    } else {
        Err(format!("ffmpeg not found: {}", program.display()))
    }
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
        // ffplay semantics: OPENREEL_FFPLAY only, no legacy tier.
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

    #[test]
    fn classify_ffmpeg_stderr_spec_vectors_v1_to_v22() {
        // T961 / spec §6: every vector transcribed (synthetic lines).
        // V16 is two alternative inputs; V18b is the 127 tie-break.
        let vectors: &[(&str, &str, Option<i32>, FfmpegFailure)] = &[
            ("V1", "ffmpeg: command not found", Some(127), FfmpegFailure::MissingBinary),
            (
                "V2",
                "/cache/ffmpeg-7.1: No such file or directory",
                Some(127),
                FfmpegFailure::MissingBinary,
            ),
            (
                "V3",
                "/media/clip one.mp4: No such file or directory",
                Some(1),
                FfmpegFailure::InputNotFound,
            ),
            (
                "V4",
                "[in#0 @ 0x1a2b] Error opening input: No such file or directory",
                Some(1),
                FfmpegFailure::InputNotFound,
            ),
            (
                "V5",
                "https://example.invalid/v.mp4: Protocol not found",
                Some(1),
                FfmpegFailure::UnsupportedProtocol,
            ),
            (
                "V6",
                "[tcp @ 0x55] Protocol \"rtmp\" not found",
                Some(1),
                FfmpegFailure::UnsupportedProtocol,
            ),
            ("V7", "Unknown encoder 'libx265'", Some(1), FfmpegFailure::EncoderUnavailable),
            (
                "V8",
                "[h264_nvenc @ 0x55] Failed to open encoder\nCannot load libcuda.so.1",
                Some(1),
                FfmpegFailure::EncoderUnavailable,
            ),
            (
                "V9",
                "[out#0/mp4 @ 0x55] Error writing trailer: No space left on device",
                Some(1),
                FfmpegFailure::OutOfSpace,
            ),
            (
                "V10",
                "av_write_frame(): write failed: ENOSPC",
                Some(1),
                FfmpegFailure::OutOfSpace,
            ),
            (
                "V11",
                "C:\\out\\film.mp4: Permission denied",
                Some(1),
                FfmpegFailure::PermissionDenied,
            ),
            (
                "V12",
                "C:\\out\\film.mp4: Access is denied.",
                Some(1),
                FfmpegFailure::PermissionDenied,
            ),
            (
                "V13",
                "/media/clip.mp4: Invalid data found when processing input",
                Some(1),
                FfmpegFailure::CorruptInput,
            ),
            (
                "V14",
                "[mov,mp4,m4a,3gp,3g2,mj2 @ 0x55] moov atom not found",
                Some(1),
                FfmpegFailure::CorruptInput,
            ),
            (
                "V15",
                "/media/corrupt-copy.mp4: No such file or directory",
                Some(1),
                FfmpegFailure::InputNotFound,
            ),
            ("V16", "Option 'foo' not found", Some(1), FfmpegFailure::Other),
            ("V16", "Unrecognized option 'foo'.", Some(1), FfmpegFailure::Other),
            (
                "V17",
                "Input #0, mov,mp4,… Duration: 00:00:10.00, start: 0.000000, bitrate: 800 kb/s",
                Some(1),
                FfmpegFailure::Other,
            ),
            ("V18", "", Some(1), FfmpegFailure::Other),
            ("V18b", "", Some(127), FfmpegFailure::MissingBinary),
            (
                "V19",
                "Unknown encoder 'libx265'\nNo space left on device",
                Some(1),
                FfmpegFailure::EncoderUnavailable,
            ),
            ("V20", "PERMISSION DENIED", Some(1), FfmpegFailure::PermissionDenied),
            (
                "V21",
                "/media/clip.mp4: Invalid argument",
                Some(1),
                FfmpegFailure::Other,
            ),
            (
                "V22",
                "frame=  120 fps= 30 … Error opening input file: No such file or directory\r\n",
                Some(1),
                FfmpegFailure::InputNotFound,
            ),
        ];
        for (id, stderr, exit_code, expected) in vectors {
            assert_eq!(
                classify_ffmpeg_stderr(stderr, *exit_code),
                *expected,
                "{id}: {stderr:?} exit={exit_code:?}"
            );
        }
    }

    #[test]
    fn classify_ffmpeg_stderr_line_scoped_and_exit_tie_break_edges() {
        // Empty/whitespace stderr: only Some(127) names a class (§4.1.4);
        // None / 0 / other exits keep the failure-path catch-all.
        assert_eq!(classify_ffmpeg_stderr("", None), FfmpegFailure::Other);
        assert_eq!(classify_ffmpeg_stderr("", Some(0)), FfmpegFailure::Other);
        assert_eq!(classify_ffmpeg_stderr("  \n ", Some(1)), FfmpegFailure::Other);
        assert_eq!(
            classify_ffmpeg_stderr("  \n ", Some(127)),
            FfmpegFailure::MissingBinary
        );
        // 127 with non-empty unmatched text is not the empty-stderr tie-break.
        assert_eq!(
            classify_ffmpeg_stderr("some unmatched text", Some(127)),
            FfmpegFailure::Other
        );

        // Row 1 is same-line: an ffmpeg banner line must not steal a
        // missing-input line.
        assert_eq!(
            classify_ffmpeg_stderr(
                "ffmpeg version banner\n/media/clip.mp4: No such file or directory",
                Some(1)
            ),
            FfmpegFailure::InputNotFound
        );
        // Row 3 is same-line: `encoder` and `not found` on different lines.
        assert_eq!(
            classify_ffmpeg_stderr("encoder settings\nOption 'foo' not found", Some(1)),
            FfmpegFailure::Other
        );
        // Row 2's quoted-protocol alternative is same-line too.
        assert_eq!(
            classify_ffmpeg_stderr("Protocol \"https\"\nnot found", Some(1)),
            FfmpegFailure::Other
        );
        // A `corrupt-` filename alone (no §4 phrase) never guesses
        // CorruptInput; bare `Invalid argument` stays Other (§3.6).
        assert_eq!(
            classify_ffmpeg_stderr("/media/corrupt-copy.mp4: Invalid argument", Some(1)),
            FfmpegFailure::Other
        );
    }

    #[test]
    fn user_message_templates_match_spec_5_3() {
        let path = "/media/clip one.mp4";
        // (failure, Some(path) text, None text) -- spec §5.3 verbatim.
        let cases: &[(FfmpegFailure, &str, &str)] = &[
            (
                FfmpegFailure::MissingBinary,
                "ffmpeg was not found. Install ffmpeg or set OPENREEL_FFMPEG to its location.",
                "ffmpeg was not found. Install ffmpeg or set OPENREEL_FFMPEG to its location.",
            ),
            (
                FfmpegFailure::InputNotFound,
                "“/media/clip one.mp4” was not found — it may have been moved or deleted.",
                "The file was not found — it may have been moved or deleted.",
            ),
            (
                FfmpegFailure::UnsupportedProtocol,
                "Could not open /media/clip one.mp4 — only local files are supported.",
                "Could not open the file — only local files are supported.",
            ),
            (
                FfmpegFailure::CorruptInput,
                "Could not read /media/clip one.mp4 — the file appears damaged or in an unsupported format.",
                "Could not read the file — it appears damaged or in an unsupported format.",
            ),
            (
                FfmpegFailure::PermissionDenied,
                "Could not access /media/clip one.mp4 — check it is not locked and that you have permission.",
                "Could not access the file — check it is not locked and that you have permission.",
            ),
            (
                FfmpegFailure::EncoderUnavailable,
                "The encoder this export needs is not available on this system. Try a different format or encoder setting.",
                "The encoder this export needs is not available on this system. Try a different format or encoder setting.",
            ),
            (
                FfmpegFailure::OutOfSpace,
                "Not enough free disk space to write /media/clip one.mp4. Free up space or choose another location.",
                "Not enough free disk space. Free up space or choose another location.",
            ),
            (
                FfmpegFailure::Other,
                "ffmpeg could not process /media/clip one.mp4. See details for the technical message.",
                "ffmpeg failed. See details for the technical message.",
            ),
        ];
        for (failure, with_path, without_path) in cases {
            assert_eq!(failure.user_message(Some(path)), *with_path, "{failure:?} with path");
            assert_eq!(failure.user_message(None), *without_path, "{failure:?} without path");
        }

        // Path is trimmed, inserted verbatim (inner spaces kept, no
        // ellipsising); whitespace-only counts as None.
        assert_eq!(
            FfmpegFailure::InputNotFound.user_message(Some("  /media/clip one.mp4\n")),
            FfmpegFailure::InputNotFound.user_message(Some(path))
        );
        assert_eq!(
            FfmpegFailure::PermissionDenied.user_message(Some("   ")),
            FfmpegFailure::PermissionDenied.user_message(None)
        );
    }

    /// Golden `ffmpeg -filters` sample (T1277), flags-token format:
    /// first token is flags, second is the filter name, third is the
    /// input->output direction. Includes the T1110 burn-in filters
    /// (`subtitles`, `ass`, `drawtext`), the T1266 stabilization
    /// filter (`vidstabdetect`), and `loudnorm`, amid header junk,
    /// plus the T1343 all-dot (`...`) variants of `subtitles`/`ass`.
    fn sample_filters_output() -> &'static str {
        "Filters:\n\
         \n\
         ffmpeg version 6.1.1-full_build Copyright (c) the FFmpeg developers\n\
         --- -------------------------------------------------------------\n\
          TSC subtitles     V->V       Burn subtitles into the video.\n\
          TSC ass           V->V       Render ASS subtitles into the video.\n\
          T.. afade         A->A       Fade audio in/out.\n\
          TS. vidstabdetect V->V       Extract motion vectors for stabilization.\n\
          ..C loudnorm      A->A       EBU R128 loudness normalization.\n\
          .SC drawtext      V->V       Draw text on top of the video.\n\
           ... subtitles V->V      Burn-in subtitles from ASS\n\
           ... ass V->V             Render ASS subtitles into the video.\n\
           A->A      V->V      Direction header junk, not a flags-token line.\n\
         Legend:\n"
    }

    #[test]
    fn parse_filter_names_golden_fixture_exact_list() {
        let expected: Vec<String> = [
            "subtitles",
            "ass",
            "afade",
            "vidstabdetect",
            "loudnorm",
            "drawtext",
            // T1343 all-dot (`...`) variants, in fixture order.
            "subtitles",
            "ass",
        ]
        .iter()
        .map(|name| name.to_string())
        .collect();
        assert_eq!(parse_filter_names(sample_filters_output()), expected);
    }

    #[test]
    fn parse_filter_names_skips_header_and_junk_lines() {
        assert_eq!(parse_filter_names(""), Vec::<String>::new());
        assert_eq!(
            parse_filter_names("Filters:\n\n   \n"),
            Vec::<String>::new()
        );
        // Every junk shape is skipped: banners and legends (not
        // flags-like), `---` separators (no A/V/S/T/C/N letter and
        // not all dots), two-field all-dot lines (`... name` alone:
        // the T1343 all-dots arm needs >= 3 fields), direction
        // tokens (`>` is not a flags char), over-long / lowercase /
        // digit-bearing flags tokens, and single-token lines.
        let junk = "Filters:\n\
                    ffmpeg version 6.1.1\n\
                    --- separator legend junk\n\
                    ... noflagsfilter\n\
                    A->A arrowfilter V->V not a flags token\n\
                    TSCTOOLONG toolongfilter V->V flags field too long\n\
                    tsc lowercasefilter V->V flags must be uppercase\n\
                    TSC1 digitfilter V->V digit in flags\n\
                    single\n";
        assert_eq!(parse_filter_names(junk), Vec::<String>::new());

        // A minimal flags + name line (no direction/description) is
        // still a listed filter: two fields are enough.
        assert_eq!(
            parse_filter_names(" TSC drawtext\n .SC loudnorm"),
            vec!["drawtext".to_string(), "loudnorm".to_string()]
        );
    }

    #[test]
    fn parse_filter_names_accepts_all_dot_flags_on_three_field_lines() {
        // T1343: real `ffmpeg -filters` builds can list burn-in
        // filters with all-dot flags (`... subtitles V->V ...`),
        // which the T1277 letter-only rule missed. Golden lines:
        let dot_output = " ... subtitles V->V      Burn-in subtitles from ASS\n\
                           ... ass V->V             Render ASS subtitles into the video.\n";
        let names = parse_filter_names(dot_output);
        assert_eq!(names, vec!["subtitles".to_string(), "ass".to_string()]);
        // has_filter true via the dot-flags lines alone (T1304 caveat).
        assert!(has_filter(&names, "subtitles"));
        assert!(has_filter(&names, "ass"));

        // Any all-dots length <= 5 qualifies (the real format is
        // 3-char, but `..` two-dot and 1-/5-dot are covered by the
        // same arm), provided the line has >= 3 fields (exactly 3
        // suffices).
        assert_eq!(
            parse_filter_names(" .. subtitles V->V\n . ass V->V\n ..... drawtext V->V"),
            vec![
                "subtitles".to_string(),
                "ass".to_string(),
                "drawtext".to_string()
            ]
        );
        // Two-field all-dot lines stay skipped (the >= 3 floor), and
        // six dots exceed the flags-like length cap.
        assert_eq!(
            parse_filter_names(" ... noflagsfilter"),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_filter_names(" .. noflagsfilter"),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_filter_names(" ...... toolongdotfilter V->V description"),
            Vec::<String>::new()
        );
        // Non-dot, letter-less flags (`---`) stay skipped even with
        // >= 3 fields.
        assert_eq!(
            parse_filter_names(" --- dashfilter V->V description"),
            Vec::<String>::new()
        );

        // Letter-flags behavior is preserved, including 2-field lines.
        assert_eq!(
            parse_filter_names(" TSC subtitles\n T.. afade"),
            vec!["subtitles".to_string(), "afade".to_string()]
        );
    }

    #[test]
    fn has_filter_is_exact_and_case_sensitive() {
        let names = parse_filter_names(sample_filters_output());
        // The T1110 / T1266 / loudness filters in the fixture.
        assert!(has_filter(&names, "subtitles"));
        assert!(has_filter(&names, "ass"));
        assert!(has_filter(&names, "vidstabdetect"));
        assert!(has_filter(&names, "loudnorm"));
        assert!(has_filter(&names, "drawtext"));
        // Exact equality only: no case folding, prefixes, or padding.
        assert!(!has_filter(&names, "Subtitles"));
        assert!(!has_filter(&names, "subtitle"));
        assert!(!has_filter(&names, "subtitles "));
        assert!(!has_filter(&names, ""));
        assert!(!has_filter(&names, "scale"));
        assert!(!has_filter(&[], "subtitles"));
    }

    #[test]
    fn filter_names_contain_trims_needle_and_rejects_blank() {
        let names = parse_filter_names(sample_filters_output());
        assert!(filter_names_contain(&names, "subtitles"));
        // T2134: the needle is trimmed before the exact comparison.
        assert!(filter_names_contain(&names, "  subtitles\t"));
        assert!(filter_names_contain(&names, "\n drawtext "));
        // Still exact and case-sensitive after trimming.
        assert!(!filter_names_contain(&names, "Subtitles"));
        assert!(!filter_names_contain(&names, "subtitle"));
        assert!(!filter_names_contain(&names, "subtitlesx"));
        assert!(!filter_names_contain(&names, "scale"));
        // Blank needles never match, even against a blank entry.
        assert!(!filter_names_contain(&names, ""));
        assert!(!filter_names_contain(&names, "   "));
        assert!(!filter_names_contain(&[String::new()], ""));
        assert!(!filter_names_contain(&[String::new()], "  "));
        assert!(!filter_names_contain(&[], "subtitles"));
    }

    #[test]
    fn filter_names_contain_ci_is_ascii_case_insensitive() {
        let names = parse_filter_names(sample_filters_output());
        assert!(filter_names_contain_ci(&names, "subtitles"));
        assert!(filter_names_contain_ci(&names, "SUBTITLES"));
        assert!(filter_names_contain_ci(&names, "SuBtItLeS"));
        // Trimming applies as in `filter_names_contain`.
        assert!(filter_names_contain_ci(&names, "  Subtitles\t"));
        // Still a whole-name match, not a substring/prefix check.
        assert!(!filter_names_contain_ci(&names, "subtitle"));
        assert!(!filter_names_contain_ci(&names, "subtitlesx"));
        assert!(!filter_names_contain_ci(&names, "scale"));
        // Blank needles never match, even against a blank entry.
        assert!(!filter_names_contain_ci(&names, ""));
        assert!(!filter_names_contain_ci(&names, "   "));
        assert!(!filter_names_contain_ci(&[String::new()], ""));
        assert!(!filter_names_contain_ci(&[], "subtitles"));
        // ASCII folding only: non-ASCII case pairs do not match.
        assert!(!filter_names_contain_ci(&["Ä".to_string()], "ä"));
    }

    #[test]
    fn missing_filters_preserves_wanted_order_and_duplicates() {
        let names = parse_filter_names(sample_filters_output());
        assert_eq!(
            missing_filters(
                &names,
                &["subtitles", "scale", "drawtext", "vidstabtransform", "loudnorm"]
            ),
            vec!["scale".to_string(), "vidstabtransform".to_string()]
        );
        // Stabilization (T1266) needs both vidstab filters; the
        // fixture build has only the detect half.
        assert_eq!(
            missing_filters(&names, &["vidstabdetect", "vidstabtransform"]),
            vec!["vidstabtransform".to_string()]
        );
        // Fully satisfied and empty wants yield nothing missing.
        assert_eq!(
            missing_filters(&names, &["subtitles", "ass", "drawtext"]),
            Vec::<String>::new()
        );
        assert_eq!(missing_filters(&names, &[]), Vec::<String>::new());
        // No parsed names at all: every wanted filter is missing.
        assert_eq!(
            missing_filters(&[], &["subtitles", "drawtext"]),
            vec!["subtitles".to_string(), "drawtext".to_string()]
        );
        // Duplicates in `wanted` are reported per entry.
        assert_eq!(
            missing_filters(&names, &["scale", "scale"]),
            vec!["scale".to_string(), "scale".to_string()]
        );
    }

    #[test]
    fn parse_filter_names_recognizes_lut3d_colorkey_subtitles_lines() {
        // T2633: the export/LUT and chroma-key gates need `lut3d`
        // and `colorkey`, alongside burn-in's `subtitles`; pin
        // their real listing shapes (letter flags and the T1343
        // all-dot variant) so a parser narrowing cannot silently
        // drop one of them. Order and duplicates are preserved.
        let output = "Filters:\n\
                       TS. colorkey      V->V       Turn a color into transparency.\n\
                       TS. lut3d         V->V       Interpolate a 3D LUT.\n\
                       TSC subtitles     V->V       Burn subtitles into the video.\n\
                        ... lut3d        V->V       Interpolate a 3D LUT.\n\
                        ... colorkey     V->V       Turn a color into transparency.\n";
        let names = parse_filter_names(output);
        assert_eq!(
            names,
            vec![
                "colorkey".to_string(),
                "lut3d".to_string(),
                "subtitles".to_string(),
                "lut3d".to_string(),
                "colorkey".to_string()
            ]
        );
        assert!(has_filter(&names, "lut3d"));
        assert!(has_filter(&names, "colorkey"));
        assert!(has_filter(&names, "subtitles"));
        // Exact names only: no prefixes, case folding, or padding.
        assert!(!has_filter(&names, "lut"));
        assert!(!has_filter(&names, "lut3d "));
        assert!(!has_filter(&names, "LUT3D"));
        assert!(!has_filter(&names, "color_key"));
        assert!(!has_filter(&names, "chromakey"));
        assert!(!has_filter(&names, "subtitle"));
        assert!(!has_filter(&names, ""));

        // A description merely mentioning the gated names does not
        // list them: only the name field of a flags-token line
        // counts.
        let trap =
            parse_filter_names(" TSC chromakey V->V mentions lut3d subtitles colorkey in prose");
        assert_eq!(trap, vec!["chromakey".to_string()]);
        assert!(!has_filter(&trap, "lut3d"));
        assert!(!has_filter(&trap, "subtitles"));
        assert!(!has_filter(&trap, "colorkey"));

        // CRLF line endings and tab separators parse the same.
        assert_eq!(
            parse_filter_names(" TS. lut3d V->V x\r\nTS.\tcolorkey\tV->V\tx\r\n"),
            vec!["lut3d".to_string(), "colorkey".to_string()]
        );
    }

    #[test]
    fn probe_filter_names_missing_ffmpeg_is_not_found_error() {
        // Deterministic: the `exists()` pre-check fires before any
        // spawn, so the error shape does not depend on the host.
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1334");
        let err = probe_filter_names(missing).expect_err("missing ffmpeg must fail");
        assert_eq!(err, format!("ffmpeg not found: {}", missing.display()));
        // The convenience wrapper propagates the same error.
        let err = filter_available(missing, "scale").expect_err("missing ffmpeg must fail");
        assert_eq!(err, format!("ffmpeg not found: {}", missing.display()));
    }

    #[test]
    fn probe_filter_names_directory_as_ffmpeg_is_spawn_error() {
        // "." exists, so it passes the `exists()` pre-check, but a
        // directory cannot be spawned as a program on any platform:
        // the runner must map that to a spawn error, not panic
        // (mirrors the audio_probe T1230 directory test).
        let not_a_binary = std::path::Path::new(".");
        let err = probe_filter_names(not_a_binary)
            .expect_err("directory ffmpeg must fail to spawn");
        assert!(err.contains("failed to run ffmpeg"), "error was: {err}");
        let err = filter_available(not_a_binary, "scale")
            .expect_err("directory ffmpeg must fail to spawn");
        assert!(err.contains("failed to run ffmpeg"), "error was: {err}");
    }

    #[test]
    fn is_filter_available_and_named_wrappers_collapse_probe_errors_to_false() {
        // T2633: the bool wrappers read any probe failure as
        // unavailable, matching the native gates'
        // `is_ok_and(has_filter(...))` shape. Deterministic
        // offline paths only, as in the tests above: a missing
        // program fails the `exists()` pre-check, and "." (which
        // exists) fails to spawn -- both must collapse to `false`,
        // never panic.
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t2633");
        assert!(!is_filter_available(missing, "lut3d"));
        assert!(!lut3d_available(missing));
        assert!(!subtitles_filter_available(missing));
        let not_a_binary = std::path::Path::new(".");
        assert!(!is_filter_available(not_a_binary, "subtitles"));
        assert!(!lut3d_available(not_a_binary));
        assert!(!subtitles_filter_available(not_a_binary));
    }

    // --- Timed helper / policy helpers (RUNNER-TIMEOUT-POLICY T1612
    // §4/§5/§8 P0-0/P1-1) -------------------------------------------
    // Deterministic offline paths only, mirroring the T1514 ffprobe
    // tests: a missing program or a directory program yields a spawn
    // failure, so cancel/zero-timeout errors (instead of spawn
    // failures) prove those checks fired before any spawn.

    fn run_timed_with_sinks(
        program: &std::ffi::OsStr,
        timeout: Duration,
        stdout_sink: CaptureSink,
        stderr_sink: CaptureSink,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<TimedRunOutput, TimedRunError> {
        let opts = TimedRunOpts::new(timeout).with_sinks(stdout_sink, stderr_sink);
        let opts = match cancel {
            Some(flag) => opts.with_cancel(flag),
            None => opts,
        };
        run_command_timed(program, &[], &opts)
    }

    #[test]
    fn timed_run_cancel_precedes_zero_timeout_and_spawn() {
        let missing = std::ffi::OsStr::new("definitely-missing-program-t1621");
        let not_a_binary = std::ffi::OsStr::new(".");
        let cancelled = std::sync::atomic::AtomicBool::new(true);
        // §4.2.1/§7: cancel beats zero timeout and beats spawn
        // failure, for both a missing and a directory program.
        for program in [missing, not_a_binary] {
            for timeout in [Duration::ZERO, Duration::from_secs(5)] {
                let err = run_timed_with_sinks(
                    program,
                    timeout,
                    CaptureSink::Capture,
                    CaptureSink::Capture,
                    Some(&cancelled),
                )
                .expect_err("set cancel must fail before spawn");
                assert_eq!(err, TimedRunError::Cancelled, "program={program:?}");
            }
        }
    }

    #[test]
    fn timed_run_zero_timeout_precedes_spawn() {
        let missing = std::ffi::OsStr::new("definitely-missing-program-t1621");
        let not_a_binary = std::ffi::OsStr::new(".");
        // Zero timeout: Timeout before spawn for every sink shape
        // (a directory program would spawn-fail if one were tried).
        for (program, stdout_sink, stderr_sink) in [
            (missing, CaptureSink::Capture, CaptureSink::Capture),
            (not_a_binary, CaptureSink::TempFile, CaptureSink::TempFile),
            (not_a_binary, CaptureSink::Null, CaptureSink::Capture),
        ] {
            let err = run_timed_with_sinks(program, Duration::ZERO, stdout_sink, stderr_sink, None)
                .expect_err("zero timeout must fail before spawn");
            assert_eq!(
                err,
                TimedRunError::Timeout(Duration::ZERO),
                "program={program:?} sinks={stdout_sink:?}/{stderr_sink:?}"
            );
        }
    }

    #[test]
    fn timed_run_missing_and_directory_programs_spawn_fail_for_every_sink() {
        // Capture vs TempFile vs Null are equivalent on the missing-
        // program spawn-error path (§4.2.4/§4.2.6): no sink shape may
        // surface as timeout/cancel or panic, and helper tempfiles
        // are removed on the error path by construction.
        let missing = std::ffi::OsStr::new("definitely-missing-program-t1621");
        let not_a_binary = std::ffi::OsStr::new(".");
        for (program, stdout_sink, stderr_sink) in [
            (missing, CaptureSink::Null, CaptureSink::Null),
            (missing, CaptureSink::Capture, CaptureSink::Capture),
            (missing, CaptureSink::TempFile, CaptureSink::TempFile),
            (missing, CaptureSink::Null, CaptureSink::Capture),
            (missing, CaptureSink::Capture, CaptureSink::Null),
            (missing, CaptureSink::TempFile, CaptureSink::Capture),
            (missing, CaptureSink::Null, CaptureSink::TempFile),
            (not_a_binary, CaptureSink::Capture, CaptureSink::Capture),
            (not_a_binary, CaptureSink::TempFile, CaptureSink::TempFile),
        ] {
            let err = run_timed_with_sinks(
                program,
                Duration::from_secs(5),
                stdout_sink,
                stderr_sink,
                None,
            )
            .expect_err("unspawnable program must fail");
            match &err {
                TimedRunError::SpawnFailed(msg) => {
                    assert!(!msg.is_empty(), "spawn error must carry the io error");
                }
                other => panic!(
                    "program={program:?} sinks={stdout_sink:?}/{stderr_sink:?}: \
                     expected SpawnFailed, got {other:?}"
                ),
            }
        }
    }

    #[test]
    fn timed_run_huge_timeout_does_not_panic_on_spawn_failure() {
        // §4.2.2: `checked_add` overflow means no deadline, never a
        // panic; with an unspawnable program the spawn failure still
        // surfaces first.
        let missing = std::ffi::OsStr::new("definitely-missing-program-t1621");
        for timeout in [Duration::MAX, Duration::from_secs(u64::MAX)] {
            let err = run_timed_with_sinks(
                missing,
                timeout,
                CaptureSink::Capture,
                CaptureSink::TempFile,
                None,
            )
            .expect_err("missing program must fail");
            assert!(
                matches!(err, TimedRunError::SpawnFailed(_)),
                "timeout={timeout:?}: expected SpawnFailed, got {err:?}"
            );
        }
    }

    /// Snapshot the helper temp files currently in `temp_dir()`
    /// (§4.2.6 naming) so error-path tests can assert the helper
    /// removed the ones it created. Files already present (the
    /// documented killed-process residual) are in the snapshot and
    /// are never counted as leftovers.
    fn timed_temp_snapshot() -> std::collections::HashSet<std::path::PathBuf> {
        let mut files = std::collections::HashSet::new();
        if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
            for entry in entries.filter_map(|entry| entry.ok()) {
                if entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("openreel-timed-")
                {
                    files.insert(entry.path());
                }
            }
        }
        files
    }

    /// Assert no helper temp file beyond `before` remains, polling
    /// briefly: tests in this binary run in parallel and sibling
    /// timed tests create their temp files only transiently
    /// (§4.2.6 removes them on every error path), so a file merely
    /// mid-flight in a sibling test must not flake this assertion --
    /// but a file the helper leaked would still be there once the
    /// grace window closes.
    fn assert_no_new_timed_temps(before: &std::collections::HashSet<std::path::PathBuf>) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let leftovers: Vec<std::path::PathBuf> =
                timed_temp_snapshot().difference(before).cloned().collect();
            if leftovers.is_empty() {
                return;
            }
            if Instant::now() >= deadline {
                panic!("helper temp files leaked on error path: {leftovers:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn create_unique_temp_retries_past_collisions_and_caps_attempts() {
        // TIMED-TEMP-CLEANUP-AUDIT P-1/L-2: exclusive create must
        // skip pre-planted/colliding names (never truncate them),
        // calling the path generator once per attempt, and must
        // give up with the last path + `AlreadyExists` after 16
        // attempts. The injected generator (instead of the global
        // `TIMED_TEMP_COUNTER`) makes the candidate sequence
        // deterministic.
        let counter = TIMED_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "openreel-timed-retry-test-{}-{counter}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for n in 0..2 {
            std::fs::write(dir.join(format!("candidate-{n}")), b"planted").unwrap();
        }
        std::fs::write(dir.join("candidate-blocked"), b"planted").unwrap();

        // Retry case: candidates 0 and 1 collide, candidate 2 is free.
        let attempts = std::cell::Cell::new(0usize);
        let created = {
            let mut next = 0usize;
            match create_unique_temp(|| {
                let path = dir.join(format!("candidate-{next}"));
                next += 1;
                attempts.set(attempts.get() + 1);
                path
            }) {
                Ok((path, file)) => {
                    drop(file);
                    Some(path)
                }
                Err(_) => None,
            }
        };
        let created_len = created
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .map(|bytes| bytes.len());
        let planted: Vec<Vec<u8>> = (0..2)
            .map(|n| std::fs::read(dir.join(format!("candidate-{n}"))).unwrap_or_default())
            .collect();
        let retry_attempts = attempts.get();

        // Exhaustion case: the generator always yields the planted path.
        let blocked_attempts = std::cell::Cell::new(0usize);
        let exhausted = create_unique_temp(|| {
            blocked_attempts.set(blocked_attempts.get() + 1);
            dir.join("candidate-blocked")
        })
        .err();
        let exhausted_attempts = blocked_attempts.get();

        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(retry_attempts, 3);
        assert_eq!(created, Some(dir.join("candidate-2")));
        assert_eq!(created_len, Some(0));
        assert_eq!(planted, vec![b"planted".to_vec(), b"planted".to_vec()]);
        assert_eq!(exhausted_attempts, 16);
        let (exhausted_path, exhausted_err) =
            exhausted.expect("always-colliding generator must exhaust");
        assert_eq!(exhausted_path, dir.join("candidate-blocked"));
        assert_eq!(exhausted_err.kind(), std::io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn timed_run_pre_spawn_and_spawn_errors_leave_no_tempfiles() {
        // §4.2.1/§4.2.6: temp files are created only after the
        // pre-spawn cancel/zero-timeout checks (so neither of those
        // paths can create one), and are removed on the
        // spawn-failure path. Any leaked `openreel-timed-*` file
        // after these calls is the residue the spec forbids.
        let before = timed_temp_snapshot();
        let missing = std::ffi::OsStr::new("definitely-missing-program-t1621");
        let cancelled = std::sync::atomic::AtomicBool::new(true);
        for (timeout, cancel) in [
            (Duration::ZERO, None),
            (Duration::from_secs(5), Some(&cancelled)),
        ] {
            let err = run_timed_with_sinks(
                missing,
                timeout,
                CaptureSink::TempFile,
                CaptureSink::TempFile,
                cancel,
            )
            .expect_err("pre-spawn checks must fail before spawn");
            if cancel.is_some() {
                assert_eq!(err, TimedRunError::Cancelled, "timeout={timeout:?}");
            } else {
                assert_eq!(err, TimedRunError::Timeout(Duration::ZERO));
            }
        }
        let err = run_timed_with_sinks(
            missing,
            Duration::from_secs(5),
            CaptureSink::TempFile,
            CaptureSink::TempFile,
            None,
        )
        .expect_err("missing program must fail to spawn");
        assert!(
            matches!(err, TimedRunError::SpawnFailed(_)),
            "expected SpawnFailed, got {err:?}"
        );
        assert_no_new_timed_temps(&before);
    }

    // --- Layer-2 real-expiry tests (spec §8 P0-0, WAVEFORM audit
    // §11.3) ---------------------------------------------------------
    // Unix only, per the audit: the sleeper shim's `exec` makes
    // `kill()` hit the sleeper itself, and Windows has no portable
    // equivalent that is safe to pin in CI (§11.3). Slack bounds
    // only (>= ~100 ms, < 5 s for a 150 ms deadline); returning at
    // all proves kill+reap completed, since the helper waits the
    // child on every abnormal path.

    #[cfg(unix)]
    fn write_timed_fake_program(tag: &str, script: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let counter =
            super::TIMED_TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "fake-timed-{tag}-{}-{counter}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("fake-program");
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        program
    }

    #[cfg(unix)]
    fn remove_timed_fake_program(program: &std::path::Path) {
        if let Some(dir) = program.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn timed_run_unix_sleeper_times_out_and_removes_tempfiles() {
        // Pure sleeper (never writes): the hang case. A real
        // 150 ms deadline must fire, kill+reap the child (the
        // return itself is the reap evidence), and remove both
        // helper tempfiles on the kill path (§4.2.3/§4.2.6).
        let before = timed_temp_snapshot();
        let program = write_timed_fake_program("sleeper", "#!/bin/sh\nexec sleep 30\n");
        let started = Instant::now();
        let err = run_timed_with_sinks(
            program.as_os_str(),
            Duration::from_millis(150),
            CaptureSink::TempFile,
            CaptureSink::TempFile,
            None,
        )
        .expect_err("sleeping program must time out");
        let elapsed = started.elapsed();
        remove_timed_fake_program(&program);
        assert_eq!(err, TimedRunError::Timeout(Duration::from_millis(150)));
        assert!(
            elapsed >= Duration::from_millis(100),
            "returned after {elapsed:?}, before the 150 ms deadline"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "took {elapsed:?} to time out a 150 ms deadline"
        );
        assert_no_new_timed_temps(&before);
    }

    #[cfg(unix)]
    #[test]
    fn timed_run_unix_partial_output_then_hang_times_out() {
        // Partial-output sleeper (§11.3): bytes already drained by
        // the reader threads are discarded with the error -- the
        // structured `Timeout` carries no output, so no partial
        // result can be trusted downstream (§3.5.3).
        let program = write_timed_fake_program(
            "partial-sleeper",
            "#!/bin/sh\nprintf 'partial-out'\nprintf 'partial-err' >&2\nexec sleep 30\n",
        );
        let started = Instant::now();
        let err = run_timed_with_sinks(
            program.as_os_str(),
            Duration::from_millis(150),
            CaptureSink::Capture,
            CaptureSink::Capture,
            None,
        )
        .expect_err("partial-output sleeper must time out");
        let elapsed = started.elapsed();
        remove_timed_fake_program(&program);
        assert_eq!(err, TimedRunError::Timeout(Duration::from_millis(150)));
        assert!(
            elapsed >= Duration::from_millis(100),
            "returned after {elapsed:?}, before the 150 ms deadline"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "took {elapsed:?} to time out a 150 ms deadline"
        );
    }

    #[cfg(unix)]
    #[test]
    fn timed_run_unix_cancel_mid_run_kills_and_removes_tempfiles() {
        // §7 systematic case: cancel pressed long before the
        // deadline surfaces as `Cancelled`, never `Timeout`; the
        // child is killed+reaped and both tempfiles are removed
        // on the cancel path (§4.2.3/§4.2.6).
        let before = timed_temp_snapshot();
        let program =
            write_timed_fake_program("cancellable-sleeper", "#!/bin/sh\nexec sleep 30\n");
        let cancelled = std::sync::atomic::AtomicBool::new(false);
        let started = Instant::now();
        let err = std::thread::scope(|scope| {
            let flag = &cancelled;
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            run_timed_with_sinks(
                program.as_os_str(),
                Duration::from_secs(30),
                CaptureSink::TempFile,
                CaptureSink::TempFile,
                Some(&cancelled),
            )
        })
        .expect_err("cancelled run must fail");
        let elapsed = started.elapsed();
        remove_timed_fake_program(&program);
        assert_eq!(err, TimedRunError::Cancelled);
        assert!(
            elapsed >= Duration::from_millis(30),
            "returned after {elapsed:?}, before the cancel was set"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "took {elapsed:?} to cancel a sleeping program"
        );
        assert_no_new_timed_temps(&before);
    }

    #[cfg(unix)]
    #[test]
    fn timed_run_unix_fast_emitter_capture_and_tempfile_sinks() {
        // Success paths (§4.2.4/§4.2.6): Capture drains both pipes
        // via reader threads (stdout in full, stderr bytes for the
        // caller's tail) and TempFile hands the caller-owned files
        // back. A nonzero exit is still `Ok` -- status
        // interpretation stays with the caller.
        let program = write_timed_fake_program(
            "fast-emitter",
            "#!/bin/sh\nprintf 'hello-out'\nprintf 'hello-err' >&2\nexit 7\n",
        );
        let captured = run_timed_with_sinks(
            program.as_os_str(),
            Duration::from_secs(5),
            CaptureSink::Capture,
            CaptureSink::Capture,
            None,
        )
        .expect("fast emitter must succeed");
        let tempfiled = run_timed_with_sinks(
            program.as_os_str(),
            Duration::from_secs(5),
            CaptureSink::TempFile,
            CaptureSink::TempFile,
            None,
        )
        .expect("fast emitter must succeed");
        // Read and delete the caller-owned tempfiles before
        // asserting, so a failed assertion cannot leak them.
        let stdout_path = tempfiled
            .stdout_file
            .clone()
            .expect("stdout tempfile handed to caller");
        let stderr_path = tempfiled
            .stderr_file
            .clone()
            .expect("stderr tempfile handed to caller");
        let stdout_contents = std::fs::read(&stdout_path).unwrap();
        let stderr_contents = std::fs::read(&stderr_path).unwrap();
        let _ = std::fs::remove_file(&stdout_path);
        let _ = std::fs::remove_file(&stderr_path);
        remove_timed_fake_program(&program);

        assert_eq!(captured.status.code(), Some(7));
        assert_eq!(captured.stdout, b"hello-out".to_vec());
        assert_eq!(captured.stderr_tail, b"hello-err".to_vec());
        assert!(captured.stdout_file.is_none());
        assert!(captured.stderr_file.is_none());

        assert_eq!(tempfiled.status.code(), Some(7));
        assert!(tempfiled.stdout.is_empty());
        assert!(tempfiled.stderr_tail.is_empty());
        assert_eq!(stdout_contents, b"hello-out".to_vec());
        assert_eq!(stderr_contents, b"hello-err".to_vec());
    }

    #[cfg(unix)]
    #[test]
    fn timed_run_unix_capture_stderr_keeps_trailing_64kib() {
        // §4.2.5: a Capture stderr larger than the retention
        // budget keeps exactly its trailing 64 KiB (here 80,000
        // emitted bytes of a 4-byte repeat, so the tail is aligned
        // to whole repeats).
        let program = write_timed_fake_program(
            "stderr-tail",
            "#!/bin/sh\ni=0\nwhile [ \"$i\" -lt 20000 ]; do printf 'abcd' >&2; i=$((i+1)); done\n",
        );
        let output = run_timed_with_sinks(
            program.as_os_str(),
            Duration::from_secs(30),
            CaptureSink::Null,
            CaptureSink::Capture,
            None,
        )
        .expect("fast emitter must succeed");
        remove_timed_fake_program(&program);
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(output.stderr_tail.len(), 64 * 1024);
        assert_eq!(output.stderr_tail, b"abcd".repeat(16 * 1024));
    }

    #[test]
    fn timed_run_opts_defaults_and_builders() {
        let opts = TimedRunOpts::new(Duration::from_secs(30));
        assert_eq!(opts.timeout, Duration::from_secs(30));
        assert!(opts.cancel.is_none());
        assert_eq!(opts.stdout, CaptureSink::Capture);
        assert_eq!(opts.stderr, CaptureSink::Capture);
        assert_eq!(opts.poll_interval, RUNNER_POLL_INTERVAL);
        assert_eq!(RUNNER_POLL_INTERVAL, Duration::from_millis(10));
        assert!(!opts.no_window);

        let flag = std::sync::atomic::AtomicBool::new(false);
        let opts = TimedRunOpts::new(Duration::from_secs(5))
            .with_sinks(CaptureSink::Null, CaptureSink::TempFile)
            .with_no_window(true)
            .with_cancel(&flag);
        assert_eq!(opts.stdout, CaptureSink::Null);
        assert_eq!(opts.stderr, CaptureSink::TempFile);
        assert!(opts.no_window);
        let cancel = opts.cancel.expect("cancel flag attached");
        assert!(std::ptr::eq(cancel, &flag));
    }

    #[test]
    fn scaled_timeout_spec_matrix() {
        // §5 worked examples -- loudnorm: 10 min -> 30 + 60 = 90 s;
        // 2 h timeline -> 30 + 720 = 750 s. Decode: 3 h podcast ->
        // 30 + 360 = 390 s; 1 h -> 30 + 120 = 150 s.
        assert_eq!(
            scaled_timeout(
                LOUDNORM_BASE_TIMEOUT,
                LOUDNORM_PER_MEDIA_MINUTE,
                Some(600.0),
                LOUDNORM_TIMEOUT_CAP
            ),
            Duration::from_secs(90)
        );
        assert_eq!(
            scaled_timeout(
                LOUDNORM_BASE_TIMEOUT,
                LOUDNORM_PER_MEDIA_MINUTE,
                Some(7200.0),
                LOUDNORM_TIMEOUT_CAP
            ),
            Duration::from_secs(750)
        );
        assert_eq!(
            scaled_timeout(
                DECODE_BASE_TIMEOUT,
                DECODE_PER_MEDIA_MINUTE,
                Some(10800.0),
                DECODE_TIMEOUT_CAP
            ),
            Duration::from_secs(390)
        );
        assert_eq!(
            scaled_timeout(
                DECODE_BASE_TIMEOUT,
                DECODE_PER_MEDIA_MINUTE,
                Some(3600.0),
                DECODE_TIMEOUT_CAP
            ),
            Duration::from_secs(150)
        );
        // Known-short media: the formula value (base is the floor):
        // 1 min of loudnorm media -> 30 + 6 = 36 s; a 6 s clip with
        // the decode rate -> 30.2 s.
        assert_eq!(
            scaled_timeout(
                LOUDNORM_BASE_TIMEOUT,
                LOUDNORM_PER_MEDIA_MINUTE,
                Some(60.0),
                LOUDNORM_TIMEOUT_CAP
            ),
            Duration::from_secs(36)
        );
        assert_eq!(
            scaled_timeout(
                DECODE_BASE_TIMEOUT,
                DECODE_PER_MEDIA_MINUTE,
                Some(6.0),
                DECODE_TIMEOUT_CAP
            ),
            Duration::from_secs(30) + Duration::from_millis(200)
        );
        // Known-long media saturates at the cap instead of
        // overflowing: 10 h of loudnorm media -> 30 + 3600 s > cap.
        assert_eq!(
            scaled_timeout(
                LOUDNORM_BASE_TIMEOUT,
                LOUDNORM_PER_MEDIA_MINUTE,
                Some(36000.0),
                LOUDNORM_TIMEOUT_CAP
            ),
            LOUDNORM_TIMEOUT_CAP
        );
        // §5 whisper-transcribe rates through the generic helper
        // (the consts themselves live in `whisper_sidecar.rs`):
        // 1 h -> 60 + 7200 s, capped at 7200 s -- the cap, not the
        // formula, is the operative bound (§2.5/§5).
        assert_eq!(
            scaled_timeout(
                Duration::from_secs(60),
                Duration::from_secs(120),
                Some(3600.0),
                Duration::from_secs(7200)
            ),
            Duration::from_secs(7200)
        );
        // Unknown / non-finite / non-positive durations yield the
        // cap (§3.2), never zero; huge finite durations saturate.
        for unknown in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f64::NAN),
            Some(f64::INFINITY),
            Some(1.0e18),
        ] {
            assert_eq!(
                scaled_timeout(
                    LOUDNORM_BASE_TIMEOUT,
                    LOUDNORM_PER_MEDIA_MINUTE,
                    unknown,
                    LOUDNORM_TIMEOUT_CAP
                ),
                LOUDNORM_TIMEOUT_CAP,
                "loudnorm media={unknown:?}"
            );
            assert_eq!(
                scaled_timeout(
                    DECODE_BASE_TIMEOUT,
                    DECODE_PER_MEDIA_MINUTE,
                    unknown,
                    DECODE_TIMEOUT_CAP
                ),
                DECODE_TIMEOUT_CAP,
                "decode media={unknown:?}"
            );
        }
        // Inverted bounds never panic (a plain clamp would): the
        // cap stands.
        assert_eq!(
            scaled_timeout(
                Duration::from_secs(1800),
                Duration::from_secs(6),
                Some(600.0),
                Duration::from_secs(30)
            ),
            Duration::from_secs(30)
        );
        // §4.3 house consts.
        assert_eq!(PROBE_TIMEOUT, Duration::from_secs(30));
        assert_eq!(DECODE_BASE_TIMEOUT, Duration::from_secs(30));
        assert_eq!(DECODE_PER_MEDIA_MINUTE, Duration::from_secs(2));
        assert_eq!(DECODE_TIMEOUT_CAP, Duration::from_secs(1800));
        assert_eq!(LOUDNORM_BASE_TIMEOUT, Duration::from_secs(30));
        assert_eq!(LOUDNORM_PER_MEDIA_MINUTE, Duration::from_secs(6));
        assert_eq!(LOUDNORM_TIMEOUT_CAP, Duration::from_secs(1800));
        assert_eq!(RUNNER_TIMEOUT_ENV_VAR, "OPENREEL_RUNNER_TIMEOUT_SECS");
    }

    #[test]
    fn runner_timeout_override_with_parsing_matrix() {
        // The injected getter keys on the exact var name, so a wrong
        // variable queried by the parser would read as unset here.
        let with = |value: &str| {
            runner_timeout_override_with(&getter(&[(RUNNER_TIMEOUT_ENV_VAR, value)]))
        };
        assert_eq!(with("3600"), Some(Duration::from_secs(3600)));
        assert_eq!(with("42"), Some(Duration::from_secs(42)));
        // Surrounding whitespace is trimmed before parsing.
        assert_eq!(with("  42  "), Some(Duration::from_secs(42)));
        // §3.4: 0, blank, negative and unparseable are all ignored.
        for ignored in ["0", "", "   ", "-5", "abc", "12.5", "99999999999999999999999"] {
            assert_eq!(with(ignored), None, "value={ignored:?}");
        }
        // Unset variable: None.
        assert_eq!(runner_timeout_override_with(&getter(&[])), None);
    }

    #[test]
    fn effective_timeout_override_replaces_computed() {
        assert_eq!(
            effective_timeout(Duration::from_secs(90), Some(Duration::from_secs(3600))),
            Duration::from_secs(3600)
        );
        assert_eq!(effective_timeout(Duration::from_secs(90), None), Duration::from_secs(90));
        assert_eq!(
            effective_timeout(Duration::ZERO, Some(Duration::from_secs(1))),
            Duration::from_secs(1)
        );
    }

    #[test]
    fn probe_filter_names_timed_missing_zero_and_spawn_errors() {
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1621");
        let expected_not_found = format!("ffmpeg not found: {}", missing.display());
        // Exists-check precedence: missing binary reports not-found
        // at any timeout, zero included.
        for timeout in [PROBE_TIMEOUT, Duration::ZERO] {
            assert_eq!(
                probe_filter_names_with_timeout(missing, timeout),
                Err(expected_not_found.clone())
            );
            assert_eq!(
                filter_available_with_timeout(missing, "scale", timeout),
                Err(expected_not_found.clone())
            );
        }
        // "." exists, so it passes the pre-check: a zero timeout
        // proves the helper's before-spawn timeout (§6 string), a
        // real timeout reaches spawn and fails like the untimed
        // runner.
        let not_a_binary = std::path::Path::new(".");
        let expected_timeout =
            format!("ffmpeg -filters timed out after {:?}", Duration::ZERO);
        assert_eq!(
            probe_filter_names_with_timeout(not_a_binary, Duration::ZERO),
            Err(expected_timeout.clone())
        );
        assert_eq!(
            filter_available_with_timeout(not_a_binary, "scale", Duration::ZERO),
            Err(expected_timeout)
        );
        let err = probe_filter_names_with_timeout(not_a_binary, Duration::from_secs(5))
            .expect_err("directory ffmpeg must fail to spawn");
        assert!(err.contains("failed to run ffmpeg"), "error was: {err}");
        assert!(!err.contains("timed out"), "error was: {err}");
    }

    /// Locate an actual ffmpeg file for the bounded host-dependent
    /// probe test below: the env-resolved program when it names an
    /// existing file, else the first `ffmpeg` found on `PATH`. A
    /// bare resolved name (not a file path) is not enough, because
    /// `probe_filter_names` requires `ffmpeg.exists()` -- relative
    /// to the working directory -- which a `PATH`-only binary fails.
    fn located_ffmpeg() -> Option<std::path::PathBuf> {
        let resolved = std::path::PathBuf::from(find_program_from_env(FfmpegKind::Ffmpeg));
        if resolved.is_file() {
            return Some(resolved);
        }
        let exe_names: &[&str] = if cfg!(windows) {
            &["ffmpeg.exe", "ffmpeg"]
        } else {
            &["ffmpeg"]
        };
        let path_var = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path_var) {
            for exe_name in exe_names {
                let candidate = dir.join(exe_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    #[test]
    fn probe_filter_names_bounded_when_ffmpeg_located() {
        // Bounded host-dependent success path (the parser itself is
        // already pinned by the T1277 tests above): when no ffmpeg
        // file can be located on this host there is nothing to
        // assert -- the missing-binary shape is covered
        // deterministically above. When one is located, a usable
        // ffmpeg build must list the universal `scale` filter;
        // anything else must fail with an error naming the failure.
        let Some(ffmpeg) = located_ffmpeg() else {
            return;
        };
        match probe_filter_names(&ffmpeg) {
            Ok(names) => {
                assert!(
                    names.iter().any(|name| name == "scale"),
                    "`scale` missing from ffmpeg -filters output: {:?}",
                    &names[..names.len().min(5)]
                );
                assert_eq!(
                    filter_available(&ffmpeg, "scale")
                        .expect("filter_available must succeed when probe_filter_names did"),
                    true
                );
            }
            Err(e) => assert!(e.contains("failed"), "error was: {e}"),
        }
    }

    #[test]
    fn parse_ffmpeg_version_line_table() {
        // Real CI line (gyan essentials build): the token after
        // `version` is returned verbatim, suffix included.
        assert_eq!(
            parse_ffmpeg_version_line(
                "ffmpeg version 6.1.1-essentials_build-www.gyan.dev \
                 Copyright (c) 2000-2023 the FFmpeg developers"
            ),
            Some("6.1.1-essentials_build-www.gyan.dev".to_string())
        );
        assert_eq!(
            parse_ffmpeg_version_line(
                "ffmpeg version 7.0.1-static https://johnvansickle.com/ffmpeg/ \
                 Copyright (c) 2000-2024 the FFmpeg developers"
            ),
            Some("7.0.1-static".to_string())
        );
        // The version token need not be followed by anything, and
        // surrounding / separating whitespace is irrelevant.
        assert_eq!(
            parse_ffmpeg_version_line("ffmpeg version 4.4.2"),
            Some("4.4.2".to_string())
        );
        assert_eq!(
            parse_ffmpeg_version_line("  ffmpeg version 5.1.2  "),
            Some("5.1.2".to_string())
        );
        assert_eq!(
            parse_ffmpeg_version_line("ffmpeg\tversion\t6.0"),
            Some("6.0".to_string())
        );
        // Malformed / junk / missing-token lines yield None.
        for junk in [
            "",
            "   ",
            "ffmpeg",
            "ffmpeg version",
            "ffmpeg version   ",
            "ffmpeg 6.1.1",
            "version 6.1.1",
            "ffprobe version 6.1.1",
            "hello world",
            "6.1.1",
        ] {
            assert_eq!(parse_ffmpeg_version_line(junk), None, "line={junk:?}");
        }
    }

    #[test]
    fn ffmpeg_version_missing_program_is_not_found() {
        // Exists-check precedence (mirrors the other runners):
        // a missing binary reports not-found without spawning.
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1715");
        assert_eq!(
            ffmpeg_version(missing),
            Err(format!("ffmpeg not found: {}", missing.display()))
        );
    }

    #[test]
    fn ffmpeg_version_directory_spawn_fails() {
        // "." exists, so it passes the pre-check and reaches spawn,
        // which fails like the timed `-filters` runner's.
        let err = ffmpeg_version(std::path::Path::new("."))
            .expect_err("directory ffmpeg must fail to spawn");
        assert!(
            err.contains("failed to run ffmpeg at ."),
            "error was: {err}"
        );
        assert!(!err.contains("timed out"), "error was: {err}");
        assert!(!err.contains("not found"), "error was: {err}");
    }

    #[test]
    fn ffmpeg_version_bounded_when_ffmpeg_located() {
        // Bounded host-dependent success path (the parser itself is
        // pinned by the table above): when no ffmpeg file can be
        // located on this host there is nothing to assert -- the
        // missing-binary shape is covered deterministically above.
        // When one is located, `-version` must yield a single
        // whitespace-free version token.
        let Some(ffmpeg) = located_ffmpeg() else {
            return;
        };
        match ffmpeg_version(&ffmpeg) {
            Ok(version) => {
                assert!(!version.is_empty(), "version token must not be empty");
                assert!(
                    version.chars().all(|c| !c.is_whitespace()),
                    "version token must be one token: {version:?}"
                );
            }
            Err(e) => assert!(
                e.contains("failed") || e.contains("timed out") || e.contains("could not parse"),
                "error was: {e}"
            ),
        }
    }

    #[test]
    fn ffmpeg_program_exists_missing_temp_file_and_directory() {
        // Missing path: false.
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1957");
        assert!(!ffmpeg_program_exists(missing));

        // Existing regular file: true.
        let counter = TIMED_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let file = std::env::temp_dir().join(format!(
            "openreel-ffmpeg-program-exists-t1957-{}-{counter}",
            std::process::id()
        ));
        std::fs::write(&file, b"fake ffmpeg").unwrap();
        let exists = ffmpeg_program_exists(&file);
        let _ = std::fs::remove_file(&file);
        assert!(exists, "temp file must exist: {}", file.display());

        // Existing directories are not files.
        assert!(!ffmpeg_program_exists(&std::env::temp_dir()));
        assert!(!ffmpeg_program_exists(std::path::Path::new(".")));
    }

    #[test]
    fn require_ffmpeg_program_missing_temp_file_and_directory() {
        // Missing path: Err naming the path, verbatim the runner
        // exists-check string.
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1957");
        let err =
            require_ffmpeg_program(missing).expect_err("missing ffmpeg must be rejected");
        assert!(
            err.contains(&missing.display().to_string()),
            "error was: {err}"
        );
        assert_eq!(err, format!("ffmpeg not found: {}", missing.display()));

        // Existing regular file: Ok.
        let counter = TIMED_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let file = std::env::temp_dir().join(format!(
            "openreel-require-ffmpeg-t1957-{}-{counter}",
            std::process::id()
        ));
        std::fs::write(&file, b"fake ffmpeg").unwrap();
        let result = require_ffmpeg_program(&file);
        let _ = std::fs::remove_file(&file);
        assert_eq!(result, Ok(()));

        // Existing directories are rejected like missing paths.
        for dir in [std::env::temp_dir(), std::path::PathBuf::from(".")] {
            assert!(!ffmpeg_program_exists(&dir));
            let err =
                require_ffmpeg_program(&dir).expect_err("directory ffmpeg must be rejected");
            assert!(
                err.contains(&dir.display().to_string()),
                "error was: {err}"
            );
            assert_eq!(err, format!("ffmpeg not found: {}", dir.display()));
        }
    }

    #[test]
    fn ellipsize_middle_keeps_both_ends_within_budget() {
        // Mirrors the native `export_dialog` cases (T1012 port).
        // Shorter than (and exactly at) the budget: unchanged.
        assert_eq!(ellipsize_middle("output.mp4", 48), "output.mp4");
        assert_eq!(ellipsize_middle("abcde", 5), "abcde");
        assert_eq!(ellipsize_middle("", 5), "");
        assert_eq!(ellipsize_middle("", 0), "");

        // Longer: head + single-char ellipsis + tail, exactly
        // `max_chars` chars, both ends kept (budget 9 -> head 4, tail
        // 5: the tail-biased split preserves the path suffix).
        let shown = ellipsize_middle("abcdefghijklmnopqrstuvwxyz", 10);
        assert_eq!(shown, "abcd…vwxyz");
        assert_eq!(shown.chars().count(), 10);
        assert!(shown.starts_with("abcd"));
        assert!(shown.ends_with("vwxyz"));
        assert_eq!(
            ellipsize_middle("/very/long/path/to/final.mp4", 16),
            "/very/l…inal.mp4"
        );

        // Degenerate budgets.
        assert_eq!(ellipsize_middle("anything", 0), "");
        assert_eq!(ellipsize_middle("anything", 1), "…");
        assert_eq!(ellipsize_middle("abc", 2), "…c");
        assert_eq!(ellipsize_middle("abc", 3), "abc");
        assert_eq!(ellipsize_middle("abcd", 3), "a…d");

        // Measured in chars, not bytes: multi-byte characters are
        // never split and the result stays within the char budget.
        let shown = ellipsize_middle("héllo wörld", 6);
        assert_eq!(shown, "hé…rld");
        assert_eq!(shown.chars().count(), 6);
        for max_chars in [1usize, 2, 3, 4, 5, 8] {
            let shown = ellipsize_middle("héllo wörld, café.mp4", max_chars);
            assert!(
                shown.chars().count() <= max_chars,
                "max_chars={max_chars} shown={shown:?}"
            );
        }
    }

    #[test]
    fn ellipsize_path_delegates_to_ellipsize_middle() {
        // Exact native expectations, via the path-named wrapper.
        assert_eq!(ellipsize_path("output.mp4", 48), "output.mp4");
        assert_eq!(
            ellipsize_path("/very/long/path/to/final.mp4", 16),
            "/very/l…inal.mp4"
        );
        // Degenerate budgets 0..=3 agree with the generic helper.
        assert_eq!(ellipsize_path("anything", 0), "");
        assert_eq!(ellipsize_path("anything", 1), "…");
        assert_eq!(ellipsize_path("abc", 2), "…c");
        assert_eq!(ellipsize_path("abc", 3), "abc");
        assert_eq!(ellipsize_path("abcd", 3), "a…d");
        assert_eq!(ellipsize_path("héllo wörld", 6), "hé…rld");
        // And the wrapper is a pure delegation across budgets/inputs.
        for text in ["", "abc", "abcdefghijklmnopqrstuvwxyz", "héllo wörld, café.mp4"] {
            for max_chars in [0usize, 1, 2, 3, 4, 5, 6, 8, 10, 16, 48] {
                assert_eq!(
                    ellipsize_path(text, max_chars),
                    ellipsize_middle(text, max_chars),
                    "text={text:?} max_chars={max_chars}"
                );
            }
        }
    }
}
