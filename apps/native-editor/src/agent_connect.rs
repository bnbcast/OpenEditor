//! Agent-connect snippets (T3131/T3135, MIGRATION 2.9 agent sheet /
//! 3.13.4): the pure text builders external MCP clients need to reach
//! this app's MCP server, plus the connection-status label and the
//! cross-bridge result normaliser. Ports web
//! `components/onboarding/agent/mcp-connect.ts`, adapted for the native
//! self-hosted stdio shim (T3135): the running executable itself is the
//! shim (`<exe> --mcp-stdio`), so commands no longer invoke `node
//! <shim.js>`.
//!
//! Everything here is pure (no MCP state, no UI); the Agent Connect
//! sheet and the MCP settings panel host it.

/// Placeholder shown when no shim path is known. The native binary is
/// its own stdio shim (T3135), so the placeholder names the native
/// executable instead of the web's Node shim script.
pub const MCP_SHIM_PLACEHOLDER: &str = "<path to openeditor-native>";

/// Fallback URL in the direct-HTTP snippet.
const MCP_URL_PLACEHOLDER: &str = "http://127.0.0.1:<port>/mcp";

/// Fallback token text in the direct-HTTP snippet.
const MCP_TOKEN_PLACEHOLDER: &str = "<token from Settings > MCP>";

fn shim_or_placeholder(shim_path: &str) -> &str {
    if shim_path.is_empty() {
        MCP_SHIM_PLACEHOLDER
    } else {
        shim_path
    }
}

/// Quote `value` for a POSIX shell only when it needs it, so simple
/// paths stay readable (`mcp-connect.ts:7-10`).
pub fn shell_quote(value: &str) -> String {
    let simple = !value.is_empty()
        && value.chars().all(|ch| {
            ch.is_ascii_alphanumeric()
                || matches!(ch, '_' | '@' | '%' | '+' | '=' | ':' | ',' | '.' | '/' | '-')
        });
    if simple {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

/// Claude Code's MCP-add command (`claudeCodeCommand`,
/// `mcp-connect.ts:12-14`), adapted for the native self-hosted shim
/// (T3135): the shell-quoted executable path followed by `--mcp-stdio`
/// instead of `node <shim script>`.
pub fn claude_code_command(shim_path: &str) -> String {
    format!(
        "claude mcp add openreel -- {} --mcp-stdio",
        shell_quote(shim_or_placeholder(shim_path))
    )
}

/// The `mcpServers` config block for a JSON-configured client
/// (`clientConfigJson`, `mcp-connect.ts:16-28`), adapted for the native
/// self-hosted shim (T3135): `command` is the executable path and
/// `args` is `["--mcp-stdio"]`. Built by hand so key order stays
/// `command` before `args` (the project's `serde_json` has no
/// `preserve_order`).
pub fn client_config_json(shim_path: &str) -> String {
    let shim = serde_json::to_string(shim_or_placeholder(shim_path))
        .unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "{{\n  \"mcpServers\": {{\n    \"openreel\": {{\n      \"command\": {shim},\n      \"args\": [\n        \"--mcp-stdio\"\n      ]\n    }}\n  }}\n}}"
    )
}

/// Direct HTTP transport hint (`directHttpSnippet`,
/// `mcp-connect.ts:30-35`): the running server's URL/token or readable
/// placeholders.
pub fn direct_http_snippet(url: Option<&str>, token: Option<&str>) -> String {
    let url = url.filter(|url| !url.is_empty()).unwrap_or(MCP_URL_PLACEHOLDER);
    let token = token
        .filter(|token| !token.is_empty())
        .unwrap_or(MCP_TOKEN_PLACEHOLDER);
    format!("URL: {url}\nAuthorization: Bearer {token}")
}

/// Shim self-check command (`doctorCommand`, `mcp-connect.ts:37-39`),
/// adapted for the native self-hosted shim (T3135): the executable runs
/// its own doctor via `--mcp-stdio --doctor`.
pub fn doctor_command(shim_path: &str) -> String {
    format!(
        "{} --mcp-stdio --doctor",
        shell_quote(shim_or_placeholder(shim_path))
    )
}

/// One `testConnection()` result after normalisation
/// (`McpTestConnectionResult`, `mcp-connect.ts:41-48`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpTestConnectionResult {
    pub ok: bool,
    pub message: Option<String>,
    /// Tool count from a real `tools/list` (integer-valued on the wire).
    pub tool_count: Option<i64>,
    /// Rust bridge extra field (Electron omits it).
    pub port: Option<i64>,
}

/// Normalise a `testConnection()` result across bridges
/// (`normalizeTestConnectionResult`, `mcp-connect.ts:57-76`): accepts
/// camelCase and the legacy snake_case / `error` variants so a stale
/// shell build degrades to a readable failure.
pub fn normalize_test_connection_result(raw: &serde_json::Value) -> McpTestConnectionResult {
    let Some(result) = raw.as_object() else {
        return McpTestConnectionResult {
            ok: false,
            message: Some("No response".to_string()),
            tool_count: None,
            port: None,
        };
    };
    let message = result
        .get("message")
        .and_then(serde_json::Value::as_str)
        .or_else(|| result.get("error").and_then(serde_json::Value::as_str))
        .map(str::to_string);
    let tool_count = result
        .get("toolCount")
        .and_then(serde_json::Value::as_i64)
        .or_else(|| result.get("tool_count").and_then(serde_json::Value::as_i64));
    let port = result.get("port").and_then(serde_json::Value::as_i64);
    McpTestConnectionResult {
        ok: result.get("ok") == Some(&serde_json::Value::Bool(true)),
        message,
        tool_count,
        port,
    }
}

/// One connected MCP client (`OpenReelMcpClientStatus.clients[]`).
/// `connected_at_ms` / `last_seen_at_ms` are the tracker's epoch
/// milliseconds (T3134, `mcp_clients.rs`); the label only reads
/// `name` / `version`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpClientInfo {
    pub name: String,
    pub version: Option<String>,
    pub connected_at_ms: u64,
    pub last_seen_at_ms: u64,
}

/// The main-side client tracker (`OpenReelMcpClientStatus`): the
/// snapshot `mcp_clients::McpClientTracker::status` produces (T3134).
/// `initialize_count` counts every non-doctor `initialize` handshake
/// since start; `start_error` is the server's bind failure, if any.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpClientStatus {
    pub connected: bool,
    pub clients: Vec<McpClientInfo>,
    pub initialize_count: u64,
    pub start_error: Option<String>,
}

/// `(connected, text)` for the status line
/// (`connectionLabel`, `mcp-connect.ts:155-163`): "Waiting for a
/// client…" until one connects, then "Connected: Name Version" with a
/// `+N` suffix for further clients.
pub fn connection_label(client_status: Option<&McpClientStatus>) -> (bool, String) {
    let Some(status) = client_status.filter(|status| status.connected) else {
        return (false, "Waiting for a client\u{2026}".to_string());
    };
    let Some(latest) = status.clients.first() else {
        return (false, "Waiting for a client\u{2026}".to_string());
    };
    let name = match latest.version.as_deref().filter(|version| !version.is_empty()) {
        Some(version) => format!("{} {version}", latest.name),
        None => latest.name.clone(),
    };
    let extra = if status.clients.len() > 1 {
        format!(" +{}", status.clients.len() - 1)
    } else {
        String::new()
    };
    (true, format!("Connected: {name}{extra}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shell_quote_only_quotes_when_needed() {
        assert_eq!(shell_quote("/usr/local/bin/shim.js"), "/usr/local/bin/shim.js");
        assert_eq!(shell_quote("C:\\tools\\shim.js"), "'C:\\tools\\shim.js'");
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn claude_code_command_and_doctor_use_placeholder_or_path() {
        assert_eq!(
            claude_code_command(""),
            "claude mcp add openreel -- '<path to openeditor-native>' --mcp-stdio"
        );
        assert_eq!(
            claude_code_command("/opt/openeditor-native"),
            "claude mcp add openreel -- /opt/openeditor-native --mcp-stdio"
        );
        assert_eq!(
            doctor_command(""),
            "'<path to openeditor-native>' --mcp-stdio --doctor"
        );
        assert_eq!(
            doctor_command("/opt/openeditor-native"),
            "/opt/openeditor-native --mcp-stdio --doctor"
        );
        // A Windows executable path with spaces is POSIX-quoted like the web helper.
        assert_eq!(
            claude_code_command("C:\\Program Files\\OpenReel\\openeditor-native.exe"),
            "claude mcp add openreel -- 'C:\\Program Files\\OpenReel\\openeditor-native.exe' --mcp-stdio"
        );
    }

    #[test]
    fn client_config_json_uses_the_native_executable_and_mcp_stdio_arg() {
        assert_eq!(
            client_config_json("openeditor-native.exe"),
            "{\n  \"mcpServers\": {\n    \"openreel\": {\n      \"command\": \"openeditor-native.exe\",\n      \"args\": [\n        \"--mcp-stdio\"\n      ]\n    }\n  }\n}"
        );
        assert!(client_config_json("").contains("<path to openeditor-native>"));
        // Windows paths are JSON-escaped like JSON.stringify.
        assert!(client_config_json("C:\\a\\b.exe").contains("\"C:\\\\a\\\\b.exe\""));
    }

    #[test]
    fn direct_http_snippet_uses_status_or_placeholders() {
        assert_eq!(
            direct_http_snippet(None, None),
            "URL: http://127.0.0.1:<port>/mcp\nAuthorization: Bearer <token from Settings > MCP>"
        );
        assert_eq!(
            direct_http_snippet(Some("http://127.0.0.1:9/mcp"), Some("abc")),
            "URL: http://127.0.0.1:9/mcp\nAuthorization: Bearer abc"
        );
        assert_eq!(
            direct_http_snippet(Some(""), Some("")),
            "URL: http://127.0.0.1:<port>/mcp\nAuthorization: Bearer <token from Settings > MCP>"
        );
    }

    #[test]
    fn normalize_test_connection_result_accepts_bridge_variants() {
        assert_eq!(
            normalize_test_connection_result(&json!({"ok": true, "toolCount": 7, "port": 1234})),
            McpTestConnectionResult {
                ok: true,
                message: None,
                tool_count: Some(7),
                port: Some(1234),
            }
        );
        assert_eq!(
            normalize_test_connection_result(&json!({"ok": false, "error": "boom"})),
            McpTestConnectionResult {
                ok: false,
                message: Some("boom".to_string()),
                tool_count: None,
                port: None,
            }
        );
        assert_eq!(
            normalize_test_connection_result(&json!({"ok": true, "tool_count": 2})),
            McpTestConnectionResult {
                ok: true,
                message: None,
                tool_count: Some(2),
                port: None,
            }
        );
        assert_eq!(
            normalize_test_connection_result(&json!("nope")),
            McpTestConnectionResult {
                ok: false,
                message: Some("No response".to_string()),
                tool_count: None,
                port: None,
            }
        );
        // `ok` must be literally true.
        assert!(!normalize_test_connection_result(&json!({"ok": "true"})).ok);
    }

    #[test]
    fn connection_label_covers_waiting_single_and_multi() {
        assert_eq!(
            connection_label(None),
            (false, "Waiting for a client\u{2026}".to_string())
        );
        assert_eq!(
            connection_label(Some(&McpClientStatus::default())),
            (false, "Waiting for a client\u{2026}".to_string())
        );
        let one = McpClientStatus {
            connected: true,
            clients: vec![McpClientInfo {
                name: "Claude Code".to_string(),
                version: Some("2.1.0".to_string()),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            connection_label(Some(&one)),
            (true, "Connected: Claude Code 2.1.0".to_string())
        );
        let two = McpClientStatus {
            connected: true,
            clients: vec![
                McpClientInfo {
                    name: "Claude Code".to_string(),
                    version: None,
                    ..Default::default()
                },
                McpClientInfo {
                    name: "Other".to_string(),
                    version: None,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            connection_label(Some(&two)),
            (true, "Connected: Claude Code +1".to_string())
        );
    }
}
