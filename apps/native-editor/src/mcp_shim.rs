//! Native MCP stdio shim self-host + `--doctor` (T3135, MIGRATION
//! 3.13.4). The native binary itself is the stdio shim: external
//! clients run `openeditor-native --mcp-stdio`, which discovers the
//! running GUI's endpoint file and proxies JSON-RPC over loopback
//! (see `mcp_server::run_stdio_reader` / `McpTransportMode::StdioProxy`).
//! This module supplies the two pieces the connect surface needs to
//! point clients at that shim instead of the web's Node script:
//!
//! - [`current_exe_display`] resolves the running executable path
//!   (cleaned of the Windows `\\?\` verbatim prefix so shell commands
//!   and JSON client configs can use it verbatim); the Agent Connect
//!   sheet and the MCP Server panel surface it as the shim path, and
//!   `agent_connect` builds the Claude Code / Desktop / doctor
//!   commands around it.
//! - [`run_doctor`] ports web `apps/desktop/src/mcp-shim/index.ts`
//!   `runDoctor`: it checks each link of the chain a client depends on
//!   (endpoint file -> server address -> authenticated `initialize` ->
//!   `tools/list`) and reports which one is broken. `main` runs it for
//!   `openeditor-native --mcp-stdio --doctor` and exits 0/1; probe
//!   requests carry `x-openreel-probe: 1` (and the doctor clientInfo) so
//!   the GUI host's connected-client tracker never counts the doctor.
//!
//! Everything network-facing has an injectable seam ([`DoctorDeps`]) so
//! the report logic is unit-testable without sockets; [`doctor_post`] is
//! the real bounded loopback HTTP POST used in production.

use std::path::Path;

use serde_json::{json, Value};

use crate::mcp_server::McpEndpoint;

/// Protocol version the doctor offers in its `initialize` request (web
/// `runDoctor` literal).
pub const DOCTOR_PROTOCOL_VERSION: &str = "2025-06-18";

/// `clientInfo.name` the doctor identifies itself with; the GUI host's
/// client tracker ignores this name (shared with the web shim).
pub const DOCTOR_CLIENT_NAME: &str = "openreel-mcp-doctor";

/// `clientInfo.version` the doctor identifies itself with.
pub const DOCTOR_CLIENT_VERSION: &str = "1";

const PROBE_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
const PROBE_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Clean an executable path for display and copy-paste use: strip the
/// Windows verbatim prefix (`\\?\C:\...` -> `C:\...`, and the UNC form
/// `\\?\UNC\server\share\...` -> `\\server\share\...`). Other spellings
/// (POSIX paths, already-plain Windows paths, verbatim paths that are
/// not a drive or UNC path) pass through unchanged.
pub fn display_exe_path(raw: &str) -> String {
    let Some(rest) = raw.strip_prefix(r"\\?\") else {
        return raw.to_string();
    };
    if let Some(unc) = rest.strip_prefix(r"UNC\") {
        return format!(r"\\{unc}");
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        rest.to_string()
    } else {
        raw.to_string()
    }
}

/// Display path of the currently running executable (the shim path the
/// connect snippets point at), or `None` when the OS cannot report it.
pub fn current_exe_display() -> Option<String> {
    std::env::current_exe()
        .ok()
        .map(|path| display_exe_path(&path.to_string_lossy()))
}

/// Why reading the endpoint file failed for the doctor (web
/// `EndpointMissingError` / `EndpointUnreadableError` / raw fs error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointReadError {
    /// No endpoint file exists (the app never ran or removed it).
    Missing,
    /// The file exists but is malformed or could not be read; the
    /// string is the user-facing detail.
    Unreadable(String),
}

/// Read and parse the endpoint file at `path` for the doctor: `Missing`
/// when nothing is there, `Unreadable(detail)` when the contents are
/// not a valid endpoint descriptor (`Invalid MCP endpoint file at
/// <path>`, matching the web shim's message) or the read failed.
pub fn read_endpoint_file(path: &Path) -> Result<McpEndpoint, EndpointReadError> {
    match std::fs::read_to_string(path) {
        Ok(contents) => crate::mcp_server::parse_mcp_endpoint(&contents).ok_or_else(|| {
            EndpointReadError::Unreadable(format!(
                "Invalid MCP endpoint file at {}",
                path.display()
            ))
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(EndpointReadError::Missing)
        }
        Err(error) => Err(EndpointReadError::Unreadable(error.to_string())),
    }
}

/// Why one doctor POST did not produce a JSON-RPC reply (web
/// `HttpStatusError` 401 / `ECONNREFUSED` / other errors).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoctorPostError {
    /// The server answered HTTP 401 (stale/rotated token).
    Unauthorized,
    /// Nothing is listening at the endpoint (stale endpoint file).
    ConnectionRefused,
    /// Any other failure (non-200 status, timeout, malformed JSON...).
    Other(String),
}

impl std::fmt::Display for DoctorPostError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unauthorized => formatter.write_str("HTTP 401: Unauthorized"),
            Self::ConnectionRefused => formatter.write_str("connection refused"),
            Self::Other(message) => formatter.write_str(message),
        }
    }
}

/// Real doctor POST (T3135, web `postRpc(endpoint, message, { probe:
/// true })`): one loopback HTTP POST of `message` to the endpoint with
/// `Authorization: Bearer <token>` (when the endpoint carries one) and
/// the `x-openreel-probe: 1` header, returning the parsed JSON reply.
/// Bounded connect/read/write timeouts; every failure is classified so
/// the doctor can name the broken link.
pub fn doctor_post(endpoint: &McpEndpoint, message: &Value) -> Result<Value, DoctorPostError> {
    use std::io::{Read as _, Write as _};
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], endpoint.port));
    let mut stream = std::net::TcpStream::connect_timeout(&address, PROBE_CONNECT_TIMEOUT)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::ConnectionRefused => DoctorPostError::ConnectionRefused,
            _ => DoctorPostError::Other(error.to_string()),
        })?;
    let _ = stream.set_read_timeout(Some(PROBE_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(PROBE_IO_TIMEOUT));
    let body = message.to_string();
    let authorization = endpoint
        .token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(|token| format!("Authorization: Bearer {token}\r\n"))
        .unwrap_or_default();
    let request = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{authorization}Content-Type: application/json\r\nContent-Length: {}\r\n{}: {}\r\nConnection: close\r\n\r\n{}",
        crate::mcp_server::endpoint_http_path(&endpoint.base_url),
        endpoint.port,
        body.len(),
        crate::mcp_clients::MCP_PROBE_HEADER,
        crate::mcp_clients::MCP_PROBE_HEADER_VALUE,
        body,
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| DoctorPostError::Other(error.to_string()))?;
    let _ = stream.flush();
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .map_err(|error| DoctorPostError::Other(error.to_string()))?;
    let text = String::from_utf8_lossy(&response).into_owned();
    let (head, body) = match text.split_once("\r\n\r\n") {
        Some((head, body)) => (head, body),
        None => (text.as_str(), ""),
    };
    let status: u16 = head
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .nth(1)
        .and_then(|token| token.parse().ok())
        .unwrap_or(0);
    if status == 401 {
        return Err(DoctorPostError::Unauthorized);
    }
    if status != 200 {
        return Err(DoctorPostError::Other(format!("HTTP {status}: {body}")));
    }
    serde_json::from_str(body).map_err(|error| DoctorPostError::Other(error.to_string()))
}

/// Outcome of [`run_doctor`]: overall `ok` plus the report lines
/// (already prefixed with `ok    ` / `FAIL  ` / `      Fix: `).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    pub ok: bool,
    pub lines: Vec<String>,
}

/// Injectable seams for [`run_doctor`] (web `DoctorDeps`).
pub struct DoctorDeps<'a> {
    /// Endpoint file path to print in the report.
    pub endpoint_file: String,
    /// Reads the endpoint descriptor (web `readEndpoint`).
    pub read_endpoint: &'a dyn Fn() -> Result<McpEndpoint, EndpointReadError>,
    /// POSTs one probe JSON-RPC message and returns the parsed reply
    /// (web `post` wired to `postRpc(..., { probe: true })`).
    pub post: &'a dyn Fn(&McpEndpoint, &Value) -> Result<Value, DoctorPostError>,
    /// Runtime label for the first `ok` line (the app version).
    pub runtime_version: &'a str,
}

fn doctor_fail(lines: &mut Vec<String>, text: String, fix: &str) -> DoctorReport {
    lines.push(format!("FAIL  {text}"));
    lines.push(format!("      Fix: {fix}"));
    DoctorReport {
        ok: false,
        lines: std::mem::take(lines),
    }
}

/// Check each link of the chain a client depends on and say which one
/// is broken (port of web `mcp-shim/index.ts` `runDoctor`): the shim
/// runtime, the endpoint file, the server address, `initialize` and
/// `tools/list`. Line wording follows the web report; the fix hints
/// name the native `--mcp-stdio --doctor` invocation and the first line
/// identifies the native binary instead of Node.
pub fn run_doctor(deps: &DoctorDeps<'_>) -> DoctorReport {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("ok    openeditor-native {}", deps.runtime_version));

    let endpoint = match (deps.read_endpoint)() {
        Ok(endpoint) => endpoint,
        Err(EndpointReadError::Missing) => {
            return doctor_fail(
                &mut lines,
                format!("No endpoint file at {}", deps.endpoint_file),
                "Start the OpenReel desktop app, then run --mcp-stdio --doctor again.",
            );
        }
        Err(EndpointReadError::Unreadable(detail)) => {
            return doctor_fail(
                &mut lines,
                format!("Endpoint file is unreadable: {detail}"),
                "Quit and relaunch OpenReel to rewrite it.",
            );
        }
    };
    lines.push(format!("ok    Endpoint file {}", deps.endpoint_file));
    lines.push(format!("ok    Server address {}", endpoint.base_url));

    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": DOCTOR_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": DOCTOR_CLIENT_NAME, "version": DOCTOR_CLIENT_VERSION},
        },
    });
    match (deps.post)(&endpoint, &initialize) {
        Ok(response) => match response.get("result").filter(|result| !result.is_null()) {
            Some(result) => {
                let protocol = result
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                let app = result
                    .get("serverInfo")
                    .and_then(|info| info.get("version"))
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                lines.push(format!(
                    "ok    initialize OK (protocol {protocol}, app {app})"
                ));
            }
            None => {
                return doctor_fail(
                    &mut lines,
                    "Server answered initialize with no result".to_string(),
                    "Relaunch OpenReel.",
                );
            }
        },
        Err(DoctorPostError::Unauthorized) => {
            return doctor_fail(
                &mut lines,
                "Server rejected the token (HTTP 401)".to_string(),
                "Relaunch OpenReel, or rotate the token in Settings > MCP.",
            );
        }
        Err(DoctorPostError::ConnectionRefused) => {
            return doctor_fail(
                &mut lines,
                format!("Nothing is listening at {}", endpoint.base_url),
                "The endpoint file is stale. Start OpenReel (it rewrites the file on launch).",
            );
        }
        Err(error) => {
            return doctor_fail(
                &mut lines,
                format!("Could not reach the server: {error}"),
                "Relaunch OpenReel.",
            );
        }
    }

    let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
    match (deps.post)(&endpoint, &list) {
        Ok(response) => {
            if let Some(error) = response.get("error").filter(|error| !error.is_null()) {
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                return doctor_fail(
                    &mut lines,
                    format!("tools/list failed: {message}"),
                    "The editor window may still be starting. Wait a few seconds and run --mcp-stdio --doctor again.",
                );
            }
            let count = response
                .get("result")
                .and_then(|result| result.get("tools"))
                .and_then(Value::as_array)
                .map(|tools| tools.len())
                .unwrap_or(0);
            lines.push(format!("ok    tools/list OK ({count} tools)"));
        }
        Err(error) => {
            return doctor_fail(
                &mut lines,
                format!("tools/list failed: {error}"),
                "Wait for OpenReel to finish starting, then run --mcp-stdio --doctor again.",
            );
        }
    }

    DoctorReport { ok: true, lines }
}

/// Render a report for stdout (web `main` in `mcp-shim/index.ts`): the
/// report lines, a blank line, then the overall verdict line.
pub fn format_doctor_report(report: &DoctorReport) -> String {
    let mut out = report.lines.join("\n");
    out.push('\n');
    out.push('\n');
    out.push_str(if report.ok {
        "Everything looks good.\n"
    } else {
        "OpenReel MCP is not ready.\n"
    });
    out
}

/// Run the doctor against the real endpoint file (honoring
/// `OPENREEL_MCP_ENDPOINT_FILE` via `endpoint_file_path`) and the real
/// loopback server. `main` prints [`format_doctor_report`] of the result
/// and exits 0/1.
pub fn native_doctor_report() -> DoctorReport {
    let endpoint_file = crate::mcp_server::endpoint_file_path();
    let read_endpoint = || read_endpoint_file(&endpoint_file);
    let post: fn(&McpEndpoint, &Value) -> Result<Value, DoctorPostError> = doctor_post;
    let deps = DoctorDeps {
        endpoint_file: endpoint_file.display().to_string(),
        read_endpoint: &read_endpoint,
        post: &post,
        runtime_version: env!("CARGO_PKG_VERSION"),
    };
    run_doctor(&deps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn ep() -> McpEndpoint {
        McpEndpoint {
            base_url: "http://127.0.0.1:4001/mcp".to_string(),
            port: 4001,
            token: Some("aaa".to_string()),
        }
    }

    #[test]
    fn display_exe_path_strips_only_windows_verbatim_prefixes() {
        assert_eq!(
            display_exe_path(r"\\?\C:\Apps\OpenEditor\openeditor-native.exe"),
            r"C:\Apps\OpenEditor\openeditor-native.exe"
        );
        assert_eq!(
            display_exe_path(r"\\?\UNC\server\share\app.exe"),
            r"\\server\share\app.exe"
        );
        // Already-plain Windows and POSIX paths pass through.
        assert_eq!(
            display_exe_path(r"C:\Apps\OpenEditor\openeditor-native.exe"),
            r"C:\Apps\OpenEditor\openeditor-native.exe"
        );
        assert_eq!(
            display_exe_path("/usr/local/bin/openeditor-native"),
            "/usr/local/bin/openeditor-native"
        );
        // A verbatim spelling that is neither a drive nor UNC is left alone.
        assert_eq!(display_exe_path(r"\\?\weird"), r"\\?\weird");
        assert!(current_exe_display().is_some_and(|path| !path.is_empty()));
    }

    #[test]
    fn format_doctor_report_ends_with_the_verdict_line() {
        let ok = DoctorReport {
            ok: true,
            lines: vec!["ok    one".to_string(), "ok    two".to_string()],
        };
        assert_eq!(
            format_doctor_report(&ok),
            "ok    one\nok    two\n\nEverything looks good.\n"
        );
        let failed = DoctorReport {
            ok: false,
            lines: vec!["FAIL  broken".to_string(), "      Fix: retry".to_string()],
        };
        assert_eq!(
            format_doctor_report(&failed),
            "FAIL  broken\n      Fix: retry\n\nOpenReel MCP is not ready.\n"
        );
    }

    #[test]
    fn run_doctor_reports_every_step_on_success() {
        let posted: RefCell<Vec<Value>> = RefCell::new(Vec::new());
        let post = |_endpoint: &McpEndpoint, message: &Value| -> Result<Value, DoctorPostError> {
            posted.borrow_mut().push(message.clone());
            match message.get("id").and_then(Value::as_u64) {
                Some(1) => Ok(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {
                        "protocolVersion": "2025-11-25",
                        "serverInfo": {"name": "openeditor-native", "version": "2.0.2"},
                    },
                })),
                _ => Ok(json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "result": {"tools": [{}, {}, {}]},
                })),
            }
        };
        let read = || Ok(ep());
        let deps = DoctorDeps {
            endpoint_file: "/home/u/.openreel/mcp-endpoint.json".to_string(),
            read_endpoint: &read,
            post: &post,
            runtime_version: "2.0.2",
        };
        let report = run_doctor(&deps);
        assert!(report.ok);
        assert_eq!(
            report.lines,
            vec![
                "ok    openeditor-native 2.0.2".to_string(),
                "ok    Endpoint file /home/u/.openreel/mcp-endpoint.json".to_string(),
                "ok    Server address http://127.0.0.1:4001/mcp".to_string(),
                "ok    initialize OK (protocol 2025-11-25, app 2.0.2)".to_string(),
                "ok    tools/list OK (3 tools)".to_string(),
            ]
        );
        let posted = posted.borrow();
        assert_eq!(posted.len(), 2);
        assert_eq!(posted[0]["jsonrpc"], "2.0");
        assert_eq!(posted[0]["method"], "initialize");
        assert_eq!(posted[0]["params"]["protocolVersion"], DOCTOR_PROTOCOL_VERSION);
        assert_eq!(posted[0]["params"]["clientInfo"]["name"], DOCTOR_CLIENT_NAME);
        assert_eq!(
            posted[0]["params"]["clientInfo"]["version"],
            DOCTOR_CLIENT_VERSION
        );
        assert_eq!(posted[1]["method"], "tools/list");
    }

    #[test]
    fn run_doctor_missing_endpoint_file_tells_user_to_start_the_app() {
        let read = || Err(EndpointReadError::Missing);
        let post = |_endpoint: &McpEndpoint, _message: &Value| -> Result<Value, DoctorPostError> {
            panic!("doctor must not post when the endpoint file is missing")
        };
        let deps = DoctorDeps {
            endpoint_file: "/home/u/.openreel/mcp-endpoint.json".to_string(),
            read_endpoint: &read,
            post: &post,
            runtime_version: "2.0.2",
        };
        let report = run_doctor(&deps);
        assert!(!report.ok);
        assert_eq!(
            report.lines,
            vec![
                "ok    openeditor-native 2.0.2".to_string(),
                "FAIL  No endpoint file at /home/u/.openreel/mcp-endpoint.json".to_string(),
                "      Fix: Start the OpenReel desktop app, then run --mcp-stdio --doctor again."
                    .to_string(),
            ]
        );
        assert!(format_doctor_report(&report).ends_with("\n\nOpenReel MCP is not ready.\n"));
    }

    #[test]
    fn run_doctor_unreadable_endpoint_file_uses_the_web_wording() {
        let read = || {
            Err(EndpointReadError::Unreadable(
                "Invalid MCP endpoint file at /tmp/mcp-endpoint.json".to_string(),
            ))
        };
        let post = |_endpoint: &McpEndpoint, _message: &Value| -> Result<Value, DoctorPostError> {
            panic!("doctor must not post when the endpoint file is unreadable")
        };
        let deps = DoctorDeps {
            endpoint_file: "/tmp/mcp-endpoint.json".to_string(),
            read_endpoint: &read,
            post: &post,
            runtime_version: "2.0.2",
        };
        let report = run_doctor(&deps);
        assert!(!report.ok);
        assert_eq!(
            report.lines,
            vec![
                "ok    openeditor-native 2.0.2".to_string(),
                "FAIL  Endpoint file is unreadable: Invalid MCP endpoint file at /tmp/mcp-endpoint.json"
                    .to_string(),
                "      Fix: Quit and relaunch OpenReel to rewrite it.".to_string(),
            ]
        );
    }

    #[test]
    fn run_doctor_names_rejected_token_and_stale_endpoint() {
        let read = || Ok(ep());
        let rejected = |_endpoint: &McpEndpoint, _message: &Value| -> Result<Value, DoctorPostError> {
            Err(DoctorPostError::Unauthorized)
        };
        let deps = DoctorDeps {
            endpoint_file: "/tmp/ep.json".to_string(),
            read_endpoint: &read,
            post: &rejected,
            runtime_version: "2.0.2",
        };
        let report = run_doctor(&deps);
        assert!(!report.ok);
        assert_eq!(
            report.lines.last().map(String::as_str),
            Some("      Fix: Relaunch OpenReel, or rotate the token in Settings > MCP.")
        );
        assert!(report
            .lines
            .iter()
            .any(|line| line.as_str() == "FAIL  Server rejected the token (HTTP 401)"));

        let refused = |_endpoint: &McpEndpoint, _message: &Value| -> Result<Value, DoctorPostError> {
            Err(DoctorPostError::ConnectionRefused)
        };
        let deps = DoctorDeps {
            endpoint_file: "/tmp/ep.json".to_string(),
            read_endpoint: &read,
            post: &refused,
            runtime_version: "2.0.2",
        };
        let report = run_doctor(&deps);
        assert!(!report.ok);
        assert!(report
            .lines
            .iter()
            .any(|line| line.as_str() == "FAIL  Nothing is listening at http://127.0.0.1:4001/mcp"));
        assert!(report
            .lines
            .iter()
            .any(|line| line.contains("The endpoint file is stale.")));
    }

    #[test]
    fn run_doctor_reports_other_errors_and_missing_initialize_result() {
        let read = || Ok(ep());
        let other = |_endpoint: &McpEndpoint, _message: &Value| -> Result<Value, DoctorPostError> {
            Err(DoctorPostError::Other("HTTP 500: boom".to_string()))
        };
        let deps = DoctorDeps {
            endpoint_file: "/tmp/ep.json".to_string(),
            read_endpoint: &read,
            post: &other,
            runtime_version: "2.0.2",
        };
        let report = run_doctor(&deps);
        assert!(!report.ok);
        assert!(report
            .lines
            .iter()
            .any(|line| line.as_str() == "FAIL  Could not reach the server: HTTP 500: boom"));

        let empty = |_endpoint: &McpEndpoint, _message: &Value| -> Result<Value, DoctorPostError> {
            Ok(json!({"jsonrpc": "2.0", "id": 1}))
        };
        let deps = DoctorDeps {
            endpoint_file: "/tmp/ep.json".to_string(),
            read_endpoint: &read,
            post: &empty,
            runtime_version: "2.0.2",
        };
        let report = run_doctor(&deps);
        assert!(!report.ok);
        assert!(report
            .lines
            .iter()
            .any(|line| line.as_str() == "FAIL  Server answered initialize with no result"));
    }

    #[test]
    fn run_doctor_reports_tools_list_rpc_and_transport_failures() {
        let read = || Ok(ep());
        let rpc_error = |_endpoint: &McpEndpoint, message: &Value| -> Result<Value, DoctorPostError> {
            if message.get("method").and_then(Value::as_str) == Some("initialize") {
                Ok(json!({"result": {"protocolVersion": "2025-11-25", "serverInfo": {"version": "2.0.2"}}}))
            } else {
                Ok(json!({"error": {"code": -32000, "message": "catalog warming up"}}))
            }
        };
        let deps = DoctorDeps {
            endpoint_file: "/tmp/ep.json".to_string(),
            read_endpoint: &read,
            post: &rpc_error,
            runtime_version: "2.0.2",
        };
        let report = run_doctor(&deps);
        assert!(!report.ok);
        assert!(report
            .lines
            .iter()
            .any(|line| line.as_str() == "FAIL  tools/list failed: catalog warming up"));
        assert!(report
            .lines
            .iter()
            .any(|line| line.starts_with("      Fix: The editor window may still be starting.")));

        let transport_error =
            |_endpoint: &McpEndpoint, message: &Value| -> Result<Value, DoctorPostError> {
                if message.get("method").and_then(Value::as_str) == Some("initialize") {
                    Ok(json!({"result": {"protocolVersion": "2025-11-25", "serverInfo": {"version": "2.0.2"}}}))
                } else {
                    Err(DoctorPostError::Other("reset by peer".to_string()))
                }
            };
        let deps = DoctorDeps {
            endpoint_file: "/tmp/ep.json".to_string(),
            read_endpoint: &read,
            post: &transport_error,
            runtime_version: "2.0.2",
        };
        let report = run_doctor(&deps);
        assert!(!report.ok);
        assert!(report
            .lines
            .iter()
            .any(|line| line.as_str() == "FAIL  tools/list failed: reset by peer"));
        assert!(report
            .lines
            .iter()
            .any(|line| {
                line.as_str()
                    == "      Fix: Wait for OpenReel to finish starting, then run --mcp-stdio --doctor again."
            }));
    }

    #[test]
    fn read_endpoint_file_distinguishes_missing_malformed_and_valid() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "openreel-t3135-endpoint-{}-{nanos}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        assert_eq!(read_endpoint_file(&path), Err(EndpointReadError::Missing));

        std::fs::write(&path, "{not json").expect("write malformed endpoint");
        match read_endpoint_file(&path) {
            Err(EndpointReadError::Unreadable(detail)) => {
                assert!(detail.contains("Invalid MCP endpoint file at"), "{detail}");
            }
            other => panic!("expected unreadable, got {other:?}"),
        }

        std::fs::write(
            &path,
            r#"{"url":"http://127.0.0.1:4555/mcp","port":4555,"token":" tok "}"#,
        )
        .expect("write valid endpoint");
        let endpoint = read_endpoint_file(&path).expect("valid endpoint");
        assert_eq!(endpoint.port, 4555);
        assert_eq!(endpoint.base_url, "http://127.0.0.1:4555/mcp");
        assert_eq!(endpoint.token.as_deref(), Some("tok"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn doctor_post_sends_probe_header_and_maps_http_errors() {
        use std::io::{Read as _, Write as _};

        // Round 1: a well-formed JSON-RPC reply, capturing the request.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind probe listener");
        let port = listener.local_addr().expect("probe addr").port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept probe");
            let mut buf = [0u8; 8192];
            let read = stream.read(&mut buf).expect("read probe request");
            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
            let body = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("write probe reply");
            request
        });
        let endpoint = McpEndpoint {
            base_url: format!("http://127.0.0.1:{port}/mcp"),
            port,
            token: Some("aaa".to_string()),
        };
        let reply = doctor_post(
            &endpoint,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
        )
        .expect("probe reply");
        assert_eq!(reply["result"]["ok"], true);
        let request = server.join().expect("probe server thread");
        assert!(request.starts_with("POST /mcp HTTP/1.1\r\n"), "{request}");
        assert!(
            request.contains(&format!(
                "{}: {}\r\n",
                crate::mcp_clients::MCP_PROBE_HEADER,
                crate::mcp_clients::MCP_PROBE_HEADER_VALUE
            )),
            "{request}"
        );
        assert!(request.contains("Authorization: Bearer aaa\r\n"), "{request}");

        // Round 2: HTTP 401 maps to Unauthorized; HTTP 500 keeps the body.
        for (status_line, body, expected) in [
            (
                "HTTP/1.1 401 Unauthorized",
                r#"{"error":"Unauthorized"}"#,
                DoctorPostError::Unauthorized,
            ),
            (
                "HTTP/1.1 500 Internal Server Error",
                "boom",
                DoctorPostError::Other("HTTP 500: boom".to_string()),
            ),
        ] {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let body = body.to_string();
            let status_line = status_line.to_string();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let response = format!(
                    "{status_line}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            });
            let endpoint = McpEndpoint {
                base_url: format!("http://127.0.0.1:{port}/mcp"),
                port,
                token: Some("stale".to_string()),
            };
            let result = doctor_post(&endpoint, &json!({"jsonrpc": "2.0", "id": 1}));
            assert_eq!(result, Err(expected));
            server.join().expect("error server thread");
        }
    }
}
