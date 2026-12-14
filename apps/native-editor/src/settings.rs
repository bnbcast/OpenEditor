//! App settings: JSON persistence and the egui settings window (T516).
//!
//! [`Settings`] is persisted as pretty JSON at
//! `$OPENREEL_CONFIG_DIR/settings.json` when that environment variable
//! is set and non-empty, otherwise at
//! `%APPDATA%/OpenEditor/settings.json` on Windows (fallbacks:
//! `$XDG_CONFIG_HOME/OpenEditor/` then `$HOME/.config/OpenEditor/`).
//! Path resolution is done manually from environment variables — no
//! `dirs`-style dependency.
//!
//! # i18n coordination (T504)
//!
//! This module is deliberately independent of `crate::i18n`: it never
//! names the `I18n` type, so it compiles whether or not the integrator
//! has wired `pub mod i18n;` into `lib.rs`. Callers pass a translator
//! closure instead:
//!
//! ```ignore
//! // With T504's I18n available:
//! render_settings_window(ctx, &mut settings, &mut open, |k| i18n.t(k, &[]));
//! // Without it, raw English source keys are shown unchanged:
//! render_settings_raw(ctx, &mut settings, &mut open);
//! ```
//!
//! The keys used are existing source strings in
//! `packages/i18n/src/en.json`: `"Settings"`, `"Language"`, `"Theme"`,
//! `"Dark"` and `"Automatically save projects"`.
//!
//! # Loading policy
//!
//! [`Settings::load`] / [`Settings::load_from_path`] are infallible by
//! design: a missing file, an unreadable file, or corrupt JSON all
//! yield [`Settings::default`] instead of an error, so startup never
//! fails because of a broken settings file. Individual missing fields
//! in otherwise-valid JSON take their per-field defaults, and the
//! loaded `language` is normalized to a supported locale code
//! (unknown codes fall back to `"en"`).

use std::path::{Path, PathBuf};

use eframe::egui;
use serde::{Deserialize, Serialize};

/// Environment variable naming the config directory directly (no
/// `OpenEditor` suffix is appended when it is set).
pub const CONFIG_DIR_ENV: &str = "OPENREEL_CONFIG_DIR";

/// Settings file name inside the config directory.
pub const SETTINGS_FILE_NAME: &str = "settings.json";

/// Per-app directory appended to `%APPDATA%` / `$XDG_CONFIG_HOME`.
pub const APP_DIR_NAME: &str = "OpenEditor";

/// Locale code used when none is configured or recognized.
pub const DEFAULT_LANGUAGE: &str = "en";

/// `(locale code, autonym)` pairs offered in the language combo, in
/// display order. Mirrors `i18n::LANGUAGE_NAMES` (T504) and
/// `packages/i18n/src/*.json`; duplicated here so this module stays
/// independent of the i18n module.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("zh-CN", "简体中文"),
    ("cs", "Čeština"),
    ("fr", "Français"),
    ("tr", "Türkçe"),
    ("vi", "Tiếng Việt"),
];

fn default_language() -> String {
    DEFAULT_LANGUAGE.to_string()
}

fn default_true() -> bool {
    true
}

/// User preferences persisted between sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Active locale code, one of [`LANGUAGES`] (e.g. `"en"`, `"zh-CN"`).
    #[serde(default = "default_language")]
    pub language: String,
    /// `true` = dark theme (`egui::Visuals::dark()`), `false` = light.
    #[serde(default = "default_true")]
    pub theme_dark: bool,
    /// Whether projects are saved automatically at regular intervals.
    #[serde(default = "default_true")]
    pub autosave: bool,
}

impl Default for Settings {
    /// English, dark theme, autosave on — matching the web app's
    /// settings-store defaults (`language: "en"`, `autoSave: true`).
    fn default() -> Self {
        Self {
            language: default_language(),
            theme_dark: true,
            autosave: true,
        }
    }
}

impl Settings {
    /// Load from the default location ([`settings_path`]); missing or
    /// corrupt files yield [`Settings::default`], never an error.
    pub fn load() -> Self {
        Self::load_from_path(&settings_path())
    }

    /// Load from an explicit path (missing/corrupt -> defaults; the
    /// loaded `language` is normalized via [`normalize_language`]).
    pub fn load_from_path(path: &Path) -> Self {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(_) => return Self::default(),
        };
        match serde_json::from_str::<Settings>(&text) {
            Ok(mut settings) => {
                settings.language = normalize_language(&settings.language).to_string();
                settings
            }
            Err(_) => Self::default(),
        }
    }

    /// Save to the default location ([`settings_path`]), creating the
    /// config directory if needed.
    pub fn save(&self) -> std::io::Result<()> {
        self.save_to_path(&settings_path())
    }

    /// Save to an explicit path as pretty JSON. Parent directories are
    /// created; the write goes to a sibling `.tmp` file that is then
    /// renamed over the destination (best-effort replace on Windows),
    /// so an interrupted save cannot leave a half-written file.
    pub fn save_to_path(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        match std::fs::rename(&tmp, path) {
            Ok(()) => Ok(()),
            Err(first_error) => {
                // Windows `rename` refuses to replace an existing file.
                let _ = std::fs::remove_file(path);
                match std::fs::rename(&tmp, path) {
                    Ok(()) => Ok(()),
                    Err(_) => {
                        let _ = std::fs::remove_file(&tmp);
                        Err(first_error)
                    }
                }
            }
        }
    }

    /// Autonym for the active language (e.g. `"Français"`), or the raw
    /// code when it is not in [`LANGUAGES`].
    pub fn language_name(&self) -> &str {
        LANGUAGES
            .iter()
            .find(|(code, _)| *code == self.language)
            .map(|(_, name)| *name)
            .unwrap_or(&self.language)
    }

    /// Whether `code` exactly matches a supported locale code.
    pub fn is_supported_language(code: &str) -> bool {
        LANGUAGES.iter().any(|(supported, _)| *supported == code)
    }
}

/// Normalize a user/system locale string to a supported code:
/// case-insensitive, `_` treated as `-`, a bare/prefixed `zh` maps to
/// `"zh-CN"`, any other known base language (`fr-FR` -> `fr`) is used
/// as-is, and unknown/empty input falls back to [`DEFAULT_LANGUAGE`].
/// (Same rules as T504's `i18n::normalize_locale`, kept local so this
/// module does not depend on it.)
pub fn normalize_language(input: &str) -> &'static str {
    let normalized = input.trim().replace('_', "-");
    if normalized.is_empty() {
        return DEFAULT_LANGUAGE;
    }
    for (code, _) in LANGUAGES {
        if normalized.eq_ignore_ascii_case(code) {
            return code;
        }
    }
    let base = normalized
        .split('-')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if base == "zh" {
        return "zh-CN";
    }
    for (code, _) in LANGUAGES {
        if base.eq_ignore_ascii_case(code) {
            return code;
        }
    }
    DEFAULT_LANGUAGE
}

/// Config directory: `$OPENREEL_CONFIG_DIR` verbatim when set,
/// else `%APPDATA%/OpenEditor`, else `$XDG_CONFIG_HOME/OpenEditor`,
/// else `$HOME/.config/OpenEditor`.
pub fn config_dir() -> PathBuf {
    resolve_config_dir(
        std::env::var(CONFIG_DIR_ENV).ok().as_deref(),
        std::env::var("APPDATA").ok().as_deref(),
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

/// Default settings file location: `config_dir()/settings.json`.
pub fn settings_path() -> PathBuf {
    config_dir().join(SETTINGS_FILE_NAME)
}

/// Pure core of [`config_dir`] over already-read env values (empty or
/// whitespace-only values count as unset), so the precedence rules are
/// testable without mutating process environment.
fn resolve_config_dir(
    override_dir: Option<&str>,
    appdata: Option<&str>,
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> PathBuf {
    let clean = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = clean(override_dir) {
        return dir;
    }
    if let Some(dir) = clean(appdata) {
        return dir.join(APP_DIR_NAME);
    }
    if let Some(dir) = clean(xdg_config_home) {
        return dir.join(APP_DIR_NAME);
    }
    if let Some(dir) = clean(home) {
        return dir.join(".config").join(APP_DIR_NAME);
    }
    PathBuf::from(".config").join(APP_DIR_NAME)
}

/// Apply the persisted theme to an egui context. Call once at startup
/// (with the loaded [`Settings::theme_dark`]) and whenever the theme
/// toggle changes; [`render_settings_window`] also applies it every
/// frame it is shown.
pub fn apply_theme(ctx: &egui::Context, theme_dark: bool) {
    ctx.set_visuals(if theme_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    });
}

/// Show the settings window (always visible while this is called; no
/// close button) and return whether any setting changed this frame.
///
/// `translate` maps English source keys to display strings — pass
/// `|key| i18n.t(key, &[])` when T504's `I18n` is available, or
/// `|key| key.to_owned()` for raw keys. Prefer
/// [`render_settings_window`] when the window needs a close button.
pub fn render_settings<F>(ctx: &egui::Context, settings: &mut Settings, translate: F) -> bool
where
    F: Fn(&str) -> String,
{
    show_settings_window(ctx, settings, None, &translate)
}

/// Show the settings window with a close button bound to `open`
/// (set to `false` when the user closes it). Returns whether any
/// setting changed this frame; the caller owns persistence, e.g.
/// `if render_settings_window(...) { let _ = settings.save(); }`.
pub fn render_settings_window<F>(
    ctx: &egui::Context,
    settings: &mut Settings,
    open: &mut bool,
    translate: F,
) -> bool
where
    F: Fn(&str) -> String,
{
    show_settings_window(ctx, settings, Some(open), &translate)
}

/// [`render_settings_window`] with raw English source keys (identity
/// translation) for callers that have no `I18n` wired up yet.
pub fn render_settings_raw(ctx: &egui::Context, settings: &mut Settings, open: &mut bool) -> bool {
    show_settings_window(ctx, settings, Some(open), &|key: &str| key.to_owned())
}

fn show_settings_window(
    ctx: &egui::Context,
    settings: &mut Settings,
    open: Option<&mut bool>,
    translate: &dyn Fn(&str) -> String,
) -> bool {
    // Apply the persisted theme every frame so opening this window
    // (and the toggle below) takes effect immediately.
    apply_theme(ctx, settings.theme_dark);
    let before = settings.clone();

    let mut window = egui::Window::new(translate("Settings")).default_width(320.0);
    if let Some(open) = open {
        window = window.open(open);
    }
    let _response = window.show(ctx, |ui| {
        // Language combo: autonyms are shown untranslated by design,
        // so each entry stays readable in its own language.
        let selected_text = settings.language_name().to_owned();
        egui::ComboBox::from_label(translate("Language"))
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                for (code, name) in LANGUAGES {
                    ui.selectable_value(&mut settings.language, (*code).to_string(), *name);
                }
            });

        ui.separator();
        ui.label(translate("Theme"));
        ui.checkbox(&mut settings.theme_dark, translate("Dark"));

        ui.separator();
        ui.checkbox(
            &mut settings.autosave,
            translate("Automatically save projects"),
        );
    });

    let changed = *settings != before;
    if settings.theme_dark != before.theme_dark {
        apply_theme(ctx, settings.theme_dark);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "openreel-settings-test-{tag}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn defaults_are_english_dark_autosave() {
        let settings = Settings::default();
        assert_eq!(settings.language, "en");
        assert!(settings.theme_dark);
        assert!(settings.autosave);
    }

    #[test]
    fn save_load_roundtrip_in_temp_dir() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("nested").join(SETTINGS_FILE_NAME);
        let expected = Settings {
            language: "fr".to_string(),
            theme_dark: false,
            autosave: false,
        };

        expected
            .save_to_path(&path)
            .expect("save creates parent dirs and writes JSON");

        let text = std::fs::read_to_string(&path).expect("settings file written");
        assert!(text.contains("\"language\": \"fr\""), "json: {text}");
        assert!(text.contains("\"theme_dark\": false"), "json: {text}");
        assert!(text.contains("\"autosave\": false"), "json: {text}");

        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded, expected);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_returns_defaults() {
        let path = temp_dir("missing").join(SETTINGS_FILE_NAME);
        assert_eq!(Settings::load_from_path(&path), Settings::default());
    }

    #[test]
    fn corrupt_file_returns_defaults() {
        let dir = temp_dir("corrupt");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        std::fs::write(&path, "{ not json !!!").expect("write corrupt file");
        assert_eq!(Settings::load_from_path(&path), Settings::default());

        // Valid JSON with wrong-typed fields is also corrupt for us.
        std::fs::write(&path, r#"{"language": 3, "theme_dark": "yes"}"#)
            .expect("write wrong-typed file");
        assert_eq!(Settings::load_from_path(&path), Settings::default());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_json_fills_field_defaults() {
        let dir = temp_dir("partial");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::write(&path, r#"{"theme_dark": false}"#).expect("write partial file");

        let loaded = Settings::load_from_path(&path);
        assert_eq!(
            loaded,
            Settings {
                language: "en".to_string(),
                theme_dark: false,
                autosave: true,
            }
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loaded_language_is_normalized() {
        let dir = temp_dir("locale");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        std::fs::write(&path, r#"{"language": "ZH_cn"}"#).expect("write zh file");
        assert_eq!(Settings::load_from_path(&path).language, "zh-CN");

        std::fs::write(&path, r#"{"language": "fr-FR"}"#).expect("write fr file");
        assert_eq!(Settings::load_from_path(&path).language, "fr");

        std::fs::write(&path, r#"{"language": "xx-YY"}"#).expect("write unknown file");
        assert_eq!(Settings::load_from_path(&path).language, "en");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_dir_resolution_precedence() {
        // Override wins verbatim (no OpenEditor suffix appended).
        assert_eq!(
            resolve_config_dir(Some("/tmp/my-config"), Some("/appdata"), None, None),
            PathBuf::from("/tmp/my-config")
        );
        // Empty/whitespace override counts as unset.
        assert_eq!(
            resolve_config_dir(Some("  "), Some("/appdata"), None, None),
            PathBuf::from("/appdata").join("OpenEditor")
        );
        assert_eq!(
            resolve_config_dir(None, Some("/appdata"), Some("/xdg"), Some("/home/u")),
            PathBuf::from("/appdata").join("OpenEditor")
        );
        assert_eq!(
            resolve_config_dir(None, None, Some("/xdg"), Some("/home/u")),
            PathBuf::from("/xdg").join("OpenEditor")
        );
        assert_eq!(
            resolve_config_dir(None, None, None, Some("/home/u")),
            PathBuf::from("/home/u").join(".config").join("OpenEditor")
        );
        assert_eq!(
            resolve_config_dir(None, None, None, None),
            PathBuf::from(".config").join("OpenEditor")
        );
    }

    #[test]
    fn languages_cover_the_six_shipped_locales() {
        assert_eq!(
            LANGUAGES,
            &[
                ("en", "English"),
                ("zh-CN", "简体中文"),
                ("cs", "Čeština"),
                ("fr", "Français"),
                ("tr", "Türkçe"),
                ("vi", "Tiếng Việt"),
            ]
        );
        for (code, _) in LANGUAGES {
            assert!(Settings::is_supported_language(code), "code: {code}");
            assert_eq!(normalize_language(code), *code);
        }
        assert!(!Settings::is_supported_language("de"));
        assert_eq!(normalize_language(""), "en");
        assert_eq!(normalize_language("zh"), "zh-CN");
    }

    #[test]
    fn language_name_resolves_autonym() {
        let mut settings = Settings::default();
        assert_eq!(settings.language_name(), "English");
        settings.language = "vi".to_string();
        assert_eq!(settings.language_name(), "Tiếng Việt");
        settings.language = "xx".to_string();
        assert_eq!(settings.language_name(), "xx");
    }
}
