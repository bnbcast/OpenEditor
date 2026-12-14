//! Std-only HTTP AI backend (Phase 1, non-streaming): one POST → one
//! parsed text → one [`AiChunk::Text`] + [`AiChunk::Done`].
//!
//! Wire shapes mirror the web BYOK path dissected in
//! `ci-logs/AI-HTTP-BACKEND-DESIGN.md` §2: OpenAI-compatible endpoints
//! (`OpenAi`/`Compatible`) POST `{base}/chat/completions` with
//! `max_completion_tokens: 4096`; Anthropic POSTs `{base}/messages`
//! with `max_tokens: 4096`, `x-api-key` + `anthropic-version:
//! 2023-06-01` headers, and text-block message content. There is no
//! `stream` field, no `tools`, and no `system` prompt here: the
//! native [`ChatMsg`] history has no system/tool roles (the design's
//! §2.3 "native scope reduction"), so the Anthropic top-level
//! `system` field — extracted from a system message on the web —
//! is vacuous in Phase 1 and never emitted.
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
//!   the designed path to real `https` (design §6).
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
//! bool). Its `Debug` impl is redacted, and error strings never
//! echo headers, keys, or userinfo. Keys containing CR/LF are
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

/// One fully-built HTTP request: target URL, ordered headers, and
/// the JSON body text. Pure data — building it performs no I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequestParts {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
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
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if let Some(key) = usable_key(key) {
        headers.push(("Authorization".to_string(), format!("Bearer {key}")));
    }
    let wire: Vec<_> = wire_messages(messages)
        .map(|m| serde_json::json!({"role": m.role.as_str(), "content": m.text}))
        .collect();
    let body = serde_json::json!({
        "model": model,
        "messages": wire,
        "max_completion_tokens": MAX_TOKENS,
    })
    .to_string();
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
/// "text", text}]}]}`.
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
    let body = serde_json::json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "messages": wire,
    })
    .to_string();
    HttpRequestParts {
        url: endpoint_url(base, "/messages"),
        headers,
        body,
    }
}

// ---------------------------------------------------------------------------
// Pure response parsers
// ---------------------------------------------------------------------------

/// Truncate to [`ERROR_MESSAGE_MAX_CHARS`] *characters* (never
/// splits a UTF-8 char, no ellipsis suffix).
fn truncate_error(message: &str) -> String {
    message.chars().take(ERROR_MESSAGE_MAX_CHARS).collect()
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

/// Parse an OpenAI-wire response body and extract
/// `choices[0].message.content`: a string as-is, or an array of
/// parts joined in order (each part contributes its `text` string,
/// its `text.value`, or its `content` string). A provider
/// `{error:{message}}` shape maps to
/// `Transport(message truncated to 200 chars)`; malformed JSON or
/// a missing `choices[0].message.content` is also `Transport`.
pub fn parse_openai_response(json: &str) -> Result<String, AiError> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| AiError::Transport(format!("invalid JSON response: {e}")))?;
    if let Some(message) = provider_error_message(&value) {
        return Err(AiError::Transport(truncate_error(&message)));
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
    match content {
        serde_json::Value::String(text) => Ok(text.clone()),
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
            Ok(out)
        }
        _ => Err(AiError::Transport(
            "unsupported response: missing choices[0].message.content".to_string(),
        )),
    }
}

/// Parse an Anthropic response body: a string `content` as-is, or
/// every `{type:"text"}` block's `text` concatenated (non-text
/// blocks such as `tool_use` contribute nothing in this text-only
/// phase). A provider `{error:{message}}` shape maps to
/// `Transport(message truncated to 200 chars)`; malformed JSON or
/// a missing `content` is also `Transport`.
pub fn parse_anthropic_response(json: &str) -> Result<String, AiError> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| AiError::Transport(format!("invalid JSON response: {e}")))?;
    if let Some(message) = provider_error_message(&value) {
        return Err(AiError::Transport(truncate_error(&message)));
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

/// Parse a built request URL for the plain-`http` transport.
/// Rejects whitespace/control characters, userinfo (`user@host` —
/// credentials must never ride in a URL we dial), and
/// query/fragment (the builders never emit them; a base URL that
/// smuggles one is a configuration error, not a silent rewrite).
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
/// Always truncated to [`ERROR_MESSAGE_MAX_CHARS`] chars.
fn extract_body_error(body: &str) -> Option<String> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(message) = provider_error_message(&value) {
            return Some(truncate_error(&message));
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_error(trimmed))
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

        if !(200..300).contains(&status) {
            let detail = extract_body_error(&body).unwrap_or_else(|| {
                if reason.is_empty() {
                    format!("HTTP {status}")
                } else {
                    reason.clone()
                }
            });
            let message = if detail.starts_with("HTTP ") {
                detail
            } else {
                format!("HTTP {status}: {detail}")
            };
            return Err(AiError::Transport(message));
        }

        let text = match self.provider_kind {
            AiProviderKind::Anthropic => parse_anthropic_response(&body)?,
            AiProviderKind::OpenAi | AiProviderKind::Compatible => {
                parse_openai_response(&body)?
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
