//! Native-plugin (VST3) hosting commands — Tauri port of the Electron
//! `apps/desktop/src/main/plughost/` module (`helper-path.ts`, `helper-process.ts`,
//! `host-service.ts`, `scan-paths.ts`, `render.ts`) and the out-of-process
//! helper in `apps/desktop/native/vst3host/`.
//!
//! # lib.rs wiring (for the integrator — this file registers nothing by itself)
//!
//! In `src/commands/mod.rs` add `pub mod plughost;`, then in the single
//! `tauri::generate_handler![...]` in `src/lib.rs` add:
//!
//! ```text
//! commands::plughost::plughost_helper_path,
//! commands::plughost::plughost_scan,
//! commands::plughost::plughost_describe,
//! commands::plughost::plughost_probe,
//! commands::plughost::plughost_render,
//! commands::plughost::plughost_unblock,
//! commands::plughost::plughost_cancel,
//! commands::plughost::plughost_ui_spawn,
//! commands::plughost::plughost_ui_kill,
//! ```
//!
//! INTEGRATOR TODO (verified 2026-12-14): `lib.rs` registers only the
//! pre-existing seven plughost commands (helper_path/scan/describe/probe/
//! render/ui_spawn/ui_kill) — `plughost_unblock` and `plughost_cancel` are
//! NOT registered yet. Add the two lines above to the single
//! `generate_handler![...]` in `src/lib.rs` (no lib.rs edits were made by
//! this change). `PlughostState` is already `.manage(...)`d there, and the
//! new `active_renders` registry field rides along with it.
//!
//! and manage the UI-session state next to the builder:
//!
//! ```text
//! .manage(commands::plughost::PlughostState::default())
//! ```
//!
//! Frontend (`invoke(...)`) arguments: `plughost_helper_path` takes none
//! (`AppHandle` is injected by Tauri), `plughost_scan` takes none
//! (its `AppHandle` is injected too — it now resolves the blocklist file
//! under `app_data_dir`), `plughost_describe` takes
//! `{ pluginPath, pluginId?, pluginState? }`,
//! `plughost_probe` takes `{ pluginPath }`,
//! `plughost_render` takes `{ request: { pluginId, pluginPath?, state?,
//! values, automation, channels, sampleRate, jobId? }, jobId? }` (channels
//! are planar `number[]` per channel; `jobId` registers the render for
//! `plughost_cancel`, Electron `renderArgs.jobId`), `plughost_unblock`
//! takes `{ id }` (a pluginPath may be passed instead — `{ pluginPath }` /
//! `{ idOrPath }` are accepted aliases and resolve to the bundle's id),
//! `plughost_cancel` takes `{ jobId }` (`{ renderId }` alias accepted),
//! `plughost_ui_spawn` takes `{ sessionId, pluginPath, pluginId?, title?,
//! pluginState?, values? }` and `plughost_ui_kill` takes `{ sessionId }`.
//!
//! # Bridge flip note (tauri-bridge.ts, verified)
//!
//! `apps/web/src/desktop/tauri-bridge.ts` already invokes these exact names
//! through `invokeOrUnavailable` (transparent once registered):
//! `unblock: (id) => invokeOrUnavailable("plughost_unblock", { id })` and
//! `cancel: (jobId) => invokeOrUnavailable("plughost_cancel", { jobId })`,
//! matching Electron preload (`{ id }` / `{ jobId }`). Flipping them to
//! plain `inv(...)` is therefore optional cleanup, not a rename. One
//! pre-existing mismatch the integrator still owns: the bridge's
//! `render: (args) => inv("plughost_render", args)` forwards Electron's
//! flat `{ jobId, pluginId, ... }` whereas Rust expects the nested
//! `{ request: { ..., jobId? }, jobId? }` — nest `args` under `request`
//! (keeping `jobId` reachable via either slot) when wiring cancel.
//!
//! # Wire protocol (correction to the task's "NDJSON" shorthand)
//!
//! The Electron helper does **not** speak NDJSON. `shared/plughost-protocol.ts`
//! and `native/vst3host/protocol.h` define a binary frame on the helper's
//! stdin/stdout pipes: `magic u32 LE ("ORPH") | jsonLength u32 LE |
//! binaryLength u32 LE | json | binary`. The JSON part is a message with a
//! `type` and an echoed `reqId`; the binary part carries planar float32 audio
//! blocks. This file implements that framing, so a real
//! `openreel-vst3host` binary (modes `serve` / `ui`, spawned exactly like
//! Electron's `helperSpawner`: command + `[mode]`, piped stdio,
//! `windowsHide`) can be driven by it.
//!
//! # Semantics mirrored from Electron
//!
//! * Crash isolation: every request has a timeout; on timeout/error the
//!   helper child is killed and reaped. Nothing here loads plugin code in
//!   the host process, and no code path panics on a missing/broken helper.
//! * Missing helper binary => structured bypass, never a Tauri `Err`:
//!   `{ available: false, error: "unavailable", ... }` (render also echoes
//!   the input channels dry, mirroring the rack's bypass behaviour).
//! * Plugin/helper failures surface as `error: "crash" | "timeout" |
//!   "protocol" | "spawn" | "closed" | "plugin"` with a human `message`
//!   (Electron's `HelperFailureKind`); only `"unavailable"` means "bypass".
//!
//! # Known gaps vs Electron (skeleton scope — see also the agent report)
//!
//! * Scan listing stays probe-free: `plughost_scan` only walks the VST3
//!   folders and reads `moduleinfo.json` (never loads a plugin), so it stays
//!   fast. Probing is on demand via `plughost_probe` (one helper describe per
//!   bundle, for a UI probe button). There is now a persistent blocklist
//!   (`app_data/plughost-blocklist.json`, Electron's `{version:1, entries}`
//!   format) and `plughost_scan` filters blocked bundles out of its result
//!   (Electron's scanner instead lists them with `status: "blocked"` — the
//!   Rust scan entry has no status field, so filtering is the port's
//!   equivalent); `plughost_unblock` removes an entry. Still a gap: probe
//!   crash/timeout and render crash/timeout do not *add* blocklist entries
//!   here the way Electron's scanner/host-service do — they are reported to
//!   the caller only (`error` kind), so this file grows only by Electron
//!   migration/migration-style writes or future wiring.
//! * Render concurrency is capped at `MAX_CONCURRENT_RENDERS` (2, as in
//!   Electron's host-service `slot()`) via a semaphore in `PlughostState`.
//! * Render cancellation mirrors Electron's host-service/render.ts: the job
//!   flag (`active_renders` in `PlughostState`, keyed by `jobId`) is checked
//!   after the render-slot wait and between audio blocks; a cancelled
//!   render kills its helper and returns the cancelled outcome
//!   (`available: false, ok: false, kind: "cancelled", error: "cancelled",
//!   message: "cancelled"`, dry channels — Electron's
//!   `{ ok: false, kind: "cancelled", message: "cancelled" }` in this
//!   file's existing result shape). `plughost_cancel` returns whether the
//!   job existed. Electron additionally kills the in-flight helper process
//!   from `cancel()` itself; here the flag is only observed between blocks,
//!   so the currently-running block finishes (or times out) first.
//! * No render progress events or live-insert service.
//! * UI sessions are spawn/write-`ui-open`/kill only: helper stdout (the
//!   `paramChanged`/`uiState`/`uiClosed` events) is not forwarded yet, and
//!   there is no `ui-set`. The Windows vst3host helper ships a UI stub
//!   (`native/vst3host/ui_stub.cpp`), so this is doubly inert on win32 today.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::Manager;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

// ---------------------------------------------------------------------------
// Constants (mirroring Electron's plughost-protocol / render / host-service)
// ---------------------------------------------------------------------------

/// Frame magic, `u32 LE` of ASCII "ORPH" (`FRAME_MAGIC` in plughost-protocol.ts).
const FRAME_MAGIC: u32 = 0x4850_524f;
const FRAME_HEADER_BYTES: usize = 12;
const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_BINARY_BYTES: usize = 256 * 1024 * 1024;
/// Last bytes of helper stderr kept for crash/timeout messages (`STDERR_TAIL_BYTES`).
const STDERR_TAIL_BYTES: usize = 4000;

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const OPEN_TIMEOUT: Duration = Duration::from_secs(25);
const BLOCK_TIMEOUT: Duration = Duration::from_secs(10);
const GET_STATE_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// Offline render block size (`NATIVE_PLUGIN_BLOCK_FRAMES` in core).
const BLOCK_FRAMES: usize = 512;
/// Plugin latency above 5 s is treated as a broken plugin (`sanitizeLatencySamples`).
const MAX_LATENCY_SECONDS: f64 = 5.0;

const MAX_SCAN_DEPTH: usize = 3;
const MAX_BUNDLES: usize = 2000;

/// Concurrent offline renders (`MAX_CONCURRENT_RENDERS` in Electron's
/// host-service): at most this many `plughost_render` helper sessions run
/// at once; further renders wait for a permit.
pub const MAX_CONCURRENT_RENDERS: usize = 2;

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// Long-lived plugin-editor (`ui` mode) helper processes, keyed by session id.
///
/// Electron keeps one `HelperProcess` per UI session in `PlugHostService.ui`;
/// here the map holds the raw `Child` (its piped stdin stays on the `Child`
/// and is written through `child.stdin`). One-shot `serve` helpers are never
/// stored — they are killed before `describe`/`render` return.
pub struct PlughostState {
    pub ui_sessions: Mutex<HashMap<String, Child>>,
    /// Permits for concurrent `plughost_render`s (`MAX_CONCURRENT_RENDERS`).
    /// Acquired (blocking) inside the render's `spawn_blocking` task just
    /// before the helper is spawned, released when the permit guard drops
    /// at the end of the render — Electron host-service's `slot()` queue.
    pub render_semaphore: Arc<tokio::sync::Semaphore>,
}

impl Default for PlughostState {
    fn default() -> Self {
        Self {
            ui_sessions: Mutex::new(HashMap::new()),
            render_semaphore: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_RENDERS)),
        }
    }
}

// ---------------------------------------------------------------------------
// Failure type (Electron's HelperError kinds, minus the class)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct HelperFailure {
    /// One of: "crash" | "timeout" | "protocol" | "spawn" | "closed" | "plugin" | "unavailable".
    kind: &'static str,
    message: String,
}

impl HelperFailure {
    fn new(kind: &'static str, message: String) -> Self {
        Self { kind, message }
    }
}

// ---------------------------------------------------------------------------
// ORPH framing (shared/plughost-protocol.ts)
// ---------------------------------------------------------------------------

fn encode_frame(json: &Value, binary: &[u8]) -> Result<Vec<u8>, HelperFailure> {
    let body = serde_json::to_vec(json)
        .map_err(|e| HelperFailure::new("protocol", format!("helper request is not valid JSON: {e}")))?;
    if body.len() > MAX_JSON_BYTES {
        return Err(HelperFailure::new(
            "protocol",
            format!("json part is {} bytes (limit {MAX_JSON_BYTES})", body.len()),
        ));
    }
    if binary.len() > MAX_BINARY_BYTES {
        return Err(HelperFailure::new(
            "protocol",
            format!("binary part is {} bytes (limit {MAX_BINARY_BYTES})", binary.len()),
        ));
    }
    let mut frame = Vec::with_capacity(FRAME_HEADER_BYTES + body.len() + binary.len());
    frame.extend_from_slice(&FRAME_MAGIC.to_le_bytes());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&(binary.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    frame.extend_from_slice(binary);
    Ok(frame)
}

/// Reads exactly one frame. Runs on the reader thread; any error is pushed
/// over the channel and ends the session (Electron kills on a bad frame).
fn read_frame<R: Read>(reader: &mut R) -> Result<(Value, Vec<u8>), String> {
    let mut header = [0u8; FRAME_HEADER_BYTES];
    reader
        .read_exact(&mut header)
        .map_err(|e| format!("helper pipe closed while reading a frame header: {e}"))?;
    let word = |offset: usize| u32::from_le_bytes([header[offset], header[offset + 1], header[offset + 2], header[offset + 3]]);
    let magic = word(0);
    if magic != FRAME_MAGIC {
        return Err(format!("bad frame magic 0x{magic:x}"));
    }
    let json_len = word(4) as usize;
    let binary_len = word(8) as usize;
    if json_len > MAX_JSON_BYTES || binary_len > MAX_BINARY_BYTES {
        return Err(format!("frame too large ({json_len} + {binary_len} bytes)"));
    }
    let mut json_bytes = vec![0u8; json_len];
    reader
        .read_exact(&mut json_bytes)
        .map_err(|e| format!("helper pipe closed while reading a frame: {e}"))?;
    let mut binary = vec![0u8; binary_len];
    reader
        .read_exact(&mut binary)
        .map_err(|e| format!("helper pipe closed while reading a frame: {e}"))?;
    let json: Value =
        serde_json::from_slice(&json_bytes).map_err(|_| "frame json is not valid".to_string())?;
    if !json.is_object() {
        return Err("frame json is not an object".to_string());
    }
    Ok((json, binary))
}

// ---------------------------------------------------------------------------
// One-shot helper process (Electron's HelperProcess, one request at a time)
// ---------------------------------------------------------------------------

struct OneShotHelper {
    child: Child,
    stdin: std::process::ChildStdin,
    /// Frames decoded by the reader thread, in arrival order.
    rx: mpsc::Receiver<Result<(Value, Vec<u8>), String>>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    next_id: u64,
}

impl OneShotHelper {
    /// Spawns `command mode` with piped stdio and `windowsHide` (CREATE_NO_WINDOW
    /// on Windows), mirroring `spawn(command, [mode], { stdio: pipe, windowsHide: true })`.
    fn spawn(command: &Path, mode: &str) -> Result<Self, HelperFailure> {
        let mut cmd = Command::new(command);
        cmd.arg(mode).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW == windowsHide: true
        let mut child = cmd
            .spawn()
            .map_err(|e| HelperFailure::new("spawn", format!("the plugin helper could not start: {e}")))?;

        let stdin = match child.stdin.take() {
            Some(stdin) => stdin,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(HelperFailure::new("closed", "the plugin helper has no stdin pipe".to_string()));
            }
        };
        let mut stdout = match child.stdout.take() {
            Some(stdout) => stdout,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(HelperFailure::new("closed", "the plugin helper has no stdout pipe".to_string()));
            }
        };

        // Reader thread: decodes frames until EOF/desync, then reports and ends.
        // The channel disconnecting is how a crashed/exited helper is noticed.
        let (tx, rx) = mpsc::channel::<Result<(Value, Vec<u8>), String>>();
        std::thread::spawn(move || loop {
            match read_frame(&mut stdout) {
                Ok(frame) => {
                    if tx.send(Ok(frame)).is_err() {
                        break; // host stopped listening (killed after timeout)
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                    break;
                }
            }
        });

        // Stderr drain thread: keeps only the tail, for crash/timeout detail.
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let tail = Arc::clone(&stderr_tail);
            std::thread::spawn(move || {
                let mut buf = [0u8; 1024];
                loop {
                    match stderr.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut guard = tail.lock().unwrap_or_else(|p| p.into_inner());
                            guard.extend_from_slice(&buf[..n]);
                            if guard.len() > STDERR_TAIL_BYTES {
                                let excess = guard.len() - STDERR_TAIL_BYTES;
                                guard.drain(..excess);
                            }
                        }
                    }
                }
            });
        }

        Ok(Self {
            child,
            stdin,
            rx,
            stderr_tail,
            next_id: 1,
        })
    }

    fn stderr_text(&self) -> String {
        let guard = self.stderr_tail.lock().unwrap_or_else(|p| p.into_inner());
        String::from_utf8_lossy(&guard).trim().to_string()
    }

    /// Sends one framed request and waits, with a deadline, for its reply.
    /// Unsolicited frames (events for other/no requests) are skipped, as in
    /// Electron's `onData`. On timeout the caller kills the child — a hung
    /// plugin cannot be asked nicely.
    fn request(&mut self, message: Value, binary: &[u8], timeout: Duration) -> Result<(Value, Vec<u8>), HelperFailure> {
        let req_id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }
        let mut message = message;
        match message.as_object_mut() {
            Some(obj) => {
                obj.insert("reqId".to_string(), json!(req_id));
            }
            None => return Err(HelperFailure::new("protocol", "helper request is not a JSON object".to_string())),
        }
        let type_name = message
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_string();
        let frame = encode_frame(&message, binary)?;
        self.stdin
            .write_all(&frame)
            .and_then(|()| self.stdin.flush())
            .map_err(|e| HelperFailure::new("closed", format!("could not talk to the plugin helper: {e}")))?;

        let deadline = Instant::now() + timeout;
        loop {
            let remaining = match deadline.checked_duration_since(Instant::now()) {
                Some(remaining) => remaining,
                None => {
                    return Err(HelperFailure::new(
                        "timeout",
                        format!(
                            "the plugin did not answer \"{type_name}\" within {} s",
                            timeout.as_secs()
                        ),
                    ))
                }
            };
            match self.rx.recv_timeout(remaining) {
                Ok(Ok((reply, reply_binary))) => {
                    let reply_req_id = reply.get("reqId").and_then(Value::as_u64);
                    if reply_req_id.is_some() && reply_req_id != Some(req_id) {
                        continue; // an event or a late answer to another request
                    }
                    if reply.get("type").and_then(Value::as_str) == Some("error") {
                        let message = reply
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("the plugin reported an error")
                            .to_string();
                        return Err(HelperFailure::new("plugin", message));
                    }
                    return Ok((reply, reply_binary));
                }
                Ok(Err(e)) => return Err(HelperFailure::new("protocol", e)),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(HelperFailure::new(
                        "timeout",
                        format!(
                            "the plugin did not answer \"{type_name}\" within {} s{}",
                            timeout.as_secs(),
                            {
                                let tail = self.stderr_text();
                                if tail.is_empty() {
                                    String::new()
                                } else {
                                    format!(" [{}]", tail.lines().last().unwrap_or(""))
                                }
                            }
                        ),
                    ))
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let tail = self.stderr_text();
                    return Err(HelperFailure::new(
                        "crash",
                        format!(
                            "the plugin helper exited while answering \"{type_name}\"{}{}",
                            if tail.is_empty() {
                                String::new()
                            } else {
                                format!(": {}", tail.lines().last().unwrap_or(""))
                            },
                            match self.child.try_wait() {
                                Ok(Some(status)) => format!(" ({status})"),
                                _ => String::new(),
                            }
                        ),
                    ));
                }
            }
        }
    }

    /// SIGKILL-equivalent (`Child::kill` = TerminateProcess on Windows) and reap.
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Asks the helper to leave (`close`, 2 s), then makes sure it is gone —
    /// Electron's `HelperProcess.close()`.
    fn close_gracefully(&mut self) {
        let _ = self.request(json!({ "type": "close" }), &[], CLOSE_TIMEOUT);
        self.kill();
    }

    fn hello(&mut self) -> Result<(), HelperFailure> {
        self.request(json!({ "type": "hello" }), &[], HELLO_TIMEOUT).map(|_| ())
    }
}

// ---------------------------------------------------------------------------
// Helper binary resolution (Electron's helper-path.ts: resolveVst3hostPath)
// ---------------------------------------------------------------------------

/// `<platform>-<arch>` folder + binary name, in Electron's naming
/// (`win32-x64/openreel-vst3host.exe` on Windows x64).
fn vst3host_rel_path() -> PathBuf {
    let folder: String = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "win32-x64".to_string(),
        ("windows", "aarch64") => "win32-arm64".to_string(),
        ("macos", "aarch64") => "darwin-arm64".to_string(),
        ("macos", "x86_64") => "darwin-x64".to_string(),
        (os, arch) => {
            let platform = match os {
                "macos" => "darwin",
                other => other,
            };
            let arch = match arch {
                "x86_64" => "x64",
                other => other,
            };
            format!("{platform}-{arch}")
        }
    };
    let binary = if std::env::consts::OS == "windows" {
        "openreel-vst3host.exe"
    } else {
        "openreel-vst3host"
    };
    PathBuf::from(folder).join(binary)
}

fn first_existing(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    candidates.into_iter().find(|p| p.is_file())
}

fn resolve_vst3host_path(app: Option<&tauri::AppHandle>) -> Option<PathBuf> {
    // Development/test override (never honoured in a release build), as in
    // Electron: `OPENREEL_VST3HOST_PATH` pointing at another helper binary.
    // A release Tauri binary stands in for Electron's `isPackaged` here.
    if cfg!(debug_assertions) {
        if let Ok(override_path) = std::env::var("OPENREEL_VST3HOST_PATH") {
            if !override_path.is_empty() {
                let path = PathBuf::from(&override_path);
                return if path.is_file() { Some(path) } else { None };
            }
        }
    }

    let rel = vst3host_rel_path();
    let mut candidates: Vec<PathBuf> = Vec::new();

    // Packaged: Tauri resource dir + `vst3host/<platform>-<arch>/openreel-vst3host[.exe]`
    // (the integrator must list the helper under `bundle.resources` in tauri.conf.json).
    if let Some(app) = app {
        if let Ok(resource_dir) = app.path().resource_dir() {
            candidates.push(resource_dir.join("vst3host").join(&rel));
        }
    }

    // Development fallbacks (Electron: `<main-dir>/../../resources/vst3host/...`,
    // i.e. `apps/desktop/resources/vst3host/...` in this repo):
    // - relative to the working directory: `../../apps/desktop/resources/vst3host/win32-x64/`
    // - relative to this crate (`apps/desktop-tauri/src-tauri`): `../../desktop/resources/...`
    //   and `../../../apps/desktop/resources/...` (repo-root-relative) — both
    //   land on the same `apps/desktop/resources` tree.
    candidates.push(PathBuf::from("../../apps/desktop/resources/vst3host").join(&rel));
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    candidates.push(manifest_dir.join("../../desktop/resources/vst3host").join(&rel));
    candidates.push(manifest_dir.join("../../../apps/desktop/resources/vst3host").join(&rel));

    first_existing(candidates)
}

/// Absolute path of the VST3 helper, or `None` when this build has none for
/// the platform (the frontend renders VST3 bypassed/unsupported, never a crash).
#[tauri::command]
pub fn plughost_helper_path(app: tauri::AppHandle) -> Option<PathBuf> {
    resolve_vst3host_path(Some(&app))
}

// ---------------------------------------------------------------------------
// VST3 folder scan (Electron's scan-paths.ts: vst3SearchPaths + discoverVst3)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlughostScanEntry {
    /// `"vst3:"` + 32-hex class id from `moduleinfo.json`, or a stable path hash.
    pub id: String,
    pub name: String,
    pub vendor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub path: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlughostScanResult {
    pub plugins: Vec<PlughostScanEntry>,
    pub searched_vst3: Vec<String>,
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

/// Standard VST3 folders plus `OPENREEL_VST3_PATH` extras. On Windows these
/// are `%COMMONPROGRAMFILES%\VST3` and `%LOCALAPPDATA%\Programs\Common\VST3`
/// (the latter covered by `LOCALAPPDATA\Programs\Common\VST3` in the task).
fn vst3_search_paths() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    match std::env::consts::OS {
        "windows" => {
            let common = std::env::var("COMMONPROGRAMFILES")
                .ok()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| r"C:\Program Files\Common Files".to_string());
            roots.push(PathBuf::from(common).join("VST3"));
            let local = std::env::var("LOCALAPPDATA")
                .ok()
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    home_dir()
                        .map(|h| h.join("AppData").join("Local"))
                        .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public\AppData\Local"))
                });
            roots.push(local.join("Programs").join("Common").join("VST3"));
        }
        "macos" => {
            roots.push(PathBuf::from("/Library/Audio/Plug-Ins/VST3"));
            if let Some(home) = home_dir() {
                roots.push(home.join("Library/Audio/Plug-Ins/VST3"));
            }
        }
        _ => {
            if let Some(home) = home_dir() {
                roots.push(home.join(".vst3"));
            }
            roots.push(PathBuf::from("/usr/lib/vst3"));
            roots.push(PathBuf::from("/usr/local/lib/vst3"));
        }
    }
    if let Ok(extra) = std::env::var("OPENREEL_VST3_PATH") {
        let separator = if std::env::consts::OS == "windows" { ';' } else { ':' };
        for part in extra.split(separator).map(str::trim).filter(|p| !p.is_empty()) {
            roots.push(PathBuf::from(part));
        }
    }
    roots
}

/// FNV-1a-style 128-bit hex of the bundle path: a stable id for a plugin whose
/// class id could not be read without loading it (port of `fnv128Hex`).
fn fnv128_hex(text: &str) -> String {
    let mut out = String::with_capacity(32);
    for seed in 0..4u32 {
        let mut h: u32 = 0x811c_9dc5 ^ seed.wrapping_mul(0x0100_0193);
        for unit in text.encode_utf16() {
            h = (h ^ u32::from(unit)).wrapping_mul(0x0100_0193);
        }
        out.push_str(&format!("{h:08x}"));
    }
    out
}

fn json_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn is_hex32(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Reads what a VST3 bundle declares about itself WITHOUT loading its code
/// (`moduleinfo.json`, VST 3.7.5+); falls back to the bundle name.
fn read_vst3_bundle(bundle_path: &Path) -> PlughostScanEntry {
    let file_name = bundle_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let base = if file_name.to_lowercase().ends_with(".vst3") && file_name.len() > 5 {
        file_name[..file_name.len() - 5].to_string()
    } else {
        file_name
    };
    let mut name = base;
    let mut vendor = String::new();
    let mut version: Option<String> = None;
    let mut class_id: Option<String> = None;

    let candidates = [
        bundle_path.join("Contents").join("Resources").join("moduleinfo.json"),
        bundle_path.join("moduleinfo.json"),
    ];
    for candidate in &candidates {
        let text = match std::fs::read_to_string(candidate) {
            Ok(text) => text,
            Err(_) => continue,
        };
        let info: Value = match serde_json::from_str(&text) {
            Ok(info) => info,
            Err(_) => continue,
        };
        if let Some(declared) = json_str(&info, "Name") {
            if !declared.is_empty() {
                name = declared.to_string();
            }
        }
        version = json_str(&info, "Version").map(str::to_string);
        if let Some(factory) = info.get("Factory") {
            if let Some(v) = json_str(factory, "Vendor") {
                vendor = v.to_string();
            }
        }
        if let Some(classes) = info.get("Classes").and_then(Value::as_array) {
            for class in classes {
                if json_str(class, "Category") == Some("Audio Module Class") {
                    if let Some(cid) = json_str(class, "CID") {
                        if is_hex32(cid) {
                            class_id = Some(cid.to_uppercase());
                            break;
                        }
                    }
                }
            }
        }
        break; // first readable moduleinfo wins, as in Electron
    }

    let id = match class_id {
        Some(cid) => format!("vst3:{cid}"),
        None => format!("vst3:{}", fnv128_hex(&bundle_path.to_string_lossy()).to_uppercase()),
    };
    PlughostScanEntry {
        id,
        name,
        vendor,
        version,
        path: bundle_path.to_string_lossy().into_owned(),
    }
}

fn walk_vst3(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if found.len() >= MAX_BUNDLES {
        return;
    }
    let read_dir = match std::fs::read_dir(dir) {
        Ok(read_dir) => read_dir,
        Err(_) => return,
    };
    let mut entries: Vec<(String, PathBuf, bool)> = Vec::new();
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        entries.push((name, entry.path(), is_dir));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, full, is_dir) in entries {
        if name.to_lowercase().ends_with(".vst3") {
            found.push(full);
            if found.len() >= MAX_BUNDLES {
                return;
            }
        } else if is_dir && depth < MAX_SCAN_DEPTH {
            walk_vst3(&full, depth + 1, found);
        }
    }
}

/// Finds `*.vst3` bundles (folders, or single files on Windows) under the
/// standard roots. Never loads or executes plugin code.
#[tauri::command]
pub fn plughost_scan() -> PlughostScanResult {
    let roots = vst3_search_paths();
    let mut found: Vec<PathBuf> = Vec::new();
    for root in &roots {
        walk_vst3(root, 0, &mut found);
    }
    let mut plugins: Vec<PlughostScanEntry> = found.iter().map(|p| read_vst3_bundle(p)).collect();
    plugins.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    PlughostScanResult {
        plugins,
        searched_vst3: roots.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
    }
}

/// The id the helper needs for `open`: the explicit plugin id when given,
/// otherwise the scan-derived id for the bundle (class id from
/// `moduleinfo.json`, or the path hash — the helper falls back to the first
/// Fx class when the id matches nothing, see `native/vst3host/main.cpp`).
fn plugin_id_for_path(plugin_path: &str, explicit: Option<&str>) -> String {
    if let Some(id) = explicit {
        if !id.is_empty() {
            return id.to_string();
        }
    }
    read_vst3_bundle(Path::new(plugin_path)).id
}

// ---------------------------------------------------------------------------
// Describe (Electron's PlugHostService.describe)
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlughostDescribeResult {
    /// True only when the helper answered and the fields below are real.
    pub available: bool,
    /// `None` on success; otherwise the failure kind ("unavailable" = no
    /// helper binary in this build — bypass, like Electron).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub plugin_path: String,
    pub plugin_id: String,
    pub latency_samples: u64,
    pub tail_seconds: f64,
    /// Raw helper parameter objects (`NativePluginParameter[]` shape).
    pub parameters: Vec<Value>,
    pub state: Option<String>,
}

struct Described {
    latency_samples: u64,
    tail_seconds: f64,
    parameters: Vec<Value>,
    state: Option<String>,
}

fn number_field(value: &Value, key: &str) -> f64 {
    value.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn sanitize_latency(raw: f64, sample_rate: u32) -> u64 {
    if !raw.is_finite() {
        return 0;
    }
    let max = (MAX_LATENCY_SECONDS * f64::from(sample_rate)).floor();
    raw.round().clamp(0.0, max) as u64
}

fn describe_failure(
    plugin_path: &str,
    plugin_id: &str,
    kind: &str,
    message: String,
) -> PlughostDescribeResult {
    PlughostDescribeResult {
        available: false,
        error: Some(kind.to_string()),
        message: Some(message),
        plugin_path: plugin_path.to_string(),
        plugin_id: plugin_id.to_string(),
        latency_samples: 0,
        tail_seconds: 0.0,
        parameters: Vec::new(),
        state: None,
    }
}

/// Opens the plugin once to read its parameters, latency and state, then
/// kills the helper (Electron `describe`). The child is always killed.
#[tauri::command]
pub fn plughost_describe(
    app: tauri::AppHandle,
    plugin_path: String,
    plugin_id: Option<String>,
    plugin_state: Option<String>,
) -> PlughostDescribeResult {
    describe_impl(&app, &plugin_path, plugin_id.as_deref(), plugin_state.as_deref())
}

/// Shared describe body behind `plughost_describe` (sync command, unchanged
/// signature) and `plughost_probe` (async command running this on the
/// blocking pool, since a describe can block for the open timeout).
fn describe_impl(
    app: &tauri::AppHandle,
    plugin_path: &str,
    plugin_id: Option<&str>,
    plugin_state: Option<&str>,
) -> PlughostDescribeResult {
    let resolved_id = plugin_id_for_path(plugin_path, plugin_id);

    let helper_path = match resolve_vst3host_path(Some(app)) {
        Some(path) => path,
        None => {
            return describe_failure(
                plugin_path,
                &resolved_id,
                "unavailable",
                "no plugin helper is available in this build".to_string(),
            )
        }
    };
    let mut helper = match OneShotHelper::spawn(&helper_path, "serve") {
        Ok(helper) => helper,
        Err(f) => return describe_failure(plugin_path, &resolved_id, f.kind, f.message),
    };

    let result = (|| -> Result<Described, HelperFailure> {
        helper.hello()?;
        let mut open = json!({
            "type": "open",
            "id": resolved_id,
            "path": plugin_path,
            "sampleRate": 48000,
            "channels": 2,
            "maxBlock": 512,
        });
        if let Some(state) = plugin_state {
            if !state.is_empty() {
                if let Some(obj) = open.as_object_mut() {
                    obj.insert("state".to_string(), json!(state));
                }
            }
        }
        let (opened, _) = helper.request(open, &[], OPEN_TIMEOUT)?;
        let (state_reply, _) = helper.request(json!({ "type": "getState" }), &[], GET_STATE_TIMEOUT)?;
        Ok(Described {
            latency_samples: sanitize_latency(number_field(&opened, "latencySamples"), 48000),
            tail_seconds: number_field(&opened, "tailSeconds"),
            parameters: opened
                .get("parameters")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            state: state_reply.get("state").and_then(Value::as_str).map(str::to_string),
        })
    })();
    helper.kill();

    match result {
        Ok(described) => PlughostDescribeResult {
            available: true,
            error: None,
            message: None,
            plugin_path: plugin_path.to_string(),
            plugin_id: resolved_id,
            latency_samples: described.latency_samples,
            tail_seconds: described.tail_seconds,
            parameters: described.parameters,
            state: described.state,
        },
        Err(f) => describe_failure(plugin_path, &resolved_id, f.kind, f.message),
    }
}

// ---------------------------------------------------------------------------
// Probe (Electron scanner.ts `probePlugin`, via the shared describe impl)
// ---------------------------------------------------------------------------

/// Bundle facts a successful probe reports: the helper's describe fields,
/// plus name/vendor/version read from `moduleinfo.json` without loading the
/// plugin (see `read_vst3_bundle`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlughostProbeInfo {
    pub plugin_path: String,
    pub plugin_id: String,
    pub name: String,
    pub vendor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub latency_samples: u64,
    pub tail_seconds: f64,
    /// Raw helper parameter objects (`NativePluginParameter[]` shape).
    pub parameters: Vec<Value>,
    pub parameter_count: usize,
    pub state: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlughostProbeResult {
    /// True only when the helper answered a describe for this bundle.
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub info: Option<PlughostProbeInfo>,
    /// Failure kind on `ok: false` ("crash" | "timeout" | "unavailable" |
    /// "protocol" | "spawn" | "closed" | "plugin" | "invalid"). As in
    /// scanner.ts, "crash"/"timeout" are the blocklist-worthy kinds; this
    /// command reports them but does not persist a blocklist.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Probes one plugin bundle for a UI probe button: opens it once in a
/// one-shot helper via the shared describe impl (hello + open + getState,
/// helper always killed), so a plugin that crashes or hangs costs one
/// helper process and reports `{ ok: false, error: "crash" | "timeout" }`
/// instead of taking the host down. `plughost_scan` does not call this —
/// listing stays fast and probe-free; probing is explicitly on demand.
///
/// Note this reuses describe (no audio is rendered), unlike Electron's
/// native `probe` helper message which also feeds noise blocks through the
/// plugin and reports NaN/runaway output.
#[tauri::command]
pub async fn plughost_probe(
    app: tauri::AppHandle,
    plugin_path: String,
) -> PlughostProbeResult {
    if plugin_path.trim().is_empty() {
        return PlughostProbeResult {
            ok: false,
            info: None,
            error: Some("invalid".to_string()),
            message: Some("probe needs a pluginPath".to_string()),
        };
    }
    // Blocking helper I/O (up to the open/getState timeouts) on the blocking
    // pool, not the async runtime workers.
    let probe_task =
        tauri::async_runtime::spawn_blocking(move || describe_impl(&app, &plugin_path, None, None));
    let described = match probe_task.await {
        Ok(result) => result,
        Err(e) => {
            return PlughostProbeResult {
                ok: false,
                info: None,
                error: Some("failed".to_string()),
                message: Some(format!("probe task failed: {e}")),
            }
        }
    };
    if !described.available {
        return PlughostProbeResult {
            ok: false,
            info: None,
            error: described.error,
            message: described.message,
        };
    }
    let bundle = read_vst3_bundle(Path::new(&described.plugin_path));
    let parameter_count = described.parameters.len();
    PlughostProbeResult {
        ok: true,
        info: Some(PlughostProbeInfo {
            plugin_path: described.plugin_path,
            plugin_id: described.plugin_id,
            name: bundle.name,
            vendor: bundle.vendor,
            version: bundle.version,
            latency_samples: described.latency_samples,
            tail_seconds: described.tail_seconds,
            parameters: described.parameters,
            parameter_count,
            state: described.state,
        }),
        error: None,
        message: None,
    }
}

// ---------------------------------------------------------------------------
// Render (Electron's renderThroughHelper block loop, ported 1:1)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlughostRenderRequest {
    /// `"vst3:<32 hex>"` — may be empty when `pluginPath` is given (the id is
    /// then derived from the bundle, as in `plughost_describe`).
    pub plugin_id: String,
    pub plugin_path: Option<String>,
    /// Opaque plugin state chunk (base64), restored before `values` apply.
    pub state: Option<String>,
    pub values: HashMap<String, f64>,
    /// Block-rate automation lanes: key -> [[seconds, value], ...].
    pub automation: HashMap<String, Vec<[f64; 2]>>,
    /// Planar input channels, channel 0 first.
    pub channels: Vec<Vec<f32>>,
    pub sample_rate: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlughostRenderResult {
    /// True only when the audio was actually processed by the plugin.
    pub available: bool,
    /// `None` on success; `"unavailable"` = no helper binary (bypass), any
    /// other kind (crash/timeout/protocol/plugin) = fail loudly, mirroring
    /// Electron's `RenderOutcome` unavailable/failed split.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Processed (latency-compensated) channels on success; the dry input
    /// channels, unchanged, on any `available: false` outcome.
    pub channels: Vec<Vec<f32>>,
    pub latency_samples: u64,
}

fn render_failure(kind: &str, message: String, dry_channels: Vec<Vec<f32>>) -> PlughostRenderResult {
    PlughostRenderResult {
        available: false,
        error: Some(kind.to_string()),
        message: Some(message),
        channels: dry_channels,
        latency_samples: 0,
    }
}

/// Lane value at `time` (seconds): linear between breakpoints, held outside
/// (port of `evaluateLane` in core's native-plugin-render.ts).
fn evaluate_lane(lane: &[[f64; 2]], time: f64) -> Option<f64> {
    if lane.is_empty() {
        return None;
    }
    let first = lane.first()?;
    if time <= first[0] {
        return Some(first[1]);
    }
    let last = lane.last()?;
    if time >= last[0] {
        return Some(last[1]);
    }
    // lo = last breakpoint at or before `time`; hi = lo + 1 (exists: time < last).
    let hi = lane.partition_point(|point| point[0] <= time);
    let (a, b) = (lane.get(hi.checked_sub(1)?)?, lane.get(hi)?);
    let span = b[0] - a[0];
    if span <= 0.0 {
        return Some(a[1]);
    }
    Some(a[1] + (b[1] - a[1]) * ((time - a[0]) / span))
}

fn block_parameter_values(
    base: &HashMap<String, f64>,
    lanes: &HashMap<String, Vec<[f64; 2]>>,
    start_frame: usize,
    sample_rate: u32,
) -> HashMap<String, f64> {
    let mut out = base.clone();
    let time = if sample_rate == 0 {
        0.0
    } else {
        start_frame as f64 / f64::from(sample_rate)
    };
    for (key, lane) in lanes {
        if let Some(value) = evaluate_lane(lane, time) {
            out.insert(key.clone(), value);
        }
    }
    out
}

fn changed_parameter_values(
    next: &HashMap<String, f64>,
    previous: &mut HashMap<String, f64>,
) -> HashMap<String, f64> {
    let mut changed = HashMap::new();
    for (key, value) in next {
        if previous.get(key) != Some(value) {
            changed.insert(key.clone(), *value);
            previous.insert(key.clone(), *value);
        }
    }
    changed
}

/// Planar float32 LE bytes of one block: channel 0's frames, then channel 1's….
/// Frames past the input end are silence (the latency flush).
fn pack_block(channels: &[Vec<f32>], start: usize, frames: usize) -> Vec<u8> {
    let mut out = vec![0u8; channels.len() * frames * 4];
    for (c, channel) in channels.iter().enumerate() {
        let end = channel.len().min(start + frames);
        if end > start {
            for (i, sample) in channel[start..end].iter().enumerate() {
                let byte_offset = (c * frames + i) * 4;
                if let Some(slot) = out.get_mut(byte_offset..byte_offset + 4) {
                    slot.copy_from_slice(&sample.to_le_bytes());
                }
            }
        }
    }
    out
}

fn open_plugin_session(
    helper_path: &Path,
    plugin_id: &str,
    plugin_path: Option<&str>,
    state: Option<&str>,
    values: &HashMap<String, f64>,
    sample_rate: u32,
    channel_count: usize,
) -> Result<(OneShotHelper, u64), HelperFailure> {
    let mut helper = OneShotHelper::spawn(helper_path, "serve")?;
    let result = (|| -> Result<u64, HelperFailure> {
        helper.hello()?;
        let mut open = json!({
            "type": "open",
            "id": plugin_id,
            "sampleRate": sample_rate,
            "channels": channel_count,
            "maxBlock": BLOCK_FRAMES,
        });
        if let Some(obj) = open.as_object_mut() {
            if let Some(path) = plugin_path {
                if !path.is_empty() {
                    obj.insert("path".to_string(), json!(path));
                }
            }
            if let Some(state) = state {
                if !state.is_empty() {
                    obj.insert("state".to_string(), json!(state));
                }
            }
            obj.insert("params".to_string(), json!(values));
        }
        let (opened, _) = helper.request(open, &[], OPEN_TIMEOUT)?;
        Ok(sanitize_latency(number_field(&opened, "latencySamples"), sample_rate))
    })();
    match result {
        Ok(latency) => Ok((helper, latency)),
        Err(f) => {
            helper.kill();
            Err(f)
        }
    }
}

fn is_channel_refusal(failure: &HelperFailure) -> bool {
    if failure.kind != "plugin" {
        return false;
    }
    let message = failure.message.to_lowercase();
    message.contains("does not accept") || message.contains("channel")
}

/// The block loop: feeds `frames + latency` frames (last `latency` are the
/// silence flush), drops the leading `latency` output frames, and folds a
/// dual-mono retry back to one channel — `renderThroughHelper` in render.ts.
fn run_block_loop(
    helper: &mut OneShotHelper,
    request: &PlughostRenderRequest,
    source: &[Vec<f32>],
    input_frames: usize,
    latency_samples: u64,
    mono_to_stereo: bool,
) -> Result<Vec<Vec<f32>>, HelperFailure> {
    let channel_count = source.len();
    let latency = latency_samples as usize;
    let total_frames = input_frames + latency;
    let mut raw: Vec<Vec<f32>> = vec![vec![0.0; total_frames]; channel_count];
    let mut held: HashMap<String, f64> = HashMap::new();

    let mut start = 0usize;
    while start < total_frames {
        let count = BLOCK_FRAMES.min(total_frames - start);
        let values = block_parameter_values(&request.values, &request.automation, start, request.sample_rate);
        let changed = changed_parameter_values(&values, &mut held);
        let binary = pack_block(source, start, count);
        let (_, reply_binary) = helper.request(
            json!({ "type": "block", "frames": count, "params": changed }),
            &binary,
            BLOCK_TIMEOUT,
        )?;
        if reply_binary.len() != channel_count * count * 4 {
            return Err(HelperFailure::new(
                "plugin",
                format!(
                    "the plugin returned {} samples for a {channel_count} x {count} block",
                    reply_binary.len() / 4
                ),
            ));
        }
        let mut samples: Vec<f32> = Vec::with_capacity(channel_count * count);
        for chunk in reply_binary.chunks_exact(4) {
            let sample = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            if !sample.is_finite() {
                return Err(HelperFailure::new(
                    "plugin",
                    "the plugin produced NaN or infinite samples".to_string(),
                ));
            }
            samples.push(sample);
        }
        for c in 0..channel_count {
            if let (Some(dst), Some(src)) = (
                raw.get_mut(c),
                samples.get(c * count..(c + 1) * count),
            ) {
                // `start + count <= total_frames`, so this range is in bounds.
                if start + src.len() <= dst.len() {
                    dst[start..start + src.len()].copy_from_slice(src);
                }
            }
        }
        start += count;
    }

    let mut aligned: Vec<Vec<f32>> = raw
        .iter()
        .map(|channel| channel.iter().skip(latency).take(input_frames).copied().collect())
        .collect();
    if mono_to_stereo {
        if aligned.len() == 2 {
            let right = aligned.remove(1);
            if let Some(left) = aligned.first_mut() {
                for (i, value) in left.iter_mut().enumerate() {
                    if let Some(other) = right.get(i) {
                        *value = (*value + other) * 0.5;
                    }
                }
            }
        }
    }
    Ok(aligned)
}

/// Renders a clip's channels through a plugin in a one-shot helper process.
/// Never throws/panics: outcomes are structured (see `PlughostRenderResult`).
/// The blocking render body runs on the blocking pool (`spawn_blocking`);
/// at most `MAX_CONCURRENT_RENDERS` renders hold a semaphore permit (from
/// `PlughostState`) and spawn a helper at once — the rest wait inside the
/// blocking task. The invoke contract (`{ request }` in, result out) is
/// unchanged; `sessions` is Tauri-injected state, not a frontend argument.
#[tauri::command]
pub async fn plughost_render(
    app: tauri::AppHandle,
    sessions: tauri::State<'_, PlughostState>,
    request: PlughostRenderRequest,
) -> PlughostRenderResult {
    let semaphore = Arc::clone(&sessions.render_semaphore);
    let dry_channels = request.channels.clone();
    let render_task =
        tauri::async_runtime::spawn_blocking(move || render_impl(&app, request, &semaphore));
    match render_task.await {
        Ok(result) => result,
        Err(e) => render_failure("failed", format!("render task failed: {e}"), dry_channels),
    }
}

/// Blocking render body (see `plughost_render`). Acquires a render permit
/// just before the first helper spawn; the guard is held for the whole
/// open + block loop and dropped (releasing the permit) on return.
fn render_impl(
    app: &tauri::AppHandle,
    request: PlughostRenderRequest,
    render_semaphore: &tokio::sync::Semaphore,
) -> PlughostRenderResult {
    let dry_channels = request.channels.clone();

    let helper_path = match resolve_vst3host_path(Some(app)) {
        Some(path) => path,
        None => {
            return render_failure(
                "unavailable",
                "no plugin helper is available in this build".to_string(),
                dry_channels,
            )
        }
    };
    if request.sample_rate == 0 {
        return render_failure("failed", "sampleRate must be greater than 0".to_string(), dry_channels);
    }
    let input_frames = dry_channels.first().map(Vec::len).unwrap_or(0);
    if dry_channels.is_empty() || input_frames == 0 {
        // Electron returns the (empty) input unchanged without opening a plugin.
        return PlughostRenderResult {
            available: true,
            error: None,
            message: None,
            channels: dry_channels,
            latency_samples: 0,
        };
    }
    if dry_channels.len() > 16 {
        return render_failure(
            "failed",
            format!("{} channels is more than the supported maximum of 16", dry_channels.len()),
            dry_channels,
        );
    }

    let plugin_id = if !request.plugin_id.is_empty() {
        request.plugin_id.clone()
    } else if let Some(path) = request.plugin_path.as_deref() {
        if path.is_empty() {
            return render_failure("plugin", "render needs a pluginId or a pluginPath".to_string(), dry_channels);
        }
        plugin_id_for_path(path, None)
    } else {
        return render_failure("plugin", "render needs a pluginId or a pluginPath".to_string(), dry_channels);
    };

    // Cap concurrent helper renders at MAX_CONCURRENT_RENDERS (Electron
    // host-service `slot()`): wait for a permit before spawning the helper,
    // hold it until this render returns. The cheap early-outs above (no
    // helper, bad sample rate, empty or >16-channel input, missing
    // plugin id/path) never take a slot. `acquire_blocking` is safe here:
    // this body only runs on the blocking pool via `spawn_blocking`.
    let _permit = match render_semaphore.acquire_blocking() {
        Ok(permit) => permit,
        Err(_) => {
            return render_failure(
                "failed",
                "render concurrency semaphore is closed".to_string(),
                dry_channels,
            )
        }
    };

    // Open (with Electron's mono -> dual-mono retry on a channel refusal).
    let mut mono_to_stereo = false;
    let (mut helper, latency_samples, source): (OneShotHelper, u64, Vec<Vec<f32>>) =
        match open_plugin_session(
            &helper_path,
            &plugin_id,
            request.plugin_path.as_deref(),
            request.state.as_deref(),
            &request.values,
            request.sample_rate,
            dry_channels.len(),
        ) {
            Ok((helper, latency)) => (helper, latency, dry_channels.clone()),
            Err(f) if dry_channels.len() == 1 && is_channel_refusal(&f) => {
                mono_to_stereo = true;
                let mono = dry_channels.first().cloned().unwrap_or_default();
                let dual = vec![mono.clone(), mono];
                match open_plugin_session(
                    &helper_path,
                    &plugin_id,
                    request.plugin_path.as_deref(),
                    request.state.as_deref(),
                    &request.values,
                    request.sample_rate,
                    2,
                ) {
                    Ok((helper, latency)) => (helper, latency, dual),
                    Err(f) => return render_failure(f.kind, f.message, dry_channels),
                }
            }
            Err(f) => return render_failure(f.kind, f.message, dry_channels),
        };

    match run_block_loop(&mut helper, &request, &source, input_frames, latency_samples, mono_to_stereo) {
        Ok(channels) => {
            helper.close_gracefully();
            PlughostRenderResult {
                available: true,
                error: None,
                message: None,
                channels,
                latency_samples,
            }
        }
        Err(f) => {
            helper.kill();
            render_failure(f.kind, f.message, dry_channels)
        }
    }
}

// ---------------------------------------------------------------------------
// UI sessions (Electron's PlugHostService.openUi / closeUi, minimal)
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlughostUiSpawnResult {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub plugin_path: String,
}

fn ui_failure(
    kind: &str,
    message: String,
    session_id: Option<String>,
    plugin_path: &str,
) -> PlughostUiSpawnResult {
    PlughostUiSpawnResult {
        available: false,
        error: Some(kind.to_string()),
        message: Some(message),
        session_id,
        pid: None,
        plugin_path: plugin_path.to_string(),
    }
}

/// Spawns a long-lived `ui` mode helper for one plugin editor window and
/// writes its `ui-open` request. The child stays in `PlughostState` until
/// `plughost_ui_kill`. A missing helper is a structured bypass, not an error.
///
/// Gap: the helper's stdout events (`paramChanged`/`uiState`/`uiClosed`) are
/// sent to `Stdio::null()` in this skeleton instead of being forwarded to the
/// frontend/engine as Electron's `plughostUiEvent` broadcasts — so opening
/// works, but parameter edits in the window are not observed yet.
#[tauri::command]
pub fn plughost_ui_spawn(
    app: tauri::AppHandle,
    sessions: tauri::State<'_, PlughostState>,
    session_id: String,
    plugin_path: String,
    plugin_id: Option<String>,
    title: Option<String>,
    plugin_state: Option<String>,
    values: Option<HashMap<String, f64>>,
) -> PlughostUiSpawnResult {
    let requested_id = session_id.trim().to_string();
    let requested = if requested_id.is_empty() { None } else { Some(requested_id) };

    let helper_path = match resolve_vst3host_path(Some(&app)) {
        Some(path) => path,
        None => {
            return ui_failure(
                "unavailable",
                "no plugin helper is available in this build".to_string(),
                requested,
                &plugin_path,
            )
        }
    };

    if let Some(id) = requested.as_deref() {
        let map = sessions.ui_sessions.lock().unwrap_or_else(|p| p.into_inner());
        if map.contains_key(id) {
            return ui_failure(
                "failed",
                format!("a plugin UI session \"{id}\" is already open"),
                requested.clone(),
                &plugin_path,
            );
        }
    }

    let mut cmd = Command::new(&helper_path);
    cmd.arg("ui").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            return ui_failure(
                "spawn",
                format!("the plugin helper could not start: {e}"),
                requested,
                &plugin_path,
            )
        }
    };
    let pid = child.id();
    let id = requested.unwrap_or_else(|| format!("ui-{pid}"));

    // Insert first, then write through the stored Child's stdin (the helper
    // reads requests on stdin for the whole session).
    {
        let mut map = sessions.ui_sessions.lock().unwrap_or_else(|p| p.into_inner());
        if map.contains_key(&id) {
            let _ = child.kill();
            let _ = child.wait();
            return ui_failure(
                "failed",
                format!("a plugin UI session \"{id}\" is already open"),
                Some(id),
                &plugin_path,
            );
        }
        map.insert(id.clone(), child);
    }

    let resolved_id = plugin_id_for_path(&plugin_path, plugin_id.as_deref());
    let mut open = json!({
        "type": "ui-open",
        "id": resolved_id,
        "path": plugin_path,
    });
    if let Some(obj) = open.as_object_mut() {
        if let Some(title) = title.as_deref() {
            if !title.is_empty() {
                obj.insert("title".to_string(), json!(title));
            }
        }
        if let Some(state) = plugin_state.as_deref() {
            if !state.is_empty() {
                obj.insert("state".to_string(), json!(state));
            }
        }
        if let Some(values) = values.as_ref() {
            obj.insert("params".to_string(), json!(values));
        }
    }

    let write_result = (|| -> Result<(), HelperFailure> {
        let frame = encode_frame(&open, &[])?;
        let mut map = sessions.ui_sessions.lock().unwrap_or_else(|p| p.into_inner());
        let child = map
            .get_mut(&id)
            .ok_or_else(|| HelperFailure::new("closed", "the plugin UI session vanished".to_string()))?;
        let stdin = child
            .stdin
            .as_mut()
            .ok_or_else(|| HelperFailure::new("closed", "the plugin helper has no stdin pipe".to_string()))?;
        stdin
            .write_all(&frame)
            .and_then(|()| stdin.flush())
            .map_err(|e| HelperFailure::new("closed", format!("could not talk to the plugin helper: {e}")))
    })();

    if let Err(f) = write_result {
        let mut map = sessions.ui_sessions.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(mut child) = map.remove(&id) {
            let _ = child.kill();
            let _ = child.wait();
        }
        return ui_failure(f.kind, f.message, Some(id), &plugin_path);
    }

    PlughostUiSpawnResult {
        available: true,
        error: None,
        message: None,
        session_id: Some(id),
        pid: Some(pid),
        plugin_path,
    }
}

/// Closes a UI session: writes `ui-close` (best effort), then kills and
/// reaps the helper. Returns false when no such session exists
/// (Electron `closeUi`).
#[tauri::command]
pub fn plughost_ui_kill(sessions: tauri::State<'_, PlughostState>, session_id: String) -> bool {
    let mut child = {
        let mut map = sessions.ui_sessions.lock().unwrap_or_else(|p| p.into_inner());
        map.remove(&session_id)
    };
    let child = match child.as_mut() {
        Some(child) => child,
        None => return false,
    };
    if let Some(stdin) = child.stdin.as_mut() {
        if let Ok(frame) = encode_frame(&json!({ "type": "ui-close" }), &[]) {
            let _ = stdin.write_all(&frame);
            let _ = stdin.flush();
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    true
}
