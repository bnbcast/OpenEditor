//! Pure concat-join argv builder (SEGMENTS-JOIN-AUDIT §7 extraction, T1349):
//! one shared builder for the two diverged desktop-tauri segment joins --
//! A (`segments::segment_join` / `run_join`, video-only) and B
//! (`export_segments::export_segments_join` / `run_export_segments_join`,
//! full-featured) -- copied here from B's inline assembly in
//! `apps/desktop-tauri/src-tauri/src/commands/export_segments.rs`
//! (`run_export_segments_join`, `join_concat_list`, `join_is_hevc`,
//! `join_audio_bitrate_kbps`, `join_chapters_metadata`,
//! `video_track_timescale` / `exact_frame_rate`) and A's static argv in
//! `segments.rs` (`run_join`). The desktop-tauri copies are intentionally
//! untouched this wave (no tauri/native wiring): shells keep segment
//! discovery, list/chapters file writing, WAV finalization and the
//! `has_audio` decision, ffmpeg resolution, spawn/poll/cancel, events and
//! result structs (§7.5); this module is argv assembly only -- no spawn,
//! no fs, no env, no session types.
//!
//! Pinned argv (§7.3, B's current order verbatim):
//!
//! ```text
//! -y -f concat -safe 0 -i <concat_list_path>                     (input 0)
//! [+ -i <wav_path>]                                              iff wav_path
//! [+ -f ffmetadata -i <chapters_path>]                           iff chapters_path
//! -map 0:v:0 [+ -map <wav>:a:0]                                  wav input, iff wav_path
//! -c:v copy
//! [+ -tag:v hvc1]                                                iff tag_hvc1
//! [+ -c:a pcm_s24le]                                             iff wav && prores
//! [+ -c:a aac [+ -b:a <clamped>k]]                               iff wav && !prores
//! [+ -map_chapters <index>]                                      index = 2 if wav else 1
//! [+ -video_track_timescale <n>]                                 iff Some
//! [+ -movflags +faststart]                                       iff faststart
//! -progress pipe:2 <output_path>
//! ```
//!
//! Input indices are computed from the inputs actually emitted (a
//! `next_index` counter incremented per `-i`), not hardcoded, so the
//! chapters index stays correct for every wav/chapters combination today
//! (`2` with audio, `1` without, exactly B's `:2143` rule) and a future
//! caption-inputs field could slot in without breaking it. No caption,
//! Dolby or timecode fields are added here (§7.3: extension points only).
//!
//! Profiles (§7.4): [`concat_avatar_a`] reproduces A byte-for-byte
//! (video-only, `video_track_timescale: None`, `faststart: true`);
//! [`concat_avatar_b`] reproduces B (timescale always `Some`, derived
//! from the caller's frame rate via [`video_track_timescale`]). B with
//! `wav_path: None, chapters_path: None, tag_hvc1: false` differs from A
//! only by the always-present timescale pair.
//!
//! Deliberately NOT implemented (§7.8 deferred changes -- each is an
//! argv/output change needing its own test, none is done here):
//!
//! - Byte-append for non-ProRes `.ts` segments (Electron
//!   `segment-session.ts`) vs the concat demuxer used by both A and B
//!   (audit bug B9) -- needs an ffprobe boundary-frame integration test.
//! - Format-gating `hvc1` / timescale / `movflags` to mp4/mov outputs
//!   (B2), and the hevc-detection false positive via encoder name (B3).
//!   Both legacy joins emit those args ungated; preserved byte-for-byte.
//! - `-protocol_whitelist file,pipe` before every `-i` (T1108 §7
//!   convention for new builders) -- not emitted here, matching A and B.
//! - Electron assemble inputs B never ported: Dolby/smart-audio copy,
//!   caption inputs, MOV start timecode (`buildAssembleArgs`).
//! - B5 (`chapters.ffmeta` cleanup on the join error path) and B7
//!   (zero-length-audio vs never-ran-audio signal) -- shell-side concerns;
//!   this pure builder owns no files and decides neither.
//!
//! Audit ambiguities, and the behaviour chosen here (§7.2 vs the T1349
//! task brief):
//!
//! - Path fields are owned `String` / `Option<String>` and
//!   [`build_concat_join_args`] returns `Vec<String>`, per the task brief,
//!   instead of the audit sketch's `&'a str` fields and
//!   `Result<Vec<String>, String>`. Consequence: the sketch's
//!   "Err only for empty `concat_list_path` / `output_path`" is NOT
//!   reproduced -- empty paths are emitted verbatim as argv elements.
//!   Both shells pre-check emptiness before their join today (A rejects
//!   an empty output, B resolves a non-empty trimmed output), so this
//!   changes nothing for valid inputs; shells keep those pre-checks.
//! - `audio_bitrate_kbps` follows the audit field spec exactly:
//!   `Option<f64>` *raw* kbps. The builder applies B's current rule
//!   (finite and `> 0`, round, clamp 32..512; `None`/non-positive/
//!   non-finite => no `-b:a`, preserving bug B4's current behaviour where
//!   `0` means ffmpeg's default rather than Electron's `32k`). The
//!   start -> settings -> `audioSettings.bitrate` JSON precedence stays
//!   shell-side (§7.5), so B's `:2764` bitrate test is ported here as
//!   raw-value -> clamped-argv assertions, not as a JSON reader.
//! - `video_track_timescale` follows the audit spec: `Option<u64>` on
//!   the spec (`None` = A's argv, `Some(_)` = B's always-present pair),
//!   computed by the [`video_track_timescale`] helper from an `f64` fps.
//! - [`concat_avatar_b`] takes the frame rate (`f64`), not a precomputed
//!   timescale, so the §7.4 B rule "always `Some(video_track_timescale(fps))`"
//!   is enforced by construction rather than by caller discipline.
//! - [`join_is_hevc`] keeps B's exact case handling: the codec match is
//!   case-sensitive (`"hevc" | "h265"` verbatim) because B's shell
//!   lowercases the codec first (audit §7.2: "case-insensitive at the
//!   shell"); the encoder name is lowercased inside, as in B. Callers
//!   must pass an already-lowercased codec, matching B's call site.
//! - [`validated_chapters_metadata`] likewise expects the shell-normalized
//!   (lowercased) format string, exactly as B's `join_chapters_metadata`
//!   receives it; `None` (unknown format) still validates.
//! - B8/T1502: the NTSC table below ([`NTSC_RATES`]) is the canonical
//!   `u64` table, shared by `join_args` (its own [`exact_frame_rate`],
//!   `pub` for the Tauri `export_segments` dedupe follow-up) and
//!   `export_args` (which converts it to `f64` pairs but keeps its
//!   own distinct fallback -- see `export_args::exact_frame_rate`).

/// Everything [`build_concat_join_args`] needs, as plain owned scalars
/// (audit §7.2 field spec, with the task brief's owned-`String` fields;
/// see the module docs for the two deviations that implies).
#[derive(Debug, Clone, PartialEq)]
pub struct ConcatJoinSpec {
    /// Caller-written concat-demuxer list file (argv input 0).
    pub concat_list_path: String,
    /// Session WAV path. `Some` iff the caller has decided audio is muxed
    /// (B: finished WAV longer than its 44-byte header; A: always `None`).
    pub wav_path: Option<String>,
    /// Caller-written ffmetadata chapters file, already validated +
    /// format-gated by [`validated_chapters_metadata`]. `None` = no chapters.
    pub chapters_path: Option<String>,
    /// Output path, emitted last (after `-progress pipe:2`).
    pub output_path: String,
    /// `true` => `-tag:v hvc1` (shell-computed via [`join_is_hevc`],
    /// not gated on the output format -- §7.8/B2, preserved as-is).
    pub tag_hvc1: bool,
    /// ProRes audio is `pcm_s24le`; otherwise AAC. Irrelevant without a WAV.
    pub prores: bool,
    /// Raw resolved kbps (shell reads start/settings precedence from JSON).
    /// Builder applies B's current rule: finite and `> 0`, round, clamp
    /// 32..512; `None`/non-positive/non-finite => no `-b:a` (preserves
    /// B4's current behaviour).
    pub audio_bitrate_kbps: Option<f64>,
    /// `Some(video_track_timescale(fps))` reproduces B (always present);
    /// `None` reproduces A byte-for-byte.
    pub video_track_timescale: Option<u64>,
    /// Both legacy joins pass `true`. Field exists so a future
    /// format-gated caller (§7.8/B2) need not fork the builder.
    pub faststart: bool,
}

/// B's clamped AAC bitrate for a raw resolved value: `Some` only for a
/// finite, positive rate, rounded then clamped to 32..512 kbps (B's
/// `join_audio_bitrate_kbps` tail; `0` -> `None`, audit bug B4 preserved).
fn clamped_audio_bitrate_kbps(raw: Option<f64>) -> Option<u64> {
    raw.filter(|kbps| kbps.is_finite() && *kbps > 0.0)
        .map(|kbps| kbps.round().clamp(32.0, 512.0) as u64)
}

/// Exact superset argv (pinned algorithm in the module docs). Pure: the
/// same spec always yields the same argv, for every wav/chapters
/// combination, with input indices computed from the inputs emitted.
/// Empty path fields are emitted verbatim (see the module docs on the
/// `Result` deviation); both legacy shells pre-check emptiness upstream.
pub fn build_concat_join_args(spec: &ConcatJoinSpec) -> Vec<String> {
    let mut args: Vec<String> = [
        "-y", "-f", "concat", "-safe", "0", "-i", spec.concat_list_path.as_str(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    // Input 0 is the concat list; each further `-i` takes the next index.
    let mut next_index: usize = 1;
    let wav_index: Option<usize> = spec.wav_path.as_ref().map(|wav| {
        let index = next_index;
        next_index += 1;
        args.push("-i".to_string());
        args.push(wav.clone());
        index
    });
    let chapters_index: Option<usize> = spec.chapters_path.as_ref().map(|path| {
        let index = next_index;
        next_index += 1;
        args.extend([
            "-f".to_string(),
            "ffmetadata".to_string(),
            "-i".to_string(),
            path.clone(),
        ]);
        index
    });
    // Maps come after every `-i` (B's order): video always, audio iff a
    // WAV input was emitted (today always input 1; computed, not assumed).
    args.extend(["-map".to_string(), "0:v:0".to_string()]);
    if let Some(index) = wav_index {
        args.extend(["-map".to_string(), format!("{index}:a:0")]);
    }
    args.extend(["-c:v".to_string(), "copy".to_string()]);
    if spec.tag_hvc1 {
        args.extend(["-tag:v".to_string(), "hvc1".to_string()]);
    }
    if wav_index.is_some() {
        if spec.prores {
            // Electron: ProRes outputs carry `pcm_s24le` audio (no `-b:a`).
            args.extend(["-c:a".to_string(), "pcm_s24le".to_string()]);
        } else {
            // The session WAV is re-encoded to AAC, never copied (T448).
            args.extend(["-c:a".to_string(), "aac".to_string()]);
            if let Some(kbps) = clamped_audio_bitrate_kbps(spec.audio_bitrate_kbps) {
                args.extend(["-b:a".to_string(), format!("{kbps}k")]);
            }
        }
    }
    if let Some(index) = chapters_index {
        args.extend(["-map_chapters".to_string(), index.to_string()]);
    }
    if let Some(timescale) = spec.video_track_timescale {
        args.extend([
            "-video_track_timescale".to_string(),
            timescale.to_string(),
        ]);
    }
    if spec.faststart {
        args.extend(["-movflags".to_string(), "+faststart".to_string()]);
    }
    args.extend([
        "-progress".to_string(),
        "pipe:2".to_string(),
        spec.output_path.clone(),
    ]);
    args
}

/// A-profile spec (§7.4): `segments::segment_join`'s video-only join --
/// no WAV, no chapters, no `hvc1` tag, no timescale; `faststart` on.
/// Feeding this to [`build_concat_join_args`] reproduces A's static argv
/// (`-y -f concat -safe 0 -i <list> -map 0:v:0 -c:v copy
/// -movflags +faststart -progress pipe:2 <output>`) byte-for-byte.
pub fn concat_avatar_a(concat_list_path: String, output_path: String) -> ConcatJoinSpec {
    ConcatJoinSpec {
        concat_list_path,
        wav_path: None,
        chapters_path: None,
        output_path,
        tag_hvc1: false,
        prores: false,
        audio_bitrate_kbps: None,
        video_track_timescale: None,
        faststart: true,
    }
}

/// B-profile spec (§7.4): `export_segments_join`'s full-featured join.
/// The shell supplies the already-decided inputs (WAV iff `has_audio`,
/// chapters iff validated, `tag_hvc1` via [`join_is_hevc`], raw bitrate
/// from its JSON precedence); the timescale is always
/// `Some(video_track_timescale(frame_rate))` -- even for B's video-only
/// fallback -- and `faststart` is on, exactly as B emits today.
pub fn concat_avatar_b(
    concat_list_path: String,
    wav_path: Option<String>,
    chapters_path: Option<String>,
    output_path: String,
    tag_hvc1: bool,
    prores: bool,
    audio_bitrate_kbps: Option<f64>,
    frame_rate: f64,
) -> ConcatJoinSpec {
    ConcatJoinSpec {
        concat_list_path,
        wav_path,
        chapters_path,
        output_path,
        tag_hvc1,
        prores,
        audio_bitrate_kbps,
        video_track_timescale: Some(video_track_timescale(frame_rate)),
        faststart: true,
    }
}

/// Concat-demuxer list content (Electron `concatListFor`; B's
/// `join_concat_list` / A's `concat_list_for`): `file '<path>'` per
/// entry with single quotes escaped as `'\''`, one trailing newline per
/// line; `""` for empty input. B's shell converts its `PathBuf` segment
/// files via `to_string_lossy` before calling -- the exact conversion
/// B's `join_concat_list` already did internally (audit §7.2 path note).
pub fn concat_list_content(files: &[String]) -> String {
    let mut list = String::new();
    for file in files {
        list.push_str(&format!("file '{}'\n", file.replace('\'', "'\\''")));
    }
    list
}

/// Canonical NTSC rate table (T1502): the exact `n/1001` rationals both
/// frame-rate helpers recognise, in recognition order. This is the single
/// source of truth -- `export_args::exact_frame_rate` iterates this table
/// (converting each pair to `f64`) instead of keeping its own copy, so
/// the two copies cannot drift; each helper still applies its own
/// fallback for non-NTSC rates.
pub const NTSC_RATES: [(u64, u64); 5] = [
    (24000, 1001),
    (30000, 1001),
    (60000, 1001),
    (120000, 1001),
    (48000, 1001),
];

/// Port of `exactFrameRate` (smart-export.ts) as B has it (`u64` pairs):
/// NTSC rates are recognised exactly (`n*1000/1001`, tolerance 0.005),
/// integers stay integers, anything else is thousandths.
///
/// Public for the Tauri shell dedupe consumer: `export_segments` in
/// `apps/desktop-tauri` carries a local copy of this helper; the
/// follow-up deletes that local copy in favour of this one.
pub fn exact_frame_rate(fps: f64) -> (u64, u64) {
    for &(num, den) in &NTSC_RATES {
        if (fps - num as f64 / den as f64).abs() < 0.005 {
            return (num, den);
        }
    }
    if fps.fract() == 0.0 && fps > 0.0 {
        (fps as u64, 1)
    } else {
        ((fps * 1000.0).round() as u64, 1000)
    }
}

/// Port of `videoTrackTimescale` (smart-export.ts; B's `:1928`): an
/// MP4/MOV track timescale in which every frame duration is a whole
/// number of ticks (30 fps -> 30000, 30000/1001 -> 30000, 23.976 ->
/// 24000). Falls back to 30000 for a non-positive/non-finite rate
/// (sessions always derive a positive rate, so this only guards
/// hand-built specs).
pub fn video_track_timescale(fps: f64) -> u64 {
    if !fps.is_finite() || fps <= 0.0 {
        return 30_000;
    }
    let (num, den) = exact_frame_rate(fps);
    if den == 1 {
        num.saturating_mul(1000)
    } else {
        num
    }
}

/// B's `join_is_hevc` detection, moved verbatim: the codec spells
/// `hevc`/`h265` (case-sensitive here -- B's shell lowercases the codec
/// before calling), or the encoder name (lowercased) contains `hevc`
/// or `265`. The encoder OR is B3's known false-positive shape,
/// preserved byte-for-byte (§7.8).
pub fn join_is_hevc(codec: Option<&str>, encoder: &str) -> bool {
    if matches!(codec, Some("hevc" | "h265")) {
        return true;
    }
    let encoder = encoder.to_ascii_lowercase();
    encoder.contains("hevc") || encoder.contains("265")
}

/// B's chapters gate (`join_chapters_metadata`) as a pure text check:
/// `Some(text)` iff `text` is present, at most 256 KiB, starts with
/// `;FFMETADATA1\n`, and `format` is `None` (unknown) or `mp4`/`mov`
/// (the format is expected shell-normalized to lowercase, as at B's
/// call site). Invalid/absent text yields `None` -- chapters are
/// dropped, not an error. The shell still owns extracting the raw
/// string from `start.chaptersMetadata` and writing the file.
pub fn validated_chapters_metadata<'a>(
    text: Option<&'a str>,
    format: Option<&str>,
) -> Option<&'a str> {
    if let Some(format) = format {
        if format != "mp4" && format != "mov" {
            return None;
        }
    }
    let text = text?;
    if text.len() > 262_144 || !text.starts_with(";FFMETADATA1\n") {
        return None;
    }
    Some(text)
}

// ---------------------------------------------------------------------------
// Tests: golden argv matrix (audit §7.7). The B helper tests port
// `export_segments.rs` `:2607` (list escaping), `:2737` (timescale),
// `:2752` (hevc), `:2764` (bitrate) and `:2781` (chapters) with their
// fixtures; the bitrate/chapters ports are adapted to this module's
// raw-scalar/text inputs (JSON precedence and raw extraction stay
// shell-side, §7.5). The A golden pins `segments.rs` `run_join`'s static
// argv verbatim, and the four wav x chapters argvs pin B's input indices
// (`-map_chapters 1` vs `2`) -- combinational goldens B has today only
// implicitly. Scan sort (`:2620`) stays shell-side and is not ported.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// Hand-built spec with B-shaped defaults (session concat list,
    /// 30 fps timescale); tests mutate the fields they exercise.
    fn spec() -> ConcatJoinSpec {
        ConcatJoinSpec {
            concat_list_path: "/session/concat.txt".to_string(),
            wav_path: None,
            chapters_path: None,
            output_path: "/exports/final.mp4".to_string(),
            tag_hvc1: false,
            prores: false,
            audio_bitrate_kbps: None,
            video_track_timescale: Some(30_000),
            faststart: true,
        }
    }

    fn with_wav() -> ConcatJoinSpec {
        let mut s = spec();
        s.wav_path = Some("/session/audio.wav".to_string());
        s
    }

    #[test]
    fn concat_list_content_escapes_single_quotes() {
        // Port of export_segments.rs:2607 (`join_concat_list_escapes_single_quotes`).
        let files = strings(&[
            r"C:\sessions\a'b\segment-0000.ts",
            r"C:\sessions\a'b\segment-0001.ts",
        ]);
        assert_eq!(
            concat_list_content(&files),
            "file 'C:\\sessions\\a'\\''b\\segment-0000.ts'\n\
             file 'C:\\sessions\\a'\\''b\\segment-0001.ts'\n"
        );
        assert_eq!(concat_list_content(&[]), "");
    }

    #[test]
    fn video_track_timescale_matches_ntsc_table() {
        // Port of export_segments.rs:2737 (`join_timescale_matches_video_track_timescale`).
        assert_eq!(video_track_timescale(30.0), 30_000);
        assert_eq!(video_track_timescale(25.0), 25_000);
        assert_eq!(video_track_timescale(30000.0 / 1001.0), 30_000);
        assert_eq!(video_track_timescale(29.97), 30_000);
        assert_eq!(video_track_timescale(24000.0 / 1001.0), 24_000);
        assert_eq!(video_track_timescale(23.976), 24_000);
        assert_eq!(video_track_timescale(60000.0 / 1001.0), 60_000);
        // Non-positive / non-finite guard.
        assert_eq!(video_track_timescale(0.0), 30_000);
        assert_eq!(video_track_timescale(f64::NAN), 30_000);
        assert_eq!(video_track_timescale(f64::INFINITY), 30_000);
        assert_eq!(video_track_timescale(-24.0), 30_000);
    }

    #[test]
    fn join_is_hevc_covers_codec_and_encoder_names() {
        // Port of export_segments.rs:2752 (`join_hevc_detection_covers_codec_and_encoder_names`).
        assert!(join_is_hevc(Some("hevc"), "libx264"));
        assert!(join_is_hevc(Some("h265"), "libx264"));
        assert!(join_is_hevc(Some("h264"), "libx265"));
        assert!(join_is_hevc(None, "hevc_nvenc"));
        assert!(!join_is_hevc(Some("h264"), "libx264"));
        assert!(!join_is_hevc(Some("prores"), "prores_ks"));
        assert!(!join_is_hevc(None, ""));
    }

    #[test]
    fn audio_bitrate_clamps_like_b_in_argv() {
        // Port of export_segments.rs:2764 (`join_audio_bitrate_clamps_like_electron`),
        // adapted: B resolved start -> settings -> audioSettings.bitrate
        // from JSON and clamped shell-side; here the raw resolved value
        // is the spec field and the builder clamps. 192 was B's start-field
        // value, 128 its audioSettings fallback -- both are raw inputs here.
        let bitrate_arg = |raw: Option<f64>| -> Option<String> {
            let mut s = with_wav();
            s.audio_bitrate_kbps = raw;
            let args = build_concat_join_args(&s);
            let pos = args.iter().position(|a| a == "-b:a")?;
            Some(args[pos + 1].clone())
        };
        assert_eq!(bitrate_arg(Some(192.0)).as_deref(), Some("192k"));
        assert_eq!(bitrate_arg(Some(128.0)).as_deref(), Some("128k"));
        assert_eq!(bitrate_arg(Some(1000.0)).as_deref(), Some("512k"));
        assert_eq!(bitrate_arg(Some(10.0)).as_deref(), Some("32k"));
        // B4 preserved: 0 (and any non-positive/non-finite) -> no `-b:a`.
        assert_eq!(bitrate_arg(Some(0.0)), None);
        assert_eq!(bitrate_arg(Some(-1.0)), None);
        assert_eq!(bitrate_arg(Some(f64::NAN)), None);
        assert_eq!(bitrate_arg(Some(f64::INFINITY)), None);
        assert_eq!(bitrate_arg(None), None);
        // B rounds before clamping.
        assert_eq!(bitrate_arg(Some(191.6)).as_deref(), Some("192k"));
    }

    #[test]
    fn validated_chapters_metadata_matches_b_gate() {
        // Port of export_segments.rs:2781 (`join_chapters_metadata_validates_like_electron`),
        // adapted to the audit's text-level signature (B read the raw
        // string out of `start.chaptersMetadata`; that stays shell-side).
        let good = ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1000\ntitle=Intro\n";
        assert_eq!(validated_chapters_metadata(Some(good), Some("mp4")), Some(good));
        assert_eq!(validated_chapters_metadata(Some(good), Some("mov")), Some(good));
        assert_eq!(validated_chapters_metadata(Some(good), Some("webm")), None);
        assert_eq!(validated_chapters_metadata(Some(good), None), Some(good));
        assert_eq!(validated_chapters_metadata(Some("not ffmetadata"), Some("mp4")), None);
        // Header without the trailing newline is not ffmetadata text.
        assert_eq!(validated_chapters_metadata(Some(";FFMETADATA1"), Some("mp4")), None);
        assert_eq!(validated_chapters_metadata(None, Some("mp4")), None);
        // Over the 256 KiB cap is dropped, not an error.
        let oversized = format!(";FFMETADATA1\n{}", "x".repeat(262_144));
        assert_eq!(validated_chapters_metadata(Some(&oversized), Some("mp4")), None);
    }

    #[test]
    fn avatar_a_reproduces_segments_join_argv_verbatim() {
        // Golden from segments.rs `run_join`'s one static `vec!` (audit §3A):
        // `-y -f concat -safe 0 -i <list> -map 0:v:0 -c:v copy
        //  -movflags +faststart -progress pipe:2 <output>`.
        let s = concat_avatar_a("list.txt".to_string(), "out.mp4".to_string());
        assert_eq!(s.wav_path, None);
        assert_eq!(s.chapters_path, None);
        assert!(!s.tag_hvc1);
        assert!(!s.prores);
        assert_eq!(s.audio_bitrate_kbps, None);
        assert_eq!(s.video_track_timescale, None);
        assert!(s.faststart);
        assert_eq!(
            build_concat_join_args(&s),
            strings(&[
                "-y", "-f", "concat", "-safe", "0", "-i", "list.txt", "-map", "0:v:0",
                "-c:v", "copy", "-movflags", "+faststart", "-progress", "pipe:2", "out.mp4",
            ])
        );
    }

    #[test]
    fn b_matrix_no_wav_no_chapters() {
        // B video-only fallback: timescale still always present.
        assert_eq!(
            build_concat_join_args(&spec()),
            strings(&[
                "-y", "-f", "concat", "-safe", "0", "-i", "/session/concat.txt", "-map",
                "0:v:0", "-c:v", "copy", "-video_track_timescale", "30000", "-movflags",
                "+faststart", "-progress", "pipe:2", "/exports/final.mp4",
            ])
        );
    }

    #[test]
    fn b_matrix_wav_no_chapters() {
        assert_eq!(
            build_concat_join_args(&with_wav()),
            strings(&[
                "-y", "-f", "concat", "-safe", "0", "-i", "/session/concat.txt", "-i",
                "/session/audio.wav", "-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy",
                "-c:a", "aac", "-video_track_timescale", "30000", "-movflags", "+faststart",
                "-progress", "pipe:2", "/exports/final.mp4",
            ])
        );
    }

    #[test]
    fn b_matrix_no_wav_chapters_is_input_1() {
        let mut s = spec();
        s.chapters_path = Some("/session/chapters.ffmeta".to_string());
        assert_eq!(
            build_concat_join_args(&s),
            strings(&[
                "-y", "-f", "concat", "-safe", "0", "-i", "/session/concat.txt", "-f",
                "ffmetadata", "-i", "/session/chapters.ffmeta", "-map", "0:v:0", "-c:v",
                "copy", "-map_chapters", "1", "-video_track_timescale", "30000", "-movflags",
                "+faststart", "-progress", "pipe:2", "/exports/final.mp4",
            ])
        );
    }

    #[test]
    fn b_matrix_wav_and_chapters_is_input_2() {
        let mut s = with_wav();
        s.chapters_path = Some("/session/chapters.ffmeta".to_string());
        assert_eq!(
            build_concat_join_args(&s),
            strings(&[
                "-y", "-f", "concat", "-safe", "0", "-i", "/session/concat.txt", "-i",
                "/session/audio.wav", "-f", "ffmetadata", "-i", "/session/chapters.ffmeta",
                "-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy", "-c:a", "aac",
                "-map_chapters", "2", "-video_track_timescale", "30000", "-movflags",
                "+faststart", "-progress", "pipe:2", "/exports/final.mp4",
            ])
        );
    }

    #[test]
    fn b_prores_branch_uses_pcm_and_no_bitrate() {
        // ProRes: `pcm_s24le` audio, and a raw bitrate is ignored (B emits
        // `-b:a` only on the AAC branch).
        let mut s = with_wav();
        s.prores = true;
        s.audio_bitrate_kbps = Some(192.0);
        s.tag_hvc1 = true;
        assert_eq!(
            build_concat_join_args(&s),
            strings(&[
                "-y", "-f", "concat", "-safe", "0", "-i", "/session/concat.txt", "-i",
                "/session/audio.wav", "-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy",
                "-tag:v", "hvc1", "-c:a", "pcm_s24le", "-video_track_timescale", "30000",
                "-movflags", "+faststart", "-progress", "pipe:2", "/exports/final.mp4",
            ])
        );
        // `prores` without a WAV emits no audio codec at all (the audio
        // branch is gated on the WAV input, as in B).
        let mut video_only = spec();
        video_only.prores = true;
        let args = build_concat_join_args(&video_only);
        assert!(!args.iter().any(|a| a == "-c:a"), "{args:?}");
    }

    #[test]
    fn b_hevc_and_bitrate_branch_order() {
        // `-tag:v hvc1` sits between `-c:v copy` and the audio codec;
        // the clamped bitrate follows `-c:a aac` (B's exact order).
        let mut s = with_wav();
        s.tag_hvc1 = true;
        s.audio_bitrate_kbps = Some(1000.0);
        assert_eq!(
            build_concat_join_args(&s),
            strings(&[
                "-y", "-f", "concat", "-safe", "0", "-i", "/session/concat.txt", "-i",
                "/session/audio.wav", "-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy",
                "-tag:v", "hvc1", "-c:a", "aac", "-b:a", "512k", "-video_track_timescale",
                "30000", "-movflags", "+faststart", "-progress", "pipe:2",
                "/exports/final.mp4",
            ])
        );
    }

    #[test]
    fn timescale_none_vs_some_is_the_only_a_b_tail_difference() {
        // §7.7: A vs B video-only argvs differ only by the timescale pair,
        // inserted immediately before `-movflags` (B's position).
        let a = concat_avatar_a(
            "/session/concat.txt".to_string(),
            "/exports/final.mp4".to_string(),
        );
        let mut b = a.clone();
        b.video_track_timescale = Some(24_000);
        let args_a = build_concat_join_args(&a);
        let mut expected = args_a.clone();
        let at = expected.iter().position(|x| x == "-movflags").unwrap();
        expected.insert(at, "24000".to_string());
        expected.insert(at, "-video_track_timescale".to_string());
        assert_eq!(build_concat_join_args(&b), expected);
    }

    #[test]
    fn faststart_false_omits_movflags() {
        let mut s = spec();
        s.faststart = false;
        let args = build_concat_join_args(&s);
        assert!(!args.iter().any(|a| a == "-movflags" || a == "+faststart"), "{args:?}");
        assert_eq!(
            args[args.len() - 3..].to_vec(),
            strings(&["-progress", "pipe:2", "/exports/final.mp4"])
        );
    }

    #[test]
    fn avatar_b_profile_matches_hand_built_b_spec() {
        // §7.4 B profile: timescale always Some(video_track_timescale(fps)),
        // faststart on, shell-decided fields passed through untouched.
        let s = concat_avatar_b(
            "/session/concat.txt".to_string(),
            Some("/session/audio.wav".to_string()),
            Some("/session/chapters.ffmeta".to_string()),
            "/exports/final.mp4".to_string(),
            true,
            false,
            Some(192.0),
            24000.0 / 1001.0,
        );
        assert_eq!(s.video_track_timescale, Some(24_000));
        assert!(s.faststart);
        assert!(s.tag_hvc1);
        assert_eq!(s.audio_bitrate_kbps, Some(192.0));

        let mut manual = with_wav();
        manual.chapters_path = Some("/session/chapters.ffmeta".to_string());
        manual.tag_hvc1 = true;
        manual.audio_bitrate_kbps = Some(192.0);
        manual.video_track_timescale = Some(24_000);
        assert_eq!(s, manual);
        assert_eq!(build_concat_join_args(&s), build_concat_join_args(&manual));
    }
}
