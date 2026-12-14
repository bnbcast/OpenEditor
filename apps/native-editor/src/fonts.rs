//! System CJK font loading for the native (egui) editor.
//!
//! egui's built-in fonts are Latin-oriented, so CJK text (notably the
//! `zh-CN` locale shipped in `packages/i18n`) can render as missing-glyph
//! ("tofu") boxes. This module registers one system CJK font with the
//! egui [`egui::Context`] as a *fallback* for
//! [`egui::FontFamily::Proportional`] — appended at the end of the
//! family list, so the built-in Latin fonts stay primary and the system
//! font only supplies glyphs the built-ins lack.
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
//! [`SYSTEM_FONT_NAME`] to the `Proportional` fallback list, and applies
//! it via `Context::set_fonts`. Only the one font is loaded (no
//! per-script selection), so e.g. Hangul coverage on a Chinese-locale
//! Windows install depends on that single font's glyphs.

use std::path::{Path, PathBuf};

/// Environment variable naming an explicit font file to load first.
///
/// When set (and non-blank), its value is the first entry of
/// [`candidate_font_paths`], ahead of every platform guess.
pub const FONT_PATH_ENV: &str = "OPENREEL_FONT_PATH";

/// Key under which the loaded system font is registered in
/// `FontDefinitions::font_data` / the `Proportional` family list.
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

/// `FontDefinitions::default()` plus `font_bytes` registered as
/// [`SYSTEM_FONT_NAME`] and appended as the last `Proportional`
/// fallback (never inserted at the front, so built-in fonts keep
/// priority for the glyphs they cover). Face index 0, per
/// `FontData::from_owned`: the regular face of `.ttc` collections.
fn font_definitions_with(font_bytes: Vec<u8>) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        SYSTEM_FONT_NAME.to_owned(),
        egui::FontData::from_owned(font_bytes),
    );
    let proportional = fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    if !proportional.iter().any(|name| name == SYSTEM_FONT_NAME) {
        proportional.push(SYSTEM_FONT_NAME.to_owned());
    }
    fonts
}

/// Load the first available system CJK font (see
/// [`candidate_font_paths`]) into `ctx` as a `Proportional` fallback.
///
/// Returns the path that was loaded, or `None` when no candidate
/// exists / could be read (in which case `ctx` is left untouched and
/// egui's built-in fonts remain in effect).
pub fn try_load_fonts(ctx: &egui::Context) -> Option<PathBuf> {
    let (path, bytes) = read_first_font(
        &candidate_font_paths(),
        |path: &Path| path.is_file(),
        |path: &Path| std::fs::read(path).ok(),
    )?;
    ctx.set_fonts(font_definitions_with(bytes));
    Some(path)
}

/// Convenience wrapper over [`try_load_fonts`]: `true` iff a system
/// font was loaded into `ctx`.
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
    fn font_definitions_with_appends_proportional_fallback() {
        let baseline = egui::FontDefinitions::default();
        let baseline_proportional = baseline
            .families
            .get(&egui::FontFamily::Proportional)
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

        // Other families untouched.
        assert_eq!(
            fonts.families.get(&egui::FontFamily::Monospace),
            baseline.families.get(&egui::FontFamily::Monospace)
        );
    }
}
