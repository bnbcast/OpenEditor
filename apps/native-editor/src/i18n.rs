//! Locale loading and translation for the native editor.
//!
//! The dictionaries live in `packages/i18n/src/{en,zh-CN,cs,fr,tr,vi}.json`
//! as flat `key -> string` maps whose keys are the English source strings
//! (the same source-keyed format the web/studio apps use via
//! `@openreel/i18n`). A lookup therefore starts from the English string
//! itself: `t("File", &[])` looks up `"File"` in the current dictionary,
//! then in the English dictionary, and finally returns `"File"` unchanged.
//!
//! # Loading order
//!
//! Dictionaries are loaded at startup by [`I18n::new`], first trying
//! candidate directories on disk in this order (first readable file wins):
//!
//! 1. `$OPENREEL_LOCALES_DIR` (see [`LOCALES_DIR_ENV`]), if set — the
//!    directory directly containing files such as `zh-CN.json`.
//! 2. Exe-relative: every ancestor of the executable directory joined with
//!    `packages/i18n/src` (covers installed layouts and the dev
//!    `target/debug/../../packages/...` shape), plus `<ancestor>/locales`.
//! 3. Dev fallback anchored at compile time:
//!    `$CARGO_MANIFEST_DIR/../../packages/i18n/src`.
//! 4. Every ancestor of the current working directory joined with
//!    `packages/i18n/src` (running from the repo root).
//!
//! If no dictionary is found on disk for the requested locale, the copy
//! embedded at compile time via `include_str!` (see [`embedded_locales`])
//! is used, so the shipped binary works standalone outside a repo
//! checkout. A readable, parseable on-disk file still wins over the
//! embedded copy (preserving the `$OPENREEL_LOCALES_DIR` override and the
//! dev/no-rebuild reload behaviour); a locale with neither falls back to
//! the English dictionary, and then to the key itself.
//!
//! Resolved dictionaries are cached process-wide, keyed by normalized
//! locale (see `load_dictionary`): the first load of a locale in a process
//! does the disk-first walk above, later loads in the same process reuse
//! the cached result — including a `None` outcome — instead of re-probing
//! every candidate path and re-parsing ~7k entries. Trade-off: changing
//! `$OPENREEL_LOCALES_DIR` or editing a dictionary file mid-process is not
//! picked up until restart. [`embedded_dictionary`] is unaffected (it
//! always parses the compile-time copy).
//!
//! # Fonts (known limitation, not solved here)
//!
//! This module only supplies translated strings. The native renderer's
//! default font stack is typically Latin-only, so CJK text (notably
//! `zh-CN`, and to a lesser extent `vi`/`cs`/`tr` diacritics) may render as
//! missing-glyph ("tofu") boxes until a CJK-capable font with proper
//! fallback is registered with the renderer. Wiring font fallback is left
//! to the rendering layer; do not expect this module to fix glyph coverage.
//!
//! # First-run language detection
//!
//! When no explicit language is saved, [`default_language`] (the same
//! value as [`detect_language`]) supplies the first-run default: env
//! `LANGUAGE` (colon-separated list) > `LC_ALL` > `LC_MESSAGES` > `LANG`,
//! then the OS preferred-language list (`sys_locale::get_locales()`), then
//! `"en"`. Detection is cached process-wide and applies only to the
//! *absence* of an explicit value — a persisted explicit language
//! (including a deliberate `"en"`) is never re-detected or overridden; on
//! first save the detected value freezes as an ordinary explicit value.
//! `I18n::default()` deliberately remains `"en"`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// Locale codes shipped in `packages/i18n/src`, in language-select order.
///
/// This is a `static`, not a `const`: every use of a `const` slice is
/// inlined and may be materialized as a distinct promoted static, so
/// the slice returned by [`available_locales`] need not be
/// `std::ptr::eq` to a separately iterated `const` copy (holds on
/// some toolchains but not, e.g., in Linux CI). A `static` has one
/// canonical address, so all accessors return the same table.
pub static LOCALES: &'static [&'static str] = &["en", "zh-CN", "cs", "fr", "tr", "vi"];

/// `(locale code, autonym)` pairs for building a language-select list.
///
/// This is a `static`, not a `const`: every use of a `const` slice is
/// inlined and may be materialized as a distinct promoted static, so
/// the slice returned by [`languages`] need not be
/// `std::ptr::eq` to a separately iterated `const` copy (holds on
/// some toolchains but not, e.g., in Linux CI). A `static` has one
/// canonical address, so all accessors return the same table.
pub static LANGUAGE_NAMES: &'static [(&'static str, &'static str)] = &[
    ("en", "English"),
    ("zh-CN", "简体中文"),
    ("cs", "Čeština"),
    ("fr", "Français"),
    ("tr", "Türkçe"),
    ("vi", "Tiếng Việt"),
];

/// Environment variable naming a directory of `<locale>.json` files.
pub const LOCALES_DIR_ENV: &str = "OPENREEL_LOCALES_DIR";

/// English dictionary embedded at compile time as the last-resort fallback.
/// Relative to this file: `src/` -> crate root -> `apps/` -> repo root.
const EMBEDDED_EN_JSON: &str = include_str!("../../../packages/i18n/src/en.json");

/// zh-CN dictionary, embedded at compile time (same relative path as en).
const EMBEDDED_ZH_CN_JSON: &str = include_str!("../../../packages/i18n/src/zh-CN.json");
/// cs dictionary, embedded at compile time.
const EMBEDDED_CS_JSON: &str = include_str!("../../../packages/i18n/src/cs.json");
/// fr dictionary, embedded at compile time.
const EMBEDDED_FR_JSON: &str = include_str!("../../../packages/i18n/src/fr.json");
/// tr dictionary, embedded at compile time.
const EMBEDDED_TR_JSON: &str = include_str!("../../../packages/i18n/src/tr.json");
/// vi dictionary, embedded at compile time.
const EMBEDDED_VI_JSON: &str = include_str!("../../../packages/i18n/src/vi.json");

/// Every locale dictionary embedded at compile time, as `(locale code,
/// JSON text)` pairs in [`LOCALES`] order. This is what makes non-English
/// locales work in the shipped binary, which stages no locale files on
/// disk (T743 Batch 0): the release `.exe` previously embedded only
/// English, so every other language selection silently fell back to `en`.
///
/// This is a `static`, not a `const`: every use of a `const` slice is
/// inlined and may be materialized as a distinct promoted static, so
/// the slice returned by [`embedded_locales`] need not be
/// `std::ptr::eq` to a separately iterated `const` copy (holds on
/// some toolchains but not, e.g., in Linux CI). A `static` has one
/// canonical address, so all accessors return the same table.
static EMBEDDED_DICTIONARIES: &'static [(&'static str, &'static str)] = &[
    ("en", EMBEDDED_EN_JSON),
    ("zh-CN", EMBEDDED_ZH_CN_JSON),
    ("cs", EMBEDDED_CS_JSON),
    ("fr", EMBEDDED_FR_JSON),
    ("tr", EMBEDDED_TR_JSON),
    ("vi", EMBEDDED_VI_JSON),
];

/// A flat source-keyed dictionary: English source string -> translation.
pub type Dictionary = HashMap<String, String>;

/// The language-select list: `(locale code, autonym)` for every locale.
pub fn languages() -> &'static [(&'static str, &'static str)] {
    LANGUAGE_NAMES
}

/// Locale codes available in this build, in language-select order: the
/// six codes embedded at compile time (see [`embedded_locales`]), in
/// [`LOCALES`] / `EMBEDDED_DICTIONARIES` table order. This is a catalogue
/// of exact shipped codes (`"zh-CN"`, not the `"zh"` alias accepted by
/// [`normalize_locale`]).
pub fn available_locales() -> &'static [&'static str] {
    LOCALES
}

/// Number of locales in [`available_locales`] (currently six).
pub fn locale_count() -> usize {
    available_locales().len()
}

/// Whether `code` denotes a shipped locale, following
/// [`try_normalize_locale`] / [`normalize_locale`] semantics: surrounding
/// whitespace and `_` are ignored, matching is ASCII case-insensitive,
/// a base language present in [`LOCALES`] suffices (`"fr-FR"`), and any
/// `zh` base maps to `"zh-CN"` (`"zh"`, `"zh-TW"`). Empty or unsupported
/// codes (`"de"`, `"es"`, `"ja"`, `"pt"`, ...) are not available.
pub fn is_available_locale(code: &str) -> bool {
    try_normalize_locale(code).is_some()
}

/// Native (endo)name of a shipped locale from [`LANGUAGE_NAMES`]
/// (`"en"` -> `"English"`, `"zh-CN"` -> `"简体中文"`, `"cs"` -> `"Čeština"`,
/// `"fr"` -> `"Français"`, `"tr"` -> `"Türkçe"`, `"vi"` -> `"Tiếng Việt"`),
/// or `"Unknown"` when `code` does not denote one. Lookup follows the
/// same normalization as [`is_available_locale`] (so `"zh"` and
/// `"FR_fr"` resolve), hence the result is `"Unknown"` exactly when
/// `is_available_locale(code)` is `false`.
pub fn locale_display_name(code: &str) -> &'static str {
    let normalized = match try_normalize_locale(code) {
        Some(normalized) => normalized,
        None => return "Unknown",
    };
    LANGUAGE_NAMES
        .iter()
        .find(|(locale, _)| *locale == normalized.as_str())
        .map(|&(_, name)| name)
        .unwrap_or("Unknown")
}

/// Fallible twin of [`normalize_locale`]: normalize `raw` to a shipped
/// locale, or `None` when unsupported (instead of the `"en"` fallback).
///
/// Rules are identical to [`normalize_locale`]: trim, `_` -> `-`,
/// case-insensitive exact match against [`LOCALES`], then base-language
/// match (`fr-FR` -> `fr`), with any `zh` base (`zh`, `zh-TW`, `zh-Hant`,
/// ...) mapping unconditionally to `"zh-CN"`. A supported English input
/// returns `Some("en")`, which distinguishes a deliberate/first-preference
/// English from an unsupported fallback — detection relies on that to stop
/// at a supported `"en"` rather than falling through to later candidates.
pub fn try_normalize_locale(raw: &str) -> Option<String> {
    let normalized = raw.trim().replace('_', "-");
    if normalized.is_empty() {
        return None;
    }
    for &locale in LOCALES {
        if normalized.eq_ignore_ascii_case(locale) {
            return Some(locale.to_string());
        }
    }
    let base = normalized
        .split('-')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if base == "zh" {
        return Some("zh-CN".to_string());
    }
    for &locale in LOCALES {
        if base.eq_ignore_ascii_case(locale) {
            return Some(locale.to_string());
        }
    }
    None
}

/// Normalize a user/system locale string to one of [`LOCALES`].
///
/// Matching is case-insensitive and treats `_` as `-` (`zh_CN` -> `zh-CN`).
/// A bare or prefixed `zh` maps to `"zh-CN"` (mirroring the TypeScript
/// `resolveLocale` in `packages/i18n/src/index.ts`); any other base language
/// present in [`LOCALES`] (`fr-FR` -> `fr`) is used as-is. Unknown or empty
/// input falls back to `"en"`.
pub fn normalize_locale(input: &str) -> &'static str {
    try_normalize_locale(input)
        .and_then(|normalized| {
            LOCALES
                .iter()
                .copied()
                .find(|&locale| locale == normalized.as_str())
        })
        .unwrap_or("en")
}

/// Strip POSIX `.encoding` / `@modifier` suffixes (`fr_FR.UTF-8` -> `fr_FR`,
/// `zh_TW.UTF-8@dict` -> `zh_TW`); also trims surrounding whitespace.
fn strip_posix_suffix(value: &str) -> &str {
    value.trim().split(['.', '@']).next().unwrap_or_default()
}

/// Candidate locales from environment variables, in precedence order:
/// `LANGUAGE` (colon-separated priority list, split on `:`) > `LC_ALL` >
/// `LC_MESSAGES` > `LANG`. Empty/whitespace entries are dropped. Pure:
/// reads only via `get_env`.
fn env_language_candidates<F>(get_env: &F) -> Vec<String>
where
    F: Fn(&str) -> Option<String>,
{
    let mut out = Vec::new();
    if let Some(language) = get_env("LANGUAGE") {
        for part in language.split(':') {
            let part = strip_posix_suffix(part);
            if !part.is_empty() {
                out.push(part.to_string());
            }
        }
    }
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(value) = get_env(key) {
            let stripped = strip_posix_suffix(&value);
            if !stripped.is_empty() {
                out.push(stripped.to_string());
            }
        }
    }
    out
}

/// Pure detection core: first *supported* candidate wins — env candidates
/// (`LANGUAGE` colon list > `LC_ALL` > `LC_MESSAGES` > `LANG`, see
/// `env_language_candidates`) in order, then `system_locales` (the OS
/// preferred-language list) in order. Unsupported candidates fall through;
/// a supported `"en"` stops the search (web `resolveLocale` parity);
/// if nothing is supported, `"en"`.
///
/// Explicit persisted settings are never consulted here and must never be
/// overridden by detection: callers invoke this only for the first-run
/// default when no explicit language is present (see [`default_language`]).
pub fn detect_language_from<F: Fn(&str) -> Option<String>>(
    get_env: F,
    system_locales: &[String],
) -> String {
    for candidate in env_language_candidates(&get_env)
        .iter()
        .chain(system_locales.iter())
    {
        if let Some(locale) = try_normalize_locale(strip_posix_suffix(candidate)) {
            return locale;
        }
    }
    "en".to_string()
}

/// Process-wide cache for [`detect_language`]: the platform query runs once.
static DETECTED_LANGUAGE: OnceLock<String> = OnceLock::new();

/// First-run default language: OS-detected locale (env chain first, then
/// the platform preferred-language list, then `"en"`; see
/// [`detect_language_from`]), normalized to a shipped locale. Cached for
/// the process lifetime.
///
/// This applies only when no explicit language is saved. An explicit
/// persisted setting — including a deliberate choice of English on a
/// non-English OS — is never re-detected or overridden; detection hooks
/// only the absence of a value (missing/corrupt settings, missing field).
pub fn detect_language() -> String {
    DETECTED_LANGUAGE
        .get_or_init(|| {
            let system_locales: Vec<String> = sys_locale::get_locales().collect();
            detect_language_from(|key| std::env::var(key).ok(), &system_locales)
        })
        .clone()
}

/// Alias for [`detect_language`] (the name used in the T943 design doc).
pub fn detected_system_language() -> String {
    detect_language()
}

/// Default language to use when no explicit language is saved: the
/// detected system language ([`detect_language`]).
///
/// Explicit settings are never re-detected: a persisted `settings.language`
/// (even `"en"` chosen deliberately) goes through the existing
/// normalization/sanitization path unchanged. This function is only
/// reached via absence points — the serde missing-field default and
/// `Settings::default()` — never as `"if language == en then detect"`.
pub fn default_language() -> String {
    detect_language()
}

/// Parse a flat locale JSON document (`{"File": "文件", ...}`).
///
/// Returns an error if the document is not a JSON object of strings.
pub fn parse_dictionary(json: &str) -> Result<Dictionary, serde_json::Error> {
    serde_json::from_str(json)
}

/// The `(locale code, embedded JSON text)` pairs compiled into the
/// binary, in [`LOCALES`] order — one entry per shipped locale.
pub fn embedded_locales() -> &'static [(&'static str, &'static str)] {
    EMBEDDED_DICTIONARIES
}

/// The embedded dictionary for `locale` (normalized via
/// [`normalize_locale`], so `"zh"`/`"zh_CN"` resolve to `zh-CN` and
/// unknown codes to `en`), parsed from the compile-time copy. Returns
/// `None` only if the embedded JSON for that locale fails to parse.
pub fn embedded_dictionary(locale: &str) -> Option<Dictionary> {
    let normalized = normalize_locale(locale);
    let json = EMBEDDED_DICTIONARIES
        .iter()
        .find(|(code, _)| *code == normalized)?
        .1;
    parse_dictionary(json).ok()
}

/// Directories searched (in order) for `<locale>.json` files; see the
/// module docs for the full loading order.
pub fn candidate_locale_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if !dirs.contains(&path) {
            dirs.push(path);
        }
    };

    if let Ok(dir) = std::env::var(LOCALES_DIR_ENV) {
        let dir = dir.trim();
        if !dir.is_empty() {
            push(PathBuf::from(dir));
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            // Ancestors subsume exe-relative `../../packages/i18n/src`
            // (dev `target/debug`) and installed sibling layouts alike.
            for ancestor in exe_dir.ancestors() {
                push(
                    ancestor
                        .join("packages")
                        .join("i18n")
                        .join("src"),
                );
                push(ancestor.join("locales"));
            }
        }
    }

    // Compile-time dev fallback: <repo>/apps/native-editor/../../packages/...
    push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("packages")
            .join("i18n")
            .join("src"),
    );

    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            push(
                ancestor
                    .join("packages")
                    .join("i18n")
                    .join("src"),
            );
        }
    }

    dirs
}

/// Load `<locale>.json` from the first candidate directory that contains a
/// readable, parseable file. Returns `None` if every candidate fails.
fn load_dictionary_from_disk(locale: &str) -> Option<Dictionary> {
    let file_name = format!("{locale}.json");
    for dir in candidate_locale_dirs() {
        let path = dir.join(&file_name);
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(dictionary) = parse_dictionary(&text) {
                return Some(dictionary);
            }
        }
    }
    None
}

/// Process-wide cache of resolved dictionaries, keyed by normalized
/// locale. Stores the resolved outcome per requested locale — `Some(dict)`
/// for a disk or embedded hit, `None` when neither source produced a
/// dictionary (callers then fall back to English) — so a repeated load
/// never re-walks the candidate paths or re-parses the JSON. Lifetime is
/// the process: env/file changes mid-process are not picked up (restart
/// to reload); see the module docs.
static DICTIONARY_CACHE: OnceLock<Mutex<HashMap<String, Option<Dictionary>>>> = OnceLock::new();

fn dictionary_cache() -> &'static Mutex<HashMap<String, Option<Dictionary>>> {
    DICTIONARY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Lock recovering from poisoning (mirror of `mcp_server::lock`): the
/// cache must stay usable even if a thread panicked while holding it.
fn lock_dictionary_cache() -> MutexGuard<'static, HashMap<String, Option<Dictionary>>> {
    dictionary_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Load `<locale>.json` for `locale` (normalized internally; idempotent
/// for the already-normalized codes existing callers pass): first readable,
/// parseable on-disk file (see [`candidate_locale_dirs`]), else the
/// compile-time embedded copy for that locale. Disk stays first so the
/// `$OPENREEL_LOCALES_DIR` override and dev-time edits without a rebuild
/// keep working; the embedded copy is what covers the shipped binary,
/// where no locale files exist on disk.
///
/// The resolved result is cached per normalized locale in
/// [`DICTIONARY_CACHE`] and reused (cloned) on later loads in this process,
/// so [`I18n::new`]/[`I18n::set_locale`] pay the probe walk + parse only
/// once per locale. The lock is not held across the disk walk: concurrent
/// first loads of a locale may both probe, then race to insert the same
/// resolved dictionary (last write wins, content identical).
fn load_dictionary(locale: &str) -> Option<Dictionary> {
    let normalized = normalize_locale(locale);
    {
        let cache = lock_dictionary_cache();
        if let Some(cached) = cache.get(normalized) {
            return cached.clone();
        }
    }
    let resolved =
        load_dictionary_from_disk(normalized).or_else(|| embedded_dictionary(normalized));
    lock_dictionary_cache().insert(normalized.to_string(), resolved.clone());
    resolved
}

/// English dictionary from disk, falling back to the embedded copy.
fn load_english() -> Dictionary {
    load_dictionary("en").unwrap_or_default()
}

/// Substitute `{name}` placeholders in `template` from `args` (pure).
///
/// Web parity: this mirrors the `\{(\w+)\}` replacement in
/// `packages/i18n/src/translate.ts` (`\w` = `[A-Za-z0-9_]`), e.g.
/// `({animatedCount} animated)`. Rules:
///
/// - Every `{name}` whose name has a matching entry in `args` is replaced
///   by that entry's value; repeated placeholders are all replaced. If
///   `args` contains duplicate names, the first matching entry wins.
/// - A placeholder with no matching arg is left intact verbatim (including
///   the braces), as are empty/invalid braces (`{}`, `{a b}`) and an
///   unterminated `{` / `{name` at end of input.
/// - Args with an empty name are ignored: parsed placeholder names are
///   never empty, so `""` can never match (and `{}` is not a placeholder).
/// - Empty `args` (or a template with no `{`) returns `template` unchanged.
/// - Single pass: the scan walks `template` only, left to right, building
///   the output. Inserted values are copied verbatim and never re-scanned,
///   so a value containing braces (e.g. `{b}`) stays as-is even if `b` also
///   has an arg.
/// - No escaping mechanism: `{{` is not an escape sequence and there is no
///   way to quote a literal placeholder. Nested braces follow the scan: at
///   the first `{` of `{{a}}` the name parse fails (the next char is `{`,
///   not a word char), so that `{` is emitted literally and the scan
///   advances by one char, after which `{a}` matches normally. Hence
///   `{{a}}` with `a -> X` yields `{X}`, and with no `a` arg the whole
///   `{{a}}` is left intact.
pub fn format_template(template: &str, args: &[(&str, &str)]) -> String {
    if args.is_empty() || !template.contains('{') {
        return template.to_string();
    }
    let bytes = template.as_bytes();
    let mut out = String::with_capacity(template.len());
    let mut i = 0;
    while i < template.len() {
        let rest = &template[i..];
        if !rest.starts_with('{') {
            let ch = rest.chars().next().expect("i is at a char boundary");
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        // At '{': try to parse a placeholder `{name}` (`name` = `[A-Za-z0-9_]+`).
        let name_start = i + 1;
        let mut j = name_start;
        while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
            j += 1;
        }
        if j > name_start && j < bytes.len() && bytes[j] == b'}' {
            let name = &template[name_start..j];
            let mut replacement: Option<&str> = None;
            for (arg_name, arg_value) in args {
                if *arg_name == name {
                    replacement = Some(*arg_value);
                    break;
                }
            }
            match replacement {
                Some(value) => out.push_str(value),
                // Unknown placeholder: left intact verbatim.
                None => out.push_str(&template[i..j + 1]),
            }
            i = j + 1;
        } else {
            // Not a valid placeholder here (empty/invalid name or no closing
            // `}`): emit `{` literally and advance by one char, so a `{`
            // immediately following (nested case) is reconsidered next step,
            // and an unterminated tail is copied through unchanged.
            out.push('{');
            i += 1;
        }
    }
    out
}

/// Substitute `{placeholder}`s in `template` from `args`.
///
/// Backward-compatible alias for [`format_template`] with identical
/// semantics (see that function for the full placeholder rules).
pub fn substitute(template: &str, args: &[(&str, &str)]) -> String {
    format_template(template, args)
}

/// Translations for the active locale, with English as fallback.
///
/// `current` holds the active locale's dictionary (empty when neither an
/// on-disk file nor the embedded copy could be loaded, in which case
/// everything falls back to `en`); `en` holds the English dictionary. A
/// key missing from both resolves to the key itself, since keys are the
/// English source strings.
#[derive(Debug, Clone)]
pub struct I18n {
    locale: String,
    current: Dictionary,
    en: Dictionary,
}

impl I18n {
    /// Load dictionaries for `preferred` (normalized via
    /// [`normalize_locale`]): on-disk files first (see module docs), then
    /// the compile-time embedded copy for that locale, so a shipped binary
    /// with no locale files on disk still gets its language. A locale
    /// with neither source starts empty and falls back to English in `t`.
    /// Repeated construction in one process reuses the per-locale cache
    /// (see `load_dictionary`).
    pub fn new(preferred: &str) -> Self {
        let locale = normalize_locale(preferred);
        let en = load_english();
        let current = if locale == "en" {
            en.clone()
        } else {
            load_dictionary(locale).unwrap_or_default()
        };
        Self {
            locale: locale.to_string(),
            current,
            en,
        }
    }

    /// Build from already-parsed dictionaries (no filesystem access).
    /// Used by tests and by callers that load dictionaries themselves.
    pub fn from_dicts(locale: &str, current: Dictionary, en: Dictionary) -> Self {
        Self {
            locale: normalize_locale(locale).to_string(),
            current,
            en,
        }
    }

    /// The active locale code, e.g. `"zh-CN"`.
    pub fn locale(&self) -> &str {
        &self.locale
    }

    /// Switch the active locale: its dictionary comes from disk or, failing
    /// that, from the embedded copy (see [`I18n::new`]), reused from the
    /// per-locale cache when this process has already loaded that locale.
    /// The English fallback dictionary is kept as already loaded.
    pub fn set_locale(&mut self, preferred: &str) {
        let locale = normalize_locale(preferred);
        self.current = if locale == "en" {
            self.en.clone()
        } else {
            load_dictionary(locale).unwrap_or_default()
        };
        self.locale = locale.to_string();
    }

    /// The language-select list: `(locale code, autonym)` pairs.
    pub fn available_languages(&self) -> &'static [(&'static str, &'static str)] {
        LANGUAGE_NAMES
    }

    /// Translate `key` (an English source string), substituting any
    /// `{placeholder}`s from `args`. Lookup order: current locale, then
    /// English, then the key itself. Equivalent to [`I18n::t_args`].
    pub fn t(&self, key: &str, args: &[(&str, &str)]) -> String {
        self.t_args(key, args)
    }

    /// Translate `key` and substitute `{placeholder}`s from `args`.
    ///
    /// The template comes from the `t` lookup chain — current locale
    /// dictionary, then the English dictionary, then the key itself — and
    /// is then run through [`format_template`] (unknown placeholders left
    /// intact, single pass, no escaping; see that function for the full
    /// replacement rules).
    pub fn t_args(&self, key: &str, args: &[(&str, &str)]) -> String {
        let template = self
            .current
            .get(key)
            .or_else(|| self.en.get(key))
            .map(String::as_str)
            .unwrap_or(key);
        format_template(template, args)
    }
}

impl Default for I18n {
    /// English, loaded from disk with the embedded copy as fallback.
    fn default() -> Self {
        Self::new("en")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict(entries: &[(&str, &str)]) -> Dictionary {
        entries
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn embedded_english_parses_and_covers_samples() {
        let en = parse_dictionary(EMBEDDED_EN_JSON).expect("embedded en.json must parse");
        assert!(!en.is_empty());
        assert_eq!(en.get("File").map(String::as_str), Some("File"));
    }

    #[test]
    fn missing_key_falls_back_to_english_then_to_key() {
        // `en` value deliberately differs from the key so the test proves
        // the English dictionary (not the key) supplied the fallback text.
        let en = dict(&[("Import", "Import (en)")]);
        let current = dict(&[("File", "文件")]);
        let i18n = I18n::from_dicts("zh-CN", current, en);

        // Present only in English -> English fallback wins over the key.
        assert_eq!(i18n.t("Import", &[]), "Import (en)");
        // Missing from both dictionaries -> the key itself is returned.
        assert_eq!(i18n.t("No such string", &[]), "No such string");
    }

    #[test]
    fn placeholder_substitution() {
        let en = dict(&[("Hello {name}, {count} clips", "Hello {name}, {count} clips")]);
        let i18n = I18n::from_dicts("en", dict(&[]), en);
        assert_eq!(
            i18n.t("Hello {name}, {count} clips", &[("name", "Ada"), ("count", "3")]),
            "Hello Ada, 3 clips"
        );
        // Repeated placeholder is substituted everywhere.
        let repeated = I18n::from_dicts("en", dict(&[]), dict(&[("{x} and {x}", "{x} and {x}")]));
        assert_eq!(repeated.t("{x} and {x}", &[("x", "y")]), "y and y");
        // Missing arg leaves the placeholder untouched (web parity).
        assert_eq!(
            i18n.t("Hello {name}, {count} clips", &[("name", "Ada")]),
            "Hello Ada, {count} clips"
        );
        // No args at all returns the template unchanged.
        assert_eq!(
            i18n.t("Hello {name}, {count} clips", &[]),
            "Hello {name}, {count} clips"
        );
    }

    #[test]
    fn format_template_basic_multiple_repeated_and_unknown() {
        // Basic substitution.
        assert_eq!(
            format_template("Hello {name}!", &[("name", "Ada")]),
            "Hello Ada!"
        );
        // Multiple distinct placeholders.
        assert_eq!(
            format_template(
                " ({animatedCount} animated) in {length}s",
                &[("animatedCount", "3"), ("length", "12")]
            ),
            " (3 animated) in 12s"
        );
        // Repeated placeholders are all replaced.
        assert_eq!(
            format_template("{x} and {x} and {x}", &[("x", "y")]),
            "y and y and y"
        );
        // Unknown placeholders are left intact verbatim.
        assert_eq!(
            format_template("Hello {name}, {count} clips", &[("name", "Ada")]),
            "Hello Ada, {count} clips"
        );
        assert_eq!(format_template("{missing}", &[("name", "Ada")]), "{missing}");
        // Duplicate arg names: the first matching entry wins.
        assert_eq!(
            format_template("{x}", &[("x", "first"), ("x", "second")]),
            "first"
        );
        // Adjacent placeholders with nothing between them.
        assert_eq!(
            format_template("{a}{b}", &[("a", "1"), ("b", "2")]),
            "12"
        );
    }

    #[test]
    fn format_template_empty_args_leaves_template_unchanged() {
        assert_eq!(format_template("Hello {name}", &[]), "Hello {name}");
        assert_eq!(format_template("{{a}}", &[]), "{{a}}");
        assert_eq!(format_template("plain text", &[]), "plain text");
        // Also when there is simply no placeholder to substitute.
        assert_eq!(
            format_template("plain text", &[("x", "y")]),
            "plain text"
        );
    }

    #[test]
    fn format_template_empty_name_args_are_ignored() {
        // An empty-name arg never matches a (non-empty) placeholder name.
        assert_eq!(format_template("{a}", &[("", "X")]), "{a}");
        assert_eq!(
            format_template("{a}", &[("", "X"), ("a", "Y")]),
            "Y"
        );
        // `{}` is not a placeholder at all, even with an empty-name arg.
        assert_eq!(format_template("{}", &[("", "X")]), "{}");
    }

    #[test]
    fn format_template_brace_values_are_not_rescanned() {
        // Single pass: the inserted "{b}" must not be re-scanned, so the
        // `b` arg ("X") does not fire inside it.
        assert_eq!(
            format_template("{a}", &[("a", "{b}"), ("b", "X")]),
            "{b}"
        );
        // Self-referential and unterminated-looking values stay verbatim.
        assert_eq!(format_template("{a}", &[("a", "{a}")]), "{a}");
        assert_eq!(format_template("<{a}>", &[("a", "{oops")]), "<{oops>");
        // A later genuine placeholder in the template still substitutes.
        assert_eq!(
            format_template("{a} {b}", &[("a", "{b}"), ("b", "X")]),
            "{b} X"
        );
    }

    #[test]
    fn format_template_unterminated_and_invalid_braces_left_intact() {
        // Unterminated: lone `{`, trailing `{`, and `{name` with no `}`.
        assert_eq!(format_template("{", &[("a", "X")]), "{");
        assert_eq!(format_template("text {", &[("a", "X")]), "text {");
        assert_eq!(format_template("{a", &[("a", "X")]), "{a");
        assert_eq!(
            format_template("{a} and {b", &[("a", "X"), ("b", "Y")]),
            "X and {b"
        );
        // Invalid placeholder names (empty, spaces, punctuation) are not
        // placeholders: left intact, and scanning continues past them.
        assert_eq!(format_template("{}", &[("a", "X")]), "{}");
        assert_eq!(format_template("{a b}", &[("a", "X")]), "{a b}");
        assert_eq!(format_template("{-}", &[("a", "X")]), "{-}");
        assert_eq!(
            format_template("{a b} {a}", &[("a", "X")]),
            "{a b} X"
        );
        // A stray closing brace is ordinary text.
        assert_eq!(format_template("a}b", &[("a", "X")]), "a}b");
    }

    #[test]
    fn format_template_nested_braces_behavior_is_pinned() {
        // Scan is left-to-right, advancing one char past a `{` that does
        // not start a valid placeholder. In "{{a}}" the first `{` fails
        // (next char `{` is not a word char), is emitted literally, then
        // "{a}" matches: result is "{" + substitution + "}". ("{{" is
        // NOT an escape sequence.)
        assert_eq!(format_template("{{a}}", &[("a", "X")]), "{X}");
        // With no matching arg the inner placeholder is unknown too, so
        // the whole nested form survives verbatim.
        assert_eq!(format_template("{{a}}", &[("b", "X")]), "{{a}}");
        assert_eq!(format_template("{{a}}", &[]), "{{a}}");
        // Same advance-one rule for a placeholder nested after other text
        // inside braces: "{a{b}}" keeps the outer text and substitutes {b}.
        assert_eq!(format_template("{a{b}}", &[("b", "X")]), "{aX}");
        // Triple braces: two literal `{`s, then the placeholder, then `}`.
        assert_eq!(format_template("{{{a}}}", &[("a", "X")]), "{{X}}");
    }

    #[test]
    fn t_args_uses_lookup_chain_then_substitutes() {
        let en = dict(&[
            ("Hello {name}", "Hello {name} (en)"),
            ("Bye {name}", "Bye {name} (en)"),
        ]);
        let current = dict(&[("Hello {name}", "你好 {name}")]);
        let i18n = I18n::from_dicts("zh-CN", current, en);

        // Current locale wins over English, then substitution applies.
        assert_eq!(i18n.t_args("Hello {name}", &[("name", "Ada")]), "你好 Ada");
        // Missing from current -> English template, then substitution.
        assert_eq!(
            i18n.t_args("Bye {name}", &[("name", "Ada")]),
            "Bye Ada (en)"
        );
        // Missing from both -> the key itself is the template.
        assert_eq!(i18n.t_args("Hi {name}", &[("name", "Ada")]), "Hi Ada");
        // t_args and t agree; empty args leave the template unchanged.
        assert_eq!(
            i18n.t_args("Hello {name}", &[("name", "Ada")]),
            i18n.t("Hello {name}", &[("name", "Ada")])
        );
        assert_eq!(i18n.t_args("Hello {name}", &[]), "你好 {name}");
        // Unknown placeholders survive through t_args as through t.
        assert_eq!(
            i18n.t_args("Hi {name}", &[("other", "Ada")]),
            "Hi {name}"
        );
    }

    #[test]
    fn substitute_is_format_template_alias() {
        let args: &[(&str, &str)] = &[("name", "Ada"), ("count", "3")];
        assert_eq!(
            substitute("Hello {name}, {count} clips", args),
            format_template("Hello {name}, {count} clips", args)
        );
        assert_eq!(
            substitute("{{name}}", args),
            format_template("{{name}}", args)
        );
    }

    #[test]
    fn embedded_locales_cover_all_six() {
        // T743 Batch 0: every shipped locale is embedded, so the release
        // binary (no locale files on disk) is not English-only.
        let embedded = embedded_locales();
        assert_eq!(embedded.len(), 6);
        assert_eq!(embedded.len(), LOCALES.len());
        for (index, (code, _json)) in embedded.iter().enumerate() {
            assert_eq!(*code, LOCALES[index]);
        }
        // Each embedded copy parses, is non-empty, and translates a known
        // sample key without touching the filesystem.
        let expected_file: &[(&str, &str)] = &[
            ("en", "File"),
            ("zh-CN", "文件"),
            ("cs", "Soubor"),
            ("fr", "Fichier"),
            ("tr", "Dosya"),
            ("vi", "Tệp"),
        ];
        let en = embedded_dictionary("en").expect("embedded en must parse");
        for &(code, expected) in expected_file {
            let dictionary =
                embedded_dictionary(code).unwrap_or_else(|| panic!("embedded {code} must parse"));
            assert!(!dictionary.is_empty(), "embedded {code} is empty");
            let i18n = I18n::from_dicts(code, dictionary, en.clone());
            assert_eq!(i18n.t("File", &[]), expected, "File in {code}");
        }
        // Locale variants normalize onto the embedded copies.
        let zh_variant = embedded_dictionary("zh").expect("embedded zh must parse");
        assert_eq!(zh_variant.get("File").map(String::as_str), Some("文件"));
        let fr_variant = embedded_dictionary("FR_fr").expect("embedded FR_fr must parse");
        assert_eq!(fr_variant.get("File").map(String::as_str), Some("Fichier"));
    }

    #[test]
    fn embedded_missing_key_falls_back_to_english() {
        // Real embedded dictionaries: drop one key from zh-CN, mark the
        // English value distinctively, and the English dictionary (not
        // the key itself, and not any disk file) supplies the text.
        let mut zh = embedded_dictionary("zh-CN").expect("embedded zh-CN must parse");
        assert!(zh.remove("File").is_some());
        let mut en = embedded_dictionary("en").expect("embedded en must parse");
        en.insert("File".to_string(), "File (en)".to_string());
        let i18n = I18n::from_dicts("zh-CN", zh, en);
        assert_eq!(i18n.t("File", &[]), "File (en)");
    }

    #[test]
    fn native_batch0_keys_resolve_in_embedded_english() {
        // T743 §2: direct `t()` keys used by native code (app.rs menus /
        // close guard, shortcuts_help.rs header) that were absent from
        // en.json. Keys are the exact ASCII strings the call sites pass;
        // the two `...` menu items map to the web-style U+2026 ellipsis
        // in the value, mirroring the existing `Open…` web key.
        let cases: &[(&str, &str)] = &[
            ("Open...", "Open\u{2026}"),
            ("Export MP4...", "Export MP4\u{2026}"),
            ("About OpenEditor", "About OpenEditor"),
            ("Add Text Clip", "Add Text Clip"),
            ("Back to Editor", "Back to Editor"),
            ("Reset Zoom", "Reset Zoom"),
            ("Shortcut", "Shortcut"),
            (
                "The current project has unsaved changes. Save before closing?",
                "The current project has unsaved changes. Save before closing?",
            ),
        ];
        let en = parse_dictionary(EMBEDDED_EN_JSON).expect("embedded en.json must parse");
        let i18n = I18n::from_dicts("en", en.clone(), en.clone());
        for &(key, expected) in cases {
            let value = en
                .get(key)
                .unwrap_or_else(|| panic!("en.json is missing native key {key:?}"));
            assert!(!value.trim().is_empty(), "empty value for {key:?}");
            assert_eq!(value, expected, "en value for {key:?}");
            assert_eq!(i18n.t(key, &[]), expected, "t() for {key:?}");
        }
    }

    #[test]
    fn zh_cn_sample_key() {
        let zh = embedded_dictionary("zh-CN").expect("embedded zh-CN must parse");
        let en = parse_dictionary(EMBEDDED_EN_JSON).expect("embedded en.json must parse");
        let i18n = I18n::from_dicts("zh-CN", zh, en);
        assert_eq!(i18n.t("File", &[]), "文件");
        assert_eq!(i18n.t("Save", &[]), "保存");
        // Real placeholder-bearing zh-CN entry.
        assert_eq!(
            i18n.t(" ({animatedCount} animated)", &[("animatedCount", "3")]),
            " (3动画)."
        );
    }

    #[test]
    fn tour_catalogs_resolve_in_every_embedded_locale() {
        // T3120 (tour audit S7/G6): both retained tour catalogs — the
        // live coach marks (`onboarding::COACH_MARKS`) and the
        // reference Help-tour steps (`shortcuts_help::HELP_TOUR_STEPS`)
        // — have their title/body copy registered as dictionary keys
        // in en.json and all five shipped translations, and the
        // placeholder-bearing step counter substitutes under zh-CN.
        let mut keys: Vec<&str> = Vec::new();
        for mark in crate::onboarding::COACH_MARKS {
            keys.push(mark.title);
            keys.push(mark.body);
        }
        for step in crate::shortcuts_help::HELP_TOUR_STEPS {
            keys.push(step.title);
            keys.push(step.body);
        }
        let mut zh_cn = None;
        for &(code, _json) in embedded_locales() {
            let dictionary =
                embedded_dictionary(code).unwrap_or_else(|| panic!("embedded {code} must parse"));
            for &key in &keys {
                let value = dictionary
                    .get(key)
                    .unwrap_or_else(|| panic!("{code}.json is missing tour copy key {key:?}"));
                assert!(
                    !value.trim().is_empty(),
                    "empty {code} translation for tour copy key {key:?}"
                );
            }
            if code == "zh-CN" {
                zh_cn = Some(dictionary);
            }
        }
        let zh = zh_cn.expect("embedded zh-CN dictionary");
        let en = embedded_dictionary("en").expect("embedded en must parse");
        let i18n = I18n::from_dicts("zh-CN", zh, en);
        let first = crate::onboarding::COACH_MARKS[0];
        assert_eq!(i18n.t(first.title, &[]), "媒体池");
        assert_eq!(
            i18n.t(
                "Step {current} of {total}",
                &[("current", "1"), ("total", "9")]
            ),
            "第 1 步，共 9 步"
        );
        assert_eq!(i18n.t("Next", &[]), "下一个");
        assert_eq!(i18n.t("Finish", &[]), "完成");
        assert_eq!(i18n.t("Dismiss", &[]), "关闭");
    }

    #[test]
    fn normalize_locale_cases() {
        assert_eq!(normalize_locale("en"), "en");
        assert_eq!(normalize_locale("zh-CN"), "zh-CN");
        assert_eq!(normalize_locale("ZH_cn"), "zh-CN");
        assert_eq!(normalize_locale("zh"), "zh-CN");
        assert_eq!(normalize_locale("fr-FR"), "fr");
        assert_eq!(normalize_locale(""), "en");
        assert_eq!(normalize_locale("xx-YY"), "en");
    }

    #[test]
    fn try_normalize_locale_matrix() {
        // Supported: exact, base-language, and case/underscore variants.
        let supported: &[(&str, &str)] = &[
            ("en", "en"),
            ("en-GB", "en"),
            ("EN_us", "en"),
            ("fr", "fr"),
            ("fr-FR", "fr"),
            ("FR_fr", "fr"),
            ("cs-CZ", "cs"),
            ("tr-TR", "tr"),
            ("vi-VN", "vi"),
            ("zh-CN", "zh-CN"),
            ("ZH_cn", "zh-CN"),
            ("zh", "zh-CN"),
            // Existing zh mapping: any zh base -> zh-CN (incl. Traditional).
            ("zh-TW", "zh-CN"),
            ("zh-Hant-TW", "zh-CN"),
            ("zh-HK", "zh-CN"),
            ("  fr  ", "fr"),
        ];
        for &(input, expected) in supported {
            assert_eq!(
                try_normalize_locale(input),
                Some(expected.to_string()),
                "try_normalize_locale({input:?})"
            );
            assert_eq!(normalize_locale(input), expected, "normalize_locale({input:?})");
        }
        // Unsupported / empty -> None (no "en" fallback in the twin).
        for input in ["", "  ", "de", "de-DE", "xx-YY", "C", "POSIX"] {
            assert_eq!(try_normalize_locale(input), None, "try_normalize_locale({input:?})");
            assert_eq!(normalize_locale(input), "en", "normalize fallback for {input:?}");
        }
        // Supported en is Some("en"), distinct from unsupported None above.
        assert_eq!(try_normalize_locale("en-US"), Some("en".to_string()));
    }

    fn env_from<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            for &(name, value) in pairs {
                if name == key {
                    return Some(value.to_string());
                }
            }
            None
        }
    }

    fn system(locales: &[&str]) -> Vec<String> {
        locales.iter().map(|locale| (*locale).to_string()).collect()
    }

    #[test]
    fn detect_language_from_env_priority_colon_list_and_fallthrough() {
        // Precedence: LANGUAGE > LC_ALL > LC_MESSAGES > LANG.
        assert_eq!(
            detect_language_from(
                env_from(&[
                    ("LANGUAGE", "tr"),
                    ("LC_ALL", "fr_FR"),
                    ("LC_MESSAGES", "cs_CZ"),
                    ("LANG", "vi_VN"),
                ]),
                &system(&["en"]),
            ),
            "tr"
        );
        assert_eq!(
            detect_language_from(
                env_from(&[("LC_ALL", "fr_FR"), ("LC_MESSAGES", "cs_CZ"), ("LANG", "vi_VN")]),
                &system(&[]),
            ),
            "fr"
        );
        assert_eq!(
            detect_language_from(
                env_from(&[("LC_MESSAGES", "cs_CZ"), ("LANG", "vi_VN")]),
                &system(&[]),
            ),
            "cs"
        );
        assert_eq!(
            detect_language_from(env_from(&[("LANG", "vi_VN")]), &system(&[])),
            "vi"
        );
        // LANGUAGE colon list: first supported entry wins.
        assert_eq!(
            detect_language_from(
                env_from(&[("LANGUAGE", "fr_FR.UTF-8:en_US")]),
                &system(&["cs"]),
            ),
            "fr"
        );
        assert_eq!(
            detect_language_from(
                env_from(&[("LANGUAGE", "de-DE:cs_CZ")]),
                &system(&[]),
            ),
            "cs"
        );
        // Unsupported LANGUAGE entries fall through to LC_ALL.
        assert_eq!(
            detect_language_from(
                env_from(&[("LANGUAGE", "de:xx"), ("LC_ALL", "tr")]),
                &system(&[]),
            ),
            "tr"
        );
        // Unsupported env falls through to the system list (order kept).
        assert_eq!(
            detect_language_from(
                env_from(&[("LC_ALL", "de_DE.UTF-8")]),
                &system(&["fr-FR"]),
            ),
            "fr"
        );
        // POSIX suffix/modifier stripping; zh base rule applies.
        assert_eq!(
            detect_language_from(env_from(&[("LANG", "zh_TW.UTF-8@dict")]), &system(&[])),
            "zh-CN"
        );
        assert_eq!(
            detect_language_from(env_from(&[("LANG", "zh-Hant-TW")]), &system(&[])),
            "zh-CN"
        );
        // C locale does not block later candidates.
        assert_eq!(
            detect_language_from(env_from(&[("LANG", "C.UTF-8")]), &system(&["vi-VN"])),
            "vi"
        );
        // Blanks are treated as unset.
        assert_eq!(
            detect_language_from(
                env_from(&[("LANGUAGE", "  "), ("LC_ALL", ""), ("LANG", "")]),
                &system(&["tr"]),
            ),
            "tr"
        );
        // Nothing anywhere -> "en".
        assert_eq!(detect_language_from(env_from(&[]), &system(&[])), "en");
    }

    #[test]
    fn detect_language_from_supported_en_stops_the_search() {
        // System list: supported en first -> en, later fr never reached.
        assert_eq!(
            detect_language_from(env_from(&[]), &system(&["en-GB", "fr"])),
            "en"
        );
        // Env en wins over a supported system locale.
        assert_eq!(
            detect_language_from(env_from(&[("LANG", "en_US")]), &system(&["fr"])),
            "en"
        );
        // Platform list loop skips unsupported entries only.
        assert_eq!(
            detect_language_from(env_from(&[]), &system(&["de-DE", "cs-CZ"])),
            "cs"
        );
    }

    #[test]
    fn detect_language_is_a_shipped_locale() {
        // Host-independent invariant: whatever the CI/dev machine locale,
        // the cached detector always lands on a shipped locale, and
        // repeated calls (cache) agree.
        let detected = detect_language();
        assert!(
            LOCALES.contains(&detected.as_str()),
            "detect_language() = {detected:?} not in LOCALES"
        );
        assert_eq!(detect_language(), detected);
        assert_eq!(detected_system_language(), detected);
        assert_eq!(default_language(), detected);
        assert!(LOCALES.contains(&default_language().as_str()));
    }

    #[test]
    fn language_select_list_matches_locales() {
        let i18n = I18n::from_dicts("en", dict(&[]), dict(&[]));
        let options = i18n.available_languages();
        assert_eq!(options.len(), LOCALES.len());
        for (code, _name) in options {
            assert!(LOCALES.contains(code), "unknown locale in select list: {code}");
        }
        assert!(options.contains(&("zh-CN", "简体中文")));
        assert_eq!(languages(), LANGUAGE_NAMES);
    }

    #[test]
    fn parse_dictionary_rejects_non_string_values() {
        assert!(parse_dictionary(r#"{"File": 3}"#).is_err());
        assert!(parse_dictionary(r#"{"File": "文件"}"#).is_ok());
    }

    #[test]
    fn load_dictionary_caches_resolved_dictionary_per_locale() {
        // Behavioral: a second load of the same locale returns an equal
        // dictionary (served from the cache, no re-probe/re-parse).
        let first = load_dictionary("fr").expect("fr dictionary must resolve");
        assert!(!first.is_empty());
        assert_eq!(first.get("File").map(String::as_str), Some("Fichier"));
        let second = load_dictionary("fr").expect("fr dictionary must resolve");
        assert_eq!(first, second);
        // Variant spellings normalize onto the same cache key.
        assert_eq!(load_dictionary("FR_fr"), Some(first.clone()));
        // White-box: the resolved dictionary is cached under the
        // normalized locale key.
        {
            let cache = lock_dictionary_cache();
            assert_eq!(cache.get("fr"), Some(&Some(first.clone())));
        }
        // The pub embedded path is unchanged and bypasses the cache.
        let embedded = embedded_dictionary("fr").expect("embedded fr must parse");
        assert_eq!(embedded.get("File").map(String::as_str), Some("Fichier"));
    }

    #[test]
    fn load_dictionary_missing_locale_resolves_to_english() {
        let en = load_dictionary("en").expect("en dictionary must resolve");
        assert!(!en.is_empty());
        // Unknown/empty input normalizes to en, so the cached English
        // dictionary is the resolved outcome (fallback intact).
        assert_eq!(load_dictionary("xx-YY"), Some(en.clone()));
        assert_eq!(load_dictionary(""), Some(en));
        let i18n = I18n::new("xx-YY");
        assert_eq!(i18n.locale(), "en");
        assert_eq!(i18n.t("File", &[]), "File");
    }

    #[test]
    fn set_locale_works_after_dictionary_cached() {
        // Prime the cache the way startup would, then switch locales:
        // set_locale must serve the cached dictionaries correctly.
        let _ = load_dictionary("fr");
        let mut i18n = I18n::new("en");
        i18n.set_locale("fr");
        assert_eq!(i18n.locale(), "fr");
        assert_eq!(i18n.t("File", &[]), "Fichier");
        i18n.set_locale("zh");
        assert_eq!(i18n.locale(), "zh-CN");
        assert_eq!(i18n.t("File", &[]), "文件");
        i18n.set_locale("en");
        assert_eq!(i18n.locale(), "en");
        assert_eq!(i18n.t("File", &[]), "File");
        // English-then-key fallback chain still intact after switching.
        assert_eq!(i18n.t("No such string", &[]), "No such string");
    }

    #[test]
    fn available_locales_match_embedded_codes_and_count() {
        // Exactly the six compile-time embedded locale codes (verified
        // against the EMBEDDED_* constants / EMBEDDED_DICTIONARIES table),
        // in table order.
        let expected: &[&str] = &["en", "zh-CN", "cs", "fr", "tr", "vi"];
        assert_eq!(available_locales().len(), expected.len());
        for (actual, want) in available_locales().iter().zip(expected.iter()) {
            assert_eq!(*actual, *want);
        }
        assert_eq!(locale_count(), 6);
        assert_eq!(locale_count(), available_locales().len());
        assert_eq!(locale_count(), embedded_locales().len());
        assert_eq!(locale_count(), EMBEDDED_DICTIONARIES.len());
        assert_eq!(locale_count(), LANGUAGE_NAMES.len());
        for (index, (code, _json)) in EMBEDDED_DICTIONARIES.iter().enumerate() {
            assert_eq!(available_locales()[index], *code);
            assert_eq!(available_locales()[index], LANGUAGE_NAMES[index].0);
        }
    }

    #[test]
    fn locale_display_name_for_each_available_locale() {
        // Autonyms for every shipped locale, matching LANGUAGE_NAMES.
        let expected: &[(&str, &str)] = &[
            ("en", "English"),
            ("zh-CN", "简体中文"),
            ("cs", "Čeština"),
            ("fr", "Français"),
            ("tr", "Türkçe"),
            ("vi", "Tiếng Việt"),
        ];
        assert_eq!(expected.len(), locale_count());
        for &(code, name) in expected.iter() {
            assert!(available_locales().contains(&code), "not available: {code}");
            assert_eq!(locale_display_name(code), name, "display name for {code}");
        }
        // Normalized variants resolve too (try_normalize_locale semantics).
        assert_eq!(locale_display_name("EN"), "English");
        assert_eq!(locale_display_name("zh"), "简体中文");
        assert_eq!(locale_display_name("ZH_cn"), "简体中文");
        assert_eq!(locale_display_name("FR_fr"), "Français");
        assert_eq!(locale_display_name("fr-FR"), "Français");
    }

    #[test]
    fn locale_display_name_unknown_for_unavailable_codes() {
        // Plausible but not shipped (absent from LOCALES / the embeds).
        for code in [
            "", "  ", "de", "de-DE", "es", "ja", "pt", "xx", "xx-YY", "C", "POSIX",
        ] {
            assert_eq!(locale_display_name(code), "Unknown", "{code:?}");
            assert!(!is_available_locale(code), "{code:?}");
        }
    }

    #[test]
    fn is_available_locale_case_and_normalized_variants() {
        for &code in available_locales() {
            assert!(is_available_locale(code), "{code}");
        }
        // ASCII case-insensitive exact codes.
        for code in ["EN", "Zh-Cn", "CS", "FR", "TR", "VI"] {
            assert!(is_available_locale(code), "{code:?}");
        }
        // normalize_locale semantics: trim, `_` -> `-`, base-language
        // match, and any `zh` base -> `zh-CN`.
        for code in [
            "en-US",
            "EN_us",
            "fr-FR",
            "FR_fr",
            "cs-CZ",
            "tr-TR",
            "vi-VN",
            "zh",
            "zh-TW",
            "zh-Hant-TW",
            "  fr  ",
        ] {
            assert!(is_available_locale(code), "{code:?}");
        }
        // Plausible but unavailable codes are not available.
        for code in ["de", "de-DE", "es", "es-ES", "ja", "ja-JP", "pt", "pt-BR"] {
            assert!(!is_available_locale(code), "{code:?}");
        }
        // Availability and a non-"Unknown" display name agree.
        for code in ["en", "FR_fr", "zh", "de", ""] {
            assert_eq!(
                is_available_locale(code),
                locale_display_name(code) != "Unknown",
                "{code:?}"
            );
        }
    }
}
