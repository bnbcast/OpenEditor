//! Auxiliary windows: linked-composition editor windows and hidden
//! segment-export worker windows.
//!
//! Tauri port of Electron `apps/desktop/src/main/linked-comp-windows.ts`
//! (1180x780, hash `#/composition/<id>`) and the worker windows in
//! `apps/desktop/src/main/ipc/segment-export.ts` (hidden 1280x720, hash
//! `#/export-segment-worker/<sessionId>/<role>`).
//!
//! Commands (add all to the single `generate_handler!` in `src/lib.rs` and
//! declare `pub mod windows_aux;` in `commands/mod.rs`):
//! - `linkedcomp_open`     `{ compId, title? }`      -> label; emits `linkedcomp://opened` `{ compId }`
//! - `linkedcomp_close`    `{ compId }`              -> bool (was open); emits `linkedcomp://closed` `{ compId }`
//! - `segment_worker_open` `{ sessionId, role?, workerIndex? }` -> label; `role` is `"video"` (default) or `"audio"`; `workerIndex` (video only, default 0) selects the per-worker label
//! - `aux_destroy_all`     `{}`                      -> count destroyed (quit teardown)
//!
//! Plain helpers for other Rust modules (not commands):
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
//!   the main process) is not ported here; the web protocol
//!   (`openreel-linked-composition`, BroadcastChannel) is shared-origin and
//!   usable between Tauri windows — wiring that is the frontend bridge's.
//! - Navigation guard: Electron installs one (`nav-guard.ts`). Here the URL
//!   is never caller-supplied — commands take ids only and the builder loads
//!   a fixed `WebviewUrl::App("index.html#...")` — so there is no external
//!   navigation surface to guard beyond Tauri's default new-window denial.
//! - Electron sets `backgroundThrottling: false` on workers; Tauri/WebView2
//!   on Windows has no equivalent (`background_throttling` is unsupported
//!   there), so hidden workers rely on WebView2's default behaviour.

use tauri::window::Color;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

/// Broadcast on the app handle after a linked-composition window is opened
/// or re-focused. Payload: `{ "compId": <id> }`.
pub const LINKEDCOMP_OPENED_EVENT: &str = "linkedcomp://opened";
/// Broadcast when `linkedcomp_close` actually destroys a window.
/// Payload: `{ "compId": <id> }`.
pub const LINKEDCOMP_CLOSED_EVENT: &str = "linkedcomp://closed";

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
// Tests (pure label helpers)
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
