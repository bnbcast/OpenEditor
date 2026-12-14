//! Keyboard shortcuts help window (T541).
//!
//! [`SHORTCUTS`] mirrors the keys *actually handled* in this crate:
//!
//! - `transport::handle_shortcuts` (unmodified keys; ignored while a text
//!   field wants keyboard input): `Space` play/pause, `J`/`K`/`L`
//!   shuttle reverse/stop/forward, `Left`/`Right` frame step, `Home`/`End`
//!   seek to start/end, and `=`/`-` timeline zoom.
//! - The timeline editing keys in `timeline::timeline_ui_readonly`
//!   (`Delete`, `Ctrl`/`Cmd+D`, `Ctrl`/`Cmd+B`; only while the timeline
//!   canvas is hovered or focused and no text field wants input).
//!
//! No `Ctrl+O`/`Ctrl+S`/`Ctrl+E` (etc.) entries are listed: no such key
//! bindings are implemented anywhere in `src/` yet (the open/save helpers
//! in `project_io.rs` are plain functions/dialogs, not shortcuts), so
//! listing them would document behaviour that does not exist. Add entries
//! here only together with the handler that implements them.
//!
//! Rendering follows the `settings.rs` pattern: the raw-English entry
//! point [`render_shortcuts_help`] delegates to
//! [`render_shortcuts_help_with`], which takes a `t` closure mapping
//! English source strings to translations (e.g. `|key| i18n.t(key, &[])`
//! from `crate::i18n`). Key labels and action descriptions are passed
//! through `t`; dictionary misses fall back to the source string, so
//! single-letter/symbol keys normally pass through unchanged.

use egui::{Context, RichText, Window};

/// `(key, action)` rows shown in the help window, in display order.
///
/// The first ten entries mirror `transport::handle_shortcuts`; the last
/// three mirror the timeline editing keys. See the module docs for why
/// unimplemented chords (e.g. `Ctrl+O`) are intentionally absent.
pub static SHORTCUTS: &[(&str, &str)] = &[
    ("Space", "Play / pause"),
    ("J", "Shuttle reverse"),
    ("K", "Shuttle stop"),
    ("L", "Shuttle forward"),
    ("Left Arrow", "Step one frame back"),
    ("Right Arrow", "Step one frame forward"),
    ("Home", "Seek to start and stop"),
    ("End", "Seek to end and stop"),
    ("+ / =", "Zoom timeline in"),
    ("-", "Zoom timeline out"),
    ("Delete", "Delete selected clip"),
    ("Ctrl/Cmd+D", "Duplicate selected clip"),
    ("Ctrl/Cmd+B", "Split clip at playhead"),
];

/// Show the shortcuts help window with raw English strings.
///
/// `open` is bound to the window's close box: while it is `false` this
/// is a no-op, and closing the window (close box or the Close button)
/// sets it to `false`.
pub fn render_shortcuts_help(ctx: &Context, open: &mut bool) {
    render_shortcuts_help_with(ctx, open, &|key: &str| key.to_owned());
}

/// Show the shortcuts help window, translating displayed strings with `t`.
///
/// `t` maps an English source string to its translation (e.g.
/// `&|key| i18n.t(key, &[])`); pass `&|key| key.to_owned()` for raw
/// English. See [`render_shortcuts_help`] for the `open` behaviour.
pub fn render_shortcuts_help_with(ctx: &Context, open: &mut bool, t: &dyn Fn(&str) -> String) {
    if !*open {
        return;
    }

    // The Close button cannot write `*open` directly: the `Window`
    // already holds the `&mut bool` for its close box. Flag it here and
    // apply it once `show` (and the window) has returned.
    let mut close_requested = false;
    Window::new(t("Keyboard Shortcuts"))
        .open(open)
        .default_width(380.0)
        .show(ctx, |ui| {
            egui::Grid::new("shortcuts_help_grid")
                .num_columns(2)
                .spacing([16.0, 4.0])
                .show(ui, |ui| {
                    ui.label(RichText::new(t("Shortcut")).strong());
                    ui.label(RichText::new(t("Action")).strong());
                    ui.end_row();
                    for (key, action) in SHORTCUTS {
                        ui.monospace(t(key));
                        ui.label(t(action));
                        ui.end_row();
                    }
                });

            ui.separator();
            if ui.button(t("Close")).clicked() {
                close_requested = true;
            }
        });

    if close_requested {
        *open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_key(key: &str) -> bool {
        SHORTCUTS.iter().any(|(k, _)| *k == key)
    }

    #[test]
    fn shortcuts_list_is_non_empty_and_well_formed() {
        assert!(!SHORTCUTS.is_empty());
        for (key, action) in SHORTCUTS {
            assert!(!key.trim().is_empty(), "empty key label");
            assert!(!action.trim().is_empty(), "empty action for key {key:?}");
        }
        // No duplicate key labels, so the table cannot confuse the reader.
        for (index, (key, _)) in SHORTCUTS.iter().enumerate() {
            assert!(
                SHORTCUTS.iter().skip(index + 1).all(|(later, _)| later != key),
                "duplicate shortcut key label: {key:?}"
            );
        }
    }

    #[test]
    fn shortcuts_contain_space_and_jkl_entries() {
        for key in ["Space", "J", "K", "L"] {
            assert!(has_key(key), "missing shortcut entry for {key:?}");
        }
        // The Space/J/K/L actions name their transport behaviour.
        let action_for = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, action)| *action)
                .unwrap_or_default()
        };
        assert_eq!(action_for("Space"), "Play / pause");
        assert_eq!(action_for("J"), "Shuttle reverse");
        assert_eq!(action_for("K"), "Shuttle stop");
        assert_eq!(action_for("L"), "Shuttle forward");
    }

    #[test]
    fn shortcuts_mirror_implemented_keys_only() {
        // transport::handle_shortcuts: frame step, Home/End, zoom.
        for key in ["Left Arrow", "Right Arrow", "Home", "End", "+ / =", "-"] {
            assert!(has_key(key), "missing transport shortcut {key:?}");
        }
        // timeline.rs editing keys.
        for key in ["Delete", "Ctrl/Cmd+D", "Ctrl/Cmd+B"] {
            assert!(has_key(key), "missing timeline shortcut {key:?}");
        }
        // Chords with no handler anywhere in src/ must not be advertised.
        for (key, _) in SHORTCUTS {
            for chord in ["Ctrl+O", "Ctrl+S", "Ctrl+E"] {
                assert!(
                    !key.contains(chord),
                    "unimplemented shortcut {chord:?} must not be listed"
                );
            }
        }
    }

    #[test]
    fn render_closed_window_is_a_noop_and_open_window_renders() {
        let ctx = Context::default();

        let mut open = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_shortcuts_help(ctx, &mut open);
        });
        assert!(!open, "closed help window must stay closed");

        let mut open = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_shortcuts_help_with(ctx, &mut open, &|key: &str| key.to_owned());
        });
        assert!(open, "rendering without a close click keeps the window open");
    }
}
