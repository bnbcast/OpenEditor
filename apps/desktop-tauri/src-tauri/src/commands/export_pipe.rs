//! Tauri export frame pipe (T21): the stdin half that `ffmpeg.rs` (T4,
//! `export_start`) lacks. Electron's `export.start` transfers a `MessagePort`
//! to the renderer, which streams raw frames to the main process and the main
//! process pipes them to ffmpeg stdin (`pipe:0`, see
//! `apps/desktop/src/main/sidecar/export-job.ts`). Tauri `invoke` has no port
//! transfer, so this module keeps the ffmpeg child and its stdin handle in
//! Rust and moves one frame per command instead.
//!
//! INTEGRATION for `src/lib.rs` / `src/commands/mod.rs` (mirrors `ffmpeg.rs`;
//! this module is deliberately not wired in here -- the integrator owns the
//! single handler list):
//! - `commands/mod.rs`: add `pub mod export_pipe;`
//! - `lib.rs` `run()`: add `.manage(commands::export_pipe::ExportPipeJobs::default())`
//!   and register in the one `generate_handler!`:
//!   `commands::export_pipe::export_start_pipe`,
//!   `commands::export_pipe::export_write_frame`,
//!   `commands::export_pipe::export_end_input`,
//!   `commands::export_pipe::export_cancel_pipe`
//! - No new Cargo dependency and no shell-plugin spawn: ffmpeg is launched
//!   with `std::process::Command` because the shell-plugin sidecar API does
//!   not hand back a stdin handle to write frames to. The binary is the same
//!   bundled `externalBin` ffmpeg, resolved on disk (see
//!   `resolve_ffmpeg_path` below).
//!
//! Commands (Tauri converts `job_id` <-> `jobId`):
//! - `export_start_pipe(job_id, args: string[])` -> `void`
//!   Spawns ffmpeg with `args` verbatim. The caller owns argv building (the
//!   Rust equivalent of Electron main's `resolveExportArgs` +
//!   `buildFfmpegArgs` is not ported yet); `args` must contain a standalone
//!   `pipe:0` input (the frames) and should contain `-progress pipe:2` so
//!   progress reaches the stderr events below. Rejects a duplicate `job_id`.
//! - `export_write_frame(job_id, frame: Vec<u8>)` -> `void`
//!   Writes exactly one raw frame to ffmpeg stdin and resolves only after
//!   the write completes (see flow control below -- that ack IS the
//!   backpressure). Rust-side errors: unknown job, stdin already closed by
//!   `export_end_input`, or a failed write (broken pipe when ffmpeg has
//!   exited early; the real reason is in the stderr tail / exit code).
//! - `export_end_input(job_id)` -> `void`
//!   Drops the stdin handle (ffmpeg sees EOF and finishes). Idempotent:
//!   unknown job / already-ended stdin is `Ok`.
//! - `export_cancel_pipe(job_id)` -> `void`
//!   Removes the job, kills ffmpeg, idempotent (`Ok` for an unknown job),
//!   like Electron's cancel.
//!
//! Events (same names/shapes as `ffmpeg.rs` T4, so one listener serves both):
//! - `ffmpeg://<jobId>/stderr` -> one stderr line (`string`); with
//!   `-progress pipe:2` every `frame=`/`progress=end` line lands here.
//! - `ffmpeg://<jobId>/stdout` -> one stdout line (`string`).
//! - `ffmpeg://<jobId>/exit` -> exit code (`number | null`; `null` when
//!   killed/signalled), emitted once by the waiter thread, after which the
//!   job is dropped from the registry. A cancelled job still emits it.
//!
//! Flow control / ordering: there is no credit window (Electron grants up to
//! 16 frames / 288 MB of credits). The frontend serializes frames (one
//! in-flight `export_write_frame` at a time, see
//! `apps/web/src/services/tauri-export-backend.ts`), the ack resolves only
//! when `write_all` returns -- i.e. when the OS pipe accepted the bytes, so a
//! slow/full ffmpeg stdin blocks the next frame -- and a per-job stdin mutex
//! in Rust serializes the actual writes. Frame order therefore equals call
//! order as long as the frontend keeps one write in flight (it does).
//! Perf caveat: one invoke per frame, with the frame serialized as a JSON
//! number array, is far more expensive than Electron's structured-clone
//! `MessagePort` transfer, and the 1-frame window prevents readback/encode
//! pipelining. Fine for the spike; a production transport would batch frames
//! or use a local socket/pipe channel keyed by `job_id`.

use std::collections::HashMap;
use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, State};

// ---------------------------------------------------------------------------
// ffmpeg resolution: same fallback logic as `ffmpeg.rs`, but for a plain
// filesystem path (std::process::Command has no shell-plugin sidecar).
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
/// Electron `ffmpeg-path.ts` and `ffmpeg.rs::fallback_ffmpeg_path`:
///
/// 1. `OPENEDITOR_FFMPEG_PATH` / legacy `OPENREEL_FFMPEG_PATH` env override
///    pointing at a real file (dev/test override).
/// 2. The bundled sidecar next to the running executable: the installed name
///    (`ffmpeg[.exe]`, what `externalBin` produces in a packaged build) and
///    the dev triple-suffixed name (`ffmpeg-<triple>[.exe]`, plain or under
///    `binaries/`).
/// 3. `<resource_dir>/bin/<platform>-<arch>/ffmpeg[.exe]` (and the two
///    flatter spellings) for layouts that ship it as a resource.
/// 4. The dev tree: `apps/desktop/resources/bin/<platform>-<arch>/ffmpeg[.exe]`
///    found by walking ancestors of the exe dir and the cwd (exactly the
///    `ffmpeg.rs` fallback).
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
// Registry (own small state, same pattern as `ffmpeg.rs::FfmpegJobs`)
// ---------------------------------------------------------------------------

/// One running pipe export: the child (for `try_wait`/`kill`, shared with the
/// waiter thread) and its stdin (behind its own lock so a long `write_all`
/// never blocks the registry lock).
struct PipeJob {
    child: Arc<Mutex<std::process::Child>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
}

type JobsMap = Arc<Mutex<HashMap<String, PipeJob>>>;

/// Managed state for pipe exports. Register with
/// `.manage(ExportPipeJobs::default())` in `lib.rs`. Deliberately separate
/// from `ffmpeg::FfmpegJobs`: the two registries back different spawn APIs
/// (shell-plugin sidecar vs std child with stdin) and neither may see the
/// other's jobs.
#[derive(Default)]
pub struct ExportPipeJobs {
    inner: JobsMap,
}

fn remove_job(jobs: &JobsMap, job_id: &str) {
    // Drop the handle after releasing the lock: dropping the stdin closes
    // ffmpeg's input, which must not happen under the registry lock.
    let removed = {
        match jobs.lock() {
            Ok(mut guard) => guard.remove(job_id),
            Err(_) => None,
        }
    };
    drop(removed);
}

/// Atomic check-and-insert; returns the job uninserted on conflict.
fn insert_job(jobs: &JobsMap, job_id: &str, job: PipeJob) -> Result<(), PipeJob> {
    let mut guard = match jobs.lock() {
        Ok(guard) => guard,
        Err(_) => return Err(job),
    };
    if guard.contains_key(job_id) {
        return Err(job);
    }
    guard.insert(job_id.to_string(), job);
    Ok(())
}

fn lookup_stdin(
    jobs: &JobsMap,
    job_id: &str,
) -> Result<Arc<Mutex<Option<ChildStdin>>>, String> {
    let guard = jobs.lock().map_err(|e| e.to_string())?;
    guard
        .get(job_id)
        .map(|job| Arc::clone(&job.stdin))
        .ok_or_else(|| format!("unknown export pipe job '{job_id}'"))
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

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn export_start_pipe(
    app: AppHandle,
    jobs: State<'_, ExportPipeJobs>,
    job_id: String,
    args: Vec<String>,
) -> Result<(), String> {
    if job_id.trim().is_empty() {
        return Err("job_id must not be empty".to_string());
    }
    // Without `pipe:0` no frame could ever reach ffmpeg; fail now instead of
    // deadlocking the first `export_write_frame` on a child that waits for a
    // file input that is not stdin.
    if !args.iter().any(|arg| arg == "pipe:0") {
        return Err(
            "export_start_pipe args must contain a `pipe:0` input for the frames"
                .to_string(),
        );
    }
    {
        let guard = jobs.inner.lock().map_err(|e| e.to_string())?;
        if guard.contains_key(&job_id) {
            return Err(format!("ffmpeg pipe job '{job_id}' is already running"));
        }
    }

    let path = resolve_ffmpeg_path(&app)?;
    let mut child = std::process::Command::new(&path)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", path.display()))?;

    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "ffmpeg child has no stdin pipe".to_string())?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let child = Arc::new(Mutex::new(child));

    let job = PipeJob {
        child: Arc::clone(&child),
        stdin: Arc::new(Mutex::new(Some(stdin))),
    };
    insert_job(&jobs.inner, &job_id, job).map_err(|job| {
        // Lost a duplicate-id race: kill the just-spawned child (closing its
        // stdin first so nothing blocks) instead of leaking it.
        if let Ok(mut guard) = job.stdin.lock() {
            let _ = guard.take();
        }
        if let Ok(mut guard) = job.child.lock() {
            let _ = guard.kill();
        }
        format!("ffmpeg pipe job '{job_id}' is already running")
    })?;

    if let Some(pipe) = stdout_pipe {
        spawn_line_reader(app.clone(), &job_id, "stdout", pipe);
    }
    if let Some(pipe) = stderr_pipe {
        spawn_line_reader(app.clone(), &job_id, "stderr", pipe);
    }

    // Waiter: poll `try_wait`, then clean the registry and emit the exit.
    // Runs even after a cancel (kill makes `try_wait` return), so the exit
    // event fires exactly once per started job.
    let app_wait = app.clone();
    let job_id_wait = job_id.clone();
    let jobs_wait = Arc::clone(&jobs.inner);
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

#[tauri::command]
pub async fn export_write_frame(
    jobs: State<'_, ExportPipeJobs>,
    job_id: String,
    frame: Vec<u8>,
) -> Result<(), String> {
    // Clone the stdin handle out and drop the registry lock before blocking:
    // `write_all` can block as long as ffmpeg's pipe buffer stays full.
    let stdin = lookup_stdin(&jobs.inner, &job_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = stdin.lock().map_err(|e| e.to_string())?;
        match guard.as_mut() {
            Some(writer) => writer
                .write_all(&frame)
                .map_err(|e| format!("ffmpeg stdin write failed: {e}")),
            None => Err(
                "ffmpeg stdin already closed (export_end_input was called)".to_string(),
            ),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn export_end_input(
    jobs: State<'_, ExportPipeJobs>,
    job_id: String,
) -> Result<(), String> {
    // Already finished/cancelled (waiter removed the job): ending input is a
    // no-op, matching Electron `ExportJob::endInput` on a dead child.
    let stdin = match lookup_stdin(&jobs.inner, &job_id) {
        Ok(stdin) => stdin,
        Err(_) => return Ok(()),
    };
    // Take (and drop) the handle under `spawn_blocking`: if a frame write is
    // still in flight this waits for the stdin lock, which is exactly the
    // "finish queued frames, then EOF" ordering Electron's queue gives.
    tauri::async_runtime::spawn_blocking(move || {
        if let Ok(mut guard) = stdin.lock() {
            let _ = guard.take();
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn export_cancel_pipe(
    jobs: State<'_, ExportPipeJobs>,
    job_id: String,
) -> Result<(), String> {
    // Remove first (releasing the lock), then kill outside it: the waiter
    // also removes on exit, and killing must not wait on the registry.
    let job = {
        let mut guard = jobs.inner.lock().map_err(|e| e.to_string())?;
        guard.remove(&job_id)
    };
    match job {
        None => Ok(()), // already exited/cancelled; idempotent like Electron
        Some(job) => {
            // Kill BEFORE touching stdin: a `write_all` blocked on a full
            // pipe holds the stdin lock, and killing the child is what
            // unblocks it (with broken-pipe). Taking stdin first could
            // deadlock against that in-flight write.
            let kill_result = {
                let mut guard = job.child.lock().map_err(|e| e.to_string())?;
                guard.kill().map_err(|e| e.to_string())
            };
            if let Ok(mut guard) = job.stdin.lock() {
                let _ = guard.take();
            }
            kill_result
        }
    }
}

/// Kill every pipe job whose id starts with `prefix`, returning how many
/// children were sent kill signals (T448). Segment workers name their pipe
/// job `tauri-segment-<sessionId>-<index>`
/// (`apps/web/src/services/tauri-segment-backend.ts`), so
/// `export_segments` teardown passes that prefix to stop still-feeding
/// segment encoders when the session is cancelled/failed from the editor:
/// destroying the worker windows alone leaves these Rust-held children
/// blocked on stdin forever. Same kill-before-stdin ordering as
/// `export_cancel_pipe` (a blocked `write_all` holds the stdin lock).
pub(crate) fn cancel_pipe_jobs_with_prefix(jobs: &ExportPipeJobs, prefix: &str) -> usize {
    let removed: Vec<PipeJob> = {
        let mut guard = match jobs.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let ids: Vec<String> = guard
            .keys()
            .filter(|job_id| job_id.starts_with(prefix))
            .cloned()
            .collect();
        ids.iter().filter_map(|job_id| guard.remove(job_id)).collect()
    };
    let mut killed = 0usize;
    for job in &removed {
        let kill_ok = match job.child.lock() {
            Ok(mut guard) => guard.kill().is_ok(),
            Err(poisoned) => poisoned.into_inner().kill().is_ok(),
        };
        if kill_ok {
            killed += 1;
        }
        match job.stdin.lock() {
            Ok(mut guard) => {
                let _ = guard.take();
            }
            Err(poisoned) => {
                let _ = poisoned.into_inner().take();
            }
        }
    }
    killed
}
