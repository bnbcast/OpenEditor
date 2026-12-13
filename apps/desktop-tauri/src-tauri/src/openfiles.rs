//! OS-opened files for the Tauri shell — Rust port of Electron's
//! file-association routing (`apps/desktop/src/shared/file-associations.ts`,
//! `apps/desktop/src/main/open-files.ts`, `apps/desktop/src/main/index.ts`).
//!
//! Frontend contract (Tauri shim):
//! - Listen for the event `"openfiles://opened"`; payload is `Vec<String>`
//!   of paths, e.g. `listen("openfiles://opened", e => ...)`. This is the
//!   event the frontend shim listens to (see [`OPENED_EVENT`]).
//! - Pull whatever arrived before the webview was listening with
//!   `invoke("openfiles_take_queued")`; it drains [`QUEUE`], returns the
//!   paths, and also emits the same batch (see the command's docs).
//!
//! Electron behaviour mirrored: files are queued before the renderer is
//! ready (`OpenFileRouter` holds them until `takePending()`), flags and
//! unknown types are ignored, quoted paths are unquoted, missing files
//! are dropped, and duplicates are only queued once.
//!
//! Extension gate: broader than Electron's OS-association list, per the
//! Tauri port spec. Electron's `classifyOpenFile` accepts only `.oreel`
//! as project and the caption list below as captions (its test asserts
//! `.mov`/`.json` give `null`). Here the gate also admits the loadable
//! project extensions used by `packages/agent/src/path-tools.ts` /
//! `apps/web/src/services/agent/path-import.ts` (`.oreel`/`.openreel`/
//! `.json`) and the media extensions the editor imports. The frontend
//! still re-derives the kind and the project parser / importer remains
//! the final arbiter (a random `.json` will fail to parse as a project).
//!
//! Integrator wiring (in `crate::run`, `src/lib.rs` — not done here):
//!
//! ```text
//! mod openfiles;
//! // add to the single generate_handler![...] list:
//! //   openfiles::openfiles_take_queued
//! ```
//!
//! Startup (first launch; Windows file association passes the path as
//! argv), e.g. in `.setup(|app| ...)`:
//!
//! ```text
//! let fresh = openfiles::enqueue(&openfiles::initial_argv_paths());
//! openfiles::emit_opened(app.handle(), &fresh); // event may be missed pre-listen; the queue/pull path covers it
//! ```
//!
//! Single-instance second launch — replace the placeholder callback body
//! in `lib.rs`. Callback signature (tauri-plugin-single-instance v2):
//! `|app: &tauri::AppHandle, argv: Vec<String>, cwd: String|`, where
//! `argv` is the *second* process's full argv (executable at `argv[0]`,
//! so skip it) and `cwd` is the second process's working directory —
//! relative paths must be resolved against it, as Electron did for
//! `second-instance`:
//!
//! ```text
//! .plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
//!     let raw: Vec<String> = argv.iter().skip(1).map(|p| {
//!         let path = std::path::Path::new(p);
//!         if path.is_absolute() {
//!             p.clone()
//!         } else {
//!             std::path::PathBuf::from(&cwd).join(path).to_string_lossy().into_owned()
//!         }
//!     }).collect();
//!     let fresh = openfiles::enqueue(&raw); // classify + exists + dedupe inside
//!     openfiles::emit_opened(app, &fresh);  // no-op when nothing fresh was queued
//!     // + focus/restore the existing "main" window when `fresh` is empty
//! }))
//! ```
//!
//! macOS `open-file` (Electron: fires before `ready`, hence queue-first)
//! has no separate Tauri event wired here; whatever platform hook the
//! integrator uses to receive those paths should call the same
//! `enqueue` + `emit_opened` pair. Also confirm the frontend capability
//! allows listening to events (`core:event:allow-listen`).

use std::path::Path;
use std::sync::Mutex;
use tauri::Emitter;

/// Event emitted with the opened paths (`Vec<String>`) whenever files
/// arrive after startup, and by the pull command. The frontend shim
/// listens to this name.
pub const OPENED_EVENT: &str = "openfiles://opened";

/// Loadable project extensions: [".oreel"] from Electron's
/// `file-associations.ts`, plus `.openreel`/`.json` from
/// `packages/agent/src/path-tools.ts` and
/// `apps/web/src/services/agent/path-import.ts`.
pub const PROJECT_EXTENSIONS: &[&str] = &[".oreel", ".openreel", ".json"];

/// Caption extensions from Electron's `file-associations.ts`
/// (`.srt .vtt .scc .mcc .stl .ttml .dfxp`), plus `.sbv`/`.itt`, which
/// the caption importer and media pickers accept
/// (`packages/core/src/captions/caption-import.ts`,
/// `apps/web/src/native/media-picker.ts`).
pub const CAPTION_EXTENSIONS: &[&str] = &[
    ".srt", ".vtt", ".scc", ".mcc", ".stl", ".ttml", ".dfxp", ".sbv", ".itt",
];

/// Video extensions from `apps/web/src/components/onboarding/ai/clips.ts`.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    ".mp4", ".m4v", ".mov", ".mkv", ".webm", ".avi", ".mxf", ".mts", ".m2ts", ".mpg", ".mpeg",
    ".3gp", ".wmv", ".flv", ".ogv",
];

/// Audio extensions from `apps/web/src/components/onboarding/ai/clips.ts`.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    ".mp3", ".wav", ".aac", ".m4a", ".flac", ".ogg", ".oga", ".opus", ".aif", ".aiff", ".wma",
];

/// Image extensions from `apps/web/src/components/onboarding/ai/clips.ts`.
pub const IMAGE_EXTENSIONS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".tif", ".tiff", ".heic", ".avif", ".svg",
];

/// Camera RAW extensions (`RAW_FILE_EXTENSIONS` in
/// `packages/core/src/raw/formats.ts`, offered by the media pickers).
/// Includes formats the editor rejects as unsupported on import; the
/// importer is the final arbiter.
pub const RAW_EXTENSIONS: &[&str] = &[
    ".dng", ".cr2", ".cr3", ".nef", ".nrw", ".arw", ".srf", ".sr2", ".raf", ".orf", ".rw2",
    ".raw", ".pef", ".srw", ".3fr", ".fff", ".iiq", ".braw", ".r3d", ".ari", ".arx",
];

/// Extra media-picker extension with no kind list of its own
/// (`.prproj` in `MEDIA_FILE_ACCEPT`, media-picker / AssetsPanel).
const PICKER_EXTRA_EXTENSIONS: &[&str] = &[".prproj"];

/// Files handed to us by the OS that the frontend has not pulled yet.
/// Queue-first, mirroring Electron's `OpenFileRouter.pending`: paths
/// arriving before the webview can listen are held here until
/// [`take_queued`] (via the pull command) drains them.
pub static QUEUE: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn lock_queue() -> std::sync::MutexGuard<'static, Vec<String>> {
    QUEUE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Extension of the basename, with leading dot, lowercased — mirroring
/// `extensionOf` in `file-associations.ts`: `""` when there is no dot
/// or the only dot leads the basename (`/x/.srt`). Both `/` and `\` are
/// treated as separators on every platform.
fn extension_of(path: &str) -> String {
    let base = path.rsplit(|c| c == '/' || c == '\\').next().unwrap_or("");
    match base.rfind('.') {
        Some(dot) if dot > 0 => base[dot..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// One argv/path entry as Electron's `extractOpenPaths` sees it: trimmed,
/// surrounding double quotes removed, empty entries and `--flags` dropped.
fn clean_arg(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed);
    if unquoted.is_empty() || unquoted.starts_with('-') {
        None
    } else {
        Some(unquoted.to_string())
    }
}

fn is_openable_extension(ext: &str) -> bool {
    PROJECT_EXTENSIONS.contains(&ext)
        || CAPTION_EXTENSIONS.contains(&ext)
        || VIDEO_EXTENSIONS.contains(&ext)
        || AUDIO_EXTENSIONS.contains(&ext)
        || IMAGE_EXTENSIONS.contains(&ext)
        || RAW_EXTENSIONS.contains(&ext)
        || PICKER_EXTRA_EXTENSIONS.contains(&ext)
}

/// The subset of `paths` the app can open: known project/caption/media
/// extensions (see the `*_EXTENSIONS` lists), flags and unknowns dropped,
/// duplicates removed, order preserved.
///
/// Pure extension gate like Electron's `classifyOpenFile`: it does not
/// touch the filesystem, does not absolutize relative paths, and returns
/// the cleaned (unquoted) strings as given. Existence filtering lives in
/// [`enqueue`] and [`initial_argv_paths`], as it did in Electron's
/// `extractOpenPaths` `exists` option.
pub fn classify(paths: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in paths {
        let Some(path) = clean_arg(raw) else {
            continue;
        };
        if !is_openable_extension(&extension_of(&path)) {
            continue;
        }
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// Queue `paths` for the frontend: classified, existing files only
/// (`Path::is_file`, so missing paths and directories are dropped),
/// skipping anything already queued. Returns the paths actually added,
/// for the caller to pass to [`emit_opened`]. Relative paths are kept
/// as given (resolved against this process's cwd by the filesystem
/// check); callers with another process's cwd (second-instance) should
/// absolutize first — see the module docs.
pub fn enqueue(paths: &[String]) -> Vec<String> {
    let mut guard = lock_queue();
    let mut fresh: Vec<String> = Vec::new();
    for path in classify(paths) {
        if !Path::new(&path).is_file() || guard.contains(&path) {
            continue;
        }
        guard.push(path.clone());
        fresh.push(path);
    }
    fresh
}

/// Drain the queue, returning everything queued so far in arrival order.
pub fn take_queued() -> Vec<String> {
    std::mem::take(&mut *lock_queue())
}

/// Emit `"openfiles://opened"` with `paths` to all frontend listeners.
/// Best-effort: an empty batch emits nothing (as Electron's router
/// returned early), and a delivery error is swallowed because the
/// queue/pull path ([`openfiles_take_queued`]) is the reliable channel
/// for anything emitted before a listener existed.
pub fn emit_opened<R: tauri::Runtime>(app: &tauri::AppHandle<R>, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    let _ = app.emit(OPENED_EVENT, paths.to_vec());
}

/// Frontend pull command: drains [`QUEUE`] and returns the paths, and —
/// per spec — also emits the same batch on `"openfiles://opened"`.
/// The shim must therefore treat the return value and the event payload
/// as one batch (handle once / dedupe by path), not as two deliveries.
#[tauri::command]
pub fn openfiles_take_queued(app: tauri::AppHandle) -> Vec<String> {
    let paths = take_queued();
    emit_opened(&app, &paths);
    paths
}

/// Paths from this process's own command line (`std::env::args().skip(1)`,
/// so argv[0], the executable, is skipped): flags dropped, only
/// classifiable extensions, and only files that exist. This is how a
/// Windows file-association launch (`OpenEditor.exe "C:\film.oreel"`)
/// reaches us on the first launch.
pub fn initial_argv_paths() -> Vec<String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    classify(&argv)
        .into_iter()
        .filter(|p| Path::new(p).is_file())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn classify_keeps_project_caption_and_media_case_insensitively() {
        assert_eq!(
            classify(&v(&[
                "/a/My Film.OREEL",
                "C:\\clips\\Cap.SRT",
                "/x/a.mov",
                "/x/b.openreel",
                "/x/c.json",
                "/x/d.mp4",
                "/x/e.mp3",
                "/x/f.png",
                "/x/g.dng",
            ])),
            v(&[
                "/a/My Film.OREEL",
                "C:\\clips\\Cap.SRT",
                "/x/a.mov",
                "/x/b.openreel",
                "/x/c.json",
                "/x/d.mp4",
                "/x/e.mp3",
                "/x/f.png",
                "/x/g.dng",
            ])
        );
    }

    #[test]
    fn classify_drops_flags_unknowns_hidden_and_duplicate_entries() {
        assert_eq!(
            classify(&v(&[
                "--user-data-dir=/tmp/x",
                "",
                "/x/.srt",
                "/x/noext",
                "/x/a.txt",
                "\"/x/quoted one.srt\"",
                "/x/quoted one.srt",
            ])),
            v(&["/x/quoted one.srt"])
        );
    }
}
