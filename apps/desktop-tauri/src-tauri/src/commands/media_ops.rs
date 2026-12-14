//! Media ops backend: proxy / transcode / extract-audio, URL fetch, RAW-still
//! develop and native-decode queries (Rust port of the Electron main-process
//! handlers `apps/desktop/src/main/ipc/media.ts` (+ `sidecar/media-job.ts`,
//! `sidecar/encoder-probe.ts`), `ipc/fetch-url.ts`, and
//! `decode/native-decode.ts` (+ `sidecar/probe-source.ts` for colour tags)).
//! These are the methods the Tauri bridge (`apps/web/src/desktop/tauri-bridge.ts`,
//! `media:` section) routes through plain `inv`: `pub mod media_ops;` is
//! declared in `commands/mod.rs` and all eight commands are registered in
//! `lib.rs`'s `generate_handler!` (`media_generate_proxy`,
//! `media_transcode`, `media_extract_audio_wav`, `media_fetch_url`,
//! `media_develop_raw_still`, `media_native_probe`, `media_native_frame`,
//! `media_native_stats`).
//!
//! No `.manage()` state: the encoder pick and the native-frame cache/stats are
//! process-global statics (like `ingest.rs`). `probeAudioStreams` is NOT here —
//! it already rides `media::probe_media` in the bridge.
//!
//! ffmpeg is resolved with `crate::commands::media::resolve_ffmpeg` (public in
//! `media.rs`); its `parse_ffmpeg_probe` is reused for the native probe and the
//! ffmpeg RAW path. All ffmpeg runs are plain `std::process::Command` on the
//! blocking pool (one-shot jobs; no progress events — Electron's
//! `MediaJob.onProgress` had no renderer consumer for these three jobs).
//!
//! ## JS-side signatures (Tauri converts snake_case params to camelCase)
//!
//! ```ts
//! invoke<{ outPath: string }>("media_generate_proxy", { srcPath, preset }) // preset: "low"|"medium"|"high"
//! invoke<{ outPath: string }>("media_transcode", { srcPath, container?, videoBitrateKbps?, audioBitrateKbps? })
//!   // container: "mp4"|"webm"|"mov" (default "mp4"); bitrates default 5000/192 (Electron zod defaults)
//! invoke<{ outPath: string }>("media_extract_audio_wav", { srcPath, streamIndex?, channels? }) // defaults 0 / 2
//! invoke<FetchUrlResult>("media_fetch_url", { url, maxBytes? })
//!   // Electron shape { ok, status, statusText, contentType, body, error? } — see body note below.
//!   // EXTRA fields (task requirement): { path, outPath } = the downloaded cache file (see below).
//! invoke<{ outPath: string, width: number, height: number }>("media_develop_raw_still", { srcPath })
//! invoke<OpenReelNativeSourceProbe | null>("media_native_probe", { path })
//! invoke<OpenReelNativeFrame | null>("media_native_frame", { path, time, width?, quality?, bitDepth? })
//!   // quality: "preview"|"full" (default "preview"); bitDepth: 8|16
//! invoke<OpenReelNativeDecodeStats>("media_native_stats")
//! ```
//!
//! Bridge conversion (landed in `tauri-bridge.ts` `media:`):
//! `media_fetch_url` returns `body: Vec<u8>` and `media_native_frame` returns
//! `rgba: Vec<u8>`, both of which Tauri IPC delivers as JSON number arrays.
//! The preload contract is `ArrayBuffer`/`Uint8Array` (`global.d.ts`), so the
//! shim converts them -- `fetchUrl` via `Uint8Array.from(body)` to an
//! `ArrayBuffer` (exactly like `cloud_fetch`'s body) and `nativeFrame`'s
//! `rgba` via `toBytes(...)` to a `Uint8Array` -- before returning.
//!
//! ## Behaviour / divergences vs Electron
//!
//! - **Proxy/transcode args** mirror `buildProxyArgs`/`buildTranscodeArgs`
//!   (`sidecar/media-job.ts`) including the `-progress pipe:2`, GOP, pix_fmt and
//!   `+faststart` (mp4) details, and `runWithHwaccelFallback`: a failed
//!   hardware-encoder (or hwaccel-decode) run retries once on libx264 without
//!   `-hwaccel auto`. Outputs are fresh temp files under
//!   `<tmp>/openreel-temp/openreel-<uuid>.<ext>` (Electron `newTempPathReady`;
//!   same pattern as `commands/fs.rs`, whose tracked-set/quit-cleanup this
//!   module does not share — files are left for the OS temp sweep).
//! - **Encoder pick** mirrors `getBestH264Encoder` (`pickH264Encoder`):
//!   platform preference (macOS `h264_videotoolbox`; Windows `h264_nvenc`,
//!   `h264_qsv`, `h264_amf`; Linux `h264_nvenc`; VAAPI excluded) over
//!   `ffmpeg -encoders`, hardware candidates smoke-tested with one tiny frame.
//!   A hardware pick is cached for the process; a libx264 fallback caused by
//!   a failed smoke test is re-probed after 60 s (Electron's
//!   `NEGATIVE_RETRY_MS`). The smoke run has no timeout here (Electron: 8 s) —
//!   it is a 64x64 0.04 s lavfi frame.
//! - **`media_fetch_url`** mirrors `ipc/fetch-url.ts` result-for-result
//!   (invalid URL, non-http(s) scheme, blocked private/loopback host unless
//!   `OPENREEL_ALLOW_LOCAL_FETCH=1`, declared/actual size cap default
//!   256 MiB, transport errors returned as `{ ok:false, status:0, … error }`,
//!   never thrown; upstream HTTP errors keep their body with `ok:false`).
//!   Per the task it ALSO writes the body to
//!   `<app_data_dir>/cache/downloads/<fnv1a64(url)>.<ext>` and returns that
//!   path in the extra `path`/`outPath` fields (best effort: a cache-write
//!   failure does not fail the fetch). The body is streamed with the cap
//!   enforced while reading (Electron buffered first, then checked; the
//!   too-large message reports the cap-crossing byte count).
//! - **`media_develop_raw_still`**: on macOS this is exactly Electron's
//!   `/usr/bin/sips -s format png … --out …` + `sips -g pixelWidth …` and
//!   returns `{ outPath, width, height }`. Electron *throws* on every other
//!   platform ("can only be decoded on macOS (ImageIO)…"); per the task this
//!   port instead falls back to ffmpeg (`-frames:v 1` to PNG, dimensions from
//!   `parse_ffmpeg_probe`) on non-macOS, keeping Electron's error text when
//!   ffmpeg cannot develop the file. RAW formats ffmpeg lacks a decoder for
//!   will fail there. No 120 s timeout (Electron's `execFile` timeout is not
//!   ported).
//! - **Native decode is NOT mac-only in Electron** — `native-decode.ts` is
//!   ffmpeg-based on every platform (bundled sidecar), so the "unavailable on
//!   Windows" case in the task does not arise: probe/frame are implemented
//!   for real. `media_native_probe` reuses the `probe_media` parse
//!   (`media::parse_ffmpeg_probe`) and reshapes it to
//!   `OpenReelNativeSourceProbe` (upright size, snapped frame rate, frame
//!   count, audio streams without index/language) plus `color` from a
//!   one-frame `showinfo` run mirroring `probeSource`. It returns `null`
//!   exactly where Electron's `probe()` does: non-absolute path, missing/
//!   non-file, no video stream, or no width/height/frameRate.
//! - **`media_native_frame` is one-shot, not streaming.** Electron keeps up
//!   to 4 persistent ffmpeg decode streams with back-pressure and a 320 MB
//!   LRU; this port spawns one ffmpeg per cache miss that decodes a single
//!   RGBA frame (same seek/`-vf` construction as `buildDecodeArgs`, with
//!   `-frames:v 1`), keeps an in-process frame cache with the same 320 MB
//!   budget and key shape, and bisects for the last real frame when a seek
//!   lands past the end (Electron's past-end behaviour, simplified).
//!   Consequently `media_native_stats.streamsLive` is always 0 and
//!   `streamsStarted` counts one-shot spawns. Frame bytes ride IPC as a
//!   `Vec<u8>` number array (see bridge note above); 16-bit frames are
//!   `rgba64le` with `bitDepth: 16`, as in Electron.

use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tauri::{AppHandle, Manager as _};

use crate::commands::media::{parse_ffmpeg_probe, resolve_ffmpeg};

// ---------------------------------------------------------------------------
// Constants (Electron `sidecar/media-job.ts`, `ipc/fetch-url.ts`,
// `decode/native-decode.ts`)
// ---------------------------------------------------------------------------

const PROXY_SCALE: [(&str, u64); 3] = [("low", 540), ("medium", 720), ("high", 1080)];
const PROXY_CRF: [(&str, u64); 3] = [("low", 32), ("medium", 28), ("high", 23)];
const PROXY_BITRATE_KBPS: [(&str, u64); 3] = [("low", 1500), ("medium", 3000), ("high", 6000)];
const PROXY_PRESET: [(&str, &str); 3] = [("low", "ultrafast"), ("medium", "fast"), ("high", "medium")];

const DEFAULT_TRANSCODE_CONTAINER: &str = "mp4";
const DEFAULT_VIDEO_BITRATE_KBPS: u32 = 5000;
const DEFAULT_AUDIO_BITRATE_KBPS: u32 = 192;

const DEFAULT_EXTRACT_CHANNELS: u32 = 2;
const EXTRACT_MAX_CHANNELS: u32 = 8;

const DEFAULT_MAX_FETCH_BYTES: u64 = 256 * 1024 * 1024;

/// Electron `NativeDecodeService` default cache budget.
const NATIVE_CACHE_BUDGET: u64 = 320 * 1024 * 1024;
/// Electron `NEGATIVE_RETRY_MS`: a failed hardware-encoder smoke test is
/// retried after this long.
const NEGATIVE_RETRY: Duration = Duration::from_secs(60);

/// Broadcast rates ffmpeg prints rounded (23.98) snapped back to the exact
/// rational (`exactFrameRate` in `native-decode.ts`).
const KNOWN_RATES: [(f64, f64, f64); 5] = [
    (23.976, 24000.0, 1001.0),
    (29.97, 30000.0, 1001.0),
    (47.952, 48000.0, 1001.0),
    (59.94, 60000.0, 1001.0),
    (119.88, 120000.0, 1001.0),
];

// ---------------------------------------------------------------------------
// Public serde shapes (field names are the JS contract; see module docs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct MediaOutPath {
    #[serde(rename = "outPath")]
    pub out_path: String,
}

/// Electron `fetchUrl` result (`ipc/fetch-url.ts`) plus the extra cache-file
/// path fields required by the task.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaFetchUrlResult {
    pub ok: bool,
    pub status: u32,
    pub status_text: String,
    pub content_type: String,
    /// JSON number array over IPC (`Vec<u8>`); the bridge shim converts it to
    /// an `ArrayBuffer`, like `cloud_fetch`'s body.
    pub body: Vec<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Extra (non-Electron): cache file the body was also written to,
    /// `<app_data>/cache/downloads/<hash>.<ext>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(rename = "outPath", skip_serializing_if = "Option::is_none")]
    pub out_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RawStillOut {
    #[serde(rename = "outPath")]
    pub out_path: String,
    pub width: u64,
    pub height: u64,
}

/// One audio stream of `OpenReelNativeSourceProbe.audioStreams` (Electron
/// drops the `index`/`language` that `MediaProbe.audioStreams` carries).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeAudioStream {
    pub codec: String,
    pub channels: u64,
    pub sample_rate: u64,
}

/// Colour tags exactly as ffmpeg's `showinfo` prints them; absent = untagged.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeColor {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matrix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primaries: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<String>,
}

/// `OpenReelNativeSourceProbe` (`apps/web/src/types/global.d.ts`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeProbe {
    pub path: String,
    pub codec: String,
    /// Upright size (already swapped for 90/270 rotation).
    pub width: u64,
    pub height: u64,
    pub frame_rate: f64,
    pub duration: f64,
    pub rotation: i64,
    pub frame_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    pub audio_streams: Vec<NativeAudioStream>,
    pub interlaced: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field_order: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixel_aspect_ratio: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_timecode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<NativeColor>,
}

/// `OpenReelNativeFrame`; `rgba` is a JSON number array over IPC (the bridge
/// shim converts it to a `Uint8Array`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeFrameOut {
    pub width: u64,
    pub height: u64,
    pub frame_index: u64,
    pub timestamp: f64,
    pub duration: f64,
    pub rgba: Vec<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u32>,
}

/// `OpenReelNativeDecodeStats` (Electron `DecodeStats`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeStats {
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub streams_started: u64,
    pub streams_live: u64,
    pub frames_decoded: u64,
    pub full_quality_frames: u64,
    pub cache_bytes: u64,
    pub cache_frames: u64,
}

// ---------------------------------------------------------------------------
// Small helpers (temp paths, hashing, ffmpeg running)
// ---------------------------------------------------------------------------

/// FNV-1a 64-bit (same small hash as `media.rs`'s thumbnail/downloads keys).
fn fnv1a64(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in data {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn modified_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `<tmp>/openreel-temp`, created if needed (unix mode `0700` where
/// supported, like `commands/fs.rs::app_temp_dir` / Electron `temp-dir.ts`).
fn app_temp_dir() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("openreel-temp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("cannot create temp dir {}: {e}", dir.display()))?;
    }
    #[cfg(not(unix))]
    fs::create_dir_all(&dir)
        .map_err(|e| format!("cannot create temp dir {}: {e}", dir.display()))?;
    Ok(dir)
}

fn sanitise_ext(ext: &str) -> String {
    let cleaned: String = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    if cleaned.is_empty() {
        "bin".to_string()
    } else {
        cleaned.to_lowercase()
    }
}

/// Fresh Electron-style temp output path:
/// `<tmp>/openreel-temp/openreel-<uuid>.<ext>` (not created).
fn temp_path(ext: &str) -> Result<PathBuf, String> {
    Ok(app_temp_dir()?.join(format!("openreel-{}.{}", uuid::Uuid::new_v4(), sanitise_ext(ext))))
}

fn path_string(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Last ~1600 chars of ffmpeg stderr, whitespace-collapsed for one-line errors.
fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let start = text.len().saturating_sub(1600);
    // `start` may land mid-char; lossy slicing via get() with a fallback.
    let tail = text.get(start..).unwrap_or(text);
    tail.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn run_ffmpeg(ffmpeg: &Path, args: &[String]) -> Result<std::process::Output, String> {
    Command::new(ffmpeg)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "could not run ffmpeg at {}: {e} (set OPENEDITOR_FFMPEG_PATH, bundle the ffmpeg sidecar, or run from the dev tree)",
                ffmpeg.display()
            )
        })
}

/// Run ffmpeg and require exit code 0 (Electron `MediaJob.run` rejection,
/// enriched with the stderr tail).
fn run_ffmpeg_ok(ffmpeg: &Path, args: &[String]) -> Result<std::process::Output, String> {
    let output = run_ffmpeg(ffmpeg, args)?;
    if output.status.success() {
        return Ok(output);
    }
    let code = output
        .status
        .code()
        .map(|c| c.to_string())
        .unwrap_or_else(|| "killed by signal".to_string());
    let tail = stderr_tail(&output.stderr);
    Err(if tail.is_empty() {
        format!("ffmpeg exited with code {code}")
    } else {
        format!("ffmpeg exited with code {code}: {tail}")
    })
}

/// Same args without `-hwaccel auto` (Electron `withoutHwaccel`).
fn without_hwaccel(args: &[String]) -> Vec<String> {
    match args.iter().position(|a| a == "-hwaccel") {
        Some(i) => {
            let mut out: Vec<String> = Vec::with_capacity(args.len().saturating_sub(2));
            out.extend_from_slice(&args[..i]);
            if i + 2 < args.len() {
                out.extend_from_slice(&args[i + 2..]);
            }
            out
        }
        None => args.to_vec(),
    }
}

/// Electron `runWithHwaccelFallback`: try `args`; on failure retry with
/// `software_args` (libx264 variant) when given, else with `-hwaccel`
/// stripped — unless nothing would change, in which case the first error
/// is rethrown.
fn run_with_hwaccel_fallback(
    ffmpeg: &Path,
    args: &[String],
    software_args: Option<&[String]>,
) -> Result<(), String> {
    match run_ffmpeg_ok(ffmpeg, args) {
        Ok(_) => Ok(()),
        Err(first) => {
            let fallback = without_hwaccel(software_args.unwrap_or(args));
            if software_args.is_none() && fallback.len() == args.len() {
                return Err(first);
            }
            run_ffmpeg_ok(ffmpeg, &fallback).map(|_| ())
        }
    }
}

fn ensure_output_file(path: &Path) -> Result<(), String> {
    match fs::metadata(path) {
        Ok(m) if m.is_file() && m.len() > 0 => Ok(()),
        _ => Err(format!(
            "ffmpeg reported success but produced no output at {}",
            path.display()
        )),
    }
}

fn preset_lookup(table: &[(&str, u64)], preset: &str) -> Option<u64> {
    table.iter().find(|(name, _)| *name == preset).map(|(_, v)| *v)
}

/// macOS does NOT use `-hwaccel auto` for proxies (Electron `proxyUsesHwDecode`).
fn proxy_uses_hw_decode() -> bool {
    std::env::consts::OS != "macos"
}

// ---------------------------------------------------------------------------
// Encoder selection (Electron `sidecar/encoder-probe.ts`, shrunk)
// ---------------------------------------------------------------------------

/// Parse `ffmpeg -encoders` output to encoder names (column 2), like Electron
/// `parseEncoders` (flags column `[VAS][.A-Z]{5}`, name + description required
/// so legend lines are skipped).
fn parse_encoders(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|line| {
            let mut tokens = line.split_whitespace();
            let flags = tokens.next()?;
            let mut chars = flags.chars();
            let kind = chars.next()?;
            if !matches!(kind, 'V' | 'A' | 'S')
                || flags.chars().count() != 6
                || !flags.chars().skip(1).all(|c| c == '.' || c.is_ascii_uppercase())
            {
                return None;
            }
            let name = tokens.next()?;
            tokens.next()?; // description must follow the name
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return None;
            }
            Some(name.to_string())
        })
        .collect()
}

fn is_hardware_encoder(encoder: &str) -> bool {
    ["_videotoolbox", "_nvenc", "_qsv", "_amf", "_vaapi"]
        .iter()
        .any(|suffix| encoder.ends_with(suffix))
}

/// Platform H.264 encoder preference (Electron `PREFERENCE.h264`, VAAPI
/// excluded by `pickH264Encoder`).
fn h264_preference() -> Vec<&'static str> {
    let platform: &[&str] = match std::env::consts::OS {
        "macos" => &["h264_videotoolbox"],
        "windows" => &["h264_nvenc", "h264_qsv", "h264_amf"],
        _ => &["h264_nvenc"],
    };
    let mut out: Vec<&'static str> = platform.to_vec();
    out.push("libx264");
    out
}

/// Best *listed* H.264 encoder for this platform, else `libx264`
/// (Electron `pickH264Encoder` without the verified-list filter).
fn pick_h264_encoder(available: &[String]) -> String {
    let usable: Vec<String> = available
        .iter()
        .filter(|e| !e.ends_with("_vaapi"))
        .cloned()
        .collect();
    for candidate in h264_preference() {
        if usable.iter().any(|e| e == candidate) {
            return candidate.to_string();
        }
    }
    "libx264".to_string()
}

/// One-frame smoke encode (Electron `buildSmokeTestArgs`, shrunk to
/// 64x64 / 0.04 s like `commands/ffmpeg.rs`; VAAPI branch kept for parity
/// even though VAAPI is never picked above).
fn build_smoke_args(encoder: &str) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-hide_banner".to_string(),
        "-v".to_string(),
        "error".to_string(),
    ];
    if encoder.ends_with("_vaapi") {
        args.push("-vaapi_device".to_string());
        args.push("/dev/dri/renderD128".to_string());
    }
    args.extend([
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        "color=c=black:s=64x64:d=0.04".to_string(),
    ]);
    if encoder.ends_with("_vaapi") {
        args.extend(["-vf".to_string(), "format=nv12,hwupload".to_string()]);
    }
    args.extend([
        "-c:v".to_string(),
        encoder.to_string(),
        "-f".to_string(),
        "null".to_string(),
        "-".to_string(),
    ]);
    args
}

struct EncoderCache {
    encoder: String,
    /// When a `libx264` result is due for a re-probe (`Instant` of the
    /// failed smoke test); `None` for a verified hardware pick (cached).
    reprobe_after: Option<Instant>,
}

fn encoder_cache() -> &'static Mutex<Option<EncoderCache>> {
    static CACHE: OnceLock<Mutex<Option<EncoderCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// Electron `getBestH264Encoder` (verified list, then `pickH264Encoder`).
/// Must only be called from a blocking context (it spawns ffmpeg).
fn best_h264_encoder(ffmpeg: &Path) -> String {
    if let Ok(cache) = encoder_cache().lock() {
        if let Some(entry) = cache.as_ref() {
            let due = entry
                .reprobe_after
                .map(|t| Instant::now() >= t)
                .unwrap_or(false);
            if !due {
                return entry.encoder.clone();
            }
        }
    }
    let listed = run_ffmpeg(ffmpeg, &["-hide_banner".to_string(), "-encoders".to_string()])
        .map(|o| parse_encoders(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default();
    // Verified = listed software encoders + hardware candidates that pass
    // the smoke test (Electron `createEncoderVerifier`).
    let mut verified: Vec<String> = Vec::new();
    for encoder in listed {
        if is_hardware_encoder(&encoder) {
            let ok = run_ffmpeg(ffmpeg, &build_smoke_args(&encoder))
                .map(|o| o.status.success())
                .unwrap_or(false);
            if ok {
                verified.push(encoder);
            }
        } else {
            verified.push(encoder);
        }
    }
    let picked = pick_h264_encoder(&verified);
    let reprobe_after = if picked == "libx264" {
        Some(Instant::now() + NEGATIVE_RETRY)
    } else {
        None
    };
    if let Ok(mut cache) = encoder_cache().lock() {
        *cache = Some(EncoderCache {
            encoder: picked.clone(),
            reprobe_after,
        });
    }
    picked
}

// ---------------------------------------------------------------------------
// ffmpeg argv builders (Electron `sidecar/media-job.ts`, mirrored exactly)
// ---------------------------------------------------------------------------

/// Electron `h264VideoArgs`.
fn h264_video_args(
    encoder: &str,
    bitrate_kbps: u64,
    software: Option<(u64, &str)>, // (crf, preset)
) -> Vec<String> {
    let mut args = vec!["-c:v".to_string(), encoder.to_string()];
    if encoder == "libx264" {
        if let Some((crf, preset)) = software {
            args.push("-preset".to_string());
            args.push(preset.to_string());
            args.push("-crf".to_string());
            args.push(crf.to_string());
        } else {
            args.push("-b:v".to_string());
            args.push(format!("{bitrate_kbps}k"));
        }
    } else {
        args.push("-b:v".to_string());
        args.push(format!("{bitrate_kbps}k"));
    }
    args.extend([
        "-g".to_string(),
        "30".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-threads".to_string(),
        "0".to_string(),
    ]);
    args
}

/// Electron `buildProxyArgs`. `preset` must be low/medium/high (validated by
/// the caller / here).
fn build_proxy_args(
    src_path: &str,
    out_path: &str,
    preset: &str,
    encoder: &str,
    hw_decode: bool,
) -> Result<Vec<String>, String> {
    let scale = preset_lookup(&PROXY_SCALE, preset)
        .ok_or_else(|| format!("unsupported proxy preset \"{preset}\" (expected low, medium or high)"))?;
    let crf = preset_lookup(&PROXY_CRF, preset).unwrap_or(23);
    let bitrate = preset_lookup(&PROXY_BITRATE_KBPS, preset).unwrap_or(3000);
    let xpreset = PROXY_PRESET
        .iter()
        .find(|(name, _)| *name == preset)
        .map(|(_, v)| *v)
        .unwrap_or("fast");
    let mut args: Vec<String> = vec!["-y".to_string()];
    if hw_decode {
        args.push("-hwaccel".to_string());
        args.push("auto".to_string());
    }
    args.push("-i".to_string());
    args.push(src_path.to_string());
    args.push("-vf".to_string());
    args.push(format!("scale=-2:{scale}"));
    args.extend(h264_video_args(encoder, bitrate, Some((crf, xpreset))));
    args.extend([
        "-c:a".to_string(),
        "aac".to_string(),
        "-b:a".to_string(),
        "128k".to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
        "-progress".to_string(),
        "pipe:2".to_string(),
        out_path.to_string(),
    ]);
    Ok(args)
}

/// Electron `buildTranscodeArgs`.
fn build_transcode_args(
    src_path: &str,
    out_path: &str,
    container: &str,
    video_bitrate_kbps: u32,
    audio_bitrate_kbps: u32,
    encoder: &str,
) -> Result<Vec<String>, String> {
    if !matches!(container, "mp4" | "webm" | "mov") {
        return Err(format!(
            "unsupported transcode container \"{container}\" (expected mp4, webm or mov)"
        ));
    }
    let is_webm = container == "webm";
    let mut args: Vec<String> = vec![
        "-y".to_string(),
        "-hwaccel".to_string(),
        "auto".to_string(),
        "-i".to_string(),
        src_path.to_string(),
    ];
    if is_webm {
        args.extend([
            "-c:v".to_string(),
            "libvpx-vp9".to_string(),
            "-b:v".to_string(),
            format!("{video_bitrate_kbps}k"),
            "-threads".to_string(),
            "0".to_string(),
        ]);
    } else {
        args.extend(h264_video_args(encoder, u64::from(video_bitrate_kbps), None));
    }
    args.push("-c:a".to_string());
    args.push(if is_webm { "libopus".to_string() } else { "aac".to_string() });
    args.push("-b:a".to_string());
    args.push(format!("{audio_bitrate_kbps}k"));
    if container == "mp4" {
        args.push("-movflags".to_string());
        args.push("+faststart".to_string());
    }
    args.extend([
        "-progress".to_string(),
        "pipe:2".to_string(),
        out_path.to_string(),
    ]);
    Ok(args)
}

/// Electron `buildExtractAudioArgs`.
fn build_extract_audio_args(
    src_path: &str,
    out_path: &str,
    stream_index: u32,
    channels: u32,
) -> Vec<String> {
    vec![
        "-y".to_string(),
        "-i".to_string(),
        src_path.to_string(),
        "-map".to_string(),
        format!("0:a:{stream_index}"),
        "-vn".to_string(),
        "-c:a".to_string(),
        "pcm_f32le".to_string(),
        "-ar".to_string(),
        "48000".to_string(),
        "-ac".to_string(),
        channels.to_string(),
        "-progress".to_string(),
        "pipe:2".to_string(),
        out_path.to_string(),
    ]
}

/// ffmpeg RAW-still develop (non-macOS fallback; see module docs): first
/// frame/video frame to PNG.
fn build_raw_still_ffmpeg_args(src_path: &str, out_path: &str) -> Vec<String> {
    vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-nostdin".to_string(),
        "-i".to_string(),
        src_path.to_string(),
        "-frames:v".to_string(),
        "1".to_string(),
        out_path.to_string(),
    ]
}

// ---------------------------------------------------------------------------
// media_generate_proxy / media_transcode / media_extract_audio_wav
// (Electron `main/ipc/media.ts` generateProxy/transcode/extractAudioWav)
// ---------------------------------------------------------------------------

/// Preview proxy: `scale=-2:<preset height>`, H.264 at the preset
/// CRF/preset (libx264) or bitrate (hardware), AAC 128k, faststart mp4 in a
/// temp file. Hardware-encoder failures retry on libx264 without hwaccel.
#[tauri::command]
pub async fn media_generate_proxy(
    app: AppHandle,
    src_path: String,
    preset: String,
) -> Result<MediaOutPath, String> {
    let preset_for_blocking = preset.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<MediaOutPath, String> {
        if src_path.trim().is_empty() {
            return Err("media_generate_proxy requires a non-empty srcPath".to_string());
        }
        let ffmpeg = resolve_ffmpeg(&app);
        let encoder = best_h264_encoder(&ffmpeg);
        let out = temp_path("mp4")?;
        let out_s = path_string(&out);
        let primary = build_proxy_args(&src_path, &out_s, &preset_for_blocking, &encoder, proxy_uses_hw_decode())?;
        let software = if is_hardware_encoder(&encoder) {
            Some(build_proxy_args(&src_path, &out_s, &preset_for_blocking, "libx264", proxy_uses_hw_decode())?)
        } else {
            None
        };
        run_with_hwaccel_fallback(&ffmpeg, &primary, software.as_deref())?;
        ensure_output_file(&out)?;
        Ok(MediaOutPath { out_path: out_s })
    })
    .await
    .map_err(|e| format!("media_generate_proxy task failed for {preset}: {e}"))?
}

/// One-shot transcode to mp4/webm(VP9+Opus)/mov(H.264+AAC) at caller
/// bitrates (defaults mirror the Electron zod schema: mp4, 5000k, 192k).
#[tauri::command]
pub async fn media_transcode(
    app: AppHandle,
    src_path: String,
    container: Option<String>,
    video_bitrate_kbps: Option<u32>,
    audio_bitrate_kbps: Option<u32>,
) -> Result<MediaOutPath, String> {
    let container = container
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_TRANSCODE_CONTAINER.to_string());
    let video_bitrate_kbps = video_bitrate_kbps.unwrap_or(DEFAULT_VIDEO_BITRATE_KBPS);
    let audio_bitrate_kbps = audio_bitrate_kbps.unwrap_or(DEFAULT_AUDIO_BITRATE_KBPS);
    tauri::async_runtime::spawn_blocking(move || -> Result<MediaOutPath, String> {
        if src_path.trim().is_empty() {
            return Err("media_transcode requires a non-empty srcPath".to_string());
        }
        if video_bitrate_kbps == 0 || audio_bitrate_kbps == 0 {
            return Err("media_transcode bitrates must be positive".to_string());
        }
        let ffmpeg = resolve_ffmpeg(&app);
        let encoder = best_h264_encoder(&ffmpeg);
        let out = temp_path(&container)?;
        let out_s = path_string(&out);
        let primary = build_transcode_args(
            &src_path,
            &out_s,
            &container,
            video_bitrate_kbps,
            audio_bitrate_kbps,
            &encoder,
        )?;
        let software = if is_hardware_encoder(&encoder) {
            Some(build_transcode_args(
                &src_path,
                &out_s,
                &container,
                video_bitrate_kbps,
                audio_bitrate_kbps,
                "libx264",
            )?)
        } else {
            None
        };
        run_with_hwaccel_fallback(&ffmpeg, &primary, software.as_deref())?;
        ensure_output_file(&out)?;
        Ok(MediaOutPath { out_path: out_s })
    })
    .await
    .map_err(|e| format!("media_transcode task failed: {e}"))?
}

/// Extract one audio stream to a 48 kHz float WAV temp file
/// (`pcm_f32le`, `-map 0:a:<n> -vn`), Electron defaults stream 0 / 2 ch.
#[tauri::command]
pub async fn media_extract_audio_wav(
    app: AppHandle,
    src_path: String,
    stream_index: Option<u32>,
    channels: Option<u32>,
) -> Result<MediaOutPath, String> {
    let stream_index = stream_index.unwrap_or(0);
    let channels = channels.unwrap_or(DEFAULT_EXTRACT_CHANNELS);
    tauri::async_runtime::spawn_blocking(move || -> Result<MediaOutPath, String> {
        if src_path.trim().is_empty() {
            return Err("media_extract_audio_wav requires a non-empty srcPath".to_string());
        }
        if !(1..=EXTRACT_MAX_CHANNELS).contains(&channels) {
            return Err(format!(
                "media_extract_audio_wav channels must be 1..={EXTRACT_MAX_CHANNELS} (got {channels})"
            ));
        }
        let ffmpeg = resolve_ffmpeg(&app);
        let out = temp_path("wav")?;
        let out_s = path_string(&out);
        let args = build_extract_audio_args(&src_path, &out_s, stream_index, channels);
        run_ffmpeg_ok(&ffmpeg, &args)?;
        ensure_output_file(&out)?;
        Ok(MediaOutPath { out_path: out_s })
    })
    .await
    .map_err(|e| format!("media_extract_audio_wav task failed: {e}"))?
}

// ---------------------------------------------------------------------------
// media_fetch_url (Electron `main/ipc/fetch-url.ts`)
// ---------------------------------------------------------------------------

fn fetch_err(message: String, status: u32) -> MediaFetchUrlResult {
    MediaFetchUrlResult {
        ok: false,
        status,
        status_text: message.clone(),
        content_type: String::new(),
        body: Vec::new(),
        error: Some(message),
        path: None,
        out_path: None,
    }
}

/// SSRF guard, Electron `isBlockedHost`: private/loopback/link-local and
/// CGNAT IPv4 ranges, `localhost`/`*.localhost`/`*.local`, `::1`, `0.0.0.0`.
/// Bypassed only by `OPENREEL_ALLOW_LOCAL_FETCH=1`.
fn is_blocked_host(hostname: &str) -> bool {
    if std::env::var("OPENREEL_ALLOW_LOCAL_FETCH").map(|v| v == "1").unwrap_or(false) {
        return false;
    }
    let host = hostname
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_lowercase();
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host == "::1"
        || host == "0.0.0.0"
    {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        let [a, b, ..] = ip.octets();
        if a == 127 || a == 10 || a == 0 {
            return true;
        }
        if a == 169 && b == 254 {
            return true;
        }
        if a == 192 && b == 168 {
            return true;
        }
        if a == 172 && (16..=31).contains(&b) {
            return true;
        }
        if a == 100 && (64..=127).contains(&b) {
            return true;
        }
    }
    false
}

/// Extension for the download cache file: URL path extension when plausible,
/// else inferred from the content type, else `bin`.
fn download_ext(url: &reqwest::Url, content_type: &str) -> String {
    if let Some(segment) = url.path_segments().and_then(|mut s| s.next_back()) {
        if let Some((_, ext)) = segment.rsplit_once('.') {
            let ext = sanitise_ext(ext);
            let raw_len = ext.len();
            if (1..=5).contains(&raw_len) && ext != "bin" {
                return ext;
            }
        }
    }
    let mime = content_type.split(';').next().unwrap_or("").trim().to_lowercase();
    match mime.as_str() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "audio/mpeg" => "mp3",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/ogg" => "ogg",
        "application/json" => "json",
        "text/html" => "html",
        "application/pdf" => "pdf",
        "model/gltf-binary" => "glb",
        _ => "bin",
    }
    .to_string()
}

/// Unauthenticated URL fetch (CORS bypass by construction; used for motion
/// assets and agent media imports). Mirrors Electron `fetchUrl`: errors are
/// returned as results, never thrown. The body is additionally cached at
/// `<app_data>/cache/downloads/<fnv1a64(url)>.<ext>` and reported via the
/// extra `path`/`outPath` fields (best effort).
#[tauri::command]
pub async fn media_fetch_url(
    app: AppHandle,
    url: String,
    max_bytes: Option<u64>,
) -> Result<MediaFetchUrlResult, String> {
    let max = max_bytes.unwrap_or(DEFAULT_MAX_FETCH_BYTES);
    let parsed = match reqwest::Url::parse(url.trim()) {
        Ok(u) => u,
        Err(_) => return Ok(fetch_err("Invalid URL".to_string(), 0)),
    };
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Ok(fetch_err(
            format!("Only http/https URLs are allowed (got {}:)", parsed.scheme()),
            0,
        ));
    }
    let host = parsed.host_str().unwrap_or("").to_string();
    if is_blocked_host(&host) {
        return Ok(fetch_err(
            format!("Refusing to fetch a private/loopback host ({host})"),
            0,
        ));
    }

    let mut response = match reqwest::Client::new().get(parsed.clone()).send().await {
        Ok(r) => r,
        Err(e) => return Ok(fetch_err(e.to_string(), 0)),
    };
    let status = response.status();
    let status_code = status.as_u16() as u32;
    let status_text = status.canonical_reason().unwrap_or("").to_string();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
        .unwrap_or_default();
    if let Some(declared) = response.content_length() {
        if declared > max {
            return Ok(fetch_err(
                format!("Resource too large: {declared} bytes (max {max})"),
                status_code,
            ));
        }
    }
    // Stream the body with the cap enforced while reading.
    let mut body: Vec<u8> = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                body.extend_from_slice(&chunk);
                if body.len() as u64 > max {
                    return Ok(fetch_err(
                        format!("Resource too large: {} bytes (max {max})", body.len()),
                        status_code,
                    ));
                }
            }
            Ok(None) => break,
            Err(e) => return Ok(fetch_err(e.to_string(), 0)),
        }
    }

    // Task requirement: also download to a cache temp file and return its
    // path (extra fields; the Electron `body` shape is unchanged).
    let mut cache_path: Option<String> = None;
    if let Ok(app_data) = app.path().app_data_dir() {
        let dir = app_data.join("cache").join("downloads");
        let ext = download_ext(&parsed, &content_type);
        let file = dir.join(format!("{:016x}.{ext}", fnv1a64(url.trim().as_bytes())));
        if tokio::fs::create_dir_all(&dir).await.is_ok()
            && tokio::fs::write(&file, &body).await.is_ok()
        {
            cache_path = Some(path_string(&file));
        }
    }

    Ok(MediaFetchUrlResult {
        ok: status.is_success(),
        status: status_code,
        status_text,
        content_type,
        body,
        error: None,
        out_path: cache_path.clone(),
        path: cache_path,
    })
}

// ---------------------------------------------------------------------------
// media_develop_raw_still (Electron `main/ipc/media.ts` developRawStill)
// ---------------------------------------------------------------------------

/// Output of `sips -g pixelWidth -g pixelHeight`, parsed like Electron
/// `parseSipsSize`.
pub fn parse_sips_size(output: &str) -> Option<(u64, u64)> {
    fn number_after(output: &str, key: &str) -> Option<u64> {
        let pos = output.find(key)?;
        let rest = output[pos + key.len()..].trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse().ok()
    }
    let width = number_after(output, "pixelWidth:")?;
    let height = number_after(output, "pixelHeight:")?;
    Some((width, height))
}

/// Develop a proprietary camera RAW still to PNG, returning
/// `{ outPath, width, height }`. macOS: ImageIO via `sips` (exact Electron
/// mirror). Other platforms: ffmpeg first-frame PNG (task fallback; see
/// module docs for the divergence from Electron's hard error).
#[tauri::command]
pub async fn media_develop_raw_still(
    app: AppHandle,
    src_path: String,
) -> Result<RawStillOut, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<RawStillOut, String> {
        // The path comes from the renderer: refuse anything non-absolute or
        // NUL-bearing (Electron parity; also stops ffmpeg option smuggling).
        if !Path::new(&src_path).is_absolute() || src_path.contains('\0') {
            return Err("The RAW file path must be absolute.".to_string());
        }
        let out = temp_path("png")?;
        let out_s = path_string(&out);

        if cfg!(target_os = "macos") {
            const SIPS: &str = "/usr/bin/sips";
            // execFile, no shell: the path is passed as one argument.
            let developed = Command::new(SIPS)
                .args(["-s", "format", "png", src_path.as_str(), "--out", out_s.as_str()])
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|e| format!("could not run {SIPS}: {e}"))?;
            if !developed.status.success() {
                let tail = stderr_tail(&developed.stderr);
                return Err(if tail.is_empty() {
                    "macOS could not decode this RAW file.".to_string()
                } else {
                    format!("macOS could not decode this RAW file: {tail}")
                });
            }
            let sized = Command::new(SIPS)
                .args(["-g", "pixelWidth", "-g", "pixelHeight", out_s.as_str()])
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|e| format!("could not run {SIPS}: {e}"))?;
            let stdout = String::from_utf8_lossy(&sized.stdout);
            let (width, height) = parse_sips_size(&stdout)
                .ok_or_else(|| "macOS could not decode this RAW file.".to_string())?;
            return Ok(RawStillOut {
                out_path: out_s,
                width,
                height,
            });
        }

        // Non-macOS fallback (task): develop with ffmpeg where it has a
        // decoder, else keep Electron's guidance.
        let ffmpeg = resolve_ffmpeg(&app);
        let args = build_raw_still_ffmpeg_args(&src_path, &out_s);
        let mac_only = "This camera format can only be decoded on macOS (ImageIO). Convert it to DNG to import it here.";
        run_ffmpeg_ok(&ffmpeg, &args).map_err(|e| format!("{mac_only} (ffmpeg: {e})"))?;
        ensure_output_file(&out).map_err(|e| format!("{mac_only} ({e})"))?;
        // Dimensions from the developed PNG via the media.rs probe parser.
        let probe_args = vec![
            "-hide_banner".to_string(),
            "-nostdin".to_string(),
            "-i".to_string(),
            out_s.clone(),
        ];
        let probe_out = run_ffmpeg(&ffmpeg, &probe_args)?;
        let stderr = String::from_utf8_lossy(&probe_out.stderr[..probe_out.stderr.len().min(262_144)]);
        let probe = parse_ffmpeg_probe(&stderr);
        match (probe.width, probe.height) {
            (Some(width), Some(height)) => Ok(RawStillOut {
                out_path: out_s,
                width,
                height,
            }),
            _ => Err("macOS could not decode this RAW file.".to_string()),
        }
    })
    .await
    .map_err(|e| format!("media_develop_raw_still task failed: {e}"))?
}

// ---------------------------------------------------------------------------
// Native decode probe / frame / stats (Electron `decode/native-decode.ts`)
// ---------------------------------------------------------------------------

/// Snap ffmpeg's printed rate to the exact broadcast rational.
fn exact_frame_rate(printed: f64) -> f64 {
    for (approx, num, den) in KNOWN_RATES {
        if (printed - approx).abs() < 0.02 {
            return num / den;
        }
    }
    printed
}

fn frame_index_at(time: f64, frame_rate: f64, frame_count: u64) -> u64 {
    let index = (time.max(0.0) * frame_rate + 1e-6).floor() as u64;
    index.min(frame_count.saturating_sub(1))
}

/// ffmpeg filters that turn a stored frame upright (Electron `rotationFilters`).
fn rotation_filters(rotation: i64) -> Vec<&'static str> {
    match (((rotation / 90).rem_euclid(4)) + 4) % 4 {
        1 => vec!["transpose=1"],
        2 => vec!["hflip", "vflip"],
        3 => vec!["transpose=2"],
        _ => Vec::new(),
    }
}

fn even_width(requested: Option<u32>, source_width: u64) -> u64 {
    let wanted = match requested {
        Some(w) if w > 0 => (u64::from(w)).min(source_width),
        _ => source_width,
    };
    (wanted - (wanted % 2)).max(2)
}

fn output_height(width: u64, source_width: u64, source_height: u64) -> u64 {
    if source_width == 0 {
        return 2;
    }
    let h = ((width as f64 * source_height as f64) / source_width as f64).round() as u64;
    (h - (h % 2)).max(2)
}

/// Parse `ffmpeg -i … -vf showinfo` stderr like Electron `parseSourceProbe`:
/// the colour tags only (pixel format is not needed by the probe shape).
fn parse_source_color(stderr: &str) -> Option<NativeColor> {
    fn known(value: Option<&str>) -> Option<String> {
        value
            .filter(|v| !v.is_empty() && *v != "unknown" && *v != "unspecified")
            .map(str::to_string)
    }
    fn after_key<'a>(stderr: &'a str, key: &str) -> Option<&'a str> {
        let pos = stderr.find(key)?;
        let rest = &stderr[pos + key.len()..];
        let value: &str = rest.split_whitespace().next()?;
        Some(value.trim_end_matches(','))
    }
    // Electron requires a Video stream line; without one there is no colour.
    if !stderr.contains("Video:") {
        return None;
    }
    let color = NativeColor {
        range: known(after_key(stderr, "color_range:")),
        matrix: known(after_key(stderr, "color_space:")),
        primaries: known(after_key(stderr, "color_primaries:")),
        transfer: known(after_key(stderr, "color_trc:")),
    };
    if color.range.is_none()
        && color.matrix.is_none()
        && color.primaries.is_none()
        && color.transfer.is_none()
    {
        None
    } else {
        Some(color)
    }
}

/// One-frame `showinfo` colour probe (Electron `probeSource`), best effort.
fn probe_source_color(ffmpeg: &Path, src_path: &str) -> Option<NativeColor> {
    let args: Vec<String> = [
        "-hide_banner", "-i", src_path, "-map", "0:v:0", "-frames:v", "1", "-vf",
        "showinfo", "-f", "null", "-",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let output = run_ffmpeg(ffmpeg, &args).ok()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    parse_source_color(&stderr)
}

/// Electron `Source` (probe + rotation + colour matrix + mtime), cached.
#[derive(Clone)]
struct SourceInfo {
    probe: NativeProbe,
    rotation: i64,
    mtime_ms: u64,
    matrix: String,
    last_frame: Option<u64>,
}

fn source_cache() -> &'static Mutex<HashMap<String, SourceInfo>> {
    static CACHE: OnceLock<Mutex<HashMap<String, SourceInfo>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Load (or reuse) the Electron `Source` for a path; `None` exactly where
/// `probe()` yields null. Blocking: spawns ffmpeg probe + showinfo.
fn load_source(app: &AppHandle, src_path: &str) -> Option<SourceInfo> {
    if !Path::new(src_path).is_absolute() || src_path.contains('\0') {
        return None;
    }
    let meta = fs::metadata(src_path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_ms = modified_ms(&meta);
    if let Ok(cache) = source_cache().lock() {
        if let Some(hit) = cache.get(src_path) {
            if hit.mtime_ms == mtime_ms {
                return Some(hit.clone());
            }
        }
    }

    let ffmpeg = resolve_ffmpeg(app);
    let probe_args = vec![
        "-hide_banner".to_string(),
        "-nostdin".to_string(),
        "-i".to_string(),
        src_path.to_string(),
    ];
    let output = run_ffmpeg(&ffmpeg, &probe_args).ok()?;
    let stderr = String::from_utf8_lossy(&output.stderr[..output.stderr.len().min(262_144)]);
    let media = parse_ffmpeg_probe(&stderr);
    let stored_width = media.width?;
    let stored_height = media.height?;
    let printed_rate = media.frame_rate?;
    if !media.has_video || stored_width == 0 || stored_height == 0 || printed_rate <= 0.0 {
        return None;
    }
    let color = probe_source_color(&ffmpeg, src_path);
    let tagged = color.as_ref().and_then(|c| c.matrix.as_deref());
    let matrix = match tagged {
        Some("bt2020nc") | Some("bt2020c") => "bt2020",
        Some("bt470bg") | Some("smpte170m") => "bt601",
        Some("bt709") => "bt709",
        _ if stored_height >= 720 => "bt709",
        _ => "bt601",
    }
    .to_string();
    let frame_rate = exact_frame_rate(printed_rate);
    let duration = media.duration.unwrap_or(0.0);
    let rotation = media.rotation.unwrap_or(0);
    let turned = rotation == 90 || rotation == 270;
    let probe = NativeProbe {
        path: src_path.to_string(),
        codec: media.video_codec.clone().unwrap_or_else(|| "unknown".to_string()),
        width: if turned { stored_height } else { stored_width },
        height: if turned { stored_width } else { stored_height },
        frame_rate,
        duration,
        rotation,
        frame_count: 1.max((duration * frame_rate).round() as u64),
        container: media.container.clone(),
        audio_streams: media
            .audio_streams
            .iter()
            .map(|s| NativeAudioStream {
                codec: s.codec.clone(),
                channels: s.channels,
                sample_rate: s.sample_rate,
            })
            .collect(),
        interlaced: media.interlaced.unwrap_or(false),
        field_order: media.field_order.clone(),
        pixel_aspect_ratio: media.pixel_aspect_ratio,
        start_timecode: media.start_timecode.clone(),
        color,
    };
    let source = SourceInfo {
        probe,
        rotation,
        mtime_ms,
        matrix,
        last_frame: None,
    };
    if let Ok(mut cache) = source_cache().lock() {
        cache.insert(src_path.to_string(), source.clone());
    }
    Some(source)
}

fn remember_last_frame(path: &str, last: u64) {
    if let Ok(mut cache) = source_cache().lock() {
        if let Some(source) = cache.get_mut(path) {
            source.last_frame = Some(last);
        }
    }
}

/// Parameters of [`build_decode_args`], grouped so the adjacent `u64`s
/// (`width`/`height`) and scalar tail cannot be swapped positionally.
struct DecodeSpec<'a> {
    src_path: &'a str,
    start_frame: u64,
    frame_rate: f64,
    width: u64,
    height: u64,
    rotation: i64,
    quality: &'a str,
    bit_depth: u32,
    matrix: &'a str,
}

/// argv for Electron `buildDecodeArgs`, one-shot variant (`-frames:v 1`).
fn build_decode_args(spec: &DecodeSpec<'_>) -> Vec<String> {
    let &DecodeSpec {
        src_path,
        start_frame,
        frame_rate,
        width,
        height,
        rotation,
        quality,
        bit_depth,
        matrix,
    } = spec;
    let mut args: Vec<String> = [
        "-hide_banner", "-loglevel", "error", "-nostdin", "-noautorotate",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if start_frame > 0 {
        args.push("-ss".to_string());
        args.push(format!("{:.6}", (start_frame as f64 - 0.25) / frame_rate));
    }
    args.extend([
        "-i".to_string(),
        src_path.to_string(),
        "-map".to_string(),
        "0:v:0".to_string(),
        "-an".to_string(),
        "-sn".to_string(),
        "-dn".to_string(),
    ]);
    let mut filters: Vec<String> = rotation_filters(rotation).iter().map(|s| s.to_string()).collect();
    let scale_flags = if quality == "full" {
        "bicubic+accurate_rnd+full_chroma_int"
    } else {
        "fast_bilinear"
    };
    filters.push(format!("scale={width}:{height}:flags={scale_flags}:in_color_matrix={matrix}"));
    args.push("-vf".to_string());
    args.push(filters.join(","));
    args.push("-pix_fmt".to_string());
    args.push(if bit_depth == 16 { "rgba64le".to_string() } else { "rgba".to_string() });
    args.extend([
        "-fps_mode".to_string(),
        "passthrough".to_string(),
        "-frames:v".to_string(),
        "1".to_string(),
        "-f".to_string(),
        "rawvideo".to_string(),
        "-".to_string(),
    ]);
    args
}

// --- one-shot frame cache + stats (Electron `FrameCache`/`DecodeStats`) ---

#[derive(Default)]
struct NativeDecodeState {
    cache: HashMap<String, NativeFrameOut>,
    order: VecDeque<String>,
    cache_bytes: u64,
    cache_hits: u64,
    cache_misses: u64,
    streams_started: u64,
    frames_decoded: u64,
    full_quality_frames: u64,
}

fn native_decode_state() -> &'static Mutex<NativeDecodeState> {
    static STATE: OnceLock<Mutex<NativeDecodeState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(NativeDecodeState::default()))
}

fn cache_get(state: &mut NativeDecodeState, key: &str) -> Option<NativeFrameOut> {
    let frame = state.cache.get(key)?.clone();
    // LRU touch: move to the back.
    state.order.retain(|k| k.as_str() != key);
    state.order.push_back(key.to_string());
    Some(frame)
}

fn cache_put(state: &mut NativeDecodeState, key: String, frame: NativeFrameOut) {
    let bytes = frame.rgba.len() as u64;
    if let Some(old) = state.cache.remove(&key) {
        state.cache_bytes = state.cache_bytes.saturating_sub(old.rgba.len() as u64);
        state.order.retain(|k| k != &key);
    }
    state.cache_bytes += bytes;
    state.order.push_back(key.clone());
    state.cache.insert(key, frame);
    while state.cache_bytes > NATIVE_CACHE_BUDGET && state.cache.len() > 1 {
        let Some(oldest) = state.order.pop_front() else { break };
        if let Some(evicted) = state.cache.remove(&oldest) {
            state.cache_bytes = state.cache_bytes.saturating_sub(evicted.rgba.len() as u64);
        }
    }
}

/// Parameters of [`decode_one_frame`] other than `ffmpeg`; built once per
/// `media_native_frame` call and only `index` mutated between attempts.
struct OneFrameRequest<'a> {
    src_path: &'a str,
    source: &'a SourceInfo,
    index: u64,
    width: u64,
    height: u64,
    quality: &'a str,
    bit_depth: u32,
}

/// One one-shot decode spawn at `req.index`; `Some(rgba)` iff a full frame
/// came back. Counts as a started stream + (on success) a decoded frame.
fn decode_one_frame(ffmpeg: &Path, req: &OneFrameRequest<'_>) -> Option<Vec<u8>> {
    let &OneFrameRequest {
        src_path,
        source,
        index,
        width,
        height,
        quality,
        bit_depth,
    } = req;
    let frame_bytes = (width * height * 4 * u64::from(bit_depth / 8)) as usize;
    if frame_bytes == 0 {
        return None;
    }
    if let Ok(mut state) = native_decode_state().lock() {
        state.streams_started += 1;
    }
    let args = build_decode_args(&DecodeSpec {
        src_path,
        start_frame: index,
        frame_rate: source.probe.frame_rate,
        width,
        height,
        rotation: source.rotation,
        quality,
        bit_depth,
        matrix: &source.matrix,
    });
    let output = run_ffmpeg(ffmpeg, &args).ok()?;
    if output.stdout.len() < frame_bytes {
        return None;
    }
    if let Ok(mut state) = native_decode_state().lock() {
        state.frames_decoded += 1;
        if quality == "full" {
            state.full_quality_frames += 1;
        }
    }
    Some(output.stdout[..frame_bytes].to_vec())
}

fn make_frame(
    width: u64,
    height: u64,
    index: u64,
    frame_rate: f64,
    rgba: Vec<u8>,
    bit_depth: u32,
) -> NativeFrameOut {
    NativeFrameOut {
        width,
        height,
        frame_index: index,
        timestamp: if frame_rate > 0.0 { index as f64 / frame_rate } else { 0.0 },
        duration: if frame_rate > 0.0 { 1.0 / frame_rate } else { 0.0 },
        rgba,
        bit_depth: if bit_depth == 16 { Some(16) } else { None },
    }
}

/// `media_native_probe` — Electron `nativeDecodeService().probe(path)`.
/// Returns `null` when the file has no decodable video stream (see docs).
#[tauri::command]
pub async fn media_native_probe(
    app: AppHandle,
    path: String,
) -> Result<Option<NativeProbe>, String> {
    let path_for_task = path.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<Option<NativeProbe>, String> {
        Ok(load_source(&app, &path_for_task).map(|s| s.probe))
    })
    .await
    .map_err(|e| format!("media_native_probe task failed for {path}: {e}"))?
}

/// `media_native_frame` — Electron `nativeDecodeService().getFrame(...)`,
/// one-shot (see module docs). Returns `null` when the file cannot be read.
#[tauri::command]
pub async fn media_native_frame(
    app: AppHandle,
    path: String,
    time: f64,
    width: Option<u32>,
    quality: Option<String>,
    bit_depth: Option<u32>,
) -> Result<Option<NativeFrameOut>, String> {
    let quality = quality.unwrap_or_else(|| "preview".to_string());
    let bit_depth = bit_depth.unwrap_or(8);
    let path_for_task = path.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<Option<NativeFrameOut>, String> {
        if !time.is_finite() {
            return Err("media_native_frame time must be finite".to_string());
        }
        if quality != "preview" && quality != "full" {
            return Err(format!(
                "unsupported native frame quality \"{quality}\" (expected preview or full)"
            ));
        }
        if bit_depth != 8 && bit_depth != 16 {
            return Err(format!("unsupported native frame bitDepth {bit_depth} (expected 8 or 16)"));
        }
        let Some(source) = load_source(&app, &path_for_task) else {
            return Ok(None);
        };
        let probe = &source.probe;
        let out_width = even_width(width, probe.width);
        let out_height = output_height(out_width, probe.width, probe.height);
        let mut index = frame_index_at(time, probe.frame_rate, probe.frame_count);
        if let Some(last) = source.last_frame {
            index = index.min(last);
        }
        // Electron keyPrefix: `<path>|<mtimeMs>|<width>|<quality>[|16]`.
        let prefix = format!(
            "{path_for_task}|{}|{out_width}|{quality}{}",
            source.mtime_ms,
            if bit_depth == 16 { "|16" } else { "" }
        );
        let key = format!("{prefix}|{index}");
        if let Ok(mut state) = native_decode_state().lock() {
            if let Some(hit) = cache_get(&mut state, &key) {
                state.cache_hits += 1;
                return Ok(Some(hit));
            }
            state.cache_misses += 1;
        }

        let ffmpeg = resolve_ffmpeg(&app);
        let frame_rate = probe.frame_rate;
        let mut req = OneFrameRequest {
            src_path: &path_for_task,
            source: &source,
            index,
            width: out_width,
            height: out_height,
            quality: &quality,
            bit_depth,
        };
        let first = decode_one_frame(&ffmpeg, &req);
        let (frame_index, rgba) = match first {
            Some(bytes) => (index, bytes),
            None if index == 0 => return Ok(None),
            None => {
                // Past the real end: bisect for the last frame (Electron's
                // `getFrame` fallback, simplified to frame-level probes).
                let (mut low, mut high) = (0u64, index);
                let mut best: Option<(u64, Vec<u8>)> = None;
                while high - low > 1 {
                    let mid = (low + high) / 2;
                    req.index = mid;
                    match decode_one_frame(&ffmpeg, &req) {
                        Some(bytes) => {
                            best = Some((mid, bytes));
                            low = mid;
                        }
                        None => high = mid,
                    }
                }
                match best {
                    Some(pair) => pair,
                    None => {
                        req.index = low;
                        match decode_one_frame(&ffmpeg, &req) {
                            Some(bytes) => (low, bytes),
                            None => return Ok(None),
                        }
                    }
                }
            }
        };
        if frame_index != index {
            remember_last_frame(&path_for_task, frame_index);
        }
        let frame = make_frame(out_width, out_height, frame_index, frame_rate, rgba, bit_depth);
        if let Ok(mut state) = native_decode_state().lock() {
            cache_put(
                &mut state,
                format!("{prefix}|{frame_index}"),
                frame.clone(),
            );
        }
        Ok(Some(frame))
    })
    .await
    .map_err(|e| format!("media_native_frame task failed for {path}: {e}"))?
}

/// `media_native_stats` — Electron `nativeDecodeService().getStats()`.
/// `streamsLive` is always 0 in the one-shot port (see module docs).
#[tauri::command]
pub fn media_native_stats() -> NativeStats {
    let state = native_decode_state().lock().unwrap_or_else(|e| e.into_inner());
    NativeStats {
        cache_hits: state.cache_hits,
        cache_misses: state.cache_misses,
        streams_started: state.streams_started,
        streams_live: 0,
        frames_decoded: state.frames_decoded,
        full_quality_frames: state.full_quality_frames,
        cache_bytes: state.cache_bytes,
        cache_frames: state.cache.len() as u64,
    }
}

// ---------------------------------------------------------------------------
// Tests (pure builders / parsers; ffmpeg itself is not spawned here)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(args: &[String]) -> String {
        args.join(" ")
    }

    #[test]
    fn proxy_args_mirror_electron_libx264_low() {
        let args = build_proxy_args("in.mov", "out.mp4", "low", "libx264", true).unwrap();
        let j = joined(&args);
        assert!(j.contains("-y -hwaccel auto -i in.mov"), "{j}");
        assert!(j.contains("-vf scale=-2:540"), "{j}");
        assert!(j.contains("-c:v libx264 -preset ultrafast -crf 32 -g 30 -pix_fmt yuv420p -threads 0"), "{j}");
        assert!(j.contains("-c:a aac -b:a 128k -movflags +faststart -progress pipe:2 out.mp4"), "{j}");
    }

    #[test]
    fn proxy_args_hardware_encoder_takes_bitrate_and_macos_skips_hwaccel() {
        let args = build_proxy_args("in.mov", "out.mp4", "high", "h264_nvenc", false).unwrap();
        let j = joined(&args);
        assert!(!j.contains("-hwaccel"), "{j}");
        assert!(j.contains("scale=-2:1080"), "{j}");
        assert!(j.contains("-c:v h264_nvenc -b:v 6000k"), "{j}");
        assert!(!j.contains("-crf"), "{j}");
    }

    #[test]
    fn proxy_args_reject_unknown_preset() {
        assert!(build_proxy_args("in.mov", "out.mp4", "ultra", "libx264", true).is_err());
    }

    #[test]
    fn transcode_args_mp4_webm_mov() {
        let mp4 = build_transcode_args("in.mov", "out.mp4", "mp4", 5000, 192, "libx264").unwrap();
        let j = joined(&mp4);
        assert!(j.contains("-hwaccel auto -i in.mov"), "{j}");
        assert!(j.contains("-c:v libx264 -b:v 5000k -g 30 -pix_fmt yuv420p"), "{j}");
        assert!(j.contains("-c:a aac -b:a 192k -movflags +faststart"), "{j}");

        let webm = build_transcode_args("in.mov", "out.webm", "webm", 2500, 128, "h264_nvenc").unwrap();
        let j = joined(&webm);
        assert!(j.contains("-c:v libvpx-vp9 -b:v 2500k -threads 0"), "{j}");
        assert!(j.contains("-c:a libopus -b:a 128k"), "{j}");
        assert!(!j.contains("+faststart"), "{j}");

        let mov = build_transcode_args("in.mov", "out.mov", "mov", 5000, 192, "libx264").unwrap();
        assert!(!joined(&mov).contains("+faststart"));

        assert!(build_transcode_args("in.mov", "out.avi", "avi", 5000, 192, "libx264").is_err());
    }

    #[test]
    fn extract_audio_args_defaults() {
        let j = joined(&build_extract_audio_args("in.mov", "out.wav", 0, 2));
        assert_eq!(
            j,
            "-y -i in.mov -map 0:a:0 -vn -c:a pcm_f32le -ar 48000 -ac 2 -progress pipe:2 out.wav"
        );
        let j6 = joined(&build_extract_audio_args("in.mkv", "out.wav", 3, 6));
        assert!(j6.contains("-map 0:a:3") && j6.contains("-ac 6"), "{j6}");
    }

    #[test]
    fn raw_still_ffmpeg_args_first_frame_png() {
        let j = joined(&build_raw_still_ffmpeg_args("in.CR2", "out.png"));
        assert_eq!(j, "-y -hide_banner -nostdin -i in.CR2 -frames:v 1 out.png");
    }

    #[test]
    fn without_hwaccel_strips_pair_only() {
        let args: Vec<String> = ["-y", "-hwaccel", "auto", "-i", "in.mov"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(joined(&without_hwaccel(&args)), "-y -i in.mov");
        let plain = vec!["-y".to_string(), "-i".to_string()];
        assert_eq!(without_hwaccel(&plain), plain);
        // Trailing -hwaccel with a missing value must not panic.
        let odd = vec!["-hwaccel".to_string()];
        assert!(without_hwaccel(&odd).is_empty());
    }

    #[test]
    fn parse_encoders_skips_legend() {
        let sample = "Encoders:\n V..... = Video\n ------\n V....D libx264              libx264 H.264\n V..... h264_nvenc           NVIDIA NVENC\n A..... aac                  AAC\n";
        assert_eq!(
            parse_encoders(sample),
            vec!["libx264".to_string(), "h264_nvenc".to_string(), "aac".to_string()]
        );
        assert!(parse_encoders("").is_empty());
    }

    #[test]
    fn pick_encoder_prefers_platform_hardware_never_vaapi() {
        let picked = pick_h264_encoder(&[
            "libx264".to_string(),
            "h264_vaapi".to_string(),
            "h264_nvenc".to_string(),
        ]);
        // On macOS the preference lacks nvenc, so libx264 wins; elsewhere nvenc.
        if std::env::consts::OS == "macos" {
            assert_eq!(picked, "libx264");
        } else {
            assert_eq!(picked, "h264_nvenc");
        }
        assert_eq!(pick_h264_encoder(&[]), "libx264");
        assert!(is_hardware_encoder("h264_qsv"));
        assert!(!is_hardware_encoder("libx264"));
    }

    #[test]
    fn blocked_hosts_mirror_electron_ranges() {
        // OPENREEL_ALLOW_LOCAL_FETCH must not leak from the environment.
        std::env::remove_var("OPENREEL_ALLOW_LOCAL_FETCH");
        for host in [
            "localhost",
            "api.localhost",
            "example.local",
            "::1",
            "[::1]",
            "0.0.0.0",
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.10",
            "172.16.0.5",
            "172.31.255.1",
            "169.254.1.1",
            "100.64.0.1",
            "100.127.0.1",
            "0.9.9.9",
        ] {
            assert!(is_blocked_host(host), "{host} should be blocked");
        }
        for host in ["example.com", "172.32.0.1", "100.128.0.1", "8.8.8.8", "192.169.0.1"] {
            assert!(!is_blocked_host(host), "{host} should be allowed");
        }
    }

    #[test]
    fn download_ext_from_url_then_content_type() {
        let url = reqwest::Url::parse("https://cdn.example.com/a/b/clip.MP4?x=1").unwrap();
        assert_eq!(download_ext(&url, ""), "mp4");
        let bare = reqwest::Url::parse("https://cdn.example.com/model").unwrap();
        assert_eq!(download_ext(&bare, "model/gltf-binary"), "glb");
        assert_eq!(download_ext(&bare, "application/octet-stream"), "bin");
    }

    #[test]
    fn fetch_err_shape_mirrors_electron() {
        let r = fetch_err("Invalid URL".to_string(), 0);
        assert!(!r.ok);
        assert_eq!(r.status, 0);
        assert_eq!(r.status_text, "Invalid URL");
        assert_eq!(r.error.as_deref(), Some("Invalid URL"));
        assert!(r.body.is_empty() && r.content_type.is_empty());
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["statusText"], "Invalid URL");
        assert_eq!(v["contentType"], "");
        assert!(v.get("path").is_none());
    }

    #[test]
    fn sips_size_parsing() {
        let out = "/tmp/x.png\n  pixelWidth: 6000\n  pixelHeight: 4000\n";
        assert_eq!(parse_sips_size(out), Some((6000, 4000)));
        assert_eq!(parse_sips_size("nope"), None);
    }

    #[test]
    fn exact_frame_rate_snaps_broadcast_rates() {
        assert!((exact_frame_rate(23.98) - 24000.0 / 1001.0).abs() < 1e-9);
        assert!((exact_frame_rate(59.94) - 60000.0 / 1001.0).abs() < 1e-9);
        assert_eq!(exact_frame_rate(25.0), 25.0);
    }

    #[test]
    fn frame_index_and_sizing_helpers() {
        assert_eq!(frame_index_at(1.0, 25.0, 100), 25);
        assert_eq!(frame_index_at(999.0, 25.0, 100), 99);
        assert_eq!(frame_index_at(-3.0, 25.0, 100), 0);
        assert_eq!(even_width(Some(1919), 1920), 1918);
        assert_eq!(even_width(None, 1280), 1280);
        assert_eq!(output_height(960, 1920, 1080), 540);
        assert_eq!(rotation_filters(90), vec!["transpose=1"]);
        assert_eq!(rotation_filters(180), vec!["hflip", "vflip"]);
        assert_eq!(rotation_filters(270), vec!["transpose=2"]);
        assert!(rotation_filters(0).is_empty());
        assert!(rotation_filters(-90) == vec!["transpose=2"]);
    }

    #[test]
    fn decode_args_mirror_build_decode_args_one_shot() {
        let args = build_decode_args(&DecodeSpec {
            src_path: "in.mov",
            start_frame: 48,
            frame_rate: 24.0,
            width: 1280,
            height: 720,
            rotation: 90,
            quality: "full",
            bit_depth: 8,
            matrix: "bt709",
        });
        let j = joined(&args);
        assert!(j.starts_with("-hide_banner -loglevel error -nostdin -noautorotate"), "{j}");
        assert!(j.contains("-ss 1.989583 -i in.mov -map 0:v:0 -an -sn -dn"), "{j}");
        assert!(j.contains("-vf transpose=1,scale=1280:720:flags=bicubic+accurate_rnd+full_chroma_int:in_color_matrix=bt709"), "{j}");
        assert!(j.contains("-pix_fmt rgba -fps_mode passthrough -frames:v 1 -f rawvideo -"), "{j}");

        let first = build_decode_args(&DecodeSpec {
            src_path: "in.mov",
            start_frame: 0,
            frame_rate: 24.0,
            width: 640,
            height: 360,
            rotation: 0,
            quality: "preview",
            bit_depth: 16,
            matrix: "bt601",
        });
        let j = joined(&first);
        assert!(!j.contains("-ss"), "{j}");
        assert!(j.contains("scale=640:360:flags=fast_bilinear:in_color_matrix=bt601"), "{j}");
        assert!(j.contains("-pix_fmt rgba64le"), "{j}");
    }

    #[test]
    fn source_color_parsing_ignores_unknown() {
        let stderr = "Stream #0:0: Video: prores, yuv422p10le(bt709, progressive), 1920x1080\n[Parsed_showinfo_0 @ 0x1] n:0 pts:0 color_range:tv color_space:bt709 color_primaries:bt709 color_trc:bt709\n";
        let color = parse_source_color(stderr).expect("colour");
        assert_eq!(color.range.as_deref(), Some("tv"));
        assert_eq!(color.matrix.as_deref(), Some("bt709"));
        assert_eq!(color.transfer.as_deref(), Some("bt709"));

        let untagged = "Stream #0:0: Video: prores, yuv422p10le, 1920x1080\n[Parsed_showinfo_0 @ 0x1] color_range:unknown color_space:unknown color_primaries:unspecified color_trc:unknown\n";
        assert!(parse_source_color(untagged).is_none());
        assert!(parse_source_color("Stream #0:1: Audio: pcm_s16le").is_none());
    }

    #[test]
    fn hash_is_stable_and_distinct() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_ne!(fnv1a64(b"https://a.example/x"), fnv1a64(b"https://b.example/x"));
    }
}
