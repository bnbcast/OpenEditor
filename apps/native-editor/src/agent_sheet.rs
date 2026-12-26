//! Agent Connect sheet (T3132, MIGRATION 2.9 / 3.13.4): native port of
//! the web agent onboarding sheet (`components/onboarding/agent/`):
//! `AgentConnectCard.tsx` + `ConnectSnippets.tsx` + the modal `Sheet.tsx`
//! host semantics, over the pure snippet builders in `agent_connect.rs`.
//!
//! Pure state plus one [`render_agent_sheet`] entry point. The caller
//! passes the live status snapshot (`None` while checking), an
//! `auto_allow` mirror of the settings toggle, the frame time (copy
//! flash) and the app i18n table; the sheet reports the frame's
//! [`AgentSheetOutcome`]. The clipboard write itself goes through
//! `ui.ctx().copy_text`, matching the other panels.
//!
//! The native binary is its own stdio shim (T3135):
//! `app.rs:mcp_sheet_status` surfaces the running executable as the
//! shim path, so the Claude Code and Claude Desktop tabs copy real
//! commands (`<exe> --mcp-stdio`) and the Direct HTTP tab shows the live
//! loopback URL and bearer token with the token masked in the shown
//! text and real on copy. The web's "not available yet" retry state
//! remains only as the fallback when no shim path / status is known yet.

use crate::agent_connect::{
    claude_code_command, client_config_json, connection_label, direct_http_snippet, doctor_command,
    McpClientStatus,
};

/// How long the copy button keeps its confirmation (web 1.6 s flash).
pub const COPY_FLASH_SECS: f64 = 1.6;

/// Length of the token mask in the shown Direct HTTP snippet
/// (web `"•".repeat(16)`).
pub const TOKEN_MASK_LEN: usize = 16;

/// Connection-method tabs in web order (`ConnectSnippets.tsx` TABS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentTab {
    ClaudeCode,
    Desktop,
    Http,
}

impl AgentTab {
    /// Web tab order.
    pub const ALL: [AgentTab; 3] = [AgentTab::ClaudeCode, AgentTab::Desktop, AgentTab::Http];

    /// Stable id (`claude-code`, `desktop`, `http`), used for test ids
    /// on the web.
    pub fn id(self) -> &'static str {
        match self {
            AgentTab::ClaudeCode => "claude-code",
            AgentTab::Desktop => "desktop",
            AgentTab::Http => "http",
        }
    }

    /// Tab label. Untranslated on the web too (product/client names).
    pub fn label(self) -> &'static str {
        match self {
            AgentTab::ClaudeCode => "Claude Code",
            AgentTab::Desktop => "Claude Desktop \u{00b7} Cursor \u{00b7} Cline",
            AgentTab::Http => "Direct HTTP",
        }
    }

    /// Zero-based position in [`Self::ALL`].
    pub fn index(self) -> usize {
        match self {
            AgentTab::ClaudeCode => 0,
            AgentTab::Desktop => 1,
            AgentTab::Http => 2,
        }
    }
}

/// Keyboard tab navigation keys (web `onKeyDown`: ArrowRight, ArrowLeft,
/// Home, End).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTabKey {
    Next,
    Prev,
    First,
    Last,
}

/// Tab selected after pressing `key` while `current` is selected. The
/// arrow keys wrap around the tab list; Home/End jump to the ends.
pub fn tab_after_key(current: AgentTab, key: AgentTabKey) -> AgentTab {
    let count = AgentTab::ALL.len();
    let index = current.index();
    let next = match key {
        AgentTabKey::Next => (index + 1) % count,
        AgentTabKey::Prev => (index + count - 1) % count,
        AgentTabKey::First => 0,
        AgentTabKey::Last => count - 1,
    };
    AgentTab::ALL[next]
}

/// Live MCP status the sheet renders (`OpenReelMcpStatus` +
/// `getClientStatus` on the web). `None` at the call site means the
/// status has not been read yet ("Checking server…").
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpSheetStatus {
    pub running: bool,
    /// Live count from a real `tools/list`; `None` when unknown or not
    /// running.
    pub tool_count: Option<usize>,
    /// Path to the stdio shim: the running native executable (the
    /// binary self-hosts the shim via `--mcp-stdio`, T3135); `None` only
    /// when the path is unknown, in which case the Claude Code / Desktop
    /// tabs offer the retry state.
    pub shim_path: Option<String>,
    /// Loopback MCP URL (`http://127.0.0.1:<port>/mcp`) while running.
    pub url: Option<String>,
    /// Bearer token while running.
    pub token: Option<String>,
    /// Startup failure surfaced by the client tracker, when any.
    pub start_error: Option<String>,
    /// Connected-client tracker (`getClientStatus`).
    pub clients: Option<McpClientStatus>,
}

/// Build the sheet status from the live server fields, mirroring the
/// web `getStatus` + `tools/list` + client tracker combination: the URL
/// and token exist only while the server is running, and the tool count
/// is shown only while running (the registry size is otherwise hidden).
pub fn status_from_live(
    running: bool,
    port: Option<u16>,
    token: &str,
    tool_count: usize,
    shim_path: Option<&str>,
    clients: Option<McpClientStatus>,
    start_error: Option<String>,
) -> McpSheetStatus {
    McpSheetStatus {
        running,
        tool_count: running.then_some(tool_count),
        shim_path: shim_path.filter(|path| !path.is_empty()).map(str::to_string),
        url: if running {
            port.map(|port| format!("http://127.0.0.1:{port}/mcp"))
        } else {
            None
        },
        token: if running {
            Some(token.to_string()).filter(|token| !token.is_empty())
        } else {
            None
        },
        start_error,
        clients,
    }
}

/// Server status chip text (`AgentConnectCard.tsx` chip): "Checking
/// server…" before the first read, then running (with the live tool
/// count once known) or not running.
pub fn status_chip(status: Option<&McpSheetStatus>) -> String {
    match status {
        None => "Checking server\u{2026}".to_string(),
        Some(status) if status.running => match status.tool_count {
            Some(count) => format!("Server running \u{00b7} {count} tools"),
            None => "Server running".to_string(),
        },
        Some(_) => "Server not running".to_string(),
    }
}

/// One tab's rendered + copyable snippet (`content[tab]` in
/// `ConnectSnippets.tsx`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSnippet {
    /// Text shown in the block (the Direct HTTP token is masked).
    pub shown: String,
    /// Text placed on the clipboard.
    pub copy: String,
    /// Accessible name / noun used in the copy tooltip ("Command",
    /// "Config", "Connection details").
    pub label: &'static str,
    /// Help line above the block.
    pub help: &'static str,
}

/// The shim path the snippets should use ("" when unknown, matching web
/// `status?.shimPath ?? ""`).
pub fn shim_path_of(status: Option<&McpSheetStatus>) -> &str {
    status
        .and_then(|status| status.shim_path.as_deref())
        .unwrap_or("")
}

/// Snippet for `tab` built from the live status (never a placeholder
/// when the shim path / URL / token are known).
pub fn snippet_for(status: Option<&McpSheetStatus>, tab: AgentTab) -> AgentSnippet {
    match tab {
        AgentTab::ClaudeCode => AgentSnippet {
            shown: claude_code_command(shim_path_of(status)),
            copy: claude_code_command(shim_path_of(status)),
            label: "Command",
            help: "Run this once in a terminal. Claude Code then lists OpenReel as an MCP server.",
        },
        AgentTab::Desktop => AgentSnippet {
            shown: client_config_json(shim_path_of(status)),
            copy: client_config_json(shim_path_of(status)),
            label: "Config",
            help: "Add this to the client's MCP config and restart it. The shim finds the running app on its own.",
        },
        AgentTab::Http => {
            let (shown, copy) = match status {
                None => {
                    let snippet = direct_http_snippet(None, None);
                    (snippet.clone(), snippet)
                }
                Some(status) => {
                    let masked = if status.token.as_deref().is_some_and(|token| !token.is_empty()) {
                        "\u{2022}".repeat(TOKEN_MASK_LEN)
                    } else {
                        String::new()
                    };
                    (
                        direct_http_snippet(status.url.as_deref(), Some(&masked)),
                        direct_http_snippet(status.url.as_deref(), status.token.as_deref()),
                    )
                }
            };
            AgentSnippet {
                shown,
                copy,
                label: "Connection details",
                help: "For clients that speak HTTP directly. Loopback only; the token is required on every request.",
            }
        }
    }
}

/// Whether the tab shows the "connection helper is not available yet"
/// retry state instead of a code block: the shim path is unknown and
/// the tab is not the Direct HTTP one (`ConnectSnippets.tsx`).
pub fn needs_shim_retry(status: Option<&McpSheetStatus>, tab: AgentTab) -> bool {
    tab != AgentTab::Http && shim_path_of(status).is_empty()
}

/// Sheet UI state: selected tab and the transient copy confirmation.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSheetState {
    pub tab: AgentTab,
    /// Tab whose snippet was last copied (while the flash runs).
    pub copied: Option<AgentTab>,
    /// Frame time (seconds) at which the copy flash expires.
    pub copied_until_secs: Option<f64>,
}

impl Default for AgentSheetState {
    fn default() -> Self {
        Self {
            tab: AgentTab::ClaudeCode,
            copied: None,
            copied_until_secs: None,
        }
    }
}

impl AgentSheetState {
    /// Select a tab (click or keyboard).
    pub fn select(&mut self, tab: AgentTab) {
        self.tab = tab;
    }

    /// Apply a keyboard navigation key to the tab strip.
    pub fn handle_tab_key(&mut self, key: AgentTabKey) {
        self.tab = tab_after_key(self.tab, key);
    }

    /// Record that `tab`'s snippet was copied at frame time `now_secs`:
    /// the confirmation shows until `now_secs + COPY_FLASH_SECS`.
    pub fn mark_copied(&mut self, tab: AgentTab, now_secs: f64) {
        self.copied = Some(tab);
        self.copied_until_secs = Some(now_secs + COPY_FLASH_SECS);
    }

    /// Whether `tab`'s copy confirmation is showing at `now_secs`.
    pub fn is_copied(&self, tab: AgentTab, now_secs: f64) -> bool {
        self.copied == Some(tab)
            && self
                .copied_until_secs
                .is_some_and(|until| now_secs < until)
    }

    /// Clear an expired copy confirmation (called at the top of every
    /// rendered frame).
    pub fn tick(&mut self, now_secs: f64) {
        if self
            .copied_until_secs
            .is_some_and(|until| now_secs >= until)
        {
            self.copied = None;
            self.copied_until_secs = None;
        }
    }
}

/// Outcome of one rendered Agent Connect sheet frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AgentSheetOutcome {
    /// Snippet copied to the clipboard this frame (already written via
    /// `ui.ctx().copy_text`).
    pub copied: Option<AgentTab>,
    /// "Try again" pressed in the missing-shim state.
    pub retry_requested: bool,
}

/// Render the `ConnectSnippets` block (connection-method tabs + the
/// selected tab's help, snippet, copy button and doctor hint, or the
/// missing-shim retry state). Shared by the Agent Connect sheet and the
/// MCP settings panel (`mcp_panel.rs`).
pub fn render_connect_snippets(
    ui: &mut egui::Ui,
    state: &mut AgentSheetState,
    status: Option<&McpSheetStatus>,
    now_secs: f64,
    i18n: &crate::i18n::I18n,
) -> AgentSheetOutcome {
    state.tick(now_secs);
    let mut outcome = AgentSheetOutcome::default();

    // Connection-method tabs.
    ui.horizontal_wrapped(|ui| {
        for tab in AgentTab::ALL {
            if ui.selectable_label(state.tab == tab, tab.label()).clicked() {
                state.select(tab);
            }
        }
    });

    let tab = state.tab;
    let snippet = snippet_for(status, tab);
    ui.label(i18n.t(snippet.help, &[]));

    if needs_shim_retry(status, tab) {
        ui.horizontal_wrapped(|ui| {
            ui.label(i18n.t(
                "The connection helper is not available yet, so there is no command to copy. Make sure OpenReel finished starting, then try again.",
                &[],
            ));
            if ui.button(i18n.t("Try again", &[])).clicked() {
                outcome.retry_requested = true;
            }
        });
    } else {
        let copied = state.is_copied(tab, now_secs);
        let label_lower = snippet.label.to_lowercase();
        let copy_hover = i18n.t("Copy {value}", &[("value", label_lower.as_str())]);
        ui.horizontal_wrapped(|ui| {
            let button_label = if copied {
                i18n.t("Copied", &[])
            } else {
                i18n.t("Copy", &[])
            };
            if ui.button(button_label).on_hover_text(copy_hover).clicked() {
                ui.ctx().copy_text(snippet.copy.clone());
                state.mark_copied(tab, now_secs);
                outcome.copied = Some(tab);
            }
            ui.weak(snippet.label);
        });
        ui.monospace(&snippet.shown);
        if tab != AgentTab::Http {
            let shim = shim_path_of(status);
            if !shim.is_empty() {
                ui.label(format!(
                    "{} {} {}",
                    i18n.t("Not connecting? Run", &[]),
                    doctor_command(shim),
                    i18n.t("to see which step fails.", &[]),
                ));
            }
        }
    }

    outcome
}

/// Render the Agent Connect sheet (`AgentConnectCard` + `ConnectSnippets`).
/// `status` is `None` while the server status is being read; `auto_allow`
/// is the card's auto-allow switch (the caller maps it to the settings
/// toggle and applies/saves the change).
pub fn render_agent_sheet(
    ui: &mut egui::Ui,
    state: &mut AgentSheetState,
    status: Option<&McpSheetStatus>,
    auto_allow: &mut bool,
    now_secs: f64,
    i18n: &crate::i18n::I18n,
) -> AgentSheetOutcome {
    state.tick(now_secs);

    ui.heading(i18n.t("Let your agent drive OpenReel.", &[]));
    ui.label(i18n.t(
        "Claude Code, Claude Desktop, Cursor and Cline can create projects, import media, edit and export through the same tools as the built-in chat.",
        &[],
    ));
    ui.add_space(4.0);

    // Status chips: server chip (live tools/list count) + the client
    // indicator from the main-side initialize tracker.
    ui.horizontal_wrapped(|ui| {
        ui.label(status_chip(status));
        let (_, text) = connection_label(status.and_then(|status| status.clients.as_ref()));
        ui.label(text);
    });

    if let Some(error) = status
        .and_then(|status| status.start_error.as_deref())
        .filter(|error| !error.is_empty())
    {
        ui.label(format!(
            "{} {error}. {}",
            i18n.t("The MCP server could not start:", &[]),
            i18n.t(
                "Quit and reopen OpenReel, or set a different port with OPENREEL_MCP_PORT.",
                &[],
            ),
        ));
    }

    ui.separator();

    let outcome = render_connect_snippets(ui, state, status, now_secs, i18n);

    ui.separator();

    ui.checkbox(
        auto_allow,
        i18n.t("Allow agents to delete and export without asking.", &[]),
    );
    ui.label(i18n.t(
        "When this is off, destructive and long-running tool calls are refused. Turn it back on to allow them. It is on by default so existing agent setups keep working.",
        &[],
    ));
    ui.label(i18n.t("Agents don't need this window open or in front.", &[]));

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_connect::{McpClientInfo, McpClientStatus};

    fn status(running: bool, tool_count: Option<usize>, shim: Option<&str>) -> McpSheetStatus {
        McpSheetStatus {
            running,
            tool_count,
            shim_path: shim.map(str::to_string),
            url: running.then(|| "http://127.0.0.1:4400/mcp".to_string()),
            token: running.then(|| "tok-123".to_string()),
            start_error: None,
            clients: None,
        }
    }

    fn run_agent_frame(
        ctx: &egui::Context,
        state: &mut AgentSheetState,
        status: Option<&McpSheetStatus>,
        auto_allow: &mut bool,
        now_secs: f64,
        i18n: &crate::i18n::I18n,
    ) -> AgentSheetOutcome {
        let mut outcome = AgentSheetOutcome::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                outcome = render_agent_sheet(ui, state, status, auto_allow, now_secs, i18n);
            });
        });
        outcome
    }

    #[test]
    fn status_chip_follows_server_state() {
        assert_eq!(status_chip(None), "Checking server\u{2026}");
        assert_eq!(status_chip(Some(&status(false, None, None))), "Server not running");
        assert_eq!(status_chip(Some(&status(true, None, None))), "Server running");
        assert_eq!(
            status_chip(Some(&status(true, Some(412), None))),
            "Server running \u{00b7} 412 tools"
        );
        // A count is ignored while the server is not running.
        assert_eq!(
            status_chip(Some(&status(false, Some(3), None))),
            "Server not running"
        );
    }

    #[test]
    fn status_from_live_builds_url_token_and_tool_count_only_while_running() {
        let live = status_from_live(
            true,
            Some(4400),
            "tok",
            7,
            Some("/opt/shim.js"),
            None,
            None,
        );
        assert!(live.running);
        assert_eq!(live.url.as_deref(), Some("http://127.0.0.1:4400/mcp"));
        assert_eq!(live.token.as_deref(), Some("tok"));
        assert_eq!(live.tool_count, Some(7));
        assert_eq!(live.shim_path.as_deref(), Some("/opt/shim.js"));
        let stopped = status_from_live(false, Some(4400), "tok", 7, Some(""), None, None);
        assert!(!stopped.running);
        assert_eq!(stopped.url, None);
        assert_eq!(stopped.token, None);
        assert_eq!(stopped.tool_count, None);
        assert_eq!(stopped.shim_path, None);
    }

    #[test]
    fn snippets_use_live_shim_path_and_mask_the_http_token_on_screen() {
        let live = status(true, Some(412), Some("/opt/openeditor-native"));
        let command = snippet_for(Some(&live), AgentTab::ClaudeCode);
        assert_eq!(command.label, "Command");
        assert_eq!(
            command.copy,
            "claude mcp add openreel -- /opt/openeditor-native --mcp-stdio"
        );
        assert_eq!(command.shown, command.copy);

        let config = snippet_for(Some(&live), AgentTab::Desktop);
        assert_eq!(config.label, "Config");
        let parsed: serde_json::Value = serde_json::from_str(&config.copy).expect("valid JSON");
        assert_eq!(
            parsed["mcpServers"]["openreel"]["command"].as_str(),
            Some("/opt/openeditor-native")
        );
        assert_eq!(
            parsed["mcpServers"]["openreel"]["args"].as_array().map(Vec::len),
            Some(1)
        );
        assert_eq!(
            parsed["mcpServers"]["openreel"]["args"][0].as_str(),
            Some("--mcp-stdio")
        );

        let http = snippet_for(Some(&live), AgentTab::Http);
        assert_eq!(http.label, "Connection details");
        assert!(http.copy.contains("URL: http://127.0.0.1:4400/mcp"));
        assert!(http.copy.contains("Authorization: Bearer tok-123"));
        assert!(http.shown.contains("URL: http://127.0.0.1:4400/mcp"));
        assert!(http.shown.contains("Authorization: Bearer "));
        assert!(!http.shown.contains("tok-123"), "token must be masked on screen");
        let mask = "\u{2022}".repeat(TOKEN_MASK_LEN);
        assert!(http.shown.contains(mask.as_str()));

        // Without a status both snippets fall back to readable placeholders.
        let none_http = snippet_for(None, AgentTab::Http);
        assert_eq!(none_http.shown, none_http.copy);
        assert!(none_http.copy.contains("http://127.0.0.1:<port>/mcp"));
        assert!(none_http.copy.contains("<token from Settings > MCP>"));
        assert_eq!(
            snippet_for(None, AgentTab::ClaudeCode).copy,
            "claude mcp add openreel -- '<path to openeditor-native>' --mcp-stdio"
        );
        // A status with an empty token shows (and copies) the placeholder.
        let no_token = McpSheetStatus {
            token: None,
            ..status(true, Some(1), Some("/x/shim.js"))
        };
        let t = snippet_for(Some(&no_token), AgentTab::Http);
        assert!(t.shown.contains("<token from Settings > MCP>"));
        assert!(t.copy.contains("<token from Settings > MCP>"));
    }

    #[test]
    fn missing_shim_offers_retry_except_on_the_http_tab() {
        let none: Option<&McpSheetStatus> = None;
        let no_shim = status(true, None, None);
        let with_shim = status(true, None, Some("/x/shim.js"));
        for status in [none, Some(&no_shim)] {
            assert!(needs_shim_retry(status, AgentTab::ClaudeCode));
            assert!(needs_shim_retry(status, AgentTab::Desktop));
            assert!(!needs_shim_retry(status, AgentTab::Http));
        }
        assert!(!needs_shim_retry(Some(&with_shim), AgentTab::ClaudeCode));
        assert!(!needs_shim_retry(Some(&with_shim), AgentTab::Desktop));
    }

    #[test]
    fn tab_keys_wrap_and_home_end_jump_to_the_ends() {
        assert_eq!(AgentTab::ALL.len(), 3);
        assert_eq!(AgentTab::ALL[0].id(), "claude-code");
        assert_eq!(AgentTab::ALL[1].id(), "desktop");
        assert_eq!(AgentTab::ALL[2].id(), "http");
        assert_eq!(tab_after_key(AgentTab::ClaudeCode, AgentTabKey::Next), AgentTab::Desktop);
        assert_eq!(tab_after_key(AgentTab::Http, AgentTabKey::Next), AgentTab::ClaudeCode);
        assert_eq!(tab_after_key(AgentTab::ClaudeCode, AgentTabKey::Prev), AgentTab::Http);
        assert_eq!(tab_after_key(AgentTab::Desktop, AgentTabKey::Prev), AgentTab::ClaudeCode);
        assert_eq!(tab_after_key(AgentTab::Http, AgentTabKey::First), AgentTab::ClaudeCode);
        assert_eq!(tab_after_key(AgentTab::ClaudeCode, AgentTabKey::Last), AgentTab::Http);
        let mut state = AgentSheetState::default();
        assert_eq!(state.tab, AgentTab::ClaudeCode);
        state.handle_tab_key(AgentTabKey::Prev);
        assert_eq!(state.tab, AgentTab::Http);
        state.select(AgentTab::Desktop);
        assert_eq!(state.tab, AgentTab::Desktop);
    }

    #[test]
    fn copied_flash_expires_after_the_web_delay() {
        let mut state = AgentSheetState::default();
        assert!(!state.is_copied(AgentTab::Http, 10.0));
        state.mark_copied(AgentTab::Http, 10.0);
        assert!(state.is_copied(AgentTab::Http, 10.0));
        assert!(state.is_copied(AgentTab::Http, 11.59));
        assert!(!state.is_copied(AgentTab::ClaudeCode, 10.5));
        state.tick(11.0);
        assert_eq!(state.copied, Some(AgentTab::Http));
        state.tick(11.6);
        assert_eq!(state.copied, None);
        assert_eq!(state.copied_until_secs, None);
        assert!(!state.is_copied(AgentTab::Http, 11.6));
    }

    #[test]
    fn render_agent_sheet_smoke_covers_live_and_missing_shim_states() {
        let ctx = egui::Context::default();
        let i18n = crate::i18n::I18n::default();
        let mut state = AgentSheetState::default();
        let mut auto_allow = true;

        // No status yet, Claude Code tab: missing-shim retry state renders.
        let none = run_agent_frame(&ctx, &mut state, None, &mut auto_allow, 1.0, &i18n);
        assert_eq!(none, AgentSheetOutcome::default());
        assert_eq!(state.tab, AgentTab::ClaudeCode);
        assert!(auto_allow);

        // Live status with the HTTP tab + connected client renders the
        // masked snippet, the chips and the toggle without mutating state.
        state.select(AgentTab::Http);
        let live = McpSheetStatus {
            clients: Some(McpClientStatus {
                connected: true,
                clients: vec![McpClientInfo {
                    name: "Claude Code".to_string(),
                    version: Some("2.1.0".to_string()),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..status(true, Some(412), Some("/opt/shim.js"))
        };
        let some = run_agent_frame(&ctx, &mut state, Some(&live), &mut auto_allow, 2.0, &i18n);
        assert_eq!(some, AgentSheetOutcome::default());
        assert_eq!(state.tab, AgentTab::Http);
        assert!(auto_allow);

        // Claude Code tab with a shim path renders the doctor hint state.
        state.select(AgentTab::ClaudeCode);
        let shim = run_agent_frame(&ctx, &mut state, Some(&live), &mut auto_allow, 3.0, &i18n);
        assert_eq!(shim, AgentSheetOutcome::default());
        assert_eq!(state.tab, AgentTab::ClaudeCode);
    }
}
