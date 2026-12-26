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
//! // `state.clips = /* project timeline_clips to McpClipInfo rows */ vec![];`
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
//! //         // DeleteClip / TrimClip / SplitClip arms likewise apply
//! //         // the indexed edit (see `update_mcp` in app.rs).
//! //     }
//! // }
//! ```
//!
//! Transport contract (mirrors desktop-tauri `mcp.rs` / Electron
//! `http-server.ts`):
//! - binds `127.0.0.1:0` (loopback only, ephemeral port); `start_native_mcp`
//!   returns `None` gracefully if the bind or `local_addr` lookup fails.
//! - `POST /mcp` only (405 otherwise), `Authorization: Bearer <token>`
//!   checked with a constant-time compare (401 otherwise). Headers are
//!   parsed and the checks run in desktop-tauri order — method, then
//!   bearer token, then path (404) — *before* the request body is read,
//!   so an unauthenticated caller cannot force a body read/allocation
//!   (audit F4). Chunked-encoding and body-size checks run next (still
//!   before the body read). The whole request (headers + body) also has
//!   an overall read deadline (`TOTAL_READ_TIMEOUT`), not just the
//!   per-read socket timeout, so a slow-drip peer cannot pin a
//!   connection thread indefinitely. At most [`MAX_MCP_CONNECTIONS`]
//!   connection threads run at once: a slot is try-acquired
//!   (non-blocking) at accept time, before `handle_connection`, and
//!   released by an RAII guard when the handler returns. A connection
//!   accepted while all slots are taken gets an immediate
//!   `503 {"error":"too many connections"}` and is closed without
//!   spawning a thread — that overflow path intentionally bypasses
//!   auth/body handling (shedding unauthenticated flood traffic before
//!   any thread is spent on it is the point of the cap); admitted
//!   connections keep the auth-before-body ordering unchanged.
//! - endpoint descriptor written atomically (temp file + rename, mode 0600
//!   on unix) to `~/.openreel/mcp-endpoint.json` as `{url, port, token}` —
//!   the same file the stdio shim reads; `OPENREEL_MCP_ENDPOINT_FILE`
//!   overrides the path, as in Electron `shared/mcp.ts` and desktop-tauri.
//!   Write failures are logged and non-fatal (the server still runs).
//!
//! JSON-RPC surface: `initialize`, `notifications/initialized` +
//! `notifications/cancelled` (202 empty), `ping`, `tools/list`,
//! `tools/call`, `resources/list`, `resources/read`, `prompts/list`,
//! `prompts/get`; anything else is
//! `-32601` (unknown notifications are dropped with 202). Batch arrays
//! are handled sequentially, as in
//! desktop-tauri. `tools/call` is served in-process from the
//! [`NativeMcpState`] snapshot: `get_app_state`, `get_timeline_state`,
//! `get_timeline_summary`, `get_selected_clip`, `get_project_info`,
//! `get_playback_state`, `list_pending_actions`, `list_clips`,
//! `get_clip`, `get_capabilities`, `list_transitions`,
//! `get_export_options` and `get_mcp_endpoint_status` are read-only
//! reports (`list_pending_actions` peeks at the snapshot's queued
//! actions without draining them; draining remains the app-side
//! [`NativeMcpState::take_pending_actions`] consumption point;
//! `list_clips` / `get_clip` read the [`NativeMcpState::clips`] mirror,
//! empty until app wiring fills it). `seek` validates and
//! clamps its target, then queues a [`PendingAction::Seek`] into the
//! live state, and `select_clip` likewise queues a
//! [`PendingAction::SelectClip`] for a non-empty trimmed label
//! (connection threads re-take the shared `Mutex` briefly
//! for this; snapshot clones are read views and are never mutated).
//! The mutating clip tools (`delete_clip`, `trim_clip`, `split_clip`)
//! validate their `index` against the snapshot clip mirror (an
//! out-of-range index is a tool error and queues nothing), clamp their
//! numeric arguments, and queue [`PendingAction::DeleteClip`] /
//! [`PendingAction::TrimClip`] / [`PendingAction::SplitClip`] likewise;
//! their `index` is the [`McpClipInfo::index`] snapshot position from
//! `list_clips`. Every mutating tool (including `seek` / `select_clip`)
//! is gated in `call_tool` by the confirmation policy: under
//! [`McpConfirmationPolicy::ConfirmMutations`] a mutating call returns a
//! `CONFIRMATION_REQUIRED` tool error ("confirmation required") and
//! queues nothing, until confirmation is supplied out-of-band by
//! flipping [`NativeMcpState::confirmation_policy`] back to
//! [`McpConfirmationPolicy::AllowAll`] (the app/settings follow-up owns
//! that flip; there is no per-call confirmation flag).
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
//! Stdio transport core (MIGRATION 3.13.1): [`run_stdio_reader`] is the
//! pure-ish, testable counterpart to the HTTP loop — one JSON-RPC
//! message per line (MCP stdio framing) from any `BufRead`, dispatched
//! through the same `dispatch_payload` / `handle_rpc_message` /
//! `call_tool` logic the HTTP handler uses, with one compact JSON
//! response line (flushed) per request. It takes a borrowed
//! `&NativeMcpState` snapshot (whose `path_guard` carries the T1663
//! policy unchanged), so locally-dispatched mutating calls
//! (`seek` / `select_clip` / `delete_clip` / `trim_clip` /
//! `split_clip`) report `queued: false` honestly (and remain subject
//! to the confirmation gate) — in `StdioProxy` mode they instead
//! queue on the GUI host and its honest `queued` result is relayed
//! verbatim. No real stdin thread is spawned in
//! the app yet (follow-up wiring note on [`run_stdio_reader`]).
//! Endpoint discovery + stdio proxy (slice 0 discovery, slice 1
//! proxying): on entry `run_stdio_reader` logs to stderr whether the
//! GUI listener's endpoint file (`endpoint_file_path`) was discovered
//! (see [`discover_mcp_endpoint`] / [`parse_mcp_endpoint`]) or not. A
//! discovered endpoint selects [`McpTransportMode::StdioProxy`] (see
//! [`stdio_transport_mode_for`]): `initialize`, `tools/list` and
//! `tools/call` are then forwarded to the GUI host over a bounded
//! loopback HTTP POST (see the `McpTransportMode` docs for the
//! rediscovery-once-and-retry rule, the local-snapshot fallback with
//! its `proxyFallback` note, and the protocol-error path that never
//! fabricates `queued`/`applied`); every other method stays local.
//! POLICY (T2941 item 4, decided for slice 1): forwarded `tools/call`s
//! still pass this host's local confirmation + path-guard gates
//! pre-forward, and the GUI host applies its own gates again on
//! receipt — see the `McpTransportMode` docs for the double-gate
//! consequence. The self-endpoint guard (discovered port == this
//! state's own
//!   `running` port) selects Local instead, so a host never proxies
//!   to itself. `get_mcp_endpoint_status` is never forwarded: it
//!   reports this host's transport (redacted; token presence only,
//!   never the token value).
//!
//! Token entropy caveat (audit F1): the bearer token is 32 bytes
//! hex-encoded (64 lowercase hex chars, same shape as before). On Unix
//! the bytes are read directly from `/dev/urandom`. Where that is
//! unavailable (non-Unix platforms, or the read fails) the fallback
//! hashes `(counter, time-nanos, pid, heap address, block index)` with a
//! *fresh* `std::collections::hash_map::RandomState` per 8-byte block.
//! Honest basis: that fallback's security relies entirely on std's
//! internal OS seeding of `RandomState`'s SipHash keys (getrandom /
//! BCRYPT etc. inside std, per platform) — *not* on our seed mixing,
//! whose inputs (nanos/pid/counter/address) are guessable and add no
//! relied-upon entropy. `RandomState` is a hashing key source, not a
//! general-purpose CSPRNG API, so the `/dev/urandom` path is preferred
//! where available; no new crate dependency (e.g. `getrandom`) is taken.
//! Loopback binding plus the 0600 endpoint file remain the mitigations
//! against same-user attackers, who can read the endpoint file anyway.
//!
//! Gaps vs desktop-tauri `mcp.rs` (intentional, tracked for follow-up):
//! - No renderer bridge: desktop-tauri forwards every `tools/call` to the
//!   webview (`mcp://tool-call` + `mcp_respond`, 120 s wait, readiness
//!   queue); this host answers the default tools directly from the
//!   [`NativeMcpState`] snapshot and has no other tool handlers yet. The
//!   499-tool registry arrives in later waves; `tools/list` here serves
//!   whatever names/descriptions the app has registered in
//!   [`NativeMcpState::tools`] (default: `get_app_state`,
//!   `get_timeline_state`, `get_selected_clip`, `seek`,
//!   `get_project_info`, `get_playback_state`, `list_pending_actions`,
//!   `select_clip`, `list_clips`, `get_clip`, `get_timeline_summary`,
//!   `delete_clip`, `trim_clip`, `split_clip`, `get_capabilities`,
//!   `list_transitions`, `get_export_options`,
//!   `get_mcp_endpoint_status`),
//!   each with its own
//!   `inputSchema` ([`NativeToolInfo::input_schema`]): `seek` requires
//!   numeric `time_sec`, `select_clip` requires string `label`,
//!   `get_clip` / `delete_clip` / `trim_clip` / `split_clip` require
//!   integer `index` (`trim_clip` also takes optional numeric
//!   `start_sec` / `duration_sec`, at least one required, and
//!   `split_clip` requires numeric `at_sec`); the remaining tools keep the
//!   permissive `{type: object, properties: {}}` schema (plus
//!   `additionalProperties: true`, as before). Entries carry MCP
//!   `annotations` hints (see [`NativeToolAnnotations`]); still no
//!   `_meta`. `select_clip` queues a [`PendingAction::SelectClip`] like
//!   `seek` queues a seek (honest `applied: false`); `list_clips` /
//!   `get_clip` read the [`NativeMcpState::clips`] mirror, which is
//!   empty until the app fills it in `update_mcp` (deferred app wiring,
//!   see the wiring note above — an empty mirror lists empty and every
//!   `get_clip` index is then an unknown-index `-32602` error).
//!   The three catalog tools (`get_capabilities`, `list_transitions`,
//!   `get_export_options`) are pure: they read the static built-in
//!   tables in `crate::transitions` / `crate::export` /
//!   `crate::effects` (plus, for `get_capabilities`, this snapshot's
//!   registered tool names), so they answer identically over HTTP
//!   and stdio with no app mirroring. Project/library/user presets
//!   and per-clip effect instances are NOT served (no such snapshot
//!   mirror exists yet).
//! - Token rotation, status query, and stop are lib-level functions
//!   over [`NativeMcpState`] ([`rotate_mcp_token`] /
//!   [`mcp_server_status`] / [`stop_native_mcp`], the desktop-tauri
//!   `mcp_rotate_token` / `mcp_get_status` / `stop_mcp_server`
//!   counterparts): the bearer token lives in the state and is read
//!   per request, so a rotation rejects the old token immediately and
//!   rewrites the endpoint file (while running); stop signals the
//!   shared shutdown flag and wakes the blocking accept loop with a
//!   dummy loopback connection so its thread exits. Calling
//!   `start_native_mcp` twice still binds a second listener and
//!   rewrites the endpoint file (last wins); stop then signals the
//!   shared flag for every listener and wakes the current port.
//! - No protocol-version negotiation: `initialize` always answers
//!   `2025-11-25`, exactly like desktop-tauri (Electron negotiates down).
//! - `instructions` is a short string, not the full Electron
//!   `MCP_INSTRUCTIONS` text (desktop-tauri does the same).
//! - No client tracking or watch-folder origin bypass; chunked
//!   `Transfer-Encoding` requests are rejected (400), clients must
//!   send `Content-Length` — all as in desktop-tauri. The
//!   confirmation policy is enforced lib-side in `call_tool`
//!   ([`McpConfirmationPolicy`] / [`MUTATING_MCP_TOOLS`]): under
//!   `ConfirmMutations` mutating tools are blocked with a
//!   `CONFIRMATION_REQUIRED` tool error and queue nothing; supplying
//!   confirmation out-of-band (flipping the policy to `AllowAll`) and
//!   settings persistence are app follow-ups (see
//!   [`NativeMcpState::confirmation_policy`]).
//! - Body cap mirrors Electron/desktop-tauri: 4 MiB.
//! - Path-guard policy (MIGRATION 3.13.1, enforced T2239):
//!   [`McpPathGuard`] plus [`resolve_guarded_path`] are a pure
//!   lexical policy layer, and `call_tool` runs a pre-dispatch path
//!   guard before every branch: any supplied path-shaped argument
//!   (see [`PATH_ARGUMENT_KEYS`]) must pass
//!   [`NativeMcpState::guard_path`] or the call is a
//!   `PATH_NOT_ALLOWED` tool error and nothing is queued/executed.
//!   No current tool consumes a filesystem-path argument (`seek`
//!   takes a numeric `time_sec`, `select_clip` a `label`, the clip
//!   tools an `index` plus numeric times, the read-only reporters
//!   no arguments), so path-less calls are unaffected; a future
//!   path-taking tool must ALSO use only the normalized path
//!   `guard_path` returns before any filesystem access. The
//!   default guard is deny-all (empty `allowed_roots` fails
//!   closed — the settings default, copied into the live state by
//!   the app at MCP start and on every settings save via
//!   [`NativeMcpState::set_allowed_roots`]); callers opt in by
//!   assigning [`NativeMcpState::path_guard`] directly (e.g. under
//!   the app lock) or, before wrapping the state in
//!   `Arc<Mutex<_>>`, via the
//!   [`NativeMcpState::with_allowed_roots`] builder. The check is
//!   lexical only (P0): `.`/`..` are normalized without touching the
//!   filesystem and containment is a component-prefix match, so a
//!   symlink planted inside an allowed root and pointing outside it is
//!   NOT detected — a future real resolver must canonicalize against
//!   the filesystem (or open safely) before use.

use std::collections::{hash_map::RandomState, HashMap, VecDeque};
use std::env;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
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
/// `uri` of the sole static resource served by `resources/list` and
/// `resources/read`: the current project info from the state snapshot.
pub const PROJECT_INFO_RESOURCE_URI: &str = "openeditor://project-info";
/// `mimeType` of the `resources/read` contents for
/// [`PROJECT_INFO_RESOURCE_URI`] (the contents text is JSON).
pub const PROJECT_INFO_RESOURCE_MIME_TYPE: &str = "application/json";
/// `name` of the sole static prompt served by `prompts/list` and
/// `prompts/get`: summarize the current project from its snapshot.
pub const SUMMARIZE_PROJECT_PROMPT_NAME: &str = "summarize_project";
/// `description` of [`SUMMARIZE_PROJECT_PROMPT_NAME`], reported by both
/// `prompts/list` and `prompts/get`.
pub const SUMMARIZE_PROJECT_PROMPT_DESCRIPTION: &str =
    "Summarize the current project structure";
/// Maximum number of concurrent MCP connection threads (audit F4
/// remainder): slots are try-acquired non-blocking at accept time; a
/// connection arriving while this many are in flight gets an immediate
/// `503 {"error":"too many connections"}` and is closed without
/// spawning a thread (see the accept loop).
pub const MAX_MCP_CONNECTIONS: usize = 16;

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Overall deadline for reading one whole request (headers + body),
/// counted from `handle_connection` entry (audit F4). The per-read
/// socket timeout above resets on every successful read, so without
/// this a peer dripping one byte every <30 s could pin the connection
/// thread (and its buffers) indefinitely; with it, cumulative reads
/// are bounded and expiry drops the connection silently — the same
/// outcome as a per-read timeout / peer close, with no new response
/// shape invented.
const TOTAL_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Stdio-proxy forwarder bounds (proxy slice 1): a forwarded request is
/// one bounded `TcpStream` POST to the discovered GUI endpoint — finite
/// connect/write/read timeouts plus an overall deadline for reading the
/// response, so a hung GUI listener cannot pin a stdio dispatch thread
/// indefinitely. Response headers/body reuse the server side's caps
/// ([`MAX_HEADER_BYTES`] / [`MAX_BODY_BYTES`], the 4 MiB body cap).
const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const PROXY_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const PROXY_READ_TIMEOUT: Duration = Duration::from_secs(5);
const PROXY_TOTAL_TIMEOUT: Duration = Duration::from_secs(10);

static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Per-write counter making endpoint temp-file names unique within a
/// process: pid alone collides when a start and a token rotation (or
/// two starts) write near-simultaneously, letting one rename steal or
/// strand the other's temp file.
static ENDPOINT_WRITE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Lock recovering from poisoning: app state must stay usable even if a
/// connection thread panicked while holding it (desktop-tauri `lock()`).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------

/// MCP `ToolDefinition.annotations` hints (2025-11-25), serialized by
/// [`tools_list_value`] as `readOnlyHint` / `destructiveHint` /
/// `idempotentHint` / `openWorldHint` — spellings mirror the in-repo
/// `McpToolAnnotations` interface in `packages/agent/src/mcp-tools.ts`.
/// All hints are advisory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct NativeToolAnnotations {
    #[serde(rename = "readOnlyHint")]
    pub read_only_hint: bool,
    #[serde(rename = "destructiveHint")]
    pub destructive_hint: bool,
    #[serde(rename = "idempotentHint")]
    pub idempotent_hint: bool,
    #[serde(rename = "openWorldHint")]
    pub open_world_hint: bool,
}

impl NativeToolAnnotations {
    /// Read-only report (`get_*`, `list_pending_actions`): repeating it
    /// changes nothing, and it touches neither the local project nor
    /// anything outside it.
    pub const READ_ONLY: Self = Self {
        read_only_hint: true,
        destructive_hint: false,
        idempotent_hint: true,
        open_world_hint: false,
    };
    /// Non-read-only but non-destructive and idempotent (`seek`:
    /// seeking to the same target twice yields the same result).
    pub const IDEMPOTENT: Self = Self {
        read_only_hint: false,
        destructive_hint: false,
        idempotent_hint: true,
        open_world_hint: false,
    };
    /// Destructive and non-idempotent (`delete_clip`: deleting by
    /// snapshot index twice deletes a different second clip once the
    /// first removal shifts the mirror).
    pub const DESTRUCTIVE: Self = Self {
        read_only_hint: false,
        destructive_hint: true,
        idempotent_hint: false,
        open_world_hint: false,
    };
    /// Conservative default for tools registered without declared
    /// annotations ([`NativeToolInfo::new`]): claim neither read-only,
    /// idempotent nor non-destructive for undeclared behaviour.
    pub const UNKNOWN: Self = Self {
        read_only_hint: false,
        destructive_hint: true,
        idempotent_hint: false,
        open_world_hint: false,
    };
}

/// Permissive `inputSchema` for tools with no declared parameters (all
/// read-only reporters and tools registered without a specific schema):
/// an object taking no described properties, with additional properties
/// allowed — the pre-per-tool-schema generic shape desktop-tauri's
/// static listing used for every tool.
pub fn permissive_input_schema() -> Value {
    json!({"type": "object", "properties": {}, "additionalProperties": true})
}

/// `seek` input schema: required numeric `time_sec` (seconds). The
/// long-standing `positionSec` key (and the other aliases
/// [`seek_requested_sec`] accepts) remains accepted host-side and is
/// listed as a property; `additionalProperties` stays permissive for
/// those aliases.
fn seek_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "time_sec": {
                "type": "number",
                "description": "Target playhead position in seconds; clamped to [0, durationSec] when a duration is known.",
            },
            "positionSec": {
                "type": "number",
                "description": "Alias for time_sec, also accepted.",
            },
        },
        "required": ["time_sec"],
        "additionalProperties": true,
    })
}

/// `select_clip` input schema: required string `label` (a clip label,
/// non-empty after trimming).
fn select_clip_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "label": {
                "type": "string",
                "description": "Label of the clip to select; must be non-empty after trimming.",
            },
        },
        "required": ["label"],
        "additionalProperties": true,
    })
}

/// `get_clip` input schema: required integer `index` (zero-based
/// position in the [`NativeMcpState::clips`] mirror, as listed by
/// `list_clips`).
fn get_clip_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "index": {
                "type": "integer",
                "minimum": 0,
                "description": "Zero-based index of the clip in the mirrored clip list (see list_clips).",
            },
        },
        "required": ["index"],
        "additionalProperties": true,
    })
}

/// `delete_clip` input schema: required integer `index` (zero-based
/// position in the [`NativeMcpState::clips`] mirror, as listed by
/// `list_clips`).
fn delete_clip_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "index": {
                "type": "integer",
                "minimum": 0,
                "description": "Zero-based index of the clip to delete in the mirrored clip list (see list_clips).",
            },
        },
        "required": ["index"],
        "additionalProperties": true,
    })
}

/// `trim_clip` input schema: required integer `index` plus optional
/// numeric `start_sec` / `duration_sec` (at least one of the two must
/// be supplied; enforced host-side in `call_tool`).
fn trim_clip_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "index": {
                "type": "integer",
                "minimum": 0,
                "description": "Zero-based index of the clip to trim in the mirrored clip list (see list_clips).",
            },
            "start_sec": {
                "type": "number",
                "description": "New absolute timeline start in seconds; clamped to >= 0. When duration_sec is omitted the clip end stays fixed.",
            },
            "duration_sec": {
                "type": "number",
                "description": "New duration in seconds; clamped to at least the minimum trim duration. When start_sec is omitted the clip start stays fixed.",
            },
        },
        "required": ["index"],
        "additionalProperties": true,
    })
}

/// `split_clip` input schema: required integer `index` and numeric
/// `at_sec` (absolute timeline time strictly inside the clip splits it).
fn split_clip_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "index": {
                "type": "integer",
                "minimum": 0,
                "description": "Zero-based index of the clip to split in the mirrored clip list (see list_clips).",
            },
            "at_sec": {
                "type": "number",
                "description": "Absolute timeline time in seconds to split the clip at; clamped to the clip's [startSec, startSec+durationSec] span from the snapshot.",
            },
        },
        "required": ["index", "at_sec"],
        "additionalProperties": true,
    })
}

/// One entry in the `tools/list` registry served by this host.
///
/// `input_schema` is serialized as `inputSchema` by [`tools_list_value`]
/// (and by the `Serialize` derive): each tool carries its own schema
/// instead of the former single generic one. Tools built with
/// [`NativeToolInfo::new`] / [`NativeToolInfo::new_with_annotations`]
/// default to [`permissive_input_schema`]; declare a specific schema
/// with [`NativeToolInfo::with_input_schema`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NativeToolInfo {
    pub name: String,
    pub description: String,
    pub annotations: NativeToolAnnotations,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

impl NativeToolInfo {
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            annotations: NativeToolAnnotations::UNKNOWN,
            input_schema: permissive_input_schema(),
        }
    }

    pub fn new_with_annotations(
        name: impl Into<String>,
        description: impl Into<String>,
        annotations: NativeToolAnnotations,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            annotations,
            input_schema: permissive_input_schema(),
        }
    }

    /// Attach a per-tool `inputSchema` (see [`permissive_input_schema`]
    /// for the default applied by the other constructors).
    pub fn with_input_schema(mut self, input_schema: Value) -> Self {
        self.input_schema = input_schema;
        self
    }
}

/// Tool names/descriptions registered by default: the tools this minimal
/// host actually implements in-process. Later waves replace/extend this
/// with the full editor tool registry. Each entry also declares its MCP
/// `annotations` (see [`NativeToolAnnotations`]) and its per-tool
/// `inputSchema` (see [`NativeToolInfo::input_schema`]); `seek`,
/// `select_clip`, `delete_clip`, `trim_clip` and `split_clip` are the
/// non-read-only (mutating, see [`MUTATING_MCP_TOOLS`]) default tools.
pub fn default_tools() -> Vec<NativeToolInfo> {
    vec![
        NativeToolInfo::new_with_annotations(
            "get_app_state",
            "Report what the native editor is doing right now, without needing \
             its window: appVersion, route, projectOpen/projectName, \
             playheadSec, durationSec and selectedClipLabel. Read-only; \
             works with no project open.",
            NativeToolAnnotations::READ_ONLY,
        ),
        NativeToolInfo::new_with_annotations(
            "get_timeline_state",
            "Report the timeline position from the native editor snapshot: \
             playheadSec and durationSec. Read-only; durationSec is 0 when \
             no timeline duration has been reported.",
            NativeToolAnnotations::READ_ONLY,
        ),
        NativeToolInfo::new_with_annotations(
            "get_selected_clip",
            "Report the currently selected clip from the native editor \
             snapshot: selected (bool) and selectedClipLabel (null when \
             nothing is selected). Read-only.",
            NativeToolAnnotations::READ_ONLY,
        ),
        NativeToolInfo::new_with_annotations(
            "seek",
            "Queue a seek of the native editor playhead: pass \
             time_sec (seconds; positionSec is also accepted as an \
             alias). The target is clamped to [0, durationSec] when a \
             duration is known, queued for the editor to apply, and \
             reported as targetSec with queued true (applied is false \
             until the editor drains it).",
            NativeToolAnnotations::IDEMPOTENT,
        )
        .with_input_schema(seek_input_schema()),
        NativeToolInfo::new_with_annotations(
            "get_project_info",
            "Report the current project from the native editor snapshot: \
             projectName (null when no project is open) and route. \
             Read-only.",
            NativeToolAnnotations::READ_ONLY,
        ),
        NativeToolInfo::new_with_annotations(
            "get_playback_state",
            "Report playback position from the native editor snapshot: \
             playheadSec, durationSec, positionRatio \
             (playheadSec/durationSec, 0 when duration is 0 or unknown), \
             atEnd and remainingSec. Read-only.",
            NativeToolAnnotations::READ_ONLY,
        ),
        NativeToolInfo::new_with_annotations(
            "list_pending_actions",
            "Peek at the MCP mutation actions queued for the editor \
             (count and actions: seek with positionSec, selectClip with \
             label, deleteClip / trimClip / splitClip with index) \
             without draining the queue. Read-only; the editor \
             drains and applies them app-side.",
            NativeToolAnnotations::READ_ONLY,
        ),
        NativeToolInfo::new_with_annotations(
            "select_clip",
            "Queue selection of the timeline clip carrying the given \
             label: pass label (a non-empty string, trimmed before \
             queueing). The request is queued for the editor to apply \
             (first matching clip) and reported as label with queued \
             true (applied is false until the editor drains it).",
            NativeToolAnnotations::IDEMPOTENT,
        )
        .with_input_schema(select_clip_input_schema()),
        NativeToolInfo::new_with_annotations(
            "list_clips",
            "List the clips mirrored in the native editor snapshot \
             (count and clips: index, label, startSec, durationSec and \
             trackIndex per clip). Read-only; the list is empty until \
             the app mirrors its timeline clips into the snapshot.",
            NativeToolAnnotations::READ_ONLY,
        ),
        NativeToolInfo::new_with_annotations(
            "get_clip",
            "Report one mirrored clip by its zero-based index (see \
             list_clips): index, label, startSec, durationSec and \
             trackIndex. Read-only; a missing or unknown index is an \
             invalid-params error.",
            NativeToolAnnotations::READ_ONLY,
        )
        .with_input_schema(get_clip_input_schema()),
        NativeToolInfo::new_with_annotations(
            "get_timeline_summary",
            "Report a compact timeline summary from the native editor \
             snapshot: track_count (null when no track count has been \
             reported), clip_count (number of mirrored clips) and \
             duration_sec (0 when no duration is known). Read-only.",
            NativeToolAnnotations::READ_ONLY,
        ),
        NativeToolInfo::new_with_annotations(
            "delete_clip",
            "Queue deletion of the mirrored clip at the given \
             zero-based index (see list_clips; index is the \
             McpClipInfo.index snapshot position). The request is \
             queued for the editor to apply and reported as index \
             with queued true (applied is false until the editor \
             drains it). Destructive; blocked when the confirmation \
             policy requires confirmation.",
            NativeToolAnnotations::DESTRUCTIVE,
        )
        .with_input_schema(delete_clip_input_schema()),
        NativeToolInfo::new_with_annotations(
            "trim_clip",
            "Queue a trim of the mirrored clip at the given \
             zero-based index (see list_clips): pass start_sec \
             (new absolute timeline start, seconds) and/or \
             duration_sec (new duration, seconds); at least one is \
             required. Values are clamped (start_sec to >= 0, \
             duration_sec to the minimum trim duration). The request \
             is queued for the editor to apply and reported with \
             queued true (applied is false until the editor drains \
             it); blocked when the confirmation policy requires \
             confirmation.",
            NativeToolAnnotations::IDEMPOTENT,
        )
        .with_input_schema(trim_clip_input_schema()),
        NativeToolInfo::new_with_annotations(
            "split_clip",
            "Queue splitting the mirrored clip at the given \
             zero-based index (see list_clips) at absolute timeline \
             time at_sec (seconds; clamped to the clip's snapshot \
             span and strictly-inside at drain). The request is \
             queued for the editor to apply and reported with \
             queued true (applied is false until the editor drains \
             it); blocked when the confirmation policy requires \
             confirmation.",
            NativeToolAnnotations::IDEMPOTENT,
        )
        .with_input_schema(split_clip_input_schema()),
        NativeToolInfo::new_with_annotations(
            "get_capabilities",
            "Report the native host's static catalogs: registered tool \
             names (tools/toolCount, split into readOnlyTools and \
             mutatingTools), transition types with per-kind duration \
             ranges and segmented params, video-effect adjustment \
             parameter ranges and built-in effect-preset names, and \
             the export options (see list_transitions / \
             get_export_options for the full tables). Valid enums + \
             parameter ranges for this host. Read-only; pure (no \
             project, media or preset-library state is read).",
            NativeToolAnnotations::READ_ONLY,
        ),
        NativeToolInfo::new_with_annotations(
            "list_transitions",
            "List the native transition catalog: count and types \
             (type wire name, label, description, defaultDurationSec / \
             minDurationSec / maxDurationSec, and supported segmented \
             params with their values), plus the global duration \
             range. Read-only; pure static table \
             (crate::transitions), with no project or library \
             presets and no default transition.",
            NativeToolAnnotations::READ_ONLY,
        ),
        NativeToolInfo::new_with_annotations(
            "get_export_options",
            "List what the native export can do: formats (mp4, mkv), \
             presets (label, width, height, frameRate, \
             videoBitrateKbps, audioBitrateKbps, format), \
             resolutionPresets (name, width, height) and the export \
             defaults. Read-only; pure static tables \
             (crate::export). Call before requesting any export \
             shape beyond the defaults.",
            NativeToolAnnotations::READ_ONLY,
        ),
        NativeToolInfo::new_with_annotations(
            "get_mcp_endpoint_status",
            "Report endpoint discovery for the GUI HTTP MCP host: whether \
             the endpoint file (endpointFilePath) currently describes a \
             loopback endpoint (discoveredEndpointFound, \
             discoveredEndpointBaseUrl, discoveredEndpointPort), whether \
             it carries a bearer token (discoveredTokenPresent; the token \
             value itself is never reported), and the serving mode. \
             Read-only; never forwarded. In stdio proxy mode \
             proxyingEnabled is true (servingMode stdio-proxy; \
             initialize/tools/list/tools/call forward to the GUI \
             host); in Local mode it is false and tools are served \
             from this host's snapshot.",
            NativeToolAnnotations::READ_ONLY,
        ),
    ]
}

/// Look up the `inputSchema` of a default tool by name: search
/// [`default_tools`] for the tool whose name (trimmed) equals `name`
/// (trimmed) and return a clone of its `inputSchema`
/// ([`NativeToolInfo::input_schema`], serialized as `inputSchema`).
/// Returns `None` for an unknown (or empty after trimming) name.
pub fn mcp_tool_schema(name: &str) -> Option<serde_json::Value> {
    let needle = name.trim();
    default_tools()
        .into_iter()
        .find(|tool| tool.name.trim() == needle)
        .map(|tool| tool.input_schema)
}

/// Names of all default tools (see [`default_tools`]), in registry order.
pub fn mcp_tool_names() -> Vec<String> {
    default_tools()
        .into_iter()
        .map(|tool| tool.name)
        .collect()
}

/// A mutation requested over MCP, queued in [`NativeMcpState::pending`]
/// for the app to drain and apply (see the module docs). `Seek` is
/// produced by the `seek` tool via [`NativeMcpState::queue_seek`];
/// `SelectClip` is produced by the `select_clip` tool via
/// [`NativeMcpState::queue_select_clip`]; `DeleteClip`, `TrimClip` and
/// `SplitClip` are produced by the `delete_clip` / `trim_clip` /
/// `split_clip` tools via [`NativeMcpState::queue_delete_clip`] /
/// [`NativeMcpState::queue_trim_clip`] /
/// [`NativeMcpState::queue_split_clip`].
///
/// The clip-mutating variants address a clip by `index`: the
/// zero-based [`McpClipInfo::index`] snapshot position from
/// `list_clips`, validated against the snapshot at enqueue time. The
/// app drain applies queued actions in FIFO order against its live
/// timeline (which `update_mcp` mirrors into the snapshot in the same
/// order), so an earlier queued structural edit (delete/split) shifts
/// what a later queued index addresses — the same sequential
/// semantics as any queued index-addressed edit.
#[derive(Clone, Debug, PartialEq)]
pub enum PendingAction {
    /// Move the editor playhead to `position_sec` (already clamped).
    Seek { position_sec: f64 },
    /// Select the clip carrying `label`.
    SelectClip { label: String },
    /// Delete the mirror clip at snapshot position `index`.
    DeleteClip { index: usize },
    /// Trim the mirror clip at snapshot position `index`: set its
    /// absolute timeline start to `new_start` and/or its duration to
    /// `new_duration` (already clamped at enqueue; at least one is
    /// `Some`). With only `new_start`, the clip end stays fixed; with
    /// only `new_duration`, the clip start stays fixed (and followers
    /// ripple); with both, start and duration are set as given.
    TrimClip {
        index: usize,
        new_start: Option<f64>,
        new_duration: Option<f64>,
    },
    /// Split the mirror clip at snapshot position `index` at absolute
    /// timeline time `at_sec` (already clamped to the snapshot clip
    /// span at enqueue; the app drain re-validates strictly-inside).
    SplitClip { index: usize, at_sec: f64 },
}

/// Maximum number of [`PendingAction`]s held in [`NativeMcpState::pending`]:
/// queuing onto a full queue evicts the oldest action (drop-oldest), so
/// the most recent requests survive a stalled or absent app drain.
pub const MAX_PENDING_ACTIONS: usize = 64;

/// Whether mutating MCP tools may run without a confirmation gate.
///
/// `call_tool` enforces this lib-side: under
/// [`Self::ConfirmMutations`], a call to a mutating tool (see
/// [`MUTATING_MCP_TOOLS`]) returns a `CONFIRMATION_REQUIRED` tool error
/// ("confirmation required") and queues nothing — there is no
/// per-call confirmation flag. Confirmation is therefore supplied
/// out-of-band by flipping [`NativeMcpState::confirmation_policy`]
/// back to [`Self::AllowAll`] (the app/settings follow-up owns that
/// flip and any persisting of the policy through settings; the
/// settings MCP roots exist, but no policy field lands in this wave).
/// Read-only tools are never gated under either policy.
///
/// [`Self::AllowAll`] is the `Default` and preserves the original
/// behavior exactly: the mutating tools queue a [`PendingAction`]
/// immediately, with no confirmation gate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum McpConfirmationPolicy {
    /// Mutating tools run/queue immediately; nothing requires
    /// confirmation (current behavior, and the default).
    #[default]
    AllowAll,
    /// Mutating tools require confirmation before dispatch
    /// (enforced in `call_tool`: blocked with a
    /// `CONFIRMATION_REQUIRED` tool error until the policy is flipped
    /// back to `AllowAll` out-of-band; read-only tools never require
    /// confirmation under either policy).
    ConfirmMutations,
}

/// Names of the default tools whose `call_tool` branch enqueues a
/// [`PendingAction`] into the live state via the `pending_sink`:
/// `seek` (via [`NativeMcpState::queue_seek`]), `select_clip`
/// (via [`NativeMcpState::queue_select_clip`]), `delete_clip`
/// (via [`NativeMcpState::queue_delete_clip`]), `trim_clip`
/// (via [`NativeMcpState::queue_trim_clip`]) and `split_clip`
/// (via [`NativeMcpState::queue_split_clip`]). Exactly those five —
/// every other default tool (`get_app_state`, `get_timeline_state`,
/// `get_timeline_summary`, `get_selected_clip`, `get_project_info`,
/// `get_playback_state`, `list_pending_actions`, `list_clips`,
/// `get_clip`, `get_capabilities`, `list_transitions`,
/// `get_export_options`, `get_mcp_endpoint_status`) is a read-only
/// report whose branch enqueues nothing
/// (`list_pending_actions` only peeks at the queue;
/// `get_mcp_endpoint_status` only re-reads the endpoint file). These
/// five are also exactly the tools gated by
/// [`McpConfirmationPolicy::ConfirmMutations`] in `call_tool`.
/// (The catalog tools `get_capabilities` / `list_transitions` /
/// `get_export_options` are read-only and never gated.)
pub const MUTATING_MCP_TOOLS: &[&str] = &[
    "seek",
    "select_clip",
    "delete_clip",
    "trim_clip",
    "split_clip",
];

/// Whether `name` (trimmed) is one of the mutating MCP tools in
/// [`MUTATING_MCP_TOOLS`].
pub fn is_mutating_mcp_tool(name: &str) -> bool {
    MUTATING_MCP_TOOLS.contains(&name.trim())
}

/// Whether calling the tool `tool_name` requires confirmation under
/// `policy`: never under [`McpConfirmationPolicy::AllowAll`], and
/// under [`McpConfirmationPolicy::ConfirmMutations`] exactly when
/// `tool_name` (trimmed) is in [`MUTATING_MCP_TOOLS`].
pub fn mcp_tool_requires_confirmation(policy: McpConfirmationPolicy, tool_name: &str) -> bool {
    match policy {
        McpConfirmationPolicy::AllowAll => false,
        McpConfirmationPolicy::ConfirmMutations => is_mutating_mcp_tool(tool_name),
    }
}

/// Argument keys whose string values are treated as filesystem
/// paths by the pre-dispatch path guard in `call_tool` (T2239):
/// any supplied value under one of these keys must pass
/// [`NativeMcpState::guard_path`] or the call is denied before any
/// branch runs. No current default tool consumes any of these keys
/// (audited: `seek` takes numeric `time_sec`, `select_clip` a
/// `label`, the clip tools an `index` plus numeric times, and the
/// read-only reporters take no path argument), so path-less calls
/// are unaffected; the guard is fail-closed defence-in-depth for
/// path arguments smuggled onto existing tools
/// (`additionalProperties` is permissive) and for future
/// path-taking tools, which must additionally use only the
/// normalized path `guard_path` returns.
pub const PATH_ARGUMENT_KEYS: &[&str] = &[
    "path",
    "file_path",
    "filepath",
    "filePath",
    "input_path",
    "inputPath",
    "output_path",
    "outputPath",
    "source_path",
    "sourcePath",
    "target_path",
    "targetPath",
];

/// One clip in the [`NativeMcpState::clips`] mirror served by
/// `list_clips` / `get_clip`: the clip's label and its timeline
/// position/duration in seconds, addressed by zero-based `index`
/// (the clip's position in the mirrored list). Deliberately a small
/// projection of the app's timeline clips — no media identity — for
/// a first index-addressed cut. `track_index` is the clip's
/// zero-based timeline track row when the app knows it (`Some`);
/// `None` means unknown and is never invented as `0`.
#[derive(Clone, Debug, PartialEq)]
pub struct McpClipInfo {
    pub label: String,
    pub index: usize,
    pub start_sec: f64,
    pub duration_sec: f64,
    /// Zero-based timeline track row (`None` = unknown/not reported).
    pub track_index: Option<usize>,
}

/// Path-guard policy for path-taking MCP tools (MIGRATION
/// 3.13.1, enforced T2239): the set of filesystem roots a
/// tool-supplied path may live under. The policy layer is pure
/// and lexical — see [`resolve_guarded_path`] — and `call_tool`
/// enforces it pre-dispatch on any supplied path-shaped argument
/// (see [`PATH_ARGUMENT_KEYS`]). No current tool consumes a
/// filesystem-path argument (see the module docs), so path-less
/// calls are unaffected; a future path-taking tool must
/// additionally route its path argument through
/// [`NativeMcpState::guard_path`] (or [`Self::resolve`]) and use
/// only the returned normalized path before any filesystem access.
///
/// Fail-closed default: `allowed_roots` empty (the `Default`) denies
/// every path. Roots are compared after lexical normalization of both
/// sides; a relative (or empty) root never matches an absolute
/// candidate and is effectively ignored rather than resolved against
/// the process cwd — configure absolute roots. A root of `/` admits
/// every absolute path, by construction.
///
/// Symlink caveat (P0, lexical only): normalization never touches the
/// filesystem, so a symlink inside an allowed root pointing outside it
/// is not detected. Do not treat a successful resolve as proof the
/// on-disk target is inside the root until a future resolver
/// canonicalizes against the filesystem (or opens safely).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpPathGuard {
    /// Absolute roots a guarded path must be within (component-prefix
    /// match after lexical normalization). Empty = deny all.
    pub allowed_roots: Vec<PathBuf>,
}

impl McpPathGuard {
    /// Guard allowing exactly `allowed_roots` (stored as given;
    /// normalized per-resolve in [`resolve_guarded_path`]).
    pub fn new(allowed_roots: Vec<PathBuf>) -> Self {
        Self { allowed_roots }
    }

    /// Resolve `candidate` against this guard; see
    /// [`resolve_guarded_path`] for the full policy.
    pub fn resolve(&self, candidate: &Path) -> Result<PathBuf, String> {
        resolve_guarded_path(self, candidate)
    }
}

/// Whether `path` is lexically absolute: it carries a rootDir component
/// (after an optional prefix, e.g. a Windows drive or UNC share). This
/// deliberately rejects drive-relative forms like `C:foo` (prefix but
/// no rootDir), which name a path relative to a per-drive cwd, and all
/// plain relative paths. Pure component inspection, no filesystem.
fn is_lexically_absolute(path: &Path) -> bool {
    let mut components = path.components();
    match components.next() {
        Some(Component::Prefix(_)) => matches!(components.next(), Some(Component::RootDir)),
        Some(Component::RootDir) => true,
        _ => false,
    }
}

/// Lexically normalize `path`: drop `.` components, resolve `..` by
/// popping the previous normal component, and preserve any prefix/root
/// (and, for relative paths, leading `..` components that would escape
/// the start of the path). A `..` at the root of an absolute path is
/// dropped (it stays at the root). Pure: no filesystem access and no
/// cwd resolution, so relative stays relative.
pub fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                normalized.push(component.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                let last_is_normal = matches!(
                    normalized.components().next_back(),
                    Some(Component::Normal(_))
                );
                if last_is_normal {
                    normalized.pop();
                } else if normalized
                    .components()
                    .any(|c| matches!(c, Component::RootDir))
                {
                    // At (or above) the root of an absolute path: stay.
                } else {
                    normalized.push("..");
                }
            }
            Component::Normal(name) => normalized.push(name),
        }
    }
    normalized
}

/// Resolve `candidate` against `guard`, returning the lexically
/// normalized candidate path iff it is absolute and within at least one
/// allowed root. Policy (fail-closed throughout):
///
/// - relative candidates (including empty and, on Windows,
///   drive-relative `C:foo`) are rejected — no cwd guessing;
/// - an empty `guard.allowed_roots` denies everything;
/// - candidate and roots are normalized with
///   [`normalize_lexical_path`] first, so a `..` escape
///   (`<root>/../secret`) normalizes outside the root and is rejected;
/// - containment is a component-prefix match
///   ([`Path::starts_with`] on the normalized forms), never a string
///   prefix: root `/tmp/foo` admits `/tmp/foo/clip` and `/tmp/foo`
///   itself, but not `/tmp/foobar/clip`;
/// - relative roots never match and are skipped.
///
/// Lexical only (P0): symlinks are not resolved (there is no
/// filesystem access), so this does not prove the on-disk target stays
/// inside the root — see [`McpPathGuard`]. Errors are human-readable
/// strings for a future tool layer to map onto its error shape.
pub fn resolve_guarded_path(
    guard: &McpPathGuard,
    candidate: &Path,
) -> Result<PathBuf, String> {
    if !is_lexically_absolute(candidate) {
        return Err(format!(
            "path must be absolute: {}",
            candidate.display()
        ));
    }
    if guard.allowed_roots.is_empty() {
        return Err(format!(
            "path guard has no allowed roots (deny-all): {}",
            candidate.display()
        ));
    }
    let normalized = normalize_lexical_path(candidate);
    for root in &guard.allowed_roots {
        let normalized_root = normalize_lexical_path(root);
        if !is_lexically_absolute(&normalized_root) {
            continue;
        }
        if normalized.starts_with(&normalized_root) {
            return Ok(normalized);
        }
    }
    Err(format!(
        "path is outside all allowed roots: {}",
        normalized.display()
    ))
}

/// Snapshot of app state the MCP host reads (per request, under the lock)
/// and the app writes (under the same lock) as it runs. All fields are
/// public so the app can assign them directly.
///
/// The lifecycle fields at the end (`token`, `port`, `running`,
/// `endpoint_path`, `shutdown`, `connections_served`) were added by
/// the lifecycle API ([`mcp_server_status`] / [`stop_native_mcp`] /
/// [`rotate_mcp_token`]): `start_native_mcp` fills them in under the
/// lock, and connection threads read `token` per request. `shutdown`
/// and `connections_served` are shared `Arc` handles (clones of this
/// struct share them, and the accept loop clones the shutdown handle
/// once at entry), so they are only ever mutated through `store` /
/// `fetch_add` — replacing the `Arc` in the field after the server
/// has started would detach that listener from
/// [`stop_native_mcp`]. Equality (manual `PartialEq` below) compares
/// the snapshot *data* fields only and ignores these runtime
/// lifecycle fields.
#[derive(Clone, Debug)]
pub struct NativeMcpState {
    pub app_version: String,
    pub route: String,
    pub project_name: Option<String>,
    pub playhead_sec: f64,
    /// Timeline duration in seconds (`0.0` = unknown/not reported);
    /// `get_timeline_state` reports it and `seek` clamps against it.
    pub duration_sec: f64,
    /// Mirrored timeline track count (`None` = unknown/not reported);
    /// `get_timeline_summary` reports it as `track_count` (`null`
    /// when `None`). Never invented when no project is known.
    pub timeline_track_count: Option<usize>,
    /// Label of the currently selected clip (`None` = nothing selected);
    /// `get_selected_clip` reports it.
    pub selected_clip_label: Option<String>,
    /// Mirrored timeline clips (`list_clips` / `get_clip` read it; empty
    /// by default). The app is to fill it per frame from its timeline
    /// clips in `update_mcp` (deferred app wiring — until then the
    /// honest pre-wiring state is an empty list). Each entry's `index`
    /// is its zero-based position in this vec.
    pub clips: Vec<McpClipInfo>,
    /// FIFO queue of MCP mutation requests awaiting the app drain
    /// ([`NativeMcpState::take_pending_actions`]); capped at
    /// [`MAX_PENDING_ACTIONS`], oldest dropped first. Lives inside the
    /// shared `Mutex`, so queuing (connection threads) and draining
    /// (app thread) are serialized by that lock.
    pub pending: VecDeque<PendingAction>,
    /// Registry served by `tools/list` (`name` + `description` +
    /// `annotations` per tool).
    pub tools: Vec<NativeToolInfo>,
    /// Path-guard policy for path-taking tools (see
    /// [`McpPathGuard`]); deny-all (empty roots) by default in both
    /// [`Self::new`] and `Default`. `call_tool` enforces it
    /// pre-dispatch on any supplied path-shaped argument (see
    /// [`PATH_ARGUMENT_KEYS`]); the app keeps it synced from
    /// `settings.mcp_allowed_roots` via [`Self::set_allowed_roots`].
    pub path_guard: McpPathGuard,
    /// Confirmation policy for mutating MCP tools (see
    /// [`McpConfirmationPolicy`]); [`McpConfirmationPolicy::AllowAll`]
    /// (the default in both [`Self::new`] and `Default`) preserves
    /// current behavior — no confirmation gate. `call_tool` enforces
    /// it lib-side (under `ConfirmMutations` mutating tools are
    /// blocked with `CONFIRMATION_REQUIRED` and queue nothing);
    /// settings persistence and the out-of-band confirmation flip are
    /// app follow-ups.
    pub confirmation_policy: McpConfirmationPolicy,
    /// Current bearer token (`""` until [`start_native_mcp`] sets one;
    /// an empty expected token fails closed in `token_matches`).
    /// `handle_connection` reads it from the live state on every
    /// request, so [`rotate_mcp_token`] takes effect immediately.
    pub token: String,
    /// Ephemeral loopback port bound by [`start_native_mcp`]
    /// (`None` until started, and cleared again by
    /// [`stop_native_mcp`]).
    pub port: Option<u16>,
    /// Whether the listener is marked running (set by
    /// [`start_native_mcp`], cleared by [`stop_native_mcp`];
    /// [`mcp_server_status`] additionally requires the shutdown flag
    /// to be clear).
    pub running: bool,
    /// Endpoint descriptor path written by [`start_native_mcp`]
    /// (`None` until started). Stored (rather than re-derived from
    /// the environment per call) so [`rotate_mcp_token`] rewrites
    /// exactly the file clients were pointed at.
    pub endpoint_path: Option<PathBuf>,
    /// Shared shutdown signal for the accept loop: `false` by
    /// default and reset to `false` by [`start_native_mcp`]; set to
    /// `true` by [`stop_native_mcp`], which also wakes the blocking
    /// `accept()` with a dummy connection. Mutate only via
    /// `store` — see the struct docs.
    pub shutdown: Arc<AtomicBool>,
    /// Authenticated HTTP requests dispatched so far (incremented by
    /// `handle_connection` once a request has passed auth and been
    /// parsed, just before JSON-RPC dispatch; unauthenticated or
    /// malformed requests are not counted). Shared across clones.
    pub connections_served: Arc<AtomicU64>,
    /// Connected-client tracker (T3134, port of Electron
    /// `main/mcp/client-tracker.ts`): `initialize` handshakes and
    /// authorized-request activity recorded by `handle_connection`,
    /// start failures recorded by `start_native_mcp`. Shared across
    /// clones like `shutdown` / `connections_served`; ignored by
    /// `PartialEq`.
    pub client_tracker: Arc<Mutex<crate::mcp_clients::McpClientTracker>>,
}

impl PartialEq for NativeMcpState {
    /// Snapshot-data equality: compares every pre-lifecycle field and
    /// deliberately ignores the runtime lifecycle fields (`token`,
    /// `port`, `running`, `endpoint_path`, and the shared
    /// `shutdown` / `connections_served` handles, which have no
    /// meaningful value equality). This preserves the meaning
    /// `PartialEq` had before the lifecycle fields existed.
    fn eq(&self, other: &Self) -> bool {
        self.app_version == other.app_version
            && self.route == other.route
            && self.project_name == other.project_name
            && self.playhead_sec == other.playhead_sec
            && self.duration_sec == other.duration_sec
            && self.timeline_track_count == other.timeline_track_count
            && self.selected_clip_label == other.selected_clip_label
            && self.clips == other.clips
            && self.pending == other.pending
            && self.tools == other.tools
            && self.path_guard == other.path_guard
            && self.confirmation_policy == other.confirmation_policy
    }
}

impl NativeMcpState {
    pub fn new(app_version: impl Into<String>, route: impl Into<String>) -> Self {
        Self {
            app_version: app_version.into(),
            route: route.into(),
            project_name: None,
            playhead_sec: 0.0,
            duration_sec: 0.0,
            timeline_track_count: None,
            selected_clip_label: None,
            clips: Vec::new(),
            pending: VecDeque::new(),
            tools: default_tools(),
            path_guard: McpPathGuard::default(),
            confirmation_policy: McpConfirmationPolicy::default(),
            token: String::new(),
            port: None,
            running: false,
            endpoint_path: None,
            shutdown: Arc::new(AtomicBool::new(false)),
            connections_served: Arc::new(AtomicU64::new(0)),
            client_tracker: Arc::new(Mutex::new(crate::mcp_clients::McpClientTracker::default())),
        }
    }

    /// Builder: replace the path guard's allowed roots with
    /// `allowed_roots` (stored as given; normalized per-resolve) and
    /// return the state, for chaining at construction time, e.g.
    /// `NativeMcpState::default().with_allowed_roots(vec![root])`
    /// before wrapping in `Arc<Mutex<_>>`. Replaces rather than
    /// appends; after construction the same thing is available by
    /// assigning [`Self::path_guard`] directly under the lock. The
    /// default (no call) stays deny-all.
    pub fn with_allowed_roots(
        mut self,
        allowed_roots: impl IntoIterator<Item = PathBuf>,
    ) -> Self {
        self.path_guard = McpPathGuard::new(allowed_roots.into_iter().collect());
        self
    }

    /// Plain setter: replace the path guard's allowed roots with
    /// `allowed_roots` in place (the post-construction counterpart
    /// to [`Self::with_allowed_roots`], for use on the live state
    /// under the `Mutex` lock — the app copies
    /// `settings.mcp_allowed_roots` in here at MCP start and on
    /// every settings save, so root edits take effect without a
    /// server restart). Replaces rather than appends; an empty
    /// iterator restores the deny-all default. Roots are stored as
    /// given (normalized per-resolve, like the builder).
    pub fn set_allowed_roots(&mut self, allowed_roots: impl IntoIterator<Item = PathBuf>) {
        self.path_guard = McpPathGuard::new(allowed_roots.into_iter().collect());
    }

    /// Builder: set [`Self::confirmation_policy`] to `policy` and
    /// return the state, for chaining at construction time, e.g.
    /// `NativeMcpState::default().with_confirmation_policy(
    /// McpConfirmationPolicy::ConfirmMutations)` before wrapping in
    /// `Arc<Mutex<_>>`. Replaces rather than blends; after
    /// construction the same thing is available via
    /// [`Self::set_confirmation_policy`] under the lock. The default
    /// (no call) stays [`McpConfirmationPolicy::AllowAll`].
    /// `call_tool` enforces the policy lib-side (see
    /// [`McpConfirmationPolicy`]).
    pub fn with_confirmation_policy(mut self, policy: McpConfirmationPolicy) -> Self {
        self.confirmation_policy = policy;
        self
    }

    /// Plain setter: replace [`Self::confirmation_policy`] with
    /// `policy` in place (the post-construction counterpart to
    /// [`Self::with_confirmation_policy`], for use on the live state
    /// under the `Mutex` lock). This flip is also the out-of-band
    /// confirmation supply `call_tool` honours: setting
    /// [`McpConfirmationPolicy::AllowAll`] re-enables mutating tools
    /// previously blocked under `ConfirmMutations` (see
    /// [`McpConfirmationPolicy`]).
    pub fn set_confirmation_policy(&mut self, policy: McpConfirmationPolicy) {
        self.confirmation_policy = policy;
    }

    /// Resolve `path` through this state's [`Self::path_guard`] (see
    /// [`resolve_guarded_path`] for the policy). `call_tool` calls
    /// this pre-dispatch on any supplied path-shaped argument (see
    /// [`PATH_ARGUMENT_KEYS`]); a branch that actually consumes a
    /// path must additionally use only the returned normalized
    /// path before any filesystem access.
    pub fn guard_path(&self, path: &Path) -> Result<PathBuf, String> {
        resolve_guarded_path(&self.path_guard, path)
    }

    /// Register (or update the description of) a tool in the `tools/list`
    /// registry. Registration alone does not implement the tool: only the
    /// default tools (`get_app_state`, `get_timeline_state`,
    /// `get_selected_clip`, `seek`, `get_project_info`,
    /// `get_playback_state`, `list_pending_actions`, `select_clip`,
    /// `list_clips`, `get_clip`, `get_timeline_summary`, `delete_clip`,
    /// `trim_clip`, `split_clip`, `get_capabilities`, `list_transitions`,
    /// `get_export_options`, `get_mcp_endpoint_status`) have handlers
    /// in this minimal host.
    /// Re-registering an existing name updates only its description (its
    /// annotations and input schema are kept); a newly registered tool
    /// gets the conservative [`NativeToolAnnotations::UNKNOWN`]
    /// annotations and the [`permissive_input_schema`] until declared
    /// otherwise.
    pub fn register_tool(&mut self, name: impl Into<String>, description: impl Into<String>) {
        let name = name.into();
        let description = description.into();
        if let Some(existing) = self.tools.iter_mut().find(|tool| tool.name == name) {
            existing.description = description;
        } else {
            self.tools.push(NativeToolInfo::new(name, description));
        }
    }

    /// Append `action` to the FIFO pending queue, enforcing
    /// [`MAX_PENDING_ACTIONS`]: when the queue is full the oldest
    /// action is dropped (evicted) so the newest
    /// [`MAX_PENDING_ACTIONS`] requests are always retained.
    /// Low-level primitive behind [`Self::queue_seek`] /
    /// [`Self::queue_select_clip`] / [`Self::queue_delete_clip`] /
    /// [`Self::queue_trim_clip`] / [`Self::queue_split_clip`]; a raw
    /// action queued this way is NOT sanitized — prefer the
    /// `queue_*` helpers.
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

    /// Queue deletion of the mirrored clip at snapshot `index` for
    /// the app to apply on its next drain. Out-of-range indexes
    /// (against this state's current [`Self::clips`] mirror) queue
    /// nothing and return `false`.
    pub fn queue_delete_clip(&mut self, index: usize) -> bool {
        if self.clips.get(index).is_none() {
            return false;
        }
        self.queue_action(PendingAction::DeleteClip { index });
        true
    }

    /// Queue a trim of the mirrored clip at snapshot `index` for the
    /// app to apply on its next drain. Sanitizes like the `trim_clip`
    /// tool: out-of-range indexes, a both-`None` trim, and non-finite
    /// values queue nothing and return `None`; finite values are
    /// clamped (`new_start` to `>= 0.0`, `new_duration` to at least
    /// the clip's minimum trim duration). Returns the clamped
    /// `(new_start, new_duration)` pair actually queued.
    pub fn queue_trim_clip(
        &mut self,
        index: usize,
        new_start: Option<f64>,
        new_duration: Option<f64>,
    ) -> Option<(Option<f64>, Option<f64>)> {
        let clip = self.clips.get(index)?;
        let (new_start, new_duration) = clamped_trim_values(clip, new_start, new_duration)?;
        self.queue_action(PendingAction::TrimClip {
            index,
            new_start,
            new_duration,
        });
        Some((new_start, new_duration))
    }

    /// Queue a split of the mirrored clip at snapshot `index` at
    /// absolute timeline time `at_sec` for the app to apply on its
    /// next drain. Sanitizes like the `split_clip` tool: out-of-range
    /// indexes and non-finite times queue nothing and return `None`;
    /// finite times are clamped to the clip's snapshot
    /// `[startSec, startSec + durationSec]` span. Returns the clamped
    /// time actually queued (the tool result's `atSec`); the app
    /// drain re-validates that it lands strictly inside the clip.
    pub fn queue_split_clip(&mut self, index: usize, at_sec: f64) -> Option<f64> {
        let clip = self.clips.get(index)?;
        let at_sec = clamped_split_at_sec(clip, at_sec)?;
        self.queue_action(PendingAction::SplitClip { index, at_sec });
        Some(at_sec)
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
            timeline_track_count: None,
            selected_clip_label: None,
            clips: Vec::new(),
            pending: VecDeque::new(),
            tools: default_tools(),
            path_guard: McpPathGuard::default(),
            confirmation_policy: McpConfirmationPolicy::default(),
            token: String::new(),
            port: None,
            running: false,
            endpoint_path: None,
            shutdown: Arc::new(AtomicBool::new(false)),
            connections_served: Arc::new(AtomicU64::new(0)),
            client_tracker: Arc::new(Mutex::new(crate::mcp_clients::McpClientTracker::default())),
        }
    }
}

// ---------------------------------------------------------------------------
// Token generation
// ---------------------------------------------------------------------------

/// 64-char lowercase hex encoding of 32 token bytes — the same token
/// shape/length as the previous xorshift64* generator (which emitted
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

/// Fallback entropy on all platforms (the primary source on non-Unix):
/// 32 bytes produced by hashing the given material in four 8-byte
/// blocks, each with a *fresh* `RandomState`.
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
/// only the no-new-dependency fallback. Split out from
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

pub(crate) fn endpoint_file_path() -> PathBuf {
    // Env override mirrors the settings `config_dir` precedent
    // (`crate::settings::config_dir`): the trimmed value verbatim when
    // non-blank, otherwise fall through. The default location stays
    // the cross-app `~/.openreel/mcp-endpoint.json` contract shared
    // with the Electron/desktop-tauri shims — deliberately NOT the
    // settings config dir, which those shims do not read.
    if let Ok(override_path) = env::var("OPENREEL_MCP_ENDPOINT_FILE") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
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
    write_endpoint_file_to(&endpoint_file_path(), port, token);
}

/// Temp sibling for the atomic endpoint write: `<file>.<pid>.<n>.tmp`
/// in the same directory as `file` (rename must stay on one
/// filesystem), unique per call via [`ENDPOINT_WRITE_COUNTER`].
/// Built on the OsStr verbatim so non-UTF-8 endpoint paths are not
/// lossy-converted the way `Path::display` would.
fn endpoint_tmp_path(file: &Path) -> PathBuf {
    let counter = ENDPOINT_WRITE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut tmp = file.as_os_str().to_os_string();
    tmp.push(format!(".{}.{counter}.tmp", process::id()));
    PathBuf::from(tmp)
}

/// [`write_endpoint_file`] to an explicit path: factored out so
/// [`rotate_mcp_token`] can rewrite exactly the file
/// [`start_native_mcp`] published (recorded in
/// [`NativeMcpState::endpoint_path`]) without re-deriving it from
/// the environment.
fn write_endpoint_file_to(file: &Path, port: u16, token: &str) {
    // Create the parent dir (`~/.openreel` normally). A bare filename
    // override (`OPENREEL_MCP_ENDPOINT_FILE=mcp-endpoint.json`) has an
    // empty parent that must be skipped: creating "" errors and would
    // silently drop the write.
    if let Some(parent) = file.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(error) = fs::create_dir_all(parent) {
                eprintln!("mcp: cannot create {}: {error}", parent.display());
                return;
            }
        }
    }
    let tmp = endpoint_tmp_path(file);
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
// Endpoint discovery (`~/.openreel/mcp-endpoint.json`, slice 0) and
// the stdio proxy transport mode (slice 1)
// ---------------------------------------------------------------------------

/// Decoded endpoint descriptor as written by `write_endpoint_file_to`
/// (`{url, port, token}` JSON at `endpoint_file_path`). This is the
/// reader half of that file — the stdio shim's discovery input for
/// the proxy-to-GUI slice ([`McpTransportMode::StdioProxy`]) — plus
/// the honest startup diagnostic in [`run_stdio_reader`] and the
/// redacted `get_mcp_endpoint_status` tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpEndpoint {
    /// Loopback MCP URL: the file's `url`, or [`endpoint_url`] of the
    /// explicit `port` when `url` is absent. Validated loopback-HTTP
    /// by [`parse_mcp_endpoint`].
    pub base_url: String,
    /// TCP port: the explicit `port` field, or the port parsed out of
    /// `url` when only `url` is present. When both are present they
    /// must agree (see [`parse_mcp_endpoint`]), so this always matches
    /// the port embedded in `base_url`. Validated to `1..=65535`.
    pub port: u16,
    /// Bearer token from the file (`None` when absent/null). Secret:
    /// never log this value and never return it from a tool result —
    /// diagnostics report presence only (see
    /// [`mcp_endpoint_status_value`]). Its only intended use is the
    /// `Authorization: Bearer` header on a forwarded proxy POST.
    pub token: Option<String>,
}

/// Parse an endpoint-file body into an [`McpEndpoint`]. Pure (no I/O,
/// no environment). Returns `None` for anything malformed — invalid
/// JSON, a non-object document, or a descriptor whose fields are
/// present but unusable:
/// - `url` absent/null: synthesized from a valid `port`; with no
///   valid `port` either, the descriptor is unusable (`None`).
/// - `url` present: must be a non-empty, whitespace-free string of
///   the writer's loopback shape, `http://127.0.0.1:<port>[/...]` or
///   `http://localhost:<port>[/...]` with port `1..=65535` and nothing
///   but an optional `/`-path after the port. Non-loopback or
///   non-HTTP URLs are rejected: a poisoned endpoint file must not be
///   able to point the future proxy off-loopback.
/// - `port` present (non-null): must be a JSON integer in
///   `1..=65535`; when `url` is also present the two ports must agree.
/// - `token` absent/null: `None`. Present: must be a non-empty string
///   (stored trimmed); an empty/whitespace or non-string token makes
///   the whole descriptor malformed (`None`), never silently dropped.
pub fn parse_mcp_endpoint(contents: &str) -> Option<McpEndpoint> {
    let parsed: Value = serde_json::from_str(contents).ok()?;
    let object = parsed.as_object()?;

    let explicit_port = match object.get("port") {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let port = raw.as_u64()?;
            if port == 0 || port > u64::from(u16::MAX) {
                return None;
            }
            Some(port as u16)
        }
    };
    let token = match object.get("token") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => {
            let token = raw.trim();
            if token.is_empty() {
                return None;
            }
            Some(token.to_string())
        }
        Some(_) => return None,
    };
    let (base_url, url_port) = match object.get("url") {
        None | Some(Value::Null) => (endpoint_url(explicit_port?), None),
        Some(Value::String(raw)) => {
            let (url, port) = parse_loopback_endpoint_url(raw.trim())?;
            (url, Some(port))
        }
        Some(_) => return None,
    };
    if let (Some(explicit), Some(from_url)) = (explicit_port, url_port) {
        if explicit != from_url {
            return None;
        }
    }
    Some(McpEndpoint {
        base_url,
        port: explicit_port.or(url_port)?,
        token,
    })
}

/// Validate a trimmed endpoint `url` of the writer's loopback shape
/// and extract its port (see [`parse_mcp_endpoint`]). Accepts
/// `http://127.0.0.1:<port>` / `http://localhost:<port>` with an
/// optional `/`-prefixed path (the writer emits `/mcp`); rejects
/// anything else, including trailing host/credential junk after the
/// port digits. Returns the URL unchanged alongside the port.
fn parse_loopback_endpoint_url(raw: &str) -> Option<(String, u16)> {
    if raw.is_empty() || raw.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    let rest = raw
        .strip_prefix("http://127.0.0.1:")
        .or_else(|| raw.strip_prefix("http://localhost:"))?;
    let port_end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    if port_end == 0 {
        return None;
    }
    let port: u16 = rest[..port_end].parse().ok()?;
    if port == 0 {
        return None;
    }
    let remainder = &rest[port_end..];
    if !remainder.is_empty() && !remainder.starts_with('/') {
        return None;
    }
    Some((raw.to_string(), port))
}

/// Read and parse the endpoint descriptor at `path`: `None` when the
/// file is missing/unreadable or its contents are malformed (see
/// [`parse_mcp_endpoint`]). Never logs the token.
pub fn discover_mcp_endpoint_at(path: &Path) -> Option<McpEndpoint> {
    discover_mcp_endpoint_at_with_state(path).0
}

/// Discover the GUI listener's endpoint at `endpoint_file_path`
/// (honoring the `OPENREEL_MCP_ENDPOINT_FILE` override): `None` when
/// no valid descriptor is there. Discovery itself makes no
/// connection; the stdio proxy dispatch (slice 1) is what connects,
/// and it re-runs this discovery once on connect failure/401 before
/// retrying (see [`McpTransportMode`]).
pub fn discover_mcp_endpoint() -> Option<McpEndpoint> {
    discover_mcp_endpoint_at(&endpoint_file_path())
}

/// [`discover_mcp_endpoint_at`] plus the endpoint file's on-disk
/// state, so `get_mcp_endpoint_status` can distinguish "no GUI ever
/// ran" from "previous run died leaving garbage" instead of one
/// undifferentiated not-found: `"valid"` (parsed), `"missing"` (no
/// file), `"malformed"` (readable but unparseable — e.g. a truncated
/// or hand-edited descriptor), `"unreadable"` (exists/unknown but the
/// read itself failed). Same parse as [`discover_mcp_endpoint_at`];
/// never logs or returns the token beyond the parsed endpoint.
fn discover_mcp_endpoint_at_with_state(path: &Path) -> (Option<McpEndpoint>, &'static str) {
    match fs::read_to_string(path) {
        Ok(contents) => match parse_mcp_endpoint(&contents) {
            Some(endpoint) => (Some(endpoint), "valid"),
            None => (None, "malformed"),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (None, "missing"),
        Err(_) => (None, "unreadable"),
    }
}

/// Explicit dispatch transport threading (proxy slice 1, T2954):
/// every dispatch entry (`dispatch_payload` / `handle_rpc_message` /
/// `call_tool`) takes a `&McpTransportMode`; the HTTP host path in
/// `handle_connection` always passes [`Self::Local`], and
/// `run_stdio_reader` passes [`Self::StdioProxy`] when discovery found
/// a GUI endpoint (via [`stdio_transport_mode_for`]).
///
/// Forwarding scope (bounded slice 1): in `StdioProxy` mode only
/// `initialize`, `tools/list` and `tools/call` are forwarded — one
/// bounded loopback HTTP POST of the original JSON-RPC message to the
/// endpoint's `base_url` path, `Authorization: Bearer <token>` when
/// the endpoint carries one (finite connect/read/write timeouts and
/// an overall response deadline; response headers/body capped at
/// [`MAX_HEADER_BYTES`] / [`MAX_BODY_BYTES`], the existing 64 KiB /
/// 4 MiB caps). Every other method (`ping`, `resources/*`,
/// `prompts/*`, notifications, unknown methods) stays local, and
/// `get_mcp_endpoint_status` is never forwarded (it reports this
/// host's transport — see `proxy_endpoint_status_value`).
///
/// Failure handling (never fabricate `queued`/`applied`):
/// - connect failure or HTTP 401: re-run discovery once at
///   `endpoint_path` ([`discover_mcp_endpoint_at`]) and retry exactly
///   once with the fresh endpoint/token. A rediscovered endpoint that
///   is this host's own listener (self-endpoint guard) is not retried
///   against.
/// - still failing the same way after that one retry (or no valid
///   endpoint on rediscovery): fall back to local snapshot dispatch
///   for this one message and annotate the result with
///   `proxyFallback: true` + `proxyDetail` (in `structuredContent`
///   for `tools/call`, in the result object for `tools/list` /
///   `initialize`; appended to the error message for protocol
///   errors) so the caller can see the answer did NOT come from —
///   and did NOT queue anything on — the GUI host.
/// - any other failure (non-401 non-200 status, timeout, malformed
///   or oversized response): an honest protocol error
///   (`-32603` from `handle_rpc_message`; a `PROXY_ERROR` tool error
///   from a direct `call_tool`) and no local dispatch — never a
///   fabricated success.
///
/// POLICY DECISION (T2941 next-slice item 4, implemented here):
/// forwarded `tools/call`s still pass this host's LOCAL confirmation
/// gate ([`McpConfirmationPolicy`]) and path guard
/// ([`PATH_ARGUMENT_KEYS`] / [`NativeMcpState::guard_path`])
/// PRE-forward (`pre_dispatch_tool_denial`), and the GUI host applies
/// its own confirmation/path gates again when it receives the
/// forwarded call. Double-gate consequence: a mutating or
/// path-carrying call must pass BOTH hosts' policies — if either
/// host is `ConfirmMutations` (or deny-all on paths) the call is
/// blocked (locally pre-forward, with nothing sent, or by the GUI,
/// whose `CONFIRMATION_REQUIRED` / `PATH_NOT_ALLOWED` tool error is
/// relayed verbatim). That is deliberate fail-closed defence in
/// depth; operators running a stdio shim against a GUI host should
/// align the two policies (the stdio snapshot's policy/roots are
/// seeded by the stdio launch from the same settings file the GUI
/// uses — app wiring, out of scope for this file).
///
/// Self-endpoint guard: a `StdioProxy` whose endpoint port equals
/// the dispatching state's own `port` while `running` is downgraded
/// to local serving (`proxy_target`), so a process hosting both the
/// HTTP listener and a stdio reader never loops requests into
/// itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum McpTransportMode {
    /// Serve from this host's in-process snapshot. The HTTP host path
    /// (`handle_connection`) always uses this mode.
    #[default]
    Local,
    /// Forward `initialize` / `tools/list` / `tools/call` to the
    /// discovered GUI endpoint (see the enum docs). `endpoint_path`
    /// is the file rediscovery re-reads (once, on connect
    /// failure/401); it is carried explicitly — rather than
    /// re-deriving `OPENREEL_MCP_ENDPOINT_FILE` per dispatch — so
    /// `run_stdio_reader` and tests pin the exact file discovery
    /// read at startup.
    StdioProxy {
        endpoint: McpEndpoint,
        endpoint_path: PathBuf,
    },
}

impl McpTransportMode {
    /// Whether this mode is the stdio-proxy variant (regardless of
    /// the self-endpoint guard — use `proxy_target` for the
    /// guard-checked target).
    pub fn is_proxy(&self) -> bool {
        matches!(self, Self::StdioProxy { .. })
    }

    /// The proxy endpoint, when this mode is `StdioProxy` (and
    /// regardless of the self-endpoint guard).
    pub fn proxy_endpoint(&self) -> Option<&McpEndpoint> {
        match self {
            Self::StdioProxy { endpoint, .. } => Some(endpoint),
            Self::Local => None,
        }
    }

    /// Guard-checked forwarding target for `state`: `Some((endpoint,
    /// endpoint_path))` only for `StdioProxy` whose port is not this
    /// state's own running listener port (self-endpoint guard).
    /// `None` means dispatch locally.
    fn proxy_target(
        &self,
        state: &NativeMcpState,
    ) -> Option<(&McpEndpoint, &Path)> {
        match self {
            Self::StdioProxy {
                endpoint,
                endpoint_path,
            } if !(state.running && state.port == Some(endpoint.port)) => {
                Some((endpoint, endpoint_path.as_path()))
            }
            _ => None,
        }
    }
}

/// Select the stdio transport from a discovery outcome: a discovered
/// endpoint proxies, except the self-endpoint guard — an endpoint
/// whose port equals `state`'s own `port` while `state.running`
/// selects [`McpTransportMode::Local`] (never proxy into ourselves).
/// `None` (no valid endpoint file) also selects `Local`.
pub fn stdio_transport_mode_for(
    state: &NativeMcpState,
    discovered: Option<McpEndpoint>,
    endpoint_path: PathBuf,
) -> McpTransportMode {
    match discovered {
        Some(endpoint)
            if !(state.running && state.port == Some(endpoint.port)) =>
        {
            McpTransportMode::StdioProxy {
                endpoint,
                endpoint_path,
            }
        }
        _ => McpTransportMode::Local,
    }
}

/// `get_mcp_endpoint_status` result object for a discovery outcome,
/// in LOCAL mode: where discovery looked, whether a valid endpoint
/// was found, its base URL/port, and whether it carried a token —
/// presence only, the token value is never included.
/// `proxyingEnabled` is `false` and `servingMode` is `"snapshot"`:
/// in Local mode (the HTTP host path, and stdio with no/self
/// endpoint) a discovered endpoint is reported, not forwarded to,
/// so callers are never misled into thinking requests reach the GUI
/// host. The stdio-proxy variant is `proxy_endpoint_status_value`
/// below.
pub fn mcp_endpoint_status_value(endpoint: Option<&McpEndpoint>, endpoint_path: &Path) -> Value {
    json!({
        "endpointFilePath": endpoint_path.display().to_string(),
        "discoveredEndpointFound": endpoint.is_some(),
        "discoveredEndpointBaseUrl": endpoint.map(|endpoint| endpoint.base_url.clone()),
        "discoveredEndpointPort": endpoint.map(|endpoint| endpoint.port),
        "discoveredTokenPresent": endpoint
            .and_then(|endpoint| endpoint.token.as_ref())
            .is_some_and(|token| !token.trim().is_empty()),
        "proxyingEnabled": false,
        "servingMode": "snapshot",
        "detail": "Local transport: tools are served from this host's \
            in-process snapshot; a discovered endpoint is reported \
            redacted (token presence only, never the token value) but \
            requests are not forwarded to it in this mode.",
    })
}

/// `get_mcp_endpoint_status` result in LOCAL mode as served by
/// `call_tool`: the [`mcp_endpoint_status_value`] discovery fields
/// for the live endpoint file, plus honest host-self fields the
/// discovery-only value cannot express:
/// - `endpointFileState`: `file_state` from
///   [`discover_mcp_endpoint_at_with_state`]
///   (`valid`/`missing`/`malformed`/`unreadable`) — a stale-but-valid
///   file from a dead previous run is `valid` yet does not describe
///   this host, which `endpointDescribesThisHost` below says.
/// - `hostRunning` / `hostPort`: this host's own listener state,
///   gated exactly like [`mcp_server_status`] (`running` plus the
///   shutdown flag clear; port `null` when not running).
/// - `endpointDescribesThisHost`: `true` only when this host is
///   running AND the discovered port equals this host's port AND
///   the discovered token equals this host's current token. The
///   comparison is internal: only the boolean is reported, never
///   either token value. A missing/unreadable file, a file left by
///   a crashed previous run (stale port or pre-rotation token), or
///   another live instance's file therefore report `false` while
///   `hostRunning` still truthfully reports this listener — the
///   file claiming otherwise is visible as a mismatch, not hidden.
fn local_mcp_endpoint_status_value(
    state: &NativeMcpState,
    endpoint: Option<&McpEndpoint>,
    file_state: &str,
    endpoint_path: &Path,
) -> Value {
    let mut value = mcp_endpoint_status_value(endpoint, endpoint_path);
    let host_running = state.running && !state.shutdown.load(Ordering::Relaxed);
    let host_port = if host_running { state.port } else { None };
    let endpoint_describes_this_host = host_running
        && endpoint.is_some_and(|endpoint| {
            state.port == Some(endpoint.port)
                && !state.token.is_empty()
                && endpoint.token.as_ref() == Some(&state.token)
        });
    if let Some(object) = value.as_object_mut() {
        object.insert("endpointFileState".to_string(), json!(file_state));
        object.insert("hostRunning".to_string(), json!(host_running));
        object.insert("hostPort".to_string(), json!(host_port));
        object.insert(
            "endpointDescribesThisHost".to_string(),
            json!(endpoint_describes_this_host),
        );
    }
    value
}

/// `get_mcp_endpoint_status` result object for the stdio-proxy
/// transport: the [`mcp_endpoint_status_value`] discovery fields for
/// the proxy endpoint, overridden to report `proxyingEnabled: true`
/// and `servingMode: "stdio-proxy"` plus the proxied endpoint's
/// base URL/port. Redacted exactly like the local variant (token
/// presence only, never the token value, and no `token` field).
/// This answer is produced locally by the stdio host — the tool is
/// never forwarded — so it describes the stdio host's own transport,
/// not the GUI host's view of itself.
fn proxy_endpoint_status_value(endpoint: &McpEndpoint, endpoint_path: &Path) -> Value {
    let mut value = mcp_endpoint_status_value(Some(endpoint), endpoint_path);
    if let Some(object) = value.as_object_mut() {
        object.insert("proxyingEnabled".to_string(), json!(true));
        object.insert("servingMode".to_string(), json!("stdio-proxy"));
        object.insert(
            "proxiedEndpointBaseUrl".to_string(),
            json!(endpoint.base_url.clone()),
        );
        object.insert(
            "proxiedEndpointPort".to_string(),
            json!(endpoint.port),
        );
        object.insert(
            "detail".to_string(),
            json!(
                "Stdio proxy: initialize, tools/list and tools/call \
                 (except this status tool) are forwarded to the \
                 discovered GUI endpoint over loopback HTTP; this \
                 host's confirmation + path gates apply pre-forward \
                 and the GUI host applies its own too. On persistent \
                 connect/401 failure after one rediscovery + retry \
                 the request is served from this host's local snapshot \
                 with proxyFallback noted. The discovered token is \
                 reported by presence only, never by value."
            ),
        );
    }
    value
}

/// One-line stderr diagnostic logged by [`run_stdio_reader`] at
/// startup. Reports the selected transport and the honest serving
/// mode (proxying to the discovered endpoint, or snapshot-only);
/// never includes the token value.
fn stdio_startup_endpoint_log_line(
    transport: &McpTransportMode,
    endpoint_path: &Path,
) -> String {
    match transport {
        McpTransportMode::StdioProxy { endpoint, .. } => format!(
            "mcp: stdio: discovered endpoint {} at {} (token present: {}); \
             proxying tools/call, tools/list and initialize to the GUI \
             host (local snapshot fallback on persistent reconnect \
             failure)",
            endpoint.base_url,
            endpoint_path.display(),
            endpoint.token.is_some(),
        ),
        McpTransportMode::Local => format!(
            "mcp: stdio: no proxy endpoint in use at {} (missing or \
             malformed endpoint file, or it names this host's own \
             listener); serving snapshot-only tools",
            endpoint_path.display(),
        ),
    }
}

// ---------------------------------------------------------------------------
// Server lifecycle
// ---------------------------------------------------------------------------

/// Runtime status of the native MCP listener, derived from a
/// [`NativeMcpState`] by [`mcp_server_status`]. Every field is
/// read straight from the state (no separate counters are invented
/// beyond the state's own `connections_served` handle, which
/// exists precisely so this struct can report it): when `running`
/// is `false`, `port` and `endpoint_path` are `None` regardless of
/// any stale values still recorded in the state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerStatus {
    /// Listener marked running and no shutdown signalled.
    pub running: bool,
    /// Bound loopback port while running (`None` otherwise).
    pub port: Option<u16>,
    /// Endpoint descriptor path while running (`None` otherwise);
    /// the path `start_native_mcp` wrote (or the env-derived
    /// default if a hand-built running state has none recorded).
    pub endpoint_path: Option<PathBuf>,
    /// Number of tools in the state's `tools/list` registry.
    pub tool_count: usize,
    /// Authenticated requests dispatched so far (see
    /// [`NativeMcpState::connections_served`]).
    pub connections_served: u64,
}

/// Report the listener status recorded in `state` (see
/// [`McpServerStatus`]). Takes the state by reference — call it on
/// a locked guard or a fresh snapshot clone — and never blocks on
/// the network.
pub fn mcp_server_status(state: &NativeMcpState) -> McpServerStatus {
    let running = state.running && !state.shutdown.load(Ordering::Relaxed);
    McpServerStatus {
        running,
        port: if running { state.port } else { None },
        endpoint_path: if running {
            Some(
                state
                    .endpoint_path
                    .clone()
                    .unwrap_or_else(endpoint_file_path),
            )
        } else {
            None
        },
        tool_count: state.tools.len(),
        connections_served: state.connections_served.load(Ordering::Relaxed),
    }
}

/// Connected-client status snapshot (T3134, Electron
/// `getMcpClientStatus` in `main/mcp/client-tracker.ts`): the tracked
/// `initialize` handshakes, the activity-refreshed `connected` flag,
/// the initialize count and the server start error. Locks only the
/// tracker (never the main state), so it is safe to call while holding
/// the state lock.
pub fn mcp_client_status(state: &NativeMcpState) -> crate::agent_connect::McpClientStatus {
    lock(&state.client_tracker).status()
}

/// Number of tools in `state`'s `tools/list` registry
/// ([`NativeMcpState::tools`]). Delegates straight to `state.tools.len()`
/// — the same value [`mcp_server_status`] reports as
/// [`McpServerStatus::tool_count`] — without building a full status.
pub fn mcp_state_tool_count(state: &NativeMcpState) -> usize {
    state.tools.len()
}

/// Whether `state`'s registry contains a tool whose name (trimmed)
/// equals `name` (trimmed). Returns `false` for an unknown name
/// (including empty/whitespace-only, for the normal registries,
/// whose tool names are non-empty).
pub fn mcp_state_has_tool(state: &NativeMcpState, name: &str) -> bool {
    let needle = name.trim();
    state.tools.iter().any(|tool| tool.name.trim() == needle)
}

/// Stop the listener whose lifecycle is recorded in `state`:
/// signal the shared shutdown flag the accept loop polls, clear
/// `running`/`port`/`endpoint_path`, and dial the just-cleared
/// port once so the loop's blocking `accept()` returns and its
/// thread exits (dropping the listener). Returns `true` if the
/// server was marked running and the stop was signalled, `false`
/// if it was not running (including a second consecutive stop).
///
/// In-flight connection threads are not interrupted: each finishes
/// (or times out) its current request, and the accept thread exits
/// asynchronously — a `connect` immediately after this returns may
/// still be queued by the kernel until the loop drops the listener
/// moments later. The endpoint file is deliberately left in place
/// (it may by then belong to a newer `start_native_mcp`); clients
/// discover the stopped server by failing to connect. Starting
/// again afterwards is just another [`start_native_mcp`] call,
/// which resets the shutdown flag.
pub fn stop_native_mcp(state: &mut NativeMcpState) -> bool {
    if !state.running {
        return false;
    }
    state.shutdown.store(true, Ordering::Relaxed);
    state.running = false;
    let port = state.port.take();
    state.endpoint_path = None;
    // Wake the blocking accept(): the loop checks the shutdown
    // flag before admitting anything, so this dummy connection is
    // accepted, discarded, and the listener dropped.
    if let Some(port) = port {
        let _ = TcpStream::connect(("127.0.0.1", port));
    }
    true
}

/// Rotate the bearer token: mint a fresh one with the existing
/// [`generate_token`] helper, store it in `state`, and — while the
/// server is running with a known port — atomically rewrite the
/// endpoint file (the recorded [`NativeMcpState::endpoint_path`],
/// or the env-derived default) with the new token. Returns the
/// fresh token.
///
/// The old token is rejected from the next request on:
/// `handle_connection` reads the expected token from the live
/// state per request (it no longer captures a clone at startup).
/// When the server is not running, only the state is updated and
/// no file is written (there is no port to publish; a later
/// [`start_native_mcp`] mints its own token anyway).
pub fn rotate_mcp_token(state: &mut NativeMcpState) -> String {
    let fresh = generate_token();
    state.token = fresh.clone();
    if state.running {
        if let Some(port) = state.port {
            match state.endpoint_path.clone() {
                Some(path) => write_endpoint_file_to(&path, port, &fresh),
                None => write_endpoint_file(port, &fresh),
            }
        }
    }
    fresh
}

/// Parse the raw HTTP/1.1 response of the loopback `tools/list` probe
/// (T3133; Tauri `mcp_test_connection` / Electron `testMcpConnection`)
/// into the reported tool count: non-200 -> `HTTP {status}: {body}`, a
/// JSON-RPC error object -> its `message`, otherwise the length of
/// `result.tools` (0 when absent or not an array).
pub fn parse_loopback_tools_response(text: &str) -> Result<usize, String> {
    let (head, body) = match text.split_once("\r\n\r\n") {
        Some((head, body)) => (head, body),
        None => (text, ""),
    };
    let status: u16 = head
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .nth(1)
        .and_then(|token| token.parse().ok())
        .unwrap_or(0);
    if status != 200 {
        return Err(format!("HTTP {status}: {body}"));
    }
    let value: Value = serde_json::from_str(body).map_err(|err| err.to_string())?;
    if let Some(message) = value
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
    {
        return Err(message.to_string());
    }
    Ok(value
        .get("result")
        .and_then(|result| result.get("tools"))
        .and_then(Value::as_array)
        .map(|tools| tools.len())
        .unwrap_or(0))
}

/// Run one real authenticated loopback `POST /mcp` `tools/list` probe
/// against `127.0.0.1:port` (T3133; Electron `loopbackRpc`). Proves the
/// socket accepts, the bearer token matches and the dispatch answers,
/// then counts the tools. Every failure is the message string.
pub fn loopback_tools_count(port: u16, token: &str) -> Result<usize, String> {
    use std::io::{Read as _, Write as _};
    let mut stream =
        TcpStream::connect(("127.0.0.1", port)).map_err(|err| err.to_string())?;
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
    let body = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}";
    let request = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nAuthorization: Bearer {token}\r\n{}: {}\r\nConnection: close\r\n\r\n{}",
        MCP_PROTOCOL_PATH,
        body.len(),
        crate::mcp_clients::MCP_PROBE_HEADER,
        crate::mcp_clients::MCP_PROBE_HEADER_VALUE,
        body
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|err| err.to_string())?;
    let mut text = String::new();
    stream
        .read_to_string(&mut text)
        .map_err(|err| err.to_string())?;
    parse_loopback_tools_response(&text)
}

/// Probe the loopback server described by `state` (T3133,
/// `mcp_test_connection`): not running / no bound port is the error
/// "MCP server is not running"; otherwise a real authenticated
/// `tools/list` round trip on `127.0.0.1:<port>`.
///
/// `state` is locked only briefly to read the running flag, port and
/// token; the lock is released BEFORE the socket round trip. This is
/// required, not just tidy: the accept-loop handler (`handle_connection`)
/// takes the same lock to serve the request, so holding it across the
/// probe would deadlock the in-process server until the read timeout.
pub fn test_mcp_connection(state: &Arc<Mutex<NativeMcpState>>) -> Result<usize, String> {
    let target = {
        let guard = lock(state);
        let status = mcp_server_status(&guard);
        match status.port {
            Some(port) if status.running && port != 0 => Some((port, guard.token.clone())),
            _ => None,
        }
    };
    let Some((port, token)) = target else {
        return Err("MCP server is not running".to_string());
    };
    loopback_tools_count(port, &token)
}

/// Bind `127.0.0.1:0`, publish the endpoint file, and spawn the accept
/// thread (bounded thread-per-connection: at most
/// [`MAX_MCP_CONNECTIONS`] concurrent connection threads, excess
/// connections get `503`). Returns `Some((port, token))`.
/// Returns `None` if the loopback bind or the follow-up `local_addr`
/// lookup fails (after logging via `eprintln!`); callers must continue
/// without MCP rather than aborting app startup.
///
/// On success the lifecycle fields of `state` are filled in under
/// the lock (fresh token, port, `running`, endpoint path, shutdown
/// flag reset to `false`) so [`mcp_server_status`] /
/// [`stop_native_mcp`] / [`rotate_mcp_token`] operate on them; the
/// accept thread is detached and exits when [`stop_native_mcp`]
/// signals shutdown and wakes its `accept()`. Calling this twice
/// without stopping binds a second listener and rewrites the
/// endpoint file (last wins, as before); both loops share the same
/// shutdown handle and per-request token from the state.
pub fn start_native_mcp(state: Arc<Mutex<NativeMcpState>>) -> Option<(u16, String)> {
    let token = generate_token();
    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("mcp: cannot bind 127.0.0.1:0: {error}");
            // T3134: surface the bind failure through the client tracker
            // (`recordStartError` in Electron `main/mcp/server.ts`), which
            // the MCP panel / Agent Connect sheet render as the start
            // error alert.
            let tracker = lock(&state).client_tracker.clone();
            lock(&tracker).record_start_error(Some(format!("cannot bind 127.0.0.1:0: {error}")));
            return None;
        }
    };
    let port = match listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(error) => {
            eprintln!("mcp: cannot get local_addr after bind 127.0.0.1:0: {error}");
            let tracker = lock(&state).client_tracker.clone();
            lock(&tracker).record_start_error(Some(format!(
                "cannot get local_addr after bind 127.0.0.1:0: {error}"
            )));
            return None;
        }
    };

    let endpoint_path = endpoint_file_path();
    {
        let mut guard = lock(&state);
        guard.shutdown.store(false, Ordering::Relaxed);
        guard.token = token.clone();
        guard.port = Some(port);
        guard.running = true;
        guard.endpoint_path = Some(endpoint_path.clone());
        // T3134: a successful start clears any previous start error
        // (`recordStartError(null)` after the server is up).
        lock(&guard.client_tracker).record_start_error(None);
    }
    write_endpoint_file_to(&endpoint_path, port, &token);
    let slots = Arc::new(ConnectionSlots::new());

    thread::spawn(move || accept_loop(listener, state, slots));
    Some((port, token))
}

/// In-flight MCP connection count plus the condition variable notified
/// whenever a slot is released (see `SlotGuard::drop`). The accept loop
/// only ever try-acquires (non-blocking) today, so nothing waits on `cv`
/// yet; it is notified on release so a future blocking admission wait
/// has the wakeup already wired. This is accept-loop server state —
/// created in `start_native_mcp` and shared via `Arc` between
/// `accept_loop` and each spawned `SlotGuard` — not part of the
/// app-visible [`NativeMcpState`] snapshot.
struct ConnectionSlots {
    current: Mutex<usize>,
    cv: Condvar,
}

impl ConnectionSlots {
    fn new() -> Self {
        Self {
            current: Mutex::new(0),
            cv: Condvar::new(),
        }
    }
}

/// Non-blocking try-acquire of one connection slot: increments the
/// in-flight count and returns `true` iff it was below
/// [`MAX_MCP_CONNECTIONS`]. Pair a successful acquire with exactly one
/// `SlotGuard` (whose `Drop` decrements + notifies) before spawning a
/// connection thread. Factored as a pure count operation so the
/// acquire/release semantics are unit-testable without sockets.
pub(crate) fn try_acquire_slot(state: &ConnectionSlots) -> bool {
    let mut current = lock(&state.current);
    if *current >= MAX_MCP_CONNECTIONS {
        return false;
    }
    *current += 1;
    true
}

/// RAII owner of one acquired connection slot (private): moving it into
/// the spawned connection thread guarantees the count is decremented
/// (and waiters notified) when the handler returns — or when the closure
/// is dropped if spawning itself fails.
struct SlotGuard {
    slots: Arc<ConnectionSlots>,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        {
            let mut current = lock(&self.slots.current);
            *current = current.saturating_sub(1);
        }
        self.slots.cv.notify_all();
    }
}

fn accept_loop(
    listener: TcpListener,
    state: Arc<Mutex<NativeMcpState>>,
    slots: Arc<ConnectionSlots>,
) {
    // Shutdown handle cloned once at entry: the very `Arc` stored
    // in the state, which `stop_native_mcp` signals with `store`
    // (the field's `Arc` identity is never replaced after
    // construction — see the `NativeMcpState` docs). The loop is
    // otherwise a plain blocking `accept()`; stop wakes it with a
    // dummy connection, and the flag is checked before admitting
    // anything (and after accept errors), so the wakeup connection
    // itself is discarded and never reaches `handle_connection`.
    let shutdown = lock(&state).shutdown.clone();
    // Bounded thread-per-connection (audit F4 remainder): each accepted
    // socket goes through `admit_connection`, which try-acquires a slot
    // before spawning; at the cap the excess connection is answered
    // `503` and closed instead of spawning. The overall read deadline
    // in `handle_connection` still bounds how long each admitted thread
    // can be pinned by a slow peer.
    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        match listener.accept() {
            Ok((stream, _peer)) => {
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }
                admit_connection(stream, Arc::clone(&slots), Arc::clone(&state));
            }
            Err(_) => {
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }
                // Transient accept error (e.g. EMFILE): do not busy-spin.
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// Admit one accepted socket: try-acquire a connection slot
/// non-blocking, at accept time and *before* `handle_connection`.
///
/// Over the cap: no thread is spawned; the socket is answered
/// immediately with the same JSON error shape as the other HTTP errors
/// (`503 {"error":"too many connections"}`), written before the stream
/// is dropped/closed. This path intentionally bypasses auth (and any
/// body handling) — shedding over-limit unauthenticated flood traffic
/// without spending a thread or an auth check on it is the point of
/// the cap.
///
/// Under the cap: spawn the connection thread with a `SlotGuard` moved
/// into the closure, so the slot is held for the handler's whole
/// lifetime and released (decrement + notify) when it returns. The
/// auth-before-body ordering inside `handle_connection` is unchanged.
fn admit_connection(
    mut stream: TcpStream,
    slots: Arc<ConnectionSlots>,
    state: Arc<Mutex<NativeMcpState>>,
) {
    if !try_acquire_slot(&slots) {
        let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
        let _ = stream.set_nodelay(true);
        write_json(&mut stream, 503, &json!({"error": "too many connections"}));
        return;
    }
    let slot_guard = SlotGuard { slots };
    thread::spawn(move || {
        let _slot_guard = slot_guard;
        handle_connection(stream, state);
    });
}

// ---------------------------------------------------------------------------
// HTTP connection handling (std-only, Content-Length framing)
// ---------------------------------------------------------------------------

/// Everything needed to authenticate/route a request, parsed from the
/// header block alone — before any body byte is *read* (bytes that
/// happened to arrive in the same TCP reads as the headers are carried
/// in `buffered_body_prefix` so no already-read body data is lost).
struct HttpHeaders {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    /// Parsed `Content-Length` (0 if missing/unparsable, as before);
    /// the 4 MiB cap check on it runs in [`read_http_body`], after auth.
    content_length: usize,
    /// `Transfer-Encoding` contains `chunked` (rejected with 400 after
    /// auth, before the body phase; previously also 400, pre-auth).
    chunked: bool,
    /// Body bytes already buffered past the header delimiter.
    buffered_body_prefix: Vec<u8>,
}

enum HeaderOutcome {
    Headers(HttpHeaders),
    /// Peer went away / read error / overall deadline expiry before a
    /// complete header block arrived.
    Closed,
    BadRequest(&'static str),
}

enum BodyOutcome {
    Body(Vec<u8>),
    /// Peer went away / read error / overall deadline expiry before
    /// `content_length` bytes arrived.
    Closed,
    /// Declared `Content-Length` exceeds [`MAX_BODY_BYTES`] (checked
    /// before any body read, after authentication).
    TooLarge,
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

/// Arm the per-read socket timeout for the time left until `deadline`
/// and report whether any time remains. `false` means the overall
/// [`TOTAL_READ_TIMEOUT`] deadline has expired: callers drop the
/// connection (same silent outcome as a read timeout / peer close).
/// Setting the socket timeout to the remaining time (rather than only
/// checking between reads) is what makes the deadline a real bound on
/// a blocking read, not just on drip-feed iterations.
fn arm_read_deadline(stream: &mut TcpStream, deadline: Instant) -> bool {
    let now = Instant::now();
    if now >= deadline {
        return false;
    }
    let remaining = deadline.duration_since(now);
    let _ = stream.set_read_timeout(Some(remaining.min(READ_TIMEOUT)));
    true
}

/// Phase 1 of request reading: read and parse *only* the header block
/// (64 KiB cap preserved verbatim from the old combined reader), so
/// `handle_connection` can verify method/token/path before any body
/// read. Bytes that arrived past the header delimiter in the same TCP
/// reads are returned as `buffered_body_prefix` for phase 2.
fn read_http_headers(stream: &mut TcpStream, deadline: Instant) -> HeaderOutcome {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let (header_end, delimiter_len) = loop {
        if let Some(found) = find_header_end(&buf) {
            break found;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return HeaderOutcome::BadRequest("Request headers too large");
        }
        if !arm_read_deadline(stream, deadline) {
            return HeaderOutcome::Closed;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return HeaderOutcome::Closed,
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

    let chunked = headers
        .get("transfer-encoding")
        .map(|v| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);

    // Missing/unparsable Content-Length defaults to 0, as before
    // (fail-closed via the empty-body 400 in `handle_connection`).
    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);

    HeaderOutcome::Headers(HttpHeaders {
        method,
        path,
        headers,
        content_length,
        chunked,
        buffered_body_prefix: buf[header_end + delimiter_len..].to_vec(),
    })
}

/// Phase 2 of request reading (post-auth only): enforce the 4 MiB cap
/// on the declared length, then read exactly `content_length` bytes —
/// counting against the cap as we go (each read is limited to the
/// bytes still needed, so the buffer can never overshoot the declared
/// length, let alone the cap) — under the same overall deadline that
/// phase 1 started. `buffered` is phase 1's already-read prefix.
fn read_http_body(
    stream: &mut TcpStream,
    buffered: Vec<u8>,
    content_length: usize,
    deadline: Instant,
) -> BodyOutcome {
    if content_length > MAX_BODY_BYTES {
        return BodyOutcome::TooLarge;
    }
    let mut body = buffered;
    body.truncate(content_length);
    let mut chunk = [0u8; 8192];
    while body.len() < content_length {
        if !arm_read_deadline(stream, deadline) {
            return BodyOutcome::Closed;
        }
        let want = (content_length - body.len()).min(chunk.len());
        match stream.read(&mut chunk[..want]) {
            Ok(0) | Err(_) => return BodyOutcome::Closed,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    body.truncate(content_length);
    BodyOutcome::Body(body)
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
        503 => "Service Unavailable",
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

fn handle_connection(mut stream: TcpStream, state: Arc<Mutex<NativeMcpState>>) {
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let _ = stream.set_nodelay(true);
    // Overall deadline spanning BOTH read phases (Instant start +
    // TOTAL_READ_TIMEOUT); `arm_read_deadline` re-arms the per-read
    // socket timeout to the remaining time before every read.
    let deadline = Instant::now() + TOTAL_READ_TIMEOUT;

    // Phase 1: headers only. Method → token → path are then checked
    // BEFORE any body byte is read (audit F4; Electron ordering).
    // This is safe for framing here because the server speaks exactly
    // one request per connection (`Connection: close` on every
    // response, stream dropped on return): there is no keep-alive
    // reuse to desynchronise. Responding without consuming a body the
    // client may already have sent can at worst RST the closing
    // socket after our response bytes — legitimate shim clients send
    // their whole (small) body up front and it is typically already
    // sitting in `buffered_body_prefix`.
    let headers = match read_http_headers(&mut stream, deadline) {
        HeaderOutcome::Headers(headers) => headers,
        HeaderOutcome::Closed => return,
        HeaderOutcome::BadRequest(message) => {
            write_json(&mut stream, 400, &json!({"error": message}));
            return;
        }
    };

    if headers.method != "POST" {
        write_json(&mut stream, 405, &json!({"error": "Method not allowed"}));
        return;
    }

    // Expected token read from the live state on every request
    // (brief lock, cloned out before the compare): this is what
    // makes `rotate_mcp_token` effective immediately — after a
    // rotation the previous token no longer matches here. An empty
    // stored token (server never started) fails closed inside
    // `token_matches`.
    let expected_token = lock(&state).token.clone();
    if !token_matches(bearer_token(&headers.headers), &expected_token) {
        write_json(&mut stream, 401, &json!({"error": "Unauthorized"}));
        return;
    }

    let path = headers.path.split('?').next().unwrap_or("");
    if path != MCP_PROTOCOL_PATH {
        write_json(&mut stream, 404, &json!({"error": "Not found"}));
        return;
    }

    // T3134: connected-client tracker hooks (Electron `http-server.ts`
    // `onActivity` / `onInitialize`). Probe requests (the "Test
    // connection" round trip and the doctor) carry the probe header and
    // are ignored. Activity is recorded for every authorized non-probe
    // request before the body is read, exactly like the web server; the
    // `initialize` handshake identity is recorded once the body parses.
    let is_probe = headers
        .headers
        .get(crate::mcp_clients::MCP_PROBE_HEADER)
        .is_some_and(|value| value == crate::mcp_clients::MCP_PROBE_HEADER_VALUE);
    let client_tracker = lock(&state).client_tracker.clone();
    if !is_probe {
        lock(&client_tracker).record_activity();
    }

    // Framing checks that need only headers, still before the body
    // read. Precedence change vs the old combined reader (documented):
    // chunked/oversize used to win over 405/401/404; for authenticated
    // well-formed requests the 400/413 outcomes are unchanged, while
    // unauthenticated/wrong-method/wrong-path requests now get their
    // 405/401/404 without the framing error masking it.
    if headers.chunked {
        write_json(
            &mut stream,
            400,
            &json!({"error": "chunked transfer encoding not supported; send Content-Length"}),
        );
        return;
    }

    // Phase 2: body, capped at MAX_BODY_BYTES (counting, inside
    // `read_http_body`) and bounded by the same overall deadline.
    let body = match read_http_body(
        &mut stream,
        headers.buffered_body_prefix,
        headers.content_length,
        deadline,
    ) {
        BodyOutcome::Body(body) => body,
        BodyOutcome::Closed => return,
        BodyOutcome::TooLarge => {
            write_json(&mut stream, 413, &json!({"error": "Request body too large"}));
            return;
        }
    };

    if body.is_empty() {
        write_json(&mut stream, 400, &json!({"error": "Empty request body"}));
        return;
    }

    let text = String::from_utf8_lossy(&body);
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

    // T3134: record every `initialize` handshake in this payload
    // (single object or batch) with its `params.clientInfo` identity.
    if !is_probe {
        let handshakes = crate::mcp_clients::initialize_client_infos(&parsed);
        if !handshakes.is_empty() {
            let mut tracker = lock(&client_tracker);
            for (name, version) in handshakes {
                tracker.record_initialize(&name, version.as_deref());
            }
        }
    }

    // Snapshot under the lock for read-only dispatch, then pass the
    // live Mutex as the mutation sink so `seek` can queue a
    // PendingAction into real state (the snapshot clone would be
    // discarded). That lock is only re-taken briefly inside the seek
    // arm to queue; it is never held across JSON-RPC handling.
    let snapshot = lock(&state).clone();
    // Authenticated and parsed: count this served request (the
    // snapshot clone shares the live state's counter handle).
    snapshot.connections_served.fetch_add(1, Ordering::Relaxed);
    // The HTTP host path never proxies: always Local (the forwarded
    // target, when a stdio shim proxies here, is this very handler).
    match dispatch_payload(&parsed, &snapshot, Some(&state), &McpTransportMode::Local) {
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
    transport: &McpTransportMode,
) -> Option<Value> {
    match payload {
        Value::Array(messages) => {
            let responses: Vec<Value> = messages
                .iter()
                .filter_map(|message| {
                    handle_rpc_message(message, state, pending_sink, transport)
                })
                .collect();
            if responses.is_empty() {
                None
            } else {
                Some(Value::Array(responses))
            }
        }
        Value::Object(_) => handle_rpc_message(payload, state, pending_sink, transport),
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

// ---------------------------------------------------------------------------
// Stdio-proxy forwarder (slice 1): bounded loopback HTTP POST to the
// discovered GUI endpoint. See [`McpTransportMode`] for the policy,
// rediscovery, fallback and protocol-error rules this implements.
// ---------------------------------------------------------------------------

/// Why one proxy POST did not yield a forwarded JSON-RPC reply.
enum ProxyFailure {
    /// `connect_timeout` failed (refused, unreachable, timed out at
    /// connect): rediscovery-triggering.
    Connect(String),
    /// GUI endpoint answered HTTP 401: rediscovery-triggering (the
    /// endpoint file may have rotated to a fresh token).
    Unauthorized,
    /// GUI endpoint answered a non-200, non-401 status.
    Status(u16),
    /// Write/read deadline or socket timeout while talking to the GUI.
    Timeout(String),
    /// Other socket I/O error.
    Io(String),
    /// Response headers/chunking/JSON could not be understood.
    Malformed(String),
    /// Declared response body exceeds [`MAX_BODY_BYTES`].
    TooLarge,
}

impl ProxyFailure {
    /// Connect failures and 401s trigger the one rediscovery + retry;
    /// everything else is terminal for this message.
    fn triggers_rediscovery(&self) -> bool {
        matches!(self, Self::Connect(_) | Self::Unauthorized)
    }

    fn describe(&self) -> String {
        match self {
            Self::Connect(error) => format!("connect to GUI endpoint failed: {error}"),
            Self::Unauthorized => "GUI endpoint answered HTTP 401 Unauthorized".to_string(),
            Self::Status(status) => format!("GUI endpoint answered HTTP {status}"),
            Self::Timeout(error) => {
                format!("timed out waiting for GUI endpoint: {error}")
            }
            Self::Io(error) => format!("I/O with GUI endpoint failed: {error}"),
            Self::Malformed(error) => {
                format!("malformed response from GUI endpoint: {error}")
            }
            Self::TooLarge => {
                "response from GUI endpoint exceeds the 4 MiB body cap".to_string()
            }
        }
    }
}

/// Outcome of a (possibly rediscovery-retried) proxy attempt for one
/// JSON-RPC message.
enum ProxyAttempt {
    /// The GUI host answered with a well-formed JSON-RPC reply object
    /// (result or error — relayed verbatim by the caller).
    Forwarded(Value),
    /// Persistent connect/401 failure (after the one rediscovery +
    /// retry, or no valid endpoint on rediscovery, or rediscovery
    /// found ourselves): serve this message locally and annotate.
    Fallback(String),
    /// Terminal failure (non-401 non-200, timeout, malformed,
    /// oversized): honest protocol error, no local dispatch.
    ProtocolError(String),
}

/// HTTP path component of a validated endpoint `base_url` (`/mcp` for
/// the writer's shape; `/mcp` when the URL carries no path).
pub(crate) fn endpoint_http_path(base_url: &str) -> String {
    let Some(scheme_end) = base_url.find("://") else {
        return MCP_PROTOCOL_PATH.to_string();
    };
    let authority_and_path = &base_url[scheme_end + 3..];
    match authority_and_path.find('/') {
        Some(index) => authority_and_path[index..].to_string(),
        None => MCP_PROTOCOL_PATH.to_string(),
    }
}

/// Map a read error on the proxy socket to a timeout vs plain I/O
/// failure (socket read timeouts surface as `WouldBlock`/`TimedOut`).
fn proxy_read_failure(error: &std::io::Error, phase: &str) -> ProxyFailure {
    if matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    ) {
        ProxyFailure::Timeout(format!("{phase}: {error}"))
    } else {
        ProxyFailure::Io(format!("{phase}: {error}"))
    }
}

/// POST one serialized JSON-RPC message to `endpoint` over a bounded
/// `TcpStream` HTTP/1.1 connection and return the parsed JSON-RPC
/// reply. Request: request line, `Host`, `Authorization: Bearer`
/// (only when the endpoint carries a token), `Content-Type`,
/// `Content-Length`, `Connection: close`. Response reads are capped
/// (64 KiB headers / 4 MiB body, mirroring the server side) and
/// bounded by [`PROXY_TOTAL_TIMEOUT`] overall plus per-read/write
/// socket timeouts; chunked responses are rejected, as server-side.
fn post_json_rpc_to_endpoint(endpoint: &McpEndpoint, body: &str) -> Result<Value, ProxyFailure> {
    if body.len() > MAX_BODY_BYTES {
        return Err(ProxyFailure::TooLarge);
    }
    // Loopback only: the endpoint was validated loopback by
    // `parse_mcp_endpoint`, and 127.0.0.1 serves both the
    // `127.0.0.1` and `localhost` spellings the writer emits.
    let address = SocketAddr::from(([127, 0, 0, 1], endpoint.port));
    let mut stream = TcpStream::connect_timeout(&address, PROXY_CONNECT_TIMEOUT)
        .map_err(|error| ProxyFailure::Connect(error.to_string()))?;
    let _ = stream.set_read_timeout(Some(PROXY_READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(PROXY_WRITE_TIMEOUT));
    let _ = stream.set_nodelay(true);
    let authorization = match endpoint
        .token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        Some(token) => format!("Authorization: Bearer {token}\r\n"),
        None => String::new(),
    };
    let request = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        endpoint_http_path(&endpoint.base_url),
        endpoint.port,
        authorization,
        body.len(),
        body,
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| proxy_read_failure(&error, "write"))?;
    let _ = stream.flush();

    // Response headers first, capped like the server side.
    let deadline = Instant::now() + PROXY_TOTAL_TIMEOUT;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let (header_end, delimiter_len) = loop {
        if let Some(found) = find_header_end(&buf) {
            break found;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(ProxyFailure::Malformed(
                "response headers too large".to_string(),
            ));
        }
        if !arm_read_deadline(&mut stream, deadline) {
            return Err(ProxyFailure::Timeout(
                "overall response deadline expired".to_string(),
            ));
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                return Err(ProxyFailure::Io(
                    "GUI endpoint closed before answering".to_string(),
                ))
            }
            Ok(count) => buf.extend_from_slice(&chunk[..count]),
            Err(error) => return Err(proxy_read_failure(&error, "read headers")),
        }
    };
    let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = header_text.lines();
    let status_line = lines.next().unwrap_or_default();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|token| token.parse().ok())
        .ok_or_else(|| ProxyFailure::Malformed("missing HTTP status".to_string()))?;
    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    if status == 401 {
        return Err(ProxyFailure::Unauthorized);
    }
    if status != 200 {
        return Err(ProxyFailure::Status(status));
    }
    if headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        return Err(ProxyFailure::Malformed(
            "chunked response not supported".to_string(),
        ));
    }
    let content_length: usize = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| ProxyFailure::Malformed("missing Content-Length".to_string()))?;
    if content_length > MAX_BODY_BYTES {
        return Err(ProxyFailure::TooLarge);
    }

    // Response body, counted against the cap under the same deadline.
    let mut response_body = buf[header_end + delimiter_len..].to_vec();
    response_body.truncate(content_length);
    while response_body.len() < content_length {
        if !arm_read_deadline(&mut stream, deadline) {
            return Err(ProxyFailure::Timeout(
                "overall response deadline expired".to_string(),
            ));
        }
        let want = (content_length - response_body.len()).min(chunk.len());
        match stream.read(&mut chunk[..want]) {
            Ok(0) => {
                return Err(ProxyFailure::Io(
                    "GUI endpoint closed mid-response".to_string(),
                ))
            }
            Ok(count) => response_body.extend_from_slice(&chunk[..count]),
            Err(error) => return Err(proxy_read_failure(&error, "read body")),
        }
    }
    serde_json::from_slice(&response_body)
        .map_err(|error| ProxyFailure::Malformed(error.to_string()))
}

/// Attempt to forward `message` to `endpoint`; on connect failure /
/// 401, rediscover once at `endpoint_path` and retry exactly once
/// with the fresh endpoint/token (see [`McpTransportMode`] for the
/// full failure taxonomy). The self-endpoint guard is re-checked
/// against the rediscovered endpoint before the retry.
fn attempt_proxy_forward(
    message: &Value,
    endpoint: &McpEndpoint,
    endpoint_path: &Path,
    state: &NativeMcpState,
) -> ProxyAttempt {
    let body = message.to_string();
    match post_json_rpc_to_endpoint(endpoint, &body) {
        Ok(reply) => ProxyAttempt::Forwarded(reply),
        Err(failure) if failure.triggers_rediscovery() => {
            let detail = failure.describe();
            let Some(fresh) = discover_mcp_endpoint_at(endpoint_path) else {
                return ProxyAttempt::Fallback(format!(
                    "{detail}; endpoint rediscovery at {} found no valid \
                     endpoint; served from local snapshot",
                    endpoint_path.display()
                ));
            };
            if state.running && state.port == Some(fresh.port) {
                return ProxyAttempt::Fallback(format!(
                    "{detail}; rediscovered endpoint port {} is this host's \
                     own listener; served locally instead of proxying to \
                     itself",
                    fresh.port
                ));
            }
            match post_json_rpc_to_endpoint(&fresh, &body) {
                Ok(reply) => ProxyAttempt::Forwarded(reply),
                Err(retry_failure) if retry_failure.triggers_rediscovery() => {
                    ProxyAttempt::Fallback(format!(
                        "{detail}; rediscovery found {} but the retry also \
                         failed ({}); served from local snapshot",
                        fresh.base_url,
                        retry_failure.describe()
                    ))
                }
                Err(retry_failure) => {
                    ProxyAttempt::ProtocolError(retry_failure.describe())
                }
            }
        }
        Err(failure) => ProxyAttempt::ProtocolError(failure.describe()),
    }
}

/// Insert the `proxyFallback` / `proxyDetail` / `servingMode` note
/// into a tool result or a plain (`tools/list` / `initialize`)
/// result object. For tool results the note lands in
/// `structuredContent` (the canonical machine-readable payload) and
/// is appended to the text content; for plain results it lands in
/// the result object itself. Never touches `queued` / `applied` —
/// those keep the local dispatcher's honest values.
fn insert_proxy_fallback_fields(result: &mut Value, detail: &str) {
    let Some(object) = result.as_object_mut() else {
        return;
    };
    let structured_is_object = object
        .get("structuredContent")
        .is_some_and(Value::is_object);
    if structured_is_object {
        if let Some(structured) = object
            .get_mut("structuredContent")
            .and_then(Value::as_object_mut)
        {
            structured.insert("proxyFallback".to_string(), json!(true));
            structured.insert("proxyDetail".to_string(), json!(detail));
            structured.insert(
                "servingMode".to_string(),
                json!("snapshot-fallback"),
            );
        }
    } else {
        object.insert("proxyFallback".to_string(), json!(true));
        object.insert("proxyDetail".to_string(), json!(detail));
        object.insert(
            "servingMode".to_string(),
            json!("snapshot-fallback"),
        );
    }
    if let Some(content) = object.get_mut("content").and_then(Value::as_array_mut) {
        for item in content.iter_mut() {
            if let Some(text) = item
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string)
            {
                item["text"] = json!(format!("{text}\nProxy fallback: {detail}"));
            }
        }
    }
}

/// Annotate a locally-dispatched JSON-RPC reply with the proxy
/// fallback note (see [`insert_proxy_fallback_fields`]); protocol
/// error replies get the note in the error object and message.
fn annotate_proxy_fallback_reply(mut reply: Value, detail: &str) -> Value {
    if let Some(result) = reply.get_mut("result") {
        insert_proxy_fallback_fields(result, detail);
    } else if let Some(error) = reply.get_mut("error") {
        if let Some(object) = error.as_object_mut() {
            object.insert("proxyFallback".to_string(), json!(true));
            object.insert("proxyDetail".to_string(), json!(detail));
            if let Some(message) = object
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
            {
                object.insert(
                    "message".to_string(),
                    json!(format!("{message} (proxy fallback: {detail})")),
                );
            }
        }
    }
    reply
}

/// Forward one `initialize` / `tools/list` / `tools/call` message
/// (pre-forward local gates for `tools/call` are the caller's job —
/// see the `tools/call` arm) and shape the outcome: GUI reply
/// verbatim (id normalized to the requester's), local dispatch +
/// `proxyFallback` annotation on persistent connect/401 failure, or
/// an honest `-32603` protocol error (nothing queued or applied by
/// this host) on any other failure.
fn proxy_rpc_message(
    message: &Value,
    id: &Value,
    state: &NativeMcpState,
    pending_sink: Option<&Mutex<NativeMcpState>>,
    endpoint: &McpEndpoint,
    endpoint_path: &Path,
) -> Value {
    match attempt_proxy_forward(message, endpoint, endpoint_path, state) {
        ProxyAttempt::Forwarded(mut reply) => {
            if !reply.is_object()
                || (reply.get("result").is_none() && reply.get("error").is_none())
            {
                return rpc_error(
                    id,
                    -32603,
                    "proxy to GUI MCP endpoint failed: malformed reply \
                     (not a JSON-RPC result/error object); nothing was \
                     queued or applied by this host",
                );
            }
            if reply.get("id") != Some(id) {
                reply["id"] = id.clone();
            }
            reply
        }
        ProxyAttempt::Fallback(detail) => {
            let local = handle_rpc_message(
                message,
                state,
                pending_sink,
                &McpTransportMode::Local,
            );
            match local {
                Some(reply) => annotate_proxy_fallback_reply(reply, &detail),
                None => rpc_error(
                    id,
                    -32603,
                    &format!(
                        "proxy to GUI MCP endpoint failed: {detail}; and \
                         local fallback produced no reply; nothing was \
                         queued or applied"
                    ),
                ),
            }
        }
        ProxyAttempt::ProtocolError(detail) => rpc_error(
            id,
            -32603,
            &format!(
                "proxy to GUI MCP endpoint failed: {detail}; nothing was \
                 queued or applied by this host"
            ),
        ),
    }
}

fn handle_rpc_message(
    message: &Value,
    state: &NativeMcpState,
    pending_sink: Option<&Mutex<NativeMcpState>>,
    transport: &McpTransportMode,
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
        "initialize" => {
            // Stdio-proxy slice 1: forward `initialize` too (the
            // GUI host's protocol/serverInfo is the one the proxied
            // tools will actually run under); fall back locally with
            // a `proxyFallback` note on persistent connect/401
            // failure. Local/HTTP/self-endpoint dispatch is unchanged.
            if let Some((endpoint, endpoint_path)) = transport.proxy_target(state) {
                return Some(proxy_rpc_message(
                    message,
                    &id,
                    state,
                    pending_sink,
                    endpoint,
                    endpoint_path,
                ));
            }
            Some(rpc_reply(
                &id,
                json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {"tools": {"listChanged": false}, "resources": {"listChanged": false}, "prompts": {"listChanged": false}},
                "serverInfo": {
                    "name": SERVER_NAME,
                    "version": SERVER_VERSION,
                },
                "instructions": "OpenEditor native is a desktop video editor you can drive \
                    over MCP. Start with get_app_state (app, route, project and playhead). \
                    This minimal native host also implements get_timeline_state, \
                    get_selected_clip, get_project_info, get_playback_state, \
                    list_pending_actions (read-only peek at queued actions; \
                    draining is app-side), seek (queues the clamped target for \
                    the editor to apply; applied:false, queued:true), select_clip \
                    (queues a clip selection by label; applied:false, queued:true), \
                    delete_clip / trim_clip / split_clip (queue an edit of the \
                    mirrored clip at a list_clips index; applied:false, \
                    queued:true, blocked under the confirmation policy), \
                    list_clips / get_clip (read the mirrored clip list by index), \
                    get_timeline_summary (track/clip counts and duration), and \
                    get_capabilities / list_transitions / get_export_options \
                    (pure static catalogs: tool names, transition kinds, effect \
                    ranges and export presets), and \
                    get_mcp_endpoint_status (redacted GUI-endpoint discovery; \
                    in stdio proxy mode this host forwards initialize, \
                    tools/list and tools/call to the GUI host — local \
                    confirmation/path gates pre-forward, GUI gates \
                    again — and only falls back to its snapshot, with \
                    proxyFallback noted, after a failed rediscovery \
                    retry). \
                    The full tool registry arrives in later waves.",
                }),
            ))
        }
        "notifications/initialized" | "notifications/cancelled" => None,
        "ping" => Some(rpc_reply(&id, json!({}))),
        "tools/list" => {
            // Proxy slice 1: the GUI registry is authoritative in
            // StdioProxy mode (the tools about to be called live
            // there); Local mode lists this host's registry as before.
            if let Some((endpoint, endpoint_path)) = transport.proxy_target(state) {
                return Some(proxy_rpc_message(
                    message,
                    &id,
                    state,
                    pending_sink,
                    endpoint,
                    endpoint_path,
                ));
            }
            Some(rpc_reply(&id, json!({"tools": tools_list_value(&state.tools)})))
        }
        "resources/list" => Some(rpc_reply(
            &id,
            json!({"resources": resources_list_value()}),
        )),
        "resources/read" => {
            let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            if uri.is_empty() {
                return Some(rpc_error(
                    &id,
                    -32602,
                    "Invalid params: missing resource uri",
                ));
            }
            if uri != PROJECT_INFO_RESOURCE_URI {
                return Some(rpc_error(
                    &id,
                    -32602,
                    &format!("Invalid params: unknown resource uri: {uri}"),
                ));
            }
            let text = project_info_snapshot(state).to_string();
            Some(rpc_reply(
                &id,
                json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": PROJECT_INFO_RESOURCE_MIME_TYPE,
                        "text": text,
                    }],
                }),
            ))
        }
        "prompts/list" => Some(rpc_reply(
            &id,
            json!({"prompts": prompts_list_value()}),
        )),
        "prompts/get" => {
            let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            if name.is_empty() {
                return Some(rpc_error(
                    &id,
                    -32602,
                    "Invalid params: missing prompt name",
                ));
            }
            if name != SUMMARIZE_PROJECT_PROMPT_NAME {
                return Some(rpc_error(
                    &id,
                    -32602,
                    &format!("Invalid params: unknown prompt: {name}"),
                ));
            }
            let snapshot = project_info_snapshot(state).to_string();
            let text = format!("Summarize this OpenEditor project: {snapshot}");
            Some(rpc_reply(
                &id,
                json!({
                    "description": SUMMARIZE_PROJECT_PROMPT_DESCRIPTION,
                    "messages": [{
                        "role": "user",
                        "content": {"type": "text", "text": text},
                    }],
                }),
            ))
        }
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
            // `get_mcp_endpoint_status` reports THIS host's transport
            // and is therefore never forwarded (the GUI host would
            // only describe itself); `call_tool` answers it from the
            // transport mode directly.
            if name == "get_mcp_endpoint_status" {
                return Some(rpc_reply(
                    &id,
                    call_tool(state, name, &arguments, pending_sink, transport),
                ));
            }
            // Stdio-proxy forwarding (slice 1). POLICY (T2941 item 4):
            // this host's local confirmation + path gates apply
            // PRE-forward — a denial is answered locally and nothing
            // is sent — and the GUI host re-applies its own gates on
            // receipt (double gate, fail-closed; see
            // [`McpTransportMode`]). The local `get_clip` index
            // pre-validation below is skipped while forwarding (the
            // GUI's mirror is authoritative; it answers `-32602`
            // itself, and a local fallback re-runs this arm in Local
            // mode, validation included, via `proxy_rpc_message`).
            if let Some((endpoint, endpoint_path)) = transport.proxy_target(state) {
                if let Some(denial) =
                    pre_dispatch_tool_denial(state, name, &arguments)
                {
                    return Some(rpc_reply(&id, denial));
                }
                return Some(proxy_rpc_message(
                    message,
                    &id,
                    state,
                    pending_sink,
                    endpoint,
                    endpoint_path,
                ));
            }
            // `get_clip` index failures are protocol-level invalid
            // params (`-32602`, mirroring `resources/read` unknown-uri
            // and the missing-tool-name error above), not tool errors:
            // the index names something that does not exist in the
            // mirrored clip list. The `call_tool` arm keeps a defensive
            // tool-error fallback for direct dispatch.
            if name == "get_clip" {
                match clip_index_arg(&arguments) {
                    None => {
                        let message = if arguments.get("index").is_none() {
                            "Invalid params: missing clip index".to_string()
                        } else {
                            "Invalid params: invalid clip index".to_string()
                        };
                        return Some(rpc_error(&id, -32602, &message));
                    }
                    Some(index) if state.clips.get(index).is_none() => {
                        return Some(rpc_error(
                            &id,
                            -32602,
                            &format!("Invalid params: unknown clip index: {index}"),
                        ));
                    }
                    Some(_) => {}
                }
            }
            Some(rpc_reply(
                &id,
                call_tool(state, name, &arguments, pending_sink, transport),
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

// ---------------------------------------------------------------------------
// Stdio transport core (MIGRATION 3.13.1)
// ---------------------------------------------------------------------------

/// Run the MCP stdio transport core: read newline-delimited JSON-RPC
/// messages (MCP stdio framing — one message per line) from `reader`
/// until EOF, dispatch each through the same `dispatch_payload` logic
/// `handle_connection` uses for HTTP (so `tools/list`, `tools/call` via
/// `call_tool`, `ping`, `initialize`, resources/prompts and the rest
/// share one implementation — no tool logic is duplicated here), and
/// write one compact JSON response line per request to `writer`,
/// flushing after every line so a live client is never left waiting on
/// a buffered reply.
///
/// `state` is a borrowed snapshot, so LOCAL dispatch is
/// snapshot-only (`pending_sink: None`): locally-served mutating
/// tools validate and clamp exactly as over HTTP but report
/// `queued: false` / `applied: false` honestly, since there is no
/// live `Mutex` here to queue into. The snapshot's `path_guard`
/// (T1663) and `confirmation_policy` ride along unchanged and gate
/// locally — including pre-forward in proxy mode (see
/// [`McpTransportMode`] for the double-gate policy).
///
/// On entry it logs one stderr line (never stdout, so JSON-RPC framing
/// is unaffected) reporting the selected transport: discovery in the
/// endpoint file at `endpoint_file_path` (see
/// [`discover_mcp_endpoint`]) selects `StdioProxy` (base URL + token
/// presence only, never the token value) via
/// [`stdio_transport_mode_for`] — `initialize`, `tools/list` and
/// `tools/call` then forward to the GUI host, with one
/// rediscovery + retry on connect failure/401 and a noted local
/// snapshot fallback on persistent failure — while no discovery (or
/// the self-endpoint guard: the endpoint is this state's own running
/// listener) selects Local snapshot serving. The same outcome is
/// available live via the never-forwarded `get_mcp_endpoint_status`
/// tool.
///
/// Framing / counting rules:
/// - blank or whitespace-only lines are skipped (not counted);
/// - every other line counts as processed, including notifications and
///   malformed lines;
/// - a parsed non-object / batch array goes through `dispatch_payload`
///   as-is (a batch whose responses are non-empty is written back as
///   one JSON array line);
/// - a single JSON-RPC object with no `id` member is a notification:
///   it is dispatched (the shared dispatcher already answers
///   `notifications/*` and unknown notifications with `None`) but
///   never written back;
/// - a malformed JSON line is answered with the same parse-error shape
///   the HTTP handler uses (see `handle_connection`): `id: null`,
///   code `-32700`, message from the serde error — and processing
///   continues with the next line.
///
/// Reader/writer/flush I/O errors are propagated. This function does
/// not spawn a thread or touch the process's real stdin/stdout;
/// follow-up app wiring (not part of this change) is expected to spawn
/// a thread feeding it `io::stdin().lock()` / `io::stdout().lock()`.
/// (In `StdioProxy` mode mutating tools queue on the GUI host via
/// the forwarded call; a per-request `Arc<Mutex<NativeMcpState>>`
/// snapshot plus a live pending sink, as `handle_connection` uses,
/// would only be needed for same-process Local queueing.)
///
/// Returns the number of non-empty lines processed.
pub fn run_stdio_reader<R: BufRead, W: Write>(
    reader: R,
    writer: &mut W,
    state: &NativeMcpState,
) -> std::io::Result<usize> {
    // Startup transport selection + honesty diagnostic (stderr only;
    // stdout is the MCP protocol channel): discover the GUI endpoint
    // once at entry and select the dispatch transport from it
    // (StdioProxy, or Local when nothing was discovered / the
    // endpoint is this state's own running listener — the
    // self-endpoint guard in `stdio_transport_mode_for`).
    let endpoint_path = endpoint_file_path();
    let discovered = discover_mcp_endpoint_at(&endpoint_path);
    let transport = stdio_transport_mode_for(state, discovered, endpoint_path.clone());
    eprintln!("{}", stdio_startup_endpoint_log_line(&transport, &endpoint_path));
    let mut processed: usize = 0;
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        processed += 1;

        let parsed: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(error) => {
                let response = rpc_error(&Value::Null, -32700, &error.to_string());
                writeln!(writer, "{response}")?;
                writer.flush()?;
                continue;
            }
        };

        // A single object without an `id` member is a JSON-RPC
        // notification: it is still dispatched (the shared dispatcher
        // returns `None` for `notifications/*` and unknown
        // notifications), but never written back. Batch /
        // non-object payloads keep `dispatch_payload`'s own filtering.
        let is_notification =
            matches!(&parsed, Value::Object(map) if !map.contains_key("id"));
        let response = dispatch_payload(&parsed, state, None, &transport);
        if is_notification {
            continue;
        }
        if let Some(response) = response {
            writeln!(writer, "{response}")?;
            writer.flush()?;
        }
    }
    Ok(processed)
}

/// `tools/list` registry serialization: one `{name, description,
/// inputSchema, annotations}` object per registered tool, in registry
/// order. `inputSchema` is the tool's own
/// [`NativeToolInfo::input_schema`] (serialized under that camel-case
/// name, matching the `Serialize` rename): specific schemas for
/// `seek` / `select_clip` / `get_clip` / `delete_clip` / `trim_clip` /
/// `split_clip`, the permissive
/// `{type: object, properties: {}, additionalProperties: true}` for
/// the rest. The `annotations` object carries the four
/// MCP 2025-11-25 hints from the tool's [`NativeToolAnnotations`].
/// Clients ignoring the now per-tool `inputSchema` values are
/// unaffected (the field was always present).
pub fn tools_list_value(tools: &[NativeToolInfo]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": tool.input_schema,
                    "annotations": {
                        "readOnlyHint": tool.annotations.read_only_hint,
                        "destructiveHint": tool.annotations.destructive_hint,
                        "idempotentHint": tool.annotations.idempotent_hint,
                        "openWorldHint": tool.annotations.open_world_hint,
                    },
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

/// `get_timeline_summary` snapshot object: the mirrored track count
/// (`track_count` is `null` when [`NativeMcpState::timeline_track_count`]
/// is `None`, i.e. unknown — never invented), the mirrored clip count,
/// and the timeline duration. `duration_sec` is returned as-is:
/// `0.0` means unknown/not reported (see
/// [`NativeMcpState::duration_sec`]).
pub fn timeline_summary_snapshot(state: &NativeMcpState) -> Value {
    json!({
        "track_count": state.timeline_track_count,
        "clip_count": state.clips.len(),
        "duration_sec": state.duration_sec,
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

/// One mirrored clip as a JSON object (`index` / `label` / `startSec` /
/// `durationSec` / `trackIndex`), shared by `list_clips` and `get_clip`.
/// `trackIndex` is `null` when the clip's track row is unknown.
pub fn clip_value(clip: &McpClipInfo) -> Value {
    json!({
        "index": clip.index,
        "label": clip.label,
        "startSec": clip.start_sec,
        "durationSec": clip.duration_sec,
        "trackIndex": clip.track_index,
    })
}

/// `list_clips` snapshot object: `count` plus every mirrored clip in
/// [`NativeMcpState::clips`] order (each `index` is its zero-based
/// position in that list). Empty mirror (the pre-app-wiring state)
/// lists as `count: 0` with no clips — reported honestly rather than
/// synthesizing clips the app has not mirrored.
pub fn clips_snapshot(state: &NativeMcpState) -> Value {
    json!({
        "count": state.clips.len(),
        "clips": state.clips.iter().map(clip_value).collect::<Vec<_>>(),
    })
}

/// `get_clip` snapshot object for the clip at zero-based `index` in
/// the mirror, or `None` when no clip carries that index (the caller
/// turns that into the unknown-index invalid-params error).
pub fn clip_snapshot(state: &NativeMcpState, index: usize) -> Option<Value> {
    state.clips.get(index).map(clip_value)
}

/// `get_project_info` snapshot object: the open project's name (`null`
/// when no project is open, mirroring `get_app_state`'s `projectName`)
/// and the current route, from the mirrored
/// [`NativeMcpState::project_name`] / [`NativeMcpState::route`] fields.
pub fn project_info_snapshot(state: &NativeMcpState) -> Value {
    json!({
        "projectName": state.project_name,
        "route": state.route,
    })
}

/// `resources/list` result array (2025-11-25): the sole static resource
/// this host serves, [`PROJECT_INFO_RESOURCE_URI`]. Its contents are the
/// [`project_info_snapshot`] object (the same `projectName`/`route`
/// fields as the `get_project_info` tool), served by `resources/read`.
pub fn resources_list_value() -> Value {
    Value::Array(vec![json!({
        "uri": PROJECT_INFO_RESOURCE_URI,
        "name": "Project info",
        "description": "Current project info from the native editor snapshot: projectName (null when no project is open) and route. Read-only.",
        "mimeType": PROJECT_INFO_RESOURCE_MIME_TYPE,
    })])
}

/// `prompts/list` result array (2025-11-25): the sole static prompt this
/// host serves, [`SUMMARIZE_PROJECT_PROMPT_NAME`]. It takes no arguments;
/// `prompts/get` embeds the [`project_info_snapshot`] object (the same
/// `projectName`/`route` fields as the `get_project_info` tool and the
/// project-info resource) as compact JSON in its user message.
pub fn prompts_list_value() -> Value {
    Value::Array(vec![json!({
        "name": SUMMARIZE_PROJECT_PROMPT_NAME,
        "description": SUMMARIZE_PROJECT_PROMPT_DESCRIPTION,
        "arguments": [],
    })])
}

/// `get_playback_state` snapshot object: playhead/duration plus derived
/// playback fields from the mirrored
/// [`NativeMcpState::playhead_sec`] / [`NativeMcpState::duration_sec`]
/// pair. `positionRatio` is `playheadSec / durationSec`, guarded to
/// `0.0` when the duration is `0` (or otherwise not a positive finite
/// number, i.e. unknown). `remainingSec` is `durationSec - playheadSec`
/// clamped at `0.0` (`0.0` when the duration is unknown), and `atEnd`
/// is true only when a known duration has been reached.
pub fn playback_state_snapshot(state: &NativeMcpState) -> Value {
    let has_duration = state.duration_sec.is_finite() && state.duration_sec > 0.0;
    let position_ratio = if has_duration {
        state.playhead_sec / state.duration_sec
    } else {
        0.0
    };
    let remaining_sec = if has_duration {
        (state.duration_sec - state.playhead_sec).max(0.0)
    } else {
        0.0
    };
    let at_end = has_duration && state.playhead_sec >= state.duration_sec;
    json!({
        "playheadSec": state.playhead_sec,
        "durationSec": state.duration_sec,
        "positionRatio": position_ratio,
        "atEnd": at_end,
        "remainingSec": remaining_sec,
    })
}

/// `list_pending_actions` snapshot object: a peek at the FIFO queue in
/// the state snapshot (`count` plus each action as
/// `{kind: "seek", positionSec}`, `{kind: "selectClip", label}`,
/// `{kind: "deleteClip", index}`,
/// `{kind: "trimClip", index, newStart, newDuration}` (nulls when
/// omitted) or `{kind: "splitClip", index, atSec}`, in
/// queue order). This never drains: it only reads the snapshot clone's
/// copy of the deque, leaving the live queue intact for the app-side
/// drain ([`NativeMcpState::take_pending_actions`] in `update_mcp`,
/// the sole consumption point).
pub fn pending_actions_snapshot(state: &NativeMcpState) -> Value {
    let actions: Vec<Value> = state
        .pending
        .iter()
        .map(|action| match action {
            PendingAction::Seek { position_sec } => {
                json!({"kind": "seek", "positionSec": position_sec})
            }
            PendingAction::SelectClip { label } => {
                json!({"kind": "selectClip", "label": label})
            }
            PendingAction::DeleteClip { index } => {
                json!({"kind": "deleteClip", "index": index})
            }
            PendingAction::TrimClip {
                index,
                new_start,
                new_duration,
            } => {
                json!({
                    "kind": "trimClip",
                    "index": index,
                    "newStart": new_start,
                    "newDuration": new_duration,
                })
            }
            PendingAction::SplitClip { index, at_sec } => {
                json!({"kind": "splitClip", "index": index, "atSec": at_sec})
            }
        })
        .collect();
    json!({
        "count": state.pending_action_count(),
        "actions": actions,
    })
}

/// `list_transitions` catalog object: every native transition kind
/// from the static `crate::transitions::TRANSITION_KIND_INFOS` table
/// (wire `type`, `label`, `description`, per-kind duration range and
/// the segmented `params` that kind supports, keyed by param name
/// with their allowed wire values), plus the global duration range
/// (`crate::transitions::MIN_DURATION_SEC`..=`MAX_DURATION_SEC`,
/// default `DEFAULT_DURATION_SEC`). Pure: reads no state, so it
/// answers identically with or without an open project. There is no
/// project/library preset or default-transition concept in this
/// table — none is invented.
pub fn transitions_snapshot() -> Value {
    let types: Vec<Value> = crate::transitions::TRANSITION_KIND_INFOS
        .iter()
        .map(|info| {
            let support = crate::transitions::param_support(info.kind);
            let mut params = serde_json::Map::new();
            for key in crate::transitions::TRANSITION_PARAM_KEYS {
                if let Some(values) = support.values_for(key) {
                    params.insert(key.to_string(), json!(values));
                }
            }
            json!({
                "type": info.kind.as_str(),
                "label": info.display_name,
                "description": info.description,
                "defaultDurationSec": info.default_duration_sec,
                "minDurationSec": info.min_duration_sec,
                "maxDurationSec": info.max_duration_sec,
                "params": Value::Object(params),
            })
        })
        .collect();
    json!({
        "count": types.len(),
        "types": types,
        "durationSec": {
            "min": crate::transitions::MIN_DURATION_SEC,
            "max": crate::transitions::MAX_DURATION_SEC,
            "default": crate::transitions::DEFAULT_DURATION_SEC,
        },
    })
}

/// `get_export_options` catalog object: the native export formats
/// (`mp4` / `mkv`, from `crate::export::ExportFormat`), the one-click
/// presets (`crate::export::export_presets`, each resolved through
/// `ExportPreset::settings` so width/height/frameRate/bitrates are
/// the values an export would actually use), the resolution presets
/// (`crate::export::EXPORT_RESOLUTION_PRESETS`) and the
/// `ExportSettings::default()` values. Pure: reads no state.
pub fn export_options_snapshot() -> Value {
    let presets: Vec<Value> = crate::export::export_presets()
        .iter()
        .map(|preset| {
            let settings = preset.settings(String::new());
            json!({
                "label": preset.label(),
                "width": settings.width,
                "height": settings.height,
                "frameRate": settings.fps,
                "videoBitrateKbps": settings.video_bitrate_kbps,
                "audioBitrateKbps": settings.audio_bitrate_kbps,
                "format": settings.format.as_str(),
            })
        })
        .collect();
    let preset_count = presets.len();
    let resolution_presets: Vec<Value> = crate::export::EXPORT_RESOLUTION_PRESETS
        .iter()
        .map(|preset| {
            json!({
                "name": preset.name,
                "width": preset.width,
                "height": preset.height,
            })
        })
        .collect();
    let defaults = crate::export::ExportSettings::default();
    json!({
        "presetCount": preset_count,
        "presets": presets,
        "resolutionPresets": resolution_presets,
        "formats": [
            crate::export::ExportFormat::Mp4.as_str(),
            crate::export::ExportFormat::Mkv.as_str(),
        ],
        "defaults": {
            "width": defaults.width,
            "height": defaults.height,
            "frameRate": defaults.fps,
            "videoBitrateKbps": defaults.video_bitrate_kbps,
            "audioBitrateKbps": defaults.audio_bitrate_kbps,
            "format": defaults.format.as_str(),
        },
    })
}

/// `get_capabilities` catalog object: the valid enums and ranges a
/// client needs before calling the other tools — this snapshot's
/// registered tools split into `readOnlyTools` / `mutatingTools`
/// (see [`MUTATING_MCP_TOOLS`]), the transition wire types and
/// global duration range, the video-effect adjustment parameter
/// ranges (`brightness` / `contrast` / `saturation` in
/// `crate::effects::MIN_ADJUSTMENT`..=`MAX_ADJUSTMENT`, `blurPx` in
/// `MIN_BLUR_PX`..=`MAX_BLUR_PX`, all neutral at `0`) with the
/// built-in effect-preset names, and the full
/// [`export_options_snapshot`]. Pure apart from the tool-name lists,
/// which mirror the snapshot registry exactly; no project, media or
/// user-preset state is read (the `limitations` field says so).
pub fn capabilities_snapshot(state: &NativeMcpState) -> Value {
    let tools: Vec<&str> = state.tools.iter().map(|tool| tool.name.as_str()).collect();
    let read_only_tools: Vec<&str> = state
        .tools
        .iter()
        .filter(|tool| !is_mutating_mcp_tool(&tool.name))
        .map(|tool| tool.name.as_str())
        .collect();
    json!({
        "tools": tools,
        "toolCount": state.tools.len(),
        "readOnlyTools": read_only_tools,
        "mutatingTools": MUTATING_MCP_TOOLS,
        "transitions": crate::transitions::TRANSITION_KIND_INFOS
            .iter()
            .map(|info| info.kind.as_str())
            .collect::<Vec<_>>(),
        "transitionDurationSec": {
            "min": crate::transitions::MIN_DURATION_SEC,
            "max": crate::transitions::MAX_DURATION_SEC,
            "default": crate::transitions::DEFAULT_DURATION_SEC,
        },
        "videoEffects": {
            "params": {
                "brightness": {"min": crate::effects::MIN_ADJUSTMENT, "max": crate::effects::MAX_ADJUSTMENT, "default": 0.0},
                "contrast": {"min": crate::effects::MIN_ADJUSTMENT, "max": crate::effects::MAX_ADJUSTMENT, "default": 0.0},
                "saturation": {"min": crate::effects::MIN_ADJUSTMENT, "max": crate::effects::MAX_ADJUSTMENT, "default": 0.0},
                "blurPx": {"min": crate::effects::MIN_BLUR_PX, "max": crate::effects::MAX_BLUR_PX, "default": 0.0},
            },
            "presetNames": crate::effects::EFFECT_PRESETS
                .iter()
                .map(|preset| preset.name)
                .collect::<Vec<_>>(),
            "presetCount": crate::effects::EFFECT_PRESETS.len(),
        },
        "exportOptions": export_options_snapshot(),
        "limitations": "Native-host catalogs are the static built-in tables (transitions, export presets/resolutions, effect adjustment ranges and built-in effect presets). Project/library transition presets, user effect presets and per-clip effect instances are not served: this host has no snapshot mirror for them yet. The only mutating tools are seek, select_clip, delete_clip, trim_clip and split_clip (queued for the app to apply).",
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
/// `seek` inputSchema declares required numeric `time_sec`; the
/// long-standing canonical key `positionSec` and a few other obvious
/// aliases are also accepted so existing clients keep working.
/// Non-numeric or non-finite values are ignored (and yield `None` if
/// nothing parses).
fn seek_requested_sec(arguments: &Value) -> Option<f64> {
    [
        "positionSec",
        "seekSec",
        "targetSec",
        "timeSec",
        "time_sec",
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

/// Zero-based clip `index` from `get_clip` arguments: a non-negative
/// JSON integer that fits `usize`. Missing, negative, fractional or
/// non-numeric values yield `None` (the protocol layer reports those
/// as `-32602` invalid params; see the `tools/call` arm).
fn clip_index_arg(arguments: &Value) -> Option<usize> {
    let raw = arguments.get("index").and_then(Value::as_u64)?;
    usize::try_from(raw).ok()
}

/// Optional numeric `tools/call` argument: `Ok(None)` when the key is
/// absent, `Ok(Some(value))` for a finite JSON number, and `Err(())`
/// when the key is present but non-numeric or non-finite (callers turn
/// that into the tool's `INVALID_ARGUMENT` error, rather than silently
/// treating a present-but-bad value as omitted).
fn optional_numeric_arg(arguments: &Value, key: &str) -> Result<Option<f64>, ()> {
    match arguments.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_f64()
            .filter(|value| value.is_finite())
            .map(Some)
            .ok_or(()),
    }
}

/// Minimum-duration floor for a `trim_clip` of `clip`, mirroring
/// `timeline.rs`'s `trim_min_duration_sec` (`MIN_CLIP_DURATION_SEC`,
/// 0.1s, or the clip's own duration when already shorter — a trim
/// never shrinks a sub-minimum clip further). This host is standalone
/// (no `timeline` import), so the 0.1s floor is mirrored literally.
fn trim_min_duration_sec_for_clip(clip: &McpClipInfo) -> f64 {
    if clip.duration_sec.is_finite() && clip.duration_sec > 0.0 {
        0.1f64.min(clip.duration_sec)
    } else {
        0.1
    }
}

/// Sanitized `[start, end]` span of a mirrored clip (non-finite or
/// negative parts count as `0.0`, as in the seek clamp's inputs).
fn sanitized_clip_span(clip: &McpClipInfo) -> (f64, f64) {
    let start_sec = if clip.start_sec.is_finite() && clip.start_sec > 0.0 {
        clip.start_sec
    } else {
        0.0
    };
    let duration_sec = if clip.duration_sec.is_finite() && clip.duration_sec > 0.0 {
        clip.duration_sec
    } else {
        0.0
    };
    (start_sec, start_sec + duration_sec)
}

/// Clamp a `trim_clip` request for `clip`: `None` when both values are
/// omitted or either present value is non-finite; otherwise
/// `new_start` clamped to `>= 0.0` and `new_duration` clamped to at
/// least [`trim_min_duration_sec_for_clip`]. The app drain re-clamps
/// against live neighbours (e.g. the previous same-track clip for a
/// start-only trim) via the existing timeline trim ops.
fn clamped_trim_values(
    clip: &McpClipInfo,
    new_start: Option<f64>,
    new_duration: Option<f64>,
) -> Option<(Option<f64>, Option<f64>)> {
    if new_start.is_none() && new_duration.is_none() {
        return None;
    }
    if new_start.is_some_and(|value| !value.is_finite())
        || new_duration.is_some_and(|value| !value.is_finite())
    {
        return None;
    }
    Some((
        new_start.map(|value| value.max(0.0)),
        new_duration.map(|value| value.max(trim_min_duration_sec_for_clip(clip))),
    ))
}

/// Clamp a `split_clip` time for `clip` into its sanitized snapshot
/// span `[start, end]`; `None` for non-finite input. (A time clamped
/// onto an edge queues honestly and is then rejected strictly-inside
/// by the app's split op at drain.)
fn clamped_split_at_sec(clip: &McpClipInfo, at_sec: f64) -> Option<f64> {
    if !at_sec.is_finite() {
        return None;
    }
    let (start_sec, end_sec) = sanitized_clip_span(clip);
    Some(at_sec.clamp(start_sec, end_sec))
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

/// Pre-dispatch path guard (T2239): if `arguments` carries a
/// string value under any [`PATH_ARGUMENT_KEYS`] key, resolve it
/// through `state`'s [`NativeMcpState::guard_path`]; on denial
/// return the `PATH_NOT_ALLOWED` tool error `call_tool` must
/// return before any branch enqueues or executes anything. `None`
/// (no path-shaped argument, or every supplied one allowed) lets
/// dispatch proceed. Non-string values under those keys are left
/// to branch validation — no current branch reads them, and a
/// future path-taking branch must validate its argument's type
/// and use the normalized guarded path, not the raw string.
fn path_argument_denial(state: &NativeMcpState, arguments: &Value) -> Option<Value> {
    for key in PATH_ARGUMENT_KEYS {
        let Some(raw) = arguments.get(*key).and_then(Value::as_str) else {
            continue;
        };
        if let Err(error) = state.guard_path(Path::new(raw)) {
            return Some(make_tool_error(
                "PATH_NOT_ALLOWED",
                &format!("path argument `{key}` denied by the MCP path guard: {error}"),
                "Pass a path inside one of the configured MCP allowed roots (settings `mcp_allowed_roots`); with no roots configured every path is denied. Path-less tool calls are unaffected.",
            ));
        }
    }
    None
}

/// Pre-dispatch local gates for `tools/call`, shared by `call_tool`
/// and by the stdio-proxy pre-forward check in `handle_rpc_message`
/// (POLICY, T2941 item 4 — see [`McpTransportMode`]): the confirmation
/// gate first (under [`McpConfirmationPolicy::ConfirmMutations`] a
/// mutating tool is a `CONFIRMATION_REQUIRED` tool error, queued
/// nothing — confirmation is flipped out-of-band to `AllowAll`, there
/// is no per-call flag), then the path guard (any supplied
/// [`PATH_ARGUMENT_KEYS`] argument outside the allowed roots is a
/// `PATH_NOT_ALLOWED` tool error). Read-only tools are never
/// confirmation-gated under either policy.
fn pre_dispatch_tool_denial(
    state: &NativeMcpState,
    name: &str,
    arguments: &Value,
) -> Option<Value> {
    if mcp_tool_requires_confirmation(state.confirmation_policy, name) {
        return Some(make_tool_error(
            "CONFIRMATION_REQUIRED",
            &format!(
                "confirmation required: tool `{}` is mutating and the MCP confirmation policy is ConfirmMutations",
                name.trim()
            ),
            "Mutating MCP tools are blocked until confirmation is supplied out-of-band by flipping the confirmation policy to AllowAll (app/settings follow-up); read-only tools are unaffected.",
        ));
    }
    path_argument_denial(state, arguments)
}

/// In-process `tools/call` dispatch over the state snapshot. The read
/// tools (`get_app_state`, `get_timeline_state`, `get_timeline_summary`,
/// `get_selected_clip`, `get_project_info`, `get_playback_state`,
/// `list_pending_actions`, `list_clips`, `get_clip`) report snapshot
/// fields only; the catalog tools (`get_capabilities`,
/// `list_transitions`, `get_export_options`) report the static
/// built-in tables (see [`capabilities_snapshot`] /
/// [`transitions_snapshot`] / [`export_options_snapshot`]) and read
/// no snapshot fields beyond the registry names;
/// `list_pending_actions` peeks at the snapshot's pending copy and
/// never drains it (draining remains the app-side consumption point).
/// `get_mcp_endpoint_status` is likewise read-only and enqueues
/// nothing, but its inputs are not snapshot fields: it re-reads the
/// endpoint file at call time (see [`discover_mcp_endpoint`]) and
/// reports the outcome redacted via
/// [`local_mcp_endpoint_status_value`] in Local mode (token presence
/// only; plus `endpointFileState`, `hostRunning`/`hostPort` and
/// `endpointDescribesThisHost` so a stale-but-valid file from a dead
/// previous run is not mistaken for this host; `proxyingEnabled`
/// false here, true via `proxy_endpoint_status_value` in
/// guard-checked `StdioProxy` mode — the status tool is never
/// forwarded).
/// `seek` validates and clamps its `time_sec` argument (`positionSec`
/// alias accepted) and `select_clip` validates its non-empty trimmed
/// `label` argument; both, when `pending_sink` is wired (the
/// production path), queue a `PendingAction` into the live state —
/// still `applied: false` (nothing has moved/been selected yet; the
/// app applies it on drain, see the module docs) but `queued: true`.
/// Snapshot-only dispatch (`pending_sink: None`) queues nothing and
/// reports `queued: false`. `delete_clip` / `trim_clip` / `split_clip`
/// likewise validate their `index` against the snapshot clip mirror
/// (missing/invalid or out-of-range indexes are `INVALID_ARGUMENT`
/// tool errors and queue nothing), clamp their numeric arguments,
/// and queue on the sink path. Before any mutating branch,
/// [`mcp_tool_requires_confirmation`] gates every tool in
/// [`MUTATING_MCP_TOOLS`] under
/// [`McpConfirmationPolicy::ConfirmMutations`]: such calls return a
/// `CONFIRMATION_REQUIRED` tool error ("confirmation required") and
/// queue nothing (confirmation is supplied out-of-band by flipping
/// the policy to `AllowAll`; there is no per-call flag). `get_clip`
/// index failures never reach
/// this function over RPC (the `tools/call` arm in
/// [`handle_rpc_message`] answers them `-32602` invalid params first);
/// the arm's tool-error fallback below covers direct dispatch.
/// After the confirmation gate, the path guard runs pre-dispatch:
/// any supplied path-shaped argument (see
/// [`PATH_ARGUMENT_KEYS`]) must pass
/// [`NativeMcpState::guard_path`] or the call returns a
/// `PATH_NOT_ALLOWED` tool error and queues nothing. No current
/// tool consumes a filesystem-path argument (checked: `seek`
/// numeric `time_sec`, `select_clip` `label`, the clip tools
/// `index` plus numeric times, the read-only reporters no
/// arguments), so path-less calls are unaffected; a future
/// path-taking tool must additionally use only the normalized
/// path `guard_path` returns before touching the filesystem.
/// Other
/// registered names are `UNSUPPORTED`, unregistered names `NOT_FOUND`
/// — both as MCP tool results (`isError`), never JSON-RPC protocol
/// errors, matching the desktop bridge convention.
///
/// Transport (slice 1): after the shared pre-dispatch gates
/// ([`pre_dispatch_tool_denial`] — so the local confirmation/path
/// policy applies pre-forward exactly as it applies locally), a
/// guard-checked `StdioProxy` transport (other than for
/// `get_mcp_endpoint_status`, which always answers locally about
/// this host's transport) forwards a synthesized `tools/call` to
/// the GUI endpoint: its tool result is returned verbatim, a
/// persistent connect/401 failure falls back to the local branch
/// below with `proxyFallback` noted in `structuredContent`, and any
/// other failure is a `PROXY_ERROR` tool error with nothing
/// fabricated as queued/applied. (Over RPC, `handle_rpc_message`
/// forwards the original message itself instead of synthesizing
/// one; this direct-`call_tool` path covers non-RPC callers.)
fn call_tool(
    state: &NativeMcpState,
    name: &str,
    arguments: &Value,
    pending_sink: Option<&Mutex<NativeMcpState>>,
    transport: &McpTransportMode,
) -> Value {
    // Local gates first — confirmation, then path guard (see
    // `pre_dispatch_tool_denial`). In StdioProxy mode these same
    // gates have already run pre-forward in `handle_rpc_message`;
    // running them here too is what makes a direct `call_tool`
    // proxy caller get identical policy. The GUI host gates again.
    if let Some(denial) = pre_dispatch_tool_denial(state, name, arguments) {
        return denial;
    }
    if name != "get_mcp_endpoint_status" {
        if let Some((endpoint, endpoint_path)) = transport.proxy_target(state) {
            let synthesized = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {"name": name, "arguments": arguments.clone()},
            });
            match attempt_proxy_forward(&synthesized, endpoint, endpoint_path, state) {
                ProxyAttempt::Forwarded(reply) => {
                    if let Some(result) = reply.get("result") {
                        return result.clone();
                    }
                    if let Some(error) = reply.get("error") {
                        let message = error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown GUI error");
                        return make_tool_error(
                            "PROXY_ERROR",
                            &format!(
                                "GUI endpoint returned a JSON-RPC error for tool `{}`: {message}",
                                name.trim()
                            ),
                            "The GUI host's JSON-RPC error is relayed as this tool error; nothing was queued or applied by this host.",
                        );
                    }
                    return make_tool_error(
                        "PROXY_ERROR",
                        &format!(
                            "proxy to GUI MCP endpoint failed: malformed reply for tool `{}` (not a JSON-RPC result/error object)",
                            name.trim()
                        ),
                        "Nothing was queued or applied by this host. Check the GUI MCP host is running and retry.",
                    );
                }
                ProxyAttempt::Fallback(detail) => {
                    // `call_tool_local` ignores the transport except
                    // for the (excluded above) status tool, so this
                    // cannot re-forward/loops.
                    let mut local =
                        call_tool_local(state, name, arguments, pending_sink, transport);
                    insert_proxy_fallback_fields(&mut local, &detail);
                    return local;
                }
                ProxyAttempt::ProtocolError(detail) => {
                    return make_tool_error(
                        "PROXY_ERROR",
                        &format!("proxy to GUI MCP endpoint failed: {detail}"),
                        "Nothing was queued or applied by this host. Check the GUI MCP host is running and retry.",
                    );
                }
            }
        }
    }
    call_tool_local(state, name, arguments, pending_sink, transport)
}

/// Local (non-forwarding) `tools/call` branches: the former `call_tool`
/// body. Gates already ran in [`call_tool`]; `transport` is consulted
/// only by `get_mcp_endpoint_status` (to report this host's mode).
fn call_tool_local(
    state: &NativeMcpState,
    name: &str,
    arguments: &Value,
    pending_sink: Option<&Mutex<NativeMcpState>>,
    transport: &McpTransportMode,
) -> Value {
    match name {
        "get_app_state" => make_tool_ok(app_state_snapshot(state)),
        "get_timeline_state" => make_tool_ok(timeline_state_snapshot(state)),
        "get_timeline_summary" => make_tool_ok(timeline_summary_snapshot(state)),
        "get_selected_clip" => make_tool_ok(selected_clip_snapshot(state)),
        "get_project_info" => make_tool_ok(project_info_snapshot(state)),
        "get_playback_state" => make_tool_ok(playback_state_snapshot(state)),
        // Peek only: reads the snapshot clone's pending copy (the
        // production handler snapshots per request, so it already
        // includes queued actions); never takes/drains the live queue.
        "list_pending_actions" => make_tool_ok(pending_actions_snapshot(state)),
        "get_capabilities" => make_tool_ok(capabilities_snapshot(state)),
        "list_transitions" => make_tool_ok(transitions_snapshot()),
        "get_export_options" => make_tool_ok(export_options_snapshot()),
        // Never forwarded: report THIS host's transport. In
        // guard-checked StdioProxy mode that is the proxy endpoint
        // captured at stdio startup (rediscovery detail notwithstanding);
        // otherwise re-read the endpoint file live and report Local.
        // Either way redacted; nothing is queued.
        "get_mcp_endpoint_status" => match transport.proxy_target(state) {
            Some((endpoint, endpoint_path)) => {
                make_tool_ok(proxy_endpoint_status_value(endpoint, endpoint_path))
            }
            None => {
                // Prefer the path `start_native_mcp` recorded in the
                // state (exactly the file the writer published, as
                // in `rotate_mcp_token` / `mcp_server_status`); fall
                // back to the env-derived path for a hand-built state
                // that never started. The with-state discovery keeps
                // missing/malformed distinct, and the local value
                // reports this host's own running/port alongside, so
                // a stale file from a dead previous run is visible
                // as a mismatch rather than as this host's endpoint.
                let endpoint_path = state
                    .endpoint_path
                    .clone()
                    .unwrap_or_else(endpoint_file_path);
                let (discovered, file_state) =
                    discover_mcp_endpoint_at_with_state(&endpoint_path);
                make_tool_ok(local_mcp_endpoint_status_value(
                    state,
                    discovered.as_ref(),
                    file_state,
                    &endpoint_path,
                ))
            }
        },
        "list_clips" => make_tool_ok(clips_snapshot(state)),
        "get_clip" => match clip_index_arg(arguments)
            .and_then(|index| clip_snapshot(state, index).map(|clip| (index, clip)))
        {
            Some((_index, clip)) => make_tool_ok(clip),
            None => match clip_index_arg(arguments) {
                Some(index) => make_tool_error(
                    "INVALID_ARGUMENT",
                    &format!("Invalid params: unknown clip index: {index}"),
                    "Call list_clips to see the mirrored clips and their indexes, then retry.",
                ),
                None => make_tool_error(
                    "INVALID_ARGUMENT",
                    "Tool `get_clip` requires a non-negative integer index argument",
                    "Pass {\"index\": <zero-based clip index>}; see list_clips for the mirrored clips.",
                ),
            },
        },
        "delete_clip" => match clip_index_arg(arguments) {
            None => make_tool_error(
                "INVALID_ARGUMENT",
                "Tool `delete_clip` requires a non-negative integer index argument",
                "Pass {\"index\": <zero-based clip index>}; see list_clips for the mirrored clips.",
            ),
            Some(index) => match state.clips.get(index) {
                None => make_tool_error(
                    "INVALID_ARGUMENT",
                    &format!("Invalid params: unknown clip index: {index}"),
                    "Call list_clips to see the mirrored clips and their indexes, then retry.",
                ),
                Some(clip) => {
                    let label = clip.label.clone();
                    // Mirror the `select_clip` arm: queue into the live
                    // state on the production sink path, report honestly
                    // `queued: false` without one; `applied` stays false
                    // until the app drains the queue and deletes the
                    // mirror clip at this index. The index was validated
                    // against the snapshot above, so an out-of-range
                    // index queues nothing (tool error, never enqueued).
                    let (queued, pending_actions) = match pending_sink {
                        Some(sink) => {
                            let mut guard = lock(sink);
                            let queued = guard.queue_delete_clip(index);
                            (queued, guard.pending_action_count())
                        }
                        None => (false, state.pending_action_count()),
                    };
                    make_tool_ok(json!({
                        "index": index,
                        "label": label,
                        "applied": false,
                        "queued": queued,
                        "pendingActions": pending_actions,
                    }))
                }
            },
        },
        "trim_clip" => match clip_index_arg(arguments) {
            None => make_tool_error(
                "INVALID_ARGUMENT",
                "Tool `trim_clip` requires a non-negative integer index argument",
                "Pass {\"index\": <zero-based clip index>, \"start_sec\": <seconds>, \"duration_sec\": <seconds>}; at least one of start_sec/duration_sec is required. See list_clips for the mirrored clips.",
            ),
            Some(index) => match state.clips.get(index) {
                None => make_tool_error(
                    "INVALID_ARGUMENT",
                    &format!("Invalid params: unknown clip index: {index}"),
                    "Call list_clips to see the mirrored clips and their indexes, then retry.",
                ),
                Some(clip) => {
                    let label = clip.label.clone();
                    match (
                        optional_numeric_arg(arguments, "start_sec"),
                        optional_numeric_arg(arguments, "duration_sec"),
                    ) {
                        (Ok(new_start), Ok(new_duration))
                            if !(new_start.is_none() && new_duration.is_none()) =>
                        {
                            // `new_start`/`new_duration` reported are the
                            // clamped values actually queued on the sink
                            // path (clamped against the live clip), else
                            // the snapshot-clamped values; `applied`
                            // stays false until the app drains the queue
                            // and trims. The app drain re-clamps against
                            // live neighbours via the timeline trim ops.
                            let snapshot_clamped =
                                clamped_trim_values(clip, new_start, new_duration);
                            let (queued, clamped_start, clamped_duration, pending_actions) =
                                match pending_sink {
                                    Some(sink) => {
                                        let mut guard = lock(sink);
                                        match guard.queue_trim_clip(
                                            index,
                                            new_start,
                                            new_duration,
                                        ) {
                                            Some((start, duration)) => (
                                                true,
                                                start,
                                                duration,
                                                guard.pending_action_count(),
                                            ),
                                            None => {
                                                let (start, duration) = snapshot_clamped
                                                    .unwrap_or((new_start, new_duration));
                                                (
                                                    false,
                                                    start,
                                                    duration,
                                                    guard.pending_action_count(),
                                                )
                                            }
                                        }
                                    }
                                    None => {
                                        let (start, duration) =
                                            snapshot_clamped.unwrap_or((new_start, new_duration));
                                        (false, start, duration, state.pending_action_count())
                                    }
                                };
                            make_tool_ok(json!({
                                "index": index,
                                "label": label,
                                "newStart": clamped_start,
                                "newDuration": clamped_duration,
                                "applied": false,
                                "queued": queued,
                                "pendingActions": pending_actions,
                            }))
                        }
                        (Ok(_), Ok(_)) => make_tool_error(
                            "INVALID_ARGUMENT",
                            "Tool `trim_clip` requires at least one of the numeric start_sec / duration_sec arguments (seconds)",
                            "Pass {\"index\": <zero-based clip index>, \"start_sec\": <seconds>} and/or {\"duration_sec\": <seconds>}; see list_clips/get_clip for the mirrored clip's current start/duration.",
                        ),
                        _ => make_tool_error(
                            "INVALID_ARGUMENT",
                            "Tool `trim_clip` requires numeric start_sec/duration_sec arguments (seconds)",
                            "Pass a finite number for start_sec and/or duration_sec (start_sec is an absolute timeline start); see list_clips/get_clip for the mirrored clip's current start/duration.",
                        ),
                    }
                }
            },
        },
        "split_clip" => match clip_index_arg(arguments) {
            None => make_tool_error(
                "INVALID_ARGUMENT",
                "Tool `split_clip` requires a non-negative integer index argument",
                "Pass {\"index\": <zero-based clip index>, \"at_sec\": <seconds>}; see list_clips for the mirrored clips.",
            ),
            Some(index) => match state.clips.get(index) {
                None => make_tool_error(
                    "INVALID_ARGUMENT",
                    &format!("Invalid params: unknown clip index: {index}"),
                    "Call list_clips to see the mirrored clips and their indexes, then retry.",
                ),
                Some(clip) => {
                    let label = clip.label.clone();
                    match arguments
                        .get("at_sec")
                        .and_then(Value::as_f64)
                        .filter(|value| value.is_finite())
                    {
                        Some(requested_sec) => {
                            // `atSec` reported is the clamped value
                            // actually queued on the sink path (clamped
                            // against the live clip span), else the
                            // snapshot-clamped value; `applied` stays
                            // false until the app drains the queue and
                            // splits (which re-validates strictly-inside).
                            let snapshot_at_sec = clamped_split_at_sec(clip, requested_sec);
                            let (queued, at_sec, pending_actions) = match pending_sink {
                                Some(sink) => {
                                    let mut guard = lock(sink);
                                    match guard.queue_split_clip(index, requested_sec) {
                                        Some(clamped) => {
                                            (true, clamped, guard.pending_action_count())
                                        }
                                        None => (
                                            false,
                                            snapshot_at_sec.unwrap_or(requested_sec),
                                            guard.pending_action_count(),
                                        ),
                                    }
                                }
                                None => (
                                    false,
                                    snapshot_at_sec.unwrap_or(requested_sec),
                                    state.pending_action_count(),
                                ),
                            };
                            make_tool_ok(json!({
                                "index": index,
                                "label": label,
                                "atSec": at_sec,
                                "applied": false,
                                "queued": queued,
                                "pendingActions": pending_actions,
                            }))
                        }
                        None => make_tool_error(
                            "INVALID_ARGUMENT",
                            "Tool `split_clip` requires a numeric at_sec argument (seconds)",
                            "Pass {\"index\": <zero-based clip index>, \"at_sec\": <absolute timeline seconds strictly inside the clip>}; see list_clips/get_clip for the mirrored clip's span.",
                        ),
                    }
                }
            },
        },
        "select_clip" => {
            let trimmed_label = arguments
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|label| !label.is_empty());
            match trimmed_label {
                Some(label) => {
                    // Mirror the `seek` arm: queue into the live state
                    // on the production sink path, report honestly
                    // `queued: false` without one; `applied` stays
                    // false until the app drains the queue and selects
                    // the first timeline clip with this label.
                    let (queued, pending_actions) = match pending_sink {
                        Some(sink) => {
                            let mut guard = lock(sink);
                            let queued = guard.queue_select_clip(label);
                            (queued, guard.pending_action_count())
                        }
                        None => (false, state.pending_action_count()),
                    };
                    make_tool_ok(json!({
                        "label": label,
                        "applied": false,
                        "queued": queued,
                        "pendingActions": pending_actions,
                    }))
                }
                None => make_tool_error(
                    "INVALID_ARGUMENT",
                    "Tool `select_clip` requires a non-empty string label argument",
                    "Pass {\"label\": \"<clip label>\"}; see list_clips for the mirrored clip labels.",
                ),
            }
        }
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
                "Tool `seek` requires a numeric time_sec argument (seconds)",
                "Pass {\"time_sec\": <seconds>} (positionSec also accepted) clamped to [0, durationSec]; see get_timeline_state for the current playhead/duration.",
            ),
        },
        _ if state.tools.iter().any(|tool| tool.name == name) => make_tool_error(
            "UNSUPPORTED",
            &format!("Tool `{name}` is registered but not implemented in the minimal native host yet"),
            "This minimal native MCP host implements get_app_state, get_timeline_state, get_timeline_summary, get_selected_clip, seek, get_project_info, get_playback_state, list_pending_actions, select_clip, list_clips, get_clip, delete_clip, trim_clip, split_clip, get_capabilities, list_transitions, get_export_options and get_mcp_endpoint_status only; the full tool registry arrives in later waves.",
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
            timeline_track_count: None,
            selected_clip_label: Some("Intro clip".to_string()),
            clips: vec![
                McpClipInfo {
                    label: "Intro clip".to_string(),
                    index: 0,
                    start_sec: 0.0,
                    duration_sec: 5.0,
                    track_index: None,
                },
                McpClipInfo {
                    label: "Outro clip".to_string(),
                    index: 1,
                    start_sec: 5.0,
                    duration_sec: 25.0,
                    track_index: None,
                },
            ],
            pending: VecDeque::new(),
            path_guard: McpPathGuard::default(),
            confirmation_policy: McpConfirmationPolicy::default(),
            token: String::new(),
            port: None,
            running: false,
            endpoint_path: None,
            shutdown: Arc::new(AtomicBool::new(false)),
            connections_served: Arc::new(AtomicU64::new(0)),
            client_tracker: Arc::new(Mutex::new(crate::mcp_clients::McpClientTracker::default())),
            tools: vec![
                // Annotations addition: the fixture's read-only getter
                // declares READ_ONLY, like `default_tools()`; the
                // unimplemented tool keeps `new`'s conservative defaults.
                NativeToolInfo::new_with_annotations(
                    "get_app_state",
                    "Report app state",
                    NativeToolAnnotations::READ_ONLY,
                ),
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

    /// Drive one real loopback connection through `handle_connection`:
    /// the handler runs on the accepted side in a spawned thread, the
    /// client sends `request` verbatim and stays OPEN (header-only
    /// requests therefore prove whether the server waits for a body),
    /// then reads until the server closes (`Connection: close`).
    fn exchange_one(request: &str, expected_token: &str) -> String {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test listener");
        let port = listener.local_addr().expect("listener port").port();
        // The expected bearer token now lives in the state (read
        // per request by `handle_connection`), so seed it there.
        let mut initial = sample_state();
        initial.token = expected_token.to_string();
        let state = Arc::new(Mutex::new(initial));
        let server = thread::spawn(move || {
            let (stream, _peer) = listener.accept().expect("accept test client");
            handle_connection(stream, state);
        });
        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect test client");
        // Bound the failure mode: if the server wrongly waits for a
        // body that never arrives, the test fails in ~5 s rather than
        // at the server's 10 s total read deadline.
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("client read timeout");
        client.write_all(request.as_bytes()).expect("send request");
        client.flush().expect("flush request");
        let mut response = Vec::new();
        client.read_to_end(&mut response).expect("read response");
        server.join().expect("server thread");
        String::from_utf8_lossy(&response).into_owned()
    }

    /// Send one authenticated `ping` POST to a listener already
    /// being served elsewhere (accept loop / manual handler thread)
    /// and return the raw response. Read timeout bounds failures
    /// (~5 s) as in `exchange_one`.
    fn loopback_ping(port: u16, token: &str) -> String {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string();
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            token,
            body.len(),
            body
        );
        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect test client");
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("client read timeout");
        client.write_all(request.as_bytes()).expect("send request");
        client.flush().expect("flush request");
        let mut response = Vec::new();
        client.read_to_end(&mut response).expect("read response");
        String::from_utf8_lossy(&response).into_owned()
    }

    #[test]
    fn bad_token_gets_401_without_reading_body() {
        // Headers only: declare a 1 MiB body but send none of it and
        // keep the socket open. Under the old ordering the server
        // tried to read the body first and never answered here; now
        // the 401 arrives with no body read at all.
        let response = exchange_one(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer wrong-token\r\nContent-Length: 1048576\r\n\r\n",
            &"a".repeat(64),
        );
        assert!(response.starts_with("HTTP/1.1 401"), "response: {response}");
        assert!(
            response.contains("{\"error\":\"Unauthorized\"}"),
            "response: {response}"
        );
    }

    #[test]
    fn bad_token_with_oversized_declared_body_gets_401_before_413() {
        // Auth precedes even the declared-size check: an unauthenticated
        // oversized request gets the same 401 as any other bad token,
        // without any body being read. (MAX_BODY_BYTES + 1 declared.)
        let response = exchange_one(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer wrong-token\r\nContent-Length: 4194305\r\n\r\n",
            &"a".repeat(64),
        );
        assert!(response.starts_with("HTTP/1.1 401"), "response: {response}");
        assert!(
            response.contains("{\"error\":\"Unauthorized\"}"),
            "response: {response}"
        );
    }

    #[test]
    fn valid_token_with_oversized_declared_body_gets_413_without_body() {
        // The 4 MiB cap is unchanged for authenticated requests and is
        // still enforced from the header alone, before any body read.
        let response = exchange_one(
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Length: 4194305\r\n\r\n",
                "a".repeat(64)
            ),
            &"a".repeat(64),
        );
        assert!(response.starts_with("HTTP/1.1 413"), "response: {response}");
        assert!(
            response.contains("{\"error\":\"Request body too large\"}"),
            "response: {response}"
        );
    }

    #[test]
    fn valid_token_full_request_still_dispatches_after_reorder() {
        // Regression for the split reader: body bytes buffered past
        // the header delimiter plus the phase-2 read reassemble the
        // payload and dispatch proceeds normally (ping → 200).
        let token = "a".repeat(64);
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string();
        let response = exchange_one(
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                token,
                body.len(),
                body
            ),
            &token,
        );
        assert!(response.starts_with("HTTP/1.1 200"), "response: {response}");
        assert!(response.contains("\"result\":{}"), "response: {response}");
    }

    #[test]
    fn connection_slots_try_acquire_and_guard_release_count_semantics() {
        // Pure count semantics (audit F4 remainder): `try_acquire_slot`
        // increments up to the cap and then fails non-blocking; dropping
        // a `SlotGuard` decrements (and notifies) exactly once.
        assert_eq!(MAX_MCP_CONNECTIONS, 16);
        let slots = Arc::new(ConnectionSlots::new());
        assert_eq!(*lock(&slots.current), 0);

        let mut guards: Vec<SlotGuard> = Vec::new();
        for expected in 1..=MAX_MCP_CONNECTIONS {
            assert!(try_acquire_slot(&slots), "acquire #{expected} must succeed");
            guards.push(SlotGuard {
                slots: Arc::clone(&slots),
            });
            assert_eq!(*lock(&slots.current), expected);
        }

        // At the cap: non-blocking failure, count unchanged.
        assert!(!try_acquire_slot(&slots));
        assert_eq!(*lock(&slots.current), MAX_MCP_CONNECTIONS);

        // Releasing one guard frees exactly one slot...
        drop(guards.pop().expect("held guard"));
        assert_eq!(*lock(&slots.current), MAX_MCP_CONNECTIONS - 1);
        assert!(try_acquire_slot(&slots));
        guards.push(SlotGuard {
            slots: Arc::clone(&slots),
        });
        assert_eq!(*lock(&slots.current), MAX_MCP_CONNECTIONS);
        assert!(!try_acquire_slot(&slots));

        // ...and releasing every guard drains the count back to zero,
        // after which acquisition succeeds again.
        drop(guards);
        assert_eq!(*lock(&slots.current), 0);
        assert!(try_acquire_slot(&slots));
        let guard = SlotGuard {
            slots: Arc::clone(&slots),
        };
        assert_eq!(*lock(&slots.current), 1);
        drop(guard);
        assert_eq!(*lock(&slots.current), 0);
    }

    #[test]
    fn over_limit_connection_gets_503_before_auth() {
        // Integration (T852 `exchange_one` pattern, driven through the
        // real accept-side admission `admit_connection`): hold every
        // slot, then connect. The excess connection must be answered
        // `503 {"error":"too many connections"}` and closed without
        // auth or body handling — the client sends no credentials and
        // no body at all, proving the 503 arrives ahead of both.
        let slots = Arc::new(ConnectionSlots::new());
        let mut held_guards: Vec<SlotGuard> = Vec::new();
        for _ in 0..MAX_MCP_CONNECTIONS {
            assert!(try_acquire_slot(&slots));
            held_guards.push(SlotGuard {
                slots: Arc::clone(&slots),
            });
        }
        assert!(!try_acquire_slot(&slots));
        assert_eq!(*lock(&slots.current), MAX_MCP_CONNECTIONS);

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test listener");
        let port = listener.local_addr().expect("listener port").port();
        let state = Arc::new(Mutex::new(sample_state()));
        let server_slots = Arc::clone(&slots);
        let server = thread::spawn(move || {
            let (stream, _peer) = listener.accept().expect("accept test client");
            admit_connection(stream, server_slots, state);
        });
        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect test client");
        // Bound the failure mode (as in `exchange_one`): ~5 s, not the
        // server's read deadline.
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("client read timeout");
        // Nothing sent: no Authorization header, no body. A 503 here
        // can only have come from the accept-time slot check.
        let mut response = Vec::new();
        client.read_to_end(&mut response).expect("read response");
        server.join().expect("server thread");
        let response = String::from_utf8_lossy(&response).into_owned();
        assert!(response.starts_with("HTTP/1.1 503"), "response: {response}");
        assert!(
            response.contains("Service Unavailable"),
            "response: {response}"
        );
        assert!(
            response.contains("{\"error\":\"too many connections\"}"),
            "response: {response}"
        );

        // The rejected connection never took a slot; releasing the held
        // guards frees every slot for the next connection.
        assert_eq!(*lock(&slots.current), MAX_MCP_CONNECTIONS);
        drop(held_guards);
        assert_eq!(*lock(&slots.current), 0);
        assert!(try_acquire_slot(&slots));
    }

    #[test]
    fn expired_deadline_closes_header_and_body_reads_without_blocking() {
        // Total-deadline enforcement: an already-expired deadline must
        // fail both read phases immediately even though the peer is
        // open and silent (no 10 s wait in the test).
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test listener");
        let addr = listener.local_addr().expect("listener addr");
        let _client = TcpStream::connect(addr).expect("connect test client");
        let (mut server_side, _peer) = listener.accept().expect("accept test client");
        let deadline = Instant::now();
        assert!(matches!(
            read_http_headers(&mut server_side, deadline),
            HeaderOutcome::Closed
        ));
        assert!(matches!(
            read_http_body(&mut server_side, Vec::new(), 16, deadline),
            BodyOutcome::Closed
        ));
    }

    #[test]
    fn bearer_parsing_and_constant_time_token_match() {
        let mut headers: HashMap<String, String> = HashMap::new();
        headers.insert("authorization".to_string(), "Bearer abc123".to_string());
        assert_eq!(bearer_token(&headers), Some("abc123"));
        assert!(token_matches(bearer_token(&headers), "abc123"));
        assert!(!token_matches(bearer_token(&headers), "abc124"));
        assert!(!token_matches(bearer_token(&headers), "abc1234"));
        assert!(!token_matches(None, "abc123"));
        // Empty expected token fails closed (unchanged behaviour).
        assert!(!token_matches(Some("abc123"), ""));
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
        assert_eq!(first["inputSchema"]["properties"], json!({}));
        assert_eq!(first["inputSchema"]["additionalProperties"], json!(true));
        // Annotations addition (additive only): name/description/
        // inputSchema above are byte-identical to before; the fixture's
        // read-only getter now also carries its annotations object.
        assert_eq!(
            first["annotations"],
            json!({
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false,
            })
        );

        let wire = listed.to_string();
        assert!(wire.contains("\"name\":\"get_app_state\""), "wire: {wire}");
        assert!(wire.contains("\"inputSchema\""), "wire: {wire}");
        assert!(wire.contains("\"readOnlyHint\":true"), "wire: {wire}");
    }

    #[test]
    fn default_tools_carry_mcp_annotations() {
        // Annotations addition: every default tool carries the four MCP
        // 2025-11-25 hints; the mutating tools (`seek`, `select_clip`,
        // `delete_clip`, `trim_clip`, `split_clip`) are the only
        // non-read-only ones, and `delete_clip` alone is destructive
        // and non-idempotent (its snapshot index shifts after a
        // deletion, so repeating it deletes a different clip).
        // Field spellings mirror `packages/agent/src/mcp-tools.ts`
        // (`McpToolAnnotations`); desktop-tauri `mcp.rs` has none to mirror.
        let tools = default_tools();
        assert_eq!(tools.len(), 18);

        // Struct level, looping over `default_tools()`: every read-only
        // tool has `readOnlyHint` true; the mutating tools do not.
        for tool in &tools {
            if MUTATING_MCP_TOOLS.contains(&tool.name.as_str()) {
                assert!(
                    !tool.annotations.read_only_hint,
                    "{} must not be read-only",
                    tool.name
                );
            } else {
                assert!(tool.annotations.read_only_hint, "{} must be read-only", tool.name);
            }
            if tool.name == "delete_clip" {
                assert!(
                    tool.annotations.destructive_hint,
                    "{} must be destructive",
                    tool.name
                );
                assert!(
                    !tool.annotations.idempotent_hint,
                    "{} must not be idempotent",
                    tool.name
                );
            } else {
                assert!(
                    !tool.annotations.destructive_hint,
                    "{} must not be destructive",
                    tool.name
                );
                assert!(
                    tool.annotations.idempotent_hint,
                    "{} must be idempotent",
                    tool.name
                );
            }
            assert!(
                !tool.annotations.open_world_hint,
                "{} must not be open-world",
                tool.name
            );
        }

        // Wire level (`tools/list` shape): exact annotations per tool,
        // with name/inputSchema unchanged (tool count unaffected).
        let listed = tools_list_value(&tools);
        let array = listed.as_array().expect("tools/list result is an array");
        assert_eq!(array.len(), 18);
        let read_only = json!({
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false,
        });
        let seek_annotations = json!({
            "readOnlyHint": false,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false,
        });
        let delete_annotations = json!({
            "readOnlyHint": false,
            "destructiveHint": true,
            "idempotentHint": false,
            "openWorldHint": false,
        });
        for (tool, listed_tool) in tools.iter().zip(array.iter()) {
            assert_eq!(listed_tool["name"], json!(tool.name));
            assert_eq!(listed_tool["description"], json!(tool.description));
            assert_eq!(listed_tool["inputSchema"]["type"], json!("object"));
            assert_eq!(listed_tool["inputSchema"], json!(tool.input_schema));
            assert_eq!(
                listed_tool["inputSchema"]["additionalProperties"],
                json!(true)
            );
            let expected = if tool.name == "delete_clip" {
                &delete_annotations
            } else if MUTATING_MCP_TOOLS.contains(&tool.name.as_str()) {
                &seek_annotations
            } else {
                &read_only
            };
            assert_eq!(
                &listed_tool["annotations"], expected,
                "{} annotations",
                tool.name
            );
            // Exactly the four hints: no `title` or other keys added.
            assert_eq!(
                listed_tool["annotations"].as_object().expect("annotations").len(),
                4,
                "{} annotations must have exactly four hints",
                tool.name
            );
        }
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
                "seek",
                "get_project_info",
                "get_playback_state",
                "list_pending_actions",
                "select_clip",
                "list_clips",
                "get_clip",
                "get_timeline_summary",
                "delete_clip",
                "trim_clip",
                "split_clip",
                "get_capabilities",
                "list_transitions",
                "get_export_options",
                "get_mcp_endpoint_status"
            ]
        );
        assert_eq!(state.route, "welcome");
        assert_eq!(state.project_name, None);
        assert_eq!(state.playhead_sec, 0.0);
        assert_eq!(state.duration_sec, 0.0);
        assert_eq!(state.timeline_track_count, None);
        assert_eq!(state.selected_clip_label, None);
        assert!(state.clips.is_empty());
        assert!(state.pending.is_empty());
        assert_eq!(state.pending_action_count(), 0);
    }

    #[test]
    fn mcp_tool_schema_returns_seek_schema_and_none_for_unknown() {
        let schema = mcp_tool_schema("seek").expect("seek is a default tool");
        assert_eq!(schema["type"], json!("object"));
        assert_eq!(schema["required"], json!(["time_sec"]));
        assert_eq!(schema["properties"]["time_sec"]["type"], json!("number"));
        // Matches the `inputSchema` carried by the default `seek` tool.
        let expected = default_tools()
            .into_iter()
            .find(|tool| tool.name == "seek")
            .expect("seek is a default tool")
            .input_schema;
        assert_eq!(schema, expected);
        // The lookup argument is trimmed before matching.
        assert_eq!(mcp_tool_schema("  seek  "), Some(expected));
        // Unknown / empty names have no schema.
        assert_eq!(mcp_tool_schema("unknown_tool"), None);
        assert_eq!(mcp_tool_schema(""), None);
        assert_eq!(mcp_tool_schema("  "), None);
    }

    #[test]
    fn mcp_tool_names_match_default_tools_in_order() {
        let tools = default_tools();
        let names = mcp_tool_names();
        assert_eq!(names.len(), tools.len());
        let expected: Vec<String> = tools.iter().map(|tool| tool.name.clone()).collect();
        assert_eq!(names, expected);
        // Every default tool name resolves to its own input schema.
        for tool in &tools {
            assert_eq!(
                mcp_tool_schema(&tool.name),
                Some(tool.input_schema.clone()),
                "{}",
                tool.name
            );
        }
    }

    #[test]
    fn register_tool_upserts_by_name() {
        let mut state = NativeMcpState::default();
        state.register_tool("get_app_state", "updated");
        assert_eq!(state.tools.len(), 18);
        assert_eq!(state.tools[0].description, "updated");
        state.register_tool("other_tool", "other");
        assert_eq!(state.tools.len(), 19);
        assert_eq!(state.tools[18].name, "other_tool");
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
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("initialize replies");
        assert_eq!(reply["id"], json!(1));
        // No negotiation in this host (desktop-tauri parity): always latest.
        assert_eq!(reply["result"]["protocolVersion"], json!("2025-11-25"));
        assert_eq!(reply["result"]["serverInfo"]["name"], json!("openeditor-native"));
        assert_eq!(reply["result"]["serverInfo"]["version"], json!("2.0.2"));
        assert_eq!(reply["result"]["capabilities"]["tools"]["listChanged"], json!(false));
        assert_eq!(
            reply["result"]["capabilities"]["resources"],
            json!({"listChanged": false})
        );
        assert_eq!(
            reply["result"]["capabilities"]["prompts"],
            json!({"listChanged": false})
        );
    }

    #[test]
    fn ping_unknown_method_and_notifications() {
        let state = sample_state();

        let ping = json!({"jsonrpc": "2.0", "id": "p1", "method": "ping"});
        let reply = handle_rpc_message(&ping, &state, None, &McpTransportMode::Local).expect("ping replies");
        assert_eq!(reply["result"], json!({}));

        let unknown = json!({"jsonrpc": "2.0", "id": 9, "method": "bogus/method"});
        let reply = handle_rpc_message(&unknown, &state, None, &McpTransportMode::Local).expect("unknown method replies");
        assert_eq!(reply["error"]["code"], json!(-32601));

        let unknown_notification = json!({"jsonrpc": "2.0", "method": "bogus/method"});
        assert!(handle_rpc_message(&unknown_notification, &state, None, &McpTransportMode::Local).is_none());

        let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        assert!(handle_rpc_message(&initialized, &state, None, &McpTransportMode::Local).is_none());
    }

    #[test]
    fn tools_list_returns_registry() {
        let state = sample_state();
        let message = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/list replies");
        let tools = reply["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], json!("get_app_state"));
        assert_eq!(tools[1]["name"], json!("future_tool"));
    }

    #[test]
    fn tools_list_includes_default_timeline_tools() {
        let state = NativeMcpState::default();
        let message = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/list replies");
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
                "seek",
                "get_project_info",
                "get_playback_state",
                "list_pending_actions",
                "select_clip",
                "list_clips",
                "get_clip",
                "get_timeline_summary",
                "delete_clip",
                "trim_clip",
                "split_clip",
                "get_capabilities",
                "list_transitions",
                "get_export_options",
                "get_mcp_endpoint_status"
            ]
        );
        // Every listed tool carries a per-tool inputSchema (specific
        // for seek/select_clip/get_clip, permissive for the rest); all
        // are objects allowing additional properties, as before.
        for tool in tools {
            assert_eq!(tool["inputSchema"]["type"], json!("object"));
            assert_eq!(tool["inputSchema"]["additionalProperties"], json!(true));
        }
    }

    #[test]
    fn catalog_tools_registered_readonly_with_permissive_schemas() {
        // The pure catalog batch (`get_capabilities`,
        // `list_transitions`, `get_export_options`): registered with
        // READ_ONLY annotations (never mutating, never gated by the
        // confirmation policy) and the permissive no-argument schema
        // the web registry declares for the same-named tools
        // (`obj({})` — an object with no properties, additional
        // properties allowed, nothing required).
        let tools = default_tools();
        for name in ["get_capabilities", "list_transitions", "get_export_options"] {
            let tool = tools
                .iter()
                .find(|tool| tool.name == name)
                .unwrap_or_else(|| panic!("{name} must be a default tool"));
            assert_eq!(
                tool.annotations,
                NativeToolAnnotations::READ_ONLY,
                "{name} annotations"
            );
            assert!(!is_mutating_mcp_tool(name), "{name} is read-only");
            assert!(
                !mcp_tool_requires_confirmation(McpConfirmationPolicy::ConfirmMutations, name),
                "{name} must never require confirmation"
            );
            let schema = mcp_tool_schema(name).unwrap_or_else(|| panic!("{name} schema"));
            assert_eq!(schema["type"], json!("object"), "{name}");
            assert_eq!(schema["properties"], json!({}), "{name}");
            assert_eq!(schema["additionalProperties"], json!(true), "{name}");
            assert!(schema.get("required").is_none(), "{name}: {schema}");
            assert_eq!(schema, tool.input_schema, "{name}");
        }
    }

    #[test]
    fn list_transitions_tool_call_returns_static_transition_catalog() {
        // Pure static table: served identically from a bare default
        // state (no project/mirror needed).
        let state = NativeMcpState::default();
        let result = call_tool(&state, "list_transitions", &json!({}), None, &McpTransportMode::Local);
        assert_eq!(result["isError"], json!(false));
        let structured = &result["structuredContent"];
        let types = structured["types"].as_array().expect("types array");
        assert_eq!(
            structured["count"],
            json!(crate::transitions::TRANSITION_KIND_INFOS.len())
        );
        assert_eq!(types.len(), crate::transitions::TRANSITION_KIND_INFOS.len());
        // First kind in core TRANSITION_TYPES order, with its
        // per-kind default duration and no segmented params.
        assert_eq!(types[0]["type"], json!("crossfade"));
        assert_eq!(types[0]["label"], json!("Crossfade"));
        assert_eq!(types[0]["defaultDurationSec"], json!(1.0));
        assert_eq!(types[0]["params"], json!({}));
        // A four-way-direction kind carries its allowed values.
        let wipe = types
            .iter()
            .find(|entry| entry["type"] == json!("wipe"))
            .expect("wipe transition");
        assert_eq!(
            wipe["params"]["direction"],
            json!(["left", "right", "up", "down"])
        );
        // The last core kind is present too.
        assert!(
            types.iter().any(|entry| entry["type"] == json!("morphCut")),
            "morphCut must be listed"
        );
        assert_eq!(structured["durationSec"]["min"], json!(0.1));
        assert_eq!(structured["durationSec"]["max"], json!(2.0));
        assert_eq!(structured["durationSec"]["default"], json!(1.0));
    }

    #[test]
    fn get_export_options_tool_call_returns_presets_resolutions_and_defaults() {
        let state = NativeMcpState::default();
        let result = call_tool(&state, "get_export_options", &json!({}), None, &McpTransportMode::Local);
        assert_eq!(result["isError"], json!(false));
        let structured = &result["structuredContent"];
        assert_eq!(structured["formats"], json!(["mp4", "mkv"]));
        // One-click presets resolved through ExportPreset::settings.
        assert_eq!(structured["presetCount"], json!(3));
        let presets = structured["presets"].as_array().expect("presets array");
        assert_eq!(presets[0]["label"], json!("Smallest (720p)"));
        assert_eq!(presets[0]["width"], json!(1280));
        assert_eq!(presets[0]["height"], json!(720));
        assert_eq!(presets[0]["frameRate"], json!(30.0));
        assert_eq!(presets[0]["videoBitrateKbps"], json!(8000));
        assert_eq!(presets[0]["audioBitrateKbps"], json!(192));
        assert_eq!(presets[0]["format"], json!("mp4"));
        assert_eq!(presets[2]["label"], json!("Ultra (4K)"));
        assert_eq!(presets[2]["width"], json!(3840));
        assert_eq!(presets[2]["height"], json!(2160));
        assert_eq!(presets[2]["videoBitrateKbps"], json!(50000));
        // Resolution presets (dimensions only).
        let resolutions = structured["resolutionPresets"]
            .as_array()
            .expect("resolutionPresets array");
        assert_eq!(resolutions.len(), crate::export::EXPORT_RESOLUTION_PRESETS.len());
        assert_eq!(resolutions[0]["name"], json!("720p"));
        assert_eq!(resolutions[0]["width"], json!(1280));
        assert_eq!(resolutions[0]["height"], json!(720));
        assert!(
            resolutions
                .iter()
                .any(|entry| entry["name"] == json!("Vertical")
                    && entry["width"] == json!(1080)
                    && entry["height"] == json!(1920)),
            "Vertical resolution preset: {resolutions:?}"
        );
        // ExportSettings::default() mirror.
        let defaults = &structured["defaults"];
        assert_eq!(defaults["width"], json!(1920));
        assert_eq!(defaults["height"], json!(1080));
        assert_eq!(defaults["frameRate"], json!(30.0));
        assert_eq!(defaults["videoBitrateKbps"], json!(5000));
        assert_eq!(defaults["audioBitrateKbps"], json!(192));
        assert_eq!(defaults["format"], json!("mp4"));
    }

    #[test]
    fn get_capabilities_tool_call_returns_catalog_summary() {
        let state = NativeMcpState::default();
        let result = call_tool(&state, "get_capabilities", &json!({}), None, &McpTransportMode::Local);
        assert_eq!(result["isError"], json!(false));
        let structured = &result["structuredContent"];
        assert_eq!(structured["toolCount"], json!(18));
        assert_eq!(
            structured["mutatingTools"],
            json!(["seek", "select_clip", "delete_clip", "trim_clip", "split_clip"])
        );
        let tools = structured["tools"].as_array().expect("tools array");
        for name in ["get_capabilities", "list_transitions", "get_export_options"] {
            assert!(
                tools.iter().any(|tool| tool == &json!(name)),
                "{name} in capabilities.tools"
            );
        }
        let read_only = structured["readOnlyTools"]
            .as_array()
            .expect("readOnlyTools array");
        assert!(read_only.contains(&json!("get_capabilities")));
        assert!(!read_only.contains(&json!("seek")));
        // Transition wire types + global duration range.
        let transitions = structured["transitions"]
            .as_array()
            .expect("transitions array");
        assert_eq!(transitions.len(), crate::transitions::TRANSITION_KIND_INFOS.len());
        assert!(transitions.contains(&json!("crossfade")));
        assert!(transitions.contains(&json!("morphCut")));
        assert_eq!(structured["transitionDurationSec"]["min"], json!(0.1));
        assert_eq!(structured["transitionDurationSec"]["max"], json!(2.0));
        // Effect adjustment ranges + built-in preset names.
        let params = &structured["videoEffects"]["params"];
        assert_eq!(params["brightness"]["min"], json!(-100.0));
        assert_eq!(params["brightness"]["max"], json!(100.0));
        assert_eq!(params["contrast"]["max"], json!(100.0));
        assert_eq!(params["saturation"]["min"], json!(-100.0));
        assert_eq!(params["blurPx"]["min"], json!(0.0));
        assert_eq!(params["blurPx"]["max"], json!(100.0));
        assert_eq!(
            structured["videoEffects"]["presetCount"],
            json!(crate::effects::EFFECT_PRESETS.len())
        );
        assert_eq!(structured["videoEffects"]["presetNames"][0], json!("Vivid"));
        // Full export catalog embedded; limitations stated honestly.
        assert_eq!(structured["exportOptions"]["presetCount"], json!(3));
        let limitations = structured["limitations"].as_str().expect("limitations text");
        assert!(!limitations.is_empty());
        assert!(limitations.contains("not served"), "limitations: {limitations}");
    }

    #[test]
    fn catalog_tools_never_require_confirmation_and_queue_nothing() {
        // Read-only classification mirror: under ConfirmMutations the
        // catalog tools still answer (only MUTATING_MCP_TOOLS gate)
        // and enqueue nothing on either dispatch path.
        let state = NativeMcpState::default()
            .with_confirmation_policy(McpConfirmationPolicy::ConfirmMutations);
        for name in ["get_capabilities", "list_transitions", "get_export_options"] {
            let result = call_tool(&state, name, &json!({}), None, &McpTransportMode::Local);
            assert_eq!(result["isError"], json!(false), "{name}");
        }
        assert!(state.pending.is_empty());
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
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        assert_eq!(result["structuredContent"]["playheadSec"], json!(12.5));
        assert_eq!(result["structuredContent"]["durationSec"], json!(30.0));
        let text = result["content"][0]["text"].as_str().expect("text content");
        assert!(text.contains("\"durationSec\": 30.0"), "text: {text}");
    }

    #[test]
    fn get_timeline_summary_tool_call_returns_counts_and_duration() {
        // sample_state: timeline_track_count is None (unknown, so
        // track_count is null — never invented), two mirrored clips,
        // duration_sec 30.0 returned as-is.
        let state = sample_state();
        assert_eq!(state.timeline_track_count, None);
        let result = call_tool(&state, "get_timeline_summary", &json!({}), None, &McpTransportMode::Local);
        assert_eq!(result["isError"], json!(false));
        let structured = &result["structuredContent"];
        assert_eq!(structured["track_count"], Value::Null);
        assert_eq!(structured["clip_count"], json!(2));
        assert_eq!(structured["duration_sec"], json!(30.0));

        // A reported track count is passed through as a number.
        let mut counted = sample_state();
        counted.timeline_track_count = Some(3);
        let result = call_tool(&counted, "get_timeline_summary", &json!({}), None, &McpTransportMode::Local);
        assert_eq!(result["structuredContent"]["track_count"], json!(3));
        assert_eq!(result["structuredContent"]["clip_count"], json!(2));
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
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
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
        let reply = handle_rpc_message(&message, &unselected, None, &McpTransportMode::Local).expect("tools/call replies");
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        assert_eq!(result["structuredContent"]["selected"], json!(false));
        assert_eq!(result["structuredContent"]["selectedClipLabel"], Value::Null);
    }

    #[test]
    fn get_project_info_tool_call_returns_project_name_and_route() {
        let state = sample_state();
        let message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "get_project_info", "arguments": {}},
        });
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        assert_eq!(result["structuredContent"]["projectName"], json!("Demo"));
        assert_eq!(result["structuredContent"]["route"], json!("editor"));
        let text = result["content"][0]["text"].as_str().expect("text content");
        assert!(text.contains("\"projectName\": \"Demo\""), "text: {text}");
        assert!(text.contains("\"route\": \"editor\""), "text: {text}");

        // No project open: name is null (mirrors get_app_state), route stays.
        let unopened = NativeMcpState {
            project_name: None,
            ..sample_state()
        };
        let reply = handle_rpc_message(&message, &unopened, None, &McpTransportMode::Local).expect("tools/call replies");
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        assert_eq!(result["structuredContent"]["projectName"], Value::Null);
        assert_eq!(result["structuredContent"]["route"], json!("editor"));
    }

    #[test]
    fn resources_list_returns_project_info_descriptor() {
        let state = sample_state();
        let message = json!({"jsonrpc": "2.0", "id": 7, "method": "resources/list"});
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("resources/list replies");
        assert_eq!(reply["id"], json!(7));
        let resources = reply["result"]["resources"].as_array().expect("resources array");
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0]["uri"], json!("openeditor://project-info"));
        assert_eq!(resources[0]["name"], json!("Project info"));
        assert_eq!(resources[0]["mimeType"], json!("application/json"));
        let description = resources[0]["description"]
            .as_str()
            .expect("description is a string");
        assert!(!description.is_empty(), "description must be non-empty");
    }

    #[test]
    fn resources_read_roundtrip_matches_get_project_info_tool() {
        let state = sample_state();

        // Baseline: the `get_project_info` tool output this resource mirrors.
        let tool_message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "get_project_info", "arguments": {}},
        });
        let tool_reply =
            handle_rpc_message(&tool_message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        let structured = &tool_reply["result"]["structuredContent"];

        let message = json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "resources/read",
            "params": {"uri": "openeditor://project-info"},
        });
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("resources/read replies");
        assert_eq!(reply["id"], json!(8));
        let contents = reply["result"]["contents"]
            .as_array()
            .expect("contents array");
        assert_eq!(contents.len(), 1);
        assert_eq!(contents[0]["uri"], json!("openeditor://project-info"));
        assert_eq!(contents[0]["mimeType"], json!("application/json"));
        let text = contents[0]["text"].as_str().expect("text content");
        let parsed: Value = serde_json::from_str(text).expect("contents text is JSON");
        // Roundtrip: identical fields to the tool's structuredContent,
        // and to the snapshot helper both paths are built on.
        assert_eq!(&parsed, structured);
        assert_eq!(parsed, project_info_snapshot(&state));
        assert_eq!(parsed["projectName"], json!("Demo"));
        assert_eq!(parsed["route"], json!("editor"));

        // No project open: the resource reports a null name, like the tool.
        let unopened = NativeMcpState {
            project_name: None,
            ..sample_state()
        };
        let reply =
            handle_rpc_message(&message, &unopened, None, &McpTransportMode::Local).expect("resources/read replies");
        let text = reply["result"]["contents"][0]["text"]
            .as_str()
            .expect("text content");
        let parsed: Value = serde_json::from_str(text).expect("contents text is JSON");
        assert_eq!(parsed["projectName"], Value::Null);
        assert_eq!(parsed["route"], json!("editor"));
    }

    #[test]
    fn resources_read_unknown_or_missing_uri_is_invalid_params() {
        let state = sample_state();

        // Unknown uri: JSON-RPC -32602 (invalid params), id preserved,
        // and the requested uri named in the message.
        let unknown = json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "resources/read",
            "params": {"uri": "openeditor://nope"},
        });
        let reply = handle_rpc_message(&unknown, &state, None, &McpTransportMode::Local).expect("resources/read replies");
        assert_eq!(reply["id"], json!(9));
        assert_eq!(reply["error"]["code"], json!(-32602));
        assert!(reply.get("result").is_none(), "reply: {reply}");
        let error_message = reply["error"]["message"]
            .as_str()
            .expect("error message");
        assert!(
            error_message.contains("openeditor://nope"),
            "message: {error_message}"
        );

        // Missing or non-string uri is the same invalid-params error.
        for params in [json!({}), json!({"uri": 42})] {
            let missing = json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "resources/read",
                "params": params,
            });
            let reply =
                handle_rpc_message(&missing, &state, None, &McpTransportMode::Local).expect("resources/read replies");
            assert_eq!(reply["error"]["code"], json!(-32602));
            assert!(reply.get("result").is_none(), "reply: {reply}");
        }
    }

    #[test]
    fn prompts_list_returns_summarize_project_descriptor() {
        let state = sample_state();
        let message = json!({"jsonrpc": "2.0", "id": 7, "method": "prompts/list"});
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("prompts/list replies");
        assert_eq!(reply["id"], json!(7));
        let prompts = reply["result"]["prompts"].as_array().expect("prompts array");
        assert_eq!(prompts.len(), 1);
        assert_eq!(
            prompts[0],
            json!({
                "name": "summarize_project",
                "description": "Summarize the current project structure",
                "arguments": [],
            })
        );
        assert_eq!(
            prompts_list_value(),
            json!([{
                "name": SUMMARIZE_PROJECT_PROMPT_NAME,
                "description": SUMMARIZE_PROJECT_PROMPT_DESCRIPTION,
                "arguments": [],
            }])
        );
    }

    #[test]
    fn prompts_get_embeds_project_info_snapshot() {
        let state = sample_state();
        let message = json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "prompts/get",
            "params": {"name": "summarize_project"},
        });
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("prompts/get replies");
        assert_eq!(reply["id"], json!(8));
        let result = &reply["result"];
        assert_eq!(
            result["description"],
            json!("Summarize the current project structure")
        );
        let messages = result["messages"].as_array().expect("messages array");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["role"], json!("user"));
        assert_eq!(messages[0]["content"]["type"], json!("text"));
        let text = messages[0]["content"]["text"].as_str().expect("text content");
        let snapshot = project_info_snapshot(&state).to_string();
        assert_eq!(text, format!("Summarize this OpenEditor project: {snapshot}"));
        assert!(text.contains("\"projectName\":\"Demo\""), "text: {text}");
        assert!(text.contains("\"route\":\"editor\""), "text: {text}");
        let embedded: Value = serde_json::from_str(
            text.strip_prefix("Summarize this OpenEditor project: ")
                .expect("text prefix"),
        )
        .expect("embedded snapshot is JSON");
        assert_eq!(embedded, project_info_snapshot(&state));
        assert_eq!(embedded["projectName"], json!("Demo"));
        assert_eq!(embedded["route"], json!("editor"));

        // No project open: the embedded snapshot reports a null name.
        let unopened = NativeMcpState {
            project_name: None,
            ..sample_state()
        };
        let reply =
            handle_rpc_message(&message, &unopened, None, &McpTransportMode::Local).expect("prompts/get replies");
        let text = reply["result"]["messages"][0]["content"]["text"]
            .as_str()
            .expect("text content");
        assert!(text.contains("\"projectName\":null"), "text: {text}");
        assert!(text.contains("\"route\":\"editor\""), "text: {text}");
    }

    #[test]
    fn prompts_get_unknown_or_missing_name_is_invalid_params() {
        let state = sample_state();

        // Unknown name: JSON-RPC -32602 (invalid params), id preserved,
        // and the requested name named in the message.
        let unknown = json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "prompts/get",
            "params": {"name": "nope_prompt"},
        });
        let reply = handle_rpc_message(&unknown, &state, None, &McpTransportMode::Local).expect("prompts/get replies");
        assert_eq!(reply["id"], json!(9));
        assert_eq!(reply["error"]["code"], json!(-32602));
        assert!(reply.get("result").is_none(), "reply: {reply}");
        assert_eq!(
            reply["error"]["message"],
            json!("Invalid params: unknown prompt: nope_prompt")
        );

        // Missing, empty, or non-string name is the same invalid-params
        // error, as is a request with no `params` at all.
        for params in [json!({}), json!({"name": ""}), json!({"name": 42})] {
            let missing = json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "prompts/get",
                "params": params,
            });
            let reply = handle_rpc_message(&missing, &state, None, &McpTransportMode::Local).expect("prompts/get replies");
            assert_eq!(reply["error"]["code"], json!(-32602));
            assert_eq!(
                reply["error"]["message"],
                json!("Invalid params: missing prompt name")
            );
            assert!(reply.get("result").is_none(), "reply: {reply}");
        }
        let no_params = json!({"jsonrpc": "2.0", "id": 11, "method": "prompts/get"});
        let reply = handle_rpc_message(&no_params, &state, None, &McpTransportMode::Local).expect("prompts/get replies");
        assert_eq!(reply["error"]["code"], json!(-32602));
        assert!(reply.get("result").is_none(), "reply: {reply}");
    }

    #[test]
    fn get_playback_state_tool_call_returns_ratio_remaining_and_at_end() {
        let state = sample_state(); // playhead 12.5 of 30.0
        let message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "get_playback_state", "arguments": {}},
        });
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        let structured = &result["structuredContent"];
        assert_eq!(structured["playheadSec"], json!(12.5));
        assert_eq!(structured["durationSec"], json!(30.0));
        let ratio = structured["positionRatio"].as_f64().expect("positionRatio");
        assert!(
            (ratio - (12.5 / 30.0)).abs() < 1e-12,
            "positionRatio: {ratio}"
        );
        assert_eq!(structured["atEnd"], json!(false));
        assert_eq!(structured["remainingSec"], json!(17.5));
        let text = result["content"][0]["text"].as_str().expect("text content");
        assert!(text.contains("\"remainingSec\": 17.5"), "text: {text}");

        // At the very end of a known duration.
        let at_end_state = NativeMcpState {
            playhead_sec: 30.0,
            ..sample_state()
        };
        let reply =
            handle_rpc_message(&message, &at_end_state, None, &McpTransportMode::Local).expect("tools/call replies");
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(structured["positionRatio"], json!(1.0));
        assert_eq!(structured["atEnd"], json!(true));
        assert_eq!(structured["remainingSec"], json!(0.0));
    }

    #[test]
    fn get_playback_state_duration_zero_guards_ratio() {
        let message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "get_playback_state", "arguments": {}},
        });

        // Unknown duration (0): no division by zero, nothing remaining/at end.
        let state = NativeMcpState {
            playhead_sec: 0.0,
            duration_sec: 0.0,
            ..sample_state()
        };
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(structured["playheadSec"], json!(0.0));
        assert_eq!(structured["durationSec"], json!(0.0));
        assert_eq!(structured["positionRatio"], json!(0.0));
        assert_eq!(structured["atEnd"], json!(false));
        assert_eq!(structured["remainingSec"], json!(0.0));

        // A nonzero playhead with unknown duration still reports 0.0.
        let state = NativeMcpState {
            playhead_sec: 5.0,
            duration_sec: 0.0,
            ..sample_state()
        };
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(structured["positionRatio"], json!(0.0));
        assert_eq!(structured["atEnd"], json!(false));
        assert_eq!(structured["remainingSec"], json!(0.0));
    }

    #[test]
    fn list_pending_actions_peeks_snapshot_without_draining() {
        let mut state = sample_state();
        assert_eq!(state.queue_seek(20.0), Some(20.0));
        assert!(state.queue_select_clip("Outro clip"));
        assert_eq!(state.pending_action_count(), 2);

        let message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "list_pending_actions", "arguments": {}},
        });
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        let structured = &result["structuredContent"];
        assert_eq!(structured["count"], json!(2));
        assert_eq!(
            structured["actions"],
            json!([
                {"kind": "seek", "positionSec": 20.0},
                {"kind": "selectClip", "label": "Outro clip"},
            ])
        );

        // Peek, not take: the snapshot queue is unchanged afterwards.
        assert_eq!(state.pending_action_count(), 2);
        assert_eq!(
            state.pending[0],
            PendingAction::Seek { position_sec: 20.0 }
        );
        assert_eq!(
            state.pending[1],
            PendingAction::SelectClip {
                label: "Outro clip".to_string(),
            }
        );

        // Empty queue peeks as count 0 with no actions.
        let empty = sample_state();
        let reply = handle_rpc_message(&message, &empty, None, &McpTransportMode::Local).expect("tools/call replies");
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(structured["count"], json!(0));
        assert_eq!(structured["actions"], json!([]));
    }

    #[test]
    fn list_pending_actions_peek_does_not_drain_live_sink() {
        // Mirror the T731 live-sink pattern: actions are queued into the
        // live state, then (as in `handle_connection`) a fresh snapshot
        // clone is taken for dispatch with the live Mutex as sink.
        let live = Mutex::new(sample_state());
        {
            let mut guard = lock(&live);
            assert_eq!(guard.queue_seek(20.0), Some(20.0));
            assert!(guard.queue_select_clip("Outro clip"));
            assert_eq!(guard.pending_action_count(), 2);
        }
        let snapshot = lock(&live).clone();

        let message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "list_pending_actions", "arguments": {}},
        });
        for _ in 0..2 {
            let reply =
                handle_rpc_message(&message, &snapshot, Some(&live), &McpTransportMode::Local).expect("tools/call replies");
            let result = &reply["result"];
            assert_eq!(result["isError"], json!(false));
            let structured = &result["structuredContent"];
            assert_eq!(structured["count"], json!(2));
            assert_eq!(
                structured["actions"],
                json!([
                    {"kind": "seek", "positionSec": 20.0},
                    {"kind": "selectClip", "label": "Outro clip"},
                ])
            );
            // The peek leaves the live queue untouched, every time.
            assert_eq!(lock(&live).pending_action_count(), 2);
        }

        // Draining remains app-side: the queued actions are still there
        // for `take_pending_actions` afterwards, in FIFO order.
        let drained = lock(&live).take_pending_actions();
        assert_eq!(
            drained,
            vec![
                PendingAction::Seek { position_sec: 20.0 },
                PendingAction::SelectClip {
                    label: "Outro clip".to_string(),
                },
            ]
        );
        assert!(lock(&live).pending.is_empty());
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
            handle_rpc_message(&message, &snapshot, Some(&live), &McpTransportMode::Local).expect("tools/call replies")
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

        // Aliases are accepted too (incl. the schema-declared time_sec).
        let reply = call(json!({"timeSec": 3.5}));
        assert_eq!(reply["result"]["structuredContent"]["targetSec"], json!(3.5));
        let reply = call(json!({"time_sec": 4.5}));
        assert_eq!(reply["result"]["structuredContent"]["targetSec"], json!(4.5));

        // The live queue holds exactly the clamped values, in order.
        let drained = lock(&live).take_pending_actions();
        assert_eq!(
            drained,
            vec![
                PendingAction::Seek { position_sec: 20.0 },
                PendingAction::Seek { position_sec: 30.0 },
                PendingAction::Seek { position_sec: 0.0 },
                PendingAction::Seek { position_sec: 3.5 },
                PendingAction::Seek { position_sec: 4.5 },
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
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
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
                handle_rpc_message(&message, &snapshot, Some(&live), &McpTransportMode::Local).expect("tools/call replies");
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
    fn per_tool_input_schemas_are_present_and_distinct() {
        // Per-tool inputSchema: every default tool carries its own
        // schema in tools/list; seek/select_clip/get_clip/delete_clip/
        // trim_clip/split_clip declare their required argument(s), the
        // rest keep the permissive {type: object, properties: {}}
        // shape.
        let tools = default_tools();
        let listed = tools_list_value(&tools);
        let array = listed.as_array().expect("tools/list result is an array");
        let by_name = |name: &str| {
            array
                .iter()
                .find(|tool| tool["name"] == json!(name))
                .unwrap_or_else(|| panic!("{name} listed"))
        };

        for tool in array {
            assert!(tool.get("inputSchema").is_some(), "inputSchema present: {tool}");
            assert_eq!(tool["inputSchema"]["type"], json!("object"));
        }

        let seek = &by_name("seek")["inputSchema"];
        assert_eq!(seek["properties"]["time_sec"]["type"], json!("number"));
        assert_eq!(seek["required"], json!(["time_sec"]));

        let select_clip = &by_name("select_clip")["inputSchema"];
        assert_eq!(select_clip["properties"]["label"]["type"], json!("string"));
        assert_eq!(select_clip["required"], json!(["label"]));

        let get_clip = &by_name("get_clip")["inputSchema"];
        assert_eq!(get_clip["properties"]["index"]["type"], json!("integer"));
        assert_eq!(get_clip["required"], json!(["index"]));

        let delete_clip = &by_name("delete_clip")["inputSchema"];
        assert_eq!(delete_clip["properties"]["index"]["type"], json!("integer"));
        assert_eq!(delete_clip["required"], json!(["index"]));

        let trim_clip = &by_name("trim_clip")["inputSchema"];
        assert_eq!(trim_clip["properties"]["index"]["type"], json!("integer"));
        assert_eq!(trim_clip["properties"]["start_sec"]["type"], json!("number"));
        assert_eq!(
            trim_clip["properties"]["duration_sec"]["type"],
            json!("number")
        );
        // Only `index` is schema-required; at-least-one-of
        // start_sec/duration_sec is enforced host-side in `call_tool`.
        assert_eq!(trim_clip["required"], json!(["index"]));

        let split_clip = &by_name("split_clip")["inputSchema"];
        assert_eq!(split_clip["properties"]["index"]["type"], json!("integer"));
        assert_eq!(split_clip["properties"]["at_sec"]["type"], json!("number"));
        assert_eq!(split_clip["required"], json!(["index", "at_sec"]));

        // No-parameter tools keep the permissive schema.
        for name in [
            "get_app_state",
            "get_timeline_state",
            "get_selected_clip",
            "get_project_info",
            "get_playback_state",
            "list_pending_actions",
            "list_clips",
            "get_timeline_summary",
            "get_capabilities",
            "list_transitions",
            "get_export_options",
            "get_mcp_endpoint_status",
        ] {
            let schema = &by_name(name)["inputSchema"];
            assert_eq!(schema["properties"], json!({}), "{name} permissive properties");
            assert_eq!(
                schema["additionalProperties"],
                json!(true),
                "{name} permissive additionalProperties"
            );
            assert!(schema.get("required").is_none(), "{name} requires nothing");
        }

        // The specific schemas are distinct from each other and from
        // the permissive default (not one generic schema for all).
        let permissive = permissive_input_schema();
        assert_ne!(*seek, permissive);
        assert_ne!(*select_clip, permissive);
        assert_ne!(*get_clip, permissive);
        assert_ne!(*delete_clip, permissive);
        assert_ne!(*trim_clip, permissive);
        assert_ne!(*split_clip, permissive);
        assert_ne!(*seek, *select_clip);
        assert_ne!(*seek, *get_clip);
        assert_ne!(*select_clip, *get_clip);
        assert_ne!(*get_clip, *delete_clip);
        assert_ne!(*trim_clip, *split_clip);
        assert_ne!(*delete_clip, *trim_clip);

        // Tools built via the plain constructors default to permissive.
        assert_eq!(
            NativeToolInfo::new("x", "y").input_schema,
            permissive_input_schema()
        );
        assert_eq!(
            NativeToolInfo::new_with_annotations(
                "x",
                "y",
                NativeToolAnnotations::READ_ONLY,
            )
            .input_schema,
            permissive_input_schema()
        );
    }

    #[test]
    fn select_clip_tool_call_queues_trimmed_label_without_applying_it() {
        // Producer for PendingAction::SelectClip, mirroring the seek
        // live-sink pattern: queue into live state, applied stays
        // false until the app drains and selects.
        let live = Mutex::new(sample_state());
        let snapshot = lock(&live).clone();
        let call = |arguments: Value| {
            let message = json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "select_clip", "arguments": arguments},
            });
            handle_rpc_message(&message, &snapshot, Some(&live), &McpTransportMode::Local).expect("tools/call replies")
        };

        let reply = call(json!({"label": "  Outro clip  "}));
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        let structured = &result["structuredContent"];
        assert_eq!(structured["label"], json!("Outro clip"));
        assert_eq!(structured["applied"], json!(false));
        assert_eq!(structured["queued"], json!(true));
        assert_eq!(structured["pendingActions"], json!(1));
        {
            let guard = lock(&live);
            assert_eq!(guard.selected_clip_label.as_deref(), Some("Intro clip"));
            assert_eq!(
                guard.pending[0],
                PendingAction::SelectClip {
                    label: "Outro clip".to_string(),
                }
            );
        }

        // Missing / empty / whitespace / non-string labels are tool
        // errors (like seek) and queue nothing.
        for arguments in [
            json!({}),
            json!({"label": ""}),
            json!({"label": "   "}),
            json!({"label": 42}),
        ] {
            let reply = call(arguments);
            assert_eq!(reply["result"]["isError"], json!(true));
            assert_eq!(
                reply["result"]["structuredContent"]["error"]["code"],
                json!("INVALID_ARGUMENT")
            );
        }
        assert_eq!(lock(&live).pending_action_count(), 1);

        // Snapshot-only dispatch queues nothing and says so honestly.
        let state = sample_state();
        let message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "select_clip", "arguments": {"label": "Outro clip"}},
        });
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(structured["label"], json!("Outro clip"));
        assert_eq!(structured["applied"], json!(false));
        assert_eq!(structured["queued"], json!(false));
        assert_eq!(structured["pendingActions"], json!(0));
        assert!(state.pending.is_empty());
    }

    #[test]
    fn delete_trim_split_tool_calls_queue_clamped_actions_without_applying() {
        // Producers for PendingAction::DeleteClip / TrimClip /
        // SplitClip, mirroring the seek/select_clip live-sink pattern:
        // queue into live state, applied stays false until the app
        // drains. sample_state mirror:
        //   0: Intro clip @0.0/5.0, 1: Outro clip @5.0/25.0.
        let live = Mutex::new(sample_state());
        let snapshot = lock(&live).clone();
        let call = |name: &str, arguments: Value| {
            let message = json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": name, "arguments": arguments},
            });
            handle_rpc_message(&message, &snapshot, Some(&live), &McpTransportMode::Local).expect("tools/call replies")
        };

        // delete_clip by snapshot index.
        let reply = call("delete_clip", json!({"index": 1}));
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        let structured = &result["structuredContent"];
        assert_eq!(structured["index"], json!(1));
        assert_eq!(structured["label"], json!("Outro clip"));
        assert_eq!(structured["applied"], json!(false));
        assert_eq!(structured["queued"], json!(true));
        assert_eq!(structured["pendingActions"], json!(1));
        assert_eq!(
            lock(&live).pending[0],
            PendingAction::DeleteClip { index: 1 }
        );

        // trim_clip clamps: start to >= 0, duration to the 0.1s floor
        // (Outro lasts 25s, so its floor is the full 0.1).
        let reply = call(
            "trim_clip",
            json!({"index": 1, "start_sec": -2.0, "duration_sec": 0.0}),
        );
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(reply["result"]["isError"], json!(false));
        assert_eq!(structured["index"], json!(1));
        assert_eq!(structured["newStart"], json!(0.0));
        assert_eq!(structured["newDuration"], json!(0.1));
        assert_eq!(structured["applied"], json!(false));
        assert_eq!(structured["queued"], json!(true));
        assert_eq!(structured["pendingActions"], json!(2));

        // trim_clip duration-only: newStart reports null (omitted).
        let reply = call("trim_clip", json!({"index": 0, "duration_sec": 2.5}));
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(structured["newStart"], Value::Null);
        assert_eq!(structured["newDuration"], json!(2.5));
        assert_eq!(structured["pendingActions"], json!(3));

        // split_clip clamps at_sec into the snapshot clip span
        // (Outro spans [5.0, 30.0], so 999 clamps to its end).
        let reply = call("split_clip", json!({"index": 1, "at_sec": 999.0}));
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(structured["index"], json!(1));
        assert_eq!(structured["label"], json!("Outro clip"));
        assert_eq!(structured["atSec"], json!(30.0));
        assert_eq!(structured["applied"], json!(false));
        assert_eq!(structured["queued"], json!(true));
        assert_eq!(structured["pendingActions"], json!(4));

        // split_clip in-range passes through as-is.
        let reply = call("split_clip", json!({"index": 0, "at_sec": 2.5}));
        assert_eq!(
            reply["result"]["structuredContent"]["atSec"],
            json!(2.5)
        );

        // Nothing was applied to the snapshot mirror itself; the live
        // queue holds exactly the clamped actions, in order.
        assert_eq!(snapshot.clips.len(), 2);
        let drained = lock(&live).take_pending_actions();
        assert_eq!(
            drained,
            vec![
                PendingAction::DeleteClip { index: 1 },
                PendingAction::TrimClip {
                    index: 1,
                    new_start: Some(0.0),
                    new_duration: Some(0.1),
                },
                PendingAction::TrimClip {
                    index: 0,
                    new_start: None,
                    new_duration: Some(2.5),
                },
                PendingAction::SplitClip {
                    index: 1,
                    at_sec: 30.0,
                },
                PendingAction::SplitClip {
                    index: 0,
                    at_sec: 2.5,
                },
            ]
        );
        assert!(lock(&live).pending.is_empty());

        // Snapshot-only dispatch queues nothing and says so honestly.
        for (name, arguments) in [
            ("delete_clip", json!({"index": 0})),
            ("trim_clip", json!({"index": 0, "duration_sec": 2.0})),
            ("split_clip", json!({"index": 0, "at_sec": 2.0})),
        ] {
            let state = sample_state();
            let result = call_tool(&state, name, &arguments, None, &McpTransportMode::Local);
            assert_eq!(result["isError"], json!(false), "{name}");
            assert_eq!(result["structuredContent"]["applied"], json!(false));
            assert_eq!(result["structuredContent"]["queued"], json!(false));
            assert_eq!(result["structuredContent"]["pendingActions"], json!(0));
            assert!(state.pending.is_empty());
        }
    }

    #[test]
    fn delete_trim_split_invalid_and_oob_queue_nothing() {
        // Missing/invalid params and out-of-range indexes are
        // `INVALID_ARGUMENT` tool errors (not JSON-RPC errors, unlike
        // `get_clip`'s protocol-layer index check) and enqueue nothing.
        let live = Mutex::new(sample_state());
        let snapshot = lock(&live).clone();
        let call = |name: &str, arguments: Value| {
            let message = json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": name, "arguments": arguments},
            });
            handle_rpc_message(&message, &snapshot, Some(&live), &McpTransportMode::Local).expect("tools/call replies")
        };

        for (name, arguments) in [
            ("delete_clip", json!({})),
            ("delete_clip", json!({"index": -1})),
            ("delete_clip", json!({"index": 1.5})),
            ("delete_clip", json!({"index": "1"})),
            ("delete_clip", json!({"index": 99})),
            ("trim_clip", json!({"duration_sec": 2.0})),
            ("trim_clip", json!({"index": 99, "duration_sec": 2.0})),
            ("trim_clip", json!({"index": 0})),
            ("trim_clip", json!({"index": 0, "start_sec": "soon"})),
            ("trim_clip", json!({"index": 0, "duration_sec": -1.0, "start_sec": "soon"})),
            ("split_clip", json!({"at_sec": 1.0})),
            ("split_clip", json!({"index": 99, "at_sec": 1.0})),
            ("split_clip", json!({"index": 0})),
            ("split_clip", json!({"index": 0, "at_sec": "soon"})),
        ] {
            let reply = call(name, arguments);
            assert_eq!(reply["result"]["isError"], json!(true), "{name}");
            assert_eq!(
                reply["result"]["structuredContent"]["error"]["code"],
                json!("INVALID_ARGUMENT"),
                "{name}"
            );
        }
        assert!(lock(&live).pending.is_empty());

        // Direct queueing rejects the same shapes.
        let mut guard = lock(&live);
        assert!(!guard.queue_delete_clip(99));
        assert_eq!(guard.queue_trim_clip(0, None, None), None);
        assert_eq!(guard.queue_trim_clip(99, Some(0.0), None), None);
        assert_eq!(guard.queue_trim_clip(0, Some(f64::NAN), None), None);
        assert_eq!(guard.queue_trim_clip(0, None, Some(f64::INFINITY)), None);
        assert_eq!(guard.queue_split_clip(99, 1.0), None);
        assert_eq!(guard.queue_split_clip(0, f64::NAN), None);
        assert!(guard.pending.is_empty());
    }

    #[test]
    fn confirmations_policy_blocks_mutating_tools_and_flip_reenables() {
        // T2012 enforcement, lib-side in `call_tool`: under
        // ConfirmMutations every mutating tool (incl. seek /
        // select_clip) is blocked with CONFIRMATION_REQUIRED and
        // queues nothing; read-only tools still answer. Confirmation
        // is supplied out-of-band by flipping the policy to AllowAll
        // (next snapshot then enqueues again).
        let mut initial = sample_state();
        initial.confirmation_policy = McpConfirmationPolicy::ConfirmMutations;
        let live = Mutex::new(initial);
        let snapshot = lock(&live).clone();
        assert_eq!(
            snapshot.confirmation_policy,
            McpConfirmationPolicy::ConfirmMutations
        );
        let call = |name: &str, arguments: Value| {
            let message = json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": name, "arguments": arguments},
            });
            handle_rpc_message(&message, &snapshot, Some(&live), &McpTransportMode::Local).expect("tools/call replies")
        };

        for (name, arguments) in [
            ("seek", json!({"time_sec": 1.0})),
            ("select_clip", json!({"label": "Outro clip"})),
            ("delete_clip", json!({"index": 0})),
            ("trim_clip", json!({"index": 0, "duration_sec": 2.0})),
            ("split_clip", json!({"index": 0, "at_sec": 2.0})),
        ] {
            let reply = call(name, arguments);
            let result = &reply["result"];
            assert_eq!(result["isError"], json!(true), "{name}");
            assert_eq!(
                result["structuredContent"]["error"]["code"],
                json!("CONFIRMATION_REQUIRED"),
                "{name}"
            );
            let message = result["structuredContent"]["error"]["message"]
                .as_str()
                .expect("error message");
            assert!(message.contains("confirmation required"), "{name}: {message}");
            assert!(lock(&live).pending.is_empty(), "{name} must not enqueue");
        }

        // Read-only tools are unaffected under ConfirmMutations.
        for name in ["get_app_state", "list_clips", "get_timeline_state"] {
            let reply = call(name, json!({}));
            assert_eq!(reply["result"]["isError"], json!(false), "{name}");
        }
        assert!(lock(&live).pending.is_empty());

        // Out-of-band confirmation: flip the live policy to AllowAll;
        // the next per-request snapshot carries it and enqueues again.
        lock(&live).set_confirmation_policy(McpConfirmationPolicy::AllowAll);
        let flipped = lock(&live).clone();
        let message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "delete_clip", "arguments": {"index": 0}},
        });
        let reply =
            handle_rpc_message(&message, &flipped, Some(&live), &McpTransportMode::Local).expect("tools/call replies");
        assert_eq!(reply["result"]["isError"], json!(false));
        assert_eq!(reply["result"]["structuredContent"]["queued"], json!(true));
        assert_eq!(
            lock(&live).pending[0],
            PendingAction::DeleteClip { index: 0 }
        );
    }

    #[test]
    fn list_pending_actions_includes_mutating_clip_kinds() {
        let mut state = sample_state();
        assert!(state.queue_delete_clip(0));
        assert_eq!(
            state.queue_trim_clip(1, Some(6.0), None),
            Some((Some(6.0), None))
        );
        assert_eq!(state.queue_split_clip(1, 10.0), Some(10.0));

        let message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "list_pending_actions", "arguments": {}},
        });
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(structured["count"], json!(3));
        assert_eq!(
            structured["actions"],
            json!([
                {"kind": "deleteClip", "index": 0},
                {"kind": "trimClip", "index": 1, "newStart": 6.0, "newDuration": null},
                {"kind": "splitClip", "index": 1, "atSec": 10.0},
            ])
        );
        // Peek, not take (as for seek/selectClip).
        assert_eq!(state.pending_action_count(), 3);
    }

    #[test]
    fn list_and_get_clip_roundtrip_with_injected_mirror() {
        // sample_state() injects a two-clip mirror:
        //   0: Intro clip @0.0/5.0, 1: Outro clip @5.0/25.0.
        let state = sample_state();

        let list_message = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "list_clips", "arguments": {}},
        });
        let reply = handle_rpc_message(&list_message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false));
        let structured = &result["structuredContent"];
        assert_eq!(structured["count"], json!(2));
        assert_eq!(
            structured["clips"],
            json!([
                {"index": 0, "label": "Intro clip", "startSec": 0.0, "durationSec": 5.0, "trackIndex": null},
                {"index": 1, "label": "Outro clip", "startSec": 5.0, "durationSec": 25.0, "trackIndex": null},
            ])
        );

        // get_clip by index returns exactly that clip's listed object.
        for index in [0usize, 1] {
            let message = json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {"name": "get_clip", "arguments": {"index": index}},
            });
            let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
            let result = &reply["result"];
            assert_eq!(result["isError"], json!(false));
            assert_eq!(
                &result["structuredContent"],
                &structured["clips"][index],
                "get_clip {index} roundtrips list_clips"
            );
        }

        // Unknown index: JSON-RPC -32602 (invalid params), mirroring
        // resources/read, with the index named in the message.
        let message = json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {"name": "get_clip", "arguments": {"index": 99}},
        });
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        assert_eq!(reply["id"], json!(5));
        assert_eq!(reply["error"]["code"], json!(-32602));
        assert!(reply.get("result").is_none(), "reply: {reply}");
        assert_eq!(
            reply["error"]["message"],
            json!("Invalid params: unknown clip index: 99")
        );

        // Missing / negative / fractional / non-numeric index: same
        // -32602 invalid-params family.
        for arguments in [
            json!({}),
            json!({"index": -1}),
            json!({"index": 1.5}),
            json!({"index": "1"}),
        ] {
            let message = json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {"name": "get_clip", "arguments": arguments},
            });
            let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
            assert_eq!(reply["error"]["code"], json!(-32602), "reply: {reply}");
            assert!(reply.get("result").is_none(), "reply: {reply}");
        }

        // Direct dispatch (bypassing the protocol layer) keeps the
        // defensive tool-error fallback for the same failures.
        let direct = call_tool(&state, "get_clip", &json!({"index": 99}), None, &McpTransportMode::Local);
        assert_eq!(direct["isError"], json!(true));
        assert_eq!(
            direct["structuredContent"]["error"]["code"],
            json!("INVALID_ARGUMENT")
        );

        // Empty mirror (pre-app-wiring): list is honestly empty and
        // every get_clip index is unknown.
        let empty = NativeMcpState {
            clips: Vec::new(),
            ..sample_state()
        };
        let reply = handle_rpc_message(&list_message, &empty, None, &McpTransportMode::Local).expect("tools/call replies");
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(structured["count"], json!(0));
        assert_eq!(structured["clips"], json!([]));
        let message = json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {"name": "get_clip", "arguments": {"index": 0}},
        });
        let reply = handle_rpc_message(&message, &empty, None, &McpTransportMode::Local).expect("tools/call replies");
        assert_eq!(reply["error"]["code"], json!(-32602));
        assert_eq!(
            reply["error"]["message"],
            json!("Invalid params: unknown clip index: 0")
        );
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
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/list replies");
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
                "seek",
                "get_project_info",
                "get_playback_state",
                "list_pending_actions",
                "select_clip",
                "list_clips",
                "get_clip",
                "get_timeline_summary",
                "delete_clip",
                "trim_clip",
                "split_clip",
                "get_capabilities",
                "list_transitions",
                "get_export_options",
                "get_mcp_endpoint_status"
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
        let reply = handle_rpc_message(&message, &state, None, &McpTransportMode::Local).expect("tools/call replies");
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
        let reply = handle_rpc_message(&unknown, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        assert_eq!(reply["result"]["isError"], json!(true));
        assert_eq!(
            reply["result"]["structuredContent"]["error"]["code"],
            json!("NOT_FOUND")
        );

        let unimplemented = json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": {"name": "future_tool"},
        });
        let reply = handle_rpc_message(&unimplemented, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        assert_eq!(reply["result"]["isError"], json!(true));
        assert_eq!(
            reply["result"]["structuredContent"]["error"]["code"],
            json!("UNSUPPORTED")
        );

        let missing_name = json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {},
        });
        let reply = handle_rpc_message(&missing_name, &state, None, &McpTransportMode::Local).expect("tools/call replies");
        assert_eq!(reply["error"]["code"], json!(-32602));
    }

    #[test]
    fn normalize_lexical_path_collapses_dot_segments_without_fs_access() {
        // Absolute: `.` dropped, `..` pops a normal component, `..` at
        // the root stays at the root — all without filesystem access.
        assert_eq!(
            normalize_lexical_path(Path::new("/tmp/foo/./bar/../baz")),
            PathBuf::from("/tmp/foo/baz")
        );
        assert_eq!(
            normalize_lexical_path(Path::new("/tmp/foo/../../etc/passwd")),
            PathBuf::from("/etc/passwd")
        );
        assert_eq!(
            normalize_lexical_path(Path::new("/a/b/../../../c")),
            PathBuf::from("/c")
        );
        assert_eq!(normalize_lexical_path(Path::new("/")), PathBuf::from("/"));
        // Relative stays relative (no cwd resolution): leading `..`
        // components that would escape the start are preserved.
        assert_eq!(
            normalize_lexical_path(Path::new("a/./b/../c")),
            PathBuf::from("a/c")
        );
        assert_eq!(
            normalize_lexical_path(Path::new("./a")),
            PathBuf::from("a")
        );
        assert_eq!(
            normalize_lexical_path(Path::new("../a")),
            PathBuf::from("../a")
        );
        assert_eq!(
            normalize_lexical_path(Path::new("a/../../b")),
            PathBuf::from("../b")
        );
        assert_eq!(normalize_lexical_path(Path::new("")), PathBuf::new());
    }

    #[test]
    fn path_guard_allows_paths_inside_an_allowed_root() {
        // Two roots; the second also proves roots are normalized
        // before matching (`/./` and `..` inside the root itself).
        let guard = McpPathGuard {
            allowed_roots: vec![
                PathBuf::from("/tmp/foo"),
                PathBuf::from("/srv/./media/../media"),
            ],
        };
        // The root itself and paths under it are within the root.
        assert_eq!(
            resolve_guarded_path(&guard, Path::new("/tmp/foo")),
            Ok(PathBuf::from("/tmp/foo"))
        );
        // Internal `.`/`..` that stays inside resolves to the
        // normalized path.
        assert_eq!(
            resolve_guarded_path(&guard, Path::new("/tmp/foo/sub/../clip.mp4")),
            Ok(PathBuf::from("/tmp/foo/clip.mp4"))
        );
        assert_eq!(
            resolve_guarded_path(&guard, Path::new("/tmp/foo/./clip.mp4")),
            Ok(PathBuf::from("/tmp/foo/clip.mp4"))
        );
        // Second root matches too, via the `McpPathGuard::resolve`
        // delegation.
        assert_eq!(
            guard.resolve(Path::new("/srv/media/clips/clip.mp4")),
            Ok(PathBuf::from("/srv/media/clips/clip.mp4"))
        );
    }

    #[test]
    fn path_guard_rejects_outside_escape_relative_and_string_prefix() {
        let guard = McpPathGuard::new(vec![PathBuf::from("/tmp/foo")]);

        // Outside the root, a `..` escape out of it, and the
        // prefix-not-substring cases (`/tmp/foo` root vs `/tmp/foobar`
        // / `/tmp/foo2` candidates, which share a string prefix but no
        // component prefix) are all denied as outside.
        for candidate in [
            "/tmp/other/clip.mp4",
            "/tmp/foo/../../etc/passwd",
            "/tmp/foo/../secret",
            "/tmp/foobar/clip.mp4",
            "/tmp/foo2",
            "/etc/passwd",
            "/",
        ] {
            let error = resolve_guarded_path(&guard, Path::new(candidate))
                .expect_err(candidate);
            assert!(
                error.contains("outside all allowed roots"),
                "{candidate}: {error}"
            );
        }

        // Relative candidates are rejected outright (no cwd guessing),
        // including empty.
        for candidate in [
            "tmp/foo/clip.mp4",
            "./clip.mp4",
            "clip.mp4",
            "../foo/clip.mp4",
            "",
        ] {
            let error = resolve_guarded_path(&guard, Path::new(candidate))
                .expect_err(candidate);
            assert!(error.contains("must be absolute"), "{candidate}: {error}");
        }
    }

    #[test]
    fn path_guard_empty_roots_denies_all_and_relative_roots_never_match() {
        // Fail-closed default in every construction form, including a
        // default/`new` state wired with the deny-all guard.
        for guard in [
            McpPathGuard::default(),
            McpPathGuard { allowed_roots: vec![] },
            McpPathGuard::new(vec![]),
        ] {
            let error = resolve_guarded_path(&guard, Path::new("/tmp/foo/clip.mp4"))
                .expect_err("empty roots must deny even an absolute path");
            assert!(error.contains("no allowed roots"), "{error}");
        }
        assert!(NativeMcpState::default()
            .guard_path(Path::new("/tmp/foo/clip.mp4"))
            .is_err());
        assert!(sample_state()
            .guard_path(Path::new("/tmp/foo/clip.mp4"))
            .is_err());

        // A relative root is never resolved against the cwd, so it
        // cannot admit anything (fail-closed skip).
        let relative_root = McpPathGuard::new(vec![PathBuf::from("tmp/foo")]);
        assert!(relative_root
            .resolve(Path::new("/tmp/foo/clip.mp4"))
            .is_err());
    }

    #[test]
    fn native_mcp_state_with_allowed_roots_builder_and_guard_path() {
        // Builder form: chaining off `Default` before any `Arc` wrap.
        // The T1348 default tool set is untouched (the guard adds no
        // tool and removes none).
        let mut state =
            NativeMcpState::default().with_allowed_roots([PathBuf::from("/tmp/foo")]);
        assert_eq!(state.tools.len(), 18);
        assert_eq!(
            state.path_guard,
            McpPathGuard::new(vec![PathBuf::from("/tmp/foo")])
        );
        assert_eq!(
            state.guard_path(Path::new("/tmp/foo/./clip.mp4")),
            Ok(PathBuf::from("/tmp/foo/clip.mp4"))
        );
        assert!(state.guard_path(Path::new("/tmp/secret")).is_err());
        assert!(state.guard_path(Path::new("clip.mp4")).is_err());

        // The builder replaces the roots rather than appending.
        state = state.with_allowed_roots(vec![PathBuf::from("/tmp/bar")]);
        assert!(state.guard_path(Path::new("/tmp/foo/clip.mp4")).is_err());
        assert!(state.guard_path(Path::new("/tmp/bar/clip.mp4")).is_ok());

        // Direct assignment to the pub field (the app-side form, under
        // the lock) works the same.
        state.path_guard.allowed_roots = vec![PathBuf::from("/tmp/baz")];
        assert!(state.guard_path(Path::new("/tmp/baz/clip.mp4")).is_ok());
        assert!(state.guard_path(Path::new("/tmp/bar/clip.mp4")).is_err());
    }

    #[test]
    fn set_allowed_roots_replaces_live_and_empty_denies_all() {
        // Live setter (T2239): the app copies settings roots into
        // the running state under the lock; replacing works in
        // place and an empty replacement restores deny-all.
        let mut state = sample_state();
        assert!(state.guard_path(Path::new("/tmp/foo/clip.mp4")).is_err());

        state.set_allowed_roots([PathBuf::from("/tmp/foo")]);
        assert!(state.guard_path(Path::new("/tmp/foo/clip.mp4")).is_ok());
        assert!(state.guard_path(Path::new("/tmp/secret/clip.mp4")).is_err());

        state.set_allowed_roots(vec![PathBuf::from("/tmp/bar")]);
        assert!(state.guard_path(Path::new("/tmp/foo/clip.mp4")).is_err());
        assert!(state.guard_path(Path::new("/tmp/bar/clip.mp4")).is_ok());

        state.set_allowed_roots(Vec::<PathBuf>::new());
        assert_eq!(state.path_guard, McpPathGuard::default());
        assert!(state.guard_path(Path::new("/tmp/bar/clip.mp4")).is_err());
    }

    #[test]
    fn call_tool_path_argument_denied_blocks_and_queues_nothing_allowed_passes() {
        // T2239 enforcement: a supplied path-shaped argument is
        // guarded pre-dispatch in `call_tool`. No current tool
        // consumes a path, so the guard is exercised on `seek`
        // (path smuggled alongside its numeric argument): denied
        // roots -> PATH_NOT_ALLOWED tool error, nothing enqueued
        // on the sink; an allowed root passes and queues as usual.
        let guarded = NativeMcpState {
            path_guard: McpPathGuard::new(vec![PathBuf::from("/tmp/foo")]),
            ..sample_state()
        };
        let live = Mutex::new(guarded.clone());

        let denied = call_tool(
            &guarded,
            "seek",
            &json!({"time_sec": 1.0, "path": "/tmp/secret/clip.mp4"}),
            Some(&live), &McpTransportMode::Local,
        );
        assert_eq!(denied["isError"], json!(true));
        assert_eq!(
            denied["structuredContent"]["error"]["code"],
            json!("PATH_NOT_ALLOWED")
        );
        let message = denied["structuredContent"]["error"]["message"]
            .as_str()
            .expect("error message");
        assert!(message.contains("outside all allowed roots"), "{message}");
        assert!(lock(&live).pending.is_empty(), "denied path must not enqueue");

        // A `..` escape out of an allowed root is denied the same way.
        let escape = call_tool(
            &guarded,
            "seek",
            &json!({"time_sec": 1.0, "output_path": "/tmp/foo/../secret/clip.mp4"}),
            Some(&live), &McpTransportMode::Local,
        );
        assert_eq!(
            escape["structuredContent"]["error"]["code"],
            json!("PATH_NOT_ALLOWED")
        );
        assert!(lock(&live).pending.is_empty());

        let allowed = call_tool(
            &guarded,
            "seek",
            &json!({"time_sec": 2.0, "path": "/tmp/foo/clip.mp4"}),
            Some(&live), &McpTransportMode::Local,
        );
        assert_eq!(allowed["isError"], json!(false));
        assert_eq!(allowed["structuredContent"]["queued"], json!(true));
        assert_eq!(
            lock(&live).pending[0],
            PendingAction::Seek { position_sec: 2.0 }
        );
    }

    #[test]
    fn call_tool_empty_roots_denies_any_path_argument_but_path_less_calls_pass() {
        // Empty-roots semantics are deny-all (the settings default
        // `mcp_allowed_roots: []` copied into a default guard): any
        // supplied path argument is blocked, while path-less calls
        // — every current tool as documented, including read-only
        // `get_timeline_summary` and mutating `delete_clip` — are
        // unaffected by the path guard.
        let state = sample_state();
        assert!(state.path_guard.allowed_roots.is_empty());
        let live = Mutex::new(state.clone());

        let denied = call_tool(
            &state,
            "delete_clip",
            &json!({"index": 0, "path": "/tmp/foo/clip.mp4"}),
            Some(&live), &McpTransportMode::Local,
        );
        assert_eq!(
            denied["structuredContent"]["error"]["code"],
            json!("PATH_NOT_ALLOWED")
        );
        let message = denied["structuredContent"]["error"]["message"]
            .as_str()
            .expect("error message");
        assert!(message.contains("no allowed roots"), "{message}");
        assert!(lock(&live).pending.is_empty(), "denied path must not enqueue");

        let summary = call_tool(&state, "get_timeline_summary", &json!({}), None, &McpTransportMode::Local);
        assert_eq!(summary["isError"], json!(false));

        let deleted = call_tool(&state, "delete_clip", &json!({"index": 0}), Some(&live), &McpTransportMode::Local);
        assert_eq!(deleted["isError"], json!(false));
        assert_eq!(deleted["structuredContent"]["queued"], json!(true));
        assert_eq!(
            lock(&live).pending[0],
            PendingAction::DeleteClip { index: 0 }
        );
    }

    /// State for stdio tests: the sample snapshot (playhead 12.5 of
    /// 30.0) carrying the real default tool registry, so `tools/list`
    /// and `tools/call seek` exercise the production tool set.
    fn stdio_state() -> NativeMcpState {
        NativeMcpState {
            tools: default_tools(),
            ..sample_state()
        }
    }

    /// Drive `run_stdio_reader` over an in-memory `Cursor` (no real
    /// stdin/stdout): returns the processed count plus each output
    /// line parsed back into a `Value` (one value per response line).
    fn run_stdio(input: &str, state: &NativeMcpState) -> (usize, Vec<Value>) {
        let reader = std::io::Cursor::new(input.as_bytes());
        let mut writer: Vec<u8> = Vec::new();
        let processed = run_stdio_reader(reader, &mut writer, state).expect("stdio reader runs");
        let text = String::from_utf8(writer).expect("stdio output is UTF-8");
        let responses = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                serde_json::from_str(line).expect("each stdio output line is one JSON value")
            })
            .collect();
        (processed, responses)
    }

    #[test]
    fn stdio_tools_list_line_echoes_id_and_lists_default_tools() {
        let state = stdio_state();
        let input = format!(
            "{}\n",
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
        );
        let (processed, responses) = run_stdio(&input, &state);
        assert_eq!(processed, 1);
        assert_eq!(responses.len(), 1);
        let reply = &responses[0];
        assert_eq!(reply["jsonrpc"], json!("2.0"));
        assert_eq!(reply["id"], json!(1));
        assert!(reply.get("error").is_none(), "reply: {reply}");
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
                "seek",
                "get_project_info",
                "get_playback_state",
                "list_pending_actions",
                "select_clip",
                "list_clips",
                "get_clip",
                "get_timeline_summary",
                "delete_clip",
                "trim_clip",
                "split_clip",
                "get_capabilities",
                "list_transitions",
                "get_export_options",
                "get_mcp_endpoint_status"
            ]
        );
        // The shared per-tool schema rides along over stdio too.
        let seek = tools
            .iter()
            .find(|tool| tool["name"] == json!("seek"))
            .expect("seek listed");
        assert_eq!(seek["inputSchema"]["required"], json!(["time_sec"]));
    }

    #[test]
    fn stdio_ping_line_replies_empty_result_without_trailing_newline() {
        // No trailing newline on the final line: `BufRead::lines`
        // still yields it, and a string id is echoed verbatim.
        let state = stdio_state();
        let input = json!({"jsonrpc": "2.0", "id": "p-1", "method": "ping"}).to_string();
        let (processed, responses) = run_stdio(&input, &state);
        assert_eq!(processed, 1);
        assert_eq!(responses, vec![json!({"jsonrpc": "2.0", "id": "p-1", "result": {}})]);
    }

    #[test]
    fn stdio_tools_call_seek_clamps_and_reports_snapshot_only_queueing() {
        // `run_stdio_reader` takes a borrowed snapshot with no live
        // pending sink, so seek dispatches through the shared
        // `call_tool` logic but honestly reports queued:false.
        let state = stdio_state(); // playhead 12.5, duration 30.0
        let seek_line = |id: u32, arguments: Value| {
            json!({
                "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": {"name": "seek", "arguments": arguments},
            })
            .to_string()
        };
        let input = format!(
            "{}\n{}\n",
            seek_line(2, json!({"time_sec": 999.0})),
            seek_line(3, json!({"time_sec": 20.0})),
        );
        let (processed, responses) = run_stdio(&input, &state);
        assert_eq!(processed, 2);
        assert_eq!(responses.len(), 2);

        assert_eq!(responses[0]["id"], json!(2));
        let clamped = &responses[0]["result"];
        assert_eq!(clamped["isError"], json!(false));
        let structured = &clamped["structuredContent"];
        assert_eq!(structured["requestedSec"], json!(999.0));
        assert_eq!(structured["targetSec"], json!(30.0));
        assert_eq!(structured["clamped"], json!(true));
        assert_eq!(structured["applied"], json!(false));
        assert_eq!(structured["queued"], json!(false));
        assert_eq!(structured["pendingActions"], json!(0));

        assert_eq!(responses[1]["id"], json!(3));
        let in_range = &responses[1]["result"]["structuredContent"];
        assert_eq!(in_range["targetSec"], json!(20.0));
        assert_eq!(in_range["clamped"], json!(false));
        assert_eq!(in_range["queued"], json!(false));

        // Snapshot-only: nothing was (or could be) queued.
        assert!(state.pending.is_empty());
        assert_eq!(state.playhead_sec, 12.5);
    }

    #[test]
    fn stdio_malformed_line_is_parse_error_with_null_id_and_processing_continues() {
        let state = stdio_state();
        let ping = |id: u32| json!({"jsonrpc": "2.0", "id": id, "method": "ping"}).to_string();
        let input = format!("{}\n{{not json\n{}\n", ping(1), ping(3));
        let (processed, responses) = run_stdio(&input, &state);
        assert_eq!(processed, 3);
        assert_eq!(responses.len(), 3);

        assert_eq!(responses[0], json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
        // Same parse-error shape as the HTTP handler: id null, -32700.
        let error_reply = &responses[1];
        assert_eq!(error_reply["jsonrpc"], json!("2.0"));
        assert_eq!(error_reply["id"], Value::Null);
        assert_eq!(error_reply["error"]["code"], json!(-32700));
        let message = error_reply["error"]["message"]
            .as_str()
            .expect("parse error message");
        assert!(!message.is_empty(), "parse error message: {message}");
        assert!(error_reply.get("result").is_none(), "reply: {error_reply}");
        // The malformed line does not poison the stream.
        assert_eq!(responses[2], json!({"jsonrpc": "2.0", "id": 3, "result": {}}));
    }

    #[test]
    fn stdio_blank_lines_skipped_and_notifications_produce_no_output() {
        let state = stdio_state();
        let notification =
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string();
        let ping_no_id = json!({"jsonrpc": "2.0", "method": "ping"}).to_string();
        let ping = json!({"jsonrpc": "2.0", "id": 7, "method": "ping"}).to_string();
        let input = format!("\n   \n{notification}\n{ping_no_id}\n\n{ping}\n");
        let (processed, responses) = run_stdio(&input, &state);
        // Non-empty lines only: notification + id-less ping + ping.
        assert_eq!(processed, 3);
        // Notifications (no id) write nothing; only the ping replies.
        assert_eq!(responses, vec![json!({"jsonrpc": "2.0", "id": 7, "result": {}})]);

        // A notification on its own: counted as processed, no output.
        let (processed, responses) = run_stdio(&format!("{notification}\n"), &state);
        assert_eq!(processed, 1);
        assert!(responses.is_empty());
    }

    #[test]
    fn endpoint_url_shape() {
        assert_eq!(endpoint_url(43123), "http://127.0.0.1:43123/mcp");
    }

    #[test]
    fn parse_mcp_endpoint_accepts_writer_shape_and_field_fallbacks() {
        // The exact shape `write_endpoint_file_to` emits.
        let token = "a".repeat(64);
        let writer_shape = json!({
            "url": endpoint_url(43123),
            "port": 43123,
            "token": token,
        })
        .to_string();
        assert_eq!(
            parse_mcp_endpoint(&writer_shape),
            Some(McpEndpoint {
                base_url: endpoint_url(43123),
                port: 43123,
                token: Some(token.clone()),
            })
        );

        // `url` only: port comes from the URL, token is absent.
        let url_only = json!({"url": "http://localhost:9000/mcp"}).to_string();
        assert_eq!(
            parse_mcp_endpoint(&url_only),
            Some(McpEndpoint {
                base_url: "http://localhost:9000/mcp".to_string(),
                port: 9000,
                token: None,
            })
        );

        // `port` only: base_url is synthesized with `endpoint_url`.
        let port_only = json!({"port": 43124, "token": token}).to_string();
        assert_eq!(
            parse_mcp_endpoint(&port_only),
            Some(McpEndpoint {
                base_url: endpoint_url(43124),
                port: 43124,
                token: Some(token),
            })
        );

        // Bare host:port (no path) and a whitespace-padded token value
        // are accepted (the token is stored trimmed).
        let bare = r#"{"url":"http://127.0.0.1:43125","token":"  padded  "}"#;
        assert_eq!(
            parse_mcp_endpoint(bare),
            Some(McpEndpoint {
                base_url: "http://127.0.0.1:43125".to_string(),
                port: 43125,
                token: Some("padded".to_string()),
            })
        );
    }

    #[test]
    fn parse_mcp_endpoint_rejects_malformed_descriptors() {
        let cases: Vec<String> = vec![
            // Not JSON / not an object / nothing usable.
            String::new(),
            "not json".to_string(),
            "[]".to_string(),
            "123".to_string(),
            "{}".to_string(),
            json!({"token": "abc"}).to_string(),
            // `url` present but unusable.
            json!({"url": 43123}).to_string(),
            json!({"url": ""}).to_string(),
            json!({"url": "   "}).to_string(),
            json!({"url": "http://127.0.0.1:43123/mcp extra"}).to_string(),
            // Non-loopback / non-HTTP / bad-port URLs: a poisoned file
            // must not point future proxying off-loopback.
            json!({"url": "http://192.168.1.5:43123/mcp"}).to_string(),
            json!({"url": "https://127.0.0.1:43123/mcp"}).to_string(),
            json!({"url": "http://127.0.0.1:0/mcp"}).to_string(),
            json!({"url": "http://127.0.0.1:70000/mcp"}).to_string(),
            json!({"url": "http://127.0.0.1:43123.evil.test/mcp"}).to_string(),
            json!({"url": "http://127.0.0.1/mcp"}).to_string(),
            // `port` present but invalid (0, out of range, negative,
            // stringly-typed) or disagreeing with `url`.
            json!({"port": 0}).to_string(),
            json!({"port": 65536}).to_string(),
            json!({"port": -1}).to_string(),
            json!({"port": "43123"}).to_string(),
            json!({"url": endpoint_url(43124), "port": 43123}).to_string(),
            // Token present but empty/whitespace/non-string: the whole
            // descriptor is malformed, never partially accepted.
            json!({"url": endpoint_url(43123), "token": ""}).to_string(),
            json!({"url": endpoint_url(43123), "token": "   "}).to_string(),
            json!({"url": endpoint_url(43123), "token": 42}).to_string(),
        ];
        for case in &cases {
            assert_eq!(
                parse_mcp_endpoint(case),
                None,
                "malformed descriptor must parse to None: {case}"
            );
        }
    }

    #[test]
    fn discover_mcp_endpoint_at_missing_malformed_and_roundtrip() {
        let unique = format!(
            "openreel-mcp-discover-{}-{}",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp dir");
        let endpoint = dir.join("mcp-endpoint.json");

        // Missing file -> None (the no-GUI-running discovery outcome).
        assert_eq!(discover_mcp_endpoint_at(&endpoint), None);
        assert_eq!(discover_mcp_endpoint_at(&dir.join("absent-endpoint.json")), None);

        // Roundtrip through the real atomic writer.
        let token = "b".repeat(64);
        write_endpoint_file_to(&endpoint, 43123, &token);
        assert_eq!(
            discover_mcp_endpoint_at(&endpoint),
            Some(McpEndpoint {
                base_url: endpoint_url(43123),
                port: 43123,
                token: Some(token),
            })
        );

        // Malformed on-disk contents -> None, never a partial success.
        fs::write(&endpoint, "not json").expect("write malformed endpoint");
        assert_eq!(discover_mcp_endpoint_at(&endpoint), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn endpoint_writer_creates_nested_parent_and_roundtrips_with_state() {
        let unique = format!(
            "openreel-mcp-writer-{}-{}",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = env::temp_dir().join(unique);
        // Neither `nested` nor `deep` exists: the writer must create
        // the parent chain (the bare/empty-parent case is covered by
        // `endpoint_tmp_path` on a bare filename below, without
        // touching the process working directory).
        let endpoint = dir.join("nested").join("deep").join("mcp-endpoint.json");
        assert_eq!(
            discover_mcp_endpoint_at_with_state(&endpoint),
            (None, "missing")
        );

        // Temp names are unique per write and share the endpoint's
        // directory (same-filesystem rename), even for a bare name.
        let tmp1 = endpoint_tmp_path(&endpoint);
        let tmp2 = endpoint_tmp_path(&endpoint);
        assert_ne!(tmp1, tmp2);
        assert_eq!(tmp1.parent(), endpoint.parent());
        assert!(
            tmp1.file_name()
                .expect("tmp file name")
                .to_string_lossy()
                .starts_with("mcp-endpoint.json."),
                "{tmp1:?}"
        );
        let bare_tmp = endpoint_tmp_path(Path::new("mcp-endpoint.json"));
        assert_eq!(bare_tmp.parent(), Some(Path::new("")));

        let token = "c".repeat(64);
        write_endpoint_file_to(&endpoint, 43123, &token);
        let expected = McpEndpoint {
            base_url: endpoint_url(43123),
            port: 43123,
            token: Some(token),
        };
        assert_eq!(
            discover_mcp_endpoint_at(&endpoint),
            Some(expected.clone())
        );
        assert_eq!(
            discover_mcp_endpoint_at_with_state(&endpoint),
            (Some(expected), "valid")
        );
        // The atomic rename leaves no temp file stranded.
        let names: Vec<String> = fs::read_dir(endpoint.parent().expect("parent"))
            .expect("read endpoint dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["mcp-endpoint.json".to_string()]);

        // A second write replaces the first (rotation / restart).
        let fresh_token = "d".repeat(64);
        write_endpoint_file_to(&endpoint, 43124, &fresh_token);
        assert_eq!(
            discover_mcp_endpoint_at(&endpoint),
            Some(McpEndpoint {
                base_url: endpoint_url(43124),
                port: 43124,
                token: Some(fresh_token),
            })
        );

        // Stale on-disk states stay distinct for the status tool.
        fs::write(&endpoint, "not json").expect("write malformed endpoint");
        assert_eq!(
            discover_mcp_endpoint_at_with_state(&endpoint),
            (None, "malformed")
        );
        fs::remove_file(&endpoint).expect("remove endpoint");
        assert_eq!(
            discover_mcp_endpoint_at_with_state(&endpoint),
            (None, "missing")
        );
        // A directory where the file should be: read fails (not
        // NotFound), reported distinctly instead of as missing.
        assert_eq!(
            discover_mcp_endpoint_at_with_state(&dir),
            (None, "unreadable")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_mcp_endpoint_status_value_distinguishes_stale_from_this_host() {
        let unique = format!(
            "openreel-mcp-local-status-{}-{}",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp dir");
        let endpoint = dir.join("mcp-endpoint.json");
        let host_token = "e".repeat(64);
        let stale_token = "0".repeat(64);
        let mut state = NativeMcpState::default();
        state.running = true;
        state.port = Some(43123);
        state.token = host_token.clone();
        state.endpoint_path = Some(endpoint.clone());

        // File this host just wrote: valid and describes this host.
        write_endpoint_file_to(&endpoint, 43123, &host_token);
        let (found, file_state) = discover_mcp_endpoint_at_with_state(&endpoint);
        let current =
            local_mcp_endpoint_status_value(&state, found.as_ref(), file_state, &endpoint);
        assert_eq!(current["endpointFileState"], json!("valid"));
        assert_eq!(current["hostRunning"], json!(true));
        assert_eq!(current["hostPort"], json!(43123));
        assert_eq!(current["endpointDescribesThisHost"], json!(true));
        assert_eq!(current["discoveredEndpointFound"], json!(true));
        assert_eq!(current["discoveredEndpointPort"], json!(43123));
        assert_eq!(current["discoveredTokenPresent"], json!(true));
        assert!(!current.to_string().contains(host_token.as_str()), "token leaked: {current}");
        assert!(current.get("token").is_none(), "token field leaked: {current}");

        // Stale-but-valid file (dead previous run / another instance):
        // still parsed, but honestly NOT this host, while this host's
        // own running/port fields stay truthful.
        write_endpoint_file_to(&endpoint, 43124, &stale_token);
        let (found, file_state) = discover_mcp_endpoint_at_with_state(&endpoint);
        let stale = local_mcp_endpoint_status_value(&state, found.as_ref(), file_state, &endpoint);
        assert_eq!(stale["endpointFileState"], json!("valid"));
        assert_eq!(stale["hostRunning"], json!(true));
        assert_eq!(stale["hostPort"], json!(43123));
        assert_eq!(stale["endpointDescribesThisHost"], json!(false));
        assert_eq!(stale["discoveredEndpointPort"], json!(43124));
        assert!(!stale.to_string().contains(stale_token.as_str()), "token leaked: {stale}");
        assert!(!stale.to_string().contains(host_token.as_str()), "token leaked: {stale}");

        // Malformed and missing files are distinct, never "this host".
        fs::write(&endpoint, "{truncated").expect("write malformed endpoint");
        let (found, file_state) = discover_mcp_endpoint_at_with_state(&endpoint);
        let malformed =
            local_mcp_endpoint_status_value(&state, found.as_ref(), file_state, &endpoint);
        assert_eq!(malformed["endpointFileState"], json!("malformed"));
        assert_eq!(malformed["discoveredEndpointFound"], json!(false));
        assert_eq!(malformed["endpointDescribesThisHost"], json!(false));
        assert_eq!(malformed["hostRunning"], json!(true));

        fs::remove_file(&endpoint).expect("remove endpoint");
        let (found, file_state) = discover_mcp_endpoint_at_with_state(&endpoint);
        let missing =
            local_mcp_endpoint_status_value(&state, found.as_ref(), file_state, &endpoint);
        assert_eq!(missing["endpointFileState"], json!("missing"));
        assert_eq!(missing["endpointDescribesThisHost"], json!(false));

        // Shutdown gate (mirrors `mcp_server_status`): even a matching
        // file does not describe a host that is shutting down.
        write_endpoint_file_to(&endpoint, 43123, &host_token);
        state.shutdown.store(true, Ordering::Relaxed);
        let (found, file_state) = discover_mcp_endpoint_at_with_state(&endpoint);
        let stopped =
            local_mcp_endpoint_status_value(&state, found.as_ref(), file_state, &endpoint);
        assert_eq!(stopped["endpointFileState"], json!("valid"));
        assert_eq!(stopped["hostRunning"], json!(false));
        assert_eq!(stopped["hostPort"], Value::Null);
        assert_eq!(stopped["endpointDescribesThisHost"], json!(false));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn get_mcp_endpoint_status_tool_reports_recorded_path_and_stale_mismatch() {
        // End-to-end through `call_tool` (Local): the recorded
        // `state.endpoint_path` (the file `start_native_mcp` wrote)
        // is authoritative — the process env is never consulted for
        // a started host, so this temp path must be the one reported.
        let unique = format!(
            "openreel-mcp-tool-status-{}-{}",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp dir");
        let endpoint = dir.join("mcp-endpoint.json");
        let host_token = "a".repeat(64);
        let stale_token = "1".repeat(64);
        let mut state = NativeMcpState::default();
        state.running = true;
        state.port = Some(43123);
        state.token = host_token.clone();
        state.endpoint_path = Some(endpoint.clone());

        write_endpoint_file_to(&endpoint, 43123, &host_token);
        let result = call_tool(
            &state,
            "get_mcp_endpoint_status",
            &json!({}),
            None,
            &McpTransportMode::Local,
        );
        assert_eq!(result["isError"], json!(false), "{result}");
        let structured = &result["structuredContent"];
        assert_eq!(
            structured["endpointFilePath"],
            json!(endpoint.display().to_string())
        );
        assert_eq!(structured["endpointFileState"], json!("valid"));
        assert_eq!(structured["hostRunning"], json!(true));
        assert_eq!(structured["hostPort"], json!(43123));
        assert_eq!(structured["endpointDescribesThisHost"], json!(true));
        assert_eq!(structured["proxyingEnabled"], json!(false));
        assert!(!structured.to_string().contains(host_token.as_str()), "token leaked: {structured}");
        assert!(state.pending.is_empty());

        // Stale file from a dead previous run: valid, but reported
        // as a mismatch with this (still running) host.
        write_endpoint_file_to(&endpoint, 43999, &stale_token);
        let result = call_tool(
            &state,
            "get_mcp_endpoint_status",
            &json!({}),
            None,
            &McpTransportMode::Local,
        );
        let structured = &result["structuredContent"];
        assert_eq!(structured["endpointFileState"], json!("valid"));
        assert_eq!(structured["endpointDescribesThisHost"], json!(false));
        assert_eq!(structured["discoveredEndpointPort"], json!(43999));
        assert_eq!(structured["hostPort"], json!(43123));
        assert_eq!(structured["hostRunning"], json!(true));

        // Garbage left by a crashed run: malformed, never overwritten
        // or hidden by the status read.
        fs::write(&endpoint, "garbage").expect("write malformed endpoint");
        let result = call_tool(
            &state,
            "get_mcp_endpoint_status",
            &json!({}),
            None,
            &McpTransportMode::Local,
        );
        let structured = &result["structuredContent"];
        assert_eq!(structured["endpointFileState"], json!("malformed"));
        assert_eq!(structured["discoveredEndpointFound"], json!(false));
        assert_eq!(structured["endpointDescribesThisHost"], json!(false));
        assert!(state.pending.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_endpoint_status_value_is_redacted_and_honest_about_no_proxying() {
        let token = "super-secret-token-value";
        let endpoint = McpEndpoint {
            base_url: endpoint_url(43123),
            port: 43123,
            token: Some(token.to_string()),
        };
        let path = PathBuf::from("mcp-endpoint.json");

        let found = mcp_endpoint_status_value(Some(&endpoint), &path);
        assert_eq!(found["endpointFilePath"], json!("mcp-endpoint.json"));
        assert_eq!(found["discoveredEndpointFound"], json!(true));
        assert_eq!(found["discoveredEndpointBaseUrl"], json!(endpoint_url(43123)));
        assert_eq!(found["discoveredEndpointPort"], json!(43123));
        assert_eq!(found["discoveredTokenPresent"], json!(true));
        assert_eq!(found["proxyingEnabled"], json!(false));
        assert_eq!(found["servingMode"], json!("snapshot"));
        // The token value (and any token field) never leaks.
        assert!(!found.to_string().contains(token), "token leaked: {found}");
        assert!(found.get("token").is_none(), "token field leaked: {found}");

        let missing = mcp_endpoint_status_value(None, &path);
        assert_eq!(missing["discoveredEndpointFound"], json!(false));
        assert_eq!(missing["discoveredEndpointBaseUrl"], Value::Null);
        assert_eq!(missing["discoveredEndpointPort"], Value::Null);
        assert_eq!(missing["discoveredTokenPresent"], json!(false));
        assert_eq!(missing["proxyingEnabled"], json!(false));
        assert_eq!(missing["servingMode"], json!("snapshot"));
    }

    #[test]
    fn stdio_startup_endpoint_log_line_reports_outcome_without_token() {
        let token = "super-secret-token-value";
        let endpoint = McpEndpoint {
            base_url: endpoint_url(43123),
            port: 43123,
            token: Some(token.to_string()),
        };
        let path = PathBuf::from("mcp-endpoint.json");

        let proxy = McpTransportMode::StdioProxy {
            endpoint: endpoint.clone(),
            endpoint_path: path.clone(),
        };
        let found = stdio_startup_endpoint_log_line(&proxy, &path);
        assert!(found.contains(&endpoint_url(43123)), "found line: {found}");
        assert!(found.contains("proxying"), "found line: {found}");
        assert!(!found.contains(token), "token leaked into log line: {found}");

        let missing =
            stdio_startup_endpoint_log_line(&McpTransportMode::Local, &path);
        assert!(
            missing.contains("no proxy endpoint in use"),
            "missing line: {missing}"
        );
        assert!(missing.contains("snapshot-only"), "missing line: {missing}");
    }

    #[test]
    fn get_mcp_endpoint_status_tool_is_readonly_redacted_and_never_gated() {
        // Registry: READ_ONLY annotations, not mutating, so the
        // confirmation policy never gates it (T2628-style read-only
        // precedent: only MUTATING_MCP_TOOLS require confirmation).
        let tool = default_tools()
            .into_iter()
            .find(|tool| tool.name == "get_mcp_endpoint_status")
            .expect("get_mcp_endpoint_status must be a default tool");
        assert_eq!(tool.annotations, NativeToolAnnotations::READ_ONLY);
        assert!(!is_mutating_mcp_tool("get_mcp_endpoint_status"));
        assert!(!mcp_tool_requires_confirmation(
            McpConfirmationPolicy::ConfirmMutations,
            "get_mcp_endpoint_status"
        ));

        // Dispatch under ConfirmMutations still answers, queues
        // nothing, and never reports proxying or a token value. The
        // found/not-found fields depend on the real endpoint file, so
        // only their types and the invariant fields are asserted.
        let state = NativeMcpState::default()
            .with_confirmation_policy(McpConfirmationPolicy::ConfirmMutations);
        let result = call_tool(&state, "get_mcp_endpoint_status", &json!({}), None, &McpTransportMode::Local);
        assert_eq!(result["isError"], json!(false), "{result}");
        let structured = &result["structuredContent"];
        assert_eq!(structured["proxyingEnabled"], json!(false));
        assert_eq!(structured["servingMode"], json!("snapshot"));
        assert!(
            structured["discoveredEndpointFound"].is_boolean(),
            "found flag must be bool: {structured}"
        );
        assert!(
            structured["discoveredTokenPresent"].is_boolean(),
            "token presence must be bool: {structured}"
        );
        assert!(structured.get("token").is_none(), "token leaked: {structured}");
        assert!(state.pending.is_empty());
    }

    #[test]
    fn status_defaults_report_not_running() {
        // Never started: not running, no port/endpoint, tool count
        // mirrors the registry, nothing served yet.
        let state = NativeMcpState::default();
        let status = mcp_server_status(&state);
        assert!(!status.running);
        assert_eq!(status.port, None);
        assert_eq!(status.endpoint_path, None);
        assert_eq!(status.tool_count, state.tools.len());
        assert_eq!(status.tool_count, 18);
        assert_eq!(status.connections_served, 0);
        assert!(!state.running);
        assert!(state.token.is_empty());
        assert!(!state.shutdown.load(Ordering::Relaxed));

        // The count tracks whatever registry the state carries.
        assert_eq!(mcp_server_status(&sample_state()).tool_count, 2);
    }

    #[test]
    fn status_reports_running_port_endpoint_and_shutdown_override() {
        let mut state = sample_state();
        state.running = true;
        state.port = Some(43123);
        state.endpoint_path =
            Some(PathBuf::from("mcp-endpoint.json"));
        let status = mcp_server_status(&state);
        assert!(status.running);
        assert_eq!(status.port, Some(43123));
        assert_eq!(
            status.endpoint_path,
            Some(PathBuf::from("mcp-endpoint.json"))
        );
        assert_eq!(status.tool_count, 2);

        // A signalled shutdown overrides a still-set `running`
        // flag, and port/endpoint stop being reported at once.
        state.shutdown.store(true, Ordering::Relaxed);
        let stopped = mcp_server_status(&state);
        assert!(!stopped.running);
        assert_eq!(stopped.port, None);
        assert_eq!(stopped.endpoint_path, None);
    }

    #[test]
    fn mcp_state_tool_count_matches_registry_len_dynamically() {
        // `sample_state` carries its own 2-tool registry.
        let state = sample_state();
        assert_eq!(mcp_state_tool_count(&state), state.tools.len());
        assert_eq!(mcp_state_tool_count(&state), 2);
        assert_eq!(
            mcp_state_tool_count(&state),
            mcp_server_status(&state).tool_count
        );

        // Default/`new` states carry `default_tools()` (14 tools):
        // assert against its length dynamically rather than
        // hard-coding the count, so registry growth stays green.
        let expected = default_tools().len();
        assert_eq!(mcp_state_tool_count(&NativeMcpState::default()), expected);
        assert_eq!(
            mcp_state_tool_count(&NativeMcpState::new("test", "welcome")),
            expected
        );
    }

    #[test]
    fn mcp_state_has_tool_matches_trimmed_registry_names() {
        let state = sample_state();
        assert!(mcp_state_has_tool(&state, "get_app_state"));
        assert!(mcp_state_has_tool(&state, "  get_app_state  "));
        assert!(mcp_state_has_tool(&state, "future_tool"));
        // A default tool absent from this state's registry is not found:
        // the lookup reads `state.tools`, not `default_tools()`.
        assert!(!mcp_state_has_tool(&state, "seek"));
        assert!(!mcp_state_has_tool(&state, "no_such_tool"));
        assert!(!mcp_state_has_tool(&state, ""));
        assert!(!mcp_state_has_tool(&state, "   "));

        // Every default tool is found (trimmed) on a default state.
        let default_state = NativeMcpState::default();
        for tool in default_tools() {
            assert!(
                mcp_state_has_tool(&default_state, &tool.name),
                "missing tool {}",
                tool.name
            );
            assert!(mcp_state_has_tool(
                &default_state,
                &format!("  {} ", tool.name)
            ));
        }
        assert_eq!(
            mcp_state_tool_count(&default_state),
            default_tools().len()
        );
    }

    #[test]
    fn stop_when_not_running_returns_false_and_running_state_stops_once() {
        let mut state = NativeMcpState::default();
        assert!(!stop_native_mcp(&mut state));
        assert!(!state.shutdown.load(Ordering::Relaxed));

        // Running state on a closed non-ephemeral port: the wakeup
        // dial gets an immediate refusal (nothing listening), which
        // stop ignores; the state transitions are what is asserted.
        // A bound-then-dropped ephemeral port raced with parallel tests
        // that bind 0 (the wakeup dial could hit a fake GUI listener
        // and steal one of its accepts; Native Check #364).
        let port = closed_loopback_port();
        state.running = true;
        state.port = Some(port);
        state.endpoint_path = Some(PathBuf::from("mcp-endpoint.json"));
        assert!(stop_native_mcp(&mut state));
        assert!(!state.running);
        assert_eq!(state.port, None);
        assert_eq!(state.endpoint_path, None);
        assert!(state.shutdown.load(Ordering::Relaxed));
        assert!(!mcp_server_status(&state).running);
        // A second stop is a no-op false.
        assert!(!stop_native_mcp(&mut state));
    }

    #[test]
    fn rotate_changes_token_and_rewrites_endpoint_file_in_temp() {
        // Stored `endpoint_path` is the injection point: pointing
        // it at a temp file exercises the rewrite without touching
        // the real `~/.openreel` endpoint or the env override.
        let unique = format!(
            "openreel-mcp-rotate-{}-{}",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp dir");
        let endpoint = dir.join("mcp-endpoint.json");

        let mut state = sample_state();
        state.token = "a".repeat(64);
        state.running = true;
        state.port = Some(43123);
        state.endpoint_path = Some(endpoint.clone());
        write_endpoint_file_to(&endpoint, 43123, &state.token);
        let old_token = state.token.clone();

        let fresh = rotate_mcp_token(&mut state);
        assert_ne!(fresh, old_token);
        assert_eq!(fresh.len(), 64);
        assert!(
            fresh
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "rotated token must be lowercase hex: {fresh}"
        );
        assert_eq!(state.token, fresh);

        let contents = fs::read_to_string(&endpoint).expect("read endpoint file");
        let parsed: Value = serde_json::from_str(&contents).expect("endpoint is JSON");
        assert_eq!(parsed["token"], json!(fresh));
        assert_eq!(parsed["port"], json!(43123));
        assert_eq!(parsed["url"], json!(endpoint_url(43123)));

        // Not running: rotation updates state only, writes nothing.
        let absent = dir.join("absent-endpoint.json");
        let mut idle = sample_state();
        idle.endpoint_path = Some(absent.clone());
        let idle_fresh = rotate_mcp_token(&mut idle);
        assert_eq!(idle.token, idle_fresh);
        assert!(!absent.exists(), "idle rotation must not write a file");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotated_token_rejects_old_and_accepts_new_over_loopback() {
        // Real `handle_connection` threads reading the token from
        // shared state per request: old token works before
        // rotation, is 401 after it, the fresh token works, and
        // only the authenticated dispatches count as served.
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test listener");
        let port = listener.local_addr().expect("listener port").port();
        let old_token = "a".repeat(64);
        let mut initial = sample_state();
        initial.token = old_token.clone();
        let live = Arc::new(Mutex::new(initial));
        let server_live = Arc::clone(&live);
        let server = thread::spawn(move || {
            for _ in 0..3 {
                let (stream, _peer) = listener.accept().expect("accept test client");
                handle_connection(stream, Arc::clone(&server_live));
            }
        });

        let before = loopback_ping(port, &old_token);
        assert!(before.starts_with("HTTP/1.1 200"), "before: {before}");

        let fresh = {
            let mut guard = lock(&live);
            rotate_mcp_token(&mut guard)
        };
        assert_ne!(fresh, old_token);

        let stale = loopback_ping(port, &old_token);
        assert!(stale.starts_with("HTTP/1.1 401"), "stale: {stale}");
        assert!(
            stale.contains("{\"error\":\"Unauthorized\"}"),
            "stale: {stale}"
        );

        let after = loopback_ping(port, &fresh);
        assert!(after.starts_with("HTTP/1.1 200"), "after: {after}");
        assert!(after.contains("\"result\":{}"), "after: {after}");

        server.join().expect("server thread");
        // Two authenticated dispatches (before + after); the 401
        // in between is not counted.
        let status = mcp_server_status(&lock(&live));
        assert_eq!(status.connections_served, 2);
    }

    #[test]
    fn stop_signals_accept_loop_to_exit_after_wakeup() {
        // The real `accept_loop` on a bound listener (no
        // `start_native_mcp`, so no real endpoint file is written):
        // a ping is served, `stop_native_mcp` then wakes the
        // blocking accept with its dummy connection and the loop
        // thread exits, dropping the listener.
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test listener");
        let port = listener.local_addr().expect("listener port").port();
        let token = "a".repeat(64);
        let mut initial = sample_state();
        initial.token = token.clone();
        initial.running = true;
        initial.port = Some(port);
        let live = Arc::new(Mutex::new(initial));
        let server_live = Arc::clone(&live);
        let server = thread::spawn(move || {
            accept_loop(
                listener,
                server_live,
                Arc::new(ConnectionSlots::new()),
            )
        });

        let response = loopback_ping(port, &token);
        assert!(response.starts_with("HTTP/1.1 200"), "response: {response}");
        assert!(mcp_server_status(&lock(&live)).running);

        {
            let mut guard = lock(&live);
            assert!(stop_native_mcp(&mut guard));
        }

        // The wakeup dial is asynchronous: allow up to ~2 s for
        // the loop to notice the flag and exit, then join.
        let deadline = Instant::now() + Duration::from_secs(2);
        while !server.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            server.is_finished(),
            "accept loop must exit after stop wakeup"
        );
        server.join().expect("accept loop thread");

        let status = mcp_server_status(&lock(&live));
        assert!(!status.running);
        assert_eq!(status.port, None);
        assert_eq!(status.connections_served, 1);
        // Listener dropped with the loop: new connects are refused.
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    #[test]
    fn confirmation_policy_defaults_to_allow_all() {
        // The enum default preserves current behavior (no gate).
        assert_eq!(
            McpConfirmationPolicy::default(),
            McpConfirmationPolicy::AllowAll
        );
        assert_eq!(
            NativeMcpState::default().confirmation_policy,
            McpConfirmationPolicy::AllowAll
        );
        assert_eq!(
            NativeMcpState::new("2.0.2", "welcome").confirmation_policy,
            McpConfirmationPolicy::AllowAll
        );
        assert_eq!(
            sample_state().confirmation_policy,
            McpConfirmationPolicy::AllowAll
        );
        // `stdio_state` spreads `sample_state`, so it inherits this.
        assert_eq!(
            stdio_state().confirmation_policy,
            McpConfirmationPolicy::AllowAll
        );
    }

    #[test]
    fn mutating_mcp_tools_are_exactly_the_enqueuing_tools() {
        // Exactly the `call_tool` branches that enqueue a
        // `PendingAction` via the pending sink (`queue_seek` /
        // `queue_select_clip` / `queue_delete_clip` / `queue_trim_clip`
        // / `queue_split_clip`) — and therefore exactly the tools the
        // confirmation gate blocks under `ConfirmMutations`; read
        // tools are excluded.
        assert_eq!(
            MUTATING_MCP_TOOLS,
            &["seek", "select_clip", "delete_clip", "trim_clip", "split_clip"]
        );

        let tools = default_tools();
        let default_names: Vec<&str> = tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        for name in MUTATING_MCP_TOOLS {
            assert!(
                default_names.contains(name),
                "{name} must be a registered default tool"
            );
            assert!(is_mutating_mcp_tool(name), "{name} is mutating");
        }
        // Names are trimmed before matching.
        assert!(is_mutating_mcp_tool("  seek  "));
        assert!(is_mutating_mcp_tool("\tselect_clip\n"));
        assert!(is_mutating_mcp_tool(" delete_clip "));
        assert!(is_mutating_mcp_tool("\ttrim_clip\n"));
        assert!(is_mutating_mcp_tool("  split_clip"));
        assert!(!is_mutating_mcp_tool(""));
        assert!(!is_mutating_mcp_tool("unknown_tool"));

        // Every read-only default tool (incl. `get_timeline_summary`
        // and the pure catalog tools) is registered but not mutating.
        for name in [
            "get_app_state",
            "get_timeline_state",
            "get_timeline_summary",
            "get_selected_clip",
            "get_project_info",
            "get_playback_state",
            "list_pending_actions",
            "list_clips",
            "get_clip",
            "get_capabilities",
            "list_transitions",
            "get_export_options",
            "get_mcp_endpoint_status",
        ] {
            assert!(
                default_names.contains(&name),
                "{name} must be a registered default tool"
            );
            assert!(!is_mutating_mcp_tool(name), "{name} is read-only");
        }
    }

    #[test]
    fn mcp_tool_requires_confirmation_matrix() {
        let read_tools = [
            "get_app_state",
            "get_timeline_state",
            "get_timeline_summary",
            "get_selected_clip",
            "get_project_info",
            "get_playback_state",
            "list_pending_actions",
            "list_clips",
            "get_clip",
            "get_capabilities",
            "list_transitions",
            "get_export_options",
            "get_mcp_endpoint_status",
        ];

        // `AllowAll` (the default): nothing ever requires confirmation.
        for name in MUTATING_MCP_TOOLS.iter().copied().chain(read_tools) {
            assert!(
                !mcp_tool_requires_confirmation(McpConfirmationPolicy::AllowAll, name),
                "{name} under AllowAll"
            );
        }
        assert!(!mcp_tool_requires_confirmation(
            McpConfirmationPolicy::AllowAll,
            " seek "
        ));
        assert!(!mcp_tool_requires_confirmation(
            McpConfirmationPolicy::AllowAll,
            "unknown_tool"
        ));

        // `ConfirmMutations`: exactly the mutating tools (trimmed).
        for name in MUTATING_MCP_TOOLS.iter().copied() {
            assert!(
                mcp_tool_requires_confirmation(
                    McpConfirmationPolicy::ConfirmMutations,
                    name
                ),
                "{name} under ConfirmMutations"
            );
        }
        assert!(mcp_tool_requires_confirmation(
            McpConfirmationPolicy::ConfirmMutations,
            "  seek\t"
        ));
        assert!(mcp_tool_requires_confirmation(
            McpConfirmationPolicy::ConfirmMutations,
            "\nselect_clip "
        ));
        for name in read_tools {
            assert!(
                !mcp_tool_requires_confirmation(
                    McpConfirmationPolicy::ConfirmMutations,
                    name
                ),
                "{name} under ConfirmMutations"
            );
        }
        assert!(!mcp_tool_requires_confirmation(
            McpConfirmationPolicy::ConfirmMutations,
            "unknown_tool"
        ));
        assert!(!mcp_tool_requires_confirmation(
            McpConfirmationPolicy::ConfirmMutations,
            ""
        ));
    }

    #[test]
    fn confirmation_policy_participates_in_state_equality() {
        // The manual `PartialEq` compares snapshot data incl. the
        // confirmation policy (like `timeline_track_count` before it).
        let mut changed = sample_state();
        changed.confirmation_policy = McpConfirmationPolicy::ConfirmMutations;
        assert_ne!(sample_state(), changed);
        let same = changed.clone();
        assert_eq!(changed, same);
    }

    #[test]
    fn confirmation_policy_builder_and_setter_override_default() {
        // Default preserved when neither builder nor setter is called.
        assert_eq!(
            NativeMcpState::default().confirmation_policy,
            McpConfirmationPolicy::AllowAll
        );
        assert_eq!(
            NativeMcpState::new("2.0.2", "welcome").confirmation_policy,
            McpConfirmationPolicy::AllowAll
        );

        // Builder overrides the default, on both `Default` and `new`,
        // and can set it back to `AllowAll`.
        assert_eq!(
            NativeMcpState::default()
                .with_confirmation_policy(McpConfirmationPolicy::ConfirmMutations)
                .confirmation_policy,
            McpConfirmationPolicy::ConfirmMutations
        );
        assert_eq!(
            NativeMcpState::new("2.0.2", "welcome")
                .with_confirmation_policy(McpConfirmationPolicy::ConfirmMutations)
                .confirmation_policy,
            McpConfirmationPolicy::ConfirmMutations
        );
        assert_eq!(
            NativeMcpState::default()
                .with_confirmation_policy(McpConfirmationPolicy::ConfirmMutations)
                .with_confirmation_policy(McpConfirmationPolicy::AllowAll)
                .confirmation_policy,
            McpConfirmationPolicy::AllowAll
        );

        // Plain setter overrides in place, and can set it back.
        let mut state = NativeMcpState::default();
        state.set_confirmation_policy(McpConfirmationPolicy::ConfirmMutations);
        assert_eq!(
            state.confirmation_policy,
            McpConfirmationPolicy::ConfirmMutations
        );
        state.set_confirmation_policy(McpConfirmationPolicy::AllowAll);
        assert_eq!(state.confirmation_policy, McpConfirmationPolicy::AllowAll);

        // Equality distinguishes states differing only by policy,
        // whether the policy came from the builder or the setter,
        // and agrees when both routes set the same policy.
        let mut via_setter = NativeMcpState::default();
        via_setter.set_confirmation_policy(McpConfirmationPolicy::ConfirmMutations);
        let via_builder = NativeMcpState::default()
            .with_confirmation_policy(McpConfirmationPolicy::ConfirmMutations);
        assert_eq!(via_builder, via_setter);
        assert_ne!(via_builder, NativeMcpState::default());
        assert_ne!(via_setter, NativeMcpState::default());
        assert_eq!(
            via_builder.with_confirmation_policy(McpConfirmationPolicy::AllowAll),
            NativeMcpState::default()
        );
    }

    // -- Stdio-proxy slice 1 tests (T2954) --------------------------------

    /// Unique temp endpoint-file path (created dir, file absent) for
    /// proxy tests: the explicit `endpoint_path` carried by
    /// `StdioProxy` is the rediscovery source, so tests never depend
    /// on the process env override racing between parallel tests.
    fn unique_temp_endpoint_path(label: &str) -> PathBuf {
        let unique = format!(
            "openreel-mcp-proxy-{label}-{}-{}",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir.join("mcp-endpoint.json")
    }

    /// A loopback port that is closed and will stay closed for this
    /// test process: low ports sit below the OS ephemeral range, so no
    /// parallel test's `bind(("127.0.0.1", 0))` can be handed the same
    /// port. (The earlier bind-0-then-drop helper raced parallel tests:
    /// a fake GUI listener could reuse the freed port, turning the
    /// connect-refused test into a forwarded request that stole one of
    /// its accepts; Native Check #364.) Probes a few low ports in case
    /// something on the runner legitimately listens on one.
    fn closed_loopback_port() -> u16 {
        for port in 1..=64u16 {
            let address = SocketAddr::from(([127, 0, 0, 1], port));
            if TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err() {
                return port;
            }
        }
        panic!("no closed low loopback port available");
    }

    /// Loopback fake-GUI thread (the `exchange_one` / accept-loop
    /// pattern above): serves exactly `accepts` connections through
    /// the real `handle_connection` against a GUI state carrying
    /// `token`, so forwarded requests queue on the GUI's live state
    /// exactly as against a real GUI host.
    fn start_fake_gui(
        accepts: usize,
        token: &str,
        gui: NativeMcpState,
    ) -> (u16, Arc<Mutex<NativeMcpState>>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake GUI");
        let port = listener.local_addr().expect("fake GUI port").port();
        let mut initial = gui;
        initial.token = token.to_string();
        initial.running = true;
        initial.port = Some(port);
        let live = Arc::new(Mutex::new(initial));
        let server_live = Arc::clone(&live);
        let server = thread::spawn(move || {
            for _ in 0..accepts {
                let (stream, _peer) = listener.accept().expect("accept proxied client");
                handle_connection(stream, Arc::clone(&server_live));
            }
        });
        (port, live, server)
    }

    fn proxy_transport_for(endpoint_path: &Path) -> (McpEndpoint, McpTransportMode) {
        let endpoint =
            discover_mcp_endpoint_at(endpoint_path).expect("endpoint file parses");
        let transport = McpTransportMode::StdioProxy {
            endpoint: endpoint.clone(),
            endpoint_path: endpoint_path.to_path_buf(),
        };
        (endpoint, transport)
    }

    fn seek_message(id: u32, sec: f64) -> Value {
        json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "seek", "arguments": {"time_sec": sec}},
        })
    }

    #[test]
    fn stdio_proxy_forwards_tools_list_and_seek_to_fake_gui() {
        // Forwarded seek queues on the FAKE GUI's live state (not the
        // stdio snapshot), and forwarded tools/list returns the GUI
        // registry (18 default tools) rather than the local snapshot's
        // 2-tool fixture registry.
        let token = "a".repeat(64);
        let (port, gui_live, server) = start_fake_gui(2, &token, stdio_state());
        let endpoint_path = unique_temp_endpoint_path("forward");
        write_endpoint_file_to(&endpoint_path, port, &token);
        let (_endpoint, transport) = proxy_transport_for(&endpoint_path);

        // Transport selection agrees with the helper the stdio reader uses.
        let local = sample_state();
        assert_eq!(
            stdio_transport_mode_for(
                &local,
                discover_mcp_endpoint_at(&endpoint_path),
                endpoint_path.clone()
            ),
            transport
        );

        let list_message = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let list_reply = handle_rpc_message(
            &list_message,
            &local,
            None,
            &transport,
        )
        .expect("forwarded tools/list replies");
        assert_eq!(list_reply["id"], json!(2));
        let tools = list_reply["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 18, "GUI registry, not local fixture: {list_reply}");
        assert!(list_reply["result"].get("proxyFallback").is_none());

        let seek = seek_message(3, 20.0);
        let reply =
            handle_rpc_message(&seek, &local, None, &transport).expect("forwarded seek replies");
        assert_eq!(reply["id"], json!(3));
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(reply["result"]["isError"], json!(false), "{reply}");
        assert_eq!(structured["queued"], json!(true), "{reply}");
        assert_eq!(structured["applied"], json!(false), "{reply}");
        assert_eq!(structured["targetSec"], json!(20.0), "{reply}");
        assert!(structured.get("proxyFallback").is_none(), "{reply}");

        server.join().expect("fake GUI thread");
        let gui = lock(&gui_live);
        assert_eq!(
            gui.pending.iter().collect::<Vec<_>>(),
            vec![&PendingAction::Seek { position_sec: 20.0 }],
            "forwarded seek must queue on the fake GUI state"
        );
        assert!(local.pending.is_empty(), "nothing queues on the stdio snapshot");
        drop(gui);
        if let Some(dir) = endpoint_path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn stdio_proxy_401_rediscovers_rotated_endpoint_and_retries_once() {
        // First POST carries the stale token from the endpoint file
        // the stdio host discovered at startup. The fake GUI rotates
        // the endpoint file to its fresh token BEFORE answering 401
        // (deterministic stand-in for a GUI `rotate_mcp_token`
        // racing the retry), so the proxy's single rediscovery reads
        // the fresh token and the retry succeeds — seek queues on the
        // GUI with no local fallback.
        let stale_token = "0".repeat(64);
        let fresh_token = "f".repeat(64);
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake GUI");
        let port = listener.local_addr().expect("fake GUI port").port();
        let mut gui_initial = stdio_state();
        gui_initial.token = fresh_token.clone();
        gui_initial.running = true;
        gui_initial.port = Some(port);
        let gui_live = Arc::new(Mutex::new(gui_initial));

        let endpoint_path = unique_temp_endpoint_path("rotate");
        write_endpoint_file_to(&endpoint_path, port, &stale_token);
        let (_endpoint, transport) = proxy_transport_for(&endpoint_path);

        let server_path = endpoint_path.clone();
        let server_token = fresh_token.clone();
        let server_live = Arc::clone(&gui_live);
        let server = thread::spawn(move || {
            // Connection 1: stale token -> rotate file, then 401.
            let (mut stream, _peer) = listener.accept().expect("accept first POST");
            let deadline = Instant::now() + Duration::from_secs(5);
            if let HeaderOutcome::Headers(headers) =
                read_http_headers(&mut stream, deadline)
            {
                let _ = read_http_body(
                    &mut stream,
                    headers.buffered_body_prefix,
                    headers.content_length,
                    deadline,
                );
            }
            write_endpoint_file_to(&server_path, port, &server_token);
            write_json(&mut stream, 401, &json!({"error": "Unauthorized"}));
            drop(stream);
            // Connection 2: rediscovered fresh token -> real dispatch.
            let (stream, _peer) = listener.accept().expect("accept retry POST");
            handle_connection(stream, server_live);
        });

        let local = stdio_state();
        let seek = seek_message(7, 20.0);
        let reply =
            handle_rpc_message(&seek, &local, None, &transport).expect("retry replies");
        assert_eq!(reply["id"], json!(7));
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(reply["result"]["isError"], json!(false), "{reply}");
        assert_eq!(structured["queued"], json!(true), "{reply}");
        assert_eq!(structured["targetSec"], json!(20.0), "{reply}");
        assert!(structured.get("proxyFallback").is_none(), "{reply}");

        server.join().expect("fake GUI thread");
        assert_eq!(
            lock(&gui_live).pending.iter().collect::<Vec<_>>(),
            vec![&PendingAction::Seek { position_sec: 20.0 }]
        );
        // The file the retry rediscovered really was the rotated one.
        assert_eq!(
            discover_mcp_endpoint_at(&endpoint_path).map(|e| e.token),
            Some(Some(fresh_token))
        );
        if let Some(dir) = endpoint_path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn stdio_proxy_connect_refused_falls_back_to_local_snapshot_with_note() {
        // Nothing listens at the discovered port: connect fails,
        // rediscovery finds the same dead endpoint, the one retry
        // fails too — the seek is then served from the LOCAL snapshot
        // (honest queued:false from snapshot-only dispatch) with the
        // proxyFallback/proxyDetail note, never a fabricated queue.
        let port = closed_loopback_port();
        let endpoint_path = unique_temp_endpoint_path("refused");
        write_endpoint_file_to(&endpoint_path, port, &"a".repeat(64));
        let (_endpoint, transport) = proxy_transport_for(&endpoint_path);

        let local = stdio_state();
        let seek = seek_message(5, 20.0);
        let reply =
            handle_rpc_message(&seek, &local, None, &transport).expect("fallback replies");
        assert_eq!(reply["id"], json!(5));
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(reply["result"]["isError"], json!(false), "{reply}");
        assert_eq!(structured["queued"], json!(false), "{reply}");
        assert_eq!(structured["applied"], json!(false), "{reply}");
        assert_eq!(structured["targetSec"], json!(20.0), "{reply}");
        assert_eq!(structured["proxyFallback"], json!(true), "{reply}");
        assert_eq!(structured["servingMode"], json!("snapshot-fallback"), "{reply}");
        let detail = structured["proxyDetail"].as_str().expect("proxyDetail");
        assert!(detail.contains("served from local snapshot"), "{detail}");
        let text = reply["result"]["content"][0]["text"].as_str().expect("text");
        assert!(text.contains("Proxy fallback:"), "{text}");
        assert!(local.pending.is_empty());
        if let Some(dir) = endpoint_path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn stdio_proxy_self_endpoint_guard_never_loops() {
        // Discovered port == this state's own running port: no proxy
        // attempt at all (plain local dispatch, no fallback note —
        // there was no failed POST), and the selection helper picks
        // Local. The same endpoint against a non-running state does
        // select StdioProxy (the guard is running+port, not port alone).
        let mut state = stdio_state();
        state.running = true;
        state.port = Some(49123);
        let endpoint = McpEndpoint {
            base_url: endpoint_url(49123),
            port: 49123,
            token: Some("a".repeat(64)),
        };
        let path = PathBuf::from("mcp-endpoint.json");
        assert_eq!(
            stdio_transport_mode_for(&state, Some(endpoint.clone()), path.clone()),
            McpTransportMode::Local
        );

        let transport = McpTransportMode::StdioProxy {
            endpoint: endpoint.clone(),
            endpoint_path: path.clone(),
        };
        let seek = seek_message(9, 20.0);
        let reply = handle_rpc_message(&seek, &state, None, &transport)
            .expect("self-endpoint dispatch replies locally");
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(reply["result"]["isError"], json!(false), "{reply}");
        assert_eq!(structured["queued"], json!(false), "{reply}");
        assert!(
            structured.get("proxyFallback").is_none(),
            "self-endpoint must be plain local, not a failed-post fallback: {reply}"
        );
        assert!(state.pending.is_empty());

        let idle = stdio_state();
        assert_eq!(
            stdio_transport_mode_for(&idle, Some(endpoint.clone()), path.clone()),
            transport,
            "non-running state must not trip the self-endpoint guard"
        );
    }

    #[test]
    fn stdio_proxy_local_gates_apply_pre_forward_and_status_reports_proxy() {
        // POLICY (T2941 item 4): local confirmation + path gates run
        // BEFORE any forward attempt. The endpoint port refuses
        // connections, so a forward attempt would end as an annotated
        // snapshot fallback — the gate denials below carry NO
        // proxyFallback, proving nothing was sent.
        let port = closed_loopback_port();
        let endpoint_path = unique_temp_endpoint_path("gates");
        let token = "a".repeat(64);
        write_endpoint_file_to(&endpoint_path, port, &token);
        let (_endpoint, transport) = proxy_transport_for(&endpoint_path);

        let mut gated = stdio_state();
        gated.set_confirmation_policy(McpConfirmationPolicy::ConfirmMutations);
        let seek = seek_message(11, 20.0);
        let reply = handle_rpc_message(&seek, &gated, None, &transport)
            .expect("confirmation gate replies");
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(reply["result"]["isError"], json!(true), "{reply}");
        assert_eq!(
            structured["error"]["code"],
            json!("CONFIRMATION_REQUIRED"),
            "{reply}"
        );
        assert!(structured.get("proxyFallback").is_none(), "{reply}");

        let pathy = json!({
            "jsonrpc": "2.0", "id": 12, "method": "tools/call",
            "params": {"name": "seek",
                       "arguments": {"time_sec": 20.0, "path": "/tmp/secret/clip.mp4"}},
        });
        let local = stdio_state();
        let reply = handle_rpc_message(&pathy, &local, None, &transport)
            .expect("path gate replies");
        let structured = &reply["result"]["structuredContent"];
        assert_eq!(reply["result"]["isError"], json!(true), "{reply}");
        assert_eq!(
            structured["error"]["code"],
            json!("PATH_NOT_ALLOWED"),
            "{reply}"
        );
        assert!(structured.get("proxyFallback").is_none(), "{reply}");

        // The status tool is never forwarded and reports this host's
        // proxy transport (redacted).
        let result = call_tool(
            &local,
            "get_mcp_endpoint_status",
            &json!({}),
            None,
            &transport,
        );
        assert_eq!(result["isError"], json!(false), "{result}");
        let structured = &result["structuredContent"];
        assert_eq!(structured["proxyingEnabled"], json!(true), "{result}");
        assert_eq!(structured["servingMode"], json!("stdio-proxy"), "{result}");
        assert_eq!(structured["proxiedEndpointPort"], json!(port), "{result}");
        assert_eq!(structured["discoveredTokenPresent"], json!(true), "{result}");
        assert!(structured.get("token").is_none(), "token leaked: {result}");
        assert!(!result.to_string().contains(&token), "token leaked: {result}");
        if let Some(dir) = endpoint_path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn parse_loopback_tools_response_handles_ok_errors_and_bad_status() {
        // 200 with two tools -> 2.
        let ok = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[{\"name\":\"a\"},{\"name\":\"b\"}]}}";
        assert_eq!(parse_loopback_tools_response(ok), Ok(2));
        // 200 with an empty registry -> 0; missing tools array -> 0.
        let empty = "HTTP/1.1 200 OK\r\n\r\n{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[]}}";
        assert_eq!(parse_loopback_tools_response(empty), Ok(0));
        let absent = "HTTP/1.1 200 OK\r\n\r\n{\"result\":{}}";
        assert_eq!(parse_loopback_tools_response(absent), Ok(0));
        // JSON-RPC error object -> its message.
        let rpc_error = "HTTP/1.1 200 OK\r\n\r\n{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32600,\"message\":\"Nope\"}}";
        assert_eq!(parse_loopback_tools_response(rpc_error), Err("Nope".to_string()));
        // Non-200 -> HTTP status + body.
        let unauthorized = "HTTP/1.1 401 Unauthorized\r\n\r\n{\"error\":\"Unauthorized\"}";
        assert_eq!(
            parse_loopback_tools_response(unauthorized),
            Err("HTTP 401: {\"error\":\"Unauthorized\"}".to_string())
        );
        // Not HTTP at all / malformed JSON.
        assert_eq!(
            parse_loopback_tools_response("garbage"),
            Err("HTTP 0: ".to_string())
        );
        assert!(parse_loopback_tools_response("HTTP/1.1 200 OK\r\n\r\nnot json").is_err());
    }

    #[test]
    fn test_mcp_connection_probes_a_real_running_handler() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe listener");
        let port = listener.local_addr().expect("listener port").port();
        let mut initial = sample_state();
        initial.token = "probe-token".to_string();
        initial.running = true;
        initial.port = Some(port);
        let expected_tools = initial.tools.len();
        let live = Arc::new(Mutex::new(initial));
        let server_live = Arc::clone(&live);
        let server = thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((stream, _peer)) = listener.accept() {
                    handle_connection(stream, Arc::clone(&server_live));
                }
            }
        });

        // Running server + real token: a genuine tools/list round trip.
        // The probe must not hold the state lock while connecting (the
        // handler takes it); this call would hang to the read timeout if
        // it did.
        assert_eq!(test_mcp_connection(&live), Ok(expected_tools));
        // Wrong bearer token: the handler's 401 reaches the probe.
        assert_eq!(
            loopback_tools_count(port, "wrong-token"),
            Err("HTTP 401: {\"error\":\"Unauthorized\"}".to_string())
        );
        server.join().expect("probe server thread");

        // Stopped state is refused before touching the socket.
        let stopped = Arc::new(Mutex::new(NativeMcpState::default()));
        assert_eq!(
            test_mcp_connection(&stopped),
            Err("MCP server is not running".to_string())
        );
    }

    #[test]
    fn loopback_initialize_handshakes_and_activity_feed_the_client_tracker() {
        // T3134: real `handle_connection` threads over a loopback
        // listener: unauthenticated and probe requests are ignored,
        // authenticated `initialize` handshakes are tracked (missing
        // clientInfo -> "Unknown client", doctor -> ignored), and an
        // authenticated tools/list counts as activity for the latest
        // client.
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test listener");
        let port = listener.local_addr().expect("listener port").port();
        let token = "c".repeat(64);
        let mut initial = sample_state();
        initial.token = token.clone();
        let live = Arc::new(Mutex::new(initial));
        let server_live = Arc::clone(&live);
        let server = thread::spawn(move || {
            for _ in 0..6 {
                let (stream, _peer) = listener.accept().expect("accept test client");
                handle_connection(stream, Arc::clone(&server_live));
            }
        });

        let post = |body: Value, bearer: Option<&str>, probe: bool| -> String {
            let body = body.to_string();
            let auth = bearer
                .map(|token| format!("Authorization: Bearer {token}\r\n"))
                .unwrap_or_default();
            let probe_header = if probe {
                format!(
                    "{}: {}\r\n",
                    crate::mcp_clients::MCP_PROBE_HEADER,
                    crate::mcp_clients::MCP_PROBE_HEADER_VALUE
                )
            } else {
                String::new()
            };
            let request = format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth}{probe_header}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let mut client =
                TcpStream::connect(("127.0.0.1", port)).expect("connect test client");
            client
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("client read timeout");
            client.write_all(request.as_bytes()).expect("send request");
            client.flush().expect("flush request");
            let mut response = Vec::new();
            client.read_to_end(&mut response).expect("read response");
            String::from_utf8_lossy(&response).into_owned()
        };

        // 1. Unauthenticated initialize: 401, nothing tracked.
        let unauthorized = post(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"clientInfo": {"name": "intruder", "version": "1"}}}),
            None,
            false,
        );
        assert!(
            unauthorized.starts_with("HTTP/1.1 401"),
            "unauthorized: {unauthorized}"
        );
        {
            let status = mcp_client_status(&lock(&live));
            assert!(!status.connected);
            assert!(status.clients.is_empty());
            assert_eq!(status.initialize_count, 0);
        }

        // 2. Authenticated initialize with clientInfo: tracked.
        let ok = post(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"clientInfo": {"name": "cursor", "version": "0.9"}}}),
            Some(&token),
            false,
        );
        assert!(ok.starts_with("HTTP/1.1 200"), "initialize: {ok}");
        {
            let status = mcp_client_status(&lock(&live));
            assert!(status.connected);
            assert_eq!(status.initialize_count, 1);
            assert_eq!(status.clients.len(), 1);
            assert_eq!(status.clients[0].name, "cursor");
            assert_eq!(status.clients[0].version.as_deref(), Some("0.9"));
            assert!(status.clients[0].last_seen_at_ms >= status.clients[0].connected_at_ms);
        }

        // 3. Authenticated initialize without clientInfo: Unknown client.
        let unknown = post(
            json!({"jsonrpc": "2.0", "id": 2, "method": "initialize"}),
            Some(&token),
            false,
        );
        assert!(
            unknown.starts_with("HTTP/1.1 200"),
            "unknown initialize: {unknown}"
        );

        // 4. Doctor initialize: ignored entirely.
        let doctor = post(
            json!({"jsonrpc": "2.0", "id": 3, "method": "initialize", "params": {"clientInfo": {"name": crate::mcp_clients::DOCTOR_CLIENT_NAME, "version": "1"}}}),
            Some(&token),
            false,
        );
        assert!(
            doctor.starts_with("HTTP/1.1 200"),
            "doctor initialize: {doctor}"
        );

        // 5. Probe-header initialize: ignored entirely.
        let probe = post(
            json!({"jsonrpc": "2.0", "id": 4, "method": "initialize", "params": {"clientInfo": {"name": "probe-client", "version": "1"}}}),
            Some(&token),
            true,
        );
        assert!(
            probe.starts_with("HTTP/1.1 200"),
            "probe initialize: {probe}"
        );

        // 6. Authenticated tools/list: activity for the latest client.
        let listed = post(
            json!({"jsonrpc": "2.0", "id": 5, "method": "tools/list"}),
            Some(&token),
            false,
        );
        assert!(listed.starts_with("HTTP/1.1 200"), "tools/list: {listed}");

        server.join().expect("server thread");
        let status = mcp_client_status(&lock(&live));
        assert!(status.connected);
        assert_eq!(status.initialize_count, 2);
        let names: Vec<&str> = status.clients.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"cursor"));
        assert!(names.contains(&crate::mcp_clients::UNKNOWN_CLIENT_NAME));
        assert!(!names.contains(&"intruder"));
        assert!(!names.contains(&"probe-client"));
        assert!(!names.contains(&crate::mcp_clients::DOCTOR_CLIENT_NAME));
        // The unknown client initialized last, so activity refreshed it.
        assert_eq!(status.clients[0].name, crate::mcp_clients::UNKNOWN_CLIENT_NAME);
        assert!(status.clients[0].last_seen_at_ms >= status.clients[1].last_seen_at_ms);
        assert_eq!(mcp_server_status(&lock(&live)).connections_served, 5);
    }

    #[test]
    fn mcp_client_status_reports_start_error_and_clears_it() {
        // T3134: the tracker's start error is surfaced through
        // `mcp_client_status` (the same snapshot the app projects into
        // `McpSheetStatus::start_error`).
        let live = Arc::new(Mutex::new(sample_state()));
        assert_eq!(mcp_client_status(&lock(&live)).start_error, None);
        let tracker = lock(&live).client_tracker.clone();
        lock(&tracker).record_start_error(Some(
            "cannot bind 127.0.0.1:0: address in use".to_string(),
        ));
        let status = mcp_client_status(&lock(&live));
        assert_eq!(
            status.start_error.as_deref(),
            Some("cannot bind 127.0.0.1:0: address in use")
        );
        assert!(!status.connected);
        lock(&tracker).record_start_error(None);
        assert_eq!(mcp_client_status(&lock(&live)).start_error, None);
    }

    #[test]
    fn native_doctor_round_trip_passes_and_stays_out_of_the_client_tracker() {
        // T3135: the real doctor POST path against the real HTTP
        // handler: two authenticated probe requests (`initialize` with
        // the doctor clientInfo, then `tools/list`) produce the web
        // doctor's all-ok report, and neither the probe header nor the
        // doctor name leaves anything in the connected-client tracker.
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind doctor listener");
        let port = listener.local_addr().expect("listener port").port();
        let token = "d".repeat(64);
        let mut initial = sample_state();
        initial.token = token.clone();
        let live = Arc::new(Mutex::new(initial));
        let server_live = Arc::clone(&live);
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (stream, _peer) = listener.accept().expect("accept doctor client");
                handle_connection(stream, Arc::clone(&server_live));
            }
        });
        let endpoint = McpEndpoint {
            base_url: endpoint_url(port),
            port,
            token: Some(token),
        };
        let expected_tools = lock(&live).tools.len();
        let read = || Ok(endpoint.clone());
        let post: fn(
            &McpEndpoint,
            &Value,
        ) -> Result<Value, crate::mcp_shim::DoctorPostError> = crate::mcp_shim::doctor_post;
        let deps = crate::mcp_shim::DoctorDeps {
            endpoint_file: "test-endpoint.json".to_string(),
            read_endpoint: &read,
            post: &post,
            runtime_version: "2.0.2",
        };
        let report = crate::mcp_shim::run_doctor(&deps);
        server.join().expect("doctor server thread");
        assert!(report.ok, "doctor failed: {:?}", report.lines);
        assert_eq!(
            report.lines,
            vec![
                "ok    openeditor-native 2.0.2".to_string(),
                "ok    Endpoint file test-endpoint.json".to_string(),
                format!("ok    Server address {}", endpoint.base_url),
                format!(
                    "ok    initialize OK (protocol {}, app {})",
                    MCP_PROTOCOL_VERSION, SERVER_VERSION
                ),
                format!("ok    tools/list OK ({expected_tools} tools)"),
            ]
        );
        let status = mcp_client_status(&lock(&live));
        assert!(!status.connected);
        assert!(status.clients.is_empty());
        assert_eq!(status.initialize_count, 0);
    }

}
