//! Keyboard shortcuts help window (T541).
//!
//! [`SHORTCUTS`] mirrors the keys *actually handled* in this crate:
//!
//! - `transport::handle_shortcuts` (exact modifiers; ignored while a text
//!   field wants keyboard input): plain `Space` play/pause, `J`/`K`/`L`
//!   shuttle reverse/stop/forward, `Left`/`Right` frame step, `Home`/`End`
//!   seek to start/end, and `=`/`-` timeline zoom (plus the `Shift+=`
//!   `+` zoom alias); and the Shift-only chords `Shift+L` toggle loop and
//!   `Shift+Left`/`Shift+Right` seek ∓1s. `Alt`/`Ctrl`/`Cmd` combos never
//!   match here, so e.g. `Ctrl/Cmd+=` does not zoom.
//! - The timeline editing keys dispatched by
//!   `timeline::apply_timeline_editing_key_presses` from
//!   `timeline::timeline_ui_readonly` (exact modifiers; only while the
//!   timeline canvas is hovered or focused and no text field wants input):
//!   plain `Delete` deletes the selected clip, `Shift+Delete` ripple-
//!   deletes it (following same-track clips shift left by its duration),
//!   `Ctrl`/`Cmd+D` duplicates it, and `Ctrl`/`Cmd+B` splits at the
//!   playhead. Delete/ripple-delete/duplicate additionally require a
//!   selection; split does not. `Ctrl+Shift+D` does nothing (it is not
//!   duplicate), and `Alt` on these chords is a no-op.
//! - The app-level chords in `app::NativeEditorApp::handle_app_shortcuts`
//!   (classified by `app::app_shortcut_for`; ignored while a text field
//!   wants keyboard input): `Ctrl`/`Cmd+O` open, `Ctrl`/`Cmd+S` save,
//!   `Ctrl`/`Cmd+Shift+S` save-as, `Ctrl`/`Cmd+E` export, `Ctrl`/`Cmd+Z`
//!   undo, and `Ctrl`/`Cmd+Shift+Z` / `Ctrl`/`Cmd+Y` redo. `Alt` never
//!   matches there either.
//! - Scoped widget-local handlers (listed with their scope): `Escape`
//!   cancels a voiceover countdown/recording (voiceover panel only) and
//!   `Enter` sends the AI-chat draft (AI chat panel only).
//!
//! Add entries here only together with the handler that implements them.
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
/// Transport rows mirror `transport::handle_shortcuts`, timeline rows
/// mirror `timeline::apply_timeline_editing_key_presses`, app-level rows
/// mirror `app::app_shortcut_for`/`handle_app_shortcuts`, and the last
/// two are scoped handlers whose labels name their panel. See the module
/// docs for the modifier-exact and gating rules behind these rows.
pub static SHORTCUTS: &[(&str, &str)] = &[
    ("Space", "Play / pause"),
    ("J", "Shuttle reverse"),
    ("K", "Shuttle stop"),
    ("L", "Shuttle forward"),
    ("Shift+L", "Toggle loop"),
    ("Left Arrow", "Step one frame back"),
    ("Right Arrow", "Step one frame forward"),
    ("Shift+Left Arrow", "Seek back 1 second and stop"),
    ("Shift+Right Arrow", "Seek forward 1 second and stop"),
    ("Home", "Seek to start and stop"),
    ("End", "Seek to end and stop"),
    ("+ / =", "Zoom timeline in"),
    ("-", "Zoom timeline out"),
    ("Delete", "Delete selected clip"),
    (
        "Shift+Delete",
        "Ripple-delete selected clip (following same-track clips shift left by its duration)",
    ),
    ("Ctrl/Cmd+D", "Duplicate selected clip"),
    ("Ctrl/Cmd+B", "Split clip at playhead"),
    ("Ctrl/Cmd+O", "Open project"),
    ("Ctrl/Cmd+S", "Save project"),
    ("Ctrl/Cmd+Shift+S", "Save project as..."),
    ("Ctrl/Cmd+E", "Export MP4"),
    ("Ctrl/Cmd+Z", "Undo"),
    ("Ctrl/Cmd+Shift+Z", "Redo"),
    ("Ctrl/Cmd+Y", "Redo"),
    (
        "Escape",
        "Cancel voiceover countdown/recording (voiceover panel only)",
    ),
    ("Enter", "Send AI chat message (AI chat panel only)"),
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

            ui.add_space(4.0);
            // Modifier-exact and gating rules (T754): timeline keys need
            // the canvas hovered/focused (and a selection for
            // Delete/Duplicate); extra modifiers do not fall through to
            // the plain actions above.
            ui.label(t(
                "Timeline keys only work while the timeline canvas is hovered or focused; Delete, Shift+Delete and Duplicate also need a selected clip (Split does not).",
            ));
            ui.label(t(
                "Modifiers are exact: Ctrl+Shift+D does nothing (not duplicate), Alt combinations are unbound on the timeline and transport, and Ctrl/Cmd+= / Ctrl/Cmd+- do not zoom (use + / = and -).",
            ));
            ui.label(t(
                "Shortcuts are ignored while a text field has keyboard focus.",
            ));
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
        // 13 transport (incl. Shift+L / Shift+arrows) + 4 timeline
        // editing + 7 app-level (incl. both Redo chords) + 2 scoped.
        assert_eq!(SHORTCUTS.len(), 26);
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
        // transport::handle_shortcuts: frame step, Home/End, zoom, and
        // the exact-modifier Shift chords (toggle loop, ±1s seek).
        for key in [
            "Left Arrow",
            "Right Arrow",
            "Shift+Left Arrow",
            "Shift+Right Arrow",
            "Shift+L",
            "Home",
            "End",
            "+ / =",
            "-",
        ] {
            assert!(has_key(key), "missing transport shortcut {key:?}");
        }
        // timeline.rs editing keys: plain Delete vs Shift+Delete ripple.
        for key in ["Delete", "Shift+Delete", "Ctrl/Cmd+D", "Ctrl/Cmd+B"] {
            assert!(has_key(key), "missing timeline shortcut {key:?}");
        }
        // app.rs app-level chords (T750): Open/Save/SaveAs/Export and
        // Undo/Redo (both Ctrl/Cmd+Shift+Z and Ctrl/Cmd+Y forms).
        for key in [
            "Ctrl/Cmd+O",
            "Ctrl/Cmd+S",
            "Ctrl/Cmd+Shift+S",
            "Ctrl/Cmd+E",
            "Ctrl/Cmd+Z",
            "Ctrl/Cmd+Shift+Z",
            "Ctrl/Cmd+Y",
        ] {
            assert!(has_key(key), "missing app shortcut {key:?}");
        }
        // Scoped handlers, labelled with their panel scope.
        for key in ["Escape", "Enter"] {
            assert!(has_key(key), "missing scoped shortcut {key:?}");
        }
        // No-op modifier variants must not be advertised as rows; the
        // window's footnotes explain that they do nothing instead.
        for (key, _) in SHORTCUTS {
            for chord in ["Ctrl+Shift+D", "Ctrl/Cmd+Shift+D", "Alt+"] {
                assert!(
                    !key.contains(chord),
                    "no-op modifier variant {chord:?} must not be listed as a shortcut row"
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
