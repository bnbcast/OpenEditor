//! Share panel (T564): generate a share link for the current project
//! and copy it to the clipboard.
//!
//! [`build_share_link`] is a pure function joining a base URL and a
//! project id into `{base}/p/{id}`, percent-encoding the id as a single
//! URL path segment (see [`sanitize_project_id`]). The panel's Generate
//! button calls an *injected* link-builder closure; the default,
//! [`default_share_link`], only builds the local placeholder
//! `https://app.openreel.video/p/{id}`.
//!
//! TODO(cloud sharing): the placeholder link points nowhere -- no
//! project is uploaded and nothing is registered server-side. When
//! cloud sharing lands, inject a closure that uploads/registers the
//! project (with whatever base URL and credentials it needs) and
//! returns the server-issued URL; the panel and [`ShareState`] stay
//! unchanged. Until then, treat the generated link as a UI placeholder.
//!
//! Wire-up: hold a [`ShareState`] in app state and render the panel
//! each frame, either inline with [`show_share_panel`] /
//! [`ShareState::show_panel`] or as a window with
//! [`show_share_window`]:
//!
//! ```ignore
//! // with the default placeholder link builder:
//! share::show_share_panel(ui, &mut self.share, &self.project_id);
//! // with a custom (e.g. future cloud) builder:
//! share::show_share_panel_with(ui, &mut self.share, &self.project_id,
//!                              &|id| build_share_link("https://example.test", id));
//! ```

use egui::{Button, Context, TextEdit, Ui, Window};

/// Base URL used by [`default_share_link`] / the panel's default
/// Generate behaviour. [`build_share_link`] appends `/p/{id}` to it.
pub const DEFAULT_BASE_URL: &str = "https://app.openreel.video";

// ---------------------------------------------------------------------------
// Pure link building
// ---------------------------------------------------------------------------

/// Percent-encode `input` as one URL path segment (RFC 3986): unreserved
/// bytes (`A-Z a-z 0-9 - _ . ~`) pass through, every other UTF-8 byte
/// becomes `%XX` with uppercase hex.
fn percent_encode_path_segment(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0F) as usize] as char);
            }
        }
    }
    out
}

/// Sanitize a project id for use as a single URL path segment.
///
/// Surrounding whitespace and `/` characters are stripped, then the id
/// is percent-encoded, so spaces,
/// `/`, `\`, `?`, `#`, `%`, `+`, `&`, `=` and non-ASCII text can never
/// split the segment, start a query/fragment, or be re-interpreted as
/// already-encoded escapes. An id that is exactly `.` or `..` has its
/// dots encoded (`%2E`, `%2E%2E`) so it cannot act as the current/parent
/// directory segment during URL normalization; longer dot runs such as
/// `...` are ordinary segments and pass through. An empty or
/// whitespace/slashes-only id sanitizes to `""`.
pub fn sanitize_project_id(project_id: &str) -> String {
    let trimmed = project_id.trim().trim_matches('/').trim();
    if trimmed == "." || trimmed == ".." {
        return trimmed.bytes().map(|_| "%2E").collect();
    }
    percent_encode_path_segment(trimmed)
}

/// Join `base_url` and `project_id` into a share link: `{base}/p/{id}`.
///
/// Pure: no I/O, no globals. The base is trimmed of surrounding
/// whitespace and trailing `/`s; if it already ends in a `/p` segment
/// that segment is reused instead of doubled. The id is sanitized with
/// [`sanitize_project_id`]. An empty (after sanitizing) id yields the
/// trimmed base alone -- there is no project to point at -- and an
/// empty base yields the relative `/p/{id}`.
pub fn build_share_link(base_url: &str, project_id: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let id = sanitize_project_id(project_id);
    if id.is_empty() {
        return base.to_string();
    }
    if base.is_empty() {
        return format!("/p/{id}");
    }
    if base == "p" || base.ends_with("/p") {
        format!("{base}/{id}")
    } else {
        format!("{base}/p/{id}")
    }
}

/// The panel's default link builder: the local placeholder
/// `https://app.openreel.video/p/{id}` (see the module-level cloud TODO).
pub fn default_share_link(project_id: &str) -> String {
    build_share_link(DEFAULT_BASE_URL, project_id)
}

// ---------------------------------------------------------------------------
// Panel state + UI
// ---------------------------------------------------------------------------

/// State for the share panel: the last generated link, if any, and
/// whether it has been copied to the clipboard since.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShareState {
    /// The generated share link (`None` until Generate is clicked).
    pub link: Option<String>,
    /// `true` after the Copy button copied [`Self::link`] to the
    /// clipboard; reset to `false` whenever a new link is generated.
    pub copied: bool,
}

impl ShareState {
    /// A fresh state: no link generated, nothing copied.
    pub fn new() -> Self {
        Self::default()
    }

    /// Store `link` as the current share link and clear [`Self::copied`]
    /// (a previously copied link is no longer the current one).
    fn set_link(&mut self, link: String) -> &str {
        self.link = Some(link);
        self.copied = false;
        self.link.as_deref().unwrap_or_default()
    }

    /// Generate a link with the default local placeholder builder
    /// ([`default_share_link`]). Returns the stored link.
    pub fn generate(&mut self, project_id: &str) -> &str {
        self.set_link(default_share_link(project_id))
    }

    /// Generate a link via the injected `generate` closure, which maps
    /// the project id to a share URL (e.g. a future cloud upload). The
    /// returned string is stored verbatim. Returns the stored link.
    pub fn generate_with(&mut self, project_id: &str, generate: &dyn Fn(&str) -> String) -> &str {
        self.set_link(generate(project_id))
    }

    /// Whether a non-empty link is currently available to show/copy.
    pub fn has_link(&self) -> bool {
        self.link
            .as_deref()
            .is_some_and(|link| !link.trim().is_empty())
    }

    /// Copy the current link to the system clipboard via egui
    /// (`ctx.copy_text`), setting [`Self::copied`]. Returns `false`
    /// (and clears `copied`) when there is no non-empty link to copy.
    pub fn copy_to_clipboard(&mut self, ctx: &Context) -> bool {
        if self.has_link() {
            // has_link() guarantees Some(non-empty).
            let link = self.link.clone().unwrap_or_default();
            ctx.copy_text(link);
            self.copied = true;
            true
        } else {
            self.copied = false;
            false
        }
    }

    /// Forget the generated link and the copied flag (e.g. when the
    /// current project changes).
    pub fn reset(&mut self) {
        self.link = None;
        self.copied = false;
    }

    /// Draw the share panel with the default placeholder link builder.
    /// See [`Self::show_panel_with`].
    pub fn show_panel(&mut self, ui: &mut Ui, project_id: &str) {
        self.show_panel_with(ui, project_id, &|id: &str| default_share_link(id));
    }

    /// Draw the share panel into `ui`: a Generate button that sets
    /// [`Self::link`] via the injected `generate` closure, the link in
    /// a read-only text field (selectable for manual copying), and a
    /// Copy button that copies it via the egui context and sets
    /// [`Self::copied`]. Generating a fresh link clears `copied`.
    pub fn show_panel_with(
        &mut self,
        ui: &mut Ui,
        project_id: &str,
        generate: &dyn Fn(&str) -> String,
    ) {
        ui.label("Share this project");

        if ui.button("Generate link").clicked() {
            self.generate_with(project_id, generate);
        }

        match self.link.clone() {
            Some(link) if !link.trim().is_empty() => {
                // Read-only field: the text stays selectable so the
                // user can copy it manually if the clipboard write
                // is unavailable. `interactive(false)` discards edits.
                let mut shown = link;
                ui.add(
                    TextEdit::singleline(&mut shown)
                        .desired_width(320.0)
                        .interactive(false),
                );
                ui.horizontal(|ui| {
                    if ui.add(Button::new("Copy link")).clicked() {
                        self.copy_to_clipboard(ui.ctx());
                    }
                    if self.copied {
                        ui.label("Copied to clipboard");
                    }
                });
            }
            _ => {
                ui.label("No link generated yet.");
            }
        }
    }
}

/// Draw the share panel into `ui` with the default placeholder link
/// builder ([`default_share_link`]). See [`show_share_panel_with`].
pub fn show_share_panel(ui: &mut Ui, state: &mut ShareState, project_id: &str) {
    state.show_panel(ui, project_id);
}

/// Draw the share panel into `ui`, generating links via the injected
/// `generate` closure. See [`ShareState::show_panel_with`].
pub fn show_share_panel_with(
    ui: &mut Ui,
    state: &mut ShareState,
    project_id: &str,
    generate: &dyn Fn(&str) -> String,
) {
    state.show_panel_with(ui, project_id, generate);
}

/// Show the share panel as a closable window, using the default
/// placeholder link builder. While `open` is `false` this is a no-op;
/// closing the window (close box) sets it to `false`.
pub fn show_share_window(ctx: &Context, open: &mut bool, state: &mut ShareState, project_id: &str) {
    show_share_window_with(ctx, open, state, project_id, &|id: &str| {
        default_share_link(id)
    });
}

/// [`show_share_window`] with an injected link-builder closure.
pub fn show_share_window_with(
    ctx: &Context,
    open: &mut bool,
    state: &mut ShareState,
    project_id: &str,
    generate: &dyn Fn(&str) -> String,
) {
    if !*open {
        return;
    }
    Window::new("Share")
        .open(open)
        .default_width(360.0)
        .show(ctx, |ui| {
            state.show_panel_with(ui, project_id, generate);
        });
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    // -- link building ---------------------------------------------------

    #[test]
    fn build_share_link_joins_base_and_id() {
        assert_eq!(
            build_share_link("https://app.openreel.video", "abc123"),
            "https://app.openreel.video/p/abc123"
        );
        assert_eq!(
            build_share_link("https://example.test", "proj-1"),
            "https://example.test/p/proj-1"
        );
    }

    #[test]
    fn build_share_link_tolerates_trailing_slashes_and_whitespace() {
        let expected = "https://app.openreel.video/p/abc123";
        assert_eq!(build_share_link("https://app.openreel.video/", "abc123"), expected);
        assert_eq!(build_share_link("https://app.openreel.video///", "abc123"), expected);
        assert_eq!(
            build_share_link("  https://app.openreel.video/  ", "  abc123  "),
            expected
        );
    }

    #[test]
    fn build_share_link_reuses_existing_p_segment() {
        let expected = "https://example.test/p/abc";
        assert_eq!(build_share_link("https://example.test/p", "abc"), expected);
        assert_eq!(build_share_link("https://example.test/p/", "abc"), expected);
        // A base merely ending in the letter "p" is not the /p segment.
        assert_eq!(
            build_share_link("https://example.test/help", "abc"),
            "https://example.test/help/p/abc"
        );
    }

    #[test]
    fn build_share_link_encodes_the_id() {
        assert_eq!(
            build_share_link("https://example.test", "a b/c"),
            "https://example.test/p/a%20b%2Fc"
        );
        assert_eq!(
            build_share_link("https://example.test", "../secret"),
            "https://example.test/p/..%2Fsecret"
        );
    }

    #[test]
    fn build_share_link_handles_empty_inputs() {
        // No (sanitized) id: the trimmed base alone.
        assert_eq!(build_share_link("https://example.test/", ""), "https://example.test");
        assert_eq!(build_share_link("https://example.test", "  / "), "https://example.test");
        // No base: a root-relative link.
        assert_eq!(build_share_link("", "abc"), "/p/abc");
        assert_eq!(build_share_link("", ""), "");
    }

    #[test]
    fn default_share_link_is_the_documented_placeholder() {
        assert_eq!(DEFAULT_BASE_URL, "https://app.openreel.video");
        assert_eq!(
            default_share_link("proj1"),
            "https://app.openreel.video/p/proj1"
        );
        assert_eq!(
            default_share_link("my project"),
            "https://app.openreel.video/p/my%20project"
        );
    }

    // -- id sanitizing -----------------------------------------------------

    #[test]
    fn sanitize_keeps_unreserved_characters() {
        assert_eq!(sanitize_project_id("AbC-123_x.y~z"), "AbC-123_x.y~z");
        assert_eq!(sanitize_project_id("abc123"), "abc123");
    }

    #[test]
    fn sanitize_percent_encodes_special_and_non_ascii() {
        assert_eq!(sanitize_project_id("my project"), "my%20project");
        assert_eq!(sanitize_project_id("a/b?c=d&e#f"), "a%2Fb%3Fc%3Dd%26e%23f");
        assert_eq!(sanitize_project_id("100%+sure"), "100%25%2Bsure");
        assert_eq!(sanitize_project_id("a\\b"), "a%5Cb");
        // Non-ASCII is encoded per UTF-8 byte: é == 0xC3 0xA9.
        assert_eq!(sanitize_project_id("café"), "caf%C3%A9");
    }

    #[test]
    fn sanitize_strips_surrounding_whitespace_and_slashes() {
        assert_eq!(sanitize_project_id("/abc/"), "abc");
        assert_eq!(sanitize_project_id("  /abc/  "), "abc");
        // Interior slashes are encoded, not stripped.
        assert_eq!(sanitize_project_id("/a/b/"), "a%2Fb");
    }

    #[test]
    fn sanitize_neutralizes_dot_segments_and_empty_ids() {
        assert_eq!(sanitize_project_id("."), "%2E");
        assert_eq!(sanitize_project_id(".."), "%2E%2E");
        assert_eq!(sanitize_project_id("../secret"), "..%2Fsecret");
        // Longer dot runs are ordinary segments, not traversal.
        assert_eq!(sanitize_project_id("..."), "...");

        assert_eq!(sanitize_project_id(""), "");
        assert_eq!(sanitize_project_id("   "), "");
        assert_eq!(sanitize_project_id("///"), "");
    }

    // -- state transitions -------------------------------------------------

    #[test]
    fn state_defaults_to_no_link_and_not_copied() {
        let state = ShareState::default();
        assert_eq!(state.link, None);
        assert!(!state.copied);
        assert!(!state.has_link());
        assert_eq!(ShareState::new(), state);
    }

    #[test]
    fn generate_with_injected_fn_receives_project_id_and_clears_copied() {
        let seen = RefCell::new(Vec::new());
        let mut state = ShareState {
            link: Some("https://old.test/p/x".to_string()),
            copied: true,
        };

        let stored = state.generate_with("proj-1", &|id: &str| {
            seen.borrow_mut().push(id.to_owned());
            format!("https://example.test/s/{id}")
        });

        assert_eq!(seen.borrow()[0], "proj-1");
        assert_eq!(stored, "https://example.test/s/proj-1");
        assert_eq!(state.link.as_deref(), Some("https://example.test/s/proj-1"));
        assert!(!state.copied, "regenerating must clear the copied flag");
        assert!(state.has_link());
    }

    #[test]
    fn generate_default_uses_placeholder_link() {
        let mut state = ShareState::default();
        assert_eq!(state.generate("proj1"), "https://app.openreel.video/p/proj1");
        assert_eq!(
            state.link.as_deref(),
            Some("https://app.openreel.video/p/proj1")
        );
        assert!(!state.copied);
    }

    #[test]
    fn copy_to_clipboard_sets_copied_only_with_a_link() {
        let ctx = Context::default();
        let mut state = ShareState::default();

        assert!(!state.copy_to_clipboard(&ctx), "nothing to copy yet");
        assert!(!state.copied);

        state.generate("proj1");
        assert!(state.copy_to_clipboard(&ctx));
        assert!(state.copied);

        // An emptied-out link cannot be copied and clears the flag.
        state.link = Some(String::new());
        assert!(!state.copy_to_clipboard(&ctx));
        assert!(!state.copied);
        assert!(!state.has_link());
    }

    #[test]
    fn reset_clears_link_and_copied() {
        let mut state = ShareState {
            link: Some("https://example.test/p/abc".to_string()),
            copied: true,
        };
        state.reset();
        assert_eq!(state, ShareState::default());
    }

    // -- panel rendering (headless smoke) ----------------------------------

    #[test]
    fn panel_renders_without_click_and_leaves_state_unchanged() {
        let ctx = Context::default();
        let mut state = ShareState::default();

        ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_share_panel(ui, &mut state, "proj1");
                show_share_panel_with(ui, &mut state, "proj1", &|id: &str| {
                    format!("https://example.test/{id}")
                });
                state.show_panel(ui, "proj1");
            });
        });
        assert_eq!(state, ShareState::default(), "no click, no generation");

        // With an existing link the panel renders the field + Copy
        // button without mutating state.
        state.link = Some("https://example.test/p/proj1".to_string());
        ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_share_panel(ui, &mut state, "proj1");
            });
        });
        assert_eq!(state.link.as_deref(), Some("https://example.test/p/proj1"));
        assert!(!state.copied);
    }

    #[test]
    fn share_window_respects_open_flag() {
        let ctx = Context::default();
        let mut state = ShareState::default();

        let mut open = false;
        ctx.run(egui::RawInput::default(), |ctx| {
            show_share_window(ctx, &mut open, &mut state, "proj1");
        });
        assert!(!open, "closed window must stay closed");

        let mut open = true;
        ctx.run(egui::RawInput::default(), |ctx| {
            show_share_window_with(ctx, &mut open, &mut state, "proj1", &|id: &str| {
                format!("https://example.test/{id}")
            });
        });
        assert!(open, "rendering without a close click keeps the window open");
        assert_eq!(state, ShareState::default());
    }
}
