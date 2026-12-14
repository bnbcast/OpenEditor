//! Crash reporting (LOCAL ONLY), auto-updater (hard-disabled), and cloud
//! status/stubs — Tauri parity for the Electron main-process modules.
//!
//! Electron sources this mirrors:
//! - `apps/desktop/src/main/crash-reporter.ts` — fork-hardened LOCAL-ONLY
//!   version: `reportError` only `console.error`s; NO network calls (it
//!   previously POSTed to `api.openreel.video/crash`). `initCrashReporter`
//!   hooks `uncaughtException` / `unhandledRejection` /
//!   `render-process-gone` / `child-process-gone`, all console-only. Wired
//!   early in `main/index.ts` (`initCrashReporter()` before `app.whenReady`),
//!   and renderer reports arrive via `ipcMain.on(CHANNELS.crashReport, …)`
//!   which drops empty messages and calls `reportError` with
//!   `source: "renderer"`, defaulting `type` to `"renderer-error"`.
//! - `apps/desktop/src/main/updater.ts` — `const updatesEnabled: boolean =
//!   false`, so `initAutoUpdater()` returns before importing `electron-updater`
//!   or registering any `ipcMain.handle` (download/install). `updater.test.ts`
//!   asserts exactly that: handlers never registered, `checkForUpdates` never
//!   called, even when packaged. `main/index.ts` still schedules
//!   `initAutoUpdater` 5 s after first paint, where it no-ops.
//! - `apps/desktop/src/preload/index.ts` `cloud` namespace — exactly ONE
//!   method: `fetch(service, path, options?)` ->
//!   `CHANNELS.cloudFetch` (`openreel:cloud:fetch`) ->
//!   `main/ipc/cloud.ts` `cloudFetch`. NOTE the divergence at this milestone:
//!   the Electron `cloudFetch` is a functional keychain-backed proxy to
//!   elevenlabs/openai/anthropic (+ `-compatible` endpoints). Per integrator
//!   direction for the Tauri shell, the Rust side is an honest stub
//!   (`Err("cloud not configured")`) until keychain + HTTP parity lands; no
//!   cloud endpoint or API key is configured in this Rust shell.
//!   (`cloud_get_status` likewise reports the stock fork default honestly:
//!   `apps/web/src/config/api-endpoints.ts` has `CLOUD_URL_CONFIGURED = false`
//!   unless `VITE_OPENREEL_CLOUD_URL` is set — its `http://localhost:8787`
//!   fallback is NOT a configured deployment, so it is not claimed here.
//!   Collab/share features point at that same unconfigured cloud URL.)
//!
//! Commands for the single `generate_handler![…]` in `crate::run`
//! (`src/lib.rs`) — integrator adds:
//! ```text
//! commands::system::crash_report,
//! commands::system::updater_status,
//! commands::system::updater_download,
//! commands::system::updater_install,
//! commands::system::cloud_get_status,
//! commands::system::cloud_fetch,
//! ```
//! and calls `system::install_crash_hook` once from `lib.rs` setup, as early
//! as an `AppHandle` path is available (needs `use tauri::Manager;` there):
//! ```text
//! .setup(|app| {
//!     let data_dir = app.path().app_data_dir()?;
//!     commands::system::install_crash_hook(&data_dir);
//!     Ok(())
//! })
//! ```
//! This is the Rust analogue of `initCrashReporter()` running before
//! `app.whenReady` in Electron's `main/index.ts`: Rust panics in the main
//! process are captured from that point on. Renderer/webview failures have
//! no equivalent hook here and arrive via the `crash_report` command instead.
//!
//! Frontend-shim mapping (no extra Rust commands exist for subscriptions):
//! - `crash.report({ message, stack?, type?, context? })` ->
//!   `invoke('crash_report', { error: message, context })` — shim stringifies
//!   a non-string `context` (and may fold `stack` into it); empty `message`
//!   is dropped shim-side and Rust-side alike, matching Electron.
//! - `updater.onStatus(cb)` is subscription-only in preload
//!   (`CHANNELS.updaterStatus` push channel). There is NO `updater_subscribe`
//!   command: the shim implements `onStatus` as a frontend-side no-op that
//!   returns an unsubscribe function and never invokes `cb` — exactly the
//!   Electron behaviour when `initAutoUpdater` never wires (no status event
//!   is ever broadcast). `updater_status` exists only as a pull/status probe.
//! - `updater.download()` / `updater.install()` ->
//!   `invoke('updater_download')` / `invoke('updater_install')` (always Err).
//! - `cloud.fetch(service, path, options?)` ->
//!   `invoke('cloud_fetch', { service, path, method?, headers?, body?,
//!   baseUrl? })` (flattened; a nested `options` object is also accepted).
//!   `cloud_get_status` has no preload equivalent; it is a Tauri-side honest
//!   status probe for the shim/diagnostics.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::Manager;

/// Hard-disabled auto-update, mirroring `updatesEnabled = false` in
/// `updater.ts`: the Electron build never imports `electron-updater` and
/// never registers the download/install handlers (`updater.test.ts` asserts
/// this). The Rust build likewise has no updater plugin and no network
/// polling; download/install surface this exact error instead of silently
/// doing nothing.
const AUTO_UPDATE_DISABLED: &str = "auto-update is disabled in this build";

/// No cloud endpoint/key is configured in this Rust shell (see module docs
/// for the Electron `cloudFetch` divergence note).
const CLOUD_NOT_CONFIGURED: &str = "cloud not configured";

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `<app_data_dir>/crashes/crash.log` — created (with parent dirs) on append.
fn append_crash_record(app_data_dir: &Path, record: &serde_json::Value) -> std::io::Result<()> {
    let dir: PathBuf = app_data_dir.join("crashes");
    std::fs::create_dir_all(&dir)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("crash.log"))?;
    // One JSON value per line; `serde_json` output contains no raw newlines.
    writeln!(file, "{record}")
}

/// Installs the main-process panic hook: appends one JSON line per panic to
/// `<app_data_dir>/crashes/crash.log`, then chains to the previously
/// installed hook so the default panic output still happens.
///
/// Local files + stderr only — NO network anywhere, mirroring the fork's
/// local-only `crash-reporter.ts` (`initCrashReporter` console handlers).
/// Call once from `lib.rs` setup (see module docs). Calling it more than
/// once stacks hooks; the integrator must call it exactly once.
pub fn install_crash_hook(app_data_dir: &Path) {
    let _ = std::fs::create_dir_all(app_data_dir.join("crashes"));
    let dir: PathBuf = app_data_dir.to_path_buf();
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message: String = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Box<dyn Any>".to_string()
        };
        let mut record = serde_json::json!({
            "timestamp": unix_now_secs(),
            "source": "main",
            "type": "panic",
            "error": message,
        });
        if let Some(location) = info.location() {
            record["context"] = serde_json::Value::String(format!(
                "{}:{}:{}",
                location.file(),
                location.line(),
                location.column()
            ));
        }
        if let Err(error) = append_crash_record(&dir, &record) {
            eprintln!("[crash] failed to append panic report: {error}");
        }
        previous_hook(info);
    }));
}

/// Renderer error report: appends one JSON line to
/// `<app_data_dir>/crashes/crash.log` (creating `crashes/` as needed) and
/// returns `()`. Fire-and-forget like Electron's `ipcRenderer.send` +
/// `reportError`: filesystem failures are logged to stderr, never thrown
/// back into the renderer. NO network anywhere — parity with the fork's
/// local-only `crash-reporter.ts`, which only logs locally.
///
/// Frontend: `invoke('crash_report', { error, context? })`; `context` is an
/// opaque string (the shim JSON-stringifies structured context). An empty
/// `error` is dropped, matching the Electron handler's `if (!message)
/// return`.
#[tauri::command]
pub fn crash_report(app: tauri::AppHandle, error: String, context: Option<String>) {
    if error.is_empty() {
        return;
    }
    let app_data_dir = match app.path().app_data_dir() {
        Ok(dir) => dir,
        Err(path_error) => {
            eprintln!("[crash] app_data_dir unavailable: {path_error}");
            return;
        }
    };
    let mut record = serde_json::json!({
        "timestamp": unix_now_secs(),
        "source": "renderer",
        "type": "renderer-error",
        "error": error,
    });
    if let Some(context) = context {
        record["context"] = serde_json::Value::String(context);
    }
    if let Err(io_error) = append_crash_record(&app_data_dir, &record) {
        eprintln!("[crash] failed to append crash report: {io_error}");
    }
}

/// Auto-updater status. Always the disabled state: the Electron fork sets
/// `updatesEnabled = false` and never wires `electron-updater`, so no check
/// is ever run and no status is ever broadcast. There is deliberately no
/// `updater_subscribe` command — the frontend shim's `updater.onStatus` is a
/// no-op subscription (see module docs).
#[derive(Serialize)]
pub struct UpdaterStatus {
    pub enabled: bool,
    pub state: &'static str,
}

/// Frontend: `invoke('updater_status')` -> `{ enabled: false, state:
/// "disabled" }`. Never fails and never touches the network.
#[tauri::command]
pub fn updater_status() -> UpdaterStatus {
    UpdaterStatus {
        enabled: false,
        state: "disabled",
    }
}

/// Frontend: `invoke('updater_download')`. Always
/// `Err("auto-update is disabled in this build")` — in Electron this handler
/// is never even registered when updates are disabled, so there is nothing
/// to download from and no release feed is ever polled.
#[tauri::command]
pub fn updater_download() -> Result<(), String> {
    Err(AUTO_UPDATE_DISABLED.to_string())
}

/// Frontend: `invoke('updater_install')`. Always
/// `Err("auto-update is disabled in this build")` — same never-wired
/// semantics as `updater_download`; in particular this never quits the app
/// (Electron's install path quits through the guarded quit flow only when
/// the updater is wired, which it is not in this build).
#[tauri::command]
pub fn updater_install() -> Result<(), String> {
    Err(AUTO_UPDATE_DISABLED.to_string())
}

/// Honest stock cloud configuration. `configured` is `false` and both
/// endpoint fields are empty: no `VITE_OPENREEL_CLOUD_URL`-equivalent is set
/// for this Rust shell, and the renderer default
/// (`CLOUD_URL_CONFIGURED = false`, `http://localhost:8787` fallback) is not
/// a configured deployment. Field names are camelCase to match the
/// frontend-facing shape the shim exposes.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStatus {
    pub configured: bool,
    pub collab_server: &'static str,
    pub share_api: &'static str,
}

/// Frontend: `invoke('cloud_get_status')` ->
/// `{ configured: false, collabServer: "", shareApi: "" }`.
#[tauri::command]
pub fn cloud_get_status() -> CloudStatus {
    CloudStatus {
        configured: false,
        collab_server: "",
        share_api: "",
    }
}

/// Options for `cloud_fetch`, mirroring the preload `cloud.fetch` options
/// (`{ method?, headers?, body?, baseUrl? }`).
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct CloudFetchOptions {
    pub method: Option<String>,
    pub headers: Option<std::collections::HashMap<String, String>>,
    pub body: Option<String>,
    pub base_url: Option<String>,
}

/// Stub for the preload `cloud.fetch(service, path, options?)` method
/// (the only method in the Electron `cloud` namespace). Always
/// `Err("cloud not configured")`: this Rust shell configures no cloud/AI
/// endpoint and holds no API keys, so no request is ever built or sent.
/// (Divergence, documented in the module docs: Electron's
/// `main/ipc/cloud.ts` `cloudFetch` is a functional keychain-backed proxy;
/// reviving that here needs the keychain/API-proxy parity work first.)
///
/// Arguments are accepted in both shapes the shim may send — flattened
/// (`{ service, path, method?, headers?, body?, baseUrl? }`) or nested
/// (`{ service, path, options: { … } }`) — and ignored either way.
///
/// Deliberately NOT a Tauri command: the invocable `cloud_fetch`
/// is the functional `commands::cloud::cloud_fetch` (T401/E0428 —
/// duplicate command name); this stub stays unregistered dead code.
#[allow(dead_code)]
pub fn cloud_fetch(
    service: String,
    path: String,
    options: Option<CloudFetchOptions>,
    method: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
    body: Option<String>,
    base_url: Option<String>,
) -> Result<(), String> {
    let _ = (&service, &path, &options, &method, &headers, &body, &base_url);
    Err(CLOUD_NOT_CONFIGURED.to_string())
}
