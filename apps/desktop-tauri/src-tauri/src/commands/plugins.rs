//! Installed effect-plugin folder commands — Tauri port of the Electron
//! `apps/desktop/src/main/ipc/plugins.ts` (`PluginFolderStore`, handlers in
//! `apps/desktop/src/main/index.ts`) behind the preload surface
//! `openreel.plugins.*` (`apps/desktop/src/preload/index.ts`,
//! `apps/web/src/types/global.d.ts`, shimmed for Tauri in
//! `apps/web/src/desktop/tauri-bridge.ts`).
//!
//! These are the WGSL/CPU **effect** plugins (`Effects > Manage plugins`,
//! `.orplugin` packages). They are unrelated to the hosted native audio
//! plugins (VST3/AU) in `plughost.rs` / `apps/desktop/src/main/plughost/` —
//! nothing here loads or scans a native plugin binary, and no plugin code is
//! ever executed in this process (execution happens in the renderer's
//! sandboxed Worker / WebGPU host in `@openreel/core`).
//!
//! # Commands (register ALL of these)
//!
//! In `src/commands/mod.rs` add `pub mod plugins;`, then add every name in
//! [`PLUGINS_COMMANDS`] to the single `tauri::generate_handler![...]` in
//! `src/lib.rs` as `commands::plugins::<name>`:
//!
//! ```text
//! commands::plugins::plugins_list,
//! commands::plugins::plugins_put,
//! commands::plugins::plugins_remove,
//! commands::plugins::plugins_reveal_folder,
//! commands::plugins::plugins_open_folder,
//! commands::plugins::plugins_list_info,
//! commands::plugins::plugins_set_enabled,
//! ```
//!
//! Preload / bridge mapping (return shapes identical unless noted):
//!
//! - `plugins.list()` ->
//!   `plugins_list` -> `Vec<BTreeMap<String, String>>`
//!   One record of file name -> text per installed plugin folder — exactly
//!   the Electron `PluginFolderStore.list()` shape. The renderer re-parses
//!   each record with `parsePluginPackage` (`DesktopPluginStore.list` in
//!   `apps/web/src/services/plugin-service.ts`), so this command must NOT
//!   return `{id,name,version}` summaries: that would break hydration.
//! - `plugins.put(id, files)` ->
//!   `plugins_put { id, files }` -> `()` (install / upgrade, see below)
//! - `plugins.remove(id)` -> `plugins_remove { id }` -> `()`
//! - `plugins.revealFolder()` ->
//!   `plugins_reveal_folder` -> `()` (mkdir the root, then open it)
//! - `plugins.list_info()` equivalents (NO preload/bridge caller today):
//!   `plugins_list_info` -> `Vec<PluginInfo { id, name, version, category,
//!   description, author?, timeoutMs?, timeDriven, parameterCount, enabled,
//!   path }>` — the task's "scan the manifest
//!   (id,name,version,enabled)" shape, provided additively so a future
//!   manage-dialog toggle can show disabled plugins too (see Gaps).
//!   Suggested shim addition:
//!   `setEnabled: (id, enabled) => inv("plugins_set_enabled", { id, enabled })`.
//! - `plugins_set_enabled(id, enabled)` ->
//!   `plugins_set_enabled { id, enabled }` -> `()` — also no preload caller
//!   today; see "Enable state" below.
//! - `plugins_open_folder` -> `()` — alias of `plugins_reveal_folder`
//!   (Electron `shell.openPath(root)` opens the folder itself; it does not
//!   select it in its parent the way `fs.revealInFolder` does).
//!
//! # On-disk layout (Electron `<userData>` == Tauri `app_data_dir()`)
//!
//! - Plugins root: `<app_data_dir>/plugins/` with one folder per plugin id,
//!   `<plugins>/<id>/`, holding `plugin.json` (the manifest — see the
//!   filename correction below), the WGSL shader and the optional CPU file,
//!   all flat. Listing walks depth 2 only (root -> plugin folder -> its
//!   files), by hand with `read_dir`; subfolders inside a plugin folder are
//!   ignored, as in Electron.
//! - Enable state: `<app_data_dir>/plugins-state.json`, a flat JSON object
//!   `{"<plugin-id>": true|false}`. It sits next to (not inside) `plugins/`
//!   so it is never mistaken for a plugin folder. Missing/corrupt/non-bool
//!   entries mean "enabled" (the Electron default: there is no disable
//!   concept upstream). A disabled plugin is excluded from `plugins_list`
//!   (so the renderer registry does not hydrate it and its effects bypass),
//!   but still appears in `plugins_list_info` with `enabled: false`.
//!   `plugins_put` does not change the entry; `plugins_remove` drops it
//!   best-effort. Writes are tmp-file + rename (atomic, see
//!   `write_state_atomic`), serialised by a process-local lock.
//!
//! # Corrections to the task shorthand (verified against this repo)
//!
//! - The manifest file is **`plugin.json`**, not `manifest.json`
//!   (`PLUGIN_MANIFEST_FILE` in `packages/core/src/plugins/package.ts`;
//!   `manifest.json` is the samples-pack file). Only `plugin.json` is
//!   recognised — a `manifest.json`-only folder would be skipped by the
//!   core parser and the renderer, so it is skipped here too.
//! - There is **no install-from-folder / open-dialog command** in the
//!   preload, the bridge or `global.d.ts`, so none is invented here. The
//!   install entry point is `plugins_put`: the renderer itself reads a
//!   `.orplugin` zip or a picked/dragged folder of loose files in JS
//!   (`readPluginFiles` / `collectLooseFiles` in `plugin-service.ts`,
//!   `parsePluginArchive` / `parsePluginPackage` in core) and hands the
//!   resulting flat `files` map to `put`. A native folder picker that
//!   reads a folder in Rust and calls the same `put` logic would be new
//!   surface with no caller — integrator's call, not faked here.
//! - There is **no enable/disable state upstream** (`plugins-state.json`
//!   does not exist in Electron). `plugins_set_enabled` / the `enabled`
//!   field are the additive extension described above; with no caller
//!   invoking them, behaviour is byte-for-byte the Electron behaviour
//!   (every valid folder listed).
//!
//! # Validation (mirrors `parsePluginPackage` in main, not just the renderer)
//!
//! Electron's main process re-validates every package with the same core
//! parser before writing it and before listing it: manifest shape
//! (`validatePluginManifest`), WGSL lint (`lintPluginShader`) and CPU lint
//! (`lintCpuSource`) are all ported below with `serde_json::Value` and
//! manual scanners (no new crates, no `regex`). Files are dropped from a
//! listing — never executed — when their folder fails validation or its
//! manifest id differs from the folder name (a hand-edited/corrupt folder
//! is skipped, exactly as upstream). `put` prefers staging + rename over
//! the old folder (remove-then-rename, as upstream; on Windows a directory
//! rename over an existing non-empty folder is refused, so this is
//! replace-mostly-atomically, not a transactional swap).
//!
//! # Gaps vs Electron (deliberately not faked)
//!
//! - The TS regex/token lints are reimplemented as byte scanners. They
//!   agree on the cases the TS tests cover, but exotic inputs (unicode
//!   identifiers, `//` inside WGSL string literals, unterminated block
//!   comments) can diverge in either direction. The renderer still
//!   re-parses with the real TS parser on hydration and drops anything
//!   invalid, so a divergence here can at worst store a plugin the
//!   renderer ignores (or refuse one it would accept) — never execute one.
//! - Size caps compare byte length / char count where TS compares UTF-16
//!   `string.length` (shader 128 KiB, CPU 256 KiB, name 64). Astral-plane
//!   characters shift the boundary by a factor of two; the caps are
//!   sanity limits, not wire formats.
//! - The remaining T135 divergences X2/X3/Z1-Z3 are deliberately left as-is
//!   under the scanner/size-cap limitations above (byte scanners and ASCII
//!   whitespace handling vs. TS regex/`\s`/UTF-16 semantics, outside the
//!   explicitly approximated checks); the renderer re-parse remains the
//!   backstop described above.
//! - `plugins_list_info` / `plugins_set_enabled` have no frontend caller
//!   yet (see above): wiring a toggle into `ManagePluginsDialog` +
//!   `tauri-bridge.ts` is frontend work. Until then `enabled` always
//!   reads `true` for installed plugins.
//! - Opening the folder uses `Command::new("explorer")` on Windows
//!   (spawned, never waited on — `explorer` exits 1 even on success),
//!   `open` on macOS and `xdg-open` elsewhere. `explorer` relies on
//!   `PATH` containing `%SystemRoot%\System32`; a spawn failure is
//!   returned as an error instead of Electron `shell.openPath`'s
//!   silent best-effort. Win32 `SHOpenFolderAndSelectItems` would be the
//!   exact equivalent but needs a Win32 crate this task forbids.
//! - Folder symlinks are followed when scanning (Electron `fs.stat`
//!   follows them too). Replacement/removal unlinks a symlink itself
//!   rather than its target. The plugins root is a per-user folder the
//!   user already controls; package *contents* are the untrusted part
//!   and are treated as such above.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;
use tauri::Manager as _;

/// Every command defined in this file, for the integrator's
/// `generate_handler!` list. Nothing is registered from here.
#[allow(dead_code)]
pub const PLUGINS_COMMANDS: &[&str] = &[
    "plugins_list",
    "plugins_put",
    "plugins_remove",
    "plugins_reveal_folder",
    "plugins_open_folder",
    "plugins_list_info",
    "plugins_set_enabled",
];

/// `PLUGIN_MANIFEST_FILE` in core's `package.ts`.
const PLUGIN_MANIFEST_FILE: &str = "plugin.json";
/// Electron lists files of at most 1 MiB (`stat.size <= 1024 * 1024`).
const MAX_LIST_FILE_BYTES: u64 = 1024 * 1024;
/// `MAX_SHADER_BYTES` / `MAX_CPU_SOURCE_BYTES` in core.
const MAX_SHADER_BYTES: usize = 128 * 1024;
const MAX_CPU_SOURCE_BYTES: usize = 256 * 1024;

const ID_PATTERN: &str = "^[a-z0-9][a-z0-9_-]{0,47}$";
const PARAM_KEY_PATTERN: &str = "^[a-zA-Z][a-zA-Z0-9]{0,31}$";

const PLUGIN_CATEGORIES: &[&str] = &[
    "Stylize",
    "Creative",
    "Blur",
    "Color",
    "Keying",
    "Distort",
    "Generate",
];
const PLUGIN_PARAM_TYPES: &[&str] = &[
    "float", "int", "bool", "choice", "color", "point", "angle",
];
/// `WGSL_KEYWORDS` in core's `manifest.ts` (parameters may not shadow these).
const WGSL_KEYWORDS: &[&str] = &[
    "alias", "break", "case", "const", "continue", "continuing", "default", "diagnostic", "discard",
    "else", "enable", "false", "fn", "for", "if", "let", "loop", "override", "requires", "return",
    "struct", "switch", "true", "var", "while", "array", "bool", "f32", "i32", "u32", "f16",
    "vec2", "vec3", "vec4", "mat2x2", "mat3x3", "mat4x4", "atomic", "ptr", "sampler", "texture_2d",
];

// ---------------------------------------------------------------------------
// Paths and enable state
// ---------------------------------------------------------------------------

fn app_data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map_err(|e| format!("app data dir unavailable: {e}"))
}

/// Electron `getPath("userData")/plugins` (`getPluginFolderStore`).
fn plugins_root(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(app_data_dir(app)?.join("plugins"))
}

/// `<app_data_dir>/plugins-state.json` — additive (no Electron equivalent).
fn state_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(app_data_dir(app)?.join("plugins-state.json"))
}

static STATE_LOCK: Mutex<()> = Mutex::new(());

/// Tolerant read: missing/corrupt file, non-object JSON and non-bool or
/// invalid-id entries all just mean "enabled".
fn read_enabled_state(path: &Path) -> BTreeMap<String, bool> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) else {
        return BTreeMap::new();
    };
    let mut out: BTreeMap<String, bool> = BTreeMap::new();
    for (id, value) in obj {
        if is_valid_plugin_id(&id) {
            if let Some(enabled) = value.as_bool() {
                out.insert(id, enabled);
            }
        }
    }
    out
}

/// Atomically replace `path` with `contents`: write a sibling temp file,
/// then rename over. Same shape as `services.rs::write_file_atomic`
/// (Windows rename-over-existing fallback: remove, then rename).
fn write_state_atomic(path: &Path, contents: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = TMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), n));
    std::fs::write(&tmp, contents).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("cannot replace {}: {e}", path.display())
        })?;
    }
    Ok(())
}

fn write_enabled_state(path: &Path, state: &BTreeMap<String, bool>) -> Result<(), String> {
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| format!("cannot serialize {}: {e}", path.display()))?;
    write_state_atomic(path, &json)
}

/// Drop one id's enable entry, best-effort (used by `plugins_remove`).
fn clear_enabled_entry(path: &Path, id: &str) {
    let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = read_enabled_state(path);
    if state.remove(id).is_some() {
        let _ = write_enabled_state(path, &state);
    }
}

// ---------------------------------------------------------------------------
// Small shape checks (Electron/TS regexes, without a regex crate)
// ---------------------------------------------------------------------------

/// `/^[a-z0-9][a-z0-9_-]{0,47}$/` — also Electron `folder(id)`'s guard.
fn is_valid_plugin_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 48 {
        return false;
    }
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    first_ok
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// `/^[a-zA-Z][a-zA-Z0-9]{0,31}$/`
fn is_valid_param_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    bytes[0].is_ascii_alphabetic() && bytes[1..].iter().all(|b| b.is_ascii_alphanumeric())
}

/// Core `isReservedOrParam`: `/^or[A-Z]/` on an otherwise valid key.
fn is_reserved_or_param(key: &str) -> bool {
    let bytes = key.as_bytes();
    bytes.len() >= 3 && bytes[0] == b'o' && bytes[1] == b'r' && bytes[2].is_ascii_uppercase()
}

/// `/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/`
fn is_valid_version(version: &str) -> bool {
    let (core, suffix) = match version.find(['-', '+']) {
        Some(idx) => (&version[..idx], Some(&version[idx + 1..])),
        None => (version, None),
    };
    if let Some(suffix) = suffix {
        if suffix.is_empty()
            || !suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return false;
        }
    }
    let mut parts = core.split('.');
    // Exactly three numeric parts (split always yields >= 1).
    let (Some(a), Some(b), Some(c), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    [a, b, c]
        .iter()
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Core `FILE_RE`: `/^[A-Za-z0-9_][A-Za-z0-9_.-]{0,95}$/` (callers also
/// reject `..`, matching `validatePluginManifest`).
fn is_plain_file_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 96 {
        return false;
    }
    let first_ok = bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_';
    first_ok
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'.' || *b == b'-')
}

/// `/^#[0-9a-fA-F]{6}$/`
fn is_hex_color(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(|b| b.is_ascii_hexdigit())
}

fn finite_number(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// Electron `PluginFolderStore.folder(id)`: validate the id (this is what
/// keeps `../evil` inside the plugins root), then join.
fn folder_for(root: &Path, id: &str) -> Result<PathBuf, String> {
    if !is_valid_plugin_id(id) {
        return Err(format!("invalid plugin id: {id}"));
    }
    Ok(root.join(id))
}

// ---------------------------------------------------------------------------
// Manifest + package validation (port of core `manifest.ts` / `package.ts`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ManifestInfo {
    id: String,
    name: String,
    version: String,
    category: String,
    description: String,
    /// TS-normalized optional `author` (present only when a string in
    /// `plugin.json`); surfaced by `plugins_list_info`.
    author: Option<String>,
    /// TS-normalized `cpu.timeoutMs` as integer ms clamped to
    /// 50..=10_000; `None` when absent (or no `cpu` block at all).
    timeout_ms: Option<u64>,
    /// TS-normalized `timeDriven` (`raw.timeDriven === true`).
    time_driven: bool,
    /// `parameters.len()` of the validated manifest.
    parameter_count: usize,
    shader_file: Option<String>,
    cpu_file: Option<String>,
}

/// Port of `validateParam`: collects errors like the TS (the returned error
/// list is what `put` joins into `invalid plugin package: ...`), but only
/// needs the key back for duplicate detection.
fn validate_param(raw: &Value, index: usize, errors: &mut Vec<String>) -> Option<String> {
    let at = format!("parameters[{index}]");
    let before = errors.len();
    let obj = match raw.as_object() {
        Some(obj) => obj,
        None => {
            errors.push(format!("{at} must be an object"));
            return None;
        }
    };

    let key = obj
        .get("key")
        .and_then(Value::as_str)
        .filter(|k| is_valid_param_key(k));
    match key {
        Some(k) => {
            if WGSL_KEYWORDS.contains(&k) || is_reserved_or_param(k) {
                errors.push(format!("{at}.key \"{k}\" is reserved"));
            }
        }
        None => errors.push(format!(
            "{at}.key must match {PARAM_KEY_PATTERN} (letters and digits, starting with a letter)"
        )),
    }

    let param_type = obj
        .get("type")
        .and_then(Value::as_str)
        .filter(|t| PLUGIN_PARAM_TYPES.contains(t));
    let Some(param_type) = param_type else {
        errors.push(format!("{at}.type must be one of {}", PLUGIN_PARAM_TYPES.join(", ")));
        return None;
    };

    let mut def_ok = true;
    match param_type {
        "float" | "int" | "angle" => {
            let min_present = obj.get("min");
            let min_value = finite_number(min_present);
            if min_present.is_some() && min_value.is_none() {
                errors.push(format!("{at}.min must be a number"));
            }
            let min = min_value.unwrap_or(if param_type == "angle" { -360.0 } else { 0.0 });
            let max_present = obj.get("max");
            let max_value = finite_number(max_present);
            if max_present.is_some() && max_value.is_none() {
                errors.push(format!("{at}.max must be a number"));
            }
            let max = max_value.unwrap_or(if param_type == "angle" { 360.0 } else { 1.0 });
            if min >= max {
                errors.push(format!("{at}: min must be lower than max"));
            }
            if obj.contains_key("step")
                && !matches!(finite_number(obj.get("step")), Some(step) if step > 0.0)
            {
                errors.push(format!("{at}.step must be a positive number"));
            }
            match finite_number(obj.get("default")) {
                None => {
                    errors.push(format!("{at}.default must be a number"));
                    def_ok = false;
                }
                Some(d) => {
                    if d < min || d > max {
                        errors.push(format!("{at}.default {d} is outside [{min}, {max}]"));
                        def_ok = false;
                    }
                    if param_type == "int" && d.fract() != 0.0 {
                        errors.push(format!("{at}.default must be an integer"));
                        def_ok = false;
                    }
                }
            }
        }
        "bool" => {
            if !matches!(obj.get("default"), Some(Value::Bool(_))) {
                errors.push(format!("{at}.default must be a boolean"));
                def_ok = false;
            }
        }
        "choice" => {
            let mut seen: BTreeSet<&str> = BTreeSet::new();
            match obj.get("choices").and_then(Value::as_array) {
                Some(choices) if (1..=64).contains(&choices.len()) => {
                    for choice in choices {
                        let value = choice
                            .as_object()
                            .and_then(|o| o.get("value"))
                            .and_then(Value::as_str)
                            .filter(|v| !v.is_empty());
                        match value {
                            Some(v) => {
                                if !seen.insert(v) {
                                    errors.push(format!("{at}.choices has duplicate value \"{v}\""));
                                }
                            }
                            None => errors.push(format!(
                                "{at}.choices entries need a string \"value\""
                            )),
                        }
                    }
                    // TS checks `default` only in the else branch of the
                    // valid-array/length test: with missing/non-array/out-of-
                    // range `choices` it reports just the choices error, not
                    // an additional default error against an empty set.
                    let default_ok = obj
                        .get("default")
                        .and_then(Value::as_str)
                        .is_some_and(|d| seen.contains(d));
                    if !default_ok {
                        errors.push(format!("{at}.default must be one of the choice values"));
                        def_ok = false;
                    }
                }
                _ => errors.push(format!("{at}.choices must list 1 to 64 options")),
            }
        }
        "color" => {
            let ok = obj
                .get("default")
                .and_then(Value::as_str)
                .is_some_and(is_hex_color);
            if !ok {
                errors.push(format!("{at}.default must be a #rrggbb colour"));
                def_ok = false;
            }
        }
        "point" => {
            let ok = obj.get("default").is_some_and(|d| {
                d.as_object().is_some_and(|o| {
                    finite_number(o.get("x")).is_some() && finite_number(o.get("y")).is_some()
                })
            });
            if !ok {
                errors.push(format!("{at}.default must be {{x, y}} numbers"));
                def_ok = false;
            }
        }
        _ => unreachable!("param_type filtered to PLUGIN_PARAM_TYPES"),
    }

    let can_keyframe = param_type != "bool" && param_type != "choice";
    if obj.get("keyframable") == Some(&Value::Bool(true)) && !can_keyframe {
        errors.push(format!("{at}: {param_type} parameters cannot be keyframed"));
    }
    if let Some(keyframable) = obj.get("keyframable") {
        if !matches!(keyframable, Value::Bool(_)) {
            errors.push(format!("{at}.keyframable must be a boolean"));
        }
    }

    if errors.len() > before || !def_ok {
        None
    } else {
        key.map(str::to_string)
    }
}

/// Port of `validatePluginManifest`: never panics, collects all errors.
fn validate_manifest(raw: &Value) -> Result<ManifestInfo, Vec<String>> {
    let mut errors: Vec<String> = Vec::new();
    let Some(obj) = raw.as_object() else {
        return Err(vec!["plugin.json must contain a JSON object".to_string()]);
    };

    if finite_number(obj.get("apiVersion")) != Some(1.0) {
        let got = match obj.get("apiVersion") {
            Some(v) => v.to_string(),
            None => "undefined".to_string(),
        };
        errors.push(format!("apiVersion must be 1 (got {got})"));
    }

    let id = obj.get("id").and_then(Value::as_str).filter(|v| is_valid_plugin_id(v));
    if id.is_none() {
        errors.push(format!("id must match {ID_PATTERN} (lowercase letters, digits, - and _)"));
    }

    let name = obj.get("name").and_then(Value::as_str);
    if name.map_or(true, |n| n.trim().is_empty() || n.chars().count() > 64) {
        errors.push("name must be a non-empty string of at most 64 characters".to_string());
    }

    let version = obj
        .get("version")
        .and_then(Value::as_str)
        .filter(|v| is_valid_version(v));
    if version.is_none() {
        errors.push("version must be a semantic version such as 1.0.0".to_string());
    }

    let category = obj
        .get("category")
        .and_then(Value::as_str)
        .filter(|c| PLUGIN_CATEGORIES.contains(c));
    if category.is_none() {
        errors.push(format!("category must be one of {}", PLUGIN_CATEGORIES.join(", ")));
    }

    if let Some(description) = obj.get("description") {
        if !description.is_string() {
            errors.push("description must be a string".to_string());
        }
    }
    if let Some(author) = obj.get("author") {
        if !author.is_string() {
            errors.push("author must be a string".to_string());
        }
    }

    match obj.get("parameters").and_then(Value::as_array) {
        None => errors.push("parameters must be an array (use [] for none)".to_string()),
        Some(parameters) => {
            if parameters.len() > 32 {
                errors.push("at most 32 parameters are supported".to_string());
            } else {
                let mut keys: BTreeSet<String> = BTreeSet::new();
                for (i, param) in parameters.iter().enumerate() {
                    if let Some(key) = validate_param(param, i, &mut errors) {
                        if !keys.insert(key.clone()) {
                            errors.push(format!("parameters[{i}].key \"{key}\" is duplicated"));
                        }
                    }
                }
            }
        }
    }

    let mut shader_file: Option<String> = None;
    if let Some(shader) = obj.get("shader") {
        let file = shader
            .as_object()
            .and_then(|o| o.get("file"))
            .and_then(Value::as_str)
            .filter(|f| is_plain_file_name(f) && !f.contains(".."));
        match file {
            Some(f) => shader_file = Some(f.to_string()),
            None => errors.push(
                "shader.file must be a plain file name (no folders) such as shader.wgsl".to_string(),
            ),
        }
    }

    let mut cpu_file: Option<String> = None;
    let mut cpu_timeout_ms: Option<u64> = None;
    if let Some(cpu) = obj.get("cpu") {
        let file = cpu
            .as_object()
            .and_then(|o| o.get("file"))
            .and_then(Value::as_str)
            .filter(|f| is_plain_file_name(f) && !f.contains(".."));
        match file {
            Some(f) => {
                let timeout_raw = cpu.as_object().and_then(|o| o.get("timeoutMs"));
                let timeout_value = finite_number(timeout_raw);
                let timeout_ok = timeout_raw.is_none()
                    || matches!(timeout_value, Some(ms) if (50.0..=10_000.0).contains(&ms));
                if timeout_ok {
                    cpu_file = Some(f.to_string());
                    // Validation above already rejects out-of-range values
                    // (as in TS `validatePluginManifest`); clamping here is
                    // defensive normalization before the integer cast.
                    cpu_timeout_ms = timeout_value.map(|ms| ms.clamp(50.0, 10_000.0) as u64);
                } else {
                    errors.push("cpu.timeoutMs must be between 50 and 10000".to_string());
                }
            }
            None => errors.push(
                "cpu.file must be a plain file name (no folders) such as cpu.js".to_string(),
            ),
        }
    }

    if shader_file.is_none() && cpu_file.is_none() {
        errors.push(
            "a plugin needs a shader (WGSL) and/or a cpu (JavaScript) implementation".to_string(),
        );
    }

    if let Some(time_driven) = obj.get("timeDriven") {
        if !matches!(time_driven, Value::Bool(_)) {
            errors.push("timeDriven must be a boolean".to_string());
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }
    // No errors => every field above validated; defaults only for the type checker.
    Ok(ManifestInfo {
        id: id.unwrap_or_default().to_string(),
        name: name.unwrap_or_default().trim().to_string(),
        version: version.unwrap_or_default().to_string(),
        category: category.unwrap_or_default().to_string(),
        description: obj
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        // TS normalization: `author` kept only when a string, otherwise
        // omitted (`None` here); validation above has already errored on
        // a present non-string author.
        author: obj.get("author").and_then(Value::as_str).map(str::to_string),
        timeout_ms: cpu_timeout_ms,
        // TS: `timeDriven: raw.timeDriven === true` (absent => false).
        time_driven: obj.get("timeDriven").and_then(Value::as_bool).unwrap_or(false),
        parameter_count: obj
            .get("parameters")
            .and_then(Value::as_array)
            .map_or(0, |parameters| parameters.len()),
        shader_file,
        cpu_file,
    })
}

/// Port of `normalise` in `package.ts`: `/` separators, one leading `./`
/// stripped, `__MACOSX/` + `.DS_Store` dropped, one shared root folder
/// stripped when `plugin.json` lives under it.
fn normalise_package(files: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for (name, data) in files {
        let mut clean = name.replace('\\', "/");
        if let Some(stripped) = clean.strip_prefix("./") {
            clean = stripped.to_string();
        }
        if clean.starts_with("__MACOSX/") || clean.ends_with(".DS_Store") {
            continue;
        }
        out.insert(clean, data.clone());
    }
    if !out.contains_key(PLUGIN_MANIFEST_FILE) {
        let roots: BTreeSet<&str> = out.keys().map(|k| k.split('/').next().unwrap_or_default()).collect();
        if roots.len() == 1 {
            if let Some(root) = roots.iter().next() {
                let nested = format!("{root}/{PLUGIN_MANIFEST_FILE}");
                if out.contains_key(&nested) {
                    let prefix_len = root.len() + 1;
                    return out
                        .into_iter()
                        .map(|(k, v)| (k[prefix_len.min(k.len())..].to_string(), v))
                        .collect();
                }
            }
        }
    }
    out
}

/// Port of `parsePluginPackage`: manifest + referenced shader/cpu lints.
fn parse_plugin_package(files: &BTreeMap<String, String>) -> Result<ManifestInfo, Vec<String>> {
    let map = normalise_package(files);
    let Some(manifest_raw) = map.get(PLUGIN_MANIFEST_FILE) else {
        return Err(vec![format!("package has no {PLUGIN_MANIFEST_FILE}")]);
    };
    let json: Value = match serde_json::from_str(manifest_raw) {
        Ok(json) => json,
        Err(e) => {
            return Err(vec![format!(
                "{PLUGIN_MANIFEST_FILE} is not valid JSON: {e}"
            )])
        }
    };
    let manifest = validate_manifest(&json)?;

    let mut errors: Vec<String> = Vec::new();
    if let Some(file) = &manifest.shader_file {
        match map.get(file) {
            None => errors.push(format!("shader file \"{file}\" is missing from the package")),
            Some(wgsl) => {
                for problem in lint_plugin_shader(wgsl) {
                    errors.push(format!("{file}: {problem}"));
                }
            }
        }
    }
    if let Some(file) = &manifest.cpu_file {
        match map.get(file) {
            None => errors.push(format!("cpu file \"{file}\" is missing from the package")),
            Some(cpu) => {
                for problem in lint_cpu_source(cpu) {
                    errors.push(format!("{file}: {problem}"));
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(manifest)
    } else {
        Err(errors)
    }
}

// ---------------------------------------------------------------------------
// Text lints (byte-scanner ports of core `shader-source.ts` / `cpu-source.ts`)
// ---------------------------------------------------------------------------

/// JS `\w` / `\b` word byte: `[A-Za-z0-9_]` only. `$` is a JS identifier
/// character but is *not* in `\w`, so it must not suppress a word boundary
/// (TS `\b` checks in `\bfn\b`, `\bimport\b`, ...).
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn word_before(text: &str, idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    match text.as_bytes().get(idx - 1) {
        Some(b) => !is_word_byte(*b),
        None => true,
    }
}

fn word_after(text: &str, end: usize) -> bool {
    match text.as_bytes().get(end) {
        None => true,
        Some(b) => !is_word_byte(*b),
    }
}

fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word)
        .any(|(i, _)| word_before(text, i) && word_after(text, i + word.len()))
}

fn skip_ws(text: &str, mut pos: usize) -> usize {
    let bytes = text.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

/// `first` word, at least one whitespace, then `second` word (with a
/// boundary before the first and after the second).
fn contains_two_words(text: &str, first: &str, second: &str) -> bool {
    text.match_indices(first).any(|(i, _)| {
        if !(word_before(text, i) && word_after(text, i + first.len())) {
            return false;
        }
        let after = skip_ws(text, i + first.len());
        after > i + first.len()
            && text[after..].starts_with(second)
            && word_after(text, after + second.len())
    })
}

fn strip_block_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            let mut prev = '\0';
            for n in chars.by_ref() {
                if prev == '*' && n == '/' {
                    break;
                }
                prev = n;
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// With `keep_colon_url`, a `//` right after `:` is kept (the CPU lint's
/// `/(^|[^:])\/\/.*$/` behaviour, e.g. `https://` inside a string).
fn strip_line_comments(src: &str, keep_colon_url: bool) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.split_inclusive('\n') {
        let bytes = line.as_bytes();
        let mut cut = line.len();
        let mut i = 0;
        while i + 1 < bytes.len() {
            if bytes[i] == b'/' && bytes[i + 1] == b'/' {
                if keep_colon_url && i > 0 && bytes[i - 1] == b':' {
                    i += 2;
                    continue;
                }
                cut = i;
                break;
            }
            i += 1;
        }
        out.push_str(&line[..cut]);
        if cut < line.len() && line.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

fn parse_ident(text: &str, pos: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut end = pos;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    if end == pos {
        None
    } else {
        Some((pos, end))
    }
}

/// Everything after `fn effect`: `( <ident>: vec2<f32>, <ident>:
/// vec4<f32>) -> vec4<f32>`, whitespace flexible.
fn effect_signature_tail(text: &str, mut pos: usize) -> bool {
    fn eat(text: &str, pos: &mut usize, literal: &str) -> bool {
        if text[*pos..].starts_with(literal) {
            *pos = skip_ws(text, *pos + literal.len());
            true
        } else {
            false
        }
    }
    fn eat_ident(text: &str, pos: &mut usize) -> bool {
        match parse_ident(text, *pos) {
            Some((_, end)) => {
                *pos = skip_ws(text, end);
                true
            }
            None => false,
        }
    }
    eat(text, &mut pos, "(")
        && eat_ident(text, &mut pos)
        && eat(text, &mut pos, ":")
        && eat(text, &mut pos, "vec2")
        && eat(text, &mut pos, "<")
        && eat(text, &mut pos, "f32")
        && eat(text, &mut pos, ">")
        && eat(text, &mut pos, ",")
        && eat_ident(text, &mut pos)
        && eat(text, &mut pos, ":")
        && eat(text, &mut pos, "vec4")
        && eat(text, &mut pos, "<")
        && eat(text, &mut pos, "f32")
        && eat(text, &mut pos, ">")
        && eat(text, &mut pos, ")")
        && eat(text, &mut pos, "->")
        && eat(text, &mut pos, "vec4")
        && eat(text, &mut pos, "<")
        && eat(text, &mut pos, "f32")
        && eat(text, &mut pos, ">")
}

/// The `fn effect(uv: vec2<f32>, src: vec4<f32>) -> vec4<f32>` signature
/// the host requires (parameter names are free, whitespace is flexible).
fn has_effect_signature(text: &str) -> bool {
    let mut search = 0usize;
    while let Some(rel) = text[search..].find("fn") {
        let start = search + rel;
        search = start + 2;
        if !(word_before(text, start) && word_after(text, start + 2)) {
            continue;
        }
        let after_fn = skip_ws(text, start + 2);
        if after_fn == start + 2 {
            continue;
        }
        let Some((name_start, name_end)) = parse_ident(text, after_fn) else {
            continue;
        };
        if &text[name_start..name_end] != "effect" {
            continue;
        }
        let pos = skip_ws(text, name_end);
        // `<ident>: vec2<f32>, <ident>: vec4<f32>) -> vec4<f32>`
        if effect_signature_tail(text, pos) {
            return true;
        }
    }
    false
}

/// `@<keyword>` occurrences (after optional whitespace), optionally
/// requiring a following `(` such as `@group(` / `@binding(`.
fn contains_at_keyword(text: &str, keyword: &str, need_paren: bool) -> bool {
    let bytes = text.as_bytes();
    text.match_indices("@").any(|(at, _)| {
        let start = skip_ws(text, at + 1);
        if !(text[start..].starts_with(keyword) && word_after(text, start + keyword.len())) {
            return false;
        }
        if !need_paren {
            return true;
        }
        let paren = skip_ws(text, start + keyword.len());
        bytes.get(paren) == Some(&b'(')
    })
}

/// Port of `lintPluginShader`.
fn lint_plugin_shader(wgsl: &str) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    // TS: `if (wgsl.length === 0) return ["shader is empty"]` — early return
    // (length 0 only, not trimmed), before size/signature/forbidden checks.
    if wgsl.is_empty() {
        return vec!["shader is empty".to_string()];
    }
    if wgsl.len() > MAX_SHADER_BYTES {
        problems.push(format!("shader exceeds {MAX_SHADER_BYTES} bytes"));
    }
    let stripped = strip_line_comments(&strip_block_comments(wgsl), false);
    if !has_effect_signature(&stripped) {
        problems.push("shader must define fn effect(uv: vec2<f32>, src: vec4<f32>) -> vec4<f32>".to_string());
    }
    if contains_at_keyword(&stripped, "group", true) {
        problems.push("plugins cannot declare @group bindings; use params/host/orSample".to_string());
    }
    if contains_at_keyword(&stripped, "binding", true) {
        problems.push("plugins cannot declare @binding resources".to_string());
    }
    for stage in ["vertex", "fragment", "compute"] {
        if contains_at_keyword(&stripped, stage, false) {
            problems.push("plugins provide only fn effect(); the host owns the entry points".to_string());
            break;
        }
    }
    if contains_two_words(&stripped, "fn", "orVs") || contains_two_words(&stripped, "fn", "orFs") {
        problems.push("orVs/orFs are reserved host entry points".to_string());
    }
    if ["OrParams", "OrHost", "OrVsOut"]
        .iter()
        .any(|name| contains_two_words(&stripped, "struct", name))
    {
        problems.push("OrParams/OrHost/OrVsOut are reserved host types".to_string());
    }
    // `/\benable\s+/`
    let has_enable = stripped.match_indices("enable").any(|(i, _)| {
        word_before(&stripped, i)
            && stripped.as_bytes().get(i + "enable".len()).is_some_and(|b| b.is_ascii_whitespace())
    });
    if has_enable {
        problems.push("WGSL extensions (enable ...) are not allowed".to_string());
    }
    problems
}

fn contains_dot_constructor(text: &str) -> bool {
    text.match_indices(".").any(|(dot, _)| {
        let start = skip_ws(text, dot + 1);
        text[start..].starts_with("constructor") && word_after(text, start + "constructor".len())
    })
}

fn contains_word_call(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        if !(word_before(text, i) && word_after(text, i + word.len())) {
            return false;
        }
        let paren = skip_ws(text, i + word.len());
        text.as_bytes().get(paren) == Some(&b'(')
    })
}

fn contains_process_internals(text: &str) -> bool {
    text.match_indices("process").any(|(i, _)| {
        if !(word_before(text, i) && word_after(text, i + "process".len())) {
            return false;
        }
        let mut pos = skip_ws(text, i + "process".len());
        if text.as_bytes().get(pos) != Some(&b'.') {
            return false;
        }
        pos = skip_ws(text, pos + 1);
        ["binding", "mainModule", "env"]
            .iter()
            .any(|name| text[pos..].starts_with(*name) && word_after(text, pos + name.len()))
    })
}

fn has_process_definition(text: &str) -> bool {
    // `function process(` (with `function\s+process\s*\(`)
    let fn_def = text.match_indices("process").any(|(i, _)| {
        if !(word_before(text, i) && word_after(text, i + "process".len())) {
            return false;
        }
        // walk back over the whitespace before `process` to the word before it
        let mut end = i;
        while end > 0 && text.as_bytes()[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        if end == i {
            return false; // needs \s+ between `function` and `process`
        }
        let paren = skip_ws(text, i + "process".len());
        let is_fn = ["function"].iter().any(|kw| {
            end >= kw.len()
                && text.get(end - kw.len()..end) == Some(*kw)
                && word_before(text, end - kw.len())
        });
        is_fn && text.as_bytes().get(paren) == Some(&b'(')
    });
    if fn_def {
        return true;
    }
    // `(const|let|var) process =`
    ["const", "let", "var"].iter().any(|kw| {
        text.match_indices("process").any(|(i, _)| {
            if !(word_before(text, i) && word_after(text, i + "process".len())) {
                return false;
            }
            let mut end = i;
            while end > 0 && text.as_bytes()[end - 1].is_ascii_whitespace() {
                end -= 1;
            }
            if end == i || end < kw.len() || text.get(end - kw.len()..end) != Some(*kw) {
                return false;
            }
            if !word_before(text, end - kw.len()) {
                return false;
            }
            let eq = skip_ws(text, i + "process".len());
            text.as_bytes().get(eq) == Some(&b'=')
        })
    })
}

/// Port of `lintCpuSource` (token order and messages as in core).
fn lint_cpu_source(source: &str) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    // TS: `if (!source.trim()) return ["cpu source is empty"]` — early return
    // before the size/token/process checks. JS `trim()` also strips U+FEFF,
    // which Rust `char::is_whitespace` does not; approximate JS trim here
    // for this empty check only (whitespace + FEFF).
    if source
        .trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}')
        .is_empty()
    {
        return vec!["cpu source is empty".to_string()];
    }
    if source.len() > MAX_CPU_SOURCE_BYTES {
        problems.push(format!("cpu source exceeds {MAX_CPU_SOURCE_BYTES} bytes"));
    }
    let stripped = strip_line_comments(&strip_block_comments(source), true);

    // Simple word tokens, in core's FORBIDDEN_TOKENS order.
    let word_tokens: &[&str] = &[
        "import",
        "importScripts",
        "eval",
        "Function",
        "__proto__",
        "fetch",
        "XMLHttpRequest",
        "WebSocket",
        "EventSource",
        "WebTransport",
        "Worker",
        "SharedWorker",
        "postMessage",
        "globalThis",
        "self",
        "window",
        "indexedDB",
        "BroadcastChannel",
    ];
    let mut checks: Vec<(&str, bool)> = Vec::new();
    // `import` is the first token; `.constructor` sits between `Function`
    // and `__proto__` in core's list — keep that order for error lists.
    for word in word_tokens.iter().take(4) {
        checks.push((*word, contains_word(&stripped, word)));
    }
    checks.push((".constructor", contains_dot_constructor(&stripped)));
    for word in word_tokens.iter().skip(4) {
        // Core `__proto__` is `/__proto__/` with no `\b` anchors, so it is a
        // plain substring test on the (comment-stripped) source — e.g.
        // `x__proto__y` or `a.__proto__` must be caught, unlike the `\b...\b`
        // word tokens around it.
        let present = if *word == "__proto__" {
            stripped.contains("__proto__")
        } else {
            contains_word(&stripped, word)
        };
        checks.push((*word, present));
    }
    checks.push(("process internals", contains_process_internals(&stripped)));
    checks.push(("require", contains_word_call(&stripped, "require")));

    for (name, present) in checks {
        if present {
            problems.push(format!(
                "cpu source may not use \"{name}\" (sandboxed plugins have no I/O or dynamic code)"
            ));
        }
    }
    if !has_process_definition(&stripped) {
        problems.push("cpu source must define function process(frame, params, host)".to_string());
    }
    problems
}

// ---------------------------------------------------------------------------
// Folder store (port of `PluginFolderStore`)
// ---------------------------------------------------------------------------

/// Recursive delete with `force` semantics: a missing path is fine, a
/// symlink is unlinked itself, a directory is removed with its contents.
fn remove_recursive_force(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot inspect {}: {e}", path.display())),
        Ok(meta) => {
            let result = if meta.is_dir() {
                std::fs::remove_dir_all(path)
            } else {
                // Files and symlinks (to files or dirs). On Windows a
                // directory symlink needs remove_dir instead of remove_file.
                std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path))
            };
            result.map_err(|e| format!("cannot remove {}: {e}", path.display()))
        }
    }
}

/// Depth-2 file read for one plugin folder: files directly inside it,
/// at most 1 MiB each, read as UTF-8 lossily (Node `readFile(..., "utf8")`).
fn read_plugin_files(dir: &Path) -> BTreeMap<String, String> {
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return files;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::metadata(&path) else {
            continue; // follows symlinks, like Electron's `fs.stat`
        };
        if !meta.is_file() || meta.len() > MAX_LIST_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        files.insert(name, String::from_utf8_lossy(&bytes).into_owned());
    }
    files
}

struct InstalledPlugin {
    folder: String,
    manifest: ManifestInfo,
    files: BTreeMap<String, String>,
}

/// Walk `<plugins>/<folder>/<files>` (depth 2), re-validating every folder
/// like Electron `list()`: unreadable, non-directory, invalid packages and
/// folders whose manifest id != folder name are skipped, never executed.
/// Sorted by folder name (Electron sorts `readdir` results).
fn scan_installed(root: &Path) -> Vec<InstalledPlugin> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new(); // missing root => no plugins, never an error
    };
    let mut folders: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        folders.push((entry.file_name().to_string_lossy().into_owned(), path));
    }
    folders.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::new();
    for (folder, dir) in folders {
        let files = read_plugin_files(&dir);
        if let Ok(manifest) = parse_plugin_package(&files) {
            if manifest.id == folder {
                out.push(InstalledPlugin {
                    folder,
                    manifest,
                    files,
                });
            }
        }
    }
    out
}

/// `plugin.json` file name for a `put` entry, Electron-style: the JS
/// `path.basename(name)` (both `/` and `\` separate on the desktop
/// platforms), returned only as a plain name — callers skip entries whose
/// basename differs from the given name or starts with `.`.
fn base_name(name: &str) -> &str {
    let trimmed = name.trim_end_matches(|c| c == '/' || c == '\\');
    match trimmed.rfind(|c| c == '/' || c == '\\') {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// One record of file name -> text per installed plugin folder. Mirrors
/// preload `plugins.list(): Promise<Array<Record<string, string>>>` and
/// Electron `PluginFolderStore.list()` (missing root => `[]`), except that
/// plugins disabled via `plugins_set_enabled` are excluded (see header).
#[tauri::command]
pub fn plugins_list(app: tauri::AppHandle) -> Result<Vec<BTreeMap<String, String>>, String> {
    let root = plugins_root(&app)?;
    let state_file = state_path(&app)?;
    let state = read_enabled_state(&state_file);
    Ok(scan_installed(&root)
        .into_iter()
        .filter(|plugin| state.get(&plugin.manifest.id) != Some(&false))
        .map(|plugin| plugin.files)
        .collect())
}

/// Task-shaped listing: validated folders as `{id,name,version,category,
/// description,author?,timeoutMs?,timeDriven,parameterCount,enabled,path}`.
/// The `author` / `timeoutMs` / `timeDriven` / `parameterCount` fields are
/// additive (T135 M-D2): they mirror the TS-normalized manifest
/// (`PluginManifest.author?`, `PluginManifest.cpu.timeoutMs?`,
/// `PluginManifest.timeDriven`, `parameters.length`) so a future manage UI
/// need not re-parse `plugin.json`. `author` and `timeoutMs` are omitted
/// from the JSON when absent (`None`), matching the TS optional fields;
/// `timeDriven` defaults to `false`. No preload equivalent; `enabled`
/// reflects `plugins-state.json` (default `true`) and disabled plugins are
/// included so a manage UI can re-enable them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub category: String,
    pub description: String,
    /// Normalized manifest `author`; omitted when the manifest has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Normalized `cpu.timeoutMs` (integer ms, clamped 50..=10_000);
    /// omitted when the plugin has no CPU timeout. The TS host default
    /// (2s) is deliberately not substituted here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Normalized manifest `timeDriven`; `false` when absent.
    pub time_driven: bool,
    /// Number of validated manifest `parameters`.
    pub parameter_count: usize,
    pub enabled: bool,
    /// Absolute path of the plugin folder (`<plugins>/<id>`).
    pub path: String,
}

#[tauri::command]
pub fn plugins_list_info(app: tauri::AppHandle) -> Result<Vec<PluginInfo>, String> {
    let root = plugins_root(&app)?;
    let state_file = state_path(&app)?;
    let state = read_enabled_state(&state_file);
    Ok(scan_installed(&root)
        .into_iter()
        .map(|plugin| {
            let enabled = state.get(&plugin.manifest.id) != Some(&false);
            let path = root.join(&plugin.folder).to_string_lossy().into_owned();
            PluginInfo {
                id: plugin.manifest.id,
                name: plugin.manifest.name,
                version: plugin.manifest.version,
                category: plugin.manifest.category,
                description: plugin.manifest.description,
                author: plugin.manifest.author,
                timeout_ms: plugin.manifest.timeout_ms,
                time_driven: plugin.manifest.time_driven,
                parameter_count: plugin.manifest.parameter_count,
                enabled,
                path,
            }
        })
        .collect())
}

/// Validate and install (or upgrade) a plugin from a flat file map. The
/// previous version is replaced via a staging folder, as in Electron
/// `PluginFolderStore.put`: re-validated with the core package parser
/// first (same checks the renderer ran), manifest id must equal `id`,
/// only flat safe file names are written, unsafe names are skipped.
/// Mirrors preload `plugins.put(id, files)`.
#[tauri::command]
pub fn plugins_put(
    app: tauri::AppHandle,
    id: String,
    files: BTreeMap<String, String>,
) -> Result<(), String> {
    let root = plugins_root(&app)?;
    // Electron order: parse first, then id-match, then folder(id) guard.
    let parsed = parse_plugin_package(&files)
        .map_err(|errors| format!("invalid plugin package: {}", errors.join("; ")))?;
    if parsed.id != id {
        return Err("plugin id does not match its manifest".to_string());
    }
    let target = folder_for(&root, &id)?;
    std::fs::create_dir_all(&root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;

    static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = STAGING_COUNTER.fetch_add(1, Ordering::SeqCst);
    let staging_name = format!("{id}.installing-{}-{}-{n}", std::process::id(), now_millis());
    let staging = root.join(staging_name);
    std::fs::create_dir_all(&staging)
        .map_err(|e| format!("cannot create {}: {e}", staging.display()))?;

    let install = (|staging: &Path| -> Result<(), String> {
        for (name, content) in &files {
            // Electron writes only entries whose basename equals the name
            // and does not start with ".". (A nested "demo/plugin.json"
            // entry validates via the shared-root strip above but is not
            // written — the same quirk as upstream; the renderer only ever
            // sends flat names via `pluginToFiles`.)
            let safe = base_name(name);
            if safe != name.as_str() || safe.starts_with('.') {
                continue;
            }
            std::fs::write(staging.join(safe), content)
                .map_err(|e| format!("cannot write plugin file {safe}: {e}"))?;
        }
        remove_recursive_force(&target)?;
        std::fs::rename(staging, &target)
            .map_err(|e| format!("cannot install plugin into {}: {e}", target.display()))
    })(&staging);

    if let Err(e) = install {
        let _ = remove_recursive_force(&staging);
        return Err(e);
    }
    Ok(())
}

/// Remove one installed plugin folder (and its enable-state entry,
/// best-effort). Mirrors preload `plugins.remove(id)`; an invalid id is an
/// error (`invalid plugin id: ...`), a missing folder is not.
#[tauri::command]
pub fn plugins_remove(app: tauri::AppHandle, id: String) -> Result<(), String> {
    let root = plugins_root(&app)?;
    let target = folder_for(&root, &id)?;
    remove_recursive_force(&target)?;
    if let Ok(path) = state_path(&app) {
        clear_enabled_entry(&path, &id);
    }
    Ok(())
}

/// Persist whether a plugin is enabled in `plugins-state.json`
/// (tmp-file + rename, serialised). No Electron/preload equivalent — see
/// the header. The id need not be installed (this is a preference, and an
/// orphan entry is harmless); `plugins_list` excludes disabled plugins
/// and `plugins_list_info` reports the flag.
#[tauri::command]
pub fn plugins_set_enabled(app: tauri::AppHandle, id: String, enabled: bool) -> Result<(), String> {
    // Validate the id shape only — do not touch the folder.
    if !is_valid_plugin_id(&id) {
        return Err(format!("invalid plugin id: {id}"));
    }
    let path = state_path(&app)?;
    let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = read_enabled_state(&path);
    state.insert(id, enabled);
    write_enabled_state(&path, &state)
}

fn open_plugins_folder_inner(app: &tauri::AppHandle) -> Result<(), String> {
    let root = plugins_root(app)?;
    std::fs::create_dir_all(&root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;
    // Spawned, never waited on: on Windows `explorer` exits 1 even on
    // success and detaches from the child handle anyway.
    let spawned = if cfg!(windows) {
        Command::new("explorer").arg(&root).spawn()
    } else if cfg!(target_os = "macos") {
        Command::new("open").arg(&root).spawn()
    } else if cfg!(unix) {
        Command::new("xdg-open").arg(&root).spawn()
    } else {
        return Err("opening the plugins folder is unsupported on this platform".to_string());
    };
    spawned.map(|_| ()).map_err(|e| {
        format!("cannot open plugins folder {}: {e}", root.display())
    })
}

/// Create the plugins root if needed and open it in the OS file manager.
/// Mirrors preload `plugins.revealFolder()` (Electron handler:
/// `mkdir(root, {recursive:true})` then `shell.openPath(root)`).
#[tauri::command]
pub fn plugins_reveal_folder(app: tauri::AppHandle) -> Result<(), String> {
    open_plugins_folder_inner(&app)
}

/// Task name for `plugins_reveal_folder` — same behaviour (the folder
/// itself is opened, nothing is selected inside its parent).
#[tauri::command]
pub fn plugins_open_folder(app: tauri::AppHandle) -> Result<(), String> {
    open_plugins_folder_inner(&app)
}
