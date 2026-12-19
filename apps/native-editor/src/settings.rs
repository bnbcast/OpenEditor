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
//! This module never names the `I18n` type: callers pass a translator
//! closure instead (below). The one exception is the first-run default
//! language: the private `default_language()` delegates to
//! `crate::i18n::default_language()` (T1011 detection: env >
//! system locale > `"en"`, cached), reached only when no explicit
//! language is saved:
//!
//! ```ignore
//! // With T504's I18n available:
//! render_settings_window(ctx, &mut settings, &mut open, |k| i18n.t(k, &[]));
//! // Without it, raw English source keys are shown unchanged:
//! render_settings_raw(ctx, &mut settings, &mut open);
//! ```
//!
//! The keys used are English source strings: `"Settings"`,
//! `"Language"`, `"System"` (the T1707 follow-system language
//! combo entry), `"Theme"`, `"Auto"` (T1707) and `"Dark"`, and
//! `"Automatically save projects"` (in
//! `packages/i18n/src/en.json`), plus the T1202 section keys
//! (`"Export"`, `"Export quality"`, `"Export format"`, ...) and the
//! T1389 Whisper keys (`"Whisper"`, `"Whisper model"`,
//! `"Whisper language"`, plus the T1439 `"Whisper CLI"`; the edit
//! hints stay raw literals, like other panels), plus the T1655
//! render-cache keys (`"Render cache"`, `"Enable render cache"`,
//! `"Render cache directory"`, `"Render cache max size"`, plus the
//! T2448 `"Browse…"` key), plus the
//! T1755 keys (`"Autosave interval (s)"`, `"Audio output device"`,
//! `"Default audio channels"`, `"System default"`, `"Use file"`),
//! plus the T3007 loudness keys (`"Loudness"`, `"Loudness target"`,
//! `"Custom loudness target"`; `"System default"` is reused from
//! T1755), plus the T3073 split-edit keys (`"Editing"`,
//! `"Split edit frames"`), plus the T1843 MCP keys (`"MCP"`,
//! `"MCP allowed roots"`), the
//! T2322 `"Require confirmation for mutating MCP tools"` key, and
//! the T2323 font keys (`"Fonts"`, `"Install font…"`,
//! `"User fonts folder"`).
//! Keys not yet in
//! `en.json` fall back to the source string itself
//! (`I18n::t` lookup ends at the key), so the window renders the
//! English labels until the integrator adds the new entries.
//!
//! # Loading policy
//!
//! [`Settings::load`] / [`Settings::load_from_path`] are infallible by
//! design: a missing file, an unreadable file, or corrupt JSON all
//! yield [`Settings::default`] instead of an error, so startup never
//! fails because of a broken settings file. When an existing
//! non-empty (not empty/whitespace-only) file fails to parse, it is
//! first copied best-effort to `<full file name>.corrupt.bak` (see
//! [`corrupt_backup_path`]) so the broken content survives for
//! inspection/recovery; missing or empty/whitespace-only files are
//! not backed up. [`Settings::load_from_path_report`] exposes
//! whether that recovery happened. Individual missing fields
//! in otherwise-valid JSON take their per-field defaults, and the
//! loaded value is run through [`Settings::sanitize_all`] (the
//! `language` is normalized to a supported locale code — unknown codes
//! fall back to `"en"`, except the T1707 `"system"` sentinel
//! ([`SYSTEM_LANGUAGE`]), which is preserved as-is for
//! [`effective_language`] to resolve against a detected locale — and
//! the export/voiceover/window preferences
//! are trimmed, clamped, and validated; see that method).

use std::path::{Path, PathBuf};

use eframe::egui;
use serde::{Deserialize, Serialize};

/// Environment variable naming the config directory directly (no
/// `OpenEditor` suffix is appended when it is set).
pub const CONFIG_DIR_ENV: &str = "OPENREEL_CONFIG_DIR";

/// Settings file name inside the config directory.
pub const SETTINGS_FILE_NAME: &str = "settings.json";

/// Suffix appended to the full settings file name for the corrupt-file
/// backup (see [`corrupt_backup_path`]): `settings.json` is backed up
/// to `settings.json.corrupt.bak`.
pub const CORRUPT_BACKUP_SUFFIX: &str = ".corrupt.bak";

/// Per-app directory appended to `%APPDATA%` / `$XDG_CONFIG_HOME`.
pub const APP_DIR_NAME: &str = "OpenEditor";

/// Locale code used when a *supplied* code is empty/unknown: the
/// normalization fallback in [`normalize_language`] (applied by
/// [`Settings::sanitize_all`]). This is NOT the first-run default: a
/// missing `language` field / [`Settings::default`] delegates to
/// `crate::i18n::default_language()` (detected, ending in `"en"`) via
/// the private `default_language()`.
pub const DEFAULT_LANGUAGE: &str = "en";

/// Stored `language` sentinel meaning "follow the system/detected
/// locale" (T1707, migration 3.11.2 general prefs): not a shipped
/// locale — absent from [`LANGUAGES`] and `i18n::LOCALES`, and never
/// handed to the `I18n` type as a locale. [`normalize_language`]
/// preserves it (case-insensitively, canonicalized to lowercase) so
/// [`Settings::sanitize_all`] keeps it instead of falling back to
/// [`DEFAULT_LANGUAGE`]; [`effective_language`] resolves it (and an
/// empty stored value) against a caller-supplied detected locale.
pub const SYSTEM_LANGUAGE: &str = "system";

/// One `(locale code, autonym)` pair in [`LANGUAGES`].
pub type LanguageEntry<'a> = (&'a str, &'a str);

/// `(locale code, autonym)` pairs offered in the language combo, in
/// display order. Mirrors `i18n::LANGUAGE_NAMES` (T504) and
/// `packages/i18n/src/*.json`; duplicated here for the combo list
/// (the only i18n dependency in this module is the detected
/// first-run default in `default_language()`).
pub const LANGUAGES: &[LanguageEntry<'static>] = &[
    ("en", "English"),
    ("zh-CN", "简体中文"),
    ("cs", "Čeština"),
    ("fr", "Français"),
    ("tr", "Türkçe"),
    ("vi", "Tiếng Việt"),
];

/// Minimum persisted autosave interval, seconds (1 minute).
/// Web evidence (AUDIT-SETTINGS-311): the web store's
/// `autoSaveInterval` is in *minutes* — default `5`
/// (`apps/web/src/stores/settings-store.ts:136`), clamped
/// `Math.max(1, Math.min(30, minutes))` in its setter
/// (`settings-store.ts:165`), offered as `1/2/5/10/15/30` minutes
/// (`apps/web/src/components/editor/settings/GeneralPanel.tsx:89`).
/// In seconds that is `60..=1800`; the native scheduler's own
/// `autosave::DEFAULT_INTERVAL_SEC` (`300`) corroborates the
/// default below.
pub const MIN_AUTOSAVE_INTERVAL_SEC: u64 = 60;

/// Default persisted autosave interval, seconds (5 minutes, the
/// web `autoSaveInterval: 5` default in minutes — see
/// [`MIN_AUTOSAVE_INTERVAL_SEC`]), used when the field is missing
/// from older settings JSON.
pub const DEFAULT_AUTOSAVE_INTERVAL_SEC: u64 = 300;

/// Maximum persisted autosave interval, seconds (30 minutes; the
/// web setter's upper minute bound — see
/// [`MIN_AUTOSAVE_INTERVAL_SEC`]).
pub const MAX_AUTOSAVE_INTERVAL_SEC: u64 = 1800;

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
/// current `export.rs` engine supports MP4/MKV; a stored
/// `mov`/`webm` preference is kept here but is not supported by
/// the native engine yet.)
pub const DEFAULT_EXPORT_FORMAT: &str = "mp4";

/// Export container names accepted for the persisted
/// [`Settings::export_format`] preference, in display order.
pub const EXPORT_FORMATS: &[&str] = &["mp4", "mov", "mkv", "webm"];

/// Export containers the settings window offers for
/// [`Settings::export_format`], in display order.
///
/// Deliberately narrower than [`EXPORT_FORMATS`]: the export engine
/// (`export.rs::ExportFormat`) supports only `Mp4`/`Mkv`, so the
/// window offers only `"mp4"`/`"mkv"`. A stored `"mov"`/`"webm"`
/// preference (valid per [`EXPORT_FORMATS`] /
/// [`normalize_export_format`]) is still displayed as the current
/// selection by the combo, but it is not an offered option until
/// the engine supports it; picking either option replaces it. Do
/// not widen this list without engine support.
pub fn export_format_options() -> [&'static str; 2] {
    ["mp4", "mkv"]
}

/// Whether a stored `export_format` value is supported by the
/// native export engine (i.e. offered by [`export_format_options`]).
///
/// `mp4`/`mkv` are supported; a stored `mov`/`webm` (valid per
/// [`EXPORT_FORMATS`] / [`normalize_export_format`]) or any other
/// value is not — see [`export_format_options`].
pub fn stored_format_supported(format: &str) -> bool {
    export_format_options().contains(&format)
}

/// Audio channel import presets accepted for the persisted
/// [`Settings::default_audio_channels`] preference, in display
/// order. Mirrors the web `ChannelPreset` / `CHANNEL_PRESETS`
/// (`packages/core/src/audio/channel-map.ts:15,21`:
/// `"file" | "mono" | "stereo"`, labelled `"Use file"` / `"Mono"` /
/// `"Stereo"` at `:28`), as offered by the web General panel's "Default
/// audio channels" select (`GeneralPanel.tsx:83`) over
/// the store's `defaultAudioChannels: ChannelPreset`
/// (`settings-store.ts:70`, default `"file"` at `:140`). Note
/// there is no `"5.1"` *preset*: `5.1` is a clip channel format
/// (`ClipChannelFormat`), not an import preset, so a stored
/// `"5.1"` here is unknown and sanitizes to `None` (see
/// [`normalize_default_audio_channels`]). The native stored
/// default is `None` (presented as "System default" in the
/// window), which is the semantic counterpart of the web
/// `"file"` default (follow each file's own channels); an
/// explicit `"file"` choice is still stored verbatim.
pub const AUDIO_CHANNEL_PRESETS: &[&str] = &["file", "mono", "stereo"];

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

/// Minimum persisted loudness target, in LUFS (T2928). Mirrors
/// `inspector::MIN_TARGET_LUFS` (`-40.0`, the web
/// `MIN_LOUDNESS_TARGET_LUFS`); duplicated here so this module
/// stays independent of the inspector module (as with
/// [`MAX_VOICEOVER_COUNTDOWN_SEC`] / [`MIN_RENDER_CACHE_MAX_BYTES`]),
/// with a test pinning the equality so the copy cannot drift. This
/// is the lower bound `inspector::clamp_target_lufs` enforces.
pub const MIN_LOUDNESS_TARGET_LUFS: f64 = -40.0;

/// Maximum persisted loudness target, in LUFS (T2928). Mirrors
/// `inspector::MAX_TARGET_LUFS` (`-5.0`, the web
/// `MAX_LOUDNESS_TARGET_LUFS`; see [`MIN_LOUDNESS_TARGET_LUFS`]).
pub const MAX_LOUDNESS_TARGET_LUFS: f64 = -5.0;

/// Default loudness target, in LUFS (T2928): the inspector's
/// initial target (`-14`, streaming). Mirrors
/// `inspector::DEFAULT_TARGET_LUFS` (see
/// [`MIN_LOUDNESS_TARGET_LUFS`]). This is the *downstream* default
/// for an unset [`Settings::loudness_target_lufs`] (`None`) — see
/// [`effective_loudness_target_lufs`] — not a stored value: the
/// field itself defaults to `None`.
pub const DEFAULT_LOUDNESS_TARGET_LUFS: f64 = -14.0;

/// Minimum persisted split-edit (J/L-cut) length in frames (T3073,
/// persisting the T3031 D4 session-only value). Mirrors
/// `timeline_ops::MIN_SPLIT_EDIT_FRAMES` (`1`, the web store clamp
/// `1..=300`); duplicated here so this module stays independent of
/// the timeline-ops module (as with [`MIN_LOUDNESS_TARGET_LUFS`]),
/// with a test pinning the equality so the copy cannot drift.
pub const MIN_SPLIT_EDIT_FRAMES: u16 = 1;

/// Maximum persisted split-edit (J/L-cut) length in frames (T3073).
/// Mirrors `timeline_ops::MAX_SPLIT_EDIT_FRAMES` (`300`; see
/// [`MIN_SPLIT_EDIT_FRAMES`]).
pub const MAX_SPLIT_EDIT_FRAMES: u16 = 300;

/// Default split-edit (J/L-cut) length in frames (T3073): mirrors
/// `timeline_ops::DEFAULT_SPLIT_EDIT_FRAMES` (`12`, the web
/// `DEFAULT_SPLIT_EDIT_FRAMES`; see [`MIN_SPLIT_EDIT_FRAMES`]). This
/// is the *downstream* default for an unset
/// [`Settings::split_edit_frames`] (`None`) — see
/// [`split_edit_frames_effective`] — not a stored value: the field
/// itself defaults to `None`.
pub const DEFAULT_SPLIT_EDIT_FRAMES: u16 = 12;

/// Maximum length (in `char`s) of a sanitized collaboration display
/// name ([`sanitize_collab_display_name`], T3118/B3-2a). Mirrors the
/// room server's name cap (`room-core.ts`: names are capped at 40
/// chars) so the persisted setting never carries a value the server
/// would truncate differently.
pub const MAX_COLLAB_DISPLAY_NAME_CHARS: usize = 40;

/// One loudness-target preset offered by the settings window's
/// loudness combo (T3007): mirrors
/// `inspector::LoudnessTargetPreset` /
/// `inspector::LOUDNESS_TARGET_PRESETS` (T2582: the web clip
/// inspector's `-14` streaming / `-16` podcast / `-23` broadcast
/// presets); duplicated here so this module stays independent of
/// the inspector module (as with [`MIN_LOUDNESS_TARGET_LUFS`] /
/// [`MAX_LOUDNESS_TARGET_LUFS`] / [`DEFAULT_LOUDNESS_TARGET_LUFS`]
/// above), with a test pinning the equality so the copy cannot
/// drift.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoudnessTargetPresetOption {
    /// Stable preset id (`"streaming"` / `"podcast"` / `"broadcast"`).
    pub id: &'static str,
    /// Combo-box label, e.g. `"-14 LUFS · streaming"`.
    pub label: &'static str,
    /// Integrated-loudness target in LUFS.
    pub target_lufs: f64,
}

/// Loudness target presets offered by the settings window's
/// loudness combo (T3007), in web order: `-14` streaming, `-16`
/// podcast, `-23` broadcast (see [`LoudnessTargetPresetOption`]).
/// Picking one stores `Some(target_lufs)` via
/// [`Settings::set_loudness_target_lufs`] — including `-14`, which
/// is an explicit pin distinct from the untouched `None` (see
/// [`loudness_target_combo_label`]).
pub const LOUDNESS_TARGET_PRESET_OPTIONS: &[LoudnessTargetPresetOption] = &[
    LoudnessTargetPresetOption {
        id: "streaming",
        label: "-14 LUFS · streaming",
        target_lufs: -14.0,
    },
    LoudnessTargetPresetOption {
        id: "podcast",
        label: "-16 LUFS · podcast",
        target_lufs: -16.0,
    },
    LoudnessTargetPresetOption {
        id: "broadcast",
        label: "-23 LUFS · broadcast",
        target_lufs: -23.0,
    },
];

/// Default persisted window width, pixels. Matches the `1440.0`
/// fallback inner size in the `app.rs` desktop viewport builders
/// (`LaunchAttempt::options`, `run_native_with_app`): both derive
/// their inner size from the persisted settings via
/// [`initial_window_size`] (T2343's `window_size_from_settings`
/// wrapper in `app.rs`), which falls back to this default per
/// dimension when no usable stored size exists. Kept `f32` to match
/// the persisted `window_width` field type.
pub const DEFAULT_WINDOW_WIDTH: f32 = 1440.0;

/// Default persisted window height, pixels. Matches the `900.0`
/// fallback inner size in the `app.rs` desktop viewport builders
/// (see [`DEFAULT_WINDOW_WIDTH`]).
pub const DEFAULT_WINDOW_HEIGHT: f32 = 900.0;

/// Minimum persisted window width, pixels. Below this the editor's
/// side panels + timeline are unusable, so a restored `0`/tiny
/// width (corrupt or hand-edited JSON) comes back at this floor
/// instead of an unusable sliver.
pub const MIN_WINDOW_WIDTH: f32 = 640.0;

/// Maximum persisted window width, pixels: 8K UHD (`7680x4320`),
/// the widest real display width. Anything larger (corrupt /
/// hand-edited JSON) clamps down to this rather than restoring an
/// off-screen window.
pub const MAX_WINDOW_WIDTH: f32 = 7680.0;

/// Minimum persisted window height, pixels (see
/// [`MIN_WINDOW_WIDTH`]).
pub const MIN_WINDOW_HEIGHT: f32 = 480.0;

/// Maximum persisted window height, pixels: 8K UHD (`7680x4320`),
/// the tallest real display height (see [`MAX_WINDOW_WIDTH`]).
pub const MAX_WINDOW_HEIGHT: f32 = 4320.0;

/// Maximum number of pinned recent projects persisted in
/// [`Settings::pinned_recent_projects`]. Mirrors
/// `welcome::MAX_PINNED_RECENT_PROJECTS` (duplicated here so this
/// module stays independent of the welcome module, as with
/// [`MAX_VOICEOVER_COUNTDOWN_SEC`]); the sanitizer keeps the first
/// this-many entries after trimming/de-duplication.
pub const MAX_PINNED_RECENT_PROJECTS: usize = 20;

/// Minimum persisted render-cache size limit, bytes (512 MiB).
/// Mirrors `render_cache_panel::MIN_LIMIT_BYTES` (alias
/// `MIN_CAP_BYTES`); duplicated here so this module stays
/// independent of the panel module (as with
/// [`MAX_VOICEOVER_COUNTDOWN_SEC`]), with a test pinning the
/// equality so the copy cannot drift. The lower bound is what
/// the panel's `clamp_limit_bytes` / `set_limit_bytes` enforce,
/// so a stored/programmatic `0` clamps *up* to this minimum —
/// `0` does **not** mean "unlimited" here or in the panel: the
/// eviction planner (`render_cache_panel::plan_eviction`) uses
/// its limit verbatim, so persisting `0` as unlimited and
/// handing it to the planner would evict everything instead of
/// nothing. Disabling the cache is
/// [`Settings::render_cache_enabled`] `false`, not a `0` limit.
pub const MIN_RENDER_CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024;

/// Default persisted render-cache size limit, bytes (20 GiB),
/// used when the field is missing from older settings JSON.
/// Mirrors `render_cache_panel::DEFAULT_LIMIT_BYTES` (alias
/// `DEFAULT_CAP_BYTES`; see [`MIN_RENDER_CACHE_MAX_BYTES`]).
pub const DEFAULT_RENDER_CACHE_MAX_BYTES: u64 = 20 * 1024 * 1024 * 1024;

/// Maximum persisted render-cache size limit, bytes (2 TiB).
/// Mirrors `render_cache_panel::MAX_LIMIT_BYTES` (alias
/// `MAX_CAP_BYTES`; see [`MIN_RENDER_CACHE_MAX_BYTES`]). This
/// deliberately follows the panel/shared-desktop cap rather
/// than a 1 TB settings-local bound, so a value persisted here
/// and handed to the panel state needs no further clamping.
pub const MAX_RENDER_CACHE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024 * 1024;

/// Bytes in one decimal gigabyte (`10^9`), the display unit of
/// the settings window's render-cache max-size DragValue (see
/// [`render_cache_max_gb`] / [`set_render_cache_max_gb`]). This
/// is only the window's display conversion: the stored
/// [`Settings::render_cache_max_bytes`] is authoritative, and
/// the panel itself works in gibibytes
/// (`render_cache_panel::GIB_BYTES` = `1024^3`); the integrator
/// wiring settings to the panel passes the stored bytes, not
/// this display value.
pub const RENDER_CACHE_BYTES_PER_GB: f64 = 1_000_000_000.0;

/// First-run default language, reached only via absence points (the
/// serde missing-field default on `Settings::language` and
/// `Settings::default()`): delegates to `crate::i18n::default_language()`
/// — OS detection (env > system locale > `"en"`), cached process-wide.
/// An explicit persisted `language` (including a deliberate `"en"` on
/// a non-English host) never reaches this fn and is never re-detected;
/// [`normalize_language`] only maps unknown supplied codes to
/// [`DEFAULT_LANGUAGE`].
fn default_language() -> String {
    crate::i18n::default_language()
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

fn default_window_width() -> f32 {
    DEFAULT_WINDOW_WIDTH
}

fn default_window_height() -> f32 {
    DEFAULT_WINDOW_HEIGHT
}

fn default_render_cache_max_bytes() -> u64 {
    DEFAULT_RENDER_CACHE_MAX_BYTES
}

fn default_autosave_interval_sec() -> u64 {
    DEFAULT_AUTOSAVE_INTERVAL_SEC
}

/// User preferences persisted between sessions.
///
/// Every field carries a serde default, so settings JSON written
/// before a field existed still loads unchanged (missing fields take
/// the defaults below). `Eq` is deliberately not derived: the
/// voiceover countdown is an `f32`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// Active locale code, one of [`LANGUAGES`] (e.g. `"en"`,
    /// `"zh-CN"`), or the [`SYSTEM_LANGUAGE`] sentinel (`"system"`:
    /// follow the detected locale — resolve via
    /// [`effective_language`], never use as a locale directly).
    /// Normalized by [`Settings::sanitize_all`] via
    /// [`normalize_language`].
    #[serde(default = "default_language")]
    pub language: String,
    /// `true` = dark theme (`egui::Visuals::dark()`), `false` = light.
    /// Ignored while [`Settings::theme_auto`] is `true` — see
    /// [`effective_dark`].
    #[serde(default = "default_true")]
    pub theme_dark: bool,
    /// Whether the theme follows the OS/system dark preference
    /// (T1707, migration 3.11.2 general prefs). Default `false` =
    /// current behavior (the manual [`Settings::theme_dark`]
    /// applies); when `true`, the effective theme is the caller's
    /// system value via [`effective_dark`] and the window's Dark
    /// checkbox is disabled. Missing from older settings JSON ->
    /// `false` (`#[serde(default)]` on `bool`).
    #[serde(default)]
    pub theme_auto: bool,
    /// Whether projects are saved automatically at regular intervals.
    #[serde(default = "default_true")]
    pub autosave: bool,
    /// Autosave interval, seconds, clamped
    /// [`MIN_AUTOSAVE_INTERVAL_SEC`]..=[`MAX_AUTOSAVE_INTERVAL_SEC`]
    /// (missing -> [`DEFAULT_AUTOSAVE_INTERVAL_SEC`], 300 = the web
    /// 5-minute `autoSaveInterval` default; see
    /// [`MIN_AUTOSAVE_INTERVAL_SEC`] for the web clamp evidence in
    /// minutes). Parsed via `f64` on load so an out-of-range JSON
    /// number (e.g. `-5`, `1e30`) clamps instead of failing the
    /// whole file as corrupt; see
    /// [`Settings::set_autosave_interval_sec`]. Persisted
    /// preference: the autosave scheduler is fed via
    /// [`autosave_interval_duration`].
    #[serde(
        default = "default_autosave_interval_sec",
        deserialize_with = "deserialize_autosave_interval_sec"
    )]
    pub autosave_interval_sec: u64,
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
    /// Chosen audio output (playback) device name; `None` = system
    /// default output device. Trimmed by
    /// [`Settings::sanitize_all`] /
    /// [`Settings::set_audio_output_device`] (blank -> `None`),
    /// alongside `voiceover_device`. Persisted preference only:
    /// the settings window displays it (with the enumerated
    /// system-default summary) but does not edit it here — the
    /// integrator copies it to the preview/audio device state
    /// (see the voiceover group in the settings window).
    #[serde(default)]
    pub audio_output_device: Option<String>,
    /// Default channel preset for newly imported audio files, one
    /// of [`AUDIO_CHANNEL_PRESETS`] (`"file"` / `"mono"` /
    /// `"stereo"`, mirroring the web `ChannelPreset` — see
    /// [`AUDIO_CHANNEL_PRESETS`]); `None` = system default (the
    /// semantic counterpart of the web `"file"` default). Any
    /// other value sanitizes to `None` (see
    /// [`normalize_default_audio_channels`]). Trimmed /
    /// case-insensitively validated by [`Settings::sanitize_all`]
    /// / [`Settings::set_default_audio_channels`].
    #[serde(default)]
    pub default_audio_channels: Option<String>,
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
    /// Persisted window width, pixels, clamped
    /// `640..=7680` ([`MIN_WINDOW_WIDTH`]..=[`MAX_WINDOW_WIDTH`],
    /// missing -> [`DEFAULT_WINDOW_WIDTH`]); non-finite -> default.
    /// Parsed via `f64` on load so an out-of-range JSON number
    /// clamps instead of failing/overflowing; see
    /// [`Settings::set_window_size`].
    #[serde(
        default = "default_window_width",
        deserialize_with = "deserialize_window_width"
    )]
    pub window_width: f32,
    /// Persisted window height, pixels, clamped
    /// `480..=4320` ([`MIN_WINDOW_HEIGHT`]..=[`MAX_WINDOW_HEIGHT`],
    /// missing -> [`DEFAULT_WINDOW_HEIGHT`]); non-finite -> default.
    /// See `window_width`.
    #[serde(
        default = "default_window_height",
        deserialize_with = "deserialize_window_height"
    )]
    pub window_height: f32,
    /// Whether the window was last maximized. Default `false`;
    /// the integrator applies it (with the size above) when
    /// building the viewport.
    #[serde(default)]
    pub window_maximized: bool,
    /// Last directory picked in the open dialog; `None` = none
    /// remembered yet. Trimmed by [`Settings::sanitize_all`] /
    /// [`Settings::set_last_open_dir`] (blank -> `None`), like
    /// `last_export_dir`.
    #[serde(default)]
    pub last_open_dir: Option<String>,
    /// Persisted first-run onboarding progress (T908). Missing from
    /// older settings JSON -> a fresh
    /// `crate::onboarding::OnboardingState::new()` via serde's
    /// `default` (which uses `OnboardingState::default()`, delegating
    /// to `new()`). Its own per-field defaults (`current` ->
    /// `Welcome`, `completed` -> empty, bools -> `false`) and the
    /// `deserialize_with` on `completed` sanitize it on parse;
    /// [`Settings::sanitize_all`] additionally re-runs
    /// `OnboardingState::sanitized()` on load as belt-and-braces
    /// (idempotent; also covers values assigned programmatically,
    /// bypassing serde) — see that method.
    #[serde(default)]
    pub onboarding_state: crate::onboarding::OnboardingState,
    /// Whisper (whisper.cpp) model file path (T1389,
    /// `WHISPER-STAGING-DESIGN` §1.3); `None` = no user-supplied
    /// model, so backend construction falls back to its default
    /// resolution (env / bundled model). Trimmed by
    /// [`Settings::sanitize_all`] /
    /// [`Settings::set_whisper_model_path`] (blank -> `None`), like
    /// `last_export_dir`.
    #[serde(default)]
    pub whisper_model_path: Option<String>,
    /// Whisper transcription language code for whisper-cli `-l`
    /// (e.g. `"en"`, `"de"`); `None` = auto-detect (the backend /
    /// whisper-cli default). Stored trimmed as-is: case is preserved
    /// verbatim, with no lowercasing, validation against
    /// [`LANGUAGES`], or locale normalization — Whisper codes are
    /// wider than the UI locales, and this mirrors the transcript
    /// panel's `set_whisper_language` sanitize policy. Trimmed by
    /// [`Settings::sanitize_all`] /
    /// [`Settings::set_whisper_language`] (blank -> `None`).
    #[serde(default)]
    pub whisper_language: Option<String>,
    /// Whisper CLI (`whisper-cli`) program path (T1439,
    /// `WHISPER-STAGING-DESIGN` §1.3); `None` = no user-supplied
    /// path, so the env/bundled/PATH resolution in
    /// `whisper_sidecar` applies. Trimmed by
    /// [`Settings::sanitize_all`] /
    /// [`Settings::set_whisper_cli_path`] (blank -> `None`), like
    /// `whisper_model_path`.
    #[serde(default)]
    pub whisper_cli_path: Option<String>,
    /// Pinned recent project paths, in pin order (oldest pin first):
    /// the welcome screen renders pinned recents ahead of the rest
    /// (see `welcome::WelcomeState::ordered_recents`). Missing from
    /// older settings JSON -> empty (no pins). Sanitized by
    /// [`Settings::sanitize_all`] /
    /// [`Settings::set_pinned_recent_projects`] via
    /// [`sanitize_pinned_recent_projects`]: each path is trimmed
    /// (`to_string_lossy().trim()`, like `trimmed_option` for the
    /// directory preferences), blank paths are dropped, duplicates
    /// are removed keeping the first occurrence, and the list is
    /// capped at [`MAX_PINNED_RECENT_PROJECTS`]. Persisting is the
    /// app shell's job: seed `WelcomeState.pinned` from this field
    /// at startup and write it back on a pin toggle.
    #[serde(default)]
    pub pinned_recent_projects: Vec<PathBuf>,
    /// Render-cache directory override (T1655); `None` = no
    /// user-supplied directory, so the panel's default
    /// resolution (`render_cache_panel::render_cache_dir`:
    /// `$OPENREEL_RENDER_CACHE_DIR`, then the per-user cache
    /// roots) applies. Trimmed by
    /// [`Settings::sanitize_all`] /
    /// [`Settings::set_render_cache_dir`] (blank -> `None`),
    /// like `whisper_model_path`. Persisted preference only:
    /// the settings window edits it, but the integrator must
    /// copy it into the panel state (see the render-cache
    /// group in the settings window) for it to take effect.
    #[serde(default)]
    pub render_cache_dir: Option<String>,
    /// Render-cache size limit, bytes, clamped
    /// [`MIN_RENDER_CACHE_MAX_BYTES`]..=[`MAX_RENDER_CACHE_MAX_BYTES`]
    /// (missing -> [`DEFAULT_RENDER_CACHE_MAX_BYTES`], 20 GiB,
    /// mirroring the panel's default cap). `0` is **not** "unlimited" —
    /// it clamps up to the minimum, mirroring
    /// `render_cache_panel::clamp_limit_bytes` (see
    /// [`MIN_RENDER_CACHE_MAX_BYTES`]). Parsed via `f64` on
    /// load so an out-of-range JSON number (e.g. `1e30`, `-5`)
    /// clamps instead of failing the whole file as corrupt;
    /// see [`Settings::set_render_cache_max_bytes`]. Persisted
    /// preference only, like `render_cache_dir`.
    #[serde(
        default = "default_render_cache_max_bytes",
        deserialize_with = "deserialize_render_cache_max_bytes"
    )]
    pub render_cache_max_bytes: u64,
    /// Whether the render cache is enabled. Default `true`.
    /// Persisted preference only, like the other render-cache
    /// fields: when `false`, the integrator wiring this into
    /// the panel skips cache use / eviction rather than
    /// treating a `0` size limit as "off" (see
    /// [`MIN_RENDER_CACHE_MAX_BYTES`]).
    #[serde(default = "default_true")]
    pub render_cache_enabled: bool,
    /// MCP allowed root paths (T1843, AUDIT-MCP-313), as plain
    /// strings like the other path preferences here
    /// (`whisper_model_path` is an `Option<String>`, trimmed the
    /// same way; this list is the `Vec<String>` analogue — not
    /// `PathBuf`, matching those fields). Missing from older
    /// settings JSON -> empty (no MCP roots allowed). Sanitized
    /// by [`Settings::sanitize_all`] /
    /// [`Settings::set_mcp_allowed_roots`] via
    /// [`sanitize_mcp_allowed_roots`]: each entry is trimmed,
    /// blank entries are dropped, and duplicates are removed
    /// keeping first-occurrence order.
    ///
    /// Existence is deliberately **not** required at load (or in
    /// the setters): a root may not exist on this host yet (or
    /// any more), and rejecting it here would silently discard
    /// a persisted preference. The lexical guard at use time
    /// (T1663) decides whether a requested path is actually
    /// under one of these roots. Persisted preference only:
    /// the settings window edits it (one root per line), but the
    /// MCP integrator copies it into the MCP server/guard for
    /// it to take effect.
    #[serde(default)]
    pub mcp_allowed_roots: Vec<String>,
    /// Whether mutating MCP tools require confirmation (T2322,
    /// the T2316 follow-up to the T2012 `call_tool` gate): `true`
    /// copies `McpConfirmationPolicy::ConfirmMutations` into the
    /// live MCP state at start / on settings save (`app.rs`), blocking
    /// delete/trim/split/seek/select calls until confirmation is
    /// supplied out-of-band; `false` (the default, and the missing-
    /// field value for older settings JSON -> `#[serde(default)]` on
    /// `bool`, like `theme_auto`) is `McpConfirmationPolicy::AllowAll`,
    /// the pre-existing production behavior. Plain `bool`, no
    /// sanitizing needed.
    #[serde(default)]
    pub mcp_require_confirmation: bool,
    /// Whether timeline drag/trim snapping also targets music
    /// beats (T2882, persisting the T2789 "Snap beats" header
    /// toggle): `true` copies into the live
    /// `TimelineState::snap_to_beats` at app start / on timeline
    /// rebuild (`app.rs` integrator), and the header toggle
    /// writes it back here via
    /// [`Settings::set_snap_to_beats`] + [`Settings::save`];
    /// `false` (the default, and the missing-field value for
    /// older settings JSON -> `#[serde(default)]` on `bool`,
    /// like `theme_auto` / `mcp_require_confirmation`) is the
    /// pre-existing view-local default
    /// (`TimelineState::default().snap_to_beats == false`), so
    /// old settings files keep beat snapping off unchanged.
    /// Persisted like the other false-default bools: no
    /// `skip_serializing_if`, so `false` serializes present.
    /// This preference alone does not enable beat snapping at
    /// use — the timeline consumers also require the master
    /// `snap_enabled` toggle. Plain `bool`, no sanitizing needed.
    #[serde(default)]
    pub snap_to_beats: bool,
    /// Persisted loudness target in LUFS (T2928, persisting the
    /// T2770 transient inspector target): `Some(v)` seeds the live
    /// `LoudnessProps::target_lufs` at app start / on inspector
    /// (re)seed (`app.rs` integrator — STOP-reported hunk; see
    /// [`effective_loudness_target_lufs`]), and an inspector target
    /// edit writes it back here via
    /// [`Settings::set_loudness_target_lufs`] + [`Settings::save`]
    /// (integrator hunk). The settings window's Audio-tab Loudness
    /// rows edit it the same way (T3007 — a preset/custom pick
    /// stores `Some(..)`, the System-default entry stores `None`;
    /// see `show_settings_window`).
    /// `None` (the default, and the missing-field value for older
    /// settings JSON -> `#[serde(default)]`, like sibling
    /// `Option` fields) means no preference saved yet: downstream
    /// uses [`DEFAULT_LOUDNESS_TARGET_LUFS`] (`-14`, streaming —
    /// the pre-existing `LoudnessProps::default().target_lufs`),
    /// so old settings files behave unchanged. Like sibling
    /// `Option` fields there is no `skip_serializing_if`, so the
    /// key serializes present — `null` when `None`, a number when
    /// set. Sanitized by [`Settings::sanitize_all`] /
    /// [`Settings::set_loudness_target_lufs`] via
    /// [`clamp_loudness_target_lufs`]: finite values clamp to
    /// [`MIN_LOUDNESS_TARGET_LUFS`]..=[`MAX_LOUDNESS_TARGET_LUFS`]
    /// (mirroring `inspector::clamp_target_lufs`); non-finite ->
    /// `None` (unset, hence the `-14` downstream default).
    #[serde(default)]
    pub loudness_target_lufs: Option<f64>,
    /// Persisted split-edit (J/L-cut) length in frames (T3073,
    /// persisting the T3031 D4 session-only
    /// `NativeEditorApp::split_edit_frames`): `Some(v)` is the
    /// frame count the app reads at its `apply_split_edit_cut`
    /// site (app.rs integrator — STOP-reported hunk; see
    /// [`split_edit_frames_effective`]), and the settings window's
    /// General-tab Editing row edits it the same way (a drag
    /// stores `Some(..)`; see `show_settings_window`).
    /// `None` (the default, and the missing-field value for older
    /// settings JSON -> `#[serde(default)]`, like sibling
    /// `Option` fields and the T2928 `loudness_target_lufs`
    /// precedent) means no preference saved yet: downstream uses
    /// [`DEFAULT_SPLIT_EDIT_FRAMES`] (`12`, the pre-existing
    /// session-only default), so old settings files behave
    /// unchanged. Like sibling `Option` fields there is no
    /// `skip_serializing_if`, so the key serializes present —
    /// `null` when `None`, a number when set. Sanitized by
    /// [`Settings::sanitize_all`] /
    /// [`Settings::set_split_edit_frames`] via
    /// [`clamp_split_edit_frames`]: values clamp to
    /// [`MIN_SPLIT_EDIT_FRAMES`]..=[`MAX_SPLIT_EDIT_FRAMES`]
    /// (`1..=300`, mirroring `timeline_ops`' bounds). Parsed via
    /// `f64` on load so an out-of-range JSON number (e.g. `0`,
    /// `-5`, `999`, `1e30`) clamps instead of failing the whole
    /// file as corrupt (a plain `u16` field would overflow on
    /// `999`-plus-casts and reject negatives outright); see
    /// [`deserialize_split_edit_frames`].
    #[serde(
        default,
        deserialize_with = "deserialize_split_edit_frames"
    )]
    pub split_edit_frames: Option<u16>,
    /// Collaboration display name (T3118 / collab bounds B3-2a): the
    /// name this user presents to peers in the collab `hello` frame
    /// and the panel's "Your name" field edits. Empty (the default,
    /// and the missing-field value for older settings JSON ->
    /// `#[serde(default)]`) means no name chosen yet: the app seeds
    /// the self participant with the existing `"Unknown"` fallback.
    /// Sanitized by [`Settings::sanitize_all`] /
    /// [`Settings::set_collab_display_name`] via
    /// [`sanitize_collab_display_name`]: control characters dropped,
    /// whitespace runs collapsed to one ASCII space, surrounding
    /// whitespace trimmed, capped at
    /// [`MAX_COLLAB_DISPLAY_NAME_CHARS`] (40) chars; a blank result
    /// stays empty (never `"Unknown"` — the fallback is the app's
    /// read-time choice). Persisted with the default serializer (no
    /// `skip_serializing_if`), so the key is always present as a
    /// string. Edits apply at the next collab connect, mirroring the
    /// web pre-join name field (no live rename-reconnect: B3-2b).
    #[serde(default)]
    pub collab_display_name: String,
    /// Review-comment author (T3126, web `openreel.review.author` in
    /// localStorage, `review-commands.ts:35-52`), edited in the Comments
    /// panel. Sanitized like the collab display name (trimmed, control
    /// characters dropped, whitespace collapsed, 40-char cap); blank
    /// means the web `"Me"` default at read time
    /// ([`crate::comments::author_or_default`]). Persisted with the
    /// default serializer so the key is always present.
    #[serde(default)]
    pub review_author: String,
}

impl Default for Settings {
    /// Detected language (`default_language()` ->
    /// `crate::i18n::default_language()`), dark/manual theme
    /// (`theme_auto: false`, T1707), autosave on —
    /// theme/autosave matching the web app's settings-store defaults
    /// (`autoSave: true`); the language is the detected first-run
    /// locale rather than the web store's static `"en"`.
    fn default() -> Self {
        Self {
            language: default_language(),
            theme_dark: true,
            theme_auto: false,
            autosave: true,
            autosave_interval_sec: DEFAULT_AUTOSAVE_INTERVAL_SEC,
            last_export_dir: None,
            export_quality: DEFAULT_EXPORT_QUALITY,
            export_format: default_export_format(),
            voiceover_device: None,
            audio_output_device: None,
            default_audio_channels: None,
            voiceover_countdown_sec: DEFAULT_VOICEOVER_COUNTDOWN_SEC,
            voiceover_muted_while_recording: true,
            window_width: DEFAULT_WINDOW_WIDTH,
            window_height: DEFAULT_WINDOW_HEIGHT,
            window_maximized: false,
            last_open_dir: None,
            onboarding_state: crate::onboarding::OnboardingState::new(),
            whisper_model_path: None,
            whisper_language: None,
            whisper_cli_path: None,
            pinned_recent_projects: Vec::new(),
            render_cache_dir: None,
            render_cache_max_bytes: DEFAULT_RENDER_CACHE_MAX_BYTES,
            render_cache_enabled: true,
            mcp_allowed_roots: Vec::new(),
            mcp_require_confirmation: false,
            snap_to_beats: false,
            loudness_target_lufs: None,
            split_edit_frames: None,
            collab_display_name: String::new(),
            review_author: String::new(),
        }
    }
}

/// Outcome of [`Settings::load_from_path_report`]: the settings that
/// were loaded (or the defaults), plus whether loading recovered
/// from a corrupt file by backing it up.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsLoadReport {
    /// Loaded and sanitized settings, or [`Settings::default`] when
    /// the file was missing, unreadable, empty/whitespace-only, or
    /// corrupt.
    pub settings: Settings,
    /// `true` only when an existing file with non-whitespace content
    /// failed to parse, so defaults were returned (and a backup was
    /// attempted). Missing, empty/whitespace-only, and valid files
    /// are `false`.
    pub recovered_from_corrupt: bool,
    /// Destination of the corrupt-file backup
    /// ([`corrupt_backup_path`]) when the backup copy succeeded;
    /// `None` in every other case, including a recovery whose
    /// best-effort copy failed.
    pub backup_path: Option<PathBuf>,
}

impl Settings {
    /// Load from the default location ([`settings_path`]); missing or
    /// corrupt files yield [`Settings::default`], never an error.
    /// A corrupt existing file is backed up best-effort first (see
    /// [`Settings::load_from_path`]).
    pub fn load() -> Self {
        Self::load_from_path(&settings_path())
    }

    /// Load from an explicit path (missing/corrupt -> defaults; the
    /// loaded value is sanitized via [`Settings::sanitize_all`],
    /// which normalizes `language` and cleans the export/voiceover
    /// preferences).
    ///
    /// If the file exists with non-whitespace content but fails to
    /// parse, it is first copied best-effort to
    /// [`corrupt_backup_path`] (overwriting any previous backup) via
    /// [`backup_corrupt_settings`]; missing, empty, and
    /// whitespace-only files are not backed up. Use
    /// [`Settings::load_from_path_report`] to observe whether this
    /// recovery happened.
    pub fn load_from_path(path: &Path) -> Self {
        Self::load_from_path_report(path).settings
    }

    /// Like [`Settings::load_from_path`], but also report whether a
    /// corrupt existing file was recovered from (defaults returned
    /// after a best-effort backup copy). Stateless: the report is
    /// derived purely from this load, no globals are kept.
    pub fn load_from_path_report(path: &Path) -> SettingsLoadReport {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(_) => {
                return SettingsLoadReport {
                    settings: Self::default(),
                    recovered_from_corrupt: false,
                    backup_path: None,
                };
            }
        };
        match serde_json::from_slice::<Settings>(&bytes) {
            Ok(mut settings) => {
                settings.sanitize_all();
                SettingsLoadReport {
                    settings,
                    recovered_from_corrupt: false,
                    backup_path: None,
                }
            }
            Err(_) => {
                // Empty/whitespace-only files carry no data to
                // preserve: defaults without a backup (or a
                // "recovered" flag). Any other parse failure backs
                // the file up best-effort before falling back.
                if bytes.iter().all(|&byte| byte.is_ascii_whitespace()) {
                    return SettingsLoadReport {
                        settings: Self::default(),
                        recovered_from_corrupt: false,
                        backup_path: None,
                    };
                }
                let backup_path = if backup_corrupt_settings(path) {
                    Some(corrupt_backup_path(path))
                } else {
                    None
                };
                SettingsLoadReport {
                    settings: Self::default(),
                    recovered_from_corrupt: true,
                    backup_path,
                }
            }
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

    /// Autonym for the active language (e.g. `"Français"`), `"System"`
    /// for the [`SYSTEM_LANGUAGE`] sentinel (T1707, case-insensitive),
    /// or the raw code when it is not in [`LANGUAGES`].
    pub fn language_name(&self) -> &str {
        if self.language.trim().eq_ignore_ascii_case(SYSTEM_LANGUAGE) {
            return "System";
        }
        LANGUAGES
            .iter()
            .find(|(code, _)| *code == self.language)
            .map(|(_, name)| *name)
            .unwrap_or(&self.language)
    }

    /// Whether `code` exactly matches a shipped locale code in
    /// [`LANGUAGES`]. The [`SYSTEM_LANGUAGE`] sentinel is a stored
    /// preference, not a locale, so it deliberately returns `false`
    /// here (it is preserved by [`normalize_language`] /
    /// [`Settings::sanitize_all`] instead).
    pub fn is_supported_language(code: &str) -> bool {
        LANGUAGES.iter().any(|(supported, _)| *supported == code)
    }

    /// Clean every field in place: normalize `language`, trim
    /// `last_export_dir` / `voiceover_device` /
    /// `audio_output_device` / `last_open_dir` /
    /// `whisper_model_path` / `whisper_language` / `whisper_cli_path` /
    /// `render_cache_dir` (blank -> `None`; the Whisper values are
    /// trimmed as-is, case preserved — see the field docs), clamp
    /// `autosave_interval_sec` to
    /// [`MIN_AUTOSAVE_INTERVAL_SEC`]..=[`MAX_AUTOSAVE_INTERVAL_SEC`]
    /// ([`clamp_autosave_interval_sec`]), validate
    /// `default_audio_channels` against [`AUDIO_CHANNEL_PRESETS`]
    /// (unknown -> `None`; [`normalize_default_audio_channels`]),
    /// clamp
    /// `render_cache_max_bytes` to
    /// [`MIN_RENDER_CACHE_MAX_BYTES`]..=[`MAX_RENDER_CACHE_MAX_BYTES`]
    /// (`0` clamps up to the minimum, not "unlimited" — see
    /// [`MIN_RENDER_CACHE_MAX_BYTES`]), clamp `export_quality` to `0..=100`,
    /// validate `export_format` against [`EXPORT_FORMATS`] (else
    /// `"mp4"`), clamp `voiceover_countdown_sec` to `0.0..=5.0` with
    /// non-finite -> `0.0` ([`clamp_voiceover_countdown_sec`]), and
    /// clamp `window_width` / `window_height` to
    /// `640..=7680` / `480..=4320` with non-finite -> the defaults
    /// ([`clamp_window_width`] / [`clamp_window_height`]), and
    /// sanitize `pinned_recent_projects` (trimmed via
    /// `to_string_lossy().trim()`, blank paths dropped, de-duplicated
    /// keeping first-occurrence order, capped at
    /// [`MAX_PINNED_RECENT_PROJECTS`]; see
    /// [`sanitize_pinned_recent_projects`]), and sanitize
    /// `mcp_allowed_roots` (each entry trimmed, blank entries
    /// dropped, duplicates removed keeping first-occurrence
    /// order; existence is not checked — the T1663 lexical
    /// guard decides at use; see [`sanitize_mcp_allowed_roots`]),
    /// and clamp `loudness_target_lufs` (T2928) to
    /// [`MIN_LOUDNESS_TARGET_LUFS`]..=[`MAX_LOUDNESS_TARGET_LUFS`]
    /// with non-finite -> `None` ([`clamp_loudness_target_lufs`];
    /// `None` itself stays `None` — the `-14` downstream default,
    /// see [`effective_loudness_target_lufs`]), and clamp
    /// `split_edit_frames` (T3073) to
    /// [`MIN_SPLIT_EDIT_FRAMES`]..=[`MAX_SPLIT_EDIT_FRAMES`]
    /// (`1..=300`; [`clamp_split_edit_frames`]; `None` itself stays
    /// `None` — the `12` downstream default, see
    /// [`split_edit_frames_effective`]).
    /// `theme_auto` (T1707), `voiceover_muted_while_recording`,
    /// `window_maximized`, `render_cache_enabled`,
    /// `mcp_require_confirmation` (T2322), and
    /// `snap_to_beats` (T2882) are
    /// plain `bool`s and need no sanitizing. `onboarding_state` is
    /// re-sanitized via `OnboardingState::sanitized()` (drop `Done`,
    /// dedupe `completed` keeping first-occurrence order; no other
    /// field touched) as belt-and-braces on top of its serde
    /// per-field defaults / `deserialize_with` on parse: idempotent
    /// for a valid state, and it also cleans values assigned
    /// programmatically bypassing serde (see the field docs).
    /// Called by [`Settings::load_from_path`] on every successful parse;
    /// setters below apply the same rules so direct assignment is
    /// the only way to hold an unsanitized value.
    pub fn sanitize_all(&mut self) {
        let last_export_dir = trimmed_option(self.last_export_dir.as_deref());
        let voiceover_device = trimmed_option(self.voiceover_device.as_deref());
        let audio_output_device = trimmed_option(self.audio_output_device.as_deref());
        let default_audio_channels =
            normalize_default_audio_channels(self.default_audio_channels.as_deref())
                .map(str::to_string);
        let last_open_dir = trimmed_option(self.last_open_dir.as_deref());
        let whisper_model_path = trimmed_option(self.whisper_model_path.as_deref());
        let whisper_language = trimmed_option(self.whisper_language.as_deref());
        let whisper_cli_path = trimmed_option(self.whisper_cli_path.as_deref());
        let render_cache_dir = trimmed_option(self.render_cache_dir.as_deref());
        let pinned_recent_projects =
            sanitize_pinned_recent_projects(std::mem::take(&mut self.pinned_recent_projects));
        let mcp_allowed_roots =
            sanitize_mcp_allowed_roots(std::mem::take(&mut self.mcp_allowed_roots));
        self.language = normalize_language(&self.language).to_string();
        self.autosave_interval_sec = clamp_autosave_interval_sec(
            i64::try_from(self.autosave_interval_sec).unwrap_or(i64::MAX),
        );
        self.last_export_dir = last_export_dir;
        self.export_quality = clamp_export_quality(i64::from(self.export_quality));
        self.export_format = normalize_export_format(&self.export_format).to_string();
        self.voiceover_device = voiceover_device;
        self.audio_output_device = audio_output_device;
        self.default_audio_channels = default_audio_channels;
        self.voiceover_countdown_sec =
            clamp_voiceover_countdown_sec(self.voiceover_countdown_sec);
        self.window_width = clamp_window_width(self.window_width);
        self.window_height = clamp_window_height(self.window_height);
        self.last_open_dir = last_open_dir;
        self.onboarding_state = self.onboarding_state.clone().sanitized();
        self.whisper_model_path = whisper_model_path;
        self.whisper_language = whisper_language;
        self.whisper_cli_path = whisper_cli_path;
        self.pinned_recent_projects = pinned_recent_projects;
        self.render_cache_dir = render_cache_dir;
        self.render_cache_max_bytes =
            clamp_render_cache_max_bytes(self.render_cache_max_bytes);
        self.mcp_allowed_roots = mcp_allowed_roots;
        self.loudness_target_lufs = clamp_loudness_target_lufs(self.loudness_target_lufs);
        self.split_edit_frames = clamp_split_edit_frames(self.split_edit_frames);
        self.collab_display_name =
            sanitize_collab_display_name(&self.collab_display_name);
        self.review_author = sanitize_collab_display_name(&self.review_author);
    }

    /// Set whether the theme follows the OS/system preference
    /// (T1707; plain `bool`, no sanitizing — see [`effective_dark`]).
    /// The persisted manual [`Settings::theme_dark`] is left
    /// untouched, so turning auto back off restores it.
    pub fn set_theme_auto(&mut self, auto: bool) {
        self.theme_auto = auto;
    }

    /// Set the autosave interval in seconds, clamped
    /// [`MIN_AUTOSAVE_INTERVAL_SEC`]..=[`MAX_AUTOSAVE_INTERVAL_SEC`]
    /// (60..=1800, the web 1..30-minute clamp in seconds — see
    /// [`MIN_AUTOSAVE_INTERVAL_SEC`]). Takes `i64` (not the `u64`
    /// field type) so out-of-range input such as `9999` or `-5`
    /// clamps instead of overflowing (the `set_export_quality`
    /// pattern); integers have no non-finite case.
    pub fn set_autosave_interval_sec(&mut self, interval_sec: i64) {
        self.autosave_interval_sec = clamp_autosave_interval_sec(interval_sec);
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

    /// Set the audio output (playback) device: trimmed,
    /// blank/`None` -> `None` (system default output device).
    /// Takes `Option<String>` like the Whisper setters, so callers
    /// can hand enumerated device names over verbatim.
    pub fn set_audio_output_device(&mut self, device: Option<String>) {
        self.audio_output_device = trimmed_option(device.as_deref());
    }

    /// Set the default audio channel preset for newly imported
    /// files: trimmed, case-insensitive, validated against
    /// [`AUDIO_CHANNEL_PRESETS`] (`"file"`/`"mono"`/`"stereo"`);
    /// unknown/blank/`None` -> `None` (system default — see
    /// [`normalize_default_audio_channels`]).
    pub fn set_default_audio_channels(&mut self, preset: Option<&str>) {
        self.default_audio_channels =
            normalize_default_audio_channels(preset).map(str::to_string);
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

    /// Set the persisted window size in pixels, sanitizing the pair:
    /// width clamped `640..=7680`, height `480..=4320`, each
    /// non-finite dimension -> its default (`1440.0` / `900.0`)
    /// (see [`clamp_window_width`] / [`clamp_window_height`]).
    pub fn set_window_size(&mut self, width: f32, height: f32) {
        self.window_width = clamp_window_width(width);
        self.window_height = clamp_window_height(height);
    }

    /// Set whether the window was last maximized (persisted only;
    /// the `app.rs` integrator applies it at startup).
    pub fn set_window_maximized(&mut self, maximized: bool) {
        self.window_maximized = maximized;
    }

    /// Set the last open-dialog directory: trimmed, blank/`None` ->
    /// `None` (like [`Settings::set_last_export_dir`]).
    pub fn set_last_open_dir(&mut self, dir: Option<&str>) {
        self.last_open_dir = trimmed_option(dir);
    }

    /// Set the Whisper model file path: trimmed, blank/`None` ->
    /// `None` (no user-supplied model; backend default resolution
    /// applies). Takes `Option<String>` like the transcript panel's
    /// twin setter, so callers can hand the value over verbatim.
    pub fn set_whisper_model_path(&mut self, path: Option<String>) {
        self.whisper_model_path = trimmed_option(path.as_deref());
    }

    /// Set the Whisper language code: trimmed as-is (case preserved,
    /// no validation), blank/`None` -> `None` (auto-detect). Takes
    /// `Option<String>` like the transcript panel's twin setter.
    pub fn set_whisper_language(&mut self, language: Option<String>) {
        self.whisper_language = trimmed_option(language.as_deref());
    }

    /// Set the Whisper CLI program path: trimmed, blank/`None` ->
    /// `None` (no user-supplied path; the env/bundled/PATH
    /// resolution in `whisper_sidecar` applies). Takes
    /// `Option<String>` like the other Whisper setters, so callers
    /// can hand the value over verbatim.
    pub fn set_whisper_cli_path(&mut self, path: Option<String>) {
        self.whisper_cli_path = trimmed_option(path.as_deref());
    }

    /// Set the pinned recent project paths, sanitized like
    /// [`Settings::sanitize_all`]: each path trimmed
    /// (`to_string_lossy().trim()`, the `trimmed_option` rule
    /// adapted from `Option<String>` to `PathBuf`), blank paths
    /// dropped, duplicates removed keeping first-occurrence (pin)
    /// order, capped at [`MAX_PINNED_RECENT_PROJECTS`] (see
    /// [`sanitize_pinned_recent_projects`]).
    pub fn set_pinned_recent_projects(&mut self, pinned: Vec<PathBuf>) {
        self.pinned_recent_projects = sanitize_pinned_recent_projects(pinned);
    }

    /// Set the render-cache directory override: trimmed,
    /// blank/`None` -> `None` (no user-supplied directory; the
    /// panel's default resolution in
    /// `render_cache_panel::render_cache_dir` applies). Takes
    /// `Option<String>` like the Whisper setters, so callers can
    /// hand the value over verbatim.
    pub fn set_render_cache_dir(&mut self, dir: Option<String>) {
        self.render_cache_dir = trimmed_option(dir.as_deref());
    }

    /// Set the render-cache size limit in bytes, clamped
    /// [`MIN_RENDER_CACHE_MAX_BYTES`]..=[`MAX_RENDER_CACHE_MAX_BYTES`]
    /// (see [`clamp_render_cache_max_bytes`]); `0` clamps up to
    /// the minimum, mirroring `render_cache_panel::clamp_limit_bytes`
    /// — it does not mean "unlimited" (see
    /// [`MIN_RENDER_CACHE_MAX_BYTES`]). For the settings
    /// window's GB display conversion see
    /// [`set_render_cache_max_gb`].
    pub fn set_render_cache_max_bytes(&mut self, bytes: u64) {
        self.render_cache_max_bytes = clamp_render_cache_max_bytes(bytes);
    }

    /// Set whether the render cache is enabled (persisted only;
    /// the integrator wiring settings to the panel applies it).
    pub fn set_render_cache_enabled(&mut self, enabled: bool) {
        self.render_cache_enabled = enabled;
    }

    /// Set the MCP allowed roots, sanitized like
    /// [`Settings::sanitize_all`]: each entry trimmed, blank
    /// entries dropped, duplicates removed keeping
    /// first-occurrence order (see
    /// [`sanitize_mcp_allowed_roots`]). Existence is not
    /// required — the T1663 lexical guard decides at use.
    pub fn set_mcp_allowed_roots(&mut self, roots: Vec<String>) {
        self.mcp_allowed_roots = sanitize_mcp_allowed_roots(roots);
    }

    /// Set whether mutating MCP tools require confirmation
    /// (T2322; plain `bool`, no sanitizing — the `app.rs`
    /// integrator copies it into the live MCP state's
    /// `McpConfirmationPolicy` at start / on settings save).
    pub fn set_mcp_require_confirmation(&mut self, require_confirmation: bool) {
        self.mcp_require_confirmation = require_confirmation;
    }

    /// Set whether timeline snapping also targets music beats
    /// (T2882; plain `bool`, no sanitizing — the `app.rs`
    /// integrator seeds `TimelineState::snap_to_beats` from this
    /// at start / on timeline rebuild and writes the header
    /// toggle's new value back here, then saves).
    pub fn set_snap_to_beats(&mut self, snap_to_beats: bool) {
        self.snap_to_beats = snap_to_beats;
    }

    /// Set the persisted loudness target in LUFS, sanitized like
    /// [`Settings::sanitize_all`]: `None` stays `None` (unset —
    /// downstream default `-14`, see
    /// [`effective_loudness_target_lufs`]), finite `Some` clamps
    /// to [`MIN_LOUDNESS_TARGET_LUFS`]..=[`MAX_LOUDNESS_TARGET_LUFS`]
    /// (mirroring `inspector::clamp_target_lufs`), non-finite
    /// `Some` -> `None` (see [`clamp_loudness_target_lufs`] for the
    /// documented choice). Takes `Option<f64>` like the field, so
    /// the integrator can hand the inspector's target over as
    /// `Some(target)` and clear the preference with `None`.
    pub fn set_loudness_target_lufs(&mut self, target_lufs: Option<f64>) {
        self.loudness_target_lufs = clamp_loudness_target_lufs(target_lufs);
    }

    /// Set the persisted split-edit (J/L-cut) length in frames
    /// (T3073), sanitized like [`Settings::sanitize_all`]: `None`
    /// stays `None` (unset — downstream default
    /// [`DEFAULT_SPLIT_EDIT_FRAMES`] (`12`), see
    /// [`split_edit_frames_effective`]), `Some` clamps to
    /// [`MIN_SPLIT_EDIT_FRAMES`]..=[`MAX_SPLIT_EDIT_FRAMES`]
    /// (`1..=300`, mirroring `timeline_ops`' bounds; see
    /// [`clamp_split_edit_frames`]). Takes `Option<u16>` like the
    /// field (the T2928 `set_loudness_target_lufs` precedent), so
    /// the settings window's DragValue hands its draft over as
    /// `Some(..)` and `None` clears the preference back to unset.
    pub fn set_split_edit_frames(&mut self, frames: Option<u16>) {
        self.split_edit_frames = clamp_split_edit_frames(frames);
    }

    /// Set the persisted collaboration display name (T3118 / B3-2a),
    /// sanitized like [`Settings::sanitize_all`] via
    /// [`sanitize_collab_display_name`]: control characters dropped,
    /// whitespace runs collapsed to one space, trimmed, capped at
    /// [`MAX_COLLAB_DISPLAY_NAME_CHARS`] (40) chars; blank becomes
    /// `""` (no name chosen — the app falls back to `"Unknown"` at
    /// connect). The panel's "Your name" field calls this on edit and
    /// saves; [`Settings::sanitize_all`] applies the same rule on load.
    pub fn set_collab_display_name(&mut self, name: &str) {
        self.collab_display_name = sanitize_collab_display_name(name);
    }

    /// Set the persisted review-comment author (T3126), sanitized with
    /// the same rule as the collab display name
    /// ([`sanitize_collab_display_name`]); blank becomes `""` (the
    /// Comments panel then reads web's `"Me"` default). The Comments
    /// panel's "Your name" field calls this on edit and saves; load
    /// sanitizes through [`Settings::sanitize_all`].
    pub fn set_review_author(&mut self, author: &str) {
        self.review_author = sanitize_collab_display_name(author);
    }

    /// Append one MCP allowed root (trimmed) and return whether
    /// it was added: `false` for a blank entry or a duplicate
    /// of an existing root (compared after trimming both sides,
    /// so a padded duplicate is still a duplicate); `true`
    /// when the trimmed root was pushed, preserving the
    /// existing order. Does not clean up pre-existing duplicate
    /// or blank entries — use [`Settings::set_mcp_allowed_roots`]
    /// or [`Settings::sanitize_all`] for that.
    pub fn add_mcp_allowed_root(&mut self, root: &str) -> bool {
        let trimmed = root.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self
            .mcp_allowed_roots
            .iter()
            .any(|existing| existing.trim() == trimmed)
        {
            return false;
        }
        self.mcp_allowed_roots.push(trimmed.to_string());
        true
    }
}

/// Maximum characters kept from an underlying serde error detail by
/// the lenient JSON import/export helpers below, so a malformed (or
/// huge) input cannot produce an unbounded error string. The
/// helpers prefix the truncated detail with a short label naming the
/// failure (see [`settings_from_json_lenient`]).
const SETTINGS_JSON_ERROR_MAX_CHARS: usize = 200;

/// Truncate a serde error detail to
/// [`SETTINGS_JSON_ERROR_MAX_CHARS`] chars (char-boundary safe).
fn truncate_settings_json_error(message: &str) -> String {
    message.chars().take(SETTINGS_JSON_ERROR_MAX_CHARS).collect()
}

/// Serialize `settings` as pretty JSON (the pure export counterpart
/// of [`Settings::save_to_path`]'s serialization).
///
/// Pure: no I/O and no saving — callers write the returned string
/// themselves when they want it persisted. The value is serialized
/// as-is (exactly like `save_to_path`); call
/// [`Settings::sanitize_all`] first if the in-memory value may hold
/// unsanitized direct assignments.
pub fn settings_to_json_pretty(settings: &Settings) -> Result<String, String> {
    serde_json::to_string_pretty(settings).map_err(|err| err.to_string())
}

/// Reset `settings` in place to [`Settings::default`] (T1912).
///
/// In-memory only: this performs no file I/O and does not save —
/// the caller persists the reset value afterwards if desired
/// (e.g. via [`Settings::save`] / [`Settings::save_to_path`]).
/// Idempotent: resetting an already-default value leaves it
/// equal to [`Settings::default`].
pub fn reset_settings_to_defaults(settings: &mut Settings) {
    *settings = Settings::default();
}

/// Whether `settings` is exactly [`Settings::default`] (T1912).
///
/// `Settings` derives `PartialEq`, so this is a direct equality
/// check against a fresh default value. Pure: no I/O.
pub fn settings_equal_defaults(settings: &Settings) -> bool {
    *settings == Settings::default()
}

/// Parse settings from JSON text leniently: missing fields take
/// their per-field defaults and unknown fields are ignored.
///
/// `Settings` carries no `deny_unknown_fields` attribute, so serde's
/// default already ignores unknown keys; this helper only adds the
/// object-shape requirement, the [`serde_json::Value`] round-trip,
/// and sanitizing on top. A known field with a wrong JSON type is
/// still an `Err` — lenient covers absent/unknown keys, not lossy
/// type coercion. Malformed JSON and type mismatches yield an error
/// naming the parse failure with the serde detail truncated to
/// [`SETTINGS_JSON_ERROR_MAX_CHARS`] chars; a well-formed non-object
/// top level (`[]`, `"x"`, `null`, …) yields exactly
/// `"settings JSON must be an object"`. The parsed value is run
/// through [`Settings::sanitize_all`] before being returned.
///
/// This import does **not** save: it is pure parsing with no file
/// I/O. The caller persists the result (e.g. via
/// [`Settings::save`] / [`Settings::save_to_path`]) if desired.
pub fn settings_from_json_lenient(text: &str) -> Result<Settings, String> {
    let object = parse_settings_json_object(text)?;
    settings_from_json_value(serde_json::Value::Object(object))
}

/// Shallow-merge a settings JSON patch over `base`: every key in
/// `patch_text`'s top-level object replaces the same key in `base`
/// (nested values are replaced wholesale, not merged recursively),
/// and keys absent from the patch keep their `base` values.
///
/// Implemented as `to_value(base)`, inserting each patch entry into
/// the resulting object, then deserializing via
/// [`serde_json::from_value`] with [`Settings::sanitize_all`]
/// applied — so unknown patch keys are ignored (see
/// [`settings_from_json_lenient`]) and patched values are clamped /
/// normalized like a fresh import. Errors are the same as
/// [`settings_from_json_lenient`]'s (malformed patch JSON, a
/// non-object patch, or a wrongly-typed known field). `base` is not
/// mutated.
///
/// Pure: like [`settings_from_json_lenient`], merging does **not**
/// save — the caller persists the returned settings if desired.
pub fn merge_settings_json(base: &Settings, patch_text: &str) -> Result<Settings, String> {
    let patch = parse_settings_json_object(patch_text)?;
    let base_value = serde_json::to_value(base).map_err(|err| {
        format!(
            "failed to serialize settings: {}",
            truncate_settings_json_error(&err.to_string())
        )
    })?;
    let mut merged = match base_value {
        serde_json::Value::Object(map) => map,
        _ => return Err("settings JSON must be an object".to_string()),
    };
    for (key, value) in patch {
        merged.insert(key, value);
    }
    settings_from_json_value(serde_json::Value::Object(merged))
}

/// Parsed settings JSON object (the [`parse_settings_json_object`]
/// return map).
type SettingsJsonObject = serde_json::Map<String, serde_json::Value>;

/// Parse `text` as a JSON object for the lenient settings helpers:
/// malformed JSON is an `Err` naming the serde parse failure (detail
/// truncated to [`SETTINGS_JSON_ERROR_MAX_CHARS`] chars), and any
/// well-formed non-object top level is exactly
/// `"settings JSON must be an object"`.
fn parse_settings_json_object(text: &str) -> Result<SettingsJsonObject, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|err| {
        format!(
            "invalid settings JSON: {}",
            truncate_settings_json_error(&err.to_string())
        )
    })?;
    match value {
        serde_json::Value::Object(map) => Ok(map),
        _ => Err("settings JSON must be an object".to_string()),
    }
}

/// Deserialize settings from an already-parsed JSON object value and
/// sanitize the result (the shared tail of
/// [`settings_from_json_lenient`] / [`merge_settings_json`]). A
/// wrongly-typed known field is an `Err` naming the serde failure
/// (detail truncated like [`parse_settings_json_object`]'s).
fn settings_from_json_value(value: serde_json::Value) -> Result<Settings, String> {
    let mut settings: Settings = serde_json::from_value(value).map_err(|err| {
        format!(
            "invalid settings JSON: {}",
            truncate_settings_json_error(&err.to_string())
        )
    })?;
    settings.sanitize_all();
    Ok(settings)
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

/// Sanitize a pinned-recent-projects list (the `Vec<PathBuf>` twin
/// of `trimmed_option`): each path is converted lossily and
/// trimmed, blank/whitespace-only paths are dropped, duplicates are
/// removed keeping the first occurrence (pin order preserved), and
/// the result is capped at [`MAX_PINNED_RECENT_PROJECTS`] entries.
/// Applied by [`Settings::sanitize_all`] and
/// [`Settings::set_pinned_recent_projects`]. De-duplication uses
/// plain [`PathBuf`] equality on the trimmed paths — no
/// canonicalisation or case-folding. The lossy conversion means a
/// non-UTF-8 path is stored with replacement characters; pinned
/// paths round-trip through JSON strings, so they are UTF-8 in
/// practice.
pub fn sanitize_pinned_recent_projects(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut sanitized: Vec<PathBuf> = Vec::new();
    for path in paths {
        let trimmed = path.to_string_lossy().trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        let trimmed = PathBuf::from(trimmed);
        if sanitized.contains(&trimmed) {
            continue;
        }
        sanitized.push(trimmed);
        if sanitized.len() >= MAX_PINNED_RECENT_PROJECTS {
            break;
        }
    }
    sanitized
}

/// Sanitize an MCP allowed-roots list (the `Vec<String>` twin of
/// `trimmed_option`, and of [`sanitize_pinned_recent_projects`]
/// without its cap): each entry is trimmed, blank/whitespace-only
/// entries are dropped, and duplicates are removed keeping the
/// first occurrence (order preserved). Applied by
/// [`Settings::sanitize_all`] and
/// [`Settings::set_mcp_allowed_roots`].
///
/// Existence is deliberately **not** checked: a root may not
/// exist on this host (yet, or any more), so loading must not
/// discard it — the lexical guard at use time (T1663) decides
/// whether a requested path is under an allowed root. No
/// canonicalisation or case-folding either: de-duplication is
/// plain `String` equality on the trimmed entries, matching
/// the string path fields (`whisper_model_path` and friends).
pub fn sanitize_mcp_allowed_roots(roots: Vec<String>) -> Vec<String> {
    let mut sanitized: Vec<String> = Vec::new();
    for root in roots {
        let trimmed = root.trim().to_string();
        if trimmed.is_empty() || sanitized.contains(&trimmed) {
            continue;
        }
        sanitized.push(trimmed);
    }
    sanitized
}

/// Clamp an export quality percent to `0..=` [`MAX_EXPORT_QUALITY`].
/// Takes `i64` so out-of-range values (`999`, `-1`) clamp instead of
/// overflowing the persisted `u8`.
pub fn clamp_export_quality(quality: i64) -> u8 {
    quality.clamp(0, i64::from(MAX_EXPORT_QUALITY)) as u8
}

/// Clamp an autosave interval to
/// [`MIN_AUTOSAVE_INTERVAL_SEC`]..=[`MAX_AUTOSAVE_INTERVAL_SEC`]
/// seconds (60..=1800). Takes `i64` (the [`clamp_export_quality`]
/// pattern) so out-of-range values (`0`, `-5`, `9999`) clamp
/// instead of overflowing the persisted `u64`; integers have no
/// non-finite case.
pub fn clamp_autosave_interval_sec(value: i64) -> u64 {
    value.clamp(
        MIN_AUTOSAVE_INTERVAL_SEC as i64,
        MAX_AUTOSAVE_INTERVAL_SEC as i64,
    ) as u64
}

/// `f64` twin of [`clamp_autosave_interval_sec`] for
/// deserialization (the [`clamp_window_width_f64`] pattern):
/// clamping in the wider type first means a huge-or-negative
/// JSON number (e.g. `1e30`, `-5`) clamps to the bounds instead
/// of failing the whole file or overflowing a `u64` cast.
/// Fractional JSON values truncate via the `as u64` cast.
/// Non-finite (reachable only programmatically — strict JSON
/// has no NaN/Infinity literals) ->
/// [`DEFAULT_AUTOSAVE_INTERVAL_SEC`], the window-size fall-back
/// pattern (see [`clamp_window_width`]).
fn clamp_autosave_interval_sec_f64(value: f64) -> u64 {
    if value.is_finite() {
        value.clamp(
            MIN_AUTOSAVE_INTERVAL_SEC as f64,
            MAX_AUTOSAVE_INTERVAL_SEC as f64,
        ) as u64
    } else {
        DEFAULT_AUTOSAVE_INTERVAL_SEC
    }
}

/// The stored autosave interval as a [`std::time::Duration`] for
/// the autosave scheduler (e.g. `autosave::AutosaveState`), the
/// pure display-free counterpart of
/// [`Settings::set_autosave_interval_sec`]: the stored
/// [`Settings::autosave_interval_sec`] is re-clamped via
/// [`clamp_autosave_interval_sec`] so a programmatically assigned
/// out-of-range value still yields an in-range duration. The
/// input is not mutated.
pub fn autosave_interval_duration(settings: &Settings) -> std::time::Duration {
    std::time::Duration::from_secs(clamp_autosave_interval_sec(
        i64::try_from(settings.autosave_interval_sec).unwrap_or(i64::MAX),
    ))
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

/// Normalize a default-audio-channels preset: trimmed,
/// case-insensitive, one of [`AUDIO_CHANNEL_PRESETS`]
/// (`"file"`/`"mono"`/`"stereo"`, the web `ChannelPreset` set —
/// see that const). Unlike [`normalize_export_format`] (unknown
/// -> the `"mp4"` default), an unknown/blank/`None` value ->
/// `None`, the stored system-default preference: this field is
/// optional (`Option<String>`, default `None`), so an
/// unrecognized value (including `"5.1"`, a clip format but not
/// an import preset) clears to system default rather than to a
/// preset the user did not pick. Applied by
/// [`Settings::sanitize_all`] and
/// [`Settings::set_default_audio_channels`].
pub fn normalize_default_audio_channels(preset: Option<&str>) -> Option<&'static str> {
    let normalized = preset?.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "file" => Some("file"),
        "mono" => Some("mono"),
        "stereo" => Some("stereo"),
        _ => None,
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

/// Clamp a persisted loudness target (T2928): `None` stays `None`
/// (unset — the downstream default, see
/// [`effective_loudness_target_lufs`]); a finite `Some(v)` clamps
/// to [`MIN_LOUDNESS_TARGET_LUFS`]..=[`MAX_LOUDNESS_TARGET_LUFS`]
/// (`-40..=-5` LUFS, mirroring `inspector::clamp_target_lufs`); a
/// non-finite `Some` -> `None`.
///
/// Documented choice (T2928): the bounds are *replicated* here and
/// applied in [`Settings::set_loudness_target_lufs`] /
/// [`Settings::sanitize_all`] (never stored raw for the inspector
/// seed to clamp), following this module's independence precedents
/// ([`MIN_LOUDNESS_TARGET_LUFS`] / [`MIN_RENDER_CACHE_MAX_BYTES`],
/// each pinned against its source const by test). The one
/// deliberate divergence from the inspector's scalar
/// `clamp_target_lufs` is non-finite handling: there it falls back
/// to `-14` because the inspector field is a plain `f64` with no
/// "unset" state, whereas here `None` already resolves to `-14`
/// downstream — mapping to `Some(-14)` instead would record a
/// preference the user never made. Strict JSON has no
/// NaN/Infinity literals, so non-finite is reachable only
/// programmatically; finite out-of-range JSON numbers parse into
/// `f64` without failing the file and clamp in `sanitize_all` on
/// the load path, so no `deserialize_with` is needed (unlike the
/// `u8`/`u64` fields, where overflow would fail the whole file).
pub fn clamp_loudness_target_lufs(value: Option<f64>) -> Option<f64> {
    value
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(MIN_LOUDNESS_TARGET_LUFS, MAX_LOUDNESS_TARGET_LUFS))
}

/// Effective loudness target in LUFS for seeding a
/// `LoudnessProps::target_lufs` (T2928): the stored
/// [`Settings::loudness_target_lufs`] when set, re-clamped exactly
/// as `inspector::clamp_target_lufs` would (`-40..=-5`, finite),
/// otherwise [`DEFAULT_LOUDNESS_TARGET_LUFS`] (`-14`) — for
/// `None` (unset) and for a programmatically assigned non-finite
/// `Some` alike. Pure: the input is not mutated, and re-clamping
/// covers values assigned directly, bypassing the setter /
/// [`Settings::sanitize_all`] (the
/// [`autosave_interval_duration`] / [`initial_window_size`]
/// re-clamp pattern). Integrator seed (STOP-reported app/inspector
/// hunk): `loudness.target_lufs =
/// effective_loudness_target_lufs(&settings)` at inspector seed
/// time, instead of the inspector's `-14` default, whenever a
/// preference is stored.
pub fn effective_loudness_target_lufs(settings: &Settings) -> f64 {
    match settings.loudness_target_lufs {
        Some(value) if value.is_finite() => {
            value.clamp(MIN_LOUDNESS_TARGET_LUFS, MAX_LOUDNESS_TARGET_LUFS)
        }
        _ => DEFAULT_LOUDNESS_TARGET_LUFS,
    }
}

/// Clamp a persisted split-edit (J/L-cut) length (T3073): `None`
/// stays `None` (unset — the downstream default, see
/// [`split_edit_frames_effective`]); `Some(v)` clamps to
/// [`MIN_SPLIT_EDIT_FRAMES`]..=[`MAX_SPLIT_EDIT_FRAMES`]
/// (`1..=300`, mirroring `timeline_ops::MIN_SPLIT_EDIT_FRAMES` /
/// `MAX_SPLIT_EDIT_FRAMES` and the web store clamp). Integers have
/// no non-finite case; the non-finite handling for JSON numbers
/// lives in [`clamp_split_edit_frames_f64`] (the load path).
pub fn clamp_split_edit_frames(value: Option<u16>) -> Option<u16> {
    value.map(|v| v.clamp(MIN_SPLIT_EDIT_FRAMES, MAX_SPLIT_EDIT_FRAMES))
}

/// `Option<f64>` twin of [`clamp_split_edit_frames`] for
/// deserialization (the [`clamp_autosave_interval_sec_f64`]
/// pattern): clamping in the wider type first means an
/// out-of-range JSON number (e.g. `0`, `-5`, `999`, `1e30`)
/// clamps to the bounds instead of failing the whole file as
/// corrupt or overflowing a `u16` cast. Fractional JSON values
/// truncate via the `as u16` cast. A non-finite value (reachable
/// only programmatically — strict JSON has no NaN/Infinity
/// literals) -> `None` (unset, hence the
/// [`DEFAULT_SPLIT_EDIT_FRAMES`] downstream default), mirroring
/// [`clamp_loudness_target_lufs`]' non-finite -> `None` choice.
fn clamp_split_edit_frames_f64(value: Option<f64>) -> Option<u16> {
    value
        .filter(|v| v.is_finite())
        .map(|v| {
            v.clamp(
                f64::from(MIN_SPLIT_EDIT_FRAMES),
                f64::from(MAX_SPLIT_EDIT_FRAMES),
            ) as u16
        })
}

/// Effective split-edit (J/L-cut) length in frames (T3073): the
/// stored [`Settings::split_edit_frames`] when set, re-clamped to
/// [`MIN_SPLIT_EDIT_FRAMES`]..=[`MAX_SPLIT_EDIT_FRAMES`]
/// (`1..=300`), otherwise [`DEFAULT_SPLIT_EDIT_FRAMES`] (`12`) —
/// for `None` (unset) alike. Pure: the input is not mutated, and
/// re-clamping covers values assigned directly, bypassing the
/// setter / [`Settings::sanitize_all`] (the
/// [`effective_loudness_target_lufs`] re-clamp pattern).
/// Integrator read (STOP-reported app.rs hunk):
/// `u32::from(split_edit_frames_effective(&settings))` at the
/// `apply_split_edit_cut` site, instead of the session-only
/// app field.
pub fn split_edit_frames_effective(settings: &Settings) -> u16 {
    clamp_split_edit_frames(settings.split_edit_frames).unwrap_or(DEFAULT_SPLIT_EDIT_FRAMES)
}

/// Sanitize a collaboration display name (T3118 / collab bounds
/// B3-2a): the stored form of [`Settings::collab_display_name`] and
/// the name `collab_connect` seeds the self participant with.
///
/// * every control character is dropped (`char::is_control`, not
///   kept as a space);
/// * whitespace (`char::is_whitespace`) runs — leading, trailing,
///   or internal — collapse to a single ASCII space and the result is
///   trimmed at both ends;
/// * the result is truncated to [`MAX_COLLAB_DISPLAY_NAME_CHARS`]
///   (40) `char`s via `chars().take(..)` (never byte slicing, so
///   multi-byte names cannot split mid-character), then trimmed
///   again in case the cut left a trailing space;
/// * a blank result stays `""` — unlike
///   [`crate::collab::sanitize_display_name`] this does not
///   substitute `"Unknown"`: the empty string is the honest "no name
///   chosen" stored state, and the app applies the `"Unknown"`
///   fallback only when seeding the session.
///
/// Pure and never panics on any `&str` (empty, control-only,
/// over-long, or multi-byte).
pub fn sanitize_collab_display_name(name: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in name.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    let truncated: String = out.chars().take(MAX_COLLAB_DISPLAY_NAME_CHARS).collect();
    truncated.trim_end().to_string()
}

/// Label of the settings window loudness combo's System-default
/// entry (T3007): `"System default"` (the T1755 translated key)
/// plus the downstream default built from
/// [`DEFAULT_LOUDNESS_TARGET_LUFS`], e.g. `"System default (-14
/// LUFS)"`. Built from the const (never a hardcoded `-14`) so the
/// label stays honest if the default ever moves. Shared by
/// [`loudness_target_combo_label`] and the combo's first entry in
/// `show_settings_window`.
fn loudness_system_default_label(translate: &dyn Fn(&str) -> String) -> String {
    format!(
        "{} ({:.0} LUFS)",
        translate("System default"),
        DEFAULT_LOUDNESS_TARGET_LUFS
    )
}

/// Closed-combo label for the settings window's loudness target
/// (T3007), honest about the stored representation rather than
/// only the effective value:
///
/// - `None` (untouched — no preference saved yet) ->
///   [`loudness_system_default_label`] (`"System default (-14
///   LUFS)"`): the `-14` is *followed*, not pinned.
/// - `Some(v)` finite matching a preset in
///   [`LOUDNESS_TARGET_PRESET_OPTIONS`] (compared after clamping
///   to [`MIN_LOUDNESS_TARGET_LUFS`]..=[`MAX_LOUDNESS_TARGET_LUFS`],
///   the [`effective_loudness_target_lufs`] re-clamp) -> that
///   preset's label via `translate`. In particular an explicit
///   `Some(-14.0)` reads `"-14 LUFS · streaming"`, **not** the
///   System-default label, even though both resolve to `-14`
///   downstream today: picking the streaming preset in the window
///   stores `Some(-14.0)` (explicit user intent pins the value;
///   the System-default entry is the way back to `None`), whereas
///   leaving the setting untouched keeps `None`. Prefer explicit
///   `Some` for user intent, except untouched.
/// - `Some(v)` finite non-preset -> `"{clamped:.1} LUFS (custom)"`
///   (raw literal, mirroring the inspector's
///   `loudness_target_label` custom fallback; there is no
///   persisted custom flag in [`Settings`] as there is in the
///   inspector's `LoudnessProps`, so custom is shown from the
///   value itself).
/// - `Some(non-finite)` (reachable only by direct assignment
///   bypassing the setter / [`Settings::sanitize_all`], which
///   clears it to `None` on load) -> the effective fallback value
///   with the same `(custom)` wording, `"-14.0 LUFS (custom)"`:
///   a stored `Some` never reads as the System-default label.
///
/// Pure: `settings` is not mutated, so a no-input frame leaves
/// even a programmatically assigned out-of-range/non-finite
/// stored value untouched (the window only writes through
/// [`Settings::set_loudness_target_lufs`] on an actual pick/drag).
pub fn loudness_target_combo_label(
    settings: &Settings,
    translate: &dyn Fn(&str) -> String,
) -> String {
    match settings.loudness_target_lufs {
        None => loudness_system_default_label(translate),
        Some(value) if value.is_finite() => {
            let clamped = value.clamp(MIN_LOUDNESS_TARGET_LUFS, MAX_LOUDNESS_TARGET_LUFS);
            match LOUDNESS_TARGET_PRESET_OPTIONS
                .iter()
                .find(|preset| preset.target_lufs == clamped)
            {
                Some(preset) => translate(preset.label),
                None => format!("{clamped:.1} LUFS (custom)"),
            }
        }
        Some(_) => format!("{:.1} LUFS (custom)", DEFAULT_LOUDNESS_TARGET_LUFS),
    }
}

/// Clamp a persisted window width to
/// [`MIN_WINDOW_WIDTH`]..=[`MAX_WINDOW_WIDTH`]; non-finite ->
/// [`DEFAULT_WINDOW_WIDTH`]. Unlike the voiceover countdown (where
/// non-finite -> `0.0`), a restored window size must always be
/// usable, so the fall-back is the default size, not a bound.
pub fn clamp_window_width(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_WIDTH)
    } else {
        DEFAULT_WINDOW_WIDTH
    }
}

/// Clamp a persisted window height to
/// [`MIN_WINDOW_HEIGHT`]..=[`MAX_WINDOW_HEIGHT`]; non-finite ->
/// [`DEFAULT_WINDOW_HEIGHT`] (see [`clamp_window_width`]).
pub fn clamp_window_height(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT)
    } else {
        DEFAULT_WINDOW_HEIGHT
    }
}

/// `f64` twin of [`clamp_window_width`] for deserialization:
/// clamping in the wider type first means a huge-but-finite JSON
/// number (e.g. `1e30`) clamps to [`MAX_WINDOW_WIDTH`] instead of
/// overflowing to infinity in an `f32` cast before the clamp could
/// see it. Non-finite -> [`DEFAULT_WINDOW_WIDTH`].
fn clamp_window_width_f64(value: f64) -> f32 {
    if value.is_finite() {
        value.clamp(f64::from(MIN_WINDOW_WIDTH), f64::from(MAX_WINDOW_WIDTH)) as f32
    } else {
        DEFAULT_WINDOW_WIDTH
    }
}

/// `f64` twin of [`clamp_window_height`] (see
/// [`clamp_window_width_f64`]).
fn clamp_window_height_f64(value: f64) -> f32 {
    if value.is_finite() {
        value.clamp(f64::from(MIN_WINDOW_HEIGHT), f64::from(MAX_WINDOW_HEIGHT)) as f32
    } else {
        DEFAULT_WINDOW_HEIGHT
    }
}

/// Clamp a render-cache size limit to
/// [`MIN_RENDER_CACHE_MAX_BYTES`]..=[`MAX_RENDER_CACHE_MAX_BYTES`].
/// Mirrors `render_cache_panel::clamp_limit_bytes` exactly: the
/// panel range is 512 MiB..=2 TiB (default 20 GiB), so `0` and
/// any sub-minimum value clamp *up* to the minimum rather than
/// meaning "unlimited" — the panel's eviction planner uses its
/// limit verbatim (see [`MIN_RENDER_CACHE_MAX_BYTES`]).
pub fn clamp_render_cache_max_bytes(bytes: u64) -> u64 {
    bytes.clamp(
        MIN_RENDER_CACHE_MAX_BYTES,
        MAX_RENDER_CACHE_MAX_BYTES,
    )
}

/// `f64` twin of [`clamp_render_cache_max_bytes`] for
/// deserialization (the [`clamp_window_width_f64`] pattern):
/// clamping in the wider type first means a huge-or-negative
/// JSON number (e.g. `1e30`, `-5`) clamps to the bounds instead
/// of failing the whole file or overflowing a `u64` cast.
/// Fractional JSON values truncate via the `as u64` cast.
/// Non-finite (reachable only programmatically — strict JSON
/// has no NaN/Infinity literals) -> [`DEFAULT_RENDER_CACHE_MAX_BYTES`].
fn clamp_render_cache_max_bytes_f64(value: f64) -> u64 {
    if value.is_finite() {
        value.clamp(
            MIN_RENDER_CACHE_MAX_BYTES as f64,
            MAX_RENDER_CACHE_MAX_BYTES as f64,
        ) as u64
    } else {
        DEFAULT_RENDER_CACHE_MAX_BYTES
    }
}

/// The stored render-cache size limit in decimal gigabytes
/// (`10^9` bytes, see [`RENDER_CACHE_BYTES_PER_GB`]) for the
/// settings window's DragValue: a pure display conversion of
/// [`Settings::render_cache_max_bytes`] (`bytes / 1e9`), with no
/// clamping — the stored value is clamped by
/// [`Settings::set_render_cache_max_bytes`] /
/// [`Settings::sanitize_all`], and this helper only mirrors
/// whatever is currently stored (so a programmatically assigned
/// out-of-range value reads back out-of-range until sanitized).
pub fn render_cache_max_gb(settings: &Settings) -> f64 {
    settings.render_cache_max_bytes as f64 / RENDER_CACHE_BYTES_PER_GB
}

/// Set the stored render-cache size limit from a decimal-GB
/// display value (the inverse of [`render_cache_max_gb`]):
/// clamped to the GB equivalents of
/// [`MIN_RENDER_CACHE_MAX_BYTES`]..=[`MAX_RENDER_CACHE_MAX_BYTES`],
/// converted with rounding (`gb * 1e9`, rounded to the nearest
/// byte so half-GB steps round-trip), then clamped again via
/// [`clamp_render_cache_max_bytes`] as belt-and-braces. A
/// finite `0`/negative value therefore lands on the minimum
/// (512 MiB), **not** on "unlimited" (see
/// [`MIN_RENDER_CACHE_MAX_BYTES`]), matching the panel's
/// `set_limit_gib(0)` -> minimum behavior. Non-finite (NaN /
/// ±Infinity, unreachable from the DragValue itself) ->
/// [`DEFAULT_RENDER_CACHE_MAX_BYTES`], the window-size
/// fall-back pattern (see [`clamp_window_width`]).
pub fn set_render_cache_max_gb(settings: &mut Settings, gb: f64) {
    if !gb.is_finite() {
        settings.render_cache_max_bytes = DEFAULT_RENDER_CACHE_MAX_BYTES;
        return;
    }
    let min_gb = MIN_RENDER_CACHE_MAX_BYTES as f64 / RENDER_CACHE_BYTES_PER_GB;
    let max_gb = MAX_RENDER_CACHE_MAX_BYTES as f64 / RENDER_CACHE_BYTES_PER_GB;
    let bytes = (gb.clamp(min_gb, max_gb) * RENDER_CACHE_BYTES_PER_GB).round() as u64;
    settings.render_cache_max_bytes = clamp_render_cache_max_bytes(bytes);
}

/// Whole-pixel initial width for [`initial_window_size`] (see its
/// docs for the sub-min -> default rule).
fn initial_window_width_px(value: f32) -> u32 {
    if !value.is_finite() || value < MIN_WINDOW_WIDTH {
        DEFAULT_WINDOW_WIDTH as u32
    } else {
        value.clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_WIDTH) as u32
    }
}

/// Whole-pixel initial height for [`initial_window_size`] (see its
/// docs for the sub-min -> default rule).
fn initial_window_height_px(value: f32) -> u32 {
    if !value.is_finite() || value < MIN_WINDOW_HEIGHT {
        DEFAULT_WINDOW_HEIGHT as u32
    } else {
        value.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT) as u32
    }
}

/// Whole-pixel `(width, height)` pair returned by
/// [`initial_window_size`].
pub type WindowSizePx = (u32, u32);

/// Initial window size, whole pixels, for the `app.rs` viewport
/// builders at startup (T1513 prep for the wiring in bundle 3B-2).
///
/// Each stored dimension (`window_width` / `window_height`, both
/// `f32` pixels) is sanitized independently, following this
/// module's existing per-dimension bounds ([`MIN_WINDOW_WIDTH`] /
/// [`MAX_WINDOW_WIDTH`] for width, [`MIN_WINDOW_HEIGHT`] /
/// [`MAX_WINDOW_HEIGHT`] for height — there is no single shared
/// minimum/maximum in this file):
///
/// - non-finite, `0`, or below that dimension's minimum -> that
///   dimension's default ([`DEFAULT_WINDOW_WIDTH`] / [`DEFAULT_WINDOW_HEIGHT`]),
///   so an unset stored `(0, 0)` yields `(1440, 900)` and each
///   dimension falls back on its own (a valid width survives a
///   `0` height, and vice versa);
/// - above that dimension's maximum -> clamped to the maximum;
/// - otherwise preserved, truncating any fractional pixel via the
///   `as u32` cast.
///
/// Deliberate divergence from the persistence sanitizers
/// [`clamp_window_width`] / [`clamp_window_height`] (used by
/// [`Settings::sanitize_all`] / [`Settings::set_window_size`]):
/// those map a finite sub-minimum value to the minimum bound,
/// whereas this startup helper maps unset/sub-minimum to the
/// default. Re-sanitizing here (rather than trusting the fields)
/// also covers values assigned programmatically, bypassing serde
/// and `sanitize_all`; the input is not mutated.
///
/// Both `app.rs` desktop viewport builders — `LaunchAttempt::options`
/// and `run_native_with_app` — call this (and
/// [`initial_window_maximized`]) with the loaded `Settings`, via
/// T2343's `window_size_from_settings` wrapper in `app.rs`, and pass
/// `with_inner_size([width as f32, height as f32])` /
/// `with_maximized(...)`. (`LaunchAttempt::options` loads the
/// settings file itself; `run_native_with_app` uses the app's
/// already-loaded settings.)
pub fn initial_window_size(settings: &Settings) -> WindowSizePx {
    (
        initial_window_width_px(settings.window_width),
        initial_window_height_px(settings.window_height),
    )
}

/// Initial maximized state for the `app.rs` viewport builders at
/// startup (T1513, bundle 3B-2): the stored
/// [`Settings::window_maximized`] field as-is (plain `bool`, no
/// sanitizing needed). See [`initial_window_size`] for the builder
/// wiring note.
pub fn initial_window_maximized(settings: &Settings) -> bool {
    settings.window_maximized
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

/// Serde `deserialize_with` for `window_width`: parse as `f64` and
/// clamp in that wider type (the `export_quality` widening pattern,
/// applied to floats), so JSON `999999` -> `7680.0` (and `0` ->
/// `640.0`) instead of failing the whole file or overflowing an
/// `f32` before the clamp. Missing field is handled by the
/// `default` attribute, not here.
fn deserialize_window_width<'de, D>(deserializer: D) -> Result<f32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = f64::deserialize(deserializer)?;
    Ok(clamp_window_width_f64(raw))
}

/// Serde `deserialize_with` for `window_height` (see
/// [`deserialize_window_width`]).
fn deserialize_window_height<'de, D>(deserializer: D) -> Result<f32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = f64::deserialize(deserializer)?;
    Ok(clamp_window_height_f64(raw))
}

/// Serde `deserialize_with` for `render_cache_max_bytes`: parse
/// as `f64` and clamp in that wider type, so JSON `0`/`-5` ->
/// [`MIN_RENDER_CACHE_MAX_BYTES`] and `1e30` ->
/// [`MAX_RENDER_CACHE_MAX_BYTES`] instead of failing the whole
/// file as corrupt or storing an out-of-range `u64` (the
/// `export_quality`/`window_width` widening pattern). Missing
/// field is handled by the `default` attribute, not here.
fn deserialize_render_cache_max_bytes<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = f64::deserialize(deserializer)?;
    Ok(clamp_render_cache_max_bytes_f64(raw))
}

/// Serde `deserialize_with` for `autosave_interval_sec`: parse
/// as `f64` and clamp in that wider type, so JSON `0`/`-5` ->
/// [`MIN_AUTOSAVE_INTERVAL_SEC`] and `1e30` ->
/// [`MAX_AUTOSAVE_INTERVAL_SEC`] instead of failing the whole
/// file as corrupt or storing an out-of-range `u64` (the
/// `render_cache_max_bytes` widening pattern). Missing field is
/// handled by the `default` attribute, not here.
fn deserialize_autosave_interval_sec<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = f64::deserialize(deserializer)?;
    Ok(clamp_autosave_interval_sec_f64(raw))
}

/// Serde `deserialize_with` for `split_edit_frames` (T3073): parse
/// as `Option<f64>` and clamp in that wider type, so JSON `null`
/// -> `None` (unset) and an out-of-range number (`0`, `-5`,
/// `999`, `1e30`) clamps to `1..=300` instead of failing the
/// whole file as corrupt (a plain `Option<u16>` field would
/// reject negatives outright and overflow-check larger values);
/// see [`clamp_split_edit_frames_f64`]. Missing field is handled
/// by the `default` attribute, not here.
fn deserialize_split_edit_frames<'de, D>(deserializer: D) -> Result<Option<u16>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<f64>::deserialize(deserializer)?;
    Ok(clamp_split_edit_frames_f64(raw))
}

/// Normalize a user/system locale string to a supported code:
/// case-insensitive, `_` treated as `-`, a bare/prefixed `zh` maps to
/// `"zh-CN"`, any other known base language (`fr-FR` -> `fr`) is used
/// as-is, and unknown/empty input falls back to [`DEFAULT_LANGUAGE`].
/// The T1707 exception: the [`SYSTEM_LANGUAGE`] sentinel
/// (`"system"`, any case / surrounding whitespace) is preserved
/// verbatim-canonical — it is a stored preference meaning "resolve
/// against the detected locale" (see [`effective_language`]), not a
/// locale (unlike T504's `i18n::normalize_locale`, which has no such
/// sentinel and maps `"system"` to `"en"`). This fn returns a
/// `&'static str` code and owns the settings-side `"en"` fallback via
/// [`DEFAULT_LANGUAGE`], unlike detection. Callers resolving an
/// actual locale must not feed the sentinel through as a detected
/// value — [`effective_language`] guards that case.
pub fn normalize_language(input: &str) -> &'static str {
    let normalized = input.trim().replace('_', "-");
    if normalized.is_empty() {
        return DEFAULT_LANGUAGE;
    }
    if normalized.eq_ignore_ascii_case(SYSTEM_LANGUAGE) {
        return SYSTEM_LANGUAGE;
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

/// Resolve the locale to actually use (T1707, migration 3.11.2):
/// when the stored [`Settings::language`] is the [`SYSTEM_LANGUAGE`]
/// sentinel (`"system"`, case-insensitive, surrounding whitespace
/// ignored) or empty/whitespace-only, `detected` is sanitized via
/// [`normalize_language`] (trim/`_`->`-`/case-insensitive, `zh*` ->
/// `"zh-CN"`, base-language match, unknown/empty ->
/// [`DEFAULT_LANGUAGE`]); otherwise the stored value, normalized the
/// same way (idempotent for a value that went through
/// [`Settings::sanitize_all`], and an `en` fallback for a
/// programmatically assigned unknown code). A `detected` of
/// `"system"` itself is not a locale and falls back to
/// [`DEFAULT_LANGUAGE`]. The input is not mutated; persisting the
/// resolved value is the caller's choice (normally it is not
/// persisted — only the sentinel/explicit choice is).
///
/// Integrator note: pass the detected locale from
/// `crate::i18n::default_language()` (cached OS detection) — the
/// same source as the missing-field default — so a `"system"`
/// preference tracks the OS locale at startup.
pub fn effective_language(settings: &Settings, detected: &str) -> String {
    let stored = settings.language.trim();
    if stored.is_empty() || stored.eq_ignore_ascii_case(SYSTEM_LANGUAGE) {
        let normalized = normalize_language(detected);
        if normalized == SYSTEM_LANGUAGE {
            DEFAULT_LANGUAGE.to_string()
        } else {
            normalized.to_string()
        }
    } else {
        normalize_language(stored).to_string()
    }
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

/// Backup location for a corrupt settings file at `path`: the suffix
/// [`CORRUPT_BACKUP_SUFFIX`] appended to the *full* file name, not
/// replacing its extension — `settings.json` ->
/// `settings.json.corrupt.bak` (same directory as `path`).
pub fn corrupt_backup_path(path: &Path) -> PathBuf {
    let mut backed_up = path.as_os_str().to_os_string();
    backed_up.push(CORRUPT_BACKUP_SUFFIX);
    PathBuf::from(backed_up)
}

/// Best-effort copy of the (presumably corrupt) settings file at
/// `path` to [`corrupt_backup_path`], overwriting any previous
/// backup. Returns `true` on success and `false` on any error
/// (missing/unreadable source, unwritable destination, ...);
/// never panics.
pub fn backup_corrupt_settings(path: &Path) -> bool {
    let backup_path = corrupt_backup_path(path);
    if std::fs::copy(path, &backup_path).is_ok() {
        return true;
    }
    // `fs::copy` overwrites on Unix but can refuse an existing
    // destination on Windows; if the source is still there, drop a
    // stale backup and retry once. A missing source leaves any
    // previous backup untouched.
    if std::fs::metadata(path).is_err() {
        return false;
    }
    let _ = std::fs::remove_file(&backup_path);
    std::fs::copy(path, &backup_path).is_ok()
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

/// Effective dark-theme flag (T1707, migration 3.11.2 general
/// prefs): `system_dark` when [`Settings::theme_auto`] is `true`,
/// otherwise the persisted manual [`Settings::theme_dark`]. Pure —
/// the input is not mutated and no OS query is made here; the caller
/// supplies the OS preference (this module has no system-theme
/// detector, mirroring [`effective_language`]'s caller-supplied
/// detected locale). With `theme_auto == false` (the default) this
/// is exactly today's behavior: `theme_dark` applies and
/// `system_dark` is ignored.
///
/// Integrator note: apply via
/// `apply_theme(ctx, effective_dark(&settings, system_dark))` —
/// e.g. in `app.rs` where `settings.theme_dark` is applied today —
/// so an auto preference actually tracks the OS; until then
/// `theme_auto` is a persisted preference plus the settings-window
/// control below.
pub fn effective_dark(settings: &Settings, system_dark: bool) -> bool {
    if settings.theme_auto {
        system_dark
    } else {
        settings.theme_dark
    }
}

/// Opacity of a floating scroll-bar handle at rest — neither
/// hovering the scroll area nor the bar (egui 0.29.1
/// `ScrollStyle::dormant_handle_opacity`, vendored
/// `egui-0.29.1/src/style.rs:508`). The egui floating default is
/// `0.0` (`style.rs:587`), so handles are invisible until hovered
/// (audit finding 7). `0.6` keeps a faint handle discoverable at
/// rest on both themes.
pub const SCROLLBAR_DORMANT_HANDLE_OPACITY: f32 = 0.6;

/// Opacity of a floating scroll-bar handle while the bar itself is
/// hovered/dragged (egui 0.29.1 `interact_handle_opacity` —
/// `style.rs:522`; there is no `hovered_handle_opacity` field in
/// 0.29.1. `containers/scroll_area.rs:1174-1175` selects it on
/// `response.hovered() || response.dragged()`). `1.0` is the
/// floating preset's inherited `solid()` value (`style.rs:551`),
/// pinned explicitly (the `thin()` preset would lower it to `0.6`
/// at `style.rs:571`).
pub const SCROLLBAR_INTERACT_HANDLE_OPACITY: f32 = 1.0;

/// Scroll-bar width at its widest — the expanded-on-hover width for
/// floating bars (egui 0.29.1 `ScrollStyle::bar_width`,
/// `style.rs:454`). `10.0` matches both the `floating()`
/// (`style.rs:583`) and `thin()` (`style.rs:559`) presets, so
/// pinning it changes no layout while making the 8–10 range
/// explicit instead of inherited.
pub const SCROLLBAR_BAR_WIDTH: f32 = 10.0;

/// Minimum scroll-handle length (egui 0.29.1
/// `ScrollStyle::handle_min_length`, `style.rs:457`; enforced at
/// `containers/scroll_area.rs:1140-1150`). `12.0` is egui's own
/// `solid()` default (`style.rs:537`), pinned explicitly.
pub const SCROLLBAR_HANDLE_MIN_LENGTH: f32 = 12.0;

/// Apply the persisted theme to an egui context. Call once at startup
/// (with the loaded [`Settings::theme_dark`]) and whenever the theme
/// toggle changes; [`render_settings_window`] also applies it every
/// frame it is shown (manual theme only — see `effective_dark`).
///
/// Scroll bars (audit finding 7, T2236): after swapping visuals,
/// the same scroll style is pinned on BOTH the dark and light
/// styles, so a later theme/OS switch cannot resurrect the
/// invisible-at-rest floating default in either mode. In egui
/// 0.29.1 the scroll style lives at `Style.spacing.scroll`
/// (`Spacing::scroll`, vendored `style.rs:413`; `ScrollStyle`
/// fields at `style.rs:443-523`) — there is no `visuals.scroll_bar`.
/// `Context::all_styles_mut` (`context.rs:1814-1819`) is used
/// rather than `style_mut` (`context.rs:1790-1792`), which would
/// mutate only the currently active theme's style
/// (`memory/mod.rs:353-358`); `all_styles_mut` covers both. This
/// survives theme toggles because `set_visuals` replaces only
/// `style.visuals` (`context.rs:1881-1883`), never the spacing.
///
/// Deliberately untouched (audit finding 8, conservative scope):
/// `spacing.item_spacing` / `button_padding` / `interact_size`
/// stay at the egui defaults `(8, 3)` / `(4, 1)` / `(40, 18)`
/// (`style.rs:1241-1246`) — changing them globally would
/// re-layout every panel and test, so no spacing redesign is made
/// here — and the floating-bar geometry (`floating`,
/// `floating_width`, `floating_allocated_width`,
/// `dormant_background_opacity`) keeps its egui floating defaults,
/// so no allocated gutter is added and no `ScrollArea` content
/// shrinks; only the four pinned opacity/width fields above
/// change. Status text colours (audit finding 4, settings-owned
/// part) are call-site literals in the render modules, not owned
/// by `apply_theme`, so they are not addressed here.
pub fn apply_theme(ctx: &egui::Context, theme_dark: bool) {
    ctx.set_visuals(if theme_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    });
    ctx.all_styles_mut(|style| {
        let scroll = &mut style.spacing.scroll;
        scroll.dormant_handle_opacity = SCROLLBAR_DORMANT_HANDLE_OPACITY;
        scroll.interact_handle_opacity = SCROLLBAR_INTERACT_HANDLE_OPACITY;
        scroll.bar_width = SCROLLBAR_BAR_WIDTH;
        scroll.handle_min_length = SCROLLBAR_HANDLE_MIN_LENGTH;
    });
}

/// Settings-window tab names in display order (T1991, AUDIT
/// §3.11.1: the window was a single column with no tabs).
///
/// Grouping of the section headings actually found in
/// `show_settings_window`'s render code:
///
/// - the unnamed top block (Language combo, Theme Auto/Dark,
///   Automatically save projects + autosave interval) and the
///   T3073 `"Editing"` heading (split-edit frames) -> `"General"`
/// - `"Voiceover"` and `"Loudness"` -> `"Audio"` (voiceover
///   device, audio output device + enumerated summary, default
///   audio channels, voiceover countdown, mute-while-recording,
///   plus the T3007 loudness-target preset/custom rows)
/// - `"Export"` -> `"Export"` (quality, format, last folders)
/// - `"Whisper"` -> `"AI"` (model / language / CLI paths)
/// - `"MCP"`, `"Render cache"`, and `"Window"` -> `"System"`
///   (MCP allowed roots, render-cache settings, display-only
///   window size/maximized)
///
/// Integration note (deferred render wiring): `show_settings_window`
/// renders every group sequentially inside one `egui::Window`
/// closure capturing `&mut Settings`, with no per-group helper.
/// Guarding each block with `if current_tab == ..` and
/// reindenting it would touch ~400 lines, over the T1991
/// 150-line threshold, so the render change is deliberately not
/// made here. The planned wiring is: read the selected tab as a
/// `usize` temp value (`ctx.data_mut(|d| d.get_temp::<usize>(
/// egui::Id::new("openeditor.settings.tab")))`, default `0`,
/// via the `about.rs` (T1757) `insert_temp`/`get_temp` pattern;
/// render a `selectable_label` row over this const at the top
/// of the window and write the index back with `insert_temp`;
/// then guard each group block above with
/// `tab_for_group_title(<heading>) == current_tab`. The guard
/// reads only the copied `usize`, so it does not change the
/// closure's mutable borrow of `settings`.
pub const SETTINGS_TABS: &[&str] = &["General", "Audio", "Export", "AI", "System"];

/// Index into [`SETTINGS_TABS`] for an existing settings section
/// heading (T1991) — see that const for the heading-to-tab
/// grouping. Pure: surrounding whitespace is trimmed, and the
/// tab names themselves map to their own index.
///
/// Unknown or empty titles map to `0` (`"General"`), matching
/// the default tab (including the unnamed Language/Theme/
/// Autosave top block, which has no heading string of its own),
/// so an unrecognized group renders on the default tab rather
/// than disappearing; the returned index is therefore always
/// `< SETTINGS_TABS.len()`.
pub fn tab_for_group_title(title: &str) -> usize {
    match title.trim() {
        "Audio" | "Voiceover" | "Loudness" => 1,
        "Export" => 2,
        "AI" | "Whisper" => 3,
        "System" | "MCP" | "Render cache" | "Window" | "Fonts" => 4,
        // T3073: the Editing heading renders in the General tab
        // block below (the `_ => 0` default would land it there
        // too; spelled out so the grouping stays greppable).
        "Editing" | "General" => 0,
        _ => 0,
    }
}

/// egui temp-data id under which the selected settings tab index
/// (`usize` into [`SETTINGS_TABS`]) is kept (T2068, enabling the
/// deferred T1991 render wiring — see [`SETTINGS_TABS`]). Temp data
/// is session-only (never persisted to disk). Mirrors the
/// `about.rs` (T1757) crash-bundle status id
/// (`CRASH_BUNDLE_STATUS_ID`, there a private const handed to
/// `egui::Id::new(..)` at each `insert_temp`/`get_temp` site); here
/// the id string is `pub` so the deferred render wiring and tests
/// can name the same key instead of duplicating the literal.
pub const SETTINGS_TAB_TEMP_ID_STR: &str = "openeditor.settings.tab";

/// Clamp a settings tab index to `< SETTINGS_TABS.len()`
/// (`0..=SETTINGS_TABS.len() - 1`; `saturating_sub` keeps `0` even
/// if the tab list were ever empty). Shared by
/// [`settings_current_tab`], [`set_settings_current_tab`], and
/// [`settings_current_tab_title`] so a stored or supplied
/// out-of-range index can never index past [`SETTINGS_TABS`].
fn clamp_settings_tab_index(index: usize) -> usize {
    index.min(SETTINGS_TABS.len().saturating_sub(1))
}

/// Currently selected settings tab: the `usize` stored under
/// [`SETTINGS_TAB_TEMP_ID_STR`] in egui temp data (T2068), or `0`
/// (`"General"`, the [`tab_for_group_title`] default) when nothing
/// has been stored yet. The result is clamped to
/// `< SETTINGS_TABS.len()`, so even a raw out-of-range temp value
/// written by other code cannot be returned. Reads via
/// `ctx.data(|data| data.get_temp::<usize>(..))`, mirroring the
/// `about.rs` (T1757) `get_temp` pattern.
pub fn settings_current_tab(ctx: &egui::Context) -> usize {
    let stored = ctx
        .data(|data| data.get_temp::<usize>(egui::Id::new(SETTINGS_TAB_TEMP_ID_STR)));
    clamp_settings_tab_index(stored.unwrap_or(0))
}

/// Select a settings tab: clamp `index` to `< SETTINGS_TABS.len()`
/// (see `clamp_settings_tab_index`) and store it under
/// [`SETTINGS_TAB_TEMP_ID_STR`] in egui temp data for
/// [`settings_current_tab`] (and the deferred T1991 render wiring)
/// to read. Writes via
/// `ctx.data_mut(|data| data.insert_temp(.., clamped))`, mirroring
/// the `about.rs` (T1757) `insert_temp` pattern.
pub fn set_settings_current_tab(ctx: &egui::Context, index: usize) {
    let clamped = clamp_settings_tab_index(index);
    ctx.data_mut(|data| {
        data.insert_temp(egui::Id::new(SETTINGS_TAB_TEMP_ID_STR), clamped);
    });
}

/// Reset the selected settings tab to the default (`0`, `"General"`):
/// equivalent to `set_settings_current_tab(ctx, 0)` (T2117). This
/// affects only the session-only tab state kept in egui temp data
/// (see [`SETTINGS_TAB_TEMP_ID_STR`] / [`settings_current_tab`]);
/// persisted [`Settings`] values are untouched — resetting the tab
/// does not revert, clear, or save any setting.
pub fn reset_settings_current_tab(ctx: &egui::Context) {
    set_settings_current_tab(ctx, 0);
}

/// egui temp-data id under which the System tab's "Install font…"
/// button latches its request (`bool`, T2323, MIGRATION 3.17.5
/// remainder) — the action channel for a button that needs a file
/// dialog: [`show_settings_window`] returns only the `changed`
/// bool, and this window opens no dialogs itself (app-side picker
/// hosting, mirroring the captions/LUT pattern), so the button
/// latches here and the app shell consumes it via
/// [`take_install_font_requested`] in the same frame and runs its
/// picker. Session-only temp data, like
/// [`SETTINGS_TAB_TEMP_ID_STR`].
pub const SETTINGS_INSTALL_FONT_TEMP_ID_STR: &str = "openeditor.settings.install_font_requested";

/// Latch an "Install font…" request (see
/// [`SETTINGS_INSTALL_FONT_TEMP_ID_STR`]): writes `true` via
/// `ctx.data_mut(|data| data.insert_temp(.., true))`.
pub fn request_install_font(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        data.insert_temp(egui::Id::new(SETTINGS_INSTALL_FONT_TEMP_ID_STR), true);
    });
}

/// Consume a latched "Install font…" request: returns the stored
/// flag (default `false`) and clears it back to `false`, so one
/// click yields exactly one `true` for the app shell's picker.
pub fn take_install_font_requested(ctx: &egui::Context) -> bool {
    let requested = ctx
        .data(|data| {
            data.get_temp::<bool>(egui::Id::new(SETTINGS_INSTALL_FONT_TEMP_ID_STR))
        })
        .unwrap_or(false);
    if requested {
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new(SETTINGS_INSTALL_FONT_TEMP_ID_STR), false);
        });
    }
    requested
}

/// egui temp-data id under which the System tab's render-cache
/// directory "Browse…" button latches its request (`bool`, T2448,
/// gap T2316 3.11.6 note: the directory was a bare `TextEdit` while
/// the web build has a folder picker) — the action channel for a
/// button that needs a folder dialog, mirroring
/// [`SETTINGS_INSTALL_FONT_TEMP_ID_STR`] (T2323):
/// [`show_settings_window`] returns only the `changed` bool, and
/// this window opens no dialogs itself (app-side picker hosting,
/// mirroring the captions/LUT pattern), so the button latches
/// here and the app shell consumes it via
/// [`take_pick_cache_dir_requested`] in the same frame and runs
/// its picker. Session-only temp data, like
/// [`SETTINGS_TAB_TEMP_ID_STR`].
#[cfg_attr(target_os = "android", allow(dead_code))] // picker stub there
pub const SETTINGS_PICK_CACHE_DIR_TEMP_ID_STR: &str =
    "openeditor.settings.pick_cache_dir_requested";

/// Latch a render-cache directory "Browse…" request (see
/// [`SETTINGS_PICK_CACHE_DIR_TEMP_ID_STR`]): writes `true` via
/// `ctx.data_mut(|data| data.insert_temp(.., true))`.
#[cfg_attr(target_os = "android", allow(dead_code))] // picker stub there
pub fn request_pick_cache_dir(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        data.insert_temp(egui::Id::new(SETTINGS_PICK_CACHE_DIR_TEMP_ID_STR), true);
    });
}

/// Consume a latched "Browse…" request: returns the stored flag
/// (default `false`) and clears it back to `false`, so one click
/// yields exactly one `true` for the app shell's picker.
#[cfg_attr(target_os = "android", allow(dead_code))] // picker stub there
pub fn take_pick_cache_dir_requested(ctx: &egui::Context) -> bool {
    let requested = ctx
        .data(|data| {
            data.get_temp::<bool>(egui::Id::new(SETTINGS_PICK_CACHE_DIR_TEMP_ID_STR))
        })
        .unwrap_or(false);
    if requested {
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new(SETTINGS_PICK_CACHE_DIR_TEMP_ID_STR), false);
        });
    }
    requested
}

/// Pure core of the app-side render-cache picker apply (T2448):
/// maps a `project_io::pick_folder` result to the string the
/// caller hands to [`Settings::set_render_cache_dir`].
///
/// `None` (cancelled dialog) -> `None`, meaning *keep* the
/// current `render_cache_dir` untouched — the caller must only
/// call the setter on `Some`, since the setter maps `None` to "no
/// override" and would clear a stored directory. `Some(p)`
/// -> `Some(p.to_string_lossy().into_owned())`; the setter then
/// trims (blank -> `None`), matching the `TextEdit` row's path.
#[cfg_attr(target_os = "android", allow(dead_code))] // picker stub there
pub fn cache_dir_from_pick(picked: Option<PathBuf>) -> Option<String> {
    picked.map(|path| path.to_string_lossy().into_owned())
}

/// Title of the settings tab at `index` in [`SETTINGS_TABS`]
/// (T2168), or `None` when `index` is out of range
/// (`index >= SETTINGS_TABS.len()`). Unlike
/// [`settings_current_tab_title`], this accessor does not clamp:
/// callers that need the current tab's title always get `Some`
/// from that helper, while this one lets other callers tell an
/// invalid index apart from a valid tab.
pub fn settings_tab_title_at(index: usize) -> Option<&'static str> {
    SETTINGS_TABS.get(index).copied()
}

/// Title of the currently selected settings tab (T2168): the
/// [`SETTINGS_TABS`] entry at [`settings_current_tab`]'s index.
/// That index is already clamped to `< SETTINGS_TABS.len()` (and
/// re-clamped here via `clamp_settings_tab_index`, idempotently),
/// so the lookup normally yields `Some`; the documented fallback
/// is `"General"` (tab `0`, the [`tab_for_group_title`] default)
/// if the clamped index somehow has no entry — e.g. if
/// [`SETTINGS_TABS`] were ever empty. Note an out-of-range stored
/// index clamps to the *last* tab (`"System"`), not to this
/// fallback: the fallback only covers the no-entry case, so this
/// helper always returns a `&'static str` title.
pub fn settings_current_tab_title(ctx: &egui::Context) -> &'static str {
    let index = clamp_settings_tab_index(settings_current_tab(ctx));
    settings_tab_title_at(index).unwrap_or("General")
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
    // (and the toggle below) takes effect immediately. When
    // `theme_auto` (T1707) is on the manual value must not be forced
    // here: the integrator-applied effective visuals (via
    // `effective_dark`, see that fn) stand — this window has no
    // system-dark source of its own. `theme_auto == false` (the
    // default) keeps the previous behavior exactly.
    if !settings.theme_auto {
        apply_theme(ctx, settings.theme_dark);
    }
    let before = settings.clone();

    let mut window = egui::Window::new(translate("Settings")).id(egui::Id::new("openeditor.settings")).default_width(320.0);
    if let Some(open) = open {
        window = window.open(open);
    }
    let _response = window.show(ctx, |ui| {
        // Settings tabs: index copied to a local before the
        // groups render, so the guards below read only that
        // copy. Mapping: General 0 unnamed top block + Editing, Audio 1
        // Voiceover, Export 2, AI 3 Whisper, System 4 MCP plus
        // Render cache plus Window.
        ui.horizontal(|ui| {
            for (i, name) in SETTINGS_TABS.iter().copied().enumerate() {
                if ui.selectable_label(settings_current_tab(ctx) == i, translate(name)).clicked() {
                    set_settings_current_tab(ctx, i);
                }
            }
        });
        let current_tab = settings_current_tab(ctx);
        ui.separator();
        // Tab 0 General: the unnamed top block.
        if current_tab == 0 {
            // Language combo: autonyms are shown untranslated by design,
            // so each entry stays readable in its own language.
            let selected_text = settings.language_name().to_owned();
            egui::ComboBox::from_label(translate("Language"))
                .selected_text(selected_text)
                .show_ui(ui, |ui| {
                    // T1707: the follow-system sentinel first. It is not
                    // a shipped locale (`LANGUAGES`/`i18n::LOCALES` stay
                    // the six real locales); `effective_language`
                    // resolves it against the detected locale at startup.
                    ui.selectable_value(
                        &mut settings.language,
                        SYSTEM_LANGUAGE.to_string(),
                        translate("System"),
                    );
                    for (code, name) in LANGUAGES {
                        ui.selectable_value(&mut settings.language, (*code).to_string(), *name);
                    }
                });

            ui.separator();
            ui.label(translate("Theme"));
            // T1707: Auto next to Dark. While auto is on the manual
            // choice is meaningless (the effective theme comes from the
            // OS via `effective_dark`), so Dark is disabled — the
            // `add_enabled(false, …)` pattern (`voiceover.rs` Checkbox
            // row) driven by `!theme_auto` — but its stored value is
            // preserved so turning auto off restores it.
            ui.horizontal(|ui| {
                ui.checkbox(&mut settings.theme_auto, translate("Auto"));
                ui.add_enabled(
                    !settings.theme_auto,
                    egui::Checkbox::new(&mut settings.theme_dark, translate("Dark")),
                );
            });
            // Auto theme (T2223): the app shell resolves the effective
            // value via `effective_dark(settings, system_dark_cached)`
            // (system value probed once at startup), so no honesty note
            // is needed here — Auto tracks the OS appearance, Dark is
            // the manual override when Auto is off.

            ui.separator();
            ui.checkbox(
                &mut settings.autosave,
                translate("Automatically save projects"),
            );

            // Autosave interval (T1755): seconds DragValue bound
            // directly to the Settings field, next to the autosave
            // checkbox above. Range note: the widget range is the
            // setter clamp (`set_autosave_interval_sec`,
            // 60..=1800s = the web 1..30-minute clamp), so the direct
            // binding stays inside the clamp the way the export
            // quality DragValue below does. Shown even while autosave
            // is off so the stored interval is visible (and editable)
            // for when it is re-enabled; a no-input frame leaves it
            // untouched.
            ui.horizontal(|ui| {
                ui.label(translate("Autosave interval (s)"));
                ui.add(
                    egui::DragValue::new(&mut settings.autosave_interval_sec)
                        .range(MIN_AUTOSAVE_INTERVAL_SEC..=MAX_AUTOSAVE_INTERVAL_SEC)
                        .suffix(" s"),
                );
            });

            // --- Editing (T3073, persisting the T3031 D4
            // session-only split-edit length) ---
            ui.separator();
            ui.label(translate("Editing"));

            // Split-edit DragValue, T3007 loudness custom-row
            // pattern: seeded from `split_edit_frames_effective`
            // (so untouched `None` *displays* the `12` it resolves
            // to) but pushed back as `Some(..)` through
            // `set_split_edit_frames` only when
            // `response.changed()` — a no-input frame never
            // rewrites untouched `None` (or an unsanitized raw
            // value) into `Some(12)`, and the clone-compare
            // `changed` below (`*settings != before`) makes the
            // app.rs wrapper persist an actual edit via `save()`.
            // The widget range is the setter clamp
            // (`MIN..=MAX_SPLIT_EDIT_FRAMES`, `1..=300`).
            let mut split_edit_draft = split_edit_frames_effective(settings);
            ui.horizontal(|ui| {
                ui.label(translate("Split edit frames"));
                let response = ui.add(
                    egui::DragValue::new(&mut split_edit_draft)
                        .range(MIN_SPLIT_EDIT_FRAMES..=MAX_SPLIT_EDIT_FRAMES),
                );
                if response.changed() {
                    settings.set_split_edit_frames(Some(split_edit_draft));
                }
            });
        }

        // Tab 2 Export: the Export heading block.
        if current_tab == 2 {
            // --- Export (T1202) ---
            ui.separator();
            ui.label(translate("Export"));

            // `export_quality` is a persisted `u8` percent (0..=100),
            // not an enum with discrete values, so it gets a DragValue
            // rather than a selectable-value combo (there are no presets
            // to select); the widget range keeps the direct field
            // binding inside the setter clamp (`set_export_quality`).
            ui.horizontal(|ui| {
                ui.label(translate("Export quality"));
                ui.add(
                    egui::DragValue::new(&mut settings.export_quality)
                        .range(0..=MAX_EXPORT_QUALITY)
                        .suffix("%"),
                );
            });

            // `export_format` is a String preference validated against
            // EXPORT_FORMATS (mp4/mov/mkv/webm), but the engine only
            // supports Mp4/Mkv today, so the combo offers only
            // `export_format_options()`. A stored mov/webm value still
            // shows as the current selection (`selected_text` below) —
            // it just is not an offered option until the engine
            // supports it; a small muted suffix note then flags that
            // the stored format is unsupported (the stored value itself
            // is left unchanged).
            let selected_format = settings.export_format.clone();
            ui.horizontal(|ui| {
                egui::ComboBox::from_label(translate("Export format"))
                    .selected_text(selected_format)
                    .show_ui(ui, |ui| {
                        for format in export_format_options() {
                            ui.selectable_value(
                                &mut settings.export_format,
                                format.to_string(),
                                format,
                            );
                        }
                    });
                if !stored_format_supported(&settings.export_format) {
                    ui.label(
                        egui::RichText::new(translate(
                            "Stored format not supported by native engine (mp4/mkv only)",
                        ))
                        .small()
                        .weak(),
                    );
                }
            });

            // Display-only: `last_export_dir` is written by the export
            // dialog's Browse flow, not typed here. Seeding that picker
            // from (and writing back to) this field is app.rs/export
            // wiring, out of scope for this window — hence no picker or
            // editable control here. Same for `last_open_dir` (written
            // by the open dialog flow).
            ui.label(format!(
                "{}: {}",
                translate("Last export folder"),
                match settings.last_export_dir.as_deref() {
                    Some(dir) => dir.to_string(),
                    None => translate("None"),
                }
            ))
            .on_hover_text(translate("Chosen in the export dialog"));
            ui.label(format!(
                "{}: {}",
                translate("Last open folder"),
                match settings.last_open_dir.as_deref() {
                    Some(dir) => dir.to_string(),
                    None => translate("None"),
                }
            ))
            .on_hover_text(translate("Chosen in the open dialog"));
        }

        // Tab 1 Audio: the Voiceover heading block.
        if current_tab == 1 {
            // --- Voiceover (T1202) ---
            ui.separator();
            ui.label(translate("Voiceover"));

            // Display-only: the recording device is chosen in the
            // voiceover panel (its own `state.device_name`), not edited
            // here; `None` means the system default microphone (see the
            // field docs).
            ui.label(format!(
                "{}: {}",
                translate("Voiceover device"),
                match settings.voiceover_device.as_deref() {
                    Some(device) => device.to_string(),
                    None => translate("System default"),
                }
            ))
            .on_hover_text(translate("Chosen in the Voiceover panel"));

            // Audio output (T1755 display row; T2303 MIGRATION
            // 3.9.5 picker): combo over
            // `audio_preview::enumerate_output_devices()` plus the
            // `None` system-default entry, mirroring the channels
            // combo below. The draft is a local copy pushed back
            // through `set_audio_output_device` only on change
            // (setter trims blank -> `None`), so a no-input frame
            // leaves the stored value untouched — including a
            // remembered device that is currently unplugged (not
            // enumerated): it still shows as the current selection
            // and is kept verbatim until the user picks another.
            // Persisting needs no work here: the window's
            // snapshot-compare reports the mutation as changed and
            // the app saves (the `render_settings_window` contract);
            // the app threads the stored device into every
            // preview-audio load (`audio_device_for_settings`), so
            // the choice applies from the next load. Enumeration
            // runs once per frame while this tab is open — a
            // settings-window-only cost shared with the summary
            // label below (it never panics; no host/devices yields
            // an empty list and "No output devices").
            let output_devices = crate::audio_preview::enumerate_output_devices();
            let selected_device = match settings.audio_output_device.as_deref() {
                None => translate("System default"),
                Some(device) => device.to_string(),
            };
            let mut device_draft = settings.audio_output_device.clone();
            egui::ComboBox::from_label(translate("Audio output device"))
                .selected_text(selected_device)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut device_draft,
                        None,
                        translate("System default"),
                    );
                    for device in &output_devices {
                        let label = if device.is_default {
                            format!("{} ({})", device.name, translate("System default"))
                        } else {
                            device.name.clone()
                        };
                        ui.selectable_value(
                            &mut device_draft,
                            Some(device.name.clone()),
                            label,
                        );
                    }
                });
            if device_draft != settings.audio_output_device {
                settings.set_audio_output_device(device_draft);
            }
            ui.label(crate::audio_preview::output_device_summary(&output_devices));

            // Default audio channels (T1755): combo over
            // AUDIO_CHANNEL_PRESETS plus the `None` system-default
            // entry (the web "Default audio channels" select offers
            // the same presets — see that const). A stored unknown
            // value (programmatic assignment bypassing sanitize)
            // still shows as the current selection, like the export
            // format combo above; sanitize/setter clear it to `None`.
            let selected_channels = match settings.default_audio_channels.as_deref() {
                None => translate("System default"),
                Some("file") => translate("Use file"),
                Some("mono") => translate("Mono"),
                Some("stereo") => translate("Stereo"),
                Some(other) => other.to_string(),
            };
            egui::ComboBox::from_label(translate("Default audio channels"))
                .selected_text(selected_channels)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut settings.default_audio_channels,
                        None,
                        translate("System default"),
                    );
                    for preset in AUDIO_CHANNEL_PRESETS {
                        let label = match *preset {
                            "file" => translate("Use file"),
                            "mono" => translate("Mono"),
                            _ => translate("Stereo"),
                        };
                        ui.selectable_value(
                            &mut settings.default_audio_channels,
                            Some((*preset).to_string()),
                            label,
                        );
                    }
                });

            // Countdown DragValue bound directly to the Settings field.
            // Range note: the T1202 task text said 0..=10, but the
            // field's own clamp — MAX_VOICEOVER_COUNTDOWN_SEC (5.0),
            // applied by `sanitize_all`/`set_voiceover_countdown_sec`
            // and mirroring `voiceover::MAX_PRE_ROLL_SECONDS` — caps
            // persisted values at 5.0, so the widget uses that bound
            // instead of offering values that would silently clamp on
            // reload.
            ui.horizontal(|ui| {
                ui.label(translate("Voiceover countdown (s)"));
                ui.add(
                    egui::DragValue::new(&mut settings.voiceover_countdown_sec)
                        .range(0.0..=MAX_VOICEOVER_COUNTDOWN_SEC)
                        .speed(0.1),
                );
            });

            ui.checkbox(
                &mut settings.voiceover_muted_while_recording,
                translate("Mute playback while recording"),
            );

            // --- Loudness target (T3007, persisting the T2928
            // `loudness_target_lufs` field + effective helper) ---
            ui.separator();
            ui.label(translate("Loudness"));

            // Preset combo, audio-output-device draft pattern above:
            // a local `Option<f64>` draft seeded from the field is
            // pushed through `set_loudness_target_lufs` only when a
            // pick actually moves it, so a no-input frame leaves the
            // stored value untouched (including `None`, and any
            // programmatically assigned out-of-range value the
            // sanitizer has not cleaned yet). Entries: the
            // System-default entry stores `None` (untouched — the
            // `-14` downstream default is followed, honestly
            // labelled by `loudness_system_default_label`); each
            // preset in LOUDNESS_TARGET_PRESET_OPTIONS stores
            // `Some(target)`. Choosing the `-14` streaming preset
            // therefore stores `Some(-14.0)`: explicit user intent
            // pins the value (and would survive a future default
            // change), distinct from untouched `None` — prefer
            // explicit `Some` for user intent, except untouched;
            // the System-default entry is the way back to `None`
            // (see `loudness_target_combo_label`). There is no
            // `"Custom…"` combo entry: `Settings` has no persisted
            // custom flag like the inspector's
            // `LoudnessProps::custom_target`, so a non-preset
            // stored value shows as `(custom)` from the value
            // itself and is edited by the DragValue below.
            let selected_loudness = loudness_target_combo_label(settings, translate);
            let mut loudness_draft = settings.loudness_target_lufs;
            egui::ComboBox::from_label(translate("Loudness target"))
                .selected_text(selected_loudness)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut loudness_draft,
                        None,
                        loudness_system_default_label(translate),
                    );
                    for preset in LOUDNESS_TARGET_PRESET_OPTIONS {
                        ui.selectable_value(
                            &mut loudness_draft,
                            Some(preset.target_lufs),
                            translate(preset.label),
                        );
                    }
                });
            if loudness_draft != settings.loudness_target_lufs {
                settings.set_loudness_target_lufs(loudness_draft);
            }

            // Custom DragValue, render-cache GB-row pattern above:
            // seeded from `effective_loudness_target_lufs` (so
            // `None` displays the `-14` it resolves to) but pushed
            // back as `Some(clamped)` through the setter only when
            // `response.changed()` — a no-input frame never rewrites
            // untouched `None` (or an unsanitized raw value) into
            // `Some(-14.0)`. The widget range is the setter clamp
            // (`MIN..=MAX_LOUDNESS_TARGET_LUFS`, `-40..=-5`,
            // mirroring `inspector::clamp_target_lufs`), so direct
            // drags stay inside it.
            let mut loudness_custom_lufs = effective_loudness_target_lufs(settings);
            ui.horizontal(|ui| {
                ui.label(translate("Custom loudness target"));
                let response = ui.add(
                    egui::DragValue::new(&mut loudness_custom_lufs)
                        .range(MIN_LOUDNESS_TARGET_LUFS..=MAX_LOUDNESS_TARGET_LUFS)
                        .speed(0.5)
                        .suffix(" LUFS"),
                );
                if response.changed() {
                    settings.set_loudness_target_lufs(Some(loudness_custom_lufs));
                }
            });

            // Sync note (integrator work, app.rs): the controls above
            // write the Settings fields directly and persist via the
            // existing changed -> save() path in app.rs
            // `settings_window`. The voiceover panel's twins
            // (`VoiceoverPanelState.prefs` / `device_name` in
            // voiceover.rs) are separate state and are NOT synced by
            // this window; syncing Settings <-> panel is integrator
            // work in app.rs `voiceover_window` (copy the Settings
            // prefs in before render, clone-compare back + save()
            // after, mirroring the mixer pattern).
        }

        // Tab 3 AI: the Whisper heading block.
        if current_tab == 3 {
            // --- Whisper (T1389) ---
            ui.separator();
            ui.label(translate("Whisper"));

            // `whisper_model_path` / `whisper_language` /
            // `whisper_cli_path` are `Option<String>`s, which egui's
            // TextEdit cannot bind
            // directly, so each field gets a local `String` seeded from
            // the field (`None` -> empty, shown as the hint) and pushed
            // back through its setter only when the edit changed this
            // frame — the setter trims (blank -> `None`), and the
            // clone-compare `changed` below makes the app.rs wrapper
            // persist via `save()`, same as the groups above. Gating on
            // `response.changed()` (rather than syncing every frame)
            // keeps a no-input frame from touching settings, including
            // trimming a programmatically assigned value early.
            let mut whisper_model_path_text =
                settings.whisper_model_path.clone().unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label(translate("Whisper model"));
                let response = ui.add(
                    egui::TextEdit::singleline(&mut whisper_model_path_text)
                        .hint_text("ggml model file (optional)"),
                );
                if response.changed() {
                    settings.set_whisper_model_path(Some(whisper_model_path_text.clone()));
                }
            });

            let mut whisper_language_text =
                settings.whisper_language.clone().unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label(translate("Whisper language"));
                let response = ui.add(
                    egui::TextEdit::singleline(&mut whisper_language_text)
                        .hint_text("blank = auto-detect (optional)"),
                );
                if response.changed() {
                    settings.set_whisper_language(Some(whisper_language_text.clone()));
                }
            });

            let mut whisper_cli_path_text =
                settings.whisper_cli_path.clone().unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label(translate("Whisper CLI"));
                let response = ui.add(
                    egui::TextEdit::singleline(&mut whisper_cli_path_text)
                        .hint_text("whisper-cli path (optional)"),
                );
                if response.changed() {
                    settings.set_whisper_cli_path(Some(whisper_cli_path_text.clone()));
                }
            });
        }

        // Tab 4 System: the MCP heading block.
        if current_tab == 4 {
            // --- MCP (T1843, AUDIT-MCP-313) ---
            ui.separator();
            ui.label(translate("MCP"));

            // `mcp_allowed_roots` is a `Vec<String>`, so it gets the
            // Whisper/Render-cache local-seed treatment in list form:
            // a local `String` seeded with one root per line
            // (`join("\n")`) and pushed back through
            // `set_mcp_allowed_roots` only when the edit changed
            // this frame — the setter parses the lines, trims each,
            // drops blanks, and dedupes keeping first-occurrence
            // order, and the clone-compare `changed` below makes
            // the app.rs wrapper persist via `save()`. A no-input
            // frame therefore leaves the stored list untouched.
            // Existence is not checked here or at load; the T1663
            // lexical guard decides at use (see the field docs).
            let mut mcp_allowed_roots_text = settings.mcp_allowed_roots.join("\n");
            ui.label(translate("MCP allowed roots"));
            let response = ui.add(
                egui::TextEdit::multiline(&mut mcp_allowed_roots_text)
                    .hint_text("one allowed root per line")
                    .desired_rows(3)
                    .desired_width(ui.available_width()),
            );
            if response.changed() {
                settings.set_mcp_allowed_roots(
                    mcp_allowed_roots_text
                        .lines()
                        .map(|line| line.to_string())
                        .collect(),
                );
            }

            // T2322: plain-bool checkbox like `render_cache_enabled`
            // above; the clone-compare `changed` below makes the
            // app.rs wrapper persist it and copy it into the live
            // MCP state's confirmation policy.
            ui.checkbox(
                &mut settings.mcp_require_confirmation,
                translate("Require confirmation for mutating MCP tools"),
            );
            ui.label(
                egui::RichText::new(translate(
                    "MCP clients must confirm delete/trim/split/seek/select calls",
                ))
                .weak(),
            );
        }

        // Tab 4 System: the Render cache heading block.
        if current_tab == 4 {
            // --- Render cache (T1655) ---
            ui.separator();
            ui.label(translate("Render cache"));

            ui.checkbox(
                &mut settings.render_cache_enabled,
                translate("Enable render cache"),
            );

            // `render_cache_dir` is an `Option<String>`, so it gets
            // the Whisper rows' local-seed treatment: a local
            // `String` seeded from the field (`None` -> empty, shown
            // as the hint), pushed back through its setter only when
            // the edit changed this frame — the setter trims
            // (blank -> `None`), and the clone-compare `changed`
            // below makes the app.rs wrapper persist via `save()`.
            let mut render_cache_dir_text =
                settings.render_cache_dir.clone().unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label(translate("Render cache directory"));
                let response = ui.add(
                    egui::TextEdit::singleline(&mut render_cache_dir_text)
                        .hint_text("system default (optional)"),
                );
                if response.changed() {
                    settings.set_render_cache_dir(Some(render_cache_dir_text.clone()));
                }
                // T2448 (gap T2316 3.11.6): "Browse…" beside the
                // TextEdit, mirroring the web folder picker. Like
                // the Fonts "Install font…" button this window
                // opens no dialog itself: desktop latches
                // [`request_pick_cache_dir`] and
                // `app.rs::settings_window` consumes it the same
                // frame to run `project_io::pick_folder`. Android
                // has no rfd backend, so the button is disabled
                // there (app.rs menu pattern, T2265) and the latch
                // is never set, hence never consumed.
                #[cfg(not(target_os = "android"))]
                {
                    if ui.button(translate("Browse…")).clicked() {
                        request_pick_cache_dir(ctx);
                    }
                }
                #[cfg(target_os = "android")]
                {
                    ui.add_enabled(
                        false,
                        egui::Button::new(format!(
                            "{} (unavailable on Android)",
                            translate("Browse…")
                        )),
                    )
                    .on_hover_text("File picker not available on Android yet");
                }
            });

            // Max size: the stored field is bytes, but the widget
            // edits decimal GB via the pure conversion helpers
            // (`render_cache_max_gb` seeds the local, `speed(0.5)`
            // gives half-GB drag steps, `set_render_cache_max_gb`
            // converts back and clamps to the panel-mirrored byte
            // range). Gated on `response.changed()` like the
            // Whisper rows, so a no-input frame never rewrites the
            // stored bytes through the lossy-ish GB round-trip.
            let render_cache_min_gb =
                MIN_RENDER_CACHE_MAX_BYTES as f64 / RENDER_CACHE_BYTES_PER_GB;
            let render_cache_max_gb_limit =
                MAX_RENDER_CACHE_MAX_BYTES as f64 / RENDER_CACHE_BYTES_PER_GB;
            let mut render_cache_max_gb_local = render_cache_max_gb(settings);
            ui.horizontal(|ui| {
                ui.label(translate("Render cache max size"));
                let response = ui.add(
                    egui::DragValue::new(&mut render_cache_max_gb_local)
                        .range(render_cache_min_gb..=render_cache_max_gb_limit)
                        .speed(0.5)
                        .suffix(" GB"),
                );
                if response.changed() {
                    set_render_cache_max_gb(settings, render_cache_max_gb_local);
                }
            });

            // Sync note (integrator work, app.rs): like the
            // voiceover/whisper groups, these controls write the
            // Settings fields directly and persist via the existing
            // changed -> save() path. The render-cache panel's own
            // state (`RenderCachePanelState { dir, limit_bytes }`
            // in render_cache_panel.rs) is separate and is NOT
            // synced by this window: wiring Settings ->
            // panel (seed `dir`/`limit_bytes` from
            // `render_cache_dir`/`render_cache_max_bytes`, honor
            // `render_cache_enabled`, and write panel edits back)
            // is integrator work in app.rs, mirroring the mixer
            // pattern. Until then these are persisted preferences
            // only (see the field docs).
        }

        // Tab 4 System: the Fonts heading block (T2323, MIGRATION
        // 3.17.5 remainder). Display + request only: the install
        // needs a file dialog, and this window opens none (the
        // app shell hosts pickers — captions/LUT precedent;
        // `show_settings_window` returns only `changed`, so the
        // button latches [`request_install_font`] and
        // `app.rs::settings_window` consumes it the same frame to
        // run its font picker). Installed fonts land in
        // `fonts::user_fonts_dir()`; the app's watcher poll picks
        // folder changes up (including installs made elsewhere)
        // and reloads the fallback font.
        if current_tab == 4 {
            // --- Fonts (T2323) ---
            ui.separator();
            ui.label(translate("Fonts"));
            ui.label(format!(
                "{}: {}",
                translate("User fonts folder"),
                crate::fonts::user_fonts_dir().display()
            ));
            if ui.button(translate("Install font…")).clicked() {
                request_install_font(ctx);
            }
            ui.label(
                egui::RichText::new(translate("Installed fonts are picked up automatically"))
                    .small()
                    .weak(),
            );
        }

        // Tab 4 System: the Window heading block.
        if current_tab == 4 {
            // --- Window (T1202): display-only ---
            ui.separator();
            ui.label(translate("Window"));

            // No editable controls for these fields yet: the app.rs
            // desktop viewport builders restore
            // `window_width`/`window_height`/`window_maximized` into
            // NativeOptions at startup (T2343, via
            // `initial_window_size`), but nothing in production calls
            // `set_window_size` / `set_window_maximized`, so the
            // stored values are shown read-only until this group
            // gains DragValues wired to those setters.
            ui.label(format!(
                "{}: {:.0} x {:.0}",
                translate("Window size"),
                settings.window_width,
                settings.window_height
            ));
            ui.label(format!(
                "{}: {}",
                translate("Window maximized"),
                if settings.window_maximized {
                    translate("Yes")
                } else {
                    translate("No")
                }
            ));
        }

        // No Save/Apply/Cancel buttons (T2209): controls mutate
        // `settings` directly and the app shell persists on every
        // changed frame (`changed -> save()`), so closing the
        // window never discards edits. Say so in the window.
        ui.separator();
        ui.label(
            egui::RichText::new(translate("Changes are saved automatically"))
                .small()
                .weak(),
        );

        // `onboarding_state` intentionally has no control here: it
        // is first-run progress state, not a user preference (T1102).
    });

    let changed = *settings != before;
    // Manual-theme application only (see the `theme_auto` guard at
    // the top): with auto on, neither toggling the (disabled) Dark
    // checkbox nor flipping Auto itself can apply a manual value
    // here — the integrator re-applies `effective_dark` instead.
    if !settings.theme_auto && settings.theme_dark != before.theme_dark {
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
    fn defaults_are_detected_language_dark_autosave() {
        let settings = Settings::default();
        // Host-independent: the first-run default is the i18n-detected
        // locale for this host (cached), so pin membership in the
        // shipped locales and equality with the detector — never a
        // specific host locale such as `"en"`.
        assert!(
            crate::i18n::LOCALES.contains(&settings.language.as_str()),
            "default language {:?} not in i18n::LOCALES",
            settings.language
        );
        assert_eq!(settings.language, crate::i18n::default_language());
        assert!(settings.theme_dark);
        // T1707: manual theme by default (current behavior).
        assert!(!settings.theme_auto);
        assert!(settings.autosave);
        // T1755 defaults: web 5-minute autosave interval (300s),
        // system-default output device, system-default channels.
        assert_eq!(settings.autosave_interval_sec, DEFAULT_AUTOSAVE_INTERVAL_SEC);
        assert_eq!(settings.autosave_interval_sec, 300);
        assert_eq!(settings.audio_output_device, None);
        assert_eq!(settings.default_audio_channels, None);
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
        // Window-state defaults match the app.rs viewport (1440x900).
        assert_eq!(settings.window_width, DEFAULT_WINDOW_WIDTH);
        assert_eq!(settings.window_width, 1440.0);
        assert_eq!(settings.window_height, DEFAULT_WINDOW_HEIGHT);
        assert_eq!(settings.window_height, 900.0);
        assert!(!settings.window_maximized);
        assert_eq!(settings.last_open_dir, None);
        // Whisper defaults: no user-supplied model, auto language,
        // env/bundled/PATH-resolved CLI.
        assert_eq!(settings.whisper_model_path, None);
        assert_eq!(settings.whisper_language, None);
        assert_eq!(settings.whisper_cli_path, None);
        // Render-cache defaults (T1655): system-default dir,
        // panel-mirrored 20 GiB limit, enabled.
        assert_eq!(settings.render_cache_dir, None);
        assert_eq!(
            settings.render_cache_max_bytes,
            DEFAULT_RENDER_CACHE_MAX_BYTES
        );
        assert_eq!(settings.render_cache_max_bytes, 20 * 1024 * 1024 * 1024);
        assert!(settings.render_cache_enabled);
        // MCP default (T1843): no allowed roots.
        assert!(settings.mcp_allowed_roots.is_empty());
        // MCP confirmation default (T2322): `false` = AllowAll.
        assert!(!settings.mcp_require_confirmation);
        // Snap-to-beats default (T2882): `false` = the pre-existing
        // view-local `TimelineState` default (beat snapping off).
        assert!(!settings.snap_to_beats);
        // Loudness-target default (T2928): `None` = unset, so the
        // inspector keeps its `-14` default downstream.
        assert_eq!(settings.loudness_target_lufs, None);
        // Split-edit default (T3073): `None` = unset, so the
        // effective length keeps its `12` downstream default.
        assert_eq!(settings.split_edit_frames, None);
        // Collaboration display name default (T3118 / B3-2a): empty
        // = no name chosen (the app falls back to "Unknown").
        assert_eq!(settings.collab_display_name, "");
    }

    #[test]
    fn save_load_roundtrip_in_temp_dir() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("nested").join(SETTINGS_FILE_NAME);
        let expected = Settings {
            language: "fr".to_string(),
            theme_dark: false,
            theme_auto: true,
            autosave: false,
            autosave_interval_sec: 600,
            last_export_dir: Some("/tmp/exports".to_string()),
            export_quality: 95,
            export_format: "mkv".to_string(),
            voiceover_device: Some("USB Mic".to_string()),
            audio_output_device: Some("USB Headphones".to_string()),
            default_audio_channels: Some("mono".to_string()),
            voiceover_countdown_sec: 1.5,
            voiceover_muted_while_recording: false,
            window_width: 1600.5,
            window_height: 950.25,
            window_maximized: true,
            last_open_dir: Some("/tmp/projects".to_string()),
            whisper_model_path: Some("/tmp/ggml-tiny.bin".to_string()),
            whisper_language: Some("de".to_string()),
            whisper_cli_path: Some("/tmp/whisper-cli".to_string()),
            render_cache_dir: Some("/tmp/render-cache".to_string()),
            render_cache_max_bytes: 10 * 1024 * 1024 * 1024,
            render_cache_enabled: false,
            mcp_allowed_roots: vec!["/tmp/mcp-a".to_string(), "/tmp/mcp-b".to_string()],
            mcp_require_confirmation: true,
            snap_to_beats: true,
            loudness_target_lufs: Some(-16.0),
            split_edit_frames: Some(24),
            // `onboarding_state` (T908) added after this literal was
            // written: `..Default` keeps it compiling and pins the
            // expected value to the fresh onboarding default.
            ..Settings::default()
        };

        expected
            .save_to_path(&path)
            .expect("save creates parent dirs and writes JSON");

        let text = std::fs::read_to_string(&path).expect("settings file written");
        assert!(text.contains("\"language\": \"fr\""), "json: {text}");
        assert!(text.contains("\"theme_dark\": false"), "json: {text}");
        assert!(text.contains("\"theme_auto\": true"), "json: {text}");
        assert!(text.contains("\"autosave\": false"), "json: {text}");
        assert!(text.contains("\"autosave_interval_sec\": 600"), "json: {text}");
        assert!(text.contains("\"last_export_dir\": \"/tmp/exports\""), "json: {text}");
        assert!(text.contains("\"export_quality\": 95"), "json: {text}");
        assert!(text.contains("\"export_format\": \"mkv\""), "json: {text}");
        assert!(text.contains("\"voiceover_device\": \"USB Mic\""), "json: {text}");
        assert!(
            text.contains("\"audio_output_device\": \"USB Headphones\""),
            "json: {text}"
        );
        assert!(
            text.contains("\"default_audio_channels\": \"mono\""),
            "json: {text}"
        );
        assert!(text.contains("\"voiceover_countdown_sec\": 1.5"), "json: {text}");
        assert!(
            text.contains("\"voiceover_muted_while_recording\": false"),
            "json: {text}"
        );
        assert!(text.contains("\"window_width\": 1600.5"), "json: {text}");
        assert!(text.contains("\"window_height\": 950.25"), "json: {text}");
        assert!(text.contains("\"window_maximized\": true"), "json: {text}");
        assert!(
            text.contains("\"last_open_dir\": \"/tmp/projects\""),
            "json: {text}"
        );
        assert!(
            text.contains("\"whisper_model_path\": \"/tmp/ggml-tiny.bin\""),
            "json: {text}"
        );
        assert!(
            text.contains("\"whisper_language\": \"de\""),
            "json: {text}"
        );
        assert!(
            text.contains("\"whisper_cli_path\": \"/tmp/whisper-cli\""),
            "json: {text}"
        );
        assert!(
            text.contains("\"render_cache_dir\": \"/tmp/render-cache\""),
            "json: {text}"
        );
        assert!(
            text.contains("\"render_cache_max_bytes\": 10737418240"),
            "json: {text}"
        );
        assert!(text.contains("\"render_cache_enabled\": false"), "json: {text}");
        assert!(text.contains("\"mcp_allowed_roots\""), "json: {text}");
        assert!(text.contains("\"/tmp/mcp-a\""), "json: {text}");
        assert!(text.contains("\"/tmp/mcp-b\""), "json: {text}");
        assert!(
            text.contains("\"mcp_require_confirmation\": true"),
            "json: {text}"
        );
        assert!(text.contains("\"snap_to_beats\": true"), "json: {text}");
        assert!(
            text.contains("\"loudness_target_lufs\": -16.0"),
            "json: {text}"
        );
        assert!(
            text.contains("\"split_edit_frames\": 24"),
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
    fn corrupt_backup_path_appends_suffix_to_full_name() {
        assert_eq!(
            corrupt_backup_path(Path::new(SETTINGS_FILE_NAME)),
            PathBuf::from("settings.json.corrupt.bak")
        );
        let nested_path = Path::new("nested").join(SETTINGS_FILE_NAME);
        assert_eq!(
            corrupt_backup_path(&nested_path),
            PathBuf::from("nested").join("settings.json.corrupt.bak")
        );
        // Appended to the full name, not an extension replacement.
        assert_eq!(
            corrupt_backup_path(Path::new("settings")),
            PathBuf::from("settings.corrupt.bak")
        );
        assert_eq!(CORRUPT_BACKUP_SUFFIX, ".corrupt.bak");
    }

    #[test]
    fn corrupt_file_is_backed_up_with_report_and_overwrites_on_second_corruption() {
        let dir = temp_dir("corrupt-backup");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        let backup = corrupt_backup_path(&path);
        assert_eq!(backup, dir.join("settings.json.corrupt.bak"));

        std::fs::write(&path, "{ not json !!!").expect("write corrupt file");
        assert_eq!(Settings::load_from_path(&path), Settings::default());
        assert!(backup.is_file(), "backup written: {}", backup.display());
        assert_eq!(
            std::fs::read_to_string(&backup).expect("read backup"),
            "{ not json !!!"
        );
        // The original corrupt file is left in place.
        assert_eq!(
            std::fs::read_to_string(&path).expect("read original"),
            "{ not json !!!"
        );

        // Report form: a second, different corruption overwrites the
        // previous backup (rather than appending to it).
        std::fs::write(&path, r#"{"language": 3}"#).expect("write second corrupt file");
        let report = Settings::load_from_path_report(&path);
        assert_eq!(report.settings, Settings::default());
        assert!(report.recovered_from_corrupt);
        assert_eq!(report.backup_path, Some(backup.clone()));
        assert_eq!(
            std::fs::read_to_string(&backup).expect("read overwritten backup"),
            r#"{"language": 3}"#
        );

        // Non-UTF-8 bytes are corrupt too (the file is read as bytes,
        // not text); they are backed up byte-for-byte.
        let garbage: [u8; 3] = [0xff, 0xfe, 0x00];
        std::fs::write(&path, garbage).expect("write non-UTF-8 file");
        let report = Settings::load_from_path_report(&path);
        assert_eq!(report.settings, Settings::default());
        assert!(report.recovered_from_corrupt);
        assert_eq!(report.backup_path, Some(backup.clone()));
        assert_eq!(
            std::fs::read(&backup).expect("read non-UTF-8 backup"),
            garbage.to_vec()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn valid_missing_and_empty_files_leave_no_backup() {
        // Missing: the parent directory does not even exist.
        let missing_dir = temp_dir("missing-no-backup");
        let missing_path = missing_dir.join(SETTINGS_FILE_NAME);
        let report = Settings::load_from_path_report(&missing_path);
        assert_eq!(report.settings, Settings::default());
        assert!(!report.recovered_from_corrupt);
        assert_eq!(report.backup_path, None);
        assert!(!corrupt_backup_path(&missing_path).exists());
        assert_eq!(Settings::load_from_path(&missing_path), Settings::default());
        assert!(!corrupt_backup_path(&missing_path).exists());

        // Valid file loads (sanitized) with no backup.
        let dir = temp_dir("valid-no-backup");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::write(&path, r#"{"theme_dark": false}"#).expect("write valid file");
        let report = Settings::load_from_path_report(&path);
        assert!(!report.settings.theme_dark);
        assert!(!report.recovered_from_corrupt);
        assert_eq!(report.backup_path, None);
        assert!(!corrupt_backup_path(&path).exists());

        // Empty and whitespace-only files: defaults, no backup.
        for contents in ["", "  \n\t\r\n "] {
            std::fs::write(&path, contents).expect("write empty-ish file");
            let report = Settings::load_from_path_report(&path);
            assert_eq!(report.settings, Settings::default());
            assert!(!report.recovered_from_corrupt, "contents: {contents:?}");
            assert_eq!(report.backup_path, None);
            assert!(
                !corrupt_backup_path(&path).exists(),
                "contents: {contents:?}"
            );
            assert_eq!(Settings::load_from_path(&path), Settings::default());
            assert!(!corrupt_backup_path(&path).exists());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_corrupt_settings_is_best_effort_and_overwrites() {
        let dir = temp_dir("backup-direct");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        let backup = corrupt_backup_path(&path);

        // Missing source: false, no panic, no backup created.
        assert!(!backup_corrupt_settings(&path));
        assert!(!backup.exists());

        std::fs::write(&path, "corrupt v1").expect("write v1");
        assert!(backup_corrupt_settings(&path));
        assert_eq!(
            std::fs::read_to_string(&backup).expect("read backup v1"),
            "corrupt v1"
        );

        // A second backup overwrites (does not append to) the first.
        std::fs::write(&path, "v2").expect("write v2");
        assert!(backup_corrupt_settings(&path));
        assert_eq!(
            std::fs::read_to_string(&backup).expect("read backup v2"),
            "v2"
        );

        // A destination that cannot be replaced (a directory) is a
        // plain false, still no panic.
        let blocked = corrupt_backup_path(&dir);
        std::fs::create_dir_all(&blocked).expect("create blocking backup dir");
        assert!(!backup_corrupt_settings(&dir));
        let _ = std::fs::remove_dir(&blocked);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_json_fills_field_defaults() {
        let dir = temp_dir("partial");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::write(&path, r#"{"theme_dark": false}"#).expect("write partial file");

        let loaded = Settings::load_from_path(&path);
        // Missing `language` takes the detected first-run default
        // (host-independent: shipped locale + detector equality), not
        // a hardcoded `"en"`; the rest of the literal is `..Default`.
        assert!(
            crate::i18n::LOCALES.contains(&loaded.language.as_str()),
            "missing-field language {:?} not in i18n::LOCALES",
            loaded.language
        );
        assert_eq!(loaded.language, crate::i18n::default_language());
        assert_eq!(
            loaded,
            Settings {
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
    fn missing_language_detects_but_explicit_english_stays_english() {
        // Missing field: the serde default delegates to i18n
        // detection. Host-independent — pin only membership in the
        // shipped locales and equality with the (cached) detector,
        // never a specific host locale.
        let missing: Settings =
            serde_json::from_str(r#"{}"#).expect("empty JSON parses with defaults");
        assert!(
            crate::i18n::LOCALES.contains(&missing.language.as_str()),
            "detected language {:?} not in i18n::LOCALES",
            missing.language
        );
        assert_eq!(missing.language, crate::i18n::default_language());

        // Explicit `"en"`: the serde default only runs when the field
        // is absent, so a saved English choice stays `"en"` even on a
        // host whose detected locale differs — raw deserialize and
        // the sanitizing file-load path alike.
        let explicit: Settings =
            serde_json::from_str(r#"{"language": "en"}"#).expect("explicit-en JSON parses");
        assert_eq!(explicit.language, "en");

        let dir = temp_dir("explicit-en");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::write(&path, r#"{"language": "en"}"#).expect("write explicit-en file");
        assert_eq!(Settings::load_from_path(&path).language, "en");

        std::fs::write(&path, "{}").expect("write missing-language file");
        let loaded = Settings::load_from_path(&path);
        assert!(
            crate::i18n::LOCALES.contains(&loaded.language.as_str()),
            "detected language {:?} not in i18n::LOCALES",
            loaded.language
        );
        assert_eq!(loaded.language, crate::i18n::default_language());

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
        // T1707: `"system"` is a stored sentinel, not a shipped
        // locale: `normalize_language` preserves it (the sanitize
        // allowed-set), but `is_supported_language`/`LANGUAGES`
        // deliberately exclude it.
        assert_eq!(SYSTEM_LANGUAGE, "system");
        assert_eq!(normalize_language("system"), "system");
        assert_eq!(normalize_language(" SYSTEM "), "system");
        assert!(!LANGUAGES.iter().any(|(code, _)| *code == "system"));
        assert!(!Settings::is_supported_language("system"));
    }

    #[test]
    fn language_name_resolves_autonym() {
        // Explicit `"en"` (not the host-detected default) so the
        // expected autonym is host-independent.
        let mut settings = Settings {
            language: "en".to_string(),
            ..Default::default()
        };
        assert_eq!(settings.language_name(), "English");
        settings.language = "vi".to_string();
        assert_eq!(settings.language_name(), "Tiếng Việt");
        settings.language = "xx".to_string();
        assert_eq!(settings.language_name(), "xx");
        // T1707: the follow-system sentinel displays as "System"
        // (case-insensitive), not the raw stored code.
        settings.language = "system".to_string();
        assert_eq!(settings.language_name(), "System");
        settings.language = "SYSTEM".to_string();
        assert_eq!(settings.language_name(), "System");
    }

    #[test]
    fn default_struct_serializes_and_parses_back() {
        let text =
            serde_json::to_string_pretty(&Settings::default()).expect("default serializes");
        assert!(text.contains("\"export_quality\": 80"), "json: {text}");
        assert!(text.contains("\"export_format\": \"mp4\""), "json: {text}");
        assert!(text.contains("\"last_export_dir\": null"), "json: {text}");
        assert!(text.contains("\"voiceover_device\": null"), "json: {text}");
        assert!(text.contains("\"autosave_interval_sec\": 300"), "json: {text}");
        assert!(text.contains("\"audio_output_device\": null"), "json: {text}");
        assert!(text.contains("\"default_audio_channels\": null"), "json: {text}");
        assert!(
            text.contains("\"voiceover_countdown_sec\": 3.0"),
            "json: {text}"
        );
        assert!(
            text.contains("\"voiceover_muted_while_recording\": true"),
            "json: {text}"
        );
        assert!(text.contains("\"window_width\": 1440.0"), "json: {text}");
        assert!(text.contains("\"window_height\": 900.0"), "json: {text}");
        assert!(
            text.contains("\"window_maximized\": false"),
            "json: {text}"
        );
        assert!(text.contains("\"last_open_dir\": null"), "json: {text}");
        assert!(text.contains("\"whisper_model_path\": null"), "json: {text}");
        assert!(text.contains("\"whisper_language\": null"), "json: {text}");
        assert!(text.contains("\"whisper_cli_path\": null"), "json: {text}");
        assert!(text.contains("\"render_cache_dir\": null"), "json: {text}");
        assert!(
            text.contains("\"render_cache_max_bytes\": 21474836480"),
            "json: {text}"
        );
        assert!(text.contains("\"render_cache_enabled\": true"), "json: {text}");
        assert!(text.contains("\"mcp_allowed_roots\": []"), "json: {text}");
        assert!(
            text.contains("\"mcp_require_confirmation\": false"),
            "json: {text}"
        );
        // T2882: like the other false-default bools, `false`
        // serializes present (no `skip_serializing_if`).
        assert!(text.contains("\"snap_to_beats\": false"), "json: {text}");
        // T2928: like the sibling `Option` fields, the unset
        // loudness target serializes present as `null` (no
        // `skip_serializing_if`).
        assert!(text.contains("\"loudness_target_lufs\": null"), "json: {text}");
        assert!(text.contains("\"theme_auto\": false"), "json: {text}");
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
        // T1707: pre-theme_auto shape -> manual theme (false).
        assert!(!loaded.theme_auto);
        assert!(!loaded.autosave);
        // T1755: pre-interval/audio shape -> 300s / None / None.
        assert_eq!(loaded.autosave_interval_sec, DEFAULT_AUTOSAVE_INTERVAL_SEC);
        assert_eq!(loaded.audio_output_device, None);
        assert_eq!(loaded.default_audio_channels, None);
        assert_eq!(loaded.last_export_dir, None);
        assert_eq!(loaded.export_quality, DEFAULT_EXPORT_QUALITY);
        assert_eq!(loaded.export_format, DEFAULT_EXPORT_FORMAT);
        assert_eq!(loaded.voiceover_device, None);
        assert_eq!(
            loaded.voiceover_countdown_sec,
            DEFAULT_VOICEOVER_COUNTDOWN_SEC
        );
        assert!(loaded.voiceover_muted_while_recording);
        assert_eq!(loaded.window_width, DEFAULT_WINDOW_WIDTH);
        assert_eq!(loaded.window_height, DEFAULT_WINDOW_HEIGHT);
        assert!(!loaded.window_maximized);
        assert_eq!(loaded.last_open_dir, None);
        // Pre-T1389/pre-T1439 shape: no Whisper keys at all ->
        // `None`/`None`/`None`.
        assert_eq!(loaded.whisper_model_path, None);
        assert_eq!(loaded.whisper_language, None);
        assert_eq!(loaded.whisper_cli_path, None);
        // Pre-T1655 shape: no render-cache keys at all ->
        // `None`/panel-default-limit/`true`.
        assert_eq!(loaded.render_cache_dir, None);
        assert_eq!(
            loaded.render_cache_max_bytes,
            DEFAULT_RENDER_CACHE_MAX_BYTES
        );
        assert!(loaded.render_cache_enabled);
        // Pre-T1843 shape: no `mcp_allowed_roots` key at all -> empty.
        assert!(loaded.mcp_allowed_roots.is_empty());
        // Pre-T2322 shape: no `mcp_require_confirmation` key -> `false`.
        assert!(!loaded.mcp_require_confirmation);
        // Pre-T2882 shape: no `snap_to_beats` key -> `false`.
        assert!(!loaded.snap_to_beats);
        // Pre-T2928 shape: no `loudness_target_lufs` key -> `None`.
        assert_eq!(loaded.loudness_target_lufs, None);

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
    fn export_format_options_are_engine_supported_mp4_mkv_only() {
        // T1202: the settings combo must offer only the containers
        // the export engine supports (export.rs ExportFormat::Mp4 /
        // Mkv), even though EXPORT_FORMATS also accepts mov/webm
        // for the persisted preference. A stored mov/webm value is
        // still displayed by the combo (selected_text), just not
        // offered as a choice.
        assert_eq!(export_format_options(), ["mp4", "mkv"]);
        for option in export_format_options() {
            assert!(EXPORT_FORMATS.contains(&option), "option: {option}");
            assert_eq!(normalize_export_format(option), option);
        }
        assert!(!export_format_options().contains(&"mov"));
        assert!(!export_format_options().contains(&"webm"));
    }

    #[test]
    fn stored_format_supported_matches_engine_options() {
        // T1430: `stored_format_supported` is exactly "is this
        // stored value offered by `export_format_options()`" — the
        // predicate behind the settings combo's unsupported-format
        // suffix note. Engine-supported mp4/mkv are supported;
        // stored-but-unsupported mov/webm and "" are not.
        assert!(stored_format_supported("mp4"));
        assert!(stored_format_supported("mkv"));
        assert!(!stored_format_supported("mov"));
        assert!(!stored_format_supported("webm"));
        assert!(!stored_format_supported(""));
        for option in export_format_options() {
            assert!(stored_format_supported(option), "option: {option}");
        }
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

        settings.set_last_open_dir(Some("  /tmp/projects  "));
        assert_eq!(settings.last_open_dir.as_deref(), Some("/tmp/projects"));
        settings.set_last_open_dir(Some("   "));
        assert_eq!(settings.last_open_dir, None);
        settings.set_last_open_dir(None);
        assert_eq!(settings.last_open_dir, None);

        // Direct assignment + sanitize_all, then the loaded-JSON path.
        settings.last_export_dir = Some("  ".to_string());
        settings.voiceover_device = Some(" ".to_string());
        settings.last_open_dir = Some(" ".to_string());
        settings.sanitize_all();
        assert_eq!(settings.last_export_dir, None);
        assert_eq!(settings.voiceover_device, None);
        assert_eq!(settings.last_open_dir, None);

        let dir = temp_dir("blank");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::write(
            &path,
            r#"{"last_export_dir": "  /tmp/x  ", "voiceover_device": "   ", "last_open_dir": "  /tmp/open  "}"#,
        )
        .expect("write blank-padded file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.last_export_dir.as_deref(), Some("/tmp/x"));
        assert_eq!(loaded.voiceover_device, None);
        assert_eq!(loaded.last_open_dir.as_deref(), Some("/tmp/open"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn whisper_setters_trim_blank_to_none_and_sanitize_all() {
        let mut settings = Settings::default();
        settings.set_whisper_model_path(Some("  /tmp/ggml-tiny.bin  ".to_string()));
        assert_eq!(
            settings.whisper_model_path.as_deref(),
            Some("/tmp/ggml-tiny.bin")
        );
        settings.set_whisper_model_path(Some("   ".to_string()));
        assert_eq!(settings.whisper_model_path, None);
        settings.set_whisper_model_path(None);
        assert_eq!(settings.whisper_model_path, None);

        settings.set_whisper_language(Some(" de ".to_string()));
        assert_eq!(settings.whisper_language.as_deref(), Some("de"));
        // Stored trimmed as-is: case is preserved, never lowercased
        // or validated against the UI `LANGUAGES` list.
        settings.set_whisper_language(Some("DE".to_string()));
        assert_eq!(settings.whisper_language.as_deref(), Some("DE"));
        settings.set_whisper_language(Some("".to_string()));
        assert_eq!(settings.whisper_language, None);
        settings.set_whisper_language(None);
        assert_eq!(settings.whisper_language, None);

        settings.set_whisper_cli_path(Some("  /opt/whisper-cli  ".to_string()));
        assert_eq!(
            settings.whisper_cli_path.as_deref(),
            Some("/opt/whisper-cli")
        );
        settings.set_whisper_cli_path(Some("   ".to_string()));
        assert_eq!(settings.whisper_cli_path, None);
        settings.set_whisper_cli_path(Some("".to_string()));
        assert_eq!(settings.whisper_cli_path, None);
        settings.set_whisper_cli_path(None);
        assert_eq!(settings.whisper_cli_path, None);

        // Direct assignment bypasses the setters; sanitize_all trims
        // all three fields and turns blank into `None` (case preserved).
        settings.whisper_model_path = Some("  /tmp/m.bin ".to_string());
        settings.whisper_language = Some(" EN ".to_string());
        settings.whisper_cli_path = Some("  /tmp/whisper-cli ".to_string());
        settings.sanitize_all();
        assert_eq!(settings.whisper_model_path.as_deref(), Some("/tmp/m.bin"));
        assert_eq!(settings.whisper_language.as_deref(), Some("EN"));
        assert_eq!(
            settings.whisper_cli_path.as_deref(),
            Some("/tmp/whisper-cli")
        );
        settings.whisper_model_path = Some("  ".to_string());
        settings.whisper_language = Some(" ".to_string());
        settings.whisper_cli_path = Some(" ".to_string());
        settings.sanitize_all();
        assert_eq!(settings.whisper_model_path, None);
        assert_eq!(settings.whisper_language, None);
        assert_eq!(settings.whisper_cli_path, None);
    }

    #[test]
    fn whisper_fields_serde_roundtrip_legacy_and_loaded_json() {
        // Serde roundtrip with all three fields set (via the
        // setters, so the values are already sanitized for the
        // equality check).
        let mut expected = Settings::default();
        expected.set_whisper_model_path(Some("/tmp/ggml-tiny.bin".to_string()));
        expected.set_whisper_language(Some("de".to_string()));
        expected.set_whisper_cli_path(Some("/opt/whisper-cli".to_string()));
        let text = serde_json::to_string_pretty(&expected).expect("whisper settings serialize");
        assert!(
            text.contains("\"whisper_model_path\": \"/tmp/ggml-tiny.bin\""),
            "json: {text}"
        );
        assert!(text.contains("\"whisper_language\": \"de\""), "json: {text}");
        assert!(
            text.contains("\"whisper_cli_path\": \"/opt/whisper-cli\""),
            "json: {text}"
        );
        let parsed: Settings =
            serde_json::from_str(&text).expect("whisper settings JSON parses back");
        assert_eq!(parsed, expected);

        // Explicit JSON nulls parse to `None`/`None`/`None`.
        let nulls: Settings = serde_json::from_str(
            r#"{"whisper_model_path": null, "whisper_language": null, "whisper_cli_path": null}"#,
        )
        .expect("explicit-null whisper JSON parses");
        assert_eq!(nulls.whisper_model_path, None);
        assert_eq!(nulls.whisper_language, None);
        assert_eq!(nulls.whisper_cli_path, None);

        let dir = temp_dir("whisper-fields");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        // Legacy shape (pre-T1389): keys absent entirely -> defaults.
        std::fs::write(
            &path,
            r#"{"language": "fr", "theme_dark": false, "autosave": false}"#,
        )
        .expect("write legacy whisper-less file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.whisper_model_path, None);
        assert_eq!(loaded.whisper_language, None);
        assert_eq!(loaded.whisper_cli_path, None);

        // Pre-T1439 shape: model/language present, cli key absent
        // -> stored values kept, `whisper_cli_path` defaults.
        std::fs::write(
            &path,
            r#"{"whisper_model_path": "/tmp/ggml.bin", "whisper_language": "de"}"#,
        )
        .expect("write pre-T1439 whisper file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.whisper_model_path.as_deref(), Some("/tmp/ggml.bin"));
        assert_eq!(loaded.whisper_language.as_deref(), Some("de"));
        assert_eq!(loaded.whisper_cli_path, None);

        // Loaded JSON runs sanitize_all: padding trims, blank ->
        // `None`, and language case is preserved as-is.
        std::fs::write(
            &path,
            r#"{"whisper_model_path": "  /tmp/ggml.bin  ", "whisper_language": " DE ", "whisper_cli_path": "  /opt/whisper-cli  "}"#,
        )
        .expect("write padded whisper file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.whisper_model_path.as_deref(), Some("/tmp/ggml.bin"));
        assert_eq!(loaded.whisper_language.as_deref(), Some("DE"));
        assert_eq!(
            loaded.whisper_cli_path.as_deref(),
            Some("/opt/whisper-cli")
        );

        std::fs::write(
            &path,
            r#"{"whisper_model_path": "   ", "whisper_language": "", "whisper_cli_path": "  "}"#,
        )
        .expect("write blank whisper file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.whisper_model_path, None);
        assert_eq!(loaded.whisper_language, None);
        assert_eq!(loaded.whisper_cli_path, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_recent_projects_setter_sanitizes_dedupe_cap_and_blank() {
        let mut settings = Settings::default();
        assert!(
            settings.pinned_recent_projects.is_empty(),
            "default carries no pinned recents"
        );
        assert_eq!(MAX_PINNED_RECENT_PROJECTS, 20);

        // Setter: trim each path, drop blanks, dedupe keeping the
        // first occurrence (pin order preserved).
        settings.set_pinned_recent_projects(vec![
            PathBuf::from("  /tmp/a.oreel  "),
            PathBuf::from(""),
            PathBuf::from("   "),
            PathBuf::from("/tmp/a.oreel"),
            PathBuf::from("/tmp/b.oreel"),
            PathBuf::from(" /tmp/b.oreel "),
        ]);
        assert_eq!(
            settings.pinned_recent_projects,
            vec![PathBuf::from("/tmp/a.oreel"), PathBuf::from("/tmp/b.oreel")]
        );

        // Cap: only the first MAX_PINNED_RECENT_PROJECTS survive.
        settings.set_pinned_recent_projects(
            (0..25)
                .map(|i| PathBuf::from(format!("/tmp/p{i:02}.oreel")))
                .collect(),
        );
        assert_eq!(settings.pinned_recent_projects.len(), MAX_PINNED_RECENT_PROJECTS);
        assert_eq!(
            settings.pinned_recent_projects[0],
            PathBuf::from("/tmp/p00.oreel")
        );
        assert_eq!(
            settings.pinned_recent_projects[MAX_PINNED_RECENT_PROJECTS - 1],
            PathBuf::from("/tmp/p19.oreel")
        );

        // Direct assignment bypasses the setter; sanitize_all applies
        // the same rules (trim, drop blank, dedupe, cap) and is
        // idempotent.
        settings.pinned_recent_projects = vec![
            PathBuf::from("  /tmp/x.oreel "),
            PathBuf::from(""),
            PathBuf::from("/tmp/x.oreel"),
            PathBuf::from("/tmp/y.oreel"),
        ];
        settings.sanitize_all();
        assert_eq!(
            settings.pinned_recent_projects,
            vec![PathBuf::from("/tmp/x.oreel"), PathBuf::from("/tmp/y.oreel")]
        );
        let once = settings.clone();
        settings.sanitize_all();
        assert_eq!(settings, once);
    }

    #[test]
    fn pinned_recent_projects_serde_roundtrip_legacy_and_loaded_json() {
        // Serde roundtrip with pinned paths set (via the setter, so
        // already sanitized for the equality check).
        let mut expected = Settings::default();
        expected.set_pinned_recent_projects(vec![
            PathBuf::from("/tmp/a.oreel"),
            PathBuf::from("/tmp/b.oreel"),
        ]);
        let text =
            serde_json::to_string_pretty(&expected).expect("pinned settings serialize");
        assert!(
            text.contains("\"pinned_recent_projects\""),
            "json: {text}"
        );
        assert!(text.contains("\"/tmp/a.oreel\""), "json: {text}");
        assert!(text.contains("\"/tmp/b.oreel\""), "json: {text}");
        let parsed: Settings =
            serde_json::from_str(&text).expect("pinned settings JSON parses back");
        assert_eq!(parsed, expected);

        // Legacy JSON without the field (and the empty object) ->
        // empty pinned list, by raw parse and by file load alike.
        let legacy: Settings =
            serde_json::from_str(r#"{"language": "fr"}"#).expect("legacy JSON parses");
        assert!(legacy.pinned_recent_projects.is_empty());
        let empty: Settings =
            serde_json::from_str("{}").expect("empty JSON parses with defaults");
        assert!(empty.pinned_recent_projects.is_empty());

        let dir = temp_dir("pinned-recents");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        std::fs::write(
            &path,
            r#"{"language": "fr", "theme_dark": false}"#,
        )
        .expect("write legacy pinned-less file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.language, "fr");
        assert!(loaded.pinned_recent_projects.is_empty());

        // Loaded JSON runs sanitize_all: padding trims, blanks drop,
        // duplicates collapse to the first occurrence.
        std::fs::write(
            &path,
            r#"{"pinned_recent_projects": ["  /tmp/a.oreel  ", "", "/tmp/a.oreel", "/tmp/b.oreel"]}"#,
        )
        .expect("write dirty pinned file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(
            loaded.pinned_recent_projects,
            vec![PathBuf::from("/tmp/a.oreel"), PathBuf::from("/tmp/b.oreel")]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_allowed_roots_setter_add_and_sanitize_trim_dedupe_drop_blank() {
        // T1843 (AUDIT-MCP-313): default empty; the free sanitizer,
        // the setter, and `sanitize_all` all trim each entry, drop
        // blanks, and dedupe keeping first-occurrence order.
        let mut settings = Settings::default();
        assert!(settings.mcp_allowed_roots.is_empty());
        assert_eq!(
            sanitize_mcp_allowed_roots(vec![
                "  /tmp/a ".to_string(),
                "".to_string(),
                "   ".to_string(),
                "/tmp/a".to_string(),
                "/tmp/b".to_string(),
                " /tmp/b ".to_string(),
            ]),
            vec!["/tmp/a".to_string(), "/tmp/b".to_string()]
        );

        settings.set_mcp_allowed_roots(vec![
            "  /tmp/a  ".to_string(),
            "".to_string(),
            "   ".to_string(),
            "/tmp/a".to_string(),
            "/tmp/b".to_string(),
            " /tmp/b ".to_string(),
        ]);
        assert_eq!(
            settings.mcp_allowed_roots,
            vec!["/tmp/a".to_string(), "/tmp/b".to_string()]
        );

        // `add_mcp_allowed_root`: trimmed append returns true;
        // blank and (padded) duplicate returns false, unchanged.
        assert!(settings.add_mcp_allowed_root("  /tmp/c  "));
        assert_eq!(
            settings.mcp_allowed_roots,
            vec![
                "/tmp/a".to_string(),
                "/tmp/b".to_string(),
                "/tmp/c".to_string()
            ]
        );
        assert!(!settings.add_mcp_allowed_root("/tmp/c"));
        assert!(!settings.add_mcp_allowed_root("  /tmp/a "));
        assert!(!settings.add_mcp_allowed_root(""));
        assert!(!settings.add_mcp_allowed_root("   "));
        assert_eq!(
            settings.mcp_allowed_roots,
            vec![
                "/tmp/a".to_string(),
                "/tmp/b".to_string(),
                "/tmp/c".to_string()
            ]
        );

        // Direct assignment bypasses the setters; sanitize_all
        // applies the same rules and is idempotent. Existence is
        // not checked: non-existent roots are kept as-is.
        settings.mcp_allowed_roots = vec![
            "  /does/not/exist ".to_string(),
            "".to_string(),
            "/does/not/exist".to_string(),
            "/tmp/b".to_string(),
        ];
        settings.sanitize_all();
        assert_eq!(
            settings.mcp_allowed_roots,
            vec!["/does/not/exist".to_string(), "/tmp/b".to_string()]
        );
        let once = settings.clone();
        settings.sanitize_all();
        assert_eq!(settings, once);
    }

    #[test]
    fn mcp_allowed_roots_roundtrip_legacy_and_loaded_json_sanitizes() {
        // Serde roundtrip with roots set via the setter (already
        // sanitized for the equality check).
        let mut expected = Settings::default();
        expected.set_mcp_allowed_roots(vec![
            "/tmp/mcp-a".to_string(),
            "/tmp/mcp-b".to_string(),
        ]);
        let text =
            serde_json::to_string_pretty(&expected).expect("MCP settings serialize");
        assert!(text.contains("\"mcp_allowed_roots\""), "json: {text}");
        assert!(text.contains("\"/tmp/mcp-a\""), "json: {text}");
        assert!(text.contains("\"/tmp/mcp-b\""), "json: {text}");
        let parsed: Settings =
            serde_json::from_str(&text).expect("MCP settings JSON parses back");
        assert_eq!(parsed, expected);
        // The T1788 lenient import path round-trips it too
        // (sanitize_all is idempotent for sanitized values).
        let lenient =
            settings_from_json_lenient(&text).expect("lenient MCP import parses");
        assert_eq!(lenient, expected);

        // Legacy JSON without the field (and the empty object) ->
        // empty list, by raw parse and by file load alike.
        for json in [r#"{"language": "fr"}"#, "{}"] {
            let legacy: Settings =
                serde_json::from_str(json).expect("legacy MCP-less JSON parses");
            assert!(legacy.mcp_allowed_roots.is_empty(), "json: {json}");
        }

        let dir = temp_dir("mcp-allowed-roots");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        std::fs::write(
            &path,
            r#"{"language": "fr", "theme_dark": false}"#,
        )
        .expect("write legacy MCP-less file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.language, "fr");
        assert!(loaded.mcp_allowed_roots.is_empty());

        // Loaded JSON runs sanitize_all: padding trims, blanks
        // drop, duplicates collapse to the first occurrence.
        std::fs::write(
            &path,
            r#"{"mcp_allowed_roots": ["  /tmp/a  ", "", "   ", "/tmp/a", "/tmp/b"]}"#,
        )
        .expect("write dirty MCP file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(
            loaded.mcp_allowed_roots,
            vec!["/tmp/a".to_string(), "/tmp/b".to_string()]
        );
        // Same dirty shape through the lenient JSON helper.
        let lenient = settings_from_json_lenient(
            r#"{"mcp_allowed_roots": [" /tmp/x ", "/tmp/x", ""]}"#,
        )
        .expect("lenient dirty MCP JSON parses");
        assert_eq!(lenient.mcp_allowed_roots, vec!["/tmp/x".to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_require_confirmation_setter_roundtrip_and_legacy_default_false() {
        // T2322: default `false` = AllowAll (pre-existing behavior);
        // the plain-bool setter flips it verbatim and the serde
        // roundtrip preserves `true`, by raw parse, by lenient
        // import, and by file load alike.
        let mut settings = Settings::default();
        assert!(!settings.mcp_require_confirmation);
        settings.set_mcp_require_confirmation(true);
        assert!(settings.mcp_require_confirmation);
        settings.set_mcp_require_confirmation(false);
        assert!(!settings.mcp_require_confirmation);
        settings.set_mcp_require_confirmation(true);
        assert!(settings.mcp_require_confirmation);

        let text =
            serde_json::to_string_pretty(&settings).expect("MCP confirmation settings serialize");
        assert!(
            text.contains("\"mcp_require_confirmation\": true"),
            "json: {text}"
        );
        let parsed: Settings =
            serde_json::from_str(&text).expect("MCP confirmation settings JSON parses back");
        assert_eq!(parsed, settings);
        let lenient =
            settings_from_json_lenient(&text).expect("lenient MCP confirmation import parses");
        assert_eq!(lenient, settings);

        // Legacy JSON without the field (and the empty object) ->
        // `false`, by raw parse and by file load alike, so old
        // settings files keep the AllowAll behavior unchanged.
        for json in [r#"{"language": "fr"}"#, "{}"] {
            let legacy: Settings =
                serde_json::from_str(json).expect("legacy confirmation-less JSON parses");
            assert!(!legacy.mcp_require_confirmation, "json: {json}");
        }

        let dir = temp_dir("mcp-require-confirmation");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        std::fs::write(
            &path,
            r#"{"language": "fr", "theme_dark": false}"#,
        )
        .expect("write legacy confirmation-less file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.language, "fr");
        assert!(!loaded.mcp_require_confirmation);

        std::fs::write(&path, r#"{"mcp_require_confirmation": true}"#)
            .expect("write confirmation file");
        let loaded = Settings::load_from_path(&path);
        assert!(loaded.mcp_require_confirmation);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snap_to_beats_setter_roundtrip_and_legacy_default_false() {
        // T2882: default `false` = the pre-existing view-local
        // `TimelineState` default (beat snapping off); the
        // plain-bool setter flips it verbatim and the serde
        // roundtrip preserves both values. Like the other
        // false-default bools (`theme_auto`,
        // `mcp_require_confirmation`) there is no
        // `skip_serializing_if`, so `false` serializes present.
        let mut settings = Settings::default();
        assert!(!settings.snap_to_beats);
        settings.set_snap_to_beats(true);
        assert!(settings.snap_to_beats);
        settings.set_snap_to_beats(false);
        assert!(!settings.snap_to_beats);
        settings.set_snap_to_beats(true);
        assert!(settings.snap_to_beats);

        let text =
            serde_json::to_string_pretty(&settings).expect("snap-to-beats settings serialize");
        assert!(text.contains("\"snap_to_beats\": true"), "json: {text}");
        let parsed: Settings =
            serde_json::from_str(&text).expect("snap-to-beats settings JSON parses back");
        assert_eq!(parsed, settings);
        let lenient =
            settings_from_json_lenient(&text).expect("lenient snap-to-beats import parses");
        assert_eq!(lenient, settings);

        // `false` roundtrips present, not omitted.
        settings.set_snap_to_beats(false);
        let text =
            serde_json::to_string_pretty(&settings).expect("snap-to-beats false serializes");
        assert!(text.contains("\"snap_to_beats\": false"), "json: {text}");
        let parsed: Settings =
            serde_json::from_str(&text).expect("snap-to-beats false JSON parses back");
        assert_eq!(parsed, settings);

        // Legacy JSON without the field (and the empty object) ->
        // `false`, by raw parse and by file load alike, so old
        // settings files keep beat snapping off unchanged.
        for json in [r#"{"language": "fr"}"#, "{}"] {
            let legacy: Settings =
                serde_json::from_str(json).expect("legacy snap-to-beats-less JSON parses");
            assert!(!legacy.snap_to_beats, "json: {json}");
        }

        let dir = temp_dir("snap-to-beats");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        std::fs::write(&path, r#"{"language": "fr", "theme_dark": false}"#)
            .expect("write legacy snap-to-beats-less file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.language, "fr");
        assert!(!loaded.snap_to_beats);

        std::fs::write(&path, r#"{"snap_to_beats": true}"#)
            .expect("write snap-to-beats file");
        let loaded = Settings::load_from_path(&path);
        assert!(loaded.snap_to_beats);

        std::fs::write(&path, r#"{"snap_to_beats": false}"#)
            .expect("write snap-to-beats false file");
        let loaded = Settings::load_from_path(&path);
        assert!(!loaded.snap_to_beats);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loudness_target_lufs_setter_roundtrip_and_legacy_default_none() {
        // T2928: bounds/default are replicated literals (module
        // independence, like the render-cache mirrors), so pin
        // them against the inspector consts — the authority for
        // `inspector::clamp_target_lufs` (`-40..=-5`, default -14).
        assert_eq!(
            MIN_LOUDNESS_TARGET_LUFS,
            crate::inspector::MIN_TARGET_LUFS
        );
        assert_eq!(MIN_LOUDNESS_TARGET_LUFS, -40.0);
        assert_eq!(
            MAX_LOUDNESS_TARGET_LUFS,
            crate::inspector::MAX_TARGET_LUFS
        );
        assert_eq!(MAX_LOUDNESS_TARGET_LUFS, -5.0);
        assert_eq!(
            DEFAULT_LOUDNESS_TARGET_LUFS,
            crate::inspector::DEFAULT_TARGET_LUFS
        );
        assert_eq!(DEFAULT_LOUDNESS_TARGET_LUFS, -14.0);

        // Clamp helper: `None` stays unset, finite clamps into
        // `-40..=-5`, non-finite drops to `None` (the documented
        // divergence from the inspector scalar clamp's `-14`
        // fallback — `None` already resolves to `-14` downstream).
        assert_eq!(clamp_loudness_target_lufs(None), None);
        assert_eq!(clamp_loudness_target_lufs(Some(-23.0)), Some(-23.0));
        assert_eq!(clamp_loudness_target_lufs(Some(-14.5)), Some(-14.5));
        assert_eq!(
            clamp_loudness_target_lufs(Some(0.0)),
            Some(MAX_LOUDNESS_TARGET_LUFS)
        );
        assert_eq!(
            clamp_loudness_target_lufs(Some(-100.0)),
            Some(MIN_LOUDNESS_TARGET_LUFS)
        );
        assert_eq!(
            clamp_loudness_target_lufs(Some(1e30)),
            Some(MAX_LOUDNESS_TARGET_LUFS)
        );
        assert_eq!(
            clamp_loudness_target_lufs(Some(-1e30)),
            Some(MIN_LOUDNESS_TARGET_LUFS)
        );
        assert_eq!(clamp_loudness_target_lufs(Some(f64::NAN)), None);
        assert_eq!(clamp_loudness_target_lufs(Some(f64::INFINITY)), None);
        assert_eq!(clamp_loudness_target_lufs(Some(f64::NEG_INFINITY)), None);

        let mut settings = Settings::default();
        assert_eq!(settings.loudness_target_lufs, None);
        assert_eq!(
            effective_loudness_target_lufs(&settings),
            DEFAULT_LOUDNESS_TARGET_LUFS
        );
        settings.set_loudness_target_lufs(Some(-16.0));
        assert_eq!(settings.loudness_target_lufs, Some(-16.0));
        assert_eq!(effective_loudness_target_lufs(&settings), -16.0);
        settings.set_loudness_target_lufs(Some(0.0));
        assert_eq!(
            settings.loudness_target_lufs,
            Some(MAX_LOUDNESS_TARGET_LUFS)
        );
        settings.set_loudness_target_lufs(Some(-100.0));
        assert_eq!(
            settings.loudness_target_lufs,
            Some(MIN_LOUDNESS_TARGET_LUFS)
        );
        settings.set_loudness_target_lufs(Some(f64::NAN));
        assert_eq!(settings.loudness_target_lufs, None);
        settings.set_loudness_target_lufs(None);
        assert_eq!(settings.loudness_target_lufs, None);
        // Direct assignment bypasses the setter; `sanitize_all`
        // fixes it, and the effective helper re-clamps regardless.
        settings.loudness_target_lufs = Some(999.0);
        assert_eq!(
            effective_loudness_target_lufs(&settings),
            MAX_LOUDNESS_TARGET_LUFS
        );
        settings.sanitize_all();
        assert_eq!(
            settings.loudness_target_lufs,
            Some(MAX_LOUDNESS_TARGET_LUFS)
        );
        settings.loudness_target_lufs = Some(f64::INFINITY);
        assert_eq!(
            effective_loudness_target_lufs(&settings),
            DEFAULT_LOUDNESS_TARGET_LUFS
        );
        settings.sanitize_all();
        assert_eq!(settings.loudness_target_lufs, None);

        // Round-trip when set: present as a number (the
        // bool-style present-when-set pattern; unset stays
        // present as `null`, like the sibling `Option` fields —
        // no `skip_serializing_if`).
        settings.set_loudness_target_lufs(Some(-16.0));
        let text = serde_json::to_string_pretty(&settings)
            .expect("loudness-target settings serialize");
        assert!(
            text.contains("\"loudness_target_lufs\": -16.0"),
            "json: {text}"
        );
        let parsed: Settings =
            serde_json::from_str(&text).expect("loudness-target settings JSON parses back");
        assert_eq!(parsed, settings);
        let lenient =
            settings_from_json_lenient(&text).expect("lenient loudness-target import parses");
        assert_eq!(lenient, settings);

        settings.set_loudness_target_lufs(None);
        let text = serde_json::to_string_pretty(&settings)
            .expect("loudness-target unset settings serialize");
        assert!(
            text.contains("\"loudness_target_lufs\": null"),
            "json: {text}"
        );
        let parsed: Settings =
            serde_json::from_str(&text).expect("loudness-target unset JSON parses back");
        assert_eq!(parsed, settings);

        // Legacy JSON without the field (and the empty object) ->
        // `None`, by raw parse and by file load alike, so old
        // settings files keep the inspector `-14` default.
        for json in [r#"{"language": "fr"}"#, "{}"] {
            let legacy: Settings =
                serde_json::from_str(json).expect("legacy loudness-target-less JSON parses");
            assert_eq!(legacy.loudness_target_lufs, None, "json: {json}");
        }

        let dir = temp_dir("loudness-target");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        std::fs::write(&path, r#"{"language": "fr", "theme_dark": false}"#)
            .expect("write legacy loudness-target-less file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.language, "fr");
        assert_eq!(loaded.loudness_target_lufs, None);

        std::fs::write(&path, r#"{"loudness_target_lufs": -23.0}"#)
            .expect("write loudness-target file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.loudness_target_lufs, Some(-23.0));

        std::fs::write(&path, r#"{"loudness_target_lufs": null}"#)
            .expect("write loudness-target null file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.loudness_target_lufs, None);

        // Out-of-range finite JSON clamps on the sanitizing load
        // path (it parses into `f64` without failing the file).
        std::fs::write(&path, r#"{"loudness_target_lufs": 0}"#)
            .expect("write loudness-target out-of-range file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(
            loaded.loudness_target_lufs,
            Some(MAX_LOUDNESS_TARGET_LUFS)
        );
        std::fs::write(&path, r#"{"loudness_target_lufs": -100}"#)
            .expect("write loudness-target below-range file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(
            loaded.loudness_target_lufs,
            Some(MIN_LOUDNESS_TARGET_LUFS)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_edit_frames_setter_clamp_roundtrip_and_legacy_default_none() {
        // T3073: bounds/default are replicated literals (module
        // independence, like the T2928 loudness mirrors), so pin
        // them against the `timeline_ops` consts — the authority
        // for the T3031 D4 session-only clamp (`1..=300`, default
        // 12; `u32` there, `u16` here).
        assert_eq!(
            MIN_SPLIT_EDIT_FRAMES,
            crate::timeline_ops::MIN_SPLIT_EDIT_FRAMES as u16
        );
        assert_eq!(MIN_SPLIT_EDIT_FRAMES, 1);
        assert_eq!(
            MAX_SPLIT_EDIT_FRAMES,
            crate::timeline_ops::MAX_SPLIT_EDIT_FRAMES as u16
        );
        assert_eq!(MAX_SPLIT_EDIT_FRAMES, 300);
        assert_eq!(
            DEFAULT_SPLIT_EDIT_FRAMES,
            crate::timeline_ops::DEFAULT_SPLIT_EDIT_FRAMES as u16
        );
        assert_eq!(DEFAULT_SPLIT_EDIT_FRAMES, 12);

        // Clamp helper table: `None` stays unset, `Some` clamps
        // into `1..=300` (both bounds, in-range values verbatim).
        for (raw, expected) in [
            (None, None),
            (Some(0), Some(1)),
            (Some(1), Some(1)),
            (Some(12), Some(12)),
            (Some(24), Some(24)),
            (Some(300), Some(300)),
            (Some(301), Some(300)),
            (Some(999), Some(300)),
            (Some(u16::MAX), Some(300)),
        ] {
            assert_eq!(
                clamp_split_edit_frames(raw),
                expected,
                "clamp_split_edit_frames({raw:?})"
            );
        }

        let mut settings = Settings::default();
        assert_eq!(settings.split_edit_frames, None);
        assert_eq!(
            split_edit_frames_effective(&settings),
            DEFAULT_SPLIT_EDIT_FRAMES
        );
        assert_eq!(split_edit_frames_effective(&settings), 12);
        settings.set_split_edit_frames(Some(24));
        assert_eq!(settings.split_edit_frames, Some(24));
        assert_eq!(split_edit_frames_effective(&settings), 24);
        settings.set_split_edit_frames(Some(0));
        assert_eq!(settings.split_edit_frames, Some(MIN_SPLIT_EDIT_FRAMES));
        settings.set_split_edit_frames(Some(999));
        assert_eq!(settings.split_edit_frames, Some(MAX_SPLIT_EDIT_FRAMES));
        settings.set_split_edit_frames(None);
        assert_eq!(settings.split_edit_frames, None);
        assert_eq!(split_edit_frames_effective(&settings), 12);
        // Direct assignment bypasses the setter; `sanitize_all`
        // fixes it, and the effective helper re-clamps regardless.
        settings.split_edit_frames = Some(0);
        assert_eq!(
            split_edit_frames_effective(&settings),
            MIN_SPLIT_EDIT_FRAMES
        );
        settings.sanitize_all();
        assert_eq!(settings.split_edit_frames, Some(MIN_SPLIT_EDIT_FRAMES));
        settings.split_edit_frames = Some(999);
        assert_eq!(
            split_edit_frames_effective(&settings),
            MAX_SPLIT_EDIT_FRAMES
        );
        settings.sanitize_all();
        assert_eq!(settings.split_edit_frames, Some(MAX_SPLIT_EDIT_FRAMES));

        // Round-trip when set: present as a number; unset stays
        // present as `null` (sibling `Option` pattern, no
        // `skip_serializing_if`).
        settings.set_split_edit_frames(Some(24));
        let text = serde_json::to_string_pretty(&settings)
            .expect("split-edit settings serialize");
        assert!(
            text.contains("\"split_edit_frames\": 24"),
            "json: {text}"
        );
        let parsed: Settings =
            serde_json::from_str(&text).expect("split-edit settings JSON parses back");
        assert_eq!(parsed, settings);
        let lenient =
            settings_from_json_lenient(&text).expect("lenient split-edit import parses");
        assert_eq!(lenient, settings);

        settings.set_split_edit_frames(None);
        let text = serde_json::to_string_pretty(&settings)
            .expect("split-edit unset settings serialize");
        assert!(
            text.contains("\"split_edit_frames\": null"),
            "json: {text}"
        );
        let parsed: Settings =
            serde_json::from_str(&text).expect("split-edit unset JSON parses back");
        assert_eq!(parsed, settings);

        // Legacy JSON without the field (and the empty object) ->
        // `None`, by raw parse and by file load alike, so old
        // settings files keep the `12` downstream default.
        for json in [r#"{"language": "fr"}"#, "{}"] {
            let legacy: Settings =
                serde_json::from_str(json).expect("legacy split-edit-less JSON parses");
            assert_eq!(legacy.split_edit_frames, None, "json: {json}");
        }

        let dir = temp_dir("split-edit-frames");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        std::fs::write(&path, r#"{"language": "fr", "theme_dark": false}"#)
            .expect("write legacy split-edit-less file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.language, "fr");
        assert_eq!(loaded.split_edit_frames, None);

        std::fs::write(&path, r#"{"split_edit_frames": 42}"#)
            .expect("write split-edit file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.split_edit_frames, Some(42));

        std::fs::write(&path, r#"{"split_edit_frames": null}"#)
            .expect("write split-edit null file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.split_edit_frames, None);

        // Out-of-range JSON clamps in the `f64` widening
        // deserializer itself (raw parse, no sanitize pass), so
        // `0`/`-5`/`999`/`1e30` never fail the whole file; a
        // fractional value truncates after clamping.
        for (json, expected) in [
            (r#"{"split_edit_frames": 0}"#, Some(1u16)),
            (r#"{"split_edit_frames": -5}"#, Some(1u16)),
            (r#"{"split_edit_frames": 999}"#, Some(300u16)),
            (r#"{"split_edit_frames": 1e30}"#, Some(300u16)),
            (r#"{"split_edit_frames": 12.9}"#, Some(12u16)),
        ] {
            let parsed: Settings =
                serde_json::from_str(json).expect("out-of-range split-edit JSON parses");
            assert_eq!(parsed.split_edit_frames, expected, "json: {json}");
        }

        // The settings-window "Editing" heading belongs to the
        // General tab (tab 0), whose block does no device
        // enumeration.
        assert_eq!(tab_for_group_title("Editing"), 0);
        assert_eq!(SETTINGS_TABS[tab_for_group_title("Editing")], "General");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn collab_display_name_sanitize_setter_and_legacy_default() {
        // T3118 (B3-2a): 40-char cap mirrored from the room server,
        // pure sanitizer table, setter, sanitize_all, serde round-trip
        // and missing-field legacy default.
        assert_eq!(MAX_COLLAB_DISPLAY_NAME_CHARS, 40);

        assert_eq!(sanitize_collab_display_name(""), "");
        assert_eq!(sanitize_collab_display_name("   \t\n "), "");
        assert_eq!(
            sanitize_collab_display_name("Ada Lovelace"),
            "Ada Lovelace"
        );
        assert_eq!(
            sanitize_collab_display_name("  Ada   \t  Lovelace  "),
            "Ada Lovelace",
            "whitespace runs collapse to one space and ends trim"
        );
        assert_eq!(
            sanitize_collab_display_name("Ada\u{0007}Lovelace"),
            "AdaLovelace",
            "control characters are dropped, not turned into spaces"
        );
        let long = "é".repeat(60);
        let capped = sanitize_collab_display_name(&long);
        assert_eq!(capped.chars().count(), MAX_COLLAB_DISPLAY_NAME_CHARS);
        assert_eq!(capped, "é".repeat(40), "truncation is char-safe");
        // A space landing exactly at the 40-char cut is trimmed.
        let cut_space = format!("{} {}", "a".repeat(39), "bbbb");
        assert_eq!(
            sanitize_collab_display_name(&cut_space),
            "a".repeat(39)
        );

        let mut settings = Settings::default();
        assert_eq!(settings.collab_display_name, "");
        settings.set_collab_display_name("  Ada   Lovelace ");
        assert_eq!(settings.collab_display_name, "Ada Lovelace");
        settings.collab_display_name = format!(" {} ", "x".repeat(50));
        settings.sanitize_all();
        assert_eq!(settings.collab_display_name, "x".repeat(40));
        settings.set_collab_display_name("   ");
        assert_eq!(
            settings.collab_display_name, "",
            "blank stays empty (no Unknown baked into Settings)"
        );

        settings.set_collab_display_name("Ada Lovelace");
        let text = serde_json::to_string_pretty(&settings).expect("collab name serializes");
        assert!(
            text.contains("\"collab_display_name\": \"Ada Lovelace\""),
            "json: {text}"
        );
        let parsed: Settings =
            serde_json::from_str(&text).expect("collab name JSON parses back");
        assert_eq!(parsed, settings);
        let lenient = settings_from_json_lenient(&text).expect("lenient collab name parses");
        assert_eq!(lenient, settings);

        // Legacy JSON without the field -> empty (no Unknown baked in).
        for json in [r#"{"language": "fr"}"#, "{}"] {
            let legacy: Settings =
                serde_json::from_str(json).expect("legacy name-less JSON parses");
            assert_eq!(legacy.collab_display_name, "", "json: {json}");
        }

        // File load sanitizes a dirty stored value.
        let dir = temp_dir("collab-display-name");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::write(&path, r#"{"collab_display_name": "  Grace   Hopper  "}"#)
            .expect("write name settings file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.collab_display_name, "Grace Hopper");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loudness_target_settings_window_presets_and_combo_labels() {
        // T3007: the settings-window preset list is a deliberate
        // copy of the inspector's (module independence, like the
        // T2928 bounds), so pin id/label/target against it and
        // against the literal web values.
        assert_eq!(
            LOUDNESS_TARGET_PRESET_OPTIONS.len(),
            crate::inspector::LOUDNESS_TARGET_PRESETS.len()
        );
        for (option, preset) in LOUDNESS_TARGET_PRESET_OPTIONS
            .iter()
            .zip(crate::inspector::LOUDNESS_TARGET_PRESETS.iter())
        {
            assert_eq!(option.id, preset.id);
            assert_eq!(option.label, preset.label);
            assert_eq!(option.target_lufs, preset.target_lufs);
        }
        assert_eq!(
            LOUDNESS_TARGET_PRESET_OPTIONS
                .iter()
                .map(|preset| preset.target_lufs)
                .collect::<Vec<_>>(),
            vec![-14.0, -16.0, -23.0]
        );

        // Combo-label honesty (T3007 documented choice): untouched
        // `None` reads as the followed System default, while an
        // explicit `Some(-14.0)` (what picking the streaming
        // preset stores) reads as that preset — same effective
        // `-14`, distinct stored value and label.
        let translate = |key: &str| key.to_owned();
        let mut settings = Settings::default();
        assert_eq!(settings.loudness_target_lufs, None);
        assert_eq!(
            loudness_target_combo_label(&settings, &translate),
            "System default (-14 LUFS)"
        );
        assert_eq!(
            effective_loudness_target_lufs(&settings),
            DEFAULT_LOUDNESS_TARGET_LUFS
        );

        settings.set_loudness_target_lufs(Some(-14.0));
        assert_eq!(settings.loudness_target_lufs, Some(-14.0));
        assert_eq!(
            loudness_target_combo_label(&settings, &translate),
            "-14 LUFS · streaming"
        );
        assert_eq!(effective_loudness_target_lufs(&settings), -14.0);

        settings.set_loudness_target_lufs(Some(-16.0));
        assert_eq!(
            loudness_target_combo_label(&settings, &translate),
            "-16 LUFS · podcast"
        );
        settings.set_loudness_target_lufs(Some(-23.0));
        assert_eq!(
            loudness_target_combo_label(&settings, &translate),
            "-23 LUFS · broadcast"
        );

        // Non-preset stored values read as custom from the value
        // itself (no persisted custom flag in Settings).
        settings.set_loudness_target_lufs(Some(-18.5));
        assert_eq!(
            loudness_target_combo_label(&settings, &translate),
            "-18.5 LUFS (custom)"
        );

        // Back to untouched: the System-default entry's `None`.
        settings.set_loudness_target_lufs(None);
        assert_eq!(
            loudness_target_combo_label(&settings, &translate),
            "System default (-14 LUFS)"
        );

        // Direct assignment bypassing the setter: the label shows
        // the re-clamped effective value as custom, and a
        // non-finite `Some` keeps the `(custom)` wording at the
        // `-14` fallback instead of reading as System default.
        settings.loudness_target_lufs = Some(999.0);
        assert_eq!(
            loudness_target_combo_label(&settings, &translate),
            "-5.0 LUFS (custom)"
        );
        settings.loudness_target_lufs = Some(f64::NAN);
        assert_eq!(
            loudness_target_combo_label(&settings, &translate),
            "-14.0 LUFS (custom)"
        );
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

    #[test]
    fn window_size_clamps_in_setter_sanitize_and_loaded_json() {
        // Bounds: width 640..=7680, height 480..=4320 (8K UHD max);
        // non-finite -> defaults 1440/900, finite out-of-range -> bound.
        assert_eq!(clamp_window_width(f32::NAN), DEFAULT_WINDOW_WIDTH);
        assert_eq!(clamp_window_height(f32::INFINITY), DEFAULT_WINDOW_HEIGHT);
        assert_eq!(clamp_window_width(0.0), MIN_WINDOW_WIDTH);
        assert_eq!(clamp_window_height(0.0), MIN_WINDOW_HEIGHT);
        assert_eq!(clamp_window_width(999_999.0), MAX_WINDOW_WIDTH);
        assert_eq!(clamp_window_height(999_999.0), MAX_WINDOW_HEIGHT);

        let mut settings = Settings::default();
        settings.set_window_size(0.0, 0.0);
        assert_eq!(settings.window_width, MIN_WINDOW_WIDTH);
        assert_eq!(settings.window_height, MIN_WINDOW_HEIGHT);
        settings.set_window_size(999_999.0, 999_999.0);
        assert_eq!(settings.window_width, MAX_WINDOW_WIDTH);
        assert_eq!(settings.window_height, MAX_WINDOW_HEIGHT);
        settings.set_window_size(1024.0, 768.0);
        assert_eq!(settings.window_width, 1024.0);
        assert_eq!(settings.window_height, 768.0);
        // NaN/inf cannot arrive via strict JSON, so non-finite is
        // exercised through the setter (and sanitize_all below).
        settings.set_window_size(f32::NAN, f32::INFINITY);
        assert_eq!(settings.window_width, DEFAULT_WINDOW_WIDTH);
        assert_eq!(settings.window_height, DEFAULT_WINDOW_HEIGHT);
        settings.set_window_size(f32::NEG_INFINITY, -5.0);
        assert_eq!(settings.window_width, DEFAULT_WINDOW_WIDTH);
        assert_eq!(settings.window_height, MIN_WINDOW_HEIGHT);
        // Direct assignment bypasses the setter; sanitize_all fixes it.
        settings.window_width = f32::NAN;
        settings.window_height = 1e30;
        settings.sanitize_all();
        assert_eq!(settings.window_width, DEFAULT_WINDOW_WIDTH);
        assert_eq!(settings.window_height, MAX_WINDOW_HEIGHT);

        let dir = temp_dir("window-size");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        // Huge via JSON must clamp on load, not fail the whole file
        // as corrupt (deserialize_with parses f64 before clamping).
        std::fs::write(
            &path,
            r#"{"window_width": 999999, "window_height": 1e30}"#,
        )
        .expect("write huge file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.window_width, MAX_WINDOW_WIDTH);
        assert_eq!(loaded.window_height, MAX_WINDOW_HEIGHT);
        std::fs::write(&path, r#"{"window_width": 0, "window_height": -12.5}"#)
            .expect("write zero file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.window_width, MIN_WINDOW_WIDTH);
        assert_eq!(loaded.window_height, MIN_WINDOW_HEIGHT);
        // In-range values (including integer JSON) pass through.
        std::fs::write(&path, r#"{"window_width": 1280, "window_height": 720.5}"#)
            .expect("write in-range file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.window_width, 1280.0);
        assert_eq!(loaded.window_height, 720.5);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_maximized_setter_and_loaded_json() {
        let mut settings = Settings::default();
        assert!(!settings.window_maximized);
        settings.set_window_maximized(true);
        assert!(settings.window_maximized);
        settings.set_window_maximized(false);
        assert!(!settings.window_maximized);

        let dir = temp_dir("window-maximized");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::write(&path, r#"{"window_maximized": true}"#).expect("write maximized file");
        assert!(Settings::load_from_path(&path).window_maximized);
        std::fs::write(&path, r#"{"window_maximized": false}"#)
            .expect("write unmaximized file");
        assert!(!Settings::load_from_path(&path).window_maximized);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn initial_window_size_sanitizes_each_dimension_independently() {
        // T1513: builder-facing (u32, u32) derived from the stored
        // f32 fields, per-dimension using this module's existing
        // bounds (width 640..=7680, height 480..=4320), except that
        // unset/sub-min/non-finite -> that dimension's default
        // (1440/900), unlike clamp_window_*'s sub-min -> minimum.
        let mut settings = Settings::default();
        assert_eq!(initial_window_size(&settings), (1440, 900));

        // Unset (0, 0), assigned directly to bypass sanitize_all:
        // both dimensions fall back to the defaults.
        settings.window_width = 0.0;
        settings.window_height = 0.0;
        assert_eq!(initial_window_size(&settings), (1440, 900));
        // The helper does not mutate its input.
        assert_eq!(settings.window_width, 0.0);
        assert_eq!(settings.window_height, 0.0);

        // Valid values are preserved.
        settings.window_width = 1280.0;
        settings.window_height = 720.0;
        assert_eq!(initial_window_size(&settings), (1280, 720));

        // Sub-min/zero falls back per dimension independently:
        // a valid width survives a 0 height and vice versa.
        settings.window_height = 0.0;
        assert_eq!(initial_window_size(&settings), (1280, 900));
        settings.window_width = 0.0;
        settings.window_height = 720.0;
        assert_eq!(initial_window_size(&settings), (1440, 720));
        // Non-zero but sub-minimum (500 < MIN_WINDOW_WIDTH 640,
        // 400 < MIN_WINDOW_HEIGHT 480) -> default, per dimension.
        settings.window_width = 500.0;
        assert_eq!(initial_window_size(&settings), (1440, 720));
        settings.window_width = 1280.0;
        settings.window_height = 400.0;
        assert_eq!(initial_window_size(&settings), (1280, 900));

        // Exact minima are preserved (not treated as unset).
        settings.window_width = MIN_WINDOW_WIDTH;
        settings.window_height = MIN_WINDOW_HEIGHT;
        assert_eq!(initial_window_size(&settings), (640, 480));

        // Over-maximum clamps to the existing per-dimension maxima
        // (7680/4320), including values far past 10000.
        settings.window_width = 20_000.0;
        settings.window_height = 999_999.0;
        assert_eq!(
            initial_window_size(&settings),
            (MAX_WINDOW_WIDTH as u32, MAX_WINDOW_HEIGHT as u32)
        );
        assert_eq!(initial_window_size(&settings), (7680, 4320));

        // Non-finite -> default, per dimension independently.
        settings.window_width = f32::NAN;
        settings.window_height = 720.0;
        assert_eq!(initial_window_size(&settings), (1440, 720));
        settings.window_width = 1280.0;
        settings.window_height = f32::INFINITY;
        assert_eq!(initial_window_size(&settings), (1280, 900));

        // Fractional pixels truncate via the `as u32` cast.
        settings.window_width = 1600.5;
        settings.window_height = 950.25;
        assert_eq!(initial_window_size(&settings), (1600, 950));
    }

    #[test]
    fn initial_window_maximized_returns_stored_field_as_is() {
        let mut settings = Settings::default();
        assert!(!initial_window_maximized(&settings));
        settings.set_window_maximized(true);
        assert!(initial_window_maximized(&settings));
        settings.window_maximized = false;
        assert!(!initial_window_maximized(&settings));
    }

    #[test]
    fn onboarding_state_roundtrip_preserves_progressed_step_and_completed() {
        use crate::onboarding::{OnboardingState, OnboardingStep};

        let dir = temp_dir("onboarding-roundtrip");
        let path = dir.join(SETTINGS_FILE_NAME);

        let mut expected = Settings::default();
        assert_eq!(expected.onboarding_state, OnboardingState::new());
        expected.onboarding_state.advance();
        expected.onboarding_state.advance();
        // Advance twice from `new()`: Welcome -> Format -> Templates,
        // with Welcome and Format recorded completed.
        assert_eq!(
            expected.onboarding_state.current(),
            OnboardingStep::Templates
        );
        assert_eq!(
            expected.onboarding_state.completed,
            vec![OnboardingStep::Welcome, OnboardingStep::Format]
        );

        expected
            .save_to_path(&path)
            .expect("save settings with progressed onboarding");

        let text = std::fs::read_to_string(&path).expect("settings file written");
        assert!(text.contains("\"onboarding_state\""), "json: {text}");
        assert!(text.contains("\"current\": \"Templates\""), "json: {text}");

        // Load runs `sanitize_all`, which re-sanitizes
        // `onboarding_state` (idempotent for a valid state); the
        // progressed value must survive it (and the
        // whole-settings equality) intact.
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded, expected);
        assert_eq!(loaded.onboarding_state, expected.onboarding_state);
        assert_eq!(
            loaded.onboarding_state.current(),
            OnboardingStep::Templates
        );
        assert_eq!(
            loaded.onboarding_state.completed,
            vec![OnboardingStep::Welcome, OnboardingStep::Format]
        );
        assert!(!loaded.onboarding_state.is_complete());
        assert!(loaded.onboarding_state.is_completed(OnboardingStep::Welcome));
        assert!(loaded.onboarding_state.is_completed(OnboardingStep::Format));
        assert!(!loaded.onboarding_state.is_completed(OnboardingStep::Templates));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn onboarding_state_legacy_json_without_field_defaults_to_new() {
        use crate::onboarding::{OnboardingState, OnboardingStep};

        let dir = temp_dir("onboarding-legacy");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        // Pre-T908 shape: no `onboarding_state` key at all.
        std::fs::write(
            &path,
            r#"{"language": "fr", "theme_dark": false}"#,
        )
        .expect("write legacy file without onboarding_state");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.language, "fr");
        assert!(!loaded.theme_dark);
        assert_eq!(loaded.onboarding_state, OnboardingState::new());
        // `Default` delegates to `new()` in onboarding.rs, and serde's
        // `#[serde(default)]` on the field uses that `Default` impl.
        assert_eq!(loaded.onboarding_state, OnboardingState::default());
        assert_eq!(
            loaded.onboarding_state.current(),
            OnboardingStep::Welcome
        );
        assert!(loaded.onboarding_state.completed.is_empty());
        assert!(!loaded.onboarding_state.skip_on_startup);
        assert!(!loaded.onboarding_state.skipped);
        assert!(!loaded.onboarding_state.is_complete());
        assert!(loaded.onboarding_state.should_show_on_startup());

        // Extreme legacy case: empty object (also no field anywhere).
        std::fs::write(&path, "{}").expect("write empty file");
        assert_eq!(
            Settings::load_from_path(&path).onboarding_state,
            OnboardingState::new()
        );
        assert_eq!(Settings::load_from_path(&path), Settings::default());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn onboarding_state_dirty_completed_sanitized_on_load_and_sanitize_all() {
        use crate::onboarding::{OnboardingState, OnboardingStep};

        let dir = temp_dir("onboarding-dirty");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        // Load path: dirty `completed` (duplicates + `Done`) is
        // sanitized after load; other fields are untouched.
        std::fs::write(
            &path,
            r#"{"onboarding_state":{"current":"Templates","completed":["Welcome","Welcome","Done","Format","Done"],"skip_on_startup":true}}"#,
        )
        .expect("write dirty onboarding file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.onboarding_state.current(), OnboardingStep::Templates);
        assert_eq!(
            loaded.onboarding_state.completed,
            vec![OnboardingStep::Welcome, OnboardingStep::Format]
        );
        assert!(loaded.onboarding_state.skip_on_startup);
        assert!(!loaded.onboarding_state.skipped);

        // Belt-and-braces path (T1226): direct assignment bypasses
        // serde's `deserialize_with`, so `sanitize_all` itself must
        // clean the same dirty shape (and be idempotent).
        let mut settings = Settings {
            onboarding_state: OnboardingState {
                current: OnboardingStep::Templates,
                completed: vec![
                    OnboardingStep::Shortcuts,
                    OnboardingStep::Done,
                    OnboardingStep::Welcome,
                    OnboardingStep::Shortcuts,
                ],
                skip_on_startup: true,
                skipped: false,
                seen_coach_marks: Vec::new(),
                persona: None,
            },
            ..Default::default()
        };
        settings.sanitize_all();
        assert_eq!(
            settings.onboarding_state.completed,
            vec![OnboardingStep::Shortcuts, OnboardingStep::Welcome]
        );
        assert_eq!(settings.onboarding_state.current(), OnboardingStep::Templates);
        assert!(settings.onboarding_state.skip_on_startup);
        let once = settings.clone();
        settings.sanitize_all();
        assert_eq!(settings, once);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "needs audio device: manual only (cpal output enumeration crashes device-less CI runners; see TEST-CRASH-HUNT); CI device-less runner cpal crash 2026-12-14 (exit 139 @25003ee); manual run: cargo test -p openreel-native-editor -- --ignored settings_window_smoke_renders_new_groups_without_input"]
    fn settings_window_smoke_renders_new_groups_without_input() {
        // T1202 logical smoke (existing egui harness pattern, cf.
        // about.rs/crop.rs): one headless frame with no input must
        // render every group (Export/Voiceover/Whisper/MCP/Render
        // cache/Window,
        // including the DragValues, the format combo, the checkbox,
        // the Whisper text edits, the render-cache text edit +
        // GB DragValue, and the display-only labels) and
        // leave settings untouched — changed == false, so app.rs's
        // wrapper would not save. The Whisper/render-cache locals
        // are seeded from the stored values and only pushed back on
        // `response.changed()`, so no-input rendering must not
        // re-trim or clear them (and must not rewrite the stored
        // render-cache bytes through the GB round-trip).
        // Includes a stored "mov" export_format, which the combo
        // displays as the current selection even though it is not
        // an offered option (export_format_options is mp4/mkv only).
        let ctx = egui::Context::default();
        let mut settings = Settings {
            export_format: "mov".to_string(),
            autosave_interval_sec: 600,
            last_export_dir: Some("/tmp/exports".to_string()),
            last_open_dir: Some("/tmp/projects".to_string()),
            voiceover_device: Some("USB Mic".to_string()),
            audio_output_device: Some("USB Headphones".to_string()),
            default_audio_channels: Some("mono".to_string()),
            whisper_model_path: Some("/tmp/ggml-tiny.bin".to_string()),
            whisper_language: Some("de".to_string()),
            whisper_cli_path: Some("/opt/whisper-cli".to_string()),
            render_cache_dir: Some("/tmp/render-cache".to_string()),
            render_cache_max_bytes: 10 * 1024 * 1024 * 1024,
            render_cache_enabled: false,
            mcp_allowed_roots: vec!["/tmp/mcp-a".to_string(), "/tmp/mcp-b".to_string()],
            ..Settings::default()
        };
        let before = settings.clone();
        let mut open = true;
        let mut changed = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            changed = render_settings_window(ctx, &mut settings, &mut open, |key: &str| {
                key.to_owned()
            });
        });
        assert!(open, "rendering without a close click keeps window open");
        assert!(!changed, "no input events must not change settings");
        assert_eq!(settings, before);
        assert_eq!(
            settings.mcp_allowed_roots,
            vec!["/tmp/mcp-a".to_string(), "/tmp/mcp-b".to_string()]
        );
        assert_eq!(settings.export_format, "mov");
        // T1755 rows render without input: the interval DragValue,
        // the output-device picker combo + enumerated summary
        // and the channels combo leave their fields untouched.
        assert_eq!(settings.autosave_interval_sec, 600);
        assert_eq!(
            settings.audio_output_device.as_deref(),
            Some("USB Headphones")
        );
        assert_eq!(settings.default_audio_channels.as_deref(), Some("mono"));
        assert_eq!(
            settings.whisper_model_path.as_deref(),
            Some("/tmp/ggml-tiny.bin")
        );
        assert_eq!(settings.whisper_language.as_deref(), Some("de"));
        assert_eq!(
            settings.whisper_cli_path.as_deref(),
            Some("/opt/whisper-cli")
        );
        assert_eq!(
            settings.render_cache_dir.as_deref(),
            Some("/tmp/render-cache")
        );
        assert_eq!(settings.render_cache_max_bytes, 10 * 1024 * 1024 * 1024);
        assert!(!settings.render_cache_enabled);
    }

    #[test]
    fn settings_tabs_and_group_title_mapping() {
        // T1991 pure helpers (render wiring deferred — see
        // SETTINGS_TABS): the tab names are exactly the AUDIT
        // §3.11.1 shell order, every tab name maps to its own
        // index, and each section heading actually present in
        // `show_settings_window` maps to its documented tab.
        // The existing no-input smokes above need no adaptation:
        // with no render change they still render on the single
        // (default-tab-equivalent) column and assert the same
        // fields are preserved.
        assert_eq!(SETTINGS_TABS.len(), 5);
        assert_eq!(SETTINGS_TABS[0], "General");
        assert_eq!(SETTINGS_TABS[1], "Audio");
        assert_eq!(SETTINGS_TABS[2], "Export");
        assert_eq!(SETTINGS_TABS[3], "AI");
        assert_eq!(SETTINGS_TABS[4], "System");
        for (index, name) in SETTINGS_TABS.iter().enumerate() {
            assert_eq!(tab_for_group_title(name), index, "tab name: {name}");
        }
        for (title, expected_tab, expected_name) in [
            // Unnamed top block (Language/Theme/Autosave): no
            // heading of its own, so the General default covers it.
            ("General", 0, "General"),
            ("Language", 0, "General"),
            ("", 0, "General"),
            ("No such group", 0, "General"),
            ("Audio", 1, "Audio"),
            ("Voiceover", 1, "Audio"),
            ("Loudness", 1, "Audio"),
            ("Export", 2, "Export"),
            ("AI", 3, "AI"),
            ("Whisper", 3, "AI"),
            ("System", 4, "System"),
            ("MCP", 4, "System"),
            ("Render cache", 4, "System"),
            ("Window", 4, "System"),
        ] {
            let tab = tab_for_group_title(title);
            assert_eq!(tab, expected_tab, "title: {title}");
            assert_eq!(SETTINGS_TABS[tab], expected_name, "title: {title}");
            assert!(tab < SETTINGS_TABS.len(), "title: {title}");
        }
        // Surrounding whitespace does not change the mapping.
        assert_eq!(tab_for_group_title("  Whisper  "), 3);
        assert_eq!(tab_for_group_title(" Render cache "), 4);
    }

    #[test]
    fn settings_current_tab_temp_default_set_and_clamp() {
        // T2068: the deferred T1991 tab render reads its index from
        // egui temp data (`SETTINGS_TAB_TEMP_ID_STR`, mirroring the
        // `about.rs` `insert_temp`/`get_temp` pattern). A fresh
        // headless context has nothing stored, so the default is
        // tab 0 ("General").
        assert_eq!(SETTINGS_TAB_TEMP_ID_STR, "openeditor.settings.tab");
        let ctx = egui::Context::default();
        assert_eq!(settings_current_tab(&ctx), 0);

        // A valid index round-trips unchanged.
        set_settings_current_tab(&ctx, 3);
        assert_eq!(settings_current_tab(&ctx), 3);
        assert_eq!(SETTINGS_TABS[settings_current_tab(&ctx)], "AI");

        // T2117: reset returns the selected tab to the default
        // (`0`, "General") — tab state only, no `Settings` involved.
        set_settings_current_tab(&ctx, 3);
        assert_eq!(settings_current_tab(&ctx), 3);
        reset_settings_current_tab(&ctx);
        assert_eq!(settings_current_tab(&ctx), 0);
        assert_eq!(SETTINGS_TABS[settings_current_tab(&ctx)], "General");

        // Out-of-range indices clamp to the last tab
        // (`SETTINGS_TABS.len() - 1` == 4, "System") instead of
        // indexing past `SETTINGS_TABS`.
        let last = SETTINGS_TABS.len() - 1;
        assert_eq!(last, 4);
        set_settings_current_tab(&ctx, 999);
        assert_eq!(settings_current_tab(&ctx), last);
        set_settings_current_tab(&ctx, usize::MAX);
        assert_eq!(settings_current_tab(&ctx), last);
        assert!(settings_current_tab(&ctx) < SETTINGS_TABS.len());

        // The getter clamps too: a raw out-of-range temp value
        // written directly (bypassing the setter) still reads
        // back as the last tab, never `>= SETTINGS_TABS.len()`.
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("openeditor.settings.tab"), 999usize);
        });
        assert_eq!(settings_current_tab(&ctx), last);
    }

    #[test]
    fn install_font_request_temp_defaults_false_and_takes_once() {
        // T2323: the System-tab "Install font…" latch defaults
        // false, one request yields exactly one `true` take, and
        // the Fonts heading groups under the System tab (4).
        assert_eq!(
            SETTINGS_INSTALL_FONT_TEMP_ID_STR,
            "openeditor.settings.install_font_requested"
        );
        let ctx = egui::Context::default();
        assert!(!take_install_font_requested(&ctx));
        request_install_font(&ctx);
        assert!(take_install_font_requested(&ctx));
        assert!(!take_install_font_requested(&ctx));
        assert_eq!(tab_for_group_title("Fonts"), 4);
    }

    #[test]
    fn pick_cache_dir_request_temp_defaults_false_and_takes_once() {
        // T2448: the render-cache "Browse…" latch mirrors the
        // install-font latch above: own id string, defaults
        // false, one request yields exactly one `true` take, and
        // taking it does not disturb the install-font latch.
        assert_eq!(
            SETTINGS_PICK_CACHE_DIR_TEMP_ID_STR,
            "openeditor.settings.pick_cache_dir_requested"
        );
        let ctx = egui::Context::default();
        assert!(!take_pick_cache_dir_requested(&ctx));
        request_pick_cache_dir(&ctx);
        request_install_font(&ctx);
        assert!(take_pick_cache_dir_requested(&ctx));
        assert!(!take_pick_cache_dir_requested(&ctx));
        // Independent id: the font request is still latched.
        assert!(take_install_font_requested(&ctx));
        assert!(!take_install_font_requested(&ctx));
    }

    #[test]
    fn cache_dir_from_pick_table() {
        // T2448: pure core of the app-side picker apply. A cancel
        // (`None`) maps to `None` = keep the stored directory
        // (the caller applies only on `Some`); a pick maps to its
        // lossy string, which the setter then trims.
        assert_eq!(cache_dir_from_pick(None), None);
        // Separator-free literals are platform-stable; multi-
        // component expectations go through the same lossy
        // conversion (Windows renders `\` separators).
        assert_eq!(
            cache_dir_from_pick(Some(PathBuf::from("render-cache"))),
            Some("render-cache".to_string())
        );
        let multi = PathBuf::from("relative").join("cache");
        assert_eq!(
            cache_dir_from_pick(Some(multi.clone())),
            Some(multi.to_string_lossy().into_owned())
        );
        assert_eq!(
            cache_dir_from_pick(Some(PathBuf::from(""))),
            Some(String::new())
        );
        // End-to-end with the real setter: cancel keeps, pick sets.
        let mut settings = Settings::default();
        settings.set_render_cache_dir(Some("old-cache".to_string()));
        if let Some(dir) = cache_dir_from_pick(None) {
            settings.set_render_cache_dir(Some(dir));
        }
        assert_eq!(settings.render_cache_dir.as_deref(), Some("old-cache"));
        if let Some(dir) = cache_dir_from_pick(Some(PathBuf::from("new-cache"))) {
            settings.set_render_cache_dir(Some(dir));
        }
        assert_eq!(settings.render_cache_dir.as_deref(), Some("new-cache"));
    }

    #[test]
    fn settings_tab_title_at_and_current_tab_title() {
        // T2168: `settings_tab_title_at` is the unclamped accessor
        // (`SETTINGS_TABS.get(index).copied()`): every valid index
        // yields its tab title, and any out-of-range index —
        // including the first past the end and `usize::MAX` —
        // yields `None` rather than clamping to a neighbour.
        for (index, name) in SETTINGS_TABS.iter().enumerate() {
            assert_eq!(settings_tab_title_at(index), Some(*name), "index: {index}");
            assert_eq!(settings_tab_title_at(index).unwrap(), *name, "index: {index}");
        }
        assert_eq!(settings_tab_title_at(0), Some("General"));
        assert_eq!(settings_tab_title_at(SETTINGS_TABS.len() - 1), Some("System"));
        assert_eq!(settings_tab_title_at(SETTINGS_TABS.len()), None);
        assert_eq!(settings_tab_title_at(999), None);
        assert_eq!(settings_tab_title_at(usize::MAX), None);

        // `settings_current_tab_title` always returns a title: a
        // fresh context defaults to tab 0 ("General", the
        // documented fallback / `tab_for_group_title` default),
        // and each selected tab round-trips through both
        // accessors.
        let ctx = egui::Context::default();
        assert_eq!(settings_current_tab(&ctx), 0);
        assert_eq!(settings_current_tab_title(&ctx), "General");
        assert_eq!(
            settings_current_tab_title(&ctx),
            settings_tab_title_at(settings_current_tab(&ctx)).unwrap()
        );
        for (index, name) in SETTINGS_TABS.iter().enumerate() {
            set_settings_current_tab(&ctx, index);
            assert_eq!(settings_current_tab(&ctx), index, "index: {index}");
            assert_eq!(settings_current_tab_title(&ctx), *name, "index: {index}");
        }

        // Out-of-range selection clamps to the last tab
        // ("System") instead of hitting the "General" fallback:
        // the fallback only applies when the clamped index has
        // no entry at all.
        set_settings_current_tab(&ctx, 999);
        assert_eq!(settings_current_tab(&ctx), SETTINGS_TABS.len() - 1);
        assert_eq!(settings_current_tab_title(&ctx), "System");
        set_settings_current_tab(&ctx, usize::MAX);
        assert_eq!(settings_current_tab_title(&ctx), "System");

        // The getter clamps too: a raw out-of-range temp value
        // written directly (bypassing the setter) still yields
        // the last tab's title, never a panic or the fallback.
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("openeditor.settings.tab"), 999usize);
        });
        assert_eq!(settings_current_tab_title(&ctx), "System");

        // T2117 reset returns the title to the default as well.
        set_settings_current_tab(&ctx, 3);
        assert_eq!(settings_current_tab_title(&ctx), "AI");
        reset_settings_current_tab(&ctx);
        assert_eq!(settings_current_tab(&ctx), 0);
        assert_eq!(settings_current_tab_title(&ctx), "General");
    }

    #[test]
    #[ignore = "needs audio device: manual only (cpal output enumeration crashes device-less CI runners; see TEST-CRASH-HUNT); manual run: cargo test -p openreel-native-editor -- --ignored settings_window_smoke_audio_tab_picker_preserves_stored_device"]
    fn settings_window_smoke_audio_tab_picker_preserves_stored_device() {
        // T2303 (MIGRATION 3.9.5): the Audio-tab output-device
        // picker renders over `enumerate_output_devices()` and a
        // no-input frame must leave settings untouched — in
        // particular a remembered device name that enumeration does
        // not currently offer (unplugged) is kept verbatim (the
        // draft only reaches `set_audio_output_device` on an actual
        // pick), so `changed == false` and the app does not save.
        // Quarantined like the other enumeration-reaching smokes:
        // cpal enumeration crashes device-less CI runners.
        let ctx = egui::Context::default();
        set_settings_current_tab(&ctx, 1);
        assert_eq!(SETTINGS_TABS[settings_current_tab(&ctx)], "Audio");
        let mut settings = Settings {
            audio_output_device: Some("USB Headphones".to_string()),
            ..Settings::default()
        };
        let before = settings.clone();
        let mut open = true;
        let mut changed = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            changed = render_settings_window(ctx, &mut settings, &mut open, |key: &str| {
                key.to_owned()
            });
        });
        assert!(open, "rendering without a close click keeps window open");
        assert!(!changed, "no input events must not change settings");
        assert_eq!(settings, before);
        assert_eq!(
            settings.audio_output_device.as_deref(),
            Some("USB Headphones")
        );
        assert_eq!(settings_current_tab(&ctx), 1);
    }

    #[test]
    #[ignore = "needs audio device: manual only (cpal output enumeration crashes device-less CI runners; see TEST-CRASH-HUNT); manual run: cargo test -p openreel-native-editor -- --ignored settings_window_smoke_audio_tab_loudness_row_preserves_stored_target"]
    fn settings_window_smoke_audio_tab_loudness_row_preserves_stored_target() {
        // T3007 (MIGRATION follow-up to T2928): the Audio-tab
        // Loudness rows (preset combo + custom DragValue) render
        // in the same tab block that enumerates output devices,
        // so this smoke is quarantined like the T2303 picker
        // smoke above. A no-input frame must leave the stored
        // target untouched in all three representations: untouched
        // `None` (the DragValue only *displays* the effective
        // `-14`, it must not write `Some(-14.0)`), explicit
        // `Some(-14.0)` (the streaming preset pin), and a custom
        // `Some(-18.5)` — so `changed == false` and the app does
        // not save.
        for stored in [None, Some(-14.0), Some(-18.5)] {
            let ctx = egui::Context::default();
            set_settings_current_tab(&ctx, 1);
            assert_eq!(SETTINGS_TABS[settings_current_tab(&ctx)], "Audio");
            let mut settings = Settings {
                loudness_target_lufs: stored,
                ..Settings::default()
            };
            let before = settings.clone();
            let mut open = true;
            let mut changed = false;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                changed = render_settings_window(ctx, &mut settings, &mut open, |key: &str| {
                    key.to_owned()
                });
            });
            assert!(open, "rendering without a close click keeps window open");
            assert!(!changed, "no input events must not change settings");
            assert_eq!(settings, before);
            assert_eq!(settings.loudness_target_lufs, stored);
            assert_eq!(settings_current_tab(&ctx), 1);
        }
    }

    #[test]
    fn settings_window_smoke_general_tab_split_edit_row_preserves_stored_frames() {
        // T3073: the Editing row lives on the General tab, which
        // never renders the Audio block's
        // `enumerate_output_devices()` call, so — like the Export
        // smoke below — this smoke is deliberately NOT ignored
        // (no cpal device enumeration is reached). A no-input
        // frame must leave the stored value untouched in all
        // representations: untouched `None` (the DragValue only
        // *displays* the effective `12`, it must not write
        // `Some(12)`), the `Some(12)` pin, and a custom
        // `Some(42)` — so `changed == false` and the app does
        // not save.
        for stored in [None, Some(12), Some(42)] {
            let ctx = egui::Context::default();
            set_settings_current_tab(&ctx, 0);
            assert_eq!(SETTINGS_TABS[settings_current_tab(&ctx)], "General");
            let mut settings = Settings {
                split_edit_frames: stored,
                ..Settings::default()
            };
            let before = settings.clone();
            let mut open = true;
            let mut changed = false;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                changed = render_settings_window(ctx, &mut settings, &mut open, |key: &str| {
                    key.to_owned()
                });
            });
            assert!(open, "rendering without a close click keeps window open");
            assert!(!changed, "no input events must not change settings");
            assert_eq!(settings, before);
            assert_eq!(settings.split_edit_frames, stored);
            assert_eq!(
                split_edit_frames_effective(&settings),
                stored.unwrap_or(DEFAULT_SPLIT_EDIT_FRAMES)
            );
            assert_eq!(settings_current_tab(&ctx), 0);
        }
    }

    #[test]
    fn settings_window_smoke_export_tab_without_input_skips_voiceover_enumeration() {
        // T2070 tab-render smoke, deliberately NOT ignored,
        // unlike the quarantined settings-window smokes above
        // and below. Those render the default tab and so reach
        // the Voiceover block, which calls
        // enumerate_output_devices and needs an audio device.
        // This test presets the temp tab to 2 before the frame,
        // so the Voiceover guard is false, that block never
        // renders, enumeration never runs, and no audio device
        // is needed. Only the tab row and the Export block
        // render, and a no-input frame must leave settings and
        // the selected tab untouched.
        let ctx = egui::Context::default();
        assert_eq!(settings_current_tab(&ctx), 0);
        set_settings_current_tab(&ctx, 2);
        assert_eq!(settings_current_tab(&ctx), 2);
        assert_eq!(SETTINGS_TABS[settings_current_tab(&ctx)], "Export");
        let mut settings = Settings {
            export_format: "mov".to_string(),
            last_export_dir: Some("/tmp/exports".to_string()),
            last_open_dir: Some("/tmp/projects".to_string()),
            voiceover_device: Some("USB Mic".to_string()),
            audio_output_device: Some("USB Headphones".to_string()),
            whisper_model_path: Some("/tmp/ggml-tiny.bin".to_string()),
            render_cache_max_bytes: 10 * 1024 * 1024 * 1024,
            ..Settings::default()
        };
        let before = settings.clone();
        let mut open = true;
        let mut changed = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            changed = render_settings_window(ctx, &mut settings, &mut open, |key: &str| {
                key.to_owned()
            });
        });
        assert!(open, "rendering without a close click keeps window open");
        assert!(!changed, "no input events must not change settings");
        assert_eq!(settings, before);
        assert_eq!(settings_current_tab(&ctx), 2);
    }

    #[test]
    fn render_cache_bounds_mirror_panel_consts_and_defaults() {
        // T1655: the settings bounds/default are deliberately
        // duplicated literals (module independence, like the
        // voiceover/window mirrors), so pin them against the
        // panel's own consts — both the LIMIT names and the
        // shared-settings CAP aliases — to catch drift. The
        // panel is the authority: 512 MiB..=2 TiB, default
        // 20 GiB (not a settings-local 0..=1 TB range).
        assert_eq!(
            MIN_RENDER_CACHE_MAX_BYTES,
            crate::render_cache_panel::MIN_LIMIT_BYTES
        );
        assert_eq!(
            MIN_RENDER_CACHE_MAX_BYTES,
            crate::render_cache_panel::MIN_CAP_BYTES
        );
        assert_eq!(MIN_RENDER_CACHE_MAX_BYTES, 512 * 1024 * 1024);
        assert_eq!(
            DEFAULT_RENDER_CACHE_MAX_BYTES,
            crate::render_cache_panel::DEFAULT_LIMIT_BYTES
        );
        assert_eq!(
            DEFAULT_RENDER_CACHE_MAX_BYTES,
            crate::render_cache_panel::DEFAULT_CAP_BYTES
        );
        assert_eq!(DEFAULT_RENDER_CACHE_MAX_BYTES, 20 * 1024 * 1024 * 1024);
        assert_eq!(
            MAX_RENDER_CACHE_MAX_BYTES,
            crate::render_cache_panel::MAX_LIMIT_BYTES
        );
        assert_eq!(
            MAX_RENDER_CACHE_MAX_BYTES,
            crate::render_cache_panel::MAX_CAP_BYTES
        );
        assert_eq!(
            MAX_RENDER_CACHE_MAX_BYTES,
            2 * 1024 * 1024 * 1024 * 1024
        );
        assert_eq!(RENDER_CACHE_BYTES_PER_GB, 1_000_000_000.0);
        // Fresh panel state and fresh settings agree on the
        // default limit (logical panel smoke: constructing a
        // panel state is lazy/no-walk, so this touches no disk).
        let panel = crate::render_cache_panel::RenderCachePanelState::new(
            PathBuf::from("/tmp/render-cache"),
        );
        assert_eq!(panel.limit_bytes, Settings::default().render_cache_max_bytes);
    }

    #[test]
    fn render_cache_setters_trim_clamp_and_sanitize_all() {
        let mut settings = Settings::default();
        // Dir setter: trim, blank/`None` -> `None` (whisper
        // setter pattern via `trimmed_option`).
        settings.set_render_cache_dir(Some("  /tmp/render-cache  ".to_string()));
        assert_eq!(
            settings.render_cache_dir.as_deref(),
            Some("/tmp/render-cache")
        );
        settings.set_render_cache_dir(Some("   ".to_string()));
        assert_eq!(settings.render_cache_dir, None);
        settings.set_render_cache_dir(Some("".to_string()));
        assert_eq!(settings.render_cache_dir, None);
        settings.set_render_cache_dir(None);
        assert_eq!(settings.render_cache_dir, None);

        // Max-bytes setter: panel clamp, so `0` is NOT
        // unlimited — it clamps up to the 512 MiB minimum
        // (mirrors `render_cache_panel::clamp_limit_bytes(0)`),
        // and huge values clamp down to 2 TiB.
        assert_eq!(
            clamp_render_cache_max_bytes(0),
            MIN_RENDER_CACHE_MAX_BYTES
        );
        assert_eq!(
            clamp_render_cache_max_bytes(1),
            MIN_RENDER_CACHE_MAX_BYTES
        );
        assert_eq!(
            clamp_render_cache_max_bytes(u64::MAX),
            MAX_RENDER_CACHE_MAX_BYTES
        );
        assert_eq!(
            clamp_render_cache_max_bytes(DEFAULT_RENDER_CACHE_MAX_BYTES),
            DEFAULT_RENDER_CACHE_MAX_BYTES
        );
        settings.set_render_cache_max_bytes(0);
        assert_eq!(
            settings.render_cache_max_bytes,
            MIN_RENDER_CACHE_MAX_BYTES
        );
        settings.set_render_cache_max_bytes(u64::MAX);
        assert_eq!(
            settings.render_cache_max_bytes,
            MAX_RENDER_CACHE_MAX_BYTES
        );
        settings.set_render_cache_max_bytes(600_000_000);
        assert_eq!(settings.render_cache_max_bytes, 600_000_000);

        // Enabled setter (plain bool, like the muted toggle).
        assert!(settings.render_cache_enabled);
        settings.set_render_cache_enabled(false);
        assert!(!settings.render_cache_enabled);
        settings.set_render_cache_enabled(true);
        assert!(settings.render_cache_enabled);

        // Direct assignment bypasses the setters; sanitize_all
        // trims the dir and clamps the limit the same way.
        settings.render_cache_dir = Some("  /tmp/rc ".to_string());
        settings.render_cache_max_bytes = 0;
        settings.sanitize_all();
        assert_eq!(settings.render_cache_dir.as_deref(), Some("/tmp/rc"));
        assert_eq!(
            settings.render_cache_max_bytes,
            MIN_RENDER_CACHE_MAX_BYTES
        );
        settings.render_cache_dir = Some("  ".to_string());
        settings.render_cache_max_bytes = u64::MAX;
        settings.sanitize_all();
        assert_eq!(settings.render_cache_dir, None);
        assert_eq!(
            settings.render_cache_max_bytes,
            MAX_RENDER_CACHE_MAX_BYTES
        );

        // Loaded JSON: out-of-range numbers clamp on parse
        // (f64 widening) instead of failing the whole file.
        let dir = temp_dir("render-cache-clamp");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        for (json, expected) in [
            ("0", MIN_RENDER_CACHE_MAX_BYTES),
            ("-5", MIN_RENDER_CACHE_MAX_BYTES),
            ("600000000", 600_000_000u64),
            ("1e30", MAX_RENDER_CACHE_MAX_BYTES),
        ] {
            std::fs::write(
                &path,
                format!(r#"{{"render_cache_max_bytes": {json}}}"#),
            )
            .expect("write clamp file");
            assert_eq!(
                Settings::load_from_path(&path).render_cache_max_bytes,
                expected,
                "json value: {json}"
            );
        }
        // Padded/blank dir in JSON sanitizes on load too.
        std::fs::write(
            &path,
            r#"{"render_cache_dir": "  /tmp/rc  ", "render_cache_enabled": false}"#,
        )
        .expect("write padded render-cache file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.render_cache_dir.as_deref(), Some("/tmp/rc"));
        assert!(!loaded.render_cache_enabled);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_cache_gb_helpers_convert_clamp_and_default_non_finite() {
        // Pure display conversion: bytes / 1e9, unclamped.
        let mut settings = Settings::default();
        let default_gb = render_cache_max_gb(&settings);
        assert!(
            (default_gb - 21.47483648).abs() < 1e-9,
            "default GB: {default_gb}"
        );
        settings.render_cache_max_bytes = 21_500_000_000;
        assert!((render_cache_max_gb(&settings) - 21.5).abs() < 1e-12);

        // Half-GB step round-trips exactly (round-to-nearest in
        // the setter): 21.5 GB -> 21_500_000_000 bytes -> 21.5.
        set_render_cache_max_gb(&mut settings, 21.5);
        assert_eq!(settings.render_cache_max_bytes, 21_500_000_000);
        assert!((render_cache_max_gb(&settings) - 21.5).abs() < 1e-12);
        set_render_cache_max_gb(&mut settings, 0.5);
        assert_eq!(
            settings.render_cache_max_bytes,
            MIN_RENDER_CACHE_MAX_BYTES
        );

        // Finite out-of-range clamps to the byte bounds: `0` and
        // negatives land on the minimum (NOT unlimited, matching
        // the panel's `set_limit_gib(0)` -> minimum), huge on max.
        set_render_cache_max_gb(&mut settings, 0.0);
        assert_eq!(
            settings.render_cache_max_bytes,
            MIN_RENDER_CACHE_MAX_BYTES
        );
        set_render_cache_max_gb(&mut settings, -3.0);
        assert_eq!(
            settings.render_cache_max_bytes,
            MIN_RENDER_CACHE_MAX_BYTES
        );
        set_render_cache_max_gb(&mut settings, 1e30);
        assert_eq!(
            settings.render_cache_max_bytes,
            MAX_RENDER_CACHE_MAX_BYTES
        );

        // Non-finite -> the 20 GiB default (window-size pattern),
        // never a clamp bound.
        for gb in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            set_render_cache_max_gb(&mut settings, gb);
            assert_eq!(
                settings.render_cache_max_bytes,
                DEFAULT_RENDER_CACHE_MAX_BYTES,
                "gb: {gb}"
            );
        }
    }

    #[test]
    fn render_cache_serde_roundtrip_legacy_and_explicit_null_dir() {
        // Roundtrip with all three fields set via the setters
        // (already sanitized for the equality check).
        let mut expected = Settings::default();
        expected.set_render_cache_dir(Some("/tmp/render-cache".to_string()));
        expected.set_render_cache_max_bytes(5 * 1024 * 1024 * 1024);
        expected.set_render_cache_enabled(false);
        let text =
            serde_json::to_string_pretty(&expected).expect("render-cache settings serialize");
        assert!(
            text.contains("\"render_cache_dir\": \"/tmp/render-cache\""),
            "json: {text}"
        );
        assert!(
            text.contains("\"render_cache_max_bytes\": 5368709120"),
            "json: {text}"
        );
        assert!(text.contains("\"render_cache_enabled\": false"), "json: {text}");
        let parsed: Settings =
            serde_json::from_str(&text).expect("render-cache settings JSON parses back");
        assert_eq!(parsed, expected);

        // Explicit JSON null dir parses to `None`; the other
        // fields still take the explicit values.
        let explicit: Settings = serde_json::from_str(
            r#"{"render_cache_dir": null, "render_cache_max_bytes": 1073741824, "render_cache_enabled": false}"#,
        )
        .expect("explicit render-cache JSON parses");
        assert_eq!(explicit.render_cache_dir, None);
        assert_eq!(explicit.render_cache_max_bytes, 1_073_741_824);
        assert!(!explicit.render_cache_enabled);

        let dir = temp_dir("render-cache-fields");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        // Legacy shape (pre-T1655): keys absent entirely ->
        // `None`/default/`true`, by raw parse and file load.
        let legacy: Settings =
            serde_json::from_str(r#"{"language": "fr"}"#).expect("legacy JSON parses");
        assert_eq!(legacy.render_cache_dir, None);
        assert_eq!(
            legacy.render_cache_max_bytes,
            DEFAULT_RENDER_CACHE_MAX_BYTES
        );
        assert!(legacy.render_cache_enabled);
        std::fs::write(
            &path,
            r#"{"language": "fr", "theme_dark": false, "autosave": false}"#,
        )
        .expect("write legacy render-cache-less file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.render_cache_dir, None);
        assert_eq!(
            loaded.render_cache_max_bytes,
            DEFAULT_RENDER_CACHE_MAX_BYTES
        );
        assert!(loaded.render_cache_enabled);

        // Empty object is the extreme legacy case: all defaults.
        std::fs::write(&path, "{}").expect("write empty file");
        assert_eq!(Settings::load_from_path(&path), Settings::default());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn effective_dark_table_and_theme_auto_setter() {
        // T1707 (migration 3.11.2): auto off -> the manual
        // `theme_dark` wins over any system value (today's
        // behavior); auto on -> `system_dark` wins over either
        // manual value.
        for (theme_auto, theme_dark, system_dark, expected) in [
            (false, true, true, true),
            (false, true, false, true),
            (false, false, true, false),
            (false, false, false, false),
            (true, true, true, true),
            (true, true, false, false),
            (true, false, true, true),
            (true, false, false, false),
        ] {
            let settings = Settings {
                theme_auto,
                theme_dark,
                ..Default::default()
            };
            assert_eq!(
                effective_dark(&settings, system_dark),
                expected,
                "theme_auto={theme_auto} theme_dark={theme_dark} system_dark={system_dark}"
            );
            // Pure: the input is not mutated.
            assert_eq!(settings.theme_auto, theme_auto);
            assert_eq!(settings.theme_dark, theme_dark);
        }

        // Setter: flips only the auto flag; the persisted manual
        // choice survives so turning auto off restores it.
        let mut settings = Settings::default();
        assert!(!settings.theme_auto);
        settings.set_theme_auto(true);
        assert!(settings.theme_auto);
        assert!(settings.theme_dark);
        settings.set_theme_auto(false);
        assert!(!settings.theme_auto);
        assert!(settings.theme_dark);
    }

    #[test]
    fn apply_theme_pins_visible_scroll_bar_style_on_both_themes() {
        // T2236 (audit findings 7+8): `apply_theme` must leave a
        // faintly visible scroll handle at rest (egui 0.29.1's
        // floating default `dormant_handle_opacity = 0.0` made all
        // 25 `ScrollArea` bars invisible until hovered), with the
        // same style on both the dark and light styles and the
        // visuals swap preserved. Headless pattern mirrors the
        // `egui::Context::default()` tab tests above (helpers are
        // callable outside `ctx.run`; cf. the `style_mut` doc
        // example in egui's `context.rs`).
        for theme_dark in [true, false] {
            let ctx = egui::Context::default();
            apply_theme(&ctx, theme_dark);
            // The visuals swap itself is unchanged (a fresh
            // headless context's active style is the dark fallback
            // style, `ThemePreference::System` with no system
            // theme — `set_visuals` writes into the active style).
            assert_eq!(
                ctx.style().visuals.dark_mode, theme_dark,
                "theme_dark={theme_dark}"
            );
            for theme in [egui::Theme::Dark, egui::Theme::Light] {
                let style = ctx.style_of(theme);
                let scroll = &style.spacing.scroll;
                assert_eq!(
                    scroll.dormant_handle_opacity, SCROLLBAR_DORMANT_HANDLE_OPACITY,
                    "theme_dark={theme_dark} theme={theme:?}"
                );
                assert_eq!(
                    scroll.dormant_handle_opacity, 0.6,
                    "theme_dark={theme_dark} theme={theme:?}"
                );
                assert_eq!(
                    scroll.interact_handle_opacity, SCROLLBAR_INTERACT_HANDLE_OPACITY,
                    "theme_dark={theme_dark} theme={theme:?}"
                );
                assert_eq!(
                    scroll.bar_width, SCROLLBAR_BAR_WIDTH,
                    "theme_dark={theme_dark} theme={theme:?}"
                );
                assert_eq!(
                    scroll.handle_min_length, SCROLLBAR_HANDLE_MIN_LENGTH,
                    "theme_dark={theme_dark} theme={theme:?}"
                );
                // Finding 8 (report-only/conservative): global
                // spacing stays at the egui defaults — pinning
                // them here proves `apply_theme` does not redesign
                // spacing, and the floating geometry is untouched
                // (no allocated gutter shrinks any `ScrollArea`).
                assert_eq!(style.spacing.button_padding, egui::vec2(4.0, 1.0));
                assert_eq!(style.spacing.interact_size, egui::vec2(40.0, 18.0));
                assert_eq!(style.spacing.item_spacing, egui::vec2(8.0, 3.0));
                assert!(scroll.floating, "theme={theme:?}");
                assert_eq!(scroll.floating_allocated_width, 0.0, "theme={theme:?}");
            }
        }

        // Toggling on one context keeps the scroll style in both
        // styles (`set_visuals` replaces only `visuals`).
        let ctx = egui::Context::default();
        apply_theme(&ctx, true);
        apply_theme(&ctx, false);
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            assert_eq!(
                ctx.style_of(theme).spacing.scroll.dormant_handle_opacity,
                SCROLLBAR_DORMANT_HANDLE_OPACITY,
                "theme={theme:?}"
            );
        }
    }

    #[test]
    fn theme_auto_serde_legacy_absent_is_false_and_explicit_roundtrips() {
        // T1707: `#[serde(default)]` on a `bool` means JSON written
        // before `theme_auto` existed loads as manual theme — by raw
        // parse and by the sanitizing file-load path alike.
        for json in ["{}", r#"{"theme_dark": false}"#, r#"{"theme_dark": true}"#] {
            let parsed: Settings =
                serde_json::from_str(json).expect("legacy theme-auto-less JSON parses");
            assert!(!parsed.theme_auto, "json: {json}");
        }
        let explicit: Settings =
            serde_json::from_str(r#"{"theme_auto": true}"#).expect("explicit theme_auto parses");
        assert!(explicit.theme_auto);

        let dir = temp_dir("theme-auto");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);

        std::fs::write(&path, r#"{"language": "fr", "theme_dark": false}"#)
            .expect("write legacy theme-auto-less file");
        let loaded = Settings::load_from_path(&path);
        assert!(!loaded.theme_auto);
        assert!(!loaded.theme_dark);

        std::fs::write(&path, r#"{"theme_auto": true, "theme_dark": false}"#)
            .expect("write theme-auto file");
        let loaded = Settings::load_from_path(&path);
        assert!(loaded.theme_auto);
        assert!(!loaded.theme_dark);
        // Auto wins over the stored manual value at resolution time.
        assert!(effective_dark(&loaded, true));
        assert!(!effective_dark(&loaded, false));

        // Serde roundtrip: the field is persisted when set.
        let mut expected = Settings::default();
        expected.set_theme_auto(true);
        let text =
            serde_json::to_string_pretty(&expected).expect("theme-auto settings serialize");
        assert!(text.contains("\"theme_auto\": true"), "json: {text}");
        let parsed: Settings =
            serde_json::from_str(&text).expect("theme-auto settings JSON parses back");
        assert_eq!(parsed, expected);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn effective_language_system_stored_empty_and_invalid_detected() {
        // T1707: `"system"`/empty stored -> detected, sanitized via
        // `normalize_language`; a stored locale wins over detected.
        let stored = |language: &str| Settings {
            language: language.to_string(),
            ..Default::default()
        };

        // System sentinel (any case / padded) -> detected sanitized.
        assert_eq!(effective_language(&stored("system"), "fr-FR"), "fr");
        assert_eq!(effective_language(&stored("SYSTEM"), "zh_TW"), "zh-CN");
        assert_eq!(effective_language(&stored(" System "), "vi"), "vi");
        assert_eq!(effective_language(&stored("system"), "cs"), "cs");

        // Empty / whitespace-only stored -> detected sanitized.
        assert_eq!(effective_language(&stored(""), "cs"), "cs");
        assert_eq!(effective_language(&stored("  "), "tr-TR"), "tr");

        // Stored locale wins; detected is ignored. The stored value
        // is normalized too (idempotent after sanitize_all).
        assert_eq!(effective_language(&stored("vi"), "fr"), "vi");
        assert_eq!(effective_language(&stored("FR"), "en"), "fr");
        assert_eq!(effective_language(&stored("zh_cn"), "en"), "zh-CN");

        // Invalid/empty detected falls back to `"en"` on the
        // system/empty paths — including a detected value that is
        // itself the sentinel (not a locale).
        assert_eq!(effective_language(&stored("system"), "xx-YY"), "en");
        assert_eq!(effective_language(&stored("system"), ""), "en");
        assert_eq!(effective_language(&stored("system"), "  "), "en");
        assert_eq!(effective_language(&stored("system"), "system"), "en");
        assert_eq!(effective_language(&stored(""), "xx"), "en");

        // Unknown stored code assigned programmatically (bypassing
        // sanitize) resolves through the same normalize fallback.
        assert_eq!(effective_language(&stored("xx"), "fr"), "en");

        // Pure: resolving does not rewrite the stored sentinel.
        let settings = stored("system");
        assert_eq!(effective_language(&settings, "fr"), "fr");
        assert_eq!(settings.language, "system");
    }

    #[test]
    fn system_language_is_preserved_by_sanitize_and_loaded_json() {
        // T1707 allowed-set: before this, `"system"` normalized to
        // `"en"` like any unknown code; now the sanitize path keeps
        // the canonical sentinel.
        let mut settings = Settings::default();
        for raw in ["system", "SYSTEM", " System ", "  system  "] {
            settings.language = raw.to_string();
            settings.sanitize_all();
            assert_eq!(settings.language, "system", "raw: {raw:?}");
            // Idempotent.
            settings.sanitize_all();
            assert_eq!(settings.language, "system", "raw: {raw:?}");
        }
        // Unknown codes still fall back on the same path.
        settings.language = "xx-YY".to_string();
        settings.sanitize_all();
        assert_eq!(settings.language, "en");

        let dir = temp_dir("system-language");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        for (json, expected) in [
            (r#"{"language": "system"}"#, "system"),
            (r#"{"language": "System"}"#, "system"),
            (r#"{"language": "  system  "}"#, "system"),
            (r#"{"language": "xx-YY"}"#, "en"),
            (r#"{"language": "fr-FR"}"#, "fr"),
        ] {
            std::fs::write(&path, json).expect("write language file");
            assert_eq!(
                Settings::load_from_path(&path).language,
                expected,
                "json: {json}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "needs audio device: manual only (cpal output enumeration crashes device-less CI runners; see TEST-CRASH-HUNT); CI device-less runner cpal crash 2026-12-14 (exit 139 @25003ee); manual run: cargo test -p openreel-native-editor -- --ignored settings_window_smoke_theme_auto_and_system_language_without_input"]
    fn settings_window_smoke_theme_auto_and_system_language_without_input() {
        // T1707 logical smoke (same headless pattern as
        // `settings_window_smoke_renders_new_groups_without_input`):
        // one frame with no input must render the Auto checkbox
        // (Dark disabled while auto is on), the System combo entry
        // and the rest of the window, and leave settings untouched
        // — in particular the disabled Dark checkbox must not
        // rewrite the preserved manual `theme_dark`, and selecting
        // nothing must not rewrite the `"system"` sentinel.
        for settings in [
            Settings {
                language: "system".to_string(),
                theme_dark: false,
                theme_auto: true,
                ..Default::default()
            },
            Settings {
                language: "fr".to_string(),
                theme_dark: true,
                theme_auto: false,
                ..Default::default()
            },
        ] {
            let ctx = egui::Context::default();
            let mut settings = settings;
            let before = settings.clone();
            let mut open = true;
            let mut changed = false;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                changed =
                    render_settings_window(ctx, &mut settings, &mut open, |key: &str| {
                        key.to_owned()
                    });
            });
            assert!(open, "rendering without a close click keeps window open");
            assert!(!changed, "no input events must not change settings");
            assert_eq!(settings, before);
            assert_eq!(settings.theme_auto, before.theme_auto);
            assert_eq!(settings.theme_dark, before.theme_dark);
            assert_eq!(settings.language, before.language);
        }
    }

    #[test]
    fn autosave_interval_sec_clamps_in_setter_clamp_duration_sanitize_and_loaded_json() {
        // T1755 (AUDIT-SETTINGS-311): bounds are the web minute
        // clamp (1..30) in seconds — see MIN_AUTOSAVE_INTERVAL_SEC.
        assert_eq!(MIN_AUTOSAVE_INTERVAL_SEC, 60);
        assert_eq!(DEFAULT_AUTOSAVE_INTERVAL_SEC, 300);
        assert_eq!(MAX_AUTOSAVE_INTERVAL_SEC, 1800);
        for (raw, expected) in [
            (i64::MIN, 60u64),
            (-5, 60),
            (0, 60),
            (59, 60),
            (60, 60),
            (300, 300),
            (1800, 1800),
            (1801, 1800),
            (999_999, 1800),
            (i64::MAX, 1800),
        ] {
            assert_eq!(clamp_autosave_interval_sec(raw), expected, "raw: {raw}");
        }

        let mut settings = Settings::default();
        settings.set_autosave_interval_sec(0);
        assert_eq!(settings.autosave_interval_sec, 60);
        settings.set_autosave_interval_sec(-5);
        assert_eq!(settings.autosave_interval_sec, 60);
        settings.set_autosave_interval_sec(999_999);
        assert_eq!(settings.autosave_interval_sec, 1800);
        settings.set_autosave_interval_sec(600);
        assert_eq!(settings.autosave_interval_sec, 600);

        // Duration helper: sanitized values pass through; an
        // out-of-range programmatically assigned value re-clamps
        // for the duration without mutating the stored field.
        assert_eq!(
            autosave_interval_duration(&Settings::default()),
            std::time::Duration::from_secs(300)
        );
        assert_eq!(
            autosave_interval_duration(&settings),
            std::time::Duration::from_secs(600)
        );
        settings.autosave_interval_sec = 999_999;
        assert_eq!(
            autosave_interval_duration(&settings),
            std::time::Duration::from_secs(1800)
        );
        assert_eq!(settings.autosave_interval_sec, 999_999);
        settings.autosave_interval_sec = 0;
        assert_eq!(
            autosave_interval_duration(&settings),
            std::time::Duration::from_secs(60)
        );

        // Direct assignment bypasses the setter; sanitize_all fixes it.
        settings.autosave_interval_sec = 0;
        settings.sanitize_all();
        assert_eq!(settings.autosave_interval_sec, 60);
        settings.autosave_interval_sec = u64::MAX;
        settings.sanitize_all();
        assert_eq!(settings.autosave_interval_sec, 1800);

        let dir = temp_dir("autosave-interval");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        // Out-of-range JSON must clamp on load, not fail the whole
        // file as corrupt (deserialize_with parses f64 first).
        // Fractional values truncate via the f64 -> u64 cast.
        for (json, expected) in [
            ("0", 60u64),
            ("-5", 60),
            ("59", 60),
            ("60", 60),
            ("300", 300),
            ("600.9", 600),
            ("1800", 1800),
            ("9999", 1800),
            ("1e30", 1800),
        ] {
            std::fs::write(
                &path,
                format!(r#"{{"autosave_interval_sec": {json}}}"#),
            )
            .expect("write interval file");
            assert_eq!(
                Settings::load_from_path(&path).autosave_interval_sec,
                expected,
                "json value: {json}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audio_output_device_setter_trims_blank_to_none_and_sanitizes() {
        // T1755: Option<String> setter, voiceover_device trim rule.
        let mut settings = Settings::default();
        settings.set_audio_output_device(Some("  USB Headphones  ".to_string()));
        assert_eq!(
            settings.audio_output_device.as_deref(),
            Some("USB Headphones")
        );
        settings.set_audio_output_device(Some("   ".to_string()));
        assert_eq!(settings.audio_output_device, None);
        settings.set_audio_output_device(Some("".to_string()));
        assert_eq!(settings.audio_output_device, None);
        settings.set_audio_output_device(None);
        assert_eq!(settings.audio_output_device, None);

        // Direct assignment + sanitize_all, then the loaded path.
        settings.audio_output_device = Some("  Speakers ".to_string());
        settings.sanitize_all();
        assert_eq!(settings.audio_output_device.as_deref(), Some("Speakers"));
        settings.audio_output_device = Some("  ".to_string());
        settings.sanitize_all();
        assert_eq!(settings.audio_output_device, None);

        let dir = temp_dir("audio-output-device");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::write(
            &path,
            r#"{"audio_output_device": "  USB Headphones  "}"#,
        )
        .expect("write padded file");
        assert_eq!(
            Settings::load_from_path(&path)
                .audio_output_device
                .as_deref(),
            Some("USB Headphones")
        );
        std::fs::write(&path, r#"{"audio_output_device": "   "}"#).expect("write blank file");
        assert_eq!(Settings::load_from_path(&path).audio_output_device, None);
        std::fs::write(&path, r#"{"audio_output_device": null}"#).expect("write null file");
        assert_eq!(Settings::load_from_path(&path).audio_output_device, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_audio_channels_validates_against_web_presets() {
        // T1755: web ChannelPreset set (file/mono/stereo — no 5.1
        // preset; see AUDIO_CHANNEL_PRESETS). Unknown -> None.
        assert_eq!(AUDIO_CHANNEL_PRESETS, &["file", "mono", "stereo"]);
        for (raw, expected) in [
            (Some("file"), Some("file")),
            (Some(" MONO "), Some("mono")),
            (Some("Stereo"), Some("stereo")),
            (Some("5.1"), None),
            (Some("surround"), None),
            (Some(""), None),
            (Some("  "), None),
            (None, None),
        ] {
            assert_eq!(
                normalize_default_audio_channels(raw),
                expected,
                "raw: {raw:?}"
            );
        }

        let mut settings = Settings::default();
        settings.set_default_audio_channels(Some(" Stereo "));
        assert_eq!(settings.default_audio_channels.as_deref(), Some("stereo"));
        settings.set_default_audio_channels(Some("file"));
        assert_eq!(settings.default_audio_channels.as_deref(), Some("file"));
        settings.set_default_audio_channels(Some("5.1"));
        assert_eq!(settings.default_audio_channels, None);
        settings.set_default_audio_channels(Some(""));
        assert_eq!(settings.default_audio_channels, None);
        settings.set_default_audio_channels(None);
        assert_eq!(settings.default_audio_channels, None);

        // Direct assignment + sanitize_all, then the loaded path.
        settings.default_audio_channels = Some(" MONO ".to_string());
        settings.sanitize_all();
        assert_eq!(settings.default_audio_channels.as_deref(), Some("mono"));
        settings.default_audio_channels = Some("5.1".to_string());
        settings.sanitize_all();
        assert_eq!(settings.default_audio_channels, None);

        let dir = temp_dir("default-audio-channels");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        for (json, expected) in [
            (r#"{"default_audio_channels": "mono"}"#, Some("mono")),
            (r#"{"default_audio_channels": " Stereo "}"#, Some("stereo")),
            (r#"{"default_audio_channels": "5.1"}"#, None),
            (r#"{"default_audio_channels": "surround"}"#, None),
            (r#"{"default_audio_channels": null}"#, None),
        ] {
            std::fs::write(&path, json).expect("write channels file");
            assert_eq!(
                Settings::load_from_path(&path)
                    .default_audio_channels
                    .as_deref(),
                expected,
                "json: {json}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_settings_311_fields_roundtrip_legacy_and_explicit_nulls() {
        // Serde roundtrip with all three fields set via the setters
        // (already sanitized for the equality check).
        let mut expected = Settings::default();
        expected.set_autosave_interval_sec(600);
        expected.set_audio_output_device(Some("  USB Headphones ".to_string()));
        expected.set_default_audio_channels(Some("stereo"));
        let text =
            serde_json::to_string_pretty(&expected).expect("311 settings serialize");
        assert!(text.contains("\"autosave_interval_sec\": 600"), "json: {text}");
        assert!(
            text.contains("\"audio_output_device\": \"USB Headphones\""),
            "json: {text}"
        );
        assert!(
            text.contains("\"default_audio_channels\": \"stereo\""),
            "json: {text}"
        );
        let parsed: Settings =
            serde_json::from_str(&text).expect("311 settings JSON parses back");
        assert_eq!(parsed, expected);

        // Explicit JSON nulls for the Option fields -> None; the
        // interval takes its missing-field default (300).
        let nulls: Settings = serde_json::from_str(
            r#"{"audio_output_device": null, "default_audio_channels": null}"#,
        )
        .expect("explicit-null 311 JSON parses");
        assert_eq!(nulls.autosave_interval_sec, DEFAULT_AUTOSAVE_INTERVAL_SEC);
        assert_eq!(nulls.audio_output_device, None);
        assert_eq!(nulls.default_audio_channels, None);

        // Legacy JSON without any of the three fields (and the
        // empty object) -> defaults, by raw parse and file load.
        for json in [r#"{"language": "fr"}"#, "{}"] {
            let legacy: Settings =
                serde_json::from_str(json).expect("legacy 311 JSON parses");
            assert_eq!(
                legacy.autosave_interval_sec,
                DEFAULT_AUTOSAVE_INTERVAL_SEC,
                "json: {json}"
            );
            assert_eq!(legacy.audio_output_device, None, "json: {json}");
            assert_eq!(legacy.default_audio_channels, None, "json: {json}");
        }

        let dir = temp_dir("audit-311-fields");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::write(
            &path,
            r#"{"language": "fr", "theme_dark": false, "autosave": false}"#,
        )
        .expect("write legacy 311-less file");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.autosave_interval_sec, DEFAULT_AUTOSAVE_INTERVAL_SEC);
        assert_eq!(loaded.audio_output_device, None);
        assert_eq!(loaded.default_audio_channels, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_json_pretty_roundtrips_through_lenient_import() {
        let mut expected = Settings {
            language: "fr".to_string(),
            theme_dark: false,
            theme_auto: true,
            ..Settings::default()
        };
        expected.set_export_quality(95);
        expected.set_autosave_interval_sec(600);
        expected.set_last_export_dir(Some("  /tmp/exports  "));
        expected.set_render_cache_enabled(false);

        let text = settings_to_json_pretty(&expected).expect("settings serialize pretty");
        // Pretty, not compact: keys sit on their own indented lines.
        assert!(text.contains("\"language\": \"fr\""), "json: {text}");
        assert!(text.contains('\n'), "pretty JSON is multiline: {text}");

        let parsed =
            settings_from_json_lenient(&text).expect("pretty JSON parses back leniently");
        assert_eq!(parsed, expected);
    }

    #[test]
    fn settings_from_json_lenient_ignores_unknown_keys_and_sanitizes() {
        // Unknown keys (of any shape) are ignored — `Settings` has no
        // `deny_unknown_fields` — while known values are parsed and
        // sanitized (`sanitize_all` applied on import).
        let parsed = settings_from_json_lenient(
            r#"{
                "language": "fr",
                "theme_dark": false,
                "future_unknown_key": {"nested": [1, 2, 3]},
                "another_unknown": 123,
                "last_export_dir": "  /tmp/exports  ",
                "default_audio_channels": "bogus",
                "export_quality": 999
            }"#,
        )
        .expect("unknown keys are ignored leniently");
        assert_eq!(parsed.language, "fr");
        assert!(!parsed.theme_dark);
        // Missing fields take their per-field defaults.
        assert_eq!(parsed.export_format, DEFAULT_EXPORT_FORMAT);
        assert_eq!(parsed.autosave_interval_sec, DEFAULT_AUTOSAVE_INTERVAL_SEC);
        // sanitize_all ran: padding trimmed, unknown preset -> None,
        // out-of-range quality clamped.
        assert_eq!(parsed.last_export_dir.as_deref(), Some("/tmp/exports"));
        assert_eq!(parsed.default_audio_channels, None);
        assert_eq!(parsed.export_quality, MAX_EXPORT_QUALITY);
    }

    #[test]
    fn settings_from_json_lenient_rejects_non_object_top_level() {
        for json in [r#"[]"#, r#""settings""#, "42", "null", "true"] {
            assert_eq!(
                settings_from_json_lenient(json).unwrap_err(),
                "settings JSON must be an object",
                "json: {json}"
            );
        }
        // The merge patch has the same object requirement.
        let base = Settings::default();
        assert_eq!(
            merge_settings_json(&base, "[]").unwrap_err(),
            "settings JSON must be an object"
        );
    }

    #[test]
    fn settings_from_json_lenient_rejects_malformed_json() {
        for json in ["", "{", "not json", r#"{"language":}"#] {
            let err = settings_from_json_lenient(json).unwrap_err();
            assert!(
                err.starts_with("invalid settings JSON: "),
                "json {json:?} err: {err}"
            );
            // The serde detail is truncated to 200 chars after the label.
            assert!(
                err.chars().count() <= "invalid settings JSON: ".len() + 200,
                "json {json:?} err too long: {err}"
            );
        }
        // A known field with the wrong type is still an error
        // (lenient covers unknown/missing keys, not type coercion),
        // as is a malformed merge patch.
        let err = settings_from_json_lenient(r#"{"language": 123}"#).unwrap_err();
        assert!(
            err.starts_with("invalid settings JSON: "),
            "type-mismatch err: {err}"
        );
        let base = Settings::default();
        assert!(
            merge_settings_json(&base, "{")
                .unwrap_err()
                .starts_with("invalid settings JSON: ")
        );
    }

    #[test]
    fn merge_settings_json_overrides_patch_keys_and_preserves_base() {
        let mut base = Settings {
            language: "fr".to_string(),
            theme_dark: false,
            ..Settings::default()
        };
        base.set_export_format("mkv");
        base.set_autosave_interval_sec(600);
        base.set_export_quality(42);

        let merged = merge_settings_json(
            &base,
            r#"{
                "theme_dark": true,
                "export_quality": 10,
                "last_export_dir": "  /tmp/patched  ",
                "unknown_patch_key": "ignored"
            }"#,
        )
        .expect("shallow merge applies leniently");

        // Patch keys replace base keys (and are sanitized on the way in).
        assert!(merged.theme_dark);
        assert_eq!(merged.export_quality, 10);
        assert_eq!(merged.last_export_dir.as_deref(), Some("/tmp/patched"));
        // Keys absent from the patch keep their base values.
        assert_eq!(merged.language, "fr");
        assert_eq!(merged.export_format, "mkv");
        assert_eq!(merged.autosave_interval_sec, 600);
        // The base value is untouched (merge is pure borrowing input).
        assert!(!base.theme_dark);
        assert_eq!(base.export_quality, 42);

        // An empty patch object preserves the whole base.
        let unchanged = merge_settings_json(&base, "{}").expect("empty patch merges");
        assert_eq!(unchanged, base);
    }

    #[test]
    fn reset_settings_to_defaults_restores_default_and_is_idempotent() {
        // T1912: a dirty value is not the defaults, resetting
        // restores `Settings::default()` exactly (struct equality
        // and serialized equality via `settings_to_json_pretty`,
        // T1788), and resetting again is a no-op. The dirty value
        // spans scalar, optional, list, and MCP-root (T1843)
        // fields so the reset is checked across the whole struct.
        assert!(settings_equal_defaults(&Settings::default()));

        let mut settings = Settings {
            language: "fr".to_string(),
            theme_dark: false,
            theme_auto: true,
            autosave: false,
            autosave_interval_sec: 600,
            last_export_dir: Some("/tmp/exports".to_string()),
            export_quality: 42,
            export_format: "mkv".to_string(),
            voiceover_device: Some("USB Mic".to_string()),
            audio_output_device: Some("USB Headphones".to_string()),
            default_audio_channels: Some("mono".to_string()),
            voiceover_countdown_sec: 1.5,
            voiceover_muted_while_recording: false,
            window_width: 800.0,
            window_height: 600.0,
            window_maximized: true,
            last_open_dir: Some("/tmp/projects".to_string()),
            whisper_model_path: Some("/tmp/ggml-tiny.bin".to_string()),
            whisper_language: Some("de".to_string()),
            whisper_cli_path: Some("/opt/whisper-cli".to_string()),
            pinned_recent_projects: vec![PathBuf::from("/tmp/project.orproj")],
            render_cache_dir: Some("/tmp/render-cache".to_string()),
            render_cache_max_bytes: 1024,
            render_cache_enabled: false,
            mcp_allowed_roots: vec!["/tmp/mcp-a".to_string()],
            ..Settings::default()
        };
        assert!(!settings_equal_defaults(&settings));
        assert_ne!(settings, Settings::default());

        reset_settings_to_defaults(&mut settings);

        assert!(settings_equal_defaults(&settings));
        assert_eq!(settings, Settings::default());
        assert_eq!(
            settings_to_json_pretty(&settings).expect("reset settings serialize"),
            settings_to_json_pretty(&Settings::default())
                .expect("default settings serialize")
        );
        // MCP roots (T1843) are cleared back to the default empty list.
        assert!(settings.mcp_allowed_roots.is_empty());

        // Idempotent: resetting an already-default value changes nothing.
        let once = settings.clone();
        reset_settings_to_defaults(&mut settings);
        assert_eq!(settings, once);
        assert!(settings_equal_defaults(&settings));
        assert_eq!(
            settings_to_json_pretty(&settings).expect("reset settings serialize"),
            settings_to_json_pretty(&once).expect("reset settings serialize")
        );
    }
}
