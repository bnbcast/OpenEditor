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
//! demos), and [`WebSocketTransport`] (alias [`WebSocketStub`]) is
//! the honest stub for real servers -- its `connect` returns
//! [`CollabError::NotConfigured`], so the "cloud not configured"
//! semantics above are preserved for real URLs until a websocket
//! implementation lands. [`CollabSession`] owns a transport plus a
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
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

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

/// Maximum length (in `char`s) of a sanitized presence name.
pub const MAX_PRESENCE_NAME_CHARS: usize = 64;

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
/// display name and avatar colour, plus where their playhead is.
///
/// Values are sanitized on construction via [`Self::new`], on copy
/// via [`Self::sanitized`], and again by transports when sending, so
/// a struct-literal `PresenceUpdate` with a dirty name/colour or a
/// non-finite playhead cannot put junk on the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresenceUpdate {
    pub name: String,
    pub color: String,
    pub playhead_sec: f64,
}

impl PresenceUpdate {
    /// Sanitizing constructor: see the type docs for the rules.
    pub fn new(name: impl Into<String>, color: impl Into<String>, playhead_sec: f64) -> Self {
        Self {
            name: name.into(),
            color: color.into(),
            playhead_sec,
        }
        .sanitized()
    }

    /// Presence update for `participant` at `playhead_sec` (sanitized).
    pub fn from_participant(participant: &Participant, playhead_sec: f64) -> Self {
        Self::new(&participant.name, &participant.color, playhead_sec)
    }

    /// Clean copy: name/color sanitized (see
    /// [`sanitize_presence_name`]/[`sanitize_presence_color`]),
    /// playhead clamped to a finite `>= 0.0` value.
    pub fn sanitized(&self) -> Self {
        let name = sanitize_presence_name(&self.name);
        let color = sanitize_presence_color(&name, &self.color);
        Self {
            name,
            color,
            playhead_sec: sanitize_playhead_sec(self.playhead_sec),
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
    /// A participant's presence changed (colour and/or playhead).
    PresenceUpdated(PresenceUpdate),
    /// A transport-level problem worth surfacing to the user.
    Error(String),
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

// -- WebSocketTransport: the honest stub for real servers -----------

/// Stub [`CollabTransport`] for real (network) servers: there is no
/// websocket implementation in this crate yet, so `connect` always
/// returns [`CollabError::NotConfigured`] (message
/// [`CLOUD_NOT_CONFIGURED`]) -- for blank and real URLs alike -- and
/// the transport never reports connected. This preserves the
/// pre-T718 stub semantics: the UI must not claim a cloud
/// connection that does not exist. Replace its `connect` body when
/// the websocket transport lands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebSocketTransport {
    attempted_url: Option<String>,
}

impl WebSocketTransport {
    pub fn new() -> Self {
        Self::default()
    }

    /// The last non-blank URL a `connect` attempt was made with
    /// (cleared by `disconnect` and by a blank attempt).
    pub fn attempted_url(&self) -> Option<&str> {
        self.attempted_url.as_deref()
    }
}

/// Alias for [`WebSocketTransport`]: the default stub transport.
pub type WebSocketStub = WebSocketTransport;

impl CollabTransport for WebSocketTransport {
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
///   clears the whole map, mirroring `peer_playheads`.
/// * [`Self::disconnect`] disconnects the transport and drops the
///   remote participants/playheads from the state (the local
///   participant and server URL are kept, per
///   [`PresenceState::disconnect`]).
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
/// `CollabSession::default()`) uses [`WebSocketTransport`], so an
/// unwired session fails honestly with
/// [`CollabError::NotConfigured`] instead of faking a connection.
pub struct CollabSession {
    pub transport: Box<dyn CollabTransport>,
    pub state: PresenceState,
    local_playhead_sec: f64,
    peer_playheads: BTreeMap<String, f64>,
    smoothed: SmoothedPlayheads,
}

impl CollabSession {
    /// Session around a boxed transport, with a fresh
    /// [`PresenceState`].
    pub fn new(transport: Box<dyn CollabTransport>) -> Self {
        Self {
            transport,
            state: PresenceState::default(),
            local_playhead_sec: 0.0,
            peer_playheads: BTreeMap::new(),
            smoothed: SmoothedPlayheads::new(),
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

    /// Session on the [`WebSocketTransport`] stub: every connect
    /// fails with [`CollabError::NotConfigured`].
    pub fn websocket_stub() -> Self {
        Self::from_transport(WebSocketTransport::new())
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
    /// [`WebSocketTransport`] stub (e.g. [`Self::websocket_stub`]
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
        self.smoothed.clear();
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

    /// Push the local participant's presence (sanitized name/colour
    /// from the state's `is_self` participant, playhead from
    /// [`Self::local_playhead_sec`]). No-op while disconnected or
    /// when the state has no self participant.
    pub fn sync_from_state(&mut self) {
        if !self.transport.is_connected() {
            return;
        }
        let Some(me) = self.state.self_participant().cloned() else {
            return;
        };
        let update = PresenceUpdate::from_participant(&me, self.local_playhead_sec);
        self.transport.send_presence(&update);
    }

    /// [`Self::set_local_playhead_sec`] then [`Self::sync_from_state`]:
    /// push local presence at `playhead_sec` (the per-frame call for
    /// an integrator with the timeline playhead in hand).
    pub fn sync_from_state_with_playhead(&mut self, playhead_sec: f64) {
        self.set_local_playhead_sec(playhead_sec);
        self.sync_from_state();
    }

    /// Push a presence update through the transport as-is (the
    /// transport sanitizes before broadcasting).
    pub fn send_presence(&mut self, presence: &PresenceUpdate) {
        self.transport.send_presence(presence);
    }

    /// Drain the transport's events, apply them in order (see
    /// [`Self::apply_event`]), re-sync the state's `connected` flag
    /// from the transport, and return the drained events.
    pub fn pump(&mut self) -> Vec<CollabEvent> {
        let events = self.transport.poll_events();
        for event in &events {
            self.apply_event(event);
        }
        self.state.connected = self.transport.is_connected();
        events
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
                    self.peer_playheads.insert(update.name, update.playhead_sec);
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
                }
            }
            CollabEvent::Error(message) => {
                let message = sanitize_error_message(message);
                if !message.is_empty() {
                    self.state.error = Some(message);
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
}

impl Default for CollabSession {
    /// The [`WebSocketTransport`] stub session: connects fail with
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
            .field("peer_playheads", &self.peer_playheads)
            .field("smoothed", &self.smoothed)
            .finish()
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
        let mut ws = WebSocketTransport::new();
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

        // The alias constructs the same stub.
        let mut stub = WebSocketStub::new();
        assert_eq!(
            stub.connect("https://collab.example.test"),
            Err(CollabError::NotConfigured)
        );
        assert!(!stub.is_connected());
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
}
