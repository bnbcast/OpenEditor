//! App-data paths + one-way Electron profile migration helper (Tauri 2 port).
//!
//! INTEGRATOR WIRING (lib.rs owns module declaration + handler registration):
//!
//! 1. Declare this module at the crate root in `src/lib.rs` (this file lives
//!    in `src/paths.rs`, NOT under `src/commands/`):
//!
//!    ```text
//!    pub mod paths;
//!    ```
//!
//! 2. Add both commands to the ONE `tauri::generate_handler![...]` list in
//!    `crate::run` (`src/lib.rs`):
//!
//!    ```text
//!    .invoke_handler(tauri::generate_handler![
//!        paths::paths_info,
//!        paths::paths_migrate_from_electron,
//!        // ...commands::ping and every other agent's commands
//!    ])
//!    ```
//!
//! Frontend: `invoke('paths_info')` and
//! `invoke('paths_migrate_from_electron')` (no arguments; `AppHandle` is
//! injected by Tauri). No extra capability permission is needed for these
//! app commands beyond the window being listed in a capability
//! (`capabilities/default.json` already covers `main`).
//!
//! Why this exists: Tauri's `app_data_dir()` for identifier
//! `video.openeditor.desktop` (see `tauri.conf.json`) is a *different*
//! directory from Electron's `app.getPath("userData")` for the Electron app
//! named `OpenReel` (`apps/desktop/package.json` / `electron-builder.yml`
//! `productName: OpenReel`). A Tauri install therefore starts with a fresh
//! profile, which Electron upgraders perceive as data loss. `paths_info`
//! reports both locations (plus the Electron profile size) so the UI can
//! offer a migration, and `paths_migrate_from_electron` performs a
//! conservative copy of the few small, plain-data files listed below.
//!
//! Migratable files — exact filenames from the Electron `userData`
//! consumers (`app.getPath("userData")` in `apps/desktop/src`):
//!
//! - `language.json`              — `main/index.ts:341`
//! - `render-cache-settings.json` — `main/render-cache/ipc.ts:40`
//! - `watch-folders.json`         — `main/watch/ipc.ts:99`
//! - `watch-folders-ledger.json`  — `main/watch/ipc.ts:96`
//! - `mcp-policy.json`            — `main/mcp/policy.ts:115` (if present)
//!
//! Deliberately NOT migrated:
//!
//! - `openreel-keys.json` (`main/ipc/keychain.ts:62`) — WARN: its values are
//!   Electron `safeStorage` ciphertext (DPAPI / Keychain / libsecret, written
//!   by `KeyStore.set` as `encryptString(value).toString("base64")`, see
//!   `main/ipc/keychain.ts:34`). That ciphertext is bound to Electron's
//!   safeStorage and cannot be decrypted by the Tauri shell, so copying the
//!   file would plant useless (and confusing) secrets in the new profile.
//!   Excluded by default — never add it to `MIGRATABLE_FILES` without first
//!   decrypting it inside Electron. Users re-enter API keys after upgrading.
//! - `render-cache/` (`main/render-cache/ipc.ts:44`, the default scratch
//!   dir under `userData`) — large, regenerable frame cache; skipped. Only
//!   its small `render-cache-settings.json` moves.
//! - Everything else under `userData` (Chromium caches, `plugins/`,
//!   `media-browser/`, `proxy-queue.json`, onboarding mirror, GPU markers,
//!   ...) is likewise left behind.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager as _};

/// Hard cap on entries visited while sizing the Electron profile, so a
/// `userData` full of Chromium cache files cannot make `paths_info` walk
/// (and block on) an unbounded tree.
const MAX_WALK_ENTRIES: usize = 200_000;

/// The only Electron `userData` files `paths_migrate_from_electron` copies.
/// Plain JSON, small, and understood verbatim by the Tauri ports — see the
/// module docs for the source `app.getPath("userData")` consumer of each.
/// `openreel-keys.json` is intentionally absent (safeStorage ciphertext).
const MIGRATABLE_FILES: &[&str] = &[
    "language.json",
    "render-cache-settings.json",
    "watch-folders.json",
    "watch-folders-ledger.json",
    "mcp-policy.json",
];

/// Reported in `paths_migrate_from_electron`'s `skipped` list so the caller
/// can surface *why* the keychain was not migrated instead of silently
/// dropping remembered API keys. WARN: copying `openreel-keys.json` would
/// copy Electron `safeStorage` ciphertext that the Tauri shell cannot
/// decrypt — useless secrets, hence excluded by default.
const EXCLUDED_KEYCHAIN_NOTE: &str = "openreel-keys.json: excluded - values are Electron safeStorage ciphertext and cannot be decrypted by the Tauri shell; re-enter API keys after upgrading";

/// Reported in `skipped`: the Electron `render-cache/` scratch directory is
/// large and regenerable, so it is never copied (only its settings file is).
const SKIPPED_RENDER_CACHE_NOTE: &str =
    "render-cache/: skipped - large regenerable cache directory, not copied";

/// Electron `app.getPath("userData")` for the `OpenReel` app, per platform:
///
/// - Windows: `%APPDATA%\OpenReel` (`APPDATA` is the Roaming folder)
/// - macOS: `~/Library/Application Support/OpenReel`
/// - Linux: `~/.config/OpenReel`
///
/// Returns `None` when the base directory environment variable is unset, or
/// on any other platform.
#[cfg(target_os = "windows")]
pub fn electron_userdata_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|appdata| PathBuf::from(appdata).join("OpenReel"))
}

/// Electron `app.getPath("userData")` for the `OpenReel` app, per platform:
///
/// - Windows: `%APPDATA%\OpenReel` (`APPDATA` is the Roaming folder)
/// - macOS: `~/Library/Application Support/OpenReel`
/// - Linux: `~/.config/OpenReel`
///
/// Returns `None` when the base directory environment variable is unset, or
/// on any other platform.
#[cfg(target_os = "macos")]
pub fn electron_userdata_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Library").join("Application Support").join("OpenReel"))
}

/// Electron `app.getPath("userData")` for the `OpenReel` app, per platform:
///
/// - Windows: `%APPDATA%\OpenReel` (`APPDATA` is the Roaming folder)
/// - macOS: `~/Library/Application Support/OpenReel`
/// - Linux: `~/.config/OpenReel`
///
/// Returns `None` when the base directory environment variable is unset, or
/// on any other platform.
#[cfg(target_os = "linux")]
pub fn electron_userdata_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config").join("OpenReel"))
}

/// Electron `app.getPath("userData")` is only defined for the desktop
/// platforms above; anywhere else there is no Electron profile to migrate.
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn electron_userdata_dir() -> Option<PathBuf> {
    None
}

/// Tauri's per-app data dir for this shell (`video.openeditor.desktop`):
/// `%APPDATA%\video.openeditor.desktop` on Windows,
/// `~/Library/Application Support/video.openeditor.desktop` on macOS,
/// `~/.local/share/video.openeditor.desktop` on Linux. This is where the
/// Tauri ports already keep their equivalents of the Electron `userData`
/// files (`language.json`, `openreel-keys.json`, `watch-folders.json`, ...).
///
/// Returns `Err` if Tauri cannot resolve the platform data dir (no usable
/// home/app-data location) — there is no sane fallback profile to offer the
/// migration helpers instead. Callers propagate this via `?` rather than
/// panicking.
pub fn tauri_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|error| {
        format!("Tauri app_data_dir unavailable: no platform app-data location: {error}")
    })
}

/// Total size in bytes of every regular file under `root`, visiting at most
/// `MAX_WALK_ENTRIES` entries (directories and files). Symlinks are not
/// followed (their targets are not counted and cycles are impossible);
/// unreadable entries are skipped. Iterative, so deep cache trees cannot
/// overflow the stack.
fn dir_size_capped(root: &Path) -> u64 {
    if let Ok(metadata) = std::fs::symlink_metadata(root) {
        if metadata.is_file() {
            return metadata.len();
        }
    }

    let mut total: u64 = 0;
    let mut seen: usize = 0;
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if seen >= MAX_WALK_ENTRIES {
            break;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if seen >= MAX_WALK_ENTRIES {
                break;
            }
            seen += 1;
            let path = entry.path();
            // DirEntry::metadata does not traverse symlinks.
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if metadata.is_dir() {
                stack.push(path);
            } else if metadata.is_file() {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    total
}

/// Copy `src` to `dst` read-only on the source (never a move) and *without
/// truncating an existing destination*: the output is opened with
/// `create_new`, so a target that appeared since the caller's existence
/// check still fails with `AlreadyExists` instead of being overwritten.
/// A partially written file from a failed copy is removed again (it was
/// created by this call, via `create_new`, so it cannot be someone else's).
fn copy_no_overwrite(src: &Path, dst: &Path) -> io::Result<()> {
    let mut input = File::open(src)?;
    let mut output = OpenOptions::new().write(true).create_new(true).open(dst)?;
    match io::copy(&mut input, &mut output) {
        Ok(_) => Ok(()),
        Err(error) => {
            drop(output);
            let _ = std::fs::remove_file(dst);
            Err(error)
        }
    }
}

/// Report both profile locations so the frontend can tell an Electron
/// upgrader that an old profile exists and how big it is:
///
/// ```json
/// {
///   "tauriDataDir": "<Tauri app_data_dir>",
///   "electronUserDataDir": "<Electron userData>" | null,
///   "electronExists": true,
///   "electronBytes": 1234567
/// }
/// ```
///
/// `electronBytes` walks the Electron profile but stops after
/// `MAX_WALK_ENTRIES` (200k) entries, so the number is a capped estimate for
/// very large Chromium caches rather than an exact total.
#[tauri::command]
pub fn paths_info(app: AppHandle) -> Result<Value, String> {
    let tauri_dir = tauri_data_dir(&app)?;
    let electron_dir = electron_userdata_dir();
    let electron_exists = electron_dir
        .as_ref()
        .map(|dir| dir.exists())
        .unwrap_or(false);
    let electron_bytes = electron_dir
        .as_ref()
        .filter(|_| electron_exists)
        .map(|dir| dir_size_capped(dir))
        .unwrap_or(0);

    Ok(json!({
        "tauriDataDir": tauri_dir.display().to_string(),
        "electronUserDataDir": electron_dir
            .as_ref()
            .map(|dir| dir.display().to_string()),
        "electronExists": electron_exists,
        "electronBytes": electron_bytes,
    }))
}

/// Copy (never move) the whitelisted plain-data files from the Electron
/// `userData` dir into the Tauri `app_data_dir`, for first-run migration of
/// Electron upgraders:
///
/// - Copies only `language.json`, `render-cache-settings.json`,
///   `watch-folders.json`, `watch-folders-ledger.json` and `mcp-policy.json`
///   (exact Electron filenames — see module docs), and only when the target
///   file does not already exist in the Tauri profile. Existing Tauri files
///   are NEVER overwritten, so this is safe to call on every launch.
/// - WARN: `openreel-keys.json` is excluded by default. Its values are
///   Electron `safeStorage` ciphertext (`main/ipc/keychain.ts` encrypts with
///   `safeStorage.encryptString(...).toString("base64")`); the Tauri shell
///   cannot decrypt them, so migrating the file would copy useless secrets.
///   Users must re-enter their API keys.
/// - The Electron `render-cache/` directory is skipped (large, regenerable);
///   only `render-cache-settings.json` is copied.
/// - The Electron profile is left untouched (copy, not move), so a user can
///   still run the Electron build afterwards.
///
/// Returns `{ "copied": [<Tauri target paths>], "skipped": [<reasons>] }`.
/// Every whitelisted file that was not copied is explained in `skipped`
/// (source missing, target already exists, copy failed), as are the two
/// deliberate exclusions. When there is no Electron profile at all this is
/// still `Ok` with empty `copied` — merely calling it must never fail a
/// launch. A copy failure on an individual file is likewise reported in
/// `skipped` (and is retryable: the partial target is removed and the source
/// is only ever read) rather than aborting the remaining files; only a
/// failure to resolve/create the Tauri data dir itself is an `Err`.
#[tauri::command]
pub fn paths_migrate_from_electron(app: AppHandle) -> Result<Value, String> {
    let tauri_dir = tauri_data_dir(&app)?;
    let mut copied: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();

    let electron_dir = match electron_userdata_dir() {
        Some(dir) if dir.is_dir() => dir,
        other => {
            // No Electron profile on this machine: report every whitelisted
            // file as skipped (plus the deliberate exclusions) rather than
            // failing, so callers may invoke this unconditionally at startup.
            let location = other
                .map(|dir| dir.display().to_string())
                .unwrap_or_else(|| "unavailable on this platform".to_string());
            for &name in MIGRATABLE_FILES {
                skipped.push(format!(
                    "{name}: Electron profile not found at {location}"
                ));
            }
            skipped.push(EXCLUDED_KEYCHAIN_NOTE.to_string());
            skipped.push(SKIPPED_RENDER_CACHE_NOTE.to_string());
            return Ok(json!({ "copied": copied, "skipped": skipped }));
        }
    };

    std::fs::create_dir_all(&tauri_dir).map_err(|error| {
        format!(
            "cannot create Tauri data dir {}: {error}",
            tauri_dir.display()
        )
    })?;

    for &name in MIGRATABLE_FILES {
        let src = electron_dir.join(name);
        let dst = tauri_dir.join(name);
        if !src.is_file() {
            skipped.push(format!(
                "{}: source missing in Electron profile",
                src.display()
            ));
            continue;
        }
        if dst.exists() {
            skipped.push(format!(
                "{}: target already exists, not overwritten",
                dst.display()
            ));
            continue;
        }
        match copy_no_overwrite(&src, &dst) {
            Ok(()) => copied.push(dst.display().to_string()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                skipped.push(format!(
                    "{}: target already exists, not overwritten",
                    dst.display()
                ));
            }
            Err(error) => {
                skipped.push(format!("{}: copy failed: {error}", dst.display()));
            }
        }
    }

    skipped.push(EXCLUDED_KEYCHAIN_NOTE.to_string());
    skipped.push(SKIPPED_RENDER_CACHE_NOTE.to_string());

    Ok(json!({ "copied": copied, "skipped": skipped }))
}
