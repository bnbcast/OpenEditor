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
//! [`show_share_window`]. A link generated for one project is cleared
//! automatically when the rendered `project_id` changes (and Generate
//! is disabled when the id sanitizes to empty); only a link assigned
//! to [`ShareState::link`] by hand needs a manual [`ShareState::reset`]
//! on a project change:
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
    // One `trim_matches` pass over both character classes strips any
    // alternating run (e.g. `" / /abc/ / "` -> `"abc"`); a single-pass
    // `trim().trim_matches('/').trim()` sequence would leave `"/abc/"`.
    let trimmed = project_id.trim_matches(|c: char| c == '/' || c.is_whitespace());
    if trimmed == "." || trimmed == ".." {
        return trimmed.bytes().map(|_| "%2E").collect();
    }
    percent_encode_path_segment(trimmed)
}

/// Whether a link may be generated for `project_id`: only when the id
/// sanitizes to something non-empty. This guards the panel/state layer
/// against storing the bare base URL ([`build_share_link`]'s documented
/// empty-id result) as if it were a share link.
fn can_generate_link(project_id: &str) -> bool {
    !sanitize_project_id(project_id).is_empty()
}

/// Whether `base` (already trimmed of trailing `/`/whitespace) already
/// ends in a `/p` *path* segment, so the segment can be reused instead
/// of doubled.
///
/// Only the path counts: for `scheme://authority/...` and
/// `//authority/...` bases the authority is skipped, so
/// `https://p` (host `p`, no path) and `//p` are not mistaken for a
/// `/p` segment, while `https://example.test/p` is. A `?`/`#` before
/// any `/` means there is no path, and anything from the first `?`/`#`
/// in the path onwards (query/fragment) is ignored. Scheme-less bases
/// are treated as paths, so bare `p` and `example.test/p` count.
fn base_has_p_path_segment(base: &str) -> bool {
    if base == "p" {
        return true;
    }
    let authority_start = if let Some(scheme_end) = base.find("://") {
        Some(scheme_end + "://".len())
    } else if base.starts_with("//") {
        Some("//".len())
    } else {
        None
    };
    let path_start = match authority_start {
        Some(authority_start) => {
            let rest = &base[authority_start..];
            match rest.find(['/', '?', '#']) {
                Some(offset) if rest[offset..].starts_with('/') => authority_start + offset,
                _ => return false,
            }
        }
        None => 0,
    };
    let path = &base[path_start..];
    let path_end = path
        .find(['?', '#'])
        .unwrap_or(path.len());
    let path = &path[..path_end];
    path == "p" || path.ends_with("/p")
}

/// Join `base_url` and `project_id` into a share link: `{base}/p/{id}`.
///
/// Pure: no I/O, no globals. The base is trimmed of surrounding
/// whitespace and trailing `/`/whitespace runs; if its path already
/// ends in a `/p` segment (see `base_has_p_path_segment`) that segment
/// is reused instead of doubled. The id is sanitized with
/// [`sanitize_project_id`]. An empty (after sanitizing) id yields the
/// trimmed base alone -- there is no project to point at -- and an
/// empty base yields the relative `/p/{id}`. (Callers that *store* a
/// generated link should use the guarded state/panel layer, which
/// refuses empty ids instead of storing that bare base.)
pub fn build_share_link(base_url: &str, project_id: &str) -> String {
    let base = base_url
        .trim()
        .trim_end_matches(|c: char| c == '/' || c.is_whitespace());
    let id = sanitize_project_id(project_id);
    if id.is_empty() {
        return base.to_string();
    }
    if base.is_empty() {
        return format!("/p/{id}");
    }
    if base_has_p_path_segment(base) {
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

/// State for the share panel: the last generated link, if any, whether
/// it has been copied to the clipboard since, and the project id it was
/// generated for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShareState {
    /// The generated share link (`None` until Generate is clicked).
    pub link: Option<String>,
    /// `true` after the Copy button copied [`Self::link`] to the
    /// clipboard; reset to `false` whenever a new link is generated.
    pub copied: bool,
    /// The (raw) project id passed to [`Self::generate`] /
    /// [`Self::generate_with`] when [`Self::link`] was produced, or
    /// `None` when there is no generated link -- including when a
    /// caller assigns [`Self::link`] by hand. The panel uses this to
    /// auto-clear a link generated for a different project (compared
    /// after [`sanitize_project_id`]) instead of showing/copying the
    /// previous project's link; a hand-assigned link (`None` here) is
    /// left alone, so callers assigning `link` directly should call
    /// [`Self::reset`] themselves on a project change.
    pub generated_for_project_id: Option<String>,
}

impl ShareState {
    /// A fresh state: no link generated, nothing copied.
    pub fn new() -> Self {
        Self::default()
    }

    /// Store `link` as the current share link for `project_id` and
    /// clear [`Self::copied`] (a previously copied link is no longer
    /// the current one).
    fn set_link(&mut self, link: String, project_id: &str) -> &str {
        self.link = Some(link);
        self.generated_for_project_id = Some(project_id.to_owned());
        self.copied = false;
        self.link.as_deref().unwrap_or_default()
    }

    /// Generate a link with the default local placeholder builder
    /// ([`default_share_link`]). Returns the stored link.
    ///
    /// If `project_id` sanitizes to empty there is nothing to share:
    /// the builder is not called, any previous link is cleared, and
    /// `""` is returned -- the bare base URL is never stored as a link.
    pub fn generate(&mut self, project_id: &str) -> &str {
        if !can_generate_link(project_id) {
            self.reset();
            return "";
        }
        self.set_link(default_share_link(project_id), project_id)
    }

    /// Generate a link via the injected `generate` closure, which maps
    /// the project id to a share URL (e.g. a future cloud upload). The
    /// returned string is stored verbatim. Returns the stored link.
    ///
    /// If `project_id` sanitizes to empty the closure is not called,
    /// any previous link is cleared, and `""` is returned.
    pub fn generate_with(&mut self, project_id: &str, generate: &dyn Fn(&str) -> String) -> &str {
        if !can_generate_link(project_id) {
            self.reset();
            return "";
        }
        self.set_link(generate(project_id), project_id)
    }

    /// Clear the stored link if it was generated for a different
    /// project than `project_id` (compared after sanitizing, so
    /// formatting-only differences such as `" /proj1/ "` vs `"proj1"`
    /// keep the link). A hand-assigned [`Self::link`]
    /// ([`Self::generated_for_project_id`] is `None`) is left alone:
    /// its provenance is unknown. Called by the panel on every frame.
    fn clear_if_generated_for_other_project(&mut self, project_id: &str) {
        let stale = match self.generated_for_project_id.as_deref() {
            Some(generated_for) => {
                sanitize_project_id(generated_for) != sanitize_project_id(project_id)
            }
            None => false,
        };
        if stale {
            self.reset();
        }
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

    /// Forget the generated link, the copied flag, and the project id
    /// the link was generated for. (The panel calls this automatically
    /// when a generated link's project no longer matches; manual
    /// callers may call it on any project change.)
    pub fn reset(&mut self) {
        self.link = None;
        self.copied = false;
        self.generated_for_project_id = None;
    }

    /// Draw the share panel with the default placeholder link builder.
    /// See [`Self::show_panel_with`].
    pub fn show_panel(&mut self, ui: &mut Ui, project_id: &str) {
        self.show_panel_with(ui, project_id, &|id: &str| default_share_link(id));
    }

    /// Draw the share panel into `ui`: a Generate button that sets
    /// [`Self::link`] via the injected `generate` closure, the link in
    /// a text field that stays selectable for manual copying, and a
    /// Copy button that copies it via the egui context and sets
    /// [`Self::copied`]. Generating a fresh link clears `copied`.
    ///
    /// The Generate button is disabled (with a "No project selected"
    /// hint) when `project_id` sanitizes to empty, so the bare base
    /// URL is never offered as a link. A link generated for a
    /// different project is cleared before rendering (see
    /// `clear_if_generated_for_other_project`), so the previous
    /// project's link is never shown under "Share this project".
    pub fn show_panel_with(
        &mut self,
        ui: &mut Ui,
        project_id: &str,
        generate: &dyn Fn(&str) -> String,
    ) {
        self.clear_if_generated_for_other_project(project_id);

        ui.label("Share this project");

        let can_generate = can_generate_link(project_id);
        if ui
            .add_enabled(can_generate, Button::new("Generate link"))
            .clicked()
        {
            self.generate_with(project_id, generate);
        }
        if !can_generate {
            ui.label("No project selected");
        }

        match self.link.clone() {
            Some(link) if !link.trim().is_empty() => {
                // Read-only in effect, but selectable: `shown` is a
                // per-frame clone, so edits made in the field are
                // discarded next frame and the Copy button always
                // copies the stored link. `interactive(true)` is
                // required for that selection/copy to work: in egui
                // 0.29 `interactive(false)` means "cannot interact at
                // all (neither edit nor select)" and drops the widget
                // to `Sense::hover()`, making manual copying
                // impossible.
                let mut shown = link;
                ui.add(
                    TextEdit::singleline(&mut shown)
                        .desired_width(320.0)
                        .interactive(true),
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
        // Alternating trailing slashes/whitespace are stripped fully,
        // not just one pass of each.
        assert_eq!(
            build_share_link("https://app.openreel.video/ / ", "abc123"),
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
    fn build_share_link_does_not_reuse_p_in_the_authority() {
        // `https://p` has host `p` and no path: the /p segment must
        // still be appended, not "reused" from the authority.
        assert_eq!(build_share_link("https://p", "abc"), "https://p/p/abc");
        assert_eq!(build_share_link("https://p/", "abc"), "https://p/p/abc");
        assert_eq!(build_share_link("//p", "abc"), "//p/p/abc");
        // ...while a real /p path segment on such a base is reused.
        assert_eq!(build_share_link("https://p/p", "abc"), "https://p/p/abc");
    }

    #[test]
    fn base_p_segment_detection_only_looks_at_the_path() {
        assert!(base_has_p_path_segment("p"));
        assert!(base_has_p_path_segment("example.test/p"));
        assert!(base_has_p_path_segment("https://example.test/p"));
        assert!(base_has_p_path_segment("https://example.test:8080/p"));
        assert!(base_has_p_path_segment("//example.test/p"));
        assert!(base_has_p_path_segment("https://example.test/p?x=1"));
        assert!(!base_has_p_path_segment("https://p"));
        assert!(!base_has_p_path_segment("//p"));
        assert!(!base_has_p_path_segment("https://example.test"));
        assert!(!base_has_p_path_segment("https://example.test/help"));
        // A `/p` inside the query is not a path segment.
        assert!(!base_has_p_path_segment("https://example.test?next=/p"));
        assert!(!base_has_p_path_segment("https://example.test/path?next=/p"));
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
    fn sanitize_strips_repeated_alternating_slashes_and_whitespace() {
        // A single trim -> trim_matches('/') -> trim pass would leave
        // "/abc/" (percent-encoded as "%2Fabc%2F"); both character
        // classes must be stripped until neither remains.
        assert_eq!(sanitize_project_id(" / /abc/ / "), "abc");
        assert_eq!(sanitize_project_id("\t/abc/\n"), "abc");
        assert_eq!(sanitize_project_id(" / / "), "");
        assert_eq!(sanitize_project_id("/ /a/b/ /"), "a%2Fb");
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
        assert_eq!(state.generated_for_project_id, None);
        assert!(!state.has_link());
        assert_eq!(ShareState::new(), state);
    }

    #[test]
    fn generate_with_injected_fn_receives_project_id_and_clears_copied() {
        let seen = RefCell::new(Vec::new());
        let mut state = ShareState {
            link: Some("https://old.test/p/x".to_string()),
            copied: true,
            generated_for_project_id: Some("old-project".to_string()),
        };

        let stored = state.generate_with("proj-1", &|id: &str| {
            seen.borrow_mut().push(id.to_owned());
            format!("https://example.test/s/{id}")
        });

        assert_eq!(seen.borrow()[0], "proj-1");
        assert_eq!(stored, "https://example.test/s/proj-1");
        assert_eq!(state.link.as_deref(), Some("https://example.test/s/proj-1"));
        assert_eq!(
            state.generated_for_project_id.as_deref(),
            Some("proj-1"),
            "generation must record the project the link was made for"
        );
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
        assert_eq!(state.generated_for_project_id.as_deref(), Some("proj1"));
        assert!(!state.copied);
    }

    #[test]
    fn can_generate_link_requires_a_non_empty_sanitized_id() {
        assert!(can_generate_link("proj1"));
        assert!(can_generate_link(" /proj1/ "));
        assert!(can_generate_link(".."));
        assert!(!can_generate_link(""));
        assert!(!can_generate_link("   "));
        assert!(!can_generate_link("/"));
        assert!(!can_generate_link(" / / "));
    }

    #[test]
    fn generate_with_empty_id_stores_no_bare_base_url() {
        // Default builder through `generate`: an id sanitizing to
        // empty must not store `DEFAULT_BASE_URL` as the "link".
        let mut state = ShareState::default();
        assert_eq!(state.generate(""), "");
        assert_eq!(state, ShareState::default());
        assert!(!state.has_link());

        // Injected builder through `generate_with`: the closure is
        // not even called, and a previous link is cleared.
        let seen = RefCell::new(Vec::new());
        state.generate("proj1");
        state.copied = true;
        let stored = state.generate_with(" / / ", &|id: &str| {
            seen.borrow_mut().push(id.to_owned());
            "https://example.test/bare".to_string()
        });
        assert_eq!(stored, "");
        assert!(seen.borrow().is_empty(), "closure must not run for an empty id");
        assert_eq!(state, ShareState::default());
    }

    #[test]
    fn generated_link_is_cleared_when_the_project_changes() {
        let mut state = ShareState::default();
        state.generate("proj1");
        state.copied = true;

        // Same project (including formatting-only differences) keeps it.
        state.clear_if_generated_for_other_project("proj1");
        assert!(state.has_link());
        assert!(state.copied);
        state.clear_if_generated_for_other_project(" /proj1/ ");
        assert!(state.has_link());

        // A different project drops the stale link entirely.
        state.clear_if_generated_for_other_project("proj2");
        assert_eq!(state, ShareState::default());

        // A hand-assigned link has no recorded provenance and is
        // left alone (documented escape hatch; see field doc).
        state.link = Some("https://example.test/p/manual".to_string());
        state.clear_if_generated_for_other_project("proj2");
        assert_eq!(state.link.as_deref(), Some("https://example.test/p/manual"));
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
            generated_for_project_id: Some("abc".to_string()),
        };
        state.reset();
        assert_eq!(state, ShareState::default());
    }

    // -- panel rendering (headless smoke) ----------------------------------

    #[test]
    fn panel_renders_without_click_and_leaves_state_unchanged() {
        let ctx = Context::default();
        let mut state = ShareState::default();

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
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
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_share_panel(ui, &mut state, "proj1");
            });
        });
        assert_eq!(state.link.as_deref(), Some("https://example.test/p/proj1"));
        assert!(!state.copied);
    }

    #[test]
    fn panel_clears_link_generated_for_another_project() {
        let ctx = Context::default();
        let mut state = ShareState::default();
        state.generate("proj1");

        // Same project: rendering keeps the generated link.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_share_panel(ui, &mut state, "proj1");
            });
        });
        assert!(state.has_link(), "same-project render must keep the link");

        // Switched project without an explicit reset(): the stale
        // link is cleared by the panel instead of being shown/copied
        // under the new project.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_share_panel(ui, &mut state, "proj2");
            });
        });
        assert_eq!(state, ShareState::default());
    }

    #[test]
    fn panel_with_empty_project_id_keeps_no_link() {
        let ctx = Context::default();
        let mut state = ShareState::default();

        // Generate is disabled for an empty id (see
        // `can_generate_link`); rendering must not store the bare
        // base URL or otherwise mutate state.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_share_panel(ui, &mut state, " / / ");
            });
        });
        assert_eq!(state, ShareState::default());

        // A link generated for a real project is also cleared when
        // the panel is rendered with no project selected.
        state.generate("proj1");
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_share_panel(ui, &mut state, "");
            });
        });
        assert_eq!(state, ShareState::default());
    }

    #[test]
    fn share_window_respects_open_flag() {
        let ctx = Context::default();
        let mut state = ShareState::default();

        let mut open = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            show_share_window(ctx, &mut open, &mut state, "proj1");
        });
        assert!(!open, "closed window must stay closed");

        let mut open = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            show_share_window_with(ctx, &mut open, &mut state, "proj1", &|id: &str| {
                format!("https://example.test/{id}")
            });
        });
        assert!(open, "rendering without a close click keeps the window open");
        assert_eq!(state, ShareState::default());
    }
}
