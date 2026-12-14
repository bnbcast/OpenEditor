//! Pure audio layout/channel parsers (Wave 2 `editor-core` extraction, T626):
//! copied from `apps/desktop-tauri/src-tauri/src/commands/export_probe.rs`
//! (`parse_audio_stream_line` and `channel_count`, with their private
//! helpers `read_word` / `skip_ws` / `find_depth0_comma` /
//! `parse_stream_bitrate_kbps` and `ParsedAudioStream`).
//!
//! ONLY pure text functions here: no process spawn, no `AppHandle`, no I/O.
//! The desktop-tauri copy in `export_probe.rs` is intentionally untouched
//! this wave (wiring deferred); this duplication is tracked and should be
//! collapsed when desktop-tauri delegates to this crate.
//!
//! Visibility exception to the verbatim copy: `ParsedAudioStream` (and its
//! fields), `parse_audio_stream_line` and `channel_count` are `pub` here
//! (private `fn`/`struct` in export_probe.rs) so shells and tests can call
//! the named parsers directly; all helper bodies are identical.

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
}
