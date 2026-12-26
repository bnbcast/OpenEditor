//! OpenEditor native (egui) editor crate.
//!
//! Full native rewrite of the web editor (see MIGRATION.md). Integrator
//! note: parallel spike agents each rewrote this file during the initial
//! wave; this is the reconciled module list — every .rs file in src/ is
//! declared exactly once. Keep it that way when adding modules.

#![deny(unsafe_code)]
// T2721: model.rs web-fixture `json!` literals nest past the
// default recursion limit in lib-test expansion.
#![recursion_limit = "256"]

pub mod about;
pub mod agent_connect;
pub mod agent_sheet;
pub mod ai_chat;
pub mod ai_http;
pub mod ai_keychain;
pub mod ai_settings;
pub mod app;
pub mod audio_mixdown;
pub mod audio_preview;
pub mod audio_rack;
pub mod autosave;
pub mod captions;
pub mod collab;
pub mod collab_ops;
pub mod comments;
/// Pure multicam ops on clip metadata values + plain structs (seam
/// spec T2414 §3.2 steps 1-4; no `model` dependency yet).
pub mod multicam;
pub mod color;
pub mod crash;
pub mod crop;
pub mod ducking;
pub mod effects;
pub mod export;
pub mod export_dialog;
pub mod export_queue;
pub mod fonts;
pub mod graphic_instances;
pub mod i18n;
pub mod inspector;
pub mod keyframes;
pub mod lessons;
pub mod loudness_meter;
pub mod markers;
pub mod mcp_clients;
pub mod mcp_panel;
pub mod mcp_server;
pub mod mcp_shim;
pub mod media_pool;
pub mod mixer;
pub mod model;
pub mod onboarding;
pub mod playback;
pub mod practice;
pub mod practice_sheet;
pub mod preview;
pub mod project_io;
pub mod reframe;
pub mod render_cache_panel;
pub mod settings;
pub mod shapes;
pub mod share;
pub mod shortcuts_help;
pub mod speed;
pub mod templates;
pub mod text_clip;
pub mod timeline;
pub mod timeline_ops;
pub mod transcript;
pub mod transitions;
pub mod tracking;
pub mod transport;
pub mod undo;
pub mod voiceover;
pub mod waveform;
pub mod welcome;
pub mod whisper_sidecar;

pub use app::NativeEditorApp;
pub use project_io::{
    load_project, open_project_dialog, save_project, save_project_dialog, ProjectIoError,
    ProjectModel,
};

// --- OS dark-mode probe (T2197, for T1707 `theme_auto`) ---

/// Whether the OS is currently in dark mode. Purely a probe: feeds
/// `settings::effective_dark(&settings, system_dark)` for callers
/// whose `theme_auto` preference is on (T1707).
///
/// Per platform:
/// - Windows: `reg query
///   HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize
///   /v AppsUseLightTheme` (no shell, fixed args, output captured);
///   `AppsUseLightTheme` DWORD `0` -> dark, `1` -> light.
/// - macOS: `defaults read -g AppleInterfaceStyle`; `Dark` -> dark
///   (in light mode the key is absent and the command fails).
/// - Other Unix: heuristic only — `GTK_THEME` containing `dark`
///   (case-insensitive) -> dark; many Unix desktops set no such
///   variable, so absence means light here, not a proven preference.
/// - Anything else: `false`.
///
/// Every failure (spawn error, non-zero exit, unparsable or missing
/// value, unset env var) yields the documented light default
/// `false` — the non-dark branch of `settings::apply_theme`.
///
/// Blocking/timeout: `Command::output` blocks with no timeout
/// wrapper. `reg query` / `defaults read` are fast local queries, so
/// this is acceptable as a *startup-only* probe; do not call it per
/// frame. App wiring (follow-up, not done here): cache one result at
/// startup and pass it to `effective_dark` at the apply site in
/// `app.rs:9376` (`settings::apply_theme(ctx, self.settings.theme_dark)`
/// in `NativeEditorApp::update`).
pub fn system_dark_mode() -> bool {
    system_dark_mode_impl()
}

#[cfg(windows)]
fn system_dark_mode_impl() -> bool {
    let output = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "/v",
            "AppsUseLightTheme",
        ])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            parse_reg_dark_value(&String::from_utf8_lossy(&output.stdout)).unwrap_or(false)
        }
        _ => false,
    }
}

#[cfg(target_os = "macos")]
fn system_dark_mode_impl() -> bool {
    let output = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleInterfaceStyle"])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            parse_macos_dark_value(&String::from_utf8_lossy(&output.stdout))
        }
        _ => false,
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn system_dark_mode_impl() -> bool {
    std::env::var("GTK_THEME")
        .map(|value| value.to_ascii_lowercase().contains("dark"))
        .unwrap_or(false)
}

#[cfg(not(any(windows, target_os = "macos", unix)))]
fn system_dark_mode_impl() -> bool {
    false
}

/// Parse `reg query ... /v AppsUseLightTheme` output: find the
/// `AppsUseLightTheme` line, parse the hex DWORD after `REG_DWORD`,
/// map `0` -> `Some(true)` (dark), `1` -> `Some(false)` (light).
/// Anything else (no such line, no `REG_DWORD`, unparsable or other
/// value) -> `None`; callers fall back to the light default.
pub fn parse_reg_dark_value(output: &str) -> Option<bool> {
    for line in output.lines() {
        if !line.contains("AppsUseLightTheme") {
            continue;
        }
        let Some(after) = line.split("REG_DWORD").nth(1) else {
            continue;
        };
        let Some(token) = after.split_whitespace().next() else {
            return None;
        };
        let hex = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
            .unwrap_or(token);
        return match u32::from_str_radix(hex, 16) {
            Ok(0) => Some(true),
            Ok(1) => Some(false),
            _ => None,
        };
    }
    None
}

/// Parse `defaults read -g AppleInterfaceStyle` output: trimmed
/// exactly `"Dark"` -> `true`; anything else (`Light`, empty,
/// garbage) -> `false`.
pub fn parse_macos_dark_value(output: &str) -> bool {
    output.trim() == "Dark"
}

/// Android entrypoint (PR-A): the cdylib's `android_main` symbol. This
/// must live in the library crate root — the spike workflow builds
/// `--lib` only (`cargo ndk build --lib`, `cargo check --lib`), so an
/// `android_main` defined in the desktop binary (`src/main.rs`, which
/// carries a mirror of this entrypoint) is not linked into
/// `libmain.so`. NOTE: exact symbol/ABI form must be confirmed against
/// android-activity 0.6.1 at first CI (source unverified locally);
/// `#[unsafe(no_mangle)]` shown as in android-activity examples, with
/// an item-scoped `#[allow(unsafe_code)]`: a crate-level `forbid`
/// cannot be overridden, so the crate root uses `deny` (still an
/// error everywhere else) and only this entrypoint opts in. The
/// crash hook is installed here too, mirroring desktop `fn main`.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub fn android_main(app: winit::platform::android::activity::AndroidApp) {
    crate::crash::install_crash_hook();
    // `eprintln!` on Android routes to logcat; this is the
    // diagnostic for R8 pid-none exits, where discarding the
    // `Err` previously left no trace.
    let result = crate::app::run_native_android(app);
    match result {
        Ok(()) => {}
        Err(e) => eprintln!("openeditor: run_native_android failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_macos_dark_value, parse_reg_dark_value};

    #[test]
    fn parse_reg_dark_value_zero_is_dark_spaces() {
        let output = "\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\n    AppsUseLightTheme    REG_DWORD    0x0\n";
        assert_eq!(parse_reg_dark_value(output), Some(true));
    }

    #[test]
    fn parse_reg_dark_value_one_is_light_tabs() {
        let output = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\r\n\tAppsUseLightTheme\tREG_DWORD\t0x1\r\n";
        assert_eq!(parse_reg_dark_value(output), Some(false));
    }

    #[test]
    fn parse_reg_dark_value_missing_or_other_is_none() {
        assert_eq!(parse_reg_dark_value(""), None);
        assert_eq!(parse_reg_dark_value("garbage\n"), None);
        assert_eq!(
            parse_reg_dark_value("    AppsUseLightTheme    REG_DWORD    0x2\n"),
            None
        );
        assert_eq!(
            parse_reg_dark_value("    AppsUseLightTheme    REG_DWORD    0xzz\n"),
            None
        );
        assert_eq!(parse_reg_dark_value("    AppsUseLightTheme\n"), None);
        assert_eq!(
            parse_reg_dark_value("    OtherValue    REG_DWORD    0x0\n"),
            None
        );
    }

    #[test]
    fn parse_macos_dark_value_dark_light_garbage() {
        assert!(parse_macos_dark_value("Dark"));
        assert!(parse_macos_dark_value("Dark\n"));
        assert!(parse_macos_dark_value("  Dark  "));
        assert!(!parse_macos_dark_value("Light"));
        assert!(!parse_macos_dark_value(""));
        assert!(!parse_macos_dark_value("garbage"));
        assert!(!parse_macos_dark_value("DarkMode"));
    }
}
