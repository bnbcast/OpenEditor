//! Collaboration presence panel (T611): who is in the project right
//! now, drawn as avatar circles with initials, plus a connect /
//! disconnect toggle stub.
//!
//! [`avatar_initials`] mirrors the web `CollaboratorAvatars`
//! (`apps/web/src/components/editor/CollaboratorAvatars.tsx`): a
//! single-word name contributes its first two characters, a
//! multi-word name contributes the first character of its first and
//! last words, uppercased; a blank name is `"?"`. Participant colours
//! are `#rrggbb` hex strings like the web `CollabUser.color`, with
//! [`default_color_for_name`] falling back to the `packages/collab`
//! palette (`colorForId`) hashed from the name.
//!
//! The connect toggle is a stub: this module (and crate) has no
//! collaboration transport, so [`PresenceState::toggle_connect`]
//! opens no socket and syncs nothing. It is honest about the one
//! case it can check locally -- with no server URL configured a
//! connect attempt stays disconnected and records
//! [`CLOUD_NOT_CONFIGURED`] in [`PresenceState::error`] instead of
//! claiming a connection that does not exist. With a URL stored it
//! flips the `connected` flag (the state the future transport will
//! drive); replace its body when the websocket transport lands.
//!
//! Wire-up (integrator owns a [`PresenceState`] in app state):
//!
//! ```ignore
//! // inline panel:
//! collab::show_presence_panel(ui, &mut self.presence);
//! // or as a window:
//! collab::show_presence_window(ctx, &mut self.show_collab, &mut self.presence);
//! // seed participants from a transport snapshot, e.g.:
//! self.presence.set_server_url(Some("https://collab.example.test"));
//! self.presence.add_participant(collab::Participant::new(
//!     "Ada Lovelace", collab::default_color_for_name("Ada Lovelace"), true));
//! ```

use egui::{
    Align2, Color32, Context, FontId, Painter, Pos2, Response, Sense, TextEdit, Ui, Vec2, Window,
};
use serde::{Deserialize, Serialize};

/// Error recorded when connecting with no server URL configured. The
/// native editor ships with no collaboration server configured, so
/// this (not a fake "connected") is the honest result of a connect
/// attempt until a URL is set via [`PresenceState::set_server_url`].
pub const CLOUD_NOT_CONFIGURED: &str = "cloud not configured";

/// Edge length (and circle diameter) of a participant avatar: the
/// web list renders 24px avatars; 28pt keeps the initials legible.
pub const AVATAR_SIZE: f32 = 28.0;

/// Fallback avatar fill when a participant's `color` is not valid
/// `#rrggbb` hex and no palette colour applies.
pub const FALLBACK_AVATAR_COLOR: Color32 = Color32::from_rgb(0x8a, 0x94, 0xa6);

/// Hex form of [`FALLBACK_AVATAR_COLOR`].
pub const FALLBACK_AVATAR_COLOR_HEX: &str = "#8a94a6";

/// The `packages/collab` participant palette (`PALETTE` in
/// `protocol.ts`), used by [`default_color_for_name`].
pub const PARTICIPANT_COLOR_PALETTE: [&str; 8] = [
    "#e5484d", "#3e63dd", "#30a46c", "#f76b15", "#8e4ec6", "#12a594", "#d6409f", "#978365",
];

// ---------------------------------------------------------------------------
// Pure helpers: initials, colours
// ---------------------------------------------------------------------------

/// Avatar initials for `name`, mirroring the web `CollaboratorAvatars`
/// rule: whitespace-separated words; no words -> `"?"`; one word ->
/// its first two characters; several words -> the first characters of
/// the first and last words. The result is uppercased (Unicode-aware,
/// so multi-char uppercase expansions are kept whole). Pure.
pub fn avatar_initials(name: &str) -> String {
    let mut words = name.split_whitespace();
    let (Some(first), second) = (words.next(), words.next()) else {
        return "?".to_string();
    };
    match second {
        // Single word: first two characters (one if that is all there is).
        None => first.chars().take(2).collect::<String>().to_uppercase(),
        // Several words: first char of the first and of the last word.
        Some(_) => {
            let last = words.last().unwrap_or_else(|| {
                // `words` was advanced past `second`; the last word is
                // at worst `second` itself, recovered by the caller
                // path below. Unreachable in practice because the
                // re-split fallback handles the two-word case.
                first
            });
            let _ = last;
            let mut initials = String::new();
            initials.extend(first.chars().next().into_iter().flat_map(char::to_uppercase));
            // Re-derive the last word without holding the iterator.
            if let Some(last_word) = name.split_whitespace().last() {
                initials.extend(last_word.chars().next().into_iter().flat_map(char::to_uppercase));
            }
            initials
        }
    }
}

/// Alias matching the web helper name in `CollaboratorAvatars.tsx`.
pub fn initials(name: &str) -> String {
    avatar_initials(name)
}

/// Parse `#rrggbb` / `rrggbb` hex into a [`Color32`]; surrounding
/// whitespace is tolerated. Anything else (short/long forms, non-hex
/// or non-ASCII text) yields `None`. Pure.
pub fn color32_from_hex(hex: &str) -> Option<Color32> {
    let hex = hex.trim().strip_prefix('#').unwrap_or_else(|| hex.trim());
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let channel = |pair: &str| u8::from_str_radix(pair, 16).ok();
    Some(Color32::from_rgb(
        channel(&hex[0..2])?,
        channel(&hex[2..4])?,
        channel(&hex[4..6])?,
    ))
}

/// Palette colour for a participant name: the `packages/collab`
/// `colorForId` hash (`h = h * 31 + code`, wrapping) modulo the
/// palette length, so the same name always gets the same colour.
/// Pure. (Hashing is over Unicode scalar values; `colorForId` hashes
/// UTF-16 code units, which agree for BMP text.)
pub fn default_color_for_name(name: &str) -> &'static str {
    let mut hash: u32 = 0;
    for ch in name.chars() {
        hash = hash.wrapping_mul(31).wrapping_add(ch as u32);
    }
    PARTICIPANT_COLOR_PALETTE[(hash % PARTICIPANT_COLOR_PALETTE.len() as u32) as usize]
}

/// Text colour for initials painted on `background`: white on dark
/// fills, near-black on light ones (luminance threshold 0.6). Pure.
pub fn avatar_text_color(background: Color32) -> Color32 {
    let luminance = (0.299 * f32::from(background.r())
        + 0.587 * f32::from(background.g())
        + 0.114 * f32::from(background.b()))
        / 255.0;
    if luminance > 0.6 {
        Color32::from_rgb(24, 24, 28)
    } else {
        Color32::WHITE
    }
}

// ---------------------------------------------------------------------------
// Participants + presence state
// ---------------------------------------------------------------------------

/// One person in the project: display name, avatar fill colour as
/// `#rrggbb` hex (the web `CollabUser.color` form), and whether this
/// is the local user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
    pub name: String,
    pub color: String,
    pub is_self: bool,
}

impl Participant {
    /// Faithful constructor: fields are stored as given. An invalid
    /// `color` is not rejected here; [`Self::color32`] falls back to
    /// the per-name palette colour.
    pub fn new(name: impl Into<String>, color: impl Into<String>, is_self: bool) -> Self {
        Self {
            name: name.into(),
            color: color.into(),
            is_self,
        }
    }

    /// Participant with the deterministic palette colour for `name`
    /// (see [`default_color_for_name`]).
    pub fn with_default_color(name: impl Into<String>, is_self: bool) -> Self {
        let name = name.into();
        let color = default_color_for_name(&name).to_string();
        Self {
            name,
            color,
            is_self,
        }
    }

    /// Avatar initials for this participant (see [`avatar_initials`]).
    pub fn initials(&self) -> String {
        avatar_initials(&self.name)
    }

    /// Avatar fill colour: [`color32_from_hex`] of [`Self::color`],
    /// falling back to the per-name palette colour, then to
    /// [`FALLBACK_AVATAR_COLOR`].
    pub fn color32(&self) -> Color32 {
        color32_from_hex(&self.color)
            .or_else(|| color32_from_hex(default_color_for_name(&self.name)))
            .unwrap_or(FALLBACK_AVATAR_COLOR)
    }

    /// Name as shown in the list: the trimmed name, or `"Unknown"`
    /// when it is blank.
    pub fn display_name(&self) -> String {
        let trimmed = self.name.trim();
        if trimmed.is_empty() {
            "Unknown".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

/// State for the presence panel: the participants currently in the
/// project, whether (per the connect-toggle stub) we are connected,
/// the configured collaboration server URL if any, and the last
/// connect error text if any.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceState {
    pub participants: Vec<Participant>,
    pub connected: bool,
    /// Configured collaboration server URL, stored trimmed;
    /// `None`/blank means no server is configured (see
    /// [`PresenceState::set_server_url`]).
    pub server_url: Option<String>,
    /// Last connect error, e.g. [`CLOUD_NOT_CONFIGURED`] after a
    /// connect attempt with no server URL. Cleared on a successful
    /// (stub) connect and on disconnect.
    pub error: Option<String>,
}

impl PresenceState {
    /// Fresh state: no participants, disconnected, no server URL,
    /// no error.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builder: a fresh state with `server_url` applied via
    /// [`Self::set_server_url`] (trimmed; blank/`None` stays unset).
    pub fn with_server_url(server_url: Option<&str>) -> Self {
        let mut state = Self::default();
        state.set_server_url(server_url);
        state
    }

    /// Store `server_url` trimmed, treating `None` and blank input
    /// as "no server configured". Setting a real URL clears a stale
    /// [`CLOUD_NOT_CONFIGURED`] error; clearing the URL drops the
    /// connection flag (a connection cannot outlive its server).
    pub fn set_server_url(&mut self, server_url: Option<&str>) {
        self.server_url = server_url
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_owned);
        if self.server_url.is_some() {
            if self.error.as_deref() == Some(CLOUD_NOT_CONFIGURED) {
                self.error = None;
            }
        } else {
            self.connected = false;
        }
    }

    /// Whether a non-blank server URL is stored.
    pub fn has_server_url(&self) -> bool {
        self.server_url
            .as_deref()
            .is_some_and(|url| !url.trim().is_empty())
    }

    /// Connect (stub). With no server URL this stays disconnected,
    /// records [`CLOUD_NOT_CONFIGURED`] in [`Self::error`], and
    /// returns `false` -- never a fake connection. With a URL it
    /// sets [`Self::connected`], clears the error, and returns
    /// `true`; no socket is opened (see the module docs).
    pub fn connect(&mut self) -> bool {
        // Normalize a directly-assigned field value the same way
        // `set_server_url` does.
        self.server_url = self
            .server_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_owned);
        if self.server_url.is_none() {
            self.connected = false;
            self.error = Some(CLOUD_NOT_CONFIGURED.to_string());
            return false;
        }
        self.connected = true;
        self.error = None;
        true
    }

    /// Disconnect (stub): clears [`Self::connected`] and the error.
    /// The participant list and server URL are left untouched; the
    /// transport (once it exists) owns feeding/clearing them.
    pub fn disconnect(&mut self) {
        self.connected = false;
        self.error = None;
    }

    /// Toggle the connection stub: disconnects when connected,
    /// otherwise connects per [`Self::connect`] (which records
    /// [`CLOUD_NOT_CONFIGURED`] and stays disconnected when no
    /// server URL is configured). Returns the resulting
    /// [`Self::connected`].
    pub fn toggle_connect(&mut self) -> bool {
        if self.connected {
            self.disconnect();
            false
        } else {
            self.connect()
        }
    }

    /// Like [`Self::toggle_connect`] but first stores `server_url`
    /// via [`Self::set_server_url`] (overriding any stored URL), for
    /// callers that keep the URL outside this state.
    pub fn toggle_connect_with(&mut self, server_url: Option<&str>) -> bool {
        self.set_server_url(server_url);
        self.toggle_connect()
    }

    /// Append a participant (e.g. a peer reported by a transport
    /// snapshot).
    pub fn add_participant(&mut self, participant: Participant) {
        self.participants.push(participant);
    }

    /// The local user (`is_self`), if present in the list.
    pub fn self_participant(&self) -> Option<&Participant> {
        self.participants.iter().find(|p| p.is_self)
    }

    /// Draw the presence panel into `ui`. See [`show_presence_panel`].
    pub fn show_panel(&mut self, ui: &mut Ui) {
        show_presence_panel(ui, self);
    }
}

// ---------------------------------------------------------------------------
// Avatar painting
// ---------------------------------------------------------------------------

/// Paint one avatar circle: a filled disc of `color` at `center`
/// with `initials` centred on it in a contrasting text colour (see
/// [`avatar_text_color`]). Non-finite or non-positive radii paint
/// nothing.
pub fn paint_avatar_initials(painter: &Painter, center: Pos2, radius: f32, initials: &str, color: Color32) {
    if !radius.is_finite() || radius <= 0.0 {
        return;
    }
    painter.circle_filled(center, radius, color);
    let font_size = (radius * 0.78).clamp(5.0, 24.0);
    painter.text(
        center,
        Align2::CENTER_CENTER,
        initials,
        FontId::proportional(font_size),
        avatar_text_color(color),
    );
}

/// Paint `participant`'s avatar (initials circle in their colour)
/// centred at `center` with the given `radius`.
pub fn paint_avatar(painter: &Painter, center: Pos2, radius: f32, participant: &Participant) {
    paint_avatar_initials(
        painter,
        center,
        radius,
        &participant.initials(),
        participant.color32(),
    );
}

/// Allocate an avatar-sized cell in `ui` and paint `participant`'s
/// initials circle into it, with the display name as hover text.
pub fn show_avatar(ui: &mut Ui, participant: &Participant) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::splat(AVATAR_SIZE), Sense::hover());
    paint_avatar(ui.painter(), rect.center(), AVATAR_SIZE / 2.0, participant);
    response.on_hover_text(participant.display_name())
}

// ---------------------------------------------------------------------------
// Panel UI
// ---------------------------------------------------------------------------

/// Draw the presence panel into `ui`: a heading, the server-URL
/// field, the Connect/Disconnect toggle with a connection status
/// label, the recorded error text when there is one (in red), and
/// the participant list (avatar circle + name, with `" (you)"` for
/// the local user). Clicking the toggle applies
/// [`PresenceState::toggle_connect`]; editing the URL field applies
/// [`PresenceState::set_server_url`].
pub fn show_presence_panel(ui: &mut Ui, state: &mut PresenceState) {
    ui.heading("Collaboration");

    // Server URL field: the state's stored URL is the backing text;
    // edits are normalized back into the state as they happen.
    ui.label("Server URL");
    let mut url_input = state.server_url.clone().unwrap_or_default();
    if ui
        .add(
            TextEdit::singleline(&mut url_input)
                .hint_text("No server configured")
                .desired_width(240.0),
        )
        .changed()
    {
        state.set_server_url(Some(&url_input));
    }

    // Connect toggle + status.
    let button_label = if state.connected { "Disconnect" } else { "Connect" };
    ui.horizontal(|ui| {
        if ui.button(button_label).clicked() {
            state.toggle_connect();
        }
        if state.connected {
            ui.colored_label(Color32::GREEN, "Connected");
        } else {
            ui.colored_label(Color32::GRAY, "Disconnected");
        }
    });

    // Last connect error (e.g. "cloud not configured"), if any.
    if let Some(error) = state.error.clone() {
        ui.colored_label(Color32::LIGHT_RED, error);
    }

    ui.separator();
    ui.label("People in this project");
    egui::ScrollArea::vertical()
        .max_height(180.0)
        .show(ui, |ui| {
            if state.participants.is_empty() {
                ui.label("No participants yet");
            }
            for participant in &state.participants {
                ui.horizontal(|ui| {
                    show_avatar(ui, participant);
                    let mut label = participant.display_name();
                    if participant.is_self {
                        label.push_str(" (you)");
                    }
                    ui.label(label);
                });
            }
        });
}

/// Alias for [`show_presence_panel`] (the `render_*` naming the
/// markers panel uses).
pub fn render_presence_panel(ui: &mut Ui, state: &mut PresenceState) {
    show_presence_panel(ui, state);
}

/// Show the presence panel as a closable window. While `open` is
/// `false` this is a no-op; closing the window (close box) sets it
/// to `false`.
pub fn show_presence_window(ctx: &Context, open: &mut bool, state: &mut PresenceState) {
    if !*open {
        return;
    }
    Window::new("Collaboration")
        .open(open)
        .default_width(320.0)
        .show(ctx, |ui| {
            state.show_panel(ui);
        });
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn participant(name: &str, color: &str, is_self: bool) -> Participant {
        Participant::new(name, color, is_self)
    }

    // -- avatar initials -----------------------------------------------------

    #[test]
    fn avatar_initials_blank_names_are_question_mark() {
        assert_eq!(avatar_initials(""), "?");
        assert_eq!(avatar_initials("   "), "?");
        assert_eq!(avatar_initials(" \t\n "), "?");
    }

    #[test]
    fn avatar_initials_single_word_takes_first_two_characters() {
        assert_eq!(avatar_initials("ada"), "AD");
        assert_eq!(avatar_initials("Ada"), "AD");
        assert_eq!(avatar_initials("Madonna"), "MA");
        assert_eq!(avatar_initials("a"), "A");
        assert_eq!(avatar_initials("bo"), "BO");
        assert_eq!(avatar_initials("  grace  "), "GR");
    }

    #[test]
    fn avatar_initials_multi_word_takes_first_and_last() {
        assert_eq!(avatar_initials("Ada Lovelace"), "AL");
        assert_eq!(avatar_initials("ada lovelace"), "AL");
        // Middle words are skipped: first word + last word.
        assert_eq!(avatar_initials("Jean Luc Picard"), "JP");
        // Runs of whitespace collapse like the web splitter.
        assert_eq!(avatar_initials("  Ada   Byron  Lovelace "), "AL");
        assert_eq!(avatar_initials("Élise Dupont"), "ÉD");
        // The method form agrees with the free function.
        assert_eq!(participant("Jean Luc Picard", "#000000", false).initials(), "JP");
        assert_eq!(initials("Ada Lovelace"), "AL");
    }

    // -- colours ---------------------------------------------------------------

    #[test]
    fn color32_from_hex_parses_six_digit_hex() {
        assert_eq!(
            color32_from_hex("#e5484d"),
            Some(Color32::from_rgb(0xe5, 0x48, 0x4d))
        );
        assert_eq!(
            color32_from_hex("3E63DD"),
            Some(Color32::from_rgb(0x3e, 0x63, 0xdd))
        );
        assert_eq!(
            color32_from_hex("  #30a46c  "),
            Some(Color32::from_rgb(0x30, 0xa4, 0x6c))
        );
        assert_eq!(color32_from_hex("#fff"), None, "short form is not accepted");
        assert_eq!(color32_from_hex("red"), None);
        assert_eq!(color32_from_hex(""), None);
        assert_eq!(color32_from_hex("#gggggg"), None);
        assert_eq!(color32_from_hex("#e5484dff"), None, "eight digits");
        // Non-ASCII must not panic on slicing.
        assert_eq!(color32_from_hex("ééé"), None);
    }

    #[test]
    fn participant_color32_falls_back_to_name_palette() {
        let named = participant("Ada Lovelace", "#e5484d", false);
        assert_eq!(named.color32(), Color32::from_rgb(0xe5, 0x48, 0x4d));

        let invalid = participant("Ada Lovelace", "not-a-color", false);
        let expected = color32_from_hex(default_color_for_name("Ada Lovelace"))
            .expect("palette entries are valid hex");
        assert_eq!(invalid.color32(), expected);
        assert_eq!(invalid.color32(), invalid.color32(), "deterministic");
        assert!(PARTICIPANT_COLOR_PALETTE.contains(&default_color_for_name("Grace Hopper")));
    }

    #[test]
    fn avatar_text_color_contrasts_with_fill() {
        assert_eq!(avatar_text_color(Color32::BLACK), Color32::WHITE);
        assert_eq!(
            avatar_text_color(Color32::WHITE),
            Color32::from_rgb(24, 24, 28)
        );
        // A saturated mid-dark palette colour keeps white text.
        assert_eq!(
            avatar_text_color(Color32::from_rgb(0xe5, 0x48, 0x4d)),
            Color32::WHITE
        );
    }

    #[test]
    fn participant_display_name_and_default_color() {
        assert_eq!(participant("  Ada  ", "#000000", false).display_name(), "Ada");
        assert_eq!(participant("   ", "#000000", false).display_name(), "Unknown");
        let auto = Participant::with_default_color("Grace Hopper", true);
        assert!(auto.is_self);
        assert_eq!(auto.color, default_color_for_name("Grace Hopper"));
        assert_eq!(auto.initials(), "GH");
    }

    // -- state transitions -----------------------------------------------------

    #[test]
    fn state_defaults_to_disconnected_empty_and_unconfigured() {
        let state = PresenceState::default();
        assert!(state.participants.is_empty());
        assert!(!state.connected);
        assert_eq!(state.server_url, None);
        assert_eq!(state.error, None);
        assert!(!state.has_server_url());
        assert_eq!(state.self_participant(), None);
        assert_eq!(PresenceState::new(), state);
    }

    #[test]
    fn toggle_without_server_url_stays_disconnected_with_cloud_error() {
        // The headline stub transition: no server configured, so a
        // connect attempt must not fake a connection.
        let mut state = PresenceState::default();
        assert!(!state.toggle_connect(), "toggle returns connected=false");
        assert!(!state.connected);
        assert_eq!(state.error.as_deref(), Some("cloud not configured"));
        assert_eq!(state.error.as_deref(), Some(CLOUD_NOT_CONFIGURED));

        // `connect()` directly behaves the same way.
        let mut state = PresenceState::default();
        assert!(!state.connect());
        assert!(!state.connected);
        assert_eq!(state.error.as_deref(), Some(CLOUD_NOT_CONFIGURED));
    }

    #[test]
    fn toggle_with_blank_server_url_is_still_not_configured() {
        let mut state = PresenceState::default();
        state.set_server_url(Some("   "));
        assert_eq!(state.server_url, None, "blank URL normalizes to unset");
        assert!(!state.toggle_connect_with(Some("  \t ")));
        assert!(!state.connected);
        assert_eq!(state.error.as_deref(), Some(CLOUD_NOT_CONFIGURED));

        // A directly-assigned blank field is normalized by `connect`.
        let mut state = PresenceState {
            server_url: Some("   ".to_string()),
            ..PresenceState::default()
        };
        assert!(!state.has_server_url());
        assert!(!state.connect());
        assert_eq!(state.server_url, None);
        assert_eq!(state.error.as_deref(), Some(CLOUD_NOT_CONFIGURED));
    }

    #[test]
    fn toggle_with_server_url_connects_then_disconnects() {
        let mut state = PresenceState::default();
        state.set_server_url(Some("  https://collab.example.test  "));
        assert_eq!(
            state.server_url.as_deref(),
            Some("https://collab.example.test"),
            "stored URL is trimmed"
        );
        assert!(state.has_server_url());

        assert!(state.toggle_connect(), "first toggle connects (stub)");
        assert!(state.connected);
        assert_eq!(state.error, None);

        assert!(!state.toggle_connect(), "second toggle disconnects");
        assert!(!state.connected);
        assert_eq!(state.error, None, "disconnect records no error");
        assert_eq!(
            state.server_url.as_deref(),
            Some("https://collab.example.test"),
            "disconnect keeps the configured URL"
        );
    }

    #[test]
    fn toggle_connect_with_url_sets_url_and_toggles() {
        let mut state = PresenceState::default();
        assert!(state.toggle_connect_with(Some("https://collab.example.test")));
        assert!(state.connected);
        assert_eq!(
            state.server_url.as_deref(),
            Some("https://collab.example.test")
        );
        assert!(!state.toggle_connect_with(Some("https://collab.example.test")));
        assert!(!state.connected);

        // Passing no URL overrides a stored one and errors honestly.
        let mut state = PresenceState::with_server_url(Some("https://collab.example.test"));
        assert!(state.connected == false);
        assert!(!state.toggle_connect_with(None));
        assert_eq!(state.server_url, None);
        assert_eq!(state.error.as_deref(), Some(CLOUD_NOT_CONFIGURED));
    }

    #[test]
    fn setting_a_url_clears_the_cloud_error_and_clearing_disconnects() {
        let mut state = PresenceState::default();
        assert!(!state.connect());
        assert_eq!(state.error.as_deref(), Some(CLOUD_NOT_CONFIGURED));

        state.set_server_url(Some("https://collab.example.test"));
        assert_eq!(state.error, None, "configuring a server clears the stale error");
        assert!(state.connect());
        assert!(state.connected);

        state.set_server_url(None);
        assert!(!state.connected, "clearing the URL drops the connection");
        assert_eq!(state.server_url, None);
        assert_eq!(state.error, None, "clearing records no new error");
    }

    #[test]
    fn disconnect_clears_error_and_preserves_participants() {
        let mut state = PresenceState::with_server_url(Some("https://collab.example.test"));
        state.add_participant(Participant::with_default_color("Ada Lovelace", true));
        state.add_participant(participant("Grace Hopper", "#30a46c", false));
        assert!(state.connect());

        // Manufacture a stale error, then disconnect.
        state.error = Some(CLOUD_NOT_CONFIGURED.to_string());
        state.disconnect();
        assert!(!state.connected);
        assert_eq!(state.error, None);
        assert_eq!(state.participants.len(), 2, "participants survive disconnect");
        assert_eq!(
            state.self_participant().map(|p| p.display_name()),
            Some("Ada Lovelace".to_string())
        );
    }

    #[test]
    fn add_participant_and_self_lookup() {
        let mut state = PresenceState::default();
        state.add_participant(participant("Grace Hopper", "#30a46c", false));
        assert_eq!(state.self_participant(), None);
        state.add_participant(Participant::with_default_color("Ada Lovelace", true));
        let me = state.self_participant().expect("self participant present");
        assert!(me.is_self);
        assert_eq!(me.initials(), "AL");
        assert_eq!(state.participants.len(), 2);
    }

    // -- painting + panel rendering (headless smoke) -----------------------------

    #[test]
    fn paint_avatar_smoke_and_degenerate_inputs() {
        let ctx = Context::default();
        let ada = participant("Ada Lovelace", "#e5484d", true);
        let blank = participant("  ", "", false);
        ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let painter = ui.painter().clone();
                paint_avatar(&painter, Pos2::new(20.0, 20.0), 14.0, &ada);
                paint_avatar_initials(
                    &painter,
                    Pos2::new(60.0, 20.0),
                    14.0,
                    &blank.initials(),
                    blank.color32(),
                );
                // Degenerate radii paint nothing and must not panic.
                paint_avatar(&painter, Pos2::new(20.0, 60.0), 0.0, &ada);
                paint_avatar(&painter, Pos2::new(20.0, 60.0), -3.0, &ada);
                paint_avatar(&painter, Pos2::new(20.0, 60.0), f32::NAN, &ada);
                show_avatar(ui, &ada);
                show_avatar(ui, &blank);
            });
        });
    }

    #[test]
    fn panel_renders_without_click_and_leaves_state_unchanged() {
        let ctx = Context::default();
        let mut state = PresenceState::with_server_url(Some("https://collab.example.test"));
        state.add_participant(Participant::with_default_color("Ada Lovelace", true));
        state.add_participant(participant("Grace Hopper", "#30a46c", false));
        let before = state.clone();

        ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_presence_panel(ui, &mut state);
                render_presence_panel(ui, &mut state);
                state.show_panel(ui);
            });
        });
        assert_eq!(state, before, "no click, no toggle, no edit");

        // An empty, unconfigured state renders too (error text and
        // the empty-list label paths).
        let mut empty = PresenceState::default();
        assert!(!empty.connect());
        ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_presence_panel(ui, &mut empty);
            });
        });
        assert_eq!(empty.error.as_deref(), Some(CLOUD_NOT_CONFIGURED));
        assert!(!empty.connected);
    }

    #[test]
    fn presence_window_respects_open_flag() {
        let ctx = Context::default();
        let mut state = PresenceState::default();

        let mut open = false;
        ctx.run(egui::RawInput::default(), |ctx| {
            show_presence_window(ctx, &mut open, &mut state);
        });
        assert!(!open, "closed window must stay closed");

        let mut open = true;
        ctx.run(egui::RawInput::default(), |ctx| {
            show_presence_window(ctx, &mut open, &mut state);
        });
        assert!(open, "rendering without a close click keeps the window open");
        assert_eq!(state, PresenceState::default());
    }
}
