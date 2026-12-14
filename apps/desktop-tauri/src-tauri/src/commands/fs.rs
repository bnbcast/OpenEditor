//! Filesystem + native-dialog commands for the Tauri desktop app.
//!
//! Mirrors the Electron surface in `apps/desktop/src/preload/index.ts`
//! (`openreel.fs.*`, lines 58-85) and its main-process implementation in
//! `apps/desktop/src/main/ipc/fs.ts`, plus the dialog pickers registered in
//! `main/ipc/onboarding.ts` (`fsPickFiles` / `fsPickProject`) and the zod
//! shapes in `src/shared/ipc-contract.ts` / `src/shared/onboarding.ts`.
//! A JS shim (integration step, not this file) maps `window.openreel.fs.*`
//! calls onto `invoke(<command>, { ...camelCaseArgs })`; Tauri maps those
//! camelCase keys onto the snake_case Rust parameters below automatically.
//!
//! Integration (done by the main agent, NOT here — this file registers
//! nothing):
//!   * depend on `tauri-plugin-dialog` and register it in `lib.rs`
//!     (`.plugin(tauri_plugin_dialog::init())`) — `DialogExt` panics without it;
//!   * add every name in [`FS_COMMANDS`] to `tauri::generate_handler![...]`.
//!
//! Preload -> command mapping (return shapes identical unless noted):
//!   showSaveDialog({defaultPath,filters}) -> string|null
//!       => `fs_save_dialog`
//!   showOpenDialog({filters}) -> string|null
//!       => `fs_show_open_dialog` (exact), also served by `fs_open_dialog`
//!   pickFiles({title?,kinds?,multiple?}) -> {canceled,paths}
//!       => `fs_pick_files` (extension table ported verbatim)
//!   pickProject() -> string|null  => `fs_pick_project` (title is hard-coded
//!       English; Electron localises it via `nativeT` — pass `title` through
//!       `fs_open_dialog` if localisation is wired up in Rust later)
//!   readFile(path) -> string (utf8, lossy)      => `fs_read_file_text`
//!   readFileBytes(path) -> ArrayBuffer          => `fs_read_file_bytes`
//!       (task-name alias `fs_read_file` returns the same bytes)
//!   writeFile(path, data: string) -> void, atomic tmp+fsync+rename
//!       => `fs_write_file_text`; bytes variant => `fs_write_file`
//!       (task shape: `path` + `bytes: Vec<u8>`)
//!   openWrite/writeChunk/closeWrite/abortWrite  => `fs_open_write`,
//!       `fs_write_chunk`, `fs_close_write`, `fs_abort_write`
//!       (`.part` staging + fsync + rename, as `FileWriterRegistry`)
//!   revealInFolder(path) -> void
//!       => `fs_reveal_in_folder` (task-name alias `fs_show_item_in_folder`)
//!   tempFilePath(ext, persist?) -> string       => `fs_temp_file_path`
//!   releaseTemp(path) -> boolean                => `fs_release_temp`
//!   lockProject / unlockProject                 => `fs_lock_project` /
//!       `fs_unlock_project` (appended at EOF, lock-file parity; see there)
//!   pathForFile(file) -> string (synchronous)   => GAP, see below
//!
//! Gaps (deliberately not faked here):
//!   * `lockProject`/`unlockProject` (T85, appended at EOF): lock-file
//!     parity with Electron `main/project-lock.ts` (`.<name>.lock` sibling,
//!     exclusive create, stale takeover, 5 s heartbeat thread, ownership-
//!     checked unlock), owner = `${instanceId}:${window label}`. Integrator
//!     must add both names to `FS_COMMANDS` and the `lib.rs` handler, and
//!     wire window navigation/destroy to `fs_release_locks_for_window`.
//!     Electron's `noteOpenProjectFile` / `restoreBundledRenderCache` side
//!     effects in the `main/index.ts` lock/unlock handlers are NOT ported
//!     (MCP/render-cache modules). Returns
//!     `{status:"acquired"|"held"|"unsupported"}` / `boolean` per
//!     `apps/web/src/types/global.d.ts`.
//!   * `pathForFile`: Electron `webUtils.getPathForFile` is synchronous and
//!     has no Tauri equivalent. Dropped/picked files must come through the
//!     dialog commands here (or Tauri drag-drop event paths) in the shim.
//!   * `temp-dir.ts` hardening (ownership/symlink checks on the shared
//!     `openreel-temp` dir, stale sweep): only the `0700` mkdir (unix) is
//!     ported; integrator should port `resolveTempDir`/`sweepStaleTemp` if
//!     multi-user temp-dir attacks are in scope. The stale `.<uuid>.tmp`
//!     sweep after writes is likewise not ported (no correctness impact).
//!
//! Threat model: NO path allowlist, by parity with the Electron build. The
//! preload bridge hands the renderer unrestricted `fs.*` over user-chosen
//! paths, i.e. the renderer is already trusted local code — a renderer
//! compromise has full filesystem access in the Electron app today, and
//! this module does not pretend otherwise. Security therefore rests on the
//! webview never loading remote/untrusted content (CSP, `app://` only) and
//! on keeping the renderer a first-party bundle. Note the task-required
//! `fs_stat`/`fs_readdir`/`fs_mkdir`/`fs_remove`/`fs_rename`/`fs_copy_file`
//! go *beyond* the Electron preload `fs` surface (Electron only uses those
//! ops internally in main), so they widen renderer power: acceptable under
//! the same trusted-renderer assumption, but the integrator should confirm
//! the shim does not expose them to any less-trusted context. (The MCP
//! allowed-roots policy is a separate module and is not reused here.)
//!
//! Large-file caveat: `fs_read_file{,_bytes}` and `fs_write_file{,_text}`
//! move the whole file through one IPC call (in-memory `Vec<u8>` plus a
//! serialisation copy). Fine for project JSON, captions, sidecars, small
//! samples; wrong for media exports — those must use the positioned
//! `fs_open_write`/`fs_write_chunk` pipeline (or streaming commands in
//! their own modules), exactly as the Electron renderer does.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri_plugin_dialog::DialogExt;

/// Every command defined in this file, for the integrator's
/// `generate_handler!` list. Nothing is registered from here.
#[allow(dead_code)]
pub const FS_COMMANDS: &[&str] = &[
    "fs_open_dialog",
    "fs_save_dialog",
    "fs_show_open_dialog",
    "fs_pick_files",
    "fs_pick_project",
    "fs_read_file",
    "fs_read_file_bytes",
    "fs_read_file_text",
    "fs_write_file",
    "fs_write_file_text",
    "fs_stat",
    "fs_readdir",
    "fs_mkdir",
    "fs_remove",
    "fs_rename",
    "fs_exists",
    "fs_temp_dir",
    "fs_temp_file_path",
    "fs_release_temp",
    "fs_copy_file",
    "fs_show_item_in_folder",
    "fs_reveal_in_folder",
    "fs_open_write",
    "fs_write_chunk",
    "fs_close_write",
    "fs_abort_write",
];

/// Command error type: plain `String` (serialises as the rejected invoke
/// message, like an Electron `Error` message). `io::Error` cannot implement
/// `From` for the foreign `String` type, so `IoString` provides the
/// `From<io::Error>`-equivalent conversion the task asks for.
pub type FsResult<T> = Result<T, String>;

trait IoString<T> {
    fn io(self) -> FsResult<T>;
}

impl<T> IoString<T> for io::Result<T> {
    fn io(self) -> FsResult<T> {
        self.map_err(|e| e.to_string())
    }
}

/// Run blocking std::fs / dialog work off the async runtime threads.
/// `blocking_*` dialog calls must not run on the main thread (they recv on
/// a channel fed from it), and sync file IO would stall a runtime worker,
/// so everything except trivial stat/exists goes through here.
async fn blocking<T, F>(f: F) -> FsResult<T>
where
    F: FnOnce() -> FsResult<T> + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

// ---------------------------------------------------------------------------
// Shared shapes (field names serialize camelCase to match the JS objects)
// ---------------------------------------------------------------------------

/// Electron dialog filter: `{ name, extensions: ["mp4", ...] }`
/// (`saveDialogArgsSchema` / `openDialogArgsSchema` in ipc-contract.ts).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DialogFilter {
    pub name: String,
    #[serde(default)]
    pub extensions: Vec<String>,
}

/// `{ canceled, paths }` — the `PickFilesResult` return of Electron
/// `fs.pickFiles`; `fs_open_dialog` returns the same shape so a single-file
/// caller reads `paths[0]` (or `null` when `canceled`), covering
/// `showOpenDialog`'s `string | null` contract without losing extra picks.
#[derive(Debug, Clone, Serialize)]
pub struct PickFilesResult {
    pub canceled: bool,
    pub paths: Vec<String>,
}

#[allow(dead_code)]
pub type OpenDialogResult = PickFilesResult;

/// `fs_stat` result. No Electron preload equivalent (the closest is
/// ingest's per-path `{ exists, size }` map); `sizeBytes` follows the
/// naming used by the MCP file tools (`sizeBytes` in onboarding.ts).
/// A missing path is an `Err`, not `exists: false` — use `fs_exists`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsStat {
    pub path: String,
    pub size_bytes: u64,
    pub is_file: bool,
    pub is_directory: bool,
    pub is_symlink: bool,
    pub modified_ms: Option<f64>,
    pub created_ms: Option<f64>,
    pub accessed_ms: Option<f64>,
}

/// One `fs_readdir` row. `sizeBytes` is `null` for non-files (and for
/// symlinks, whose `DirEntry::metadata` length would be the link's).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsDirEntry {
    pub name: String,
    pub path: String,
    pub is_file: bool,
    pub is_directory: bool,
    pub is_symlink: bool,
    pub size_bytes: Option<u64>,
}

// ---------------------------------------------------------------------------
// Dialogs
// ---------------------------------------------------------------------------

fn file_path_to_string(p: tauri_plugin_dialog::FilePath) -> FsResult<String> {
    let path = p.into_path().map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

/// Apply the shared builder options. `default_path` is a full file path in
/// Electron; split it into directory + file name for the Tauri/rfd builder.
/// Extensions are de-dotted ("mp4" and ".mp4" both work); a lone "*"
/// filter means "all files" and is skipped, as rfd has no match-all filter.
fn apply_dialog_options<R: tauri::Runtime>(
    mut builder: tauri_plugin_dialog::FileDialogBuilder<R>,
    title: Option<&str>,
    default_path: Option<&str>,
    filters: &[DialogFilter],
) -> tauri_plugin_dialog::FileDialogBuilder<R> {
    if let Some(title) = title {
        builder = builder.set_title(title);
    }
    if let Some(default_path) = default_path.filter(|s| !s.is_empty()) {
        let p = Path::new(default_path);
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                builder = builder.set_directory(parent.to_path_buf());
            }
        }
        if let Some(name) = p.file_name() {
            builder = builder.set_file_name(name.to_string_lossy().into_owned());
        }
    }
    // Owned, de-dotted extensions so the &str slices borrowed by
    // `add_filter` outlive the call below.
    let cleaned: Vec<Vec<String>> = filters
        .iter()
        .map(|f| {
            f.extensions
                .iter()
                .map(|e| e.trim_start_matches('.').to_string())
                .collect()
        })
        .collect();
    for (filter, extensions) in filters.iter().zip(cleaned.iter()) {
        if extensions.len() == 1 && extensions[0] == "*" {
            continue;
        }
        let refs: Vec<&str> = extensions.iter().map(String::as_str).collect();
        builder = builder.add_filter(filter.name.clone(), &refs);
    }
    builder
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogMode {
    OpenFile,
    OpenFiles,
    OpenDirectory,
    OpenDirectories,
    SaveFile,
}

fn run_dialog_blocking(
    app: tauri::AppHandle,
    mode: DialogMode,
    title: Option<String>,
    default_path: Option<String>,
    filters: Vec<DialogFilter>,
) -> FsResult<PickFilesResult> {
    // Folder modes ignore filters/default file name on most platforms
    // (rfd folder picker takes only a starting directory).
    let wants_filters = !matches!(mode, DialogMode::OpenDirectory | DialogMode::OpenDirectories);
    let builder = apply_dialog_options(
        app.dialog().file(),
        title.as_deref(),
        default_path.as_deref(),
        if wants_filters { &filters } else { &[] },
    );
    match mode {
        DialogMode::SaveFile => match builder.blocking_save_file() {
            Some(p) => Ok(PickFilesResult {
                canceled: false,
                paths: vec![file_path_to_string(p)?],
            }),
            None => Ok(PickFilesResult {
                canceled: true,
                paths: Vec::new(),
            }),
        },
        DialogMode::OpenFile => match builder.blocking_pick_file() {
            Some(p) => Ok(PickFilesResult {
                canceled: false,
                paths: vec![file_path_to_string(p)?],
            }),
            None => Ok(PickFilesResult {
                canceled: true,
                paths: Vec::new(),
            }),
        },
        DialogMode::OpenFiles => match builder.blocking_pick_files() {
            Some(paths) => {
                let mut out = Vec::with_capacity(paths.len());
                for p in paths {
                    out.push(file_path_to_string(p)?);
                }
                Ok(PickFilesResult {
                    canceled: false,
                    paths: out,
                })
            }
            None => Ok(PickFilesResult {
                canceled: true,
                paths: Vec::new(),
            }),
        },
        DialogMode::OpenDirectory => match builder.blocking_pick_folder() {
            Some(p) => Ok(PickFilesResult {
                canceled: false,
                paths: vec![file_path_to_string(p)?],
            }),
            None => Ok(PickFilesResult {
                canceled: true,
                paths: Vec::new(),
            }),
        },
        DialogMode::OpenDirectories => match builder.blocking_pick_folders() {
            Some(paths) => {
                let mut out = Vec::with_capacity(paths.len());
                for p in paths {
                    out.push(file_path_to_string(p)?);
                }
                Ok(PickFilesResult {
                    canceled: false,
                    paths: out,
                })
            }
            None => Ok(PickFilesResult {
                canceled: true,
                paths: Vec::new(),
            }),
        },
    }
}

/// Electron `fs.showSaveDialog({ defaultPath, filters })` -> `string | null`.
/// `defaultPath` is optional here (Electron's zod required it); absent/empty
/// starts in the OS default directory.
#[tauri::command]
pub async fn fs_save_dialog(
    app: tauri::AppHandle,
    default_path: Option<String>,
    filters: Option<Vec<DialogFilter>>,
) -> FsResult<Option<String>> {
    let result = blocking(move || {
        run_dialog_blocking(
            app,
            DialogMode::SaveFile,
            None,
            default_path,
            filters.unwrap_or_default(),
        )
    })
    .await?;
    Ok(result.paths.into_iter().next())
}

/// Electron `fs.showOpenDialog({ filters })` -> first path or `null`.
#[tauri::command]
pub async fn fs_show_open_dialog(
    app: tauri::AppHandle,
    filters: Option<Vec<DialogFilter>>,
) -> FsResult<Option<String>> {
    let result = blocking(move || {
        run_dialog_blocking(
            app,
            DialogMode::OpenFile,
            None,
            None,
            filters.unwrap_or_default(),
        )
    })
    .await?;
    Ok(result.paths.into_iter().next())
}

/// Generic open dialog (task shape): `filters`/`title`/`defaultPath` pass
/// through, and the Electron `properties` vocabulary selects the mode —
/// `"openDirectory"` picks folders, `"multiSelections"` picks many files
/// (the `multiple`/`directories` booleans are sugar for the same thing).
/// `"createDirectory"`/`"openFile"` need no flag. Returns
/// `{ canceled, paths }`; single-file callers use `paths[0] ?? null`.
#[tauri::command]
pub async fn fs_open_dialog(
    app: tauri::AppHandle,
    filters: Option<Vec<DialogFilter>>,
    title: Option<String>,
    default_path: Option<String>,
    multiple: Option<bool>,
    directories: Option<bool>,
    properties: Option<Vec<String>>,
) -> FsResult<PickFilesResult> {
    let props = properties.unwrap_or_default();
    let has = |p: &str| props.iter().any(|x| x == p);
    let want_dir = directories == Some(true) || has("openDirectory");
    let want_multi = multiple == Some(true) || has("multiSelections");
    let mode = match (want_dir, want_multi) {
        (true, true) => DialogMode::OpenDirectories,
        (true, false) => DialogMode::OpenDirectory,
        (false, true) => DialogMode::OpenFiles,
        (false, false) => DialogMode::OpenFile,
    };
    blocking(move || {
        run_dialog_blocking(app, mode, title, default_path, filters.unwrap_or_default())
    })
    .await
}

/// Electron `fs.pickFiles({ title?, kinds?, multiple? })` from
/// onboarding.ts: media extension table and filter construction ported
/// verbatim (combined "Media" filter first, per-kind filters when more
/// than one kind; `multiple === false` => single, otherwise multi).
/// Unknown `kinds` values are an `Err` (zod enforced the enum at the IPC
/// boundary in Electron).
#[tauri::command]
pub async fn fs_pick_files(
    app: tauri::AppHandle,
    title: Option<String>,
    kinds: Option<Vec<String>>,
    multiple: Option<bool>,
) -> FsResult<PickFilesResult> {
    const VIDEO: &[&str] = &[
        "mp4", "mov", "m4v", "webm", "mkv", "avi", "mxf", "mpg", "mpeg", "ts", "mts", "m2ts",
        "wmv", "flv", "3gp",
    ];
    const AUDIO: &[&str] = &[
        "mp3", "wav", "aac", "m4a", "flac", "ogg", "opus", "aif", "aiff",
    ];
    const IMAGE: &[&str] = &[
        "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "heic", "avif",
    ];
    let kinds: Vec<String> = match kinds {
        Some(k) if !k.is_empty() => k,
        _ => vec!["video".to_string(), "audio".to_string(), "image".to_string()],
    };
    let mut all: Vec<String> = Vec::new();
    let mut filters: Vec<DialogFilter> = Vec::new();
    for kind in &kinds {
        let exts: &[&str] = match kind.as_str() {
            "video" => VIDEO,
            "audio" => AUDIO,
            "image" => IMAGE,
            other => return Err(format!("unknown media kind {other}")),
        };
        all.extend(exts.iter().map(|e| e.to_string()));
    }
    filters.push(DialogFilter {
        name: "Media".to_string(),
        extensions: all,
    });
    if kinds.len() > 1 {
        for kind in &kinds {
            let exts: &[&str] = match kind.as_str() {
                "video" => VIDEO,
                "audio" => AUDIO,
                _ => IMAGE,
            };
            let mut name = kind.clone();
            if let Some(first) = name.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            filters.push(DialogFilter {
                name,
                extensions: exts.iter().map(|e| e.to_string()).collect(),
            });
        }
    }
    let mode = if multiple == Some(false) {
        DialogMode::OpenFile
    } else {
        DialogMode::OpenFiles
    };
    blocking(move || run_dialog_blocking(app, mode, title, None, filters)).await
}

/// Electron `fs.pickProject()` -> `string | null`, filter
/// `{ name: "OpenReel Project", extensions: ["oreel", "json"] }`.
#[tauri::command]
pub async fn fs_pick_project(app: tauri::AppHandle) -> FsResult<Option<String>> {
    let filters = vec![DialogFilter {
        name: "OpenReel Project".to_string(),
        extensions: vec!["oreel".to_string(), "json".to_string()],
    }];
    let result = blocking(move || {
        run_dialog_blocking(
            app,
            DialogMode::OpenFile,
            Some("Open project".to_string()),
            None,
            filters,
        )
    })
    .await?;
    Ok(result.paths.into_iter().next())
}

// ---------------------------------------------------------------------------
// Read / write whole files
// ---------------------------------------------------------------------------

fn read_bytes_inner(path: &str) -> FsResult<Vec<u8>> {
    fs::read(path).io()
}

/// Electron `fs.readFileBytes(path)` -> `ArrayBuffer`. Whole file in
/// memory; see the large-file caveat in the module header.
#[tauri::command]
pub async fn fs_read_file_bytes(path: String) -> FsResult<Vec<u8>> {
    blocking(move || read_bytes_inner(&path)).await
}

/// Task-name byte read; identical to `fs_read_file_bytes`. (The preload
/// name `readFile` is the *text* variant — `fs_read_file_text` — so the
/// shim must not map `readFile` onto this command.)
#[tauri::command]
pub async fn fs_read_file(path: String) -> FsResult<Vec<u8>> {
    blocking(move || read_bytes_inner(&path)).await
}

/// Electron `fs.readFile(path)` -> utf8 string. Node decodes invalid
/// bytes lossily (U+FFFD); `from_utf8_lossy` matches that.
#[tauri::command]
pub async fn fs_read_file_text(path: String) -> FsResult<String> {
    blocking(move || {
        let bytes = read_bytes_inner(&path)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    })
    .await
}

fn is_permission_blocked(e: &io::Error) -> bool {
    // Electron falls back to an in-place write on EACCES/EPERM/EBUSY
    // (read-only parent dir, file held open by sync/antivirus on Windows).
    // EBUSY has no stable ErrorKind; also treat Windows sharing-violation
    // (32) and unix EACCES(13)/EPERM(1)/EBUSY(16) raw codes as blocked.
    e.kind() == io::ErrorKind::PermissionDenied
        || matches!(e.raw_os_error(), Some(1 | 13 | 16 | 32))
}

/// Electron `writeTextFile` core, generalised to bytes: write through
/// symlinks (canonicalise when the target exists), preserve the existing
/// file's unix mode, then tmp-file + fsync + rename so a crash leaves the
/// old file or the new file, whole. On permission failure, retry in place
/// (Electron parity); other errors propagate with the tmp file removed.
#[allow(unused_variables)] // `mode` is only consumed under cfg(unix)
fn write_atomic_inner(dest: &Path, bytes: &[u8]) -> FsResult<()> {
    let (real_dest, mode): (PathBuf, Option<u32>) = match fs::canonicalize(dest) {
        Ok(real) => {
            #[cfg(unix)]
            let mode = fs::metadata(&real).ok().map(|m| {
                use std::os::unix::fs::PermissionsExt;
                m.permissions().mode() & 0o7777
            });
            #[cfg(not(unix))]
            let mode: Option<u32> = None;
            (real, mode)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (dest.to_path_buf(), None),
        Err(e) => return Err(e.to_string()),
    };
    let tmp = PathBuf::from(format!("{}.{}.tmp", real_dest.display(), uuid_like()));
    let attempt = (|| -> io::Result<()> {
        let mut fh = File::create(&tmp)?;
        fh.write_all(bytes)?;
        fh.sync_all()?;
        drop(fh);
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))?;
        }
        fs::rename(&tmp, &real_dest)?;
        sync_directory(real_dest.parent().unwrap_or_else(|| Path::new(".")));
        Ok(())
    })();
    match attempt {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            if is_permission_blocked(&e) {
                fs::write(&real_dest, bytes).io()
            } else {
                Err(e.to_string())
            }
        }
    }
}

/// Flush a directory entry (the rename) to disk. Unsupported on Windows;
/// best effort elsewhere (some filesystems refuse fsync on a directory).
fn sync_directory(dir: &Path) {
    #[cfg(windows)]
    let _ = dir;
    #[cfg(not(windows))]
    {
        if let Ok(fh) = File::open(dir) {
            let _ = fh.sync_all();
        }
    }
}

/// Electron `fs.writeFile(path, data: string)` (atomic, see inner fn).
#[tauri::command]
pub async fn fs_write_file_text(path: String, data: String) -> FsResult<()> {
    blocking(move || write_atomic_inner(Path::new(&path), data.as_bytes())).await
}

/// Task shape: `fs_write_file(path, bytes)` — binary twin of
/// `fs_write_file_text`, same atomic write.
#[tauri::command]
pub async fn fs_write_file(path: String, bytes: Vec<u8>) -> FsResult<()> {
    blocking(move || write_atomic_inner(Path::new(&path), &bytes)).await
}

// ---------------------------------------------------------------------------
// Stat / list / mkdir / remove / rename / copy / exists (no preload twin;
// these replace direct Node `fs` use by main-process modules)
// ---------------------------------------------------------------------------

fn system_time_ms(t: io::Result<SystemTime>) -> Option<f64> {
    let t = t.ok()?;
    let d = t.duration_since(UNIX_EPOCH).ok()?;
    Some(d.as_secs_f64() * 1000.0)
}

/// Stat one path (follows symlinks, like Node `fs.stat`). Missing path
/// => `Err` (use `fs_exists` for the boolean probe).
#[tauri::command]
pub async fn fs_stat(path: String) -> FsResult<FsStat> {
    blocking(move || {
        let md = fs::metadata(&path).io()?;
        let symlink_md = fs::symlink_metadata(&path).io()?;
        Ok(FsStat {
            path: path.clone(),
            size_bytes: md.len(),
            is_file: md.is_file(),
            is_directory: md.is_dir(),
            is_symlink: symlink_md.file_type().is_symlink(),
            modified_ms: system_time_ms(md.modified()),
            created_ms: system_time_ms(md.created()),
            accessed_ms: system_time_ms(md.accessed()),
        })
    })
    .await
}

/// List one directory (non-recursive), sorted by name for determinism
/// (Node `fs.readdir` order is OS-dependent). Entry types do not follow
/// symlinks; `path` joins the caller's `path` argument with the entry name.
#[tauri::command]
pub async fn fs_readdir(path: String) -> FsResult<Vec<FsDirEntry>> {
    blocking(move || {
        let mut out = Vec::new();
        for entry in fs::read_dir(&path).io()? {
            let entry = entry.io()?;
            let ft = entry.file_type().io()?;
            let full = entry.path();
            out.push(FsDirEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                path: full.to_string_lossy().into_owned(),
                is_file: ft.is_file(),
                is_directory: ft.is_dir(),
                is_symlink: ft.is_symlink(),
                size_bytes: if ft.is_file() {
                    entry.metadata().ok().map(|m| m.len())
                } else {
                    None
                },
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    })
    .await
}

/// `mkdir` one path. `recursive` defaults to `true` (Node
/// `mkdir(..., { recursive: true })` is the codebase norm; absent => also
/// creates missing parents). Pass `recursive: false` for a single level.
#[tauri::command]
pub async fn fs_mkdir(path: String, recursive: Option<bool>) -> FsResult<()> {
    blocking(move || {
        if recursive.unwrap_or(true) {
            fs::create_dir_all(&path).io()
        } else {
            fs::create_dir(&path).io()
        }
    })
    .await
}

/// Remove a file, symlink (the link itself), or directory. Directories
/// need `recursive: true` (then `remove_dir_all`); a plain directory with
/// `recursive: false`/absent uses `remove_dir` and fails if non-empty.
/// `force: true` treats a missing path as success (Node `{force: true}`).
#[tauri::command]
pub async fn fs_remove(
    path: String,
    recursive: Option<bool>,
    force: Option<bool>,
) -> FsResult<()> {
    blocking(move || {
        let md = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if force == Some(true) && e.kind() == io::ErrorKind::NotFound => {
                return Ok(());
            }
            Err(e) => return Err(e.to_string()),
        };
        let ft = md.file_type();
        if ft.is_symlink() || !ft.is_dir() {
            fs::remove_file(&path).io()
        } else if recursive == Some(true) {
            fs::remove_dir_all(&path).io()
        } else {
            fs::remove_dir(&path).io()
        }
    })
    .await
}

/// Move/rename within (and, where the OS allows, across) filesystems:
/// plain `std::fs::rename`, same limits as Node `fs.rename` (cross-device
/// moves fail with EXDEV — callers needing those use `fs_copy_file`).
#[tauri::command]
pub async fn fs_rename(from_path: String, to_path: String) -> FsResult<()> {
    blocking(move || fs::rename(&from_path, &to_path).io()).await
}

/// Boolean existence probe (follows symlinks; a dangling symlink reports
/// `false`, matching the `stat(...).catch(() => null)` pattern in main).
/// Never errors.
#[tauri::command]
pub async fn fs_exists(path: String) -> bool {
    blocking(move || Ok(Path::new(&path).exists()))
        .await
        .unwrap_or(false)
}

/// `fs::copy` (streamed by std, copies unix permissions). Parent dir of
/// the destination must exist. Returns bytes copied.
#[tauri::command]
pub async fn fs_copy_file(from_path: String, to_path: String) -> FsResult<u64> {
    blocking(move || fs::copy(&from_path, &to_path).io()).await
}

// ---------------------------------------------------------------------------
// Temp paths (Electron `tempFilePath` / `releaseTemp` in ipc/fs.ts +
// main/temp-dir.ts; see the gap note in the module header)
// ---------------------------------------------------------------------------

fn sanitise_ext(ext: &str) -> String {
    // Port of `ext.replace(/[^a-zA-Z0-9]/g, "") || "bin"`.
    let cleaned: String = ext.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if cleaned.is_empty() {
        "bin".to_string()
    } else {
        cleaned
    }
}

/// UUID-shaped unique id from time + pid + counter (splitmix64 expansion),
/// formatted `8-4-4-4-12` so the names match the `.<uuid>.tmp` pattern the
/// Electron stale-tmp sweep recognises. Swap in the `uuid` crate at
/// integration time if it is already a dependency; uniqueness here relies
/// on the per-process counter, which is all temp-name generation needs.
fn uuid_like() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    fn splitmix(mut x: u64) -> u64 {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seed = nanos
        ^ (std::process::id() as u64).rotate_left(32)
        ^ COUNTER.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let (mut a, mut b) = (splitmix(seed), splitmix(seed ^ 0xA5A5_A5A5_A5A5_A5A5));
    // Fix the version nibble (hex char 12 = a's bits 12..16) and the
    // variant bits (hex char 16 = b's top nibble) to look like a v4 UUID.
    a = (a & !(0xFu64 << 12)) | (0x4u64 << 12);
    b = (b & !(0xCu64 << 60)) | (0x8u64 << 60);
    let hex = format!("{a:016x}{b:016x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn tracked_temp() -> &'static Mutex<HashSet<PathBuf>> {
    static TRACKED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    TRACKED.get_or_init(|| Mutex::new(HashSet::new()))
}

/// `<tmp>/openreel-temp`, created if needed (unix mode `0700`, like
/// Electron's `resolveTempDir` happy path — see the header gap note on the
/// ownership/symlink checks that are not ported).
fn app_temp_dir() -> FsResult<PathBuf> {
    let dir = std::env::temp_dir().join("openreel-temp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .io()?;
    }
    #[cfg(not(unix))]
    fs::create_dir_all(&dir).io()?;
    Ok(dir)
}

fn temp_file_path_inner(ext: &str, persist: bool) -> FsResult<String> {
    let ext = sanitise_ext(ext);
    if persist {
        // Handed to external clients that may read it after a restart, so
        // it stays out of the tracked dir wiped on quit (and untracked,
        // exactly as in Electron: `releaseTemp` on it returns false).
        let p = std::env::temp_dir().join(format!("openreel-export-{}.{ext}", uuid_like()));
        return Ok(p.to_string_lossy().into_owned());
    }
    let p = app_temp_dir()?.join(format!("openreel-mat-{}.{ext}", uuid_like()));
    tracked_temp()
        .lock()
        .map_err(|e| e.to_string())?
        .insert(p.clone());
    Ok(p.to_string_lossy().into_owned())
}

/// Electron `fs.tempFilePath(ext, persist?)`. Reserves the path and tracks
/// non-persist ones for `fs_release_temp`; does not create the file.
#[tauri::command]
pub async fn fs_temp_file_path(ext: String, persist: Option<bool>) -> FsResult<String> {
    blocking(move || temp_file_path_inner(&ext, persist == Some(true))).await
}

/// Electron `fs.releaseTemp(path)` -> boolean: deletes only paths this
/// process handed out via `fs_temp_file_path` (non-persist), `false` for
/// anything else. File-not-found after tracking still counts as released.
#[tauri::command]
pub async fn fs_release_temp(path: String) -> FsResult<bool> {
    blocking(move || {
        let was_tracked = tracked_temp()
            .lock()
            .map_err(|e| e.to_string())?
            .remove(Path::new(&path));
        if !was_tracked {
            return Ok(false);
        }
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(e) => Err(e.to_string()),
        }
    })
    .await
}

/// OS temp directory (`std::env::temp_dir()`, Node `os.tmpdir()`). Note
/// Electron's `appTempDir()` is `<tmp>/openreel-temp`; that dir is what
/// `fs_temp_file_path` uses internally, so the shim should call
/// `fs_temp_file_path` rather than joining paths onto this itself.
#[tauri::command]
pub async fn fs_temp_dir() -> String {
    std::env::temp_dir().to_string_lossy().into_owned()
}

// ---------------------------------------------------------------------------
// Reveal in folder (Electron `shell.showItemInFolder`)
// ---------------------------------------------------------------------------

fn show_item_inner(path: &str) -> FsResult<()> {
    #[cfg(windows)]
    {
        // explorer exits 1 even on success, so spawn without waiting and
        // without checking the status. "/select," selects the file inside
        // its folder instead of just opening the folder.
        Command::new("explorer")
            .arg("/select,")
            .arg(path)
            .spawn()
            .io()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .io()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // No xdg equivalent of /select; opening the parent folder is the
        // common approximation (file is not highlighted).
        let parent = Path::new(path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        Command::new("xdg-open")
            .arg(parent)
            .spawn()
            .io()?;
        Ok(())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = path;
        Err("show item in folder is unsupported on this platform".to_string())
    }
}

/// Task name: reveal `path` in the OS file manager (selecting the item
/// where the platform supports it).
#[tauri::command]
pub async fn fs_show_item_in_folder(path: String) -> FsResult<()> {
    blocking(move || show_item_inner(&path)).await
}

/// Electron `fs.revealInFolder(path)` — same behaviour, preload name.
#[tauri::command]
pub async fn fs_reveal_in_folder(path: String) -> FsResult<()> {
    blocking(move || show_item_inner(&path)).await
}

// ---------------------------------------------------------------------------
// Positioned writes for exports (Electron `FileWriterRegistry`:
// bytes go to `<path>.part`; close fsyncs and renames over `path`)
// ---------------------------------------------------------------------------

struct WriterEntry {
    dest: PathBuf,
    file: File,
}

fn writers() -> &'static Mutex<HashMap<String, WriterEntry>> {
    static WRITERS: OnceLock<Mutex<HashMap<String, WriterEntry>>> = OnceLock::new();
    WRITERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

fn write_at(file: &File, bytes: &[u8], position: u64) -> io::Result<()> {
    // Windows `FileExt` has no `write_at` (that is the Unix name); its
    // positioned-write equivalent is `seek_write`. The named method
    // mismatch is why the import below was unused and the call was E0599.
    // `seek_write` moves the file cursor on Windows, unlike Unix
    // `write_at`, but every write through this helper is at an absolute
    // position under the writers lock, so no caller observes the cursor.
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        return file.seek_write(bytes, position).map(|_| ());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        return file.write_at(bytes, position).map(|_| ());
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (file, bytes, position);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "positioned write is unsupported on this platform",
        ))
    }
}

/// Electron `fs.openWrite(path)` -> handleId. Creates/truncates
/// `<path>.part`; the real destination is untouched until close.
#[tauri::command]
pub async fn fs_open_write(path: String) -> FsResult<String> {
    blocking(move || {
        let dest = PathBuf::from(&path);
        let file = File::create(part_path(&dest)).io()?;
        let id = uuid_like();
        writers()
            .lock()
            .map_err(|e| e.to_string())?
            .insert(id.clone(), WriterEntry { dest, file });
        Ok(id)
    })
    .await
}

/// Electron `fs.writeChunk(handleId, data, position)` — positioned write
/// into the `.part` file (does not move any cursor). Unknown handle =>
/// `unknown write handle <id>`, Electron's exact message.
#[tauri::command]
pub async fn fs_write_chunk(
    handle_id: String,
    data: Vec<u8>,
    position: u64,
) -> FsResult<()> {
    blocking(move || {
        let guard = writers().lock().map_err(|e| e.to_string())?;
        let entry = guard
            .get(&handle_id)
            .ok_or_else(|| format!("unknown write handle {handle_id}"))?;
        write_at(&entry.file, &data, position).io()
    })
    .await
}

/// Electron `fs.closeWrite(handleId)`: fsync, close, rename `.part` over
/// the destination. Unknown handle is a no-op (Electron parity).
#[tauri::command]
pub async fn fs_close_write(handle_id: String) -> FsResult<()> {
    blocking(move || {
        let entry = {
            let mut guard = writers().lock().map_err(|e| e.to_string())?;
            guard.remove(&handle_id)
        };
        let Some(entry) = entry else {
            return Ok(());
        };
        let result = entry.file.sync_all().io().and_then(|()| {
            drop(entry.file);
            fs::rename(part_path(&entry.dest), &entry.dest).io()
        });
        result
    })
    .await
}

/// Electron `fs.abortWrite(handleId)`: close and delete the `.part` file,
/// leaving any existing destination untouched. Unknown handle is a no-op.
#[tauri::command]
pub async fn fs_abort_write(handle_id: String) -> FsResult<()> {
    blocking(move || {
        let entry = {
            let mut guard = writers().lock().map_err(|e| e.to_string())?;
            guard.remove(&handle_id)
        };
        let Some(entry) = entry else {
            return Ok(());
        };
        drop(entry.file);
        match fs::remove_file(part_path(&entry.dest)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    })
    .await
}

// ---------------------------------------------------------------------------
// Project locks (T85) — Electron `lockProject` / `unlockProject`
//
// Appended per task (no `lib.rs` edits here; integrator adds
// `fs_lock_project` / `fs_unlock_project` to `FS_COMMANDS` and the single
// `generate_handler!` list). File-based parity with Electron
// `apps/desktop/src/main/project-lock.ts` (`ProjectLocks`), registered in
// `main/index.ts` (owner = `${instanceId}:${webContentsId}`):
//
// * Lock file: `.<project-file-name>.lock` beside the project, JSON body
//   identical to Electron `LockInfo` (`owner`, `instanceId`, `pid`, `host`,
//   `user`, `startedAt`, `heartbeatAt`), written with exclusive create.
// * Owner here is `${instanceId}:${window label}`: the window label is
//   Tauri's injected `WebviewWindow` label (the docs/TAURI_MIGRATION.md
//   mapping for `event.sender.id`), i.e. server-derived, never trusted
//   from JS. `instanceId` is a per-process id (the `uuid_like` generator
//   above), so two processes conflict and `holder.sameApp` is true only
//   for another window of this process. The optional `project_id`
//   argument is a fallback owner suffix used only when the injected
//   label is empty (the window.rs `authoritative_label` pattern); the
//   current shim (`tauri-bridge.ts`) sends only `{ path }`.
// * A held lock whose owner differs is returned as `held` with the
//   Electron `LockHolder` shape. Stale locks are taken over: same host
//   and the pid is dead, or heartbeat older than 10 min (local) / 45 s
//   (remote); an unreadable lock younger than 2 s (crash mid-write in
//   flight) is `held` with a synthetic empty holder. Three attempts,
//   then `unsupported` with reason `lock contention`; a folder that
//   cannot hold the file is `unsupported` with the OS error code name
//   (the project still opens editable, as in Electron). Acquiring with
//   the same owner again is reentrant `acquired`.
// * Unlock is ownership-checked: only the recorded owner may release,
//   and the file is removed only if it still names that owner in this
//   process. Returns `false` otherwise; the atomic create/remove races
//   let exactly one competing opener win.
// * A detached thread rewrites held locks every 5 s (`heartbeatAt`),
//   standing down if a lock was taken over, and exits when nothing is
//   held — the `setInterval` heartbeat port (Electron unrefs its timer).
// * NOT ported: the `main/index.ts` handler side effects
//   (`noteOpenProjectFile`, `restoreBundledRenderCache`) and the
//   navigation/destroy auto-release hooks. For the latter the
//   integrator can call [`fs_release_locks_for_window`] from a window
//   destroyed/navigation hook in `lib.rs`, and
//   [`fs_release_all_project_locks_sync`] on quit, mirroring Electron's
//   `releaseOwner` / `releaseAllSync`.
//
// Return shapes mirror `OpenReelProjectLockResult` / `boolean` in
// `apps/web/src/types/global.d.ts`; neither command rejects for lock
// refusal (Electron returns a value, the renderer treats rejection the
// same way, but `unsupported`/`false` keeps parity without an Err).
// ---------------------------------------------------------------------------

/// Electron `HEARTBEAT_MS` (project-lock.ts).
pub const LOCK_HEARTBEAT_MS: i64 = 5_000;
/// Electron `REMOTE_STALE_MS`: heartbeat age that makes another
/// machine's lock stale.
pub const LOCK_REMOTE_STALE_MS: i64 = 45_000;
/// Electron `LOCAL_STALE_MS`: same-host heartbeat age (pid-reuse guard)
/// that makes a lock stale even when the pid is alive.
pub const LOCK_LOCAL_STALE_MS: i64 = 10 * 60_000;

/// `holder` of a `held` lock result — Electron `LockHolder`, fields
/// serialised camelCase (`heartbeatAt`, `sameApp`, `sameHost`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectLockHolder {
    pub pid: u32,
    pub host: String,
    pub user: String,
    pub since: i64,
    pub heartbeat_at: i64,
    pub same_app: bool,
    pub same_host: bool,
}

/// Electron `lockProject` return (`OpenReelProjectLockResult`):
/// `{status:"acquired"}` | `{status:"held",holder}` |
/// `{status:"unsupported",reason}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status")]
pub enum ProjectLockResult {
    #[serde(rename = "acquired")]
    Acquired,
    #[serde(rename = "held")]
    Held { holder: ProjectLockHolder },
    #[serde(rename = "unsupported")]
    Unsupported { reason: String },
}

/// On-disk `.lock` body (Electron `LockInfo`), serialised in this field
/// order with camelCase names (`instanceId`, `startedAt`, `heartbeatAt`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectLockInfo {
    owner: String,
    instance_id: String,
    pid: u32,
    host: String,
    user: String,
    started_at: i64,
    heartbeat_at: i64,
}

/// Per-process instance id (`ProjectLocks.instanceId` = randomUUID there).
fn lock_instance_id() -> &'static str {
    static INSTANCE_ID: OnceLock<String> = OnceLock::new();
    INSTANCE_ID.get_or_init(uuid_like).as_str()
}

/// `os.hostname()` equivalent, captured once: `COMPUTERNAME`/`HOSTNAME`
/// env, else the `hostname` command (present on Windows and unix).
fn lock_host() -> &'static str {
    static HOST: OnceLock<String> = OnceLock::new();
    HOST.get_or_init(|| {
        for key in ["COMPUTERNAME", "HOSTNAME"] {
            if let Ok(v) = std::env::var(key) {
                let v = v.trim().to_string();
                if !v.is_empty() {
                    return v;
                }
            }
        }
        Command::new("hostname")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_default()
    })
    .as_str()
}

/// `os.userInfo().username` equivalent, captured once: `USERNAME`/`USER`
/// env, else `whoami` with any `DOMAIN\` prefix stripped.
fn lock_user() -> &'static str {
    static USER: OnceLock<String> = OnceLock::new();
    USER.get_or_init(|| {
        for key in ["USERNAME", "USER"] {
            if let Ok(v) = std::env::var(key) {
                let v = v.trim().to_string();
                if !v.is_empty() {
                    return v;
                }
            }
        }
        let raw = Command::new("whoami")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        raw.rsplit('\\').next().unwrap_or("").to_string()
    })
    .as_str()
}

fn lock_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `${instanceId}:${window label}`; `project_id` is only the fallback
/// suffix when the injected label is empty (see section docs).
fn lock_owner(window_label: &str, project_id: Option<&str>) -> String {
    let suffix = if !window_label.trim().is_empty() {
        window_label.trim()
    } else {
        project_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("main")
    };
    format!("{}:{suffix}", lock_instance_id())
}

/// Electron `lockPathFor`: `.` + basename + `.lock` in the project's
/// (cwd-resolved) directory. `None` for an empty/unresolvable path.
fn lock_path_for(project_path: &str) -> Option<PathBuf> {
    if project_path.trim().is_empty() {
        return None;
    }
    let p = Path::new(project_path);
    let resolved = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(p)
    };
    let name = resolved.file_name()?.to_string_lossy().into_owned();
    Some(resolved.parent()?.join(format!(".{name}.lock")))
}

fn lock_info_for(owner: &str, started_at: i64) -> ProjectLockInfo {
    ProjectLockInfo {
        owner: owner.to_string(),
        instance_id: lock_instance_id().to_string(),
        pid: std::process::id(),
        host: lock_host().to_string(),
        user: lock_user().to_string(),
        started_at,
        heartbeat_at: lock_now_ms(),
    }
}

/// Serialises a lock body; this shape (strings/numbers) cannot fail.
fn lock_info_json(owner: &str, started_at: i64) -> String {
    serde_json::to_string(&lock_info_for(owner, started_at)).unwrap_or_default()
}

fn lock_holder_of(info: &ProjectLockInfo) -> ProjectLockHolder {
    ProjectLockHolder {
        pid: info.pid,
        host: info.host.clone(),
        user: info.user.clone(),
        since: info.started_at,
        heartbeat_at: info.heartbeat_at,
        same_app: info.instance_id == lock_instance_id(),
        same_host: info.host == lock_host(),
    }
}

/// Electron `parseLock`: `owner`/`instanceId`/`pid`/`host`/`heartbeatAt`
/// are required with the right types; `user` defaults to `""` and
/// `startedAt` to `heartbeatAt`.
fn lock_parse(text: &str) -> Option<ProjectLockInfo> {
    let raw: serde_json::Value = serde_json::from_str(text).ok()?;
    let owner = raw.get("owner")?.as_str()?.to_string();
    let instance_id = raw.get("instanceId")?.as_str()?.to_string();
    let pid_f = raw.get("pid")?.as_f64()?;
    if !pid_f.is_finite() || pid_f < 0.0 {
        return None;
    }
    let host = raw.get("host")?.as_str()?.to_string();
    let heartbeat_at = raw.get("heartbeatAt")?.as_f64()? as i64;
    let user = raw
        .get("user")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let started_at = raw
        .get("startedAt")
        .and_then(|v| v.as_f64())
        .map(|v| v as i64)
        .unwrap_or(heartbeat_at);
    Some(ProjectLockInfo {
        owner,
        instance_id,
        pid: pid_f as u32,
        host,
        user,
        started_at,
        heartbeat_at,
    })
}

fn lock_read(lock_path: &Path) -> Option<ProjectLockInfo> {
    match fs::read_to_string(lock_path) {
        Ok(text) => lock_parse(&text),
        Err(_) => None,
    }
}

/// Age of the lock file by mtime (negative when the mtime is in the
/// future, matching Electron's `now - mtimeMs`).
fn lock_file_age_ms(lock_path: &Path) -> Option<i64> {
    let modified = fs::metadata(lock_path).ok()?.modified().ok()?;
    Some(match SystemTime::now().duration_since(modified) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    })
}

/// Electron `isStale` for this process's host.
fn lock_is_stale(info: &ProjectLockInfo, now: i64) -> bool {
    let age = now - info.heartbeat_at;
    if info.host == lock_host() {
        !lock_pid_alive(info.pid) || age > LOCK_LOCAL_STALE_MS
    } else {
        age > LOCK_REMOTE_STALE_MS
    }
}

fn lock_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    lock_pid_alive_platform(pid)
}

#[cfg(unix)]
fn lock_pid_alive_platform(pid: u32) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: `kill(pid, 0)` is a pure existence probe; no ownership taken.
    if unsafe { kill(pid as i32, 0) } == 0 {
        return true;
    }
    // EPERM: exists but owned by someone else (Electron parity).
    io::Error::last_os_error().raw_os_error() == Some(1)
}

#[cfg(windows)]
fn lock_pid_alive_platform(pid: u32) -> bool {
    extern "system" {
        fn OpenProcess(
            desired_access: u32,
            inherit_handle: i32,
            process_id: u32,
        ) -> *mut std::ffi::c_void;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        fn GetLastError() -> u32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    // SAFETY: the returned handle is closed before returning; a null
    // handle is only inspected via `GetLastError`.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !handle.is_null() {
            CloseHandle(handle);
            return true;
        }
        // ERROR_ACCESS_DENIED: exists, owned by someone else (EPERM parity).
        GetLastError() == 5
    }
}

#[cfg(not(any(unix, windows)))]
fn lock_pid_alive_platform(_pid: u32) -> bool {
    // No probe available: assume alive, so only the 10 min heartbeat
    // staleness window can take the lock over.
    true
}

/// Electron reports the Node error `code` as the unsupported reason
/// (e.g. `ENOENT` for a missing folder); the renderer only branches on
/// `status`, so unmapped kinds fall back to the OS error text.
fn lock_reason(err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::NotFound => "ENOENT".to_string(),
        io::ErrorKind::PermissionDenied => "EACCES".to_string(),
        io::ErrorKind::AlreadyExists => "EEXIST".to_string(),
        io::ErrorKind::InvalidInput => "EINVAL".to_string(),
        _ => err.to_string(),
    }
}

struct HeldProjectLock {
    owner: String,
    started_at: i64,
}

/// lock path -> the lock this process holds (Electron `held` map).
fn held_project_locks() -> &'static Mutex<HashMap<PathBuf, HeldProjectLock>> {
    static HELD: OnceLock<Mutex<HashMap<PathBuf, HeldProjectLock>>> = OnceLock::new();
    HELD.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_heartbeat_running() -> &'static std::sync::atomic::AtomicBool {
    static RUNNING: OnceLock<std::sync::atomic::AtomicBool> = OnceLock::new();
    RUNNING.get_or_init(|| std::sync::atomic::AtomicBool::new(false))
}

/// Remove the lock file only if it still names `owner` in this process
/// (Electron `removeIfMine`).
fn lock_remove_if_mine(lock_path: &Path, owner: &str) {
    if let Some(info) = lock_read(lock_path) {
        if info.owner == owner && info.instance_id == lock_instance_id() {
            let _ = fs::remove_file(lock_path);
        }
    }
}

/// Electron `ProjectLocks.acquire` (see section docs). Never fails:
/// refusal is a value, not an `Err`.
fn lock_acquire_inner(project_path: &str, owner: &str) -> ProjectLockResult {
    let Some(lock_path) = lock_path_for(project_path) else {
        return ProjectLockResult::Unsupported {
            reason: "EINVAL".to_string(),
        };
    };
    // Same-process shortcut: reentrant for the same owner, `held` for a
    // different window of this app (unless our record was deleted by hand).
    let mine_owner = {
        let guard = held_project_locks()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.get(&lock_path).map(|e| e.owner.clone())
    };
    if let Some(existing) = mine_owner {
        if existing == owner {
            return ProjectLockResult::Acquired;
        }
        match lock_read(&lock_path) {
            Some(info) => {
                return ProjectLockResult::Held {
                    holder: lock_holder_of(&info),
                }
            }
            None => {
                let mut guard = held_project_locks()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.remove(&lock_path);
            }
        }
    }
    for _attempt in 0..3 {
        let started_at = lock_now_ms();
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut fh) => {
                if let Err(e) = fh.write_all(lock_info_json(owner, started_at).as_bytes()) {
                    let _ = fs::remove_file(&lock_path);
                    return ProjectLockResult::Unsupported {
                        reason: lock_reason(&e),
                    };
                }
                held_project_locks()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        lock_path.clone(),
                        HeldProjectLock {
                            owner: owner.to_string(),
                            started_at,
                        },
                    );
                lock_start_heartbeat();
                return ProjectLockResult::Acquired;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return ProjectLockResult::Unsupported {
                    reason: lock_reason(&e),
                }
            }
        }
        // EEXIST: a live holder wins; a stale (or old unreadable) lock is
        // removed and retried, and the exclusive create lets exactly one
        // racing opener win.
        match lock_read(&lock_path) {
            Some(info) => {
                if !lock_is_stale(&info, lock_now_ms()) {
                    return ProjectLockResult::Held {
                        holder: lock_holder_of(&info),
                    };
                }
            }
            None => {
                if matches!(lock_file_age_ms(&lock_path), Some(age) if age < 2_000) {
                    let now = lock_now_ms();
                    return ProjectLockResult::Held {
                        holder: ProjectLockHolder {
                            pid: 0,
                            host: String::new(),
                            user: String::new(),
                            since: now,
                            heartbeat_at: now,
                            same_app: false,
                            same_host: false,
                        },
                    };
                }
            }
        }
        let _ = fs::remove_file(&lock_path);
    }
    ProjectLockResult::Unsupported {
        reason: "lock contention".to_string(),
    }
}

/// Electron `ProjectLocks.release`: `false` unless this process holds
/// the lock under exactly `owner`; the file is removed synchronously.
fn lock_release_inner(project_path: &str, owner: &str) -> bool {
    let Some(lock_path) = lock_path_for(project_path) else {
        return false;
    };
    {
        let mut guard = held_project_locks()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match guard.get(&lock_path) {
            Some(entry) if entry.owner == owner => {
                guard.remove(&lock_path);
            }
            _ => return false,
        }
    }
    lock_remove_if_mine(&lock_path, owner);
    true
}

/// Electron `releaseOwner` for a Tauri window label: release every lock
/// held by `${instanceId}:${window_label}`. For the integrator's
/// window destroyed/navigation hook (not wired in `lib.rs` here).
/// Returns how many locks were released.
#[allow(dead_code)]
pub fn fs_release_locks_for_window(window_label: &str) -> usize {
    let owner = lock_owner(window_label, None);
    let paths: Vec<PathBuf> = {
        let mut guard = held_project_locks()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let paths: Vec<PathBuf> = guard
            .iter()
            .filter(|(_, e)| e.owner == owner)
            .map(|(p, _)| p.clone())
            .collect();
        for p in &paths {
            guard.remove(p);
        }
        paths
    };
    for p in &paths {
        lock_remove_if_mine(p, &owner);
    }
    paths.len()
}

/// Electron `releaseAllSync` for process quit: remove every lock file
/// this process still owns. For the integrator's exit hook.
#[allow(dead_code)]
pub fn fs_release_all_project_locks_sync() {
    let entries: Vec<(PathBuf, String)> = {
        let mut guard = held_project_locks()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .drain()
            .map(|(p, e)| (p, e.owner))
            .collect::<Vec<_>>()
    };
    for (p, owner) in &entries {
        lock_remove_if_mine(p, owner);
    }
}

/// One heartbeat pass (Electron `beat`): refresh `heartbeatAt` for held
/// locks, standing down (dropping the held record) when a lock was
/// taken over; a lock deleted by hand is recreated, as in Electron.
fn lock_beat() {
    let snapshot: Vec<(PathBuf, String, i64)> = {
        let guard = held_project_locks()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .map(|(p, e)| (p.clone(), e.owner.clone(), e.started_at))
            .collect()
    };
    for (lock_path, owner, started_at) in snapshot {
        if let Some(info) = lock_read(&lock_path) {
            if info.owner != owner || info.instance_id != lock_instance_id() {
                let mut guard = held_project_locks()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let still_mine =
                    matches!(guard.get(&lock_path), Some(e) if e.owner == owner);
                if still_mine {
                    guard.remove(&lock_path);
                }
                continue;
            }
        }
        let _ = fs::write(&lock_path, lock_info_json(&owner, started_at));
    }
}

/// Start the single heartbeat thread if none is running (Electron
/// `startHeartbeat`); it exits by itself once nothing is held.
fn lock_start_heartbeat() {
    if lock_heartbeat_running().swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_millis(LOCK_HEARTBEAT_MS as u64));
        lock_beat();
        let any_held = !held_project_locks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        if any_held {
            continue;
        }
        lock_heartbeat_running().store(false, Ordering::SeqCst);
        // An acquire racing the exit above saw the slot taken and did
        // not spawn; re-check and reclaim the slot if work appeared.
        let any_now = !held_project_locks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        if !any_now {
            break;
        }
        if lock_heartbeat_running().swap(true, Ordering::SeqCst) {
            break; // another thread claimed the slot
        }
    });
}

/// Electron `fs.lockProject(path)`: take the project lock for the
/// calling window. The shim sends only `{ path }`; `project_id` is an
/// optional fallback owner suffix (see section docs) forwarded as
/// `projectId` by a future caller. Never rejects for lock refusal.
#[tauri::command]
pub async fn fs_lock_project(
    window: tauri::WebviewWindow,
    path: String,
    project_id: Option<String>,
) -> ProjectLockResult {
    let owner = lock_owner(window.label(), project_id.as_deref());
    blocking(move || Ok(lock_acquire_inner(&path, &owner)))
        .await
        .unwrap_or_else(|_| ProjectLockResult::Unsupported {
            reason: "ipc".to_string(),
        })
}

/// Electron `fs.unlockProject(path)`: release the calling window's lock
/// on `path`. Returns whether this window held it (ownership-checked).
#[tauri::command]
pub async fn fs_unlock_project(
    window: tauri::WebviewWindow,
    path: String,
    project_id: Option<String>,
) -> bool {
    let owner = lock_owner(window.label(), project_id.as_deref());
    blocking(move || Ok(lock_release_inner(&path, &owner)))
        .await
        .unwrap_or(false)
}

#[cfg(test)]
mod project_lock_tests {
    use super::*;

    fn temp_project() -> (PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("openreel-lock-test-{}", uuid_like()));
        fs::create_dir_all(&dir).unwrap();
        let project = dir.join("Film.oreel");
        fs::write(&project, "{}").unwrap();
        (dir, project.to_string_lossy().into_owned())
    }

    fn info(pid: u32, host: &str, heartbeat_at: i64) -> ProjectLockInfo {
        ProjectLockInfo {
            owner: "a:1".to_string(),
            instance_id: "a".to_string(),
            pid,
            host: host.to_string(),
            user: "me".to_string(),
            started_at: 0,
            heartbeat_at,
        }
    }

    #[test]
    fn lock_path_is_hidden_sibling() {
        let (_dir, project) = temp_project();
        let lock = lock_path_for(&project).unwrap();
        assert_eq!(
            lock.file_name().unwrap().to_string_lossy(),
            ".Film.oreel.lock"
        );
        assert_eq!(
            lock.parent().unwrap(),
            _dir.as_path()
        );
        let _ = fs::remove_dir_all(&_dir);
    }

    #[test]
    fn parse_lock_mirrors_electron_defaults_and_rejects() {
        let parsed = lock_parse(
            r#"{"owner":"a:1","instanceId":"a","pid":42,"host":"mac","heartbeatAt":1000}"#,
        )
        .unwrap();
        assert_eq!(parsed.user, "");
        assert_eq!(parsed.started_at, 1000);
        assert_eq!(parsed.pid, 42);
        assert!(lock_parse("{not json").is_none());
        assert!(lock_parse(r#"{"owner":"a:1"}"#).is_none());
    }

    #[test]
    fn stale_rules_match_electron() {
        let host = lock_host().to_string();
        let now = lock_now_ms();
        // Same host: dead pid is stale, live pid is not, ancient heartbeat is.
        assert!(lock_is_stale(&info(0, &host, now), now));
        assert!(!lock_is_stale(&info(std::process::id(), &host, now), now));
        assert!(lock_is_stale(
            &info(std::process::id(), &host, now - LOCK_LOCAL_STALE_MS - 1),
            now
        ));
        // Other host: only the heartbeat age matters.
        assert!(!lock_is_stale(&info(0, "other-host.invalid", now), now));
        assert!(lock_is_stale(
            &info(0, "other-host.invalid", now - LOCK_REMOTE_STALE_MS - 1),
            now
        ));
    }

    #[test]
    fn acquire_held_release_and_ownership() {
        let (dir, project) = temp_project();
        let a = "test-instance:window-a";
        let b = "test-instance:window-b";
        assert_eq!(lock_acquire_inner(&project, a), ProjectLockResult::Acquired);
        // Reentrant for the same owner.
        assert_eq!(lock_acquire_inner(&project, a), ProjectLockResult::Acquired);
        // Another window of this same process is refused as `held`.
        match lock_acquire_inner(&project, b) {
            ProjectLockResult::Held { holder } => {
                assert!(holder.same_app);
                assert_eq!(holder.pid, std::process::id());
            }
            other => panic!("expected held, got {other:?}"),
        }
        // The lock file is the Electron sibling with this process's body.
        let lock_path = lock_path_for(&project).unwrap();
        let body = fs::read_to_string(&lock_path).unwrap();
        let parsed = lock_parse(&body).unwrap();
        assert_eq!(parsed.owner, a);
        assert_eq!(parsed.instance_id, lock_instance_id());
        // A non-owner cannot unlock.
        assert!(!lock_release_inner(&project, b));
        assert!(lock_path.exists());
        assert!(lock_release_inner(&project, a));
        assert!(!lock_path.exists());
        // Now the second window can take it.
        assert_eq!(lock_acquire_inner(&project, b), ProjectLockResult::Acquired);
        assert!(lock_release_inner(&project, b));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsupported_when_folder_cannot_hold_lock() {
        let dir = std::env::temp_dir().join(format!("openreel-lock-test-{}", uuid_like()));
        let project = dir.join("missing-folder/x.oreel");
        let result = lock_acquire_inner(&project.to_string_lossy(), "test-instance:w");
        assert!(matches!(
            result,
            ProjectLockResult::Unsupported { .. }
        ));
    }

    #[test]
    fn corrupt_old_lock_is_taken_over() {
        let (dir, project) = temp_project();
        let lock_path = lock_path_for(&project).unwrap();
        fs::write(&lock_path, "{not json").unwrap();
        let fh = std::fs::OpenOptions::new()
            .write(true)
            .open(&lock_path)
            .unwrap();
        let old = SystemTime::now() - std::time::Duration::from_secs(60);
        fh.set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        drop(fh);
        assert_eq!(
            lock_acquire_inner(&project, "test-instance:takeover"),
            ProjectLockResult::Acquired
        );
        assert!(lock_release_inner(&project, "test-instance:takeover"));
        let _ = fs::remove_dir_all(&dir);
    }
}
