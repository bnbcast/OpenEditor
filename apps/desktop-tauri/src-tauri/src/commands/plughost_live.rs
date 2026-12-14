//! Live (realtime) plugin-insert session commands — Tauri port of the
//! Electron live path (`apps/desktop/src/main/plughost/live-service.ts` +
//! `live-chain.ts` + `helper-process.ts`, driven from
//! `apps/desktop/src/main/ipc/plughost.ts`).
//!
//! # lib.rs wiring (for the integrator — this file registers nothing by itself)
//!
//! In `src/commands/mod.rs` add `pub mod plughost_live;`, then in the single
//! `tauri::generate_handler![...]` in `src/lib.rs` add:
//!
//! ```text
//! commands::plughost_live::plughost_live_open,
//! commands::plughost_live::plughost_live_send,
//! commands::plughost_live::plughost_live_set,
//! commands::plughost_live::plughost_live_close,
//! commands::plughost_live::plughost_live_stats,
//! ```
//!
//! and manage the session state next to the builder:
//!
//! ```text
//! .manage(commands::plughost_live::PlughostLiveState::default())
//! ```
//!
//! Frontend (`invoke(...)`, JS camelCase keys):
//! - `plughost_live_open` takes `{ sessionId, pluginPath?, pluginId?,
//!   pluginState?, values?, sampleRate?, blockFrames?, channels? }` and
//!   returns a structured result (never an `Err`): on success
//!   `{ available: true, sessionId, pid, pluginPath, pluginLatencyFrames,
//!   perPluginLatencyFrames, prefillBlocks, blockFrames, roundTripMs }`
//!   (the Electron `LiveOpenResult` fields the renderer consumes); on failure
//!   `{ available: false, error, message, ... }` where
//!   `error: "unavailable"` means "no plugin helper in this build" (bypass,
//!   matching Electron's `{ ok: false, kind: "unavailable" }`) and any other
//!   kind (spawn/timeout/protocol/plugin/failed) means the open failed loudly.
//! - `plughost_live_send` takes `{ sessionId, chunkBase64 }` — one envelope
//!   (see below) per call — and returns `Result<(), String>`.
//! - `plughost_live_set` takes `{ sessionId, params }` (a parameter-values
//!   object) and returns whether a session existed — the Electron `liveSet`
//!   boolean. The values merge into the session's stored params and ride on
//!   every subsequent `block` frame instead of `{}` (see Known gaps).
//! - `plughost_live_close` takes `{ sessionId }` and returns whether a session
//!   existed.
//! - `plughost_live_stats` takes `{ sessionId }` and returns the stats object
//!   (`blocksIn`, `blocksOut`, `dropped`, `staleDropped`,
//!   `roundTripMs { p50, p95, max }`, `failed`, `pids`) or `null` when no such
//!   session exists — the Electron `liveStats` shape (see Known gaps).
//!
//! The frontend half is `apps/web/src/desktop/plughost-tauri-live.ts`
//! (`createTauriPlughostLive` / `openTauriPlughostLive`); keep the two in sync.
//!
//! # Helper protocol — NOT NDJSON (correction to the task shorthand)
//!
//! `helper-process.ts` does not speak line-delimited JSON. The helper speaks
//! the binary ORPH framing of `shared/plughost-protocol.ts` (already ported in
//! `plughost.rs`): `magic u32 LE ("ORPH") | jsonLength u32 LE | binaryLength
//! u32 LE | json | binary`, JSON carrying `type` + echoed `reqId`, binary
//! carrying planar float32 audio. This file mirrors that framing exactly
//! (duplicated `encode_frame`/`read_frame` below — `plughost.rs` keeps its
//! copies private; lift both to `pub(crate)` when the integrator dedupes).
//! A live block to the helper is
//! `{ type: "block", reqId, frames, params }` (the session's stored live
//! values, `{}` until set) + planar bytes, `realtime:
//! true` is set on the `open` request (as Electron's `LiveChain.open`), and
//! replies are demultiplexed by `reqId`.
//!
//! # Frontend <-> Rust envelope (inside `chunkBase64`, decoded here)
//!
//! Tauri `invoke` args and event payloads are JSON, so blocks cross as base64
//! rather than raw byte arrays (this is the "chunk_base64" of the task; the
//! decoded payload here is the `Vec<u8>` that is written to the helper).
//! Byte 0 is a kind tag, then little-endian fields (see the TS encoder):
//! - `1` block: `epoch u32 | seq u32 | planar float32 audio`
//! - `2` epoch: `epoch u32 | seconds f64` (locate/restart; see below)
//! - `3` idle:  no payload (transport stopped)
//!
//! Processed blocks are emitted back as Tauri events
//! `plughost://<sessionId>/block` with payload
//! `{ epoch, seq, frames, dataBase64 }`, and helper failure as
//! `plughost://<sessionId>/status` with `{ state: "crashed", reason }` — the
//! exact messages the Electron worklet protocol carries over its MessagePort
//! (`{ t: "out", ... }` / `{ t: "status", ... }` in `live-chain.ts`).
//!
//! # Semantics mirrored from Electron
//!
//! * One helper process per session (`serve` mode, spawn pattern and
//!   `resolve_vst3host_path` copied from `plughost.rs`); plugin code never
//!   loads in this process, and a crashed/hung helper ends only its session:
//!   the pump thread emits `status: crashed`, marks the session failed, kills
//!   and reaps the child, and drops it from the map.
//! * `epoch` envelopes clear the expected stream: blocks from a previous
//!   epoch (or after `idle`) that arrive late are dropped, and if audio had
//!   streamed since the last reset the helper gets a `reset` request —
//!   `LiveChain.onMessage("epoch")` + `flush()` in `live-chain.ts`.
//! * Open runs the same warmup as `LiveChain.open` (24 silent blocks, RTTs
//!   from the 5th) and sizes `prefillBlocks` with the same formula as core's
//!   `prefillBlocksForRoundTrip`, so the renderer's jitter buffer matches the
//!   Electron numbers for the same helper. NOTE: this measures the
//!   Rust<->helper round trip only; the frontend's invoke hop is on top of it
//!   (see the latency caveat in `plughost-tauri-live.ts`).
//! * Missing helper binary => structured `error: "unavailable"`, never a
//!   Tauri `Err` (bypass semantics, as in `plughost.rs` describe/render).
//!
//! # Known gaps vs Electron (single-step stub scope — see the agent report)
//!
//! * ONE plugin per session. Electron chains up to 8 helpers per rack with
//!   per-stage parameter automation (`blockParameterValues` per block, sent
//!   changed-vs-held). Here `plughost_live_set` merges parameter values into
//!   the session's stored params (seeded from the open-time `values`) and
//!   every subsequent block frame carries the full stored map as `params` —
//!   no changed-vs-held diff and no automation-lane evaluation, so automation
//!   edits do not reach the plugin, only direct value edits do.
//! * No in-flight queue caps / drop-and-reset policy beyond the frontend's
//!   serialised sends: `send` writes the ORPH frame synchronously (a wedged
//!   helper that stops reading stdin can stall the caller), and replies are
//!   emitted in helper-reply order (correctly re-tagged with epoch/seq).
//! * `plughost_live_stats` counters are live-traffic only (warmup blocks
//!   bypass them, as Electron's do): `blocksIn` on accepted sends,
//!   `blocksOut` on emitted replies, `staleDropped` on epoch mismatches in
//!   either direction, and `roundTripMs` summarised (512-sample window)
//!   from send-to-reply times of emitted blocks. Electron's wire shape also
//!   carries `queued`, which the frontend's declared type omits and this
//!   no-queue path would always report as 0, so it is not emitted;
//!   `dropped` is likewise always 0 here (no in-flight queue to overflow).
//!   Because `fail_session` removes crashed sessions from the map, a crashed
//!   session reads as `null` rather than Electron's retained
//!   `{ failed: <reason>, ... }` snapshot.
//! * AU plugins are out of scope on this path (the Tauri helper resolution is
//!   the VST3 host only, as in `plughost.rs`).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};
use tauri::{Emitter, Manager};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

// ---------------------------------------------------------------------------
// Constants (mirroring plughost-protocol.ts / live-chain.ts / live-service.ts)
// ---------------------------------------------------------------------------

const FRAME_MAGIC: u32 = 0x4850_524f;
const FRAME_HEADER_BYTES: usize = 12;
const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_BINARY_BYTES: usize = 256 * 1024 * 1024;
const STDERR_TAIL_BYTES: usize = 4000;

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const OPEN_TIMEOUT: Duration = Duration::from_secs(25);
const BLOCK_TIMEOUT: Duration = Duration::from_millis(1500);
const WARMUP_BLOCKS: usize = 24;
const WARMUP_MEASURE_FROM: usize = 4;

const MAX_LIVE_SESSIONS: usize = 12;
const MAX_LATENCY_SECONDS: f64 = 5.0;
const MIN_PREFILL_BLOCKS: i64 = 2;
const MAX_PREFILL_BLOCKS: i64 = 12;
const MIN_TRANSPORT_MS: f64 = 20.0;
/// Live-block round trips retained for stats (LiveChain's `RTT_WINDOW`).
const RTT_WINDOW: usize = 512;

/// Envelope kinds, frontend <-> Rust (mirror `plughost-tauri-live.ts`).
const KIND_BLOCK: u8 = 1;
const KIND_EPOCH: u8 = 2;
const KIND_IDLE: u8 = 3;

// ---------------------------------------------------------------------------
// Failure type (Electron's HelperError kinds, minus the class — as plughost.rs)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct HelperFailure {
    kind: &'static str,
    message: String,
}

impl HelperFailure {
    fn new(kind: &'static str, message: String) -> Self {
        Self { kind, message }
    }
}

// ---------------------------------------------------------------------------
// ORPH framing (shared/plughost-protocol.ts; duplicated from plughost.rs)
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

/// Reads exactly one frame (the pump's reader thread; any error ends the session).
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
    let json: Value = serde_json::from_slice(&json_bytes).map_err(|_| "frame json is not valid".to_string())?;
    if !json.is_object() {
        return Err("frame json is not an object".to_string());
    }
    Ok((json, binary))
}

// ---------------------------------------------------------------------------
// Base64 (no new crate: Cargo.toml stays untouched; standard alphabet)
// ---------------------------------------------------------------------------

const BASE64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_ALPHABET[(triple >> 18) as usize & 63] as char);
        out.push(BASE64_ALPHABET[(triple >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            BASE64_ALPHABET[(triple >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64_ALPHABET[triple as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn base64_value(byte: u8) -> Result<u8, String> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(format!("invalid base64 byte 0x{byte:02x}")),
    }
}

fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    let cleaned: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.len() % 4 == 1 {
        return Err("base64 length is invalid".to_string());
    }
    let padding = cleaned.iter().rev().take_while(|&&b| b == b'=').count();
    if padding > 2 {
        return Err("base64 padding is invalid".to_string());
    }
    let mut out = Vec::with_capacity(cleaned.len() / 4 * 3 + 3);
    for chunk in cleaned.chunks(4) {
        let mut values = [0u8; 4];
        for (i, &byte) in chunk.iter().enumerate() {
            values[i] = if byte == b'=' { 0 } else { base64_value(byte)? };
        }
        let triple = (u32::from(values[0]) << 18) | (u32::from(values[1]) << 12) | (u32::from(values[2]) << 6) | u32::from(values[3]);
        out.push((triple >> 16) as u8);
        if chunk.len() > 2 && chunk[2] != b'=' {
            out.push((triple >> 8) as u8);
        }
        if chunk.len() > 3 && chunk[3] != b'=' {
            out.push(triple as u8);
        }
    }
    // Padding is accounted for by the per-chunk '=' checks above.
    Ok(out)
}

// ---------------------------------------------------------------------------
// Helper binary resolution (copied pattern from plughost.rs
// `resolve_vst3host_path` / helper-path.ts; dedupe when plughost.rs goes pub(crate))
// ---------------------------------------------------------------------------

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
    if let Some(app) = app {
        if let Ok(resource_dir) = app.path().resource_dir() {
            candidates.push(resource_dir.join("vst3host").join(&rel));
        }
    }
    candidates.push(PathBuf::from("../../apps/desktop/resources/vst3host").join(&rel));
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    candidates.push(manifest_dir.join("../../desktop/resources/vst3host").join(&rel));
    candidates.push(manifest_dir.join("../../../apps/desktop/resources/vst3host").join(&rel));
    first_existing(candidates)
}

// ---------------------------------------------------------------------------
// Session state
// ---------------------------------------------------------------------------

/// What the pump should do with the reply for one `reqId`.
enum Pending {
    /// A processed audio block: re-emit tagged with the worklet's epoch/seq.
    /// `started` times the send for the stats round-trip summary.
    Block { epoch: u32, seq: u32, started: Instant },
    /// A synchronous handshake/warmup request waiting on this channel.
    Control(mpsc::Sender<Result<(Value, Vec<u8>), HelperFailure>>),
    /// Fire-and-forget (`reset`/`close`): swallow the reply.
    Swallow,
}

struct LiveSession {
    session_id: String,
    child: Mutex<Child>,
    stdin: Mutex<std::process::ChildStdin>,
    pending: Mutex<HashMap<u64, Pending>>,
    next_req_id: AtomicU64,
    /// Current worklet epoch; `None` while idle (no stream started).
    epoch: Mutex<Option<u32>>,
    /// Audio streamed since the last helper reset (LiveChain's `dirty`).
    dirty: AtomicBool,
    closed: AtomicBool,
    failed: Mutex<Option<String>>,
    /// Stats counters (Electron LiveChain's `counters`): accepted sends,
    /// emitted replies, queue-overflow drops (no queue on this path, so
    /// always 0), and epoch-mismatch drops in either direction.
    blocks_in: AtomicU64,
    blocks_out: AtomicU64,
    dropped: AtomicU64,
    stale_dropped: AtomicU64,
    /// Send-to-reply ms per emitted block, oldest first (bounded to RTT_WINDOW).
    rtts: Mutex<Vec<f64>>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    /// Stored live parameter values (open-time `values` merged with every
    /// `plughost_live_set`): sent as `params` on each block frame.
    params: Mutex<Value>,
    channels: usize,
    block_frames: usize,
}

type LiveSessions = Arc<Mutex<HashMap<String, Arc<LiveSession>>>>;

/// Long-lived live-insert helper sessions, keyed by session id.
#[derive(Default)]
pub struct PlughostLiveState {
    sessions: LiveSessions,
}

impl LiveSession {
    fn alloc_req_id(&self) -> u64 {
        loop {
            let id = self.next_req_id.fetch_add(1, Ordering::SeqCst);
            if id != 0 {
                return id;
            }
        }
    }

    fn expected_block_bytes(&self) -> usize {
        self.channels * self.block_frames * 4
    }

    fn stderr_last_line(&self) -> String {
        let guard = self.stderr_tail.lock().unwrap_or_else(|p| p.into_inner());
        let text = String::from_utf8_lossy(&guard);
        text.lines().last().unwrap_or("").trim().to_string()
    }

    fn failure_reason(&self) -> Option<String> {
        self.failed.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Writes one framed message fire-and-forget; the reply (if any) is the pump's to drop or route.
    fn write_frame(&self, message: &Value, binary: &[u8]) -> Result<(), HelperFailure> {
        let frame = encode_frame(message, binary)?;
        let mut stdin = self.stdin.lock().unwrap_or_else(|p| p.into_inner());
        stdin
            .write_all(&frame)
            .and_then(|()| stdin.flush())
            .map_err(|e| HelperFailure::new("closed", format!("could not talk to the plugin helper: {e}")))
    }

    /// Synchronous request used only during open (hello/open/warmup): the
    /// reply is routed back over a one-shot channel by the pump thread.
    fn control_request(&self, mut message: Value, binary: &[u8], timeout: Duration) -> Result<(Value, Vec<u8>), HelperFailure> {
        if let Some(reason) = self.failure_reason() {
            return Err(HelperFailure::new("crash", reason));
        }
        let req_id = self.alloc_req_id();
        let type_name = message.get("type").and_then(Value::as_str).unwrap_or("?").to_string();
        match message.as_object_mut() {
            Some(obj) => {
                obj.insert("reqId".to_string(), json!(req_id));
            }
            None => return Err(HelperFailure::new("protocol", "helper request is not a JSON object".to_string())),
        }
        let (tx, rx) = mpsc::channel();
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(req_id, Pending::Control(tx));
        if let Err(f) = self.write_frame(&message, binary) {
            self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&req_id);
            return Err(f);
        }
        match rx.recv_timeout(timeout) {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(f)) => Err(f),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&req_id);
                Err(HelperFailure::new(
                    "timeout",
                    format!("the plugin did not answer \"{type_name}\" within {} ms", timeout.as_millis()),
                ))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&req_id);
                let tail = self.stderr_last_line();
                Err(HelperFailure::new(
                    "crash",
                    format!(
                        "the plugin helper exited while answering \"{type_name}\"{}{}",
                        if tail.is_empty() {
                            String::new()
                        } else {
                            format!(": {tail}")
                        },
                        stderr_status(self),
                    ),
                ))
            }
        }
    }
}

/// Child exit line for crash messages (`exited with code …`), if exited already.
fn stderr_status(session: &LiveSession) -> String {
    let mut child = session.child.lock().unwrap_or_else(|p| p.into_inner());
    match child.try_wait() {
        Ok(Some(status)) => format!(" ({status})"),
        _ => String::new(),
    }
}

/// Fails a session exactly once: emits `status: crashed`, drops the map entry,
/// fails pending control requests, and kills/reaps the helper. The frontend
/// worklet crossfades to dry on the status event (Electron `LiveChain.fail`).
fn fail_session(app: &tauri::AppHandle, sessions: &LiveSessions, session: &Arc<LiveSession>, reason: String) {
    if session.closed.load(Ordering::SeqCst) {
        return;
    }
    {
        let mut failed = session.failed.lock().unwrap_or_else(|p| p.into_inner());
        if failed.is_some() {
            return;
        }
        *failed = Some(reason.clone());
    }
    let _ = app.emit(
        &format!("plughost://{}/status", session.session_id),
        LiveStatusEvent {
            state: "crashed".to_string(),
            reason: reason.clone(),
        },
    );
    {
        let mut map = sessions.lock().unwrap_or_else(|p| p.into_inner());
        let is_ours = map.get(&session.session_id).is_some_and(|s| Arc::ptr_eq(s, session));
        if is_ours {
            map.remove(&session.session_id);
        }
    }
    drain_pending(session, HelperFailure::new("crash", reason));
    kill_child(session);
}

/// Routes an error to every pending control request and clears the map.
fn drain_pending(session: &Arc<LiveSession>, failure: HelperFailure) {
    let pending: Vec<Pending> = {
        let mut map = session.pending.lock().unwrap_or_else(|p| p.into_inner());
        map.drain().map(|(_, p)| p).collect()
    };
    for entry in pending {
        if let Pending::Control(tx) = entry {
            let _ = tx.send(Err(HelperFailure::new(failure.kind, failure.message.clone())));
        }
    }
}

fn kill_child(session: &Arc<LiveSession>) {
    let mut child = session.child.lock().unwrap_or_else(|p| p.into_inner());
    let _ = child.kill();
    let _ = child.wait();
}

/// Close path shared by `plughost_live_close` and failed opens: mark closed
/// (so the pump stays silent), optionally write `close`, then kill + reap —
/// `LiveChain.dispose()` semantics.
fn terminate_session(session: &Arc<LiveSession>, graceful: bool) {
    if session.closed.swap(true, Ordering::SeqCst) {
        return;
    }
    if graceful {
        let req_id = session.alloc_req_id();
        session
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(req_id, Pending::Swallow);
        let _ = session.write_frame(&json!({ "type": "close", "reqId": req_id }), &[]);
    }
    drain_pending(
        session,
        HelperFailure::new("closed", "the plugin helper was stopped".to_string()),
    );
    kill_child(session);
}

// ---------------------------------------------------------------------------
// Events emitted to the frontend
// ---------------------------------------------------------------------------

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LiveBlockEvent {
    epoch: u32,
    seq: u32,
    frames: usize,
    data_base64: String,
}

#[derive(Clone, Serialize)]
struct LiveStatusEvent {
    state: String,
    reason: String,
}

// ---------------------------------------------------------------------------
// Helper spawn + frame pump
// ---------------------------------------------------------------------------

struct SpawnedHelper {
    child: Child,
    stdin: std::process::ChildStdin,
    stdout: std::process::ChildStdout,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
}

fn spawn_helper(command: &Path) -> Result<SpawnedHelper, HelperFailure> {
    let mut cmd = Command::new(command);
    cmd.arg("serve").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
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
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(HelperFailure::new("closed", "the plugin helper has no stdout pipe".to_string()));
        }
    };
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
    Ok(SpawnedHelper {
        child,
        stdin,
        stdout,
        stderr_tail,
    })
}

/// Reader thread: decodes ORPH frames until EOF/desync, then reports and ends.
fn spawn_reader(mut stdout: std::process::ChildStdout) -> mpsc::Receiver<Result<(Value, Vec<u8>), String>> {
    let (tx, rx) = mpsc::channel::<Result<(Value, Vec<u8>), String>>();
    std::thread::spawn(move || loop {
        match read_frame(&mut stdout) {
            Ok(frame) => {
                if tx.send(Ok(frame)).is_err() {
                    break; // host stopped listening (session terminated)
                }
            }
            Err(e) => {
                let _ = tx.send(Err(e));
                break;
            }
        }
    });
    rx
}

/// Pump thread: routes every helper reply by reqId — blocks are re-emitted as
/// `plughost://<id>/block` events, handshake replies go to their waiter, and
/// an `error` frame or pipe death fails the session (status event + kill).
fn spawn_pump(
    app: tauri::AppHandle,
    sessions: LiveSessions,
    session: Arc<LiveSession>,
    rx: mpsc::Receiver<Result<(Value, Vec<u8>), String>>,
) {
    std::thread::spawn(move || loop {
        match rx.recv() {
            Ok(Ok((reply, binary))) => {
                if handle_frame(&app, &sessions, &session, reply, binary) {
                    break; // session failed; child already killed by fail_session
                }
            }
            Ok(Err(e)) => {
                if !session.closed.load(Ordering::SeqCst) {
                    fail_session(
                        &app,
                        &sessions,
                        &session,
                        format!("the plugin helper sent an unreadable frame: {e}"),
                    );
                }
                break;
            }
            Err(_) => {
                if !session.closed.load(Ordering::SeqCst) {
                    let tail = session.stderr_last_line();
                    fail_session(
                        &app,
                        &sessions,
                        &session,
                        format!(
                            "the plugin helper exited{}",
                            if tail.is_empty() {
                                String::new()
                            } else {
                                format!(": {tail}")
                            }
                        ),
                    );
                }
                break;
            }
        }
    });
}

/// Returns true when the session died (pump should stop).
fn handle_frame(
    app: &tauri::AppHandle,
    sessions: &LiveSessions,
    session: &Arc<LiveSession>,
    reply: Value,
    binary: Vec<u8>,
) -> bool {
    let req_id = reply.get("reqId").and_then(Value::as_u64);
    if reply.get("type").and_then(Value::as_str) == Some("error") {
        let message = reply
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("the plugin reported an error")
            .to_string();
        if let Some(id) = req_id {
            if let Some(Pending::Control(tx)) = session.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id) {
                let _ = tx.send(Err(HelperFailure::new("plugin", message.clone())));
                // The waiter (open/warmup) will terminate the session itself;
                // still fail loudly so the worklet hears about it.
                fail_session(app, sessions, session, message);
                return true;
            }
        }
        fail_session(app, sessions, session, message);
        return true;
    }

    let pending = req_id.and_then(|id| session.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id));
    match pending {
        Some(Pending::Block { epoch, seq, started }) => handle_block_reply(app, sessions, session, epoch, seq, started, binary),
        Some(Pending::Control(tx)) => {
            let _ = tx.send(Ok((reply, binary)));
            false
        }
        // Swallowed (`reset`/`close` replies) and unsolicited frames alike:
        // Electron's HelperProcess emits unsolicited frames as "event"s; a
        // live block reply is none of those, so ignoring is correct here.
        Some(Pending::Swallow) | None => false,
    }
}

/// Validates one processed block and emits it (or fails the session).
/// Returns true when the session died.
fn handle_block_reply(
    app: &tauri::AppHandle,
    sessions: &LiveSessions,
    session: &Arc<LiveSession>,
    epoch: u32,
    seq: u32,
    started: Instant,
    binary: Vec<u8>,
) -> bool {
    let current = *session.epoch.lock().unwrap_or_else(|p| p.into_inner());
    if current != Some(epoch) || session.closed.load(Ordering::SeqCst) || session.failure_reason().is_some() {
        session.stale_dropped.fetch_add(1, Ordering::SeqCst);
        return false; // stale (old epoch / idle / torn down): drop, as LiveChain does
    }
    let expected = session.expected_block_bytes();
    if binary.len() != expected {
        fail_session(
            app,
            sessions,
            session,
            format!(
                "the plugin returned {} samples for a {} x {} block",
                binary.len() / 4,
                session.channels,
                session.block_frames
            ),
        );
        return true;
    }
    session.blocks_out.fetch_add(1, Ordering::SeqCst);
    {
        let mut rtts = session.rtts.lock().unwrap_or_else(|p| p.into_inner());
        rtts.push(started.elapsed().as_secs_f64() * 1000.0);
        if rtts.len() > RTT_WINDOW {
            rtts.remove(0);
        }
    }
    let _ = app.emit(
        &format!("plughost://{}/block", session.session_id),
        LiveBlockEvent {
            epoch,
            seq,
            frames: session.block_frames,
            data_base64: base64_encode(&binary),
        },
    );
    false
}

// ---------------------------------------------------------------------------
// Open (Electron LiveInsertService.open + LiveChain.open, single plugin)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlughostLiveRoundTrip {
    pub p50: f64,
    pub p95: f64,
    pub max: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlughostLiveOpenResult {
    /// True only when the helper opened and warmed up.
    pub available: bool,
    /// `None` on success; `"unavailable"` = no helper binary (bypass); other
    /// kinds mirror HelperFailure ("spawn"/"timeout"/"protocol"/"plugin"/…).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub plugin_path: String,
    pub plugin_latency_frames: u64,
    pub per_plugin_latency_frames: Vec<u64>,
    pub prefill_blocks: u64,
    pub block_frames: usize,
    pub round_trip_ms: PlughostLiveRoundTrip,
}

fn live_failure(
    kind: &str,
    message: String,
    session_id: Option<String>,
    plugin_path: &str,
) -> PlughostLiveOpenResult {
    PlughostLiveOpenResult {
        available: false,
        error: Some(kind.to_string()),
        message: Some(message),
        session_id,
        pid: None,
        plugin_path: plugin_path.to_string(),
        plugin_latency_frames: 0,
        per_plugin_latency_frames: Vec::new(),
        prefill_blocks: 0,
        block_frames: 0,
        round_trip_ms: PlughostLiveRoundTrip::default(),
    }
}

fn sanitize_latency(raw: f64, sample_rate: u32) -> u64 {
    if !raw.is_finite() {
        return 0;
    }
    let max = (MAX_LATENCY_SECONDS * f64::from(sample_rate)).floor();
    raw.round().clamp(0.0, max) as u64
}

/// Nearest-rank percentile (core `percentile`).
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((p * sorted.len() as f64).ceil() as usize).saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

fn summarize_rtt(values: &[f64]) -> PlughostLiveRoundTrip {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    PlughostLiveRoundTrip {
        p50: percentile(&sorted, 0.5),
        p95: percentile(&sorted, 0.95),
        max: sorted.last().copied().unwrap_or(0.0),
    }
}

/// Core `prefillBlocksForRoundTrip` (headroom 1, min transport 20 ms).
fn prefill_blocks_for_round_trip(round_trip_ms: f64, block_frames: usize, sample_rate: u32) -> u64 {
    let block_ms = (block_frames as f64 / f64::from(sample_rate.max(1))) * 1000.0;
    let measured = (round_trip_ms.max(0.0) / block_ms).ceil() as i64 + 1 + 1;
    let floor = (MIN_TRANSPORT_MS / block_ms).ceil() as i64;
    measured.max(floor).clamp(MIN_PREFILL_BLOCKS, MAX_PREFILL_BLOCKS) as u64
}

/// Session ids double as Tauri event-name segments (`plughost://<id>/block`),
/// so they must stay path-safe (Electron uses `live-<uuid>`).
fn is_valid_session_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id.len() <= 100
        && session_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Blocking open body (hello + open + warmup), run via `spawn_blocking` so the
/// UI thread never waits on a plugin that is slow to load.
#[allow(clippy::too_many_arguments)]
fn open_blocking(
    app: tauri::AppHandle,
    sessions: LiveSessions,
    session_id: String,
    plugin_path: Option<String>,
    plugin_id: Option<String>,
    plugin_state: Option<String>,
    values: Option<HashMap<String, f64>>,
    sample_rate: Option<u32>,
    block_frames: Option<usize>,
    channels: Option<usize>,
) -> PlughostLiveOpenResult {
    let reported_path = plugin_path.clone().unwrap_or_default();
    let sid = Some(session_id.clone());
    let fail = |kind: &str, message: String| live_failure(kind, message, sid.clone(), &reported_path);

    if !is_valid_session_id(&session_id) {
        return fail("failed", "sessionId must be 1-100 chars of [A-Za-z0-9._-]".to_string());
    }
    let sample_rate = sample_rate.unwrap_or(48_000);
    let block_frames = block_frames.unwrap_or(256);
    let channels = channels.unwrap_or(2);
    if !(8_000..=384_000).contains(&sample_rate) {
        return fail("failed", format!("sampleRate {sample_rate} is outside 8000..=384000"));
    }
    if !matches!(block_frames, 128 | 256 | 512) {
        return fail("failed", format!("blockFrames {block_frames} is not one of 128/256/512"));
    }
    if !(1..=16).contains(&channels) {
        return fail("failed", format!("channels {channels} is outside 1..=16"));
    }
    let resolved_id = plugin_id.filter(|id| !id.is_empty());
    let resolved_path = plugin_path.filter(|p| !p.is_empty());
    if resolved_id.is_none() && resolved_path.is_none() {
        return fail("failed", "live open needs a pluginPath or a pluginId".to_string());
    }

    // Re-opening a session id replaces it (LiveInsertService.open closes first).
    let replaced = sessions
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&session_id);
    if let Some(old) = replaced {
        terminate_session(&old, false);
    }
    {
        let map = sessions.lock().unwrap_or_else(|p| p.into_inner());
        if map.len() >= MAX_LIVE_SESSIONS {
            return fail(
                "unavailable",
                format!("at most {MAX_LIVE_SESSIONS} racks can play live at once"),
            );
        }
    }

    let helper_path = match resolve_vst3host_path(Some(&app)) {
        Some(path) => path,
        None => return fail("unavailable", "no plugin helper is available in this build".to_string()),
    };
    let spawned = match spawn_helper(&helper_path) {
        Ok(spawned) => spawned,
        Err(f) => return fail(f.kind, f.message),
    };
    let pid = spawned.child.id();
    let session = Arc::new(LiveSession {
        session_id: session_id.clone(),
        child: Mutex::new(spawned.child),
        stdin: Mutex::new(spawned.stdin),
        pending: Mutex::new(HashMap::new()),
        next_req_id: AtomicU64::new(1),
        epoch: Mutex::new(None),
        dirty: AtomicBool::new(false),
        closed: AtomicBool::new(false),
        failed: Mutex::new(None),
        blocks_in: AtomicU64::new(0),
        blocks_out: AtomicU64::new(0),
        dropped: AtomicU64::new(0),
        stale_dropped: AtomicU64::new(0),
        rtts: Mutex::new(Vec::new()),
        stderr_tail: spawned.stderr_tail,
        params: Mutex::new(json!(values.clone().unwrap_or_default())),
        channels,
        block_frames,
    });
    // Register before the handshake so the pump can clean up after itself.
    sessions
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(session_id.clone(), Arc::clone(&session));
    let rx = spawn_reader(spawned.stdout);
    spawn_pump(app.clone(), Arc::clone(&sessions), Arc::clone(&session), rx);

    let handshake = (|| -> Result<u64, HelperFailure> {
        session.control_request(json!({ "type": "hello" }), &[], HELLO_TIMEOUT)?;
        let mut open = json!({
            "type": "open",
            "id": resolved_id.as_deref().unwrap_or(""),
            "sampleRate": sample_rate,
            "channels": channels,
            "maxBlock": block_frames,
            "realtime": true,
            "params": values.unwrap_or_default(),
        });
        if let Some(obj) = open.as_object_mut() {
            if let Some(path) = resolved_path.as_deref() {
                obj.insert("path".to_string(), json!(path));
            }
            if let Some(state) = plugin_state.as_deref() {
                if !state.is_empty() {
                    obj.insert("state".to_string(), json!(state));
                }
            }
        }
        let (opened, _) = session.control_request(open, &[], OPEN_TIMEOUT)?;
        Ok(sanitize_latency(
            opened.get("latencySamples").and_then(Value::as_f64).unwrap_or(0.0),
            sample_rate,
        ))
    })();
    let plugin_latency = match handshake {
        Ok(latency) => latency,
        Err(f) => {
            remove_session(&sessions, &session);
            terminate_session(&session, false);
            return fail(f.kind, f.message);
        }
    };

    // Warmup: silent blocks through the helper, as LiveChain.open measures.
    let silence = vec![0u8; session.expected_block_bytes()];
    let mut rtts: Vec<f64> = Vec::new();
    for i in 0..WARMUP_BLOCKS {
        let started = Instant::now();
        let reply = session.control_request(
            json!({ "type": "block", "frames": block_frames, "params": {} }),
            &silence,
            BLOCK_TIMEOUT,
        );
        match reply {
            Ok((_, binary)) if binary.len() == silence.len() => {
                if i >= WARMUP_MEASURE_FROM {
                    rtts.push(started.elapsed().as_secs_f64() * 1000.0);
                }
            }
            Ok((_, binary)) => {
                let f = HelperFailure::new(
                    "plugin",
                    format!(
                        "the plugin returned {} samples for a {channels} x {block_frames} block",
                        binary.len() / 4
                    ),
                );
                remove_session(&sessions, &session);
                terminate_session(&session, false);
                return fail(f.kind, f.message);
            }
            Err(f) => {
                remove_session(&sessions, &session);
                terminate_session(&session, false);
                return fail(f.kind, f.message);
            }
        }
    }

    let round_trip = summarize_rtt(&rtts);
    let prefill = prefill_blocks_for_round_trip(round_trip.p95, block_frames, sample_rate);
    PlughostLiveOpenResult {
        available: true,
        error: None,
        message: None,
        session_id: sid.clone(),
        pid: Some(pid),
        plugin_path: reported_path,
        plugin_latency_frames: plugin_latency,
        per_plugin_latency_frames: vec![plugin_latency],
        prefill_blocks: prefill,
        block_frames,
        round_trip_ms: round_trip,
    }
}

fn remove_session(sessions: &LiveSessions, session: &Arc<LiveSession>) {
    let mut map = sessions.lock().unwrap_or_else(|p| p.into_inner());
    let is_ours = map.get(&session.session_id).is_some_and(|s| Arc::ptr_eq(s, session));
    if is_ours {
        map.remove(&session.session_id);
    }
}

/// Opens one live-insert session in a fresh `serve` helper (see module docs).
/// `invoke('plughost_live_open', { sessionId, pluginPath?, pluginId?, ... })`.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // flat IPC payload plus injected AppHandle/State; forwards 1:1 to open_blocking (already allowed)
pub async fn plughost_live_open(
    app: tauri::AppHandle,
    sessions: tauri::State<'_, PlughostLiveState>,
    session_id: String,
    plugin_path: Option<String>,
    plugin_id: Option<String>,
    plugin_state: Option<String>,
    values: Option<HashMap<String, f64>>,
    sample_rate: Option<u32>,
    block_frames: Option<usize>,
    channels: Option<usize>,
) -> Result<PlughostLiveOpenResult, String> {
    let sessions = Arc::clone(&sessions.sessions);
    let sid_for_fail = session_id.clone();
    let path_for_fail = plugin_path.clone().unwrap_or_default();
    match tauri::async_runtime::spawn_blocking(move || {
        open_blocking(
            app, sessions, session_id, plugin_path, plugin_id, plugin_state, values, sample_rate,
            block_frames, channels,
        )
    })
    .await
    {
        Ok(result) => Ok(result),
        Err(e) => Ok(live_failure(
            "failed",
            format!("the live open task failed: {e}"),
            Some(sid_for_fail),
            &path_for_fail,
        )),
    }
}

// ---------------------------------------------------------------------------
// Send / close
// ---------------------------------------------------------------------------

enum Envelope {
    Block { epoch: u32, seq: u32, audio: Vec<u8> },
    Epoch { epoch: u32 },
    Idle,
}

fn decode_envelope(bytes: &[u8]) -> Result<Envelope, String> {
    let kind = *bytes.first().ok_or_else(|| "empty live chunk".to_string())?;
    let u32_at = |offset: usize| -> Result<u32, String> {
        bytes
            .get(offset..offset + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
            .ok_or_else(|| "live chunk is truncated".to_string())
    };
    match kind {
        KIND_BLOCK => {
            let epoch = u32_at(1)?;
            let seq = u32_at(5)?;
            let audio = bytes.get(9..).ok_or_else(|| "live block has no audio".to_string())?;
            if audio.is_empty() || audio.len() % 4 != 0 {
                return Err(format!("live block audio is {} bytes; not a whole number of float32 samples", audio.len()));
            }
            Ok(Envelope::Block {
                epoch,
                seq,
                audio: audio.to_vec(),
            })
        }
        // seconds (f64 at offset 5) is advisory for the Rust side: automation
        // lanes are not evaluated in this stub (see Known gaps), so only the
        // epoch itself drives the reset/stale-drop behaviour.
        KIND_EPOCH => Ok(Envelope::Epoch { epoch: u32_at(1)? }),
        KIND_IDLE => Ok(Envelope::Idle),
        other => Err(format!("unknown live chunk kind {other}")),
    }
}

/// Sends one envelope (audio block / epoch / idle) to a live session's helper.
/// `invoke('plughost_live_send', { sessionId, chunkBase64 })`.
#[tauri::command]
pub fn plughost_live_send(
    sessions: tauri::State<'_, PlughostLiveState>,
    session_id: String,
    chunk_base64: String,
) -> Result<(), String> {
    let session = {
        let map = sessions.sessions.lock().unwrap_or_else(|p| p.into_inner());
        map.get(&session_id).map(Arc::clone)
    };
    let session = match session {
        Some(session) => session,
        None => return Err(format!("no live plugin session \"{session_id}\"")),
    };
    if let Some(reason) = session.failure_reason() {
        return Err(reason);
    }
    if session.closed.load(Ordering::SeqCst) {
        return Err("the live plugin session is closed".to_string());
    }
    let bytes = base64_decode(&chunk_base64)?;
    match decode_envelope(&bytes)? {
        Envelope::Block { epoch, seq, audio } => {
            let current = *session.epoch.lock().unwrap_or_else(|p| p.into_inner());
            if current != Some(epoch) {
                session.stale_dropped.fetch_add(1, Ordering::SeqCst);
                return Ok(()); // stale/idle: LiveChain drops these too
            }
            let expected = session.expected_block_bytes();
            if audio.len() != expected {
                return Err(format!(
                    "live block is {} bytes; expected {expected} ({} channels x {} frames)",
                    audio.len(),
                    session.channels,
                    session.block_frames
                ));
            }
            let frames = session.block_frames;
            let req_id = session.alloc_req_id();
            session
                .pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(req_id, Pending::Block { epoch, seq, started: Instant::now() });
            let params = session.params.lock().unwrap_or_else(|p| p.into_inner()).clone();
            let message = json!({ "type": "block", "reqId": req_id, "frames": frames, "params": params });
            if let Err(f) = session.write_frame(&message, &audio) {
                session.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&req_id);
                return Err(f.message);
            }
            session.blocks_in.fetch_add(1, Ordering::SeqCst);
            session.dirty.store(true, Ordering::SeqCst);
            Ok(())
        }
        Envelope::Epoch { epoch } => {
            let previous = {
                let mut current = session.epoch.lock().unwrap_or_else(|p| p.into_inner());
                let previous = *current;
                *current = Some(epoch);
                previous
            };
            if previous != Some(epoch) && session.dirty.swap(false, Ordering::SeqCst) {
                // The playhead moved after streaming: silence plugin history,
                // as LiveChain.flush() does on epoch change. Fire-and-forget;
                // the reply is swallowed by the pump.
                let req_id = session.alloc_req_id();
                session
                    .pending
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(req_id, Pending::Swallow);
                let message = json!({ "type": "reset", "reqId": req_id });
                if let Err(f) = session.write_frame(&message, &[]) {
                    session.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&req_id);
                    return Err(f.message);
                }
            }
            Ok(())
        }
        Envelope::Idle => {
            let mut current = session.epoch.lock().unwrap_or_else(|p| p.into_inner());
            *current = None;
            Ok(())
        }
    }
}

/// Closes a live session: best-effort `close` frame, then kill + reap the
/// helper (Electron `LiveInsertService.close` / `LiveChain.dispose`).
/// `invoke('plughost_live_close', { sessionId })` -> whether it existed.
#[tauri::command]
pub fn plughost_live_close(sessions: tauri::State<'_, PlughostLiveState>, session_id: String) -> bool {
    let session = {
        let mut map = sessions.sessions.lock().unwrap_or_else(|p| p.into_inner());
        map.remove(&session_id)
    };
    match session {
        Some(session) => {
            terminate_session(&session, true);
            true
        }
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Stats
// ---------------------------------------------------------------------------

/// Electron `LiveChainStats` as declared for the frontend (`liveStats` in
/// `global.d.ts`): live-traffic counters plus the send-to-reply round-trip
/// summary, the failure reason (if any), and the helper pid(s) — one helper
/// per session on this path. Electron's wire shape also carries `queued`;
/// it is omitted here because the declared frontend type does not include
/// it and this no-queue path would always report 0 (see module docs).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlughostLiveStats {
    pub blocks_in: u64,
    pub blocks_out: u64,
    pub dropped: u64,
    pub stale_dropped: u64,
    pub round_trip_ms: PlughostLiveRoundTrip,
    pub failed: Option<String>,
    pub pids: Vec<u32>,
}

/// Returns a live session's stats, or `None` (JSON `null`, as Electron's
/// `live?.stats(...) ?? null`) when no such session exists.
/// `invoke('plughost_live_stats', { sessionId })`.
#[tauri::command]
pub fn plughost_live_stats(sessions: tauri::State<'_, PlughostLiveState>, session_id: String) -> Option<PlughostLiveStats> {
    let session = {
        let map = sessions.sessions.lock().unwrap_or_else(|p| p.into_inner());
        map.get(&session_id).map(Arc::clone)
    }?;
    let pid = session.child.lock().unwrap_or_else(|p| p.into_inner()).id();
    let rtts = {
        let guard = session.rtts.lock().unwrap_or_else(|p| p.into_inner());
        guard.clone()
    };
    Some(PlughostLiveStats {
        blocks_in: session.blocks_in.load(Ordering::SeqCst),
        blocks_out: session.blocks_out.load(Ordering::SeqCst),
        dropped: session.dropped.load(Ordering::SeqCst),
        stale_dropped: session.stale_dropped.load(Ordering::SeqCst),
        round_trip_ms: summarize_rtt(&rtts),
        failed: session.failure_reason(),
        pids: vec![pid],
    })
}

// ---------------------------------------------------------------------------
// Live set (Electron `liveSet` -> `LiveInsertService.setValues`)
// ---------------------------------------------------------------------------

/// Stores new parameter values for a live session's plugin. Electron has no
/// set-params ORPH frame: `LiveChain.setValues` only merges into the stage's
/// base values, and the next `block` request carries them in `params` — this
/// mirrors that by merging into the session's stored params, which every
/// subsequent block frame in `plughost_live_send` then sends. Automation
/// lanes are not evaluated on this path (see module docs), so only direct
/// values apply. Returns whether a live session with that id exists, the
/// Electron `liveSet` boolean (`false` for an unknown/failed/closed session
/// or a non-object `params`).
/// `invoke('plughost_live_set', { sessionId, params })`.
#[tauri::command]
pub fn plughost_live_set(
    sessions: tauri::State<'_, PlughostLiveState>,
    session_id: String,
    params: Value,
) -> bool {
    let session = {
        let map = sessions.sessions.lock().unwrap_or_else(|p| p.into_inner());
        map.get(&session_id).map(Arc::clone)
    };
    let session = match session {
        Some(session) => session,
        None => return false,
    };
    if session.closed.load(Ordering::SeqCst) || session.failure_reason().is_some() {
        return false;
    }
    let incoming = match params.as_object() {
        Some(object) => object.clone(),
        None => return false,
    };
    let mut stored = session.params.lock().unwrap_or_else(|p| p.into_inner());
    if stored.as_object().is_none() {
        *stored = json!({});
    }
    if let Some(object) = stored.as_object_mut() {
        for (key, value) in incoming {
            // The helper's `params` is a values record: keep finite numbers
            // only (Electron's IPC schema is `Record<string, number>`).
            if value.as_f64().is_some_and(|n| n.is_finite()) {
                object.insert(key, value);
            }
        }
    }
    true
}
