//! AI connection settings (T610): provider/model/base-URL fields, a
//! password-masked API-key field, and a wired connection test (T1674).
//!
//! The security invariant of this module: [`AiSettings`] has **no raw
//! API-key field** — only [`AiSettings::api_key_set`], whether a key is
//! configured. The raw key typed into the panel lives only in the
//! transient [`AiSettingsPanelState::api_key_buffer`] buffer while the
//! panel is being edited; submitting it ("Set API key") hands it to
//! the OS keychain via `crate::ai_keychain::store_ai_key` (T1362),
//! copies nothing into [`AiSettings`], refreshes the flag from the
//! store, and clears the buffer in the same call — on failure too,
//! so the raw key is retained nowhere beyond the attempt. Nothing
//! here persists the raw key to disk, logs it, or displays it — and
//! [`AiSettingsPanelState`]'s manual `Debug` redacts the buffer
//! (`"•••"` when non-empty), so a stray `{:?}` while typing cannot
//! leak it either ([`AiSettings`]'s derived `Debug` is already
//! safe: it has no raw-key field to print).
//!
//! Defaults mirror the web AI connection store
//! (`apps/web/src/stores/ai-connection-store.ts` and
//! `AI_PROVIDER_DEFAULTS` in `apps/web/src/services/ai-models.ts`),
//! matching `crate::ai_chat`: provider `"openai"`, model `"gpt-4o"`,
//! base URL `"https://api.openai.com/v1"`, `remember: false` (opt-in
//! on the web, off by default).
//!
//! [`AI_PROVIDER_PRESETS`] mirrors the web `AI_PROVIDER_CHOICES` in
//! that same `ai-models.ts`; [`apply_preset`] overwrites only
//! `provider`/`base_url`/`model` from a preset and never touches
//! `api_key_set` (or `remember`). [`validate_base_url`] is the pure
//! base-URL check/normalizer behind it.
//!
//! [`validate_settings`] aggregates the connection-blocking checks
//! (errors only); [`settings_warnings`] reports non-blocking ones
//! side by side, and [`is_ready_to_connect`] is true exactly when
//! there are no errors. `remember` is a no-op for both: it is only
//! recorded, never validated. The panel (see [`show_ai_settings`])
//! displays both lists live under the connection fields — errors in
//! light red, warnings in amber — whenever they are non-empty, and
//! [`validation_summary`] joins them into one plain-text string
//! (errors first, then warnings, one per line; `""` when neither
//! list has anything). The warnings include the transport-shape
//! ones the std-only `crate::ai_http` transport would refuse anyway
//! — any `https://` base URL (no TLS backend yet) and plain
//! `http://` to a non-loopback host (cleartext guard) — see
//! [`settings_warnings`].
//!
//! `remember` is only recorded here. This module writes nothing to
//! disk: the only persistence of the key itself is the OS keychain
//! (`crate::ai_keychain`, T1300), reached at submit time in
//! [`AiSettingsPanelState::set_api_key_from_input`] and at forget time
//! in [`AiSettingsPanelState::clear_api_key`] — both fail-closed (a
//! store/delete error surfaces in
//! [`AiSettingsPanelState::keychain_error`] and leaves
//! `api_key_set` unchanged; it never falls back to plaintext). The
//! raw key must never be written to settings JSON.
//!
//! The panel's connection test is wired (T1674) to
//! `crate::ai_http::HttpAiBackend`: clicking it spawns a detached
//! thread named `openreel-ai-test` that loads the key from the OS
//! keychain (`crate::ai_keychain::load_ai_key`) and sends one `ping`
//! probe through the blocking `AiBackend::stream_reply`, so the egui
//! thread never waits on the network. The result arrives over a
//! channel polled each frame in
//! [`AiSettingsPanelState::poll_connection_test`] and lands in
//! [`AiSettingsPanelState::test_result`] (`Connected: …` on success,
//! `Failed: …` on error). HTTPS limitation, inherited from
//! `HttpAiBackend`: its std-only transport is `http://`-only, so an
//! `https://` base URL fails honestly with a transport error
//! (`https requires TLS backend …`) shown as the `Failed:` result;
//! local `http://` endpoints such as Ollama
//! (`http://localhost:11434/v1`) work. The retained pure helper
//! [`AiSettings::test_connection`] still performs no I/O and never
//! claims a provider was reached — the panel button does not use it.
//!
//! Pure follow-up seam (MIGRATION 3.11.4 B-item):
//! [`build_test_connection_request`] builds the one-token `ping`
//! request (url/headers/body) from [`AiSettings`] plus an explicitly
//! fetched key via the existing `crate::ai_http` builders (their
//! hard-coded token field is rewritten to
//! [`TEST_CONNECTION_MAX_TOKENS`] for the probe only), and
//! [`interpret_test_response`] interprets a raw
//! `(status, body, provider)` reply reusing
//! `crate::ai_http::parse_openai_response` /
//! `parse_anthropic_response` and mirroring `ai_http`'s non-2xx
//! `HTTP {status}: {detail}` formatting (detail truncated to
//! `ERROR_MESSAGE_MAX_CHARS`). `ai_http` has no 401 → "Invalid API
//! key" mapping, so none is invented here. Requesting a test sets
//! [`AiSettingsPanelState::test_connection_requested`] (cleared when
//! the result is applied, or when an app drains it); an app owning a
//! raw HTTP transport may drain that flag after render, build/send/
//! interpret with the helpers above on a worker, and apply the
//! outcome with [`apply_test_result`] — the wired worker above
//! remains the default send path and needs no draining.
//!
//! Wire-up (integrator owns [`AiSettingsPanelState`] next to the
//! settings it edits):
//!
//! ```ignore
//! // in `NativeEditorApp`: hold `ai_settings: ai_settings::AiSettings`
//! // and `ai_panel: ai_settings::AiSettingsPanelState`
//! ai_settings::show_ai_settings_panel(ctx, &mut self.ai_settings, &mut self.ai_panel);
//! // or, inside an existing panel/container:
//! ai_settings::show_ai_settings(ui, &mut self.ai_settings, &mut self.ai_panel);
//! // optional raw-transport follow-up: drain the click flag after
//! // render, then build/send/interpret on a worker (never egui):
//! // if self.ai_panel.test_connection_requested {
//! //     self.ai_panel.test_connection_requested = false;
//! // }
//! // at startup, sync the flag from the keychain (T1300/T1362):
//! crate::ai_keychain::refresh_api_key_set(
//!     &mut self.ai_settings,
//!     &crate::ai_keychain::OsAiKeychain::default(),
//! );
//! // at send time, fetch the key fresh for the backend:
//! let backend = crate::ai_http::HttpAiBackend::from_settings(
//!     &self.ai_settings,
//!     crate::ai_keychain::ai_key_for_backend(&crate::ai_keychain::OsAiKeychain::default()),
//! );
//! ```

use std::fmt;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{Context, RichText, Ui};

use crate::ai_chat::{AiBackend, AiChunk, ChatMsg};
use crate::ai_http::{
    build_anthropic_request, build_openai_request, parse_anthropic_response,
    parse_openai_response, AiProviderKind, HttpAiBackend, ERROR_MESSAGE_MAX_CHARS,
    HTTPS_REQUIRES_TLS_MESSAGE, MAX_TOKENS, NON_LOOPBACK_HTTP_MESSAGE,
};
use crate::ai_keychain::{KeychainStore, OsAiKeychain};

/// Default provider id, mirroring the web AI connection store
/// (`provider: "openai"`).
pub const DEFAULT_PROVIDER: &str = "openai";

/// Default model id for [`DEFAULT_PROVIDER`], mirroring
/// `OPENAI_DEFAULT_MODEL` in the web `ai-models` service.
pub const DEFAULT_MODEL: &str = "gpt-4o";

/// Default base URL for [`DEFAULT_PROVIDER`], mirroring
/// `AI_PROVIDER_DEFAULTS.openai` on the web.
pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

/// Fixed masked display shown when a key is set: eight bullets,
/// independent of any key, so the display can never leak key material
/// (or its length).
pub const MASKED_API_KEY_DISPLAY: &str = "••••••••";

/// Display shown when no API key is set.
pub const API_KEY_NOT_SET_DISPLAY: &str = "Not set";

/// Panel status line when [`AiSettings::api_key_set`] is true: a key
/// is saved in the OS keychain (T1300/T1362). Fixed text, never
/// derived from key material.
pub const API_KEY_SAVED_IN_KEYCHAIN_STATUS: &str = "API key saved in keychain";

/// Panel status line when [`AiSettings::api_key_set`] is false: no
/// key is saved in the OS keychain. Fixed text.
pub const NO_API_KEY_SAVED_STATUS: &str = "No API key saved";

/// Offline-helper message when no API key is set (see
/// [`AiSettings::test_connection`]): the pure helper sends nothing;
/// keyless providers (such as a local Ollama server) can still be
/// probed with the panel's wired Test connection button.
pub const NO_API_KEY_MESSAGE: &str = "No API key is set. This offline \
     helper sent nothing; keyless providers can still be probed with \
     the panel's Test connection button.";

/// Offline-helper message when a key *is* set (name retained for
/// compatibility): the pure helper performs no I/O, so it must never
/// claim the provider answered — only the panel's async test can.
pub const NOT_WIRED_MESSAGE: &str = "This offline helper sent nothing. \
     Use the panel's Test connection button to probe the provider.";

/// Maximum length (in chars) of a stored connection-test result:
/// successful `Connected: …` results are truncated to this length.
pub const TEST_RESULT_MAX_CHARS: usize = 120;

/// Connection-test result when the worker thread vanished without
/// sending (its sender was dropped): surfaced as `Failed: …` by
/// [`AiSettingsPanelState::poll_connection_test`].
pub const TEST_WORKER_DISCONNECTED_MESSAGE: &str =
    "Connection test worker exited without reporting a result";

/// User message sent by [`build_test_connection_request`]: a single
/// `ping`, so the probe asks the provider for the cheapest reply.
pub const TEST_CONNECTION_PING_MESSAGE: &str = "ping";

/// Output-token cap sent by [`build_test_connection_request`]. The
/// shared `crate::ai_http` builders hard-code their `MAX_TOKENS`
/// field; the test-request helper rewrites that one field to this
/// value for the probe body only (see `with_test_token_cap`).
pub const TEST_CONNECTION_MAX_TOKENS: u32 = 1;

/// [`interpret_test_response`] success fallback when the provider
/// answered 2xx with neither a `model` echo nor reply text.
pub const TEST_CONNECTION_CONNECTED_MESSAGE: &str = "Connected";

// ---------------------------------------------------------------------------
// Settings (no raw key, by design)
// ---------------------------------------------------------------------------

/// AI connection settings. Deliberately has no `api_key: String`
/// field: only [`Self::api_key_set`] records whether a key exists, so
/// there is nothing secret to persist, debug-print, or leak from this
/// struct. Serializing it (when the integrator wires persistence) can
/// only ever write the flag, never a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiSettings {
    /// Provider id, e.g. `"openai"`, `"anthropic"`, or `"compatible"`.
    pub provider: String,
    /// Model id, e.g. `"gpt-4o"`.
    pub model: String,
    /// Provider endpoint base URL, e.g. `"https://api.openai.com/v1"`.
    pub base_url: String,
    /// Whether an API key is configured for `provider`/`base_url`.
    /// The key itself is never stored here (see the module docs).
    pub api_key_set: bool,
    /// Opt-in "remember on this device" preference (web parity; off
    /// by default). Recorded only — this module persists nothing, and
    /// a key must only ever be remembered via the OS keychain, never
    /// in settings data.
    pub remember: bool,
}

impl Default for AiSettings {
    /// `openai` / `gpt-4o` / `https://api.openai.com/v1`, no key set,
    /// not remembered.
    fn default() -> Self {
        Self {
            provider: DEFAULT_PROVIDER.to_string(),
            model: DEFAULT_MODEL.to_string(),
            base_url: DEFAULT_BASE_URL.to_string(),
            api_key_set: false,
            remember: false,
        }
    }
}

impl AiSettings {
    /// The default connection (see [`AiSettings::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Masked API-key status for display: [`MASKED_API_KEY_DISPLAY`]
    /// when a key is set, [`API_KEY_NOT_SET_DISPLAY`] otherwise. See
    /// [`masked_api_key_display`].
    pub fn api_key_display(&self) -> &'static str {
        masked_api_key_display(self.api_key_set)
    }

    /// Alias for [`Self::api_key_display`].
    pub fn masked_display(&self) -> &'static str {
        self.api_key_display()
    }

    /// Pure offline preflight message, retained for compatibility:
    /// without a key it returns [`NO_API_KEY_MESSAGE`]; with a key it
    /// returns [`NOT_WIRED_MESSAGE`]. It performs no network or
    /// keychain I/O and never reports a live connection — the panel's
    /// wired test is
    /// [`AiSettingsPanelState::start_connection_test`]/[`AiSettingsPanelState::poll_connection_test`].
    pub fn test_connection(&self) -> String {
        if self.api_key_set {
            NOT_WIRED_MESSAGE.to_string()
        } else {
            NO_API_KEY_MESSAGE.to_string()
        }
    }

    /// Normalize `base_url` in place via [`validate_base_url`]:
    /// trim, require http/https + host, strip trailing `/`. On
    /// error the settings are left untouched. Never touches
    /// `api_key_set`/`remember`. (There was no pre-existing sanitize
    /// path in this module; this is it, for submit/blur-time use —
    /// the panel's live text fields are not rewritten per frame.)
    pub fn sanitize_base_url(&mut self) -> Result<String, String> {
        let normalized = validate_base_url(&self.base_url)?;
        self.base_url = normalized.clone();
        Ok(normalized)
    }

    /// Method form of the free `apply_preset` function.
    pub fn apply_preset(&mut self, preset: &AiProviderPreset) -> bool {
        apply_preset(self, preset)
    }

    /// Method form of the free [`validate_settings`] function:
    /// connection-blocking errors only.
    pub fn validate_settings(&self) -> Vec<String> {
        validate_settings(self)
    }

    /// Method form of the free [`settings_warnings`] function.
    pub fn settings_warnings(&self) -> Vec<String> {
        settings_warnings(self)
    }

    /// Method form of the free [`is_ready_to_connect`] function.
    pub fn is_ready_to_connect(&self) -> bool {
        is_ready_to_connect(self)
    }

    /// Method form of the free [`validation_summary`] function.
    pub fn validation_summary(&self) -> String {
        validation_summary(self)
    }
}

/// Masked API-key display helper: [`MASKED_API_KEY_DISPLAY`] when
/// `api_key_set` is true, [`API_KEY_NOT_SET_DISPLAY`] otherwise. Takes
/// only the boolean flag, never key material, so its output is fixed
/// strings that cannot leak a key or its length.
pub fn masked_api_key_display(api_key_set: bool) -> &'static str {
    if api_key_set {
        MASKED_API_KEY_DISPLAY
    } else {
        API_KEY_NOT_SET_DISPLAY
    }
}

/// Panel status line for the keychain flag: [`API_KEY_SAVED_IN_KEYCHAIN_STATUS`]
/// when `api_key_set` is true, [`NO_API_KEY_SAVED_STATUS`] otherwise.
/// Takes only the boolean flag, never key material, so its output is
/// fixed strings that cannot leak a key.
pub fn api_key_keychain_status(api_key_set: bool) -> &'static str {
    if api_key_set {
        API_KEY_SAVED_IN_KEYCHAIN_STATUS
    } else {
        NO_API_KEY_SAVED_STATUS
    }
}

/// Free-function form of [`AiSettings::test_connection`].
pub fn test_connection(settings: &AiSettings) -> String {
    settings.test_connection()
}

// ---------------------------------------------------------------------------
// Provider presets & base-URL validation
// ---------------------------------------------------------------------------

/// `validate_base_url` error (empty after trimming) — static text,
/// never derived from the input.
pub const BASE_URL_EMPTY_ERROR: &str = "Base URL is empty";
/// `validate_base_url` error (whitespace/control character present).
pub const BASE_URL_INVALID_CHARS_ERROR: &str =
    "Base URL must not contain whitespace or control characters";
/// `validate_base_url` error (scheme missing or not http/https).
pub const BASE_URL_INVALID_SCHEME_ERROR: &str = "Base URL must start with http:// or https://";
/// `validate_base_url` error (no host in the URL).
pub const BASE_URL_MISSING_HOST_ERROR: &str = "Base URL must include a host";

/// One ready-made provider configuration, mirroring a web
/// `AIProviderChoice` (`AI_PROVIDER_CHOICES` in
/// `apps/web/src/services/ai-models.ts:81-147`).
///
/// `id` is the web *choice* id (`"ollama"`, `"anthropic"`,
/// `"openai"`, `"google"`, `"openrouter"`, `"custom"`), which is not
/// always [`AiSettings::provider`]: the web maps every choice onto
/// an `AIProviderKind` (`"openai" | "anthropic" | "compatible"`,
/// `ai-models.ts:8`), and [`apply_preset`] performs that mapping.
/// `default_model` may be `""` where the web choice has no model yet
/// (the user types/picks one). `requires_api_key` mirrors the web
/// `keyRequired`; it is advisory UI metadata only — applying a
/// preset never sets or clears [`AiSettings::api_key_set`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiProviderPreset {
    /// Web choice id, e.g. `"openai"` or `"ollama"`.
    pub id: &'static str,
    /// Display name, e.g. `"OpenAI"` / `"Local model (Ollama)"`.
    pub display_name: &'static str,
    /// Default endpoint base URL (no trailing `/`).
    pub default_base_url: &'static str,
    /// Default model id; `""` when the web choice ships none.
    pub default_model: &'static str,
    /// Whether this provider needs an API key before it can answer.
    pub requires_api_key: bool,
}

/// Provider presets, in the web `AI_PROVIDER_CHOICES` order
/// (`apps/web/src/services/ai-models.ts:81-147`). Every entry is
/// sourced from that list (base URLs via `AI_PROVIDER_DEFAULTS`
/// at `ai-models.ts:32-36` / `OLLAMA_BASE_URL` at `:38`); nothing
/// is invented beyond them.
///
/// This is a `static`, not a `const`: every use of a `const` slice is
/// inlined and may be materialized as a distinct promoted static, so
/// pointers returned by [`preset_by_id`] need not be
/// `std::ptr::eq` to pointers taken from a separately iterated
/// `const` copy (holds on some toolchains but not, e.g., in Linux
/// CI). A `static` has one canonical address, so all lookups
/// return pointers into the same table.
pub static AI_PROVIDER_PRESETS: &'static [AiProviderPreset] = &[
    // ai-models.ts:82-91 — `provider: "compatible"`, no key, no model yet.
    AiProviderPreset {
        id: "ollama",
        display_name: "Local model (Ollama)",
        default_base_url: "http://localhost:11434/v1",
        default_model: "",
        requires_api_key: false,
    },
    // ai-models.ts:92-102 — defaults at :34 (`claude-sonnet-5-5` at :29).
    AiProviderPreset {
        id: "anthropic",
        display_name: "Anthropic",
        default_base_url: "https://api.anthropic.com/v1",
        default_model: "claude-sonnet-5-5",
        requires_api_key: true,
    },
    // ai-models.ts:103-113 — defaults at :33; matches DEFAULT_* above.
    AiProviderPreset {
        id: "openai",
        display_name: "OpenAI",
        default_base_url: "https://api.openai.com/v1",
        default_model: "gpt-4o",
        requires_api_key: true,
    },
    // ai-models.ts:114-124 — `provider: "compatible"`, no model yet.
    AiProviderPreset {
        id: "google",
        display_name: "Google",
        default_base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        default_model: "",
        requires_api_key: true,
    },
    // ai-models.ts:125-135 — `provider: "compatible"`, no model yet.
    AiProviderPreset {
        id: "openrouter",
        display_name: "OpenRouter",
        default_base_url: "https://openrouter.ai/api/v1",
        default_model: "",
        requires_api_key: true,
    },
    // ai-models.ts:136-146 — the `compatible` defaults at :35.
    AiProviderPreset {
        id: "custom",
        display_name: "Custom endpoint",
        default_base_url: "http://localhost:1234/v1",
        default_model: "local-model",
        requires_api_key: false,
    },
];

/// Look a preset up by id, trimming surrounding whitespace and
/// ASCII-lowercasing first (`" OpenAI "` finds `"openai"`); empty
/// or unknown ids yield `None`.
///
/// One alias beyond the web choice ids: `"compatible"` finds the
/// `"custom"` preset — the web `custom` choice *is* the
/// `compatible` provider kind with `AI_PROVIDER_DEFAULTS.compatible`
/// (`ai-models.ts:35,136-146`), and `"compatible"` is the word
/// [`AiSettings::provider`] itself carries for such endpoints.
pub fn preset_by_id(id: &str) -> Option<&'static AiProviderPreset> {
    let needle = id.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return None;
    }
    let canonical = if needle == "compatible" {
        "custom"
    } else {
        needle.as_str()
    };
    AI_PROVIDER_PRESETS
        .iter()
        .find(|preset| preset.id == canonical)
}

/// Map a preset choice id to the `AIProviderKind` vocabulary of
/// [`AiSettings::provider`] (`"openai" | "anthropic" | "compatible"`,
/// `ai-models.ts:8`): the `ollama`/`google`/`openrouter`/`custom`
/// choices are all `provider: "compatible"` on the web
/// (`ai-models.ts:86,118,129,140`), and the web store/chat reject
/// any other provider string. Unknown (hand-made) ids pass through
/// verbatim, so e.g. `"compatible"` itself stays `"compatible"`.
fn provider_kind_for_preset_id(id: &str) -> &str {
    match id {
        "ollama" | "google" | "openrouter" | "custom" => "compatible",
        other => other,
    }
}

/// Validate and normalize a base URL. Pure: no I/O, and error
/// strings are the fixed `BASE_URL_*_ERROR` constants, never
/// derived from the input (so an error can never echo a URL or key
/// back into logs/UI).
///
/// Rules: trim surrounding whitespace; reject interior
/// whitespace/control characters; require an `http://` or
/// `https://` scheme (case-insensitive, normalized to lowercase)
/// and a non-empty host (IPv6 literals and `user@host` tolerated);
/// strip all trailing `/` from the result.
pub fn validate_base_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(BASE_URL_EMPTY_ERROR.to_string());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(BASE_URL_INVALID_CHARS_ERROR.to_string());
    }
    let (scheme_raw, rest) = match trimmed.split_once("://") {
        Some(parts) => parts,
        None => return Err(BASE_URL_INVALID_SCHEME_ERROR.to_string()),
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(BASE_URL_INVALID_SCHEME_ERROR.to_string());
    }
    if rest.is_empty() {
        return Err(BASE_URL_MISSING_HOST_ERROR.to_string());
    }
    let host_port = rest
        .split(|c: char| c == '/' || c == '?' || c == '#')
        .next()
        .unwrap_or("");
    let host_port = host_port.rsplit('@').next().unwrap_or(host_port);
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        // IPv6 literal: require a non-empty `[...]` part.
        match bracketed.find(']') {
            Some(end) if end > 0 => &host_port[..end + 2],
            _ => return Err(BASE_URL_MISSING_HOST_ERROR.to_string()),
        }
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return Err(BASE_URL_MISSING_HOST_ERROR.to_string());
    }
    let mut normalized = format!("{scheme}://{rest}");
    while normalized.len() > scheme.len() + 3 && normalized.ends_with('/') {
        normalized.pop();
    }
    Ok(normalized)
}

/// Apply `preset` to `settings`: overwrite `provider` (mapped via
/// `provider_kind_for_preset_id`), `base_url` (run through
/// [`validate_base_url`]) and `model` (verbatim — including `""`
/// for presets whose web choice ships no model yet, meaning "type
/// or pick one").
///
/// **Never touches `api_key_set` or `remember`**, whatever
/// `preset.requires_api_key` says: that flag records whether a key
/// exists, and switching presets neither invents nor forgets a key
/// (forgetting is [`AiSettingsPanelState::clear_api_key`]'s job).
///
/// If the preset's URL fails validation the settings are left
/// completely untouched. Returns whether `settings` changed.
pub fn apply_preset(settings: &mut AiSettings, preset: &AiProviderPreset) -> bool {
    let base_url = match validate_base_url(preset.default_base_url) {
        Ok(url) => url,
        Err(_) => return false,
    };
    let before = settings.clone();
    settings.provider = provider_kind_for_preset_id(preset.id).to_string();
    settings.base_url = base_url;
    settings.model = preset.default_model.to_string();
    *settings != before
}

/// [`apply_preset`] by id (see [`preset_by_id`]): unknown ids leave
/// `settings` untouched and return `false`.
pub fn apply_preset_by_id(settings: &mut AiSettings, id: &str) -> bool {
    match preset_by_id(id) {
        Some(preset) => apply_preset(settings, preset),
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Aggregate validation (errors vs warnings)
// ---------------------------------------------------------------------------

/// `validate_settings` error (provider blank after trimming) — stable
/// text; the message for a blank provider is exactly this string.
pub const PROVIDER_REQUIRED_ERROR: &str = "Provider is required";

/// `settings_warnings` warning (model blank after trimming) — stable
/// text. A blank model is a warning, never an error (see
/// [`settings_warnings`]).
pub const MODEL_REQUIRED_WARNING: &str = "Model is not set";

/// `settings_warnings` warning (no API key set while the resolved
/// preset requires one) — stable text.
pub const API_KEY_REQUIRED_WARNING: &str =
    "API key is not set, but this provider requires one";

/// `settings_warnings` warning (valid `https://` base URL) — stable
/// text, exactly the transport's honest-failure message
/// (`crate::ai_http::HTTPS_REQUIRES_TLS_MESSAGE`): the std-only
/// transport has no TLS backend, so it refuses every `https://`
/// base URL before building/sending anything, loopback or not
/// (see `crate::ai_http::HttpAiBackend::stream_reply`). This is a
/// *capability* failure, not a cleartext/security one — `https`
/// itself is not the problem.
pub const HTTPS_REQUIRES_TLS_WARNING: &str = HTTPS_REQUIRES_TLS_MESSAGE;

/// `settings_warnings` warning (valid plain-`http://` base URL to a
/// non-loopback host) — stable text, exactly the transport's
/// pre-dial refusal message
/// (`crate::ai_http::NON_LOOPBACK_HTTP_MESSAGE`): plain `http://`
/// is dialed only to canonical loopback hosts, because the API key
/// would otherwise travel in cleartext. The loopback guard applies
/// to `http://` only; `https://` keeps the TLS warning above.
pub const NON_LOOPBACK_HTTP_WARNING: &str = NON_LOOPBACK_HTTP_MESSAGE;

/// Resolve the preset that describes `settings` for warning purposes.
///
/// Normally this is [`preset_by_id`] on the raw `provider` string
/// (trimmed/case-folded, with `"compatible"` aliasing `"custom"`).
/// One ambiguity needs the base URL: every `compatible`-kind choice
/// (`ollama`/`google`/`openrouter`/`custom`) collapses to
/// `provider: "compatible"` after [`apply_preset`], so for a literal
/// `"compatible"` provider the preset is recovered by matching the
/// normalized `base_url` against the presets' default URLs. If no
/// preset URL matches (unknown endpoint, or an invalid URL), it
/// falls back to the `custom` preset [`preset_by_id`] yields for
/// `"compatible"`. A directly-typed choice id (`"ollama"`,
/// `"google"`, …) always resolves to that choice, URL or not.
fn preset_for_settings(settings: &AiSettings) -> Option<&'static AiProviderPreset> {
    if settings.provider.trim().eq_ignore_ascii_case("compatible") {
        if let Ok(url) = validate_base_url(&settings.base_url) {
            for preset in AI_PROVIDER_PRESETS {
                if validate_base_url(preset.default_base_url).ok().as_deref()
                    == Some(url.as_str())
                {
                    return Some(preset);
                }
            }
        }
    }
    preset_by_id(&settings.provider)
}

/// Aggregate validation: the connection-blocking **errors** for
/// `settings`, as stable message strings, in a fixed order —
/// provider first, then base URL. An empty result means the
/// settings are structurally connectable; non-blocking issues are
/// reported separately by [`settings_warnings`] and never appear
/// here.
///
/// Exactly two checks are errors:
///
/// - blank `provider` (after trimming) → [`PROVIDER_REQUIRED_ERROR`];
/// - invalid `base_url` → the [`validate_base_url`] error verbatim
///   (one of the fixed `BASE_URL_*_ERROR` strings, never derived
///   from the input, so an error can never echo a URL or key).
///
/// Everything else is deliberately *not* an error: a blank `model`
/// and a missing-but-required API key are warnings (see
/// [`settings_warnings`]); an unknown (hand-made) provider string is
/// allowed — only blankness is rejected; and `remember`/`api_key_set`
/// never affect the result. Pure: no I/O, no mutation.
pub fn validate_settings(settings: &AiSettings) -> Vec<String> {
    let mut errors = Vec::new();
    if settings.provider.trim().is_empty() {
        errors.push(PROVIDER_REQUIRED_ERROR.to_string());
    }
    if let Err(message) = validate_base_url(&settings.base_url) {
        errors.push(message);
    }
    errors
}

/// Whether `host` names a loopback host, mirroring the transport's
/// canonical-form check in `crate::ai_http` (its private
/// `is_loopback_host`): `localhost` (ASCII-case-insensitive,
/// optional trailing dot, `*.localhost` subdomains included) or an
/// IP literal for which [`std::net::IpAddr::is_loopback`] holds
/// (`127.0.0.0/8`, `::1`, compressed or expanded). Purely textual —
/// no DNS — so a hostname that merely resolves to loopback, and
/// non-canonical IP spellings (`127.1`, decimal/hex forms), fail
/// closed exactly as the dial path treats them.
fn is_loopback_host(host: &str) -> bool {
    let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    lower
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

/// Transport-capability warning for a *valid* base URL, mirroring
/// the pre-dial gates in `crate::ai_http`'s transport:
///
/// - any `https://` URL (loopback or not) → [`HTTPS_REQUIRES_TLS_WARNING`]:
///   `stream_reply` refuses `https://` up front with that message,
///   before building/sending anything, because std has no TLS. The
///   loopback guard does **not** apply to `https://`, and `https` on
///   loopback is equally unservable — so "https only on non-loopback"
///   would be a dishonest half-warning.
/// - plain `http://` to a non-loopback host (see [`is_loopback_host`])
///   → [`NON_LOOPBACK_HTTP_WARNING`]: `parse_http_url` refuses it
///   before dialing, because the API key would travel in cleartext.
///   This refusal is unconditional on whether a key is set (the
///   parser runs before any dial either way), so the warning is too.
/// - plain `http://` to a loopback host → `None` (the one shape the
///   transport can actually serve), and an invalid base URL → `None`
///   (that is an error's job — see [`validate_settings`]; a warning
///   must never echo the offending input back).
///
/// Pure: fixed `&'static str` messages only, never derived from the
/// input beyond the scheme/host classification above.
fn transport_warning_for_base_url(base_url: &str) -> Option<&'static str> {
    let normalized = validate_base_url(base_url).ok()?;
    let (scheme, rest) = normalized.split_once("://")?;
    let authority = rest
        .split(|c: char| c == '/' || c == '?' || c == '#')
        .next()?;
    // `validate_base_url` tolerates `user@host`; the host that
    // matters for classification is the part after the last `@`.
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        bracketed.split(']').next()?
    } else {
        host_port.split(':').next()?
    };
    if host.is_empty() {
        return None;
    }
    match scheme {
        // `validate_base_url` lowercases the scheme, so this is
        // exact-case-insensitive in effect.
        "https" => Some(HTTPS_REQUIRES_TLS_WARNING),
        "http" if !is_loopback_host(host) => Some(NON_LOOPBACK_HTTP_WARNING),
        _ => None,
    }
}

/// Non-blocking warnings for `settings`, as stable message strings,
/// in a fixed order — model first, then API key, then transport.
/// Warnings are computed independently of [`validate_settings`]:
/// errors never suppress them (a bad base URL still yields its
/// model/API-key warnings), and warnings never block readiness (see
/// [`is_ready_to_connect`]).
///
/// Three checks:
///
/// - blank `model` (after trimming) → [`MODEL_REQUIRED_WARNING`],
///   for *every* provider. In particular the presets whose web
///   choice ships no model yet (`default_model == ""`: `ollama`,
///   `google`, `openrouter`) are not exempt: applying one leaves
///   `model` blank for the user to type/pick, and that is exactly
///   the state this warning names. It is a warning, not an error,
///   because the settings are still structurally connectable.
/// - `api_key_set == false` while the resolved preset (see
///   `preset_for_settings`) has `requires_api_key == true` →
///   [`API_KEY_REQUIRED_WARNING`]. Keyless presets (`ollama`,
///   `custom`) and unknown providers never warn here — for an
///   unknown provider nothing in the preset table says whether a
///   key is needed.
/// - a valid base URL the std-only transport cannot serve (see
///   `transport_warning_for_base_url`) → [`HTTPS_REQUIRES_TLS_WARNING`]
///   for any `https://` URL, or [`NON_LOOPBACK_HTTP_WARNING`] for
///   plain `http://` to a non-loopback host. Both are transport
///   failures-in-waiting (the panel's Test/Send would fail with
///   exactly those messages), whatever `api_key_set` says; an invalid
///   base URL yields no transport warning (the blocking error covers
///   it). Loopback `http://` — the shape that actually works — never
///   warns here.
///
/// `remember` is a no-op: it is only recorded (the module persists
/// nothing), so neither value of the flag ever warns or errors.
pub fn settings_warnings(settings: &AiSettings) -> Vec<String> {
    let mut warnings = Vec::new();
    if settings.model.trim().is_empty() {
        warnings.push(MODEL_REQUIRED_WARNING.to_string());
    }
    if !settings.api_key_set {
        if let Some(preset) = preset_for_settings(settings) {
            if preset.requires_api_key {
                warnings.push(API_KEY_REQUIRED_WARNING.to_string());
            }
        }
    }
    if let Some(warning) = transport_warning_for_base_url(&settings.base_url) {
        warnings.push(warning.to_string());
    }
    warnings
}

/// Whether `settings` is ready to attempt a connection: exactly
/// when [`validate_settings`] reports no errors. Warnings from
/// [`settings_warnings`] (blank model, a missing API key the
/// resolved preset requires, or a base URL the transport cannot
/// serve — `https://`, or non-loopback `http://`) never block
/// readiness on their own.
pub fn is_ready_to_connect(settings: &AiSettings) -> bool {
    validate_settings(settings).is_empty()
}

/// Plain-text summary of every validation message for `settings`:
/// the [`validate_settings`] errors first (in their stable order),
/// then the [`settings_warnings`] warnings (in their stable order),
/// joined with `\n` — one message per line. Returns `""` when there
/// are no errors and no warnings. Pure: the messages are the fixed
/// strings from those two functions, never derived from the input,
/// so a summary can never echo a URL or key back.
///
/// The panel itself renders the two lists separately (errors in
/// light red, warnings in amber), so this helper is for plain-text
/// contexts (tests, logs, accessibility text) that need the same
/// content without colours.
pub fn validation_summary(settings: &AiSettings) -> String {
    let mut lines = validate_settings(settings);
    lines.extend(settings_warnings(settings));
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Transient panel state (the only place a raw key may briefly exist)
// ---------------------------------------------------------------------------

/// Apply the outcome of a "Set API key" store attempt (T1362).
///
/// The typed `buffer` is cleared on **every** outcome (`mem::take`),
/// so raw key material is retained nowhere beyond the attempt —
/// even when `res` is `Err`. On `Ok(())` the flag is re-synced from
/// the store via `crate::ai_keychain::refresh_api_key_set(settings,
/// store)` (the T1300 source of truth, never a hand-set `true`) and
/// `None` is returned. On `Err(message)` the returned `Some(message)`
/// is the error to surface (the caller stores it in
/// [`AiSettingsPanelState::keychain_error`]) and `settings` is left
/// completely untouched — in particular `api_key_set` is **not**
/// refreshed, so a previously-set flag stays set after a failed
/// overwrite and a never-set flag stays unset.
///
/// Factored out of the panel so the outcome handling is testable
/// with a fake store without rendering egui.
pub fn apply_set_key_result(
    buffer: &mut String,
    settings: &mut AiSettings,
    res: Result<(), String>,
    store: &dyn KeychainStore,
) -> Option<String> {
    let _ = std::mem::take(buffer);
    match res {
        Ok(()) => {
            crate::ai_keychain::refresh_api_key_set(settings, store);
            None
        }
        Err(message) => Some(message),
    }
}

/// Apply the outcome of a "Forget API key" delete attempt (T1362).
///
/// On `Ok(())` the flag is re-synced from the store via
/// `crate::ai_keychain::refresh_api_key_set(settings, store)` and
/// `None` is returned. On `Err(message)` the returned
/// `Some(message)` is the error to surface and `settings` is left
/// completely untouched: `api_key_set` stays as it was (still true
/// when a key was saved), because the entry may still exist in the
/// keychain — claiming "forgotten" while it survives would be a
/// lie a later `load_ai_key` exposes (see `crate::ai_keychain`).
pub fn apply_clear_key_result(
    settings: &mut AiSettings,
    res: Result<(), String>,
    store: &dyn KeychainStore,
) -> Option<String> {
    match res {
        Ok(()) => {
            crate::ai_keychain::refresh_api_key_set(settings, store);
            None
        }
        Err(message) => Some(message),
    }
}

/// Apply one finished connection-test outcome to `state` (T1674):
/// clears the in-flight receiver ([`AiSettingsPanelState::test_rx`])
/// and stores the display string in
/// [`AiSettingsPanelState::test_result`] — `Ok(short)` becomes
/// `Connected: {short}` truncated to [`TEST_RESULT_MAX_CHARS`] chars,
/// `Err(error)` becomes `Failed: {error}` verbatim (backend/keychain
/// messages are already bounded and value-free). Pure mapping: no
/// I/O, so it is testable without rendering or a live worker; the
/// worker path reaches it only via
/// [`AiSettingsPanelState::poll_connection_test`].
pub fn apply_test_result(
    state: &mut AiSettingsPanelState,
    result: Result<String, String>,
) {
    state.test_rx = None;
    state.test_connection_requested = false;
    state.test_result = Some(match result {
        Ok(short) => truncate_chars(
            &format!("Connected: {short}"),
            TEST_RESULT_MAX_CHARS,
        ),
        Err(error) => format!("Failed: {error}"),
    });
}

/// Truncate `text` to at most `max_chars` chars (char-boundary safe).
fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

// ---------------------------------------------------------------------------
// Connection-test request/response helpers (pure; MIGRATION 3.11.4 B-item)
// ---------------------------------------------------------------------------

/// Build the raw test-connection request for `settings` plus a key the
/// caller fetched (e.g. from the OS keychain — [`AiSettings`] itself
/// holds no raw key, so `api_key` is an explicit parameter), returning
/// `(url, headers, body)` ready for a raw HTTP transport.
///
/// The request is a single [`TEST_CONNECTION_PING_MESSAGE`] user turn
/// routed by [`AiProviderKind::from_provider_str`]: Anthropic via
/// `crate::ai_http::build_anthropic_request`
/// (`POST {base}/messages`, `x-api-key` + `anthropic-version`), every
/// other provider (OpenAI and all `compatible` preset ids) via
/// `crate::ai_http::build_openai_request`
/// (`POST {base}/chat/completions`, `Authorization: Bearer …` iff a
/// usable key is present). The builders emit no `stream`/`tools`
/// fields; their hard-coded `MAX_TOKENS` cap is rewritten to
/// [`TEST_CONNECTION_MAX_TOKENS`] for this probe body only (see
/// `with_test_token_cap`) — the shared builders are unchanged.
///
/// Errors are the stable [`validate_settings`] messages (joined with
/// `"; "`) plus [`MODEL_REQUIRED_WARNING`] for a blank model; they are
/// fixed strings, never derived from the input, so an error can never
/// echo a URL or key. The returned headers carry the key (that is
/// their purpose on the wire) — never log them.
pub fn build_test_connection_request(
    settings: &AiSettings,
    api_key: Option<&str>,
) -> Result<(String, Vec<(String, String)>, String), String> {
    let errors = validate_settings(settings);
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    if settings.model.trim().is_empty() {
        return Err(MODEL_REQUIRED_WARNING.to_string());
    }
    let base_url = validate_base_url(&settings.base_url)?;
    let ping = [ChatMsg::user(TEST_CONNECTION_PING_MESSAGE)];
    let kind = AiProviderKind::from_provider_str(&settings.provider);
    let parts = match kind {
        AiProviderKind::Anthropic => {
            build_anthropic_request(&base_url, settings.model.trim(), &ping, api_key)
        }
        AiProviderKind::OpenAi | AiProviderKind::Compatible => {
            build_openai_request(&base_url, settings.model.trim(), &ping, api_key)
        }
    };
    let body = with_test_token_cap(parts.body, kind);
    Ok((parts.url, parts.headers, body))
}

/// Rewrite the builders' `MAX_TOKENS` field in `body` to
/// [`TEST_CONNECTION_MAX_TOKENS`]. The builders have no token-cap
/// parameter (and `ai_http.rs` is out of scope here), so this is a
/// targeted rewrite of the exact `"field":MAX_TOKENS` fragment they
/// emit — once, leaving every other byte untouched. A body without
/// the fragment is returned unchanged.
fn with_test_token_cap(body: String, kind: AiProviderKind) -> String {
    let field = match kind {
        AiProviderKind::Anthropic => "max_tokens",
        AiProviderKind::OpenAi | AiProviderKind::Compatible => "max_completion_tokens",
    };
    let needle = format!("\"{field}\":{MAX_TOKENS}");
    body.replacen(
        &needle,
        &format!("\"{field}\":{TEST_CONNECTION_MAX_TOKENS}"),
        1,
    )
}

/// Interpret one raw test-connection reply `(http_status, body,
/// provider)` for display, reusing the `crate::ai_http` response
/// parsers. `provider` is an [`AiSettings::provider`] string (preset
/// ids route too, via [`AiProviderKind::from_provider_str`]).
///
/// - **2xx**: `Ok` carries the response's `model` echo when present
///   and non-blank, else the parsed reply text (trimmed), else
///   [`TEST_CONNECTION_CONNECTED_MESSAGE`] — truncated to
///   `ERROR_MESSAGE_MAX_CHARS` like `ai_http`'s error text. A 2xx
///   body the parser rejects (malformed JSON, missing content shape)
///   is `Err` with the parser's (truncated) message.
/// - **non-2xx**: `Err` mirrors `ai_http`'s backend formatting
///   exactly — `HTTP {status}: {detail}`, or bare `HTTP {status}`
///   when there is no detail — where the detail is the provider's
///   `{error:{message}}` when present, else the trimmed body, always
///   truncated to `ERROR_MESSAGE_MAX_CHARS`. `ai_http` defines no
///   401 → "Invalid API key" mapping, so none is invented: a 401
///   surfaces as e.g. `HTTP 401: Incorrect API key provided …`.
pub fn interpret_test_response(
    http_status: u16,
    body: &str,
    provider: &str,
) -> Result<String, String> {
    let kind = AiProviderKind::from_provider_str(provider);
    if (200..300).contains(&http_status) {
        let text = match kind {
            AiProviderKind::Anthropic => parse_anthropic_response(body),
            AiProviderKind::OpenAi | AiProviderKind::Compatible => {
                parse_openai_response(body)
            }
        }
        .map_err(|error| truncate_chars(error.message(), ERROR_MESSAGE_MAX_CHARS))?;
        if let Some(model) = test_response_model_echo(body) {
            return Ok(truncate_chars(model.trim(), ERROR_MESSAGE_MAX_CHARS));
        }
        let trimmed = text.trim();
        Ok(if trimmed.is_empty() {
            TEST_CONNECTION_CONNECTED_MESSAGE.to_string()
        } else {
            truncate_chars(trimmed, ERROR_MESSAGE_MAX_CHARS)
        })
    } else {
        Err(http_status_error_message(http_status, body, kind))
    }
}

/// Alias of [`interpret_test_response`] (same signature/semantics).
pub fn parse_test_connection_response(
    http_status: u16,
    body: &str,
    provider: &str,
) -> Result<String, String> {
    interpret_test_response(http_status, body, provider)
}

/// The response body's top-level `model` string (trimmed), when it
/// is present and non-blank. The `ai_http` parsers discard it, so it
/// is read here directly; unparsable bodies yield `None`.
fn test_response_model_echo(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let model = value.get("model")?.as_str()?.trim();
    if model.is_empty() {
        None
    } else {
        Some(model.to_string())
    }
}

/// Format a non-2xx test reply as `ai_http`'s backend does
/// (`HTTP {status}: {detail}` / bare `HTTP {status}`, detail from
/// the provider error shape or the trimmed body, truncated to
/// `ERROR_MESSAGE_MAX_CHARS`). The parser runs first so a provider
/// `{error:{message}}` detail comes from the same code path as the
/// backend; its framing errors (invalid JSON / unsupported shape)
/// fall back to the trimmed body, mirroring `ai_http`'s private
/// `extract_body_error`.
fn http_status_error_message(status: u16, body: &str, kind: AiProviderKind) -> String {
    let mut detail: Option<String> = None;
    let parsed = match kind {
        AiProviderKind::Anthropic => parse_anthropic_response(body),
        AiProviderKind::OpenAi | AiProviderKind::Compatible => {
            parse_openai_response(body)
        }
    };
    if let Err(error) = parsed {
        let message = error.message().trim();
        let is_parser_framing = message.starts_with("invalid JSON response:")
            || message.starts_with("unsupported response:");
        if !message.is_empty() && !is_parser_framing {
            detail = Some(truncate_chars(message, ERROR_MESSAGE_MAX_CHARS));
        }
    }
    if detail.is_none() {
        let trimmed = body.trim();
        if !trimmed.is_empty() {
            detail = Some(truncate_chars(trimmed, ERROR_MESSAGE_MAX_CHARS));
        }
    }
    match detail {
        Some(detail) => format!("HTTP {status}: {detail}"),
        None => format!("HTTP {status}"),
    }
}

/// Send one `ping` probe through a freshly built
/// [`HttpAiBackend`] for `settings` and collect the reply text.
/// Runs on the `openreel-ai-test` worker thread: `stream_reply` is
/// blocking network I/O and must never run on the egui thread.
/// `Ok` carries the (trimmed) reply text, or the backend's display
/// name when the provider answered with no text; `Err` carries the
/// backend error's display string (including the honest transport
/// error for `https://` bases — see the module docs).
fn probe_connection(
    settings: &AiSettings,
    api_key: Option<String>,
) -> Result<String, String> {
    let backend = HttpAiBackend::from_settings(settings, api_key);
    let mut reply = String::new();
    let mut chunk_error: Option<String> = None;
    let result = backend.stream_reply(&[ChatMsg::user("ping")], &mut |chunk| {
        match chunk {
            AiChunk::Text(text) => reply.push_str(&text),
            AiChunk::Error(message) => chunk_error = Some(message),
            AiChunk::Done => {}
            // Probe only cares about the text/error/done connectivity
            // signal: tool-call deltas carry no reply text and are not
            // terminal, so they are ignored (an all-tool-call reply
            // still succeeds via the empty-reply backend-name fallback).
            AiChunk::ToolCall { .. } => {}
        }
    });
    if let Some(message) = chunk_error {
        return Err(message);
    }
    result.map_err(|error| error.to_string())?;
    let trimmed = reply.trim();
    Ok(if trimmed.is_empty() {
        backend.name().to_string()
    } else {
        trimmed.to_string()
    })
}

/// Spawn the connection-test worker: a detached thread named
/// `openreel-ai-test` running `work` once and sending its result
/// over the returned channel. The `JoinHandle` is dropped (the
/// channel is the completion signal; dropping the receiver makes
/// the send fail silently). Returns `None` only when the OS refuses
/// the spawn.
fn spawn_connection_test_worker<F>(
    work: F,
) -> Option<Receiver<Result<String, String>>>
where
    F: FnOnce() -> Result<String, String> + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    match std::thread::Builder::new()
        .name("openreel-ai-test".to_string())
        .spawn(move || {
            let _ = tx.send(work());
        }) {
        Ok(_handle) => Some(rx),
        Err(_spawn_error) => None,
    }
}

/// Ephemeral state for the AI settings panel.
///
/// `api_key_buffer` is the password field's typing buffer. It is the
/// *only* field in this module that ever holds raw key material, and
/// only while the user is typing: [`Self::set_api_key_from_input`]
/// takes and clears it on every outcome, [`Self::clear_api_key`]
/// clears it too, and it is never copied into [`AiSettings`]. It
/// must never be serialized or logged; the integrator should
/// drop/reset it when the panel closes. The manual `Debug` impl
/// therefore redacts it (see `api_key_buffer_for_debug` below), so
/// even a stray `{:?}` while the user is typing cannot leak it —
/// unlike a derived `Debug`, which would print it verbatim.
///
/// `keychain_error` is the last keychain store/delete failure to
/// display (rendered in light red, the T1076 validation pattern).
/// Per the `crate::ai_keychain::KeychainStore` contract these
/// messages are value-free — formatted from the underlying store
/// error, never interpolating key material.
///
/// `test_result`/`test_rx` carry the wired connection test (T1674):
/// starting a test installs `test_rx` and clears `test_result`;
/// [`Self::poll_connection_test`] drains the receiver into
/// `test_result` via [`apply_test_result`].
/// `test_connection_requested` (3.11.4 B-item) is set when a test is
/// requested and cleared when its result is applied (or when an app
/// drains it to drive a raw transport — see the module docs); it is
/// a logical field, so `Clone`/`PartialEq` include it. Because an
/// mpsc `Receiver` is neither `Clone` nor `PartialEq`, those impls
/// are manual (the `share.rs` T1130 pattern): a clone starts idle
/// (`test_rx: None`, so it can never steal the original's pending
/// result) and equality compares only the logical fields. `Debug`
/// is manual for the same family of reasons plus secrecy: it
/// redacts `api_key_buffer` and shows `test_rx` only as presence.
#[derive(Default)]
pub struct AiSettingsPanelState {
    /// Transient password-field contents; cleared on submit/forget,
    /// whatever the keychain outcome.
    pub api_key_buffer: String,
    /// Last keychain failure message to show the user, if any.
    /// Cleared on the next successful set/forget.
    pub keychain_error: Option<String>,
    /// Last connection-test result (`Connected: …` / `Failed: …`),
    /// if a test finished.
    pub test_result: Option<String>,
    /// Receiver of the in-flight connection test (T1674): `Some`
    /// while the `openreel-ai-test` worker is running, drained by
    /// [`Self::poll_connection_test`], dropped by forgetting the key.
    /// Excluded from `Clone` (a clone starts idle) and from
    /// `PartialEq` (see the type docs).
    pub test_rx: Option<Receiver<Result<String, String>>>,
    /// `true` from the moment a connection test is requested (panel
    /// button / [`Self::start_connection_test`]) until its result is
    /// applied by [`apply_test_result`] — or until the app drains it
    /// (sets it `false` after render) to drive a raw transport via
    /// [`build_test_connection_request`] /
    /// [`interpret_test_response`]. Forgetting the key clears it too.
    pub test_connection_requested: bool,
}

/// Placeholder shown by [`AiSettingsPanelState`]'s manual `Debug`
/// for a non-empty `api_key_buffer` (see
/// `api_key_buffer_for_debug`).
const DEBUG_REDACTED_API_KEY_VALUE: &str = "•••";

/// Log-safe view of the transient key buffer for `Debug`: a
/// non-empty buffer is replaced with exactly `"•••"` (independent
/// of content *and* length, so a debug line reveals neither), while
/// an empty buffer stays `""` (no material to hide). Mirrors
/// `headers_for_debug` in `crate::ai_http` (non-empty sensitive
/// values → `"•••"`, empty stays `""`) — note "non-empty" is
/// literal, so a whitespace-only buffer is redacted too.
fn api_key_buffer_for_debug(buffer: &str) -> &str {
    if buffer.is_empty() {
        ""
    } else {
        DEBUG_REDACTED_API_KEY_VALUE
    }
}

impl fmt::Debug for AiSettingsPanelState {
    /// Manual `Debug` (the `crate::ai_http::HttpRequestParts`
    /// pattern): the logical fields stay visible — including the
    /// value-free `keychain_error`/`test_result` strings — but
    /// `api_key_buffer` shows only `"•••"` when non-empty (never
    /// key material or its length; see
    /// `api_key_buffer_for_debug`), and `test_rx` shows only
    /// presence (`Some("<pending>")` / `None`), never the receiver
    /// or anything queued in it. [`AiSettings`] needs no such impl:
    /// it has no raw-key field at all (only the `api_key_set` flag),
    /// so its derived `Debug` cannot expose a key.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiSettingsPanelState")
            .field(
                "api_key_buffer",
                &api_key_buffer_for_debug(&self.api_key_buffer),
            )
            .field("keychain_error", &self.keychain_error)
            .field("test_result", &self.test_result)
            .field(
                "test_rx",
                &self.test_rx.as_ref().map(|_| "<pending>"),
            )
            .field("test_connection_requested", &self.test_connection_requested)
            .finish()
    }
}

impl Clone for AiSettingsPanelState {
    /// Clone every logical field; `test_rx` clones as `None` (a
    /// receiver cannot be cloned, and a cloned panel must not steal
    /// the original's pending result).
    fn clone(&self) -> Self {
        Self {
            api_key_buffer: self.api_key_buffer.clone(),
            keychain_error: self.keychain_error.clone(),
            test_result: self.test_result.clone(),
            test_rx: None,
            test_connection_requested: self.test_connection_requested,
        }
    }
}

impl PartialEq for AiSettingsPanelState {
    /// Logical-state equality: every field except `test_rx` (see the
    /// type docs).
    fn eq(&self, other: &Self) -> bool {
        self.api_key_buffer == other.api_key_buffer
            && self.keychain_error == other.keychain_error
            && self.test_result == other.test_result
            && self.test_connection_requested == other.test_connection_requested
    }
}

impl Eq for AiSettingsPanelState {}

impl AiSettingsPanelState {
    /// Empty transient state: no typed key, no keychain error, no
    /// test result.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the password field currently holds a non-blank key
    /// that "Set API key" would accept.
    pub fn has_typed_key(&self) -> bool {
        !self.api_key_buffer.trim().is_empty()
    }

    /// Submit the typed key to the keychain (T1362): the buffer is
    /// taken with `mem::take`, so it is cleared on **every**
    /// outcome — blank, stored, or rejected/failed. A non-blank
    /// buffer is handed to
    /// `crate::ai_keychain::store_ai_key(store, &input)`; on `Ok`
    /// [`apply_set_key_result`] refreshes `settings.api_key_set`
    /// from the store and `keychain_error` is cleared; on `Err`
    /// the error message is stored in `keychain_error` and the flag
    /// is left unchanged. A blank buffer never reaches the store,
    /// leaves the flag and `keychain_error` untouched, and returns
    /// `false`. The raw key is never copied into `settings`.
    ///
    /// Returns whether the key was stored.
    pub fn set_api_key_from_input(
        &mut self,
        settings: &mut AiSettings,
        store: &dyn KeychainStore,
    ) -> bool {
        let input = std::mem::take(&mut self.api_key_buffer);
        if input.trim().is_empty() {
            return false;
        }
        let res = crate::ai_keychain::store_ai_key(store, &input);
        self.keychain_error =
            apply_set_key_result(&mut self.api_key_buffer, settings, res, store);
        self.keychain_error.is_none()
    }

    /// Forget the saved key (T1362): any typed-but-unsubmitted
    /// buffer, any stale connection-test result and pending-test
    /// flag (including an in-flight test, whose receiver is dropped
    /// so its late result can never resurrect) are cleared,
    /// then `crate::ai_keychain::clear_ai_key(store)` runs. On `Ok`
    /// [`apply_clear_key_result`] refreshes `settings.api_key_set`
    /// from the store (now `false`) and `keychain_error` is cleared.
    /// On `Err` the message is stored in `keychain_error` and the
    /// flag stays as it was (`true` when a key was saved), since
    /// the entry may still exist. Returns whether the forget
    /// succeeded.
    pub fn clear_api_key(
        &mut self,
        settings: &mut AiSettings,
        store: &dyn KeychainStore,
    ) -> bool {
        self.api_key_buffer.clear();
        self.test_result = None;
        self.test_rx = None;
        self.test_connection_requested = false;
        let res = crate::ai_keychain::clear_ai_key(store);
        self.keychain_error = apply_clear_key_result(settings, res, store);
        self.keychain_error.is_none()
    }

    /// Whether a connection test is currently in flight (its result
    /// has not been drained by [`Self::poll_connection_test`] yet).
    pub fn is_connection_test_pending(&self) -> bool {
        self.test_rx.is_some()
    }

    /// Install `rx` as the in-flight test receiver. On spawn failure
    /// (`None`) the failure is applied synchronously as a `Failed: …`
    /// result. Returns whether a worker is now pending.
    fn install_test_rx(
        &mut self,
        rx: Option<Receiver<Result<String, String>>>,
    ) -> bool {
        match rx {
            Some(rx) => {
                self.test_rx = Some(rx);
                true
            }
            None => {
                apply_test_result(
                    self,
                    Err("could not start connection test thread".to_string()),
                );
                false
            }
        }
    }

    /// Start the wired connection test for a snapshot of `settings`
    /// (T1674): spawns the `openreel-ai-test` thread, which loads the
    /// key via `crate::ai_keychain::load_ai_key` on an
    /// [`OsAiKeychain`] and probes the provider with
    /// `probe_connection`. The egui thread never blocks on the
    /// network or the keychain. Clears any previous `test_result`
    /// and sets [`Self::test_connection_requested`] until the result
    /// is applied.
    /// Returns `false` without spawning when a test is already
    /// pending, and `false` (with a `Failed: …` result) when the
    /// thread spawn itself fails.
    pub fn start_connection_test(&mut self, settings: &AiSettings) -> bool {
        if self.test_rx.is_some() {
            return false;
        }
        self.test_result = None;
        self.test_connection_requested = true;
        let snapshot = settings.clone();
        let rx = spawn_connection_test_worker(move || {
            let store = OsAiKeychain::default();
            match crate::ai_keychain::load_ai_key(&store) {
                Ok(api_key) => probe_connection(&snapshot, api_key),
                Err(message) => Err(message),
            }
        });
        self.install_test_rx(rx)
    }

    /// Start a connection test with an already-fetched key (T1674
    /// test seam / embedder hand-off): identical to
    /// [`Self::start_connection_test`] except the worker probes with
    /// `api_key` instead of loading one from the OS keychain (the
    /// caller loads it, e.g. via
    /// `crate::ai_keychain::load_ai_key` on any store, before
    /// calling). Returns `false` without spawning when a test is
    /// already pending, and `false` (with a `Failed: …` result) when
    /// the thread spawn itself fails.
    pub(crate) fn start_connection_test_with_key(
        &mut self,
        settings: &AiSettings,
        api_key: Option<String>,
    ) -> bool {
        if self.test_rx.is_some() {
            return false;
        }
        self.test_result = None;
        self.test_connection_requested = true;
        let snapshot = settings.clone();
        let rx =
            spawn_connection_test_worker(move || probe_connection(&snapshot, api_key));
        self.install_test_rx(rx)
    }

    /// Drain a finished connection test, non-blocking (T1674):
    /// `try_recv` on [`Self::test_rx`]. Returns `true` when a result
    /// was applied this call (the receiver is cleared and
    /// [`apply_test_result`] stores the `Connected: …`/`Failed: …`
    /// string in [`Self::test_result`]); `false` when no test is
    /// running or the worker has not reported yet, leaving state
    /// unchanged. A worker that vanished without sending
    /// (disconnected) applies
    /// [`TEST_WORKER_DISCONNECTED_MESSAGE`] as the error.
    pub fn poll_connection_test(&mut self) -> bool {
        let received = {
            let rx = match self.test_rx.as_ref() {
                Some(rx) => rx,
                None => return false,
            };
            rx.try_recv()
        };
        match received {
            Ok(result) => {
                apply_test_result(self, result);
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                apply_test_result(
                    self,
                    Err(TEST_WORKER_DISCONNECTED_MESSAGE.to_string()),
                );
                true
            }
        }
    }

    /// Start a connection test for `settings` (async, T1674; the
    /// retained pre-T1674 entry point). Returns the current
    /// [`Self::test_result`] — `""` while the worker is pending.
    /// Prefer [`Self::start_connection_test`] +
    /// [`Self::poll_connection_test`] in new code.
    pub fn run_connection_test(&mut self, settings: &AiSettings) -> &str {
        self.start_connection_test(settings);
        self.test_result.as_deref().unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Panel UI
// ---------------------------------------------------------------------------

/// Render the AI settings fields into `ui`: provider, model and base
/// URL text fields, the keychain API-key status line
/// ([`api_key_keychain_status`]) plus a password field for entering
/// a new key (typed text stays in `state`'s transient buffer and is
/// cleared on submit; "Set API key" stores it in the OS keychain
/// via an [`OsAiKeychain`] and only the refreshed set flag reaches
/// `settings`, while "Forget API key" deletes it there — either
/// outcome's keychain failure is shown in light red from
/// `state.keychain_error`), a "Remember on this device" checkbox,
/// and the wired connection-test button with its async result.
///
/// Under the connection fields (provider/model/base URL), the live
/// validation from [`validate_settings`] / [`settings_warnings`] is
/// shown whenever either list is non-empty: errors as light-red
/// labels (the `export_dialog` pattern) and warnings as amber
/// labels. Both are cheap pure functions computed from the current
/// `settings` each frame — after this frame's edits to those fields
/// — and they are shown always when present (this is a settings
/// panel, so there is no "touched" gating to wait for); rendering
/// them never mutates `settings` or `state`.
///
/// Returns whether `settings` changed this frame, so the caller can
/// persist the non-secret fields, e.g.
/// `if show_ai_settings(ui, &mut settings, &mut panel) { /* save */ }`.
pub fn show_ai_settings(
    ui: &mut Ui,
    settings: &mut AiSettings,
    state: &mut AiSettingsPanelState,
) -> bool {
    let before = settings.clone();
    let mut set_requested = false;
    let mut clear_requested = false;
    let mut test_requested = false;

    // Drain a finished connection test before rendering (T1674):
    // non-blocking, so the egui thread never waits on the worker.
    let _ = state.poll_connection_test();

    let field_width = (ui.available_width() - 76.0).max(120.0);

    ui.label(RichText::new("AI connection").strong());

    ui.horizontal(|ui| {
        ui.label("Provider");
        ui.add(
            egui::TextEdit::singleline(&mut settings.provider)
                .desired_width(field_width)
                .hint_text(DEFAULT_PROVIDER),
        );
    });
    ui.horizontal(|ui| {
        ui.label("Model");
        ui.add(
            egui::TextEdit::singleline(&mut settings.model)
                .desired_width(field_width)
                .hint_text(DEFAULT_MODEL),
        );
    });
    ui.horizontal(|ui| {
        ui.label("Base URL");
        ui.add(
            egui::TextEdit::singleline(&mut settings.base_url)
                .desired_width(field_width)
                .hint_text(DEFAULT_BASE_URL),
        );
    });

    // Live validation under the connection fields, computed from the
    // current settings each frame (the text edits above have already
    // applied this frame's typing). Shown always when non-empty:
    // errors in light red, warnings in amber. Display only — nothing
    // here mutates settings/state, and the messages are the fixed
    // strings from `validate_settings`/`settings_warnings`, so this
    // can never echo a typed URL or key.
    for error in validate_settings(settings) {
        ui.colored_label(egui::Color32::LIGHT_RED, error);
    }
    for warning in settings_warnings(settings) {
        ui.colored_label(egui::Color32::from_rgb(0xE5, 0xB5, 0x44), warning);
    }

    ui.separator();
    // Keychain status (T1362): mirrors `settings.api_key_set`, which
    // the submit/forget actions below keep synced from the store.
    // Fixed strings only — never derived from key material.
    ui.label(api_key_keychain_status(settings.api_key_set));
    ui.horizontal(|ui| {
        ui.label("API key");
        // Password-masked: egui renders bullets, never the raw text.
        ui.add(
            egui::TextEdit::singleline(&mut state.api_key_buffer)
                .password(true)
                .desired_width(field_width)
                .hint_text("Enter API key"),
        );
    });
    ui.horizontal(|ui| {
        if ui
            .add_enabled(state.has_typed_key(), egui::Button::new("Set API key"))
            .clicked()
        {
            set_requested = true;
        }
        if ui
            .add_enabled(settings.api_key_set, egui::Button::new("Forget API key"))
            .clicked()
        {
            clear_requested = true;
        }
    });
    // Keychain failure (T1362), in the T1076 validation pattern:
    // light red, display-only. The message is value-free by the
    // `KeychainStore` contract.
    if let Some(error) = &state.keychain_error {
        ui.colored_label(egui::Color32::LIGHT_RED, error.as_str());
    }
    ui.label(
        "The key is masked while typing and stored only in your system keychain — \
         these settings record only whether one is saved.",
    );

    ui.separator();
    ui.checkbox(&mut settings.remember, "Remember on this device");
    ui.label(
        "Remember is only recorded here; the raw key goes to the system keychain, \
         never into these settings.",
    );

    ui.separator();
    // Wired connection test (T1674): the probe runs on the
    // `openreel-ai-test` thread (see `start_connection_test`), never
    // on this thread. While a test is pending the button is disabled
    // with a `Testing…` label and frames keep being requested so
    // `poll_connection_test` drains the result promptly. Clicking
    // (via `start_connection_test` below) also sets
    // `state.test_connection_requested` until the result is applied,
    // so an app owning a raw transport can drain it after render.
    // Any blocking problems with the fields above are already shown
    // by the validation labels under the connection fields.
    let test_pending = state.is_connection_test_pending();
    if test_pending {
        ui.ctx().request_repaint();
    }
    let test_label = if test_pending { "Testing…" } else { "Test connection" };
    if ui
        .add_enabled(!test_pending, egui::Button::new(test_label))
        .clicked()
    {
        test_requested = true;
    }
    if let Some(result) = &state.test_result {
        ui.label(result.as_str());
    }

    // Apply actions after the widgets that produced them, so borrows
    // never overlap. Submitting a key clears the transient buffer in
    // the same frame, whatever the keychain outcome (see
    // `set_api_key_from_input`). The store is constructed only for
    // an actual click — construction is inert either way (T1300:
    // `OsAiKeychain::default()` never touches the OS).
    if set_requested {
        let store = OsAiKeychain::default();
        state.set_api_key_from_input(settings, &store);
    }
    if clear_requested {
        let store = OsAiKeychain::default();
        state.clear_api_key(settings, &store);
    }
    if test_requested {
        state.start_connection_test(settings);
    }

    *settings != before
}

/// Show the AI settings in a right-hand side panel
/// (`"ai_settings_panel"`). Returns whether `settings` changed.
pub fn show_ai_settings_panel(
    ctx: &Context,
    settings: &mut AiSettings,
    state: &mut AiSettingsPanelState,
) -> bool {
    let mut changed = false;
    egui::SidePanel::right("ai_settings_panel")
        .resizable(true)
        .default_width(320.0)
        .show(ctx, |ui| {
            changed = show_ai_settings(ui, settings, state);
        });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "sk-test-secret-do-not-retain";

    /// Fixed, value-free failure string for the local fake (mirrors
    /// the `ai_keychain` test fake: the message names the keychain,
    /// never any stored or attempted value).
    const FAKE_FAILURE: &str = "system keychain unavailable: simulated test failure";

    #[derive(Default)]
    struct FakeState {
        values: std::collections::HashMap<String, String>,
        fail_set: bool,
        fail_get: bool,
        fail_delete: bool,
        // Only `set` is counted: it backs the assertion that a blank
        // submit never reaches the store.
        set_calls: usize,
    }

    /// Local in-memory [`crate::ai_keychain::KeychainStore`] fake for
    /// the T1362 panel tests (the `ai_keychain` module's own fake is
    /// private to its tests). Absent lookups collapse to `Ok(None)` /
    /// `Ok(())`, mirroring the real store's `NoEntry` handling.
    struct FakeKeychainStore {
        state: std::cell::RefCell<FakeState>,
    }

    impl FakeKeychainStore {
        fn new() -> Self {
            Self {
                state: std::cell::RefCell::new(FakeState::default()),
            }
        }

        fn set_calls(&self) -> usize {
            self.state.borrow().set_calls
        }
    }

    impl crate::ai_keychain::KeychainStore for FakeKeychainStore {
        fn set(&self, account: &str, secret: &str) -> Result<(), String> {
            let mut state = self.state.borrow_mut();
            state.set_calls += 1;
            if state.fail_set {
                return Err(FAKE_FAILURE.to_string());
            }
            state
                .values
                .insert(account.to_string(), secret.to_string());
            Ok(())
        }

        fn get(&self, account: &str) -> Result<Option<String>, String> {
            let state = self.state.borrow();
            if state.fail_get {
                return Err(FAKE_FAILURE.to_string());
            }
            Ok(state.values.get(account).cloned())
        }

        fn delete(&self, account: &str) -> Result<(), String> {
            let mut state = self.state.borrow_mut();
            if state.fail_delete {
                return Err(FAKE_FAILURE.to_string());
            }
            state.values.remove(account);
            Ok(())
        }
    }

    // -- defaults ---------------------------------------------------------

    #[test]
    fn defaults_match_web_ai_connection_store() {
        let settings = AiSettings::default();
        assert_eq!(settings, AiSettings::new());
        assert_eq!(settings.provider, "openai");
        assert_eq!(settings.provider, DEFAULT_PROVIDER);
        assert_eq!(settings.model, "gpt-4o");
        assert_eq!(settings.model, DEFAULT_MODEL);
        assert_eq!(settings.base_url, "https://api.openai.com/v1");
        assert_eq!(settings.base_url, DEFAULT_BASE_URL);
        assert!(!settings.api_key_set);
        assert!(!settings.remember);
        assert_eq!(settings.api_key_display(), API_KEY_NOT_SET_DISPLAY);
    }

    #[test]
    fn panel_state_defaults_to_empty_transient_buffers() {
        let state = AiSettingsPanelState::default();
        assert_eq!(state, AiSettingsPanelState::new());
        assert_eq!(state.api_key_buffer, "");
        assert_eq!(state.keychain_error, None);
        assert_eq!(state.test_result, None);
        assert!(!state.test_connection_requested);
        assert!(state.test_rx.is_none());
        assert!(!state.is_connection_test_pending());
        assert!(!state.has_typed_key());
    }

    // -- masked display -----------------------------------------------------

    #[test]
    fn masked_display_helper_returns_fixed_strings() {
        assert_eq!(masked_api_key_display(true), MASKED_API_KEY_DISPLAY);
        assert_eq!(masked_api_key_display(true), "••••••••");
        assert_eq!(masked_api_key_display(false), API_KEY_NOT_SET_DISPLAY);
        assert_eq!(masked_api_key_display(false), "Not set");

        // The method/alias forms agree with the free helper.
        let mut settings = AiSettings::default();
        assert_eq!(settings.api_key_display(), masked_api_key_display(false));
        assert_eq!(settings.masked_display(), masked_api_key_display(false));
        settings.api_key_set = true;
        assert_eq!(settings.api_key_display(), masked_api_key_display(true));
        assert_eq!(settings.masked_display(), MASKED_API_KEY_DISPLAY);
    }

    #[test]
    fn masked_display_never_contains_key_material() {
        // The helper takes only the flag, so a "set" display is the
        // same fixed bullets whatever key was submitted — and the
        // settings' Debug output (no raw-key field exists) is clean.
        // The submitted key lives in the (fake) keychain now, not in
        // settings, and the buffer is cleared.
        let fake = FakeKeychainStore::new();
        let mut settings = AiSettings::default();
        let mut state = AiSettingsPanelState::new();
        state.api_key_buffer = SECRET.to_string();
        assert!(state.set_api_key_from_input(&mut settings, &fake));
        assert_eq!(
            crate::ai_keychain::load_ai_key(&fake),
            Ok(Some(SECRET.to_string())),
            "the key must reach the store (fake keychain)"
        );

        assert_eq!(settings.api_key_display(), "••••••••");
        assert!(!format!("{settings:?}").contains(SECRET));
        assert!(!format!("{state:?}").contains(SECRET));
        assert!(
            !settings.api_key_display().contains(SECRET),
            "display must be fixed bullets, not derived from a key"
        );
    }

    #[test]
    fn panel_state_debug_redacts_typed_api_key_golden() {
        // While the user is still typing (buffer not yet submitted
        // or cleared), `{:?}` must show exactly `"•••"` — never the
        // key, never its length — mirroring `ai_http`'s
        // `headers_for_debug`. An empty buffer stays `""`.
        let mut state = AiSettingsPanelState::new();
        state.api_key_buffer = SECRET.to_string();
        state.keychain_error = Some(FAKE_FAILURE.to_string());
        state.test_result = Some("Connected: pong".to_string());
        state.test_connection_requested = true;

        let debug = format!("{state:?}");
        assert_eq!(
            debug,
            "AiSettingsPanelState { api_key_buffer: \"•••\", \
             keychain_error: Some(\"system keychain unavailable: simulated test failure\"), \
             test_result: Some(\"Connected: pong\"), \
             test_rx: None, test_connection_requested: true }"
        );
        assert!(!debug.contains(SECRET), "debug must never leak the key: {debug}");
        assert!(debug.contains("\"•••\""), "debug: {debug}");

        // Length independence: a one-char and a long buffer redact
        // to the identical placeholder.
        for buffer in ["x", "   ", SECRET] {
            let mut other = AiSettingsPanelState::new();
            other.api_key_buffer = buffer.to_string();
            let other_debug = format!("{other:?}");
            assert!(
                other_debug.contains("api_key_buffer: \"•••\""),
                "buffer {buffer:?} must redact exactly: {other_debug}"
            );
            // The quoted buffer value must not appear (a bare
            // one-char buffer like `"x"` would trivially match
            // field names such as `test_rx`, so check the quoted
            // `Debug` form of the value instead).
            assert!(
                !other_debug.contains(&format!("\"{buffer}\"")),
                "debug: {other_debug}"
            );
        }

        // Empty buffer: nothing to hide, shown as `""`.
        let empty = AiSettingsPanelState::new();
        assert_eq!(
            format!("{empty:?}"),
            "AiSettingsPanelState { api_key_buffer: \"\", \
             keychain_error: None, test_result: None, \
             test_rx: None, test_connection_requested: false }"
        );

        // An in-flight receiver shows only presence, never contents.
        let (_tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        let mut pending = AiSettingsPanelState::new();
        pending.api_key_buffer = SECRET.to_string();
        pending.test_rx = Some(rx);
        let pending_debug = format!("{pending:?}");
        assert!(
            pending_debug.contains("test_rx: Some(\"<pending>\")"),
            "debug: {pending_debug}"
        );
        assert!(!pending_debug.contains(SECRET), "debug: {pending_debug}");

        // `AiSettings` keeps its derived `Debug`: it has no raw-key
        // field (only the `api_key_set` flag), so there is nothing
        // secret for it to expose — pinned golden here so adding a
        // key field later would fail loudly.
        let settings = AiSettings {
            api_key_set: true,
            ..Default::default()
        };
        assert_eq!(
            format!("{settings:?}"),
            "AiSettings { provider: \"openai\", model: \"gpt-4o\", \
             base_url: \"https://api.openai.com/v1\", \
             api_key_set: true, remember: false }"
        );
        assert!(!format!("{settings:?}").contains(SECRET));
    }

    // -- key submit / clear (transient buffer hygiene) ----------------------

    #[test]
    fn submitting_a_key_stores_it_sets_only_the_flag_and_clears_the_buffer() {
        let fake = FakeKeychainStore::new();
        let mut settings = AiSettings::default();
        let mut state = AiSettingsPanelState::new();
        // Surrounding whitespace is trimmed by `store_ai_key`.
        state.api_key_buffer = format!("  {SECRET}  ");

        assert!(state.set_api_key_from_input(&mut settings, &fake));

        assert!(settings.api_key_set);
        assert_eq!(
            crate::ai_keychain::load_ai_key(&fake),
            Ok(Some(SECRET.to_string())),
            "the trimmed key must be stored in the keychain"
        );
        assert_eq!(state.keychain_error, None);
        assert_eq!(state.api_key_buffer, "", "raw key must not be retained");
        assert!(!state.has_typed_key());
        // Nothing else about the connection changed.
        assert_eq!(settings.provider, DEFAULT_PROVIDER);
        assert_eq!(settings.model, DEFAULT_MODEL);
        assert_eq!(settings.base_url, DEFAULT_BASE_URL);
        assert!(!settings.remember);
    }

    #[test]
    fn submitting_a_blank_key_is_rejected_never_reaches_the_store_and_clears() {
        for blank in ["", "   ", "\t\n"] {
            let fake = FakeKeychainStore::new();
            // Blank submit on an unset key: stays unset.
            let mut settings = AiSettings::default();
            let mut state = AiSettingsPanelState::new();
            state.api_key_buffer = blank.to_string();
            assert!(!state.has_typed_key());
            assert!(!state.set_api_key_from_input(&mut settings, &fake));
            assert!(!settings.api_key_set);
            assert_eq!(state.api_key_buffer, "");
            assert_eq!(state.keychain_error, None);

            // Blank submit must not clear an already-set key either.
            settings.api_key_set = true;
            state.api_key_buffer = blank.to_string();
            assert!(!state.set_api_key_from_input(&mut settings, &fake));
            assert!(settings.api_key_set, "blank submit leaves the flag alone");
            assert_eq!(state.api_key_buffer, "");
            assert_eq!(fake.set_calls(), 0, "blank submit must not reach the store");
            assert_eq!(crate::ai_keychain::load_ai_key(&fake), Ok(None));
        }
    }

    #[test]
    fn failed_set_clears_buffer_surfaces_value_free_error_and_keeps_flag() {
        for preset in [false, true] {
            let fake = FakeKeychainStore::new();
            fake.state.borrow_mut().fail_set = true;
            let mut settings = AiSettings {
                api_key_set: preset,
                ..Default::default()
            };
            let mut state = AiSettingsPanelState::new();
            state.api_key_buffer = SECRET.to_string();

            assert!(!state.set_api_key_from_input(&mut settings, &fake));

            assert_eq!(
                settings.api_key_set, preset,
                "a failed store must leave the flag unchanged"
            );
            assert_eq!(
                state.api_key_buffer, "",
                "the buffer is cleared on failure too"
            );
            let error = state.keychain_error.expect("failure must surface an error");
            assert!(error.contains("system keychain"), "error: {error}");
            assert!(!error.contains(SECRET), "error must never echo key material");
            assert_eq!(crate::ai_keychain::load_ai_key(&fake), Ok(None));
        }
    }

    #[test]
    fn clear_api_key_forgets_flag_buffer_test_result_and_error() {
        let fake = FakeKeychainStore::new();
        crate::ai_keychain::store_ai_key(&fake, SECRET).expect("preload the fake");
        let mut settings = AiSettings {
            api_key_set: true,
            ..Default::default()
        };
        let mut state = AiSettingsPanelState::new();
        state.api_key_buffer = SECRET.to_string();
        state.keychain_error = Some(FAKE_FAILURE.to_string());
        state.test_result = Some(NOT_WIRED_MESSAGE.to_string());

        assert!(state.clear_api_key(&mut settings, &fake));

        assert!(!settings.api_key_set);
        assert_eq!(settings.api_key_display(), API_KEY_NOT_SET_DISPLAY);
        assert_eq!(state.api_key_buffer, "");
        assert_eq!(state.keychain_error, None, "successful forget clears the error");
        assert_eq!(state.test_result, None);
        assert_eq!(crate::ai_keychain::load_ai_key(&fake), Ok(None));
    }

    #[test]
    fn failed_forget_keeps_flag_and_key_but_surfaces_value_free_error() {
        let fake = FakeKeychainStore::new();
        crate::ai_keychain::store_ai_key(&fake, SECRET).expect("preload the fake");
        fake.state.borrow_mut().fail_delete = true;
        let mut settings = AiSettings {
            api_key_set: true,
            ..Default::default()
        };
        let mut state = AiSettingsPanelState::new();
        state.api_key_buffer = SECRET.to_string();
        state.test_result = Some(NOT_WIRED_MESSAGE.to_string());

        assert!(!state.clear_api_key(&mut settings, &fake));

        // The entry may still exist, so the flag must stay true.
        assert!(settings.api_key_set, "failed forget leaves the flag set");
        assert_eq!(state.api_key_buffer, "", "typed buffer is still cleared");
        assert_eq!(state.test_result, None);
        let error = state.keychain_error.expect("failure must surface an error");
        assert!(error.contains("system keychain"), "error: {error}");
        assert!(!error.contains(SECRET), "error must never echo key material");
        assert_eq!(
            crate::ai_keychain::load_ai_key(&fake),
            Ok(Some(SECRET.to_string())),
            "a failed forget must not drop the stored key"
        );
    }

    // -- keychain result helpers + status line (T1362) ------------------------

    #[test]
    fn keychain_status_line_is_fixed_text_keyed_only_on_the_flag() {
        assert_eq!(API_KEY_SAVED_IN_KEYCHAIN_STATUS, "API key saved in keychain");
        assert_eq!(NO_API_KEY_SAVED_STATUS, "No API key saved");
        assert_eq!(
            api_key_keychain_status(true),
            API_KEY_SAVED_IN_KEYCHAIN_STATUS
        );
        assert_eq!(
            api_key_keychain_status(false),
            NO_API_KEY_SAVED_STATUS
        );
    }

    #[test]
    fn apply_set_key_result_ok_clears_buffer_refreshes_flag_returns_no_error() {
        let fake = FakeKeychainStore::new();
        crate::ai_keychain::store_ai_key(&fake, SECRET).expect("preload the fake");
        let mut settings = AiSettings::default();
        assert!(!settings.api_key_set);
        let mut buffer = SECRET.to_string();

        let error = apply_set_key_result(&mut buffer, &mut settings, Ok(()), &fake);

        assert_eq!(error, None);
        assert_eq!(buffer, "", "buffer cleared on success");
        assert!(settings.api_key_set, "Ok refreshes the flag from the store");
    }

    #[test]
    fn apply_set_key_result_err_clears_buffer_keeps_flag_returns_error() {
        let fake = FakeKeychainStore::new();
        for preset in [false, true] {
            let mut settings = AiSettings {
                api_key_set: preset,
                ..Default::default()
            };
            let mut buffer = SECRET.to_string();

            let error = apply_set_key_result(
                &mut buffer,
                &mut settings,
                Err(FAKE_FAILURE.to_string()),
                &fake,
            );

            assert_eq!(error.as_deref(), Some(FAKE_FAILURE));
            assert!(!error.expect("err path").contains(SECRET));
            assert_eq!(buffer, "", "buffer cleared on every outcome");
            assert_eq!(
                settings.api_key_set, preset,
                "Err must not refresh/change the flag"
            );
        }
    }

    #[test]
    fn apply_clear_key_result_ok_refreshes_flag_returns_no_error() {
        let fake = FakeKeychainStore::new();
        crate::ai_keychain::store_ai_key(&fake, SECRET).expect("preload the fake");
        let mut settings = AiSettings {
            api_key_set: true,
            ..Default::default()
        };
        let res = crate::ai_keychain::clear_ai_key(&fake);
        let error = apply_clear_key_result(&mut settings, res, &fake);

        assert_eq!(error, None);
        assert!(!settings.api_key_set, "Ok refreshes the flag from the store");
    }

    #[test]
    fn apply_clear_key_result_err_keeps_flag_returns_error() {
        let fake = FakeKeychainStore::new();
        crate::ai_keychain::store_ai_key(&fake, SECRET).expect("preload the fake");
        fake.state.borrow_mut().fail_delete = true;
        let mut settings = AiSettings {
            api_key_set: true,
            ..Default::default()
        };
        let res = crate::ai_keychain::clear_ai_key(&fake);
        assert!(res.is_err());
        let error = apply_clear_key_result(&mut settings, res, &fake);

        assert_eq!(error.as_deref(), Some(FAKE_FAILURE));
        assert!(settings.api_key_set, "Err leaves the flag unchanged (still set)");
        fake.state.borrow_mut().fail_delete = false;
        assert_eq!(
            crate::ai_keychain::load_ai_key(&fake),
            Ok(Some(SECRET.to_string()))
        );
    }

    // -- connection test: pure offline helper (retained) ----------------------

    #[test]
    fn pure_test_connection_helper_without_key_is_honest_and_sends_nothing() {
        let settings = AiSettings::default();
        let message = settings.test_connection();
        assert_eq!(message, NO_API_KEY_MESSAGE);
        assert!(message.contains("No API key"), "message: {message}");
        assert!(message.contains("sent nothing"), "message: {message}");
        // The free function agrees.
        assert_eq!(test_connection(&settings), message);
    }

    #[test]
    fn pure_test_connection_helper_with_key_never_claims_reachability() {
        let settings = AiSettings {
            api_key_set: true,
            ..Default::default()
        };
        let message = settings.test_connection();
        assert_eq!(message, NOT_WIRED_MESSAGE);
        assert!(message.contains("sent nothing"), "message: {message}");
        assert_eq!(test_connection(&settings), message);
        // Never a fake success: only the wired worker may say so.
        assert!(!message.contains("Connected"), "message: {message}");
        assert!(!message.contains("connected"), "message: {message}");
    }

    // -- connection test: result mapping (T1674) -------------------------------

    #[test]
    fn apply_test_result_ok_formats_connected_truncates_and_clears_pending() {
        let (_tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        let mut state = AiSettingsPanelState::new();
        state.test_rx = Some(rx);
        state.test_result = Some("stale".to_string());

        apply_test_result(&mut state, Ok("pong".to_string()));

        assert_eq!(state.test_result.as_deref(), Some("Connected: pong"));
        assert!(state.test_rx.is_none(), "applying clears the receiver");
        assert!(!state.is_connection_test_pending());

        // A long reply is truncated to TEST_RESULT_MAX_CHARS chars.
        apply_test_result(&mut state, Ok("x".repeat(500)));
        let result = state.test_result.expect("result stored");
        assert!(result.starts_with("Connected: "), "result: {result}");
        assert_eq!(result.chars().count(), TEST_RESULT_MAX_CHARS);
        assert_eq!(TEST_RESULT_MAX_CHARS, 120);
    }

    #[test]
    fn apply_test_result_err_formats_failed_and_clears_pending() {
        let (_tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        let mut state = AiSettingsPanelState::new();
        state.test_rx = Some(rx);

        apply_test_result(
            &mut state,
            Err("AI HTTP connect failed: refused".to_string()),
        );

        assert_eq!(
            state.test_result.as_deref(),
            Some("Failed: AI HTTP connect failed: refused")
        );
        assert!(state.test_rx.is_none());
        assert!(!state.is_connection_test_pending());
    }

    #[test]
    fn poll_connection_test_without_worker_is_a_no_op() {
        let mut state = AiSettingsPanelState::new();
        state.test_result = Some("keep me".to_string());
        assert!(!state.poll_connection_test());
        assert_eq!(state.test_result.as_deref(), Some("keep me"));
    }

    #[test]
    fn poll_connection_test_disconnected_worker_applies_failed_result() {
        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        drop(tx); // worker vanished without sending
        let mut state = AiSettingsPanelState::new();
        state.test_rx = Some(rx);

        assert!(state.poll_connection_test(), "disconnect is applied");

        let expected = format!("Failed: {TEST_WORKER_DISCONNECTED_MESSAGE}");
        assert_eq!(state.test_result.as_deref(), Some(expected.as_str()));
        assert!(state.test_rx.is_none());
    }

    #[test]
    fn clone_and_equality_exclude_the_in_flight_test_receiver() {
        let (_tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        let mut state = AiSettingsPanelState::new();
        state.api_key_buffer = "typed".to_string();
        state.test_connection_requested = true;
        state.test_rx = Some(rx);

        let cloned = state.clone();
        assert!(cloned.test_rx.is_none(), "a clone starts idle");
        assert!(cloned.test_connection_requested, "the flag is logical state");
        assert_eq!(cloned.api_key_buffer, "typed");
        assert_eq!(
            state, cloned,
            "logical equality ignores the receiver (T1130 pattern)"
        );
    }

    // -- connection test: pure request/response helpers (3.11.4 B-item) --

    #[test]
    fn build_test_connection_request_openai_exactish() {
        let settings = AiSettings::default(); // openai / gpt-4o / https://api.openai.com/v1
        let (url, headers, body) =
            build_test_connection_request(&settings, Some(SECRET)).expect("builds");

        assert_eq!(url, "https://api.openai.com/v1/chat/completions");
        assert_eq!(
            headers,
            vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                (
                    "Authorization".to_string(),
                    format!("Bearer {SECRET}")
                ),
            ]
        );
        assert!(!url.contains(SECRET), "key must ride only in the auth header");
        assert!(!body.contains(SECRET), "key must not be in the body: {body}");

        let value: serde_json::Value = serde_json::from_str(&body).expect("body json");
        assert_eq!(value["model"], "gpt-4o");
        assert_eq!(value["messages"][0]["role"], "user");
        assert_eq!(value["messages"][0]["content"], TEST_CONNECTION_PING_MESSAGE);
        assert_eq!(value["messages"][0]["content"], "ping");
        assert_eq!(value["max_completion_tokens"].as_u64(), Some(1));
        assert_eq!(
            value["max_completion_tokens"].as_u64(),
            Some(u64::from(TEST_CONNECTION_MAX_TOKENS))
        );
        assert!(value.get("stream").is_none(), "probe must not stream: {value}");
        assert!(value.get("tools").is_none(), "probe sends no tools: {value}");
    }

    #[test]
    fn build_test_connection_request_anthropic_exactish() {
        let settings = AiSettings {
            provider: "anthropic".to_string(),
            model: "claude-sonnet-5-5".to_string(),
            base_url: "https://api.anthropic.com/v1".to_string(),
            api_key_set: true,
            ..Default::default()
        };
        let (url, headers, body) =
            build_test_connection_request(&settings, Some(SECRET)).expect("builds");

        assert_eq!(url, "https://api.anthropic.com/v1/messages");
        assert_eq!(
            headers,
            vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("x-api-key".to_string(), SECRET.to_string()),
                (
                    "anthropic-version".to_string(),
                    "2023-06-01".to_string()
                ),
            ]
        );
        assert!(!body.contains(SECRET), "key must not be in the body: {body}");

        let value: serde_json::Value = serde_json::from_str(&body).expect("body json");
        assert_eq!(value["model"], "claude-sonnet-5-5");
        assert_eq!(value["max_tokens"].as_u64(), Some(1));
        assert_eq!(value["messages"][0]["role"], "user");
        assert_eq!(value["messages"][0]["content"][0]["type"], "text");
        assert_eq!(value["messages"][0]["content"][0]["text"], "ping");
        assert!(value.get("stream").is_none(), "probe must not stream: {value}");
        assert!(value.get("system").is_none(), "no system source: {value}");
    }

    #[test]
    fn build_test_connection_request_compatible_and_keyless_has_no_auth() {
        // Every `compatible`-kind preset id (and the literal kind)
        // routes to the OpenAI wire shape; with no usable key there
        // is no auth header at all (keyless local endpoints work).
        for provider in ["compatible", "ollama", "google", "openrouter", "custom"] {
            let settings = AiSettings {
                provider: provider.to_string(),
                model: "some-model".to_string(),
                base_url: "http://localhost:11434/v1".to_string(),
                ..Default::default()
            };
            for key in [None, Some(""), Some("   ")] {
                let (url, headers, body) =
                    build_test_connection_request(&settings, key).expect("builds");
                assert_eq!(
                    url, "http://localhost:11434/v1/chat/completions",
                    "provider {provider}"
                );
                assert_eq!(
                    headers,
                    vec![(
                        "Content-Type".to_string(),
                        "application/json".to_string()
                    )],
                    "provider {provider} key {key:?} must send no auth header"
                );
                let value: serde_json::Value =
                    serde_json::from_str(&body).expect("body json");
                assert_eq!(value["messages"][0]["content"], "ping");
                assert_eq!(value["max_completion_tokens"].as_u64(), Some(1));
                assert!(value.get("stream").is_none(), "provider {provider}");
            }
        }
    }

    #[test]
    fn build_test_connection_request_rejects_invalid_settings_without_echoing() {
        let cases: [(AiSettings, &str); 3] = [
            (
                AiSettings {
                    provider: "  ".to_string(),
                    ..Default::default()
                },
                PROVIDER_REQUIRED_ERROR,
            ),
            (
                AiSettings {
                    base_url: "example.com/v1".to_string(),
                    ..Default::default()
                },
                BASE_URL_INVALID_SCHEME_ERROR,
            ),
            (
                AiSettings {
                    model: "  ".to_string(),
                    ..Default::default()
                },
                MODEL_REQUIRED_WARNING,
            ),
        ];
        for (settings, expected) in cases {
            let error = build_test_connection_request(&settings, Some(SECRET))
                .expect_err("invalid settings must not build a request");
            assert_eq!(error, expected, "settings {settings:?}");
            assert!(!error.contains(SECRET), "error must never echo the key");
            assert!(!error.contains("example.com"), "error {error}");
        }
    }

    #[test]
    fn interpret_test_response_success_model_echo_text_then_connected() {
        // Model echo wins over reply text (OpenAI shape).
        assert_eq!(
            interpret_test_response(
                200,
                r#"{"model":"gpt-4o-2024-08-06","choices":[{"message":{"content":"pong"}}]}"#,
                "openai",
            ),
            Ok("gpt-4o-2024-08-06".to_string())
        );
        // No model field: the parsed reply text.
        assert_eq!(
            interpret_test_response(
                200,
                r#"{"choices":[{"message":{"content":"pong"}}]}"#,
                "openai",
            ),
            Ok("pong".to_string())
        );
        // Empty reply text and no model: the Connected fallback.
        assert_eq!(
            interpret_test_response(
                200,
                r#"{"choices":[{"message":{"content":""}}]}"#,
                "openai",
            ),
            Ok(TEST_CONNECTION_CONNECTED_MESSAGE.to_string())
        );
        assert_eq!(TEST_CONNECTION_CONNECTED_MESSAGE, "Connected");
        // Anthropic shape: model echo, then text blocks.
        assert_eq!(
            interpret_test_response(
                200,
                r#"{"model":"claude-x","content":[{"type":"text","text":"pong"}]}"#,
                "anthropic",
            ),
            Ok("claude-x".to_string())
        );
        assert_eq!(
            interpret_test_response(
                201,
                r#"{"content":[{"type":"text","text":"pong"}]}"#,
                "anthropic",
            ),
            Ok("pong".to_string())
        );
        assert_eq!(
            interpret_test_response(204, r#"{"content":[]}"#, "anthropic"),
            Ok("Connected".to_string())
        );
        // Compatible preset ids speak the OpenAI shape.
        assert_eq!(
            interpret_test_response(
                200,
                r#"{"choices":[{"message":{"content":"pong"}}]}"#,
                "ollama",
            ),
            Ok("pong".to_string())
        );
        // The alias agrees.
        assert_eq!(
            parse_test_connection_response(
                200,
                r#"{"choices":[{"message":{"content":"pong"}}]}"#,
                "compatible",
            ),
            interpret_test_response(
                200,
                r#"{"choices":[{"message":{"content":"pong"}}]}"#,
                "compatible",
            )
        );
    }

    #[test]
    fn interpret_test_response_errors_mirror_ai_http_status_format() {
        // 401: ai_http has no "Invalid API key" mapping, so the
        // provider detail is surfaced after the status, verbatim.
        let unauthorized = interpret_test_response(
            401,
            r#"{"error":{"message":"Incorrect API key provided"}}"#,
            "openai",
        )
        .expect_err("401 must fail");
        assert_eq!(unauthorized, "HTTP 401: Incorrect API key provided");
        assert!(
            !unauthorized.starts_with("Invalid API key"),
            "no invented 401 mapping: {unauthorized}"
        );
        assert!(!unauthorized.contains(SECRET));

        // 404 Anthropic error shape ({error:{message}} / type).
        assert_eq!(
            interpret_test_response(
                404,
                r#"{"type":"error","error":{"type":"not_found_error","message":"model not found"}}"#,
                "anthropic",
            ),
            Err("HTTP 404: model not found".to_string())
        );

        // 500 plain-text body (local servers): trimmed body detail.
        assert_eq!(
            interpret_test_response(500, "  upstream exploded  ", "compatible"),
            Err("HTTP 500: upstream exploded".to_string())
        );

        // No detail at all: bare status, exactly like ai_http.
        assert_eq!(
            interpret_test_response(500, "", "openai"),
            Err("HTTP 500".to_string())
        );
        assert_eq!(
            interpret_test_response(404, "   ", "anthropic"),
            Err("HTTP 404".to_string())
        );

        // Provider detail is truncated to ERROR_MESSAGE_MAX_CHARS.
        let long = "x".repeat(300);
        let raw = format!(r#"{{"error":{{"message":"{long}"}}}}"#);
        let error =
            interpret_test_response(500, &raw, "openai").expect_err("500 must fail");
        let prefix = "HTTP 500: ";
        assert!(error.starts_with(prefix), "error: {error}");
        let detail = &error[prefix.len()..];
        assert_eq!(detail.chars().count(), ERROR_MESSAGE_MAX_CHARS);
        assert_eq!(ERROR_MESSAGE_MAX_CHARS, 200);
        assert!(detail.chars().all(|c| c == 'x'));
    }

    #[test]
    fn interpret_test_response_malformed_2xx_is_an_error_not_connected() {
        let invalid = interpret_test_response(200, "{not json", "openai")
            .expect_err("malformed JSON must fail");
        assert!(
            invalid.starts_with("invalid JSON response:"),
            "error: {invalid}"
        );
        assert_eq!(
            interpret_test_response(200, r#"{"nope":1}"#, "openai"),
            Err("unsupported response: missing choices[0].message.content".to_string())
        );
        assert_eq!(
            interpret_test_response(200, r#"{"content":42}"#, "anthropic"),
            Err("unsupported response: missing content".to_string())
        );
        // A provider error shape on a 2xx is still an error.
        assert_eq!(
            interpret_test_response(
                200,
                r#"{"error":{"message":"Model is unavailable"}}"#,
                "openai",
            ),
            Err("Model is unavailable".to_string())
        );
    }

    #[test]
    fn test_connection_requested_flag_clears_on_apply_and_forget() {
        let mut state = AiSettingsPanelState::new();
        assert!(!state.test_connection_requested);

        state.test_connection_requested = true;
        apply_test_result(&mut state, Ok("pong".to_string()));
        assert!(!state.test_connection_requested, "applying clears the flag");
        assert_eq!(state.test_result.as_deref(), Some("Connected: pong"));

        state.test_connection_requested = true;
        apply_test_result(&mut state, Err("boom".to_string()));
        assert!(!state.test_connection_requested, "errors clear it too");

        // The flag is logical state: differing only in it is unequal.
        let mut other = state.clone();
        other.test_connection_requested = true;
        assert_ne!(state, other);
        other.test_connection_requested = false;
        assert_eq!(state, other);

        // Forgetting the key clears a pending request as well.
        let fake = FakeKeychainStore::new();
        crate::ai_keychain::store_ai_key(&fake, SECRET).expect("preload the fake");
        let mut settings = AiSettings {
            api_key_set: true,
            ..Default::default()
        };
        state.test_connection_requested = true;
        assert!(state.clear_api_key(&mut settings, &fake));
        assert!(!state.test_connection_requested);
        assert_eq!(state.test_result, None);
    }

    #[test]
    fn rendering_with_test_result_and_requested_flag_smoke() {
        // Display-only smoke: a stored result and a pending-request
        // flag render without changing settings or state (no click),
        // and the flag is not cleared by rendering alone.
        let ctx = Context::default();
        let mut settings = AiSettings {
            api_key_set: true,
            ..Default::default()
        };
        let mut state = AiSettingsPanelState::new();
        state.test_result = Some("Connected: pong".to_string());
        state.test_connection_requested = true;
        let settings_before = settings.clone();
        let state_before = state.clone();

        let mut changed = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                changed = show_ai_settings(ui, &mut settings, &mut state);
            });
        });

        assert!(!changed, "rendering alone must not change settings");
        assert_eq!(settings, settings_before);
        assert_eq!(state, state_before);
        assert!(state.test_connection_requested);
        assert_eq!(state.test_result.as_deref(), Some("Connected: pong"));
    }

    #[test]
    fn connection_test_thread_to_closed_port_polls_failed_connect() {
        // Fake-store hand-off (T1674 seam): the key is loaded from
        // the fake keychain and handed to the worker, exactly like
        // production's OS-keychain load inside the thread.
        let fake = FakeKeychainStore::new();
        crate::ai_keychain::store_ai_key(&fake, SECRET).expect("preload the fake");
        let api_key = crate::ai_keychain::load_ai_key(&fake).expect("load fake key");
        assert_eq!(api_key.as_deref(), Some(SECRET));

        // Bind then drop to get a (very likely) closed port.
        let port = {
            let listener =
                std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
            listener.local_addr().expect("addr").port()
        };
        let settings = AiSettings {
            provider: "compatible".to_string(),
            model: "test-model".to_string(),
            base_url: format!("http://127.0.0.1:{port}/v1"),
            api_key_set: true,
            ..Default::default()
        };
        let mut state = AiSettingsPanelState::new();
        state.test_result = Some("stale".to_string());

        assert!(state.start_connection_test_with_key(&settings, api_key));
        assert!(state.is_connection_test_pending());
        assert_eq!(state.test_result, None, "starting clears the old result");
        // A second start while pending is rejected without spawning.
        assert!(!state.start_connection_test_with_key(&settings, None));

        // Poll (non-blocking) until applied, bounded at 5 s.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if state.poll_connection_test() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "connection test must apply within 5 s"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        assert!(!state.is_connection_test_pending());
        let result = state.test_result.expect("failed result stored");
        assert!(result.starts_with("Failed: "), "result: {result}");
        let lower = result.to_lowercase();
        assert!(
            lower.contains("connect") || lower.contains("transport"),
            "result must name the connect/transport failure: {result}"
        );
        assert!(!result.contains(SECRET), "result must never echo key material");
    }

    // -- panel rendering -------------------------------------------------------

    #[test]
    fn rendering_without_input_changes_nothing() {
        let ctx = Context::default();
        let mut settings = AiSettings::default();
        let mut state = AiSettingsPanelState::new();
        let settings_before = settings.clone();
        let state_before = state.clone();

        let mut changed = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            // Side panel before the central panel in the same frame.
            show_ai_settings_panel(ctx, &mut settings, &mut state);
            egui::CentralPanel::default().show(ctx, |ui| {
                changed = show_ai_settings(ui, &mut settings, &mut state);
            });
        });

        assert!(!changed, "rendering alone must not change settings");
        assert_eq!(settings, settings_before);
        assert_eq!(state, state_before);
    }

    #[test]
    fn rendering_with_validation_problems_changes_nothing() {
        // Errors (blank provider, bad base URL) plus a warning
        // (blank model): the panel now renders the validation labels
        // for these, and rendering them must still be display-only.
        let ctx = Context::default();
        let mut settings = AiSettings {
            provider: "  ".to_string(),
            base_url: "example.com/v1".to_string(),
            model: "".to_string(),
            ..Default::default()
        };
        let mut state = AiSettingsPanelState::new();
        let settings_before = settings.clone();
        let state_before = state.clone();
        assert!(!validate_settings(&settings).is_empty());
        assert!(!settings_warnings(&settings).is_empty());

        let mut changed = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                changed = show_ai_settings(ui, &mut settings, &mut state);
            });
        });

        assert!(!changed, "rendering validation must not change settings");
        assert_eq!(settings, settings_before);
        assert_eq!(state, state_before);
    }

    #[test]
    fn rendering_keychain_error_and_typed_buffer_changes_nothing_without_clicks() {
        // The T1362 status/error labels are display-only, and a typed
        // buffer is retained while typing: rendering alone (no button
        // click) must touch neither settings nor state, and in
        // particular must not store, forget, or clear anything.
        let ctx = Context::default();
        let mut settings = AiSettings {
            api_key_set: true,
            ..Default::default()
        };
        let mut state = AiSettingsPanelState::new();
        state.api_key_buffer = SECRET.to_string();
        state.keychain_error = Some(FAKE_FAILURE.to_string());
        let settings_before = settings.clone();
        let state_before = state.clone();

        let mut changed = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                changed = show_ai_settings(ui, &mut settings, &mut state);
            });
        });

        assert!(!changed, "rendering alone must not change settings");
        assert_eq!(settings, settings_before);
        assert_eq!(
            state, state_before,
            "no click: buffer/error untouched, nothing stored or forgotten"
        );
        assert_eq!(api_key_keychain_status(settings.api_key_set),
                   "API key saved in keychain");
    }

    // -- provider presets -------------------------------------------------------

    #[test]
    fn preset_lookup_trims_case_folds_and_rejects_unknown() {
        for raw in ["openai", " openai ", "OPENAI", "OpenAi"] {
            let preset = preset_by_id(raw).expect("known preset");
            assert_eq!(preset.id, "openai", "lookup {raw:?}");
            assert_eq!(preset.display_name, "OpenAI");
        }
        assert_eq!(preset_by_id("anthropic").map(|p| p.id), Some("anthropic"));
        assert_eq!(preset_by_id("OLLAMA").map(|p| p.id), Some("ollama"));
        assert_eq!(preset_by_id(" Google ").map(|p| p.id), Some("google"));
        assert_eq!(
            preset_by_id("openrouter").map(|p| p.id),
            Some("openrouter")
        );
        assert_eq!(preset_by_id("custom").map(|p| p.id), Some("custom"));
        // `compatible` is the web provider kind of the `custom`
        // choice (ai-models.ts:35,136-146) — the word
        // `settings.provider` itself carries for such endpoints.
        assert_eq!(preset_by_id("compatible").map(|p| p.id), Some("custom"));
        assert_eq!(
            preset_by_id(" Compatible ").map(|p| p.id),
            Some("custom")
        );

        for unknown in ["", "   ", "nope", "open-ai", "gpt-4o"] {
            assert_eq!(preset_by_id(unknown), None, "lookup {unknown:?}");
        }
    }

    #[test]
    fn presets_mirror_web_provider_choices() {
        // Web `AI_PROVIDER_CHOICES` order/values (ai-models.ts:81-147).
        let expected: [(&str, &str, &str, &str, bool); 6] = [
            (
                "ollama",
                "Local model (Ollama)",
                "http://localhost:11434/v1",
                "",
                false,
            ),
            (
                "anthropic",
                "Anthropic",
                "https://api.anthropic.com/v1",
                "claude-sonnet-5-5",
                true,
            ),
            (
                "openai",
                "OpenAI",
                "https://api.openai.com/v1",
                "gpt-4o",
                true,
            ),
            (
                "google",
                "Google",
                "https://generativelanguage.googleapis.com/v1beta/openai",
                "",
                true,
            ),
            (
                "openrouter",
                "OpenRouter",
                "https://openrouter.ai/api/v1",
                "",
                true,
            ),
            (
                "custom",
                "Custom endpoint",
                "http://localhost:1234/v1",
                "local-model",
                false,
            ),
        ];
        assert_eq!(AI_PROVIDER_PRESETS.len(), expected.len());
        for (index, preset) in AI_PROVIDER_PRESETS.iter().enumerate() {
            let (id, display_name, base_url, model, requires_api_key) = expected[index];
            assert_eq!(preset.id, id, "preset {index}");
            assert_eq!(preset.display_name, display_name, "preset {id}");
            assert_eq!(preset.default_base_url, base_url, "preset {id}");
            assert_eq!(preset.default_model, model, "preset {id}");
            assert_eq!(preset.requires_api_key, requires_api_key, "preset {id}");
            assert!(!preset.display_name.is_empty(), "preset {id}");
            // Every shipped preset URL passes validation unchanged.
            assert_eq!(
                validate_base_url(preset.default_base_url),
                Ok(preset.default_base_url.to_string()),
                "preset {id} url must validate"
            );
            // Ids are unique.
            for other in &AI_PROVIDER_PRESETS[index + 1..] {
                assert_ne!(preset.id, other.id, "duplicate preset id");
            }
        }
        // The OpenAI preset is the module default connection.
        let openai = preset_by_id(DEFAULT_PROVIDER).expect("openai preset");
        assert_eq!(openai.default_model, DEFAULT_MODEL);
        assert_eq!(openai.default_base_url, DEFAULT_BASE_URL);
    }

    #[test]
    fn apply_preset_overwrites_connection_but_preserves_api_key_sentinel() {
        // Key set (and remembered): both survive a preset switch.
        let mut settings = AiSettings {
            api_key_set: true,
            remember: true,
            ..Default::default()
        };
        let anthropic = preset_by_id("anthropic").expect("anthropic preset");
        assert!(apply_preset(&mut settings, anthropic));
        assert_eq!(settings.provider, "anthropic");
        assert_eq!(settings.base_url, "https://api.anthropic.com/v1");
        assert_eq!(settings.model, "claude-sonnet-5-5");
        assert!(settings.api_key_set, "apply must never touch api_key_set");
        assert!(settings.remember, "apply must never touch remember");

        // Re-applying the same preset changes nothing, flag intact.
        assert!(!apply_preset(&mut settings, anthropic));
        assert!(settings.api_key_set);

        // Key unset: stays unset — even for the keyless Ollama
        // preset, `requires_api_key: false` must not flip the flag
        // in either direction. Empty default model overwrites.
        let mut settings = AiSettings::default();
        let ollama = preset_by_id("ollama").expect("ollama preset");
        assert!(!ollama.requires_api_key);
        assert!(apply_preset(&mut settings, ollama));
        assert_eq!(settings.provider, "compatible");
        assert_eq!(settings.base_url, "http://localhost:11434/v1");
        assert_eq!(settings.model, "");
        assert!(!settings.api_key_set);
        assert!(!settings.remember);
    }

    #[test]
    fn apply_preset_maps_choice_ids_to_web_provider_kinds() {
        // `settings.provider` vocabulary is the web AIProviderKind
        // (`openai | anthropic | compatible`, ai-models.ts:8); the
        // ollama/google/openrouter/custom choices are all
        // `provider: "compatible"` there (:86,118,129,140).
        let table = [
            ("openai", "openai"),
            ("anthropic", "anthropic"),
            ("ollama", "compatible"),
            ("google", "compatible"),
            ("openrouter", "compatible"),
            ("custom", "compatible"),
        ];
        for (id, kind) in table {
            let mut settings = AiSettings {
                api_key_set: true,
                ..Default::default()
            };
            let preset = preset_by_id(id).expect("known preset");
            apply_preset(&mut settings, preset);
            assert_eq!(settings.provider, kind, "preset {id}");
            assert_eq!(settings.base_url, preset.default_base_url, "preset {id}");
            assert_eq!(settings.model, preset.default_model, "preset {id}");
            assert!(settings.api_key_set, "preset {id} must preserve the flag");
        }
    }

    #[test]
    fn apply_preset_by_id_and_invalid_preset_are_safe() {
        let mut settings = AiSettings {
            api_key_set: true,
            ..Default::default()
        };
        let before = settings.clone();
        assert!(!apply_preset_by_id(&mut settings, "nope"));
        assert_eq!(settings, before);

        assert!(apply_preset_by_id(&mut settings, " OpenRouter "));
        assert_eq!(settings.provider, "compatible");
        assert_eq!(settings.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(settings.model, "");
        assert!(settings.api_key_set);

        // A hand-made preset whose URL fails validation applies
        // nothing at all (no partial provider/model overwrite).
        let bogus = AiProviderPreset {
            id: "bogus",
            display_name: "Bogus",
            default_base_url: "ftp://example.com/v1",
            default_model: "m",
            requires_api_key: false,
        };
        let before = settings.clone();
        assert!(!apply_preset(&mut settings, &bogus));
        assert_eq!(settings, before);

        // The method form agrees with the free function.
        let mut other = AiSettings::default();
        assert!(other.apply_preset(preset_by_id("custom").expect("custom preset")));
        assert_eq!(other.provider, "compatible");
        assert_eq!(other.base_url, "http://localhost:1234/v1");
        assert_eq!(other.model, "local-model");
        assert!(!other.api_key_set);
    }

    // -- base-URL validation ------------------------------------------------------

    #[test]
    fn validate_base_url_accepts_and_normalizes() {
        let valid: [(&str, &str); 9] = [
            ("https://api.openai.com/v1", "https://api.openai.com/v1"),
            ("http://localhost:11434/v1", "http://localhost:11434/v1"),
            ("http://localhost:1234/v1", "http://localhost:1234/v1"),
            (
                "http://127.0.0.1:11434/v1",
                "http://127.0.0.1:11434/v1",
            ),
            ("http://[::1]:11434/v1", "http://[::1]:11434/v1"),
            // Trailing slashes are stripped.
            ("https://example.com/v1/", "https://example.com/v1"),
            ("https://example.com/v1///", "https://example.com/v1"),
            ("https://example.com/", "https://example.com"),
            // Surrounding whitespace is trimmed; scheme lowercased.
            ("  https://example.com/v1  ", "https://example.com/v1"),
        ];
        for (input, expected) in valid {
            assert_eq!(
                validate_base_url(input),
                Ok(expected.to_string()),
                "input {input:?}"
            );
        }
        assert_eq!(
            validate_base_url("HTTPS://example.com/v1"),
            Ok("https://example.com/v1".to_string())
        );
    }

    #[test]
    fn validate_base_url_rejects_with_static_errors() {
        let tab_url = format!(
            "https://exam{}ple.com/v1",
            char::from_u32(9).expect("tab char")
        );
        let invalid: [(&str, &str); 10] = [
            ("", BASE_URL_EMPTY_ERROR),
            ("   ", BASE_URL_EMPTY_ERROR),
            ("api.openai.com/v1", BASE_URL_INVALID_SCHEME_ERROR),
            ("//example.com/v1", BASE_URL_INVALID_SCHEME_ERROR),
            ("ftp://example.com/v1", BASE_URL_INVALID_SCHEME_ERROR),
            (
                "https://exa mple.com/v1",
                BASE_URL_INVALID_CHARS_ERROR,
            ),
            (
                "https://example.com/v 1",
                BASE_URL_INVALID_CHARS_ERROR,
            ),
            ("https://", BASE_URL_MISSING_HOST_ERROR),
            ("https:///v1", BASE_URL_MISSING_HOST_ERROR),
            ("http://:11434/v1", BASE_URL_MISSING_HOST_ERROR),
        ];
        for (input, error) in invalid {
            assert_eq!(
                validate_base_url(input),
                Err(error.to_string()),
                "input {input:?}"
            );
        }
        // Interior tab (control/whitespace) is rejected too.
        assert_eq!(
            validate_base_url(&tab_url),
            Err(BASE_URL_INVALID_CHARS_ERROR.to_string())
        );
    }

    #[test]
    fn sanitize_base_url_normalizes_in_place_and_preserves_on_error() {
        let mut settings = AiSettings {
            api_key_set: true,
            base_url: "  https://example.com/v1/ ".to_string(),
            ..Default::default()
        };
        assert_eq!(
            settings.sanitize_base_url(),
            Ok("https://example.com/v1".to_string())
        );
        assert_eq!(settings.base_url, "https://example.com/v1");
        assert!(settings.api_key_set, "sanitize must not touch the flag");

        settings.base_url = "example.com/v1".to_string();
        assert_eq!(
            settings.sanitize_base_url(),
            Err(BASE_URL_INVALID_SCHEME_ERROR.to_string())
        );
        assert_eq!(
            settings.base_url, "example.com/v1",
            "failed sanitize leaves the field untouched"
        );
        assert!(settings.api_key_set);
    }

    // -- aggregate validation ---------------------------------------------------

    #[test]
    fn validate_settings_valid_default_openai_has_no_errors_but_api_key_warning() {
        let settings = AiSettings::default();
        assert_eq!(validate_settings(&settings), Vec::<String>::new());
        assert!(is_ready_to_connect(&settings), "warnings must not block");
        // The default base URL is `https://` non-loopback: the API-key
        // warning is joined by the transport warning (no TLS backend
        // yet — see `settings_warnings_transport_table`).
        assert_eq!(
            settings_warnings(&settings),
            vec![
                API_KEY_REQUIRED_WARNING.to_string(),
                HTTPS_REQUIRES_TLS_WARNING.to_string(),
            ]
        );
        assert_eq!(API_KEY_REQUIRED_WARNING, "API key is not set, but this provider requires one");
        assert_eq!(MODEL_REQUIRED_WARNING, "Model is not set");
        // Method forms agree with the free functions.
        assert_eq!(settings.validate_settings(), validate_settings(&settings));
        assert_eq!(settings.settings_warnings(), settings_warnings(&settings));
        assert_eq!(settings.is_ready_to_connect(), is_ready_to_connect(&settings));

        // With a key set the API-key warning goes, but the `https://`
        // transport warning remains (it is not key-dependent).
        let mut with_key = settings.clone();
        with_key.api_key_set = true;
        assert!(validate_settings(&with_key).is_empty());
        assert_eq!(
            settings_warnings(&with_key),
            vec![HTTPS_REQUIRES_TLS_WARNING.to_string()]
        );
        assert!(is_ready_to_connect(&with_key));
    }

    #[test]
    fn validate_settings_blank_provider_is_the_only_error() {
        for blank in ["", "   ", "\t"] {
            let settings = AiSettings {
                provider: blank.to_string(),
                api_key_set: true, // isolate the provider check
                ..Default::default()
            };
            assert_eq!(
                validate_settings(&settings),
                vec![PROVIDER_REQUIRED_ERROR.to_string()],
                "provider {blank:?}"
            );
            assert_eq!(PROVIDER_REQUIRED_ERROR, "Provider is required");
            assert!(!is_ready_to_connect(&settings));
            // No preset resolves for a blank provider and the model
            // is set, so the only warning is the transport one for
            // the default (valid, `https://`) base URL.
            assert_eq!(
                settings_warnings(&settings),
                vec![HTTPS_REQUIRES_TLS_WARNING.to_string()],
                "provider {blank:?}"
            );
        }
    }

    #[test]
    fn validate_settings_bad_base_url_maps_validate_error_verbatim() {
        let cases: [(&str, &str); 4] = [
            ("", BASE_URL_EMPTY_ERROR),
            ("   ", BASE_URL_EMPTY_ERROR),
            ("example.com/v1", BASE_URL_INVALID_SCHEME_ERROR),
            ("ftp://example.com/v1", BASE_URL_INVALID_SCHEME_ERROR),
        ];
        for (url, expected) in cases {
            let settings = AiSettings {
                base_url: url.to_string(),
                api_key_set: true, // isolate the URL check
                ..Default::default()
            };
            assert_eq!(
                validate_settings(&settings),
                vec![expected.to_string()],
                "url {url:?}"
            );
            assert!(!is_ready_to_connect(&settings), "url {url:?}");
        }
    }

    #[test]
    fn validate_settings_combines_provider_and_base_url_errors_in_stable_order() {
        let settings = AiSettings {
            provider: "  ".to_string(),
            base_url: "example.com/v1".to_string(), // no scheme
            model: "".to_string(),
            ..Default::default()
        };
        assert_eq!(
            validate_settings(&settings),
            vec![
                PROVIDER_REQUIRED_ERROR.to_string(),
                BASE_URL_INVALID_SCHEME_ERROR.to_string(),
            ]
        );
        assert!(!is_ready_to_connect(&settings));
        // Warnings are independent of the errors above: blank model
        // still warns, and a blank provider resolves no preset, so
        // no API-key warning is added on top.
        assert_eq!(
            settings_warnings(&settings),
            vec![MODEL_REQUIRED_WARNING.to_string()]
        );
    }

    #[test]
    fn settings_warnings_are_not_suppressed_by_base_url_errors() {
        // OpenAI (unambiguous preset), bad scheme, blank model, no
        // key: the error blocks readiness, but both warnings are
        // still reported alongside it.
        let settings = AiSettings {
            base_url: "ftp://example.com/v1".to_string(),
            model: "  ".to_string(),
            ..Default::default()
        };
        assert_eq!(
            validate_settings(&settings),
            vec![BASE_URL_INVALID_SCHEME_ERROR.to_string()]
        );
        assert_eq!(
            settings_warnings(&settings),
            vec![
                MODEL_REQUIRED_WARNING.to_string(),
                API_KEY_REQUIRED_WARNING.to_string(),
            ]
        );
        assert!(!is_ready_to_connect(&settings));
    }

    #[test]
    fn blank_model_is_a_warning_not_an_error_even_for_empty_default_presets() {
        // The Ollama preset ships `default_model: ""`: applying it
        // leaves the model blank (user picks/types one) and needs
        // no key — warning for the model only, still ready.
        let mut settings = AiSettings::default();
        assert!(apply_preset_by_id(&mut settings, "ollama"));
        assert_eq!(settings.provider, "compatible");
        assert_eq!(settings.model, "");
        assert!(!settings.api_key_set);
        assert!(validate_settings(&settings).is_empty());
        assert_eq!(
            settings_warnings(&settings),
            vec![MODEL_REQUIRED_WARNING.to_string()]
        );
        assert!(is_ready_to_connect(&settings), "warnings do not block");

        // Every provider: blank model warns, never errors (key set
        // to isolate the model check from the API-key warning).
        // The hosted `https://` presets additionally carry the
        // transport warning; the loopback-`http://` presets do not.
        for preset in AI_PROVIDER_PRESETS {
            let settings = AiSettings {
                provider: preset.id.to_string(),
                base_url: preset.default_base_url.to_string(),
                model: " ".to_string(),
                api_key_set: true,
                ..Default::default()
            };
            assert!(validate_settings(&settings).is_empty(), "preset {}", preset.id);
            let mut expected = vec![MODEL_REQUIRED_WARNING.to_string()];
            if preset.default_base_url.starts_with("https://") {
                expected.push(HTTPS_REQUIRES_TLS_WARNING.to_string());
            }
            assert_eq!(
                settings_warnings(&settings),
                expected,
                "preset {}",
                preset.id
            );
            assert!(is_ready_to_connect(&settings), "preset {}", preset.id);
        }
    }

    #[test]
    fn api_key_warning_follows_the_preset_requires_api_key_matrix() {
        for preset in AI_PROVIDER_PRESETS {
            // Direct form: provider is the preset choice id itself.
            let mut settings = AiSettings {
                provider: preset.id.to_string(),
                base_url: preset.default_base_url.to_string(),
                model: "some-model".to_string(),
                api_key_set: false,
                ..Default::default()
            };
            // Expected warnings: the API-key warning (iff the preset
            // requires a key and none is set), then the transport
            // warning for the preset's `https://` base URL (the
            // loopback-`http://` presets — ollama/custom — have none).
            let mut expected: Vec<String> = Vec::new();
            if preset.requires_api_key {
                expected.push(API_KEY_REQUIRED_WARNING.to_string());
            }
            if preset.default_base_url.starts_with("https://") {
                expected.push(HTTPS_REQUIRES_TLS_WARNING.to_string());
            }
            assert_eq!(
                settings_warnings(&settings),
                expected,
                "preset {}",
                preset.id
            );
            assert!(validate_settings(&settings).is_empty(), "preset {}", preset.id);
            assert!(is_ready_to_connect(&settings), "preset {}", preset.id);

            // With a key set, no preset ever warns about the key
            // (the `https://` transport warning still applies).
            settings.api_key_set = true;
            let mut expected_with_key: Vec<String> = Vec::new();
            if preset.default_base_url.starts_with("https://") {
                expected_with_key.push(HTTPS_REQUIRES_TLS_WARNING.to_string());
            }
            assert_eq!(
                settings_warnings(&settings),
                expected_with_key,
                "preset {}",
                preset.id
            );

            // Applied form: `provider` may have been mapped to
            // "compatible"; the preset is recovered from the base
            // URL, so the matrix still tracks `requires_api_key`
            // (google/openrouter applied presets included).
            let mut applied = AiSettings::default();
            // Not asserted: applying the openai preset to default
            // settings legitimately returns false (nothing changes).
            apply_preset_by_id(&mut applied, preset.id);
            applied.model = "some-model".to_string();
            applied.api_key_set = false;
            // Same expectation as the direct form (transport warning
            // included), now against the applied base URL.
            let mut expected_applied: Vec<String> = Vec::new();
            if preset.requires_api_key {
                expected_applied.push(API_KEY_REQUIRED_WARNING.to_string());
            }
            if preset.default_base_url.starts_with("https://") {
                expected_applied.push(HTTPS_REQUIRES_TLS_WARNING.to_string());
            }
            assert_eq!(
                settings_warnings(&applied),
                expected_applied,
                "applied preset {}",
                preset.id
            );
        }

        // The headline case from the spec: Ollama needs no key.
        let ollama = AiSettings {
            provider: "ollama".to_string(),
            base_url: "http://localhost:11434/v1".to_string(),
            model: "llama3".to_string(),
            ..Default::default()
        };
        assert!(!ollama.api_key_set);
        assert!(settings_warnings(&ollama).is_empty());
    }

    #[test]
    fn api_key_warning_absent_for_unknown_provider_and_custom_compatible() {
        // Unknown provider: nothing in the preset table says a key
        // is required, and an unknown-but-non-blank provider is not
        // an error either. (The base URL is still the default
        // `https://` one, so the transport warning applies.)
        let settings = AiSettings {
            provider: "my-local-endpoint".to_string(),
            model: "m".to_string(),
            api_key_set: false,
            ..Default::default()
        };
        assert!(validate_settings(&settings).is_empty());
        assert_eq!(
            settings_warnings(&settings),
            vec![HTTPS_REQUIRES_TLS_WARNING.to_string()]
        );
        assert!(is_ready_to_connect(&settings));

        // Literal "compatible" at the custom preset's URL resolves
        // to the keyless custom preset.
        let settings = AiSettings {
            provider: "compatible".to_string(),
            base_url: "http://localhost:1234/v1".to_string(),
            model: "local-model".to_string(),
            api_key_set: false,
            ..Default::default()
        };
        assert!(settings_warnings(&settings).is_empty());
    }

    #[test]
    fn settings_warnings_transport_table() {
        // Warning texts are exactly the transport's refusal
        // messages (pinned via the `ai_http` constants), so the
        // panel warns with the error the send would produce.
        assert_eq!(
            HTTPS_REQUIRES_TLS_WARNING,
            crate::ai_http::HTTPS_REQUIRES_TLS_MESSAGE
        );
        assert_eq!(
            NON_LOOPBACK_HTTP_WARNING,
            crate::ai_http::NON_LOOPBACK_HTTP_MESSAGE
        );
        assert!(HTTPS_REQUIRES_TLS_WARNING.contains("TLS"));
        // The `https://` warning is a capability failure, never a
        // cleartext/insecurity claim about `https` itself.
        assert!(!HTTPS_REQUIRES_TLS_WARNING.contains("cleartext"));
        assert!(NON_LOOPBACK_HTTP_WARNING.contains("loopback"));
        assert!(NON_LOOPBACK_HTTP_WARNING.contains("cleartext"));

        // Provider `compatible` + a set model isolate the transport
        // warning: `compatible` off-preset-URL resolves to the
        // keyless custom preset (no API-key warning), and a model is
        // always set here. `api_key_set` is varied to pin that the
        // transport warnings are key-independent (both transport
        // gates fire before/regardless of any key being sent). The
        // one exception is the OpenAI row: its URL is the `openai`
        // preset's own, so `preset_for_settings` recovers that
        // key-requiring preset for `compatible` too — with no key
        // set it carries the API-key warning (before the transport
        // warning) in addition to the TLS warning. That row's third
        // element flags exactly that; every other row is `false`
        // (off-preset → keyless custom, or a keyless preset URL).
        let https = HTTPS_REQUIRES_TLS_WARNING.to_string();
        let non_loopback = NON_LOOPBACK_HTTP_WARNING.to_string();
        // (base_url, transport warning, API-key warning when unset)
        let cases: [(&str, Option<String>, bool); 22] = [
            // https: any host (loopback included) — TLS backend absent.
            // On-preset (openai) URL: API-key warning too when unset.
            ("https://api.openai.com/v1", Some(https.clone()), true),
            ("https://example.com/v1", Some(https.clone()), false),
            ("https://127.0.0.1:1234/v1", Some(https.clone()), false),
            ("https://localhost:1234/v1", Some(https.clone()), false),
            ("https://[::1]:1234/v1", Some(https.clone()), false),
            ("HTTPS://EXAMPLE.COM/v1", Some(https.clone()), false),
            // http to a non-loopback host: cleartext guard refuses.
            ("http://example.com/v1", Some(non_loopback.clone()), false),
            ("http://api.example.com/v1", Some(non_loopback.clone()), false),
            ("http://192.168.1.10:1234/v1", Some(non_loopback.clone()), false),
            ("http://10.0.0.1/v1", Some(non_loopback.clone()), false),
            ("http://8.8.8.8/v1", Some(non_loopback.clone()), false),
            ("http://localhost.evil.com/v1", Some(non_loopback.clone()), false),
            ("http://[2606:4700:4700::1111]/v1", Some(non_loopback.clone()), false),
            ("http://127.1/v1", Some(non_loopback.clone()), false),
            // http to a canonical loopback host: servable, no warning.
            ("http://127.0.0.1:11434/v1", None, false),
            ("http://127.0.0.2:11434/v1", None, false),
            ("http://localhost:11434/v1", None, false),
            ("http://LOCALHOST.:1234/v1", None, false),
            ("http://api.localhost:9999/v1", None, false),
            ("http://[::1]:11434/v1", None, false),
            ("http://[0:0:0:0:0:0:0:1]/v1", None, false),
            // Invalid base URLs: no transport warning (the blocking
            // `validate_settings` error covers them; nothing echoes).
            ("ftp://example.com/v1", None, false),
            // (the invalid-with-space case is pinned separately below)
        ];
        for (base_url, expected, api_key_warning_when_unset) in &cases {
            for api_key_set in [false, true] {
                let settings = AiSettings {
                    provider: "compatible".to_string(),
                    model: "some-model".to_string(),
                    base_url: base_url.to_string(),
                    api_key_set,
                    ..Default::default()
                };
                // API-key warning first (model is always set here),
                // then the transport warning — the order documented
                // on `settings_warnings`. Only the on-preset OpenAI
                // row ever prefixes the key warning (when unset);
                // the transport warning itself is key-independent.
                let mut expected_warnings: Vec<String> = Vec::new();
                if !api_key_set && *api_key_warning_when_unset {
                    expected_warnings.push(API_KEY_REQUIRED_WARNING.to_string());
                }
                if let Some(warning) = expected {
                    expected_warnings.push(warning.clone());
                }
                assert_eq!(
                    settings_warnings(&settings),
                    expected_warnings,
                    "base_url {base_url:?} api_key_set {api_key_set}"
                );
                // Warnings never block readiness on their own: a
                // warning-only case is still ready; an invalid-URL
                // case is not (its error blocks).
                if validate_base_url(base_url).is_ok() {
                    assert!(
                        is_ready_to_connect(&settings),
                        "base_url {base_url:?} must stay ready (warnings only)"
                    );
                } else {
                    assert!(
                        !is_ready_to_connect(&settings),
                        "base_url {base_url:?} must be blocked by its error"
                    );
                }
            }
        }

        // Hostile/invalid input: no transport warning, no echo.
        let settings = AiSettings {
            provider: "compatible".to_string(),
            model: "some-model".to_string(),
            base_url: "https://exa mple.com/v1".to_string(),
            api_key_set: true,
            ..Default::default()
        };
        assert!(settings_warnings(&settings).is_empty());
        assert!(
            !settings_warnings(&settings).join("\n").contains("exa mple"),
            "warnings must be fixed strings"
        );

        // Ordering: model, then API key, then transport.
        let settings = AiSettings {
            provider: "openai".to_string(),
            model: "  ".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key_set: false,
            ..Default::default()
        };
        assert_eq!(
            settings_warnings(&settings),
            vec![
                MODEL_REQUIRED_WARNING.to_string(),
                API_KEY_REQUIRED_WARNING.to_string(),
                HTTPS_REQUIRES_TLS_WARNING.to_string(),
            ]
        );
        let settings = AiSettings {
            provider: "openai".to_string(),
            model: "".to_string(),
            base_url: "http://example.com/v1".to_string(),
            api_key_set: false,
            ..Default::default()
        };
        assert_eq!(
            settings_warnings(&settings),
            vec![
                MODEL_REQUIRED_WARNING.to_string(),
                API_KEY_REQUIRED_WARNING.to_string(),
                NON_LOOPBACK_HTTP_WARNING.to_string(),
            ]
        );
    }

    #[test]
    fn remember_flag_is_a_no_op_for_validation() {
        let bad_url = AiSettings {
            base_url: "".to_string(),
            model: "".to_string(),
            ..Default::default()
        };
        let blank_provider = AiSettings {
            provider: "".to_string(),
            ..Default::default()
        };
        let cases = [AiSettings::default(), bad_url, blank_provider];
        for case in cases {
            let mut remembered = case.clone();
            remembered.remember = true;
            let mut forgotten = case.clone();
            forgotten.remember = false;
            assert_eq!(
                validate_settings(&remembered),
                validate_settings(&forgotten),
                "remember must not change errors: {case:?}"
            );
            assert_eq!(
                settings_warnings(&remembered),
                settings_warnings(&forgotten),
                "remember must not change warnings: {case:?}"
            );
            assert_eq!(
                is_ready_to_connect(&remembered),
                is_ready_to_connect(&forgotten),
                "remember must not change readiness: {case:?}"
            );
        }
    }

    #[test]
    fn validate_settings_errors_are_stable_and_never_echo_input() {
        // The mapped base-URL error is the fixed validate_base_url
        // string, never derived from the (here hostile) input.
        let settings = AiSettings {
            base_url: "https://exa mple.com/v1".to_string(),
            ..Default::default()
        };
        let errors = validate_settings(&settings);
        assert_eq!(errors, vec![BASE_URL_INVALID_CHARS_ERROR.to_string()]);
        assert!(!errors[0].contains("exa mple"), "error must be a fixed string");
        assert!(!errors[0].contains(SECRET));
    }

    // -- validation summary ---------------------------------------------------

    #[test]
    fn validation_summary_is_empty_when_there_are_no_errors_or_warnings() {
        // A fully-specified loopback-`http://` connection with a key
        // set: no errors, no warnings. (The default `https://`
        // connection now always carries the transport warning — see
        // `validate_settings_valid_default_openai_…` — so it can no
        // longer serve as the empty-summary case.)
        let settings = AiSettings {
            provider: "compatible".to_string(),
            model: "local-model".to_string(),
            base_url: "http://localhost:1234/v1".to_string(),
            api_key_set: true,
            ..Default::default()
        };
        assert_eq!(validation_summary(&settings), "");
        assert_eq!(settings.validation_summary(), "");

        // A keyless, fully-specified local connection is clean too.
        let mut ollama = AiSettings::default();
        assert!(apply_preset_by_id(&mut ollama, "ollama"));
        ollama.model = "llama3".to_string();
        assert_eq!(validation_summary(&ollama), "");
    }

    #[test]
    fn validation_summary_joins_errors_then_warnings_one_per_line() {
        // Warnings only: the default (keyless OpenAI) connection —
        // API-key warning, then the `https://` transport warning.
        let settings = AiSettings::default();
        assert_eq!(
            validation_summary(&settings),
            format!(
                "{}\n{}",
                API_KEY_REQUIRED_WARNING, HTTPS_REQUIRES_TLS_WARNING
            )
        );
        assert_eq!(settings.validation_summary(), validation_summary(&settings));

        // Errors and warnings together: errors first (provider, then
        // base URL — the `validate_settings` order), then the warning
        // (blank model). A blank provider resolves no preset, so there
        // is no API-key warning on top.
        let settings = AiSettings {
            provider: "  ".to_string(),
            base_url: "example.com/v1".to_string(), // no scheme
            model: "".to_string(),
            ..Default::default()
        };
        let expected = format!(
            "{}\n{}\n{}",
            PROVIDER_REQUIRED_ERROR, BASE_URL_INVALID_SCHEME_ERROR, MODEL_REQUIRED_WARNING
        );
        assert_eq!(validation_summary(&settings), expected);
        assert_eq!(
            validation_summary(&settings),
            "Provider is required\nBase URL must start with http:// or https://\nModel is not set"
        );
        assert_eq!(settings.validation_summary(), expected);

        // The summary is exactly the two lists joined: errors before
        // warnings, each on its own line, nothing else added.
        let joined = validate_settings(&settings)
            .into_iter()
            .chain(settings_warnings(&settings))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(validation_summary(&settings), joined);
    }

    #[test]
    fn validation_summary_never_echoes_input() {
        // OpenAI + hostile base URL + no key: the fixed error string
        // plus the API-key warning, and no trace of the typed URL.
        let settings = AiSettings {
            base_url: "https://exa mple.com/v1".to_string(),
            ..Default::default()
        };
        let summary = validation_summary(&settings);
        assert_eq!(
            summary,
            format!(
                "{}\n{}",
                BASE_URL_INVALID_CHARS_ERROR, API_KEY_REQUIRED_WARNING
            )
        );
        assert!(!summary.contains("exa mple"), "summary: {summary}");
        assert!(!summary.contains(SECRET));
    }
}
