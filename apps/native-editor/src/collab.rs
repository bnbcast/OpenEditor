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
//! The panel connect toggle is still a stub:
//! [`PresenceState::toggle_connect`] opens no socket and syncs
//! nothing. It is honest about the one case it can check locally --
//! with no server URL configured a connect attempt stays
//! disconnected and records [`CLOUD_NOT_CONFIGURED`] in
//! [`PresenceState::error`] instead of claiming a connection that
//! does not exist. With a URL stored it flips the `connected` flag.
//!
//! The real transport seam (T718) lives beside the stub instead of
//! inside [`PresenceState`]: [`CollabTransport`] is the trait,
//! [`LoopbackTransport`] is a working in-process transport (a shared
//! bus keyed by URL, also exposed as [`loopback_pair`] for tests /
//! demos), [`WebSocketTransport`] is the real blocking-tungstenite
//! transport for real servers (T922 P1 + P2 partial reconnect: one
//! worker thread owns the socket, `ws://` only, bounded
//! auto-reconnect -- see its docs), and
//! [`WebSocketStub`] remains the honest stub beside it -- its
//! `connect` always returns [`CollabError::NotConfigured`], so the
//! "cloud not configured" semantics above are preserved for any
//! session still wired to the stub ([`CollabSession::default`]
//! uses the stub). [`CollabSession`] owns a transport plus a
//! [`PresenceState`] and keeps them in sync ([`CollabSession::pump`]
//! applies transport events to the participant list,
//! [`CollabSession::sync_from_state`] pushes the local participant's
//! presence). Keeping the transport out of `PresenceState`
//! preserves its `Clone`/`PartialEq`/`Eq`/`Serialize` derives and
//! serde layout, so existing panel-only wiring is unaffected.
//!
//! Remote playhead lines should be rendered from the smoothed
//! values (T885), not the raw latest targets: after
//! [`CollabSession::pump`] ingests `PresenceUpdated` events (which
//! observe new targets into [`SmoothedPlayheads`]), call
//! [`CollabSession::tick_peer_playheads`] once per frame with the
//! frame `dt` and draw a line at each returned `(name, current_sec)`.
//! The raw target remains available via
//! [`CollabSession::peer_playhead_sec`].
//!
//! Loopback room URLs (T998) name rooms for the in-process
//! transport: [`sanitize_room_id`] canonicalises a raw room id
//! (trim, ASCII-lowercase, keep only `[a-z0-9_-]` with every other
//! char dropped, blank-after-filtering -> `"default-room"`),
//! [`loopback_room_url`] builds `loopback://rooms/{id}`, and
//! [`room_id_from_url`] parses that exact prefix back.
//! [`loopback_session`] / [`CollabSession::loopback_session`] build
//! an already-connected loopback session for a room, and
//! [`CollabSession::connect_loopback_room`] connects an existing
//! loopback-backed session by room id. The sanitiser is
//! scheme-agnostic, so a future websocket room URL can reuse it;
//! the parser recognises only the loopback prefix today.
//!
//! WebSocket wire protocol (T922 Phase P0, pure logic, no sockets):
//! [`hello_frame`] / [`presence_frame`] / [`ping_frame`] build the exact
//! web JSON frames (`packages/collab/src/protocol.ts`),
//! [`parse_wire_message`] parses inbound `welcome` (incl. its
//! `snapshot`/`ops` payloads, slice 1)/`op`/`peers`/`error`/`pong`
//! into [`CollabWireEvent`] (never panicking; malformed or
//! unknown frames become [`CollabWireEvent::Unknown`] carrying the raw
//! frame truncated to [`MAX_UNKNOWN_WIRE_CHARS`] chars), [`diff_peers`]
//! synthesises T718 [`CollabEvent`]s by `clientId` (rename/recolour =
//! `Left`+`Joined`+`PresenceUpdated`, mirroring loopback), and
//! [`ws_url_for_room`] builds `{ws-origin}/v1/collab/rooms/{room}/ws`
//! (`http`->`ws`, `https`->`wss`, blank base -> the web localhost
//! default). [`CollabIdentity`] sanitises caller-supplied hello
//! identity (blank `client_id` -> `"anon"`, blank `key` stays blank so
//! the server's `forbidden` rejection stays honest, name/colour via
//! the T718 sanitisers); its `Debug` redacts the key. Invite links
//! (AUDIT-COLLAB-312): [`room_url_with_key`] / [`parse_room_url`] /
//! [`is_valid_room_key`] carry the key as a `key` query param on a
//! pasted room URL for app-side round-tripping only -- on the wire
//! the key still travels solely in the `hello` frame (see their
//! docs). The P1
//! [`WebSocketTransport`] consumes this layer unchanged: hello first,
//! welcome/peers diffed into T718 events, presence flushed once
//! joined, app ping every 25s, a 75s post-join silence watchdog
//! (§2.6(iii)) that ends a dead connection when no frame arrives,
//! and bounded auto-reconnect with exponential backoff (P2 partial,
//! design §7); `wss://` and rename handling are still P2 (design §12).
//!
//! Outbound ops transport plumbing (T2865, T2817 slice 0): the
//! session-level pending queue ([`CollabSession::submit_op`] /
//! [`PendingOp`]), [`op_frame`] + [`CollabTransport::send_op`] over
//! `WsCmd::Op` (non-coalesced, retained by the worker until joined,
//! exactly like presence but FIFO), own-echo-as-ack classification
//! ([`CollabEvent::OwnAck`], T2817 C1: never re-applied to the live
//! doc by the session; the app applies it to its base in the next
//! slice), `reject` parsing ([`parse_wire_message`] `Reject` ->
//! [`CollabEvent::OpRejected`], C2: pending spliced, confirmed seq
//! NOT advanced, resync flagged), and same-`opId` resend of pending
//! ops on (re)join once a confirmed seq is known (C5; the server
//! dedupes `opId+clientId`, `room-core.ts` submit). The app-side
//! emitter (baseline/diff tick in `poll_collab`) is a later slice:
//! nothing in `app.rs` submits ops yet, so this plumbing is
//! shadow-only in production today.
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
//! // real (in-process) session wiring:
//! let (a, b) = collab::loopback_pair("loopback://room-1");
//! let mut session_a = collab::CollabSession::from_transport(a);
//! session_a.state.add_participant(collab::Participant::with_default_color("Ada Lovelace", true));
//! let _ = session_a.connect("loopback://room-1"); // Err(NotConfigured) for the websocket stub
//! session_a.sync_from_state_with_playhead(self.playhead_sec);
//! let _events = session_a.pump();
//! // or by room id, already connected on a guaranteed loopback transport:
//! let mut room_session = collab::loopback_session("My Room");
//! room_session.state.add_participant(collab::Participant::with_default_color("Ada Lovelace", true));
//! room_session.sync_from_state_with_playhead(self.playhead_sec);
//! ```

use egui::{
    Align2, Color32, Context, FontId, Painter, Pos2, Response, Sense, TextEdit, Ui, Vec2, Window,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::collab_ops::{seq_decision, SeqDecision, SequencedOp, WireOp, WireSnapshot};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::net::{TcpStream, ToSocketAddrs};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::frame::CloseFrame;
use tungstenite::Message;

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

/// Fallback display name when a sanitized display name is blank
/// (see [`sanitize_display_name`]). This is the same `"Unknown"`
/// value [`Participant::display_name`] and the presence/hello
/// sanitisers have always used for a blank name.
pub const UNKNOWN_DISPLAY_NAME: &str = "Unknown";

/// Maximum length (in `char`s) of a sanitized display name (see
/// [`sanitize_display_name`]). Stricter than
/// [`MAX_PRESENCE_NAME_CHARS`], which is the (unchanged) cap for
/// the presence name carried on the wire / used as the identity
/// key by the transport layer.
pub const MAX_DISPLAY_NAME_CHARS: usize = 32;

/// Maximum length (in `char`s) of a user-supplied name accepted by
/// [`is_valid_display_name`], counted on the name as given (before
/// trimming).
pub const MAX_VALID_DISPLAY_NAME_CHARS: usize = 128;

/// Maximum length (in `char`s) of a sanitized presence name.
pub const MAX_PRESENCE_NAME_CHARS: usize = 64;

/// Maximum number of selected clip ids carried in one presence
/// update (`MAX_SELECTION` in `packages/collab/src/room-core.ts`:
/// the server keeps at most the first 200 string entries).
pub const MAX_PRESENCE_SELECTION_IDS: usize = 200;

/// Maximum length (in `char`s) of one selected clip id or of the
/// presence `sequenceId` (`MAX_ID_CHARS` in `room-core.ts`: the
/// server slices both to 128 chars).
pub const MAX_PRESENCE_ID_CHARS: usize = 128;

/// Maximum length (in `char`s) of a sanitized transport error
/// message recorded in [`PresenceState::error`].
pub const MAX_COLLAB_ERROR_CHARS: usize = 256;

// ---------------------------------------------------------------------------
// Pure helpers: initials, colours
// ---------------------------------------------------------------------------

/// Avatar initials for `name`, mirroring the web `CollaboratorAvatars`
/// rule: whitespace-separated words; no words -> `"?"`; one word ->
/// its first two characters; several words -> the first characters of
/// the first and last words. The result is uppercased (Unicode-aware,
/// so multi-char uppercase expansions are kept whole). Pure.
pub fn avatar_initials(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    match words.len() {
        0 => "?".to_string(),
        // Single word: its first two characters (one if that is all
        // there is).
        1 => words[0].chars().take(2).collect::<String>().to_uppercase(),
        // Several words: first char of the first and of the last word.
        _ => {
            let mut initials = String::new();
            initials.extend(
                words[0]
                    .chars()
                    .next()
                    .into_iter()
                    .flat_map(char::to_uppercase),
            );
            initials.extend(
                words[words.len() - 1]
                    .chars()
                    .next()
                    .into_iter()
                    .flat_map(char::to_uppercase),
            );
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

/// Canonical display form of a participant name:
///
/// * surrounding whitespace is trimmed and every internal
///   whitespace run is collapsed to a single ASCII space
///   (whitespace is `char::is_whitespace`, so `\t`/`\n`/`\r` runs
///   collapse like ordinary spaces);
/// * non-whitespace control characters (`char::is_control`) are
///   stripped -- they neither appear in the result nor insert a
///   space, so `"Ad\u{0001}a"` becomes `"Ada"`;
/// * the result is truncated to [`MAX_DISPLAY_NAME_CHARS`] `char`s
///   (via `chars().take(..)`, never byte slicing, so multi-byte
///   text cannot split on a boundary), and a trailing space left
///   by that truncation is trimmed;
/// * if nothing remains, [`UNKNOWN_DISPLAY_NAME`] (`"Unknown"`).
///
/// This is deliberately stricter than the private presence-name
/// sanitiser used for the wire/identity key (64 chars, internal
/// spacing preserved there): the display cap is 32 chars with
/// collapsed spacing. Those wire rules are unchanged; this helper
/// is for app/UI display names -- e.g. a follow-up can use it at
/// seeding sites that currently seed the literal `"Unknown"`.
/// Pure and never panics on any `&str` (empty, control-only,
/// over-long, or multi-byte).
pub fn sanitize_display_name(name: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in name.chars() {
        if ch.is_whitespace() {
            // Leading runs never set the flag (nothing to separate
            // yet) and a trailing run is dropped with the flag, so
            // the result is trimmed at both ends.
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    if out.is_empty() {
        return UNKNOWN_DISPLAY_NAME.to_string();
    }
    let truncated: String = out.chars().take(MAX_DISPLAY_NAME_CHARS).collect();
    let truncated = truncated.trim_end();
    if truncated.is_empty() {
        UNKNOWN_DISPLAY_NAME.to_string()
    } else {
        truncated.to_string()
    }
}

/// Whether `name` is acceptable as a user-supplied display name
/// before sanitization: trimmed non-empty, at most
/// [`MAX_VALID_DISPLAY_NAME_CHARS`] `char`s as given (counted
/// before trimming, so heavy padding cannot smuggle an over-long
/// input past the bound), and containing no control characters
/// (`char::is_control` -- this includes `\t`/`\n`/`\r`, even though
/// [`sanitize_display_name`] would collapse them to spaces).
///
/// Valid does not mean unchanged by sanitization: surrounding or
/// repeated internal whitespace is allowed here and collapses
/// under [`sanitize_display_name`], and a valid name longer than
/// [`MAX_DISPLAY_NAME_CHARS`] is truncated there. The literal
/// `"Unknown"` is valid (non-empty, no controls): validity is
/// deliberately not defined as "sanitized name differs from the
/// fallback".
pub fn is_valid_display_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.chars().count() <= MAX_VALID_DISPLAY_NAME_CHARS
        && !name.chars().any(|c| c.is_control())
}

/// State for the presence panel: the participants currently in the
/// project, whether (per the connect-toggle stub) we are connected,
/// the configured collaboration server URL if any, the invite key
/// typed into the panel's Invite key field if any, and the last
/// connect error text if any.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceState {
    pub participants: Vec<Participant>,
    pub connected: bool,
    /// Configured collaboration server URL, stored trimmed;
    /// `None`/blank means no server is configured (see
    /// [`PresenceState::set_server_url`]).
    pub server_url: Option<String>,
    /// Draft text of the panel's "Your name" field (T3118 / collab
    /// bounds B3-2a). Seeded from the persisted
    /// `Settings::collab_display_name` when the app starts
    /// (`NativeEditorApp::blank`), edited raw while typing (so a
    /// trailing space mid-name is not clobbered), and after each
    /// panel render the app writes the sanitized value back to
    /// `Settings` + saves. Not part of the serialized state
    /// (`#[serde(skip)]`) and carries no wire meaning on its own:
    /// `collab_connect` reads the saved Settings field when it seeds
    /// the self participant, so edits apply at the next connect.
    #[serde(skip)]
    pub display_name: String,
    /// Invite `key` capability for a keyed room, as typed in the
    /// panel (blank = keyless join). In-memory only: `#[serde(skip)]`
    /// keeps it out of any serialized form (it reaches the server
    /// solely as the `key` field of the `hello` frame, see
    /// [`CollabIdentity`]) and the manual `Debug` impl below redacts
    /// it. A key pasted as `?key=...` on the room URL is recovered
    /// at connect time instead (see
    /// [`PresenceState::effective_invite_key`]); it is not stored
    /// here until the app's connect wiring copies it in.
    #[serde(skip)]
    pub invite_key: String,
    /// Last connect error, e.g. [`CLOUD_NOT_CONFIGURED`] after a
    /// connect attempt with no server URL. Cleared on a successful
    /// (stub) connect and on disconnect.
    pub error: Option<String>,
}

impl fmt::Debug for PresenceState {
    /// Redacts the `invite_key` capability (`"<redacted>"` when
    /// non-blank, `""` when blank) so logs/test failures never leak
    /// it, mirroring [`CollabIdentity`]'s `Debug`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let invite_key = if self.invite_key.is_empty() {
            ""
        } else {
            "<redacted>"
        };
        f.debug_struct("PresenceState")
            .field("participants", &self.participants)
            .field("connected", &self.connected)
            .field("server_url", &self.server_url)
            .field("display_name", &self.display_name)
            .field("invite_key", &invite_key)
            .field("error", &self.error)
            .finish()
    }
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

    /// The invite key to put in the `hello` frame on the next
    /// connect (T2450, D1): the panel's typed [`Self::invite_key`]
    /// when non-blank (after sanitizing), else the `key` recovered
    /// from a pasted room URL via [`parse_room_url`] (so pasting a
    /// full invite URL with `?key=...` joins a keyed room with no
    /// separate typing), else `""` -- the unchanged keyless-join
    /// behaviour for keyless rooms. The result is sanitized the
    /// same way as the wire key ([`sanitize_collab_key`]: trimmed,
    /// control chars dropped); [`CollabIdentity::new`] sanitizes
    /// again when the caller builds the hello identity.
    pub fn effective_invite_key(&self) -> String {
        let typed = sanitize_collab_key(&self.invite_key);
        if !typed.is_empty() {
            return typed;
        }
        match self.server_url.as_deref() {
            Some(url) => parse_room_url(url)
                .map(|(_base_without_key, key)| sanitize_collab_key(&key))
                .unwrap_or_default(),
            None => String::new(),
        }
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
// Transport seam (T718): presence updates, events, transports, session
// ---------------------------------------------------------------------------
//
// `PresenceState` above is deliberately unchanged (its derives and
// serde layout are relied on by the panel wiring). The transport
// lives beside it in [`CollabSession`], which owns a boxed
// [`CollabTransport`] plus a `PresenceState` and syncs the two.

/// Lock a mutex, recovering from poisoning: collab state is plain
/// data, so a panicked holder should not wedge every later poll
/// (mirrors the crate's `panic = "unwind"` recovery stance).
fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sanitize a presence participant name: control characters are
/// dropped, surrounding whitespace trimmed, the result truncated to
/// [`MAX_PRESENCE_NAME_CHARS`] chars, and a blank result becomes
/// `"Unknown"` (the same fallback [`Participant::display_name`]
/// shows). The name is the identity key for presence updates, so
/// this canonical form is what transports broadcast and sessions
/// compare by.
fn sanitize_presence_name(name: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !c.is_control()).collect();
    let truncated: String = cleaned
        .trim()
        .chars()
        .take(MAX_PRESENCE_NAME_CHARS)
        .collect();
    let truncated = truncated.trim_end();
    if truncated.is_empty() {
        "Unknown".to_string()
    } else {
        truncated.to_string()
    }
}

/// Sanitize a presence colour: a valid `#rrggbb` value is normalized
/// to lowercase `#rrggbb`; anything else falls back to the palette
/// colour for the (already sanitized) `name`, matching
/// [`Participant::color32`]'s fallback chain.
fn sanitize_presence_color(name: &str, color: &str) -> String {
    let trimmed = color.trim();
    if color32_from_hex(trimmed).is_some() {
        let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
        format!("#{}", hex.to_ascii_lowercase())
    } else {
        default_color_for_name(name).to_string()
    }
}

/// Sanitize a playhead position: non-finite or negative values
/// become `0.0` (the crate's native sanitize convention).
fn sanitize_playhead_sec(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

/// Sanitize one presence id token (a selected model clip id or a
/// `sequenceId`): control chars dropped, surrounding whitespace
/// trimmed, truncated to [`MAX_PRESENCE_ID_CHARS`] chars. Unlike
/// [`sanitize_collab_id`] a blank result stays blank -- callers map
/// it to "no id" (dropped from a selection, `None` sequence)
/// instead of inventing `"anon"`.
fn sanitize_presence_id(id: &str) -> String {
    let cleaned: String = id.chars().filter(|c| !c.is_control()).collect();
    let truncated: String = cleaned
        .trim()
        .chars()
        .take(MAX_PRESENCE_ID_CHARS)
        .collect();
    truncated.trim_end().to_string()
}

/// Sanitize a presence `selection` (already-resolved model clip
/// ids; resolving timeline indices to ids is the app's job, see
/// [`presence_from_state`]): each entry via
/// [`sanitize_presence_id`], blanks dropped, duplicates dropped
/// (first occurrence wins, order otherwise preserved), capped at
/// [`MAX_PRESENCE_SELECTION_IDS`] entries -- mirroring the room
/// server's caps (`room-core.ts` `MAX_SELECTION`/`MAX_ID_CHARS`)
/// so a dirty or huge local selection cannot flood the wire.
/// Pure.
pub fn sanitize_presence_selection(selection: &[String]) -> Vec<String> {
    let mut clean: Vec<String> = Vec::new();
    for id in selection {
        if clean.len() >= MAX_PRESENCE_SELECTION_IDS {
            break;
        }
        let id = sanitize_presence_id(id);
        if id.is_empty() || clean.contains(&id) {
            continue;
        }
        clean.push(id);
    }
    clean
}

/// Sanitize a presence `sequenceId`: [`sanitize_presence_id`]
/// rules, with a blank result becoming `None` (the wire `null`).
/// Pure.
pub fn sanitize_presence_sequence_id(sequence_id: Option<&str>) -> Option<String> {
    let clean = sanitize_presence_id(sequence_id.unwrap_or(""));
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

/// Sanitize a transport error message for [`PresenceState::error`]:
/// control characters dropped, trimmed, truncated to
/// [`MAX_COLLAB_ERROR_CHARS`] chars.
fn sanitize_error_message(message: &str) -> String {
    let cleaned: String = message.chars().filter(|c| !c.is_control()).collect();
    let truncated: String = cleaned
        .trim()
        .chars()
        .take(MAX_COLLAB_ERROR_CHARS)
        .collect();
    truncated.trim_end().to_string()
}

/// One presence heartbeat from a participant: their (sanitized)
/// display name and avatar colour, plus where their playhead is,
/// which model clips they have selected (`selection`, resolved
/// model clip ids), and which sequence is active for them
/// (`sequence_id`, wire name `sequenceId`).
///
/// Values are sanitized on construction via [`Self::new`], on copy
/// via [`Self::sanitized`], and again by transports when sending, so
/// a struct-literal `PresenceUpdate` with a dirty name/colour or a
/// non-finite playhead cannot put junk on the wire. The selection /
/// sequence fields sanitize via
/// [`sanitize_presence_selection`] /
/// [`sanitize_presence_sequence_id`] (server-mirroring caps).
///
/// Serde is back-compatible both ways: absent `selection` /
/// `sequenceId` fields deserialize as empty/`None` (old frames),
/// and empty/`None` fields are omitted on serialize, so the
/// pre-selection JSON shape is unchanged for an empty presence.
/// (The web `presence` frame itself still always carries
/// `"selection":[]` / `"sequenceId":null` when empty -- see
/// [`presence_frame`].)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresenceUpdate {
    pub name: String,
    pub color: String,
    pub playhead_sec: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selection: Vec<String>,
    #[serde(
        default,
        rename = "sequenceId",
        alias = "sequence_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub sequence_id: Option<String>,
}

impl PresenceUpdate {
    /// Sanitizing constructor: see the type docs for the rules.
    /// Selection/sequence start empty/`None`; chain
    /// [`Self::with_selection`] / [`Self::with_sequence_id`] (or use
    /// the [`presence_from_state`] builder) to set them.
    pub fn new(name: impl Into<String>, color: impl Into<String>, playhead_sec: f64) -> Self {
        Self {
            name: name.into(),
            color: color.into(),
            playhead_sec,
            selection: Vec::new(),
            sequence_id: None,
        }
        .sanitized()
    }

    /// Presence update for `participant` at `playhead_sec` (sanitized).
    pub fn from_participant(participant: &Participant, playhead_sec: f64) -> Self {
        Self::new(&participant.name, &participant.color, playhead_sec)
    }

    /// This update with `selection` replaced (sanitized copy; see
    /// [`sanitize_presence_selection`]). `selection` holds
    /// already-resolved model clip ids.
    pub fn with_selection(mut self, selection: Vec<String>) -> Self {
        self.selection = selection;
        self.sanitized()
    }

    /// This update with `sequence_id` replaced (sanitized copy;
    /// see [`sanitize_presence_sequence_id`]).
    pub fn with_sequence_id(mut self, sequence_id: Option<String>) -> Self {
        self.sequence_id = sequence_id;
        self.sanitized()
    }

    /// Clean copy: name/color sanitized (see
    /// [`sanitize_presence_name`]/[`sanitize_presence_color`]),
    /// playhead clamped to a finite `>= 0.0` value, selection and
    /// sequence sanitized/capped (see the type docs).
    pub fn sanitized(&self) -> Self {
        let name = sanitize_presence_name(&self.name);
        let color = sanitize_presence_color(&name, &self.color);
        Self {
            name,
            color,
            playhead_sec: sanitize_playhead_sec(self.playhead_sec),
            selection: sanitize_presence_selection(&self.selection),
            sequence_id: sanitize_presence_sequence_id(self.sequence_id.as_deref()),
        }
    }

    /// Sanitize in place (see [`Self::sanitized`]).
    pub fn sanitize(&mut self) {
        *self = self.sanitized();
    }

    /// The participant this update describes (sanitized copy), for
    /// building roster entries from the first presence heartbeat.
    pub fn to_participant(&self, is_self: bool) -> Participant {
        let clean = self.sanitized();
        Participant {
            name: clean.name,
            color: clean.color,
            is_self,
        }
    }
}

/// Pure builder for a full outbound [`PresenceUpdate`] from
/// resolved local state: the participant `name`/`color`, the
/// `playhead_sec`, the already-resolved selected model clip ids
/// (`selection`), and the active `sequence_id` (`None` for the
/// main/no-sequence case, wire `null`).
///
/// Resolving timeline indices to model clip ids is the caller's
/// job (app-side, via its index-parallel clip metadata -- this
/// module never sees mirror indices); the builder only sanitizes
/// every field (see [`PresenceUpdate::sanitized`]), so dirty ids,
/// blanks, duplicates and over-long values are normalized here.
/// There is deliberately no `playing` parameter: the web
/// `PresenceState` shape (`protocol.ts:47-51`) is
/// `{playhead, selection, sequenceId}` -- playback state is not
/// on the presence wire at all.
pub fn presence_from_state(
    name: impl Into<String>,
    color: impl Into<String>,
    playhead_sec: f64,
    selection: Vec<String>,
    sequence_id: Option<String>,
) -> PresenceUpdate {
    PresenceUpdate {
        name: name.into(),
        color: color.into(),
        playhead_sec,
        selection,
        sequence_id,
    }
    .sanitized()
}

impl Default for PresenceUpdate {
    /// `"Unknown"` with its palette colour at `0.0` seconds.
    fn default() -> Self {
        Self::new("Unknown", default_color_for_name("Unknown"), 0.0)
    }
}

/// Failure to establish a collaboration connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CollabError {
    /// No server is configured / no transport implementation is
    /// available for the URL. Its message is
    /// [`CLOUD_NOT_CONFIGURED`].
    NotConfigured,
    /// The URL is malformed for the transport in use.
    InvalidUrl(String),
    /// An operation needed a connection that does not exist.
    NotConnected,
    /// Any other transport failure, with its message.
    Transport(String),
}

impl CollabError {
    /// Human-readable message: [`CLOUD_NOT_CONFIGURED`] for
    /// [`Self::NotConfigured`], the payload for the others.
    pub fn message(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for CollabError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConfigured => write!(f, "{}", CLOUD_NOT_CONFIGURED),
            Self::InvalidUrl(url) => write!(f, "invalid collaboration url: {url}"),
            Self::NotConnected => write!(f, "not connected"),
            Self::Transport(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for CollabError {}

/// `Result` alias for transport operations.
pub type CollabResult<T> = Result<T, CollabError>;

/// One event from a [`CollabTransport`], drained by
/// [`CollabTransport::poll_events`]. Events arrive in the order the
/// transport produced them; [`CollabSession::pump`] applies them in
/// that order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CollabEvent {
    /// A participant appeared (or re-announced under a new name).
    ParticipantJoined(Participant),
    /// A participant left; the payload is their (sanitized) name,
    /// the identity key sessions remove by.
    ParticipantLeft(String),
    /// A participant's presence changed (colour, playhead,
    /// selection and/or sequence).
    PresenceUpdated(PresenceUpdate),
    /// A transport-level problem worth surfacing to the user.
    Error(String),
    /// One sequenced room op (`op` frame), forwarded for the app
    /// to apply at the model level via `crate::collab_ops`.
    /// Acked own echoes never reach here in `pump` output (mapped
    /// to [`CollabEvent::OwnAck`], T2865/C1); foreign ops and
    /// un-acked (gap/no-base) own echoes do -- a directly applied
    /// `RemoteOp` still does the session bookkeeping.
    /// [`CollabSession::apply_event`] leaves presence state
    /// untouched for it; the app intercept in `poll_collab` owns
    /// sequencing/application.
    RemoteOp(SequencedOp),
    /// The `welcome` payload that matters for doc-sync (slice 1):
    /// the snapshot to replace state with (when the server sent
    /// one), the ops tail after it, our room `role`, and whether
    /// the room still `needs_init`. Emitted only when the welcome
    /// carried a snapshot, a non-empty ops tail, or `needs_init`
    /// — a presence-only welcome produces no such event.
    RemoteWelcome {
        /// Room head sequence from the welcome frame.
        seq: u64,
        /// Snapshot `{seq, project}` when sent (project is the
        /// untruncated wire value).
        snapshot: Option<WireSnapshot>,
        /// Ops after the snapshot (or after our `lastSeq`).
        ops: Vec<SequencedOp>,
        /// Our room role (`"editor"`/`"viewer"`; `""` when absent).
        role: String,
        /// The room has no project yet: wait, never send `init`.
        needs_init: bool,
    },
    /// Our own submitted op came back sequenced (T2817 C1: the
    /// server has no ack frame -- the broadcast echo IS the ack).
    /// Produced by [`CollabSession::pump`] INSTEAD of a
    /// [`CollabEvent::RemoteOp`] for the same frame, but ONLY
    /// when the session actually acked it (contiguous `Apply`:
    /// pending spliced + confirmed seq advanced; or `Duplicate`:
    /// already confirmed, idempotent re-ack -- see
    /// [`CollabSession::apply_event`]). A gap/no-base own echo is
    /// NOT an `OwnAck`: it stays a `RemoteOp` (the app's
    /// contiguity check drops it; the session flags resync), so
    /// an `OwnAck` here may unconditionally advance the app's
    /// confirmed base with `op`. `op_id`/`seq` duplicate
    /// `op.op.op_id`/`op.seq` for convenience.
    OwnAck {
        /// The submitted op's id (`op.op_id`).
        op_id: String,
        /// Server-assigned sequence (`op.seq`).
        seq: u64,
        /// The full sequenced op, for the app's base application.
        op: SequencedOp,
    },
    /// The server rejected one of our submitted ops (`reject`
    /// frame, C2): the session has spliced it from the pending
    /// queue WITHOUT advancing the confirmed seq and flagged
    /// resync ([`CollabSession::resync_needed`]); the app rebuilds
    /// its live doc from base + remaining pending and surfaces the
    /// notice (next slice). `reason` is the wire `RejectReason`
    /// (`conflict|locked|stale|readonly|invalid|not-ready`;
    /// `""` when the frame carried none) and `detail` its text.
    OpRejected {
        /// The rejected op's id.
        op_id: String,
        /// Wire reject reason, sanitized (`""` when absent).
        reason: String,
        /// Wire reject detail, sanitized (`""` when absent).
        detail: String,
        /// `conflictSeq` when the server sent one.
        conflict_seq: Option<u64>,
        /// Raw `lockedBy` user object when sent (kept unflattened:
        /// this module has no `CollabUser` type).
        locked_by: Option<Value>,
    },
}

/// The collaboration transport seam: connect/disconnect, poll for
/// events, and push presence heartbeats. Implementations are
/// in-process today ([`LoopbackTransport`]); a websocket
/// implementation can replace it without touching widget or session
/// code. Object-safe (`Box<dyn CollabTransport>` works).
pub trait CollabTransport: Send {
    fn connect(&mut self, url: &str) -> Result<(), CollabError>;
    fn disconnect(&mut self);
    fn poll_events(&mut self) -> Vec<CollabEvent>;
    fn send_presence(&mut self, p: &PresenceUpdate);
    /// Queue one outbound room op for the wire (`op_frame` shape).
    ///
    /// Unlike presence, ops are never coalesced: every call is
    /// delivered in call order once the transport is joined (the
    /// websocket worker retains queued ops across reconnect
    /// attempts until its `welcome`; see [`WebSocketTransport`]).
    /// The default implementation drops the op: the stub and the
    /// loopback buses have no server to sequence ops (loopback
    /// rooms stay presence-only), and [`CollabSession`]'s pending
    /// queue -- not the transport -- is the resend authority for
    /// ack-lost ops. Implementations hand the op to their worker
    /// unconditionally; gating (connected / editor / confirmed
    /// base known) is the session's job in
    /// [`CollabSession::submit_op`].
    fn send_op(&mut self, op: &WireOp) {
        let _ = op; // default: dropped (see docs)
    }
    /// Ask the server to re-send from `last_seq` (mid-session
    /// `hello{lastSeq}` resync, T2817 C4: the gap recovery the web
    /// `client-engine` uses on the same socket; the cloud room
    /// intercepts `hello` before its joined-check, so a re-hello
    /// on a live socket re-welcomes with the ops tail/snapshot).
    /// `None` asks from scratch. The default is a no-op (stub /
    /// loopback: resync rides their next `connect` hello instead).
    /// [`WebSocketTransport`] posts `WsCmd::Hello`; a request made
    /// during a backoff wait is dropped there (the reconnect
    /// hello already carries the applied-seq hint), while one
    /// made pre-join on a connecting socket is held until joined.
    fn request_resync(&mut self, last_seq: Option<u64>) {
        let _ = last_seq; // default: no-op (see docs)
    }
    /// Forget the transport's reconnect sequence hint (T3114,
    /// B1-T1(a)): the next (re)connect `hello` then carries
    /// `lastSeq: null`, so the server re-offers its snapshot
    /// instead of an ops-only tail after a hint the app never
    /// applied (e.g. a snapshot refused because the local project
    /// is dirty -- the worker's hint advances on *forwarding*,
    /// before the app decides). The default is a no-op (stub /
    /// loopback have no worker hint to forget).
    /// [`WebSocketTransport`] posts `WsCmd::ResetSeqHint`; the
    /// worker applies it in its poll loop and during reconnect
    /// backoff waits, preserving the order of the commands
    /// around it. Session callers use
    /// [`CollabSession::reset_seq_hint`].
    fn reset_seq_hint(&mut self) {
        // default: no-op (see docs)
    }
    fn is_connected(&self) -> bool;
}

// -- LoopbackTransport: a real in-process bus -------------------------
//
// std-only: a process-wide registry (`OnceLock` + `Mutex`) maps a
// URL to a shared `Arc<Mutex<BusState>>`. Every transport that
// connects to the same URL joins the same bus/room; different URLs
// are isolated rooms. `loopback_pair` hands out two transports
// pre-bound to one bus for tests/demos. The registry holds only a
// `Weak` to each bus, so a room vanishes once its last transport is
// dropped -- no explicit teardown needed.

/// Per-endpoint bus state: events queued for this endpoint to drain,
/// and the last sanitized presence it announced (used to synthesize
/// `ParticipantJoined` for late joiners and `ParticipantLeft` on
/// disconnect).
struct BusEndpoint {
    queue: VecDeque<CollabEvent>,
    announced: Option<PresenceUpdate>,
}

/// One shared in-memory room.
struct BusState {
    url: String,
    next_endpoint_id: u64,
    endpoints: BTreeMap<u64, BusEndpoint>,
}

impl BusState {
    fn new(url: String) -> Self {
        Self {
            url,
            next_endpoint_id: 0,
            endpoints: BTreeMap::new(),
        }
    }

    fn alloc_endpoint_id(&mut self) -> u64 {
        loop {
            self.next_endpoint_id = self.next_endpoint_id.wrapping_add(1);
            if self.next_endpoint_id == 0 {
                self.next_endpoint_id = 1;
            }
            if !self.endpoints.contains_key(&self.next_endpoint_id) {
                return self.next_endpoint_id;
            }
        }
    }
}

/// Process-wide `url -> bus` registry (weak handles; see above).
fn loopback_buses() -> &'static Mutex<HashMap<String, Weak<Mutex<BusState>>>> {
    static BUSES: OnceLock<Mutex<HashMap<String, Weak<Mutex<BusState>>>>> = OnceLock::new();
    BUSES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The shared bus for `url` (trimmed by the caller), creating and
/// registering it on first use.
fn loopback_bus_for_url(url: &str) -> Arc<Mutex<BusState>> {
    let mut buses = lock_unpoisoned(loopback_buses());
    if let Some(bus) = buses.get(url).and_then(Weak::upgrade) {
        return bus;
    }
    let bus = Arc::new(Mutex::new(BusState::new(url.to_string())));
    buses.insert(url.to_string(), Arc::downgrade(&bus));
    bus
}

/// In-process [`CollabTransport`]: endpoints that connect to the
/// same URL share a bus (see [`loopback_pair`]).
///
/// Semantics:
///
/// * `connect` registers a fresh endpoint id. Connecting again to
///   the same URL while connected is an idempotent `Ok(())`;
///   connecting to a different URL first disconnects from the old
///   room (synthesizing `ParticipantLeft` there). A blank URL is
///   [`CollabError::NotConfigured`].
/// * A late joiner starts with a snapshot in its queue: for every
///   already-announced peer, `ParticipantJoined` followed by
///   `PresenceUpdated` with that peer's last presence.
/// * `send_presence` sanitizes the update and broadcasts to every
///   *other* endpoint (no self-echo). An endpoint's first presence
///   (or first under a new name) queues `ParticipantJoined` before
///   `PresenceUpdated`; a rename queues
///   `ParticipantLeft(old)` first. Later updates queue only
///   `PresenceUpdated`.
/// * `disconnect` unregisters the endpoint and queues
///   `ParticipantLeft(name)` to surviving peers (only if this
///   endpoint had announced a name). Dropping a connected transport
///   does the same. The transport keeps its bus/URL binding, so it
///   can reconnect to the same room.
/// * `send_op` is NOT overridden: loopback rooms are presence-only
///   test doubles with no sequencing server, so the trait default
///   drops ops (a bridged peer can never receive a fabricated
///   sequence). Op delivery is exercised over
///   [`WebSocketTransport`] against a fake server and through
///   recording transports at the session layer.
pub struct LoopbackTransport {
    bus: Option<Arc<Mutex<BusState>>>,
    url: Option<String>,
    endpoint_id: Option<u64>,
    local_name: Option<String>,
}

impl LoopbackTransport {
    /// A fresh, unbound, disconnected transport. `connect(url)`
    /// binds it to that URL's room.
    pub fn new() -> Self {
        Self {
            bus: None,
            url: None,
            endpoint_id: None,
            local_name: None,
        }
    }

    /// Two transports pre-bound to the shared bus for `url`
    /// (disconnected until each calls `connect`). See the free
    /// [`loopback_pair`].
    pub fn loopback_pair(url: &str) -> (Self, Self) {
        loopback_pair(url)
    }

    /// This transport's endpoint id on its bus, once connected.
    pub fn endpoint_id(&self) -> Option<u64> {
        self.endpoint_id
    }

    /// The URL this transport is bound to (connected or via
    /// [`Self::loopback_pair`]), trimmed.
    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }
}

impl Default for LoopbackTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for LoopbackTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoopbackTransport")
            .field("url", &self.url)
            .field("endpoint_id", &self.endpoint_id)
            .field("connected", &self.is_connected())
            .field("local_name", &self.local_name)
            .finish()
    }
}

impl CollabTransport for LoopbackTransport {
    fn connect(&mut self, url: &str) -> Result<(), CollabError> {
        let url = url.trim();
        if url.is_empty() {
            return Err(CollabError::NotConfigured);
        }
        if self.is_connected() && self.url.as_deref() == Some(url) {
            return Ok(());
        }
        if self.is_connected() {
            // Moving rooms: leave the old one (peers see us leave).
            self.disconnect();
        }
        let bus = match (&self.bus, &self.url) {
            (Some(bus), Some(bound)) if bound == url => Arc::clone(bus),
            _ => loopback_bus_for_url(url),
        };
        let endpoint_id = {
            let mut state = lock_unpoisoned(&bus);
            debug_assert_eq!(state.url, url);
            let endpoint_id = state.alloc_endpoint_id();
            // Late-joiner snapshot: announce every already-present
            // peer (join, then its last presence), in endpoint order.
            let mut snapshot: VecDeque<CollabEvent> = VecDeque::new();
            for endpoint in state.endpoints.values() {
                if let Some(announced) = &endpoint.announced {
                    snapshot.push_back(CollabEvent::ParticipantJoined(
                        announced.to_participant(false),
                    ));
                    snapshot.push_back(CollabEvent::PresenceUpdated(announced.clone()));
                }
            }
            state.endpoints.insert(
                endpoint_id,
                BusEndpoint {
                    queue: snapshot,
                    announced: None,
                },
            );
            endpoint_id
        };
        self.bus = Some(bus);
        self.url = Some(url.to_string());
        self.endpoint_id = Some(endpoint_id);
        self.local_name = None;
        Ok(())
    }

    fn disconnect(&mut self) {
        let (Some(bus), Some(endpoint_id)) = (self.bus.clone(), self.endpoint_id) else {
            self.endpoint_id = None;
            self.local_name = None;
            return;
        };
        {
            let mut state = lock_unpoisoned(&bus);
            let announced_name = state
                .endpoints
                .remove(&endpoint_id)
                .and_then(|endpoint| endpoint.announced.map(|update| update.name))
                .or_else(|| self.local_name.clone());
            if let Some(name) = announced_name {
                for endpoint in state.endpoints.values_mut() {
                    endpoint
                        .queue
                        .push_back(CollabEvent::ParticipantLeft(name.clone()));
                }
            }
        }
        self.endpoint_id = None;
        self.local_name = None;
        // Bus/URL binding is kept so reconnecting to the same room
        // (or `loopback_pair` reuse) lands back on this bus.
    }

    fn poll_events(&mut self) -> Vec<CollabEvent> {
        let (Some(bus), Some(endpoint_id)) = (self.bus.clone(), self.endpoint_id) else {
            return Vec::new();
        };
        let mut state = lock_unpoisoned(&bus);
        match state.endpoints.get_mut(&endpoint_id) {
            Some(endpoint) => endpoint.queue.drain(..).collect(),
            None => Vec::new(),
        }
    }

    fn send_presence(&mut self, p: &PresenceUpdate) {
        let (Some(bus), Some(endpoint_id)) = (self.bus.clone(), self.endpoint_id) else {
            return;
        };
        let update = p.sanitized();
        let mut state = lock_unpoisoned(&bus);
        let Some(endpoint) = state.endpoints.get_mut(&endpoint_id) else {
            return;
        };
        let previous_name = endpoint.announced.as_ref().map(|announced| announced.name.clone());
        endpoint.announced = Some(update.clone());
        self.local_name = Some(update.name.clone());

        let first_or_renamed = previous_name.as_deref() != Some(update.name.as_str());
        for (other_id, other) in state.endpoints.iter_mut() {
            if *other_id == endpoint_id {
                continue; // no self-echo
            }
            if first_or_renamed {
                if let Some(previous) = &previous_name {
                    other
                        .queue
                        .push_back(CollabEvent::ParticipantLeft(previous.clone()));
                }
                other.queue.push_back(CollabEvent::ParticipantJoined(
                    update.to_participant(false),
                ));
            }
            other
                .queue
                .push_back(CollabEvent::PresenceUpdated(update.clone()));
        }
    }

    fn is_connected(&self) -> bool {
        self.bus.is_some() && self.endpoint_id.is_some()
    }
}

impl Drop for LoopbackTransport {
    /// A connected transport dropped without `disconnect` still
    /// unregisters and tells its peers it left.
    fn drop(&mut self) {
        self.disconnect();
    }
}

/// Two [`LoopbackTransport`]s sharing the bus for `url` (trimmed),
/// both disconnected until `connect` is called on each. The URL is
/// just the in-memory room key -- no network is touched. A blank
/// URL yields two unbound transports.
pub fn loopback_pair(url: &str) -> (LoopbackTransport, LoopbackTransport) {
    let url = url.trim();
    if url.is_empty() {
        return (LoopbackTransport::new(), LoopbackTransport::new());
    }
    let bus = loopback_bus_for_url(url);
    let make = || LoopbackTransport {
        bus: Some(Arc::clone(&bus)),
        url: Some(url.to_string()),
        endpoint_id: None,
        local_name: None,
    };
    (make(), make())
}

// -- Loopback room URLs (T998): sanitized room ids --------------------
//
// A room id is the segment after `loopback://rooms/`; it doubles as
// the in-memory bus key, so canonicalising it here means differently
// spelled raw ids that filter to the same string (e.g. `"My Room"`
// and `"myroom"`) deliberately land in the same room. The rules are
// scheme-agnostic (`sanitize_room_id` knows nothing about
// `loopback://`) so a future websocket `.../rooms/{id}` URL (T922
// parity) can reuse the sanitiser; only the parser below is
// loopback-specific today.

/// URL prefix every loopback room URL starts with.
pub const LOOPBACK_ROOM_URL_PREFIX: &str = "loopback://rooms/";

/// Room id used when sanitizing leaves nothing (see
/// [`sanitize_room_id`]).
pub const DEFAULT_ROOM_ID: &str = "default-room";

/// Raw filter behind [`sanitize_room_id`]: trim, ASCII-lowercase,
/// keep only `[a-z0-9_-]`. May return an empty string.
fn filtered_room_id(room: &str) -> String {
    room.trim()
        .chars()
        .filter_map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                Some(c)
            } else {
                None
            }
        })
        .collect()
}

/// Canonical room id for `room`. Rules, in order:
///
/// 1. Trim surrounding whitespace.
/// 2. ASCII-lowercase (`A`..=`Z` -> `a`..=`z`; non-ASCII chars are
///    left as-is and so are dropped by the next step).
/// 3. Keep only `[a-z0-9_-]`; every other char is dropped -- not
///    replaced and not collapsed: interior spaces, `/` `\` `.`,
///    punctuation, control and non-ASCII chars simply vanish
///    (`"a/b c"` -> `"abc"`), while valid separators survive
///    verbatim (`"a--b__c"` stays `"a--b__c"`).
/// 4. If nothing remains, [`DEFAULT_ROOM_ID`] (`"default-room"`).
///
/// Total and idempotent: the result is never empty, and sanitizing
/// an already-sanitized id (including the default) returns it
/// unchanged. Pure.
pub fn sanitize_room_id(room: &str) -> String {
    let filtered = filtered_room_id(room);
    if filtered.is_empty() {
        DEFAULT_ROOM_ID.to_string()
    } else {
        filtered
    }
}

/// Loopback URL for `room`: `loopback://rooms/{sanitized}` (see
/// [`sanitize_room_id`]; a blank/invalid-only room maps to the
/// default room, so the result is never a blank URL). Connecting a
/// [`LoopbackTransport`] to this URL joins that room. Pure.
pub fn loopback_room_url(room: &str) -> String {
    format!("{}{}", LOOPBACK_ROOM_URL_PREFIX, sanitize_room_id(room))
}

/// Room id carried by a loopback room URL, if `url` is one.
///
/// The URL is trimmed first, then must start with the exact,
/// case-sensitive [`LOOPBACK_ROOM_URL_PREFIX`] (trailing slash
/// included). The remainder is filtered with the same rules as
/// [`sanitize_room_id`] but *without* the default fallback: if
/// nothing survives filtering the result is `None`, so a hand-typed
/// `loopback://rooms/` (or `.../é☃`) parses to `None` rather than
/// silently joining the default room -- while
/// `loopback_room_url("!!!")`, which builds the default-room URL,
/// round-trips to `Some("default-room")`. Extra path/query chars in
/// the remainder are filtered like any other invalid char
/// (`.../rooms/a/b c` -> `Some("abc")`).
///
/// No other scheme/shape is accepted today (`wss://...`,
/// `loopback://room/...`, `loopback://rooms` without the slash all
/// yield `None`); a future websocket URL parser can share
/// [`sanitize_room_id`] behind its own prefix. Pure.
pub fn room_id_from_url(url: &str) -> Option<String> {
    let remainder = url.trim().strip_prefix(LOOPBACK_ROOM_URL_PREFIX)?;
    let filtered = filtered_room_id(remainder);
    if filtered.is_empty() {
        None
    } else {
        Some(filtered)
    }
}

/// Already-connected loopback session for `room` (see
/// [`CollabSession::loopback_session`], which this forwards to):
/// builds the URL with [`loopback_room_url`], constructs a fresh
/// [`LoopbackTransport`] -- so the transport type is guaranteed,
/// unlike connecting a pre-built session of unknown preset -- and
/// connects it. No self participant is added; add one to
/// `state` and announce it with
/// [`CollabSession::sync_from_state`] /
/// [`CollabSession::sync_from_state_with_playhead`].
pub fn loopback_session(room: &str) -> CollabSession {
    CollabSession::loopback_session(room)
}

// -- WebSocketStub (honest stub) + WebSocketTransport (real, T922 P1) --

/// Stub [`CollabTransport`] for real (network) servers, kept beside
/// the real [`WebSocketTransport`] (T922 P1 split it out: it was
/// formerly a type alias of `WebSocketTransport`). `connect` always
/// returns [`CollabError::NotConfigured`] (message
/// [`CLOUD_NOT_CONFIGURED`]) -- for blank and real URLs alike -- and
/// the transport never reports connected. This preserves the
/// pre-T718 stub semantics: the UI must not claim a cloud
/// connection that does not exist. [`CollabSession::default`] /
/// [`CollabSession::websocket_stub`] use this stub, so an unwired
/// session keeps failing honestly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebSocketStub {
    attempted_url: Option<String>,
}

impl WebSocketStub {
    pub fn new() -> Self {
        Self::default()
    }

    /// The last non-blank URL a `connect` attempt was made with
    /// (cleared by `disconnect` and by a blank attempt).
    pub fn attempted_url(&self) -> Option<&str> {
        self.attempted_url.as_deref()
    }
}

impl CollabTransport for WebSocketStub {
    fn connect(&mut self, url: &str) -> Result<(), CollabError> {
        let url = url.trim();
        self.attempted_url = if url.is_empty() {
            None
        } else {
            Some(url.to_string())
        };
        Err(CollabError::NotConfigured)
    }

    fn disconnect(&mut self) {
        self.attempted_url = None;
    }

    fn poll_events(&mut self) -> Vec<CollabEvent> {
        Vec::new()
    }

    fn send_presence(&mut self, _p: &PresenceUpdate) {
        // Disconnected: presence goes nowhere (and is not queued).
    }

    fn is_connected(&self) -> bool {
        false
    }
}

/// App-level ping cadence (design §6): the worker sends
/// [`ping_frame`] this often while joined; the server's `pong`
/// produces no native event.
pub const COLLAB_WS_PING_INTERVAL_SECS: u64 = 25;

/// Worker read-poll tick: the underlying `TcpStream` read timeout
/// bounding every worker loop iteration (command drain, presence
/// flush, ping check, silence-watchdog check, socket read).
const WS_READ_POLL_TIMEOUT: Duration = Duration::from_millis(200);

/// Bounded initial-dial budgets for the worker
/// (`RUNNER-TIMEOUT-POLICY.md` §5/§8 P2-2, class E): the TCP dial
/// (`connect_timeout`), the handshake read, and every write are each
/// armed at 10 s. The 200 ms [`WS_READ_POLL_TIMEOUT`] tick is armed
/// only *after* the handshake completes -- arming it before would
/// spuriously fail the handshake (§2.6 sequencing).
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// See [`WS_CONNECT_TIMEOUT`]: read timeout armed before (and during)
/// the handshake, dropped to [`WS_READ_POLL_TIMEOUT`] afterwards.
const WS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// See [`WS_CONNECT_TIMEOUT`]: armed before the handshake and kept
/// as the steady-state write timeout afterwards.
const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Post-join silence-watchdog window (`RUNNER-TIMEOUT-POLICY.md`
/// §2.6(iii) / §8 P3, class E): after `welcome` joins the room, no
/// successful frame (Text/Binary/Ping/Pong) for longer than this is
/// a dead connection -- 75 s = 3 x the 25 s app-ping interval
/// ([`COLLAB_WS_PING_INTERVAL_SECS`]). The watchdog is armed only at
/// join (see [`silence_watchdog_expired`] and the worker): pre-join
/// silence keeps the T1622 bounded dial/handshake budgets, never
/// this window (§2.6 sequencing).
pub(crate) const WS_SILENCE_TIMEOUT: Duration = Duration::from_secs(75);

/// `Error` text emitted when [`WS_SILENCE_TIMEOUT`] expires. The
/// spec (§2.6(iii)/§8 P3) prescribes only the shape -- the existing
/// terminal `ws_fail` error event -- and §6's normative-string table
/// has no collab entry, so this string is the documented deviation:
/// it follows the worker's existing `collaboration connection
/// lost: ...` terminal shape.
pub(crate) const WS_SILENCE_ERROR_MESSAGE: &str =
    "collaboration connection lost: no frames received";

/// Reconnect backoff policy (T922 P2 partial, design §7): an
/// initial connect plus up to [`WS_RECONNECT_MAX_RECONNECTS`]
/// reconnects, with the delay before a reconnect given by
/// [`reconnect_backoff_delay`] -- `min(15s, base * 2^attempt)`
/// (base 1s by default: 1s, 2s, 4s, 8s, 15s, 15s; no jitter,
/// web parity). The attempt counter resets only on `welcome`
/// (design §7's documented deviation from web's reset-on-open),
/// so a server that accepts then drops before `welcome` exhausts
/// the budget instead of looping forever.
pub const WS_RECONNECT_BASE_DELAY: Duration = Duration::from_secs(1);

/// Cap for [`reconnect_backoff_delay`] (design §7:
/// `min(15_000, 1000 * 2^attempt)` ms).
pub const WS_RECONNECT_MAX_DELAY: Duration = Duration::from_secs(15);

/// Maximum reconnect attempts after the initial connect (design
/// §7/§13.8: initial + 6 reconnects = 7 sockets total), then the
/// worker emits one terminal `Error` via `ws_fail`.
pub const WS_RECONNECT_MAX_RECONNECTS: u32 = 6;

/// Slice granularity for checking the command channel during a
/// reconnect backoff wait (see `ws_wait_reconnect_backoff`): a
/// queued disconnect aborts the wait within one slice instead of
/// after the full delay.
const WS_RECONNECT_CMD_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Reconnect delay before reconnect attempt `attempt` (0-based:
/// `0` is the first reconnect, waited out after the initial
/// failure/drop), using the default base
/// [`WS_RECONNECT_BASE_DELAY`]. Pure: `min(15s, 1s * 2^attempt)`,
/// saturating at the cap for arbitrarily large attempts.
pub fn reconnect_backoff_delay(attempt: u32) -> Duration {
    reconnect_backoff_delay_with_base(attempt, WS_RECONNECT_BASE_DELAY)
}

/// [`reconnect_backoff_delay`] with an explicit `base` (the
/// transport's configured `reconnect_base`). Saturating: overflow
/// or a huge shift yields [`WS_RECONNECT_MAX_DELAY`]; a zero base
/// yields a zero delay (attempts are still bounded by
/// [`WS_RECONNECT_MAX_RECONNECTS`]).
fn reconnect_backoff_delay_with_base(attempt: u32, base: Duration) -> Duration {
    if base.is_zero() {
        return Duration::ZERO;
    }
    match 1u32
        .checked_shl(attempt)
        .and_then(|factor| base.checked_mul(factor))
    {
        Some(delay) => delay.min(WS_RECONNECT_MAX_DELAY),
        None => WS_RECONNECT_MAX_DELAY,
    }
}

/// Command channel (UI thread -> worker thread) for
/// [`WebSocketTransport`].
enum WsCmd {
    /// Latest sanitized presence (coalesced; presence is ephemeral).
    Presence(PresenceUpdate),
    /// One outbound room op (T2865): NOT coalesced -- the worker
    /// queues these FIFO and flushes each exactly once per posting
    /// once joined (`op_frame` on the socket), retaining unsent
    /// ones across reconnect attempts like presence (queued-op
    /// dedupe is by `op_id` within the retained queue only; the
    /// session pending queue remains the ack-lost resend authority
    /// and a resend after a successful flush re-posts, which the
    /// server dedupes by `opId+clientId`).
    Op(WireOp),
    /// Mid-session resync request (T2817 C4): re-send `hello` with
    /// `last_seq` (the session's confirmed seq) on the live socket
    /// so the server re-welcomes with the missing tail/snapshot.
    /// Held until joined on the current connection; dropped in
    /// backoff (the (re)connect hello carries the worker's
    /// applied hint instead).
    Hello { last_seq: Option<u64> },
    /// Forget the applied-sequence hint (T3114, B1-T1(a)): the
    /// worker sets `applied_seq = None`, so the next (re)connect
    /// `hello` carries `lastSeq: null` and the server re-offers
    /// its snapshot. Posted when the app refuses a forwarded
    /// snapshot (spec D2 dirty guard) -- the hint had already
    /// advanced on forwarding, before the app decided, and would
    /// otherwise overclaim forever (ops-only welcomes, no base).
    /// Drained like the other commands (poll loop / backoff wait),
    /// in posting order relative to them.
    ResetSeqHint,
    /// Stop: worker sends close 1000 `"left"` (best effort) and exits.
    Disconnect,
}

/// Live worker state owned by [`WebSocketTransport`]: the command
/// sender, the event receiver drained by `poll_events`, the
/// joined/live flag set by the worker after `welcome`, and the
/// worker handle.
struct WebSocketInner {
    cmd_tx: mpsc::Sender<WsCmd>,
    event_rx: mpsc::Receiver<CollabEvent>,
    live: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    /// Canonical URL this worker was spawned for.
    url: String,
}

/// Real blocking [`CollabTransport`] over a websocket (T922 P1,
/// P2 partial reconnect, design §7/§9/§12): one dedicated worker
/// thread owns the tungstenite socket exclusively (bounded
/// `connect_timeout` dial + `tungstenite::client::client`
/// handshake in the worker, `hello` first, then the pure wire
/// layer below); the caller thread talks only through mpsc
/// channels and an atomic live flag, so no network IO ever blocks
/// the UI. `ws://` only: no TLS features are enabled (`wss://` is
/// still P2), but unlike P1 the worker now auto-reconnects with
/// bounded exponential backoff (see below). Rename-reconnect is
/// still P2.
///
/// Identity: the [`CollabTransport::connect`] trait carries only a
/// URL, but `hello` must be the first frame, so the hello identity
/// is set on this struct before connecting via
/// [`Self::with_identity`]. Without one, the hello uses
/// [`CollabIdentity::default`] (`client_id` `"anon"`, name
/// `"Unknown"`). The invite `key` is held in memory only and is
/// redacted in `Debug` (via [`CollabIdentity`]); it is never logged
/// and never enters the URL.
///
/// `connect` semantics:
///
/// * Synchronous validation only: blank URL or a bare origin with
///   no room path -> [`CollabError::NotConfigured`]; malformed URL
///   or a non-`ws`/`wss`/`http`/`https` scheme (including
///   `loopback://`, which only [`LoopbackTransport`] accepts) ->
///   [`CollabError::InvalidUrl`]; `wss://`/`https://` ->
///   [`CollabError::Transport`] (no TLS feature in P1). Pass a full
///   canonical `ws://host/v1/collab/rooms/{room}/ws` URL (see
///   [`ws_url_for_room`]).
/// * A valid `ws://` URL spawns the worker and returns `Ok(())`
///   immediately; the handshake happens in the worker.
///   [`CollabTransport::is_connected`] is `false` until `welcome`
///   arrives.
///   Retryable handshake/network failures are silent while the
///   reconnect budget remains (design §5.5: no `Error` for
///   transient retries): the worker waits
///   [`reconnect_backoff_delay`] (base overridable via
///   [`Self::with_reconnect_base`]; per-attempt dial/handshake
///   budget overridable via [`Self::with_connect_timeout`]) in
///   command-channel slices --
///   a disconnect queued during the wait aborts promptly -- then
///   re-dials the same URL with the same identity via
///   `ws_bounded_connect` and re-sends `hello`. The attempt
///   counter resets only on `welcome` (design §7), so
///   accept-then-drop-before-`welcome` loops exhaust the budget:
///   initial + [`WS_RECONNECT_MAX_RECONNECTS`] reconnects, then
///   one terminal [`CollabEvent::Error`] (the last failure text,
///   e.g. `collaboration handshake failed (HTTP 403 ...)`) via
///   `ws_fail`, marked disconnected. Close frames 4403
///   (forbidden) and 4409 (client-id-in-use/replaced) are
///   terminal with no reconnect (design §5.5/§7: a single `Error`
///   event); other close frames retry within budget. After
///   `welcome` joins the room, a silence watchdog (§2.6(iii),
///   T1631) applies: no successful frame (message, server Ping,
///   or Pong) for over [`WS_SILENCE_TIMEOUT`] (75 s = 3 ping
///   intervals) ends the connection the same retryable way, with
///   [`WS_SILENCE_ERROR_MESSAGE`] as its failure text;
///   `last_rx` is armed at `welcome`, so a reconnect resets the
///   watchdog clock at its join. Inbound wire `error` frames
///   become `Error("{code}: {message}")` without ending the
///   connection (existing P1 behaviour).
/// * Connecting to the URL already live is an idempotent `Ok(())`;
///   connecting elsewhere first disconnects the old worker (close
///   1000 `"left"`).
///
/// `hello.lastSeq` is `null` on a fresh join, then the worker's
/// contiguously-forwarded applied seq on reconnects (slice 1
/// replaced the T1086 keep-null rule once snapshot/ops forwarding
/// landed -- see `ws_worker`; a bare `welcome.seq` is never
/// claimed as a resume point). The same identity is always
/// re-sent. If the app refuses a forwarded snapshot, it forgets
/// the hint via [`CollabTransport::reset_seq_hint`] (T3114), so
/// the next reconnect `hello` is `null` again and the server
/// re-offers the snapshot instead of an ops-only tail.
///
/// Presence: [`Self::send_presence`] sanitizes and posts to the
/// worker, which keeps only the latest (coalescing bursts,
/// including during a reconnect backoff), holds it until
/// `welcome`, then flushes it and dedupes identical consecutive
/// frames per connection (the dedupe resets on reconnect, and
/// the retained latest presence is re-published after re-join).
/// Ops ([`CollabTransport::send_op`]): posted as `WsCmd::Op`,
/// retained FIFO by the worker (including across backoff waits
/// and reconnect attempts, never coalesced) and flushed with
/// [`op_frame`] once joined; `reject` frames are forwarded as
/// [`CollabEvent::OpRejected`]. Before any `connect` an op goes
/// nowhere (the session queue retains it for resend).
///
/// Before any `connect` presence goes nowhere (stub parity).
/// Name/colour are not in the wire presence frame (they live
/// only in `hello`): changing them takes effect on the next
/// connect via a new [`Self::with_identity`] -- the automatic
/// rename-reconnect is P2.
///
/// `disconnect` signals the worker (best-effort close 1000
/// `"left"` on a live socket; during a backoff wait it aborts
/// the wait promptly with no further attempt), then joins it
/// with a bounded wait (so dropping or disconnecting during a
/// still-blocking handshake detaches instead of hanging the
/// caller). Dropping a connected transport does the same.
///
/// Unlike the stub this type cannot derive `Clone`/`PartialEq`/
/// `Eq` (it owns channels and a thread handle); `Default` is
/// `new()`. [`WebSocketStub`] keeps the old stub behaviour and
/// derives for any wiring that wants them.
pub struct WebSocketTransport {
    inner: Option<WebSocketInner>,
    identity: Option<CollabIdentity>,
    attempted_url: Option<String>,
    reconnect_base: Duration,
    connect_timeout: Duration,
}

impl WebSocketTransport {
    /// A fresh, disconnected transport with no identity (hello
    /// falls back to anonymous/`"Unknown"`; see the type docs).
    pub fn new() -> Self {
        Self {
            inner: None,
            identity: None,
            attempted_url: None,
            reconnect_base: WS_RECONNECT_BASE_DELAY,
            connect_timeout: WS_CONNECT_TIMEOUT,
        }
    }

    /// Builder: set the [`CollabIdentity`] whose sanitized fields
    /// are sent in the `hello` frame at the next `connect`. Calling
    /// this while connected stores the identity for the *next*
    /// connect only; the live socket keeps the hello it was joined
    /// with (rename-reconnect is P2).
    pub fn with_identity(mut self, identity: CollabIdentity) -> Self {
        self.identity = Some(identity.sanitized());
        self
    }

    /// The identity set via [`Self::with_identity`], if any.
    pub fn identity(&self) -> Option<&CollabIdentity> {
        self.identity.as_ref()
    }

    /// Builder: set the base reconnect-backoff delay (`attempt=0`
    /// delay, doubling per attempt, capped at
    /// [`WS_RECONNECT_MAX_DELAY`]; default
    /// [`WS_RECONNECT_BASE_DELAY`] = 1s per design §7). Tests/app
    /// code can shorten it so reconnect budgets exhaust fast; a
    /// zero base retries immediately (still bounded by
    /// [`WS_RECONNECT_MAX_RECONNECTS`]). Calling this while
    /// connected stores the base for the *next* `connect` only;
    /// the live worker keeps the base it was spawned with.
    pub fn with_reconnect_base(mut self, reconnect_base: Duration) -> Self {
        self.reconnect_base = reconnect_base;
        self
    }

    /// The reconnect-backoff base set via
    /// [`Self::with_reconnect_base`] (default
    /// [`WS_RECONNECT_BASE_DELAY`]).
    pub fn reconnect_base(&self) -> Duration {
        self.reconnect_base
    }

    /// Builder: set the per-attempt dial/handshake budget handed to
    /// the worker's bounded connect (the `connect_timeout` dial and
    /// the handshake read/write timeouts are each armed at this
    /// budget; default [`WS_CONNECT_TIMEOUT`] = 10 s per
    /// RUNNER-TIMEOUT-POLICY §8 P2-2). Tests can shorten it so a
    /// refused/dropped dial exhausts the reconnect budget fast even
    /// when the OS is slow to refuse -- on Windows a refused
    /// loopback connect can take ~2 s to surface its reset, which
    /// across initial + [`WS_RECONNECT_MAX_RECONNECTS`] sockets far
    /// exceeds a 5 s test poll deadline. A zero budget restores the
    /// default (zero is not a usable socket timeout). Calling this
    /// while connected stores the budget for the *next* `connect`
    /// only; the live worker keeps the budget it was spawned with.
    pub fn with_connect_timeout(mut self, connect_timeout: Duration) -> Self {
        self.connect_timeout = if connect_timeout.is_zero() {
            WS_CONNECT_TIMEOUT
        } else {
            connect_timeout
        };
        self
    }

    /// The per-attempt dial/handshake budget set via
    /// [`Self::with_connect_timeout`] (default
    /// [`WS_CONNECT_TIMEOUT`]).
    pub fn connect_timeout(&self) -> Duration {
        self.connect_timeout
    }

    /// The last non-blank URL a `connect` attempt was made with
    /// (cleared by `disconnect`, and by a blank attempt while
    /// disconnected).
    pub fn attempted_url(&self) -> Option<&str> {
        self.attempted_url.as_deref()
    }
}

impl Default for WebSocketTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for WebSocketTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let url = self.inner.as_ref().map(|inner| inner.url.as_str());
        f.debug_struct("WebSocketTransport")
            .field("attempted_url", &self.attempted_url)
            .field("url", &url)
            .field("connected", &self.is_connected())
            .field("identity", &self.identity)
            .field("reconnect_base", &self.reconnect_base)
            .field("connect_timeout", &self.connect_timeout)
            .finish()
    }
}

/// Canonicalize a `connect` URL for [`WebSocketTransport`] (see its
/// docs for the error mapping). Accepted inputs: full canonical
/// `ws(s)://host[:port]/path...` URLs and their `http(s)://`
/// spellings (scheme remapped like [`ws_url_for_room`]); any query
/// or fragment is dropped so no key-like token can reach the wire
/// URL from here.
fn normalize_ws_connect_url(url: &str) -> Result<String, CollabError> {
    let url = url.trim();
    if url.is_empty() {
        return Err(CollabError::NotConfigured);
    }
    if url.chars().any(|c| c.is_control()) {
        return Err(CollabError::InvalidUrl(url.to_string()));
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(CollabError::InvalidUrl(url.to_string()));
    };
    let ws_scheme = match scheme.to_ascii_lowercase().as_str() {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        _ => return Err(CollabError::InvalidUrl(url.to_string())),
    };
    let authority_end = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let authority = clean_ws_authority(&rest[..authority_end])
        .ok_or_else(|| CollabError::InvalidUrl(url.to_string()))?;
    if ws_scheme == "wss" {
        // No TLS features are enabled in P1 (ws:// only); the rustls
        // `wss://` path is P2 (design §11.3/§12).
        return Err(CollabError::Transport(
            "wss:// collaboration requires TLS support (rustls), \
             which is not enabled in P1; use ws://"
                .to_string(),
        ));
    }
    let raw_path = &rest[authority_end..];
    let path_end = raw_path
        .find(|c| c == '?' || c == '#')
        .unwrap_or(raw_path.len());
    let path = &raw_path[..path_end];
    if path.is_empty() || path == "/" {
        // Bare origin: no room is configured on the transport in
        // P1, so there is no canonical room URL to build -- fail
        // honestly instead of inventing a room.
        return Err(CollabError::NotConfigured);
    }
    Ok(format!("{ws_scheme}://{authority}{path}"))
}

/// Whether a tungstenite error is just a read-timeout poll tick (no
/// frame yet): the underlying stream timeout surfaces as
/// `WouldBlock` (Windows) or `TimedOut` (Unix); `Interrupted` is
/// treated the same way.
fn ws_err_is_would_block(error: &tungstenite::Error) -> bool {
    matches!(
        error,
        tungstenite::Error::Io(io)
            if matches!(
                io.kind(),
                std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::Interrupted
            )
    )
}

/// Send one text frame, retrying would-block flushes briefly. Any
/// other error is returned to the caller, which treats it as a
/// connection failure (bounded reconnect, or terminal on
/// exhaustion).
fn ws_send_text<S: std::io::Read + std::io::Write>(
    socket: &mut tungstenite::WebSocket<S>,
    text: String,
) -> Result<(), tungstenite::Error> {
    let mut attempt = 0u32;
    loop {
        match socket.send(Message::Text(text.clone())) {
            Ok(()) => return Ok(()),
            Err(error) => {
                if attempt < 50 && ws_err_is_would_block(&error) {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                return Err(error);
            }
        }
    }
}

/// Worker-side text for a failed `connect` handshake: the HTTP
/// status for a non-101 handshake reply (403 forbidden origin,
/// 404 room, ...), else the transport error's own text (which names
/// e.g. the disabled-TLS case for `wss://`).
fn ws_connect_error_message(error: &tungstenite::Error) -> String {
    match error {
        tungstenite::Error::Http(response) => {
            format!("collaboration handshake failed (HTTP {})", response.status())
        }
        _ => format!("collaboration connection failed: {error}"),
    }
}

/// `(host, port)` to dial for a canonical `ws://authority/path` URL
/// (the output of [`normalize_ws_connect_url`], whose authority
/// [`clean_ws_authority`] already validated and de-userinfo'd): an
/// explicit port wins, otherwise the ws default 80. Bracketed IPv6
/// hosts are unbracketed. `None` on any other shape -- the worker
/// maps it to the existing connection-failed error shape, and
/// canonical URLs from `normalize_ws_connect_url` always parse.
fn ws_url_host_port(url: &str) -> Option<(String, u16)> {
    let rest = url.strip_prefix("ws://")?;
    let authority_end = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return None;
    }
    if let Some(bracketed) = authority.strip_prefix('[') {
        let close = bracketed.find(']')?;
        let host = &bracketed[..close];
        if host.is_empty() {
            return None;
        }
        let after = &bracketed[close + 1..];
        if after.is_empty() {
            return Some((host.to_string(), 80));
        }
        let port_text = after.strip_prefix(':')?;
        return Some((host.to_string(), port_text.parse::<u16>().ok()?));
    }
    match authority.rsplit_once(':') {
        Some((host, port_text)) if !host.is_empty() && !host.contains(':') => {
            Some((host.to_string(), port_text.parse::<u16>().ok()?))
        }
        Some(_) => None,
        None => Some((authority.to_string(), 80)),
    }
}

/// Dial + handshake with bounded timeouts (`RUNNER-TIMEOUT-POLICY.md`
/// §8 P2-2): resolve the URL's host/port to its first address,
/// `connect_timeout` the dial at `dial_budget`, arm handshake-scale
/// read/write timeouts (also `dial_budget`) *before* the handshake,
/// then run the
/// `tungstenite::client::client` handshake over that stream. The
/// spec's `WebSocket::from_raw_socket` sketch is realized via
/// `client()` instead: `from_raw_socket` performs *no* handshake, so
/// it cannot preserve the HTTP-status error taxonomy -- `client()`
/// does the real handshake (deviation documented in T1622's report).
/// A handshake `Interrupted` (a would-block read/write timeout on
/// Unix) is retried only until the handshake deadline, then mapped
/// to the existing connection-failed shape; a `Failure` maps through
/// [`ws_connect_error_message`] exactly as `tungstenite::connect`
/// errors did, HTTP status included. The caller drops the read
/// timeout to the 200 ms poll tick afterwards (sequencing, §2.6);
/// the write timeout stays armed. Note `client()` does not follow
/// the redirects `tungstenite::connect` did (max 3): a redirecting
/// handshake reply now surfaces as its HTTP status, like any other
/// non-101 reply -- the canonical room URL never redirects.
fn ws_bounded_connect(
    url: &str,
    dial_budget: Duration,
) -> Result<tungstenite::WebSocket<TcpStream>, String> {
    // Zero is not a usable socket timeout; the transport builder
    // already normalizes it, but clamp here too so no caller can
    // arm 0 -- a zero budget falls back to the default triple (the
    // §8 P2-2 constants, 10 s each); any other budget arms dial,
    // handshake-read and write all at that budget.
    let (dial_timeout, handshake_timeout, write_timeout) = if dial_budget.is_zero() {
        (
            WS_CONNECT_TIMEOUT,
            WS_HANDSHAKE_TIMEOUT,
            WS_WRITE_TIMEOUT,
        )
    } else {
        (dial_budget, dial_budget, dial_budget)
    };
    let (host, port) = ws_url_host_port(url).ok_or_else(|| {
        format!("collaboration connection failed: invalid websocket url {url}")
    })?;
    let addr = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|error| format!("collaboration connection failed: {error}"))?
        .next()
        .ok_or_else(|| {
            format!("collaboration connection failed: cannot resolve host {host}")
        })?;
    let tcp = TcpStream::connect_timeout(&addr, dial_timeout)
        .map_err(|error| format!("collaboration connection failed: {error}"))?;
    tcp.set_read_timeout(Some(handshake_timeout))
        .map_err(|error| format!("collaboration connection failed: {error}"))?;
    tcp.set_write_timeout(Some(write_timeout))
        .map_err(|error| format!("collaboration connection failed: {error}"))?;
    let deadline = Instant::now() + handshake_timeout;
    let mut handshake = tungstenite::client::client(url, tcp);
    loop {
        match handshake {
            Ok((socket, _response)) => return Ok(socket),
            Err(tungstenite::handshake::HandshakeError::Failure(error)) => {
                return Err(ws_connect_error_message(&error));
            }
            Err(tungstenite::handshake::HandshakeError::Interrupted(mid)) => {
                if Instant::now() >= deadline {
                    return Err(format!(
                        "collaboration connection failed: handshake timed out after {handshake_timeout:?}"
                    ));
                }
                handshake = mid.handshake();
            }
        }
    }
}

/// Map a peer close frame to the `Error` event text (design §5.5):
/// 4403 is the server's bad-key `forbidden`, 4409 a clientId
/// clash/replacement; both are terminal (no reconnect, design
/// §5.5/§7 -- see [`ws_close_is_terminal`]).
fn ws_close_error_message(frame: Option<CloseFrame>) -> String {
    match frame {
        Some(frame) => {
            let code = u16::from(frame.code);
            let reason = frame.reason.to_string();
            let suffix = if reason.is_empty() {
                String::new()
            } else {
                format!(": {reason}")
            };
            match code {
                4403 => format!("forbidden: connection closed with code 4403{suffix}"),
                4409 => {
                    format!("client-id-in-use/replaced: connection closed with code 4409{suffix}")
                }
                _ => format!("connection closed with code {code}{suffix}"),
            }
        }
        None => "connection closed".to_string(),
    }
}

/// Whether a peer close frame is terminal with no reconnect
/// (design §5.5/§7): 4403 `forbidden` (bad/absent key -- retrying
/// with the same key cannot succeed) and 4409
/// client-id-in-use/replaced (retrying with the same clientId
/// would loop/replace). Every other close is a retryable drop
/// within the reconnect budget.
fn ws_close_is_terminal(frame: &Option<CloseFrame>) -> bool {
    matches!(
        frame.as_ref().map(|frame| u16::from(frame.code)),
        Some(4403) | Some(4409)
    )
}

/// `peers` with our own client ids removed (the transport-side
/// half of `diff_peers`' no-self-filter contract, mirroring
/// loopback's no-self-echo).
fn wire_peers_excluding_self(peers: &[WirePeer], own_ids: &[String]) -> Vec<WirePeer> {
    peers
        .iter()
        .filter(|peer| {
            let id = sanitize_collab_id(&peer.client_id);
            !own_ids.iter().any(|own| own == &id)
        })
        .cloned()
        .collect()
}

/// Diff a fresh full peer list against `prev` (both self-filtered),
/// update `prev`, and forward the synthesized events. Returns
/// `false` when the event receiver is gone (transport dropped).
fn ws_emit_peers_diff(
    peers: &[WirePeer],
    prev: &mut Vec<WirePeer>,
    own_ids: &[String],
    event_tx: &mpsc::Sender<CollabEvent>,
) -> bool {
    let next = wire_peers_excluding_self(peers, own_ids);
    let events = diff_peers(prev, &next);
    *prev = next;
    for event in events {
        if event_tx.send(event).is_err() {
            return false;
        }
    }
    true
}

/// Join a worker handle, waiting at most ~2s: an established worker
/// exits within one read-poll tick of a disconnect command, but a
/// worker still in its bounded initial dial/handshake
/// ([`WS_CONNECT_TIMEOUT`] + [`WS_HANDSHAKE_TIMEOUT`], 10 s each)
/// must not hang the caller that long -- then the handle is detached
/// (dropped) and the worker exits on its own once the dial/handshake
/// resolves or times out (it re-checks the queued disconnect
/// command). The 2 s detach stays: it is shorter than the bounded
/// dial budget, so disconnect must not wait the budget out.
fn ws_join_bounded(handle: JoinHandle<()>) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !handle.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    if handle.is_finished() {
        let _ = handle.join();
    }
}

/// Send one (sanitized) `Error` event; a gone receiver just means
/// the transport was dropped, which the worker treats as exit.
fn ws_emit_error(event_tx: &mpsc::Sender<CollabEvent>, message: String) {
    let _ = event_tx.send(CollabEvent::Error(sanitize_error_message(&message)));
}

/// Terminal worker failure: clear the live flag and emit one
/// `Error` event (the caller then returns, ending the thread).
/// Used directly for terminal close codes and, in the worker's
/// outer loop, when the bounded reconnect budget is exhausted.
fn ws_fail(event_tx: &mpsc::Sender<CollabEvent>, live: &AtomicBool, message: String) {
    live.store(false, Ordering::SeqCst);
    ws_emit_error(event_tx, message);
}

/// Pure silence-watchdog boundary check (`RUNNER-TIMEOUT-POLICY.md`
/// §2.6(iii): "no successful frame for >75 s"): expired iff strictly
/// more than `window` elapsed between `last_rx` and `now` -- at
/// exactly `window` the peer has had its full window and is not yet
/// expired. `saturating_duration_since` keeps a `now` before
/// `last_rx` (or a zero window at the same instant) unexpired
/// rather than panicking. The worker consults this only once
/// joined, with `last_rx` armed at the `welcome` join moment.
pub(crate) fn silence_watchdog_expired(last_rx: Instant, now: Instant, window: Duration) -> bool {
    now.saturating_duration_since(last_rx) > window
}

/// Queue one op in the worker's retained FIFO (see `WsCmd::Op`):
/// an `op_id` already queued is not queued twice, so a session
/// resend racing the first posting cannot double-send from the
/// retained queue (a re-post after a successful flush is a new
/// send the server dedupes).
fn queue_retained_op(queue: &mut VecDeque<WireOp>, op: WireOp) {
    if !queue.iter().any(|queued| queued.op_id == op.op_id) {
        queue.push_back(op);
    }
}

/// Wait out one reconnect backoff delay in `recv_timeout`
/// slices (`WS_RECONNECT_CMD_POLL_INTERVAL`) so a `Disconnect`
/// command queued during the wait aborts it promptly instead of
/// after the full delay (design §7/§9). Presence commands
/// arriving during the wait are coalesced into
/// `latest_presence` (not lost) and the remaining delay is still
/// honoured. Ops arriving during the wait are retained FIFO in
/// `retained_ops` (not lost, not coalesced -- T2817 C5; an op
/// submitted in backoff must survive to the next join), and
/// `Hello` resync requests are dropped (the reconnect hello
/// supersedes them). A `ResetSeqHint` arriving during the wait
/// clears `applied_seq` (T3114) so the reconnect `hello` that
/// ends the wait carries `lastSeq: null`. Returns `true` when
/// the delay elapsed, `false` when aborted (disconnect command,
/// or the command channel closed because the transport is gone).
fn ws_wait_reconnect_backoff(
    cmd_rx: &mpsc::Receiver<WsCmd>,
    delay: Duration,
    latest_presence: &mut Option<PresenceUpdate>,
    retained_ops: &mut VecDeque<WireOp>,
    applied_seq: &mut Option<u64>,
) -> bool {
    let deadline = Instant::now() + delay;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        let slice = remaining.min(WS_RECONNECT_CMD_POLL_INTERVAL);
        match cmd_rx.recv_timeout(slice) {
            Ok(WsCmd::Presence(update)) => {
                *latest_presence = Some(update.sanitized());
            }
            Ok(WsCmd::Op(op)) => queue_retained_op(retained_ops, op),
            Ok(WsCmd::Hello { .. }) => {} // reconnect hello supersedes
            Ok(WsCmd::ResetSeqHint) => reset_seq_hint(applied_seq),
            Ok(WsCmd::Disconnect) => return false,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return false,
        }
    }
}

/// Advance the worker's applied-sequence hint by one forwarded
/// seq (slice 1): only the exact next sequence counts — a
/// duplicate holds, a gap holds (the missing predecessor decides),
/// and with no snapshot base yet nothing is claimed. The hint is
/// what reconnect `hello.lastSeq` carries (see [`ws_worker`]); the
/// app's own confirmed seq (in `CollabSession`) is the authority
/// for applying ops, this is the transport-level resume point.
fn note_seq_hint(hint: &mut Option<u64>, seq: u64) {
    if let Some(confirmed) = *hint {
        if seq == confirmed.saturating_add(1) {
            *hint = Some(seq);
        }
    }
}

/// Forget the worker's applied-sequence hint (T3114, B1-T1(a)):
/// the next reconnect `hello` serializes `lastSeq: null` (see
/// [`hello_frame_with_last_seq`]), so the server re-offers its
/// snapshot instead of an ops-only tail after a sequence this
/// client never actually applied (e.g. a snapshot the app
/// refused under the spec D2 dirty guard -- the hint advanced
/// on forwarding, before the app decided). Idempotent: a hint
/// already `None` stays `None`. Pure.
fn reset_seq_hint(hint: &mut Option<u64>) {
    *hint = None;
}

/// One established [`WebSocketTransport`] session: the poll loop
/// (command drain -> presence flush -> ping check ->
/// silence-watchdog check -> socket read with a short read
/// timeout). The caller (`ws_worker`) owns the socket and has
/// already sent `hello`; the read timeout is armed there.
///
/// Returns `Some((message, terminal))` when the connection
/// failed: `message` is the existing failure text (surfaced via
/// `ws_fail` only on a terminal close or budget exhaustion) and
/// `terminal` is true only for close codes 4403/4409 (design
/// §5.5/§7, no reconnect). Returns `None` when the worker must
/// stop without an `Error`: a local disconnect (close 1000
/// already sent) or the event channel gone (transport dropped);
/// `live` is already cleared in both cases.
fn ws_poll_loop(
    socket: &mut tungstenite::WebSocket<TcpStream>,
    identity: &CollabIdentity,
    cmd_rx: &mpsc::Receiver<WsCmd>,
    event_tx: &mpsc::Sender<CollabEvent>,
    live: &AtomicBool,
    latest_presence: &mut Option<PresenceUpdate>,
    prev_peers: &mut Vec<WirePeer>,
    reconnects_used: &mut u32,
    applied_seq: &mut Option<u64>,
    retained_ops: &mut VecDeque<WireOp>,
) -> Option<(String, bool)> {
    // Per-connection state: `joined`, the presence dedupe and the
    // watchdog clock all reset for every (re)connect, so a
    // reconnect is not connected and no presence is flushed
    // until its own `welcome` arrives. (`prev_peers` and
    // `latest_presence` are caller-owned: peers-diff resets per
    // attempt in the caller, latest presence is retained across
    // attempts for re-publish after re-join.)
    let mut joined = false;
    let mut own_ids: Vec<String> = vec![identity.client_id.clone()];
    let mut last_sent_presence: Option<String> = None;
    let mut last_ping = Instant::now();
    // Silence-watchdog clock (§2.6(iii), T1631): armed at the
    // `welcome` join moment (and refreshed on every successful
    // read below), consulted only while `joined`. `None` until
    // then -- per attempt, so a reconnect resets `last_rx` at
    // its join: pre-join silence is bounded by the T1622
    // dial/handshake timeouts, not by [`WS_SILENCE_TIMEOUT`]
    // (§2.6 sequencing).
    let mut last_rx: Option<Instant> = None;

    // Pending mid-session hello resync (see `WsCmd::Hello`): the
    // last request of this drain wins; sent once joined below.
    let mut hello_resync: Option<Option<u64>> = None;
    loop {
        // 1. Drain commands (latest presence wins; ops queue FIFO
        // in `retained_ops`; disconnect stops).
        let mut stop = false;
        loop {
            match cmd_rx.try_recv() {
                Ok(WsCmd::Presence(update)) => *latest_presence = Some(update.sanitized()),
                Ok(WsCmd::Op(op)) => queue_retained_op(retained_ops, op),
                Ok(WsCmd::Hello { last_seq }) => hello_resync = Some(last_seq),
                Ok(WsCmd::ResetSeqHint) => reset_seq_hint(applied_seq),
                Ok(WsCmd::Disconnect) => {
                    stop = true;
                    break;
                }
                Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => break,
            }
        }
        if stop {
            // Local disconnect = WS close 1000 "left" (design D6:
            // there is no wire leave message). Best effort only.
            let _ = socket.send(Message::Close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "left".into(),
            })));
            live.store(false, Ordering::SeqCst);
            return None;
        }

        // 2. Flush the latest queued presence once joined (held
        // from before `welcome`), skipping exact repeats. Cloned,
        // not taken: the latest update is retained across a
        // reconnect so it re-publishes after re-join (its dedupe
        // state resets per connection).
        if joined {
            if let Some(update) = (*latest_presence).clone() {
                let frame = presence_frame(&update, &identity.client_id);
                if last_sent_presence.as_deref() != Some(frame.as_str()) {
                    if let Err(error) = ws_send_text(socket, frame.clone()) {
                        return Some((
                            format!("collaboration connection lost: {error}"),
                            false,
                        ));
                    }
                    last_sent_presence = Some(frame);
                }
            }
        }

        // 2b. Mid-session hello resync (C4) once joined, then flush
        // retained ops FIFO once joined (held from before
        // `welcome`/during backoff, exactly like presence but never
        // coalesced). Hello first: a gap-fill welcome replays the
        // missing tail before our pending ops sequence after it. A
        // failed op send leaves the op at the queue head for the
        // next attempt (the session queue also retains it; the
        // server dedupes any double-send by `opId+clientId`).
        if joined {
            if let Some(last_seq) = hello_resync.take() {
                if let Err(error) =
                    ws_send_text(socket, hello_frame_with_last_seq(identity, last_seq))
                {
                    return Some((format!("collaboration connection lost: {error}"), false));
                }
            }
            while let Some(op) = retained_ops.front().cloned() {
                if let Err(error) = ws_send_text(socket, op_frame(&op)) {
                    return Some((format!("collaboration connection lost: {error}"), false));
                }
                retained_ops.pop_front();
            }
        }

        // 3. App-level ping every COLLAB_WS_PING_INTERVAL_SECS.
        if joined && last_ping.elapsed() >= Duration::from_secs(COLLAB_WS_PING_INTERVAL_SECS) {
            if let Err(error) = ws_send_text(socket, ping_frame()) {
                return Some((format!("collaboration connection lost: {error}"), false));
            }
            last_ping = Instant::now();
        }

        // 4. Silence watchdog (§2.6(iii), T1631): joined but no
        // successful frame for over [`WS_SILENCE_TIMEOUT`] -- the
        // peer is gone (our 25 s pings went unanswered). A
        // retryable failure like any other drop: the caller
        // enters the reconnect budget, and this text surfaces
        // via `ws_fail` only if the budget exhausts. Checked
        // after the command drain above, so a local disconnect
        // already queued wins over this expiry.
        if joined
            && last_rx.is_some_and(|last| {
                silence_watchdog_expired(last, Instant::now(), WS_SILENCE_TIMEOUT)
            })
        {
            return Some((WS_SILENCE_ERROR_MESSAGE.to_string(), false));
        }

        // 5. One socket read (bounded by the read timeout above).
        // Every successful read refreshes `last_rx` -- Text/Binary
        // messages, and the remaining arms (Ping/Pong/Frame) too:
        // server Ping frames are auto-ponged by tungstenite on
        // read, and any received frame proves the peer is alive.
        let incoming: Option<String> = match socket.read() {
            Ok(Message::Text(text)) => {
                last_rx = Some(Instant::now());
                Some(text)
            }
            Ok(Message::Binary(bytes)) => {
                last_rx = Some(Instant::now());
                String::from_utf8(bytes).ok()
            }
            Ok(Message::Close(frame)) => {
                let terminal = ws_close_is_terminal(&frame);
                return Some((ws_close_error_message(frame), terminal));
            }
            // Ping frames are auto-ponged by tungstenite on read;
            // pong/frame messages carry nothing for phase 1.
            Ok(_) => {
                last_rx = Some(Instant::now());
                None
            }
            Err(error) if ws_err_is_would_block(&error) => None,
            Err(error) => {
                let message = if matches!(error, tungstenite::Error::ConnectionClosed) {
                    "collaboration connection closed by server".to_string()
                } else {
                    format!("collaboration connection lost: {error}")
                };
                return Some((message, false));
            }
        };
        let Some(text) = incoming else {
            continue;
        };

        match parse_wire_message(&text) {
            CollabWireEvent::Welcome {
                client_id,
                role,
                seq,
                snapshot,
                ops,
                peers,
                needs_init,
            } => {
                joined = true;
                // Reset the reconnect budget only on `welcome`
                // (design §7 deviation from web's reset-on-open).
                // Slice 1 (spec §3.2): the welcome `seq` itself is
                // still never claimed as `hello.lastSeq` — only
                // sequences actually forwarded to the app from a
                // snapshot base count (see `note_seq_hint`); a
                // snapshot re-bases the hint, then contiguous
                // tail ops advance it.
                *reconnects_used = 0;
                last_ping = Instant::now();
                // Watchdog starts at join (§2.6 sequencing): the
                // welcome frame itself is the first received frame.
                last_rx = Some(Instant::now());
                if !own_ids.contains(&client_id) {
                    own_ids.push(client_id);
                }
                if !ws_emit_peers_diff(&peers, prev_peers, &own_ids, event_tx) {
                    live.store(false, Ordering::SeqCst);
                    return None;
                }
                if let Some(snap) = &snapshot {
                    *applied_seq = Some(snap.seq);
                }
                for op in &ops {
                    note_seq_hint(applied_seq, op.seq);
                }
                // Forward the doc-sync payload only when there is
                // something for the app to apply/wait on; a
                // presence-only welcome stays silent (its `seq`
                // is not a resume point).
                if snapshot.is_some() || !ops.is_empty() || needs_init {
                    let event = CollabEvent::RemoteWelcome {
                        seq,
                        snapshot,
                        ops,
                        role,
                        needs_init,
                    };
                    if event_tx.send(event).is_err() {
                        live.store(false, Ordering::SeqCst);
                        return None;
                    }
                }
                live.store(true, Ordering::SeqCst);
            }
            CollabWireEvent::Op { op } => {
                // Forward every well-formed op (the app owns the
                // contiguity decision/drop); the hint only moves
                // on the exact next sequence.
                note_seq_hint(applied_seq, op.seq);
                if event_tx.send(CollabEvent::RemoteOp(op)).is_err() {
                    live.store(false, Ordering::SeqCst);
                    return None;
                }
            }
            CollabWireEvent::Reject {
                op_id,
                reason,
                detail,
                conflict_seq,
                locked_by,
            } => {
                // Forwarded for the session pending splice (C2);
                // the session owns confirmed-seq bookkeeping.
                let event = CollabEvent::OpRejected {
                    op_id,
                    reason,
                    detail,
                    conflict_seq,
                    locked_by,
                };
                if event_tx.send(event).is_err() {
                    live.store(false, Ordering::SeqCst);
                    return None;
                }
            }
            CollabWireEvent::Peers { peers } => {
                if !ws_emit_peers_diff(&peers, prev_peers, &own_ids, event_tx) {
                    live.store(false, Ordering::SeqCst);
                    return None;
                }
            }
            CollabWireEvent::Error { code, message } => {
                let text = match (code.is_empty(), message.is_empty()) {
                    (true, true) => "collaboration server error".to_string(),
                    (true, false) => message,
                    (false, true) => code,
                    (false, false) => format!("{code}: {message}"),
                };
                ws_emit_error(event_tx, text);
            }
            // Pong/unknown frames need no handling here: a pong's
            // Text read already refreshed `last_rx` (the §2.6(iii)
            // watchdog above), and unknown frames (`locks`,
            // malformed `op`, ...) are dropped here (the pure
            // parser preserves them as Unknown for other callers).
            // `reject` is handled above since T2865 (the session
            // pending queue it splices now exists).
            CollabWireEvent::Pong | CollabWireEvent::Unknown(_) => {}
        }
    }
}

/// The [`WebSocketTransport`] worker thread (T922 P2 partial,
/// design §7): an outer bounded-reconnect attempt loop enveloping
/// each per-connection session (`ws_bounded_connect` -> `hello`
/// -> [`ws_poll_loop`]). Owns the socket exclusively; the caller
/// thread talks only through the command/event channels.
///
/// Each attempt re-dials the same URL with the same identity via
/// `ws_bounded_connect` (T1622 bounded dial/handshake) and
/// re-sends `hello` first. `hello.lastSeq` is `null` until a
/// welcome snapshot has been forwarded to the app (slice 1,
/// spec §3.2 step 5 — this replaces the T1086 keep-null rule,
/// whose premise, discarding snapshot/ops, no longer holds):
/// from then on the worker tracks the highest contiguously
/// forwarded sequence (`applied_seq`, snapshot seq + contiguous
/// ops only — never a bare welcome head seq) and reconnect
/// hellos carry it, so the server replays only the tail after
/// it. The hint advances on *forwarding*, before the app
/// decides, so a snapshot the app refuses (spec D2 dirty
/// guard) would overclaim until the next snapshot re-bases
/// it -- the app therefore forgets the hint on refusal via
/// [`CollabTransport::reset_seq_hint`] (`WsCmd::ResetSeqHint`,
/// T3114 B1-T1(a); drained in `ws_poll_loop` and in the backoff
/// wait), and the next reconnect `hello` carries
/// `lastSeq: null` so the server re-offers the snapshot.
///
/// Failure handling: a failed session emits `ParticipantLeft`
/// for peers known on the dead socket (peers-diff state resets
/// per attempt, design §5.3), clears `live`, and -- unless the
/// close was terminal (4403/4409) -- waits
/// `reconnect_backoff_delay_with_base` with
/// `reconnects_used` as the attempt index, checking the command
/// channel in slices so a disconnect aborts promptly. The
/// counter resets only on `welcome` (in `ws_poll_loop`), giving
/// initial + [`WS_RECONNECT_MAX_RECONNECTS`] sockets per outage;
/// on exhaustion the last failure text surfaces as one terminal
/// `Error` via `ws_fail`. A local disconnect or a dropped
/// transport (event channel gone) stops the worker silently.
fn ws_worker(
    url: String,
    identity: CollabIdentity,
    reconnect_base: Duration,
    connect_timeout: Duration,
    cmd_rx: mpsc::Receiver<WsCmd>,
    event_tx: mpsc::Sender<CollabEvent>,
    live: Arc<AtomicBool>,
) {
    // Latest presence survives across attempts (coalesced,
    // including during backoff waits) for re-publish after
    // re-join; reconnects scheduled since the last `welcome`.
    let mut latest_presence: Option<PresenceUpdate> = None;
    let mut reconnects_used: u32 = 0;
    // Highest contiguously forwarded room seq (slice 1): survives
    // across attempts like `latest_presence`; `None` until a
    // welcome snapshot lands, so fresh joins still send
    // `lastSeq: null`.
    let mut applied_seq: Option<u64> = None;
    // Unsent outbound ops (T2865): survive across attempts like
    // `latest_presence`/`applied_seq`, flushed FIFO once joined on
    // each attempt. Ops the socket already took are popped here;
    // ack-lost resend is the session queue's job (it re-posts,
    // and this queue dedupes re-posts of still-unsent op ids).
    let mut retained_ops: VecDeque<WireOp> = VecDeque::new();

    loop {
        // Per-attempt peers-diff state: reset every (re)connect
        // so the next `welcome` diffs from empty and re-joining
        // peers are re-announced.
        let mut prev_peers: Vec<WirePeer> = Vec::new();

        let failure = match ws_bounded_connect(&url, connect_timeout) {
            Err(message) => Some((message, false)),
            Ok(mut socket) => {
                // Bound every read so the session loop stays
                // responsive to commands and the ping timer. The
                // 200 ms poll tick is armed only *now*, after
                // the handshake: arming it on the raw stream
                // before the handshake would spuriously fail a
                // slow handshake (§2.6 sequencing). The 10 s
                // write timeout armed pre-handshake stays armed.
                let _ = socket.get_mut().set_read_timeout(Some(WS_READ_POLL_TIMEOUT));
                // Hello is always the first frame (server
                // rejects anything else); `lastSeq` is the
                // tracked applied seq (`null` on fresh join —
                // see the fn docs).
                match ws_send_text(
                    &mut socket,
                    hello_frame_with_last_seq(&identity, applied_seq),
                ) {
                    Err(error) => Some((
                        format!("collaboration connection failed: {error}"),
                        false,
                    )),
                    Ok(()) => ws_poll_loop(
                        &mut socket,
                        &identity,
                        &cmd_rx,
                        &event_tx,
                        &live,
                        &mut latest_presence,
                        &mut prev_peers,
                        &mut reconnects_used,
                        &mut applied_seq,
                        &mut retained_ops,
                    ),
                }
            }
        };

        // `None` = local disconnect or transport gone: stop
        // silently (`live` already cleared by the poll loop).
        let (message, terminal) = match failure {
            Some(failure) => failure,
            None => return,
        };

        live.store(false, Ordering::SeqCst);
        // Peers known on the dead socket are gone from the panel
        // (design §5.3): emit their `Left`s before any retry or
        // the terminal `Error`. (Local disconnect above returns
        // without this, preserving P1 behaviour.)
        if !prev_peers.is_empty() {
            let left_events = diff_peers(&prev_peers, &[]);
            prev_peers.clear();
            for event in left_events {
                if event_tx.send(event).is_err() {
                    return; // transport dropped; `live` already false
                }
            }
        }

        if terminal || reconnects_used >= WS_RECONNECT_MAX_RECONNECTS {
            ws_fail(&event_tx, &live, message);
            return;
        }

        let delay = reconnect_backoff_delay_with_base(reconnects_used, reconnect_base);
        reconnects_used = reconnects_used.saturating_add(1);
        if !ws_wait_reconnect_backoff(
            &cmd_rx,
            delay,
            &mut latest_presence,
            &mut retained_ops,
            &mut applied_seq,
        ) {
            // Disconnect during backoff: abort promptly, no
            // further attempt, no `Error` (a local disconnect).
            live.store(false, Ordering::SeqCst);
            return;
        }
        // Next attempt: same URL/identity, `joined` and the
        // watchdog clock reset until its `welcome`, retained
        // latest presence re-publishes once re-joined.
    }
}

impl CollabTransport for WebSocketTransport {
    fn connect(&mut self, url: &str) -> Result<(), CollabError> {
        let url = url.trim();
        if url.is_empty() {
            if self.inner.is_none() {
                self.attempted_url = None;
            }
            return Err(CollabError::NotConfigured);
        }
        self.attempted_url = Some(url.to_string());
        let canonical = normalize_ws_connect_url(url)?;
        if let Some(inner) = &self.inner {
            let worker_done = inner
                .handle
                .as_ref()
                .is_some_and(|handle| handle.is_finished());
            if inner.url == canonical && !worker_done {
                return Ok(()); // already live/connecting to this URL
            }
        }
        // Different URL (or a finished worker): leave the old room
        // first, exactly like LoopbackTransport moving rooms. This
        // clears attempted_url, so restore it below.
        self.disconnect();
        self.attempted_url = Some(url.to_string());

        let identity = self.identity.clone().unwrap_or_default().sanitized();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let live = Arc::new(AtomicBool::new(false));
        let worker_live = Arc::clone(&live);
        let worker_url = canonical.clone();
        let reconnect_base = self.reconnect_base;
        let connect_timeout = self.connect_timeout;
        let handle = std::thread::spawn(move || {
            ws_worker(
                worker_url,
                identity,
                reconnect_base,
                connect_timeout,
                cmd_rx,
                event_tx,
                worker_live,
            )
        });
        self.inner = Some(WebSocketInner {
            cmd_tx,
            event_rx,
            live,
            handle: Some(handle),
            url: canonical,
        });
        Ok(())
    }

    fn disconnect(&mut self) {
        let Some(mut inner) = self.inner.take() else {
            self.attempted_url = None;
            return;
        };
        let _ = inner.cmd_tx.send(WsCmd::Disconnect);
        if let Some(handle) = inner.handle.take() {
            ws_join_bounded(handle);
        }
        self.attempted_url = None;
    }

    fn poll_events(&mut self) -> Vec<CollabEvent> {
        let Some(inner) = &self.inner else {
            return Vec::new();
        };
        let mut events = Vec::new();
        loop {
            match inner.event_rx.try_recv() {
                Ok(event) => events.push(event),
                Err(_) => break,
            }
        }
        events
    }

    fn send_presence(&mut self, p: &PresenceUpdate) {
        let Some(inner) = &self.inner else {
            return; // never connected: goes nowhere (stub parity)
        };
        let _ = inner.cmd_tx.send(WsCmd::Presence(p.sanitized()));
    }

    fn send_op(&mut self, op: &WireOp) {
        let Some(inner) = &self.inner else {
            return; // never connected: goes nowhere (the session queue retains it)
        };
        // Unconditional posting (presence precedent): the worker
        // retains the op FIFO until joined, even if `live` is not
        // up yet, so a post racing `welcome` cannot be lost.
        let _ = inner.cmd_tx.send(WsCmd::Op(op.clone()));
    }

    fn request_resync(&mut self, last_seq: Option<u64>) {
        let Some(inner) = &self.inner else {
            return; // never connected: the connect hello supersedes
        };
        let _ = inner.cmd_tx.send(WsCmd::Hello { last_seq });
    }

    fn reset_seq_hint(&mut self) {
        let Some(inner) = &self.inner else {
            return; // never connected: no worker hint to forget
        };
        let _ = inner.cmd_tx.send(WsCmd::ResetSeqHint);
    }

    fn is_connected(&self) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|inner| inner.live.load(Ordering::SeqCst))
    }
}

impl Drop for WebSocketTransport {
    /// A connected transport dropped without `disconnect` still
    /// signals the worker (close 1000 `"left"`, bounded join) --
    /// mirroring `LoopbackTransport`'s drop-notifies-peers.
    fn drop(&mut self) {
        self.disconnect();
    }
}

// -- SmoothedPlayheads (T885): display smoothing for remote playheads --

/// Exponential smoothing time constant, in seconds, for remote
/// playhead display (see [`SmoothedPlayheads::tick`]).
pub const SMOOTH_TAU_SEC: f64 = 0.15;

/// Snap threshold, in seconds: when a smoothed value is within
/// this distance of its target it snaps exactly onto the target
/// instead of creeping asymptotically.
pub const SNAP_THRESHOLD_SEC: f64 = 0.05;

/// Alias for [`SNAP_THRESHOLD_SEC`].
pub const SNAP_THRESHOLD: f64 = SNAP_THRESHOLD_SEC;

/// Smoothed display positions for remote peers' playheads.
///
/// Each peer name maps to `(current, target)`: `target` is the
/// latest observed playhead (the raw value also recorded in
/// `CollabSession::peer_playheads`), and `current` is the value to
/// draw, advanced toward `target` by [`Self::tick`]. Keys are
/// sanitized names (see `sanitize_presence_name`), matching the
/// peer-playhead map in [`CollabSession`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SmoothedPlayheads {
    pub values: HashMap<String, (f64, f64)>,
}

impl SmoothedPlayheads {
    /// Empty: no peers tracked.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `target_sec` as `name`'s latest playhead. A
    /// non-finite or negative target is ignored (no entry created,
    /// existing target unchanged). The first valid observation for
    /// a name seeds `current == target`, so a peer joining at, say,
    /// 90s does not sweep in from 0; later observations only move
    /// the target and leave `current` for [`Self::tick`] to advance.
    pub fn observe(&mut self, name: &str, target_sec: f64) {
        if !target_sec.is_finite() || target_sec < 0.0 {
            return;
        }
        let key = sanitize_presence_name(name);
        match self.values.entry(key) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert((target_sec, target_sec));
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                entry.get_mut().1 = target_sec;
            }
        }
    }

    /// Advance every `current` toward its `target` by `dt_sec`
    /// seconds and return the advanced `(name, current)` values,
    /// sorted by name (every tracked peer, so callers can redraw
    /// static lines too).
    ///
    /// Per peer: if `|target - current|` is within
    /// [`SNAP_THRESHOLD_SEC`], the value snaps exactly onto the
    /// target; otherwise it moves exponentially,
    /// `current += diff * (1 - exp(-dt / tau))`, where tau is
    /// [`SMOOTH_TAU_SEC`].
    /// A `dt_sec` that is non-finite or `<= 0.0` is a no-op
    /// returning an empty vec.
    pub fn tick(&mut self, dt_sec: f64) -> Vec<(String, f64)> {
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return Vec::new();
        }
        let factor = (1.0 - (-dt_sec / SMOOTH_TAU_SEC).exp()).clamp(0.0, 1.0);
        let mut advanced = Vec::with_capacity(self.values.len());
        for (name, (current, target)) in &mut self.values {
            let diff = *target - *current;
            if diff.abs() <= SNAP_THRESHOLD_SEC {
                *current = *target;
            } else {
                *current += diff * factor;
            }
            advanced.push((name.clone(), *current));
        }
        advanced.sort_by(|a, b| a.0.cmp(&b.0));
        advanced
    }

    /// Smoothed display position for `name`, if tracked.
    pub fn get(&self, name: &str) -> Option<f64> {
        self.values
            .get(&sanitize_presence_name(name))
            .map(|(current, _)| *current)
    }

    /// Latest observed target for `name`, if tracked (the value
    /// `current` is moving toward; cf. [`Self::get`]).
    pub fn target(&self, name: &str) -> Option<f64> {
        self.values
            .get(&sanitize_presence_name(name))
            .map(|(_, target)| *target)
    }

    /// Stop tracking `name`; returns whether an entry was present.
    pub fn remove(&mut self, name: &str) -> bool {
        self.values.remove(&sanitize_presence_name(name)).is_some()
    }

    /// Stop tracking every peer.
    pub fn clear(&mut self) {
        self.values.clear();
    }

    /// Number of peers currently tracked.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Whether no peer is currently tracked.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

/// One submitted-but-unacked outbound op in a [`CollabSession`]'s
/// pending queue (T2865, T2817 C1/C2/C5 -- the web
/// `client-engine` `PendingOp` shape): the op exactly as submitted
/// (resends reuse it verbatim, same `op_id`, so the server's
/// `opId+clientId` dedupe makes a resend idempotent), plus when it
/// was last handed to the transport (`None` = not yet sent, or a
/// resend is owed after a drop/rejoin -- see
/// [`CollabSession::flush_pending_ops`]).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingOp {
    /// Server dedupe / ack / reject key (`op.op_id`, verbatim).
    pub op_id: String,
    /// The op as submitted (its `base_seq` stays the value stamped
    /// at submit time; a resend after a rebase deliberately does
    /// not rewrite it -- the server sequence/conflict/reject rules
    /// judge it as authored).
    pub op: WireOp,
    /// When last handed to [`CollabTransport::send_op`]; `None`
    /// while unsent/owed a resend.
    pub sent_at: Option<Instant>,
}

// -- CollabSession: transport + PresenceState, kept in sync ---------

/// Owns a [`CollabTransport`] and the [`PresenceState`] the panel
/// renders, feeding one from the other.
///
/// * [`Self::connect`] / [`Self::connect_configured`] connect the
///   transport and mirror the outcome into the state (`connected`,
///   `error`, stored URL), then push the local participant's
///   presence via [`Self::sync_from_state`].
/// * [`Self::sync_from_state`] pushes the local (`is_self`)
///   participant from the state with the session's local playhead
///   (set via [`Self::set_local_playhead_sec`] /
///   [`Self::sync_from_state_with_playhead`]); with no self
///   participant (or while disconnected) it is a no-op, so peers
///   never see a synthesized `"Unknown"` ghost.
/// * [`Self::pump`] drains the transport and applies each
///   [`CollabEvent`] to the participant list in order (see
///   [`Self::apply_event`]), returning the drained events.
/// * Remote playheads are also observed into a
///   [`SmoothedPlayheads`] map on every remote `PresenceUpdated`;
///   [`Self::tick_peer_playheads`] advances the smoothed display
///   values (see that method for the integrator/rendering note).
///   A remote leave removes the smoothed entry, and disconnect
///   clears the whole map, mirroring `peer_playheads`. Each
///   remote `PresenceUpdated` likewise records the peer's
///   `selection`/`sequenceId` (see [`Self::peer_selections`]);
///   rendering remote selections is a separable later step.
/// * [`Self::disconnect`] disconnects the transport and drops the
///   remote participants/playheads from the state (the local
///   participant and server URL are kept, per
///   [`PresenceState::disconnect`]). Pending ops are RETAINED
///   across it (marked unsent for same-id resend, C5); the
///   confirmed seq and role are dropped (a new connection must
///   re-base/re-role from its welcome).
/// * Outbound ops (T2865): [`Self::submit_op`] queues a
///   [`WireOp`] in [`Self::pending_ops`] and hands it to the
///   transport when live+confirmed; [`Self::pump`] classifies
///   own echoes as [`CollabEvent::OwnAck`] (splice + confirm,
///   never a live `RemoteOp`) and splices server rejects as
///   [`CollabEvent::OpRejected`] (no confirm, resync flagged); a
///   (re)welcome re-sends still-pending ops with the same ids
///   once a confirmed seq is known.
/// * Rooms can be addressed by raw room id (T998):
///   [`Self::loopback_session`] builds an already-connected
///   loopback session for a room, and
///   [`Self::connect_loopback_room`] connects an existing
///   loopback-backed session by room id (see [`sanitize_room_id`]
///   for the id rules). The transport is preset at construction
///   (`Box<dyn CollabTransport>`, no downcast), so only the
///   factory guarantees a [`LoopbackTransport`].
///
/// The default session ([`CollabSession::websocket_stub`] /
/// `CollabSession::default()`) uses [`WebSocketStub`], so an
/// unwired session fails honestly with
/// [`CollabError::NotConfigured`] instead of faking a connection.
/// Wire a real [`WebSocketTransport`] explicitly via
/// [`Self::from_transport`] to reach a server.
pub struct CollabSession {
    pub transport: Box<dyn CollabTransport>,
    pub state: PresenceState,
    local_playhead_sec: f64,
    /// Local selected model clip ids pushed by the next
    /// [`Self::sync_from_state`] (sanitized; empty until set via
    /// [`Self::set_local_selection`] /
    /// [`Self::sync_from_state_with_selection`]).
    local_selection: Vec<String>,
    /// Local active sequence id pushed by the next
    /// [`Self::sync_from_state`] (sanitized; `None` until set).
    local_sequence_id: Option<String>,
    peer_playheads: BTreeMap<String, f64>,
    /// Last selection/sequence reported by each remote peer,
    /// keyed by sanitized name like `peer_playheads` (recorded on
    /// remote `PresenceUpdated`, pruned on leave/disconnect;
    /// rendering remote selections is a later, separable step).
    peer_selections: BTreeMap<String, (Vec<String>, Option<String>)>,
    smoothed: SmoothedPlayheads,
    /// Highest room sequence the app has confirmed (applied)
    /// through the slice-1 doc-sync intercept (`None` until a
    /// welcome snapshot lands). Owned here so the app needs no
    /// new field for it; the app reads/writes it via
    /// [`Self::remote_confirmed_seq`] /
    /// [`Self::set_remote_confirmed_seq`] while driving
    /// `crate::collab_ops`. Reset on [`Self::disconnect`]: a new
    /// room/connection must re-base from its welcome snapshot.
    remote_confirmed_seq: Option<u64>,
    /// Our hello `clientId` (sanitized), for own-echo
    /// classification (C1). The session had no client-id field
    /// before T2865 (identity lived on the transport/app): the
    /// owner sets it via [`Self::set_client_id`] (the app's
    /// stable run id; next-slice wiring). `None` = unknown, so no
    /// op classifies as own and pending never splices -- foreign
    /// handling then applies verbatim (documented, not guessed).
    /// Retained across disconnect (it is a run identity, not a
    /// per-connection one).
    client_id: Option<String>,
    /// Our room role from the latest forwarded `welcome`
    /// (`"editor"`/`"viewer"`, sanitized; `None` = unknown).
    /// Stored by [`Self::apply_event`] on `RemoteWelcome` (a
    /// presence-only welcome forwards no event, so the role can
    /// stay unknown on a live session -- the reason the submit
    /// gate defaults to allow below). Cleared on
    /// [`Self::disconnect`].
    role: Option<String>,
    /// Submitted-but-unacked ops, FIFO (see [`PendingOp`]).
    /// Retained across disconnect/reconnect for same-id resend
    /// (C5); emptied only by own-ack splice or server reject.
    pending_ops: VecDeque<PendingOp>,
    /// A sequence gap / no-base op / spliced reject left this
    /// session owing a resync (C2/C4): the app/transport should
    /// [`Self::request_resync`] (or reconnect, whose hello carries
    /// the confirmed seq) and clear it once caught up
    /// ([`Self::clear_resync_needed`]; a snapshot welcome clears
    /// it here, since the rebase payload has been delivered).
    resync_needed: bool,
}

impl CollabSession {
    /// Session around a boxed transport, with a fresh
    /// [`PresenceState`].
    pub fn new(transport: Box<dyn CollabTransport>) -> Self {
        Self {
            transport,
            state: PresenceState::default(),
            local_playhead_sec: 0.0,
            local_selection: Vec::new(),
            local_sequence_id: None,
            peer_playheads: BTreeMap::new(),
            peer_selections: BTreeMap::new(),
            smoothed: SmoothedPlayheads::new(),
            remote_confirmed_seq: None,
            client_id: None,
            role: None,
            pending_ops: VecDeque::new(),
            resync_needed: false,
        }
    }

    /// Session around a concrete transport, with a fresh state.
    pub fn from_transport<T: CollabTransport + 'static>(transport: T) -> Self {
        Self::new(Box::new(transport))
    }

    /// Session around a boxed transport and an existing state
    /// (e.g. one already seeded with the local participant).
    pub fn with_state(transport: Box<dyn CollabTransport>, state: PresenceState) -> Self {
        let mut session = Self::new(transport);
        session.state = state;
        session
    }

    /// In-process session: a [`LoopbackTransport`] plus a state
    /// whose server URL is preset to `url` (call
    /// [`Self::connect_configured`], or `connect` with any URL).
    /// Two such sessions (or a `loopback_pair`) meeting on the same
    /// URL string join the same room.
    pub fn loopback(url: &str) -> Self {
        Self::with_state(
            Box::new(LoopbackTransport::new()),
            PresenceState::with_server_url(Some(url)),
        )
    }

    /// Already-connected session for the loopback room named by
    /// raw room id `room` (sanitized via [`loopback_room_url`];
    /// blank/invalid-only -> the default room). This is the
    /// factory form of [`Self::connect_loopback_room`]: it
    /// constructs the [`LoopbackTransport`] itself, so the
    /// transport type is guaranteed -- a pre-built session's
    /// transport is preset at construction and cannot be
    /// downcast/replaced here.
    ///
    /// The returned session is connected (`state.connected` and
    /// `state.server_url` already mirror the room URL), but no
    /// self participant is added (the factory knows no name):
    /// add one via `state.add_participant(...)`, then announce
    /// it with [`Self::sync_from_state`] /
    /// [`Self::sync_from_state_with_playhead`]. Equivalent to
    /// the free [`loopback_session`].
    pub fn loopback_session(room: &str) -> Self {
        let url = loopback_room_url(room);
        let mut session = Self::from_transport(LoopbackTransport::new());
        // `loopback_room_url` is never blank and a
        // `LoopbackTransport` accepts any non-blank URL, so this
        // connect cannot fail; the result is still consumed
        // rather than unwrapped so no panic path exists.
        let _ = session.connect(&url);
        session
    }

    /// Session on the [`WebSocketStub`] stub: every connect
    /// fails with [`CollabError::NotConfigured`]. (The real
    /// [`WebSocketTransport`] is wired explicitly via
    /// [`Self::from_transport`].)
    pub fn websocket_stub() -> Self {
        Self::from_transport(WebSocketStub::new())
    }

    /// Whether the underlying transport is connected.
    pub fn is_connected(&self) -> bool {
        self.transport.is_connected()
    }

    /// Connect the transport to `url` and mirror the result into
    /// the state. On success the state's URL is stored, it is
    /// marked connected with no error, and local presence is pushed
    /// ([`Self::sync_from_state`]). On failure the state is marked
    /// disconnected with the error message recorded
    /// (`"cloud not configured"` for [`CollabError::NotConfigured`]);
    /// a non-blank attempted URL is still stored, mirroring
    /// [`PresenceState::connect`]. A blank URL fails with
    /// `NotConfigured` without touching the stored URL.
    pub fn connect(&mut self, url: &str) -> Result<(), CollabError> {
        let url = url.trim();
        if url.is_empty() {
            self.state.connected = false;
            self.state.error = Some(CLOUD_NOT_CONFIGURED.to_string());
            return Err(CollabError::NotConfigured);
        }
        match self.transport.connect(url) {
            Ok(()) => {
                self.state.set_server_url(Some(url));
                self.state.connected = self.transport.is_connected();
                self.state.error = None;
                self.sync_from_state();
                // Queued ops flush here only if the transport is
                // already live with a confirmed base (loopback /
                // instant transports); the websocket path flushes
                // on its welcome via `pump`/submit instead.
                self.flush_pending_ops();
                Ok(())
            }
            Err(error) => {
                self.state.set_server_url(Some(url));
                self.state.connected = self.transport.is_connected();
                self.state.error = Some(error.message());
                Err(error)
            }
        }
    }

    /// Connect using the URL already stored in the state
    /// ([`PresenceState::server_url`]); with none stored this is
    /// [`CollabError::NotConfigured`] and records
    /// [`CLOUD_NOT_CONFIGURED`].
    pub fn connect_configured(&mut self) -> Result<(), CollabError> {
        let Some(url) = self.state.server_url.clone() else {
            self.state.connected = false;
            self.state.error = Some(CLOUD_NOT_CONFIGURED.to_string());
            return Err(CollabError::NotConfigured);
        };
        self.connect(&url)
    }

    /// Connect to the loopback room named by raw room id `room`:
    /// builds the URL via [`loopback_room_url`] (sanitized;
    /// blank/invalid-only -> the default room) and delegates to
    /// [`Self::connect`].
    ///
    /// The transport cannot be swapped or downcast (it is a
    /// preset `Box<dyn CollabTransport>`), so this only succeeds
    /// on a loopback-backed session -- one built via
    /// [`Self::loopback_session`], [`Self::loopback`], or
    /// `Self::from_transport(loopback_pair(..))`. On the
    /// [`WebSocketStub`] stub (e.g. [`Self::websocket_stub`]
    /// / `default()`) it fails honestly with
    /// [`CollabError::NotConfigured`] and mirrors that into the
    /// state exactly like [`Self::connect`]; use
    /// [`Self::loopback_session`] when a loopback transport must
    /// be guaranteed. Reconnecting to the room this session is
    /// already in is the idempotent `Ok(())` of
    /// [`CollabTransport::connect`] on [`LoopbackTransport`].
    pub fn connect_loopback_room(&mut self, room: &str) -> Result<(), CollabError> {
        let url = loopback_room_url(room);
        self.connect(&url)
    }

    /// Disconnect the transport; remote participants and peer
    /// playheads are dropped from the state, the local participant
    /// and server URL are kept, and the error is cleared (see
    /// [`PresenceState::disconnect`]).
    pub fn disconnect(&mut self) {
        self.transport.disconnect();
        self.state.disconnect();
        self.state.participants.retain(|participant| participant.is_self);
        self.peer_playheads.clear();
        self.peer_selections.clear();
        self.smoothed.clear();
        self.remote_confirmed_seq = None;
        // Outbound ops survive a disconnect/reconnect cycle (C5):
        // keep the queue (and our run client id), but every entry
        // is owed a same-id resend once a new base is confirmed,
        // the per-connection role is gone, and resync is owed
        // until the new welcome re-bases us.
        self.role = None;
        for pending in &mut self.pending_ops {
            pending.sent_at = None;
        }
        self.resync_needed = true;
    }

    /// Highest room sequence confirmed (applied) by the app's
    /// slice-1 doc-sync intercept, if any snapshot/op has landed
    /// on this connection (see the field docs).
    pub fn remote_confirmed_seq(&self) -> Option<u64> {
        self.remote_confirmed_seq
    }

    /// Record the contiguous room sequence the app has confirmed
    /// after applying a snapshot/op (the app drives this from
    /// `crate::collab_ops` outcomes; `None` re-bases to no-base).
    /// A plain setter (no flush): queued ops go out at the next
    /// [`Self::pump`] end / welcome / submit, so recording a seq
    /// mid-rebuild (the app's restore trick) cannot send early.
    pub fn set_remote_confirmed_seq(&mut self, seq: Option<u64>) {
        self.remote_confirmed_seq = seq;
    }

    /// Our hello `client_id` for own-echo classification (C1),
    /// sanitized via [`sanitize_collab_id`]; `None` until set (see
    /// the field docs -- without it nothing classifies as own).
    pub fn client_id(&self) -> Option<&str> {
        self.client_id.as_deref()
    }

    /// Set our hello `client_id` (the app's stable per-run id --
    /// the same value it puts in the `hello` identity; wiring that
    /// call is the next slice's app work). Sanitized like a wire
    /// client id; a blank input stores `"anon"` (the websocket
    /// default identity's id, so behaviour stays consistent).
    pub fn set_client_id(&mut self, client_id: impl Into<String>) {
        self.client_id = Some(sanitize_collab_id(&client_id.into()));
    }

    /// Our room role from the latest forwarded welcome
    /// (`"editor"`/`"viewer"`); `None` = unknown (no role-bearing
    /// welcome forwarded yet, or after disconnect). See the field
    /// docs for why unknown is a real, expected state.
    pub fn role(&self) -> Option<&str> {
        self.role.as_deref()
    }

    /// Set/clear our room role explicitly (sanitized like a wire
    /// token; blank/`None` = unknown). [`Self::apply_event`] does
    /// this automatically on `RemoteWelcome`; this exists for
    /// owners/tests that learn the role out of band.
    pub fn set_role(&mut self, role: Option<String>) {
        self.role = role.and_then(|role| {
            let clean = sanitize_wire_token(&role, MAX_PRESENCE_NAME_CHARS);
            if clean.is_empty() {
                None
            } else {
                Some(clean)
            }
        });
    }

    /// Whether this session is flagged as owing a resync (a
    /// spliced reject, a sequence gap/no-base op, or a disconnect
    /// whose welcome has not re-based us yet -- see the field
    /// docs and [`Self::request_resync`]).
    pub fn resync_needed(&self) -> bool {
        self.resync_needed
    }

    /// Set/clear the resync flag explicitly (the app re-marks it
    /// when it refuses a snapshot or stops at a gap the session
    /// could not see, and clears it once caught up).
    pub fn set_resync_needed(&mut self, needed: bool) {
        self.resync_needed = needed;
    }

    /// Clear the resync flag (see [`Self::set_resync_needed`]).
    pub fn clear_resync_needed(&mut self) {
        self.resync_needed = false;
    }

    /// Ask the server to re-send from our confirmed seq (C4
    /// mid-session `hello{lastSeq}`; see
    /// [`CollabTransport::request_resync`]). Returns whether the
    /// request was posted to a connected transport. The flag is
    /// set (a resync is now owed/in flight) and stays set until a
    /// snapshot welcome, contiguous progress the app confirms, or
    /// [`Self::clear_resync_needed`] -- posting the hello alone
    /// does not prove the tail arrived. While disconnected this
    /// posts nothing and returns `false` (the reconnect hello
    /// carries our seq instead).
    pub fn request_resync(&mut self) -> bool {
        if !self.transport.is_connected() {
            return false;
        }
        self.resync_needed = true;
        self.transport.request_resync(self.remote_confirmed_seq);
        true
    }

    /// Forget the transport's reconnect sequence hint (T3114,
    /// B1-T1(a); see [`CollabTransport::reset_seq_hint`]). Call
    /// when the app refuses a forwarded snapshot (spec D2 dirty
    /// guard): the worker had already advanced its hint on
    /// forwarding, so without this the next reconnect `hello`
    /// would carry `lastSeq` for a base we never applied and the
    /// server would replay only an ops tail instead of
    /// re-offering the snapshot. Forwarded unconditionally -- the
    /// transport decides whether it has a worker hint (posting
    /// stays queued through backoff/pre-join, so calling it while
    /// disconnected is safe and ordered with the commands around
    /// it); the default transport method is a no-op.
    pub fn reset_seq_hint(&mut self) {
        self.transport.reset_seq_hint();
    }

    /// The pending (submitted, unacked) ops queue, FIFO.
    pub fn pending_ops(&self) -> &VecDeque<PendingOp> {
        &self.pending_ops
    }

    /// Number of submitted-but-unacked ops.
    pub fn pending_op_count(&self) -> usize {
        self.pending_ops.len()
    }

    /// Whether an op with `op_id` is still pending (verbatim
    /// comparison -- ids are stored exactly as submitted).
    pub fn has_pending_op(&self, op_id: &str) -> bool {
        self.pending_ops.iter().any(|pending| pending.op_id == op_id)
    }

    /// Queue `op` for the room and hand it to the transport when
    /// live (see [`Self::flush_pending_ops`]); `Ok(())` means
    /// QUEUED (sent if the gates below pass), never acked -- acks
    /// arrive as [`CollabEvent::OwnAck`], rejects as
    /// [`CollabEvent::OpRejected`], both via [`Self::pump`].
    ///
    /// Refusals (`Err`, nothing queued):
    /// * viewer role: `role == "viewer"` (from the latest welcome,
    ///   C6 -- the server would reject `readonly` anyway). An
    ///   UNKNOWN role (`None`: presence-only welcome, loopback, or
    ///   not yet welcomed) is ALLOWED by default -- there is no
    ///   role to gate on, presence-only welcomes forward none, and
    ///   the server remains the authority (its `readonly` reject
    ///   splices through the normal path). `"editor"` allows.
    /// * malformed ops the server would call `invalid`: blank
    ///   `op_id` or empty `actions` (room-core submit checks).
    /// * a duplicate `op_id` already pending (resend is
    ///   [`Self::flush_pending_ops`]' job after a drop, not a
    ///   re-submit -- same id twice in the queue could splice
    ///   the wrong entry on ack).
    ///
    /// Queuing while disconnected / pre-confirmation is allowed:
    /// the op waits `sent_at == None` and flushes on the next
    /// `(re)welcome` + confirmed seq (C5 resend, same id).
    pub fn submit_op(&mut self, op: WireOp) -> CollabResult<()> {
        if self.role.as_deref().is_some_and(|role| role.eq_ignore_ascii_case("viewer")) {
            return Err(CollabError::Transport(
                "readonly: viewer role cannot submit ops".to_string(),
            ));
        }
        if op.op_id.trim().is_empty() {
            return Err(CollabError::Transport(
                "invalid: op requires a non-blank opId".to_string(),
            ));
        }
        if op.actions.is_empty() {
            return Err(CollabError::Transport(
                "invalid: op requires at least one action".to_string(),
            ));
        }
        if self.has_pending_op(&op.op_id) {
            return Err(CollabError::Transport(format!(
                "invalid: opId {} is already pending",
                op.op_id
            )));
        }
        let op_id = op.op_id.clone();
        self.pending_ops.push_back(PendingOp {
            op_id,
            op,
            sent_at: None,
        });
        self.flush_pending_ops();
        Ok(())
    }

    /// Hand every unsent pending op to the transport, in queue
    /// order, and stamp its `sent_at`; returns how many were newly
    /// sent. Gates (all must hold, checked once): transport
    /// connected, role not `viewer` (unknown allowed -- see
    /// [`Self::submit_op`]), and a confirmed seq is known
    /// ([`Self::remote_confirmed_seq`] `Some`) -- ops authored
    /// against no base wait for the welcome that establishes one
    /// ("once confirmed seq known", C5). Already-sent entries are
    /// skipped (a resend happens only after their `sent_at` is
    /// reset by a drop/rejoin -- see [`Self::pump`] /
    /// `RemoteWelcome` handling). Stamping is "handed to the
    /// transport": a transport that drops internally (stub /
    /// loopback defaults) still consumes the send, exactly like
    /// presence's fire-and-forget path.
    pub fn flush_pending_ops(&mut self) -> usize {
        if !self.transport.is_connected()
            || self.remote_confirmed_seq.is_none()
            || self
                .role
                .as_deref()
                .is_some_and(|role| role.eq_ignore_ascii_case("viewer"))
        {
            return 0;
        }
        let mut sent = 0usize;
        // Index loop (no outstanding borrow of the queue across
        // the `&mut self.transport` call).
        for index in 0..self.pending_ops.len() {
            if self.pending_ops[index].sent_at.is_none() {
                let op = self.pending_ops[index].op.clone();
                self.transport.send_op(&op);
                self.pending_ops[index].sent_at = Some(Instant::now());
                sent += 1;
            }
        }
        sent
    }

    /// Reset every pending entry to unsent (a resend is owed with
    /// the same ids). Called on an observed connected->dropped
    /// transition in [`Self::pump`], on `RemoteWelcome` (a
    /// (re)join), and by [`Self::disconnect`].
    fn mark_pending_unsent(&mut self) {
        for pending in &mut self.pending_ops {
            pending.sent_at = None;
        }
    }

    /// Remove the pending entry with `op_id`, if present.
    fn splice_pending(&mut self, op_id: &str) -> bool {
        match self
            .pending_ops
            .iter()
            .position(|pending| pending.op_id == op_id)
        {
            Some(index) => {
                let _ = self.pending_ops.remove(index);
                true
            }
            None => false,
        }
    }

    /// Whether `client_id` is ours (see [`Self::client_id`]):
    /// sanitized comparison on both sides; always `false` while
    /// our id is unknown.
    pub fn is_own_client_id(&self, client_id: &str) -> bool {
        match &self.client_id {
            Some(me) => me == &sanitize_collab_id(client_id),
            None => false,
        }
    }

    /// Whether `op` is an echo of one of ours (C1 classification:
    /// server stamps the sender's hello `clientId` on the
    /// sequenced op).
    pub fn is_own_op(&self, op: &SequencedOp) -> bool {
        self.is_own_client_id(&op.client_id)
    }

    /// Session bookkeeping for one sequenced op (the C1/C2/C4 core
    /// shared by the `RemoteOp` and `OwnAck` arms): own ops splice
    /// pending and advance the confirmed seq on the contiguous
    /// (`Apply`) and duplicate (`Duplicate`, idempotent re-ack)
    /// decisions only -- a gap/no-base own echo splices nothing,
    /// advances nothing, and flags resync (its seq cannot confirm
    /// a base it skipped past). Foreign ops never splice and never
    /// advance here (the app owns foreign sequencing via
    /// `set_remote_confirmed_seq`); a foreign gap/no-base flags
    /// resync so the omission is session-visible, not just a
    /// status line.
    ///
    /// Foreign-with-pending (T3059): pending ops are deliberately
    /// RETAINED verbatim across a foreign op -- the session has no
    /// project to replay them onto, and splicing here would usurp
    /// the server's total-order verdict (ack splices on the own
    /// echo above, conflict splices on `OpRejected` below). The
    /// app-side rebase
    /// (`crate::collab_ops::apply_sequenced_op_with_pending`,
    /// is_own = [`Self::is_own_op`]) advances the confirmed base
    /// by the foreign op and rebuilds live as base + verbatim
    /// pending replay, naming actions the applier now rejects as
    /// inapplicable from the live view only.
    fn note_sequenced_op(&mut self, op: &SequencedOp) {
        if !self.is_own_op(op) {
            if matches!(
                seq_decision(self.remote_confirmed_seq, op.seq),
                SeqDecision::Gap | SeqDecision::NoBase
            ) {
                self.resync_needed = true;
            }
            return;
        }
        match seq_decision(self.remote_confirmed_seq, op.seq) {
            SeqDecision::Apply => {
                self.splice_pending(&op.op.op_id);
                self.remote_confirmed_seq = Some(op.seq);
            }
            SeqDecision::Duplicate => {
                self.splice_pending(&op.op.op_id);
            }
            SeqDecision::Gap | SeqDecision::NoBase => {
                self.resync_needed = true;
            }
        }
    }

    /// The local playhead pushed by [`Self::sync_from_state`]
    /// (sanitized; `0.0` until set).
    pub fn local_playhead_sec(&self) -> f64 {
        self.local_playhead_sec
    }

    /// Set the local playhead pushed by the next
    /// [`Self::sync_from_state`] (sanitized like a playhead in
    /// [`PresenceUpdate`]).
    pub fn set_local_playhead_sec(&mut self, playhead_sec: f64) {
        self.local_playhead_sec = sanitize_playhead_sec(playhead_sec);
    }

    /// The local selected model clip ids pushed by
    /// [`Self::sync_from_state`] (sanitized; empty until set).
    pub fn local_selection(&self) -> &[String] {
        &self.local_selection
    }

    /// Set the local selection pushed by the next
    /// [`Self::sync_from_state`] (sanitized/capped like a
    /// selection in [`PresenceUpdate`]). `selection` holds
    /// already-resolved model clip ids -- resolving timeline
    /// indices to ids is the caller's job.
    pub fn set_local_selection(&mut self, selection: Vec<String>) {
        self.local_selection = sanitize_presence_selection(&selection);
    }

    /// The local active sequence id pushed by
    /// [`Self::sync_from_state`] (sanitized; `None` until set).
    pub fn local_sequence_id(&self) -> Option<&str> {
        self.local_sequence_id.as_deref()
    }

    /// Set the local active sequence id pushed by the next
    /// [`Self::sync_from_state`] (sanitized like a `sequenceId`
    /// in [`PresenceUpdate`]; blank becomes `None`).
    pub fn set_local_sequence_id(&mut self, sequence_id: Option<String>) {
        self.local_sequence_id = sanitize_presence_sequence_id(sequence_id.as_deref());
    }

    /// Playhead (seconds) of the local (`is_self`) participant, if
    /// the state has one: [`sanitize_playhead_sec`] applied to the
    /// session's local playhead -- the value [`Self::sync_from_state`]
    /// announces for the self participant (via
    /// [`PresenceUpdate::from_participant`]; `Participant` itself
    /// carries no playhead field) -- or `None` when there is no
    /// self participant, regardless of [`Self::local_playhead_sec`].
    /// Cf. [`Self::peer_playhead_sec`] for remote participants.
    pub fn self_playhead_sec(&self) -> Option<f64> {
        if self.state.self_participant().is_none() {
            return None;
        }
        Some(sanitize_playhead_sec(self.local_playhead_sec))
    }

    /// Display name of the local (`is_self`) participant:
    /// [`sanitize_display_name`] applied to the self participant's
    /// name (so a blank/controls-only name also yields
    /// [`UNKNOWN_DISPLAY_NAME`]), or [`UNKNOWN_DISPLAY_NAME`] when
    /// there is no self participant.
    pub fn self_display_name(&self) -> String {
        match self.state.self_participant() {
            Some(me) => sanitize_display_name(&me.name),
            None => UNKNOWN_DISPLAY_NAME.to_string(),
        }
    }

    /// The local (`is_self`) participant, if the state has one:
    /// a delegation to [`PresenceState::self_participant`] on
    /// [`Self::state`], so the returned entry is the roster's
    /// first `is_self` entry, stored name/colour unchanged (no
    /// sanitization on this accessor -- cf.
    /// [`Self::self_display_name`] for the sanitized display
    /// form). `None` when no self participant has been seeded,
    /// regardless of any peer.
    pub fn local_participant(&self) -> Option<&Participant> {
        self.state.self_participant()
    }

    /// Whether `name` names the local participant: `true` iff a
    /// self participant exists ([`Self::local_participant`]) and
    /// its name matches `name` under the presence-name identity
    /// rules ([`sanitize_presence_name`]: controls dropped,
    /// surrounding whitespace trimmed, capped, blank ->
    /// `"Unknown"`), applied to both sides. The comparison is
    /// otherwise exact: case-sensitive, and internal whitespace
    /// is preserved, so `"Grace  Hopper"` (double space) does
    /// not match `"Grace Hopper"`. With no self participant this
    /// is always `false`, for every `name` (including
    /// blank/`"Unknown"`).
    pub fn is_local_participant(&self, name: &str) -> bool {
        self.local_participant().is_some_and(|me| {
            sanitize_presence_name(&me.name) == sanitize_presence_name(name)
        })
    }

    /// Push the local participant's presence (sanitized name/colour
    /// from the state's `is_self` participant, playhead from
    /// [`Self::local_playhead_sec`], selection/sequence from
    /// [`Self::local_selection`] / [`Self::local_sequence_id`]) --
    /// built via [`presence_from_state`] and sent through the
    /// transport's existing presence path (`WsCmd::Presence` on
    /// the websocket transport, sanitized again there). No-op
    /// while disconnected or when the state has no self
    /// participant.
    pub fn sync_from_state(&mut self) {
        if !self.transport.is_connected() {
            return;
        }
        let Some(me) = self.state.self_participant().cloned() else {
            return;
        };
        let update = presence_from_state(
            &me.name,
            &me.color,
            self.local_playhead_sec,
            self.local_selection.clone(),
            self.local_sequence_id.clone(),
        );
        self.transport.send_presence(&update);
    }

    /// [`Self::set_local_playhead_sec`] then [`Self::sync_from_state`]:
    /// push local presence at `playhead_sec` (the per-frame call for
    /// an integrator with the timeline playhead in hand). The
    /// stored local selection/sequence ride along unchanged.
    pub fn sync_from_state_with_playhead(&mut self, playhead_sec: f64) {
        self.set_local_playhead_sec(playhead_sec);
        self.sync_from_state();
    }

    /// Set the local playhead, selection (already-resolved model
    /// clip ids) and active sequence id, then
    /// [`Self::sync_from_state`]: push the full local presence in
    /// one call. Equivalent to the three `set_local_*` setters
    /// followed by [`Self::sync_from_state_with_playhead`].
    pub fn sync_from_state_with_selection(
        &mut self,
        playhead_sec: f64,
        selection: Vec<String>,
        sequence_id: Option<String>,
    ) {
        self.set_local_playhead_sec(playhead_sec);
        self.set_local_selection(selection);
        self.set_local_sequence_id(sequence_id);
        self.sync_from_state();
    }

    /// Push a presence update through the transport as-is (the
    /// transport sanitizes before broadcasting).
    pub fn send_presence(&mut self, presence: &PresenceUpdate) {
        self.transport.send_presence(presence);
    }

    /// Drain the transport's events, apply them in order (see
    /// [`Self::apply_event`]), re-sync the state's `connected` flag
    /// from the transport, flush any unsent pending ops the gates
    /// now allow, and return the drained events -- with one
    /// mapping (T2865/C1): a sequenced op whose `clientId` is ours
    /// AND whose seq the session acked (contiguous, or duplicate)
    /// is returned as [`CollabEvent::OwnAck`] instead of
    /// `RemoteOp`, because the session has already spliced it from
    /// the pending queue (and advanced the confirmed seq on the
    /// contiguous case) and the live document already reflects
    /// it optimistically: re-applying it as a remote op would
    /// double-apply. A gap/no-base own echo stays `RemoteOp`
    /// (not acked: nothing spliced/confirmed, resync flagged; the
    /// app's contiguity check drops it). Foreign ops pass through
    /// untouched as `RemoteOp` for the app's slice-1 intercept. A direct
    /// [`Self::apply_event`] of a `RemoteOp` does the same
    /// bookkeeping without the output mapping (it returns `()`).
    pub fn pump(&mut self) -> Vec<CollabEvent> {
        // Last pumped connection observation: a drop since then
        // (websocket auto-reconnect flips `live` off between
        // pumps) owes every sent-but-unacked op a same-id resend.
        let was_connected = self.state.connected;
        let events = self.transport.poll_events();
        let mut drained = Vec::with_capacity(events.len());
        for event in &events {
            let mapped = match event {
                // OwnAck only when actually acked (Apply/Duplicate
                // splice+confirm in `apply_event` below); a
                // gap/no-base own echo stays RemoteOp (see docs).
                CollabEvent::RemoteOp(op)
                    if self.is_own_op(op)
                        && matches!(
                            seq_decision(self.remote_confirmed_seq, op.seq),
                            SeqDecision::Apply | SeqDecision::Duplicate
                        ) =>
                {
                    CollabEvent::OwnAck {
                        op_id: op.op.op_id.clone(),
                        seq: op.seq,
                        op: op.clone(),
                    }
                }
                other => other.clone(),
            };
            self.apply_event(event);
            drained.push(mapped);
        }
        self.state.connected = self.transport.is_connected();
        if was_connected && !self.state.connected {
            self.mark_pending_unsent();
        }
        // End-of-pump flush: covers the (re)welcome case where the
        // app recorded the confirmed seq after `pump` returned
        // last frame (the snapshot-apply ordering), and the
        // presence-only-welcome reconnect (no `RemoteWelcome`
        // event, but `is_connected` flipped back on).
        self.flush_pending_ops();
        drained
    }

    /// Apply one transport event to the participant list. Identity
    /// is by (sanitized) name:
    ///
    /// * `ParticipantJoined`: add the participant, or -- if the name
    ///   is already listed -- update its colour in place (an
    ///   existing `is_self` flag is preserved, so a remote event
    ///   can never demote the local user).
    /// * `PresenceUpdated`: update the named participant's colour,
    ///   adding them as a remote participant if unknown, and record
    ///   their playhead (see [`Self::peer_playhead_sec`]; a remote
    ///   update also observes the smoothed target, see
    ///   [`SmoothedPlayheads`]).
    /// * `ParticipantLeft`: remove the named remote participant(s)
    ///   and their playhead. The local (`is_self`) participant is
    ///   never removed by a remote leave.
    /// * `Error`: record the (sanitized, non-blank) message in
    ///   [`PresenceState::error`].
    pub fn apply_event(&mut self, event: &CollabEvent) {
        match event {
            CollabEvent::ParticipantJoined(participant) => {
                let remote = PresenceUpdate::from_participant(participant, 0.0)
                    .to_participant(participant.is_self);
                if let Some(existing) = self
                    .state
                    .participants
                    .iter_mut()
                    .find(|p| sanitize_presence_name(&p.name) == remote.name)
                {
                    existing.name = remote.name;
                    existing.color = remote.color;
                } else {
                    self.state.participants.push(remote);
                }
            }
            CollabEvent::PresenceUpdated(update) => {
                let update = update.sanitized();
                let is_self = match self
                    .state
                    .participants
                    .iter_mut()
                    .find(|p| sanitize_presence_name(&p.name) == update.name)
                {
                    Some(existing) => {
                        let existing_is_self = existing.is_self;
                        existing.name = update.name.clone();
                        existing.color = update.color.clone();
                        existing_is_self
                    }
                    None => {
                        self.state.participants.push(Participant {
                            name: update.name.clone(),
                            color: update.color.clone(),
                            is_self: false,
                        });
                        false
                    }
                };
                if !is_self {
                    self.smoothed.observe(&update.name, update.playhead_sec);
                    self.peer_playheads.insert(update.name.clone(), update.playhead_sec);
                    self.peer_selections.insert(
                        update.name.clone(),
                        (update.selection.clone(), update.sequence_id.clone()),
                    );
                }
            }
            CollabEvent::ParticipantLeft(name) => {
                let key = sanitize_presence_name(name);
                let self_left = self.state.self_participant().is_some_and(|me| {
                    sanitize_presence_name(&me.name) == key
                });
                self.state
                    .participants
                    .retain(|p| p.is_self || sanitize_presence_name(&p.name) != key);
                if !self_left {
                    self.smoothed.remove(&key);
                    self.peer_playheads.remove(&key);
                    self.peer_selections.remove(&key);
                }
            }
            CollabEvent::Error(message) => {
                let message = sanitize_error_message(message);
                if !message.is_empty() {
                    self.state.error = Some(message);
                }
            }
            // Doc-sync events carry no presence state: `pump`
            // returns them to the app, whose `poll_collab`
            // intercept applies them to the project model and
            // records the advancing sequence via
            // `set_remote_confirmed_seq`. The session additionally
            // owns the outbound bookkeeping (T2865): role storage
            // + pending resend arming on welcome, own-echo
            // splice/confirm (C1, see `note_sequenced_op` -- the
            // `OwnAck` output mapping itself happens in `pump`),
            // and reject splice without confirming (C2).
            CollabEvent::RemoteWelcome { snapshot, role, .. } => {
                self.set_role(Some(role.clone()));
                if snapshot.is_some() {
                    // The rebase payload was delivered; pre-drop
                    // gap flags are obsolete (the app re-marks if
                    // it refuses the snapshot -- next slice).
                    self.resync_needed = false;
                }
                // A (re)join owes every still-pending op a
                // same-id resend (ack-lost included; the server
                // dedupes). Flushed now only if a confirmed seq is
                // already known; the snapshot case -- where the
                // app records the seq after `pump` returns --
                // flushes at the next `pump` end instead.
                self.mark_pending_unsent();
                self.flush_pending_ops();
            }
            CollabEvent::RemoteOp(op) => {
                self.note_sequenced_op(op);
            }
            CollabEvent::OwnAck { op, .. } => {
                // Direct application (pump maps RemoteOp -> OwnAck
                // and applies the RemoteOp arm): same bookkeeping.
                self.note_sequenced_op(op);
            }
            CollabEvent::OpRejected { op_id, .. } => {
                // C2: splice WITHOUT advancing the confirmed seq
                // (the rejected op never entered the room log for
                // us; the confirmed base is unchanged) and flag
                // resync. An unknown op id (already acked/never
                // ours) is ignored, mirroring the web engine.
                if self.splice_pending(op_id) {
                    self.resync_needed = true;
                }
            }
        }
    }

    /// Last playhead (seconds) reported by the named peer, if any.
    pub fn peer_playhead_sec(&self, name: &str) -> Option<f64> {
        self.peer_playheads
            .get(&sanitize_presence_name(name))
            .copied()
    }

    /// All recorded peer playheads, keyed by sanitized name.
    pub fn peer_playheads(&self) -> &BTreeMap<String, f64> {
        &self.peer_playheads
    }

    /// Last `(selection, sequence_id)` reported by the named
    /// peer, if any (sanitized; recorded on remote
    /// `PresenceUpdated` alongside the playhead, pruned on leave
    /// and disconnect like [`Self::peer_playheads`]).
    pub fn peer_selection(
        &self,
        name: &str,
    ) -> Option<&(Vec<String>, Option<String>)> {
        self.peer_selections.get(&sanitize_presence_name(name))
    }

    /// All recorded peer selections, keyed by sanitized name.
    pub fn peer_selections(&self) -> &BTreeMap<String, (Vec<String>, Option<String>)> {
        &self.peer_selections
    }

    /// Advance the smoothed remote-playhead display values by
    /// `dt_sec` seconds (see [`SmoothedPlayheads::tick`]) and
    /// return the advanced `(name, current_sec)` values, sorted by
    /// name. Integrator note: call [`Self::pump`] first (it
    /// observes new targets from `PresenceUpdated`), then call
    /// this once per frame and render each remote playhead line
    /// from the returned values rather than the raw
    /// [`Self::peer_playheads`] targets. An invalid `dt_sec`
    /// (non-finite or `<= 0.0`) returns an empty vec, unchanged.
    pub fn tick_peer_playheads(&mut self, dt_sec: f64) -> Vec<(String, f64)> {
        self.smoothed.tick(dt_sec)
    }

    /// Smoothed display playhead for the named peer, if tracked
    /// (the last value advanced by [`Self::tick_peer_playheads`],
    /// or the first observed target before any tick).
    pub fn smoothed_peer_playhead_sec(&self, name: &str) -> Option<f64> {
        self.smoothed.get(name)
    }

    /// The smoothed-playhead map itself (current/target per peer).
    pub fn smoothed_playheads(&self) -> &SmoothedPlayheads {
        &self.smoothed
    }

    /// Non-advancing snapshot of every tracked peer's smoothed
    /// display playhead, as `(name, current_sec)` pairs sorted by
    /// name (an empty vec when no peer is tracked). `current_sec`
    /// is the last value advanced by
    /// [`Self::tick_peer_playheads`] (or the first observed target
    /// before any tick), not the raw latest target -- cf. the raw
    /// [`Self::peer_playheads`] / [`Self::peer_playhead_sec`] and
    /// the per-peer [`Self::smoothed_peer_playhead_sec`] single
    /// lookup. Unlike `tick_peer_playheads`, taking a snapshot
    /// never advances the smoothed values.
    pub fn peer_playheads_snapshot(&self) -> Vec<(String, f64)> {
        let mut snapshot: Vec<(String, f64)> = self
            .smoothed
            .values
            .iter()
            .map(|(name, (current, _target))| (name.clone(), *current))
            .collect();
        snapshot.sort_by(|a, b| a.0.cmp(&b.0));
        snapshot
    }

    /// Names of every remote participant (every non-self entry in
    /// [`PresenceState::participants`]), sorted ascending by name
    /// (lexicographic `String` order); an empty vec when there are
    /// no peers. The local user is identified by the participant's
    /// `is_self` flag (see [`PresenceState::self_participant`]) --
    /// the roster is name-keyed, unlike the ops layer's
    /// [`Self::client_id`] -- and every `is_self` entry is
    /// excluded. Each returned name is
    /// canonicalized with the same presence-name rules sessions
    /// compare by (`sanitize_presence_name`: controls dropped,
    /// trimmed, capped, blank -> `"Unknown"`), so transport-fed
    /// peers match their [`Self::peer_playheads`] keys. The roster
    /// is the source (not the playhead maps), so a peer that has
    /// only joined -- no presence yet -- is still listed. One entry
    /// per non-self participant; see [`Self::participant_count`].
    pub fn peer_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .state
            .participants
            .iter()
            .filter(|participant| !participant.is_self)
            .map(|participant| sanitize_presence_name(&participant.name))
            .collect();
        names.sort();
        names
    }

    /// Number of remote participants, excluding the local user
    /// (every `is_self` entry in [`PresenceState::participants`];
    /// see [`Self::peer_names`] for how self is identified). A peer
    /// that has only joined -- not yet sent presence -- counts, as
    /// the roster is the source. Always equals
    /// `self.peer_names().len()`.
    pub fn participant_count(&self) -> usize {
        self.state
            .participants
            .iter()
            .filter(|participant| !participant.is_self)
            .count()
    }

    /// Total number of participants, including the local user when
    /// present: [`Self::participant_count`] plus one when a self
    /// participant exists, otherwise just
    /// [`Self::participant_count`]. So an empty session is `0`, a
    /// session listing only self is `1`, and peers count on top of
    /// self. Cf. [`Self::peer_names`] (non-self only).
    ///
    /// Derived from the actual roster storage rather than a
    /// `participants()` accessor: neither `CollabSession` nor
    /// `PresenceState` has a `participants()` accessor, so this is
    /// `participant_count() + self_participant().is_some() as usize`
    /// (with the self lookup via `PresenceState::self_participant`
    /// on [`Self::state`]). In a normal roster (at most one
    /// `is_self` entry) this equals the roster length; duplicate
    /// `is_self` entries are all excluded by
    /// [`Self::participant_count`] and the boolean self term adds
    /// only one, so they collapse to a single self slot here.
    pub fn presence_count(&self) -> usize {
        self.participant_count() + usize::from(self.state.self_participant().is_some())
    }
}

impl Default for CollabSession {
    /// The [`WebSocketStub`] stub session: connects fail with
    /// [`CollabError::NotConfigured`] until a real transport is
    /// wired in.
    fn default() -> Self {
        Self::websocket_stub()
    }
}

impl fmt::Debug for CollabSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CollabSession")
            .field("state", &self.state)
            .field("connected", &self.transport.is_connected())
            .field("local_playhead_sec", &self.local_playhead_sec)
            .field("local_selection", &self.local_selection)
            .field("local_sequence_id", &self.local_sequence_id)
            .field("peer_playheads", &self.peer_playheads)
            .field("peer_selections", &self.peer_selections)
            .field("smoothed", &self.smoothed)
            .field("remote_confirmed_seq", &self.remote_confirmed_seq)
            .field("client_id", &self.client_id)
            .field("role", &self.role)
            .field("pending_ops", &self.pending_ops)
            .field("resync_needed", &self.resync_needed)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// WebSocket wire protocol (T922 Phase P0): pure protocol layer
// ---------------------------------------------------------------------------
//
// Pure logic only in this section (serde_json is already a crate
// dependency): the test-locked protocol layer of the design in
// `ci-logs/COLLAB-PROTOCOL-DESIGN.md` (§§3-5, P0 in §12). The P1
// blocking-tungstenite [`WebSocketTransport`] above sits underneath
// [`CollabSession`] and drives exactly these functions.
//
// Outbound frames mirror the web `ClientMessage` union field-for-field
// (`packages/collab/src/protocol.ts:79-86`, design §4.1):
// `hello {type, clientId, name, color, key, lastSeq}`, `presence
// {type, presence:{playhead, selection, sequenceId}}`, `op
// {type, op:{opId, baseSeq, actions, touches, locks}}` (T2865),
// `ping {type}`.
// Inbound mirrors `ServerMessage` (`protocol.ts:88-111`, design §4.2):
// `welcome` (incl. snapshot/ops, slice 1), `op`, `reject`
// (T2865: parsed since the pending queue it splices exists),
// `peers`, `error`, `pong` are handled; every other type
// (`locks`/`snapshot-request`/...) is preserved as
// [`CollabWireEvent::Unknown`] instead of being dropped silently.
//
// Naming note: this layer uses the snake_case conversions of the wire
// fields (`clientId` -> `client_id`, `playhead` -> `playhead_sec`,
// `needsInit` -> `needs_init`). One deliberate deviation from a
// `u16` error code: web error codes are strings (`"forbidden"`,
// `"not-joined"`, ...; `protocol.ts:110`), so
// [`CollabWireEvent::Error`]'s `code` is a `String` (a numeric wire
// code is stringified, see [`parse_wire_message`]).

/// Local copy of the web `PROTOCOL_VERSION` (`protocol.ts:113`).
/// Explicitly never sent on the wire in phase 1 (design §8); the
/// `/v1/` URL prefix is the version namespace.
pub const COLLAB_WIRE_PROTOCOL_VERSION: u64 = 1;

/// Fallback `client_id` when a caller-supplied one sanitizes to blank
/// (see [`CollabIdentity`]).
pub const ANON_CLIENT_ID: &str = "anon";

/// Maximum length (in `char`s) of a sanitized collab client id.
pub const MAX_COLLAB_ID_CHARS: usize = 128;

/// Maximum length (in `char`s) of the raw frame carried by
/// [`CollabWireEvent::Unknown`] (truncated, never padded).
pub const MAX_UNKNOWN_WIRE_CHARS: usize = 1024;

/// Sanitize a collab client id: control chars dropped, surrounding
/// whitespace trimmed, truncated to [`MAX_COLLAB_ID_CHARS`] chars;
/// blank becomes [`ANON_CLIENT_ID`]. (The id is caller-supplied --
/// never generated here; entropy generation belongs to the future
/// transport, design §10.)
fn sanitize_collab_id(client_id: &str) -> String {
    let cleaned: String = client_id.chars().filter(|c| !c.is_control()).collect();
    let truncated: String = cleaned
        .trim()
        .chars()
        .take(MAX_COLLAB_ID_CHARS)
        .collect();
    let truncated = truncated.trim_end();
    if truncated.is_empty() {
        ANON_CLIENT_ID.to_string()
    } else {
        truncated.to_string()
    }
}

/// Sanitize a collab invite key: control chars dropped, surrounding
/// whitespace trimmed. No length cap (keys are exact capabilities;
/// truncating one would corrupt it) and no invented default: a blank
/// key stays blank, so the server answers `forbidden` honestly
/// instead of the client fabricating a credential.
fn sanitize_collab_key(key: &str) -> String {
    let cleaned: String = key.chars().filter(|c| !c.is_control()).collect();
    cleaned.trim().to_string()
}

/// Sanitize a short wire token (e.g. a role): control chars dropped,
/// trimmed, truncated to `max_chars`.
fn sanitize_wire_token(text: &str, max_chars: usize) -> String {
    let cleaned: String = text.chars().filter(|c| !c.is_control()).collect();
    let truncated: String = cleaned.trim().chars().take(max_chars).collect();
    truncated.trim_end().to_string()
}

/// Raw frame text for [`CollabWireEvent::Unknown`]: the input as
/// given (not sanitized), truncated to [`MAX_UNKNOWN_WIRE_CHARS`].
fn truncate_unknown_wire(raw: &str) -> String {
    raw.chars().take(MAX_UNKNOWN_WIRE_CHARS).collect()
}

/// Who we claim to be in a web `hello` frame: the caller-supplied
/// `client_id` (stable across reconnects of one transport instance),
/// the invite `key` capability, and the display `name`/`color`
/// (design §4.1, §10).
///
/// Sanitization (applied by [`Self::new`], [`Self::sanitized`], and
/// again inside [`hello_frame`], so a dirty struct literal cannot put
/// junk on the wire):
///
/// * `client_id`: trimmed, control chars dropped, truncated to
///   [`MAX_COLLAB_ID_CHARS`] chars; blank becomes [`ANON_CLIENT_ID`]
///   (`"anon"`).
/// * `key`: trimmed, control chars dropped; blank stays blank (see
///   `sanitize_collab_key` -- this sanitizer never returns `Err`/
///   `Option`, it always yields a usable, if anonymous/keyless,
///   identity).
/// * `name`: the T718 [`sanitize_presence_name`] rules (blank ->
///   `"Unknown"`, at most [`MAX_PRESENCE_NAME_CHARS`] chars; the
///   server truncates further to 40 chars server-side).
/// * `color`: the T718 [`sanitize_presence_color`] rules (valid
///   `#rrggbb` lowercased, else the palette colour for `name`).
///
/// The `key` is a capability: it is never serialized by this type
/// (no `Serialize` derive) and the custom `Debug` redacts it.
#[derive(Clone, PartialEq, Eq)]
pub struct CollabIdentity {
    pub client_id: String,
    pub key: String,
    pub name: String,
    pub color: String,
}

impl CollabIdentity {
    /// Sanitizing constructor: see the type docs for the rules.
    /// Argument order follows the field order: `client_id`, `key`,
    /// `name`, `color`.
    pub fn new(
        client_id: impl Into<String>,
        key: impl Into<String>,
        name: impl Into<String>,
        color: impl Into<String>,
    ) -> Self {
        Self {
            client_id: client_id.into(),
            key: key.into(),
            name: name.into(),
            color: color.into(),
        }
        .sanitized()
    }

    /// Clean copy: see the type docs for the per-field rules.
    pub fn sanitized(&self) -> Self {
        let name = sanitize_presence_name(&self.name);
        let color = sanitize_presence_color(&name, &self.color);
        Self {
            client_id: sanitize_collab_id(&self.client_id),
            key: sanitize_collab_key(&self.key),
            name,
            color,
        }
    }

    /// Sanitize in place (see [`Self::sanitized`]).
    pub fn sanitize(&mut self) {
        *self = self.sanitized();
    }

    /// Whether a non-blank invite key is present (after sanitizing).
    pub fn has_key(&self) -> bool {
        !sanitize_collab_key(&self.key).is_empty()
    }
}

impl Default for CollabIdentity {
    /// Anonymous and keyless: `client_id = "anon"`, `key = ""`,
    /// `name = "Unknown"` with its palette colour.
    fn default() -> Self {
        Self::new(
            ANON_CLIENT_ID,
            "",
            "Unknown",
            default_color_for_name("Unknown"),
        )
    }
}

impl fmt::Debug for CollabIdentity {
    /// Redacts the `key` capability (`"<redacted>"` when non-blank,
    /// `""` when blank) so logs/test failures never leak it
    /// (design §10).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key = if self.key.is_empty() {
            ""
        } else {
            "<redacted>"
        };
        f.debug_struct("CollabIdentity")
            .field("client_id", &self.client_id)
            .field("key", &key)
            .field("name", &self.name)
            .field("color", &self.color)
            .finish()
    }
}

/// Serialized shape of the web `hello` frame. Field order mirrors
/// the design §4.1 listing so golden strings read like the web's
/// `JSON.stringify` output.
#[derive(Serialize)]
struct HelloWireFrame<'a> {
    #[serde(rename = "type")]
    type_: &'a str,
    #[serde(rename = "clientId")]
    client_id: &'a str,
    name: &'a str,
    color: &'a str,
    key: &'a str,
    #[serde(rename = "lastSeq")]
    last_seq: Option<u64>,
}

/// `hello` frame for `identity` with `last_seq` (room sequence
/// bookkeeping; `None` serializes as `"lastSeq":null`, the
/// first-connect shape -- design §5.4). The identity is sanitized
/// first (see [`CollabIdentity`]). Never panics: serialization of
/// this fixed shape cannot fail in practice, and the fallback is a
/// static anonymous hello.
pub fn hello_frame_with_last_seq(identity: &CollabIdentity, last_seq: Option<u64>) -> String {
    let clean = identity.sanitized();
    let frame = HelloWireFrame {
        type_: "hello",
        client_id: &clean.client_id,
        name: &clean.name,
        color: &clean.color,
        key: &clean.key,
        last_seq,
    };
    serde_json::to_string(&frame).unwrap_or_else(|_| {
        "{\"type\":\"hello\",\"clientId\":\"anon\",\"name\":\"Unknown\",\
         \"color\":\"#8a94a6\",\"key\":\"\",\"lastSeq\":null}"
            .replace(' ', "")
    })
}

/// The web `hello` frame for `identity`: exactly
/// `{"type":"hello","clientId":…,"name":…,"color":…,"key":…,"lastSeq":null}`
/// (keys per `protocol.ts:80` / design §4.1; `lastSeq` is `null`
/// on first connect — `WebSocketTransport` reconnects pass their
/// tracked applied seq through [`hello_frame_with_last_seq`]
/// instead, see `ws_worker`).
/// Must be the first frame on every (re)connect.
pub fn hello_frame(identity: &CollabIdentity) -> String {
    hello_frame_with_last_seq(identity, None)
}

/// Serialized shape of the web presence payload
/// (`protocol.ts:47-51`): `playhead` (always a number here;
/// sanitized, so never null/non-finite), `selection` (model clip
/// ids, `[]` when none) and `sequenceId` (`null` when none).
#[derive(Serialize)]
struct PresenceWirePayload<'a> {
    playhead: f64,
    selection: &'a [String],
    #[serde(rename = "sequenceId")]
    sequence_id: Option<&'a str>,
}

/// Serialized shape of the web `presence` frame (`protocol.ts:83`).
#[derive(Serialize)]
struct PresenceWireFrame<'a> {
    #[serde(rename = "type")]
    type_: &'a str,
    presence: PresenceWirePayload<'a>,
}

/// Web `presence` frame for `update`: exactly
/// `{"type":"presence","presence":{"playhead":…,"selection":[…],"sequenceId":…}}`
/// (design §4.1/§5.2). `update` is sanitized first (its `name`/
/// `color` are *not* sent -- identity lives only in `hello`); the
/// sanitized `selection`/`sequence_id` are carried verbatim
/// (empty/`None` serialize as `[]`/`null`, the pre-selection
/// shape). This is the sole payload-construction site for the
/// `WsCmd::Presence` send path in `ws_poll_loop` -- selection-only
/// changes therefore change the frame string and pass its
/// exact-repeat dedupe.
///
/// `client_id` is accepted for call-site symmetry with
/// [`hello_frame`] but is deliberately **not** emitted: the web
/// presence frame has no `clientId` (`protocol.ts:83`) and the
/// server derives the sender from the socket's `hello`. Never
/// panics (see [`hello_frame_with_last_seq`]).
pub fn presence_frame(update: &PresenceUpdate, client_id: &str) -> String {
    let _ = client_id; // deliberately not on the wire (see docs)
    let clean = update.sanitized();
    let frame = PresenceWireFrame {
        type_: "presence",
        presence: PresenceWirePayload {
            playhead: clean.playhead_sec,
            selection: &clean.selection,
            sequence_id: clean.sequence_id.as_deref(),
        },
    };
    serde_json::to_string(&frame).unwrap_or_else(|_| {
        "{\"type\":\"presence\",\"presence\":{\"playhead\":0.0,\
         \"selection\":[],\"sequenceId\":null}}"
            .replace(' ', "")
    })
}

/// Serialized shape of the app-level `ping` frame (`protocol.ts:86`).
#[derive(Serialize)]
struct PingWireFrame<'a> {
    #[serde(rename = "type")]
    type_: &'a str,
}

/// Serialized shape of the web `op` frame (`protocol.ts:82`):
/// `{type:"op", op: WireOp}`.
#[derive(Serialize)]
struct OpWireFrame<'a> {
    #[serde(rename = "type")]
    type_: &'a str,
    op: &'a WireOp,
}

/// Web outbound `op` frame for `op`: exactly
/// `{"type":"op","op":{"opId":…,"baseSeq":…,"actions":[…],
/// "touches":[…],"locks":[…]}}` -- the client shape of
/// `protocol.ts:28-38,82`, sent verbatim by the web engine's
/// flush (`client-engine.ts` `send({type:"op", op:{opId, baseSeq,
/// actions, touches, locks}})`).
///
/// Deliberately NO `clientId`/`seq`/`userId`/`at` on `op`: those
/// are the SERVER-stamped fields of the inbound
/// [`SequencedOp`] (`protocol.ts:40-45`; the room constructs it
/// from the socket's hello identity + its own counter on submit).
/// Emitting them here would be ignored by the server and would
/// break the web-shaped golden. `touches`/`locks` always serialize
/// (possibly empty) because the strict inbound [`SequencedOp`]
/// parse requires both arrays: after the server stamps the four
/// sequencer fields, a peer's parser accepts the broadcast frame
/// exactly as built here plus those stamps. Never panics
/// (serialization of this fixed shape cannot fail in practice;
/// the fallback is a static empty-action frame -- which the
/// server would reject `invalid`, never a malformed broadcast).
pub fn op_frame(op: &WireOp) -> String {
    let frame = OpWireFrame {
        type_: "op",
        op,
    };
    serde_json::to_string(&frame).unwrap_or_else(|_| {
        "{\"type\":\"op\",\"op\":{\"opId\":\"\",\"baseSeq\":0,\
         \"actions\":[],\"touches\":[],\"locks\":[]}}"
            .replace(' ', "")
    })
}

/// Web app-level `ping` frame: exactly `{"type":"ping"}` (sent
/// every 25s while joined; the server replies `pong`, design §6).
pub fn ping_frame() -> String {
    let frame = PingWireFrame { type_: "ping" };
    serde_json::to_string(&frame).unwrap_or_else(|_| "{\"type\":\"ping\"}".to_string())
}

/// One remote peer as flattened by this layer from the web nested
/// `PeerInfo` (`protocol.ts:53-58`, design §4.2):
/// `user.{name,color}` and `presence.{playhead,selection,
/// sequenceId}` become the flat `name`/`color`/`playhead_sec`/
/// `selection`/`sequence_id` fields (`user.id` and `role` are
/// dropped).
///
/// Sanitized like [`CollabIdentity`]: `client_id` via
/// `sanitize_collab_id` (blank -> `"anon"`), `name`/`color` via the
/// T718 presence sanitisers, a null/missing/non-finite/negative
/// playhead becomes `0.0` (design §5.2's null-playhead mapping),
/// and `selection`/`sequence_id` via
/// [`sanitize_presence_selection`] /
/// [`sanitize_presence_sequence_id`]. Serde is back-compatible:
/// absent fields deserialize as empty/`None` and empty/`None`
/// fields are omitted on serialize (see [`PresenceUpdate`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WirePeer {
    pub client_id: String,
    pub name: String,
    pub color: String,
    pub playhead_sec: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selection: Vec<String>,
    #[serde(
        default,
        rename = "sequenceId",
        alias = "sequence_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub sequence_id: Option<String>,
}

impl WirePeer {
    /// Sanitizing constructor: `client_id`, `name`, `color`,
    /// `playhead_sec` (see the type docs for the rules).
    /// Selection/sequence start empty/`None`; chain
    /// [`Self::with_selection`] / [`Self::with_sequence_id`] (or
    /// use [`Self::new_with_selection`]) to set them.
    pub fn new(
        client_id: impl Into<String>,
        name: impl Into<String>,
        color: impl Into<String>,
        playhead_sec: f64,
    ) -> Self {
        Self {
            client_id: client_id.into(),
            name: name.into(),
            color: color.into(),
            playhead_sec,
            selection: Vec::new(),
            sequence_id: None,
        }
        .sanitized()
    }

    /// Sanitizing constructor with presence selection/sequence:
    /// `client_id`, `name`, `color`, `playhead_sec`, `selection`
    /// (model clip ids), `sequence_id`.
    pub fn new_with_selection(
        client_id: impl Into<String>,
        name: impl Into<String>,
        color: impl Into<String>,
        playhead_sec: f64,
        selection: Vec<String>,
        sequence_id: Option<String>,
    ) -> Self {
        Self {
            client_id: client_id.into(),
            name: name.into(),
            color: color.into(),
            playhead_sec,
            selection,
            sequence_id,
        }
        .sanitized()
    }

    /// This peer with `selection` replaced (sanitized copy).
    pub fn with_selection(mut self, selection: Vec<String>) -> Self {
        self.selection = selection;
        self.sanitized()
    }

    /// This peer with `sequence_id` replaced (sanitized copy).
    pub fn with_sequence_id(mut self, sequence_id: Option<String>) -> Self {
        self.sequence_id = sequence_id;
        self.sanitized()
    }

    /// Clean copy (see the type docs).
    pub fn sanitized(&self) -> Self {
        let name = sanitize_presence_name(&self.name);
        let color = sanitize_presence_color(&name, &self.color);
        Self {
            client_id: sanitize_collab_id(&self.client_id),
            name,
            color,
            playhead_sec: sanitize_playhead_sec(self.playhead_sec),
            selection: sanitize_presence_selection(&self.selection),
            sequence_id: sanitize_presence_sequence_id(self.sequence_id.as_deref()),
        }
    }

    /// Sanitize in place (see [`Self::sanitized`]).
    pub fn sanitize(&mut self) {
        *self = self.sanitized();
    }

    /// The roster participant this peer describes (sanitized copy).
    pub fn to_participant(&self, is_self: bool) -> Participant {
        let clean = self.sanitized();
        Participant {
            name: clean.name,
            color: clean.color,
            is_self,
        }
    }

    /// The T718 presence update this peer describes (sanitized
    /// copy, selection/sequence carried).
    pub fn to_presence_update(&self) -> PresenceUpdate {
        let clean = self.sanitized();
        PresenceUpdate {
            name: clean.name,
            color: clean.color,
            playhead_sec: clean.playhead_sec,
            selection: clean.selection,
            sequence_id: clean.sequence_id,
        }
    }
}

impl Default for WirePeer {
    /// Anonymous peer: `"anon"`/`"Unknown"` with its palette colour
    /// at `0.0` seconds.
    fn default() -> Self {
        Self::new(
            ANON_CLIENT_ID,
            "Unknown",
            default_color_for_name("Unknown"),
            0.0,
        )
    }
}

/// One inbound server frame, parsed by [`parse_wire_message`]
/// (design §4.2). Unknown fields on every shape are ignored
/// (forward compatibility).
#[derive(Debug, Clone, PartialEq)]
pub enum CollabWireEvent {
    /// `welcome`: we joined. `seq` is the room head sequence.
    /// Slice 1 additionally carries the doc-sync payload the web
    /// frame sends: `snapshot` (the `{seq, project}` state to
    /// replace ours with, project kept as an untruncated `Value`
    /// — the [`MAX_UNKNOWN_WIRE_CHARS`] cap never applies to
    /// handled frames) and the `ops` tail after it (well-formed
    /// [`SequencedOp`]s only; malformed entries are skipped).
    /// `locks` is still discarded (no lock UI in slice 1).
    /// `needs_init` means the room is empty -- presence-only
    /// clients wait and never send `init`. `peers` is the full
    /// peer list as sent (including ourselves if the server
    /// lists us; filtering self is the diff caller's job, see
    /// [`diff_peers`]).
    Welcome {
        client_id: String,
        role: String,
        seq: u64,
        snapshot: Option<WireSnapshot>,
        ops: Vec<SequencedOp>,
        peers: Vec<WirePeer>,
        needs_init: bool,
    },
    /// `op`: one sequenced room op, decoded strictly (a frame
    /// whose `op` does not parse as a complete [`SequencedOp`]
    /// folds to [`CollabWireEvent::Unknown`] instead). The
    /// transport forwards it as [`CollabEvent::RemoteOp`]; the
    /// app applies it (or drops it on a sequence gap).
    Op { op: SequencedOp },
    /// `reject` (T2865): the server refused one of our submitted
    /// ops (`protocol.ts:105`
    /// `{type:"reject", opId, reason, detail, conflictSeq?,
    /// lockedBy?}` -- the shape IS in the wire spec, §1.1).
    /// Parsed only with a non-blank string `opId` (the splice
    /// key; a reject without one folds to `Unknown`): `reason`/
    /// `detail` default `""` when absent, `conflict_seq` is
    /// `None` when absent/non-positive, `locked_by` keeps the raw
    /// user object. The transport forwards it as
    /// [`CollabEvent::OpRejected`].
    Reject {
        /// The rejected op's id (control chars dropped, trimmed,
        /// otherwise verbatim -- it must match the pending id).
        op_id: String,
        /// Wire `RejectReason` token, sanitized (`""` if absent).
        reason: String,
        /// Wire detail text, sanitized (`""` if absent).
        detail: String,
        /// Wire `conflictSeq`, when sent.
        conflict_seq: Option<u64>,
        /// Raw wire `lockedBy` value, when sent and non-null.
        locked_by: Option<Value>,
    },
    /// `peers`: the full peer list, broadcast on every
    /// hello/presence/leave (as sent, order preserved).
    Peers { peers: Vec<WirePeer> },
    /// `error`: `code` is the server's string code (`"forbidden"`,
    /// `"not-joined"`, ...; a numeric wire code is stringified),
    /// `message` its text; both sanitized. Missing fields parse as
    /// empty strings.
    Error { code: String, message: String },
    /// `pong`: reply to our app-level `ping`; carries no payload
    /// (it only refreshes liveness, design §6).
    Pong,
    /// Anything else: malformed JSON, non-object JSON, a
    /// missing/non-string `type`, an `op` frame whose payload is
    /// not a complete [`SequencedOp`], a `reject` frame without a
    /// usable `opId`, or an unhandled `type`
    /// (frames such as `locks`/`snapshot-request` land here).
    /// The payload is the raw frame text,
    /// truncated to [`MAX_UNKNOWN_WIRE_CHARS`] chars. Parsing
    /// never panics and never fails.
    Unknown(String),
}

impl CollabWireEvent {
    /// The peer list of a `Welcome`/`Peers` event, or an empty
    /// slice for every other variant.
    pub fn peers(&self) -> &[WirePeer] {
        match self {
            Self::Welcome { peers, .. } => peers.as_slice(),
            Self::Peers { peers } => peers.as_slice(),
            _ => &[],
        }
    }

    /// Whether this event is a `pong`.
    pub fn is_pong(&self) -> bool {
        matches!(self, Self::Pong)
    }
}

/// First string field among `keys` in `obj`, if any.
fn wire_str<'a>(obj: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| obj.get(*key).and_then(Value::as_str))
}

/// First boolean field among `keys` in `obj`, defaulting to `false`.
fn wire_bool(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter()
        .find_map(|key| obj.get(*key).and_then(Value::as_bool))
        .unwrap_or(false)
}

/// Room sequence from a wire value: unsigned integers verbatim,
/// finite positive floats truncated toward zero, everything else
/// (negative, non-finite, string, null, missing) `0`.
fn value_to_seq(value: &Value) -> u64 {
    if let Some(seq) = value.as_u64() {
        seq
    } else if let Some(seq) = value.as_f64() {
        if seq.is_finite() && seq > 0.0 {
            seq as u64
        } else {
            0
        }
    } else {
        0
    }
}

/// First sequence field among `keys` in `obj`, defaulting to `0`.
fn wire_seq(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> u64 {
    keys.iter()
        .find_map(|key| obj.get(*key))
        .map(value_to_seq)
        .unwrap_or(0)
}

/// Error `code` from a wire value: strings sanitized (trimmed,
/// control chars dropped, truncated like an error message),
/// numbers/booleans stringified, anything else empty.
fn wire_error_code(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(code)) => sanitize_error_message(code),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

/// Playhead from a wire value: JSON numbers, or numeric strings
/// (tolerated for robustness); null/anything else is `None`
/// (callers default it to `0.0` after sanitizing).
fn playhead_value(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Parse one `PeerInfo` object into a [`WirePeer`]. The canonical
/// web shape is nested (`user.{name,color}`,
/// `presence.{playhead,selection,sequenceId}`); flat aliases
/// (`name`, `color`, `playhead`/`playhead_sec`, `selection`,
/// `sequenceId`/`sequence_id` at the top level, `client_id` for
/// `clientId`) are also accepted, nested winning. Missing
/// `selection`/`sequenceId` (old frames) parse as empty/`None`.
/// Entries without a string client id cannot be diffed and are
/// skipped (`None`).
fn parse_wire_peer(value: &Value) -> Option<WirePeer> {
    let obj = value.as_object()?;
    let client_id = wire_str(obj, &["clientId", "client_id"])?;
    let user = obj.get("user").and_then(Value::as_object);
    let name = user
        .and_then(|user| wire_str(user, &["name"]))
        .or_else(|| wire_str(obj, &["name"]))
        .unwrap_or("");
    let color = user
        .and_then(|user| wire_str(user, &["color"]))
        .or_else(|| wire_str(obj, &["color"]))
        .unwrap_or("");
    let presence = obj.get("presence").and_then(Value::as_object);
    let playhead_sec = presence
        .and_then(|presence| {
            presence
                .get("playhead")
                .or_else(|| presence.get("playhead_sec"))
                .and_then(playhead_value)
        })
        .or_else(|| obj.get("playhead").and_then(playhead_value))
        .or_else(|| obj.get("playhead_sec").and_then(playhead_value))
        .unwrap_or(0.0);
    // Selection: nested `presence.selection` wins, flat top-level
    // `selection` is the alias; non-array -> empty, non-string
    // entries skipped (mirroring the server's filter).
    let selection = presence
        .and_then(|presence| presence.get("selection"))
        .or_else(|| obj.get("selection"))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    // Sequence: nested `presence.sequenceId` (snake_case alias
    // accepted) wins over flat top-level; non-string/missing ->
    // `None`.
    let sequence_id = presence
        .and_then(|presence| {
            presence
                .get("sequenceId")
                .or_else(|| presence.get("sequence_id"))
        })
        .or_else(|| obj.get("sequenceId"))
        .or_else(|| obj.get("sequence_id"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    Some(WirePeer::new_with_selection(
        client_id,
        name,
        color,
        playhead_sec,
        selection,
        sequence_id,
    ))
}

/// Parse a wire `peers` array (order preserved); a missing or
/// non-array value yields an empty list. Malformed entries are
/// skipped (see [`parse_wire_peer`]).
fn parse_wire_peers(value: Option<&Value>) -> Vec<WirePeer> {
    value
        .and_then(Value::as_array)
        .map(|peers| peers.iter().filter_map(parse_wire_peer).collect())
        .unwrap_or_default()
}

/// Parse one [`SequencedOp`] value strictly: every required wire
/// field (`opId`, `baseSeq`, `actions`, `touches`, `locks`, `seq`,
/// `clientId`, `userId`, `at`) must be present and well-typed.
/// `None` lets callers skip the entry (welcome ops tail) or fold
/// the frame to [`CollabWireEvent::Unknown`] (`op` frames).
fn parse_sequenced_op_value(value: &Value) -> Option<SequencedOp> {
    serde_json::from_value(value.clone()).ok()
}

/// Parse a wire `ops` array (order preserved); a missing or
/// non-array value yields an empty list. Malformed entries are
/// skipped (see [`parse_sequenced_op_value`]) so one bad tail
/// entry never loses the whole welcome.
fn parse_wire_ops(value: Option<&Value>) -> Vec<SequencedOp> {
    value
        .and_then(Value::as_array)
        .map(|ops| ops.iter().filter_map(parse_sequenced_op_value).collect())
        .unwrap_or_default()
}

/// Parse a `welcome.snapshot` value (`{seq, project}`). The
/// project is cloned verbatim as a `Value` — never truncated
/// (the [`MAX_UNKNOWN_WIRE_CHARS`] cap is only for
/// [`CollabWireEvent::Unknown`] raw frames). `None` when the
/// snapshot is not an object carrying a `project` field.
fn parse_wire_snapshot(value: Option<&Value>) -> Option<WireSnapshot> {
    let obj = value?.as_object()?;
    let project = obj.get("project")?.clone();
    Some(WireSnapshot {
        seq: wire_seq(obj, &["seq"]),
        project,
    })
}

/// Parse one inbound text frame into a [`CollabWireEvent`].
///
/// The `"type"` discriminator drives the match (`welcome`
/// (incl. `snapshot`/`ops`), `op`, `reject`, `peers`, `error`,
/// `pong` per design §4.2; `clientId`/`needsInit` snake_case
/// aliases are also accepted). Missing optional fields default
/// (`seq` -> `0`, `peers` -> `[]`, `needs_init` -> `false`,
/// `role` -> `""`, error `code`/`message` -> `""`, snapshot ->
/// `None`, ops -> `[]` with malformed entries skipped, reject
/// `reason`/`detail` -> `""`) and unknown fields are ignored
/// everywhere. A malformed `op` payload, a `reject` without a
/// usable `opId`, malformed JSON,
/// non-object JSON, a missing/non-string `type`, and unknown
/// `type`s all yield [`CollabWireEvent::Unknown`] with
/// [`truncate_unknown_wire`] on the raw text. This function
/// never panics.
pub fn parse_wire_message(text: &str) -> CollabWireEvent {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return CollabWireEvent::Unknown(truncate_unknown_wire(text));
    };
    let Some(obj) = value.as_object() else {
        return CollabWireEvent::Unknown(truncate_unknown_wire(text));
    };
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
        return CollabWireEvent::Unknown(truncate_unknown_wire(text));
    };
    match kind {
        "welcome" => CollabWireEvent::Welcome {
            client_id: sanitize_collab_id(
                wire_str(obj, &["clientId", "client_id"]).unwrap_or(""),
            ),
            role: sanitize_wire_token(
                wire_str(obj, &["role"]).unwrap_or(""),
                MAX_PRESENCE_NAME_CHARS,
            ),
            seq: wire_seq(obj, &["seq"]),
            snapshot: parse_wire_snapshot(obj.get("snapshot")),
            ops: parse_wire_ops(obj.get("ops")),
            peers: parse_wire_peers(obj.get("peers")),
            needs_init: wire_bool(obj, &["needsInit", "needs_init"]),
        },
        "op" => match obj.get("op").and_then(parse_sequenced_op_value) {
            Some(op) => CollabWireEvent::Op { op },
            None => CollabWireEvent::Unknown(truncate_unknown_wire(text)),
        },
        "reject" => {
            // `opId` is the splice key: absent/non-string/blank
            // cannot be routed, so the frame folds to Unknown
            // (like a malformed `op`) instead of a Reject nobody
            // can match. Everything else defaults (see variant).
            let op_id = wire_str(obj, &["opId", "op_id"])
                .map(|raw| sanitize_wire_token(raw, usize::MAX));
            match op_id {
                Some(op_id) if !op_id.is_empty() => CollabWireEvent::Reject {
                    op_id,
                    reason: sanitize_wire_token(
                        wire_str(obj, &["reason"]).unwrap_or(""),
                        MAX_PRESENCE_NAME_CHARS,
                    ),
                    detail: sanitize_error_message(wire_str(obj, &["detail"]).unwrap_or("")),
                    conflict_seq: obj
                        .get("conflictSeq")
                        .or_else(|| obj.get("conflict_seq"))
                        .map(value_to_seq)
                        .filter(|seq| *seq > 0),
                    locked_by: obj
                        .get("lockedBy")
                        .or_else(|| obj.get("locked_by"))
                        .filter(|value| !value.is_null())
                        .cloned(),
                },
                _ => CollabWireEvent::Unknown(truncate_unknown_wire(text)),
            }
        }
        "peers" => CollabWireEvent::Peers {
            peers: parse_wire_peers(obj.get("peers")),
        },
        "error" => CollabWireEvent::Error {
            code: wire_error_code(obj.get("code")),
            message: sanitize_error_message(
                wire_str(obj, &["message"]).unwrap_or(""),
            ),
        },
        "pong" => CollabWireEvent::Pong,
        _ => CollabWireEvent::Unknown(truncate_unknown_wire(text)),
    }
}

/// Index sanitized peers by `client_id` (last duplicate wins), so
/// diffing compares canonical values in sorted order.
fn wire_peers_by_client_id(peers: &[WirePeer]) -> BTreeMap<String, WirePeer> {
    let mut by_id: BTreeMap<String, WirePeer> = BTreeMap::new();
    for peer in peers {
        let clean = peer.sanitized();
        by_id.insert(clean.client_id.clone(), clean);
    }
    by_id
}

/// Synthesize T718 [`CollabEvent`]s by diffing two full peer lists
/// (design §5.3, decision D3): the server broadcasts whole `peers`
/// lists, the native session consumes incremental events.
///
/// Both lists are sanitized and keyed by `client_id` (last
/// duplicate wins); no self-filtering happens here -- the caller
/// (transport) excludes its own `client_id` from both lists first,
/// mirroring loopback's no-self-echo. Event order is
/// deterministic:
///
/// 1. Vanished peers (in `prev`, not in `next`), in `client_id`
///    order -> `ParticipantLeft(name)`.
/// 2. Then each `next` peer in `client_id` order: new ->
///    `ParticipantJoined` + `PresenceUpdated`; renamed **or
///    recoloured** (same id, sanitized name/colour changed) ->
///    `ParticipantLeft(old_name)` + `ParticipantJoined(new)` +
///    `PresenceUpdated` (the loopback rename triple, because
///    session identity is name-keyed); same identity with a changed
///    playhead, selection or sequence -> `PresenceUpdated` only;
///    unchanged -> no event (exact `f64` comparison; selection /
///    sequence compare on sanitized values).
pub fn diff_peers(prev: &[WirePeer], next: &[WirePeer]) -> Vec<CollabEvent> {
    let prev_by_id = wire_peers_by_client_id(prev);
    let next_by_id = wire_peers_by_client_id(next);
    let mut events = Vec::new();
    for (client_id, old) in &prev_by_id {
        if !next_by_id.contains_key(client_id) {
            events.push(CollabEvent::ParticipantLeft(old.name.clone()));
        }
    }
    for (client_id, new_peer) in &next_by_id {
        match prev_by_id.get(client_id) {
            None => {
                events.push(CollabEvent::ParticipantJoined(
                    new_peer.to_participant(false),
                ));
                events.push(CollabEvent::PresenceUpdated(
                    new_peer.to_presence_update(),
                ));
            }
            Some(old) => {
                if old.name != new_peer.name || old.color != new_peer.color {
                    events.push(CollabEvent::ParticipantLeft(old.name.clone()));
                    events.push(CollabEvent::ParticipantJoined(
                        new_peer.to_participant(false),
                    ));
                    events.push(CollabEvent::PresenceUpdated(
                        new_peer.to_presence_update(),
                    ));
                } else if old.playhead_sec != new_peer.playhead_sec
                    || old.selection != new_peer.selection
                    || old.sequence_id != new_peer.sequence_id
                {
                    events.push(CollabEvent::PresenceUpdated(
                        new_peer.to_presence_update(),
                    ));
                }
            }
        }
    }
    events
}

/// Whether `port` is a valid decimal port (`0`..=`65535`, digits
/// only, non-empty).
fn valid_ws_port(port: &str) -> bool {
    !port.is_empty()
        && port.chars().all(|c| c.is_ascii_digit())
        && port.parse::<u32>().is_ok_and(|value| value <= 65535)
}

/// Clean a URL authority for [`ws_url_for_room`]: userinfo (before
/// the last `@`) is dropped like a URL origin's, bracketed IPv6
/// literals and `host[:port]` validate strictly, and anything
/// empty/whitespace/control/backslash-bearing is rejected.
fn clean_ws_authority(authority: &str) -> Option<String> {
    if authority.is_empty()
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    if hostport.is_empty() {
        return None;
    }
    if let Some(rest) = hostport.strip_prefix('[') {
        let close = rest.find(']')?;
        let inside = &rest[..close];
        if inside.is_empty()
            || !inside
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.' || c == '%')
        {
            return None;
        }
        let after = &rest[close + 1..];
        if after.is_empty() {
            return Some(hostport.to_string());
        }
        let port = after.strip_prefix(':')?;
        if valid_ws_port(port) {
            Some(hostport.to_string())
        } else {
            None
        }
    } else {
        if hostport.contains('[') || hostport.contains(']') {
            return None;
        }
        let (host, port) = match hostport.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (hostport, None),
        };
        if host.is_empty()
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '%'))
        {
            return None;
        }
        if let Some(port) = port {
            if !valid_ws_port(port) {
                return None;
            }
        }
        Some(hostport.to_string())
    }
}

/// Canonical websocket URL for `room_id` on the server at `base`:
/// `{ws-origin}/v1/collab/rooms/{room}/ws` (web `socketUrl`,
/// `collab-session.ts:61-63`; design §3).
///
/// Rules (mirroring web `normalizeServer`, `collab-session.ts:50-59`,
/// read as a wire-URL builder):
///
/// * A blank `base` is the web default server
///   (`http://localhost:8787` -> `ws://localhost:8787/...`); the
///   honest "cloud not configured" behaviour for a blank *connect*
///   lives in [`PresenceState`], not here (design §3 rule 4).
/// * Otherwise `base` must carry an `http`/`https`/`ws`/`wss`
///   scheme (any case): `http`/`ws` become `ws`, `https`/`wss`
///   become `wss`. Any other scheme, a missing scheme, or a
///   malformed authority (empty host, bad port, whitespace/control
///   chars) yields `None`.
/// * Only the origin survives: everything from the first `/`, `?`
///   or `#` after the authority (a bare origin's trailing slash, a
///   full canonical URL's old room path, any query) is discarded,
///   so a full `wss://host/v1/collab/rooms/old/ws?key=...` base
///   rebuilds cleanly for the supplied `room_id` -- which always
///   wins over any room already in `base`, and no query ever
///   reaches the wire URL. Userinfo is dropped like an origin's.
/// * `room_id` is canonicalised with [`sanitize_room_id`] (the
///   T998 rules; a blank/mark-only room becomes `"default-room"`,
///   exactly like [`loopback_room_url`]). The server's stricter
///   `r_[0-9a-f]{32}` shape is the server's call (it 404s
///   otherwise), not this builder's (design §3 rule 5).
pub fn ws_url_for_room(base: &str, room_id: &str) -> Option<String> {
    let trimmed = base.trim();
    let (ws_scheme, authority) = if trimmed.is_empty() {
        ("ws", "localhost:8787".to_string())
    } else {
        if trimmed.chars().any(|c| c.is_control()) {
            return None;
        }
        let (scheme, rest) = trimmed.split_once("://")?;
        let ws_scheme = match scheme.to_ascii_lowercase().as_str() {
            "http" | "ws" => "ws",
            "https" | "wss" => "wss",
            _ => return None,
        };
        let authority_end = rest
            .find(|c| c == '/' || c == '?' || c == '#')
            .unwrap_or(rest.len());
        let authority = clean_ws_authority(&rest[..authority_end])?;
        (ws_scheme, authority)
    };
    Some(format!(
        "{ws_scheme}://{authority}/v1/collab/rooms/{room}/ws",
        room = sanitize_room_id(room_id)
    ))
}

// -- Invite-link room URLs (AUDIT-COLLAB-312): key query param -------------
//
// Wire-format findings this section mirrors (no `room`/`key` query
// params exist on the wire today):
//
// * The room is a *path segment*, never a query param:
//   [`ws_url_for_room`] builds `{ws-origin}/v1/collab/rooms/{room}/ws`
//   (room canonicalised by [`sanitize_room_id`]; a supplied room
//   always wins over any room already in the base -- see that
//   function's docs), and [`loopback_room_url`] builds
//   `loopback://rooms/{room}`.
// * The invite `key` is never a URL component on the wire: it
//   travels only as the `key` field of the `hello` frame
//   ([`hello_frame`], via [`CollabIdentity`]), and
//   `normalize_ws_connect_url` drops any query/fragment from a
//   connect URL so no key-like token reaches the wire URL.
//
// The helpers below therefore exist for the *invite-link* layer the
// app join flow uses (AUDIT-COLLAB-312: the invite key field is
// hard-blank in the app and joining requires pasting a full room
// URL): [`room_url_with_key`] attaches the key to a pasted room URL
// as `?key=...`, and [`parse_room_url`] recovers it, so follow-up
// app wiring can split a pasted invite URL into the connect URL and
// the [`CollabIdentity::key`] to put in `hello`. Callers must not
// expect [`WebSocketTransport`] to read the key back out of the
// connect URL itself -- it strips the query (above); they must pass
// the parsed key through the identity instead.

/// Maximum length (in `char`s, not bytes) of a room invite key
/// accepted by [`is_valid_room_key`]. Chosen bound for that
/// validator (mirroring [`MAX_COLLAB_ID_CHARS`]): see its docs for
/// why this cap is a helper-level choice, not a server rule.
pub const MAX_ROOM_KEY_CHARS: usize = 128;

/// Percent-encode an invite `key` for a query value: the RFC 3986
/// unreserved set `[A-Za-z0-9-._~]` is kept verbatim, every other
/// byte of the key's UTF-8 form becomes `%XX` with UPPERCASE hex
/// (so space -> `%20`, `+` -> `%2B`, `/` -> `%2F`, `é` -> `%C3%A9`).
/// In particular a space is never emitted as `+`, and a literal `+`
/// never survives unencoded -- which is what makes
/// [`percent_decode_room_key`]'s `+`-means-space rule lossless on
/// keys this encoder produced.
fn percent_encode_room_key(key: &str) -> String {
    let mut encoded = String::with_capacity(key.len());
    for byte in key.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Percent-decode a query `key` value (the inverse of
/// [`percent_encode_room_key`], plus one deliberate concession to
/// hand-pasted `application/x-www-form-urlencoded` links):
///
/// * `%XX` with two hex digits (either case) decodes to that byte;
/// * `+` decodes to a space (form convention; our own encoder never
///   emits a bare `+` -- see [`percent_encode_room_key`]);
/// * a malformed `%` (not followed by two hex digits) is left
///   verbatim, as are the characters after it;
/// * the decoded bytes are read as UTF-8 lossily, so an invalid
///   sequence such as `%FF` yields U+FFFD rather than failing.
fn percent_decode_room_key(value: &str) -> String {
    fn hex_value(byte: u8) -> Option<u8> {
        (byte as char).to_digit(16).map(|digit| digit as u8)
    }
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'+' {
            decoded.push(b' ');
            index += 1;
        } else if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && hex_value(bytes[index + 1]).is_some()
            && hex_value(bytes[index + 2]).is_some()
        {
            let byte = hex_value(bytes[index + 1]).unwrap() * 16 + hex_value(bytes[index + 2]).unwrap();
            decoded.push(byte);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// The name of one `a=b` query segment: the part before the first
/// `=`, or the whole segment when there is no `=`.
fn room_key_query_name(segment: &str) -> &str {
    match segment.split_once('=') {
        Some((name, _value)) => name,
        None => segment,
    }
}

/// The path part of `path` (query/fragment already split off by the
/// caller) with the canonical room segment in place:
///
/// * If `path` already carries a `/rooms/{segment}` marker (the
///   [`ws_url_for_room`] `/v1/collab/rooms/...` shape or the
///   [`loopback_room_url`] `loopback://rooms/...` shape), a
///   non-blank `room` replaces that segment with
///   [`sanitize_room_id`]`(room)` -- the supplied room wins, exactly
///   as in [`ws_url_for_room`]; a blank `room` keeps the existing
///   segment verbatim; an empty existing segment is filled the
///   same canonical way.
/// * Otherwise the canonical URL is built with [`ws_url_for_room`]
///   when it accepts `path` as a base (origin-only bases, scheme
///   remapping, the blank-base localhost default); a base it
///   rejects (non-ws scheme, scheme-less string, ...) is kept
///   verbatim, so [`room_url_with_key`] stays total.
fn room_url_path_with_room(path: &str, room: &str) -> String {
    if path.is_empty() {
        // Blank base: ws_url_for_room's localhost default. It always
        // returns Some for a blank base; unwrap_or_default only
        // keeps this total without a panic path.
        return ws_url_for_room("", room).unwrap_or_default();
    }
    if let Some(marker) = path.find("/rooms/") {
        let segment_start = marker + "/rooms/".len();
        let segment_end = path[segment_start..]
            .find('/')
            .map(|offset| segment_start + offset)
            .unwrap_or(path.len());
        let existing = &path[segment_start..segment_end];
        if !existing.is_empty() && room.trim().is_empty() {
            return path.to_string();
        }
        let replacement = sanitize_room_id(room);
        if existing == replacement {
            return path.to_string();
        }
        let mut rebuilt = String::with_capacity(
            path.len() - (segment_end - segment_start) + replacement.len(),
        );
        rebuilt.push_str(&path[..segment_start]);
        rebuilt.push_str(&replacement);
        rebuilt.push_str(&path[segment_end..]);
        return rebuilt;
    }
    match ws_url_for_room(path, room) {
        Some(canonical) => canonical,
        None => path.to_string(),
    }
}

/// Room (invite) URL for `room` on `base_url`, carrying the invite
/// `key` as the `key` query param: the inverse of
/// [`parse_room_url`]. This is the invite-link layer only -- see the
/// section docs above for why the key still reaches the server via
/// the `hello` frame, never via this URL.
///
/// Rules:
///
/// * Blank `key` (after trimming): `base_url` trimmed, verbatim --
///   `room` is ignored and any query already on `base_url` (even an
///   old `key` param) is kept exactly as pasted.
/// * Non-blank `key` (trimmed, then percent-encoded -- see
///   [`percent_encode_room_key`] for the exact set): the room
///   segment of the result follows the actual wire formats
///   ([`ws_url_for_room`] / [`loopback_room_url`]) via
///   `room_url_path_with_room`: an existing `/rooms/{segment}` in
///   `base_url` is replaced by `sanitize_room_id(room)` when `room`
///   is non-blank (supplied room wins, as in [`ws_url_for_room`])
///   and kept verbatim when `room` is blank; a base with no room
///   segment is canonicalised by [`ws_url_for_room`] when possible
///   (blank base -> the `ws://localhost:8787` default, `http` ->
///   `ws` remapping, origin only), else kept verbatim.
/// * Query handling: other params on `base_url` are preserved
///   verbatim and in order; an existing `key` param (matched by the
///   exact, case-sensitive name `key` before the first `=`, with an
///   `=` optional) is *replaced* at its first position and any
///   duplicate `key` params are dropped; with no existing `key` the
///   param is appended last. A `#fragment` stays last, after the
///   query.
///
/// Total: never panics and never rejects -- pair with
/// [`is_valid_room_key`] at the app layer when a key must be
/// validated before building a link. Pure.
pub fn room_url_with_key(base_url: &str, room: &str, key: &str) -> String {
    let key = key.trim();
    if key.is_empty() {
        return base_url.trim().to_string();
    }
    let encoded = percent_encode_room_key(key);
    let base = base_url.trim();
    let (before_fragment, fragment) = match base.find('#') {
        Some(index) => (&base[..index], &base[index..]),
        None => (base, ""),
    };
    let (path, query) = match before_fragment.find('?') {
        Some(index) => (&before_fragment[..index], Some(&before_fragment[index + 1..])),
        None => (before_fragment, None),
    };
    let path = room_url_path_with_room(path, room);
    let mut params: Vec<String> = Vec::new();
    let mut inserted = false;
    if let Some(query) = query {
        if !query.is_empty() {
            for segment in query.split('&') {
                if room_key_query_name(segment) == "key" {
                    if !inserted {
                        params.push(format!("key={encoded}"));
                        inserted = true;
                    }
                    // Duplicate key params are dropped.
                } else {
                    params.push(segment.to_string());
                }
            }
        }
    }
    if !inserted {
        params.push(format!("key={encoded}"));
    }
    format!("{path}?{}{fragment}", params.join("&"))
}

/// Split a pasted room (invite) URL into `(base_without_key, key)`:
/// the inverse of [`room_url_with_key`] (see its docs and the
/// section docs for context). Pure.
///
/// Rules:
///
/// * The input is trimmed first. `None` when it carries no `://`
///   (no scheme delimiter -- a bare host/path is not a room URL),
///   or when the scheme before the first `://` is empty or holds
///   whitespace/control/`/`?`/`#` chars (mirroring
///   [`ws_url_for_room`]'s rejection of `://host`).
/// * The query is the part between the first `?` and any `#`
///   fragment (a `?` inside the fragment is not a query). The
///   first param named exactly `key` (case-sensitive, name before
///   the first `=`, `=` optional) supplies the key, decoded per
///   [`percent_decode_room_key`] (`+` -> space; malformed `%` left
///   verbatim; invalid UTF-8 lossy). No trimming/sanitising is
///   applied to the decoded key -- feed it through
///   [`CollabIdentity`] as usual.
/// * `base_without_key` is the trimmed URL with *every* `key` param
///   removed (other params, their order, and any `#fragment` are
///   preserved verbatim); when no params survive the `?` is dropped
///   too. With no `key` param at all the result is
///   `Some((trimmed_url_verbatim, String::new()))` -- an absent key
///   is not an error, so a keyless pasted URL round-trips.
pub fn parse_room_url(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    let (scheme, _rest) = url.split_once("://")?;
    if scheme.is_empty()
        || scheme
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '?' | '#'))
    {
        return None;
    }
    let (before_fragment, fragment) = match url.find('#') {
        Some(index) => (&url[..index], &url[index..]),
        None => (url, ""),
    };
    let (path, query) = match before_fragment.find('?') {
        Some(index) => (&before_fragment[..index], Some(&before_fragment[index + 1..])),
        None => (before_fragment, None),
    };
    let Some(query) = query else {
        // No query at all: no key param, so the URL is its own base.
        return Some((url.to_string(), String::new()));
    };
    let mut key: Option<String> = None;
    for segment in query.split('&') {
        if room_key_query_name(segment) == "key" && key.is_none() {
            let value = match segment.split_once('=') {
                Some((_name, value)) => value,
                None => "",
            };
            key = Some(percent_decode_room_key(value));
        }
    }
    let Some(key) = key else {
        // Query present but no key param: the URL is its own base.
        return Some((url.to_string(), String::new()));
    };
    let remaining: Vec<&str> = query
        .split('&')
        .filter(|segment| room_key_query_name(segment) != "key")
        .collect();
    let joined = remaining.join("&");
    let base_without_key = if joined.is_empty() {
        format!("{path}{fragment}")
    } else {
        format!("{path}?{joined}{fragment}")
    };
    Some((base_without_key, key))
}

/// Whether `key` is a usable room invite key for
/// [`room_url_with_key`]: after trimming surrounding whitespace it
/// must be non-empty, at most [`MAX_ROOM_KEY_CHARS`] `char`s (not
/// bytes), and contain no whitespace or control characters.
///
/// Bounds provenance: no server-side length limit is readable in
/// this crate -- the wire sanitiser [`sanitize_collab_key`] (used
/// for the `hello` frame) deliberately imposes *no* cap, since keys
/// are exact capabilities and truncating one would corrupt it. The
/// 128-char cap above is therefore a chosen, conservative bound
/// for this helper only (mirroring [`MAX_COLLAB_ID_CHARS`]); a
/// longer server-issued key would still pass through
/// [`CollabIdentity`] untouched, so callers must not treat this
/// validator as the server's rule. Non-ASCII keys are allowed
/// (percent-encoding handles their UTF-8 bytes). Pure.
pub fn is_valid_room_key(key: &str) -> bool {
    let key = key.trim();
    !key.is_empty()
        && key.chars().count() <= MAX_ROOM_KEY_CHARS
        && !key.chars().any(|c| c.is_whitespace() || c.is_control())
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

/// Draw the presence panel into `ui`: a heading, the "Your name"
/// field (T3118 / B3-2a — edits [`PresenceState::display_name`],
/// which the app persists to `Settings` after the render; applies
/// at the next connect), the server-URL field, the invite-key field,
/// the Connect/Disconnect toggle with a connection status label, the
/// recorded error text when there is one (in red), and the
/// participant list (avatar circle + name, with `" (you)"` for the
/// local user). Clicking the toggle applies
/// [`PresenceState::toggle_connect`]; editing the URL field applies
/// [`PresenceState::set_server_url`]; editing the invite-key field
/// writes [`PresenceState::invite_key`] directly (blank = keyless
/// join; a `?key=...` pasted onto the room URL is recovered at
/// connect time, see [`PresenceState::effective_invite_key`]).
pub fn show_presence_panel(ui: &mut Ui, state: &mut PresenceState) {
    ui.heading("Collaboration");

    // Display name field (T3118 / B3-2a): the name presented to
    // peers in the `hello` frame on the next connect (no live
    // rename-reconnect, matching the web pre-join field). The app
    // seeds this draft from Settings at startup, writes sanitized
    // edits back after the render, and `collab_connect` seeds the
    // self participant from the saved setting.
    ui.label("Your name");
    ui.add(
        TextEdit::singleline(&mut state.display_name)
            .hint_text("Your name")
            .desired_width(240.0),
    );
    ui.label(egui::RichText::new("Applies at your next connect").small());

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

    // Invite key field (T2450, D1): password-masked (egui renders
    // bullets, never the raw text; same widget as the API-key field
    // in `ai_settings`). Blank = keyless join, the previous
    // behaviour; alternatively a `?key=...` on the pasted room URL
    // is recovered at connect time (see `effective_invite_key`).
    ui.label("Invite key");
    ui.add(
        TextEdit::singleline(&mut state.invite_key)
            .password(true)
            .hint_text("Room invite key (blank for keyless rooms)")
            .desired_width(240.0),
    );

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
        .id(egui::Id::new("openeditor.collaboration-presence"))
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

    // -- display names (T1908): sanitize / validate tables ---------------

    #[test]
    fn sanitize_display_name_table() {
        assert_eq!(UNKNOWN_DISPLAY_NAME, "Unknown");
        assert_eq!(MAX_DISPLAY_NAME_CHARS, 32);
        let long_a = "a".repeat(40);
        let long_e = "é".repeat(40);
        let long_emoji = "😀".repeat(40);
        // 31 chars + space + word: collapsing gives 33 chars, taking
        // 32 leaves a trailing space that is trimmed away.
        let boundary_tail_space = format!("{} B", "a".repeat(31));
        let cases: Vec<(&str, String)> = vec![
            ("", UNKNOWN_DISPLAY_NAME.to_string()),
            ("   ", UNKNOWN_DISPLAY_NAME.to_string()),
            (" \t\n\r ", UNKNOWN_DISPLAY_NAME.to_string()),
            ("\u{0000}\u{0007}\u{001b}", UNKNOWN_DISPLAY_NAME.to_string()),
            ("  Ada  ", "Ada".to_string()),
            ("Ada   Lovelace", "Ada Lovelace".to_string()),
            ("Ada\t\n  Lovelace", "Ada Lovelace".to_string()),
            ("Ad\u{0001}a Lovelace", "Ada Lovelace".to_string()),
            ("  \u{0000}  Grace \u{0007} Hopper  ", "Grace Hopper".to_string()),
            ("Élise   Dupont", "Élise Dupont".to_string()),
            ("😀 😀", "😀 😀".to_string()),
            (long_a.as_str(), "a".repeat(32)),
            (long_e.as_str(), "é".repeat(32)),
            (long_emoji.as_str(), "😀".repeat(32)),
            (boundary_tail_space.as_str(), "a".repeat(31)),
        ];
        for (input, expected) in &cases {
            let sanitized = sanitize_display_name(input);
            assert_eq!(sanitized, *expected, "sanitize_display_name({input:?})");
            assert!(
                sanitized.chars().count() <= MAX_DISPLAY_NAME_CHARS,
                "sanitize_display_name({input:?}) exceeds the char cap"
            );
            assert_eq!(
                sanitize_display_name(&sanitized),
                sanitized,
                "sanitize_display_name({input:?}) is not idempotent"
            );
        }
        // Multi-byte truncation is by char, not byte: 32 emoji, no
        // split boundary, no panic.
        assert_eq!(sanitize_display_name(&long_emoji).chars().count(), 32);
        assert_eq!(sanitize_display_name(&long_emoji).len(), 32 * 4);
    }

    #[test]
    fn is_valid_display_name_table() {
        assert_eq!(MAX_VALID_DISPLAY_NAME_CHARS, 128);
        // Heavy padding counts toward the 128-char bound (counted
        // on the name as given, before trimming).
        let padded = format!("{}Ada{}", " ".repeat(70), " ".repeat(70));
        let cases: Vec<(String, bool)> = vec![
            (String::new(), false),
            ("   ".to_string(), false),
            (" \t\n ".to_string(), false),
            ("Ada".to_string(), true),
            ("  Ada Lovelace  ".to_string(), true),
            // The fallback literal itself is a valid user-supplied
            // name: valid != "sanitized differs from the fallback".
            (UNKNOWN_DISPLAY_NAME.to_string(), true),
            // Repeated internal spaces are allowed here; they
            // collapse under sanitize_display_name.
            ("Ada   Lovelace".to_string(), true),
            ("a".repeat(128), true),
            ("a".repeat(129), false),
            // The bound is in chars, not bytes.
            ("é".repeat(128), true),
            ("é".repeat(129), false),
            (padded, false),
            // Any control char (incl. tab/newline) is rejected,
            // even though sanitize_display_name would clean it.
            ("Ada\u{0001}".to_string(), false),
            ("Ada\tLovelace".to_string(), false),
            ("\nAda".to_string(), false),
            ("\u{0000}".to_string(), false),
        ];
        for (input, expected) in &cases {
            assert_eq!(
                is_valid_display_name(input),
                *expected,
                "is_valid_display_name({input:?})"
            );
        }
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
        assert!(!state.connected, "configuring a URL does not by itself connect");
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
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                paint_avatar(ui.painter(), Pos2::new(20.0, 20.0), 14.0, &ada);
                paint_avatar_initials(
                    ui.painter(),
                    Pos2::new(60.0, 20.0),
                    14.0,
                    &blank.initials(),
                    blank.color32(),
                );
                // Degenerate radii paint nothing and must not panic.
                paint_avatar(ui.painter(), Pos2::new(20.0, 60.0), 0.0, &ada);
                paint_avatar(ui.painter(), Pos2::new(20.0, 60.0), -3.0, &ada);
                paint_avatar(ui.painter(), Pos2::new(20.0, 60.0), f32::NAN, &ada);
                show_avatar(ui, &ada);
                show_avatar(ui, &blank);
            });
        });
    }

    #[test]
    fn display_name_draft_is_panel_only_and_seeded_empty() {
        // T3118 (B3-2a): the panel's name draft is not part of the
        // serialized state, defaults empty, and renders without
        // changing state when untouched.
        let mut state = PresenceState::default();
        assert_eq!(state.display_name, "");
        let mut named = PresenceState::default();
        named.display_name = "Ada Lovelace".to_string();
        assert!(
            format!("{named:?}").contains("display_name"),
            "Debug shows the non-secret name draft"
        );
        let json = serde_json::to_string(&named).expect("presence state serializes");
        assert!(
            !json.contains("display_name") && !json.contains("Ada Lovelace"),
            "name draft is skipped: {json}"
        );
        let back: PresenceState =
            serde_json::from_str(&json).expect("presence state round-trips");
        assert_eq!(back.display_name, "", "skipped field deserializes empty");

        let ctx = Context::default();
        let before = named.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_presence_panel(ui, &mut named);
            });
        });
        assert_eq!(named, before, "rendering without edits keeps the draft");
    }

    #[test]
    fn panel_renders_without_click_and_leaves_state_unchanged() {
        let ctx = Context::default();
        let mut state = PresenceState::with_server_url(Some("https://collab.example.test"));
        state.add_participant(Participant::with_default_color("Ada Lovelace", true));
        state.add_participant(participant("Grace Hopper", "#30a46c", false));
        let before = state.clone();

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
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
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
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
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            show_presence_window(ctx, &mut open, &mut state);
        });
        assert!(!open, "closed window must stay closed");

        let mut open = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            show_presence_window(ctx, &mut open, &mut state);
        });
        assert!(open, "rendering without a close click keeps the window open");
        assert_eq!(state, PresenceState::default());
    }

    // -- transport seam (T718) ---------------------------------------------------

    fn presence(name: &str, color: &str, playhead_sec: f64) -> PresenceUpdate {
        PresenceUpdate::new(name, color, playhead_sec)
    }

    fn joined(name: &str, color: &str) -> CollabEvent {
        CollabEvent::ParticipantJoined(Participant::new(name, color, false))
    }

    #[test]
    fn presence_update_sanitizer_normalizes_dirty_values() {
        let blank = PresenceUpdate::new("  \n\t ", "not-a-color", f64::NAN);
        assert_eq!(blank.name, "Unknown");
        assert_eq!(blank.color.as_str(), default_color_for_name("Unknown"));
        assert_eq!(blank.playhead_sec, 0.0);

        // Control characters are dropped, whitespace trimmed, a
        // valid colour is normalized to lowercase `#rrggbb`, and a
        // negative playhead clamps to zero.
        let dirty = PresenceUpdate::new("  Ada\u{0001} Lovelace  ", "#E5484D", -3.0);
        assert_eq!(dirty.name, "Ada Lovelace");
        assert_eq!(dirty.color, "#e5484d");
        assert_eq!(dirty.playhead_sec, 0.0);

        assert_eq!(
            PresenceUpdate::new("Ada", "#3e63dd", f64::INFINITY).playhead_sec,
            0.0
        );
        assert_eq!(
            PresenceUpdate::new("Ada", "#3e63dd", 12.25).playhead_sec,
            12.25
        );
        // Short/invalid hex falls back to the name's palette colour.
        assert_eq!(
            PresenceUpdate::new("Grace Hopper", "#fff", 1.0).color.as_str(),
            default_color_for_name("Grace Hopper")
        );
        // Over-long names truncate by char count, not bytes.
        let truncated = PresenceUpdate::new("a".repeat(100), "#000000", 0.0);
        assert_eq!(truncated.name.chars().count(), MAX_PRESENCE_NAME_CHARS);

        // A dirty struct literal sanitizes the same way, in place
        // or as a clean copy.
        let mut literal = PresenceUpdate {
            name: "  Grace  ".to_string(),
            color: "junk".to_string(),
            playhead_sec: -1.0,
            selection: Vec::new(),
            sequence_id: None,
        };
        assert_eq!(literal.sanitized().name, "Grace");
        literal.sanitize();
        assert_eq!(literal.name, "Grace");
        assert_eq!(literal.color.as_str(), default_color_for_name("Grace"));
        assert_eq!(literal.playhead_sec, 0.0);
        assert_eq!(
            PresenceUpdate::new("Ada Lovelace", "#e5484d", 2.0).to_participant(false),
            participant("Ada Lovelace", "#e5484d", false)
        );
    }

    #[test]
    fn presence_from_state_builder_table() {
        // No selection / no sequence: identical to `new`.
        assert_eq!(
            presence_from_state("Ada", "#e5484d", 0.0, Vec::new(), None),
            PresenceUpdate::new("Ada", "#e5484d", 0.0)
        );

        // Resolved ids + sequence ride verbatim (sanitized).
        let built = presence_from_state(
            "Ada Lovelace",
            "#E5484D",
            12.5,
            vec!["clip-1".to_string(), "clip-2".to_string()],
            Some("seq-9".to_string()),
        );
        assert_eq!(
            built,
            PresenceUpdate {
                name: "Ada Lovelace".to_string(),
                color: "#e5484d".to_string(),
                playhead_sec: 12.5,
                selection: vec!["clip-1".to_string(), "clip-2".to_string()],
                sequence_id: Some("seq-9".to_string()),
            }
        );
        // The chained builders land on the same value.
        assert_eq!(
            PresenceUpdate::new("Ada Lovelace", "#e5484d", 12.5)
                .with_selection(vec!["clip-1".to_string(), "clip-2".to_string()])
                .with_sequence_id(Some("seq-9".to_string())),
            built
        );

        // Dirty ids: controls dropped, trimmed, blanks and
        // duplicates dropped (first wins), over-long truncated;
        // a blank sequence becomes `None`; NaN playhead -> 0.0.
        let dirty = presence_from_state(
            "  Ada\u{0001}  ",
            "junk",
            f64::NAN,
            vec![
                "  clip-1\u{0001} ".to_string(),
                "clip-1".to_string(),
                String::new(),
                "   ".to_string(),
                "x".repeat(200),
            ],
            Some("  \u{0001} ".to_string()),
        );
        assert_eq!(dirty.name, "Ada");
        assert_eq!(dirty.playhead_sec, 0.0);
        assert_eq!(
            dirty.selection,
            vec!["clip-1".to_string(), "x".repeat(MAX_PRESENCE_ID_CHARS)]
        );
        assert_eq!(dirty.sequence_id, None);

        // Over-long sequence truncates to the cap.
        let long_seq = presence_from_state(
            "Ada",
            "#e5484d",
            0.0,
            Vec::new(),
            Some("s".repeat(200)),
        );
        assert_eq!(
            long_seq.sequence_id,
            Some("s".repeat(MAX_PRESENCE_ID_CHARS))
        );

        // The selection cap mirrors the server's 200.
        let many: Vec<String> = (0..250).map(|i| format!("clip-{i}")).collect();
        let capped = presence_from_state("Ada", "#e5484d", 0.0, many, None);
        assert_eq!(capped.selection.len(), MAX_PRESENCE_SELECTION_IDS);
        assert_eq!(capped.selection.first().map(String::as_str), Some("clip-0"));
        assert_eq!(capped.selection.last().map(String::as_str), Some("clip-199"));

        // The free sanitisers agree with the builder.
        assert_eq!(
            sanitize_presence_selection(&[" a ".to_string(), "a".to_string()]),
            vec!["a".to_string()]
        );
        assert_eq!(sanitize_presence_sequence_id(None), None);
        assert_eq!(sanitize_presence_sequence_id(Some("  ")), None);
        assert_eq!(
            sanitize_presence_sequence_id(Some(" seq-1 ")),
            Some("seq-1".to_string())
        );
    }

    #[test]
    fn presence_selection_wire_round_trip_and_old_frame_compat() {
        let with = presence_from_state(
            "Ada Lovelace",
            "#e5484d",
            12.5,
            vec!["clip-1".to_string(), "clip-2".to_string()],
            Some("seq-9".to_string()),
        );

        // Outbound: the frame carries the real selection/sequence.
        let frame = presence_frame(&with, "c-abc");
        let frame_json: Value = serde_json::from_str(&frame).expect("presence frame is JSON");
        assert_eq!(
            frame_json["presence"]["selection"],
            serde_json::json!(["clip-1", "clip-2"])
        );
        assert_eq!(frame_json["presence"]["sequenceId"], serde_json::json!("seq-9"));

        // Inbound: the same values in a `peers` frame parse onto
        // the peer and back to the identical presence update.
        let peers_frame = r##"{"type":"peers","peers":[{"clientId":"c-ada","user":{"name":"Ada Lovelace","color":"#e5484d"},"presence":{"playhead":12.5,"selection":["clip-1","clip-2"],"sequenceId":"seq-9"}}]}"##;
        match parse_wire_message(peers_frame) {
            CollabWireEvent::Peers { peers } => {
                assert_eq!(peers.len(), 1);
                assert_eq!(peers[0].to_presence_update(), with);
            }
            other => panic!("expected Peers, got {other:?}"),
        }

        // Rust serde round-trip: with values, both keys present.
        let with_json = serde_json::to_string(&with).expect("serialize");
        assert!(with_json.contains("\"selection\":[\"clip-1\",\"clip-2\"]"), "{with_json}");
        assert!(with_json.contains("\"sequenceId\":\"seq-9\""), "{with_json}");
        assert_eq!(serde_json::from_str::<PresenceUpdate>(&with_json).unwrap(), with);

        // Absent stays absent: an empty presence serializes to
        // the pre-selection shape and parses back to itself.
        let bare = PresenceUpdate::new("Ada", "#e5484d", 1.5);
        let bare_json = serde_json::to_string(&bare).expect("serialize");
        assert!(!bare_json.contains("selection"), "{bare_json}");
        assert!(!bare_json.contains("sequenceId"), "{bare_json}");
        assert!(!bare_json.contains("sequence_id"), "{bare_json}");
        assert_eq!(serde_json::from_str::<PresenceUpdate>(&bare_json).unwrap(), bare);

        // Old-frame compatibility (Rust serde): no selection /
        // sequence keys -> empty/`None`; the snake_case alias for
        // the sequence also parses.
        let old: PresenceUpdate =
            serde_json::from_str(r##"{"name":"Ada","color":"#e5484d","playhead_sec":2.5}"##)
                .expect("old shape parses");
        let expected_old = PresenceUpdate::new("Ada", "#e5484d", 2.5);
        assert_eq!(old, expected_old);
        let alias: PresenceUpdate = serde_json::from_str(
            r##"{"name":"Ada","color":"#e5484d","playhead_sec":2.5,"selection":["clip-1"],"sequence_id":"seq-1"}"##,
        )
        .expect("alias shape parses");
        assert_eq!(alias.selection, vec!["clip-1".to_string()]);
        assert_eq!(alias.sequence_id.as_deref(), Some("seq-1"));
        let old_peer: WirePeer = serde_json::from_str(
            r##"{"client_id":"c-ada","name":"Ada","color":"#e5484d","playhead_sec":1.0}"##,
        )
        .expect("old peer shape parses");
        assert_eq!(old_peer, WirePeer::new("c-ada", "Ada", "#e5484d", 1.0));

        // Old-frame compatibility (wire): a peer whose presence
        // has no selection/sequence keys parses empty/`None`.
        let old_frame = r##"{"type":"peers","peers":[{"clientId":"c-old","user":{"name":"Old Peer","color":"#30a46c"},"presence":{"playhead":3.0}}]}"##;
        match parse_wire_message(old_frame) {
            CollabWireEvent::Peers { peers } => {
                assert_eq!(peers, vec![wire_peer("c-old", "Old Peer", "#30a46c", 3.0)]);
                assert!(peers[0].selection.is_empty());
                assert_eq!(peers[0].sequence_id, None);
            }
            other => panic!("expected Peers, got {other:?}"),
        }

        // Malformed selection/sequence values are tolerated entry
        // by entry (non-array -> empty, non-string entries
        // skipped, non-string sequence -> `None`), never fatal.
        let weird = r##"{"type":"peers","peers":[{"clientId":"c-w","user":{"name":"W","color":"#000000"},"presence":{"playhead":0.5,"selection":"clip-1","sequenceId":42}},{"clientId":"c-m","user":{"name":"M","color":"#000000"},"presence":{"playhead":0.5,"selection":[7,"clip-9",null],"sequenceId":"seq-2"}}]}"##;
        match parse_wire_message(weird) {
            CollabWireEvent::Peers { peers } => {
                assert_eq!(peers.len(), 2);
                assert!(peers[0].selection.is_empty());
                assert_eq!(peers[0].sequence_id, None);
                assert_eq!(peers[1].selection, vec!["clip-9".to_string()]);
                assert_eq!(peers[1].sequence_id.as_deref(), Some("seq-2"));
            }
            other => panic!("expected Peers, got {other:?}"),
        }
    }

    #[test]
    fn loopback_pair_join_presence_and_leave() {
        let url = "loopback://t718-pair-join-leave";
        let (mut a, mut b) = loopback_pair(url);
        assert!(!a.is_connected() && !b.is_connected());
        assert_eq!(a.poll_events(), Vec::<CollabEvent>::new());

        // Sending before connecting goes nowhere.
        a.send_presence(&presence("Ada Lovelace", "#e5484d", 1.5));
        assert_eq!(a.connect(url), Ok(()));
        assert_eq!(b.connect(url), Ok(()));
        assert!(a.is_connected() && b.is_connected());
        assert_ne!(a.endpoint_id(), b.endpoint_id());
        assert_eq!(b.poll_events(), vec![], "pre-connect send was dropped");

        // First presence: ParticipantJoined, then PresenceUpdated
        // (colour normalized -- `#E5484D` -> `#e5484d`).
        a.send_presence(&presence("Ada Lovelace", "#E5484D", 1.5));
        assert_eq!(
            b.poll_events(),
            vec![
                joined("Ada Lovelace", "#e5484d"),
                CollabEvent::PresenceUpdated(presence("Ada Lovelace", "#e5484d", 1.5)),
            ]
        );
        assert_eq!(b.poll_events(), vec![], "queue drained by poll");
        assert_eq!(a.poll_events(), vec![], "no self-echo");

        // Later presence: PresenceUpdated only.
        a.send_presence(&presence("Ada Lovelace", "#30a46c", 2.5));
        assert_eq!(
            b.poll_events(),
            vec![CollabEvent::PresenceUpdated(presence(
                "Ada Lovelace",
                "#30a46c",
                2.5
            ))]
        );

        // Rename: Left(old) precedes Joined(new) + PresenceUpdated.
        a.send_presence(&presence("Ada Byron", "#30a46c", 3.0));
        assert_eq!(
            b.poll_events(),
            vec![
                CollabEvent::ParticipantLeft("Ada Lovelace".to_string()),
                joined("Ada Byron", "#30a46c"),
                CollabEvent::PresenceUpdated(presence("Ada Byron", "#30a46c", 3.0)),
            ]
        );

        // Disconnect synthesizes ParticipantLeft to peers.
        a.disconnect();
        assert!(!a.is_connected());
        assert_eq!(
            b.poll_events(),
            vec![CollabEvent::ParticipantLeft("Ada Byron".to_string())]
        );
        assert_eq!(b.poll_events(), vec![]);
        b.disconnect();
    }

    #[test]
    fn loopback_disconnect_cleanup_and_reconnect() {
        let url = "loopback://t718-disconnect-cleanup";
        let (mut a, mut b) = LoopbackTransport::loopback_pair(url);
        assert_eq!(a.connect(url), Ok(()));
        assert_eq!(b.connect(url), Ok(()));
        let first_endpoint = a.endpoint_id();
        assert!(first_endpoint.is_some());

        a.send_presence(&presence("Ada Lovelace", "#e5484d", 1.0));
        let _ = b.poll_events();

        a.disconnect();
        assert_eq!(a.endpoint_id(), None);
        assert_eq!(
            b.poll_events(),
            vec![CollabEvent::ParticipantLeft("Ada Lovelace".to_string())]
        );
        // Cleanup is complete: no duplicate leave on a repeated
        // disconnect/poll.
        a.disconnect();
        assert_eq!(b.poll_events(), vec![]);

        // Reconnecting registers a fresh endpoint; peers see a
        // fresh join on the next presence.
        assert_eq!(a.connect(url), Ok(()));
        assert_ne!(a.endpoint_id(), first_endpoint);
        a.send_presence(&presence("Ada Lovelace", "#e5484d", 2.0));
        assert_eq!(
            b.poll_events(),
            vec![
                joined("Ada Lovelace", "#e5484d"),
                CollabEvent::PresenceUpdated(presence("Ada Lovelace", "#e5484d", 2.0)),
            ]
        );

        // Re-connecting to the same URL while connected is a no-op.
        let endpoint = a.endpoint_id();
        assert_eq!(a.connect(url), Ok(()));
        assert_eq!(a.endpoint_id(), endpoint);
        assert_eq!(b.poll_events(), vec![]);

        // A blank URL never connects (and does not disturb a live
        // connection's registration check above -- a was connected).
        let (mut c, _peer) = loopback_pair("loopback://t718-blank-url");
        assert_eq!(c.connect("   "), Err(CollabError::NotConfigured));
        assert!(!c.is_connected());

        a.disconnect();
        b.disconnect();
    }

    #[test]
    fn loopback_drop_unregisters_and_notifies_peers() {
        let url = "loopback://t718-drop-cleanup";
        let (mut survivor, mut ghost) = loopback_pair(url);
        assert_eq!(survivor.connect(url), Ok(()));
        assert_eq!(ghost.connect(url), Ok(()));
        ghost.send_presence(&presence("Ghost Peer", "#8e4ec6", 0.5));
        let _ = survivor.poll_events(); // survivor now knows the ghost

        drop(ghost);
        assert_eq!(
            survivor.poll_events(),
            vec![CollabEvent::ParticipantLeft("Ghost Peer".to_string())]
        );
        survivor.disconnect();
    }

    #[test]
    fn loopback_late_joiner_snapshot_and_room_isolation() {
        let url = "loopback://t718-late-joiner";
        let (mut early, mut late) = loopback_pair(url);
        assert_eq!(early.connect(url), Ok(()));
        // Even a dirty struct literal is sanitized on send.
        early.send_presence(&PresenceUpdate {
            name: "  Ada Lovelace  ".to_string(),
            color: "#E5484D".to_string(),
            playhead_sec: 4.25,
            selection: Vec::new(),
            sequence_id: None,
        });

        // A late joiner gets the snapshot: Joined + last PresenceUpdated.
        assert_eq!(late.connect(url), Ok(()));
        assert_eq!(
            late.poll_events(),
            vec![
                joined("Ada Lovelace", "#e5484d"),
                CollabEvent::PresenceUpdated(presence("Ada Lovelace", "#e5484d", 4.25)),
            ]
        );

        // An independently constructed transport connecting to the
        // same URL joins the same room via the registry.
        let mut independent = LoopbackTransport::new();
        assert_eq!(independent.connect(url), Ok(()));
        assert_eq!(
            independent.poll_events(),
            vec![
                joined("Ada Lovelace", "#e5484d"),
                CollabEvent::PresenceUpdated(presence("Ada Lovelace", "#e5484d", 4.25)),
            ]
        );

        // A different URL is a different room: no cross-talk.
        let (mut other_a, mut other_b) = loopback_pair("loopback://t718-other-room");
        assert_eq!(other_a.connect("loopback://t718-other-room"), Ok(()));
        assert_eq!(other_b.connect("loopback://t718-other-room"), Ok(()));
        other_a.send_presence(&presence("Other Room Peer", "#12a594", 1.0));
        assert_eq!(
            other_b.poll_events(),
            vec![
                joined("Other Room Peer", "#12a594"),
                CollabEvent::PresenceUpdated(presence("Other Room Peer", "#12a594", 1.0)),
            ]
        );
        assert_eq!(early.poll_events(), vec![], "rooms are isolated");
        assert_eq!(late.poll_events(), vec![]);

        early.disconnect();
        late.disconnect();
        independent.disconnect();
        other_a.disconnect();
        other_b.disconnect();
    }

    #[test]
    fn websocket_stub_connect_fails_honestly() {
        // T922 P1 split: `WebSocketTransport` is now the real
        // blocking transport, so the honest-stub contract formerly
        // pinned on it is pinned on `WebSocketStub` (itself, no
        // longer a type alias) instead. Assertions unchanged.
        let mut ws = WebSocketStub::new();
        assert!(!ws.is_connected());
        assert_eq!(
            ws.connect("wss://collab.example.test"),
            Err(CollabError::NotConfigured)
        );
        assert!(!ws.is_connected(), "stub must never claim connected");
        assert_eq!(
            ws.attempted_url(),
            Some("wss://collab.example.test"),
            "the attempt is remembered for diagnostics"
        );
        assert_eq!(ws.poll_events(), vec![]);
        ws.send_presence(&presence("Ada Lovelace", "#e5484d", 1.0));
        assert_eq!(ws.poll_events(), vec![], "presence goes nowhere");
        ws.disconnect();
        assert_eq!(ws.attempted_url(), None);
        assert_eq!(ws.connect("   "), Err(CollabError::NotConfigured));
        assert_eq!(
            CollabError::NotConfigured.message(),
            CLOUD_NOT_CONFIGURED,
            "stub error keeps the existing cloud-not-configured text"
        );

        // Fresh stubs construct identically from `new()`/`default()`.
        let mut stub = WebSocketStub::new();
        assert_eq!(
            stub.connect("https://collab.example.test"),
            Err(CollabError::NotConfigured)
        );
        assert!(!stub.is_connected());
    }

    // -- real WebSocketTransport (T922 P1): loopback ws server -------------
    //
    // The server side is `tungstenite::accept` on a `TcpListener`
    // bound to 127.0.0.1:0 in a spawned thread -- loopback only, no
    // external network, and every wait is bounded by a 5s deadline.

    fn ws_test_deadline() -> std::time::Instant {
        std::time::Instant::now() + std::time::Duration::from_secs(5)
    }

    /// Poll `transport` until `ready` accepts the accumulated events
    /// or the deadline passes; returns everything drained.
    fn ws_poll_until<F>(transport: &mut WebSocketTransport, ready: F) -> Vec<CollabEvent>
    where
        F: Fn(&[CollabEvent]) -> bool,
    {
        let deadline = ws_test_deadline();
        let mut events = Vec::new();
        loop {
            events.extend(transport.poll_events());
            if ready(&events) || std::time::Instant::now() >= deadline {
                return events;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Read the next text/binary-as-utf8 frame from a test server
    /// socket, skipping would-block ticks, or `None` at the deadline
    /// / on a socket error.
    fn ws_server_read_text(
        socket: &mut tungstenite::WebSocket<std::net::TcpStream>,
        deadline: std::time::Instant,
    ) -> Option<String> {
        loop {
            match socket.read() {
                Ok(tungstenite::Message::Text(text)) => return Some(text),
                Ok(tungstenite::Message::Binary(bytes)) => {
                    if let Ok(text) = String::from_utf8(bytes) {
                        return Some(text);
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    if super::ws_err_is_would_block(&error)
                        && std::time::Instant::now() < deadline
                    {
                        continue;
                    }
                    return None;
                }
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
        }
    }

    /// Bind a loopback listener and spawn a one-connection test
    /// server running `script` against the accepted socket.
    /// Returns the ephemeral port and the server thread handle.
    fn spawn_ws_test_server<F>(script: F) -> (u16, std::thread::JoinHandle<()>)
    where
        F: FnOnce(&mut tungstenite::WebSocket<std::net::TcpStream>) + Send + 'static,
    {
        let listener =
            std::net::TcpListener::bind(("127.0.0.1", 0)).expect("loopback listener binds");
        let port = listener.local_addr().expect("listener has an addr").port();
        let handle = std::thread::spawn(move || {
            let Some(stream) = listener.incoming().next() else {
                return;
            };
            let Ok(stream) = stream else {
                return;
            };
            // Generous timeout for the handshake, then a short poll
            // tick for the script's reads.
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let Ok(mut socket) = tungstenite::accept(stream) else {
                return;
            };
            let _ = socket
                .get_mut()
                .set_read_timeout(Some(std::time::Duration::from_millis(200)));
            script(&mut socket);
        });
        (port, handle)
    }

    #[test]
    fn websocket_transport_hello_welcome_peers_presence_and_close() {
        let (hello_tx, hello_rx) = std::sync::mpsc::channel::<String>();
        let (frames_tx, frames_rx) = std::sync::mpsc::channel::<String>();
        let (close_tx, close_rx) = std::sync::mpsc::channel::<Option<u16>>();
        let (port, server) = spawn_ws_test_server(move |socket| {
            let Some(hello) = ws_server_read_text(socket, ws_test_deadline()) else {
                return;
            };
            let _ = hello_tx.send(hello);
            // welcome lists Grace AND ourselves: the transport must
            // filter its own clientId out of the diff (no self-echo).
            let welcome = r##"{"type":"welcome","clientId":"c-native","role":"editor","seq":7,"peers":[{"clientId":"c-web","user":{"id":"u-web","name":"Grace Hopper","color":"#30a46c"},"role":"editor","presence":{"playhead":3.5,"selection":[],"sequenceId":null}},{"clientId":"c-native","user":{"id":"u-me","name":"Ada Lovelace","color":"#e5484d"},"role":"editor","presence":{"playhead":0.0,"selection":[],"sequenceId":null}}]}"##;
            if socket
                .send(tungstenite::Message::Text(welcome.to_string()))
                .is_err()
            {
                return;
            }
            // Garbage and a phase-2 frame must be dropped silently
            // -- no events, and the following peers frame still works.
            let _ = socket.send(tungstenite::Message::Text("not json {{{".to_string()));
            let _ = socket.send(tungstenite::Message::Text(
                r#"{"type":"op","seq":8}"#.to_string(),
            ));
            let peers = r##"{"type":"peers","peers":[{"clientId":"c-web","user":{"id":"u-web","name":"Grace Hopper","color":"#30a46c"},"role":"editor","presence":{"playhead":9.0,"selection":[],"sequenceId":null}}]}"##;
            if socket
                .send(tungstenite::Message::Text(peers.to_string()))
                .is_err()
            {
                return;
            }
            // Forward client frames until it disconnects.
            let deadline = ws_test_deadline();
            while std::time::Instant::now() < deadline {
                match socket.read() {
                    Ok(tungstenite::Message::Text(text)) => {
                        if frames_tx.send(text).is_err() {
                            return;
                        }
                    }
                    Ok(tungstenite::Message::Close(frame)) => {
                        let code = frame.map(|frame| u16::from(frame.code));
                        let _ = close_tx.send(code);
                        return;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if super::ws_err_is_would_block(&error) {
                            continue;
                        }
                        return;
                    }
                }
            }
        });

        let identity = CollabIdentity::new("c-native", "test-invite-key", "Ada Lovelace", "#e5484d");
        let mut transport = WebSocketTransport::new().with_identity(identity.clone());
        let url = format!(
            "ws://127.0.0.1:{port}/v1/collab/rooms/r_0123456789abcdef0123456789abcdef/ws"
        );
        assert_eq!(transport.connect(&url), Ok(()));
        assert_eq!(transport.attempted_url(), Some(url.as_str()));
        // Sent before `welcome`: the worker must hold it and flush
        // exactly one presence frame after joining.
        transport.send_presence(&presence("Ada Lovelace", "#e5484d", 12.5));

        let events = ws_poll_until(&mut transport, |events| {
            events.iter().any(|event| {
                matches!(event, CollabEvent::PresenceUpdated(p) if p.playhead_sec == 9.0)
            })
        });
        assert_eq!(
            events,
            vec![
                joined("Grace Hopper", "#30a46c"),
                CollabEvent::PresenceUpdated(presence("Grace Hopper", "#30a46c", 3.5)),
                CollabEvent::PresenceUpdated(presence("Grace Hopper", "#30a46c", 9.0)),
            ],
            "welcome join + peers move; self filtered, garbage dropped"
        );
        assert!(transport.is_connected(), "live after welcome");

        // Hello was frame #1, with the identity fields (key in the
        // body only) and a null lastSeq on first connect.
        let hello = hello_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("server received hello");
        let hello_json: serde_json::Value =
            serde_json::from_str(&hello).expect("hello is JSON");
        assert_eq!(hello_json["type"].as_str(), Some("hello"));
        assert_eq!(hello_json["clientId"].as_str(), Some("c-native"));
        assert_eq!(hello_json["name"].as_str(), Some("Ada Lovelace"));
        assert_eq!(hello_json["color"].as_str(), Some("#e5484d"));
        assert_eq!(hello_json["key"].as_str(), Some("test-invite-key"));
        assert!(hello_json["lastSeq"].is_null(), "first connect: lastSeq null");
        assert_eq!(hello, hello_frame(&identity), "exact web hello shape");

        // The queued presence arrived with the exact web shape.
        let frame = frames_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("server received presence");
        let frame_json: serde_json::Value =
            serde_json::from_str(&frame).expect("presence is JSON");
        assert_eq!(frame_json["type"].as_str(), Some("presence"));
        assert_eq!(frame_json["presence"]["playhead"].as_f64(), Some(12.5));
        assert_eq!(
            frame_json["presence"]["selection"].as_array().map(Vec::len),
            Some(0)
        );
        assert!(frame_json["presence"]["sequenceId"].is_null());
        assert_eq!(
            frame,
            presence_frame(&presence("Ada Lovelace", "#e5484d", 12.5), "c-native"),
            "exact web presence shape (no clientId on the wire)"
        );

        // Local disconnect = close 1000, transport fully stopped.
        transport.disconnect();
        assert!(!transport.is_connected());
        assert_eq!(transport.attempted_url(), None);
        assert_eq!(transport.poll_events(), vec![]);
        let close_code = close_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("server observed the close frame");
        assert_eq!(close_code, Some(1000), "close 1000 \"left\" on disconnect");
        let _ = server.join();
    }

    #[test]
    fn websocket_transport_default_identity_hello_is_anon_unknown() {
        let (hello_tx, hello_rx) = std::sync::mpsc::channel::<String>();
        let (port, server) = spawn_ws_test_server(move |socket| {
            let Some(hello) = ws_server_read_text(socket, ws_test_deadline()) else {
                return;
            };
            let _ = hello_tx.send(hello);
            // Drain until the client disconnects (or the deadline).
            let deadline = ws_test_deadline();
            while std::time::Instant::now() < deadline {
                match socket.read() {
                    Ok(tungstenite::Message::Close(_)) => return,
                    Ok(_) => {}
                    Err(error) => {
                        if super::ws_err_is_would_block(&error) {
                            continue;
                        }
                        return;
                    }
                }
            }
        });

        // No with_identity: the hello must be the anonymous default.
        let mut transport = WebSocketTransport::new();
        assert_eq!(transport.identity(), None);
        let url = format!("ws://127.0.0.1:{port}/v1/collab/rooms/r_0123/ws");
        assert_eq!(transport.connect(&url), Ok(()));
        let hello = hello_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("server received hello");
        assert_eq!(hello, hello_frame(&CollabIdentity::default()));
        let hello_json: serde_json::Value =
            serde_json::from_str(&hello).expect("hello is JSON");
        assert_eq!(hello_json["clientId"].as_str(), Some("anon"));
        assert_eq!(hello_json["name"].as_str(), Some("Unknown"));

        transport.disconnect();
        let _ = server.join();
    }

    #[test]
    fn websocket_transport_close_4403_maps_to_error_event() {
        let (port, server) = spawn_ws_test_server(|socket| {
            // Consume the hello, then reject like a bad invite key:
            // close 4403 "forbidden" (design §5.5).
            if ws_server_read_text(socket, ws_test_deadline()).is_none() {
                return;
            }
            let code: tungstenite::protocol::frame::coding::CloseCode = 4403u16.into();
            let _ = socket.send(tungstenite::Message::Close(Some(
                tungstenite::protocol::frame::CloseFrame {
                    code,
                    reason: "forbidden".into(),
                },
            )));
            // Drain until the client drops its socket / deadline.
            let deadline = ws_test_deadline();
            while std::time::Instant::now() < deadline {
                match socket.read() {
                    Ok(_) => {}
                    Err(error) => {
                        if super::ws_err_is_would_block(&error) {
                            continue;
                        }
                        return;
                    }
                }
            }
        });

        let mut transport = WebSocketTransport::new();
        let url = format!("ws://127.0.0.1:{port}/v1/collab/rooms/r_0123/ws");
        assert_eq!(transport.connect(&url), Ok(()));
        let events = ws_poll_until(&mut transport, |events| {
            events.iter().any(|event| {
                matches!(event, CollabEvent::Error(m) if m.contains("4403"))
            })
        });
        assert!(
            events.iter().any(|event| {
                matches!(event, CollabEvent::Error(m) if m.contains("forbidden"))
            }),
            "4403 maps to a forbidden Error event: {events:?}"
        );
        assert!(!transport.is_connected(), "terminal close marks disconnected");
        transport.disconnect();
        let _ = server.join();
    }

    #[test]
    fn websocket_transport_connect_validation_is_synchronous_and_honest() {
        let mut transport = WebSocketTransport::new();
        assert_eq!(transport.identity(), None);
        assert!(!transport.is_connected());

        // Blank: NotConfigured, and the attempt clears (stub parity).
        assert_eq!(transport.connect("  "), Err(CollabError::NotConfigured));
        assert_eq!(transport.attempted_url(), None);

        // loopback:// is LoopbackTransport-only; other schemes and a
        // missing authority are InvalidUrl.
        assert!(matches!(
            transport.connect("loopback://rooms/abc"),
            Err(CollabError::InvalidUrl(_))
        ));
        assert!(matches!(
            transport.connect("ftp://127.0.0.1/some/path"),
            Err(CollabError::InvalidUrl(_))
        ));
        assert!(matches!(
            transport.connect("ws://"),
            Err(CollabError::InvalidUrl(_))
        ));

        // Bare origin: no room configured in P1, so NotConfigured
        // instead of inventing one.
        assert_eq!(
            transport.connect("ws://127.0.0.1:9"),
            Err(CollabError::NotConfigured)
        );

        // wss:// needs the (P2) TLS feature: a synchronous Transport
        // error naming it, for both wss:// and https:// spellings.
        for url in [
            "wss://127.0.0.1:9/v1/collab/rooms/r_x/ws",
            "https://127.0.0.1:9/v1/collab/rooms/r_x/ws",
        ] {
            match transport.connect(url) {
                Err(CollabError::Transport(message)) => {
                    assert!(message.contains("wss"), "message names wss: {message}");
                }
                other => panic!("expected Transport error for {url}, got {other:?}"),
            }
        }

        assert!(!transport.is_connected(), "validation failures never connect");
        assert_eq!(
            transport.attempted_url(),
            Some("https://127.0.0.1:9/v1/collab/rooms/r_x/ws"),
            "the last attempt is remembered for diagnostics"
        );
        // Presence before connect goes nowhere.
        transport.send_presence(&presence("Ada Lovelace", "#e5484d", 1.0));
        assert_eq!(transport.poll_events(), vec![]);
        transport.disconnect();
        assert_eq!(transport.attempted_url(), None);
    }

    #[test]
    fn websocket_transport_refused_connect_emits_error_event() {
        // Port 1 on loopback refuses: connect() itself spawns the
        // worker and returns Ok. P2 semantics: the worker silently
        // retries within its reconnect budget -- shortened here via
        // a 1 ms backoff base (1+2+4+8+16+32 ms of delays) AND a
        // 100 ms dial budget -- then the last failure lands as one
        // terminal Error event. The dial budget matters as much as
        // the backoff: on Windows a refused loopback connect can
        // take ~2 s to surface its reset (measured locally, for
        // port 1 and for a bind-dropped ephemeral port alike), so
        // at the default 10 s dial budget 7 attempts take ~14 s and
        // no Error reaches the 5 s poll deadline (the CI failure
        // this guards: events == []). With both budgets shortened,
        // exhaustion is bounded by 7 x 100 ms of dials plus 63 ms of
        // backoff however slow the OS is to refuse -- a timed-out
        // dial is still a "connection failed" failure -- well
        // inside 5 s.
        let mut transport = WebSocketTransport::new()
            .with_reconnect_base(Duration::from_millis(1))
            .with_connect_timeout(Duration::from_millis(100));
        assert_eq!(
            transport.connect("ws://127.0.0.1:1/v1/collab/rooms/r_0123/ws"),
            Ok(())
        );
        let events = ws_poll_until(&mut transport, |events| {
            events
                .iter()
                .any(|event| matches!(event, CollabEvent::Error(_)))
        });
        assert!(
            events.iter().any(|event| {
                matches!(event, CollabEvent::Error(m) if m.contains("failed"))
            }),
            "handshake/connect failure surfaces as an Error event: {events:?}"
        );
        assert!(!transport.is_connected());
        transport.disconnect();
        assert_eq!(transport.poll_events(), vec![]);
    }

    #[test]
    fn reconnect_backoff_delay_table_and_design_budget() {
        // Design §7: min(15_000, 1000 * 2^attempt) ms, no jitter.
        assert_eq!(WS_RECONNECT_BASE_DELAY, Duration::from_secs(1));
        assert_eq!(WS_RECONNECT_MAX_DELAY, Duration::from_secs(15));
        assert_eq!(
            WS_RECONNECT_MAX_RECONNECTS, 6,
            "initial + 6 reconnects = 7 sockets (design §13.8)"
        );
        assert_eq!(reconnect_backoff_delay(0), Duration::from_secs(1));
        assert_eq!(reconnect_backoff_delay(1), Duration::from_secs(2));
        assert_eq!(reconnect_backoff_delay(2), Duration::from_secs(4));
        assert_eq!(reconnect_backoff_delay(3), Duration::from_secs(8));
        assert_eq!(reconnect_backoff_delay(4), Duration::from_secs(15), "cap");
        assert_eq!(reconnect_backoff_delay(5), Duration::from_secs(15), "cap");
        assert_eq!(reconnect_backoff_delay(6), Duration::from_secs(15), "cap");
        assert_eq!(
            reconnect_backoff_delay(u32::MAX),
            Duration::from_secs(15),
            "huge attempts saturate at the cap instead of overflowing"
        );

        // Custom (transport-configured) base: same doubling, same cap.
        let base = Duration::from_millis(10);
        assert_eq!(reconnect_backoff_delay_with_base(0, base), base);
        assert_eq!(
            reconnect_backoff_delay_with_base(1, base),
            Duration::from_millis(20)
        );
        assert_eq!(
            reconnect_backoff_delay_with_base(2, base),
            Duration::from_millis(40)
        );
        assert_eq!(
            reconnect_backoff_delay_with_base(3, base),
            Duration::from_millis(80)
        );
        assert_eq!(reconnect_backoff_delay_with_base(100, base), WS_RECONNECT_MAX_DELAY);
        assert_eq!(
            reconnect_backoff_delay_with_base(3, Duration::ZERO),
            Duration::ZERO
        );

        // Builder/getter: default per spec, overridable for tests/app.
        assert_eq!(
            WebSocketTransport::new().reconnect_base(),
            WS_RECONNECT_BASE_DELAY
        );
        assert_eq!(
            WebSocketTransport::new()
                .with_reconnect_base(base)
                .reconnect_base(),
            base
        );

        // Dial/handshake budget: default 10 s (the §8 P2-2 constants
        // asserted in `ws_url_host_port_parses_canonical_authorities`),
        // overridable for tests; zero restores the default (zero is
        // not a usable socket timeout).
        assert_eq!(
            WebSocketTransport::new().connect_timeout(),
            WS_CONNECT_TIMEOUT
        );
        assert_eq!(
            WebSocketTransport::new()
                .with_connect_timeout(base)
                .connect_timeout(),
            base
        );
        assert_eq!(
            WebSocketTransport::new()
                .with_connect_timeout(Duration::ZERO)
                .connect_timeout(),
            WS_CONNECT_TIMEOUT,
            "zero restores the default dial budget"
        );
    }

    #[test]
    fn websocket_transport_reconnects_after_drop_and_resends_hello_with_null_last_seq() {
        let (hello_tx, hello_rx) = std::sync::mpsc::channel::<String>();
        let listener =
            std::net::TcpListener::bind(("127.0.0.1", 0)).expect("loopback listener binds");
        let port = listener.local_addr().expect("listener has an addr").port();
        let server = std::thread::spawn(move || {
            for attempt in 0..2 {
                let Some(Ok(stream)) = listener.incoming().next() else {
                    return;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let Ok(mut socket) = tungstenite::accept(stream) else {
                    return;
                };
                let _ = socket
                    .get_mut()
                    .set_read_timeout(Some(Duration::from_millis(200)));
                let Some(hello) = ws_server_read_text(&mut socket, ws_test_deadline()) else {
                    return;
                };
                if hello_tx.send(hello).is_err() {
                    return;
                }
                if attempt == 0 {
                    // Join (welcome seq 42 -- must never be sent
                    // back), then drop the socket abruptly with
                    // no close frame at the end of this iteration.
                    let welcome = r#"{"type":"welcome","clientId":"c-native","role":"editor","seq":42,"peers":[]}"#;
                    let _ = socket.send(tungstenite::Message::Text(welcome.to_string()));
                } else {
                    let welcome = r##"{"type":"welcome","clientId":"c-native","role":"editor","seq":99,"peers":[{"clientId":"c-web","user":{"id":"u-web","name":"Grace Hopper","color":"#30a46c"},"role":"editor","presence":{"playhead":3.5,"selection":[],"sequenceId":null}}]}"##;
                    if socket
                        .send(tungstenite::Message::Text(welcome.to_string()))
                        .is_err()
                    {
                        return;
                    }
                    // Drain until the client disconnects (close
                    // 1000) or the deadline passes.
                    let deadline = ws_test_deadline();
                    while std::time::Instant::now() < deadline {
                        match socket.read() {
                            Ok(tungstenite::Message::Close(_)) => break,
                            Ok(_) => {}
                            Err(error) => {
                                if ws_err_is_would_block(&error) {
                                    continue;
                                }
                                break;
                            }
                        }
                    }
                }
            }
        });

        let identity =
            CollabIdentity::new("c-native", "test-invite-key", "Ada Lovelace", "#e5484d");
        let mut transport = WebSocketTransport::new()
            .with_identity(identity.clone())
            .with_reconnect_base(Duration::from_millis(20));
        let url = format!(
            "ws://127.0.0.1:{port}/v1/collab/rooms/r_0123456789abcdef0123456789abcdef/ws"
        );
        assert_eq!(transport.connect(&url), Ok(()));
        let events = ws_poll_until(&mut transport, |events| {
            events.iter().any(|event| {
                matches!(event, CollabEvent::PresenceUpdated(p) if p.playhead_sec == 3.5)
            })
        });
        assert!(
            transport.is_connected(),
            "reconnected and re-joined after the drop: {events:?}"
        );
        assert!(
            events.iter().any(|event| {
                matches!(event, CollabEvent::ParticipantJoined(p) if p.name == "Grace Hopper")
            }),
            "the second welcome re-announces peers: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, CollabEvent::Error(_))),
            "a transient drop while retrying stays silent: {events:?}"
        );

        // The server saw one hello per connection, same identity,
        // `lastSeq` null on BOTH -- the first welcome carried
        // seq 42 but no snapshot, so no sequence is ever claimed
        // (slice-1 hint rule: bare welcome heads don't count).
        for _ in 0..2 {
            let hello = hello_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("server received a hello per attempt");
            let hello_json: serde_json::Value =
                serde_json::from_str(&hello).expect("hello is JSON");
            assert_eq!(hello_json["type"].as_str(), Some("hello"));
            assert_eq!(hello_json["clientId"].as_str(), Some("c-native"));
            assert!(
                hello_json["lastSeq"].is_null(),
                "lastSeq stays null on reconnect: {hello}"
            );
            assert_eq!(hello, hello_frame_with_last_seq(&identity, None));
        }

        transport.disconnect();
        let _ = server.join();
    }

    #[test]
    fn websocket_transport_disconnect_during_reconnect_backoff_aborts_without_second_hello() {
        let (hello_tx, hello_rx) = std::sync::mpsc::channel::<String>();
        let (drop_tx, drop_rx) = std::sync::mpsc::channel::<()>();
        let listener =
            std::net::TcpListener::bind(("127.0.0.1", 0)).expect("loopback listener binds");
        let port = listener.local_addr().expect("listener has an addr").port();
        let server = std::thread::spawn(move || {
            // First (only expected) connection: hello, welcome,
            // then hold until the test releases the drop. The
            // held presence flush proves the client joined, so
            // the release deterministically drops it into backoff.
            {
                let Some(Ok(stream)) = listener.incoming().next() else {
                    return;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let Ok(mut socket) = tungstenite::accept(stream) else {
                    return;
                };
                let _ = socket
                    .get_mut()
                    .set_read_timeout(Some(Duration::from_millis(200)));
                let Some(hello) = ws_server_read_text(&mut socket, ws_test_deadline()) else {
                    return;
                };
                if hello_tx.send(hello).is_err() {
                    return;
                }
                let welcome = r#"{"type":"welcome","clientId":"c-native","role":"editor","seq":42,"peers":[]}"#;
                let _ = socket.send(tungstenite::Message::Text(welcome.to_string()));
                // Presence is flushed only once joined.
                let _ = ws_server_read_text(&mut socket, ws_test_deadline());
                let _ = drop_rx.recv_timeout(Duration::from_secs(5));
                // Socket drops at the end of this block: abrupt,
                // no close frame.
            }
            // Poll for a second connection in a bounded window;
            // a (buggy) reconnect would deliver a second hello.
            let _ = listener.set_nonblocking(true);
            let deadline = std::time::Instant::now() + Duration::from_millis(1500);
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((stream, _addr)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let Ok(mut socket) = tungstenite::accept(stream) else {
                            return;
                        };
                        let _ = socket
                            .get_mut()
                            .set_read_timeout(Some(Duration::from_millis(200)));
                        if let Some(hello) =
                            ws_server_read_text(&mut socket, ws_test_deadline())
                        {
                            let _ = hello_tx.send(hello);
                        }
                        return;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        });

        let mut transport =
            WebSocketTransport::new().with_reconnect_base(Duration::from_secs(5));
        let url = format!("ws://127.0.0.1:{port}/v1/collab/rooms/r_0123/ws");
        assert_eq!(transport.connect(&url), Ok(()));
        // Queued before welcome: flushed (proving join) once the
        // server accepts it, which releases the drop below.
        transport.send_presence(&presence("Ada Lovelace", "#e5484d", 1.0));
        let hello = hello_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("server received the first hello");
        assert!(hello.contains("\"lastSeq\":null"), "first hello: {hello}");

        let deadline = ws_test_deadline();
        while !transport.is_connected() && std::time::Instant::now() < deadline {
            let _ = transport.poll_events();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(transport.is_connected(), "joined before the drop");

        // Release the abrupt drop: the worker flips `live` off
        // and enters the 5 s backoff wait.
        let _ = drop_tx.send(());
        while transport.is_connected() && std::time::Instant::now() < deadline {
            let _ = transport.poll_events();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !transport.is_connected(),
            "drop leaves the client disconnected while backing off"
        );

        // Disconnect during the backoff wait must abort it
        // promptly (recv_timeout slices), not after 5 s -- the
        // bounded join would take ~2 s if it slept through.
        let started = std::time::Instant::now();
        transport.disconnect();
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "disconnect during backoff aborted promptly: {:?}",
            started.elapsed()
        );
        assert!(!transport.is_connected());
        assert!(
            matches!(
                hello_rx.recv_timeout(Duration::from_millis(500)),
                Err(_)
            ),
            "no second hello after disconnect during backoff"
        );
        let _ = server.join();
    }

    #[test]
    fn ws_url_host_port_parses_canonical_authorities() {
        // The bounded dial derives its target from the canonical URL
        // `normalize_ws_connect_url` produced: explicit ports win,
        // the ws default 80 otherwise, IPv6 brackets stripped.
        assert_eq!(
            ws_url_host_port("ws://127.0.0.1:8787/v1/collab/rooms/r_x/ws"),
            Some(("127.0.0.1".to_string(), 8787))
        );
        assert_eq!(
            ws_url_host_port("ws://localhost/v1/collab/rooms/r_x/ws"),
            Some(("localhost".to_string(), 80))
        );
        assert_eq!(
            ws_url_host_port("ws://[::1]:9000/v1/collab/rooms/r_x/ws"),
            Some(("::1".to_string(), 9000))
        );
        assert_eq!(
            ws_url_host_port("ws://[::1]/v1/collab/rooms/r_x/ws"),
            Some(("::1".to_string(), 80))
        );
        assert_eq!(ws_url_host_port("ws://host:99999/x"), None);
        assert_eq!(ws_url_host_port("ws:///x"), None);
        assert_eq!(ws_url_host_port("http://127.0.0.1:80/x"), None);
        // §8 P2-2 budgets: connect/handshake/write 10 s each. No
        // live timeout test waits these out (the refused-connect
        // test above and the loopback hello/welcome tests cover the
        // bounded path's failure and success shapes).
        assert_eq!(WS_CONNECT_TIMEOUT, Duration::from_secs(10));
        assert_eq!(WS_HANDSHAKE_TIMEOUT, Duration::from_secs(10));
        assert_eq!(WS_WRITE_TIMEOUT, Duration::from_secs(10));
    }

    #[test]
    fn silence_watchdog_expired_boundaries_and_spec_window() {
        // §2.6(iii)/§8 P3: 75 s = 3 ping intervals past the last
        // successful frame, and far beyond every 5 s loopback-ws
        // test deadline above -- the existing loopback tests can
        // never trip the watchdog (they assert it stays connected /
        // disconnects cleanly long before 75 s of silence).
        assert_eq!(WS_SILENCE_TIMEOUT, Duration::from_secs(75));
        assert_eq!(
            WS_SILENCE_TIMEOUT,
            Duration::from_secs(3 * COLLAB_WS_PING_INTERVAL_SECS)
        );
        assert!(
            WS_SILENCE_TIMEOUT > Duration::from_secs(5),
            "watchdog window >> 5s loopback test deadlines"
        );
        assert_eq!(
            WS_SILENCE_ERROR_MESSAGE,
            "collaboration connection lost: no frames received"
        );

        let window = WS_SILENCE_TIMEOUT;
        let last_rx = Instant::now();
        // Before the window, and at exactly the window: not expired
        // (the spec fires only for silence *over* 75 s).
        assert!(!silence_watchdog_expired(last_rx, last_rx, window));
        assert!(!silence_watchdog_expired(
            last_rx,
            last_rx + window - Duration::from_millis(1),
            window
        ));
        assert!(!silence_watchdog_expired(last_rx, last_rx + window, window));
        // Past the window: expired.
        assert!(silence_watchdog_expired(
            last_rx,
            last_rx + window + Duration::from_millis(1),
            window
        ));
        assert!(silence_watchdog_expired(last_rx, last_rx + window * 2, window));
        // Degenerate windows never panic and follow the same
        // strictly-greater rule.
        assert!(!silence_watchdog_expired(last_rx, last_rx, Duration::ZERO));
        assert!(silence_watchdog_expired(
            last_rx,
            last_rx + Duration::from_millis(1),
            Duration::ZERO
        ));
    }

    #[test]
    fn session_websocket_stub_connect_records_cloud_error() {
        let mut session = CollabSession::websocket_stub();
        assert_eq!(
            session.connect("wss://collab.example.test"),
            Err(CollabError::NotConfigured)
        );
        assert!(!session.is_connected());
        assert!(!session.state.connected);
        assert_eq!(
            session.state.error.as_deref(),
            Some(CLOUD_NOT_CONFIGURED)
        );
        // The attempted URL is stored (mirroring PresenceState's
        // stub connect), but no connection is claimed.
        assert_eq!(
            session.state.server_url.as_deref(),
            Some("wss://collab.example.test")
        );
        assert_eq!(session.pump(), vec![]);
        assert!(!session.state.connected);
        assert_eq!(
            session.state.error.as_deref(),
            Some(CLOUD_NOT_CONFIGURED),
            "pumping an empty stub queue does not clear the error"
        );

        // The default session is the same stub, and with no URL
        // configured it fails the same honest way.
        let mut default_session = CollabSession::default();
        assert_eq!(
            default_session.connect_configured(),
            Err(CollabError::NotConfigured)
        );
        assert_eq!(
            default_session.state.error.as_deref(),
            Some(CLOUD_NOT_CONFIGURED)
        );
    }

    #[test]
    fn session_apply_event_ordering_by_name() {
        let mut session = CollabSession::websocket_stub();
        session
            .state
            .add_participant(Participant::with_default_color("Grace Hopper", true));

        // Join a peer; joining the same name again updates in place.
        session.apply_event(&joined("Ada Lovelace", "#e5484d"));
        assert_eq!(session.state.participants.len(), 2);
        session.apply_event(&joined("Ada Lovelace", "#3e63dd"));
        assert_eq!(session.state.participants.len(), 2, "no duplicate roster entry");
        assert_eq!(
            session
                .state
                .participants
                .iter()
                .find(|p| p.name == "Ada Lovelace")
                .map(|p| p.color.as_str()),
            Some("#3e63dd")
        );

        // Presence from an unknown name adds them and records the
        // playhead; presence from a known name updates both.
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Alan Turing",
            "#30a46c",
            4.0,
        )));
        assert_eq!(session.state.participants.len(), 3);
        assert_eq!(session.peer_playhead_sec("Alan Turing"), Some(4.0));
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Ada Lovelace",
            "#f76b15",
            7.5,
        )));
        assert_eq!(session.state.participants.len(), 3);
        assert_eq!(session.peer_playhead_sec("Ada Lovelace"), Some(7.5));

        // Presence/join naming the local user updates the self
        // entry's colour but never demotes or duplicates it, and
        // records no peer playhead for self.
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Grace Hopper",
            "#12a594",
            9.0,
        )));
        session.apply_event(&joined("Grace Hopper", "#d6409f"));
        let me = session.state.self_participant().expect("self preserved");
        assert!(me.is_self);
        assert_eq!(me.color, "#d6409f");
        assert_eq!(session.state.participants.len(), 3);
        assert_eq!(session.peer_playhead_sec("Grace Hopper"), None);

        // Dirty presence is sanitized on apply.
        session.apply_event(&CollabEvent::PresenceUpdated(PresenceUpdate {
            name: "  Katherine Johnson  ".to_string(),
            color: "junk".to_string(),
            playhead_sec: f64::NAN,
            selection: Vec::new(),
            sequence_id: None,
        }));
        let katherine = session
            .state
            .participants
            .iter()
            .find(|p| p.name == "Katherine Johnson")
            .expect("sanitized peer added");
        assert_eq!(
            katherine.color.as_str(),
            default_color_for_name("Katherine Johnson")
        );
        assert_eq!(session.peer_playhead_sec("Katherine Johnson"), Some(0.0));

        // Error events record (sanitized) text; a blank one is ignored.
        session.apply_event(&CollabEvent::Error("  boom  ".to_string()));
        assert_eq!(session.state.error.as_deref(), Some("boom"));
        session.apply_event(&CollabEvent::Error("   ".to_string()));
        assert_eq!(session.state.error.as_deref(), Some("boom"));

        // Leave removes by name (and its playhead); unknown leaves
        // are no-ops; a leave naming the local user never evicts self.
        session.apply_event(&CollabEvent::ParticipantLeft("Ada Lovelace".to_string()));
        assert_eq!(session.peer_playhead_sec("Ada Lovelace"), None);
        session.apply_event(&CollabEvent::ParticipantLeft("Nobody Here".to_string()));
        session.apply_event(&CollabEvent::ParticipantLeft("Grace Hopper".to_string()));
        let names: Vec<&str> = session
            .state
            .participants
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["Grace Hopper", "Alan Turing", "Katherine Johnson"]);
        assert!(session.state.self_participant().is_some());
    }

    #[test]
    fn session_loopback_sync_and_pump_end_to_end() {
        let url = "loopback://t718-session-e2e";
        let (a_transport, b_transport) = loopback_pair(url);
        let mut a = CollabSession::from_transport(a_transport);
        a.state
            .add_participant(Participant::with_default_color("Ada Lovelace", true));
        a.set_local_playhead_sec(7.5);
        let mut b = CollabSession::from_transport(b_transport);
        b.state
            .add_participant(Participant::with_default_color("Grace Hopper", true));

        // A connects first and pushes presence (nobody listening
        // yet); B's connect snapshot then delivers Ada to B, and
        // B's own sync-on-connect announces Grace to A.
        assert_eq!(a.connect(url), Ok(()));
        assert!(a.state.connected);
        assert_eq!(b.connect(url), Ok(()));
        let ada_color = default_color_for_name("Ada Lovelace");
        let grace_color = default_color_for_name("Grace Hopper");
        assert_eq!(
            b.pump(),
            vec![
                joined("Ada Lovelace", ada_color),
                CollabEvent::PresenceUpdated(presence("Ada Lovelace", ada_color, 7.5)),
            ]
        );
        assert_eq!(b.state.participants.len(), 2);
        assert_eq!(b.peer_playhead_sec("Ada Lovelace"), Some(7.5));
        assert!(b.state.connected);

        assert_eq!(
            a.pump(),
            vec![
                joined("Grace Hopper", grace_color),
                CollabEvent::PresenceUpdated(presence("Grace Hopper", grace_color, 0.0)),
            ]
        );
        assert_eq!(a.peer_playhead_sec("Grace Hopper"), Some(0.0));

        // A recolours and moves its playhead; B updates in place.
        for participant in &mut a.state.participants {
            if participant.is_self {
                participant.color = "#e5484d".to_string();
            }
        }
        a.sync_from_state_with_playhead(9.0);
        assert_eq!(
            b.pump(),
            vec![CollabEvent::PresenceUpdated(presence(
                "Ada Lovelace",
                "#e5484d",
                9.0
            ))]
        );
        assert_eq!(b.state.participants.len(), 2, "update, not a duplicate");
        assert_eq!(
            b.state
                .participants
                .iter()
                .find(|p| p.name == "Ada Lovelace")
                .map(|p| p.color.as_str()),
            Some("#e5484d")
        );
        assert_eq!(b.peer_playhead_sec("Ada Lovelace"), Some(9.0));

        // B disconnects: its own roster drops remotes (keeping
        // self), and A receives the leave and drops Grace.
        b.disconnect();
        assert!(!b.state.connected);
        assert_eq!(b.state.participants.len(), 1);
        assert!(b.state.participants[0].is_self);
        assert_eq!(
            a.pump(),
            vec![CollabEvent::ParticipantLeft("Grace Hopper".to_string())]
        );
        assert_eq!(a.state.participants.len(), 1);
        assert_eq!(
            a.state.self_participant().map(|p| p.name.as_str()),
            Some("Ada Lovelace")
        );
        assert_eq!(a.peer_playhead_sec("Grace Hopper"), None);
        a.disconnect();
    }

    #[test]
    fn session_local_selection_syncs_and_peer_selection_is_tracked() {
        let url = "loopback://t2843-presence-selection";
        let (a_transport, b_transport) = loopback_pair(url);
        let mut a = CollabSession::from_transport(a_transport);
        a.state
            .add_participant(Participant::with_default_color("Ada Lovelace", true));
        let mut b = CollabSession::from_transport(b_transport);
        b.state
            .add_participant(Participant::with_default_color("Grace Hopper", true));
        assert_eq!(a.connect(url), Ok(()));
        assert_eq!(b.connect(url), Ok(()));
        // Drain the connect-time presence (empty selection).
        let _ = a.pump();
        let _ = b.pump();
        let ada_color = default_color_for_name("Ada Lovelace");

        // Stored local selection/sequence (sanitized on set)
        // ride the existing sync_from_state_with_playhead path.
        a.set_local_selection(vec![" clip-1 ".to_string(), "clip-2".to_string()]);
        a.set_local_sequence_id(Some(" seq-9 ".to_string()));
        assert_eq!(
            a.local_selection().iter().map(String::as_str).collect::<Vec<_>>(),
            vec!["clip-1", "clip-2"]
        );
        assert_eq!(a.local_sequence_id(), Some("seq-9"));
        a.sync_from_state_with_playhead(3.0);
        let expected = presence_from_state(
            "Ada Lovelace",
            ada_color,
            3.0,
            vec!["clip-1".to_string(), "clip-2".to_string()],
            Some("seq-9".to_string()),
        );
        assert_eq!(b.pump(), vec![CollabEvent::PresenceUpdated(expected)]);
        assert_eq!(
            b.peer_selection("Ada Lovelace"),
            Some(&(
                vec!["clip-1".to_string(), "clip-2".to_string()],
                Some("seq-9".to_string()),
            ))
        );
        assert_eq!(b.peer_selections().len(), 1);

        // The one-call sync replaces selection/sequence/playhead
        // together (selection cleared to a new clip, sequence
        // back to `None`) and B tracks the new values.
        a.sync_from_state_with_selection(4.0, vec!["clip-3".to_string()], None);
        assert_eq!(
            a.local_selection().iter().map(String::as_str).collect::<Vec<_>>(),
            vec!["clip-3"]
        );
        assert_eq!(a.local_sequence_id(), None);
        let expected = presence_from_state(
            "Ada Lovelace",
            ada_color,
            4.0,
            vec!["clip-3".to_string()],
            None,
        );
        assert_eq!(b.pump(), vec![CollabEvent::PresenceUpdated(expected)]);
        assert_eq!(
            b.peer_selection("Ada Lovelace"),
            Some(&(vec!["clip-3".to_string()], None))
        );

        // A leave prunes the peer selection like the playhead.
        a.disconnect();
        assert_eq!(
            b.pump(),
            vec![CollabEvent::ParticipantLeft("Ada Lovelace".to_string())]
        );
        assert_eq!(b.peer_selection("Ada Lovelace"), None);
        assert!(b.peer_selections().is_empty());
        b.disconnect();
    }

    #[test]
    fn session_loopback_constructor_connects_to_configured_url() {
        let mut session = CollabSession::loopback("loopback://t718-session-ctor");
        session
            .state
            .add_participant(Participant::with_default_color("Ada Lovelace", true));
        assert_eq!(session.connect_configured(), Ok(()));
        assert!(session.is_connected() && session.state.connected);
        assert_eq!(
            session.state.server_url.as_deref(),
            Some("loopback://t718-session-ctor")
        );
        session.disconnect();
        assert!(!session.state.connected);
        assert_eq!(
            session.state.self_participant().map(|p| p.name.as_str()),
            Some("Ada Lovelace"),
            "disconnect keeps the local participant"
        );
    }

    // -- loopback room URLs (T998) ---------------------------------------------

    #[test]
    fn sanitize_room_id_table_and_loopback_room_url() {
        assert_eq!(LOOPBACK_ROOM_URL_PREFIX, "loopback://rooms/");
        assert_eq!(DEFAULT_ROOM_ID, "default-room");

        // (raw, sanitized): trim + ASCII-lowercase, keep only
        // `[a-z0-9_-]` and drop (not replace/collapse) the rest.
        let cases: [(&str, &str); 12] = [
            ("my-room_1", "my-room_1"),
            ("  My Room  ", "myroom"),
            ("Project/Room:One!", "projectroomone"),
            ("ABC-DEF_123", "abc-def_123"),
            ("café☃Room", "cafroom"),
            ("a/b\\c.d e", "abcde"),
            // Valid separators survive verbatim: no collapsing.
            ("a--b__c", "a--b__c"),
            ("___---", "___---"),
            // Blank-after-filtering falls back to the default room.
            ("", DEFAULT_ROOM_ID),
            ("   ", DEFAULT_ROOM_ID),
            ("/// !!!", DEFAULT_ROOM_ID),
            ("é☃", DEFAULT_ROOM_ID),
        ];
        for (raw, expected) in cases {
            assert_eq!(sanitize_room_id(raw), expected, "raw={raw:?}");
            assert_eq!(
                loopback_room_url(raw),
                format!("{}{}", LOOPBACK_ROOM_URL_PREFIX, expected),
                "raw={raw:?}"
            );
            assert_eq!(
                sanitize_room_id(expected),
                expected,
                "sanitizing is idempotent for {expected:?}"
            );
        }
        assert_eq!(loopback_room_url("My Room"), "loopback://rooms/myroom");
        assert_eq!(loopback_room_url(""), "loopback://rooms/default-room");
    }

    #[test]
    fn room_id_from_url_roundtrip_and_rejects() {
        // Building then parsing round-trips through the sanitiser,
        // including the default-room fallback for blank input.
        for raw in ["My Room", "abc-1_2", "", "!!!", "café/1", "  padded  "] {
            assert_eq!(
                room_id_from_url(&loopback_room_url(raw)),
                Some(sanitize_room_id(raw)),
                "raw={raw:?}"
            );
        }

        assert_eq!(
            room_id_from_url("loopback://rooms/ABC-1_2"),
            Some("abc-1_2".to_string())
        );
        assert_eq!(
            room_id_from_url("  loopback://rooms/abc  "),
            Some("abc".to_string())
        );
        assert_eq!(
            room_id_from_url("loopback://rooms/default-room"),
            Some(DEFAULT_ROOM_ID.to_string())
        );
        // Remainder chars are filtered like any invalid room char.
        assert_eq!(
            room_id_from_url("loopback://rooms/a/b c"),
            Some("abc".to_string())
        );

        // Exact prefix only, and a remainder that filters to empty
        // is `None` (no default-room fallback in the parser).
        for url in [
            "",
            "loopback://rooms/",
            "loopback://rooms/   ",
            "loopback://rooms/é☃",
            "loopback://rooms",
            "loopback://roomsabc",
            "loopback://room/abc",
            "LOOPBACK://rooms/abc",
            "wss://collab.example.test/rooms/abc",
            "https://collab.example.test/rooms/abc",
        ] {
            assert_eq!(room_id_from_url(url), None, "url={url:?}");
        }
    }

    #[test]
    fn loopback_session_factory_connects_and_syncs_presence() {
        // Free factory for one peer, associated factory for the
        // other; the two differently-spelled raw ids sanitize to
        // the same room, so they meet on the same bus.
        let mut a = loopback_session("T998 Factory Sync Room!");
        let mut b = CollabSession::loopback_session("t998factorysyncroom");
        let expected_url = "loopback://rooms/t998factorysyncroom";

        // The factory connects immediately (loopback transport
        // guaranteed) and mirrors the room URL + connected flag.
        assert!(a.is_connected() && a.state.connected);
        assert!(b.is_connected() && b.state.connected);
        assert_eq!(a.state.server_url.as_deref(), Some(expected_url));
        assert_eq!(b.state.server_url.as_deref(), Some(expected_url));
        assert_eq!(
            room_id_from_url(a.state.server_url.as_deref().expect("factory sets URL")),
            Some("t998factorysyncroom".to_string())
        );

        // No self participant yet: announce explicitly (mirror of
        // the T718 session test's sync/pump pattern).
        a.state
            .add_participant(Participant::with_default_color("Ada Lovelace", true));
        a.set_local_playhead_sec(7.5);
        b.state
            .add_participant(Participant::with_default_color("Grace Hopper", true));
        a.sync_from_state();
        b.sync_from_state();

        let ada_color = default_color_for_name("Ada Lovelace");
        let grace_color = default_color_for_name("Grace Hopper");
        assert_eq!(
            b.pump(),
            vec![
                joined("Ada Lovelace", ada_color),
                CollabEvent::PresenceUpdated(presence("Ada Lovelace", ada_color, 7.5)),
            ]
        );
        assert_eq!(
            a.pump(),
            vec![
                joined("Grace Hopper", grace_color),
                CollabEvent::PresenceUpdated(presence("Grace Hopper", grace_color, 0.0)),
            ]
        );
        assert_eq!(b.peer_playhead_sec("Ada Lovelace"), Some(7.5));
        assert_eq!(a.peer_playhead_sec("Grace Hopper"), Some(0.0));
        assert_eq!(a.state.participants.len(), 2);
        assert_eq!(b.state.participants.len(), 2);

        // Later presence updates in place, like the T718 flow.
        a.sync_from_state_with_playhead(9.0);
        assert_eq!(
            b.pump(),
            vec![CollabEvent::PresenceUpdated(presence(
                "Ada Lovelace",
                ada_color,
                9.0
            ))]
        );
        assert_eq!(b.peer_playhead_sec("Ada Lovelace"), Some(9.0));
        assert_eq!(b.state.participants.len(), 2);

        a.disconnect();
        b.disconnect();
        assert!(!a.is_connected() && !b.is_connected());
    }

    #[test]
    fn connect_loopback_room_by_room_id_and_stub_failure() {
        // On a loopback-backed session (preset transport, not yet
        // connected) the raw room id is sanitized into the URL.
        let mut session = CollabSession::loopback("loopback://t998-preset-before-room");
        assert!(!session.is_connected());
        assert_eq!(session.connect_loopback_room("  My Room  "), Ok(()));
        assert!(session.is_connected() && session.state.connected);
        assert_eq!(
            session.state.server_url.as_deref(),
            Some("loopback://rooms/myroom")
        );
        assert_eq!(
            room_id_from_url(session.state.server_url.as_deref().expect("room URL set")),
            Some("myroom".to_string())
        );
        session.disconnect();

        // A blank/invalid-only room is the default room, not an
        // error, on a loopback transport.
        let mut blank = CollabSession::loopback("loopback://t998-blank-room-preset");
        assert_eq!(blank.connect_loopback_room(" /// "), Ok(()));
        assert_eq!(
            blank.state.server_url.as_deref(),
            Some("loopback://rooms/default-room")
        );
        blank.disconnect();

        // Factory-made session: reconnecting to its own room by
        // raw id is idempotent.
        let mut made = loopback_session("T998 Connect Idempotent!");
        assert!(made.is_connected());
        assert_eq!(made.connect_loopback_room("T998 Connect Idempotent!"), Ok(()));
        assert!(made.is_connected());
        assert_eq!(
            made.state.server_url.as_deref(),
            Some("loopback://rooms/t998connectidempotent")
        );
        made.disconnect();

        // The transport is preset and cannot be downcast/swapped:
        // on the websocket stub the same call fails honestly and
        // mirrors the attempted URL + cloud error, like `connect`.
        let mut stub = CollabSession::websocket_stub();
        assert_eq!(
            stub.connect_loopback_room("My Room"),
            Err(CollabError::NotConfigured)
        );
        assert!(!stub.is_connected() && !stub.state.connected);
        assert_eq!(stub.state.error.as_deref(), Some(CLOUD_NOT_CONFIGURED));
        assert_eq!(
            stub.state.server_url.as_deref(),
            Some("loopback://rooms/myroom")
        );
    }

    // -- smoothed peer playheads (T885) ----------------------------------------

    #[test]
    fn smoothed_first_observe_seeds_current_and_converges_exponentially() {
        assert_eq!(SMOOTH_TAU_SEC, 0.15);
        assert_eq!(SNAP_THRESHOLD_SEC, 0.05);
        assert_eq!(SNAP_THRESHOLD, SNAP_THRESHOLD_SEC);

        let mut smoothed = SmoothedPlayheads::new();
        assert!(smoothed.is_empty());
        assert_eq!(smoothed.get("Ada Lovelace"), None);
        assert_eq!(smoothed.tick(SMOOTH_TAU_SEC), vec![]);

        // First observation seeds current == target (no sweep from 0).
        smoothed.observe("Ada Lovelace", 0.0);
        assert_eq!(smoothed.get("Ada Lovelace"), Some(0.0));
        assert_eq!(smoothed.target("Ada Lovelace"), Some(0.0));
        assert_eq!(smoothed.len(), 1);

        // A later observation moves only the target.
        smoothed.observe("Ada Lovelace", 10.0);
        assert_eq!(smoothed.get("Ada Lovelace"), Some(0.0));
        assert_eq!(smoothed.target("Ada Lovelace"), Some(10.0));

        // Each tau-sized tick multiplies the residual by exp(-1):
        // after n steps current = 10 * (1 - exp(-n)).
        for expected in [6.321205588285577, 8.646647167633873, 9.50212931632136] {
            let advanced = smoothed.tick(SMOOTH_TAU_SEC);
            assert_eq!(advanced.len(), 1);
            assert_eq!(advanced[0].0, "Ada Lovelace");
            assert!(
                (advanced[0].1 - expected).abs() < 1e-9,
                "tick value {} != hand-computed {expected}",
                advanced[0].1
            );
            let current = smoothed.get("Ada Lovelace").expect("tracked");
            assert!((current - expected).abs() < 1e-9);
        }
        assert_eq!(smoothed.target("Ada Lovelace"), Some(10.0));
    }

    #[test]
    fn smoothed_snap_threshold_and_eventual_snap() {
        let mut smoothed = SmoothedPlayheads::new();

        // Boundary: diff exactly == threshold snaps on any valid tick.
        smoothed.observe("Ada Lovelace", 0.0);
        smoothed.observe("Ada Lovelace", SNAP_THRESHOLD_SEC);
        assert_eq!(
            smoothed.tick(0.016),
            vec![("Ada Lovelace".to_string(), SNAP_THRESHOLD_SEC)]
        );
        assert_eq!(smoothed.get("Ada Lovelace"), Some(0.05));

        // Just inside the threshold also snaps.
        smoothed.observe("Grace Hopper", 1.0);
        smoothed.observe("Grace Hopper", 1.04);
        smoothed.tick(0.016);
        assert_eq!(smoothed.get("Grace Hopper"), Some(1.04));

        // Just outside: a tiny tick creeps by
        // 0.06 * (1 - exp(-0.001 / 0.15)) ~ 0.00039867, not a snap.
        smoothed.observe("Alan Turing", 0.0);
        smoothed.observe("Alan Turing", 0.06);
        let advanced = smoothed.tick(0.001);
        let alan = advanced
            .iter()
            .find(|(name, _)| name == "Alan Turing")
            .map(|(_, value)| *value)
            .expect("Alan tracked");
        assert!((alan - 0.0003986696246979338).abs() < 1e-12, "got {alan}");
        assert!(alan > 0.0 && alan < 0.01);

        // Repeated ticks eventually cross the threshold and snap exactly.
        for _ in 0..100 {
            smoothed.tick(0.05);
        }
        assert_eq!(smoothed.get("Alan Turing"), Some(0.06));
        assert_eq!(smoothed.get("Grace Hopper"), Some(1.04));
    }

    #[test]
    fn smoothed_invalid_dt_and_invalid_observe_are_noops() {
        let mut smoothed = SmoothedPlayheads::new();
        smoothed.observe("Ada Lovelace", 0.0);
        smoothed.observe("Ada Lovelace", 10.0);

        for dt in [-1.0, 0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(smoothed.tick(dt), vec![], "dt={dt} must be a no-op");
            assert_eq!(smoothed.get("Ada Lovelace"), Some(0.0), "dt={dt}");
        }

        // Non-finite/negative targets are ignored, for existing and
        // new names alike.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -5.0] {
            smoothed.observe("Ada Lovelace", bad);
            smoothed.observe("New Peer", bad);
        }
        assert_eq!(smoothed.get("Ada Lovelace"), Some(0.0));
        assert_eq!(smoothed.target("Ada Lovelace"), Some(10.0));
        assert_eq!(smoothed.get("New Peer"), None);
        assert_eq!(smoothed.len(), 1);

        // A valid tick still advances toward the untouched target.
        let advanced = smoothed.tick(SMOOTH_TAU_SEC);
        assert_eq!(advanced.len(), 1);
        assert!((advanced[0].1 - 6.321205588285577).abs() < 1e-9);
    }

    #[test]
    fn smoothed_remove_clear_and_name_sanitizing() {
        let mut smoothed = SmoothedPlayheads::new();
        smoothed.observe("Ada Lovelace", 2.0);
        smoothed.observe("Grace Hopper", 3.0);
        smoothed.observe("Alan Turing", 4.0);
        assert_eq!(smoothed.len(), 3);

        // Names are sanitized like peer keys: padding is trimmed.
        smoothed.observe("  Grace Hopper  ", 9.0);
        assert_eq!(smoothed.target("Grace Hopper"), Some(9.0));
        assert_eq!(smoothed.get(" Grace Hopper "), Some(3.0));

        assert!(smoothed.remove("Ada Lovelace"));
        assert_eq!(smoothed.get("Ada Lovelace"), None);
        assert_eq!(smoothed.target("Ada Lovelace"), None);
        assert!(!smoothed.remove("Ada Lovelace"), "second remove is a no-op");
        assert!(!smoothed.remove("Nobody Here"));
        assert_eq!(smoothed.len(), 2);

        // Tick returns every tracked peer, sorted by name.
        let names: Vec<String> = smoothed
            .tick(0.016)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, vec!["Alan Turing".to_string(), "Grace Hopper".to_string()]);

        smoothed.clear();
        assert!(smoothed.is_empty());
        assert_eq!(smoothed.len(), 0);
        assert_eq!(smoothed.get("Grace Hopper"), None);
        assert_eq!(smoothed.tick(SMOOTH_TAU_SEC), vec![]);
    }

    #[test]
    fn session_loopback_smoothed_playheads_observe_and_tick() {
        let url = "loopback://t885-smoothed-session";
        let (a_transport, b_transport) = loopback_pair(url);
        let mut a = CollabSession::from_transport(a_transport);
        a.state
            .add_participant(Participant::with_default_color("Ada Lovelace", true));
        a.set_local_playhead_sec(2.0);
        let mut b = CollabSession::from_transport(b_transport);
        b.state
            .add_participant(Participant::with_default_color("Grace Hopper", true));

        assert_eq!(a.connect(url), Ok(()));
        assert_eq!(b.connect(url), Ok(()));

        // B's connect snapshot observes Ada at 2.0: the first
        // observation seeds the smoothed current at the target.
        b.pump();
        assert_eq!(b.peer_playhead_sec("Ada Lovelace"), Some(2.0));
        assert_eq!(b.smoothed_peer_playhead_sec("Ada Lovelace"), Some(2.0));
        assert_eq!(
            b.smoothed_peer_playhead_sec("Grace Hopper"),
            None,
            "no self-echo, so self is never smoothed"
        );
        a.pump();
        assert_eq!(a.smoothed_peer_playhead_sec("Grace Hopper"), Some(0.0));

        // Ada's raw playhead jumps to 12.0; the smoothed value
        // stays at 2.0 until ticked.
        a.sync_from_state_with_playhead(12.0);
        let ada_color = default_color_for_name("Ada Lovelace");
        assert_eq!(
            b.pump(),
            vec![CollabEvent::PresenceUpdated(presence(
                "Ada Lovelace",
                ada_color,
                12.0
            ))]
        );
        assert_eq!(b.peer_playhead_sec("Ada Lovelace"), Some(12.0));
        assert_eq!(b.smoothed_peer_playhead_sec("Ada Lovelace"), Some(2.0));

        // One tau tick: 2 + (12-2) * (1 - exp(-1)) = 8.321205588285576.
        let advanced = b.tick_peer_playheads(SMOOTH_TAU_SEC);
        assert_eq!(advanced.len(), 1);
        assert_eq!(advanced[0].0, "Ada Lovelace");
        assert!(
            (advanced[0].1 - 8.321205588285576).abs() < 1e-9,
            "got {}",
            advanced[0].1
        );
        let current = b
            .smoothed_peer_playhead_sec("Ada Lovelace")
            .expect("Ada tracked");
        assert!((current - 8.321205588285576).abs() < 1e-9);
        assert_eq!(b.peer_playhead_sec("Ada Lovelace"), Some(12.0), "raw target unchanged");

        // Invalid dt through the session is an empty no-op.
        assert_eq!(b.tick_peer_playheads(-1.0), vec![]);
        let after_bad_dt = b
            .smoothed_peer_playhead_sec("Ada Lovelace")
            .expect("Ada tracked");
        assert!((after_bad_dt - 8.321205588285576).abs() < 1e-9);

        // Presence naming the local user records neither a raw nor
        // a smoothed peer playhead.
        b.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Grace Hopper",
            "#12a594",
            99.0,
        )));
        assert_eq!(b.smoothed_peer_playhead_sec("Grace Hopper"), None);
        assert_eq!(b.peer_playhead_sec("Grace Hopper"), None);

        // Disconnect clears B's smoothed map; A receiving the leave
        // drops Grace's smoothed entry.
        b.disconnect();
        assert_eq!(b.smoothed_peer_playhead_sec("Ada Lovelace"), None);
        assert_eq!(b.peer_playhead_sec("Ada Lovelace"), None);
        assert_eq!(
            a.pump(),
            vec![CollabEvent::ParticipantLeft("Grace Hopper".to_string())]
        );
        assert_eq!(a.smoothed_peer_playhead_sec("Grace Hopper"), None);
        assert_eq!(a.tick_peer_playheads(SMOOTH_TAU_SEC), vec![]);
        a.disconnect();
    }

    #[test]
    fn session_peer_playheads_snapshot_empty_sorted_and_smoothed_current() {
        let mut session = CollabSession::websocket_stub();
        session
            .state
            .add_participant(Participant::with_default_color("Grace Hopper", true));

        // Empty session: no tracked peers, empty snapshot.
        assert_eq!(session.peer_playheads_snapshot(), vec![]);

        // Observe peers out of alphabetical order (insertion
        // order here is Katherine, Ada, Alan).
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Katherine Johnson",
            "#e5484d",
            9.0,
        )));
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Ada Lovelace",
            "#30a46c",
            2.0,
        )));
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Alan Turing",
            "#f76b15",
            4.0,
        )));

        // Snapshot is sorted by name and carries each peer's
        // smoothed `current` (seeded at the first target); the
        // pre-existing single smoothed lookup agrees with it.
        // Self (Grace) is never tracked.
        assert_eq!(
            session.peer_playheads_snapshot(),
            vec![
                ("Ada Lovelace".to_string(), 2.0),
                ("Alan Turing".to_string(), 4.0),
                ("Katherine Johnson".to_string(), 9.0),
            ]
        );
        assert_eq!(session.smoothed_peer_playhead_sec("Ada Lovelace"), Some(2.0));

        // A later report moves Ada's raw target to 12.0 only: the
        // snapshot still shows the smoothed current, while the
        // raw `peer_playhead_sec` lookup returns the new target.
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Ada Lovelace",
            "#30a46c",
            12.0,
        )));
        assert_eq!(session.peer_playhead_sec("Ada Lovelace"), Some(12.0));
        assert_eq!(session.smoothed_peer_playhead_sec("Ada Lovelace"), Some(2.0));
        let snapshot = session.peer_playheads_snapshot();
        assert_eq!(snapshot[0], ("Ada Lovelace".to_string(), 2.0));

        // Taking a snapshot never advances the values.
        assert_eq!(session.peer_playheads_snapshot(), snapshot);

        // After a tick the snapshot reflects the advanced current
        // (2 + 10 * (1 - exp(-1))), still sorted, matching the
        // values `tick_peer_playheads` returned.
        let advanced = session.tick_peer_playheads(SMOOTH_TAU_SEC);
        let after = session.peer_playheads_snapshot();
        assert_eq!(after, advanced);
        assert_eq!(after.len(), 3);
        assert_eq!(after[0].0, "Ada Lovelace");
        assert!(
            (after[0].1 - 8.321205588285576).abs() < 1e-9,
            "got {}",
            after[0].1
        );
        assert_eq!(after[1], ("Alan Turing".to_string(), 4.0));
        assert_eq!(after[2], ("Katherine Johnson".to_string(), 9.0));
    }

    #[test]
    fn session_peer_names_and_participant_count_exclude_self_sorted() {
        let mut session = CollabSession::websocket_stub();

        // Empty session (and a session listing only self): no peers.
        assert_eq!(session.peer_names(), Vec::<String>::new());
        assert_eq!(session.participant_count(), 0);
        session
            .state
            .add_participant(Participant::with_default_color("Grace Hopper", true));
        assert_eq!(session.peer_names(), Vec::<String>::new(), "only self is not a peer");
        assert_eq!(session.participant_count(), 0);

        // Peers out of alphabetical order, mirroring the T1987
        // snapshot fixture: two via presence, Alan via a bare join
        // (no playhead recorded, but still a roster peer).
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Katherine Johnson",
            "#e5484d",
            9.0,
        )));
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Ada Lovelace",
            "#30a46c",
            2.0,
        )));
        session.apply_event(&joined("Alan Turing", "#f76b15"));
        assert_eq!(session.peer_playhead_sec("Alan Turing"), None);

        // Sorted ascending, self (Grace) excluded, count agrees.
        assert_eq!(
            session.peer_names(),
            vec![
                "Ada Lovelace".to_string(),
                "Alan Turing".to_string(),
                "Katherine Johnson".to_string(),
            ]
        );
        assert_eq!(session.participant_count(), 3);
        assert_eq!(session.participant_count(), session.peer_names().len());

        // Presence naming the local user updates the self entry; it
        // never lists self as a peer.
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Grace Hopper",
            "#12a594",
            99.0,
        )));
        assert_eq!(session.participant_count(), 3);
        assert!(!session.peer_names().contains(&"Grace Hopper".to_string()));

        // A leave removes exactly that peer from the listing.
        session.apply_event(&CollabEvent::ParticipantLeft("Ada Lovelace".to_string()));
        assert_eq!(
            session.peer_names(),
            vec![
                "Alan Turing".to_string(),
                "Katherine Johnson".to_string(),
            ]
        );
        assert_eq!(session.participant_count(), 2);

        // Disconnect drops remote roster entries (keeping self).
        session.disconnect();
        assert_eq!(session.peer_names(), Vec::<String>::new());
        assert_eq!(session.participant_count(), 0);

        // With no self participant seeded, every roster entry is a
        // peer (self is the `is_self` flag, not a session field).
        let mut no_self = CollabSession::websocket_stub();
        no_self
            .state
            .add_participant(Participant::with_default_color("Zoe Zebra", false));
        no_self
            .state
            .add_participant(Participant::with_default_color("Bob Smith", false));
        assert_eq!(
            no_self.peer_names(),
            vec!["Bob Smith".to_string(), "Zoe Zebra".to_string()]
        );
        assert_eq!(no_self.participant_count(), 2);

        // Directly seeded dirty names canonicalize like presence
        // identity names (trimmed; blank -> "Unknown").
        let mut dirty = CollabSession::websocket_stub();
        dirty.state.add_participant(Participant::new(
            "  Katherine Johnson  ",
            "#e5484d",
            false,
        ));
        dirty
            .state
            .add_participant(Participant::new("", "#e5484d", false));
        assert_eq!(
            dirty.peer_names(),
            vec!["Katherine Johnson".to_string(), "Unknown".to_string()]
        );
        assert_eq!(dirty.participant_count(), 2);
    }

    #[test]
    fn session_presence_count_includes_self_mirroring_participant_count() {
        // Mirrors the T2027 `session_peer_names_and_participant_count`
        // fixtures on the websocket stub: `presence_count` is
        // `participant_count` plus one iff a self participant is
        // present.
        let mut session = CollabSession::websocket_stub();

        // Empty session: no self, no peers.
        assert_eq!(session.participant_count(), 0);
        assert_eq!(session.presence_count(), 0);

        // Only self (Grace Hopper): excluded from
        // `participant_count`, included in `presence_count`.
        session
            .state
            .add_participant(Participant::with_default_color("Grace Hopper", true));
        assert_eq!(session.participant_count(), 0);
        assert_eq!(session.presence_count(), 1);

        // Same three peers as T2027 (two via presence, Alan via a
        // bare join): peers add on top of self.
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Katherine Johnson",
            "#e5484d",
            9.0,
        )));
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Ada Lovelace",
            "#30a46c",
            2.0,
        )));
        session.apply_event(&joined("Alan Turing", "#f76b15"));
        assert_eq!(session.participant_count(), 3);
        assert_eq!(session.presence_count(), 4);
        assert_eq!(
            session.presence_count(),
            session.participant_count() + 1,
            "self present adds exactly one"
        );

        // Presence naming the local user updates self; it is never
        // a peer, so neither count moves.
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Grace Hopper",
            "#12a594",
            99.0,
        )));
        assert_eq!(session.participant_count(), 3);
        assert_eq!(session.presence_count(), 4);

        // A leave removes exactly that peer from both counts.
        session.apply_event(&CollabEvent::ParticipantLeft("Ada Lovelace".to_string()));
        assert_eq!(session.participant_count(), 2);
        assert_eq!(session.presence_count(), 3);

        // Disconnect drops remote roster entries (keeping self).
        session.disconnect();
        assert_eq!(session.participant_count(), 0);
        assert_eq!(session.presence_count(), 1);

        // With no self participant seeded, `presence_count` equals
        // `participant_count` (mirrors the T2027 `no_self` fixture).
        let mut no_self = CollabSession::websocket_stub();
        no_self
            .state
            .add_participant(Participant::with_default_color("Zoe Zebra", false));
        no_self
            .state
            .add_participant(Participant::with_default_color("Bob Smith", false));
        assert_eq!(no_self.participant_count(), 2);
        assert_eq!(no_self.presence_count(), 2);
        assert_eq!(no_self.presence_count(), no_self.participant_count());

        // Directly seeded dirty names (mirrors the T2027 `dirty`
        // fixture): presence-counted like any other non-self peer.
        let mut dirty = CollabSession::websocket_stub();
        dirty.state.add_participant(Participant::new(
            "  Katherine Johnson  ",
            "#e5484d",
            false,
        ));
        dirty
            .state
            .add_participant(Participant::new("", "#e5484d", false));
        assert_eq!(dirty.participant_count(), 2);
        assert_eq!(dirty.presence_count(), 2);

        // Duplicate `is_self` entries collapse to the single
        // boolean self term of the documented formula: both are
        // excluded from `participant_count`, and presence adds one.
        let mut duplicate_self = CollabSession::websocket_stub();
        duplicate_self
            .state
            .add_participant(Participant::with_default_color("Grace Hopper", true));
        duplicate_self
            .state
            .add_participant(Participant::with_default_color("Second Self", true));
        duplicate_self
            .state
            .add_participant(Participant::with_default_color("Zoe Zebra", false));
        assert_eq!(duplicate_self.participant_count(), 1);
        assert_eq!(duplicate_self.presence_count(), 2);
    }

    #[test]
    fn session_self_playhead_and_display_name_require_self_participant() {
        // No self participant (empty stub session): no self
        // playhead and the "Unknown" fallback, even after a local
        // playhead is set. Mirrors the T2027 `no_self` fixture.
        let mut no_self = CollabSession::websocket_stub();
        assert_eq!(no_self.self_playhead_sec(), None);
        assert_eq!(no_self.self_display_name(), UNKNOWN_DISPLAY_NAME.to_string());
        no_self.set_local_playhead_sec(9.0);
        assert_eq!(no_self.self_playhead_sec(), None);
        no_self
            .state
            .add_participant(Participant::with_default_color("Zoe Zebra", false));
        assert_eq!(no_self.self_playhead_sec(), None);
        assert_eq!(no_self.self_display_name(), "Unknown");

        // With a self participant: the sanitized local playhead
        // (`0.0` until set) and the sanitized display name.
        // Mirrors the T2027 Grace Hopper self fixture.
        let mut session = CollabSession::websocket_stub();
        session
            .state
            .add_participant(Participant::with_default_color("Grace Hopper", true));
        assert_eq!(session.self_playhead_sec(), Some(0.0));
        assert_eq!(session.self_display_name(), "Grace Hopper");
        session.set_local_playhead_sec(7.5);
        assert_eq!(session.self_playhead_sec(), Some(7.5));
        assert_eq!(
            session.self_playhead_sec(),
            Some(session.local_playhead_sec())
        );
        for dirty_sec in [-3.0, f64::NAN, f64::INFINITY] {
            session.set_local_playhead_sec(dirty_sec);
            assert_eq!(session.self_playhead_sec(), Some(0.0), "sec={dirty_sec}");
        }

        // Directly seeded dirty/blank self names sanitize like
        // display names (collapsed spacing, controls stripped,
        // blank -> "Unknown").
        let mut dirty = CollabSession::websocket_stub();
        dirty.state.add_participant(Participant::new(
            "  Grace   Hopper\u{0001} ",
            "#12a594",
            true,
        ));
        dirty.set_local_playhead_sec(2.0);
        assert_eq!(dirty.self_display_name(), "Grace Hopper");
        assert_eq!(dirty.self_playhead_sec(), Some(2.0));

        let mut blank = CollabSession::websocket_stub();
        blank.state.add_participant(Participant::new("", "#12a594", true));
        assert_eq!(blank.self_display_name(), UNKNOWN_DISPLAY_NAME.to_string());
        assert_eq!(blank.self_playhead_sec(), Some(0.0));
    }

    #[test]
    fn session_local_participant_and_is_local_participant_require_self() {
        // No self participant (empty stub session): no local
        // participant, and no name -- not even blank -- is local.
        // Mirrors the T2027/T2085 `no_self` fixture.
        let mut no_self = CollabSession::websocket_stub();
        assert_eq!(no_self.local_participant(), None);
        assert!(!no_self.is_local_participant("Grace Hopper"));
        assert!(!no_self.is_local_participant(""));
        assert!(!no_self.is_local_participant("Unknown"));
        no_self
            .state
            .add_participant(Participant::with_default_color("Zoe Zebra", false));
        assert_eq!(no_self.local_participant(), None);
        assert!(!no_self.is_local_participant("Zoe Zebra"));
        assert!(!no_self.is_local_participant(""));

        // Only self (Grace Hopper), as in T2027: the accessor
        // returns that roster entry (agreeing with
        // `PresenceState::self_participant`) and only its name,
        // under presence-name sanitization, is local.
        let mut session = CollabSession::websocket_stub();
        session
            .state
            .add_participant(Participant::with_default_color("Grace Hopper", true));
        let expected_self = Participant::with_default_color("Grace Hopper", true);
        assert_eq!(session.local_participant(), Some(&expected_self));
        assert_eq!(session.local_participant(), session.state.self_participant());
        assert_eq!(
            session.local_participant().map(|p| p.name.as_str()),
            Some("Grace Hopper")
        );
        assert!(session.local_participant().is_some_and(|p| p.is_self));
        assert!(session.is_local_participant("Grace Hopper"));
        assert!(session.is_local_participant("  Grace Hopper\u{0001} "));
        assert!(session.is_local_participant("\tGrace Hopper\n"));
        assert!(!session.is_local_participant("grace hopper"));
        // Internal spacing is preserved by `sanitize_presence_name`.
        assert!(!session.is_local_participant("Grace  Hopper"));
        assert!(!session.is_local_participant("Grace Hoppe"));
        assert!(!session.is_local_participant(""));

        // Same three peers as T2027 (two via presence, Alan via a
        // bare join): peers are never local.
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Katherine Johnson",
            "#e5484d",
            9.0,
        )));
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Ada Lovelace",
            "#30a46c",
            2.0,
        )));
        session.apply_event(&joined("Alan Turing", "#f76b15"));
        assert_eq!(
            session.local_participant().map(|p| p.name.as_str()),
            Some("Grace Hopper")
        );
        assert!(!session.is_local_participant("Ada Lovelace"));
        assert!(!session.is_local_participant("Alan Turing"));
        assert!(!session.is_local_participant("Katherine Johnson"));

        // Presence naming the local user updates self; it stays
        // the local participant (never a peer).
        session.apply_event(&CollabEvent::PresenceUpdated(presence(
            "Grace Hopper",
            "#12a594",
            99.0,
        )));
        assert!(session.is_local_participant("Grace Hopper"));
        assert_eq!(
            session.local_participant().map(|p| p.color.as_str()),
            Some("#12a594")
        );

        // A remote leave naming self never removes the local user.
        session.apply_event(&CollabEvent::ParticipantLeft("Grace Hopper".to_string()));
        assert_eq!(
            session.local_participant().map(|p| p.name.as_str()),
            Some("Grace Hopper")
        );
        assert!(session.is_local_participant("Grace Hopper"));

        // Disconnect drops remote roster entries (keeping self).
        session.disconnect();
        assert_eq!(
            session.local_participant().map(|p| p.name.as_str()),
            Some("Grace Hopper")
        );
        assert!(session.is_local_participant("Grace Hopper"));
        assert!(!session.is_local_participant("Ada Lovelace"));

        // Directly seeded dirty self name: stored unchanged by
        // `local_participant`, matched only after both sides are
        // sanitized as presence names (trimmed, controls
        // dropped, internal spacing preserved).
        let mut dirty = CollabSession::websocket_stub();
        dirty.state.add_participant(Participant::new(
            "  Grace   Hopper\u{0001} ",
            "#12a594",
            true,
        ));
        assert_eq!(
            dirty.local_participant().map(|p| p.name.as_str()),
            Some("  Grace   Hopper\u{0001} ")
        );
        assert!(dirty.is_local_participant("Grace   Hopper"));
        assert!(dirty.is_local_participant("  Grace   Hopper\u{0001} "));
        assert!(!dirty.is_local_participant("Grace Hopper"));

        // A blank self name sanitizes to `"Unknown"` on both
        // sides, so blank/controls-only/`"Unknown"` inputs are
        // local (mirroring the presence identity key).
        let mut blank = CollabSession::websocket_stub();
        blank.state.add_participant(Participant::new("", "#12a594", true));
        assert_eq!(
            blank.local_participant().map(|p| p.name.as_str()),
            Some("")
        );
        assert!(blank.is_local_participant(""));
        assert!(blank.is_local_participant("   "));
        assert!(blank.is_local_participant("\u{0001}"));
        assert!(blank.is_local_participant("Unknown"));
        assert!(!blank.is_local_participant("Grace Hopper"));

        // Duplicate `is_self` entries: the first wins (the `find`
        // in `PresenceState::self_participant` this delegates to).
        let mut duplicate_self = CollabSession::websocket_stub();
        duplicate_self
            .state
            .add_participant(Participant::with_default_color("Grace Hopper", true));
        duplicate_self
            .state
            .add_participant(Participant::with_default_color("Second Self", true));
        assert_eq!(
            duplicate_self.local_participant().map(|p| p.name.as_str()),
            Some("Grace Hopper")
        );
        assert!(duplicate_self.is_local_participant("Grace Hopper"));
        assert!(!duplicate_self.is_local_participant("Second Self"));
    }

    // -- websocket wire protocol (T922 Phase P0) ------------------------------

    fn wire_peer(
        client_id: &str,
        name: &str,
        color: &str,
        playhead_sec: f64,
    ) -> WirePeer {
        WirePeer::new(client_id, name, color, playhead_sec)
    }

    #[test]
    fn collab_identity_sanitizes_and_redacts_key_in_debug() {
        let identity = CollabIdentity::new(
            "  c-abc\u{0001}  ",
            "  editor-secret-key  ",
            "  Ada Lovelace  ",
            "#E5484D",
        );
        assert_eq!(identity.client_id, "c-abc");
        assert_eq!(identity.key, "editor-secret-key");
        assert_eq!(identity.name, "Ada Lovelace");
        assert_eq!(identity.color, "#e5484d");
        assert!(identity.has_key());

        // Blank identity: client falls back to "anon", the key
        // stays blank (no invented credential), and the name/colour
        // follow the T718 sanitisers.
        let blank = CollabIdentity::new("   ", "", "\n\t ", "junk");
        assert_eq!(blank.client_id, ANON_CLIENT_ID);
        assert_eq!(blank.client_id, "anon");
        assert_eq!(blank.key, "");
        assert!(!blank.has_key());
        assert_eq!(blank.name, "Unknown");
        assert_eq!(blank.color, default_color_for_name("Unknown"));
        assert_eq!(CollabIdentity::default(), blank);

        // A dirty struct literal sanitizes the same way, in copy
        // and in place.
        let mut literal = CollabIdentity {
            client_id: "  c-xyz ".to_string(),
            key: " k ".to_string(),
            name: "  Grace ".to_string(),
            color: "nope".to_string(),
        };
        assert_eq!(literal.sanitized().color, default_color_for_name("Grace"));
        literal.sanitize();
        assert_eq!(literal.client_id, "c-xyz");
        assert_eq!(literal.key, "k");

        // Debug must never leak the capability key.
        let debug = format!("{identity:?}");
        assert!(!debug.contains("editor-secret-key"), "debug={debug}");
        assert!(debug.contains("<redacted>"), "debug={debug}");
        assert!(debug.contains("c-abc"), "debug={debug}");
    }

    #[test]
    fn hello_presence_and_ping_frames_are_exact_web_golden_strings() {
        // hello: exactly {type, clientId, name, color, key,
        // lastSeq:null} (protocol.ts:80 / design §4.1).
        let identity = CollabIdentity::new(
            "c-0123456789abcdef0123456789abcdef",
            "editor-key-123",
            "Ada Lovelace",
            "#E5484D",
        );
        assert_eq!(
            hello_frame(&identity),
            "{\"type\":\"hello\",\"clientId\":\"c-0123456789abcdef0123456789abcdef\",\
             \"name\":\"Ada Lovelace\",\"color\":\"#e5484d\",\"key\":\"editor-key-123\",\
             \"lastSeq\":null}"
        );
        // Reconnect bookkeeping: lastSeq is the tracked seq (§5.4).
        assert_eq!(
            hello_frame_with_last_seq(&identity, Some(42)),
            "{\"type\":\"hello\",\"clientId\":\"c-0123456789abcdef0123456789abcdef\",\
             \"name\":\"Ada Lovelace\",\"color\":\"#e5484d\",\"key\":\"editor-key-123\",\
             \"lastSeq\":42}"
        );
        // A dirty literal is sanitized inside the frame builder.
        let dirty = CollabIdentity {
            client_id: "  ".to_string(),
            key: "  k  ".to_string(),
            name: "  ".to_string(),
            color: "junk".to_string(),
        };
        assert_eq!(
            hello_frame(&dirty),
            format!(
                "{{\"type\":\"hello\",\"clientId\":\"anon\",\"name\":\"Unknown\",\
                 \"color\":\"{}\",\"key\":\"k\",\"lastSeq\":null}}",
                default_color_for_name("Unknown")
            )
        );

        // presence: exactly {type, presence:{playhead, selection,
        // sequenceId}} (protocol.ts:83 / design §4.1); the client id
        // argument is deliberately not emitted (see fn docs).
        let frame = presence_frame(&presence("Ada Lovelace", "#e5484d", 12.5), "c-abc");
        assert_eq!(
            frame,
            "{\"type\":\"presence\",\"presence\":{\"playhead\":12.5,\"selection\":[],\"sequenceId\":null}}"
        );
        assert!(!frame.contains("clientId"), "frame={frame}");
        assert!(
            !frame.contains("Ada"),
            "name/colour live only in hello, frame={frame}"
        );
        // Dirty updates sanitize (NaN playhead -> 0.0).
        assert_eq!(
            presence_frame(&presence("Ada", "#e5484d", f64::NAN), "c-abc"),
            "{\"type\":\"presence\",\"presence\":{\"playhead\":0.0,\"selection\":[],\"sequenceId\":null}}"
        );
        // With selection/sequence the real sanitized values ride
        // the frame (empty stayed `[]`/`null` above).
        assert_eq!(
            presence_frame(
                &presence_from_state(
                    "Ada Lovelace",
                    "#e5484d",
                    12.5,
                    vec!["clip-1".to_string(), "clip-2".to_string()],
                    Some("seq-9".to_string()),
                ),
                "c-abc"
            ),
            "{\"type\":\"presence\",\"presence\":{\"playhead\":12.5,\"selection\":[\"clip-1\",\"clip-2\"],\"sequenceId\":\"seq-9\"}}"
        );
        // A dirty literal's selection/sequence sanitize in-frame.
        assert_eq!(
            presence_frame(
                &PresenceUpdate {
                    name: "Ada".to_string(),
                    color: "#e5484d".to_string(),
                    playhead_sec: 1.0,
                    selection: vec![
                        "  clip-1\u{0001} ".to_string(),
                        "clip-1".to_string(),
                        "  ".to_string(),
                    ],
                    sequence_id: Some("  seq-9  ".to_string()),
                },
                "c-abc"
            ),
            "{\"type\":\"presence\",\"presence\":{\"playhead\":1.0,\"selection\":[\"clip-1\"],\"sequenceId\":\"seq-9\"}}"
        );

        // ping: exactly {type}.
        assert_eq!(ping_frame(), "{\"type\":\"ping\"}");
        assert_eq!(COLLAB_WIRE_PROTOCOL_VERSION, 1);
    }

    #[test]
    fn parse_wire_message_welcome_peers_error_and_pong() {
        // welcome: the snapshot payload is carried verbatim
        // (slice 1), the incomplete ops tail entry is skipped,
        // locks are discarded, the nested PeerInfo flattens, a
        // null playhead maps to 0.0, and fields are sanitized.
        let welcome = r##"{"type":"welcome","clientId":"c-me","role":"editor","seq":123,"snapshot":{"seq":0,"project":{"title":"discarded"}},"ops":[{"seq":123,"actions":[{"type":"x"}]}],"peers":[{"clientId":"c-me","user":{"id":"u-me","name":"Me Myself","color":"#12a594"},"role":"editor","presence":{"playhead":1.5,"selection":[],"sequenceId":null}},{"clientId":"c-ada","user":{"id":"u-ada","name":"  Ada Lovelace  ","color":"#E5484D"},"role":"viewer","presence":{"playhead":12.5,"selection":["clip-1"],"sequenceId":"seq-9"}},{"clientId":"c-grace","user":{"id":"u-grace","name":"Grace Hopper","color":"junk"},"role":"editor","presence":{"playhead":null,"selection":[],"sequenceId":null}}],"locks":[{"resource":"clip:1"}],"needsInit":false,"futureField":{"ignored":true}}"##;
        match parse_wire_message(welcome) {
            CollabWireEvent::Welcome {
                client_id,
                role,
                seq,
                snapshot,
                ops,
                peers,
                needs_init,
            } => {
                assert_eq!(client_id, "c-me");
                assert_eq!(role, "editor");
                assert_eq!(seq, 123);
                assert!(!needs_init);
                let snap = snapshot.expect("snapshot carried");
                assert_eq!(snap.seq, 0);
                assert_eq!(snap.project["title"], serde_json::json!("discarded"));
                assert!(ops.is_empty(), "incomplete tail op skipped: {ops:?}");
                assert_eq!(
                    peers,
                    vec![
                        wire_peer("c-me", "Me Myself", "#12a594", 1.5),
                        // Ada's nested selection/sequenceId are
                        // carried (previously dropped).
                        wire_peer("c-ada", "Ada Lovelace", "#e5484d", 12.5).with_selection(
                            vec!["clip-1".to_string()],
                        ).with_sequence_id(Some("seq-9".to_string())),
                        wire_peer(
                            "c-grace",
                            "Grace Hopper",
                            default_color_for_name("Grace Hopper"),
                            0.0,
                        ),
                    ]
                );
            }
            other => panic!("expected Welcome, got {other:?}"),
        }

        // needsInit: a present true survives; a missing one is false.
        match parse_wire_message(
            r#"{"type":"welcome","clientId":"c-me","role":"editor","seq":0,"ops":[],"peers":[],"locks":[],"needsInit":true}"#,
        ) {
            CollabWireEvent::Welcome { needs_init: true, seq: 0, peers, .. } => {
                assert!(peers.is_empty());
            }
            other => panic!("expected Welcome(needsInit), got {other:?}"),
        }
        match parse_wire_message(r#"{"type":"welcome","clientId":"c-me","seq":7}"#) {
            CollabWireEvent::Welcome {
                client_id,
                role,
                seq,
                snapshot,
                ops,
                peers,
                needs_init,
            } => {
                assert_eq!(client_id, "c-me");
                assert_eq!(role, "");
                assert_eq!(seq, 7);
                assert_eq!(snapshot, None);
                assert!(ops.is_empty());
                assert!(peers.is_empty());
                assert!(!needs_init);
            }
            other => panic!("expected sparse Welcome, got {other:?}"),
        }

        // peers: full list, order preserved as sent; entries
        // without a clientId are skipped, flat aliases accepted.
        let peers_frame = r##"{"type":"peers","peers":[{"clientId":"c-bob","user":{"id":"u-bob","name":"Bob","color":"#30a46c"},"role":"editor","presence":{"playhead":3.0,"selection":[],"sequenceId":null}},{"user":{"name":"No Id","color":"#000000"},"presence":{}},{"client_id":"c-flat","name":"Flat Peer","color":"#3e63dd","playhead_sec":4.25}]}"##;
        match parse_wire_message(peers_frame) {
            CollabWireEvent::Peers { peers } => {
                assert_eq!(
                    peers,
                    vec![
                        wire_peer("c-bob", "Bob", "#30a46c", 3.0),
                        wire_peer("c-flat", "Flat Peer", "#3e63dd", 4.25),
                    ]
                );
            }
            other => panic!("expected Peers, got {other:?}"),
        }

        // error: string code per protocol.ts:110, sanitized.
        assert_eq!(
            parse_wire_message(
                r#"{"type":"error","code":"forbidden","message":"  bad invite key  "}"#
            ),
            CollabWireEvent::Error {
                code: "forbidden".to_string(),
                message: "bad invite key".to_string(),
            }
        );
        // A numeric code is stringified rather than failing.
        assert_eq!(
            parse_wire_message(r#"{"type":"error","code":4403,"message":"nope"}"#),
            CollabWireEvent::Error {
                code: "4403".to_string(),
                message: "nope".to_string(),
            }
        );

        // pong, with unknown extra fields tolerated.
        assert_eq!(
            parse_wire_message(r#"{"type":"pong","extra":1}"#),
            CollabWireEvent::Pong
        );
        assert!(parse_wire_message(r#"{"type":"pong"}"#).is_pong());
    }

    #[test]
    fn parse_wire_message_unknown_and_malformed_never_panic() {
        // Unknown type: raw frame preserved.
        let op_frame = r#"{"type":"op","op":{"seq":9,"clientId":"c-x"}}"#;
        assert_eq!(
            parse_wire_message(op_frame),
            CollabWireEvent::Unknown(op_frame.to_string())
        );
        // Missing / non-string type, non-object JSON, and malformed
        // JSON all land in Unknown with the raw text.
        for raw in [
            r#"{"hello":1}"#,
            r#"{"type":42}"#,
            "[1,2,3]",
            "\"just a string\"",
            "null",
            "",
            "not json {",
            "{",
        ] {
            assert_eq!(
                parse_wire_message(raw),
                CollabWireEvent::Unknown(raw.to_string()),
                "raw={raw:?}"
            );
        }
        // Over-long raw frames truncate at MAX_UNKNOWN_WIRE_CHARS.
        let long = "x".repeat(2000);
        match parse_wire_message(&long) {
            CollabWireEvent::Unknown(text) => {
                assert_eq!(text.chars().count(), MAX_UNKNOWN_WIRE_CHARS);
                assert_eq!(text, "x".repeat(MAX_UNKNOWN_WIRE_CHARS));
            }
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    #[test]
    fn parse_wire_message_op_and_welcome_snapshot_ops() {
        // A complete sequenced op decodes typed (slice 1) instead
        // of folding to Unknown.
        let op_frame = r#"{"type":"op","op":{"opId":"c-web:4:zz","baseSeq":3,"actions":[{"type":"clip/add","id":"act-1","timestamp":1700000000000,"params":{"trackId":"track-1","mediaId":"media-1","startTime":2.0,"clipId":"clip-new"}}],"touches":["clip:clip-new","track:track-1"],"locks":[],"seq":4,"clientId":"c-web","userId":"u-web","at":1700000000001}}"#;
        match parse_wire_message(op_frame) {
            CollabWireEvent::Op { op } => {
                assert_eq!(op.seq, 4);
                assert_eq!(op.client_id, "c-web");
                assert_eq!(op.user_id, "u-web");
                assert_eq!(op.op.op_id, "c-web:4:zz");
                assert_eq!(op.op.base_seq, 3);
                assert_eq!(op.op.actions.len(), 1);
                let action = &op.op.actions[0];
                assert_eq!(action.action_type, "clip/add");
                assert_eq!(action.id, "act-1");
                assert_eq!(action.timestamp, 1_700_000_000_000);
                assert_eq!(action.params["clipId"], serde_json::json!("clip-new"));
                assert_eq!(action.params["startTime"], serde_json::json!(2.0));
            }
            other => panic!("expected Op, got {other:?}"),
        }

        // Handled frames are never truncated: a >1024-char params
        // payload survives whole (the cap is Unknown-only).
        let long_id = "clip-".to_string() + &"x".repeat(1500);
        let long_frame = format!(
            r#"{{"type":"op","op":{{"opId":"o","baseSeq":0,"actions":[{{"type":"clip/remove","id":"a1","timestamp":1,"params":{{"clipId":"{long_id}"}}}}],"touches":[],"locks":[],"seq":1,"clientId":"c","userId":"u","at":2}}}}"#
        );
        match parse_wire_message(&long_frame) {
            CollabWireEvent::Op { op } => {
                let clip_id = op.op.actions[0].params["clipId"].as_str().expect("clipId");
                assert_eq!(clip_id, long_id.as_str(), "long params survive whole");
                assert!(long_frame.chars().count() > MAX_UNKNOWN_WIRE_CHARS);
            }
            other => panic!("expected long Op, got {other:?}"),
        }
        // Regression (T2271): the same long frame with trailing
        // garbage after the closing brace is malformed JSON and
        // must stay Unknown (truncated), never a fake Op.
        let trailing_garbage = format!("{long_frame})");
        match parse_wire_message(&trailing_garbage) {
            CollabWireEvent::Unknown(text) => {
                assert_eq!(text.chars().count(), MAX_UNKNOWN_WIRE_CHARS);
                assert_eq!(
                    text,
                    trailing_garbage
                        .chars()
                        .take(MAX_UNKNOWN_WIRE_CHARS)
                        .collect::<String>()
                );
            }
            other => panic!("expected Unknown for trailing garbage, got {other:?}"),
        }

        // welcome: snapshot + a well-formed ops tail both decode;
        // the project value is carried untruncated.
        let welcome = r#"{"type":"welcome","clientId":"c-me","role":"editor","seq":11,"snapshot":{"seq":10,"project":{"id":"p1","name":"Room"}},"ops":[{"opId":"c-web:1:q","baseSeq":10,"actions":[],"touches":[],"locks":[],"seq":11,"clientId":"c-web","userId":"u-web","at":7}],"peers":[],"needsInit":false}"#;
        match parse_wire_message(welcome) {
            CollabWireEvent::Welcome {
                seq,
                snapshot,
                ops,
                needs_init,
                ..
            } => {
                assert_eq!(seq, 11);
                assert!(!needs_init);
                let snap = snapshot.expect("snapshot");
                assert_eq!(snap.seq, 10);
                assert_eq!(snap.project["name"], serde_json::json!("Room"));
                assert_eq!(ops.len(), 1);
                assert_eq!(ops[0].seq, 11);
                assert_eq!(ops[0].op.base_seq, 10);
            }
            other => panic!("expected Welcome, got {other:?}"),
        }

        // A snapshot without a project field is no snapshot; an
        // `op` frame missing its payload folds to Unknown.
        match parse_wire_message(
            r#"{"type":"welcome","clientId":"c-me","seq":1,"snapshot":{"seq":1}}"#,
        ) {
            CollabWireEvent::Welcome { snapshot, .. } => {
                assert_eq!(snapshot, None);
            }
            other => panic!("expected Welcome, got {other:?}"),
        }
        let bare = r#"{"type":"op"}"#;
        assert_eq!(
            parse_wire_message(bare),
            CollabWireEvent::Unknown(bare.to_string())
        );
    }

    #[test]
    fn note_seq_hint_only_advances_contiguously() {
        let mut hint = None;
        note_seq_hint(&mut hint, 5);
        assert_eq!(hint, None, "no base: nothing claimed");
        hint = Some(10); // snapshot seq lands (worker re-base)
        note_seq_hint(&mut hint, 10);
        assert_eq!(hint, Some(10), "duplicate holds");
        note_seq_hint(&mut hint, 12);
        assert_eq!(hint, Some(10), "gap holds");
        note_seq_hint(&mut hint, 11);
        assert_eq!(hint, Some(11));
        note_seq_hint(&mut hint, 12);
        assert_eq!(hint, Some(12));
        // T3114 (B1-T1(a)): forgetting the hint makes the next
        // reconnect hello `lastSeq: null` again; idempotent and a
        // no-op when already unset.
        reset_seq_hint(&mut hint);
        assert_eq!(hint, None, "reset forgets the applied seq");
        reset_seq_hint(&mut hint);
        assert_eq!(hint, None, "reset is idempotent");
        // A fresh snapshot base after the reset re-bases normally.
        hint = Some(20);
        note_seq_hint(&mut hint, 21);
        assert_eq!(hint, Some(21));
    }

    #[test]
    fn diff_peers_join_leave_update_rename_and_no_change() {
        let ada = wire_peer("c-ada", "Ada Lovelace", "#e5484d", 1.0);
        let bob = wire_peer("c-bob", "Bob Smith", "#30a46c", 2.0);

        // No change (dirty-but-equivalent spellings sanitize to the
        // same peer): no events -- the anti-storm rule (§5.3).
        let dirty_ada = WirePeer {
            client_id: "  c-ada ".to_string(),
            name: " Ada Lovelace ".to_string(),
            color: "#E5484D".to_string(),
            playhead_sec: 1.0,
            selection: Vec::new(),
            sequence_id: None,
        };
        assert_eq!(diff_peers(&[ada.clone()], &[dirty_ada]), vec![]);
        assert_eq!(diff_peers(&[], &[]), vec![]);

        // Join: Joined + PresenceUpdated.
        assert_eq!(
            diff_peers(&[], &[ada.clone()]),
            vec![
                joined("Ada Lovelace", "#e5484d"),
                CollabEvent::PresenceUpdated(presence("Ada Lovelace", "#e5484d", 1.0)),
            ]
        );

        // Leave: Left(name) only.
        assert_eq!(
            diff_peers(&[ada.clone(), bob.clone()], &[ada.clone()]),
            vec![CollabEvent::ParticipantLeft("Bob Smith".to_string())]
        );

        // Playhead-only update: PresenceUpdated only.
        let moved = wire_peer("c-ada", "Ada Lovelace", "#e5484d", 9.5);
        assert_eq!(
            diff_peers(&[ada.clone()], &[moved]),
            vec![CollabEvent::PresenceUpdated(presence(
                "Ada Lovelace",
                "#e5484d",
                9.5
            ))]
        );

        // Selection-only / sequence-only updates (same playhead):
        // PresenceUpdated only -- previously invisible.
        let selected = wire_peer("c-ada", "Ada Lovelace", "#e5484d", 1.0)
            .with_selection(vec!["clip-1".to_string()]);
        assert_eq!(
            diff_peers(&[ada.clone()], &[selected.clone()]),
            vec![CollabEvent::PresenceUpdated(
                presence("Ada Lovelace", "#e5484d", 1.0)
                    .with_selection(vec!["clip-1".to_string()])
            )]
        );
        let resequenced = wire_peer("c-ada", "Ada Lovelace", "#e5484d", 1.0)
            .with_sequence_id(Some("seq-2".to_string()));
        assert_eq!(
            diff_peers(&[ada.clone()], &[resequenced]),
            vec![CollabEvent::PresenceUpdated(
                presence("Ada Lovelace", "#e5484d", 1.0)
                    .with_sequence_id(Some("seq-2".to_string()))
            )]
        );
        // A dirty-but-equivalent selection sanitizes to the same
        // value: no event (the anti-storm rule still holds).
        let dirty_selected = wire_peer("c-ada", "Ada Lovelace", "#e5484d", 1.0)
            .with_selection(vec!["  clip-1\u{0001} ".to_string()]);
        assert_eq!(diff_peers(&[selected], &[dirty_selected]), vec![]);

        // Rename (same clientId): Left(old) + Joined(new) +
        // PresenceUpdated -- the loopback triple.
        let renamed = wire_peer("c-ada", "Ada Byron", "#e5484d", 1.0);
        assert_eq!(
            diff_peers(&[ada.clone()], &[renamed]),
            vec![
                CollabEvent::ParticipantLeft("Ada Lovelace".to_string()),
                joined("Ada Byron", "#e5484d"),
                CollabEvent::PresenceUpdated(presence("Ada Byron", "#e5484d", 1.0)),
            ]
        );

        // Recolour alone also takes the rename path (design §5.3
        // rule 3: renamed/recoloured).
        let recoloured = wire_peer("c-ada", "Ada Lovelace", "#3e63dd", 1.0);
        assert_eq!(
            diff_peers(&[ada.clone()], &[recoloured]),
            vec![
                CollabEvent::ParticipantLeft("Ada Lovelace".to_string()),
                joined("Ada Lovelace", "#3e63dd"),
                CollabEvent::PresenceUpdated(presence("Ada Lovelace", "#3e63dd", 1.0)),
            ]
        );

        // Combined leave+join: vanished peers leave first (in
        // clientId order), then joins/updates in clientId order.
        assert_eq!(
            diff_peers(&[bob.clone()], &[ada.clone()]),
            vec![
                CollabEvent::ParticipantLeft("Bob Smith".to_string()),
                joined("Ada Lovelace", "#e5484d"),
                CollabEvent::PresenceUpdated(presence("Ada Lovelace", "#e5484d", 1.0)),
            ]
        );

        // Duplicate ids in `next`: last wins, one join emitted.
        let first = wire_peer("c-dup", "Dup Peer", "#e5484d", 1.0);
        let last = wire_peer("c-dup", "Dup Peer", "#e5484d", 2.0);
        assert_eq!(
            diff_peers(&[], &[first, last]),
            vec![
                joined("Dup Peer", "#e5484d"),
                CollabEvent::PresenceUpdated(presence("Dup Peer", "#e5484d", 2.0)),
            ]
        );
    }

    #[test]
    fn ws_url_for_room_table() {
        let cases: [(&str, &str, Option<&str>); 22] = [
            // Bare origins: http->ws, https->wss, ws/wss pass through.
            ("https://collab.example.test", "room-1", Some("wss://collab.example.test/v1/collab/rooms/room-1/ws")),
            ("http://localhost:8787", "r_abc123", Some("ws://localhost:8787/v1/collab/rooms/r_abc123/ws")),
            ("ws://localhost:8787", "room-1", Some("ws://localhost:8787/v1/collab/rooms/room-1/ws")),
            ("wss://collab.example.test", "room-1", Some("wss://collab.example.test/v1/collab/rooms/room-1/ws")),
            ("HTTPS://Collab.Example.Test:8443", "room-1", Some("wss://Collab.Example.Test:8443/v1/collab/rooms/room-1/ws")),
            // Trailing slash / stray path+query on the base: origin
            // only survives, no double slash, no query on the wire.
            ("https://collab.example.test/", "room-1", Some("wss://collab.example.test/v1/collab/rooms/room-1/ws")),
            ("https://collab.example.test/some/prefix?x=1#frag", "room-1", Some("wss://collab.example.test/v1/collab/rooms/room-1/ws")),
            // Full canonical base: supplied room wins, key-like
            // query/fragment dropped.
            ("wss://collab.example.test/v1/collab/rooms/old-room/ws?key=secret", "new-room", Some("wss://collab.example.test/v1/collab/rooms/new-room/ws")),
            ("wss://collab.example.test/v1/collab/rooms/old-room/ws/", "new-room", Some("wss://collab.example.test/v1/collab/rooms/new-room/ws")),
            // Userinfo dropped like a URL origin; IPv6 + port kept.
            ("https://user:pass@collab.example.test:8443", "room-1", Some("wss://collab.example.test:8443/v1/collab/rooms/room-1/ws")),
            ("http://[::1]:8787", "room-1", Some("ws://[::1]:8787/v1/collab/rooms/room-1/ws")),
            // Blank base: the web localhost default (design §3.4).
            ("", "room-1", Some("ws://localhost:8787/v1/collab/rooms/room-1/ws")),
            ("   ", "room-1", Some("ws://localhost:8787/v1/collab/rooms/room-1/ws")),
            // Surrounding whitespace trimmed; room sanitized with
            // the T998 rules (invalid-only -> default room).
            ("  https://collab.example.test  ", "My Room!", Some("wss://collab.example.test/v1/collab/rooms/myroom/ws")),
            ("https://collab.example.test", "!!!", Some("wss://collab.example.test/v1/collab/rooms/default-room/ws")),
            ("https://collab.example.test", "", Some("wss://collab.example.test/v1/collab/rooms/default-room/ws")),
            // Invalid bases -> None.
            ("ftp://collab.example.test", "room-1", None),
            ("loopback://rooms/abc", "room-1", None),
            ("collab.example.test", "room-1", None),
            ("https://", "room-1", None),
            ("https://exa mple.test", "room-1", None),
            ("https://collab.example.test:notaport", "room-1", None),
        ];
        for (base, room, expected) in cases {
            assert_eq!(
                ws_url_for_room(base, room).as_deref(),
                expected,
                "base={base:?} room={room:?}"
            );
        }
        // Out-of-range port and a scheme-relative base are invalid too.
        assert_eq!(ws_url_for_room("https://x.test:99999", "room-1"), None);
        assert_eq!(ws_url_for_room("//x.test", "room-1"), None);
        assert_eq!(ws_url_for_room("://x.test", "room-1"), None);
    }

    // -- invite key resolution (T2450, D1) ---------------------------------

    #[test]
    fn effective_invite_key_prefers_typed_field_then_url_then_blank() {
        // Blank everywhere: the previous keyless-join behaviour.
        assert_eq!(PresenceState::default().effective_invite_key(), "");

        // A `?key=...` on the pasted room URL supplies the key.
        let mut state = PresenceState::with_server_url(Some(
            "ws://h.test/v1/collab/rooms/r/ws?key=urlkey",
        ));
        assert_eq!(state.effective_invite_key(), "urlkey");

        // The typed panel field wins over the URL key (trimmed).
        state.invite_key = "  typedkey  ".to_string();
        assert_eq!(state.effective_invite_key(), "typedkey");

        // A blank-typed field falls back to the URL key again.
        state.invite_key = "   ".to_string();
        assert_eq!(state.effective_invite_key(), "urlkey");

        // A room URL with no key param stays keyless.
        let keyless = PresenceState::with_server_url(Some(
            "ws://h.test/v1/collab/rooms/r/ws",
        ));
        assert_eq!(keyless.effective_invite_key(), "");

        // The resolved key is what lands in the hello frame; an
        // empty resolution keeps the keyless hello (`"key":""`).
        state.invite_key = "enteredkey".to_string();
        let identity = CollabIdentity::new(
            "c-native",
            state.effective_invite_key(),
            "Ada Lovelace",
            "#e5484d",
        );
        let hello_json: serde_json::Value =
            serde_json::from_str(&hello_frame(&identity)).expect("hello is JSON");
        assert_eq!(hello_json["key"].as_str(), Some("enteredkey"));
        let keyless_identity = CollabIdentity::new(
            "c-native",
            keyless.effective_invite_key(),
            "Ada Lovelace",
            "#e5484d",
        );
        let keyless_hello: serde_json::Value =
            serde_json::from_str(&hello_frame(&keyless_identity)).expect("hello is JSON");
        assert_eq!(keyless_hello["key"].as_str(), Some(""));
    }

    #[test]
    fn presence_state_invite_key_is_memory_only_and_redacted_in_debug() {
        let mut state = PresenceState::default();
        state.invite_key = "topsecretkey".to_string();

        // Serde-skip: the capability never enters a serialized form
        // and a round-trip restores a blank key.
        let serialized = serde_json::to_string(&state).expect("state serializes");
        assert!(!serialized.contains("topsecretkey"), "{serialized}");
        assert!(!serialized.contains("invite_key"), "{serialized}");
        let restored: PresenceState =
            serde_json::from_str(&serialized).expect("state deserializes");
        assert_eq!(restored.invite_key, "");

        // Debug redacts a non-blank key like `CollabIdentity` does.
        let debug = format!("{state:?}");
        assert!(!debug.contains("topsecretkey"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    // -- invite-link room URLs (AUDIT-COLLAB-312) ---------------------------

    #[test]
    fn room_url_with_key_blank_key_returns_base_verbatim() {
        // Blank (trimmed) key: base trimmed verbatim, room ignored,
        // an existing key param stays exactly as pasted.
        assert_eq!(
            room_url_with_key(
                "  wss://collab.example.test/v1/collab/rooms/room-1/ws?key=old  ",
                "room-1",
                "   "
            ),
            "wss://collab.example.test/v1/collab/rooms/room-1/ws?key=old"
        );
        assert_eq!(room_url_with_key("  https://collab.example.test  ", "room-1", ""), "https://collab.example.test");
        assert_eq!(room_url_with_key("   ", "room-1", ""), "");
    }

    #[test]
    fn room_url_with_key_builds_canonical_room_segment() {
        // Origin-only base: built like ws_url_for_room (path segment
        // room, scheme remapped, room sanitized), key appended.
        assert_eq!(
            room_url_with_key("https://collab.example.test", "room-1", "secret"),
            "wss://collab.example.test/v1/collab/rooms/room-1/ws?key=secret"
        );
        assert_eq!(
            room_url_with_key("http://localhost:8787/", "My Room", "k"),
            "ws://localhost:8787/v1/collab/rooms/myroom/ws?key=k"
        );
        // Blank base: the ws_url_for_room localhost default.
        assert_eq!(
            room_url_with_key("", "room-1", "k"),
            "ws://localhost:8787/v1/collab/rooms/room-1/ws?key=k"
        );
        // Full canonical base: the supplied room wins over the room
        // already in the path (ws_url_for_room parity).
        assert_eq!(
            room_url_with_key("wss://collab.example.test/v1/collab/rooms/old-room/ws", "new-room", "k"),
            "wss://collab.example.test/v1/collab/rooms/new-room/ws?key=k"
        );
        // Full canonical base with a blank room: existing room kept.
        assert_eq!(
            room_url_with_key("wss://collab.example.test/v1/collab/rooms/old-room/ws", "  ", "k"),
            "wss://collab.example.test/v1/collab/rooms/old-room/ws?key=k"
        );
        // Loopback shape: same segment replacement, no /ws suffix.
        assert_eq!(
            room_url_with_key("loopback://rooms/old-room", "new-room", "k"),
            "loopback://rooms/new-room?key=k"
        );
        assert_eq!(
            room_url_with_key("loopback://rooms/old-room", "", "k"),
            "loopback://rooms/old-room?key=k"
        );
        // A base ws_url_for_room rejects (non-ws scheme, scheme-less)
        // is kept verbatim apart from the query param.
        assert_eq!(room_url_with_key("custom://chat", "room-1", "k"), "custom://chat?key=k");
        assert_eq!(room_url_with_key("collab.example.test/path", "room-1", "k"), "collab.example.test/path?key=k");
    }

    #[test]
    fn room_url_with_key_replaces_existing_key_param() {
        // Existing key replaced at its first position, duplicates
        // dropped, other params + fragment preserved verbatim.
        assert_eq!(
            room_url_with_key(
                "wss://h.test/v1/collab/rooms/r/ws?x=1&key=old&y=2&key=older#frag",
                "r",
                "new"
            ),
            "wss://h.test/v1/collab/rooms/r/ws?x=1&key=new&y=2#frag"
        );
        // No existing key: appended after the preserved params.
        assert_eq!(
            room_url_with_key("wss://h.test/v1/collab/rooms/r/ws?x=1", "r", "k"),
            "wss://h.test/v1/collab/rooms/r/ws?x=1&key=k"
        );
        // A valueless `key` segment counts as the key param.
        assert_eq!(
            room_url_with_key("wss://h.test/v1/collab/rooms/r/ws?key&x=1", "r", "k"),
            "wss://h.test/v1/collab/rooms/r/ws?key=k&x=1"
        );
        // A `key`-prefixed name is a different param, kept verbatim.
        assert_eq!(
            room_url_with_key("wss://h.test/v1/collab/rooms/r/ws?keyboard=1", "r", "k"),
            "wss://h.test/v1/collab/rooms/r/ws?keyboard=1&key=k"
        );
    }

    #[test]
    fn room_url_with_key_percent_encoding_table() {
        let base = "wss://h.test/v1/collab/rooms/r/ws";
        let cases: [(&str, &str); 8] = [
            // Unreserved set [A-Za-z0-9-._~] kept verbatim.
            ("abcXYZ019-._~", "abcXYZ019-._~"),
            ("a b", "a%20b"),
            ("a+b", "a%2Bb"),
            ("a/b?c#d&e=f%", "a%2Fb%3Fc%23d%26e%3Df%25"),
            ("é", "%C3%A9"),
            ("☃", "%E2%98%83"),
            // The key is trimmed before encoding.
            ("  padded  ", "padded"),
            ("!*'();:@&=+$,/?#[]", "%21%2A%27%28%29%3B%3A%40%26%3D%2B%24%2C%2F%3F%23%5B%5D"),
        ];
        for (key, encoded) in cases {
            assert_eq!(
                room_url_with_key(base, "r", key),
                format!("wss://h.test/v1/collab/rooms/r/ws?key={encoded}"),
                "key={key:?}"
            );
        }
    }

    #[test]
    fn room_url_with_key_and_parse_room_url_roundtrip() {
        // With a key: parse recovers the canonical base and the
        // exact trimmed key, even for keys needing encoding (the
        // encoder emits %20/%2B, so the '+'->space decode is lossless).
        let url = room_url_with_key("https://collab.example.test", "room-1", "a b+c/d");
        assert_eq!(
            parse_room_url(&url),
            Some((
                "wss://collab.example.test/v1/collab/rooms/room-1/ws".to_string(),
                "a b+c/d".to_string()
            ))
        );
        // Without a key: the blank-key verbatim base parses back to
        // itself with an empty key.
        let url = room_url_with_key("wss://h.test/v1/collab/rooms/r/ws", "r", "");
        assert_eq!(
            parse_room_url(&url),
            Some(("wss://h.test/v1/collab/rooms/r/ws".to_string(), String::new()))
        );
        // Absent key on a hand-pasted URL: Some((url, "")).
        assert_eq!(
            parse_room_url("ws://localhost:8787/v1/collab/rooms/r/ws"),
            Some(("ws://localhost:8787/v1/collab/rooms/r/ws".to_string(), String::new()))
        );
        assert_eq!(
            parse_room_url("wss://h.test/v1/collab/rooms/r/ws?x=1"),
            Some(("wss://h.test/v1/collab/rooms/r/ws?x=1".to_string(), String::new()))
        );
    }

    #[test]
    fn parse_room_url_extracts_first_key_and_strips_all() {
        let cases: [(&str, Option<(&str, &str)>); 8] = [
            (
                "wss://h.test/v1/collab/rooms/r/ws?x=1&key=k%20v&y=2",
                Some(("wss://h.test/v1/collab/rooms/r/ws?x=1&y=2", "k v")),
            ),
            // First key wins; every key param is removed from the base.
            (
                "wss://h.test/v1/collab/rooms/r/ws?key=first&key=second",
                Some(("wss://h.test/v1/collab/rooms/r/ws", "first")),
            ),
            // Fragment preserved after the (possibly emptied) query.
            (
                "wss://h.test/v1/collab/rooms/r/ws?key=k#frag",
                Some(("wss://h.test/v1/collab/rooms/r/ws#frag", "k")),
            ),
            // Empty / valueless key params decode to "".
            (
                "wss://h.test/v1/collab/rooms/r/ws?key=",
                Some(("wss://h.test/v1/collab/rooms/r/ws", "")),
            ),
            (
                "wss://h.test/v1/collab/rooms/r/ws?key&x=1",
                Some(("wss://h.test/v1/collab/rooms/r/ws?x=1", "")),
            ),
            // Surrounding whitespace on the whole URL is trimmed.
            (
                "  wss://h.test/v1/collab/rooms/r/ws?key=k  ",
                Some(("wss://h.test/v1/collab/rooms/r/ws", "k")),
            ),
            // A '?' inside the fragment is not a query.
            (
                "wss://h.test/v1/collab/rooms/r/ws#frag?key=k",
                Some(("wss://h.test/v1/collab/rooms/r/ws#frag?key=k", "")),
            ),
            // Only the exact name `key` is extracted/removed; the
            // base of an absent key is the URL verbatim.
            (
                "wss://h.test/v1/collab/rooms/r/ws?keyboard=1&Key=2",
                Some(("wss://h.test/v1/collab/rooms/r/ws?keyboard=1&Key=2", "")),
            ),
        ];
        for (url, expected) in cases {
            let expected = expected.map(|(base, key)| (base.to_string(), key.to_string()));
            assert_eq!(parse_room_url(url), expected, "url={url:?}");
        }
    }

    #[test]
    fn parse_room_url_decoding_and_malformed_percents() {
        let base = "wss://h.test/v1/collab/rooms/r/ws";
        let cases: [(&str, &str); 9] = [
            // '+' decodes to a space (form convention, documented).
            ("a+b", "a b"),
            ("%2B", "+"),
            ("%20", " "),
            // Hex digits are case-insensitive.
            ("%2f%2F", "//"),
            ("%C3%A9", "é"),
            // Malformed % sequences are left verbatim.
            ("%zz", "%zz"),
            ("%2", "%2"),
            ("abc%", "abc%"),
            ("%2G", "%2G"),
        ];
        for (encoded, decoded) in cases {
            assert_eq!(
                parse_room_url(&format!("{base}?key={encoded}")),
                Some((base.to_string(), decoded.to_string())),
                "encoded={encoded:?}"
            );
        }
        // Valid hex but invalid UTF-8: lossy replacement, not failure.
        assert_eq!(
            parse_room_url(&format!("{base}?key=%FF")),
            Some((base.to_string(), "\u{fffd}".to_string()))
        );
    }

    #[test]
    fn parse_room_url_rejects_urls_without_scheme_delimiter() {
        assert_eq!(parse_room_url("collab.example.test/rooms/r?key=k"), None);
        assert_eq!(parse_room_url("rooms/r?key=k"), None);
        assert_eq!(parse_room_url("?key=k"), None);
        assert_eq!(parse_room_url(""), None);
        assert_eq!(parse_room_url("   "), None);
        // Empty scheme before :// is malformed, like ws_url_for_room.
        assert_eq!(parse_room_url("://h.test/v1/collab/rooms/r/ws?key=k"), None);
        // Sanity: any scheme with :// parses (loopback included).
        assert_eq!(
            parse_room_url("loopback://rooms/r?key=k"),
            Some(("loopback://rooms/r".to_string(), "k".to_string()))
        );
    }

    #[test]
    fn is_valid_room_key_table() {
        let valid: Vec<String> = vec![
            "secret".to_string(),
            "key-with.dots_and~tilde".to_string(),
            "a+b/c=é".to_string(),
            // Surrounding whitespace is trimmed before checking.
            "  padded  ".to_string(),
            "a".repeat(MAX_ROOM_KEY_CHARS),
            // The cap counts chars, not bytes.
            "é".repeat(MAX_ROOM_KEY_CHARS),
        ];
        for key in &valid {
            assert!(is_valid_room_key(key), "expected valid: {key:?}");
        }
        let invalid: Vec<String> = vec![
            String::new(),
            "   ".to_string(),
            "a b".to_string(),
            "a\tb".to_string(),
            "a\u{1}b".to_string(),
            "a\u{7f}b".to_string(),
            "a".repeat(MAX_ROOM_KEY_CHARS + 1),
            "é".repeat(MAX_ROOM_KEY_CHARS + 1),
        ];
        for key in &invalid {
            assert!(!is_valid_room_key(key), "expected invalid: {key:?}");
        }
    }

    // -- outbound ops plumbing (T2865, T2817 slice 0) -------------------

    fn wire_op_fixture(op_id: &str, base_seq: u64) -> WireOp {
        WireOp {
            op_id: op_id.to_string(),
            base_seq,
            actions: vec![crate::collab_ops::WireAction::new(
                "clip/remove",
                format!("{op_id}:0"),
                1_700_000_000_000,
                serde_json::json!({"clipId": "clip-1"}),
            )],
            touches: vec!["clip:clip-1".to_string(), "track:track-1".to_string()],
            locks: Vec::new(),
        }
    }

    fn sequenced_fixture(op: &WireOp, seq: u64, client_id: &str) -> SequencedOp {
        SequencedOp {
            op: op.clone(),
            seq,
            client_id: client_id.to_string(),
            user_id: "u-x".to_string(),
            at: 1_700_000_000_001,
        }
    }

    #[test]
    fn op_frame_golden_web_shape_and_server_stamp_round_trip() {
        let op = wire_op_fixture("c-me:7:lz9", 41);
        let frame = op_frame(&op);
        // Exact web client shape (`protocol.ts:82` WireOp +
        // `client-engine` flush): no sequencer fields outbound.
        assert_eq!(
            frame,
            r##"{"type":"op","op":{"opId":"c-me:7:lz9","baseSeq":41,"actions":[{"type":"clip/remove","id":"c-me:7:lz9:0","timestamp":1700000000000,"params":{"clipId":"clip-1"}}],"touches":["clip:clip-1","track:track-1"],"locks":[]}}"##
        );
        let frame_json: Value = serde_json::from_str(&frame).expect("op frame is JSON");
        assert_eq!(frame_json["type"], serde_json::json!("op"));
        for sequencer_field in ["clientId", "seq", "userId", "at"] {
            assert!(
                frame_json["op"].get(sequencer_field).is_none(),
                "outbound op carries no {sequencer_field} (server stamps it)"
            );
        }
        // Server-stamped round trip: adding exactly the fields the
        // room stamps on submit makes the frame parse as the strict
        // inbound SequencedOp peers accept.
        let mut stamped = frame_json.clone();
        let stamped_op = stamped["op"].as_object_mut().expect("op object");
        stamped_op.insert("seq".to_string(), serde_json::json!(42));
        stamped_op.insert("clientId".to_string(), serde_json::json!("c-me"));
        stamped_op.insert("userId".to_string(), serde_json::json!("u-me"));
        stamped_op.insert("at".to_string(), serde_json::json!(1_700_000_000_500_i64));
        match parse_wire_message(&stamped.to_string()) {
            CollabWireEvent::Op { op: decoded } => {
                assert_eq!(decoded.op, op);
                assert_eq!((decoded.seq, decoded.client_id.as_str()), (42, "c-me"));
            }
            other => panic!("expected stamped Op, got {other:?}"),
        }
    }

    #[test]
    fn parse_wire_message_reject_full_minimal_and_missing_op_id() {
        // Full protocol.ts:105 shape.
        let full = r##"{"type":"reject","opId":"c-me:1:a","reason":"conflict","detail":"Grace Hopper changed the same item since your last sync.","conflictSeq":11,"lockedBy":{"id":"u-grace","name":"Grace Hopper","color":"#30a46c"}}"##;
        assert_eq!(
            parse_wire_message(full),
            CollabWireEvent::Reject {
                op_id: "c-me:1:a".to_string(),
                reason: "conflict".to_string(),
                detail: "Grace Hopper changed the same item since your last sync.".to_string(),
                conflict_seq: Some(11),
                locked_by: Some(serde_json::json!({
                    "id": "u-grace", "name": "Grace Hopper", "color": "#30a46c"
                })),
            }
        );
        // Minimal: only the splice key is required; the rest defaults.
        assert_eq!(
            parse_wire_message(r#"{"type":"reject","opId":"c-me:2:b"}"#),
            CollabWireEvent::Reject {
                op_id: "c-me:2:b".to_string(),
                reason: String::new(),
                detail: String::new(),
                conflict_seq: None,
                locked_by: None,
            }
        );
        // No usable opId -> Unknown (unroutable), raw preserved.
        for raw in [
            r#"{"type":"reject","reason":"conflict"}"#,
            r#"{"type":"reject","opId":"  "}"#,
            r#"{"type":"reject","opId":7}"#,
        ] {
            assert_eq!(
                parse_wire_message(raw),
                CollabWireEvent::Unknown(raw.to_string()),
                "raw={raw:?}"
            );
        }
    }

    /// Shared recording-transport state for session-layer tests.
    #[derive(Default)]
    struct RecordingState {
        connected: bool,
        events: VecDeque<CollabEvent>,
        sent_ops: Vec<WireOp>,
        resync_requests: Vec<Option<u64>>,
        reset_seq_hint_calls: usize,
    }

    struct RecordingTransport {
        state: Arc<Mutex<RecordingState>>,
    }

    impl RecordingTransport {
        fn new() -> (Self, Arc<Mutex<RecordingState>>) {
            let state = Arc::new(Mutex::new(RecordingState::default()));
            (
                Self {
                    state: Arc::clone(&state),
                },
                state,
            )
        }
    }

    impl CollabTransport for RecordingTransport {
        fn connect(&mut self, _url: &str) -> Result<(), CollabError> {
            lock_unpoisoned(&self.state).connected = true;
            Ok(())
        }
        fn disconnect(&mut self) {
            lock_unpoisoned(&self.state).connected = false;
        }
        fn poll_events(&mut self) -> Vec<CollabEvent> {
            lock_unpoisoned(&self.state).events.drain(..).collect()
        }
        fn send_presence(&mut self, _p: &PresenceUpdate) {}
        fn send_op(&mut self, op: &WireOp) {
            lock_unpoisoned(&self.state).sent_ops.push(op.clone());
        }
        fn request_resync(&mut self, last_seq: Option<u64>) {
            lock_unpoisoned(&self.state)
                .resync_requests
                .push(last_seq);
        }
        fn reset_seq_hint(&mut self) {
            lock_unpoisoned(&self.state).reset_seq_hint_calls += 1;
        }
        fn is_connected(&self) -> bool {
            lock_unpoisoned(&self.state).connected
        }
    }

    /// Connected session on a recording transport, our id set,
    /// confirmed base at seq 10 (the gates `submit_op` flushes on).
    fn recording_session() -> (CollabSession, Arc<Mutex<RecordingState>>) {
        let (transport, state) = RecordingTransport::new();
        let mut session = CollabSession::from_transport(transport);
        session.set_client_id("c-me");
        session.set_remote_confirmed_seq(Some(10));
        assert_eq!(session.connect("recording://room"), Ok(()));
        (session, state)
    }

    fn enqueue(state: &Arc<Mutex<RecordingState>>, event: CollabEvent) {
        lock_unpoisoned(state).events.push_back(event);
    }

    #[test]
    fn session_submit_then_own_ack_splices_and_confirms() {
        let (mut session, state) = recording_session();
        let op = wire_op_fixture("c-me:1:a", 10);
        assert_eq!(session.submit_op(op.clone()), Ok(()));
        assert_eq!(session.pending_op_count(), 1);
        assert!(session.pending_ops()[0].sent_at.is_some(), "live: sent at once");
        assert_eq!(lock_unpoisoned(&state).sent_ops, vec![op.clone()]);

        // Own echo (C1): pump maps it to OwnAck (never RemoteOp),
        // splices pending, and advances the confirmed seq.
        let sequenced = sequenced_fixture(&op, 11, "c-me");
        enqueue(&state, CollabEvent::RemoteOp(sequenced.clone()));
        assert_eq!(
            session.pump(),
            vec![CollabEvent::OwnAck {
                op_id: "c-me:1:a".to_string(),
                seq: 11,
                op: sequenced,
            }]
        );
        assert_eq!(session.pending_op_count(), 0, "ack spliced the pending entry");
        assert_eq!(session.remote_confirmed_seq(), Some(11));
        assert!(!session.resync_needed());
    }

    #[test]
    fn session_foreign_op_passes_through_without_splice_or_confirm() {
        let (mut session, state) = recording_session();
        let mine = wire_op_fixture("c-me:1:a", 10);
        assert_eq!(session.submit_op(mine), Ok(()));
        let foreign = sequenced_fixture(&wire_op_fixture("c-web:9:z", 10), 11, "c-web");
        enqueue(&state, CollabEvent::RemoteOp(foreign.clone()));
        assert_eq!(session.pump(), vec![CollabEvent::RemoteOp(foreign)]);
        assert_eq!(session.pending_op_count(), 1, "foreign ops never splice ours");
        assert_eq!(
            session.remote_confirmed_seq(),
            Some(10),
            "session does not confirm foreign ops (app owns that)"
        );
        assert!(!session.resync_needed(), "contiguous foreign op: no resync");
        assert_eq!(
            lock_unpoisoned(&state).sent_ops.len(),
            1,
            "no resend triggered by a foreign op"
        );
    }

    #[test]
    fn session_own_echo_gap_sets_resync_without_splice_or_confirm() {
        let (mut session, state) = recording_session();
        let op = wire_op_fixture("c-me:1:a", 10);
        assert_eq!(session.submit_op(op.clone()), Ok(()));
        // Seq 12 while confirmed is 10: a predecessor is missing, so
        // the echo cannot confirm a base it skipped past.
        enqueue(
            &state,
            CollabEvent::RemoteOp(sequenced_fixture(&op, 12, "c-me")),
        );
        let out = session.pump();
        assert!(out.len() == 1, "gap own echo yields one event, got {out:?}");
        assert!(
            matches!(&out[0], CollabEvent::RemoteOp(op) if op.seq == 12),
            "gap own echo is NOT acked: stays RemoteOp for the \
             app's contiguity drop, got {out:?}"
        );
        assert_eq!(session.pending_op_count(), 1, "gap echo splices nothing");
        assert_eq!(session.remote_confirmed_seq(), Some(10));
        assert!(session.resync_needed());
    }

    #[test]
    fn session_reject_splices_without_confirm_and_flags_resync() {
        let (mut session, state) = recording_session();
        let op = wire_op_fixture("c-me:1:a", 10);
        assert_eq!(session.submit_op(op), Ok(()));
        let reject = CollabEvent::OpRejected {
            op_id: "c-me:1:a".to_string(),
            reason: "conflict".to_string(),
            detail: "changed same item".to_string(),
            conflict_seq: Some(11),
            locked_by: None,
        };
        enqueue(&state, reject.clone());
        assert_eq!(session.pump(), vec![reject]);
        assert_eq!(session.pending_op_count(), 0, "reject spliced the pending entry");
        assert_eq!(
            session.remote_confirmed_seq(),
            Some(10),
            "reject must NOT advance the confirmed seq"
        );
        assert!(session.resync_needed());

        // A reject for an unknown op id is ignored (web parity):
        // no splice (nothing to splice) and no fresh flag.
        session.clear_resync_needed();
        enqueue(
            &state,
            CollabEvent::OpRejected {
                op_id: "c-me:9:nope".to_string(),
                reason: "stale".to_string(),
                detail: String::new(),
                conflict_seq: None,
                locked_by: None,
            },
        );
        let _ = session.pump();
        assert!(!session.resync_needed(), "unknown reject ignored");
    }

    #[test]
    fn session_reconnect_welcome_resends_same_op_id() {
        let (mut session, state) = recording_session();
        let op = wire_op_fixture("c-me:1:a", 10);
        assert_eq!(session.submit_op(op.clone()), Ok(()));
        assert_eq!(lock_unpoisoned(&state).sent_ops.len(), 1);

        // Socket drops (auto-reconnect pending): the next pump
        // observes connected->dropped and owes a resend.
        lock_unpoisoned(&state).connected = false;
        let _ = session.pump();
        assert_eq!(session.pending_op_count(), 1, "pending survives the drop");
        assert!(
            session.pending_ops()[0].sent_at.is_none(),
            "drop reset the entry to unsent"
        );
        assert_eq!(lock_unpoisoned(&state).sent_ops.len(), 1, "nothing sent while down");

        // Reconnect welcome (confirmed seq still known): the same
        // op goes out again with the SAME op id (server dedupes).
        lock_unpoisoned(&state).connected = true;
        enqueue(
            &state,
            CollabEvent::RemoteWelcome {
                seq: 10,
                snapshot: None,
                ops: Vec::new(),
                role: "editor".to_string(),
                needs_init: false,
            },
        );
        let _ = session.pump();
        let sent = lock_unpoisoned(&state).sent_ops.clone();
        assert_eq!(sent.len(), 2, "exactly one resend: {sent:?}");
        assert_eq!(sent[0].op_id, "c-me:1:a");
        assert_eq!(sent[1], op, "resend is byte-identical (same opId/baseSeq)");
        assert!(session.pending_ops()[0].sent_at.is_some());
        assert_eq!(session.role(), Some("editor"));
    }

    #[test]
    fn session_viewer_role_gate_and_unknown_role_default_allow() {
        let (mut session, state) = recording_session();
        // Role learned from a welcome: viewer refuses at submit.
        session.apply_event(&CollabEvent::RemoteWelcome {
            seq: 10,
            snapshot: None,
            ops: Vec::new(),
            role: "viewer".to_string(),
            needs_init: false,
        });
        assert_eq!(session.role(), Some("viewer"));
        match session.submit_op(wire_op_fixture("c-me:1:a", 10)) {
            Err(CollabError::Transport(message)) => {
                assert!(message.contains("readonly"), "got: {message}");
            }
            other => panic!("expected readonly refusal, got {other:?}"),
        }
        assert_eq!(session.pending_op_count(), 0, "refused ops are not queued");
        assert!(lock_unpoisoned(&state).sent_ops.is_empty());

        // Editor role (via the setter) allows again.
        session.set_role(Some("editor".to_string()));
        assert_eq!(session.submit_op(wire_op_fixture("c-me:1:a", 10)), Ok(()));

        // Unknown role (no welcome yet) defaults to ALLOW: there is
        // no role to gate on and the server remains the authority.
        let (mut fresh, fresh_state) = recording_session();
        assert_eq!(fresh.role(), None);
        assert_eq!(fresh.submit_op(wire_op_fixture("c-me:1:a", 10)), Ok(()));
        assert_eq!(lock_unpoisoned(&fresh_state).sent_ops.len(), 1);
    }

    #[test]
    fn session_submit_op_validation_refuses_malformed_and_duplicate() {
        let (mut session, _state) = recording_session();
        let mut blank = wire_op_fixture("c-me:1:a", 10);
        blank.op_id = "  ".to_string();
        assert!(session.submit_op(blank).is_err(), "blank opId refused");
        let mut empty = wire_op_fixture("c-me:1:a", 10);
        empty.actions.clear();
        assert!(session.submit_op(empty).is_err(), "empty actions refused");
        let op = wire_op_fixture("c-me:1:a", 10);
        assert_eq!(session.submit_op(op.clone()), Ok(()));
        assert!(session.submit_op(op).is_err(), "duplicate pending opId refused");
        assert_eq!(session.pending_op_count(), 1);
    }

    #[test]
    fn session_request_resync_posts_confirmed_seq() {
        let (mut session, state) = recording_session();
        assert!(session.request_resync());
        assert!(session.resync_needed(), "requesting marks resync in flight");
        assert_eq!(
            lock_unpoisoned(&state).resync_requests,
            vec![Some(10)],
            "hello carries the confirmed seq (C4)"
        );
        // While disconnected nothing posts (the reconnect hello
        // carries the seq instead).
        lock_unpoisoned(&state).connected = false;
        assert!(!session.request_resync());
    }

    #[test]
    fn session_reset_seq_hint_forwards_even_when_disconnected() {
        // T3114 (B1-T1(a)): the session forwards unconditionally;
        // the transport posts to its worker even mid-backoff (the
        // hint must be cleared before the reconnect hello is built).
        let (mut session, state) = recording_session();
        session.reset_seq_hint();
        assert_eq!(lock_unpoisoned(&state).reset_seq_hint_calls, 1);
        lock_unpoisoned(&state).connected = false;
        session.reset_seq_hint();
        assert_eq!(
            lock_unpoisoned(&state).reset_seq_hint_calls,
            2,
            "posting does not gate on is_connected (worker drains in backoff)"
        );
    }

    /// Linked-room fixture for the two-session convergence tests:
    /// track-1 holds clip-1, track-2 is empty (both unlocked).
    fn convergence_project() -> crate::model::Project {
        serde_json::from_value(serde_json::json!({
            "id": "p-convergence",
            "name": "Convergence",
            "createdAt": 0,
            "modifiedAt": 0,
            "settings": {
                "width": 1920, "height": 1080, "frameRate": 30.0,
                "sampleRate": 48000, "channels": 2,
            },
            "mediaLibrary": {"items": [
                {"id": "media-1", "name": "a.mp4", "type": "video"},
            ]},
            "timeline": {"tracks": [
                {"id": "track-1", "type": "video", "name": "V1", "clips": [
                    {"id": "clip-1", "mediaId": "media-1", "trackId": "track-1",
                     "startTime": 0.0, "duration": 4.0, "inPoint": 0.0, "outPoint": 4.0,
                     "transform": {
                         "position": {"x": 0.0, "y": 0.0},
                         "scale": {"x": 1.0, "y": 1.0},
                         "rotation": 0.0,
                         "anchor": {"x": 0.5, "y": 0.5},
                         "opacity": 1.0,
                         "fitMode": "contain",
                     }},
                ]},
                {"id": "track-2", "type": "video", "name": "V2", "clips": []},
            ]},
        }))
        .expect("convergence project parses")
    }

    /// One `clip/move` op taking clip-1 to track-2 at 5.0s.
    fn clip_move_op(op_id: &str, base_seq: u64) -> WireOp {
        WireOp {
            op_id: op_id.to_string(),
            base_seq,
            actions: vec![crate::collab_ops::WireAction::new(
                "clip/move",
                format!("{op_id}:0"),
                1_700_000_000_000,
                serde_json::json!({"clipId": "clip-1", "startTime": 5.0, "trackId": "track-2"}),
            )],
            touches: vec![
                "clip:clip-1".to_string(),
                "track:track-1".to_string(),
                "track:track-2".to_string(),
            ],
            locks: Vec::new(),
        }
    }

    /// `recording_session` for an explicit client id (T2871 two-session
    /// tests): connected, confirmed base at seq 10.
    fn recording_session_as(client_id: &str) -> (CollabSession, Arc<Mutex<RecordingState>>) {
        let (transport, state) = RecordingTransport::new();
        let mut session = CollabSession::from_transport(transport);
        session.set_client_id(client_id);
        session.set_remote_confirmed_seq(Some(10));
        assert_eq!(session.connect("recording://room"), Ok(()));
        (session, state)
    }

    #[test]
    fn two_session_clip_move_converges_via_hub_relay_and_own_ack_echo() {
        // T2871 #1: A submits a clip/move through `submit_op`; the
        // test body acts as the sequencer/hub (the established
        // `sequenced_fixture` pattern above -- `LoopbackTransport`
        // drops ops and `RecordingTransport` only captures them),
        // relays the sequenced op to B, and echoes it back to A.
        let (mut session_a, state_a) = recording_session_as("c-a");
        let (mut session_b, state_b) = recording_session_as("c-b");
        let mut project_a = convergence_project();
        let mut project_b = convergence_project();

        // A's live doc already carries the move (optimistic local
        // edit, as in the app); submit it against confirmed seq 10.
        let op = clip_move_op("c-a:1:move", 10);
        assert_eq!(crate::collab_ops::apply_wire_op(&mut project_a, &op), 1);
        assert_eq!(session_a.submit_op(op.clone()), Ok(()));
        assert_eq!(session_a.pending_op_count(), 1);
        let sent_a = lock_unpoisoned(&state_a).sent_ops.clone();
        assert_eq!(sent_a, vec![op.clone()], "submit handed the op to the transport");

        // Hub sequences it (seq 11, stamped with A's client id) and
        // delivers it to B; B's session passes it through as a
        // foreign RemoteOp and the app-side applier applies it.
        let sequenced = sequenced_fixture(&sent_a[0], 11, "c-a");
        enqueue(&state_b, CollabEvent::RemoteOp(sequenced.clone()));
        assert_eq!(session_b.pump(), vec![CollabEvent::RemoteOp(sequenced.clone())]);
        assert_eq!(session_b.pending_op_count(), 0, "B submitted nothing");
        let outcome = crate::collab_ops::apply_sequenced_op(&mut project_b, &sequenced, Some(10));
        assert_eq!(outcome.decision, crate::collab_ops::SeqDecision::Apply);
        assert_eq!(outcome.applied_actions, 1);
        session_b.set_remote_confirmed_seq(outcome.confirmed_seq);

        // Hub echoes the sequenced op back to A: pump maps it to
        // OwnAck, splices the pending entry, advances confirmed.
        enqueue(&state_a, CollabEvent::RemoteOp(sequenced.clone()));
        assert_eq!(
            session_a.pump(),
            vec![CollabEvent::OwnAck {
                op_id: "c-a:1:move".to_string(),
                seq: 11,
                op: sequenced,
            }]
        );
        assert_eq!(session_a.pending_op_count(), 0, "echo spliced A's pending op");
        assert_eq!(session_a.remote_confirmed_seq(), Some(11));
        assert_eq!(session_b.remote_confirmed_seq(), Some(11));
        assert!(!session_a.resync_needed() && !session_b.resync_needed());

        // Convergence: both projections now name the moved clip.
        let projection_a = crate::collab_ops::projection_from_project(&project_a);
        let projection_b = crate::collab_ops::projection_from_project(&project_b);
        assert_eq!(projection_a, projection_b);
        let moved = projection_b.get("clip-1").expect("clip-1 present on B");
        assert_eq!((moved.track_id.as_str(), moved.start_time), ("track-2", 5.0));
    }

    #[test]
    fn session_reject_frame_splices_pending_without_advancing_confirmed() {
        // T2871 #2: a server `reject` frame (parsed by
        // `parse_wire_message`, mapped to `OpRejected` exactly as
        // the websocket worker does) splices A's pending op without
        // advancing the confirmed seq.
        let (mut session, state) = recording_session();
        let op = clip_move_op("c-me:1:reject", 10);
        assert_eq!(session.submit_op(op), Ok(()));
        assert_eq!(session.pending_op_count(), 1);

        let frame = r##"{"type":"reject","opId":"c-me:1:reject","reason":"conflict","detail":"changed same item","conflictSeq":11}"##;
        let reject_event = match parse_wire_message(frame) {
            CollabWireEvent::Reject {
                op_id,
                reason,
                detail,
                conflict_seq,
                locked_by,
            } => CollabEvent::OpRejected {
                op_id,
                reason,
                detail,
                conflict_seq,
                locked_by,
            },
            other => panic!("expected Reject wire event, got {other:?}"),
        };
        enqueue(&state, reject_event.clone());
        assert_eq!(session.pump(), vec![reject_event]);
        assert_eq!(session.pending_op_count(), 0, "reject spliced the pending entry");
        assert_eq!(
            session.remote_confirmed_seq(),
            Some(10),
            "reject must NOT advance the confirmed seq (conflictSeq 11 is not a confirm)"
        );
        assert!(session.resync_needed());
    }

    #[test]
    fn session_disconnect_reconnect_welcome_resends_pending_once_after_rebase() {
        // T2871 #3: a real `disconnect()` retains the pending op
        // (unsent, confirmed dropped); after reconnect the welcome
        // alone does not resend (no confirmed base yet) -- once the
        // app re-bases (records seq 10) the same opId goes out once.
        let (mut session, state) = recording_session_as("c-a");
        let op = clip_move_op("c-a:1:reconnect", 10);
        assert_eq!(session.submit_op(op.clone()), Ok(()));
        assert_eq!(lock_unpoisoned(&state).sent_ops.len(), 1);

        session.disconnect();
        assert_eq!(session.pending_op_count(), 1, "pending survives disconnect");
        assert!(session.pending_ops()[0].sent_at.is_none(), "disconnect marked it unsent");
        assert_eq!(session.remote_confirmed_seq(), None, "disconnect drops the confirmed seq");

        assert_eq!(session.connect("recording://room"), Ok(()));
        assert_eq!(
            lock_unpoisoned(&state).sent_ops.len(),
            1,
            "connect alone cannot flush: no confirmed base yet"
        );
        enqueue(
            &state,
            CollabEvent::RemoteWelcome {
                seq: 10,
                snapshot: None,
                ops: Vec::new(),
                role: "editor".to_string(),
                needs_init: false,
            },
        );
        let welcome_events = session.pump();
        assert_eq!(welcome_events.len(), 1);
        assert!(matches!(&welcome_events[0], CollabEvent::RemoteWelcome { .. }));
        assert_eq!(
            lock_unpoisoned(&state).sent_ops.len(),
            1,
            "welcome without a confirmed seq still does not resend"
        );

        // App re-bases from the welcome, then the next pump flushes
        // exactly one resend with the same opId/baseSeq.
        session.set_remote_confirmed_seq(Some(10));
        let _ = session.pump();
        let sent = lock_unpoisoned(&state).sent_ops.clone();
        assert_eq!(sent.len(), 2, "exactly one resend: {sent:?}");
        assert_eq!(sent[1], op, "resend is verbatim (same opId/baseSeq, server dedupes)");
        assert!(session.pending_ops()[0].sent_at.is_some());
        assert_eq!(session.pending_op_count(), 1, "still pending until acked");
    }

    #[test]
    fn websocket_transport_op_queued_before_welcome_flushes_after_join_and_reject_forwards() {
        let (frames_tx, frames_rx) = std::sync::mpsc::channel::<String>();
        let op = wire_op_fixture("c-me:1:a", 10);
        let server_op = op.clone();
        let (port, server) = spawn_ws_test_server(move |socket| {
            if ws_server_read_text(socket, ws_test_deadline()).is_none() {
                return; // hello
            }
            let welcome = r#"{"type":"welcome","clientId":"c-me","role":"editor","seq":10,"ops":[],"peers":[],"locks":[]}"#;
            if socket
                .send(tungstenite::Message::Text(welcome.to_string()))
                .is_err()
            {
                return;
            }
            // The op queued before welcome arrives once joined.
            let Some(frame) = ws_server_read_text(socket, ws_test_deadline()) else {
                return;
            };
            let _ = frames_tx.send(frame);
            // Reject it like a conflicted server would.
            let reject = format!(
                r##"{{"type":"reject","opId":"{}","reason":"conflict","detail":"changed same item","conflictSeq":11}}"##,
                server_op.op_id
            );
            if socket
                .send(tungstenite::Message::Text(reject))
                .is_err()
            {
                return;
            }
            let deadline = ws_test_deadline();
            while std::time::Instant::now() < deadline {
                match socket.read() {
                    Ok(tungstenite::Message::Close(_)) => return,
                    Ok(_) => {}
                    Err(error) => {
                        if super::ws_err_is_would_block(&error) {
                            continue;
                        }
                        return;
                    }
                }
            }
        });

        let identity = CollabIdentity::new("c-me", "", "Ada Lovelace", "#e5484d");
        let mut transport = WebSocketTransport::new().with_identity(identity);
        let url = format!("ws://127.0.0.1:{port}/v1/collab/rooms/r_ops/ws");
        assert_eq!(transport.connect(&url), Ok(()));
        // Posted immediately -- racing the handshake/welcome: the
        // worker must retain it and flush after joining.
        transport.send_op(&op);

        let events = ws_poll_until(&mut transport, |events| {
            events
                .iter()
                .any(|event| matches!(event, CollabEvent::OpRejected { .. }))
        });
        assert!(
            events.iter().any(|event| matches!(
                event,
                CollabEvent::OpRejected { op_id, reason, conflict_seq: Some(11), .. }
                    if op_id == "c-me:1:a" && reason == "conflict"
            )),
            "reject forwarded, got {events:?}"
        );
        let frame = frames_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("server received the op frame");
        assert_eq!(frame, op_frame(&op), "exact web op shape on the socket");

        transport.disconnect();
        let _ = server.join();
    }
}
