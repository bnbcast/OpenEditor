//! About window (T565).
//!
//! [`render_about_window`] shows the app name, the crate version
//! (`env!("CARGO_PKG_VERSION")`), a short description, and buttons to
//! open the GitHub repository ([`REPO_URL`], via `Context::open_url`)
//! or close the window. Follows the `shortcuts_help.rs` pattern: while
//! `open` is `false` it is a no-op, and closing the window (close box
//! or the Close button) sets it to `false`.

use egui::{Context, RichText, Window};

/// Display name of the native editor.
pub const APP_NAME: &str = "OpenEditor Native";

/// GitHub repository opened by the GitHub button.
pub const REPO_URL: &str = "https://github.com/bnbcast/OpenEditor";

/// One-line description shown under the app name and version.
pub const DESCRIPTION: &str =
    "A free, open-source video editor — the native (egui) rewrite of the OpenEditor web editor.";

/// Show the About window.
///
/// `open` is bound to the window's close box: while it is `false` this
/// is a no-op, and closing the window (close box or the Close button)
/// sets it to `false`.
pub fn render_about_window(ctx: &Context, open: &mut bool) {
    if !*open {
        return;
    }

    // The Close button cannot write `*open` directly: the `Window`
    // already holds the `&mut bool` for its close box. Flag it here and
    // apply it once `show` (and the window) has returned.
    let mut close_requested = false;
    Window::new("About OpenEditor Native")
        .open(open)
        .default_width(360.0)
        .show(ctx, |ui| {
            ui.label(RichText::new(APP_NAME).strong());
            ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
            ui.label(DESCRIPTION);

            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("GitHub Repository").clicked() {
                    ctx.open_url(egui::OpenUrl::new_tab(REPO_URL));
                }
                if ui.button("Close").clicked() {
                    close_requested = true;
                }
            });
        });

    if close_requested {
        *open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_metadata_is_well_formed() {
        assert_eq!(APP_NAME, "OpenEditor Native");
        assert!(
            REPO_URL.starts_with("https://github.com/"),
            "REPO_URL must be a GitHub URL: {REPO_URL:?}"
        );
        assert!(!DESCRIPTION.trim().is_empty(), "empty description");
        assert!(
            !env!("CARGO_PKG_VERSION").trim().is_empty(),
            "empty crate version"
        );
    }

    #[test]
    fn render_closed_window_is_a_noop_and_open_window_renders() {
        let ctx = Context::default();

        let mut open = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_about_window(ctx, &mut open);
        });
        assert!(!open, "closed about window must stay closed");

        let mut open = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_about_window(ctx, &mut open);
        });
        assert!(open, "rendering without a close click keeps the window open");
    }
}
