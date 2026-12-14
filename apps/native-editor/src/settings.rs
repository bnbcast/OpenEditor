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
//! loaded value is run through [`Settings::sanitize_all`] (the
//! `language` is normalized to a supported locale code — unknown codes
//! fall back to `"en"` — and the export/voiceover preferences are
//! trimmed, clamped, and validated; see that method).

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

/// Default persisted export quality, percent (`0..=100`).
///
/// Persisted preference only: `export.rs` encodes an explicit `-b:v`
/// bitrate from its presets today, not a percent/CRF quality, so this
/// value is stored for the export dialog/integrator to map later and
/// is only validated/clamped here.
pub const DEFAULT_EXPORT_QUALITY: u8 = 80;

/// Maximum persisted export quality, percent.
pub const MAX_EXPORT_QUALITY: u8 = 100;

/// Default persisted export container. Validation set is
/// [`EXPORT_FORMATS`]; anything else sanitizes to this value. (The
/// current `export.rs` engine is MP4-only — storing `mov`/`mkv`/`webm`
/// here records a preference ahead of engine support, it does not
/// claim the encoder accepts them yet.)
pub const DEFAULT_EXPORT_FORMAT: &str = "mp4";

/// Export container names accepted for the persisted
/// [`Settings::export_format`] preference, in display order.
pub const EXPORT_FORMATS: &[&str] = &["mp4", "mov", "mkv", "webm"];

/// Maximum voiceover countdown/pre-roll, seconds. Mirrors
/// `voiceover::MAX_PRE_ROLL_SECONDS` (`5.0`); duplicated here so this
/// module stays independent of the voiceover module (as with
/// [`LANGUAGES`]).
pub const MAX_VOICEOVER_COUNTDOWN_SEC: f32 = 5.0;

/// Default voiceover countdown, seconds, used when the field is
/// missing from older settings JSON. Mirrors
/// `voiceover::DEFAULT_PRE_ROLL_SECONDS` / `VoiceoverPrefs::default`
/// (`3.0`). This is only the *missing-field* default: an explicitly
/// non-finite value sanitizes to `0.0` (see
/// [`clamp_voiceover_countdown_sec`]).
pub const DEFAULT_VOICEOVER_COUNTDOWN_SEC: f32 = 3.0;

fn default_language() -> String {
    DEFAULT_LANGUAGE.to_string()
}

fn default_true() -> bool {
    true
}

fn default_export_quality() -> u8 {
    DEFAULT_EXPORT_QUALITY
}

fn default_export_format() -> String {
    DEFAULT_EXPORT_FORMAT.to_string()
}

fn default_voiceover_countdown_sec() -> f32 {
    DEFAULT_VOICEOVER_COUNTDOWN_SEC
}

/// User preferences persisted between sessions.
///
/// Every field carries a serde default, so settings JSON written
/// before a field existed still loads unchanged (missing fields take
/// the defaults below). `Eq` is deliberately not derived: the
/// voiceover countdown is an `f32`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// Last directory picked in the export dialog; `None` = none
    /// remembered yet. Trimmed by [`Settings::sanitize_all`] /
    /// [`Settings::set_last_export_dir`] (blank -> `None`).
    #[serde(default)]
    pub last_export_dir: Option<String>,
    /// Preferred export quality percent, clamped `0..=100`
    /// ([`DEFAULT_EXPORT_QUALITY`] when missing). Parsed via
    /// `i64` on load so an out-of-range JSON number (e.g. `999`)
    /// clamps to `100` instead of failing the whole file as corrupt
    /// (`u8` would overflow); see [`Settings::set_export_quality`].
    #[serde(
        default = "default_export_quality",
        deserialize_with = "deserialize_export_quality"
    )]
    pub export_quality: u8,
    /// Preferred export container, one of [`EXPORT_FORMATS`]
    /// (`"mp4"` default); anything else sanitizes to `"mp4"`.
    #[serde(
        default = "default_export_format",
        deserialize_with = "deserialize_export_format"
    )]
    pub export_format: String,
    /// Chosen voiceover input device name; `None` = system default
    /// microphone. Trimmed (blank -> `None`) like `last_export_dir`.
    #[serde(default)]
    pub voiceover_device: Option<String>,
    /// Voiceover countdown (pre-roll) seconds, clamped `0.0..=5.0`
    /// (missing -> [`DEFAULT_VOICEOVER_COUNTDOWN_SEC`]). An explicitly
    /// non-finite value sanitizes to `0.0` — the prefs-struct
    /// semantics of `voiceover::clamp_countdown_sec`, deliberately
    /// not the web-faithful `voiceover::clamp_pre_roll` (non-finite
    /// -> 3, rounded); see [`clamp_voiceover_countdown_sec`].
    #[serde(
        default = "default_voiceover_countdown_sec",
        deserialize_with = "deserialize_voiceover_countdown_sec"
    )]
    pub voiceover_countdown_sec: f32,
    /// Whether timeline playback is muted while recording a
    /// voiceover (speaker-bleed guard). Default `true`.
    #[serde(default = "default_true")]
    pub voiceover_muted_while_recording: bool,
}

impl Default for Settings {
    /// English, dark theme, autosave on — matching the web app's
    /// settings-store defaults (`language: "en"`, `autoSave: true`).
    fn default() -> Self {
        Self {
            language: default_language(),
            theme_dark: true,
            autosave: true,
            last_export_dir: None,
            export_quality: DEFAULT_EXPORT_QUALITY,
            export_format: default_export_format(),
            voiceover_device: None,
            voiceover_countdown_sec: DEFAULT_VOICEOVER_COUNTDOWN_SEC,
            voiceover_muted_while_recording: true,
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
    /// loaded value is sanitized via [`Settings::sanitize_all`],
    /// which normalizes `language` and cleans the export/voiceover
    /// preferences).
    pub fn load_from_path(path: &Path) -> Self {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(_) => return Self::default(),
        };
        match serde_json::from_str::<Settings>(&text) {
            Ok(mut settings) => {
                settings.sanitize_all();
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

    /// Clean every field in place: normalize `language`, trim
    /// `last_export_dir` / `voiceover_device` (blank -> `None`),
    /// clamp `export_quality` to `0..=100`, validate
    /// `export_format` against [`EXPORT_FORMATS`] (else `"mp4"`),
    /// and clamp `voiceover_countdown_sec` to `0.0..=5.0` with
    /// non-finite -> `0.0` ([`clamp_voiceover_countdown_sec`]).
    /// `voiceover_muted_while_recording` is a plain `bool` and needs
    /// no sanitizing. Called by [`Settings::load_from_path`] on every
    /// successful parse; setters below apply the same rules so direct
    /// assignment is the only way to hold an unsanitized value.
    pub fn sanitize_all(&mut self) {
        let last_export_dir = trimmed_option(self.last_export_dir.as_deref());
        let voiceover_device = trimmed_option(self.voiceover_device.as_deref());
        self.language = normalize_language(&self.language).to_string();
        self.last_export_dir = last_export_dir;
        self.export_quality = clamp_export_quality(i64::from(self.export_quality));
        self.export_format = normalize_export_format(&self.export_format).to_string();
        self.voiceover_device = voiceover_device;
        self.voiceover_countdown_sec =
            clamp_voiceover_countdown_sec(self.voiceover_countdown_sec);
    }

    /// Set the last export directory: trimmed, blank/`None` -> `None`.
    pub fn set_last_export_dir(&mut self, dir: Option<&str>) {
        self.last_export_dir = trimmed_option(dir);
    }

    /// Set the preferred export quality percent, clamped `0..=100`.
    /// Takes `i64` (not the `u8` field type) so out-of-range input
    /// such as `999` or `-1` clamps instead of overflowing a `u8`.
    pub fn set_export_quality(&mut self, quality: i64) {
        self.export_quality = clamp_export_quality(quality);
    }

    /// Set the preferred export container: trimmed, case-insensitive,
    /// validated against [`EXPORT_FORMATS`] (else `"mp4"`).
    pub fn set_export_format(&mut self, format: &str) {
        self.export_format = normalize_export_format(format).to_string();
    }

    /// Set the voiceover input device: trimmed, blank/`None` -> `None`
    /// (system default microphone).
    pub fn set_voiceover_device(&mut self, device: Option<&str>) {
        self.voiceover_device = trimmed_option(device);
    }

    /// Set the voiceover countdown seconds, clamped `0.0..=5.0`;
    /// non-finite -> `0.0` (see [`clamp_voiceover_countdown_sec`]).
    pub fn set_voiceover_countdown_sec(&mut self, countdown_sec: f32) {
        self.voiceover_countdown_sec = clamp_voiceover_countdown_sec(countdown_sec);
    }

    /// Set whether playback is muted while recording a voiceover.
    pub fn set_voiceover_muted_while_recording(&mut self, muted: bool) {
        self.voiceover_muted_while_recording = muted;
    }
}

/// Trim an optional string preference: `None` or blank/whitespace-only
/// -> `None`, otherwise the trimmed value.
fn trimmed_option(value: Option<&str>) -> Option<String> {
    value.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

/// Clamp an export quality percent to `0..=` [`MAX_EXPORT_QUALITY`].
/// Takes `i64` so out-of-range values (`999`, `-1`) clamp instead of
/// overflowing the persisted `u8`.
pub fn clamp_export_quality(quality: i64) -> u8 {
    quality.clamp(0, i64::from(MAX_EXPORT_QUALITY)) as u8
}

/// Normalize an export container name: trimmed, case-insensitive,
/// one of [`EXPORT_FORMATS`]; anything else (including blank) ->
/// [`DEFAULT_EXPORT_FORMAT`] (`"mp4"`).
pub fn normalize_export_format(format: &str) -> &'static str {
    let normalized = format.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "mp4" => "mp4",
        "mov" => "mov",
        "mkv" => "mkv",
        "webm" => "webm",
        _ => DEFAULT_EXPORT_FORMAT,
    }
}

/// Clamp a voiceover countdown to `0.0..=`
/// [`MAX_VOICEOVER_COUNTDOWN_SEC`]; non-finite -> `0.0`.
///
/// Divergence note (documented in `voiceover.rs`): this mirrors the
/// native prefs struct (`voiceover::clamp_countdown_sec` /
/// `VoiceoverPrefs::sanitized`: NaN -> 0, unrounded), *not* the
/// web-faithful `voiceover::clamp_pre_roll` (non-finite -> 3.0,
/// rounded to whole seconds, used for record-plan timing). The
/// `3.0` default applies only when the field is missing from JSON —
/// see [`DEFAULT_VOICEOVER_COUNTDOWN_SEC`].
pub fn clamp_voiceover_countdown_sec(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, MAX_VOICEOVER_COUNTDOWN_SEC)
    } else {
        0.0
    }
}

/// Serde `deserialize_with` for `export_quality`: parse as `i64` and
/// clamp, so JSON `999` -> `100` (a plain `u8` field would fail the
/// whole file as corrupt on overflow). Missing field is handled by
/// the `default` attribute, not here.
fn deserialize_export_quality<'de, D>(deserializer: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = i64::deserialize(deserializer)?;
    Ok(clamp_export_quality(raw))
}

/// Serde `deserialize_with` for `export_format`: validate on parse
/// (see [`normalize_export_format`]); [`Settings::sanitize_all`]
/// re-applies the same rule after direct assignment.
fn deserialize_export_format<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    Ok(normalize_export_format(&raw).to_string())
}

/// Serde `deserialize_with` for `voiceover_countdown_sec`: clamp on
/// parse (see [`clamp_voiceover_countdown_sec`]).
fn deserialize_voiceover_countdown_sec<'de, D>(deserializer: D) -> Result<f32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = f32::deserialize(deserializer)?;
    Ok(clamp_voiceover_countdown_sec(raw))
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
        // Export/voiceover defaults (new fields).
        assert_eq!(settings.last_export_dir, None);
        assert_eq!(settings.export_quality, DEFAULT_EXPORT_QUALITY);
        assert_eq!(settings.export_quality, 80);
        assert_eq!(settings.export_format, DEFAULT_EXPORT_FORMAT);
        assert_eq!(settings.export_format, "mp4");
        assert_eq!(settings.voiceover_device, None);
        assert_eq!(
            settings.voiceover_countdown_sec,
            DEFAULT_VOICEOVER_COUNTDOWN_SEC
        );
        assert_eq!(settings.voiceover_countdown_sec, 3.0);
        assert!(settings.voiceover_muted_while_recording);
    }

    #[test]
    fn save_load_roundtrip_in_temp_dir() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("nested").join(SETTINGS_FILE_NAME);
        let expected = Settings {
            language: "fr".to_string(),
            theme_dark: false,
            autosave: false,
            last_export_dir: Some("/tmp/exports".to_string()),
            export_quality: 95,
            export_format: "mkv".to_string(),
            voiceover_device: Some("USB Mic".to_string()),
            voiceover_countdown_sec: 1.5,
            voiceover_muted_while_recording: false,
        };

        expected
            .save_to_path(&path)
            .expect("save creates parent dirs and writes JSON");

        let text = std::fs::read_to_string(&path).expect("settings file written");
        assert!(text.contains("\"language\": \"fr\""), "json: {text}");
        assert!(text.contains("\"theme_dark\": false"), "json: {text}");
        assert!(text.contains("\"autosave\": false"), "json: {text}");
        assert!(text.contains("\"last_export_dir\": \"/tmp/exports\""), "json: {text}");
        assert!(text.contains("\"export_quality\": 95"), "json: {text}");
        assert!(text.contains("\"export_format\": \"mkv\""), "json: {text}");
        assert!(text.contains("\"voiceover_device\": \"USB Mic\""), "json: {text}");
        assert!(text.contains("\"voiceover_countdown_sec\": 1.5"), "json: {text}");
        assert!(
            text.contains("\"voiceover_muted_while_recording\": false"),
            "json: {text}"
        );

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
                ..Settings::default()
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

    #[test]
    fn default_struct_serializes_and_parses_back() {
        let text =
            serde_json::to_string_pretty(&Settings::default()).expect("default serializes");
        assert!(text.contains("\"export_quality\": 80"), "json: {text}");
        assert!(text.contains("\"export_format\": \"mp4\""), "json: {text}");
        assert!(text.contains("\"last_export_dir\": null"), "json: {text}");
        assert!(text.contains("\"voiceover_device\": null"), "json: {text}");
        assert!(
            text.contains("\"voiceover_countdown_sec\": 3.0"),
            "json: {text}"
        );
        assert!(
            text.contains("\"voiceover_muted_while_recording\": true"),
            "json: {text}"
        );
        let parsed: Settings =
            serde_json::from_str(&text).expect("default JSON parses back");
        assert_eq!(parsed, Settings::default());
    }

    #[test]
    fn legacy_json_without_new_fields_loads_to_defaults() {
        let dir = temp_dir("legacy");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        // Pre-existing shape: only language/theme_dark/autosave.
        std::fs::write(
            &path,
            r#"{"language": "fr", "theme_dark": false, "autosave": false}"#,
        )
        .expect("write legacy file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.language, "fr");
        assert!(!loaded.theme_dark);
        assert!(!loaded.autosave);
        assert_eq!(loaded.last_export_dir, None);
        assert_eq!(loaded.export_quality, DEFAULT_EXPORT_QUALITY);
        assert_eq!(loaded.export_format, DEFAULT_EXPORT_FORMAT);
        assert_eq!(loaded.voiceover_device, None);
        assert_eq!(
            loaded.voiceover_countdown_sec,
            DEFAULT_VOICEOVER_COUNTDOWN_SEC
        );
        assert!(loaded.voiceover_muted_while_recording);

        // Empty object is the extreme legacy case: all defaults.
        std::fs::write(&path, "{}").expect("write empty file");
        assert_eq!(Settings::load_from_path(&path), Settings::default());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_quality_clamps_in_setter_sanitize_and_loaded_json() {
        let mut settings = Settings::default();
        settings.set_export_quality(999);
        assert_eq!(settings.export_quality, 100);
        settings.set_export_quality(-1);
        assert_eq!(settings.export_quality, 0);
        settings.set_export_quality(80);
        assert_eq!(settings.export_quality, 80);
        // Direct assignment bypasses the setter; sanitize_all fixes it.
        settings.export_quality = 200;
        settings.sanitize_all();
        assert_eq!(settings.export_quality, 100);

        let dir = temp_dir("quality");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        // 999 must clamp on load, not fail the whole file as corrupt
        // (deserialize_with parses i64 before clamping to u8).
        std::fs::write(&path, r#"{"export_quality": 999}"#).expect("write 999 file");
        assert_eq!(Settings::load_from_path(&path).export_quality, 100);
        std::fs::write(&path, r#"{"export_quality": -5}"#).expect("write -5 file");
        assert_eq!(Settings::load_from_path(&path).export_quality, 0);
        std::fs::write(&path, r#"{"export_quality": 42}"#).expect("write 42 file");
        assert_eq!(Settings::load_from_path(&path).export_quality, 42);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_format_validates_in_setter_sanitize_and_loaded_json() {
        assert_eq!(EXPORT_FORMATS, &["mp4", "mov", "mkv", "webm"]);
        assert_eq!(normalize_export_format(" MKV "), "mkv");

        let mut settings = Settings::default();
        settings.set_export_format(" MOV ");
        assert_eq!(settings.export_format, "mov");
        settings.set_export_format("WebM");
        assert_eq!(settings.export_format, "webm");
        settings.set_export_format("mkv");
        assert_eq!(settings.export_format, "mkv");
        settings.set_export_format("avi");
        assert_eq!(settings.export_format, "mp4");
        settings.set_export_format("");
        assert_eq!(settings.export_format, "mp4");
        settings.set_export_format("  ");
        assert_eq!(settings.export_format, "mp4");
        settings.export_format = "AVI".to_string();
        settings.sanitize_all();
        assert_eq!(settings.export_format, "mp4");

        let dir = temp_dir("format");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::write(&path, r#"{"export_format": "AVI"}"#).expect("write avi file");
        assert_eq!(Settings::load_from_path(&path).export_format, "mp4");
        std::fs::write(&path, r#"{"export_format": " MOV "}"#).expect("write mov file");
        assert_eq!(Settings::load_from_path(&path).export_format, "mov");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn voiceover_countdown_clamps_and_non_finite_becomes_zero() {
        // Prefs-struct semantics: non-finite -> 0.0 (mirrors
        // voiceover::clamp_countdown_sec), NOT clamp_pre_roll's
        // web-faithful non-finite -> 3.0. The 3.0 default applies
        // only to a *missing* field (asserted in the legacy test).
        assert_eq!(clamp_voiceover_countdown_sec(f32::NAN), 0.0);

        let mut settings = Settings::default();
        settings.set_voiceover_countdown_sec(999.0);
        assert_eq!(settings.voiceover_countdown_sec, 5.0);
        settings.set_voiceover_countdown_sec(-1.0);
        assert_eq!(settings.voiceover_countdown_sec, 0.0);
        settings.set_voiceover_countdown_sec(2.5);
        assert_eq!(settings.voiceover_countdown_sec, 2.5);
        settings.set_voiceover_countdown_sec(f32::NAN);
        assert_eq!(settings.voiceover_countdown_sec, 0.0);
        settings.set_voiceover_countdown_sec(f32::INFINITY);
        assert_eq!(settings.voiceover_countdown_sec, 0.0);
        settings.set_voiceover_countdown_sec(f32::NEG_INFINITY);
        assert_eq!(settings.voiceover_countdown_sec, 0.0);
        // Direct assignment + sanitize_all takes the same path.
        settings.voiceover_countdown_sec = f32::NAN;
        settings.sanitize_all();
        assert_eq!(settings.voiceover_countdown_sec, 0.0);

        let dir = temp_dir("countdown");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::write(&path, r#"{"voiceover_countdown_sec": 999.0}"#)
            .expect("write 999 file");
        assert_eq!(Settings::load_from_path(&path).voiceover_countdown_sec, 5.0);
        std::fs::write(&path, r#"{"voiceover_countdown_sec": -2.0}"#)
            .expect("write -2 file");
        assert_eq!(Settings::load_from_path(&path).voiceover_countdown_sec, 0.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blank_optional_strings_become_none() {
        let mut settings = Settings::default();
        settings.set_last_export_dir(Some("  /tmp/out  "));
        assert_eq!(settings.last_export_dir.as_deref(), Some("/tmp/out"));
        settings.set_last_export_dir(Some("   "));
        assert_eq!(settings.last_export_dir, None);
        settings.set_last_export_dir(None);
        assert_eq!(settings.last_export_dir, None);

        settings.set_voiceover_device(Some(" USB Mic "));
        assert_eq!(settings.voiceover_device.as_deref(), Some("USB Mic"));
        settings.set_voiceover_device(Some(""));
        assert_eq!(settings.voiceover_device, None);
        settings.set_voiceover_device(None);
        assert_eq!(settings.voiceover_device, None);

        // Direct assignment + sanitize_all, then the loaded-JSON path.
        settings.last_export_dir = Some("  ".to_string());
        settings.voiceover_device = Some(" ".to_string());
        settings.sanitize_all();
        assert_eq!(settings.last_export_dir, None);
        assert_eq!(settings.voiceover_device, None);

        let dir = temp_dir("blank");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::write(
            &path,
            r#"{"last_export_dir": "  /tmp/x  ", "voiceover_device": "   "}"#,
        )
        .expect("write blank-padded file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.last_export_dir.as_deref(), Some("/tmp/x"));
        assert_eq!(loaded.voiceover_device, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn voiceover_muted_while_recording_setter() {
        let mut settings = Settings::default();
        assert!(settings.voiceover_muted_while_recording);
        settings.set_voiceover_muted_while_recording(false);
        assert!(!settings.voiceover_muted_while_recording);
        settings.set_voiceover_muted_while_recording(true);
        assert!(settings.voiceover_muted_while_recording);
    }
}
