//! AI connection settings (T610): provider/model/base-URL fields, a
//! password-masked API-key field, and a connection-test stub.
//!
//! The security invariant of this module: [`AiSettings`] has **no raw
//! API-key field** — only [`AiSettings::api_key_set`], whether a key is
//! configured. The raw key typed into the panel lives only in the
//! transient [`AiSettingsPanelState::api_key_input`] buffer while the
//! panel is being edited; submitting it ("Set API key") copies nothing
//! into [`AiSettings`], sets the flag, and clears the buffer in the
//! same call. Nothing here persists, logs, or displays the raw key.
//!
//! Defaults mirror the web AI connection store
//! (`apps/web/src/stores/ai-connection-store.ts` and
//! `AI_PROVIDER_DEFAULTS` in `apps/web/src/services/ai-models.ts`),
//! matching `crate::ai_chat`: provider `"openai"`, model `"gpt-4o"`,
//! base URL `"https://api.openai.com/v1"`, `remember: false` (opt-in
//! on the web, off by default).
//!
//! `remember` is only recorded here. This module writes nothing to
//! disk and has no keychain access: when real persistence is wired up,
//! the key hand-off to the OS keychain must happen at submit time in
//! [`AiSettingsPanelState::set_api_key_from_input`], before the buffer
//! is cleared — the raw key must never be written to settings JSON.
//!
//! The connection test is a stub: this crate has no HTTP client, so
//! [`AiSettings::test_connection`] never claims a provider was
//! reached. With no key it explains that nothing was sent; with a key
//! it returns the honest not-wired message. No network I/O anywhere.
//!
//! Wire-up (integrator owns [`AiSettingsPanelState`] next to the
//! settings it edits):
//!
//! ```ignore
//! // in `NativeEditorApp`: hold `ai_settings: ai_settings::AiSettings`
//! // and `ai_panel: ai_settings::AiSettingsPanelState`
//! ai_settings::show_ai_settings_panel(ctx, &mut self.ai_settings, &mut self.ai_panel);
//! // or, inside an existing panel/container:
//! ai_settings::show_ai_settings(ui, &mut self.ai_settings, &mut self.ai_panel);
//! ```

use egui::{Context, RichText, Ui};

/// Default provider id, mirroring the web AI connection store
/// (`provider: "openai"`).
pub const DEFAULT_PROVIDER: &str = "openai";

/// Default model id for [`DEFAULT_PROVIDER`], mirroring
/// `OPENAI_DEFAULT_MODEL` in the web `ai-models` service.
pub const DEFAULT_MODEL: &str = "gpt-4o";

/// Default base URL for [`DEFAULT_PROVIDER`], mirroring
/// `AI_PROVIDER_DEFAULTS.openai` on the web.
pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

/// Fixed masked display shown when a key is set: eight bullets,
/// independent of any key, so the display can never leak key material
/// (or its length).
pub const MASKED_API_KEY_DISPLAY: &str = "••••••••";

/// Display shown when no API key is set.
pub const API_KEY_NOT_SET_DISPLAY: &str = "Not set";

/// Connection-test message when no API key is set: honest about both
/// the missing key and the not-wired stub; nothing is sent.
pub const NO_API_KEY_MESSAGE: &str = "No API key is set, so nothing was sent. \
     Connection test is not wired yet in the native editor.";

/// Connection-test message when a key *is* set: the stub is not wired
/// to any HTTP client, so it must never claim the provider answered.
pub const NOT_WIRED_MESSAGE: &str = "Connection test not wired yet: \
     the native editor has no AI HTTP client, so nothing was sent.";

// ---------------------------------------------------------------------------
// Settings (no raw key, by design)
// ---------------------------------------------------------------------------

/// AI connection settings. Deliberately has no `api_key: String`
/// field: only [`Self::api_key_set`] records whether a key exists, so
/// there is nothing secret to persist, debug-print, or leak from this
/// struct. Serializing it (when the integrator wires persistence) can
/// only ever write the flag, never a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiSettings {
    /// Provider id, e.g. `"openai"`, `"anthropic"`, or `"compatible"`.
    pub provider: String,
    /// Model id, e.g. `"gpt-4o"`.
    pub model: String,
    /// Provider endpoint base URL, e.g. `"https://api.openai.com/v1"`.
    pub base_url: String,
    /// Whether an API key is configured for `provider`/`base_url`.
    /// The key itself is never stored here (see the module docs).
    pub api_key_set: bool,
    /// Opt-in "remember on this device" preference (web parity; off
    /// by default). Recorded only — this module persists nothing, and
    /// a key must only ever be remembered via the OS keychain, never
    /// in settings data.
    pub remember: bool,
}

impl Default for AiSettings {
    /// `openai` / `gpt-4o` / `https://api.openai.com/v1`, no key set,
    /// not remembered.
    fn default() -> Self {
        Self {
            provider: DEFAULT_PROVIDER.to_string(),
            model: DEFAULT_MODEL.to_string(),
            base_url: DEFAULT_BASE_URL.to_string(),
            api_key_set: false,
            remember: false,
        }
    }
}

impl AiSettings {
    /// The default connection (see [`AiSettings::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Masked API-key status for display: [`MASKED_API_KEY_DISPLAY`]
    /// when a key is set, [`API_KEY_NOT_SET_DISPLAY`] otherwise. See
    /// [`masked_api_key_display`].
    pub fn api_key_display(&self) -> &'static str {
        masked_api_key_display(self.api_key_set)
    }

    /// Alias for [`Self::api_key_display`].
    pub fn masked_display(&self) -> &'static str {
        self.api_key_display()
    }

    /// Connection-test stub. Pure and offline: without a key it
    /// returns [`NO_API_KEY_MESSAGE`]; with a key it returns
    /// [`NOT_WIRED_MESSAGE`] — the native editor has no AI HTTP
    /// client yet, so the test must never report a live connection.
    pub fn test_connection(&self) -> String {
        if self.api_key_set {
            NOT_WIRED_MESSAGE.to_string()
        } else {
            NO_API_KEY_MESSAGE.to_string()
        }
    }
}

/// Masked API-key display helper: [`MASKED_API_KEY_DISPLAY`] when
/// `api_key_set` is true, [`API_KEY_NOT_SET_DISPLAY`] otherwise. Takes
/// only the boolean flag, never key material, so its output is fixed
/// strings that cannot leak a key or its length.
pub fn masked_api_key_display(api_key_set: bool) -> &'static str {
    if api_key_set {
        MASKED_API_KEY_DISPLAY
    } else {
        API_KEY_NOT_SET_DISPLAY
    }
}

/// Free-function form of [`AiSettings::test_connection`].
pub fn test_connection(settings: &AiSettings) -> String {
    settings.test_connection()
}

// ---------------------------------------------------------------------------
// Transient panel state (the only place a raw key may briefly exist)
// ---------------------------------------------------------------------------

/// Ephemeral state for the AI settings panel.
///
/// `api_key_input` is the password field's typing buffer. It is the
/// *only* field in this module that ever holds raw key material, and
/// only while the user is typing: [`Self::set_api_key_from_input`]
/// and [`Self::clear_api_key`] both clear it, and it is never copied
/// into [`AiSettings`]. It must never be serialized or logged; the
/// integrator should drop/reset it when the panel closes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiSettingsPanelState {
    /// Transient password-field contents; cleared on submit/clear.
    pub api_key_input: String,
    /// Last connection-test stub message, if the test was run.
    pub test_result: Option<String>,
}

impl AiSettingsPanelState {
    /// Empty transient state: no typed key, no test result.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the password field currently holds a non-blank key
    /// that "Set API key" would accept.
    pub fn has_typed_key(&self) -> bool {
        !self.api_key_input.trim().is_empty()
    }

    /// Submit the typed key: a non-blank buffer sets
    /// `settings.api_key_set`; the buffer is cleared either way, so
    /// the raw key persists nowhere beyond this call (and is never
    /// copied into `settings`). A blank buffer leaves the flag
    /// untouched. Returns whether a key was accepted.
    ///
    /// Real key storage (keychain) is not wired yet; when it lands,
    /// the hand-off belongs here, before the buffer is cleared.
    pub fn set_api_key_from_input(&mut self, settings: &mut AiSettings) -> bool {
        let accepted = self.has_typed_key();
        self.api_key_input.clear();
        if accepted {
            settings.api_key_set = true;
        }
        accepted
    }

    /// Forget the key: clears the flag, any typed-but-unsubmitted
    /// buffer, and any stale connection-test result.
    pub fn clear_api_key(&mut self, settings: &mut AiSettings) {
        settings.api_key_set = false;
        self.api_key_input.clear();
        self.test_result = None;
    }

    /// Run the connection-test stub for `settings`, store its message
    /// in [`Self::test_result`], and return it. Never touches the
    /// network (see [`AiSettings::test_connection`]).
    pub fn run_connection_test(&mut self, settings: &AiSettings) -> &str {
        self.test_result = Some(settings.test_connection());
        self.test_result.as_deref().unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Panel UI
// ---------------------------------------------------------------------------

/// Render the AI settings fields into `ui`: provider, model and base
/// URL text fields, the masked API-key status plus a password field
/// for entering a new key (typed text stays in `state`'s transient
/// buffer and is cleared on submit — only the set flag reaches
/// `settings`), a "Remember on this device" checkbox, and the
/// connection-test button with its (stub) result.
///
/// Returns whether `settings` changed this frame, so the caller can
/// persist the non-secret fields, e.g.
/// `if show_ai_settings(ui, &mut settings, &mut panel) { /* save */ }`.
pub fn show_ai_settings(
    ui: &mut Ui,
    settings: &mut AiSettings,
    state: &mut AiSettingsPanelState,
) -> bool {
    let before = settings.clone();
    let mut set_requested = false;
    let mut clear_requested = false;
    let mut test_requested = false;

    let field_width = (ui.available_width() - 76.0).max(120.0);

    ui.label(RichText::new("AI connection").strong());

    ui.horizontal(|ui| {
        ui.label("Provider");
        ui.add(
            egui::TextEdit::singleline(&mut settings.provider)
                .desired_width(field_width)
                .hint_text(DEFAULT_PROVIDER),
        );
    });
    ui.horizontal(|ui| {
        ui.label("Model");
        ui.add(
            egui::TextEdit::singleline(&mut settings.model)
                .desired_width(field_width)
                .hint_text(DEFAULT_MODEL),
        );
    });
    ui.horizontal(|ui| {
        ui.label("Base URL");
        ui.add(
            egui::TextEdit::singleline(&mut settings.base_url)
                .desired_width(field_width)
                .hint_text(DEFAULT_BASE_URL),
        );
    });

    ui.separator();
    ui.label(format!("API key: {}", settings.api_key_display()));
    ui.horizontal(|ui| {
        ui.label("API key");
        // Password-masked: egui renders bullets, never the raw text.
        ui.add(
            egui::TextEdit::singleline(&mut state.api_key_input)
                .password(true)
                .desired_width(field_width)
                .hint_text("Enter API key"),
        );
    });
    ui.horizontal(|ui| {
        if ui
            .add_enabled(state.has_typed_key(), egui::Button::new("Set API key"))
            .clicked()
        {
            set_requested = true;
        }
        if ui
            .add_enabled(settings.api_key_set, egui::Button::new("Clear API key"))
            .clicked()
        {
            clear_requested = true;
        }
    });
    ui.label(
        "The key is masked and never stored in these settings — only whether one is set.",
    );

    ui.separator();
    ui.checkbox(&mut settings.remember, "Remember on this device");
    ui.label("Remembering is not wired yet; the raw key is never saved here.");

    ui.separator();
    if ui.button("Test connection").clicked() {
        test_requested = true;
    }
    if let Some(result) = &state.test_result {
        ui.label(result.as_str());
    }

    // Apply actions after the widgets that produced them, so borrows
    // never overlap. Submitting a key clears the transient buffer in
    // the same frame (see `set_api_key_from_input`).
    if set_requested {
        state.set_api_key_from_input(settings);
    }
    if clear_requested {
        state.clear_api_key(settings);
    }
    if test_requested {
        state.run_connection_test(settings);
    }

    *settings != before
}

/// Show the AI settings in a right-hand side panel
/// (`"ai_settings_panel"`). Returns whether `settings` changed.
pub fn show_ai_settings_panel(
    ctx: &Context,
    settings: &mut AiSettings,
    state: &mut AiSettingsPanelState,
) -> bool {
    let mut changed = false;
    egui::SidePanel::right("ai_settings_panel")
        .resizable(true)
        .default_width(320.0)
        .show(ctx, |ui| {
            changed = show_ai_settings(ui, settings, state);
        });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "sk-test-secret-do-not-retain";

    // -- defaults ---------------------------------------------------------

    #[test]
    fn defaults_match_web_ai_connection_store() {
        let settings = AiSettings::default();
        assert_eq!(settings, AiSettings::new());
        assert_eq!(settings.provider, "openai");
        assert_eq!(settings.provider, DEFAULT_PROVIDER);
        assert_eq!(settings.model, "gpt-4o");
        assert_eq!(settings.model, DEFAULT_MODEL);
        assert_eq!(settings.base_url, "https://api.openai.com/v1");
        assert_eq!(settings.base_url, DEFAULT_BASE_URL);
        assert!(!settings.api_key_set);
        assert!(!settings.remember);
        assert_eq!(settings.api_key_display(), API_KEY_NOT_SET_DISPLAY);
    }

    #[test]
    fn panel_state_defaults_to_empty_transient_buffers() {
        let state = AiSettingsPanelState::default();
        assert_eq!(state, AiSettingsPanelState::new());
        assert_eq!(state.api_key_input, "");
        assert_eq!(state.test_result, None);
        assert!(!state.has_typed_key());
    }

    // -- masked display -----------------------------------------------------

    #[test]
    fn masked_display_helper_returns_fixed_strings() {
        assert_eq!(masked_api_key_display(true), MASKED_API_KEY_DISPLAY);
        assert_eq!(masked_api_key_display(true), "••••••••");
        assert_eq!(masked_api_key_display(false), API_KEY_NOT_SET_DISPLAY);
        assert_eq!(masked_api_key_display(false), "Not set");

        // The method/alias forms agree with the free helper.
        let mut settings = AiSettings::default();
        assert_eq!(settings.api_key_display(), masked_api_key_display(false));
        assert_eq!(settings.masked_display(), masked_api_key_display(false));
        settings.api_key_set = true;
        assert_eq!(settings.api_key_display(), masked_api_key_display(true));
        assert_eq!(settings.masked_display(), MASKED_API_KEY_DISPLAY);
    }

    #[test]
    fn masked_display_never_contains_key_material() {
        // The helper takes only the flag, so a "set" display is the
        // same fixed bullets whatever key was submitted — and the
        // settings' Debug output (no raw-key field exists) is clean.
        let mut settings = AiSettings::default();
        let mut state = AiSettingsPanelState::new();
        state.api_key_input = SECRET.to_string();
        assert!(state.set_api_key_from_input(&mut settings));

        assert_eq!(settings.api_key_display(), "••••••••");
        assert!(!format!("{settings:?}").contains(SECRET));
        assert!(
            !settings.api_key_display().contains(SECRET),
            "display must be fixed bullets, not derived from a key"
        );
    }

    // -- key submit / clear (transient buffer hygiene) ----------------------

    #[test]
    fn submitting_a_key_sets_only_the_flag_and_clears_the_buffer() {
        let mut settings = AiSettings::default();
        let mut state = AiSettingsPanelState::new();
        state.api_key_input = SECRET.to_string();

        assert!(state.set_api_key_from_input(&mut settings));

        assert!(settings.api_key_set);
        assert_eq!(state.api_key_input, "", "raw key must not be retained");
        assert!(!state.has_typed_key());
        // Nothing else about the connection changed.
        assert_eq!(settings.provider, DEFAULT_PROVIDER);
        assert_eq!(settings.model, DEFAULT_MODEL);
        assert_eq!(settings.base_url, DEFAULT_BASE_URL);
        assert!(!settings.remember);
    }

    #[test]
    fn submitting_a_blank_key_is_rejected_and_clears_whitespace() {
        for blank in ["", "   ", "\t\n"] {
            // Blank submit on an unset key: stays unset.
            let mut settings = AiSettings::default();
            let mut state = AiSettingsPanelState::new();
            state.api_key_input = blank.to_string();
            assert!(!state.has_typed_key());
            assert!(!state.set_api_key_from_input(&mut settings));
            assert!(!settings.api_key_set);
            assert_eq!(state.api_key_input, "");

            // Blank submit must not clear an already-set key either.
            settings.api_key_set = true;
            state.api_key_input = blank.to_string();
            assert!(!state.set_api_key_from_input(&mut settings));
            assert!(settings.api_key_set, "blank submit leaves the flag alone");
            assert_eq!(state.api_key_input, "");
        }
    }

    #[test]
    fn clear_api_key_forgets_flag_buffer_and_test_result() {
        let mut settings = AiSettings::default();
        settings.api_key_set = true;
        let mut state = AiSettingsPanelState::new();
        state.api_key_input = SECRET.to_string();
        state.test_result = Some(NOT_WIRED_MESSAGE.to_string());

        state.clear_api_key(&mut settings);

        assert!(!settings.api_key_set);
        assert_eq!(settings.api_key_display(), API_KEY_NOT_SET_DISPLAY);
        assert_eq!(state.api_key_input, "");
        assert_eq!(state.test_result, None);
    }

    // -- connection test stub ------------------------------------------------

    #[test]
    fn connection_test_without_key_is_honest_and_sends_nothing() {
        let settings = AiSettings::default();
        let message = settings.test_connection();
        assert_eq!(message, NO_API_KEY_MESSAGE);
        assert!(message.contains("No API key"), "message: {message}");
        assert!(message.contains("not wired"), "message: {message}");
        assert!(message.contains("nothing was sent"), "message: {message}");
        // The free function agrees.
        assert_eq!(test_connection(&settings), message);
    }

    #[test]
    fn connection_test_with_key_still_reports_not_wired() {
        let mut settings = AiSettings::default();
        settings.api_key_set = true;

        let message = settings.test_connection();
        assert_eq!(message, NOT_WIRED_MESSAGE);
        assert!(message.contains("not wired"), "message: {message}");
        assert!(message.contains("nothing was sent"), "message: {message}");
        assert_eq!(test_connection(&settings), message);
        // Never a fake success.
        assert!(!message.contains("connected"), "message: {message}");
        assert!(!message.contains("OK"), "message: {message}");
    }

    #[test]
    fn run_connection_test_stores_the_stub_message() {
        let mut settings = AiSettings::default();
        let mut state = AiSettingsPanelState::new();

        let shown = state.run_connection_test(&settings).to_string();
        assert_eq!(shown, NO_API_KEY_MESSAGE);
        assert_eq!(state.test_result.as_deref(), Some(NO_API_KEY_MESSAGE));

        settings.api_key_set = true;
        let shown = state.run_connection_test(&settings).to_string();
        assert_eq!(shown, NOT_WIRED_MESSAGE);
        assert_eq!(state.test_result.as_deref(), Some(NOT_WIRED_MESSAGE));
    }

    // -- panel rendering -------------------------------------------------------

    #[test]
    fn rendering_without_input_changes_nothing() {
        let ctx = Context::default();
        let mut settings = AiSettings::default();
        let mut state = AiSettingsPanelState::new();
        let settings_before = settings.clone();
        let state_before = state.clone();

        let mut changed = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            // Side panel before the central panel in the same frame.
            show_ai_settings_panel(ctx, &mut settings, &mut state);
            egui::CentralPanel::default().show(ctx, |ui| {
                changed = show_ai_settings(ui, &mut settings, &mut state);
            });
        });

        assert!(!changed, "rendering alone must not change settings");
        assert_eq!(settings, settings_before);
        assert_eq!(state, state_before);
    }
}
