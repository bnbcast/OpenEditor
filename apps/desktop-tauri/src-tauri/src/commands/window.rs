//! Window controls + unsaved-changes close guard (Tauri 2 port of the Electron
//! `main/lifecycle.ts` + `main/window-controls.ts` + preload `win.*`/`lifecycle.*`).
//!
//! ## Integrator wiring (lib.rs / commands/mod.rs are owned by the integrator)
//!
//! 1. Declare the module in `src/commands/mod.rs`:
//!
//!    ```text
//!    pub mod window;
//!    ```
//!
//! 2. Add every command below to the ONE `generate_handler![...]` list:
//!    `commands::window::win_minimize`, `win_maximize_toggle`, `win_close`,
//!    `win_is_maximized`, `win_start_dragging`, `win_set_title`,
//!    `win_focus_main`, `lifecycle_reply`, `lifecycle_flush_reply`,
//!    `ui_show_load_error`.
//!    (`win_focus_main` is an integrator append: it must be added to the
//!    handler list by whoever wires `lib.rs`; it was appended here so a
//!    second launch — single-instance argv with no files, or an OS
//!    open-files/reopen event — can focus the existing `main` window
//!    instead of building a new instance/window. Rust callbacks that
//!    need the same behaviour without IPC (e.g. the single-instance
//!    `init` callback in `lib.rs`, which currently inlines
//!    `show()`/`set_focus()`) can call the plain helper
//!    `commands::window::focus_main_window(app)` directly; it returns
//!    `false` when no `main` window exists yet.)
//!
//! 3. Guard every close. Pick ONE of (a)/(b) — wiring both is harmless (the
//!    in-progress set in this module dedups) but wasteful:
//!
//!    (a) Builder-wide (also covers windows created after startup):
//!
//!    ```text
//!    use tauri::Manager as _;
//!    tauri::Builder::default()
//!        .on_window_event(|window, event| {
//!            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
//!                let label = window.label().to_string();
//!                if label != "main" || commands::window::is_force_close(&label) {
//!                    return; // aux windows close freely; forced windows finish closing
//!                }
//!                api.prevent_close(); // async guard cannot run inside this sync closure
//!                if let Some(webview) = window.app_handle().get_webview_window(&label) {
//!                    let _detached = tauri::async_runtime::spawn(async move {
//!                        commands::window::handle_close_requested(webview).await;
//!                    });
//!                }
//!            }
//!        })
//!    ```
//!
//!    (b) Per-window listeners for windows existing at `.setup()` time
//!    (windows created later need another `install_close_guard` call):
//!
//!    ```text
//!    .setup(|app| {
//!        commands::window::install_close_guard(app.handle());
//!        Ok(())
//!    })
//!    ```
//!
//! 4. Quit path: `.run()` cannot intercept `ExitRequested`, so switch to
//!    `.build(...)` + `app.run(...)` and route app-initiated quits
//!    (Cmd+Q / `AppHandle::exit`) through the same guard instead of exiting
//!    past unsaved work:
//!
//!    ```text
//!    use tauri::Manager as _;
//!    app.run(|app_handle, event| {
//!        if let tauri::RunEvent::ExitRequested { api, .. } = event {
//!            commands::window::mark_quitting();
//!            match app_handle.get_webview_window("main") {
//!                Some(main) if !commands::window::is_force_close("main") => {
//!                    api.prevent_exit();
//!                    let _detached = tauri::async_runtime::spawn(async move {
//!                        commands::window::handle_close_requested(main).await;
//!                    });
//!                }
//!                _ => {} // no guarded window left: allow the exit (run will-quit cleanup here, e.g. stop MCP)
//!            }
//!        }
//!    });
//!    ```
//!
//!    `handle_close_requested` clears the quitting flag on Cancel /
//!    dialog-error / flush-failure (mirroring Electron `quitting = false`)
//!    and, once the user confirms, emits `openreel:about-to-quit` before
//!    `destroy()`-ing the main window; destroying the last window re-fires
//!    `ExitRequested`, which the snippet above then lets through.
//!
//! 5. Frontend shim contract (the JS bridge agent): listen for
//!    `openreel:query-unsaved` / `openreel:flush-before-close` (no meaningful
//!    payload), run the existing `onQueryUnsaved` / `onFlush` handlers, then
//!    `invoke('lifecycle_reply', { dirty })` /
//!    `invoke('lifecycle_flush_reply', { ok })` (`windowLabel` is accepted
//!    but never trusted — see the reply commands). Map `win.minimize()` etc.
//!    to `invoke('win_minimize')`, `win_maximize_toggle`, `win_close`,
//!    `win_is_maximized`.
//!
//! No extra capability permission is needed for these app commands, but the
//! windows that invoke them must be listed in a capability's `windows`
//! (`capabilities/default.json` already covers `main`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, WebviewWindow, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult};
use tokio::sync::oneshot;
use tokio::time::timeout;

/// Main -> renderer: answer with `invoke('lifecycle_reply', { dirty })`.
/// (Electron: `openreel:lifecycle:unsavedQuery`, no payload.)
pub const EVENT_QUERY_UNSAVED: &str = "openreel:query-unsaved";
/// Main -> renderer: flush pending saves, then reply via
/// `invoke('lifecycle_flush_reply', { ok })`.
/// (Electron: `openreel:lifecycle:flush`, no payload.)
pub const EVENT_FLUSH_BEFORE_CLOSE: &str = "openreel:flush-before-close";
/// Main -> renderer, emitted just before a confirmed close destroys the
/// window so the integrator/JS side can run last-moment cleanup hooks.
/// (No Electron equivalent; Electron used `app.quit()`/`will-quit` instead.)
pub const EVENT_ABOUT_TO_QUIT: &str = "openreel:about-to-quit";

/// Electron `requestFromRenderer(..., 1500)` for the dirty query.
pub const UNSAVED_QUERY_TIMEOUT_MS: u64 = 1500;
/// Electron `requestFromRenderer(..., 8000)` for the save flush.
pub const FLUSH_TIMEOUT_MS: u64 = 8000;

/// The only window label the unsaved guard applies to (every other window is
/// destroyed directly, mirroring Electron attaching the guard only to editor
/// windows). Matches the `main` window in `tauri.conf.json`.
const GUARDED_LABEL: &str = "main";

/// Pending main->renderer questions keyed by window label. At most one entry
/// per label: registering a new question drops the previous sender, so the
/// superseded awaiter resolves as NO_REPLY (fail-safe) instead of hanging.
type PendingMap = Mutex<HashMap<String, oneshot::Sender<bool>>>;

/// Awaits `lifecycle_reply` for a window. Electron equivalent:
/// `ipcMain.on(lifecycleUnsavedReply)` filtered to the closing window's
/// `webContents` (the Tauri reply commands authenticate via the injected
/// calling `WebviewWindow` instead).
static UNSAVED_PENDING: LazyLock<PendingMap> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// Awaits `lifecycle_flush_reply` for a window (Electron: `lifecycleFlushed`).
static FLUSH_PENDING: LazyLock<PendingMap> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Windows that passed the guard and may close freely (Electron: the
/// `forceClose` WeakSet). Keyed by label because Tauri has no per-window
/// object identity to key a WeakSet on; entries are removed again in
/// `finalize_close` before `destroy()`, so a later window reusing the label
/// (e.g. a recreated `main`) is guarded normally.
static FORCE_CLOSE_LABELS: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
/// Windows whose guard is currently running (Electron: the `handling`
/// WeakSet), so duplicate close requests (impatient double-click) are ignored.
/// `HandlingGuard` removes the entry on every exit path, including panics.
static HANDLING_LABELS: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
/// True once an app-wide quit has been requested (Electron: `quitting`, set
/// via `markQuitting()` from `before-quit`). The integrator's
/// `ExitRequested` handler consults it to let a confirmed quit proceed and
/// re-routes an unconfirmed one through the guard; cleared on any abort.
static QUITTING: AtomicBool = AtomicBool::new(false);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A poisoned lock only means a previous holder panicked; the state inside
    // (labels/pending flags) stays meaningful, and refusing to lock here
    // would strand a window half-closed. Recover and carry on.
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn err_string<E: std::fmt::Display>(error: E) -> String {
    error.to_string()
}

/// Whether `label` has passed the guard and may close without re-prompting.
/// Integrator hooks (`on_window_event` / `ExitRequested`) check this before
/// calling `api.prevent_close()`/`api.prevent_exit()`.
#[allow(dead_code)]
pub fn is_force_close(label: &str) -> bool {
    lock(&*FORCE_CLOSE_LABELS).contains(label)
}

/// Mark an app-wide quit in progress. Call from the integrator's
/// `RunEvent::ExitRequested` arm before routing to the guard (Electron:
/// `markQuitting()` from `app.on("before-quit")`).
#[allow(dead_code)]
pub fn mark_quitting() {
    QUITTING.store(true, Ordering::SeqCst);
}

/// Whether an app-wide quit is currently in progress.
#[allow(dead_code)]
pub fn is_quitting() -> bool {
    QUITTING.load(Ordering::SeqCst)
}

/// Abort any in-progress quit so a later close re-prompts from scratch
/// (Electron assigns `quitting = false` on Cancel, dialog error, and
/// flush failure).
fn clear_quitting() {
    QUITTING.store(false, Ordering::SeqCst);
}

/// RAII removal from `HANDLING_LABELS`; held across the guard's awaits so
/// duplicate close events are ignored for the whole prompt/query/flush flow.
struct HandlingGuard(String);

impl Drop for HandlingGuard {
    fn drop(&mut self) {
        lock(&*HANDLING_LABELS).remove(&self.0);
    }
}

fn register_pending(pending: &'static PendingMap, label: &str) -> oneshot::Receiver<bool> {
    let (sender, receiver) = oneshot::channel();
    lock(pending).insert(label.to_string(), sender);
    receiver
}

fn resolve_pending(pending: &PendingMap, label: &str, value: bool) -> bool {
    // `remove` first: a late/duplicate reply after the timeout finds no
    // entry and is dropped, exactly like Electron removing its reply
    // listener once the request settles. `false` = nobody was waiting.
    match lock(pending).remove(label) {
        Some(sender) => sender.send(value).is_ok(),
        None => false,
    }
}

fn drop_pending(pending: &PendingMap, label: &str) {
    lock(pending).remove(label);
}

/// Ask the renderer a yes/no question and await its reply.
///
/// Returns `None` for Electron's `NO_REPLY` sentinel: the window could not
/// be emitted to, the reply never arrived within `timeout_ms`, or the
/// channel closed early. Callers must fail safe on `None` (treat an
/// unanswered dirty query as dirty; treat an unanswered flush as failed) —
/// a non-answer must never be read as "clean" or "saved".
async fn request_from_renderer(
    window: &WebviewWindow,
    event: &str,
    pending: &'static PendingMap,
    timeout_ms: u64,
) -> Option<bool> {
    let label = window.label().to_string();
    // Register before emitting (Electron registers its reply listener before
    // `webContents.send`), so a fast reply can never race past us.
    let receiver = register_pending(pending, &label);
    if window.emit(event, ()).is_err() {
        // Window already gone (Electron: `win.isDestroyed()` -> NO_REPLY).
        drop_pending(pending, &label);
        return None;
    }
    match timeout(Duration::from_millis(timeout_ms), receiver).await {
        Ok(Ok(value)) => Some(value),
        _ => {
            drop_pending(pending, &label);
            None
        }
    }
}

#[allow(dead_code)]
enum UnsavedChoice {
    Save,
    DontSave,
    Cancel,
}

/// Show the unsaved-changes dialog on a blocking thread.
///
/// Copy/buttons mirror Electron's `lifecycle.ts` exactly (the English
/// `nativeT` sources; localization is not threaded through yet):
/// warning, title "Unsaved changes", buttons Save / Don't Save / Cancel,
/// Save pre-selected. Tauri has no 3-custom-button preset, so the labels
/// ride on `YesNoCancelCustom` (Yes=Save, No=Don't Save, Cancel=Cancel);
/// both the enum results and the custom-label string results are accepted.
/// Any dialog/spawn failure maps to `Cancel` (Electron catches the
/// rejecting `showMessageBox` and treats it as Cancel).
async fn show_unsaved_dialog(app: AppHandle) -> UnsavedChoice {
    let joined = tauri::async_runtime::handle().spawn_blocking(move || {
        app.dialog()
            .message("Do you want to save the changes to your project?")
            .title("Unsaved changes")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::YesNoCancelCustom(
                "Save".to_string(),
                "Don't Save".to_string(),
                "Cancel".to_string(),
            ))
            .blocking_show_with_result()
    });
    let result = match joined.await {
        Ok(result) => result,
        Err(error) => {
            eprintln!("[lifecycle] unsaved-changes dialog failed: {error}");
            return UnsavedChoice::Cancel;
        }
    };
    match result {
        MessageDialogResult::Yes | MessageDialogResult::Ok => UnsavedChoice::Save,
        MessageDialogResult::No => UnsavedChoice::DontSave,
        MessageDialogResult::Custom(ref label) if label == "Save" => UnsavedChoice::Save,
        MessageDialogResult::Custom(ref label) if label == "Don't Save" => UnsavedChoice::DontSave,
        // Cancel, plus every unknown/custom result: fail safe, keep the window.
        _ => UnsavedChoice::Cancel,
    }
}

/// Show the "Could not save" error dialog after a failed flush. Errors are
/// logged and swallowed (Electron logs a rejecting dialog and carries on);
/// the window stays open either way so the user can retry or save manually.
async fn show_could_not_save_dialog(app: AppHandle) {
    let joined = tauri::async_runtime::handle().spawn_blocking(move || {
        // Tauri's message builder has no separate detail field (Electron's
        // `detail:`), so Electron's detail sentence is folded into the
        // message body to keep the full copy.
        let _ = app
            .dialog()
            .message(
                "Your changes could not be saved.\n\n\
                 Your project is still open so you can try again or save it manually.",
            )
            .title("Could not save")
            .kind(MessageDialogKind::Error)
            .buttons(MessageDialogButtons::OkCustom("OK".to_string()))
            .blocking_show();
    });
    if let Err(error) = joined.await {
        eprintln!("[lifecycle] could-not-save dialog failed: {error}");
    }
}

/// The confirmed-close path (Electron `finalizeClose`): let the window
/// through, notify would-be quit hooks, flush pending window geometry,
/// then force-destroy it. `destroy()` emits no `CloseRequested`, so the
/// guard cannot re-enter; the force flag is cleared first (per the spec
/// order) because the still-held `HandlingGuard` keeps ignoring duplicate
/// close events until the guard function returns, and clearing it here
/// means a destroyed-then-recreated window with the same label is guarded
/// afresh.
fn finalize_close(window: &WebviewWindow) {
    let label = window.label().to_string();
    lock(&*FORCE_CLOSE_LABELS).insert(label.clone());
    let _ = window.emit(EVENT_ABOUT_TO_QUIT, ());
    lock(&*FORCE_CLOSE_LABELS).remove(&label);
    // Flush debounced window-state BEFORE destroy (T284 gap 1): the
    // final-exit flush in `lib.rs` runs only after this destroy (on the
    // re-fired `ExitRequested`), when `main` no longer exists and
    // `flush_pending` is a no-op — geometry changed within the 500 ms
    // debounce window of a quit would otherwise be lost. Flushing here,
    // while `main` still exists, captures the final geometry. There is
    // no separate `app.exit` path in this function: `destroy()` of the
    // last window is what re-fires `ExitRequested`.
    crate::window_state::flush_pending(window.app_handle());
    let _ = window.destroy();
}

/// Run the unsaved-changes guard for a window whose close was already
/// prevented by the caller (see the module-level wiring snippets).
///
/// - Non-`main` windows are destroyed directly (no renderer has unsaved
///   editor state for them).
/// - Query the renderer (1.5 s); NO_REPLY / channel error = dirty (fail-safe).
/// - Clean -> destroy. Dirty -> Save / Don't Save / Cancel dialog.
/// - Don't Save -> destroy. Cancel (including dialog failure) -> window
///   stays open, any in-progress quit is aborted.
/// - Save -> ask the renderer to flush (8 s); only an explicit `true`
///   destroys the window, anything else keeps it open behind the
///   "Could not save" dialog.
#[allow(dead_code)]
pub async fn handle_close_requested(window: WebviewWindow) {
    let label = window.label().to_string();
    if label != GUARDED_LABEL {
        let _ = window.destroy();
        return;
    }
    if is_force_close(&label) {
        // Already passed the guard; the caller prevented this close, so
        // complete it instead of stranding the window open.
        let _ = window.destroy();
        return;
    }
    if !lock(&*HANDLING_LABELS).insert(label.clone()) {
        return; // guard already running for this window — ignore the duplicate
    }
    let _handling = HandlingGuard(label);

    let dirty_reply = request_from_renderer(
        &window,
        EVENT_QUERY_UNSAVED,
        &UNSAVED_PENDING,
        UNSAVED_QUERY_TIMEOUT_MS,
    )
    .await;
    // Fail safe: NO_REPLY (None) counts as possibly dirty, exactly like
    // Electron's `dirtyReply === NO_REPLY ? true : Boolean(dirtyReply)`.
    let dirty = matches!(dirty_reply, None | Some(true));
    if !dirty {
        finalize_close(&window);
        return;
    }

    match show_unsaved_dialog(window.app_handle().clone()).await {
        UnsavedChoice::Cancel => {
            clear_quitting();
        }
        UnsavedChoice::DontSave => finalize_close(&window),
        UnsavedChoice::Save => {
            let flush_reply = request_from_renderer(
                &window,
                EVENT_FLUSH_BEFORE_CLOSE,
                &FLUSH_PENDING,
                FLUSH_TIMEOUT_MS,
            )
            .await;
            // Only an explicit `true` confirms the save (Electron:
            // `flushReply === true`); NO_REPLY/`false` keeps the window open.
            let flushed = matches!(flush_reply, Some(true));
            if flushed {
                finalize_close(&window);
            } else {
                clear_quitting();
                show_could_not_save_dialog(window.app_handle().clone()).await;
            }
        }
    }
}

/// Attach the close guard to every window that currently exists, via
/// per-window `on_window_event` listeners (the alternative to the
/// Builder-wide `.on_window_event(...)` wiring — see module docs).
/// Windows created afterwards are not covered; call this again, or prefer
/// the Builder wiring when windows are created dynamically.
#[allow(dead_code)]
pub fn install_close_guard(app: &AppHandle) {
    for window in app.webview_windows().into_values() {
        let listener_window = window.clone();
        window.on_window_event(move |event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if is_force_close(listener_window.label()) {
                    return; // let the confirmed close proceed normally
                }
                api.prevent_close();
                let target = listener_window.clone();
                // Detached by design: this sync listener cannot await the
                // guard (renderer query + dialog), and dropping the
                // JoinHandle detaches rather than cancels the task. The
                // guard returns () and handles/logs its own failures.
                let _detached = tauri::async_runtime::spawn(async move {
                    handle_close_requested(target).await;
                });
            }
        });
    }
}

/// Minimize the calling window (JS: `window.openreel.win.minimize()`).
#[tauri::command]
pub fn win_minimize(window: WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(err_string)
}

/// Toggle the calling window between maximized and restored, returning the
/// resulting maximized state (JS: `win.toggleMaximize()`; Electron ignores
/// the return, the Tauri shim may surface it). Mirrors Electron's
/// `applyWindowControl`: check `isMaximized()` first, then act.
#[tauri::command]
pub fn win_maximize_toggle(window: WebviewWindow) -> Result<bool, String> {
    if window.is_maximized().map_err(err_string)? {
        window.unmaximize().map_err(err_string)?;
        Ok(false)
    } else {
        window.maximize().map_err(err_string)?;
        Ok(true)
    }
}

/// Ask the calling window to close (JS: `win.close()`). Uses `close()`,
/// NOT `destroy()`: `close()` emits `CloseRequested`, so the unsaved guard
/// runs exactly as for an OS-level close (titlebar X). With no guard wired
/// the close simply proceeds.
#[tauri::command]
pub fn win_close(window: WebviewWindow) -> Result<(), String> {
    window.close().map_err(err_string)
}

/// Whether the calling window is currently maximized (JS: `win.isMaximized()`).
#[tauri::command]
pub fn win_is_maximized(window: WebviewWindow) -> Result<bool, String> {
    window.is_maximized().map_err(err_string)
}

/// Start a native drag of the calling window, for a custom (frameless)
/// titlebar to call on mousedown. No-op on Android/iOS, where the desktop
/// dragging API does not exist.
#[tauri::command]
pub fn win_start_dragging(window: WebviewWindow) -> Result<(), String> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = &window;
        Ok(())
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        window.start_dragging().map_err(err_string)
    }
}

/// Set the calling window's title.
#[tauri::command]
pub fn win_set_title(window: WebviewWindow, title: String) -> Result<(), String> {
    window.set_title(&title).map_err(err_string)
}

/// Answer the `openreel:query-unsaved` question: `dirty = true` means the
/// renderer holds unsaved changes.
///
/// The window whose renderer is asking is identified by Tauri's injected
/// `window` argument — the equivalent of Electron checking
/// `event.sender === win.webContents` — so the JS-supplied `windowLabel`
/// is accepted for contract compatibility but only used as a fallback if
/// the injected window somehow has no label; it is never trusted to
/// redirect another window's reply. Returns whether a guard was waiting.
#[tauri::command]
pub fn lifecycle_reply(
    window: WebviewWindow,
    window_label: Option<String>,
    dirty: bool,
) -> bool {
    let label = authoritative_label(&window, window_label.as_deref());
    resolve_pending(&UNSAVED_PENDING, &label, dirty)
}

/// Answer the `openreel:flush-before-close` question: `ok = true` only if
/// the renderer successfully persisted pending changes. Same sender
/// authentication as `lifecycle_reply`; `windowLabel` is optional and
/// untrusted. Returns whether a guard was waiting.
#[tauri::command]
pub fn lifecycle_flush_reply(
    window: WebviewWindow,
    window_label: Option<String>,
    ok: bool,
) -> bool {
    let label = authoritative_label(&window, window_label.as_deref());
    resolve_pending(&FLUSH_PENDING, &label, ok)
}

/// The calling window's own label, with the JS-supplied label as a
/// last-resort fallback (injected windows always carry their real label).
fn authoritative_label(window: &WebviewWindow, supplied: Option<&str>) -> String {
    let own = window.label();
    if own.is_empty() {
        supplied.unwrap_or(GUARDED_LABEL).to_string()
    } else {
        own.to_string()
    }
}

/// Bring the existing `main` window to the foreground: restore it if
/// minimized, show it, then focus it. Returns `true` if a `main` window
/// was found (the focus ops are best-effort — individual OS errors are
/// swallowed since this returns a plain found/not-found signal), `false`
/// if no `main` window exists yet (startup race, or it was already
/// closed), so callers can fall back to creating one.
///
/// Shared by the `win_focus_main` command and by Rust-side callbacks
/// that must not build a second instance/window: a single-instance
/// second launch whose argv queued no files, and OS open-files/reopen
/// events for an already-running app. Centralizes the show/focus
/// sequence previously inlined in the `lib.rs` single-instance callback
/// (there, call this helper in place of the inline
/// `window.show()`/`window.set_focus()`).
#[allow(dead_code)]
pub fn focus_main_window(app: &AppHandle) -> bool {
    let Some(window) = app.get_webview_window(GUARDED_LABEL) else {
        return false;
    };
    if window.is_minimized().unwrap_or(false) {
        let _ = window.unminimize();
    }
    let _ = window.show();
    let _ = window.set_focus();
    true
}

/// Focus the existing `main` window (restore if minimized, show, focus);
/// returns whether a `main` window was found. For a second launch /
/// OS open-files event reaching an already-running instance: focus the
/// running editor instead of opening a duplicate. See
/// `focus_main_window` for the Rust-callback form.
///
/// Integrator: append `commands::window::win_focus_main` to the
/// `generate_handler![...]` list in `lib.rs` (see module docs, wiring
/// step 2).
#[tauri::command]
pub fn win_focus_main(app: AppHandle) -> bool {
    focus_main_window(&app)
}

/// Whether a load-error dialog is currently on screen. In-progress dedup
/// only (cleared as soon as the dialog returns): a permanent latch would
/// suppress the prompt for a failure that recurs after a reload, while
/// stacking dialogs is what must be prevented here. The frontend bridge
/// additionally latches once per page load.
static LOAD_ERROR_DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

#[allow(dead_code)]
enum LoadErrorChoice {
    Reload,
    Quit,
}

/// Show the Reload/Quit load-failure dialog on a blocking thread and map
/// the answer. Mirrors the proposed Electron `did-fail-load` dialog
/// (title "Failed to load", error kind, Reload / Quit buttons): the
/// plugin-dialog v2 button enum has no two-button Yes/No-custom variant,
/// so the labels ride on `OkCancelCustom` (OK=Reload, Cancel=Quit);
/// both the enum results and the custom-label string results are
/// accepted, as in `show_unsaved_dialog`. An unknown
/// or dismissed result defaults to Reload (retrying is recoverable;
/// surprise-exiting is not). Returns `None` when the dialog itself could
/// not be shown (spawn failure), so the caller can take no action instead
/// of silently reloading into a loop.
async fn show_load_error_dialog(app: AppHandle, message: String) -> Option<LoadErrorChoice> {
    // Char-boundary-safe truncation: the detail is diagnostic text from
    // the renderer, not copy to trust unbounded into a native dialog.
    let detail: String = message.trim().chars().take(500).collect();
    let body = if detail.is_empty() {
        "OpenEditor could not finish loading its interface.".to_string()
    } else {
        format!("OpenEditor could not finish loading its interface.\n\n{detail}")
    };
    let joined = tauri::async_runtime::handle().spawn_blocking(move || {
        app.dialog()
            .message(body)
            .title("Failed to load")
            .kind(MessageDialogKind::Error)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Reload".to_string(),
                "Quit".to_string(),
            ))
            .blocking_show_with_result()
    });
    let result = match joined.await {
        Ok(result) => result,
        Err(error) => {
            eprintln!("[ui] load-error dialog failed: {error}");
            return None;
        }
    };
    Some(match result {
        MessageDialogResult::Ok => LoadErrorChoice::Reload,
        MessageDialogResult::Custom(ref label) if label == "Reload" => LoadErrorChoice::Reload,
        MessageDialogResult::Cancel => LoadErrorChoice::Quit,
        MessageDialogResult::Custom(ref label) if label == "Quit" => LoadErrorChoice::Quit,
        // Dismissed/unknown: default to the retryable choice.
        _ => LoadErrorChoice::Reload,
    })
}

/// Report a frontend load failure: show a native Reload/Quit dialog for
/// the calling window. Reload reloads that window; Quit exits the app
/// with code 1 via `AppHandle::exit` (which `lib.rs` routes through its
/// `ExitRequested` unsaved-changes guard while `main` exists — a renderer
/// that failed to load will simply time out that query as dirty).
///
/// There is deliberately no `install_load_error_hook`: Electron can
/// observe `webContents.on('did-fail-load')` in the main process, but
/// Tauri 2 exposes no page-load-failure event on `WindowEvent` in this
/// build, so Rust cannot detect load failures on its own — frontend
/// detection invoking this command is the primary (only) channel, and a
/// hook-shaped no-op would fake coverage it does not have. Consequently
/// a failure of the very first entry chunk is still invisible: the
/// bridge code that would report it never runs. Concurrent/duplicate
/// reports while the dialog is open are dropped (`Ok(())`); a dialog
/// that fails to show is logged and takes no action.
///
/// Integrator: append `commands::window::ui_show_load_error` to the
/// `generate_handler![...]` list in `lib.rs` (see module docs, wiring
/// step 2).
#[tauri::command]
pub async fn ui_show_load_error(
    app: AppHandle,
    window: WebviewWindow,
    message: String,
) -> Result<(), String> {
    if LOAD_ERROR_DIALOG_OPEN.swap(true, Ordering::SeqCst) {
        return Ok(()); // a load-error dialog is already on screen
    }
    let choice = show_load_error_dialog(app.clone(), message).await;
    // Clear before acting so a failure after a reload can prompt again.
    LOAD_ERROR_DIALOG_OPEN.store(false, Ordering::SeqCst);
    match choice {
        Some(LoadErrorChoice::Reload) => window.reload().map_err(err_string),
        Some(LoadErrorChoice::Quit) => {
            app.exit(1);
            Ok(())
        }
        None => Ok(()),
    }
}
