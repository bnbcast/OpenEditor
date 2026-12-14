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
//! Dictionaries are loaded from disk at startup by [`I18n::new`], trying
//! candidate directories in this order (first readable file wins):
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
//! If no English dictionary is found on disk, the copy embedded at compile
//! time via `include_str!` ([`EMBEDDED_EN_JSON`]) is used. Only English is
//! embedded; other locales fall back to the English dictionary (and then to
//! the key itself) when their file cannot be found or parsed.
//!
//! # Fonts (known limitation, not solved here)
//!
//! This module only supplies translated strings. The native renderer's
//! default font stack is typically Latin-only, so CJK text (notably
//! `zh-CN`, and to a lesser extent `vi`/`cs`/`tr` diacritics) may render as
//! missing-glyph ("tofu") boxes until a CJK-capable font with proper
//! fallback is registered with the renderer. Wiring font fallback is left
//! to the rendering layer; do not expect this module to fix glyph coverage.

use std::collections::HashMap;
use std::path::PathBuf;

/// Locale codes shipped in `packages/i18n/src`, in language-select order.
pub const LOCALES: &[&str] = &["en", "zh-CN", "cs", "fr", "tr", "vi"];

/// `(locale code, autonym)` pairs for building a language-select list.
pub const LANGUAGE_NAMES: &[(&str, &str)] = &[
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

/// A flat source-keyed dictionary: English source string -> translation.
pub type Dictionary = HashMap<String, String>;

/// The language-select list: `(locale code, autonym)` for every locale.
pub fn languages() -> &'static [(&'static str, &'static str)] {
    LANGUAGE_NAMES
}

/// Normalize a user/system locale string to one of [`LOCALES`].
///
/// Matching is case-insensitive and treats `_` as `-` (`zh_CN` -> `zh-CN`).
/// A bare or prefixed `zh` maps to `"zh-CN"` (mirroring the TypeScript
/// `resolveLocale` in `packages/i18n/src/index.ts`); any other base language
/// present in [`LOCALES`] (`fr-FR` -> `fr`) is used as-is. Unknown or empty
/// input falls back to `"en"`.
pub fn normalize_locale(input: &str) -> &'static str {
    let normalized = input.trim().replace('_', "-");
    if normalized.is_empty() {
        return "en";
    }
    for locale in LOCALES {
        if normalized.eq_ignore_ascii_case(locale) {
            return *locale;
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
    for locale in LOCALES {
        if base.eq_ignore_ascii_case(locale) {
            return *locale;
        }
    }
    "en"
}

/// Parse a flat locale JSON document (`{"File": "文件", ...}`).
///
/// Returns an error if the document is not a JSON object of strings.
pub fn parse_dictionary(json: &str) -> Result<Dictionary, serde_json::Error> {
    serde_json::from_str(json)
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

/// English dictionary from disk, falling back to the embedded copy.
fn load_english() -> Dictionary {
    load_dictionary_from_disk("en")
        .unwrap_or_else(|| parse_dictionary(EMBEDDED_EN_JSON).unwrap_or_default())
}

/// Substitute `{placeholder}`s in `template` from `args`.
///
/// Placeholder names are `[A-Za-z0-9_]+` (matching the web `\{(\w+)\}`
/// rule). A placeholder with no matching arg is left untouched, as are
/// empty/invalid braces and an unclosed trailing `{`.
pub fn substitute(template: &str, args: &[(&str, &str)]) -> String {
    if args.is_empty() || !template.contains('{') {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        match after_open.find('}') {
            Some(close) => {
                let name = &after_open[..close];
                let is_placeholder = !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_');
                if is_placeholder {
                    let mut replacement: Option<&str> = None;
                    for (arg_name, arg_value) in args {
                        if *arg_name == name {
                            replacement = Some(*arg_value);
                            break;
                        }
                    }
                    match replacement {
                        Some(value) => out.push_str(value),
                        None => {
                            out.push('{');
                            out.push_str(name);
                            out.push('}');
                        }
                    }
                } else {
                    out.push('{');
                    out.push_str(name);
                    out.push('}');
                }
                rest = &after_open[close + 1..];
            }
            None => {
                out.push_str(&rest[open..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Translations for the active locale, with English as fallback.
///
/// `current` holds the active locale's dictionary (empty when its file
/// could not be loaded, in which case everything falls back to `en`);
/// `en` holds the English dictionary. A key missing from both resolves to
/// the key itself, since keys are the English source strings.
#[derive(Debug, Clone)]
pub struct I18n {
    locale: String,
    current: Dictionary,
    en: Dictionary,
}

impl I18n {
    /// Load dictionaries from disk for `preferred` (normalized via
    /// [`normalize_locale`]); English falls back to the embedded copy.
    pub fn new(preferred: &str) -> Self {
        let locale = normalize_locale(preferred);
        let en = load_english();
        let current = if locale == "en" {
            en.clone()
        } else {
            load_dictionary_from_disk(locale).unwrap_or_default()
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

    /// Switch the active locale, reloading its dictionary from disk.
    /// The English fallback dictionary is kept as already loaded.
    pub fn set_locale(&mut self, preferred: &str) {
        let locale = normalize_locale(preferred);
        self.current = if locale == "en" {
            self.en.clone()
        } else {
            load_dictionary_from_disk(locale).unwrap_or_default()
        };
        self.locale = locale.to_string();
    }

    /// The language-select list: `(locale code, autonym)` pairs.
    pub fn available_languages(&self) -> &'static [(&'static str, &'static str)] {
        LANGUAGE_NAMES
    }

    /// Translate `key` (an English source string), substituting any
    /// `{placeholder}`s from `args`. Lookup order: current locale, then
    /// English, then the key itself.
    pub fn t(&self, key: &str, args: &[(&str, &str)]) -> String {
        let template = self
            .current
            .get(key)
            .or_else(|| self.en.get(key))
            .map(String::as_str)
            .unwrap_or(key);
        substitute(template, args)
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

    // Real zh-CN dictionary, embedded in the test binary the same way the
    // English one is embedded for production fallback.
    const ZH_CN_JSON: &str = include_str!("../../../packages/i18n/src/zh-CN.json");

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
    fn zh_cn_sample_key() {
        let zh = parse_dictionary(ZH_CN_JSON).expect("zh-CN.json must parse");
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
    fn language_select_list_matches_locales() {
        let i18n = I18n::from_dicts("en", dict(&[]), dict(&[]));
        let options = i18n.available_languages();
        assert_eq!(options.len(), LOCALES.len());
        for (code, _name) in options {
            assert!(LOCALES.contains(&code), "unknown locale in select list: {code}");
        }
        assert!(options.contains(&("zh-CN", "简体中文")));
        assert_eq!(languages(), LANGUAGE_NAMES);
    }

    #[test]
    fn parse_dictionary_rejects_non_string_values() {
        assert!(parse_dictionary(r#"{"File": 3}"#).is_err());
        assert!(parse_dictionary(r#"{"File": "文件"}"#).is_ok());
    }
}
