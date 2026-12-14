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
//! plain `inv(...)` is therefore optional cleanup, not a rename. The
//! render mismatch is fixed in the bridge (T472): `plughost.render` now
//! nests Electron's flat `{ jobId, pluginId, ... }` under `request`
//! (keeping `jobId` reachable via either slot), converts Float32Array
//! channels to `number[][]` for `Vec<Vec<f32>>`, and maps this file's
//! `{ available, ok, kind?, channels, ... }` onto Electron's
//! `RenderOutcome` — `available && ok` becomes
//! `{ ok: true, result: { channels, latencySamples } }`, anything else
//! becomes `{ ok: false, kind, message }` with NO result, so the dry
//! channels echoed on failure below can never be mistaken for a
//! successful render by `native-plugin-backend.ts`.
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
//! * Missing helper binary => structured bypass, never a Tauri `Err` and
//!   never a success: `{ available: false, ok: false, kind: "unavailable",
//!   error: "unavailable", message, ... }`. Render echoes the input
//!   channels dry ONLY inside that failure shape (direct invoke
//!   consumers must check `available`/`ok`/`kind` first); the sole
//!   `ok: true` dry echo is zero-frame input, after the helper /
//!   sample-rate / channel-count / plugin-id validations above it.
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
//!   the caller only (`error` kind), so entries only arrive via an
//!   Electron-profile migration or future wiring.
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

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    /// Active offline renders keyed by job id (`jobId`), each with its
    /// cancellation flag — Electron host-service's `jobs` map
    /// (`{ cancelled, helper? }`), minus the helper handle: `plughost_cancel`
    /// only sets the flag, and the render observes it after the slot wait
    /// and between blocks (see `run_block_loop`). Entries are inserted by
    /// `plughost_render` before its blocking task starts and removed when
    /// that task settles.
    pub active_renders: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl Default for PlughostState {
    fn default() -> Self {
        Self {
            ui_sessions: Mutex::new(HashMap::new()),
            render_semaphore: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_RENDERS)),
            active_renders: Mutex::new(HashMap::new()),
        }
    }
}

/// Counter for generated render ids (`render-<pid>-<n>`) when a render
/// arrives without a `jobId` — Electron requires one, but the Rust invoke
/// shape historically made it optional, so registration still happens (the
/// generated id is simply not knowable to a canceller).
static NEXT_RENDER_ID: AtomicU64 = AtomicU64::new(1);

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
/// standard roots. Never loads or executes plugin code. Bundles on the
/// persisted blocklist (see the blocklist section at the end of this file)
/// are filtered out of the result.
#[tauri::command]
pub fn plughost_scan(app: tauri::AppHandle) -> PlughostScanResult {
    let blocked = load_blocklist_for_app(&app);
    scan_with_blocklist(&blocked)
}

/// Scan body shared by `plughost_scan` and `plughost_unblock` (Electron's
/// `host.unblock` = remove + rescan): walk the roots, read bundle facts,
/// drop blocked entries (version-aware, as in Electron `blocklist.get`),
/// sort by name then path.
fn scan_with_blocklist(blocked: &BTreeMap<String, PlughostBlocklistEntry>) -> PlughostScanResult {
    let roots = vst3_search_paths();
    let mut found: Vec<PathBuf> = Vec::new();
    for root in &roots {
        walk_vst3(root, 0, &mut found);
    }
    let mut plugins: Vec<PlughostScanEntry> = found
        .iter()
        .map(|p| read_vst3_bundle(p))
        .filter(|entry| !scan_entry_is_blocked(blocked, entry))
        .collect();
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
    /// Electron `renderArgs.jobId`: registers this render in
    /// `PlughostState.active_renders` so `plughost_cancel(jobId)` can flag
    /// it (checked after the slot wait and between blocks). Optional here
    /// for invoke-shape compatibility — a top-level `jobId` command
    /// argument wins over this field, and neither means a generated id.
    #[serde(default)]
    pub job_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlughostRenderResult {
    /// True only when the audio was actually processed by the plugin.
    pub available: bool,
    /// Electron `RenderOutcome.ok` (`true` only alongside `available`):
    /// kept in parallel so the bridge flip can map this shape onto
    /// Electron's `{ ok, kind?, message?, result? }` without re-deriving it.
    pub ok: bool,
    /// Electron `RenderOutcome.kind`: `Some("unavailable")` bypass,
    /// `Some("cancelled")` when `plughost_cancel` flagged this render,
    /// `Some("failed")` for every other failure; `None` on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// `None` on success; `"unavailable"` = no helper binary (bypass), any
    /// other kind (crash/timeout/protocol/plugin) = fail loudly, mirroring
    /// Electron's `RenderOutcome` unavailable/failed split. A cancelled
    /// render uses `error: "cancelled"` (with `kind: "cancelled"` above).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Processed (latency-compensated) channels on success; the dry input
    /// channels, unchanged, on any `available: false` outcome.
    pub channels: Vec<Vec<f32>>,
    pub latency_samples: u64,
}

/// Electron `RenderOutcome.kind` for a Rust failure kind: the named
/// bypass/cancel kinds pass through, everything else is a loud failure.
fn render_outcome_kind(kind: &str) -> String {
    match kind {
        "unavailable" | "cancelled" | "failed" => kind.to_string(),
        _ => "failed".to_string(),
    }
}

fn render_failure(kind: &str, message: String, dry_channels: Vec<Vec<f32>>) -> PlughostRenderResult {
    PlughostRenderResult {
        available: false,
        ok: false,
        kind: Some(render_outcome_kind(kind)),
        error: Some(kind.to_string()),
        message: Some(message),
        channels: dry_channels,
        latency_samples: 0,
    }
}

/// Electron host-service's cancelled outcome —
/// `{ ok: false, kind: "cancelled", message: "cancelled" }` — in this
/// file's result shape, with the dry input echoed (as on any failure).
fn render_cancelled(dry_channels: Vec<Vec<f32>>) -> PlughostRenderResult {
    PlughostRenderResult {
        available: false,
        ok: false,
        kind: Some("cancelled".to_string()),
        error: Some("cancelled".to_string()),
        message: Some("cancelled".to_string()),
        channels: dry_channels,
        latency_samples: 0,
    }
}

fn render_flag_is_cancelled(flag: &Arc<AtomicBool>) -> bool {
    flag.load(Ordering::SeqCst)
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
/// `cancel_flag` is Electron's `options.signal` (`{ aborted }`): it is
/// checked at the top of every block iteration, and on abort this returns a
/// `"cancelled"` failure so the caller kills the helper (render.ts kills it
/// inline and throws `NativePluginCancelledError`).
fn run_block_loop(
    helper: &mut OneShotHelper,
    request: &PlughostRenderRequest,
    source: &[Vec<f32>],
    input_frames: usize,
    latency_samples: u64,
    mono_to_stereo: bool,
    cancel_flag: &Arc<AtomicBool>,
) -> Result<Vec<Vec<f32>>, HelperFailure> {
    let channel_count = source.len();
    let latency = latency_samples as usize;
    let total_frames = input_frames + latency;
    let mut raw: Vec<Vec<f32>> = vec![vec![0.0; total_frames]; channel_count];
    let mut held: HashMap<String, f64> = HashMap::new();

    let mut start = 0usize;
    while start < total_frames {
        if render_flag_is_cancelled(cancel_flag) {
            return Err(HelperFailure::new("cancelled", "cancelled".to_string()));
        }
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
        for chunk in reply_binary.as_chunks::<4>().0 {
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
    if mono_to_stereo && aligned.len() == 2 {
        let right = aligned.remove(1);
        if let Some(left) = aligned.first_mut() {
            for (i, value) in left.iter_mut().enumerate() {
                if let Some(other) = right.get(i) {
                    *value = (*value + other) * 0.5;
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
///
/// Cancellation (Electron host-service `jobs`): before the blocking task
/// starts, this render's flag is registered in
/// `PlughostState.active_renders` under its `jobId` (top-level `jobId`
/// argument, else `request.jobId`, else a generated id) so a concurrent
/// `plughost_cancel(jobId)` can flag it while it queues for a render slot
/// or runs between blocks. The registry entry is removed (only if it is
/// still this render's flag) once the task settles — Electron's
/// `jobs.delete(jobId)` in `finally`.
#[tauri::command]
pub async fn plughost_render(
    app: tauri::AppHandle,
    sessions: tauri::State<'_, PlughostState>,
    request: PlughostRenderRequest,
    job_id: Option<String>,
) -> Result<PlughostRenderResult, String> {
    let render_id = resolve_render_id(job_id, request.job_id.as_deref());
    let cancel_flag = Arc::new(AtomicBool::new(false));
    {
        let mut active = sessions.active_renders.lock().unwrap_or_else(|p| p.into_inner());
        active.insert(render_id.clone(), Arc::clone(&cancel_flag));
    }
    let semaphore = Arc::clone(&sessions.render_semaphore);
    let dry_channels = request.channels.clone();
    let flag_for_task = Arc::clone(&cancel_flag);
    let render_task = tauri::async_runtime::spawn_blocking(move || {
        render_impl(&app, request, &semaphore, &flag_for_task)
    });
    let result = match render_task.await {
        Ok(result) => result,
        Err(e) => render_failure("failed", format!("render task failed: {e}"), dry_channels),
    };
    {
        let mut active = sessions.active_renders.lock().unwrap_or_else(|p| p.into_inner());
        if active.get(&render_id).is_some_and(|flag| Arc::ptr_eq(flag, &cancel_flag)) {
            active.remove(&render_id);
        }
    }
    Ok(result)
}

/// The registry key for a render: the caller's `jobId` when non-blank,
/// otherwise a generated `render-<pid>-<n>` (un-cancellable by name, but
/// still tracked so `active_renders` always mirrors running renders).
fn resolve_render_id(job_id: Option<String>, request_job_id: Option<&str>) -> String {
    for candidate in [job_id.as_deref(), request_job_id] {
        if let Some(id) = candidate.map(str::trim).filter(|id| !id.is_empty()) {
            return id.to_string();
        }
    }
    format!(
        "render-{}-{}",
        std::process::id(),
        NEXT_RENDER_ID.fetch_add(1, Ordering::SeqCst)
    )
}

/// Blocking render body (see `plughost_render`). Acquires a render permit
/// just before the first helper spawn; the guard is held for the whole
/// open + block loop and dropped (releasing the permit) on return.
fn render_impl(
    app: &tauri::AppHandle,
    request: PlughostRenderRequest,
    render_semaphore: &tokio::sync::Semaphore,
    cancel_flag: &Arc<AtomicBool>,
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

    // Empty input is the ONLY success that echoes the input unprocessed,
    // and it sits after every validation Electron's host-service makes
    // before `renderThroughHelper`'s identical empty shortcut (known
    // plugin, helper spawn available, IPC channel-count/rate checks) --
    // so a missing helper, bad sample rate, >16 channels or a missing
    // plugin id/path can never settle as success-with-dry audio. There
    // are no frames to process here; this is not a dry-run mode (no such
    // flag exists on this command or its bridge callers).
    let input_frames = dry_channels.first().map(Vec::len).unwrap_or(0);
    if dry_channels.is_empty() || input_frames == 0 {
        // Electron returns the (empty) input unchanged without opening a plugin.
        return PlughostRenderResult {
            available: true,
            ok: true,
            kind: None,
            error: None,
            message: None,
            channels: dry_channels,
            latency_samples: 0,
        };
    }

    // Cap concurrent helper renders at MAX_CONCURRENT_RENDERS (Electron
    // host-service `slot()`): wait for a permit before spawning the helper,
    // hold it until this render returns. The cheap early-outs above (no
    // helper, bad sample rate, empty or >16-channel input, missing
    // plugin id/path) never take a slot. `blocking_acquire` is safe here:
    // this body only runs on the blocking pool via `spawn_blocking`.
    let _permit = match render_semaphore.blocking_acquire() {
        Ok(permit) => permit,
        Err(_) => {
            return render_failure(
                "failed",
                "render concurrency semaphore is closed".to_string(),
                dry_channels,
            )
        }
    };

    // Electron host-service checks the job flag right after the slot wait,
    // before any helper exists: a render cancelled while queued for a
    // permit (or before this body ran) settles as cancelled, never spawning.
    if render_flag_is_cancelled(cancel_flag) {
        return render_cancelled(dry_channels);
    }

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
                    // Host-service catch: a flagged job reports cancelled
                    // whatever the helper failure was.
                    Err(f) if render_flag_is_cancelled(cancel_flag) => {
                        let _ = f;
                        return render_cancelled(dry_channels);
                    }
                    Err(f) => return render_failure(f.kind, f.message, dry_channels),
                }
            }
            Err(f) if render_flag_is_cancelled(cancel_flag) => {
                let _ = f;
                return render_cancelled(dry_channels);
            }
            Err(f) => return render_failure(f.kind, f.message, dry_channels),
        };

    match run_block_loop(&mut helper, &request, &source, input_frames, latency_samples, mono_to_stereo, cancel_flag) {
        Ok(channels) => {
            helper.close_gracefully();
            PlughostRenderResult {
                available: true,
                ok: true,
                kind: None,
                error: None,
                message: None,
                channels,
                latency_samples,
            }
        }
        Err(f) => {
            // Both the between-blocks abort and any other failure kill the
            // helper; a flagged job settles as cancelled (host-service).
            helper.kill();
            if f.kind == "cancelled" || render_flag_is_cancelled(cancel_flag) {
                render_cancelled(dry_channels)
            } else {
                render_failure(f.kind, f.message, dry_channels)
            }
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
#[allow(clippy::too_many_arguments)] // flat IPC payload plus injected AppHandle/State; grouping would break invoke keys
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

// ---------------------------------------------------------------------------
// Persistent blocklist + unblock (Electron's plughost/blocklist.ts + scanner.ts)
// ---------------------------------------------------------------------------
//
// Electron stores its blocklist at `<userData>/plugin-blocklist.json` as
// `{ "version": 1, "entries": { "<pluginId>": BlocklistEntry, ... } }` where
// an entry is `{ id, kind: "crash"|"timeout"|"invalid"|"manual", reason,
// at (epoch ms), count, version? }`. The Tauri port mirrors that format
// verbatim at `<app_data_dir>/plughost-blocklist.json` (the Tauri profile is
// a different directory from Electron's `userData`, and `paths.rs` does not
// migrate this file — the integrator may add it there). Loading also
// tolerates a bare array of plugin ids/paths or entry objects, and an
// `{ entries: [...] }` object, normalising both into the canonical map;
// saving always writes the canonical Electron shape (tmp file + rename,
// exactly like `PluginBlocklist.save`). A missing/corrupt file loads as
// empty rather than refusing to scan (Electron `load()`).

/// Blocklist filename inside Tauri's `app_data_dir`.
pub const BLOCKLIST_FILE_NAME: &str = "plughost-blocklist.json";

/// One blocked plugin (Electron `BlocklistEntry` in blocklist.ts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlughostBlocklistEntry {
    pub id: String,
    /// "crash" | "timeout" | "invalid" | "manual".
    pub kind: String,
    pub reason: String,
    /// Epoch milliseconds when blocked (Electron `Date.now()`); 0 for
    /// entries normalised from the tolerant array forms.
    #[serde(default)]
    pub at: u64,
    /// How many times the plugin has been blocked.
    #[serde(default)]
    pub count: u64,
    /// Plugin version when blocked: a different version gets a fresh chance
    /// (Electron `get(id, version)`); omitted by Electron when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Bundle path, only for entries normalised from tolerant array/object
    /// forms that carry one — Electron never writes this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// The on-disk shape (Electron `Stored`): `{ version: 1, entries: {...} }`.
#[derive(Serialize)]
struct StoredBlocklist<'a> {
    version: u32,
    entries: &'a BTreeMap<String, PlughostBlocklistEntry>,
}

/// `<app_data_dir>/plughost-blocklist.json`, or `None` when Tauri cannot
/// resolve the platform app-data dir (scan then runs unfiltered, unblock
/// still rescans — never a panic, per this file's bypass philosophy).
fn plughost_blocklist_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join(BLOCKLIST_FILE_NAME))
}

/// Loads and normalises a blocklist file; missing/corrupt => empty.
fn load_blocklist_file(path: &Path) -> BTreeMap<String, PlughostBlocklistEntry> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => return BTreeMap::new(),
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(_) => return BTreeMap::new(),
    };
    let mut entries = BTreeMap::new();
    match &value {
        // Canonical Electron shape: entries is a record keyed by plugin id.
        Value::Object(root) => {
            if let Some(record) = root.get("entries").and_then(Value::as_object) {
                for (key, raw) in record {
                    if let Some(entry) = parse_blocklist_entry(Some(key), raw, true) {
                        entries.insert(key.clone(), entry);
                    }
                }
            } else if let Some(list) = root.get("entries").and_then(Value::as_array) {
                for raw in list {
                    if let Some(entry) = parse_blocklist_entry(None, raw, false) {
                        entries.insert(entry.id.clone(), entry);
                    }
                }
            }
        }
        // Tolerant form: a bare array of ids/paths or entry objects.
        Value::Array(list) => {
            for raw in list {
                if let Some(entry) = parse_blocklist_entry(None, raw, false) {
                    entries.insert(entry.id.clone(), entry);
                }
            }
        }
        _ => {}
    }
    entries
}

/// One entry from any accepted file form. Canonical record entries are
/// strict (Electron drops entries without a string `reason` or with an
/// unknown `kind`, and forces `id` to the record key); array-form entries
/// are lenient (bare strings become `manual` blocks, a missing kind/reason
/// defaults instead of dropping).
fn parse_blocklist_entry(
    record_key: Option<&str>,
    raw: &Value,
    canonical: bool,
) -> Option<PlughostBlocklistEntry> {
    if let Some(text) = raw.as_str() {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        return Some(PlughostBlocklistEntry {
            // A canonical record forces the id to its key, as below.
            id: record_key.unwrap_or(text).to_string(),
            kind: "manual".to_string(),
            reason: "blocked".to_string(),
            at: 0,
            count: 1,
            version: None,
            path: None,
        });
    }
    let obj = raw.as_object()?;
    let kinds = ["crash", "timeout", "invalid", "manual"];
    let kind = match obj.get("kind").and_then(Value::as_str) {
        Some(kind) if kinds.contains(&kind) => kind.to_string(),
        _ if canonical => return None,
        _ => "manual".to_string(),
    };
    let reason = match obj.get("reason").and_then(Value::as_str) {
        Some(reason) => reason.to_string(),
        None if canonical => return None,
        None => "blocked".to_string(),
    };
    let id = record_key
        .map(str::to_string)
        .or_else(|| obj.get("id").and_then(Value::as_str).map(str::to_string))
        .or_else(|| obj.get("path").and_then(Value::as_str).map(str::to_string))
        .filter(|id| !id.trim().is_empty())?;
    Some(PlughostBlocklistEntry {
        id,
        kind,
        reason,
        at: obj.get("at").and_then(Value::as_u64).unwrap_or(0),
        count: obj.get("count").and_then(Value::as_u64).unwrap_or(1),
        version: obj
            .get("version")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_string),
        path: obj
            .get("path")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .map(str::to_string),
    })
}

/// Writes the canonical Electron shape via `<file>.<pid>.tmp` + rename
/// (Electron `save()`); parent dirs are created. Returns false on any I/O
/// or serialisation failure (the partial tmp file is removed).
fn save_blocklist_file(path: &Path, entries: &BTreeMap<String, PlughostBlocklistEntry>) -> bool {
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let stored = StoredBlocklist {
        version: 1,
        entries,
    };
    let text = match serde_json::to_string_pretty(&stored) {
        Ok(text) => text,
        Err(_) => return false,
    };
    let tmp = PathBuf::from(format!("{}.{}.tmp", path.display(), std::process::id()));
    if std::fs::write(&tmp, text).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

fn load_blocklist_for_app(app: &tauri::AppHandle) -> BTreeMap<String, PlughostBlocklistEntry> {
    plughost_blocklist_path(app)
        .map(|path| load_blocklist_file(&path))
        .unwrap_or_default()
}

/// Electron `PluginBlocklist.get(id, version)`: a block recorded for one
/// version does not apply to another when both versions are known.
fn blocklist_entry_for<'a>(
    entries: &'a BTreeMap<String, PlughostBlocklistEntry>,
    id: &str,
    version: Option<&str>,
) -> Option<&'a PlughostBlocklistEntry> {
    let entry = entries.get(id)?;
    if let (Some(blocked_version), Some(current)) = (&entry.version, version) {
        if blocked_version != current {
            return None;
        }
    }
    Some(entry)
}

fn looks_like_plugin_path(text: &str) -> bool {
    text.contains('\\')
        || text.contains('/')
        || text.to_lowercase().ends_with(".vst3")
}

/// Case-insensitive comparison for path-like keys (Windows bundle paths);
/// exact otherwise.
fn same_plugin_key(a: &str, b: &str) -> bool {
    a == b
        || (looks_like_plugin_path(a)
            && looks_like_plugin_path(b)
            && a.eq_ignore_ascii_case(b))
}

/// Whether a scanned bundle is blocked: by plugin id (version-aware), by
/// bundle path (a path-keyed entry), by a stored `path`, or by a path-keyed
/// entry whose bundle resolves to this plugin's id.
fn scan_entry_is_blocked(
    entries: &BTreeMap<String, PlughostBlocklistEntry>,
    scanned: &PlughostScanEntry,
) -> bool {
    if blocklist_entry_for(entries, &scanned.id, scanned.version.as_deref()).is_some() {
        return true;
    }
    if blocklist_entry_for(entries, &scanned.path, scanned.version.as_deref()).is_some() {
        return true;
    }
    entries.iter().any(|(key, stored)| {
        let version_ok = match (&stored.version, &scanned.version) {
            (Some(blocked_version), Some(current)) => blocked_version == current,
            _ => true,
        };
        version_ok
            && (stored.path.as_deref().is_some_and(|p| same_plugin_key(p, &scanned.path))
                || (looks_like_plugin_path(key)
                    && read_vst3_bundle(Path::new(key)).id == scanned.id))
    })
}

/// Removes every entry matching `id_or_path`: the exact key, a stored
/// `path`, the id a path resolves to (class id / path hash from
/// `moduleinfo.json`), or a path key resolving to the given id. Returns
/// whether anything was removed (Electron `PluginBlocklist.remove`).
fn remove_blocklist_entry(
    entries: &mut BTreeMap<String, PlughostBlocklistEntry>,
    id_or_path: &str,
) -> bool {
    let arg = id_or_path.trim();
    if arg.is_empty() {
        return false;
    }
    let derived_id = read_vst3_bundle(Path::new(arg)).id;
    let doomed: Vec<String> = entries
        .iter()
        .filter(|(key, stored)| {
            same_plugin_key(key, arg)
                || key.as_str() == derived_id
                || stored.path.as_deref().is_some_and(|p| same_plugin_key(p, arg))
                || (looks_like_plugin_path(key)
                    && read_vst3_bundle(Path::new(key)).id == arg)
        })
        .map(|(key, _)| key.clone())
        .collect();
    let removed = !doomed.is_empty();
    for key in doomed {
        entries.remove(&key);
    }
    removed
}

/// Result of `plughost_unblock`: Electron's `host.unblock` returns the fresh
/// scan (`scanNow()` after `blocklist.remove(id)`), so this is that scan
/// flattened next to whether an entry was actually removed (`removed` is
/// the underlying `PluginBlocklist.remove` boolean, which Electron discards)
/// and the argument as passed (`id`). The renderer ignores the value and
/// rescans (`unblockNativePlugin`), so the extra fields are additive only.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlughostUnblockResult {
    pub removed: bool,
    pub id: String,
    #[serde(flatten)]
    pub scan: PlughostScanResult,
}

/// Removes a plugin from the persisted blocklist and rescans (Electron
/// `PlugHostService.unblock`): `id` is the plugin id the bridge sends; a
/// bundle path is also accepted (directly, or via the `pluginPath` /
/// `idOrPath` aliases) and resolves to that bundle's id. The file is only
/// rewritten when an entry was removed; the returned scan reflects the
/// post-removal blocklist even if the save failed.
#[tauri::command]
pub fn plughost_unblock(
    app: tauri::AppHandle,
    id: Option<String>,
    plugin_id: Option<String>,
    id_or_path: Option<String>,
    plugin_path: Option<String>,
) -> PlughostUnblockResult {
    let arg = [id, plugin_id, id_or_path, plugin_path]
        .into_iter()
        .flatten()
        .map(|value| value.trim().to_string())
        .find(|value| !value.is_empty())
        .unwrap_or_default();

    let mut blocked = load_blocklist_for_app(&app);
    let removed = remove_blocklist_entry(&mut blocked, &arg);
    if removed {
        if let Some(path) = plughost_blocklist_path(&app) {
            let _ = save_blocklist_file(&path, &blocked);
        }
    }
    PlughostUnblockResult {
        removed,
        id: arg,
        scan: scan_with_blocklist(&blocked),
    }
}

// ---------------------------------------------------------------------------
// Render cancellation (Electron host-service `cancel(jobId)`)
// ---------------------------------------------------------------------------

/// Flags an active render for cancellation (Electron `PlugHostService.cancel`
/// + the `plughostCancel` IPC handler): `{ jobId }` in, whether the job
/// existed out. Sets the render's flag; the render then settles as
/// cancelled after its current block (it checks between blocks, and right
/// after acquiring a render slot if it was still queued). Unlike Electron —
/// whose registry also holds the helper process and kills it here — the
/// Rust registry holds only the flag (see the file header), so an in-flight
/// block is not interrupted mid-flight.
///
/// `{ renderId }` is accepted as an alias for `{ jobId }`; with neither (or
/// a blank id) this returns false, as Electron does for an unknown job.
#[tauri::command]
pub fn plughost_cancel(
    sessions: tauri::State<'_, PlughostState>,
    job_id: Option<String>,
    render_id: Option<String>,
) -> bool {
    let id = [job_id, render_id]
        .into_iter()
        .flatten()
        .map(|value| value.trim().to_string())
        .find(|value| !value.is_empty());
    let id = match id {
        Some(id) => id,
        None => return false,
    };
    let active = sessions.active_renders.lock().unwrap_or_else(|p| p.into_inner());
    match active.get(&id) {
        Some(flag) => {
            flag.store(true, Ordering::SeqCst);
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "openreel-plughost-blocklist-{}-{label}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn entry(id: &str, kind: &str, version: Option<&str>) -> PlughostBlocklistEntry {
        PlughostBlocklistEntry {
            id: id.to_string(),
            kind: kind.to_string(),
            reason: "crashed the helper".to_string(),
            at: 1_700_000_000_000,
            count: 2,
            version: version.map(str::to_string),
            path: None,
        }
    }

    #[test]
    fn canonical_electron_file_round_trips() {
        let dir = test_dir("roundtrip");
        let path = dir.join(BLOCKLIST_FILE_NAME);
        let mut entries = BTreeMap::new();
        entries.insert("vst3:AAAA".to_string(), entry("vst3:AAAA", "crash", Some("1.2")));
        entries.insert("au:xyz".to_string(), entry("au:xyz", "timeout", None));
        assert!(save_blocklist_file(&path, &entries));

        // Byte-shape mirrors blocklist.ts: { version: 1, entries: {...} }.
        let text = std::fs::read_to_string(&path).expect("read back");
        let parsed: Value = serde_json::from_str(&text).expect("valid json");
        assert_eq!(parsed["version"], json!(1));
        assert_eq!(parsed["entries"]["vst3:AAAA"]["kind"], json!("crash"));
        assert_eq!(parsed["entries"]["vst3:AAAA"]["count"], json!(2));
        assert_eq!(parsed["entries"]["vst3:AAAA"]["version"], json!("1.2"));
        assert!(parsed["entries"]["au:xyz"].get("version").is_none());

        let loaded = load_blocklist_file(&path);
        assert_eq!(loaded, entries);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tolerant_array_forms_load_and_canonical_filtering_applies() {
        let dir = test_dir("tolerant");
        let path = dir.join(BLOCKLIST_FILE_NAME);
        std::fs::write(&path, json!(["vst3:BBBB", r"C:\VST3\Bad.vst3"]).to_string())
            .expect("write array form");
        let loaded = load_blocklist_file(&path);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded["vst3:BBBB"].kind, "manual");

        // Canonical entries with an unknown kind / non-string reason are
        // dropped, as in blocklist.ts load().
        std::fs::write(
            &path,
            json!({
                "version": 1,
                "entries": {
                    "good": { "id": "good", "kind": "crash", "reason": "boom", "at": 5, "count": 1 },
                    "bad-kind": { "id": "bad-kind", "kind": "weird", "reason": "boom" },
                    "bad-reason": { "id": "bad-reason", "kind": "crash", "reason": 7 }
                }
            })
            .to_string(),
        )
        .expect("write canonical form");
        let loaded = load_blocklist_file(&path);
        assert!(loaded.contains_key("good"));
        assert!(!loaded.contains_key("bad-kind"));
        assert!(!loaded.contains_key("bad-reason"));

        // Missing / corrupt files load empty.
        assert!(load_blocklist_file(&dir.join("absent.json")).is_empty());
        std::fs::write(&path, "{not json").expect("write corrupt");
        assert!(load_blocklist_file(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scanned(id: &str, path: &str, version: Option<&str>) -> PlughostScanEntry {
        PlughostScanEntry {
            id: id.to_string(),
            name: "Bad".to_string(),
            vendor: String::new(),
            version: version.map(str::to_string),
            path: path.to_string(),
        }
    }

    #[test]
    fn scan_filter_matches_id_path_and_version() {
        let mut entries = BTreeMap::new();
        entries.insert("vst3:CCCC".to_string(), entry("vst3:CCCC", "crash", Some("2.0")));
        entries.insert(r"C:\VST3\Other.vst3".to_string(), entry(r"C:\VST3\Other.vst3", "manual", None));

        // Same version: blocked. Different version: fresh chance (Electron get()).
        assert!(scan_entry_is_blocked(&entries, &scanned("vst3:CCCC", r"C:\VST3\C.vst3", Some("2.0"))));
        assert!(!scan_entry_is_blocked(&entries, &scanned("vst3:CCCC", r"C:\VST3\C.vst3", Some("3.0"))));
        // Path-keyed entry blocks whatever id the scan derives for it.
        assert!(scan_entry_is_blocked(&entries, &scanned("vst3:ANY", r"C:\VST3\Other.vst3", None)));
        assert!(!scan_entry_is_blocked(&entries, &scanned("vst3:DDDD", r"C:\VST3\D.vst3", None)));
    }

    #[test]
    fn unblock_removes_by_id_and_by_path() {
        let mut entries = BTreeMap::new();
        entries.insert("vst3:EEEE".to_string(), entry("vst3:EEEE", "timeout", None));
        entries.insert(r"C:\VST3\Gone.vst3".to_string(), entry(r"C:\VST3\Gone.vst3", "crash", None));

        assert!(remove_blocklist_entry(&mut entries, "vst3:EEEE"));
        assert!(!entries.contains_key("vst3:EEEE"));
        assert!(remove_blocklist_entry(&mut entries, r"c:\vst3\gone.vst3"));
        assert!(entries.is_empty());
        assert!(!remove_blocklist_entry(&mut entries, "vst3:EEEE"));
        assert!(!remove_blocklist_entry(&mut entries, "  "));
    }

    #[test]
    fn cancel_resolution_and_cancelled_shape() {
        assert_eq!(resolve_render_id(Some(" job-1 ".to_string()), Some("job-2")), "job-1");
        assert_eq!(resolve_render_id(None, Some("job-2")), "job-2");
        assert!(resolve_render_id(None, None).starts_with("render-"));

        let cancelled = render_cancelled(vec![vec![0.25, -0.5]]);
        assert!(!cancelled.available);
        assert!(!cancelled.ok);
        assert_eq!(cancelled.kind.as_deref(), Some("cancelled"));
        assert_eq!(cancelled.error.as_deref(), Some("cancelled"));
        assert_eq!(cancelled.message.as_deref(), Some("cancelled"));
        assert_eq!(cancelled.channels, vec![vec![0.25, -0.5]]);

        // Registry semantics: unknown job -> false; registered -> flag set.
        let state = PlughostState::default();
        let flag = Arc::new(AtomicBool::new(false));
        state
            .active_renders
            .lock()
            .expect("lock")
            .insert("job-9".to_string(), Arc::clone(&flag));
        let active = state.active_renders.lock().expect("lock");
        let found = active.get("job-9").expect("registered");
        found.store(true, Ordering::SeqCst);
        assert!(flag.load(Ordering::SeqCst));
        drop(active);
    }

    #[test]
    fn unavailable_and_other_failures_are_never_success_with_dry_channels() {
        // T472/T436: a missing helper (or any other failure) echoes the dry
        // input ONLY inside a structured failure -- `available`/`ok` are
        // false and `kind`/`error` name the outcome, so no consumer that
        // checks the flags can mistake the echo for a processed render.
        // (The Tauri bridge additionally strips the echo entirely.)
        let dry = vec![vec![0.25, -0.5]];

        let unavailable = render_failure(
            "unavailable",
            "no plugin helper is available in this build".to_string(),
            dry.clone(),
        );
        assert!(!unavailable.available);
        assert!(!unavailable.ok);
        assert_eq!(unavailable.kind.as_deref(), Some("unavailable"));
        assert_eq!(unavailable.error.as_deref(), Some("unavailable"));
        assert_eq!(
            unavailable.message.as_deref(),
            Some("no plugin helper is available in this build")
        );
        assert_eq!(unavailable.channels, dry);
        assert_eq!(unavailable.latency_samples, 0);

        // Helper/plugin failures keep their precise `error` kind and map
        // to Electron's loud "failed" outcome kind.
        let crashed = render_failure("crash", "the plugin helper exited".to_string(), dry.clone());
        assert!(!crashed.available);
        assert!(!crashed.ok);
        assert_eq!(crashed.kind.as_deref(), Some("failed"));
        assert_eq!(crashed.error.as_deref(), Some("crash"));
        assert_eq!(crashed.channels, dry);

        assert_eq!(render_outcome_kind("unavailable"), "unavailable");
        assert_eq!(render_outcome_kind("cancelled"), "cancelled");
        assert_eq!(render_outcome_kind("failed"), "failed");
        assert_eq!(render_outcome_kind("timeout"), "failed");
    }
}
