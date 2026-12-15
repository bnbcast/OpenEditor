//! About window (T565).
//!
//! [`render_about_window`] shows the app name, the crate version
//! ([`build_version`], from compile-time `env!("CARGO_PKG_VERSION")`),
//! the platform label ([`platform_label`], from `cfg!`), a short
//! description, the crash-log path ([`crash_log_path_display`]), an
//! "Open source" collapsing section listing the direct dependencies
//! and their licenses ([`OPEN_SOURCE_CREDITS`] via [`credits_text`]),
//! a "Copy diagnostics" button ([`diagnostics_text`], via
//! `ui.ctx().copy_text`), buttons to open the GitHub repository
//! ([`REPO_URL`]), the project documentation ([`DOCUMENTATION_URL`])
//! and the issue tracker ([`ISSUES_URL`]) externally (via
//! `Context::open_url`; T1757, AUDIT-COLLAB-312 §3.12.5 — fork URLs,
//! not upstream), an "Export crash bundle" button calling
//! `crate::crash::export_crash_bundle` into the crash-log directory
//! (T1757, AUDIT-COLLAB-312 §3.2.3) whose outcome is kept in egui
//! temp data so the status label survives past the click frame, and
//! a Close button. Follows the `shortcuts_help.rs` pattern: while
//! `open` is `false` it is a no-op, and closing the window (close box
//! or the Close button) sets it to `false`.

use std::path::{Path, PathBuf};

use egui::{Context, RichText, Window};

/// Display name of the native editor.
pub const APP_NAME: &str = "OpenEditor Native";

/// GitHub repository opened by the GitHub button.
///
/// This is the fork (`bnbcast/OpenEditor`), deliberately not the
/// upstream `Augani/openreel-video` project: per AUDIT-COLLAB-312
/// §3.12.5 the native editor links the fork it is shipped from
/// (T1757).
pub const REPO_URL: &str = "https://github.com/bnbcast/OpenEditor";

/// Documentation opened by the "Documentation" button (T1757):
/// the repository's rendered README (the `#readme` anchor on the
/// repo page), on the same fork as [`REPO_URL`].
pub const DOCUMENTATION_URL: &str = "https://github.com/bnbcast/OpenEditor#readme";

/// Issue tracker opened by the "Issues" button (T1757):
/// [`REPO_URL`] with `/issues` appended, on the same fork.
pub const ISSUES_URL: &str = "https://github.com/bnbcast/OpenEditor/issues";

/// egui temp-data id under which the About window keeps the last
/// crash-bundle export outcome ([`crash_bundle_status_text`]). Temp
/// data is session-only (never persisted to disk), which is all a
/// status line needs. The About render is stateless
/// (`render_about_window(ctx, &mut bool)` has no state struct), so
/// this is how the result survives past the click frame instead of
/// being shown for a single frame only (T1757).
const CRASH_BUNDLE_STATUS_ID: &str = "openeditor.about.crash_bundle_status";

/// One-line description shown under the app name and version.
pub const DESCRIPTION: &str =
    "A free, open-source video editor — the native (egui) rewrite of the OpenEditor web editor.";

/// Crate version baked in at compile time by Cargo.
///
/// `env!("CARGO_PKG_VERSION")` is a compile-time constant: Cargo sets
/// it for every crate it compiles, so reading it costs nothing at
/// runtime and cannot drift from `Cargo.toml`.
pub const BUILD_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Build version shown in the About panel ([`BUILD_VERSION`]).
pub fn build_version() -> &'static str {
    BUILD_VERSION
}

/// Operating-system piece of [`platform_label`], selected by `cfg!`.
fn target_os_label() -> &'static str {
    match (
        cfg!(target_os = "windows"),
        cfg!(target_os = "macos"),
        cfg!(target_os = "linux"),
        cfg!(target_os = "android"),
        cfg!(target_os = "ios"),
    ) {
        (true, _, _, _, _) => "windows",
        (_, true, _, _, _) => "macos",
        (_, _, true, _, _) => "linux",
        (_, _, _, true, _) => "android",
        (_, _, _, _, true) => "ios",
        _ => "unknown-os",
    }
}

/// CPU-architecture piece of [`platform_label`], selected by `cfg!`.
fn target_arch_label() -> &'static str {
    match (
        cfg!(target_arch = "x86_64"),
        cfg!(target_arch = "aarch64"),
        cfg!(target_arch = "x86"),
        cfg!(target_arch = "arm"),
        cfg!(target_arch = "wasm32"),
    ) {
        (true, _, _, _, _) => "x86_64",
        (_, true, _, _, _) => "aarch64",
        (_, _, true, _, _) => "x86",
        (_, _, _, true, _) => "arm",
        (_, _, _, _, true) => "wasm32",
        _ => "unknown-arch",
    }
}

/// Platform label shown in the About panel, e.g. `"windows/x86_64"`.
///
/// Deliberately *not* the `TARGET` environment variable read through
/// the `env!` macro: Cargo only sets `TARGET` for build scripts, not
/// for the `rustc` invocation compiling this crate, so that would be
/// a compile error. `cfg!(target_os)` /
/// `cfg!(target_arch)` are evaluated by `rustc` itself and are always
/// available. The label is therefore honestly `os/arch` only — no
/// vendor/ABI piece (e.g. `msvc` vs `gnu`) is claimed. Every arm
/// returns a `&'static str` literal, so there is no allocation.
pub fn platform_label() -> &'static str {
    match (target_os_label(), target_arch_label()) {
        ("windows", "x86_64") => "windows/x86_64",
        ("windows", "aarch64") => "windows/aarch64",
        ("windows", "x86") => "windows/x86",
        ("windows", "arm") => "windows/arm",
        ("windows", "wasm32") => "windows/wasm32",
        ("windows", _) => "windows/unknown-arch",
        ("macos", "x86_64") => "macos/x86_64",
        ("macos", "aarch64") => "macos/aarch64",
        ("macos", "x86") => "macos/x86",
        ("macos", "arm") => "macos/arm",
        ("macos", "wasm32") => "macos/wasm32",
        ("macos", _) => "macos/unknown-arch",
        ("linux", "x86_64") => "linux/x86_64",
        ("linux", "aarch64") => "linux/aarch64",
        ("linux", "x86") => "linux/x86",
        ("linux", "arm") => "linux/arm",
        ("linux", "wasm32") => "linux/wasm32",
        ("linux", _) => "linux/unknown-arch",
        ("android", "x86_64") => "android/x86_64",
        ("android", "aarch64") => "android/aarch64",
        ("android", "x86") => "android/x86",
        ("android", "arm") => "android/arm",
        ("android", "wasm32") => "android/wasm32",
        ("android", _) => "android/unknown-arch",
        ("ios", "x86_64") => "ios/x86_64",
        ("ios", "aarch64") => "ios/aarch64",
        ("ios", "x86") => "ios/x86",
        ("ios", "arm") => "ios/arm",
        ("ios", "wasm32") => "ios/wasm32",
        ("ios", _) => "ios/unknown-arch",
        _ => "unknown-os/unknown-arch",
    }
}

/// Crash-log path shown in the About panel, as a display string.
///
/// Delegates to [`crate::crash::crash_log_path`] with the exact
/// environment getter the panic hook uses in
/// `crate::crash::install_crash_hook` (`|key| std::env::var(key).ok()`,
/// the `Fn(&str) -> Option<String>` that `crash_log_path` takes) — so
/// the path displayed here is the path the hook appends to, as long as
/// the relevant environment variables have not changed since startup.
/// Resolving the path creates nothing on disk.
pub fn crash_log_path_display() -> String {
    crate::crash::crash_log_path(|key| std::env::var(key).ok())
        .display()
        .to_string()
}

/// Directory a crash bundle exported from About is written into:
/// the parent of `log_path` (the `crashes` directory itself, since
/// the log lives at `.../crashes/crash.log`), falling back to `.`
/// for a parentless path. Pure, so the destination choice is unit
/// testable without touching the file system.
pub fn crash_bundle_dest_dir(log_path: &Path) -> PathBuf {
    log_path
        .parent()
        // A bare file name (`crash.log`) has parent `Some("")`;
        // treat that like no parent.
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Export a crash support bundle from the About window (T1757,
/// AUDIT-COLLAB-312 §3.2.3): resolves the crash log exactly as
/// [`crash_log_path_display`] does and calls
/// `crate::crash::export_crash_bundle` with the log's own directory
/// ([`crash_bundle_dest_dir`]) as the destination — the bundle file
/// lands next to `crash.log`, where a user reporting a bug already
/// is. Returns the bundle path, or the exporter's `Err(String)`.
pub fn export_crash_bundle_from_about() -> Result<PathBuf, String> {
    let log_path = crate::crash::crash_log_path(|key| std::env::var(key).ok());
    let dest_dir = crash_bundle_dest_dir(&log_path);
    crate::crash::export_crash_bundle(&log_path, &dest_dir)
}

/// Status line shown under the "Export crash bundle" button for an
/// export outcome: the bundle path on success, the error otherwise.
/// Pure formatting so both branches are unit testable.
pub fn crash_bundle_status_text(result: &Result<PathBuf, String>) -> String {
    match result {
        Ok(path) => format!("Crash bundle exported to {}", path.display()),
        Err(error) => format!("Export crash bundle failed: {error}"),
    }
}

/// Direct dependencies and their licenses, for the About panel's
/// "Open source" section.
///
/// One `(crate name, license)` entry per direct dependency in
/// `Cargo.toml`, in manifest order: the 11 unconditional
/// `[dependencies]` entries (including `wgpu`), followed by the two
/// target-specific sections (`rfd` under
/// `cfg(not(target_os = "android"))`, then `winit` under
/// `cfg(target_os = "android")`) — 13 entries in total (T2482;
/// `wgpu` is one of the unconditional 11, not a further dependency).
/// License strings are each crate's `package.license` at the version
/// pinned in `Cargo.lock`: `serde` 1.0.230, `serde_json` 1.0.157,
/// `sys-locale` 0.3.2, `egui` 0.29.1, `eframe` 0.29.1, `keyring`
/// 3.6.3, `tungstenite` 0.21.0 and `wgpu` 22.1.0 are MIT OR
/// Apache-2.0; `cpal` 0.15.3, `hound` 3.5.1 and `winit` 0.30.13 are
/// Apache-2.0; `editor-core` 2.0.2 (this workspace's own path crate,
/// `apps/editor-core/Cargo.toml`) and `rfd` 0.15.4 are MIT. Reads
/// were from the local vendored registry sources where present;
/// `cpal`, `hound`, `keyring`, `sys-locale` and `tungstenite` are not
/// vendored locally, so their license was read from the `.crate`
/// package `Cargo.toml` whose SHA-256 matches the `Cargo.lock`
/// checksum for the pinned version (T2482). All entries except
/// `editor-core` are crates.io registry crates; `editor-core` is the
/// in-repo path dependency (`../editor-core`). `wgpu` is listed even
/// though no code names it directly: it is a deliberate direct
/// dependency for feature unification (see `Cargo.toml`).
pub const OPEN_SOURCE_CREDITS: &[(&str, &str)] = &[
    ("serde", "MIT OR Apache-2.0"),
    ("serde_json", "MIT OR Apache-2.0"),
    ("sys-locale", "MIT OR Apache-2.0"),
    ("egui", "MIT OR Apache-2.0"),
    ("eframe", "MIT OR Apache-2.0"),
    ("cpal", "Apache-2.0"),
    ("hound", "Apache-2.0"),
    ("keyring", "MIT OR Apache-2.0"),
    ("wgpu", "MIT OR Apache-2.0"),
    ("tungstenite", "MIT OR Apache-2.0"),
    ("editor-core", "MIT"),
    ("rfd", "MIT"),
    ("winit", "Apache-2.0"),
];

/// Open-source credits shown in the About panel, one
/// `"name — license"` line per entry in [`OPEN_SOURCE_CREDITS`],
/// joined with newlines.
pub fn credits_text() -> String {
    OPEN_SOURCE_CREDITS
        .iter()
        .map(|(name, license)| format!("{name} — {license}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Plain-text diagnostics summary for the "Copy diagnostics" button,
/// ready to paste into a bug report:
///
/// - first line: `"{APP_NAME} {BUILD_VERSION}"`
/// - `"Platform: {platform_label()}"`
/// - `"Crash log: {crash_log_path_display()}"`
/// - `"Fonts: {path display or 'none'}"`, where the path comes from
///   `crate::fonts::first_available_font` — the first system font
///   candidate present as a non-empty file, or `none` if there is none.
pub fn diagnostics_text() -> String {
    let fonts = crate::fonts::first_available_font()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "none".to_string());
    format!(
        "{} {}\nPlatform: {}\nCrash log: {}\nFonts: {}",
        APP_NAME,
        BUILD_VERSION,
        platform_label(),
        crash_log_path_display(),
        fonts,
    )
}

/// Show the About window.
///
/// `open` is bound to the window's close box: while it is `false` this
/// is a no-op, and closing the window (close box or the Close button)
/// sets it to `false`.
///
/// The "Documentation" and "Issues" buttons sit next to the GitHub
/// button and open [`DOCUMENTATION_URL`] / [`ISSUES_URL`] externally,
/// exactly like the GitHub button opens [`REPO_URL`] (T1757). The
/// "Export crash bundle" button under the crash-log path calls
/// [`export_crash_bundle_from_about`] inline (the export is small,
/// local file IO — same click-then-act shape as the other buttons);
/// its outcome is stored in egui temp data under
/// `CRASH_BUNDLE_STATUS_ID` and rendered as a status label on this
/// and subsequent frames until the next export, since this render
/// function is stateless.
pub fn render_about_window(ctx: &Context, open: &mut bool) {
    if !*open {
        return;
    }

    // The Close button cannot write `*open` directly: the `Window`
    // already holds the `&mut bool` for its close box. Flag it here and
    // apply it once `show` (and the window) has returned.
    let mut close_requested = false;
    Window::new("About OpenEditor Native")
        .id(egui::Id::new("openeditor.about"))
        .open(open)
        .default_width(360.0)
        .show(ctx, |ui| {
            ui.label(RichText::new(APP_NAME).strong());
            ui.label(format!("Version {}", build_version()));
            ui.label(format!("Platform {}", platform_label()));
            ui.label(DESCRIPTION);

            ui.separator();
            ui.label("Crash log path:");
            ui.label(RichText::new(crash_log_path_display()).small());
            if ui.button("Export crash bundle").clicked() {
                let status = crash_bundle_status_text(&export_crash_bundle_from_about());
                ctx.data_mut(|data| {
                    data.insert_temp(egui::Id::new(CRASH_BUNDLE_STATUS_ID), status);
                });
            }
            if let Some(status) =
                ctx.data(|data| data.get_temp::<String>(egui::Id::new(CRASH_BUNDLE_STATUS_ID)))
            {
                ui.label(RichText::new(status).small());
            }
            let _ = egui::CollapsingHeader::new("Open source")
                .default_open(true)
                .show(ui, |ui| {
                    ui.label(RichText::new(credits_text()).small());
                });
            if ui.button("Copy diagnostics").clicked() {
                ui.ctx().copy_text(diagnostics_text());
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("GitHub Repository").clicked() {
                    ctx.open_url(egui::OpenUrl::new_tab(REPO_URL));
                }
                if ui.button("Documentation").clicked() {
                    ctx.open_url(egui::OpenUrl::new_tab(DOCUMENTATION_URL));
                }
                if ui.button("Issues").clicked() {
                    ctx.open_url(egui::OpenUrl::new_tab(ISSUES_URL));
                }
                if ui.button("Close").clicked() {
                    close_requested = true;
                }
            });
        });

    if close_requested {
        *open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_metadata_is_well_formed() {
        assert_eq!(APP_NAME, "OpenEditor Native");
        assert!(
            REPO_URL.starts_with("https://github.com/"),
            "REPO_URL must be a GitHub URL: {REPO_URL:?}"
        );
        assert!(!DESCRIPTION.trim().is_empty(), "empty description");
        assert!(
            !env!("CARGO_PKG_VERSION").trim().is_empty(),
            "empty crate version"
        );
    }

    #[test]
    fn documentation_and_issues_urls_pin_fork_repo_not_upstream() {
        // T1757 / AUDIT-COLLAB-312 §3.12.5: native About links the
        // fork (`bnbcast/OpenEditor`), never upstream Augani.
        assert_eq!(REPO_URL, "https://github.com/bnbcast/OpenEditor");
        assert_eq!(
            DOCUMENTATION_URL,
            "https://github.com/bnbcast/OpenEditor#readme"
        );
        assert_eq!(
            ISSUES_URL,
            "https://github.com/bnbcast/OpenEditor/issues"
        );
        // Relationship to the base const, so a future repo move
        // cannot silently split the three URLs apart.
        assert!(
            DOCUMENTATION_URL.starts_with(REPO_URL),
            "DOCUMENTATION_URL must extend REPO_URL: {DOCUMENTATION_URL:?}"
        );
        assert_eq!(ISSUES_URL, format!("{REPO_URL}/issues"));
        for url in [REPO_URL, DOCUMENTATION_URL, ISSUES_URL] {
            assert!(
                !url.contains("Augani") && !url.contains("augani"),
                "About URLs must not point at upstream Augani: {url:?}"
            );
            assert!(
                !url.contains("openreel-video"),
                "About URLs must not point at the upstream repo name: {url:?}"
            );
        }
    }

    #[test]
    fn crash_bundle_dest_dir_is_log_parent_with_dot_fallback() {
        let log = Path::new("/some/app/crashes").join("crash.log");
        assert_eq!(
            crash_bundle_dest_dir(&log),
            Path::new("/some/app/crashes").to_path_buf()
        );
        // Real crash-log path: destination is its `crashes` directory.
        let real_log = crate::crash::crash_log_path(|key| std::env::var(key).ok());
        assert_eq!(
            crash_bundle_dest_dir(&real_log),
            real_log.parent().expect("crash log has a parent").to_path_buf()
        );
        assert_eq!(
            crash_bundle_dest_dir(Path::new("crash.log")),
            PathBuf::from(".")
        );
    }

    #[test]
    fn crash_bundle_status_text_reports_path_on_ok_and_error_on_err() {
        // Single-component path: its display is separator-free on
        // every OS, so the expected string is exact everywhere.
        let ok = crash_bundle_status_text(&Ok(PathBuf::from("crash-bundle.txt")));
        assert_eq!(ok, "Crash bundle exported to crash-bundle.txt");

        let err = crash_bundle_status_text(&Err("disk full".to_string()));
        assert_eq!(err, "Export crash bundle failed: disk full");
    }

    #[test]
    fn build_version_matches_cargo_pkg_version_and_parses_major_minor() {
        assert_eq!(build_version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(build_version(), BUILD_VERSION);

        let version = build_version().trim();
        assert!(!version.is_empty(), "empty build version");
        let mut parts = version.split('.');
        let major = parts.next().expect("version has a major component");
        let minor = parts.next().expect("version has a minor component");
        assert!(
            major.parse::<u32>().is_ok(),
            "major version must parse as a number: {major:?} in {version:?}"
        );
        assert!(
            minor.parse::<u32>().is_ok(),
            "minor version must parse as a number: {minor:?} in {version:?}"
        );
    }

    #[test]
    fn platform_label_matches_cfg_on_this_host() {
        // Expected pieces computed the same way `platform_label` does:
        // from `cfg!` on the test host.
        let expected_os = if cfg!(target_os = "windows") {
            "windows"
        } else if cfg!(target_os = "macos") {
            "macos"
        } else if cfg!(target_os = "linux") {
            "linux"
        } else if cfg!(target_os = "android") {
            "android"
        } else if cfg!(target_os = "ios") {
            "ios"
        } else {
            "unknown-os"
        };
        let expected_arch = if cfg!(target_arch = "x86_64") {
            "x86_64"
        } else if cfg!(target_arch = "aarch64") {
            "aarch64"
        } else if cfg!(target_arch = "x86") {
            "x86"
        } else if cfg!(target_arch = "arm") {
            "arm"
        } else if cfg!(target_arch = "wasm32") {
            "wasm32"
        } else {
            "unknown-arch"
        };
        let expected = if expected_os == "unknown-os" {
            "unknown-os/unknown-arch".to_string()
        } else {
            format!("{expected_os}/{expected_arch}")
        };
        assert_eq!(platform_label(), expected.as_str());
        assert!(!platform_label().is_empty(), "empty platform label");

        // Direct `cfg!` consistency spot-checks for the common hosts.
        if cfg!(target_os = "windows") {
            assert!(platform_label().starts_with("windows/"), "{:?}", platform_label());
        } else if cfg!(target_os = "macos") {
            assert!(platform_label().starts_with("macos/"), "{:?}", platform_label());
        } else if cfg!(target_os = "linux") {
            assert!(platform_label().starts_with("linux/"), "{:?}", platform_label());
        }
        if cfg!(target_arch = "x86_64") && expected_os != "unknown-os" {
            assert!(platform_label().ends_with("/x86_64"), "{:?}", platform_label());
        } else if cfg!(target_arch = "aarch64") && expected_os != "unknown-os" {
            assert!(platform_label().ends_with("/aarch64"), "{:?}", platform_label());
        }
    }

    #[test]
    fn crash_log_path_display_ends_with_crash_log_basename() {
        let display = crash_log_path_display();
        assert!(
            display.ends_with("crash.log"),
            "crash log display must end with crash.log: {display:?}"
        );
        let path = std::path::Path::new(&display);
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("crash.log"),
            "basename must be crash.log: {display:?}"
        );
        assert!(
            path.components()
                .any(|component| component.as_os_str() == std::ffi::OsStr::new("crashes")),
            "path must go through the crashes directory: {display:?}"
        );
        // Delegates to `crash_log_path` with the panic hook's getter.
        assert_eq!(
            display,
            crate::crash::crash_log_path(|key| std::env::var(key).ok())
                .display()
                .to_string()
        );
    }

    #[test]
    fn open_source_credits_nonempty_contains_egui_and_serde_no_duplicates() {
        assert!(
            !OPEN_SOURCE_CREDITS.is_empty(),
            "open-source credits must be non-empty"
        );
        for (name, license) in OPEN_SOURCE_CREDITS {
            assert!(!name.trim().is_empty(), "empty credit name");
            assert!(!license.trim().is_empty(), "empty license for {name:?}");
        }

        // Every direct dependency from Cargo.toml (T2482): the 11
        // unconditional `[dependencies]` entries (wgpu among them) plus
        // rfd (cfg(not android)) and winit (cfg(android)) = 13 entries.
        // Pin the exact count so a dependency added to the manifest
        // without a matching credit fails here.
        assert_eq!(
            OPEN_SOURCE_CREDITS.len(),
            13,
            "one credit per direct dependency (11 unconditional + rfd + winit)"
        );
        for expected in [
            "serde",
            "serde_json",
            "sys-locale",
            "egui",
            "eframe",
            "cpal",
            "hound",
            "keyring",
            "wgpu",
            "tungstenite",
            "editor-core",
            "rfd",
            "winit",
        ] {
            assert!(
                OPEN_SOURCE_CREDITS.iter().any(|(name, _)| *name == expected),
                "missing credit for direct dependency {expected:?}"
            );
        }
        // Licenses added in T2482, pinned exactly (package.license at
        // the Cargo.lock versions): cpal/hound/winit are Apache-2.0
        // only (no MIT alternative), unlike the MIT OR Apache-2.0 set.
        for (name, expected_license) in [
            ("cpal", "Apache-2.0"),
            ("hound", "Apache-2.0"),
            ("winit", "Apache-2.0"),
            ("keyring", "MIT OR Apache-2.0"),
            ("sys-locale", "MIT OR Apache-2.0"),
            ("tungstenite", "MIT OR Apache-2.0"),
            ("rfd", "MIT"),
            ("editor-core", "MIT"),
        ] {
            let license = OPEN_SOURCE_CREDITS
                .iter()
                .find(|(credit_name, _)| *credit_name == name)
                .map(|(_, license)| *license)
                .unwrap_or_else(|| panic!("credits must contain a {name} entry"));
            assert_eq!(
                license, expected_license,
                "{name} license must be {expected_license:?} per its pinned package.license"
            );
        }
        let egui_license = OPEN_SOURCE_CREDITS
            .iter()
            .find(|(name, _)| *name == "egui")
            .map(|(_, license)| *license)
            .expect("credits must contain an egui entry");
        assert!(
            egui_license.contains("MIT") && egui_license.contains("Apache-2.0"),
            "egui license must be MIT OR Apache-2.0 per the T810 audit: {egui_license:?}"
        );
        let serde_license = OPEN_SOURCE_CREDITS
            .iter()
            .find(|(name, _)| *name == "serde")
            .map(|(_, license)| *license)
            .expect("credits must contain a serde entry");
        assert!(
            serde_license.contains("MIT") && serde_license.contains("Apache-2.0"),
            "serde license must be MIT OR Apache-2.0 per the T810 audit: {serde_license:?}"
        );

        let mut seen = std::collections::HashSet::new();
        for (name, _) in OPEN_SOURCE_CREDITS {
            assert!(seen.insert(*name), "duplicate credit name: {name:?}");
        }
    }

    #[test]
    fn credits_text_is_name_em_dash_license_per_line() {
        let text = credits_text();
        assert!(!text.trim().is_empty(), "empty credits text");
        assert!(
            text.contains("egui — MIT OR Apache-2.0"),
            "credits text must contain the egui entry: {text:?}"
        );
        assert!(
            text.contains("serde — MIT OR Apache-2.0"),
            "credits text must contain the serde entry: {text:?}"
        );

        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines.len(),
            OPEN_SOURCE_CREDITS.len(),
            "one credits line per entry: {text:?}"
        );
        for (line, (name, license)) in lines.iter().zip(OPEN_SOURCE_CREDITS.iter()) {
            assert_eq!(line.to_string(), format!("{name} — {license}"));
        }
    }

    #[test]
    fn diagnostics_text_contains_version_platform_and_crash_log_suffix() {
        let text = diagnostics_text();

        let first_line = format!("{} {}", APP_NAME, BUILD_VERSION);
        assert!(
            text.starts_with(&first_line),
            "diagnostics must start with {first_line:?}: {text:?}"
        );
        assert!(
            text.contains(&format!("Platform: {}", platform_label())),
            "diagnostics must contain the platform label: {text:?}"
        );
        assert!(
            text.contains(&format!("Crash log: {}", crash_log_path_display())),
            "diagnostics must contain the crash-log path display: {text:?}"
        );
        let crash_line = text
            .lines()
            .find(|line| line.starts_with("Crash log:"))
            .expect("diagnostics must have a Crash log line");
        assert!(
            crash_line.ends_with("crash.log"),
            "crash log line must end with crash.log: {crash_line:?}"
        );
    }

    #[test]
    fn diagnostics_text_has_fonts_line() {
        let text = diagnostics_text();
        let fonts_line = text
            .lines()
            .find(|line| line.starts_with("Fonts:"))
            .expect("diagnostics must have a Fonts line");
        assert!(
            fonts_line.starts_with("Fonts:"),
            "fonts line must start with \"Fonts:\": {fonts_line:?}"
        );
        let value = fonts_line
            .strip_prefix("Fonts: ")
            .expect("fonts line must be \"Fonts: <value>\"");
        assert!(!value.trim().is_empty(), "empty fonts value: {fonts_line:?}");
        // Value is the first available font's display path, or "none".
        let expected = crate::fonts::first_available_font()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "none".to_string());
        assert_eq!(value, expected.as_str());
    }

    #[test]
    fn render_closed_window_is_a_noop_and_open_window_renders() {
        let ctx = Context::default();

        let mut open = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_about_window(ctx, &mut open);
        });
        assert!(!open, "closed about window must stay closed");

        let mut open = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_about_window(ctx, &mut open);
        });
        assert!(open, "rendering without a close click keeps the window open");
    }
}
