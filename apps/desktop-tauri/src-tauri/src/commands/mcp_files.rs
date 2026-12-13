//! MCP file / app-info commands (T51): Rust port of the Electron main-side
//! `apps/desktop/src/main/ipc/mcp-files.ts` handlers — `resolveFiles`
//! (`main/mcp/path-guard.ts`), `placeOutput` (`main/mcp/place-output.ts`) and
//! `getAppInfo` (`main/mcp/app-info.ts`) — plus the allowed-roots policy read
//! (`main/mcp/policy.ts`). These are the enforcement point the renderer calls
//! for MCP path tools; the loopback server itself is `crate::mcp` (`mcp.rs`,
//! T6), which is untouched by this module.
//!
//! ## INTEGRATOR WIRING (do not edit here; `commands/mod.rs` + `lib.rs` own it)
//!
//! 1. Declare the module in `src/commands/mod.rs`:
//!    ```rust
//!    pub mod mcp_files;
//!    ```
//! 2. Append ALL of these to the SINGLE existing
//!    `tauri::generate_handler![...]` list in `crate::run` (`src/lib.rs`).
//!    T25 already wired that one handler with ~129 commands — do NOT add a
//!    second `generate_handler!` / `.invoke_handler(...)`:
//!    ```rust
//!    commands::mcp_files::mcp_app_info,
//!    commands::mcp_files::mcp_files_resolve,
//!    commands::mcp_files::mcp_files_resolve_files,
//!    commands::mcp_files::mcp_files_place_output,
//!    // (T89, appended below; register alongside the four above)
//!    commands::mcp_files::mcp_get_policy,
//!    commands::mcp_files::mcp_set_policy,
//!    commands::mcp_files::mcp_test_connection,
//!    commands::mcp_files::mcp_get_client_status,
//!    ```
//! 3. No `.manage()` state and no extra capability permission are needed
//!    (plain app commands; the windows already listed in
//!    `capabilities/default.json` may invoke them). No Cargo dependency is
//!    added: only `serde`, `serde_json`, `uuid` (already present) and std.
//!
//! ## Command-name discrepancy (read before registering)
//!
//! The T51 task text names the resolve command `mcp_files_resolve_files`,
//! but the CURRENT shim — `apps/web/src/desktop/tauri-bridge.ts` (mcp
//! namespace) — invokes exactly:
//!
//! - `mcp_files_resolve`       (`mcp.resolveFiles(args)`),
//! - `mcp_files_place_output`  (`mcp.placeOutput(args)`),
//! - `mcp_app_info`            (`mcp.getAppInfo()`).
//!
//! Shim-exact names win: [`mcp_files_resolve`] is the primary command. To
//! also satisfy the task-text name, [`mcp_files_resolve_files`] is registered
//! as an alias command with the identical signature/implementation. The
//! bridge needs NO change. (If the integrator prefers a single name, drop
//! the alias registration and point the bridge's `resolveFiles` line at
//! `mcp_files_resolve_files` instead — functionality is identical.)
//!
//! ## Frontend contract (Tauri flattened args; bridge passes the Electron
//! ## preload payload object straight through as the invoke args)
//!
//! - `invoke("mcp_app_info")` ->
//!   `{appVersion, platform, arch, windowCount, editorWindow, protocolVersion}`.
//!   Field-for-field the Electron `McpAppInfo`, plus `arch` (task T51;
//!   Electron `process.arch` spelling). `platform`/`arch` use Electron
//!   spellings (`win32`/`darwin`/`linux`, `x64`/`arm64`).
//! - `invoke("mcp_files_resolve", {paths, recursive?, mode?})`
//!   (`mode`: `"read"` default | `"write"`) ->
//!   `{resolved:[{path,realPath,kind,sizeBytes,exists}], rejected:[{path,code,message}]}` —
//!   exactly `McpFilesResolveResult` (`shared/onboarding.ts`).
//! - `invoke("mcp_files_place_output", {from, to?, overwrite?, move?})`
//!   (the bridge also sends the `move_` alias; see T257 note below) ->
//!   `{ok:true,path,sizeBytes,sha256}` | `{ok:false,code,message}` —
//!   exactly `McpFilesPlaceOutputResult`. There is NO separate
//!   "project outputs dir" parameter in Electron or the shim: `to` is the
//!   full destination path and it is traversal/allowed-roots guarded below.
//!
//! ## Policy (simplified port of `policy.ts` + `path-guard.ts`)
//!
//! - Roots come from `<app_data_dir>/mcp-policy.json` — the Tauri
//!   `app_data_dir()` equivalent of Electron `userData/mcp-policy.json`
//!   (`paths.rs` already migrates that exact file) — when it parses as
//!   `{v:1, allowedRoots:[...strings]}` (`allowedRoots` used even when empty,
//!   as in Electron). Missing/corrupt/wrong-version falls back to the
//!   Electron defaults: the six home folders (Videos/Movies, Music,
//!   Pictures, Documents, Downloads, Desktop) — i.e. deny outside home.
//! - Every candidate is lexically normalised, canonicalised (symlinks
//!   resolved), and must sit inside a root on BOTH its lexical and real
//!   form; a lexically outside path is `OUTSIDE_ALLOWED_ROOTS` whether or
//!   not it exists (no existence oracle), exactly as in `path-guard.ts`.
//! - Deviation (per T51 simplification): known system directories
//!   (`%WINDIR%`, Program Files, `/bin`, `/usr`, `/etc`, …) are hard-denied
//!   even if a policy file lists them. Electron would honour such a root.
//! - Read entries must exist (folder inputs are expanded to media files,
//!   max 2000, dotfiles skipped — see `MEDIA_EXTENSIONS`); write entries
//!   require an existing parent folder (the target itself may be absent).
//! - Gap vs Electron `effectiveRoots()`: the open project's folder and
//!   watch-folder roots are NOT added (no shared Tauri state exists yet).
//!   Paths there are rejected until the integrator wires a project root
//!   into [`policy_roots`]. `mcp_get_policy` / `mcp_set_policy` (bridge
//!   names) ARE implemented below (T89, appended) against this same file,
//!   so a Settings write takes effect on the next resolve.
//! - `place_output` source must be one of this app's own temp exports:
//!   directly in the OS temp dir with the `openreel-export-` prefix (the
//!   Rust `fs_temp_file_path(ext, persist=true)` in `commands/fs.rs`
//!   hands out exactly those), destination extension must match, placement
//!   is copy-to-staging + rename (atomic; a remove-then-rename fallback
//!   covers Windows rename-onto-existing when `overwrite` is set).
//!
//! `move` ARG BINDING (T257): the Rust parameter is `move_` (not the raw
//! identifier `r#move`). Verified against tauri-macros 2.8.1 source: its
//! `arg_key` takes `ident.unraw()` then heck `to_lower_camel_case`, so
//! `r#move` maps to JS `move` and `move_` also maps to `move` (heck drops
//! trailing word-boundary `_`). Tauri has no per-argument rename (only
//! whole-command `rename_all`/`rename`), so a `move_file` parameter would
//! bind `moveFile`, not `move`. Belt-and-braces: the bridge dual-sends
//! `{move, move_}`; each arg is looked up independently
//! (`payload.get(key)`; a missing `Option` is `None`) and unknown keys
//! are ignored, so whichever spelling a macro/heck version derives for
//! `move_` (`move` today, `move_` hypothetically) binds.

use std::env;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Manager as _};

/// Every command defined in this file, for the integrator's
/// `generate_handler!` list (`mcp_files_resolve_files` is the alias of
/// `mcp_files_resolve`; see module docs).
pub const MCP_FILES_COMMANDS: &[&str] = &[
    "mcp_app_info",
    "mcp_files_resolve",
    "mcp_files_resolve_files",
    "mcp_files_place_output",
    // T89 policy/status commands (appended at the end of this file).
    "mcp_get_policy",
    "mcp_set_policy",
    "mcp_test_connection",
    "mcp_get_client_status",
];

/// Electron `mcpFilesResolveArgsSchema`: at most 500 input paths per call.
const MAX_PATHS: usize = 500;
/// Electron `MAX_EXPANDED_FILES` (`path-guard.ts`): most files one folder
/// input may expand to.
const MAX_EXPANDED_FILES: usize = 2000;
/// Electron `EXPORT_TEMP_PREFIX` (`place-output.ts`); also the prefix the
/// Rust `fs_temp_file_path(ext, persist=true)` uses.
const EXPORT_TEMP_PREFIX: &str = "openreel-export-";
/// Persisted policy filename (Electron `userData/mcp-policy.json`).
const POLICY_FILE: &str = "mcp-policy.json";
/// Electron `POLICY_VERSION` (`policy.ts`).
const POLICY_VERSION: u64 = 1;

/// Media extensions a folder input expands to (Electron `MEDIA_EXTENSIONS`
/// in `path-guard.ts`, verbatim). Direct file inputs are NOT filtered by
/// extension, matching Electron.
const MEDIA_EXTENSIONS: &[&str] = &[
    // video
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "mxf", "mts", "m2ts", "ts", "mpg", "mpeg", "wmv",
    "flv", "3gp", "ogv",
    // audio
    "mp3", "wav", "aac", "m4a", "flac", "ogg", "opus", "aif", "aiff", "wma", "caf",
    // images
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "svg",
    // camera raw
    "dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2", "braw", "r3d",
];

// ---------------------------------------------------------------------------
// Shared shapes (serialise camelCase to match the JS objects)
// ---------------------------------------------------------------------------

/// Electron `McpAppInfo` (`main/mcp/app-info.ts`) plus `arch`.
/// `editorWindow` is "the `main` webview window exists".
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppInfo {
    pub app_version: String,
    pub platform: String,
    pub arch: String,
    pub window_count: usize,
    pub editor_window: bool,
    pub protocol_version: String,
}

/// One resolved entry (`McpFilesResolveResult["resolved"][number]`).
/// `kind` is always `"file"` in practice (folders are expanded to the
/// files inside them), exactly as in Electron `path-guard.ts`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResolvedEntry {
    pub path: String,
    pub real_path: String,
    pub kind: String,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exists: Option<bool>,
}

/// One rejected entry (`McpFilesResolveResult["rejected"][number]`).
/// `code` is a stable `McpFileErrorCode` string (see `shared/onboarding.ts`).
#[derive(Debug, Clone, Serialize)]
pub struct McpRejectedEntry {
    pub path: String,
    pub code: String,
    pub message: String,
}

/// `mcp_files_resolve` result (`McpFilesResolveResult`).
#[derive(Debug, Clone, Serialize)]
pub struct McpFilesResolveResult {
    pub resolved: Vec<McpResolvedEntry>,
    pub rejected: Vec<McpRejectedEntry>,
}

/// `mcp_files_place_output` result (`McpFilesPlaceOutputResult`, untagged:
/// success and failure shapes share no field beyond `ok`).
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum McpPlaceOutputResult {
    Success {
        ok: bool,
        path: String,
        #[serde(rename = "sizeBytes")]
        size_bytes: u64,
        sha256: String,
    },
    Failure {
        ok: bool,
        code: String,
        message: String,
    },
}

impl McpPlaceOutputResult {
    fn failure(code: &str, message: String) -> Self {
        Self::Failure {
            ok: false,
            code: code.to_string(),
            message,
        }
    }
}

/// Run blocking std::fs work off the async runtime threads (same helper
/// pattern as `commands/fs.rs`): folder walks and export copies must not
/// stall a runtime worker.
async fn blocking<T, F>(f: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

// ---------------------------------------------------------------------------
// mcp_app_info (Electron `getMcpAppInfo` in `main/mcp/app-info.ts`)
// ---------------------------------------------------------------------------

/// Electron `process.platform` spelling from Rust's `std::env::consts::OS`.
fn electron_platform() -> String {
    match std::env::consts::OS {
        "windows" => "win32".to_string(),
        "macos" => "darwin".to_string(),
        other => other.to_string(),
    }
}

/// Electron `process.arch` spelling from Rust's `std::env::consts::ARCH`.
fn electron_arch() -> String {
    match std::env::consts::ARCH {
        "x86_64" => "x64".to_string(),
        "aarch64" => "arm64".to_string(),
        other => other.to_string(),
    }
}

/// `{appVersion, platform, arch, windowCount, editorWindow, protocolVersion}`.
/// `appVersion` comes from `app.package_info().version` (the Tauri analogue
/// of Electron `app.getVersion()`); `protocolVersion` is the newest MCP
/// revision `crate::mcp` negotiates (`LATEST_PROTOCOL_VERSION` in Electron
/// `core.ts`). Shim: `mcp.getAppInfo()` -> `invoke("mcp_app_info")`.
#[tauri::command]
pub fn mcp_app_info(app: AppHandle) -> McpAppInfo {
    McpAppInfo {
        app_version: app.package_info().version.to_string(),
        platform: electron_platform(),
        arch: electron_arch(),
        window_count: app.webview_windows().len(),
        editor_window: app.get_webview_window("main").is_some(),
        protocol_version: crate::mcp::MCP_PROTOCOL_VERSION.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Policy: <app_data_dir>/mcp-policy.json read + Electron default roots
// (simplified port of `main/mcp/policy.ts`)
// ---------------------------------------------------------------------------

fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// Lexically resolves `.`/`..` like Node `path.resolve` (same helper shape
/// as `commands/render_cache.rs::normalize_absolute`). Caller guarantees
/// an absolute input.
fn normalize_absolute(path: &Path) -> PathBuf {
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
    out
}

/// Electron `normalizeRoots` (non-strict): trim, drop empty/NUL/relative
/// entries and the filesystem root, lexical-resolve, dedupe.
fn normalize_roots(input: &[String]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for raw in input {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            continue;
        }
        let candidate = Path::new(trimmed);
        if !candidate.is_absolute() {
            continue;
        }
        let resolved = normalize_absolute(candidate);
        if resolved.parent().is_none() {
            continue; // the filesystem root itself is never an allowed root
        }
        if !out.contains(&resolved) {
            out.push(resolved);
        }
    }
    out
}

/// Electron `electronDefaults` default roots: the six home folders.
fn default_roots() -> Vec<PathBuf> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    #[cfg(windows)]
    let videos = "Videos";
    #[cfg(target_os = "macos")]
    let videos = "Movies";
    #[cfg(not(any(windows, target_os = "macos")))]
    let videos = "Videos";
    [videos, "Music", "Pictures", "Documents", "Downloads", "Desktop"]
        .iter()
        .map(|name| normalize_absolute(&home.join(name)))
        .filter(|root| root.parent().is_some())
        .collect()
}

/// Pure policy-file parse: `{v:1, allowedRoots:[...]}` -> normalised roots
/// (an empty array is a valid, deny-everything policy, as in Electron);
/// anything else -> `None` (caller falls back to the defaults).
fn parse_policy_roots(text: &str) -> Option<Vec<PathBuf>> {
    let value: Value = serde_json::from_str(text).ok()?;
    if value.get("v")?.as_u64()? != POLICY_VERSION {
        return None;
    }
    let entries = value.get("allowedRoots")?.as_array()?;
    let strings: Vec<String> = entries
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    Some(normalize_roots(&strings))
}

/// Effective allowed roots (policy file, else the six home defaults).
/// NOTE the gap documented at module level: Electron additionally unions
/// in the open project's folder and the watch-folder roots; there is no
/// shared Tauri state for those yet, so they are not added here.
fn policy_roots(app: &AppHandle) -> Vec<PathBuf> {
    if let Ok(data_dir) = app.path().app_data_dir() {
        if let Ok(text) = fs::read_to_string(data_dir.join(POLICY_FILE)) {
            if let Some(roots) = parse_policy_roots(&text) {
                return roots;
            }
        }
    }
    default_roots()
}

/// Electron `realRoots`: each root in both lexical and canonical (real)
/// form, so a candidate matches whichever spelling it arrived in.
fn real_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for root in roots {
        if !out.contains(root) {
            out.push(root.clone());
        }
        if let Ok(real) = fs::canonicalize(root) {
            if !out.contains(&real) {
                out.push(real);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Path guard (port of `main/mcp/path-guard.ts`)
// ---------------------------------------------------------------------------

fn is_inside(root: &Path, candidate: &Path) -> bool {
    if candidate.strip_prefix(root).is_ok() {
        return true;
    }
    // Windows paths are case-insensitive; a lexically spelled root may
    // differ in case from a canonicalised candidate.
    if cfg!(windows) {
        let root_text = root.to_string_lossy().to_lowercase();
        let root_text = root_text.trim_end_matches(['\\', '/']);
        let candidate_text = candidate.to_string_lossy().to_lowercase();
        if let Some(rest) = candidate_text.strip_prefix(root_text) {
            if rest.is_empty() || rest.starts_with('\\') || rest.starts_with('/') {
                return true;
            }
        }
    }
    false
}

fn inside_any(roots: &[PathBuf], candidate: &Path) -> bool {
    roots.iter().any(|root| is_inside(root, candidate))
}

/// Hard-denied system directories (T51 simplification; see module docs).
fn system_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        for var in ["WINDIR", "SystemRoot", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(value) = env::var_os(var).filter(|v| !v.is_empty()) {
                roots.push(normalize_absolute(&PathBuf::from(value)));
            }
        }
        roots.push(PathBuf::from(r"C:\Windows"));
    }
    #[cfg(unix)]
    {
        for dir in [
            "/bin", "/sbin", "/usr", "/etc", "/dev", "/proc", "/sys", "/System", "/Library",
            "/private",
        ] {
            roots.push(PathBuf::from(dir));
        }
    }
    roots
}

fn denied_system(candidate: &Path) -> bool {
    system_roots().iter().any(|root| is_inside(root, candidate))
}

fn reject(p: &str, code: &str, message: String) -> McpRejectedEntry {
    McpRejectedEntry {
        path: p.to_string(),
        code: code.to_string(),
        message,
    }
}

fn outside(p: &str) -> McpRejectedEntry {
    reject(
        p,
        "OUTSIDE_ALLOWED_ROOTS",
        "That path is outside the folders agents may access. Add its folder in OpenReel Settings > MCP > Allowed folders, or move the file into one of them.".to_string(),
    )
}

fn is_not_found(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
}

fn resolved_entry(path: &Path, real: &Path, size_bytes: u64, exists: bool) -> McpResolvedEntry {
    McpResolvedEntry {
        path: path.display().to_string(),
        real_path: real.display().to_string(),
        kind: "file".to_string(),
        size_bytes,
        exists: Some(exists),
    }
}

/// Recursive folder expansion (Electron `walk`): sorted names, dotfiles
/// skipped, symlinks resolved and re-checked against the roots, media
/// extensions only, shared `budget` across the whole request.
fn walk(
    real_dir: &Path,
    lexical_dir: &Path,
    roots: &[PathBuf],
    recursive: bool,
    budget: &mut usize,
    resolved: &mut Vec<McpResolvedEntry>,
    rejected: &mut Vec<McpRejectedEntry>,
) {
    let lexical_dir_text = lexical_dir.display().to_string();
    let entries = match fs::read_dir(real_dir) {
        Ok(entries) => entries,
        Err(error) => {
            rejected.push(reject(
                &lexical_dir_text,
                "UNREADABLE",
                format!("Cannot read that folder ({error})."),
            ));
            return;
        }
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort(); // Electron sorts with localeCompare; byte order is close enough.

    for name in names {
        if name.starts_with('.') {
            continue;
        }
        let lexical = lexical_dir.join(&name);
        let real = match fs::canonicalize(real_dir.join(&name)) {
            Ok(real) => real,
            Err(_) => continue, // dangling symlink
        };
        if denied_system(&real) || !inside_any(roots, &real) {
            rejected.push(outside(&lexical.display().to_string()));
            continue;
        }
        let metadata = match fs::metadata(&real) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if metadata.is_dir() {
            if recursive {
                walk(&real, &lexical, roots, recursive, budget, resolved, rejected);
            }
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        let ext = Path::new(&name)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !MEDIA_EXTENSIONS.contains(&ext.as_str()) {
            continue;
        }
        if *budget == 0 {
            if !rejected
                .iter()
                .any(|r| r.path == lexical_dir_text && r.code == "INVALID_PARAMS")
            {
                rejected.push(reject(
                    &lexical_dir_text,
                    "INVALID_PARAMS",
                    format!(
                        "The folder holds more than {MAX_EXPANDED_FILES} media files; import a narrower folder."
                    ),
                ));
            }
            return;
        }
        *budget -= 1;
        resolved.push(resolved_entry(&lexical, &real, metadata.len(), true));
    }
}

/// Electron `resolveReadEntry`: the target must exist; folders expand.
fn resolve_read_entry(
    p: &str,
    roots: &[PathBuf],
    recursive: bool,
    budget: &mut usize,
    resolved: &mut Vec<McpResolvedEntry>,
    rejected: &mut Vec<McpRejectedEntry>,
) {
    let lexical = normalize_absolute(Path::new(p));
    let real = match fs::canonicalize(&lexical) {
        Ok(real) => real,
        Err(error) => {
            if denied_system(&lexical) || !inside_any(roots, &lexical) {
                rejected.push(outside(p));
            } else if is_not_found(&error) {
                rejected.push(reject(
                    p,
                    "NOT_FOUND",
                    "No file or folder exists at that path.".to_string(),
                ));
            } else {
                rejected.push(reject(
                    p,
                    "UNREADABLE",
                    format!("Cannot read that path ({error})."),
                ));
            }
            return;
        }
    };
    if denied_system(&real) || !inside_any(roots, &real) {
        rejected.push(outside(p));
        return;
    }
    let metadata = match fs::metadata(&real) {
        Ok(metadata) => metadata,
        Err(error) => {
            rejected.push(reject(
                p,
                "UNREADABLE",
                format!("Cannot read that path ({error})."),
            ));
            return;
        }
    };
    if metadata.is_file() {
        if *budget == 0 {
            rejected.push(reject(
                p,
                "INVALID_PARAMS",
                "Too many files requested at once.".to_string(),
            ));
            return;
        }
        *budget -= 1;
        resolved.push(resolved_entry(&lexical, &real, metadata.len(), true));
        return;
    }
    if !metadata.is_dir() {
        rejected.push(reject(
            p,
            "UNSUPPORTED_TYPE",
            "That path is not a regular file or folder.".to_string(),
        ));
        return;
    }
    let before = resolved.len();
    let lexical_text = lexical.display().to_string();
    walk(&real, &lexical, roots, recursive, budget, resolved, rejected);
    // Electron parity: the prefix test is a plain string prefix, not a
    // path-component test.
    if resolved.len() == before
        && !rejected.iter().any(|r| r.path.starts_with(&lexical_text))
    {
        rejected.push(reject(
            p,
            "UNSUPPORTED_TYPE",
            if recursive {
                "The folder has no supported media files.".to_string()
            } else {
                "The folder has no supported media files at its top level. Pass recursive:true to include subfolders.".to_string()
            },
        ));
    }
}

/// Electron `resolveWriteEntry`: the parent folder must exist and be
/// allowed; the target file itself may be absent (`exists:false`).
fn resolve_write_entry(
    p: &str,
    roots: &[PathBuf],
    resolved: &mut Vec<McpResolvedEntry>,
    rejected: &mut Vec<McpRejectedEntry>,
) {
    let lexical = normalize_absolute(Path::new(p));
    if denied_system(&lexical) || !inside_any(roots, &lexical) {
        rejected.push(outside(p));
        return;
    }
    let Some(base) = lexical.file_name().map(|name| name.to_os_string()) else {
        rejected.push(reject(
            p,
            "INVALID_PARAMS",
            "The path must name a file, not a folder.".to_string(),
        ));
        return;
    };
    let Some(parent) = lexical.parent().map(Path::to_path_buf) else {
        rejected.push(reject(
            p,
            "INVALID_PARAMS",
            "The path must name a file, not a folder.".to_string(),
        ));
        return;
    };
    let real_parent = match fs::canonicalize(&parent) {
        Ok(real) => real,
        Err(error) => {
            if is_not_found(&error) {
                rejected.push(reject(
                    p,
                    "NOT_FOUND",
                    "The destination folder does not exist. Create it first or pick an existing folder.".to_string(),
                ));
            } else {
                rejected.push(reject(
                    p,
                    "UNREADABLE",
                    format!("Cannot access the destination folder ({error})."),
                ));
            }
            return;
        }
    };
    if denied_system(&real_parent) || !inside_any(roots, &real_parent) {
        rejected.push(outside(p));
        return;
    }
    match fs::metadata(&real_parent) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            rejected.push(reject(
                p,
                "NOT_FOUND",
                "The destination folder is not a directory.".to_string(),
            ));
            return;
        }
        Err(_) => {
            rejected.push(reject(
                p,
                "UNREADABLE",
                "Cannot access the destination folder.".to_string(),
            ));
            return;
        }
    }
    let target = real_parent.join(&base);
    match fs::canonicalize(&target) {
        Ok(real) => {
            if denied_system(&real) || !inside_any(roots, &real) {
                rejected.push(outside(p));
                return;
            }
            match fs::metadata(&real) {
                Ok(metadata) if metadata.is_dir() => {
                    rejected.push(reject(
                        p,
                        "INVALID_PARAMS",
                        "The path is an existing folder, not a file.".to_string(),
                    ));
                }
                Ok(metadata) => {
                    resolved.push(resolved_entry(&lexical, &real, metadata.len(), true));
                }
                Err(error) => {
                    rejected.push(reject(
                        p,
                        "UNREADABLE",
                        format!("Cannot access that path ({error})."),
                    ));
                }
            }
        }
        Err(error) if is_not_found(&error) => {
            // A dangling symlink at the target is treated as an escape risk.
            if fs::symlink_metadata(&target).is_ok() {
                rejected.push(outside(p));
            } else {
                resolved.push(resolved_entry(&lexical, &target, 0, false));
            }
        }
        Err(error) => {
            rejected.push(reject(
                p,
                "UNREADABLE",
                format!("Cannot access that path ({error})."),
            ));
        }
    }
}

/// Shared core of `resolveMcpPaths` (`path-guard.ts`): per-path structured
/// rejections, never an existence oracle for paths outside the roots.
fn resolve_paths(
    policy_roots: &[PathBuf],
    paths: &[String],
    recursive: bool,
    write_mode: bool,
) -> McpFilesResolveResult {
    let roots = real_roots(policy_roots);
    let mut resolved: Vec<McpResolvedEntry> = Vec::new();
    let mut rejected: Vec<McpRejectedEntry> = Vec::new();
    let mut budget = MAX_EXPANDED_FILES;
    for raw in paths {
        if raw.contains('\0') {
            rejected.push(reject(
                raw,
                "INVALID_PARAMS",
                "The path contains a NUL byte.".to_string(),
            ));
            continue;
        }
        if !Path::new(raw).is_absolute() {
            rejected.push(reject(
                raw,
                "INVALID_PARAMS",
                "Pass an absolute path (it starts with / or a drive letter).".to_string(),
            ));
            continue;
        }
        if write_mode {
            resolve_write_entry(raw, &roots, &mut resolved, &mut rejected);
        } else {
            resolve_read_entry(raw, &roots, recursive, &mut budget, &mut resolved, &mut rejected);
        }
    }
    McpFilesResolveResult { resolved, rejected }
}

async fn resolve_files_impl(
    app: AppHandle,
    paths: Vec<String>,
    recursive: Option<bool>,
    mode: Option<String>,
) -> Result<McpFilesResolveResult, String> {
    // Electron validates the shape with zod (1..=500 paths, read|write)
    // and throws on mismatch; a Tauri `Err` is the equivalent rejection.
    if paths.is_empty() || paths.len() > MAX_PATHS {
        return Err(format!(
            "mcp_files_resolve: paths must contain between 1 and {MAX_PATHS} entries"
        ));
    }
    let write_mode = match mode.as_deref() {
        None | Some("read") => false,
        Some("write") => true,
        Some(other) => {
            return Err(format!(
                "mcp_files_resolve: mode must be \"read\" or \"write\", got \"{other}\""
            ));
        }
    };
    let roots = policy_roots(&app);
    let recursive = recursive == Some(true);
    blocking(move || Ok(resolve_paths(&roots, &paths, recursive, write_mode))).await
}

/// Shim-exact resolve command: `invoke("mcp_files_resolve", {paths, recursive?, mode?})`
/// (bridge `mcp.resolveFiles`). Returns `{resolved, rejected}`; validation
/// failures on the argument shape itself (empty/oversized `paths`, bad
/// `mode`) reject the invoke with `Err`, matching Electron's zod throw.
#[tauri::command]
pub async fn mcp_files_resolve(
    app: AppHandle,
    paths: Vec<String>,
    recursive: Option<bool>,
    mode: Option<String>,
) -> Result<McpFilesResolveResult, String> {
    resolve_files_impl(app, paths, recursive, mode).await
}

/// Alias of [`mcp_files_resolve`] under the T51 task-text name
/// (`invoke("mcp_files_resolve_files", {paths, recursive?, mode?})`).
/// Same signature and implementation; register it alongside the primary
/// name unless the bridge line is repointed (see module docs).
#[tauri::command]
pub async fn mcp_files_resolve_files(
    app: AppHandle,
    paths: Vec<String>,
    recursive: Option<bool>,
    mode: Option<String>,
) -> Result<McpFilesResolveResult, String> {
    resolve_files_impl(app, paths, recursive, mode).await
}

// ---------------------------------------------------------------------------
// mcp_files_place_output (Electron `placeOutput` in `main/mcp/place-output.ts`)
// ---------------------------------------------------------------------------

fn ext_lower(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Streamed SHA-256 of a file (Electron `sha256Of`); errors propagate.
fn sha256_of(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize())
}

fn place_output_inner(
    policy_roots: &[PathBuf],
    from: String,
    to: Option<String>,
    overwrite: bool,
    move_source: bool,
) -> Result<McpPlaceOutputResult, String> {
    // The source must be one of our own temp exports: directly in the OS
    // temp dir (its real path) with the export prefix.
    let source = match fs::canonicalize(&from) {
        Ok(source) => source,
        Err(_) => {
            return Ok(McpPlaceOutputResult::failure(
                "NOT_FOUND",
                "The exported file is missing.".to_string(),
            ));
        }
    };
    let temp_real = fs::canonicalize(env::temp_dir())
        .unwrap_or_else(|_| normalize_absolute(&env::temp_dir()));
    let is_own_export = source.parent() == Some(temp_real.as_path())
        && source
            .file_name()
            .map(|name| name.to_string_lossy().starts_with(EXPORT_TEMP_PREFIX))
            .unwrap_or(false);
    if !is_own_export {
        return Ok(McpPlaceOutputResult::failure(
            "INVALID_PARAMS",
            "The source is not an OpenReel export file.".to_string(),
        ));
    }
    match fs::metadata(&source) {
        Ok(metadata) if metadata.is_file() => {}
        _ => {
            return Ok(McpPlaceOutputResult::failure(
                "NOT_FOUND",
                "The exported file is missing.".to_string(),
            ));
        }
    }

    let Some(to) = to else {
        // Measure-only: report size + SHA-256 of the source, copy nothing.
        let size_bytes = fs::metadata(&source).map_err(|e| e.to_string())?.len();
        let sha256 = sha256_of(&source).map_err(|e| e.to_string())?;
        return Ok(McpPlaceOutputResult::Success {
            ok: true,
            path: source.display().to_string(),
            size_bytes,
            sha256,
        });
    };

    // The destination must carry the same extension as the rendered file,
    // so overwrite can only replace files of the export's own type.
    let source_ext = ext_lower(&source);
    if ext_lower(Path::new(&to)) != source_ext {
        let shown = if source_ext.is_empty() {
            "the export's extension".to_string()
        } else {
            format!(".{source_ext}")
        };
        return Ok(McpPlaceOutputResult::failure(
            "INVALID_PARAMS",
            format!("The destination must end in {shown} to match the rendered file."),
        ));
    }

    // Re-run the write-mode path guard in main (the enforcement point).
    let checked = resolve_paths(policy_roots, std::slice::from_ref(&to), false, true);
    if let Some(rejection) = checked.rejected.into_iter().next() {
        return Ok(McpPlaceOutputResult::failure(&rejection.code, rejection.message));
    }
    let Some(target) = checked.resolved.into_iter().next() else {
        return Ok(McpPlaceOutputResult::failure(
            "INVALID_PARAMS",
            "Invalid destination path.".to_string(),
        ));
    };
    if target.exists == Some(true) && !overwrite {
        return Ok(McpPlaceOutputResult::failure(
            "INVALID_PARAMS",
            format!(
                "A file already exists at {}. Pass overwrite:true to replace it.",
                target.path
            ),
        ));
    }

    // Atomic placement: copy to a staging sibling, then rename over the
    // target. On Windows `rename` may refuse an existing destination even
    // with overwrite, so fall back to remove-then-rename (the staging copy
    // keeps the bytes recoverable if the second rename fails).
    let staging = PathBuf::from(format!("{}.{}.part", target.real_path, uuid::Uuid::new_v4()));
    let target_real = PathBuf::from(&target.real_path);
    let placed = (|| -> io::Result<()> {
        fs::copy(&source, &staging)?;
        match fs::rename(&staging, &target_real) {
            Ok(()) => Ok(()),
            Err(error) => {
                if target_real.exists() {
                    fs::remove_file(&target_real)?;
                    fs::rename(&staging, &target_real)
                } else {
                    Err(error)
                }
            }
        }
    })();
    if let Err(error) = placed {
        let _ = fs::remove_file(&staging);
        let code = if error.kind() == io::ErrorKind::PermissionDenied {
            "UNREADABLE"
        } else {
            "UNSUPPORTED"
        };
        return Ok(McpPlaceOutputResult::failure(
            code,
            format!("Could not write the export to {} ({error}).", target.path),
        ));
    }

    let size_bytes = fs::metadata(&target_real)
        .map_err(|e| e.to_string())?
        .len();
    let sha256 = sha256_of(&target_real).map_err(|e| e.to_string())?;
    if move_source {
        let _ = fs::remove_file(&source);
    }
    Ok(McpPlaceOutputResult::Success {
        ok: true,
        path: target.path,
        size_bytes,
        sha256,
    })
}

/// Shim-exact place command: `invoke("mcp_files_place_output", {from, to?, overwrite?, move?})`
/// (bridge `mcp.placeOutput`, which also dual-sends the `move_` alias —
/// T257; the `move_` parameter's Tauri key is `move`, see module docs).
/// Domain failures come back as `{ok:false, code, message}` values like
/// Electron; only unexpected post-placement IO errors (stat/hash of a
/// file just written) reject.
#[tauri::command]
pub async fn mcp_files_place_output(
    app: AppHandle,
    from: String,
    to: Option<String>,
    overwrite: Option<bool>,
    move_: Option<bool>,
) -> Result<McpPlaceOutputResult, String> {
    let roots = policy_roots(&app);
    let overwrite = overwrite == Some(true);
    let move_source = move_ == Some(true);
    blocking(move || place_output_inner(&roots, from, to, overwrite, move_source)).await
}

// ---------------------------------------------------------------------------
// SHA-256 (std-only; no sha2 dependency in Cargo.toml). Same implementation
// as the one proven in `commands/ingest.rs` (FIPS 180-4, test vectors
// below): streaming update + hex finalize, large files stay out of memory.
// ---------------------------------------------------------------------------

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5a85,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3a54e446, 0x3a56e353, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 9])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h) =
            (state[0], state[1], state[2], state[3], state[4], state[5], state[6], state[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                Self::compress(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            Self::compress(&mut self.state, &data[..64]);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> String {
        let bit_len = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0u8]);
        }
        self.update(&bit_len.to_be_bytes());
        let mut out = String::with_capacity(64);
        for word in self.state {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }
}

// ---------------------------------------------------------------------------
// mcp_get_policy / mcp_set_policy / mcp_test_connection /
// mcp_get_client_status (T89; Electron `main/mcp/policy.ts` +
// `main/mcp/server.ts` `testMcpConnection` + `main/mcp/client-tracker.ts`)
// ---------------------------------------------------------------------------

/// Electron `McpPolicy` (`shared/onboarding.ts`): the persisted allowed
/// roots plus the six home-folder defaults (Settings > MCP "reset").
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPolicy {
    pub allowed_roots: Vec<String>,
    pub default_roots: Vec<String>,
}

/// `mcp_test_connection` result: Electron `testMcpConnection`
/// (`main/mcp/server.ts`) returns `{ok, message?, toolCount?}` from a REAL
/// loopback `tools/list` RPC; `port` (T89) is the live loopback port the
/// probe hit (0 when the server is not running).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpTestConnectionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<usize>,
    pub port: u16,
}

/// One tracked MCP client (Electron `McpClientInfo`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpClientInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub connected_at: u64,
    pub last_seen_at: u64,
}

/// Electron `McpClientStatus` (`shared/onboarding.ts` /
/// `main/mcp/client-tracker.ts`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpClientStatus {
    pub connected: bool,
    pub clients: Vec<McpClientInfo>,
    pub initialize_count: u64,
    /// Electron always serialises this (`null` when the server started
    /// fine); no skip, so the wire shape matches exactly.
    pub start_error: Option<String>,
}

fn policy_file_path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join(POLICY_FILE))
        .map_err(|err| err.to_string())
}

fn path_strings(roots: &[PathBuf]) -> Vec<String> {
    roots
        .iter()
        .map(|root| root.to_string_lossy().into_owned())
        .collect()
}

/// The `McpPolicy` view: [`policy_roots`] (persisted file, else the
/// defaults — Electron `McpPolicyStore::load` + `get`) plus the defaults.
fn policy_view(app: &AppHandle) -> McpPolicy {
    McpPolicy {
        allowed_roots: path_strings(&policy_roots(app)),
        default_roots: path_strings(&default_roots()),
    }
}

/// Electron `normalizeRoots(input, strict=true)` from
/// `McpPolicyStore::set`: blank entries are skipped, but a
/// NUL-containing or relative entry, or the filesystem root itself, is
/// an error (the Settings mutation rejects instead of silently
/// dropping the entry).
fn normalize_roots_strict(input: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut out: Vec<PathBuf> = Vec::new();
    for raw in input {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.contains('\0') || !Path::new(trimmed).is_absolute() {
            return Err(format!("Allowed root must be an absolute path: {trimmed}"));
        }
        let resolved = normalize_absolute(Path::new(trimmed));
        if resolved.parent().is_none() {
            return Err(
                "The filesystem root cannot be an allowed root. Choose a folder.".to_string(),
            );
        }
        if !out.contains(&resolved) {
            out.push(resolved);
        }
    }
    Ok(out)
}

/// Persisted policy document: `{v:1, allowedRoots:[...]}` pretty-printed,
/// exactly Electron `McpPolicyStore::set`'s `JSON.stringify(..., null, 2)`.
fn serialize_policy(roots: &[PathBuf]) -> String {
    let value = serde_json::json!({
        "v": POLICY_VERSION,
        "allowedRoots": path_strings(roots),
    });
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())
}

/// Atomic policy write (temp file in the same directory + rename, 0600
/// on unix), mirroring `McpPolicyStore::set` and `crate::mcp`'s
/// endpoint-file write.
fn write_policy_file(app: &AppHandle, roots: &[PathBuf]) -> Result<(), String> {
    let file = policy_file_path(app)?;
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            format!("mcp_set_policy: cannot create {}: {err}", parent.display())
        })?;
    }
    let tmp = PathBuf::from(format!("{}.{}.tmp", file.display(), std::process::id()));
    fs::write(&tmp, serialize_policy(roots)).map_err(|err| {
        format!("mcp_set_policy: cannot write {}: {err}", tmp.display())
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &file).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!(
            "mcp_set_policy: cannot rename {} to {}: {err}",
            tmp.display(),
            file.display()
        )
    })
}

/// `invoke("mcp_get_policy")` -> `{allowedRoots, defaultRoots}`
/// (bridge `mcp.getPolicy`; Electron `getMcpPolicy`).
#[tauri::command]
pub fn mcp_get_policy(app: AppHandle) -> McpPolicy {
    policy_view(&app)
}

/// `invoke("mcp_set_policy", {allowedRoots})` -> the new policy
/// (bridge `mcp.setPolicy`; Electron `setMcpPolicy`). Tauri flattens
/// the payload, so the parameter binds the JS key `allowedRoots`
/// directly. Strict-normalises (relative/root entries reject the
/// invoke, as the Electron zod + `normalizeRoots(strict)` throw),
/// writes the policy file atomically, and returns the persisted view.
/// Like Electron this REPLACES the root list (the Settings UI always
/// sends the full list); the only persisted fields are `v` +
/// `allowedRoots`, so replace and merge-into-file coincide.
#[tauri::command]
pub async fn mcp_set_policy(
    app: AppHandle,
    allowed_roots: Vec<String>,
) -> Result<McpPolicy, String> {
    let roots = normalize_roots_strict(&allowed_roots)?;
    let write_app = app.clone();
    blocking(move || write_policy_file(&write_app, &roots)).await?;
    Ok(policy_view(&app))
}

/// Pure half of the loopback probe: HTTP status + JSON-RPC `tools/list`
/// body -> tool count. Mirrors the response handling in Electron
/// `loopbackRpc` / `testMcpConnection` (`server.ts`).
fn parse_loopback_tools_response(text: &str) -> Result<usize, String> {
    let (head, body) = match text.split_once("\r\n\r\n") {
        Some((head, body)) => (head, body),
        None => (text, ""),
    };
    let status: u16 = head
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .nth(1)
        .and_then(|token| token.parse().ok())
        .unwrap_or(0);
    if status != 200 {
        return Err(format!("HTTP {status}: {body}"));
    }
    let value: Value = serde_json::from_str(body).map_err(|err| err.to_string())?;
    if let Some(message) = value
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
    {
        return Err(message.to_string());
    }
    Ok(value
        .get("result")
        .and_then(|result| result.get("tools"))
        .and_then(Value::as_array)
        .map(|tools| tools.len())
        .unwrap_or(0))
}

/// One real loopback `POST /mcp` `tools/list` against `crate::mcp`'s own
/// listener (Electron `loopbackRpc`): proves the socket accepts, the
/// bearer token matches, and the dispatch answers — then counts tools.
fn loopback_tools_count(port: u16, token: &str) -> Result<usize, String> {
    use std::io::{Read as _, Write as _};
    let mut stream =
        std::net::TcpStream::connect(("127.0.0.1", port)).map_err(|err| err.to_string())?;
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
    let body = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}";
    let request = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n{body}",
        crate::mcp::MCP_PROTOCOL_PATH,
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|err| err.to_string())?;
    let mut text = String::new();
    stream
        .read_to_string(&mut text)
        .map_err(|err| err.to_string())?;
    parse_loopback_tools_response(&text)
}

/// `invoke("mcp_test_connection")` -> `{ok, message?, toolCount?, port}`
/// (bridge `mcp.testConnection`; Electron `testMcpConnection`). Never
/// rejects for a down/broken server — like Electron it reports
/// `{ok:false, message}`. Server state comes from the public
/// `crate::mcp::mcp_get_status` (`{running, port, token, ...}`);
/// `crate::mcp`'s `STATE` itself stays private to `mcp.rs`. The probe
/// is a genuine `tools/list` RPC, so `ok:true` means the whole
/// authenticated dispatch path answered.
#[tauri::command]
pub async fn mcp_test_connection(app: AppHandle) -> Result<McpTestConnectionResult, String> {
    let status = crate::mcp::mcp_get_status(app);
    let running = status
        .get("running")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let port =
        u16::try_from(status.get("port").and_then(Value::as_u64).unwrap_or(0)).unwrap_or(0);
    if !running || port == 0 {
        return Ok(McpTestConnectionResult {
            ok: false,
            message: Some("MCP server is not running".to_string()),
            tool_count: None,
            port,
        });
    }
    let probe_port = port;
    let probe_token = status
        .get("token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let failed = |message: String| McpTestConnectionResult {
        ok: false,
        message: Some(message),
        tool_count: None,
        port,
    };
    Ok(
        match blocking(move || loopback_tools_count(probe_port, &probe_token)).await {
            Ok(Ok(tool_count)) => McpTestConnectionResult {
                ok: true,
                message: None,
                tool_count: Some(tool_count),
                port,
            },
            Ok(Err(message)) => failed(message),
            Err(message) => failed(message),
        },
    )
}

/// `invoke("mcp_get_client_status")` -> `{connected, clients,
/// initializeCount, startError}` (bridge `mcp.getClientStatus`;
/// Electron `getMcpClientStatus` in `client-tracker.ts`).
///
/// HONEST EMPTY for now: `crate::mcp` performs no client tracking (its
/// module docs list the Electron tracker as an intentional gap —
/// recording in the `initialize` dispatch needs an `mcp.rs` change,
/// outside this append). Reporting the exact Electron "nobody
/// connected" shape keeps the UI telling the truth ("Waiting for a
/// client…") instead of inventing a client the server never saw.
#[tauri::command]
pub fn mcp_get_client_status() -> McpClientStatus {
    McpClientStatus {
        connected: false,
        clients: Vec::new(),
        initialize_count: 0,
        start_error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(data: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(data);
        hasher.finalize()
    }

    #[test]
    fn sha256_vectors() {
        assert_eq!(
            digest(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // Chunked updates must match one-shot (streaming hash of a file).
        let mut hasher = Sha256::new();
        for chunk in b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq".chunks(7) {
            hasher.update(chunk);
        }
        assert_eq!(
            hasher.finalize(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn normalize_absolute_resolves_dot_components() {
        let base = env::temp_dir();
        let messy = base.join("a").join("..").join("b").join(".").join("c.mp4");
        assert_eq!(
            normalize_absolute(&messy),
            base.join("b").join("c.mp4")
        );
    }

    #[test]
    fn normalize_roots_drops_relative_root_and_duplicates() {
        let base = env::temp_dir();
        let root = base.join("media");
        let input = vec![
            "relative/path".to_string(),
            "   ".to_string(),
            root.display().to_string(),
            format!("{}{}media", base.display(), std::path::MAIN_SEPARATOR),
            "/".to_string(),
            "C:\\".to_string(),
        ];
        // "relative/path", blanks and the filesystem roots drop out; the
        // two spellings of the same folder dedupe to one entry.
        assert_eq!(normalize_roots(&input), vec![root]);
    }

    #[test]
    fn parse_policy_roots_requires_v1_and_array() {
        let base = env::temp_dir();
        let root = base.join("media");
        let text = format!(
            "{{\"v\":1,\"allowedRoots\":[{:?}]}}",
            root.display().to_string()
        );
        assert_eq!(parse_policy_roots(&text), Some(vec![root.clone()]));
        // Empty array is a valid deny-everything policy (Electron parity).
        assert_eq!(
            parse_policy_roots("{\"v\":1,\"allowedRoots\":[]}"),
            Some(vec![])
        );
        assert_eq!(parse_policy_roots("{\"v\":2,\"allowedRoots\":[]}"), None);
        assert_eq!(parse_policy_roots("{\"allowedRoots\":[]}"), None);
        assert_eq!(parse_policy_roots("not json"), None);
    }

    #[test]
    fn is_inside_matches_on_component_boundaries() {
        let base = env::temp_dir();
        let root = base.join("media");
        assert!(is_inside(&root, &root.join("clip.mp4")));
        assert!(is_inside(&root, &root));
        assert!(!is_inside(&root, &base.join("media-other").join("clip.mp4")));
        assert!(!is_inside(&root, &base));
    }

    #[test]
    fn normalize_roots_strict_rejects_relative_and_root() {
        let base = env::temp_dir();
        let root = base.join("media");
        let ok = normalize_roots_strict(&[
            "   ".to_string(),
            root.display().to_string(),
            format!("{}{}media", base.display(), std::path::MAIN_SEPARATOR),
        ])
        .unwrap();
        assert_eq!(ok, vec![root]);
        // Electron strict throw, verbatim message.
        assert_eq!(
            normalize_roots_strict(&["relative/path".to_string()]).unwrap_err(),
            "Allowed root must be an absolute path: relative/path"
        );
        // The filesystem root itself is rejected on every platform
        // (relative-spelling error on Windows, root error elsewhere).
        assert!(normalize_roots_strict(&["/".to_string()]).is_err());
    }

    #[test]
    fn serialize_policy_roundtrips_through_parse() {
        let base = env::temp_dir();
        let roots = vec![base.join("media"), base.join("footage")];
        assert_eq!(parse_policy_roots(&serialize_policy(&roots)), Some(roots));
        // Empty list stays the deny-everything policy (Electron parity).
        assert_eq!(parse_policy_roots(&serialize_policy(&[])), Some(vec![]));
    }

    #[test]
    fn parse_loopback_tools_response_counts_and_surfaces_errors() {
        let ok = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[{\"name\":\"a\"},{\"name\":\"b\"}]}}";
        assert_eq!(parse_loopback_tools_response(ok), Ok(2));
        let unauthorized = "HTTP/1.1 401 Unauthorized\r\n\r\n{\"error\":\"Unauthorized\"}";
        assert!(parse_loopback_tools_response(unauthorized)
            .unwrap_err()
            .starts_with("HTTP 401"));
        let rpc_error = "HTTP/1.1 200 OK\r\n\r\n{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32601,\"message\":\"Method not found: x\"}}";
        assert_eq!(
            parse_loopback_tools_response(rpc_error).unwrap_err(),
            "Method not found: x"
        );
    }

    #[test]
    fn client_status_is_the_honest_empty_electron_shape() {
        assert_eq!(
            serde_json::to_value(mcp_get_client_status()).unwrap(),
            serde_json::json!({
                "connected": false,
                "clients": [],
                "initializeCount": 0,
                "startError": null,
            })
        );
    }
}
