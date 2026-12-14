//! Local-media URL serving under Tauri: the `asset:` protocol scope (T39).
//!
//! ## Protocol mapping (Electron -> Tauri)
//!
//! Electron (`apps/desktop/src/main/protocol.ts`) has two custom schemes and
//! neither serves user media:
//!
//! | Electron | What it does | Tauri equivalent |
//! |---|---|---|
//! | `app://openreel/...` (`handleAppScheme`, guarded by `protocol-paths.ts`) | Serves ONLY the renderer bundle from `rendererRoot` (normalised join must stay under the root, SPA fallback for extensionless/`.html` routes, `Range` forwarded via `net.fetch(file://...)`, COOP/COEP/CORP headers). | Built in: `build.frontendDist` (`../../web/dist`) + `build.devUrl` in `tauri.conf.json`, served by Tauri's own internal protocol. Do NOT route the app shell through `assetProtocol`. |
//! | `openreel-warm://audio/warm.html` (`handleAudioWarmScheme`) | Tiny page that constructs an `AudioContext` in a separate-scheme (separate-process) hidden iframe, absorbing first-use audio-device discovery. | No equivalent here. WebView2 process separation differs from Chromium; if the warm-up is still wanted, serve it as a static page or drop it. Out of scope for this module. |
//! | (media files) | Never served by URL at all. The renderer only ever loads media from memory: `URL.createObjectURL(item.blob)` (`Preview.tsx`), whole-file bytes over IPC (`fs.readFileBytes` in `desktop-ingest.ts` `fileFromPath`, capped at 1.5 GiB; `ingest.readProxy` -> `Blob` in `loadDesktopProxy`). There is no `file://`, `asset:` or `convertFileSrc` use anywhere in `apps/web/src` today. | `assetProtocol` (below) is the first URL-based path: `convertFileSrc(path)` -> `asset://localhost/<encoded-path>`, scope-checked by Tauri, streamed by its handler (range/seek support is handler-provided; verify `<video>` seeking on first run). |
//!
//! So this module's job is narrow: let the frontend grant individual
//! picker/project files (or whole picked/project directories) to the asset
//! protocol at runtime, on top of whatever static scope the config declares.
//! It does not serve bytes itself and adds no custom URI scheme.
//!
//! ## INTEGRATOR (T25): `tauri.conf.json` snippet -- NOT applied here
//!
//! T38 edits `bundle.windows` in the same file concurrently, so per task
//! instructions this agent does NOT edit `tauri.conf.json`. Merge exactly
//! this into the existing `"app"` object (keeping the `"windows"` array):
//!
//! ```json
//! "app": {
//!   "windows": [ { "label": "main", "...": "..." } ],
//!   "security": {
//!     "assetProtocol": {
//!       "enable": true,
//!       "scope": ["$APPDATA/**", "$HOME/**", "$TEMP/**"]
//!     }
//!   }
//! }
//! ```
//!
//! Prerequisites the same integrator pass must confirm (also not edited here):
//! * `"withGlobalTauri": true` under `"app"` -- `apps/web/src/desktop/tauri-bridge.ts`
//!   already assumes `window.__TAURI__` (incl. `core.convertFileSrc`); the current
//!   conf does not set it. Without it, `tauriAssetUrlForPath` degrades to a no-op.
//! * CSP: if a CSP is ever added (none exists in `apps/web` today), `asset:`
//!   must be allowed in `img-src`/`media-src` (and `connect-src` for `fetch`).
//!   Electron's COOP/COEP isolation headers on `app://` have no Tauri asset
//!   equivalent; check `SharedArrayBuffer`/WASM-thread needs separately.
//! * Scope variables (`$APPDATA`, `$HOME`, `$TEMP`): spellings from the task
//!   spec/Tauri docs memory; an unrecognised variable simply never matches --
//!   verify on first run that a file under each root loads, and prefer
//!   narrowing `$HOME/**` once picker-granted scope is wired (see Security).
//!
//! ## Rust integration (single handler, see `commands/mod.rs` / `lib.rs`)
//!
//! ```ignore
//! // commands/mod.rs
//! pub mod assets;
//! // lib.rs generate_handler![..., commands::assets::asset_allow_directory,
//! //                          commands::assets::asset_allow_file]
//! ```
//!
//! Frontend (Tauri converts snake_case; args are camelCase keys):
//! `invoke<void>("asset_allow_directory", { path })` /
//! `invoke<void>("asset_allow_file", { path })` -- `path` absolute, must
//! exist and be a directory / regular file respectively (`Err(String)` otherwise).
//!
//! ## Tauri 2.13 API (verified)
//!
//! `Manager::asset_protocol_scope()` (trait `tauri::Manager`, no extension
//! trait) returns the `scope::fs::Scope` guarding the `asset:` protocol,
//! with `allow_file<P: AsRef<Path>>(&self, path: P) -> tauri::Result<()>`
//! and `allow_directory<P: AsRef<Path>>(&self, path: P, recursive: bool)
//! -> tauri::Result<()>` -- exactly the calls below. The method is
//! `#[cfg(feature = "protocol-asset")]`-gated, so the `tauri` dependency
//! in `Cargo.toml` must enable that Cargo feature
//! (`features = ["protocol-asset"]`); `"assetProtocol.enable": true` in
//! `tauri.conf.json` alone does NOT enable the Cargo feature (it only
//! turns the protocol on at runtime against the configured scope).
//! Do not "fix" a mismatch by widening the conf scope to compensate.
//!
//! ## Security tradeoff: broad static scope vs picker-granted scope
//!
//! * Static `$HOME/**` (as in the snippet): zero wiring -- any project media
//!   loads immediately, including on reopened projects and external drives
//!   under the home dir. Cost: any renderer compromise (XSS, malicious
//!   bundle) can read EVERYTHING under `$HOME`/`$APPDATA`/`$TEMP` over
//!   `asset:` (read-only, but confidentiality is the asset: `.ssh`, browser
//!   profiles, documents). This matches today's Electron trusted-renderer
//!   model (the preload already gives the renderer unrestricted `fs.*`;
//!   see `commands/fs.rs` header) -- acceptable only while the webview
//!   loads nothing but the first-party local bundle.
//! * Runtime per-file/per-directory grants (this module): least privilege --
//!   only files the user picked, project media/proxy dirs, or relinked
//!   files become readable, and only for the process lifetime. Cost: every
//!   import/relink/reopen path must grant BEFORE first `convertFileSrc` use
//!   (else 403), grants do not persist across restarts (re-grant on project
//!   open -- `native-path-hydration.ts` is the natural place), and a
//!   directory grant exposes that whole tree (prefer `asset_allow_file`
//!   for single media files; reserve directories for app-owned
//!   Media/Proxies/cache folders).
//! Recommendation: ship picker/project grants as the primary mechanism and
//! treat the conf scope as a narrowing fallback (ideally app-data/temp
//! roots only) rather than `$HOME/**` once wiring lands.

use std::fs;
use std::path::{Path, PathBuf};

use tauri::{AppHandle, Manager};

/// Every command defined in this file, for the integrator's
/// `generate_handler!` list. Nothing is registered from here.
#[allow(dead_code)]
pub const ASSET_COMMANDS: &[&str] = &["asset_allow_directory", "asset_allow_file"];

/// Validate a caller-supplied path for a scope grant: non-empty, absolute,
/// existing, and of the expected kind (directory vs regular file).
///
/// Existence is required because Tauri's allow calls canonicalise the path
/// and error on missing paths anyway -- surfacing that here gives the
/// frontend an actionable message, and headed callers (`stat` in
/// `desktop-ingest.ts` / `native-path-hydration.ts`) already confirm
/// existence before granting. The path is passed to Tauri un-canonicalised
/// (Tauri canonicalises internally for both grant and request checks);
/// only validation metadata follows symlinks, like Electron's picker paths.
fn validated_path(path: &str, want_directory: bool) -> Result<PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("asset scope path is empty".to_string());
    }
    let candidate = PathBuf::from(trimmed);
    if !candidate.is_absolute() {
        return Err(format!(
            "asset scope path must be absolute: {trimmed}"
        ));
    }
    let metadata = fs::metadata(&candidate)
        .map_err(|e| format!("asset scope path is not readable ({e}): {trimmed}"))?;
    if want_directory && !metadata.is_dir() {
        return Err(format!("asset scope directory is not a directory: {trimmed}"));
    }
    if !want_directory && !metadata.is_file() {
        return Err(format!("asset scope file is not a regular file: {trimmed}"));
    }
    Ok(candidate)
}

/// Grant one existing file to the `asset:` protocol for this process's
/// lifetime: afterwards `convertFileSrc(path)` URLs for it load in the
/// webview (subject to `app.security.assetProtocol.enable` in the config;
/// a disabled protocol makes every asset request fail regardless of grants).
///
/// Frontend: `invoke("asset_allow_file", { path })`.
#[tauri::command]
pub fn asset_allow_file(app: AppHandle, path: String) -> Result<(), String> {
    let file = validated_path(&path, false)?;
    app.asset_protocol_scope()
        .allow_file(Path::new(&file))
        .map_err(|e| format!("could not allow asset file {}: {e}", file.display()))
}

/// Grant one existing directory (recursively) to the `asset:` protocol for
/// this process's lifetime. Prefer this only for app-owned trees (project
/// Media/Proxies folders, thumbnail cache); use `asset_allow_file` for
/// individual user media so unrelated siblings stay unreadable.
///
/// Frontend: `invoke("asset_allow_directory", { path })`.
#[tauri::command]
pub fn asset_allow_directory(app: AppHandle, path: String) -> Result<(), String> {
    let dir = validated_path(&path, true)?;
    app.asset_protocol_scope()
        .allow_directory(Path::new(&dir), true)
        .map_err(|e| format!("could not allow asset directory {}: {e}", dir.display()))
}
