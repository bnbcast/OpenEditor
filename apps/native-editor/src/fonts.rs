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
//! 2. Platform guesses (`cfg`-gated lists, see `SYSTEM_FONT_PATHS`):
//!    - Windows: `C:\Windows\Fonts\msyh.ttc` (Microsoft YaHei),
//!      `msjh.ttc` (Microsoft JhengHei), `simsun.ttc`, `simhei.ttf`, and
//!      finally `seguiemj.ttf` (Segoe UI Emoji — emoji-only and no CJK
//!      glyphs, so only ever a last-resort entry shadowed by the CJK
//!      fonts ahead of it on any stock Windows install).
//!    - macOS: `/System/Library/Fonts/PingFang.ttc`,
//!      `Hiragino Sans GB.ttc`, `STHeiti Medium.ttc`/`STHeiti Light.ttc`.
//!    - Linux: `NotoSansCJK-Regular.ttc` under the common distro
//!      locations (`opentype/noto`, `noto-cjk`, `truetype/noto`), then
//!      `NotoSerifCJK-Regular.ttc`, then WenQuanYi Micro Hei/Zen Hei.
//!    - Other platforms: no guesses (the env override still applies).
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
//! [`available_system_fonts`], [`first_available_font`], and
//! [`describe_font_candidates`] are existence-level diagnostics only:
//! a candidate counts when `fs::metadata` reports a non-empty regular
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
//! Async note (T934): the read half ([`load_font_bytes_from_candidates`]
//! / [`spawn_font_loader`]) records nothing — neither when the
//! background read starts nor per candidate read. Recording happens
//! at registration time, exactly once per logical attempt: by
//! [`register_font`] once bytes are handed to `Context::set_fonts`
//! (or rejected as empty), and by [`try_load_fonts`] for its
//! no-candidate failure outcome. An async arrival with no font at
//! all (`None` / disconnected channel) performs no registration and
//! is not recorded by these helpers; recording that outcome is left
//! to the consumer wiring it.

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

/// Font files tried, in order: `$OPENREEL_FONT_PATH` first (when set and
/// non-blank), then the platform guesses from `SYSTEM_FONT_PATHS`.
/// Duplicates are removed, keeping the first occurrence.
pub fn candidate_font_paths() -> Vec<PathBuf> {
    candidate_font_paths_with(
        std::env::var(FONT_PATH_ENV).ok().as_deref(),
        &system_font_paths(),
    )
}

/// Pure core of [`candidate_font_paths`] over already-read inputs, so
/// the ordering rules are testable without mutating process
/// environment: a non-blank override comes first (deduplicated against
/// the system guesses), followed by `system_paths` in order.
fn candidate_font_paths_with(
    override_path: Option<&str>,
    system_paths: &[PathBuf],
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
    for path in system_paths {
        push(path.clone());
    }
    paths
}

/// The compiled-for-this-OS guesses, without the env override.
fn system_font_paths() -> Vec<PathBuf> {
    SYSTEM_FONT_PATHS
        .iter()
        .map(|path| PathBuf::from(*path))
        .collect()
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
/// or a direct [`register_font`] call (see [`last_font_load_status`]).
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
/// [`try_load_fonts`] call in this process.
///
/// Before any call this is [`FontLoadStatus::default`] (`attempted ==
/// false`, `registered == false`, `loaded_path == None`). Afterwards
/// `attempted` is `true`, and `registered == loaded_path.is_some()`
/// — a registered path on success, `None` when no candidate existed
/// or could be read. Per-candidate read failures are not recorded;
/// only the final outcome of each call is. [`load_fonts`] delegates
/// to [`try_load_fonts`], so it updates this snapshot too.
pub fn last_font_load_status() -> FontLoadStatus {
    lock_last_font_load().clone()
}

/// Load the first available system CJK font (see
/// [`candidate_font_paths`]) into `ctx` as `Proportional` and
/// `Monospace` fallbacks.
///
/// Returns the path that was loaded, or `None` when no candidate
/// exists / could be read (in which case `ctx` is left untouched and
/// egui's built-in fonts remain in effect). Either way the final
/// outcome is recorded for [`last_font_load_status`] (see
/// [`FontLoadStatus`]); on success the record is written at
/// registration time, after `ctx.set_fonts(...)`.
pub fn try_load_fonts(ctx: &egui::Context) -> Option<PathBuf> {
    let Some((path, bytes)) = read_first_font(
        &candidate_font_paths(),
        |path: &Path| path.is_file(),
        |path: &Path| std::fs::read(path).ok(),
    ) else {
        record_font_load(FontLoadStatus {
            loaded_path: None,
            registered: false,
            attempted: true,
        });
        return None;
    };
    ctx.set_fonts(font_definitions_with(bytes));
    record_font_load(FontLoadStatus {
        loaded_path: Some(path.clone()),
        registered: true,
        attempted: true,
    });
    Some(path)
}

/// Convenience wrapper over [`try_load_fonts`]: `true` iff a system
/// font was loaded into `ctx`. Inherits [`try_load_fonts`]' load-status
/// recording (see [`last_font_load_status`]).
pub fn load_fonts(ctx: &egui::Context) -> bool {
    try_load_fonts(ctx).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|name| PathBuf::from(*name)).collect()
    }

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
        // so this test must tolerate prior/concurrent state instead of
        // asserting the pre-load default on the global. It is the only
        // test that calls `try_load_fonts`/`load_fonts` (hence no other
        // test overwrites the snapshot between the calls and reads
        // below), and it does not mutate `FONT_PATH_ENV`. Which outcome
        // occurs is machine-dependent (a system CJK font on a dev
        // machine vs none on CI), so only cross-field consistency and
        // agreement with the return value are asserted.
        // `egui::Context::default()` is usable headless: `set_fonts`
        // needs no display.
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
}
