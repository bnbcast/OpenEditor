//! Pure ffmpeg-probe stderr parsers (Wave 1 `editor-core` extraction, T543):
//! copied verbatim from `apps/desktop-tauri/src-tauri/src/commands/media.rs`
//! (`MediaProbe`/`AudioStreamProbe`, `parse_ffmpeg_probe` and its pure
//! helpers) -- see `ci-logs/NATIVE-CORE-SHARING.md` sections 5.4/6.
//!
//! ONLY pure text functions here: no process spawn, no `AppHandle`, no I/O.
//! The desktop-tauri copy in `media.rs` is intentionally untouched this wave
//! (wiring deferred); this duplication is tracked in NATIVE-CORE-SHARING.md
//! and should be collapsed when desktop-tauri delegates to this crate.
//!
//! Visibility exception to the verbatim copy: `parse_dims` and
//! `parse_duration_secs` are `pub` here (private `fn` in media.rs) so shells
//! and tests can call the named helpers directly; all other helpers keep
//! their original private visibility and bodies are identical.

use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStreamProbe {
    pub index: u64,
    pub codec: String,
    pub channels: u64,
    pub sample_rate: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// Simplified port of Electron `MediaProbe` (`ingest/probe-media.ts` `parseFfmpegProbe`,
/// merged with `sidecar/probe-streams.ts` audio-stream indexes/languages).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaProbe {
    /// Seconds; absent (`undefined` in JS) for stills / unreadable durations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
    /// Clockwise quarter-turns (0/90/180/270) to display upright; omitted when 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interlaced: Option<bool>,
    /// `"upper"` (top field first) or `"lower"` (bottom field first).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field_order: Option<String>,
    /// Sample aspect ratio (e.g. `1.333`) only when not square.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixel_aspect_ratio: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_timecode: Option<String>,
    /// Demuxer ffmpeg picked (`mov,mp4,m4a,3gp,3g2,mj2`, `mxf`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    pub has_video: bool,
    pub has_audio: bool,
    pub audio_streams: Vec<AudioStreamProbe>,
}

fn parse_leading_u64(s: &str) -> Option<u64> {
    let digits: String = s
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn parse_leading_f64(s: &str) -> Option<f64> {
    let tok: String = s
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if tok.is_empty() || tok == "." {
        None
    } else {
        tok.parse().ok()
    }
}

/// First `[A-Za-z0-9_]+` token after `needle` (e.g. the codec after `Video:`).
fn token_after(line: &str, needle: &str) -> Option<String> {
    let pos = line.find(needle)?;
    let rest = line[pos + needle.len()..]
        .trim_start()
        .trim_start_matches(':')
        .trim_start();
    let tok: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if tok.is_empty() {
        None
    } else {
        Some(tok)
    }
}

/// Number token immediately before `needle` (e.g. `25 fps`, `48000 Hz`, `2 channels`).
fn number_before(line: &str, needle: &str) -> Option<f64> {
    let pos = line.find(needle)?;
    let tok = line[..pos].split_whitespace().last()?;
    tok.trim_end_matches(',').parse().ok()
}

/// `, 1920x1080` — comma, then 2–5 digits, `x`, 2–5 digits (Electron's size regex).
pub fn parse_dims(line: &str) -> Option<(u64, u64)> {
    // `match_indices` yields (byte index, matched slice); the matched slice is
    // just "," itself, so the remainder must be taken from `line` at the index.
    for (idx, _) in line.match_indices(',') {
        let rest = line[idx + 1..].trim_start();
        let w: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !(2..=5).contains(&w.len()) {
            continue;
        }
        let Some(after) = rest[w.len()..].strip_prefix('x') else {
            continue;
        };
        let h: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !(2..=5).contains(&h.len()) {
            continue;
        }
        if let (Ok(w), Ok(h)) = (w.parse::<u64>(), h.parse::<u64>()) {
            return Some((w, h));
        }
    }
    None
}

/// Container duration (seconds) from the `Duration:` line of ffprobe /
/// `ffmpeg -i` stderr. STRICT token grammar (T844), mirroring the
/// native `media_pool::parse_duration_secs` (lines 475-490) exactly:
///
/// - find the first `Duration:`, skip leading whitespace, then take
///   the token up to the first `,` or whitespace (or end of input);
/// - the token must be exactly three `:`-separated components
///   `HH:MM:SS.cc`, each parsed *in full*: hours and minutes as `u64`,
///   seconds as `f64`, with seconds additionally required finite and
///   `>= 0.0`; hours/minutes are summed arithmetically with no range
///   check (minutes or seconds `>= 60` are accepted, as in media_pool).
///
/// Anything else is `None`: `MM:SS.cc` and plain-seconds tokens (too
/// few components), a fourth colon component (`HH:MM:SS.cc:extra`,
/// timecode-shaped), garbage suffixes on any component
/// (`00:99x:..`, `..:23.45abc`), empty components, `N/A`, negative or
/// non-finite seconds, and a missing `Duration:` line. The pre-T844
/// loose parser (leading-number parses per component) silently
/// accepted the extra-component and garbage-suffix shapes; those were
/// the only behaviour changes -- every shape it rejected (missing
/// components, `N/A`, negatives) is still rejected.
pub fn parse_duration_secs(stderr: &str) -> Option<f64> {
    let pos = stderr.find("Duration:")?;
    let rest = stderr[pos + "Duration:".len()..].trim_start();
    let token = rest
        .split(|c: char| c == ',' || c.is_whitespace())
        .next()
        .filter(|token| !token.is_empty())?;
    let mut parts = token.split(':');
    let hours: u64 = parts.next()?.parse().ok()?;
    let minutes: u64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Some(hours as f64 * 3600.0 + minutes as f64 * 60.0 + seconds)
}

fn parse_timecode_line(line: &str) -> Option<String> {
    let t = line.trim();
    // get(..8) (not [..8]) so a multibyte char near the slice point cannot panic.
    if !matches!(t.get(..8), Some(p) if p.eq_ignore_ascii_case("timecode")) {
        return None;
    }
    let v = t[8..].trim().trim_start_matches(':').trim();
    let tok = v.split_whitespace().next()?;
    if tok.matches(':').count() >= 2
        && tok.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
    {
        Some(tok.to_string())
    } else {
        None
    }
}

/// `Stream #0:1(eng): Audio: ...` -> (index 1, language Some("eng")).
fn parse_stream_index_and_language(line: &str) -> (u64, Option<String>) {
    let Some(pos) = line.find("Stream #") else {
        return (0, None);
    };
    let header = &line[pos + "Stream #".len()..];
    // Header runs to the stream-type colon: `#0:1(eng): Audio:`.
    let header = header.split("Audio:").next().unwrap_or(header);
    let header = header.split("Video:").next().unwrap_or(header);
    let mut it = header.split(':');
    let index = it.next().and_then(|_| it.next()).and_then(parse_leading_u64).unwrap_or(0);
    let mut language = None;
    if let Some(open) = header.find('(') {
        if let Some(close) = header[open..].find(')') {
            let tag = &header[open + 1..open + close];
            if tag.len() >= 2 && tag.chars().all(|c| c.is_ascii_alphabetic()) {
                let lower = tag.to_lowercase();
                if lower != "und" {
                    language = Some(tag.to_string());
                }
            }
        }
    }
    (index, language)
}

fn channels_for_layout(layout: &str) -> u64 {
    // `5.1(side)` -> base `5.1` -> 5+1; `mono`/`stereo`/`quad` named; plain digits as-is.
    let base = layout.split('(').next().unwrap_or(layout).trim();
    match base {
        "mono" => 1,
        "stereo" => 2,
        "quad" => 4,
        _ => {
            if let Some((a, b)) = base.split_once('.') {
                if let (Ok(a), Ok(b)) = (a.parse::<u64>(), b.parse::<u64>()) {
                    return a + b;
                }
            }
            base.parse::<u64>().unwrap_or(1)
        }
    }
}

fn parse_audio_stream(line: &str) -> AudioStreamProbe {
    let (index, language) = parse_stream_index_and_language(line);
    let codec = token_after(line, "Audio:").unwrap_or_else(|| "unknown".to_string());
    let sample_rate = number_before(line, "Hz").map(|n| n as u64).unwrap_or(0);
    let channels = match number_before(line, "channel") {
        Some(n) if n > 0.0 => n as u64,
        _ => {
            // Layout after `<rate> Hz, <layout>, ...` (probe-media.ts CHANNELS_BY_LAYOUT
            // plus the probe-streams.ts dotted fallback inside channels_for_layout).
            match line.find("Hz,") {
                Some(pos) => {
                    let layout = line[pos + 3..].split(',').next().unwrap_or("").trim();
                    channels_for_layout(layout)
                }
                None => 1,
            }
        }
    };
    AudioStreamProbe {
        index,
        codec,
        channels,
        sample_rate,
        language,
    }
}

fn normalize_clockwise(degrees: f64) -> i64 {
    if !degrees.is_finite() {
        return 0;
    }
    let q = (degrees / 90.0).round() as i64;
    ((q % 4) + 4) % 4 * 90
}

fn contains_field_word(lower_line: &str, word: &str) -> bool {
    lower_line
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == word)
}

/// Parse the stream summary `ffmpeg -hide_banner -i <file>` prints to stderr.
/// Pure function (no process), ported from `parseFfmpegProbe` + `parseAudioStreams`.
pub fn parse_ffmpeg_probe(stderr: &str) -> MediaProbe {
    let mut probe = MediaProbe::default();
    if let Some(pos) = stderr.find("Input #0,") {
        let rest = &stderr[pos + "Input #0,".len()..];
        if let Some(end) = rest.find(", from") {
            probe.container = Some(rest[..end].trim().to_string());
        }
    }
    probe.duration = parse_duration_secs(stderr);

    let mut in_video_stream = false;
    for line in stderr.lines() {
        if probe.start_timecode.is_none() {
            if let Some(tc) = parse_timecode_line(line) {
                probe.start_timecode = Some(tc);
            }
        }
        let is_stream = line.contains("Stream #");
        if is_stream {
            in_video_stream = false;
            if line.contains("Audio:") {
                probe.has_audio = true;
                probe.audio_streams.push(parse_audio_stream(line));
            }
        }
        if in_video_stream {
            // Metadata lines belonging to the video stream (rotation) — Electron port.
            let lower = line.to_ascii_lowercase();
            if lower.contains("displaymatrix") || lower.contains("display matrix") {
                if let Some(pos) = lower.find("rotation of") {
                    if let Some(v) = parse_leading_f64(&line[pos + "rotation of".len()..]) {
                        probe.rotation = Some(normalize_clockwise(-v));
                    }
                }
            } else if probe.rotation.is_none() {
                let t = line.trim();
                if matches!(t.get(..6), Some(p) if p.eq_ignore_ascii_case("rotate")) {
                    if let Some((_, value)) = t.split_once(':') {
                        if let Some(v) = parse_leading_f64(value) {
                            probe.rotation = Some(normalize_clockwise(v));
                        }
                    }
                }
            }
            continue;
        }
        if probe.has_video || !is_stream || !line.contains("Video:") {
            continue;
        }
        // Attached pictures (cover art) are not video.
        if line.to_ascii_lowercase().contains("attached pic") {
            continue;
        }
        probe.has_video = true;
        in_video_stream = true;
        probe.video_codec = token_after(line, "Video:");
        let lower = line.to_ascii_lowercase();
        let top_first = lower.contains("top first")
            || lower.contains("top coded first")
            || contains_field_word(&lower, "tff");
        let bottom_first = lower.contains("bottom first")
            || lower.contains("bottom coded first")
            || contains_field_word(&lower, "bff");
        if top_first || bottom_first {
            probe.interlaced = Some(true);
            probe.field_order = Some(if top_first { "upper" } else { "lower" }.to_string());
        }
        if let Some(pos) = line.find("SAR ") {
            let rest = &line[pos + 4..];
            if let Some((num, den)) = rest.split_once(':') {
                if let (Some(n), Some(d)) = (parse_leading_u64(num), parse_leading_u64(den)) {
                    if n > 0 && d > 0 && n != d {
                        probe.pixel_aspect_ratio = Some(n as f64 / d as f64);
                    }
                }
            }
        }
        if let Some((w, h)) = parse_dims(line) {
            probe.width = Some(w);
            probe.height = Some(h);
        }
        let fps = number_before(line, "fps")
            .filter(|v| *v > 0.0)
            .or_else(|| number_before(line, "tbr").filter(|v| *v > 0.0));
        if let Some(fps) = fps {
            probe.frame_rate = Some(fps);
        }
    }
    if probe.rotation == Some(0) {
        probe.rotation = None;
    }
    probe
}

#[cfg(test)]
mod tests {
    use super::*;

    // Realistic `ffmpeg -hide_banner -i` stderr: progressive H.264 video
    // (square pixels, `rotate` + `timecode` metadata) and one stereo AAC stream.
    const SAMPLE: &str = r#"Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'clip.mp4':
  Metadata:
    major_brand     : isom
  Duration: 00:01:23.45, start: 0.000000, bitrate: 1234 kb/s
  Stream #0:0(und): Video: h264 (High), yuv420p(progressive), 1920x1080 [SAR 1:1 DAR 16:9], 25 fps, 25 tbr, 90k tbn, 50 tbc (default)
    Metadata:
      rotate          : 90
      timecode        : 01:02:03:04
  Stream #0:1(eng): Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s (default)
    Metadata:
      language        : eng
"#;

    #[test]
    fn parse_ffmpeg_probe_reads_container_duration_video_and_audio() {
        let probe = parse_ffmpeg_probe(SAMPLE);
        assert_eq!(
            probe.container.as_deref(),
            Some("mov,mp4,m4a,3gp,3g2,mj2")
        );
        let duration = probe.duration.expect("duration");
        assert!((duration - 83.45).abs() < 1e-9, "duration was {duration}");
        assert_eq!(probe.width, Some(1920));
        assert_eq!(probe.height, Some(1080));
        assert_eq!(probe.frame_rate, Some(25.0));
        assert_eq!(probe.video_codec.as_deref(), Some("h264"));
        assert_eq!(probe.rotation, Some(90));
        assert_eq!(probe.start_timecode.as_deref(), Some("01:02:03:04"));
        // SAR 1:1 is square, so no pixel aspect ratio is reported, and the
        // progressive stream is not flagged interlaced.
        assert_eq!(probe.pixel_aspect_ratio, None);
        assert_eq!(probe.interlaced, None);
        assert_eq!(probe.field_order, None);
        assert!(probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.audio_streams.len(), 1);
        let audio = &probe.audio_streams[0];
        assert_eq!(audio.index, 1);
        assert_eq!(audio.codec, "aac");
        assert_eq!(audio.channels, 2);
        assert_eq!(audio.sample_rate, 48000);
        assert_eq!(audio.language.as_deref(), Some("eng"));
    }

    #[test]
    fn parse_ffmpeg_probe_reads_multiple_audio_streams_and_layout_channels() {
        let stderr = "Input #0, mp3, from 'song.mp3':\n\
              Duration: 00:00:10.00, start: 0.000000, bitrate: 192 kb/s\n\
              Stream #0:0(eng): Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s\n\
              Stream #0:1(und): Audio: ac3, 48000 Hz, 5.1(side), 384 kb/s\n";
        let probe = parse_ffmpeg_probe(stderr);
        assert!(!probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.audio_streams.len(), 2);
        assert_eq!(probe.audio_streams[0].codec, "aac");
        assert_eq!(probe.audio_streams[0].channels, 2);
        assert_eq!(probe.audio_streams[0].language.as_deref(), Some("eng"));
        // `und` is normalised away, and `5.1(side)` counts 5 + 1 channels.
        assert_eq!(probe.audio_streams[1].index, 1);
        assert_eq!(probe.audio_streams[1].codec, "ac3");
        assert_eq!(probe.audio_streams[1].channels, 6);
        assert_eq!(probe.audio_streams[1].sample_rate, 48000);
        assert_eq!(probe.audio_streams[1].language, None);
    }

    #[test]
    fn parse_ffmpeg_probe_reads_interlaced_stream_with_non_square_sar() {
        let stderr = "Input #0, mpegts, from 'clip.ts':\n\
              Duration: 00:00:05.50, start: 1.400000, bitrate: 4000 kb/s\n\
              Stream #0:0: Video: mpeg2video (Main), yuv420p(tv, top coded first(progressive)), 720x480 [SAR 8:9 DAR 4:3], 29.97 fps, 29.97 tbr, 90000 tbn\n";
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.duration, Some(5.5));
        assert_eq!(probe.video_codec.as_deref(), Some("mpeg2video"));
        assert_eq!(probe.width, Some(720));
        assert_eq!(probe.height, Some(480));
        let fps = probe.frame_rate.expect("frame rate");
        assert!((fps - 29.97).abs() < 1e-9, "frame rate was {fps}");
        assert_eq!(probe.interlaced, Some(true));
        assert_eq!(probe.field_order.as_deref(), Some("upper"));
        assert_eq!(probe.pixel_aspect_ratio, Some(8.0 / 9.0));
        assert!(probe.has_video);
        assert!(!probe.has_audio);
    }

    #[test]
    fn parse_ffmpeg_probe_does_not_count_attached_picture_as_video() {
        let stderr = "Input #0, mp3, from 'song.mp3':\n\
              Duration: 00:03:00.00, start: 0.025056, bitrate: 128 kb/s\n\
              Stream #0:0: Audio: mp3, 44100 Hz, stereo, fltp, 128 kb/s\n\
              Stream #0:1: Video: mjpeg (Baseline), yuvj420p(pc, bt470bg/unknown/unknown), 500x500 [SAR 1:1 DAR 1:1], 90k tbn (attached pic)\n";
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.duration, Some(180.0));
        assert!(probe.has_audio);
        assert!(!probe.has_video);
        assert_eq!(probe.video_codec, None);
        assert_eq!(probe.width, None);
        assert_eq!(probe.height, None);
        assert_eq!(probe.frame_rate, None);
        assert_eq!(probe.audio_streams.len(), 1);
        assert_eq!(probe.audio_streams[0].codec, "mp3");
        assert_eq!(probe.audio_streams[0].sample_rate, 44100);
        assert_eq!(probe.audio_streams[0].channels, 2);
    }

    #[test]
    fn parse_ffmpeg_probe_empty_or_garbage_stderr_yields_defaults() {
        for stderr in ["", "ffmpeg version 6.1\nno streams here"] {
            let probe = parse_ffmpeg_probe(stderr);
            assert_eq!(probe.duration, None);
            assert_eq!(probe.width, None);
            assert_eq!(probe.height, None);
            assert_eq!(probe.frame_rate, None);
            assert_eq!(probe.video_codec, None);
            assert_eq!(probe.rotation, None);
            assert_eq!(probe.container, None);
            assert!(!probe.has_video);
            assert!(!probe.has_audio);
            assert!(probe.audio_streams.is_empty());
        }
    }

    // --- parse_duration_secs strict grammar (T844) -----------------------
    // No pre-existing test pinned the loose parser: every duration in
    // the SAMPLE fixtures above is a well-formed `HH:MM:SS.cc` token
    // the strict grammar accepts unchanged. The cases below are new.

    #[test]
    fn parse_duration_secs_accepts_strict_hh_mm_ss_token() {
        assert_eq!(
            parse_duration_secs("Duration: 00:01:23.50, start: 0.000000, bitrate: 1 kb/s"),
            Some(83.5)
        );
        // No space after the colon, and token at end of input.
        assert_eq!(parse_duration_secs("Duration:00:00:10.00"), Some(10.0));
        assert_eq!(parse_duration_secs("Duration: 01:00:00"), Some(3600.0));
        // Whitespace (not just a comma) terminates the token.
        assert_eq!(
            parse_duration_secs("Duration: 00:00:05.50 start: 1.4"),
            Some(5.5)
        );
        // The Duration line need not be first in the stderr.
        assert_eq!(
            parse_duration_secs("Input #0, mp3\n  Duration: 00:03:00.00, start: 0"),
            Some(180.0)
        );
    }

    #[test]
    fn parse_duration_secs_rejects_shapes_the_loose_parser_accepted() {
        // Changed in T844: the loose leading-number parser accepted
        // each of these; the strict full-component parse rejects them.
        for stderr in [
            // Extra fourth colon component (loose ignored it).
            "Duration: 00:01:23.50:extra, start: 0",
            // Garbage suffix on minutes (loose read leading `99`).
            "Duration: 00:99x:23.50, start: 0",
            // Garbage suffix on hours (loose read leading `00`).
            "Duration: 00x:01:23.50, start: 0",
            // Garbage suffix on seconds (loose read leading `23.50`).
            "Duration: 00:01:23.50abc, start: 0",
            // Whitespace inside the token ends it at `00:` with an
            // empty minutes component (loose trimmed per component).
            "Duration: 00: 01:23.50, start: 0",
        ] {
            assert_eq!(parse_duration_secs(stderr), None, "{stderr}");
        }
    }

    #[test]
    fn parse_duration_secs_rejects_invalid_and_mirrors_no_range_check() {
        // Unchanged rejects: the loose parser refused these too.
        for stderr in [
            "",
            "no duration line here",
            "Duration: N/A, start: 0",
            // `MM:SS.cc` (two components) is not accepted: the strict
            // grammar is exactly HH:MM:SS.cc.
            "Duration: 01:23.50, start: 0",
            // Plain-seconds tokens are not accepted either.
            "Duration: 83.50, start: 0",
            "Duration: 00:01, start: 0",
            "Duration: 00::23.50, start: 0",
            "Duration: -01:00:00.00, start: 0",
            "Duration: 00:01:-5.00, start: 0",
            "Duration: 00:01:inf, start: 0",
            "Duration: 00:01:NaN, start: 0",
            "Duration: ",
            "Duration:",
        ] {
            assert_eq!(parse_duration_secs(stderr), None, "{stderr}");
        }
        // Mirrored from media_pool: no minutes/seconds < 60 range
        // check, values are summed arithmetically.
        assert_eq!(
            parse_duration_secs("Duration: 00:99:00.00, start: 0"),
            Some(5940.0)
        );
        assert_eq!(
            parse_duration_secs("Duration: 00:00:75.50, start: 0"),
            Some(75.5)
        );
    }
}
