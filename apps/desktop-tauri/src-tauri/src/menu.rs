//! Native application menu (Tauri 2), mirroring the Electron menu in
//! `apps/desktop/src/main/app-menu.ts` (`buildMenuTemplate`).
//!
//! Integration in `src/lib.rs` (add `mod menu;` at the top of `lib.rs`, then):
//!
//! ```ignore
//! tauri::Builder::default()
//!     // ... existing plugins ...
//!     .menu(menu::build_menu)
//!     .on_menu_event(|app, event| {
//!         let _ = menu::handle_menu_event(app, event.id().0.as_str());
//!     })
//!     .invoke_handler(tauri::generate_handler![menu::menu_set_labels /*, ...existing... */])
//! ```
//!
//! Frontend contract: items that Electron dispatched to the renderer via
//! `onMenuAction` (`preload/index.ts`, channel `openreel:menu:action`) are
//! re-emitted here as a global Tauri event named [`MENU_ACTION_EVENT`]
//! (`"menu://action"`) whose payload is the plain action-id string. The Tauri
//! bridge should therefore implement `onMenuAction(cb)` as
//! `listen<string>("menu://action", (event) => cb(event.payload))`, feeding the
//! existing id switch in `apps/web/src/desktop/DesktopApp.tsx` unchanged.
//! Electron *role* items (cut/copy, reload, minimize, ...) never reached the
//! renderer; the Tauri equivalents below are likewise executed natively in
//! Rust (predefined items, or the arms of [`handle_menu_event`]) instead of
//! being forwarded.
//!
//! Localization: Electron rebuilds this menu on every language change
//! (`installApplicationMenu(platform, onAction, locale)` after
//! `loadDictionary(locale)`), translating labels via `@openreel/i18n` with the
//! English strings as keys. The Tauri equivalent is [`menu_set_labels`]: the
//! frontend (the Tauri-only language effect in `DesktopApp.tsx`) sends the
//! translated labels as [`MenuLabels`], and this module rebuilds the menu via
//! [`build_menu_with_labels`] + `AppHandle::set_menu`, keeping ids and
//! accelerators identical. Missing/empty labels fall back to the English
//! defaults, so `build_menu` (the Builder `.menu(...)` at startup) stays static
//! English until the first `menu_set_labels` invoke.
//!
//! Deferred / not in Electron either: recent projects, workspace switchers and
//! other dynamic or checkmarked items. Electron's template has none, so none
//! are invented here; adding them later means rebuilding (or mutating items
//! via `set_text`/`set_checked`) and calling `app.set_menu(...)`.

use std::collections::HashMap;

use tauri::{
    menu::{Menu, MenuBuilder, MenuItemBuilder, SubmenuBuilder},
    path::BaseDirectory,
    AppHandle, Emitter, Manager,
};

/// Event name emitted to the frontend for renderer-handled menu actions.
///
/// Payload is the Electron action id as a plain string (e.g. `"newProject"`),
/// matching the payload `preload/index.ts` delivered to `onMenuAction`.
pub const MENU_ACTION_EVENT: &str = "menu://action";

/// Localized menu labels supplied by the frontend (`menu_set_labels`).
///
/// Wire shape (serde camelCase): `{ file?, edit?, effects?, view?, window?,
/// help?, about?, items? }`, where the top-level fields are the submenu titles
/// (`about` is the macOS "About OpenReel" item) and `items` maps menu-item ids
/// (`newProject`, `export`, `toggleDevTools`, ...) to their translated labels.
/// Every field is optional and empty strings are ignored: anything missing
/// falls back to the English default, exactly as Electron's
/// `translate(locale, <english>)` returned the English source.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MenuLabels {
    pub file: Option<String>,
    pub edit: Option<String>,
    pub effects: Option<String>,
    pub view: Option<String>,
    pub window: Option<String>,
    pub help: Option<String>,
    /// macOS application-menu "About OpenReel" item (the predefined About item).
    pub about: Option<String>,
    /// Item labels by menu-item id -- the ids used in `MenuItemBuilder::with_id`.
    pub items: HashMap<String, String>,
}

/// `value` unless missing/empty, then the English `default`.
fn pick(value: Option<&str>, default: &str) -> String {
    value
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
        .to_string()
}

/// Build the application menu, mirroring `buildMenuTemplate` in
/// `apps/desktop/src/main/app-menu.ts` label-for-label, id-for-id.
///
/// Item count: 23 items in 6 submenus (File/Edit/Effects/View/Window/Help) on
/// Windows/Linux, 25 items in 7 submenus on macOS (the extra "OpenReel"
/// application menu, with Settings… moved out of Edit into it — exactly as in
/// Electron). 14 of those items per platform are renderer actions forwarded
/// via [`MENU_ACTION_EVENT`]; the rest are native role equivalents. Electron
/// defines no Clip or Sequence menu and no separators, so none are added here.
pub fn build_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    build_menu_with_labels(app, None)
}

/// [`build_menu_with_labels`] under the name the localization pass was specced
/// with; kept as a thin alias so both call spellings work.
#[allow(dead_code)]
pub fn build_menu_labels(
    app: &AppHandle,
    labels: Option<&MenuLabels>,
) -> tauri::Result<Menu<tauri::Wry>> {
    build_menu_with_labels(app, labels)
}

/// Build the menu with `labels` (translated submenu titles + item labels by
/// id), falling back to the English defaults for anything missing/empty.
/// Ids and accelerators are identical to [`build_menu`] in all cases.
pub fn build_menu_with_labels(
    app: &AppHandle,
    labels: Option<&MenuLabels>,
) -> tauri::Result<Menu<tauri::Wry>> {
    // Submenu titles.
    let file_label = pick(labels.and_then(|l| l.file.as_deref()), "File");
    let edit_label = pick(labels.and_then(|l| l.edit.as_deref()), "Edit");
    let effects_label = pick(labels.and_then(|l| l.effects.as_deref()), "Effects");
    let view_label = pick(labels.and_then(|l| l.view.as_deref()), "View");
    let window_label = pick(labels.and_then(|l| l.window.as_deref()), "Window");
    let help_label = pick(labels.and_then(|l| l.help.as_deref()), "Help");
    // Item labels by id.
    let item = |id: &str, default: &str| -> String {
        pick(
            labels.and_then(|l| l.items.get(id).map(String::as_str)),
            default,
        )
    };

    // ---- File -------------------------------------------------------------
    let new_project = MenuItemBuilder::with_id("newProject", item("newProject", "New Project"))
        .accelerator("CmdOrCtrl+N")
        .build(app)?;
    let open = MenuItemBuilder::with_id("open", item("open", "Open…"))
        .accelerator("CmdOrCtrl+O")
        .build(app)?;
    let export = MenuItemBuilder::with_id("export", item("export", "Export…"))
        .accelerator("CmdOrCtrl+E")
        .build(app)?;
    let project_manager =
        MenuItemBuilder::with_id("projectManager", item("projectManager", "Project Manager…"))
            .build(app)?;
    let collaborate = MenuItemBuilder::with_id("collaborate", item("collaborate", "Collaborate…"))
        .accelerator("Shift+CmdOrCtrl+J")
        .build(app)?;
    let file_menu = SubmenuBuilder::new(app, file_label)
        .item(&new_project)
        .item(&open)
        .item(&export)
        .item(&project_manager)
        .item(&collaborate)
        .build()?;

    // ---- Edit -------------------------------------------------------------
    let undo = MenuItemBuilder::with_id("undo", item("undo", "Undo"))
        .accelerator("CmdOrCtrl+Z")
        .build(app)?;
    let redo = MenuItemBuilder::with_id("redo", item("redo", "Redo"))
        .accelerator("Shift+CmdOrCtrl+Z")
        .build(app)?;
    let select_all = MenuItemBuilder::with_id("selectAll", item("selectAll", "Select All"))
        .accelerator("CmdOrCtrl+A")
        .build(app)?;
    // Non-macOS only: on macOS Settings… lives in the application menu below.
    #[cfg(not(target_os = "macos"))]
    let edit_settings = MenuItemBuilder::with_id("settings", item("settings", "Settings…"))
        .accelerator("Ctrl+,")
        .build(app)?;
    let edit_builder = SubmenuBuilder::new(app, edit_label)
        .item(&undo)
        .item(&redo)
        // Electron roles `cut`/`copy`/`paste`: predefined items, so the OS /
        // webview performs the editing operation itself (never forwarded).
        .cut()
        .copy()
        .paste()
        .item(&select_all);
    #[cfg(not(target_os = "macos"))]
    let edit_builder = edit_builder.item(&edit_settings);
    let edit_menu = edit_builder.build()?;

    // ---- Effects ----------------------------------------------------------
    let manage_plugins = MenuItemBuilder::with_id(
        "managePlugins",
        item("managePlugins", "Manage Plugins…"),
    )
    .build(app)?;
    let effects_menu = SubmenuBuilder::new(app, effects_label)
        .item(&manage_plugins)
        .build()?;

    // ---- View -------------------------------------------------------------
    // All four are Electron roles. Tauri has no predefined reload/devtools
    // items, so they are plain items with the Electron role names as ids and
    // are executed in Rust by `handle_menu_event` (devtools excepted, see
    // there). Electron sets no accelerator on Toggle Full Screen.
    let reload = MenuItemBuilder::with_id("reload", item("reload", "Reload"))
        .accelerator("CmdOrCtrl+R")
        .build(app)?;
    let force_reload =
        MenuItemBuilder::with_id("forceReload", item("forceReload", "Force Reload"))
            .accelerator("Shift+CmdOrCtrl+R")
            .build(app)?;
    let toggle_devtools = MenuItemBuilder::with_id(
        "toggleDevTools",
        item("toggleDevTools", "Toggle Developer Tools"),
    )
    .accelerator("Alt+CmdOrCtrl+I")
    .build(app)?;
    let toggle_fullscreen = MenuItemBuilder::with_id(
        "togglefullscreen",
        item("togglefullscreen", "Toggle Full Screen"),
    )
    .build(app)?;
    let view_menu = SubmenuBuilder::new(app, view_label)
        .item(&reload)
        .item(&force_reload)
        .item(&toggle_devtools)
        .item(&toggle_fullscreen)
        .build()?;

    // ---- Window -----------------------------------------------------------
    // Electron roles `minimize`/`close`, kept as plain items (not the
    // predefined variants, which muda does not support on Linux) and executed
    // in Rust by `handle_menu_event`.
    let minimize = MenuItemBuilder::with_id("minimize", item("minimize", "Minimize")).build(app)?;
    let close = MenuItemBuilder::with_id("close", item("close", "Close")).build(app)?;
    let window_menu = SubmenuBuilder::new(app, window_label)
        .item(&minimize)
        .item(&close)
        .build()?;

    // ---- Help -------------------------------------------------------------
    // `&&` escapes the mnemonic marker so the label renders as
    // "Welcome & Setup…" exactly as in Electron. Frontend labels arrive with a
    // single `&` (the i18n source key), so normalize then escape -- for the
    // `None` default this reproduces the previous literal "Welcome && Setup…".
    let welcome_label = item("showWelcomeSetup", "Welcome & Setup…")
        .replace("&&", "&")
        .replace('&', "&&");
    let show_welcome_setup =
        MenuItemBuilder::with_id("showWelcomeSetup", welcome_label).build(app)?;
    let open_lessons =
        MenuItemBuilder::with_id("openLessons", item("openLessons", "Learn OpenReel…"))
            .build(app)?;
    let connect_agent = MenuItemBuilder::with_id(
        "connectAgent",
        item("connectAgent", "Connect an AI Agent…"),
    )
    .build(app)?;
    let open_licenses = MenuItemBuilder::with_id(
        "openLicenses",
        item("openLicenses", "Open Source Licenses"),
    )
    .build(app)?;
    let help_menu = SubmenuBuilder::new(app, help_label)
        .item(&show_welcome_setup)
        .item(&open_lessons)
        .item(&connect_agent)
        .item(&open_licenses)
        .build()?;

    // ---- macOS application menu (first submenu) ---------------------------
    #[cfg(target_os = "macos")]
    let app_menu = {
        use tauri::menu::PredefinedMenuItem;

        // Electron roles `about`/`quit`: predefined items perform the native
        // About panel / quit themselves on macOS. `about` in MenuLabels is the
        // About item; `quit` comes from the items map. (The "OpenReel" submenu
        // title is the brand name and stays literal, as in Electron's default.)
        let about_label = pick(
            labels.and_then(|l| l.about.as_deref()),
            "About OpenReel",
        );
        let about_item = PredefinedMenuItem::about(app, Some(about_label.as_str()), None)?;
        let settings_item =
            MenuItemBuilder::with_id("settings", item("settings", "Settings…"))
                .accelerator("Cmd+,")
                .build(app)?;
        let quit_label = item("quit", "Quit");
        let quit_item = PredefinedMenuItem::quit(app, Some(quit_label.as_str()))?;
        SubmenuBuilder::new(app, "OpenReel")
            .item(&about_item)
            .item(&settings_item)
            .item(&quit_item)
            .build()?
    };

    let menu_builder = MenuBuilder::new(app);
    #[cfg(target_os = "macos")]
    let menu_builder = menu_builder.item(&app_menu);
    menu_builder
        .item(&file_menu)
        .item(&edit_menu)
        .item(&effects_menu)
        .item(&view_menu)
        .item(&window_menu)
        .item(&help_menu)
        .build()
}

/// Frontend command: rebuild the native menu with localized `labels`.
///
/// Register in the single `generate_handler![...]` in `src/lib.rs` as
/// `menu::menu_set_labels`; invoke as
/// `invoke("menu_set_labels", { labels: { file, edit, ..., items: { <id>: <label> } } })`
/// (see [`MenuLabels`] for the wire shape). Mirrors Electron's
/// `installApplicationMenu(platform, onAction, locale)` on language change:
/// the menu is rebuilt from scratch and re-applied with
/// `AppHandle::set_menu` (Tauri 2), keeping every id and accelerator identical
/// to the startup menu built by [`build_menu`]. Items whose labels Tauri/muda
/// owns (the predefined Cut/Copy/Paste) keep their OS-localized text and
/// cannot be overridden here.
#[tauri::command]
pub fn menu_set_labels(app: AppHandle, labels: MenuLabels) -> Result<(), String> {
    let menu = build_menu_with_labels(&app, Some(&labels)).map_err(|e| e.to_string())?;
    // `set_menu` returns the previous menu (`Result<Option<Menu<R>>>`); discard it.
    app.set_menu(menu).map(|_| ()).map_err(|e| e.to_string())
}

/// Frontend command: open the bundled `licenses/` resource dir in the OS
/// file manager (Help > "Open Source Licenses", menu id `openLicenses`,
/// forwarded by [`handle_menu_event`]).
///
/// Mirrors Electron main (`apps/desktop/src/main/index.ts`: `openLicenses`
/// opens the `LICENSES` folder instead of reaching the renderer):
/// `tauri.conf.json` bundles `resources/licenses/` as `licenses`, resolved
/// here under the resource dir, and the folder is opened with the platform
/// opener spawned exactly like
/// `commands::plugins::plugins_reveal_folder` (this shell has no
/// `tauri-plugin-opener`). A missing dir is an `Err`, never created: it
/// would mean the bundle resources were not staged.
#[tauri::command]
pub fn open_licenses_dir(app: AppHandle) -> Result<(), String> {
    let dir = app
        .path()
        .resolve("licenses", BaseDirectory::Resource)
        .or_else(|_| app.path().resource_dir().map(|r| r.join("licenses")))
        .map_err(|e| format!("cannot resolve licenses dir: {e}"))?;
    if !dir.is_dir() {
        return Err(format!("licenses folder not found: {}", dir.display()));
    }
    // Spawned, never waited on: on Windows `explorer` exits 1 even on
    // success and detaches from the child handle anyway.
    let spawned = if cfg!(windows) {
        std::process::Command::new("explorer").arg(&dir).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(&dir).spawn()
    } else if cfg!(unix) {
        std::process::Command::new("xdg-open").arg(&dir).spawn()
    } else {
        return Err("opening the licenses folder is unsupported on this platform".to_string());
    };
    spawned.map(|_| ()).map_err(|e| {
        format!("cannot open licenses folder {}: {e}", dir.display())
    })
}

/// Handle a clicked menu item id (from `Builder::on_menu_event`).
///
/// Renderer actions (the Electron `actionId`s: `newProject`, `open`, `export`,
/// `projectManager`, `collaborate`, `undo`, `redo`, `selectAll`, `settings`,
/// `managePlugins`, `showWelcomeSetup`, `openLessons`, `connectAgent`,
/// `openLicenses`) are emitted to the frontend as [`MENU_ACTION_EVENT`] with
/// the id string as payload. The View/Window role equivalents are executed
/// against the main window here instead, mirroring Electron where roles never
/// reached the renderer. Predefined items (Cut/Copy/Paste, macOS About/Quit)
/// are performed by the OS/muda itself; if their internal ids ever reach this
/// function they fall through to the emit arm and are ignored by the frontend
/// switch, which is harmless.
pub fn handle_menu_event(app: &AppHandle, id: &str) -> tauri::Result<()> {
    match id {
        // Electron `reload` role. `forceReload` is mapped to the same call:
        // Tauri exposes no cache-bypassing reload.
        "reload" | "forceReload" => {
            if let Some(window) = main_window(app) {
                window.reload()?;
            }
            Ok(())
        }
        // Electron `togglefullscreen` role.
        "togglefullscreen" => {
            if let Some(window) = main_window(app) {
                let fullscreen = window.is_fullscreen().unwrap_or(false);
                window.set_fullscreen(!fullscreen)?;
            }
            Ok(())
        }
        // Electron `minimize` role.
        "minimize" => {
            if let Some(window) = main_window(app) {
                window.minimize()?;
            }
            Ok(())
        }
        // Electron `close` role. `WebviewWindow::close` goes through the
        // normal CloseRequested flow, so any unsaved-changes guard wired into
        // the Tauri run loop can still intercept it.
        "close" => {
            if let Some(window) = main_window(app) {
                window.close()?;
            }
            Ok(())
        }
        // Electron `toggleDevTools` role: deferred. Toggling devtools needs
        // the `devtools` feature of the `tauri` crate (or a debug build),
        // which `Cargo.toml` does not enable (`features = []`), and this file
        // must not add crates/features. Forwarded for now; the frontend
        // switch has no such case, so it is a no-op until the feature is
        // enabled and `open_devtools`/`close_devtools` are called here.
        "toggleDevTools" => app.emit(MENU_ACTION_EVENT, id.to_string()),
        // Renderer actions, plus anything unknown (ignored by the frontend).
        _ => app.emit(MENU_ACTION_EVENT, id.to_string()),
    }
}

/// The editor window menu commands without a focused-window concept operate
/// on: the `main` window from `tauri.conf.json`, falling back to any window.
fn main_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    app.get_webview_window("main")
        .or_else(|| app.webview_windows().into_values().next())
}
