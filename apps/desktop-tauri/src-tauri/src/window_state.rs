//! Main-window state persistence (Tauri 2 port; DUI2#4 — confirmed absent
//! before this module: no `window-state.json` reader/writer existed in the
//! Tauri shell, so the editor always reopened at the `tauri.conf.json`
//! size/position and never remembered being maximized).
//!
//! On-disk format — `<app_data_dir>/window-state.json` (the same per-app
//! data dir `paths.rs` / `commands::services` already use), written
//! atomically (sibling temp file + rename):
//!
//! ```json
//! {
//!   "bounds": { "x": 120, "y": 40, "width": 1600, "height": 900 },
//!   "maximized": false
//! }
//! ```
//!
//! `bounds` are the window's NORMAL (unmaximized) OUTER bounds in PHYSICAL
//! pixels — exactly what `outer_position()` / `outer_size()` return, and
//! the same coordinate space as `Monitor::position()` / `size()`, so no
//! scale-factor conversion is needed anywhere in this module. While the
//! window is maximized only `maximized: true` is updated and the last
//! normal bounds are preserved (the `getNormalBounds()` equivalent), so
//! restoring later reproduces the pre-maximize geometry.
//!
//! ---------------------------------------------------------------------------
//! INTEGRATOR WIRING (lib.rs only — this module registers nothing itself;
//! do not edit lib.rs from this file's agent, the integrator applies this)
//!
//! 1. Declare the module at the crate root in `src/lib.rs` (this file lives
//!    in `src/window_state.rs`, NOT under `src/commands/`):
//!
//!    ```text
//!    pub mod window_state;
//!    ```
//!
//! 2. In the existing `.setup(|app| ...)` closure, restore the saved
//!    geometry onto the config-created `main` window, THEN install the
//!    persistence listeners (minimal-diff path: keeps the `main` entry in
//!    `tauri.conf.json` `app.windows` untouched). `lib.rs` already has
//!    `use tauri::Manager as _;` (needed for `get_webview_window`):
//!
//!    ```text
//!    let (width, height, position) = window_state::initial_bounds(app.handle());
//!    if let Some(main) = app.get_webview_window("main") {
//!        if let Some((x, y)) = position {
//!            let _ = main.set_position(tauri::Position::Physical(
//!                tauri::PhysicalPosition::new(x, y),
//!            ));
//!        }
//!        let _ = main.set_size(tauri::Size::Physical(
//!            tauri::PhysicalSize::new(width, height),
//!        ));
//!        if window_state::load_state(app.handle())
//!            .map(|state| state.maximized)
//!            .unwrap_or(false)
//!        {
//!            let _ = main.maximize();
//!        }
//!    }
//!    window_state::install_window_state_persistence(app.handle());
//!    ```
//!
//!    Note the signature deviation from the shorthand spec (`load_state()`):
//!    `app_data_dir()` requires a handle (Tauri has no global), so the
//!    entry points take `&AppHandle` — `load_state(app.handle())`.
//!    Path-based twins (`load_state_from_path` / `save_state_to_path`) are
//!    provided for tests and for callers that already resolved the dir.
//!
//! 3. Builder alternative (only if the integrator removes `main` from
//!    `tauri.conf.json` and builds it in `setup` instead):
//!
//!    ```text
//!    let saved_maximized = window_state::load_state(app.handle())
//!        .map(|state| state.maximized)
//!        .unwrap_or(false);
//!    let (width, height, position) = window_state::initial_bounds(app.handle());
//!    let mut builder = tauri::WebviewWindowBuilder::new(
//!        app, "main", tauri::WebviewUrl::App("index.html".into()),
//!    )
//!    .title("OpenEditor")
//!    .decorations(false)
//!    .inner_size(width as f64, height as f64)
//!    .maximized(saved_maximized);
//!    if let Some((x, y)) = position {
//!        builder = builder.position(x as f64, y as f64);
//!    }
//!    let _main = builder.build()?;
//!    window_state::install_window_state_persistence(app.handle());
//!    ```
//!
//!    PHYSICAL-VS-LOGICAL WARNING for this path only: builder
//!    `.inner_size()` / `.position()` take LOGICAL pixels, while the
//!    stored/returned values are PHYSICAL. On a 125%-scaled display the
//!    builder path opens the window ~25% larger/further than saved. The
//!    setup path in step 2 avoids this by using `Position::Physical` /
//!    `Size::Physical`; prefer it. (If the builder path is used anyway,
//!    divide by the target monitor's `scale_factor()` first.)
//!
//! 4. Optional quit flush: the debounced writer saves ≤500 ms after the
//!    last move/resize, so a quit inside that window could lose the final
//!    geometry. In the final-exit arm of `app.run(...)` in `lib.rs`
//!    (next to `aux_destroy_all_windows` / `stop_mcp_server`) add:
//!
//!    ```text
//!    window_state::flush_pending(app_handle);
//!    ```
//!
//!    This is a no-op once `main` no longer exists.
//!
//! 5. No commands are registered and no capability permission is needed:
//!    listeners and the writer thread are backend-only. Windows created
//!    after `install_window_state_persistence` (aux windows) are NOT
//!    tracked — only the `main` window is, matching the Electron scope.
//!    If `main` is ever destroyed and recreated, call the installer again
//!    (the worker thread is started only once; re-installing re-attaches
//!    the listener and re-seeds the normal-bounds cache).
//!
//! FIRST-COMPILE RISK (monitor APIs): `Cargo.toml` pins only
//! `tauri = "2"` (any 2.x). The calls in `monitor_rects` /
//! `initial_bounds` — `AppHandle::available_monitors()`,
//! `AppHandle::primary_monitor()`, `AppHandle::monitor_from_point(x, y)`,
//! `Monitor::position()` / `Monitor::size()` — were verified against the
//! docs.rs tauri 2.9.5 (`/websites/rs_tauri` Context7) signatures at
//! writing time, but a differently-pinned 2.x could differ (most likely
//! candidate: `monitor_from_point` living on the window instead of the
//! app handle). This module was written on a machine with no cargo
//! toolchain, so it has NOT been compiled. If the first compile objects
//! in the monitor section: the safe degradation is to delete the
//! offending call — validation then falls back to "no monitors known"
//! → position `None` (OS default placement) with the saved size kept.
//! The persistence half (events/`outer_*`/`is_maximized`) mirrors APIs
//! already used in `commands/window.rs`, so it is the lower-risk half.
//! The step-2 snippet's `Position::Physical` / `Size::Physical`
//! conversions are likewise a first-compile check (fallback:
//! `set_position(tauri::PhysicalPosition::new(..))` /
//! `set_size(tauri::PhysicalSize::new(..))` directly).

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager as _, WebviewWindow, WindowEvent};

/// File name inside `app_data_dir()` (see module docs for the format).
pub const STATE_FILE_NAME: &str = "window-state.json";

/// The only window whose geometry is persisted (the `main` window in
/// `tauri.conf.json`); aux windows are deliberately not tracked.
pub const MAIN_WINDOW_LABEL: &str = "main";

/// Fallback size when no (usable) state file exists — mirrors the `main`
/// window size in `tauri.conf.json` (1600×900).
pub const DEFAULT_WIDTH: u32 = 1600;
/// Fallback size, see [`DEFAULT_WIDTH`].
pub const DEFAULT_HEIGHT: u32 = 900;

/// Debounce window for the writer thread: saves happen at most this long
/// after the last resize/move event settles.
const SAVE_DEBOUNCE_MS: u64 = 500;

/// Upper bound for a plausible saved dimension. Anything larger is treated
/// as corrupt/hand-edited garbage and discarded by `load_state` instead of
/// being handed to the window manager.
const MAX_SANE_DIMENSION: u32 = 16_384;

/// Normal (unmaximized) outer bounds in physical pixels. `x`/`y` are
/// signed because secondary monitors left of/above the primary have
/// negative origins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl WindowBounds {
    /// Whether the dimensions are plausible for a real window. Positions
    /// are unconstrained (any real monitor layout is legal).
    fn is_sane(&self) -> bool {
        (1..=MAX_SANE_DIMENSION).contains(&self.width)
            && (1..=MAX_SANE_DIMENSION).contains(&self.height)
    }
}

impl Default for WindowBounds {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
        }
    }
}

/// Persisted main-window state: normal bounds + whether the window was
/// maximized when last saved. `maximized` defaults to `false` when absent
/// so state files written without it still load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowState {
    pub bounds: WindowBounds,
    #[serde(default)]
    pub maximized: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            bounds: WindowBounds::default(),
            maximized: false,
        }
    }
}

/// Set by the window-event listener on every resize/move; consumed by the
/// debounce worker thread (see `spawn_save_worker`).
static DIRTY: AtomicBool = AtomicBool::new(false);
/// Guards one-time worker-thread startup; re-installs only re-attach the
/// listener (the worker loops for the process lifetime).
static WORKER_STARTED: AtomicBool = AtomicBool::new(false);
/// Last known NORMAL bounds, so a save triggered while maximized can keep
/// the pre-maximize geometry instead of storing monitor-sized bounds.
/// Seeded from disk at install time and refreshed on every unmaximized
/// capture.
static LAST_NORMAL_BOUNDS: Mutex<Option<WindowBounds>> = Mutex::new(None);
/// Uniquifies atomic-write temp files (mirrors `commands::services`).
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Same poison policy as `commands::window`: a panicked previous holder
    // does not invalidate the cached bounds.
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `<app_data_dir>/window-state.json`, or `None` when Tauri cannot resolve
/// the platform app-data dir.
pub fn state_path(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join(STATE_FILE_NAME))
}

/// Load persisted state from `path`. Returns `None` (never panics, never
/// blocks a launch) when the file is missing, unreadable, corrupt JSON,
/// or holds implausible dimensions; corrupt/implausible files are logged
/// to stderr so the discard is diagnosable, missing files are silent
/// (normal first-run case).
pub fn load_state_from_path(path: &Path) -> Option<WindowState> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            eprintln!(
                "[window-state] cannot read {}: {error}",
                path.display()
            );
            return None;
        }
    };
    match serde_json::from_str::<WindowState>(&raw) {
        Ok(state) if state.bounds.is_sane() => Some(state),
        Ok(state) => {
            eprintln!(
                "[window-state] ignoring implausible bounds in {}: {:?}",
                path.display(),
                state.bounds
            );
            None
        }
        Err(error) => {
            eprintln!(
                "[window-state] ignoring corrupt {}: {error}",
                path.display()
            );
            None
        }
    }
}

/// Load persisted state from `<app_data_dir>/window-state.json`.
/// `None` on first run or any read/parse problem (see
/// `load_state_from_path`).
pub fn load_state(app: &AppHandle) -> Option<WindowState> {
    state_path(app).and_then(|path| load_state_from_path(&path))
}

/// Atomically write `state` to `path`: serialize, write+sync a sibling
/// temp file, then rename over the destination (with the Windows
/// remove-then-rename fallback `commands::services` also uses). Parent
/// directories are created as needed. Implausible bounds are rejected
/// with `InvalidInput` before anything touches disk.
pub fn save_state_to_path(path: &Path, state: &WindowState) -> io::Result<()> {
    if !state.bounds.is_sane() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("implausible window bounds: {:?}", state.bounds),
        ));
    }
    let json = serde_json::to_string_pretty(state)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let counter = TMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), counter));

    let written = (|| -> io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }

    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first_error) => {
            // Windows rename can refuse to replace an existing destination
            // in some configurations; the debounced worker is the only
            // writer, so remove-then-rename cannot race another writer.
            let _ = std::fs::remove_file(path);
            match std::fs::rename(&tmp, path) {
                Ok(()) => Ok(()),
                Err(_) => {
                    let _ = std::fs::remove_file(&tmp);
                    Err(first_error)
                }
            }
        }
    }
}

/// Atomically write `state` to `<app_data_dir>/window-state.json`
/// (creating the directory first). See `save_state_to_path`.
pub fn save_state(app: &AppHandle, state: &WindowState) -> io::Result<()> {
    match state_path(app) {
        Some(path) => save_state_to_path(&path, state),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "app_data_dir unavailable",
        )),
    }
}

/// A monitor rectangle `(x, y, width, height)` in physical pixels.
type MonitorRect = (i32, i32, u32, u32);

/// Rectangles of all currently attached monitors (full monitor rect, not
/// work area — a window overlapping only the taskbar strip is still
/// visible/reachable, so full-rect intersection is the right test).
///
/// FIRST-COMPILE RISK: `AppHandle::available_monitors` /
/// `primary_monitor` verified against docs.rs tauri 2.9.5 at writing
/// time; delete either call if the pinned 2.x differs — the other plus
/// the `monitor_from_point` fallback in `initial_bounds` still cover the
/// normal cases, and an empty result degrades to position `None`.
fn monitor_rects(app: &AppHandle) -> Vec<MonitorRect> {
    let mut rects = Vec::new();
    if let Ok(monitors) = app.available_monitors() {
        for monitor in &monitors {
            let position = monitor.position();
            let size = monitor.size();
            rects.push((position.x, position.y, size.width, size.height));
        }
    }
    if rects.is_empty() {
        if let Ok(Some(monitor)) = app.primary_monitor() {
            let position = monitor.position();
            let size = monitor.size();
            rects.push((position.x, position.y, size.width, size.height));
        }
    }
    rects
}

/// Positive-area overlap test on `(x, y, width, height)` rects, computed
/// in `i64` so `x + width` cannot overflow near `i32` extremes. Rects
/// merely touching at an edge do not count as intersecting.
fn rects_intersect(
    a_x: i64,
    a_y: i64,
    a_width: u32,
    a_height: u32,
    b_x: i64,
    b_y: i64,
    b_width: u32,
    b_height: u32,
) -> bool {
    a_width > 0
        && a_height > 0
        && b_width > 0
        && b_height > 0
        && a_x < b_x + i64::from(b_width)
        && b_x < a_x + i64::from(a_width)
        && a_y < b_y + i64::from(b_height)
        && b_y < a_y + i64::from(a_height)
}

/// Clamp `value` to `max` when a positive cap is known (`0` = unknown, no
/// clamp). Used so a window saved on a large monitor does not reopen
/// larger than every currently attached monitor (e.g. after a monitor
/// was unplugged).
fn clamp_dimension(value: u32, max: u32) -> u32 {
    if max == 0 {
        value
    } else {
        value.min(max)
    }
}

/// Initial `(width, height, position)` for the `main` window: the saved
/// bounds, validated against the currently attached monitors.
///
/// - No saved state → [`DEFAULT_WIDTH`]×[`DEFAULT_HEIGHT`], position
///   `None` (OS default placement; matches `tauri.conf.json`).
/// - Saved state whose rect intersects any current monitor → saved size
///   (clamped to the largest current monitor) and `Some((x, y))`.
/// - Saved state completely off-screen (monitor unplugged since last
///   run) → saved size (still clamped) but position `None`, so the OS
///   places the window on a visible display instead of stranding it.
/// - Monitors unenumerable (API error/empty) → `monitor_from_point` on
///   the saved center is the fallback check; if that also fails, the
///   saved size is kept with position `None`. Validation failure must
///   never block or crash a launch.
///
/// Returned values are PHYSICAL pixels (see module docs). The saved
/// `maximized` flag is intentionally not part of the tuple — read it via
/// `load_state` (integrator snippet step 2/3).
pub fn initial_bounds(app: &AppHandle) -> (u32, u32, Option<(i32, i32)>) {
    let Some(state) = load_state(app) else {
        return (DEFAULT_WIDTH, DEFAULT_HEIGHT, None);
    };
    let bounds = state.bounds;

    let rects = monitor_rects(app);
    let max_width = rects.iter().map(|rect| rect.2).max().unwrap_or(0);
    let max_height = rects.iter().map(|rect| rect.3).max().unwrap_or(0);
    let width = clamp_dimension(bounds.width, max_width);
    let height = clamp_dimension(bounds.height, max_height);

    let intersects = rects.iter().any(|&(mx, my, mw, mh)| {
        rects_intersect(
            i64::from(bounds.x),
            i64::from(bounds.y),
            bounds.width,
            bounds.height,
            i64::from(mx),
            i64::from(my),
            mw,
            mh,
        )
    });
    if intersects {
        return (width, height, Some((bounds.x, bounds.y)));
    }

    // Fallback for when monitor enumeration yielded nothing: ask which
    // monitor contains the saved window's center point.
    // FIRST-COMPILE RISK: `AppHandle::monitor_from_point(x: f64, y: f64)`
    // verified against docs.rs tauri 2.9.5; if the pinned 2.x only offers
    // this on the window, delete this block (the rect check above already
    // covers every case where enumeration works).
    let center_x = i64::from(bounds.x) + i64::from(bounds.width) / 2;
    let center_y = i64::from(bounds.y) + i64::from(bounds.height) / 2;
    if let Ok(Some(_monitor)) = app.monitor_from_point(center_x as f64, center_y as f64) {
        return (width, height, Some((bounds.x, bounds.y)));
    }

    (width, height, None)
}

/// Snapshot the window's current persistable state — the
/// `getNormalBounds()` equivalent: when maximized, report the last
/// NORMAL bounds (memory cache → on-disk state → current outer bounds as
/// a last resort) with `maximized: true`; otherwise the current outer
/// bounds, which also refresh the normal-bounds cache.
///
/// Note: fullscreen is deliberately not special-cased (the editor has no
/// fullscreen toggle); a fullscreen resize would store monitor-sized
/// bounds. `None` when the window geometry cannot be read (window
/// going away).
fn capture_state(window: &WebviewWindow) -> Option<WindowState> {
    let maximized = window.is_maximized().unwrap_or(false);
    let position = window.outer_position().ok()?;
    let size = window.outer_size().ok()?;
    let current = WindowBounds {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
    };

    if maximized {
        let cached = *lock(&LAST_NORMAL_BOUNDS);
        let bounds = cached
            .or_else(|| load_state(window.app_handle()).map(|state| state.bounds))
            .unwrap_or(current);
        return Some(WindowState {
            bounds,
            maximized: true,
        });
    }

    if current.is_sane() {
        *lock(&LAST_NORMAL_BOUNDS) = Some(current);
    }
    Some(WindowState {
        bounds: current,
        maximized: false,
    })
}

/// Capture the `main` window's state and write it out now. Failures are
/// logged and swallowed: persistence is best-effort and must never
/// disturb window/event handling.
fn save_now(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        return;
    };
    if let Some(state) = capture_state(&window) {
        if let Err(error) = save_state(app, &state) {
            eprintln!("[window-state] save failed: {error}");
        }
    }
}

/// Debounce worker: wakes every [`SAVE_DEBOUNCE_MS`], and only when the
/// event listener marked the state dirty does it capture+save. Clearing
/// the flag BEFORE capturing means events arriving during the capture
/// re-mark it dirty and are picked up by the next wakeup, while the
/// captured snapshot is already the newest geometry. The thread is
/// detached and lives for the process lifetime.
fn spawn_save_worker(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(SAVE_DEBOUNCE_MS));
        if DIRTY.swap(false, Ordering::SeqCst) {
            save_now(&app);
        }
    });
}

/// Flush any pending (debounced) state synchronously. For the
/// integrator's final-exit path (module docs step 4): call before
/// teardown so a quit within the debounce window does not lose the last
/// geometry. No-op when the `main` window no longer exists.
pub fn flush_pending(app: &AppHandle) {
    DIRTY.store(false, Ordering::SeqCst);
    save_now(app);
}

/// Install resize/move persistence for the `main` window: attaches a
/// `WindowEvent::Resized`/`Moved` listener per the Tauri 2
/// `WebviewWindow::on_window_event` API, marks the state dirty on each
/// (≈60 events/second while dragging — the listener only flips an
/// `AtomicBool`, so it never blocks the event loop), and starts the
/// single debounce worker thread (500 ms) that performs the actual
/// atomic save via `capture_state` (normal bounds preserved while
/// maximized).
///
/// Call once from `setup`, after the `main` window exists and after any
/// restored bounds have been applied (see module docs). If `main` does
/// not exist yet this logs and returns without installing; if `main` is
/// later recreated, call again (the worker is not duplicated). Installing
/// twice on the same window only adds a redundant dirty-flag listener.
pub fn install_window_state_persistence(app: &AppHandle) {
    // Seed the normal-bounds cache from disk so a window that launches
    // maximized preserves its pre-maximize geometry on the first save.
    if let Some(saved) = load_state(app) {
        if !saved.maximized {
            *lock(&LAST_NORMAL_BOUNDS) = Some(saved.bounds);
        }
    }

    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        eprintln!(
            "[window-state] '{}' window not found; persistence not \
             installed (call after the main window is created, e.g. in setup)",
            MAIN_WINDOW_LABEL
        );
        return;
    };

    window.on_window_event(|event| {
        if matches!(event, WindowEvent::Resized(_) | WindowEvent::Moved(_)) {
            DIRTY.store(true, Ordering::SeqCst);
        }
    });

    if !WORKER_STARTED.swap(true, Ordering::SeqCst) {
        spawn_save_worker(app.clone());
    }
}

// ---------------------------------------------------------------------------
// Tests (pure helpers + path-based load/save; monitor/window-event paths
// need a running Tauri app and are covered by the first-compile check)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_state_path(tag: &str) -> PathBuf {
        // Unique SUBDIRECTORY per test (not a file directly in the temp
        // root — cleanup() removes the parent dir).
        let counter = TMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir()
            .join(format!(
                "openeditor-window-state-test-{}-{counter}",
                std::process::id()
            ))
            .join(format!("{tag}.json"))
    }

    fn cleanup(path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::remove_dir_all(parent);
        }
    }

    #[test]
    fn save_load_roundtrip() {
        let path = temp_state_path("roundtrip");
        let state = WindowState {
            bounds: WindowBounds {
                x: -120,
                y: 30,
                width: 1440,
                height: 810,
            },
            maximized: true,
        };
        save_state_to_path(&path, &state).unwrap();
        assert_eq!(load_state_from_path(&path), Some(state));
        cleanup(&path);
    }

    #[test]
    fn missing_file_loads_as_none() {
        let path = temp_state_path("missing");
        assert_eq!(load_state_from_path(&path), None);
    }

    #[test]
    fn corrupt_json_loads_as_none() {
        let path = temp_state_path("corrupt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(load_state_from_path(&path), None);
        cleanup(&path);
    }

    #[test]
    fn zero_dimension_is_rejected_on_load_and_save() {
        let path = temp_state_path("zero");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"bounds":{"x":0,"y":0,"width":0,"height":600},"maximized":false}"#,
        )
        .unwrap();
        assert_eq!(load_state_from_path(&path), None);

        let bad = WindowState {
            bounds: WindowBounds {
                width: 0,
                ..WindowBounds::default()
            },
            maximized: false,
        };
        assert!(save_state_to_path(&path, &bad).is_err());
        cleanup(&path);
    }

    #[test]
    fn maximized_defaults_to_false_when_absent() {
        let path = temp_state_path("no-maximized");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"bounds":{"x":1,"y":2,"width":800,"height":600}}"#,
        )
        .unwrap();
        let loaded = load_state_from_path(&path).unwrap();
        assert!(!loaded.maximized);
        assert_eq!(loaded.bounds.x, 1);
        cleanup(&path);
    }

    #[test]
    fn rects_intersect_cases() {
        // Overlap.
        assert!(rects_intersect(0, 0, 100, 100, 50, 50, 100, 100));
        // Disjoint.
        assert!(!rects_intersect(0, 0, 100, 100, 200, 0, 100, 100));
        // Touching edges only — no visible overlap.
        assert!(!rects_intersect(0, 0, 100, 100, 100, 0, 100, 100));
        assert!(!rects_intersect(0, 0, 100, 100, 0, 100, 100, 100));
        // Negative-origin secondary monitor.
        assert!(rects_intersect(-500, 10, 400, 300, -1920, 0, 1920, 1080));
        assert!(!rects_intersect(-3000, 0, 400, 300, -1920, 0, 1920, 1080));
        // Degenerate rect never intersects.
        assert!(!rects_intersect(0, 0, 0, 100, 0, 0, 100, 100));
    }

    #[test]
    fn clamp_dimension_cases() {
        assert_eq!(clamp_dimension(2000, 1920), 1920);
        assert_eq!(clamp_dimension(800, 1920), 800);
        assert_eq!(clamp_dimension(2000, 0), 2000);
    }

    #[test]
    fn default_state_matches_tauri_conf_size() {
        assert_eq!(
            WindowState::default(),
            WindowState {
                bounds: WindowBounds {
                    x: 0,
                    y: 0,
                    width: 1600,
                    height: 900,
                },
                maximized: false,
            }
        );
    }
}
