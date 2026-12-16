//! Std-only HTTP AI backend (Phase 1, non-streaming): one POST → one
//! parsed text → one [`AiChunk::Text`] + [`AiChunk::Done`].
//!
//! Wire shapes mirror the web BYOK path dissected in
//! `ci-logs/AI-HTTP-BACKEND-DESIGN.md` §2: OpenAI-compatible endpoints
//! (`OpenAi`/`Compatible`) POST `{base}/chat/completions` with
//! `max_completion_tokens: 4096`; Anthropic POSTs `{base}/messages`
//! with `max_tokens: 4096`, `x-api-key` + `anthropic-version:
//! 2023-06-01` headers, and text-block message content. There is no
//! `stream` field in the non-streaming builders, no `tools` there
//! either (the opt-in [`build_openai_request_with_tools`] /
//! [`build_anthropic_request_with_tools`] builders are the sole
//! tools producers this wave — see their docs), and no `system`
//! prompt here: the
//! native [`ChatMsg`] history has no system/tool roles (the design's
//! §2.3 "native scope reduction"), so the Anthropic top-level
//! `system` field — extracted from a system message on the web —
//! is vacuous in Phase 1 and never emitted.
//!
//! Pure SSE streaming helpers ([`build_openai_request_streaming`],
//! [`SseParser`], [`parse_sse_openai_events`] /
//! [`parse_sse_events`], [`parse_openai_tool_call_delta`] /
//! [`parse_anthropic_tool_delta`]) are
//! provided for a future streaming transport; they are not wired
//! into `stream_reply`, which still sends the non-streaming request
//! and parses one whole response.
//!
//! Transport limits (v1, honest by construction):
//!
//! - **Plain `http://` only.** This module adds no dependency (no
//!   `Cargo.toml` change): `std` has no TLS, so an `https://` base
//!   URL fails immediately with
//!   `Transport("https requires TLS backend (ureq follow-up)")`
//!   instead of pretending to send anything. In practice that
//!   means the hosted presets (OpenAI, Anthropic, Google,
//!   OpenRouter — all `https://`) do not work yet; loopback
//!   `http://` endpoints (Ollama on `:11434`, custom local servers
//!   like LM Studio on `:1234`) do. A `ureq`+rustls follow-up is
//!   the designed path to real `https` (design §6). Plain `http://`
//!   to a non-loopback host (`127.0.0.1` / `localhost` / `::1` only)
//!   is refused before dialing with
//!   [`NON_LOOPBACK_HTTP_MESSAGE`]: the key would otherwise travel
//!   in cleartext to a remote host.
//! - **Chunked transfer coding is supported.** A response with
//!   `Transfer-Encoding: chunked` (Ollama on loopback replies
//!   this way) is accumulated until its terminating `0` chunk
//!   and trailers, then decoded by [`decode_chunked_body`] under
//!   the same 16 MiB cap as the other body paths. Chunk framing
//!   is strict `CRLF` (a bare `LF` is rejected); chunk
//!   extensions are ignored and trailers are skipped.
//! - No redirects are followed (a 3xx is a non-2xx error, so a key
//!   can never be steered to another host), no retries (the web's
//!   429/5xx backoff is a later phase), and the request is a single
//!   HTTP/1.1 POST over `TcpStream` with `Connection: close` and
//!   bounded connect/write/read timeouts.
//!
//! Provider coverage follows the `ai_settings` presets
//! (`AI_PROVIDER_PRESETS`, T782): `openai` → [`AiProviderKind::OpenAi`],
//! `anthropic` → [`AiProviderKind::Anthropic`], and
//! `ollama`/`google`/`openrouter`/`custom`/`compatible` →
//! [`AiProviderKind::Compatible`] (OpenAI wire format), via
//! [`AiProviderKind::from_preset_id`]/[`AiProviderKind::from_provider_str`].
//!
//! Key handling: the raw key lives only in
//! [`HttpAiBackend::api_key`] for the backend's lifetime (fetched by
//! the integrator from the keychain — never stored in
//! `AiSettings`/`ChatState`, which hold only the `api_key_set`
//! bool). Its `Debug` impl is redacted, as is
//! [`HttpRequestParts`]'s (sensitive header values show as
//! `"•••"`), and error strings never echo headers, keys, or
//! userinfo: a provider error detail is scrubbed of the
//! configured key material (see `scrub_provider_error_detail`)
//! before it is truncated and surfaced. Keys containing CR/LF are
//! rejected rather than sent (header injection must never happen).
//!
//! Integrator wiring (`app.rs` owns construction; this call is
//! blocking, so run it on a worker thread and forward chunks, per
//! design §3 — never on the egui thread):
//!
//! ```ignore
//! // key fetched from the OS keychain at send time (never from
//! // `AiSettings`, which stores only `api_key_set`):
//! let backend = ai_http::HttpAiBackend::from_settings(&settings, keychain_key);
//! // on a std::thread worker + mpsc drain, or directly in tests:
//! chat.send_with_backend(&backend)?;
//! ```

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::ai_chat::{AiBackend, AiChunk, AiError, ChatMsg, ChatRole};
use crate::ai_settings::AiSettings;

/// Fixed output-token cap sent on every request, mirroring the web
/// BYOK path (`maxTokens: 4096`, design §1.1.5).
pub const MAX_TOKENS: u32 = 4096;

/// Anthropic API version header value (design §2.2).
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Character cap for provider error messages surfaced in
/// [`AiError::Transport`] (task/design: truncate at 200 chars).
pub const ERROR_MESSAGE_MAX_CHARS: usize = 200;

/// Exact honest-error message when the base URL is `https://`:
/// std-only HTTP cannot do TLS (design §6).
pub const HTTPS_REQUIRES_TLS_MESSAGE: &str = "https requires TLS backend (ureq follow-up)";

/// Exact honest-error message when an `http://` base URL names a
/// non-loopback host: the API key would travel in cleartext, so
/// the transport refuses before dialing (the web BYOK path likewise
/// restricts `http` to loopback). `https://` keeps the typed
/// TLS error above unchanged.
pub const NON_LOOPBACK_HTTP_MESSAGE: &str = "http:// base URL must use a loopback host \
    (127.0.0.1, localhost, or ::1): refusing to send the API key \
    in cleartext over http to a non-loopback host";

/// Connect timeout for the TCP dial.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Socket write timeout.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Socket read timeout (a local model can be slow to first byte).
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Hard cap on a response body we will buffer (16 MiB).
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Provider kind (ai_settings preset mapping)
// ---------------------------------------------------------------------------

/// Which wire format a configured provider speaks: `openai` →
/// [`Self::OpenAi`], `anthropic` → [`Self::Anthropic`], everything
/// else in the preset table (`ollama`, `google`, `openrouter`,
/// `custom`, and the literal `compatible` provider string) →
/// [`Self::Compatible`]. Mirrors `provider_kind_for_preset_id` in
/// `ai_settings.rs` (T782; web `AIProviderKind` vocabulary).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AiProviderKind {
    OpenAi,
    Anthropic,
    Compatible,
}

impl AiProviderKind {
    /// Map a preset choice id (`"openai"`, `"anthropic"`, `"ollama"`,
    /// `"google"`, `"openrouter"`, `"custom"`) — trimmed and
    /// ASCII-case-folded — to its kind. Unknown ids fall back to
    /// [`Self::Compatible`] (the OpenAI wire format is the web's
    /// fallback for every non-Anthropic endpoint).
    pub fn from_preset_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "openai" => Self::OpenAi,
            "anthropic" => Self::Anthropic,
            _ => Self::Compatible,
        }
    }

    /// Map an `AiSettings::provider` string to its kind. After
    /// `apply_preset` that string is already the web kind
    /// vocabulary (`"openai" | "anthropic" | "compatible"`), but a
    /// hand-typed preset id (`"ollama"`, …) maps the same way.
    pub fn from_provider_str(provider: &str) -> Self {
        Self::from_preset_id(provider)
    }

    /// Map an `ai_settings` preset struct to its kind.
    pub fn from_preset(preset: &crate::ai_settings::AiProviderPreset) -> Self {
        Self::from_preset_id(preset.id)
    }

    /// The `AiSettings::provider` vocabulary string for this kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Compatible => "compatible",
        }
    }
}

// ---------------------------------------------------------------------------
// Pure request builders
// ---------------------------------------------------------------------------

/// Placeholder shown by [`HttpRequestParts`]'s manual `Debug` for
/// a non-empty sensitive header value (see
/// [`headers_for_debug`]).
const DEBUG_REDACTED_HEADER_VALUE: &str = "•••";

/// Log-safe copy of `headers` for [`HttpRequestParts`]'s `Debug`:
/// header names, order, and non-sensitive values stay visible,
/// while a non-empty sensitive value (`authorization` /
/// `x-api-key` / `api-key`, see `is_sensitive_header_name`) is
/// replaced with exactly `"•••"`. An empty sensitive value stays
/// `""` (no material to hide), mirroring
/// [`redacted_headers_for_log`].
fn headers_for_debug(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            let value = if is_sensitive_header_name(name) && !value.is_empty() {
                DEBUG_REDACTED_HEADER_VALUE.to_string()
            } else {
                value.clone()
            };
            (name.clone(), value)
        })
        .collect()
}

/// One fully-built HTTP request: target URL, ordered headers, and
/// the JSON body text. Pure data — building it performs no I/O.
///
/// The manual `Debug` impl keeps the structure (URL, header
/// names/order, body) visible but replaces every non-empty
/// sensitive header value with `"•••"`, so builder output can
/// never leak `Authorization` / `x-api-key` material into a log
/// line (see [`headers_for_debug`]).
#[derive(Clone, PartialEq, Eq)]
pub struct HttpRequestParts {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl fmt::Debug for HttpRequestParts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpRequestParts")
            .field("url", &self.url)
            .field("headers", &headers_for_debug(&self.headers))
            .field("body", &self.body)
            .finish()
    }
}

/// Join `base` (trailing `/` stripped, surrounding whitespace
/// trimmed) with a wire path suffix (`/chat/completions` or
/// `/messages`).
fn endpoint_url(base: &str, suffix: &str) -> String {
    format!("{}{suffix}", base.trim().trim_end_matches('/'))
}

/// Normalize an optional API key for header use: trimmed, `None`
/// when missing/blank, and `None` when it contains CR/LF (a key
/// must never be able to inject headers; `stream_reply` rejects
/// such keys outright, builders simply omit the header).
fn usable_key(key: Option<&str>) -> Option<&str> {
    let key = key?.trim();
    if key.is_empty() || key.contains(|c| c == '\r' || c == '\n') {
        None
    } else {
        Some(key)
    }
}

/// History messages eligible for provider input: [`ChatRole::Error`]
/// rows are local-only notices, never model output, so they are
/// skipped (mirroring `run_reply`'s snapshot rule). Roles map via
/// [`ChatRole::as_str`] (`"user"` / `"assistant"`).
fn wire_messages<'a>(messages: &'a [ChatMsg]) -> impl Iterator<Item = &'a ChatMsg> + 'a {
    messages.iter().filter(|m| m.role != ChatRole::Error)
}

/// Build an OpenAI-wire request: `POST {base}/chat/completions`,
/// `Content-Type: application/json`, `Authorization: Bearer <key>`
/// iff a usable key is present, body
/// `{model, messages:[{role, content}], max_completion_tokens: 4096}`
/// (content is the bare string; no `stream`, no `tools`).
pub fn build_openai_request(
    base: &str,
    model: &str,
    messages: &[ChatMsg],
    key: Option<&str>,
) -> HttpRequestParts {
    build_openai_request_shared(base, model, messages, key, false)
}

/// Build an OpenAI-wire request carrying tool definitions:
/// identical to [`build_openai_request`] (same URL, headers,
/// messages, and token cap; non-streaming — no `stream` field),
/// except that a non-empty `tools` additionally inserts
/// `"tools": <tools>` and `"tool_choice": "auto"` into the body.
///
/// - `tools` values are inserted verbatim (no schema validation
///   or normalisation): the caller owns the OpenAI tool shape
///   (e.g. `{"type":"function","function":{...}}` entries).
/// - `"tool_choice": "auto"` is the chosen wire default, pinned
///   explicitly: it is OpenAI's own default tool-choice behaviour
///   (the model may call a tool at its discretion, or answer
///   directly), stated here rather than left implicit for
///   compatible endpoints that may not share that default.
///
/// Empty `tools` is byte-identical to [`build_openai_request`]:
/// neither `tools` nor `tool_choice` is inserted, so URL, headers,
/// and body all match exactly (pinned by test).
///
/// Wire scope (this wave): OpenAI only here; the Anthropic wire
/// has its own variant, [`build_anthropic_request_with_tools`],
/// with the deliberate difference documented there (no
/// `tool_choice` insertion).
pub fn build_openai_request_with_tools(
    base: &str,
    model: &str,
    messages: &[ChatMsg],
    api_key: Option<&str>,
    tools: &[serde_json::Value],
) -> HttpRequestParts {
    build_openai_request_shared_v2(base, model, messages, api_key, false, tools)
}

/// Streaming variant of [`build_openai_request`]: identical URL,
/// headers, messages, and token cap, plus `"stream": true` in the
/// body, so the endpoint answers with SSE
/// `chat.completion.chunk` events (see [`SseParser`]) instead of
/// one whole JSON response.
pub fn build_openai_request_streaming(
    base: &str,
    model: &str,
    messages: &[ChatMsg],
    key: Option<&str>,
) -> HttpRequestParts {
    build_openai_request_shared(base, model, messages, key, true)
}

/// Shared OpenAI-wire request core for [`build_openai_request`] and
/// [`build_openai_request_streaming`]. With `stream == false` the
/// body is built exactly as before (no `stream` field), so the
/// non-streaming request bytes are unchanged. Delegates to the v2
/// core with no tools, so both existing builders stay
/// byte-identical to their pre-tools-request forms.
fn build_openai_request_shared(
    base: &str,
    model: &str,
    messages: &[ChatMsg],
    key: Option<&str>,
    stream: bool,
) -> HttpRequestParts {
    build_openai_request_shared_v2(base, model, messages, key, stream, &[])
}

/// V2 OpenAI-wire request core: [`build_openai_request_shared`]
/// plus an optional-by-emptiness `tools` list. A non-empty `tools`
/// inserts `"tools": <tools>` and `"tool_choice": "auto"` (the
/// chosen OpenAI-default wire values; see
/// [`build_openai_request_with_tools`]); an empty `tools` inserts
/// nothing, leaving the body byte-identical to the shared core's.
fn build_openai_request_shared_v2(
    base: &str,
    model: &str,
    messages: &[ChatMsg],
    key: Option<&str>,
    stream: bool,
    tools: &[serde_json::Value],
) -> HttpRequestParts {
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if let Some(key) = usable_key(key) {
        headers.push(("Authorization".to_string(), format!("Bearer {key}")));
    }
    let wire: Vec<_> = wire_messages(messages)
        .map(|m| serde_json::json!({"role": m.role.as_str(), "content": m.text}))
        .collect();
    let mut body_value = serde_json::json!({
        "model": model,
        "messages": wire,
        "max_completion_tokens": MAX_TOKENS,
    });
    if stream {
        if let Some(object) = body_value.as_object_mut() {
            object.insert("stream".to_string(), serde_json::Value::Bool(true));
        }
    }
    // Empty `tools` inserts nothing: the body stays byte-identical
    // to `build_openai_request`/`build_openai_request_streaming`.
    if !tools.is_empty() {
        if let Some(object) = body_value.as_object_mut() {
            object.insert(
                "tools".to_string(),
                serde_json::Value::Array(tools.to_vec()),
            );
            object.insert(
                "tool_choice".to_string(),
                serde_json::Value::String("auto".to_string()),
            );
        }
    }
    let body = body_value.to_string();
    HttpRequestParts {
        url: endpoint_url(base, "/chat/completions"),
        headers,
        body,
    }
}

/// Build an Anthropic-wire request: `POST {base}/messages`,
/// `Content-Type: application/json`, `x-api-key: <key>` iff a
/// usable key is present, `anthropic-version: 2023-06-01` always
/// (never the browser-only dangerous-direct-access header), body
/// `{model, max_tokens: 4096, messages:[{role, content:[{type:
/// "text", text}]}]}` (no `tools`).
///
/// Tools: none here — see [`build_anthropic_request_with_tools`]
/// for the opt-in Anthropic tools variant.
///
/// System handling: on the web the system prompt is a top-level
/// `system` field extracted from the conversation's system turn
/// (design §2.3). [`ChatMsg`] has no system role, so Phase 1 has
/// no system source and emits no `system` field — see the module
/// docs.
pub fn build_anthropic_request(
    base: &str,
    model: &str,
    messages: &[ChatMsg],
    key: Option<&str>,
) -> HttpRequestParts {
    build_anthropic_request_shared(base, model, messages, key, &[])
}

/// Build an Anthropic-wire request carrying tool definitions:
/// identical to [`build_anthropic_request`] (same URL, headers,
/// messages, and token cap; non-streaming — no `stream` field),
/// except that a non-empty `tools` additionally inserts
/// `"tools": <tools>` into the body.
///
/// - `tools` values are inserted verbatim (no schema validation
///   or normalisation): the caller owns the Anthropic tool shape
///   (e.g. `{"name": ..., "description": ..., "input_schema":
///   {...}}` entries) — no translation from the OpenAI shape is
///   attempted here.
/// - Deliberately no `"tool_choice"` insertion (documented
///   choice, differing from the OpenAI helper
///   [`build_openai_request_with_tools`], which pins both `tools`
///   and `"tool_choice": "auto"`): Anthropic's default
///   `tool_choice` is already `auto` when `tools` is present, so
///   this builder inserts only the `tools` key and leaves that
///   default in effect rather than pinning it explicitly.
///
/// Empty `tools` is byte-identical to [`build_anthropic_request`]:
/// no `tools` (and no `tool_choice`) is inserted, so URL, headers,
/// and body all match exactly (pinned by test).
pub fn build_anthropic_request_with_tools(
    base: &str,
    model: &str,
    messages: &[ChatMsg],
    api_key: Option<&str>,
    tools: &[serde_json::Value],
) -> HttpRequestParts {
    build_anthropic_request_shared(base, model, messages, api_key, tools)
}

/// Shared Anthropic-wire request core for [`build_anthropic_request`]
/// and [`build_anthropic_request_with_tools`]. A non-empty `tools`
/// inserts `"tools": <tools>` verbatim — and deliberately no
/// `tool_choice` (see [`build_anthropic_request_with_tools`]); an
/// empty `tools` inserts nothing, leaving the body byte-identical
/// to the plain builder's.
fn build_anthropic_request_shared(
    base: &str,
    model: &str,
    messages: &[ChatMsg],
    key: Option<&str>,
    tools: &[serde_json::Value],
) -> HttpRequestParts {
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if let Some(key) = usable_key(key) {
        headers.push(("x-api-key".to_string(), key.to_string()));
    }
    headers.push((
        "anthropic-version".to_string(),
        ANTHROPIC_VERSION.to_string(),
    ));
    let wire: Vec<_> = wire_messages(messages)
        .map(|m| {
            serde_json::json!({
                "role": m.role.as_str(),
                "content": [{"type": "text", "text": m.text}],
            })
        })
        .collect();
    let mut body_value = serde_json::json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "messages": wire,
    });
    // Empty `tools` inserts nothing: the body stays byte-identical
    // to `build_anthropic_request`. Non-empty inserts only the
    // `tools` key (no `tool_choice`; see the with-tools docs).
    if !tools.is_empty() {
        if let Some(object) = body_value.as_object_mut() {
            object.insert(
                "tools".to_string(),
                serde_json::Value::Array(tools.to_vec()),
            );
        }
    }
    let body = body_value.to_string();
    HttpRequestParts {
        url: endpoint_url(base, "/messages"),
        headers,
        body,
    }
}

/// The single-source test-connection ping turn: exactly one
/// [`ChatRole::User`] message whose text is `"ping"`, for passing to
/// [`build_openai_request`] / [`build_anthropic_request`] (or their
/// streaming variants) when probing a connection — the cheapest
/// reply a provider can be asked for.
///
/// Follow-up (not done here): `ai_settings::build_test_connection_request`
/// should migrate from constructing its own
/// `[ChatMsg::user(TEST_CONNECTION_PING_MESSAGE)]` turn to calling
/// this helper, so the ping text/turn has exactly one definition;
/// until that migration, this helper is the builder-side source and
/// its `"ping"` literal and `TEST_CONNECTION_PING_MESSAGE` must be
/// kept in step.
pub fn ping_chat_messages() -> Vec<crate::ai_chat::ChatMsg> {
    vec![ChatMsg::user("ping")]
}

// ---------------------------------------------------------------------------
// Log-safe header / error redaction
// ---------------------------------------------------------------------------

/// Exact placeholder substituted for sensitive material in log-safe
/// output by [`redacted_headers_for_log`] and
/// [`sanitize_error_for_log`].
const LOG_REDACTED_PLACEHOLDER: &str = "[redacted]";

/// Character cap applied by [`sanitize_error_for_log`] *after*
/// secret replacement.
const SANITIZED_ERROR_MAX_CHARS: usize = 500;

/// Whether `name` is a sensitive header name: `authorization`,
/// `x-api-key`, or `api-key`, matched ASCII-case-insensitively
/// after trimming surrounding whitespace. Near misses such as
/// `Authorization-Extra` are not sensitive (the whole trimmed
/// name must match).
fn is_sensitive_header_name(name: &str) -> bool {
    let name = name.trim();
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("x-api-key")
        || name.eq_ignore_ascii_case("api-key")
}

/// Return a log-safe copy of `headers` for logging: header names
/// and order are preserved verbatim, non-sensitive values are
/// copied verbatim, and sensitive values (see
/// `is_sensitive_header_name`: `authorization` / `x-api-key` /
/// `api-key`, ASCII-case-insensitive) are replaced.
///
/// Replacement rule (documented choice): a sensitive header with
/// a *non-empty* value becomes exactly `"[redacted]"`, while a
/// sensitive header with an *empty* value (`""`) stays `""` —
/// there is no material to hide, and this keeps "header present
/// but empty" distinguishable from "header present with a
/// secret". A whitespace-only value is non-empty and is
/// therefore redacted.
pub fn redacted_headers_for_log(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            let value = if is_sensitive_header_name(name) && !value.is_empty() {
                LOG_REDACTED_PLACEHOLDER.to_string()
            } else {
                value.clone()
            };
            (name.clone(), value)
        })
        .collect()
}

/// Whether `headers` carries any secret material: any sensitive
/// header (`authorization` / `x-api-key` / `api-key`,
/// ASCII-case-insensitive, whole trimmed name) with a non-empty
/// value (`""` does not count; a whitespace-only value does,
/// being non-empty). Empty header lists, empty sensitive values,
/// and non-sensitive headers alone yield `false`.
pub fn contains_secret_material(headers: &[(String, String)]) -> bool {
    headers
        .iter()
        .any(|(name, value)| is_sensitive_header_name(name) && !value.is_empty())
}

/// Return a log-safe copy of an error `text` for logging: every
/// occurrence of each non-empty secret in `secrets` is replaced
/// with exactly `"[redacted]"`, then the result is truncated to
/// the first 500 characters.
///
/// Matching details:
///
/// - Secrets are matched as exact, case-sensitive substrings.
/// - Empty secrets (`""`) are ignored entirely: they never take
///   part in a replacement (an empty-pattern replace would
///   otherwise splice the placeholder between every character).
/// - Secrets are applied longest-first (sorted by `str::len`
///   descending; the sort is stable, so equal-length secrets keep
///   their caller order). Longest-first avoids partial-overlap
///   leaks: with secrets `["secret", "secret123"]`, replacing the
///   shorter one first would leave `"[redacted]123"`, leaking a
///   suffix of the real secret, whereas longest-first yields a
///   clean `"[redacted]"`. Duplicate secrets are harmless.
/// - Truncation to 500 *characters* (Unicode scalar values, via
///   `chars().take(500)`, so no UTF-8 char is split and no
///   ellipsis is added) happens *after* all replacements, so the
///   returned string is at most 500 chars.
pub fn sanitize_error_for_log(text: &str, secrets: &[&str]) -> String {
    let mut sorted_secrets: Vec<&str> = secrets
        .iter()
        .copied()
        .filter(|secret| !secret.is_empty())
        .collect();
    // Longest-first (see the docs): `str::len` descending, stable
    // for equal lengths.
    sorted_secrets.sort_by(|a, b| b.len().cmp(&a.len()));
    let mut sanitized = text.to_string();
    for secret in sorted_secrets {
        sanitized = sanitized.replace(secret, LOG_REDACTED_PLACEHOLDER);
    }
    sanitized.chars().take(SANITIZED_ERROR_MAX_CHARS).collect()
}

/// Whether `chars[start..]` starts with the ASCII `pattern`,
/// ASCII-case-insensitively. Out-of-range starts never match.
fn chars_start_with_ascii_ci(chars: &[char], start: usize, pattern: &str) -> bool {
    let pattern_len = pattern.chars().count();
    match chars.get(start..start + pattern_len) {
        Some(slice) => slice
            .iter()
            .zip(pattern.chars())
            .all(|(c, p)| c.to_ascii_lowercase() == p.to_ascii_lowercase()),
        None => false,
    }
}

/// Return a copy of `text` with secret-shaped values redacted to
/// exactly `"[redacted]"` ([`LOG_REDACTED_PLACEHOLDER`]), for
/// logging text whose secrets are *not* known in advance.
///
/// This complements [`sanitize_error_for_log`], which only replaces
/// exact occurrences of caller-supplied secrets: the two mechanisms
/// differ, so this function does not delegate to it. Instead it
/// makes one direct left-to-right scan (over `Vec<char>` indices,
/// so multi-byte Unicode text cannot panic or be split) and
/// recognises two shapes:
///
/// - Query-style key parameters: `key=`, `api_key=`, or
///   `apikey=` (the name matched ASCII-case-insensitively, longest
///   name first, immediately followed by `=`). The value — the
///   run up to the next `&`, whitespace, or `"` (or the end of the
///   text) — is replaced; the name's original casing and the `=`
///   are preserved. E.g. `?a=1&KEY=abc&b=2` becomes
///   `?a=1&KEY=[redacted]&b=2`.
/// - Bearer tokens: `Bearer <token>`, the scheme matched
///   ASCII-case-insensitively and followed by whitespace. The
///   token is the first non-whitespace run after the scheme; it is
///   replaced while the scheme's original casing and the spacing
///   after it are preserved: `Bearer [redacted]`.
///
/// Boundary and edge rules (documented choices):
///
/// - A name/scheme only matches at a name boundary: at the start
///   of the text, or after a character that is not an ASCII
///   alphanumeric, `_`, or `-`. Longer identifiers that merely
///   contain a pattern (`monkey=…`, `mykey=…`) are therefore left
///   unchanged, as is `key` not immediately followed by `=`
///   (`keys=…`).
/// - Empty values carry no material to hide and stay unchanged:
///   a trailing `key=` (followed by a delimiter or the end of
///   the text) and a `Bearer` with no following token are copied
///   verbatim.
/// - Only `&`, whitespace, and `"` end a key-parameter value, so
///   other trailing punctuation is part of the redacted run
///   (conservative for logs). Text outside a recognised value is
///   otherwise unchanged, and the result is not truncated.
///
/// The scan is strictly left-to-right and consumed text is never
/// rescanned, so overlapping shapes redact once: `api_key=…` is
/// not re-matched at its inner `key=`, and in `Bearer key=abc`
/// the whole `key=abc` token is the Bearer token.
pub fn redact_key_param_in_text(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < chars.len() {
        let at_name_boundary = i == 0
            || !(chars[i - 1].is_ascii_alphanumeric()
                || chars[i - 1] == '_'
                || chars[i - 1] == '-');
        if at_name_boundary {
            // Bearer scheme.
            if chars_start_with_ascii_ci(&chars, i, "bearer") {
                let after_scheme = i + "bearer".len();
                if matches!(chars.get(after_scheme), Some(c) if c.is_whitespace()) {
                    let mut token_start = after_scheme;
                    while token_start < chars.len() && chars[token_start].is_whitespace() {
                        token_start += 1;
                    }
                    if token_start < chars.len() {
                        let mut token_end = token_start;
                        while token_end < chars.len() && !chars[token_end].is_whitespace() {
                            token_end += 1;
                        }
                        for c in &chars[i..token_start] {
                            out.push(*c);
                        }
                        out.push_str(LOG_REDACTED_PLACEHOLDER);
                        i = token_end;
                        continue;
                    }
                }
            }
            // Query-style key parameters, longest name first.
            let mut name_len = None;
            for name in ["api_key", "apikey", "key"] {
                let len = name.chars().count();
                if chars_start_with_ascii_ci(&chars, i, name)
                    && matches!(chars.get(i + len), Some(&'='))
                {
                    name_len = Some(len);
                    break;
                }
            }
            if let Some(name_len) = name_len {
                let value_start = i + name_len + 1;
                let mut value_end = value_start;
                while value_end < chars.len()
                    && chars[value_end] != '&'
                    && chars[value_end] != '"'
                    && !chars[value_end].is_whitespace()
                {
                    value_end += 1;
                }
                if value_end > value_start {
                    for c in &chars[i..value_start] {
                        out.push(*c);
                    }
                    out.push_str(LOG_REDACTED_PLACEHOLDER);
                    i = value_end;
                    continue;
                }
                // Empty value: fall through and copy one char.
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Pure response parsers
// ---------------------------------------------------------------------------

/// Truncate to [`ERROR_MESSAGE_MAX_CHARS`] *characters* (never
/// splits a UTF-8 char, no ellipsis suffix).
fn truncate_error(message: &str) -> String {
    message.chars().take(ERROR_MESSAGE_MAX_CHARS).collect()
}

/// Scrub echoed key material out of a provider error detail
/// before it is truncated/surfaced, reusing the existing
/// log-redaction helpers: first [`sanitize_error_for_log`]
/// replaces every exact occurrence of each configured secret in
/// `secrets` (longest-first, `"[redacted]"`), then
/// [`redact_key_param_in_text`] redacts any remaining
/// secret-shaped values (`Bearer <token>`, `key=` / `api_key=`
/// parameters) whose token is not the configured key verbatim.
///
/// Order matters: exact-secret replacement runs on the full
/// detail, so a key straddling the 200-char truncation boundary
/// cannot leak a partial prefix — callers truncate with
/// [`truncate_error`] only after scrubbing.
fn scrub_provider_error_detail(detail: &str, secrets: &[&str]) -> String {
    let sanitized = sanitize_error_for_log(detail, secrets);
    redact_key_param_in_text(&sanitized)
}

/// Collect the secret values carried by request `headers` for use
/// as `secrets` in [`scrub_provider_error_detail`]: for each
/// sensitive header (`authorization` / `x-api-key` / `api-key`)
/// with a non-empty trimmed value, the full value plus — for a
/// `Bearer <token>` value — the bare token after the scheme, so
/// a provider echoing either the whole header or just the key is
/// scrubbed (longest-first matching in
/// [`sanitize_error_for_log`] handles the overlap).
fn secret_values_from_headers(headers: &[(String, String)]) -> Vec<String> {
    let mut secrets = Vec::new();
    for (name, value) in headers {
        if !is_sensitive_header_name(name) {
            continue;
        }
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        secrets.push(value.to_string());
        if let (Some(scheme), Some(rest)) = (value.get(..6), value.get(6..)) {
            if scheme.eq_ignore_ascii_case("bearer") {
                if let Some(token) = rest.split_whitespace().next() {
                    if token != value {
                        secrets.push(token.to_string());
                    }
                }
            }
        }
    }
    secrets
}

/// Extract a provider error message from a parsed body:
/// `{error:{message}}`, falling back to `{error:{type}}` or a bare
/// string `error`. `None` when the body carries no error shape.
fn provider_error_message(value: &serde_json::Value) -> Option<String> {
    let error = value.get("error")?;
    if let Some(message) = error.as_str() {
        if !message.is_empty() {
            return Some(message.to_string());
        }
        return None;
    }
    for field in ["message", "type"] {
        if let Some(message) = error.get(field).and_then(|v| v.as_str()) {
            if !message.is_empty() {
                return Some(message.to_string());
            }
        }
    }
    None
}

/// Shared OpenAI content extraction used by both the whole-response
/// parser ([`parse_openai_response`], `message.content`) and the SSE
/// parser (`choices[0].delta.content`): a string as-is, or an array
/// of parts joined in order (each part contributes its `text`
/// string, its `text.value`, or — when it has no `text` field — its
/// `content` string). `None` for any other JSON shape.
fn content_value_to_text(content: &serde_json::Value) -> Option<String> {
    match content {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                if let Some(text) = part.get("text") {
                    match text {
                        serde_json::Value::String(s) => out.push_str(s),
                        _ => {
                            if let Some(value) = text.get("value").and_then(|v| v.as_str()) {
                                out.push_str(value);
                            }
                        }
                    }
                } else if let Some(text) = part.get("content").and_then(|v| v.as_str()) {
                    out.push_str(text);
                }
            }
            Some(out)
        }
        _ => None,
    }
}

/// Parse an OpenAI-wire response body and extract
/// `choices[0].message.content`: a string as-is, or an array of
/// parts joined in order (each part contributes its `text` string,
/// its `text.value`, or its `content` string). A provider
/// `{error:{message}}` shape maps to
/// `Transport(message truncated to 200 chars)`; malformed JSON or
/// a missing `choices[0].message.content` is also `Transport`.
/// The surfaced error detail is scrubbed of any echoed key
/// material (see [`scrub_provider_error_detail`]) before
/// truncation; with no configured secrets supplied, only
/// secret-shaped values (`Bearer …`, `key=…`) are redacted.
pub fn parse_openai_response(json: &str) -> Result<String, AiError> {
    parse_openai_response_with_secrets(json, &[])
}

/// [`parse_openai_response`] with the request's configured key
/// material in `secrets`, scrubbed from any surfaced provider
/// error detail before truncation (see
/// [`scrub_provider_error_detail`]).
fn parse_openai_response_with_secrets(json: &str, secrets: &[&str]) -> Result<String, AiError> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| AiError::Transport(format!("invalid JSON response: {e}")))?;
    if let Some(message) = provider_error_message(&value) {
        return Err(AiError::Transport(truncate_error(
            &scrub_provider_error_detail(&message, secrets),
        )));
    }
    let content = value
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .ok_or_else(|| {
            AiError::Transport(
                "unsupported response: missing choices[0].message.content".to_string(),
            )
        })?;
    content_value_to_text(content).ok_or_else(|| {
        AiError::Transport(
            "unsupported response: missing choices[0].message.content".to_string(),
        )
    })
}

/// Parse an Anthropic response body: a string `content` as-is, or
/// every `{type:"text"}` block's `text` concatenated (non-text
/// blocks such as `tool_use` contribute nothing in this text-only
/// phase). A provider `{error:{message}}` shape maps to
/// `Transport(message truncated to 200 chars)`; malformed JSON or
/// a missing `content` is also `Transport`. The surfaced error
/// detail is scrubbed of any echoed key material (see
/// [`scrub_provider_error_detail`]) before truncation; with no
/// configured secrets supplied, only secret-shaped values
/// (`Bearer …`, `key=…`) are redacted.
pub fn parse_anthropic_response(json: &str) -> Result<String, AiError> {
    parse_anthropic_response_with_secrets(json, &[])
}

/// [`parse_anthropic_response`] with the request's configured key
/// material in `secrets`, scrubbed from any surfaced provider
/// error detail before truncation (see
/// [`scrub_provider_error_detail`]).
fn parse_anthropic_response_with_secrets(
    json: &str,
    secrets: &[&str],
) -> Result<String, AiError> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| AiError::Transport(format!("invalid JSON response: {e}")))?;
    if let Some(message) = provider_error_message(&value) {
        return Err(AiError::Transport(truncate_error(
            &scrub_provider_error_detail(&message, secrets),
        )));
    }
    let content = value.get("content").ok_or_else(|| {
        AiError::Transport("unsupported response: missing content".to_string())
    })?;
    match content {
        serde_json::Value::String(text) => Ok(text.clone()),
        serde_json::Value::Array(blocks) => {
            let mut out = String::new();
            for block in blocks {
                let is_text = match block.get("type").and_then(|t| t.as_str()) {
                    Some("text") | None => true,
                    _ => false,
                };
                if is_text {
                    if let Some(text) = block.get("text").and_then(|t| t.as_str()) {
                        out.push_str(text);
                    }
                }
            }
            Ok(out)
        }
        _ => Err(AiError::Transport(
            "unsupported response: missing content".to_string(),
        )),
    }
}

/// Strict usage-count field: `Some(n)` only for a JSON number that
/// is a non-negative integer fitting `u64`. `serde_json`'s
/// `as_u64` is exactly that gate — negative integers, floats
/// (including integral floats such as `12.0`), strings, booleans,
/// and `null` all yield `None`, as does a missing field.
fn usage_count(usage: &serde_json::Value, field: &str) -> Option<u64> {
    usage.get(field)?.as_u64()
}

/// Parse token usage from an OpenAI-wire response body, returning
/// `(prompt_tokens, completion_tokens)` from the top-level
/// `usage` object (`usage.prompt_tokens` /
/// `usage.completion_tokens`, sibling to `choices`). Extra
/// fields such as `total_tokens` are ignored.
///
/// `None` — never a partial or defaulted pair — when the body is
/// malformed JSON, has no object `usage`, or either count is
/// missing or is not a non-negative integer (negative, float, or
/// string counts are rejected; see `usage_count`). Zero is valid.
pub fn parse_openai_usage(body: &str) -> Option<(u64, u64)> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let usage = value.get("usage")?;
    Some((
        usage_count(usage, "prompt_tokens")?,
        usage_count(usage, "completion_tokens")?,
    ))
}

/// Parse token usage from an Anthropic response body, returning
/// `(input_tokens, output_tokens)` from the top-level `usage`
/// object (`usage.input_tokens` / `usage.output_tokens`, sibling
/// to `content`). Extra fields such as cache-token counts are
/// ignored.
///
/// `None` — never a partial or defaulted pair — when the body is
/// malformed JSON, has no object `usage`, or either count is
/// missing or is not a non-negative integer (negative, float, or
/// string counts are rejected; see `usage_count`). Zero is valid.
pub fn parse_anthropic_usage(body: &str) -> Option<(u64, u64)> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let usage = value.get("usage")?;
    Some((
        usage_count(usage, "input_tokens")?,
        usage_count(usage, "output_tokens")?,
    ))
}

/// Parse token usage from a provider response body, dispatching
/// on `provider` via [`AiProviderKind::from_provider_str`]
/// (trimmed, ASCII-case-folded): `"anthropic"` →
/// [`parse_anthropic_usage`]; `"openai"` → [`parse_openai_usage`].
///
/// OpenAI is the documented default: every other provider string
/// — `"compatible"`, preset ids (`"ollama"`, `"google"`,
/// `"openrouter"`, `"custom"`), unknown strings, and `""` — maps
/// to [`AiProviderKind::Compatible`] in `from_provider_str` and
/// therefore takes the OpenAI-wire usage shape, mirroring the
/// request builders. Same `None` rules as the direct parsers.
pub fn parse_usage_counts(body: &str, provider: &str) -> Option<(u64, u64)> {
    match AiProviderKind::from_provider_str(provider) {
        AiProviderKind::Anthropic => parse_anthropic_usage(body),
        AiProviderKind::OpenAi | AiProviderKind::Compatible => parse_openai_usage(body),
    }
}

/// Parse the number of choices from an OpenAI-wire response body:
/// the length of the top-level `choices` array (sibling to
/// `usage`, as in [`parse_openai_usage`]). Array elements are not
/// inspected — only the count is returned.
///
/// `None` when the body is malformed JSON, has no `choices`
/// field, or `choices` is not a JSON array (string, object,
/// number, boolean, or `null`). An empty array is valid and
/// returns `Some(0)`.
pub fn parse_openai_choice_count(body: &str) -> Option<usize> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value.get("choices")?.as_array().map(|choices| choices.len())
}

/// Parse the number of content blocks from an Anthropic response
/// body: the length of the top-level `content` array (sibling to
/// `usage`, as in [`parse_anthropic_usage`]). Array elements are
/// not inspected — text, thinking, `tool_use`, or any other block
/// kinds all count equally; only the count is returned.
///
/// `None` when the body is malformed JSON, has no `content`
/// field, or `content` is not a JSON array. In particular a
/// string `content` (accepted as-is by
/// [`parse_anthropic_response`]) is a non-array here and returns
/// `None`, not `Some(1)`. An empty array is valid and returns
/// `Some(0)`.
pub fn parse_anthropic_content_block_count(body: &str) -> Option<usize> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value.get("content")?.as_array().map(|blocks| blocks.len())
}

/// Parse the finish reason from the first choice of an
/// OpenAI-wire response body: `choices[0].finish_reason`
/// (sibling to `message` in that choice, as in
/// [`parse_openai_choice_count`]). Only the first choice is
/// inspected; any later choices are ignored.
///
/// `Some(reason)` only when `finish_reason` is a non-empty JSON
/// string, cloned as-is with no validation or normalisation
/// (typical values are `"stop"`, `"length"`, `"tool_calls"`,
/// and `"content_filter"`). `None` when the body is malformed
/// JSON, has no `choices` array or no first element, the first
/// choice has no `finish_reason`, or `finish_reason` is `null`
/// (as in intermediate streaming chunks), not a string, or an
/// empty string.
pub fn parse_openai_finish_reason(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let reason = value
        .get("choices")?
        .as_array()?
        .first()?
        .get("finish_reason")?
        .as_str()?;
    if reason.is_empty() {
        None
    } else {
        Some(reason.to_string())
    }
}

/// Parse the stop reason from an Anthropic response body: the
/// top-level `stop_reason` string (sibling to `content`, as in
/// [`parse_anthropic_content_block_count`]).
///
/// `Some(reason)` only when `stop_reason` is a non-empty JSON
/// string, cloned as-is with no validation or normalisation
/// (typical values are `"end_turn"`, `"max_tokens"`, and
/// `"tool_use"`). `None` when the body is malformed JSON, has
/// no `stop_reason`, or `stop_reason` is `null`, not a string,
/// or an empty string.
pub fn parse_anthropic_stop_reason(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let reason = value.get("stop_reason")?.as_str()?;
    if reason.is_empty() {
        None
    } else {
        Some(reason.to_string())
    }
}

// ---------------------------------------------------------------------------
// SSE streaming (pure parser + one-shot convenience)
// ---------------------------------------------------------------------------

/// Which provider's SSE wire shape an [`SseParser`] (or
/// [`parse_sse_events`]) decodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SseProvider {
    /// OpenAI-compatible `chat.completion.chunk` events:
    /// `data: {"choices":[{"delta":{"content": …}}]}` lines,
    /// terminated by `data: [DONE]`.
    OpenAi,
    /// Anthropic Messages streaming events: `data:` lines whose
    /// JSON `type` is `content_block_delta`, carrying
    /// `delta.text` (with `event:` lines naming the same types).
    Anthropic,
}

impl Default for SseProvider {
    fn default() -> Self {
        Self::OpenAi
    }
}

impl SseProvider {
    /// The `ai_settings` provider vocabulary string for this shape.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
        }
    }
}

/// Incremental, pure SSE parser: feed arbitrary text chunks with
/// [`SseParser::feed`] and collect the delta text pieces they
/// complete; call [`SseParser::finish`] at end-of-stream to flush
/// a final unterminated line. No I/O is performed.
///
/// Line and event handling:
///
/// - Lines terminate on `\n` (an immediately preceding `\r` is
///   stripped, so `\r\n` and `\n` providers both work). A partial
///   line — split anywhere, including inside the `data:` prefix,
///   inside the JSON, or between `\r` and `\n` — stays in
///   [`SseParser::buffer`] until its `\n` arrives or `finish`
///   flushes it, so feeding byte-by-byte yields exactly the pieces
///   one-shot parsing of the whole text yields.
/// - Only `data:` lines carry payloads. Comment/keepalive lines
///   (`: …`), blank lines, and other fields (`event:`, `id:`,
///   `retry:`, …) are ignored. Dispatch is per `data:` line
///   rather than per blank-line-terminated event block: both
///   providers send one JSON object per `data:` line, so that
///   assumption is documented here rather than joining
///   multi-`data:` events.
/// - OpenAI: `choices[0].delta.content` is extracted with the
///   shared `content_value_to_text` helper (string as-is, array
///   parts joined, exactly like `message.content` in
///   [`parse_openai_response`]). Chunks with no content (role-only
///   first chunk, finish-reason chunk) and empty-string content
///   yield no piece. `data: [DONE]` is terminal: everything after
///   it — in the same chunk and in later feeds — is ignored, and
///   [`SseParser::is_done`] reports it.
/// - Anthropic: only `type == "content_block_delta"` events with
///   a `text_delta` (or type-less) `delta.text` yield a piece;
///   `message_start`, `ping`, `thinking_delta`, tool-input
///   deltas, `message_delta`/`message_stop`, etc. yield nothing.
///
/// Error handling (streaming robustness):
///
/// - A **malformed** `data:` payload (not valid JSON, or JSON
///   with no delta text) is silently skipped and records no
///   error: one garbled intermediate line must not kill the
///   whole stream, and providers may emit payloads this text-only
///   parser does not model.
/// - A well-formed provider **error-shaped** payload
///   (`{error:{message}}`, via the shared
///   `provider_error_message` helper) is instead recorded —
///   truncated to [`ERROR_MESSAGE_MAX_CHARS`] chars, first one
///   wins — and retrieved once with
///   [`SseParser::take_error`]. Recording an error does not stop
///   later pieces from being returned; the caller decides policy
///   and should treat a taken error as fatal. The one-shot
///   helpers surface a recorded error as `Err`.
#[derive(Debug, Clone)]
pub struct SseParser {
    /// Unterminated partial line not yet processed (everything up
    /// to the last `\n` seen has already been dispatched).
    pub buffer: String,
    /// Which provider wire shape `process_payload` decodes.
    pub provider: SseProvider,
    /// First recorded provider error, awaiting `take_error`.
    error: Option<String>,
    /// Set once `data: [DONE]` has been processed (terminal).
    done: bool,
}

impl Default for SseParser {
    // Equivalent to `SseParser::new(SseProvider::OpenAi)`.
    fn default() -> Self {
        Self::new(SseProvider::OpenAi)
    }
}

impl SseParser {
    /// Create a parser for `provider` with an empty buffer.
    pub fn new(provider: SseProvider) -> Self {
        Self {
            buffer: String::new(),
            provider,
            error: None,
            done: false,
        }
    }

    /// Whether `data: [DONE]` has ended the stream; after that,
    /// [`SseParser::feed`] and [`SseParser::finish`] return no
    /// pieces and ignore further input.
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Take the recorded provider error, if any (truncated to
    /// [`ERROR_MESSAGE_MAX_CHARS`] chars). The first error payload
    /// wins while one is stored; after it is taken, a later error
    /// payload may be recorded again. `None` when no error-shaped
    /// payload has been seen — malformed `data:` lines are skipped
    /// and never recorded here.
    pub fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }

    /// Feed one arbitrary text chunk and return the delta text
    /// pieces completed by it, in order. Partial lines are
    /// buffered in [`SseParser::buffer`]. After `[DONE]`, returns
    /// an empty vec and discards the chunk.
    pub fn feed(&mut self, chunk: &str) -> Vec<String> {
        if self.done {
            return Vec::new();
        }
        self.buffer.push_str(chunk);
        let mut pieces = Vec::new();
        while let Some(index) = self.buffer.find('\n') {
            let mut line: String = self.buffer.drain(..=index).collect();
            line.pop(); // the '\n'
            if line.ends_with('\r') {
                line.pop();
            }
            self.process_line(&line, &mut pieces);
            if self.done {
                self.buffer.clear();
                break;
            }
        }
        pieces
    }

    /// Flush any unterminated final line in [`SseParser::buffer`]
    /// (a trailing `\r` is stripped) and return its piece, if any.
    /// Safe to call on an empty buffer, repeatedly, and after
    /// `[DONE]`; all yield no pieces.
    pub fn finish(&mut self) -> Vec<String> {
        if self.done {
            self.buffer.clear();
            return Vec::new();
        }
        if self.buffer.is_empty() {
            return Vec::new();
        }
        let mut line = std::mem::take(&mut self.buffer);
        if line.ends_with('\r') {
            line.pop();
        }
        let mut pieces = Vec::new();
        self.process_line(&line, &mut pieces);
        pieces
    }

    /// Dispatch one complete line: only `data:` lines carry
    /// payloads; comments, blank lines, and other SSE fields are
    /// ignored.
    fn process_line(&mut self, line: &str, pieces: &mut Vec<String>) {
        if self.done || line.is_empty() || line.starts_with(':') {
            return;
        }
        let Some(payload) = line.strip_prefix("data:") else {
            return;
        };
        // SSE removes at most one leading space after the colon;
        // the JSON parser and the `[DONE]` check below tolerate
        // any further padding.
        let payload = payload.strip_prefix(' ').unwrap_or(payload);
        self.process_payload(payload, pieces);
    }

    /// Dispatch one `data:` payload: `[DONE]` terminates, error
    /// shapes are recorded, malformed JSON is skipped, and delta
    /// text is extracted per [`SseParser::provider`].
    fn process_payload(&mut self, payload: &str, pieces: &mut Vec<String>) {
        let payload = payload.trim();
        if payload.is_empty() {
            return;
        }
        if payload == "[DONE]" {
            self.done = true;
            return;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
            // Malformed data line: skipped by design (see the
            // struct docs) — not recorded as an error.
            return;
        };
        if let Some(message) = provider_error_message(&value) {
            self.record_error(message);
            return;
        }
        match self.provider {
            SseProvider::OpenAi => {
                let content = value
                    .get("choices")
                    .and_then(|c| c.as_array())
                    .and_then(|choices| choices.first())
                    .and_then(|choice| choice.get("delta"))
                    .and_then(|delta| delta.get("content"));
                if let Some(text) = content.and_then(content_value_to_text) {
                    if !text.is_empty() {
                        pieces.push(text);
                    }
                }
            }
            SseProvider::Anthropic => {
                if value.get("type").and_then(|t| t.as_str()) != Some("content_block_delta") {
                    return;
                }
                let Some(delta) = value.get("delta") else {
                    return;
                };
                // text-only phase: thinking/tool-input deltas
                // carry no `text` piece for the reply.
                if let Some(delta_type) = delta.get("type").and_then(|t| t.as_str()) {
                    if delta_type != "text_delta" {
                        return;
                    }
                }
                if let Some(text) = delta.get("text").and_then(|t| t.as_str()) {
                    if !text.is_empty() {
                        pieces.push(text.to_string());
                    }
                }
            }
        }
    }

    /// Record the first provider error (until taken), truncated
    /// to [`ERROR_MESSAGE_MAX_CHARS`] chars like the
    /// whole-response parsers, with any secret-shaped values
    /// scrubbed first (no configured key is available here, so
    /// only `Bearer …` / `key=…` shapes are redacted).
    fn record_error(&mut self, message: String) {
        if self.error.is_none() {
            self.error = Some(truncate_error(&scrub_provider_error_detail(
                &message, &[],
            )));
        }
    }
}

/// One-shot SSE parse for `provider`: feed the whole `text` through
/// an [`SseParser`], flush with `finish`, and return every delta
/// text piece in order. A recorded provider error shape
/// (`{error:{message}}`) maps to `Err(message truncated to 200
/// chars)`, discarding the pieces, mirroring
/// [`parse_openai_response`]/[`parse_anthropic_response`];
/// malformed `data:` lines are skipped (see [`SseParser`]).
pub fn parse_sse_events(text: &str, provider: SseProvider) -> Result<Vec<String>, String> {
    let mut parser = SseParser::new(provider);
    let mut pieces = parser.feed(text);
    pieces.extend(parser.finish());
    if let Some(message) = parser.take_error() {
        return Err(message);
    }
    Ok(pieces)
}

/// One-shot OpenAI SSE parse: [`parse_sse_events`] with
/// [`SseProvider::OpenAi`] (`chat.completion.chunk` deltas,
/// `[DONE]`-terminated).
pub fn parse_sse_openai_events(text: &str) -> Result<Vec<String>, String> {
    parse_sse_events(text, SseProvider::OpenAi)
}

/// One-shot Anthropic SSE parse: [`parse_sse_events`] with
/// [`SseProvider::Anthropic`] (`content_block_delta` text).
pub fn parse_sse_anthropic_events(text: &str) -> Result<Vec<String>, String> {
    parse_sse_events(text, SseProvider::Anthropic)
}

// ---------------------------------------------------------------------------
// OpenAI streaming tool-call deltas (pure parser, unwired)
// ---------------------------------------------------------------------------

/// One streamed OpenAI tool-call delta: the `tool_calls[0]` entry of
/// a `chat.completion.chunk` delta (see
/// [`parse_openai_tool_call_delta`]). `index` identifies which
/// parallel call this fragment belongs to (accumulation by index is
/// a follow-up; see the parser docs), `id`/`name` are `Some` only
/// when the chunk carries them (later fragments usually carry
/// neither), and `arguments_fragment` is the raw
/// `function.arguments` string piece to concatenate — never parsed
/// here, because a fragment is usually not valid JSON on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallDelta {
    /// `tool_calls[0].index`; `0` when the chunk omits it.
    pub index: u64,
    /// `tool_calls[0].id` when present as a string.
    pub id: Option<String>,
    /// `tool_calls[0].function.name` when present as a string.
    pub name: Option<String>,
    /// `tool_calls[0].function.arguments` when present as a string,
    /// otherwise `""`.
    pub arguments_fragment: String,
}

/// Parse the tool-call delta from ONE OpenAI `chat.completion.chunk`
/// JSON body: `choices[0].delta.tool_calls[0]`, returning its
/// `index`, `id`, `function.name`, and `function.arguments` as a
/// [`ToolCallDelta`]. Only the first choice and first tool call are
/// read, matching the single-delta scope here; accumulating parallel
/// calls by `index` is the wiring follow-up below.
///
/// `body` is the chunk JSON itself (the payload of one SSE `data:`
/// line, without the `data:` prefix), not a whole SSE stream. This
/// parser is deliberately standalone and does not reuse
/// [`SseParser`]: that parser consumes each payload internally and
/// yields only reply text (`delta.content`), discarding
/// `tool_calls`, and `AiChunk` has no tool variant — today a tool
/// delta emitted by a provider would be silently dropped (the
/// request builders likewise send no `tools`; T1705). Wiring this
/// up (backend follow-up, not done here) needs raw-payload access
/// from the SSE layer (or an `SseParser` mode that also surfaces
/// tool deltas), a tool-carrying `AiChunk` variant, `tools` in the
/// request builders, and an accumulator that concatenates
/// `arguments_fragment` per `index` until the finish chunk. Until
/// then the honest scope is this pure parser on a body string the
/// future caller extracts from a raw `data:` line.
///
/// Absence/malformation rules (pure parser, no I/O, no error type —
/// mirroring [`parse_openai_usage`]):
///
/// - Malformed JSON returns `None`.
/// - Absent `choices[0].delta.tool_calls` (a text-only delta or a
///   role/finish chunk), a non-array `tool_calls`, or an empty
///   `tool_calls` array returns `None`.
/// - A missing `index` defaults to `0` (documented choice: several
///   providers omit it on the single-call chunk); a non-`u64`
///   `index` (negative, float, string, …) likewise falls back to
///   `0` via `as_u64`.
/// - `id` and `name` are `Some` only when present as JSON strings
///   (verbatim, including `""`); a missing or non-string value
///   yields `None`.
/// - `arguments_fragment` is the verbatim `function.arguments`
///   string piece, or `""` when missing or non-string. It is a
///   fragment: concatenating the fragments per `index` (a
///   follow-up) yields the full arguments JSON.
pub fn parse_openai_tool_call_delta(body: &str) -> Option<ToolCallDelta> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let tool_call = value
        .get("choices")?
        .as_array()?
        .first()?
        .get("delta")?
        .get("tool_calls")?
        .as_array()?
        .first()?;
    let function = tool_call.get("function");
    Some(ToolCallDelta {
        index: tool_call
            .get("index")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        id: tool_call
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        name: function
            .and_then(|f| f.get("name"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        arguments_fragment: function
            .and_then(|f| f.get("arguments"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
    })
}

// ---------------------------------------------------------------------------
// Anthropic streaming tool-use deltas (pure parser, unwired)
// ---------------------------------------------------------------------------

/// One streamed Anthropic tool-use delta (see
/// [`parse_anthropic_tool_delta`]). `index` is the top-level
/// content-block `index` identifying which block this fragment
/// belongs to (accumulation by index is a follow-up; see the
/// parser docs), `id`/`name` are `Some` only on a
/// `content_block_start` `tool_use` block that carries them as
/// strings (later `input_json_delta` fragments carry neither),
/// and `input_fragment` is the raw `partial_json` string piece to
/// concatenate — never parsed here, because a fragment is usually
/// not valid JSON on its own. On the opening
/// `content_block_start` event the fragment is always `""`: that
/// event carries an (empty) `input` object, not a JSON text
/// fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnthropicToolDelta {
    /// Top-level content-block `index`; `0` when absent or not a
    /// non-negative integer (see [`parse_anthropic_tool_delta`]).
    pub index: u64,
    /// `content_block.id` on a `tool_use` start block, when present
    /// as a string; otherwise `None`.
    pub id: Option<String>,
    /// `content_block.name` on a `tool_use` start block, when
    /// present as a string; otherwise `None`.
    pub name: Option<String>,
    /// `delta.partial_json` verbatim on an `input_json_delta`, or
    /// `""` on a start block / when missing or non-string.
    pub input_fragment: String,
}

/// Parse the tool-use delta from ONE Anthropic Messages SSE
/// `data:` JSON body, returning its content-block `index`, tool
/// `id`/`name` (start blocks only), and raw input fragment as an
/// [`AnthropicToolDelta`]:
///
/// - `type == "content_block_start"` with
///   `content_block.type == "tool_use"`: `index` from the
///   top-level `index` field, `id`/`name` from `content_block`,
///   and an empty `input_fragment` (the start block's `input` is
///   the empty object `{}`, not a text fragment).
/// - `type == "content_block_delta"` with
///   `delta.type == "input_json_delta"`: `index` from the
///   top-level `index` field, `id`/`name` are `None`, and
///   `input_fragment` is `delta.partial_json` verbatim.
///   Concatenating the fragments per `index` (a follow-up) yields
///   the full tool input JSON.
///
/// `body` is the payload of one SSE `data:` line (JSON only,
/// without the `data:` prefix or the preceding `event:` line),
/// not a whole SSE stream. This parser is deliberately standalone
/// and does not reuse [`SseParser`]: that parser's Anthropic
/// handling is text-only (`content_block_delta` `text_delta`
/// pieces; tool-input deltas yield nothing), and `AiChunk` has no
/// tool variant — today a tool delta emitted by a provider would
/// be silently dropped by the streaming layer, and
/// `HttpAiBackend` still sends the plain non-streaming builders
/// (`build_anthropic_request`, not the opt-in
/// [`build_anthropic_request_with_tools`]). Wiring this up
/// (backend follow-up, not done here) needs raw-payload access
/// from the SSE layer (or an `SseParser` mode that also surfaces
/// tool deltas), a tool-carrying `AiChunk` variant, an accumulator
/// that concatenates `input_fragment` per `index` (start block
/// first, then `input_json_delta` fragments in arrival order)
/// and parses the completed JSON at block stop, and backend use
/// of a tools-carrying streaming request. Until then the honest
/// scope is this pure parser on a body string the future caller
/// extracts from a raw `data:` line, complementing
/// [`parse_openai_tool_call_delta`].
///
/// Absence/malformation rules (pure parser, no I/O, no error type
/// — mirroring [`parse_openai_tool_call_delta`]):
///
/// - Malformed JSON returns `None`.
/// - Any other top-level `type` — text blocks/deltas,
///   `thinking_delta`, `message_start`, `ping`,
///   `content_block_stop`, `message_stop`, error shapes, a
///   missing/non-string `type` — returns `None`, as does a
///   `content_block_start` whose `content_block` is missing or is
///   not `tool_use`, and a `content_block_delta` whose `delta` is
///   missing or is not `input_json_delta`.
/// - A missing `index` defaults to `0` (documented choice: it
///   keeps a lone tool block addressable); a non-`u64` `index`
///   (negative, float, string, …) likewise falls back to `0` via
///   `as_u64`.
/// - `id` and `name` are `Some` only when present as JSON strings
///   (verbatim, including `""`); a missing or non-string value
///   yields `None`.
/// - `input_fragment` is `""` on a start block, and on an
///   `input_json_delta` it is the verbatim `partial_json` string
///   piece, or `""` when missing or non-string (the delta still
///   identifies its block by `index`).
pub fn parse_anthropic_tool_delta(body: &str) -> Option<AnthropicToolDelta> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let index = value
        .get("index")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    match value.get("type").and_then(|t| t.as_str()) {
        Some("content_block_start") => {
            let block = value.get("content_block")?;
            if block.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
                return None;
            }
            Some(AnthropicToolDelta {
                index,
                id: block
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                name: block
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                input_fragment: String::new(),
            })
        }
        Some("content_block_delta") => {
            let delta = value.get("delta")?;
            if delta.get("type").and_then(|t| t.as_str()) != Some("input_json_delta") {
                return None;
            }
            Some(AnthropicToolDelta {
                index,
                id: None,
                name: None,
                input_fragment: delta
                    .get("partial_json")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
            })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Chunked transfer coding (RFC 9112 §7.1)
// ---------------------------------------------------------------------------

/// Internal result of scanning a chunk-framed prefix: either the
/// terminating `0` chunk plus its trailer block were seen, or more
/// bytes are needed (with the offset/reason decode reports as a
/// truncation error at EOF).
enum ChunkedOutcome {
    Complete { decoded: Vec<u8> },
    Incomplete { offset: usize, reason: String },
}

/// Find the end (index of `CR`) of the next strict-`CRLF` line at or
/// after `start`. `Ok(None)` means the buffer ends mid-line (a
/// trailing lone `CR` included) — the caller treats that as
/// incomplete, not malformed. A bare `LF`, or a `CR` followed by a
/// non-`LF` byte that is already present, is a definitive error.
fn find_chunk_crlf(body: &[u8], start: usize) -> Result<Option<usize>, String> {
    let mut i = start;
    while i < body.len() {
        match body[i] {
            b'\r' => {
                if i + 1 >= body.len() {
                    return Ok(None);
                }
                if body[i + 1] == b'\n' {
                    return Ok(Some(i));
                }
                return Err(format!(
                    "missing CRLF in chunked body at offset {i}: CR not followed by LF"
                ));
            }
            b'\n' => {
                return Err(format!(
                    "missing CRLF in chunked body at offset {i}: bare LF \
                     (chunked coding requires CRLF)"
                ));
            }
            _ => i += 1,
        }
    }
    Ok(None)
}

/// Trim ASCII space/tab padding around a chunk-size token.
fn trim_chunk_size_token(mut token: &[u8]) -> &[u8] {
    while matches!(token.first(), Some(b' ' | b'\t')) {
        token = &token[1..];
    }
    while matches!(token.last(), Some(b' ' | b'\t')) {
        token = &token[..token.len() - 1];
    }
    token
}

/// Scan chunk framing without copying chunk data unless `collect`.
/// Chunk-size lines are hex (extensions after `;` ignored) and all
/// line/data terminators are strict `CRLF`. After the `0` chunk,
/// trailer lines are skipped up to the empty line that ends them.
fn parse_chunked_prefix(body: &[u8], collect: bool) -> Result<ChunkedOutcome, String> {
    let mut decoded: Vec<u8> = Vec::new();
    let mut offset: usize = 0;
    loop {
        let size_line_start = offset;
        let Some(line_end) = find_chunk_crlf(body, offset)? else {
            return Ok(ChunkedOutcome::Incomplete {
                offset: size_line_start,
                reason: "incomplete chunk size line".to_string(),
            });
        };
        let line = &body[offset..line_end];
        let raw_size = line.split(|&b| b == b';').next().unwrap_or(line);
        let size_token = trim_chunk_size_token(raw_size);
        if size_token.is_empty() || !size_token.iter().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "invalid chunk size at offset {size_line_start}: {:?} \
                 is not valid hexadecimal",
                String::from_utf8_lossy(size_token)
            ));
        }
        // All-hexdigit ASCII, so this conversion cannot fail on
        // shape; only an over-large value can overflow `usize`.
        let size_text = std::str::from_utf8(size_token).map_err(|_| {
            format!("invalid chunk size at offset {size_line_start}: not valid UTF-8")
        })?;
        let size: usize = usize::from_str_radix(size_text, 16).map_err(|_| {
            format!(
                "invalid chunk size at offset {size_line_start}: \
                 {size_text:?} overflows the chunk size range"
            )
        })?;
        offset = line_end + 2;

        if size == 0 {
            // Optional trailer section: lines up to an empty line.
            loop {
                let trailer_start = offset;
                let Some(trailer_end) = find_chunk_crlf(body, offset)? else {
                    return Ok(ChunkedOutcome::Incomplete {
                        offset: trailer_start,
                        reason: "incomplete chunk trailer".to_string(),
                    });
                };
                if trailer_end == trailer_start {
                    return Ok(ChunkedOutcome::Complete { decoded });
                }
                offset = trailer_end + 2;
            }
        }

        let data_start = offset;
        let Some(data_end) = data_start.checked_add(size) else {
            return Ok(ChunkedOutcome::Incomplete {
                offset: data_start,
                reason: format!("chunk data of {size} bytes not yet received"),
            });
        };
        if body.len() < data_end {
            return Ok(ChunkedOutcome::Incomplete {
                offset: data_start,
                reason: format!("expected {size} chunk-data bytes"),
            });
        }
        // The CRLF after chunk data is mandatory and strict.
        if body.len() == data_end {
            return Ok(ChunkedOutcome::Incomplete {
                offset: data_end,
                reason: "missing CRLF after chunk data".to_string(),
            });
        }
        if body[data_end] != b'\r' {
            return Err(format!(
                "missing CRLF after chunk data at offset {data_end}"
            ));
        }
        if body.len() == data_end + 1 {
            return Ok(ChunkedOutcome::Incomplete {
                offset: data_end,
                reason: "incomplete CRLF after chunk data".to_string(),
            });
        }
        if body[data_end + 1] != b'\n' {
            return Err(format!(
                "missing CRLF after chunk data at offset {data_end}"
            ));
        }
        if collect {
            decoded.extend_from_slice(&body[data_start..data_end]);
        }
        offset = data_end + 2;
    }
}

/// Decode an HTTP `chunked` transfer-coded body (RFC 9112 §7.1):
/// hex chunk-size lines (extensions after `;` ignored), chunk
/// data, and a terminating `0` chunk whose trailers are skipped
/// to the end of the trailer block.
///
/// Framing is **strict `CRLF`**: size lines, the CRLF after each
/// chunk's data, trailer lines, and the final empty line must
/// all end in `\r\n` — a bare `LF` is rejected (no bare-`LF`
/// tolerance), so a server speaking `\n`-only framing fails
/// honestly instead of being silently mis-parsed.
///
/// Errors are `Err(String)` with offset context: invalid hex /
/// overflowing chunk sizes (`invalid chunk size at offset N`),
/// truncated input (`truncated chunked body at offset N: ...`),
/// a missing CRLF after chunk data (`missing CRLF after chunk
/// data at offset N`), and bare-LF framing. Bytes after the
/// terminating trailer block are ignored. Pure: no I/O.
pub fn decode_chunked_body(body: &[u8]) -> Result<Vec<u8>, String> {
    match parse_chunked_prefix(body, true)? {
        ChunkedOutcome::Complete { decoded } => Ok(decoded),
        ChunkedOutcome::Incomplete { offset, reason } => Err(format!(
            "truncated chunked body at offset {offset}: {reason}"
        )),
    }
}

/// Whether `raw` already holds a complete chunk-framed body (the
/// terminating `0` chunk plus the empty line ending its
/// trailers). Scans chunk sizes/framing only (no data is copied
/// or decoded). Incomplete *and* malformed prefixes both report
/// `false`: malformation is surfaced by [`decode_chunked_body`]
/// once the read loop reaches EOF.
fn chunked_complete(raw: &[u8]) -> bool {
    matches!(
        parse_chunked_prefix(raw, false),
        Ok(ChunkedOutcome::Complete { .. })
    )
}

/// Read-loop predicate: `raw` ends with a complete `0` chunk and
/// trailer terminator. See [`chunked_complete`].
fn is_complete_chunked(raw: &[u8]) -> bool {
    chunked_complete(raw)
}

// ---------------------------------------------------------------------------
// Backend
// ---------------------------------------------------------------------------

/// Phase-1 HTTP [`AiBackend`]: std-only `http://` transport (see
/// the module docs for the remaining `https` limitation).
///
/// `api_key` is held only for this backend's lifetime — the
/// integrator fetches it from the keychain when constructing the
/// backend — and is redacted in `Debug`.
pub struct HttpAiBackend {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    pub provider_kind: AiProviderKind,
}

impl HttpAiBackend {
    /// Construct from explicit parts (see the fields).
    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
        provider_kind: AiProviderKind,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            model: model.into(),
            api_key,
            provider_kind,
        }
    }

    /// Construct from `ai_settings` plus the keychain key. The
    /// provider kind is mapped from `settings.provider` (already
    /// the kind vocabulary after `apply_preset`; hand-typed preset
    /// ids map too). `api_key` is the integrator's keychain fetch
    /// result — `AiSettings` itself never holds raw key material,
    /// only the `api_key_set` bool.
    pub fn from_settings(settings: &AiSettings, api_key: Option<String>) -> Self {
        Self {
            base_url: settings.base_url.clone(),
            model: settings.model.clone(),
            api_key,
            provider_kind: AiProviderKind::from_provider_str(&settings.provider),
        }
    }

    /// Build the wire request for this backend/history.
    fn request_parts(&self, history: &[ChatMsg]) -> HttpRequestParts {
        let key = self.api_key.as_deref();
        match self.provider_kind {
            AiProviderKind::Anthropic => {
                build_anthropic_request(&self.base_url, &self.model, history, key)
            }
            AiProviderKind::OpenAi | AiProviderKind::Compatible => {
                build_openai_request(&self.base_url, &self.model, history, key)
            }
        }
    }
}

impl fmt::Debug for HttpAiBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpAiBackend")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            // Never print key material (or its length) to logs.
            .field(
                "api_key",
                &self.api_key.as_ref().map(|_| "<redacted>"),
            )
            .field("provider_kind", &self.provider_kind)
            .finish()
    }
}

/// A parsed `http://` URL ready for the socket layer.
struct ParsedHttpUrl {
    /// Host for `ToSocketAddrs` (IPv6 brackets stripped).
    connect_host: String,
    port: u16,
    /// Verbatim authority for the `Host:` header.
    host_header: String,
    /// Request path (authority-stripped remainder, `/` if empty).
    path: String,
}

/// Whether `host` names a loopback host in canonical form:
/// `localhost` (ASCII-case-insensitive, optional trailing dot,
/// `*.localhost` subdomains included) or an IP literal for which
/// [`std::net::IpAddr::is_loopback`] holds (`127.0.0.0/8`, `::1`,
/// in either compressed or expanded spelling). The check is
/// purely textual — no DNS resolution is involved, so a hostname
/// that merely *resolves* to loopback does not pass, and neither
/// do non-canonical IP spellings (`127.1`, decimal/hex forms):
/// both fail closed. `host` is the bracket-stripped connect host
/// from [`parse_http_url`].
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

/// Parse a built request URL for the plain-`http` transport.
/// Rejects whitespace/control characters, userinfo (`user@host` —
/// credentials must never ride in a URL we dial), and
/// query/fragment (the builders never emit them; a base URL that
/// smuggles one is a configuration error, not a silent rewrite).
/// Also rejects a non-loopback host with
/// [`NON_LOOPBACK_HTTP_MESSAGE`]: plain `http://` would send the
/// API key in cleartext, so only loopback hosts are dialed (this
/// parser runs before any dial, in `stream_reply`).
fn parse_http_url(url: &str) -> Result<ParsedHttpUrl, AiError> {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(AiError::Transport(
            "base URL must not contain whitespace or control characters".to_string(),
        ));
    }
    let rest = match url.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("http://") => &url[7..],
        _ => {
            return Err(AiError::Transport(
                "unsupported base URL scheme: http:// required in v1 \
                 (https requires TLS backend (ureq follow-up))"
                    .to_string(),
            ))
        }
    };
    if rest.contains('?') || rest.contains('#') {
        return Err(AiError::Transport(
            "base URL must not contain a query or fragment".to_string(),
        ));
    }
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.contains('@') {
        return Err(AiError::Transport(
            "base URL must not contain userinfo".to_string(),
        ));
    }
    if authority.is_empty() {
        return Err(AiError::Transport("base URL must include a host".to_string()));
    }
    let (connect_host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let end = bracketed.find(']').ok_or_else(|| {
            AiError::Transport("base URL has a malformed IPv6 host".to_string())
        })?;
        let host = &bracketed[..end];
        let tail = &bracketed[end + 1..];
        let port = if tail.is_empty() {
            80
        } else if let Some(port_text) = tail.strip_prefix(':') {
            parse_port(port_text)?
        } else {
            return Err(AiError::Transport(
                "base URL has a malformed host".to_string(),
            ));
        };
        (host.to_string(), port)
    } else {
        match authority.split_once(':') {
            Some((host, port_text)) => (host.to_string(), parse_port(port_text)?),
            None => (authority.to_string(), 80),
        }
    };
    if connect_host.is_empty() {
        return Err(AiError::Transport("base URL must include a host".to_string()));
    }
    if !is_loopback_host(&connect_host) {
        return Err(AiError::Transport(
            NON_LOOPBACK_HTTP_MESSAGE.to_string(),
        ));
    }
    Ok(ParsedHttpUrl {
        connect_host,
        port,
        host_header: authority.to_string(),
        path: path.to_string(),
    })
}

fn parse_port(text: &str) -> Result<u16, AiError> {
    text.parse::<u16>()
        .map_err(|_| AiError::Transport("base URL has an invalid port".to_string()))
}

/// Best-effort provider-error extraction for a non-2xx body: the
/// JSON `{error:{message}}` shape when present, else the trimmed
/// body itself (local servers often return plain-text errors).
/// The extracted detail is scrubbed of any echoed key material
/// in `secrets` (see [`scrub_provider_error_detail`]) before
/// truncation, so a provider echoing the key cannot surface it.
/// Always truncated to [`ERROR_MESSAGE_MAX_CHARS`] chars.
fn extract_body_error(body: &str, secrets: &[&str]) -> Option<String> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(message) = provider_error_message(&value) {
            return Some(truncate_error(&scrub_provider_error_detail(
                &message, secrets,
            )));
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_error(&scrub_provider_error_detail(
            trimmed, secrets,
        )))
    }
}

/// Format the [`AiError::Transport`] message for a non-2xx response.
/// Pure (factored out of `stream_reply` so every case is table-testable
/// without network I/O).
///
/// - Body present: via [`extract_body_error`] (provider
///   `{error:{message}}` when present, else the trimmed plain-text
///   body, truncated to [`ERROR_MESSAGE_MAX_CHARS`] chars), as
///   `HTTP {status}: {detail}` — the server's own message is never
///   discarded. A detail already starting with `HTTP {status}` (` `
///   or `:` following) is not prefixed a second time, but a detail
///   merely starting with the letters `HTTP ` still gets the numeric
///   status, so the status can never be lost.
/// - Body absent/whitespace-only (no server message to show): the
///   reason phrase when one was sent, plus an actionable hint
///   mirroring the web BYOK path (`direct-llm-transport.ts`: "Check
///   the key, model ID and provider settings") — never the bare
///   `HTTP {status}` this used to degrade to, and never the
///   duplicative `HTTP {status}: {reason}`.
///
/// Any body detail is scrubbed of echoed key material before
/// truncation (see [`scrub_provider_error_detail`]); the
/// no-secrets form below still redacts secret-shaped values
/// (`Bearer …`, `key=…`).
fn response_error_message(status: u16, reason: &str, body: &str) -> String {
    response_error_message_with_secrets(status, reason, body, &[])
}

/// [`response_error_message`] with the request's configured key
/// material in `secrets`, scrubbed from any surfaced body detail
/// before truncation.
fn response_error_message_with_secrets(
    status: u16,
    reason: &str,
    body: &str,
    secrets: &[&str],
) -> String {
    if let Some(detail) = extract_body_error(body, secrets) {
        let prefix = format!("HTTP {status}");
        if detail == prefix
            || detail.starts_with(&format!("{prefix} "))
            || detail.starts_with(&format!("{prefix}:"))
        {
            detail
        } else {
            format!("HTTP {status}: {detail}")
        }
    } else {
        let reason = reason.trim();
        if reason.is_empty() {
            format!(
                "HTTP {status}: check the API key, model ID and provider settings"
            )
        } else {
            format!(
                "HTTP {status} {reason}: check the API key, model ID and provider settings"
            )
        }
    }
}

impl AiBackend for HttpAiBackend {
    fn name(&self) -> &str {
        match self.provider_kind {
            AiProviderKind::OpenAi => "ai (openai http)",
            AiProviderKind::Anthropic => "ai (anthropic http)",
            AiProviderKind::Compatible => "ai (compatible http)",
        }
    }

    /// One blocking POST (see module docs for the transport
    /// contract). On a 2xx the parsed reply text is emitted as a
    /// single [`AiChunk::Text`] (iff non-empty) followed by
    /// [`AiChunk::Done`]; every failure is a returned
    /// [`AiError::Transport`] and no reply is ever fabricated.
    fn stream_reply(
        &self,
        history: &[ChatMsg],
        on_chunk: &mut dyn FnMut(AiChunk),
    ) -> Result<(), AiError> {
        // https:// cannot be served by std TCP — fail honestly
        // before building/sending anything.
        let base = self.base_url.trim();
        if base.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")) {
            return Err(AiError::Transport(
                HTTPS_REQUIRES_TLS_MESSAGE.to_string(),
            ));
        }
        if !base.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://")) {
            return Err(AiError::Transport(
                "unsupported base URL scheme: http:// required in v1 \
                 (https requires TLS backend (ureq follow-up))"
                    .to_string(),
            ));
        }
        if self.model.trim().is_empty() {
            return Err(AiError::Transport(
                "Enter a model ID that supports tools.".to_string(),
            ));
        }
        if let Some(key) = &self.api_key {
            if key.contains(|c| c == '\r' || c == '\n') {
                return Err(AiError::Transport(
                    "api key contains CR/LF".to_string(),
                ));
            }
        }

        let parts = self.request_parts(history);
        let target = parse_http_url(&parts.url)?;

        // Resolve + dial with a bounded connect timeout.
        let addr = (target.connect_host.as_str(), target.port)
            .to_socket_addrs()
            .map_err(|e| AiError::Transport(format!("AI HTTP connect failed: {e}")))?
            .next()
            .ok_or_else(|| {
                AiError::Transport("AI HTTP connect failed: cannot resolve host".to_string())
            })?;
        let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
            .map_err(|e| AiError::Transport(format!("AI HTTP connect failed: {e}")))?;
        stream
            .set_read_timeout(Some(READ_TIMEOUT))
            .map_err(|e| AiError::Transport(format!("AI HTTP request failed: {e}")))?;
        stream
            .set_write_timeout(Some(WRITE_TIMEOUT))
            .map_err(|e| AiError::Transport(format!("AI HTTP request failed: {e}")))?;

        // HTTP/1.1 POST. No redirect following exists in this
        // transport: a 3xx surfaces as a non-2xx error below.
        let mut request = format!("POST {} HTTP/1.1\r\nHost: {}\r\n", target.path, target.host_header);
        for (name, value) in &parts.headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str(&format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
            parts.body.len()
        ));
        let mut wire = request.into_bytes();
        wire.extend_from_slice(parts.body.as_bytes());
        stream
            .write_all(&wire)
            .map_err(|e| AiError::Transport(format!("AI HTTP request failed: {e}")))?;
        stream
            .flush()
            .map_err(|e| AiError::Transport(format!("AI HTTP request failed: {e}")))?;

        // Response: status line + headers, then the body.
        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        let read = reader
            .read_line(&mut status_line)
            .map_err(|e| AiError::Transport(format!("AI HTTP response failed: {e}")))?;
        if read == 0 {
            return Err(AiError::Transport(
                "AI HTTP response failed: empty response".to_string(),
            ));
        }
        let mut status_parts = status_line.split_whitespace();
        let _version = status_parts.next();
        let status: u16 = status_parts
            .next()
            .and_then(|text| text.parse().ok())
            .ok_or_else(|| {
                AiError::Transport(format!(
                    "AI HTTP response failed: invalid status line: {}",
                    truncate_error(status_line.trim())
                ))
            })?;
        let reason = status_parts.collect::<Vec<_>>().join(" ");

        let mut headers: Vec<(String, String)> = Vec::new();
        loop {
            let mut line = String::new();
            let read = reader
                .read_line(&mut line)
                .map_err(|e| AiError::Transport(format!("AI HTTP response failed: {e}")))?;
            if read == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.push((
                    name.trim().to_ascii_lowercase(),
                    value.trim().to_string(),
                ));
            }
        }
        let header_value = |name: &str| {
            headers
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        };

        // Chunked transfer coding (Ollama replies chunked):
        // accumulate the raw chunk-framed bytes until the
        // terminating 0-chunk + trailers are complete (or EOF),
        // never buffering more than the 16 MiB cap plus one byte
        // of overshoot (mirroring the close-delimited branch
        // below), then decode. `Transfer-Encoding: chunked`
        // takes precedence over `Content-Length` (first match
        // arm below); the Content-Length arm is unchanged.
        let is_chunked = headers.iter().any(|(name, value)| {
            name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked")
        });
        let mut chunked_body: Option<Vec<u8>> = None;
        if is_chunked {
            let mut raw: Vec<u8> = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                if is_complete_chunked(&raw) {
                    break;
                }
                if raw.len() > MAX_RESPONSE_BYTES {
                    return Err(AiError::Transport(
                        "AI HTTP response failed: response too large".to_string(),
                    ));
                }
                let want = buf.len().min(MAX_RESPONSE_BYTES + 1 - raw.len());
                let n = reader.read(&mut buf[..want]).map_err(|e| {
                    AiError::Transport(format!("AI HTTP response failed: {e}"))
                })?;
                if n == 0 {
                    break; // EOF: decode below reports truncation/malformation.
                }
                raw.extend_from_slice(&buf[..n]);
            }
            let decoded = decode_chunked_body(&raw).map_err(|e| {
                AiError::Transport(format!("AI HTTP response failed: {e}"))
            })?;
            if decoded.len() > MAX_RESPONSE_BYTES {
                return Err(AiError::Transport(
                    "AI HTTP response failed: response too large".to_string(),
                ));
            }
            chunked_body = Some(decoded);
        }

        let body_bytes: Vec<u8> = match header_value("content-length") {
            _ if is_chunked => chunked_body.expect("chunked body decoded above"),
            Some(text) => {
                let len: usize = text.parse().map_err(|_| {
                    AiError::Transport(
                        "AI HTTP response failed: invalid Content-Length".to_string(),
                    )
                })?;
                if len > MAX_RESPONSE_BYTES {
                    return Err(AiError::Transport(
                        "AI HTTP response failed: response too large".to_string(),
                    ));
                }
                let mut buf = vec![0u8; len];
                reader
                    .read_exact(&mut buf)
                    .map_err(|e| AiError::Transport(format!("AI HTTP response failed: {e}")))?;
                buf
            }
            None => {
                // Close-delimited body (we asked for Connection:
                // close): read to EOF, still capped.
                let mut buf = Vec::new();
                reader
                    .by_ref()
                    .take((MAX_RESPONSE_BYTES + 1) as u64)
                    .read_to_end(&mut buf)
                    .map_err(|e| AiError::Transport(format!("AI HTTP response failed: {e}")))?;
                if buf.len() > MAX_RESPONSE_BYTES {
                    return Err(AiError::Transport(
                        "AI HTTP response failed: response too large".to_string(),
                    ));
                }
                buf
            }
        };
        let body = String::from_utf8_lossy(&body_bytes).into_owned();

        // Any provider error detail surfaced below (non-2xx body,
        // or a 2xx error-shaped body) is scrubbed of the key
        // material this request carried before truncation, so a
        // provider echoing the key cannot surface it.
        let secrets = secret_values_from_headers(&parts.headers);
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();

        if !(200..300).contains(&status) {
            return Err(AiError::Transport(response_error_message_with_secrets(
                status,
                &reason,
                &body,
                &secret_refs,
            )));
        }

        let text = match self.provider_kind {
            AiProviderKind::Anthropic => {
                parse_anthropic_response_with_secrets(&body, &secret_refs)?
            }
            AiProviderKind::OpenAi | AiProviderKind::Compatible => {
                parse_openai_response_with_secrets(&body, &secret_refs)?
            }
        };
        if !text.is_empty() {
            on_chunk(AiChunk::Text(text));
        }
        on_chunk(AiChunk::Done);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_chat::{ChatMsg, ChatRole, ChatState};
    use serde_json::json;
    use std::io::{BufRead, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn sample_history() -> Vec<ChatMsg> {
        vec![
            ChatMsg::user("hi"),
            ChatMsg::assistant("hello"),
            ChatMsg::error("local only, never sent"),
        ]
    }

    // -- provider kind mapping ---------------------------------------------

    #[test]
    fn provider_kind_maps_presets_like_ai_settings() {
        // T782 preset table: openai / anthropic direct, the other
        // four choices + literal "compatible" are Compatible.
        let table = [
            ("openai", AiProviderKind::OpenAi),
            ("anthropic", AiProviderKind::Anthropic),
            ("ollama", AiProviderKind::Compatible),
            ("google", AiProviderKind::Compatible),
            ("openrouter", AiProviderKind::Compatible),
            ("custom", AiProviderKind::Compatible),
            ("compatible", AiProviderKind::Compatible),
            (" OpenAI ", AiProviderKind::OpenAi),
            ("ANTHROPIC", AiProviderKind::Anthropic),
            ("something-else", AiProviderKind::Compatible),
            ("", AiProviderKind::Compatible),
        ];
        for (id, expected) in table {
            assert_eq!(AiProviderKind::from_preset_id(id), expected, "preset {id:?}");
            assert_eq!(
                AiProviderKind::from_provider_str(id),
                expected,
                "provider {id:?}"
            );
        }
        for preset in crate::ai_settings::AI_PROVIDER_PRESETS {
            let expected = match preset.id {
                "openai" => AiProviderKind::OpenAi,
                "anthropic" => AiProviderKind::Anthropic,
                _ => AiProviderKind::Compatible,
            };
            assert_eq!(AiProviderKind::from_preset(preset), expected, "{}", preset.id);
        }
        assert_eq!(AiProviderKind::OpenAi.as_str(), "openai");
        assert_eq!(AiProviderKind::Anthropic.as_str(), "anthropic");
        assert_eq!(AiProviderKind::Compatible.as_str(), "compatible");
    }

    #[test]
    fn from_settings_maps_fields_and_keeps_key_out_of_debug() {
        let settings = AiSettings {
            provider: "compatible".to_string(),
            base_url: "http://localhost:11434/v1".to_string(),
            model: "llama3".to_string(),
            ..Default::default()
        };
        let backend = HttpAiBackend::from_settings(&settings, Some("sk-secret".to_string()));
        assert_eq!(backend.base_url, "http://localhost:11434/v1");
        assert_eq!(backend.model, "llama3");
        assert_eq!(backend.provider_kind, AiProviderKind::Compatible);
        assert_eq!(backend.api_key.as_deref(), Some("sk-secret"));
        let debug = format!("{backend:?}");
        assert!(!debug.contains("sk-secret"), "Debug must redact: {debug}");
        assert!(debug.contains("<redacted>"), "Debug: {debug}");
        assert_eq!(backend.name(), "ai (compatible http)");
    }

    // -- request builders ----------------------------------------------------

    #[test]
    fn http_request_parts_debug_redacts_sensitive_values_golden() {
        // Golden: structure (url, header names/order, body) stays
        // visible; every non-empty sensitive header value is
        // exactly "•••"; non-sensitive values and an empty
        // sensitive value are preserved verbatim.
        let parts = HttpRequestParts {
            url: "http://localhost:11434/v1/chat/completions".to_string(),
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Authorization".to_string(), "Bearer sk-secret".to_string()),
                ("x-api-key".to_string(), "sk-ant-secret".to_string()),
                (
                    "anthropic-version".to_string(),
                    "2023-06-01".to_string(),
                ),
                ("authorization".to_string(), String::new()),
            ],
            body: "body-text".to_string(),
        };
        assert_eq!(
            format!("{parts:?}"),
            r#"HttpRequestParts { url: "http://localhost:11434/v1/chat/completions", headers: [("Content-Type", "application/json"), ("Authorization", "•••"), ("x-api-key", "•••"), ("anthropic-version", "2023-06-01"), ("authorization", "")], body: "body-text" }"#
        );
        // Builder output (both wire shapes) never leaks its key.
        let openai = build_openai_request(
            "http://localhost:11434/v1",
            "m",
            &sample_history(),
            Some("sk-openai-secret"),
        );
        let debug = format!("{openai:?}");
        assert!(!debug.contains("sk-openai-secret"), "Debug: {debug}");
        assert!(debug.contains("•••"), "Debug: {debug}");
        assert!(debug.contains("\"Authorization\""), "Debug: {debug}");
        let anthropic = build_anthropic_request(
            "http://localhost:11434/v1",
            "m",
            &sample_history(),
            Some("sk-anthropic-secret"),
        );
        let debug = format!("{anthropic:?}");
        assert!(!debug.contains("sk-anthropic-secret"), "Debug: {debug}");
        assert!(debug.contains("•••"), "Debug: {debug}");
        assert!(debug.contains("2023-06-01"), "Debug: {debug}");
    }

    #[test]
    fn ping_chat_messages_is_single_user_ping_turn() {
        let messages = ping_chat_messages();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, ChatRole::User);
        assert!(messages[0].is_user());
        assert_eq!(messages[0].text, "ping");
        assert_eq!(messages[0], ChatMsg::user("ping"));
    }

    #[test]
    fn openai_request_is_exact_with_bearer_and_skips_error_rows() {
        let parts = build_openai_request(
            "http://localhost:11434/v1/",
            "gpt-4o",
            &sample_history(),
            Some("sk-test"),
        );
        assert_eq!(parts.url, "http://localhost:11434/v1/chat/completions");
        assert_eq!(
            parts.headers,
            vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Authorization".to_string(), "Bearer sk-test".to_string()),
            ]
        );
        let body: serde_json::Value = serde_json::from_str(&parts.body).expect("body json");
        assert_eq!(
            body,
            json!({
                "model": "gpt-4o",
                "messages": [
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "content": "hello"},
                ],
                "max_completion_tokens": 4096,
            })
        );
    }

    #[test]
    fn openai_request_without_key_sends_no_auth_header() {
        for key in [None, Some(""), Some("   ")] {
            let parts = build_openai_request(
                "http://localhost:1234/v1",
                "local-model",
                &sample_history(),
                key,
            );
            assert_eq!(parts.url, "http://localhost:1234/v1/chat/completions");
            assert_eq!(
                parts.headers,
                vec![("Content-Type".to_string(), "application/json".to_string())],
                "key {key:?}"
            );
        }
    }

    #[test]
    fn anthropic_request_is_exact_blocks_headers_and_no_system() {
        let parts = build_anthropic_request(
            "https://api.anthropic.com/v1",
            "claude-sonnet-5-5",
            &sample_history(),
            Some("sk-ant"),
        );
        assert_eq!(parts.url, "https://api.anthropic.com/v1/messages");
        assert_eq!(
            parts.headers,
            vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("x-api-key".to_string(), "sk-ant".to_string()),
                (
                    "anthropic-version".to_string(),
                    "2023-06-01".to_string()
                ),
            ]
        );
        let body: serde_json::Value = serde_json::from_str(&parts.body).expect("body json");
        assert_eq!(
            body,
            json!({
                "model": "claude-sonnet-5-5",
                "max_tokens": 4096,
                "messages": [
                    {"role": "user", "content": [{"type": "text", "text": "hi"}]},
                    {"role": "assistant", "content": [{"type": "text", "text": "hello"}]},
                ],
            })
        );
        // No system source exists in ChatMsg (Phase 1), so no
        // top-level `system`, and no stream/tools anywhere.
        assert!(body.get("system").is_none(), "body: {body}");
        assert!(body.get("stream").is_none(), "body: {body}");
        assert!(body.get("tools").is_none(), "body: {body}");
    }

    #[test]
    fn anthropic_request_without_key_keeps_version_header_only() {
        let parts = build_anthropic_request(
            "http://127.0.0.1:9999/v1",
            "claude-sonnet-5-5",
            &sample_history(),
            None,
        );
        assert_eq!(
            parts.headers,
            vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                (
                    "anthropic-version".to_string(),
                    "2023-06-01".to_string()
                ),
            ]
        );
    }

    #[test]
    fn builders_never_put_crlf_key_into_a_header() {
        let evil = "sk-test\r\nInjected: yes";
        let openai = build_openai_request("http://localhost:1/v1", "m", &[], Some(evil));
        assert!(
            openai.headers.iter().all(|(_, v)| !v.contains("Injected")),
            "{:?}",
            openai.headers
        );
        let anthropic = build_anthropic_request("http://localhost:1/v1", "m", &[], Some(evil));
        assert!(
            anthropic.headers.iter().all(|(_, v)| !v.contains("Injected")),
            "{:?}",
            anthropic.headers
        );
    }

    // -- log-safe header / error redaction -------------------------------------

    #[test]
    fn redacted_headers_and_contains_secret_table() {
        fn hdrs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect()
        }
        // (input, expected redacted output, contains_secret_material)
        let cases: Vec<(Vec<(String, String)>, Vec<(String, String)>, bool)> = vec![
            (hdrs(&[]), hdrs(&[]), false),
            (
                hdrs(&[
                    ("Content-Type", "application/json"),
                    ("Authorization", "Bearer sk-123"),
                    ("AUTHORIZATION", "Bearer sk-456"),
                    ("x-api-key", "sk-ant-1"),
                    ("X-API-KEY", "sk-ant-2"),
                    ("Api-Key", "sk-789"),
                    ("API-KEY", ""),
                    ("authorization", ""),
                    ("x-api-key", ""),
                    ("anthropic-version", "2023-06-01"),
                    ("Authorization-Extra", "Bearer not-a-sensitive-name"),
                    ("X-Custom", "Authorization: Bearer verbatim"),
                    ("X-Empty", ""),
                ]),
                hdrs(&[
                    ("Content-Type", "application/json"),
                    ("Authorization", "[redacted]"),
                    ("AUTHORIZATION", "[redacted]"),
                    ("x-api-key", "[redacted]"),
                    ("X-API-KEY", "[redacted]"),
                    ("Api-Key", "[redacted]"),
                    // Empty sensitive values stay empty (documented).
                    ("API-KEY", ""),
                    ("authorization", ""),
                    ("x-api-key", ""),
                    ("anthropic-version", "2023-06-01"),
                    ("Authorization-Extra", "Bearer not-a-sensitive-name"),
                    ("X-Custom", "Authorization: Bearer verbatim"),
                    ("X-Empty", ""),
                ]),
                true,
            ),
            // Only empty sensitive values: nothing redacted, and
            // no secret material present.
            (
                hdrs(&[
                    ("Authorization", ""),
                    ("x-api-key", ""),
                    ("api-key", ""),
                    ("Content-Type", "text/plain"),
                ]),
                hdrs(&[
                    ("Authorization", ""),
                    ("x-api-key", ""),
                    ("api-key", ""),
                    ("Content-Type", "text/plain"),
                ]),
                false,
            ),
            // Order preserved, sensitive header in the middle.
            (
                hdrs(&[("B", "2"), ("x-api-key", "secret"), ("A", "1")]),
                hdrs(&[("B", "2"), ("x-api-key", "[redacted]"), ("A", "1")]),
                true,
            ),
            // Surrounding whitespace in the name is ignored for
            // matching (documented); a whitespace-only value is
            // non-empty, so it is redacted and counts as material.
            // The name itself is preserved verbatim.
            (
                hdrs(&[(" authorization ", " ")]),
                hdrs(&[(" authorization ", "[redacted]")]),
                true,
            ),
            // Near-miss names are not sensitive: no prefix or
            // substring matching.
            (
                hdrs(&[
                    ("Authorizations", "Bearer x"),
                    ("x-api-keys", "y"),
                    ("api-key-extra", "z"),
                ]),
                hdrs(&[
                    ("Authorizations", "Bearer x"),
                    ("x-api-keys", "y"),
                    ("api-key-extra", "z"),
                ]),
                false,
            ),
        ];
        for (input, expected, contains) in &cases {
            assert_eq!(
                redacted_headers_for_log(input),
                *expected,
                "redacted output for {input:?}"
            );
            assert_eq!(
                contains_secret_material(input),
                *contains,
                "contains_secret_material for {input:?}"
            );
        }
        // The builders' own headers round-trip through the redactor.
        let openai = build_openai_request(
            "http://localhost:11434/v1",
            "m",
            &sample_history(),
            Some("sk-test"),
        );
        assert_eq!(
            redacted_headers_for_log(&openai.headers),
            vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Authorization".to_string(), "[redacted]".to_string()),
            ]
        );
        assert!(contains_secret_material(&openai.headers));
        let anthropic = build_anthropic_request(
            "http://localhost:11434/v1",
            "m",
            &sample_history(),
            None,
        );
        assert!(!contains_secret_material(&anthropic.headers));
        assert_eq!(
            redacted_headers_for_log(&anthropic.headers),
            anthropic.headers,
            "keyless request needs no redaction"
        );
    }

    #[test]
    fn sanitize_error_for_log_table_longest_first_empty_and_exact() {
        let cases: &[(&str, &[&str], &str)] = &[
            (
                "failed with key sk-12345 end",
                &["sk-12345"],
                "failed with key [redacted] end",
            ),
            (
                "sk-1 and sk-1 again",
                &["sk-1"],
                "[redacted] and [redacted] again",
            ),
            ("nothing to hide", &["sk-12345"], "nothing to hide"),
            ("nothing to hide", &[], "nothing to hide"),
            // Empty secrets are ignored: no empty-pattern splice.
            ("abc", &[""], "abc"),
            ("abc", &["", "b"], "a[redacted]c"),
            ("abc", &["", ""], "abc"),
            ("", &["secret"], ""),
            // Overlapping secrets, longest-first in *both* caller
            // orders (shorter-first would leak "123" / a suffix).
            (
                "leaked secret123!",
                &["secret", "secret123"],
                "leaked [redacted]!",
            ),
            (
                "leaked secret123!",
                &["secret123", "secret"],
                "leaked [redacted]!",
            ),
            (
                "value sk-live-98765 end",
                &["sk-live", "sk-live-98765"],
                "value [redacted] end",
            ),
            (
                "token=sk-12345;",
                &["12345", "sk-12345"],
                "token=[redacted];",
            ),
            // Secret matching is exact and case-sensitive.
            (
                "Key SK-ABC and sk-abc",
                &["sk-abc"],
                "Key SK-ABC and [redacted]",
            ),
            // Duplicate secrets are harmless.
            ("abcabc", &["abc", "abc"], "[redacted][redacted]"),
            // Absent secret: text unchanged.
            ("short", &["a-very-long-secret-that-is-absent"], "short"),
        ];
        for &(text, secrets, expected) in cases {
            assert_eq!(
                sanitize_error_for_log(text, secrets),
                *expected,
                "text {text:?} secrets {secrets:?}"
            );
        }
    }

    #[test]
    fn sanitize_error_for_log_truncates_to_500_chars_after_replacement() {
        // Plain truncation with no secrets.
        let long = "x".repeat(600);
        let out = sanitize_error_for_log(&long, &[]);
        assert_eq!(out.chars().count(), 500);
        assert!(out.chars().all(|c| c == 'x'));
        // Unicode-safe: 500 *chars*, never splitting a UTF-8 char
        // ("é" is 2 bytes, so 500 chars = 1000 bytes).
        let unicode = "é".repeat(600);
        let out = sanitize_error_for_log(&unicode, &["absent"]);
        assert_eq!(out.chars().count(), 500);
        assert_eq!(out.len(), 1000);
        assert!(out.chars().all(|c| c == 'é'));
        // Replacement happens *before* truncation: the secret
        // straddles the original char-500 boundary, but the
        // substituted marker is what gets truncated to "["
        // (truncating first would leave a lone "S").
        let text = format!("{}SECRET{}", "a".repeat(499), "b".repeat(100));
        let out = sanitize_error_for_log(&text, &["SECRET"]);
        assert_eq!(out, format!("{}[", "a".repeat(499)));
        assert_eq!(out.chars().count(), 500);
        // A leading secret expands to the 10-char marker, then
        // truncation fills the remainder with following chars.
        let text = format!("SECRET{}", "x".repeat(600));
        let out = sanitize_error_for_log(&text, &["SECRET"]);
        assert_eq!(out, format!("[redacted]{}", "x".repeat(490)));
        assert_eq!(out.chars().count(), 500);
    }

    #[test]
    fn redact_key_param_in_text_url_bearer_no_secret_and_overlaps() {
        let cases: &[(&str, &str)] = &[
            // URL key param in the middle: value ends at '&'.
            (
                "https://example.test/v1?model=g&api_key=sk-123&stream=true",
                "https://example.test/v1?model=g&api_key=[redacted]&stream=true",
            ),
            // URL key param at the end, and at the start of the text.
            (
                "https://example.test/v1?a=1&key=sk-123",
                "https://example.test/v1?a=1&key=[redacted]",
            ),
            ("key=abc", "key=[redacted]"),
            // All name spellings; name casing is preserved.
            ("?ApiKey=ABC123&x=1", "?ApiKey=[redacted]&x=1"),
            ("failed KEY=ABC end", "failed KEY=[redacted] end"),
            // '"' also ends a value (e.g. a quoted URL).
            (
                "\"https://x.test/?key=abc\"",
                "\"https://x.test/?key=[redacted]\"",
            ),
            // Bearer header text: scheme casing/spacing preserved,
            // following words untouched.
            (
                "Authorization: Bearer sk-123 rest",
                "Authorization: Bearer [redacted] rest",
            ),
            (
                "authorization: bearer   tok123\nnext",
                "authorization: bearer   [redacted]\nnext",
            ),
            // No secrets: unchanged.
            (
                "https://x.test/?page=2&other=abc plain text",
                "https://x.test/?page=2&other=abc plain text",
            ),
            ("", ""),
            // Empty values / token-less Bearer: nothing to hide.
            ("?key=&api_key= &apikey=", "?key=&api_key= &apikey="),
            ("Bearer", "Bearer"),
            ("Bearer   ", "Bearer   "),
            // Near misses inside longer identifiers: unchanged.
            ("monkey=banana keys=abc mykey=abc", "monkey=banana keys=abc mykey=abc"),
            // Overlaps: each match consumed once, leftmost wins.
            (
                "?key=one&api_key=two&apikey=three",
                "?key=[redacted]&api_key=[redacted]&apikey=[redacted]",
            ),
            ("Bearer key=abc", "Bearer [redacted]"),
            ("key=Bearer abc", "key=[redacted] abc"),
            // Already-redacted text is stable.
            (
                "key=[redacted] Bearer [redacted]",
                "key=[redacted] Bearer [redacted]",
            ),
            // Unicode: char-index scan, multibyte values consumed.
            (
                "café 🔑 key=sécret🔑 end Bearer tøken done",
                "café 🔑 key=[redacted] end Bearer [redacted] done",
            ),
        ];
        for &(text, expected) in cases {
            assert_eq!(redact_key_param_in_text(text), expected, "text {text:?}");
        }
    }

    // -- response parsers ------------------------------------------------------

    #[test]
    fn parse_openai_response_extracts_string_and_array_content() {
        assert_eq!(
            parse_openai_response(
                r#"{"choices":[{"message":{"content":"ready"},"finish_reason":"stop"}]}"#
            ),
            Ok("ready".to_string())
        );
        // Web W2 shape: array parts join; text.value is unwrapped.
        assert_eq!(
            parse_openai_response(
                r#"{"choices":[{"message":{"content":[
                    {"type":"text","text":"First "},
                    {"type":"output_text","text":{"value":"second"}}
                ]}}]}"#
            ),
            Ok("First second".to_string())
        );
        assert_eq!(
            parse_openai_response(r#"{"choices":[{"message":{"content":""}}]}"#),
            Ok(String::new())
        );
    }

    #[test]
    fn parse_openai_response_error_shape_truncates_to_200_chars() {
        assert_eq!(
            parse_openai_response(r#"{"error":{"message":"Model is unavailable"}}"#),
            Err(AiError::Transport("Model is unavailable".to_string()))
        );
        let long = "x".repeat(300);
        let raw = format!(r#"{{"error":{{"message":"{long}"}}}}"#);
        match parse_openai_response(&raw) {
            Err(AiError::Transport(message)) => {
                assert_eq!(message.chars().count(), 200);
                assert!(message.chars().all(|c| c == 'x'));
            }
            other => panic!("expected truncated Transport, got {other:?}"),
        }
    }

    #[test]
    fn parse_openai_response_malformed_and_missing_shapes_are_transport() {
        for raw in [
            "{not json",
            "",
            r#"{"choices":[]}"#,
            r#"{"nope":1}"#,
            r#"{"choices":[{"message":{}}]}"#,
            r#"{"choices":[{"message":{"content":null}}]}"#,
        ] {
            match parse_openai_response(raw) {
                Err(AiError::Transport(_)) => {}
                other => panic!("expected Transport for {raw:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn parse_anthropic_response_joins_text_blocks_only() {
        assert_eq!(
            parse_anthropic_response(
                r#"{"content":[{"type":"text","text":"ok"},{"type":"tool_use","id":"t1","name":"x","input":{}}],"stop_reason":"tool_use"}"#
            ),
            Ok("ok".to_string())
        );
        assert_eq!(
            parse_anthropic_response(r#"{"content":"hi","stop_reason":"end_turn"}"#),
            Ok("hi".to_string())
        );
        assert_eq!(
            parse_anthropic_response(
                r#"{"content":[{"type":"text","text":"a"},{"type":"thinking","thinking":"skip"},{"type":"text","text":"b"}]}"#
            ),
            Ok("ab".to_string())
        );
    }

    #[test]
    fn parse_anthropic_response_error_and_malformed_are_transport() {
        assert_eq!(
            parse_anthropic_response(
                r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#
            ),
            Err(AiError::Transport("Overloaded".to_string()))
        );
        for raw in ["{nope", "", r#"{"stop_reason":"end_turn"}"#, r#"{"content":42}"#] {
            match parse_anthropic_response(raw) {
                Err(AiError::Transport(_)) => {}
                other => panic!("expected Transport for {raw:?}, got {other:?}"),
            }
        }
    }

    // -- usage parsers -----------------------------------------------------------

    #[test]
    fn parse_openai_usage_golden_body() {
        // `usage` is a sibling of `choices`, as in the response
        // fixtures above; `total_tokens` is ignored.
        assert_eq!(
            parse_openai_usage(
                r#"{"choices":[{"message":{"content":"ready"},"finish_reason":"stop"}],"usage":{"prompt_tokens":17,"completion_tokens":42,"total_tokens":59}}"#
            ),
            Some((17, 42))
        );
        assert_eq!(
            parse_openai_usage(r#"{"usage":{"prompt_tokens":0,"completion_tokens":0}}"#),
            Some((0, 0))
        );
    }

    #[test]
    fn parse_anthropic_usage_golden_body() {
        // `usage` is a sibling of `content`, as in the response
        // fixtures above.
        assert_eq!(
            parse_anthropic_usage(
                r#"{"content":[{"type":"text","text":"ok"}],"usage":{"input_tokens":11,"output_tokens":7}}"#
            ),
            Some((11, 7))
        );
        assert_eq!(
            parse_anthropic_usage(r#"{"usage":{"input_tokens":0,"output_tokens":0}}"#),
            Some((0, 0))
        );
    }

    #[test]
    fn parse_usage_counts_dispatches_on_provider_with_openai_default() {
        let openai = r#"{"usage":{"prompt_tokens":17,"completion_tokens":42}}"#;
        let anthropic = r#"{"usage":{"input_tokens":11,"output_tokens":7}}"#;
        assert_eq!(parse_usage_counts(openai, "openai"), Some((17, 42)));
        assert_eq!(parse_usage_counts(anthropic, "anthropic"), Some((11, 7)));
        // `from_provider_str` trimming/case-folding applies.
        assert_eq!(parse_usage_counts(anthropic, " ANTHROPIC "), Some((11, 7)));
        // OpenAI default: compatible/preset/unknown/empty providers
        // take the OpenAI shape and reject the Anthropic one.
        for provider in ["compatible", "ollama", "openrouter", "something-else", ""] {
            assert_eq!(
                parse_usage_counts(openai, provider),
                Some((17, 42)),
                "provider {provider:?}"
            );
            assert_eq!(parse_usage_counts(anthropic, provider), None, "provider {provider:?}");
        }
        assert_eq!(parse_usage_counts(openai, "anthropic"), None);
    }

    #[test]
    fn parse_usage_missing_partial_or_malformed_is_none() {
        for raw in [
            "{not json",
            "",
            r#"{"choices":[{"message":{"content":"ready"}}]}"#,
            r#"{"usage":null}"#,
            r#"{"usage":42}"#,
            // Missing either count: never a partial pair.
            r#"{"usage":{"prompt_tokens":17}}"#,
            r#"{"usage":{"completion_tokens":42}}"#,
            r#"{"usage":{}}"#,
        ] {
            assert_eq!(parse_openai_usage(raw), None, "openai {raw:?}");
        }
        for raw in [
            "{not json",
            "",
            r#"{"content":[{"type":"text","text":"ok"}]}"#,
            r#"{"usage":null}"#,
            r#"{"usage":"nope"}"#,
            r#"{"usage":{"input_tokens":11}}"#,
            r#"{"usage":{"output_tokens":7}}"#,
            r#"{"usage":{}}"#,
        ] {
            assert_eq!(parse_anthropic_usage(raw), None, "anthropic {raw:?}");
        }
    }

    #[test]
    fn parse_usage_rejects_negative_float_and_string_counts() {
        for raw in [
            r#"{"usage":{"prompt_tokens":-1,"completion_tokens":42}}"#,
            r#"{"usage":{"prompt_tokens":17,"completion_tokens":-42}}"#,
            r#"{"usage":{"prompt_tokens":17.5,"completion_tokens":42}}"#,
            r#"{"usage":{"prompt_tokens":17,"completion_tokens":42.0}}"#,
            r#"{"usage":{"prompt_tokens":"17","completion_tokens":42}}"#,
            r#"{"usage":{"prompt_tokens":17,"completion_tokens":"42"}}"#,
            r#"{"usage":{"prompt_tokens":true,"completion_tokens":42}}"#,
            r#"{"usage":{"prompt_tokens":17,"completion_tokens":null}}"#,
        ] {
            assert_eq!(parse_openai_usage(raw), None, "openai {raw:?}");
        }
        for raw in [
            r#"{"usage":{"input_tokens":-11,"output_tokens":7}}"#,
            r#"{"usage":{"input_tokens":11,"output_tokens":-7}}"#,
            r#"{"usage":{"input_tokens":11.5,"output_tokens":7}}"#,
            r#"{"usage":{"input_tokens":11,"output_tokens":7.0}}"#,
            r#"{"usage":{"input_tokens":"11","output_tokens":7}}"#,
            r#"{"usage":{"input_tokens":11,"output_tokens":"7"}}"#,
            r#"{"usage":{"input_tokens":false,"output_tokens":7}}"#,
            r#"{"usage":{"input_tokens":11,"output_tokens":null}}"#,
        ] {
            assert_eq!(parse_anthropic_usage(raw), None, "anthropic {raw:?}");
        }
    }

    // -- choice / content-block count parsers ------------------------------------

    #[test]
    fn parse_openai_choice_count_golden_body() {
        // `choices` is the sibling of `usage` in the usage golden
        // body above; only the array length is counted.
        assert_eq!(
            parse_openai_choice_count(
                r#"{"choices":[{"message":{"content":"ready"},"finish_reason":"stop"}],"usage":{"prompt_tokens":17,"completion_tokens":42,"total_tokens":59}}"#
            ),
            Some(1)
        );
        assert_eq!(
            parse_openai_choice_count(
                r#"{"choices":[{"message":{"content":"a"}},{"message":{"content":"b"}},{"message":{"content":"c"}}]}"#
            ),
            Some(3)
        );
        assert_eq!(parse_openai_choice_count(r#"{"choices":[]}"#), Some(0));
        // Elements are not inspected: non-object entries still count.
        assert_eq!(parse_openai_choice_count(r#"{"choices":[42,null]}"#), Some(2));
    }

    #[test]
    fn parse_anthropic_content_block_count_golden_body() {
        // `content` is the sibling of `usage` in the usage golden
        // body above; only the array length is counted.
        assert_eq!(
            parse_anthropic_content_block_count(
                r#"{"content":[{"type":"text","text":"ok"}],"usage":{"input_tokens":11,"output_tokens":7}}"#
            ),
            Some(1)
        );
        assert_eq!(
            parse_anthropic_content_block_count(
                r#"{"content":[{"type":"text","text":"a"},{"type":"thinking","thinking":"skip"},{"type":"tool_use","id":"toolu_1","name":"f","input":{}}]}"#
            ),
            Some(3)
        );
        assert_eq!(
            parse_anthropic_content_block_count(r#"{"content":[]}"#),
            Some(0)
        );
    }

    #[test]
    fn parse_choice_counts_missing_non_array_or_malformed_is_none() {
        for raw in [
            "{not json",
            "",
            "[]",
            r#"{"usage":{"prompt_tokens":17,"completion_tokens":42}}"#,
            r#"{"choices":null}"#,
            r#"{"choices":{}}"#,
            r#"{"choices":"nope"}"#,
            r#"{"choices":42}"#,
            r#"{"choices":true}"#,
            // The Anthropic shape is not an OpenAI choices array.
            r#"{"content":[{"type":"text","text":"ok"}]}"#,
        ] {
            assert_eq!(parse_openai_choice_count(raw), None, "openai {raw:?}");
        }
        for raw in [
            "{not json",
            "",
            "[]",
            r#"{"usage":{"input_tokens":11,"output_tokens":7}}"#,
            r#"{"content":null}"#,
            r#"{"content":{}}"#,
            // String content: valid for `parse_anthropic_response`,
            // but a non-array here, so no count.
            r#"{"content":"hi"}"#,
            r#"{"content":42}"#,
            r#"{"content":true}"#,
            // The OpenAI shape is not an Anthropic content array.
            r#"{"choices":[{"message":{"content":"ready"}}]}"#,
        ] {
            assert_eq!(
                parse_anthropic_content_block_count(raw),
                None,
                "anthropic {raw:?}"
            );
        }
    }

    // -- finish / stop reason parsers ---------------------------------------------

    #[test]
    fn parse_openai_finish_reason_golden_body() {
        // `finish_reason` is a sibling of `message` in the first
        // choice of the choice-count golden body above.
        assert_eq!(
            parse_openai_finish_reason(
                r#"{"choices":[{"message":{"content":"ready"},"finish_reason":"stop"}],"usage":{"prompt_tokens":17,"completion_tokens":42,"total_tokens":59}}"#
            ),
            Some("stop".to_string())
        );
        assert_eq!(
            parse_openai_finish_reason(r#"{"choices":[{"finish_reason":"length"}]}"#),
            Some("length".to_string())
        );
        assert_eq!(
            parse_openai_finish_reason(r#"{"choices":[{"finish_reason":"tool_calls"}]}"#),
            Some("tool_calls".to_string())
        );
        // Only the first choice is inspected.
        assert_eq!(
            parse_openai_finish_reason(
                r#"{"choices":[{"finish_reason":"stop"},{"finish_reason":"length"}]}"#
            ),
            Some("stop".to_string())
        );
    }

    #[test]
    fn parse_anthropic_stop_reason_golden_body() {
        // `stop_reason` is a sibling of `content` at the top level.
        assert_eq!(
            parse_anthropic_stop_reason(
                r#"{"content":[{"type":"text","text":"ok"}],"stop_reason":"tool_use"}"#
            ),
            Some("tool_use".to_string())
        );
        assert_eq!(
            parse_anthropic_stop_reason(r#"{"content":"hi","stop_reason":"end_turn"}"#),
            Some("end_turn".to_string())
        );
        assert_eq!(
            parse_anthropic_stop_reason(r#"{"stop_reason":"max_tokens"}"#),
            Some("max_tokens".to_string())
        );
    }

    #[test]
    fn parse_finish_reasons_null_missing_or_malformed_is_none() {
        for raw in [
            "{not json",
            "",
            "[]",
            "{}",
            r#"{"choices":null}"#,
            r#"{"choices":{}}"#,
            r#"{"choices":"stop"}"#,
            r#"{"choices":[]}"#,
            r#"{"choices":[42]}"#,
            r#"{"choices":[{}]}"#,
            // `null` finish_reason: intermediate streaming chunks.
            r#"{"choices":[{"delta":{},"finish_reason":null}]}"#,
            r#"{"choices":[{"finish_reason":""}]}"#,
            r#"{"choices":[{"finish_reason":42}]}"#,
            r#"{"choices":[{"finish_reason":true}]}"#,
            r#"{"choices":[{"finish_reason":{}}]}"#,
            r#"{"choices":[{"finish_reason":[]}]}"#,
            // The Anthropic shape is not an OpenAI finish reason.
            r#"{"stop_reason":"end_turn"}"#,
        ] {
            assert_eq!(parse_openai_finish_reason(raw), None, "openai {raw:?}");
        }
        for raw in [
            "{not json",
            "",
            "[]",
            "{}",
            r#"{"content":[{"type":"text","text":"ok"}]}"#,
            r#"{"stop_reason":null}"#,
            r#"{"stop_reason":""}"#,
            r#"{"stop_reason":42}"#,
            r#"{"stop_reason":true}"#,
            r#"{"stop_reason":{}}"#,
            r#"{"stop_reason":[]}"#,
            // The OpenAI shape is not an Anthropic stop reason.
            r#"{"choices":[{"message":{"content":"ready"},"finish_reason":"stop"}]}"#,
        ] {
            assert_eq!(
                parse_anthropic_stop_reason(raw),
                None,
                "anthropic {raw:?}"
            );
        }
    }

    // -- SSE streaming (pure parser + streaming builder) -------------------------

    fn openai_sse_fixture() -> &'static str {
        r#": keepalive

id: 1
data: {"choices":[{"delta":{"role":"assistant","content":""}}]}

data: {"choices":[{"delta":{"content":"Hel"}}]}

data: {"choices":[{"delta":{"content":[{"type":"text","text":"l"},{"type":"output_text","text":{"value":"o"}}]}}]}

data: {"choices":[{"delta":{},"finish_reason":"stop"}]}

data: [DONE]
data: {"choices":[{"delta":{"content":"ignored"}}]}
"#
    }

    fn anthropic_sse_fixture() -> &'static str {
        r#"event: message_start
data: {"type":"message_start","message":{"id":"msg_1","content":[]}}

event: ping
data: {"type":"ping"}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"skip"}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: message_stop
data: {"type":"message_stop"}
"#
    }

    fn feed_sse_char_by_char(text: &str, provider: SseProvider) -> Vec<String> {
        let mut parser = SseParser::new(provider);
        let mut pieces = Vec::new();
        for (index, ch) in text.char_indices() {
            pieces.extend(parser.feed(&text[index..index + ch.len_utf8()]));
        }
        pieces.extend(parser.finish());
        assert_eq!(parser.take_error(), None);
        pieces
    }

    fn feed_sse_split_at(text: &str, provider: SseProvider, split: usize) -> Vec<String> {
        let mut parser = SseParser::new(provider);
        let mut pieces = parser.feed(&text[..split]);
        pieces.extend(parser.feed(&text[split..]));
        pieces.extend(parser.finish());
        pieces
    }

    #[test]
    fn openai_streaming_request_only_adds_stream_true() {
        let plain = build_openai_request(
            "http://localhost:11434/v1/",
            "gpt-4o",
            &sample_history(),
            Some("sk-test"),
        );
        let streaming = build_openai_request_streaming(
            "http://localhost:11434/v1/",
            "gpt-4o",
            &sample_history(),
            Some("sk-test"),
        );
        assert_eq!(streaming.url, plain.url);
        assert_eq!(streaming.headers, plain.headers);
        assert!(
            !plain.body.contains("\"stream\":true"),
            "non-streaming body unchanged: {}",
            plain.body
        );
        assert!(
            streaming.body.contains("\"stream\":true"),
            "streaming body: {}",
            streaming.body
        );
        let plain_body: serde_json::Value =
            serde_json::from_str(&plain.body).expect("plain body json");
        assert_eq!(
            plain_body,
            json!({
                "model": "gpt-4o",
                "messages": [
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "content": "hello"},
                ],
                "max_completion_tokens": 4096,
            })
        );
        let streaming_body: serde_json::Value =
            serde_json::from_str(&streaming.body).expect("streaming body json");
        assert_eq!(
            streaming_body,
            json!({
                "model": "gpt-4o",
                "messages": [
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "content": "hello"},
                ],
                "max_completion_tokens": 4096,
                "stream": true,
            })
        );
    }

    #[test]
    fn openai_request_with_tools_empty_tools_is_byte_identical_to_plain() {
        let plain = build_openai_request(
            "http://localhost:11434/v1/",
            "gpt-4o",
            &sample_history(),
            Some("sk-test"),
        );
        let with_empty_tools = build_openai_request_with_tools(
            "http://localhost:11434/v1/",
            "gpt-4o",
            &sample_history(),
            Some("sk-test"),
            &[],
        );
        // Equality of the whole (url, headers, body) triple, and of
        // the body bytes in particular: empty tools inserts no
        // `tools`/`tool_choice` keys.
        assert_eq!(
            (
                with_empty_tools.url.clone(),
                with_empty_tools.headers.clone(),
                with_empty_tools.body.clone()
            ),
            (plain.url.clone(), plain.headers.clone(), plain.body.clone())
        );
        assert_eq!(with_empty_tools, plain);
        assert_eq!(with_empty_tools.body, plain.body);
    }

    #[test]
    fn openai_request_with_tools_inserts_tools_and_auto_tool_choice() {
        let tools = vec![json!({
            "type": "function",
            "function": {
                "name": "add_track",
                "parameters": {
                    "type": "object",
                    "properties": {"trackId": {"type": "string"}},
                    "required": ["trackId"],
                },
            },
        })];
        let parts = build_openai_request_with_tools(
            "http://localhost:11434/v1/",
            "gpt-4o",
            &sample_history(),
            Some("sk-test"),
            &tools,
        );
        assert_eq!(parts.url, "http://localhost:11434/v1/chat/completions");
        assert_eq!(
            parts.headers,
            vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Authorization".to_string(), "Bearer sk-test".to_string()),
            ]
        );
        let body: serde_json::Value = serde_json::from_str(&parts.body).expect("body json");
        assert_eq!(
            body.get("tools").cloned(),
            Some(serde_json::Value::Array(tools.clone())),
            "body: {body}"
        );
        assert_eq!(
            body.get("tool_choice").and_then(|v| v.as_str()),
            Some("auto"),
            "body: {body}"
        );
        assert_eq!(
            body,
            json!({
                "model": "gpt-4o",
                "messages": [
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "content": "hello"},
                ],
                "max_completion_tokens": 4096,
                "tools": tools,
                "tool_choice": "auto",
            })
        );
        assert!(body.get("stream").is_none(), "body: {body}");
    }

    #[test]
    fn anthropic_request_with_tools_empty_tools_is_byte_identical_to_plain() {
        let plain = build_anthropic_request(
            "https://api.anthropic.com/v1",
            "claude-sonnet-5-5",
            &sample_history(),
            Some("sk-ant"),
        );
        let with_empty_tools = build_anthropic_request_with_tools(
            "https://api.anthropic.com/v1",
            "claude-sonnet-5-5",
            &sample_history(),
            Some("sk-ant"),
            &[],
        );
        // Equality of the whole (url, headers, body) triple, and of
        // the body bytes in particular: empty tools inserts no
        // `tools`/`tool_choice` keys.
        assert_eq!(
            (
                with_empty_tools.url.clone(),
                with_empty_tools.headers.clone(),
                with_empty_tools.body.clone()
            ),
            (plain.url.clone(), plain.headers.clone(), plain.body.clone())
        );
        assert_eq!(with_empty_tools, plain);
        assert_eq!(with_empty_tools.body, plain.body);
    }

    #[test]
    fn anthropic_request_with_tools_inserts_tools_verbatim_without_tool_choice() {
        let tools = vec![json!({
            "name": "add_track",
            "description": "Add a track to the timeline",
            "input_schema": {
                "type": "object",
                "properties": {"trackId": {"type": "string"}},
                "required": ["trackId"],
            },
        })];
        let parts = build_anthropic_request_with_tools(
            "https://api.anthropic.com/v1",
            "claude-sonnet-5-5",
            &sample_history(),
            Some("sk-ant"),
            &tools,
        );
        assert_eq!(parts.url, "https://api.anthropic.com/v1/messages");
        assert_eq!(
            parts.headers,
            vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("x-api-key".to_string(), "sk-ant".to_string()),
                (
                    "anthropic-version".to_string(),
                    "2023-06-01".to_string()
                ),
            ]
        );
        let body: serde_json::Value = serde_json::from_str(&parts.body).expect("body json");
        assert_eq!(
            body.get("tools").cloned(),
            Some(serde_json::Value::Array(tools.clone())),
            "body: {body}"
        );
        // Deliberate difference from the OpenAI helper: only the
        // `tools` key is inserted — no `tool_choice` (Anthropic's
        // default is already `auto` when tools are present).
        assert!(body.get("tool_choice").is_none(), "body: {body}");
        assert_eq!(
            body,
            json!({
                "model": "claude-sonnet-5-5",
                "max_tokens": 4096,
                "messages": [
                    {"role": "user", "content": [{"type": "text", "text": "hi"}]},
                    {"role": "assistant", "content": [{"type": "text", "text": "hello"}]},
                ],
                "tools": tools,
            })
        );
        assert!(body.get("stream").is_none(), "body: {body}");
        assert!(body.get("system").is_none(), "body: {body}");
    }

    #[test]
    fn sse_openai_deltas_done_array_parts_and_keepalives() {
        let text = openai_sse_fixture();
        let expected = vec!["Hel".to_string(), "lo".to_string()];
        // Role-only chunk (empty content) and finish chunk yield
        // nothing; array-part delta content joins ("l" + "o");
        // everything after [DONE] is ignored.
        assert_eq!(parse_sse_openai_events(text), Ok(expected.clone()));
        assert_eq!(
            parse_sse_events(text, SseProvider::OpenAi),
            Ok(expected.clone())
        );
        assert_eq!(
            feed_sse_char_by_char(text, SseProvider::OpenAi),
            expected
        );
        let defaulted = SseParser::default();
        assert_eq!(defaulted.provider, SseProvider::OpenAi);
        assert!(defaulted.buffer.is_empty());
        assert!(!defaulted.is_done());
    }

    #[test]
    fn sse_anthropic_content_block_deltas_only() {
        let text = anthropic_sse_fixture();
        let expected = vec!["Hel".to_string(), "lo".to_string()];
        assert_eq!(
            parse_sse_events(text, SseProvider::Anthropic),
            Ok(expected.clone())
        );
        assert_eq!(parse_sse_anthropic_events(text), Ok(expected.clone()));
        assert_eq!(
            feed_sse_char_by_char(text, SseProvider::Anthropic),
            expected
        );
        // The OpenAI shape finds no deltas in an Anthropic stream.
        assert_eq!(
            parse_sse_openai_events(text),
            Ok(Vec::<String>::new())
        );
    }

    #[test]
    fn sse_split_feed_equivalence_vs_one_shot() {
        // CRLF framing, and no trailing newline: the last delta
        // arrives only via `finish`.
        let text = "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\r\ndata: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}";
        let expected = vec!["Hello".to_string(), " world".to_string()];
        assert_eq!(parse_sse_openai_events(text), Ok(expected.clone()));
        assert_eq!(
            feed_sse_char_by_char(text, SseProvider::OpenAi),
            expected
        );
        // Every two-part split (inside `data:`, inside the JSON,
        // and between `\r` and `\n`) matches the one-shot result.
        for split in 0..=text.len() {
            if text.is_char_boundary(split) {
                assert_eq!(
                    feed_sse_split_at(text, SseProvider::OpenAi, split),
                    expected,
                    "split at {split}"
                );
            }
        }
        // Same equivalence over the Anthropic fixture, char by char
        // and at every split point of its first event.
        let anthropic = anthropic_sse_fixture();
        let anthropic_expected = vec!["Hel".to_string(), "lo".to_string()];
        assert_eq!(
            feed_sse_char_by_char(anthropic, SseProvider::Anthropic),
            anthropic_expected
        );
        for split in 0..=anthropic.len() {
            if anthropic.is_char_boundary(split) {
                assert_eq!(
                    feed_sse_split_at(anthropic, SseProvider::Anthropic, split),
                    anthropic_expected,
                    "anthropic split at {split}"
                );
            }
        }
    }

    #[test]
    fn sse_malformed_lines_skipped_error_payloads_recorded_once() {
        let mut parser = SseParser::new(SseProvider::OpenAi);
        assert_eq!(parser.take_error(), None);
        let pieces = parser.feed(
            "data: {not json}\ndata: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n",
        );
        assert_eq!(pieces, vec!["ok".to_string()]);
        assert_eq!(
            parser.take_error(),
            None,
            "malformed JSON is skipped, never recorded"
        );

        // Error-shaped payload: recorded once (first wins while
        // stored), truncated to 200 chars like the other parsers.
        let long = "x".repeat(300);
        parser.feed(&format!(
            "data: {}\n",
            json!({"error": {"message": long.clone()}})
        ));
        parser.feed("data: {\"error\":{\"message\":\"second\"}}\n");
        let recorded = parser.take_error().expect("error recorded");
        assert_eq!(recorded.chars().count(), 200);
        assert!(recorded.chars().all(|c| c == 'x'));
        assert_eq!(parser.take_error(), None, "error is taken exactly once");

        // Documented choice: recording does not stop later pieces;
        // the caller treats a taken error as fatal.
        let after = parser.feed("data: {\"choices\":[{\"delta\":{\"content\":\"after\"}}]}\n");
        assert_eq!(after, vec!["after".to_string()]);

        // One-shot: malformed lines are Ok, error shapes are Err.
        assert_eq!(
            parse_sse_openai_events(
                "data: {not json}\ndata: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n"
            ),
            Ok(vec!["ok".to_string()])
        );
        assert_eq!(
            parse_sse_openai_events("data: {\"error\":{\"message\":\"boom\"}}\n"),
            Err("boom".to_string())
        );
        let error_text = format!(
            "data: {}\ndata: {}\n",
            json!({"choices": [{"delta": {"content": "x"}}]}),
            json!({"error": {"message": long}})
        );
        match parse_sse_openai_events(&error_text) {
            Err(message) => {
                assert_eq!(message.chars().count(), 200);
                assert!(message.chars().all(|c| c == 'x'));
            }
            other => panic!("expected truncated Err, got {other:?}"),
        }
        // Anthropic error shape surfaces through its provider too.
        assert_eq!(
            parse_sse_events(
                "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n",
                SseProvider::Anthropic
            ),
            Err("Overloaded".to_string())
        );
    }

    #[test]
    fn sse_done_is_terminal_and_finish_flushes_partial_line() {
        // A line split across feeds (even inside `data:`) yields
        // nothing until terminated; `finish` flushes it.
        let mut parser = SseParser::new(SseProvider::OpenAi);
        assert!(parser.feed("da").is_empty());
        assert!(parser
            .feed("ta: {\"choices\":[{\"delta\":{\"content\":\"tail\"}}]}")
            .is_empty());
        assert!(!parser.is_done());
        assert_eq!(parser.finish(), vec!["tail".to_string()]);
        assert!(parser.finish().is_empty(), "buffer was cleared");

        // [DONE] with no trailing newline is processed by finish,
        // then the parser is terminal.
        let mut parser = SseParser::new(SseProvider::OpenAi);
        assert!(parser.feed("data: [DONE]").is_empty());
        assert!(!parser.is_done(), "unterminated line not yet processed");
        assert!(parser.finish().is_empty());
        assert!(parser.is_done());
        assert!(parser
            .feed("data: {\"choices\":[{\"delta\":{\"content\":\"late\"}}]}\n")
            .is_empty());
        assert!(parser.finish().is_empty());

        // [DONE] mid-chunk discards the rest of that chunk too.
        let mut parser = SseParser::new(SseProvider::OpenAi);
        let pieces = parser.feed(
            "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\ndata: [DONE]\ndata: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\n",
        );
        assert_eq!(pieces, vec!["a".to_string()]);
        assert!(parser.is_done());
    }

    // -- OpenAI tool-call deltas (pure parser, unwired) ------------------------

    #[test]
    fn parse_openai_tool_call_delta_golden_chunk_name_and_args_fragment() {
        // Realistic `chat.completion.chunk` shape: the opening delta
        // carries the call id + function name and the first
        // (incomplete) arguments fragment.
        assert_eq!(
            parse_openai_tool_call_delta(
                r#"{"id":"chatcmpl-123","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"role":"assistant","content":"","tool_calls":[{"index":0,"id":"call_abc123","type":"function","function":{"name":"add_track","arguments":"{\"trackId\":"}}]},"finish_reason":null}]}"#
            ),
            Some(ToolCallDelta {
                index: 0,
                id: Some("call_abc123".to_string()),
                name: Some("add_track".to_string()),
                arguments_fragment: "{\"trackId\":".to_string(),
            })
        );
        // Continuation fragment: no id/name, only the next piece of
        // the arguments string (here completing the golden JSON).
        assert_eq!(
            parse_openai_tool_call_delta(
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"t1\"}"}}]}}]}"#
            ),
            Some(ToolCallDelta {
                index: 0,
                id: None,
                name: None,
                arguments_fragment: "\"t1\"}".to_string(),
            })
        );
    }

    #[test]
    fn parse_openai_tool_call_delta_id_only_and_missing_index_defaults_to_zero() {
        // Id-only chunk (some providers send id before/without the
        // function object): name is `None`, fragment is empty.
        assert_eq!(
            parse_openai_tool_call_delta(
                r#"{"choices":[{"delta":{"tool_calls":[{"index":2,"id":"call_only"}]}}]}"#
            ),
            Some(ToolCallDelta {
                index: 2,
                id: Some("call_only".to_string()),
                name: None,
                arguments_fragment: String::new(),
            })
        );
        // Missing `index` defaults to 0 (documented choice).
        assert_eq!(
            parse_openai_tool_call_delta(
                r#"{"choices":[{"delta":{"tool_calls":[{"id":"call_x","function":{"name":"list_media","arguments":"{}"}}]}}]}"#
            ),
            Some(ToolCallDelta {
                index: 0,
                id: Some("call_x".to_string()),
                name: Some("list_media".to_string()),
                arguments_fragment: "{}".to_string(),
            })
        );
    }

    #[test]
    fn parse_openai_tool_call_delta_without_tool_calls_is_none() {
        for raw in [
            // Text-only delta: no `tool_calls` key at all.
            r#"{"choices":[{"delta":{"content":"Hel"}}]}"#,
            // Finish chunk: empty delta.
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
            // Present but empty `tool_calls` array.
            r#"{"choices":[{"delta":{"tool_calls":[]}}]}"#,
            r#"{"choices":[]}"#,
            r#"{"nope":1}"#,
        ] {
            assert_eq!(parse_openai_tool_call_delta(raw), None, "body {raw:?}");
        }
    }

    #[test]
    fn parse_openai_tool_call_delta_malformed_json_is_none() {
        for raw in [
            "{not json",
            "",
            // Truncated tool-call chunk (valid prefix, no close).
            r#"{"choices":[{"delta":{"tool_calls":[{"id":"call_x"}]}}]"#,
        ] {
            assert_eq!(parse_openai_tool_call_delta(raw), None, "body {raw:?}");
        }
    }

    // -- Anthropic tool-use deltas (pure parser, unwired) ----------------------

    #[test]
    fn parse_anthropic_tool_delta_golden_start_and_input_fragments() {
        // Realistic Anthropic streaming shape (mirroring the
        // `content_block_start` / `content_block_delta` fixtures in
        // `anthropic_sse_fixture`): the `tool_use` start block
        // carries the tool id + name and an empty `input` object,
        // so the fragment is empty.
        assert_eq!(
            parse_anthropic_tool_delta(
                r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_abc123","name":"get_weather","input":{}}}"#
            ),
            Some(AnthropicToolDelta {
                index: 1,
                id: Some("toolu_abc123".to_string()),
                name: Some("get_weather".to_string()),
                input_fragment: String::new(),
            })
        );
        // `input_json_delta` fragments: no id/name, only the next
        // raw piece of the input JSON text. Concatenating the two
        // pieces below yields `{"location": "San Francisco"}`.
        assert_eq!(
            parse_anthropic_tool_delta(
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"location\":"}}"#
            ),
            Some(AnthropicToolDelta {
                index: 1,
                id: None,
                name: None,
                input_fragment: "{\"location\":".to_string(),
            })
        );
        assert_eq!(
            parse_anthropic_tool_delta(
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":" \"San Francisco\"}"}}"#
            ),
            Some(AnthropicToolDelta {
                index: 1,
                id: None,
                name: None,
                input_fragment: " \"San Francisco\"}".to_string(),
            })
        );
    }

    #[test]
    fn parse_anthropic_tool_delta_missing_index_and_non_string_fields() {
        // Missing `index` defaults to 0 on both event kinds
        // (documented choice).
        assert_eq!(
            parse_anthropic_tool_delta(
                r#"{"type":"content_block_start","content_block":{"type":"tool_use","id":"toolu_x","name":"list_media","input":{}}}"#
            ),
            Some(AnthropicToolDelta {
                index: 0,
                id: Some("toolu_x".to_string()),
                name: Some("list_media".to_string()),
                input_fragment: String::new(),
            })
        );
        assert_eq!(
            parse_anthropic_tool_delta(
                r#"{"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{}"}}"#
            ),
            Some(AnthropicToolDelta {
                index: 0,
                id: None,
                name: None,
                input_fragment: "{}".to_string(),
            })
        );
        // A non-`u64` `index` (here a string) likewise falls back
        // to 0 via `as_u64`.
        assert_eq!(
            parse_anthropic_tool_delta(
                r#"{"type":"content_block_delta","index":"1","delta":{"type":"input_json_delta","partial_json":"{}"}}"#
            ),
            Some(AnthropicToolDelta {
                index: 0,
                id: None,
                name: None,
                input_fragment: "{}".to_string(),
            })
        );
        // Start block with a non-string id and a missing name:
        // still a delta, with both fields `None`.
        assert_eq!(
            parse_anthropic_tool_delta(
                r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":42,"input":{}}}"#
            ),
            Some(AnthropicToolDelta {
                index: 2,
                id: None,
                name: None,
                input_fragment: String::new(),
            })
        );
        // `input_json_delta` with a missing or non-string
        // `partial_json`: the fragment is `""` (documented).
        for raw in [
            r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta"}}"#,
            r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":42}}"#,
        ] {
            assert_eq!(
                parse_anthropic_tool_delta(raw),
                Some(AnthropicToolDelta {
                    index: 2,
                    id: None,
                    name: None,
                    input_fragment: String::new(),
                }),
                "body {raw:?}"
            );
        }
    }

    #[test]
    fn parse_anthropic_tool_delta_non_tool_events_are_none() {
        for raw in [
            // Text start block (the shape in `anthropic_sse_fixture`).
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            // Text / thinking deltas carry no tool input.
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"skip"}}"#,
            // A `tool_use` start without its `content_block`, and an
            // `input_json_delta` event without its `delta` object.
            r#"{"type":"content_block_start","index":1}"#,
            r#"{"type":"content_block_delta","index":1}"#,
            // Other Anthropic event types from the SSE fixture.
            r#"{"type":"message_start","message":{"id":"msg_1","content":[]}}"#,
            r#"{"type":"ping"}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"message_stop"}"#,
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
            r#"{}"#,
            r#"{"nope":1}"#,
        ] {
            assert_eq!(parse_anthropic_tool_delta(raw), None, "body {raw:?}");
        }
    }

    #[test]
    fn parse_anthropic_tool_delta_malformed_json_is_none() {
        for raw in [
            "{not json",
            "",
            // Truncated start / delta bodies (valid prefix, no close).
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_x""#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"loc""#,
        ] {
            assert_eq!(parse_anthropic_tool_delta(raw), None, "body {raw:?}");
        }
    }

    // -- chunked transfer coding (pure decoder) --------------------------------

    #[test]
    fn decode_chunked_body_single_multi_extensions_and_trailers() {
        // Single chunk.
        assert_eq!(
            decode_chunked_body(b"5\r\nhello\r\n0\r\n\r\n"),
            Ok(b"hello".to_vec())
        );
        // Multiple chunks, incl. an uppercase-hex multi-digit size
        // and leading zeros in a size line.
        assert_eq!(
            decode_chunked_body(b"5\r\nhello\r\nA\r\n0123456789\r\n005\r\n worl\r\n1\r\nd\r\n0\r\n\r\n"),
            Ok(b"hello0123456789 world".to_vec())
        );
        // Empty body is just the terminating chunk.
        assert_eq!(decode_chunked_body(b"0\r\n\r\n"), Ok(Vec::new()));
        // Extensions on data and terminating chunks are ignored;
        // trailers are skipped to the final empty line.
        assert_eq!(
            decode_chunked_body(
                b"5;foo=bar; x=y\r\nhello\r\n0;done=yes\r\nX-Trailer: one\r\nAnother: two\r\n\r\n"
            ),
            Ok(b"hello".to_vec())
        );
        // Chunk data is opaque: CRLF/CR/LF inside it survive.
        assert_eq!(
            decode_chunked_body(b"4\r\na\r\nb\r\n0\r\n\r\n"),
            Ok(b"a\r\nb".to_vec())
        );
    }

    #[test]
    fn decode_chunked_body_rejects_bad_hex_truncation_and_missing_crlf() {
        // Bad hex (first and later chunk), with offset context.
        for (raw, offset) in [
            (b"zz\r\nhello\r\n0\r\n\r\n".as_slice(), "offset 0"),
            (b"\r\nhello\r\n0\r\n\r\n".as_slice(), "offset 0"),
            (b"5\r\nhello\r\nzz\r\nx\r\n0\r\n\r\n".as_slice(), "offset 10"),
            (b"fffffffffffffffff\r\nx\r\n0\r\n\r\n".as_slice(), "offset 0"),
        ] {
            match decode_chunked_body(raw) {
                Err(message) => {
                    assert!(message.contains("invalid chunk size"), "{message}");
                    assert!(message.contains(offset), "{message}");
                }
                Ok(bytes) => panic!("expected bad-hex error for {raw:?}, got {bytes:?}"),
            }
        }
        // Truncated: partial size line, partial data, data with no
        // following CRLF, partial trailer block, and empty input.
        for raw in [
            b"".as_slice(),
            b"5".as_slice(),
            b"5\r".as_slice(),
            b"5\r\nhel".as_slice(),
            b"5\r\nhello".as_slice(),
            b"5\r\nhello\r".as_slice(),
            b"5\r\nhello\r\n0\r\n".as_slice(),
            b"5\r\nhello\r\n0\r\nX-Trailer: y\r\n".as_slice(),
        ] {
            match decode_chunked_body(raw) {
                Err(message) => {
                    assert!(message.contains("truncated"), "{raw:?}: {message}");
                    assert!(message.contains("offset"), "{raw:?}: {message}");
                }
                Ok(bytes) => panic!("expected truncation error for {raw:?}, got {bytes:?}"),
            }
        }
        // Missing CRLF after chunk data (wrong bytes in either
        // position) names the data-end offset (3 + 5 = 8).
        for raw in [
            b"5\r\nhelloXX0\r\n\r\n".as_slice(),
            b"5\r\nhello\rX0\r\n\r\n".as_slice(),
        ] {
            match decode_chunked_body(raw) {
                Err(message) => {
                    assert!(message.contains("missing CRLF after chunk data"), "{message}");
                    assert!(message.contains("offset 8"), "{message}");
                }
                Ok(bytes) => panic!("expected missing-CRLF error for {raw:?}, got {bytes:?}"),
            }
        }
        // Strict CRLF: bare-LF framing is rejected, not tolerated.
        match decode_chunked_body(b"5\nhello\n0\n\n") {
            Err(message) => {
                assert!(message.contains("bare LF"), "{message}");
                assert!(message.contains("offset 1"), "{message}");
            }
            Ok(bytes) => panic!("expected bare-LF error, got {bytes:?}"),
        }
    }

    #[test]
    fn chunked_complete_only_at_the_terminating_crlf() {
        // Every split point of a complete wire (sizes, data, CRLF
        // pairs, trailers) is incomplete until the final byte.
        let wire = b"5;ext=1\r\nhello\r\n0\r\nX-Trailer: y\r\n\r\n";
        for end in 0..wire.len() {
            assert!(
                !chunked_complete(&wire[..end]),
                "prefix {end} must be incomplete"
            );
            assert!(
                !is_complete_chunked(&wire[..end]),
                "prefix {end} must be incomplete"
            );
        }
        assert!(chunked_complete(wire));
        assert!(is_complete_chunked(wire));
        // Empty terminating chunk, and malformed input, cases.
        assert!(chunked_complete(b"0\r\n\r\n"));
        assert!(!chunked_complete(b""));
        assert!(!chunked_complete(b"zz\r\nhello\r\n0\r\n\r\n"));
        assert!(!chunked_complete(b"5\r\nhelloXX0\r\n\r\n"));
    }

    // -- backend: https rejection + prechecks ----------------------------------

    #[test]
    fn https_base_url_is_rejected_honestly_without_chunks() {
        for (kind, base) in [
            (AiProviderKind::OpenAi, "https://api.openai.com/v1"),
            (AiProviderKind::Anthropic, "https://api.anthropic.com/v1"),
            (AiProviderKind::Compatible, "HTTPS://openrouter.ai/api/v1"),
        ] {
            let backend = HttpAiBackend::new(base, "some-model", Some("sk".to_string()), kind);
            let mut chunks = Vec::new();
            let result = backend.stream_reply(&sample_history(), &mut |c| chunks.push(c));
            assert_eq!(
                result,
                Err(AiError::Transport(
                    "https requires TLS backend (ureq follow-up)".to_string()
                )),
                "kind {kind:?}"
            );
            assert!(chunks.is_empty(), "nothing may stream on https: {chunks:?}");
        }
    }

    #[test]
    fn parse_http_url_loopback_table_rejects_non_loopback_http() {
        // Allowed: canonical loopback hosts only (127/8,
        // localhost incl. case/trailing-dot/subdomain forms, ::1
        // compressed or expanded).
        for url in [
            "http://127.0.0.1:11434/v1/chat/completions",
            "http://127.0.0.1/v1",
            "http://127.0.0.2:9/v1",
            "http://localhost:11434/v1",
            "http://LOCALHOST:1234/v1",
            "http://localhost./v1",
            "http://api.localhost:9999/v1",
            "http://[::1]:11434/v1",
            "http://[0:0:0:0:0:0:0:1]/v1",
        ] {
            assert!(
                parse_http_url(url).is_ok(),
                "loopback url must parse: {url}"
            );
            assert!(is_loopback_host(
                parse_http_url(url).expect("parsed").connect_host.as_str()
            ));
        }
        // Rejected pre-dial with the typed loopback Transport:
        // remote hostnames, lookalike suffixes, and private/LAN or
        // public IPs (nothing but loopback may receive the key in
        // cleartext).
        for url in [
            "http://example.com/v1/chat/completions",
            "http://api.example.com/v1",
            "http://localhost.evil.com/v1",
            "http://192.168.1.10:1234/v1",
            "http://10.0.0.1/v1",
            "http://8.8.8.8/v1",
            "http://[2606:4700:4700::1111]/v1",
            "http://[::2]/v1",
        ] {
            assert_eq!(
                parse_http_url(url).map(|_| ()),
                Err(AiError::Transport(NON_LOOPBACK_HTTP_MESSAGE.to_string())),
                "non-loopback url must be refused: {url}"
            );
        }
        assert!(NON_LOOPBACK_HTTP_MESSAGE.contains("loopback"));
        assert!(NON_LOOPBACK_HTTP_MESSAGE.contains("cleartext"));
        assert!(!is_loopback_host("example.com"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("localhost"));
    }

    #[test]
    fn stream_reply_non_loopback_http_rejected_before_dial_https_unchanged() {
        // Non-loopback http fails with the typed loopback error
        // and no chunks — before any DNS/dial (example.com would
        // otherwise need resolution).
        for base in ["http://example.com/v1", "http://192.168.1.10:1234/v1"] {
            let backend = HttpAiBackend::new(
                base,
                "m",
                Some("sk-test".to_string()),
                AiProviderKind::Compatible,
            );
            let mut chunks = Vec::new();
            assert_eq!(
                backend.stream_reply(&sample_history(), &mut |c| chunks.push(c)),
                Err(AiError::Transport(NON_LOOPBACK_HTTP_MESSAGE.to_string())),
                "base {base}"
            );
            assert!(chunks.is_empty(), "nothing may stream: {chunks:?}");
        }
        // https is unaffected by the guard: loopback or not, it
        // keeps its pre-existing typed TLS error.
        for base in ["https://example.com/v1", "https://127.0.0.1:1234/v1"] {
            let backend = HttpAiBackend::new(
                base,
                "m",
                Some("sk-test".to_string()),
                AiProviderKind::Compatible,
            );
            let mut chunks = Vec::new();
            assert_eq!(
                backend.stream_reply(&sample_history(), &mut |c| chunks.push(c)),
                Err(AiError::Transport(
                    "https requires TLS backend (ureq follow-up)".to_string()
                )),
                "base {base}"
            );
            assert!(chunks.is_empty());
        }
    }

    #[test]
    fn blank_model_and_crlf_key_are_rejected_before_any_send() {
        let blank = HttpAiBackend::new(
            "http://127.0.0.1:9/v1",
            "  ",
            None,
            AiProviderKind::Compatible,
        );
        let mut chunks = Vec::new();
        assert_eq!(
            blank.stream_reply(&sample_history(), &mut |c| chunks.push(c)),
            Err(AiError::Transport(
                "Enter a model ID that supports tools.".to_string()
            ))
        );
        assert!(chunks.is_empty());

        let evil = HttpAiBackend::new(
            "http://127.0.0.1:9/v1",
            "m",
            Some("sk\r\nInjected: yes".to_string()),
            AiProviderKind::Compatible,
        );
        assert!(matches!(
            evil.stream_reply(&sample_history(), &mut |c| chunks.push(c)),
            Err(AiError::Transport(ref m)) if m.contains("CR/LF")
        ));
        assert!(chunks.is_empty());
    }

    #[test]
    fn unreachable_loopback_port_is_a_transport_error() {
        // Bind then drop to get a (very likely) closed port.
        let port = {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
            listener.local_addr().expect("addr").port()
        };
        let backend = HttpAiBackend::new(
            format!("http://127.0.0.1:{port}/v1"),
            "m",
            None,
            AiProviderKind::Compatible,
        );
        let mut chunks = Vec::new();
        match backend.stream_reply(&sample_history(), &mut |c| chunks.push(c)) {
            Err(AiError::Transport(message)) => {
                assert!(message.contains("connect"), "message: {message}");
            }
            other => panic!("expected connect Transport, got {other:?}"),
        }
        assert!(chunks.is_empty());
    }

    // -- loopback integration (mcp_server test-socket pattern) -----------------

    /// Serve exactly one canned response on an ephemeral loopback
    /// port in a spawned thread; returns `(port, join_handle)`
    /// where the handle yields the full captured request text
    /// (request line + headers + body). Server reads are bounded
    /// by a 5 s timeout so a broken client fails, not hangs.
    fn serve_once(response: String) -> (u16, thread::JoinHandle<String>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test listener");
        let port = listener.local_addr().expect("listener port").port();
        let handle = thread::spawn(move || {
            let (mut stream, _peer) = listener.accept().expect("accept test client");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("server read timeout");
            let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
            let mut captured = String::new();
            let mut content_length: usize = 0;
            loop {
                let mut line = String::new();
                let read = reader.read_line(&mut line).expect("read request line");
                if read == 0 {
                    break;
                }
                let done = line == "\r\n" || line == "\n";
                if let Some((name, value)) = line.split_once(':') {
                    if name.trim().eq_ignore_ascii_case("content-length") {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
                captured.push_str(&line);
                if done {
                    break;
                }
            }
            let mut body = vec![0u8; content_length];
            reader.read_exact(&mut body).expect("read request body");
            captured.push_str(&String::from_utf8_lossy(&body));
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
            captured
        });
        (port, handle)
    }

    fn canned_response(status_line: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn loopback_openai_200_streams_text_once_then_done() {
        let body = r#"{"choices":[{"message":{"content":"ready"}}]}"#;
        let (port, server) = serve_once(canned_response("200 OK", body));
        let backend = HttpAiBackend::new(
            format!("http://127.0.0.1:{port}/v1"),
            "test-model",
            Some("test-key".to_string()),
            AiProviderKind::OpenAi,
        );
        let mut chunks = Vec::new();
        let result = backend.stream_reply(&[ChatMsg::user("hi")], &mut |c| chunks.push(c));
        assert_eq!(result, Ok(()));
        assert_eq!(
            chunks,
            vec![AiChunk::Text("ready".to_string()), AiChunk::Done]
        );
        let request = server.join().expect("server thread");
        assert!(
            request.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"),
            "request: {request}"
        );
        assert!(request.contains("Authorization: Bearer test-key\r\n"), "{request}");
        assert!(request.contains("Content-Type: application/json\r\n"), "{request}");
        assert!(request.contains("Connection: close\r\n"), "{request}");
        assert!(request.contains("\"model\":\"test-model\""), "{request}");
        assert!(request.contains("\"max_completion_tokens\":4096"), "{request}");
    }

    #[test]
    fn loopback_anthropic_200_uses_messages_path_and_headers() {
        let body = r#"{"content":[{"type":"text","text":"hel"},{"type":"text","text":"lo"}]}"#;
        let (port, server) = serve_once(canned_response("200 OK", body));
        let backend = HttpAiBackend::new(
            format!("http://127.0.0.1:{port}/v1"),
            "claude-test",
            Some("sk-ant-test".to_string()),
            AiProviderKind::Anthropic,
        );
        let mut chunks = Vec::new();
        let result = backend.stream_reply(&[ChatMsg::user("hi")], &mut |c| chunks.push(c));
        assert_eq!(result, Ok(()));
        assert_eq!(
            chunks,
            vec![AiChunk::Text("hello".to_string()), AiChunk::Done]
        );
        let request = server.join().expect("server thread");
        assert!(request.starts_with("POST /v1/messages HTTP/1.1\r\n"), "{request}");
        assert!(request.contains("x-api-key: sk-ant-test\r\n"), "{request}");
        assert!(
            request.contains("anthropic-version: 2023-06-01\r\n"),
            "{request}"
        );
        assert!(request.contains("\"max_tokens\":4096"), "{request}");
        assert!(request.contains("\"type\":\"text\""), "{request}");
    }

    #[test]
    fn response_error_message_table_body_present_and_absent() {
        // (status, reason phrase, body, expected message). Body-present
        // rows pin the pre-existing surfacing (provider message or
        // trimmed plain text, never discarded); body-absent rows pin
        // the fix: no bare `HTTP {status}` — the reason phrase (when
        // sent) plus the web-mirrored actionable hint.
        let hint = "check the API key, model ID and provider settings";
        let cases: &[(u16, &str, &str, String)] = &[
            (
                401,
                "Unauthorized",
                r#"{"error":{"message":"bad key"}}"#,
                "HTTP 401: bad key".to_string(),
            ),
            (
                429,
                "Too Many Requests",
                r#"{"error":{"type":"rate_limit_error","message":"slow down"}}"#,
                "HTTP 429: slow down".to_string(),
            ),
            (
                401,
                "Unauthorized",
                "  plain text failure  ",
                "HTTP 401: plain text failure".to_string(),
            ),
            // JSON with an empty provider message falls back to the
            // trimmed raw body (existing extract_body_error rule).
            (
                400,
                "Bad Request",
                r#"{"error":{"message":""}}"#,
                r#"HTTP 400: {"error":{"message":""}}"#.to_string(),
            ),
            // Body already carrying the numeric status: no double
            // prefix; merely starting with `HTTP ` keeps the status.
            (
                401,
                "",
                "HTTP 401: bad key",
                "HTTP 401: bad key".to_string(),
            ),
            (
                503,
                "Service Unavailable",
                "HTTP backend down",
                "HTTP 503: HTTP backend down".to_string(),
            ),
            // Absent/whitespace body: reason phrase + hint.
            (
                500,
                "Internal Server Error",
                "",
                format!("HTTP 500 Internal Server Error: {hint}"),
            ),
            (
                502,
                "Bad Gateway",
                "   \n ",
                format!("HTTP 502 Bad Gateway: {hint}"),
            ),
            // Absent body and reason: was the bare `HTTP 401`.
            (401, "", "", format!("HTTP 401: {hint}")),
            (404, "  ", "   ", format!("HTTP 404: {hint}")),
        ];
        for &(status, reason, body, ref expected) in cases {
            assert_eq!(
                response_error_message(status, reason, body),
                *expected,
                "status {status} reason {reason:?} body {body:?}"
            );
        }
        // Long plain-text bodies truncate the detail to
        // ERROR_MESSAGE_MAX_CHARS chars (multi-byte safe).
        let long = "é".repeat(300);
        let message = response_error_message(401, "Unauthorized", &long);
        assert_eq!(message, format!("HTTP 401: {}", "é".repeat(200)));
        assert_eq!(message.chars().count(), "HTTP 401: ".len() + 200);
    }

    #[test]
    fn response_error_message_scrubs_echoed_key_before_truncation() {
        // Secrets are harvested from the built request parts, so
        // both the full Authorization value and the bare key are
        // scrubbed from any echoed provider detail.
        let parts = build_openai_request(
            "http://localhost:11434/v1",
            "m",
            &sample_history(),
            Some("sk-secret-123"),
        );
        let secrets = secret_values_from_headers(&parts.headers);
        assert_eq!(
            secrets,
            vec![
                "Bearer sk-secret-123".to_string(),
                "sk-secret-123".to_string()
            ]
        );
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let cases: &[(u16, &str, String, String)] = &[
            (
                401,
                "Unauthorized",
                r#"{"error":{"message":"bad key sk-secret-123 rejected"}}"#.to_string(),
                "HTTP 401: bad key [redacted] rejected".to_string(),
            ),
            (
                401,
                "Unauthorized",
                "echo Bearer sk-secret-123 end".to_string(),
                "HTTP 401: echo [redacted] end".to_string(),
            ),
            // Unknown bearer / key= shapes are redacted too (via
            // `redact_key_param_in_text`), even when they are not
            // the configured key verbatim.
            (
                401,
                "Unauthorized",
                "echo Bearer other-token end".to_string(),
                "HTTP 401: echo Bearer [redacted] end".to_string(),
            ),
            (
                400,
                "Bad Request",
                "fail key=other-secret end".to_string(),
                "HTTP 400: fail key=[redacted] end".to_string(),
            ),
        ];
        for (status, reason, body, expected) in cases {
            let message =
                response_error_message_with_secrets(*status, reason, body, &secret_refs);
            assert_eq!(message, *expected, "body {body:?}");
            assert!(!message.contains("sk-secret-123"), "message: {message}");
            assert!(!message.contains("other-token"), "message: {message}");
            assert!(!message.contains("other-secret"), "message: {message}");
        }
        // Anthropic shape: the bare x-api-key value is scrubbed.
        let anthropic = build_anthropic_request(
            "http://localhost:11434/v1",
            "m",
            &sample_history(),
            Some("sk-ant-999"),
        );
        let anthropic_secrets = secret_values_from_headers(&anthropic.headers);
        assert_eq!(anthropic_secrets, vec!["sk-ant-999".to_string()]);
        let anthropic_refs: Vec<&str> =
            anthropic_secrets.iter().map(String::as_str).collect();
        assert_eq!(
            response_error_message_with_secrets(
                401,
                "Unauthorized",
                "bad key sk-ant-999 rejected",
                &anthropic_refs
            ),
            "HTTP 401: bad key [redacted] rejected"
        );
        // Scrubbing precedes truncation: a key straddling the
        // 200-char boundary leaves no partial prefix behind.
        let straddling = format!("{}sk-secret-123{}", "a".repeat(190), "b".repeat(100));
        let message =
            response_error_message_with_secrets(401, "Unauthorized", &straddling, &secret_refs);
        assert_eq!(
            message,
            format!("HTTP 401: {}[redacted]", "a".repeat(190))
        );
        assert!(!message.contains("sk-secret"), "message: {message}");
        // 2xx error-shaped bodies take the same scrubbed path.
        assert_eq!(
            parse_openai_response_with_secrets(
                r#"{"error":{"message":"bad sk-secret-123"}}"#,
                &["sk-secret-123"]
            ),
            Err(AiError::Transport("bad [redacted]".to_string()))
        );
        assert_eq!(
            parse_anthropic_response_with_secrets(
                r#"{"type":"error","error":{"message":"bad sk-ant-999"}}"#,
                &["sk-ant-999"]
            ),
            Err(AiError::Transport("bad [redacted]".to_string()))
        );
        // Public parsers (no configured secrets) still redact
        // secret-shaped Bearer values.
        assert_eq!(
            parse_openai_response(
                r#"{"error":{"message":"bad Bearer other-token here"}}"#
            ),
            Err(AiError::Transport(
                "bad Bearer [redacted] here".to_string()
            ))
        );
    }

    #[test]
    fn loopback_non_2xx_error_body_echoing_key_is_scrubbed() {
        let key = "sk-echo-secret";
        let body = json!({
            "error": {"message": format!("invalid key {key} rejected")}
        })
        .to_string();
        let (port, server) = serve_once(canned_response("401 Unauthorized", &body));
        let backend = HttpAiBackend::new(
            format!("http://127.0.0.1:{port}/v1"),
            "m",
            Some(key.to_string()),
            AiProviderKind::Compatible,
        );
        let mut chunks = Vec::new();
        match backend.stream_reply(&[ChatMsg::user("hi")], &mut |c| chunks.push(c)) {
            Err(AiError::Transport(message)) => {
                assert_eq!(message, "HTTP 401: invalid key [redacted] rejected");
                assert!(!message.contains(key), "message: {message}");
            }
            other => panic!("expected scrubbed 401 Transport, got {other:?}"),
        }
        assert!(chunks.is_empty());
        let _request = server.join().expect("server thread");
    }

    #[test]
    fn loopback_2xx_error_shape_echoing_key_is_scrubbed() {
        let key = "sk-echo-200-secret";
        let body = json!({
            "error": {"message": format!("echo Bearer {key} end")}
        })
        .to_string();
        let (port, server) = serve_once(canned_response("200 OK", &body));
        let backend = HttpAiBackend::new(
            format!("http://127.0.0.1:{port}/v1"),
            "m",
            Some(key.to_string()),
            AiProviderKind::OpenAi,
        );
        let mut chunks = Vec::new();
        match backend.stream_reply(&[ChatMsg::user("hi")], &mut |c| chunks.push(c)) {
            Err(AiError::Transport(message)) => {
                assert_eq!(message, "echo [redacted] end");
                assert!(!message.contains(key), "message: {message}");
            }
            other => panic!("expected scrubbed Transport, got {other:?}"),
        }
        assert!(chunks.is_empty());
        let _request = server.join().expect("server thread");
    }

    #[test]
    fn loopback_non_2xx_surfaces_status_and_extracted_error() {
        let body = r#"{"error":{"message":"bad key"}}"#;
        let (port, server) = serve_once(canned_response("401 Unauthorized", body));
        let backend = HttpAiBackend::new(
            format!("http://127.0.0.1:{port}/v1"),
            "m",
            Some("wrong".to_string()),
            AiProviderKind::Compatible,
        );
        let mut chunks = Vec::new();
        match backend.stream_reply(&[ChatMsg::user("hi")], &mut |c| chunks.push(c)) {
            Err(AiError::Transport(message)) => {
                assert!(message.contains("401"), "message: {message}");
                assert!(message.contains("bad key"), "message: {message}");
            }
            other => panic!("expected 401 Transport, got {other:?}"),
        }
        assert!(chunks.is_empty());
        let _request = server.join().expect("server thread");
    }

    #[test]
    fn loopback_chunked_response_is_decoded_and_streams_text() {
        // Ollama-style chunked reply: JSON split across two
        // chunks (first with an extension), a trailer, and a
        // mixed-case Transfer-Encoding value.
        let body = r#"{"choices":[{"message":{"content":"ready"}}]}"#;
        let (first, second) = body.split_at(17);
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: Chunked\r\nConnection: close\r\n\r\n{:x};ext=1\r\n{}\r\n{:x}\r\n{}\r\n0\r\nX-Trailer: done\r\n\r\n",
            first.len(),
            first,
            second.len(),
            second
        );
        let (port, server) = serve_once(raw);
        let backend = HttpAiBackend::new(
            format!("http://127.0.0.1:{port}/v1"),
            "m",
            None,
            AiProviderKind::Compatible,
        );
        let mut chunks = Vec::new();
        let result = backend.stream_reply(&[ChatMsg::user("hi")], &mut |c| chunks.push(c));
        assert_eq!(result, Ok(()));
        assert_eq!(
            chunks,
            vec![AiChunk::Text("ready".to_string()), AiChunk::Done]
        );
        let request = server.join().expect("server thread");
        assert!(
            request.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"),
            "request: {request}"
        );
    }

    #[test]
    fn loopback_malformed_chunked_response_is_a_transport_error() {
        let raw = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nzz\r\nhello\r\n0\r\n\r\n"
            .to_string();
        let (port, server) = serve_once(raw);
        let backend = HttpAiBackend::new(
            format!("http://127.0.0.1:{port}/v1"),
            "m",
            None,
            AiProviderKind::Compatible,
        );
        let mut chunks = Vec::new();
        match backend.stream_reply(&[ChatMsg::user("hi")], &mut |c| chunks.push(c)) {
            Err(AiError::Transport(message)) => {
                assert!(message.contains("invalid chunk size"), "message: {message}");
                assert!(message.contains("offset 0"), "message: {message}");
            }
            other => panic!("expected chunked Transport, got {other:?}"),
        }
        assert!(chunks.is_empty());
        let _request = server.join().expect("server thread");
    }

    #[test]
    fn loopback_reply_finalizes_through_chat_state_seam() {
        // The integrator composition: send_with_backend appends the
        // user turn and finalizes the one assistant reply.
        let body = r#"{"choices":[{"message":{"content":"ready"}}]}"#;
        let (port, server) = serve_once(canned_response("200 OK", body));
        let backend = HttpAiBackend::new(
            format!("http://127.0.0.1:{port}"),
            "m",
            None,
            AiProviderKind::Compatible,
        );
        let mut state = ChatState::with_connection("compatible", "m", false);
        state.draft = "hi".to_string();
        assert_eq!(state.send_with_backend(&backend), Ok(()));
        assert_eq!(
            state.messages,
            vec![ChatMsg::user("hi"), ChatMsg::assistant("ready")]
        );
        assert_eq!(state.messages[0].role, ChatRole::User);
        let request = server.join().expect("server thread");
        assert!(
            request.starts_with("POST /chat/completions HTTP/1.1\r\n"),
            "request: {request}"
        );
    }
}
