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
//! Backend seam (additive): [`run_reply`] streams a reply from any
//! [`AiBackend`] into the state's messages — text chunks are buffered
//! and finalized as one assistant message on success; failures are
//! recorded as a local error message (mid-stream) or in the state's
//! `ai_error` field (before any text). [`send_with_backend`] is the
//! composed seam for the integrator who constructs a backend: it
//! applies a staged last-user edit or appends the trimmed user turn
//! itself (never [`ChatState::send`]'s placeholder/local-error reply),
//! clears the draft, then calls `run_reply` and propagates its
//! result. The panel's Send button and starter chips deliberately
//! keep [`ChatState::send`]'s local-error/not-wired-placeholder
//! path by default (no backend instance is stored in `ChatState`,
//! so the render fn cannot call either send seam itself): a host
//! app that owns a backend/worker opts into
//! [`ChatSendMode::Worker`] instead (see the panel-send seam
//! paragraph below) and drives the non-blocking form,
//! [`ChatSendWorker::spawn_send_from_state`], with a backend built
//! from the `ai_settings` provider/model/API-key settings — the
//! HTTP client/crate choice is the integrator's (this module has
//! none, performs no network I/O itself on the UI thread, and adds
//! no dependencies). [`NotWiredAiBackend`] is the honest placeholder
//! backend until then.
//!
//! Incremental application (additive): [`append_ai_chunk`] /
//! [`append_ai_chunks`] fold a single streamed [`AiChunk`] (or a slice
//! of them) directly into `messages` as each chunk arrives — text
//! merges into a trailing assistant message or opens a new one, a
//! [`AiChunk::ToolCall`] delta accumulates per tool index into a
//! `Running` tool card on its own assistant message,
//! [`AiChunk::Done`] flips `Running` tool cards to `Done`, and
//! [`AiChunk::Error`] appends a [`ChatRole::Error`] message — unlike
//! [`run_reply`]'s buffered finalize-or-replace-partial semantics.
//! See their docs for the exact rules (empty text is a `false` no-op).
//!
//! Non-blocking send (additive): [`ChatSendWorker`] +
//! [`spawn_backend_reply`] move the blocking
//! [`AiBackend::stream_reply`] call onto a thread named
//! `"openreel-ai-reply"` ([`AI_WORKER_THREAD_NAME`]) so the egui
//! thread never waits on the network. The worker collects text
//! chunks into one [`BackendReply`] using `run_reply`'s
//! terminal-chunk/error precedence; the UI thread calls
//! [`ChatSendWorker::poll`] (or [`poll_reply`]) each frame and
//! [`apply_reply`] folds the reply into `ChatState` with the same
//! surfacing as `run_reply` (assistant message on success;
//! `ai_error` when no text streamed; an [`ChatRole::Error`] message
//! replacing partial text otherwise). `ChatState` itself is never
//! sent to the worker: callers pass an owned history snapshot
//! (`Vec<ChatMsg>`, error rows excluded by the spawn fn). By
//! default the panel's Send button still uses the legacy path.
//!
//! Panel-send seam (additive, opt-in): [`ChatState::send_mode`]
//! defaults to [`ChatSendMode::LegacyStub`], keeping that legacy
//! behaviour byte-for-byte. A host app that owns a
//! [`ChatSendWorker`] sets [`ChatSendMode::Worker`] once (at
//! startup); panel Send/Save-edit/Enter then does *not* call
//! [`ChatState::send`] and does *not* append a message or consume
//! the draft — it only sets [`ChatState::send_requested`] (via
//! [`ChatState::request_worker_send`]), leaving `draft` and
//! `editing_last_user` intact. That split matches the landed
//! worker API exactly: the app drains the flag after rendering
//! ([`ChatState::take_send_requested`]), builds its backend on the
//! UI thread, and calls
//! [`ChatSendWorker::spawn_send_from_state`], which itself appends
//! the pending user turn (or applies the staged edit) from the
//! draft, clears it, and spawns. If backend construction fails (or
//! a reply is already pending, `Ok(false)`), the draft is still
//! there for the user to correct and resend. See the
//! [`show_ai_chat`] docs for the drain order.
//!
//! Manual/AI mode (additive, T1989; web parity T1705):
//! [`ChatState::mode`] is the user-facing [`ChatMode`] selection
//! shown as `"Manual"` | `"AI"` selectable labels in
//! [`show_ai_chat`]'s header row. It is distinct from the
//! [`ChatSendMode`] host wiring above: `ChatSendMode` routes panel
//! submits (legacy stub vs worker hand-off), while `ChatMode` is
//! the user's Manual/AI choice. The default is [`ChatMode::Ai`],
//! preserving current behaviour (with [`ChatSendMode::Worker`],
//! sends go to the backend). Send behaviour is UNCHANGED this
//! wave — this module records and renders the selection only; the
//! follow-up host-app wiring must read [`effective_chat_mode`]
//! and honour `Manual` as "no backend send" (the app must not
//! spawn/drain a backend send for a Manual turn), versus `Ai`
//! which keeps the existing Worker path. `new_chat` /
//! `clear_conversation` keep `mode`, like `send_mode`.
//!
//! Message ops (additive, pure state transitions): editing the last
//! user turn ([`edit_last_user_message`]) or regenerating its reply
//! ([`regenerate_last_reply`]) truncates the conversation at that
//! turn; [`truncate_chat_from`] is the generic keep-prefix-by-index
//! form (messages only, returns the removed count); and
//! [`clear_conversation`] reuses [`ChatState::new_chat`] to
//! start over while keeping the connection settings. Neither edit
//! nor regenerate calls a backend: the caller pairs them with
//! [`run_reply`] to stream the fresh reply (documented per op).
//!
//! Conversation export (additive, pure): [`export_conversation_markdown`]
//! serialises `messages` verbatim — including [`ChatRole::Error`]
//! messages, unlike [`run_reply`]'s history snapshot — and
//! [`export_conversation_plain`] renders the `Label: text` form. The
//! panel header's "Export MD" button copies the markdown form to the
//! clipboard (`ui.ctx().copy_text`, as in the captions panel); the
//! export functions themselves perform no I/O.
//!
//! [`export_chat_markdown`] / [`export_chat_text`] are a second,
//! additive export pair (`# AI Chat` header, `## You` headings via
//! [`ChatRole::label`]) that — unlike the conversation pair above —
//! renders any [`ToolCallCard`] as a `## Tool: {name} ({status})`
//! heading with its args-summary line, so a tool-card-only message
//! with empty text is still represented. Both are pure (no I/O).
//!
//! Tool-call cards (additive, partial): a [`ChatMsg`] may carry an
//! optional [`ToolCallCard`] in its `tool_card` field (`None` for
//! ordinary turns — every existing constructor leaves it `None`, and
//! [`ChatMsg::with_tool_card`] attaches one). [`record_tool_call`]
//! attaches/replaces the card on the message at a given index, so a
//! status update (pending → running → done/failed) re-records at the
//! same index. Because cards live on the messages, truncation ops
//! drop them with their messages and `new_chat` clears them all. In
//! the panel a card-bearing message renders a card row (tool name
//! bold, args summary small, status as a coloured label) instead of
//! its plain text bubble; role, text, export, and provider history
//! are unchanged. No tool execution lives here: a host/backend
//! records cards via `record_tool_call`, and [`append_ai_chunk`]
//! also creates/refreshes a `Running` card from streamed
//! [`AiChunk::ToolCall`] deltas.
//!
//! Per-message copy (additive): [`message_copy_text`] is the pure
//! copyable-text seam for one message — verbatim text for user /
//! assistant turns, the single-line `Tool: {name} ({status}): ...`
//! form (tool name + args summary, plus the message text when
//! present) for a tool-card message, and `None` (no button) for
//! blank text/cards and for error turns without a card. The panel
//! header row of every copyable message carries a small `"Copy"`
//! button (tooltip `"Copy message"`) that copies that text via
//! `ui.ctx().copy_text` on click; a clickless render mutates
//! nothing.
//!
//! This module depends only on `eframe::egui` (plus `std`) and avoids
//! version-specific APIs (the crate targets egui 0.29; see
//! `Cargo.toml`).

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{Color32, Context, RichText, Ui};

use crate::ai_http::HttpAiBackend;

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
    /// Optional tool-call card attached to this message (partial
    /// 3.13.5): `None` for ordinary turns — every constructor below
    /// leaves it `None`. Attach/replace one with
    /// [`ChatMsg::with_tool_card`] or [`record_tool_call`]; the panel
    /// renders a card row instead of the plain text bubble when set.
    pub tool_card: Option<ToolCallCard>,
}

impl ChatMsg {
    pub fn new(role: ChatRole, text: impl Into<String>) -> Self {
        Self {
            role,
            text: text.into(),
            tool_card: None,
        }
    }

    /// Attach (or replace) a [`ToolCallCard`] on this message,
    /// builder-style. Role and text are unchanged.
    pub fn with_tool_card(mut self, card: ToolCallCard) -> Self {
        self.tool_card = Some(card);
        self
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

    /// Whether this message carries a [`ToolCallCard`].
    pub fn is_tool_call(&self) -> bool {
        self.tool_card.is_some()
    }
}

/// Lifecycle status of one tool call shown on a [`ToolCallCard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ToolCallStatus {
    /// Recorded, not started yet (the default).
    #[default]
    Pending,
    /// Currently executing.
    Running,
    /// Finished successfully.
    Done,
    /// Finished with a failure.
    Failed,
}

impl ToolCallStatus {
    /// Stable machine label: `"pending"`, `"running"`, `"done"`, or
    /// `"failed"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    /// Human label shown on the card: `"Pending"`, `"Running"`,
    /// `"Done"`, or `"Failed"`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Running => "Running",
            Self::Done => "Done",
            Self::Failed => "Failed",
        }
    }

    /// Colour of the status label on the rendered card row.
    pub fn color(self) -> Color32 {
        match self {
            Self::Pending => Color32::from_rgb(140, 140, 140),
            Self::Running => Color32::from_rgb(80, 140, 220),
            Self::Done => Color32::from_rgb(62, 160, 84),
            Self::Failed => Color32::RED,
        }
    }
}

/// Display card for one tool call (partial 3.13.5): the tool `name`,
/// a short `args_summary` (never raw/secret arguments), and the
/// call's current `status`. Pure display data — recording one via
/// [`record_tool_call`] does not execute anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallCard {
    /// Tool name, e.g. `"apply_vertical_crop"` (shown bold).
    pub name: String,
    /// Short summary of the call arguments (shown small); may be
    /// empty when there is nothing useful to summarise.
    pub args_summary: String,
    /// Current lifecycle status (shown as a coloured label).
    pub status: ToolCallStatus,
}

impl ToolCallCard {
    pub fn new(
        name: impl Into<String>,
        args_summary: impl Into<String>,
        status: ToolCallStatus,
    ) -> Self {
        Self {
            name: name.into(),
            args_summary: args_summary.into(),
            status,
        }
    }

    /// Same card with a new `status` (builder-style, for the
    /// pending → running → done/failed progression at one index).
    pub fn with_status(mut self, status: ToolCallStatus) -> Self {
        self.status = status;
        self
    }
}

/// The [`ToolCallCard`] attached to `msg`, if any.
pub fn tool_card_for_message(msg: &ChatMsg) -> Option<&ToolCallCard> {
    msg.tool_card.as_ref()
}

/// Single-line rendering of a tool-card message:
/// `"Tool: {name} ({status})"` (status via
/// [`ToolCallStatus::label`]), followed by `": "` and the non-empty
/// parts among the card's `args_summary` and `msg_text`, joined with
/// `" — "`; with neither part it is just the `Tool:` prefix. Shared
/// by [`export_chat_text`] (which appends the terminating newline)
/// and [`message_copy_text`] so the two formats cannot drift.
fn tool_card_single_line(card: &ToolCallCard, msg_text: &str) -> String {
    let mut out = format!("Tool: {} ({})", card.name, card.status.label());
    let mut parts: Vec<&str> = Vec::new();
    if !card.args_summary.is_empty() {
        parts.push(card.args_summary.as_str());
    }
    if !msg_text.is_empty() {
        parts.push(msg_text);
    }
    if !parts.is_empty() {
        out.push_str(&format!(": {}", parts.join(" — ")));
    }
    out
}

/// Text to put on the clipboard for `msg`'s per-message `"Copy"`
/// button, or `None` when there is nothing worth copying (the panel
/// then renders no button for that message). Pure: never mutates
/// `msg` and performs no I/O — the clipboard write itself is the
/// caller's (`ui.ctx().copy_text`, as in the panel header's
/// `"Export MD"` button).
///
/// - A message carrying a [`ToolCallCard`] copies as the
///   single-line `tool_card_single_line` form — tool name, status,
///   and args summary (plus the message text when present) —
///   regardless of role, since the card is the message's content;
///   the panel renders the card instead of the text bubble, so the
///   copy includes both. `None` only when the card name, args
///   summary, and message text are all blank/whitespace.
/// - Otherwise user and assistant turns copy their text verbatim
///   (no trimming or escaping) when it has non-whitespace content;
///   empty/whitespace-only text is `None`.
/// - Error turns without a card are `None`: per-message copy is for
///   the user's own prompts and the assistant's replies (the
///   whole-conversation `"Export MD"` export still includes error
///   messages, verbatim).
pub fn message_copy_text(msg: &ChatMsg) -> Option<String> {
    if let Some(card) = tool_card_for_message(msg) {
        if card.name.trim().is_empty()
            && card.args_summary.trim().is_empty()
            && msg.text.trim().is_empty()
        {
            return None;
        }
        return Some(tool_card_single_line(card, &msg.text));
    }
    if !msg.is_user() && !msg.is_assistant() {
        return None;
    }
    if msg.text.trim().is_empty() {
        None
    } else {
        Some(msg.text.clone())
    }
}

/// Attach (or replace) the [`ToolCallCard`] on
/// `state.messages[msg_index]`: re-recording at the same index is
/// how a status progression is applied. Returns `false` — changing
/// nothing — when `msg_index` is out of range. Pure state
/// transition: executes no tool and touches no other message.
/// Cards live on the messages, so truncation ops
/// ([`edit_last_user_message`]/[`regenerate_last_reply`]) drop a
/// card together with its message.
pub fn record_tool_call(
    state: &mut ChatState,
    msg_index: usize,
    card: ToolCallCard,
) -> bool {
    match state.messages.get_mut(msg_index) {
        Some(message) => {
            message.tool_card = Some(card);
            true
        }
        None => false,
    }
}

/// The backend-seam name for [`ChatState`] (same type, not a wrapper):
/// [`run_reply`] is specced against `AiChatState`, the panel against
/// `ChatState`.
pub type AiChatState = ChatState;

// ---------------------------------------------------------------------------
// Chat state (pure logic)
// ---------------------------------------------------------------------------

/// How [`show_ai_chat`]'s Send/Save-edit/Enter submits the composer
/// draft. Set once by the host app that owns a [`ChatSendWorker`];
/// the panel itself has no backend/worker and never constructs one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChatSendMode {
    /// Legacy stub (default): panel submits via [`ChatState::send`]
    /// (or the edit-only path while `editing_last_user`), appending
    /// the not-wired placeholder or the missing-key local error and
    /// consuming the draft — exactly the pre-seam behaviour.
    #[default]
    LegacyStub,
    /// Worker hand-off: panel Send/Save-edit/Enter appends nothing
    /// and consumes nothing; it only sets
    /// [`ChatState::send_requested`] (see
    /// [`ChatState::request_worker_send`]), leaving `draft` and
    /// `editing_last_user` untouched for the host app to drain and
    /// pass to [`ChatSendWorker::spawn_send_from_state`], which
    /// owns appending the pending user turn (or applying the
    /// staged edit) from the draft.
    Worker,
}

impl ChatSendMode {
    /// Whether panel submits hand off to the host app's worker.
    pub fn is_worker(self) -> bool {
        matches!(self, Self::Worker)
    }

    /// Whether panel submits use the legacy [`ChatState::send`] stub.
    pub fn is_legacy_stub(self) -> bool {
        matches!(self, Self::LegacyStub)
    }
}

/// User-facing chat mode: the web Manual/AI toggle (T1705), shown
/// natively as `"Manual"` | `"AI"` selectable labels in
/// [`show_ai_chat`]'s header (T1989).
///
/// This is distinct from [`ChatSendMode`]: `ChatSendMode` is host
/// wiring that routes panel submits (legacy stub vs [`ChatSendWorker`]
/// hand-off, set unconditionally by the host app), while `ChatMode`
/// is the user's Manual/AI selection held on [`ChatState::mode`].
/// [`ChatMode::Ai`] is the documented default — it preserves the
/// current behaviour (with [`ChatSendMode::Worker`], sends go to
/// the backend).
///
/// Send behaviour is UNCHANGED this wave: neither [`ChatState::send`]
/// nor the Worker hand-off consults `ChatMode` yet. The follow-up
/// host-app wiring must read [`effective_chat_mode`] and honour
/// [`ChatMode::Manual`] as "no backend send" (do not spawn/drain a
/// backend send for a Manual turn); [`ChatMode::Ai`] keeps the
/// existing Worker path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ChatMode {
    /// Manual mode: the user drives edits themselves; a host app
    /// honouring this mode must not send the turn to a backend.
    Manual,
    /// AI mode (default): turns may go to the backend (the current
    /// [`ChatSendMode::Worker`] behaviour).
    #[default]
    Ai,
}

impl ChatMode {
    /// Whether this is [`ChatMode::Manual`].
    pub fn is_manual(self) -> bool {
        matches!(self, Self::Manual)
    }

    /// Whether this is [`ChatMode::Ai`].
    pub fn is_ai(self) -> bool {
        matches!(self, Self::Ai)
    }

    /// Human label shown in the panel header: `"Manual"` or `"AI"`.
    /// Method form of [`chat_mode_label`].
    pub fn label(self) -> &'static str {
        chat_mode_label(self)
    }
}

/// Human label for a [`ChatMode`]: `"Manual"` or `"AI"` (the strings
/// rendered as selectable labels in [`show_ai_chat`]'s header).
pub fn chat_mode_label(mode: ChatMode) -> &'static str {
    match mode {
        ChatMode::Manual => "Manual",
        ChatMode::Ai => "AI",
    }
}

/// The [`ChatMode`] a host app must honour for `state`'s next send:
/// simply [`ChatState::mode`], exposed so the (follow-up) host
/// wiring reads the user-facing selection through one seam rather
/// than the field directly. [`ChatMode::Manual`] means "no backend
/// send"; [`ChatMode::Ai`] (the default) means the existing
/// backend/Worker path. Pure: never mutates `state`, and panel
/// send behaviour does not consult it yet this wave.
pub fn effective_chat_mode(state: &ChatState) -> ChatMode {
    state.mode
}

/// State owned by the AI chat panel.
///
/// `provider`/`model` are display/connection identifiers (defaults
/// mirror the web store: `"openai"` / `"gpt-4o"`); `api_key_set` is
/// whether an API key is configured for them. The key itself is never
/// stored here — only the boolean — and nothing in this module performs
/// network I/O. `ai_error` holds the last [`run_reply`] failure's
/// display text when the failure happened before any reply text had
/// streamed (the panel state's error slot, mirroring transcript's
/// `transcribe_error`); it is `None` when the last attempt succeeded
/// or none was made. `send_mode`/`send_requested` are the additive
/// panel-send seam (see [`ChatSendMode`]): the default
/// [`ChatSendMode::LegacyStub`] makes [`show_ai_chat`]'s Send behave
/// exactly as before the seam existed. `mode` is the additive
/// user-facing Manual/AI selection (see [`ChatMode`]): it defaults
/// to [`ChatMode::Ai`] and, this wave, changes no send behaviour.
/// `tool_accumulators`/`tool_message_indices` hold the per-tool-index
/// streamed-call accumulation for [`append_ai_chunk`]'s
/// [`AiChunk::ToolCall`] arm (see their fields).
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
    /// Last [`run_reply`] failure (display text), when the failure
    /// happened before any reply text had streamed — mid-stream
    /// failures are recorded as a [`ChatRole::Error`] message instead.
    /// `None` when the last attempt succeeded or none was made.
    pub ai_error: Option<String>,
    /// Panel staging flag: `true` while the composer `draft` holds an
    /// in-progress edit of the last user message (set by the panel's
    /// Edit button; the panel's Send then applies
    /// `edit_last_user_message` instead of appending a new turn).
    /// A successful `edit_last_user_message`, `new_chat`, and
    /// `clear_conversation` clear it; `regenerate_last_reply` leaves
    /// it (the last user text it stages is unchanged).
    pub editing_last_user: bool,
    /// Panel-send routing (see [`ChatSendMode`]): defaults to
    /// [`ChatSendMode::LegacyStub`]; a host app owning a
    /// [`ChatSendWorker`] sets [`ChatSendMode::Worker`] once at
    /// startup. Not reset by `new_chat`/`clear_conversation` (it is
    /// host wiring, like the connection fields, not conversation).
    pub send_mode: ChatSendMode,
    /// Pending panel-send request for the host app, set only in
    /// [`ChatSendMode::Worker`] by [`ChatState::request_worker_send`]
    /// (the call [`show_ai_chat`] makes on Send/Save-edit/Enter).
    /// The host drains it after rendering with
    /// [`ChatState::take_send_requested`]; while it is set, `draft`
    /// and `editing_last_user` still hold the text the app must
    /// hand to [`ChatSendWorker::spawn_send_from_state`] — the
    /// panel deliberately appended nothing and consumed nothing.
    /// `new_chat`/`clear_conversation` clear it so a stale request
    /// cannot spawn into a fresh conversation.
    pub send_requested: bool,
    /// User-facing Manual/AI selection (see [`ChatMode`]), shown as
    /// `"Manual"` | `"AI"` selectable labels in [`show_ai_chat`]'s
    /// header and bound here. Defaults to [`ChatMode::Ai`] (current
    /// behaviour preserved: with [`ChatSendMode::Worker`] sends go
    /// to the backend). Not reset by `new_chat`/`clear_conversation`
    /// (like `send_mode`, it is a user/host preference, not
    /// conversation). Send behaviour is unchanged this wave: the
    /// follow-up host wiring must honour [`ChatMode::Manual`] as
    /// "no backend send" via [`effective_chat_mode`].
    pub mode: ChatMode,
    /// Streamed tool-call accumulation, keyed by the tool
    /// `index` in [`AiChunk::ToolCall`]: `(id, name, arguments)` —
    /// `id`/`name` are the latest non-`None` values seen for that
    /// index, `arguments` is every `arguments_fragment` appended
    /// in arrival order. Written only by [`append_ai_chunk`]'s
    /// `ToolCall` arm; entries are independent per index, so
    /// interleaved deltas never mix. Cleared by `new_chat` and
    /// pruned by the truncation ops with their messages.
    pub tool_accumulators: HashMap<u64, (Option<String>, Option<String>, String)>,
    /// Tool `index` → index into `messages` of the assistant
    /// message carrying that call's [`ToolCallCard`], recorded by
    /// [`append_ai_chunk`]'s `ToolCall` arm when the first delta
    /// for an index opens its message. Cleared by `new_chat` and
    /// pruned by the truncation ops with their messages.
    pub tool_message_indices: HashMap<u64, usize>,
}

impl Default for ChatState {
    /// Empty conversation/draft, `openai` / `gpt-4o`, no API key
    /// set, [`ChatMode::Ai`].
    fn default() -> Self {
        Self {
            messages: Vec::new(),
            draft: String::new(),
            provider: DEFAULT_PROVIDER.to_string(),
            model: DEFAULT_MODEL.to_string(),
            api_key_set: false,
            ai_error: None,
            editing_last_user: false,
            send_mode: ChatSendMode::LegacyStub,
            send_requested: false,
            mode: ChatMode::Ai,
            tool_accumulators: HashMap::new(),
            tool_message_indices: HashMap::new(),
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

    /// Method form of [`can_send_with_backend`]: whether the draft
    /// can be sent via [`send_with_backend`] (trimmed draft non-blank).
    pub fn can_send_with_backend(&self) -> bool {
        can_send_with_backend(self)
    }

    /// Method form of [`send_with_backend`] (see it for the
    /// blank-draft, staged-edit, and backend-error semantics). The
    /// panel's Send button deliberately does not call this yet — it
    /// has no backend instance to pass.
    pub fn send_with_backend(&mut self, backend: &dyn AiBackend) -> Result<(), AiError> {
        send_with_backend(self, backend)
    }

    /// Record a panel-send request for the host app (Worker mode
    /// only): sets [`ChatState::send_requested`] so the app can
    /// drain it after rendering and spawn via
    /// [`ChatSendWorker::spawn_send_from_state`]. This is the call
    /// [`show_ai_chat`] makes on Send/Save-edit/Enter in
    /// [`ChatSendMode::Worker`]; a host rendering its own composer
    /// may call it the same way.
    ///
    /// Semantics mirror [`ChatState::send`]'s gates without its
    /// appends: returns `false` — leaving `send_requested`, `draft`,
    /// and `editing_last_user` untouched — in
    /// [`ChatSendMode::LegacyStub`] or on a blank/whitespace draft
    /// (the Send button is already disabled then via
    /// [`ChatState::can_send`], but the Enter path is not). On
    /// `true` nothing else changes: no user turn, placeholder, or
    /// local-error message is appended, and the (possibly staged)
    /// draft is *not* consumed. Consuming the draft — appending
    /// the trimmed turn, or applying a staged edit via
    /// `editing_last_user` — is
    /// [`ChatSendWorker::spawn_send_from_state`]'s job (it re-reads
    /// `draft` itself), so a host-side backend-construction failure
    /// or an already-pending `Ok(false)` leaves the text in place
    /// for correction/retry. Repeated calls before a drain are
    /// idempotent: the flag is a single pending request, not a
    /// queue (the composer holds a single draft).
    pub fn request_worker_send(&mut self) -> bool {
        if self.send_mode != ChatSendMode::Worker || self.draft.trim().is_empty() {
            return false;
        }
        self.send_requested = true;
        true
    }

    /// Drain a pending panel-send request: returns the previous
    /// [`ChatState::send_requested`] value and clears it. Call once
    /// per frame after rendering [`show_ai_chat`] in
    /// [`ChatSendMode::Worker`]; on `true`, spawn (see
    /// [`ChatSendWorker::spawn_send_from_state`] — it re-checks
    /// pending/blank/staged-edit itself, so this method need not).
    /// Draining does not touch `draft`/`editing_last_user`: if the
    /// host then fails to construct a backend, the draft survives
    /// and the user can press Send again after fixing the cause.
    /// In [`ChatSendMode::LegacyStub`] this always returns `false`
    /// (the panel never sets the flag).
    pub fn take_send_requested(&mut self) -> bool {
        std::mem::take(&mut self.send_requested)
    }

    /// Method form of [`apply_reply`] (see it for the surfacing rules).
    pub fn apply_reply(&mut self, reply: BackendReply) {
        apply_reply(self, reply);
    }

    /// Method form of [`record_tool_call`] (see it for the
    /// attach/replace and out-of-range semantics).
    pub fn record_tool_call(&mut self, msg_index: usize, card: ToolCallCard) -> bool {
        record_tool_call(self, msg_index, card)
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

    /// Start a new conversation: clears `messages`, `draft`,
    /// `ai_error`, `editing_last_user`, any pending
    /// `send_requested`, and the streamed tool-call accumulation
    /// (`tool_accumulators`/`tool_message_indices`), keeping the
    /// connection selection (`provider`/`model`/`api_key_set`),
    /// `send_mode`, and `mode` (like `send_mode`, a user
    /// preference, not conversation).
    pub fn new_chat(&mut self) {
        self.messages.clear();
        self.draft.clear();
        self.ai_error = None;
        self.editing_last_user = false;
        self.send_requested = false;
        self.tool_accumulators.clear();
        self.tool_message_indices.clear();
    }

    /// Clear the conversation, keeping the connection settings.
    /// Method form of `clear_conversation`, which reuses
    /// [`ChatState::new_chat`] verbatim (no duplicated reset logic).
    pub fn clear_conversation(&mut self) {
        self.new_chat();
    }

    /// Method form of `edit_last_user_message` (see it for the
    /// truncation/regeneration semantics).
    pub fn edit_last_user_message(&mut self, new_text: &str) -> bool {
        edit_last_user_message(self, new_text)
    }

    /// Method form of `regenerate_last_reply` (see it for the
    /// truncation semantics and the required `run_reply` pairing).
    pub fn regenerate_last_reply(&mut self) -> bool {
        regenerate_last_reply(self)
    }

    /// Method form of `message_count_by_role`.
    pub fn message_count_by_role(&self) -> (usize, usize, usize) {
        message_count_by_role(self)
    }

    /// Method form of `export_conversation_markdown`.
    pub fn export_conversation_markdown(&self) -> String {
        export_conversation_markdown(self)
    }

    /// Method form of `export_conversation_plain`.
    pub fn export_conversation_plain(&self) -> String {
        export_conversation_plain(self)
    }

    /// Method form of `export_chat_markdown`.
    pub fn export_chat_markdown(&self) -> String {
        export_chat_markdown(self)
    }

    /// Method form of `export_chat_text`.
    pub fn export_chat_text(&self) -> String {
        export_chat_text(self)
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
// Message operations (pure state transitions; no backend calls)
// ---------------------------------------------------------------------------

/// Replace the last [`ChatRole::User`] message's text with
/// `new_text` (trimmed) and remove every message after it.
///
/// Regeneration semantics: replies that followed the old text —
/// assistant or error messages generated in response to it — are
/// discarded with the tail rather than left orphaned after the
/// edited turn, so the conversation ends at the edited user turn.
/// This calls no backend and appends no new reply: pair it with
/// [`run_reply`] to generate the fresh reply (the caller owns the
/// [`AiBackend`]), e.g.:
///
/// ```ignore
/// if edit_last_user_message(&mut state, "revised ask") {
///     let _ = run_reply(&mut state, &backend);
/// }
/// ```
///
/// On success `ai_error` and the panel's `editing_last_user`
/// staging flag are cleared (a staged edit is now stale); `draft`
/// is deliberately left untouched. Blank `new_text`, or a
/// conversation with no user message, returns `false` and changes
/// nothing (including `ai_error`/`editing_last_user`).
pub fn edit_last_user_message(state: &mut ChatState, new_text: &str) -> bool {
    let trimmed = new_text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let index = match state.messages.iter().rposition(|m| m.is_user()) {
        Some(index) => index,
        None => return false,
    };
    state.messages[index].text = trimmed.to_string();
    state.messages.truncate(index + 1);
    prune_tool_call_state(state, index + 1);
    state.ai_error = None;
    state.editing_last_user = false;
    true
}

/// Discard everything after the last [`ChatRole::User`] message,
/// keeping that user turn (and all earlier history) intact.
///
/// By construction the removed tail can only contain
/// [`ChatRole::Assistant`]/[`ChatRole::Error`] messages — the
/// replies (successful or mid-stream-failed) to the last user
/// turn — so this drops the reply/replies a regeneration should
/// replace while preserving the prompt it regenerates from.
///
/// This does **not** call a backend and appends nothing: it only
/// prepares the state. The caller must pair it with [`run_reply`]
/// to stream the fresh reply:
///
/// ```ignore
/// if regenerate_last_reply(&mut state) {
///     let _ = run_reply(&mut state, &backend);
/// }
/// ```
///
/// Returns `false` (changing nothing) when there is no user
/// message. Returns `true` whenever a user message exists — even
/// when it is already last and nothing is removed (idempotent, so
/// the caller can still run its reply). On success `ai_error` is
/// cleared (it described the discarded reply; `run_reply` also
/// clears it when the new attempt starts); `draft` and
/// `editing_last_user` are left untouched, since the last user
/// text they refer to is unchanged.
pub fn regenerate_last_reply(state: &mut ChatState) -> bool {
    let index = match state.messages.iter().rposition(|m| m.is_user()) {
        Some(index) => index,
        None => return false,
    };
    state.messages.truncate(index + 1);
    prune_tool_call_state(state, index + 1);
    state.ai_error = None;
    true
}

/// Clear the whole conversation. Reuse of [`ChatState::new_chat`]:
/// clears `messages`, `draft`, `ai_error`, `editing_last_user`,
/// and any pending `send_requested` while preserving the
/// non-message connection fields (`provider`/`model`/`api_key_set`),
/// `send_mode`, and `mode` verbatim — there is no second reset
/// implementation to drift from `new_chat`.
pub fn clear_conversation(state: &mut ChatState) {
    state.new_chat();
}

/// Drop streamed tool-call accumulation whose message sits at or
/// beyond `keep` (called by every truncation op right after it
/// truncates `messages`): `tool_message_indices` entries into the
/// removed tail are dropped together with their `tool_accumulators`
/// entries, so a later [`AiChunk::ToolCall`] for the same tool index
/// starts fresh instead of refreshing a stale message. Accumulators
/// with no mapping (host-seeded via the pub fields) are left alone.
fn prune_tool_call_state(state: &mut ChatState, keep: usize) {
    let mut removed = Vec::new();
    state.tool_message_indices.retain(|index, message_index| {
        if *message_index < keep {
            true
        } else {
            removed.push(*index);
            false
        }
    });
    for index in removed {
        state.tool_accumulators.remove(&index);
    }
}

/// Drop every message from `index` onward, keeping
/// `messages[..min(index, len)]`, and return how many messages were
/// removed (additive, T2166). `index == 0` clears the whole
/// conversation; `index >= len` (including `usize::MAX`) is a no-op
/// returning `0`, so a stale cursor can never panic.
///
/// This is the generic index-based counterpart of the role-specific
/// truncations in [`edit_last_user_message`] and
/// [`regenerate_last_reply`], neither of which exposes a plain
/// keep-prefix-by-index operation.
///
/// Tool cards die with their messages: cards live on the messages
/// themselves (see the module docs), so truncating a message also
/// drops the [`ToolCallCard`] it carries — there is no separate card
/// store to clean up, and the per-index accumulation maps are pruned
/// to the surviving prefix.
///
/// Only `messages` is mutated, plus the `tool_message_indices` /
/// `tool_accumulators` entries pointing into the removed tail:
/// `draft`, `ai_error`, and every other field of `state` are left
/// untouched (unlike `new_chat` / `clear_conversation`, nothing is
/// cleared; unlike `edit_last_user_message` /
/// `regenerate_last_reply`, `ai_error` is not cleared either). Pure
/// state transition: no backend call and no I/O.
pub fn truncate_chat_from(state: &mut ChatState, index: usize) -> usize {
    let keep = index.min(state.messages.len());
    let removed = state.messages.len() - keep;
    state.messages.truncate(keep);
    prune_tool_call_state(state, keep);
    removed
}

/// The most recent message, if any. Free-function form of
/// [`ChatState::last_message`]; pure: never mutates `state`.
pub fn last_message(state: &ChatState) -> Option<&ChatMsg> {
    state.messages.last()
}

/// Text of the most recent [`ChatRole::Assistant`] message, if any.
/// Scans `state.messages` in reverse (newest first) for the first
/// message satisfying [`ChatMsg::is_assistant`]; `None` when the
/// conversation is empty or contains no assistant message (e.g.
/// user-only or error-only). Pure: never mutates `state`.
///
/// Selection is purely role-based: an assistant message counts
/// even when its text is empty or it carries a [`ToolCallCard`]
/// (see [`ChatMsg::with_tool_card`]) — tool-card presence never
/// disqualifies an assistant turn, and a later user/error turn
/// does not hide an earlier assistant reply.
pub fn last_assistant_text(state: &ChatState) -> Option<&str> {
    state
        .messages
        .iter()
        .rev()
        .find(|msg| msg.is_assistant())
        .map(|msg| msg.text.as_str())
}

/// Text of the most recent [`ChatRole::User`] message, if any.
/// Scans `state.messages` in reverse (newest first) for the first
/// message satisfying [`ChatMsg::is_user`]; `None` when the
/// conversation is empty or contains no user message (e.g.
/// assistant-only or error-only). Pure: never mutates `state`.
///
/// Selection is purely role-based: a user message counts even
/// when its text is empty or it carries a [`ToolCallCard`]
/// (see [`ChatMsg::with_tool_card`]) — tool-card presence never
/// disqualifies a user turn, and a later assistant/error turn
/// does not hide an earlier user message.
pub fn last_user_text(state: &ChatState) -> Option<&str> {
    state
        .messages
        .iter()
        .rev()
        .find(|msg| msg.is_user())
        .map(|msg| msg.text.as_str())
}

/// Text of the most recent [`ChatRole::Error`] message, if any.
/// Scans `state.messages` in reverse (newest first) for the first
/// message satisfying [`ChatMsg::is_error`]; `None` when the
/// conversation is empty or contains no error message (e.g.
/// user-only or assistant-only). Pure: never mutates `state`.
///
/// Selection is purely role-based: an error message counts even
/// when its text is empty or it carries a [`ToolCallCard`]
/// (see [`ChatMsg::with_tool_card`]) — tool-card presence never
/// disqualifies an error turn, and a later user/assistant turn
/// does not hide an earlier error message.
///
/// Only `messages` are scanned: the `ai_error` field is not a
/// message and is never consulted here, so a state whose only
/// error lives in `ai_error` still returns `None`.
pub fn last_error_text(state: &ChatState) -> Option<&str> {
    state
        .messages
        .iter()
        .rev()
        .find(|msg| msg.is_error())
        .map(|msg| msg.text.as_str())
}

/// Count messages by role as `(user, assistant, error)`, in that
/// order. Pure: never mutates `state`.
pub fn message_count_by_role(state: &ChatState) -> (usize, usize, usize) {
    let mut counts = (0usize, 0usize, 0usize);
    for message in &state.messages {
        match message.role {
            ChatRole::User => counts.0 += 1,
            ChatRole::Assistant => counts.1 += 1,
            ChatRole::Error => counts.2 += 1,
        }
    }
    counts
}

/// Count [`ChatRole::Error`] messages. Delegates to
/// [`message_count_by_role`]'s third element so there is no second
/// counting implementation to drift. Pure: never mutates `state`.
pub fn chat_error_count(state: &ChatState) -> usize {
    message_count_by_role(state).2
}

/// Count messages carrying a [`ToolCallCard`] (see
/// [`tool_card_for_message`]). Pure: never mutates `state`.
pub fn chat_tool_call_count(state: &ChatState) -> usize {
    state
        .messages
        .iter()
        .filter(|&msg| tool_card_for_message(msg).is_some())
        .count()
}

/// `(msg_index, card)` for every message carrying a [`ToolCallCard`],
/// in stored order; the card references borrow from `state`. Pure:
/// never mutates `state`.
pub fn chat_tool_calls<'a>(state: &'a ChatState) -> Vec<(usize, &'a ToolCallCard)> {
    state
        .messages
        .iter()
        .enumerate()
        .filter_map(|(index, msg)| tool_card_for_message(msg).map(|card| (index, card)))
        .collect()
}

/// The most recent [`ToolCallCard`] in the conversation, if any.
/// Scans `state.messages` in reverse (newest first) via
/// [`tool_card_for_message`] and returns the first card found; the
/// reference borrows from `state`. `None` when the conversation is
/// empty or no message carries a card. Pure: never mutates `state`.
///
/// Selection is purely card-based: a card counts regardless of its
/// message's role or text (including empty text), and a later
/// card-less turn does not hide an earlier tool call.
pub fn last_tool_call<'a>(state: &'a ChatState) -> Option<&'a ToolCallCard> {
    state
        .messages
        .iter()
        .rev()
        .find_map(|msg| tool_card_for_message(msg))
}

/// Index into `state.messages` of the most recent [`ToolCallCard`],
/// if any: the same reverse scan as [`last_tool_call`] (via
/// [`tool_card_for_message`]), returning the position instead of
/// the card — i.e. the index of the last entry of
/// [`chat_tool_calls`] when one exists. `None` when the
/// conversation is empty or no message carries a card. Pure:
/// never mutates `state`.
pub fn last_tool_call_index(state: &ChatState) -> Option<usize> {
    state
        .messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, msg)| tool_card_for_message(msg).map(|_| index))
}

/// Messages from `index` onward, as a borrowed sub-slice of
/// `state.messages`: `&state.messages[min(index, len)..]`, in stored
/// order (oldest first). This is the ONE canonical from-index helper
/// — deliberately no second alias.
/// `index == 0` yields all messages; `index >= len` (including
/// `usize::MAX`) yields an empty slice instead of panicking, so a
/// caller holding a stale cursor can poll safely. Pure: never
/// mutates `state`.
pub fn chat_messages_after<'a>(state: &'a ChatState, index: usize) -> &'a [ChatMsg] {
    &state.messages[index.min(state.messages.len())..]
}

/// The last `n` messages, as a borrowed sub-slice of `state.messages`
/// in stored order (oldest first within the slice). `n == 0` yields
/// an empty slice; `n >= len` yields all messages (the whole
/// conversation) instead of panicking. Pure: never mutates `state`.
pub fn chat_last_n_messages<'a>(state: &'a ChatState, n: usize) -> &'a [ChatMsg] {
    &state.messages[state.messages.len().saturating_sub(n)..]
}

// ---------------------------------------------------------------------------
// Conversation export (pure serialisation; no I/O)
// ---------------------------------------------------------------------------

/// Canonical role name for a markdown export heading: `"User"`,
/// `"Assistant"`, or `"Error"`.
///
/// This is deliberately a match rather than [`ChatRole::label`]: the
/// panel label for a user turn is `"You"`, while the markdown
/// transcript's headings use the canonical role names.
fn export_markdown_role_label(role: ChatRole) -> &'static str {
    match role {
        ChatRole::User => "User",
        ChatRole::Assistant => "Assistant",
        ChatRole::Error => "Error",
    }
}

/// Serialise the conversation as markdown.
///
/// Format (messages in stored order, oldest first):
///
/// - a `# AI Conversation` header line;
/// - per message, a `## {Role}` heading (`User` / `Assistant` /
///   `Error` — see `export_markdown_role_label`) followed by the
///   message body;
/// - blank lines between the header, headings, and bodies, and a
///   trailing newline at the end of the output.
///
/// An empty conversation is exactly `"# AI Conversation\n"`.
///
/// Body text is inserted **verbatim**: no trimming, escaping, or
/// markdown sanitisation. Text containing markdown characters (e.g.
/// `#`, `*`, `[`, backticks, `|`) therefore passes through unescaped
/// and will be interpreted as markdown by a renderer — that
/// passthrough is intentional (the export is a faithful transcript,
/// not a sanitised rendering; cf. the plain form, which is likewise
/// as-is). The terminating newline is appended after the verbatim
/// text, so a text that itself ends with `\n` yields an additional
/// blank line.
///
/// [`ChatRole::Error`] messages are included with their text under a
/// `## Error` heading: unlike [`run_reply`]'s history snapshot (which
/// excludes them from provider input), an export is a record for the
/// user, so local failures stay visible in it. Only `messages` are
/// exported — the `ai_error` field is not a message and is not
/// included. Pure: never mutates `state`.
pub fn export_conversation_markdown(state: &ChatState) -> String {
    let mut out = String::from("# AI Conversation\n");
    for message in &state.messages {
        out.push_str(&format!(
            "\n## {}\n\n{}\n",
            export_markdown_role_label(message.role),
            message.text
        ));
    }
    out
}

/// Serialise the conversation as plain text: one entry per message,
/// oldest first, as `"{Label}: {text}\n"` where `{Label}` is
/// [`ChatRole::label`] (`You` / `Assistant` / `Error`).
///
/// Text is inserted as-is (no trimming or escaping, so markdown
/// characters pass through literally) with only the terminating
/// `\n` appended after it. Newlines inside a message text are
/// preserved verbatim, so a multi-line message spans several
/// physical lines with the label prefix on its first line only;
/// there are no blank separator lines and no header. An empty
/// conversation is the empty string.
///
/// [`ChatRole::Error`] messages are included (`"Error: ..."`) for
/// the same reason as in [`export_conversation_markdown`]: the
/// export is the user's record of the conversation. Pure: never
/// mutates `state`.
pub fn export_conversation_plain(state: &ChatState) -> String {
    let mut out = String::new();
    for message in &state.messages {
        out.push_str(&format!("{}: {}\n", message.role.label(), message.text));
    }
    out
}

/// Serialise the conversation as markdown under a `# AI Chat` header.
///
/// This is a second, additive export pair alongside
/// [`export_conversation_markdown`] (different header and headings);
/// unlike that pair it renders tool cards (see below). Format
/// (messages in stored order, oldest first):
///
/// - a `# AI Chat` header line followed by a blank line — an empty
///   conversation is exactly `"# AI Chat\n\n"`;
/// - per message, a `## {Label}` heading using [`ChatRole::label`]
///   (`You` / `Assistant` / `Error`), a blank line, then the body
///   text verbatim;
/// - every message block is terminated by a blank line, so blocks
///   are blank-line separated (including a trailing blank line after
///   the last block).
///
/// A message carrying a [`ToolCallCard`] renders instead as
/// `## Tool: {name} ({status})` (status via
/// [`ToolCallStatus::label`]), followed by the card's `args_summary`
/// on its own line when non-empty, then — when the message text is
/// non-empty — a blank line and the text verbatim. A tool-card-only
/// message with empty text is therefore still included, represented
/// by its card heading (and args-summary line) alone; messages are
/// never skipped. [`ChatRole::Error`] messages are included under a
/// `## Error` heading, as in [`export_conversation_markdown`]. Body
/// text is inserted verbatim (no trimming or escaping). Pure: never
/// mutates `state` and performs no I/O.
pub fn export_chat_markdown(state: &ChatState) -> String {
    let mut out = String::from("# AI Chat\n\n");
    for message in &state.messages {
        if let Some(card) = tool_card_for_message(message) {
            out.push_str(&format!(
                "## Tool: {} ({})\n",
                card.name,
                card.status.label()
            ));
            if !card.args_summary.is_empty() {
                out.push_str(&format!("{}\n", card.args_summary));
            }
            if !message.text.is_empty() {
                out.push_str(&format!("\n{}\n", message.text));
            }
            out.push('\n');
        } else {
            out.push_str(&format!(
                "## {}\n\n{}\n\n",
                message.role.label(),
                message.text
            ));
        }
    }
    out
}

/// Serialise the conversation as plain text: one line per message,
/// oldest first, with no header. An empty conversation is the empty
/// string.
///
/// Ordinary messages render as `"{Label}: {text}\n"` where `{Label}`
/// is [`ChatRole::label`] (`You` / `Assistant` / `Error`), with the
/// text inserted as-is. A message carrying a [`ToolCallCard`]
/// renders instead as `"Tool: {name} ({status}): ..."` (status via
/// [`ToolCallStatus::label`]), followed by the non-empty parts among
/// the card's `args_summary` and the message text, joined with
/// `" — "`; with neither part it is just the `Tool:` prefix. Either
/// way a tool-card-only message with empty text keeps its line.
/// Pure: never mutates `state` and performs no I/O.
pub fn export_chat_text(state: &ChatState) -> String {
    let mut out = String::new();
    for message in &state.messages {
        if let Some(card) = tool_card_for_message(message) {
            out.push_str(&tool_card_single_line(card, &message.text));
            out.push('\n');
        } else {
            out.push_str(&format!("{}: {}\n", message.role.label(), message.text));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Backend seam (additive; the panel's Send path is unchanged until wired)
// ---------------------------------------------------------------------------

/// One streamed chunk from an [`AiBackend`]: reply text in arrival
/// order, an explicit successful end, a terminal backend error, or
/// one streamed tool-call delta ([`AiChunk::ToolCall`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiChunk {
    /// Reply text; successive chunks append in order.
    Text(String),
    /// Successful end of this reply.
    Done,
    /// Terminal failure reported as a chunk instead of (or before) a
    /// returned [`AiError`]; [`run_reply`] maps it to
    /// [`AiError::Transport`].
    Error(String),
    /// One streamed tool-call delta (producer side): `index`
    /// identifies the call within the reply (interleaved indices
    /// accumulate independently), `id`/`name` are carried on
    /// whichever delta(s) supply them (`None` thereafter), and
    /// `arguments_fragment` is appended verbatim to the call's
    /// accumulated arguments. [`append_ai_chunk`] folds these into
    /// a `Running` [`ToolCallCard`]; the buffered [`run_reply`] /
    /// worker collectors ignore them (text only).
    ToolCall {
        index: u64,
        id: Option<String>,
        name: Option<String>,
        arguments_fragment: String,
    },
}

/// Fold one streamed [`AiChunk`] into `state.messages` immediately,
/// returning whether the chunk was applied (acknowledged).
///
/// This is the incremental/live counterpart to [`run_reply`]'s
/// buffered collector: instead of buffering text until the stream
/// ends and finalizing one assistant message then, each chunk lands
/// in the conversation as it arrives. Per variant:
///
/// - [`AiChunk::Text`]: if the trailing message is an assistant
///   message ([`ChatMsg::is_assistant`]), the text is appended to it
///   in place (preserving any [`ToolCallCard`] it carries); otherwise
///   — the last message is a user or error turn, or there is none —
///   a new [`ChatMsg::assistant`] message is pushed. Merging is
///   unconditional, so the caller should only feed the chunks of the
///   in-flight reply while its (possibly just-opened) assistant
///   message is trailing. Text is appended verbatim (never trimmed):
///   whitespace-only text is a real streaming chunk (e.g. `" world"`),
///   but an *empty* string is a no-op returning `false` and changing
///   nothing.
/// - [`AiChunk::Done`]: a finalize returning `true`. Text has
///   already been appended incrementally, so there is nothing
///   buffered to flush and no message is created — `Done` alone
///   opens no empty assistant message (mirroring [`run_reply`]).
///   The one modification: every [`ToolCallCard`] still
///   [`ToolCallStatus::Running`] flips to [`ToolCallStatus::Done`]
///   (pending/done/failed cards are untouched). It still returns
///   `true` for the successful terminal chunk, so
///   [`append_ai_chunks`] counts it as applied.
/// - [`AiChunk::Error`]: pushes a [`ChatMsg::error`] message and
///   returns `true`, leaving any already-streamed partial assistant
///   text untouched (unlike [`run_reply`], which discards buffered
///   partial text in favour of the error). The stored text is
///   `AiError::Transport(message).to_string()` — the same mapping
///   [`run_reply`] applies to a terminal error chunk — so a blank
///   detail surfaces as the generic `"AI transport failed."` instead
///   of an empty error bubble.
///
/// - [`AiChunk::ToolCall`]: one streamed tool-call delta. The
///   per-index accumulator (`tool_accumulators[index]`) records
///   `id`/`name` when present (`Some`) and appends
///   `arguments_fragment`; the first delta for an index also pushes
///   a new assistant message carrying a [`ToolCallStatus::Running`]
///   [`ToolCallCard`] (display name: accumulated name, else id,
///   else `"tool"`; args summary: the accumulated fragment) and
///   records it in `tool_message_indices[index]`; later deltas
///   refresh that message's card in place via [`record_tool_call`]
///   (status stays `Running`). Always returns `true` — even an
///   empty fragment may carry `id`/`name`. Interleaved indices
///   accumulate independently.
///
/// No other state is touched (`draft`, `ai_error`, connection fields
/// all stay as they were) beyond the tool maps above and the `Done`
/// card flip. There is also no stream-closed tracking:
/// a chunk fed after `Done`/`Error` is applied by the same rules as
/// any other, so the caller owns stopping at the terminal chunk.
pub fn append_ai_chunk(state: &mut ChatState, chunk: &AiChunk) -> bool {
    match chunk {
        AiChunk::Text(text) => {
            if text.is_empty() {
                return false;
            }
            match state.messages.last_mut() {
                Some(last) if last.is_assistant() => last.text.push_str(text),
                _ => state.messages.push(ChatMsg::assistant(text.clone())),
            }
            true
        }
        AiChunk::Done => {
            for message in &mut state.messages {
                if let Some(card) = &mut message.tool_card {
                    if card.status == ToolCallStatus::Running {
                        card.status = ToolCallStatus::Done;
                    }
                }
            }
            true
        }
        AiChunk::ToolCall {
            index,
            id,
            name,
            arguments_fragment,
        } => {
            let (display_name, accumulated) = {
                let entry = state
                    .tool_accumulators
                    .entry(*index)
                    .or_insert_with(|| (None, None, String::new()));
                if id.is_some() {
                    entry.0 = id.clone();
                }
                if name.is_some() {
                    entry.1 = name.clone();
                }
                entry.2.push_str(arguments_fragment);
                let display_name = entry
                    .1
                    .clone()
                    .filter(|value| !value.is_empty())
                    .or_else(|| entry.0.clone().filter(|value| !value.is_empty()))
                    .unwrap_or_else(|| "tool".to_string());
                (display_name, entry.2.clone())
            };
            let card = ToolCallCard::new(display_name, accumulated, ToolCallStatus::Running);
            let mapped = state.tool_message_indices.get(index).copied();
            let existing = match mapped {
                Some(message_index)
                    if state
                        .messages
                        .get(message_index)
                        .map(|message| message.is_assistant())
                        .unwrap_or(false) =>
                {
                    Some(message_index)
                }
                _ => None,
            };
            match existing {
                Some(message_index) => {
                    record_tool_call(state, message_index, card);
                }
                None => {
                    state.messages.push(ChatMsg::assistant("").with_tool_card(card));
                    let message_index = state.messages.len() - 1;
                    state.tool_message_indices.insert(*index, message_index);
                }
            }
            true
        }
        AiChunk::Error(message) => {
            state.messages.push(ChatMsg::error(
                AiError::Transport(message.clone()).to_string(),
            ));
            true
        }
    }
}

/// Apply `chunks` to `state` in order via [`append_ai_chunk`],
/// returning how many were applied (returned `true`): every
/// non-empty [`AiChunk::Text`], every [`AiChunk::ToolCall`],
/// [`AiChunk::Done`], and [`AiChunk::Error`] counts; an empty
/// `Text("")` does not, and an
/// empty slice is `0` with nothing changed. See
/// [`append_ai_chunk`] for the per-chunk rules.
pub fn append_ai_chunks(state: &mut ChatState, chunks: &[AiChunk]) -> usize {
    let mut applied = 0usize;
    for chunk in chunks {
        if append_ai_chunk(state, chunk) {
            applied += 1;
        }
    }
    applied
}

/// Typed AI-backend failure. `code()` gives the stable machine code
/// for logging/UI branching; the wrapped string is the human-readable
/// detail (a generic fallback is shown when blank).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiError {
    /// No AI backend is wired yet (see [`NotWiredAiBackend`]); the
    /// message names the missing pieces.
    NotWired(String),
    /// The provider request/stream failed (transport, HTTP, decode,
    /// provider-reported error chunk, ...).
    Transport(String),
    /// The reply was cancelled before completing.
    Cancelled,
}

impl AiError {
    /// Stable machine code for logging/UI branching.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotWired(_) => "not-wired",
            Self::Transport(_) => "transport",
            Self::Cancelled => "cancelled",
        }
    }

    /// The wrapped detail message, as stored (may be blank; `Display`
    /// substitutes a generic fallback). `Cancelled` has no wrapped
    /// detail and returns its fixed message.
    pub fn message(&self) -> &str {
        match self {
            Self::NotWired(message) | Self::Transport(message) => message,
            Self::Cancelled => "AI reply cancelled.",
        }
    }
}

impl std::fmt::Display for AiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotWired(message) => {
                if message.trim().is_empty() {
                    write!(f, "{NOT_WIRED_AI_BACKEND_MESSAGE}")
                } else {
                    write!(f, "{message}")
                }
            }
            Self::Transport(message) => {
                if message.trim().is_empty() {
                    write!(f, "AI transport failed.")
                } else {
                    write!(f, "{message}")
                }
            }
            Self::Cancelled => write!(f, "AI reply cancelled."),
        }
    }
}

impl std::error::Error for AiError {}

/// Backend-agnostic streaming seam. Object-safe, so
/// `Box<dyn AiBackend>` (or `&dyn AiBackend`, as [`run_reply`] takes)
/// works. An implementation streams its reply text via `on_chunk`
/// ([`AiChunk::Text`] in order, then [`AiChunk::Done`] on success) and
/// returns `Ok(())`; on failure it reports the error honestly — either
/// as a terminal [`AiChunk::Error`], or by returning `Err` (preferred
/// for structured [`AiError`]s) — and never fabricates a reply.
///
/// The integrator's implementation owns the live connection: it is
/// built from the `ai_settings` provider settings (provider, model,
/// base URL, API key — the key itself lives behind the settings/
/// keychain hand-off, never in `AiSettings` or this module) and picks
/// its own HTTP client/crate; this module adds no dependency for it.
pub trait AiBackend: Send {
    /// Short backend name for display/logging, e.g. `"ai (not wired)"`.
    fn name(&self) -> &str;
    /// Stream one reply for `history` (oldest first; see [`run_reply`]
    /// for how the snapshot is built), invoking `on_chunk` with each
    /// chunk in arrival order.
    fn stream_reply(
        &self,
        history: &[ChatMsg],
        on_chunk: &mut dyn FnMut(AiChunk),
    ) -> Result<(), AiError>;
}

/// Honest placeholder message for the not-wired backend: names the
/// missing pieces (an HTTP client, and a backend handed the provider
/// settings from `ai_settings`) so the failure is actionable rather
/// than a dead end.
pub const NOT_WIRED_AI_BACKEND_MESSAGE: &str =
    "Native AI chat is not wired yet: no HTTP client is linked in the \
     native editor, and the provider settings from ai_settings \
     (provider, model, API key, base URL) have not been handed to a \
     backend, so nothing was sent and no api key was used.";

/// Placeholder backend used until a real (HTTP) backend is wired:
/// every attempt fails honestly with [`AiError::NotWired`] and emits
/// no chunks. Never pretends a reply was generated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct NotWiredAiBackend;

impl AiBackend for NotWiredAiBackend {
    fn name(&self) -> &str {
        "ai (not wired)"
    }

    fn stream_reply(
        &self,
        _history: &[ChatMsg],
        _on_chunk: &mut dyn FnMut(AiChunk),
    ) -> Result<(), AiError> {
        Err(AiError::NotWired(
            NOT_WIRED_AI_BACKEND_MESSAGE.to_string(),
        ))
    }
}

/// Stream one assistant reply into `state` through `backend`.
///
/// Additive seam: this does **not** append the user turn, consume
/// `state.draft`, or check `state.api_key_set` — the caller owns those
/// (see the module docs on wiring). In particular the panel's Send
/// button does not call this: in the default LegacyStub mode it
/// keeps [`ChatState::send`]'s placeholder/local-error behaviour,
/// and in Worker mode it only records `send_requested` for the
/// host app to spawn from.
///
/// Semantics:
///
/// - History: a snapshot is cloned from `state.messages` before
///   streaming, excluding [`ChatRole::Error`] messages — those are
///   local-only notices ([`ChatRole`]), never model output, so they
///   are not fed back to a provider (they stay in `state.messages`;
///   they are only excluded from the snapshot). User and assistant
///   messages are included oldest-first; the pending reply is not in
///   its own history.
/// - Success: [`AiChunk::Text`] chunks are buffered in arrival order
///   (the first text chunk conceptually opens the pending assistant
///   message) and finalized as a single
///   [`ChatMsg::assistant`] appended once the stream ends
///   successfully — on [`AiChunk::Done`] followed by `Ok`, or on a
///   plain `Ok` return. No text (e.g. `Done` alone) appends no
///   assistant message. Any stale `ai_error` is cleared.
///   [`AiChunk::ToolCall`] deltas are ignored by this buffered seam
///   (they carry no reply text and are not terminal; the live
///   [`append_ai_chunk`] seam is where they land).
/// - Failure: a terminal [`AiChunk::Error`] (mapped to
///   [`AiError::Transport`] when the backend then returns `Ok`) or a
///   returned `Err` (which takes precedence over any chunk) fails the
///   reply. If any text had already streamed, a
///   [`ChatMsg::error`] with the error's display text is appended in
///   place of the pending assistant message (the partial text is not
///   kept as an assistant reply) and `ai_error` stays `None`;
///   otherwise no message is appended and the display text is stored
///   in `state.ai_error`. Either way the typed error is returned.
/// - Chunks arriving after the first terminal chunk (`Done` or
///   `Error`) are ignored.
pub fn run_reply(state: &mut AiChatState, backend: &dyn AiBackend) -> Result<(), AiError> {
    // History snapshot (pre-stream; local error notices excluded).
    let history: Vec<ChatMsg> = state
        .messages
        .iter()
        .filter(|message| !message.is_error())
        .cloned()
        .collect();

    // Each attempt reports its own outcome; clear any stale error.
    state.ai_error = None;

    let mut buffered = String::new();
    let mut saw_text = false;
    let mut saw_terminal = false;
    let mut chunk_error: Option<String> = None;
    let mut collector = |chunk: AiChunk| {
        if saw_terminal {
            return;
        }
        match chunk {
            AiChunk::Text(text) => {
                saw_text = true;
                buffered.push_str(&text);
            }
            AiChunk::Done => {
                saw_terminal = true;
            }
            AiChunk::Error(message) => {
                saw_terminal = true;
                chunk_error = Some(message);
            }
            AiChunk::ToolCall { .. } => {
                // Buffered text seam: tool deltas carry no reply
                // text and are not terminal (the live
                // `append_ai_chunk` seam lands them as cards).
            }
        }
    };
    let stream_result = backend.stream_reply(&history, &mut collector);

    // A returned Err is authoritative; otherwise a terminal Error
    // chunk (if any) is the failure.
    let effective_error = match stream_result {
        Err(error) => Some(error),
        Ok(()) => chunk_error.map(AiError::Transport),
    };

    match effective_error {
        Some(error) => {
            let message = error.to_string();
            if saw_text {
                // Mark the pending assistant reply as an error.
                state.messages.push(ChatMsg::error(message));
            } else {
                state.ai_error = Some(message);
            }
            Err(error)
        }
        None => {
            if saw_text {
                // Finalize the pending assistant reply.
                state.messages.push(ChatMsg::assistant(buffered));
            }
            Ok(())
        }
    }
}

/// Whether `state` can be sent through [`send_with_backend`]: the
/// `draft` trimmed is non-empty. Deliberately the same predicate as
/// [`ChatState::can_send`] — not gated on `api_key_set` (the backend
/// the integrator hands in owns the connection; [`NotWiredAiBackend`]
/// fails honestly) nor on the `editing_last_user` staging flag.
/// Note a non-blank draft staged for editing a conversation with no
/// user message still satisfies this, while [`send_with_backend`]
/// then returns the "nothing to send" error.
pub fn can_send_with_backend(state: &ChatState) -> bool {
    !state.draft.trim().is_empty()
}

/// Append the pending user turn for a backend send (steps 1–3 of
/// [`send_with_backend`]): consume the trimmed draft as a new user
/// turn, or apply it as a staged edit of the last user turn. Shared
/// by the blocking seam and the non-blocking worker
/// ([`ChatSendWorker::spawn_send_from_state`]) so both append the
/// turn identically. On error nothing has changed (see
/// [`send_with_backend`] steps 1–2).
fn append_pending_user_turn(state: &mut ChatState) -> Result<(), AiError> {
    if state.draft.trim().is_empty() {
        return Err(AiError::Transport("empty message".to_string()));
    }
    if state.editing_last_user {
        let staged = state.draft.clone();
        if !edit_last_user_message(state, &staged) {
            return Err(AiError::Transport("nothing to send".to_string()));
        }
        state.draft.clear();
        state.editing_last_user = false;
    } else {
        // Only the user-append part of `send()`/`send_text()`
        // (trimmed turn, draft consumed) — no placeholder reply.
        let text = std::mem::take(&mut state.draft);
        state
            .messages
            .push(ChatMsg::user(text.trim().to_string()));
    }
    Ok(())
}

/// Send `state`'s draft through `backend` and stream its reply: the
/// composition the integrator uses once a real [`AiBackend`] is
/// constructed (e.g. from `ai_settings` in `app.rs`). Additive seam
/// only — the panel's Send button does **not** call this (no
/// backend instance is stored in [`ChatState`], so the render fn
/// cannot): in the default LegacyStub mode it keeps
/// [`ChatState::send`]'s placeholder/local-error path, and in
/// Worker mode it only records `send_requested` for the host app
/// to drive [`ChatSendWorker::spawn_send_from_state`] instead.
///
/// Steps, in order:
///
/// 1. Blank draft (empty/whitespace after trimming): returns
///    `Err(AiError::Transport("empty message"))` and changes nothing
///    — no message appended, `draft` (including a staged edit) and
///    the `editing_last_user` flag left untouched for correction,
///    and `backend` is not called.
/// 2. Staging (`state.editing_last_user`): applies
///    [`edit_last_user_message`] with the draft first, replacing the
///    last user turn and truncating its tail. Since the draft is
///    known non-blank here, that op can only refuse when there is no
///    user message to edit; then nothing is appended or changed and
///    `Err(AiError::Transport("nothing to send"))` is returned
///    (draft + staging flag preserved). On success the draft is
///    cleared and the staging flag cleared (the edit op already
///    clears the flag; re-asserted here).
/// 3. Otherwise appends the user turn exactly as the user-append
///    part of [`ChatState::send`]/[`ChatState::send_text`] does
///    (trimmed text, draft consumed) — but *without* their
///    placeholder or missing-key error reply, and without consulting
///    `api_key_set` (the backend owns the connection). This function
///    does not call `send()`.
/// 4. Calls [`run_reply`] and propagates its result, so a backend
///    failure before any text lands in `state.ai_error` (the user
///    turn — or edited turn — is kept and the draft stays cleared);
///    a mid-stream failure appends an error message instead (see
///    [`run_reply`]). Success appends the one assistant reply.
pub fn send_with_backend(state: &mut ChatState, backend: &dyn AiBackend) -> Result<(), AiError> {
    append_pending_user_turn(state)?;
    run_reply(state, backend)
}

// ---------------------------------------------------------------------------
// Non-blocking send orchestration (worker thread; panel Send unchanged)
// ---------------------------------------------------------------------------

/// Name of the worker thread spawned by [`spawn_backend_reply`].
pub const AI_WORKER_THREAD_NAME: &str = "openreel-ai-reply";

/// Error surfaced by [`poll_reply`] when the worker sender vanished
/// without delivering a reply (e.g. the thread could not be spawned).
pub const AI_WORKER_DISCONNECTED_MESSAGE: &str = "AI reply worker exited without a reply.";

/// Error reported instead of a reply when a backend panics on the
/// worker thread (caught, so a broken backend cannot take the
/// panel down).
pub const AI_BACKEND_PANICKED_MESSAGE: &str =
    "AI backend panicked before completing its reply.";

/// One completed worker reply: accumulated text plus, on failure,
/// the display text of the error (see [`apply_reply`] for how it is
/// surfaced). `text` is empty when nothing streamed; on error any
/// partial `text` is kept here for inspection but is *not* shown as
/// an assistant reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendReply {
    pub text: String,
    pub error: Option<String>,
}

impl BackendReply {
    /// Successful reply carrying `text` (may be empty).
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: None,
        }
    }

    /// Failed reply: accumulated `text` so far plus the error's
    /// display text.
    pub fn err(text: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: Some(error.into()),
        }
    }
}

/// Handle for one in-flight backend reply, owned by the integrator
/// (`app.rs`), never by [`ChatState`]: the panel has no worker and,
/// in the default [`ChatSendMode::LegacyStub`], its Send button
/// keeps the legacy path (see module docs). A host that sets
/// [`ChatSendMode::Worker`] drains the panel's
/// [`ChatState::send_requested`] after each render
/// ([`ChatState::take_send_requested`]) and spawns here via
/// [`Self::spawn_send_from_state`]. Poll it once per frame with
/// [`Self::poll`]; while [`Self::is_pending`] is `true` no second
/// send is spawned ([`Self::spawn_send_from_state`] refuses with
/// `Ok(false)` before touching state, so a re-clicked Send leaves
/// the draft intact for a later retry).
#[derive(Debug, Default)]
pub struct ChatSendWorker {
    /// Receiver of the in-flight reply; `None` when idle (never
    /// spawned, applied, disconnected, or cancelled).
    pub rx: Option<Receiver<BackendReply>>,
}

impl ChatSendWorker {
    /// Idle worker (`rx == None`).
    pub fn new() -> Self {
        Self { rx: None }
    }

    /// Whether a reply is in flight (spawned but not yet polled to
    /// completion — note the reply may already be sitting in the
    /// channel; it counts as pending until [`Self::poll`] applies it).
    pub fn is_pending(&self) -> bool {
        self.rx.is_some()
    }

    /// Spawn a worker reply for an owned history snapshot.
    /// `messages` is typically `state.messages.clone()` taken after
    /// the user turn was appended; [`spawn_backend_reply`] excludes
    /// [`ChatRole::Error`] rows from the snapshot itself.
    ///
    /// Returns `false` — spawning nothing and leaving the in-flight
    /// receiver untouched — when a reply is already pending.
    pub fn spawn_send(&mut self, backend: HttpAiBackend, messages: Vec<ChatMsg>) -> bool {
        if self.rx.is_some() {
            return false;
        }
        self.rx = Some(spawn_backend_reply(backend, messages));
        true
    }

    /// Append the pending user turn (the composition of
    /// `append_pending_user_turn` + [`Self::spawn_send`]): the
    /// non-blocking form of [`send_with_backend`]'s preparation, for
    /// the integrator who rewires panel Send (steps 1–3 there,
    /// including staged-edit handling and draft clearing; the reply
    /// arrives later via [`Self::poll`]).
    ///
    /// - Already pending: `Ok(false)`, checked *first*, so `state`
    ///   is untouched (no orphan user turn without a worker).
    /// - Blank draft / refused staged edit: the
    ///   `append_pending_user_turn` error (`"empty message"` /
    ///   `"nothing to send"`), nothing spawned, `state` unchanged.
    /// - Otherwise the user turn is appended (draft consumed) and
    ///   the worker spawned on a snapshot of `state.messages`:
    ///   `Ok(true)`.
    pub fn spawn_send_from_state(
        &mut self,
        state: &mut ChatState,
        backend: HttpAiBackend,
    ) -> Result<bool, AiError> {
        if self.rx.is_some() {
            return Ok(false);
        }
        append_pending_user_turn(state)?;
        self.rx = Some(spawn_backend_reply(backend, state.messages.clone()));
        Ok(true)
    }

    /// Non-blocking poll: method form of [`poll_reply`].
    pub fn poll(&mut self, state: &mut ChatState) -> bool {
        poll_reply(state, &mut self.rx)
    }

    /// Detach from any in-flight reply. This cannot abort an HTTP
    /// request already sent (the blocking transport owns its socket
    /// on the worker thread, bounded by its connect/read timeouts):
    /// the thread runs to completion and its send is then ignored.
    /// The conversation keeps the user turn with no reply or error.
    pub fn cancel(&mut self) {
        self.rx = None;
    }
}

/// Worker history snapshot: clone excluding [`ChatRole::Error`]
/// rows (mirrors [`run_reply`]'s pre-stream snapshot — local-only
/// notices are never provider input).
fn provider_history(messages: &[ChatMsg]) -> Vec<ChatMsg> {
    messages
        .iter()
        .filter(|message| !message.is_error())
        .cloned()
        .collect()
}

/// Collect one reply from `backend` for `history`, mirroring
/// [`run_reply`]'s chunk precedence: text chunks append in order,
/// chunks after the first terminal chunk are ignored, a returned
/// `Err` is authoritative, and a terminal [`AiChunk::Error`] (with
/// an `Ok` return) maps to [`AiError::Transport`]. Runs on the
/// worker thread; errors surface as display text in the reply.
fn collect_backend_reply(backend: &HttpAiBackend, history: &[ChatMsg]) -> BackendReply {
    let mut text = String::new();
    let mut saw_terminal = false;
    let mut chunk_error: Option<String> = None;
    let mut on_chunk = |chunk: AiChunk| {
        if saw_terminal {
            return;
        }
        match chunk {
            AiChunk::Text(part) => text.push_str(&part),
            AiChunk::Done => {
                saw_terminal = true;
            }
            AiChunk::Error(message) => {
                saw_terminal = true;
                chunk_error = Some(message);
            }
            AiChunk::ToolCall { .. } => {
                // Worker collects reply text only (`BackendReply`
                // has no tool field); tool deltas are not terminal.
            }
        }
    };
    match backend.stream_reply(history, &mut on_chunk) {
        Err(error) => BackendReply {
            text,
            error: Some(error.to_string()),
        },
        Ok(()) => match chunk_error {
            Some(message) => BackendReply {
                text,
                error: Some(AiError::Transport(message).to_string()),
            },
            None => BackendReply { text, error: None },
        },
    }
}

/// Spawn the blocking [`HttpAiBackend::stream_reply`] call on a
/// thread named [`AI_WORKER_THREAD_NAME`] and return the receiver
/// for its single [`BackendReply`]. `messages` is the history
/// snapshot (oldest first, including the just-appended user turn);
/// [`ChatRole::Error`] rows are excluded before the thread starts.
///
/// Never panics and never blocks the caller on the network:
///
/// - thread-spawn failure drops the sender with the closure, so
///   the receiver is immediately disconnected and [`poll_reply`]
///   surfaces [`AI_WORKER_DISCONNECTED_MESSAGE`] instead of hanging;
/// - a panicking backend is caught (`catch_unwind`) and reported
///   as [`AI_BACKEND_PANICKED_MESSAGE`];
/// - a failed send (receiver already dropped via
///   [`ChatSendWorker::cancel`]) is ignored.
///
/// Poll the receiver with [`poll_reply`] (or hold it in a
/// [`ChatSendWorker`]).
pub fn spawn_backend_reply(
    backend: HttpAiBackend,
    messages: Vec<ChatMsg>,
) -> Receiver<BackendReply> {
    let history = provider_history(&messages);
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name(AI_WORKER_THREAD_NAME.to_string())
        .spawn(move || {
            let reply =
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    collect_backend_reply(&backend, &history)
                })) {
                    Ok(reply) => reply,
                    Err(_) => BackendReply {
                        text: String::new(),
                        error: Some(AI_BACKEND_PANICKED_MESSAGE.to_string()),
                    },
                };
            let _ = tx.send(reply);
        });
    if spawned.is_err() {
        // The closure (and its sender) was dropped with the failed
        // spawn, so `rx` is disconnected; `poll_reply` surfaces
        // `AI_WORKER_DISCONNECTED_MESSAGE` instead of hanging.
    }
    rx
}

/// Fold one completed worker reply into `state`, mirroring
/// [`run_reply`]'s surfacing (and the legacy `send()` path's
/// local-only error rows):
///
/// - success with text: append one [`ChatMsg::assistant`] and clear
///   `ai_error`;
/// - success without text: append nothing, clear `ai_error`
///   (`run_reply`'s "Done alone" case);
/// - error before any text: no message appended, the display text
///   goes to `state.ai_error` (the slot the panel renders);
/// - error after partial text: the partial text is discarded as a
///   reply and a [`ChatMsg::error`] with the display text is
///   appended instead; `ai_error` is cleared (it described the
///   attempt `run_reply` cleared at its start).
///
/// `reply.text` emptiness is the "any text streamed" signal: the
/// Phase-1 HTTP backend only emits non-empty text chunks, so this
/// matches `run_reply`'s saw-text test for real replies. The
/// pending user turn is already in `state.messages` (see
/// [`ChatSendWorker::spawn_send_from_state`]); this never appends,
/// removes, or reorders it.
pub fn apply_reply(state: &mut ChatState, reply: BackendReply) {
    match reply.error {
        Some(message) => {
            if reply.text.is_empty() {
                state.ai_error = Some(message);
            } else {
                state.ai_error = None;
                state.messages.push(ChatMsg::error(message));
            }
        }
        None => {
            state.ai_error = None;
            if !reply.text.is_empty() {
                state.messages.push(ChatMsg::assistant(reply.text));
            }
        }
    }
}

/// Non-blocking poll of a worker receiver: `try_recv` only, never
/// waits. Returns `true` when the poll reached a terminal state —
/// a reply was applied via [`apply_reply`] and `rx` cleared, or the
/// sender disconnected without a reply, in which case
/// [`AI_WORKER_DISCONNECTED_MESSAGE`] is stored in `state.ai_error`
/// and `rx` cleared (so a dead worker never wedges the panel).
/// Returns `false` while a reply is pending (receiver kept) or when
/// `rx` is `None`. Call once per frame; request a repaint while it
/// returns `false` with a pending receiver if the UI is otherwise idle.
pub fn poll_reply(state: &mut ChatState, rx: &mut Option<Receiver<BackendReply>>) -> bool {
    let receiver = match rx.as_ref() {
        Some(receiver) => receiver,
        None => return false,
    };
    match receiver.try_recv() {
        Ok(reply) => {
            *rx = None;
            apply_reply(state, reply);
            true
        }
        Err(TryRecvError::Empty) => false,
        Err(TryRecvError::Disconnected) => {
            *rx = None;
            state.ai_error = Some(AI_WORKER_DISCONNECTED_MESSAGE.to_string());
            true
        }
    }
}

// ---------------------------------------------------------------------------
// Panel UI
// ---------------------------------------------------------------------------

/// Render the AI chat panel into `ui`: header Manual/AI selectable
/// labels bound to `state.mode`, provider/model + key status (plus —
/// on a non-empty conversation — an "Export MD" button copying
/// [`export_conversation_markdown`] to the clipboard and "New
/// chat"), the scrolling conversation, the suggestion chips
/// (clicking one fills the draft), and the composer (single-line
/// draft field, Enter or the Send button submits per
/// `state.send_mode` — see below).
///
/// The last user turn carries an `Edit` button staging it into the
/// draft (composer Send then saves via `edit_last_user_message`,
/// labelled "Save edit", with a "Cancel edit" escape), and a
/// trailing assistant reply carries a `Regenerate` button
/// (truncation via `regenerate_last_reply`). Neither button calls a
/// backend — the panel has no `AiBackend` wired yet (none is stored
/// in `ChatState`).
///
/// Every message for which [`message_copy_text`] is `Some` also
/// carries a small `Copy` button (tooltip `"Copy message"`) in its
/// header row: user/assistant turns copy their verbatim text and a
/// tool-card message copies its single-line tool form (name +
/// args summary, plus text when present). The clipboard write
/// (`ui.ctx().copy_text`) happens on click with no state mutation,
/// so — unlike Edit/Regenerate — it needs no deferred apply;
/// blank and error (card-less) turns render no button.
///
/// The header's `"Manual"` | `"AI"` selectable labels are bound to
/// `state.mode` (see [`ChatMode`]): clicking one only records that
/// selection (applied after the widgets below, like the other
/// clicks in this fn). Send behaviour is UNCHANGED this wave —
/// `mode` does not gate Send/`send_requested` here; the follow-up
/// host-app wiring must read [`effective_chat_mode`] and honour
/// [`ChatMode::Manual`] as "no backend send".
///
/// Send routing by [`ChatState::send_mode`]: in the default
/// [`ChatSendMode::LegacyStub`] the Send/Save-edit button keeps the
/// legacy `send()`/edit-only path below rather than
/// [`send_with_backend`], byte-for-byte as before the seam. In
/// [`ChatSendMode::Worker`] (set once at startup by the host app
/// that owns a [`ChatSendWorker`]) Send/Save-edit/Enter instead
/// only records the request ([`ChatState::request_worker_send`]):
/// no message is appended and neither the draft nor
/// `editing_last_user` is consumed. The host drains the flag
/// after rendering each frame and spawns from the still-present
/// draft:
///
/// ```ignore
/// // app.rs, after `show_ai_chat(ui, &mut self.ai_chat_state)`:
/// if self.ai_chat_state.take_send_requested() {
///     // Build the backend on the UI thread here (fresh API key),
///     // then drop all borrows and spawn; on construction failure
///     // surface `ai_error` and leave the draft for a retry.
///     let _ = self.ai_worker.spawn_send_from_state(
///         &mut self.ai_chat_state, backend);
/// }
/// ```
///
/// `Regenerate` is truncation-only in both modes: a wired panel
/// must still follow a saved edit / regenerate it drives itself
/// with `run_reply` (see those ops for the pairing) — the worker
/// hand-off above covers composer Send only.
///
/// Clicks discovered while rendering are applied to `state` after the
/// widgets that produced them, so borrows never overlap.
pub fn show_ai_chat(ui: &mut Ui, state: &mut ChatState) {
    let mut clear_requested = false;
    let mut pending_mode: Option<ChatMode> = None;
    let mut pending_fill: Option<String> = None;
    let mut send_requested = false;
    let mut edit_requested = false;
    let mut regenerate_requested = false;
    let mut cancel_edit_requested = false;

    ui.horizontal(|ui| {
        ui.heading("Assistant");
        if !state.messages.is_empty() {
            // Copy-to-clipboard export (captions-panel pattern): the
            // pure markdown serialisation goes to the clipboard;
            // saving to a file remains the caller's job.
            if ui.button("Export MD").clicked() {
                ui.ctx().copy_text(export_conversation_markdown(state));
            }
            if ui.button("New chat").clicked() {
                clear_requested = true;
            }
        }
    });
    // Manual/AI toggle (T1989): additive always-visible header row
    // under the heading row (the Export MD / New chat buttons above
    // only exist on a non-empty conversation). Selectable labels
    // bound to `state.mode`; the click is applied after the widgets
    // below, like the other clicks in this fn. Send behaviour is
    // unchanged this wave — the host app follow-up honours Manual
    // as "no backend send" via `effective_chat_mode`.
    ui.horizontal(|ui| {
        if ui
            .selectable_label(state.mode == ChatMode::Manual, chat_mode_label(ChatMode::Manual))
            .clicked()
        {
            pending_mode = Some(ChatMode::Manual);
        }
        if ui
            .selectable_label(state.mode == ChatMode::Ai, chat_mode_label(ChatMode::Ai))
            .clicked()
        {
            pending_mode = Some(ChatMode::Ai);
        }
    });
    ui.label(state.provider_model_label());
    if state.send_mode.is_worker() {
        ui.label("AI worker send — replies arrive here when the backend responds.");
    } else if state.api_key_set {
        ui.label("API key set — native AI execution not wired yet.");
    } else {
        ui.label("No API key set — sending stays local (no network) until one is configured.");
    }
    // Read-only surface for the backend seam's stored failure (the
    // panel's Send path does not set this; see `run_reply`).
    if let Some(error) = &state.ai_error {
        ui.label(error.as_str());
    }
    ui.separator();

    // Cap the log at half the remaining height so the chips + composer
    // below always stay visible (the captions panel uses the same
    // bounded-ScrollArea pattern).
    // Per-message action targets, computed before the immutable
    // borrow of `state.messages` inside the scroll area.
    let last_user_index = state.messages.iter().rposition(|m| m.is_user());
    let last_index = state.messages.len().checked_sub(1);
    let log_height = (ui.available_height() * 0.5).max(80.0);
    egui::ScrollArea::vertical()
        .max_height(log_height)
        .show(ui, |ui| {
            if state.messages.is_empty() {
                ui.label(RichText::new("Edit by chatting").strong());
                ui.label(if state.send_mode.is_worker() {
                    "Describe an edit in plain language. Sending hands your draft to \
                     the app's AI worker; the reply appears when it arrives."
                } else {
                    "Describe an edit in plain language. Native AI execution is not wired \
                     yet, so sending only records the message (and explains what is missing)."
                });
                ui.add_space(8.0);
            }
            for (index, message) in state.messages.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(message.role.label()).strong());
                    // Actions only where unambiguous: Edit on the
                    // last user turn, Regenerate on a trailing
                    // assistant reply. Clicks are applied after the
                    // render loop (see below), never mid-borrow.
                    if Some(index) == last_user_index && ui.button("Edit").clicked() {
                        edit_requested = true;
                    }
                    if Some(index) == last_index
                        && message.is_assistant()
                        && ui.button("Regenerate").clicked()
                    {
                        regenerate_requested = true;
                    }
                    // Per-message copy: rendered only when
                    // `message_copy_text` has something to copy
                    // (blank / card-less error turns get no button).
                    // The clipboard write mutates no state, so it
                    // needs no deferred apply like Edit/Regenerate.
                    if let Some(copy_text) = message_copy_text(message) {
                        if ui
                            .small_button("Copy")
                            .on_hover_text("Copy message")
                            .clicked()
                        {
                            ui.ctx().copy_text(copy_text);
                        }
                    }
                });
                if let Some(card) = tool_card_for_message(message) {
                    // Tool-call card row (partial 3.13.5) instead of
                    // the plain text bubble: bold tool name, coloured
                    // status label, and the args summary small below.
                    // The message text/role stay in the model (and in
                    // exports/history); only this bubble is replaced.
                    ui.group(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(card.name.as_str()).strong());
                            ui.label(
                                RichText::new(card.status.label())
                                    .strong()
                                    .color(card.status.color()),
                            );
                        });
                        if !card.args_summary.is_empty() {
                            ui.label(RichText::new(card.args_summary.as_str()).small());
                        }
                    });
                } else {
                    ui.label(message.text.as_str());
                }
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
    if state.editing_last_user {
        ui.label(
            "Editing your last message — saving replaces it and removes every reply after it.",
        );
    }
    ui.horizontal(|ui| {
        // Leave room for the wider Save/Cancel pair while editing.
        let reserved = if state.editing_last_user { 170.0 } else { 76.0 };
        let width = (ui.available_width() - reserved).max(80.0);
        let response = ui.add(
            egui::TextEdit::singleline(&mut state.draft)
                .hint_text("Describe an edit…")
                .desired_width(width),
        );
        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            send_requested = true;
        }
        let send_label = if state.editing_last_user {
            "Save edit"
        } else {
            "Send"
        };
        if ui
            .add_enabled(state.can_send(), egui::Button::new(send_label))
            .clicked()
        {
            send_requested = true;
        }
        if state.editing_last_user && ui.button("Cancel edit").clicked() {
            cancel_edit_requested = true;
        }
    });

    if let Some(mode) = pending_mode {
        state.mode = mode;
    }
    if clear_requested {
        state.new_chat();
    }
    if let Some(text) = pending_fill {
        // A chip stages a *new* message, so it abandons any staged
        // edit of the last user turn.
        if state.apply_suggestion_text(&text) {
            state.editing_last_user = false;
        }
    }
    if edit_requested && !state.editing_last_user {
        // Stage the last user turn in the draft; nothing changes
        // until Save applies `edit_last_user_message`. Recompute
        // the index: only the draft mutated during this render.
        // Skipped while already editing so a second Edit click
        // cannot clobber edits typed into the draft.
        if let Some(index) = state.messages.iter().rposition(|m| m.is_user()) {
            state.draft = state.messages[index].text.clone();
            state.editing_last_user = true;
        }
    }
    if regenerate_requested {
        // Truncation only — no backend is wired into the panel yet,
        // so a wired panel must follow this with `run_reply` (see
        // `regenerate_last_reply` for the required pairing).
        regenerate_last_reply(state);
    }
    if cancel_edit_requested {
        state.editing_last_user = false;
        state.draft.clear();
    }
    if send_requested {
        if state.send_mode.is_worker() {
            // Worker hand-off: record the request only. No message
            // is appended and the draft/`editing_last_user` are
            // left intact — the host app drains `send_requested`
            // after this render and calls
            // `ChatSendWorker::spawn_send_from_state`, which
            // appends the pending user turn (or applies the staged
            // edit) from the draft itself. A blank draft records
            // nothing (mirrors the legacy `send()` no-op).
            state.request_worker_send();
        } else if state.editing_last_user {
            // Legacy edit-only path (default mode): no `AiBackend`
            // is stored in `state`, so this cannot call
            // `send_with_backend`.
            // The pure op deliberately leaves the draft alone, so
            // the panel (borrowing it as the edit buffer) clears
            // the staging itself on success; on failure (blank)
            // flag+draft stay so the edit can be corrected.
            let staged = state.draft.clone();
            if edit_last_user_message(state, &staged) {
                state.draft.clear();
            }
        } else {
            state.send();
        }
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

    // -- tool-call cards (partial 3.13.5) ------------------------------------

    #[test]
    fn tool_call_status_label_and_color_mapping_table() {
        use egui::Color32;
        let cases: [(ToolCallStatus, &str, &str, Color32); 4] = [
            (
                ToolCallStatus::Pending,
                "pending",
                "Pending",
                Color32::from_rgb(140, 140, 140),
            ),
            (
                ToolCallStatus::Running,
                "running",
                "Running",
                Color32::from_rgb(80, 140, 220),
            ),
            (
                ToolCallStatus::Done,
                "done",
                "Done",
                Color32::from_rgb(62, 160, 84),
            ),
            (ToolCallStatus::Failed, "failed", "Failed", Color32::RED),
        ];
        let mut colors = Vec::new();
        for (status, machine, label, color) in cases {
            assert_eq!(status.as_str(), machine);
            assert_eq!(status.label(), label);
            assert_eq!(status.color(), color, "status {label}");
            colors.push(status.color());
        }
        colors.dedup();
        assert_eq!(colors.len(), 4, "every status colour is distinct");
        assert_eq!(ToolCallStatus::default(), ToolCallStatus::Pending);
    }

    #[test]
    fn record_tool_call_attaches_replaces_and_renders_card_message() {
        // Every pre-existing constructor defaults to no card, so
        // ordinary turns (and their equality) are unchanged.
        for message in [
            ChatMsg::new(ChatRole::User, "x".to_string()),
            ChatMsg::user("x"),
            ChatMsg::assistant("x"),
            ChatMsg::error("x"),
        ] {
            assert_eq!(message.tool_card, None);
            assert!(!message.is_tool_call());
            assert_eq!(tool_card_for_message(&message), None);
        }

        let card = ToolCallCard::new(
            "apply_vertical_crop",
            "9:16, title card",
            ToolCallStatus::Pending,
        );
        // Builder form attaches without touching role/text.
        let built = ChatMsg::assistant("").with_tool_card(card.clone());
        assert_eq!(tool_card_for_message(&built), Some(&card));
        assert!(built.is_tool_call());
        assert!(built.is_assistant());

        let mut state = configured();
        state.messages = vec![
            ChatMsg::user("make it vertical"),
            ChatMsg::assistant(""),
        ];
        assert_eq!(tool_card_for_message(&state.messages[1]), None);

        // Out-of-range index: refused, nothing changes.
        assert!(!record_tool_call(&mut state, 99, card.clone()));
        assert_eq!(tool_card_for_message(&state.messages[1]), None);

        // Attach at the assistant index via the free fn.
        assert!(record_tool_call(&mut state, 1, card.clone()));
        assert_eq!(tool_card_for_message(&state.messages[1]), Some(&card));
        assert_eq!(
            tool_card_for_message(&state.messages[0]),
            None,
            "only the targeted message gains a card"
        );

        // Status progression replaces the card in place (method form).
        let done = card.clone().with_status(ToolCallStatus::Done);
        assert!(state.record_tool_call(1, done.clone()));
        assert_eq!(tool_card_for_message(&state.messages[1]), Some(&done));
        assert_eq!(state.messages.len(), 2, "re-recording appends no message");

        // Render smoke: the card-bearing conversation renders through
        // the panel entry point and a clickless render mutates nothing.
        let ctx = Context::default();
        let before = state.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            show_ai_chat_panel(ctx, &mut state);
        });
        assert_eq!(state, before, "card render must be pure without clicks");

        // Cards live on messages: truncating the tail (edit op)
        // drops the card with its message…
        assert!(edit_last_user_message(&mut state, "revised ask"));
        assert_eq!(state.messages, vec![ChatMsg::user("revised ask")]);
        assert_eq!(tool_card_for_message(&state.messages[0]), None);

        // …and new_chat clears any remaining card with the messages.
        assert!(state.record_tool_call(0, card));
        state.new_chat();
        assert!(state.messages.is_empty());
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

    // -- panel-send seam: ChatSendMode / send_requested -----------------------
    //
    // The render harness above has no pointer input, so (like the
    // shapes/transport panels) the click path itself is pinned via
    // `request_worker_send` — the exact call `show_ai_chat`'s
    // Send/Save-edit/Enter dispatch makes in Worker mode — plus a
    // render smoke proving a clickless Worker-mode render sets no
    // request, and a loopback integration test (with the worker
    // tests below) proving the drained flag drives
    // `spawn_send_from_state` exactly once. The LegacyStub default
    // is pinned by every pre-existing `send()`/render test above,
    // unchanged.

    #[test]
    fn send_mode_defaults_to_legacy_stub_with_no_pending_request() {
        assert_eq!(ChatSendMode::default(), ChatSendMode::LegacyStub);
        assert!(ChatSendMode::LegacyStub.is_legacy_stub());
        assert!(!ChatSendMode::LegacyStub.is_worker());
        assert!(ChatSendMode::Worker.is_worker());
        assert!(!ChatSendMode::Worker.is_legacy_stub());
        for state in [
            ChatState::default(),
            ChatState::new(),
            configured(),
            ChatState::with_connection("anthropic", "claude-sonnet-5-5", false),
        ] {
            assert_eq!(state.send_mode, ChatSendMode::LegacyStub);
            assert!(!state.send_requested);
        }
        // Legacy mode never records a worker request, even with a
        // sendable draft (the panel dispatches to `send()` instead).
        let mut state = configured();
        state.draft = "legacy only".to_string();
        assert!(!state.request_worker_send());
        assert!(!state.send_requested);
        assert!(!state.take_send_requested());
        assert_eq!(state.draft, "legacy only");
        assert!(state.messages.is_empty());
    }

    #[test]
    fn worker_mode_request_captures_without_any_legacy_message() {
        // Both key states: Worker mode must append neither the
        // not-wired placeholder nor the missing-key local error,
        // and must not consume the draft (spawn owns that).
        for api_key_set in [true, false] {
            let mut state = ChatState::with_connection("openai", "gpt-4o", api_key_set);
            state.send_mode = ChatSendMode::Worker;
            state.draft = "  add titles  ".to_string();

            assert!(state.request_worker_send(), "key set: {api_key_set}");
            assert!(state.send_requested);
            assert_eq!(state.draft, "  add titles  ", "draft left verbatim");
            assert!(
                state.messages.is_empty(),
                "no user turn / placeholder / local error may be appended: {:?}",
                state.messages
            );
            assert!(!state.editing_last_user);

            // A second click before the app drains is the same
            // single pending request, not a queued second send.
            assert!(state.request_worker_send());

            assert!(state.take_send_requested(), "first drain reports it");
            assert!(!state.send_requested);
            assert!(!state.take_send_requested(), "second drain is empty");
            assert_eq!(state.draft, "  add titles  ", "draining consumes nothing");
            assert!(state.messages.is_empty());
        }
    }

    #[test]
    fn worker_mode_request_rejects_blank_drafts_like_send() {
        for draft in ["", "   ", "\t\n"] {
            let mut state = configured();
            state.send_mode = ChatSendMode::Worker;
            state.draft = draft.to_string();
            assert!(!state.request_worker_send(), "draft {draft:?} must not request");
            assert!(!state.send_requested);
            assert_eq!(state.draft, draft, "blank draft is left untouched");
            assert!(state.messages.is_empty());
        }
    }

    #[test]
    fn worker_mode_request_leaves_staged_edit_for_spawn_to_apply() {
        let mut state = configured();
        state.send_mode = ChatSendMode::Worker;
        state.messages = vec![
            ChatMsg::user("old ask"),
            ChatMsg::assistant(NOT_WIRED_MESSAGE),
        ];
        state.draft = "edited ask".to_string();
        state.editing_last_user = true;

        assert!(state.request_worker_send());

        // The panel neither applies the edit nor clears the
        // staging: `spawn_send_from_state` re-reads both from the
        // draft and applies them via `append_pending_user_turn`.
        assert_eq!(state.draft, "edited ask");
        assert!(state.editing_last_user);
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("old ask"),
                ChatMsg::assistant(NOT_WIRED_MESSAGE),
            ]
        );
        assert!(state.take_send_requested());
    }

    #[test]
    fn new_chat_clears_pending_request_but_keeps_worker_mode() {
        let mut state = configured();
        state.send_mode = ChatSendMode::Worker;
        state.draft = "about to be cleared".to_string();
        assert!(state.request_worker_send());
        assert!(state.send_requested);

        state.new_chat();

        assert!(!state.send_requested, "stale request must not spawn");
        assert!(!state.take_send_requested());
        assert_eq!(state.send_mode, ChatSendMode::Worker, "host wiring kept");
        assert!(state.messages.is_empty());
        assert_eq!(state.draft, "");
    }

    #[test]
    fn rendering_worker_mode_without_clicks_sets_no_send_request() {
        let ctx = Context::default();
        let mut state = configured();
        state.send_mode = ChatSendMode::Worker;
        state.draft = "not sent yet".to_string();
        let before = state.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            show_ai_chat_panel(ctx, &mut state);
        });
        assert_eq!(state, before, "clickless Worker render must be pure");
        assert!(!state.send_requested);
    }

    // -- Manual/AI mode toggle (T1989) --------------------------------------
    //
    // `ChatMode` is the user-facing selection distinct from the
    // `ChatSendMode` host wiring above: it defaults to `Ai`
    // (preserving the Worker backend behaviour), is rendered as
    // "Manual" | "AI" selectable labels in the header, and — this
    // wave — gates no send path in this module (the host app
    // follow-up honours `Manual` as "no backend send" via
    // `effective_chat_mode`).

    #[test]
    fn chat_mode_defaults_to_ai_with_manual_ai_labels() {
        assert_eq!(ChatMode::default(), ChatMode::Ai);
        assert!(ChatMode::Ai.is_ai());
        assert!(!ChatMode::Ai.is_manual());
        assert!(ChatMode::Manual.is_manual());
        assert!(!ChatMode::Manual.is_ai());

        assert_eq!(chat_mode_label(ChatMode::Manual), "Manual");
        assert_eq!(chat_mode_label(ChatMode::Ai), "AI");
        assert_eq!(ChatMode::Manual.label(), "Manual");
        assert_eq!(ChatMode::Ai.label(), "AI");

        for state in [
            ChatState::default(),
            ChatState::new(),
            configured(),
            ChatState::with_connection("anthropic", "claude-sonnet-5-5", false),
        ] {
            assert_eq!(state.mode, ChatMode::Ai, "default mode must be Ai");
            assert_eq!(effective_chat_mode(&state), ChatMode::Ai);
            assert_eq!(chat_mode_label(effective_chat_mode(&state)), "AI");
        }

        let mut state = ChatState::default();
        state.mode = ChatMode::Manual;
        assert_eq!(effective_chat_mode(&state), ChatMode::Manual);
        assert_eq!(chat_mode_label(effective_chat_mode(&state)), "Manual");

        // Like `send_mode`, `mode` is a user preference held across
        // a new conversation, not conversation state.
        state.draft = "about to be cleared".to_string();
        assert!(state.send());
        state.new_chat();
        assert_eq!(state.mode, ChatMode::Manual, "new_chat keeps mode");
        assert_eq!(effective_chat_mode(&state), ChatMode::Manual);
    }

    #[test]
    fn chat_mode_toggle_render_without_clicks_leaves_mode_unchanged() {
        let ctx = Context::default();
        for mode in [ChatMode::Ai, ChatMode::Manual] {
            let mut state = configured();
            state.mode = mode;
            state.draft = "not sent yet".to_string();
            let before = state.clone();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                show_ai_chat_panel(ctx, &mut state);
                // The Ui-level entry point renders the same toggle.
                egui::CentralPanel::default().show(ctx, |ui| {
                    show_ai_chat(ui, &mut state);
                });
            });
            assert_eq!(state, before, "clickless {mode:?} render must be pure");
            assert_eq!(state.mode, mode);
            assert!(!state.send_requested);
        }
    }

    // -- backend seam: FakeBackend ------------------------------------------

    use std::cell::RefCell;

    /// Scripted backend for the `run_reply` tests: replays fixed
    /// chunks (in order), returns a fixed result, and records the
    /// history snapshot it was handed.
    struct FakeBackend {
        chunks: Vec<AiChunk>,
        result: Result<(), AiError>,
        seen_history: RefCell<Vec<ChatMsg>>,
    }

    impl FakeBackend {
        fn ok(chunks: Vec<AiChunk>) -> Self {
            Self {
                chunks,
                result: Ok(()),
                seen_history: RefCell::new(Vec::new()),
            }
        }

        fn failing(chunks: Vec<AiChunk>, error: AiError) -> Self {
            Self {
                chunks,
                result: Err(error),
                seen_history: RefCell::new(Vec::new()),
            }
        }

        fn seen_history(&self) -> Vec<ChatMsg> {
            self.seen_history.borrow().clone()
        }
    }

    impl AiBackend for FakeBackend {
        fn name(&self) -> &str {
            "fake"
        }

        fn stream_reply(
            &self,
            history: &[ChatMsg],
            on_chunk: &mut dyn FnMut(AiChunk),
        ) -> Result<(), AiError> {
            *self.seen_history.borrow_mut() = history.to_vec();
            for chunk in &self.chunks {
                on_chunk(chunk.clone());
            }
            self.result.clone()
        }
    }

    fn state_with(messages: Vec<ChatMsg>) -> ChatState {
        let mut state = configured();
        state.messages = messages;
        state
    }

    fn tool_delta(
        index: u64,
        id: Option<&str>,
        name: Option<&str>,
        arguments_fragment: &str,
    ) -> AiChunk {
        AiChunk::ToolCall {
            index,
            id: id.map(|value| value.to_string()),
            name: name.map(|value| value.to_string()),
            arguments_fragment: arguments_fragment.to_string(),
        }
    }

    #[test]
    fn run_reply_appends_text_chunks_in_order_on_done() {
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        // A stale error from an earlier attempt is cleared on success.
        state.ai_error = Some("stale".to_string());
        let backend = FakeBackend::ok(vec![
            AiChunk::Text("Hel".to_string()),
            AiChunk::Text("lo".to_string()),
            AiChunk::Text(" world".to_string()),
            AiChunk::Done,
        ]);

        assert_eq!(backend.name(), "fake");
        assert_eq!(run_reply(&mut state, &backend), Ok(()));

        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("hi"),
                ChatMsg::assistant("Hello world"),
            ]
        );
        assert_eq!(state.ai_error, None);
        // The snapshot was taken before streaming: no pending reply.
        assert_eq!(backend.seen_history(), vec![ChatMsg::user("hi")]);
    }

    #[test]
    fn run_reply_done_without_text_appends_no_assistant_message() {
        for chunks in [vec![AiChunk::Done], Vec::new()] {
            let mut state = state_with(vec![ChatMsg::user("hi")]);
            let backend = FakeBackend::ok(chunks);

            assert_eq!(run_reply(&mut state, &backend), Ok(()));
            assert_eq!(state.messages, vec![ChatMsg::user("hi")]);
            assert_eq!(state.ai_error, None);
        }
    }

    // -- append_ai_chunk / append_ai_chunks (incremental) ------------------

    #[test]
    fn append_ai_chunk_text_merges_into_trailing_assistant() {
        let mut state = state_with(vec![ChatMsg::user("hi"), ChatMsg::assistant("Hel")]);

        assert!(append_ai_chunk(
            &mut state,
            &AiChunk::Text("lo".to_string())
        ));
        assert!(append_ai_chunk(
            &mut state,
            &AiChunk::Text(" world".to_string())
        ));

        assert_eq!(
            state.messages,
            vec![ChatMsg::user("hi"), ChatMsg::assistant("Hello world")]
        );

        // Merging into a card-carrying assistant keeps its tool card.
        let card = ToolCallCard::new("lookup", "id 1", ToolCallStatus::Running);
        let mut state = state_with(vec![ChatMsg::assistant("Hel").with_tool_card(card.clone())]);
        assert!(append_ai_chunk(
            &mut state,
            &AiChunk::Text("lo".to_string())
        ));
        assert_eq!(
            state.messages,
            vec![ChatMsg::assistant("Hello").with_tool_card(card)]
        );
    }

    #[test]
    fn append_ai_chunk_text_creates_assistant_when_last_is_user() {
        let mut state = state_with(vec![ChatMsg::user("hi")]);

        assert!(append_ai_chunk(
            &mut state,
            &AiChunk::Text("reply".to_string())
        ));

        assert_eq!(
            state.messages,
            vec![ChatMsg::user("hi"), ChatMsg::assistant("reply")]
        );

        // Empty conversation: likewise opens a new assistant message.
        let mut state = ChatState::new();
        assert!(append_ai_chunk(
            &mut state,
            &AiChunk::Text("first".to_string())
        ));
        assert_eq!(state.messages, vec![ChatMsg::assistant("first")]);
    }

    #[test]
    fn append_ai_chunk_error_pushes_error_message() {
        let mut state = state_with(vec![ChatMsg::user("hi"), ChatMsg::assistant("partial")]);

        assert!(append_ai_chunk(
            &mut state,
            &AiChunk::Error("boom".to_string())
        ));

        // Unlike run_reply's buffering, already-streamed text stays;
        // the error message is appended after it.
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("hi"),
                ChatMsg::assistant("partial"),
                ChatMsg::error("boom"),
            ]
        );

        // Blank error detail: generic fallback (AiError::Transport
        // display, as run_reply maps a terminal error chunk).
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        assert!(append_ai_chunk(&mut state, &AiChunk::Error(String::new())));
        assert_eq!(
            state.messages,
            vec![ChatMsg::user("hi"), ChatMsg::error("AI transport failed.")]
        );
    }

    #[test]
    fn append_ai_chunk_done_is_noop_true_and_empty_text_is_noop_false() {
        let mut state = state_with(vec![ChatMsg::user("hi"), ChatMsg::assistant("done")]);
        let before = state.clone();

        // Done acknowledges the finished reply but changes nothing.
        assert!(append_ai_chunk(&mut state, &AiChunk::Done));
        assert_eq!(state, before);

        // Empty text delta: not applied, nothing changes.
        assert!(!append_ai_chunk(&mut state, &AiChunk::Text(String::new())));
        assert_eq!(state, before);

        // Done alone creates no empty assistant message.
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        assert!(append_ai_chunk(&mut state, &AiChunk::Done));
        assert_eq!(state.messages, vec![ChatMsg::user("hi")]);
    }

    #[test]
    fn append_ai_chunks_applies_in_order_and_counts_applied() {
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        let chunks = vec![
            AiChunk::Text("Hel".to_string()),
            AiChunk::Text(String::new()),
            AiChunk::Text("lo".to_string()),
            AiChunk::Done,
        ];

        // Empty text is skipped; the other three count as applied.
        assert_eq!(append_ai_chunks(&mut state, &chunks), 3);
        assert_eq!(
            state.messages,
            vec![ChatMsg::user("hi"), ChatMsg::assistant("Hello")]
        );

        assert_eq!(append_ai_chunks(&mut state, &[]), 0);
        assert_eq!(
            state.messages,
            vec![ChatMsg::user("hi"), ChatMsg::assistant("Hello")]
        );
    }

    #[test]
    fn append_ai_chunk_tool_call_interleaved_indices_accumulate_separately() {
        let mut state = state_with(vec![ChatMsg::user("hi")]);

        // Unknown indices first: each creates its own assistant
        // tool message; later fragments extend only their own call.
        assert!(append_ai_chunk(
            &mut state,
            &tool_delta(0, Some("call_0"), Some("crop"), "{\"top\":")
        ));
        assert!(append_ai_chunk(
            &mut state,
            &tool_delta(1, Some("call_1"), Some("resize"), "{\"w\":")
        ));
        assert!(append_ai_chunk(&mut state, &tool_delta(0, None, None, "9}")));
        assert!(append_ai_chunk(&mut state, &tool_delta(1, None, None, "16}")));

        assert_eq!(state.messages.len(), 3);
        assert!(state.messages[1].is_assistant());
        assert_eq!(state.messages[1].text, "");
        assert_eq!(
            tool_card_for_message(&state.messages[1]),
            Some(&ToolCallCard::new(
                "crop",
                "{\"top\":9}",
                ToolCallStatus::Running
            ))
        );
        assert_eq!(
            tool_card_for_message(&state.messages[2]),
            Some(&ToolCallCard::new(
                "resize",
                "{\"w\":16}",
                ToolCallStatus::Running
            ))
        );
        // Per-index accumulators and message mappings stay separate.
        assert_eq!(
            state.tool_accumulators.get(&0),
            Some(&(
                Some("call_0".to_string()),
                Some("crop".to_string()),
                "{\"top\":9}".to_string()
            ))
        );
        assert_eq!(
            state
                .tool_accumulators
                .get(&1)
                .map(|entry| entry.2.as_str()),
            Some("{\"w\":16}")
        );
        assert_eq!(state.tool_message_indices.get(&0), Some(&1));
        assert_eq!(state.tool_message_indices.get(&1), Some(&2));

        // Truncating the tool messages prunes their accumulation too.
        assert_eq!(truncate_chat_from(&mut state, 1), 2);
        assert!(state.tool_message_indices.is_empty());
        assert!(state.tool_accumulators.is_empty());
    }

    #[test]
    fn append_ai_chunk_done_flips_running_tool_cards_to_done() {
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        assert!(append_ai_chunk(
            &mut state,
            &tool_delta(0, None, Some("crop"), "{}")
        ));
        assert!(append_ai_chunk(
            &mut state,
            &tool_delta(1, None, Some("resize"), "{}")
        ));
        // A pre-existing Failed card is not Running: untouched by Done.
        assert!(state.record_tool_call(
            0,
            ToolCallCard::new("old", "", ToolCallStatus::Failed)
        ));

        assert!(append_ai_chunk(&mut state, &AiChunk::Done));

        assert_eq!(
            tool_card_for_message(&state.messages[1]),
            Some(&ToolCallCard::new("crop", "{}", ToolCallStatus::Done))
        );
        assert_eq!(
            tool_card_for_message(&state.messages[2]),
            Some(&ToolCallCard::new("resize", "{}", ToolCallStatus::Done))
        );
        assert_eq!(
            tool_card_for_message(&state.messages[0])
                .map(|card| card.status),
            Some(ToolCallStatus::Failed)
        );
    }

    #[test]
    fn append_ai_chunk_tool_call_unknown_index_creates_and_name_falls_back() {
        let mut state = ChatState::new();

        // No id/name at all: the display name falls back to "tool".
        assert!(append_ai_chunk(&mut state, &tool_delta(7, None, None, "x")));
        assert_eq!(state.messages.len(), 1);
        assert_eq!(
            tool_card_for_message(&state.messages[0]),
            Some(&ToolCallCard::new(
                "tool",
                "x",
                ToolCallStatus::Running
            ))
        );

        // A name (and id) arriving in a later delta renames the
        // same card on the same message; the fragment appends.
        assert!(append_ai_chunk(
            &mut state,
            &tool_delta(7, Some("call_7"), Some("trim"), "y")
        ));
        assert_eq!(state.messages.len(), 1);
        assert_eq!(
            tool_card_for_message(&state.messages[0]).map(|card| card.name.as_str()),
            Some("trim")
        );
        assert_eq!(
            tool_card_for_message(&state.messages[0])
                .map(|card| card.args_summary.as_str()),
            Some("xy")
        );

        // Id-only index: display name falls back to the id, and a
        // fragment-only delta counts as applied via the batch form.
        assert!(append_ai_chunk(
            &mut state,
            &tool_delta(8, Some("call_8"), None, "")
        ));
        assert_eq!(
            tool_card_for_message(&state.messages[1]).map(|card| card.name.as_str()),
            Some("call_8")
        );
        assert_eq!(
            append_ai_chunks(&mut state, &[tool_delta(8, None, None, "z")]),
            1
        );
        assert_eq!(
            tool_card_for_message(&state.messages[1])
                .map(|card| card.args_summary.as_str()),
            Some("z")
        );

        // new_chat drops the accumulated indices with the messages.
        state.new_chat();
        assert!(state.messages.is_empty());
        assert!(state.tool_accumulators.is_empty());
        assert!(state.tool_message_indices.is_empty());
    }

    #[test]
    fn run_reply_error_before_any_chunk_stores_ai_error() {
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        state.ai_error = Some("stale".to_string());
        let backend =
            FakeBackend::failing(vec![], AiError::Transport("connection refused".to_string()));

        let error = run_reply(&mut state, &backend).expect_err("must fail");
        assert_eq!(error, AiError::Transport("connection refused".to_string()));
        assert_eq!(error.code(), "transport");
        // No reply had streamed: no message appended, error in the field.
        assert_eq!(state.messages, vec![ChatMsg::user("hi")]);
        assert_eq!(state.ai_error, Some("connection refused".to_string()));
    }

    #[test]
    fn run_reply_error_chunk_before_any_text_stores_ai_error() {
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        let backend = FakeBackend::ok(vec![AiChunk::Error("provider unavailable".to_string())]);

        let error = run_reply(&mut state, &backend).expect_err("must fail");
        assert_eq!(
            error,
            AiError::Transport("provider unavailable".to_string())
        );
        assert_eq!(state.messages, vec![ChatMsg::user("hi")]);
        assert_eq!(
            state.ai_error,
            Some("provider unavailable".to_string())
        );
    }

    #[test]
    fn run_reply_mid_stream_error_marks_pending_reply_as_error() {
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        let backend = FakeBackend::failing(
            vec![
                AiChunk::Text("partial ".to_string()),
                AiChunk::Text("reply".to_string()),
            ],
            AiError::Transport("stream broke".to_string()),
        );

        let error = run_reply(&mut state, &backend).expect_err("must fail");
        assert_eq!(error, AiError::Transport("stream broke".to_string()));
        // The pending assistant reply becomes a local error message;
        // the partial text is kept nowhere as an assistant reply.
        assert_eq!(
            state.messages,
            vec![ChatMsg::user("hi"), ChatMsg::error("stream broke")]
        );
        let last = state.last_message().expect("error appended");
        assert!(last.is_error());
        assert!(state.messages.iter().all(|m| !m.is_assistant()));
        assert_eq!(state.ai_error, None);
    }

    #[test]
    fn run_reply_mid_stream_error_chunk_marks_pending_reply_as_error() {
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        let backend = FakeBackend::ok(vec![
            AiChunk::Text("partial".to_string()),
            AiChunk::Error("chunk broke".to_string()),
            // After the terminal chunk: ignored.
            AiChunk::Text("late".to_string()),
            AiChunk::Done,
        ]);

        let error = run_reply(&mut state, &backend).expect_err("must fail");
        assert_eq!(error, AiError::Transport("chunk broke".to_string()));
        assert_eq!(
            state.messages,
            vec![ChatMsg::user("hi"), ChatMsg::error("chunk broke")]
        );
        assert_eq!(state.ai_error, None);
    }

    #[test]
    fn run_reply_cancelled_before_any_chunk_stores_ai_error() {
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        let backend = FakeBackend::failing(vec![], AiError::Cancelled);

        let error = run_reply(&mut state, &backend).expect_err("must fail");
        assert_eq!(error, AiError::Cancelled);
        assert_eq!(error.code(), "cancelled");
        assert_eq!(state.messages, vec![ChatMsg::user("hi")]);
        assert_eq!(state.ai_error, Some("AI reply cancelled.".to_string()));
    }

    #[test]
    fn run_reply_history_excludes_local_error_messages() {
        // Error-role messages are local notices (e.g. the missing-key
        // message from `send`): excluded from the history snapshot,
        // but left untouched in the conversation itself.
        let seed = vec![
            ChatMsg::user("a"),
            ChatMsg::error(MISSING_API_KEY_MESSAGE),
            ChatMsg::assistant("b"),
            ChatMsg::error("local only"),
            ChatMsg::user("c"),
        ];
        let mut state = state_with(seed.clone());
        let backend = FakeBackend::ok(vec![
            AiChunk::Text("reply".to_string()),
            AiChunk::Done,
        ]);

        assert_eq!(run_reply(&mut state, &backend), Ok(()));
        assert_eq!(
            backend.seen_history(),
            vec![
                ChatMsg::user("a"),
                ChatMsg::assistant("b"),
                ChatMsg::user("c"),
            ]
        );
        let mut expected = seed;
        expected.push(ChatMsg::assistant("reply"));
        assert_eq!(state.messages, expected);
    }

    #[test]
    fn not_wired_backend_names_the_missing_pieces_and_emits_nothing() {
        let backend = NotWiredAiBackend;
        assert_eq!(backend.name(), "ai (not wired)");

        let mut chunk_count = 0;
        let mut on_chunk = |_: AiChunk| chunk_count += 1;
        let result = backend.stream_reply(&[ChatMsg::user("hi")], &mut on_chunk);
        assert_eq!(chunk_count, 0, "not-wired backend must emit no chunks");

        let message = match result {
            Err(AiError::NotWired(message)) => message,
            other => panic!("expected NotWired, got {other:?}"),
        };
        assert_eq!(message, NOT_WIRED_AI_BACKEND_MESSAGE);
        for needle in ["HTTP client", "ai_settings", "provider", "model", "API key", "api key"]
        {
            assert!(
                message.contains(needle),
                "not-wired message must name {needle:?}: {message}"
            );
        }

        // Through `run_reply`: no chunk streamed, so the failure
        // lands in `ai_error` and no message is appended.
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        let error = run_reply(&mut state, &backend).expect_err("must fail");
        assert_eq!(error.code(), "not-wired");
        assert_eq!(error, AiError::NotWired(message.clone()));
        assert_eq!(state.messages, vec![ChatMsg::user("hi")]);
        assert_eq!(state.ai_error, Some(message));
    }

    #[test]
    fn ai_error_codes_display_and_error_trait() {
        assert_eq!(AiError::NotWired("x".to_string()).code(), "not-wired");
        assert_eq!(AiError::Transport("x".to_string()).code(), "transport");
        assert_eq!(AiError::Cancelled.code(), "cancelled");

        assert_eq!(AiError::NotWired("custom".to_string()).to_string(), "custom");
        assert_eq!(
            AiError::NotWired("  ".to_string()).to_string(),
            NOT_WIRED_AI_BACKEND_MESSAGE
        );
        assert_eq!(AiError::Transport("boom".to_string()).to_string(), "boom");
        assert_eq!(
            AiError::Transport(String::new()).to_string(),
            "AI transport failed."
        );
        assert_eq!(AiError::Cancelled.to_string(), "AI reply cancelled.");

        assert_eq!(AiError::Transport("boom".to_string()).message(), "boom");
        assert_eq!(AiError::Cancelled.message(), "AI reply cancelled.");

        // Usable as a standard error (boxed trait object keeps Display).
        let boxed: Box<dyn std::error::Error> = Box::new(AiError::Cancelled);
        assert_eq!(boxed.to_string(), "AI reply cancelled.");
    }

    #[test]
    fn ai_error_defaults_to_none_and_new_chat_clears_it() {
        assert_eq!(ChatState::default().ai_error, None);
        assert_eq!(configured().ai_error, None);

        let mut state = configured();
        state.ai_error = Some("boom".to_string());
        state.new_chat();
        assert_eq!(state.ai_error, None);
        assert!(state.messages.is_empty());
    }

    // -- send_with_backend / can_send_with_backend (T997 seam)--------------

    #[test]
    fn send_with_backend_happy_path_appends_user_once_and_assistant_reply() {
        let mut state = configured();
        state.draft = "  add a title card  ".to_string();
        let backend = FakeBackend::ok(vec![
            AiChunk::Text("Title ".to_string()),
            AiChunk::Text("added".to_string()),
            AiChunk::Done,
        ]);

        assert_eq!(send_with_backend(&mut state, &backend), Ok(()));

        // Trimmed user turn appended exactly once, no placeholder or
        // missing-key reply from the legacy `send()` path.
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("add a title card"),
                ChatMsg::assistant("Title added"),
            ]
        );
        assert_eq!(
            state
                .messages
                .iter()
                .filter(|m| m.is_user() && m.text == "add a title card")
                .count(),
            1,
            "user turn must be appended once: {:?}",
            state.messages
        );
        assert!(
            state
                .messages
                .iter()
                .all(|m| m.text != NOT_WIRED_MESSAGE && !m.is_error()),
            "no legacy placeholder/error reply: {:?}",
            state.messages
        );
        assert_eq!(state.draft, "", "draft cleared on send");
        assert!(!state.editing_last_user);
        assert_eq!(state.ai_error, None);
        // The user turn was appended before `run_reply` snapshotted
        // its history, and the pending reply is not in that snapshot.
        assert_eq!(
            backend.seen_history(),
            vec![ChatMsg::user("add a title card")]
        );
    }

    #[test]
    fn send_with_backend_edit_staging_sends_edited_text_and_truncates_tail() {
        let mut state = state_with(vec![
            ChatMsg::user("first"),
            ChatMsg::assistant("a1"),
            ChatMsg::user("old ask"),
            ChatMsg::assistant("stale answer"),
            ChatMsg::error("stale error"),
        ]);
        state.draft = "  revised ask  ".to_string();
        state.editing_last_user = true;
        let backend = FakeBackend::ok(vec![
            AiChunk::Text("fresh".to_string()),
            AiChunk::Done,
        ]);

        // Method form delegates to the free function.
        assert_eq!(state.send_with_backend(&backend), Ok(()));

        // Edited (trimmed) text replaces the last user turn — not
        // appended as a new turn — and its whole tail is gone.
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("first"),
                ChatMsg::assistant("a1"),
                ChatMsg::user("revised ask"),
                ChatMsg::assistant("fresh"),
            ]
        );
        assert_eq!(state.draft, "", "draft cleared after staged edit");
        assert!(!state.editing_last_user, "staging flag cleared");
        assert_eq!(state.ai_error, None);
        assert_eq!(
            backend.seen_history(),
            vec![
                ChatMsg::user("first"),
                ChatMsg::assistant("a1"),
                ChatMsg::user("revised ask"),
            ],
            "backend sees the edited turn, never the truncated tail"
        );
    }

    #[test]
    fn send_with_backend_blank_draft_errors_and_appends_nothing() {
        for draft in ["", "   ", "\t\n"] {
            let mut state =
                state_with(vec![ChatMsg::user("hi"), ChatMsg::assistant("reply")]);
            state.draft = draft.to_string();
            state.ai_error = Some("keep error".to_string());
            let before = state.clone();
            let backend = FakeBackend::ok(vec![
                AiChunk::Text("must not arrive".to_string()),
                AiChunk::Done,
            ]);

            let error =
                send_with_backend(&mut state, &backend).expect_err("blank draft must err");
            assert_eq!(error, AiError::Transport("empty message".to_string()));
            assert_eq!(error.code(), "transport");
            assert_eq!(
                state, before,
                "blank draft {draft:?} must change nothing (incl. draft/ai_error)"
            );
            assert!(
                backend.seen_history().is_empty(),
                "backend must not be called for a blank draft"
            );
        }

        // A blank *staged edit* likewise errors without touching the
        // conversation, the draft, or the staging flag.
        let mut state = state_with(vec![ChatMsg::user("hi"), ChatMsg::assistant("reply")]);
        state.draft = "   ".to_string();
        state.editing_last_user = true;
        let before = state.clone();
        let backend = FakeBackend::ok(vec![AiChunk::Text("nope".to_string())]);

        let error = send_with_backend(&mut state, &backend).expect_err("blank edit must err");
        assert_eq!(error, AiError::Transport("empty message".to_string()));
        assert_eq!(state, before, "blank staged edit must change nothing");
        assert!(state.editing_last_user);
        assert!(backend.seen_history().is_empty());
    }

    #[test]
    fn send_with_backend_backend_error_keeps_user_and_sets_ai_error() {
        let mut state = configured();
        state.draft = "do something".to_string();
        // Failure before any text streams: `run_reply` semantics put
        // the display text in `ai_error` and append no message.
        let backend =
            FakeBackend::failing(vec![], AiError::Transport("connection refused".to_string()));

        let error = send_with_backend(&mut state, &backend).expect_err("backend must fail");
        assert_eq!(error, AiError::Transport("connection refused".to_string()));
        assert_eq!(error.code(), "transport");
        assert_eq!(
            state.messages,
            vec![ChatMsg::user("do something")],
            "user turn is kept despite the backend failure"
        );
        assert_eq!(state.ai_error, Some("connection refused".to_string()));
        assert_eq!(state.draft, "", "draft stays cleared on backend error");
        assert!(!state.editing_last_user);
        assert_eq!(
            backend.seen_history(),
            vec![ChatMsg::user("do something")]
        );
    }

    #[test]
    fn send_with_backend_edit_staging_without_user_message_errors_nothing_to_send() {
        // Non-blank draft, but no user turn exists for the staged
        // edit to apply to: `edit_last_user_message` refuses, so the
        // seam returns "nothing to send" and changes nothing.
        let mut state = state_with(vec![ChatMsg::assistant("a"), ChatMsg::error("e")]);
        state.draft = "revised".to_string();
        state.editing_last_user = true;
        let before = state.clone();
        let backend = FakeBackend::ok(vec![AiChunk::Text("nope".to_string())]);

        let error =
            send_with_backend(&mut state, &backend).expect_err("edit without user must err");
        assert_eq!(error, AiError::Transport("nothing to send".to_string()));
        assert_eq!(error.code(), "transport");
        assert_eq!(state, before, "refused edit must change nothing");
        assert!(backend.seen_history().is_empty());
    }

    #[test]
    fn can_send_with_backend_table_is_trimmed_draft_non_blank_only() {
        let cases: [(&str, bool); 5] = [
            ("", false),
            ("   ", false),
            ("\t\n", false),
            ("x", true),
            ("  x y  ", true),
        ];
        for (draft, expected) in cases {
            // Neither the key flag nor the staging flag gates it:
            // the predicate is exactly "trimmed draft non-blank"
            // (same as `ChatState::can_send`).
            for api_key_set in [false, true] {
                for editing_last_user in [false, true] {
                    let mut state =
                        ChatState::with_connection("openai", "gpt-4o", api_key_set);
                    state.draft = draft.to_string();
                    state.editing_last_user = editing_last_user;
                    let before = state.clone();

                    assert_eq!(
                        can_send_with_backend(&state),
                        expected,
                        "draft {draft:?} api_key_set={api_key_set} \
                         editing_last_user={editing_last_user}"
                    );
                    assert_eq!(state.can_send_with_backend(), expected);
                    assert_eq!(state.can_send(), expected);
                    assert_eq!(state, before, "can_send_with_backend is pure");
                }
            }
        }
    }

    // -- message ops: edit / regenerate / clear / counts --------------------

    #[test]
    fn edit_last_user_message_replaces_last_user_and_truncates_tail() {
        let mut state = state_with(vec![
            ChatMsg::user("first"),
            ChatMsg::assistant("a1"),
            ChatMsg::error("e1"),
            ChatMsg::user("second"),
            ChatMsg::assistant("a2"),
            ChatMsg::error("e2"),
        ]);
        state.draft = "typing untouched".to_string();
        state.ai_error = Some("stale".to_string());
        state.editing_last_user = true;

        assert!(edit_last_user_message(&mut state, "  second revised  "));

        // Only the last user turn changed (trimmed); its whole tail
        // (assistant *and* error) is gone, earlier history intact.
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("first"),
                ChatMsg::assistant("a1"),
                ChatMsg::error("e1"),
                ChatMsg::user("second revised"),
            ]
        );
        assert_eq!(
            state.draft, "typing untouched",
            "edit leaves the draft alone"
        );
        assert_eq!(state.ai_error, None);
        assert!(!state.editing_last_user);

        // Method form edits the (new) last user turn the same way.
        assert!(state.edit_last_user_message("second final"));
        assert_eq!(state.messages.len(), 4);
        assert_eq!(state.messages[3], ChatMsg::user("second final"));
    }

    #[test]
    fn edit_last_user_message_rejects_blank_and_no_user_without_changes() {
        for blank in ["", "   ", "\n\t"] {
            let mut state = state_with(vec![ChatMsg::user("hi"), ChatMsg::assistant("reply")]);
            state.draft = "keep draft".to_string();
            state.ai_error = Some("keep error".to_string());
            state.editing_last_user = true;
            let before = state.clone();

            assert!(
                !edit_last_user_message(&mut state, blank),
                "blank {blank:?} must be rejected"
            );
            assert_eq!(state, before, "blank edit must change nothing");
        }

        for messages in [
            vec![],
            vec![ChatMsg::assistant("a")],
            vec![ChatMsg::assistant("a"), ChatMsg::error("e")],
        ] {
            let mut state = state_with(messages);
            state.ai_error = Some("keep error".to_string());
            let before = state.clone();

            assert!(!edit_last_user_message(&mut state, "new text"));
            assert_eq!(state, before, "no-user edit must change nothing");
        }
    }

    #[test]
    fn regenerate_last_reply_keeps_last_user_and_removes_assistant_and_error_tail() {
        let mut state = state_with(vec![
            ChatMsg::user("first"),
            ChatMsg::assistant("a1"),
            ChatMsg::error("e1"),
            ChatMsg::user("second"),
            ChatMsg::assistant("a2"),
            ChatMsg::error("e2"),
        ]);
        state.draft = "keep draft".to_string();
        state.ai_error = Some("stale".to_string());

        assert!(regenerate_last_reply(&mut state));

        // Everything up to and including the last user turn survives
        // (including the earlier error); only its assistant+error
        // tail is removed.
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("first"),
                ChatMsg::assistant("a1"),
                ChatMsg::error("e1"),
                ChatMsg::user("second"),
            ]
        );
        assert_eq!(state.draft, "keep draft");
        assert_eq!(state.ai_error, None);

        // Already ending at the user turn: still `true` (idempotent
        // preparation for `run_reply`), removes nothing. Method form.
        assert!(state.regenerate_last_reply());
        assert_eq!(state.messages.len(), 4);
        assert_eq!(state.last_message(), Some(&ChatMsg::user("second")));
    }

    #[test]
    fn regenerate_last_reply_without_user_message_is_false() {
        for messages in [
            vec![],
            vec![ChatMsg::assistant("a")],
            vec![ChatMsg::error("e"), ChatMsg::assistant("a")],
        ] {
            let mut state = state_with(messages);
            state.ai_error = Some("keep error".to_string());
            let before = state.clone();

            assert!(!regenerate_last_reply(&mut state));
            assert_eq!(state, before, "no-user regenerate must change nothing");
        }
    }

    #[test]
    fn truncate_chat_from_keeps_prefix_returns_removed_and_touches_messages_only() {
        let mut state = state_with(vec![
            ChatMsg::user("u1"),
            ChatMsg::assistant("a1"),
            ChatMsg::error("e1"),
            ChatMsg::user("u2"),
            ChatMsg::assistant("a2"),
        ]);
        state.provider = "sentinel-provider".to_string();
        state.model = "sentinel-model".to_string();
        state.draft = "keep draft".to_string();
        state.ai_error = Some("keep error".to_string());
        state.editing_last_user = true;
        state.send_requested = true;

        assert_eq!(truncate_chat_from(&mut state, 3), 2);

        // Exactly the prefix before `index` survives, in order.
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("u1"),
                ChatMsg::assistant("a1"),
                ChatMsg::error("e1"),
            ]
        );
        // Messages only: every other field is untouched (notably
        // `draft` and `ai_error`, which `new_chat` would clear and
        // edit/regenerate would clear respectively).
        assert_eq!(state.draft, "keep draft");
        assert_eq!(state.ai_error, Some("keep error".to_string()));
        assert!(state.editing_last_user);
        assert!(state.send_requested);
        assert_eq!(state.provider, "sentinel-provider");
        assert_eq!(state.model, "sentinel-model");
        assert!(state.api_key_set);
    }

    #[test]
    fn truncate_chat_from_at_or_beyond_len_removes_nothing() {
        for index in [3usize, 4, usize::MAX] {
            let mut state = state_with(vec![
                ChatMsg::user("u1"),
                ChatMsg::assistant("a1"),
                ChatMsg::error("e1"),
            ]);
            state.draft = "keep draft".to_string();
            state.ai_error = Some("keep error".to_string());
            let before = state.clone();

            assert_eq!(
                truncate_chat_from(&mut state, index),
                0,
                "index {index} >= len must remove nothing"
            );
            assert_eq!(state, before, "index {index} must change nothing");
        }

        // Empty conversation: any index (including 0) removes nothing.
        let mut empty = state_with(vec![]);
        empty.ai_error = Some("keep error".to_string());
        let before = empty.clone();
        assert_eq!(truncate_chat_from(&mut empty, 0), 0);
        assert_eq!(truncate_chat_from(&mut empty, usize::MAX), 0);
        assert_eq!(empty, before);
    }

    #[test]
    fn truncate_chat_from_zero_clears_all_messages_but_nothing_else() {
        let mut state = state_with(vec![
            ChatMsg::user("u1"),
            ChatMsg::assistant("a1"),
            ChatMsg::error("e1"),
        ]);
        state.draft = "keep draft".to_string();
        state.ai_error = Some("keep error".to_string());

        assert_eq!(truncate_chat_from(&mut state, 0), 3);
        assert!(state.messages.is_empty());
        assert_eq!(state.draft, "keep draft");
        assert_eq!(state.ai_error, Some("keep error".to_string()));
    }

    #[test]
    fn truncate_chat_from_drops_tool_cards_with_removed_messages() {
        let mut state = state_with(vec![
            ChatMsg::user("Make it vertical"),
            ChatMsg::assistant("").with_tool_card(ToolCallCard::new(
                "apply_vertical_crop",
                "crop to 9:16",
                ToolCallStatus::Done,
            )),
            ChatMsg::user("and resize it"),
            ChatMsg::assistant("Resizing.").with_tool_card(ToolCallCard::new(
                "resize_frame",
                "",
                ToolCallStatus::Running,
            )),
        ]);
        assert_eq!(chat_tool_call_count(&state), 2);
        assert_eq!(last_tool_call_index(&state), Some(3));

        // Truncating at the second user turn drops the tail card
        // with its message; the surviving prefix card still counts.
        assert_eq!(truncate_chat_from(&mut state, 2), 2);
        assert_eq!(chat_tool_call_count(&state), 1);
        assert_eq!(last_tool_call_index(&state), Some(1));
        assert_eq!(
            last_tool_call(&state).unwrap().name,
            "apply_vertical_crop"
        );

        // Truncating before the remaining card drops it too.
        assert_eq!(truncate_chat_from(&mut state, 1), 1);
        assert_eq!(chat_tool_call_count(&state), 0);
        assert_eq!(last_tool_call(&state), None);
        assert_eq!(last_tool_call_index(&state), None);
    }

    #[test]
    fn message_count_by_role_counts_each_role_without_mutating() {
        assert_eq!(message_count_by_role(&ChatState::default()), (0, 0, 0));
        assert_eq!(ChatState::default().message_count_by_role(), (0, 0, 0));

        let state = state_with(vec![
            ChatMsg::user("u1"),
            ChatMsg::assistant("a1"),
            ChatMsg::error("e1"),
            ChatMsg::user("u2"),
            ChatMsg::user("u3"),
            ChatMsg::assistant("a2"),
        ]);
        let before = state.clone();

        // (user, assistant, error), in that order.
        assert_eq!(message_count_by_role(&state), (3, 2, 1));
        assert_eq!(state.message_count_by_role(), (3, 2, 1));
        assert_eq!(state, before, "counting is pure");
    }

    #[test]
    fn last_message_and_last_assistant_text_empty_and_user_only() {
        let empty = ChatState::default();
        assert_eq!(last_message(&empty), None);
        assert_eq!(last_assistant_text(&empty), None);
        // Method form agrees on empty.
        assert_eq!(empty.last_message(), None);

        let user_only = state_with(vec![ChatMsg::user("u1"), ChatMsg::user("u2")]);
        assert_eq!(last_message(&user_only), Some(&ChatMsg::user("u2")));
        assert_eq!(last_message(&user_only), user_only.last_message());
        assert_eq!(
            last_assistant_text(&user_only),
            None,
            "no assistant turn yet"
        );
    }

    #[test]
    fn last_assistant_text_scans_reverse_for_most_recent_assistant() {
        let state = state_with(vec![
            ChatMsg::assistant("a1"),
            ChatMsg::user("u2"),
            ChatMsg::assistant("a2"),
            ChatMsg::error("e1"),
            ChatMsg::user("u3"),
        ]);
        let before = state.clone();

        // Trailing user/error turns are skipped; newest assistant wins.
        assert_eq!(last_assistant_text(&state), Some("a2"));
        assert_eq!(last_message(&state), Some(&ChatMsg::user("u3")));
        assert_eq!(state, before, "lookups are pure");
    }

    #[test]
    fn last_assistant_text_tool_card_assistant_counts_role_based() {
        // Pin: selection is role-based only — an assistant carrying a
        // ToolCallCard (even with empty text) still counts, and its
        // text is returned verbatim.
        let card = ToolCallCard::new("resize_frame", "", ToolCallStatus::Running);
        let state = state_with(vec![
            ChatMsg::user("Make it vertical"),
            ChatMsg::assistant("plain earlier reply"),
            ChatMsg::assistant("Resizing.").with_tool_card(card.clone()),
            ChatMsg::user("and then?"),
        ]);
        assert_eq!(last_assistant_text(&state), Some("Resizing."));
        assert!(
            last_message(&state).unwrap().is_user(),
            "trailing user turn is still the last message"
        );

        // Empty-text tool-card assistant counts too: `Some("")`, not
        // `None`, and not skipped for an earlier plain assistant reply.
        let empty_text = state_with(vec![
            ChatMsg::assistant("earlier").with_tool_card(card.clone()),
            ChatMsg::assistant("").with_tool_card(card),
        ]);
        assert_eq!(last_assistant_text(&empty_text), Some(""));
    }

    #[test]
    fn last_user_text_empty_and_assistant_only() {
        let empty = ChatState::default();
        assert_eq!(last_user_text(&empty), None);
        // Method form agrees on empty.
        assert_eq!(empty.last_message(), None);

        let assistant_only = state_with(vec![
            ChatMsg::assistant("a1"),
            ChatMsg::assistant("a2"),
        ]);
        assert_eq!(
            last_user_text(&assistant_only),
            None,
            "no user turn yet"
        );
    }

    #[test]
    fn last_user_text_scans_reverse_for_most_recent_user() {
        let state = state_with(vec![
            ChatMsg::user("u1"),
            ChatMsg::assistant("a1"),
            ChatMsg::user("u2"),
            ChatMsg::error("e1"),
            ChatMsg::assistant("a2"),
        ]);
        let before = state.clone();

        // Trailing assistant/error turns are skipped; newest user wins.
        assert_eq!(last_user_text(&state), Some("u2"));
        assert_eq!(last_message(&state), Some(&ChatMsg::assistant("a2")));
        assert_eq!(state, before, "lookups are pure");
    }

    #[test]
    fn last_user_text_tool_card_user_counts_role_based() {
        // Pin: selection is role-based only — a user carrying a
        // ToolCallCard (even with empty text) still counts, and its
        // text is returned verbatim.
        let card = ToolCallCard::new("resize_frame", "", ToolCallStatus::Running);
        let state = state_with(vec![
            ChatMsg::assistant("plain earlier reply"),
            ChatMsg::user("earlier ask"),
            ChatMsg::user("Resizing.").with_tool_card(card.clone()),
            ChatMsg::assistant("and then?"),
        ]);
        assert_eq!(last_user_text(&state), Some("Resizing."));
        assert!(
            last_message(&state).unwrap().is_assistant(),
            "trailing assistant turn is still the last message"
        );

        // Empty-text tool-card user counts too: `Some("")`, not
        // `None`, and not skipped for an earlier plain user message.
        let empty_text = state_with(vec![
            ChatMsg::user("earlier").with_tool_card(card.clone()),
            ChatMsg::user("").with_tool_card(card),
        ]);
        assert_eq!(last_user_text(&empty_text), Some(""));
    }

    #[test]
    fn last_error_text_empty_and_no_error() {
        let empty = ChatState::default();
        assert_eq!(last_error_text(&empty), None);

        let no_error = state_with(vec![
            ChatMsg::user("u1"),
            ChatMsg::assistant("a1"),
            ChatMsg::user("u2"),
        ]);
        assert_eq!(
            last_error_text(&no_error),
            None,
            "no error turn yet"
        );

        // The `ai_error` slot is not a message: it alone never
        // surfaces here (only scanned `Error` messages count).
        let mut ai_error_only = state_with(vec![ChatMsg::user("u1")]);
        ai_error_only.ai_error = Some("panel error".to_string());
        assert_eq!(last_error_text(&ai_error_only), None);
        assert_eq!(chat_error_count(&ai_error_only), 0);
    }

    #[test]
    fn last_error_text_scans_reverse_for_most_recent_error() {
        let state = state_with(vec![
            ChatMsg::error("e1"),
            ChatMsg::user("u1"),
            ChatMsg::error("e2"),
            ChatMsg::assistant("a1"),
            ChatMsg::user("u2"),
        ]);
        let before = state.clone();

        // Trailing user/assistant turns are skipped; newest error wins.
        assert_eq!(last_error_text(&state), Some("e2"));
        assert_eq!(last_message(&state), Some(&ChatMsg::user("u2")));
        assert_eq!(state, before, "lookups are pure");
    }

    #[test]
    fn last_error_text_tool_card_error_counts_role_based() {
        // Pin: selection is role-based only — an error carrying a
        // ToolCallCard (even with empty text) still counts, and its
        // text is returned verbatim.
        let card = ToolCallCard::new("resize_frame", "", ToolCallStatus::Running);
        let state = state_with(vec![
            ChatMsg::assistant("plain earlier reply"),
            ChatMsg::error("earlier failure"),
            ChatMsg::error("Resizing failed.").with_tool_card(card.clone()),
            ChatMsg::user("and then?"),
        ]);
        assert_eq!(last_error_text(&state), Some("Resizing failed."));
        assert!(
            last_message(&state).unwrap().is_user(),
            "trailing user turn is still the last message"
        );

        // Empty-text tool-card error counts too: `Some("")`, not
        // `None`, and not skipped for an earlier plain error message.
        let empty_text = state_with(vec![
            ChatMsg::error("earlier").with_tool_card(card.clone()),
            ChatMsg::error("").with_tool_card(card),
        ]);
        assert_eq!(last_error_text(&empty_text), Some(""));
    }

    #[test]
    fn chat_error_count_counts_only_errors_without_mutating() {
        assert_eq!(chat_error_count(&ChatState::default()), 0);

        let no_error = state_with(vec![ChatMsg::user("u1"), ChatMsg::assistant("a1")]);
        assert_eq!(chat_error_count(&no_error), 0);

        let state = state_with(vec![
            ChatMsg::user("u1"),
            ChatMsg::assistant("a1"),
            ChatMsg::error("e1"),
            ChatMsg::user("u2"),
            ChatMsg::user("u3"),
            ChatMsg::assistant("a2"),
            ChatMsg::error("e2"),
        ]);
        let before = state.clone();

        // Third element of `message_count_by_role`, and nothing else.
        assert_eq!(chat_error_count(&state), 2);
        assert_eq!(chat_error_count(&state), message_count_by_role(&state).2);
        assert_eq!(state, before, "counting is pure");
    }

    #[test]
    fn chat_tool_calls_mixed_fixture_and_empty() {
        // Empty conversation: 0 / no calls.
        assert_eq!(chat_tool_call_count(&ChatState::default()), 0);
        assert!(chat_tool_calls(&ChatState::default()).is_empty());

        let state = state_with(vec![
            ChatMsg::user("Make it vertical"),
            ChatMsg::assistant("").with_tool_card(ToolCallCard::new(
                "apply_vertical_crop",
                "crop to 9:16",
                ToolCallStatus::Done,
            )),
            ChatMsg::assistant("plain reply, no card"),
            ChatMsg::assistant("Resizing.").with_tool_card(ToolCallCard::new(
                "resize_frame",
                "",
                ToolCallStatus::Running,
            )),
            ChatMsg::error("plain error, no card"),
        ]);
        let before = state.clone();

        assert_eq!(chat_tool_call_count(&state), 2);
        let calls = chat_tool_calls(&state);
        assert_eq!(calls.len(), chat_tool_call_count(&state));
        assert_eq!(calls.len(), 2);
        // Message indices skip the card-less turns; refs borrow the
        // cards stored on those messages.
        assert_eq!(calls[0].0, 1);
        assert_eq!(calls[0].1.name, "apply_vertical_crop");
        assert_eq!(calls[0].1.status, ToolCallStatus::Done);
        assert!(std::ptr::eq(
            calls[0].1,
            tool_card_for_message(&state.messages[1]).unwrap()
        ));
        assert_eq!(calls[1].0, 3);
        assert_eq!(calls[1].1.name, "resize_frame");
        assert_eq!(calls[1].1.status, ToolCallStatus::Running);
        assert!(std::ptr::eq(
            calls[1].1,
            tool_card_for_message(&state.messages[3]).unwrap()
        ));
        drop(calls);
        assert_eq!(state, before, "counting is pure");
    }

    #[test]
    fn last_tool_call_mixed_fixture_and_empty() {
        // Empty conversation: no call / no index.
        assert_eq!(last_tool_call(&ChatState::default()), None);
        assert_eq!(last_tool_call_index(&ChatState::default()), None);

        // Card-less conversation (mixed roles): still `None`.
        let no_cards = state_with(vec![
            ChatMsg::user("Make it vertical"),
            ChatMsg::assistant("plain reply, no card"),
            ChatMsg::error("plain error, no card"),
        ]);
        assert_eq!(last_tool_call(&no_cards), None);
        assert_eq!(last_tool_call_index(&no_cards), None);

        // Mixed fixture mirroring `chat_tool_calls_mixed_fixture_and_empty`:
        // cards at indices 1 and 3, plain turns elsewhere (including a
        // trailing plain error that must not hide the last card).
        let state = state_with(vec![
            ChatMsg::user("Make it vertical"),
            ChatMsg::assistant("").with_tool_card(ToolCallCard::new(
                "apply_vertical_crop",
                "crop to 9:16",
                ToolCallStatus::Done,
            )),
            ChatMsg::assistant("plain reply, no card"),
            ChatMsg::assistant("Resizing.").with_tool_card(ToolCallCard::new(
                "resize_frame",
                "",
                ToolCallStatus::Running,
            )),
            ChatMsg::error("plain error, no card"),
        ]);
        let before = state.clone();

        // Reverse scan finds the newest card (index 3), borrowing the
        // card stored on that message.
        let card = last_tool_call(&state).unwrap();
        assert_eq!(card.name, "resize_frame");
        assert_eq!(card.args_summary, "");
        assert_eq!(card.status, ToolCallStatus::Running);
        assert!(std::ptr::eq(
            card,
            tool_card_for_message(&state.messages[3]).unwrap()
        ));
        assert_eq!(last_tool_call_index(&state), Some(3));

        // Agrees with the last entry of `chat_tool_calls`.
        let calls = chat_tool_calls(&state);
        assert_eq!(
            last_tool_call_index(&state),
            calls.last().map(|(index, _)| *index)
        );
        assert!(std::ptr::eq(card, calls.last().unwrap().1));
        drop(calls);
        assert_eq!(state, before, "lookup is pure");

        // Only one (earlier) card: trailing plain turns don't hide it.
        let single = state_with(vec![
            ChatMsg::assistant("").with_tool_card(ToolCallCard::new(
                "apply_vertical_crop",
                "crop to 9:16",
                ToolCallStatus::Done,
            )),
            ChatMsg::user("and then?"),
        ]);
        assert_eq!(last_tool_call_index(&single), Some(0));
        assert_eq!(
            last_tool_call(&single).unwrap().name,
            "apply_vertical_crop"
        );
    }

    #[test]
    fn clear_conversation_preserves_connection_settings_sentinels() {
        // Distinctive non-default connection values: resetting to
        // `ChatState::default()` instead of preserving the fields
        // would fail every assertion below.
        let mut state = ChatState::new();
        state.provider = "sentinel-provider".to_string();
        state.model = "sentinel-model".to_string();
        state.api_key_set = true;
        state.messages = vec![ChatMsg::user("hi"), ChatMsg::assistant("reply")];
        state.draft = "draft".to_string();
        state.ai_error = Some("boom".to_string());
        state.editing_last_user = true;

        clear_conversation(&mut state);

        assert!(state.messages.is_empty());
        assert_eq!(state.draft, "");
        assert_eq!(state.ai_error, None);
        assert!(!state.editing_last_user);
        assert_eq!(state.provider, "sentinel-provider");
        assert_eq!(state.model, "sentinel-model");
        assert!(state.api_key_set);

        // Method form (reuse of `new_chat`) preserves them likewise.
        let mut state = ChatState::new();
        state.provider = "other-provider".to_string();
        state.model = "other-model".to_string();
        state.api_key_set = true;
        state.messages = vec![ChatMsg::error("e")];
        state.draft = "draft".to_string();
        state.ai_error = Some("boom".to_string());
        state.editing_last_user = true;

        state.clear_conversation();

        assert!(state.messages.is_empty());
        assert_eq!(state.draft, "");
        assert_eq!(state.ai_error, None);
        assert!(!state.editing_last_user);
        assert_eq!(state.provider, "other-provider");
        assert_eq!(state.model, "other-model");
        assert!(state.api_key_set);
    }

    #[test]
    fn edit_and_regenerate_pair_with_run_reply_for_fresh_replies() {
        // Edit + run_reply: the stale reply is gone from both the
        // conversation and the history handed to the backend.
        let mut state = state_with(vec![
            ChatMsg::user("old ask"),
            ChatMsg::assistant("stale answer"),
        ]);
        assert!(edit_last_user_message(&mut state, "new ask"));
        let backend = FakeBackend::ok(vec![
            AiChunk::Text("fresh".to_string()),
            AiChunk::Done,
        ]);
        assert_eq!(run_reply(&mut state, &backend), Ok(()));
        assert_eq!(
            state.messages,
            vec![ChatMsg::user("new ask"), ChatMsg::assistant("fresh")]
        );
        assert_eq!(backend.seen_history(), vec![ChatMsg::user("new ask")]);

        // Regenerate + run_reply: same pairing, prompt kept verbatim.
        let mut state = state_with(vec![
            ChatMsg::user("ask"),
            ChatMsg::assistant("stale"),
            ChatMsg::error("boom"),
        ]);
        assert!(regenerate_last_reply(&mut state));
        let backend = FakeBackend::ok(vec![
            AiChunk::Text("regen".to_string()),
            AiChunk::Done,
        ]);
        assert_eq!(run_reply(&mut state, &backend), Ok(()));
        assert_eq!(
            state.messages,
            vec![ChatMsg::user("ask"), ChatMsg::assistant("regen")]
        );
        assert_eq!(backend.seen_history(), vec![ChatMsg::user("ask")]);
    }

    // -- conversation export: markdown / plain ------------------------------

    #[test]
    fn export_markdown_mixed_roles_including_error_golden() {
        let state = state_with(vec![
            ChatMsg::user("Make it vertical"),
            ChatMsg::assistant("Done — 9:16 export queued."),
            ChatMsg::error("No API key is set."),
            ChatMsg::user("Thanks"),
        ]);
        let before = state.clone();

        // Header, `## User`/`## Assistant`/`## Error` headings (error
        // messages are included with their text, unlike `run_reply`'s
        // provider history), blank-line separators, trailing newline.
        // The `AiChatState` alias is the same type (T719).
        let alias: &AiChatState = &state;
        assert_eq!(
            export_conversation_markdown(alias),
            "# AI Conversation\n\
             \n\
             ## User\n\
             \n\
             Make it vertical\n\
             \n\
             ## Assistant\n\
             \n\
             Done — 9:16 export queued.\n\
             \n\
             ## Error\n\
             \n\
             No API key is set.\n\
             \n\
             ## User\n\
             \n\
             Thanks\n"
        );
        // Method form agrees with the free function.
        assert_eq!(
            state.export_conversation_markdown(),
            export_conversation_markdown(&state)
        );
        assert_eq!(state, before, "export is pure");
    }

    #[test]
    fn export_markdown_empty_conversation_is_header_only() {
        assert_eq!(
            export_conversation_markdown(&ChatState::default()),
            "# AI Conversation\n"
        );
        assert_eq!(
            export_conversation_markdown(&configured()),
            "# AI Conversation\n"
        );
        assert_eq!(
            ChatState::default().export_conversation_markdown(),
            "# AI Conversation\n"
        );
    }

    #[test]
    fn export_markdown_text_passes_through_unescaped() {
        // Documented passthrough: no trimming or escaping, so markdown
        // characters in a body (including a `#` at a line start and a
        // literal backslash) survive verbatim in the export.
        let state = state_with(vec![
            ChatMsg::user("# Title *em* [x](y) `code` | pipe \\ slash"),
            ChatMsg::assistant("**bold**\n#not-a-real-heading\n- [ ] unchecked"),
        ]);

        assert_eq!(
            export_conversation_markdown(&state),
            "# AI Conversation\n\
             \n\
             ## User\n\
             \n\
             # Title *em* [x](y) `code` | pipe \\ slash\n\
             \n\
             ## Assistant\n\
             \n\
             **bold**\n\
             #not-a-real-heading\n\
             - [ ] unchecked\n"
        );
    }

    #[test]
    fn export_plain_mixed_roles_golden() {
        let state = state_with(vec![
            ChatMsg::user("Make it vertical"),
            ChatMsg::assistant("Done."),
            ChatMsg::error("No API key is set."),
        ]);
        let before = state.clone();

        // One `{label}: {text}\n` entry per message (`You`, not the
        // markdown heading's `User`), errors included, no header.
        assert_eq!(
            export_conversation_plain(&state),
            "You: Make it vertical\nAssistant: Done.\nError: No API key is set.\n"
        );
        assert_eq!(
            state.export_conversation_plain(),
            export_conversation_plain(&state)
        );
        assert_eq!(state, before, "export is pure");
    }

    #[test]
    fn export_plain_empty_and_newlines_preserved() {
        // Empty conversation: empty string (no header in plain form).
        assert_eq!(export_conversation_plain(&ChatState::default()), "");
        assert_eq!(configured().export_conversation_plain(), "");

        // Text newlines are preserved as-is: the label prefix appears
        // only on the message's first line; no escaping or trimming.
        let state = state_with(vec![
            ChatMsg::user("line one\nline two"),
            ChatMsg::assistant("# raw *markdown* stays"),
            ChatMsg::error("boom\nsecond line"),
        ]);
        assert_eq!(
            export_conversation_plain(&state),
            "You: line one\nline two\n\
             Assistant: # raw *markdown* stays\n\
             Error: boom\nsecond line\n"
        );
    }

    #[test]
    fn export_includes_local_error_from_send_without_key() {
        // The missing-key error appended by `send` is a message, so
        // both exports carry it (and never grow an assistant reply).
        let mut state = ChatState::new();
        state.draft = "Make it vertical".to_string();
        assert!(state.send());

        assert_eq!(
            export_conversation_markdown(&state),
            format!(
                "# AI Conversation\n\n## User\n\nMake it vertical\n\n## Error\n\n{MISSING_API_KEY_MESSAGE}\n"
            )
        );
        assert_eq!(
            export_conversation_plain(&state),
            format!("You: Make it vertical\nError: {MISSING_API_KEY_MESSAGE}\n")
        );
    }

    #[test]
    fn export_terminating_newline_follows_verbatim_text() {
        // The appended terminator comes after the verbatim text: a
        // text already ending in `\n` yields a blank line. Documented
        // passthrough, not trimming.
        let state = state_with(vec![ChatMsg::user("hi\n")]);
        assert_eq!(
            export_conversation_markdown(&state),
            "# AI Conversation\n\n## User\n\nhi\n\n"
        );
        assert_eq!(export_conversation_plain(&state), "You: hi\n\n");
    }

    // -- chat export: export_chat_markdown / export_chat_text --------------

    #[test]
    fn export_chat_empty_state_is_header_only() {
        // Markdown: exactly the "# AI Chat" header plus its blank
        // line. Plain: empty string (no header). Method forms agree.
        assert_eq!(export_chat_markdown(&ChatState::default()), "# AI Chat\n\n");
        assert_eq!(export_chat_markdown(&configured()), "# AI Chat\n\n");
        assert_eq!(ChatState::default().export_chat_markdown(), "# AI Chat\n\n");
        assert_eq!(export_chat_text(&ChatState::default()), "");
        assert_eq!(configured().export_chat_text(), "");
    }

    #[test]
    fn export_chat_mixed_roles_exact() {
        let state = state_with(vec![
            ChatMsg::user("Make it vertical"),
            ChatMsg::assistant("Done."),
            ChatMsg::error("No API key is set."),
        ]);
        let before = state.clone();

        // `## You` / `## Assistant` / `## Error` headings (via
        // `ChatRole::label`), blank-line separated blocks, each block
        // terminated by a blank line.
        assert_eq!(
            export_chat_markdown(&state),
            "# AI Chat\n\n## You\n\nMake it vertical\n\n## Assistant\n\nDone.\n\n## Error\n\nNo API key is set.\n\n"
        );
        assert_eq!(
            export_chat_text(&state),
            "You: Make it vertical\nAssistant: Done.\nError: No API key is set.\n"
        );
        assert_eq!(state.export_chat_markdown(), export_chat_markdown(&state));
        assert_eq!(state.export_chat_text(), export_chat_text(&state));
        assert_eq!(state, before, "export is pure");
    }

    #[test]
    fn export_chat_error_role_exact() {
        // Error-role messages are included in both forms.
        let state = state_with(vec![ChatMsg::error("boom")]);
        assert_eq!(
            export_chat_markdown(&state),
            "# AI Chat\n\n## Error\n\nboom\n\n"
        );
        assert_eq!(export_chat_text(&state), "Error: boom\n");
    }

    #[test]
    fn export_chat_tool_card_rendering() {
        let state = state_with(vec![
            // Tool-card-only message (empty text): represented by its
            // card heading and args-summary line alone.
            ChatMsg::assistant("").with_tool_card(ToolCallCard::new(
                "apply_vertical_crop",
                "crop to 9:16",
                ToolCallStatus::Done,
            )),
            // Card with empty args summary: no args line, then body.
            ChatMsg::assistant("Cropped.").with_tool_card(ToolCallCard::new(
                "resize_frame",
                "",
                ToolCallStatus::Running,
            )),
            // Card with both args summary and body text.
            ChatMsg::assistant("Trimmed.").with_tool_card(ToolCallCard::new(
                "trim_timeline",
                "0-5s",
                ToolCallStatus::Pending,
            )),
        ]);
        let before = state.clone();

        assert_eq!(
            export_chat_markdown(&state),
            "# AI Chat\n\n## Tool: apply_vertical_crop (Done)\ncrop to 9:16\n\n## Tool: resize_frame (Running)\n\nCropped.\n\n## Tool: trim_timeline (Pending)\n0-5s\n\nTrimmed.\n\n"
        );
        assert_eq!(
            export_chat_text(&state),
            "Tool: apply_vertical_crop (Done): crop to 9:16\nTool: resize_frame (Running): Cropped.\nTool: trim_timeline (Pending): 0-5s — Trimmed.\n"
        );
        assert_eq!(state.export_chat_markdown(), export_chat_markdown(&state));
        assert_eq!(state.export_chat_text(), export_chat_text(&state));
        assert_eq!(state, before, "export is pure");
    }

    // -- per-message copy: message_copy_text --------------------------------

    #[test]
    fn message_copy_text_table() {
        let crop = ToolCallCard::new(
            "apply_vertical_crop",
            "crop to 9:16",
            ToolCallStatus::Done,
        );
        let cases: Vec<(ChatMsg, Option<String>)> = vec![
            // Assistant and user turns copy their text verbatim.
            (
                ChatMsg::assistant("Done — 9:16 with title."),
                Some("Done — 9:16 with title.".to_string()),
            ),
            (
                ChatMsg::user("Make it vertical"),
                Some("Make it vertical".to_string()),
            ),
            // Verbatim: surrounding whitespace on real content is kept.
            (
                ChatMsg::assistant("  padded  "),
                Some("  padded  ".to_string()),
            ),
            // Empty / whitespace-only plain turns: no button.
            (ChatMsg::assistant(""), None),
            (ChatMsg::user("   "), None),
            // Error turns without a card: no per-message button
            // (the whole-conversation exports still include them).
            (ChatMsg::error("boom"), None),
            (ChatMsg::error(""), None),
            // Tool card with empty text: name + status + args summary,
            // in the same single-line form as `export_chat_text`.
            (
                ChatMsg::assistant("").with_tool_card(crop.clone()),
                Some("Tool: apply_vertical_crop (Done): crop to 9:16".to_string()),
            ),
            // Card with empty args and body text: text is the part.
            (
                ChatMsg::assistant("Cropped.").with_tool_card(ToolCallCard::new(
                    "resize_frame",
                    "",
                    ToolCallStatus::Running,
                )),
                Some("Tool: resize_frame (Running): Cropped.".to_string()),
            ),
            // Card with both args summary and text: joined with " — ".
            (
                ChatMsg::assistant("Trimmed.").with_tool_card(ToolCallCard::new(
                    "trim_timeline",
                    "0-5s",
                    ToolCallStatus::Pending,
                )),
                Some("Tool: trim_timeline (Pending): 0-5s — Trimmed.".to_string()),
            ),
            // Name-only card: bare `Tool:` prefix, no trailing colon.
            (
                ChatMsg::assistant("").with_tool_card(ToolCallCard::new(
                    "trim_timeline",
                    "",
                    ToolCallStatus::Pending,
                )),
                Some("Tool: trim_timeline (Pending)".to_string()),
            ),
            // A card is the content, so it copies regardless of role.
            (
                ChatMsg::error("").with_tool_card(crop.clone()),
                Some("Tool: apply_vertical_crop (Done): crop to 9:16".to_string()),
            ),
            // Fully blank cards: nothing worth copying, no button.
            (
                ChatMsg::assistant("").with_tool_card(ToolCallCard::new(
                    "",
                    "",
                    ToolCallStatus::Pending,
                )),
                None,
            ),
            (
                ChatMsg::assistant("  ").with_tool_card(ToolCallCard::new(
                    "  ",
                    "  ",
                    ToolCallStatus::Pending,
                )),
                None,
            ),
        ];
        for (msg, expected) in cases {
            assert_eq!(message_copy_text(&msg), expected, "msg: {msg:?}");
        }
    }

    #[test]
    fn message_copy_render_without_clicks_mutates_nothing() {
        // The Copy buttons (present on the user/assistant/tool-card
        // rows, absent on the blank/error rows) are pure widgets: a
        // clickless render through the panel entry point must not
        // mutate state, exactly like the pre-existing render smokes.
        let ctx = Context::default();
        let mut state = state_with(vec![
            ChatMsg::user("Make it vertical"),
            ChatMsg::assistant("Done — 9:16 with title."),
            ChatMsg::assistant("").with_tool_card(ToolCallCard::new(
                "apply_vertical_crop",
                "crop to 9:16",
                ToolCallStatus::Done,
            )),
            ChatMsg::assistant(""),
            ChatMsg::error(MISSING_API_KEY_MESSAGE),
        ]);
        let before = state.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            show_ai_chat_panel(ctx, &mut state);
        });
        assert_eq!(state, before, "clickless Copy render must be pure");
    }

    // -- non-blocking worker: spawn + poll -----------------------------------
    //
    // Loopback server mirrors `ai_http::tests::serve_once`: one
    // canned response on an ephemeral port, request captured, 5 s
    // server read bound. Polls run against a 5 s deadline so a
    // broken worker fails the test instead of hanging it.

    use crate::ai_http::{AiProviderKind, HttpAiBackend};
    use std::io::{BufRead, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    fn serve_once_worker(response: String) -> (u16, thread::JoinHandle<String>) {
        use std::io::BufReader;
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test listener");
        let port = listener.local_addr().expect("listener port").port();
        let handle = thread::spawn(move || {
            let (mut stream, _peer) = listener.accept().expect("accept test client");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("server read timeout");
            let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
            let mut captured = String::new();
            let mut content_length: usize = 0;
            loop {
                let mut line = String::new();
                let read = reader.read_line(&mut line).expect("read request line");
                if read == 0 {
                    break;
                }
                let done = line == "\r\n" || line == "\n";
                if let Some((name, value)) = line.split_once(':') {
                    if name.trim().eq_ignore_ascii_case("content-length") {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
                captured.push_str(&line);
                if done {
                    break;
                }
            }
            let mut body = vec![0u8; content_length];
            reader.read_exact(&mut body).expect("read request body");
            captured.push_str(&String::from_utf8_lossy(&body));
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
            captured
        });
        (port, handle)
    }

    fn canned_worker_response(status_line: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn closed_worker_port() -> u16 {
        // Bind then drop to get a (very likely) closed port.
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        listener.local_addr().expect("addr").port()
    }

    fn worker_backend(base_url: String) -> HttpAiBackend {
        HttpAiBackend::new(
            base_url,
            "test-model",
            Some("test-key".to_string()),
            AiProviderKind::OpenAi,
        )
    }

    /// Poll (non-blocking `poll_reply` each round) until a terminal
    /// reply is applied or the deadline passes.
    fn poll_until_applied(
        state: &mut ChatState,
        rx: &mut Option<Receiver<BackendReply>>,
        timeout: Duration,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if poll_reply(state, rx) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn spawn_backend_reply_loopback_poll_applies_assistant_reply() {
        let body = r#"{"choices":[{"message":{"content":"ready from worker"}}]}"#;
        let (port, server) = serve_once_worker(canned_worker_response("200 OK", body));
        let backend = worker_backend(format!("http://127.0.0.1:{port}/v1"));
        let mut state = state_with(vec![ChatMsg::user("hi")]);

        let mut rx = Some(spawn_backend_reply(backend, state.messages.clone()));
        assert!(
            poll_until_applied(&mut state, &mut rx, Duration::from_secs(5)),
            "reply must arrive within the timeout: {state:?}"
        );

        assert!(rx.is_none(), "receiver cleared once applied");
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("hi"),
                ChatMsg::assistant("ready from worker"),
            ]
        );
        assert_eq!(state.ai_error, None);
        let request = server.join().expect("server thread");
        assert!(
            request.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"),
            "request: {request}"
        );
        assert!(request.contains("\"content\":\"hi\""), "{request}");
    }

    #[test]
    fn spawn_send_from_state_appends_user_once_until_polled() {
        let body = r#"{"choices":[{"message":{"content":"done on the worker"}}]}"#;
        let (port, server) = serve_once_worker(canned_worker_response("200 OK", body));
        let mut state = configured();
        state.draft = "  add a title card  ".to_string();
        let mut worker = ChatSendWorker::new();
        assert!(!worker.is_pending());
        assert!(worker.rx.is_none());

        assert_eq!(
            worker.spawn_send_from_state(
                &mut state,
                worker_backend(format!("http://127.0.0.1:{port}/v1")),
            ),
            Ok(true)
        );

        // User turn appended and draft consumed synchronously; the
        // reply itself has not been applied yet.
        assert!(worker.is_pending());
        assert_eq!(state.draft, "");
        assert_eq!(state.messages, vec![ChatMsg::user("add a title card")]);

        // A second spawn while pending is refused before touching
        // state (no orphan user turn, receiver kept).
        assert_eq!(
            worker.spawn_send_from_state(
                &mut state,
                worker_backend("http://127.0.0.1:9/v1".to_string()),
            ),
            Ok(false)
        );
        assert!(
            !worker.spawn_send(
                worker_backend("http://127.0.0.1:9/v1".to_string()),
                vec![ChatMsg::user("orphan")],
            ),
            "spawn_send must refuse while a reply is pending"
        );
        assert_eq!(state.messages, vec![ChatMsg::user("add a title card")]);

        assert!(
            poll_until_applied(&mut state, &mut worker.rx, Duration::from_secs(5)),
            "reply must arrive within the timeout: {state:?}"
        );
        assert!(!worker.is_pending());
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("add a title card"),
                ChatMsg::assistant("done on the worker"),
            ]
        );
        assert_eq!(state.ai_error, None);
        let request = server.join().expect("server thread");
        assert!(
            request.contains("\"content\":\"add a title card\""),
            "{request}"
        );
    }

    #[test]
    fn spawn_send_from_state_blank_draft_errors_without_spawning() {
        let mut state = configured();
        state.draft = "   ".to_string();
        state.ai_error = Some("keep error".to_string());
        let before = state.clone();
        let mut worker = ChatSendWorker::new();

        let error = worker
            .spawn_send_from_state(
                &mut state,
                worker_backend("http://127.0.0.1:9/v1".to_string()),
            )
            .expect_err("blank draft must err");
        assert_eq!(error, AiError::Transport("empty message".to_string()));
        assert_eq!(state, before, "blank draft must change nothing");
        assert!(!worker.is_pending(), "nothing may spawn for a blank draft");
    }

    #[test]
    fn worker_mode_send_request_drains_into_spawn_send_from_state_once() {
        // End-to-end seam: panel records the request and appends
        // nothing; the app-side drain + `spawn_send_from_state`
        // appends the trimmed user turn exactly once and the
        // loopback reply lands as the sole assistant message (no
        // legacy placeholder row anywhere).
        let body = r#"{"choices":[{"message":{"content":"reply via seam"}}]}"#;
        let (port, server) = serve_once_worker(canned_worker_response("200 OK", body));
        let mut state = configured();
        state.send_mode = ChatSendMode::Worker;
        state.draft = "  add a title card  ".to_string();

        assert!(state.request_worker_send());
        assert!(
            state.messages.is_empty(),
            "panel must not append before the app spawns: {:?}",
            state.messages
        );
        assert_eq!(state.draft, "  add a title card  ");

        // App drain (the snippet 3B-2 runs after rendering):
        assert!(state.take_send_requested());
        assert!(!state.take_send_requested(), "request drains exactly once");
        let mut worker = ChatSendWorker::new();
        assert_eq!(
            worker.spawn_send_from_state(
                &mut state,
                worker_backend(format!("http://127.0.0.1:{port}/v1")),
            ),
            Ok(true)
        );
        assert_eq!(state.draft, "", "spawn (not the panel) consumes the draft");
        assert_eq!(state.messages, vec![ChatMsg::user("add a title card")]);
        assert!(worker.is_pending());

        assert!(
            poll_until_applied(&mut state, &mut worker.rx, Duration::from_secs(5)),
            "reply must arrive within the timeout: {state:?}"
        );
        assert_eq!(
            state.messages,
            vec![
                ChatMsg::user("add a title card"),
                ChatMsg::assistant("reply via seam"),
            ]
        );
        assert_eq!(state.ai_error, None);
        let request = server.join().expect("server thread");
        assert!(
            request.contains("\"content\":\"add a title card\""),
            "{request}"
        );
    }

    #[test]
    fn spawn_backend_reply_to_closed_port_polls_into_ai_error() {
        let port = closed_worker_port();
        let backend = worker_backend(format!("http://127.0.0.1:{port}/v1"));
        let mut state = state_with(vec![ChatMsg::user("hi")]);

        let mut rx = Some(spawn_backend_reply(backend, state.messages.clone()));
        assert!(
            poll_until_applied(&mut state, &mut rx, Duration::from_secs(5)),
            "error reply must arrive within the timeout: {state:?}"
        );

        assert!(rx.is_none(), "receiver cleared once the error is applied");
        // No text streamed: user turn kept, no message appended, the
        // failure lands in `ai_error` (mirrors `run_reply`).
        assert_eq!(state.messages, vec![ChatMsg::user("hi")]);
        let error = state.ai_error.expect("connect failure stored in ai_error");
        assert!(error.contains("connect"), "error: {error}");
    }

    #[test]
    fn apply_reply_surfaces_like_run_reply() {
        // Success with text: assistant appended, stale error cleared.
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        state.ai_error = Some("stale".to_string());
        apply_reply(&mut state, BackendReply::ok("hello"));
        assert_eq!(
            state.messages,
            vec![ChatMsg::user("hi"), ChatMsg::assistant("hello")]
        );
        assert_eq!(state.ai_error, None);

        // Success without text (Done alone): nothing appended.
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        state.ai_error = Some("stale".to_string());
        apply_reply(&mut state, BackendReply::ok(""));
        assert_eq!(state.messages, vec![ChatMsg::user("hi")]);
        assert_eq!(state.ai_error, None);

        // Error before any text: stored in `ai_error`, no message.
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        apply_reply(&mut state, BackendReply::err("", "connection refused"));
        assert_eq!(state.messages, vec![ChatMsg::user("hi")]);
        assert_eq!(state.ai_error, Some("connection refused".to_string()));

        // Error after partial text: partial text is not kept as an
        // assistant reply; a local Error message replaces it and
        // `ai_error` is cleared (mid-stream `run_reply` semantics).
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        state.ai_error = Some("stale".to_string());
        apply_reply(&mut state, BackendReply::err("partial", "stream broke"));
        assert_eq!(
            state.messages,
            vec![ChatMsg::user("hi"), ChatMsg::error("stream broke")]
        );
        assert_eq!(state.ai_error, None);
        assert!(state.messages.iter().all(|m| !m.is_assistant()));

        // Method form delegates to the free function.
        let mut state = state_with(vec![ChatMsg::user("hi")]);
        state.apply_reply(BackendReply {
            text: "via method".to_string(),
            error: None,
        });
        assert_eq!(state.last_message(), Some(&ChatMsg::assistant("via method")));
    }

    #[test]
    fn poll_reply_empty_keeps_receiver_disconnected_surfaces_and_clears() {
        let mut state = state_with(vec![ChatMsg::user("hi")]);

        // No receiver: nothing to poll.
        assert!(!poll_reply(&mut state, &mut None));

        // Pending: false, receiver kept, state untouched.
        let (tx, channel_rx) = mpsc::channel::<BackendReply>();
        let mut rx = Some(channel_rx);
        assert!(!poll_reply(&mut state, &mut rx));
        assert!(rx.is_some(), "pending receiver must be kept");
        assert_eq!(state.messages, vec![ChatMsg::user("hi")]);
        assert_eq!(state.ai_error, None);

        // Sender vanished without a reply: terminal — error stored,
        // receiver cleared, messages untouched.
        drop(tx);
        assert!(poll_reply(&mut state, &mut rx));
        assert!(rx.is_none(), "disconnected receiver must be cleared");
        assert_eq!(state.messages, vec![ChatMsg::user("hi")]);
        assert_eq!(
            state.ai_error,
            Some(AI_WORKER_DISCONNECTED_MESSAGE.to_string())
        );

        // Worker method form agrees (idle worker polls false).
        let mut worker = ChatSendWorker::default();
        assert!(!worker.poll(&mut state));
        assert!(!worker.is_pending());
        worker.cancel();
        assert!(!worker.is_pending());
    }

    #[test]
    fn chat_messages_after_slices_from_index_and_clamps_past_end() {
        let state = state_with(vec![
            ChatMsg::user("one"),
            ChatMsg::assistant("two"),
            ChatMsg::user("three"),
        ]);
        // index 0 is the whole conversation; a mid index is the tail.
        assert_eq!(
            chat_messages_after(&state, 0).to_vec(),
            vec![
                ChatMsg::user("one"),
                ChatMsg::assistant("two"),
                ChatMsg::user("three"),
            ]
        );
        assert_eq!(
            chat_messages_after(&state, 1).to_vec(),
            vec![ChatMsg::assistant("two"), ChatMsg::user("three")]
        );
        // index >= len (including an extreme stale cursor) is empty,
        // never a panic; the state is untouched.
        assert!(chat_messages_after(&state, 3).is_empty());
        assert!(chat_messages_after(&state, usize::MAX).is_empty());
        assert_eq!(state.messages.len(), 3);

        let empty = state_with(vec![]);
        assert!(chat_messages_after(&empty, 0).is_empty());
        assert!(chat_messages_after(&empty, 1).is_empty());
    }

    #[test]
    fn chat_last_n_messages_returns_trailing_slice_and_clamps_to_all() {
        let state = state_with(vec![
            ChatMsg::user("one"),
            ChatMsg::assistant("two"),
            ChatMsg::user("three"),
        ]);
        // n == 0 is empty; otherwise the trailing n, oldest first.
        assert!(chat_last_n_messages(&state, 0).is_empty());
        assert_eq!(
            chat_last_n_messages(&state, 1).to_vec(),
            vec![ChatMsg::user("three")]
        );
        assert_eq!(
            chat_last_n_messages(&state, 2).to_vec(),
            vec![ChatMsg::assistant("two"), ChatMsg::user("three")]
        );
        // n == len and n > len both clamp to the whole conversation.
        let all = vec![
            ChatMsg::user("one"),
            ChatMsg::assistant("two"),
            ChatMsg::user("three"),
        ];
        assert_eq!(chat_last_n_messages(&state, 3).to_vec(), all);
        assert_eq!(chat_last_n_messages(&state, 99).to_vec(), all);
        assert_eq!(state.messages.len(), 3);

        let empty = state_with(vec![]);
        assert!(chat_last_n_messages(&empty, 0).is_empty());
        assert!(chat_last_n_messages(&empty, 1).is_empty());
    }
}
