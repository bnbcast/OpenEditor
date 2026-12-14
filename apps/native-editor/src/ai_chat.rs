//! AI chat panel (T563): conversation state, starter-chip suggestions,
//! and the egui panel — pure state logic, no network, no execution yet.
//!
//! [`ChatState::send`] is deliberately pure (state transitions only):
//!
//! - Draft empty/whitespace: no-op, returns `false`, nothing appended.
//! - `api_key_set == false`: the (trimmed) user message is kept, then a
//!   local [`ChatRole::Error`] message ([`MISSING_API_KEY_MESSAGE`]) is
//!   appended explaining that nothing was sent. No network call is made
//!   (this module has no HTTP client at all) and no assistant reply is
//!   faked.
//! - `api_key_set == true`: the user message is appended, followed by the
//!   honest placeholder assistant reply [`NOT_WIRED_MESSAGE`]
//!   (`"native AI execution not wired yet"`). The native editor does not
//!   run model/tool execution yet, so the panel must never claim an edit
//!   happened.
//!
//! Suggestion chips mirror the web chat panel's starter chips:
//! `CHAT_STARTER_PROMPTS` in
//! `apps/web/src/components/onboarding/ai/starter-prompts.ts` (used by
//! `apps/web/src/components/editor/chat/ChatPanel.tsx`). On the web,
//! desktop (non-compact) chips send immediately (`ChatPanel.tsx:99`,
//! `send(s)`), while only the phone dropdown fills the draft
//! (`ChatPanel.tsx:203`, `setDraft(text)`). Natively, clicking a chip
//! *fills the draft* (it does not send) — matching the web phone
//! behaviour, and intentionally diverging from web desktop parity
//! (known gap); the user then presses Send.
//!
//! Wire-up (integrator owns the AI connection settings that feed
//! `provider`/`model`/`api_key_set`):
//!
//! ```ignore
//! // in `NativeEditorApp`: hold `chat: ai_chat::ChatState`
//! ai_chat::show_ai_chat_panel(ctx, &mut self.chat);
//! // or, inside an existing panel/container:
//! ai_chat::show_ai_chat(ui, &mut self.chat);
//! ```
//!
//! This module depends only on `eframe::egui` and avoids version-specific
//! APIs (the crate targets egui 0.29; see `Cargo.toml`).

use egui::{Context, RichText, Ui};

/// Default provider id, mirroring the web AI connection store
/// (`provider: "openai"` in `apps/web/src/stores/ai-connection-store.ts`).
pub const DEFAULT_PROVIDER: &str = "openai";

/// Default model id for [`DEFAULT_PROVIDER`], mirroring
/// `OPENAI_DEFAULT_MODEL` in `apps/web/src/services/ai-models.ts`.
pub const DEFAULT_MODEL: &str = "gpt-4o";

/// Assistant placeholder appended by [`ChatState::send`] when a key is
/// set. Kept verbatim (no trailing punctuation) so the not-yet-wired
/// state is unambiguous in tests and in the UI.
pub const NOT_WIRED_MESSAGE: &str = "native AI execution not wired yet";

/// Local error appended by [`ChatState::send`] when no API key is set.
/// This is generated on-device; nothing is sent over the network.
pub const MISSING_API_KEY_MESSAGE: &str =
    "No API key is set for the selected provider/model, so nothing was sent. \
     Set an API key in the AI connection settings, then try again.";

// ---------------------------------------------------------------------------
// Starter prompts (web parity)
// ---------------------------------------------------------------------------

/// One starter/suggestion chip: the native mirror of a web
/// `StarterPrompt` (`id` + `text`). The web `uses` tool list is not
/// carried over: the native editor has no chat tool catalog yet, and
/// listing tools here would imply execution that does not exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StarterPrompt {
    /// Stable chip id, e.g. `"highlight"`.
    pub id: &'static str,
    /// Prompt text shown on the chip and filled into the draft.
    pub text: &'static str,
}

/// Suggestion chips, in display order. Mirrors `CHAT_STARTER_PROMPTS` in
/// `apps/web/src/components/onboarding/ai/starter-prompts.ts` exactly
/// (ids and texts): the three onboarding prompts plus the read-only
/// "list the timeline" prompt. Every text is something the *web* chat
/// catalog can do; natively they only fill the draft for now.
pub const CHAT_STARTER_PROMPTS: &[StarterPrompt] = &[
    StarterPrompt {
        id: "highlight",
        text: "Cut these into a 30-second highlight with a title and smooth transitions",
    },
    StarterPrompt {
        id: "vertical-title",
        text: "Make a 9:16 version with a title card",
    },
    StarterPrompt {
        id: "audio-fades",
        text: "Even out the volume and add fade in and out",
    },
    StarterPrompt {
        id: "list-timeline",
        text: "List everything currently on my timeline",
    },
];

/// The chip texts in display order (the strings filled into the draft).
pub fn suggestion_texts() -> Vec<&'static str> {
    CHAT_STARTER_PROMPTS.iter().map(|chip| chip.text).collect()
}

// ---------------------------------------------------------------------------
// Conversation model
// ---------------------------------------------------------------------------

/// Who produced a [`ChatMsg`]. `Error` is for local, on-device messages
/// (currently only the missing-API-key notice) — never model output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChatRole {
    User,
    Assistant,
    Error,
}

impl ChatRole {
    /// Stable machine label: `"user"`, `"assistant"`, or `"error"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Error => "error",
        }
    }

    /// Human label shown in the panel: `"You"`, `"Assistant"`, `"Error"`.
    pub fn label(self) -> &'static str {
        match self {
            Self::User => "You",
            Self::Assistant => "Assistant",
            Self::Error => "Error",
        }
    }

    pub fn is_user(self) -> bool {
        matches!(self, Self::User)
    }

    pub fn is_assistant(self) -> bool {
        matches!(self, Self::Assistant)
    }

    pub fn is_error(self) -> bool {
        matches!(self, Self::Error)
    }
}

/// One line of the conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMsg {
    pub role: ChatRole,
    pub text: String,
}

impl ChatMsg {
    pub fn new(role: ChatRole, text: impl Into<String>) -> Self {
        Self {
            role,
            text: text.into(),
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::new(ChatRole::User, text)
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self::new(ChatRole::Assistant, text)
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self::new(ChatRole::Error, text)
    }

    pub fn is_user(&self) -> bool {
        self.role.is_user()
    }

    pub fn is_assistant(&self) -> bool {
        self.role.is_assistant()
    }

    pub fn is_error(&self) -> bool {
        self.role.is_error()
    }
}

// ---------------------------------------------------------------------------
// Chat state (pure logic)
// ---------------------------------------------------------------------------

/// State owned by the AI chat panel.
///
/// `provider`/`model` are display/connection identifiers (defaults
/// mirror the web store: `"openai"` / `"gpt-4o"`); `api_key_set` is
/// whether an API key is configured for them. The key itself is never
/// stored here — only the boolean — and nothing in this module performs
/// network I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatState {
    /// Conversation, oldest first.
    pub messages: Vec<ChatMsg>,
    /// Composer draft (typed text, or a chip's text after a chip click).
    pub draft: String,
    /// Selected provider id, e.g. `"openai"`.
    pub provider: String,
    /// Selected model id, e.g. `"gpt-4o"`.
    pub model: String,
    /// Whether an API key is configured for `provider`/`model`.
    pub api_key_set: bool,
}

impl Default for ChatState {
    /// Empty conversation/draft, `openai` / `gpt-4o`, no API key set.
    fn default() -> Self {
        Self {
            messages: Vec::new(),
            draft: String::new(),
            provider: DEFAULT_PROVIDER.to_string(),
            model: DEFAULT_MODEL.to_string(),
            api_key_set: false,
        }
    }
}

impl ChatState {
    /// Empty conversation with the default connection (see
    /// [`ChatState::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Empty conversation for an explicit connection. `provider` and
    /// `model` are stored verbatim.
    pub fn with_connection(provider: &str, model: &str, api_key_set: bool) -> Self {
        Self {
            provider: provider.to_string(),
            model: model.to_string(),
            api_key_set,
            ..Self::default()
        }
    }

    /// `"provider · model"` label for the panel header, degrading to
    /// whichever part is non-blank, or `"No model connected"` when both
    /// are blank. (Selection only — key status is shown separately.)
    pub fn provider_model_label(&self) -> String {
        let provider = self.provider.trim();
        let model = self.model.trim();
        match (provider.is_empty(), model.is_empty()) {
            (false, false) => format!("{provider} · {model}"),
            (false, true) => provider.to_string(),
            (true, false) => model.to_string(),
            (true, true) => "No model connected".to_string(),
        }
    }

    /// Whether the draft can be sent, i.e. it has non-whitespace text.
    /// Intentionally *not* gated on `api_key_set`: with no key, sending
    /// still does something useful — it keeps the user turn and appends
    /// the local error explaining that nothing was sent.
    pub fn can_send(&self) -> bool {
        !self.draft.trim().is_empty()
    }

    /// Send the current draft. On a non-empty draft the draft is
    /// consumed (cleared) and a user turn plus the appropriate reply
    /// (local error, or the not-wired placeholder) is appended; returns
    /// `true`. On an empty/whitespace draft this is a no-op leaving the
    /// draft untouched; returns `false`.
    ///
    /// Pure state transition: no network, no model execution.
    pub fn send(&mut self) -> bool {
        if self.draft.trim().is_empty() {
            return false;
        }
        let text = std::mem::take(&mut self.draft);
        self.send_text(&text)
    }

    /// Send an explicit text (the core of [`ChatState::send`]). The
    /// text is trimmed; blank text is a no-op returning `false`. The
    /// draft is not touched. See [`ChatState::send`] for the two
    /// appended-turn outcomes.
    pub fn send_text(&mut self, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        self.messages.push(ChatMsg::user(text.to_string()));
        if self.api_key_set {
            self.messages.push(ChatMsg::assistant(NOT_WIRED_MESSAGE));
        } else {
            // Local only: no network call, and no fake assistant reply.
            self.messages.push(ChatMsg::error(MISSING_API_KEY_MESSAGE));
        }
        true
    }

    /// Fill the draft with chip `index` from [`CHAT_STARTER_PROMPTS`]
    /// (replacing any current draft; nothing is sent and no message is
    /// appended). Returns `false`, leaving the draft unchanged, when
    /// `index` is out of range.
    pub fn apply_suggestion(&mut self, index: usize) -> bool {
        match CHAT_STARTER_PROMPTS.get(index) {
            Some(chip) => self.apply_suggestion_text(chip.text),
            None => false,
        }
    }

    /// Fill the draft with `text` verbatim (replacing any current
    /// draft). Blank text is rejected (`false`, draft unchanged) so a
    /// chip can never stage an unsendable draft.
    pub fn apply_suggestion_text(&mut self, text: &str) -> bool {
        if text.trim().is_empty() {
            return false;
        }
        self.draft = text.to_string();
        true
    }

    /// Start a new conversation: clears `messages` and `draft`, keeping
    /// the connection selection (`provider`/`model`/`api_key_set`).
    pub fn new_chat(&mut self) {
        self.messages.clear();
        self.draft.clear();
    }

    /// The most recent message, if any.
    pub fn last_message(&self) -> Option<&ChatMsg> {
        self.messages.last()
    }

    /// Render the panel into `ui`; method form of [`show_ai_chat`].
    pub fn show(&mut self, ui: &mut Ui) {
        show_ai_chat(ui, self);
    }
}

// ---------------------------------------------------------------------------
// Panel UI
// ---------------------------------------------------------------------------

/// Render the AI chat panel into `ui`: header (provider/model + key
/// status), the scrolling conversation, the suggestion chips (clicking
/// one fills the draft), and the composer (single-line draft field,
/// Enter or the Send button submits via [`ChatState::send`]).
///
/// Clicks discovered while rendering are applied to `state` after the
/// widgets that produced them, so borrows never overlap.
pub fn show_ai_chat(ui: &mut Ui, state: &mut ChatState) {
    let mut clear_requested = false;
    let mut pending_fill: Option<String> = None;
    let mut send_requested = false;

    ui.horizontal(|ui| {
        ui.heading("Assistant");
        if !state.messages.is_empty() {
            if ui.button("New chat").clicked() {
                clear_requested = true;
            }
        }
    });
    ui.label(state.provider_model_label());
    if state.api_key_set {
        ui.label("API key set — native AI execution not wired yet.");
    } else {
        ui.label("No API key set — sending stays local (no network) until one is configured.");
    }
    ui.separator();

    // Cap the log at half the remaining height so the chips + composer
    // below always stay visible (the captions panel uses the same
    // bounded-ScrollArea pattern).
    let log_height = (ui.available_height() * 0.5).max(80.0);
    egui::ScrollArea::vertical()
        .max_height(log_height)
        .show(ui, |ui| {
            if state.messages.is_empty() {
                ui.label(RichText::new("Edit by chatting").strong());
                ui.label(
                    "Describe an edit in plain language. Native AI execution is not wired \
                     yet, so sending only records the message (and explains what is missing).",
                );
                ui.add_space(8.0);
            }
            for message in &state.messages {
                ui.label(RichText::new(message.role.label()).strong());
                ui.label(message.text.as_str());
                ui.add_space(6.0);
            }
        });

    ui.separator();
    ui.label(RichText::new("Suggestions").strong());
    for chip in CHAT_STARTER_PROMPTS {
        if ui.selectable_label(false, chip.text).clicked() {
            pending_fill = Some(chip.text.to_string());
        }
    }

    ui.separator();
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 76.0).max(80.0);
        let response = ui.add(
            egui::TextEdit::singleline(&mut state.draft)
                .hint_text("Describe an edit…")
                .desired_width(width),
        );
        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            send_requested = true;
        }
        if ui
            .add_enabled(state.can_send(), egui::Button::new("Send"))
            .clicked()
        {
            send_requested = true;
        }
    });

    if clear_requested {
        state.new_chat();
    }
    if let Some(text) = pending_fill {
        state.apply_suggestion_text(&text);
    }
    if send_requested {
        state.send();
    }
}

/// Show the AI chat in a right-hand side panel (`"ai_chat_panel"`,
/// distinct from the inspector's `"inspector_panel"`).
pub fn show_ai_chat_panel(ctx: &Context, state: &mut ChatState) {
    egui::SidePanel::right("ai_chat_panel")
        .resizable(true)
        .default_width(300.0)
        .show(ctx, |ui| {
            show_ai_chat(ui, state);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured() -> ChatState {
        ChatState::with_connection("openai", "gpt-4o", true)
    }

    // -- defaults ---------------------------------------------------------

    #[test]
    fn defaults_are_empty_openai_gpt4o_without_key() {
        let state = ChatState::default();
        assert_eq!(state, ChatState::new());
        assert!(state.messages.is_empty());
        assert_eq!(state.draft, "");
        assert_eq!(state.provider, "openai");
        assert_eq!(state.provider, DEFAULT_PROVIDER);
        assert_eq!(state.model, "gpt-4o");
        assert_eq!(state.model, DEFAULT_MODEL);
        assert!(!state.api_key_set);
        assert!(!state.can_send());
        assert_eq!(state.last_message(), None);
        assert_eq!(state.provider_model_label(), "openai · gpt-4o");
    }

    #[test]
    fn provider_model_label_degrades_part_by_part() {
        assert_eq!(
            ChatState::with_connection("anthropic", "claude-sonnet-5-5", true)
                .provider_model_label(),
            "anthropic · claude-sonnet-5-5"
        );
        assert_eq!(
            ChatState::with_connection("openai", "  ", false).provider_model_label(),
            "openai"
        );
        assert_eq!(
            ChatState::with_connection("", "gpt-4o", false).provider_model_label(),
            "gpt-4o"
        );
        assert_eq!(
            ChatState::with_connection(" ", "", false).provider_model_label(),
            "No model connected"
        );
    }

    // -- send(): no API key ----------------------------------------------

    #[test]
    fn send_without_key_appends_local_error_and_no_assistant_reply() {
        let mut state = ChatState::new();
        state.draft = "Make it vertical".to_string();

        assert!(state.send());

        // Draft consumed; user turn kept; reply is the local error only.
        assert_eq!(state.draft, "");
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("Make it vertical"),
                ChatMsg::error(MISSING_API_KEY_MESSAGE),
            ]
        );
        let last = state.last_message().expect("error appended");
        assert!(last.is_error());
        assert_eq!(last.role, ChatRole::Error);
        assert!(last.text.contains("API key"), "error text: {}", last.text);
        assert!(
            state.messages.iter().all(|m| !m.is_assistant()),
            "no assistant reply may be faked without a key: {:?}",
            state.messages
        );
        assert!(
            state.messages.iter().all(|m| m.text != NOT_WIRED_MESSAGE),
            "not-wired placeholder must not appear without a key"
        );
    }

    // -- send(): API key set ----------------------------------------------

    #[test]
    fn send_with_key_appends_user_and_not_wired_placeholder() {
        let mut state = configured();
        state.draft = "Even out the volume".to_string();

        assert!(state.send());

        assert_eq!(state.draft, "");
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("Even out the volume"),
                ChatMsg::assistant("native AI execution not wired yet"),
            ]
        );
        assert_eq!(NOT_WIRED_MESSAGE, "native AI execution not wired yet");
        let last = state.last_message().expect("placeholder appended");
        assert!(last.is_assistant());
        assert_eq!(last.role.as_str(), "assistant");
        assert!(state.messages.iter().all(|m| !m.is_error()));
    }

    #[test]
    fn send_trims_the_user_text() {
        let mut state = configured();
        state.draft = "  add a title card  ".to_string();
        assert!(state.send());
        assert_eq!(state.messages[0], ChatMsg::user("add a title card"));
    }

    // -- send(): empty drafts and send_text -------------------------------

    #[test]
    fn send_with_blank_draft_is_a_noop() {
        for draft in ["", "   ", "\t\n"] {
            let mut state = configured();
            state.draft = draft.to_string();
            assert!(!state.can_send());
            assert!(!state.send(), "draft {draft:?} must not send");
            assert!(state.messages.is_empty());
            assert_eq!(state.draft, draft, "blank draft is left untouched");
        }
    }

    #[test]
    fn send_text_does_not_touch_the_draft_and_rejects_blank() {
        let mut state = configured();
        state.draft = "still typing".to_string();

        assert!(!state.send_text(""));
        assert!(!state.send_text("   "));
        assert!(state.messages.is_empty());
        assert_eq!(state.draft, "still typing");

        assert!(state.send_text("  explicit request "));
        assert_eq!(state.messages[0], ChatMsg::user("explicit request"));
        assert!(state.messages[1].is_assistant());
        assert_eq!(state.draft, "still typing", "send_text leaves draft alone");

        // ...and send() then sends the draft that was left alone.
        assert!(state.send());
        assert_eq!(state.messages[2], ChatMsg::user("still typing"));
        assert_eq!(state.draft, "");
    }

    #[test]
    fn sends_accumulate_and_the_key_gate_can_flip() {
        let mut state = configured();
        state.draft = "first".to_string();
        assert!(state.send());
        state.draft = "second".to_string();
        assert!(state.send());
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("first"),
                ChatMsg::assistant(NOT_WIRED_MESSAGE),
                ChatMsg::user("second"),
                ChatMsg::assistant(NOT_WIRED_MESSAGE),
            ]
        );

        // Losing the key switches later sends to the local-error path.
        state.api_key_set = false;
        state.draft = "third".to_string();
        assert!(state.send());
        assert_eq!(state.messages.len(), 6);
        assert_eq!(state.messages[4], ChatMsg::user("third"));
        assert_eq!(state.messages[5], ChatMsg::error(MISSING_API_KEY_MESSAGE));
    }

    // -- suggestion chips ---------------------------------------------------

    #[test]
    fn chips_match_the_web_chat_starter_prompts() {
        // CHAT_STARTER_PROMPTS in apps/web/.../onboarding/ai/starter-prompts.ts.
        let expected: [(&str, &str); 4] = [
            (
                "highlight",
                "Cut these into a 30-second highlight with a title and smooth transitions",
            ),
            ("vertical-title", "Make a 9:16 version with a title card"),
            ("audio-fades", "Even out the volume and add fade in and out"),
            ("list-timeline", "List everything currently on my timeline"),
        ];
        assert_eq!(CHAT_STARTER_PROMPTS.len(), expected.len());
        for (chip, &(id, text)) in CHAT_STARTER_PROMPTS.iter().zip(expected.iter()) {
            assert_eq!(chip.id, id);
            assert_eq!(chip.text, text);
        }
        assert_eq!(suggestion_texts(), expected.map(|(_, text)| text).to_vec());
        // Well-formed: non-blank and unique, so chips can't be confused.
        for (index, chip) in CHAT_STARTER_PROMPTS.iter().enumerate() {
            assert!(!chip.text.trim().is_empty(), "chip {index} text");
            assert!(
                CHAT_STARTER_PROMPTS.iter().skip(index + 1).all(|later| later.text != chip.text),
                "duplicate chip text at {index}"
            );
        }
    }

    #[test]
    fn chips_fill_the_draft_without_sending() {
        let mut state = configured();
        state.draft = "old draft".to_string();

        assert!(state.apply_suggestion(1));
        assert_eq!(state.draft, "Make a 9:16 version with a title card");
        assert!(state.messages.is_empty(), "a chip click must not send");

        assert!(state.apply_suggestion(3));
        assert_eq!(state.draft, "List everything currently on my timeline");

        assert!(state.apply_suggestion_text("custom suggestion"));
        assert_eq!(state.draft, "custom suggestion");
        assert!(state.messages.is_empty());
    }

    #[test]
    fn out_of_range_and_blank_suggestions_leave_the_draft() {
        let mut state = configured();
        state.draft = "keep me".to_string();

        assert!(!state.apply_suggestion(usize::MAX));
        assert!(!state.apply_suggestion(CHAT_STARTER_PROMPTS.len()));
        assert!(!state.apply_suggestion_text(""));
        assert!(!state.apply_suggestion_text("   "));
        assert_eq!(state.draft, "keep me");
        assert!(state.messages.is_empty());
    }

    #[test]
    fn chip_then_send_round_trip() {
        let mut state = configured();
        assert!(state.apply_suggestion(2));
        assert!(state.can_send());
        assert!(state.send());
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("Even out the volume and add fade in and out"),
                ChatMsg::assistant(NOT_WIRED_MESSAGE),
            ]
        );
        assert_eq!(state.draft, "");
    }

    // -- new_chat / roles -----------------------------------------------------

    #[test]
    fn new_chat_clears_conversation_but_keeps_connection() {
        let mut state = configured();
        state.draft = "hello".to_string();
        assert!(state.send());
        state.draft = "typing…".to_string();

        state.new_chat();

        assert!(state.messages.is_empty());
        assert_eq!(state.draft, "");
        assert_eq!(state.provider, "openai");
        assert_eq!(state.model, "gpt-4o");
        assert!(state.api_key_set);
        assert_eq!(state.last_message(), None);
    }

    #[test]
    fn role_labels_and_message_constructors() {
        assert_eq!(ChatRole::User.as_str(), "user");
        assert_eq!(ChatRole::Assistant.as_str(), "assistant");
        assert_eq!(ChatRole::Error.as_str(), "error");
        assert_eq!(ChatRole::User.label(), "You");
        assert_eq!(ChatRole::Assistant.label(), "Assistant");
        assert_eq!(ChatRole::Error.label(), "Error");
        assert!(ChatRole::User.is_user() && !ChatRole::User.is_error());

        assert_eq!(ChatMsg::user("u").role, ChatRole::User);
        assert_eq!(ChatMsg::assistant("a").role, ChatRole::Assistant);
        assert_eq!(ChatMsg::error("e").role, ChatRole::Error);
        assert_eq!(
            ChatMsg::new(ChatRole::User, "x".to_string()),
            ChatMsg::user("x")
        );
        assert!(ChatMsg::user("u").is_user());
        assert!(ChatMsg::assistant("a").is_assistant());
        assert!(ChatMsg::error("e").is_error());
    }

    // -- panel rendering ------------------------------------------------------

    #[test]
    fn rendering_does_not_mutate_state_without_clicks() {
        let ctx = Context::default();

        // Empty state with a typed draft: rendering alone changes nothing.
        let mut state = ChatState::new();
        state.draft = "not sent yet".to_string();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            show_ai_chat_panel(ctx, &mut state);
        });
        assert_eq!(state.draft, "not sent yet");
        assert!(state.messages.is_empty());

        // Populated conversation, key set: still a pure render.
        let mut state = configured();
        state.draft = "hello".to_string();
        assert!(state.send());
        let before = state.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            show_ai_chat_panel(ctx, &mut state);
            // The Ui-level entry point renders the same content.
            egui::CentralPanel::default().show(ctx, |ui| {
                show_ai_chat(ui, &mut state);
            });
        });
        assert_eq!(state, before);
    }
}
