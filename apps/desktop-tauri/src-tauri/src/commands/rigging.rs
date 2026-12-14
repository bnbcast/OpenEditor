//! Blender humanoid-rigging commands (Tauri 2 port of the Electron sidecar
//! `apps/desktop/src/main/sidecar/rigging-backend.ts` +
//! `sidecar/blender-path.ts`, preload surface `rigging.{probeBackend,
//! rigHumanoidModel}`, schemas in `apps/desktop/src/shared/ipc-contract.ts`).
//!
//! # Commands (register in the single `generate_handler![...]`, `src/lib.rs`)
//!
//! Declare `pub mod rigging;` in `src/commands/mod.rs`, then register:
//!
//! ```text
//! commands::rigging::rigging_probe_backend,
//! commands::rigging::rigging_rig_humanoid_model,
//! ```
//!
//! `rigging_probe` (alias of `rigging_probe_backend`) and `rigging_rig`
//! (alias of `rigging_rig_humanoid_model`) are also provided for callers using
//! the shortened names; register them too if you expose them. No managed
//! state is required.
//!
//! JS signatures (the Tauri bridge in `apps/web/src/desktop/tauri-bridge.ts`
//! already invokes the canonical names, so these are the live contract):
//!
//! ```ts
//! invoke<RiggingProbe>("rigging_probe_backend")
//!   // -> { available, provider: "blender", mode?, path?, version?, error?, hint? }
//!   //    mode: "configured" | "bundled" | "system"; `hint` aliases `error`
//!   //    when unavailable (absent when available). Never rejects.
//! invoke<RigHumanoidModelResult>("rigging_rig_humanoid_model", {
//!   modelUrl, outputPath?, name?, heightMeters?, overwriteExisting?,
//! })
//!   // flat args (bridge/Electron preload shape). The `rigging_rig` alias
//!   // additionally accepts `{ request: { modelUrl, ... } }` wrapping.
//!   // -> RigHumanoidModelResult (see below). Never rejects.
//! ```
//!
//! `RigHumanoidModelResult` mirrors `rigHumanoidModelResultSchema` exactly:
//! `{ ok, provider: "blender", inputUrl, outputUrl?, outputPath?,
//! armatureName?, createdArmature, preservedExistingArmature,
//! skinnedMeshCount, meshCount, boneCount,
//! warnings: [{ code, severity: "info"|"warning"|"error", message }],
//! error? }`. Optional fields are omitted (not `null`) when absent, because
//! the zod schema rejects `null` for them.
//!
//! # Blender resolution (mirrors `blender-path.ts` order)
//!
//! 1. `configured`: `$OPENREEL_BLENDER_PATH`, else `$BLENDER_PATH` (first
//!    non-empty). A configured candidate that exists (or is the bare name
//!    `blender`) but fails `--version` ends the probe immediately.
//! 2. `bundled`: `<resource_dir>/rigging/blender/<platform>-<arch>/...`
//!    (Tauri `resource_dir` is the Electron `process.resourcesPath`
//!    equivalent; the integrator must bundle `apps/desktop/resources/rigging`
//!    under `<resource_dir>/rigging/` — Blender binaries are gitignored and
//!    not in this repo). Dev fallback: the first existing slot under
//!    `apps/desktop/resources/rigging/` found via this crate's manifest dir
//!    or cwd/exe ancestors.
//! 3. `system`: macOS `/Applications/Blender.app/...`, `/opt/homebrew/bin`,
//!    `/usr/local/bin`; Windows `C:\Program Files\Blender Foundation\`
//!    `Blender`, `Blender 4.3`, `Blender 4.2`; Linux `/usr/bin/blender`,
//!    `/usr/local/bin/blender`, bare `blender`.
//!
//! Probe runs `<candidate> --version` (5 s timeout, captured output,
//! `CREATE_NO_WINDOW` on Windows like Electron `windowsHide`), requires exit
//! 0, and parses `Blender <x.y[.z]>` from stdout+stderr.
//!
//! # Rig job invocation (mirrors `rigging-backend.ts` lines ~355-411)
//!
//! Electron does **not** read a script from `resources/rigging` and does not
//! use `--python-expr`: it embeds the Python rig script in the sidecar,
//! writes it to a fresh temp dir (`rig_humanoid_model.py` next to a
//! `rig-report.json`), downloads/copies the model there if it is an
//! http(s) URL, then spawns:
//!
//! ```text
//! <blender> --background --factory-startup --python <workDir>/rig_humanoid_model.py --
//!   --input <inputPath> --output <outputPath> --report <workDir>/rig-report.json
//!   --name <name | "OpenReelHumanoid"> [--height-meters <n>] [--overwrite-existing]
//! ```
//!
//! The embedded Python below is a verbatim port of Electron's
//! `blenderRigScript()`. Its JSON report is read back after a successful
//! exit and its fields returned (with `inputUrl`/`outputPath`/`outputUrl`
//! overridden from the request, like Electron). Temp dirs are not cleaned
//! up, mirroring Electron's `mkdtemp` (a defaulted output GLB lives there
//! and is referenced by the returned `outputUrl`).
//!
//! Timeout: Electron kills the job after 180 s (`RIG_JOB_TIMEOUT_MS`); this
//! port uses 10 minutes per the Tauri task spec. stdout/stderr are captured
//! (capped at 20 MiB each, Electron's `maxBuffer`) and only surface in error
//! messages.
//!
//! # Structured failures (never a Tauri `Err`)
//!
//! Both commands always resolve with a value; failures are data, matching
//! Electron's `probeRiggingBackend` / `rigHumanoidModel` returns:
//!
//! - probe unavailable -> `{ available: false, provider, error, hint }`
//! - backend missing at rig time -> warning code `BACKEND_UNAVAILABLE`
//! - spawn/timeout/non-zero exit/report problems -> `BLENDER_JOB_FAILED`
//!   (with `outputPath`/`outputUrl`, like Electron's exec-failure branch)
//! - bad `modelUrl` shape -> `INVALID_MODEL_INPUT`; missing/invalid args ->
//!   `INVALID_ARGS`; download failures -> `MODEL_DOWNLOAD_FAILED` (these
//!   threw in Electron before its try/catch; here they are structured).
//!
//! Known gap: http(s) model downloads use a minimal std-only HTTP/1.1
//! client (redirects + chunked decoding, no TLS in this crate set), so
//! `https://` model URLs return `MODEL_DOWNLOAD_FAILED` instead of being
//! fetched. Pass a local path or `file://` URL for https-hosted models.
//! The https check runs before the Blender probe so a stock install (no
//! Blender) surfaces this permanent limitation instead of masking it
//! behind `BACKEND_UNAVAILABLE` until Blender is installed.

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;
use tauri::Manager as _;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// `<blender> --version` budget (Electron `probeRiggingBackend`: 5 s).
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// Whole rig job budget. Electron: 180 s; Tauri port: 10 min (task spec).
const RIG_JOB_TIMEOUT: Duration = Duration::from_secs(600);
/// Captured stdout/stderr cap per stream (Electron `maxBuffer: 20 MiB`).
const MAX_CAPTURE_BYTES: usize = 20 * 1024 * 1024;
/// Cap for an http(s) model download body.
const MAX_DOWNLOAD_BYTES: usize = 1024 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Wire shapes (ipc-contract.ts riggingBackendProbeSchema /
// rigHumanoidModelResultSchema; rename_all camelCase, omit-if-none)
// ---------------------------------------------------------------------------

/// `RiggingBackendProbe`. `hint` is a Tauri-side alias of `error` (present
/// only when unavailable); the Electron fields are `available`, `provider`,
/// `mode`, `path`, `version`, `error`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RiggingProbe {
    pub available: bool,
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RiggingWarning {
    pub code: String,
    pub severity: String,
    pub message: String,
}

/// `RigHumanoidModelResult`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RigHumanoidModelResult {
    pub ok: bool,
    pub provider: String,
    pub input_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub armature_name: Option<String>,
    pub created_armature: bool,
    pub preserved_existing_armature: bool,
    pub skinned_mesh_count: u64,
    pub mesh_count: u64,
    pub bone_count: u64,
    pub warnings: Vec<RiggingWarning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Parsed `RigHumanoidModelArgs` (internal).
#[derive(Debug, Clone)]
struct RigArgs {
    model_url: String,
    output_path: Option<String>,
    name: Option<String>,
    height_meters: Option<f64>,
    overwrite_existing: Option<bool>,
}

fn rig_failure(
    input_url: &str,
    output_path: Option<String>,
    output_url: Option<String>,
    code: &str,
    message: String,
) -> RigHumanoidModelResult {
    RigHumanoidModelResult {
        ok: false,
        provider: "blender".to_string(),
        input_url: input_url.to_string(),
        output_url,
        output_path,
        armature_name: None,
        created_armature: false,
        preserved_existing_armature: false,
        skinned_mesh_count: 0,
        mesh_count: 0,
        bone_count: 0,
        warnings: vec![RiggingWarning {
            code: code.to_string(),
            severity: "error".to_string(),
            message: message.clone(),
        }],
        error: Some(message),
    }
}

// ---------------------------------------------------------------------------
// Platform helpers (Node platform/arch names, as in blender-path.ts)
// ---------------------------------------------------------------------------

fn platform_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

fn arch_name() -> &'static str {
    match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

/// `blender/<platform>-<arch>/...` slot under the rigging resource root.
fn blender_relative_path() -> PathBuf {
    let slot = format!("{}-{}", platform_name(), arch_name());
    let rest = PathBuf::from("blender").join(slot);
    if cfg!(target_os = "macos") {
        rest.join("Blender.app")
            .join("Contents")
            .join("MacOS")
            .join("Blender")
    } else if cfg!(windows) {
        rest.join("blender.exe")
    } else {
        rest.join("blender")
    }
}

// ---------------------------------------------------------------------------
// Blender candidates (blender-path.ts)
// ---------------------------------------------------------------------------

struct BlenderCandidate {
    path: String,
    mode: &'static str,
}

fn bundled_blender_path(app: &tauri::AppHandle) -> PathBuf {
    let rel = blender_relative_path();
    let mut roots: Vec<PathBuf> = Vec::new();

    // Packaged: <resource_dir>/rigging (Electron: process.resourcesPath/rigging).
    if let Ok(resource_dir) = app.path().resource_dir() {
        roots.push(resource_dir.join("rigging"));
    }

    // Dev fallback tree: apps/desktop/resources/rigging, relative to this
    // crate (apps/desktop-tauri/src-tauri -> ../../desktop/resources/rigging)
    // and to cwd/exe ancestors (repo-root checkouts).
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    roots.push(manifest_dir.join("../../desktop/resources/rigging"));
    roots.push(manifest_dir.join("../../../apps/desktop/resources/rigging"));

    let mut starts: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = env::current_dir() {
        starts.push(cwd);
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            starts.push(dir.to_path_buf());
        }
    }
    for start in &starts {
        for anc in start.ancestors().take(8) {
            roots.push(anc.join("apps/desktop/resources/rigging"));
            roots.push(anc.join("desktop/resources/rigging"));
        }
    }

    // Electron has exactly one bundled candidate; keep that shape by picking
    // the first root whose slot actually exists, else the packaged path.
    for root in &roots {
        let candidate = root.join(&rel);
        if candidate.is_file() {
            return candidate;
        }
    }
    roots
        .first()
        .map(|root| root.join(&rel))
        .unwrap_or_else(|| PathBuf::from("rigging").join(&rel))
}

fn blender_candidates(app: &tauri::AppHandle) -> Vec<BlenderCandidate> {
    let mut candidates: Vec<BlenderCandidate> = Vec::new();

    // 1. configured: OPENREEL_BLENDER_PATH || BLENDER_PATH (non-empty wins).
    let configured = env::var("OPENREEL_BLENDER_PATH")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| env::var("BLENDER_PATH").ok().filter(|v| !v.is_empty()));
    if let Some(path) = configured {
        candidates.push(BlenderCandidate {
            path,
            mode: "configured",
        });
    }

    // 2. bundled slot.
    candidates.push(BlenderCandidate {
        path: bundled_blender_path(app).display().to_string(),
        mode: "bundled",
    });

    // 3. system installs.
    let system_paths: Vec<&str> = if cfg!(target_os = "macos") {
        vec![
            "/Applications/Blender.app/Contents/MacOS/Blender",
            "/opt/homebrew/bin/blender",
            "/usr/local/bin/blender",
        ]
    } else if cfg!(windows) {
        vec![
            r"C:\Program Files\Blender Foundation\Blender\blender.exe",
            r"C:\Program Files\Blender Foundation\Blender 4.3\blender.exe",
            r"C:\Program Files\Blender Foundation\Blender 4.2\blender.exe",
        ]
    } else {
        vec!["/usr/bin/blender", "/usr/local/bin/blender", "blender"]
    };
    for path in system_paths {
        candidates.push(BlenderCandidate {
            path: path.to_string(),
            mode: "system",
        });
    }

    candidates
}

// ---------------------------------------------------------------------------
// Process running: capture stdout/stderr with a timeout, windowsHide.
// (std::process + reader threads; tokio "process" feature is not enabled.)
// ---------------------------------------------------------------------------

struct CapturedRun {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Mirror Electron `windowsHide: true`.
fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    #[cfg(not(windows))]
    let _ = cmd;
}

fn read_capped<R: Read + Send + 'static>(mut reader: R) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf.len() < MAX_CAPTURE_BYTES {
                        let keep = (MAX_CAPTURE_BYTES - buf.len()).min(n);
                        buf.extend_from_slice(&chunk[..keep]);
                    }
                    // Past the cap: keep draining so the child never blocks
                    // on a full pipe (Electron would kill at maxBuffer).
                }
            }
        }
        buf
    })
}

/// Last ~2000 chars of captured output, for error messages.
fn output_tail(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim();
    if trimmed.chars().count() <= 2000 {
        trimmed.to_string()
    } else {
        trimmed.chars().skip(trimmed.chars().count() - 2000).collect()
    }
}

/// Run `program args..`, capturing output. `Err(message)` covers spawn
/// failure and timeout (the child is killed); a non-zero exit is `Ok` with
/// `code != Some(0)`, like Node's inspection of the child result.
fn run_capture(program: &str, args: &[String], timeout: Duration) -> Result<CapturedRun, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not run {program}: {e}"))?;

    let stdout_handle = child.stdout.take().map(read_capped);
    let stderr_handle = child.stderr.take().map(read_capped);

    let deadline = Instant::now() + timeout;
    let code: Option<i32> = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let stderr = stderr_handle
                        .and_then(|h| h.join().ok())
                        .unwrap_or_default();
                    let tail = output_tail(&stderr);
                    return Err(if tail.is_empty() {
                        format!("{program} timed out after {timeout:?}")
                    } else {
                        format!("{program} timed out after {timeout:?}: {tail}")
                    });
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("could not wait for {program}: {e}")),
        }
    };

    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Ok(CapturedRun {
        code,
        stdout,
        stderr,
    })
}

// ---------------------------------------------------------------------------
// probeRiggingBackend
// ---------------------------------------------------------------------------

/// `/Blender\s+([0-9]+(?:\.[0-9]+){1,2})/i` without a regex crate.
fn parse_blender_version(output: &str) -> Option<String> {
    let lower = output.to_ascii_lowercase();
    let start = lower.find("blender")? + "blender".len();
    let rest = &output[start..];
    let rest = rest.trim_start();
    let mut end = 0usize;
    let bytes = rest.as_bytes();
    // First numeric component.
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == 0 {
        return None;
    }
    // One or two ".<digits>" groups (regex quantifier {1,2}).
    let mut groups = 0;
    while groups < 2 {
        let mut i = end;
        if i >= bytes.len() || bytes[i] != b'.' {
            break;
        }
        i += 1;
        let digits_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == digits_start {
            break;
        }
        end = i;
        groups += 1;
    }
    if groups == 0 {
        return None;
    }
    Some(rest[..end].to_string())
}

fn unavailable_probe(error: String, mode: Option<String>, path: Option<String>) -> RiggingProbe {
    RiggingProbe {
        available: false,
        provider: "blender".to_string(),
        mode,
        path,
        version: None,
        hint: Some(error.clone()),
        error: Some(error),
    }
}

fn probe_impl(app: &tauri::AppHandle) -> RiggingProbe {
    let mut attempted: Vec<String> = Vec::new();

    for candidate in blender_candidates(app) {
        // Electron: bare "blender" skips the existence check (PATH lookup);
        // everything else must pass access() first.
        let bare = candidate.path == "blender";
        if !bare && !Path::new(&candidate.path).exists() {
            attempted.push(format!("{}:{}", candidate.mode, candidate.path));
            continue;
        }

        let failure: String = match run_capture(
            &candidate.path,
            &["--version".to_string()],
            VERSION_TIMEOUT,
        ) {
            Ok(run) if run.code == Some(0) => {
                let combined = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&run.stdout),
                    String::from_utf8_lossy(&run.stderr)
                );
                return RiggingProbe {
                    available: true,
                    provider: "blender".to_string(),
                    mode: Some(candidate.mode.to_string()),
                    path: Some(candidate.path.clone()),
                    version: parse_blender_version(&combined),
                    error: None,
                    hint: None,
                };
            }
            Ok(run) => {
                let tail = {
                    let stderr_tail = output_tail(&run.stderr);
                    if stderr_tail.is_empty() {
                        output_tail(&run.stdout)
                    } else {
                        stderr_tail
                    }
                };
                let code = run
                    .code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "unknown".to_string());
                if tail.is_empty() {
                    format!("{} --version exited with code {code}", candidate.path)
                } else {
                    format!(
                        "{} --version exited with code {code}: {tail}",
                        candidate.path
                    )
                }
            }
            Err(message) => message,
        };

        attempted.push(format!("{}:{}", candidate.mode, candidate.path));
        // A configured-but-broken Blender is definitive (Electron returns
        // immediately instead of falling through to bundled/system).
        if candidate.mode == "configured" {
            return unavailable_probe(
                failure,
                Some(candidate.mode.to_string()),
                Some(candidate.path.clone()),
            );
        }
    }

    unavailable_probe(
        format!(
            "Blender not found. Checked {} candidate(s): {}. Set OPENREEL_BLENDER_PATH or \
             bundle Blender under resources/rigging/blender/<platform>-<arch>.",
            attempted.len(),
            attempted.join(", ")
        ),
        None,
        None,
    )
}

async fn probe_inner(app: tauri::AppHandle) -> RiggingProbe {
    match tauri::async_runtime::spawn_blocking(move || probe_impl(&app)).await {
        Ok(probe) => probe,
        Err(e) => unavailable_probe(format!("Could not run Blender probe: {e}"), None, None),
    }
}

/// Probe the Blender rigging backend (preload `rigging.probeBackend`).
/// Always resolves; `available: false` carries `error`/`hint`.
#[tauri::command]
pub async fn rigging_probe_backend(app: tauri::AppHandle) -> RiggingProbe {
    probe_inner(app).await
}

/// Alias of `rigging_probe_backend`.
#[tauri::command]
pub async fn rigging_probe(app: tauri::AppHandle) -> RiggingProbe {
    probe_inner(app).await
}

// ---------------------------------------------------------------------------
// Rig job helpers: temp dir, model input, paths/URLs
// ---------------------------------------------------------------------------

fn temp_rigging_dir() -> Result<PathBuf, String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    for _ in 0..100 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = env::temp_dir().join(format!(
            "openreel-rigging-{}-{nanos}-{n}",
            std::process::id()
        ));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("could not create {}: {e}", dir.display())),
        }
    }
    Err("could not create a unique rigging temp directory".to_string())
}

/// Electron `extensionFromUrl`: extname of the URL pathname, else ".glb".
fn extension_from_url(url: &str) -> String {
    let path_part = url.split(['?', '#']).next().unwrap_or(url);
    let file = path_part
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path_part);
    match file.rfind('.') {
        Some(idx) if idx > 0 => file[idx..].to_lowercase(),
        _ => ".glb".to_string(),
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(windows)]
fn file_url_to_windows_path(decoded: &str) -> String {
    let slashed = decoded.replace('/', "\\");
    // file:///C:/... -> C:\... ; file://host/share -> \\host\share
    let trimmed = slashed.strip_prefix('\\').unwrap_or(&slashed);
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return trimmed.to_string();
    }
    if slashed.starts_with("\\\\") {
        return slashed;
    }
    format!("\\{trimmed}")
}

/// Minimal `fileURLToPath` for local URLs (host segment dropped).
fn file_url_to_path(url: &str) -> String {
    let rest = url.strip_prefix("file://").unwrap_or(url);
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let decoded = percent_decode(rest);
    #[cfg(windows)]
    {
        file_url_to_windows_path(&decoded)
    }
    #[cfg(not(windows))]
    {
        decoded
    }
}

/// `pathToFileURL` equivalent: `file:///abs/path` with %-encoding.
fn path_to_file_url(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut url = String::from("file://");
    if !normalized.starts_with('/') {
        url.push('/');
    }
    for byte in normalized.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                url.push(byte as char);
            }
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

// ---------------------------------------------------------------------------
// Minimal http:// model download (std only; https unsupported, see module
// docs). Follows redirects, decodes chunked bodies, `Connection: close`.
// ---------------------------------------------------------------------------

struct ParsedUrl {
    authority: String,
    host: String,
    port: u16,
    path: String,
}

/// Case-insensitive `http://` / `https://` prefix test. URL schemes are
/// case-insensitive (Electron's `fetch` and its `/^https?:\/\//i` test accept
/// `HTTPS://...`), and `resolve_model_input` already routes any-case
/// schemes here, so the download path must match them too instead of
/// failing `HTTPS://` later with a cryptic "not an http URL".
fn has_scheme_ci(url: &str, scheme: &str) -> bool {
    url.get(..scheme.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
}

/// Strip a case-insensitive scheme prefix (`http://`); `None` if absent.
/// The matched prefix is ASCII, so byte-indexing at `scheme.len()` is on a
/// char boundary.
fn strip_scheme_ci<'a>(url: &'a str, scheme: &str) -> Option<&'a str> {
    if has_scheme_ci(url, scheme) {
        Some(&url[scheme.len()..])
    } else {
        None
    }
}

fn https_download_unsupported() -> String {
    "Could not download model (https URLs are not supported by the Tauri \
     rigging backend yet; download the model or pass a file path)"
        .to_string()
}

fn parse_http_url(url: &str) -> Result<ParsedUrl, String> {
    let rest = strip_scheme_ci(url, "http://")
        .ok_or_else(|| "not an http URL".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        // [ipv6]:port
        match stripped.find(']') {
            Some(end) => {
                let host = &stripped[..end];
                let port = stripped[end + 1..]
                    .strip_prefix(':')
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(80);
                (host.to_string(), port)
            }
            None => (authority.to_string(), 80),
        }
    } else if let Some(idx) = authority.rfind(':') {
        match authority[idx + 1..].parse::<u16>() {
            Ok(port) => (authority[..idx].to_string(), port),
            Err(_) => (authority.to_string(), 80),
        }
    } else {
        (authority.to_string(), 80)
    };
    Ok(ParsedUrl {
        authority: authority.to_string(),
        host,
        port,
        path: if path.is_empty() { "/".to_string() } else { path.to_string() },
    })
}

fn dechunk(body: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut pos = 0usize;
    while pos < body.len() {
        // Find end of the chunk-size line.
        let line_end = match body[pos..].windows(2).position(|w| w == b"\r\n") {
            Some(rel) => pos + rel,
            None => break,
        };
        let size_str = String::from_utf8_lossy(&body[pos..line_end]);
        let size_str = size_str.split(';').next().unwrap_or("").trim();
        let size = match usize::from_str_radix(size_str, 16) {
            Ok(n) => n,
            Err(_) => break,
        };
        // `line_end` points at a found "\r\n", so +2 is in bounds in
        // practice; checked_add keeps a crafted body from overflowing.
        pos = match line_end.checked_add(2) {
            Some(p) => p,
            None => break,
        };
        if size == 0 {
            break;
        }
        // Like `services.rs`'s dechunk guard (`rest.len() < size`):
        // a server-supplied chunk size near `usize::MAX` must not be
        // added to `pos` unchecked. Validate against the remaining
        // body first, then compute `end` with checked_add.
        if pos > body.len() || size > body.len() - pos {
            break;
        }
        let end = match pos.checked_add(size) {
            Some(end) => end.min(body.len()),
            None => break,
        };
        out.extend_from_slice(&body[pos..end]);
        pos = end.saturating_add(2); // trailing CRLF
    }
    out
}

fn resolve_redirect(base: &str, location: &str) -> String {
    let location = location.trim();
    if has_scheme_ci(location, "http://") || has_scheme_ci(location, "https://") {
        return location.to_string();
    }
    let scheme = if has_scheme_ci(base, "https://") {
        "https"
    } else {
        "http"
    };
    let parsed = match parse_http_url(base) {
        Ok(p) => p,
        Err(_) => return location.to_string(),
    };
    if let Some(stripped) = location.strip_prefix("//") {
        return format!("{scheme}://{stripped}");
    }
    if location.starts_with('/') {
        return format!("{scheme}://{}{location}", parsed.authority);
    }
    let dir_end = parsed.path.rfind('/').map(|i| i + 1).unwrap_or(1);
    format!(
        "{scheme}://{}{}",
        parsed.authority,
        &parsed.path[..dir_end]
    ) + location
}

/// One-shot HTTP response; headers are lower-cased names.
struct HttpResponse {
    code: u16,
    reason: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// Returns an `HttpResponse`; headers are lower-cased names.
fn http_get_once(url: &str) -> Result<HttpResponse, String> {
    let parsed = parse_http_url(url)?;
    let mut stream = TcpStream::connect((parsed.host.as_str(), parsed.port))
        .map_err(|e| format!("Could not download model ({e})"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: OpenReel\r\nAccept: */*\r\n\
         Connection: close\r\n\r\n",
        parsed.path, parsed.authority
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("Could not download model ({e})"))?;

    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16384];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if raw.len() + n > MAX_DOWNLOAD_BYTES {
                    return Err("Could not download model (model too large)".to_string());
                }
                raw.extend_from_slice(&buf[..n]);
            }
            Err(e) => return Err(format!("Could not download model ({e})")),
        }
    }

    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, 4))
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2)));
    let (header_end, sep_len) = split.ok_or_else(|| {
        "Could not download model (malformed HTTP response)".to_string()
    })?;
    let header_text = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut lines = header_text.lines();
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.splitn(3, ' ');
    let _version = parts.next().unwrap_or("");
    let code: u16 = parts.next().and_then(|c| c.parse().ok()).unwrap_or(0);
    let reason = parts.next().unwrap_or("").trim().to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let body = &raw[header_end + sep_len..];
    let chunked = headers.iter().any(|(name, value)| {
        name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked")
    });
    let body = if chunked { dechunk(body) } else { body.to_vec() };
    Ok(HttpResponse {
        code,
        reason,
        headers,
        body,
    })
}

fn download_model(url: &str) -> Result<Vec<u8>, String> {
    let mut current = url.to_string();
    for _ in 0..=5 {
        if has_scheme_ci(&current, "https://") {
            return Err(https_download_unsupported());
        }
        let HttpResponse {
            code,
            reason,
            headers,
            body,
        } = http_get_once(&current)?;
        if [301, 302, 303, 307, 308].contains(&code) {
            if let Some((_, location)) = headers.iter().find(|(name, _)| name == "location") {
                current = resolve_redirect(&current, location);
                continue;
            }
        }
        if code != 200 {
            let reason = if reason.is_empty() {
                match code {
                    404 => "Not Found".to_string(),
                    403 => "Forbidden".to_string(),
                    500 => "Internal Server Error".to_string(),
                    _ => "Unknown".to_string(),
                }
            } else {
                reason
            };
            return Err(format!("Could not download model ({code} {reason})"));
        }
        return Ok(body);
    }
    Err("Could not download model (too many redirects)".to_string())
}

/// Electron `resolveModelInput`; errors are `(warning-code, message)`.
fn resolve_model_input(model_url: &str, work_dir: &Path) -> Result<PathBuf, (&'static str, String)> {
    if let Some(_rest) = model_url.strip_prefix("file://") {
        let path = file_url_to_path(model_url);
        if path.is_empty() {
            return Err((
                "INVALID_MODEL_INPUT",
                "rig_humanoid_model requires an absolute path, file:// URL, or http(s) URL"
                    .to_string(),
            ));
        }
        return Ok(PathBuf::from(path));
    }
    if Path::new(model_url).is_absolute() {
        return Ok(PathBuf::from(model_url));
    }
    if model_url.to_ascii_lowercase().starts_with("http://")
        || model_url.to_ascii_lowercase().starts_with("https://")
    {
        let bytes = download_model(model_url).map_err(|e| ("MODEL_DOWNLOAD_FAILED", e))?;
        let input_path = work_dir.join(format!("source{}", extension_from_url(model_url)));
        fs::write(&input_path, &bytes).map_err(|e| {
            (
                "MODEL_DOWNLOAD_FAILED",
                format!("could not write downloaded model {}: {e}", input_path.display()),
            )
        })?;
        return Ok(input_path);
    }
    Err((
        "INVALID_MODEL_INPUT",
        "rig_humanoid_model requires an absolute path, file:// URL, or http(s) URL".to_string(),
    ))
}

// ---------------------------------------------------------------------------
// Embedded Blender Python script (verbatim port of Electron blenderRigScript)
// ---------------------------------------------------------------------------

const BLENDER_RIG_SCRIPT: &str = r##"
import argparse
import json
import math
import os
import sys
import traceback

import bpy
from mathutils import Vector


def warning(code, severity, message):
    return {"code": code, "severity": severity, "message": message}


def parse_args():
    argv = sys.argv
    if "--" in argv:
        argv = argv[argv.index("--") + 1:]
    else:
        argv = []
    parser = argparse.ArgumentParser()
    parser.add_argument("--input", required=True)
    parser.add_argument("--output", required=True)
    parser.add_argument("--report", required=True)
    parser.add_argument("--name", default="OpenReelHumanoid")
    parser.add_argument("--height-meters", type=float, default=0.0)
    parser.add_argument("--overwrite-existing", action="store_true")
    return parser.parse_args(argv)


def import_model(input_path):
    ext = os.path.splitext(input_path)[1].lower()
    if ext not in [".glb", ".gltf"]:
        raise RuntimeError("Only GLB/glTF humanoid rig jobs are supported")
    bpy.ops.import_scene.gltf(filepath=input_path)


def mesh_objects():
    return [obj for obj in bpy.context.scene.objects if obj.type == "MESH"]


def armature_objects():
    return [obj for obj in bpy.context.scene.objects if obj.type == "ARMATURE"]


def mesh_bounds(meshes):
    points = []
    for obj in meshes:
        for corner in obj.bound_box:
            points.append(obj.matrix_world @ Vector(corner))
    if not points:
        return Vector((-0.5, -0.5, 0.0)), Vector((0.5, 0.5, 2.0))
    min_v = Vector((min(p.x for p in points), min(p.y for p in points), min(p.z for p in points)))
    max_v = Vector((max(p.x for p in points), max(p.y for p in points), max(p.z for p in points)))
    return min_v, max_v


def count_skinned_meshes(meshes):
    count = 0
    for obj in meshes:
        if any(mod.type == "ARMATURE" for mod in obj.modifiers):
            count += 1
    return count


def create_bone(edit_bones, name, head, tail, parent=None):
    bone = edit_bones.new(name)
    bone.head = head
    bone.tail = tail
    if parent is not None:
        bone.parent = parent
        bone.use_connect = False
    return bone


def create_humanoid_armature(name, meshes):
    min_v, max_v = mesh_bounds(meshes)
    size = max_v - min_v
    height = max(size.z, 0.01)
    center = (min_v + max_v) * 0.5
    shoulder_span = max(size.x * 0.55, height * 0.28)
    hip_span = max(size.x * 0.22, height * 0.10)
    arm_len = max(size.x * 0.32, height * 0.24)
    y = center.y
    z0 = min_v.z

    armature_data = bpy.data.armatures.new(f"{name}Armature")
    armature_obj = bpy.data.objects.new(f"{name} Armature", armature_data)
    bpy.context.collection.objects.link(armature_obj)
    bpy.context.view_layer.objects.active = armature_obj
    armature_obj.select_set(True)
    bpy.ops.object.mode_set(mode="EDIT")
    bones = armature_data.edit_bones

    hips = create_bone(
        bones,
        "Hips",
        Vector((center.x, y, z0 + height * 0.45)),
        Vector((center.x, y, z0 + height * 0.55)),
    )
    spine = create_bone(
        bones,
        "Spine",
        hips.tail,
        Vector((center.x, y, z0 + height * 0.70)),
        hips,
    )
    chest = create_bone(
        bones,
        "Chest",
        spine.tail,
        Vector((center.x, y, z0 + height * 0.82)),
        spine,
    )
    neck = create_bone(
        bones,
        "Neck",
        chest.tail,
        Vector((center.x, y, z0 + height * 0.89)),
        chest,
    )
    create_bone(
        bones,
        "Head",
        neck.tail,
        Vector((center.x, y, z0 + height * 0.98)),
        neck,
    )

    for suffix, sign in [(".L", -1.0), (".R", 1.0)]:
        shoulder = Vector((center.x + sign * shoulder_span * 0.5, y, z0 + height * 0.79))
        elbow = Vector((center.x + sign * (shoulder_span * 0.5 + arm_len * 0.45), y, z0 + height * 0.63))
        wrist = Vector((center.x + sign * (shoulder_span * 0.5 + arm_len * 0.85), y, z0 + height * 0.48))
        hand_tip = Vector((center.x + sign * (shoulder_span * 0.5 + arm_len), y, z0 + height * 0.45))
        upper = create_bone(bones, f"UpperArm{suffix}", shoulder, elbow, chest)
        fore = create_bone(bones, f"Forearm{suffix}", elbow, wrist, upper)
        create_bone(bones, f"Hand{suffix}", wrist, hand_tip, fore)

        hip = Vector((center.x + sign * hip_span * 0.5, y, z0 + height * 0.45))
        knee = Vector((center.x + sign * hip_span * 0.45, y, z0 + height * 0.23))
        ankle = Vector((center.x + sign * hip_span * 0.42, y, z0 + height * 0.04))
        toe = Vector((center.x + sign * hip_span * 0.42, y - height * 0.10, z0 + height * 0.02))
        thigh = create_bone(bones, f"UpperLeg{suffix}", hip, knee, hips)
        shin = create_bone(bones, f"LowerLeg{suffix}", knee, ankle, thigh)
        create_bone(bones, f"Foot{suffix}", ankle, toe, shin)

    bpy.ops.object.mode_set(mode="OBJECT")
    return armature_obj


def bind_meshes_to_armature(meshes, armature_obj, warnings):
    for obj in meshes:
        bpy.ops.object.select_all(action="DESELECT")
        obj.select_set(True)
        armature_obj.select_set(True)
        bpy.context.view_layer.objects.active = armature_obj
        try:
            bpy.ops.object.parent_set(type="ARMATURE_AUTO")
        except Exception as exc:
            warnings.append(warning("AUTO_WEIGHTS_FAILED", "warning", f"{obj.name}: {exc}"))
            if not any(mod.type == "ARMATURE" and mod.object == armature_obj for mod in obj.modifiers):
                mod = obj.modifiers.new("OpenReel Armature", "ARMATURE")
                mod.object = armature_obj


def export_glb(output_path):
    bpy.ops.export_scene.gltf(
        filepath=output_path,
        export_format="GLB",
        export_skins=True,
        export_animations=True,
    )


def run():
    args = parse_args()
    warnings = []
    try:
        import_model(args.input)
        meshes = mesh_objects()
        existing_armatures = armature_objects()
        created_armature = False
        preserved = False
        armature = existing_armatures[0] if existing_armatures else None

        if not meshes:
            warnings.append(warning("NO_MESHES", "error", "Imported model has no meshes to rig."))

        if armature is not None and not args.overwrite_existing:
            preserved = True
            warnings.append(warning("EXISTING_ARMATURE", "info", "Existing armature preserved."))
        else:
            if args.overwrite_existing:
                for obj in existing_armatures:
                    bpy.data.objects.remove(obj, do_unlink=True)
            armature = create_humanoid_armature(args.name, meshes)
            created_armature = True
            bind_meshes_to_armature(meshes, armature, warnings)

        meshes = mesh_objects()
        armatures = armature_objects()
        bone_count = sum(len(obj.data.bones) for obj in armatures)
        skinned_mesh_count = count_skinned_meshes(meshes)
        if created_armature and skinned_mesh_count == 0 and meshes:
            warnings.append(warning("NO_SKIN_BINDINGS", "warning", "Armature was created, but no mesh has an armature binding."))

        export_glb(args.output)
        result = {
            "ok": True,
            "provider": "blender",
            "inputUrl": args.input,
            "outputPath": args.output,
            "outputUrl": "",
            "armatureName": armature.name if armature else None,
            "createdArmature": created_armature,
            "preservedExistingArmature": preserved,
            "skinnedMeshCount": skinned_mesh_count,
            "meshCount": len(meshes),
            "boneCount": bone_count,
            "warnings": warnings,
        }
    except Exception as exc:
        result = {
            "ok": False,
            "provider": "blender",
            "inputUrl": args.input,
            "outputPath": args.output,
            "createdArmature": False,
            "preservedExistingArmature": False,
            "skinnedMeshCount": 0,
            "meshCount": 0,
            "boneCount": 0,
            "warnings": [warning("RIG_JOB_FAILED", "error", str(exc))],
            "error": traceback.format_exc(),
        }
    with open(args.report, "w", encoding="utf-8") as handle:
        json.dump(result, handle)


run()
"##;

// ---------------------------------------------------------------------------
// Report extraction (Electron returns the Python report with request fields
// overridden; extraction here is tolerant because the script owns the shape)
// ---------------------------------------------------------------------------

fn string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

fn count_field(value: &Value, key: &str) -> u64 {
    value
        .get(key)
        .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)))
        .unwrap_or(0)
}

fn result_from_report(report: &Value, args: &RigArgs, output_path: &str) -> RigHumanoidModelResult {
    let mut warnings: Vec<RiggingWarning> = Vec::new();
    if let Some(items) = report.get("warnings").and_then(|w| w.as_array()) {
        for item in items {
            let severity_raw = item
                .get("severity")
                .and_then(|v| v.as_str())
                .unwrap_or("warning");
            warnings.push(RiggingWarning {
                code: item
                    .get("code")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                severity: match severity_raw {
                    "info" | "warning" | "error" => severity_raw.to_string(),
                    _ => "warning".to_string(),
                },
                message: item
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            });
        }
    }

    RigHumanoidModelResult {
        ok: report.get("ok").and_then(|v| v.as_bool()).unwrap_or(false),
        provider: "blender".to_string(),
        input_url: args.model_url.clone(),
        output_url: Some(path_to_file_url(output_path)),
        output_path: Some(output_path.to_string()),
        armature_name: string_field(report, "armatureName"),
        created_armature: report
            .get("createdArmature")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        preserved_existing_armature: report
            .get("preservedExistingArmature")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        skinned_mesh_count: count_field(report, "skinnedMeshCount"),
        mesh_count: count_field(report, "meshCount"),
        bone_count: count_field(report, "boneCount"),
        warnings,
        error: string_field(report, "error"),
    }
}

// ---------------------------------------------------------------------------
// Rig job (blocking; commands run it via spawn_blocking)
// ---------------------------------------------------------------------------

fn rig_job_blocking(app: tauri::AppHandle, args: RigArgs) -> RigHumanoidModelResult {
    // Pre-flight: an https model can never succeed in this build (std-only
    // HTTP client, no TLS), whatever Blender is installed. Fail with that
    // permanent limitation first instead of letting a stock install's
    // BACKEND_UNAVAILABLE mask it until after Blender is installed and
    // the job retried (Electron probes first, but its fetch makes https
    // work whenever Blender exists, so the order is unobservable there).
    // http(s) URLs that redirect to https still fail at download time.
    if has_scheme_ci(&args.model_url, "https://") {
        return rig_failure(
            &args.model_url,
            None,
            None,
            "MODEL_DOWNLOAD_FAILED",
            https_download_unsupported(),
        );
    }

    // 1. Backend probe; unavailable is a structured return, never an Err.
    let backend = probe_impl(&app);
    let blender_path = match (&backend.available, &backend.path) {
        (true, Some(path)) => path.clone(),
        _ => {
            let message = backend
                .error
                .clone()
                .unwrap_or_else(|| "Blender rigging backend is unavailable.".to_string());
            return rig_failure(
                &args.model_url,
                None,
                None,
                "BACKEND_UNAVAILABLE",
                message,
            );
        }
    };

    // 2. Temp work dir (not cleaned up; a defaulted output lives there).
    let work_dir = match temp_rigging_dir() {
        Ok(dir) => dir,
        Err(message) => {
            return rig_failure(
                &args.model_url,
                None,
                None,
                "BLENDER_JOB_FAILED",
                message,
            )
        }
    };

    // 3. Model input (absolute path / file:// / http(s) download).
    let input_path = match resolve_model_input(&args.model_url, &work_dir) {
        Ok(path) => path,
        Err((code, message)) => {
            return rig_failure(&args.model_url, None, None, code, message)
        }
    };

    // 4. Output path (Electron: trimmed outputPath or workDir/rigged-model.glb,
    //    parent dir created recursively).
    let output_path_str = match args.output_path.as_deref().map(str::trim) {
        Some(trimmed) if !trimmed.is_empty() => trimmed.to_string(),
        _ => work_dir.join("rigged-model.glb").display().to_string(),
    };
    let output_path = PathBuf::from(&output_path_str);
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = fs::create_dir_all(parent) {
                return rig_failure(
                    &args.model_url,
                    Some(output_path_str.clone()),
                    Some(path_to_file_url(&output_path_str)),
                    "BLENDER_JOB_FAILED",
                    format!("could not create output directory {}: {e}", parent.display()),
                );
            }
        }
    }

    // 5. Script + report paths, write the embedded Python script.
    let report_path = work_dir.join("rig-report.json");
    let script_path = work_dir.join("rig_humanoid_model.py");
    if let Err(e) = fs::write(&script_path, BLENDER_RIG_SCRIPT) {
        return rig_failure(
            &args.model_url,
            Some(output_path_str.clone()),
            Some(path_to_file_url(&output_path_str)),
            "BLENDER_JOB_FAILED",
            format!("could not write rig script {}: {e}", script_path.display()),
        );
    }

    // 6. Exact Electron argv (conditionals mirror its truthiness checks:
    //    height only when non-zero, overwrite only when true).
    let mut argv: Vec<String> = vec![
        "--background".to_string(),
        "--factory-startup".to_string(),
        "--python".to_string(),
        script_path.display().to_string(),
        "--".to_string(),
        "--input".to_string(),
        input_path.display().to_string(),
        "--output".to_string(),
        output_path_str.clone(),
        "--report".to_string(),
        report_path.display().to_string(),
        "--name".to_string(),
        args.name.clone().unwrap_or_else(|| "OpenReelHumanoid".to_string()),
    ];
    if let Some(height) = args.height_meters {
        if height != 0.0 {
            argv.push("--height-meters".to_string());
            argv.push(format!("{height}"));
        }
    }
    if args.overwrite_existing == Some(true) {
        argv.push("--overwrite-existing".to_string());
    }

    // 7. Run headless with captured output and the job timeout.
    match run_capture(&blender_path, &argv, RIG_JOB_TIMEOUT) {
        Err(message) => rig_failure(
            &args.model_url,
            Some(output_path_str.clone()),
            Some(path_to_file_url(&output_path_str)),
            "BLENDER_JOB_FAILED",
            message,
        ),
        Ok(run) if run.code != Some(0) => {
            let tail = {
                let stderr_tail = output_tail(&run.stderr);
                if stderr_tail.is_empty() {
                    output_tail(&run.stdout)
                } else {
                    stderr_tail
                }
            };
            let code = run
                .code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            let message = if tail.is_empty() {
                format!("Blender rigging job exited with code {code}")
            } else {
                format!("Blender rigging job exited with code {code}: {tail}")
            };
            rig_failure(
                &args.model_url,
                Some(output_path_str.clone()),
                Some(path_to_file_url(&output_path_str)),
                "BLENDER_JOB_FAILED",
                message,
            )
        }
        Ok(_run) => {
            // 8. Read the Python report back (Electron parses it directly).
            let raw = match fs::read_to_string(&report_path) {
                Ok(raw) => raw,
                Err(e) => {
                    return rig_failure(
                        &args.model_url,
                        Some(output_path_str.clone()),
                        Some(path_to_file_url(&output_path_str)),
                        "BLENDER_JOB_FAILED",
                        format!(
                            "could not read rig report {}: {e}",
                            report_path.display()
                        ),
                    );
                }
            };
            let report: Value = match serde_json::from_str::<Value>(&raw) {
                Ok(value) if value.is_object() => value,
                Ok(_) => {
                    return rig_failure(
                        &args.model_url,
                        Some(output_path_str.clone()),
                        Some(path_to_file_url(&output_path_str)),
                        "BLENDER_JOB_FAILED",
                        format!(
                            "rig report {} is not a JSON object",
                            report_path.display()
                        ),
                    );
                }
                Err(e) => {
                    return rig_failure(
                        &args.model_url,
                        Some(output_path_str.clone()),
                        Some(path_to_file_url(&output_path_str)),
                        "BLENDER_JOB_FAILED",
                        format!(
                            "could not parse rig report {}: {e}",
                            report_path.display()
                        ),
                    );
                }
            };
            result_from_report(&report, &args, &output_path_str)
        }
    }
}

// ---------------------------------------------------------------------------
// Arg parsing: accept both the bridge's flat { modelUrl, ... } invoke args
// and a wrapped { request: { modelUrl, ... } } (alias command).
// ---------------------------------------------------------------------------

fn request_value<'a>(request: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    request.get(camel).or_else(|| request.get(snake))
}

fn parse_rig_args(
    request: Option<Value>,
    model_url: Option<String>,
    output_path: Option<String>,
    name: Option<String>,
    height_meters: Option<f64>,
    overwrite_existing: Option<bool>,
) -> Result<RigArgs, String> {
    let mut req_model: Option<String> = None;
    let mut req_output: Option<String> = None;
    let mut req_name: Option<String> = None;
    let mut req_height: Option<f64> = None;
    let mut req_overwrite: Option<bool> = None;

    if let Some(req) = &request {
        if !req.is_object() {
            return Err("request must be an object with modelUrl".to_string());
        }
        req_model = request_value(req, "modelUrl", "model_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        req_output = request_value(req, "outputPath", "output_path")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        req_name = request_value(req, "name", "name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        req_height = request_value(req, "heightMeters", "height_meters")
            .and_then(|v| v.as_f64());
        req_overwrite = request_value(req, "overwriteExisting", "overwrite_existing")
            .and_then(|v| v.as_bool());
    }

    let model_url = model_url.or(req_model).unwrap_or_default();
    if model_url.is_empty() {
        // Keep the attempted URL (if any) on the struct via the caller.
        return Err("modelUrl is required".to_string());
    }

    Ok(RigArgs {
        model_url,
        output_path: output_path.or(req_output),
        name: name.or(req_name),
        height_meters: height_meters.or(req_height),
        overwrite_existing: overwrite_existing.or(req_overwrite),
    })
}

/// Best-effort inputUrl for an INVALID_ARGS failure result.
fn attempted_model_url(
    request: &Option<Value>,
    model_url: &Option<String>,
) -> String {
    if let Some(m) = model_url {
        return m.clone();
    }
    if let Some(req) = request {
        if let Some(v) = request_value(req, "modelUrl", "model_url") {
            if let Some(s) = v.as_str() {
                return s.to_string();
            }
        }
    }
    String::new()
}

async fn rig_inner(
    app: tauri::AppHandle,
    request: Option<Value>,
    model_url: Option<String>,
    output_path: Option<String>,
    name: Option<String>,
    height_meters: Option<f64>,
    overwrite_existing: Option<bool>,
) -> RigHumanoidModelResult {
    let input_url = attempted_model_url(&request, &model_url);
    let args = match parse_rig_args(
        request,
        model_url,
        output_path,
        name,
        height_meters,
        overwrite_existing,
    ) {
        Ok(args) => args,
        Err(message) => {
            return rig_failure(&input_url, None, None, "INVALID_ARGS", message);
        }
    };
    let input_url = args.model_url.clone();
    match tauri::async_runtime::spawn_blocking(move || rig_job_blocking(app, args)).await {
        Ok(result) => result,
        Err(e) => rig_failure(
            &input_url,
            None,
            None,
            "BLENDER_JOB_FAILED",
            format!("Blender rigging job failed: {e}"),
        ),
    }
}

/// Rig (or preserve) a humanoid armature on a GLB/glTF model via headless
/// Blender (preload `rigging.rigHumanoidModel`). Always resolves with a
/// structured result; see module docs for argument shapes.
#[tauri::command]
pub async fn rigging_rig_humanoid_model(
    app: tauri::AppHandle,
    request: Option<Value>,
    model_url: Option<String>,
    output_path: Option<String>,
    name: Option<String>,
    height_meters: Option<f64>,
    overwrite_existing: Option<bool>,
) -> RigHumanoidModelResult {
    rig_inner(
        app,
        request,
        model_url,
        output_path,
        name,
        height_meters,
        overwrite_existing,
    )
    .await
}

/// Alias of `rigging_rig_humanoid_model`. Accepts the flat bridge args or
/// `{ request: { modelUrl, ... } }`.
#[tauri::command]
pub async fn rigging_rig(
    app: tauri::AppHandle,
    request: Option<Value>,
    model_url: Option<String>,
    output_path: Option<String>,
    name: Option<String>,
    height_meters: Option<f64>,
    overwrite_existing: Option<bool>,
) -> RigHumanoidModelResult {
    rig_inner(
        app,
        request,
        model_url,
        output_path,
        name,
        height_meters,
        overwrite_existing,
    )
    .await
}
