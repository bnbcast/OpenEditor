//! Miscellaneous desktop bridge services, ported from the Electron main process
//! (`apps/desktop/src/main/ipc/{keychain,fonts,samples,ollama-probe,microphone}.ts`,
//! `apps/desktop/src/main/language-state.ts`, handlers in `main/index.ts`).
//!
//! Commands (register ALL of these in the single
//! `tauri::generate_handler![...]` list in `crate::run`, `src/lib.rs`):
//!
//! - `keychain_get_all`        -> `BTreeMap<String, String>`   (all stored entries)
//! - `keychain_get`            -> `Option<String>`            (preload `keychain.get(id)` mirror)
//! - `keychain_set`            -> `()`                        args `{ id, value }` (preload `keychain.set`)
//! - `keychain_delete`         -> `()`                        args `{ id }` (preload `keychain.delete`)
//! - `keychain_clear`          -> `()`                        removes every entry
//! - `language_get`            -> `{ preference, locale? }`   (no Electron preload getter; reads the file below)
//! - `language_set`            -> `{ ok: true }`              args `{ preference?, locale? }`
//!   (preload `language.set({ preference, locale })` -> `{ ok }`; Electron also
//!   rebuilt its native menu + loaded an i18n dictionary — not ported here, see below)
//! - `fonts_list`              -> `Vec<String>` family names (no Electron preload equivalent:
//!   Electron `fonts` IPC only exposed `brotliDecompress`; this is a new Tauri-side listing)
//! - `samples_list`            -> `Vec<SampleClipInfo>`       (preload `samples.list()`, same shape)
//! - `samples_get`             -> `Option<SampleClipData>`    args `{ id }` (preload `samples.get(id)` mirror)
//! - `ollama_probe`            -> `{ reachable, available, models: [{ name, sizeBytes? }], error? }`
//!   (preload `ollama.probe()`; `reachable` is the Electron field name,
//!   `available` is emitted as an alias with the same value)
//! - `microphone_permission_status`  -> `String`              (preload `microphone.status()`; real WinRT query on Windows, stub elsewhere)
//! - `microphone_permission_request` -> `String`              (preload `microphone.request()`; Windows re-queries like Electron, macOS stub dialog)
//! - `microphone_open_settings`      -> `()`                  (preload `microphone.openSettings()`)
//!
//! Shared on-disk state lives in Tauri's `app_data_dir()` (the Electron
//! `userData` equivalent): the OS keyring (keychain values), plus
//! `keychain-index.json` (key ids only, no values), the legacy
//! read/migration-only `openreel-keys.json`, `language.json`, `samples/`,
//! `fonts/`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::Manager as _;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn app_data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map_err(|e| format!("app data dir unavailable: {e}"))
}

/// Atomically replace `path` with `contents` (write sibling temp file, then rename).
/// Mirrors Electron `language-state.ts` (`${file}.${pid}.tmp` + rename).
fn write_file_atomic(path: &Path, contents: &str, secret: bool) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = TMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), n));
    std::fs::write(&tmp, contents).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    if secret {
        use std::os::unix::fs::PermissionsExt as _; // Electron wrote keys with mode 0o600.
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = secret; // Windows: relies on the per-user app-data ACL; no chmod equivalent in std.
    if std::fs::rename(&tmp, path).is_err() {
        // Windows rename can refuse to replace an existing destination in some
        // configurations; fall back to remove-then-rename (tiny race, single-user app).
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("cannot replace {}: {e}", path.display())
        })?;
    }
    Ok(())
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T, secret: bool) -> Result<(), String> {
    let json =
        serde_json::to_string_pretty(value).map_err(|e| format!("cannot serialize {}: {e}", path.display()))?;
    write_file_atomic(path, &json, secret)
}

// ---------------------------------------------------------------------------
// Keychain — OS keyring (primary) + id index + legacy plaintext (read-only)
// ---------------------------------------------------------------------------
//
// SECURITY (T98 upgrade of the T12 plaintext port; the Electron original
// encrypted every value with `safeStorage` and refused to store anything when
// OS encryption was unavailable):
// - Primary store: the OS credential store via the `keyring` crate v3
//   (`windows-native` feature => Windows Credential Manager, DPAPI-protected
//   per user — the Rust analogue of Electron `safeStorage`). Service is
//   "OpenEditor"; account = key id. Documented v3 API only:
//   `Entry::new(service, account)`, `set_password`, `get_password`,
//   `delete_credential`.
// - `keyring` cannot enumerate accounts for a service, so
//   `keychain-index.json` in app_data_dir lists ONLY key ids (no values) to
//   back `keychain_get_all`/`keychain_clear`. Losing that file makes keyring
//   entries unreachable from this app (the values remain in the OS store;
//   re-saving a key recreates its entry). It holds no secrets to leak, but
//   does reveal which providers/ids the user remembered keys for.
// - Legacy file `openreel-keys.json` (T12 shape: id -> plaintext, mode
//   0o600 on Unix) is read/migration-only: `set` NEVER writes it (T453
//   fail-closed). A pre-existing legacy entry (written by an older build)
//   is migrated into the keyring on read and removed on success; if that
//   migration fails, the pre-existing plaintext is left in place and the
//   read still returns it — pre-existing data being READ, not new storage,
//   retried on the next read. When `set`'s keyring write fails (locked or
//   unsupported store — e.g. a non-Windows build with only the
//   `windows-native` feature — or a platform length/account-name limit),
//   the index insert is rolled back, the failure is logged to stderr (id +
//   error only, never the value) and `set` returns `Err` — matching
//   Electron `safeStorage`, which refused to store anything when OS
//   encryption was unavailable (T98's silent plaintext fallback removed).
// - Migration: on first `get`/`get_all` of an id present only in the legacy
//   file, its plaintext value is moved into the keyring (set + index add)
//   and then removed from the legacy file. This covers only Tauri's own T12
//   plaintext file: Electron `safeStorage` values are base64 ciphertext
//   (raw DPAPI `CryptProtectData` bytes on Windows) with NO reliable
//   prefix/header to detect, and T26 excludes the Electron keychain file
//   from userData migration, so such values should not be present. A
//   manually copied Electron file would migrate its ciphertext verbatim
//   (useless as a key, but not newly exposed; re-saving fixes it).
// - Precedence: an indexed id is keyring-authoritative; a legacy-only id is
//   legacy-authoritative (migrate-on-read). Unindexed ids are never probed
//   in the keyring, so a `delete` whose keyring removal failed while the
//   store was unavailable cannot resurrect the secret on a later `get` (the
//   orphaned OS entry stays unreachable from this app).

static KEYCHAIN_LOCK: Mutex<()> = Mutex::new(());

/// `keyring` service name; the account name is the key id (see above).
const KEYRING_SERVICE: &str = "OpenEditor";

fn keychain_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    // Legacy plaintext file (T12 `openreel-keys.json`); read/migration only.
    Ok(app_data_dir(app)?.join("openreel-keys.json"))
}

fn keychain_index_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(app_data_dir(app)?.join("keychain-index.json"))
}

fn read_keychain(path: &Path) -> BTreeMap<String, String> {
    // Electron `KeyStore.readAll` likewise returns {} for a missing/corrupt file.
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn read_keychain_index(path: &Path) -> BTreeSet<String> {
    // Ids only, never values; missing/corrupt file => empty (keyring entries
    // for those ids become unreachable from `get_all`, see SECURITY above).
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn keyring_entry(id: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, id)
        .map_err(|e| format!("keyring unavailable for {id}: {e:?}"))
}

fn keyring_get(id: &str) -> Option<String> {
    // Any error (no such entry vs store unavailable) collapses to None here;
    // callers fall back to the legacy file, so no key is lost either way.
    keyring_entry(id).ok()?.get_password().ok()
}

fn keyring_set(id: &str, value: &str) -> Result<(), String> {
    keyring_entry(id)?.set_password(value).map_err(|e| format!("keyring set failed for {id}: {e:?}"))
}

fn keyring_delete(id: &str) {
    // Best effort: deleting a nonexistent entry errors in keyring, and an
    // unavailable store errors too — both are ignored (callers remove the id
    // from index/legacy, and `get` never probes unindexed ids, so a failed
    // removal cannot resurrect the secret through this app).
    if let Ok(entry) = keyring_entry(id) {
        let _ = entry.delete_credential();
    }
}

fn legacy_remove_id(path: &Path, id: &str) -> Result<(), String> {
    let mut map = read_keychain(path);
    if map.remove(id).is_some() {
        write_json_atomic(path, &map, true)?;
    }
    Ok(())
}

fn index_insert(path: &Path, id: &str) -> Result<(), String> {
    let mut index = read_keychain_index(path);
    if index.insert(id.to_string()) {
        write_json_atomic(path, &index, false)?;
    }
    Ok(())
}

fn index_remove_id(path: &Path, id: &str) -> Result<(), String> {
    let mut index = read_keychain_index(path);
    if index.remove(id) {
        write_json_atomic(path, &index, false)?;
    }
    Ok(())
}

/// Move one legacy plaintext entry into the keyring, then delete it from the
/// legacy file. Best effort; caller holds `KEYCHAIN_LOCK`. On any keyring
/// error the legacy plaintext is left untouched and the value still returned
/// by the caller (fallback), to be retried on the next read.
fn migrate_legacy_entry_locked(legacy_path: &Path, index_path: &Path, id: &str, value: &str) {
    match keyring_set(id, value) {
        Ok(()) => {
            // Index before legacy removal: a crash in between leaves an
            // indexed id with a legacy shadow, which `get` resolves in
            // favour of the keyring copy and then retries this cleanup.
            if let Err(e) = index_insert(index_path, id) {
                eprintln!("[keychain] migrated {id} but cannot update index: {e}");
                return;
            }
            if let Err(e) = legacy_remove_id(legacy_path, id) {
                eprintln!("[keychain] migrated {id} but legacy cleanup failed: {e}");
            }
        }
        Err(e) => {
            eprintln!("[keychain] migration deferred for {id}: {e} (legacy plaintext retained)");
        }
    }
}

/// Resolve one id (caller holds `KEYCHAIN_LOCK`): keyring first for indexed
/// ids, legacy plaintext (with migrate-on-read) otherwise/as fallback.
fn resolve_keychain_entry_locked(
    legacy_path: &Path,
    index_path: &Path,
    id: &str,
) -> Option<String> {
    if read_keychain_index(index_path).contains(id) {
        if let Some(value) = keyring_get(id) {
            // Drop a stale plaintext shadow if one survived (crash window
            // or manual edit); retried on the next read if the write fails.
            let _ = legacy_remove_id(legacy_path, id);
            return Some(value);
        }
        // Keyring miss/unavailable: fall through to any legacy copy below.
    }
    let legacy_value = read_keychain(legacy_path).get(id).cloned();
    if let Some(value) = &legacy_value {
        migrate_legacy_entry_locked(legacy_path, index_path, id, value);
    }
    legacy_value
}

/// All keychain entries (id -> value). Preload had no equivalent; added for the Tauri shim.
/// Enumerates the union of index ids and legacy-file ids (the keyring itself
/// cannot be enumerated), migrating legacy entries to the keyring as a side
/// effect. Ids with no retrievable value are omitted.
#[tauri::command]
pub fn keychain_get_all(app: tauri::AppHandle) -> Result<BTreeMap<String, String>, String> {
    let _guard = KEYCHAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let legacy_path = keychain_path(&app)?;
    let index_path = keychain_index_path(&app)?;
    let mut ids = read_keychain_index(&index_path);
    ids.extend(read_keychain(&legacy_path).into_keys());
    let mut out = BTreeMap::new();
    for id in ids {
        if let Some(value) = resolve_keychain_entry_locked(&legacy_path, &index_path, &id) {
            out.insert(id, value);
        }
    }
    Ok(out)
}

/// One entry by id, or `null`. Mirrors preload `keychain.get(id): Promise<string | null>`.
/// First read of a pre-upgrade plaintext entry migrates it to the keyring.
#[tauri::command]
pub fn keychain_get(app: tauri::AppHandle, id: String) -> Result<Option<String>, String> {
    let _guard = KEYCHAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let legacy_path = keychain_path(&app)?;
    let index_path = keychain_index_path(&app)?;
    Ok(resolve_keychain_entry_locked(&legacy_path, &index_path, &id))
}

/// Fail-closed `set` core (caller holds `KEYCHAIN_LOCK`); `keyring_set_fn`
/// is injected so the failure path is unit-testable without a real OS
/// keyring. On keyring error the index insert is rolled back and `Err` is
/// returned WITHOUT writing the value to the legacy plaintext file — no
/// new plaintext is ever written by `set` (T453, Electron `safeStorage`
/// parity). Success path: index insert, keyring write, then best-effort
/// removal of any stale plaintext shadow.
fn keychain_set_locked<F>(
    legacy_path: &Path,
    index_path: &Path,
    id: &str,
    value: &str,
    keyring_set_fn: F,
) -> Result<(), String>
where
    F: FnOnce(&str, &str) -> Result<(), String>,
{
    // Index first: a crash before the keyring write leaves the previous
    // keyring+legacy pair consistent (previous value wins); a crash after
    // the keyring write still resolves to the new keyring value on `get`.
    index_insert(index_path, id)?;
    match keyring_set_fn(id, value) {
        Ok(()) => {
            // Any plaintext shadow is now stale; cleanup failure is retried
            // on the next indexed `get`, so do not fail the (stored) set.
            if let Err(e) = legacy_remove_id(legacy_path, id) {
                eprintln!("[keychain] stored {id} in keyring but legacy cleanup failed: {e}");
            }
            Ok(())
        }
        Err(e) => {
            eprintln!("[keychain] set failed for {id}: {e}; refusing plaintext fallback");
            // Roll back the index insert and fail closed: never write the
            // value to the legacy plaintext file, so the UI cannot claim
            // "stored securely" for a plaintext copy (see SECURITY above).
            let _ = index_remove_id(index_path, id);
            Err(format!("cannot store key for {id} in system keychain: {e}"))
        }
    }
}

/// Store `value` under `id`. Mirrors preload `keychain.set(id, value): Promise<void>`.
/// Fail-closed (T453): the OS keyring is the only store `set` writes; on
/// keyring error the index insert is rolled back and `Err` returned without
/// any plaintext write — see SECURITY above.
#[tauri::command]
pub fn keychain_set(app: tauri::AppHandle, id: String, value: String) -> Result<(), String> {
    let _guard = KEYCHAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let legacy_path = keychain_path(&app)?;
    let index_path = keychain_index_path(&app)?;
    keychain_set_locked(&legacy_path, &index_path, &id, &value, keyring_set)
}

/// Remove one entry; a no-op when absent. Mirrors preload `keychain.delete(id)`.
/// Keyring removal is best effort (see `keyring_delete`); index/legacy
/// removal errors are propagated, as before.
#[tauri::command]
pub fn keychain_delete(app: tauri::AppHandle, id: String) -> Result<(), String> {
    let _guard = KEYCHAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let legacy_path = keychain_path(&app)?;
    let index_path = keychain_index_path(&app)?;
    keyring_delete(&id);
    legacy_remove_id(&legacy_path, &id)?;
    index_remove_id(&index_path, &id)?;
    Ok(())
}

/// Remove every entry (clears the keyring entries for all indexed/legacy
/// ids, then empties the index and legacy files atomically; no preload
/// equivalent). Keyring entries whose ids are in neither file cannot be
/// enumerated and are left orphaned in the OS store, unreachable from here.
#[tauri::command]
pub fn keychain_clear(app: tauri::AppHandle) -> Result<(), String> {
    let _guard = KEYCHAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let legacy_path = keychain_path(&app)?;
    let index_path = keychain_index_path(&app)?;
    let mut ids = read_keychain_index(&index_path);
    ids.extend(read_keychain(&legacy_path).into_keys());
    for id in &ids {
        keyring_delete(id);
    }
    write_json_atomic(&legacy_path, &BTreeMap::<String, String>::new(), true)?;
    write_json_atomic(&index_path, &BTreeSet::<String>::new(), false)
}

// ---------------------------------------------------------------------------
// Language — `language.json` in app_data_dir
// ---------------------------------------------------------------------------
//
// Electron stores only `{ preference }` (`writeLanguagePreference`); this port
// also persists `locale` when the caller provides it, and reads both, so a
// file written by either app shape loads. Defaults mirror Electron
// `readLanguageState`: missing/corrupt file or field => preference "system".
// Electron `language.set` additionally rebuilt the native application menu in
// the new locale; the Tauri shell has no native menu yet, so that side effect
// is intentionally absent (the persisted preference is the contract).

fn default_preference() -> String {
    "system".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanguageState {
    #[serde(default = "default_preference")]
    pub preference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
}

impl Default for LanguageState {
    fn default() -> Self {
        Self {
            preference: default_preference(),
            locale: None,
        }
    }
}

#[derive(Serialize)]
pub struct LanguageSetResult {
    pub ok: bool,
}

fn language_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(app_data_dir(app)?.join("language.json"))
}

fn read_language(path: &Path) -> LanguageState {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Current persisted language state; defaults to `{ preference: "system" }`.
#[tauri::command]
pub fn language_get(app: tauri::AppHandle) -> Result<LanguageState, String> {
    Ok(read_language(&language_path(&app)?))
}

/// Persist the language preference (and locale, when given). Unspecified fields
/// keep their previously stored values. Mirrors preload
/// `language.set({ preference, locale }): Promise<{ ok: boolean }>`.
/// Values are not validated against the locale list here — that enum lives in
/// `@openreel/i18n` (TypeScript) and is not duplicated in Rust.
#[tauri::command]
pub fn language_set(
    app: tauri::AppHandle,
    preference: Option<String>,
    locale: Option<String>,
) -> Result<LanguageSetResult, String> {
    let path = language_path(&app)?;
    let mut state = read_language(&path);
    if let Some(p) = preference.filter(|s| !s.trim().is_empty()) {
        state.preference = p;
    }
    if let Some(l) = locale.filter(|s| !s.trim().is_empty()) {
        state.locale = Some(l);
    }
    write_json_atomic(&path, &state, false)?;
    Ok(LanguageSetResult { ok: true })
}

// ---------------------------------------------------------------------------
// Fonts — best-effort family names from font filenames
// ---------------------------------------------------------------------------

/// Family names derived from `.ttf`/`.otf` file stems found in the system fonts
/// folder (Windows: `C:\Windows\Fonts`) and `<app_data>/fonts` when present.
/// Best effort only: real family/style metadata (name table) is not parsed, so
/// e.g. `arialbd.ttf` reports "arialbd". Sorted, de-duplicated case-insensitively.
#[tauri::command]
pub fn fonts_list(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    dirs.push(PathBuf::from(r"C:\Windows\Fonts"));
    if let Ok(dir) = app_data_dir(&app) {
        dirs.push(dir.join("fonts"));
    }

    let mut by_lower: BTreeMap<String, String> = BTreeMap::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue; // Missing/unreadable folder: simply contribute nothing.
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_font = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf"));
            if !is_font {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if !stem.trim().is_empty() {
                    by_lower.entry(stem.to_lowercase()).or_insert_with(|| stem.to_string());
                }
            }
        }
    }
    Ok(by_lower.into_values().collect())
}

// ---------------------------------------------------------------------------
// Samples — practice clips (Electron `main/ipc/samples.ts`)
// ---------------------------------------------------------------------------
//
// Sources, in precedence order: `<app_data>/samples`, then the bundled
// resource dir `samples/` (Tauri `resource_dir()/samples`; Electron packaged
// builds used `process.resourcesPath/samples`). Each root may hold a
// `manifest.json` (`{ version: 1, clips: [...] }`); entries are validated the
// same way as Electron (id shape, kind, non-empty fields, target file existing
// and — after canonicalisation, which resolves symlinks — inside its root).
// No manifest anywhere => empty list.

const MAX_SAMPLE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SampleManifest {
    version: u32,
    #[serde(default)]
    clips: Vec<ManifestClip>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestClip {
    id: String,
    name: String,
    kind: String,
    file: String,
    mime_type: String,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
    duration_sec: f64,
    size_bytes: f64,
    license: String,
}

/// Mirrors Electron `SampleClipInfo` (`shared/onboarding.ts`) field-for-field.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleClipInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub duration_sec: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    pub size_bytes: f64,
    pub mime_type: String,
    pub license: String,
}

/// Mirrors Electron `SampleClipData`. `bytes` serialises as a JSON number
/// array; the frontend shim should wrap it with `Uint8Array.from(bytes)`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleClipData {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

fn sample_roots(app: &tauri::AppHandle) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(dir) = app_data_dir(app) {
        roots.push(dir.join("samples"));
    }
    if let Ok(dir) = app.path().resource_dir() {
        let bundled = dir.join("samples");
        if !roots.contains(&bundled) {
            roots.push(bundled);
        }
    }
    roots
}

fn is_valid_sample_id(id: &str) -> bool {
    // Electron: /^[a-z0-9][a-z0-9-]*$/
    let mut chars = id.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn read_manifest(root: &Path) -> Vec<ManifestClip> {
    let Ok(raw) = std::fs::read_to_string(root.join("manifest.json")) else {
        return Vec::new();
    };
    let Ok(manifest) = serde_json::from_str::<SampleManifest>(&raw) else {
        return Vec::new();
    };
    if manifest.version != 1 {
        return Vec::new();
    }
    let Ok(real_root) = std::fs::canonicalize(root) else {
        return Vec::new();
    };
    manifest
        .clips
        .into_iter()
        .filter(|clip| {
            is_valid_sample_id(&clip.id)
                && !clip.name.trim().is_empty()
                && (clip.kind == "video" || clip.kind == "audio")
                && !clip.mime_type.trim().is_empty()
                && !clip.license.trim().is_empty()
                && clip.duration_sec >= 0.0
                && clip.size_bytes >= 0.0
        })
        .filter(|clip| {
            // Must exist on disk and stay inside the samples root (no `../`, no symlink escapes).
            std::fs::canonicalize(root.join(&clip.file))
                .is_ok_and(|full| full.is_file() && full.starts_with(&real_root))
        })
        .collect()
}

/// List available sample clips. Mirrors preload `samples.list(): Promise<SampleClipInfo[]>`.
#[tauri::command]
pub fn samples_list(app: tauri::AppHandle) -> Result<Vec<SampleClipInfo>, String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for root in sample_roots(&app) {
        for clip in read_manifest(&root) {
            if !seen.insert(clip.id.clone()) {
                continue; // Earlier root wins on duplicate ids.
            }
            out.push(SampleClipInfo {
                id: clip.id,
                name: clip.name,
                kind: clip.kind,
                duration_sec: clip.duration_sec,
                width: clip.width,
                height: clip.height,
                size_bytes: clip.size_bytes,
                mime_type: clip.mime_type,
                license: clip.license,
            });
        }
    }
    Ok(out)
}

/// Read one sample clip's bytes, or `null`. Mirrors preload `samples.get(id)`.
/// Clips over the Electron 64 MiB cap, or no longer on disk, yield `null`.
#[tauri::command]
pub fn samples_get(app: tauri::AppHandle, id: String) -> Result<Option<SampleClipData>, String> {
    for root in sample_roots(&app) {
        let clips = read_manifest(&root);
        let Some(clip) = clips.iter().find(|c| c.id == id) else {
            continue;
        };
        let full = root.join(&clip.file);
        let Ok(meta) = std::fs::metadata(&full) else {
            return Ok(None);
        };
        if !meta.is_file() || meta.len() > MAX_SAMPLE_BYTES {
            return Ok(None);
        }
        let Ok(bytes) = std::fs::read(&full) else {
            return Ok(None);
        };
        let name = Path::new(&clip.file)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| clip.file.clone());
        return Ok(Some(SampleClipData {
            id: clip.id.clone(),
            name,
            mime_type: clip.mime_type.clone(),
            bytes,
        }));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Ollama probe — local `GET http://127.0.0.1:11434/api/tags`
// ---------------------------------------------------------------------------
//
// Electron (`main/ipc/ollama-probe.ts`) fetches `/api/tags` with a 500 ms abort
// timeout and always answers (never throws). This port uses a raw `TcpStream`
// with an 800 ms connect/read/write timeout and parses the JSON body itself;
// every failure answers `reachable: false`. The Electron
// `OPENREEL_OLLAMA_URL` loopback override is intentionally not ported.

const OLLAMA_ADDR: &str = "127.0.0.1:11434";
const OLLAMA_TIMEOUT_MS: u64 = 800;
const MAX_OLLAMA_MODELS: usize = 100;
const MAX_OLLAMA_RESPONSE_BYTES: u64 = 1 << 20;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OllamaModelInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct OllamaProbeResult {
    /// Electron field name (`OllamaProbeResult.reachable` in the preload types).
    pub reachable: bool,
    /// Alias of `reachable`, emitted for callers expecting `{ available, models }`.
    pub available: bool,
    pub models: Vec<OllamaModelInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl OllamaProbeResult {
    fn failure(error: &str) -> Self {
        Self {
            reachable: false,
            available: false,
            models: Vec::new(),
            error: Some(error.to_string()),
        }
    }
}

/// Best-effort de-chunking of an HTTP/1.1 `Transfer-Encoding: chunked` body.
fn dechunk(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    let mut rest = body;
    while let Some(nl) = rest.windows(2).position(|w| w == b"\r\n") {
        let size_str = String::from_utf8_lossy(&rest[..nl]);
        let size_hex = size_str.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        rest = &rest[nl + 2..];
        if size == 0 || rest.len() < size {
            break;
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size..];
        if rest.len() >= 2 && &rest[..2] == b"\r\n" {
            rest = &rest[2..];
        }
    }
    if out.is_empty() {
        body.to_vec()
    } else {
        out
    }
}

fn probe_ollama_blocking() -> OllamaProbeResult {
    let addr: SocketAddr = match OLLAMA_ADDR.parse() {
        Ok(a) => a,
        Err(_) => return OllamaProbeResult::failure("unreachable"),
    };
    let timeout = Duration::from_millis(OLLAMA_TIMEOUT_MS);
    let mut stream = match TcpStream::connect_timeout(&addr, timeout) {
        Ok(s) => s,
        Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
            return OllamaProbeResult::failure("timeout");
        }
        Err(_) => return OllamaProbeResult::failure("unreachable"),
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let request = format!(
        "GET /api/tags HTTP/1.1\r\nHost: {OLLAMA_ADDR}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return OllamaProbeResult::failure("unreachable");
    }
    let mut raw = Vec::new();
    if let Err(e) = stream.take(MAX_OLLAMA_RESPONSE_BYTES).read_to_end(&mut raw) {
        let timed_out = matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock);
        return OllamaProbeResult::failure(if timed_out { "timeout" } else { "unreachable" });
    }

    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = match text.split_once("\r\n\r\n") {
        Some((h, b)) => (h.to_string(), b.to_string()),
        None => match text.split_once("\n\n") {
            Some((h, b)) => (h.to_string(), b.to_string()),
            None => (text.clone(), String::new()),
        },
    };
    let status: u32 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if status != 200 {
        return OllamaProbeResult::failure(&format!("HTTP {status}"));
    }

    let body_bytes = if head.to_lowercase().contains("chunked") {
        dechunk(body.as_bytes())
    } else {
        body.into_bytes()
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&body_bytes) else {
        return OllamaProbeResult::failure("unreachable");
    };
    let mut models = Vec::new();
    if let Some(list) = json.get("models").and_then(|m| m.as_array()) {
        for entry in list {
            let name = entry
                .get("name")
                .and_then(|n| n.as_str())
                .or_else(|| entry.get("model").and_then(|n| n.as_str()))
                .unwrap_or("")
                .trim()
                .to_string();
            if name.is_empty() {
                continue;
            }
            let size_bytes = entry
                .get("size")
                .and_then(|s| s.as_u64())
                .or_else(|| entry.get("size").and_then(|s| s.as_f64()).filter(|f| *f >= 0.0).map(|f| f as u64));
            models.push(OllamaModelInfo { name, size_bytes });
            if models.len() >= MAX_OLLAMA_MODELS {
                break;
            }
        }
    }
    OllamaProbeResult {
        reachable: true,
        available: true,
        models,
        error: None,
    }
}

/// Probe a local Ollama server. Mirrors preload `ollama.probe()`; never errors —
/// an absent/slow/odd server answers `{ reachable: false, models: [] }`.
#[tauri::command]
pub async fn ollama_probe() -> OllamaProbeResult {
    // Blocking socket I/O on the async runtime's blocking pool, not the main thread.
    match tauri::async_runtime::spawn_blocking(probe_ollama_blocking).await {
        Ok(result) => result,
        Err(_) => OllamaProbeResult::failure("unreachable"),
    }
}

// ---------------------------------------------------------------------------
// Microphone permission — real WinRT query on Windows; stub elsewhere
// ---------------------------------------------------------------------------
//
// Electron used `systemPreferences.getMediaAccessStatus("microphone")` /
// `askForMediaAccess`, mapping the OS "unknown" state to "not-determined"
// (preload type: `"not-determined" | "granted" | "denied" | "restricted"`).
// On Windows, Electron's getMediaAccessStatus is implemented with WinRT
// `DeviceAccessInformation.CreateFromDeviceClass(AudioCapture).CurrentStatus`
// (the global microphone-privacy consent for win32 apps), so Tauri queries
// the same API via the `windows` crate (see Cargo.toml). Windows therefore
// returns the real consent state; Rust std alone never could. macOS still
// returns the stub "not-determined" (no AVFoundation binding here); other
// platforms => "granted" (mirrors Electron's non-darwin/non-win32 behaviour).
// - status: Windows => live WinRT mapping below; macOS => "not-determined";
//   other platforms => "granted".
// - request: Windows => re-query and return (Electron's win32 path triggers
//   no OS prompt either — `askForMediaAccess` is macOS-only). macOS/Linux =>
//   informational dialog (via `tauri-plugin-dialog`, already registered in
//   `lib.rs`) explaining where to grant access, then re-report the status
//   above; the dialog grants nothing by itself.
//   `microphone.openSettings` is ported below as `microphone_open_settings`.

/// Windows microphone consent via WinRT `DeviceAccessInformation`, mirroring
/// Electron's `GetMediaAccessStatus("microphone")` mapping
/// (`DeviceAccessStatus` -> preload contract). Like Electron, a failed WinRT
/// activation/query falls back to "granted" so recording is never blocked on
/// a bridge hiccup — `getUserMedia` remains the authority. The `windows`
/// crate's factory cache auto-initializes an MTA when COM is uninitialized,
/// so no apartment setup is needed on the command thread.
#[cfg(windows)]
fn windows_microphone_status_value() -> &'static str {
    use windows::Devices::Enumeration::{DeviceAccessInformation, DeviceAccessStatus, DeviceClass};
    let status = DeviceAccessInformation::CreateFromDeviceClass(DeviceClass::AudioCapture)
        .and_then(|info| info.CurrentStatus());
    match status {
        Ok(status) if status == DeviceAccessStatus::Allowed => "granted",
        Ok(status) if status == DeviceAccessStatus::DeniedByUser => "denied",
        Ok(status) if status == DeviceAccessStatus::DeniedBySystem => "restricted",
        // Unspecified (and any future value) is not in the preload union's
        // "determined" states; Electron main maps it to "not-determined".
        Ok(_) => "not-determined",
        Err(_) => "granted",
    }
}

fn microphone_status_value() -> &'static str {
    #[cfg(windows)]
    {
        windows_microphone_status_value()
    }
    #[cfg(all(not(windows), target_os = "macos"))]
    {
        "not-determined"
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        "granted"
    }
}

/// OS microphone permission state. Mirrors preload `microphone.status()`.
#[tauri::command]
pub fn microphone_permission_status() -> &'static str {
    microphone_status_value()
}

/// Request microphone access. Windows: no OS prompt exists to trigger
/// (Electron's `askForMediaAccess` is macOS-only too), so this simply
/// re-queries the WinRT consent status. Other platforms: STUB — no OS prompt
/// (std has no API); an informational dialog points at the system privacy
/// settings, and the current status is returned. Mirrors preload
/// `microphone.request()`.
#[tauri::command]
pub async fn microphone_permission_request(app: tauri::AppHandle) -> &'static str {
    if cfg!(windows) {
        return microphone_status_value();
    }
    let message = if cfg!(windows) {
        "OpenEditor needs microphone access for voice-over recording. \
         Please allow it in Windows Settings > Privacy & security > Microphone, \
         then try recording again."
    } else if cfg!(target_os = "macos") {
        "OpenEditor needs microphone access for voice-over recording. \
         Please allow it in System Settings > Privacy & Security > Microphone, \
         then try recording again."
    } else {
        "OpenEditor needs microphone access for voice-over recording. \
         Please allow it in your system privacy settings, then try recording again."
    };
    let handle = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};
        // blocking_show must not run on the main thread (plugin docs); we are on
        // the blocking pool. The button result does not change the status.
        let _ = handle
            .dialog()
            .message(message)
            .title("Microphone permission")
            .kind(MessageDialogKind::Info)
            .buttons(MessageDialogButtons::Ok)
            .blocking_show();
    })
    .await;
    microphone_status_value()
}

/// Open the OS microphone privacy-settings pane so the user can grant
/// access. Mirrors preload `microphone.openSettings()` (Electron
/// `microphoneSettingsUrl` + `shell.openExternal` in
/// `apps/desktop/src/main/ipc/microphone.ts`):
/// - Windows: `explorer ms-settings:privacy-microphone` (spawned, never
///   waited on: `explorer` detaches and its exit code is unreliable).
/// - macOS: `open -a "System Settings"` with the Privacy_Microphone pane
///   URL (`x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone`).
/// - Linux/other Unix: best effort `xdg-open` of the system-settings
///   entry, ignoring any failure (Electron had no Linux settings URL and
///   returned `false` there); still `Ok(())`.
#[tauri::command]
pub fn microphone_open_settings() -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer")
            .arg("ms-settings:privacy-microphone")
            .spawn()
            .map_err(|e| format!("cannot open microphone settings: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-a")
            .arg("System Settings")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            .spawn()
            .map_err(|e| format!("cannot open microphone settings: {e}"))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Best effort only: no standard Linux microphone-privacy URI
        // exists, so ask xdg-open to open the settings entry and ignore
        // the outcome rather than failing the call.
        let _ = std::process::Command::new("xdg-open")
            .arg("org.gnome.Settings.desktop")
            .spawn();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_keychain_paths(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "openreel-keychain-set-{}-{tag}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("create temp keychain dir");
        (
            dir.join("openreel-keys.json"),
            dir.join("keychain-index.json"),
            dir,
        )
    }

    #[test]
    fn set_fails_closed_on_keyring_error_without_writing_plaintext() {
        let (legacy_path, index_path, dir) = temp_keychain_paths("fail-closed");
        // A pre-existing unrelated legacy entry must be preserved untouched.
        let mut seed = BTreeMap::new();
        seed.insert("other".to_string(), "other-old-value".to_string());
        write_json_atomic(&legacy_path, &seed, true).expect("seed legacy file");

        let result =
            keychain_set_locked(&legacy_path, &index_path, "openai", "sk-supersecret", |_, _| {
                Err("keyring unavailable: simulated outage".to_string())
            });

        let err = result.expect_err("keyring failure must fail closed, not fall back to plaintext");
        assert!(err.contains("openai"), "error should name the id: {err}");
        assert!(err.contains("system keychain"), "error should be user-facing: {err}");
        // Index insert rolled back.
        assert!(!read_keychain_index(&index_path).contains("openai"));
        // No new plaintext: the secret is nowhere in the legacy file, the
        // failed id was not added, and the pre-existing entry is intact.
        let raw = std::fs::read_to_string(&legacy_path).unwrap_or_default();
        assert!(
            !raw.contains("sk-supersecret"),
            "legacy file must not contain the failed secret: {raw}"
        );
        let legacy = read_keychain(&legacy_path);
        assert!(!legacy.contains_key("openai"));
        assert_eq!(legacy.get("other").map(String::as_str), Some("other-old-value"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_success_indexes_and_removes_stale_plaintext_shadow() {
        let (legacy_path, index_path, dir) = temp_keychain_paths("success");
        let mut seed = BTreeMap::new();
        seed.insert("openai".to_string(), "stale-plaintext-shadow".to_string());
        write_json_atomic(&legacy_path, &seed, true).expect("seed legacy shadow");

        let result = keychain_set_locked(
            &legacy_path,
            &index_path,
            "openai",
            "sk-new-secret",
            |id, value| {
                assert_eq!(id, "openai");
                assert_eq!(value, "sk-new-secret");
                Ok(())
            },
        );

        result.expect("injected keyring success must store");
        assert!(read_keychain_index(&index_path).contains("openai"));
        assert!(!read_keychain(&legacy_path).contains_key("openai"));
        let raw = std::fs::read_to_string(&legacy_path).unwrap_or_default();
        assert!(!raw.contains("stale-plaintext-shadow"));
        assert!(!raw.contains("sk-new-secret"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
