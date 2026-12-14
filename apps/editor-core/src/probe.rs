//! Pure ffmpeg-probe stderr parsers (Wave 1 `editor-core` extraction, T543):
//! copied verbatim from `apps/desktop-tauri/src-tauri/src/commands/media.rs`
//! (`MediaProbe`/`AudioStreamProbe`, `parse_ffmpeg_probe` and its pure
//! helpers) -- see `ci-logs/NATIVE-CORE-SHARING.md` sections 5.4/6.
//!
//! Pure text functions here, plus spawn runners (`run_ffprobe_json`,
//! T1448, and its timeout variant `run_ffprobe_json_with_timeout`,
//! T1514) at the end of the file: no `AppHandle`, and no I/O beyond
//! those runners' single subprocess (plus, for the timed runner, its
//! temporary stdout file -- see its pipe-deadlock note). The loudness
//! runners (`probe_with_loudness` / `probe_with_loudness_strict`,
//! T1695) additionally spawn the `loudnorm` measuring pass via
//! `crate::audio_probe::measure_loudnorm_timed`.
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
//! Spawn exception (T1448/T1514): `run_ffprobe_json` /
//! `run_ffprobe_json_with_timeout` / `sibling_ffprobe_path` below are
//! the subprocess runners over `parse_ffprobe_json`; the parsers
//! themselves stay pure.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Per-stream tags from the indented `Metadata:` block following a
/// stream line in `ffmpeg -i` stderr (T1080). `language` is the metadata
/// value only; the `(eng)` in the stream header itself continues to
/// populate `AudioStreamProbe::language`. Both fields stay `None` when
/// the metadata block (or the key) is absent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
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

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStreamProbe {
    pub index: u64,
    pub codec: String,
    pub channels: u64,
    pub sample_rate: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// `language`/`title` keys from the stream's `Metadata:` block;
    /// omitted from JSON when both are absent. `default` lets legacy
    /// JSON serialized before `tags` existed deserialize to empty.
    #[serde(default, skip_serializing_if = "StreamTags::is_empty")]
    pub tags: StreamTags,
}

/// Simplified port of Electron `MediaProbe` (`ingest/probe-media.ts` `parseFfmpegProbe`,
/// merged with `sidecar/probe-streams.ts` audio-stream indexes/languages).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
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
    /// Raw sample aspect ratio token (`"8:9"`) as reported by the
    /// stream (T1731, MIGRATION 3.17.4 PARTIAL). Unlike
    /// `pixel_aspect_ratio`, an explicit square `"1:1"` is kept;
    /// absent / unparseable (`"0:1"`, `"N/A"`) stays `None`.
    /// Omitted from JSON when `None`; legacy JSON without the key
    /// deserializes to `None` via `default`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_aspect_ratio: Option<String>,
    /// Colour primaries tag (e.g. `"bt709"`, `"bt2020"`), as printed
    /// by ffmpeg (T1731); `"unknown"`/`"unspecified"` stay `None`.
    /// Omitted from JSON when `None`; legacy JSON without the key
    /// deserializes to `None` via `default`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_primaries: Option<String>,
    /// Colour transfer tag (e.g. `"bt709"`, `"smpte2084"`,
    /// `"arib-std-b67"`), as printed by ffmpeg (T1731);
    /// `"unknown"`/`"unspecified"` stay `None`. Omitted from JSON
    /// when `None`; legacy JSON without the key deserializes to
    /// `None` via `default`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_transfer: Option<String>,
    /// Colour space (matrix) tag (e.g. `"bt709"`, `"bt2020nc"`), as
    /// printed by ffmpeg (T1731); `"unknown"`/`"unspecified"` stay
    /// `None`. Omitted from JSON when `None`; legacy JSON without
    /// the key deserializes to `None` via `default`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_space: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_timecode: Option<String>,
    /// Demuxer ffmpeg picked (`mov,mp4,m4a,3gp,3g2,mj2`, `mxf`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    pub has_video: bool,
    pub has_audio: bool,
    pub audio_streams: Vec<AudioStreamProbe>,
    /// Integrated loudness from the first `loudnorm` measuring pass
    /// (T1695, MIGRATION 3.17.4 PARTIAL), attached only by
    /// [`probe_with_loudness`] / [`probe_with_loudness_strict`]; stays
    /// `None` for the pure parsers (`parse_ffmpeg_probe` /
    /// `parse_ffprobe_json`) and whenever loudness was not measured.
    /// Omitted from JSON when `None`; `Default` (derived) yields
    /// `None`, so existing `..Default::default()` constructions are
    /// unaffected. The `serialize_with` shim exists because
    /// `crate::audio_probe::LoudnormStats` does not itself derive
    /// `Serialize` -- see `serialize_loudness_option` below.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_loudness_option",
        deserialize_with = "deserialize_loudness_option"
    )]
    pub loudness: Option<crate::audio_probe::LoudnormStats>,
}

/// `Serialize` shim for [`MediaProbe::loudness`] (T1695): emits the
/// five `LoudnormStats` fields verbatim (snake_case, the `loudnorm`
/// JSON summary's own key spellings) so the derived `Serialize` on
/// `MediaProbe` composes without `LoudnormStats` deriving `Serialize`
/// in `audio_probe.rs` (verified: it derives only `Debug`/`Clone`/
/// `Copy`/`PartialEq`). Confined to this file by the T1695 scope;
/// integrator note: once `audio_probe.rs` adds
/// `#[derive(Serialize)]` to `LoudnormStats`, drop this shim and the
/// `serialize_with` attribute.
fn serialize_loudness_option<S>(
    loudness: &Option<crate::audio_probe::LoudnormStats>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match loudness {
        None => serializer.serialize_none(),
        Some(stats) => {
            use serde::ser::SerializeStruct;
            let mut state = serializer.serialize_struct("LoudnormStats", 5)?;
            state.serialize_field("input_i", &stats.input_i)?;
            state.serialize_field("input_tp", &stats.input_tp)?;
            state.serialize_field("input_lra", &stats.input_lra)?;
            state.serialize_field("input_thresh", &stats.input_thresh)?;
            state.serialize_field("target_offset", &stats.target_offset)?;
            state.end()
        }
    }
}

/// Wire shape of [`MediaProbe::loudness`] as emitted by
/// `serialize_loudness_option` (its snake_case field names verbatim),
/// for the deserializer below (T1731: `MediaProbe` gains
/// `Deserialize` so its serde roundtrip -- including legacy JSON
/// missing the T1731 colour/SAR keys -- is testable; the shim pair
/// exists because `LoudnormStats` itself derives neither trait, see
/// `serialize_loudness_option` above).
#[derive(Deserialize)]
struct LoudnessWire {
    input_i: f64,
    input_tp: f64,
    input_lra: f64,
    input_thresh: f64,
    target_offset: f64,
}

/// `Deserialize` counterpart of `serialize_loudness_option`:
/// `null`/absent (`default` handles a missing key) is `None`, an
/// object with the five loudnorm fields maps back onto
/// `LoudnormStats`.
fn deserialize_loudness_option<'de, D>(
    deserializer: D,
) -> Result<Option<crate::audio_probe::LoudnormStats>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let wire = Option::<LoudnessWire>::deserialize(deserializer)?;
    Ok(wire.map(|wire| crate::audio_probe::LoudnormStats {
        input_i: wire.input_i,
        input_tp: wire.input_tp,
        input_lra: wire.input_lra,
        input_thresh: wire.input_thresh,
        target_offset: wire.target_offset,
    }))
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

/// Greatest common divisor of two integers by Euclid's algorithm
/// (T1863): `gcd_u64(48, 36) == 12`, and `gcd_u64(0, n) ==
/// gcd_u64(n, 0) == n`. `gcd_u64(0, 0) == 0` by falling through the
/// loop (no positive divisor exists for that pair), so callers must
/// guard the both-zero case before dividing by the result --
/// `display_aspect_ratio` returns `"unknown"` before reducing.
pub fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

/// Display aspect ratio (`"16:9"`, `"64:27"`, `"1:1"`) for a
/// `width` x `height` frame of sample pixels with pixel aspect
/// ratio `pixel_aspect_ratio` (T1863; cf. the `sample_aspect_ratio`
/// `"4:3"` golden, whose display ratio is `"64:27"`).
///
/// Effective display width is `width * par`, where `par` is
/// `pixel_aspect_ratio` unwrapped to `1.0` when `None` and
/// sanitized to `1.0` unless finite and `> 0` (so `NaN`, infinite,
/// zero and negative values all mean square pixels). Rounding:
/// the effective width and the height are both rounded to the
/// nearest integer (`f64::round`, halves away from zero; the
/// height is a `u32` so its rounding is the identity) and cast to
/// `u64` (the cast saturates at `u64::MAX` for huge finite PARs),
/// then the pair is reduced by `gcd_u64` and formatted `"{w}:{h}"`.
/// The rounding is lossy for non-integer PARs -- e.g. an effective
/// width of `2560.5` counts as `2561` -- so do not round-trip the
/// string back to an exact PAR.
///
/// Zero dimensions have no display ratio: `width == 0` or
/// `height == 0` returns exactly `"unknown"`.
pub fn display_aspect_ratio(
    width: u32,
    height: u32,
    pixel_aspect_ratio: Option<f64>,
) -> String {
    if width == 0 || height == 0 {
        return "unknown".to_string();
    }
    let par = pixel_aspect_ratio
        .filter(|par| par.is_finite() && *par > 0.0)
        .unwrap_or(1.0);
    let w_rounded = (width as f64 * par).round() as u64;
    let h_rounded = height as u64;
    let g = gcd_u64(w_rounded, h_rounded);
    if g == 0 {
        return "unknown".to_string();
    }
    format!("{}:{}", w_rounded / g, h_rounded / g)
}

/// One-line human-readable summary of a [`MediaProbe`] (T1894):
/// the present parts joined by `" · "`, in dims / fps / codec
/// order -- raw stored dimensions `"{w}x{h}"` when both are
/// present and `> 0` (deliberately *not* the reduced display
/// aspect ratio of [`display_aspect_ratio`]), then
/// `"{fps}fps"` via [`format_frame_rate`] when `frame_rate` is
/// finite and `> 0`, then `video_codec` uppercased when
/// non-blank. An empty probe (no usable part) yields exactly
/// `"unknown media"`.
pub fn probe_summary_label(probe: &MediaProbe) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let (Some(w), Some(h)) = (probe.width, probe.height) {
        if w > 0 && h > 0 {
            parts.push(format!("{w}x{h}"));
        }
    }
    if let Some(fps) = probe
        .frame_rate
        .filter(|fps| fps.is_finite() && *fps > 0.0)
    {
        parts.push(format!("{}fps", format_frame_rate(fps)));
    }
    if let Some(codec) = probe
        .video_codec
        .as_deref()
        .map(str::trim)
        .filter(|codec| !codec.is_empty())
    {
        parts.push(codec.to_uppercase());
    }
    if parts.is_empty() {
        "unknown media".to_string()
    } else {
        parts.join(" · ")
    }
}

/// Number of audio streams in `probe` (T1941): the length of
/// [`MediaProbe::audio_streams`].
pub fn audio_stream_count(probe: &MediaProbe) -> usize {
    probe.audio_streams.len()
}

/// Whether `probe` has any audio stream (T1941): derived from
/// [`audio_stream_count`] (`> 0`), not from the stored
/// [`MediaProbe::has_audio`] field, so hand-built probes whose
/// field and stream list disagree follow the stream list here.
pub fn has_audio(probe: &MediaProbe) -> bool {
    audio_stream_count(probe) > 0
}

/// Whether `probe` has video (T2135): the stored
/// [`MediaProbe::has_video`] flag verbatim, not re-derived from
/// `width`/`height`/`video_codec` -- the parsers set the flag when
/// they see a (non-attached-pic) video stream, so e.g. a stream
/// with invalid dims still counts, while hand-built probes follow
/// the field alone. Deliberately named `probe_has_video`, distinct
/// from the field and from [`has_audio`] (T1941), which derives
/// from the audio stream list rather than [`MediaProbe::has_audio`].
pub fn probe_has_video(probe: &MediaProbe) -> bool {
    probe.has_video
}

/// Language of the first (primary) audio stream (T1941), taken from
/// that stream's `tags.language` (metadata block, T1080/T1812),
/// falling back to its header-derived `language` field when the
/// tags carry none. Only the first stream is consulted (later
/// streams are not scanned); returns `None` when there are no
/// audio streams or the first stream has neither value.
pub fn primary_audio_language(probe: &MediaProbe) -> Option<&str> {
    let first = probe.audio_streams.first()?;
    first
        .tags
        .language
        .as_deref()
        .or(first.language.as_deref())
}

/// Duration label for a [`MediaProbe`] (T1958): its
/// [`MediaProbe::duration`] (`Option<f64>` seconds) rendered by
/// [`format_duration_secs_label`]. A missing (`None`), zero,
/// negative or non-finite duration yields exactly `"0:00.0"`.
pub fn probe_duration_label(probe: &MediaProbe) -> String {
    probe
        .duration
        .map_or_else(|| "0:00.0".to_string(), format_duration_secs_label)
}

/// Format a duration in seconds as `"{minutes}:{seconds:04.1}"`
/// (T1958): the total is first rounded to the nearest tenth of a
/// second, then split -- so `65.5` is `"1:05.5"` and a value that
/// rounds up across a minute boundary (`59.97`) is `"1:00.0"`, never
/// `"0:60.0"`. Minutes are unpadded and unbounded (there is no hours
/// component: `3600.0` is `"60:00.0"`). Zero, negative and
/// non-finite (`NaN`/infinite) inputs yield exactly `"0:00.0"`.
pub fn format_duration_secs_label(sec: f64) -> String {
    if !sec.is_finite() || sec <= 0.0 {
        return "0:00.0".to_string();
    }
    let total_tenths = (sec * 10.0).round() as u64;
    let minutes = total_tenths / 600;
    let seconds = (total_tenths % 600) as f64 / 10.0;
    format!("{minutes}:{seconds:04.1}")
}

/// Loudness summary label for measured loudnorm stats (T2011):
/// exactly `"I={:.1} LUFS · TP={:.1} dBTP · LRA={:.1}"`, taken from
/// [`crate::audio_probe::LoudnormStats::input_i`],
/// [`crate::audio_probe::LoudnormStats::input_tp`] and
/// [`crate::audio_probe::LoudnormStats::input_lra`], each rendered to
/// one decimal place. The remaining stats (`input_thresh`,
/// `target_offset`) are not shown.
pub fn loudness_summary_label(stats: &crate::audio_probe::LoudnormStats) -> String {
    format!(
        "I={:.1} LUFS · TP={:.1} dBTP · LRA={:.1}",
        stats.input_i, stats.input_tp, stats.input_lra
    )
}

/// Loudness label for a [`MediaProbe`] (T2011): when
/// [`MediaProbe::loudness`] is `Some`, its
/// [`loudness_summary_label`]; otherwise exactly `"loudness unknown"`.
pub fn probe_loudness_label(probe: &MediaProbe) -> String {
    match &probe.loudness {
        Some(stats) => loudness_summary_label(stats),
        None => "loudness unknown".to_string(),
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

/// Colour tags carried on a video stream line (T1731), internal to
/// `parse_ffmpeg_probe`'s first-video assignment.
#[derive(Debug, Default)]
struct StreamColorInfo {
    primaries: Option<String>,
    transfer: Option<String>,
    space: Option<String>,
}

/// ffmpeg colour-primaries names (`avutil` `color_primaries` table)
/// recognised by the single-token stderr form below.
const COLOR_PRIMARIES_TOKENS: &[&str] = &[
    "bt709", "bt470m", "bt470bg", "smpte170m", "smpte240m", "film", "bt2020", "smpte428",
    "smpte431", "smpte432", "jedec-p22",
];
/// ffmpeg colour-transfer (`color_trc`) names recognised by the
/// single-token stderr form; both `-` and `_` spellings of the
/// BT.2020 10/12-bit names are listed (ffprobe prints `-`, the
/// `ffmpeg` CLI also accepts `_`).
const COLOR_TRANSFER_TOKENS: &[&str] = &[
    "bt709", "gamma", "bt470m", "bt470bg", "smpte170m", "smpte240m", "linear", "log100",
    "log316", "iec61966-2-4", "bt1361e", "iec61966-2-1", "bt2020-10", "bt2020_10",
    "bt2020-12", "bt2020_12", "smpte2084", "smpte428", "arib-std-b67",
];
/// ffmpeg colour-space (matrix) names recognised by the
/// single-token stderr form.
const COLOR_SPACE_TOKENS: &[&str] = &[
    "rgb", "bt709", "fcc", "bt470bg", "smpte170m", "smpte240m", "ycgco", "bt2020nc",
    "bt2020c", "smpte2084", "chroma-derived-nc", "chroma-derived-c", "ictcp",
];

fn token_in_color_tokens(tokens: &[&str], token: &str) -> bool {
    tokens.iter().any(|candidate| candidate.eq_ignore_ascii_case(token))
}

/// A single ffmpeg name token (`bt2020nc`, `arib-std-b67`, `tv`):
/// non-empty, ASCII alphanumerics / `_` / `-` only (no spaces or
/// parens, so field-order phrases never qualify).
fn is_color_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

/// Trimmed colour tag, or `None` for empty / `unknown` /
/// `unspecified` (ffmpeg's untagged spellings, filtered exactly as
/// the desktop `probe-source` colour parser filters them).
fn known_color_token(token: &str) -> Option<String> {
    let token = token.trim();
    if token.is_empty()
        || token.eq_ignore_ascii_case("unknown")
        || token.eq_ignore_ascii_case("unspecified")
    {
        None
    } else {
        Some(token.to_string())
    }
}

/// Content of the pixel-format parenthesis on a stream line:
/// the parenthesised group in the *second* top-level
/// (paren-depth 0) comma-separated field after `Video:` -- the
/// pixel-format field (`yuv420p10le(tv, ...)`). Restricting to
/// that field keeps codec profile / fourcc groups in the first
/// field (`(Main 10)`, `(avc1 / 0x...)`) out of colour parsing.
fn pix_fmt_paren_content(line: &str) -> Option<&str> {
    let after_video = &line[line.find("Video:")? + "Video:".len()..];
    let mut depth = 0usize;
    let mut field_index = 0usize;
    let mut field_start: Option<usize> = None;
    let mut field_end = after_video.len();
    for (idx, ch) in after_video.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                if field_index == 1 {
                    field_end = idx;
                    break;
                }
                field_index += 1;
                if field_index == 1 {
                    field_start = Some(idx + ch.len_utf8());
                }
            }
            _ => {}
        }
    }
    let field = &after_video[field_start?..field_end];
    let open = field.find('(')?;
    let content_start = open + 1;
    let mut depth = 1usize;
    for (idx, ch) in field[content_start..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&field[content_start..content_start + idx]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Split on commas at paren depth 0 (a nested group such as
/// `top coded first(progressive)` stays one component).
fn split_top_level_commas(content: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (idx, ch) in content.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&content[start..idx]);
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&content[start..]);
    parts
}

/// Colour tags from a video stream line's pixel-format parenthesis
/// (T1731). Documented token match -- two shapes ffmpeg prints:
///
/// - slash triple `space/primaries/transfer`, e.g.
///   `yuv420p10le(tv, bt2020nc/bt2020/arib-std-b67)` ->
///   space `bt2020nc`, primaries `bt2020`, transfer
///   `arib-std-b67`; `bt709/unknown/unknown` -> space `bt709`
///   only (`unknown`/`unspecified` parts stay `None`). Positional:
///   a part fills its slot even when its name also appears in
///   another vocabulary (`bt709` in all three slots stays three
///   `bt709`s).
/// - single-token short form, e.g. `yuv420p(tv, bt709,
///   progressive)`: the token is classified against the
///   space / primaries / transfer vocabularies above, space
///   first on ties (so a lone `bt709`/`smpte170m` is the colour
///   *space* and does not imply primaries/transfer), then
///   primaries (e.g. lone `bt2020`), then transfer (e.g. lone
///   `arib-std-b67`).
///
/// Range (`tv`/`pc`) and field-order (`progressive`, `top coded
/// first(progressive)`) components match no vocabulary and are
/// ignored. First assignment per slot wins; no parenthesis (or
/// no recognised token) yields all `None`.
fn parse_stream_color_info(line: &str) -> StreamColorInfo {
    let mut info = StreamColorInfo::default();
    let Some(content) = pix_fmt_paren_content(line) else {
        return info;
    };
    for component in split_top_level_commas(content) {
        let component = component.trim();
        if component.is_empty() {
            continue;
        }
        if component.contains('/') {
            let parts: Vec<&str> = component.split('/').map(|part| part.trim()).collect();
            if parts.len() == 3 && parts.iter().all(|part| is_color_token(part)) {
                if info.space.is_none() {
                    info.space = known_color_token(parts[0]);
                }
                if info.primaries.is_none() {
                    info.primaries = known_color_token(parts[1]);
                }
                if info.transfer.is_none() {
                    info.transfer = known_color_token(parts[2]);
                }
            }
            continue;
        }
        if !is_color_token(component) {
            continue;
        }
        if info.space.is_none() && token_in_color_tokens(COLOR_SPACE_TOKENS, component) {
            info.space = known_color_token(component);
        } else if info.primaries.is_none()
            && token_in_color_tokens(COLOR_PRIMARIES_TOKENS, component)
        {
            info.primaries = known_color_token(component);
        } else if info.transfer.is_none()
            && token_in_color_tokens(COLOR_TRANSFER_TOKENS, component)
        {
            info.transfer = known_color_token(component);
        }
    }
    info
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
                    if n > 0 && d > 0 {
                        // Raw string keeps an explicit square `1:1`
                        // (T1731); the `f64` stays omitted when square.
                        probe.sample_aspect_ratio = Some(format!("{n}:{d}"));
                        if n != d {
                            probe.pixel_aspect_ratio = Some(n as f64 / d as f64);
                        }
                    }
                }
            }
        }
        // Colour tags from the pixel-format parenthesis (T1731;
        // token match documented on `parse_stream_color_info`).
        let color = parse_stream_color_info(line);
        probe.color_primaries = color.primaries;
        probe.color_transfer = color.transfer;
        probe.color_space = color.space;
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

// --- ffprobe JSON parsing (T1414) ---------------------------------------
// `serde_json` is already an `editor-core` dependency (Cargo.toml:
// `serde_json = "1"`), so this stays a pure text -> `MediaProbe`
// function with no process spawn or I/O, like `parse_ffmpeg_probe`.

/// Trimmed string value, or `None` for absent / non-string / empty.
fn json_string_trimmed(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// ffprobe colour tag (`color_primaries` / `color_transfer` /
/// `color_space`, T1731): the direct trimmed string, or `None`
/// for absent / non-string / empty / `"unknown"` /
/// `"unspecified"` (ffmpeg's untagged spellings, filtered exactly
/// as `known_color_token` filters the stderr forms).
fn json_color_tag(value: Option<&Value>) -> Option<String> {
    json_string_trimmed(value).filter(|tag| {
        !tag.eq_ignore_ascii_case("unknown") && !tag.eq_ignore_ascii_case("unspecified")
    })
}

/// One `tags` entry by case-insensitive key (mirroring
/// `capture_stream_tag`, T1080): the value must be a string, is
/// trimmed, and empty values are ignored (a later case-variant key
/// with a non-empty value can still win). Non-string values and a
/// missing/non-object `tags` yield `None`.
fn json_tag_value(tags: Option<&Value>, key: &str) -> Option<String> {
    let obj = tags?.as_object()?;
    for (entry_key, entry_value) in obj {
        if entry_key.eq_ignore_ascii_case(key) {
            if let Some(text) = entry_value.as_str() {
                let text = text.trim();
                if !text.is_empty() {
                    return Some(text.to_string());
                }
            }
        }
    }
    None
}

/// `StreamTags` from an ffprobe stream's `tags` object (T1080
/// mapping): `language`/`title` keys only, everything else dropped.
fn stream_tags_from(tags: Option<&Value>) -> StreamTags {
    StreamTags {
        language: json_tag_value(tags, "language"),
        title: json_tag_value(tags, "title"),
    }
}

/// The `AudioStreamProbe::language` field from a `tags.language`
/// value. In stderr output this field comes from the stream-header
/// `(eng)` tag, which `parse_stream_index_and_language` accepts
/// only when it is at least two alphabetic characters and not
/// `und` (case-insensitive), preserving the original case. JSON
/// has no `(xx)` header, so the equivalent value here is
/// `tags.language`, subjected to that same header rule; the
/// verbatim (trimmed) value still lands in `StreamTags::language`,
/// exactly as a `language` metadata entry does in stderr.
fn language_field_from_tag(tag: Option<&str>) -> Option<String> {
    let tag = tag?;
    if tag.len() >= 2 && tag.chars().all(|c| c.is_ascii_alphabetic()) && !tag.eq_ignore_ascii_case("und") {
        Some(tag.to_string())
    } else {
        None
    }
}

/// Whole-value `u64` from an ffprobe numeric field. ffprobe emits
/// most of these as strings (`"48000"`, `"1234000"`, `"N/A"`), so
/// strings are trimmed and parsed in full as `u64` (junk, signs,
/// decimals and empty strings are `None`); JSON numbers are taken
/// as `u64`/`i64` when non-negative, or as an integral `f64`.
fn parse_json_u64(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    if let Some(text) = value.as_str() {
        return text.trim().parse::<u64>().ok();
    }
    if let Some(n) = value.as_u64() {
        return Some(n);
    }
    if let Some(n) = value.as_i64() {
        return u64::try_from(n).ok();
    }
    let f = value.as_f64()?;
    if f.is_finite() && f >= 0.0 && f.fract() == 0.0 {
        Some(f as u64)
    } else {
        None
    }
}

/// ffprobe `bit_rate` fields (strings on the wire): whole-value
/// `u64` parse via `parse_json_u64`, so non-numeric junk (`"N/A"`,
/// `"12x"`) is `None` rather than a partial parse.
fn parse_json_bit_rate(value: Option<&Value>) -> Option<u64> {
    parse_json_u64(value)
}

/// `f64` from a JSON number or a trimmed numeric string; `None`
/// for anything else. Callers gate finiteness/range as needed.
fn parse_json_f64(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    if let Some(text) = value.as_str() {
        return text.trim().parse::<f64>().ok();
    }
    value.as_f64()
}

/// A duration in seconds from a stream/format `duration` field:
/// finite and `>= 0`, else `None` (so `"N/A"` and negatives fall
/// through to the next duration fallback below).
fn parse_json_duration(value: Option<&Value>) -> Option<f64> {
    parse_json_f64(value).filter(|d| d.is_finite() && *d >= 0.0)
}

/// Frame rate from an `avg_frame_rate`/`r_frame_rate` field (T1285):
/// strings go through `parse_frame_rate` unchanged (`"30000/1001"`,
/// `"0/0"` -> `None`); numbers are rendered and put through the
/// same `(0, 1000]` gate.
fn json_frame_rate(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    match value {
        Value::String(text) => parse_frame_rate(text),
        Value::Number(_) => parse_json_f64(Some(value)).and_then(|n| parse_frame_rate(&n.to_string())),
        _ => None,
    }
}

/// ffprobe boolean-ish fields (`interlaced_frame`,
/// `disposition.attached_pic`): JSON `true`/`1`, or the strings
/// `"1"`/`"true"` (any case); everything else is false.
fn json_truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Some(Value::String(s)) => matches!(s.trim(), "1" | "true" | "True" | "TRUE"),
        _ => false,
    }
}

/// Attached pictures (cover art) are not video, as in
/// `parse_ffmpeg_probe`: an ffprobe video stream whose
/// `disposition.attached_pic` is set is skipped for every flat
/// video field (but its duration still joins the last-resort
/// duration bucket, like any other non-video stream).
fn is_attached_pic(stream: &Value) -> bool {
    stream
        .get("disposition")
        .and_then(|d| d.get("attached_pic"))
        .map(|v| json_truthy(Some(v)))
        .unwrap_or(false)
}

/// Validate a `timecode` tag value with the token rule of
/// `parse_timecode_line`: first whitespace-separated token, at
/// least two `:`s, starting with a digit.
fn valid_timecode_token(value: &str) -> Option<String> {
    let tok = value.trim().split_whitespace().next()?;
    if tok.matches(':').count() >= 2 && tok.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
        Some(tok.to_string())
    } else {
        None
    }
}

/// Rotation (clockwise degrees, `MediaProbe::rotation`) for the
/// flat video stream, mirroring the stderr paths in
/// `parse_ffmpeg_probe`:
///
/// - `tags.rotate`: parsed strictly as `i32` (T1414 spec: junk
///   and `"90.0"` fall back to no rotation, i.e. 0, which the
///   caller omits) and normalised
///   with `normalize_clockwise`. First parseable case-variant
///   `rotate` key wins.
/// - `side_data_list` `Display Matrix` entries: `rotation` is
///   taken as `f64` and negated before normalising (the
///   display-matrix sign convention of the stderr parser), and
///   overwrites any `tags.rotate` value, again as a later
///   `displaymatrix` line overwrites an earlier `rotate` tag.
fn parse_json_rotation(stream: &Value) -> Option<i64> {
    let mut rotation: Option<i64> = None;
    if let Some(obj) = stream.get("tags").and_then(Value::as_object) {
        for (key, value) in obj {
            if !key.eq_ignore_ascii_case("rotate") || rotation.is_some() {
                continue;
            }
            let degrees: Option<i32> = match value {
                Value::String(text) => text.trim().parse::<i32>().ok(),
                Value::Number(n) => n.as_i64().and_then(|i| i32::try_from(i).ok()),
                _ => None,
            };
            if let Some(degrees) = degrees {
                rotation = Some(normalize_clockwise(f64::from(degrees)));
            }
        }
    }
    if let Some(list) = stream.get("side_data_list").and_then(Value::as_array) {
        for entry in list {
            let is_display_matrix = entry
                .get("side_data_type")
                .and_then(Value::as_str)
                .map(|s| s.eq_ignore_ascii_case("Display Matrix"))
                .unwrap_or(false);
            if !is_display_matrix {
                continue;
            }
            if let Some(degrees) = parse_json_f64(entry.get("rotation")).filter(|d| d.is_finite()) {
                rotation = Some(normalize_clockwise(-degrees));
            }
        }
    }
    rotation
}

/// Parse `ffprobe -show_streams -show_format -of json` output into
/// the same `MediaProbe` `parse_ffmpeg_probe` builds from
/// `ffmpeg -i` stderr (T1414). Pure function (no process spawn).
///
/// Field mapping (JSON equivalents of the stderr rules):
///
/// - Only the first non-attached-pic video stream populates the
///   flat video fields (`width`/`height` gated through
///   `sanitized_dims`, `video_codec` from `codec_name`,
///   `frame_rate` from `avg_frame_rate` falling back to
///   `r_frame_rate` via `parse_frame_rate` (T1285), rotation,
///   `pixel_aspect_ratio` from a non-square `sample_aspect_ratio`
///   `n:d` plus the raw `sample_aspect_ratio` string and the
///   `color_primaries`/`color_transfer`/`color_space` direct
///   string tags (T1731; explicit `"1:1"` kept in the raw string,
///   `"0:1"`/junk -> `None`, `"unknown"`/`"unspecified"` colour
///   tags -> `None`), `interlaced`/`field_order` from `field_order`
///   `tt`/`tb` -> `upper`, `bb`/`bt` -> `lower`, with
///   `interlaced_frame` setting `interlaced` alone when
///   `field_order` is progressive/unknown). Later video streams
///   are refused for these fields, exactly as the stderr parser's
///   `has_video` guard refuses them. A video stream with invalid
///   dims still sets `has_video`, with `width`/`height` `None`.
/// - Duration precedence: the first video (non-attached) stream
///   with a valid `duration`, then the first audio stream with
///   one, then the first remaining (subtitle/other/data or
///   attached-pic) stream with one, then `format.duration` as
///   the fallback. `format.format_name` becomes `container`
///   (the demuxer list stderr prints after `Input #0,`).
/// - `start_timecode`: `format.tags.timecode` first (container
///   metadata precedes streams in stderr too), then streams in
///   order (skipping attached pictures), each validated by the
///   `parse_timecode_line` token rule.
/// - Audio streams: every `codec_type == "audio"` stream pushes
///   one `AudioStreamProbe` (`index` defaulting to 0, `codec`
///   from `codec_name` defaulting to `"unknown"`, `sample_rate`
///   defaulting to 0, `channels` from the explicit field when
///   `> 0`, else `channel_layout` via `channels_for_layout`,
///   else 1) and sets `has_audio`. `tags.language`/`tags.title`
///   populate `StreamTags` (T1080); the separate `language`
///   field is derived from `tags.language` under the stderr
///   header `(xx)` rule because JSON has no such header (see
///   `language_field_from_tag`).
/// - `bit_rate`/`size`: `MediaProbe` and `AudioStreamProbe` have
///   no bit-rate or size fields, so stream/format `bit_rate` and
///   format `size` are parsed (`parse_json_bit_rate` /
///   `parse_json_u64`, non-numeric -> `None`) and deliberately
///   dropped; junk there never fails the parse.
///
/// Errors: malformed JSON is `Err` (with the `serde_json`
/// message); a missing/non-array/empty `streams` is
/// `Err("no streams in ffprobe output")`. A stream array with no
/// video stream is `Ok` with the default video fields — i.e.
/// `width`/`height` (and friends) are `None`, not 0, mirroring
/// `parse_ffmpeg_probe` on output with no video stream.
pub fn parse_ffprobe_json(json: &str) -> Result<MediaProbe, String> {
    let root: Value =
        serde_json::from_str(json).map_err(|e| format!("invalid ffprobe JSON: {e}"))?;
    let streams = root
        .get("streams")
        .and_then(Value::as_array)
        .filter(|streams| !streams.is_empty())
        .ok_or_else(|| "no streams in ffprobe output".to_string())?;

    let mut probe = MediaProbe::default();
    let format = root.get("format");
    probe.container = format.and_then(|f| json_string_trimmed(f.get("format_name")));
    // No `size`/`bit_rate` fields exist on `MediaProbe` (see the
    // doc comment): parse-and-drop so junk values are validated
    // as `None` without ever failing the parse.
    let _format_bit_rate = format.and_then(|f| parse_json_bit_rate(f.get("bit_rate")));
    let _format_size = format.and_then(|f| parse_json_u64(f.get("size")));
    let format_duration = format.and_then(|f| parse_json_duration(f.get("duration")));

    // Duration fallback buckets, in precedence order (see docs):
    // first-with-valid-duration wins within each bucket.
    let mut first_video_duration: Option<f64> = None;
    let mut first_audio_duration: Option<f64> = None;
    let mut first_other_duration: Option<f64> = None;

    for stream in streams {
        let _stream_bit_rate = parse_json_bit_rate(stream.get("bit_rate"));
        let stream_duration = parse_json_duration(stream.get("duration"));
        let codec_type = stream
            .get("codec_type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();

        if codec_type.eq_ignore_ascii_case("audio") {
            probe.has_audio = true;
            if first_audio_duration.is_none() {
                first_audio_duration = stream_duration;
            }
            let tags = stream_tags_from(stream.get("tags"));
            let language = language_field_from_tag(tags.language.as_deref());
            let channels = parse_json_u64(stream.get("channels"))
                .filter(|c| *c > 0)
                .or_else(|| {
                    stream.get("channel_layout").and_then(Value::as_str).map(|layout| {
                        channels_for_layout(&layout.to_ascii_lowercase())
                    })
                })
                .filter(|c| *c > 0)
                .unwrap_or(1);
            probe.audio_streams.push(AudioStreamProbe {
                index: parse_json_u64(stream.get("index")).unwrap_or(0),
                codec: json_string_trimmed(stream.get("codec_name"))
                    .unwrap_or_else(|| "unknown".to_string()),
                channels,
                sample_rate: parse_json_u64(stream.get("sample_rate")).unwrap_or(0),
                language,
                tags,
            });
        } else if codec_type.eq_ignore_ascii_case("video") {
            // Attached pictures (cover art) are not video.
            if is_attached_pic(stream) {
                if first_other_duration.is_none() {
                    first_other_duration = stream_duration;
                }
                continue;
            }
            if first_video_duration.is_none() {
                first_video_duration = stream_duration;
            }
            // Only the first real video stream populates the flat
            // fields; later ones are refused, as in stderr.
            if probe.has_video {
                continue;
            }
            probe.has_video = true;
            probe.video_codec = json_string_trimmed(stream.get("codec_name"));
            if let (Some(w), Some(h)) =
                (parse_json_u64(stream.get("width")), parse_json_u64(stream.get("height")))
            {
                if let Some((w, h)) = sanitized_dims(w, h) {
                    probe.width = Some(u64::from(w));
                    probe.height = Some(u64::from(h));
                }
            }
            probe.frame_rate = json_frame_rate(stream.get("avg_frame_rate"))
                .or_else(|| json_frame_rate(stream.get("r_frame_rate")));
            probe.rotation = parse_json_rotation(stream);
            if let Some(sar) = stream.get("sample_aspect_ratio").and_then(Value::as_str) {
                if let Some((num, den)) = sar.split_once(':') {
                    if let (Some(n), Some(d)) = (parse_leading_u64(num), parse_leading_u64(den)) {
                        if n > 0 && d > 0 {
                            // Raw string keeps an explicit square
                            // `1:1` (T1731); the `f64` stays omitted
                            // when square, as in the stderr parser.
                            probe.sample_aspect_ratio = Some(format!("{n}:{d}"));
                            if n != d {
                                probe.pixel_aspect_ratio = Some(n as f64 / d as f64);
                            }
                        }
                    }
                }
            }
            // Colour tags are direct ffprobe strings (T1731);
            // `unknown`/`unspecified`/absent/non-string -> `None`.
            probe.color_primaries = json_color_tag(stream.get("color_primaries"));
            probe.color_transfer = json_color_tag(stream.get("color_transfer"));
            probe.color_space = json_color_tag(stream.get("color_space"));
            let field_order = stream
                .get("field_order")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase());
            match field_order.as_deref() {
                Some("tt") | Some("tb") => {
                    probe.interlaced = Some(true);
                    probe.field_order = Some("upper".to_string());
                }
                Some("bb") | Some("bt") => {
                    probe.interlaced = Some(true);
                    probe.field_order = Some("lower".to_string());
                }
                _ => {
                    if json_truthy(stream.get("interlaced_frame")) {
                        probe.interlaced = Some(true);
                    }
                }
            }
        } else {
            // Subtitle/other/data/unknown stream types carry no
            // flat fields; only their duration may serve as the
            // last-resort fallback before `format.duration`.
            if first_other_duration.is_none() {
                first_other_duration = stream_duration;
            }
        }
    }

    probe.duration =
        first_video_duration.or(first_audio_duration).or(first_other_duration).or(format_duration);

    probe.start_timecode = format
        .and_then(|f| json_tag_value(f.get("tags"), "timecode"))
        .and_then(|v| valid_timecode_token(&v))
        .or_else(|| {
            streams.iter().find_map(|stream| {
                let is_video = stream
                    .get("codec_type")
                    .and_then(Value::as_str)
                    .map(|t| t.trim().eq_ignore_ascii_case("video"))
                    .unwrap_or(false);
                if is_video && is_attached_pic(stream) {
                    None
                } else {
                    json_tag_value(stream.get("tags"), "timecode")
                        .and_then(|v| valid_timecode_token(&v))
                }
            })
        });

    if probe.rotation == Some(0) {
        probe.rotation = None;
    }
    Ok(probe)
}

// --- ffprobe JSON runners (T1448/T1514) -------------------------------------
// The spawn counterpart of the pure `parse_ffprobe_json` above: argv,
// exists-check and error-tail conventions mirror the runners in
// `crate::ffmpeg` (`probe_filter_names`, T1334) and `crate::audio_probe`
// (`measure_loudnorm`, T1230).

/// Shared `-hide_banner ... -show_format` argv for the ffprobe JSON
/// runners (T1448/T1514): both [`run_ffprobe_json`] and
/// [`run_ffprobe_json_with_timeout`] spawn exactly this argument
/// sequence (input options before `-i`, per the ffprobe CLI), with
/// `input_str` passed verbatim as the single `-i` value.
fn ffprobe_json_args(input_str: &str) -> Vec<OsString> {
    vec![
        OsString::from("-hide_banner"),
        OsString::from("-protocol_whitelist"),
        OsString::from("file"),
        OsString::from("-i"),
        OsString::from(input_str),
        OsString::from("-print_format"),
        OsString::from("json"),
        OsString::from("-show_streams"),
        OsString::from("-show_format"),
    ]
}

/// Run `ffprobe` on `input` and parse its JSON output into a
/// [`MediaProbe`] (T1448): the subprocess runner over
/// [`parse_ffprobe_json`].
///
/// The argv, in order (input options before `-i`, per the ffprobe CLI):
/// `-hide_banner -protocol_whitelist file -i <input> -print_format json
/// -show_streams -show_format`. The whitelist is narrowed to `file`
/// because `input` is a local path (the T858 pattern for local-file
/// inputs in this crate).
///
/// `ffprobe` is checked with `ffprobe.exists()` before spawning, so a
/// missing binary deterministically yields
/// `Err("ffprobe not found: {path}")` instead of a platform spawn-error
/// string; callers must therefore pass a path that exists (a bare
/// `"ffprobe"` resolved only via `PATH` fails this check). The argv
/// convention here is owned strings, so a non-UTF-8 `input` path is an
/// `Err` before any spawn rather than a lossy conversion. The process
/// is captured with `Command::output`; a spawn failure maps to
/// `Err("failed to run ffprobe at {path}: {e}")`, and a nonzero exit to
/// an error carrying the last 500 bytes of stderr via
/// [`crate::ffmpeg::stderr_tail`] (verified `pub` in `ffmpeg.rs`; empty
/// stderr keeps the exit status in the message). On success stdout is
/// lossy-decoded and parsed with [`parse_ffprobe_json`], whose errors
/// propagate unchanged. No path through this function panics.
pub fn run_ffprobe_json(ffprobe: &Path, input: &Path) -> Result<MediaProbe, String> {
    if !ffprobe.exists() {
        return Err(format!("ffprobe not found: {}", ffprobe.display()));
    }
    let input_str = input
        .to_str()
        .ok_or_else(|| format!("input path is not valid UTF-8: {}", input.display()))?;
    let output = Command::new(ffprobe)
        .args(ffprobe_json_args(input_str))
        .output()
        .map_err(|e| format!("failed to run ffprobe at {}: {e}", ffprobe.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let tail = crate::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffprobe failed with {}", output.status)
        } else {
            format!("ffprobe failed with {}: {tail}", output.status)
        });
    }
    parse_ffprobe_json(&String::from_utf8_lossy(&output.stdout))
}

/// Run `ffprobe` on `input` with a timeout and parse its JSON output
/// into a [`MediaProbe`] (T1514): the timed counterpart of
/// [`run_ffprobe_json`], sharing its argv (via `ffprobe_json_args`),
/// validation order, spawn-failure mapping and nonzero-exit error
/// shape exactly. `run_ffprobe_json` itself is unchanged (no timeout
/// delegation): this is a separate spawn path.
///
/// Validation order (before any spawn):
///
/// 1. `ffprobe.exists()` -- a missing binary yields
///    `Err("ffprobe not found: {path}")`, exactly as
///    `run_ffprobe_json`, and takes precedence over every later check;
/// 2. UTF-8 validity of `input` -- a non-UTF-8 path yields
///    `Err("input path is not valid UTF-8: {input}")`;
/// 3. zero `timeout` -- a zero timeout is an immediate
///    Err-before-spawn (documented choice, not a single no-wait
///    `try_wait` poll): no process is spawned, and the error is
///    `Err(format!("ffprobe timed out after {:?}: {}", timeout,
///    input.display()))`, which renders a zero duration as `0ns`
///    under `Duration`'s `Debug` format.
///
/// Spawn and deadline: the child is spawned with stdin nulled,
/// stdout redirected to a temporary file (see below) and stderr
/// piped. The parent polls `try_wait` every 10 ms until
/// `Instant::now() + timeout` (computed with `checked_add`, so a
/// huge `timeout` that would overflow `Instant` simply never
/// expires instead of panicking). On expiry the child is killed
/// (`child.kill()` plus a best-effort `child.wait()`) and the call
/// returns `Err(format!("ffprobe timed out after {:?}: {}", timeout,
/// input.display()))`, naming `input`. A spawn failure maps to
/// `Err("failed to run ffprobe at {path}: {e}")` and a nonzero exit
/// to the same `stderr_tail` (last 500 bytes) error shape as
/// [`run_ffprobe_json`]; on success the temporary stdout file is
/// lossy-decoded and parsed with [`parse_ffprobe_json`], whose
/// errors propagate unchanged.
///
/// Pipe-deadlock mitigation: polling `try_wait` without draining a
/// piped stdout deadlocks once ffprobe fills the OS pipe buffer
/// (typically ~64 KiB) with JSON output -- the child blocks writing
/// and never exits, so only the deadline kill would fire. Stdout is
/// therefore redirected to a temporary file
/// (`std::env::temp_dir()` joined with
/// `ffprobe-json-t1514-{pid}-{counter}.json`, counter from a
/// process-wide atomic), which the child can fill without bound
/// while the parent polls. Stderr stays piped: ffprobe diagnostics
/// with `-hide_banner` are expected to be small (only the last 500
/// bytes are ever used); a pathological stderr larger than the pipe
/// buffer could still block the child until the deadline kill,
/// which surfaces as the timeout error above rather than corrupt
/// output. The temporary file is deleted on every path after its
/// creation (spawn failure, `try_wait` failure, timeout kill,
/// nonzero exit, read failure and success -- it is removed before
/// parsing, so parse errors leave nothing behind either). No path
/// through this function panics.
pub fn run_ffprobe_json_with_timeout(
    ffprobe: &Path,
    input: &Path,
    timeout: Duration,
) -> Result<MediaProbe, String> {
    if !ffprobe.exists() {
        return Err(format!("ffprobe not found: {}", ffprobe.display()));
    }
    let input_str = input
        .to_str()
        .ok_or_else(|| format!("input path is not valid UTF-8: {}", input.display()))?;
    if timeout.is_zero() {
        return Err(format!(
            "ffprobe timed out after {timeout:?}: {}",
            input.display()
        ));
    }

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    // Exclusive create with counter retry (TIMED-TEMP-CLEANUP-AUDIT
    // P-1/L-2): the closure's `fetch_add` runs once per attempt.
    let (temp_path, stdout_file) = crate::ffmpeg::create_unique_temp(|| {
        std::env::temp_dir().join(format!(
            "ffprobe-json-t1514-{}-{}.json",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    })
    .map_err(|(path, e)| {
        format!(
            "failed to create temporary ffprobe output file {}: {e}",
            path.display()
        )
    })?;

    let mut child = match Command::new(ffprobe)
        .args(ffprobe_json_args(input_str))
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(format!("failed to run ffprobe at {}: {e}", ffprobe.display()));
        }
    };

    let started = Instant::now();
    let deadline = started.checked_add(timeout);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let now = Instant::now();
                match deadline {
                    Some(deadline) if now >= deadline => {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = std::fs::remove_file(&temp_path);
                        return Err(format!(
                            "ffprobe timed out after {timeout:?}: {}",
                            input.display()
                        ));
                    }
                    Some(deadline) => {
                        std::thread::sleep(Duration::from_millis(10).min(deadline - now));
                    }
                    None => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&temp_path);
                return Err(format!("failed to run ffprobe at {}: {e}", ffprobe.display()));
            }
        }
    };

    // The child has exited (its `try_wait` status is cached), so the
    // stderr pipe is at EOF: drain it now for the nonzero-exit tail,
    // without `wait_with_output` (stdout is the temp file, not a pipe).
    let mut stderr_bytes = Vec::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_end(&mut stderr_bytes);
    }

    if !status.success() {
        let _ = std::fs::remove_file(&temp_path);
        let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();
        let tail = crate::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffprobe failed with {status}")
        } else {
            format!("ffprobe failed with {status}: {tail}")
        });
    }

    let stdout_bytes = match std::fs::read(&temp_path) {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(format!(
                "failed to read ffprobe output file {}: {e}",
                temp_path.display()
            ));
        }
    };
    let _ = std::fs::remove_file(&temp_path);
    parse_ffprobe_json(&String::from_utf8_lossy(&stdout_bytes))
}

/// Path of the `ffprobe` shipped next to `ffmpeg` (T1448): pure path
/// arithmetic, no existence check.
///
/// `ffmpeg`'s file name is replaced via `with_file_name` by `ffprobe`
/// plus:
///
/// - the input's own final extension when it has one, preserved
///   verbatim (including case), on every platform: `foo/ffmpeg.exe`
///   yields `foo/ffprobe.exe` even on Unix, `foo/ffmpeg.EXE` yields
///   `foo/ffprobe.EXE`, and only the last extension is kept
///   (`foo/ffmpeg.tar.gz` yields `foo/ffprobe.gz`). The original stem
///   plays no part -- it is wholly replaced, whatever it was.
/// - otherwise the platform executable suffix: `.exe` on Windows
///   (`cfg!(windows)`), nothing elsewhere, so `foo/ffmpeg` yields
///   `foo/ffprobe.exe` on Windows and `foo/ffprobe` elsewhere.
///
/// For the ordinary inputs (a bare `ffmpeg` or a Windows `ffmpeg.exe`)
/// this mirrors the shells' sibling convention --
/// `dirname(ffmpeg)` joined with `"ffprobe.exe"` on win32, `"ffprobe"`
/// elsewhere -- while an explicitly suffixed input name dictates its
/// sibling's suffix instead of the platform's. The directory component
/// is untouched; paths without a file name follow `with_file_name`
/// semantics unchanged.
pub fn sibling_ffprobe_path(ffmpeg: &Path) -> PathBuf {
    let mut file_name = OsString::from("ffprobe");
    match ffmpeg.extension() {
        Some(extension) => {
            file_name.push(".");
            file_name.push(extension);
        }
        None if cfg!(windows) => file_name.push(".exe"),
        None => {}
    }
    ffmpeg.with_file_name(&file_name)
}

// --- ffmpeg -i probe + loudnorm runners (T1695, MIGRATION 3.17.4 PARTIAL) ----
// The spawn counterpart of the pure `parse_ffmpeg_probe` above: this file
// previously had no `ffmpeg -i` spawn (the stderr leg lived in native
// `media_pool::probe_with_program`), so this adds one here, mirroring
// that leg's argv/exit-status handling and the exists-check/error-tail
// conventions of `run_ffprobe_json` above and
// `crate::audio_probe::measure_loudnorm`. The `loudness` field itself is
// populated by a second spawn through
// `crate::audio_probe::measure_loudnorm_timed`.

/// Probe leg of [`probe_with_loudness`] / [`probe_with_loudness_strict`]
/// (T1695): spawn `ffmpeg -hide_banner -protocol_whitelist file -i
/// <input>` (captured with `Command::output`, the whitelist narrowed to
/// `file` for a local path as in `run_ffprobe_json`) and parse stderr
/// with [`parse_ffmpeg_probe`]. `input` is passed as an `OsStr`
/// argument, so a non-UTF-8 path probes fine here (the loudnorm leg
/// below is the one that rejects non-UTF-8 -- see the strict runner).
///
/// `ffmpeg` is checked with `ffmpeg.exists()` before spawning, so a
/// missing binary deterministically yields
/// `Err("ffmpeg not found: {path}")` instead of a platform spawn-error
/// string; a bare `"ffmpeg"` found only via `PATH` therefore fails this
/// check -- resolve first with
/// `crate::audio_probe::resolve_ffmpeg_program` and pass its `PathBuf`
/// (the same exists-check semantics as `measure_loudnorm`). A spawn
/// failure maps to `Err("failed to run ffmpeg at {path}: {e}")`. The
/// exit status is deliberately ignored: `ffmpeg -i <file>` with no
/// output file exits nonzero by design while still printing the probe
/// summary to stderr (the native stderr-leg convention), so the parsed
/// probe is returned whatever the status -- unparsable stderr yields
/// the parser's default `MediaProbe`, exactly as
/// `parse_ffmpeg_probe` does standalone.
fn run_ffmpeg_i_probe(ffmpeg: &Path, input: &Path) -> Result<MediaProbe, String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let output = Command::new(ffmpeg)
        .args(["-hide_banner", "-protocol_whitelist", "file", "-i"])
        .arg(input)
        .output()
        .map_err(|e| format!("failed to run ffmpeg at {}: {e}", ffmpeg.display()))?;
    Ok(parse_ffmpeg_probe(&String::from_utf8_lossy(&output.stderr)))
}

/// Shared core of [`probe_with_loudness`] / [`probe_with_loudness_strict`]
/// (T1695): run the probe leg (`run_ffmpeg_i_probe`, whose errors
/// propagate so both runners report probe-leg failure identically),
/// then measure loudnorm over the same program/input with the timed
/// runner. The loudnorm budget is computed only after the probe leg
/// has parsed, from `probe.duration` (unknown before probing): the §5
/// formula via `crate::ffmpeg::scaled_timeout`
/// (`LOUDNORM_BASE_TIMEOUT` + `LOUDNORM_PER_MEDIA_MINUTE` per
/// media-minute, clamped to `LOUDNORM_TIMEOUT_CAP`; a `None` /
/// non-finite / `<= 0` duration yields the cap), widened by the
/// production `OPENREEL_RUNNER_TIMEOUT_SECS` override via
/// `crate::ffmpeg::effective_timeout` / `runner_timeout_override`
/// when that env var is set. Returns the probe plus the loudnorm
/// measurement's own verdict untouched, so callers choose whether a
/// loudnorm failure discards the probe (strict) or merely leaves
/// `MediaProbe::loudness` as `None` (plain).
fn probe_with_loudness_inner(
    ffmpeg: &Path,
    input: &Path,
) -> Result<(MediaProbe, Result<crate::audio_probe::LoudnormStats, String>), String> {
    let probe = run_ffmpeg_i_probe(ffmpeg, input)?;
    let timeout = crate::ffmpeg::effective_timeout(
        crate::ffmpeg::scaled_timeout(
            crate::ffmpeg::LOUDNORM_BASE_TIMEOUT,
            crate::ffmpeg::LOUDNORM_PER_MEDIA_MINUTE,
            probe.duration,
            crate::ffmpeg::LOUDNORM_TIMEOUT_CAP,
        ),
        crate::ffmpeg::runner_timeout_override(),
    );
    let loudness = crate::audio_probe::measure_loudnorm_timed(ffmpeg, input, timeout);
    Ok((probe, loudness))
}

/// Probe `input` with `ffmpeg -i` and attach its measured loudnorm
/// loudness (T1695, MIGRATION 3.17.4 PARTIAL): the strict runner.
///
/// Runs the probe leg (`run_ffmpeg_i_probe`), then measures loudnorm
/// with [`crate::audio_probe::measure_loudnorm_timed`] under a budget
/// scaled from the probed duration (see `probe_with_loudness_inner`),
/// and stores the result in [`MediaProbe::loudness`]. As there,
/// `ffmpeg` must be a path that exists (a bare `"ffmpeg"` fails the
/// `exists()` pre-check) -- resolve it first via
/// `crate::audio_probe::resolve_ffmpeg_program`.
///
/// Errors: a probe-leg failure (missing binary, spawn failure) is
/// `Err` exactly as in [`probe_with_loudness`]. A loudnorm-leg failure
/// -- missing/non-UTF-8 input path (the argv is passed here as
/// `OsStr`, but the loudnorm builders take `&str`), spawn failure,
/// timeout at the scaled budget, nonzero exit, or no parseable
/// loudnorm summary, e.g. media with no audio stream -- propagates
/// verbatim as `Err` and the probe is discarded. Callers who must not
/// lose the probe basics to a loudness failure should use
/// [`probe_with_loudness`] instead. No path through this function
/// panics.
pub fn probe_with_loudness_strict(
    ffmpeg: &Path,
    input: &Path,
) -> Result<MediaProbe, String> {
    let (mut probe, loudness) = probe_with_loudness_inner(ffmpeg, input)?;
    probe.loudness = Some(loudness?);
    Ok(probe)
}

/// Probe `input` with `ffmpeg -i` and attach its measured loudnorm
/// loudness when measurable (T1695, MIGRATION 3.17.4 PARTIAL): the
/// lenient runner.
///
/// Identical to [`probe_with_loudness_strict`] -- same probe leg, same
/// duration-scaled loudnorm budget, same `ffmpeg.exists()` semantics
/// (resolve a bare `ffmpeg` first via
/// `crate::audio_probe::resolve_ffmpeg_program`) -- except for the
/// loudnorm verdict: a loudnorm-leg failure yields
/// `Ok(probe)` with [`MediaProbe::loudness`] left `None` rather than
/// discarding the probe basics. That trade is deliberate (a loudness
/// failure, e.g. no audio stream or a measure timeout, should not
/// lose the duration/dims/stream probe), but it is lossy: `None` then
/// conflates "not measured / measure failed" with any genuinely
/// unmeasurable input, and nothing in the result records why. Use
/// [`probe_with_loudness_strict`] when that distinction matters.
///
/// Probe-leg failures are NOT softened: a missing binary or a spawn
/// failure is the same `Err` as the strict runner. No path through
/// this function panics.
pub fn probe_with_loudness(ffmpeg: &Path, input: &Path) -> Result<MediaProbe, String> {
    let (mut probe, loudness) = probe_with_loudness_inner(ffmpeg, input)?;
    probe.loudness = loudness.ok();
    Ok(probe)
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

    // --- parse_ffprobe_json (T1414) ---------------------------------------
    // Mirrors the stderr fixtures above: SAMPLE's video+audio pair,
    // with ffprobe's JSON spellings (`30000/1001` rationals, string
    // numerics, `format` block, `tags` objects).

    #[test]
    fn parse_ffprobe_json_reads_golden_video_and_audio_streams() {
        let json = r#"{
  "streams": [
    {
      "index": 0,
      "codec_name": "h264",
      "codec_type": "video",
      "width": 1920,
      "height": 1080,
      "avg_frame_rate": "30000/1001",
      "r_frame_rate": "30000/1001",
      "field_order": "progressive",
      "interlaced_frame": 0,
      "sample_aspect_ratio": "1:1",
      "duration": "83.450000",
      "bit_rate": "1234000",
      "tags": {"language": "und", "rotate": "90", "timecode": "01:02:03:04", "title": "Main Feature"}
    },
    {
      "index": 1,
      "codec_name": "aac",
      "codec_type": "audio",
      "sample_rate": "48000",
      "channels": 2,
      "channel_layout": "stereo",
      "duration": "83.450000",
      "bit_rate": "128000",
      "tags": {"language": "eng", "title": "English: Stereo"}
    }
  ],
  "format": {
    "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
    "duration": "83.450000",
    "size": "1234567",
    "bit_rate": "1234000",
    "tags": {"timecode": "01:02:03:04"}
  }
}"#;
        let probe = parse_ffprobe_json(json).expect("golden ffprobe JSON");
        assert_eq!(probe.container.as_deref(), Some("mov,mp4,m4a,3gp,3g2,mj2"));
        let duration = probe.duration.expect("duration");
        assert!((duration - 83.45).abs() < 1e-9, "duration was {duration}");
        assert_eq!(probe.width, Some(1920));
        assert_eq!(probe.height, Some(1080));
        // `avg_frame_rate` rational via parse_frame_rate (T1285).
        let fps = probe.frame_rate.expect("frame rate");
        assert!((fps - 30000.0 / 1001.0).abs() < 1e-9, "frame rate was {fps}");
        assert_eq!(probe.video_codec.as_deref(), Some("h264"));
        // `tags.rotate` "90" -> clockwise 90 (stderr `rotate` tag path).
        assert_eq!(probe.rotation, Some(90));
        assert_eq!(probe.start_timecode.as_deref(), Some("01:02:03:04"));
        // Square SAR and progressive field order stay unreported,
        // exactly as in the stderr parser.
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
        assert_eq!(audio.tags.language.as_deref(), Some("eng"));
        assert_eq!(audio.tags.title.as_deref(), Some("English: Stereo"));
    }

    #[test]
    fn parse_ffprobe_json_frame_rate_falls_back_from_avg_to_r() {
        // `avg_frame_rate` "0/0" (unknown) falls back to `r_frame_rate`.
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":640,"height":480,"avg_frame_rate":"0/0","r_frame_rate":"25/1"}]}"#;
        let probe = parse_ffprobe_json(json).expect("avg 0/0 JSON");
        assert_eq!(probe.frame_rate, Some(25.0));

        // Missing `avg_frame_rate` uses `r_frame_rate`, rationals included.
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":640,"height":480,"r_frame_rate":"30000/1001"}]}"#;
        let probe = parse_ffprobe_json(json).expect("missing avg JSON");
        let fps = probe.frame_rate.expect("frame rate");
        assert!((fps - 30000.0 / 1001.0).abs() < 1e-9, "frame rate was {fps}");

        // Both unknown: no frame rate, but the stream still counts.
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":640,"height":480,"avg_frame_rate":"0/0","r_frame_rate":"0/0"}]}"#;
        let probe = parse_ffprobe_json(json).expect("both 0/0 JSON");
        assert!(probe.has_video);
        assert_eq!(probe.frame_rate, None);
    }

    #[test]
    fn parse_ffprobe_json_duration_fallbacks() {
        // Stream duration wins over `format.duration` (format is the
        // documented fallback); format timecode wins over the
        // video stream's (container metadata comes first).
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":640,"height":480,"duration":"10.500000","tags":{"timecode":"01:02:03:04"}}],"format":{"format_name":"mov,mp4","duration":"99.900000","tags":{"timecode":"10:11:12:13"}}}"#;
        let probe = parse_ffprobe_json(json).expect("stream duration JSON");
        assert_eq!(probe.duration, Some(10.5));
        assert_eq!(probe.container.as_deref(), Some("mov,mp4"));
        assert_eq!(probe.start_timecode.as_deref(), Some("10:11:12:13"));

        // No stream duration anywhere: `format.duration` fallback.
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":640,"height":480}],"format":{"duration":"12.250000"}}"#;
        let probe = parse_ffprobe_json(json).expect("format duration JSON");
        assert_eq!(probe.duration, Some(12.25));

        // Audio-only: the audio bucket beats format, and the probe
        // is Ok with default (None, not 0) video fields.
        let json = r#"{"streams":[{"index":0,"codec_name":"aac","codec_type":"audio","sample_rate":"48000","channels":2,"duration":"7.500000"}],"format":{"duration":"99.900000"}}"#;
        let probe = parse_ffprobe_json(json).expect("audio duration JSON");
        assert_eq!(probe.duration, Some(7.5));
        assert!(!probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.width, None);
        assert_eq!(probe.height, None);
        assert_eq!(probe.video_codec, None);
        assert_eq!(probe.frame_rate, None);

        // Junk/negative durations are dropped, not fatal.
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":640,"height":480,"duration":"-1.500000"}],"format":{"duration":"N/A"}}"#;
        let probe = parse_ffprobe_json(json).expect("junk duration JSON");
        assert_eq!(probe.duration, None);
    }

    #[test]
    fn parse_ffprobe_json_skips_attached_picture_like_stderr_parser() {
        // Cover art only (mirrors the stderr attached-pic fixture):
        // not video, no flat video fields.
        let json = r#"{"streams":[{"index":0,"codec_name":"mp3","codec_type":"audio","sample_rate":"44100","channels":2,"duration":"180.000000"},{"index":1,"codec_name":"mjpeg","codec_type":"video","width":500,"height":500,"avg_frame_rate":"90000/1","duration":"180.000000","disposition":{"default":0,"attached_pic":1},"tags":{"title":"Cover (front)"}}],"format":{"format_name":"mp3","duration":"180.000000"}}"#;
        let probe = parse_ffprobe_json(json).expect("attached pic JSON");
        assert!(probe.has_audio);
        assert!(!probe.has_video);
        assert_eq!(probe.video_codec, None);
        assert_eq!(probe.width, None);
        assert_eq!(probe.height, None);
        assert_eq!(probe.frame_rate, None);
        assert_eq!(probe.duration, Some(180.0));
        assert_eq!(probe.audio_streams.len(), 1);
        assert_eq!(probe.audio_streams[0].codec, "mp3");

        // An attached pic before a real video stream does not block
        // it (stderr: the pic line is skipped, `has_video` unset),
        // and its duration stays out of the video bucket.
        let json = r#"{"streams":[{"index":0,"codec_name":"mjpeg","codec_type":"video","width":500,"height":500,"duration":"99.000000","disposition":{"attached_pic":1}},{"index":1,"codec_name":"aac","codec_type":"audio","sample_rate":"48000","channels":2},{"index":2,"codec_name":"h264","codec_type":"video","width":640,"height":480,"avg_frame_rate":"25/1","duration":"5.000000"}]}"#;
        let probe = parse_ffprobe_json(json).expect("pic then real video JSON");
        assert!(probe.has_video);
        assert_eq!(probe.video_codec.as_deref(), Some("h264"));
        assert_eq!(probe.width, Some(640));
        assert_eq!(probe.height, Some(480));
        assert_eq!(probe.frame_rate, Some(25.0));
        assert_eq!(probe.duration, Some(5.0));
    }

    #[test]
    fn parse_ffprobe_json_first_video_wins_and_dims_are_sanitized() {
        // Later video streams never overwrite the flat fields.
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":1920,"height":1080,"avg_frame_rate":"25/1","duration":"10.000000","field_order":"progressive","tags":{"rotate":"90"}},{"index":1,"codec_name":"hevc","codec_type":"video","width":1280,"height":720,"avg_frame_rate":"30/1","duration":"20.000000","field_order":"tt","tags":{"rotate":"180"}}]}"#;
        let probe = parse_ffprobe_json(json).expect("two video streams JSON");
        assert!(probe.has_video);
        assert_eq!(probe.video_codec.as_deref(), Some("h264"));
        assert_eq!(probe.width, Some(1920));
        assert_eq!(probe.height, Some(1080));
        assert_eq!(probe.frame_rate, Some(25.0));
        assert_eq!(probe.rotation, Some(90));
        assert_eq!(probe.duration, Some(10.0));
        assert_eq!(probe.interlaced, None);
        assert_eq!(probe.field_order, None);

        // Zero dims sanitize to None (T1013 rule), stream still video.
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":0,"height":1080,"avg_frame_rate":"25/1"}]}"#;
        let probe = parse_ffprobe_json(json).expect("zero width JSON");
        assert!(probe.has_video);
        assert_eq!(probe.video_codec.as_deref(), Some("h264"));
        assert_eq!(probe.width, None);
        assert_eq!(probe.height, None);
        assert_eq!(probe.frame_rate, Some(25.0));
    }

    #[test]
    fn parse_ffprobe_json_rotation_from_tags_rotate_and_side_data() {
        // Strict i32 `tags.rotate`: "-90" normalises to 270
        // clockwise; "0", junk and "90.0" fall back to no rotation.
        for (rotate, expected) in [
            ("-90", Some(270)),
            ("90", Some(90)),
            ("0", None),
            ("90.0", None),
            ("abc", None),
        ] {
            let json = r#"{"streams":[{"codec_type":"video","codec_name":"h264","width":640,"height":480,"tags":{"rotate":"ROTATE"}}]}"#
                .replace("ROTATE", rotate);
            let probe = parse_ffprobe_json(&json).expect("rotate JSON");
            assert_eq!(probe.rotation, expected, "rotate={rotate}");
        }

        // Display Matrix side data overwrites `tags.rotate` with
        // the negated (counter-clockwise) sign, mirroring the
        // stderr `displaymatrix` path: rotate 180 + matrix -90
        // -> clockwise 90.
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":640,"height":480,"tags":{"rotate":"180"},"side_data_list":[{"side_data_type":"Display Matrix","rotation":-90}]}]}"#;
        let probe = parse_ffprobe_json(json).expect("side data JSON");
        assert_eq!(probe.rotation, Some(90));
    }

    #[test]
    fn parse_ffprobe_json_audio_language_tags_and_channel_fallbacks() {
        let json = r#"{"streams":[
{"index":5,"codec_name":"aac","codec_type":"audio","sample_rate":"48000","channel_layout":"5.1(side)","tags":{"language":"und","title":"Ambient"}},
{"index":6,"codec_type":"audio"},
{"index":7,"codec_name":"ac3","codec_type":"audio","sample_rate":"44100","channels":0,"channel_layout":"mono","tags":{"LANGUAGE":"fra","TITLE":"French"}}
]}"#;
        let probe = parse_ffprobe_json(json).expect("audio conventions JSON");
        assert!(probe.has_audio);
        assert!(!probe.has_video);
        assert_eq!(probe.audio_streams.len(), 3);

        // `und`: dropped from the header-style `language` field
        // (as `(und)` is in stderr) but kept verbatim in `tags`.
        let first = &probe.audio_streams[0];
        assert_eq!(first.index, 5);
        assert_eq!(first.codec, "aac");
        assert_eq!(first.sample_rate, 48000);
        // No explicit `channels`: layout fallback counts 5.1 -> 6.
        assert_eq!(first.channels, 6);
        assert_eq!(first.language, None);
        assert_eq!(first.tags.language.as_deref(), Some("und"));
        assert_eq!(first.tags.title.as_deref(), Some("Ambient"));

        // Bare audio stream: stderr defaults (`unknown`, 0, 1).
        let second = &probe.audio_streams[1];
        assert_eq!(second.index, 6);
        assert_eq!(second.codec, "unknown");
        assert_eq!(second.channels, 1);
        assert_eq!(second.sample_rate, 0);
        assert_eq!(second.language, None);
        assert_eq!(second.tags, StreamTags::default());

        // `channels: 0` is not `> 0`, so the layout fallback
        // applies; tag keys match case-insensitively (T1080).
        let third = &probe.audio_streams[2];
        assert_eq!(third.index, 7);
        assert_eq!(third.channels, 1);
        assert_eq!(third.language.as_deref(), Some("fra"));
        assert_eq!(third.tags.language.as_deref(), Some("fra"));
        assert_eq!(third.tags.title.as_deref(), Some("French"));
    }

    #[test]
    fn parse_ffprobe_json_bit_rate_junk_is_none_and_never_fatal() {
        assert_eq!(
            parse_json_bit_rate(Some(&serde_json::Value::String("1234000".to_string()))),
            Some(1234000)
        );
        assert_eq!(parse_json_bit_rate(Some(&serde_json::json!(42))), Some(42));
        for junk in ["N/A", "12x", "", "-5", "1.5", "  "] {
            let value = serde_json::Value::String(junk.to_string());
            assert_eq!(parse_json_bit_rate(Some(&value)), None, "{junk:?}");
        }
        assert_eq!(parse_json_bit_rate(None), None);

        // `MediaProbe` has no bit_rate/size field: junk stream and
        // format values parse-and-drop without failing or
        // affecting any populated field.
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":640,"height":480,"duration":"4.000000","bit_rate":"N/A"},{"index":1,"codec_name":"aac","codec_type":"audio","sample_rate":"48000","channels":2,"bit_rate":"junk!"}],"format":{"duration":"4.000000","size":"N/A","bit_rate":"12x"}}"#;
        let probe = parse_ffprobe_json(json).expect("junk bit_rate JSON");
        assert!(probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.video_codec.as_deref(), Some("h264"));
        assert_eq!(probe.duration, Some(4.0));
        assert_eq!(probe.audio_streams[0].codec, "aac");
    }

    #[test]
    fn parse_ffprobe_json_errors_on_malformed_json_and_missing_streams() {
        for json in ["", "{not json", "{\"streams\": ["] {
            assert!(parse_ffprobe_json(json).is_err(), "{json:?}");
        }
        // Missing, non-array, or empty `streams` (incl. a root
        // that is not an object) is exactly this error, even when
        // a `format` block is present.
        for json in [
            "{}",
            "[]",
            "null",
            r#"{"streams":[]}"#,
            r#"{"streams":"nope"}"#,
            r#"{"format":{"duration":"1.000000"}}"#,
        ] {
            assert_eq!(
                parse_ffprobe_json(json).unwrap_err(),
                "no streams in ffprobe output",
                "{json}"
            );
        }
    }

    #[test]
    fn parse_ffprobe_json_no_video_or_audio_streams_is_ok_default() {
        // Mirrors `parse_ffmpeg_probe` on stream-less stderr: Ok
        // with the default probe (Option fields None, not 0).
        // The subtitle duration still serves as last resort.
        let json = r#"{"streams":[{"index":0,"codec_name":"mov_text","codec_type":"subtitle","duration":"3.000000"}],"format":{"format_name":"mov,mp4","duration":"9.000000"}}"#;
        let probe = parse_ffprobe_json(json).expect("subtitle only JSON");
        assert!(!probe.has_video);
        assert!(!probe.has_audio);
        assert_eq!(probe.width, None);
        assert_eq!(probe.height, None);
        assert_eq!(probe.video_codec, None);
        assert_eq!(probe.frame_rate, None);
        assert_eq!(probe.rotation, None);
        assert!(probe.audio_streams.is_empty());
        assert_eq!(probe.duration, Some(3.0));
        assert_eq!(probe.container.as_deref(), Some("mov,mp4"));
    }

    #[test]
    fn parse_ffprobe_json_reads_interlaced_field_order_and_sar() {
        let json = r#"{"streams":[{"index":0,"codec_name":"mpeg2video","codec_type":"video","width":720,"height":480,"avg_frame_rate":"30000/1001","field_order":"tt","interlaced_frame":1,"sample_aspect_ratio":"8:9"}]}"#;
        let probe = parse_ffprobe_json(json).expect("interlaced JSON");
        assert_eq!(probe.interlaced, Some(true));
        assert_eq!(probe.field_order.as_deref(), Some("upper"));
        assert_eq!(probe.pixel_aspect_ratio, Some(8.0 / 9.0));

        let json = r#"{"streams":[{"index":0,"codec_name":"mpeg2video","codec_type":"video","width":720,"height":480,"field_order":"bb","sample_aspect_ratio":"1:1"}]}"#;
        let probe = parse_ffprobe_json(json).expect("bottom first JSON");
        assert_eq!(probe.interlaced, Some(true));
        assert_eq!(probe.field_order.as_deref(), Some("lower"));
        assert_eq!(probe.pixel_aspect_ratio, None);
    }

    #[test]
    fn parse_ffprobe_json_accepts_string_and_number_numeric_forms() {
        // ffprobe mixes both spellings across fields; both parse.
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":"1920","height":"1080","avg_frame_rate":29.97,"duration":10.5,"bit_rate":1000},{"index":"1","codec_name":"aac","codec_type":"audio","sample_rate":48000,"channels":"2"}],"format":{"duration":10.5}}"#;
        let probe = parse_ffprobe_json(json).expect("mixed numeric JSON");
        assert_eq!(probe.width, Some(1920));
        assert_eq!(probe.height, Some(1080));
        let fps = probe.frame_rate.expect("frame rate");
        assert!((fps - 29.97).abs() < 1e-9, "frame rate was {fps}");
        assert_eq!(probe.duration, Some(10.5));
        assert_eq!(probe.audio_streams.len(), 1);
        assert_eq!(probe.audio_streams[0].index, 1);
        assert_eq!(probe.audio_streams[0].sample_rate, 48000);
        assert_eq!(probe.audio_streams[0].channels, 2);
    }

    // --- parse_ffprobe_json realistic ffprobe goldens (T1812, AUDIT-MEDIA-37) --
    // Full-shape `ffprobe -show_streams -show_format -of json` output
    // (stream + format blocks as ffprobe 6/7 prints them, string
    // numerics included), unlike the minimal synthetic JSON above.
    // `MediaProbe` has no bit_rate/size fields: those strings ride
    // along in the fixtures and are parse-and-dropped, never fatal.

    #[test]
    fn parse_ffprobe_json_golden_4k_hdr10_hevc_parses_color_and_square_sar() {
        let json = r#"{
  "streams": [
    {
      "index": 0,
      "codec_name": "hevc",
      "codec_long_name": "H.265 / HEVC (High Efficiency Video Coding)",
      "profile": "Main 10",
      "codec_type": "video",
      "codec_tag_string": "[0][0][0][0]",
      "codec_tag": "0x0000",
      "width": 3840,
      "height": 2160,
      "coded_width": 3840,
      "coded_height": 2160,
      "closed_captions": 0,
      "film_grain": 0,
      "has_b_frames": 2,
      "sample_aspect_ratio": "1:1",
      "display_aspect_ratio": "16:9",
      "pix_fmt": "yuv420p10le",
      "level": 120,
      "color_range": "tv",
      "color_space": "bt2020nc",
      "color_transfer": "smpte2084",
      "color_primaries": "bt2020",
      "chroma_location": "topleft",
      "field_order": "progressive",
      "refs": 1,
      "is_avc": "true",
      "nal_length_size": "4",
      "r_frame_rate": "30000/1001",
      "avg_frame_rate": "30000/1001",
      "time_base": "1/24000",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 2282280,
      "duration": "95.095000",
      "bit_rate": "24567890",
      "nb_frames": "2850",
      "disposition": {"default": 1, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "eng", "handler_name": "VideoHandler", "vendor_id": "[0][0][0][0]"}
    },
    {
      "index": 1,
      "codec_name": "aac",
      "codec_long_name": "AAC (Advanced Audio Coding)",
      "profile": "LC",
      "codec_type": "audio",
      "codec_tag_string": "[0][0][0][0]",
      "codec_tag": "0x0000",
      "sample_fmt": "fltp",
      "sample_rate": "48000",
      "channels": 6,
      "channel_layout": "5.1",
      "bits_per_sample": 0,
      "id": "0x1",
      "r_frame_rate": "0/0",
      "avg_frame_rate": "0/0",
      "time_base": "1/48000",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 4564560,
      "duration": "95.095000",
      "bit_rate": "224000",
      "nb_frames": "4460",
      "disposition": {"default": 0, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "eng", "title": "English 5.1", "handler_name": "SoundHandler"}
    }
  ],
  "format": {
    "filename": "movie.mp4",
    "nb_streams": 2,
    "nb_programs": 0,
    "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
    "format_long_name": "QuickTime / MOV",
    "start_time": "0.000000",
    "duration": "95.095000",
    "size": "292145678",
    "bit_rate": "24590123",
    "probe_score": 100,
    "tags": {"major_brand": "isom", "minor_version": "512", "compatible_brands": "isomiso2mp41", "encoder": "Lavf61.3.100"}
  }
}"#;
        let probe = parse_ffprobe_json(json).expect("4K HDR10 HEVC golden");
        assert_eq!(
            probe.container.as_deref(),
            Some("mov,mp4,m4a,3gp,3g2,mj2")
        );
        let duration = probe.duration.expect("duration");
        assert!((duration - 95.095).abs() < 1e-9, "duration was {duration}");
        assert_eq!(probe.width, Some(3840));
        assert_eq!(probe.height, Some(2160));
        assert_eq!(probe.video_codec.as_deref(), Some("hevc"));
        // `avg_frame_rate` "30000/1001" rational via `parse_frame_rate`.
        let fps = probe.frame_rate.expect("frame rate");
        assert!(
            (fps - 30000.0 / 1001.0).abs() < 1e-9,
            "frame rate was {fps}"
        );
        // T1731 colour fields, direct ffprobe strings.
        assert_eq!(probe.color_space.as_deref(), Some("bt2020nc"));
        assert_eq!(probe.color_transfer.as_deref(), Some("smpte2084"));
        assert_eq!(probe.color_primaries.as_deref(), Some("bt2020"));
        // Explicit square SAR: raw string kept, `f64` PAR stays `None`.
        assert_eq!(probe.sample_aspect_ratio.as_deref(), Some("1:1"));
        assert_eq!(probe.pixel_aspect_ratio, None);
        // Progressive field order and no rotation/timecode tags.
        assert_eq!(probe.rotation, None);
        assert_eq!(probe.interlaced, None);
        assert_eq!(probe.field_order, None);
        assert_eq!(probe.start_timecode, None);
        assert!(probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.audio_streams.len(), 1);
        let audio = &probe.audio_streams[0];
        assert_eq!(audio.index, 1);
        assert_eq!(audio.codec, "aac");
        assert_eq!(audio.channels, 6);
        assert_eq!(audio.sample_rate, 48000);
        assert_eq!(audio.language.as_deref(), Some("eng"));
        assert_eq!(audio.tags.language.as_deref(), Some("eng"));
        assert_eq!(audio.tags.title.as_deref(), Some("English 5.1"));
    }

    #[test]
    fn parse_ffprobe_json_golden_1080p_sdr_h264_anamorphic_sar_4_3() {
        let json = r#"{
  "streams": [
    {
      "index": 0,
      "codec_name": "h264",
      "codec_long_name": "H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10",
      "profile": "High",
      "codec_type": "video",
      "codec_tag_string": "avc1",
      "codec_tag": "0x31637661",
      "width": 1920,
      "height": 1080,
      "coded_width": 1920,
      "coded_height": 1080,
      "closed_captions": 0,
      "film_grain": 0,
      "has_b_frames": 2,
      "sample_aspect_ratio": "4:3",
      "display_aspect_ratio": "64:27",
      "pix_fmt": "yuv420p",
      "level": 40,
      "color_range": "tv",
      "color_space": "bt709",
      "color_transfer": "bt709",
      "color_primaries": "bt709",
      "chroma_location": "left",
      "field_order": "progressive",
      "refs": 1,
      "is_avc": "true",
      "nal_length_size": "4",
      "r_frame_rate": "25/1",
      "avg_frame_rate": "25/1",
      "time_base": "1/12800",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 800000,
      "duration": "62.500000",
      "bit_rate": "8000000",
      "nb_frames": "1562",
      "disposition": {"default": 1, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "und", "handler_name": "VideoHandler"}
    },
    {
      "index": 1,
      "codec_name": "aac",
      "codec_long_name": "AAC (Advanced Audio Coding)",
      "profile": "LC",
      "codec_type": "audio",
      "codec_tag_string": "mp4a",
      "codec_tag": "0x6134706d",
      "sample_fmt": "fltp",
      "sample_rate": "48000",
      "channels": 2,
      "channel_layout": "stereo",
      "bits_per_sample": 0,
      "id": "0x1",
      "r_frame_rate": "0/0",
      "avg_frame_rate": "0/0",
      "time_base": "1/48000",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 3000000,
      "duration": "62.500000",
      "bit_rate": "128000",
      "nb_frames": "2930",
      "disposition": {"default": 1, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "eng", "handler_name": "SoundHandler"}
    }
  ],
  "format": {
    "filename": "clip.mp4",
    "nb_streams": 2,
    "nb_programs": 0,
    "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
    "format_long_name": "QuickTime / MOV",
    "start_time": "0.000000",
    "duration": "62.500000",
    "size": "62500123",
    "bit_rate": "8123456",
    "probe_score": 100,
    "tags": {"major_brand": "isom", "minor_version": "512", "compatible_brands": "isomiso2avc1mp41", "encoder": "Lavf61.3.100"}
  }
}"#;
        let probe = parse_ffprobe_json(json).expect("1080p SDR anamorphic golden");
        assert_eq!(probe.width, Some(1920));
        assert_eq!(probe.height, Some(1080));
        assert_eq!(probe.video_codec.as_deref(), Some("h264"));
        assert_eq!(probe.frame_rate, Some(25.0));
        assert_eq!(probe.color_space.as_deref(), Some("bt709"));
        assert_eq!(probe.color_transfer.as_deref(), Some("bt709"));
        assert_eq!(probe.color_primaries.as_deref(), Some("bt709"));
        // Anamorphic SAR 4:3: raw string kept and PAR is 4/3.
        assert_eq!(probe.sample_aspect_ratio.as_deref(), Some("4:3"));
        let par = probe.pixel_aspect_ratio.expect("pixel aspect ratio");
        assert!((par - 4.0 / 3.0).abs() < 1e-9, "PAR was {par}");
        assert!(probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.audio_streams.len(), 1);
        assert_eq!(probe.audio_streams[0].codec, "aac");
        assert_eq!(probe.audio_streams[0].channels, 2);
        assert_eq!(probe.audio_streams[0].sample_rate, 48000);
        assert_eq!(probe.audio_streams[0].language.as_deref(), Some("eng"));
    }

    #[test]
    fn parse_ffprobe_json_golden_audio_only_has_no_video_fields() {
        let json = r#"{
  "streams": [
    {
      "index": 0,
      "codec_name": "aac",
      "codec_long_name": "AAC (Advanced Audio Coding)",
      "profile": "LC",
      "codec_type": "audio",
      "codec_tag_string": "mp4a",
      "codec_tag": "0x6134706d",
      "sample_fmt": "fltp",
      "sample_rate": "44100",
      "channels": 2,
      "channel_layout": "stereo",
      "bits_per_sample": 0,
      "id": "0x1",
      "r_frame_rate": "0/0",
      "avg_frame_rate": "0/0",
      "time_base": "1/44100",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 8042045,
      "duration": "182.345000",
      "bit_rate": "128000",
      "nb_frames": "7886",
      "disposition": {"default": 1, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "eng", "title": "English Stereo", "handler_name": "SoundHandler"}
    },
    {
      "index": 1,
      "codec_name": "aac",
      "codec_long_name": "AAC (Advanced Audio Coding)",
      "profile": "LC",
      "codec_type": "audio",
      "codec_tag_string": "mp4a",
      "codec_tag": "0x6134706d",
      "sample_fmt": "fltp",
      "sample_rate": "44100",
      "channels": 2,
      "channel_layout": "stereo",
      "bits_per_sample": 0,
      "id": "0x2",
      "r_frame_rate": "0/0",
      "avg_frame_rate": "0/0",
      "time_base": "1/44100",
      "start_pts": 1024,
      "start_time": "0.023220",
      "duration_ts": 8042045,
      "duration": "182.345000",
      "bit_rate": "128000",
      "nb_frames": "7886",
      "disposition": {"default": 0, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "spa", "title": "Spanish Stereo", "handler_name": "SoundHandler"}
    }
  ],
  "format": {
    "filename": "podcast.m4a",
    "nb_streams": 2,
    "nb_programs": 0,
    "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
    "format_long_name": "QuickTime / MOV",
    "start_time": "0.000000",
    "duration": "182.345000",
    "size": "58350123",
    "bit_rate": "256000",
    "probe_score": 100,
    "tags": {"major_brand": "mp42", "compatible_brands": "mp42isom", "encoder": "Lavf61.3.100"}
  }
}"#;
        let probe = parse_ffprobe_json(json).expect("audio-only golden");
        // No video stream: `Ok` with default video fields -- `None`,
        // never 0 (see the `parse_ffprobe_json` docs).
        assert!(!probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.width, None);
        assert_eq!(probe.height, None);
        assert_eq!(probe.video_codec, None);
        assert_eq!(probe.frame_rate, None);
        assert_eq!(probe.pixel_aspect_ratio, None);
        assert_eq!(probe.sample_aspect_ratio, None);
        assert_eq!(probe.color_primaries, None);
        assert_eq!(probe.color_transfer, None);
        assert_eq!(probe.color_space, None);
        assert_eq!(probe.rotation, None);
        assert_eq!(probe.interlaced, None);
        assert_eq!(probe.field_order, None);
        let duration = probe.duration.expect("duration");
        assert!(
            (duration - 182.345).abs() < 1e-9,
            "duration was {duration}"
        );
        assert_eq!(
            probe.container.as_deref(),
            Some("mov,mp4,m4a,3gp,3g2,mj2")
        );
        assert_eq!(probe.audio_streams.len(), 2);
        let eng = &probe.audio_streams[0];
        assert_eq!(eng.index, 0);
        assert_eq!(eng.codec, "aac");
        assert_eq!(eng.channels, 2);
        assert_eq!(eng.sample_rate, 44100);
        assert_eq!(eng.language.as_deref(), Some("eng"));
        assert_eq!(eng.tags.language.as_deref(), Some("eng"));
        assert_eq!(eng.tags.title.as_deref(), Some("English Stereo"));
        let spa = &probe.audio_streams[1];
        assert_eq!(spa.index, 1);
        assert_eq!(spa.codec, "aac");
        assert_eq!(spa.channels, 2);
        assert_eq!(spa.sample_rate, 44100);
        assert_eq!(spa.language.as_deref(), Some("spa"));
        assert_eq!(spa.tags.language.as_deref(), Some("spa"));
        assert_eq!(spa.tags.title.as_deref(), Some("Spanish Stereo"));
    }

    #[test]
    fn parse_ffprobe_json_golden_attached_pic_second_does_not_overwrite_first_video() {
        // Real video first, attached picture (cover art) second,
        // audio third -- as an MP4 with cover art probes. Mirrors the
        // stderr parser's guards: the pic is skipped outright and
        // `has_video` refuses every later video stream, so the first
        // real stream's flat fields stand.
        let json = r#"{
  "streams": [
    {
      "index": 0,
      "codec_name": "h264",
      "codec_long_name": "H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10",
      "profile": "High",
      "codec_type": "video",
      "codec_tag_string": "avc1",
      "codec_tag": "0x31637661",
      "width": 1280,
      "height": 720,
      "coded_width": 1280,
      "coded_height": 720,
      "closed_captions": 0,
      "film_grain": 0,
      "has_b_frames": 2,
      "sample_aspect_ratio": "1:1",
      "display_aspect_ratio": "16:9",
      "pix_fmt": "yuv420p",
      "level": 31,
      "color_range": "tv",
      "color_space": "bt709",
      "color_transfer": "bt709",
      "color_primaries": "bt709",
      "chroma_location": "left",
      "field_order": "progressive",
      "refs": 1,
      "is_avc": "true",
      "nal_length_size": "4",
      "r_frame_rate": "25/1",
      "avg_frame_rate": "25/1",
      "time_base": "1/12800",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 384000,
      "duration": "30.000000",
      "bit_rate": "2500000",
      "nb_frames": "750",
      "disposition": {"default": 1, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "und", "handler_name": "VideoHandler"}
    },
    {
      "index": 1,
      "codec_name": "mjpeg",
      "codec_long_name": "MJPEG (Motion JPEG)",
      "profile": "Baseline",
      "codec_type": "video",
      "codec_tag_string": "[0][0][0][0]",
      "codec_tag": "0x0000",
      "width": 600,
      "height": 600,
      "coded_width": 600,
      "coded_height": 600,
      "closed_captions": 0,
      "film_grain": 0,
      "has_b_frames": 0,
      "sample_aspect_ratio": "1:1",
      "display_aspect_ratio": "1:1",
      "pix_fmt": "yuvj420p",
      "level": 0,
      "color_range": "pc",
      "color_space": "bt470bg",
      "color_transfer": "unknown",
      "color_primaries": "unknown",
      "chroma_location": "center",
      "field_order": "progressive",
      "refs": 1,
      "r_frame_rate": "25/1",
      "avg_frame_rate": "90000/1",
      "time_base": "1/90000",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 2700000,
      "duration": "30.000000",
      "bit_rate": "200000",
      "nb_frames": "1",
      "disposition": {"default": 0, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 1, "timed_thumbnails": 0},
      "tags": {"title": "Cover (front)", "comment": "Cover (front)"}
    },
    {
      "index": 2,
      "codec_name": "aac",
      "codec_long_name": "AAC (Advanced Audio Coding)",
      "profile": "LC",
      "codec_type": "audio",
      "codec_tag_string": "mp4a",
      "codec_tag": "0x6134706d",
      "sample_fmt": "fltp",
      "sample_rate": "48000",
      "channels": 2,
      "channel_layout": "stereo",
      "bits_per_sample": 0,
      "id": "0x2",
      "r_frame_rate": "0/0",
      "avg_frame_rate": "0/0",
      "time_base": "1/48000",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 1440000,
      "duration": "30.000000",
      "bit_rate": "128000",
      "nb_frames": "1407",
      "disposition": {"default": 1, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "eng", "handler_name": "SoundHandler"}
    }
  ],
  "format": {
    "filename": "song.mp4",
    "nb_streams": 3,
    "nb_programs": 0,
    "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
    "format_long_name": "QuickTime / MOV",
    "start_time": "0.000000",
    "duration": "30.000000",
    "size": "98750123",
    "bit_rate": "2632008",
    "probe_score": 100,
    "tags": {"major_brand": "isom", "minor_version": "512", "compatible_brands": "isomiso2avc1mp41", "encoder": "Lavf61.3.100"}
  }
}"#;
        let probe = parse_ffprobe_json(json).expect("attached pic second golden");
        // First real video wins: nothing from the mjpeg cover stream
        // (600x600, bt470bg, 90000/1) leaks into the flat fields.
        assert!(probe.has_video);
        assert_eq!(probe.video_codec.as_deref(), Some("h264"));
        assert_eq!(probe.width, Some(1280));
        assert_eq!(probe.height, Some(720));
        assert_eq!(probe.frame_rate, Some(25.0));
        assert_eq!(probe.color_space.as_deref(), Some("bt709"));
        assert_eq!(probe.color_transfer.as_deref(), Some("bt709"));
        assert_eq!(probe.color_primaries.as_deref(), Some("bt709"));
        assert_eq!(probe.sample_aspect_ratio.as_deref(), Some("1:1"));
        assert_eq!(probe.pixel_aspect_ratio, None);
        assert_eq!(probe.duration, Some(30.0));
        assert!(probe.has_audio);
        assert_eq!(probe.audio_streams.len(), 1);
        assert_eq!(probe.audio_streams[0].index, 2);
        assert_eq!(probe.audio_streams[0].codec, "aac");
        assert_eq!(probe.audio_streams[0].language.as_deref(), Some("eng"));
    }

    #[test]
    fn parse_ffprobe_json_golden_missing_optional_fields_default_to_none() {
        // No `bit_rate` anywhere, no colour/SAR/`field_order`/
        // `disposition`/`tags` keys, and `avg_frame_rate`/`r_frame_rate`
        // both the ffprobe unknown marker "0/0": the stream still
        // counts as video, and every optional field defaults to `None`.
        let json = r#"{
  "streams": [
    {
      "index": 0,
      "codec_name": "h264",
      "codec_long_name": "H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10",
      "profile": "High",
      "codec_type": "video",
      "codec_tag_string": "avc1",
      "codec_tag": "0x31637661",
      "width": 1280,
      "height": 720,
      "coded_width": 1280,
      "coded_height": 720,
      "pix_fmt": "yuv420p",
      "level": 31,
      "r_frame_rate": "0/0",
      "avg_frame_rate": "0/0",
      "time_base": "1/90000",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 900000,
      "duration": "10.000000",
      "nb_frames": "250"
    }
  ],
  "format": {
    "filename": "clip.mp4",
    "nb_streams": 1,
    "nb_programs": 0,
    "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
    "format_long_name": "QuickTime / MOV",
    "start_time": "0.000000",
    "duration": "10.000000",
    "probe_score": 100
  }
}"#;
        let probe = parse_ffprobe_json(json).expect("missing optional fields golden");
        assert!(probe.has_video);
        assert!(!probe.has_audio);
        assert!(probe.audio_streams.is_empty());
        assert_eq!(probe.width, Some(1280));
        assert_eq!(probe.height, Some(720));
        assert_eq!(probe.video_codec.as_deref(), Some("h264"));
        assert_eq!(probe.duration, Some(10.0));
        assert_eq!(
            probe.container.as_deref(),
            Some("mov,mp4,m4a,3gp,3g2,mj2")
        );
        // Defaults: "0/0" is not a frame rate, and absent optional
        // keys stay `None` rather than failing or zero-filling.
        assert_eq!(probe.frame_rate, None);
        assert_eq!(probe.pixel_aspect_ratio, None);
        assert_eq!(probe.sample_aspect_ratio, None);
        assert_eq!(probe.color_primaries, None);
        assert_eq!(probe.color_transfer, None);
        assert_eq!(probe.color_space, None);
        assert_eq!(probe.interlaced, None);
        assert_eq!(probe.field_order, None);
        assert_eq!(probe.rotation, None);
        assert_eq!(probe.start_timecode, None);

        // Same defaults when `avg_frame_rate` is absent entirely
        // (fallback sees only `r_frame_rate` "0/0").
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":1280,"height":720,"r_frame_rate":"0/0","duration":"10.000000"}],"format":{"format_name":"mov,mp4","duration":"10.000000"}}"#;
        let probe = parse_ffprobe_json(json).expect("missing avg_frame_rate");
        assert!(probe.has_video);
        assert_eq!(probe.width, Some(1280));
        assert_eq!(probe.height, Some(720));
        assert_eq!(probe.frame_rate, None);
    }

    // --- parse_ffprobe_json recorded-style goldens (T2307) ------------------
    // Hand-constructed fixtures (no local ffprobe available when
    // written; these are NOT live captures): full-shape
    // `-show_streams -show_format -of json` objects matching the
    // schema documented on `parse_ffprobe_json` and used by the
    // T1812 goldens above (string numerics, `disposition`/`tags`
    // blocks, `format` block). They pin the combos the T1812
    // goldens do not: HDR10 at exactly 23.976 (`24000/1001`), SDR
    // rec709 at exactly 30/1 with no loudness metadata anywhere
    // (the pure parsers never attach loudness -- that leg is
    // `crate::audio_probe::parse_loudnorm_json` over ffmpeg
    // `loudnorm` stderr, whose own golden lives in `audio_probe.rs`),
    // and a portrait 1080x1920 stream carrying SAR `4:3` (DAR `3:4`).

    const FFPROBE_JSON_GOLDEN_HDR10_23976: &str = r#"{
  "streams": [
    {
      "index": 0,
      "codec_name": "hevc",
      "codec_long_name": "H.265 / HEVC (High Efficiency Video Coding)",
      "profile": "Main 10",
      "codec_type": "video",
      "codec_tag_string": "[0][0][0][0]",
      "codec_tag": "0x0000",
      "width": 3840,
      "height": 2160,
      "coded_width": 3840,
      "coded_height": 2160,
      "closed_captions": 0,
      "film_grain": 0,
      "has_b_frames": 2,
      "sample_aspect_ratio": "1:1",
      "display_aspect_ratio": "16:9",
      "pix_fmt": "yuv420p10le",
      "level": 153,
      "color_range": "tv",
      "color_space": "bt2020nc",
      "color_transfer": "smpte2084",
      "color_primaries": "bt2020",
      "chroma_location": "topleft",
      "field_order": "progressive",
      "refs": 1,
      "is_avc": "true",
      "nal_length_size": "4",
      "r_frame_rate": "24000/1001",
      "avg_frame_rate": "24000/1001",
      "time_base": "1/24000",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 2882880,
      "duration": "120.120000",
      "bit_rate": "24567890",
      "nb_frames": "2880",
      "side_data_list": [
        {"side_data_type": "Mastering display metadata", "red_x": "0.6800", "red_y": "0.3200", "green_x": "0.2650", "green_y": "0.6900", "blue_x": "0.1500", "blue_y": "0.0600", "white_point_x": "0.3127", "white_point_y": "0.3290", "min_luminance": "0.0001", "max_luminance": "1000.0000", "has_primaries": 1, "has_luminance": 1},
        {"side_data_type": "Content light level metadata", "max_content_light_level": 1000, "max_frame_average_light_level": 400}
      ],
      "disposition": {"default": 1, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "eng", "handler_name": "VideoHandler", "vendor_id": "[0][0][0][0]"}
    },
    {
      "index": 1,
      "codec_name": "aac",
      "codec_long_name": "AAC (Advanced Audio Coding)",
      "profile": "LC",
      "codec_type": "audio",
      "codec_tag_string": "[0][0][0][0]",
      "codec_tag": "0x0000",
      "sample_fmt": "fltp",
      "sample_rate": "48000",
      "channels": 6,
      "channel_layout": "5.1",
      "bits_per_sample": 0,
      "id": "0x1",
      "r_frame_rate": "0/0",
      "avg_frame_rate": "0/0",
      "time_base": "1/48000",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 5765760,
      "duration": "120.120000",
      "bit_rate": "224000",
      "nb_frames": "5629",
      "disposition": {"default": 0, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "eng", "title": "English 5.1", "handler_name": "SoundHandler"}
    }
  ],
  "format": {
    "filename": "movie-hdr10.mp4",
    "nb_streams": 2,
    "nb_programs": 0,
    "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
    "format_long_name": "QuickTime / MOV",
    "start_time": "0.000000",
    "duration": "120.120000",
    "size": "369123456",
    "bit_rate": "24590123",
    "probe_score": 100,
    "tags": {"major_brand": "isom", "minor_version": "512", "compatible_brands": "isomiso2mp41", "encoder": "Lavf61.3.100"}
  }
}"#;

    const FFPROBE_JSON_GOLDEN_SDR_REC709_30FPS: &str = r#"{
  "streams": [
    {
      "index": 0,
      "codec_name": "h264",
      "codec_long_name": "H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10",
      "profile": "High",
      "codec_type": "video",
      "codec_tag_string": "avc1",
      "codec_tag": "0x31637661",
      "width": 1920,
      "height": 1080,
      "coded_width": 1920,
      "coded_height": 1080,
      "closed_captions": 0,
      "film_grain": 0,
      "has_b_frames": 2,
      "sample_aspect_ratio": "1:1",
      "display_aspect_ratio": "16:9",
      "pix_fmt": "yuv420p",
      "level": 40,
      "color_range": "tv",
      "color_space": "bt709",
      "color_transfer": "bt709",
      "color_primaries": "bt709",
      "chroma_location": "left",
      "field_order": "progressive",
      "refs": 1,
      "is_avc": "true",
      "nal_length_size": "4",
      "r_frame_rate": "30/1",
      "avg_frame_rate": "30/1",
      "time_base": "1/15360",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 921600,
      "duration": "60.000000",
      "bit_rate": "8000000",
      "nb_frames": "1800",
      "disposition": {"default": 1, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "und", "handler_name": "VideoHandler"}
    },
    {
      "index": 1,
      "codec_name": "aac",
      "codec_long_name": "AAC (Advanced Audio Coding)",
      "profile": "LC",
      "codec_type": "audio",
      "codec_tag_string": "mp4a",
      "codec_tag": "0x6134706d",
      "sample_fmt": "fltp",
      "sample_rate": "48000",
      "channels": 2,
      "channel_layout": "stereo",
      "bits_per_sample": 0,
      "id": "0x1",
      "r_frame_rate": "0/0",
      "avg_frame_rate": "0/0",
      "time_base": "1/48000",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 2880000,
      "duration": "60.000000",
      "bit_rate": "128000",
      "nb_frames": "2812",
      "disposition": {"default": 1, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "eng", "title": "English Stereo", "handler_name": "SoundHandler"}
    }
  ],
  "format": {
    "filename": "clip-30fps.mp4",
    "nb_streams": 2,
    "nb_programs": 0,
    "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
    "format_long_name": "QuickTime / MOV",
    "start_time": "0.000000",
    "duration": "60.000000",
    "size": "60123456",
    "bit_rate": "8012345",
    "probe_score": 100,
    "tags": {"major_brand": "isom", "minor_version": "512", "compatible_brands": "isomiso2avc1mp41", "encoder": "Lavf61.3.100"}
  }
}"#;

    const FFPROBE_JSON_GOLDEN_PORTRAIT_SAR_4_3: &str = r#"{
  "streams": [
    {
      "index": 0,
      "codec_name": "h264",
      "codec_long_name": "H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10",
      "profile": "High",
      "codec_type": "video",
      "codec_tag_string": "avc1",
      "codec_tag": "0x31637661",
      "width": 1080,
      "height": 1920,
      "coded_width": 1080,
      "coded_height": 1920,
      "closed_captions": 0,
      "film_grain": 0,
      "has_b_frames": 2,
      "sample_aspect_ratio": "4:3",
      "display_aspect_ratio": "3:4",
      "pix_fmt": "yuv420p",
      "level": 42,
      "color_range": "tv",
      "color_space": "bt709",
      "color_transfer": "bt709",
      "color_primaries": "bt709",
      "chroma_location": "left",
      "field_order": "progressive",
      "refs": 1,
      "is_avc": "true",
      "nal_length_size": "4",
      "r_frame_rate": "30/1",
      "avg_frame_rate": "30/1",
      "time_base": "1/15360",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 691200,
      "duration": "45.000000",
      "bit_rate": "4000000",
      "nb_frames": "1350",
      "disposition": {"default": 1, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "und", "handler_name": "VideoHandler"}
    },
    {
      "index": 1,
      "codec_name": "aac",
      "codec_long_name": "AAC (Advanced Audio Coding)",
      "profile": "LC",
      "codec_type": "audio",
      "codec_tag_string": "mp4a",
      "codec_tag": "0x6134706d",
      "sample_fmt": "fltp",
      "sample_rate": "48000",
      "channels": 1,
      "channel_layout": "mono",
      "bits_per_sample": 0,
      "id": "0x1",
      "r_frame_rate": "0/0",
      "avg_frame_rate": "0/0",
      "time_base": "1/48000",
      "start_pts": 0,
      "start_time": "0.000000",
      "duration_ts": 2160000,
      "duration": "45.000000",
      "bit_rate": "96000",
      "nb_frames": "2109",
      "disposition": {"default": 1, "dub": 0, "original": 0, "comment": 0, "lyrics": 0, "karaoke": 0, "forced": 0, "hearing_impaired": 0, "visual_impaired": 0, "clean_effects": 0, "attached_pic": 0, "timed_thumbnails": 0},
      "tags": {"language": "eng", "handler_name": "SoundHandler"}
    }
  ],
  "format": {
    "filename": "portrait.mp4",
    "nb_streams": 2,
    "nb_programs": 0,
    "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
    "format_long_name": "QuickTime / MOV",
    "start_time": "0.000000",
    "duration": "45.000000",
    "size": "22500123",
    "bit_rate": "4000123",
    "probe_score": 100,
    "tags": {"major_brand": "isom", "minor_version": "512", "compatible_brands": "isomiso2avc1mp41", "encoder": "Lavf61.3.100"}
  }
}"#;

    #[test]
    fn parse_ffprobe_json_golden_hdr10_23976_bt2020_smpte2084_bt2020nc() {
        let probe =
            parse_ffprobe_json(FFPROBE_JSON_GOLDEN_HDR10_23976).expect("HDR10 23.976 golden");
        assert_eq!(
            probe.container.as_deref(),
            Some("mov,mp4,m4a,3gp,3g2,mj2")
        );
        let duration = probe.duration.expect("duration");
        assert!((duration - 120.12).abs() < 1e-9, "duration was {duration}");
        assert_eq!(probe.width, Some(3840));
        assert_eq!(probe.height, Some(2160));
        assert_eq!(probe.video_codec.as_deref(), Some("hevc"));
        // `avg_frame_rate`/`r_frame_rate` "24000/1001" (23.976).
        let fps = probe.frame_rate.expect("frame rate");
        assert!(
            (fps - 24000.0 / 1001.0).abs() < 1e-9,
            "frame rate was {fps}"
        );
        assert_eq!(format_frame_rate(fps), "23.976");
        // HDR10 colour tags, direct ffprobe strings.
        assert_eq!(probe.color_primaries.as_deref(), Some("bt2020"));
        assert_eq!(probe.color_transfer.as_deref(), Some("smpte2084"));
        assert_eq!(probe.color_space.as_deref(), Some("bt2020nc"));
        // Explicit square SAR: raw string kept, `f64` PAR stays `None`.
        assert_eq!(probe.sample_aspect_ratio.as_deref(), Some("1:1"));
        assert_eq!(probe.pixel_aspect_ratio, None);
        // The mastering-display / content-light `side_data_list`
        // entries are not a `Display Matrix`, so no rotation; the
        // pure parser never attaches loudness.
        assert_eq!(probe.rotation, None);
        assert_eq!(probe.interlaced, None);
        assert_eq!(probe.field_order, None);
        assert_eq!(probe.start_timecode, None);
        assert_eq!(probe.loudness, None);
        assert!(probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.audio_streams.len(), 1);
        let audio = &probe.audio_streams[0];
        assert_eq!(audio.index, 1);
        assert_eq!(audio.codec, "aac");
        assert_eq!(audio.channels, 6);
        assert_eq!(audio.sample_rate, 48000);
        assert_eq!(audio.language.as_deref(), Some("eng"));
        assert_eq!(audio.tags.language.as_deref(), Some("eng"));
        assert_eq!(audio.tags.title.as_deref(), Some("English 5.1"));
    }

    #[test]
    fn parse_ffprobe_json_golden_sdr_rec709_30fps_defaults() {
        let probe =
            parse_ffprobe_json(FFPROBE_JSON_GOLDEN_SDR_REC709_30FPS).expect("SDR 30fps golden");
        assert_eq!(
            probe.container.as_deref(),
            Some("mov,mp4,m4a,3gp,3g2,mj2")
        );
        assert_eq!(probe.duration, Some(60.0));
        assert_eq!(probe.width, Some(1920));
        assert_eq!(probe.height, Some(1080));
        assert_eq!(probe.video_codec.as_deref(), Some("h264"));
        assert_eq!(probe.frame_rate, Some(30.0));
        // SDR rec709 colour tags on all three slots.
        assert_eq!(probe.color_primaries.as_deref(), Some("bt709"));
        assert_eq!(probe.color_transfer.as_deref(), Some("bt709"));
        assert_eq!(probe.color_space.as_deref(), Some("bt709"));
        assert_eq!(probe.sample_aspect_ratio.as_deref(), Some("1:1"));
        assert_eq!(probe.pixel_aspect_ratio, None);
        assert_eq!(probe.rotation, None);
        assert_eq!(probe.interlaced, None);
        assert_eq!(probe.field_order, None);
        assert_eq!(probe.start_timecode, None);
        // No loudness metadata in ffprobe JSON and the pure parser
        // never measures it: `loudness` stays at its `None` default.
        assert_eq!(probe.loudness, None);
        assert_eq!(probe_loudness_label(&probe), "loudness unknown");
        assert!(probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.audio_streams.len(), 1);
        let audio = &probe.audio_streams[0];
        assert_eq!(audio.index, 1);
        assert_eq!(audio.codec, "aac");
        assert_eq!(audio.channels, 2);
        assert_eq!(audio.sample_rate, 48000);
        assert_eq!(audio.language.as_deref(), Some("eng"));
        assert_eq!(audio.tags.title.as_deref(), Some("English Stereo"));
    }

    #[test]
    fn parse_ffprobe_json_golden_portrait_sar_4_3_dar_3_4() {
        let probe =
            parse_ffprobe_json(FFPROBE_JSON_GOLDEN_PORTRAIT_SAR_4_3).expect("portrait SAR golden");
        assert_eq!(
            probe.container.as_deref(),
            Some("mov,mp4,m4a,3gp,3g2,mj2")
        );
        assert_eq!(probe.duration, Some(45.0));
        // Stored dims are already portrait (width < height).
        assert_eq!(probe.width, Some(1080));
        assert_eq!(probe.height, Some(1920));
        assert_eq!(probe.video_codec.as_deref(), Some("h264"));
        assert_eq!(probe.frame_rate, Some(30.0));
        assert_eq!(probe.color_primaries.as_deref(), Some("bt709"));
        assert_eq!(probe.color_transfer.as_deref(), Some("bt709"));
        assert_eq!(probe.color_space.as_deref(), Some("bt709"));
        // Anamorphic portrait SAR: raw string kept, PAR is 4/3, and
        // the display ratio derived from them is 1440:1920 = 3:4
        // (the fixture's `display_aspect_ratio`; the parser itself
        // exposes no DAR field).
        assert_eq!(probe.sample_aspect_ratio.as_deref(), Some("4:3"));
        let par = probe.pixel_aspect_ratio.expect("pixel aspect ratio");
        assert!((par - 4.0 / 3.0).abs() < 1e-9, "PAR was {par}");
        assert_eq!(display_aspect_ratio(1080, 1920, probe.pixel_aspect_ratio), "3:4");
        assert_eq!(probe.rotation, None);
        assert_eq!(probe.interlaced, None);
        assert_eq!(probe.field_order, None);
        assert_eq!(probe.loudness, None);
        assert!(probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.audio_streams.len(), 1);
        let audio = &probe.audio_streams[0];
        assert_eq!(audio.index, 1);
        assert_eq!(audio.codec, "aac");
        assert_eq!(audio.channels, 1);
        assert_eq!(audio.sample_rate, 48000);
        assert_eq!(audio.language.as_deref(), Some("eng"));
        assert_eq!(audio.tags.language.as_deref(), Some("eng"));
    }

    // --- display_aspect_ratio / gcd_u64 (T1863) -----------------------------
    // Appended after the T1812 goldens above (left untouched); the
    // anamorphic case mirrors the golden SAR 4:3 fixture.

    #[test]
    fn gcd_u64_euclid_and_zero_pairs() {
        assert_eq!(gcd_u64(0, 0), 0);
        assert_eq!(gcd_u64(0, 5), 5);
        assert_eq!(gcd_u64(5, 0), 5);
        assert_eq!(gcd_u64(48, 36), 12);
        assert_eq!(gcd_u64(2560, 1080), 40);
        assert_eq!(gcd_u64(17, 5), 1);
    }

    #[test]
    fn display_aspect_ratio_reduces_and_applies_par() {
        assert_eq!(display_aspect_ratio(1920, 1080, None), "16:9");
        // PAR 4:3: w_eff = 1920 * 4/3 = 2560; gcd(2560, 1080) = 40
        // -> 64:27.
        assert_eq!(display_aspect_ratio(1920, 1080, Some(4.0 / 3.0)), "64:27");
        assert_eq!(display_aspect_ratio(1080, 1080, None), "1:1");
        assert_eq!(display_aspect_ratio(1080, 1080, Some(1.0)), "1:1");
    }

    #[test]
    fn display_aspect_ratio_zero_dims_unknown_and_bad_par_is_square() {
        assert_eq!(display_aspect_ratio(0, 1080, None), "unknown");
        assert_eq!(display_aspect_ratio(1920, 0, None), "unknown");
        assert_eq!(display_aspect_ratio(0, 0, Some(4.0 / 3.0)), "unknown");
        // NaN (and any non-finite / non-positive PAR) falls back to 1.0.
        assert_eq!(display_aspect_ratio(1920, 1080, Some(f64::NAN)), "16:9");
        assert_eq!(
            display_aspect_ratio(1920, 1080, Some(f64::INFINITY)),
            "16:9"
        );
        assert_eq!(display_aspect_ratio(1920, 1080, Some(0.0)), "16:9");
        assert_eq!(display_aspect_ratio(1920, 1080, Some(-1.0)), "16:9");
    }

    // --- probe_summary_label (T1894) ----------------------------------------

    #[test]
    fn probe_summary_label_full_uses_raw_dims_trimmed_fps_and_uppercase_codec() {
        let mut probe = MediaProbe::default();
        probe.width = Some(1920);
        probe.height = Some(1080);
        // Raw dims, not the PAR-adjusted display ratio ("64:27").
        probe.pixel_aspect_ratio = Some(4.0 / 3.0);
        probe.frame_rate = Some(29.97);
        probe.video_codec = Some("h264".to_string());
        assert_eq!(
            probe_summary_label(&probe),
            "1920x1080 · 29.97fps · H264"
        );
    }

    #[test]
    fn probe_summary_label_dims_only() {
        let mut probe = MediaProbe::default();
        probe.width = Some(640);
        probe.height = Some(480);
        assert_eq!(probe_summary_label(&probe), "640x480");
    }

    #[test]
    fn probe_summary_label_codec_only() {
        let mut probe = MediaProbe::default();
        probe.video_codec = Some("hevc".to_string());
        assert_eq!(probe_summary_label(&probe), "HEVC");
    }

    #[test]
    fn probe_summary_label_empty_is_unknown_media() {
        assert_eq!(
            probe_summary_label(&MediaProbe::default()),
            "unknown media"
        );
    }

    // --- audio_stream_count / has_audio / primary_audio_language (T1941) ---

    #[test]
    fn audio_helpers_empty_probe() {
        let probe = MediaProbe::default();
        assert_eq!(audio_stream_count(&probe), 0);
        assert!(!has_audio(&probe));
        assert_eq!(primary_audio_language(&probe), None);
    }

    #[test]
    fn audio_helpers_count_and_primary_language_from_tags() {
        let mut probe = MediaProbe::default();
        probe.audio_streams.push(AudioStreamProbe {
            index: 1,
            codec: "aac".to_string(),
            channels: 2,
            sample_rate: 48_000,
            language: None,
            tags: StreamTags {
                language: Some("eng".to_string()),
                title: None,
            },
        });
        probe.audio_streams.push(AudioStreamProbe {
            index: 2,
            codec: "ac3".to_string(),
            channels: 6,
            sample_rate: 48_000,
            language: Some("fra".to_string()),
            tags: StreamTags {
                language: Some("fra".to_string()),
                title: None,
            },
        });
        assert_eq!(audio_stream_count(&probe), 2);
        assert!(has_audio(&probe));
        assert_eq!(primary_audio_language(&probe), Some("eng"));
    }

    #[test]
    fn audio_helpers_primary_language_falls_back_to_language_field() {
        let mut probe = MediaProbe::default();
        probe.audio_streams.push(AudioStreamProbe {
            language: Some("deu".to_string()),
            ..Default::default()
        });
        assert_eq!(audio_stream_count(&probe), 1);
        assert!(has_audio(&probe));
        assert_eq!(primary_audio_language(&probe), Some("deu"));
    }

    #[test]
    fn audio_helpers_primary_language_none_when_first_stream_has_none() {
        let mut probe = MediaProbe::default();
        probe.audio_streams.push(AudioStreamProbe::default());
        probe.audio_streams.push(AudioStreamProbe {
            language: Some("fra".to_string()),
            tags: StreamTags {
                language: Some("fra".to_string()),
                title: None,
            },
            ..Default::default()
        });
        assert_eq!(audio_stream_count(&probe), 2);
        assert!(has_audio(&probe));
        // Only the first stream is consulted; later streams are not scanned.
        assert_eq!(primary_audio_language(&probe), None);
    }

    // --- probe_has_video (T2135) -------------------------------------------

    #[test]
    fn probe_has_video_default_false_and_set_true() {
        // `Default` yields no video.
        assert!(!probe_has_video(&MediaProbe::default()));
        // Stored flag only: dims/codec alone do not set it -- the
        // parsers set `has_video` when they see a video stream.
        let mut with_dims = MediaProbe::default();
        with_dims.width = Some(1920);
        with_dims.height = Some(1080);
        with_dims.video_codec = Some("h264".to_string());
        assert!(!probe_has_video(&with_dims));
        // Flag set (even with no dims) reads back as true.
        let mut probe = MediaProbe::default();
        probe.has_video = true;
        assert!(probe_has_video(&probe));
    }

    // --- probe_duration_label / format_duration_secs_label (T1958) ----------

    #[test]
    fn format_duration_secs_label_table() {
        for (sec, expected) in [
            (0.0, "0:00.0"),
            // Rounds down to the nearest tenth.
            (0.04, "0:00.0"),
            (0.06, "0:00.1"),
            (5.5, "0:05.5"),
            (9.96, "0:10.0"),
            (59.94, "0:59.9"),
            // Rounding carries across the minute boundary.
            (59.97, "1:00.0"),
            (60.0, "1:00.0"),
            (65.5, "1:05.5"),
            (83.44, "1:23.4"),
            (83.46, "1:23.5"),
            (600.0, "10:00.0"),
            (3599.97, "60:00.0"),
            // Minutes are unbounded: no hours component.
            (3600.0, "60:00.0"),
            (3661.5, "61:01.5"),
        ] {
            assert_eq!(format_duration_secs_label(sec), expected, "{sec}");
        }
    }

    #[test]
    fn format_duration_secs_label_invalid_is_zero() {
        for sec in [-1.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(format_duration_secs_label(sec), "0:00.0", "{sec}");
        }
    }

    #[test]
    fn probe_duration_label_uses_duration_field() {
        let mut probe = MediaProbe::default();
        // Missing duration.
        assert_eq!(probe_duration_label(&probe), "0:00.0");
        for (duration, expected) in [
            (65.5, "1:05.5"),
            (59.97, "1:00.0"),
            (0.0, "0:00.0"),
            (-2.0, "0:00.0"),
            (f64::NAN, "0:00.0"),
            (f64::INFINITY, "0:00.0"),
        ] {
            probe.duration = Some(duration);
            assert_eq!(probe_duration_label(&probe), expected, "{duration}");
        }
        probe.duration = None;
        assert_eq!(probe_duration_label(&probe), "0:00.0");
    }

    // --- loudness_summary_label / probe_loudness_label (T2011) ------

    #[test]
    fn loudness_summary_label_exact_format() {
        let stats = crate::audio_probe::LoudnormStats {
            input_i: -23.0,
            input_tp: -1.5,
            input_lra: 7.0,
            input_thresh: -33.0,
            target_offset: 0.5,
        };
        assert_eq!(
            loudness_summary_label(&stats),
            "I=-23.0 LUFS · TP=-1.5 dBTP · LRA=7.0"
        );
    }

    #[test]
    fn loudness_summary_label_rounds_each_value_to_one_decimal() {
        for (input_i, input_tp, input_lra, expected) in [
            // Rounds magnitude up / down per value, independently.
            (-23.46, -1.54, 7.44, "I=-23.5 LUFS · TP=-1.5 dBTP · LRA=7.4"),
            (-23.44, -1.56, 7.46, "I=-23.4 LUFS · TP=-1.6 dBTP · LRA=7.5"),
        ] {
            let stats = crate::audio_probe::LoudnormStats {
                input_i,
                input_tp,
                input_lra,
                // Not shown in the label.
                input_thresh: -33.0,
                target_offset: 0.5,
            };
            assert_eq!(loudness_summary_label(&stats), expected);
        }
    }

    #[test]
    fn probe_loudness_label_some_is_summary_and_none_is_unknown() {
        // `loudness` defaults to `None` (never measured).
        assert_eq!(
            probe_loudness_label(&MediaProbe::default()),
            "loudness unknown"
        );
        let mut probe = MediaProbe::default();
        probe.loudness = Some(crate::audio_probe::LoudnormStats {
            input_i: -23.46,
            input_tp: -1.54,
            input_lra: 7.44,
            input_thresh: -33.0,
            target_offset: 0.5,
        });
        assert_eq!(
            probe_loudness_label(&probe),
            "I=-23.5 LUFS · TP=-1.5 dBTP · LRA=7.4"
        );
        probe.loudness = None;
        assert_eq!(probe_loudness_label(&probe), "loudness unknown");
    }

    // --- run_ffprobe_json / sibling_ffprobe_path (T1448) --------------------
    // Deterministic shapes only, mirroring the `probe_filter_names`
    // runner tests in `ffmpeg.rs`: the missing-binary error fires on
    // the `exists()` pre-check before any spawn, and a directory passes
    // that check but cannot be spawned on any platform. The success
    // path is `parse_ffprobe_json` itself, pinned exhaustively above --
    // no host ffprobe is assumed here.

    #[test]
    fn run_ffprobe_json_missing_ffprobe_is_not_found_error() {
        let missing = std::path::Path::new("definitely-missing-ffprobe-t1448");
        let err = run_ffprobe_json(missing, std::path::Path::new("clip.mp4"))
            .expect_err("missing ffprobe must fail");
        assert_eq!(err, format!("ffprobe not found: {}", missing.display()));
    }

    #[test]
    fn run_ffprobe_json_directory_as_ffprobe_is_spawn_error() {
        // "." exists, so it passes the `exists()` pre-check, but a
        // directory cannot be spawned as a program on any platform:
        // the runner must map that to a spawn error, not panic.
        let not_a_binary = std::path::Path::new(".");
        let err = run_ffprobe_json(not_a_binary, std::path::Path::new("clip.mp4"))
            .expect_err("directory ffprobe must fail to spawn");
        assert!(err.contains("failed to run ffprobe"), "error was: {err}");
    }

    #[cfg(unix)]
    #[test]
    fn run_ffprobe_json_non_utf8_input_is_error_not_panic() {
        use std::os::unix::ffi::OsStringExt;
        let bad = std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![0xff, b'x']));
        // "." exists, so the runner gets past the ffprobe pre-check
        // and must reject the non-UTF-8 input before spawning (the
        // argv convention takes `&str`).
        let err = run_ffprobe_json(std::path::Path::new("."), &bad)
            .expect_err("non-UTF-8 input must fail");
        assert!(
            err.contains("input path is not valid UTF-8"),
            "error was: {err}"
        );
    }

    // --- run_ffprobe_json_with_timeout (T1514) ------------------------------
    // Deterministic shapes only, mirroring the T1448 runner tests
    // above: validation-before-spawn errors (missing binary, UTF-8,
    // zero timeout) and the directory-as-program spawn failure fire
    // without any host ffprobe, fake long-running binary, or timing
    // race. A real expiry kill would need a sleeping fake ffprobe,
    // which is not portable enough to pin here.

    #[test]
    fn ffprobe_json_args_matches_run_ffprobe_json_argv() {
        // Expected sequence copied verbatim from `run_ffprobe_json`'s
        // original inline argv (T1448): both runners now share
        // `ffprobe_json_args`, so this pins the builder against the
        // pre-refactor order.
        assert_eq!(
            ffprobe_json_args("clip.mp4"),
            vec![
                OsString::from("-hide_banner"),
                OsString::from("-protocol_whitelist"),
                OsString::from("file"),
                OsString::from("-i"),
                OsString::from("clip.mp4"),
                OsString::from("-print_format"),
                OsString::from("json"),
                OsString::from("-show_streams"),
                OsString::from("-show_format"),
            ]
        );
        // The input is passed through verbatim (spaces/UTF-8 kept),
        // as the single `-i` value.
        let args = ffprobe_json_args("a b/clip ü.mp4");
        assert_eq!(args.len(), 9);
        assert_eq!(args[4], OsString::from("a b/clip ü.mp4"));
    }

    #[test]
    fn run_ffprobe_json_with_timeout_missing_ffprobe_is_not_found_error() {
        let missing = std::path::Path::new("definitely-missing-ffprobe-t1514");
        let err = run_ffprobe_json_with_timeout(
            missing,
            std::path::Path::new("clip.mp4"),
            Duration::from_secs(5),
        )
        .expect_err("missing ffprobe must fail");
        assert_eq!(err, format!("ffprobe not found: {}", missing.display()));
    }

    #[test]
    fn run_ffprobe_json_with_timeout_missing_binary_precedes_zero_timeout() {
        // Validation order exists -> utf8 -> zero-timeout: a missing
        // binary reports not-found even when the timeout is zero.
        let missing = std::path::Path::new("definitely-missing-ffprobe-t1514");
        let err = run_ffprobe_json_with_timeout(
            missing,
            std::path::Path::new("clip.mp4"),
            Duration::ZERO,
        )
        .expect_err("missing ffprobe must fail before zero-timeout check");
        assert_eq!(err, format!("ffprobe not found: {}", missing.display()));
    }

    #[test]
    fn run_ffprobe_json_with_timeout_zero_timeout_is_error_before_spawn() {
        // "." exists and passes the exists pre-check, but cannot be
        // spawned -- so a timeout error (not a spawn error) proves
        // the zero timeout returned before any spawn attempt.
        let not_a_binary = std::path::Path::new(".");
        let input = std::path::Path::new("clip.mp4");
        let err = run_ffprobe_json_with_timeout(not_a_binary, input, Duration::ZERO)
            .expect_err("zero timeout must fail");
        assert_eq!(
            err,
            format!(
                "ffprobe timed out after {:?}: {}",
                Duration::ZERO,
                input.display()
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_ffprobe_json_with_timeout_non_utf8_input_precedes_zero_timeout() {
        use std::os::unix::ffi::OsStringExt;
        let bad = std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![0xff, b'x']));
        // "." exists, so the runner gets past the ffprobe pre-check
        // and must reject the non-UTF-8 input before the zero-timeout
        // check (and before spawning).
        let err =
            run_ffprobe_json_with_timeout(std::path::Path::new("."), &bad, Duration::ZERO)
                .expect_err("non-UTF-8 input must fail before zero-timeout check");
        assert!(
            err.contains("input path is not valid UTF-8"),
            "error was: {err}"
        );
        assert!(!err.contains("timed out"), "error was: {err}");
    }

    #[test]
    fn run_ffprobe_json_with_timeout_directory_as_ffprobe_is_spawn_error() {
        let not_a_binary = std::path::Path::new(".");
        let err = run_ffprobe_json_with_timeout(
            not_a_binary,
            std::path::Path::new("clip.mp4"),
            Duration::from_secs(5),
        )
        .expect_err("directory ffprobe must fail to spawn");
        assert!(err.contains("failed to run ffprobe"), "error was: {err}");
        assert!(!err.contains("timed out"), "error was: {err}");
    }

    #[test]
    fn run_ffprobe_json_with_timeout_tiny_timeout_directory_still_spawn_error() {
        // A 1ms timeout does not pre-empt spawn: spawning the
        // directory fails deterministically before polling begins,
        // so this is a spawn error, never a timeout error.
        let not_a_binary = std::path::Path::new(".");
        let err = run_ffprobe_json_with_timeout(
            not_a_binary,
            std::path::Path::new("clip.mp4"),
            Duration::from_millis(1),
        )
        .expect_err("directory ffprobe must fail to spawn");
        assert!(err.contains("failed to run ffprobe"), "error was: {err}");
        assert!(!err.contains("timed out"), "error was: {err}");
    }

    // --- probe_with_loudness / _strict + loudness field (T1695) ------------
    // Error paths and struct defaults only: attaching real loudness
    // needs a host ffmpeg (editor-core tests never spawn a real
    // binary), so the attach itself is pinned at the field/serde level
    // and the runners on their deterministic probe-leg failures --
    // which fire (missing binary / unspawnable directory) before any
    // loudnorm pass, identically for strict and plain.

    #[test]
    fn loudness_field_defaults_none_and_is_omitted_from_json() {
        // Derived `Default` yields `None` (existing
        // `..Default::default()` constructions unaffected).
        assert_eq!(MediaProbe::default().loudness, None);
        // The pure parsers never attach loudness.
        assert_eq!(parse_ffmpeg_probe(SAMPLE).loudness, None);
        let json_probe = parse_ffprobe_json(
            r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":640,"height":480}]}"#,
        )
        .expect("json probe");
        assert_eq!(json_probe.loudness, None);
        // `skip_serializing_if = "Option::is_none"`: no key at all.
        for probe in [MediaProbe::default(), parse_ffmpeg_probe(SAMPLE)] {
            let json = serde_json::to_string(&probe).expect("probe serializes");
            assert!(!json.contains("loudness"), "json was {json}");
        }
    }

    #[test]
    fn loudness_some_serializes_every_loudnorm_stat() {
        let stats = crate::audio_probe::LoudnormStats {
            input_i: -23.0,
            input_tp: -1.5,
            input_lra: 7.0,
            input_thresh: -33.0,
            target_offset: 0.5,
        };
        let mut probe = MediaProbe::default();
        probe.loudness = Some(stats);
        assert_eq!(probe.loudness, Some(stats));
        let value = serde_json::to_value(&probe).expect("probe serializes");
        // Verbatim snake_case loudnorm keys via the serialize shim.
        assert_eq!(value["loudness"]["input_i"], serde_json::json!(-23.0));
        assert_eq!(value["loudness"]["input_tp"], serde_json::json!(-1.5));
        assert_eq!(value["loudness"]["input_lra"], serde_json::json!(7.0));
        assert_eq!(
            value["loudness"]["input_thresh"],
            serde_json::json!(-33.0)
        );
        assert_eq!(
            value["loudness"]["target_offset"],
            serde_json::json!(0.5)
        );
    }

    #[test]
    fn probe_with_loudness_missing_ffmpeg_err_parity_strict_and_plain() {
        // The probe leg's exists() pre-check fails first (before any
        // spawn or loudnorm pass), deterministically, in both runners.
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1695");
        let input = std::path::Path::new("clip.mp4");
        let strict_err = probe_with_loudness_strict(missing, input)
            .expect_err("missing ffmpeg must fail (strict)");
        let plain_err =
            probe_with_loudness(missing, input).expect_err("missing ffmpeg must fail (plain)");
        let expected = format!("ffmpeg not found: {}", missing.display());
        assert_eq!(strict_err, expected);
        assert_eq!(plain_err, expected);
    }

    #[test]
    fn probe_with_loudness_directory_as_ffmpeg_is_spawn_error_parity() {
        // "." exists, so it passes the exists() pre-check, but a
        // directory cannot be spawned as a program on any platform:
        // both runners surface the probe leg's spawn error, identically.
        let not_a_binary = std::path::Path::new(".");
        let input = std::path::Path::new("clip.mp4");
        let strict_err = probe_with_loudness_strict(not_a_binary, input)
            .expect_err("directory ffmpeg must fail to spawn (strict)");
        let plain_err = probe_with_loudness(not_a_binary, input)
            .expect_err("directory ffmpeg must fail to spawn (plain)");
        assert!(
            strict_err.contains("failed to run ffmpeg"),
            "error was: {strict_err}"
        );
        assert_eq!(plain_err, strict_err);
    }

    // --- colour tags + raw SAR string (T1731, MIGRATION 3.17.4 PARTIAL) -----
    // Stderr token match is documented on `parse_stream_color_info`:
    // slash triple is positional space/primaries/transfer, a lone
    // token is classified by vocabulary (space wins ties). The raw
    // `sample_aspect_ratio` string keeps an explicit square `1:1`
    // while the legacy `f64` field stays omitted when square.

    #[test]
    fn parse_ffmpeg_probe_reads_color_triple_and_raw_sar_string() {
        // HDR10-style triple; the `(avc1 / ...)` fourcc group in the
        // codec field must not be mistaken for colour info.
        let stderr = "Input #0, mov, from 'clip.mkv':\n\
              Duration: 00:00:10.00, start: 0, bitrate: 1 kb/s\n\
              Stream #0:0(eng): Video: hevc (Main 10) (hvc1 / 0x31637668), yuv420p10le(tv, bt2020nc/bt2020/smpte2084), 3840x2160 [SAR 1:1 DAR 16:9], 60 fps, 60 tbr, 90k tbn (default)\n";
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.color_space.as_deref(), Some("bt2020nc"));
        assert_eq!(probe.color_primaries.as_deref(), Some("bt2020"));
        assert_eq!(probe.color_transfer.as_deref(), Some("smpte2084"));
        assert_eq!(probe.sample_aspect_ratio.as_deref(), Some("1:1"));
        assert_eq!(probe.pixel_aspect_ratio, None);

        // Triple with unknown primaries/transfer: space only, and a
        // non-square SAR fills both SAR fields.
        let stderr = "Input #0, mov, from 'clip.mp4':\n\
              Duration: 00:00:10.00, start: 0, bitrate: 1 kb/s\n\
              Stream #0:0: Video: h264 (High), yuv420p(tv, bt709/unknown/unknown, progressive), 720x480 [SAR 8:9 DAR 4:3], 25 fps, 25 tbr, 90k tbn\n";
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.color_space.as_deref(), Some("bt709"));
        assert_eq!(probe.color_primaries, None);
        assert_eq!(probe.color_transfer, None);
        assert_eq!(probe.sample_aspect_ratio.as_deref(), Some("8:9"));
        assert_eq!(probe.pixel_aspect_ratio, Some(8.0 / 9.0));

        // Single-token short form: `bt709` is the colour space and
        // does not imply primaries/transfer.
        let stderr = "Input #0, mov, from 'clip.mov':\n\
              Duration: 00:00:10.00, start: 0, bitrate: 1 kb/s\n\
              Stream #0:0: Video: prores (Proxy), yuv422p10le(tv, bt709, progressive), 1920x1080 [SAR 4:3 DAR 16:9], 25 fps, 25 tbr, 90k tbn\n";
        let probe = parse_ffmpeg_probe(stderr);
        assert_eq!(probe.color_space.as_deref(), Some("bt709"));
        assert_eq!(probe.color_primaries, None);
        assert_eq!(probe.color_transfer, None);
        assert_eq!(probe.sample_aspect_ratio.as_deref(), Some("4:3"));
        assert_eq!(probe.pixel_aspect_ratio, Some(4.0 / 3.0));
    }

    #[test]
    fn parse_ffmpeg_probe_without_color_info_leaves_new_fields_none() {
        // SAMPLE: `(progressive)` only -- no colour token at all;
        // its explicit SAR 1:1 still fills the raw string field.
        let probe = parse_ffmpeg_probe(SAMPLE);
        assert_eq!(probe.color_primaries, None);
        assert_eq!(probe.color_transfer, None);
        assert_eq!(probe.color_space, None);
        assert_eq!(probe.sample_aspect_ratio.as_deref(), Some("1:1"));

        // No SAR bracket either: raw string stays `None`.
        let stderr = "Input #0, mov, from 'clip.mp4':\n\
              Duration: 00:00:01.00, start: 0, bitrate: 1 kb/s\n\
              Stream #0:0: Video: h264 (High), yuv420p, 640x480, 25 fps, 25 tbr, 90k tbn\n";
        let probe = parse_ffmpeg_probe(stderr);
        assert!(probe.has_video);
        assert_eq!(probe.color_primaries, None);
        assert_eq!(probe.color_transfer, None);
        assert_eq!(probe.color_space, None);
        assert_eq!(probe.sample_aspect_ratio, None);
        assert_eq!(probe.pixel_aspect_ratio, None);

        // An attached picture's colour triple never populates the
        // flat fields (the stream is skipped, as before T1731).
        let stderr = "Input #0, mp3, from 'song.mp3':\n\
              Duration: 00:03:00.00, start: 0.025056, bitrate: 128 kb/s\n\
              Stream #0:0: Audio: mp3, 44100 Hz, stereo, fltp, 128 kb/s\n\
              Stream #0:1: Video: mjpeg (Baseline), yuvj420p(pc, bt470bg/unknown/unknown), 500x500 [SAR 1:1 DAR 1:1], 90k tbn (attached pic)\n";
        let probe = parse_ffmpeg_probe(stderr);
        assert!(!probe.has_video);
        assert_eq!(probe.color_primaries, None);
        assert_eq!(probe.color_transfer, None);
        assert_eq!(probe.color_space, None);
        assert_eq!(probe.sample_aspect_ratio, None);
    }

    #[test]
    fn parse_ffprobe_json_reads_color_tags_and_raw_sar_string() {
        // First video stream wins for the flat fields, as for every
        // other flat video field; the second stream is ignored.
        let json = r#"{"streams":[{"index":0,"codec_name":"hevc","codec_type":"video","width":3840,"height":2160,"color_primaries":"bt2020","color_transfer":"smpte2084","color_space":"bt2020nc","sample_aspect_ratio":"8:9"},{"index":1,"codec_name":"h264","codec_type":"video","width":640,"height":480,"color_primaries":"bt709","color_transfer":"bt709","color_space":"bt709","sample_aspect_ratio":"4:3"}]}"#;
        let probe = parse_ffprobe_json(json).expect("HDR colour JSON");
        assert_eq!(probe.color_primaries.as_deref(), Some("bt2020"));
        assert_eq!(probe.color_transfer.as_deref(), Some("smpte2084"));
        assert_eq!(probe.color_space.as_deref(), Some("bt2020nc"));
        assert_eq!(probe.sample_aspect_ratio.as_deref(), Some("8:9"));
        assert_eq!(probe.pixel_aspect_ratio, Some(8.0 / 9.0));

        // `"unknown"`/`"unspecified"` tags -> `None`; explicit
        // square SAR kept raw, `f64` still omitted.
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":640,"height":480,"color_primaries":"unknown","color_transfer":"unspecified","color_space":"bt709","sample_aspect_ratio":"1:1"}]}"#;
        let probe = parse_ffprobe_json(json).expect("unknown colour JSON");
        assert_eq!(probe.color_primaries, None);
        assert_eq!(probe.color_transfer, None);
        assert_eq!(probe.color_space.as_deref(), Some("bt709"));
        assert_eq!(probe.sample_aspect_ratio.as_deref(), Some("1:1"));
        assert_eq!(probe.pixel_aspect_ratio, None);

        // Direct strings are trimmed; empty / non-string tags and
        // the unknown SAR `"0:1"` stay `None` (never fatal).
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":640,"height":480,"color_primaries":" bt709 ","color_transfer":"","color_space":709,"sample_aspect_ratio":"0:1"}]}"#;
        let probe = parse_ffprobe_json(json).expect("junk colour JSON");
        assert_eq!(probe.color_primaries.as_deref(), Some("bt709"));
        assert_eq!(probe.color_transfer, None);
        assert_eq!(probe.color_space, None);
        assert_eq!(probe.sample_aspect_ratio, None);
        assert_eq!(probe.pixel_aspect_ratio, None);
    }

    #[test]
    fn parse_ffprobe_json_without_color_or_sar_fields_leaves_them_none() {
        let json = r#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video","width":640,"height":480}]}"#;
        let probe = parse_ffprobe_json(json).expect("bare video JSON");
        assert!(probe.has_video);
        assert_eq!(probe.color_primaries, None);
        assert_eq!(probe.color_transfer, None);
        assert_eq!(probe.color_space, None);
        assert_eq!(probe.sample_aspect_ratio, None);
        assert_eq!(probe.pixel_aspect_ratio, None);
    }

    #[test]
    fn media_probe_serde_roundtrip_and_legacy_json_defaults_new_fields_none() {
        // Present values serialize under camelCase keys and roundtrip.
        let stats = crate::audio_probe::LoudnormStats {
            input_i: -23.0,
            input_tp: -1.5,
            input_lra: 7.0,
            input_thresh: -33.0,
            target_offset: 0.5,
        };
        let mut probe = parse_ffprobe_json(
            r#"{"streams":[{"codec_type":"video","codec_name":"hevc","width":3840,"height":2160,"color_primaries":"bt2020","color_transfer":"smpte2084","color_space":"bt2020nc","sample_aspect_ratio":"8:9"}]}"#,
        )
        .expect("colour JSON probe");
        probe.loudness = Some(stats);
        let value = serde_json::to_value(&probe).expect("probe serializes");
        assert_eq!(value["colorPrimaries"], serde_json::json!("bt2020"));
        assert_eq!(value["colorTransfer"], serde_json::json!("smpte2084"));
        assert_eq!(value["colorSpace"], serde_json::json!("bt2020nc"));
        assert_eq!(value["sampleAspectRatio"], serde_json::json!("8:9"));
        let back: MediaProbe = serde_json::from_value(value).expect("probe roundtrips");
        assert_eq!(back.color_primaries.as_deref(), Some("bt2020"));
        assert_eq!(back.color_transfer.as_deref(), Some("smpte2084"));
        assert_eq!(back.color_space.as_deref(), Some("bt2020nc"));
        assert_eq!(back.sample_aspect_ratio.as_deref(), Some("8:9"));
        assert_eq!(back.pixel_aspect_ratio, Some(8.0 / 9.0));
        assert_eq!(back.loudness, Some(stats));

        // `None` fields are omitted from JSON entirely, and the
        // resulting shape deserializes back to `None`s.
        let json = serde_json::to_string(&MediaProbe::default()).expect("default serializes");
        for key in [
            "colorPrimaries",
            "colorTransfer",
            "colorSpace",
            "sampleAspectRatio",
            "loudness",
        ] {
            assert!(!json.contains(key), "json was {json}");
        }
        let back: MediaProbe = serde_json::from_str(&json).expect("default roundtrips");
        assert_eq!(back.color_primaries, None);
        assert_eq!(back.color_transfer, None);
        assert_eq!(back.color_space, None);
        assert_eq!(back.sample_aspect_ratio, None);
        assert_eq!(back.loudness, None);

        // Legacy JSON in the pre-T1731 serialized shape (none of
        // the new keys, no `loudness`, audio entry without
        // `language`/`tags`) deserializes with `None` defaults.
        let legacy = r#"{"duration":83.45,"width":1920,"height":1080,"frameRate":25.0,"videoCodec":"h264","hasVideo":true,"hasAudio":true,"audioStreams":[{"index":1,"codec":"aac","channels":2,"sampleRate":48000}]}"#;
        let back: MediaProbe = serde_json::from_str(legacy).expect("legacy probe JSON");
        assert_eq!(back.duration, Some(83.45));
        assert_eq!(back.color_primaries, None);
        assert_eq!(back.color_transfer, None);
        assert_eq!(back.color_space, None);
        assert_eq!(back.sample_aspect_ratio, None);
        assert_eq!(back.pixel_aspect_ratio, None);
        assert_eq!(back.loudness, None);
        assert_eq!(back.audio_streams[0].language, None);
        assert_eq!(back.audio_streams[0].tags, StreamTags::default());
    }

    #[test]
    fn sibling_ffprobe_path_table() {
        // Pure `with_file_name` arithmetic (no filesystem access): the
        // directory is untouched and the file stem is wholly replaced
        // by `ffprobe`, preserving the input's final extension verbatim
        // (case included) on every platform -- so `foo/ffmpeg.exe`
        // constructed on Unix still yields `foo/ffprobe.exe`.
        for (input, expected) in [
            ("foo/ffmpeg.exe", "foo/ffprobe.exe"),
            ("foo/ffmpeg.EXE", "foo/ffprobe.EXE"),
            // Only the final extension is preserved.
            ("foo/ffmpeg.tar.gz", "foo/ffprobe.gz"),
            ("a/b/ffmpeg.exe", "a/b/ffprobe.exe"),
            // A bare name stays bare: no directory is invented.
            ("ffmpeg.exe", "ffprobe.exe"),
        ] {
            assert_eq!(
                sibling_ffprobe_path(std::path::Path::new(input)),
                std::path::Path::new(expected),
                "{input}"
            );
        }

        // No extension to preserve: the platform suffix applies via
        // `cfg!(windows)` -- `ffprobe.exe` on Windows, bare `ffprobe`
        // elsewhere -- mirroring the shells' sibling convention.
        let plain_expected = if cfg!(windows) {
            "foo/ffprobe.exe"
        } else {
            "foo/ffprobe"
        };
        assert_eq!(
            sibling_ffprobe_path(std::path::Path::new("foo/ffmpeg")),
            std::path::Path::new(plain_expected)
        );
        let bare_expected = if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" };
        assert_eq!(
            sibling_ffprobe_path(std::path::Path::new("ffmpeg")),
            std::path::Path::new(bare_expected)
        );
    }

    #[cfg(windows)]
    #[test]
    fn sibling_ffprobe_path_windows_extensionless_name_is_exe() {
        assert_eq!(
            sibling_ffprobe_path(std::path::Path::new("foo/ffmpeg")),
            std::path::Path::new("foo/ffprobe.exe")
        );
        assert_eq!(
            sibling_ffprobe_path(std::path::Path::new("foo/ffmpeg.exe")),
            std::path::Path::new("foo/ffprobe.exe")
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn sibling_ffprobe_path_unix_extensionless_name_is_bare() {
        assert_eq!(
            sibling_ffprobe_path(std::path::Path::new("foo/ffmpeg")),
            std::path::Path::new("foo/ffprobe")
        );
        // ...while an explicitly `.exe`-suffixed input still dictates
        // its sibling's suffix (extension preservation, table test).
        assert_eq!(
            sibling_ffprobe_path(std::path::Path::new("foo/ffmpeg.exe")),
            std::path::Path::new("foo/ffprobe.exe")
        );
    }
}
