//! Export probe / prepare commands (T88): Rust ports of the Electron
//! sidecar probes and staged-audio helpers that the Tauri bridge shim
//! (`apps/web/src/desktop/tauri-bridge.ts`, `export.*`) currently routes
//! through `invokeOrUnavailable` because `commands/ffmpeg.rs` ports only
//! `probe_hardware` / `export_start` / `export_cancel`.
//!
//! Electron sources mirrored here:
//! - `apps/desktop/src/main/sidecar/probe-source.ts` (`probeSource`,
//!   `probeGopTypes`, `assertLocalSourcePath`)
//! - `apps/desktop/src/main/sidecar/smart-audio.ts` (`probeAudioSource` /
//!   `parseAudioProbe`, plus the plan validation in `validateAudioPlan`)
//! - `apps/desktop/src/main/ipc/dolby-audio.ts` + `sidecar/dolby-args.ts`
//!   (`encodeDolbyAudio` -> WAV in, raw AC-3/E-AC-3 bytes out)
//! - `apps/desktop/src/main/ipc/export.ts` (`writeAudioWav` /
//!   `writeAudioChunk` / `finishAudio` staged WAV writes;
//!   `prepareAudioCopy` / `copyExportRun` -- see DEFERRED below)
//! - `packages/core/src/export/dolby.ts` (`dolbyEncodeArgs`,
//!   `clampDolbyBitrate`, `DOLBY_5_1_CHANNELMAP`)
//!
//! Commands (Tauri converts snake_case <-> the camelCase the shim sends):
//! - `export_probe_source(path)` -> `Option<SourceProbe>` (`null` when the
//!   path is not an absolute local file or ffmpeg sees no video stream,
//!   exactly like Electron's `probeSource` resolving `null`).
//! - `export_probe_gop_types(path, startTime, frames)` ->
//!   `Option<GopTypesProbe { types, firstTime }>` (Electron shape; the
//!   task brief's `{keyframeCount, gop}` guess does not match any caller
//!   -- `native-ffmpeg-backend.ts` reads `result.types` /
//!   `result.firstTime`).
//! - `export_probe_audio_source(path)` -> `Option<AudioSourceProbe>`
//!   (first audio stream, from `ffmpeg -c copy -f framecrc` like Electron).
//! - `export_encode_dolby_audio(wav, codec, channels, bitrateKbps,
//!   sampleRate, dialnorm)` -> `Vec<u8>` (raw `.ac3`/`.ec3` elementary
//!   stream bytes; Electron returns an `ArrayBuffer`, so the integrator
//!   must wrap the number array the shim receives if the caller needs a
//!   real `ArrayBuffer`).
//! - `export_write_audio_wav(jobId, wav[, audioWavPath])`,
//!   `export_write_audio_chunk(jobId, chunk, position[, audioWavPath])`,
//!   `export_finish_audio(jobId[, audioWavPath])` -> staged-WAV registry
//!   `{ jobId, path, audioWavPath, bytes }` (Electron returns `void`; the
//!   extra fields are ignored by JS callers and let a future spawn path
//!   find the file). See the WAV registry note below.
//! - `export_prepare_audio_copy(jobId, plan)` -> `{ declined?: string }`
//!   (DEFERRED execution, see below).
//! - `export_copy_run(jobId, sourcePath, sourceStart, outputStartFrame,
//!   frames, sourceSize?, sourceMtimeMs?, sourceContentHash?)` ->
//!   DEFERRED: always `Err("unavailable: export_copy_run: ...")` (see below).
//!
//! Probe timeouts (Electron has none; a hung ffmpeg must not wedge the
//! 1-frame-at-a-time invoke): source 30 s, GOP 60 s, audio framecrc 120 s.
//! On timeout the child is killed and the probe resolves `null`, like a
//! spawn failure. GOP frames are capped at 100_000 (the frontend asks for
//! at most `MAX_TAIL_PROBE_FRAMES` = 600); an over-cap request is `null`.
//!
//! ffmpeg is launched with `std::process::Command` (like
//! `export_pipe.rs`, because no shell-plugin sidecar handle can stream
//! stderr/stdout back into an incremental parser here), resolved by a
//! local copy of `export_pipe.rs::resolve_ffmpeg_path`.
//!
//! WAV registry note: `export_pipe.rs` does NOT own the audio WAV (frames
//! go to ffmpeg stdin; the WAV is a file argv input), and
//! `export_segments.rs` has its own registry for *segment* sessions, so
//! the legacy per-job staged WAV is implemented here as a small
//! `jobId -> temp file` registry (Electron's `jobs` map entry reduced to
//! the audio staging half: positioned writes into one lazily opened
//! handle, closed+finalized by `finish`). Two integration facts the
//! integrator must know: (1) there is no Tauri `export_start` session
//! tying `jobId` to encoder args, so the registry mints its own temp
//! path unless the optional `audioWavPath` arg supplies one --
//! `tauri-export-backend.ts` currently reserves its own path via
//! `fs.tempFilePath("wav")` (which does not create the file) and never
//! sends it, so it must either pass it or use the `finish` result path
//! when building argv, or the staged audio lands in a file ffmpeg never
//! opens; (2) nothing here deletes the staged WAV (Electron deletes it
//! in job cleanup) -- it stays under `<tmp>/openreel-temp/` for the
//! stale-temp sweep.
//!
//! DEFERRED (unsafe to guess, per task): `export_prepare_audio_copy`'s
//! file-writing half and `export_copy_run`. Electron binds both to a
//! live `SmartExportSession` (`main/sidecar/smart-export.ts`): a shared
//! MPEG-TS sink every copy/encode run appends to in timeline order, the
//! session's frame rate and stream-match (needed to pin copy timestamps
//! and to pick the ProRes file-per-run branch), the final assemble pass,
//! and a per-job source-fingerprint cache (two-level SHA-256 over every
//! byte, `main/sidecar/source-guard.ts`). The Tauri payloads carry none
//! of that state (the run object has no `frameRate`/codec, the plan has
//! no sink), and there is no smart-session state in the Rust backend to
//! attach to, so a standalone ffmpeg copy would write MPEG-TS nobody
//! assembles. Instead: `prepare` still ports Electron's plan validation
//! (`smart-audio.ts::validateAudioPlan`) and then resolves
//! `{ declined: "unavailable: export_prepare_audio_copy: ..." }`, which
//! the frontend treats as "render and encode the audio instead" (the
//! safe fallback); `copy_run` resolves the structured
//! `Err("unavailable: export_copy_run: ...")` no-backend error (the same
//! message shape the shim's `invokeOrUnavailable` produces today, so
//! smart-render callers fail exactly as they do unregistered).
//!
//! INTEGRATION for `src/lib.rs` / `src/commands/mod.rs` (this file only;
//! the integrator owns the single handler list):
//! - `commands/mod.rs`: add `pub mod export_probe;`
//! - `lib.rs` `run()`: add `.manage(commands::export_probe::ExportProbeState::default())`
//!   and register in the one `generate_handler!`:
//!   `commands::export_probe::export_probe_source`,
//!   `commands::export_probe::export_probe_gop_types`,
//!   `commands::export_probe::export_probe_audio_source`,
//!   `commands::export_probe::export_encode_dolby_audio`,
//!   `commands::export_probe::export_write_audio_wav`,
//!   `commands::export_probe::export_write_audio_chunk`,
//!   `commands::export_probe::export_finish_audio`,
//!   `commands::export_probe::export_prepare_audio_copy`,
//!   `commands::export_probe::export_copy_run`
//! - Shim (`tauri-bridge.ts`): swap the nine `export.*` entries listed in
//!   the header from `invokeOrUnavailable(...)` to `inv(...)` (keeping
//!   `invokeOrUnavailable` for the still-absent ones is also fine: a
//!   registered command that returns its `unavailable:` Err surfaces the
//!   same message).

use serde::Serialize;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::env;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager, State};

// ---------------------------------------------------------------------------
// ffmpeg resolution (copy of export_pipe.rs::resolve_ffmpeg_path)
// ---------------------------------------------------------------------------

/// Node-style platform names (`process.platform`), as in Electron/`ffmpeg.rs`.
fn platform_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

/// Node-style arch names (`process.arch`): `x64`, `arm64`, ...
fn arch_name() -> &'static str {
    match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

fn ffmpeg_bin_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

/// The triple-suffixed sidecar name Tauri uses in dev
/// (`binaries/ffmpeg-<triple>`), or `None` for an unmapped target.
fn target_triple() -> Option<&'static str> {
    Some(match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        _ => return None,
    })
}

/// Resolve the ffmpeg executable for `std::process::Command`, mirroring
/// Electron `ffmpeg-path.ts` and `export_pipe.rs::resolve_ffmpeg_path`:
/// env override -> bundled sidecar next to the executable (installed and
/// dev triple-suffixed names) -> resource dir -> dev tree under
/// `apps/desktop/resources/bin/<platform>-<arch>/`.
fn resolve_ffmpeg_path(app: &AppHandle) -> Result<PathBuf, String> {
    for key in ["OPENEDITOR_FFMPEG_PATH", "OPENREEL_FFMPEG_PATH"] {
        if let Ok(value) = env::var(key) {
            let trimmed = value.trim();
            let path = PathBuf::from(trimmed);
            if !trimmed.is_empty() && path.is_file() {
                return Ok(path);
            }
        }
    }

    let bin = ffmpeg_bin_name();
    let slot = format!("{}-{}", platform_name(), arch_name());
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(bin));
            if let Some(triple) = target_triple() {
                let suffixed = format!(
                    "ffmpeg-{triple}{}",
                    if cfg!(windows) { ".exe" } else { "" }
                );
                candidates.push(dir.join(&suffixed));
                candidates.push(dir.join("binaries").join(&suffixed));
            }
        }
    }

    if let Ok(resource_dir) = app.path().resource_dir() {
        candidates.push(resource_dir.join("bin").join(&slot).join(bin));
        candidates.push(resource_dir.join(&slot).join(bin));
        candidates.push(resource_dir.join(bin));
    }

    let rel = Path::new("resources")
        .join("bin")
        .join(&slot)
        .join(bin);
    let mut starts: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            starts.push(dir.to_path_buf());
        }
    }
    if let Ok(cwd) = env::current_dir() {
        starts.push(cwd);
    }
    for start in &starts {
        for anc in start.ancestors().take(10) {
            candidates.push(anc.join("apps/desktop").join(&rel));
            candidates.push(anc.join("desktop").join(&rel));
            candidates.push(anc.join("../../apps/desktop").join(&rel));
        }
    }

    for cand in &candidates {
        if cand.is_file() {
            return Ok(cand.clone());
        }
    }
    Err(format!(
        "no ffmpeg binary found (checked the OPENEDITOR_FFMPEG_PATH / \
         OPENREEL_FFMPEG_PATH overrides, the bundled sidecar next to the \
         executable, the resource dir, and apps/desktop/resources/bin/{slot} \
         under the exe/cwd ancestors); set OPENEDITOR_FFMPEG_PATH"
    ))
}

// ---------------------------------------------------------------------------
// Running ffmpeg to completion with streamed output (blocking; callers wrap
// in spawn_blocking). Two reader threads forward chunks over a channel so
// the main loop can feed incremental parsers without buffering whole
// outputs (framecrc of a long file must not be held in memory).
// ---------------------------------------------------------------------------

struct RunOutcome {
    code: Option<i32>,
}

fn spawn_chunk_reader<R: Read + Send + 'static>(
    mut pipe: R,
    is_stdout: bool,
    tx: mpsc::Sender<(bool, Vec<u8>)>,
) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send((is_stdout, buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
    });
}

fn run_ffmpeg<F>(
    ffmpeg: &Path,
    args: &[String],
    timeout: Option<Duration>,
    mut on_chunk: F,
) -> Result<RunOutcome, String>
where
    F: FnMut(bool, &[u8]),
{
    let mut child = Command::new(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", ffmpeg.display()))?;

    let (tx, rx) = mpsc::channel::<(bool, Vec<u8>)>();
    if let Some(pipe) = child.stdout.take() {
        spawn_chunk_reader(pipe, true, tx.clone());
    }
    if let Some(pipe) = child.stderr.take() {
        spawn_chunk_reader(pipe, false, tx.clone());
    }
    drop(tx);

    let deadline = timeout.map(|d| Instant::now() + d);
    let mut timed_out = false;
    loop {
        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok((is_stdout, chunk)) => on_chunk(is_stdout, &chunk),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                match child.try_wait() {
                    // Exited but pipes still draining: keep receiving.
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        if deadline.is_some_and(|d| Instant::now() >= d) {
                            timed_out = true;
                            let _ = child.kill();
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    // Reap. After a timeout the kill above makes this prompt; otherwise the
    // pipes only close at exit, but bound the wait anyway so a child that
    // closed its descriptors and kept running cannot hang the command.
    let grace = Instant::now() + Duration::from_secs(5);
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {
                if timed_out || Instant::now() >= grace {
                    let _ = child.kill();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break None,
        }
    };
    Ok(RunOutcome { code })
}

/// Append `chunk` to `buf`, keeping only the last `keep` bytes (Electron's
/// `stderr.slice(-N)` tail behaviour).
fn push_tail_bytes(buf: &mut Vec<u8>, chunk: &[u8], keep: usize) {
    buf.extend_from_slice(chunk);
    if buf.len() > keep {
        buf.drain(..buf.len() - keep);
    }
}

/// Feed complete `\n`-terminated lines from `chunk` (carrying any partial
/// tail in `partial`) to `on_line`.
fn push_lines(partial: &mut String, chunk: &[u8], on_line: &mut dyn FnMut(&str)) {
    partial.push_str(&String::from_utf8_lossy(chunk));
    while let Some(pos) = partial.find('\n') {
        let line: String = partial[..pos].to_string();
        partial.drain(..=pos);
        on_line(line.trim_end_matches('\r'));
    }
}

/// Unique suffix for temp file names (pid + time + per-process counter).
fn unique_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!("{}-{nanos:x}-{n}", std::process::id())
}

/// Lock without panicking on a poisoned mutex (segments.rs pattern).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

// ---------------------------------------------------------------------------
// Electron `assertLocalSourcePath` (probe-source.ts): only an absolute
// local file path is accepted (ffmpeg -i would otherwise open URLs and
// pseudo-protocols). Electron probes resolve `null` for a bad path rather
// than throwing, except `copyExportRun`/`prepareAudioCopy` which throw;
// the probes here mirror the `null` behaviour.
// ---------------------------------------------------------------------------

fn is_local_source_path(source_path: &str) -> bool {
    if source_path.contains('\0') {
        return false;
    }
    if Path::new(source_path).is_absolute() {
        return true;
    }
    // Node `path.isAbsolute` on Windows also accepts rooted paths
    // without a drive letter ("/media/a.wav"); Rust's does not.
    cfg!(windows) && (source_path.starts_with('/') || source_path.starts_with('\\'))
}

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

// ---------------------------------------------------------------------------
// export_probe_source (probe-source.ts: SourceProbe / parseSourceProbe)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceProbe {
    pub codec: String,
    pub pixel_format: String,
    pub color: SourceProbeColor,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceProbeColor {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matrix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primaries: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<String>,
}

fn known_color(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty() && v != "unknown" && v != "unspecified")
}

fn color_value_after(stderr: &str, keyword: &str, from: usize) -> Option<String> {
    let pos = stderr[from..].find(keyword)? + from + keyword.len();
    let rest = &stderr[pos..];
    let token: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace())
        .collect();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// Port of `parseSourceProbe`: codec + pixel format from the `Stream ...:
/// Video:` line, colour fields from the first frame's `showinfo` line
/// (`color_range:X color_space:Y color_primaries:Z color_trc:W`).
fn parse_source_probe(stderr: &str) -> Option<SourceProbe> {
    let mut found: Option<(String, String)> = None;
    for line in stderr.lines() {
        let Some(video_pos) = line.find("Video:") else {
            continue;
        };
        let bytes = line.as_bytes();
        let mut i = skip_ws(bytes, video_pos + "Video:".len());
        let (codec, next) = read_word(bytes, i);
        if codec.is_empty() {
            continue;
        }
        i = next;
        let Some(comma) = find_depth0_comma(bytes, i) else {
            continue;
        };
        i = skip_ws(bytes, comma + 1);
        let (pixel_format, _) = read_word(bytes, i);
        if pixel_format.is_empty() {
            continue;
        }
        found = Some((codec, pixel_format));
        break;
    }
    let (codec, pixel_format) = found?;

    // Electron requires all four keywords in order on the showinfo line;
    // read them sequentially so a line missing one still yields the rest
    // only when the following keywords are present in order.
    let mut color = SourceProbeColor::default();
    if let Some(range_pos) = stderr.find("color_range:") {
        let range = color_value_after(stderr, "color_range:", range_pos);
        let matrix =
            color_value_after(stderr, "color_space:", range_pos + "color_range:".len());
        let primaries = color_value_after(
            stderr,
            "color_primaries:",
            range_pos + "color_range:".len(),
        );
        let transfer =
            color_value_after(stderr, "color_trc:", range_pos + "color_range:".len());
        color.range = known_color(range);
        color.matrix = known_color(matrix);
        color.primaries = known_color(primaries);
        color.transfer = known_color(transfer);
    }

    Some(SourceProbe {
        codec,
        pixel_format,
        color,
    })
}

const PROBE_SOURCE_TIMEOUT: Duration = Duration::from_secs(30);
const GOP_PROBE_TIMEOUT: Duration = Duration::from_secs(60);
const AUDIO_PROBE_TIMEOUT: Duration = Duration::from_secs(120);
/// Hard cap on decoded GOP-probe frames (frontend asks <= 600).
const MAX_GOP_PROBE_FRAMES: u64 = 100_000;

/// `export_probe_source(path)` -- decode one frame of the first video
/// stream (`-map 0:v:0 -frames:v 1 -vf showinfo`) and report codec, pixel
/// format and colour tags. `null` when ffmpeg cannot be run, the path is
/// not an absolute local file, or there is no video stream.
#[tauri::command]
pub async fn export_probe_source(
    app: AppHandle,
    path: String,
) -> Result<Option<SourceProbe>, String> {
    if !is_local_source_path(&path) {
        return Ok(None);
    }
    let ffmpeg = match resolve_ffmpeg_path(&app) {
        Ok(p) => p,
        Err(_) => return Ok(None),
    };
    let args: Vec<String> = [
        "-hide_banner",
        "-i",
        path.as_str(),
        "-map",
        "0:v:0",
        "-frames:v",
        "1",
        "-vf",
        "showinfo",
        "-f",
        "null",
        "-",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();

    let joined = tauri::async_runtime::spawn_blocking(move || {
        let mut stderr: Vec<u8> = Vec::new();
        let run = run_ffmpeg(&ffmpeg, &args, Some(PROBE_SOURCE_TIMEOUT), |is_stdout, chunk| {
            if !is_stdout {
                push_tail_bytes(&mut stderr, chunk, 262_144);
            }
        });
        run.map(|_| String::from_utf8_lossy(&stderr).into_owned())
    })
    .await;
    Ok(match joined {
        Ok(Ok(stderr)) => parse_source_probe(&stderr),
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// export_probe_gop_types (probe-source.ts: GopTypesProbe / parseGopTypes)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GopTypesProbe {
    /// One letter per frame ("I", "P", "B"), display order.
    pub types: String,
    /// Presentation time of the first decoded frame, seconds.
    pub first_time: f64,
}

/// One `showinfo` line -> (pts_time, picture type letter), the manual
/// equivalent of Electron's regex
/// `/showinfo[^\n]*? pts_time:\s*(-?[\d.]+)[^\n]*? type:([A-Za-z?])/`.
fn parse_gop_line(line: &str) -> Option<(f64, char)> {
    if !line.contains("showinfo") {
        return None;
    }
    let pts_pos = line.find("pts_time:")? + "pts_time:".len();
    let rest = line[pts_pos..].trim_start();
    let number: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    let first_time: f64 = number.parse().ok()?;
    let after = &rest[number.len()..];
    let type_pos = after.find("type:")? + "type:".len();
    let kind = after[type_pos..].chars().next()?;
    if kind.is_ascii_alphabetic() || kind == '?' {
        Some((first_time, kind))
    } else {
        None
    }
}

#[allow(dead_code)]
fn parse_gop_types(stderr: &str) -> Option<GopTypesProbe> {
    let mut types = String::new();
    let mut first_time: Option<f64> = None;
    for line in stderr.lines() {
        if let Some((pts, kind)) = parse_gop_line(line) {
            if first_time.is_none() {
                first_time = Some(pts);
            }
            types.push(kind);
        }
    }
    match first_time {
        Some(t) if t.is_finite() => Some(GopTypesProbe {
            types,
            first_time: t,
        }),
        _ => None,
    }
}

/// `export_probe_gop_types(path, startTime, frames)` -- picture types of
/// `frames` frames from the key frame at `startTime` (Electron argv
/// verbatim, including the `-ss startTime - 0.002` hair-before seek and
/// `-copyts` so `firstTime` is in the file's own timeline). `null` for a
/// bad path, non-positive frames, negative start, over-cap frames, or no
/// decodable frames -- Electron's null cases plus the caps above.
#[tauri::command]
pub async fn export_probe_gop_types(
    app: AppHandle,
    path: String,
    start_time: f64,
    frames: f64,
) -> Result<Option<GopTypesProbe>, String> {
    // partial_cmp makes the incomparable case explicit: NaN yields None, so
    // both checks fail and this returns Ok(None) -- preserving Electron's
    // `!(frames > 0) || !(startTime >= 0)` null cases (probe-source.ts),
    // where NaN also resolves null. +inf passes the frames check but is
    // rejected by the is_finite checks, as before.
    let frames_ok = matches!(frames.partial_cmp(&0.0), Some(Ordering::Greater));
    let start_ok = matches!(
        start_time.partial_cmp(&0.0),
        Some(Ordering::Greater | Ordering::Equal)
    );
    if !is_local_source_path(&path)
        || !frames_ok
        || !frames.is_finite()
        || !start_ok
        || !start_time.is_finite()
    {
        return Ok(None);
    }
    let frame_count = frames.floor();
    if frame_count > MAX_GOP_PROBE_FRAMES as f64 {
        return Ok(None);
    }
    let ffmpeg = match resolve_ffmpeg_path(&app) {
        Ok(p) => p,
        Err(_) => return Ok(None),
    };
    let seek = (start_time - 0.002).max(0.0);
    let args: Vec<String> = vec![
        "-hide_banner".to_string(),
        "-copyts".to_string(),
        "-seek_timestamp".to_string(),
        "1".to_string(),
        "-ss".to_string(),
        format!("{seek:.6}"),
        "-i".to_string(),
        path,
        "-map".to_string(),
        "0:v:0".to_string(),
        "-frames:v".to_string(),
        format!("{}", frame_count as u64),
        "-vf".to_string(),
        "showinfo".to_string(),
        "-an".to_string(),
        "-sn".to_string(),
        "-dn".to_string(),
        "-f".to_string(),
        "null".to_string(),
        "-".to_string(),
    ];

    let joined = tauri::async_runtime::spawn_blocking(move || {
        let mut types = String::new();
        let mut first_time: Option<f64> = None;
        let mut partial = String::new();
        let run = run_ffmpeg(&ffmpeg, &args, Some(GOP_PROBE_TIMEOUT), |_is_stdout, chunk| {
            let mut on_line = |line: &str| {
                if let Some((pts, kind)) = parse_gop_line(line) {
                    if first_time.is_none() {
                        first_time = Some(pts);
                    }
                    types.push(kind);
                }
            };
            push_lines(&mut partial, chunk, &mut on_line);
        });
        // A trailing line without \n still counts (Electron splits the
        // whole stderr, last partial line included).
        if !partial.is_empty() {
            if let Some((pts, kind)) = parse_gop_line(&partial.clone()) {
                if first_time.is_none() {
                    first_time = Some(pts);
                }
                types.push(kind);
            }
        }
        run.map(|_| match first_time {
            Some(t) if t.is_finite() => Some(GopTypesProbe {
                types,
                first_time: t,
            }),
            _ => None,
        })
    })
    .await;
    Ok(match joined {
        Ok(Ok(probe)) => probe,
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// export_probe_audio_source (smart-audio.ts: AudioSourceProbe /
// parseAudioProbe). The framecrc packet list is consumed incrementally:
// only the running packet statistics are kept, never the whole listing.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSourceProbe {
    /// ffmpeg codec name ("aac", "pcm_s16le", ...).
    pub codec: String,
    /// "LC" for AAC-LC; absent for PCM.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub sample_rate: u32,
    pub channels: u32,
    /// Decoder sample format ("fltp", "s16", ...).
    pub sample_format: String,
    pub bitrate_kbps: u64,
    /// Presentation time of the first packet in samples.
    pub first_pts: f64,
    /// Samples per packet when uniform, else 0.
    pub frame_samples: f64,
    pub packets: u64,
    /// End of the last packet in samples.
    pub end_samples: f64,
}

/// Incremental `framecrc` packet statistics, mirroring the loop in
/// Electron's `parseAudioProbe` (including its uniform-duration check,
/// which compares each packet's predecessor duration with the first).
#[derive(Default)]
struct FramecrcStats {
    timebase: Option<u64>,
    packets: u64,
    first_pts: Option<f64>,
    last_pts: f64,
    last_duration: f64,
    first_duration: f64,
    uniform: bool,
    bytes: f64,
}

impl FramecrcStats {
    fn feed_line(&mut self, line: &str) {
        if line.starts_with('#') {
            if let Some(pos) = line.find("#tb 0: 1/") {
                let digits: String = line[pos + "#tb 0: 1/".len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(tb) = digits.parse::<u64>() {
                    self.timebase = Some(tb);
                }
            }
            return;
        }
        let fields: Vec<&str> = line.split(',').map(|part| part.trim()).collect();
        if fields.len() < 6 {
            return;
        }
        let Ok(pts) = fields[2].parse::<f64>() else {
            return;
        };
        let Ok(duration) = fields[3].parse::<f64>() else {
            return;
        };
        let size: f64 = fields[4].parse().unwrap_or(0.0);
        if !pts.is_finite() || !duration.is_finite() {
            return;
        }
        if self.first_pts.is_none() {
            self.first_pts = Some(pts);
            self.first_duration = duration;
            self.uniform = true;
        } else if self.last_duration != self.first_duration {
            self.uniform = false;
        }
        self.packets += 1;
        self.last_pts = pts;
        self.last_duration = duration;
        self.bytes += size;
    }
}

fn channel_count(text: &str) -> u32 {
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

struct ParsedAudioStream {
    codec: String,
    profile: Option<String>,
    sample_rate: u32,
    channels: u32,
    sample_format: String,
    bitrate_kbps: Option<u64>,
}

/// Manual port of Electron's stream regex:
/// `/Audio: ([A-Za-z0-9_]+)(?: \(([^)]*)\))?[^,\n]*, (\d+) Hz, ([^,\n]+), ([A-Za-z0-9]+)(?:\s*\([^)]*\))?(?:, (\d+) kb\/s)?/`
fn parse_audio_stream_line(line: &str) -> Option<ParsedAudioStream> {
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

fn build_audio_probe(stderr: &str, stats: &FramecrcStats) -> Option<AudioSourceProbe> {
    let stream = stderr.lines().find_map(parse_audio_stream_line)?;
    let tb = stats.timebase?;
    let first_pts_ticks = stats.first_pts?;
    if stats.packets == 0 || stream.sample_rate == 0 || tb == 0 {
        return None;
    }
    let to_samples = |ticks: f64| (ticks * stream.sample_rate as f64) / tb as f64;
    let end = to_samples(stats.last_pts + stats.last_duration);
    let start = to_samples(first_pts_ticks);
    let length_seconds = (end - start.min(0.0)) / stream.sample_rate as f64;
    let bitrate_kbps = match stream.bitrate_kbps {
        Some(n) => n,
        None => {
            if length_seconds > 0.0 {
                ((stats.bytes * 8.0) / length_seconds / 1000.0).round() as u64
            } else {
                0
            }
        }
    };
    Some(AudioSourceProbe {
        codec: stream.codec,
        profile: stream.profile,
        sample_rate: stream.sample_rate,
        channels: stream.channels,
        sample_format: stream.sample_format,
        bitrate_kbps,
        first_pts: start,
        frame_samples: if stats.uniform {
            to_samples(stats.first_duration)
        } else {
            0.0
        },
        packets: stats.packets,
        end_samples: end,
    })
}

/// `export_probe_audio_source(path)` -- first audio stream as the packet
/// list shows it (`-map 0:a:0 -c copy -f framecrc`). `null` without
/// audio / on any spawn failure, like Electron.
#[tauri::command]
pub async fn export_probe_audio_source(
    app: AppHandle,
    path: String,
) -> Result<Option<AudioSourceProbe>, String> {
    if !is_local_source_path(&path) {
        return Ok(None);
    }
    let ffmpeg = match resolve_ffmpeg_path(&app) {
        Ok(p) => p,
        Err(_) => return Ok(None),
    };
    let args: Vec<String> = [
        "-hide_banner",
        "-i",
        path.as_str(),
        "-map",
        "0:a:0",
        "-c",
        "copy",
        "-f",
        "framecrc",
        "-",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();

    let joined = tauri::async_runtime::spawn_blocking(move || {
        let mut stats = FramecrcStats::default();
        let mut stderr: Vec<u8> = Vec::new();
        let mut partial = String::new();
        let run = run_ffmpeg(
            &ffmpeg,
            &args,
            Some(AUDIO_PROBE_TIMEOUT),
            |is_stdout, chunk| {
                if is_stdout {
                    let mut on_line = |line: &str| stats.feed_line(line);
                    push_lines(&mut partial, chunk, &mut on_line);
                } else {
                    push_tail_bytes(&mut stderr, chunk, 262_144);
                }
            },
        );
        if !partial.is_empty() {
            let last = partial.clone();
            stats.feed_line(&last);
        }
        run.map(|_| {
            let stderr = String::from_utf8_lossy(&stderr).into_owned();
            build_audio_probe(&stderr, &stats)
        })
    })
    .await;
    Ok(match joined {
        Ok(Ok(probe)) => probe,
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// export_encode_dolby_audio (ipc/dolby-audio.ts + sidecar/dolby-args.ts +
// core dolby.ts encode args)
// ---------------------------------------------------------------------------

const AC3_BITRATES_KBPS: &[u32] = &[192, 224, 256, 320, 384, 448, 512, 576, 640];
const EAC3_BITRATES_KBPS: &[u32] = &[192, 256, 320, 384, 448, 512, 576, 640, 768, 896, 1024];
const DOLBY_5_1_CHANNELMAP: &str = "channelmap=map=0|1|2|3|4|5:channel_layout=5.1(side)";

/// `clampDolbyBitrate`: nearest offered bitrate at or above `kbps`
/// (below the first: the first; above the last: the last; non-finite:
/// the first). `kbps` is an integer count here (schema-bounded).
fn clamp_dolby_bitrate(codec: &str, kbps: i64) -> u32 {
    let options: &[u32] = if codec == "eac3" {
        EAC3_BITRATES_KBPS
    } else {
        AC3_BITRATES_KBPS
    };
    let requested = kbps.max(0);
    for option in options {
        if *option as i64 >= requested {
            return *option;
        }
    }
    *options.last().unwrap_or(&640)
}

/// `dolbyEncodeArgs` (core): channelmap for 5.1, codec, clamped bitrate,
/// 44.1/48 kHz, clamped dialnorm.
fn dolby_encode_args(
    codec: &str,
    channels: u32,
    bitrate_kbps: i64,
    sample_rate: u32,
    dialnorm: i32,
) -> Vec<String> {
    let channels6 = channels > 2;
    let mut args: Vec<String> = Vec::new();
    if channels6 {
        args.push("-af".to_string());
        args.push(DOLBY_5_1_CHANNELMAP.to_string());
    }
    let rate = if sample_rate == 44100 { 44100 } else { 48000 };
    let dialnorm = dialnorm.clamp(-31, -1);
    args.extend([
        "-c:a".to_string(),
        codec.to_string(),
        "-b:a".to_string(),
        format!("{}k", clamp_dolby_bitrate(codec, bitrate_kbps)),
        "-ar".to_string(),
        rate.to_string(),
        "-dialnorm".to_string(),
        dialnorm.to_string(),
    ]);
    args
}

/// `buildDolbyStreamArgs`: `-y -i <wav> -vn <encode args> -f ac3|eac3 <out>`.
fn build_dolby_stream_args(
    input_path: &Path,
    output_path: &Path,
    codec: &str,
    channels: u32,
    bitrate_kbps: i64,
    sample_rate: u32,
    dialnorm: i32,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-y".to_string(),
        "-i".to_string(),
        input_path.to_string_lossy().into_owned(),
        "-vn".to_string(),
    ];
    args.extend(dolby_encode_args(
        codec,
        channels,
        bitrate_kbps,
        sample_rate,
        dialnorm,
    ));
    args.extend([
        "-f".to_string(),
        codec.to_string(),
        output_path.to_string_lossy().into_owned(),
    ]);
    args
}

/// `export_encode_dolby_audio(args)` -- encode a WAV mixdown (5.1 as
/// L R C LFE Ls Rs) into a raw AC-3/E-AC-3 elementary stream and return
/// its bytes. Validation mirrors `encodeDolbyAudioArgsSchema`
/// (`apps/desktop/src/shared/ipc-contract.ts`); temp files are removed
/// on every outcome (Electron `finally`).
#[tauri::command]
pub async fn export_encode_dolby_audio(
    app: AppHandle,
    wav: Vec<u8>,
    codec: String,
    channels: u32,
    bitrate_kbps: u32,
    sample_rate: u32,
    dialnorm: i32,
) -> Result<Vec<u8>, String> {
    if codec != "ac3" && codec != "eac3" {
        return Err(format!(
            "export_encode_dolby_audio: codec must be \"ac3\" or \"eac3\", got \"{codec}\""
        ));
    }
    if channels != 2 && channels != 6 {
        return Err(format!(
            "export_encode_dolby_audio: channels must be 2 or 6, got {channels}"
        ));
    }
    if !(32..=2048).contains(&bitrate_kbps) {
        return Err(format!(
            "export_encode_dolby_audio: bitrateKbps must be 32..=2048, got {bitrate_kbps}"
        ));
    }
    if sample_rate != 44100 && sample_rate != 48000 {
        return Err(format!(
            "export_encode_dolby_audio: sampleRate must be 44100 or 48000, got {sample_rate}"
        ));
    }
    if !(-31..=-1).contains(&dialnorm) {
        return Err(format!(
            "export_encode_dolby_audio: dialnorm must be -31..=-1, got {dialnorm}"
        ));
    }
    if wav.is_empty() {
        return Err("export_encode_dolby_audio: wav is empty".to_string());
    }
    let ffmpeg = resolve_ffmpeg_path(&app)?;

    let suffix = unique_suffix();
    let tmp = env::temp_dir();
    let input = tmp.join(format!("openreel-dolby-in-{suffix}.wav"));
    let ext = if codec == "eac3" { "ec3" } else { "ac3" };
    let output = tmp.join(format!("openreel-dolby-out-{suffix}.{ext}"));
    let args = build_dolby_stream_args(
        &input,
        &output,
        &codec,
        channels,
        bitrate_kbps as i64,
        sample_rate,
        dialnorm,
    );

    let result = tauri::async_runtime::spawn_blocking(move || -> Result<Vec<u8>, String> {
        std::fs::write(&input, &wav)
            .map_err(|e| format!("failed to write Dolby input WAV {}: {e}", input.display()))?;
        let mut stderr: Vec<u8> = Vec::new();
        let outcome = run_ffmpeg(&ffmpeg, &args, None, |is_stdout, chunk| {
            if !is_stdout {
                push_tail_bytes(&mut stderr, chunk, 4096);
            }
        })?;
        let tail = String::from_utf8_lossy(&stderr).into_owned();
        match outcome.code {
            Some(0) => {}
            Some(code) => {
                return Err(if tail.trim().is_empty() {
                    format!("ffmpeg exited with code {code}")
                } else {
                    format!("ffmpeg exited with code {code}: {}", tail.trim())
                })
            }
            None => {
                return Err(if tail.trim().is_empty() {
                    "ffmpeg exited without a code".to_string()
                } else {
                    format!("ffmpeg exited without a code: {}", tail.trim())
                })
            }
        }
        std::fs::read(&output)
            .map_err(|e| format!("failed to read Dolby output {}: {e}", output.display()))
    })
    .await
    .map_err(|e| e.to_string())?;

    // Remove temp files on every outcome (the paths were moved into the
    // blocking closure, so rebuild them from the same suffix here).
    let _ = std::fs::remove_file(tmp.join(format!("openreel-dolby-in-{suffix}.wav")));
    let _ = std::fs::remove_file(tmp.join(format!("openreel-dolby-out-{suffix}.{ext}")));
    result
}

// ---------------------------------------------------------------------------
// Staged audio WAV registry (Electron export.ts writeAudioWav /
// writeAudioChunk / finishAudio, minus the export-session spawn half).
// ---------------------------------------------------------------------------

/// Result of the staged-audio commands. Electron returns `void`; the
/// path/bytes fields exist for the integrator (see module docs).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportAudioStageResult {
    pub job_id: String,
    pub path: String,
    pub audio_wav_path: String,
    pub bytes: u64,
}

struct AudioJob {
    path: PathBuf,
    writer: Option<File>,
    len: u64,
    finished: bool,
}

/// Managed state for the staged-audio commands. Register with
/// `.manage(ExportProbeState::default())` in `lib.rs`. The probes and
/// the Dolby encode are stateless.
#[derive(Default)]
pub struct ExportProbeState {
    audio_jobs: Mutex<HashMap<String, AudioJob>>,
}

const WAV_HEADER_BYTES: usize = 44;
/// Defaults used only when finalizing raw PCM that never got a WAV
/// header chunk (the shim callers always write the header at offset 0,
/// whose RIFF fields are then patched instead -- see `finalize_wav`).
const DEFAULT_AUDIO_CHANNELS: u16 = 2;
const DEFAULT_AUDIO_SAMPLE_RATE: u32 = 48_000;

fn stage_result(job_id: &str, job: &AudioJob) -> ExportAudioStageResult {
    let path = job.path.to_string_lossy().into_owned();
    ExportAudioStageResult {
        job_id: job_id.to_string(),
        audio_wav_path: path.clone(),
        path,
        bytes: job.len,
    }
}

fn sanitise_job_id(job_id: &str) -> String {
    let cleaned: String = job_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "job".to_string()
    } else {
        cleaned
    }
}

/// Path for a new staged WAV: the caller-supplied absolute `audioWavPath`
/// when given (integrator wiring for `tauri-export-backend.ts`'s reserved
/// temp path), else a fresh file under `<tmp>/openreel-temp/` (Electron's
/// `appTempDir()` shape).
fn staged_wav_path(job_id: &str, requested: Option<String>) -> Result<PathBuf, String> {
    if let Some(requested) = requested {
        let trimmed = requested.trim();
        if !trimmed.is_empty() {
            if trimmed.contains('\0') || !Path::new(trimmed).is_absolute() {
                return Err("audioWavPath must be an absolute file path".to_string());
            }
            return Ok(PathBuf::from(trimmed));
        }
    }
    let dir = env::temp_dir().join("openreel-temp");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create temp dir {}: {e}", dir.display()))?;
    Ok(dir.join(format!(
        "openreel-export-audio-{}-{}.wav",
        sanitise_job_id(job_id),
        unique_suffix()
    )))
}

fn ensure_audio_job<'a>(
    jobs: &'a mut HashMap<String, AudioJob>,
    job_id: &str,
    audio_wav_path: Option<String>,
) -> Result<&'a mut AudioJob, String> {
    if !jobs.contains_key(job_id) {
        let path = staged_wav_path(job_id, audio_wav_path)?;
        jobs.insert(
            job_id.to_string(),
            AudioJob {
                path,
                writer: None,
                len: 0,
                finished: false,
            },
        );
    }
    Ok(jobs
        .get_mut(job_id)
        .expect("audio job just inserted/present"))
}

/// 44-byte PCM16 WAV header for `data_len` bytes (the `buildWavHeader`
/// format in native-ffmpeg-backend.ts; same builder as export_segments.rs).
fn build_wav_header(data_len: u64, channels: u16, sample_rate: u32) -> [u8; WAV_HEADER_BYTES] {
    let block_align = channels.saturating_mul(2);
    let byte_rate = sample_rate.saturating_mul(block_align as u32);
    let mut header = [0u8; WAV_HEADER_BYTES];
    let put = |header: &mut [u8; WAV_HEADER_BYTES], offset: usize, bytes: &[u8]| {
        header[offset..offset + bytes.len()].copy_from_slice(bytes);
    };
    put(&mut header, 0, b"RIFF");
    put(
        &mut header,
        4,
        &((WAV_HEADER_BYTES as u64 - 8).wrapping_add(data_len) as u32).to_le_bytes(),
    );
    put(&mut header, 8, b"WAVE");
    put(&mut header, 12, b"fmt ");
    put(&mut header, 16, &16u32.to_le_bytes());
    put(&mut header, 20, &1u16.to_le_bytes());
    put(&mut header, 22, &channels.to_le_bytes());
    put(&mut header, 24, &sample_rate.to_le_bytes());
    put(&mut header, 28, &byte_rate.to_le_bytes());
    put(&mut header, 32, &block_align.to_le_bytes());
    put(&mut header, 34, &16u16.to_le_bytes());
    put(&mut header, 36, b"data");
    put(&mut header, 40, &(data_len as u32).to_le_bytes());
    header
}

fn has_wav_header(path: &Path) -> bool {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let mut header = [0u8; WAV_HEADER_BYTES];
    file.read_exact(&mut header).is_ok()
        && &header[0..4] == b"RIFF"
        && &header[8..12] == b"WAVE"
        && &header[36..40] == b"data"
}

/// Finalize the staged WAV (same adaptive policy as
/// `export_segments.rs::finalize_wav_at_path`): RIFF-headed files (the
/// shim flow -- the renderer rewrites the header with real lengths at
/// offset 0 before finishing) get their size fields patched from the
/// actual file length; raw PCM gets a header prepended (defaults 2ch /
/// 48 kHz -- the legacy API carries no rate/channel fields, so callers
/// must write the header chunk themselves for anything else); a missing
/// file becomes a header-only WAV.
fn finalize_wav(path: &Path) -> Result<(), String> {
    let len = match std::fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(_) => {
            let header = build_wav_header(0, DEFAULT_AUDIO_CHANNELS, DEFAULT_AUDIO_SAMPLE_RATE);
            return std::fs::write(path, header)
                .map_err(|e| format!("failed to create WAV {}: {e}", path.display()));
        }
    };
    if len >= WAV_HEADER_BYTES as u64 && has_wav_header(path) {
        let data_len = len - WAV_HEADER_BYTES as u64;
        let mut file = OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|e| format!("failed to open WAV {}: {e}", path.display()))?;
        file.seek(SeekFrom::Start(4))
            .and_then(|_| {
                file.write_all(
                    &((WAV_HEADER_BYTES as u64 - 8).wrapping_add(data_len) as u32).to_le_bytes(),
                )
            })
            .and_then(|_| file.seek(SeekFrom::Start(40)))
            .and_then(|_| file.write_all(&(data_len as u32).to_le_bytes()))
            .and_then(|_| file.flush())
            .map_err(|e| format!("failed to patch WAV header {}: {e}", path.display()))?;
        return Ok(());
    }

    // Raw PCM: rename aside, write header + streamed copy, drop the raw.
    let raw_path = PathBuf::from(format!("{}.raw", path.display()));
    let _ = std::fs::remove_file(&raw_path);
    std::fs::rename(path, &raw_path)
        .map_err(|e| format!("failed to stage WAV {}: {e}", path.display()))?;
    let result = (|| -> Result<(), String> {
        let mut out = File::create(path)
            .map_err(|e| format!("failed to create WAV {}: {e}", path.display()))?;
        out.write_all(&build_wav_header(
            len,
            DEFAULT_AUDIO_CHANNELS,
            DEFAULT_AUDIO_SAMPLE_RATE,
        ))
        .map_err(|e| format!("failed to write WAV header {}: {e}", path.display()))?;
        let mut input = File::open(&raw_path)
            .map_err(|e| format!("failed to read WAV {}: {e}", raw_path.display()))?;
        std::io::copy(&mut input, &mut out)
            .map_err(|e| format!("failed to finalize WAV {}: {e}", path.display()))?;
        out.flush()
            .map_err(|e| format!("failed to flush WAV {}: {e}", path.display()))?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            let _ = std::fs::remove_file(&raw_path);
            Ok(())
        }
        Err(error) => {
            let _ = std::fs::remove_file(path);
            let _ = std::fs::rename(&raw_path, path);
            Err(error)
        }
    }
}

fn require_job_id(command: &str, job_id: &str) -> Result<(), String> {
    if job_id.trim().is_empty() {
        Err(format!("{command}: jobId is empty"))
    } else {
        Ok(())
    }
}

/// `export_write_audio_wav(jobId, wav)` -- write the whole mixdown WAV
/// (Electron truncates the job's WAV path, then starts the native job;
/// there is no session spawn here). A no-op once finished, mirroring
/// Electron's `if (entry.started) return`.
#[tauri::command]
pub async fn export_write_audio_wav(
    state: State<'_, ExportProbeState>,
    job_id: String,
    wav: Vec<u8>,
    audio_wav_path: Option<String>,
) -> Result<ExportAudioStageResult, String> {
    require_job_id("export_write_audio_wav", &job_id)?;
    let mut jobs = lock(&state.audio_jobs);
    let job = ensure_audio_job(&mut jobs, &job_id, audio_wav_path)?;
    if job.finished {
        return Ok(stage_result(&job_id, job));
    }
    job.writer.take();
    let path = job.path.clone();
    std::fs::write(&path, &wav)
        .map_err(|e| format!("failed to write audio WAV {}: {e}", path.display()))?;
    job.len = wav.len() as u64;
    Ok(stage_result(&job_id, job))
}

/// `export_write_audio_chunk(jobId, chunk, position)` -- positioned
/// write into the staged WAV (one lazily opened handle kept across
/// chunks, like Electron). Throws after `finish` with Electron's exact
/// message.
#[tauri::command]
pub async fn export_write_audio_chunk(
    state: State<'_, ExportProbeState>,
    job_id: String,
    chunk: Vec<u8>,
    position: u64,
    audio_wav_path: Option<String>,
) -> Result<ExportAudioStageResult, String> {
    require_job_id("export_write_audio_chunk", &job_id)?;
    let mut jobs = lock(&state.audio_jobs);
    let job = ensure_audio_job(&mut jobs, &job_id, audio_wav_path)?;
    if job.finished {
        return Err(format!("audio already finalized for export job {job_id}"));
    }
    if job.writer.is_none() {
        job.writer = Some(
            // truncate(false) is Electron's "r+" (falling back to "w+" only
            // on ENOENT): this handle is kept across positioned chunks and
            // rewrites the WAV header at offset 0 at close, and a chunk must
            // patch -- not erase -- a file pre-written by
            // export_write_audio_wav. Append would break the positioned
            // seeks, so writes stay seek+write on a non-append handle.
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&job.path)
                .map_err(|e| format!("failed to open audio WAV {}: {e}", job.path.display()))?,
        );
    }
    let path = job.path.clone();
    let writer = job.writer.as_mut().expect("writer just opened");
    writer
        .seek(SeekFrom::Start(position))
        .and_then(|_| writer.write_all(&chunk))
        .map_err(|e| format!("failed to write audio chunk at {position} to {}: {e}", path.display()))?;
    job.len = job.len.max(position.saturating_add(chunk.len() as u64));
    Ok(stage_result(&job_id, job))
}

/// `export_finish_audio(jobId)` -- close the WAV writer and finalize
/// the header (see `finalize_wav`). Idempotent. Unknown job throws
/// Electron's exact `unknown export job <id>`.
#[tauri::command]
pub async fn export_finish_audio(
    state: State<'_, ExportProbeState>,
    job_id: String,
    audio_wav_path: Option<String>,
) -> Result<ExportAudioStageResult, String> {
    require_job_id("export_finish_audio", &job_id)?;
    let mut jobs = lock(&state.audio_jobs);
    if !jobs.contains_key(&job_id) {
        // A finish carrying its own path still has no staged audio to
        // finalize; Electron throws for unknown jobs here.
        let _ = audio_wav_path;
        return Err(format!("unknown export job {job_id}"));
    }
    let job = jobs.get_mut(&job_id).expect("job checked present");
    if !job.finished {
        job.writer.take();
        let path = job.path.clone();
        finalize_wav(&path)?;
        job.finished = true;
        job.len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(job.len);
    }
    Ok(stage_result(&job_id, job))
}

// ---------------------------------------------------------------------------
// export_prepare_audio_copy / export_copy_run -- DEFERRED execution (see
// module docs). Plan validation is ported; the copy execution needs the
// smart-render session that does not exist in the Tauri backend.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareAudioCopyResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declined: Option<String>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyRunResult {
    pub frames: u64,
}

const AAC_FRAME_SAMPLES: i64 = 1024;

fn json_int(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    if let Some(n) = value.as_u64() {
        return i64::try_from(n).ok();
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() && f.fract() == 0.0 && f.abs() <= 9.0e15 {
            return Some(f as i64);
        }
    }
    None
}

/// Port of `smart-audio.ts::validateAudioPlan` over the raw plan JSON,
/// returning Electron's reason strings. Deviations: a non-absolute
/// copy source yields the reason as `declined` text here instead of
/// throwing `assertLocalSourcePath`'s error (the caller treats both as
/// "render instead", which is the safe direction).
fn validate_audio_plan(plan: &Value) -> Option<String> {
    let total_samples = json_int(plan.get("totalSamples"));
    let Some(total_samples) = total_samples.filter(|n| *n > 0) else {
        return Some("audio plan has no samples".to_string());
    };
    if json_int(plan.get("channels")) != Some(2) {
        return Some("audio copy handles stereo only".to_string());
    }
    let segments = plan.get("segments").and_then(Value::as_array);
    let Some(segments) = segments else {
        return Some("audio plan segments do not tile the output".to_string());
    };
    let mut cursor: i64 = 0;
    for segment in segments {
        let start = json_int(segment.get("start"));
        let end = json_int(segment.get("end"));
        match (start, end) {
            (Some(start), Some(end)) if start == cursor && end > start => {
                cursor = end;
            }
            _ => return Some("audio plan segments do not tile the output".to_string()),
        }
        if segment.get("kind").and_then(Value::as_str) == Some("copy") {
            let source_path = segment.get("sourcePath").and_then(Value::as_str);
            match source_path {
                Some(p) if is_local_source_path(p) => {}
                _ => {
                    return Some(
                        "Smart render source must be an absolute file path".to_string(),
                    )
                }
            }
            match json_int(segment.get("sourceStart")) {
                Some(n) if n >= 0 => {}
                _ => return Some("audio plan has a bad source offset".to_string()),
            }
        }
    }
    if cursor != total_samples {
        return Some("audio plan does not cover the output".to_string());
    }
    if plan.get("codec").and_then(Value::as_str) == Some("aac") {
        if segments.len() != 1
            || segments[0].get("kind").and_then(Value::as_str) != Some("copy")
        {
            return Some("AAC is copied whole or not at all".to_string());
        }
        let only = &segments[0];
        let priming = json_int(only.get("priming")).unwrap_or(0);
        if priming < 0 {
            return Some("AAC copy needs the source's encoder delay".to_string());
        }
        let source_start = json_int(only.get("sourceStart")).unwrap_or(0);
        if source_start > 0
            && (source_start + priming) % AAC_FRAME_SAMPLES != 0
        {
            return Some("AAC copy must start on a frame boundary".to_string());
        }
        if (source_start + total_samples + priming) % AAC_FRAME_SAMPLES != 0 {
            return Some("AAC copy must end on a frame boundary".to_string());
        }
    }
    None
}

/// `export_prepare_audio_copy(jobId, plan)` -- validates the plan like
/// Electron, then declines with the structured unavailable reason: the
/// AAC/PCM copy files this used to write feed only the smart session's
/// assemble pass, which is not ported (see module docs). The frontend
/// renders and encodes the audio instead.
#[tauri::command]
pub fn export_prepare_audio_copy(
    job_id: String,
    plan: Value,
) -> Result<PrepareAudioCopyResult, String> {
    if job_id.trim().is_empty() {
        return Err("export_prepare_audio_copy: jobId is empty".to_string());
    }
    if let Some(reason) = validate_audio_plan(&plan) {
        return Ok(PrepareAudioCopyResult {
            declined: Some(reason),
        });
    }
    Ok(PrepareAudioCopyResult {
        declined: Some(
            "unavailable: export_prepare_audio_copy: smart-render session \
             (shared MPEG-TS sink + assemble) is not ported in the Tauri \
             backend; audio will be rendered and encoded instead"
                .to_string(),
        ),
    })
}

/// `export_copy_run(jobId, run)` -- DEFERRED with a structured
/// unavailable error (see module docs): Electron streams the copied
/// packets into the smart session's shared MPEG-TS sink pinned by the
/// session's frame rate / stream match, none of which the shim payload
/// carries. The optional fields are accepted (and ignored) so the
/// command signature matches the shim's spread run object.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // flat IPC payload mirrors the shim's spread run object; grouping would break invoke keys (deferred stub)
pub fn export_copy_run(
    job_id: String,
    source_path: Option<String>,
    source_start: Option<f64>,
    output_start_frame: Option<f64>,
    frames: Option<f64>,
    source_size: Option<u64>,
    source_mtime_ms: Option<f64>,
    source_content_hash: Option<String>,
) -> Result<CopyRunResult, String> {
    let _ = (
        &source_path,
        source_start,
        output_start_frame,
        frames,
        source_size,
        source_mtime_ms,
        &source_content_hash,
    );
    Err(format!(
        "unavailable: export_copy_run: smart-render session is not ported \
         in the Tauri backend (no shared MPEG-TS sink / frame-rate match \
         for job '{job_id}'); stream-copy runs are unavailable"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SOURCE_PROBE_SAMPLE: &str = concat!(
        "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'clip.mp4':\n",
        "  Duration: 00:00:10.00, start: 0.000000, bitrate: 5000 kb/s\n",
        "  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p(tv, bt709, progressive), 1920x1080 [SAR 1:1 DAR 16:9], 25 fps, 25 tbr, 90k tbn (default)\n",
        "  Stream #0:1[0x2](und): Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s (default)\n",
        "[showinfo @ 0x7f] n:   0 pts:      0 pts_time:0 duration_time:0.04 fmt:yuv420p cl:tv sar:1/1 f:1/25 color_range:tv color_space:bt709 color_primaries:bt709 color_trc:bt709\n",
    );

    #[test]
    fn parse_source_probe_reads_codec_pixel_format_and_colour() {
        let probe = parse_source_probe(SOURCE_PROBE_SAMPLE).expect("probe");
        assert_eq!(probe.codec, "h264");
        assert_eq!(probe.pixel_format, "yuv420p");
        assert_eq!(probe.color.range.as_deref(), Some("tv"));
        assert_eq!(probe.color.matrix.as_deref(), Some("bt709"));
        assert_eq!(probe.color.primaries.as_deref(), Some("bt709"));
        assert_eq!(probe.color.transfer.as_deref(), Some("bt709"));
    }

    #[test]
    fn parse_source_probe_none_without_video_and_unknown_colour_filtered() {
        assert!(parse_source_probe("Input #0, wav, from 'a.wav':\n  Stream #0:0: Audio: pcm_s16le, 44100 Hz, stereo, s16, 1411 kb/s\n").is_none());
        let sample = concat!(
            "  Stream #0:0: Video: hevc (Main 10), yuv420p10le(tv), 3840x2160, 30 fps\n",
            "[showinfo @ 0x1] n:0 pts_time:0 color_range:pc color_space:unknown color_primaries:unspecified color_trc:bt709\n",
        );
        let probe = parse_source_probe(sample).expect("probe");
        assert_eq!(probe.codec, "hevc");
        assert_eq!(probe.pixel_format, "yuv420p10le");
        assert_eq!(probe.color.range.as_deref(), Some("pc"));
        assert_eq!(probe.color.matrix, None);
        assert_eq!(probe.color.primaries, None);
    }

    #[test]
    fn parse_gop_types_reads_display_order_types_and_first_time() {
        let sample = concat!(
            "[showinfo @ 0x1] n:   0 pts:      0 pts_time:1.500000 duration_time:0.033 type:I x:0\n",
            "[showinfo @ 0x1] n:   1 pts:   3000 pts_time:1.633333 duration_time:0.033 type:P x:0\n",
            "garbage line type:B without showinfo\n",
            "[showinfo @ 0x1] n:   2 pts:   6000 pts_time:1.700000 duration_time:0.033 type:B x:0\n",
        );
        let probe = parse_gop_types(sample).expect("gop probe");
        assert_eq!(probe.types, "IPB");
        assert!((probe.first_time - 1.5).abs() < 1e-9);
        assert!(parse_gop_types("no frames here\n").is_none());
    }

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
    fn build_audio_probe_from_framecrc_stats() {
        let mut stats = FramecrcStats::default();
        stats.feed_line("#tb 0: 1/48000");
        stats.feed_line("0,        1024,     -1024,      1024,       512, 0x1111");
        stats.feed_line("0,        1024,         0,      1024,       512, 0x2222");
        stats.feed_line("0,        1024,      1024,      1024,       400, 0x3333");
        let stderr = "  Stream #0:0: Audio: aac (LC), 48000 Hz, stereo, fltp, 96 kb/s\n";
        let probe = build_audio_probe(stderr, &stats).expect("audio probe");
        assert_eq!(probe.codec, "aac");
        assert_eq!(probe.profile.as_deref(), Some("LC"));
        assert_eq!(probe.packets, 3);
        assert_eq!(probe.first_pts, -1024.0);
        assert_eq!(probe.frame_samples, 1024.0);
        assert_eq!(probe.end_samples, 2048.0);
        assert_eq!(probe.bitrate_kbps, 96);

        // Non-uniform packet durations -> frameSamples 0, and no stream
        // bitrate -> computed from packet bytes.
        let mut stats2 = FramecrcStats::default();
        stats2.feed_line("#tb 0: 1/48000");
        stats2.feed_line("0, 1024, 0, 1024, 4800, 0x1");
        stats2.feed_line("0, 1024, 1024, 512, 2400, 0x2");
        stats2.feed_line("0, 512, 1536, 512, 2400, 0x3");
        let stderr2 = "  Stream #0:0: Audio: pcm_s16le, 48000 Hz, stereo, s16\n";
        let probe2 = build_audio_probe(stderr2, &stats2).expect("audio probe 2");
        assert_eq!(probe2.frame_samples, 0.0);
        // bytes 9600 over (2048 samples / 48000) s -> 1800 kb/s.
        assert_eq!(probe2.bitrate_kbps, 1800);
    }

    #[test]
    fn dolby_clamp_and_stream_args() {
        assert_eq!(clamp_dolby_bitrate("ac3", 300), 320);
        assert_eq!(clamp_dolby_bitrate("ac3", 128), 192);
        assert_eq!(clamp_dolby_bitrate("ac3", 5000), 640);
        assert_eq!(clamp_dolby_bitrate("eac3", 960), 1024);
        assert_eq!(clamp_dolby_bitrate("eac3", 0), 192);

        let args = build_dolby_stream_args(
            Path::new("in.wav"),
            Path::new("out.ac3"),
            "ac3",
            6,
            448,
            48000,
            -27,
        );
        assert_eq!(
            args,
            vec![
                "-y", "-i", "in.wav", "-vn", "-af", DOLBY_5_1_CHANNELMAP,
                "-c:a", "ac3", "-b:a", "448k", "-ar", "48000", "-dialnorm", "-27",
                "-f", "ac3", "out.ac3",
            ]
        );

        let stereo = build_dolby_stream_args(
            Path::new("in.wav"),
            Path::new("out.ec3"),
            "eac3",
            2,
            200,
            44100,
            -99,
        );
        assert!(!stereo.iter().any(|a| a == "-af"));
        assert!(stereo.windows(2).any(|w| w == ["-b:a", "256k"]));
        assert!(stereo.windows(2).any(|w| w == ["-dialnorm", "-31"]));
        assert!(stereo.windows(2).any(|w| w == ["-ar", "44100"]));
    }

    #[test]
    fn validate_audio_plan_tiling_and_aac_rules() {
        // Valid PCM plan.
        let pcm = json!({
            "codec": "pcm", "sampleRate": 48000, "channels": 2, "totalSamples": 2048,
            "segments": [
                {"kind": "copy", "start": 0, "end": 1024, "sourcePath": "/media/a.wav", "sourceStart": 0},
                {"kind": "encode", "start": 1024, "end": 2048},
            ],
        });
        assert_eq!(validate_audio_plan(&pcm), None);

        // Gap in tiling.
        let gap = json!({
            "codec": "pcm", "sampleRate": 48000, "channels": 2, "totalSamples": 2048,
            "segments": [{"kind": "encode", "start": 16, "end": 2048}],
        });
        assert_eq!(
            validate_audio_plan(&gap).as_deref(),
            Some("audio plan segments do not tile the output")
        );

        // AAC whole-copy with priming on frame boundaries: ok.
        let aac_ok = json!({
            "codec": "aac", "sampleRate": 48000, "channels": 2, "totalSamples": 1024,
            "segments": [{"kind": "copy", "start": 0, "end": 1024, "sourcePath": "/media/a.mp4", "sourceStart": 1024, "priming": 1024}],
        });
        assert_eq!(validate_audio_plan(&aac_ok), None);

        // AAC mid-stream start off a frame boundary.
        let aac_bad = json!({
            "codec": "aac", "sampleRate": 48000, "channels": 2, "totalSamples": 1024,
            "segments": [{"kind": "copy", "start": 0, "end": 1024, "sourcePath": "/media/a.mp4", "sourceStart": 1000, "priming": 0}],
        });
        assert_eq!(
            validate_audio_plan(&aac_bad).as_deref(),
            Some("AAC copy must start on a frame boundary")
        );

        // Relative source path is rejected as a declined reason.
        let relative = json!({
            "codec": "pcm", "sampleRate": 48000, "channels": 2, "totalSamples": 4,
            "segments": [{"kind": "copy", "start": 0, "end": 4, "sourcePath": "relative.wav", "sourceStart": 0}],
        });
        assert_eq!(
            validate_audio_plan(&relative).as_deref(),
            Some("Smart render source must be an absolute file path")
        );
    }

    #[test]
    fn finalize_wav_patches_riff_and_prepends_raw_pcm() {
        let dir = env::temp_dir().join(format!("openreel-export-probe-test-{}", unique_suffix()));
        std::fs::create_dir_all(&dir).expect("temp test dir");

        // RIFF-headed: placeholder header + 8 PCM bytes -> sizes patched.
        let riff_path = dir.join("riff.wav");
        let mut content = build_wav_header(0, 2, 48000).to_vec();
        content.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        std::fs::write(&riff_path, &content).expect("write riff fixture");
        finalize_wav(&riff_path).expect("finalize riff");
        let patched = std::fs::read(&riff_path).expect("read patched");
        assert_eq!(patched.len(), 52);
        assert_eq!(u32::from_le_bytes(patched[4..8].try_into().unwrap()), 44);
        assert_eq!(u32::from_le_bytes(patched[40..44].try_into().unwrap()), 8);
        assert_eq!(&patched[44..], &[1, 2, 3, 4, 5, 6, 7, 8]);

        // Raw PCM: 8 bytes -> header prepended, PCM preserved behind it.
        let raw_path = dir.join("raw.wav");
        std::fs::write(&raw_path, [9u8, 8, 7, 6, 5, 4, 3, 2]).expect("write raw fixture");
        finalize_wav(&raw_path).expect("finalize raw");
        let fixed = std::fs::read(&raw_path).expect("read fixed");
        assert_eq!(fixed.len(), 52);
        assert_eq!(&fixed[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(fixed[40..44].try_into().unwrap()), 8);
        assert_eq!(&fixed[44..], &[9, 8, 7, 6, 5, 4, 3, 2]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_source_path_rules() {
        assert!(is_local_source_path(if cfg!(windows) {
            "C:\\media\\clip.mp4"
        } else {
            "/media/clip.mp4"
        }));
        // Node win32 `path.isAbsolute` accepts rooted paths without a
        // drive letter too, so "/media/..." is absolute on all platforms.
        assert!(is_local_source_path("/media/clip.mp4"));
        assert!(!is_local_source_path("https://example.com/clip.mp4"));
        assert!(!is_local_source_path("concat:clip.mp4"));
        assert!(!is_local_source_path("relative/clip.mp4"));
        assert!(!is_local_source_path(""));
    }

    // Touch the JSON-number helper so its f64 branch stays covered by the
    // plan tests above (plans arrive as serde_json Numbers).
    #[test]
    fn json_int_reads_numbers() {
        assert_eq!(json_int(Some(&json!(3))), Some(3));
        assert_eq!(json_int(Some(&json!(3.0))), Some(3));
        assert_eq!(json_int(Some(&json!(3.5))), None);
        assert_eq!(
            json_int(Some(&serde_json::Value::Number(serde_json::Number::from(7)))),
            Some(7)
        );
    }
}
