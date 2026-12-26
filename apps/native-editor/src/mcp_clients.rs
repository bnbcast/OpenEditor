//! MCP connected-client tracker (T3134, MIGRATION 3.13.4): native port
//! of Electron `apps/desktop/src/main/mcp/client-tracker.ts` plus the
//! `initialize` clientInfo extraction from `main/mcp/core.ts` and the
//! probe-header rule from `main/mcp/http-server.ts`.
//!
//! The tracker is pure state with an injectable clock (`*_at` methods
//! take milliseconds; the plain methods read [`now_ms`]). The live
//! instance lives in `mcp_server::NativeMcpState::client_tracker` (an
//! `Arc<Mutex<..>>` shared across state clones), `handle_connection`
//! records every authorized non-probe request as activity and every
//! `initialize` handshake as a client, and `start_native_mcp` records
//! bind failures as the start error. `mcp_server::mcp_client_status`
//! snapshots it into [`McpClientStatus`] for the Agent Connect sheet and
//! the MCP Server panel.
//!
//! Semantics mirrored from the Electron tracker:
//! - `openreel-mcp-doctor` handshakes are diagnostics, not clients: they
//!   are ignored entirely (not counted, not listed).
//! - Every other `initialize` increments `initialize_count`; a client is
//!   keyed by `name|version` so a reconnect refreshes the existing row
//!   (`connected_at_ms` and `last_seen_at_ms` both move to now) instead
//!   of adding a duplicate.
//! - At most [`MAX_TRACKED_CLIENTS`] rows are kept; when the cap is
//!   exceeded the stalest rows (by `last_seen_at_ms`) are dropped.
//! - Any authorized request refreshes the most recently seen client
//!   (the transport is stateless, so the client that initialized last is
//!   the best guess; ties go to the later row, as in the JS loop).
//! - `connected` is true while any tracked client was seen within
//!   [`CLIENT_ACTIVE_WINDOW_MS`]; rows are returned sorted by
//!   `last_seen_at_ms` descending (stable, like `Array.prototype.sort`).

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::agent_connect::{McpClientInfo, McpClientStatus};

/// A client counts as connected while it has talked to the server within
/// this window (`CLIENT_ACTIVE_WINDOW_MS = 5 * 60_000`).
pub const CLIENT_ACTIVE_WINDOW_MS: u64 = 5 * 60_000;

/// Upper bound on tracked client rows (`MAX_TRACKED_CLIENTS`).
pub const MAX_TRACKED_CLIENTS: usize = 20;

/// `--doctor` identifies itself with this name; it is a diagnostic, not
/// a connected client (`DOCTOR_CLIENT_NAME`).
pub const DOCTOR_CLIENT_NAME: &str = "openreel-mcp-doctor";

/// Name recorded for an `initialize` that carries no usable
/// `params.clientInfo.name` (`core.ts`: `"Unknown client"`).
pub const UNKNOWN_CLIENT_NAME: &str = "Unknown client";

/// `clientInfo.name` is truncated to this many characters (`core.ts`
/// `slice(0, 120)`; Rust counts scalar values, JS counts UTF-16 units).
pub const MAX_CLIENT_NAME_CHARS: usize = 120;

/// `clientInfo.version` is truncated to this many characters (`core.ts`
/// `slice(0, 60)`).
pub const MAX_CLIENT_VERSION_CHARS: usize = 60;

/// Header marking a loopback probe request (`shared/mcp.ts`
/// `MCP_PROBE_HEADER = "x-openreel-probe"`): probes neither count as
/// activity nor record `initialize` handshakes.
pub const MCP_PROBE_HEADER: &str = "x-openreel-probe";

/// Value of [`MCP_PROBE_HEADER`] that marks a probe (`"1"`).
pub const MCP_PROBE_HEADER_VALUE: &str = "1";

/// Wall-clock milliseconds since the Unix epoch (0 before the epoch or
/// on a clock error, matching the JS `Date.now()` fallback shape).
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// One tracked client row (`TrackedClient` in `client-tracker.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedClient {
    pub name: String,
    pub version: Option<String>,
    pub connected_at_ms: u64,
    pub last_seen_at_ms: u64,
}

impl TrackedClient {
    fn key(&self) -> (&str, &str) {
        (self.name.as_str(), self.version.as_deref().unwrap_or(""))
    }
}

/// The connected-client tracker (`client-tracker.ts` module state).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpClientTracker {
    clients: Vec<TrackedClient>,
    initialize_count: u64,
    start_error: Option<String>,
}

impl McpClientTracker {
    /// Record an `initialize` handshake at the current time
    /// (`recordInitialize`).
    pub fn record_initialize(&mut self, name: &str, version: Option<&str>) {
        self.record_initialize_at(name, version, now_ms());
    }

    /// [`Self::record_initialize`] with an explicit clock (milliseconds).
    pub fn record_initialize_at(&mut self, name: &str, version: Option<&str>, now_ms: u64) {
        if name == DOCTOR_CLIENT_NAME {
            return;
        }
        self.initialize_count += 1;
        let key = (name, version.unwrap_or(""));
        if let Some(existing) = self
            .clients
            .iter_mut()
            .find(|client| client.key() == key)
        {
            // A reconnect of the same client: it is a fresh connection,
            // not a long-lived one.
            existing.connected_at_ms = now_ms;
            existing.last_seen_at_ms = now_ms;
            return;
        }
        self.clients.push(TrackedClient {
            name: name.to_string(),
            version: version.map(str::to_string),
            connected_at_ms: now_ms,
            last_seen_at_ms: now_ms,
        });
        if self.clients.len() > MAX_TRACKED_CLIENTS {
            self.clients
                .sort_by(|a, b| b.last_seen_at_ms.cmp(&a.last_seen_at_ms));
            self.clients.truncate(MAX_TRACKED_CLIENTS);
        }
    }

    /// Refresh the most recently seen client at the current time
    /// (`recordActivity`); a no-op before any client has initialized.
    pub fn record_activity(&mut self) {
        self.record_activity_at(now_ms());
    }

    /// [`Self::record_activity`] with an explicit clock (milliseconds).
    pub fn record_activity_at(&mut self, now_ms: u64) {
        if self.clients.is_empty() {
            return;
        }
        // JS: `let latest = clients[0]; for (const c of clients) if
        // (c.lastSeenAt >= latest.lastSeenAt) latest = c;` — the last
        // row among equal timestamps wins.
        let mut latest = 0usize;
        for index in 1..self.clients.len() {
            if self.clients[index].last_seen_at_ms >= self.clients[latest].last_seen_at_ms {
                latest = index;
            }
        }
        self.clients[latest].last_seen_at_ms = now_ms;
    }

    /// Set or clear the server start error (`recordStartError`).
    pub fn record_start_error(&mut self, message: Option<String>) {
        self.start_error = message;
    }

    /// Snapshot the status at the current time (`getMcpClientStatus`).
    pub fn status(&self) -> McpClientStatus {
        self.status_at(now_ms())
    }

    /// [`Self::status`] with an explicit clock (milliseconds).
    pub fn status_at(&self, now_ms: u64) -> McpClientStatus {
        let mut sorted: Vec<&TrackedClient> = self.clients.iter().collect();
        sorted.sort_by(|a, b| b.last_seen_at_ms.cmp(&a.last_seen_at_ms));
        let connected = sorted
            .iter()
            .any(|client| now_ms.saturating_sub(client.last_seen_at_ms) <= CLIENT_ACTIVE_WINDOW_MS);
        McpClientStatus {
            connected,
            clients: sorted
                .iter()
                .map(|client| McpClientInfo {
                    name: client.name.clone(),
                    version: client.version.clone(),
                    connected_at_ms: client.connected_at_ms,
                    last_seen_at_ms: client.last_seen_at_ms,
                })
                .collect(),
            initialize_count: self.initialize_count,
            start_error: self.start_error.clone(),
        }
    }
}

/// The `initialize` handshake identity of one JSON-RPC message
/// (`core.ts` `handleMcpMessage` initialize arm): `Some((name,
/// version))` when `message.method == "initialize"`, `None` for every
/// other message. A usable `params.clientInfo.name` (non-empty string)
/// is truncated to [`MAX_CLIENT_NAME_CHARS`] and its string `version`
/// to [`MAX_CLIENT_VERSION_CHARS`]; anything else records
/// [`UNKNOWN_CLIENT_NAME`] with no version.
pub fn initialize_client_info(message: &Value) -> Option<(String, Option<String>)> {
    if message.get("method").and_then(Value::as_str) != Some("initialize") {
        return None;
    }
    let client_info = message.get("params").and_then(|params| params.get("clientInfo"));
    let name = client_info
        .and_then(|info| info.get("name"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty());
    match name {
        Some(name) => {
            let version = client_info
                .and_then(|info| info.get("version"))
                .and_then(Value::as_str)
                .map(|version| version.chars().take(MAX_CLIENT_VERSION_CHARS).collect());
            Some((
                name.chars().take(MAX_CLIENT_NAME_CHARS).collect(),
                version,
            ))
        }
        None => Some((UNKNOWN_CLIENT_NAME.to_string(), None)),
    }
}

/// Every `initialize` handshake identity in one parsed JSON-RPC payload
/// (a single object or a batch array), in payload order. Non-initialize
/// messages and non-object payloads contribute nothing.
pub fn initialize_client_infos(payload: &Value) -> Vec<(String, Option<String>)> {
    match payload {
        Value::Array(messages) => messages.iter().filter_map(initialize_client_info).collect(),
        Value::Object(_) => initialize_client_info(payload).into_iter().collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn doctor_client_is_not_tracked_as_a_connected_client() {
        let mut tracker = McpClientTracker::default();
        tracker.record_initialize_at(DOCTOR_CLIENT_NAME, Some("1"), 1_000);
        let status = tracker.status_at(1_000);
        assert!(!status.connected);
        assert!(status.clients.is_empty());
        assert_eq!(status.initialize_count, 0);
    }

    #[test]
    fn tracker_starts_empty() {
        let status = McpClientTracker::default().status_at(1_000);
        assert_eq!(
            status,
            McpClientStatus {
                connected: false,
                clients: Vec::new(),
                initialize_count: 0,
                start_error: None,
            }
        );
    }

    #[test]
    fn records_initialize_calls_with_client_info() {
        let mut tracker = McpClientTracker::default();
        tracker.record_initialize_at("claude-code", Some("2.1.0"), 1_000);
        let status = tracker.status_at(1_000);
        assert!(status.connected);
        assert_eq!(status.initialize_count, 1);
        assert_eq!(
            status.clients,
            vec![McpClientInfo {
                name: "claude-code".to_string(),
                version: Some("2.1.0".to_string()),
                connected_at_ms: 1_000,
                last_seen_at_ms: 1_000,
            }]
        );
    }

    #[test]
    fn counts_every_initialize_but_keeps_one_row_per_client_and_version() {
        let mut tracker = McpClientTracker::default();
        tracker.record_initialize_at("cursor", Some("1"), 1_000);
        tracker.record_initialize_at("cursor", Some("1"), 2_000);
        tracker.record_initialize_at("cursor", Some("2"), 2_000);
        let status = tracker.status_at(2_000);
        assert_eq!(status.initialize_count, 3);
        assert_eq!(status.clients.len(), 2);
        // The reconnect refreshed the existing row's timestamps.
        let v1 = status
            .clients
            .iter()
            .find(|client| client.version.as_deref() == Some("1"))
            .expect("v1 row");
        assert_eq!(v1.connected_at_ms, 2_000);
        assert_eq!(v1.last_seen_at_ms, 2_000);
        // A missing version and an empty-string version are distinct keys
        // (`version ?? ""` vs `""` are equal in JS, so both map to "").
        tracker.record_initialize_at("cline", None, 3_000);
        tracker.record_initialize_at("cline", Some(""), 3_000);
        let status = tracker.status_at(3_000);
        assert_eq!(status.initialize_count, 5);
        assert_eq!(
            status
                .clients
                .iter()
                .filter(|client| client.name == "cline")
                .count(),
            1
        );
    }

    #[test]
    fn stops_reporting_connected_once_a_client_has_been_silent_past_the_window() {
        let mut tracker = McpClientTracker::default();
        tracker.record_initialize_at("cline", None, 1_000);
        assert!(!tracker.status_at(1_000 + CLIENT_ACTIVE_WINDOW_MS + 1).connected);
        assert!(tracker.status_at(1_000 + CLIENT_ACTIVE_WINDOW_MS).connected);
        let status = tracker.status_at(1_000 + CLIENT_ACTIVE_WINDOW_MS + 1);
        assert_eq!(status.clients.len(), 1);
        // A clock that moved backwards still reads as connected
        // (JS `t - lastSeenAt <= window` with a negative delta).
        assert!(tracker.status_at(500).connected);
    }

    #[test]
    fn refreshes_the_latest_client_on_activity() {
        let mut tracker = McpClientTracker::default();
        tracker.record_initialize_at("cline", None, 1_000);
        let later = 1_000 + CLIENT_ACTIVE_WINDOW_MS - 10;
        tracker.record_activity_at(later);
        assert!(tracker.status_at(later + CLIENT_ACTIVE_WINDOW_MS - 10).connected);
        assert!(!tracker.status_at(later + CLIENT_ACTIVE_WINDOW_MS + 1).connected);
    }

    #[test]
    fn ignores_activity_before_any_client_has_initialized() {
        let mut tracker = McpClientTracker::default();
        tracker.record_activity_at(5_000);
        assert!(!tracker.status_at(5_000).connected);
        assert!(tracker.status_at(5_000).clients.is_empty());
    }

    #[test]
    fn activity_refreshes_the_most_recent_client_and_ties_go_to_the_later_row() {
        let mut tracker = McpClientTracker::default();
        tracker.record_initialize_at("first", None, 1_000);
        tracker.record_initialize_at("second", None, 2_000);
        tracker.record_activity_at(3_000);
        let status = tracker.status_at(3_000);
        // Sorted by last_seen desc: second (3_000) then first (1_000).
        assert_eq!(status.clients[0].name, "second");
        assert_eq!(status.clients[0].last_seen_at_ms, 3_000);
        assert_eq!(status.clients[1].name, "first");
        assert_eq!(status.clients[1].last_seen_at_ms, 1_000);

        // Equal timestamps: the later row is "latest" (JS `>=` loop).
        let mut tied = McpClientTracker::default();
        tied.record_initialize_at("a", None, 1_000);
        tied.record_initialize_at("b", None, 1_000);
        tied.record_activity_at(2_000);
        let status = tied.status_at(2_000);
        assert_eq!(status.clients[0].name, "b");
        assert_eq!(status.clients[0].last_seen_at_ms, 2_000);
        assert_eq!(status.clients[1].name, "a");
        assert_eq!(status.clients[1].last_seen_at_ms, 1_000);
    }

    #[test]
    fn exposes_and_clears_the_start_error() {
        let mut tracker = McpClientTracker::default();
        tracker.record_start_error(Some("EADDRINUSE: port 4400".to_string()));
        assert_eq!(
            tracker.status_at(1_000).start_error.as_deref(),
            Some("EADDRINUSE: port 4400")
        );
        tracker.record_start_error(None);
        assert_eq!(tracker.status_at(1_000).start_error, None);
    }

    #[test]
    fn caps_tracked_clients_at_twenty_dropping_the_stalest() {
        let mut tracker = McpClientTracker::default();
        for index in 0..(MAX_TRACKED_CLIENTS + 5) {
            tracker.record_initialize_at(&format!("client-{index}"), None, 1_000 + index as u64);
        }
        let status = tracker.status_at(2_000);
        assert_eq!(status.clients.len(), MAX_TRACKED_CLIENTS);
        assert_eq!(status.initialize_count, (MAX_TRACKED_CLIENTS + 5) as u64);
        // The five stalest rows (client-0..client-4) were dropped.
        assert!(status.clients.iter().all(|client| client.name != "client-0"));
        assert!(status.clients.iter().all(|client| client.name != "client-4"));
        assert!(status.clients.iter().any(|client| client.name == "client-5"));
        assert!(status
            .clients
            .iter()
            .any(|client| client.name == format!("client-{}", MAX_TRACKED_CLIENTS + 4)));
        // Sorted newest first.
        let newest = format!("client-{}", MAX_TRACKED_CLIENTS + 4);
        assert_eq!(
            status.clients.first().map(|client| client.name.as_str()),
            Some(newest.as_str())
        );
    }

    #[test]
    fn initialize_client_info_extracts_name_version_truncates_and_defaults_unknown() {
        let full = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "clientInfo": {"name": "claude-code", "version": "2.1.0"}}
        });
        assert_eq!(
            initialize_client_info(&full),
            Some(("claude-code".to_string(), Some("2.1.0".to_string())))
        );

        // No clientInfo at all, empty name, or non-string name: Unknown client.
        for message in [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"clientInfo": {"name": ""}}}),
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"clientInfo": {"name": 7}}}),
        ] {
            assert_eq!(
                initialize_client_info(&message),
                Some((UNKNOWN_CLIENT_NAME.to_string(), None))
            );
        }

        // Non-string version is dropped; string version is kept (even empty).
        assert_eq!(
            initialize_client_info(&json!({
                "method": "initialize",
                "params": {"clientInfo": {"name": "cursor", "version": 9}}
            })),
            Some(("cursor".to_string(), None))
        );
        assert_eq!(
            initialize_client_info(&json!({
                "method": "initialize",
                "params": {"clientInfo": {"name": "cursor", "version": ""}}
            })),
            Some(("cursor".to_string(), Some(String::new())))
        );

        // Name capped at 120 chars, version at 60.
        let long_name = "n".repeat(150);
        let long_version = "v".repeat(90);
        let (name, version) = initialize_client_info(&json!({
            "method": "initialize",
            "params": {"clientInfo": {"name": long_name, "version": long_version}}
        }))
        .expect("initialize");
        assert_eq!(name.chars().count(), MAX_CLIENT_NAME_CHARS);
        assert_eq!(version.map(|v| v.chars().count()), Some(MAX_CLIENT_VERSION_CHARS));

        // Other methods are not handshakes.
        assert_eq!(
            initialize_client_info(&json!({"method": "tools/list", "params": {"clientInfo": {"name": "x"}}})),
            None
        );
        assert_eq!(initialize_client_info(&json!("not an object")), None);
    }

    #[test]
    fn initialize_client_infos_handles_single_batch_and_non_initialize_payloads() {
        let single = json!({"method": "initialize", "params": {"clientInfo": {"name": "cursor", "version": "0.9"}}});
        assert_eq!(
            initialize_client_infos(&single),
            vec![("cursor".to_string(), Some("0.9".to_string()))]
        );
        let batch = json!([
            {"method": "initialize", "params": {"clientInfo": {"name": "a"}}},
            {"method": "tools/list"},
            {"method": "initialize"},
            {"method": "initialize", "params": {"clientInfo": {"name": "b", "version": "1"}}}
        ]);
        assert_eq!(
            initialize_client_infos(&batch),
            vec![
                ("a".to_string(), None),
                (UNKNOWN_CLIENT_NAME.to_string(), None),
                ("b".to_string(), Some("1".to_string())),
            ]
        );
        assert!(initialize_client_infos(&json!({"method": "tools/list"})).is_empty());
        assert!(initialize_client_infos(&json!([1, 2, 3])).is_empty());
        assert!(initialize_client_infos(&json!("nope")).is_empty());
    }
}
