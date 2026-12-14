//! ffmpeg sidecar commands (Tauri 2). Mirrors the Electron sidecars
//! (`apps/desktop/src/main/sidecar/{ffmpeg-path,encoder-probe,export-job}.ts`,
//! `ipc/hardware.ts:collectHardwareInfo`), simplified per the Tauri spike plan.
//!
//! INTEGRATION for `src/lib.rs` / `src/commands/mod.rs` (single handler list):
//! - `commands/mod.rs`: add `pub mod ffmpeg;`
//! - `lib.rs` `run()`: add `.manage(commands::ffmpeg::FfmpegJobs::default())`
//!   and register in the one `generate_handler!`:
//!   `commands::ffmpeg::probe_hardware`, `commands::ffmpeg::export_start`,
//!   `commands::ffmpeg::export_cancel`
//! - `tauri.conf.json` already has `bundle.externalBin: ["binaries/ffmpeg"]`
//!   (sidecar name `"ffmpeg"`) and `tauri_plugin_shell::init()` is registered.
//!   The Rust `app.shell().sidecar(..)` call does not go through the JS
//!   capability ACL; if `shell:allow-execute` is later scoped, allow the
//!   `ffmpeg` sidecar there too (unverified without a build).
//!
//! Frontend contract (Tauri converts `job_id` <-> `jobId`):
//! - `invoke("probe_hardware")` -> `{ gpuName, platform, arch, encoders }`
//! - `invoke("export_start", { jobId, args: string[] })` -> `void`
//! - `listen("ffmpeg://<jobId>/stderr")` -> each payload is one stderr line
//!   (string); `.../stdout` similarly for stdout.
//! - `listen("ffmpeg://<jobId>/exit")` -> exit code (`number | null`;
//!   `null` when killed/signalled), emitted once, after which the job is
//!   dropped from the registry.
//! - `invoke("export_cancel", { jobId })` -> `void` (idempotent)
//!
//! Gaps vs Electron `export-job.ts` (intentional, Phase C): the caller
//! supplies the full ffmpeg argv, and there is no stdin frame pipe
//! (`writeFrame`), two-pass, smart/parallel segments, OP-Atom, spherical
//! metadata patching, or Electron-side arg building; hardware probing
//! returns no cpu/memory/gpu list (`gpuName: ""`, encoders only).

use std::collections::HashMap;
use std::env;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{mpsc::TryRecvError, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_shell::{
    process::{CommandChild, CommandEvent},
    ShellExt,
};

/// Per-hardware-encoder smoke test budget (Electron uses 8s; spike uses 3s).
const SMOKE_TIMEOUT: Duration = Duration::from_secs(3);
/// Listing `ffmpeg -encoders` budget.
const ENCODERS_TIMEOUT: Duration = Duration::from_secs(5);
/// Whole-probe cap: no new smoke test starts after this; unfinished
/// hardware encoders are simply excluded from the result.
const PROBE_OVERALL_TIMEOUT: Duration = Duration::from_secs(15);

// ---------------------------------------------------------------------------
// ffmpeg resolution: bundled sidecar first, std::process fallback second
// ---------------------------------------------------------------------------

enum FfmpegSource {
    /// Use `app.shell().sidecar("ffmpeg")` (bundled via `externalBin`).
    Sidecar,
    /// A plain executable path for `std::process::Command` (debug/dev only:
    /// no bundle exists there, so the sidecar binary is absent next to the exe).
    Fallback(PathBuf),
}

/// Resolve where ffmpeg comes from. Sidecar construction is optimistic
/// (`Command::new_sidecar` only munges the path relative to the exe), so
/// call sites that fail to *spawn* the sidecar re-resolve via
/// [`fallback_ffmpeg_path`].
fn resolve_ffmpeg(app: &AppHandle) -> Result<FfmpegSource, String> {
    match app.shell().sidecar("ffmpeg") {
        Ok(_cmd) => Ok(FfmpegSource::Sidecar),
        Err(e) => fallback_ffmpeg_path().map(FfmpegSource::Fallback).ok_or_else(|| {
            format!(
                "ffmpeg sidecar unavailable ({e}) and no fallback ffmpeg found; \
                 set OPENEDITOR_FFMPEG_PATH"
            )
        }),
    }
}

/// Dev fallback, mirroring Electron `ffmpeg-path.ts` (`resolveFfmpegPath`):
/// `OPENEDITOR_FFMPEG_PATH` (or the legacy `OPENREEL_FFMPEG_PATH`) if it
/// points at a real file, else `apps/desktop/resources/bin/<platform>-<arch>/`
/// `ffmpeg[.exe]` found by walking ancestors of the exe dir and the cwd
/// (in debug the binary sits in that tree, e.g. two levels above
/// `apps/desktop-tauri` relative to exe/cwd).
fn fallback_ffmpeg_path() -> Option<PathBuf> {
    for key in ["OPENEDITOR_FFMPEG_PATH", "OPENREEL_FFMPEG_PATH"] {
        if let Ok(value) = env::var(key) {
            let path = PathBuf::from(value.trim());
            if !value.trim().is_empty() && path.is_file() {
                return Some(path);
            }
        }
    }

    let slot = format!("{}-{}", platform_name(), arch_name());
    let bin = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let rel = Path::new("resources").join("bin").join(&slot).join(bin);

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
            let candidates = [
                anc.join("apps/desktop").join(&rel),
                anc.join("desktop").join(&rel),
                anc.join("../../apps/desktop").join(&rel),
            ];
            for cand in candidates {
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

/// Node-style platform names (`process.platform`), as in Electron.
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

// ---------------------------------------------------------------------------
// probe_hardware
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareProbe {
    /// Always `""` for now: no registry/WMI GPU query in the spike
    /// (Electron derives this from `app.getGPUInfo` + OS tools).
    pub gpu_name: String,
    pub platform: String,
    pub arch: String,
    /// Verified encoders: everything listed by `ffmpeg -encoders`, with
    /// hardware encoders kept only if a one-frame smoke encode succeeds.
    pub encoders: Vec<String>,
}

/// Parse `ffmpeg -encoders` output to encoder names (column 2), like
/// Electron `parseEncoders`: the flags column is `[VAS][.A-Z]{5}` and the
/// name must be followed by a description (skips the `V..... = Video`
/// legend, whose "name" is `=`).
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

/// Electron `isHardwareEncoder`: `/_(videotoolbox|nvenc|qsv|amf|vaapi)$/`.
fn is_hardware_encoder(encoder: &str) -> bool {
    ["_videotoolbox", "_nvenc", "_qsv", "_amf", "_vaapi"]
        .iter()
        .any(|suffix| encoder.ends_with(suffix))
}

/// One-frame encode to the null muxer; a non-zero exit means the encoder
/// cannot start on this machine (Electron `buildSmokeTestArgs`, shrunk
/// to 64x64 / 0.04s for the spike, VAAPI branch kept).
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

#[tauri::command]
pub async fn probe_hardware(app: AppHandle) -> HardwareProbe {
    let started = Instant::now();
    let listed = match run_ffmpeg_collect(
        &app,
        &["-hide_banner".to_string(), "-encoders".to_string()],
        ENCODERS_TIMEOUT.min(PROBE_OVERALL_TIMEOUT),
    )
    .await
    {
        Ok((_code, stdout)) => parse_encoders(&String::from_utf8_lossy(&stdout)),
        // Electron `probeEncoders` likewise yields [] when ffmpeg is missing.
        Err(_) => Vec::new(),
    };

    let mut verified: Vec<String> = Vec::with_capacity(listed.len());
    for encoder in listed {
        if !is_hardware_encoder(&encoder) {
            verified.push(encoder);
            continue;
        }
        let Some(remaining) = PROBE_OVERALL_TIMEOUT.checked_sub(started.elapsed()) else {
            break;
        };
        if remaining.is_zero() {
            break;
        }
        let timeout = remaining.min(SMOKE_TIMEOUT);
        let smokes = run_ffmpeg_collect(&app, &build_smoke_args(&encoder), timeout).await;
        if matches!(smokes, Ok((Some(0), _))) {
            verified.push(encoder);
        }
    }

    HardwareProbe {
        gpu_name: String::new(),
        platform: platform_name().to_string(),
        arch: arch_name().to_string(),
        encoders: verified,
    }
}

// ---------------------------------------------------------------------------
// Running ffmpeg to completion (probe): sidecar spawn API, std fallback
// ---------------------------------------------------------------------------

enum CollectFail {
    /// Creating/spawning the sidecar failed: caller may fall back to std.
    Spawn(String),
    /// The sidecar ran (non-zero exit is a definitive result, not a
    /// fallback trigger) or timed out.
    Failed(String),
}

async fn collect_sidecar(
    app: &AppHandle,
    args: &[String],
    timeout: Duration,
) -> Result<(Option<i32>, Vec<u8>), CollectFail> {
    let mut cmd = app
        .shell()
        .sidecar("ffmpeg")
        .map_err(|e| CollectFail::Spawn(e.to_string()))?;
    for arg in args {
        cmd = cmd.arg(arg.as_str());
    }
    let (mut rx, mut child) = cmd.spawn().map_err(|e| CollectFail::Spawn(e.to_string()))?;

    let deadline = Instant::now() + timeout;
    let mut stdout: Vec<u8> = Vec::new();
    let mut code: Option<i32> = None;
    let mut timed_out = false;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            timed_out = true;
            break;
        };
        match tokio::time::timeout(remaining, rx.recv()).await {
            Err(_elapsed) => {
                timed_out = true;
                break;
            }
            Ok(None) => break, // channel closed before Terminated
            Ok(Some(CommandEvent::Stdout(bytes))) => stdout.extend_from_slice(&bytes),
            Ok(Some(CommandEvent::Stderr(_bytes))) => {}
            Ok(Some(CommandEvent::Terminated(payload))) => {
                code = payload.code;
                break;
            }
            Ok(Some(_other)) => {} // Error / future variants: ignore
        }
    }
    if timed_out {
        let _ = child.kill();
        return Err(CollectFail::Failed(format!(
            "ffmpeg timed out after {timeout:?}"
        )));
    }
    Ok((code, stdout))
}

async fn collect_std(
    path: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<(Option<i32>, Vec<u8>), String> {
    let mut child = std::process::Command::new(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{}: {e}", path.display()))?;

    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    if let Some(mut pipe) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
    }

    let deadline = Instant::now() + timeout;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("ffmpeg timed out after {timeout:?}"));
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(e) => return Err(e.to_string()),
        }
    };

    // The reader thread hits EOF at exit; give it a short grace to deliver.
    let mut stdout = Vec::new();
    let grace = Instant::now() + Duration::from_secs(2);
    loop {
        match rx.try_recv() {
            Ok(bytes) => {
                stdout = bytes;
                break;
            }
            Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) => {
                if Instant::now() >= grace {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }
    Ok((code, stdout))
}

async fn run_ffmpeg_collect(
    app: &AppHandle,
    args: &[String],
    timeout: Duration,
) -> Result<(Option<i32>, Vec<u8>), String> {
    match resolve_ffmpeg(app)? {
        FfmpegSource::Sidecar => match collect_sidecar(app, args, timeout).await {
            Ok(result) => Ok(result),
            Err(CollectFail::Failed(e)) => Err(e),
            Err(CollectFail::Spawn(sidecar_err)) => {
                let path = fallback_ffmpeg_path().ok_or_else(|| {
                    format!(
                        "ffmpeg sidecar spawn failed ({sidecar_err}) and no fallback \
                         ffmpeg found; set OPENEDITOR_FFMPEG_PATH"
                    )
                })?;
                collect_std(&path, args, timeout)
                    .await
                    .map_err(|e| format!("ffmpeg sidecar spawn failed ({sidecar_err}); fallback {} failed: {e}", path.display()))
            }
        },
        FfmpegSource::Fallback(path) => collect_std(&path, args, timeout).await,
    }
}

// ---------------------------------------------------------------------------
// export_start / export_cancel: long-running jobs with event forwarding
// ---------------------------------------------------------------------------

type JobsMap = Arc<Mutex<HashMap<String, ChildHandle>>>;

enum ChildHandle {
    Sidecar(CommandChild),
    Std(Arc<Mutex<std::process::Child>>),
}

impl ChildHandle {
    fn kill(self) -> Result<(), String> {
        match self {
            // `kill()` consumes (or &mut-borrows) the child and waits for it.
            ChildHandle::Sidecar(child) => child.kill().map_err(|e| e.to_string()),
            ChildHandle::Std(child) => {
                let mut guard = child.lock().map_err(|e| e.to_string())?;
                guard.kill().map_err(|e| e.to_string())
            }
        }
    }
}

/// Managed state for running exports. Register with
/// `.manage(FfmpegJobs::default())` in `lib.rs`.
#[derive(Default)]
pub struct FfmpegJobs {
    inner: JobsMap,
}

fn remove_job(jobs: &JobsMap, job_id: &str) {
    // Drop the handle after releasing the lock: dropping a `CommandChild`
    // may signal the (already terminated) process group.
    let removed = {
        match jobs.lock() {
            Ok(mut guard) => guard.remove(job_id),
            Err(_) => None,
        }
    };
    drop(removed);
}

/// Atomic check-and-insert; returns the handle uninserted on conflict.
fn insert_job(jobs: &JobsMap, job_id: &str, handle: ChildHandle) -> Result<(), ChildHandle> {
    let mut guard = match jobs.lock() {
        Ok(guard) => guard,
        Err(_) => return Err(handle),
    };
    if guard.contains_key(job_id) {
        return Err(handle);
    }
    guard.insert(job_id.to_string(), handle);
    Ok(())
}

fn spawn_sidecar_export(
    app: &AppHandle,
    jobs: &JobsMap,
    job_id: &str,
    args: &[String],
) -> Result<(), String> {
    let mut cmd = app
        .shell()
        .sidecar("ffmpeg")
        .map_err(|e| e.to_string())?;
    for arg in args {
        cmd = cmd.arg(arg.as_str());
    }
    let (mut rx, child) = cmd.spawn().map_err(|e| e.to_string())?;

    insert_job(jobs, job_id, ChildHandle::Sidecar(child)).map_err(|handle| {
        let _ = handle.kill();
        format!("ffmpeg job '{job_id}' is already running")
    })?;

    let app = app.clone();
    let job_id = job_id.to_string();
    let jobs = Arc::clone(jobs);
    let _detached = tauri::async_runtime::spawn(async move {
        let mut terminated = false;
        while let Some(event) = rx.recv().await {
            match event {
                CommandEvent::Stdout(bytes) => {
                    let line = String::from_utf8_lossy(&bytes);
                    let _ = app.emit(
                        &format!("ffmpeg://{job_id}/stdout"),
                        line.trim_end_matches(&['\n', '\r'][..]).to_string(),
                    );
                }
                CommandEvent::Stderr(bytes) => {
                    let line = String::from_utf8_lossy(&bytes);
                    let _ = app.emit(
                        &format!("ffmpeg://{job_id}/stderr"),
                        line.trim_end_matches(&['\n', '\r'][..]).to_string(),
                    );
                }
                CommandEvent::Terminated(payload) => {
                    terminated = true;
                    remove_job(&jobs, &job_id);
                    let _ = app.emit(&format!("ffmpeg://{job_id}/exit"), payload.code);
                    break;
                }
                _other => {}
            }
        }
        if !terminated {
            remove_job(&jobs, &job_id);
            let _ = app.emit(&format!("ffmpeg://{job_id}/exit"), None::<i32>);
        }
    });
    Ok(())
}

fn spawn_std_export(
    app: &AppHandle,
    jobs: &JobsMap,
    job_id: &str,
    args: &[String],
    path: &Path,
) -> Result<(), String> {
    let mut child = std::process::Command::new(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", path.display()))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let child = Arc::new(Mutex::new(child));

    insert_job(jobs, job_id, ChildHandle::Std(Arc::clone(&child))).map_err(|handle| {
        let _ = handle.kill();
        format!("ffmpeg job '{job_id}' is already running")
    })?;

    if let Some(pipe) = stdout_pipe {
        spawn_line_reader(app.clone(), job_id, "stdout", pipe);
    }
    if let Some(pipe) = stderr_pipe {
        spawn_line_reader(app.clone(), job_id, "stderr", pipe);
    }

    // Waiter: poll `try_wait`, then clean the registry and emit the exit.
    let app_wait = app.clone();
    let job_id_wait = job_id.to_string();
    let jobs_wait = Arc::clone(jobs);
    std::thread::spawn(move || {
        let mut exited: Option<Option<i32>> = None;
        while exited.is_none() {
            match child.lock() {
                Ok(mut guard) => match guard.try_wait() {
                    Ok(Some(status)) => exited = Some(status.code()),
                    Ok(None) => {}
                    Err(_) => exited = Some(None),
                },
                Err(_) => exited = Some(None),
            }
            if exited.is_none() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        remove_job(&jobs_wait, &job_id_wait);
        let _ = app_wait.emit(
            &format!("ffmpeg://{job_id_wait}/exit"),
            exited.unwrap_or(None),
        );
    });
    Ok(())
}

fn spawn_line_reader<R: Read + Send + 'static>(
    app: AppHandle,
    job_id: &str,
    kind: &'static str,
    reader: R,
) {
    let job_id = job_id.to_string();
    std::thread::spawn(move || {
        let mut buffered = BufReader::new(reader);
        let mut line = String::new();
        loop {
            line.clear();
            match buffered.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let _ = app.emit(
                        &format!("ffmpeg://{job_id}/{kind}"),
                        line.trim_end_matches(&['\n', '\r'][..]).to_string(),
                    );
                }
            }
        }
    });
}

#[tauri::command]
pub fn export_start(
    app: AppHandle,
    jobs: State<'_, FfmpegJobs>,
    job_id: String,
    args: Vec<String>,
) -> Result<(), String> {
    if job_id.trim().is_empty() {
        return Err("job_id must not be empty".to_string());
    }
    {
        let guard = jobs.inner.lock().map_err(|e| e.to_string())?;
        if guard.contains_key(&job_id) {
            return Err(format!("ffmpeg job '{job_id}' is already running"));
        }
    }

    match resolve_ffmpeg(&app)? {
        FfmpegSource::Sidecar => {
            match spawn_sidecar_export(&app, &jobs.inner, &job_id, &args) {
                Ok(()) => Ok(()),
                Err(sidecar_err) => {
                    let path = fallback_ffmpeg_path().ok_or_else(|| {
                        format!(
                            "ffmpeg sidecar spawn failed ({sidecar_err}) and no fallback \
                             ffmpeg found; set OPENEDITOR_FFMPEG_PATH"
                        )
                    })?;
                    spawn_std_export(&app, &jobs.inner, &job_id, &args, &path).map_err(|e| {
                        format!(
                            "ffmpeg sidecar spawn failed ({sidecar_err}); fallback {} failed: {e}",
                            path.display()
                        )
                    })
                }
            }
        }
        FfmpegSource::Fallback(path) => {
            spawn_std_export(&app, &jobs.inner, &job_id, &args, &path)
        }
    }
}

#[tauri::command]
pub fn export_cancel(jobs: State<'_, FfmpegJobs>, job_id: String) -> Result<(), String> {
    // Remove first (releasing the lock), then kill outside it: the exit
    // forwarder also removes on Terminated, and sidecar `kill()` waits.
    let handle = {
        let mut guard = jobs.inner.lock().map_err(|e| e.to_string())?;
        guard.remove(&job_id)
    };
    match handle {
        None => Ok(()), // already exited/cancelled; idempotent like Electron
        Some(handle) => handle.kill(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Representative `ffmpeg -encoders` output, including the legend lines
    // (`V..... = Video`, whose "name" is `=`) the parser must skip.
    const ENCODERS_SAMPLE: &str = r#"Encoders:
 V..... = Video
 A..... = Audio
 S..... = Subtitle
 ------
 V....D libx264              libx264 H.264 / AVC (codec h264)
 V..... h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 A..... aac                   AAC (Advanced Audio Coding)
 A....D libmp3lame           libmp3lame MP3 (codec mp3)
 S..... srt                   SRT subtitles (codec srt)
 V... shortflags              flags column too short (codec x)
 V..... bad.name              name carries a dot (codec x)
 V..... lonelyencoder
"#;

    #[test]
    fn parse_encoders_reads_names_and_skips_legend_and_malformed_lines() {
        assert_eq!(
            parse_encoders(ENCODERS_SAMPLE),
            vec!["libx264", "h264_nvenc", "aac", "libmp3lame", "srt"]
        );
    }

    #[test]
    fn parse_encoders_empty_input_yields_no_encoders() {
        assert!(parse_encoders("").is_empty());
        assert!(parse_encoders("no encoders here\n").is_empty());
    }

    #[test]
    fn hardware_encoder_suffix_detection() {
        for encoder in [
            "h264_videotoolbox",
            "h264_nvenc",
            "hevc_qsv",
            "h264_amf",
            "h264_vaapi",
        ] {
            assert!(is_hardware_encoder(encoder), "{encoder} should be hardware");
        }
        for encoder in ["libx264", "aac", "srt", "h264nvenc", "h264_nvenc_extra"] {
            assert!(
                !is_hardware_encoder(encoder),
                "{encoder} should not be hardware"
            );
        }
    }

    #[test]
    fn build_smoke_args_plain_encoder_has_no_vaapi_setup() {
        let args = build_smoke_args("libx264");
        assert!(!args.iter().any(|arg| arg == "-vaapi_device"));
        assert!(!args.iter().any(|arg| arg == "format=nv12,hwupload"));
        let codec_pos = args
            .iter()
            .position(|arg| arg == "-c:v")
            .expect("-c:v argument");
        assert_eq!(args[codec_pos + 1].as_str(), "libx264");
        assert_eq!(args[args.len() - 3].as_str(), "-f");
        assert_eq!(args[args.len() - 2].as_str(), "null");
        assert_eq!(args[args.len() - 1].as_str(), "-");
    }

    #[test]
    fn build_smoke_args_vaapi_encoder_adds_device_and_upload_filter() {
        let args = build_smoke_args("h264_vaapi");
        let device_pos = args
            .iter()
            .position(|arg| arg == "-vaapi_device")
            .expect("-vaapi_device argument");
        assert_eq!(args[device_pos + 1].as_str(), "/dev/dri/renderD128");
        assert!(args.iter().any(|arg| arg == "format=nv12,hwupload"));
        let codec_pos = args
            .iter()
            .position(|arg| arg == "-c:v")
            .expect("-c:v argument");
        assert_eq!(args[codec_pos + 1].as_str(), "h264_vaapi");
    }
}
