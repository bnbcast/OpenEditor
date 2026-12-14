//! Auxiliary windows: linked-composition editor windows and hidden
//! segment-export worker windows.
//!
//! Tauri port of Electron `apps/desktop/src/main/linked-comp-windows.ts`
//! (1180x780, hash `#/composition/<id>`) and the worker windows in
//! `apps/desktop/src/main/ipc/segment-export.ts` (hidden 1280x720, hash
//! `#/export-segment-worker/<sessionId>/<role>`).
//!
//! Commands (all five are registered in the single `generate_handler!` in
//! `src/lib.rs`; `pub mod windows_aux;` is declared in `commands/mod.rs`):
//! - `linkedcomp_open`     `{ compId, title? }`      -> label; emits `linkedcomp://opened` `{ compId }`
//! - `linkedcomp_close`    `{ compId }`              -> bool (was open); emits `linkedcomp://closed` `{ compId }`
//! - `linked_comp_post`    `{ targetLabel, message }` -> `()`; targeted hub relay
//!   (see `linked_comp_post` below; registered in `lib.rs`'s
//!   `generate_handler!` alongside the other `windows_aux` commands)
//! - `segment_worker_open` `{ sessionId, role?, workerIndex? }` -> label; `role` is `"video"` (default) or `"audio"`; `workerIndex` (video only, default 0) selects the per-worker label
//! - `aux_destroy_all`     `{}`                      -> count destroyed (quit teardown)
//!
//! Plain helpers for other Rust modules (not commands):
//! - `relay_comp_message(app, comp_id, message) -> Result<(), String>`
//!   (comp-window -> `main` leg of the hub relay, for Rust-side callers)
//! - `aux_window_exists(app, label) -> bool`
//! - `aux_destroy(app, label) -> Result<bool, String>`
//! - `aux_destroy_all_windows(app) -> Result<u32, String>`
//! - `aux_destroy_segment_session_windows(app, session_id) -> Result<u32, String>`
//!   (one session's `segment-<session_id>-*` workers only)
//! - `linkedcomp_label(comp_id)`, `segment_worker_label(session_id, role, worker_index)`
//!
//! Integration notes:
//! - Routing: NO separate HTML entry is needed. Electron loads the one web
//!   `index.html` (`app://openreel/index.html`) with a hash, and
//!   `apps/web/src/main.tsx` already branches on it: `compositionIdFromHash`
//!   renders `CompositionWindow`, `segmentWorkerFromHash` runs the segment
//!   worker. Both hashes below are that same `index.html` entry (the web
//!   `dist` Tauri is configured with), so nothing frontend-side is missing
//!   for the windows themselves to load.
//! - One frontend caveat: `main.tsx` only honours the segment-worker hash
//!   when `window.openreel.platform === "desktop"` (`isDesktop`); the Tauri
//!   bridge must provide that flag or a worker window would render the full
//!   editor. The composition hash is not gated that way.
//! - Capabilities: `capabilities/default.json` currently lists only window
//!   `"main"`, so `linkedcomp-*` / `segment-*` windows get no permissions.
//!   Add a capability covering those label globs (at least `core:default` /
//!   event listen for `linkedcomp://opened`) before relying on IPC from
//!   these windows.
//! - Per-worker segment labels (T53; removes the T30 blocker where one
//!   video label per session capped parallelism at 1): Electron spawns
//!   `min(workers, segments)` distinct hidden `BrowserWindow`s with the
//!   same `#/export-segment-worker/<sessionId>/<role>` hash; Tauri labels
//!   are unique, so video workers are `segment-<sessionId>-<idx>` (`idx`
//!   is `workerIndex`, defaulting to 0 when omitted — the label therefore
//!   changes from the pre-T53 plain `segment-<sessionId>`) and audio stays
//!   `segment-<sessionId>-audio`. The hash deliberately does NOT carry the
//!   index (`segmentWorkerFromHash` is anchored to session/role).
//!   Re-opening an existing label is a no-op that leaves the worker
//!   hidden (never shown/focused).
//! - No stale registry: unlike Electron's `windows` map + hub, Tauri's
//!   window manager is the registry — a user-closed window simply stops
//!   resolving via `get_webview_window`, and reopening recreates it.
//!   Electron additionally closes a composition window when its editor
//!   (opener) window is destroyed; here that is the quit/teardown caller's
//!   job: call `aux_destroy_all_windows` (or the `aux_destroy_all` command)
//!   from `RunEvent::ExitRequested` / main-window teardown in `lib.rs`.
//! - The Electron `LinkedCompHub` relay (editor <-> composition windows via
//!   the main process, `linked-comp-hub.ts`) is ported below as targeted
//!   Tauri events (`linkedcomp://message`, `linked_comp_post` /
//!   `relay_comp_message`): the sender window label is authenticated and
//!   only the counterpart window receives the message. It is the
//!   Electron-parity fallback, not the primary transport: the frontend
//!   (`linked-comp-bridge.ts`, T30) still prefers the shared-origin
//!   BroadcastChannel (`openreel-linked-composition`) between Tauri
//!   webviews and only falls back to this hub when that is unavailable
//!   or throws. Unlike Electron's multi-opener hub registry, the Tauri
//!   host is the single `main` window (there is no opener tracking in
//!   `linkedcomp_open`).
//! - Navigation guard: Electron installs one (`nav-guard.ts`). Here the URL
//!   is never caller-supplied — commands take ids only and the builder loads
//!   a fixed `WebviewUrl::App("index.html#...")` — so there is no external
//!   navigation surface to guard beyond Tauri's default new-window denial.
//! - Electron sets `backgroundThrottling: false` on workers; Tauri/WebView2
//!   on Windows has no equivalent (`background_throttling` is unsupported
//!   there), so hidden workers rely on WebView2's default behaviour.

use tauri::window::Color;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// Broadcast on the app handle after a linked-composition window is opened
/// or re-focused. Payload: `{ "compId": <id> }`.
pub const LINKEDCOMP_OPENED_EVENT: &str = "linkedcomp://opened";
/// Broadcast when `linkedcomp_close` actually destroys a window.
/// Payload: `{ "compId": <id> }`.
pub const LINKEDCOMP_CLOSED_EVENT: &str = "linkedcomp://closed";
/// Targeted hub-relay event, emitted to ONE window (the composition
/// window for host messages, `main` for composition messages).
/// Payload: `{ "message": <LinkedCompMessage>, "from": "host" | "comp" }`.
pub const LINKEDCOMP_MESSAGE_EVENT: &str = "linkedcomp://message";
/// Electron channel name (`CHANNELS.linkedCompMessage`) emitted to the
/// same single window with the bare message as payload, so existing
/// `window.openreel.linkedComp.onMessage` subscribers (which expect the
/// Electron payload shape) keep working unchanged. Prefer
/// `LINKEDCOMP_MESSAGE_EVENT` in new Rust-side listeners.
pub const LINKED_COMP_MESSAGE_EVENT: &str = "openreel:linkedComp:message";
/// Largest relayed message, mirroring Electron's
/// `LINKED_COMP_MAX_MESSAGE_BYTES` (a template embeds its images as
/// data: URLs). Measured on the serialized JSON value.
pub const LINKED_COMP_MAX_MESSAGE_BYTES: usize = 16_000_000;

/// Label of the single editor (host) window hub messages are relayed to.
const MAIN_WINDOW_LABEL: &str = "main";

const LINKEDCOMP_PREFIX: &str = "linkedcomp-";
const SEGMENT_PREFIX: &str = "segment-";

/// Ids end up in window labels and in the URL hash, so restrict them to the
/// label/URL-safe set `[a-zA-Z0-9_-]` (also makes the hash interpolation
/// below equivalent to Electron's `encodeURIComponent` for allowed ids).
fn validate_id(kind: &str, id: &str) -> Result<String, String> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(format!(
            "invalid {kind} {id:?}: expected a non-empty [a-zA-Z0-9_-] value"
        ));
    }
    Ok(id.to_string())
}

/// Window label for a composition's editor window: `linkedcomp-<comp_id>`.
pub fn linkedcomp_label(comp_id: &str) -> Result<String, String> {
    Ok(format!(
        "{LINKEDCOMP_PREFIX}{}",
        validate_id("comp_id", comp_id)?
    ))
}

/// Window label for a segment worker. Electron spawns several video workers
/// plus one audio worker per session; Tauri labels are unique, so each
/// video worker gets its own indexed label
/// `segment-<session_id>-<worker_index>` (`None` defaults to index 0, so
/// callers omitting `workerIndex` get worker 0 — the label therefore
/// changes from the pre-T53 plain `segment-<session_id>`). Audio keeps the
/// unindexed `segment-<session_id>-audio` label and `worker_index` is
/// ignored for it: there is exactly one audio worker per session.
pub fn segment_worker_label(
    session_id: &str,
    role: &str,
    worker_index: Option<u32>,
) -> Result<String, String> {
    let id = validate_id("session_id", session_id)?;
    match role {
        "video" => Ok(format!(
            "{SEGMENT_PREFIX}{id}-{}",
            worker_index.unwrap_or(0)
        )),
        "audio" => Ok(format!("{SEGMENT_PREFIX}{id}-audio")),
        other => Err(format!(
            "invalid segment worker role {other:?}: expected \"video\" or \"audio\""
        )),
    }
}

/// Whether `label` is a worker window of segment session `session_id`:
/// `segment-<session_id>-<digits>` (any video worker index),
/// `segment-<session_id>-audio`, or the legacy pre-T53 plain video label
/// `segment-<session_id>`. A different session whose id merely starts with
/// this one (e.g. `segment-<session_id>-def-0`) does not match.
fn is_segment_session_label(label: &str, session_id: &str) -> bool {
    let legacy = format!("{SEGMENT_PREFIX}{session_id}");
    if label == legacy {
        return true;
    }
    let prefix = format!("{SEGMENT_PREFIX}{session_id}-");
    match label.strip_prefix(prefix.as_str()) {
        Some(suffix) => {
            suffix == "audio"
                || (!suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
        }
        None => false,
    }
}

/// Whether a webview window with `label` currently exists. For other
/// modules doing F4-style teardown checks without going through IPC.
pub fn aux_window_exists(app: &AppHandle, label: &str) -> bool {
    app.get_webview_window(label).is_some()
}

/// Destroy the window with `label` if present (force-close, no close-event
/// handlers run, matching Electron's `win.destroy()` for workers). Returns
/// whether a window was destroyed.
pub fn aux_destroy(app: &AppHandle, label: &str) -> Result<bool, String> {
    match app.get_webview_window(label) {
        Some(window) => {
            window.destroy().map_err(|e| e.to_string())?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Destroy the windows named by `labels` (best effort: tries all of them,
/// then reports the first error if any). Callers snapshot labels first:
/// destroying mutates the window registry.
fn destroy_window_labels(app: &AppHandle, labels: &[String]) -> Result<u32, String> {
    let mut destroyed = 0u32;
    let mut first_error: Option<String> = None;
    for label in labels {
        match aux_destroy(app, label) {
            Ok(true) => destroyed += 1,
            Ok(false) => {}
            Err(e) => {
                if first_error.is_none() {
                    first_error = Some(e);
                }
            }
        }
    }
    match first_error {
        Some(e) => Err(e),
        None => Ok(destroyed),
    }
}

/// Destroy every `linkedcomp-*` and `segment-*` window (best effort: tries
/// all of them, then reports the first error if any). For quit teardown via
/// `aux_destroy_all` or directly from `lib.rs`'s exit handling.
pub fn aux_destroy_all_windows(app: &AppHandle) -> Result<u32, String> {
    // Snapshot labels first: destroying mutates the window registry.
    let labels: Vec<String> = app
        .webview_windows()
        .keys()
        .filter(|label| {
            label.starts_with(LINKEDCOMP_PREFIX) || label.starts_with(SEGMENT_PREFIX)
        })
        .cloned()
        .collect();
    destroy_window_labels(app, &labels)
}

/// Destroy every worker window of ONE segment session (best effort, same
/// error reporting as `aux_destroy_all_windows`): the `segment-<session_id>-<idx>`
/// video labels for any index, `segment-<session_id>-audio`, and the legacy
/// pre-T53 plain `segment-<session_id>` label. Scoped counterpart of
/// `aux_destroy_all_windows` for per-session teardown (`export_segments`
/// fail/cancel): unlike the global helper it leaves `linkedcomp-*` windows
/// and other sessions' workers alone, and unlike enumerating a fixed index
/// range it catches whatever indices were actually opened. `session_id` is
/// not validated, so ids the label validator rejects still match by shape.
pub fn aux_destroy_segment_session_windows(
    app: &AppHandle,
    session_id: &str,
) -> Result<u32, String> {
    // Snapshot labels first: destroying mutates the window registry.
    let labels: Vec<String> = app
        .webview_windows()
        .keys()
        .filter(|label| is_segment_session_label(label.as_str(), session_id))
        .cloned()
        .collect();
    destroy_window_labels(app, &labels)
}

/// Open the editor window for a linked composition, or re-show/focus it if
/// already open (Electron: restore-if-minimized + focus; the show on reuse
/// is the DUI2#10 fix — a hidden/minimized window must not stay invisible).
/// Emits `linkedcomp://opened` with `{ compId }` in both cases.
/// Returns the window label.
#[tauri::command]
pub async fn linkedcomp_open(
    app: AppHandle,
    comp_id: String,
    title: Option<String>,
) -> Result<String, String> {
    let label = linkedcomp_label(&comp_id)?;
    let title = title.filter(|t| !t.trim().is_empty());

    if let Some(window) = app.get_webview_window(&label) {
        if window.is_minimized().unwrap_or(false) {
            window.unminimize().map_err(|e| e.to_string())?;
        }
        window.show().map_err(|e| e.to_string())?;
        window.set_focus().map_err(|e| e.to_string())?;
        if let Some(t) = &title {
            window.set_title(t).map_err(|e| e.to_string())?;
        }
        app.emit(
            LINKEDCOMP_OPENED_EVENT,
            serde_json::json!({ "compId": comp_id.as_str() }),
        )
        .map_err(|e| e.to_string())?;
        return Ok(label);
    }

    let url = WebviewUrl::App(format!("index.html#/composition/{comp_id}").into());
    WebviewWindowBuilder::new(&app, label.clone(), url)
        .title(title.as_deref().unwrap_or("Linked composition"))
        .inner_size(1180.0, 780.0)
        .min_inner_size(720.0, 520.0)
        .background_color(Color(0x1b, 0x1b, 0x20, 255))
        .visible(true)
        .build()
        .map_err(|e| e.to_string())?;

    app.emit(
        LINKEDCOMP_OPENED_EVENT,
        serde_json::json!({ "compId": comp_id.as_str() }),
    )
    .map_err(|e| e.to_string())?;
    Ok(label)
}

/// Destroy a composition's editor window by label. Idempotent: returns
/// `false` when no such window is open. Emits `linkedcomp://closed` with
/// `{ compId }` when a window was destroyed.
#[tauri::command]
pub async fn linkedcomp_close(app: AppHandle, comp_id: String) -> Result<bool, String> {
    let label = linkedcomp_label(&comp_id)?;
    let destroyed = aux_destroy(&app, &label)?;
    if destroyed {
        // Best effort: the window is already gone; listeners are the editor's.
        let _ = app.emit(
            LINKEDCOMP_CLOSED_EVENT,
            serde_json::json!({ "compId": comp_id.as_str() }),
        );
    }
    Ok(destroyed)
}

/// Open a hidden segment-export worker window (1280x720, per Electron),
/// loading the worker hash route in the shared `index.html` entry.
/// `role` defaults to `"video"`; pass `"audio"` for the session's audio
/// worker. `worker_index` applies to video only (default 0 when omitted):
/// each index gets the distinct label `segment-<session_id>-<idx>` so the
/// `min(workers, segments)` windows Electron spawns — all with the same
/// session/role hash — can coexist (the hash itself carries no index; see
/// the module docs). It is ignored for audio, whose label stays
/// `segment-<session_id>-audio`. Re-opening an existing worker is a no-op
/// and it stays hidden (never shown/focused, unlike `linkedcomp_open`).
/// Returns the window label.
#[tauri::command]
pub async fn segment_worker_open(
    app: AppHandle,
    session_id: String,
    role: Option<String>,
    worker_index: Option<u32>,
) -> Result<String, String> {
    let role = role.as_deref().unwrap_or("video");
    let label = segment_worker_label(&session_id, role, worker_index)?;

    if aux_window_exists(&app, &label) {
        // No show/focus here: workers must stay hidden.
        return Ok(label);
    }

    let url =
        WebviewUrl::App(format!("index.html#/export-segment-worker/{session_id}/{role}").into());
    WebviewWindowBuilder::new(&app, label.clone(), url)
        .title(format!("OpenReel export worker ({role})"))
        .inner_size(1280.0, 720.0)
        .background_color(Color(0, 0, 0, 255))
        .visible(false)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(label)
}

/// Destroy all auxiliary (`linkedcomp-*` / `segment-*`) windows. Returns how
/// many were destroyed. Intended for quit teardown in `lib.rs`.
#[tauri::command]
pub async fn aux_destroy_all(app: AppHandle) -> Result<u32, String> {
    aux_destroy_all_windows(&app)
}

// ---------------------------------------------------------------------------
// Linked-composition hub relay (Electron `LinkedCompHub` port)
// ---------------------------------------------------------------------------
//
// Electron routes every composition message through the main process
// (`linked-comp-hub.ts`): the editor window may only send `state`/`gone`
// to the composition window editing for it, the composition window may
// only send `hello`/`edit`/`closed` back, and the sender is authenticated
// by its webContents id — nothing is ever forwarded to a third window.
// The Tauri equivalent below authenticates the injected calling-window
// label the same way (cf. `window.rs::lifecycle_reply`): `main` posts to
// `linkedcomp-<comp_id>`, and that composition's own window posts to
// `main`; every other sender/target/type combination is rejected.
//
// Registration: `commands::windows_aux::linked_comp_post` is registered
// in the single `generate_handler!` in `src/lib.rs` alongside the other
// `windows_aux` commands. The frontend bridge's fire-and-forget invoke
// therefore reaches this relay (rejections still swallowed there), and
// the BroadcastChannel transport (T30, primary) is unaffected.

/// Message types only the host (`main`) may send to a composition window.
fn is_host_message(msg_type: &str) -> bool {
    matches!(msg_type, "state" | "gone")
}

/// Message types only a composition window may send to the host.
fn is_comp_message(msg_type: &str) -> bool {
    matches!(msg_type, "hello" | "edit" | "closed")
}

fn required_str<'a>(
    obj: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
    max_len: usize,
) -> Result<&'a str, String> {
    let value = obj
        .get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("linked composition message: {key:?} is required and must be a string"))?;
    if value.chars().count() > max_len {
        return Err(format!(
            "linked composition message: {key:?} exceeds {max_len} characters"
        ));
    }
    Ok(value)
}

fn required_finite_number(
    obj: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<(), String> {
    let value = obj
        .get(key)
        .and_then(serde_json::Value::as_f64)
        .ok_or_else(|| {
            format!("linked composition message: {key:?} is required and must be a finite number")
        })?;
    if !value.is_finite() {
        return Err(format!(
            "linked composition message: {key:?} must be a finite number"
        ));
    }
    Ok(())
}

/// Validate a hub message envelope, mirroring Electron's
/// `linkedCompMessageSchema` (`ipc-contract.ts`): the discriminated
/// `type`, a 1-200 char `compositionId` (further restricted to the
/// label-safe charset `linkedcomp_open` accepts, since the id becomes a
/// window label), per-type required fields, and the 16 MB size cap.
/// The embedded `template` is only checked to be an object — as in
/// Electron, the receiving renderer owns template validation. Returns
/// `(composition_id, type)`.
fn validate_linked_comp_message(
    message: &serde_json::Value,
) -> Result<(String, String), String> {
    if message.to_string().len() > LINKED_COMP_MAX_MESSAGE_BYTES {
        return Err("linked composition message exceeds the 16 MB limit".to_string());
    }
    let obj = message
        .as_object()
        .ok_or_else(|| "linked composition message must be an object".to_string())?;
    let msg_type = obj
        .get("type")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "linked composition message: \"type\" is required".to_string())?;
    let composition_id = obj
        .get("compositionId")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            "linked composition message: \"compositionId\" is required".to_string()
        })?;
    if composition_id.is_empty() || composition_id.chars().count() > 200 {
        return Err(
            "linked composition message: \"compositionId\" must be 1-200 characters".to_string(),
        );
    }
    // Routing derives a window label from the id, so it must satisfy the
    // same charset `linkedcomp_open` enforces.
    validate_id("compositionId", composition_id)?;

    match msg_type {
        "hello" | "closed" | "gone" => {}
        "edit" => {
            required_finite_number(obj, "baseRevision")?;
            required_str(obj, "label", 200)?;
            if !obj.get("template").is_some_and(serde_json::Value::is_object) {
                return Err(
                    "linked composition message: \"template\" is required and must be an object"
                        .to_string(),
                );
            }
        }
        "state" => {
            required_str(obj, "name", 500)?;
            required_finite_number(obj, "revision")?;
            if !obj.get("template").is_some_and(serde_json::Value::is_object) {
                return Err(
                    "linked composition message: \"template\" is required and must be an object"
                        .to_string(),
                );
            }
            if obj.contains_key("rejected") {
                required_str(obj, "rejected", 1000)?;
            }
        }
        other => {
            return Err(format!(
                "linked composition message: unknown type {other:?}"
            ));
        }
    }
    Ok((composition_id.to_string(), msg_type.to_string()))
}

/// Pure sender/target/type routing check for `linked_comp_post` (the
/// Electron hub's per-direction rules). Returns the `from` tag for the
/// emitted payload. `sender_label` must be the authenticated label of
/// the calling window, never a JS-supplied value.
fn linked_comp_post_route(
    sender_label: &str,
    target_label: &str,
    msg_type: &str,
    comp_label: &str,
) -> Result<&'static str, String> {
    let (expected_sender, from) = if target_label == comp_label {
        if !is_host_message(msg_type) {
            return Err(format!(
                "message type {msg_type:?} may only be sent by a composition window to {MAIN_WINDOW_LABEL:?}"
            ));
        }
        (MAIN_WINDOW_LABEL, "host")
    } else if target_label == MAIN_WINDOW_LABEL {
        if !is_comp_message(msg_type) {
            return Err(format!(
                "message type {msg_type:?} may only be sent by {MAIN_WINDOW_LABEL:?} to a composition window"
            ));
        }
        (comp_label, "comp")
    } else {
        return Err(format!(
            "invalid target_label {target_label:?}: expected {comp_label:?} or {MAIN_WINDOW_LABEL:?}"
        ));
    };
    if sender_label != expected_sender {
        return Err(format!(
            "window {sender_label:?} may not post a {msg_type:?} message here: only {expected_sender:?} may"
        ));
    }
    Ok(from)
}

/// Emit `message` to the single window `target_label` (never broadcast):
/// the canonical `linkedcomp://message` `{ message, from }` payload plus
/// the Electron-parity `openreel:linkedComp:message` bare-message alias.
/// Fails when the target window is not open.
fn emit_linked_comp_message(
    app: &AppHandle,
    target_label: &str,
    from: &str,
    message: &serde_json::Value,
) -> Result<(), String> {
    let window = app
        .get_webview_window(target_label)
        .ok_or_else(|| format!("window {target_label:?} is not open"))?;
    window
        .emit(
            LINKEDCOMP_MESSAGE_EVENT,
            serde_json::json!({ "message": message, "from": from }),
        )
        .map_err(|e| e.to_string())?;
    window
        .emit(LINKED_COMP_MESSAGE_EVENT, message.clone())
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Hub relay: post `message` from the calling window to its counterpart
/// — `main` -> `linkedcomp-<comp_id>` for host messages (`state`/
/// `gone`), or that composition's window -> `main` for composition
/// messages (`hello`/`edit`/`closed`). `target_label` must be exactly
/// the counterpart window for the message's `compositionId`; the
/// calling window is authenticated via Tauri's injected `WebviewWindow`
/// label, and (for the comp -> host leg) the composition window must
/// still be open. The message is emitted to that window only, as
/// `linkedcomp://message` `{ message, from: "host" | "comp" }` (plus the
/// bare-message `openreel:linkedComp:message` alias; see
/// `emit_linked_comp_message`).
///
/// Frontend counterpart: `window.openreel.linkedComp.post(message)` in
/// `apps/web/src/desktop/tauri-bridge.ts`, which derives `target_label`
/// from the message type/`compositionId`. `linked-comp-bridge.ts` keeps
/// BroadcastChannel primary and only reaches this command through that
/// bridge post when BroadcastChannel is unavailable or throws.
#[tauri::command]
pub async fn linked_comp_post(
    window: WebviewWindow,
    app: AppHandle,
    target_label: String,
    message: serde_json::Value,
) -> Result<(), String> {
    let (comp_id, msg_type) = validate_linked_comp_message(&message)?;
    let comp_label = linkedcomp_label(&comp_id)?;
    let from = linked_comp_post_route(window.label(), &target_label, &msg_type, &comp_label)?;
    // Comp -> host is only routable while that composition's window is
    // the registered counterpart; the host -> comp leg checks its target
    // inside `emit_linked_comp_message`.
    if from == "comp" && !aux_window_exists(&app, &comp_label) {
        return Err(format!(
            "linked composition window {comp_label:?} is not open"
        ));
    }
    emit_linked_comp_message(&app, &target_label, from, &message)
}

/// Relay a composition-window message to the `main` (host) window: the
/// Rust-internal counterpart of the comp -> host leg of
/// `linked_comp_post`, for callers that already know the source is that
/// composition's window (there is no calling window to authenticate
/// here, so IPC callers must use `linked_comp_post` instead, which
/// checks the injected sender label). Validates the envelope, that
/// `message.compositionId` equals `comp_id`, that the type is a
/// composition-to-host type (`hello`/`edit`/`closed`), and that the
/// composition window is still open; then emits to `main` only (see
/// `emit_linked_comp_message`).
#[allow(dead_code)]
pub fn relay_comp_message(
    app: &AppHandle,
    comp_id: &str,
    message: serde_json::Value,
) -> Result<(), String> {
    let comp_label = linkedcomp_label(comp_id)?;
    let (msg_comp_id, msg_type) = validate_linked_comp_message(&message)?;
    if msg_comp_id != comp_id {
        return Err(format!(
            "linked composition message is for {msg_comp_id:?}, not {comp_id:?}"
        ));
    }
    if !is_comp_message(&msg_type) {
        return Err(format!(
            "message type {msg_type:?} may only be sent by {MAIN_WINDOW_LABEL:?} to a composition window"
        ));
    }
    if !aux_window_exists(app, &comp_label) {
        return Err(format!(
            "linked composition window {comp_label:?} is not open"
        ));
    }
    emit_linked_comp_message(app, MAIN_WINDOW_LABEL, "comp", &message)
}

// ---------------------------------------------------------------------------
// Tests (pure label helpers + hub relay validation/routing)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_video_labels_are_per_worker() {
        // Omitted index defaults to worker 0; explicit indices differ.
        assert_eq!(
            segment_worker_label("sess-1", "video", None).unwrap(),
            "segment-sess-1-0"
        );
        assert_eq!(
            segment_worker_label("sess-1", "video", Some(0)).unwrap(),
            "segment-sess-1-0"
        );
        assert_eq!(
            segment_worker_label("sess-1", "video", Some(3)).unwrap(),
            "segment-sess-1-3"
        );
    }

    #[test]
    fn segment_audio_label_ignores_worker_index() {
        assert_eq!(
            segment_worker_label("sess-1", "audio", None).unwrap(),
            "segment-sess-1-audio"
        );
        assert_eq!(
            segment_worker_label("sess-1", "audio", Some(3)).unwrap(),
            "segment-sess-1-audio"
        );
    }

    #[test]
    fn segment_label_rejects_bad_role_and_id() {
        assert!(segment_worker_label("sess-1", "thumb", None).is_err());
        assert!(segment_worker_label("bad/id", "video", None).is_err());
        assert!(segment_worker_label("", "video", None).is_err());
    }

    #[test]
    fn linked_comp_message_envelopes_validate() {
        let template = serde_json::json!({ "schemaVersion": 1, "id": "t" });
        for (message, expected_type) in [
            (serde_json::json!({ "type": "hello", "compositionId": "c1" }), "hello"),
            (serde_json::json!({ "type": "closed", "compositionId": "c1" }), "closed"),
            (serde_json::json!({ "type": "gone", "compositionId": "c1" }), "gone"),
            (
                serde_json::json!({
                    "type": "edit", "compositionId": "c1", "baseRevision": 2,
                    "label": "Edit", "template": template.clone(),
                }),
                "edit",
            ),
            (
                serde_json::json!({
                    "type": "state", "compositionId": "c1", "name": "n",
                    "revision": 3, "template": template.clone(), "rejected": "no",
                }),
                "state",
            ),
        ] {
            let (comp_id, msg_type) = validate_linked_comp_message(&message).unwrap();
            assert_eq!(comp_id, "c1");
            assert_eq!(msg_type, expected_type);
        }
    }

    #[test]
    fn linked_comp_message_envelopes_reject_malformed() {
        let template = serde_json::json!({ "schemaVersion": 1 });
        for message in [
            serde_json::json!("nonsense"),
            serde_json::json!({ "type": "run", "compositionId": "c1" }),
            serde_json::json!({ "type": "hello", "compositionId": "" }),
            serde_json::json!({ "type": "hello", "compositionId": "has space" }),
            // edit: missing template, non-number baseRevision, over-long label
            serde_json::json!({ "type": "edit", "compositionId": "c1", "baseRevision": 1, "label": "x" }),
            serde_json::json!({ "type": "edit", "compositionId": "c1", "baseRevision": "1", "label": "x", "template": template.clone() }),
            serde_json::json!({ "type": "edit", "compositionId": "c1", "baseRevision": 1, "label": "x".repeat(201), "template": template.clone() }),
            // state: missing name, non-object template
            serde_json::json!({ "type": "state", "compositionId": "c1", "revision": 1, "template": template.clone() }),
            serde_json::json!({ "type": "state", "compositionId": "c1", "name": "n", "revision": 1, "template": [1, 2] }),
        ] {
            assert!(
                validate_linked_comp_message(&message).is_err(),
                "{message}"
            );
        }
        // Oversized (mirrors Electron's LINKED_COMP_MAX_MESSAGE_BYTES):
        // the template embeds images as data: URLs, so this is the blob test.
        let huge = serde_json::json!({
            "type": "edit", "compositionId": "c1", "baseRevision": 1, "label": "x",
            "template": { "blob": "x".repeat(LINKED_COMP_MAX_MESSAGE_BYTES + 1) },
        });
        assert!(validate_linked_comp_message(&huge).is_err());
    }

    #[test]
    fn linked_comp_post_route_enforces_hub_directions() {
        let comp_label = "linkedcomp-c1";
        // Host -> composition window, and composition window -> host.
        assert_eq!(
            linked_comp_post_route("main", comp_label, "state", comp_label).unwrap(),
            "host"
        );
        assert_eq!(
            linked_comp_post_route("main", comp_label, "gone", comp_label).unwrap(),
            "host"
        );
        assert_eq!(
            linked_comp_post_route(comp_label, "main", "hello", comp_label).unwrap(),
            "comp"
        );
        assert_eq!(
            linked_comp_post_route(comp_label, "main", "edit", comp_label).unwrap(),
            "comp"
        );
        assert_eq!(
            linked_comp_post_route(comp_label, "main", "closed", comp_label).unwrap(),
            "comp"
        );
        // Neither side may send the other side's message types.
        assert!(linked_comp_post_route("main", comp_label, "edit", comp_label).is_err());
        assert!(linked_comp_post_route(comp_label, "main", "state", comp_label).is_err());
        assert!(linked_comp_post_route(comp_label, "main", "gone", comp_label).is_err());
        // Strangers and cross-posting composition windows are rejected,
        // as are targets that are neither counterpart window.
        assert!(linked_comp_post_route("segment-x-0", comp_label, "state", comp_label).is_err());
        assert!(linked_comp_post_route("linkedcomp-other", "main", "hello", comp_label).is_err());
        assert!(linked_comp_post_route("main", "main", "hello", comp_label).is_err());
        assert!(linked_comp_post_route("main", "segment-x-0", "state", comp_label).is_err());
        assert!(linked_comp_post_route("main", "linkedcomp-other", "state", comp_label).is_err());
    }

    #[test]
    fn session_label_matching_covers_all_worker_shapes() {
        for label in [
            "segment-abc-0",
            "segment-abc-15",
            "segment-abc-audio",
            "segment-abc", // legacy pre-T53 plain video label
        ] {
            assert!(is_segment_session_label(label, "abc"), "{label}");
        }
        for label in [
            "segment-abc-def-0", // a different session ("abc-def")
            "segment-abcd-0",
            "segment-abc-",
            "segment-abc-x",
            "segment-abc-1x",
            "linkedcomp-abc",
            "main",
        ] {
            assert!(!is_segment_session_label(label, "abc"), "{label}");
        }
    }
}
