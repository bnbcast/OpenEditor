//! Pure audio layout/channel parsers (Wave 2 `editor-core` extraction, T626):
//! copied from `apps/desktop-tauri/src-tauri/src/commands/export_probe.rs`
//! (`parse_audio_stream_line` and `channel_count`, with their private
//! helpers `read_word` / `skip_ws` / `find_depth0_comma` /
//! `parse_stream_bitrate_kbps` and `ParsedAudioStream`).
//!
//! Pure text functions, plus the loudnorm spawn runners
//! ([`measure_loudnorm`] / [`apply_loudnorm`] /
//! [`apply_loudnorm_to_wav`], and their target-aware
//! `_with_target` counterparts) at the end of the builder section: the
//! runners are the only process-spawn code here. Callers resolve the
//! ffmpeg program for them with [`resolve_ffmpeg_program`] (which
//! searches `PATH` itself) instead of passing a bare `"ffmpeg"`.
//! No `AppHandle` anywhere.
//! The desktop-tauri copy in `export_probe.rs` is intentionally untouched
//! this wave (wiring deferred); this duplication is tracked and should be
//! collapsed when desktop-tauri delegates to this crate.
//!
//! Visibility exception to the verbatim copy: `ParsedAudioStream` (and its
//! fields), `parse_audio_stream_line` and `channel_count` are `pub` here
//! (private `fn`/`struct` in export_probe.rs) so shells and tests can call
//! the named parsers directly; all helper bodies are identical.

use serde::Serialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

fn read_word(bytes: &[u8], mut i: usize) -> (String, usize) {
    let start = i;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    (String::from_utf8_lossy(&bytes[start..i]).into_owned(), i)
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    i
}

/// Index of the next `,` at paren depth 0 (stream lines carry profiles /
/// layouts in parens that may themselves contain commas).
fn find_depth0_comma(bytes: &[u8], from: usize) -> Option<usize> {
    let mut depth: i32 = 0;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' if depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

pub fn channel_count(text: &str) -> u32 {
    let named: &[(&str, u32)] = &[
        ("mono", 1),
        ("stereo", 2),
        ("2.1", 3),
        ("3.0", 3),
        ("quad", 4),
        ("4.0", 4),
        ("5.0", 5),
        ("5.1", 6),
        ("7.1", 8),
    ];
    let trimmed = text.trim();
    for (name, count) in named {
        if trimmed == *name {
            return *count;
        }
    }
    // Electron: /^(\d+) channels?/ on the trimmed layout text.
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() {
        let rest = trimmed[digits.len()..].trim_start();
        if rest.starts_with("channel") {
            if let Ok(n) = digits.parse::<u32>() {
                return n;
            }
        }
    }
    0
}

/// Canonical layout label for a channel count:
///
/// | channels | label     |
/// |----------|-----------|
/// | 0        | `"unknown"` |
/// | 1        | `"mono"`    |
/// | 2        | `"stereo"`  |
/// | 3        | `"2.1"`     |
/// | 4        | `"3.1"`     |
/// | 5        | `"4.0"`     |
/// | 6        | `"5.1"`     |
/// | 7        | `"6.1"`     |
/// | 8        | `"7.1"`     |
/// | _ (≥ 9)  | `"custom"`  |
///
/// The count alone is lossy for some widths (3 channels may be `2.1` or
/// `3.0`, 4 may be `quad`/`4.0`, 5 may be `5.0`); the labels above are the
/// canonical ones chosen for each count. Counts above 8 have no canonical
/// label here and report `"custom"` rather than guessing a layout.
pub fn channel_layout_label(channels: u32) -> &'static str {
    match channels {
        0 => "unknown",
        1 => "mono",
        2 => "stereo",
        3 => "2.1",
        4 => "3.1",
        5 => "4.0",
        6 => "5.1",
        7 => "6.1",
        8 => "7.1",
        _ => "custom",
    }
}

/// Whether a channel count is a surround layout: 6 or more channels
/// (i.e. `5.1` and up, including `"custom"` counts above 8).
pub fn is_surround(channels: u32) -> bool {
    channels >= 6
}

/// `"128 kb/s"` search in the remainder of an `Audio:` stream line.
fn parse_stream_bitrate_kbps(line: &str) -> Option<u64> {
    let bytes = line.as_bytes();
    let mut search_from = 0;
    while let Some(rel) = line[search_from..].find(" kb/s") {
        let pos = search_from + rel;
        let mut start = pos;
        while start > 0 && bytes[start - 1].is_ascii_digit() {
            start -= 1;
        }
        if start < pos {
            if let Ok(n) = line[start..pos].parse::<u64>() {
                return Some(n);
            }
        }
        search_from = pos + 1;
    }
    None
}

pub struct ParsedAudioStream {
    pub codec: String,
    pub profile: Option<String>,
    pub sample_rate: u32,
    pub channels: u32,
    pub sample_format: String,
    pub bitrate_kbps: Option<u64>,
}

/// Layout label for a parsed stream.
///
/// `ParsedAudioStream` carries no layout-string field (parsing reduces the
/// layout text to `channels` via [`channel_count`]), so the label is
/// derived solely from `stream.channels` through [`channel_layout_label`];
/// codec, profile, and sample format never influence it. Deriving from the
/// count also sanitizes the result: only the canonical labels documented on
/// [`channel_layout_label`] (or `"unknown"` / `"custom"`) can be returned.
pub fn layout_label_for_stream(stream: &ParsedAudioStream) -> String {
    channel_layout_label(stream.channels).to_string()
}

/// Manual port of Electron's stream regex:
/// `/Audio: ([A-Za-z0-9_]+)(?: \(([^)]*)\))?[^,\n]*, (\d+) Hz, ([^,\n]+), ([A-Za-z0-9]+)(?:\s*\([^)]*\))?(?:, (\d+) kb\/s)?/`
pub fn parse_audio_stream_line(line: &str) -> Option<ParsedAudioStream> {
    let audio_pos = line.find("Audio:")? + "Audio:".len();
    let bytes = line.as_bytes();
    let mut i = skip_ws(bytes, audio_pos);
    let (codec, next) = read_word(bytes, i);
    if codec.is_empty() {
        return None;
    }
    i = next;

    // Optional "(profile)" right after the codec.
    let mut profile: Option<String> = None;
    let after_ws = skip_ws(bytes, i);
    if after_ws < bytes.len() && bytes[after_ws] == b'(' {
        if let Some(close) = line[after_ws..].find(')') {
            let inside = &line[after_ws + 1..after_ws + close];
            profile = inside.split_whitespace().next().map(str::to_string);
            i = after_ws + close + 1;
        }
    }

    // ", <sampleRate> Hz, <layout>, <sampleFormat>"
    let comma1 = find_depth0_comma(bytes, i)?;
    i = skip_ws(bytes, comma1 + 1);
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let sample_rate: u32 = line[digits_start..i].parse().ok()?;
    // Must be "<digits> Hz": require Hz right after optional whitespace.
    let hz_pos = skip_ws(bytes, i);
    if !line[hz_pos..].starts_with("Hz") {
        return None;
    }
    i = hz_pos + 2;
    // The comma after "Hz" separates it from the layout, which runs to
    // the next depth-0 comma (Electron regex capture group 4). Slicing
    // from `i` to that first comma yielded "" (channel count 0).
    let comma_after_hz = find_depth0_comma(bytes, i)?;
    let layout_start = skip_ws(bytes, comma_after_hz + 1);
    let comma_after_layout = find_depth0_comma(bytes, layout_start)?;
    let layout = line[layout_start..comma_after_layout].trim().to_string();
    i = skip_ws(bytes, comma_after_layout + 1);
    // Sample format token may be followed by a parenthetical, e.g.
    // "fltp" or "s16 (swapped)"; read_word stops at '(' / ' ' / ','.
    let (sample_format, _) = read_word(bytes, i);
    if sample_format.is_empty() || sample_rate == 0 {
        return None;
    }
    Some(ParsedAudioStream {
        codec,
        profile,
        sample_rate,
        channels: channel_count(&layout),
        sample_format,
        bitrate_kbps: parse_stream_bitrate_kbps(line),
    })
}

/// Loudness measurements from ffmpeg's `loudnorm` filter summary
/// (`print_format=json`), one `pub` field per measured input value plus
/// the `target_offset` the filter reports for a second measuring pass.
///
/// Derives `Serialize` (T1759): the keys are the field names verbatim --
/// `input_i`, `input_tp`, `input_lra`, `input_thresh`, `target_offset`,
/// in declaration order -- matching the `probe.rs`
/// `serialize_loudness_option` shim (T1695) byte-for-byte, so the
/// follow-up sweep can drop that shim and `serialize_with` from
/// `probe.rs` without changing `MediaProbe` JSON output.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct LoudnormStats {
    pub input_i: f64,
    pub input_tp: f64,
    pub input_lra: f64,
    pub input_thresh: f64,
    pub target_offset: f64,
}

/// Legacy integrated-loudness target (LUFS) of the apply pass: the
/// `I` the hardcoded filter always used before the target-aware
/// (`_with_target`) variants landed. The legacy-signature wrappers
/// delegate with this value (and [`DEFAULT_LOUDNORM_TRUE_PEAK_DBTP`]),
/// so their argv is byte-identical to the pre-parametrization output.
/// Note this is deliberately *not* the native inspector's `-14`
/// streaming default: swapping a caller to a targeted variant is
/// what threads the inspector target through.
pub const DEFAULT_LOUDNORM_TARGET_LUFS: f64 = -16.0;

/// Legacy true-peak ceiling (dBTP) of the apply pass: the `TP` the
/// hardcoded filter always used. See [`DEFAULT_LOUDNORM_TARGET_LUFS`]
/// for the wrapper-preservation contract (and why it is not the
/// inspector/normalize `-1.0` ceiling).
pub const DEFAULT_LOUDNORM_TRUE_PEAK_DBTP: f64 = -1.5;

/// Fixed loudness-range target (LU) written as `LRA=11` by every
/// apply filter. Parametrizing the range is out of scope: only the
/// integrated target (`I`) and true-peak ceiling (`TP`) vary.
pub const LOUDNORM_TARGET_LRA: f64 = 11.0;

/// Minimum accepted integrated-loudness target (LUFS) for the
/// targeted apply variants, mirroring the web/native inspector
/// custom-target bounds (`-40` LUFS).
pub const MIN_LOUDNORM_TARGET_LUFS: f64 = -40.0;

/// Maximum accepted integrated-loudness target (LUFS) for the
/// targeted apply variants, mirroring the web/native inspector
/// custom-target bounds (`-5` LUFS).
pub const MAX_LOUDNORM_TARGET_LUFS: f64 = -5.0;

/// Minimum accepted true-peak ceiling (dBTP) for the targeted apply
/// variants: a ceiling below `-3` dBTP cannot be selected here (it
/// would only be reached by saturating to this floor).
pub const MIN_LOUDNORM_TRUE_PEAK_DBTP: f64 = -3.0;

/// Maximum accepted true-peak ceiling (dBTP) for the targeted apply
/// variants: `0` dBTP (no headroom below full scale).
pub const MAX_LOUDNORM_TRUE_PEAK_DBTP: f64 = 0.0;

/// Sanitize an integrated-loudness target for a targeted apply
/// variant: a finite value saturates into `-40..=-5` LUFS
/// (between [`MIN_LOUDNORM_TARGET_LUFS`] and
/// [`MAX_LOUDNORM_TARGET_LUFS`], the inspector's custom-target
/// bounds); a non-finite value
/// (`NaN` / `±∞`) falls back to the legacy apply default
/// [`DEFAULT_LOUDNORM_TARGET_LUFS`] (`-16`), *not* the inspector's
/// `-14` — the fallback preserves old behavior for garbage input
/// instead of silently changing the delivered loudness.
pub fn sanitize_loudnorm_target_lufs(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(MIN_LOUDNORM_TARGET_LUFS, MAX_LOUDNORM_TARGET_LUFS)
    } else {
        DEFAULT_LOUDNORM_TARGET_LUFS
    }
}

/// Sanitize a true-peak ceiling for a targeted apply variant: a
/// finite value saturates into `-3..=0` dBTP (between
/// [`MIN_LOUDNORM_TRUE_PEAK_DBTP`] and
/// [`MAX_LOUDNORM_TRUE_PEAK_DBTP`]); a non-finite value
/// (`NaN` / `±∞`) falls back to the legacy apply
/// default [`DEFAULT_LOUDNORM_TRUE_PEAK_DBTP`] (`-1.5`).
pub fn sanitize_loudnorm_true_peak(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(MIN_LOUDNORM_TRUE_PEAK_DBTP, MAX_LOUDNORM_TRUE_PEAK_DBTP)
    } else {
        DEFAULT_LOUDNORM_TRUE_PEAK_DBTP
    }
}

/// ffmpeg argument fragment that makes `loudnorm` print its measurement
/// summary as a JSON block on stderr:
/// `["-af", "loudnorm=print_format=json"]`.
pub fn loudnorm_args() -> [&'static str; 2] {
    ["-af", "loudnorm=print_format=json"]
}

/// [`loudnorm_args`] as owned argv strings, in the `build_*_args` style of
/// `decode_args::build_decode_args`.
pub fn build_loudnorm_args() -> Vec<String> {
    loudnorm_args().iter().map(|s| s.to_string()).collect()
}

/// Parse the `loudnorm` JSON summary out of ffmpeg stderr.
///
/// `ffmpeg -af loudnorm=print_format=json` prints the summary as a single
/// `{...}` block among banner / stream / progress lines; this finds the
/// LAST balanced `{...}` object by scanning backwards from the last `}`
/// with a naive brace depth, parses that slice alone with
/// `serde_json::from_str` into a generic `Value`, and extracts the
/// `input_i` / `input_tp` / `input_lra` / `input_thresh` / `target_offset`
/// fields, accepting each field as either a JSON number or a numeric
/// string. Both shapes must be accepted because real ffmpeg 6.1.1 with
/// `print_format=json` emits these values as JSON strings
/// (`"input_i": "-21.76"`, `"target_offset": "0.42"`): a string is
/// accepted when it trims and parses to a finite `f64`. Any missing field,
/// or a field that is neither a finite JSON number nor such a numeric
/// string (empty / non-numeric / `NaN` / infinite strings, bools, `null`,
/// arrays and objects all reject), rejects the whole parse (`None`). If
/// the last block is unparseable or incomplete the result is likewise
/// `None` -- earlier blocks are never fallen back to.
///
/// Limitation: the backward depth scan is string-blind -- a `{` or `}` inside
/// a JSON string value would miscount the matching. The loudnorm summary
/// holds only numbers / brace-free numeric strings (plus the brace-free
/// `normalization_type` name that is ignored here), so naive matching is
/// sufficient for its output.
pub fn parse_loudnorm_json(stderr: &str) -> Option<LoudnormStats> {
    let bytes = stderr.as_bytes();
    let end = bytes.iter().rposition(|&b| b == b'}')?;
    let mut depth: i32 = 0;
    let mut start = None;
    for i in (0..=end).rev() {
        match bytes[i] {
            b'}' => depth += 1,
            b'{' => {
                depth -= 1;
                if depth == 0 {
                    start = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let start = start?;
    let value: serde_json::Value = serde_json::from_str(&stderr[start..=end]).ok()?;
    // Accept a JSON number (`as_f64`) or a numeric string (ffmpeg 6.1.1
    // quotes these values): the string must trim and parse to a finite
    // `f64`, so empty / non-numeric / `NaN` / infinite strings -- and
    // bools, `null`, arrays and objects, which are neither -- reject.
    let num = |key: &str| -> Option<f64> {
        let field = value.get(key)?;
        let parsed = if let Some(number) = field.as_f64() {
            number
        } else if let Some(text) = field.as_str() {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<f64>().ok()?
        } else {
            return None;
        };
        parsed.is_finite().then_some(parsed)
    };
    Some(LoudnormStats {
        input_i: num("input_i")?,
        input_tp: num("input_tp")?,
        input_lra: num("input_lra")?,
        input_thresh: num("input_thresh")?,
        target_offset: num("target_offset")?,
    })
}

/// Format a loudnorm numeric value the way the filter string expects it:
/// `format!("{:.4}", value)` (the `%.4f` style used for effect numbers)
/// with trailing zeros -- and a bare trailing `.` left behind by trimming
/// them -- removed, so `-23.5` stays `-23.5` rather than `-23.5000` and
/// `-16.0` renders as `-16`. A value that rounds to zero loses any sign
/// (`-0.00001` -> `"0"`, not `"-0"`).
pub(crate) fn fmt_f64(value: f64) -> String {
    let raw = format!("{:.4}", value);
    if !raw.contains('.') {
        return raw;
    }
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// First pass of the two-pass loudnorm flow: measure `input` and print the
/// JSON summary (parsed by [`parse_loudnorm_json`]) without writing any
/// real output:
///
/// `ffmpeg -hide_banner -protocol_whitelist file -i <input>
/// -af loudnorm=print_format=json -f null -`
///
/// Builder conventions follow this crate: a `-hide_banner` head like
/// `decode_args::build_decode_args`, owned `Vec<String>` argv, and the
/// T858 pattern adjusted for a local-file input -- `-protocol_whitelist
/// file` immediately precedes `-i` (the `file,pipe` pair in
/// `export_args` also covers its `pipe:0` input; these helpers only take
/// local files, so the whitelist is narrowed to `file`). The `-af`
/// fragment is [`loudnorm_args`] verbatim, and `-f null -` decodes to the
/// null muxer at stdout purely so ffmpeg runs the filter to completion.
///
/// There is deliberately **no target parameter** on the measure pass
/// (and none on [`measure_loudnorm`] / its timed variants): the
/// returned [`LoudnormStats`] `input_*` fields describe the *input*
/// (`input_i` is its integrated loudness, `input_tp` its true peak,
/// `input_lra` its loudness range, `input_thresh` its gate threshold),
/// so they are independent of whatever loudness a caller later wants
/// to normalize *to* and one measurement can be replayed against any
/// apply target via the `_with_target` builders/runners without
/// re-measuring. The target is chosen only at apply time.
pub fn build_loudnorm_measure_args(input: &str) -> Vec<String> {
    let mut args: Vec<String> = [
        "-hide_banner",
        "-protocol_whitelist",
        "file",
        "-i",
        input,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.extend(loudnorm_args().iter().map(|s| s.to_string()));
    args.extend(["-f".to_string(), "null".to_string(), "-".to_string()]);
    args
}

/// Target-aware shared `loudnorm` filter string for a measured second
/// pass, used by both [`build_loudnorm_apply_args_with_target`] and
/// [`build_loudnorm_apply_wav_args_with_target`] so the field mapping
/// lives in exactly one place:
///
/// `loudnorm=I=<target>:TP=<true_peak>:LRA=11:measured_I=<input_i>
/// :measured_TP=<input_tp>:measured_LRA=<input_lra>
/// :measured_thresh=<input_thresh>:offset=<target_offset>:linear=true`
///
/// `target_lufs` / `true_peak` are sanitized first
/// ([`sanitize_loudnorm_target_lufs`] / [`sanitize_loudnorm_true_peak`]:
/// finite values saturate into `-40..=-5` LUFS / `-3..=0` dBTP,
/// non-finite values fall back to the legacy defaults `-16` / `-1.5`),
/// so no caller-supplied spelling (`NaN`, a hot `+3` ceiling, a
/// `-100` LUFS target) can reach the filter string. `LRA` stays fixed
/// at 11 LU ([`LOUDNORM_TARGET_LRA`]). The `measured_*` fields and
/// `offset` replay the first pass's summary -- mapped field-for-field
/// from [`LoudnormStats`] (`input_i` -> `measured_I`, `input_tp` ->
/// `measured_TP`, `input_lra` -> `measured_LRA`, `input_thresh` ->
/// `measured_thresh`, `target_offset` -> `offset`) -- and `linear=true`
/// requests linear normalization (offset-only gain) where the measured
/// values make it possible instead of dynamic compression. Every number
/// is rendered by [`fmt_f64`] (`{:.4}` with trailing zeros trimmed).
pub(crate) fn loudnorm_apply_filter_with_target(
    measured: &LoudnormStats,
    target_lufs: f64,
    true_peak: f64,
) -> String {
    format!(
        "loudnorm=I={}:TP={}:LRA={}:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true",
        fmt_f64(sanitize_loudnorm_target_lufs(target_lufs)),
        fmt_f64(sanitize_loudnorm_true_peak(true_peak)),
        fmt_f64(LOUDNORM_TARGET_LRA),
        fmt_f64(measured.input_i),
        fmt_f64(measured.input_tp),
        fmt_f64(measured.input_lra),
        fmt_f64(measured.input_thresh),
        fmt_f64(measured.target_offset),
    )
}

/// Legacy-defaults shared `loudnorm` filter string: delegates to
/// [`loudnorm_apply_filter_with_target`] with
/// [`DEFAULT_LOUDNORM_TARGET_LUFS`] / [`DEFAULT_LOUDNORM_TRUE_PEAK_DBTP`]
/// (`I=-16`, `TP=-1.5`), byte-identical to the pre-parametrization
/// hardcoded string. Kept so existing callers (including
/// `crate::export_args`' measured mode, which has no target input of
/// its own) keep their exact argv until/unless they explicitly swap
/// to the targeted variant.
pub(crate) fn loudnorm_apply_filter(measured: &LoudnormStats) -> String {
    loudnorm_apply_filter_with_target(
        measured,
        DEFAULT_LOUDNORM_TARGET_LUFS,
        DEFAULT_LOUDNORM_TRUE_PEAK_DBTP,
    )
}

/// Second pass of the two-pass loudnorm flow at the legacy defaults:
/// apply the normalization measured by a first pass
/// ([`build_loudnorm_measure_args`] + [`parse_loudnorm_json`]) to
/// `input`, writing `output`, with `I=-16` / `TP=-1.5`.
///
/// `ffmpeg -hide_banner -protocol_whitelist file -i <input>
/// -af loudnorm=I=-16:TP=-1.5:LRA=11:measured_I=<input_i>
/// :measured_TP=<input_tp>:measured_LRA=<input_lra>
/// :measured_thresh=<input_thresh>:offset=<target_offset>:linear=true
/// <output>`
///
/// This is a thin wrapper over
/// [`build_loudnorm_apply_args_with_target`] with
/// [`DEFAULT_LOUDNORM_TARGET_LUFS`] / [`DEFAULT_LOUDNORM_TRUE_PEAK_DBTP`],
/// byte-identical to the pre-parametrization argv; callers that carry
/// a user target should use the targeted builder instead.
pub fn build_loudnorm_apply_args(
    input: &str,
    output: &str,
    measured: &LoudnormStats,
) -> Vec<String> {
    build_loudnorm_apply_args_with_target(
        input,
        output,
        measured,
        DEFAULT_LOUDNORM_TARGET_LUFS,
        DEFAULT_LOUDNORM_TRUE_PEAK_DBTP,
    )
}

/// Target-aware second pass of the two-pass loudnorm flow: as
/// [`build_loudnorm_apply_args`] but with the sanitized caller target
/// (`target_lufs` LUFS / `true_peak` dBTP, see
/// [`sanitize_loudnorm_target_lufs`] / [`sanitize_loudnorm_true_peak`])
/// written as the filter's `I=` / `TP=`:
///
/// `ffmpeg -hide_banner -protocol_whitelist file -i <input>
/// -af loudnorm=I=<target>:TP=<true_peak>:LRA=11:measured_I=<input_i>
/// :measured_TP=<input_tp>:measured_LRA=<input_lra>
/// :measured_thresh=<input_thresh>:offset=<target_offset>:linear=true
/// <output>`
///
/// The `-af` value is [`loudnorm_apply_filter_with_target`] verbatim
/// (shared with [`build_loudnorm_apply_wav_args_with_target`]). As in
/// [`build_loudnorm_measure_args`], `-protocol_whitelist file`
/// immediately precedes the single `-i` (T858 pattern for a local-file
/// input); `output` is a plain trailing path with no output mux/format
/// flags, so the caller picks the container by extension. Passing the
/// defaults (`-16` / `-1.5`) reproduces [`build_loudnorm_apply_args`]
/// exactly.
pub fn build_loudnorm_apply_args_with_target(
    input: &str,
    output: &str,
    measured: &LoudnormStats,
    target_lufs: f64,
    true_peak: f64,
) -> Vec<String> {
    let filter = loudnorm_apply_filter_with_target(measured, target_lufs, true_peak);
    vec![
        "-hide_banner".to_string(),
        "-protocol_whitelist".to_string(),
        "file".to_string(),
        "-i".to_string(),
        input.to_string(),
        "-af".to_string(),
        filter,
        output.to_string(),
    ]
}

/// WAV-output variant of the second loudnorm pass at the legacy
/// defaults: apply the normalization measured by a first pass
/// ([`build_loudnorm_measure_args`] + [`parse_loudnorm_json`]) to
/// `input`, writing a pinned-format WAV to `output`, with `I=-16` /
/// `TP=-1.5`.
///
/// `ffmpeg -hide_banner -y -protocol_whitelist file -i <input>
/// -af loudnorm=I=-16:TP=-1.5:LRA=11:measured_I=<input_i>
/// :measured_TP=<input_tp>:measured_LRA=<input_lra>
/// :measured_thresh=<input_thresh>:offset=<target_offset>:linear=true
/// ,aresample=48000 -c:a pcm_s16le -f wav <output>`
///
/// Thin wrapper over [`build_loudnorm_apply_wav_args_with_target`]
/// with the legacy defaults, byte-identical to the
/// pre-parametrization argv.
pub fn build_loudnorm_apply_wav_args(
    input: &str,
    output: &str,
    measured: &LoudnormStats,
) -> Vec<String> {
    build_loudnorm_apply_wav_args_with_target(
        input,
        output,
        measured,
        DEFAULT_LOUDNORM_TARGET_LUFS,
        DEFAULT_LOUDNORM_TRUE_PEAK_DBTP,
    )
}

/// Target-aware WAV-output variant of the second loudnorm pass: as
/// [`build_loudnorm_apply_wav_args`] but with the sanitized caller
/// target (`target_lufs` / `true_peak`) as the filter's `I=` / `TP=`:
///
/// `ffmpeg -hide_banner -y -protocol_whitelist file -i <input>
/// -af loudnorm=I=<target>:TP=<true_peak>:LRA=11:measured_I=<input_i>
/// :measured_TP=<input_tp>:measured_LRA=<input_lra>
/// :measured_thresh=<input_thresh>:offset=<target_offset>:linear=true
/// ,aresample=48000 -c:a pcm_s16le -f wav <output>`
///
/// Differences from [`build_loudnorm_apply_args_with_target`]: `-y`
/// sits immediately after `-hide_banner`, before the
/// `-protocol_whitelist file` / `-i` pair, so a pre-existing `output`
/// (the runner's scratch `loudnorm.wav`) is overwritten without a
/// prompt instead of failing on EOF with stdin nulled; the `-af` value
/// is [`loudnorm_apply_filter_with_target`] with `,aresample=48000`
/// appended -- `loudnorm` analyses and outputs at 192 kHz unless
/// resampled, and pinning 48 kHz keeps the WAV at mixdown size/rate
/// for the downstream encode; and `-c:a pcm_s16le -f wav` pin the
/// codec and container regardless of the output path's extension.
/// Passing the defaults (`-16` / `-1.5`) reproduces
/// [`build_loudnorm_apply_wav_args`] exactly.
pub fn build_loudnorm_apply_wav_args_with_target(
    input: &str,
    output: &str,
    measured: &LoudnormStats,
    target_lufs: f64,
    true_peak: f64,
) -> Vec<String> {
    let filter = format!(
        "{},aresample=48000",
        loudnorm_apply_filter_with_target(measured, target_lufs, true_peak)
    );
    vec![
        "-hide_banner".to_string(),
        "-y".to_string(),
        "-protocol_whitelist".to_string(),
        "file".to_string(),
        "-i".to_string(),
        input.to_string(),
        "-af".to_string(),
        filter,
        "-c:a".to_string(),
        "pcm_s16le".to_string(),
        "-f".to_string(),
        "wav".to_string(),
        output.to_string(),
    ]
}

/// First existing file called `name` in any of `dirs`, or `None`.
///
/// Search order is directory-major (the `PATH` order): for each
/// directory in `dirs`, the exact `name` is tried first, then `name`
/// with each of `extensions` appended in the given order. An
/// extension may be given with or without its leading dot (`".exe"`
/// and `"exe"` both mean `name.exe`); empty extensions are skipped
/// because the exact name was already tried. Only regular files
/// count (`is_file`), so a directory called `name` is passed over
/// for the next candidate. The first match wins.
pub fn resolve_ffmpeg_in_dirs(
    name: &str,
    dirs: &[PathBuf],
    extensions: &[&str],
) -> Option<PathBuf> {
    for dir in dirs {
        let exact = dir.join(name);
        if exact.is_file() {
            return Some(exact);
        }
        for extension in extensions {
            if extension.is_empty() {
                continue;
            }
            let suffix = if let Some(stripped) = extension.strip_prefix('.') {
                format!(".{stripped}")
            } else {
                format!(".{extension}")
            };
            let candidate = dir.join(format!("{name}{suffix}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Effective ffmpeg path for an env value: trimmed `PathBuf` for a
/// UTF-8 value (empty / whitespace-only is `None`, mirroring
/// `crate::ffmpeg::find_program`), otherwise the value verbatim
/// unless it is blank.
fn env_ffmpeg_path(value: &OsString) -> Option<PathBuf> {
    if let Some(text) = value.to_str() {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    } else if value.to_string_lossy().trim().is_empty() {
        None
    } else {
        Some(PathBuf::from(value.clone()))
    }
}

/// Pure core of [`resolve_ffmpeg_program`], with the environment
/// value and the `PATH` search inputs injected so tests never read
/// or mutate process environment state:
///
/// 1. `explicit`: returned verbatim (cloned) when it is an existing
///    file; any other `Some` value -- missing, or existing but not a
///    file (e.g. a directory) -- is an `Err` naming it, with no
///    fall-through to the later tiers.
/// 2. `env_val` (the already-selected `OPENREEL_FFMPEG`-family
///    value): when set and non-blank it likewise must be an existing
///    file, else `Err` naming the value -- a configured-but-missing
///    program never falls through to `PATH`. Blank counts as unset
///    (see `env_ffmpeg_path`) and falls through.
/// 3. `dirs` (the `PATH` entries) via [`resolve_ffmpeg_in_dirs`]
///    with name `"ffmpeg"` and `extensions`; first match wins.
/// 4. Otherwise `Err("ffmpeg not found: set OPENREEL_FFMPEG or add
///    ffmpeg to PATH")`.
pub(crate) fn resolve_ffmpeg_with(
    explicit: Option<&Path>,
    env_val: Option<&OsString>,
    dirs: &[PathBuf],
    extensions: &[&str],
) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(format!("ffmpeg not found: {}", path.display()));
    }
    if let Some(value) = env_val {
        if let Some(candidate) = env_ffmpeg_path(value) {
            if candidate.is_file() {
                return Ok(candidate);
            }
            return Err(format!(
                "ffmpeg not found: {} (from OPENREEL_FFMPEG)",
                candidate.display()
            ));
        }
    }
    if let Some(found) = resolve_ffmpeg_in_dirs("ffmpeg", dirs, extensions) {
        return Ok(found);
    }
    Err("ffmpeg not found: set OPENREEL_FFMPEG or add ffmpeg to PATH".to_string())
}

/// Windows `PATHEXT` table for `ffmpeg`, reduced to the one
/// extension that can name the binary: the exact name is tried
/// first (by [`resolve_ffmpeg_in_dirs`]), then `".exe"`. `pathext`
/// is split on `';'` (`None` means the usual default
/// `".EXE;.BAT;.CMD"`); entries are trimmed and case-normalised,
/// and only `.exe` is kept -- `.BAT` / `.CMD` shims are not ffmpeg
/// binaries and cannot be spawned directly by the loudnorm
/// runners, so they are deliberately not tried. An empty result
/// (no `pathext` at all, or none containing `.EXE`) still yields
/// `[".exe"]`, because the returned candidate is an explicit
/// `.exe` path spawned directly, which needs no `PATHEXT` lookup.
#[cfg(windows)]
fn windows_ffmpeg_extensions(pathext: Option<&str>) -> Vec<String> {
    let raw = pathext.unwrap_or(".EXE;.BAT;.CMD");
    let mut extensions: Vec<String> = Vec::new();
    for part in raw.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let normalized = if let Some(stripped) = part.strip_prefix('.') {
            format!(".{}", stripped.to_ascii_lowercase())
        } else {
            format!(".{}", part.to_ascii_lowercase())
        };
        if normalized == ".exe" && !extensions.contains(&normalized) {
            extensions.push(normalized);
        }
    }
    if extensions.is_empty() {
        extensions.push(".exe".to_string());
    }
    extensions
}

/// Resolve the ffmpeg program to pass to the loudnorm runners
/// ([`measure_loudnorm`] / [`apply_loudnorm`] /
/// [`apply_loudnorm_to_wav`]), whose `exists()` pre-check rejects a
/// bare `"ffmpeg"` that only the OS `PATH` lookup could find.
///
/// Precedence:
///
/// 1. `explicit`, when `Some`: returned verbatim (cloned) if it is
///    an existing file; a missing path, or one that exists but is
///    not a file, is `Err("ffmpeg not found: {path}")` with no
///    fall-through.
/// 2. The first set, non-blank environment value among
///    `OPENREEL_FFMPEG`, `OPENREEL_FFMPEG_PATH` and
///    `OPENEDITOR_FFMPEG_PATH` -- the same chain (same order, same
///    trimming) as `crate::ffmpeg::find_program` for
///    `FfmpegKind::Ffmpeg`. It must name an existing file, else
///    `Err` naming the value: configured-but-missing never falls
///    through to `PATH`. Blank values count as unset.
/// 3. `PATH` search: each entry of `std::env::var_os("PATH")`
///    (split with `std::env::split_paths`) is tried for an exact
///    `ffmpeg` file and then, on Windows, `ffmpeg.exe` (see
///    `windows_ffmpeg_extensions`); first file wins.
/// 4. `Err("ffmpeg not found: set OPENREEL_FFMPEG or add ffmpeg to PATH")`.
///
/// There is deliberately no sibling-of-current-exe tier. The
/// process-environment reading lives only in this wrapper; the
/// injected-input core is `resolve_ffmpeg_with`.
pub fn resolve_ffmpeg_program(explicit: Option<&Path>) -> Result<PathBuf, String> {
    // Env chain mirrors `crate::ffmpeg::env_keys(FfmpegKind::Ffmpeg)`
    // (in order): first set, non-blank value wins and is then
    // held to the is_file rule by the pure core.
    let mut env_val: Option<OsString> = None;
    for key in [
        "OPENREEL_FFMPEG",
        "OPENREEL_FFMPEG_PATH",
        "OPENEDITOR_FFMPEG_PATH",
    ] {
        if let Some(value) = std::env::var_os(key) {
            if !value.to_string_lossy().trim().is_empty() {
                env_val = Some(value);
                break;
            }
        }
    }
    let dirs: Vec<PathBuf> = match std::env::var_os("PATH") {
        Some(path_var) => std::env::split_paths(&path_var).collect(),
        None => Vec::new(),
    };
    #[cfg(windows)]
    let owned_extensions =
        windows_ffmpeg_extensions(std::env::var("PATHEXT").ok().as_deref());
    #[cfg(not(windows))]
    let owned_extensions: Vec<String> = Vec::new();
    let extensions: Vec<&str> = owned_extensions.iter().map(|s| s.as_str()).collect();
    resolve_ffmpeg_with(explicit, env_val.as_ref(), &dirs, &extensions)
}

/// First loudnorm pass, run as a subprocess: measure `input` with
/// `ffmpeg` and return the parsed [`LoudnormStats`]. The returned
/// `input_*` fields describe the input only and are independent of
/// any apply target (see [`build_loudnorm_measure_args`]), so this
/// runner intentionally takes no target parameter.
///
/// The argv comes verbatim from [`build_loudnorm_measure_args`] (its
/// exact shape is pinned by the builder tests): the owned `Vec<String>`
/// is converted to `OsString`s and passed as `OsStr` arguments to
/// `Command::new(ffmpeg)`, so paths with spaces need no quoting here.
/// `ffmpeg` is checked with `ffmpeg.exists()` before spawning, so a
/// missing binary deterministically yields
/// `Err("ffmpeg not found: {path}")` instead of a platform spawn-error
/// string; callers must therefore pass a path that exists (a bare
/// `"ffmpeg"` resolved only via `PATH` fails this check) -- resolve
/// first with [`resolve_ffmpeg_program`] and pass its `PathBuf`.
/// A spawn or wait failure maps to `Err("failed to run ffmpeg at ...")`, a nonzero
/// exit maps to an error carrying the last 500 bytes of stderr via
/// [`crate::ffmpeg::stderr_tail`] (empty stderr keeps the exit status
/// in the message), and a zero exit whose stderr holds no parseable
/// summary (see [`parse_loudnorm_json`]) is likewise an `Err` carrying
/// that tail. The builders take `&str`, so a non-UTF-8 `input` path is
/// an `Err` before any spawn rather than a lossy conversion. No path
/// through this function panics.
/// Unbounded; prefer the timed variant [`measure_loudnorm_with_timeout`]
/// (RUNNER-TIMEOUT-POLICY T1612 §8 P0-1).
pub fn measure_loudnorm(ffmpeg: &Path, input: &Path) -> Result<LoudnormStats, String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let input_str = input
        .to_str()
        .ok_or_else(|| format!("input path is not valid UTF-8: {}", input.display()))?;
    let args = build_loudnorm_measure_args(input_str);
    let os_args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    let output = Command::new(ffmpeg)
        .args(os_args.iter().map(|a| a.as_os_str()))
        .output()
        .map_err(|e| format!("failed to run ffmpeg at {}: {e}", ffmpeg.display()))?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        let tail = crate::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffmpeg loudnorm measure failed with {}", output.status)
        } else {
            format!(
                "ffmpeg loudnorm measure failed with {}: {tail}",
                output.status
            )
        });
    }
    parse_loudnorm_json(&stderr).ok_or_else(|| {
        let tail = crate::ffmpeg::stderr_tail(&stderr, 500);
        if tail.is_empty() {
            "ffmpeg loudnorm measure succeeded but produced no loudnorm JSON summary".to_string()
        } else {
            format!(
                "ffmpeg loudnorm measure succeeded but produced no loudnorm JSON summary in stderr: {tail}"
            )
        }
    })
}

/// Second loudnorm pass at the legacy defaults (`I=-16` / `TP=-1.5`):
/// thin wrapper over [`apply_loudnorm_with_target`] with
/// [`DEFAULT_LOUDNORM_TARGET_LUFS`] / [`DEFAULT_LOUDNORM_TRUE_PEAK_DBTP`],
/// preserving the pre-parametrization argv and error shapes exactly.
/// Callers carrying a user loudness target should use
/// [`apply_loudnorm_with_target`] (or its timed counterpart
/// [`apply_loudnorm_with_target_and_timeout_and_cancel`]) instead.
pub fn apply_loudnorm(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
) -> Result<(), String> {
    apply_loudnorm_with_target(
        ffmpeg,
        input,
        output,
        measured,
        DEFAULT_LOUDNORM_TARGET_LUFS,
        DEFAULT_LOUDNORM_TRUE_PEAK_DBTP,
    )
}

/// Target-aware second loudnorm pass, run as a subprocess: apply the
/// normalization `measured` by a first pass ([`measure_loudnorm`]) to
/// `input`, writing `output`, at the sanitized caller target
/// (`target_lufs` LUFS / `true_peak` dBTP; see
/// [`sanitize_loudnorm_target_lufs`] / [`sanitize_loudnorm_true_peak`]).
///
/// The argv comes verbatim from
/// [`build_loudnorm_apply_args_with_target`] (its exact shape is
/// pinned by the builder tests), converted from `Vec<String>` to
/// `OsString` / `OsStr` arguments as in [`measure_loudnorm`],
/// including the same deterministic `ffmpeg.exists()` pre-check
/// (`Err("ffmpeg not found: {path}")`) and non-UTF-8 `input` /
/// `output` rejection before spawning. As with [`measure_loudnorm`],
/// callers should resolve the program first with
/// [`resolve_ffmpeg_program`] rather than passing a bare `"ffmpeg"`
/// found only via `PATH`. The child is spawned with stdin and stdout
/// nulled (so an overwrite prompt from ffmpeg gets EOF instead of
/// hanging on a terminal) and stderr piped, then waited on via
/// `wait_with_output`; a spawn failure maps to
/// `Err("failed to run ffmpeg at ...")`, a wait failure to
/// `Err("failed to wait for ffmpeg at ...")`, and a nonzero exit to
/// an error carrying the last 500 bytes of stderr via
/// [`crate::ffmpeg::stderr_tail`]. A zero exit is only `Ok(())` when
/// `output` now exists as a non-empty file: a missing, empty, or
/// non-file output is an `Err` naming the path. No path through this
/// function panics.
/// Unbounded; prefer the timed targeted variant
/// [`apply_loudnorm_with_target_and_timeout_and_cancel`]
/// (RUNNER-TIMEOUT-POLICY T1612 §8 P0-1).
pub fn apply_loudnorm_with_target(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
    target_lufs: f64,
    true_peak: f64,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let input_str = input
        .to_str()
        .ok_or_else(|| format!("input path is not valid UTF-8: {}", input.display()))?;
    let output_str = output
        .to_str()
        .ok_or_else(|| format!("output path is not valid UTF-8: {}", output.display()))?;
    let args = build_loudnorm_apply_args_with_target(
        input_str,
        output_str,
        measured,
        target_lufs,
        true_peak,
    );
    let os_args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    let child = Command::new(ffmpeg)
        .args(os_args.iter().map(|a| a.as_os_str()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to run ffmpeg at {}: {e}", ffmpeg.display()))?;
    let waited = child
        .wait_with_output()
        .map_err(|e| format!("failed to wait for ffmpeg at {}: {e}", ffmpeg.display()))?;
    let stderr = String::from_utf8_lossy(&waited.stderr).into_owned();
    if !waited.status.success() {
        let tail = crate::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffmpeg loudnorm apply failed with {}", waited.status)
        } else {
            format!(
                "ffmpeg loudnorm apply failed with {}: {tail}",
                waited.status
            )
        });
    }
    match std::fs::metadata(output) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => Ok(()),
        Ok(meta) if meta.is_file() => Err(format!(
            "ffmpeg loudnorm apply produced empty output: {}",
            output.display()
        )),
        Ok(_) => Err(format!(
            "ffmpeg loudnorm apply output is not a file: {}",
            output.display()
        )),
        Err(e) => Err(format!(
            "ffmpeg loudnorm apply did not produce output {}: {e}",
            output.display()
        )),
    }
}

/// WAV variant of [`apply_loudnorm`] at the legacy defaults
/// (`I=-16` / `TP=-1.5`): thin wrapper over
/// [`apply_loudnorm_to_wav_with_target`] with
/// [`DEFAULT_LOUDNORM_TARGET_LUFS`] / [`DEFAULT_LOUDNORM_TRUE_PEAK_DBTP`],
/// preserving the pre-parametrization argv and error shapes exactly.
pub fn apply_loudnorm_to_wav(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
) -> Result<(), String> {
    apply_loudnorm_to_wav_with_target(
        ffmpeg,
        input,
        output,
        measured,
        DEFAULT_LOUDNORM_TARGET_LUFS,
        DEFAULT_LOUDNORM_TRUE_PEAK_DBTP,
    )
}

/// Target-aware WAV variant of [`apply_loudnorm_with_target`]: apply
/// the normalization `measured` by a first pass ([`measure_loudnorm`])
/// to `input`, writing the pinned `pcm_s16le` / 48 kHz WAV `output`
/// (see [`build_loudnorm_apply_wav_args_with_target`]) at the
/// sanitized caller target (`target_lufs` / `true_peak`).
///
/// Mirrors [`apply_loudnorm_with_target`] exactly apart from the argv
/// (which comes verbatim from
/// [`build_loudnorm_apply_wav_args_with_target`], including its `-y`
/// so a pre-existing scratch output is overwritten): the same
/// deterministic `ffmpeg.exists()` pre-check
/// (`Err("ffmpeg not found: {path}")`) and non-UTF-8 `input` / `output`
/// rejection before spawning -- as with [`measure_loudnorm`],
/// resolve the program first with [`resolve_ffmpeg_program`]
/// rather than passing a bare `"ffmpeg"` found only via `PATH` --
/// the same owned-`Vec<String>` to
/// `OsString` / `OsStr` conversion, and the same child setup -- stdin
/// and stdout nulled, stderr piped, waited on via `wait_with_output` --
/// with spawn failures mapping to `Err("failed to run ffmpeg at ...")`,
/// wait failures to `Err("failed to wait for ffmpeg at ...")`, and a
/// nonzero exit to an error carrying the last 500 bytes of stderr via
/// [`crate::ffmpeg::stderr_tail`]. A zero exit is only `Ok(())` when
/// `output` now exists as a non-empty file: a missing, empty, or
/// non-file output is an `Err` naming the path. No path through this
/// function panics.
/// Unbounded; prefer the timed targeted variant
/// [`apply_loudnorm_to_wav_with_target_and_timeout_and_cancel`]
/// (RUNNER-TIMEOUT-POLICY T1612 §8 P0-1).
pub fn apply_loudnorm_to_wav_with_target(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
    target_lufs: f64,
    true_peak: f64,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let input_str = input
        .to_str()
        .ok_or_else(|| format!("input path is not valid UTF-8: {}", input.display()))?;
    let output_str = output
        .to_str()
        .ok_or_else(|| format!("output path is not valid UTF-8: {}", output.display()))?;
    let args = build_loudnorm_apply_wav_args_with_target(
        input_str,
        output_str,
        measured,
        target_lufs,
        true_peak,
    );
    let os_args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    let child = Command::new(ffmpeg)
        .args(os_args.iter().map(|a| a.as_os_str()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to run ffmpeg at {}: {e}", ffmpeg.display()))?;
    let waited = child
        .wait_with_output()
        .map_err(|e| format!("failed to wait for ffmpeg at {}: {e}", ffmpeg.display()))?;
    let stderr = String::from_utf8_lossy(&waited.stderr).into_owned();
    if !waited.status.success() {
        let tail = crate::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffmpeg loudnorm apply to WAV failed with {}", waited.status)
        } else {
            format!(
                "ffmpeg loudnorm apply to WAV failed with {}: {tail}",
                waited.status
            )
        });
    }
    match std::fs::metadata(output) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => Ok(()),
        Ok(meta) if meta.is_file() => Err(format!(
            "ffmpeg loudnorm apply to WAV produced empty output: {}",
            output.display()
        )),
        Ok(_) => Err(format!(
            "ffmpeg loudnorm apply to WAV output is not a file: {}",
            output.display()
        )),
        Err(e) => Err(format!(
            "ffmpeg loudnorm apply to WAV did not produce output {}: {e}",
            output.display()
        )),
    }
}

// --- Timed loudnorm runners (RUNNER-TIMEOUT-POLICY T1612 §5/§6/§8 P0-1) ---
// Additive counterparts of the three unbounded runners above (T1514
// precedent in `crate::probe::run_ffprobe_json_with_timeout`): same argv
// builders, validation order, spawn/nonzero/output-check error shapes.
// Validation order before any spawn is exists-check, then UTF-8 checks
// (input, then output), then -- inside `crate::ffmpeg::run_command_timed`
// -- a set cancel flag, then a zero timeout; neither cancel nor zero
// spawns. Sinks follow §4.4: `measure` nulls stdout and redirects
// stderr to a helper temp file (stderr is the JSON data channel,
// whose volume is duration-proportional, so a piped-but-undrained
// stderr could block the child on a full pipe buffer while the
// parent polls `try_wait`; the wrapper reads and deletes the file
// on the success path, and the helper removes it on every error
// path), while the two `apply` passes null stdout and capture only
// the trailing stderr tail that feeds their 500-byte error string.
// The deadline inside the helper is `Instant::now().checked_add(
// timeout)`, so an overflowing timeout never expires instead of
// panicking. On timeout or cancel the child is killed and reaped
// and the call returns before any parse / output-file check, so a
// killed pass can never pass downstream validation (§3.5.3). Callers
// own the budget: §5's loudnorm formula is `loudnorm_timeout`
// (over `crate::ffmpeg::scaled_timeout`), production call sites may
// widen it with `crate::ffmpeg::effective_timeout` /
// `crate::ffmpeg::runner_timeout_override` (§3.4), and stage callers
// wrap these strings unchanged.

/// Loudnorm budget base (§5): `30 s + 6 s per media-minute`, capped.
/// Canonical value: `crate::ffmpeg::LOUDNORM_BASE_TIMEOUT` (§4.3).
pub const LOUDNORM_BASE_TIMEOUT: Duration = crate::ffmpeg::LOUDNORM_BASE_TIMEOUT;

/// Loudnorm budget rate (§5): 6 s per media-minute
/// (≈10× realtime floor; see [`loudnorm_timeout`]).
pub const LOUDNORM_PER_MEDIA_MINUTE: Duration = crate::ffmpeg::LOUDNORM_PER_MEDIA_MINUTE;

/// Loudnorm budget cap (§5): unknown duration or very long media.
pub const LOUDNORM_TIMEOUT_CAP: Duration = crate::ffmpeg::LOUDNORM_TIMEOUT_CAP;

/// The §3.2 scaled formula `clamp(base + per_media_minute *
/// media_minutes, base, cap)`, with `None` (or non-finite / `<= 0`)
/// media duration yielding `cap`. Pure and panic-free: overflow-prone
/// inputs saturate to `cap` rather than overflowing a `Duration`, and
/// the result is never zero when `base` is non-zero. Canonical home:
/// `crate::ffmpeg::scaled_timeout` (§4.3); this wrapper keeps the
/// T1620 `audio_probe` spelling working for existing callers.
pub fn scaled_timeout(
    base: Duration,
    per_media_minute: Duration,
    media_duration_secs: Option<f64>,
    cap: Duration,
) -> Duration {
    crate::ffmpeg::scaled_timeout(base, per_media_minute, media_duration_secs, cap)
}

/// §5 loudnorm budget for a known media duration: `30 s + 6 s/min`
/// clamped to `[30 s, 1800 s]`; `None` / non-finite / `<= 0` yields the
/// 1800 s cap (§3.2 unknown-duration rule). Worked examples (§5):
/// 10 min -> 90 s, 2 h -> 750 s.
pub fn loudnorm_timeout(media_duration_secs: Option<f64>) -> Duration {
    scaled_timeout(
        LOUDNORM_BASE_TIMEOUT,
        LOUDNORM_PER_MEDIA_MINUTE,
        media_duration_secs,
        LOUDNORM_TIMEOUT_CAP,
    )
}

/// `Instant::now().checked_add(timeout)`: `None` when the addition
/// overflows (huge timeouts then simply never expire, as in
/// `run_ffprobe_json_with_timeout`), never a panic. Retained from
/// the T1620 local poll loop (the shared helper now encapsulates
/// the same `checked_add`); kept pinned by the tests below.
#[allow(dead_code)]
pub(crate) fn timed_deadline(timeout: Duration) -> Option<Instant> {
    Instant::now().checked_add(timeout)
}

/// `TimedRunOpts` for one loudnorm timed pass (§4.4 sinks):
/// stdout nulled (the media / null-mux output is an argv file or the
/// null muxer), stderr per `stderr_sink`, the caller's cancel flag
/// attached when present.
fn loudnorm_timed_opts<'a>(
    timeout: Duration,
    cancel: Option<&'a AtomicBool>,
    stderr_sink: crate::ffmpeg::CaptureSink,
) -> crate::ffmpeg::TimedRunOpts<'a> {
    let opts = crate::ffmpeg::TimedRunOpts::new(timeout)
        .with_sinks(crate::ffmpeg::CaptureSink::Null, stderr_sink);
    match cancel {
        Some(flag) => opts.with_cancel(flag),
        None => opts,
    }
}

/// Read a `TempFile` stderr result lossily and remove the file
/// (success-path ownership duty, §4.2.6): a configured-but-missing
/// file (the helper returns `TempFile` paths only for temp sinks,
/// so `None` here is defensive) reads as empty stderr. A read
/// failure keeps the T1620 shape.
fn read_loudnorm_timed_stderr(file: Option<PathBuf>) -> Result<String, String> {
    let Some(path) = file else {
        return Ok(String::new());
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            return Err(format!(
                "failed to read temporary ffmpeg stderr file {}: {e}",
                path.display()
            ));
        }
    };
    let _ = std::fs::remove_file(&path);
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Format a [`crate::ffmpeg::TimedRunError`] into one loudnorm
/// runner's existing string shapes (§6): spawn -> `failed to run
/// ffmpeg at ...`; wait -> `failed to run ...` when
/// `wait_as_run_failure` (the `.output()`-shaped measure runner,
/// whose spawn+wait errors share that one string) or `failed to
/// wait for ffmpeg at ...` otherwise (the `wait_with_output` apply
/// runners); timeout -> the caller's normative §6 message; cancel
/// -> the bare `export cancelled` (§6/§7). A helper temp-file
/// creation failure arrives as `WaitFailed` carrying its context
/// and maps through the same wait arm.
fn loudnorm_timed_failure_string(
    failure: crate::ffmpeg::TimedRunError,
    ffmpeg: &Path,
    timeout_message: String,
    wait_as_run_failure: bool,
) -> String {
    use crate::ffmpeg::TimedRunError;
    match failure {
        TimedRunError::SpawnFailed(msg) => {
            format!("failed to run ffmpeg at {}: {msg}", ffmpeg.display())
        }
        TimedRunError::WaitFailed(msg) => {
            if wait_as_run_failure {
                format!("failed to run ffmpeg at {}: {msg}", ffmpeg.display())
            } else {
                format!("failed to wait for ffmpeg at {}: {msg}", ffmpeg.display())
            }
        }
        TimedRunError::Timeout(_) => timeout_message,
        TimedRunError::Cancelled => "export cancelled".to_string(),
    }
}

/// Timed, cancellable counterpart of [`measure_loudnorm`] (§8 P0-1):
/// identical validation order (exists, then UTF-8) and, after the
/// child exits, identical nonzero-exit / no-summary error shapes, but
/// stderr goes to a temp file (it is the JSON data channel) and the
/// child is killed at `timeout`. A timeout yields
/// `Err("ffmpeg loudnorm measure timed out after {timeout:?}: {input}")`
/// (§6), a set `cancel` yields `Err("export cancelled")` before spawn
/// and at every 10 ms poll (§7 precedence: cancel before deadline).
pub fn measure_loudnorm_with_timeout_and_cancel(
    ffmpeg: &Path,
    input: &Path,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<LoudnormStats, String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let input_str = input
        .to_str()
        .ok_or_else(|| format!("input path is not valid UTF-8: {}", input.display()))?;
    let args = build_loudnorm_measure_args(input_str);
    let os_args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    let opts = loudnorm_timed_opts(timeout, cancel, crate::ffmpeg::CaptureSink::TempFile);
    let waited = crate::ffmpeg::run_command_timed(ffmpeg.as_os_str(), &os_args, &opts).map_err(
        |failure| {
            loudnorm_timed_failure_string(
                failure,
                ffmpeg,
                format!(
                    "ffmpeg loudnorm measure timed out after {timeout:?}: {}",
                    input.display()
                ),
                true,
            )
        },
    )?;
    // Success path only: ownership of the stderr temp file is ours
    // (§4.2.6) -- read it whole (it is the JSON data channel) and
    // delete it before any status/parse handling.
    let stderr = read_loudnorm_timed_stderr(waited.stderr_file)?;
    if !waited.status.success() {
        let tail = crate::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffmpeg loudnorm measure failed with {}", waited.status)
        } else {
            format!(
                "ffmpeg loudnorm measure failed with {}: {tail}",
                waited.status
            )
        });
    }
    parse_loudnorm_json(&stderr).ok_or_else(|| {
        let tail = crate::ffmpeg::stderr_tail(&stderr, 500);
        if tail.is_empty() {
            "ffmpeg loudnorm measure succeeded but produced no loudnorm JSON summary".to_string()
        } else {
            format!(
                "ffmpeg loudnorm measure succeeded but produced no loudnorm JSON summary in stderr: {tail}"
            )
        }
    })
}

/// Timed counterpart of [`measure_loudnorm`] (§8 P0-1): see
/// [`measure_loudnorm_with_timeout_and_cancel`] with no cancel flag.
pub fn measure_loudnorm_with_timeout(
    ffmpeg: &Path,
    input: &Path,
    timeout: Duration,
) -> Result<LoudnormStats, String> {
    measure_loudnorm_with_timeout_and_cancel(ffmpeg, input, timeout, None)
}

/// Alias of [`measure_loudnorm_with_timeout`] under the `_timed` name.
pub fn measure_loudnorm_timed(
    ffmpeg: &Path,
    input: &Path,
    timeout: Duration,
) -> Result<LoudnormStats, String> {
    measure_loudnorm_with_timeout(ffmpeg, input, timeout)
}

/// Timed, cancellable counterpart of [`apply_loudnorm`] at the
/// legacy defaults (`I=-16` / `TP=-1.5`): thin wrapper over
/// [`apply_loudnorm_with_target_and_timeout_and_cancel`] with the
/// defaults, preserving argv, validation order, timeout/cancel
/// precedence, and error shapes exactly.
pub fn apply_loudnorm_with_timeout_and_cancel(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    apply_loudnorm_with_target_and_timeout_and_cancel(
        ffmpeg,
        input,
        output,
        measured,
        DEFAULT_LOUDNORM_TARGET_LUFS,
        DEFAULT_LOUDNORM_TRUE_PEAK_DBTP,
        timeout,
        cancel,
    )
}

/// Target-aware timed, cancellable counterpart of
/// [`apply_loudnorm_with_target`] (§8 P0-1): identical validation
/// order (exists, then UTF-8 input/output) and, after the child
/// exits, identical nonzero-exit error shapes and
/// non-empty-output requirement, but stderr is captured to its
/// trailing 64 KiB tail (which feeds the 500-byte error string) and
/// the child is killed at `timeout` before any output check. The
/// argv carries the sanitized caller target (`target_lufs` /
/// `true_peak`) via [`build_loudnorm_apply_args_with_target`]. A
/// timeout yields
/// `Err("ffmpeg loudnorm apply timed out after {timeout:?}: {input}")`
/// (§6); a set `cancel` yields `Err("export cancelled")` (§6/§7).
pub fn apply_loudnorm_with_target_and_timeout_and_cancel(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
    target_lufs: f64,
    true_peak: f64,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let input_str = input
        .to_str()
        .ok_or_else(|| format!("input path is not valid UTF-8: {}", input.display()))?;
    let output_str = output
        .to_str()
        .ok_or_else(|| format!("output path is not valid UTF-8: {}", output.display()))?;
    let args = build_loudnorm_apply_args_with_target(
        input_str,
        output_str,
        measured,
        target_lufs,
        true_peak,
    );
    let os_args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    let opts = loudnorm_timed_opts(timeout, cancel, crate::ffmpeg::CaptureSink::Capture);
    let waited = crate::ffmpeg::run_command_timed(ffmpeg.as_os_str(), &os_args, &opts).map_err(
        |failure| {
            loudnorm_timed_failure_string(
                failure,
                ffmpeg,
                format!(
                    "ffmpeg loudnorm apply timed out after {timeout:?}: {}",
                    input.display()
                ),
                false,
            )
        },
    )?;
    let stderr = String::from_utf8_lossy(&waited.stderr_tail).into_owned();
    if !waited.status.success() {
        let tail = crate::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffmpeg loudnorm apply failed with {}", waited.status)
        } else {
            format!(
                "ffmpeg loudnorm apply failed with {}: {tail}",
                waited.status
            )
        });
    }
    match std::fs::metadata(output) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => Ok(()),
        Ok(meta) if meta.is_file() => Err(format!(
            "ffmpeg loudnorm apply produced empty output: {}",
            output.display()
        )),
        Ok(_) => Err(format!(
            "ffmpeg loudnorm apply output is not a file: {}",
            output.display()
        )),
        Err(e) => Err(format!(
            "ffmpeg loudnorm apply did not produce output {}: {e}",
            output.display()
        )),
    }
}

/// Timed counterpart of [`apply_loudnorm`] (§8 P0-1): see
/// [`apply_loudnorm_with_timeout_and_cancel`] with no cancel flag.
pub fn apply_loudnorm_with_timeout(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
    timeout: Duration,
) -> Result<(), String> {
    apply_loudnorm_with_timeout_and_cancel(ffmpeg, input, output, measured, timeout, None)
}

/// Alias of [`apply_loudnorm_with_timeout`] under the `_timed` name.
pub fn apply_loudnorm_timed(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
    timeout: Duration,
) -> Result<(), String> {
    apply_loudnorm_with_timeout(ffmpeg, input, output, measured, timeout)
}

/// Timed, cancellable counterpart of [`apply_loudnorm_to_wav`] at
/// the legacy defaults (`I=-16` / `TP=-1.5`): thin wrapper over
/// [`apply_loudnorm_to_wav_with_target_and_timeout_and_cancel`] with
/// the defaults, preserving argv, validation order, timeout/cancel
/// precedence, and error shapes exactly.
pub fn apply_loudnorm_to_wav_with_timeout_and_cancel(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    apply_loudnorm_to_wav_with_target_and_timeout_and_cancel(
        ffmpeg,
        input,
        output,
        measured,
        DEFAULT_LOUDNORM_TARGET_LUFS,
        DEFAULT_LOUDNORM_TRUE_PEAK_DBTP,
        timeout,
        cancel,
    )
}

/// Target-aware timed, cancellable counterpart of
/// [`apply_loudnorm_to_wav_with_target`] (§8 P0-1): as
/// [`apply_loudnorm_with_target_and_timeout_and_cancel`] but over
/// the WAV argv (with the sanitized caller target), with the §6
/// timeout string
/// `Err("ffmpeg loudnorm apply to WAV timed out after {timeout:?}: {input}")`
/// and the untimed runner's `apply to WAV` failure shapes unchanged.
pub fn apply_loudnorm_to_wav_with_target_and_timeout_and_cancel(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
    target_lufs: f64,
    true_peak: f64,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let input_str = input
        .to_str()
        .ok_or_else(|| format!("input path is not valid UTF-8: {}", input.display()))?;
    let output_str = output
        .to_str()
        .ok_or_else(|| format!("output path is not valid UTF-8: {}", output.display()))?;
    let args = build_loudnorm_apply_wav_args_with_target(
        input_str,
        output_str,
        measured,
        target_lufs,
        true_peak,
    );
    let os_args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    let opts = loudnorm_timed_opts(timeout, cancel, crate::ffmpeg::CaptureSink::Capture);
    let waited = crate::ffmpeg::run_command_timed(ffmpeg.as_os_str(), &os_args, &opts).map_err(
        |failure| {
            loudnorm_timed_failure_string(
                failure,
                ffmpeg,
                format!(
                    "ffmpeg loudnorm apply to WAV timed out after {timeout:?}: {}",
                    input.display()
                ),
                false,
            )
        },
    )?;
    let stderr = String::from_utf8_lossy(&waited.stderr_tail).into_owned();
    if !waited.status.success() {
        let tail = crate::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffmpeg loudnorm apply to WAV failed with {}", waited.status)
        } else {
            format!(
                "ffmpeg loudnorm apply to WAV failed with {}: {tail}",
                waited.status
            )
        });
    }
    match std::fs::metadata(output) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => Ok(()),
        Ok(meta) if meta.is_file() => Err(format!(
            "ffmpeg loudnorm apply to WAV produced empty output: {}",
            output.display()
        )),
        Ok(_) => Err(format!(
            "ffmpeg loudnorm apply to WAV output is not a file: {}",
            output.display()
        )),
        Err(e) => Err(format!(
            "ffmpeg loudnorm apply to WAV did not produce output {}: {e}",
            output.display()
        )),
    }
}

/// Timed counterpart of [`apply_loudnorm_to_wav`] (§8 P0-1): see
/// [`apply_loudnorm_to_wav_with_timeout_and_cancel`] with no flag.
pub fn apply_loudnorm_to_wav_with_timeout(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
    timeout: Duration,
) -> Result<(), String> {
    apply_loudnorm_to_wav_with_timeout_and_cancel(
        ffmpeg, input, output, measured, timeout, None,
    )
}

/// Alias of [`apply_loudnorm_to_wav_with_timeout`] under `_timed`.
pub fn apply_loudnorm_to_wav_timed(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
    timeout: Duration,
) -> Result<(), String> {
    apply_loudnorm_to_wav_with_timeout(ffmpeg, input, output, measured, timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_stream_line_and_channel_count() {
        let parsed = parse_audio_stream_line(
            "  Stream #0:1[0x2](und): Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s (default)",
        )
        .expect("audio stream");
        assert_eq!(parsed.codec, "aac");
        assert_eq!(parsed.profile.as_deref(), Some("LC"));
        assert_eq!(parsed.sample_rate, 48000);
        assert_eq!(parsed.channels, 2);
        assert_eq!(parsed.sample_format, "fltp");
        assert_eq!(parsed.bitrate_kbps, Some(128));

        let pcm = parse_audio_stream_line(
            "  Stream #0:0: Audio: pcm_s16le, 44100 Hz, 2 channels, s16, 1411 kb/s",
        )
        .expect("pcm stream");
        assert_eq!(pcm.profile, None);
        assert_eq!(pcm.channels, 2);
        assert_eq!(pcm.sample_format, "s16");

        assert_eq!(channel_count("5.1"), 6);
        assert_eq!(channel_count("mono"), 1);
        assert_eq!(channel_count("weird"), 0);
    }

    #[test]
    fn channel_layout_label_table_all_branches() {
        let table: [(u32, &str); 11] = [
            (0, "unknown"),
            (1, "mono"),
            (2, "stereo"),
            (3, "2.1"),
            (4, "3.1"),
            (5, "4.0"),
            (6, "5.1"),
            (7, "6.1"),
            (8, "7.1"),
            (9, "custom"),
            (u32::MAX, "custom"),
        ];
        for (channels, label) in table {
            assert_eq!(channel_layout_label(channels), label, "channels={channels}");
        }
    }

    #[test]
    fn is_surround_boundary() {
        assert!(!is_surround(0));
        assert!(!is_surround(1));
        assert!(!is_surround(2));
        assert!(!is_surround(5));
        assert!(is_surround(6));
        assert!(is_surround(7));
        assert!(is_surround(8));
        // Above the canonical table the label is "custom", but the count
        // is still surround by the >= 6 rule.
        assert!(is_surround(9));
        assert!(is_surround(u32::MAX));
    }

    fn stream_with_channels(channels: u32) -> ParsedAudioStream {
        ParsedAudioStream {
            codec: "aac".to_string(),
            profile: Some("LC".to_string()),
            sample_rate: 48000,
            channels,
            sample_format: "fltp".to_string(),
            bitrate_kbps: Some(128),
        }
    }

    #[test]
    fn layout_label_for_stream_uses_channels() {
        // Precedence: `channels` is the stream's only layout source, so it
        // alone decides the label regardless of codec/profile/format.
        assert_eq!(layout_label_for_stream(&stream_with_channels(0)), "unknown");
        assert_eq!(layout_label_for_stream(&stream_with_channels(1)), "mono");
        assert_eq!(layout_label_for_stream(&stream_with_channels(2)), "stereo");
        assert_eq!(layout_label_for_stream(&stream_with_channels(6)), "5.1");
        assert_eq!(layout_label_for_stream(&stream_with_channels(8)), "7.1");
        assert_eq!(layout_label_for_stream(&stream_with_channels(12)), "custom");

        let misleading = ParsedAudioStream {
            codec: "stereo".to_string(),
            profile: Some("mono".to_string()),
            sample_format: "5.1".to_string(),
            ..stream_with_channels(6)
        };
        assert_eq!(layout_label_for_stream(&misleading), "5.1");
    }

    #[test]
    fn layout_label_for_stream_matches_parsed_lines() {
        let surround = parse_audio_stream_line(
            "  Stream #0:1: Audio: ac3, 48000 Hz, 5.1, fltp, 640 kb/s",
        )
        .expect("5.1 stream");
        assert_eq!(surround.channels, 6);
        assert_eq!(layout_label_for_stream(&surround), "5.1");
        assert!(is_surround(surround.channels));

        let stereo = parse_audio_stream_line(
            "  Stream #0:0: Audio: pcm_s16le, 44100 Hz, 2 channels, s16, 1411 kb/s",
        )
        .expect("pcm stream");
        assert_eq!(layout_label_for_stream(&stereo), "stereo");
        assert!(!is_surround(stereo.channels));

        // Unrecognized layout text parses to 0 channels -> "unknown".
        let weird = parse_audio_stream_line(
            "  Stream #0:2: Audio: aac, 48000 Hz, weird, fltp, 128 kb/s",
        )
        .expect("weird-layout stream");
        assert_eq!(weird.channels, 0);
        assert_eq!(layout_label_for_stream(&weird), "unknown");
    }

    #[test]
    fn build_loudnorm_args_fragment() {
        assert_eq!(loudnorm_args(), ["-af", "loudnorm=print_format=json"]);
        assert_eq!(
            build_loudnorm_args(),
            vec!["-af".to_string(), "loudnorm=print_format=json".to_string()]
        );
    }

    #[test]
    fn parse_loudnorm_json_embedded_in_noisy_stderr() {
        let stderr = "\
ffmpeg version 6.1 Copyright (c) 2000-2023 the FFmpeg developers\n\
  built with gcc 13 (Rev2, Built by MSYS2 project)\n\
Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'input.mp4':\n\
  Duration: 00:00:30.00, start: 0.000000, bitrate: 1200 kb/s\n\
  Stream #0:0: Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s (default)\n\
Stream mapping:\n\
  Stream #0:0 -> #0:0 (aac (native) -> pcm_s16le (native))\n\
[Parsed_loudnorm_0 @ 0x000001f2a4b0] \n\
{\n\
    \"input_i\": -23.5,\n\
    \"input_tp\": -3.25,\n\
    \"input_lra\": 7.5,\n\
    \"input_thresh\": -33.75,\n\
    \"output_i\": -16.0,\n\
    \"output_tp\": -1.0,\n\
    \"output_lra\": 6.0,\n\
    \"output_thresh\": -26.25,\n\
    \"normalization_type\": \"dynamic\",\n\
    \"target_offset\": 0.25\n\
}\n\
size=   65536kB time=00:00:30.00 bitrate=17895.7kbits/s speed= 120x\n";
        let stats = parse_loudnorm_json(stderr).expect("loudnorm summary");
        assert_eq!(
            stats,
            LoudnormStats {
                input_i: -23.5,
                input_tp: -3.25,
                input_lra: 7.5,
                input_thresh: -33.75,
                target_offset: 0.25,
            }
        );
    }

    #[test]
    fn parse_loudnorm_json_missing_field_is_none() {
        // `target_offset` absent: a missing field rejects the whole parse.
        let stderr = r#"{
    "input_i": -23.5,
    "input_tp": -3.25,
    "input_lra": 7.5,
    "input_thresh": -33.75,
    "output_i": -16.0
}"#;
        assert_eq!(parse_loudnorm_json(stderr), None);
        assert_eq!(parse_loudnorm_json("{}"), None);
        assert_eq!(parse_loudnorm_json("no json at all"), None);
        assert_eq!(parse_loudnorm_json(""), None);
    }

    #[test]
    fn parse_loudnorm_json_malformed_braces_is_none() {
        // Truncated block: no closing brace at all.
        let truncated = "noise {\n    \"input_i\": -23.5,\n    \"input_tp\": -3.25\n";
        assert_eq!(parse_loudnorm_json(truncated), None);
        // One `}` too many: backward depth never / no longer matches the
        // opening brace of a balanced object.
        let extra_close = "{\"input_i\": -23.5, \"input_tp\": -3.25, \"input_lra\": 7.5, \
            \"input_thresh\": -33.75, \"target_offset\": 0.25}}\n";
        assert_eq!(parse_loudnorm_json(extra_close), None);
        // Balanced braces but not valid JSON inside.
        assert_eq!(parse_loudnorm_json("{input_i: -23.5}"), None);
    }

    #[test]
    fn parse_loudnorm_json_string_numbers_accepted() {
        // Real ffmpeg `print_format=json` emits these fields as JSON
        // strings, not numbers; quoted numerics parse to the same values
        // as their JSON-number counterparts in the embedded test above.
        let stderr = r#"{
    "input_i": "-23.5",
    "input_tp": "-3.25",
    "input_lra": "7.5",
    "input_thresh": "-33.75",
    "target_offset": "0.25"
}"#;
        let expected = LoudnormStats {
            input_i: -23.5,
            input_tp: -3.25,
            input_lra: 7.5,
            input_thresh: -33.75,
            target_offset: 0.25,
        };
        assert_eq!(parse_loudnorm_json(stderr), Some(expected));

        // Surrounding whitespace in a numeric string is trimmed away.
        let padded = stderr.replace("\"-23.5\"", "\"  -23.5  \"");
        assert_eq!(parse_loudnorm_json(&padded), Some(expected));

        // Mixed shapes in one block: each field is extracted independently
        // as a JSON number or a numeric string.
        let mixed = r#"{
    "input_i": -23.5,
    "input_tp": "-3.25",
    "input_lra": 7.5,
    "input_thresh": "-33.75",
    "target_offset": 0.25
}"#;
        assert_eq!(parse_loudnorm_json(mixed), Some(expected));
    }

    #[test]
    fn parse_loudnorm_json_invalid_string_numbers_rejected() {
        // Quoted but non-numeric / non-finite values -- and non-number,
        // non-string JSON types -- still reject the whole parse. Each bad
        // value is substituted for `input_i`; the other fields stay valid.
        for bad in [
            "\"\"",
            "\"   \"",
            "\"abc\"",
            "\"not-a-number\"",
            "\"NaN\"",
            "\"inf\"",
            "\"-infinity\"",
            "true",
            "null",
            "[-23.5]",
            "{\"value\": -23.5}",
        ] {
            let stderr = format!(
                r#"{{"input_i": {bad}, "input_tp": -3.25, "input_lra": 7.5, "input_thresh": -33.75, "target_offset": 0.25}}"#
            );
            assert_eq!(
                parse_loudnorm_json(&stderr),
                None,
                "bad input_i={bad} must reject"
            );
        }
    }

    #[test]
    fn parse_loudnorm_json_real_ffmpeg_6_1_1_string_fixture() {
        // Realistic ffmpeg 6.1.1 `loudnorm=print_format=json` stderr, fed
        // whole to the parser as `measure_loudnorm` does: banner / input /
        // stream-mapping noise, the `[Parsed_loudnorm_0 @ ...]` header, a
        // JSON block whose measured values are all strings (`"0.42"`
        // included), then trailing progress and `[Parsed_loudnorm_0 ...]`
        // noise lines with no braces after the closing `}` the backward
        // scan starts from.
        let stderr = r#"ffmpeg version 6.1.1 Copyright (c) 2000-2023 the FFmpeg developers
  built with gcc 13.2.0
Input #0, wav, from 'mix.wav':
  Duration: 00:00:30.00, bitrate: 1536 kb/s
  Stream #0:0: Audio: pcm_s16le, 48000 Hz, stereo, s16, 1536 kb/s
Stream mapping:
  Stream #0:0 -> #0:0 (pcm_s16le (native) -> pcm_s16le (native))
Press [q] to stop, [?] for help
[Parsed_loudnorm_0 @ 0x0000021a3b4c5d60]
{
    "input_i" : "-21.76",
    "input_tp" : "-3.12",
    "input_lra" : "6.30",
    "input_thresh" : "-32.31",
    "output_i" : "-16.00",
    "output_tp" : "-1.50",
    "output_lra" : "5.40",
    "output_thresh" : "-26.11",
    "normalization_type" : "dynamic",
    "target_offset" : "0.42"
}
size=N/A time=00:00:30.00 bitrate=N/A speed=  87x
[Parsed_loudnorm_0 @ 0x0000021a3b4c5d60] trailing noise without braces
"#;
        assert_eq!(
            parse_loudnorm_json(stderr),
            Some(LoudnormStats {
                input_i: -21.76,
                input_tp: -3.12,
                input_lra: 6.30,
                input_thresh: -32.31,
                target_offset: 0.42,
            })
        );
    }

    #[test]
    fn parse_loudnorm_json_last_block_wins() {
        let stderr = "\
[Parsed_loudnorm_0 @ 0xaaaa] \n\
{\n\
    \"input_i\": -10.5,\n\
    \"input_tp\": -1.5,\n\
    \"input_lra\": 3.5,\n\
    \"input_thresh\": -20.5,\n\
    \"target_offset\": -0.5\n\
}\n\
[Parsed_loudnorm_0 @ 0xaaaa] \n\
{\n\
    \"input_i\": -23.5,\n\
    \"input_tp\": -3.25,\n\
    \"input_lra\": 7.5,\n\
    \"input_thresh\": -33.75,\n\
    \"target_offset\": 0.25\n\
}\n\
trailing progress line without braces\n";
        let stats = parse_loudnorm_json(stderr).expect("last loudnorm block");
        assert_eq!(stats.input_i, -23.5);
        assert_eq!(stats.input_tp, -3.25);
        assert_eq!(stats.input_lra, 7.5);
        assert_eq!(stats.input_thresh, -33.75);
        assert_eq!(stats.target_offset, 0.25);

        // A later (incomplete) block shadows an earlier valid one: no
        // fallback to the earlier block.
        let shadowed = format!("{stderr}{{}}");
        assert_eq!(parse_loudnorm_json(&shadowed), None);
    }

    fn sample_stats() -> LoudnormStats {
        LoudnormStats {
            input_i: -23.5,
            input_tp: -3.25,
            input_lra: 7.5,
            input_thresh: -33.75,
            target_offset: 0.25,
        }
    }

    #[test]
    fn loudnorm_stats_serializing_matches_probe_shim_keys() {
        // T1759: derived `Serialize` must reproduce the `probe.rs`
        // `serialize_loudness_option` shim (T1695) output byte-for-byte:
        // the five snake_case loudnorm keys verbatim, in shim order.
        // No `#[serde(rename)]` is needed -- the field names already
        // are those keys. Distinct values per field (the probe shim
        // test's values) so a swapped mapping cannot pass. The shim
        // itself stays in `probe.rs` until the follow-up sweep removes
        // it; this test pins the parity that makes that removal safe.
        let stats = LoudnormStats {
            input_i: -23.0,
            input_tp: -1.5,
            input_lra: 7.0,
            input_thresh: -33.0,
            target_offset: 0.5,
        };
        let value = serde_json::to_value(&stats).expect("stats serialize");
        assert_eq!(
            value,
            serde_json::json!({
                "input_i": -23.0,
                "input_tp": -1.5,
                "input_lra": 7.0,
                "input_thresh": -33.0,
                "target_offset": 0.5,
            })
        );
        // Exact key set (order-independent): no extra or missing keys.
        let keys: std::collections::BTreeSet<&str> = value
            .as_object()
            .expect("stats serialize to a JSON object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            std::collections::BTreeSet::from([
                "input_i",
                "input_tp",
                "input_lra",
                "input_thresh",
                "target_offset",
            ])
        );
        // Direct serialization emits fields in declaration order,
        // the shim's order, byte-for-byte.
        assert_eq!(
            serde_json::to_string(&stats).expect("stats serialize to string"),
            r#"{"input_i":-23.0,"input_tp":-1.5,"input_lra":7.0,"input_thresh":-33.0,"target_offset":0.5}"#
        );
    }

    #[test]
    fn fmt_f64_four_decimal_places_trimmed() {
        assert_eq!(fmt_f64(-23.5), "-23.5");
        assert_eq!(fmt_f64(-3.25), "-3.25");
        assert_eq!(fmt_f64(7.5), "7.5");
        assert_eq!(fmt_f64(-33.75), "-33.75");
        assert_eq!(fmt_f64(0.25), "0.25");
        // Trailing zeros and the bare dot they leave behind are removed.
        assert_eq!(fmt_f64(-16.0), "-16");
        assert_eq!(fmt_f64(11.0), "11");
        assert_eq!(fmt_f64(-1.5), "-1.5");
        assert_eq!(fmt_f64(0.0), "0");
        // Rounds to four places like `{:.4}`; a zero result drops any sign.
        assert_eq!(fmt_f64(1.234567), "1.2346");
        assert_eq!(fmt_f64(-10.5), "-10.5");
        assert_eq!(fmt_f64(-0.00001), "0");
    }

    #[test]
    fn build_loudnorm_measure_args_exact_argv() {
        let args = build_loudnorm_measure_args("input.wav");
        assert_eq!(
            args,
            vec![
                "-hide_banner".to_string(),
                "-protocol_whitelist".to_string(),
                "file".to_string(),
                "-i".to_string(),
                "input.wav".to_string(),
                "-af".to_string(),
                "loudnorm=print_format=json".to_string(),
                "-f".to_string(),
                "null".to_string(),
                "-".to_string(),
            ]
        );
        // T858 pattern: the whitelist pair sits immediately before `-i`.
        let i_pos = args.iter().position(|a| a == "-i").expect("-i");
        assert_eq!(args[i_pos - 2], "-protocol_whitelist");
        assert_eq!(args[i_pos - 1], "file");
        // The `-af` fragment is the T1014 `loudnorm_args` verbatim.
        let af_pos = args.iter().position(|a| a == "-af").expect("-af");
        assert_eq!(args[af_pos + 1], "loudnorm=print_format=json");
    }

    #[test]
    fn build_loudnorm_apply_args_exact_argv_for_sample_stats() {
        let args = build_loudnorm_apply_args("input.wav", "output.wav", &sample_stats());
        assert_eq!(
            args,
            vec![
                "-hide_banner".to_string(),
                "-protocol_whitelist".to_string(),
                "file".to_string(),
                "-i".to_string(),
                "input.wav".to_string(),
                "-af".to_string(),
                "loudnorm=I=-16:TP=-1.5:LRA=11:measured_I=-23.5:measured_TP=-3.25:\
                 measured_LRA=7.5:measured_thresh=-33.75:offset=0.25:linear=true"
                    .to_string(),
                "output.wav".to_string(),
            ]
        );
        // T858 pattern: the whitelist pair sits immediately before `-i`.
        let i_pos = args.iter().position(|a| a == "-i").expect("-i");
        assert_eq!(args[i_pos - 2], "-protocol_whitelist");
        assert_eq!(args[i_pos - 1], "file");
    }

    #[test]
    fn build_loudnorm_apply_args_contains_measured_fields() {
        let args = build_loudnorm_apply_args("in.mov", "out.m4a", &sample_stats());
        let joined = args.join(" ");
        for fragment in [
            "measured_I=-23.5",
            "measured_TP=-3.25",
            "measured_LRA=7.5",
            "measured_thresh=-33.75",
            "offset=0.25",
            "linear=true",
            "loudnorm=I=-16:TP=-1.5:LRA=11:",
        ] {
            assert!(joined.contains(fragment), "{fragment} missing from {joined}");
        }

        // Distinct values per field, so a swapped mapping cannot pass:
        // every `LoudnormStats` field lands in its own filter slot.
        let distinct = LoudnormStats {
            input_i: -20.25,
            input_tp: -2.75,
            input_lra: 9.5,
            input_thresh: -31.25,
            target_offset: -1.5,
        };
        let args = build_loudnorm_apply_args("a.wav", "b.wav", &distinct);
        let af_pos = args.iter().position(|a| a == "-af").expect("-af");
        assert_eq!(
            args[af_pos + 1],
            "loudnorm=I=-16:TP=-1.5:LRA=11:measured_I=-20.25:measured_TP=-2.75:\
             measured_LRA=9.5:measured_thresh=-31.25:offset=-1.5:linear=true"
        );
    }

    #[test]
    fn build_loudnorm_apply_wav_args_exact_argv_for_sample_stats() {
        let args =
            build_loudnorm_apply_wav_args("mixdown.wav", "loudnorm.wav", &sample_stats());
        assert_eq!(
            args,
            vec![
                "-hide_banner".to_string(),
                "-y".to_string(),
                "-protocol_whitelist".to_string(),
                "file".to_string(),
                "-i".to_string(),
                "mixdown.wav".to_string(),
                "-af".to_string(),
                "loudnorm=I=-16:TP=-1.5:LRA=11:measured_I=-23.5:measured_TP=-3.25:\
                 measured_LRA=7.5:measured_thresh=-33.75:offset=0.25:linear=true,\
                 aresample=48000"
                    .to_string(),
                "-c:a".to_string(),
                "pcm_s16le".to_string(),
                "-f".to_string(),
                "wav".to_string(),
                "loudnorm.wav".to_string(),
            ]
        );
        // `-y` is the second element, immediately after `-hide_banner`
        // and before the `-i` pair, so a pre-existing output is
        // overwritten without an interactive prompt.
        assert_eq!(args[1], "-y");
        let i_pos = args.iter().position(|a| a == "-i").expect("-i");
        assert!(i_pos > 2, "-y must precede -i: {args:?}");
        assert_eq!(args[i_pos - 2], "-protocol_whitelist");
        assert_eq!(args[i_pos - 1], "file");
        // The 48 kHz resample follows the loudnorm filter (which would
        // otherwise emit 192 kHz), and the tail pins PCM WAV output.
        let af_pos = args.iter().position(|a| a == "-af").expect("-af");
        assert!(
            args[af_pos + 1].ends_with("linear=true,aresample=48000"),
            "filter was: {}",
            args[af_pos + 1]
        );
        assert_eq!(args[af_pos + 2], "-c:a");
        assert_eq!(args[af_pos + 3], "pcm_s16le");
        assert_eq!(args[af_pos + 4], "-f");
        assert_eq!(args[af_pos + 5], "wav");
    }

    #[test]
    fn build_loudnorm_apply_wav_args_distinct_values_map_to_filter_slots() {
        // Distinct values per field, so a swapped mapping cannot pass:
        // every `LoudnormStats` field lands in its own filter slot,
        // exactly as in the shared filter behind
        // `build_loudnorm_apply_args`, with the resample appended.
        let distinct = LoudnormStats {
            input_i: -20.25,
            input_tp: -2.75,
            input_lra: 9.5,
            input_thresh: -31.25,
            target_offset: -1.5,
        };
        let args = build_loudnorm_apply_wav_args("a.wav", "b.wav", &distinct);
        let af_pos = args.iter().position(|a| a == "-af").expect("-af");
        assert_eq!(
            args[af_pos + 1],
            "loudnorm=I=-16:TP=-1.5:LRA=11:measured_I=-20.25:measured_TP=-2.75:\
             measured_LRA=9.5:measured_thresh=-31.25:offset=-1.5:linear=true,\
             aresample=48000"
        );
        let apply_args = build_loudnorm_apply_args("a.wav", "b.wav", &distinct);
        let apply_af_pos = apply_args.iter().position(|a| a == "-af").expect("-af");
        assert_eq!(
            args[af_pos + 1],
            format!("{},aresample=48000", apply_args[apply_af_pos + 1])
        );
        assert_eq!(
            args[af_pos + 2..].to_vec(),
            vec![
                "-c:a".to_string(),
                "pcm_s16le".to_string(),
                "-f".to_string(),
                "wav".to_string(),
                "b.wav".to_string(),
            ]
        );
    }

    #[test]
    fn sanitize_loudnorm_targets_clamp_finite_and_fallback_non_finite() {
        // Defaults are the OLD hardcoded apply targets, not the
        // inspector's `-14` / normalize `-1.0`.
        assert_eq!(DEFAULT_LOUDNORM_TARGET_LUFS, -16.0);
        assert_eq!(DEFAULT_LOUDNORM_TRUE_PEAK_DBTP, -1.5);

        // Target LUFS: finite saturates into -40..=-5 (the inspector
        // custom-target bounds); interior values pass through.
        for (value, expected) in [
            (-14.0, -14.0),
            (-16.0, -16.0),
            (-23.0, -23.0),
            (-40.0, -40.0),
            (-5.0, -5.0),
            (-100.0, MIN_LOUDNORM_TARGET_LUFS),
            (0.0, MAX_LOUDNORM_TARGET_LUFS),
            (42.0, MAX_LOUDNORM_TARGET_LUFS),
        ] {
            assert_eq!(
                sanitize_loudnorm_target_lufs(value),
                expected,
                "target_lufs={value}"
            );
        }
        // Non-finite target falls back to the legacy -16.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(sanitize_loudnorm_target_lufs(bad), -16.0, "target={bad}");
        }

        // True peak: finite saturates into -3..=0 dBTP.
        for (value, expected) in [
            (-1.5, -1.5),
            (-1.0, -1.0),
            (-3.0, -3.0),
            (0.0, 0.0),
            (-99.0, MIN_LOUDNORM_TRUE_PEAK_DBTP),
            (3.0, MAX_LOUDNORM_TRUE_PEAK_DBTP),
        ] {
            assert_eq!(
                sanitize_loudnorm_true_peak(value),
                expected,
                "true_peak={value}"
            );
        }
        // Non-finite true peak falls back to the legacy -1.5.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(sanitize_loudnorm_true_peak(bad), -1.5, "true_peak={bad}");
        }
    }

    #[test]
    fn loudnorm_apply_filter_with_target_golden_custom_target() {
        // T2717 golden: the native inspector's streaming target -14
        // (with its -1.0 dBTP normalize ceiling as TP) renders as
        // `I=-14:TP=-1`, LRA stays fixed, measured_* / offset replay
        // the sample stats field-for-field.
        assert_eq!(
            loudnorm_apply_filter_with_target(&sample_stats(), -14.0, -1.0),
            "loudnorm=I=-14:TP=-1:LRA=11:measured_I=-23.5:measured_TP=-3.25:\
             measured_LRA=7.5:measured_thresh=-33.75:offset=0.25:linear=true"
        );
        // Fractional targets render through the same fmt_f64 trim.
        assert_eq!(
            loudnorm_apply_filter_with_target(&sample_stats(), -18.5, -2.25),
            "loudnorm=I=-18.5:TP=-2.25:LRA=11:measured_I=-23.5:measured_TP=-3.25:\
             measured_LRA=7.5:measured_thresh=-33.75:offset=0.25:linear=true"
        );
    }

    #[test]
    fn loudnorm_apply_filter_with_target_sanitizes_into_string() {
        // Garbage never reaches the filter string: out-of-range
        // finite values saturate, non-finite fall back to legacy.
        let cases: [(f64, f64, &str); 3] = [
            (f64::NAN, f64::INFINITY, "loudnorm=I=-16:TP=-1.5:LRA=11:"),
            (-100.0, -99.0, "loudnorm=I=-40:TP=-3:LRA=11:"),
            (0.0, 3.0, "loudnorm=I=-5:TP=0:LRA=11:"),
        ];
        for (target, tp, prefix) in cases {
            let filter = loudnorm_apply_filter_with_target(&sample_stats(), target, tp);
            assert!(
                filter.starts_with(prefix),
                "target={target} tp={tp} filter={filter} must start {prefix}"
            );
        }
    }

    #[test]
    fn targeted_builders_golden_custom_target() {
        // WAV builder, exact argv at -14 / -1.0: only I=/TP= differ
        // from the legacy golden; `-y`, resample, and the PCM/WAV
        // pin are unchanged.
        let args = build_loudnorm_apply_wav_args_with_target(
            "mixdown.wav",
            "loudnorm.wav",
            &sample_stats(),
            -14.0,
            -1.0,
        );
        assert_eq!(
            args,
            vec![
                "-hide_banner".to_string(),
                "-y".to_string(),
                "-protocol_whitelist".to_string(),
                "file".to_string(),
                "-i".to_string(),
                "mixdown.wav".to_string(),
                "-af".to_string(),
                "loudnorm=I=-14:TP=-1:LRA=11:measured_I=-23.5:measured_TP=-3.25:\
                 measured_LRA=7.5:measured_thresh=-33.75:offset=0.25:linear=true,\
                 aresample=48000"
                    .to_string(),
                "-c:a".to_string(),
                "pcm_s16le".to_string(),
                "-f".to_string(),
                "wav".to_string(),
                "loudnorm.wav".to_string(),
            ]
        );

        // Non-WAV builder shares the same targeted filter core.
        let args = build_loudnorm_apply_args_with_target(
            "input.wav",
            "output.wav",
            &sample_stats(),
            -14.0,
            -1.0,
        );
        let af_pos = args.iter().position(|a| a == "-af").expect("-af");
        assert_eq!(
            args[af_pos + 1],
            "loudnorm=I=-14:TP=-1:LRA=11:measured_I=-23.5:measured_TP=-3.25:\
             measured_LRA=7.5:measured_thresh=-33.75:offset=0.25:linear=true"
        );
    }

    #[test]
    fn legacy_wrappers_preserve_default_targets_byte_for_byte() {
        // The old signatures delegate with (-16, -1.5): builders and
        // filter must be identical to the targeted variants at the
        // defaults (the pre-existing goldens above pin the literal
        // legacy strings those wrappers produce).
        let stats = sample_stats();
        assert_eq!(
            loudnorm_apply_filter(&stats),
            loudnorm_apply_filter_with_target(
                &stats,
                DEFAULT_LOUDNORM_TARGET_LUFS,
                DEFAULT_LOUDNORM_TRUE_PEAK_DBTP,
            )
        );
        assert_eq!(
            loudnorm_apply_filter(&stats),
            loudnorm_apply_filter_with_target(&stats, -16.0, -1.5)
        );
        assert!(
            loudnorm_apply_filter(&stats).starts_with("loudnorm=I=-16:TP=-1.5:LRA=11:")
        );
        assert_eq!(
            build_loudnorm_apply_args("in.wav", "out.wav", &stats),
            build_loudnorm_apply_args_with_target("in.wav", "out.wav", &stats, -16.0, -1.5)
        );
        assert_eq!(
            build_loudnorm_apply_wav_args("in.wav", "out.wav", &stats),
            build_loudnorm_apply_wav_args_with_target("in.wav", "out.wav", &stats, -16.0, -1.5)
        );
    }

    // Runner tests cover only deterministic offline error paths: the
    // argv each runner spawns with is pinned by the builder tests
    // above (`build_loudnorm_measure_args_exact_argv` /
    // `build_loudnorm_apply_args_exact_argv_for_sample_stats`), and no
    // test here needs a real ffmpeg binary or media file.

    #[test]
    fn measure_loudnorm_missing_ffmpeg_is_not_found_error() {
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1230");
        let err = measure_loudnorm(missing, std::path::Path::new("input.wav"))
            .expect_err("missing ffmpeg must fail");
        assert!(err.contains("not found"), "error was: {err}");
        assert!(
            err.contains("definitely-missing-ffmpeg-t1230"),
            "error was: {err}"
        );
    }

    #[test]
    fn apply_loudnorm_missing_ffmpeg_is_not_found_error() {
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1230");
        let err = apply_loudnorm(
            missing,
            std::path::Path::new("input.wav"),
            std::path::Path::new("output.wav"),
            &sample_stats(),
        )
        .expect_err("missing ffmpeg must fail");
        assert!(err.contains("not found"), "error was: {err}");
        assert!(
            err.contains("definitely-missing-ffmpeg-t1230"),
            "error was: {err}"
        );
    }

    #[test]
    fn apply_loudnorm_to_wav_missing_ffmpeg_is_not_found_error() {
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1230");
        let err = apply_loudnorm_to_wav(
            missing,
            std::path::Path::new("mixdown.wav"),
            std::path::Path::new("loudnorm.wav"),
            &sample_stats(),
        )
        .expect_err("missing ffmpeg must fail");
        assert!(err.contains("not found"), "error was: {err}");
        assert!(
            err.contains("definitely-missing-ffmpeg-t1230"),
            "error was: {err}"
        );
    }

    #[test]
    fn targeted_runners_missing_ffmpeg_is_not_found_error() {
        // Targeted variants share the legacy runners' deterministic
        // exists-check (before any spawn / sanitize-visible work):
        // a missing binary fails identically, custom target or not.
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t2717");
        for err in [
            apply_loudnorm_to_wav_with_target(
                missing,
                std::path::Path::new("mixdown.wav"),
                std::path::Path::new("loudnorm.wav"),
                &sample_stats(),
                -14.0,
                -1.0,
            )
            .expect_err("missing ffmpeg must fail (untimed targeted)"),
            apply_loudnorm_to_wav_with_target_and_timeout_and_cancel(
                missing,
                std::path::Path::new("mixdown.wav"),
                std::path::Path::new("loudnorm.wav"),
                &sample_stats(),
                -14.0,
                -1.0,
                Duration::ZERO,
                None,
            )
            .expect_err("missing ffmpeg must fail before zero timeout (timed targeted)"),
        ] {
            assert!(err.contains("not found"), "error was: {err}");
            assert!(
                err.contains("definitely-missing-ffmpeg-t2717"),
                "error was: {err}"
            );
        }
        // A set cancel also loses to the exists-check on the timed
        // targeted runner, exactly as on the legacy timed runner.
        let cancelled = AtomicBool::new(true);
        let err = apply_loudnorm_to_wav_with_target_and_timeout_and_cancel(
            missing,
            std::path::Path::new("mixdown.wav"),
            std::path::Path::new("loudnorm.wav"),
            &sample_stats(),
            -14.0,
            -1.0,
            Duration::from_secs(5),
            Some(&cancelled),
        )
        .expect_err("missing ffmpeg must fail before cancel check");
        assert_eq!(err, format!("ffmpeg not found: {}", missing.display()));
    }

    #[test]
    fn loudnorm_runners_directory_as_ffmpeg_is_spawn_error() {
        // "." exists, so it passes the `exists()` pre-check, but a
        // directory cannot be spawned as a program on any platform:
        // both runners must map that to a spawn error, not panic.
        let not_a_binary = std::path::Path::new(".");
        let measure_err = measure_loudnorm(not_a_binary, std::path::Path::new("input.wav"))
            .expect_err("directory ffmpeg must fail to spawn");
        assert!(
            measure_err.contains("failed to run ffmpeg"),
            "error was: {measure_err}"
        );
        let apply_err = apply_loudnorm(
            not_a_binary,
            std::path::Path::new("input.wav"),
            std::path::Path::new("output.wav"),
            &sample_stats(),
        )
        .expect_err("directory ffmpeg must fail to spawn");
        assert!(
            apply_err.contains("failed to run ffmpeg"),
            "error was: {apply_err}"
        );
        let wav_err = apply_loudnorm_to_wav(
            not_a_binary,
            std::path::Path::new("mixdown.wav"),
            std::path::Path::new("loudnorm.wav"),
            &sample_stats(),
        )
        .expect_err("directory ffmpeg must fail to spawn");
        assert!(
            wav_err.contains("failed to run ffmpeg"),
            "error was: {wav_err}"
        );
    }

    // Resolver tests use the injected pure core
    // (`resolve_ffmpeg_with` / `resolve_ffmpeg_in_dirs`) with fake
    // files in temp dirs, so no test mutates the process
    // environment or needs a real ffmpeg on `PATH`. The public
    // wrapper is exercised only through its deterministic explicit
    // tier, whose result is decided before the env/`PATH` tiers.

    fn fake_ffmpeg_dir(label: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "openreel-audio-probe-t1471-{}-{label}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create fake ffmpeg dir");
        dir
    }

    fn write_fake_file(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create fake ffmpeg parent dir");
        }
        std::fs::write(path, b"fake ffmpeg").expect("write fake ffmpeg file");
    }

    fn remove_fake_dir(dir: &Path) {
        std::fs::remove_dir_all(dir).expect("remove fake ffmpeg dir");
    }

    #[test]
    fn resolve_ffmpeg_with_explicit_file_verbatim_missing_and_directory_err() {
        let dir = fake_ffmpeg_dir("explicit");
        let file = dir.join("ffmpeg");
        write_fake_file(&file);

        // Existing file: verbatim clone, through both the pure
        // core and the public wrapper.
        assert_eq!(
            resolve_ffmpeg_with(Some(&file), None, &[], &[]),
            Ok(file.clone())
        );
        assert_eq!(resolve_ffmpeg_program(Some(&file)), Ok(file.clone()));

        // Missing: Err naming the path, with no fall-through even
        // though `dirs` contains a usable ffmpeg.
        let missing = dir.join("no-such-ffmpeg");
        let expected = format!("ffmpeg not found: {}", missing.display());
        assert_eq!(
            resolve_ffmpeg_with(Some(&missing), None, &[dir.clone()], &[]),
            Err(expected.clone())
        );
        assert_eq!(resolve_ffmpeg_program(Some(&missing)), Err(expected));

        // Exists but is a directory, not a file: same Err naming.
        let expected_dir = format!("ffmpeg not found: {}", dir.display());
        assert_eq!(
            resolve_ffmpeg_with(Some(&dir), None, &[dir.clone()], &[]),
            Err(expected_dir.clone())
        );
        assert_eq!(resolve_ffmpeg_program(Some(&dir)), Err(expected_dir));

        remove_fake_dir(&dir);
    }

    #[test]
    fn resolve_ffmpeg_with_explicit_wins_over_env_and_path() {
        let explicit_dir = fake_ffmpeg_dir("explicit-wins");
        let explicit_file = explicit_dir.join("ffmpeg");
        write_fake_file(&explicit_file);
        let env_dir = fake_ffmpeg_dir("env-loses-to-explicit");
        let env_file = env_dir.join("ffmpeg");
        write_fake_file(&env_file);
        let env_val = env_file.as_os_str().to_os_string();

        assert_eq!(
            resolve_ffmpeg_with(
                Some(&explicit_file),
                Some(&env_val),
                &[env_dir.clone()],
                &[]
            ),
            Ok(explicit_file.clone())
        );

        remove_fake_dir(&explicit_dir);
        remove_fake_dir(&env_dir);
    }

    #[test]
    fn resolve_ffmpeg_with_env_wins_over_path_and_missing_never_falls_through() {
        let env_dir = fake_ffmpeg_dir("env");
        let env_file = env_dir.join("ffmpeg");
        write_fake_file(&env_file);
        let path_dir = fake_ffmpeg_dir("path");
        let path_file = path_dir.join("ffmpeg");
        write_fake_file(&path_file);

        // Env beats PATH even though both name existing files.
        let env_val = env_file.as_os_str().to_os_string();
        assert_eq!(
            resolve_ffmpeg_with(None, Some(&env_val), &[path_dir.clone()], &[]),
            Ok(env_file.clone())
        );
        // Env values are trimmed, mirroring
        // `crate::ffmpeg::find_program`.
        let padded = OsString::from(format!("  {}  ", env_file.display()));
        assert_eq!(
            resolve_ffmpeg_with(None, Some(&padded), &[path_dir.clone()], &[]),
            Ok(env_file.clone())
        );

        // Configured-but-missing env: Err naming the env value,
        // never a fall-through to the working PATH candidate.
        let missing_env = env_dir.join("missing-ffmpeg");
        let missing_val = missing_env.as_os_str().to_os_string();
        let err = resolve_ffmpeg_with(None, Some(&missing_val), &[path_dir.clone()], &[])
            .expect_err("missing env ffmpeg must fail");
        assert!(err.contains("OPENREEL_FFMPEG"), "error was: {err}");
        assert!(
            err.contains(&missing_env.display().to_string()),
            "error was: {err}"
        );

        // Blank env counts as unset and falls through to PATH.
        for blank in [
            OsString::new(),
            OsString::from("   ".to_string()),
            OsString::from("\t\n".to_string()),
        ] {
            assert_eq!(
                resolve_ffmpeg_with(None, Some(&blank), &[path_dir.clone()], &[]),
                Ok(path_file.clone())
            );
        }

        remove_fake_dir(&env_dir);
        remove_fake_dir(&path_dir);
    }

    #[test]
    fn resolve_ffmpeg_in_dirs_first_match_wins_exact_before_extension() {
        let first = fake_ffmpeg_dir("in-dirs-first");
        let second = fake_ffmpeg_dir("in-dirs-second");
        write_fake_file(&first.join("ffmpeg.exe"));
        write_fake_file(&second.join("ffmpeg"));
        write_fake_file(&second.join("ffmpeg.exe"));

        // Directory-major (PATH order): the `.exe` in the first
        // directory beats the bare name in the second.
        assert_eq!(
            resolve_ffmpeg_in_dirs("ffmpeg", &[first.clone(), second.clone()], &[".exe"]),
            Some(first.join("ffmpeg.exe"))
        );
        assert_eq!(
            resolve_ffmpeg_with(None, None, &[first.clone(), second.clone()], &[".exe"]),
            Ok(first.join("ffmpeg.exe"))
        );

        // Within one directory the exact name beats extensions.
        write_fake_file(&first.join("ffmpeg"));
        assert_eq!(
            resolve_ffmpeg_in_dirs("ffmpeg", &[first.clone(), second.clone()], &[".exe"]),
            Some(first.join("ffmpeg"))
        );

        // Extensions work with or without the leading dot; an
        // empty extension adds nothing beyond the exact name.
        let third = fake_ffmpeg_dir("in-dirs-third");
        write_fake_file(&third.join("ffmpeg.exe"));
        assert_eq!(
            resolve_ffmpeg_in_dirs("ffmpeg", &[third.clone()], &["exe"]),
            Some(third.join("ffmpeg.exe"))
        );
        assert_eq!(resolve_ffmpeg_in_dirs("ffmpeg", &[third.clone()], &[]), None);
        assert_eq!(
            resolve_ffmpeg_in_dirs("ffmpeg", &[third.clone()], &[""]),
            None
        );

        // A directory called `ffmpeg` is passed over, not matched.
        let fourth = fake_ffmpeg_dir("in-dirs-fourth");
        std::fs::create_dir_all(fourth.join("ffmpeg")).expect("create ffmpeg directory");
        assert_eq!(
            resolve_ffmpeg_in_dirs("ffmpeg", &[fourth.clone(), second.clone()], &[]),
            Some(second.join("ffmpeg"))
        );

        remove_fake_dir(&first);
        remove_fake_dir(&second);
        remove_fake_dir(&third);
        remove_fake_dir(&fourth);
    }

    #[test]
    fn resolve_ffmpeg_with_no_candidate_is_exact_not_found_error() {
        let expected =
            Err("ffmpeg not found: set OPENREEL_FFMPEG or add ffmpeg to PATH".to_string());
        assert_eq!(resolve_ffmpeg_with(None, None, &[], &[]), expected);
        // Blank env plus empty PATH dirs lands on the same error.
        let blank = OsString::from("   ".to_string());
        assert_eq!(resolve_ffmpeg_with(None, Some(&blank), &[], &[]), expected);
    }

    #[cfg(windows)]
    #[test]
    fn windows_ffmpeg_extensions_table_keeps_only_exe() {
        // Default PATHEXT and explicit spellings all reduce to
        // exactly [".exe"]: exact name first, then .exe; .bat/.cmd
        // shims are never tried.
        for pathext in [
            None,
            Some(".EXE;.BAT;.CMD"),
            Some(".bat;.exe;.cmd"),
            Some("exe"),
            Some(""),
            Some(".COM;.EXE"),
        ] {
            assert_eq!(
                windows_ffmpeg_extensions(pathext),
                vec![".exe".to_string()],
                "pathext={pathext:?}"
            );
        }

        // Behaviour with the derived table: a lone ffmpeg.bat is
        // not a candidate, a lone ffmpeg.exe is.
        let dir = fake_ffmpeg_dir("windows-ext");
        let owned = windows_ffmpeg_extensions(Some(".EXE;.BAT;.CMD"));
        let extensions: Vec<&str> = owned.iter().map(|s| s.as_str()).collect();
        write_fake_file(&dir.join("ffmpeg.bat"));
        assert_eq!(
            resolve_ffmpeg_in_dirs("ffmpeg", &[dir.clone()], &extensions),
            None
        );
        write_fake_file(&dir.join("ffmpeg.exe"));
        assert_eq!(
            resolve_ffmpeg_in_dirs("ffmpeg", &[dir.clone()], &extensions),
            Some(dir.join("ffmpeg.exe"))
        );

        remove_fake_dir(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn loudnorm_runners_non_utf8_paths_are_errors_not_panics() {
        use std::os::unix::ffi::OsStringExt;
        let bad = std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![0xff, b'x']));
        // "." exists, so the runners get past the ffmpeg pre-check
        // and must reject the non-UTF-8 path before spawning (the
        // builders take `&str`).
        let ffmpeg = std::path::Path::new(".");
        let measure_err =
            measure_loudnorm(ffmpeg, &bad).expect_err("non-UTF-8 input must fail");
        assert!(
            measure_err.contains("not valid UTF-8"),
            "error was: {measure_err}"
        );
        let apply_err = apply_loudnorm(
            ffmpeg,
            std::path::Path::new("input.wav"),
            &bad,
            &sample_stats(),
        )
        .expect_err("non-UTF-8 output must fail");
        assert!(
            apply_err.contains("output path is not valid UTF-8"),
            "error was: {apply_err}"
        );
        let wav_input_err = apply_loudnorm_to_wav(
            ffmpeg,
            &bad,
            std::path::Path::new("loudnorm.wav"),
            &sample_stats(),
        )
        .expect_err("non-UTF-8 input must fail");
        assert!(
            wav_input_err.contains("input path is not valid UTF-8"),
            "error was: {wav_input_err}"
        );
        let wav_output_err = apply_loudnorm_to_wav(
            ffmpeg,
            std::path::Path::new("mixdown.wav"),
            &bad,
            &sample_stats(),
        )
        .expect_err("non-UTF-8 output must fail");
        assert!(
            wav_output_err.contains("output path is not valid UTF-8"),
            "error was: {wav_output_err}"
        );
    }

    // --- Timed loudnorm runners (T1612 §8 P0-1) -------------------------
    // Deterministic offline paths only, mirroring the T1514 ffprobe
    // timed tests: "." exists but cannot be spawned, so a timeout /
    // cancelled error (not a spawn error) proves the check fired
    // before any spawn, and a missing binary proves exists-check
    // precedence over both. No real ffmpeg or timing race is needed.

    #[test]
    fn loudnorm_timeout_scaled_formula_matrix() {
        // §5 worked examples: 10 min -> 30 + 60 = 90 s; 2 h -> 750 s.
        assert_eq!(loudnorm_timeout(Some(600.0)), Duration::from_secs(90));
        assert_eq!(loudnorm_timeout(Some(7200.0)), Duration::from_secs(750));
        // Known-short media floors at the base (7.5 s clip ->
        // 30 s + 0.75 s; binary-exact fractions keep this exact).
        assert_eq!(
            loudnorm_timeout(Some(7.5)),
            Duration::from_secs(30) + Duration::from_millis(750)
        );
        // Unknown / non-finite / non-positive durations yield the cap
        // (§3.2), never zero; huge finite durations saturate to the
        // cap instead of overflowing.
        for unknown in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f64::NAN),
            Some(f64::INFINITY),
            Some(1.0e18),
        ] {
            assert_eq!(
                loudnorm_timeout(unknown),
                LOUDNORM_TIMEOUT_CAP,
                "media={unknown:?}"
            );
        }
        assert_eq!(LOUDNORM_BASE_TIMEOUT, Duration::from_secs(30));
        assert_eq!(LOUDNORM_PER_MEDIA_MINUTE, Duration::from_secs(6));
        assert_eq!(LOUDNORM_TIMEOUT_CAP, Duration::from_secs(1800));
    }

    #[test]
    fn timed_deadline_checked_add_never_panics() {
        assert!(timed_deadline(Duration::ZERO).is_some());
        assert!(timed_deadline(Duration::from_secs(5)).is_some());
        // Overflowing addition: no deadline, no panic (T1514 rule).
        assert_eq!(timed_deadline(Duration::MAX), None);
    }

    #[test]
    fn measure_loudnorm_timed_missing_precedes_zero_and_cancel() {
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1620");
        let input = std::path::Path::new("input.wav");
        let err = measure_loudnorm_with_timeout(missing, input, Duration::ZERO)
            .expect_err("missing ffmpeg must fail");
        assert_eq!(err, format!("ffmpeg not found: {}", missing.display()));
        // Exists-check also precedes a set cancel flag.
        let cancelled = AtomicBool::new(true);
        let err = measure_loudnorm_with_timeout_and_cancel(
            missing,
            input,
            Duration::from_secs(5),
            Some(&cancelled),
        )
        .expect_err("missing ffmpeg must fail");
        assert_eq!(err, format!("ffmpeg not found: {}", missing.display()));
    }

    #[test]
    fn measure_loudnorm_timed_zero_timeout_discrimination_and_spawn_error() {
        let not_a_binary = std::path::Path::new(".");
        let input = std::path::Path::new("input.wav");
        // Zero timeout: timeout error before spawn ("." cannot spawn,
        // so a spawn error here would prove the opposite order).
        let err = measure_loudnorm_with_timeout(not_a_binary, input, Duration::ZERO)
            .expect_err("zero timeout must fail");
        assert_eq!(
            err,
            format!(
                "ffmpeg loudnorm measure timed out after {:?}: {}",
                Duration::ZERO,
                input.display()
            )
        );
        // The `_timed` alias produces the identical string.
        assert_eq!(
            measure_loudnorm_timed(not_a_binary, input, Duration::ZERO),
            Err(err.clone())
        );
        // Non-zero timeout reaches spawn: directory -> spawn error.
        let err = measure_loudnorm_with_timeout(
            not_a_binary,
            input,
            Duration::from_secs(5),
        )
        .expect_err("directory ffmpeg must fail to spawn");
        assert!(err.contains("failed to run ffmpeg"), "error was: {err}");
        assert!(!err.contains("timed out"), "error was: {err}");
    }

    #[test]
    fn measure_loudnorm_timed_cancel_precedes_spawn_and_zero_timeout() {
        let not_a_binary = std::path::Path::new(".");
        let input = std::path::Path::new("input.wav");
        let cancelled = AtomicBool::new(true);
        // Cancel before spawn: bare `export cancelled` (§6), and it
        // wins over a zero timeout (§4.2/§7 precedence) after the
        // exists/UTF-8 checks.
        for timeout in [Duration::from_secs(5), Duration::ZERO] {
            let err = measure_loudnorm_with_timeout_and_cancel(
                not_a_binary,
                input,
                timeout,
                Some(&cancelled),
            )
            .expect_err("set cancel must fail before spawn");
            assert_eq!(err, "export cancelled");
        }
    }

    #[cfg(unix)]
    #[test]
    fn measure_loudnorm_timed_non_utf8_precedes_zero_timeout() {
        use std::os::unix::ffi::OsStringExt;
        let bad = std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![0xff, b'x']));
        let err = measure_loudnorm_with_timeout(std::path::Path::new("."), &bad, Duration::ZERO)
            .expect_err("non-UTF-8 input must fail before zero-timeout check");
        assert!(
            err.contains("input path is not valid UTF-8"),
            "error was: {err}"
        );
        assert!(!err.contains("timed out"), "error was: {err}");
    }

    #[test]
    fn apply_loudnorm_timed_zero_discrimination_missing_and_spawn() {
        let input = std::path::Path::new("input.wav");
        let output = std::path::Path::new("output.wav");
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1620");
        let err = apply_loudnorm_with_timeout(
            missing,
            input,
            output,
            &sample_stats(),
            Duration::ZERO,
        )
        .expect_err("missing ffmpeg must fail before zero-timeout check");
        assert_eq!(err, format!("ffmpeg not found: {}", missing.display()));

        let not_a_binary = std::path::Path::new(".");
        let err = apply_loudnorm_with_timeout(
            not_a_binary,
            input,
            output,
            &sample_stats(),
            Duration::ZERO,
        )
        .expect_err("zero timeout must fail");
        assert_eq!(
            err,
            format!(
                "ffmpeg loudnorm apply timed out after {:?}: {}",
                Duration::ZERO,
                input.display()
            )
        );
        assert_eq!(
            apply_loudnorm_timed(
                not_a_binary,
                input,
                output,
                &sample_stats(),
                Duration::ZERO
            ),
            Err(err.clone())
        );

        let err = apply_loudnorm_with_timeout(
            not_a_binary,
            input,
            output,
            &sample_stats(),
            Duration::from_secs(5),
        )
        .expect_err("directory ffmpeg must fail to spawn");
        assert!(err.contains("failed to run ffmpeg"), "error was: {err}");
        assert!(!err.contains("timed out"), "error was: {err}");

        // Cancel-before-spawn through the `_and_cancel` variant.
        let cancelled = AtomicBool::new(true);
        let err = apply_loudnorm_with_timeout_and_cancel(
            not_a_binary,
            input,
            output,
            &sample_stats(),
            Duration::ZERO,
            Some(&cancelled),
        )
        .expect_err("set cancel must fail before spawn");
        assert_eq!(err, "export cancelled");
    }

    #[test]
    fn apply_loudnorm_to_wav_timed_zero_discrimination_missing_and_spawn() {
        let input = std::path::Path::new("mixdown.wav");
        let output = std::path::Path::new("loudnorm.wav");
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1620");
        let err = apply_loudnorm_to_wav_with_timeout(
            missing,
            input,
            output,
            &sample_stats(),
            Duration::ZERO,
        )
        .expect_err("missing ffmpeg must fail before zero-timeout check");
        assert_eq!(err, format!("ffmpeg not found: {}", missing.display()));

        let not_a_binary = std::path::Path::new(".");
        let err = apply_loudnorm_to_wav_with_timeout(
            not_a_binary,
            input,
            output,
            &sample_stats(),
            Duration::ZERO,
        )
        .expect_err("zero timeout must fail");
        assert_eq!(
            err,
            format!(
                "ffmpeg loudnorm apply to WAV timed out after {:?}: {}",
                Duration::ZERO,
                input.display()
            )
        );
        assert_eq!(
            apply_loudnorm_to_wav_timed(
                not_a_binary,
                input,
                output,
                &sample_stats(),
                Duration::ZERO
            ),
            Err(err.clone())
        );

        let err = apply_loudnorm_to_wav_with_timeout(
            not_a_binary,
            input,
            output,
            &sample_stats(),
            Duration::from_secs(5),
        )
        .expect_err("directory ffmpeg must fail to spawn");
        assert!(err.contains("failed to run ffmpeg"), "error was: {err}");
        assert!(!err.contains("timed out"), "error was: {err}");

        let cancelled = AtomicBool::new(true);
        let err = apply_loudnorm_to_wav_with_timeout_and_cancel(
            not_a_binary,
            input,
            output,
            &sample_stats(),
            Duration::ZERO,
            Some(&cancelled),
        )
        .expect_err("set cancel must fail before spawn");
        assert_eq!(err, "export cancelled");
    }
}
