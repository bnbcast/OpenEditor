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
//! Visibility exception to the verbatim copy: `parse_dims`,
//! `sanitized_dims` (T1013), `parse_duration_secs`,
//! `parse_frame_rate`/`format_frame_rate` (T1285) and
//! `parse_ffprobe_json` (T1414) are `pub` here
//! (private `fn` in media.rs, or new in T1285/T1414) so shells and tests
//! can call the named helpers directly; all other helpers keep
//! their original private visibility and bodies are identical.

use serde::Serialize;
use serde_json::Value;

/// Per-stream tags from the indented `Metadata:` block following a
/// stream line in `ffmpeg -i` stderr (T1080). `language` is the metadata
/// value only; the `(eng)` in the stream header itself continues to
/// populate `AudioStreamProbe::language`. Both fields stay `None` when
/// the metadata block (or the key) is absent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamTags {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

impl StreamTags {
    fn is_empty(&self) -> bool {
        self.language.is_none() && self.title.is_none()
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStreamProbe {
    pub index: u64,
    pub codec: String,
    pub channels: u64,
    pub sample_rate: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// `language`/`title` keys from the stream's `Metadata:` block;
    /// omitted from JSON when both are absent.
    #[serde(skip_serializing_if = "StreamTags::is_empty")]
    pub tags: StreamTags,
}

/// Simplified port of Electron `MediaProbe` (`ingest/probe-media.ts` `parseFfmpegProbe`,
/// merged with `sidecar/probe-streams.ts` audio-stream indexes/languages).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaProbe {
    /// Seconds; absent (`undefined` in JS) for stills / unreadable durations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels; `Some` only for sanitized dims (`1..=u32::MAX` per side,
    /// stored as `u64` because downstream consumers take `u64` — see
    /// `sanitized_dims`). Zero/overflow/absent dims stay `None` (T1013).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u64>,
    /// Same range rule as `width`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u64>,
    /// Frames per second from the video stream's `fps`/`tbr` token,
    /// gated through `parse_frame_rate` (T1285): finite, `> 0` and
    /// `<= 1000`, or `None`.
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

/// Gate a raw `(width, height)` pair into the representable range:
/// both sides must be `> 0` and `<= u32::MAX`; zero or `u32` overflow
/// on either side yields `None`. Applied inside `parse_dims` and again
/// at the `MediaProbe` assignment in `parse_ffmpeg_probe`, so a stored
/// dimension is always a positive `u32`-range value widened to `u64`
/// (`MediaProbe.width`/`height` stay `u64`: downstream consumers such
/// as native-editor's `sanitized_dimension(Option<u64>)` take `u64`).
pub fn sanitized_dims(w: u64, h: u64) -> Option<(u32, u32)> {
    let w = u32::try_from(w).ok()?;
    let h = u32::try_from(h).ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    Some((w, h))
}

/// Parse one dims token at the start of `rest`, returning the pair and
/// the token's byte length. `w`/`h` are runs of ASCII digits (no sign,
/// no internal space) joined by a lowercase `x`, validated through
/// `sanitized_dims`; the character after `h` (if any) must not glue
/// onto the token (alphanumeric, `_`, `+`, `-`, `.` all reject).
fn parse_dims_candidate(rest: &str) -> Option<((u64, u64), usize)> {
    let w_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if w_len == 0 {
        return None;
    }
    let after_x = rest.get(w_len..)?.strip_prefix('x')?;
    let h_len = after_x.bytes().take_while(|b| b.is_ascii_digit()).count();
    if h_len == 0 {
        return None;
    }
    if let Some(next) = after_x.get(h_len..).and_then(|tail| tail.chars().next()) {
        if next.is_alphanumeric() || matches!(next, '_' | '+' | '-' | '.') {
            return None;
        }
    }
    let w: u64 = rest[..w_len].parse().ok()?;
    let h: u64 = after_x[..h_len].parse().ok()?;
    let (w, h) = sanitized_dims(w, h)?;
    Some(((u64::from(w), u64::from(h)), w_len + 1 + h_len))
}

/// Strict dims grammar (T1013): `<w>x<h>` where `w` and `h` are decimal
/// `u64` values `> 0` and `<= u32::MAX` (overflow — including strings
/// too long for `u64` — is `None`), joined by a lowercase `x` only
/// (`1920X1080` is rejected). No signs and no spaces *within* the
/// token; outer whitespace is trimmed. Two input shapes are accepted:
///
/// - bare: the whole trimmed input is exactly one token (`"1920x1080"`);
/// - legacy line form: an ffmpeg stream line whose comma-separated
///   field is the token (`", 1920x1080 [SAR 1:1 ...], 25 fps"`), as
///   passed by `parse_ffmpeg_probe`. In this form the token must end
///   at a non-gluing delimiter (whitespace, `,`, `[`, ...).
///
/// Behaviour changes vs the pre-T1013 parser (comma, then 2–5 digits,
/// `x`, 2–5 digits, anything after `h` ignored):
///
/// - zero on either side is now `None` (`00x1080`/`1920x00` previously
///   yielded `Some((0, _))`; single-digit `0x1080` was already `None`
///   via the old 2–5 digit rule, now via the value rule);
/// - values `> u32::MAX` on either side are now `None`;
/// - a glued suffix after `h` (`1920x1080abc`, `1920x1080p`) is now
///   rejected instead of ignored, and a rejected candidate no longer
///   short-circuits the line scan;
/// - bare inputs without a comma (`"1920x1080"`), 1-digit dims
///   (`5x5`), and 6+-digit dims fitting `u32` (`123456x1080`) are now
///   accepted (previously `None` by the digit-count rule).
///
/// Unchanged: uppercase `X`, signs, and internal spaces were already
/// rejected by the old digit-run/`x` scan and stay rejected.
pub fn parse_dims(input: &str) -> Option<(u64, u64)> {
    let trimmed = input.trim();
    // Bare form: the whole trimmed input is exactly one token.
    if let Some((dims, consumed)) = parse_dims_candidate(trimmed) {
        if consumed == trimmed.len() {
            return Some(dims);
        }
    }
    // Legacy line form: `match_indices` yields (byte index, ","); the
    // remainder must be taken from `input` at the index.
    for (idx, _) in input.match_indices(',') {
        let rest = input[idx + 1..].trim_start();
        if let Some((dims, _)) = parse_dims_candidate(rest) {
            return Some(dims);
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

/// Frame rate from a decimal or rational fps string (T1285), e.g.
/// an ffprobe `avg_frame_rate`/`r_frame_rate` value.
///
/// Grammar: the whole input is trimmed, then it is either a decimal
/// (`"30"`, `"29.97"`, `"23.976"`) or a rational `<num>/<den>`
/// (`"30/1"`, `"30000/1001"` — the ffprobe shape), each component
/// parsed in full as `f64`. No internal whitespace and no second
/// `/` (a second slash lands in the denominator parse and fails).
///
/// `Some` only when the result is finite, `> 0` and `<= 1000`.
/// `None` for: empty or junk (`"N/A"`, `"unknown"`, `"abc"`,
/// suffixed tokens like `"30fps"`), a zero denominator (`"30/0"`),
/// the ffprobe unknown marker `"0/0"` (and plain `"0"`), any
/// negative component (even `"-30000/-1001"`, whose quotient is
/// positive), non-finite operands or results (`"inf"`, `"NaN"`,
/// overflow), and results over the cap (`"1001"`, `"1000.001"`).
///
/// Integrator note: `MediaProbe` has no raw fps string field —
/// `frame_rate` is `Option<f64>` — and no Rust parser of ffprobe
/// `avg_frame_rate`/`r_frame_rate` JSON exists in this repo today,
/// so no such parse site was replaced. This is the helper such
/// a site should call on the raw string (feed `avg_frame_rate`,
/// falling back to `r_frame_rate`; `"0/0"` maps to `None` rather
/// than dividing by zero). Inside this file, `parse_ffmpeg_probe`
/// now routes its `fps`/`tbr` token through here, so fraction
/// tokens and the finite/`(0, 1000]` gate apply there too.
pub fn parse_frame_rate(value: &str) -> Option<f64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let result = if let Some((num, den)) = trimmed.split_once('/') {
        let num: f64 = num.parse().ok()?;
        let den: f64 = den.parse().ok()?;
        if num < 0.0 || den < 0.0 || den == 0.0 {
            return None;
        }
        num / den
    } else {
        trimmed.parse().ok()?
    };
    if result.is_finite() && result > 0.0 && result <= 1000.0 {
        Some(result)
    } else {
        None
    }
}

/// Format a frame rate for display (T1285): `{:.3}` with trailing
/// zeros (and then a bare trailing `.`) trimmed — `30.0 -> "30"`,
/// `29.97 -> "29.97"`, `24000/1001 -> "23.976"`.
///
/// Intentionally generic: no NTSC relabelling, so `30000/1001`
/// formats as `"29.97"`, not `"29.97 (30000/1001)"`. The 3-decimal
/// rounding is lossy (rates closer than 0.0005 collapse; the exact
/// NTSC value `29.970029...` becomes `"29.97"`), so do not
/// round-trip this string for exact timing — keep the `f64` (or
/// the original rational) instead. Non-finite or negative inputs
/// are not special-cased (`"inf"`, `"NaN"`, `"-29.97"` pass through
/// `{:.3}`); validate with the `parse_frame_rate` range first if
/// that matters to the caller.
pub fn format_frame_rate(fps: f64) -> String {
    let formatted = format!("{fps:.3}");
    if formatted.contains('.') {
        formatted
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        formatted
    }
}

/// The `fps`/`tbr` token immediately before `needle` on a video
/// stream line (`25 fps`, `30000/1001 fps`), gated through
/// `parse_frame_rate` (T1285) so fraction tokens are accepted and
/// non-finite / out-of-`(0, 1000]` values drop to `None`.
fn frame_rate_before(line: &str, needle: &str) -> Option<f64> {
    let pos = line.find(needle)?;
    let tok = line[..pos].split_whitespace().last()?;
    parse_frame_rate(tok.trim_end_matches(','))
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
        tags: StreamTags::default(),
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

/// Leading-space/tab count of `line` (ffmpeg indents with spaces:
/// stream lines by 2, a stream's `Metadata:` header by 4, its entries
/// by 6 in the fixtures above).
fn leading_indent(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .count()
}

/// Capture one trimmed metadata entry (`language        : eng`) into
/// `tags`: keys match case-insensitively, values are trimmed (and may
/// themselves contain `:`), empty values are ignored, and the first
/// non-empty value for a key wins.
fn capture_stream_tag(tags: &mut StreamTags, trimmed_entry: &str) {
    let Some((key, value)) = trimmed_entry.split_once(':') else {
        return;
    };
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    let key = key.trim();
    if key.eq_ignore_ascii_case("language") {
        if tags.language.is_none() {
            tags.language = Some(value.to_string());
        }
    } else if key.eq_ignore_ascii_case("title") {
        if tags.title.is_none() {
            tags.title = Some(value.to_string());
        }
    }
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
    // Index (into `probe.audio_streams`) of the audio stream whose
    // following `Metadata:` block is being collected, if any. Reset by
    // every stream line, so a video/attached-pic/subtitle stream's
    // metadata can never leak into an earlier audio stream's tags.
    // (There is no separate video-stream type in this file -- the video
    // fields live flat on `MediaProbe` -- so only audio streams carry
    // `StreamTags`.)
    let mut current_audio_stream: Option<usize> = None;
    // Indent of the current stream's (or container's) `Metadata:`
    // header while inside its block; entries are indented deeper than
    // the header (header 4, entries 6 in the fixtures above).
    let mut metadata_indent: Option<usize> = None;
    for line in stderr.lines() {
        if probe.start_timecode.is_none() {
            if let Some(tc) = parse_timecode_line(line) {
                probe.start_timecode = Some(tc);
            }
        }
        let indent = leading_indent(line);
        let trimmed = line.trim();
        let in_metadata_entry = matches!(metadata_indent, Some(mi) if indent > mi);
        // A stream line starts the (trimmed) line; an indented entry or
        // continuation inside a `Metadata:` block is never a new stream,
        // even when its value contains "Stream #...".
        let is_stream = trimmed.starts_with("Stream #") && !in_metadata_entry;
        if is_stream {
            in_video_stream = false;
            metadata_indent = None;
            current_audio_stream = None;
            if line.contains("Audio:") {
                probe.has_audio = true;
                probe.audio_streams.push(parse_audio_stream(line));
                current_audio_stream = Some(probe.audio_streams.len() - 1);
            }
        } else {
            // Track every `Metadata:` block (container, video, audio) so
            // indented entries/continuations are never mistaken for a
            // stream line above; only audio entries are captured below.
            // `get(..9)` (not `[..9]`) so a multibyte char near the slice
            // point cannot panic, as in `parse_timecode_line`.
            let is_metadata_header =
                matches!(trimmed.get(..9), Some(p) if p.eq_ignore_ascii_case("metadata:"))
                    && trimmed[9..].trim().is_empty();
            if is_metadata_header {
                metadata_indent = Some(indent);
            } else {
                if let Some(audio_idx) = current_audio_stream {
                    let in_metadata = matches!(metadata_indent, Some(mi) if indent > mi);
                    // Entries of a headerless block in synthetic fixtures:
                    // SAMPLE entries sit at indent 6 vs stream lines at 2,
                    // so an indented-enough (>= 4) line right after the
                    // stream line also counts as an entry.
                    let indented_entry = metadata_indent.is_none() && indent >= 4;
                    if in_metadata || indented_entry {
                        if let Some(stream) = probe.audio_streams.get_mut(audio_idx) {
                            capture_stream_tag(&mut stream.tags, trimmed);
                        }
                    }
                }
                // A line dedented to the header's level ends the block.
                if matches!(metadata_indent, Some(mi) if indent <= mi) {
                    metadata_indent = None;
                }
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
        // `parse_dims` already sanitizes; re-apply `sanitized_dims` at
        // the assignment so this path can never store a zero or
        // `> u32::MAX` dimension in `MediaProbe` (T1013).
        if let Some((w, h)) = parse_dims(line).and_then(|(w, h)| sanitized_dims(w, h)) {
            probe.width = Some(u64::from(w));
            probe.height = Some(u64::from(h));
        }
        // Via `parse_frame_rate` (T1285) instead of a bare `f64`
        // parse: fraction tokens (`30000/1001 fps`) now parse, and
        // non-finite / out-of-`(0, 1000]` values fall back to `tbr`
        // (then `None`) instead of being stored.
        let fps = frame_rate_before(line, "fps")
            .or_else(|| frame_rate_before(line, "tbr"));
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
        // T1080: the audio `Metadata:` block's `language` lands in
        // `tags`; no `title` key there, so it stays `None`.
        assert_eq!(audio.tags.language.as_deref(), Some("eng"));
        assert_eq!(audio.tags.title, None);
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

    // --- parse_dims / sanitized_dims strict grammar (T1013) -------------
    // Existing probe fixtures above are unchanged: their dims
    // (1920x1080, 720x480) are valid under the strict grammar. The
    // cases below pin the behaviour changes documented on
    // `parse_dims`: zero/overflow/glued-suffix rejects are new, as are
    // the bare-form and 1-digit/6+-digit accepts. Uppercase `X`,
    // signs, and internal spaces were already rejected and stay so.

    #[test]
    fn sanitized_dims_accepts_in_range_and_rejects_zero_or_overflow() {
        assert_eq!(sanitized_dims(1920, 1080), Some((1920, 1080)));
        assert_eq!(sanitized_dims(1, 1), Some((1, 1)));
        assert_eq!(
            sanitized_dims(u64::from(u32::MAX), u64::from(u32::MAX)),
            Some((u32::MAX, u32::MAX))
        );
        for (w, h) in [
            (0, 1080),
            (1920, 0),
            (0, 0),
            (u64::from(u32::MAX) + 1, 1080),
            (1920, u64::from(u32::MAX) + 1),
            (u64::MAX, u64::MAX),
        ] {
            assert_eq!(sanitized_dims(w, h), None, "{w}x{h}");
        }
    }

    #[test]
    fn parse_dims_accepts_bare_and_line_forms() {
        for (input, expected) in [
            ("1920x1080", (1920, 1080)),
            // Outer whitespace is trimmed.
            ("  1920x1080  ", (1920, 1080)),
            ("\t640x480\n", (640, 480)),
            // 1-digit dims: accepted now (no 2–5 digit rule).
            ("5x5", (5, 5)),
            // `u32::MAX` itself still fits.
            ("4294967295x1", (4294967295, 1)),
        ] {
            assert_eq!(parse_dims(input), Some(expected), "{input:?}");
        }
        // Legacy line form used by `parse_ffmpeg_probe` (unchanged).
        assert_eq!(
            parse_dims(
                "Stream #0:0: Video: h264 (High), yuv420p(progressive), \
                 1920x1080 [SAR 1:1 DAR 16:9], 25 fps"
            ),
            Some((1920, 1080))
        );
    }

    #[test]
    fn parse_dims_rejects_zero_uppercase_signs_spaces_and_overflow() {
        for input in [
            // Zero on either side (T1013 change for zero-padded forms).
            "0x1080",
            "1920x0",
            "0x0",
            "00x1080",
            "1920x00",
            // Only lowercase `x` separates (already rejected before).
            "1920X1080",
            // No spaces within the token (already rejected before).
            "1920 x1080",
            "1920x 1080",
            "1920 x 1080",
            "19 20x1080",
            // No signs (already rejected before).
            "+1920x1080",
            "-1920x1080",
            "1920x-1080",
            "1920x+1080",
            // `u32` overflow, and strings too long even for `u64`.
            "4294967296x1080",
            "1920x4294967296",
            "999999999999999999999999999x1080",
            // Malformed / glued suffix (glued suffix is a T1013 change).
            "",
            "1920",
            "1920x",
            "x1080",
            "1920xx1080",
            "1920x1080abc",
            "1920x1080.5",
        ] {
            assert_eq!(parse_dims(input), None, "{input:?}");
        }
        // Line form with a zero candidate is still `None` overall.
        assert_eq!(
            parse_dims("Stream #0:0: Video: h264, yuv420p, 0x1080, 25 fps"),
            None
        );
    }

    #[test]
    fn parse_ffmpeg_probe_rejects_zero_and_overflow_dims() {
        // T1013 wiring: dims go through `sanitized_dims` at assignment,
        // so a zero/overflow token leaves width/height `None` while
        // the stream still counts as video.
        for dims in ["0x1080", "1920x0", "4294967296x1080"] {
            let stderr = format!(
                "Input #0, mov, from 'clip.mp4':\n\
                 Duration: 00:00:01.00, start: 0, bitrate: 1 kb/s\n\
                 Stream #0:0: Video: h264 (High), yuv420p, {dims} \
                 [SAR 1:1 DAR 16:9], 25 fps\n"
            );
            let probe = parse_ffmpeg_probe(&stderr);
            assert!(probe.has_video, "{dims}");
            assert_eq!(probe.width, None, "{dims}");
            assert_eq!(probe.height, None, "{dims}");
        }
    }

    // --- StreamTags from stream `Metadata:` blocks (T1080) ---------------
    // Fixtures mirror SAMPLE's indentation: stream lines at 2 spaces,
    // `Metadata:` at 4, entries at 6. `tags` come from the metadata
    // entries only; the `(eng)` stream-header tag still populates the
    // separate `language` field, and container/video metadata never
    // leaks into an audio stream's tags.

    #[test]
    fn stream_tags_captured_from_eng_and_default_audio_metadata_blocks() {
        let stderr = r#"Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'clip.mp4':
  Metadata:
    title           : Container Title
    language        : xxx
  Duration: 00:01:23.45, start: 0.000000, bitrate: 1234 kb/s
  Stream #0:0(und): Video: h264 (High), yuv420p(progressive), 1920x1080 [SAR 1:1 DAR 16:9], 25 fps, 25 tbr, 90k tbn (default)
    Metadata:
      title           : Main Feature
      rotate          : 90
  Stream #0:1(eng): Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s (default)
    Metadata:
      language        : eng
      title           : English: Stereo
  Stream #0:2(fra): Audio: ac3, 48000 Hz, 5.1(side), 384 kb/s
    Metadata:
      TITLE           : French 5.1
      language        : fra
"#;
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.audio_streams.len(), 2);
        let eng = &probe.audio_streams[0];
        assert_eq!(eng.language.as_deref(), Some("eng"));
        assert_eq!(eng.tags.language.as_deref(), Some("eng"));
        // Values are trimmed and keep any later `:`; the video stream's
        // `Main Feature` title must not leak into the audio tags.
        assert_eq!(eng.tags.title.as_deref(), Some("English: Stereo"));
        let fra = &probe.audio_streams[1];
        assert_eq!(fra.language.as_deref(), Some("fra"));
        // Case-insensitive keys (`TITLE`).
        assert_eq!(fra.tags.title.as_deref(), Some("French 5.1"));
        assert_eq!(fra.tags.language.as_deref(), Some("fra"));
    }

    #[test]
    fn stream_tags_missing_metadata_yields_none_fields() {
        let stderr = r#"Input #0, mp3, from 'song.mp3':
  Metadata:
    title           : Container Song
    language        : eng
  Duration: 00:03:00.00, start: 0.000000, bitrate: 128 kb/s
  Stream #0:0(eng): Audio: mp3, 44100 Hz, stereo, fltp, 128 kb/s
  Stream #0:1: Audio: aac (LC), 48000 Hz, mono, fltp, 64 kb/s (default)
    Metadata:
      encoder         : Lavf61.1.101
      handler_name    : SoundHandler
  title             : Dedented After Block
"#;
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.audio_streams.len(), 2);
        // No metadata block at all: the header `(eng)` still fills
        // `language`, but `tags` stay empty (`None`/`None`) and the
        // container `title`/`language` above never leak in.
        assert_eq!(probe.audio_streams[0].language.as_deref(), Some("eng"));
        assert_eq!(probe.audio_streams[0].tags, StreamTags::default());
        // A metadata block without language/title keys (and a dedented
        // `title:` line that ends the block) also yields `None` fields.
        assert_eq!(
            probe.audio_streams[1].tags,
            StreamTags {
                language: None,
                title: None,
            }
        );
    }

    #[test]
    fn stream_tags_duplicate_keys_first_wins() {
        let stderr = r#"Input #0, mov, from 'clip.mp4':
  Duration: 00:00:10.00, start: 0.000000, bitrate: 1234 kb/s
  Stream #0:1(eng): Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s (default)
    Metadata:
      Language        : eng
      language        : fra
      TITLE           : First Title
      title           : Second Title
      language        : deu
"#;
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.audio_streams.len(), 1);
        assert_eq!(probe.audio_streams[0].tags.language.as_deref(), Some("eng"));
        assert_eq!(
            probe.audio_streams[0].tags.title.as_deref(),
            Some("First Title")
        );
    }

    #[test]
    fn stream_tags_indented_continuations_are_not_new_streams() {
        // Inside a `Metadata:` block (indent 6 > header 4) a line is an
        // entry/continuation even when it starts with (or the value
        // contains) "Stream #...": it must neither spawn a stream nor
        // end the block. The real next stream (indent 2) does both.
        let stderr = r#"Input #0, mov, from 'clip.mp4':
  Duration: 00:00:10.00, start: 0.000000, bitrate: 1234 kb/s
  Stream #0:1(eng): Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s (default)
    Metadata:
      language        : eng
      title           : Stream #0:9(eng): Audio: not-a-real-stream
      Stream #0:9(eng): Audio: fake, 8000 Hz, mono, 8 kb/s
      title           : Should Not Win
  Stream #0:2(fra): Audio: ac3, 48000 Hz, 5.1(side), 384 kb/s
    Metadata:
      language        : fra
"#;
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.audio_streams.len(), 2);
        let first = &probe.audio_streams[0];
        assert_eq!(first.codec, "aac");
        assert_eq!(first.sample_rate, 48000);
        assert_eq!(first.tags.language.as_deref(), Some("eng"));
        assert_eq!(
            first.tags.title.as_deref(),
            Some("Stream #0:9(eng): Audio: not-a-real-stream")
        );
        assert_eq!(probe.audio_streams[1].codec, "ac3");
        assert_eq!(probe.audio_streams[1].tags.language.as_deref(), Some("fra"));
        assert_eq!(probe.audio_streams[1].tags.title, None);
    }

    #[test]
    fn stream_tags_indented_entries_without_metadata_header_are_captured() {
        // ffmpeg always prints the `Metadata:` header, but synthetic
        // headerless blocks still land under the indent rule: entries
        // are indented well past the stream line (SAMPLE: 6 vs 2).
        let stderr = r#"Input #0, mov, from 'clip.mp4':
  Duration: 00:00:10.00, start: 0, bitrate: 1 kb/s
  Stream #0:0(eng): Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s
      language        : eng
      title           : Headerless
"#;
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.audio_streams.len(), 1);
        assert_eq!(probe.audio_streams[0].tags.language.as_deref(), Some("eng"));
        assert_eq!(
            probe.audio_streams[0].tags.title.as_deref(),
            Some("Headerless")
        );
    }

    // --- parse_frame_rate / format_frame_rate (T1285) ---------------------
    // `MediaProbe` has no raw fps string field and no Rust
    // `avg_frame_rate` parse site exists to rewire, so these pin the
    // new pub helpers directly; the probe-level test below pins the
    // `fps`/`tbr` site in `parse_ffmpeg_probe` that now routes
    // through `parse_frame_rate`.

    #[test]
    fn parse_frame_rate_accepts_decimal_and_fraction_forms() {
        for (input, expected) in [
            ("30/1", 30.0),
            ("25/1", 25.0),
            // NTSC rationals in ffprobe `avg_frame_rate` shape.
            ("30000/1001", 30000.0 / 1001.0),
            ("24000/1001", 24000.0 / 1001.0),
            ("60000/1001", 60000.0 / 1001.0),
            ("120000/1001", 120000.0 / 1001.0),
            ("48000/1001", 48000.0 / 1001.0),
            ("30", 30.0),
            ("29.97", 29.97),
            ("23.976", 23.976),
            ("59.94", 59.94),
            ("0.5", 0.5),
            ("1/2", 0.5),
            // Outer whitespace is trimmed (spaces, tab, newline).
            (" 29.97 ", 29.97),
            ("\t30000/1001\n", 30000.0 / 1001.0),
            // Cap is inclusive, in both forms.
            ("1000", 1000.0),
            ("1000/1", 1000.0),
            ("2000/2", 1000.0),
        ] {
            let got = parse_frame_rate(input).unwrap_or_else(|| panic!("{input:?}"));
            assert!(
                (got - expected).abs() < 1e-9,
                "{input:?}: got {got}, expected {expected}"
            );
        }
        // Exact integer results stay exact.
        assert_eq!(parse_frame_rate("30/1"), Some(30.0));
        assert_eq!(parse_frame_rate("30"), Some(30.0));
    }

    #[test]
    fn parse_frame_rate_rejects_zero_denominators_unknowns_negatives_and_over_cap() {
        for input in [
            // Zero denominator / ffprobe unknown / plain zero.
            "30/0",
            "30/0.0",
            "0/0",
            "0/1",
            "0",
            "0.0",
            // Negative anywhere, even when the quotient is positive.
            "-30",
            "-29.97",
            "-30/1",
            "30/-1",
            "-30000/-1001",
            // Over the 1000 cap (both forms, just past the boundary).
            "1001",
            "1001/1",
            "1000.001",
            "2000/1",
            // Non-finite operands / results.
            "inf",
            "NaN",
            "inf/1",
            "30/inf",
            "1e309",
        ] {
            assert_eq!(parse_frame_rate(input), None, "{input:?}");
        }
    }

    #[test]
    fn parse_frame_rate_rejects_junk() {
        for input in [
            "",
            "   ",
            "N/A",
            "unknown",
            "abc",
            // Suffixed tokens are junk for a whole-value parser; the
            // probe extracts the token before `fps`/`tbr` itself.
            "30fps",
            "29.97abc",
            "30000/1001fps",
            // Malformed rationals.
            "30/1/2",
            "30/",
            "/1",
            "/",
            "30//1",
            // No internal whitespace within the token.
            "30 /1",
            "30/ 1",
            "30 / 1",
            "3 0",
            // Other junk shapes.
            "1_000",
            "30,25",
            ".",
            "--30",
            "30..0",
        ] {
            assert_eq!(parse_frame_rate(input), None, "{input:?}");
        }
    }

    #[test]
    fn format_frame_rate_trims_three_decimal_formatting() {
        for (fps, expected) in [
            (30.0, "30"),
            (25.0, "25"),
            (1000.0, "1000"),
            (0.0, "0"),
            (29.97, "29.97"),
            (23.976, "23.976"),
            (59.94, "59.94"),
            (119.88, "119.88"),
            (0.5, "0.5"),
            // Exact NTSC rationals round to 3 decimals, no relabelling.
            (30000.0 / 1001.0, "29.97"),
            (24000.0 / 1001.0, "23.976"),
            (60000.0 / 1001.0, "59.94"),
            (120000.0 / 1001.0, "119.88"),
        ] {
            assert_eq!(format_frame_rate(fps), expected, "{fps}");
        }
        // Round-trip through the parser lands on the trimmed form.
        assert_eq!(
            format_frame_rate(parse_frame_rate("30000/1001").expect("ntsc rate")),
            "29.97"
        );
    }

    #[test]
    fn parse_ffmpeg_probe_frame_rate_routes_fps_and_tbr_through_parse_frame_rate() {
        // Fraction token before `fps` now parses (the bare `f64`
        // parse before T1285 dropped it) and `fps` wins over `tbr`.
        let stderr = "Input #0, mov, from 'clip.mp4':\n\
              Duration: 00:00:01.00, start: 0, bitrate: 1 kb/s\n\
              Stream #0:0: Video: h264 (High), yuv420p, 1920x1080 [SAR 1:1 DAR 16:9], 30000/1001 fps, 25 tbr, 90k tbn\n";
        let probe = parse_ffmpeg_probe(stderr);
        let fps = probe.frame_rate.expect("fraction fps");
        assert!((fps - 30000.0 / 1001.0).abs() < 1e-9, "frame rate was {fps}");

        // An unusable `fps` token (ffprobe-style `0/0`) falls back to
        // `tbr`, exactly as a `0 fps` token did before T1285.
        let stderr = "Input #0, mov, from 'clip.mp4':\n\
              Duration: 00:00:01.00, start: 0, bitrate: 1 kb/s\n\
              Stream #0:0: Video: h264 (High), yuv420p, 1920x1080 [SAR 1:1 DAR 16:9], 0/0 fps, 25 tbr, 90k tbn\n";
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.frame_rate, Some(25.0));

        // Over-cap rates are dropped by the (0, 1000] gate; the
        // stream still counts as video, just with no frame rate.
        for rate in ["2000 fps", "inf fps"] {
            let stderr = format!(
                "Input #0, mov, from 'clip.mp4':\n\
                 Duration: 00:00:01.00, start: 0, bitrate: 1 kb/s\n\
                 Stream #0:0: Video: h264 (High), yuv420p, 1920x1080 \
                 [SAR 1:1 DAR 16:9], {rate}, 90k tbn\n"
            );
            let probe = parse_ffmpeg_probe(&stderr);
            assert!(probe.has_video, "{rate}");
            assert_eq!(probe.frame_rate, None, "{rate}");
        }
    }
}
