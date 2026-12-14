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
//! [`parse_filter_names`].
//!
//! Pure text/env-getter logic here, plus that single `-filters`
//! runner: no I/O beyond the caller's injected env getter
//! ([`find_program_from_env`] wraps `std::env::var`) and the runner's
//! one subprocess.

use std::path::Path;
use std::process::Command;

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
