//! Minimal Rust MCP loopback server for the native editor (port of the
//! desktop-tauri `src-tauri/src/mcp.rs` transport, minus the renderer
//! bridge). No new dependencies: plain HTTP/1.1 on a `std::net::TcpListener`
//! accept thread using the crate's existing `serde_json`.
//!
//! Wiring (integration agent: add these names there, do not edit here):
//! ```ignore
//! // src/lib.rs:
//! pub mod mcp_server;
//! // at app startup (None = bind/local_addr failed, already logged;
//! // continue without MCP):
//! let mcp_state = std::sync::Arc::new(std::sync::Mutex::new(
//!     mcp_server::NativeMcpState::new(env!("CARGO_PKG_VERSION"), "welcome")));
//! let _ = mcp_server::start_native_mcp(std::sync::Arc::clone(&mcp_state));
//! // the app keeps the snapshot fresh by locking and assigning fields, e.g.
//! // `state.route = "editor".into(); state.playhead_sec = 12.5;`
//! // `state.duration_sec = 60.0;`
//! // `state.selected_clip_label = Some("Intro".into());`
//! // Applying queued MCP mutations is deferred app wiring (integrator:
//! // change `update_mcp` from `&self` to `&mut self`, then drain there
//! // before the existing mirror lines above):
//! // let actions = {
//! //     let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
//! //     guard.take_pending_actions()
//! // };
//! // for action in actions {
//! //     match action {
//! //         mcp_server::PendingAction::Seek { position_sec } => {
//! //             self.transport.seek(position_sec)
//! //         }
//! //         mcp_server::PendingAction::SelectClip { label } => {
//! //             // select the clip whose label == label
//! //         }
//! //     }
//! // }
//! ```
//!
//! Transport contract (mirrors desktop-tauri `mcp.rs` / Electron
//! `http-server.ts`):
//! - binds `127.0.0.1:0` (loopback only, ephemeral port); `start_native_mcp`
//!   returns `None` gracefully if the bind or `local_addr` lookup fails.
//! - `POST /mcp` only (405 otherwise), `Authorization: Bearer <token>`
//!   checked with a constant-time compare (401 otherwise). The checks run
//!   in desktop-tauri order: method, then bearer token, then path (404).
//! - endpoint descriptor written atomically (temp file + rename, mode 0600
//!   on unix) to `~/.openreel/mcp-endpoint.json` as `{url, port, token}` —
//!   the same file the stdio shim reads; `OPENREEL_MCP_ENDPOINT_FILE`
//!   overrides the path, as in Electron `shared/mcp.ts` and desktop-tauri.
//!   Write failures are logged and non-fatal (the server still runs).
//!
//! JSON-RPC surface: `initialize`, `notifications/initialized` +
//! `notifications/cancelled` (202 empty), `ping`, `tools/list`,
//! `tools/call`; anything else is `-32601` (unknown notifications are
//! dropped with 202). Batch arrays are handled sequentially, as in
//! desktop-tauri. `tools/call` is served in-process from the
//! [`NativeMcpState`] snapshot: `get_app_state`, `get_timeline_state`
//! and `get_selected_clip` are read-only reports. `seek` validates and
//! clamps its target, then queues a [`PendingAction::Seek`] into the
//! live state (connection threads re-take the shared `Mutex` briefly
//! for this; snapshot clones are read views and are never mutated).
//! The queue lives inside [`NativeMcpState::pending`] under that same
//! lock, is capped at [`MAX_PENDING_ACTIONS`] (oldest evicted), and is
//! consumed FIFO via [`NativeMcpState::take_pending_actions`]. The
//! result reports `applied: false` honestly — the seek has not moved
//! the playhead yet — plus `queued: true` and `pendingActions` (queue
//! depth after queueing), because the app only applies it when it
//! drains the queue in `update_mcp` (deferred `app.rs` wiring, see the
//! wiring note above; until then the app's per-frame re-mirror of its
//! transport playhead rightly keeps winning). Results are returned as both
//! text content and `structuredContent`. Registered-but-unimplemented
//! names return an `UNSUPPORTED` tool error; unregistered names a
//! `NOT_FOUND` tool error (tool failures are MCP tool results, not
//! JSON-RPC errors, matching the desktop bridge's `thrownToToolResult`
//! convention).
//!
//! Token caveat: the bearer token is 32 bytes hex-encoded (64 lowercase
//! hex chars) derived from a non-cryptographic xorshift64* hash of the
//! current time in nanoseconds, the pid and a process counter — the same
//! fallback desktop-tauri `mcp.rs` uses where no std CSPRNG exists. It is
//! NOT cryptographically secure: the seed space is small and guessable by
//! a same-user attacker who knows roughly when the app started. Loopback
//! binding plus the 0600 endpoint file are the mitigations. TODO: replace
//! with the `getrandom` crate (32 bytes, hex) on all platforms.
//!
//! Gaps vs desktop-tauri `mcp.rs` (intentional, tracked for follow-up):
//! - No renderer bridge: desktop-tauri forwards every `tools/call` to the
//!   webview (`mcp://tool-call` + `mcp_respond`, 120 s wait, readiness
//!   queue); this host answers the default tools directly from the
//!   [`NativeMcpState`] snapshot and has no other tool handlers yet. The
//!   499-tool registry arrives in later waves; `tools/list` here serves
//!   whatever names/descriptions the app has registered in
//!   [`NativeMcpState::tools`] (default: `get_app_state`,
//!   `get_timeline_state`, `get_selected_clip`, `seek`), with the same
//!   permissive generic `inputSchema` as desktop-tauri's static listing.
//!   No `annotations` / `_meta`.
//! - No token rotation, status query, or stop function (desktop-tauri
//!   `mcp_rotate_token` / `mcp_get_status` / `stop_mcp_server`): the token
//!   and listener live for the process; calling `start_native_mcp` twice
//!   binds a second listener and rewrites the endpoint file (last wins).
//! - No protocol-version negotiation: `initialize` always answers
//!   `2025-11-25`, exactly like desktop-tauri (Electron negotiates down).
//! - `instructions` is a short string, not the full Electron
//!   `MCP_INSTRUCTIONS` text (desktop-tauri does the same).
//! - No client tracking, confirmation policy, path guard, or watch-folder
//!   origin bypass; chunked `Transfer-Encoding` requests are rejected
//!   (400), clients must send `Content-Length` — all as in desktop-tauri.
//! - Body cap mirrors Electron/desktop-tauri: 4 MiB.

use std::collections::{HashMap, VecDeque};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

/// JSON-RPC path clients POST to (Electron `MCP_PROTOCOL_PATH`).
pub const MCP_PROTOCOL_PATH: &str = "/mcp";
/// Newest MCP revision answered by `initialize`.
pub const MCP_PROTOCOL_VERSION: &str = "2025-11-25";
/// `serverInfo.name` reported by `initialize`.
pub const SERVER_NAME: &str = "openeditor-native";
/// `serverInfo.version` reported by `initialize`. Keep in sync with the
/// `openeditor-native` package version in `Cargo.toml` (2.0.2).
pub const SERVER_VERSION: &str = "2.0.2";

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Lock recovering from poisoning: app state must stay usable even if a
/// connection thread panicked while holding it (desktop-tauri `lock()`).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------

/// One entry in the `tools/list` registry served by this host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeToolInfo {
    pub name: String,
    pub description: String,
}

impl NativeToolInfo {
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
        }
    }
}

/// Tool names/descriptions registered by default: the tools this minimal
/// host actually implements in-process. Later waves replace/extend this
/// with the full editor tool registry.
pub fn default_tools() -> Vec<NativeToolInfo> {
    vec![
        NativeToolInfo::new(
            "get_app_state",
            "Report what the native editor is doing right now, without needing \
             its window: appVersion, route, projectOpen/projectName, \
             playheadSec, durationSec and selectedClipLabel. Read-only; \
             works with no project open.",
        ),
        NativeToolInfo::new(
            "get_timeline_state",
            "Report the timeline position from the native editor snapshot: \
             playheadSec and durationSec. Read-only; durationSec is 0 when \
             no timeline duration has been reported.",
        ),
        NativeToolInfo::new(
            "get_selected_clip",
            "Report the currently selected clip from the native editor \
             snapshot: selected (bool) and selectedClipLabel (null when \
             nothing is selected). Read-only.",
        ),
        NativeToolInfo::new(
            "seek",
            "Queue a seek of the native editor playhead: pass \
             positionSec (seconds). The target is clamped to \
             [0, durationSec] when a duration is known, queued for the \
             editor to apply, and reported as targetSec with queued \
             true (applied is false until the editor drains it).",
        ),
    ]
}

/// A mutation requested over MCP, queued in [`NativeMcpState::pending`]
/// for the app to drain and apply (see the module docs). `Seek` is
/// produced by the `seek` tool via [`NativeMcpState::queue_seek`];
/// `SelectClip` is queued via [`NativeMcpState::queue_select_clip`] and
/// has no tool yet (reserved for a future selection tool).
#[derive(Clone, Debug, PartialEq)]
pub enum PendingAction {
    /// Move the editor playhead to `position_sec` (already clamped).
    Seek { position_sec: f64 },
    /// Select the clip carrying `label`.
    SelectClip { label: String },
}

/// Maximum number of [`PendingAction`]s held in [`NativeMcpState::pending`]:
/// queuing onto a full queue evicts the oldest action (drop-oldest), so
/// the most recent requests survive a stalled or absent app drain.
pub const MAX_PENDING_ACTIONS: usize = 64;

/// Snapshot of app state the MCP host reads (per request, under the lock)
/// and the app writes (under the same lock) as it runs. All fields are
/// public so the app can assign them directly.
#[derive(Clone, Debug, PartialEq)]
pub struct NativeMcpState {
    pub app_version: String,
    pub route: String,
    pub project_name: Option<String>,
    pub playhead_sec: f64,
    /// Timeline duration in seconds (`0.0` = unknown/not reported);
    /// `get_timeline_state` reports it and `seek` clamps against it.
    pub duration_sec: f64,
    /// Label of the currently selected clip (`None` = nothing selected);
    /// `get_selected_clip` reports it.
    pub selected_clip_label: Option<String>,
    /// FIFO queue of MCP mutation requests awaiting the app drain
    /// ([`NativeMcpState::take_pending_actions`]); capped at
    /// [`MAX_PENDING_ACTIONS`], oldest dropped first. Lives inside the
    /// shared `Mutex`, so queuing (connection threads) and draining
    /// (app thread) are serialized by that lock.
    pub pending: VecDeque<PendingAction>,
    /// Registry served by `tools/list` (`name` + `description` per tool).
    pub tools: Vec<NativeToolInfo>,
}

impl NativeMcpState {
    pub fn new(app_version: impl Into<String>, route: impl Into<String>) -> Self {
        Self {
            app_version: app_version.into(),
            route: route.into(),
            project_name: None,
            playhead_sec: 0.0,
            duration_sec: 0.0,
            selected_clip_label: None,
            pending: VecDeque::new(),
            tools: default_tools(),
        }
    }

    /// Register (or update the description of) a tool in the `tools/list`
    /// registry. Registration alone does not implement the tool: only the
    /// default tools (`get_app_state`, `get_timeline_state`,
    /// `get_selected_clip`, `seek`) have handlers in this minimal host.
    pub fn register_tool(&mut self, name: impl Into<String>, description: impl Into<String>) {
        let name = name.into();
        let description = description.into();
        if let Some(existing) = self.tools.iter_mut().find(|tool| tool.name == name) {
            existing.description = description;
        } else {
            self.tools.push(NativeToolInfo { name, description });
        }
    }

    /// Append `action` to the FIFO pending queue, enforcing
    /// [`MAX_PENDING_ACTIONS`]: when the queue is full the oldest
    /// action is dropped (evicted) so the newest
    /// [`MAX_PENDING_ACTIONS`] requests are always retained.
    /// Low-level primitive behind [`Self::queue_seek`] /
    /// [`Self::queue_select_clip`]; a raw `Seek` queued this way is
    /// NOT sanitized — prefer `queue_seek`.
    pub fn queue_action(&mut self, action: PendingAction) {
        while self.pending.len() >= MAX_PENDING_ACTIONS {
            self.pending.pop_front();
        }
        self.pending.push_back(action);
    }

    /// Queue a playhead seek to `sec` for the app to apply on its next
    /// drain (see the module docs). Sanitizes like the `seek` tool:
    /// non-finite values queue nothing and return `None`; finite
    /// values are clamped to `[0, duration_sec]` when a positive
    /// duration is known, else to `>= 0`. Returns the clamped value
    /// actually queued (the tool result's `targetSec`).
    pub fn queue_seek(&mut self, sec: f64) -> Option<f64> {
        if !sec.is_finite() {
            return None;
        }
        let clamped = clamp_seek_target(self, sec);
        self.queue_action(PendingAction::Seek {
            position_sec: clamped,
        });
        Some(clamped)
    }

    /// Queue a clip-selection request by label (stored trimmed;
    /// empty or whitespace-only labels queue nothing, return `false`).
    pub fn queue_select_clip(&mut self, label: impl Into<String>) -> bool {
        let label = label.into();
        let trimmed = label.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.queue_action(PendingAction::SelectClip {
            label: trimmed.to_string(),
        });
        true
    }

    /// Number of queued actions awaiting [`Self::take_pending_actions`].
    pub fn pending_action_count(&self) -> usize {
        self.pending.len()
    }

    /// Drain all queued actions in FIFO order, leaving the queue
    /// empty. This is the app-side consumption point: the integrator
    /// calls it from `update_mcp` under the `Mutex` lock and applies
    /// each [`PendingAction`] to the transport (see the module docs).
    pub fn take_pending_actions(&mut self) -> Vec<PendingAction> {
        self.pending.drain(..).collect()
    }
}

impl Default for NativeMcpState {
    fn default() -> Self {
        Self {
            app_version: SERVER_VERSION.to_string(),
            route: "welcome".to_string(),
            project_name: None,
            playhead_sec: 0.0,
            duration_sec: 0.0,
            selected_clip_label: None,
            pending: VecDeque::new(),
            tools: default_tools(),
        }
    }
}

// ---------------------------------------------------------------------------
// Token generation
// ---------------------------------------------------------------------------

/// 64-char lowercase hex token (32 bytes hex-encoded), like the desktop
/// `randomBytes(32).toString("hex")`.
///
/// NOT cryptographically secure: xorshift64* seeded from `nanos ^ pid ^
/// counter` (see the module docs). Split out as a pure function of its
/// seed material so tests can pin determinism/sensitivity without clocks.
fn token_from_material(nanos: u64, pid: u32, counter: u64) -> String {
    let mut x = nanos
        ^ (pid as u64).rotate_left(32)
        ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    if x == 0 {
        x = 0x2545_F491_4F6C_DD1D;
    }
    let mut hex = String::with_capacity(64);
    for _ in 0..4 {
        // xorshift64*
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        let value = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        hex.push_str(&format!("{value:016x}"));
    }
    hex
}

fn generate_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let counter = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
    token_from_material(nanos, process::id(), counter)
}

// ---------------------------------------------------------------------------
// Endpoint file (`~/.openreel/mcp-endpoint.json`)
// ---------------------------------------------------------------------------

fn endpoint_file_path() -> PathBuf {
    if let Ok(override_path) = env::var("OPENREEL_MCP_ENDPOINT_FILE") {
        if !override_path.trim().is_empty() {
            return PathBuf::from(override_path);
        }
    }
    let home = env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| env::var_os("USERPROFILE").filter(|v| !v.is_empty()));
    match home {
        Some(home) => PathBuf::from(home)
            .join(".openreel")
            .join("mcp-endpoint.json"),
        None => PathBuf::from(".openreel").join("mcp-endpoint.json"),
    }
}

pub fn endpoint_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}{MCP_PROTOCOL_PATH}")
}

/// Atomic write (temp file in the same directory + rename, 0600 on unix),
/// mirroring desktop-tauri `write_endpoint_file`: a reader sees either the
/// old or the new file, never a truncated one. Failures are logged, not
/// fatal — the server still runs, the shim just cannot discover it.
fn write_endpoint_file(port: u16, token: &str) {
    let file = endpoint_file_path();
    if let Some(parent) = file.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            eprintln!("mcp: cannot create {}: {error}", parent.display());
            return;
        }
    }
    let tmp = PathBuf::from(format!("{}.{}.tmp", file.display(), process::id()));
    let payload = json!({
        "url": endpoint_url(port),
        "port": port,
        "token": token,
    });
    let body = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    if let Err(error) = fs::write(&tmp, body) {
        eprintln!("mcp: cannot write {}: {error}", tmp.display());
        let _ = fs::remove_file(&tmp);
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    if let Err(error) = fs::rename(&tmp, &file) {
        eprintln!("mcp: cannot rename {} to {}: {error}", tmp.display(), file.display());
        let _ = fs::remove_file(&tmp);
    }
}

// ---------------------------------------------------------------------------
// Server lifecycle
// ---------------------------------------------------------------------------

/// Bind `127.0.0.1:0`, publish the endpoint file, and spawn the accept
/// thread (one thread per connection). Returns `Some((port, token))`.
/// Returns `None` if the loopback bind or the follow-up `local_addr`
/// lookup fails (after logging via `eprintln!`); callers must continue
/// without MCP rather than aborting app startup.
///
/// The accept thread is detached and lives for the process; there is no
/// stop function in this minimal host (see module docs).
pub fn start_native_mcp(state: Arc<Mutex<NativeMcpState>>) -> Option<(u16, String)> {
    let token = generate_token();
    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("mcp: cannot bind 127.0.0.1:0: {error}");
            return None;
        }
    };
    let port = match listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(error) => {
            eprintln!("mcp: cannot get local_addr after bind 127.0.0.1:0: {error}");
            return None;
        }
    };

    write_endpoint_file(port, &token);
    let accept_token = token.clone();

    thread::spawn(move || accept_loop(listener, state, accept_token));
    Some((port, token))
}

fn accept_loop(listener: TcpListener, state: Arc<Mutex<NativeMcpState>>, token: String) {
    loop {
        match listener.accept() {
            Ok((stream, _peer)) => {
                let conn_state = Arc::clone(&state);
                let conn_token = token.clone();
                thread::spawn(move || handle_connection(stream, conn_state, conn_token));
            }
            Err(_) => {
                // Transient accept error (e.g. EMFILE): do not busy-spin.
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// HTTP connection handling (std-only, Content-Length framing)
// ---------------------------------------------------------------------------

struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

enum ReadOutcome {
    Request(HttpRequest),
    /// Peer went away / read error before a complete request arrived.
    Closed,
    TooLarge,
    BadRequest(&'static str),
}

fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    let crlf = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| (i, 4));
    let lf = buf.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2));
    match (crlf, lf) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (Some(a), None) => Some(a),
        (None, some) => some,
    }
}

fn read_http_request(stream: &mut TcpStream) -> ReadOutcome {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let (header_end, delimiter_len) = loop {
        if let Some(found) = find_header_end(&buf) {
            break found;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return ReadOutcome::BadRequest("Request headers too large");
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return ReadOutcome::Closed,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };

    let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = header_text.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();

    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }

    if headers
        .get("transfer-encoding")
        .map(|v| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false)
    {
        return ReadOutcome::BadRequest("chunked transfer encoding not supported; send Content-Length");
    }

    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_length > MAX_BODY_BYTES {
        return ReadOutcome::TooLarge;
    }

    let mut body = buf[header_end + delimiter_len..].to_vec();
    while body.len() < content_length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return ReadOutcome::Closed,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    body.truncate(content_length);

    ReadOutcome::Request(HttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    }
}

fn write_response(stream: &mut TcpStream, status: u16, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        status_text(status),
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn write_json(stream: &mut TcpStream, status: u16, payload: &Value) {
    write_response(stream, status, &payload.to_string());
}

/// Constant-time equality (Electron `timingSafeEqual`): scans the longer
/// input so length is the only early-exit signal, as in Node (which
/// requires equal lengths before comparing).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= (x ^ y) as usize;
    }
    diff == 0
}

fn bearer_token(headers: &HashMap<String, String>) -> Option<&str> {
    let value = headers.get("authorization")?.trim();
    let (scheme, rest) = value.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

fn token_matches(provided: Option<&str>, expected: &str) -> bool {
    if expected.is_empty() {
        return false;
    }
    match provided {
        Some(provided) => constant_time_eq(provided.as_bytes(), expected.as_bytes()),
        None => false,
    }
}

fn handle_connection(mut stream: TcpStream, state: Arc<Mutex<NativeMcpState>>, token: String) {
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let _ = stream.set_nodelay(true);

    let request = match read_http_request(&mut stream) {
        ReadOutcome::Request(request) => request,
        ReadOutcome::Closed => return,
        ReadOutcome::TooLarge => {
            write_json(&mut stream, 413, &json!({"error": "Request body too large"}));
            return;
        }
        ReadOutcome::BadRequest(message) => {
            write_json(&mut stream, 400, &json!({"error": message}));
            return;
        }
    };

    if request.method != "POST" {
        write_json(&mut stream, 405, &json!({"error": "Method not allowed"}));
        return;
    }

    if !token_matches(bearer_token(&request.headers), &token) {
        write_json(&mut stream, 401, &json!({"error": "Unauthorized"}));
        return;
    }

    let path = request.path.split('?').next().unwrap_or("");
    if path != MCP_PROTOCOL_PATH {
        write_json(&mut stream, 404, &json!({"error": "Not found"}));
        return;
    }

    if request.body.is_empty() {
        write_json(&mut stream, 400, &json!({"error": "Empty request body"}));
        return;
    }

    let text = String::from_utf8_lossy(&request.body);
    let parsed: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            write_json(
                &mut stream,
                400,
                &json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {"code": -32700, "message": error.to_string()},
                }),
            );
            return;
        }
    };

    // Snapshot under the lock for read-only dispatch, then pass the
    // live Mutex as the mutation sink so `seek` can queue a
    // PendingAction into real state (the snapshot clone would be
    // discarded). That lock is only re-taken briefly inside the seek
    // arm to queue; it is never held across JSON-RPC handling.
    let snapshot = lock(&state).clone();
    match dispatch_payload(&parsed, &snapshot, Some(&state)) {
        None => write_response(&mut stream, 202, ""),
        Some(payload) => write_json(&mut stream, 200, &payload),
    }
}

// ---------------------------------------------------------------------------
// JSON-RPC dispatch (snapshot reads + optional live-state sink for seek)
// ---------------------------------------------------------------------------

fn dispatch_payload(
    payload: &Value,
    state: &NativeMcpState,
    pending_sink: Option<&Mutex<NativeMcpState>>,
) -> Option<Value> {
    match payload {
        Value::Array(messages) => {
            let responses: Vec<Value> = messages
                .iter()
                .filter_map(|message| handle_rpc_message(message, state, pending_sink))
                .collect();
            if responses.is_empty() {
                None
            } else {
                Some(Value::Array(responses))
            }
        }
        Value::Object(_) => handle_rpc_message(payload, state, pending_sink),
        _ => Some(json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": {"code": -32600, "message": "Invalid Request: expected a JSON-RPC object or batch"},
        })),
    }
}

fn rpc_reply(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn handle_rpc_message(
    message: &Value,
    state: &NativeMcpState,
    pending_sink: Option<&Mutex<NativeMcpState>>,
) -> Option<Value> {
    if !message.is_object() {
        return Some(rpc_error(
            &Value::Null,
            -32600,
            "Invalid Request: expected a JSON-RPC object",
        ));
    }
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let is_notification = matches!(message.get("id"), None | Some(Value::Null));
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");

    match method {
        "initialize" => Some(rpc_reply(
            &id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {
                    "name": SERVER_NAME,
                    "version": SERVER_VERSION,
                },
                "instructions": "OpenEditor native is a desktop video editor you can drive \
                    over MCP. Start with get_app_state (app, route, project and playhead). \
                    This minimal native host also implements get_timeline_state, \
                    get_selected_clip and seek (queues the clamped target for \
                    the editor to apply; applied:false, queued:true). The full tool registry \
                    arrives in later waves.",
            }),
        )),
        "notifications/initialized" | "notifications/cancelled" => None,
        "ping" => Some(rpc_reply(&id, json!({}))),
        "tools/list" => Some(rpc_reply(&id, json!({"tools": tools_list_value(&state.tools)}))),
        "tools/call" => {
            let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
            let has_name = params
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| !name.is_empty());
            if !has_name {
                return Some(rpc_error(&id, -32602, "Invalid params: missing tool name"));
            }
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            Some(rpc_reply(
                &id,
                call_tool(state, name, &arguments, pending_sink),
            ))
        }
        _ => {
            if is_notification {
                None
            } else {
                let label = if method.is_empty() { "(none)" } else { method };
                Some(rpc_error(&id, -32601, &format!("Method not found: {label}")))
            }
        }
    }
}

/// `tools/list` registry serialization: one `{name, description,
/// inputSchema}` object per registered tool, in registry order. The
/// schema is the permissive generic desktop-tauri uses for its static
/// listing; real per-tool schemas arrive with the tool registry.
pub fn tools_list_value(tools: &[NativeToolInfo]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": {"type": "object", "additionalProperties": true},
                })
            })
            .collect(),
    )
}

/// `get_app_state` snapshot object. Keys mirror the desktop
/// `AppStateSnapshot` naming (`appVersion`, `route`, `projectOpen`, ...)
/// for the fields this host knows; `playheadSec` is native-only for now.
/// `pendingActions` (additive) is the number of queued mutation actions
/// awaiting the app drain.
pub fn app_state_snapshot(state: &NativeMcpState) -> Value {
    json!({
        "appVersion": state.app_version,
        "route": state.route,
        "projectOpen": state.project_name.is_some(),
        "projectName": state.project_name,
        "playheadSec": state.playhead_sec,
        "durationSec": state.duration_sec,
        "selectedClipLabel": state.selected_clip_label,
        "pendingActions": state.pending_action_count(),
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
        "toolCount": state.tools.len(),
        "tools": state.tools.iter().map(|tool| tool.name.clone()).collect::<Vec<_>>(),
    })
}

/// `get_timeline_state` snapshot object: the playhead/duration pair the
/// app mirrors into [`NativeMcpState`] (`durationSec` is `0.0` until the
/// app reports a timeline duration).
pub fn timeline_state_snapshot(state: &NativeMcpState) -> Value {
    json!({
        "playheadSec": state.playhead_sec,
        "durationSec": state.duration_sec,
    })
}

/// `get_selected_clip` snapshot object: whether anything is selected and,
/// when it is, its label (`selectedClipLabel` is `null` otherwise).
pub fn selected_clip_snapshot(state: &NativeMcpState) -> Value {
    json!({
        "selected": state.selected_clip_label.is_some(),
        "selectedClipLabel": state.selected_clip_label,
    })
}

/// Successful MCP tool result: the structured payload as both text
/// content and `structuredContent`, like the desktop bridge.
fn make_tool_ok(structured: Value) -> Value {
    let text = serde_json::to_string_pretty(&structured).unwrap_or_else(|_| structured.to_string());
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": false,
        "structuredContent": structured,
    })
}

/// Numeric seek target (seconds) from `tools/call` arguments. The
/// canonical key is `positionSec`; a few obvious aliases are accepted so
/// clients using `timeSec`/`seekSec`/etc. still work, as the generic
/// `tools/list` inputSchema promises no specific shape. Non-numeric or
/// non-finite values are ignored (and yield `None` if nothing parses).
fn seek_requested_sec(arguments: &Value) -> Option<f64> {
    [
        "positionSec",
        "seekSec",
        "targetSec",
        "timeSec",
        "playheadSec",
        "position",
        "time",
        "seconds",
    ]
    .iter()
    .copied()
    .find_map(|key| {
        arguments
            .get(key)
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
    })
}

/// Clamp a requested seek target into the timeline: always `>= 0`, and
/// `<= duration_sec` when the app has reported a positive duration.
fn clamp_seek_target(state: &NativeMcpState, requested_sec: f64) -> f64 {
    let upper = if state.duration_sec.is_finite() && state.duration_sec > 0.0 {
        state.duration_sec
    } else {
        f64::INFINITY
    };
    requested_sec.clamp(0.0, upper)
}

fn make_tool_error(code: &str, message: &str, hint: &str) -> Value {
    json!({
        "content": [{"type": "text", "text": format!("{message} ({code}: {hint})")}],
        "isError": true,
        "structuredContent": {"error": {"code": code, "message": message, "hint": hint}},
    })
}

/// In-process `tools/call` dispatch over the state snapshot. The read
/// tools (`get_app_state`, `get_timeline_state`, `get_selected_clip`)
/// report snapshot fields only. `seek` validates and clamps its
/// `positionSec` argument and, when `pending_sink` is wired (the
/// production path), queues a `PendingAction::Seek` into the live
/// state — still `applied: false` (the playhead has not moved; the app
/// applies it on drain, see the module docs) but `queued: true`.
/// Snapshot-only dispatch (`pending_sink: None`) queues nothing and
/// reports `queued: false`. Other registered names are `UNSUPPORTED`,
/// unregistered names `NOT_FOUND` — both as MCP tool results
/// (`isError`), never JSON-RPC protocol errors, matching the desktop
/// bridge convention.
fn call_tool(
    state: &NativeMcpState,
    name: &str,
    arguments: &Value,
    pending_sink: Option<&Mutex<NativeMcpState>>,
) -> Value {
    match name {
        "get_app_state" => make_tool_ok(app_state_snapshot(state)),
        "get_timeline_state" => make_tool_ok(timeline_state_snapshot(state)),
        "get_selected_clip" => make_tool_ok(selected_clip_snapshot(state)),
        "seek" => match seek_requested_sec(arguments) {
            Some(requested_sec) => {
                // Queue into the live state when a sink is wired (the
                // production path in `handle_connection`); snapshot-only
                // dispatch queues nothing and reports `queued: false`
                // honestly. `applied` stays false either way: the seek
                // only takes effect when the app drains the queue and
                // calls `transport.seek` (deferred `app.rs` wiring).
                // `targetSec` is the clamped value actually queued
                // (against the live duration at queue time) on the sink
                // path, else the snapshot-clamped value.
                let (queued, target_sec, pending_actions) = match pending_sink {
                    Some(sink) => {
                        let mut guard = lock(sink);
                        match guard.queue_seek(requested_sec) {
                            Some(clamped) => (true, clamped, guard.pending_action_count()),
                            None => (
                                false,
                                clamp_seek_target(state, requested_sec),
                                guard.pending_action_count(),
                            ),
                        }
                    }
                    None => (
                        false,
                        clamp_seek_target(state, requested_sec),
                        state.pending_action_count(),
                    ),
                };
                make_tool_ok(json!({
                    "playheadSec": state.playhead_sec,
                    "durationSec": state.duration_sec,
                    "requestedSec": requested_sec,
                    "targetSec": target_sec,
                    "clamped": target_sec != requested_sec,
                    "applied": false,
                    "queued": queued,
                    "pendingActions": pending_actions,
                }))
            }
            None => make_tool_error(
                "INVALID_ARGUMENT",
                "Tool `seek` requires a numeric positionSec argument (seconds)",
                "Pass {\"positionSec\": <seconds>} clamped to [0, durationSec]; see get_timeline_state for the current playhead/duration.",
            ),
        },
        _ if state.tools.iter().any(|tool| tool.name == name) => make_tool_error(
            "UNSUPPORTED",
            &format!("Tool `{name}` is registered but not implemented in the minimal native host yet"),
            "This minimal native MCP host implements get_app_state, get_timeline_state, get_selected_clip and seek only; the full tool registry arrives in later waves.",
        ),
        _ => make_tool_error(
            "NOT_FOUND",
            &format!("Unknown tool: {name}"),
            "Call tools/list to see the tools this host implements, then retry.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_state() -> NativeMcpState {
        NativeMcpState {
            app_version: "2.0.2".to_string(),
            route: "editor".to_string(),
            project_name: Some("Demo".to_string()),
            playhead_sec: 12.5,
            duration_sec: 30.0,
            selected_clip_label: Some("Intro clip".to_string()),
            pending: VecDeque::new(),
            tools: vec![
                NativeToolInfo::new("get_app_state", "Report app state"),
                NativeToolInfo::new("future_tool", "Not implemented yet"),
            ],
        }
    }

    #[test]
    fn token_is_64_lowercase_hex_chars() {
        let token = generate_token();
        assert_eq!(token.len(), 64);
        assert!(
            token.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "token must be lowercase hex: {token}"
        );
    }

    #[test]
    fn token_from_material_is_deterministic_and_counter_sensitive() {
        assert_eq!(
            token_from_material(1_700_000_000_000_000_000, 4242, 7),
            token_from_material(1_700_000_000_000_000_000, 4242, 7)
        );
        assert_ne!(
            token_from_material(1_700_000_000_000_000_000, 4242, 7),
            token_from_material(1_700_000_000_000_000_000, 4242, 8)
        );
        assert_eq!(token_from_material(0, 0, 0).len(), 64);
    }

    #[test]
    fn successive_generated_tokens_differ() {
        assert_ne!(generate_token(), generate_token());
    }

    #[test]
    fn tools_list_value_serialization_shape() {
        let tools = sample_state().tools;
        let listed = tools_list_value(&tools);
        let array = listed.as_array().expect("tools/list result is an array");
        assert_eq!(array.len(), 2);

        let first = &array[0];
        assert_eq!(first["name"], json!("get_app_state"));
        assert_eq!(first["description"], json!("Report app state"));
        assert_eq!(first["inputSchema"]["type"], json!("object"));
        assert_eq!(first["inputSchema"]["additionalProperties"], json!(true));

        let wire = listed.to_string();
        assert!(wire.contains("\"name\":\"get_app_state\""), "wire: {wire}");
        assert!(wire.contains("\"inputSchema\""), "wire: {wire}");
    }

    #[test]
    fn default_state_registers_default_tools() {
        let state = NativeMcpState::default();
        let names: Vec<&str> = state.tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "get_app_state",
                "get_timeline_state",
                "get_selected_clip",
                "seek"
            ]
        );
        assert_eq!(state.route, "welcome");
        assert_eq!(state.project_name, None);
        assert_eq!(state.playhead_sec, 0.0);
        assert_eq!(state.duration_sec, 0.0);
        assert_eq!(state.selected_clip_label, None);
        assert!(state.pending.is_empty());
        assert_eq!(state.pending_action_count(), 0);
    }

    #[test]
    fn register_tool_upserts_by_name() {
        let mut state = NativeMcpState::default();
        state.register_tool("get_app_state", "updated");
        assert_eq!(state.tools.len(), 4);
        assert_eq!(state.tools[0].description, "updated");
        state.register_tool("other_tool", "other");
        assert_eq!(state.tools.len(), 5);
        assert_eq!(state.tools[4].name, "other_tool");
    }

    #[test]
    fn initialize_reports_latest_protocol_and_native_server_info() {
        let state = sample_state();
        let message = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2024-11-05", "clientInfo": {"name": "test"}},
        });
        let reply = handle_rpc_message(&message, &state, None).expect("initialize replies");
        assert_eq!(reply["id"], json!(1));
        // No negotiation in this host (desktop-tauri parity): always latest.
        assert_eq!(reply["result"]["protocolVersion"], json!("2025-11-25"));
        assert_eq!(reply["result"]["serverInfo"]["name"], json!("openeditor-native"));
        assert_eq!(reply["result"]["serverInfo"]["version"], json!("2.0.2"));
        assert_eq!(reply["result"]["capabilities"]["tools"]["listChanged"], json!(false));
    }

    #[test]
    fn ping_unknown_method_and_notifications() {
        let state = sample_state();

        let ping = json!({"jsonrpc": "2.0", "id": "p1", "method": "ping"});
        let reply = handle_rpc_message(&ping, &state, None).expect("ping replies");
        assert_eq!(reply["result"], json!({}));

        let unknown = json!({"jsonrpc": "2.0", "id": 9, "method": "bogus/method"});
        let reply = handle_rpc_message(&unknown, &state, None).expect("unknown method replies");
        assert_eq!(reply["error"]["code"], json!(-32601));

        let unknown_notification = json!({"jsonrpc": "2.0", "method": "bogus/method"});
        assert!(handle_rpc_message(&unknown_notification, &state, None).is_none());

        let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        assert!(handle_rpc_message(&initialized, &state, None).is_none());
    }

    #[test]
    fn tools_list_returns_registry() {
        let state = sample_state();
        let message = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let reply = handle_rpc_message(&message, &state, None).expect("tools/list replies");
        let tools = reply["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], json!("get_app_state"));
        assert_eq!(tools[1]["name"], json!("future_tool"));
    }

    #[test]
    fn tools_list_includes_default_timeline_tools() {
        let state = NativeMcpState::default();
        let message = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let reply = handle_rpc_message(&message, &state, None).expect("tools/list replies");
        let tools = reply["result"]["tools"].as_array().expect("tools array");
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "get_app_state",
                "get_timeline_state",
                "get_selected_clip",
                "seek"
            ]
        );
        // Every listed tool keeps the permissive generic inputSchema.
        for tool in tools {
            assert_eq!(tool["inputSchema"]["type"], json!("object"));
            assert_eq!(tool["inputSchema"]["additionalProperties"], json!(true));
        }
    }

    #[test]
    fn get_timeline_state_tool_call_returns_playhead_and_duration() {
        let state = sample_state();
        let message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "get_timeline_state", "arguments": {}},
        });
        let reply = handle_rpc_message(&message, &state, None).expect("tools/call replies");
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        assert_eq!(result["structuredContent"]["playheadSec"], json!(12.5));
        assert_eq!(result["structuredContent"]["durationSec"], json!(30.0));
        let text = result["content"][0]["text"].as_str().expect("text content");
        assert!(text.contains("\"durationSec\": 30.0"), "text: {text}");
    }

    #[test]
    fn get_selected_clip_tool_call_returns_label_or_none() {
        let state = sample_state();
        let message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "get_selected_clip", "arguments": {}},
        });
        let reply = handle_rpc_message(&message, &state, None).expect("tools/call replies");
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        assert_eq!(result["structuredContent"]["selected"], json!(true));
        assert_eq!(
            result["structuredContent"]["selectedClipLabel"],
            json!("Intro clip")
        );

        let unselected = NativeMcpState {
            selected_clip_label: None,
            ..sample_state()
        };
        let reply = handle_rpc_message(&message, &unselected, None).expect("tools/call replies");
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        assert_eq!(result["structuredContent"]["selected"], json!(false));
        assert_eq!(result["structuredContent"]["selectedClipLabel"], Value::Null);
    }

    #[test]
    fn seek_tool_call_queues_clamped_target_without_applying_it() {
        let live = Mutex::new(sample_state());
        let snapshot = lock(&live).clone();
        let call = |arguments: Value| {
            let message = json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "seek", "arguments": arguments},
            });
            handle_rpc_message(&message, &snapshot, Some(&live)).expect("tools/call replies")
        };

        // In-range target: queued as-is, playhead itself untouched.
        let reply = call(json!({"positionSec": 20.0}));
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        let structured = &result["structuredContent"];
        assert_eq!(structured["playheadSec"], json!(12.5));
        assert_eq!(structured["durationSec"], json!(30.0));
        assert_eq!(structured["requestedSec"], json!(20.0));
        assert_eq!(structured["targetSec"], json!(20.0));
        assert_eq!(structured["clamped"], json!(false));
        assert_eq!(structured["applied"], json!(false));
        assert_eq!(structured["queued"], json!(true));
        assert_eq!(structured["pendingActions"], json!(1));
        {
            let guard = lock(&live);
            assert_eq!(guard.playhead_sec, 12.5);
            assert_eq!(guard.pending.len(), 1);
            assert_eq!(
                guard.pending[0],
                PendingAction::Seek { position_sec: 20.0 }
            );
        }

        // Past the end / before the start: the QUEUED value is clamped.
        let reply = call(json!({"positionSec": 999.0}));
        assert_eq!(reply["result"]["structuredContent"]["targetSec"], json!(30.0));
        assert_eq!(reply["result"]["structuredContent"]["clamped"], json!(true));
        assert_eq!(reply["result"]["structuredContent"]["pendingActions"], json!(2));
        let reply = call(json!({"positionSec": -5.0}));
        assert_eq!(reply["result"]["structuredContent"]["targetSec"], json!(0.0));
        assert_eq!(reply["result"]["structuredContent"]["clamped"], json!(true));

        // Aliases are accepted too.
        let reply = call(json!({"timeSec": 3.5}));
        assert_eq!(reply["result"]["structuredContent"]["targetSec"], json!(3.5));

        // The live queue holds exactly the clamped values, in order.
        let drained = lock(&live).take_pending_actions();
        assert_eq!(
            drained,
            vec![
                PendingAction::Seek { position_sec: 20.0 },
                PendingAction::Seek { position_sec: 30.0 },
                PendingAction::Seek { position_sec: 0.0 },
                PendingAction::Seek { position_sec: 3.5 },
            ]
        );
        assert!(lock(&live).pending.is_empty());
    }

    #[test]
    fn seek_without_sink_reports_queued_false() {
        let state = sample_state();
        let message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "seek", "arguments": {"positionSec": 20.0}},
        });
        let reply = handle_rpc_message(&message, &state, None).expect("tools/call replies");
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(structured["targetSec"], json!(20.0));
        assert_eq!(structured["applied"], json!(false));
        assert_eq!(structured["queued"], json!(false));
        assert_eq!(structured["pendingActions"], json!(0));
        assert!(state.pending.is_empty());
    }

    #[test]
    fn invalid_seek_queues_nothing() {
        let live = Mutex::new(sample_state());
        let snapshot = lock(&live).clone();
        // Missing/invalid position: tool error, not a JSON-RPC error.
        for arguments in [json!({}), json!({"positionSec": "soon"})] {
            let message = json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "seek", "arguments": arguments},
            });
            let reply =
                handle_rpc_message(&message, &snapshot, Some(&live)).expect("tools/call replies");
            assert_eq!(reply["result"]["isError"], json!(true));
            assert_eq!(
                reply["result"]["structuredContent"]["error"]["code"],
                json!("INVALID_ARGUMENT")
            );
        }
        assert!(lock(&live).pending.is_empty());

        // Direct queueing rejects non-finite input too.
        let mut guard = lock(&live);
        assert_eq!(guard.queue_seek(f64::NAN), None);
        assert_eq!(guard.queue_seek(f64::INFINITY), None);
        assert_eq!(guard.queue_seek(f64::NEG_INFINITY), None);
        assert!(guard.pending.is_empty());
    }

    #[test]
    fn queue_seek_clamps_and_take_pending_actions_drains_fifo() {
        let mut state = sample_state(); // duration 30
        assert_eq!(state.queue_seek(-1.0), Some(0.0));
        assert_eq!(state.queue_seek(999.0), Some(30.0));
        assert_eq!(state.queue_seek(12.5), Some(12.5));
        assert!(state.queue_select_clip("  Outro clip  "));
        assert!(!state.queue_select_clip("   "));
        assert_eq!(state.pending_action_count(), 4);

        let drained = state.take_pending_actions();
        assert_eq!(
            drained,
            vec![
                PendingAction::Seek { position_sec: 0.0 },
                PendingAction::Seek { position_sec: 30.0 },
                PendingAction::Seek { position_sec: 12.5 },
                PendingAction::SelectClip {
                    label: "Outro clip".to_string(),
                },
            ]
        );
        assert!(state.pending.is_empty());
        assert!(state.take_pending_actions().is_empty());

        // Unknown duration (0): only the >= 0 clamp applies.
        let mut open = NativeMcpState::default();
        assert_eq!(open.queue_seek(-2.0), Some(0.0));
        assert_eq!(open.queue_seek(999.0), Some(999.0));
    }

    #[test]
    fn pending_queue_cap_evicts_oldest() {
        let mut state = NativeMcpState::default(); // duration 0: no upper clamp
        for sec in 0..(MAX_PENDING_ACTIONS as i32 + 6) {
            state.queue_seek(f64::from(sec));
        }
        assert_eq!(state.pending.len(), MAX_PENDING_ACTIONS);
        let drained = state.take_pending_actions();
        // 70 queued, 64 kept: the first six (0.0..=5.0) were evicted.
        assert_eq!(drained.len(), MAX_PENDING_ACTIONS);
        assert_eq!(drained[0], PendingAction::Seek { position_sec: 6.0 });
        assert_eq!(
            drained[MAX_PENDING_ACTIONS - 1],
            PendingAction::Seek { position_sec: 69.0 }
        );
        assert!(state.pending.is_empty());

        // Eviction is drop-oldest for every action kind, not just seeks.
        let mut state = NativeMcpState::default();
        state.queue_seek(1.0);
        for _ in 1..MAX_PENDING_ACTIONS {
            state.queue_seek(2.0);
        }
        assert!(state.queue_select_clip("last"));
        let drained = state.take_pending_actions();
        assert_eq!(drained.len(), MAX_PENDING_ACTIONS);
        assert_eq!(drained[0], PendingAction::Seek { position_sec: 2.0 });
        assert_eq!(
            drained[MAX_PENDING_ACTIONS - 1],
            PendingAction::SelectClip {
                label: "last".to_string(),
            }
        );
    }

    #[test]
    fn tools_list_unchanged_by_queueing() {
        let mut state = NativeMcpState::default();
        state.queue_seek(1.0);
        let message = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let reply = handle_rpc_message(&message, &state, None).expect("tools/list replies");
        let tools = reply["result"]["tools"].as_array().expect("tools array");
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "get_app_state",
                "get_timeline_state",
                "get_selected_clip",
                "seek"
            ]
        );
        for tool in tools {
            assert_eq!(tool["inputSchema"]["type"], json!("object"));
            assert_eq!(tool["inputSchema"]["additionalProperties"], json!(true));
        }
    }

    #[test]
    fn get_app_state_snapshot_adds_pending_actions_count() {
        let mut state = sample_state();
        assert_eq!(app_state_snapshot(&state)["pendingActions"], json!(0));
        state.queue_seek(3.0);
        let snapshot = app_state_snapshot(&state);
        assert_eq!(snapshot["pendingActions"], json!(1));
        // Additive only: every pre-existing key keeps its value.
        assert_eq!(snapshot["appVersion"], json!("2.0.2"));
        assert_eq!(snapshot["route"], json!("editor"));
        assert_eq!(snapshot["projectOpen"], json!(true));
        assert_eq!(snapshot["projectName"], json!("Demo"));
        assert_eq!(snapshot["playheadSec"], json!(12.5));
        assert_eq!(snapshot["durationSec"], json!(30.0));
        assert_eq!(snapshot["selectedClipLabel"], json!("Intro clip"));
        assert_eq!(snapshot["protocolVersion"], json!("2025-11-25"));
        assert_eq!(snapshot["toolCount"], json!(2));
    }

    #[test]
    fn get_app_state_tool_call_returns_snapshot_text_and_json() {
        let state = sample_state();
        let message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "get_app_state", "arguments": {}},
        });
        let reply = handle_rpc_message(&message, &state, None).expect("tools/call replies");
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));

        let structured = &result["structuredContent"];
        assert_eq!(structured["appVersion"], json!("2.0.2"));
        assert_eq!(structured["route"], json!("editor"));
        assert_eq!(structured["projectOpen"], json!(true));
        assert_eq!(structured["projectName"], json!("Demo"));
        assert_eq!(structured["playheadSec"], json!(12.5));
        assert_eq!(structured["durationSec"], json!(30.0));
        assert_eq!(structured["selectedClipLabel"], json!("Intro clip"));
        assert_eq!(structured["pendingActions"], json!(0));

        let text = result["content"][0]["text"].as_str().expect("text content");
        assert!(text.contains("\"appVersion\": \"2.0.2\""), "text: {text}");
        assert!(text.contains("\"projectName\": \"Demo\""), "text: {text}");
    }

    #[test]
    fn unknown_and_unimplemented_tools_are_tool_errors() {
        let state = sample_state();

        let unknown = json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {"name": "bogus_tool"},
        });
        let reply = handle_rpc_message(&unknown, &state, None).expect("tools/call replies");
        assert_eq!(reply["result"]["isError"], json!(true));
        assert_eq!(
            reply["result"]["structuredContent"]["error"]["code"],
            json!("NOT_FOUND")
        );

        let unimplemented = json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": {"name": "future_tool"},
        });
        let reply = handle_rpc_message(&unimplemented, &state, None).expect("tools/call replies");
        assert_eq!(reply["result"]["isError"], json!(true));
        assert_eq!(
            reply["result"]["structuredContent"]["error"]["code"],
            json!("UNSUPPORTED")
        );

        let missing_name = json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {},
        });
        let reply = handle_rpc_message(&missing_name, &state, None).expect("tools/call replies");
        assert_eq!(reply["error"]["code"], json!(-32602));
    }

    #[test]
    fn endpoint_url_shape() {
        assert_eq!(endpoint_url(43123), "http://127.0.0.1:43123/mcp");
    }
}
