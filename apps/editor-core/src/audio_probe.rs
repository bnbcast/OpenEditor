//! Pure audio layout/channel parsers (Wave 2 `editor-core` extraction, T626):
//! copied from `apps/desktop-tauri/src-tauri/src/commands/export_probe.rs`
//! (`parse_audio_stream_line` and `channel_count`, with their private
//! helpers `read_word` / `skip_ws` / `find_depth0_comma` /
//! `parse_stream_bitrate_kbps` and `ParsedAudioStream`).
//!
//! Pure text functions, plus the two loudnorm spawn runners
//! ([`measure_loudnorm`] / [`apply_loudnorm`]) at the end of the
//! builder section: the runners are the only process-spawn code here.
//! No `AppHandle` anywhere.
//! The desktop-tauri copy in `export_probe.rs` is intentionally untouched
//! this wave (wiring deferred); this duplication is tracked and should be
//! collapsed when desktop-tauri delegates to this crate.
//!
//! Visibility exception to the verbatim copy: `ParsedAudioStream` (and its
//! fields), `parse_audio_stream_line` and `channel_count` are `pub` here
//! (private `fn`/`struct` in export_probe.rs) so shells and tests can call
//! the named parsers directly; all helper bodies are identical.

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};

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
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnormStats {
    pub input_i: f64,
    pub input_tp: f64,
    pub input_lra: f64,
    pub input_thresh: f64,
    pub target_offset: f64,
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
/// `serde_json::from_str` into a generic `Value`, and extracts the numeric
/// `input_i` / `input_tp` / `input_lra` / `input_thresh` / `target_offset`
/// fields. Any missing or non-number field rejects the whole parse
/// (`None`): ffmpeg prints these values as JSON numbers, so a profile
/// whose values are e.g. strings is an unexpected / different JSON shape,
/// not something to coerce. If the last block is unparseable or incomplete
/// the result is likewise `None` -- earlier blocks are never fallen back to.
///
/// Limitation: the backward depth scan is string-blind -- a `{` or `}` inside
/// a JSON string value would miscount the matching. The loudnorm summary
/// holds only numbers (plus the brace-free `normalization_type` name that
/// is ignored here), so naive matching is sufficient for its output.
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
    let num = |key: &str| value.get(key).and_then(|v| v.as_f64());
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

/// Second pass of the two-pass loudnorm flow: apply the normalization
/// measured by a first pass ([`build_loudnorm_measure_args`] +
/// [`parse_loudnorm_json`]) to `input`, writing `output`;
///
/// `ffmpeg -hide_banner -protocol_whitelist file -i <input>
/// -af loudnorm=I=-16:TP=-1.5:LRA=11:measured_I=<input_i>
/// :measured_TP=<input_tp>:measured_LRA=<input_lra>
/// :measured_thresh=<input_thresh>:offset=<target_offset>:linear=true
/// <output>`
///
/// Filter-string construction, per the ffmpeg `loudnorm` docs for a
/// measured second pass: the targets are ffmpeg's own loudnorm defaults
/// written out explicitly (`I=-16` LUFS integrated loudness,
/// `TP=-1.5` dBTP true peak, `LRA=11` LU loudness range) so the pass does
/// not silently depend on a future ffmpeg changing its defaults. The
/// `measured_*` fields and `offset` replay the first pass's summary --
/// mapped field-for-field from [`LoudnormStats`] (`input_i` ->
/// `measured_I`, `input_tp` -> `measured_TP`, `input_lra` ->
/// `measured_LRA`, `input_thresh` -> `measured_thresh`, `target_offset`
/// -> `offset`) -- and `linear=true` requests linear normalization
/// (offset-only gain) where the measured values make it possible instead
/// of dynamic compression. Every number is rendered by [`fmt_f64`]
/// (`{:.4}` with trailing zeros trimmed). As in
/// [`build_loudnorm_measure_args`], `-protocol_whitelist file`
/// immediately precedes the single `-i` (T858 pattern for a local-file
/// input); `output` is a plain trailing path with no output mux/format
/// flags, so the caller picks the container by extension.
pub fn build_loudnorm_apply_args(
    input: &str,
    output: &str,
    measured: &LoudnormStats,
) -> Vec<String> {
    let filter = format!(
        "loudnorm=I=-16:TP=-1.5:LRA=11:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true",
        fmt_f64(measured.input_i),
        fmt_f64(measured.input_tp),
        fmt_f64(measured.input_lra),
        fmt_f64(measured.input_thresh),
        fmt_f64(measured.target_offset),
    );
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

/// First loudnorm pass, run as a subprocess: measure `input` with
/// `ffmpeg` and return the parsed [`LoudnormStats`].
///
/// The argv comes verbatim from [`build_loudnorm_measure_args`] (its
/// exact shape is pinned by the builder tests): the owned `Vec<String>`
/// is converted to `OsString`s and passed as `OsStr` arguments to
/// `Command::new(ffmpeg)`, so paths with spaces need no quoting here.
/// `ffmpeg` is checked with `ffmpeg.exists()` before spawning, so a
/// missing binary deterministically yields
/// `Err("ffmpeg not found: {path}")` instead of a platform spawn-error
/// string; callers must therefore pass a path that exists (a bare
/// `"ffmpeg"` resolved only via `PATH` fails this check). A spawn or
/// wait failure maps to `Err("failed to run ffmpeg at ...")`, a nonzero
/// exit maps to an error carrying the last 500 bytes of stderr via
/// [`crate::ffmpeg::stderr_tail`] (empty stderr keeps the exit status
/// in the message), and a zero exit whose stderr holds no parseable
/// summary (see [`parse_loudnorm_json`]) is likewise an `Err` carrying
/// that tail. The builders take `&str`, so a non-UTF-8 `input` path is
/// an `Err` before any spawn rather than a lossy conversion. No path
/// through this function panics.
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

/// Second loudnorm pass, run as a subprocess: apply the normalization
/// `measured` by a first pass ([`measure_loudnorm`]) to `input`,
/// writing `output`.
///
/// The argv comes verbatim from [`build_loudnorm_apply_args`] (its
/// exact shape is pinned by the builder tests), converted from
/// `Vec<String>` to `OsString` / `OsStr` arguments as in
/// [`measure_loudnorm`], including the same deterministic
/// `ffmpeg.exists()` pre-check (`Err("ffmpeg not found: {path}")`)
/// and non-UTF-8 `input` / `output` rejection before spawning. The
/// child is spawned with stdin and stdout nulled (so an overwrite
/// prompt from ffmpeg gets EOF instead of hanging on a terminal) and
/// stderr piped, then waited on via `wait_with_output`; a spawn
/// failure maps to `Err("failed to run ffmpeg at ...")`, a wait
/// failure to `Err("failed to wait for ffmpeg at ...")`, and a
/// nonzero exit to an error carrying the last 500 bytes of stderr via
/// [`crate::ffmpeg::stderr_tail`]. A zero exit is only `Ok(())` when
/// `output` now exists as a non-empty file: a missing, empty, or
/// non-file output is an `Err` naming the path. No path through this
/// function panics.
pub fn apply_loudnorm(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    measured: &LoudnormStats,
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
    let args = build_loudnorm_apply_args(input_str, output_str, measured);
    let os_args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    let mut child = Command::new(ffmpeg)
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
    fn parse_loudnorm_json_string_numbers_rejected() {
        // ffmpeg prints these fields as JSON numbers; quoted numbers are a
        // non-number field type here and reject the whole parse.
        let stderr = r#"{
    "input_i": "-23.5",
    "input_tp": "-3.25",
    "input_lra": "7.5",
    "input_thresh": "-33.75",
    "target_offset": "0.25"
}"#;
        assert_eq!(parse_loudnorm_json(stderr), None);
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
    }
}
