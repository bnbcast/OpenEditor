//! Rust MCP loopback server (port of the Electron `apps/desktop/src/main/mcp/*`).
//!
//! lib.rs wiring (integration agent: add these names there, do not edit here):
//! ```ignore
//! mod mcp;
//! // inside the single generate_handler![...] in lib.rs:
//! tauri::generate_handler![mcp::mcp_ready, mcp::mcp_respond, mcp::mcp_get_status, mcp::mcp_rotate_token]
//! // in setup() (None = bind/local_addr failed, already logged; continue without MCP):
//! let _ = mcp::start_mcp_server(app_handle);
//! // on shutdown / before exit:
//! mcp::stop_mcp_server();
//! ```
//! Tauri commands exposed by this module: `mcp_ready`, `mcp_respond`,
//! `mcp_get_status`, `mcp_rotate_token`.
//!
//! Transport contract (mirrors Electron `http-server.ts` / `server.ts`):
//! - binds `127.0.0.1:0` (loopback only, ephemeral port), plain HTTP/1.1 on a
//!   `std::net::TcpListener` accept thread — no axum / extra HTTP dependency.
//! - `POST /mcp` only (405 otherwise), `Authorization: Bearer <token>` checked
//!   with a constant-time compare (401 otherwise). Token is 64 lowercase hex
//!   chars (32 bytes encoded), rotated live without restarting the listener.
//! - endpoint descriptor written atomically (temp file + rename, mode 0600 on
//!   unix) to `~/.openreel/mcp-endpoint.json` as `{url, port, token}` — the
//!   same file the stdio shim reads; `OPENREEL_MCP_ENDPOINT_FILE` overrides
//!   the path, as in Electron `shared/mcp.ts`.
//!
//! Token entropy (T905, mirroring native T852): 32 bytes read from
//! `/dev/urandom` on Unix; elsewhere (Windows) four 8-byte blocks hashed
//! with a fresh OS-seeded `RandomState` each — see
//! `token_bytes_from_random_state`. No new dependency is taken (this
//! crate has no direct `getrandom`/`rand` dep), and the previous
//! guessable xorshift fallback is gone.
//!
//! JSON-RPC surface: `initialize`, `notifications/initialized` (202 empty),
//! `notifications/cancelled` (202), `ping`, `tools/list`, `tools/call`;
//! anything else is `-32601` (unknown notifications are dropped with 202).
//!
//! `tools/call` does **not** execute here. Before emitting it waits up to
//! 10 s (polling every 100 ms) for the renderer to announce readiness via
//! `mcp_ready`, then proceeds regardless (bounded queue-until-ready, so a
//! headless/no-listener call cannot hang on readiness forever; see
//! `wait_for_renderer_ready`). It then generates a correlation id,
//! registers a oneshot channel, emits the Tauri event `"mcp://tool-call"`
//! with payload `{id, method: "tools/call", params: {name, arguments}}`,
//! and blocks the connection thread up to 120 s waiting for the renderer to
//! invoke `mcp_respond(id, result)`.
//!
//! Gaps vs Electron (intentional, tracked for follow-up):
//! - `tools/list` is static: real names (see `TOOL_NAMES`) with a permissive
//!   generic `inputSchema`, no `annotations`/`_meta.openreel/expensive`, and
//!   no renderer `listTools` bridge round-trip as in `renderer-bridge.ts`.
//! - Uniform 120 s tool-call timeout (Electron `STANDARD_CALL_TIMEOUT_MS`);
//!   the 30 min budget for `expensive` tools (and its priming) is not ported.
//! - No window ensuring (Electron creates a hidden editor window).
//!   Queue-until-renderer-ready is bounded here: `tools/call` polls `READY`
//!   for up to 10 s before emitting, then proceeds regardless. If no
//!   listener is installed the call still times out (TIMEOUT, 120 s).
//! - No protocol-version negotiation: `initialize` always answers
//!   `2025-11-25` (Electron negotiates down for older clients).
//! - `protocolVersion` response carries a short `instructions` string only;
//!   the full Electron `MCP_INSTRUCTIONS` text is not ported verbatim.
//! - Batch arrays are handled sequentially, not with `Promise.all`.
//! - Chunked `Transfer-Encoding` requests are rejected (400); clients must
//!   send `Content-Length` (the Electron shim / fetch do).
//! - Client tracking, path-guard / confirmation policy (`policy.ts`,
//!   `path-guard.ts`), and the watch-folder origin bypass are renderer /
//!   other-agent concerns and are not reimplemented here.
//! - Body cap mirrors Electron: 4 MiB (`http-server.ts` `MAX_BODY_BYTES`).

use std::collections::{hash_map::RandomState, HashMap};
use std::env;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use tauri::{AppHandle, Emitter, Manager};

/// JSON-RPC path clients POST to (Electron `MCP_PROTOCOL_PATH`).
pub const MCP_PROTOCOL_PATH: &str = "/mcp";
/// Newest MCP revision answered by `initialize`.
pub const MCP_PROTOCOL_VERSION: &str = "2025-11-25";
/// Tauri event emitted to the renderer for each `tools/call`.
pub const MCP_EVENT_TOOL_CALL: &str = "mcp://tool-call";
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
/// Electron `STANDARD_CALL_TIMEOUT_MS` from `renderer-bridge.ts`.
const TOOL_CALL_TIMEOUT_MS: u64 = 120_000;
/// Bounded queue-until-ready budget for `tools/call` (before emit): poll
/// `READY` for at most this long, then emit anyway.
const READY_WAIT: Duration = Duration::from_secs(10);
/// Poll interval while waiting for `READY`.
const READY_POLL: Duration = Duration::from_millis(100);

struct Running {
    /// Live token; read per request so rotation needs no listener restart
    /// (Electron `tokenHolder` + `getToken()` in `server.ts`).
    token: Arc<Mutex<String>>,
    port: u16,
    shutdown: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

static STATE: OnceLock<Mutex<Option<Running>>> = OnceLock::new();
/// Serializes start/stop/rotate so two starts cannot orphan a listener.
static LIFECYCLE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
/// Pending `tools/call` correlation ids -> oneshot sender.
static REGISTRY: OnceLock<Mutex<HashMap<String, mpsc::Sender<Value>>>> = OnceLock::new();
static CALL_COUNTER: AtomicU64 = AtomicU64::new(0);
static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(0);
/// Renderer has installed its `mcp://tool-call` listener and announced
/// readiness via `mcp_ready` (Tauri counterpart of the Electron preload
/// sending `CHANNELS.mcpReady` at the end of `mcp.onRequest` registration;
/// the Tauri bridge invokes `"mcp_ready"` fire-and-forget from its
/// `mcp.onRequest` shim). Sticky for the process lifetime on purpose: the
/// frontend has no not-ready signal (a reload re-registers, but never
/// un-announces), and a stop/start of this server must not strand calls
/// behind a re-announce that may never come.
static READY: AtomicBool = AtomicBool::new(false);

fn state() -> &'static Mutex<Option<Running>> {
    STATE.get_or_init(|| Mutex::new(None))
}

fn lifecycle_lock() -> &'static Mutex<()> {
    LIFECYCLE_LOCK.get_or_init(|| Mutex::new(()))
}

fn registry() -> &'static Mutex<HashMap<String, mpsc::Sender<Value>>> {
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Lock recovering from poisoning: main-process state must stay usable even
/// if a connection thread panicked while holding a lock.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// Token generation
// ---------------------------------------------------------------------------

/// 64-char lowercase hex encoding of 32 token bytes — the same token
/// shape/length as the previous xorshift-based generator (which emitted
/// four `{:016x}` u64s), so endpoint-file consumers and the (unchanged)
/// constant-time compare path are unaffected. Pure function of its
/// input so tests can pin the encoding without any entropy source.
fn token_from_entropy(bytes: &[u8; 32]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Unix entropy source: 32 bytes from `/dev/urandom` via a plain
/// `fs::File` + `read_exact` (std-only, safe code — no FFI).
#[cfg(unix)]
fn read_urandom_bytes() -> Option<[u8; 32]> {
    let mut file = fs::File::open("/dev/urandom").ok()?;
    let mut bytes = [0u8; 32];
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

/// Fallback entropy on all platforms (the primary source on non-Unix,
/// notably Windows): 32 bytes produced by hashing the given material in
/// four 8-byte blocks, each with a *fresh* `RandomState`.
///
/// SECURITY BASIS — read before "simplifying": `counter`, `nanos`,
/// `pid` and the heap address below are guessable / low-entropy and
/// are *not* what makes this secure; they only diversify the hash
/// inputs. The entropy comes from std's internal OS seeding of
/// `RandomState`'s SipHash keys (std draws them from the OS — e.g.
/// getrandom on Linux, BCrypt-backed randomness on Windows — per its
/// platform `rand` plumbing). `RandomState` is documented by std as a
/// DoS-resistant hasher-key source rather than a general CSPRNG API,
/// which is exactly why `/dev/urandom` (Unix) is preferred and this is
/// only the no-new-dependency fallback (this crate has no direct
/// `getrandom`/`rand` dependency to call; algorithm semantics mirror
/// native-editor `mcp_server.rs`, T852). Split out from
/// [`token_entropy_bytes`] so its inputs are explicit.
fn token_bytes_from_random_state(counter: u64, nanos: u64, pid: u32) -> [u8; 32] {
    // Kept alive for the whole loop so the hashed heap address is the
    // address of a live allocation (diversification only, see above).
    let salt = Box::new([counter, nanos, u64::from(pid)]);
    let heap_addr = std::ptr::addr_of!(*salt) as usize;
    let mut out = [0u8; 32];
    for (block, chunk) in out.chunks_mut(8).enumerate() {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(counter);
        hasher.write_u64(nanos);
        hasher.write_u32(pid);
        hasher.write_u64(block as u64);
        hasher.write_u64(heap_addr as u64);
        chunk.copy_from_slice(&hasher.finish().to_be_bytes());
    }
    out
}

/// 32 token bytes: `/dev/urandom` on Unix when available, otherwise
/// the `RandomState` fallback (see [`token_bytes_from_random_state`]).
fn token_entropy_bytes(counter: u64, nanos: u64, pid: u32) -> [u8; 32] {
    #[cfg(unix)]
    {
        if let Some(bytes) = read_urandom_bytes() {
            return bytes;
        }
    }
    token_bytes_from_random_state(counter, nanos, pid)
}

/// 64-char lowercase hex token (32 bytes hex-encoded), like Electron
/// `randomBytes(32).toString("hex")` in `server.ts`. Entropy: see
/// [`token_bytes_from_random_state`] (no xorshift PRNG anymore).
fn generate_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let counter = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
    token_from_entropy(&token_entropy_bytes(counter, nanos, process::id()))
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

fn endpoint_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}{MCP_PROTOCOL_PATH}")
}

/// Atomic write (temp file in the same directory + rename, 0600 on unix),
/// mirroring Electron `writeEndpointFile`: a reader sees either the old or
/// the new file, never a truncated one. Failures are logged, not fatal —
/// the server still runs, the shim just cannot discover it.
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

fn remove_endpoint_file() {
    let _ = fs::remove_file(endpoint_file_path());
}

// ---------------------------------------------------------------------------
// Server lifecycle
// ---------------------------------------------------------------------------

/// Bind `127.0.0.1:0`, publish the endpoint file, and spawn the accept
/// thread. Returns `Some((port, token))`; calling again while running
/// returns the existing `(port, token)` (Electron `startMcpServer`
/// early-return). Returns `None` if the loopback bind or the follow-up
/// `local_addr` lookup fails (after logging via `eprintln!`); callers must
/// continue without MCP rather than aborting app startup.
pub fn start_mcp_server(app: AppHandle) -> Option<(u16, String)> {
    let _lifecycle = lock(lifecycle_lock());
    {
        let guard = lock(state());
        if let Some(running) = guard.as_ref() {
            if !running.shutdown.load(Ordering::SeqCst) {
                return Some((running.port, lock(&running.token).clone()));
            }
        }
    }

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

    let shutdown = Arc::new(AtomicBool::new(false));
    let token_arc = Arc::new(Mutex::new(token.clone()));
    {
        let mut guard = lock(state());
        *guard = Some(Running {
            token: Arc::clone(&token_arc),
            port,
            shutdown: Arc::clone(&shutdown),
            handle: None,
        });
    }

    write_endpoint_file(port, &token);

    let accept_app = app.clone();
    let accept_token = Arc::clone(&token_arc);
    let accept_shutdown = Arc::clone(&shutdown);
    let handle = thread::spawn(move || {
        accept_loop(listener, accept_app, accept_token, accept_shutdown);
    });

    {
        let mut guard = lock(state());
        if let Some(running) = guard.as_mut() {
            running.handle = Some(handle);
        }
    }

    Some((port, token))
}

/// Bounded shutdown (Electron `server.ts` `stopMcpServer` + hang fix):
/// flag the accept thread, delete the endpoint file, drop every pending
/// `tools/call` sender so blocked connection threads fail fast with
/// UNAVAILABLE instead of waiting out their timeouts, then wake the
/// listener with a dummy connection and join only the accept thread.
/// Per-connection threads are detached and never joined, so a renderer
/// that never answers cannot hang shutdown.
pub fn stop_mcp_server() {
    let _lifecycle = lock(lifecycle_lock());
    let running = {
        let mut guard = lock(state());
        guard.take()
    };
    let running = match running {
        Some(running) => running,
        None => {
            remove_endpoint_file();
            return;
        }
    };

    running.shutdown.store(true, Ordering::SeqCst);
    remove_endpoint_file();
    lock(registry()).clear();
    // Wake the blocking accept(); the loop checks the flag and drops the
    // listener (and this dummy stream) instead of serving it.
    let _ = TcpStream::connect(("127.0.0.1", running.port));
    if let Some(handle) = running.handle {
        let _ = handle.join();
    }
}

fn accept_loop(
    listener: TcpListener,
    app: AppHandle,
    token: Arc<Mutex<String>>,
    shutdown: Arc<AtomicBool>,
) {
    loop {
        match listener.accept() {
            Ok((stream, _peer)) => {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                let conn_app = app.clone();
                let conn_token = Arc::clone(&token);
                thread::spawn(move || handle_connection(stream, conn_app, conn_token));
            }
            Err(_) => {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                // Transient accept error (e.g. EMFILE): do not busy-spin.
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Status / rotation / renderer readiness + reply (Tauri commands)
// ---------------------------------------------------------------------------

fn status_json() -> Value {
    let endpoint_file = endpoint_file_path().display().to_string();
    let ready = READY.load(Ordering::SeqCst);
    let guard = lock(state());
    match guard.as_ref() {
        Some(running) if !running.shutdown.load(Ordering::SeqCst) => json!({
            "running": true,
            "ready": ready,
            "url": endpoint_url(running.port),
            "port": running.port,
            // Exposed to the renderer on purpose (same-user local app);
            // the Settings UI shows it and rotation replaces it live.
            "token": lock(&running.token).clone(),
            "endpointFile": endpoint_file,
        }),
        _ => json!({
            "running": false,
            "ready": ready,
            "url": "",
            "port": 0,
            "token": "",
            "endpointFile": endpoint_file,
        }),
    }
}

/// Current server status: `{running, ready, url, port, token, endpointFile}`
/// (`ready` is additive: whether the renderer has announced readiness).
/// Mirrors Electron `getMcpStatus` minus `shimPath` (no shim in the Tauri
/// shell yet). The token is returned to the same-user renderer only.
#[tauri::command]
pub fn mcp_get_status(app: AppHandle) -> Value {
    let _ = &app;
    status_json()
}

/// Regenerate the bearer token in place: the listener and port stay up,
/// the endpoint file is rewritten atomically, and the next request must
/// present the new token (Electron `rotateMcpToken`). Returns the new
/// status object.
#[tauri::command]
pub fn mcp_rotate_token() -> Value {
    let _lifecycle = lock(lifecycle_lock());
    let rotated = {
        let guard = lock(state());
        match guard.as_ref() {
            Some(running) if !running.shutdown.load(Ordering::SeqCst) => {
                let new_token = generate_token();
                *lock(&running.token) = new_token.clone();
                Some((running.port, new_token))
            }
            _ => None,
        }
    };
    if let Some((port, token)) = rotated {
        write_endpoint_file(port, &token);
    }
    status_json()
}

/// Announce that the renderer has installed its `mcp://tool-call` listener
/// and is ready to receive tool calls. Tauri counterpart of the Electron
/// preload sending `CHANNELS.mcpReady` (`openreel:mcp:ready`) at the end of
/// `mcp.onRequest(handler)` registration, which the Electron main process
/// uses to queue requests until a listener exists (`renderer-bridge.ts`);
/// the Tauri bridge (`tauri-bridge.ts`, `mcp.onRequest`) invokes this exact
/// command name, `"mcp_ready"`, fire-and-forget after subscribing.
/// Idempotent and sticky (see `READY`): `tools/call` polls it for up to
/// `READY_WAIT` before emitting, then proceeds regardless.
#[tauri::command]
pub fn mcp_ready() {
    READY.store(true, Ordering::SeqCst);
}

/// Resolve a pending `tools/call` (also the future `listTools` round-trip,
/// if the renderer handler needs it). `result` is whatever the frontend
/// handler produced for the `mcp://tool-call` event with this `id`:
/// either an Electron-style tool result `{ok, summary, data?, error?}` or
/// a ready-made MCP CallToolResult `{content, structuredContent?, isError}`
/// — both are normalized in `normalize_tool_result`. Returns `false` when
/// no call is pending under `id` (already timed out / stopped / bogus id).
#[tauri::command]
pub fn mcp_respond(id: String, result: Value) -> bool {
    let sender = lock(registry()).remove(&id);
    match sender {
        Some(sender) => sender.send(result).is_ok(),
        None => false,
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

fn handle_connection(mut stream: TcpStream, app: AppHandle, token: Arc<Mutex<String>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    // Must exceed TOOL_CALL_TIMEOUT_MS: the reply is written after the wait.
    let _ = stream.set_write_timeout(Some(Duration::from_secs(180)));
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

    // Read the token live on every request so rotation applies at once.
    let expected = lock(&token).clone();
    if !token_matches(bearer_token(&request.headers), &expected) {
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

    match dispatch_payload(&parsed, &app) {
        None => write_response(&mut stream, 202, ""),
        Some(payload) => write_json(&mut stream, 200, &payload),
    }
}

// ---------------------------------------------------------------------------
// JSON-RPC dispatch (port of `core.ts` handleMcpMessage)
// ---------------------------------------------------------------------------

fn dispatch_payload(payload: &Value, app: &AppHandle) -> Option<Value> {
    match payload {
        Value::Array(messages) => {
            let responses: Vec<Value> = messages
                .iter()
                .filter_map(|message| handle_rpc_message(message, app))
                .collect();
            if responses.is_empty() {
                None
            } else {
                Some(Value::Array(responses))
            }
        }
        Value::Object(_) => handle_rpc_message(payload, app),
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

fn handle_rpc_message(message: &Value, app: &AppHandle) -> Option<Value> {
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
                    "name": "openeditor",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "instructions": "OpenEditor is a desktop video editor you can drive over MCP. \
                    Start with get_app_state (project, allowed paths) and get_capabilities \
                    (valid enums/ranges). Create or open a project, import media with \
                    import_media_from_path, edit with the typed tools (prefer batch_actions \
                    for many small edits), review with review_timeline / inspect_frames, then \
                    export_video. Exports are long-running: poll get_render_status or \
                    list_export_jobs instead of waiting on one call.",
            }),
        )),
        "notifications/initialized" | "notifications/cancelled" => None,
        "ping" => Some(rpc_reply(&id, json!({}))),
        "tools/list" => Some(rpc_reply(&id, json!({"tools": static_tools()}))),
        "tools/call" => {
            let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
            let has_name = params
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| !name.is_empty());
            if !has_name {
                return Some(rpc_error(&id, -32602, "Invalid params: missing tool name"));
            }
            let result = call_tool_via_renderer(app, &params);
            Some(rpc_reply(&id, result))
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

fn next_call_id() -> String {
    let counter = CALL_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!("mcp-{}-{counter:x}-{:x}", process::id(), nanos ^ counter)
}

fn emit_tool_call(app: &AppHandle, payload: &Value) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("main") {
        return window
            .emit(MCP_EVENT_TOOL_CALL, payload.clone())
            .map_err(|e| e.to_string());
    }
    app.emit(MCP_EVENT_TOOL_CALL, payload.clone())
        .map_err(|e| e.to_string())
}

/// Bounded queue-until-ready: poll `READY` every `READY_POLL` for up to
/// `READY_WAIT`, then return either way. Expiry is not an error — emitting
/// anyway preserves the pre-existing behavior (the emit is simply lost and
/// the 120 s `mcp_respond` wait times out) for headless tests / a renderer
/// that never registers, instead of hanging on readiness indefinitely.
/// No-op cost when already ready (the steady state).
fn wait_for_renderer_ready() {
    let deadline = Instant::now() + READY_WAIT;
    while !READY.load(Ordering::SeqCst) {
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(READY_POLL);
    }
}

/// Forward a `tools/call` to the renderer and wait (120 s) for
/// `mcp_respond`. The returned value is always a ready MCP CallToolResult;
/// bridge failures become `isError` tool results (Electron `core.ts`
/// `thrownToToolResult`), never JSON-RPC protocol errors.
fn call_tool_via_renderer(app: &AppHandle, params: &Value) -> Value {
    // Before emit: queue (bounded) until the renderer's listener exists,
    // so a call racing app startup is not emitted into the void.
    wait_for_renderer_ready();

    let mut effective_params = params.clone();
    if let Some(object) = effective_params.as_object_mut() {
        object
            .entry("arguments".to_string())
            .or_insert_with(|| json!({}));
    }

    let call_id = next_call_id();
    let (sender, receiver) = mpsc::channel::<Value>();
    lock(registry()).insert(call_id.clone(), sender);

    let payload = json!({
        "id": call_id,
        "method": "tools/call",
        "params": effective_params,
    });
    if let Err(error) = emit_tool_call(app, &payload) {
        lock(registry()).remove(&call_id);
        return tool_error_result(
            "UNAVAILABLE",
            &format!("failed to emit {MCP_EVENT_TOOL_CALL} event to the renderer: {error}"),
        );
    }

    match receiver.recv_timeout(Duration::from_millis(TOOL_CALL_TIMEOUT_MS)) {
        Ok(result) => normalize_tool_result(result),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            lock(registry()).remove(&call_id);
            tool_error_result(
                "TIMEOUT",
                &format!(
                    "MCP renderer 'callTool' timed out after {TOOL_CALL_TIMEOUT_MS}ms"
                ),
            )
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            tool_error_result("UNAVAILABLE", "MCP server shutting down")
        }
    }
}

// ---------------------------------------------------------------------------
// Tool-result normalization (port of `core.ts` toolResultContent)
// ---------------------------------------------------------------------------

fn default_hint(code: &str) -> Option<&'static str> {
    // Electron `MCP_ERROR_HINTS` (core.ts).
    match code {
        "NO_PROJECT" => Some("Call create_project or open_project_file first, then retry."),
        "NO_WINDOW" => Some("OpenEditor could not start its editor surface. Restart the app and retry."),
        "NOT_FOUND" => Some("Check the id or path with a list_* tool or get_app_state, then retry."),
        "OUTSIDE_ALLOWED_ROOTS" => Some("Use a path inside the allowed folders (see get_app_state), or ask the user to add the folder in Settings > MCP."),
        "UNSUPPORTED_TYPE" => Some("Use a supported media type. See get_capabilities for accepted formats."),
        "UNREADABLE" => Some("The file exists but could not be read. Check permissions and that it is not open for writing elsewhere."),
        "UNSUPPORTED" => Some("Use get_export_options or get_capabilities to see valid alternatives."),
        "INVALID_PARAMS" => Some("Fix the arguments to match the tool's inputSchema and retry."),
        "TIMEOUT" => Some("The editor did not answer in time. Long jobs keep running: poll get_render_status or list_export_jobs, or retry once the editor is idle."),
        "CONFIRMATION_REQUIRED" => Some("Ask the user to enable 'Allow agents to delete and export without asking' in Settings > MCP."),
        "TOOL_ERROR" => Some("Check the arguments with get_capabilities and the project state with get_editor_state, then retry."),
        "RENDERER_ERROR" => Some("The editor reported an error while running the tool. Read the message, check the project state with get_editor_state, then retry once."),
        "UNAVAILABLE" => Some("OpenEditor is shutting down or restarting. Wait a few seconds and retry."),
        "INTERNAL_ERROR" => Some("Retry once. If it persists, call get_app_state and restart OpenEditor."),
        _ => None,
    }
}

fn make_tool_error(summary: &str, code: &str, message: &str, hint: Option<String>) -> Value {
    let hint = hint.or_else(|| default_hint(code).map(str::to_string));
    let mut text = format!("{summary} ({code}: {message})");
    let mut error_object = Map::new();
    error_object.insert("code".to_string(), json!(code));
    error_object.insert("message".to_string(), json!(message));
    if let Some(hint) = &hint {
        text.push_str(&format!("\nHint: {hint}"));
        error_object.insert("hint".to_string(), json!(hint));
    }
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": true,
        "structuredContent": {"error": error_object},
    })
}

fn tool_error_result(code: &str, message: &str) -> Value {
    make_tool_error(message, code, message, None)
}

fn wrap_data_result(value: Value) -> Value {
    let text = match &value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    let structured = match &value {
        Value::Object(_) => value.clone(),
        other => json!({"result": other}),
    };
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": false,
        "structuredContent": structured,
    })
}

fn normalize_tool_result(result: Value) -> Value {
    let Some(object) = result.as_object() else {
        return wrap_data_result(result);
    };

    // Already a ready-made MCP CallToolResult.
    if object.contains_key("content") {
        let mut normalized = result;
        if let Some(map) = normalized.as_object_mut() {
            map.entry("isError".to_string()).or_insert_with(|| json!(false));
        }
        return normalized;
    }

    // Electron bridge envelope `{ok, result}` / `{ok:false, error:"..."}`.
    if let Some(ok) = object.get("ok").and_then(Value::as_bool) {
        if ok {
            if let Some(inner) = result.get("result") {
                if !object.contains_key("summary") {
                    return normalize_tool_result(inner.clone());
                }
            }
            let summary = object
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let data = object.get("data").filter(|v| !v.is_null()).cloned();
            let text = match &data {
                Some(data) => {
                    let pretty = serde_json::to_string_pretty(data).unwrap_or_default();
                    if summary.is_empty() {
                        pretty
                    } else {
                        format!("{summary}\n\n{pretty}")
                    }
                }
                None => summary,
            };
            let mut out = json!({
                "content": [{"type": "text", "text": text}],
                "isError": false,
            });
            if let Some(data) = data {
                let structured = match &data {
                    Value::Object(_) => data,
                    other => json!({"result": other}),
                };
                if let Some(map) = out.as_object_mut() {
                    map.insert("structuredContent".to_string(), structured);
                }
            }
            return out;
        }

        let summary = object
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let (code, message, hint) = match object.get("error") {
            Some(Value::Object(error)) => (
                error
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("TOOL_ERROR")
                    .to_string(),
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or(&summary)
                    .to_string(),
                error
                    .get("hint")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            ),
            Some(Value::String(error)) => (
                if summary.is_empty() {
                    "RENDERER_ERROR".to_string()
                } else {
                    "TOOL_ERROR".to_string()
                },
                error.clone(),
                None,
            ),
            _ => (
                "TOOL_ERROR".to_string(),
                if summary.is_empty() {
                    "Tool call failed".to_string()
                } else {
                    summary.clone()
                },
                None,
            ),
        };
        let summary = if summary.is_empty() { message.as_str() } else { &summary };
        return make_tool_error(summary, &code, &message, hint);
    }

    // Bare `{error: {code, message, hint?}}` without an `ok` flag.
    if let Some(Value::Object(error)) = object.get("error") {
        let code = error
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("TOOL_ERROR")
            .to_string();
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .unwrap_or("Tool call failed")
            .to_string();
        let hint = error
            .get("hint")
            .and_then(Value::as_str)
            .map(str::to_string);
        return make_tool_error(&message, &code, &message, hint);
    }
    if let Some(error) = object.get("error").and_then(Value::as_str) {
        return tool_error_result("TOOL_ERROR", error);
    }

    wrap_data_result(result)
}

// ---------------------------------------------------------------------------
// Static tools/list
// ---------------------------------------------------------------------------

/// Tool names enumerated from the Electron registry snapshot
/// `packages/agent/src/tool-list.snapshot.json` (the same catalog the
/// Electron renderer serves via `toMcpToolsAnnotated()`), in registry
/// order. Descriptions/schemas here are intentionally minimal/generic;
/// the authoritative definitions live in the renderer registry.
pub const TOOL_NAMES: &[&str] = &[
    "get_editor_state",
    "list_media",
    "list_tracks",
    "list_clips",
    "get_clip",
    "get_capabilities",
    "get_creation_capabilities",
    "get_creation_history",
    "critique_creation_scene",
    "solve_creation_ik",
    "evaluate_creation_material_graph",
    "simulate_creation_cloth",
    "probe_rigging_backend",
    "inspect_3d_model",
    "rig_humanoid_model",
    "list_motion_compositions",
    "list_creation_assets",
    "list_creation_scenes",
    "get_creation_asset",
    "get_creation_scene",
    "inspect_creation_product_parts",
    "validate_creation_state",
    "set_creation_object_transform",
    "set_creation_object_material",
    "apply_creation_material_preset",
    "apply_creation_xray_material",
    "apply_creation_surface_detail",
    "apply_creation_material_graph",
    "add_creation_procedural_texture",
    "export_creation_scene_gltf",
    "render_creation_scene_image",
    "bake_creation_asset",
    "bake_creation_texture",
    "set_creation_object_geometry",
    "remove_creation_scene_object",
    "apply_creation_bevel",
    "apply_creation_displacement",
    "apply_creation_boolean",
    "apply_creation_array",
    "apply_creation_texture_map",
    "set_creation_scene_environment",
    "set_creation_camera",
    "animate_creation_camera",
    "animate_creation_object",
    "animate_creation_exploded_view",
    "apply_creation_cloth_wave",
    "create_project",
    "list_projects",
    "open_project",
    "save_project",
    "update_project_settings",
    "rename_project",
    "set_canvas_background",
    "add_track",
    "duplicate_track",
    "remove_track",
    "rename_track",
    "reorder_track",
    "lock_track",
    "set_track_sync_lock",
    "hide_track",
    "mute_track",
    "set_track_solo_safe",
    "solo_track",
    "consolidate_track",
    "import_media_from_url",
    "delete_media",
    "rename_media",
    "add_clip",
    "remove_clip",
    "move_clip",
    "trim_clip",
    "split_clip",
    "slip_clip",
    "slide_clip",
    "roll_edit",
    "trim_to_playhead",
    "close_gap",
    "set_clip_speed",
    "set_clip_reverse",
    "set_clip_pitch_correction",
    "set_speed_ramp",
    "set_clip_stabilization",
    "set_clip_chroma_key",
    "set_clip_transform",
    "set_clip_blend_mode",
    "set_clip_blend_opacity",
    "add_video_effect",
    "remove_video_effect",
    "update_video_effect",
    "toggle_video_effect",
    "set_effect_order",
    "set_color_grading",
    "set_clip_volume",
    "set_clip_fade",
    "add_audio_automation",
    "add_audio_effect",
    "remove_audio_effect",
    "update_audio_effect",
    "toggle_audio_effect",
    "add_subtitle",
    "remove_subtitle",
    "update_subtitle",
    "import_srt",
    "set_subtitle_style",
    "add_keyframe",
    "remove_keyframe",
    "set_clip_keyframes",
    "add_transition",
    "update_transition",
    "remove_transition",
    "add_marker",
    "remove_marker",
    "update_marker",
    "create_text_clip",
    "update_text_clip",
    "remove_text_clip",
    "create_shape_clip",
    "update_shape_clip",
    "remove_shape_clip",
    "create_sticker_clip",
    "update_sticker_clip",
    "remove_sticker_clip",
    "create_svg_clip",
    "update_svg_clip",
    "remove_svg_clip",
    "create_motion_composition",
    "delete_motion_composition",
    "duplicate_motion_composition",
    "create_creation_3d_scene",
    "recover_motion_scene3d_to_creation",
    "sync_creation_scene_to_motion",
    "add_creation_scene_object",
    "add_creation_product_part",
    "add_creation_screen_stack",
    "add_creation_camera_module",
    "add_creation_product_internals",
    "add_creation_light_sweep",
    "add_creation_character",
    "pose_creation_character",
    "add_creation_particle_system",
    "duplicate_creation_object",
    "simulate_creation_rigid_drop",
    "simulate_creation_rigid_bodies",
    "bake_creation_cloth",
    "bake_creation_skinned_limb",
    "bake_creation_humanoid",
    "bake_creation_particles",
    "scatter_creation_objects",
    "add_creation_cutaway_plane",
    "add_creation_decal",
    "add_creation_ui_panel",
    "create_product_cinematic_scene",
    "add_creation_product_callout",
    "add_motion_layer",
    "apply_motion_template",
    "generate_ad_scene",
    "animate_layer",
    "list_motion_animatable_properties",
    "add_motion_keyframe",
    "move_motion_keyframe",
    "remove_motion_keyframe",
    "sync_motion_to_audio",
    "set_motion_beat_markers",
    "remove_motion_beat_marker",
    "apply_motion_preset_to_beats",
    "insert_motion_into_editor",
    "get_motion_composition",
    "render_motion_frame",
    "render_creation_preview",
    "set_motion_layer_transform",
    "set_motion_layer_name",
    "duplicate_motion_layer",
    "set_motion_layer_solo",
    "set_motion_layer_guide",
    "set_motion_layer_3d",
    "set_motion_layer_timing",
    "trim_motion_layer",
    "split_motion_layer",
    "slip_motion_layer",
    "ripple_delete_motion_layer",
    "ripple_motion_layers",
    "create_motion_null_controller",
    "add_motion_guide",
    "move_motion_guide",
    "remove_motion_guide",
    "set_motion_scene3d_lighting",
    "reorder_motion_layer",
    "remove_motion_layer",
    "update_motion_composition",
    "import_motion_font",
    "set_motion_text_style",
    "set_motion_text_content",
    "attach_motion_expression",
    "remove_motion_expression",
    "update_motion_expression",
    "toggle_motion_expression",
    "list_motion_expression_errors",
    "add_motion_expression_control",
    "list_motion_shaders",
    "create_ai_shader",
    "list_ai_shaders",
    "remove_ai_shader",
    "set_motion_shader_fill",
    "clear_motion_shader_fill",
    "add_motion_effect",
    "add_motion_shader_effect",
    "update_motion_effect",
    "transfer_motion_effect_stack",
    "remove_motion_effect",
    "toggle_motion_effect",
    "reorder_motion_effect",
    "add_motion_mask",
    "transfer_motion_mask_stack",
    "update_motion_mask",
    "remove_motion_mask",
    "set_motion_mask_path",
    "add_motion_mask_path_keyframe",
    "set_motion_track_matte",
    "set_motion_layer_blend_mode",
    "set_motion_layer_parent",
    "set_motion_layer_visibility",
    "set_motion_layer_lock",
    "add_motion_shape_modifier",
    "update_motion_shape_modifier",
    "remove_motion_shape_modifier",
    "add_motion_shape_group",
    "add_motion_shape_to_group",
    "update_motion_shape_item",
    "remove_motion_shape_item",
    "move_motion_shape_item",
    "add_motion_shape_group_operator",
    "update_motion_shape_group_operator",
    "remove_motion_shape_group_operator",
    "merge_motion_shape_layers",
    "add_motion_text_animator",
    "update_motion_text_animator",
    "add_motion_text_shader_animator",
    "remove_motion_text_animator",
    "set_motion_camera",
    "add_motion_marker",
    "update_motion_marker",
    "remove_motion_marker",
    "animate_motion_camera",
    "animate_motion_light",
    "set_motion_light_style",
    "set_motion_blur",
    "set_motion_layer_motion_blur",
    "add_motion_light",
    "update_motion_light",
    "remove_motion_light",
    "create_motion_variable",
    "update_motion_variable",
    "delete_motion_variable",
    "bind_motion_variable",
    "unbind_motion_variable",
    "import_svg_composition",
    "import_lottie_composition",
    "import_figma_composition",
    "add_motion_layers",
    "set_motion_shape_style",
    "add_motion_ui_component",
    "arrange_motion_layers",
    "align_motion_layers",
    "distribute_motion_layers",
    "group_motion_layers",
    "ungroup_motion_layers",
    "set_motion_group_auto_layout",
    "precompose_motion_layers",
    "add_motion_component_instance",
    "set_motion_time_remap",
    "set_motion_instance_overrides",
    "disintegrate_motion_layer",
    "morph_motion_layers",
    "add_motion_cursor_click",
    "import_image_layer",
    "add_motion_3d_object",
    "morph_motion_shape",
    "set_motion_shape_path",
    "edit_motion_shape_path_point",
    "insert_motion_shape_path_point",
    "remove_motion_shape_path_point",
    "add_motion_shape_path_keyframe",
    "transform_motion_keyframes",
    "copy_motion_keyframes",
    "paste_motion_keyframes",
    "add_motion_3d_scene",
    "add_scene_object",
    "set_motion_scene_object",
    "remove_motion_scene_object",
    "set_motion_scene_camera",
    "animate_scene_camera",
    "set_model_animation",
    "animate_scene_object",
    "animate_motion_layers",
    "execute_action",
    "batch_actions",
    "export_motion_video",
    "queue_motion_render",
    "run_motion_render_queue",
    "list_motion_render_queue",
    "cancel_motion_render_item",
    "get_project_manifest",
    "get_activity_map",
    "get_transcript",
    "set_edit_policy",
    "annotate_segment",
    "get_edit_summary",
    "override_cut",
    "preview_frame",
    "export_video",
    "export_audio",
    "ripple_delete_clip",
    "track_select_clips",
    "trim_edit_point",
    "delete_gap",
    "set_track_target",
    "set_source_patch",
    "add_edit",
    "open_in_source_monitor",
    "set_source_in_out",
    "insert_from_source",
    "overwrite_from_source",
    "roll_trim",
    "slide_trim",
    "rate_stretch",
    "make_split_edit",
    "extend_edit",
    "insert_media",
    "overwrite_media",
    "lift_range",
    "extract_range",
    "add_edit_all_tracks",
    "match_frame",
    "reverse_match_frame",
    "list_clip_markers",
    "add_clip_marker",
    "remove_clip_marker",
    "detect_scenes",
    "apply_scene_cuts",
    "open_scopes",
    "close_scopes",
    "get_scope_stats",
    "list_pro_effects",
    "add_hsl_secondary",
    "set_secondary_qualifier",
    "grab_still",
    "toggle_comparison",
    "set_clip_mask_path",
    "export_timeline_xml",
    "import_timeline_xml",
    "add_track_audio_effect",
    "set_track_audio_effect_param",
    "remove_track_audio_effect",
    "set_track_automation",
    "create_bus",
    "update_bus",
    "remove_bus",
    "set_track_output",
    "add_send",
    "set_send_level",
    "export_stems",
    "measure_loudness",
    "normalize_clip_loudness",
    "list_color_library",
    "save_look",
    "apply_look",
    "delete_look",
    "save_clip_lut_to_library",
    "apply_library_lut",
    "remove_clip_lut",
    "export_lut_cube",
    "get_caption_transcript",
    "export_captions",
    "caption_qc",
    "import_captions",
    "rename_speaker",
    "merge_speakers",
    "transcript_cut_range",
    "remove_filler_words",
    "remove_pauses",
    "set_text_scroll",
    "set_caption_style",
    "list_saved_styles",
    "save_text_style",
    "save_caption_style",
    "apply_saved_style",
    "delete_saved_style",
    "list_bins",
    "create_bin",
    "move_to_bin",
    "rename_bin",
    "delete_bin",
    "set_label",
    "set_media_log",
    "find_media",
    "list_smart_bins",
    "create_smart_bin",
    "delete_smart_bin",
    "make_subclip",
    "interpret_footage",
    "set_source_channel_layout",
    "get_source_channel_layout",
    "set_clip_channel_map",
    "set_source_channel_patch",
    "list_sequences",
    "create_sequence",
    "open_sequence",
    "nest_clips",
    "list_graphic_templates",
    "insert_graphic_template",
    "set_template_parameter",
    "save_graphic_template",
    "set_sequence_frame_size",
    "list_multicam_sources",
    "create_multicam",
    "switch_angle",
    "record_multicam_cuts",
    "flatten_multicam",
    "render_in_to_out",
    "delete_render_files",
    "get_render_status",
    "get_export_options",
    "queue_export",
    "list_export_jobs",
    "cancel_export_job",
    "export_image_sequence",
    "export_gif",
    "import_media_from_path",
    "open_project_file",
    "save_project_as",
    "import_timeline_from_path",
    "get_app_state",
    "dismiss_onboarding",
    "get_project_fonts",
    "create_proxies",
    "attach_proxies",
    "toggle_proxies",
    "list_proxies",
    "set_ingest_preset",
    "set_proxy_format",
    "retry_failed_proxies",
    "copy_media_to_project",
    "relink_media",
    "track_motion",
    "attach_track",
    "correct_track_point",
    "get_motion_track",
    "get_audio_latency_report",
    "analyze_audio_issues",
    "add_audio_repair",
    "enhance_speech",
    "queue_stems_export",
    "list_effect_params",
    "set_effect_param_keyframe",
    "remove_effect_param_keyframe",
    "duplicate_video_effect",
    "list_effect_presets",
    "save_effect_preset",
    "apply_effect_preset",
    "delete_effect_preset",
    "export_effect_presets",
    "import_effect_presets",
    "list_transitions",
    "get_morph_cut_status",
    "save_transition_preset",
    "delete_transition_preset",
    "set_default_transition",
    "apply_transition_preset",
    "apply_default_transition",
    "export_transition_presets",
    "import_transition_presets",
    "list_clip_keyframes",
    "set_keyframe_interpolation",
    "set_keyframe_handles",
    "sample_keyframes",
    "copy_keyframes_to_clip",
    "set_clip_time_interpolation",
    "get_clip_time_interpolation",
    "set_sequence_vr_properties",
    "set_clip_vr_properties",
    "get_vr_properties",
    "reframe_360_to_flat",
    "list_spectral_regions",
    "add_spectral_region",
    "update_spectral_region",
    "remove_spectral_region",
    "find_spectral_tones",
    "remove_spectral_tones",
    "remove_spectral_clicks",
    "add_spectral_magic_wand",
    "add_spectral_harmonic_region",
    "reduce_reverb",
    "set_speech_background_balance",
    "review_timeline",
    "inspect_frames",
    "describe_video_effects",
    "create_custom_effect",
    "add_media_overlay",
];

fn static_tools() -> Value {
    Value::Array(
        TOOL_NAMES
            .iter()
            .map(|name| {
                json!({
                    "name": name,
                    "description": format!(
                        "OpenEditor tool `{name}`. Arguments are validated by the renderer tool registry; \
                         this static listing uses a permissive schema (see get_capabilities and get_editor_state)."
                    ),
                    "inputSchema": {"type": "object", "additionalProperties": true},
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn token_from_entropy_hex_encodes_32_bytes() {
        // Known vector: encoding is a pure function of the entropy
        // bytes (same 64-char lowercase-hex shape as the old generator).
        let bytes: [u8; 32] = std::array::from_fn(|i| i as u8);
        assert_eq!(
            token_from_entropy(&bytes),
            "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"
        );
        assert_eq!(token_from_entropy(&[0u8; 32]).len(), 64);
        assert_ne!(token_from_entropy(&[0u8; 32]), token_from_entropy(&[1u8; 32]));
    }

    #[test]
    fn random_state_fallback_varies_and_is_not_the_old_seeded_prng() {
        // The fallback must not be a deterministic xorshift-style
        // function of guessable inputs alone: across successive calls
        // (counter incremented as `generate_token` does, a fresh
        // OS-seeded `RandomState` per block inside std) the outputs
        // must differ. (Probabilistic sanity: a 256-bit collision is
        // not a concern. Deliberately not asserted for identical
        // repeated inputs — std need not guarantee that case.)
        let a = token_bytes_from_random_state(7, 1_700_000_000_000_000_000, 4242);
        let b = token_bytes_from_random_state(8, 1_700_000_000_000_000_000, 4242);
        assert_ne!(a, b);
        assert_ne!(
            token_from_entropy(&a),
            token_from_entropy(&[0u8; 32]),
            "fallback output must not be the all-zero token"
        );
    }

    #[test]
    fn successive_generated_tokens_differ() {
        // Length/format preserved across a loop, and tokens are
        // pairwise distinct (probabilistic sanity for OS entropy:
        // /dev/urandom where available, RandomState fallback else).
        let mut seen = std::collections::HashSet::new();
        for _ in 0..16 {
            let token = generate_token();
            assert_eq!(token.len(), 64);
            assert!(
                token.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "token must be lowercase hex: {token}"
            );
            assert!(seen.insert(token), "generated tokens must differ");
        }
    }
}
