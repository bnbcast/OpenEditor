//! MCP Server settings panel (T3133, MIGRATION 3.13.4): native port of
//! web `components/editor/settings/McpPanel.tsx`, hosted by the app as
//! the toggled "MCP Server" window (`app.rs:mcp_window`).
//!
//! Renders the server rows (Status / Client / Tools / URL / Token with
//! show-hide, copy and rotate, plus a live "Test connection" action whose
//! loopback round trip runs off the UI thread), the workflow catalog, the
//! shared `ConnectSnippets` tabs (`agent_sheet::render_connect_snippets`),
//! the allowed-folders editor over `Settings::mcp_allowed_roots` and the
//! auto-allow switch (mirror of `!Settings::mcp_require_confirmation`).
//!
//! Everything is pure state + one [`render_mcp_panel`] entry point; the
//! caller owns settings persistence, the live server hooks
//! (`mcp_server::rotate_mcp_token`, `apply_mcp_allowed_roots`,
//! `apply_mcp_confirmation_policy`) and the background probe thread
//! (`mcp_server::test_mcp_connection`).
//!
//! Native deviations from the web panel (deliberate): the allowed-roots
//! store is `Settings::mcp_allowed_roots` where an empty list is the
//! deny-all default (the web main process has six home-folder defaults
//! instead), so the empty state says "No folders allowed yet" and
//! "Reset to defaults" clears the list; the test result is shown inline
//! next to the button instead of only as a toast (the host also puts it
//! on the status line).

use crate::agent_sheet::{
    render_connect_snippets, snippet_for, AgentSheetState, McpSheetStatus,
};

/// Bullets shown instead of the bearer token while hidden
/// (`McpPanel.tsx` `"•".repeat(32)`).
pub const TOKEN_HIDDEN_MASK_LEN: usize = 32;

/// Em dash shown when a value is unavailable (web `"—"`).
pub const NO_VALUE: &str = "\u{2014}";

/// Validation errors from the allowed-folders editor (web
/// `translateNow(...)` strings, resolved through `I18n::t` at render).
pub const ALLOWED_ROOT_ABSOLUTE_ERROR: &str =
    "Enter an absolute folder path, for example /Users/me/Footage.";
pub const ALLOWED_ROOT_DUPLICATE_ERROR: &str = "That folder is already allowed.";

/// Available Workflows cards (`McpPanel.tsx`; untranslated on the web).
pub const MCP_WORKFLOWS: [(&str, &str); 4] = [
    (
        "Video Editor",
        "Tracks, clips, effects, transitions, audio and subtitles",
    ),
    (
        "Motion Creator",
        "Layers, animation, shaders, masks, effects and render queue",
    ),
    (
        "Creation & 3D",
        "Scenes, products, materials, cameras, rigging and previews",
    ),
    (
        "Project Operations",
        "Inspect, import, save, undo, export and diagnostics",
    ),
];

/// Whether `path` is an absolute folder path by the web editor's rule
/// (`ABSOLUTE_PATH = /^(\/|[A-Za-z]:[\\/]|\\\\)/`): a leading `/`, a
/// Windows drive (`C:\` or `C:/`) or a UNC `\\` prefix.
pub fn is_absolute_folder_path(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with("\\\\") {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
}

/// Validate one "Add folder" draft against the current allowed roots
/// (`AllowedRootsEditor.add`): a blank draft is ignored (`Ok(None)`), a
/// non-absolute path and a duplicate are errors, anything else is the
/// trimmed path to append (`Ok(Some(path))`). A duplicate check follows
/// the web's exact `roots.includes(value)` (after trimming the draft).
pub fn validate_new_allowed_root(
    roots: &[String],
    draft: &str,
) -> Result<Option<String>, &'static str> {
    let value = draft.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if !is_absolute_folder_path(value) {
        return Err(ALLOWED_ROOT_ABSOLUTE_ERROR);
    }
    if roots.iter().any(|root| root.as_str() == value) {
        return Err(ALLOWED_ROOT_DUPLICATE_ERROR);
    }
    Ok(Some(value.to_string()))
}

/// Remaining roots after removing every entry equal to `root`
/// (`roots.filter((r) => r !== root)`), preserving order.
pub fn remove_allowed_root(roots: &[String], root: &str) -> Vec<String> {
    roots
        .iter()
        .filter(|candidate| candidate.as_str() != root)
        .cloned()
        .collect()
}

/// Token row text (`tokenDisplay`): the real token only while revealed,
/// 32 bullets while hidden, an em dash when there is no token.
pub fn token_display(status: Option<&McpSheetStatus>, reveal: bool) -> String {
    match status
        .and_then(|status| status.token.as_deref())
        .filter(|token| !token.is_empty())
    {
        Some(token) if reveal => token.to_string(),
        Some(_) => "\u{2022}".repeat(TOKEN_HIDDEN_MASK_LEN),
        None => NO_VALUE.to_string(),
    }
}

/// Tools row text: the live registry size while running ("{n}
/// available"), "Checking catalog…" while running without a count yet,
/// and an em dash when the server is not running / status is unknown.
pub fn tools_summary(status: Option<&McpSheetStatus>) -> String {
    match status {
        Some(status) if status.running => match status.tool_count {
            Some(count) => format!("{count} available"),
            None => "Checking catalog\u{2026}".to_string(),
        },
        _ => NO_VALUE.to_string(),
    }
}

/// Status row text (`status?.running ? t("Running") : t("Stopped")`).
pub fn server_state_label(running: bool) -> &'static str {
    if running {
        "Running"
    } else {
        "Stopped"
    }
}

/// MCP panel UI state (ephemeral; nothing persisted here).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct McpPanelState {
    /// Whether the bearer token row reveals the real token.
    pub reveal_token: bool,
    /// "Folder path to allow" draft input.
    pub root_draft: String,
    /// Localized validation error under the allowed-folders editor.
    pub root_error: Option<String>,
    /// Connection-method tabs / copy flash for the embedded
    /// `ConnectSnippets` block.
    pub snippets: AgentSheetState,
}

/// Outcome of one rendered MCP panel frame; the app performs the side
/// effects (rotate the live token, start the background test, save the
/// new roots or auto-allow value).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpPanelOutcome {
    /// Noun of the value copied this frame ("URL", "Token" or the
    /// snippet label), for the status line.
    pub copied: Option<String>,
    /// "Rotate token" pressed.
    pub rotate_requested: bool,
    /// "Test connection" pressed (ignored while a test is running).
    pub test_requested: bool,
    /// New allowed-roots list to install when the user added, removed
    /// or cleared a folder.
    pub roots_changed: Option<Vec<String>>,
    /// "Try again" pressed in the embedded snippets' missing-shim state.
    pub retry_requested: bool,
}

/// Live inputs for one MCP panel frame (bundled to keep the render
/// signature compact).
pub struct McpPanelView<'a> {
    /// Live server status (`None` before the server state exists).
    pub status: Option<&'a McpSheetStatus>,
    /// Current `Settings::mcp_allowed_roots`.
    pub roots: &'a [String],
    /// A background test connection is in flight.
    pub testing: bool,
    /// Result of the last finished test (`Ok(tool_count)` or the
    /// failure message).
    pub test_result: Option<&'a Result<usize, String>>,
}

fn labeled_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.weak(label);
        ui.label(value);
    });
}

/// Render the MCP Server panel (`McpPanel.tsx`) inside `ui`.
pub fn render_mcp_panel(
    ui: &mut egui::Ui,
    state: &mut McpPanelState,
    view: &McpPanelView<'_>,
    auto_allow: &mut bool,
    now_secs: f64,
    i18n: &crate::i18n::I18n,
) -> McpPanelOutcome {
    let mut outcome = McpPanelOutcome::default();
    let status = view.status;
    let running = status.is_some_and(|status| status.running);
    let url = status
        .and_then(|status| status.url.as_deref())
        .filter(|url| !url.is_empty());
    let token = status
        .and_then(|status| status.token.as_deref())
        .filter(|token| !token.is_empty());

    egui::ScrollArea::vertical()
        .max_height(560.0)
        .show(ui, |ui| {
            ui.strong(i18n.t("MCP Server", &[]));
            ui.label(i18n.t(
                "A local Model Context Protocol server lets AI clients drive this editor through the same tools as the built-in chat. It listens on loopback only and requires the bearer token below.",
                &[],
            ));
            ui.add_space(4.0);

            // Status rows.
            labeled_row(ui, &i18n.t("Status", &[]), server_state_label(running));

            if let Some(error) = status
                .and_then(|status| status.start_error.as_deref())
                .filter(|error| !error.is_empty())
            {
                ui.label(format!(
                    "{} {error}. {}",
                    i18n.t("The server could not start:", &[]),
                    i18n.t(
                        "Quit and reopen OpenReel, or set OPENREEL_MCP_PORT to a free port.",
                        &[],
                    ),
                ));
            }

            let (_, client_text) = crate::agent_connect::connection_label(
                status.and_then(|status| status.clients.as_ref()),
            );
            labeled_row(ui, &i18n.t("Client", &[]), &client_text);
            labeled_row(ui, &i18n.t("Tools", &[]), &tools_summary(status));

            // URL row + copy (label "URL" is untranslated on the web too).
            ui.horizontal_wrapped(|ui| {
                ui.weak("URL");
                ui.monospace(url.unwrap_or(NO_VALUE));
                let copy_url_label = i18n.t("Copy URL", &[]);
                let clicked = ui
                    .add_enabled(url.is_some(), egui::Button::new(copy_url_label))
                    .clicked();
                if let Some(url) = url.filter(|_| clicked) {
                    ui.ctx().copy_text(url.to_string());
                    outcome.copied = Some("URL".to_string());
                }
            });

            // Token row: masked display, reveal toggle, copy, rotate.
            ui.horizontal_wrapped(|ui| {
                ui.weak(i18n.t("Token", &[]));
                ui.monospace(token_display(status, state.reveal_token));
                let reveal_label = if state.reveal_token {
                    i18n.t("Hide token", &[])
                } else {
                    i18n.t("Show token", &[])
                };
                if ui.button(reveal_label).clicked() {
                    state.reveal_token = !state.reveal_token;
                }
                let copy_token_label = i18n.t("Copy token", &[]);
                let clicked = ui
                    .add_enabled(token.is_some(), egui::Button::new(copy_token_label))
                    .clicked();
                if let Some(token) = token.filter(|_| clicked) {
                    ui.ctx().copy_text(token.to_string());
                    outcome.copied = Some("Token".to_string());
                }
                if ui.button(i18n.t("Rotate token", &[])).clicked() {
                    outcome.rotate_requested = true;
                }
            });

            // Test connection: disabled while a test is in flight.
            ui.horizontal_wrapped(|ui| {
                let test_label = if view.testing {
                    i18n.t("Testing...", &[])
                } else {
                    i18n.t("Test connection", &[])
                };
                if ui
                    .add_enabled(!view.testing, egui::Button::new(test_label))
                    .clicked()
                {
                    outcome.test_requested = true;
                }
                match (view.testing, view.test_result) {
                    (false, Some(Ok(count))) => {
                        let count_text = count.to_string();
                        let summary = i18n.t(
                            "Server responded with {value} tools.",
                            &[("value", count_text.as_str())],
                        );
                        ui.label(format!("{} {summary}", i18n.t("Connection OK", &[])));
                    }
                    (false, Some(Err(message))) => {
                        ui.label(format!(
                            "{}: {message}",
                            i18n.t("Connection failed", &[])
                        ));
                    }
                    _ => {}
                }
            });

            ui.separator();

            // Available Workflows catalog.
            ui.strong(i18n.t("Available Workflows", &[]));
            ui.label(i18n.t(
                "The live catalog includes focused tools for each desktop workspace.",
                &[],
            ));
            for (label, description) in MCP_WORKFLOWS {
                ui.group(|ui| {
                    ui.strong(label);
                    ui.label(description);
                });
            }

            ui.separator();

            // Client Setup: the shared ConnectSnippets block.
            ui.strong(i18n.t("Client Setup", &[]));
            ui.label(i18n.t(
                "Pick your client. The shim connects to the running app automatically and survives token rotation and app restarts. OpenReel does not need to be open in front.",
                &[],
            ));
            let snippets_outcome =
                render_connect_snippets(ui, &mut state.snippets, status, now_secs, i18n);
            if let Some(tab) = snippets_outcome.copied {
                outcome.copied = Some(snippet_for(status, tab).label.to_string());
            }
            if snippets_outcome.retry_requested {
                outcome.retry_requested = true;
            }

            ui.separator();

            // Allowed folders editor over Settings::mcp_allowed_roots.
            ui.strong(i18n.t("Allowed folders", &[]));
            ui.label(i18n.t(
                "Agents can only read media from and write exports to these folders (and the open project's folder). Anything else is refused with OUTSIDE_ALLOWED_ROOTS.",
                &[],
            ));
            if view.roots.is_empty() {
                ui.weak("No folders allowed yet. Add a folder so agents can read media and write exports.");
            }
            let mut removed_root: Option<String> = None;
            for root in view.roots {
                ui.horizontal_wrapped(|ui| {
                    ui.monospace(root);
                    let remove_label = i18n.t("Remove", &[]);
                    let remove_hover = i18n.t("Remove {root}", &[("root", root.as_str())]);
                    if ui
                        .small_button(remove_label)
                        .on_hover_text(remove_hover)
                        .clicked()
                    {
                        removed_root = Some(root.clone());
                    }
                });
            }
            if let Some(root) = removed_root {
                outcome.roots_changed = Some(remove_allowed_root(view.roots, &root));
            }
            let add_clicked = ui
                .horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut state.root_draft)
                            .hint_text(i18n.t("/Users/me/Footage", &[]))
                            .desired_width(260.0),
                    );
                    let add_clicked = ui.button(i18n.t("Add folder", &[])).clicked();
                    let reset_clicked = if view.roots.is_empty() {
                        false
                    } else {
                        ui.button(i18n.t("Reset to defaults", &[])).clicked()
                    };
                    (add_clicked, reset_clicked)
                })
                .inner;
            if add_clicked.0 {
                match validate_new_allowed_root(view.roots, &state.root_draft) {
                    Ok(Some(value)) => {
                        let mut next = view.roots.to_vec();
                        next.push(value);
                        outcome.roots_changed = Some(next);
                        state.root_draft.clear();
                        state.root_error = None;
                    }
                    Ok(None) => {}
                    Err(key) => state.root_error = Some(i18n.t(key, &[])),
                }
            }
            if add_clicked.1 {
                outcome.roots_changed = Some(Vec::new());
                state.root_error = None;
            }
            if let Some(error) = state.root_error.as_deref() {
                ui.label(error);
            }

            ui.separator();

            // Trusted Local: the auto-allow switch.
            ui.strong(i18n.t("Trusted Local", &[]));
            ui.checkbox(
                auto_allow,
                i18n.t("Allow agents to delete and export without asking", &[]),
            );
            ui.label(i18n.t(
                "When off, destructive or expensive tool calls over MCP are refused with a confirmation-required notice. Turn on only if you trust every connected local client.",
                &[],
            ));
        });

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(running: bool, tool_count: Option<usize>, token: Option<&str>) -> McpSheetStatus {
        McpSheetStatus {
            running,
            tool_count,
            shim_path: None,
            url: running.then(|| "http://127.0.0.1:4400/mcp".to_string()),
            token: token.map(str::to_string),
            start_error: None,
            clients: None,
        }
    }

    fn run_panel_frame(
        ctx: &egui::Context,
        state: &mut McpPanelState,
        view: &McpPanelView<'_>,
        auto_allow: &mut bool,
        now_secs: f64,
        i18n: &crate::i18n::I18n,
    ) -> McpPanelOutcome {
        let mut outcome = McpPanelOutcome::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                outcome = render_mcp_panel(ui, state, view, auto_allow, now_secs, i18n);
            });
        });
        outcome
    }

    #[test]
    fn absolute_folder_paths_follow_the_web_rule() {
        assert!(is_absolute_folder_path("/Users/me/Footage"));
        assert!(is_absolute_folder_path("/"));
        assert!(is_absolute_folder_path("C:\\Footage"));
        assert!(is_absolute_folder_path("d:/clips"));
        assert!(is_absolute_folder_path("\\\\server\\share"));
        assert!(!is_absolute_folder_path(""));
        assert!(!is_absolute_folder_path("footage"));
        assert!(!is_absolute_folder_path("~/_clips"));
        assert!(!is_absolute_folder_path("C:"));
        assert!(!is_absolute_folder_path("C:foo"));
        assert!(!is_absolute_folder_path("1:/x"));
        assert!(!is_absolute_folder_path("./relative"));
    }

    #[test]
    fn validate_new_allowed_root_ignores_blank_rejects_bad_and_dedups() {
        let roots = vec!["/a".to_string()];
        assert_eq!(validate_new_allowed_root(&roots, ""), Ok(None));
        assert_eq!(validate_new_allowed_root(&roots, "   "), Ok(None));
        assert_eq!(
            validate_new_allowed_root(&roots, "footage"),
            Err(ALLOWED_ROOT_ABSOLUTE_ERROR)
        );
        assert_eq!(
            validate_new_allowed_root(&roots, " /a "),
            Err(ALLOWED_ROOT_DUPLICATE_ERROR)
        );
        assert_eq!(
            validate_new_allowed_root(&roots, "  /b/clips  "),
            Ok(Some("/b/clips".to_string()))
        );
        assert_eq!(
            validate_new_allowed_root(&roots, "C:\\Media"),
            Ok(Some("C:\\Media".to_string()))
        );
    }

    #[test]
    fn remove_allowed_root_filters_and_preserves_order() {
        let roots = vec![
            "/a".to_string(),
            "/b".to_string(),
            "/c".to_string(),
            "/b".to_string(),
        ];
        assert_eq!(
            remove_allowed_root(&roots, "/b"),
            vec!["/a".to_string(), "/c".to_string()]
        );
        assert_eq!(remove_allowed_root(&roots, "/missing"), roots);
        assert_eq!(remove_allowed_root(&roots, "/a").len(), 3);
    }

    #[test]
    fn token_display_masks_until_revealed_and_dashes_when_absent() {
        let stopped = status(false, None, None);
        assert_eq!(token_display(Some(&stopped), false), NO_VALUE);
        assert_eq!(token_display(Some(&stopped), true), NO_VALUE);
        assert_eq!(token_display(None, false), NO_VALUE);
        let live = status(true, Some(2), Some("tok-abc"));
        assert_eq!(
            token_display(Some(&live), false),
            "\u{2022}".repeat(TOKEN_HIDDEN_MASK_LEN)
        );
        assert_eq!(token_display(Some(&live), true), "tok-abc");
        let empty = status(true, Some(2), Some(""));
        assert_eq!(token_display(Some(&empty), true), NO_VALUE);
        // The hidden row never contains the token itself.
        assert!(!token_display(Some(&live), false).contains("tok-abc"));
    }

    #[test]
    fn tools_summary_and_state_labels_follow_the_server_state() {
        assert_eq!(tools_summary(None), NO_VALUE);
        assert_eq!(tools_summary(Some(&status(false, None, None))), NO_VALUE);
        assert_eq!(tools_summary(Some(&status(false, Some(5), None))), NO_VALUE);
        assert_eq!(
            tools_summary(Some(&status(true, None, None))),
            "Checking catalog\u{2026}"
        );
        assert_eq!(
            tools_summary(Some(&status(true, Some(412), None))),
            "412 available"
        );
        assert_eq!(server_state_label(true), "Running");
        assert_eq!(server_state_label(false), "Stopped");
        assert_eq!(MCP_WORKFLOWS.len(), 4);
        assert_eq!(MCP_WORKFLOWS[0].0, "Video Editor");
        assert_eq!(MCP_WORKFLOWS[3].0, "Project Operations");
    }

    #[test]
    fn render_mcp_panel_smoke_covers_stopped_live_and_test_result_states() {
        let ctx = egui::Context::default();
        let i18n = crate::i18n::I18n::default();
        let mut state = McpPanelState::default();
        let mut auto_allow = true;

        // No status, no roots, no test result.
        let stopped_view = McpPanelView {
            status: None,
            roots: &[],
            testing: false,
            test_result: None,
        };
        let stopped =
            run_panel_frame(&ctx, &mut state, &stopped_view, &mut auto_allow, 1.0, &i18n);
        assert_eq!(stopped, McpPanelOutcome::default());
        assert!(auto_allow);

        // Live server with roots, a finished ok test and the HTTP tab.
        let live = status(true, Some(12), Some("tok-abc"));
        state
            .snippets
            .select(crate::agent_sheet::AgentTab::Http);
        state.reveal_token = true;
        state.root_draft = "C:\\Media".to_string();
        let roots = vec!["/Users/me/Footage".to_string()];
        let ok: Result<usize, String> = Ok(12);
        let live_view = McpPanelView {
            status: Some(&live),
            roots: &roots,
            testing: false,
            test_result: Some(&ok),
        };
        let live_outcome =
            run_panel_frame(&ctx, &mut state, &live_view, &mut auto_allow, 2.0, &i18n);
        assert_eq!(live_outcome, McpPanelOutcome::default());
        assert!(auto_allow);
        assert_eq!(state.root_draft, "C:\\Media");

        // Testing in flight + failed previous result (hidden while testing).
        let failed: Result<usize, String> =
            Err("HTTP 401: {\"error\":\"Unauthorized\"}".to_string());
        let testing_view = McpPanelView {
            status: Some(&live),
            roots: &roots,
            testing: true,
            test_result: Some(&failed),
        };
        let testing_outcome =
            run_panel_frame(&ctx, &mut state, &testing_view, &mut auto_allow, 3.0, &i18n);
        assert_eq!(testing_outcome, McpPanelOutcome::default());

        // Finished failure result renders too.
        let failed_view = McpPanelView {
            status: Some(&live),
            roots: &roots,
            testing: false,
            test_result: Some(&failed),
        };
        let failed_outcome =
            run_panel_frame(&ctx, &mut state, &failed_view, &mut auto_allow, 4.0, &i18n);
        assert_eq!(failed_outcome, McpPanelOutcome::default());
    }
}
