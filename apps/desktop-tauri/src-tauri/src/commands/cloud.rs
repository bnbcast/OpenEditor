//! BYOK cloud fetch — functional replacement for the T13 stub
//! `commands::system::cloud_fetch` (left untouched in `system.rs`; the
//! integrator swaps the registration, see below).
//!
//! Mirrors Electron `apps/desktop/src/main/ipc/cloud.ts` (`cloudFetch` +
//! `buildUpstreamRequest`), reached from the preload
//! `cloud.fetch(service, path, options?)` (`apps/desktop/src/preload/index.ts`)
//! whose return shape is `{ status, statusText, headers, body: ArrayBuffer }`
//! (`apps/web/src/types/global.d.ts`; consumed by
//! `apps/web/src/services/api-proxy.ts` as `new Response(result.body, …)`).
//!
//! Endpoint / header mapping (exactly Electron `main/ipc/cloud.ts`):
//!
//! | service              | base URL                              | injected auth headers |
//! |----------------------|---------------------------------------|-----------------------|
//! | `elevenlabs`         | `https://api.elevenlabs.io/v1`        | `xi-api-key: <key>`   |
//! | `openai`             | `https://api.openai.com/v1`           | `Authorization: Bearer <key>` |
//! | `anthropic`          | `https://api.anthropic.com/v1`        | `x-api-key: <key>`, `anthropic-version: 2023-06-01` |
//! | `openai-compatible`  | user `options.baseUrl` (normalized)   | `Authorization: Bearer <key>` (only if a key is stored) |
//! | `anthropic-compatible` | user `options.baseUrl` (normalized) | `anthropic-version: 2023-06-01` always, plus `x-api-key` + `Authorization: Bearer` if a key is stored |
//!
//! Deliberate notes vs the web copy of this config
//! (`apps/web/src/services/api-proxy.ts` `DIRECT_CONFIG`): the desktop main
//! process is the authority here, so direct `anthropic` gets NO
//! `anthropic-dangerous-direct-browser-access` header (that is a browser-CORS
//! artifact of the web direct path), and neither does `anthropic-compatible`.
//! The two `-compatible` services are included (beyond the three direct
//! services) because Electron's schema (`shared/ipc-contract.ts`), the
//! preload type, and `api-proxy.ts`'s desktop branch all route them here:
//! rejecting them would break user-configured compatible endpoints. Any
//! other service string is rejected.
//!
//! Keychain (T201 — same precedence as `commands::services`, T98): the OS
//! keyring is primary (`keyring` Entry, service `"OpenEditor"`, account =
//! key id), gated by `keychain-index.json` exactly as `services.rs`
//! resolves entries (only indexed ids are probed in the keyring); the
//! legacy plaintext `<app_data_dir>/openreel-keys.json` is the fallback for
//! unindexed ids and for keyring misses. The primary id is the service
//! string verbatim (Electron did `getKeyStore().get(args.service)`, so
//! `"elevenlabs"`, `"openai"`, `"anthropic"`, `"openai-compatible"`,
//! `"anthropic-compatible"` — the ids the Settings UI's `ApiKeysPanel`
//! writes via secure-storage, which has no `openai`/`anthropic` entries).
//! Fallback alias: when the service id misses and the service is an LLM
//! service (`openai`, `anthropic`, either `-compatible`), the remembered
//! AI-chat connection key (`"ai-connection-key"`, written by
//! `ai-connection-store.ts` when the user opts into "Remember on this
//! device") is tried next — it is the only store a remembered chat key
//! ever lands in. The alias is NEVER used for `elevenlabs`. Missing every
//! store => no key. A missing key for a DIRECT service reproduces Electron
//! exactly: an Ok result of
//! `{ status: 401, statusText: "No API key stored for <service>", headers: {},
//! body: [] }`, no request sent. Compatible services may be keyless.
//! SECURITY CAVEATS: (a) pre-existing legacy plaintext values (written by
//! older builds; `services::keychain_set` no longer writes new plaintext
//! and fails closed on keyring error) are still read here as a fallback
//! until migrated by `services::keychain_get`, so such a value remains at
//! rest unencrypted; Electron's `safeStorage` ciphertext is NOT decoded
//! here — re-save keys through the Tauri app. (b) Rust cannot verify the
//! frontend's `keyFor` binding of `ai-connection-key` to a
//! provider+baseUrl (that metadata lives in webview localStorage), so the
//! alias fallback trusts the single-slot remembered key for any LLM
//! service; a key remembered
//! for one LLM endpoint would be offered to another LLM endpoint the
//! renderer asks for (and rejected there if it does not belong).
//!
//! Request/response over Tauri IPC:
//! - Args: `invoke('cloud_fetch', { service, path, options })` where
//!   `options` is the preload options object `{ method?, headers?, body?,
//!   baseUrl? }` (`body` is a string, per `api-proxy.ts`). Flattened
//!   top-level `{ method?, headers?, body?, baseUrl? }` (the T13 stub's
//!   documented alternative shape) is also accepted; nested `options`
//!   fields win field-by-field. `method` defaults to `GET`.
//! - Result: `{ status, statusText, headers, body }` with `body` as a JSON
//!   number array (`Vec<u8>` over IPC — the same convention as
//!   `services::samples_get`'s `bytes`). The frontend shim MUST convert it
//!   back to the preload's `ArrayBuffer` (`Uint8Array.from(result.body)`)
//!   before handing it to `api-proxy.ts`/`new Response(...)`; a raw number
//!   array is not a valid `BodyInit` and binary bodies (e.g. ElevenLabs
//!   TTS audio) must not be treated as text. `headers` keys are lowercased
//!   (HTTP field names are case-insensitive; duplicates are `", "`-joined,
//!   mirroring `Headers.forEach` in Electron).
//! - Renderer-supplied headers are forwarded, but injected auth always
//!   wins (case-insensitively). For `-compatible` services the Electron
//!   strip-list (`authorization`, `x-api-key`, `anthropic-version`,
//!   `anthropic-dangerous-direct-browser-access`) is dropped before
//!   injection so a renderer cannot smuggle its own credentials.
//! - `path` must start with `/`, must not be `//…`/`/\…`, contain a scheme
//!   (`://`), backslash, fragment, whitespace/control chars, or `.`/`..`
//!   segments (including `%2e` forms); the final URL's scheme/host/port are
//!   re-checked against the service base origin so nothing can escape it.
//!   Compatible paths are additionally allow-listed exactly as Electron
//!   (`/chat/completions`, `/models` / `/messages`, `/models`).
//! - Redirects follow reqwest's default policy (up to 10, sensitive headers
//!   stripped cross-host), matching fetch/Electron behaviour; no timeout
//!   is imposed (Electron imposed none). Bodies are fully buffered, like
//!   Electron's `res.arrayBuffer()`.
//!
//! Integrator wiring (do NOT register both `cloud_fetch` commands — Tauri
//! derives the command name from the fn name and duplicates panic):
//! - in `src/commands/mod.rs`: add `pub mod cloud;`
//! - in `src/lib.rs` `generate_handler![…]`: replace
//!   `commands::system::cloud_fetch` with `commands::cloud::cloud_fetch`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;
use tauri::Manager as _;

const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Renderer-supplied auth headers stripped for `-compatible` services
/// (Electron `cloud.ts` strip-list, compared case-insensitively).
const STRIPPED_COMPATIBLE_HEADERS: [&str; 4] = [
    "authorization",
    "x-api-key",
    "anthropic-version",
    "anthropic-dangerous-direct-browser-access",
];

/// Cloud services, mirroring Electron's `CloudService` union. The keychain
/// id is the service string itself (`getKeyStore().get(args.service)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloudService {
    Elevenlabs,
    Openai,
    Anthropic,
    OpenAiCompatible,
    AnthropicCompatible,
}

impl CloudService {
    fn parse(service: &str) -> Result<Self, String> {
        match service {
            "elevenlabs" => Ok(Self::Elevenlabs),
            "openai" => Ok(Self::Openai),
            "anthropic" => Ok(Self::Anthropic),
            "openai-compatible" => Ok(Self::OpenAiCompatible),
            "anthropic-compatible" => Ok(Self::AnthropicCompatible),
            other => Err(format!(
                "unsupported cloud service \"{other}\" \
                 (expected elevenlabs, openai, anthropic, openai-compatible, or anthropic-compatible)"
            )),
        }
    }

    /// Service string == keychain id (Electron `get(args.service)`).
    fn id(self) -> &'static str {
        match self {
            Self::Elevenlabs => "elevenlabs",
            Self::Openai => "openai",
            Self::Anthropic => "anthropic",
            Self::OpenAiCompatible => "openai-compatible",
            Self::AnthropicCompatible => "anthropic-compatible",
        }
    }

    fn is_compatible(self) -> bool {
        matches!(self, Self::OpenAiCompatible | Self::AnthropicCompatible)
    }

    /// LLM services that may fall back to the remembered AI-connection key
    /// (`AI_CONNECTION_KEY_ID`) when their own service-id entry misses.
    /// Deliberately excludes `elevenlabs`: the chat key must never be sent
    /// to the TTS endpoint.
    fn allows_ai_connection_key_fallback(self) -> bool {
        matches!(
            self,
            Self::Openai
                | Self::Anthropic
                | Self::OpenAiCompatible
                | Self::AnthropicCompatible
        )
    }

    /// Fixed direct base URLs (Electron `DIRECT_CONFIG`).
    fn direct_base_url(self) -> Option<&'static str> {
        match self {
            Self::Elevenlabs => Some("https://api.elevenlabs.io/v1"),
            Self::Openai => Some("https://api.openai.com/v1"),
            Self::Anthropic => Some("https://api.anthropic.com/v1"),
            Self::OpenAiCompatible | Self::AnthropicCompatible => None,
        }
    }

    /// Exact-path allow-list for compatible services (Electron
    /// `buildUpstreamRequest`); direct services have no path restriction
    /// beyond `validate_path`.
    fn compatible_allowed_paths(self) -> &'static [&'static str] {
        match self {
            Self::OpenAiCompatible => &["/chat/completions", "/models"],
            Self::AnthropicCompatible => &["/messages", "/models"],
            _ => &[],
        }
    }
}

// ---------------------------------------------------------------------------
// Keychain — minimal read-only duplicate of `commands::services` (T98)
// precedence: OS keyring (service "OpenEditor", account = key id) for
// indexed ids, legacy plaintext `<app_data_dir>/openreel-keys.json` as
// fallback. No migration-on-read here (that stays with `services.rs`'
// `keychain_get`, which holds `KEYCHAIN_LOCK` and writes); a legacy-only
// value still resolves via the plaintext fallback below.
// ---------------------------------------------------------------------------

/// `keyring` service name; the account name is the key id. Same constant
/// as `commands::services::KEYRING_SERVICE` (duplicated, not shared, to
/// keep this module self-contained).
const KEYRING_SERVICE: &str = "OpenEditor";

/// Keychain account holding the remembered AI-chat connection key
/// (`AI_KEYCHAIN_ID` in `apps/web/src/stores/ai-connection-store.ts`).
const AI_CONNECTION_KEY_ID: &str = "ai-connection-key";

fn keychain_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("app data dir unavailable: {e}"))?;
    Ok(dir.join("openreel-keys.json"))
}

fn keychain_index_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("app data dir unavailable: {e}"))?;
    Ok(dir.join("keychain-index.json"))
}

fn read_keychain(path: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn read_keychain_index(path: &Path) -> BTreeSet<String> {
    // Ids only, never values; missing/corrupt file => empty (mirrors
    // `commands::services::read_keychain_index`).
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn keyring_get(id: &str) -> Option<String> {
    // Any error (no such entry vs store unavailable) collapses to None;
    // the caller falls back to the legacy plaintext file (mirrors
    // `commands::services::keyring_get`).
    keyring::Entry::new(KEYRING_SERVICE, id)
        .ok()?
        .get_password()
        .ok()
}

/// Resolve one key id with `services.rs` precedence (read-only): an
/// indexed id is keyring-authoritative (plaintext shadow only if the
/// keyring misses/errors); unindexed ids are never probed in the keyring
/// and read the legacy plaintext file. Empty values count as misses so
/// the caller's alias fallback can still apply.
fn resolve_stored_key(app: &tauri::AppHandle, id: &str) -> Result<Option<String>, String> {
    if read_keychain_index(&keychain_index_path(app)?).contains(id) {
        if let Some(value) = keyring_get(id) {
            if !value.is_empty() {
                return Ok(Some(value));
            }
        }
        // Keyring miss/unavailable/empty: fall through to any legacy copy.
    }
    Ok(read_keychain(&keychain_path(app)?)
        .get(id)
        .cloned()
        .filter(|value| !value.is_empty()))
}

/// Effective key for a service: its own service-id entry first, then —
/// for LLM services only — the remembered `ai-connection-key` alias
/// (see module docs). Empty string means "no key stored anywhere".
fn lookup_key(app: &tauri::AppHandle, service: CloudService) -> Result<String, String> {
    if let Some(key) = resolve_stored_key(app, service.id())? {
        return Ok(key);
    }
    if service.allows_ai_connection_key_fallback() {
        if let Some(key) = resolve_stored_key(app, AI_CONNECTION_KEY_ID)? {
            return Ok(key);
        }
    }
    Ok(String::new())
}

// ---------------------------------------------------------------------------
// Options — preload `cloud.fetch(service, path, options?)` shape:
// `{ method?, headers?: Record<string,string>, body?: string, baseUrl? }`.
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct ParsedOptions {
    method: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    body: Option<String>,
    base_url: Option<String>,
}

fn option_string(value: &Value, field: &str) -> Result<String, String> {
    value
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("cloud_fetch option '{field}' must be a string"))
}

/// Insert into a header map keyed by lowercased name, so a later insert
/// (auth) replaces any case-variant of a renderer-supplied header.
fn insert_header(map: &mut BTreeMap<String, String>, name: &str, value: &str) {
    map.insert(name.to_ascii_lowercase(), value.to_string());
}

fn normalize_header_map(
    input: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (name, value) in input {
        insert_header(&mut out, &name, &value);
    }
    out
}

fn parse_header_map(value: &Value) -> Result<BTreeMap<String, String>, String> {
    let obj = value.as_object().ok_or_else(|| {
        "cloud_fetch option 'headers' must be an object of string values".to_string()
    })?;
    let mut out = BTreeMap::new();
    for (name, entry) in obj {
        let entry = entry.as_str().ok_or_else(|| {
            format!("cloud_fetch option 'headers.{name}' must be a string")
        })?;
        insert_header(&mut out, name, entry);
    }
    Ok(out)
}

/// Merge the nested `options: Value` over the flattened fallback args
/// (nested fields win). `options` absent/null means "all defaults".
fn parse_options(
    options: Option<Value>,
    method: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    body: Option<String>,
    base_url: Option<String>,
) -> Result<ParsedOptions, String> {
    let mut parsed = ParsedOptions {
        method,
        headers: headers.map(normalize_header_map),
        body,
        base_url,
    };
    let Some(options) = options else {
        return Ok(parsed);
    };
    if options.is_null() {
        return Ok(parsed);
    }
    let obj = options
        .as_object()
        .ok_or_else(|| "cloud_fetch option 'options' must be an object".to_string())?;
    if let Some(value) = obj.get("method") {
        parsed.method = Some(option_string(value, "method")?);
    }
    if let Some(value) = obj.get("headers") {
        parsed.headers = Some(parse_header_map(value)?);
    }
    if let Some(value) = obj.get("body") {
        parsed.body = Some(option_string(value, "body")?);
    }
    if let Some(value) = obj.get("baseUrl").or_else(|| obj.get("base_url")) {
        parsed.base_url = Some(option_string(value, "baseUrl")?);
    }
    Ok(parsed)
}

// ---------------------------------------------------------------------------
// URL construction / validation
// ---------------------------------------------------------------------------

/// Same-origin absolute path only: leading `/`, no `//` host-relative form,
/// no scheme, backslash, fragment, whitespace/control chars, and no
/// `.`/`..` path segments (percent-encoded `%2e` forms included).
fn validate_path(path: &str) -> Result<(), String> {
    if !path.starts_with('/') {
        return Err("cloud path must start with '/'".to_string());
    }
    if path.starts_with("//") || path.starts_with("/\\") {
        return Err(
            "cloud path must be a same-origin absolute path, not a host-relative URL"
                .to_string(),
        );
    }
    if path.contains('\\') {
        return Err("cloud path must not contain backslashes".to_string());
    }
    if path.contains("://") {
        return Err("cloud path must not contain a scheme".to_string());
    }
    if path.contains('#') {
        return Err("cloud path must not contain a fragment".to_string());
    }
    if path.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err(
            "cloud path must not contain whitespace or control characters".to_string(),
        );
    }
    let path_only = path.split('?').next().unwrap_or(path);
    for segment in path_only.split('/') {
        // WHATWG URL parsing treats %2e as a dot in path segments; mirror
        // that here so encoded traversal cannot slip through.
        let decoded = segment.to_ascii_lowercase().replace("%2e", ".");
        if decoded == "." || decoded == ".." {
            return Err(
                "cloud path must not contain '.' or '..' segments".to_string(),
            );
        }
    }
    Ok(())
}

/// `base + path`, parsed, with the origin re-checked so path normalization
/// (dots, duplicate slashes) can never escape the service origin.
fn build_url(base: &str, path: &str) -> Result<reqwest::Url, String> {
    validate_path(path)?;
    let base_url =
        reqwest::Url::parse(base).map_err(|e| format!("invalid cloud base URL: {e}"))?;
    let url = reqwest::Url::parse(&format!("{base}{path}"))
        .map_err(|e| format!("invalid cloud request URL: {e}"))?;
    if url.scheme() != base_url.scheme()
        || url.host_str() != base_url.host_str()
        || url.port_or_known_default() != base_url.port_or_known_default()
    {
        return Err("cloud path escapes the configured service origin".to_string());
    }
    Ok(url)
}

/// Electron `normalizeCompatibleBaseUrl`: http/https only, no embedded
/// credentials/query/fragment, trailing slashes and a trailing
/// `/chat/completions`, `/messages`, or `/models` segment removed, so
/// callers may pass a `/v1` base or a complete endpoint URL.
fn normalize_compatible_base_url(input: Option<&str>) -> Result<String, String> {
    let value = input.map(str::trim).unwrap_or("");
    if value.is_empty() {
        return Err("Missing compatible API base URL".to_string());
    }
    let mut url = reqwest::Url::parse(value)
        .map_err(|e| format!("Invalid compatible API base URL: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Compatible endpoint must use HTTP or HTTPS".to_string());
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "Compatible endpoint cannot contain credentials, query, or fragment"
                .to_string(),
        );
    }
    let mut pathname = url.path().trim_end_matches('/').to_string();
    let lower = pathname.to_ascii_lowercase();
    for suffix in ["/chat/completions", "/messages", "/models"] {
        if lower.ends_with(suffix) {
            pathname.truncate(pathname.len() - suffix.len());
            break;
        }
    }
    url.set_path(&pathname);
    Ok(url.to_string().trim_end_matches('/').to_string())
}

// ---------------------------------------------------------------------------
// Upstream request assembly (Electron `buildUpstreamRequest`)
// ---------------------------------------------------------------------------

fn parse_method(raw: Option<&str>) -> Result<reqwest::Method, String> {
    let method = raw.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("GET");
    let upper = method.to_ascii_uppercase();
    match upper.as_str() {
        "GET" => Ok(reqwest::Method::GET),
        "HEAD" => Ok(reqwest::Method::HEAD),
        "POST" => Ok(reqwest::Method::POST),
        "PUT" => Ok(reqwest::Method::PUT),
        "PATCH" => Ok(reqwest::Method::PATCH),
        "DELETE" => Ok(reqwest::Method::DELETE),
        "OPTIONS" => Ok(reqwest::Method::OPTIONS),
        "TRACE" => Ok(reqwest::Method::TRACE),
        "CONNECT" => Ok(reqwest::Method::CONNECT),
        _ => reqwest::Method::from_bytes(upper.as_bytes())
            .map_err(|e| format!("unsupported HTTP method '{method}': {e}")),
    }
}

/// Renderer headers forwarded as-is (names lowercased), except that for
/// `-compatible` services the Electron strip-list is dropped first.
fn renderer_headers(
    options: &ParsedOptions,
    strip_auth: bool,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(headers) = &options.headers {
        for (name, value) in headers {
            if strip_auth && STRIPPED_COMPATIBLE_HEADERS.contains(&name.as_str()) {
                continue;
            }
            insert_header(&mut out, name, value);
        }
    }
    out
}

/// Injected auth headers per service, exactly Electron's `authHeaders` /
/// compatible branch. Auth is inserted after renderer headers and wins.
fn auth_headers(service: CloudService, key: &str) -> Vec<(&'static str, String)> {
    match service {
        CloudService::Elevenlabs => vec![("xi-api-key", key.to_string())],
        CloudService::Openai => vec![("Authorization", format!("Bearer {key}"))],
        CloudService::Anthropic => vec![
            ("x-api-key", key.to_string()),
            ("anthropic-version", ANTHROPIC_VERSION.to_string()),
        ],
        CloudService::OpenAiCompatible => {
            if key.is_empty() {
                Vec::new()
            } else {
                vec![("Authorization", format!("Bearer {key}"))]
            }
        }
        CloudService::AnthropicCompatible => {
            let mut headers = vec![("anthropic-version", ANTHROPIC_VERSION.to_string())];
            if !key.is_empty() {
                headers.push(("x-api-key", key.to_string()));
                headers.push(("Authorization", format!("Bearer {key}")));
            }
            headers
        }
    }
}

struct UpstreamRequest {
    url: reqwest::Url,
    method: reqwest::Method,
    /// Lowercased-name map; auth entries already merged over renderer ones.
    headers: BTreeMap<String, String>,
    body: Option<String>,
}

fn build_upstream_request(
    service: CloudService,
    path: &str,
    key: &str,
    options: &ParsedOptions,
) -> Result<UpstreamRequest, String> {
    let method = parse_method(options.method.as_deref())?;
    let (url, mut headers) = if service.is_compatible() {
        if !service.compatible_allowed_paths().contains(&path) {
            return Err(format!("Unsupported {} API path", service.id()));
        }
        let base = normalize_compatible_base_url(options.base_url.as_deref())?;
        let url = build_url(&base, path)?;
        (url, renderer_headers(options, true))
    } else {
        let base = service
            .direct_base_url()
            .ok_or_else(|| format!("unsupported cloud service \"{}\"", service.id()))?;
        let url = build_url(base, path)?;
        (url, renderer_headers(options, false))
    };
    for (name, value) in auth_headers(service, key) {
        insert_header(&mut headers, name, &value);
    }
    Ok(UpstreamRequest {
        url,
        method,
        headers,
        body: options.body.clone(),
    })
}

/// Electron's synthetic no-key result for direct services: Ok, HTTP 401,
/// empty headers/body, no request sent.
fn missing_key_result(service: CloudService) -> Value {
    serde_json::json!({
        "status": 401,
        "statusText": format!("No API key stored for {}", service.id()),
        "headers": {},
        "body": Vec::<u8>::new(),
    })
}

/// BYOK fetch: `cloud.fetch(service, path, options?)` from the preload.
///
/// Frontend: `invoke('cloud_fetch', { service, path, options })` (nested,
/// per the preload options object) or the flattened T13 shape
/// `{ service, path, method?, headers?, body?, baseUrl? }`.
/// Returns `{ status, statusText, headers, body }` with `body` as a
/// `Vec<u8>` number array over IPC (shim converts to `ArrayBuffer`).
/// Transport/validation failures are `Err(String)`; upstream HTTP error
/// statuses are returned as results, never errors (fetch semantics).
#[tauri::command]
#[allow(clippy::too_many_arguments)] // flat IPC payload: dual nested/flattened shapes (see doc above); grouping would break invoke keys
pub async fn cloud_fetch(
    app: tauri::AppHandle,
    service: String,
    path: String,
    options: Option<Value>,
    method: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    body: Option<String>,
    base_url: Option<String>,
) -> Result<Value, String> {
    let service = CloudService::parse(&service)?;
    let options = parse_options(options, method, headers, body, base_url)?;
    // Validate before the key shortcut (security first); Electron checks
    // the key first, which only differs for invalid-path + missing-key.
    validate_path(&path)?;

    let key = lookup_key(&app, service)?;
    if key.is_empty() && !service.is_compatible() {
        return Ok(missing_key_result(service));
    }

    let upstream = build_upstream_request(service, &path, &key, &options)?;

    let mut builder = reqwest::Client::new().request(upstream.method, upstream.url);
    for (name, value) in &upstream.headers {
        // Pre-validate so a bad renderer header is an Err, not a panic
        // inside reqwest's builder.
        let header_name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|e| format!("invalid header name '{name}': {e}"))?;
        let header_value = reqwest::header::HeaderValue::from_str(value)
            .map_err(|e| format!("invalid value for header '{name}': {e}"))?;
        builder = builder.header(header_name, header_value);
    }
    if let Some(body) = upstream.body {
        builder = builder.body(body);
    }

    let response = builder
        .send()
        .await
        .map_err(|e| format!("cloud fetch to {} failed: {e}", service.id()))?;
    let status = response.status();
    let status_text = status.canonical_reason().unwrap_or("").to_string();

    let mut response_headers: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in response.headers() {
        let text = String::from_utf8_lossy(value.as_bytes()).into_owned();
        match response_headers.get_mut(name.as_str()) {
            Some(existing) => {
                existing.push_str(", ");
                existing.push_str(&text);
            }
            None => {
                response_headers.insert(name.as_str().to_string(), text);
            }
        }
    }

    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("reading {} response body failed: {e}", service.id()))?;

    Ok(serde_json::json!({
        "status": status.as_u16(),
        "statusText": status_text,
        "headers": response_headers,
        "body": bytes.to_vec(),
    }))
}
