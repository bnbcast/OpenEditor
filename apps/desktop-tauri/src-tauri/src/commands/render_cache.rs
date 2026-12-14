//! Render-cache commands: Tauri port of the Electron scratch-disk render cache
//! (`apps/desktop/src/main/render-cache/settings.ts` + `ipc.ts` + `disk-store.ts`,
//! preload surface `renderCache` in `apps/desktop/src/preload/index.ts`).
//!
//! Commands (register ALL of these in the single `generate_handler!` in
//! `src/lib.rs`, and declare `pub mod render_cache;` in `src/commands/mod.rs`):
//!   commands::render_cache::rendercache_get_settings
//!   commands::render_cache::rendercache_set_settings
//!   commands::render_cache::rendercache_dir
//!   commands::render_cache::rendercache_stats
//!   commands::render_cache::rendercache_clear
//!   commands::render_cache::render_cache_pick_scratch
//!   commands::render_cache::render_cache_open
//!   commands::render_cache::render_cache_put
//!   commands::render_cache::render_cache_get
//!   commands::render_cache::render_cache_delete
//!   commands::render_cache::render_cache_list
//!   commands::render_cache::render_cache_stat
//!
//! Frontend equivalents of the preload surface:
//!   getSettings()   -> invoke('rendercache_get_settings')
//!   setCap(n)       -> invoke('rendercache_set_settings', { partial: { capBytes: n } })
//!   resetScratch()  -> invoke('rendercache_set_settings', { partial: { scratchDir: null } })
//!   clearProject(p) -> invoke('rendercache_clear', { scope: 'project', projectId: p })
//!   clearAll()      -> invoke('rendercache_clear', { scope: 'all' })
//!   usage()         -> invoke('rendercache_stats')   // { totalBytes, fileCount }
//!   cache dir       -> invoke('rendercache_dir')
//!   pickScratch()   -> invoke('render_cache_pick_scratch')  // { changed, error, settings }
//!   open(p)         -> invoke('render_cache_open', { project: p })            // true
//!   put(p, k, data) -> invoke('render_cache_put', { project: p, key: k, data }) // true
//!   get(p, k)       -> invoke('render_cache_get', { project: p, key: k })    // ArrayBuffer | null
//!   delete(p, keys) -> invoke('render_cache_delete', { project: p, keys })   // true
//!   list(p)         -> invoke('render_cache_list', { project: p })           // [{ key, bytes }]
//!   stat(paths)     -> invoke('render_cache_stat', { paths })                // [{ size, mtimeMs } | null]
//!
//! Frame-store notes for the integrator:
//! - Names/args above are shim-exact (`apps/web/src/desktop/tauri-bridge.ts`
//!   `renderCache` invokes `render_cache_*` with `{ project, key, data/keys/paths }`).
//!   Electron's preload `get` returns `Uint8Array | undefined`; the Tauri command
//!   returns a raw `Response` (JS `ArrayBuffer`) on a hit and JSON `null` on a miss,
//!   so the shim should map it (`data ? new Uint8Array(data) : undefined`).
//! - There is no exists/head command: Electron has none either (`list` bytes and
//!   `stat` cover existence probes).
//! - The frame store root is `cache_dir()` (`app_data_dir()/render-cache`), the same
//!   root T19's stats/clear walk, with Electron disk-store file names inside
//!   `<root>/<project>/` (`<key>.frm`, `index.json` for `__index__`). A picked
//!   `scratchDir` is persisted like the settings commands above but is not yet
//!   honoured as the store root (pre-existing gap vs Electron's
//!   `<scratchDir>/OpenReel Render Cache`; unify stats/clear/store together).

use serde::Serialize;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};
use std::{env, fs};
use tauri::Manager;

/// Mirrors `RENDER_CACHE_MIN_CAP_BYTES` in `apps/desktop/src/shared/render-cache.ts` (512 MiB).
const RENDER_CACHE_MIN_CAP_BYTES: u64 = 512 * 1024 * 1024;
/// Mirrors `RENDER_CACHE_DEFAULT_CAP_BYTES` (20 GiB) = `DEFAULT_RENDER_CACHE_SETTINGS.capBytes`.
const RENDER_CACHE_DEFAULT_CAP_BYTES: u64 = 20 * 1024 * 1024 * 1024;
/// Mirrors `RENDER_CACHE_MAX_CAP_BYTES` (2 TiB).
const RENDER_CACHE_MAX_CAP_BYTES: u64 = 2 * 1024 * 1024 * 1024 * 1024;

/// On-disk settings (`apps/desktop/src/main/render-cache/settings.ts`:
/// `StoredRenderCacheSettings`, persisted as `{ version: 1, scratchDir, capBytes }`).
#[derive(Debug, Clone)]
struct StoredSettings {
    /// `None` = user has not chosen a folder (Electron default `scratchDir: null`).
    scratch_dir: Option<String>,
    cap_bytes: u64,
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self {
            scratch_dir: None,
            cap_bytes: RENDER_CACHE_DEFAULT_CAP_BYTES,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderCacheStats {
    pub total_bytes: u64,
    pub file_count: u64,
}

fn settings_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("render-cache-settings.json"))
        .map_err(|err| err.to_string())
}

fn cache_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("render-cache"))
        .map_err(|err| err.to_string())
}

/// Lexically resolves `.`/`..` like `path.resolve` in `isAcceptableScratchDir`.
fn normalize_absolute(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                out.push(component.as_os_str());
            }
        }
    }
    Some(out)
}

/// Mirrors `isAcceptableScratchDir`: absolute, and neither the filesystem root nor the home folder.
fn is_acceptable_scratch_dir(dir: &str) -> bool {
    let Some(resolved) = normalize_absolute(Path::new(dir)) else {
        return false;
    };
    if resolved.parent().is_none() {
        return false; // filesystem root ("/" or "C:\\")
    }
    for var in ["HOME", "USERPROFILE"] {
        if let Some(home) = env::var_os(var) {
            if let Some(home) = normalize_absolute(&PathBuf::from(home)) {
                if resolved == home {
                    return false;
                }
            }
        }
    }
    true
}

/// Mirrors the cap handling in `loadRenderCacheSettings`: finite number, rounded, clamped.
fn normalize_cap_bytes(value: &Value) -> Option<u64> {
    let cap = value.as_f64()?;
    if !cap.is_finite() {
        return None;
    }
    Some(cap.round().clamp(
        RENDER_CACHE_MIN_CAP_BYTES as f64,
        RENDER_CACHE_MAX_CAP_BYTES as f64,
    ) as u64)
}

/// Mirrors `loadRenderCacheSettings`: unreadable/invalid contents fall back to defaults.
fn stored_from_value(value: &Value) -> StoredSettings {
    let scratch_dir = match value.get("scratchDir") {
        Some(Value::String(dir)) if is_acceptable_scratch_dir(dir) => Some(dir.clone()),
        _ => None,
    };
    let cap_bytes = value
        .get("capBytes")
        .and_then(normalize_cap_bytes)
        .unwrap_or(RENDER_CACHE_DEFAULT_CAP_BYTES);
    StoredSettings {
        scratch_dir,
        cap_bytes,
    }
}

fn load_stored_settings(path: &Path) -> StoredSettings {
    let Ok(text) = fs::read_to_string(path) else {
        return StoredSettings::default();
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => stored_from_value(&value),
        Err(_) => StoredSettings::default(),
    }
}

/// Mirrors `saveRenderCacheSettings`: sibling temp file (`<file>.<pid>.tmp`), then rename.
/// Unlike Electron (which swallows write errors), failures are returned to the caller.
fn save_stored_settings(path: &Path, settings: &StoredSettings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let payload = serde_json::json!({
        "version": 1,
        "scratchDir": settings.scratch_dir.as_deref(),
        "capBytes": settings.cap_bytes,
    });
    let text = serde_json::to_string_pretty(&payload).map_err(|err| err.to_string())?;
    let tmp = PathBuf::from(format!("{}.{}.tmp", path.display(), std::process::id()));
    if let Err(err) = fs::write(&tmp, text) {
        let _ = fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    Ok(())
}

/// Mirrors the `view()` shape returned by Electron's `getSettings`/`setCap`/`resetScratch`
/// (`OpenReelRenderCacheSettings` in `apps/web/src/types/global.d.ts`).
/// `freeBytes` is always null: std has no portable statfs and no new crates are allowed here
/// (Electron reports `statfs` free bytes; see the gap note in the agent report).
fn settings_view(default_cache_dir: &Path, stored: &StoredSettings) -> Value {
    serde_json::json!({
        "scratchDir": stored.scratch_dir.clone().unwrap_or_else(|| default_cache_dir.display().to_string()),
        "isDefault": stored.scratch_dir.is_none(),
        "capBytes": stored.cap_bytes,
        "freeBytes": Value::Null,
    })
}

/// Manual recursive walk (no walkdir crate): total file bytes + file count under `dir`.
/// A missing/unreadable directory contributes zero; symlinked dirs are not followed.
fn walk_stats(dir: &Path) -> RenderCacheStats {
    let mut stats = RenderCacheStats {
        total_bytes: 0,
        file_count: 0,
    };
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if file_type.is_file() {
                if let Ok(metadata) = entry.metadata() {
                    stats.total_bytes += metadata.len();
                    stats.file_count += 1;
                }
            }
        }
    }
    stats
}

/// Mirrors Electron's `projectKeySchema` (`^[A-Za-z0-9_-]{1,80}$`) so a project id can
/// never escape the cache dir via `..`/separators.
fn is_valid_project_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 80
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `renderCache.getSettings()`: stored settings as the preload view shape
/// (`{ scratchDir, isDefault, capBytes, freeBytes }`). A missing/unreadable settings
/// file yields the Electron defaults: `scratchDir: null` (-> default cache dir,
/// `isDefault: true`) and `capBytes: 21474836480` (20 GiB).
#[tauri::command]
pub fn rendercache_get_settings(app: tauri::AppHandle) -> Result<Value, String> {
    let path = settings_path(&app)?;
    let stored = load_stored_settings(&path);
    Ok(settings_view(&cache_dir(&app)?, &stored))
}

/// Merge a partial settings object into the stored settings, persist atomically to
/// `app_data_dir()/render-cache-settings.json`, and return the merged preload view.
/// Recognized keys mirror Electron's separate `setCap`/`resetScratch` handlers:
/// `capBytes` (finite number; rounded and clamped to 512 MiB..=2 TiB) and `scratchDir`
/// (string accepted only when absolute and neither filesystem root nor home; `null`
/// resets to the default). Unknown keys are ignored, as Electron's loader drops them.
#[tauri::command]
pub fn rendercache_set_settings(app: tauri::AppHandle, partial: Value) -> Result<Value, String> {
    let Some(partial) = partial.as_object() else {
        return Err("render-cache settings partial must be a JSON object".to_string());
    };
    let path = settings_path(&app)?;
    let mut merged = load_stored_settings(&path);
    if let Some(scratch_dir) = partial.get("scratchDir") {
        merged.scratch_dir = match scratch_dir {
            Value::Null => None,
            Value::String(dir) if is_acceptable_scratch_dir(dir) => Some(dir.clone()),
            _ => {
                return Err(
                    "scratchDir must be an absolute folder other than the drive root or home folder"
                        .to_string(),
                )
            }
        };
    }
    if let Some(cap_bytes) = partial.get("capBytes") {
        merged.cap_bytes = normalize_cap_bytes(cap_bytes)
            .ok_or_else(|| "capBytes must be a finite number".to_string())?;
    }
    save_stored_settings(&path, &merged)?;
    Ok(settings_view(&cache_dir(&app)?, &merged))
}

/// The cache directory: `app_data_dir()/render-cache` as a string path.
#[tauri::command]
pub fn rendercache_dir(app: tauri::AppHandle) -> Result<String, String> {
    Ok(cache_dir(&app)?.display().to_string())
}

/// `{ totalBytes, fileCount }` for everything under `rendercache_dir()` (recursive walk).
#[tauri::command]
pub fn rendercache_stats(app: tauri::AppHandle) -> Result<RenderCacheStats, String> {
    Ok(walk_stats(&cache_dir(&app)?))
}

/// Clear the whole cache (`scope: "all"`) or one project subdir (`scope: "project"`,
/// `project_id` matching `^[A-Za-z0-9_-]{1,80}$`), recreating the removed directory.
/// Returns the freed-bytes estimate (bytes present under the target before removal).
/// Frontend: `invoke('rendercache_clear', { scope: 'all' })` /
/// `invoke('rendercache_clear', { scope: 'project', projectId })`.
#[tauri::command]
pub fn rendercache_clear(
    app: tauri::AppHandle,
    scope: String,
    project_id: Option<String>,
) -> Result<u64, String> {
    let base = cache_dir(&app)?;
    let target = match scope.as_str() {
        "all" => base,
        "project" => {
            let Some(project_id) = project_id else {
                return Err("project_id is required when scope is \"project\"".to_string());
            };
            if !is_valid_project_key(&project_id) {
                return Err(format!("invalid render-cache project id: {project_id}"));
            }
            base.join(project_id)
        }
        other => return Err(format!("unknown render-cache clear scope: {other}")),
    };

    let freed = walk_stats(&target).total_bytes;
    match fs::symlink_metadata(&target) {
        Ok(metadata) if metadata.is_dir() => {
            fs::remove_dir_all(&target).map_err(|err| err.to_string())?;
        }
        Ok(_) => {
            fs::remove_file(&target).map_err(|err| err.to_string())?;
        }
        Err(_) => {}
    }
    fs::create_dir_all(&target).map_err(|err| err.to_string())?;
    Ok(freed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_scratch() -> String {
        std::env::temp_dir()
            .join("openreel-render-cache-test-scratch")
            .display()
            .to_string()
    }

    #[test]
    fn normalize_cap_bytes_clamps_to_min_and_max() {
        assert_eq!(
            normalize_cap_bytes(&serde_json::json!(1)),
            Some(RENDER_CACHE_MIN_CAP_BYTES)
        );
        assert_eq!(
            normalize_cap_bytes(&serde_json::json!(RENDER_CACHE_MIN_CAP_BYTES)),
            Some(RENDER_CACHE_MIN_CAP_BYTES)
        );
        assert_eq!(
            normalize_cap_bytes(&serde_json::json!(RENDER_CACHE_MAX_CAP_BYTES)),
            Some(RENDER_CACHE_MAX_CAP_BYTES)
        );
        assert_eq!(
            normalize_cap_bytes(&serde_json::json!(3_000_000_000_000u64)),
            Some(RENDER_CACHE_MAX_CAP_BYTES)
        );
    }

    #[test]
    fn normalize_cap_bytes_rounds_in_range_values() {
        assert_eq!(
            normalize_cap_bytes(&serde_json::json!(600_000_000.4)),
            Some(600_000_000)
        );
        assert_eq!(
            normalize_cap_bytes(&serde_json::json!(600_000_000.6)),
            Some(600_000_001)
        );
        assert_eq!(
            normalize_cap_bytes(&serde_json::json!(600_000_000u64)),
            Some(600_000_000)
        );
    }

    #[test]
    fn normalize_cap_bytes_rejects_non_numbers() {
        assert_eq!(normalize_cap_bytes(&serde_json::json!("lots")), None);
        assert_eq!(normalize_cap_bytes(&serde_json::json!(null)), None);
        assert_eq!(normalize_cap_bytes(&serde_json::json!(true)), None);
        assert_eq!(normalize_cap_bytes(&serde_json::json!([1, 2])), None);
    }

    #[test]
    fn normalize_absolute_resolves_dotdot_and_rejects_relative_paths() {
        assert_eq!(
            normalize_absolute(std::path::Path::new("relative/path")),
            None
        );
        let base = std::env::temp_dir();
        let messy = base.join("a").join("..").join("b");
        assert_eq!(normalize_absolute(&messy), Some(base.join("b")));
    }

    #[test]
    fn is_acceptable_scratch_dir_requires_absolute_non_root_non_home() {
        assert!(!is_acceptable_scratch_dir(""));
        assert!(!is_acceptable_scratch_dir("relative/scratch"));
        assert!(!is_acceptable_scratch_dir("./scratch"));
        // Filesystem root: rejected as a root on Windows, as non-absolute elsewhere.
        assert!(!is_acceptable_scratch_dir(r"C:\"));
        assert!(!is_acceptable_scratch_dir("/"));
        assert!(is_acceptable_scratch_dir(&temp_scratch()));
        // `..` segments are resolved lexically before the checks.
        let via_dotdot = std::env::temp_dir()
            .join("sub")
            .join("..")
            .join("scratch2")
            .display()
            .to_string();
        assert!(is_acceptable_scratch_dir(&via_dotdot));
        // The home folder itself is rejected whenever the env var is present
        // (and a relative/root home value is rejected as non-absolute/root anyway).
        for var in ["HOME", "USERPROFILE"] {
            if let Some(home) = std::env::var_os(var) {
                assert!(!is_acceptable_scratch_dir(&home.to_string_lossy()));
            }
        }
    }

    #[test]
    fn stored_from_value_keeps_valid_values_and_falls_back_for_invalid() {
        let scratch = temp_scratch();
        let stored = stored_from_value(
            &serde_json::json!({"scratchDir": scratch.clone(), "capBytes": 600_000_000u64}),
        );
        assert_eq!(stored.scratch_dir.as_deref(), Some(scratch.as_str()));
        assert_eq!(stored.cap_bytes, 600_000_000);

        // Cap is clamped on load, a missing scratchDir stays at the default.
        let clamped = stored_from_value(&serde_json::json!({"capBytes": 1}));
        assert_eq!(clamped.scratch_dir, None);
        assert_eq!(clamped.cap_bytes, RENDER_CACHE_MIN_CAP_BYTES);

        // Relative scratchDir and non-numeric cap both fall back to defaults.
        let invalid = stored_from_value(
            &serde_json::json!({"scratchDir": "relative/path", "capBytes": "lots"}),
        );
        assert_eq!(invalid.scratch_dir, None);
        assert_eq!(invalid.cap_bytes, RENDER_CACHE_DEFAULT_CAP_BYTES);

        // Explicit null resets the scratch dir; an over-max cap clamps to max.
        let reset = stored_from_value(
            &serde_json::json!({"scratchDir": null, "capBytes": 3_000_000_000_000u64}),
        );
        assert_eq!(reset.scratch_dir, None);
        assert_eq!(reset.cap_bytes, RENDER_CACHE_MAX_CAP_BYTES);

        // A filesystem-root scratchDir is dropped, not stored.
        let root = stored_from_value(
            &serde_json::json!({"scratchDir": r"C:\", "capBytes": 600_000_000u64}),
        );
        assert_eq!(root.scratch_dir, None);

        // Empty object yields the defaults.
        let empty = stored_from_value(&serde_json::json!({}));
        assert_eq!(empty.scratch_dir, None);
        assert_eq!(empty.cap_bytes, RENDER_CACHE_DEFAULT_CAP_BYTES);
    }

    #[test]
    fn settings_view_defaults_to_cache_dir_and_reports_custom_scratch() {
        let default_dir = std::env::temp_dir().join("openreel-default-cache");
        let fallback = settings_view(&default_dir, &StoredSettings::default());
        assert_eq!(
            fallback["scratchDir"],
            serde_json::json!(default_dir.display().to_string())
        );
        assert_eq!(fallback["isDefault"], serde_json::json!(true));
        assert_eq!(
            fallback["capBytes"],
            serde_json::json!(RENDER_CACHE_DEFAULT_CAP_BYTES)
        );
        assert_eq!(fallback["freeBytes"], serde_json::Value::Null);

        let scratch = temp_scratch();
        let custom = StoredSettings {
            scratch_dir: Some(scratch.clone()),
            cap_bytes: 600_000_000,
        };
        let view = settings_view(&default_dir, &custom);
        assert_eq!(view["scratchDir"], serde_json::json!(scratch));
        assert_eq!(view["isDefault"], serde_json::json!(false));
        assert_eq!(view["capBytes"], serde_json::json!(600_000_000u64));
    }

    #[test]
    fn is_valid_project_key_matches_the_electron_schema() {
        assert!(is_valid_project_key("project-1_A"));
        assert!(is_valid_project_key(&"a".repeat(80)));
        assert!(!is_valid_project_key(""));
        assert!(!is_valid_project_key(&"a".repeat(81)));
        assert!(!is_valid_project_key("../escape"));
        assert!(!is_valid_project_key("a/b"));
        assert!(!is_valid_project_key(r"a\b"));
        assert!(!is_valid_project_key("a b"));
        assert!(!is_valid_project_key("proj!"));
    }
}

// ---------------------------------------------------------------------------
// Frame store: Tauri port of `RenderCacheDisk` + the frame ops in
// `apps/desktop/src/main/render-cache/ipc.ts` (`open/put/get/delete/list/stat`
// plus the `pickScratch` dialog).
//
// Integrator: register ALL of these in the single `generate_handler!` in
// `src/lib.rs` (also listed in the module header at the top of this file):
//   commands::render_cache::render_cache_pick_scratch
//   commands::render_cache::render_cache_open
//   commands::render_cache::render_cache_put
//   commands::render_cache::render_cache_get
//   commands::render_cache::render_cache_delete
//   commands::render_cache::render_cache_list
//   commands::render_cache::render_cache_stat
// Shim-exact names/args (tauri-bridge.ts): `render_cache_*` with
// `{ project }`, `{ project, key, data }`, `{ project, key }`,
// `{ project, keys }`, `{ paths }`.
// ---------------------------------------------------------------------------

/// Every frame-store command defined in this section, for the integrator's
/// `generate_handler!` list (same pattern as `FS_COMMANDS` in `commands/fs.rs`).
#[allow(dead_code)]
pub const RENDER_CACHE_FRAME_COMMANDS: &[&str] = &[
    "render_cache_pick_scratch",
    "render_cache_open",
    "render_cache_put",
    "render_cache_get",
    "render_cache_delete",
    "render_cache_list",
    "render_cache_stat",
];

/// Mirrors `STALE_PROJECT_MS` in Electron's `render-cache/ipc.ts` (30 days).
const STALE_PROJECT_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// Mirrors `renderCacheDeleteArgsSchema` (`keys` max 100_000) in `shared/render-cache.ts`.
const MAX_DELETE_KEYS: usize = 100_000;
/// Mirrors `renderCacheStatArgsSchema` (`paths` max 5000, each 1..=4096 chars).
const MAX_STAT_PATHS: usize = 5000;
const MAX_STAT_PATH_CHARS: usize = 4096;
/// Electron `RenderCacheDiskFullError` message (ENOSPC on write).
const DISK_FULL_MESSAGE: &str =
    "The scratch disk is full. Free up space or choose another scratch folder in Settings > Render cache.";

/// `renderCache.list(project)` row (`Array<{ key, bytes }>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderFrameEntry {
    pub key: String,
    pub bytes: u64,
}

/// `renderCache.stat(paths)` row (`{ size, mtimeMs }`; missing/non-files are `null`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderStatEntry {
    pub size: u64,
    pub mtime_ms: u64,
}

/// Per-project usage row, mirroring `RenderCacheDisk.usage()`:
/// `touchedAt` is the newest mtime/atime across the project's valid frame files.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // `files` mirrors Electron's usage() row shape for the integrator.
struct ProjectUsage {
    key: String,
    bytes: u64,
    files: u64,
    touched_at_ms: u64,
}

fn system_time_ms(time: std::time::SystemTime) -> u64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map(|dur| dur.as_secs().saturating_mul(1000).saturating_add(dur.subsec_millis() as u64))
        .unwrap_or(0)
}

fn now_ms() -> u64 {
    system_time_ms(std::time::SystemTime::now())
}

/// Mirrors `frameKeySchema` (`^(f\d{1,9}|__index__)$`) in `shared/render-cache.ts`.
fn is_valid_frame_key(key: &str) -> bool {
    if key == "__index__" {
        return true;
    }
    match key.strip_prefix('f') {
        Some(digits) => {
            !digits.is_empty()
                && digits.len() <= 9
                && digits.bytes().all(|b| b.is_ascii_digit())
        }
        None => false,
    }
}

/// Mirrors `fileFor` in Electron's `disk-store.ts`: `__index__` -> `index.json`,
/// frame `f<n>` -> `f<n>.frm`.
fn frame_file_name(key: &str) -> Option<String> {
    if key == "__index__" {
        Some("index.json".to_string())
    } else if is_valid_frame_key(key) {
        Some(format!("{key}.frm"))
    } else {
        None
    }
}

/// Mirrors `keyFor` in Electron's `disk-store.ts` (inverse of `frame_file_name`).
fn key_for_file_name(name: &str) -> Option<String> {
    if name == "index.json" {
        return Some("__index__".to_string());
    }
    let stem = name.strip_suffix(".frm")?;
    // Electron `keyFor` matches only `^(f\d{1,9})\.frm$` here; `__index__`
    // maps solely via `index.json` above, so `__index__.frm` is not a frame.
    if stem != "__index__" && is_valid_frame_key(stem) {
        Some(stem.to_string())
    } else {
        None
    }
}

fn project_dir(root: &Path, project: &str) -> Result<PathBuf, String> {
    if !is_valid_project_key(project) {
        return Err(format!("invalid render-cache project id: {project}"));
    }
    Ok(root.join(project))
}

fn frame_path(root: &Path, project: &str, key: &str) -> Result<PathBuf, String> {
    let dir = project_dir(root, project)?;
    let Some(file) = frame_file_name(key) else {
        return Err(format!("invalid render-cache frame key: {key}"));
    };
    Ok(dir.join(file))
}

/// Atomic frame write (`<target>.<pid>.tmp` then rename), mirroring `RenderCacheDisk.put`.
fn put_frame_inner(root: &Path, project: &str, key: &str, data: &[u8]) -> Result<(), String> {
    let dir = project_dir(root, project)?;
    let target = frame_path(root, project, key)?;
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let tmp = PathBuf::from(format!("{}.{}.tmp", target.display(), std::process::id()));
    match fs::write(&tmp, data).and_then(|()| fs::rename(&tmp, &target)) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            // ENOSPC (28 on Unix, ERROR_DISK_FULL 112 on Windows) gets Electron's message.
            if matches!(err.raw_os_error(), Some(28) | Some(112)) {
                Err(DISK_FULL_MESSAGE.to_string())
            } else {
                Err(err.to_string())
            }
        }
    }
}

/// Mirrors `RenderCacheDisk.get`: a missing frame is `Ok(None)`, other errors surface.
fn get_frame_inner(root: &Path, project: &str, key: &str) -> Result<Option<Vec<u8>>, String> {
    let path = frame_path(root, project, key)?;
    match fs::read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

/// Mirrors `RenderCacheDisk.delete`: every key is validated before any removal,
/// and missing files are fine (`rm force`).
fn delete_frames_inner(root: &Path, project: &str, keys: &[String]) -> Result<(), String> {
    if keys.len() > MAX_DELETE_KEYS {
        return Err(format!(
            "render-cache delete accepts at most {MAX_DELETE_KEYS} keys, got {}",
            keys.len()
        ));
    }
    let mut paths = Vec::with_capacity(keys.len());
    for key in keys {
        paths.push(frame_path(root, project, key)?);
    }
    for path in &paths {
        if let Err(err) = fs::remove_file(path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                return Err(err.to_string());
            }
        }
    }
    Ok(())
}

/// Mirrors `RenderCacheDisk.list`: missing project dir -> `[]`, crash-leftover
/// `*.tmp` files are removed and skipped, other unrecognised names are skipped.
fn list_frames_inner(root: &Path, project: &str) -> Result<Vec<RenderFrameEntry>, String> {
    let dir = project_dir(root, project)?;
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.to_string()),
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(key) = key_for_file_name(&name) else {
            if name.ends_with(".tmp") {
                let _ = fs::remove_file(entry.path());
            }
            continue;
        };
        if let Ok(metadata) = entry.metadata() {
            if metadata.is_file() {
                out.push(RenderFrameEntry {
                    key,
                    bytes: metadata.len(),
                });
            }
        }
    }
    Ok(out)
}

/// Mirrors the `renderCacheStat` handler (size + floored mtime per existing file,
/// `null` for missing/non-file paths) and its zod bounds (whole call rejected).
fn stat_paths_inner(paths: &[String]) -> Result<Vec<Option<RenderStatEntry>>, String> {
    if paths.len() > MAX_STAT_PATHS {
        return Err(format!(
            "render-cache stat accepts at most {MAX_STAT_PATHS} paths, got {}",
            paths.len()
        ));
    }
    for path in paths {
        let chars = path.chars().count();
        if chars == 0 || chars > MAX_STAT_PATH_CHARS {
            return Err(format!(
                "render-cache stat paths must be 1..={MAX_STAT_PATH_CHARS} characters"
            ));
        }
    }
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        match fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => out.push(Some(RenderStatEntry {
                size: metadata.len(),
                mtime_ms: system_time_ms(
                    metadata.modified().unwrap_or(std::time::UNIX_EPOCH),
                ),
            })),
            _ => out.push(None),
        }
    }
    Ok(out)
}

/// Mirrors `RenderCacheDisk.usage` (valid projects/frame files only).
/// Symlinked entries are not followed into (`file_type` from the dirent).
fn collect_project_usage(root: &Path) -> Vec<ProjectUsage> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let key = entry.file_name().to_string_lossy().into_owned();
        if !is_valid_project_key(&key) {
            continue;
        }
        let mut usage = ProjectUsage {
            key,
            bytes: 0,
            files: 0,
            touched_at_ms: 0,
        };
        if let Ok(files) = fs::read_dir(entry.path()) {
            for file in files.flatten() {
                let name = file.file_name().to_string_lossy().into_owned();
                if key_for_file_name(&name).is_none() {
                    continue;
                }
                let Ok(metadata) = file.metadata() else {
                    continue;
                };
                if !metadata.is_file() {
                    continue;
                }
                usage.bytes = usage.bytes.saturating_add(metadata.len());
                usage.files += 1;
                let touched = system_time_ms(metadata.modified().unwrap_or(std::time::UNIX_EPOCH))
                    .max(system_time_ms(metadata.accessed().unwrap_or(std::time::UNIX_EPOCH)));
                usage.touched_at_ms = usage.touched_at_ms.max(touched);
            }
        }
        out.push(usage);
    }
    out
}

/// Oldest-mtime frame files of one project first, until `total` fits `cap_bytes`.
/// The project index (`index.json`) is never evicted here; returns the new total.
fn trim_oldest_frame_files(root: &Path, project: &str, cap_bytes: u64, mut total: u64) -> u64 {
    let dir = root.join(project);
    let Ok(entries) = fs::read_dir(&dir) else {
        return total;
    };
    let mut files: Vec<(u64, PathBuf, u64)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(key) = key_for_file_name(&name) else {
            continue;
        };
        if key == "__index__" {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        files.push((
            system_time_ms(metadata.modified().unwrap_or(std::time::UNIX_EPOCH)),
            entry.path(),
            metadata.len(),
        ));
    }
    files.sort();
    for (_mtime_ms, path, bytes) in files {
        if total <= cap_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(bytes);
        }
    }
    total
}

/// Mirrors `RenderCacheDisk.trim`: delete whole least-recently-touched projects
/// (never `keep`) until the cache fits `cap_bytes`; returns the removed keys.
/// Simplified file-level fallback (only when `file_fallback`): if the cache is
/// still over cap afterwards (i.e. only `keep` remains), delete `keep`'s oldest
/// frame files by mtime (Electron leaves intra-project eviction to the renderer's
/// own budget, but its `trim` trigger is a put here, so stop the growth there).
fn trim_cache_inner(
    root: &Path,
    cap_bytes: u64,
    keep: Option<&str>,
    file_fallback: bool,
) -> Vec<String> {
    let mut projects = collect_project_usage(root);
    let mut total: u64 = projects
        .iter()
        .fold(0u64, |sum, p| sum.saturating_add(p.bytes));
    projects.sort_by(|a, b| {
        a.touched_at_ms
            .cmp(&b.touched_at_ms)
            .then_with(|| a.key.cmp(&b.key))
    });
    let mut removed = Vec::new();
    for project in &projects {
        if total <= cap_bytes {
            break;
        }
        if Some(project.key.as_str()) == keep {
            continue;
        }
        if fs::remove_dir_all(root.join(&project.key)).is_ok() {
            total = total.saturating_sub(project.bytes);
            removed.push(project.key.clone());
        }
    }
    if file_fallback && total > cap_bytes {
        if let Some(keep_key) = keep {
            let _ = trim_oldest_frame_files(root, keep_key, cap_bytes, total);
        }
    }
    removed
}

/// Mirrors `RenderCacheDisk.sweepStale`: delete projects untouched for
/// `max_age_ms` (never `keep`); returns the removed keys.
fn sweep_stale_inner(
    root: &Path,
    max_age_ms: u64,
    keep: Option<&str>,
    now_ms_value: u64,
) -> Vec<String> {
    let mut removed = Vec::new();
    for project in collect_project_usage(root) {
        if Some(project.key.as_str()) == keep {
            continue;
        }
        if now_ms_value.saturating_sub(project.touched_at_ms) < max_age_ms {
            continue;
        }
        if fs::remove_dir_all(root.join(&project.key)).is_ok() {
            removed.push(project.key);
        }
    }
    removed
}

fn current_cap_bytes(app: &tauri::AppHandle) -> u64 {
    match settings_path(app) {
        Ok(path) => load_stored_settings(&path).cap_bytes,
        Err(_) => RENDER_CACHE_DEFAULT_CAP_BYTES,
    }
}

/// Electron analogue of `probeWritable`: the folder must exist (or be creatable)
/// and accept a file.
fn probe_writable_inner(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".openreel-probe-{}", std::process::id()));
    if fs::write(&probe, "x").is_err() {
        return false;
    }
    let _ = fs::remove_file(&probe);
    true
}

/// `renderCache.open(project)`: sweep projects untouched for 30 days and trim
/// over-cap projects (never the opened one), like Electron's handler, then
/// return `true`. Sweep/trim are best-effort there (`catch(() => undefined)`);
/// here their errors are swallowed too, but an invalid project key is rejected.
#[tauri::command]
pub fn render_cache_open(app: tauri::AppHandle, project: String) -> Result<bool, String> {
    let root = cache_dir(&app)?;
    project_dir(&root, &project)?;
    let _ = sweep_stale_inner(&root, STALE_PROJECT_MS, Some(&project), now_ms());
    let cap_bytes = current_cap_bytes(&app);
    let _ = trim_cache_inner(&root, cap_bytes, Some(&project), false);
    Ok(true)
}

/// `renderCache.put(project, key, data)`: atomically store one frame blob under
/// `cache_dir()/<project>/` (`<key>.frm`, or `index.json` for `__index__`).
/// Like Electron, an `__index__` put triggers a cap trim (there throttled to
/// 20s; here every index put, which is per-batch, not per-frame); best-effort.
/// Frontend: `invoke('render_cache_put', { project, key, data })` -> `true`.
#[tauri::command]
pub fn render_cache_put(
    app: tauri::AppHandle,
    project: String,
    key: String,
    data: Vec<u8>,
) -> Result<bool, String> {
    let root = cache_dir(&app)?;
    put_frame_inner(&root, &project, &key, &data)?;
    if key == "__index__" {
        let cap_bytes = current_cap_bytes(&app);
        let _ = trim_cache_inner(&root, cap_bytes, Some(&project), true);
    }
    Ok(true)
}

/// `renderCache.get(project, key)`: raw frame bytes, or `null` when missing
/// (Electron returns `undefined`). Returned as `tauri::ipc::Response`: hits are
/// raw bytes (JS `ArrayBuffer`, no JSON number-array blow-up), misses are a
/// `null` JSON body. The shim maps this to Electron's `Uint8Array | undefined`.
/// Frontend: `invoke('render_cache_get', { project, key })`.
#[tauri::command]
pub fn render_cache_get(
    app: tauri::AppHandle,
    project: String,
    key: String,
) -> Result<tauri::ipc::Response, String> {
    let root = cache_dir(&app)?;
    match get_frame_inner(&root, &project, &key)? {
        Some(bytes) => Ok(tauri::ipc::Response::new(bytes)),
        None => Ok(tauri::ipc::Response::new(
            tauri::ipc::InvokeResponseBody::Json("null".to_string()),
        )),
    }
}

/// `renderCache.delete(project, keys)`: remove frames (missing ones are fine);
/// keys are validated (`f<n>` / `__index__`, at most 100_000) before any removal.
/// Frontend: `invoke('render_cache_delete', { project, keys })` -> `true`.
#[tauri::command]
pub fn render_cache_delete(
    app: tauri::AppHandle,
    project: String,
    keys: Vec<String>,
) -> Result<bool, String> {
    let root = cache_dir(&app)?;
    delete_frames_inner(&root, &project, &keys)?;
    Ok(true)
}

/// `renderCache.list(project)` -> `[{ key, bytes }]` for the project's frame
/// files (missing project -> `[]`; crash-leftover `*.tmp` files are cleaned up).
/// Frontend: `invoke('render_cache_list', { project })`.
#[tauri::command]
pub fn render_cache_list(
    app: tauri::AppHandle,
    project: String,
) -> Result<Vec<RenderFrameEntry>, String> {
    let root = cache_dir(&app)?;
    list_frames_inner(&root, &project)
}

/// `renderCache.stat(paths)` -> per-path `{ size, mtimeMs } | null` (size/mtime
/// of source media, folded into persisted content hashes; `null` when the path
/// is missing or not a file). At most 5000 paths of 1..=4096 chars.
/// Frontend: `invoke('render_cache_stat', { paths })`.
#[tauri::command]
pub fn render_cache_stat(paths: Vec<String>) -> Result<Vec<Option<RenderStatEntry>>, String> {
    stat_paths_inner(&paths)
}

/// `renderCache.pickScratch()`: folder dialog (`openDirectory`/`createDirectory`
/// in Electron), then the picked folder must be acceptable (absolute, not the
/// filesystem root or home) and writable before it is persisted. Returns
/// Electron's `{ changed, error, settings }` shape; cancelling is not an error.
/// Runs the blocking dialog via `spawn_blocking` (see `commands/fs.rs`).
/// Frontend: `invoke('render_cache_pick_scratch')`.
#[tauri::command]
pub async fn render_cache_pick_scratch(app: tauri::AppHandle) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_dialog::DialogExt;

        let settings_file = settings_path(&app)?;
        let default_cache_dir = cache_dir(&app)?;
        let picked = {
            let dialog = app.dialog();
            dialog
                .file()
                .set_title("Choose the scratch disk folder for render files")
                .blocking_pick_folder()
        };
        let Some(picked_path) = picked else {
            let stored = load_stored_settings(&settings_file);
            return Ok(serde_json::json!({
                "changed": false,
                "error": Value::Null,
                "settings": settings_view(&default_cache_dir, &stored),
            }));
        };
        let dir = picked_path
            .into_path()
            .map_err(|err| err.to_string())?
            .to_string_lossy()
            .into_owned();
        if !is_acceptable_scratch_dir(&dir) {
            let stored = load_stored_settings(&settings_file);
            return Ok(serde_json::json!({
                "changed": false,
                "error": "Pick a regular folder, not a drive root or your home folder.",
                "settings": settings_view(&default_cache_dir, &stored),
            }));
        }
        if !probe_writable_inner(Path::new(&dir)) {
            let stored = load_stored_settings(&settings_file);
            return Ok(serde_json::json!({
                "changed": false,
                "error": "That folder is not writable.",
                "settings": settings_view(&default_cache_dir, &stored),
            }));
        }
        let mut stored = load_stored_settings(&settings_file);
        stored.scratch_dir = Some(dir);
        save_stored_settings(&settings_file, &stored)?;
        Ok(serde_json::json!({
            "changed": true,
            "error": Value::Null,
            "settings": settings_view(&default_cache_dir, &stored),
        }))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[cfg(test)]
mod frame_store_tests {
    use super::*;

    fn frame_test_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "openreel-frame-store-test-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create frame test root");
        root
    }

    fn sorted_list(root: &Path, project: &str) -> Vec<RenderFrameEntry> {
        let mut entries = list_frames_inner(root, project).expect("list frames");
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        entries
    }

    #[test]
    fn frame_key_and_file_name_mapping_match_electron() {
        assert!(is_valid_frame_key("f1"));
        assert!(is_valid_frame_key("f123456789"));
        assert!(is_valid_frame_key("__index__"));
        assert!(!is_valid_frame_key("f"));
        assert!(!is_valid_frame_key("f1234567890"));
        assert!(!is_valid_frame_key("f1.frm"));
        assert!(!is_valid_frame_key("../../x"));
        assert!(!is_valid_frame_key("F1"));
        assert!(!is_valid_frame_key("index"));

        assert_eq!(frame_file_name("f12").as_deref(), Some("f12.frm"));
        assert_eq!(frame_file_name("__index__").as_deref(), Some("index.json"));
        assert_eq!(frame_file_name("../f1"), None);

        assert_eq!(key_for_file_name("f12.frm").as_deref(), Some("f12"));
        assert_eq!(key_for_file_name("index.json").as_deref(), Some("__index__"));
        assert_eq!(key_for_file_name("f1.frm.123.tmp"), None);
        assert_eq!(key_for_file_name("__index__.frm"), None);
        assert_eq!(key_for_file_name("keep-me.txt"), None);
    }

    #[test]
    fn put_get_list_delete_roundtrip_with_electron_file_names() {
        let root = frame_test_root("roundtrip");
        put_frame_inner(&root, "pAbc", "f12", &vec![7u8; 10]).expect("put frame");
        put_frame_inner(&root, "pAbc", "__index__", b"{}").expect("put index");

        assert_eq!(
            get_frame_inner(&root, "pAbc", "f12").expect("get frame"),
            Some(vec![7u8; 10])
        );
        assert_eq!(get_frame_inner(&root, "pAbc", "f99").expect("get miss"), None);
        assert_eq!(
            sorted_list(&root, "pAbc"),
            vec![
                RenderFrameEntry {
                    key: "__index__".to_string(),
                    bytes: 2,
                },
                RenderFrameEntry {
                    key: "f12".to_string(),
                    bytes: 10,
                },
            ]
        );
        // Electron on-disk layout: <key>.frm / index.json, no leftover temps.
        let dir = root.join("pAbc");
        assert!(dir.join("f12.frm").is_file());
        assert!(dir.join("index.json").is_file());
        let names: Vec<String> = std::fs::read_dir(&dir)
            .expect("read frame dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| !n.ends_with(".tmp")), "temps left: {names:?}");

        delete_frames_inner(&root, "pAbc", &["f12".to_string(), "f404".to_string()])
            .expect("delete frames");
        assert_eq!(get_frame_inner(&root, "pAbc", "f12").expect("get deleted"), None);
        assert_eq!(
            sorted_list(&root, "pAbc"),
            vec![RenderFrameEntry {
                key: "__index__".to_string(),
                bytes: 2,
            }]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn escaping_keys_are_rejected_and_delete_validates_before_removing() {
        let root = frame_test_root("escape");
        assert!(put_frame_inner(&root, "../evil", "f1", b"x").is_err());
        assert!(put_frame_inner(&root, "pAbc", "../../x", b"x").is_err());
        assert!(get_frame_inner(&root, "p/abc", "f1").is_err());
        assert!(list_frames_inner(&root, "a/b").is_err());

        put_frame_inner(&root, "pAbc", "f1", b"x").expect("seed frame");
        assert!(delete_frames_inner(
            &root,
            "pAbc",
            &["f1".to_string(), "../../x".to_string()]
        )
        .is_err());
        // Validation happens before removal: f1 survives the rejected call.
        assert_eq!(
            get_frame_inner(&root, "pAbc", "f1").expect("get surviving frame"),
            Some(b"x".to_vec())
        );
        // A well-formed but absent project lists empty (Electron readdir catch).
        assert_eq!(sorted_list(&root, "pMissing"), Vec::new());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn list_removes_crash_leftover_temp_files() {
        let root = frame_test_root("tmp-cleanup");
        put_frame_inner(&root, "pA", "f1", b"x").expect("put frame");
        let torn = root.join("pA").join("f2.frm.123.tmp");
        std::fs::write(&torn, b"torn").expect("write torn temp");

        let entries = sorted_list(&root, "pA");
        let keys: Vec<&str> = entries.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, vec!["f1"]);
        assert!(!torn.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn trim_removes_least_recently_touched_projects_never_keep() {
        let root = frame_test_root("trim-projects");
        // Sequential writes: pA oldest, then pB, then pC (names also sort the same
        // way, so mtime ties break deterministically).
        for project in ["pA", "pB", "pC"] {
            put_frame_inner(&root, project, "f1", &vec![1u8; 100]).expect("seed project");
        }
        assert_eq!(trim_cache_inner(&root, 250, None, false), vec!["pA".to_string()]);

        // The kept (open) project is exempt even when it is over the cap share.
        put_frame_inner(&root, "pA", "f1", &vec![1u8; 100]).expect("re-seed kept project");
        assert_eq!(
            trim_cache_inner(&root, 150, Some("pA"), false),
            vec!["pB".to_string(), "pC".to_string()]
        );
        let remaining: Vec<String> = collect_project_usage(&root)
            .into_iter()
            .map(|p| p.key)
            .collect();
        assert_eq!(remaining, vec!["pA".to_string()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn trim_file_fallback_deletes_oldest_frames_but_keeps_index() {
        let root = frame_test_root("trim-files");
        put_frame_inner(&root, "pKeep", "__index__", &vec![0u8; 10]).expect("put index");
        for key in ["f1", "f2", "f3"] {
            put_frame_inner(&root, "pKeep", key, &vec![1u8; 10]).expect("put frame");
        }
        // 40 bytes total, cap 25: project-level trim cannot drop the only
        // (kept) project, so the oldest frame files go until it fits (20 bytes).
        let removed = trim_cache_inner(&root, 25, Some("pKeep"), true);
        assert!(removed.is_empty(), "no project should be removed: {removed:?}");
        let entries = sorted_list(&root, "pKeep");
        assert_eq!(entries.len(), 2, "index + one frame survive: {entries:?}");
        assert!(entries.iter().any(|e| e.key == "__index__"));
        let total: u64 = entries.iter().map(|e| e.bytes).sum();
        assert!(total <= 25, "cache fits cap after fallback: {total}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sweep_stale_removes_old_projects_but_never_keep() {
        let root = frame_test_root("sweep-stale");
        put_frame_inner(&root, "pStale", "f1", b"x").expect("seed stale");
        put_frame_inner(&root, "pFresh", "f1", b"x").expect("seed fresh");
        // Pretend "now" is 40 days after the writes: both are stale by age,
        // but the kept project is exempt (mirrors the Electron open() sweep).
        let future_now = now_ms() + 40 * 24 * 60 * 60 * 1000;
        assert_eq!(
            sweep_stale_inner(&root, STALE_PROJECT_MS, Some("pFresh"), future_now),
            vec!["pStale".to_string()]
        );
        assert_eq!(
            sorted_list(&root, "pStale"),
            Vec::<RenderFrameEntry>::new()
        );
        assert_eq!(sorted_list(&root, "pFresh").len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stat_paths_reports_size_and_mtime_or_null_and_enforces_bounds() {
        let root = frame_test_root("stat");
        let file = root.join("media.mp4");
        std::fs::write(&file, b"12345").expect("write media file");
        let missing = root.join("gone.mp4").display().to_string();
        let dir = root.display().to_string();

        let out = stat_paths_inner(&[
            file.display().to_string(),
            missing,
            dir,
        ])
        .expect("stat paths");
        assert_eq!(out.len(), 3);
        let entry = out[0].clone().expect("existing file stat");
        assert_eq!(entry.size, 5);
        assert!(entry.mtime_ms > 0, "mtimeMs should be populated: {entry:?}");
        assert_eq!(out[1], None);
        assert_eq!(out[2], None);

        assert!(stat_paths_inner(&["".to_string()]).is_err());
        assert!(stat_paths_inner(&vec!["x".to_string(); MAX_STAT_PATHS + 1]).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn probe_writable_creates_dir_and_rejects_paths_under_a_file() {
        let root = frame_test_root("probe");
        let writable = root.join("new").join("nested");
        assert!(probe_writable_inner(&writable));
        assert!(writable.is_dir());

        let blocker = root.join("a-file");
        std::fs::write(&blocker, b"x").expect("write blocker file");
        assert!(!probe_writable_inner(&blocker.join("sub")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
