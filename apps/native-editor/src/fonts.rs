//! System CJK font loading for the native (egui) editor.
//!
//! egui's built-in fonts are Latin-oriented, so CJK text (notably the
//! `zh-CN` locale shipped in `packages/i18n`) can render as missing-glyph
//! ("tofu") boxes. This module registers one system CJK font with the
//! egui [`egui::Context`] as a *fallback* for both
//! [`egui::FontFamily::Proportional`] and
//! [`egui::FontFamily::Monospace`] — appended at the end of each family
//! list, so the built-in fonts stay primary and the system font only
//! supplies glyphs the built-ins lack (e.g. CJK file names shown in
//! monospace contexts; ASCII timecode is unaffected).
//!
//! # Candidate order
//!
//! [`candidate_font_paths`] returns, in order:
//!
//! 1. `$OPENREEL_FONT_PATH` ([`FONT_PATH_ENV`]), if set and non-blank —
//!    the explicit override always wins.
//! 2. User-installed fonts from [`user_fonts_dir`] (see
//!    [`user_font_paths`]): `.ttf`/`.otf`/`.ttc` files there, sorted
//!    by path. They rank *ahead* of the system guesses below —
//!    including a real system font found at a guessed path (e.g.
//!    `msyh.ttc` on Windows) — because only one font is ever loaded:
//!    the loader reads the first readable candidate and registers
//!    just that one font (see Loading), so ranking the system guesses
//!    first meant an installed user font could never take effect on
//!    a stock install (and a T2323 watcher reload re-registered the
//!    system font). Installing a font into the user directory is an
//!    explicit request to use it. Trade-off: the loader performs no
//!    glyph-coverage or validity check beyond "readable and
//!    non-empty", so a user file covering no CJK (or corrupt bytes in
//!    a font-named file, sorted first) shadows the system CJK guesses
//!    until it is removed or renamed.
//! 3. Platform guesses (`cfg`-gated lists, see `SYSTEM_FONT_PATHS`):
//!    - Windows: `C:\Windows\Fonts\msyh.ttc` (Microsoft YaHei),
//!      `msjh.ttc` (Microsoft JhengHei), `simsun.ttc`, `simhei.ttf`, and
//!      finally `seguiemj.ttf` (Segoe UI Emoji — emoji-only and no CJK
//!      glyphs, so it stays the final last-resort entry behind both
//!      the user fonts and the CJK guesses ahead of it).
//!    - macOS: `/System/Library/Fonts/PingFang.ttc`,
//!      `Hiragino Sans GB.ttc`, `STHeiti Medium.ttc`/`STHeiti Light.ttc`.
//!    - Linux: `NotoSansCJK-Regular.ttc` under the common distro
//!      locations (`opentype/noto`, `noto-cjk`, `truetype/noto`), then
//!      `NotoSerifCJK-Regular.ttc`, then WenQuanYi Micro Hei/Zen Hei.
//!    - Other platforms: no guesses (the env override and any user
//!      fonts still apply).
//!
//!    Duplicates (against the override, each other, or the system
//!    guesses) collapse to their first occurrence — so for an
//!    identical path the user-fonts occurrence now wins over the
//!    system-guess occurrence.
//!
//! # Loading
//!
//! [`load_fonts`] takes the first candidate that exists and can be read
//! (candidates whose read fails or that are empty are skipped), loads
//! its bytes with egui 0.29's `FontData::from_owned(Vec<u8>)` into a
//! fresh [`egui::FontDefinitions`] (face index 0 — the regular face of
//! `.ttc` collections such as YaHei/PingFang), appends
//! [`SYSTEM_FONT_NAME`] last to both the `Proportional` and
//! `Monospace` fallback lists, and applies it via
//! `Context::set_fonts`. Only the one font is loaded (no
//! per-script selection), so e.g. Hangul coverage on a Chinese-locale
//! Windows install depends on that single font's glyphs.
//!
//! The read and registration halves are also available separately:
//! [`load_font_bytes_from_candidates`] only reads (no `egui::Context`,
//! no status recording), [`register_font`] only registers already-read
//! bytes, and [`spawn_font_loader`] runs the read on a named
//! background thread for callers that register the bytes on arrival.
//!
//! # Availability vs loading
//!
//! [`available_system_fonts`], [`first_available_font`],
//! [`first_available_font_in`], and [`describe_font_candidates`] are
//! existence-level diagnostics only: a candidate counts when
//! `fs::metadata` reports a non-empty regular
//! file (`is_file() && len() > 0`, mirroring the empty-files-skipped
//! rule in loading). They perform no read, font parsing, or
//! [`egui::FontData`] construction. "Available" therefore does not
//! imply "loadable": [`try_load_fonts`] additionally reads the bytes
//! (`fs::read`, skipping unreadable files) and registers them via
//! `FontData::from_owned`, so a non-empty but corrupt / non-font file
//! (or one that becomes unreadable between the metadata check and the
//! read) can be listed as available yet fail or be skipped at load
//! time.
//!
//! # Font preview samples
//!
//! [`font_sample_text`] returns a preview string for a font path by
//! file-name heuristic only (no filesystem access): CJK candidates
//! ([`is_cjk_font_candidate`]) get `FONT_SAMPLE_CJK`, emoji fonts
//! (`seguiemj`/`emoji` in the file name) get `FONT_SAMPLE_EMOJI`, and
//! everything else gets `FONT_SAMPLE_LATIN`.
//!
//! # Font file size label
//!
//! [`font_file_size_label`] returns a font file's metadata length
//! formatted via `crate::project_io::format_file_size` (the shared,
//! `pub`, 1024-based B/KiB/MiB/GiB formatter — reused by delegation
//! here rather than duplicated), or exactly `"unknown size"` on any
//! metadata error, mirroring `project_io::project_file_size_label`.
//! No file contents are read.
//!
//! # Font magic (sfnt) validation
//!
//! [`font_magic_kind`] classifies the first four bytes of a font file
//! against the exact sfnt magic set (`00 01 00 00`, `OTTO`, `ttcf`,
//! and the legacy `true`/`typ1` tags). [`validate_font_file`] reads
//! just those four bytes from a path and returns the kind, or an
//! error naming the path (unreadable, shorter than four bytes, or an
//! unknown magic — reported as lowercase hex);
//! [`has_valid_font_magic`] is the boolean form. This is an opt-in
//! header check only: no font parsing beyond the magic, and the
//! install/load paths are unchanged (see "Install / user fonts"
//! below — [`install_font_file`] still performs no content
//! validation).
//!
//! # Load status
//!
//! Every [`try_load_fonts`] call records its *final* outcome in a
//! process-wide [`FontLoadStatus`], readable via
//! [`last_font_load_status`]: on success `attempted` and `registered`
//! are `true` and `loaded_path` is the registered path; when no
//! candidate exists or can be read, `attempted` is `true` with
//! `registered == false` and `loaded_path == None`. Candidates that
//! fail to read (or are empty) are skipped exactly as before and are
//! not recorded individually — only the final outcome is. Before any
//! call the status is the default (`attempted == false`).
//! [`load_fonts`] delegates to [`try_load_fonts`], so it inherits this
//! recording. A direct [`register_font`] call likewise records at
//! registration time (success for non-empty bytes, failure for empty
//! bytes), which is the registration point of the async path.
//!
//! Async note (T934/T1651): the read half
//! ([`load_font_bytes_from_candidates`] / [`spawn_font_loader`])
//! records nothing — neither when the background read starts nor per
//! candidate read. Recording happens at registration time, exactly
//! once per logical attempt: by [`register_font`] once bytes are
//! handed to `Context::set_fonts` (or rejected as empty), and by
//! [`try_load_fonts`] for its no-candidate failure outcome. An async
//! arrival with no font at all (`None` / disconnected channel)
//! performs no registration; the consumer wiring it records that
//! outcome via [`record_font_load_failed`], which snapshots exactly
//! the same failure status as [`try_load_fonts`]' no-candidate path.
//!
//! # Install / user fonts (MIGRATION 3.17.5, partial)
//!
//! [`install_font_file`] copies a user-supplied `.ttf`/`.otf`/`.ttc`
//! file (extension checked case-insensitively, source must be a
//! regular file of at most [`MAX_INSTALLED_FONT_BYTES`] bytes) into
//! the per-user fonts directory ([`user_fonts_dir`]: Windows
//! `%LOCALAPPDATA%\Microsoft\Windows\Fonts`, macOS `~/Library/Fonts`,
//! Linux/other `$XDG_DATA_HOME/fonts` or `~/.local/share/fonts`;
//! resolved with `std::env` only). If a file with the same name is
//! already installed the install fails with `already installed: …` —
//! it never overwrites and never invents a suffixed name, so an
//! existing install cannot be silently replaced. No font parsing or
//! content validation happens (fake/non-font bytes install fine and
//! would only fail later, at load), and installing touches no
//! [`egui::Context`]: a caller that wants the new font active must
//! re-run the load path ([`try_load_fonts`] /
//! [`load_font_bytes_from_candidates`] + [`register_font`]). There is
//! still no filesystem watcher or thread (the "watch" half of 3.17.5
//! remains a caller-polled follow-up), so a running editor does not
//! notice installs on its own. Polling support: [`snapshot_user_fonts`]
//! stamps the installed files (path/length/mtime), [`diff_snapshots`]
//! compares two snapshots by path, [`fonts_changed`] summarizes them,
//! and [`poll_user_fonts_changed`] / [`poll_fonts_changed_in`] do the
//! snapshot-diff-replace in one call against a caller-held store — a
//! caller polling on its own cadence can re-run the load path when the
//! diff is non-empty. Content-only edits that keep both length and
//! mtime are not detected.
//!
//! Installed files are picked up automatically by the listing/loading
//! surface — [`candidate_font_paths`] (hence
//! [`available_system_fonts`], [`describe_font_candidates`],
//! [`first_available_font`], [`first_available_font_in`], and the
//! loaders built on the candidate list) includes them via
//! [`user_font_paths`] in the priority
//! described above. [`enumerate_fonts`] / [`enumerate_fonts_in`]
//! layer a picker-ready catalog ([`FontEntry`]) over that surface:
//! they scan the candidate directories (see [`FontEntry`]) for
//! `.ttf`/`.otf`/`.ttc` files — the extensions
//! [`install_font_file`] accepts and [`user_font_paths`] lists —
//! derive family/style from file names only (no font parser is a
//! direct dependency of this crate; see [`FontEntry`]), dedupe by
//! exact path, and sort by family then path.
//! [`is_installed_font`] is a lexical namesake check, documented on
//! the function.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// Environment variable naming an explicit font file to load first.
///
/// When set (and non-blank), its value is the first entry of
/// [`candidate_font_paths`], ahead of every platform guess.
pub const FONT_PATH_ENV: &str = "OPENREEL_FONT_PATH";

/// Key under which the loaded system font is registered in
/// `FontDefinitions::font_data` and appended to the `Proportional` /
/// `Monospace` family lists.
pub const SYSTEM_FONT_NAME: &str = "openreel-system-cjk";

/// Platform system-font guesses, in preference order. Exactly one list
/// is compiled per target OS; other targets get an empty list.
#[cfg(target_os = "windows")]
const SYSTEM_FONT_PATHS: &[&str] = &[
    r"C:\Windows\Fonts\msyh.ttc",
    r"C:\Windows\Fonts\msjh.ttc",
    r"C:\Windows\Fonts\simsun.ttc",
    r"C:\Windows\Fonts\simhei.ttf",
    r"C:\Windows\Fonts\seguiemj.ttf",
];

#[cfg(target_os = "macos")]
const SYSTEM_FONT_PATHS: &[&str] = &[
    "/System/Library/Fonts/PingFang.ttc",
    "/System/Library/Fonts/Hiragino Sans GB.ttc",
    "/System/Library/Fonts/STHeiti Medium.ttc",
    "/System/Library/Fonts/STHeiti Light.ttc",
];

#[cfg(target_os = "linux")]
const SYSTEM_FONT_PATHS: &[&str] = &[
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
];

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
const SYSTEM_FONT_PATHS: &[&str] = &[];

/// Font-file extensions [`install_font_file`] accepts and
/// [`user_font_paths`] lists, matched case-insensitively.
const INSTALLABLE_FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "ttc"];

/// Maximum size, in bytes, of a font file [`install_font_file`]
/// will install (64 MiB). Larger sources are rejected by name in
/// the error (see `install_font_file_into`).
pub const MAX_INSTALLED_FONT_BYTES: u64 = 64 * 1024 * 1024;

/// File name (compared case-insensitively) of the compiled-in
/// emoji-only Windows last resort (see `SYSTEM_FONT_PATHS` on
/// Windows). This entry stays behind the override, the user fonts,
/// and every other system guess because it supplies no CJK glyphs.
const LAST_RESORT_FONT_NAME: &str = "seguiemj.ttf";

/// Font files tried, in order: `$OPENREEL_FONT_PATH` first (when set and
/// non-blank), then the user-installed fonts from [`user_font_paths`],
/// then the platform guesses from `SYSTEM_FONT_PATHS` — except that the
/// Windows emoji-only last resort (`seguiemj.ttf`, when it is the final
/// system guess) stays behind everything else, including the user
/// fonts. See the module docs ("Candidate order") for the rationale.
/// Duplicates are removed, keeping the first occurrence.
pub fn candidate_font_paths() -> Vec<PathBuf> {
    candidate_font_paths_with_user(
        std::env::var(FONT_PATH_ENV).ok().as_deref(),
        &system_font_paths(),
        &user_font_paths(),
    )
}

/// Pure core of [`candidate_font_paths`] over already-read inputs, so
/// the ordering rules are testable without mutating process
/// environment: a non-blank override comes first (deduplicated against
/// the system guesses), followed by `system_paths` in order. This is
/// [`candidate_font_paths_with_user`] with no user-installed fonts,
/// kept as the original two-input core.
fn candidate_font_paths_with(
    override_path: Option<&str>,
    system_paths: &[PathBuf],
) -> Vec<PathBuf> {
    candidate_font_paths_with_user(override_path, system_paths, &[])
}

/// Pure core of [`candidate_font_paths`] including user-installed
/// fonts: non-blank override first, then `user_paths` in order, then
/// `system_paths` in order — except that a final system entry that is
/// the emoji-only last resort ([`LAST_RESORT_FONT_NAME`]) is moved
/// behind everything else (including the user fonts), remaining the
/// final entry. Duplicates collapse to their first occurrence across
/// all three groups, so a user path wins over an identical system
/// path.
fn candidate_font_paths_with_user(
    override_path: Option<&str>,
    system_paths: &[PathBuf],
    user_paths: &[PathBuf],
) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if !paths.contains(&path) {
            paths.push(path);
        }
    };

    if let Some(override_path) = override_path.map(str::trim).filter(|v| !v.is_empty()) {
        push(PathBuf::from(override_path));
    }
    let (main_paths, last_resort_paths) = split_last_resort(system_paths);
    for path in user_paths {
        push(path.clone());
    }
    for path in main_paths {
        push(path.clone());
    }
    for path in last_resort_paths {
        push(path.clone());
    }
    paths
}

/// Remove duplicate font paths by lower-cased file name, keeping the
/// first occurrence and preserving order. Fonts with the same file
/// name in different directories therefore collide (documented): only
/// the first is kept, whatever directory or name casing later entries
/// use. Paths without a file name are instead keyed by their full
/// lower-cased lossy string, so they only collide with an identical
/// (modulo case) full path.
///
/// Deliberately standalone: [`candidate_font_paths_with_user`] keeps
/// its inline exact-`PathBuf` dedup instead. Wiring this helper in
/// would not be behaviour-identical — same-named candidates in
/// different directories (e.g. alternative distro locations for one
/// font) and case variants would collapse, losing fallback locations
/// that the candidate list currently keeps.
pub fn dedupe_font_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    use std::collections::HashSet;

    let mut seen: HashSet<(bool, String)> = HashSet::new();
    let mut deduped: Vec<PathBuf> = Vec::new();
    for path in paths {
        let key = match path.file_name() {
            Some(file_name) => (true, file_name.to_string_lossy().to_lowercase()),
            None => (false, path.as_os_str().to_string_lossy().to_lowercase()),
        };
        if seen.insert(key) {
            deduped.push(path.clone());
        }
    }
    deduped
}

/// Sort key for [`sorted_unique_font_paths`]: the full path as a lossy
/// string (`path.as_os_str().to_string_lossy()`), taken directly — no
/// lower-casing and no file-name extraction. Ordering is therefore
/// case-sensitive `String` order (byte order: e.g. uppercase sorts
/// before lowercase). Non-UTF-8 components are replaced by the lossy
/// conversion.
pub fn font_path_sort_key(path: &Path) -> String {
    path.as_os_str().to_string_lossy().into_owned()
}

/// Return `paths` sorted ascending by [`font_path_sort_key`], with
/// exact duplicates removed.
///
/// This is the exact-path complement of [`dedupe_font_paths`], and the
/// distinction is deliberate:
///
/// - [`dedupe_font_paths`] is *name-keyed* (lower-cased file name),
///   preserves input order, and collapses same-named fonts in
///   different directories to the first occurrence.
/// - This function dedupes by exact `PathBuf` equality only, so
///   same-named fonts in different directories are *both* kept, and
///   the result is sorted ascending by [`font_path_sort_key`] rather
///   than in input order.
pub fn sorted_unique_font_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut sorted: Vec<PathBuf> = paths.to_vec();
    sorted.sort_by(|a, b| {
        font_path_sort_key(a)
            .cmp(&font_path_sort_key(b))
            .then_with(|| a.cmp(b))
    });
    sorted.dedup();
    sorted
}

/// Split off a trailing emoji-only last-resort entry
/// ([`LAST_RESORT_FONT_NAME`], case-insensitive file-name match) from
/// the system guesses, returning `(main, last_resort)`. Any other
/// list — including an empty one — yields `(all, empty)`.
fn split_last_resort(system_paths: &[PathBuf]) -> (&[PathBuf], &[PathBuf]) {
    match system_paths.last() {
        Some(last)
            if last
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case(LAST_RESORT_FONT_NAME)) =>
        {
            let (main, last_resort) = system_paths.split_at(system_paths.len() - 1);
            (main, last_resort)
        }
        _ => (system_paths, &[]),
    }
}

/// Latin preview sample returned by [`font_sample_text`] for fonts
/// whose file name matches neither the CJK nor the emoji heuristic.
pub const FONT_SAMPLE_LATIN: &str = "The quick brown fox 0123456789";

/// CJK preview sample returned by [`font_sample_text`] for
/// [`is_cjk_font_candidate`] paths: CJK glyphs plus Latin/digit probes.
pub const FONT_SAMPLE_CJK: &str = "永中文字 AaBb 0123";

/// Emoji preview sample returned by [`font_sample_text`] for emoji
/// fonts (file name containing `seguiemj` or `emoji`): emoji glyphs
/// plus Latin/digit probes.
pub const FONT_SAMPLE_EMOJI: &str = "😀 🎉 AaBb 0123";

/// Lower-cased (ASCII) file name of `path`, or an empty string when
/// the path has no file name or it is not valid UTF-8. Only the file
/// name is considered — directory components never classify a font.
fn lower_file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_ascii_lowercase())
        .unwrap_or_default()
}

/// File-name tokens marking a CJK font candidate, matched against the
/// lower-cased file name (see [`is_cjk_font_candidate`]). The first
/// four are the generic family tokens; the rest are the stems of the
/// `SYSTEM_FONT_PATHS` guesses (`msyh`/`msjh` are the Microsoft
/// YaHei/JhengHei abbreviations, alongside SimHei, PingFang,
/// Hiragino, STHeiti, and WenQuanYi).
const CJK_FONT_NAME_TOKENS: &[&str] = &[
    "cjk",
    "yahei",
    "simsun",
    "noto",
    "msyh",
    "msjh",
    "simhei",
    "pingfang",
    "hiragino",
    "stheiti",
    "wqy",
];

/// Whether `path`'s file name marks it as a CJK font candidate: the
/// lower-cased file name contains any token in
/// `CJK_FONT_NAME_TOKENS` (`cjk`/`yahei`/`simsun`/`noto`, plus the
/// `SYSTEM_FONT_PATHS` stems `msyh`, `msjh`, `simhei`, `pingfang`,
/// `hiragino`, `stheiti`, `wqy`). Directory components are ignored,
/// and paths without a (UTF-8) file name are never candidates.
///
/// This is a purely lexical preview heuristic — it reads no file and
/// parses no font, so it says nothing about a font's actual glyph
/// coverage. It mirrors the name-based classification already used
/// for the `seguiemj.ttf` last resort (`LAST_RESORT_FONT_NAME`).
pub fn is_cjk_font_candidate(path: &Path) -> bool {
    let name = lower_file_name(path);
    CJK_FONT_NAME_TOKENS.iter().any(|token| name.contains(token))
}

/// Whether `path`'s file name marks it as an emoji font: the
/// lower-cased file name contains `seguiemj` (the stem of
/// `LAST_RESORT_FONT_NAME`) or `emoji`.
fn is_emoji_font_candidate(path: &Path) -> bool {
    let name = lower_file_name(path);
    name.contains("seguiemj") || name.contains("emoji")
}

/// Preview sample text for the font at `font_path`, chosen by
/// file-name classification only (no filesystem access): CJK
/// candidates ([`is_cjk_font_candidate`]) return [`FONT_SAMPLE_CJK`],
/// emoji fonts (`seguiemj`/`emoji` in the file name — e.g. the
/// `seguiemj.ttf` last resort, which contains no CJK token) return
/// [`FONT_SAMPLE_EMOJI`], and everything else returns
/// [`FONT_SAMPLE_LATIN`]. CJK is checked first, so a name matching
/// both heuristics gets the CJK sample. Paths without a file name
/// get the Latin sample.
pub fn font_sample_text(font_path: &Path) -> String {
    if is_cjk_font_candidate(font_path) {
        FONT_SAMPLE_CJK.to_owned()
    } else if is_emoji_font_candidate(font_path) {
        FONT_SAMPLE_EMOJI.to_owned()
    } else {
        FONT_SAMPLE_LATIN.to_owned()
    }
}

/// Human-readable size label for the font file at `path`: the byte
/// length from `fs::metadata` formatted via
/// `crate::project_io::format_file_size` (so an empty file is
/// `"0 B"` and a 1536-byte file is `"1.5 KiB"`).
///
/// The formatting is delegated to that shared `pub` formatter in
/// `crate::project_io` (verified `pub` there) rather than duplicated
/// module-locally, so font labels follow exactly the same
/// 1024-based B/KiB/MiB/GiB conventions as project-file labels
/// (capped at GiB; values under 1024 shown as a plain integer,
/// larger values to one decimal with a trailing `".0"` trimmed).
/// No file contents are read — the label comes from metadata alone,
/// so it says nothing about whether the file is a valid font.
///
/// On any metadata error (missing file, permission failure, ...) this
/// returns exactly `"unknown size"` — no path, error text, or
/// fallback size is mixed in — mirroring
/// `project_io::project_file_size_label`, so callers can show the
/// label verbatim.
pub fn font_file_size_label(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(metadata) => crate::project_io::format_file_size(metadata.len()),
        Err(_) => "unknown size".to_owned(),
    }
}

/// The compiled-for-this-OS guesses, without the env override.
fn system_font_paths() -> Vec<PathBuf> {
    SYSTEM_FONT_PATHS
        .iter()
        .map(|path| PathBuf::from(*path))
        .collect()
}

/// `std::env` value `name` as a path, treating unset, empty, and
/// whitespace-only values as absent. Non-UTF-8 values are kept as-is.
fn env_path(name: &str) -> Option<PathBuf> {
    let value = std::env::var_os(name)?;
    let path = PathBuf::from(value);
    if path.as_os_str().is_empty() {
        return None;
    }
    if let Some(text) = path.to_str() {
        if text.trim().is_empty() {
            return None;
        }
    }
    Some(path)
}

/// Home directory from the environment only: `USERPROFILE` then
/// `HOME` on Windows, `HOME` then `USERPROFILE` elsewhere. `None`
/// when neither is set and non-blank.
fn home_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        env_path("USERPROFILE").or_else(|| env_path("HOME"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        env_path("HOME").or_else(|| env_path("USERPROFILE"))
    }
}

/// Per-user fonts directory fonts installed by [`install_font_file`]
/// live in (and [`user_font_paths`] lists):
///
/// - Windows: `%LOCALAPPDATA%\Microsoft\Windows\Fonts`, falling back
///   to `<home>\AppData\Local\Microsoft\Windows\Fonts` when
///   `LOCALAPPDATA` is unset/blank.
/// - macOS: `~/Library/Fonts`.
/// - Linux and other platforms: `$XDG_DATA_HOME/fonts` when
///   `XDG_DATA_HOME` is set and non-blank, else
///   `~/.local/share/fonts`.
///
/// Resolved with `std::env` only (no platform/user crates). The
/// result is never empty: with no usable environment variables it
/// falls back to the corresponding relative path. The directory is
/// not created here — see `install_font_file_into`.
pub fn user_fonts_dir() -> PathBuf {
    user_fonts_dir_with(
        env_path("LOCALAPPDATA").as_deref(),
        home_dir().as_deref(),
        env_path("XDG_DATA_HOME").as_deref(),
    )
}

/// Pure core of [`user_fonts_dir`] over already-read environment
/// values, so the platform shapes are testable without mutating
/// process environment (mirroring `candidate_font_paths_with`).
fn user_fonts_dir_with(
    local_app_data: Option<&Path>,
    home: Option<&Path>,
    xdg_data_home: Option<&Path>,
) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let _ = xdg_data_home;
        if let Some(local) = local_app_data {
            return local
                .join("Microsoft")
                .join("Windows")
                .join("Fonts");
        }
        if let Some(home) = home {
            return home
                .join("AppData")
                .join("Local")
                .join("Microsoft")
                .join("Windows")
                .join("Fonts");
        }
        PathBuf::from(r"Microsoft\Windows\Fonts")
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (local_app_data, xdg_data_home);
        match home {
            Some(home) => home.join("Library").join("Fonts"),
            None => PathBuf::from("Library").join("Fonts"),
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = local_app_data;
        if let Some(xdg) = xdg_data_home {
            return xdg.join("fonts");
        }
        match home {
            Some(home) => home.join(".local").join("share").join("fonts"),
            None => PathBuf::from(".local").join("share").join("fonts"),
        }
    }
}

/// Whether [`user_fonts_dir`] currently exists as a directory:
/// `user_fonts_dir().is_dir()`.
pub fn user_fonts_dir_exists() -> bool {
    user_fonts_dir_exists_in(&user_fonts_dir())
}

/// Core of [`user_fonts_dir_exists`] over an injected directory, for
/// tests. `is_dir` only: a regular file (or any other non-directory)
/// at `dir`, and a missing path, both count as `false`.
pub fn user_fonts_dir_exists_in(dir: &Path) -> bool {
    dir.is_dir()
}

/// Whether `path`'s extension is one of
/// [`INSTALLABLE_FONT_EXTENSIONS`], matched case-insensitively.
/// Paths with no extension, a trailing-dot extension, or a
/// non-UTF-8 extension do not match.
fn has_supported_font_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            INSTALLABLE_FONT_EXTENSIONS
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
}

/// Font files currently in [`user_fonts_dir`]: regular files with a
/// `.ttf`/`.otf`/`.ttc` extension (case-insensitive), sorted ascending
/// by path (read order is OS-dependent; the sort makes candidate
/// order deterministic). A missing or unreadable directory yields an
/// empty list. These are included in [`candidate_font_paths`] ahead
/// of the system guesses (after the env override, and ahead of the
/// Windows emoji last resort; see the module docs), so they surface
/// in that listing and in [`available_system_fonts`] automatically.
pub fn user_font_paths() -> Vec<PathBuf> {
    user_font_paths_in(&user_fonts_dir())
}

/// Core of [`user_font_paths`] over an injected directory, for tests.
fn user_font_paths_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && has_supported_font_extension(path))
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// One entry of the font catalog returned by [`enumerate_fonts`] /
/// [`enumerate_fonts_in`]: a font file plus the family and style a
/// picker would display and assign (the text model's
/// `style.font_family` is a plain `String`, so `family` drops in
/// verbatim).
///
/// `family` and `style` are **file-name-derived guesses, not parsed
/// font metadata**: this crate has no direct `fontdb`/`ttf-parser`
/// dependency (verified in `Cargo.toml`; `ttf-parser` appears only
/// transitively in `Cargo.lock` via egui, which cannot be named
/// without a direct dependency — out of scope here), and enumeration
/// never opens a font file. The stem (file name without extension)
/// is split on `-`/`_`/space/`.` into tokens; tokens recognized as
/// style words (see `FONT_STYLE_TOKENS`, including separator-free
/// concatenations of them such as `BoldItalic`) become `style`
/// (canonical casing, space-joined, duplicates removed) and the
/// remaining tokens, space-joined, become `family`. When no style
/// token is present `style` is `"Regular"`. Documented limits of
/// the heuristic: abbreviations stay as written (`msyh.ttc` →
/// family `"msyh"`, not "Microsoft YaHei"), a style suffix glued
/// onto a family token inside one token is not split
/// (`ArialBold.ttf` → family `"ArialBold"`, style `"Regular"`),
/// and a stem that is *only* style words keeps the whole stem as
/// `family` with style `"Regular"` (removing them would leave an
/// empty family). Every file listed is a rendering guess only —
/// validity is a separate question ([`validate_font_file`]), so
/// empty or garbage files with a font extension are catalogued
/// exactly like real fonts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontEntry {
    /// Family-name guess derived from the file name (see the type
    /// docs); never empty for a listed file.
    pub family: String,
    /// The font file this entry describes.
    pub path: PathBuf,
    /// Style guess derived from file-name tokens (`"Regular"` when
    /// none was recognized); e.g. `"Bold"`, `"Bold Italic"`.
    pub style: String,
}

/// Recognized style tokens for [`font_entry_for_path`]: lower-cased
/// file-name token → canonical display casing. `normal`/`roman`
/// normalize to `"Regular"`.
const FONT_STYLE_TOKENS: &[(&str, &str)] = &[
    ("extralight", "ExtraLight"),
    ("semibold", "SemiBold"),
    ("demibold", "DemiBold"),
    ("extrabold", "ExtraBold"),
    ("expanded", "Expanded"),
    ("condensed", "Condensed"),
    ("regular", "Regular"),
    ("normal", "Regular"),
    ("roman", "Regular"),
    ("medium", "Medium"),
    ("italic", "Italic"),
    ("oblique", "Oblique"),
    ("heavy", "Heavy"),
    ("black", "Black"),
    ("light", "Light"),
    ("thin", "Thin"),
    ("bold", "Bold"),
    ("book", "Book"),
];

/// Canonical style for a single lower-cased token, or `None`.
fn canonical_style_token(lowered_token: &str) -> Option<&'static str> {
    FONT_STYLE_TOKENS
        .iter()
        .find(|(key, _)| *key == lowered_token)
        .map(|(_, canonical)| *canonical)
}

/// If `token` (lower-cased by the caller) is exactly one style word
/// or a concatenation of style words (`bolditalic` →
/// `["Bold", "Italic"]`), return the canonical styles in order.
/// Otherwise `None` — the token is family text. The longest
/// matching style word wins at each position, so `extrabold` is one
/// style, not `extra`+`bold` debris.
fn decompose_style_token(lowered_token: &str) -> Option<Vec<&'static str>> {
    if let Some(canonical) = canonical_style_token(lowered_token) {
        return Some(vec![canonical]);
    }
    let mut styles: Vec<&'static str> = Vec::new();
    let mut remainder = lowered_token;
    while !remainder.is_empty() {
        let (key, canonical) = FONT_STYLE_TOKENS
            .iter()
            .filter(|(key, _)| remainder.starts_with(key))
            .max_by_key(|(key, _)| key.len())?;
        styles.push(canonical);
        remainder = &remainder[key.len()..];
    }
    if styles.len() >= 2 {
        Some(styles)
    } else {
        None
    }
}

/// [`FontEntry`] for `path` by file-name heuristic only (no
/// filesystem access; see [`FontEntry`] for the rules and limits).
/// Paths with no usable file stem fall back to family `"Unknown"`
/// and style `"Regular"`.
fn font_entry_for_path(path: &Path) -> FontEntry {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut family_tokens: Vec<&str> = Vec::new();
    let mut style_tokens: Vec<&'static str> = Vec::new();
    for token in stem
        .split(|c: char| c == '-' || c == '_' || c == ' ' || c == '.')
        .filter(|t| !t.is_empty())
    {
        match decompose_style_token(&token.to_ascii_lowercase()) {
            Some(styles) => {
                for style in styles {
                    if !style_tokens.contains(&style) {
                        style_tokens.push(style);
                    }
                }
            }
            None => family_tokens.push(token),
        }
    }
    let (family, style) = if family_tokens.is_empty() {
        // Every token was a style word (or the stem had no tokens):
        // keep the stem itself as the family guess rather than
        // reporting an empty family.
        let family = if stem.trim().is_empty() {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| "Unknown".to_owned())
        } else {
            stem.clone()
        };
        (family, "Regular".to_owned())
    } else {
        let style = if style_tokens.is_empty() {
            "Regular".to_owned()
        } else {
            style_tokens.join(" ")
        };
        (family_tokens.join(" "), style)
    };
    FontEntry {
        family,
        path: path.to_path_buf(),
        style,
    }
}

/// Catalog of the font files directly inside `dirs` (non-recursive,
/// mirroring [`user_font_paths`]): regular files with a
/// `.ttf`/`.otf`/`.ttc` extension (case-insensitive — the set
/// [`install_font_file`] accepts and [`user_font_paths`] lists;
/// `.woff`/`.woff2` are excluded on that same basis) in each given
/// directory. Missing, unreadable, or non-directory entries in
/// `dirs` contribute nothing (an empty `dirs` slice catalogues
/// nothing), as do subdirectories — including ones named like
/// fonts — and nested files.
///
/// Entries are deduped by exact path (first occurrence wins, so
/// passing the same directory twice changes nothing, while
/// same-named files in different directories are both kept) and
/// sorted ascending by `family` (case-sensitive `String` order),
/// then by `path`. Family/style are file-name guesses only — no
/// font file is opened, so empty/garbage files with a font
/// extension are listed too (see [`FontEntry`]).
pub fn enumerate_fonts_in(dirs: &[PathBuf]) -> Vec<FontEntry> {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut entries: Vec<FontEntry> = Vec::new();
    for dir in dirs {
        let Ok(read_dir) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in read_dir.filter_map(|entry| entry.ok()) {
            let path = entry.path();
            if !path.is_file() || !has_supported_font_extension(&path) || seen.contains(&path) {
                continue;
            }
            seen.push(path.clone());
            entries.push(font_entry_for_path(&path));
        }
    }
    entries.sort_by(|a, b| {
        a.family
            .cmp(&b.family)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.style.cmp(&b.style))
    });
    entries
}

/// Directories [`enumerate_fonts`] scans: the parent directory of
/// every [`candidate_font_paths`] entry (the `$OPENREEL_FONT_PATH`
/// override's parent when set, the compiled-in system guesses'
/// parents — e.g. `C:\Windows\Fonts` on Windows — and the
/// per-user fonts directory via [`user_font_paths`]), plus
/// [`user_fonts_dir`] itself so installed fonts are scanned even
/// before one exists to list. Duplicates and empty parents (bare
/// relative file names) are dropped, order preserved.
fn candidate_font_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push = |dir: PathBuf| {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    for candidate in candidate_font_paths() {
        if let Some(parent) = candidate.parent() {
            push(parent.to_path_buf());
        }
    }
    push(user_fonts_dir());
    dirs
}

/// Catalog every font in the candidate directories (see
/// [`candidate_font_dirs`]): on a typical Windows install this is
/// essentially all of `C:\Windows\Fonts` plus the per-user fonts
/// directory — the picker surface, broader than the candidate
/// loader list ([`candidate_font_paths`], which only ever *loads*
/// the first font). Delegates to [`enumerate_fonts_in`]; the
/// result is deduped by path and sorted by family then path, and
/// family/style are file-name guesses (see [`FontEntry`]).
pub fn enumerate_fonts() -> Vec<FontEntry> {
    enumerate_fonts_in(&candidate_font_dirs())
}

/// Install the font file at `source` into [`user_fonts_dir`] (see
/// `install_font_file_into` for the validation rules and the
/// collision policy) and return the installed destination path.
pub fn install_font_file(source: &Path) -> Result<PathBuf, String> {
    install_font_file_into(source, &user_fonts_dir())
}

/// Copy `source` into `dir` under its own file name and return the
/// destination path. Used by [`install_font_file`] with
/// [`user_fonts_dir`]; the injected directory keeps tests off the
/// real per-user directory.
///
/// Validation, in order (every failure is an `Err` naming the
/// problem; nothing is created or copied on the validation or
/// collision failures):
///
/// 1. Extension: `source` must end in `.ttf`, `.otf`, or `.ttc`
///    (case-insensitive), else `unsupported font extension …`
///    naming the accepted extensions.
/// 2. Source kind: `source` must be an existing regular file, else
///    an error naming it (`is_file`, via `fs::metadata`).
/// 3. Size: at most [`MAX_INSTALLED_FONT_BYTES`] bytes, else a
///    `font file too large` error naming the size and the limit.
/// 4. Collision: if `dir/<file_name>` already exists, the error is
///    exactly `already installed: {dest}` — the existing file is
///    never overwritten and no suffixed name is invented (rename
///    the source if a second copy is really wanted). This also
///    covers installing a file that already lives in `dir`.
///
/// Only then is `dir` created (`fs::create_dir_all`) and the file
/// copied (`fs::copy`); a failed copy removes any partial
/// destination. There is no font-content parsing: non-font bytes
/// with a font extension install happily. The check-then-copy
/// sequence is not atomic against a racing installer.
pub(crate) fn install_font_file_into(source: &Path, dir: &Path) -> Result<PathBuf, String> {
    if !has_supported_font_extension(source) {
        return Err(format!(
            "unsupported font extension for {}: expected one of {}",
            source.display(),
            INSTALLABLE_FONT_EXTENSIONS.join(", ")
        ));
    }
    let metadata = std::fs::metadata(source).map_err(|error| {
        format!(
            "font source is not a file or cannot be read: {}: {error}",
            source.display()
        )
    })?;
    if !metadata.is_file() {
        return Err(format!(
            "font source is not a file: {}",
            source.display()
        ));
    }
    if metadata.len() > MAX_INSTALLED_FONT_BYTES {
        return Err(format!(
            "font file too large: {} is {} bytes, exceeding the {} byte (64 MiB) installed-font limit",
            source.display(),
            metadata.len(),
            MAX_INSTALLED_FONT_BYTES
        ));
    }
    let file_name = source.file_name().ok_or_else(|| {
        format!("font source has no file name: {}", source.display())
    })?;
    let dest = dir.join(file_name);
    if dest.exists() {
        return Err(format!("already installed: {}", dest.display()));
    }
    std::fs::create_dir_all(dir).map_err(|error| {
        format!(
            "cannot create user fonts directory {}: {error}",
            dir.display()
        )
    })?;
    std::fs::copy(source, &dest).map_err(|error| {
        let _ = std::fs::remove_file(&dest);
        format!(
            "cannot install font {} to {}: {error}",
            source.display(),
            dest.display()
        )
    })?;
    Ok(dest)
}

/// Whether a font with `path`'s file name is installed in
/// [`user_fonts_dir`]: lexicographically, `user_fonts_dir()` joined
/// with `path`'s file name is a regular file (`is_file`).
///
/// This is deliberately *not* a canonicalized comparison — no
/// symlink/`..`/case resolution (case handling is whatever the
/// filesystem does when the joined path is stat'ed) — and it is a
/// namesake check, not an identity check: a same-named file already
/// in the user fonts directory counts even when `path` points
/// elsewhere (that is exactly the situation in which
/// [`install_font_file`] would refuse with `already installed`),
/// while file contents/sizes are never compared. Paths without a
/// file name are never installed.
pub fn is_installed_font(path: &Path) -> bool {
    is_installed_font_in(path, &user_fonts_dir())
}

/// Core of [`is_installed_font`] over an injected directory, for tests.
fn is_installed_font_in(path: &Path, dir: &Path) -> bool {
    match path.file_name() {
        Some(file_name) => dir.join(file_name).is_file(),
        None => false,
    }
}

/// Kind of font described by `bytes`' first four bytes, per the sfnt
/// magic set — or `None` when `bytes` is shorter than four bytes or
/// the magic is unknown.
///
/// Exactly four kinds are recognized (matching is case-sensitive, and
/// only the first four bytes are examined — trailing bytes are
/// ignored):
///
/// - `00 01 00 00` → `"TrueType"`
/// - `OTTO` → `"OpenType"`
/// - `ttcf` → `"TrueTypeCollection"`
/// - `true` or `typ1` → `"Legacy"` (the legacy sfnt tags)
///
/// A recognized magic is a header check only: it says nothing about
/// the rest of the file being parseable.
pub fn font_magic_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 4 {
        return None;
    }
    match (bytes[0], bytes[1], bytes[2], bytes[3]) {
        (0x00, 0x01, 0x00, 0x00) => Some("TrueType"),
        (b'O', b'T', b'T', b'O') => Some("OpenType"),
        (b't', b't', b'c', b'f') => Some("TrueTypeCollection"),
        (b't', b'r', b'u', b'e') | (b't', b'y', b'p', b'1') => Some("Legacy"),
        _ => None,
    }
}

/// Read exactly the first four bytes of `path`. Any failure to open
/// or read — including a file shorter than four bytes, which
/// `read_exact` reports as `UnexpectedEof` — is the `io::Error`.
fn read_font_magic(path: &Path) -> std::io::Result<[u8; 4]> {
    use std::io::Read;

    let mut file = std::fs::File::open(path)?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)?;
    Ok(magic)
}

/// Whether the file at `path` starts with a recognized sfnt magic
/// (see [`font_magic_kind`]). Reads only the first four bytes
/// (`File::open` + `read_exact`); any I/O error — a missing or
/// unreadable file, a directory, or a file shorter than four bytes —
/// is `false`, as is an unknown magic.
pub fn has_valid_font_magic(path: &Path) -> bool {
    read_font_magic(path)
        .map(|magic| font_magic_kind(&magic).is_some())
        .unwrap_or(false)
}

/// Validate the sfnt magic at the start of the font file at `path`,
/// returning its [`font_magic_kind`]. Reads only the first four
/// bytes; the rest of the file is neither read nor parsed, so a
/// valid magic does not guarantee the font itself is parseable.
///
/// Every failure is an `Err` naming `path`: the file cannot be
/// opened or read, it is shorter than four bytes, or its magic is
/// unknown — the unknown case includes the four bytes found, as
/// lowercase hex.
pub fn validate_font_file(path: &Path) -> Result<&'static str, String> {
    let magic = read_font_magic(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            format!(
                "font file too short: {}: expected at least 4 bytes for an sfnt magic: {error}",
                path.display()
            )
        } else {
            format!("cannot read font file {}: {error}", path.display())
        }
    })?;
    font_magic_kind(&magic).ok_or_else(|| {
        let found_hex: String = magic.iter().map(|&byte| format!("{byte:02x}")).collect();
        format!(
            "unknown font magic in {}: {found_hex} (expected sfnt magic 00010000, OTTO, ttcf, true, or typ1)",
            path.display()
        )
    })
}

/// One font file's snapshot stamp: its path plus the size and
/// modification time from a single `fs::metadata` stat. Produced by
/// [`snapshot_fonts_explicit`] / [`snapshot_user_fonts`] and compared
/// by [`diff_snapshots`]; a length or mtime mismatch at the same path
/// counts as "changed" (content bytes are never read here, so a
/// same-length, same-mtime rewrite is undetectable by design).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFileStamp {
    /// Path as listed from the snapshotted directory
    /// (`<dir>/<file name>`).
    pub path: PathBuf,
    /// File length in bytes (`Metadata::len`).
    pub len_bytes: u64,
    /// Modification time in whole seconds since the Unix epoch. `0`
    /// when the metadata carries no readable mtime or the mtime
    /// pre-dates the epoch.
    pub modified_secs: u64,
    /// Sub-second nanosecond component of the modification time
    /// (`0..=999_999_999`); `0` when unavailable (see
    /// [`FontFileStamp::modified_secs`]).
    pub modified_nanos: u32,
}

/// Stamp every font file currently in `dir`: the same filtered,
/// path-sorted listing as [`user_font_paths`] (regular files with a
/// `.ttf`/`.otf`/`.ttc` extension, case-insensitive — reused via
/// `user_font_paths_in`), each paired with its length and mtime.
/// A missing or unreadable directory yields an empty list. This is
/// a plain synchronous read (`read_dir` + one stat per file): no
/// thread, watcher, or polling loop is started here.
pub fn snapshot_fonts_explicit(dir: &Path) -> Vec<FontFileStamp> {
    let mut stamps: Vec<FontFileStamp> = user_font_paths_in(dir)
        .into_iter()
        .filter_map(font_file_stamp)
        .collect();
    stamps.sort_by(|a, b| a.path.cmp(&b.path));
    stamps
}

/// [`snapshot_fonts_explicit`] over [`user_fonts_dir`]: a stamp for
/// every currently installed user font, sorted by path.
pub fn snapshot_user_fonts() -> Vec<FontFileStamp> {
    snapshot_fonts_explicit(&user_fonts_dir())
}

/// Stamp `path` from one `fs::metadata` call, or `None` when the
/// stat fails or the path is not a regular file (files can vanish
/// between the directory listing and the stat). An unreadable or
/// pre-epoch mtime records as `0`/`0` rather than dropping the file.
fn font_file_stamp(path: PathBuf) -> Option<FontFileStamp> {
    let metadata = std::fs::metadata(&path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let (modified_secs, modified_nanos) = match metadata.modified() {
        Ok(time) => match time.duration_since(std::time::UNIX_EPOCH) {
            Ok(duration) => (duration.as_secs(), duration.subsec_nanos()),
            Err(_) => (0, 0),
        },
        Err(_) => (0, 0),
    };
    Some(FontFileStamp {
        path,
        len_bytes: metadata.len(),
        modified_secs,
        modified_nanos,
    })
}

/// Path-level difference between two font snapshots, as classified
/// by [`diff_snapshots`]. All three lists are sorted ascending by
/// path. The default (all-empty) diff means "no change".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FontSnapshotDiff {
    /// Paths present in the new snapshot but not the old.
    pub added: Vec<PathBuf>,
    /// Paths present in the old snapshot but not the new.
    pub removed: Vec<PathBuf>,
    /// Paths present in both snapshots whose stamp differs — length
    /// or mtime (seconds or nanoseconds) changed.
    pub changed: Vec<PathBuf>,
}

/// Diff `old` against `new` by path: paths only in `new` are
/// `added`, paths only in `old` are `removed`, and paths in both
/// whose [`FontFileStamp`] length or mtime differs are `changed`.
/// Input order does not matter and every output list is sorted
/// ascending by path. If a path appears more than once in one
/// snapshot the first occurrence wins (snapshots from
/// [`snapshot_fonts_explicit`] never contain duplicates).
pub fn diff_snapshots(old: &[FontFileStamp], new: &[FontFileStamp]) -> FontSnapshotDiff {
    use std::collections::BTreeMap;

    let mut old_by_path: BTreeMap<&Path, &FontFileStamp> = BTreeMap::new();
    for stamp in old {
        old_by_path.entry(stamp.path.as_path()).or_insert(stamp);
    }
    let mut new_by_path: BTreeMap<&Path, &FontFileStamp> = BTreeMap::new();
    for stamp in new {
        new_by_path.entry(stamp.path.as_path()).or_insert(stamp);
    }

    let mut diff = FontSnapshotDiff::default();
    for (path, new_stamp) in &new_by_path {
        match old_by_path.get(path) {
            None => diff.added.push((*path).to_path_buf()),
            Some(old_stamp)
                if old_stamp.len_bytes != new_stamp.len_bytes
                    || old_stamp.modified_secs != new_stamp.modified_secs
                    || old_stamp.modified_nanos != new_stamp.modified_nanos =>
            {
                diff.changed.push((*path).to_path_buf());
            }
            Some(_) => {}
        }
    }
    for path in old_by_path.keys() {
        if !new_by_path.contains_key(path) {
            diff.removed.push((*path).to_path_buf());
        }
    }
    diff
}

/// Whether `new` differs from `old` at all — i.e. whether
/// [`diff_snapshots`] reports any added, removed, or changed path.
/// Convenience for a polling caller deciding whether to re-run the
/// load path.
pub fn fonts_changed(old: &[FontFileStamp], new: &[FontFileStamp]) -> bool {
    let diff = diff_snapshots(old, new);
    !diff.added.is_empty() || !diff.removed.is_empty() || !diff.changed.is_empty()
}

/// Poll [`user_fonts_dir`] for changes against the caller-held
/// `store` and replace the store with the fresh snapshot in one call:
/// takes [`snapshot_user_fonts`], diffs it against `*store` via
/// [`diff_snapshots`], stores the new snapshot back into `*store`,
/// and returns the diff (against the previous store contents).
///
/// An empty store therefore reports every current user font as
/// `added` on the first poll, and an unchanged directory reports the
/// default (all-empty) diff. A changed length or mtime at an existing
/// path reports as `changed`; see [`FontFileStamp`] for the
/// same-length/same-mtime limitation. No watcher or thread is
/// started — the caller owns the polling cadence and decides whether
/// to re-run the load path when the returned diff is non-empty.
/// [`poll_fonts_changed_in`] is the same poll over an explicit
/// directory.
pub fn poll_user_fonts_changed(store: &mut Vec<FontFileStamp>) -> FontSnapshotDiff {
    let new = snapshot_user_fonts();
    let diff = diff_snapshots(store, &new);
    *store = new;
    diff
}

/// [`poll_user_fonts_changed`] over an explicit `dir` instead of
/// [`user_fonts_dir`]: takes [`snapshot_fonts_explicit`], diffs it
/// against `*store` via [`diff_snapshots`], replaces `*store` with
/// the new snapshot, and returns the diff. A missing or unreadable
/// `dir` snapshots empty, so a previously non-empty store reports
/// every path as `removed`.
pub fn poll_fonts_changed_in(dir: &Path, store: &mut Vec<FontFileStamp>) -> FontSnapshotDiff {
    let new = snapshot_fonts_explicit(dir);
    let diff = diff_snapshots(store, &new);
    *store = new;
    diff
}

/// Every [`candidate_font_paths`] entry that currently exists as a
/// non-empty regular file, deduplicated in candidate order (first
/// occurrence wins).
///
/// This is an existence-level check only — `std::fs::metadata`
/// reporting `is_file()` with `len() > 0` (mirroring how
/// [`try_load_fonts`] skips empty files). No bytes are read and no
/// font parsing / [`egui::FontData`] construction happens, so
/// "available" is weaker than "loadable": a non-empty corrupt or
/// non-font file, or a file that `fs::read` then fails on (e.g.
/// permissions change between the metadata call and the read), is
/// listed here but skipped or fails in [`try_load_fonts`], which
/// additionally reads the bytes and registers them via
/// `FontData::from_owned`.
pub fn available_system_fonts() -> Vec<PathBuf> {
    available_system_fonts_with(&candidate_font_paths(), is_nonempty_file)
}

/// The first entry of [`available_system_fonts`], if any.
///
/// Existence-level only, like [`available_system_fonts`]: the result
/// is the first candidate present as a non-empty regular file, with
/// no read or font parsing. It is *not* necessarily the font
/// [`try_load_fonts`] loads — that function takes the first READABLE
/// candidate and registers its bytes with `FontData::from_owned`, so
/// a corrupt/non-font file (or one unreadable at read time) can be
/// reported here yet skipped or fail when actually loaded.
pub fn first_available_font() -> Option<PathBuf> {
    available_system_fonts().into_iter().next()
}

/// [`first_available_font`] over an injected user fonts directory:
/// the first candidate present as a non-empty regular file, with
/// `user_dir` taking the place of [`user_fonts_dir`] in the
/// candidate order.
///
/// Delegates to `candidate_font_paths_with_user` with no env
/// override (`None` — unlike [`candidate_font_paths`], this never
/// reads `$OPENREEL_FONT_PATH`, so the result depends only on the
/// compiled-in system guesses (`system_font_paths`), the fonts
/// listed in `user_dir` (`user_font_paths_in`), and what exists on
/// disk), followed by `available_system_fonts_with` over the
/// result, exactly as [`first_available_font`] filters
/// [`candidate_font_paths`]. User fonts therefore rank ahead of the
/// system CJK guesses and ahead of the Windows emoji-only last
/// resort (behind only the env override, which this helper does not
/// read), as in [`candidate_font_paths`]. An empty or missing
/// `user_dir` contributes no user fonts, so the result is then the
/// system-only fallback: the first non-empty system candidate, or
/// `None` when no system candidate exists on this machine.
///
/// Existence-level only, like [`first_available_font`]: no read or
/// font parsing, so a non-empty fake/corrupt file counts, while an
/// empty file does not (see [`available_system_fonts`]).
pub fn first_available_font_in(user_dir: &Path) -> Option<PathBuf> {
    let candidates = candidate_font_paths_with_user(
        None,
        &system_font_paths(),
        &user_font_paths_in(user_dir),
    );
    available_system_fonts_with(&candidates, is_nonempty_file)
        .into_iter()
        .next()
}

/// Every [`candidate_font_paths`] entry paired with whether it is
/// available (exists as a non-empty regular file, per
/// [`available_system_fonts`]), in candidate order — for diagnostics
/// UI. `false` covers missing paths, directories, empty files, and
/// metadata errors; `true` does not guarantee the file is readable or
/// a valid font (see [`available_system_fonts`]).
pub fn describe_font_candidates() -> Vec<(PathBuf, bool)> {
    describe_font_candidates_with(&candidate_font_paths(), is_nonempty_file)
}

/// Pure core of [`available_system_fonts`] over already-read
/// candidates plus an injected existence predicate, so the filtering,
/// ordering, and dedup rules are testable without touching the
/// filesystem (or mutating process environment). Duplicates collapse
/// to their first occurrence, as in [`candidate_font_paths`].
fn available_system_fonts_with<F: Fn(&Path) -> bool>(
    candidates: &[PathBuf],
    exists_nonempty: F,
) -> Vec<PathBuf> {
    let mut available: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        if !available.contains(candidate) && exists_nonempty(candidate.as_path()) {
            available.push(candidate.clone());
        }
    }
    available
}

/// Pure core of [`describe_font_candidates`]: each candidate paired
/// with the injected predicate's verdict, in order.
fn describe_font_candidates_with<F: Fn(&Path) -> bool>(
    candidates: &[PathBuf],
    exists_nonempty: F,
) -> Vec<(PathBuf, bool)> {
    candidates
        .iter()
        .map(|candidate| (candidate.clone(), exists_nonempty(candidate.as_path())))
        .collect()
}

/// Existence-level availability: `path` is a regular file with
/// non-zero length, per `fs::metadata`. Mirrors `read_first_font`'s
/// rule that empty files are skipped, without reading any bytes.
fn is_nonempty_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.len() > 0)
        .unwrap_or(false)
}

/// First existing candidate that `read` successfully returns non-empty
/// bytes for, paired with those bytes. Candidates that do not exist,
/// fail to read, or are empty are skipped, in order. This is the pure
/// (filesystem-access-injected) core of [`try_load_fonts`].
fn read_first_font<E: Fn(&Path) -> bool, R: Fn(&Path) -> Option<Vec<u8>>>(
    candidates: &[PathBuf],
    exists: E,
    read: R,
) -> Option<(PathBuf, Vec<u8>)> {
    for candidate in candidates {
        if !exists(candidate.as_path()) {
            continue;
        }
        if let Some(bytes) = read(candidate.as_path()) {
            if !bytes.is_empty() {
                return Some((candidate.clone(), bytes));
            }
        }
    }
    None
}

/// Append [`SYSTEM_FONT_NAME`] as the last fallback of both the
/// `Proportional` and `Monospace` families (in that order), unless
/// already present. Appending last keeps built-ins primary; for
/// `Monospace` it only supplies glyphs the built-in mono fonts lack.
fn append_system_font_fallback(fonts: &mut egui::FontDefinitions) {
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        let list = fonts.families.entry(family).or_default();
        if !list.iter().any(|name| name == SYSTEM_FONT_NAME) {
            list.push(SYSTEM_FONT_NAME.to_owned());
        }
    }
}

/// `FontDefinitions::default()` plus `font_bytes` registered as
/// [`SYSTEM_FONT_NAME`] and appended as the last `Proportional` and
/// `Monospace` fallback (never inserted at the front, so built-in fonts
/// keep priority for the glyphs they cover). Face index 0, per
/// `FontData::from_owned`: the regular face of `.ttc` collections.
fn font_definitions_with(font_bytes: Vec<u8>) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        SYSTEM_FONT_NAME.to_owned(),
        egui::FontData::from_owned(font_bytes),
    );
    append_system_font_fallback(&mut fonts);
    fonts
}

/// Outcome of the most recent font-load attempt — [`try_load_fonts`],
/// a direct [`register_font`] call, or [`record_font_load_failed`]
/// (see [`last_font_load_status`]).
///
/// Before any attempt this is the default: `loaded_path == None`,
/// `registered == false`, `attempted == false`. After an attempt,
/// `attempted` is `true`; `registered` is `true` exactly when a font
/// was registered with the [`egui::Context`], in which case
/// `loaded_path` is the path that was registered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FontLoadStatus {
    /// Path registered with the context by the last attempt, or
    /// `None` when nothing was registered (no attempt yet, or no
    /// candidate existed / could be read).
    pub loaded_path: Option<PathBuf>,
    /// Whether the last completed attempt registered a font via
    /// `Context::set_fonts`. Invariant after an attempt:
    /// `registered == loaded_path.is_some()`.
    pub registered: bool,
    /// Whether a logical load attempt has been recorded: at least one
    /// [`try_load_fonts`] call completed, or [`register_font`] was
    /// called directly.
    pub attempted: bool,
}

/// Process-wide record of the most recent [`try_load_fonts`] outcome.
/// Written exactly once per call, at completion (see the module docs
/// for the async/T934 recording rule: record at registration time,
/// not per candidate read).
static LAST_FONT_LOAD: OnceLock<Mutex<FontLoadStatus>> = OnceLock::new();

/// Lock recovering from poisoning (repo-wide pattern): the status
/// must stay readable/writable even if a thread panicked holding it.
fn lock_last_font_load() -> MutexGuard<'static, FontLoadStatus> {
    LAST_FONT_LOAD
        .get_or_init(|| Mutex::new(FontLoadStatus::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Replace the recorded status with `status` (final outcome only).
fn record_font_load(status: FontLoadStatus) {
    *lock_last_font_load() = status;
}

/// Clone snapshot of the outcome recorded by the most recent
/// [`try_load_fonts`] or [`register_font`] call in this process.
///
/// Before any call this is [`FontLoadStatus::default`] (`attempted ==
/// false`, `registered == false`, `loaded_path == None`). Afterwards
/// `attempted` is `true`, and `registered == loaded_path.is_some()`
/// — a registered path on success, `None` when no candidate existed
/// or could be read (or empty bytes were passed to [`register_font`]).
/// Per-candidate read failures are not recorded; only the final
/// outcome of each attempt is, at registration time. [`load_fonts`]
/// delegates to [`try_load_fonts`], so it updates this snapshot too,
/// as does [`record_font_load_failed`] for async arrivals that never
/// reach registration. The read half never writes this snapshot:
/// neither [`load_font_bytes_from_candidates`] nor
/// [`spawn_font_loader`] ever writes it.
pub fn last_font_load_status() -> FontLoadStatus {
    lock_last_font_load().clone()
}

/// Record a failed font-load attempt that never reaches registration
/// (MIGRATION 3.17.5): the async loader returning `None` (no
/// candidate could be read) or a disconnected loader channel. This
/// snapshots exactly the same failure status as [`try_load_fonts`]'s
/// no-candidate path — `attempted == true`, `registered == false`,
/// `loaded_path == None` — and touches no [`egui::Context`].
///
/// `reason` is a diagnostic label for the caller's own logging;
/// [`FontLoadStatus`] has no reason field, so it is not stored.
pub fn record_font_load_failed(reason: &str) {
    let _ = reason;
    record_font_load(FontLoadStatus {
        loaded_path: None,
        registered: false,
        attempted: true,
    });
}

/// Read (but do not register) the first readable candidate font:
/// the [`candidate_font_paths`] entries in order, skipping missing,
/// unreadable, and empty files. Returns the candidate's path paired
/// with its bytes (guaranteed non-empty), or `None` when no candidate
/// could be read.
///
/// This is the blocking read half of [`try_load_fonts`], split out so
/// callers can do the read on a background thread (see
/// [`spawn_font_loader`]) and register the bytes later via
/// [`register_font`]. It touches no [`egui::Context`] and records no
/// [`FontLoadStatus`] — recording happens at registration time (see
/// the module docs).
pub fn load_font_bytes_from_candidates() -> Option<(PathBuf, Vec<u8>)> {
    load_font_bytes_from_candidates_with(&candidate_font_paths())
}

/// Core of [`load_font_bytes_from_candidates`] over an injected
/// candidate list, mirroring the `candidate_font_paths_with` pure-core
/// pattern so the read order is testable with temp files instead of
/// the host's real candidates / environment. The filesystem access
/// itself is real (`is_file` + `fs::read`, via `read_first_font`):
/// candidates are skipped when they are not regular files (missing,
/// directories), fail to read, or read as empty.
pub(crate) fn load_font_bytes_from_candidates_with(
    candidates: &[PathBuf],
) -> Option<(PathBuf, Vec<u8>)> {
    read_first_font(
        candidates,
        |path: &Path| path.is_file(),
        |path: &Path| std::fs::read(path).ok(),
    )
}

/// Register already-read font `bytes` on `ctx` as the last
/// `Proportional` and `Monospace` fallbacks (see module docs), and
/// record the outcome in [`last_font_load_status`] at registration
/// time. `path` is not read; it is reported as the recorded
/// `loaded_path` on success.
///
/// Returns `true` iff `ctx.set_fonts(...)` was applied, i.e. iff
/// `bytes` is non-empty. Empty bytes return `false` and leave `ctx`
/// untouched (a failure outcome is still recorded).
///
/// No validation is added: egui 0.29's `FontData::from_owned` merely
/// wraps the `Vec<u8>` (infallible for any bytes) and parsing happens
/// lazily later, so non-empty corrupt / non-font bytes register
/// (`true`) here and only fail — typically panic in egui's font
/// parsing, or tofu — when the definitions are consumed. That is the
/// pre-existing [`try_load_fonts`] behaviour, unchanged by the split.
///
/// Safe to call mid-run: the new definitions become active at the
/// start of the next egui pass. `set_fonts` itself requests no
/// repaint, so a mid-run caller should schedule one if it wants the
/// swap promptly.
pub fn register_font(ctx: &egui::Context, path: &Path, bytes: Vec<u8>) -> bool {
    if bytes.is_empty() {
        record_font_load_failed("empty font bytes");
        return false;
    }
    ctx.set_fonts(font_definitions_with(bytes));
    record_font_load(FontLoadStatus {
        loaded_path: Some(path.to_path_buf()),
        registered: true,
        attempted: true,
    });
    true
}

/// Spawn the named `openreel-font-loader` reader thread: it resolves
/// candidates and reads the first readable font
/// ([`load_font_bytes_from_candidates`]), sends the result exactly
/// once (`Some((path, bytes))`, or `None` when no candidate could be
/// read), and exits, dropping its sender so the channel then
/// disconnects.
///
/// The thread handle is deliberately detached (not returned or
/// joined): callers poll the receiver non-blockingly (`try_recv`),
/// and shutdown never waits on a font read. If the receiver is
/// dropped early, the thread's single `send` simply fails and is
/// ignored. Thread naming makes any reader panic attributable in
/// crash logs (the crash hook records `thread: <name>`).
///
/// Spawn-failure fallback: if `Builder::spawn` fails, the read is
/// performed inline on the calling thread and sent before this
/// returns, so the caller blocks for the read duration only on that
/// rare OS-failure path. Receiver semantics are unchanged — it
/// always yields exactly one `Ok(Some(..))` / `Ok(None)` (never a
/// disconnect for spawn failure). A reader *panic* before sending
/// still surfaces as `Err(Disconnected)` on the receiver.
///
/// Neither this spawner nor the read it runs records
/// [`FontLoadStatus`]; completion is recorded by [`register_font`]
/// on registration (or, when the arrival never registers — `None` /
/// disconnected — by the consumer via [`record_font_load_failed`]),
/// never at read start.
pub fn spawn_font_loader() -> Receiver<Option<(PathBuf, Vec<u8>)>> {
    let (tx, rx) = mpsc::channel();
    let thread_tx = tx.clone();
    match std::thread::Builder::new()
        .name("openreel-font-loader".to_owned())
        .spawn(move || {
            let _ = thread_tx.send(load_font_bytes_from_candidates());
        }) {
        Ok(_handle) => {
            // Detached: dropping the handle detaches the thread, and
            // dropping our sender lets the channel disconnect once
            // the thread has sent its single message and exited.
            drop(tx);
        }
        Err(_spawn_error) => {
            // Synchronous fallback: read on the calling thread and
            // send before returning, so the receiver always yields
            // its single `Ok(..)` (see doc comment).
            let _ = tx.send(load_font_bytes_from_candidates());
        }
    }
    rx
}

/// Load the first available system CJK font (see
/// [`candidate_font_paths`]) into `ctx` as `Proportional` and
/// `Monospace` fallbacks.
///
/// Returns the path that was loaded, or `None` when no candidate
/// exists / could be read (in which case `ctx` is left untouched and
/// egui's built-in fonts remain in effect). Either way the final
/// outcome is recorded for [`last_font_load_status`] (see
/// [`FontLoadStatus`]) exactly once per call: the no-candidate
/// failure here, and success at registration time via
/// [`register_font`] after `ctx.set_fonts(...)`. The read itself
/// ([`load_font_bytes_from_candidates`]) records nothing.
pub fn try_load_fonts(ctx: &egui::Context) -> Option<PathBuf> {
    let Some((path, bytes)) = load_font_bytes_from_candidates() else {
        record_font_load_failed("no readable system CJK font candidate");
        return None;
    };
    // `bytes` is non-empty by the loader's guarantee, so registration
    // applies (and records the success) in practice. The `false`
    // branch is defensive: `register_font` has already recorded the
    // failure outcome in that case.
    if register_font(ctx, &path, bytes) {
        Some(path)
    } else {
        None
    }
}

/// Convenience wrapper over [`try_load_fonts`]: `true` iff a system
/// font was loaded into `ctx`. Inherits [`try_load_fonts`]' load-status
/// recording (see [`last_font_load_status`]).
pub fn load_fonts(ctx: &egui::Context) -> bool {
    try_load_fonts(ctx).is_some()
}

/// Serializes the tests that write the process-wide
/// `LAST_FONT_LOAD` snapshot (`try_load_fonts`/`load_fonts`,
/// `register_font`, `record_font_load_failed`, and the app's
/// `poll_font` test, which drives all three), so a parallel test
/// cannot overwrite the snapshot between a call and its status
/// assertions. Tests that only read files or only spawn the loader
/// never record and need no lock. Poison is recovered from, matching
/// the production lock pattern. Test-only and `pub(crate)` so the
/// app module's tests can share the same lock.
#[cfg(test)]
static STATUS_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn lock_status_test() -> MutexGuard<'static, ()> {
    STATUS_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|name| PathBuf::from(*name)).collect()
    }

    // The status-test lock (`lock_status_test`, shared with the app
    // module's `poll_font` test) lives on the parent module above.

    #[test]
    fn env_override_wins_and_comes_first() {
        let system = paths(&["/System/Library/Fonts/PingFang.ttc", "/fonts/b.ttc"]);
        let candidates = candidate_font_paths_with(Some("/custom/my-font.ttc"), &system);
        assert_eq!(
            candidates,
            paths(&[
                "/custom/my-font.ttc",
                "/System/Library/Fonts/PingFang.ttc",
                "/fonts/b.ttc",
            ])
        );
    }

    #[test]
    fn blank_override_is_ignored() {
        let system = paths(&["/fonts/a.ttc"]);
        for blank in [None, Some(""), Some("   "), Some("\t\n")] {
            assert_eq!(candidate_font_paths_with(blank, &system), system);
        }
    }

    #[test]
    fn override_is_trimmed_and_deduplicated() {
        let system = paths(&["/fonts/a.ttc", "/fonts/b.ttc"]);
        let candidates = candidate_font_paths_with(Some("  /fonts/b.ttc  "), &system);
        assert_eq!(candidates, paths(&["/fonts/b.ttc", "/fonts/a.ttc"]));
    }

    #[test]
    fn system_order_preserved_without_override() {
        let system = paths(&["/fonts/a.ttc", "/fonts/b.ttc", "/fonts/a.ttc"]);
        // Duplicate system entries collapse to their first occurrence.
        assert_eq!(
            candidate_font_paths_with(None, &system),
            paths(&["/fonts/a.ttc", "/fonts/b.ttc"])
        );
    }

    #[test]
    fn read_first_font_skips_missing_unreadable_and_empty() {
        let candidates = paths(&[
            "/fonts/a.ttc",
            "/fonts/b.ttc",
            "/fonts/c.ttc",
            "/fonts/d.ttc",
        ]);
        let existing: HashSet<PathBuf> =
            paths(&["/fonts/b.ttc", "/fonts/c.ttc", "/fonts/d.ttc"])
                .into_iter()
                .collect();
        let read = |p: &Path| match p.to_str() {
            Some("/fonts/b.ttc") => None,               // exists, but unreadable
            Some("/fonts/c.ttc") => Some(Vec::<u8>::new()), // exists, but empty
            _ => Some(vec![1, 2, 3]),
        };
        assert_eq!(
            read_first_font(&candidates, |p| existing.contains(p), read),
            Some((PathBuf::from("/fonts/d.ttc"), vec![1, 2, 3]))
        );
        assert_eq!(
            read_first_font(&candidates, |_| false, |_| Some(vec![1u8])),
            None
        );
        assert_eq!(read_first_font(&[], |_| true, |_| Some(vec![1u8])), None);
    }

    #[test]
    fn font_definitions_with_appends_system_fallback_to_both_families() {
        let baseline = egui::FontDefinitions::default();
        let baseline_proportional = baseline
            .families
            .get(&egui::FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        let baseline_monospace = baseline
            .families
            .get(&egui::FontFamily::Monospace)
            .cloned()
            .unwrap_or_default();

        let fonts = font_definitions_with(vec![0xDE, 0xAD]);

        // Font bytes registered under SYSTEM_FONT_NAME, face index 0.
        let data = &fonts.font_data[SYSTEM_FONT_NAME];
        assert_eq!(data.font.to_vec(), vec![0xDE, 0xAD]);
        assert_eq!(data.index, 0);

        // Built-in Proportional order preserved, system font appended last.
        let proportional = fonts.families.get(&egui::FontFamily::Proportional).unwrap();
        assert_eq!(
            &proportional[..baseline_proportional.len()],
            baseline_proportional.as_slice()
        );
        assert_eq!(proportional.len(), baseline_proportional.len() + 1);
        assert_eq!(proportional.last().map(String::as_str), Some(SYSTEM_FONT_NAME));

        // Monospace was previously untouched; now appended last in both,
        // with the built-in prefix preserved.
        let monospace = fonts.families.get(&egui::FontFamily::Monospace).unwrap();
        assert_eq!(
            &monospace[..baseline_monospace.len()],
            baseline_monospace.as_slice()
        );
        assert_eq!(monospace.len(), baseline_monospace.len() + 1);
        assert_eq!(monospace.last().map(String::as_str), Some(SYSTEM_FONT_NAME));
    }

    #[test]
    fn append_system_font_fallback_preserves_custom_families_and_dedupes() {
        let mut fonts = egui::FontDefinitions::default();
        fonts.families.insert(egui::FontFamily::Proportional, vec!["custom-prop".to_owned()]);
        // System font already present mid-list in Monospace: not duplicated/moved.
        fonts.families.insert(
            egui::FontFamily::Monospace,
            vec!["custom-mono".to_owned(), SYSTEM_FONT_NAME.to_owned()],
        );

        append_system_font_fallback(&mut fonts);
        append_system_font_fallback(&mut fonts); // dedupe-guarded: no-op

        let proportional = fonts.families.get(&egui::FontFamily::Proportional).unwrap();
        assert_eq!(*proportional, vec!["custom-prop".to_owned(), SYSTEM_FONT_NAME.to_owned()]);
        let monospace = fonts.families.get(&egui::FontFamily::Monospace).unwrap();
        assert_eq!(*monospace, vec!["custom-mono".to_owned(), SYSTEM_FONT_NAME.to_owned()]);
    }

    // NOTE: no test below mutates `FONT_PATH_ENV` — like the tests
    // above, env-dependent ordering is exercised through the pure
    // `candidate_font_paths_with` core, so tests stay parallel-safe.

    #[test]
    fn available_dedupes_and_preserves_order_with_override_first() {
        // Env override duplicating a system guess: `candidate_font_paths`
        // already dedupes it to the front; `available_..._with` dedupes too.
        let system = paths(&["/fonts/a.ttc", "/fonts/b.ttc", "/fonts/c.ttc"]);
        let candidates = candidate_font_paths_with(Some("/fonts/b.ttc"), &system);
        assert_eq!(
            candidates,
            paths(&["/fonts/b.ttc", "/fonts/a.ttc", "/fonts/c.ttc"])
        );

        let available = available_system_fonts_with(&candidates, |p| {
            p == Path::new("/fonts/a.ttc") || p == Path::new("/fonts/b.ttc")
        });
        // Override (b) stays first, (c) filtered out as missing/empty.
        assert_eq!(available, paths(&["/fonts/b.ttc", "/fonts/a.ttc"]));
        assert_eq!(
            available.iter().next().map(PathBuf::as_path),
            Some(Path::new("/fonts/b.ttc"))
        );

        // Raw duplicate candidates collapse to their first occurrence.
        let dupes = paths(&[
            "/fonts/b.ttc",
            "/fonts/a.ttc",
            "/fonts/b.ttc",
            "/fonts/c.ttc",
            "/fonts/a.ttc",
        ]);
        assert_eq!(
            available_system_fonts_with(&dupes, |p| p != Path::new("/fonts/c.ttc")),
            paths(&["/fonts/b.ttc", "/fonts/a.ttc"])
        );
    }

    #[test]
    fn available_and_describe_handle_blank_override_and_empty_candidates() {
        let system = paths(&["/fonts/a.ttc", "/fonts/b.ttc"]);
        for blank in [None, Some(""), Some("   "), Some("\t\n")] {
            let candidates = candidate_font_paths_with(blank, &system);
            assert_eq!(candidates, system);
            assert_eq!(available_system_fonts_with(&candidates, |_| true), system);
        }
        assert_eq!(available_system_fonts_with(&[], |_| true), Vec::<PathBuf>::new());
        assert_eq!(
            available_system_fonts_with(&system, |_| false),
            Vec::<PathBuf>::new()
        );
        assert_eq!(
            describe_font_candidates_with(&[], |_| true),
            Vec::<(PathBuf, bool)>::new()
        );
    }

    #[test]
    fn describe_reports_each_candidate_in_order() {
        // Override duplicate collapses (via `candidate_font_paths_with`)
        // and is described once, first.
        let system = paths(&["/fonts/a.ttc", "/fonts/b.ttc"]);
        let candidates = candidate_font_paths_with(Some("/fonts/b.ttc"), &system);
        assert_eq!(
            describe_font_candidates_with(&candidates, |p| p == Path::new("/fonts/b.ttc")),
            vec![
                (PathBuf::from("/fonts/b.ttc"), true),
                (PathBuf::from("/fonts/a.ttc"), false),
            ]
        );

        let candidates = paths(&["/fonts/a.ttc", "/fonts/b.ttc", "/fonts/c.ttc"]);
        assert_eq!(
            describe_font_candidates_with(&candidates, |p| p != Path::new("/fonts/b.ttc")),
            vec![
                (PathBuf::from("/fonts/a.ttc"), true),
                (PathBuf::from("/fonts/b.ttc"), false),
                (PathBuf::from("/fonts/c.ttc"), true),
            ]
        );
    }

    #[test]
    fn available_describe_and_first_agree_with_candidates_on_disk() {
        // No env mutation (and no assumption about which fonts exist on
        // this machine): invariants must hold for whatever
        // `candidate_font_paths()` returns here.
        let candidates = candidate_font_paths();
        let available = available_system_fonts();
        let described = describe_font_candidates();

        assert_eq!(
            described.iter().map(|(path, _)| path).collect::<Vec<_>>(),
            candidates.iter().collect::<Vec<_>>()
        );
        for (path, is_available) in &described {
            assert_eq!(*is_available, is_nonempty_file(path));
        }
        assert_eq!(
            available,
            described
                .iter()
                .filter(|entry| entry.1)
                .map(|entry| entry.0.clone())
                .collect::<Vec<_>>()
        );
        // Subsequence of candidates (order preserved), deduplicated,
        // and every entry really is a non-empty regular file.
        assert_eq!(
            available,
            candidates
                .iter()
                .filter(|candidate| available.contains(*candidate))
                .cloned()
                .collect::<Vec<_>>()
        );
        let unique: HashSet<&PathBuf> = available.iter().collect();
        assert_eq!(unique.len(), available.len());
        assert!(available.iter().all(|path| is_nonempty_file(path)));
        assert_eq!(first_available_font(), available.first().cloned());
    }

    #[test]
    fn first_available_font_in_temp_user_dir_with_fake_font() {
        // Fake (non-font) bytes count: existence-level only. T2365:
        // user fonts now rank ahead of every system guess, and this
        // helper reads no env override, so the (sole) non-empty user
        // font deterministically comes first on any machine —
        // assert both the candidate-core agreement and that exact
        // user-dir-first winner.
        let root = temp_install_root("firstfontin");
        let fonts_dir = root.join("userfonts");
        std::fs::create_dir_all(&fonts_dir).unwrap();
        let fake = fonts_dir.join("fake.ttf");
        std::fs::write(&fake, [1, 2, 3]).unwrap();
        assert_eq!(user_font_paths_in(&fonts_dir), vec![fake.clone()]);

        let candidates = candidate_font_paths_with_user(
            None,
            &system_font_paths(),
            &user_font_paths_in(&fonts_dir),
        );
        assert!(candidates.contains(&fake));
        let expected = candidates
            .iter()
            .find(|path| is_nonempty_file(path.as_path()))
            .cloned();

        let result = first_available_font_in(&fonts_dir);
        assert_eq!(result, expected);
        // User-dir-first: the fake outranks any system candidate
        // present on this machine.
        assert_eq!(result, Some(fake));
        assert!(result.as_deref().is_some_and(is_nonempty_file));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn first_available_font_in_empty_missing_and_empty_file_fall_back_to_system_only() {
        // System-only fallback precedent (machine-independent, as in
        // `available_describe_and_first_agree_with_candidates_on_disk`):
        // no usable user font means the first non-empty system
        // candidate — `None` on a host with none present.
        let root = temp_install_root("firstfontinempty");
        let fonts_dir = root.join("userfonts");
        std::fs::create_dir_all(&fonts_dir).unwrap();
        let system_only = system_font_paths()
            .into_iter()
            .find(|path| is_nonempty_file(path.as_path()));

        // Empty directory: no user fonts to contribute.
        assert_eq!(first_available_font_in(&fonts_dir), system_only);
        // Missing directory: same (the listing yields no user fonts).
        assert_eq!(first_available_font_in(&root.join("missing")), system_only);
        // Only an empty user file: skipped like an empty candidate
        // in `available_system_fonts`, so still the system fallback.
        std::fs::write(fonts_dir.join("empty.ttf"), b"").unwrap();
        assert_eq!(first_available_font_in(&fonts_dir), system_only);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn is_nonempty_file_distinguishes_missing_empty_and_nonempty() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!(
            "openreel-fonts-test-{}-nonempty.ttc",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        assert!(!is_nonempty_file(&path)); // missing
        std::fs::write(&path, b"").unwrap();
        assert!(!is_nonempty_file(&path)); // present but empty (len == 0)
        std::fs::write(&path, [1, 2, 3]).unwrap();
        assert!(is_nonempty_file(&path)); // present and non-empty
        assert!(!is_nonempty_file(&dir)); // directory, not a regular file

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn font_load_status_default_is_never_attempted() {
        // Pure default (not the process-wide snapshot): the global
        // starts here, but asserting that on `last_font_load_status()`
        // would be order-dependent across parallel tests.
        let status = FontLoadStatus::default();
        assert_eq!(status.loaded_path, None);
        assert!(!status.registered);
        assert!(!status.attempted);
    }

    #[test]
    fn try_load_fonts_records_final_outcome_and_load_fonts_inherits_it() {
        // `LAST_FONT_LOAD` is process-wide and tests run in parallel,
        // so this test must tolerate prior state instead of asserting
        // the pre-load default on the global. It holds
        // `STATUS_TEST_LOCK` for its whole body (shared with the
        // other snapshot-writing tests: `register_font`,
        // `record_font_load_failed`, and the app's `poll_font`
        // test) so no parallel test overwrites the
        // snapshot between the calls and reads below, and it does not
        // mutate `FONT_PATH_ENV`. Which outcome occurs is
        // machine-dependent (a system CJK font on a dev machine vs
        // none on CI), so only cross-field consistency and agreement
        // with the return value are asserted. This still pins the
        // refactored call path: `try_load_fonts` reads via
        // `load_font_bytes_from_candidates` and registers (recording
        // the success) via `register_font`.
        // `egui::Context::default()` is usable headless: `set_fonts`
        // needs no display.
        let _status_guard = lock_status_test();
        let result = try_load_fonts(&egui::Context::default());
        let status = last_font_load_status();
        assert!(status.attempted);
        assert_eq!(status.loaded_path, result);
        assert_eq!(status.registered, status.loaded_path.is_some());

        // The `load_fonts` wrapper delegates to `try_load_fonts` and
        // inherits the recording (same consistency invariants).
        let loaded = load_fonts(&egui::Context::default());
        let status = last_font_load_status();
        assert!(status.attempted);
        assert_eq!(status.registered, status.loaded_path.is_some());
        assert_eq!(loaded, status.loaded_path.is_some());
    }

    #[test]
    fn load_font_bytes_with_first_readable_wins_skipping_missing_dir_and_empty() {
        // Real temp files (distinct names per test: tests run in
        // parallel in one process). Order: missing, directory,
        // empty, first readable, second readable — the first
        // readable's bytes must win.
        let dir = std::env::temp_dir();
        let tag = format!("openreel-fonts-loadbytes-{}", std::process::id());
        let missing = dir.join(format!("{tag}-missing.ttc"));
        let empty = dir.join(format!("{tag}-empty.ttc"));
        let first = dir.join(format!("{tag}-first.ttc"));
        let second = dir.join(format!("{tag}-second.ttc"));
        for path in [&missing, &empty, &first, &second] {
            let _ = std::fs::remove_file(path);
        }
        std::fs::write(&empty, b"").unwrap();
        std::fs::write(&first, [1, 2, 3]).unwrap();
        std::fs::write(&second, [9, 9]).unwrap();

        let candidates = vec![
            missing.clone(),
            dir.clone(), // directory: not a regular file, skipped
            empty.clone(),
            first.clone(),
            second.clone(),
        ];
        assert_eq!(
            load_font_bytes_from_candidates_with(&candidates),
            Some((first.clone(), vec![1, 2, 3]))
        );

        for path in [&empty, &first, &second] {
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn load_font_bytes_with_none_when_no_candidate_readable() {
        let dir = std::env::temp_dir();
        let tag = format!("openreel-fonts-loadbytesnone-{}", std::process::id());
        let missing = dir.join(format!("{tag}-missing.ttc"));
        let empty = dir.join(format!("{tag}-empty.ttc"));
        for path in [&missing, &empty] {
            let _ = std::fs::remove_file(path);
        }
        std::fs::write(&empty, b"").unwrap();

        // Missing + directory + empty: nothing readable.
        let candidates = vec![missing, dir, empty.clone()];
        assert_eq!(load_font_bytes_from_candidates_with(&candidates), None);
        assert_eq!(load_font_bytes_from_candidates_with(&[]), None);

        let _ = std::fs::remove_file(&empty);
    }

    #[test]
    fn register_font_rejects_empty_and_applies_nonempty_recording_status() {
        // Holds the same lock as the `try_load_fonts` status test:
        // both write the process-wide snapshot.
        let _status_guard = lock_status_test();
        let ctx = egui::Context::default();

        // Empty bytes: not applied, and the recorded outcome is the
        // attempted-but-unregistered failure.
        assert!(!register_font(&ctx, Path::new("fake.ttc"), Vec::new()));
        let status = last_font_load_status();
        assert!(status.attempted);
        assert!(!status.registered);
        assert_eq!(status.loaded_path, None);

        // Non-empty (fake) bytes: applied and recorded at
        // registration time. Safe headless because `set_fonts` only
        // stores pending definitions — this test must never begin a
        // pass, which would parse the fake bytes and panic.
        assert!(register_font(&ctx, Path::new("fake.ttc"), vec![1, 2, 3]));
        let status = last_font_load_status();
        assert!(status.attempted);
        assert!(status.registered);
        assert_eq!(status.loaded_path, Some(PathBuf::from("fake.ttc")));
    }

    #[test]
    fn record_font_load_failed_records_attempted_unregistered_failure() {
        // Holds the same lock as the other snapshot-writing tests.
        let _status_guard = lock_status_test();

        // Seed a success first, so the failure overwrite below is
        // observable (registering fake bytes only stores pending
        // definitions — safe headless, as in the test above).
        let ctx = egui::Context::default();
        assert!(register_font(&ctx, Path::new("fake.ttc"), vec![1, 2, 3]));
        let status = last_font_load_status();
        assert!(status.attempted);
        assert!(status.registered);
        assert_eq!(status.loaded_path, Some(PathBuf::from("fake.ttc")));

        // Async `None` arrival: no candidate could be read. The
        // recorded outcome is exactly `try_load_fonts`' no-candidate
        // failure snapshot.
        record_font_load_failed("no readable system CJK font candidate");
        let status = last_font_load_status();
        assert!(status.attempted);
        assert!(!status.registered);
        assert_eq!(status.loaded_path, None);

        // Disconnected arrival: same snapshot, whatever the reason.
        record_font_load_failed("font loader disconnected before sending");
        let status = last_font_load_status();
        assert!(status.attempted);
        assert!(!status.registered);
        assert_eq!(status.loaded_path, None);
    }

    #[test]
    fn spawn_font_loader_sends_once_then_disconnects() {
        // Host-dependent payload (a dev machine may have a system CJK
        // font, a CI runner may not): assert only the shape — one
        // delivery within the timeout, either `None` or a
        // `(path, bytes)` pair with an existing path and non-empty
        // bytes — then disconnection (all senders dropped).
        let rx = spawn_font_loader();
        let first = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("font loader must send exactly once within 5s");
        if let Some((path, bytes)) = &first {
            assert!(!bytes.is_empty());
            assert!(path.is_file(), "loaded path {path:?} must exist");
        }
        assert!(matches!(
            rx.recv_timeout(std::time::Duration::from_secs(5)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    /// Unique-per-test temp root for the install tests (tests run in
    /// parallel in one process, so each test passes its own tag).
    /// Cleared up front; callers remove it again at the end.
    fn temp_install_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "openreel-fonts-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn user_fonts_dir_is_nonempty_with_platform_shape() {
        let dir = user_fonts_dir();
        assert!(!dir.as_os_str().is_empty());
        #[cfg(target_os = "windows")]
        assert!(
            dir.ends_with(Path::new(r"Microsoft\Windows\Fonts")),
            "{dir:?}"
        );
        #[cfg(target_os = "macos")]
        assert!(dir.ends_with(Path::new("Library").join("Fonts")), "{dir:?}");
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        assert!(dir.ends_with("fonts"), "{dir:?}");
    }

    #[test]
    fn user_fonts_dir_with_platform_fallbacks() {
        #[cfg(target_os = "windows")]
        {
            assert_eq!(
                user_fonts_dir_with(Some(Path::new(r"C:\Users\u\AppData\Local")), None, None),
                PathBuf::from(r"C:\Users\u\AppData\Local\Microsoft\Windows\Fonts")
            );
            assert_eq!(
                user_fonts_dir_with(None, Some(Path::new(r"C:\Users\u")), None),
                PathBuf::from(r"C:\Users\u\AppData\Local\Microsoft\Windows\Fonts")
            );
            let bare = user_fonts_dir_with(None, None, None);
            assert!(!bare.as_os_str().is_empty());
            assert_eq!(bare.file_name().and_then(|n| n.to_str()), Some("Fonts"));
        }
        #[cfg(target_os = "macos")]
        {
            // XDG/LOCALAPPDATA are ignored on macOS.
            assert_eq!(
                user_fonts_dir_with(
                    Some(Path::new("/localappdata")),
                    Some(Path::new("/Users/u")),
                    Some(Path::new("/xdg-data"))
                ),
                PathBuf::from("/Users/u/Library/Fonts")
            );
            let bare = user_fonts_dir_with(None, None, None);
            assert!(!bare.as_os_str().is_empty());
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            assert_eq!(
                user_fonts_dir_with(None, Some(Path::new("/home/u")), Some(Path::new("/xdg-data"))),
                PathBuf::from("/xdg-data/fonts")
            );
            assert_eq!(
                user_fonts_dir_with(None, Some(Path::new("/home/u")), None),
                PathBuf::from("/home/u/.local/share/fonts")
            );
            let bare = user_fonts_dir_with(None, None, None);
            assert!(!bare.as_os_str().is_empty());
            assert!(bare.ends_with("fonts"), "{bare:?}");
        }
    }

    #[test]
    fn user_fonts_dir_exists_in_true_for_existing_tempdir() {
        let root = temp_install_root("existsdir");
        let dir = root.join("userfonts");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(dir.is_dir());
        assert!(user_fonts_dir_exists_in(&dir));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn user_fonts_dir_exists_in_false_for_file_at_path() {
        let root = temp_install_root("existsfile");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("userfonts");
        std::fs::write(&file, [1, 2, 3]).unwrap();
        assert!(file.is_file());
        // is_dir only: a regular file at the path counts as not existing.
        assert!(!user_fonts_dir_exists_in(&file));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn user_fonts_dir_exists_in_false_for_missing_dir() {
        let root = temp_install_root("existsmissing");
        std::fs::create_dir_all(&root).unwrap();
        let missing = root.join("no-such-dir");
        assert!(!missing.exists());
        assert!(!user_fonts_dir_exists_in(&missing));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn user_fonts_dir_exists_matches_user_fonts_dir_is_dir() {
        assert_eq!(user_fonts_dir_exists(), user_fonts_dir().is_dir());
    }

    #[test]
    fn install_font_file_into_copies_into_created_dir() {
        let root = temp_install_root("installcopy");
        let src_dir = root.join("src");
        let dest_dir = root.join("userfonts");
        std::fs::create_dir_all(&src_dir).unwrap();
        // Upper-case extension: accepted (case-insensitive).
        let source = src_dir.join("MyFont.TTF");
        std::fs::write(&source, [1, 2, 3, 4]).unwrap();

        let dest = install_font_file_into(&source, &dest_dir).unwrap();
        assert_eq!(dest, dest_dir.join("MyFont.TTF"));
        assert_eq!(std::fs::read(&dest).unwrap(), vec![1, 2, 3, 4]);
        // Source is copied, not moved.
        assert_eq!(std::fs::read(&source).unwrap(), vec![1, 2, 3, 4]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_font_file_into_rejects_extension_missing_and_directory() {
        let root = temp_install_root("installbad");
        let src_dir = root.join("src");
        let dest_dir = root.join("userfonts");
        std::fs::create_dir_all(&src_dir).unwrap();

        for name in ["Wrong.woff", "noext", "Font.ttf.txt"] {
            let source = src_dir.join(name);
            std::fs::write(&source, [1]).unwrap();
            let error = install_font_file_into(&source, &dest_dir).unwrap_err();
            assert!(error.contains("unsupported font extension"), "{error}");
            assert!(error.contains("ttf"), "{error}");
        }

        let missing = src_dir.join("Missing.ttf");
        let error = install_font_file_into(&missing, &dest_dir).unwrap_err();
        assert!(error.contains("not a file"), "{error}");

        // A directory whose name ends in .ttf is not a regular file.
        let dir_source = src_dir.join("DirFont.ttf");
        std::fs::create_dir_all(&dir_source).unwrap();
        let error = install_font_file_into(&dir_source, &dest_dir).unwrap_err();
        assert!(error.contains("not a file"), "{error}");

        // Validation failures create nothing.
        assert!(!dest_dir.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_font_file_into_collision_errs_and_never_overwrites() {
        let root = temp_install_root("installcollision");
        let src_one = root.join("one");
        let src_two = root.join("two");
        let dest_dir = root.join("userfonts");
        std::fs::create_dir_all(&src_one).unwrap();
        std::fs::create_dir_all(&src_two).unwrap();
        let first_source = src_one.join("Same.ttf");
        let second_source = src_two.join("Same.ttf");
        std::fs::write(&first_source, [1]).unwrap();
        std::fs::write(&second_source, [2, 2]).unwrap();

        let dest = install_font_file_into(&first_source, &dest_dir).unwrap();
        let expected = format!("already installed: {}", dest.display());

        // Same-named source from elsewhere: refused, bytes untouched.
        assert_eq!(
            install_font_file_into(&second_source, &dest_dir).unwrap_err(),
            expected
        );
        // Re-installing the installed file itself: same refusal.
        assert_eq!(
            install_font_file_into(&dest, &dest_dir).unwrap_err(),
            expected
        );
        assert_eq!(std::fs::read(&dest).unwrap(), vec![1]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_font_file_into_size_cap_err_names_limit() {
        let root = temp_install_root("installcap");
        let src_dir = root.join("src");
        let dest_dir = root.join("userfonts");
        std::fs::create_dir_all(&src_dir).unwrap();
        let source = src_dir.join("Huge.ttf");
        // Sparse-ish oversized file: metadata length drives the cap,
        // so no 64 MiB of real bytes are needed.
        let file = std::fs::File::create(&source).unwrap();
        file.set_len(MAX_INSTALLED_FONT_BYTES + 1).unwrap();
        drop(file);

        let error = install_font_file_into(&source, &dest_dir).unwrap_err();
        assert!(error.contains("too large"), "{error}");
        assert!(error.contains("64 MiB"), "{error}");
        assert!(
            error.contains(&MAX_INSTALLED_FONT_BYTES.to_string()),
            "{error}"
        );
        assert!(!dest_dir.join("Huge.ttf").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_into_dest_dir_is_detected_by_is_installed_font_in() {
        let root = temp_install_root("installedcheck");
        let src_dir = root.join("src");
        let dest_dir = root.join("userfonts");
        std::fs::create_dir_all(&src_dir).unwrap();
        let source = src_dir.join("Check.ttf");
        std::fs::write(&source, [7]).unwrap();
        let dest = install_font_file_into(&source, &dest_dir).unwrap();

        // The installed path itself, and any same-named source
        // (documented namesake semantics), count as installed.
        assert!(is_installed_font_in(&dest, &dest_dir));
        let namesake_dir = root.join("elsewhere");
        std::fs::create_dir_all(&namesake_dir).unwrap();
        let namesake = namesake_dir.join("Check.ttf");
        std::fs::write(&namesake, [8]).unwrap();
        assert!(is_installed_font_in(&namesake, &dest_dir));

        // A name with nothing installed behind it does not, and
        // neither does a same-named directory in the fonts dir.
        assert!(!is_installed_font_in(&namesake_dir.join("Absent.ttf"), &dest_dir));
        std::fs::create_dir_all(dest_dir.join("Dir.ttf")).unwrap();
        assert!(!is_installed_font_in(&dest_dir.join("Dir.ttf"), &dest_dir));
        assert!(!is_installed_font_in(Path::new(".."), &dest_dir));

        // Public wrapper: path with no file name is never installed.
        assert!(!is_installed_font(Path::new("/")));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn font_magic_kind_matches_each_sfnt_magic_and_rejects_short_or_unknown() {
        // Each recognized sfnt magic, byte-for-byte.
        assert_eq!(font_magic_kind(&[0x00, 0x01, 0x00, 0x00]), Some("TrueType"));
        assert_eq!(font_magic_kind(b"OTTO"), Some("OpenType"));
        assert_eq!(font_magic_kind(b"ttcf"), Some("TrueTypeCollection"));
        assert_eq!(font_magic_kind(b"true"), Some("Legacy"));
        assert_eq!(font_magic_kind(b"typ1"), Some("Legacy"));
        // Only the first four bytes are examined.
        assert_eq!(
            font_magic_kind(&[0x00, 0x01, 0x00, 0x00, 0xFF, 0xFF]),
            Some("TrueType")
        );
        assert_eq!(font_magic_kind(b"OTTOextra"), Some("OpenType"));

        // Shorter than four bytes: no kind, whatever the prefix.
        assert_eq!(font_magic_kind(&[]), None);
        assert_eq!(font_magic_kind(&[0x00]), None);
        assert_eq!(font_magic_kind(&[0x00, 0x01, 0x00]), None);
        assert_eq!(font_magic_kind(b"OTT"), None);
        assert_eq!(font_magic_kind(b"ttc"), None);

        // Unknown magics, including near-misses and wrong case.
        assert_eq!(font_magic_kind(b"deadbeef"), None);
        assert_eq!(font_magic_kind(&[0x00, 0x01, 0x00, 0x01]), None);
        assert_eq!(font_magic_kind(b"otto"), None);
        assert_eq!(font_magic_kind(b"TTCF"), None);
        assert_eq!(font_magic_kind(b"TRUE"), None);
    }

    #[test]
    fn validate_font_file_and_has_valid_font_magic_on_real_temp_files() {
        let root = temp_install_root("magicvalid");
        std::fs::create_dir_all(&root).unwrap();

        // A real file per recognized kind (trailing bytes ignored).
        let kinds: [(Vec<u8>, &str); 5] = [
            (vec![0x00, 0x01, 0x00, 0x00, 0xAA], "TrueType"),
            (b"OTTOextra".to_vec(), "OpenType"),
            (b"ttcf".to_vec(), "TrueTypeCollection"),
            (b"true".to_vec(), "Legacy"),
            (b"typ1".to_vec(), "Legacy"),
        ];
        for (index, (bytes, kind)) in kinds.iter().enumerate() {
            let path = root.join(format!("Kind{index}.ttf"));
            std::fs::write(&path, bytes).unwrap();
            assert!(has_valid_font_magic(&path), "{path:?}");
            assert_eq!(validate_font_file(&path), Ok(*kind), "{path:?}");
        }

        // Too short (including empty): `false`, and an error naming
        // the path.
        for name in ["Short.ttf", "Empty.ttf"] {
            let path = root.join(name);
            let bytes: &[u8] = if name == "Short.ttf" { &[0x00, 0x01] } else { &[] };
            std::fs::write(&path, bytes).unwrap();
            assert!(!has_valid_font_magic(&path), "{path:?}");
            let error = validate_font_file(&path).unwrap_err();
            assert!(error.contains("short"), "{error}");
            assert!(error.contains(&path.display().to_string()), "{error}");
        }

        // Unknown magic: `false`, and the error names the path and
        // carries the four bytes found as lowercase hex.
        let garbage = root.join("Garbage.ttf");
        std::fs::write(&garbage, [0xDE, 0xAD, 0xBE, 0xEF, 0x00]).unwrap();
        assert!(!has_valid_font_magic(&garbage));
        let error = validate_font_file(&garbage).unwrap_err();
        assert!(error.contains(&garbage.display().to_string()), "{error}");
        assert!(error.contains("deadbeef"), "{error}");

        // Missing file and directory: `false`, and an error naming
        // the path (an I/O failure, not a magic verdict).
        let missing = root.join("Missing.ttf");
        assert!(!has_valid_font_magic(&missing));
        let error = validate_font_file(&missing).unwrap_err();
        assert!(error.contains(&missing.display().to_string()), "{error}");

        assert!(!has_valid_font_magic(&root));
        let error = validate_font_file(&root).unwrap_err();
        assert!(error.contains(&root.display().to_string()), "{error}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn user_font_paths_in_filters_sorts_and_feeds_available() {
        let root = temp_install_root("listfonts");
        let fonts_dir = root.join("userfonts");
        std::fs::create_dir_all(&fonts_dir).unwrap();
        for name in ["b.OTF", "a.ttf", "d.ttc", "c.txt", "noext"] {
            std::fs::write(fonts_dir.join(name), [1]).unwrap();
        }
        // Directory named like a font, and a nested font: both out.
        std::fs::create_dir_all(fonts_dir.join("e.ttf")).unwrap();
        std::fs::create_dir_all(fonts_dir.join("sub")).unwrap();
        std::fs::write(fonts_dir.join("sub").join("inner.ttf"), [1]).unwrap();

        let listed = user_font_paths_in(&fonts_dir);
        assert_eq!(
            listed,
            vec![
                fonts_dir.join("a.ttf"),
                fonts_dir.join("b.OTF"),
                fonts_dir.join("d.ttc"),
            ]
        );
        assert_eq!(user_font_paths_in(&root.join("missing")), Vec::<PathBuf>::new());

        // Listing flows into the candidate surface: with the system
        // guesses absent on disk, the installed files are exactly
        // the available ones, in listed order.
        let system = paths(&["/fonts/sys.ttc", "/fonts/seguiemj.ttf"]);
        let candidates = candidate_font_paths_with_user(None, &system, &listed);
        assert_eq!(available_system_fonts_with(&candidates, is_nonempty_file), listed);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn candidate_user_fonts_rank_before_system_cjk_and_emoji_last_resort() {
        // T2365: the loader reads only the first readable candidate
        // and registers that single font, so user fonts must outrank
        // the system guesses or an install (incl. a T2323 reload)
        // could never take effect where a guessed system font exists.
        // Order: override, user fonts, system CJK guesses, emoji
        // last resort (Windows shape).
        let system = paths(&["/fonts/msyh.ttc", "/fonts/seguiemj.ttf"]);
        let user = paths(&["/user/u1.ttf", "/user/u2.otf"]);
        assert_eq!(
            candidate_font_paths_with_user(Some("/custom/o.ttc"), &system, &user),
            paths(&[
                "/custom/o.ttc",
                "/user/u1.ttf",
                "/user/u2.otf",
                "/fonts/msyh.ttc",
                "/fonts/seguiemj.ttf",
            ])
        );
        // The last-resort match is case-insensitive; seguiemj still
        // trails the system guesses it follows.
        let system = paths(&["/fonts/msyh.ttc", "/fonts/SeguiEmj.TTF"]);
        assert_eq!(
            candidate_font_paths_with_user(None, &system, &user),
            paths(&[
                "/user/u1.ttf",
                "/user/u2.otf",
                "/fonts/msyh.ttc",
                "/fonts/SeguiEmj.TTF",
            ])
        );
        // Without a seguiemj tail (macOS/Linux shapes), user fonts
        // still precede all system guesses.
        let system = paths(&["/fonts/a.ttc", "/fonts/b.ttc"]);
        assert_eq!(
            candidate_font_paths_with_user(None, &system, &user),
            paths(&["/user/u1.ttf", "/user/u2.otf", "/fonts/a.ttc", "/fonts/b.ttc"])
        );
        // Duplicates across override/user/system collapse to the
        // first occurrence in the new order — here the user's
        // `/fonts/b.ttc` (second) wins its slot over the later
        // identical system entry, and the override still wins
        // overall. Empty system list leaves just the user fonts
        // (after any override).
        assert_eq!(
            candidate_font_paths_with_user(
                Some("/fonts/a.ttc"),
                &system,
                &paths(&["/fonts/b.ttc", "/user/u1.ttf", "/fonts/a.ttc"]),
            ),
            paths(&["/fonts/a.ttc", "/fonts/b.ttc", "/user/u1.ttf"])
        );
        // Without an override, a path present in both lists takes
        // the user-fonts slot (ahead of the system-only entries).
        assert_eq!(
            candidate_font_paths_with_user(
                None,
                &system,
                &paths(&["/fonts/b.ttc", "/user/u1.ttf"]),
            ),
            paths(&["/fonts/b.ttc", "/user/u1.ttf", "/fonts/a.ttc"])
        );
        assert_eq!(
            candidate_font_paths_with_user(None, &[], &user),
            user
        );
    }

    #[test]
    fn dedupe_font_paths_empty_and_preserves_order() {
        assert_eq!(dedupe_font_paths(&[]), Vec::<PathBuf>::new());
        let input = paths(&["/fonts/b.ttc", "/fonts/a.ttc", "/fonts/c.ttc"]);
        assert_eq!(dedupe_font_paths(&input), input);
    }

    #[test]
    fn dedupe_font_paths_case_variants_and_same_name_diff_dirs_first_wins() {
        // Same lower-cased file name: casing and directory are ignored,
        // the first occurrence (with its original casing/dir) wins.
        let input = paths(&[
            "/one/MyFont.ttf",
            "/two/myfont.TTF",
            "/fonts/MYFONT.TtF",
            "/fonts/other.ttf",
            "/other/Other.TTF",
            "/fonts/myfont.ttf",
        ]);
        assert_eq!(
            dedupe_font_paths(&input),
            paths(&["/one/MyFont.ttf", "/fonts/other.ttf"])
        );
    }

    #[test]
    fn dedupe_font_paths_no_filename_paths_keyed_by_full_lowercased_string() {
        // `/`, `..`, and `` have no file name: they dedupe only against
        // the same full (lower-cased) string, never against each other.
        let input = vec![
            PathBuf::from("/"),
            PathBuf::from("/"),
            PathBuf::from(".."),
            PathBuf::from(".."),
            PathBuf::from(""),
            PathBuf::from(""),
        ];
        assert_eq!(
            dedupe_font_paths(&input),
            vec![PathBuf::from("/"), PathBuf::from(".."), PathBuf::from("")]
        );
        // Case variants of the full string collide; a different parent
        // directory makes a different key, so `/b/..` survives.
        let input = paths(&["/A/..", "/a/..", "/b/..", "/B/.."]);
        assert_eq!(dedupe_font_paths(&input), paths(&["/A/..", "/b/.."]));
    }

    #[test]
    fn sorted_unique_font_paths_empty_and_sorts_unsorted_input() {
        assert_eq!(sorted_unique_font_paths(&[]), Vec::<PathBuf>::new());
        let input = paths(&["/fonts/c.ttc", "/fonts/a.ttc", "/fonts/b.ttc"]);
        assert_eq!(
            sorted_unique_font_paths(&input),
            paths(&["/fonts/a.ttc", "/fonts/b.ttc", "/fonts/c.ttc"])
        );
    }

    #[test]
    fn sorted_unique_font_paths_removes_exact_duplicates() {
        // Non-adjacent exact duplicates collapse after sorting.
        let input = paths(&[
            "/fonts/b.ttc",
            "/fonts/a.ttc",
            "/fonts/b.ttc",
            "/fonts/c.ttc",
            "/fonts/a.ttc",
        ]);
        assert_eq!(
            sorted_unique_font_paths(&input),
            paths(&["/fonts/a.ttc", "/fonts/b.ttc", "/fonts/c.ttc"])
        );
    }

    #[test]
    fn sorted_unique_font_paths_keeps_same_name_in_different_dirs() {
        // Contrast with `dedupe_font_paths` (name-keyed): both
        // same-named paths survive here, in sorted order, while the
        // name-keyed dedupe keeps only the first occurrence.
        let input = paths(&["/two/Same.ttf", "/one/Same.ttf", "/one/Same.ttf"]);
        assert_eq!(
            sorted_unique_font_paths(&input),
            paths(&["/one/Same.ttf", "/two/Same.ttf"])
        );
        assert_eq!(dedupe_font_paths(&input), paths(&["/two/Same.ttf"]));
    }

    #[test]
    fn font_path_sort_key_is_full_lossy_path_in_case_sensitive_order() {
        // Direct lossy string: no lower-casing, no file-name-only key.
        assert_eq!(
            font_path_sort_key(Path::new("/Fonts/B.ttf")),
            "/Fonts/B.ttf"
        );
        // Case-sensitive `String` order: uppercase sorts before lowercase.
        assert!(
            font_path_sort_key(Path::new("/fonts/B.ttf"))
                < font_path_sort_key(Path::new("/fonts/a.ttf"))
        );
        assert_eq!(
            sorted_unique_font_paths(&paths(&["/fonts/a.ttf", "/fonts/B.ttf"])),
            paths(&["/fonts/B.ttf", "/fonts/a.ttf"])
        );
    }

    fn stamp(path: &str, len_bytes: u64, modified_secs: u64, modified_nanos: u32) -> FontFileStamp {
        FontFileStamp {
            path: PathBuf::from(path),
            len_bytes,
            modified_secs,
            modified_nanos,
        }
    }

    #[test]
    fn snapshot_fonts_explicit_missing_dir_empty_and_nonfonts_ignored() {
        let root = temp_install_root("snapshotmissing");
        let missing = root.join("no-such-dir");
        assert_eq!(
            snapshot_fonts_explicit(&missing),
            Vec::<FontFileStamp>::new()
        );
        assert!(!missing.exists()); // snapshotting creates nothing

        let fonts_dir = root.join("fonts");
        std::fs::create_dir_all(&fonts_dir).unwrap();
        for name in ["b.OTF", "a.ttf", "c.txt", "noext"] {
            std::fs::write(fonts_dir.join(name), [1, 2, 3]).unwrap();
        }
        // Directory named like a font, and a nested font: both out,
        // exactly as in `user_font_paths_in`.
        std::fs::create_dir_all(fonts_dir.join("d.ttf")).unwrap();
        std::fs::create_dir_all(fonts_dir.join("sub")).unwrap();
        std::fs::write(fonts_dir.join("sub").join("inner.ttc"), [1]).unwrap();

        let snapshot = snapshot_fonts_explicit(&fonts_dir);
        assert_eq!(
            snapshot.iter().map(|s| s.path.clone()).collect::<Vec<_>>(),
            vec![fonts_dir.join("a.ttf"), fonts_dir.join("b.OTF")]
        );
        assert!(snapshot.iter().all(|s| s.len_bytes == 3));
        assert!(snapshot.windows(2).all(|pair| pair[0].path < pair[1].path));

        let empty_dir = root.join("empty");
        std::fs::create_dir_all(&empty_dir).unwrap();
        assert_eq!(
            snapshot_fonts_explicit(&empty_dir),
            Vec::<FontFileStamp>::new()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshot_diff_detects_create_modify_and_delete_on_disk() {
        let root = temp_install_root("snapshotdiff");
        let fonts_dir = root.join("fonts");
        std::fs::create_dir_all(&fonts_dir).unwrap();
        let keep = fonts_dir.join("keep.ttf");
        let changed_by_len = fonts_dir.join("change.ttf");
        let dropped = fonts_dir.join("drop.otf");
        let note = fonts_dir.join("note.txt");
        std::fs::write(&keep, [1]).unwrap();
        std::fs::write(&changed_by_len, [1, 2]).unwrap();
        std::fs::write(&dropped, [3]).unwrap();
        std::fs::write(&note, [9]).unwrap();

        let old = snapshot_fonts_explicit(&fonts_dir);
        assert_eq!(
            old.iter().map(|s| s.path.clone()).collect::<Vec<_>>(),
            vec![changed_by_len.clone(), dropped.clone(), keep.clone()]
        );
        assert_eq!(diff_snapshots(&old, &old), FontSnapshotDiff::default());
        assert!(!fonts_changed(&old, &old));

        // Length change on one file; same-length mtime-only change
        // (via `File::set_modified`) on another.
        std::fs::write(&changed_by_len, [1, 2, 3, 4]).unwrap();
        std::fs::write(&keep, [9]).unwrap();
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(86_400);
        let keep_file = std::fs::OpenOptions::new().write(true).open(&keep).unwrap();
        keep_file.set_modified(future).unwrap();
        drop(keep_file);

        // Delete one font, add another, and touch only a non-font.
        std::fs::remove_file(&dropped).unwrap();
        let added = fonts_dir.join("added.ttc");
        std::fs::write(&added, [5]).unwrap();
        std::fs::write(&note, [9, 9, 9]).unwrap();

        let new = snapshot_fonts_explicit(&fonts_dir);
        let diff = diff_snapshots(&old, &new);
        assert_eq!(diff.added, vec![added.clone()]);
        assert_eq!(diff.removed, vec![dropped.clone()]);
        assert_eq!(diff.changed, vec![changed_by_len.clone(), keep.clone()]);
        assert!(fonts_changed(&old, &new));

        // The mtime-only change really kept the same length.
        let old_keep = old.iter().find(|s| s.path == keep).unwrap();
        let new_keep = new.iter().find(|s| s.path == keep).unwrap();
        assert_eq!(old_keep.len_bytes, new_keep.len_bytes);
        assert!(
            old_keep.modified_secs != new_keep.modified_secs
                || old_keep.modified_nanos != new_keep.modified_nanos
        );

        // Reversing the diff swaps added/removed, keeps changed.
        assert_eq!(
            diff_snapshots(&new, &old),
            FontSnapshotDiff {
                added: vec![dropped.clone()],
                removed: vec![added.clone()],
                changed: vec![changed_by_len.clone(), keep.clone()],
            }
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn diff_snapshots_tables_by_path_len_and_mtime() {
        let old = vec![
            stamp("/f/a.ttf", 1, 100, 0),
            stamp("/f/b.ttf", 2, 100, 0),
            stamp("/f/c.ttf", 3, 100, 7),
            stamp("/f/d.ttf", 4, 100, 0),
        ];
        // Shuffled order: c unchanged, b mtime-secs-only, a len-only,
        // e added, d removed.
        let new = vec![
            stamp("/f/c.ttf", 3, 100, 7),
            stamp("/f/b.ttf", 2, 101, 0),
            stamp("/f/a.ttf", 9, 100, 0),
            stamp("/f/e.ttf", 5, 100, 0),
        ];
        assert_eq!(
            diff_snapshots(&old, &new),
            FontSnapshotDiff {
                added: vec![PathBuf::from("/f/e.ttf")],
                removed: vec![PathBuf::from("/f/d.ttf")],
                changed: vec![PathBuf::from("/f/a.ttf"), PathBuf::from("/f/b.ttf")],
            }
        );
        assert!(fonts_changed(&old, &new));

        // Nanos-only mtime change counts as changed.
        let mut nanos_changed = old.clone();
        nanos_changed[2].modified_nanos = 8;
        assert_eq!(
            diff_snapshots(&old, &nanos_changed).changed,
            vec![PathBuf::from("/f/c.ttf")]
        );
        assert!(fonts_changed(&old, &nanos_changed));

        // Identical (even reordered) snapshots: no change.
        let mut reordered = old.clone();
        reordered.reverse();
        assert_eq!(diff_snapshots(&old, &reordered), FontSnapshotDiff::default());
        assert!(!fonts_changed(&old, &reordered));

        // Empty tables.
        assert_eq!(diff_snapshots(&[], &[]), FontSnapshotDiff::default());
        assert!(!fonts_changed(&[], &[]));
        assert_eq!(diff_snapshots(&[], &old).added.len(), old.len());
        assert!(fonts_changed(&[], &old));
        assert_eq!(diff_snapshots(&old, &[]).removed.len(), old.len());
        assert!(fonts_changed(&old, &[]));
    }

    #[test]
    fn snapshot_user_fonts_stamps_the_user_fonts_dir() {
        let dir = user_fonts_dir();
        let snapshot = snapshot_user_fonts();
        assert!(snapshot.windows(2).all(|pair| pair[0].path < pair[1].path));
        for entry in &snapshot {
            assert_eq!(entry.path.parent(), Some(dir.as_path()));
            assert!(has_supported_font_extension(&entry.path));
            assert!(entry.path.is_file());
            assert_eq!(
                entry.len_bytes,
                std::fs::metadata(&entry.path).unwrap().len()
            );
        }
        // Delegation: same paths as the explicit snapshot of the
        // same directory.
        assert_eq!(
            snapshot.iter().map(|s| &s.path).collect::<Vec<_>>(),
            snapshot_fonts_explicit(&dir)
                .iter()
                .map(|s| &s.path)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn poll_fonts_changed_in_first_poll_added_second_empty_touch_changed() {
        let root = temp_install_root("pollfonts");
        let fonts_dir = root.join("fonts");
        let mut store: Vec<FontFileStamp> = Vec::new();

        // Missing directory: empty snapshot, empty diff, empty store.
        assert_eq!(
            poll_fonts_changed_in(&fonts_dir, &mut store),
            FontSnapshotDiff::default()
        );
        assert!(store.is_empty());

        std::fs::create_dir_all(&fonts_dir).unwrap();
        let a = fonts_dir.join("a.ttf");
        let b = fonts_dir.join("b.otf");
        std::fs::write(&a, [1, 2, 3]).unwrap();
        std::fs::write(&b, [4]).unwrap();

        // First poll against an empty store: everything is `added`,
        // and the store is replaced with the fresh snapshot.
        let first = poll_fonts_changed_in(&fonts_dir, &mut store);
        assert_eq!(
            first,
            FontSnapshotDiff {
                added: vec![a.clone(), b.clone()],
                removed: vec![],
                changed: vec![],
            }
        );
        assert_eq!(store, snapshot_fonts_explicit(&fonts_dir));

        // Second poll with nothing changed: empty diff, store kept.
        assert_eq!(
            poll_fonts_changed_in(&fonts_dir, &mut store),
            FontSnapshotDiff::default()
        );
        assert_eq!(store, snapshot_fonts_explicit(&fonts_dir));

        // Touch one file (mtime only, same length): reported as
        // `changed`, and the store picks up the new stamp …
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(86_400);
        let a_file = std::fs::OpenOptions::new().write(true).open(&a).unwrap();
        a_file.set_modified(future).unwrap();
        drop(a_file);
        assert_eq!(
            poll_fonts_changed_in(&fonts_dir, &mut store),
            FontSnapshotDiff {
                added: vec![],
                removed: vec![],
                changed: vec![a.clone()],
            }
        );
        assert_eq!(store, snapshot_fonts_explicit(&fonts_dir));

        // … so the next poll is empty again.
        assert_eq!(
            poll_fonts_changed_in(&fonts_dir, &mut store),
            FontSnapshotDiff::default()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn font_sample_consts_are_nonempty_and_distinct() {
        assert_eq!(FONT_SAMPLE_LATIN, "The quick brown fox 0123456789");
        assert_eq!(FONT_SAMPLE_CJK, "永中文字 AaBb 0123");
        assert_eq!(FONT_SAMPLE_EMOJI, "😀 🎉 AaBb 0123");
        for sample in [FONT_SAMPLE_LATIN, FONT_SAMPLE_CJK, FONT_SAMPLE_EMOJI] {
            assert!(!sample.is_empty(), "{sample:?}");
            assert!(!sample.trim().is_empty(), "{sample:?}");
        }
        // The emoji sample really carries non-ASCII (emoji) glyphs.
        assert!(FONT_SAMPLE_EMOJI.chars().any(|ch| !ch.is_ascii()));
        assert_ne!(FONT_SAMPLE_LATIN, FONT_SAMPLE_CJK);
        assert_ne!(FONT_SAMPLE_LATIN, FONT_SAMPLE_EMOJI);
        assert_ne!(FONT_SAMPLE_CJK, FONT_SAMPLE_EMOJI);
    }

    #[test]
    fn is_cjk_font_candidate_windows_filename_table() {
        // `cjk`/`yahei`/`simsun`/`noto` tokens, plus the
        // `SYSTEM_FONT_PATHS` stems (the `msyh`/`msjh` YaHei/JhengHei
        // abbreviations, SimHei, PingFang, Hiragino, STHeiti, WenQuanYi).
        // Matching is case-insensitive; Windows spellings are used here
        // (substring matching keeps them valid on other hosts too).
        let cjk = [
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\msjh.ttc",
            r"C:\Windows\Fonts\simsun.ttc",
            r"C:\Windows\Fonts\simhei.ttf",
            r"C:\Windows\Fonts\MSYH.TTC",
            "Microsoft YaHei.ttf",
            "NotoSansCJK-Regular.ttc",
            "NotoSansSC-Regular.otf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "PingFang.ttc",
            "Hiragino Sans GB.ttc",
            "STHeiti Medium.ttc",
            "wqy-microhei.ttc",
            "wqy-zenhei.ttc",
            "CustomCJKFont.ttf",
        ];
        for path in cjk {
            assert!(is_cjk_font_candidate(Path::new(path)), "{path}");
        }

        let not_cjk = [
            r"C:\Windows\Fonts\arial.ttf",
            r"C:\Windows\Fonts\seguiemj.ttf",
            r"C:\Windows\Fonts\SEGUIEMJ.TTF",
            "DejaVuSans.ttf",
            "ComicSansMS.ttf",
            "Helvetica.ttc",
            "",
            "..",
        ];
        for path in not_cjk {
            assert!(!is_cjk_font_candidate(Path::new(path)), "{path}");
        }

        // Only the file name classifies: a `noto` directory component
        // does not make `arial.ttf` a CJK candidate.
        #[cfg(target_os = "windows")]
        assert!(!is_cjk_font_candidate(Path::new(r"C:\fonts\noto\arial.ttf")));
    }

    #[test]
    fn font_sample_text_classifies_windows_filenames() {
        let cases: &[(&str, &str)] = &[
            // CJK candidates (checked first).
            (r"C:\Windows\Fonts\msyh.ttc", FONT_SAMPLE_CJK),
            (r"C:\Windows\Fonts\msjh.ttc", FONT_SAMPLE_CJK),
            (r"C:\Windows\Fonts\simsun.ttc", FONT_SAMPLE_CJK),
            (r"C:\Windows\Fonts\simhei.ttf", FONT_SAMPLE_CJK),
            (r"C:\Windows\Fonts\MSYH.TTC", FONT_SAMPLE_CJK),
            ("Microsoft YaHei.ttf", FONT_SAMPLE_CJK),
            ("NotoSansCJK-Regular.ttc", FONT_SAMPLE_CJK),
            ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", FONT_SAMPLE_CJK),
            // Emoji fonts: `seguiemj` (no CJK token) or `emoji` in the name.
            (r"C:\Windows\Fonts\seguiemj.ttf", FONT_SAMPLE_EMOJI),
            (r"C:\Windows\Fonts\SEGUIEMJ.TTF", FONT_SAMPLE_EMOJI),
            ("SegoeUIEmoji.ttf", FONT_SAMPLE_EMOJI),
            ("ColorEmoji.ttf", FONT_SAMPLE_EMOJI),
            // Default Latin sample.
            (r"C:\Windows\Fonts\arial.ttf", FONT_SAMPLE_LATIN),
            (r"C:\Windows\Fonts\times.ttf", FONT_SAMPLE_LATIN),
            ("DejaVuSans.ttf", FONT_SAMPLE_LATIN),
            ("", FONT_SAMPLE_LATIN),
            ("..", FONT_SAMPLE_LATIN),
        ];
        for &(path, expected) in cases {
            assert_eq!(font_sample_text(Path::new(path)).as_str(), expected, "{path}");
        }

        // The exact documented samples come back through the helper.
        assert_eq!(
            font_sample_text(Path::new("arial.ttf")).as_str(),
            "The quick brown fox 0123456789"
        );
        assert_eq!(
            font_sample_text(Path::new("simsun.ttc")).as_str(),
            "永中文字 AaBb 0123"
        );
        assert_eq!(
            font_sample_text(Path::new("seguiemj.ttf")),
            FONT_SAMPLE_EMOJI.to_owned()
        );
    }

    #[test]
    fn font_file_size_label_formats_temp_files_and_unknown_for_missing() {
        let root = temp_install_root("filesizelabel");
        std::fs::create_dir_all(&root).unwrap();

        // Label is driven by metadata length alone: sparse files
        // (`File::set_len`, as in the install size-cap test) cover
        // the formatter's B/KiB/MiB cases with no real bytes.
        let cases: [(u64, &str); 7] = [
            (0, "0 B"),
            (3, "3 B"),
            (1023, "1023 B"),
            (1024, "1 KiB"),
            (1536, "1.5 KiB"),
            (10240, "10 KiB"),
            (1048576, "1 MiB"),
        ];
        for (index, (len, expected)) in cases.iter().enumerate() {
            let path = root.join(format!("Size{index}.ttf"));
            let file = std::fs::File::create(&path).unwrap();
            file.set_len(*len).unwrap();
            drop(file);
            assert_eq!(font_file_size_label(&path), *expected, "len={len}");
            // Delegation: agrees with the shared `pub` formatter.
            assert_eq!(
                font_file_size_label(&path),
                crate::project_io::format_file_size(*len),
                "len={len}"
            );
        }

        // Metadata error (missing file, incl. in a missing dir):
        // exactly `"unknown size"`, with nothing else mixed in.
        assert_eq!(
            font_file_size_label(&root.join("Missing.ttf")),
            "unknown size"
        );
        assert_eq!(
            font_file_size_label(&root.join("no-such-dir").join("Missing.ttf")),
            "unknown size"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn font_entry_for_path_filename_heuristic_table() {
        // No parser is a direct dependency, so this table pins the
        // documented file-name heuristic exactly (family, style) —
        // including its limits (abbreviations and glued-on suffixes
        // stay in the family guess).
        let cases: &[(&str, &str, &str)] = &[
            ("arial.ttf", "arial", "Regular"),
            ("Arial.ttf", "Arial", "Regular"),
            ("Arial-Bold.ttf", "Arial", "Bold"),
            ("Arial-BoldItalic.ttf", "Arial", "Bold Italic"),
            ("Arial_Bold_Italic.otf", "Arial", "Bold Italic"),
            ("Roboto-Regular.ttf", "Roboto", "Regular"),
            ("Inter-Italic.ttf", "Inter", "Italic"),
            ("My Font Medium.ttf", "My Font", "Medium"),
            ("My.Foundry-Font.ttf", "My Foundry Font", "Regular"),
            ("NotoSansCJK-Regular.ttc", "NotoSansCJK", "Regular"),
            ("STHeiti Medium.ttc", "STHeiti", "Medium"),
            ("Hiragino Sans GB.ttc", "Hiragino Sans GB", "Regular"),
            ("DejaVuSans-BoldOblique.ttf", "DejaVuSans", "Bold Oblique"),
            ("Font-SemiBoldItalic.ttf", "Font", "SemiBold Italic"),
            ("Font-ExtraBold.ttf", "Font", "ExtraBold"),
            ("Font-Normal.ttf", "Font", "Regular"),
            ("Font-Bold-Bold.ttf", "Font", "Bold"),
            ("Font--Light___.ttf", "Font", "Light"),
            ("ARIAL-BOLD.TTF", "ARIAL", "Bold"),
            // Documented limits: abbreviation kept verbatim, and a
            // style suffix glued into the single family token is
            // not split.
            ("msyh.ttc", "msyh", "Regular"),
            ("ArialBold.ttf", "ArialBold", "Regular"),
            // All-style stems keep the whole stem as family.
            ("BoldItalic.ttf", "BoldItalic", "Regular"),
            ("Bold-Italic.ttf", "Bold-Italic", "Regular"),
            ("Regular.ttf", "Regular", "Regular"),
            // No usable stem: honest Unknown fallback.
            ("/", "Unknown", "Regular"),
            ("", "Unknown", "Regular"),
        ];
        for &(path, family, style) in cases {
            let entry = font_entry_for_path(Path::new(path));
            assert_eq!(
                (entry.family.as_str(), entry.style.as_str()),
                (family, style),
                "{path}"
            );
            assert_eq!(entry.path, PathBuf::from(path), "{path}");
        }
    }

    #[test]
    fn enumerate_fonts_in_temp_dirs_dedupes_sorts_and_filters_extensions() {
        // Dummy (empty/garbage) files only: enumeration reads no
        // contents, so empty and non-font files with a font
        // extension are catalogued by file name exactly like real
        // fonts (no parser-failure entries are dropped — there is
        // no parser).
        let root = temp_install_root("enumeratefonts");
        let fonts_dir = root.join("fonts");
        let other_dir = root.join("other");
        std::fs::create_dir_all(&fonts_dir).unwrap();
        std::fs::create_dir_all(&other_dir).unwrap();

        std::fs::write(fonts_dir.join("Roboto-Regular.ttf"), b"").unwrap();
        std::fs::write(fonts_dir.join("Roboto-Bold.ttf"), [0xDE, 0xAD]).unwrap();
        std::fs::write(fonts_dir.join("Arial-Italic.otf"), b"").unwrap();
        std::fs::write(fonts_dir.join("Zebra.ttc"), b"Z").unwrap();
        // Excluded: wrong extensions (.woff/.woff2 are rejected by
        // install_font_file and by the user-fonts listing, so the
        // catalog excludes them on the same basis), no extension,
        // a directory named like a font, and nested files
        // (non-recursive, mirroring user_font_paths_in).
        for name in ["notes.txt", "Font.woff", "Font.woff2", "noext"] {
            std::fs::write(fonts_dir.join(name), [1]).unwrap();
        }
        std::fs::create_dir_all(fonts_dir.join("Dir.ttf")).unwrap();
        std::fs::create_dir_all(fonts_dir.join("sub")).unwrap();
        std::fs::write(fonts_dir.join("sub").join("inner.ttf"), [1]).unwrap();

        // Same file name in a different directory: both kept
        // (dedupe is by exact path, unlike dedupe_font_paths).
        std::fs::write(other_dir.join("Roboto-Regular.ttf"), b"").unwrap();
        std::fs::write(other_dir.join("Inter-Medium.otf"), b"").unwrap();

        // The fonts dir is passed twice: exact-path duplicates
        // collapse, so no entry repeats.
        let entries = enumerate_fonts_in(&[
            fonts_dir.clone(),
            other_dir.clone(),
            fonts_dir.clone(),
        ]);
        assert_eq!(
            entries,
            vec![
                FontEntry {
                    family: "Arial".to_owned(),
                    path: fonts_dir.join("Arial-Italic.otf"),
                    style: "Italic".to_owned(),
                },
                FontEntry {
                    family: "Inter".to_owned(),
                    path: other_dir.join("Inter-Medium.otf"),
                    style: "Medium".to_owned(),
                },
                FontEntry {
                    family: "Roboto".to_owned(),
                    path: fonts_dir.join("Roboto-Bold.ttf"),
                    style: "Bold".to_owned(),
                },
                FontEntry {
                    family: "Roboto".to_owned(),
                    path: fonts_dir.join("Roboto-Regular.ttf"),
                    style: "Regular".to_owned(),
                },
                FontEntry {
                    family: "Roboto".to_owned(),
                    path: other_dir.join("Roboto-Regular.ttf"),
                    style: "Regular".to_owned(),
                },
                FontEntry {
                    family: "Zebra".to_owned(),
                    path: fonts_dir.join("Zebra.ttc"),
                    style: "Regular".to_owned(),
                },
            ]
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn enumerate_fonts_in_empty_missing_and_file_dirs_yield_empty() {
        let root = temp_install_root("enumerateempty");
        let empty_dir = root.join("empty");
        std::fs::create_dir_all(&empty_dir).unwrap();
        // A regular file passed where a directory is expected.
        let file_as_dir = root.join("NotADir.ttf");
        std::fs::write(&file_as_dir, [1]).unwrap();

        assert_eq!(enumerate_fonts_in(&[]), Vec::<FontEntry>::new());
        assert_eq!(enumerate_fonts_in(&[empty_dir.clone()]), Vec::<FontEntry>::new());
        assert_eq!(
            enumerate_fonts_in(&[root.join("missing")]),
            Vec::<FontEntry>::new()
        );
        assert_eq!(
            enumerate_fonts_in(&[file_as_dir, empty_dir]),
            Vec::<FontEntry>::new()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn enumerate_fonts_wrapper_is_sorted_deduped_and_supported_on_disk() {
        // Host-dependent contents (which system fonts exist), so
        // assert invariants rather than a fixed list: sorted by
        // family then path, deduped by path, every entry a real
        // regular file with a supported extension and non-empty
        // family/style guesses.
        let entries = enumerate_fonts();
        let unique: HashSet<&PathBuf> = entries.iter().map(|entry| &entry.path).collect();
        assert_eq!(unique.len(), entries.len());
        for pair in entries.windows(2) {
            assert!(
                (pair[0].family.as_str(), pair[0].path.as_path())
                    < (pair[1].family.as_str(), pair[1].path.as_path()),
                "out of order: {:?} then {:?}",
                pair[0],
                pair[1]
            );
        }
        for entry in &entries {
            assert!(entry.path.is_file(), "{entry:?}");
            assert!(has_supported_font_extension(&entry.path), "{entry:?}");
            assert!(!entry.family.trim().is_empty(), "{entry:?}");
            assert!(!entry.style.trim().is_empty(), "{entry:?}");
        }
        // Supported available candidates living in a real directory
        // are catalogued: their parent is a scanned candidate dir.
        for path in available_system_fonts()
            .into_iter()
            .filter(|path| has_supported_font_extension(path))
        {
            if path
                .parent()
                .is_some_and(|parent| !parent.as_os_str().is_empty() && parent.is_dir())
            {
                assert!(
                    entries.iter().any(|entry| entry.path == path),
                    "available font {path:?} missing from enumerate_fonts()"
                );
            }
        }
    }
}
