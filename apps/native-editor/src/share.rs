//! Share panel (T564): generate a share link for the current project
//! and copy it to the clipboard.
//!
//! [`build_share_link`] is a pure function joining a base URL and a
//! project id into `{base}/p/{id}`, percent-encoding the id as a single
//! URL path segment (see [`sanitize_project_id`]). The default,
//! [`default_share_link`], only builds the local placeholder
//! `https://app.openreel.video/p/{id}`.
//!
//! Placeholder Generate button removed (T1988, AUDIT-COLLAB-312): the
//! panel no longer renders a "Generate link" button invoking a
//! placeholder builder -- that `/p/{id}` link pointed nowhere (no
//! project is uploaded and nothing is registered server-side) and sat
//! beside the real cloud-upload button in the app's Share window
//! (`app.rs` "Upload exported file…", which drives
//! [`ShareState::generate_async`]). The panel now only displays/copies
//! the link stored in [`ShareState`] (e.g. the server link stored by
//! `poll_upload` after that upload). [`ShareState::generate`] /
//! [`ShareState::generate_with`] and the injected-builder parameters
//! of the `show_panel*`/`show_share_panel*`/`show_share_window*`
//! helpers are kept for tests/back-compat but are deprecated-unwired:
//! the panel render no longer calls them.
//!
//! Role/expiry layer (T784, pure + URL-compatible): [`ShareState::role`]
//! is [`ShareRole::Viewer`] by default and only [`ShareRole::Editor`]
//! changes a generated URL, by appending `?role=editor` (or
//! `&role=editor` when the link already has a query). A viewer link is
//! byte-identical to the pre-T784 bare link, so existing URLs/links
//! keep working unchanged. [`ShareState::expires_at_unix`] is `None`
//! ("never expires") by default; a past value is kept (not cleared) so
//! [`expiry_label`] can display it as expired. See
//! [`build_share_link_with_role`], [`is_expired_link`], and
//! [`format_unix_date`].
//!
//! Opt-in expiry encoding (T999, additive): the pre-T999 builders and
//! the plain `generate`/`generate_with` paths still do *not* encode
//! expiry, so their output is unchanged byte-for-byte. Only the new
//! opt-in variants -- [`build_share_link_with_role_and_expiry`], the
//! pure [`generate_link_string`], and
//! [`ShareState::generate_with_expiry`] -- append an `exp={unix}`
//! query parameter when an expiry is `Some`. This is a client-side
//! encoding only: any `i64` (including a past/negative one) is
//! appended verbatim and still parses back; rejecting an expired
//! link is a (future) server-side decision, not done here.
//!
//! Recent-links history (T1077): every *successful*
//! `generate`/`generate_with`/`generate_with_expiry` records its
//! stored link at the front of [`ShareState::history`] (most recent
//! first, deduped by link string, capped at [`MAX_SHARE_HISTORY`]
//! entries, timestamped with the current system time; failed
//! generations record nothing). [`ShareState::record_history`] is
//! the injectable-timestamp core of that recording, and the panel
//! lists the history (truncated link, role, date) with a Copy
//! button per entry. [`ShareState::clear_history`] empties only the
//! history; [`ShareState::reset`] clears it along with everything
//! else (back to the default state).
//!
//! Expiry display polish (T1689; native side of migration 3.12.3 --
//! the web share landing page itself is the web app, out of scope
//! here): [`expiry_label`] renders relative remaining time via
//! [`format_expiry_remaining`] (`"Expires in 3h 12m"` /
//! `"Expires today"` / `"Expired"` / `"No expiry"`) instead of the
//! T784 calendar-date form; [`ShareState::show_panel_with`] shows it
//! next to the generated link (only when a link is present) and
//! keeps an expired link visible rather than auto-clearing it.
//! [`is_expired`] is the free-function alias of [`is_expired_link`];
//! [`clear_expired_link`] (free function and method) is the explicit
//! opt-in way to drop an expired link -- the panel never calls it
//! automatically.
//!
//! Project-scoped share URL (T1840): [`share_url_for_project`] returns
//! the stored link only when
//! [`ShareState::generated_for_project_id`] exactly matches the
//! requested project (and that id is non-blank); a stale link
//! generated for another project is never returned for the wrong
//! project. [`share_link_matches_project`] is its boolean delegate.
//!
//! Project-filtered history views (T2028):
//! [`share_history_for_project`] returns references to the
//! [`ShareState::history`] entries whose
//! [`ShareHistoryEntry::project_id`] exactly matches the trimmed
//! query (a blank query yields no entries), in stored order, and
//! [`share_history_project_ids`] lists the distinct project ids in
//! the history in first-appearance order. Both are pure read-only
//! projections; neither dedupes entries by link nor mutates state
//! (see [`dedupe_share_history`] for that cleanup).
//!
//! Latest-entry lookup (T2065): [`share_history_latest_for_project`]
//! delegates its filtering to [`share_history_for_project`] and
//! returns the matching entry with the maximum
//! [`ShareHistoryEntry::generated_at_unix`] (ties go to the last such
//! entry in stored order; `None` when nothing matches). The
//! timestamp -- not stored position -- is the primary key: although
//! [`ShareState::record_history`] prepends (most recent first), a
//! history assigned directly or stamped non-monotonically need not
//! be in timestamp order.
//!
//! Overall latest / total (T2086): [`share_history_latest`] applies
//! the same maximum-[`ShareHistoryEntry::generated_at_unix`] scan
//! (ties to the last entry in stored order) across the whole
//! [`ShareState::history`] with no project filter, and
//! [`share_history_total_links`] returns the length of that history
//! via [`ShareState::history`].
//!
//! Unconditional current-link clear (T2114): [`clear_share_link`]
//! (free function and [`ShareState::clear_share_link`] method) drops
//! the currently stored link and `copied` flag regardless of expiry,
//! returning whether either was present. Provenance
//! ([`ShareState::generated_for_project_id`]), expiry
//! ([`ShareState::expires_at_unix`]), and history are left untouched,
//! so [`share_url_for_project`] (T1840) simply returns `None` for the
//! cleared state. Contrast [`clear_expired_link`] (T1689, expired
//! only) and [`ShareState::clear_history`] (history only).
//!
//! History emptiness predicates (T2133): [`share_history_is_empty`]
//! reports whether [`ShareState::history`] holds no stored entries,
//! and [`share_history_is_nonempty`] is its exact negation. Both are
//! plain read-only checks on the stored entries -- no link deduping
//! or blank-link filtering -- and neither mutates state.
//!
//! Upload-in-progress panel status (T2363): while an upload is in
//! flight ([`ShareState::is_upload_pending`]) the panel renders an
//! indeterminate spinner plus `"Uploading…"`
//! ([`ShareState::upload_pending_label`]) above the link area and
//! suppresses the idle `"No link generated yet."` hint. The upload
//! channel reports only completion (no byte fraction), so there is
//! deliberately no determinate progress bar.
//!
//! Expiry preset picker (T1822): [`EXPIRY_PRESET_OPTIONS`] pins the
//! panel's selectable next-upload lifetimes in hours -- the same
//! units as the `expires_hours` field of [`ShareUploadRequest`]
//! (`perform_share_upload` turns `Some(h)` into
//! `expiresAt = now + h` hours and omits the field for `None`) --
//! and [`expiry_preset_label`] maps a preset to its option label
//! (`"Custom"` for a value not in the table). The panel's "Expires"
//! combo only sets [`ShareState::expiry_preset`]; it has no side
//! effects on the stored link or [`ShareState::expires_at_unix`]
//! (consumption by `generate_async` is the T1756 wiring below).
//!
//! Cloud upload worker (T1130, P0 per `SHARE-CLOUD-DESIGN.md` §5/§6):
//! [`spawn_share_upload`] runs a std-only HTTP/1.1 `POST /shares`
//! multipart upload (`file`, plus optional `expiresAt` in ms) on a
//! named worker thread and reports through an mpsc channel;
//! [`build_multipart_upload_body`] and
//! [`parse_share_upload_response_with_expiry`] are its pure
//! body/response halves.
//! [`ShareState::generate_async`]/[`ShareState::poll_upload`] own that
//! channel, and [`ShareState::store_server_link`] stores a server URL
//! directly, bypassing the T784 role funnel in `set_link`. The worker's
//! success payload ([`ShareUploadSuccess`]) also carries the server's
//! `expiresAt` (ms converted to Unix seconds), which `poll_upload`
//! adopts via [`ShareState::store_server_link_for`] (or via
//! `store_server_link` + setting the expiry when the upload carries no
//! project provenance) so the panel label no longer reads `"No expiry"`
//! for a 24 h server link (T1756, AUDIT-COLLAB-312 §3.12.3). Only
//! `http://` bases are supported (the P0 loopback deployment); an
//! `https://` base yields the honest error
//! "https share upload requires TLS backend" via the channel. The
//! synchronous panel Generate button that used the pure placeholder
//! builders above was removed in T1988 (AUDIT-COLLAB-312); the real
//! upload is driven app-side (see the module note above).
//!
//! Reverse parsing (T886, pure; extended by T999): [`parse_share_link`]
//! inverts [`build_share_link_with_role`] (and the T999 expiry
//! variant) -- it splits a built (or legacy bare) link at its last
//! `/p/` segment boundary into a [`ParsedShareLink`]
//! `{ base_url, project_id, role, expires_at_unix }`, reading the
//! role back from the `role` query parameter, the expiry back from
//! `exp`, and discarding any fragment. See [`parse_share_link`] for
//! the exact semantics, including the canonical-base rule for links
//! built from a base that already ended in `/p`.
//!
//! Wire-up: hold a [`ShareState`] in app state and render the panel
//! each frame, either inline with [`show_share_panel`] /
//! [`ShareState::show_panel`] or as a window with
//! [`show_share_window`]. A link generated for one project is cleared
//! automatically when the rendered `project_id` changes (an id that
//! sanitizes to empty renders a "No project selected" hint instead of
//! any generate affordance, T1988); only a link assigned
//! to [`ShareState::link`] by hand needs a manual [`ShareState::reset`]
//! on a project change:
//!
//! ```ignore
//! // default panel (displays the stored/uploaded link; T1988: no
//! // placeholder Generate button is rendered):
//! share::show_share_panel(ui, &mut self.share, &self.project_id);
//! // the builder parameter is kept for back-compat but no longer
//! // invoked by the panel render (deprecated-unwired, T1988):
//! share::show_share_panel_with(ui, &mut self.share, &self.project_id,
//!                              &|id| build_share_link("https://example.test", id));
//! ```

use egui::{Button, Context, TextEdit, Ui, Window};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

/// Base URL used by [`default_share_link`] / the panel's default
/// Generate behaviour. [`build_share_link`] appends `/p/{id}` to it.
pub const DEFAULT_BASE_URL: &str = "https://app.openreel.video";

// ---------------------------------------------------------------------------
// Role
// ---------------------------------------------------------------------------

/// Access role carried by a share link (T784).
///
/// `Viewer` is the default and is URL-compatible with links generated
/// before this layer existed: it adds nothing to the URL (see
/// [`build_share_link_with_role`]). Only `Editor` is encoded, as the
/// `role=editor` query parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShareRole {
    /// Read-only share (default). Produces the bare legacy link.
    #[default]
    Viewer,
    /// Editable share. Encoded as `?role=editor` / `&role=editor`.
    Editor,
}

impl ShareRole {
    /// Exact wire string used in the `role` query parameter:
    /// `"viewer"` or `"editor"` (lowercase).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Editor => "editor",
        }
    }

    /// Human-readable panel label: `"Viewer"` or `"Editor"`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Viewer => "Viewer",
            Self::Editor => "Editor",
        }
    }

    /// Parse a wire/role string leniently: surrounding whitespace and
    /// case are ignored, so `"editor"`, `"Editor"`, and `" EDITOR "`
    /// are [`Self::Editor`]. *Any* other value -- `"viewer"`, `""`, or
    /// an unknown string -- is [`Self::Viewer`]. This fail-safe default
    /// is deliberate: an unrecognised role in a pasted/configured link
    /// must never accidentally grant edit access.
    pub fn from_str(s: &str) -> Self {
        if s.trim().eq_ignore_ascii_case("editor") {
            Self::Editor
        } else {
            Self::Viewer
        }
    }

    /// Every role, in panel order (Viewer first).
    pub const ALL: &'static [ShareRole; 2] = &[Self::Viewer, Self::Editor];
}

impl std::fmt::Display for ShareRole {
    /// Formats as the wire string, like [`ShareRole::as_str`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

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

/// Append one already-formatted query parameter (`key=value`, T999
/// shared core) to `link`: `?{param}` when the link has no query yet,
/// `&{param}` when it already contains `?`. A fragment (`#...`), if
/// present, stays last (the parameter is inserted before it). The
/// caller is responsible for the blank-link check (both wrappers
/// below return blank links unchanged).
fn append_query_param(link: &str, param: &str) -> String {
    let (main, fragment) = match link.find('#') {
        Some(idx) => (&link[..idx], &link[idx..]),
        None => (link, ""),
    };
    let separator = if main.contains('?') { "&" } else { "?" };
    format!("{main}{separator}{param}{fragment}")
}

/// Append `role=<role>` to `link` as a query parameter, for
/// [`ShareRole::Editor`] only: `?role=editor` when the link has no
/// query yet, `&role=editor` when it already contains `?`. A fragment
/// (`#...`), if present, stays last (the parameter is inserted before
/// it). [`ShareRole::Viewer`] -- and blank links -- are returned
/// unchanged, so viewer links are byte-identical to the legacy bare
/// link.
fn append_role_query(link: &str, role: ShareRole) -> String {
    if role == ShareRole::Viewer || link.trim().is_empty() {
        return link.to_string();
    }
    append_query_param(link, &format!("role={}", role.as_str()))
}

/// Append `exp={unix}` to `link` as a query parameter (T999), reusing
/// `append_query_param`'s `append_role_query` joining rules (`?`/`&`
/// separator, inserted before any `#fragment`). Only `Some(t)` is
/// appended -- any `i64` verbatim, including `0`, negative, and past
/// values (an expired link still parses; rejecting it would be a
/// server-side decision, this encoding is client-side only). `None`
/// ("never expires", the default) and blank links are returned
/// unchanged, so pre-T999 links stay byte-identical unless a caller
/// explicitly opts in with `Some`.
fn append_expiry_query(link: &str, expires_at_unix: Option<i64>) -> String {
    let Some(expires_at) = expires_at_unix else {
        return link.to_string();
    };
    if link.trim().is_empty() {
        return link.to_string();
    }
    append_query_param(link, &format!("exp={expires_at}"))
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
///
/// This is the legacy viewer-only form: it delegates to
/// [`build_share_link_with_role`] with [`ShareRole::Viewer`], so its
/// output is byte-identical to the pre-T784 link for every input.
pub fn build_share_link(base_url: &str, project_id: &str) -> String {
    build_share_link_with_role(base_url, project_id, ShareRole::Viewer)
}

/// Like [`build_share_link`], plus an access role (T784).
///
/// Compatibility guarantee: for [`ShareRole::Viewer`] (the default)
/// the result is *exactly* [`build_share_link`]'s bare
/// `{base}/p/{id}` -- no query parameter is added, so links/tests
/// pinned before the role layer are unchanged byte-for-byte. For
/// [`ShareRole::Editor`] the bare link gains `role=editor` as a query
/// parameter: `?role=editor` if the built link has no `?` yet,
/// `&role=editor` if the base already brought a query (see
/// `append_role_query` for the fragment rule).
///
/// An id that sanitizes to empty still yields the trimmed base alone,
/// *without* a role parameter: there is no share target for the role
/// to describe.
pub fn build_share_link_with_role(base_url: &str, project_id: &str, role: ShareRole) -> String {
    let base = base_url
        .trim()
        .trim_end_matches(|c: char| c == '/' || c.is_whitespace());
    let id = sanitize_project_id(project_id);
    if id.is_empty() {
        return base.to_string();
    }
    let bare = if base.is_empty() {
        format!("/p/{id}")
    } else if base_has_p_path_segment(base) {
        format!("{base}/{id}")
    } else {
        format!("{base}/p/{id}")
    };
    append_role_query(&bare, role)
}

/// Like [`build_share_link_with_role`], plus opt-in expiry encoding
/// (T999): when `expires_at_unix` is `Some(t)` the built link gains
/// an `exp={t}` query parameter (same `?`/`&` joining and
/// before-`#fragment` placement as the role parameter, via
/// `append_expiry_query`/`append_query_param` -- the shared core of
/// `append_role_query`); when it is `None` nothing is appended.
///
/// Compatibility guarantee: existing builders are untouched, so
/// `expires_at_unix == None` reproduces [`build_share_link_with_role`]
/// byte-for-byte for every input (in particular Viewer+`None` is the
/// legacy bare link and Editor+`None` is `?role=editor`). With
/// `Some`, Viewer gains only `?exp={t}` (no role parameter is ever
/// emitted for Viewer) and Editor gains `&exp={t}` after
/// `role=editor`.
///
/// Encoding is client-side only and deliberately unvalidated: *any*
/// `i64` is appended verbatim, including `0`, negative, and past
/// values -- an already-expired link still builds and parses back
/// (see [`parse_share_link`]); whether a server would reject it is
/// not decided here. As with the role, an id that sanitizes to empty
/// yields the trimmed base alone, *without* an `exp` parameter: there
/// is no share target for the expiry to describe.
pub fn build_share_link_with_role_and_expiry(
    base: &str,
    id: &str,
    role: ShareRole,
    expires_at_unix: Option<i64>,
) -> String {
    let link = build_share_link_with_role(base, id, role);
    if expires_at_unix.is_none() || sanitize_project_id(id).is_empty() {
        return link;
    }
    append_expiry_query(&link, expires_at_unix)
}

/// Purely compose the link [`ShareState::generate_with_expiry`] would
/// store for (`base`, `id`) from `state`'s current role and expiry
/// (T999): exactly
/// `build_share_link_with_role_and_expiry(base, id, state.role, state.expires_at_unix)`.
/// Does not touch stored state -- no `link` is stored, `copied` and
/// `generated_for_project_id` are left alone -- so callers can preview
/// or hand out the would-be link without generating/storing one. The
/// plain stored link (`state.link`, built by `generate`/
/// `generate_with`) never carries `exp`; see
/// [`ShareState::current_link_with_expiry`] for deriving the
/// expiry-bearing form from an already-stored link.
pub fn generate_link_string(state: &ShareState, base: &str, id: &str) -> String {
    build_share_link_with_role_and_expiry(base, id, state.role, state.expires_at_unix)
}

/// The panel's default link builder: the local placeholder
/// `https://app.openreel.video/p/{id}` (see the module-level cloud TODO).
pub fn default_share_link(project_id: &str) -> String {
    build_share_link(DEFAULT_BASE_URL, project_id)
}

/// [`default_share_link`] with an explicit role; see
/// [`build_share_link_with_role`]. Viewer yields the bare placeholder.
pub fn default_share_link_with_role(project_id: &str, role: ShareRole) -> String {
    build_share_link_with_role(DEFAULT_BASE_URL, project_id, role)
}

// ---------------------------------------------------------------------------
// Parsing (reverse of building, T886)
// ---------------------------------------------------------------------------

/// A share link broken back into its parts by [`parse_share_link`]
/// (T886; `expires_at_unix` added by T999). See that function for the
/// exact splitting rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedShareLink {
    /// Canonical base URL: the part before the last `/p/` segment
    /// boundary in the fragment-stripped link, e.g. `https://x.test`
    /// for `https://x.test/p/{id}`. For a link built from a base that
    /// already ended in `/p` (the builder's reuse case) that trailing
    /// `/p` segment is *dropped*, so this is the base without it; for
    /// the empty-base relative link `/p/{id}` it is `""`. A base that
    /// itself carried a query (builder quirk, see [`parse_share_link`])
    /// keeps that query here, e.g. `https://x.test?x=1`.
    pub base_url: String,
    /// Project id segment after the `/p/` boundary, normalized
    /// through [`sanitize_project_id`] (after percent-decoding, so a
    /// builder-encoded segment round-trips instead of
    /// double-encoding). Guaranteed non-empty when a link parses.
    pub project_id: String,
    /// Role read from the `role` query parameter
    /// ([`ShareRole::Viewer`] when absent); see [`parse_share_link`].
    pub role: ShareRole,
    /// Expiry read from the `exp` query parameter (T999;
    /// `build_share_link_with_role_and_expiry`): `Some(t)` for the
    /// first `exp` parameter when its value parses as an `i64`
    /// (any value, including past/negative -- expired links still
    /// parse), `None` when the parameter is absent or its first
    /// value is unparseable. Legacy/pre-T999 links (which never
    /// carried `exp`) therefore parse with `None` ("never expires").
    pub expires_at_unix: Option<i64>,
}

/// Percent-decode `%XX` escapes in a path segment (inverse of
/// `percent_encode_path_segment`): valid hex escapes become bytes,
/// anything else (including a dangling/invalid `%`) passes through
/// verbatim. Bytes are decoded as lossy UTF-8. `+` is *not* a space
/// -- this is a path segment, not a query string.
fn percent_decode_path_segment(input: &str) -> String {
    fn hex_value(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                out.push((high << 4) | low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Normalize a raw id segment from a link: percent-decode it (the
/// inverse of the builder's encoding, so `a%20b` round-trips to the
/// sanitized id `a%20b` instead of double-encoding to `a%2520b`),
/// then run it through [`sanitize_project_id`]. `None` when nothing
/// survives sanitizing (empty / whitespace-only segment).
fn parsed_project_id(raw_segment: &str) -> Option<String> {
    let id = sanitize_project_id(&percent_decode_path_segment(raw_segment));
    if id.is_empty() {
        None
    } else {
        Some(id)
    }
}

/// Value of the *first* query parameter in `main` (fragment already
/// stripped) whose key is exactly `key` (lowercase; `xrole=` does not
/// count for `"role"`): split at the first `?`, split the query on
/// `&`, and return the first match's value (`""` for a bare `key`
/// with no `=`). `None` when there is no query or no such parameter.
/// Shared by `role_from_link_query` and `expires_from_link_query`
/// so both keep identical first-wins semantics.
fn first_query_param_value<'a>(main: &'a str, key: &str) -> Option<&'a str> {
    let query_start = main.find('?')?;
    let query = &main[query_start + 1..];
    for param in query.split('&') {
        if param.is_empty() {
            continue;
        }
        let (param_key, value) = match param.split_once('=') {
            Some((param_key, value)) => (param_key, value),
            None => (param, ""),
        };
        if param_key == key {
            return Some(value);
        }
    }
    None
}

/// Role encoded in `main`'s query (fragment already stripped): the
/// first `role` parameter's value goes through the lenient
/// [`ShareRole::from_str`], so the builder's lowercase `editor`
/// parses as [`ShareRole::Editor`], other casings (`EDITOR`,
/// `Editor`) are accepted too, and any other value (including
/// `viewer`) fails safe to [`ShareRole::Viewer`]. No `role`
/// parameter also means Viewer.
fn role_from_link_query(main: &str) -> ShareRole {
    match first_query_param_value(main, "role") {
        Some(value) => ShareRole::from_str(value),
        None => ShareRole::Viewer,
    }
}

/// Expiry encoded in `main`'s query (fragment already stripped,
/// T999): the *first* `exp` parameter wins -- even when its value is
/// invalid, in which case the result is `None` (later `exp`
/// parameters are not consulted). A parseable `i64` value (after
/// trimming surrounding whitespace, via
/// [`sanitize_expires_at_unix`]) is kept verbatim, including past
/// and negative values; absent, blank, fractional, or overflowing
/// values yield `None` ("never expires"), so legacy links without
/// `exp` parse exactly as before.
fn expires_from_link_query(main: &str) -> Option<i64> {
    first_query_param_value(main, "exp")
        .and_then(|value| sanitize_expires_at_unix(Some(value)))
}

/// Parse a share link built by [`build_share_link_with_role`], by
/// [`build_share_link_with_role_and_expiry`] (T999), or a legacy bare
/// link from [`build_share_link`], back into its
/// [`ParsedShareLink`] parts (T886): the reverse of building.
///
/// Semantics, in order:
///
/// * Surrounding whitespace is trimmed. The fragment (everything
///   from the first `#`) is then discarded, so a `role=`/`exp=` or
///   `/p/` inside a fragment is ignored and parameters *before* `#`
///   are found.
/// * Trailing `/` characters are trimmed pre-parse (from the path),
///   so `.../p/{id}/` and `.../p/{id}/?role=editor` parse.
/// * Role: exact query-parameter parsing (see `role_from_link_query`):
///   first `role` parameter wins, its value is case-insensitive
///   ([`ShareRole::from_str`]); absent or unrecognized means
///   [`ShareRole::Viewer`].
/// * Expiry (T999): exact query-parameter parsing (see
///   `expires_from_link_query`): first `exp` parameter wins, its
///   value is parsed as an `i64` (trimmed, via
///   [`sanitize_expires_at_unix`]) and kept verbatim -- past and
///   negative values included, so an expired link still parses (any
///   rejection is a server-side decision); absent or unparseable
///   means `None` ("never expires"), which is what every legacy
///   pre-T999 link parses to.
/// * Path: the part before the first `?` must contain a `/p/`
///   segment boundary. The *last* `/p/` in that path is the
///   boundary -- this inverts `base_has_p_path_segment`, including
///   its authority rule (`https://p/p/{id}` parses with base
///   `https://p`, not host-as-segment). The tail after the boundary
///   is the id segment and must contain no further `/`; it is
///   percent-decoded then sanitized via [`sanitize_project_id`]
///   (empty result -> `None`). The base is everything before the
///   boundary: scheme + host (`https://x.test`), a scheme-less
///   `example.test`, a deeper path (`https://x.test/help`), or `""`
///   for the root-relative `/p/{id}`.
/// * Builder query-base quirk: when the proper path has no `/p/`
///   at all, the last `/p/` of the whole fragment-stripped link is
///   used instead. That is the form the builder produces from a
///   base that already carried a query -- `?x=1` is part of the
///   base, so the built link is `{base}/p/{id}&role=editor` (plus
///   `&exp={t}` when an expiry was encoded, T999) with `/p/{id}`
///   *after* the `?` -- and the parse inverts it (the id then ends
///   at the `?`/`&` separator the builder appended the parameters
///   with; role/expiry extraction still finds them after that first
///   `?`). A proper path that *does* contain `/p/` is authoritative:
///   a `/p/` inside its query is never treated as the segment
///   boundary.
///
/// Round-trip: for a base without a `#` fragment and an id that
/// sanitizes non-empty, `parse_share_link(build_share_link_with_role(base, id, role))`
/// yields `role`, `sanitize_project_id(id)`, `expires_at_unix == None`,
/// and the canonical base -- the builder-trimmed base, except that a
/// base already ending in `/p` loses that segment (it is
/// indistinguishable in the built link from a base without it) -- and
/// `parse_share_link(build_share_link_with_role_and_expiry(base, id, role, expires_at_unix))`
/// additionally yields that `expires_at_unix` verbatim. An id
/// sanitizing to empty builds the bare base (no `/p/{id}`), which
/// parses to `None`. Garbage -- empty input, no `/p/` boundary, a
/// further `/` after the id, or an empty sanitized id -- is `None`.
pub fn parse_share_link(url: &str) -> Option<ParsedShareLink> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    // Fragment stripped first: nothing from the first `#` onwards
    // participates in role/expiry extraction or `/p/` detection.
    let main = url.split('#').next().unwrap_or("");
    if main.is_empty() {
        return None;
    }
    let role = role_from_link_query(main);
    let expires_at_unix = expires_from_link_query(main);

    // Proper path interpretation: the path (before the first `?`)
    // carries the last `/p/` boundary, with trailing slashes
    // pre-trimmed. When it does, this interpretation is
    // authoritative -- even when the id then proves invalid.
    let path = main.split('?').next().unwrap_or(main);
    let path = path.trim_end_matches('/');
    if path.contains("/p/") {
        let boundary = path.rfind("/p/")?;
        let raw_id = &path[boundary + "/p/".len()..];
        if raw_id.contains('/') {
            return None;
        }
        return Some(ParsedShareLink {
            base_url: path[..boundary].to_string(),
            project_id: parsed_project_id(raw_id)?,
            role,
            expires_at_unix,
        });
    }

    // Builder query-base fallback (see the doc comment): the base
    // carried its own `?`, so `/p/{id}` sits after it in the built
    // link and only exists in the whole fragment-stripped string.
    // The id segment ends at the next `?`/`&` (the role/expiry
    // separator the builder appended); a trailing `/` on it is trimmed.
    let main = main.trim_end_matches('/');
    let boundary = main.rfind("/p/")?;
    let raw_tail = &main[boundary + "/p/".len()..];
    let id_end = raw_tail.find(['?', '&']).unwrap_or(raw_tail.len());
    let raw_id = raw_tail[..id_end].trim_end_matches('/');
    if raw_id.contains('/') {
        return None;
    }
    Some(ParsedShareLink {
        base_url: main[..boundary].to_string(),
        project_id: parsed_project_id(raw_id)?,
        role,
        expires_at_unix,
    })
}

// ---------------------------------------------------------------------------
// Expiry (pure)
// ---------------------------------------------------------------------------

/// Sanitize a text expiry (e.g. from a text field or a pasted link
/// parameter) into `expires_at_unix` form (T784): `None`, blank, or
/// unparseable input (non-numeric, fractional, overflowing `i64`)
/// becomes `None` ("never expires"); a parseable integer is kept
/// verbatim -- *even when it is in the past*. Keeping a past value is
/// deliberate: it lets [`expiry_label`] display "Expired" instead of
/// silently pretending the link never expires. Surrounding whitespace
/// and a leading `+`/`-` follow `i64` parsing after trimming.
pub fn sanitize_expires_at_unix(raw: Option<&str>) -> Option<i64> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    raw.parse::<i64>().ok()
}

/// Whether the link described by `state` is expired at `now_unix`
/// (Unix epoch seconds) (T784).
///
/// Boundary: the link is expired *at* its expiry instant, i.e.
/// `now_unix >= expires_at_unix`. `expires_at_unix == None` ("never
/// expires") is never expired.
pub fn is_expired_link(state: &ShareState, now_unix: i64) -> bool {
    match state.expires_at_unix {
        Some(expires_at) => now_unix >= expires_at,
        None => false,
    }
}

/// Whether the link described by `state` is expired at `now_unix`
/// (T1689): the free-function form asked for by the 3.12.3 share
/// landing polish, delegating to [`is_expired_link`] so both names
/// share its exact boundary (`now_unix >= expires_at_unix`, never
/// when unset). [`ShareState::is_expired`] is the method form.
pub fn is_expired(state: &ShareState, now_unix: i64) -> bool {
    is_expired_link(state, now_unix)
}

/// Clear the stored link when it is expired at `now_unix` (T1689):
/// explicit opt-in only -- the panel deliberately does *not* call
/// this automatically (an expired link stays visible next to its
/// `"Expired"` label; see [`ShareState::show_panel_with`]). When
/// [`is_expired_link`] holds, the current link, [`ShareState::copied`]
/// flag, and generated-for project id are cleared (the same fields
/// `poll_upload` clears on a server-expired upload error) and
/// `true` is returned. The expiry itself is kept, so
/// [`expiry_label`] still reports `"Expired"` afterwards; role,
/// history, and upload state are untouched. When the link is not
/// expired (including `expires_at_unix == None`) nothing changes
/// and `false` is returned. [`ShareState::clear_expired_link`] is
/// the method form.
pub fn clear_expired_link(state: &mut ShareState, now_unix: i64) -> bool {
    if !is_expired_link(state, now_unix) {
        return false;
    }
    state.link = None;
    state.copied = false;
    state.generated_for_project_id = None;
    true
}

/// Clear the current share link unconditionally (T2114): drop
/// [`ShareState::link`] and the [`ShareState::copied`] flag whatever
/// the expiry (including "never expires"), and return whether either
/// was present beforehand (`link.is_some() || copied` -- so a stored
/// blank link still counts as present, and a stale `copied` flag
/// with no link counts too).
///
/// Unlike [`clear_expired_link`] (T1689, expired links only) there
/// is no expiry condition here. Deliberately untouched:
/// [`ShareState::generated_for_project_id`],
/// [`ShareState::expires_at_unix`], and [`ShareState::history`]
/// (as are role, expiry preset, and upload state). Keeping the
/// generated-for provenance is safe: [`share_url_for_project`]
/// (T1840) requires a stored link, so it returns `None` after this
/// clear even though the provenance still matches, and surviving
/// history entries are not resurrected as the current link.
/// Contrast [`ShareState::reset`], which clears everything, and
/// [`ShareState::clear_history`], which empties only the history.
/// [`ShareState::clear_share_link`] is the method form.
pub fn clear_share_link(state: &mut ShareState) -> bool {
    let was_present = state.link.is_some() || state.copied;
    state.link = None;
    state.copied = false;
    was_present
}

/// The stored share URL for `project_id`, if any (T1840): `Some(link)`
/// only when [`ShareState::generated_for_project_id`] is exactly
/// `Some(project_id)` *and* a non-blank link is currently stored.
///
/// The provenance comparison is exact raw equality, with no
/// trimming/sanitizing normalization, and a blank `project_id` (one
/// that sanitizes to empty -- `""`, whitespace-only, or slashes-only)
/// always yields `None`, even if it would otherwise match. A stale
/// link generated for another project is therefore never returned
/// for the wrong project: when the ids differ (including the
/// unknown-provenance case [`ShareState::generated_for_project_id`]
/// `== None`, e.g. a hand-assigned link) the result is `None` and
/// callers must not fall back to reading [`ShareState::link`]
/// directly. The recent-links [`ShareState::history`] is not
/// consulted either: a historical entry for `project_id` is not
/// resurrected when the current link is absent. Never mutates state.
pub fn share_url_for_project(state: &ShareState, project_id: &str) -> Option<String> {
    if sanitize_project_id(project_id).is_empty() {
        return None;
    }
    if state.generated_for_project_id.as_deref() != Some(project_id) {
        return None;
    }
    state
        .link
        .clone()
        .filter(|link| !link.trim().is_empty())
}

/// Whether [`share_url_for_project`] would return a link for
/// `project_id` (T1840): delegates to it, so the exact-provenance,
/// blank-id, and no-link rules are identical (a stale link generated
/// for another project never counts as a match).
pub fn share_link_matches_project(state: &ShareState, project_id: &str) -> bool {
    share_url_for_project(state, project_id).is_some()
}

/// Format a remaining lifetime in seconds as a short duration (T1689,
/// pure): `"Expired"` for `secs <= 0`, otherwise the largest unit
/// with whole-unit flooring:
///
/// * `< 60` seconds: `"{secs}s"` (e.g. `"45s"`);
/// * `< 3600`: `"{minutes}m"` (e.g. `"10m"`, leftover seconds dropped);
/// * `< 86400`: `"{hours}h"` or `"{hours}h {minutes}m"` when the
///   minute remainder is non-zero (e.g. `"3h 12m"`, `"1h"`);
/// * `>= 86400`: `"{days}d"` or `"{days}d {hours}h"` when the hour
///   remainder is non-zero (minute/second remainders dropped).
///
/// There are deliberately no weeks/months/years: the day count simply
/// grows. See [`expiry_label`] for the panel-facing label built on
/// this.
pub fn format_expiry_remaining(secs: i64) -> String {
    if secs <= 0 {
        return "Expired".to_string();
    }
    if secs < 60 {
        return format!("{secs}s");
    }
    if secs < 3_600 {
        return format!("{}m", secs / 60);
    }
    if secs < 86_400 {
        let hours = secs / 3_600;
        let minutes = (secs % 3_600) / 60;
        return if minutes == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {minutes}m")
        };
    }
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    if hours == 0 {
        format!("{days}d")
    } else {
        format!("{days}d {hours}h")
    }
}

/// Panel label for `state`'s expiry at `now_unix` (T1689 semantics,
/// replacing the T784 calendar-date form): `"No expiry"` when unset,
/// `"Expired"` when [`is_expired_link`] holds (`now_unix >= expiry`),
/// `"Expires today"` when the expiry falls on the same UTC calendar
/// day as `now_unix` (day numbers via Euclidean division, matching
/// [`format_unix_date`]'s flooring for negative timestamps), and
/// otherwise `"Expires in {remaining}"` via
/// [`format_expiry_remaining`] -- e.g. `"Expires in 3h 12m"` for an
/// expiry less than a day away but past UTC midnight, or
/// `"Expires in 1d 1h"` further out. The subtraction is checked, so
/// extreme `i64` spans saturate instead of overflowing.
pub fn expiry_label(state: &ShareState, now_unix: i64) -> String {
    let Some(expires_at) = state.expires_at_unix else {
        return "No expiry".to_string();
    };
    if now_unix >= expires_at {
        return "Expired".to_string();
    }
    if expires_at.div_euclid(86_400) == now_unix.div_euclid(86_400) {
        return "Expires today".to_string();
    }
    let remaining = expires_at.checked_sub(now_unix).unwrap_or(i64::MAX);
    format!("Expires in {}", format_expiry_remaining(remaining))
}

/// Panel summary label for `state` at `now_unix` (T2165): the
/// [`ShareRole::label`] of [`ShareState::role`] joined to
/// [`expiry_label`] (`state`, `now_unix`) with `" · "` (space,
/// U+00B7 middle dot, space) -- e.g. `"Viewer · No expiry"`,
/// `"Editor · Expired"`, or `"Editor · Expires in 3h 12m"`. This is a
/// plain composition of the two existing labels: no expiry logic is
/// reimplemented and `state` is never mutated, so every
/// [`expiry_label`] state (no expiry / expired / today / relative)
/// carries through verbatim after the role prefix.
pub fn share_state_summary_label(state: &ShareState, now_unix: i64) -> String {
    format!("{} · {}", state.role.label(), expiry_label(state, now_unix))
}

/// Format Unix epoch seconds as a UTC `YYYY-MM-DD` calendar date
/// (T784; no chrono dependency).
///
/// Small adaptation of the civil-from-days conversion in
/// `crash.rs::format_unix_timestamp_utc` (Howard Hinnant's algorithm),
/// generalised to signed input: the day number uses Euclidean
/// division (`div_euclid`), so negative timestamps floor into the
/// previous day (`-1` -> `1969-12-31`) instead of truncating toward
/// zero, and the era uses `div_euclid` so `[0, 146096]` day-of-era
/// ranges hold for dates before the epoch too. Leap years follow the
/// Gregorian rules encoded by the algorithm (2000 and 2024 are leap
/// years; 1900 and 2100 are not). Years outside `0..=9999` are printed
/// with as many digits as needed (the `{:04}` padding is a minimum).
pub fn format_unix_date(epoch_secs: i64) -> String {
    let days = epoch_secs.div_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm); eras are
    // 400-year cycles of 146097 days starting 0000-03-01-based epochs
    // shifted by 719468 days (0000-03-01 to 1970-01-01).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02}")
}

// ---------------------------------------------------------------------------
// Expiry preset picker (T1822)
// ---------------------------------------------------------------------------

/// Selectable next-upload expiry presets for the panel's "Expires"
/// combo (T1822), in panel order.
///
/// Values are lifetimes in *hours* -- verified against the upload
/// worker: [`ShareUploadRequest::expires_hours`] is sent by
/// `perform_share_upload` as `expiresAt = now_ms + hours * 3_600_000`
/// (via `expires_at_ms_after_hours`), and `None` omits the field
/// entirely. So `Some(1)` lives one hour, `Some(24)` one day, and
/// `Some(168)` seven days (168 = 7 * 24 hours); `None` ("Never")
/// leaves the request field unset, exactly as the T1756
/// `expiry_preset` default behaved (the server-side default then
/// applies). [`ShareState::generate_async`] already consumes the
/// picked value; this table is only the picker's options.
pub const EXPIRY_PRESET_OPTIONS: &[(Option<u64>, &str)] = &[
    (None, "Never"),
    (Some(1), "1 hour"),
    (Some(24), "24 hours"),
    (Some(168), "7 days"),
];

/// Panel label for an `expiry_preset` value (T1822): the matching
/// [`EXPIRY_PRESET_OPTIONS`] label (`None` -> `"Never"`, `Some(1)` ->
/// `"1 hour"`, `Some(24)` -> `"24 hours"`, `Some(168)` -> `"7 days"`).
///
/// A value outside the table (e.g. `Some(0)` or `Some(72)` set
/// programmatically) labels as `"Custom"`: displaying that label
/// never changes the value -- the combo keeps the custom preset
/// until the user picks one of the listed options.
pub fn expiry_preset_label(preset: Option<u64>) -> &'static str {
    for (value, label) in EXPIRY_PRESET_OPTIONS {
        if *value == preset {
            return *label;
        }
    }
    "Custom"
}

// ---------------------------------------------------------------------------
// Recent-links history (T1077)
// ---------------------------------------------------------------------------

/// Maximum number of entries kept in [`ShareState::history`] (T1077):
/// recording a new link beyond the cap drops the oldest entries.
pub const MAX_SHARE_HISTORY: usize = 10;

/// One previously generated share link kept in [`ShareState::history`]
/// (T1077): the stored link verbatim, the (raw) project id it was
/// generated for, the [`ShareRole`] it was generated with, and when
/// it was generated as Unix epoch seconds
/// ([`generated_at_unix`](Self::generated_at_unix), any `i64`
/// verbatim, as recorded by [`ShareState::record_history`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShareHistoryEntry {
    /// The generated (stored) link string, exactly as generated.
    pub link: String,
    /// The (raw) project id passed to the generating call.
    pub project_id: String,
    /// Role the link was generated with (recorded at generation time;
    /// later [`ShareState::set_role`] calls do not rewrite history).
    pub role: ShareRole,
    /// When the link was generated, as Unix epoch seconds.
    pub generated_at_unix: i64,
}

/// Current system time as Unix epoch seconds, saturating/falling back
/// exactly as the panel's expiry label always has: `i64::MAX` when
/// the clock is past that, `0` when it is before the epoch (or the
/// system clock is unavailable). Used for history timestamps in the
/// `generate*` paths (which take no clock parameter) and the panel.
fn system_now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Truncate `link` to at most `max_chars` characters for one-line
/// panel display (T1077), appending `…` when anything was cut.
/// Character-based (not byte-based), so multi-byte text is never
/// split mid-character.
fn truncate_link_for_display(link: &str, max_chars: usize) -> String {
    if link.chars().count() <= max_chars {
        return link.to_string();
    }
    let truncated: String = link.chars().take(max_chars).collect();
    format!("{truncated}…")
}

/// Remove duplicate and blank entries from [`ShareState::history`]
/// (T1909), returning how many entries were removed.
///
/// Deduplication is by [`ShareHistoryEntry::link`] -- the entry's
/// URL field (the struct has no field literally named `url`; its
/// fields are `link`, `project_id`, `role`, and `generated_at_unix`)
/// -- using exact string equality, with no trimming or case
/// normalization of non-blank links. The *first* occurrence of each
/// link is kept with its original `project_id`/`role`/
/// `generated_at_unix`; later duplicates are dropped entirely, so
/// their differing metadata is discarded. Survivors keep their
/// original relative order (first-occurrence order is preserved).
/// Entries whose link is blank (empty or whitespace-only, i.e.
/// `link.trim().is_empty()`, matching [`ShareState::record_history`]'s
/// blank check) are also dropped and counted in the return value.
///
/// This complements the on-insert dedupe in
/// [`ShareState::record_history`] (which refreshes and moves a
/// re-recorded link to the front): it cleans up a history that was
/// populated directly via the public `history` field, where
/// duplicates or blanks can exist. Only `state.history` is touched;
/// the current link, role, expiry, and `copied` flag are unchanged.
pub fn dedupe_share_history(state: &mut ShareState) -> usize {
    let original_len = state.history.len();
    let mut seen: Vec<String> = Vec::with_capacity(original_len);
    state.history.retain(|entry| {
        if entry.link.trim().is_empty() {
            return false;
        }
        if seen.iter().any(|link| link == &entry.link) {
            return false;
        }
        seen.push(entry.link.clone());
        true
    });
    original_len - state.history.len()
}

/// The URLs in [`ShareState::history`] (T1909): each entry's
/// [`ShareHistoryEntry::link`] cloned, in stored history order
/// (most recent first for histories built via
/// [`ShareState::record_history`]). This is a plain projection -- it
/// neither dedupes nor filters blanks; call
/// [`dedupe_share_history`] first for a cleaned-up list. Empty when
/// the history is empty; never mutates state.
pub fn share_history_urls(state: &ShareState) -> Vec<String> {
    state
        .history
        .iter()
        .map(|entry| entry.link.clone())
        .collect()
}

/// History entries for one project (T2028): references to the
/// [`ShareState::history`] entries whose
/// [`ShareHistoryEntry::project_id`] exactly matches `project_id`,
/// in stored history order (most recent first for histories built
/// via [`ShareState::record_history`]).
///
/// The query is trimmed of surrounding whitespace first, and a
/// blank query (`""` or whitespace-only) yields an empty vec --
/// even if an entry's `project_id` is itself blank -- so a blank
/// query never matches anything. Matching against the entries is
/// otherwise exact: case-sensitive, with no trimming or
/// normalization of the stored `project_id`s, so `"Proj1"`,
/// `"proj1 "`, and `"/proj1"` do not match a `"proj1"` query (and
/// vice versa). No link deduping or blank-link filtering is done
/// here; call [`dedupe_share_history`] first for a cleaned-up
/// history. Never mutates state.
pub fn share_history_for_project<'a>(
    state: &'a ShareState,
    project_id: &str,
) -> Vec<&'a ShareHistoryEntry> {
    let project_id = project_id.trim();
    if project_id.is_empty() {
        return Vec::new();
    }
    state
        .history
        .iter()
        .filter(|entry| entry.project_id == project_id)
        .collect()
}

/// Distinct project ids in [`ShareState::history`] (T2028): each
/// entry's [`ShareHistoryEntry::project_id`] cloned verbatim, in
/// first-appearance order (the order entries are stored, most
/// recent first for histories built via
/// [`ShareState::record_history`]), with duplicates removed by
/// exact string equality -- no trimming or case normalization, so
/// `"a"`, `"a "`, and `"A"` are three distinct ids. Blank ids are
/// kept verbatim like any other value (unlike
/// [`share_history_for_project`], whose blank *query* matches
/// nothing). Empty when the history is empty; never mutates state.
pub fn share_history_project_ids(state: &ShareState) -> Vec<String> {
    let mut project_ids: Vec<String> = Vec::new();
    for entry in &state.history {
        if !project_ids.contains(&entry.project_id) {
            project_ids.push(entry.project_id.clone());
        }
    }
    project_ids
}

/// Latest history entry for one project (T2065): the entry returned
/// by [`share_history_for_project`] with the maximum
/// [`ShareHistoryEntry::generated_at_unix`], or `None` when that
/// filter yields nothing (no match, an empty history, or a blank
/// query).
///
/// Filtering is delegated verbatim to [`share_history_for_project`]
/// (T2028), so the query is trimmed, a blank query matches nothing,
/// and stored project ids are matched exactly (case-sensitive, no
/// trimming/normalization of the stored values). Like that filter,
/// this function does no link deduping or blank-link filtering and
/// never mutates state; it returns a reference to the stored entry.
///
/// "Latest" is defined primarily by `generated_at_unix`, *not* by
/// stored position. [`ShareState::record_history`] inserts each new
/// entry at the front of the history (`insert(0, …)`), so a history
/// built through it (or through the `generate*` paths) is stored
/// most-recent-first and its first matching entry would normally
/// also carry the newest timestamp. But `record_history` stores the
/// caller-supplied `now_unix` verbatim (any `i64`), and a history
/// can also be assigned directly via the public `history` field, so
/// stored order need not agree with timestamp order. Picking by
/// maximum `generated_at_unix` keeps the result independent of
/// those variations. When several matching entries share the
/// maximum timestamp, the *last* such entry in stored order wins
/// (the scan below replaces the current best on `>=`): an explicit,
/// deterministic tie-break, not a claim about recording order.
pub fn share_history_latest_for_project<'a>(
    state: &'a ShareState,
    project_id: &str,
) -> Option<&'a ShareHistoryEntry> {
    let mut latest: Option<&'a ShareHistoryEntry> = None;
    for entry in share_history_for_project(state, project_id) {
        match latest {
            Some(current) if entry.generated_at_unix < current.generated_at_unix => {}
            _ => latest = Some(entry),
        }
    }
    latest
}

/// Latest history entry overall (T2086): the entry in
/// [`ShareState::history`] with the maximum
/// [`ShareHistoryEntry::generated_at_unix`], or `None` when the
/// history is empty.
///
/// This is the unfiltered counterpart of
/// [`share_history_latest_for_project`] (T2065), reusing its scan
/// pattern verbatim: the timestamp, not stored position, is the
/// primary key, and when several entries share the maximum
/// timestamp the *last* such entry in stored order wins (the scan
/// replaces the current best unless the candidate is strictly
/// older). Unlike the per-project lookup there is no query to
/// trim and no project matching, so every stored entry is a
/// candidate regardless of its `project_id` (including a blank
/// one). Like T2065, no link deduping or blank-link filtering is
/// done and state is never mutated; a reference to the stored
/// entry is returned.
pub fn share_history_latest<'a>(state: &'a ShareState) -> Option<&'a ShareHistoryEntry> {
    let mut latest: Option<&'a ShareHistoryEntry> = None;
    for entry in state.history() {
        match latest {
            Some(current) if entry.generated_at_unix < current.generated_at_unix => {}
            _ => latest = Some(entry),
        }
    }
    latest
}

/// Total number of stored history entries (T2086): the length of
/// [`ShareState::history`], via the [`ShareState::history`]
/// accessor. This is a plain count of stored entries -- no link
/// deduping or blank-link filtering is done (see
/// [`dedupe_share_history`] for that cleanup) -- and state is
/// never mutated.
pub fn share_history_total_links(state: &ShareState) -> usize {
    state.history().len()
}

/// Whether the stored history is empty (T2133): `true` iff
/// [`ShareState::history`] -- read via the [`ShareState::history`]
/// accessor (T2086) -- holds no entries. This is a plain
/// stored-entries check: no link deduping or blank-link filtering
/// is done (see [`dedupe_share_history`] for that cleanup), and
/// state is never mutated. The exact negation is
/// [`share_history_is_nonempty`].
pub fn share_history_is_empty(state: &ShareState) -> bool {
    state.history().is_empty()
}

/// Whether the stored history is nonempty (T2133): `true` iff
/// [`ShareState::history`] -- read via the [`ShareState::history`]
/// accessor (T2086) -- holds at least one entry. This is the exact
/// negation of [`share_history_is_empty`], to which it delegates,
/// so the two predicates always agree. Like it, this is a plain
/// stored-entries check (no deduping or blank-link filtering) and
/// state is never mutated.
pub fn share_history_is_nonempty(state: &ShareState) -> bool {
    !share_history_is_empty(state)
}

// ---------------------------------------------------------------------------
// Cloud share upload (T1130, P0 per SHARE-CLOUD-DESIGN.md)
// ---------------------------------------------------------------------------

/// Sanitized "sharing unavailable" message (design §6, mirroring the
/// web `ShareUnavailableError` default in
/// `apps/web/src/services/share-service.ts:18-26`): used for HTML
/// fallbacks, unparseable/non-JSON bodies, malformed responses, and
/// transport failures. Raw upstream/transport text is never surfaced
/// (design §6).
pub const SHARE_UNAVAILABLE_MESSAGE: &str =
    "Sharing is not available on this deployment/server.";

/// Sanitized expired message (design §6, mirroring the web 410 error
/// `Error("This share link has expired")` in
/// `apps/web/src/services/share-service.ts:51-53`).
pub const SHARE_EXPIRED_MESSAGE: &str = "This share link has expired";

/// Human-readable form of the server's `invalid_expiry` 400 (design
/// §3.1/§5.1: a past/over-TTL `expiresAt` is rejected with
/// `400 {error:'invalid_expiry'}` -- a server change the design
/// proposes; today's server ignores the field and answers 24h).
pub const SHARE_INVALID_EXPIRY_MESSAGE: &str = "Invalid expiry (invalid_expiry)";

/// Honest error for `https://` upload bases (prompt/T1130): this
/// worker is std-only HTTP/1.1 and has no TLS backend (cf. the T923
/// `https requires TLS backend` note cited in design §4.1).
pub const SHARE_HTTPS_REQUIRES_TLS_MESSAGE: &str =
    "https share upload requires TLS backend";

/// Bounded dial timeout for the cloud upload worker
/// (`RUNNER-TIMEOUT-POLICY.md` §5/§8 P2-1, class E): the TCP connect
/// is armed at 30 s via `connect_timeout` instead of the previously
/// unbounded `TcpStream::connect` (which burned the OS SYN-retry
/// budget against a firewalled/slow host before any timeout armed).
pub const SHARE_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Per-operation socket timeout for the cloud upload worker (§5/§8
/// P2-1): each read/write syscall is bounded at 30 s (idle-timeout
/// semantics -- a large upload re-arms per chunk, which is accepted
/// for a bulk upload; see `SHARE_CONNECT_TIMEOUT`).
pub const SHARE_IO_TIMEOUT: Duration = Duration::from_secs(30);

/// One cloud share upload (T1130): which cloud base to POST to, which
/// local file to upload as the multipart `file` part, and how long
/// the share should live.
///
/// Deviation from the design's field naming, documented: the wire
/// field is `expiresAt` (milliseconds since the Unix epoch, design
/// §3.1/§5.1), while this struct carries `expires_hours` (a duration,
/// per the T1130 brief). The worker converts it at send time to
/// `expiresAt = now_ms + expires_hours * 3_600_000` and omits the
/// field entirely when `None` (server default: 24h, design §3.1/S4).
/// There is deliberately no token field: P0 loopback is keyless
/// (design §4.2.4) and the separate cloud token is P1 (§4.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareUploadRequest {
    /// Cloud base URL, `http://host[:port][/path-prefix]` (P0
    /// default in the design: `http://localhost:8787`, §4.2.4). The
    /// upload path is `{path-prefix}/shares` (design §5.1
    /// `POST {cloudBase}/shares`). `https://` bases are rejected via
    /// the result channel (see [`SHARE_HTTPS_REQUIRES_TLS_MESSAGE`]).
    pub base_url: String,
    /// Local file whose bytes are sent as the multipart `file` part
    /// (design §2: rendered media, not project JSON). Its leaf name
    /// becomes the part's `filename`.
    pub file_path: PathBuf,
    /// Requested lifetime in hours, converted to the wire
    /// `expiresAt` (ms epoch) by the worker; `None` omits the field
    /// (server 24h default). `Some(0)` sends `expiresAt = now`,
    /// which a design-conformant server rejects as `invalid_expiry`.
    pub expires_hours: Option<u64>,
}

/// MIME type for an upload filename, mirroring the cloud server's
/// media map (`apps/cloud/src/shared-file.ts:1-6`): the server
/// derives the stored extension/type from the part's MIME, and
/// anything outside the map becomes `.bin`/`application/octet-stream`
/// server-side. Extension matching is case-insensitive; `webm` maps
/// to `video/webm` (the map also lists `audio/webm`, which an
/// extension alone cannot distinguish -- P0 payloads are rendered
/// video, design §2).
fn share_upload_mime_for_file_name(file_name: &str) -> &'static str {
    let leaf = file_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(file_name)
        .to_ascii_lowercase();
    let extension = leaf.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
    match extension {
        "webm" => "video/webm",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

/// Filename for the multipart `file` part: the leaf name (text after
/// the last `/` or `\`), with `"`, CR, and LF replaced by `_` so the
/// header cannot be broken or split, trimmed; an empty result falls
/// back to `"file.bin"`. The server re-sanitizes the name itself
/// (`shared-file.ts:9-16`); this is only header safety.
fn sanitize_upload_file_name(file_name: &str) -> String {
    let leaf = file_name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = leaf
        .chars()
        .map(|c| {
            if c == '"' || c == '\r' || c == '\n' {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "file.bin".to_string()
    } else {
        cleaned.to_string()
    }
}

/// Build the exact `multipart/form-data` body for `POST /shares`
/// (design §5.1): one required `file` part -- the field name
/// `"file"` is the server's (`apps/cloud/src/index.ts:202-207`; a
/// missing/string `file` is `400 {error:'No file provided'}`) --
/// closed by the final boundary. Pure: no expiry field (see
/// [`build_multipart_upload_body_with_expiry`]).
///
/// Byte layout (boundary is caller-supplied and assumed free of
/// CR/LF/`"` and of occurring inside `file_bytes`):
/// `--{boundary}\r\n`, the `Content-Disposition` header
/// (`name="file"`, sanitized `filename`), a `Content-Type` header
/// inferred from the filename extension, a blank line, the raw file
/// bytes, `\r\n`, then `--{boundary}--\r\n`.
pub fn build_multipart_upload_body(
    file_bytes: &[u8],
    file_name: &str,
    boundary: &str,
) -> Vec<u8> {
    build_multipart_upload_body_with_expiry(file_bytes, file_name, boundary, None)
}

/// [`build_multipart_upload_body`] plus the optional `expiresAt`
/// part (design §3.1/§5.1, field name exactly `"expiresAt"`, value
/// in milliseconds since the Unix epoch): when `expires_at_ms` is
/// `Some`, a second text part follows the `file` part; when `None`
/// the result is byte-identical to [`build_multipart_upload_body`]
/// (absent field -> server 24h default).
pub fn build_multipart_upload_body_with_expiry(
    file_bytes: &[u8],
    file_name: &str,
    boundary: &str,
    expires_at_ms: Option<i64>,
) -> Vec<u8> {
    let safe_name = sanitize_upload_file_name(file_name);
    let mime = share_upload_mime_for_file_name(file_name);
    let mut out = Vec::new();
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{safe_name}\"\r\nContent-Type: {mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(file_bytes);
    out.extend_from_slice(b"\r\n");
    if let Some(expires_at_ms) = expires_at_ms {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"expiresAt\"\r\n\r\n{expires_at_ms}\r\n"
            )
            .as_bytes(),
        );
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

/// Parse one JSON string at the start of `input` (which must begin
/// with `"` after optional leading whitespace has been consumed by
/// the caller): handles the standard escapes (`\"`, `\\`, `\/`,
/// `\b`, `\f`, `\n`, `\r`, `\t`, `\uXXXX` including surrogate pairs).
/// `None` on any malformed input (unterminated, bad escape, raw
/// control character). Std-only helper for
/// [`extract_json_string_field`]; it validates escapes but is not a
/// general JSON parser.
fn parse_json_string_at(input: &str) -> Option<String> {
    let mut chars = input.char_indices();
    if chars.next()?.1 != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some((_, c)) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => {
                let esc = chars.next()?.1;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let mut code: u32 = 0;
                        for _ in 0..4 {
                            code = code * 16 + chars.next()?.1.to_digit(16)?;
                        }
                        if (0xD800..0xDC00).contains(&code) {
                            // High surrogate: consume a following
                            // `\uDC00`-`\uDFFF` escape if present.
                            let mut peek = chars.clone();
                            let combined = (|| -> Option<char> {
                                if peek.next()?.1 != '\\' {
                                    return None;
                                }
                                if peek.next()?.1 != 'u' {
                                    return None;
                                }
                                let mut low: u32 = 0;
                                for _ in 0..4 {
                                    low = low * 16 + peek.next()?.1.to_digit(16)?;
                                }
                                if !(0xDC00..0xE000).contains(&low) {
                                    return None;
                                }
                                char::from_u32(
                                    0x1_0000 + ((code - 0xD800) << 10) + (low - 0xDC00),
                                )
                            })();
                            match combined {
                                Some(ch) => {
                                    chars = peek;
                                    out.push(ch);
                                }
                                None => out.push('\u{FFFD}'),
                            }
                        } else {
                            out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                        }
                    }
                    _ => return None,
                }
            }
            c if (c as u32) < 0x20 => return None,
            c => out.push(c),
        }
    }
    None
}

/// String value of the first `"key"` field in a JSON object body
/// (std-only extraction, no JSON dependency): finds `"key"`, a
/// following `:`, and a JSON string (see [`parse_json_string_at`]).
/// Non-string values and absent keys yield `None`; a later duplicate
/// string field is still considered. Keys are matched exactly
/// (case-sensitive), like the server's `shareId`/`shareUrl`/
/// `expiresAt`/`error` (design §5.1).
fn extract_json_string_field(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut search_from = 0;
    while let Some(rel) = body[search_from..].find(&needle) {
        let after_key = search_from + rel + needle.len();
        let rest = body[after_key..].trim_start();
        if let Some(value) = rest.strip_prefix(':') {
            if let Some(parsed) = parse_json_string_at(value.trim_start()) {
                return Some(parsed);
            }
        }
        search_from = after_key;
    }
    None
}

/// Successful `POST /shares` response (T1756): the share URL plus the
/// server's expiry adopted into `expires_at_unix` form. The wire
/// `expiresAt` field (design §3.1/§5.1, `201 {shareId, shareUrl,
/// expiresAt}`) is milliseconds since the Unix epoch; it is converted
/// to whole Unix seconds (Euclidean division, so a sub-second
/// remainder floors away) when it is a parseable integer, and is
/// `None` when the field is absent or unparseable/non-integer -- a
/// link whose URL is usable still succeeds, it just carries no known
/// expiry (the pre-T1756 behaviour for every upload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareUploadSuccess {
    /// Share URL (the first usable of `shareUrl`/`url`/`shareId`/`id`;
    /// see [`parse_share_upload_response_with_expiry`]).
    pub url: String,
    /// Server `expiresAt` as Unix epoch seconds, or `None` when the
    /// response carried no parseable integer `expiresAt`.
    pub expires_at_unix: Option<i64>,
}

/// Integer value of the first `"key"` field in a JSON object body
/// (std-only companion to [`extract_json_string_field`], T1756): the
/// value may be a JSON integer or a quoted integer string (both are
/// accepted at face value rather than inventing a third wire form).
/// Fractional/exponent numbers, non-numeric tokens, and absent keys
/// yield `None` (a later duplicate integer field is still considered;
/// a malformed first occurrence does not shadow it, unlike a parsed
/// one). Keys are matched exactly (case-sensitive), like `expiresAt`.
fn extract_json_i64_field(body: &str, key: &str) -> Option<i64> {
    let needle = format!("\"{key}\"");
    let mut search_from = 0;
    while let Some(rel) = body[search_from..].find(&needle) {
        let after_key = search_from + rel + needle.len();
        let rest = body[after_key..].trim_start();
        if let Some(value) = rest.strip_prefix(':') {
            let value = value.trim_start();
            if let Some(parsed) = parse_json_string_at(value) {
                if let Ok(parsed) = parsed.trim().parse::<i64>() {
                    return Some(parsed);
                }
            } else {
                let token_end = value
                    .find(|c: char| !(c.is_ascii_digit() || c == '-' || c == '+'))
                    .unwrap_or(value.len());
                // A fraction/exponent suffix is not an integer-ms
                // expiry; keep scanning rather than truncating it.
                let fractional =
                    matches!(value[token_end..].chars().next(), Some('.' | 'e' | 'E'));
                if !fractional {
                    if let Ok(parsed) = value[..token_end].parse::<i64>() {
                        return Some(parsed);
                    }
                }
            }
        }
        search_from = after_key;
    }
    None
}

/// Wire `expiresAt` (ms since the Unix epoch) -> `expires_at_unix`
/// (whole seconds, T1756): Euclidean division, so any sub-second
/// remainder floors toward negative infinity (a server expiry is a
/// positive ms instant in practice, where this is plain truncation).
fn expires_at_unix_from_ms(expires_at_ms: Option<i64>) -> Option<i64> {
    expires_at_ms.map(|ms| ms.div_euclid(1_000))
}

/// Classify a `POST /shares` response (T1130), mirroring the web
/// share-service taxonomy (design §6, adapted from GET-info to the
/// upload POST): on success returns a [`ShareUploadSuccess`] (the
/// share URL plus the server's `expiresAt` as Unix seconds, T1756);
/// on failure a sanitized taxonomy message (never raw body text,
/// except a 400's allowlisted server `{error}` string per design §6).
///
/// Order (web parity, `apps/web/src/services/share-service.ts`):
/// 1. `410` -> [`SHARE_EXPIRED_MESSAGE`] (web:51-53), whatever the
///    body -- checked first, even for HTML.
/// 2. HTML body (first non-whitespace byte `<`: a static host's SPA
///    fallback is the `index.html` page, not JSON) ->
///    [`SHARE_UNAVAILABLE_MESSAGE`] (web:58-60), any status. The
///    signature carries no `Content-Type`, so the body is sniffed.
/// 3. `400` -> the server `{error}` string verbatim when it is a
///    non-empty JSON string (design §6 "Rejected"; the in-tree
///    messages `No file provided`/`invalid_expiry`-class are safe),
///    except `invalid_expiry` (design §3.1), which maps to
///    [`SHARE_INVALID_EXPIRY_MESSAGE`]. A 400 without a usable
///    `{error}` -> unavailable.
/// 4. Any other non-2xx -> unavailable (web:80-82 `!response.ok`).
///    Deviation, documented: the GET-info JSON-404 "no such share"
///    branch (web:71-78) has no upload analogue, so a POST 404 is
///    also unavailable here.
/// 5. 2xx carrying a non-empty `{error}` string -> unavailable
///    (web:84-87, 2xx-with-error-body).
/// 6. 2xx success: the first non-empty string among `shareUrl`,
///    `url`, `shareId`, `id` -- the design keys are
///    `shareId`/`shareUrl` (design §5.1, `201 {shareId, shareUrl,
///    expiresAt}`); `url`/`id` are documented fallbacks only. A
///    `shareId`-only body therefore yields the bare id (the caller
///    composes the landing URL; see the deviation note on
///    [`ShareUploadRequest`]/module docs -- this pure function has
///    no base URL to compose with, and design §1.1 warns the
///    server's hard-coded `shareUrl` host must not be trusted for
///    non-localhost deployments).
/// Anything else (non-JSON, empty, no usable field) -> unavailable.
pub fn parse_share_upload_response_with_expiry(
    status: u16,
    body: &str,
) -> Result<ShareUploadSuccess, String> {
    if status == 410 {
        return Err(SHARE_EXPIRED_MESSAGE.to_string());
    }
    if body.trim_start().starts_with('<') {
        return Err(SHARE_UNAVAILABLE_MESSAGE.to_string());
    }
    if status == 400 {
        if let Some(error) = extract_json_string_field(body, "error") {
            let error = error.trim();
            if !error.is_empty() {
                if error == "invalid_expiry" {
                    return Err(SHARE_INVALID_EXPIRY_MESSAGE.to_string());
                }
                return Err(error.to_string());
            }
        }
        return Err(SHARE_UNAVAILABLE_MESSAGE.to_string());
    }
    if !(200..300).contains(&status) {
        return Err(SHARE_UNAVAILABLE_MESSAGE.to_string());
    }
    if extract_json_string_field(body, "error")
        .is_some_and(|error| !error.trim().is_empty())
    {
        return Err(SHARE_UNAVAILABLE_MESSAGE.to_string());
    }
    for key in ["shareUrl", "url", "shareId", "id"] {
        if let Some(value) = extract_json_string_field(body, key) {
            let value = value.trim();
            if !value.is_empty() {
                return Ok(ShareUploadSuccess {
                    url: value.to_string(),
                    // T1756: adopt the server's expiresAt (ms) instead
                    // of dropping it (the pre-T1756 URL-only result
                    // left the panel label at "No expiry").
                    expires_at_unix: expires_at_unix_from_ms(extract_json_i64_field(
                        body, "expiresAt",
                    )),
                });
            }
        }
    }
    Err(SHARE_UNAVAILABLE_MESSAGE.to_string())
}

/// URL-only form of [`parse_share_upload_response_with_expiry`]
/// (T1130 signature, kept unchanged): the same taxonomy, returning
/// just the share URL/id on success and dropping the server expiry.
/// New callers that store the link in a [`ShareState`] should use the
/// `with_expiry` form so [`ShareState::poll_upload`] can adopt the
/// server's expiry instead of showing "No expiry" (T1756).
pub fn parse_share_upload_response(status: u16, body: &str) -> Result<String, String> {
    parse_share_upload_response_with_expiry(status, body).map(|success| success.url)
}

/// `now_ms + hours` in milliseconds (the `expiresAt` wire value,
/// design §3.1), `None` on overflow.
fn expires_at_ms_after_hours(now_ms: i64, expires_hours: u64) -> Option<i64> {
    const MS_PER_HOUR: u64 = 3_600_000;
    let delta_ms = i64::try_from(expires_hours.checked_mul(MS_PER_HOUR)?).ok()?;
    now_ms.checked_add(delta_ms)
}

/// Panel absolute expiry -> request duration in whole hours (T1756):
/// the inverse of [`expires_at_ms_after_hours`] used when a
/// [`ShareUploadRequest`] leaves `expires_hours` unset (see
/// [`ShareState::generate_async`]). `None` (never expires) stays
/// `None` (field omitted, server default); a past expiry clamps to
/// `Some(0)` (the worker sends `expiresAt = now`, which a
/// design-conformant server rejects as `invalid_expiry` -- honest,
/// never silently extended); the span saturates instead of
/// overflowing at the `i64` extremes. Mirrors the `app.rs`
/// `share_expires_hours` mapping so the two derivations agree.
fn expiry_hours_from_expires_at_unix(expires_at_unix: Option<i64>, now_unix: i64) -> Option<u64> {
    let expires_at = expires_at_unix?;
    let secs = expires_at.saturating_sub(now_unix).max(0);
    u64::try_from(secs / 3_600).ok()
}

/// Current Unix time in milliseconds, `None` before the epoch / on
/// clock failure / beyond `i64` milliseconds.
fn current_unix_ms() -> Option<i64> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    i64::try_from(elapsed.as_millis()).ok()
}

/// Whether `needle` occurs in `haystack` (boundary collision check).
fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Worker-side multipart boundary: pid + current time + nonce,
/// bumped until it does not occur in the file bytes (std-only -- no
/// randomness source; collision-freedom is verified, not assumed).
fn make_share_upload_boundary(file_bytes: &[u8]) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut nonce: u64 = 0;
    loop {
        let candidate = format!(
            "openreel-share-{}-{nanos}-{nonce}",
            std::process::id()
        );
        if !bytes_contain(file_bytes, candidate.as_bytes()) || nonce > 1_000 {
            return candidate;
        }
        nonce += 1;
    }
}

/// A parsed `http://` upload base (see `parse_share_upload_base`).
#[derive(Debug, PartialEq, Eq)]
struct ParsedShareUploadBase {
    /// Host for connecting (IPv6 brackets stripped).
    host: String,
    /// Port (80 when the base carries none).
    port: u16,
    /// Authority verbatim, for the `Host` header.
    authority: String,
    /// Request path: `{path-prefix}/shares` (design §5.1).
    path: String,
}

/// Parse an `http://host[:port][/prefix]` base (T1130: the
/// `http://host[:port]` prefix only, path prefix joined to the
/// design endpoint `/shares`). `https://` yields
/// [`SHARE_HTTPS_REQUIRES_TLS_MESSAGE`]; any other/missing scheme,
/// empty host, userinfo (`@`), a bad port, or a bare multi-colon
/// authority yields an "invalid share upload base_url" error.
/// Query/fragment parts of the base are dropped (they cannot be
/// part of the upload path). Never panics on odd input.
fn parse_share_upload_base(base_url: &str) -> Result<ParsedShareUploadBase, String> {
    let base = base_url.trim();
    if base.is_empty() {
        return Err("invalid share upload base_url: empty".to_string());
    }
    if base
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        return Err(SHARE_HTTPS_REQUIRES_TLS_MESSAGE.to_string());
    }
    if !base
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        return Err(format!(
            "invalid share upload base_url (http:// required): {base}"
        ));
    }
    let rest = &base["http://".len()..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let raw_path = &rest[authority_end..];
    let raw_path = &raw_path[..raw_path
        .find(['?', '#'])
        .unwrap_or(raw_path.len())];
    if authority.is_empty() {
        return Err("invalid share upload base_url: empty host".to_string());
    }
    if authority.contains('@') {
        return Err(
            "invalid share upload base_url: userinfo is not supported".to_string(),
        );
    }
    let parse_port = |text: &str| -> Result<u16, String> {
        text.parse::<u16>().map_err(|_| {
            format!("invalid share upload base_url: bad port {text:?}")
        })
    };
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let close = bracketed.find(']').ok_or_else(|| {
            "invalid share upload base_url: unterminated IPv6 host".to_string()
        })?;
        let host = &bracketed[..close];
        if host.is_empty() {
            return Err("invalid share upload base_url: empty host".to_string());
        }
        let after = &bracketed[close + 1..];
        if after.is_empty() {
            (host.to_string(), 80)
        } else if let Some(port_text) = after.strip_prefix(':') {
            (host.to_string(), parse_port(port_text)?)
        } else {
            return Err(format!(
                "invalid share upload base_url: bad authority {authority:?}"
            ));
        }
    } else if authority.matches(':').count() > 1 {
        return Err(format!(
            "invalid share upload base_url: bad authority {authority:?}"
        ));
    } else if let Some((host, port_text)) = authority.rsplit_once(':') {
        if host.is_empty() {
            return Err("invalid share upload base_url: empty host".to_string());
        }
        (host.to_string(), parse_port(port_text)?)
    } else {
        (authority.to_string(), 80)
    };
    let prefix = raw_path.trim_end_matches('/');
    let path = if prefix.is_empty() {
        "/shares".to_string()
    } else {
        format!("{prefix}/shares")
    };
    Ok(ParsedShareUploadBase {
        host,
        port,
        authority: authority.to_string(),
        path,
    })
}

/// Value of header `name` (case-insensitive) in a response head, as
/// trimmed text.
fn response_header_value(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        if key.trim().eq_ignore_ascii_case(name) {
            Some(value.trim().to_string())
        } else {
            None
        }
    })
}

/// Index of the `\r\n\r\n` header terminator in `raw`.
fn find_header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Read one HTTP/1.1 response from `stream`: status line plus body,
/// delimited by `Content-Length` when present, else by EOF (every
/// request here sends `Connection: close`). A `chunked`
/// `Transfer-Encoding` is an error by design (documented
/// limitation: no chunked decoder in this std-only worker; P0
/// loopback servers answer with `Content-Length`). Malformed heads,
/// early EOF, and I/O errors (including the read timeout) all map
/// to [`SHARE_UNAVAILABLE_MESSAGE`] (design §6: transport failures
/// are `Unavailable`).
fn read_share_upload_response(stream: &mut TcpStream) -> Result<(u16, String), String> {
    let unavailable = || SHARE_UNAVAILABLE_MESSAGE.to_string();
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        if let Some(header_end) = find_header_end(&raw) {
            let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
            if response_header_value(&head, "transfer-encoding")
                .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
            {
                return Err(
                    "chunked transfer encoding not supported for share upload"
                        .to_string(),
                );
            }
            if let Some(len) = response_header_value(&head, "content-length")
                .and_then(|value| value.parse::<usize>().ok())
            {
                if raw.len() >= header_end.saturating_add(4).saturating_add(len) {
                    break;
                }
            }
        }
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(_) => return Err(unavailable()),
        }
    }
    let header_end = find_header_end(&raw).ok_or_else(unavailable)?;
    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let content_length = response_header_value(&head, "content-length")
        .and_then(|value| value.parse::<usize>().ok());
    let status_line = head.lines().next().ok_or_else(unavailable)?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(unavailable)?
        .parse()
        .map_err(|_| unavailable())?;
    let body_start = header_end + 4;
    if let Some(len) = content_length {
        if raw.len() < body_start.saturating_add(len) {
            return Err(unavailable());
        }
    }
    let body_end = match content_length {
        Some(len) => body_start + len,
        None => raw.len(),
    };
    let body = String::from_utf8_lossy(&raw[body_start..body_end]).into_owned();
    Ok((status, body))
}

/// First resolved address for (`host`, `port`) -- the `ai_http`
/// resolve pattern the timeout policy copies verbatim (§8 P2-1):
/// `None` when resolution fails or yields no address. DNS itself is
/// unbounded in std (the accepted residual shared with `ai_http`,
/// spec §2.6 #25); the dial that follows is bounded by
/// [`SHARE_CONNECT_TIMEOUT`].
fn share_connect_addr(host: &str, port: u16) -> Option<SocketAddr> {
    (host, port).to_socket_addrs().ok()?.next()
}

/// The blocking half of [`spawn_share_upload`] (worker thread only):
/// read the file, build the multipart body (with the converted
/// `expiresAt` when requested), POST it over plain HTTP/1.1 with
/// `Connection: close`, and classify the response with
/// [`parse_share_upload_response_with_expiry`] (T1756). Every failure
/// is an `Err(String)`
/// -- transport failures collapse to the sanitized unavailable
/// message (design §6); local failures (bad base, unreadable file,
/// expiry overflow) carry their own message. Never panics on
/// network/file error paths.
fn perform_share_upload(req: &ShareUploadRequest) -> Result<ShareUploadSuccess, String> {
    let parsed = parse_share_upload_base(&req.base_url)?;
    let file_bytes = std::fs::read(&req.file_path).map_err(|error| {
        format!(
            "failed to read upload file {}: {error}",
            req.file_path.display()
        )
    })?;
    let expires_at_ms = match req.expires_hours {
        Some(hours) => Some(
            current_unix_ms()
                .and_then(|now| expires_at_ms_after_hours(now, hours))
                .ok_or_else(|| SHARE_INVALID_EXPIRY_MESSAGE.to_string())?,
        ),
        None => None,
    };
    let file_name = req
        .file_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let boundary = make_share_upload_boundary(&file_bytes);
    let body = build_multipart_upload_body_with_expiry(
        &file_bytes,
        &file_name,
        &boundary,
        expires_at_ms,
    );
    // Bounded dial + checked per-op timeouts (§8 P2-1): every
    // transport failure here -- resolve, connect refusal/timeout, or
    // a failed `set_*_timeout` -- collapses to the same sanitized
    // unavailable taxonomy message as before (design §6).
    let addr = share_connect_addr(&parsed.host, parsed.port)
        .ok_or_else(|| SHARE_UNAVAILABLE_MESSAGE.to_string())?;
    let mut stream = TcpStream::connect_timeout(&addr, SHARE_CONNECT_TIMEOUT)
        .map_err(|_| SHARE_UNAVAILABLE_MESSAGE.to_string())?;
    stream
        .set_read_timeout(Some(SHARE_IO_TIMEOUT))
        .map_err(|_| SHARE_UNAVAILABLE_MESSAGE.to_string())?;
    stream
        .set_write_timeout(Some(SHARE_IO_TIMEOUT))
        .map_err(|_| SHARE_UNAVAILABLE_MESSAGE.to_string())?;
    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        parsed.path,
        parsed.authority,
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(&body))
        .and_then(|_| stream.flush())
        .map_err(|_| SHARE_UNAVAILABLE_MESSAGE.to_string())?;
    // Half-close so a Content-Length-less peer still terminates our
    // read at EOF promptly; the request is already fully sent.
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let (status, response_body) = read_share_upload_response(&mut stream)?;
    parse_share_upload_response_with_expiry(status, &response_body)
}

/// Spawn the async share-upload worker (T1130): a thread named
/// `"openreel-share-upload"` performs [`perform_share_upload`] and
/// sends its `Result` (the server-issued share URL/id plus its
/// `expiresAt` as Unix seconds -- [`ShareUploadSuccess`], T1756 --
/// or a sanitized taxonomy message) exactly once on the returned
/// channel.
/// `https://` bases are not dialled: the worker sends
/// [`SHARE_HTTPS_REQUIRES_TLS_MESSAGE`] (this worker is std-only
/// HTTP/1.1; a TLS backend is the T923 `ureq`+rustls follow-up, design
/// §4/§7). The worker never panics on expected failure paths: file,
/// parse, transport, protocol, and thread-spawn failures all reach
/// the caller as `Err(String)` on the channel.
pub fn spawn_share_upload(
    req: ShareUploadRequest,
) -> (
    mpsc::Receiver<Result<ShareUploadSuccess, String>>,
    std::thread::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::channel();
    let tx_fallback = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("openreel-share-upload".to_owned())
        .spawn(move || {
            let result = perform_share_upload(&req);
            let _ = tx.send(result);
        });
    match spawned {
        Ok(handle) => (rx, handle),
        Err(error) => {
            let _ = tx_fallback.send(Err(format!(
                "failed to start share upload worker: {error}"
            )));
            // A handle is part of the signature even on this
            // (practically unreachable) path; the error above is
            // already queued for the receiver.
            (rx, std::thread::spawn(|| {}))
        }
    }
}

// ---------------------------------------------------------------------------
// Panel state + UI
// ---------------------------------------------------------------------------

/// State for the share panel: the last generated link, if any, whether
/// it has been copied to the clipboard since, the project id it was
/// generated for, its access [`role`](Self::role), its optional
/// expiry ([`expires_at_unix`](Self::expires_at_unix), T784), its
/// next-upload duration preset ([`expiry_preset`](Self::expiry_preset),
/// T1756), its
/// recent-links history ([`history`](Self::history), T1077), and its
/// cloud-upload state ([`last_error`](Self::last_error) /
/// [`upload_rx`](Self::upload_rx), T1130).
///
/// `Clone`/`PartialEq` are manual (T1130): an mpsc receiver cannot be
/// cloned or compared, so a clone starts with no upload in flight and
/// equality ignores `upload_rx` (the in-flight channel is transport
/// plumbing, not logical panel state; every other field, including
/// `last_error`, is compared). `Default` still yields the idle state
/// (no receiver, no error), which is what `app.rs` constructs.
#[derive(Debug, Default)]
pub struct ShareState {
    /// The generated share link (`None` until Generate is clicked).
    pub link: Option<String>,
    /// `true` after the Copy button copied [`Self::link`] to the
    /// clipboard; reset to `false` whenever a new link is generated.
    pub copied: bool,
    /// Access role for the next generated link (T784). Default
    /// [`ShareRole::Viewer`], which keeps generated links byte-identical
    /// to the legacy bare link; [`ShareRole::Editor`] appends
    /// `role=editor` when a link is generated (see `set_link`). Set via
    /// [`Self::set_role`]/the panel selector (assigning this field
    /// directly also works, but does not invalidate a stale link the
    /// way `set_role` does). Cleared back to Viewer by [`Self::reset`],
    /// including when the panel drops a link generated for another
    /// project.
    pub role: ShareRole,
    /// Expiry of the shared link as Unix epoch seconds, or `None` for
    /// "never expires" (T784, the default). A past value is kept as-is
    /// (not auto-cleared) so [`expiry_label`] shows "Expired";
    /// [`is_expired_link`] decides expiry (`now >= expires_at`). Set
    /// via [`Self::set_expires_at_unix`],
    /// [`Self::set_expires_at_str`], or directly. Cleared to `None` by
    /// [`Self::reset`]. The plain `generate`/`generate_with` paths do
    /// *not* encode expiry into the generated URL (so they cannot
    /// change the viewer-compatibility guarantee); only the opt-in
    /// T999 variants ([`Self::generate_with_expiry`],
    /// [`generate_link_string`], [`Self::current_link_with_expiry`])
    /// append `exp={t}` when this is `Some`.
    pub expires_at_unix: Option<i64>,
    /// Duration preset for the next cloud upload, in hours (T1756,
    /// minimal picker state): `Some(h)` is sent as the request's
    /// `expiresAt` (via [`ShareUploadRequest::expires_hours`], the
    /// existing wire field) when the caller leaves that field unset;
    /// `None` (the default) leaves the request untouched -- the field
    /// is omitted and the server default applies, so pre-T1756
    /// behaviour is unchanged. There is deliberately no preset enum
    /// or invented server values: hours mirror the existing request
    /// field, and after a successful upload `poll_upload` overwrites
    /// [`Self::expires_at_unix`] with the server's authoritative
    /// expiry (this preset is the *request*, not the stored truth).
    /// Set directly or via the panel's "Expires" picker (T1822,
    /// [`EXPIRY_PRESET_OPTIONS`]); cleared to `None` by
    /// [`Self::reset`]. Precedence in [`Self::generate_async`]: an
    /// explicit `ShareUploadRequest::expires_hours`, then this
    /// preset, then the duration derived from `expires_at_unix`.
    pub expiry_preset: Option<u64>,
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
    /// Recently generated links, most recent first (T1077): capped
    /// at [`MAX_SHARE_HISTORY`] entries and deduped by link string
    /// (re-recording a link moves it to the front with its new
    /// role/timestamp). Recorded on every successful
    /// [`Self::generate`]/[`Self::generate_with`]/
    /// [`Self::generate_with_expiry`] (see [`Self::record_history`]);
    /// read via [`Self::history`], emptied via
    /// [`Self::clear_history`]. Cleared (with everything else) by
    /// [`Self::reset`]; *not* touched by [`Self::set_role`] -- past
    /// entries keep the role they were generated with. Empty by
    /// default. (This state has no serde derive, so the field needs
    /// no `#[serde(default)]` compat attribute.)
    pub history: Vec<ShareHistoryEntry>,
    /// Last cloud-upload failure (T1130), sanitized per design §6
    /// (a taxonomy message or, for a 400, the server's allowlisted
    /// `{error}` string): set by [`Self::poll_upload`] when the
    /// worker reports `Err`, cleared when a new upload starts, when
    /// one succeeds, by [`Self::store_server_link`], and by
    /// [`Self::reset`]. `None` by default and after any success.
    /// (There was no pre-existing error field on this state, so this
    /// is the field `poll_upload` reports through.)
    pub last_error: Option<String>,
    /// Receiver of the in-flight cloud upload (T1130): `Some` while
    /// [`Self::generate_async`] has a worker running (its detached
    /// `JoinHandle` is dropped -- the channel is the completion
    /// signal), drained by [`Self::poll_upload`], dropped by
    /// [`Self::reset`]. `None` when idle. Excluded from `Clone` (a
    /// clone starts idle) and from `PartialEq` (see the type docs).
    pub upload_rx: Option<mpsc::Receiver<Result<ShareUploadSuccess, String>>>,
}

impl Clone for ShareState {
    /// Clone every logical field; `upload_rx` clones as `None` (a
    /// receiver cannot be cloned, and a cloned panel must not steal
    /// the original's pending result).
    fn clone(&self) -> Self {
        Self {
            link: self.link.clone(),
            copied: self.copied,
            role: self.role,
            expires_at_unix: self.expires_at_unix,
            expiry_preset: self.expiry_preset,
            generated_for_project_id: self.generated_for_project_id.clone(),
            history: self.history.clone(),
            last_error: self.last_error.clone(),
            upload_rx: None,
        }
    }
}

impl PartialEq for ShareState {
    /// Logical-state equality: every field except `upload_rx` (see
    /// the type docs).
    fn eq(&self, other: &Self) -> bool {
        self.link == other.link
            && self.copied == other.copied
            && self.role == other.role
            && self.expires_at_unix == other.expires_at_unix
            && self.expiry_preset == other.expiry_preset
            && self.generated_for_project_id == other.generated_for_project_id
            && self.history == other.history
            && self.last_error == other.last_error
    }
}

impl Eq for ShareState {}

impl ShareState {
    /// A fresh state: no link generated, nothing copied.
    pub fn new() -> Self {
        Self::default()
    }

    /// Store `link` as the current share link for `project_id` and
    /// clear [`Self::copied`] (a previously copied link is no longer
    /// the current one).
    fn set_link(&mut self, link: String, project_id: &str) -> &str {
        // T784: the role is applied here, the single funnel for both
        // generate paths, so the default builder, the panel's injected
        // builder, and direct generate_with calls all behave alike:
        // Viewer stores the builder's string byte-for-byte; Editor
        // appends role=editor (?/& join, see append_role_query). A
        // custom builder wanting full control of the query should stay
        // with Viewer (or expect the extra parameter).
        self.link = Some(append_role_query(&link, self.role));
        self.generated_for_project_id = Some(project_id.to_owned());
        self.copied = false;
        self.link.as_deref().unwrap_or_default()
    }

    /// Set the access role for links generated from now on (T784).
    ///
    /// Changing the role invalidates any link generated under the old
    /// role (it is cleared, with `copied`/`generated_for_project_id`,
    /// so a stale viewer/editor link is never shown as the new role's
    /// link); re-setting the *same* role is a no-op and keeps the
    /// current link. [`Self::expires_at_unix`] is independent and is
    /// left untouched.
    pub fn set_role(&mut self, role: ShareRole) {
        if role == self.role {
            return;
        }
        self.role = role;
        self.link = None;
        self.copied = false;
        self.generated_for_project_id = None;
    }

    /// Set the link expiry from a typed value (T784): `Some(t)` is
    /// stored verbatim -- even when `t` is in the past, so
    /// [`expiry_label`] can show "Expired" rather than silently
    /// clearing it -- and `None` clears the expiry ("never expires").
    pub fn set_expires_at_unix(&mut self, expires_at_unix: Option<i64>) {
        self.expires_at_unix = expires_at_unix;
    }

    /// Set the link expiry from text (T784), sanitized via
    /// [`sanitize_expires_at_unix`]: `None`/blank/unparseable input
    /// clears the expiry, a parseable integer (even in the past) is
    /// kept.
    pub fn set_expires_at_str(&mut self, raw: Option<&str>) {
        self.expires_at_unix = sanitize_expires_at_unix(raw);
    }

    /// Record a generated link in [`Self::history`] (T1077): the new
    /// [`ShareHistoryEntry`] goes at the front (most recent first),
    /// any existing entry with the *same link string* is removed
    /// first (so re-recording a link dedupes it and refreshes its
    /// project/role/timestamp to the values passed here), and the
    /// history is then truncated to [`MAX_SHARE_HISTORY`] entries,
    /// dropping the oldest. `now_unix` is stored verbatim (any
    /// `i64`, past/negative included -- timestamps are injected
    /// here so callers/tests are deterministic; the `generate*`
    /// paths, which take no clock parameter, pass the current
    /// system time). A blank link records nothing. The current
    /// link/`copied`/`role`/expiry state is left untouched.
    pub fn record_history(
        &mut self,
        link: &str,
        project_id: &str,
        role: ShareRole,
        now_unix: i64,
    ) {
        if link.trim().is_empty() {
            return;
        }
        self.history.retain(|entry| entry.link != link);
        self.history.insert(
            0,
            ShareHistoryEntry {
                link: link.to_owned(),
                project_id: project_id.to_owned(),
                role,
                generated_at_unix: now_unix,
            },
        );
        self.history.truncate(MAX_SHARE_HISTORY);
    }

    /// Record the currently stored [`Self::link`] in the history
    /// (T1077), timestamped with the current system time -- the
    /// funnel used by the `generate*` paths after a successful
    /// generation. No-op when no link is stored (a blank stored
    /// link is likewise skipped by [`Self::record_history`]).
    fn record_generated_link(&mut self, project_id: &str) {
        let Some(link) = self.link.clone() else {
            return;
        };
        let role = self.role;
        self.record_history(&link, project_id, role, system_now_unix());
    }

    /// Recently generated links, most recent first (T1077); see
    /// [`Self::history`]. Empty until a link is successfully
    /// generated (or recorded via [`Self::record_history`]).
    pub fn history(&self) -> &[ShareHistoryEntry] {
        &self.history
    }

    /// Empty the recent-links history (T1077) without touching
    /// anything else -- the current link, role, expiry, and
    /// `copied` flag all survive (contrast [`Self::reset`], which
    /// clears the history along with everything else).
    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    /// Whether this state's link is expired at `now_unix`; see
    /// [`is_expired_link`] (expired when `now_unix >= expires_at`,
    /// never when unset).
    pub fn is_expired(&self, now_unix: i64) -> bool {
        is_expired_link(self, now_unix)
    }

    /// Clear the stored link when it is expired at `now_unix`;
    /// see the free [`clear_expired_link`] (T1689). Explicit opt-in
    /// only: the panel never calls this automatically, so an
    /// expired link stays visible under its `"Expired"` label
    /// until a caller clears it here (or regenerates/resets).
    /// Returns whether the link was expired (and thus cleared).
    pub fn clear_expired_link(&mut self, now_unix: i64) -> bool {
        clear_expired_link(self, now_unix)
    }

    /// Clear the current share link unconditionally; see the free
    /// [`clear_share_link`] (T2114). Unlike
    /// [`Self::clear_expired_link`] this ignores expiry: the link
    /// and `copied` flag are always dropped, while provenance,
    /// expiry, and history survive. Returns whether a link or the
    /// copied flag was present beforehand.
    pub fn clear_share_link(&mut self) -> bool {
        clear_share_link(self)
    }

    /// Expiry label for the panel; see [`expiry_label`].
    pub fn expiry_label(&self, now_unix: i64) -> String {
        expiry_label(self, now_unix)
    }

    /// Generate a link with the default local placeholder builder
    /// ([`default_share_link`]). Returns the stored link.
    ///
    /// Deprecated-unwired (T1988, AUDIT-COLLAB-312): kept for
    /// tests/back-compat -- the share panel no longer renders the
    /// placeholder Generate button that called this, because the
    /// `/p/{id}` link points nowhere. The real path is the app-side
    /// cloud upload ([`Self::generate_async`]); treat links built
    /// here as a UI placeholder only.
    ///
    /// With [`ShareRole::Viewer`] (default) the stored link is the bare
    /// placeholder, byte-identical to pre-T784 links; with
    /// [`ShareRole::Editor`] it gains `?role=editor`.
    ///
    /// If `project_id` sanitizes to empty there is nothing to share:
    /// the builder is not called, any previous link is cleared, and
    /// `""` is returned -- the bare base URL is never stored as a link.
    ///
    /// On success the stored link is recorded in
    /// [`Self::history`] (T1077, current system time); a failed
    /// generation records nothing.
    pub fn generate(&mut self, project_id: &str) -> &str {
        if !can_generate_link(project_id) {
            self.reset();
            return "";
        }
        self.set_link(default_share_link(project_id), project_id);
        self.record_generated_link(project_id);
        self.link.as_deref().unwrap_or_default()
    }

    /// Generate a link via the injected `generate` closure, which maps
    /// the project id to a share URL (e.g. a future cloud upload). The
    /// returned string is stored verbatim for [`ShareRole::Viewer`]
    /// (the default); for [`ShareRole::Editor`] `role=editor` is
    /// appended as a query parameter (see `append_role_query`).
    /// Returns the stored link.
    ///
    /// If `project_id` sanitizes to empty the closure is not called,
    /// any previous link is cleared, and `""` is returned.
    ///
    /// On success the stored link (role parameter applied, as
    /// stored) is recorded in [`Self::history`] (T1077, current
    /// system time); a failed generation records nothing.
    pub fn generate_with(&mut self, project_id: &str, generate: &dyn Fn(&str) -> String) -> &str {
        if !can_generate_link(project_id) {
            self.reset();
            return "";
        }
        self.set_link(generate(project_id), project_id);
        self.record_generated_link(project_id);
        self.link.as_deref().unwrap_or_default()
    }

    /// Like [`Self::generate_with`], plus opt-in expiry encoding
    /// (T999): the builder's link is first stored through the usual
    /// `set_link` funnel (so [`Self::role`] is applied exactly as in
    /// `generate_with` -- Editor appends `role=editor`, Viewer stores
    /// the builder's string byte-for-byte), and then, only when
    /// [`Self::expires_at_unix`] is `Some(t)`, `exp={t}` is appended
    /// after it via `append_expiry_query` (any `i64` verbatim,
    /// including past/negative values; see
    /// [`build_share_link_with_role_and_expiry`] -- client-side only,
    /// an expired link still parses). With no expiry set the stored
    /// link is byte-identical to `generate_with`'s, so existing
    /// callers/tests are unaffected. Returns the stored link.
    ///
    /// If `project_id` sanitizes to empty the closure is not called,
    /// any previous link is cleared (via [`Self::reset`], as in
    /// `generate_with`), and `""` is returned.
    ///
    /// On success the *final* stored link (role and, when set, expiry
    /// applied) is recorded in [`Self::history`] (T1077, current
    /// system time); a failed generation records nothing.
    pub fn generate_with_expiry(
        &mut self,
        project_id: &str,
        builder: impl Fn(&str) -> String,
    ) -> &str {
        if !can_generate_link(project_id) {
            self.reset();
            return "";
        }
        // `set_link` is intentionally unchanged (T999 is additive):
        // it applies the role; expiry is appended to its result here,
        // so Editor+expiry reads `?role=editor&exp={t}` (role first),
        // matching build_share_link_with_role_and_expiry's ordering.
        let role_applied = self.set_link(builder(project_id), project_id).to_owned();
        if self.expires_at_unix.is_some() {
            self.link = Some(append_expiry_query(&role_applied, self.expires_at_unix));
        }
        // Record only now, so the entry carries the final stored
        // link (expiry appended), not the role-only intermediate.
        self.record_generated_link(project_id);
        self.link.as_deref().unwrap_or_default()
    }

    /// Store a server-issued share URL directly (T1130): sets
    /// [`Self::link`] and clears [`Self::copied`]/[`Self::last_error`]
    /// *without* the `set_link` funnel, so no `?role=editor` is
    /// appended even when [`Self::role`] is Editor -- the role funnel
    /// would insert the parameter before the `#` of a hash-routed
    /// server URL (`…/#/share/{id}`), silently losing it, and media
    /// shares are viewer-only server-side anyway (design §3.2/§5.2).
    /// [`Self::generated_for_project_id`] is set to `None` (the URL
    /// carries no project: the T1130 request/channel carry no project
    /// id), so the panel's stale-project auto-clear does not apply to
    /// a link stored here -- the same hand-assigned caveat as writing
    /// [`Self::link`] directly (documented deviation from design
    /// §5.2, whose `store_server_link` also takes a project id; see
    /// [`Self::store_server_link_for`]).
    pub fn store_server_link(&mut self, url: &str) {
        self.link = Some(url.to_owned());
        self.generated_for_project_id = None;
        self.copied = false;
        self.last_error = None;
    }

    /// [`Self::store_server_link`] with provenance (T1130, the
    /// design §5.2 shape): additionally records `project_id` in
    /// [`Self::generated_for_project_id`] (so the panel auto-clears
    /// the link on a project switch, design §8/S9) and adopts
    /// `expires_at_unix` verbatim as the server's expiry in seconds
    /// (design §3.1: the authoritative expiry is the server's, not
    /// the locally picked one). Role bypass is identical to
    /// [`Self::store_server_link`].
    pub fn store_server_link_for(
        &mut self,
        url: &str,
        project_id: &str,
        expires_at_unix: Option<i64>,
    ) {
        self.link = Some(url.to_owned());
        self.generated_for_project_id = Some(project_id.to_owned());
        self.expires_at_unix = expires_at_unix;
        self.copied = false;
        self.last_error = None;
    }

    /// Whether a cloud upload started by [`Self::generate_async`] is
    /// still in flight (its result has not been drained by
    /// [`Self::poll_upload`] yet).
    pub fn is_upload_pending(&self) -> bool {
        self.upload_rx.is_some()
    }

    /// Panel status label while a cloud upload is in flight (T2363):
    /// `Some("Uploading…")` exactly when [`Self::is_upload_pending`]
    /// holds, `None` when idle (never started, drained by
    /// [`Self::poll_upload`], or dropped by [`Self::reset`]). Pure
    /// read of `upload_rx` presence -- the upload channel carries no
    /// byte fraction, so the panel renders this as an indeterminate
    /// spinner rather than a determinate progress bar.
    pub fn upload_pending_label(&self) -> Option<&'static str> {
        if self.is_upload_pending() {
            Some("Uploading…")
        } else {
            None
        }
    }

    /// Start a cloud upload on the worker thread (T1130, design
    /// §5.2's async path): spawns [`spawn_share_upload`], stores the
    /// receiver in [`Self::upload_rx`], detaches the worker (the
    /// channel is the completion signal), clears
    /// [`Self::last_error`], and returns `true`. Returns `false`
    /// without spawning when an upload is already pending (the
    /// panel's pending state disables Generate, design §6). Even an
    /// `https://` request returns `true`: its rejection arrives via
    /// [`Self::poll_upload`] as [`Self::last_error`].
    ///
    /// Expiry wiring (T1756): when `req.expires_hours` is unset it is
    /// filled from this state's [`Self::expiry_preset`] if set, else
    /// from the duration derived from [`Self::expires_at_unix`] (see
    /// `expiry_hours_from_expires_at_unix`); an explicit request value
    /// always wins, and both state fields unset leaves the request
    /// byte-identical to before (no `expiresAt` part, server default).
    pub fn generate_async(&mut self, req: ShareUploadRequest) -> bool {
        if self.upload_rx.is_some() {
            return false;
        }
        let mut req = req;
        if req.expires_hours.is_none() {
            req.expires_hours = self.expiry_preset.or_else(|| {
                expiry_hours_from_expires_at_unix(
                    self.expires_at_unix,
                    system_now_unix(),
                )
            });
        }
        self.last_error = None;
        let (rx, handle) = spawn_share_upload(req);
        self.upload_rx = Some(rx);
        drop(handle);
        true
    }

    /// Drain a finished cloud upload (T1130), non-blocking: calls
    /// `try_recv` on [`Self::upload_rx`].
    ///
    /// * Still running (or no upload ever started): `None`, state
    ///   unchanged.
    /// * Worker sent `Ok(success)`: the receiver is taken and the
    ///   server link is stored verbatim (role funnel bypassed) with
    ///   the server's expiry adopted (T1756): via
    ///   [`Self::store_server_link_for`] when a project provenance is
    ///   already recorded, otherwise via [`Self::store_server_link`]
    ///   plus setting [`Self::expires_at_unix`] (provenance stays
    ///   `None` -- the request carries no project id). Either way
    ///   `expires_at_unix` becomes the server's `expiresAt` in seconds
    ///   (`None` when the response carried none), so the panel label
    ///   reflects the real server expiry instead of "No expiry".
    ///   `Some(url)` is returned.
    /// * Worker sent `Err(msg)`: the receiver is taken,
    ///   [`Self::last_error`] is set to `msg`, an expired-share
    ///   error additionally clears the stored link (design §6
    ///   "Expired"), and `None` is returned. Other errors leave any
    ///   existing link untouched.
    /// * Worker gone without sending (disconnected): treated as
    ///   [`SHARE_UNAVAILABLE_MESSAGE`], as above.
    pub fn poll_upload(&mut self) -> Option<String> {
        let received = {
            let rx = self.upload_rx.as_ref()?;
            rx.try_recv()
        };
        match received {
            Ok(Ok(success)) => {
                self.upload_rx = None;
                // T1756: thread the server's expiresAt (carried on the
                // success payload) into the stored state instead of
                // dropping it. `store_server_link_for` is the
                // expiry-adopting variant; it needs a project id,
                // which the upload request does not carry, so reuse
                // the recorded provenance when there is one and keep
                // the `None` provenance (plus the same adoption)
                // otherwise.
                match self.generated_for_project_id.clone() {
                    Some(project_id) => self.store_server_link_for(
                        &success.url,
                        &project_id,
                        success.expires_at_unix,
                    ),
                    None => {
                        self.store_server_link(&success.url);
                        self.expires_at_unix = success.expires_at_unix;
                    }
                }
                Some(success.url)
            }
            Ok(Err(error)) => {
                self.upload_rx = None;
                if error == SHARE_EXPIRED_MESSAGE {
                    self.link = None;
                    self.copied = false;
                    self.generated_for_project_id = None;
                }
                self.last_error = Some(error);
                None
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.upload_rx = None;
                self.last_error = Some(SHARE_UNAVAILABLE_MESSAGE.to_string());
                None
            }
        }
    }

    /// The stored link with this state's expiry encoded (T999):
    /// `exp={t}` appended (via `append_expiry_query`) to
    /// [`Self::link`] when [`Self::expires_at_unix`] is `Some`,
    /// otherwise the stored link verbatim; `""` when no link is
    /// stored. Never mutates state. This derives the expiry-bearing
    /// form from a link stored by the plain
    /// `generate`/`generate_with` paths (which do not encode expiry);
    /// a stored link that already carries an `exp` parameter (e.g.
    /// one stored by [`Self::generate_with_expiry`]) is returned
    /// verbatim instead of gaining a second, shadowed `exp` --
    /// regenerate to change an encoded expiry.
    pub fn current_link_with_expiry(&self) -> String {
        let Some(link) = self.link.as_deref() else {
            return String::new();
        };
        // Idempotence guard: an already-encoded link (checked on the
        // fragment-stripped form, like the parser) is left alone.
        let main = link.split('#').next().unwrap_or(link);
        if first_query_param_value(main, "exp").is_some() {
            return link.to_string();
        }
        append_expiry_query(link, self.expires_at_unix)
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

    /// Forget the generated link, the copied flag, the project id the
    /// link was generated for, (T784) the role/expiry selections, and
    /// (T1077) the recent-links history: the state returns to
    /// [`ShareState::default()`] (Viewer, never expires, empty
    /// history). (The panel calls this automatically when a generated
    /// link's project no longer matches, so a role/expiry chosen for
    /// the previous project must be re-selected for the new one, and
    /// its history is dropped with it; manual callers may call it on
    /// any project change. To drop *only* the history, see
    /// [`Self::clear_history`].)
    pub fn reset(&mut self) {
        self.link = None;
        self.copied = false;
        self.role = ShareRole::Viewer;
        self.expires_at_unix = None;
        self.expiry_preset = None;
        self.generated_for_project_id = None;
        self.history.clear();
        // T1130: forget any in-flight upload (dropping the receiver;
        // the detached worker's send then simply goes nowhere) and
        // any stored upload error, so reset keeps its
        // returns-to-`default()` guarantee.
        self.last_error = None;
        self.upload_rx = None;
    }

    /// Draw the share panel (default placeholder builder kept for
    /// back-compat, deprecated-unwired since T1988). See
    /// [`Self::show_panel_with`].
    pub fn show_panel(&mut self, ui: &mut Ui, project_id: &str) {
        self.show_panel_with(ui, project_id, &|id: &str| default_share_link(id));
    }

    /// Draw the share panel into `ui`: the stored link in a text
    /// field that stays selectable for manual copying, and a Copy
    /// button that copies it via the egui context and sets
    /// [`Self::copied`].
    ///
    /// T1988 (AUDIT-COLLAB-312): the placeholder "Generate link"
    /// button (which set [`Self::link`] via the injected `generate`
    /// closure / [`Self::generate_with`], producing the dead
    /// `/p/{id}` route) is no longer rendered -- the real generate
    /// path is the app-side cloud upload ([`Self::generate_async`]),
    /// whose server link lands in [`Self::link`] via `poll_upload`
    /// and is displayed/copied here. The `generate` parameter is kept
    /// (as `_generate`) for tests/back-compat but is
    /// deprecated-unwired: this render never calls it.
    ///
    /// A "No project selected" hint is shown when `project_id`
    /// sanitizes to empty. A link generated for a
    /// different project is cleared before rendering (see
    /// `clear_if_generated_for_other_project`), so the previous
    /// project's link is never shown under "Share this project".
    ///
    /// T784: a Viewer/Editor role selector (via [`Self::set_role`], so
    /// changing it drops a stale link) is shown above the link.
    /// Picking Editor makes the next
    /// generated link carry `role=editor`; Viewer keeps the bare
    /// legacy link. T1689: the [`expiry_label`] (computed against the
    /// current system time at render) is shown next to the generated
    /// link -- in the Copy row -- only when a link is present, and an
    /// expired link is *kept* visible under its `"Expired"` label
    /// (never auto-cleared; see [`Self::clear_expired_link`] for the
    /// explicit opt-in clear). Expiry itself is set programmatically
    /// ([`Self::set_expires_at_unix`]/[`Self::set_expires_at_str`]);
    /// the panel only displays it (expiry encoding remains
    /// opt-in via [`Self::generate_with_expiry`] /
    /// [`Self::current_link_with_expiry`], T999).
    ///
    /// T1822: below the role selector, an "Expires" combo
    /// ([`EXPIRY_PRESET_OPTIONS`], labelled via
    /// [`expiry_preset_label`]) picks the next-upload preset in
    /// hours; picking an option sets only [`Self::expiry_preset`]
    /// (no link/expiry side effects -- the T1756 `generate_async`
    /// wiring consumes it). A preset value outside the table (set
    /// programmatically) displays as `"Custom"` and is kept until
    /// an option is picked.
    ///
    /// T2363: while an upload is pending
    /// ([`Self::upload_pending_label`] is `Some`), an indeterminate
    /// spinner + `"Uploading…"` row is shown above the link area and
    /// the idle `"No link generated yet."` hint is suppressed;
    /// rendering drains nothing (`poll_upload` stays app-side).
    ///
    /// T1077: below the current link, a "Recent links" list shows
    /// each [`Self::history`] entry (link truncated for display,
    /// role label, generation date via [`format_unix_date`]) with a
    /// Copy button that copies that entry's full link (leaving the
    /// current link's `copied` flag untouched), plus a
    /// "Clear history" button ([`Self::clear_history`]). Shown only
    /// when the history is non-empty; rendering without clicks
    /// mutates nothing.
    pub fn show_panel_with(
        &mut self,
        ui: &mut Ui,
        project_id: &str,
        _generate: &dyn Fn(&str) -> String,
    ) {
        self.clear_if_generated_for_other_project(project_id);

        ui.label("Share this project");

        // Role selector (T784): Viewer/Editor selectable labels.
        // Edit a copy local to this frame, then go through set_role
        // so a changed role invalidates a stale link while an
        // untouched selector leaves the state exactly as-is. (Labels
        // rather than a ComboBox: no popup/widget-id state to collide
        // when the panel is rendered more than once in a frame.)
        let mut role = self.role;
        ui.horizontal(|ui| {
            ui.label("Role:");
            for candidate in ShareRole::ALL {
                if ui
                    .selectable_label(role == *candidate, candidate.label())
                    .clicked()
                {
                    role = *candidate;
                }
            }
        });
        self.set_role(role);

        // Expiry preset picker (T1822): an "Expires" combo over
        // EXPIRY_PRESET_OPTIONS (hours, like the request's
        // `expires_hours` field). Picking an option sets only
        // `expiry_preset` -- no side effects on the stored link or
        // `expires_at_unix` (generate_async consumes the preset,
        // T1756). A preset outside the table displays as "Custom"
        // (via expiry_preset_label) and is kept unchanged until an
        // option is picked.
        egui::ComboBox::from_label("Expires")
            .selected_text(expiry_preset_label(self.expiry_preset))
            .show_ui(ui, |ui| {
                for (value, label) in EXPIRY_PRESET_OPTIONS {
                    ui.selectable_value(&mut self.expiry_preset, *value, *label);
                }
            });

        // T1988 (AUDIT-COLLAB-312): the placeholder "Generate link"
        // button that called `generate_with(project_id, _generate)`
        // is intentionally not rendered -- its `/p/{id}` link is a
        // dead route beside the app-side real upload button
        // (`generate_async`). `_generate`/`generate_with` are kept
        // for tests/back-compat (deprecated-unwired). The "Expires"
        // preset above remains the upload affordance consumed by
        // `generate_async` (T1756/T1822).
        if !can_generate_link(project_id) {
            ui.label("No project selected");
        }

        // Upload in progress (T2363): an indeterminate spinner +
        // status label while `upload_rx` is pending, so an upload
        // started via `generate_async` is visible in the panel itself
        // instead of looking idle ("No link generated yet."). The
        // channel reports only completion -- there is no fraction
        // state for a determinate bar -- and `Spinner` requests its
        // own repaint while visible, so no polling happens here
        // (`poll_upload` stays the app-side drain).
        if let Some(status) = self.upload_pending_label() {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new());
                ui.label(status);
            });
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
                    // T1689: expiry label next to the link (only
                    // rendered in this link-present branch). An
                    // expired link stays visible here under its
                    // "Expired" label -- the panel never
                    // auto-clears it (clear_expired_link is opt-in).
                    ui.label(self.expiry_label(system_now_unix()));
                });
            }
            _ => {
                // T2363: while an upload is pending the spinner row
                // above already says what is happening; the idle
                // "No link generated yet." hint would contradict it.
                if self.upload_pending_label().is_none() {
                    ui.label("No link generated yet.");
                }
            }
        }

        // Recent links (T1077): truncated link + role + generation
        // date per entry, with a Copy button copying that entry's
        // full link. A per-frame clone (like `shown` above) keeps
        // the handlers from borrowing `self` across the closures;
        // `push_id` keeps the identically-labelled Copy buttons
        // distinct. Copying an entry deliberately does not touch
        // the current link's `copied` flag.
        let history = self.history.clone();
        if !history.is_empty() {
            ui.label("Recent links");
            for (index, entry) in history.iter().enumerate() {
                ui.push_id(index, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(truncate_link_for_display(&entry.link, 48));
                        ui.label(entry.role.label());
                        ui.label(format_unix_date(entry.generated_at_unix));
                        if ui.add(Button::new("Copy")).clicked() {
                            ui.ctx().copy_text(entry.link.clone());
                        }
                    });
                });
            }
            if ui.add(Button::new("Clear history")).clicked() {
                self.clear_history();
            }
        }
    }
}

/// Draw the share panel into `ui` (default placeholder builder kept
/// for back-compat, deprecated-unwired since T1988; no Generate
/// button is rendered). See [`show_share_panel_with`].
pub fn show_share_panel(ui: &mut Ui, state: &mut ShareState, project_id: &str) {
    state.show_panel(ui, project_id);
}

/// Draw the share panel into `ui`. The injected `generate` closure
/// is kept for tests/back-compat but is deprecated-unwired since
/// T1988: the panel no longer renders the placeholder Generate
/// button that invoked it. See [`ShareState::show_panel_with`].
pub fn show_share_panel_with(
    ui: &mut Ui,
    state: &mut ShareState,
    project_id: &str,
    generate: &dyn Fn(&str) -> String,
) {
    state.show_panel_with(ui, project_id, generate);
}

/// Show the share panel as a closable window (default placeholder
/// builder kept for back-compat, deprecated-unwired since T1988).
/// While `open` is `false` this is a no-op; closing the window
/// (close box) sets it to `false`.
pub fn show_share_window(ctx: &Context, open: &mut bool, state: &mut ShareState, project_id: &str) {
    show_share_window_with(ctx, open, state, project_id, &|id: &str| {
        default_share_link(id)
    });
}

/// [`show_share_window`] with an injected link-builder closure
/// (kept for back-compat, deprecated-unwired since T1988: the panel
/// render no longer invokes it).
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
        .id(egui::Id::new("openeditor.share-window"))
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

    // -- role (T784) -------------------------------------------------------

    #[test]
    fn share_role_as_str_label_and_lenient_from_str() {
        assert_eq!(ShareRole::Viewer.as_str(), "viewer");
        assert_eq!(ShareRole::Editor.as_str(), "editor");
        assert_eq!(ShareRole::Viewer.label(), "Viewer");
        assert_eq!(ShareRole::Editor.label(), "Editor");
        assert_eq!(ShareRole::Editor.to_string(), "editor");

        assert_eq!(ShareRole::from_str("editor"), ShareRole::Editor);
        assert_eq!(ShareRole::from_str("Editor"), ShareRole::Editor);
        assert_eq!(ShareRole::from_str("  EDITOR\t"), ShareRole::Editor);
        assert_eq!(ShareRole::from_str(ShareRole::Editor.as_str()), ShareRole::Editor);
        // Everything else fails safe to Viewer (documented).
        assert_eq!(ShareRole::from_str("viewer"), ShareRole::Viewer);
        assert_eq!(ShareRole::from_str("Viewer"), ShareRole::Viewer);
        assert_eq!(ShareRole::from_str(""), ShareRole::Viewer);
        assert_eq!(ShareRole::from_str("admin"), ShareRole::Viewer);
        assert_eq!(ShareRole::from_str("editors"), ShareRole::Viewer);
        assert_eq!(ShareRole::from_str("editor "), ShareRole::Editor);
    }

    #[test]
    fn viewer_role_link_is_byte_identical_to_legacy_link() {
        // The exact strings pinned by the pre-T784 tests above must not
        // gain a query parameter for Viewer (compat guarantee).
        for (base, id) in [
            ("https://app.openreel.video", "abc123"),
            ("https://example.test", "proj-1"),
            ("https://app.openreel.video/", "abc123"),
            ("  https://app.openreel.video/  ", "  abc123  "),
            ("https://example.test/p", "abc"),
            ("https://example.test/help", "abc"),
            ("https://p", "abc"),
            ("https://example.test", "a b/c"),
            ("https://example.test/", ""),
            ("https://example.test", "  / "),
            ("", "abc"),
            ("", ""),
            ("https://example.test?x=1", "abc"),
        ] {
            assert_eq!(
                build_share_link_with_role(base, id, ShareRole::Viewer),
                build_share_link(base, id),
                "viewer must match legacy for base={base:?} id={id:?}"
            );
            assert!(
                !build_share_link_with_role(base, id, ShareRole::Viewer)
                    .contains("role="),
                "viewer link must not carry a role param: {base:?} {id:?}"
            );
        }
        // Pinned legacy strings, spelled out.
        assert_eq!(
            build_share_link_with_role("https://app.openreel.video", "abc123", ShareRole::Viewer),
            "https://app.openreel.video/p/abc123"
        );
        assert_eq!(
            default_share_link_with_role("proj1", ShareRole::Viewer),
            "https://app.openreel.video/p/proj1"
        );
    }

    #[test]
    fn editor_role_appends_role_query_param() {
        assert_eq!(
            build_share_link_with_role("https://app.openreel.video", "abc123", ShareRole::Editor),
            "https://app.openreel.video/p/abc123?role=editor"
        );
        assert_eq!(
            build_share_link_with_role("https://example.test/p", "abc", ShareRole::Editor),
            "https://example.test/p/abc?role=editor"
        );
        // Empty base: relative link gets the parameter too.
        assert_eq!(
            build_share_link_with_role("", "abc", ShareRole::Editor),
            "/p/abc?role=editor"
        );
        // The id is still sanitized/percent-encoded before appending.
        assert_eq!(
            build_share_link_with_role("https://example.test", "a b/c", ShareRole::Editor),
            "https://example.test/p/a%20b%2Fc?role=editor"
        );
        assert_eq!(
            default_share_link_with_role("proj1", ShareRole::Editor),
            "https://app.openreel.video/p/proj1?role=editor"
        );
    }

    #[test]
    fn editor_role_join_uses_ampersand_when_link_already_has_query() {
        // Base already has a query: separator is '&', not a second '?'.
        // (The bare legacy join puts /p/{id} after the base verbatim;
        // viewer output for this base is pinned in the test above.)
        assert_eq!(
            build_share_link_with_role("https://example.test?x=1", "abc", ShareRole::Editor),
            "https://example.test?x=1/p/abc&role=editor"
        );
        // A fragment stays last: the parameter goes before '#'.
        assert_eq!(
            append_role_query("https://example.test/p/abc#frag", ShareRole::Editor),
            "https://example.test/p/abc?role=editor#frag"
        );
        assert_eq!(
            append_role_query("https://example.test/p/abc?x=1#frag", ShareRole::Editor),
            "https://example.test/p/abc?x=1&role=editor#frag"
        );
        // Viewer and blank links are never touched.
        assert_eq!(
            append_role_query("https://example.test/p/abc?x=1", ShareRole::Viewer),
            "https://example.test/p/abc?x=1"
        );
    }

    #[test]
    fn editor_role_is_not_appended_without_a_project_id() {
        // Empty (sanitized) id: trimmed base alone, no dangling query.
        assert_eq!(
            build_share_link_with_role("https://example.test/", "", ShareRole::Editor),
            "https://example.test"
        );
        assert_eq!(
            build_share_link_with_role("https://example.test", "  / ", ShareRole::Editor),
            "https://example.test"
        );
        assert_eq!(build_share_link_with_role("", "", ShareRole::Editor), "");
    }

    #[test]
    fn generate_applies_role_only_for_editor() {
        // Viewer (default): byte-identical legacy placeholder link.
        let mut state = ShareState::default();
        assert_eq!(state.generate("proj1"), "https://app.openreel.video/p/proj1");

        // Editor via generate(): role=editor appended.
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        assert_eq!(
            state.generate("proj1"),
            "https://app.openreel.video/p/proj1?role=editor"
        );
        assert_eq!(
            state.link.as_deref(),
            Some("https://app.openreel.video/p/proj1?role=editor")
        );

        // Editor via the injected builder: builder output gains the
        // parameter with the correct separator.
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        assert_eq!(
            state.generate_with("proj1", &|id: &str| {
                format!("https://example.test/s/{id}?v=2")
            }),
            "https://example.test/s/proj1?v=2&role=editor"
        );

        // Viewer via the injected builder: stored verbatim.
        let mut state = ShareState::default();
        assert_eq!(
            state.generate_with("proj1", &|id: &str| {
                format!("https://example.test/s/{id}?v=2")
            }),
            "https://example.test/s/proj1?v=2"
        );
    }

    #[test]
    fn set_role_invalidates_stale_link_only_on_change() {
        let mut state = ShareState::default();
        state.generate("proj1");
        state.copied = true;

        // Same role: no-op, link and copied flag survive.
        state.set_role(ShareRole::Viewer);
        assert!(state.has_link());
        assert!(state.copied);
        assert_eq!(state.generated_for_project_id.as_deref(), Some("proj1"));

        // Changed role: stale link dropped, expiry untouched.
        state.set_expires_at_unix(Some(1_700_000_000));
        state.set_role(ShareRole::Editor);
        assert_eq!(state.role, ShareRole::Editor);
        assert_eq!(state.link, None);
        assert!(!state.copied);
        assert_eq!(state.generated_for_project_id, None);
        assert_eq!(state.expires_at_unix, Some(1_700_000_000));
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
        // T784 defaults: Viewer role (bare legacy links), no expiry.
        assert_eq!(state.role, ShareRole::Viewer);
        assert_eq!(state.role, ShareRole::default());
        assert_eq!(state.expires_at_unix, None);
        // T1756 default: no duration preset (request untouched).
        assert_eq!(state.expiry_preset, None);
        // T1077 default: empty recent-links history.
        assert!(state.history.is_empty());
        assert!(state.history().is_empty());
        assert!(!state.has_link());
        assert_eq!(ShareState::new(), state);
    }

    #[test]
    fn generate_with_injected_fn_receives_project_id_and_clears_copied() {
        let seen = RefCell::new(Vec::new());
        let mut state = ShareState {
            link: Some("https://old.test/p/x".to_string()),
            copied: true,
            role: ShareRole::Viewer,
            expires_at_unix: None,
            expiry_preset: None,
            generated_for_project_id: Some("old-project".to_string()),
            history: Vec::new(),
            last_error: None,
            upload_rx: None,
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
            role: ShareRole::Viewer,
            expires_at_unix: None,
            expiry_preset: None,
            generated_for_project_id: Some("abc".to_string()),
            history: Vec::new(),
            last_error: None,
            upload_rx: None,
        };
        state.reset();
        assert_eq!(state, ShareState::default());
    }

    #[test]
    fn reset_also_clears_role_and_expiry() {
        // T784: reset returns to the full default (Viewer, never
        // expires), so equality-with-default assertions elsewhere
        // (empty-id generate, project-change clearing) keep holding.
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        state.set_expires_at_unix(Some(1_700_000_000));
        state.expiry_preset = Some(3);
        state.generate("proj1");
        state.reset();
        assert_eq!(state, ShareState::default());
        assert_eq!(state.role, ShareRole::Viewer);
        assert_eq!(state.expires_at_unix, None);
        assert_eq!(state.expiry_preset, None, "reset clears the preset (T1756)");
    }

    // -- expiry (T784) -----------------------------------------------------

    #[test]
    fn expiry_setters_sanitize_text_but_keep_past_values() {
        let mut state = ShareState::default();

        // Typed setter: stored verbatim, past values included.
        state.set_expires_at_unix(Some(42));
        assert_eq!(state.expires_at_unix, Some(42));
        state.set_expires_at_unix(None);
        assert_eq!(state.expires_at_unix, None);

        // Text setter: parseable integers kept (even past/negative).
        state.set_expires_at_str(Some(" 1700000000 "));
        assert_eq!(state.expires_at_unix, Some(1_700_000_000));
        state.set_expires_at_str(Some("42"));
        assert_eq!(state.expires_at_unix, Some(42), "past expiry is kept");
        state.set_expires_at_str(Some("-86400"));
        assert_eq!(state.expires_at_unix, Some(-86_400));

        // Blank/invalid text clears to "never expires".
        for raw in [
            None,
            Some(""),
            Some("   "),
            Some("soon"),
            Some("1.5"),
            Some("99999999999999999999999"),
        ] {
            state.set_expires_at_unix(Some(42));
            state.set_expires_at_str(raw);
            assert_eq!(state.expires_at_unix, None, "raw={raw:?} must clear");
        }

        // The pure sanitizer agrees.
        assert_eq!(sanitize_expires_at_unix(Some("+7")), Some(7));
        assert_eq!(sanitize_expires_at_unix(None), None);
    }

    #[test]
    fn is_expired_link_boundary_is_now_greater_or_equal() {
        let mut state = ShareState::default();
        // Never-expire default: no instant is expired.
        assert!(!is_expired_link(&state, 0));
        assert!(!is_expired_link(&state, i64::MAX));
        assert!(!state.is_expired(1_700_000_000));

        state.set_expires_at_unix(Some(1_700_000_000));
        assert!(!is_expired_link(&state, 1_699_999_999), "one second before");
        // Boundary (defined): expired AT the expiry instant.
        assert!(is_expired_link(&state, 1_700_000_000), "now == expires_at");
        assert!(is_expired_link(&state, 1_700_000_001), "one second after");
        assert!(state.is_expired(1_700_000_000));
        // T1689: the free `is_expired` alias shares the boundary.
        assert!(!is_expired(&state, 1_699_999_999));
        assert!(is_expired(&state, 1_700_000_000), "free alias: now == expires_at");
        assert!(is_expired(&state, 1_700_000_001));
        assert_eq!(
            is_expired(&state, 1_699_999_999),
            state.is_expired(1_699_999_999)
        );
    }

    #[test]
    fn expiry_label_states() {
        // T1689 semantics: "No expiry" / "Expires today" (same UTC
        // day) / "Expires in ..." (relative) / "Expired".
        let mut state = ShareState::default();
        assert_eq!(expiry_label(&state, 1_700_000_000), "No expiry");
        assert_eq!(state.expiry_label(1_700_000_000), "No expiry");
        assert_eq!(expiry_label(&state, i64::MIN), "No expiry");

        // 1_700_000_000 == 2023-11-14 22:13:20 UTC.
        state.set_expires_at_unix(Some(1_700_000_000));
        // One second before, same UTC day -> "Expires today".
        assert_eq!(expiry_label(&state, 1_699_999_999), "Expires today");
        // Boundary: expired AT the expiry instant, and after.
        assert_eq!(expiry_label(&state, 1_700_000_000), "Expired");
        assert_eq!(expiry_label(&state, 1_700_000_001), "Expired");
        assert_eq!(state.expiry_label(1_700_000_000), "Expired");

        // 3h 12m later crosses UTC midnight (2023-11-15 01:25:20),
        // so the relative form wins over "Expires today".
        state.set_expires_at_unix(Some(1_700_000_000 + 3 * 3_600 + 12 * 60));
        assert_eq!(
            expiry_label(&state, 1_700_000_000),
            "Expires in 3h 12m"
        );
        assert_eq!(state.expiry_label(1_700_000_000), "Expires in 3h 12m");

        // Same-day expiry hours away still reads "Expires today",
        // and a far-future expiry uses the day form.
        state.set_expires_at_unix(Some(1_700_000_000 + 3_600)); // 23:13:20 same day
        assert_eq!(expiry_label(&state, 1_700_000_000), "Expires today");
        state.set_expires_at_unix(Some(90_000)); // 1970-01-02 01:00 UTC
        assert_eq!(expiry_label(&state, 0), "Expires in 1d 1h");

        // Extreme span saturates instead of overflowing.
        state.set_expires_at_unix(Some(i64::MAX));
        assert!(expiry_label(&state, i64::MIN).starts_with("Expires in "));
    }

    #[test]
    fn share_state_summary_label_roles_and_expiry_combos() {
        // T2165: "{role_label} · {expiry}" -- role via
        // ShareRole::label, expiry via expiry_label (T1689), joined
        // with " · ". `role`/`expires_at_unix` are pub fields, so
        // fixtures assign them directly on a default state (the
        // ShareState::default() pattern of the record_history tests).
        let cases: &[(ShareRole, Option<i64>, i64, &str)] = &[
            // No expiry: the expiry label (and summary) is
            // now-independent.
            (ShareRole::Viewer, None, 1_700_000_000, "Viewer · No expiry"),
            (ShareRole::Editor, None, 1_700_000_000, "Editor · No expiry"),
            (ShareRole::Viewer, None, i64::MIN, "Viewer · No expiry"),
            // Expired: at the expiry instant and after it.
            (
                ShareRole::Viewer,
                Some(1_700_000_000),
                1_700_000_000,
                "Viewer · Expired",
            ),
            (
                ShareRole::Editor,
                Some(1_699_999_999),
                1_700_000_000,
                "Editor · Expired",
            ),
            // Expires today: future expiry on the same UTC day as now
            // (1_700_000_000 == 2023-11-14 22:13:20 UTC).
            (
                ShareRole::Viewer,
                Some(1_700_000_000),
                1_699_999_999,
                "Viewer · Expires today",
            ),
            (
                ShareRole::Editor,
                Some(1_700_000_000 + 3_600),
                1_700_000_000,
                "Editor · Expires today",
            ),
            // Expires in ...: future expiry past UTC midnight, and
            // the far-future day form.
            (
                ShareRole::Viewer,
                Some(1_700_000_000 + 3 * 3_600 + 12 * 60),
                1_700_000_000,
                "Viewer · Expires in 3h 12m",
            ),
            (
                ShareRole::Editor,
                Some(90_000),
                0,
                "Editor · Expires in 1d 1h",
            ),
        ];
        for &(role, expires_at_unix, now_unix, expected) in cases {
            let mut state = ShareState {
                role: role,
                expires_at_unix: expires_at_unix,
                ..Default::default()
            };
            let before = state.clone();
            assert_eq!(
                share_state_summary_label(&state, now_unix),
                expected,
                "role={role:?} expires_at_unix={expires_at_unix:?} now_unix={now_unix}"
            );
            // The composition agrees with the two labels it joins,
            // and computing it never mutates state.
            assert_eq!(
                share_state_summary_label(&state, now_unix),
                format!("{} · {}", role.label(), expiry_label(&state, now_unix))
            );
            assert_eq!(state, before);
        }

        // The default role is Viewer, so a default state with no
        // expiry set summarizes as the Viewer/no-expiry form.
        assert_eq!(ShareState::default().role, ShareRole::Viewer);
        assert_eq!(
            share_state_summary_label(&ShareState::default(), 1_700_000_000),
            "Viewer · No expiry"
        );
    }

    #[test]
    fn format_expiry_remaining_table() {
        // T1689 table: non-positive is "Expired"; whole-unit flooring
        // in s/m/h+m/d[+h] ranges (see the fn docs).
        let cases: &[(i64, &str)] = &[
            (-3_600, "Expired"),
            (-1, "Expired"),
            (0, "Expired"),
            (1, "1s"),
            (45, "45s"),
            (59, "59s"),
            (60, "1m"),
            (90, "1m"),
            (600, "10m"),
            (3_599, "59m"),
            (3_600, "1h"),
            (3_660, "1h 1m"),
            (3 * 3_600 + 12 * 60, "3h 12m"),
            (86_399, "23h 59m"),
            (86_400, "1d"),
            (90_000, "1d 1h"),
            (2 * 86_400, "2d"),
            (2 * 86_400 + 3 * 3_600 + 59 * 60, "2d 3h"),
            (30 * 86_400, "30d"),
        ];
        for &(secs, expected) in cases {
            assert_eq!(format_expiry_remaining(secs), expected, "secs={secs}");
        }
    }

    #[test]
    fn clear_expired_link_only_clears_when_expired() {
        // T1689: explicit opt-in clear; expiry/history/role survive.
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        state.set_expires_at_unix(Some(1_700_000_000));
        state.generate("proj1");
        state.copied = true;
        let history_before = state.history.clone();
        assert!(state.has_link());

        // Not yet expired (one second before): nothing changes.
        let before = state.clone();
        assert!(!state.clear_expired_link(1_699_999_999));
        assert_eq!(state, before);
        assert!(!clear_expired_link(&mut state, 1_699_999_999));
        assert_eq!(state, before);

        // Expired AT the instant: link/copied/provenance cleared,
        // expiry kept (label still "Expired"), history kept.
        assert!(state.clear_expired_link(1_700_000_000));
        assert_eq!(state.link, None);
        assert!(!state.copied);
        assert_eq!(state.generated_for_project_id, None);
        assert_eq!(state.expires_at_unix, Some(1_700_000_000));
        assert_eq!(expiry_label(&state, 1_700_000_000), "Expired");
        assert_eq!(state.history, history_before);
        assert_eq!(state.role, ShareRole::Editor);

        // Free form agrees, and re-clearing an expired (linkless)
        // state still reports expired without side effects.
        state.link = Some("https://example.test/p/proj1".to_string());
        assert!(clear_expired_link(&mut state, 1_700_000_001));
        assert_eq!(state.link, None);
        assert!(clear_expired_link(&mut state, 1_700_000_001));

        // No expiry set: never expired, never cleared.
        let mut no_expiry = ShareState::default();
        no_expiry.generate("proj1");
        let before = no_expiry.clone();
        assert!(!no_expiry.clear_expired_link(i64::MAX));
        assert_eq!(no_expiry, before);
    }

    #[test]
    fn clear_share_link_clears_present_link_and_copied_only() {
        // T2114: unconditional clear of a present link, regardless of
        // expiry; provenance/expiry/history/role survive.
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        state.generate("proj1");
        state.set_expires_at_unix(Some(1_700_000_000));
        state.copied = true;
        let history_before = state.history.clone();
        assert!(state.link.is_some());
        assert!(state.has_link());

        assert!(clear_share_link(&mut state));
        assert_eq!(state.link, None);
        assert!(!state.copied);
        // Untouched by design: provenance, expiry, history, role.
        assert_eq!(
            state.generated_for_project_id.as_deref(),
            Some("proj1")
        );
        assert_eq!(state.expires_at_unix, Some(1_700_000_000));
        assert_eq!(state.history, history_before);
        assert_eq!(state.role, ShareRole::Editor);
        // Provenance kept, but with no stored link the T1840 lookup
        // still finds nothing for the generating project.
        assert_eq!(share_url_for_project(&state, "proj1"), None);
        assert!(!share_link_matches_project(&state, "proj1"));

        // Clearing again: now absent, so `false` and no change.
        let before = state.clone();
        assert!(!clear_share_link(&mut state));
        assert_eq!(state, before);

        // Method form agrees on a fresh present link.
        state.link = Some("https://example.test/p/proj1".to_string());
        state.copied = true;
        assert!(state.clear_share_link());
        assert_eq!(state.link, None);
        assert!(!state.copied);
        assert_eq!(state.history, history_before);
        assert_eq!(state.expires_at_unix, Some(1_700_000_000));
    }

    #[test]
    fn clear_share_link_absent_and_copied_only_states() {
        // T2114: absent state (no link, not copied) reports `false`
        // and changes nothing, provenance/expiry/history included.
        let mut absent = ShareState {
            generated_for_project_id: Some("proj1".to_string()),
            ..Default::default()
        };
        absent.set_expires_at_unix(Some(1_700_000_000));
        absent.record_history(
            "https://app.openreel.video/p/proj1",
            "proj1",
            ShareRole::Viewer,
            100,
        );
        let before = absent.clone();
        assert!(!clear_share_link(&mut absent));
        assert_eq!(absent, before);
        assert!(!absent.clear_share_link());
        assert_eq!(absent, before);

        // Copied-only: a stale `copied` flag with no link still
        // counts as present; the flag is cleared, the rest kept.
        let mut copied_only = absent.clone();
        copied_only.copied = true;
        assert!(clear_share_link(&mut copied_only));
        assert_eq!(copied_only.link, None);
        assert!(!copied_only.copied);
        assert_eq!(
            copied_only.generated_for_project_id,
            Some("proj1".to_string())
        );
        assert_eq!(copied_only.expires_at_unix, Some(1_700_000_000));
        assert_eq!(copied_only.history, before.history);
        assert_eq!(share_url_for_project(&copied_only, "proj1"), None);

        // A stored blank link counts as present (`is_some`, unlike
        // `has_link`): cleared and reported.
        let mut blank = ShareState {
            link: Some(String::new()),
            ..Default::default()
        };
        assert!(!blank.has_link());
        assert!(clear_share_link(&mut blank));
        assert_eq!(blank.link, None);
        assert!(!blank.copied);
    }

    // -- project-scoped share URL (T1840) ----------------------------------

    #[test]
    fn share_url_for_project_returns_link_only_for_generating_project() {
        // Match: the stored link comes back verbatim for the project
        // it was generated for, and the boolean delegate agrees.
        let mut state = ShareState::default();
        state.generate("proj1");
        let before = state.clone();
        assert_eq!(
            share_url_for_project(&state, "proj1"),
            Some("https://app.openreel.video/p/proj1".to_string())
        );
        assert_eq!(share_url_for_project(&state, "proj1"), state.link);
        assert!(share_link_matches_project(&state, "proj1"));

        // Mismatch: a stale link generated for proj1 is never
        // returned for another project, even though it is stored.
        assert_eq!(share_url_for_project(&state, "proj2"), None);
        assert!(!share_link_matches_project(&state, "proj2"));
        // No normalization: the raw comparison is exact.
        assert_eq!(share_url_for_project(&state, " proj1 "), None);
        assert!(!share_link_matches_project(&state, " proj1 "));

        // Neither helper mutates state.
        assert_eq!(state, before);
    }

    #[test]
    fn share_url_for_project_no_link_or_unknown_provenance_is_none() {
        // No stored link: `None` even when the recorded provenance
        // matches -- and a history entry for the project (T1077) is
        // not resurrected as a fallback.
        let mut state = ShareState {
            generated_for_project_id: Some("proj1".to_string()),
            ..Default::default()
        };
        state.record_history(
            "https://app.openreel.video/p/proj1",
            "proj1",
            ShareRole::Viewer,
            100,
        );
        assert_eq!(state.link, None);
        assert_eq!(share_url_for_project(&state, "proj1"), None);
        assert!(!share_link_matches_project(&state, "proj1"));

        // Hand-assigned link with no provenance: never returned.
        let mut hand_assigned = ShareState {
            link: Some("https://example.test/p/proj1".to_string()),
            ..Default::default()
        };
        assert_eq!(hand_assigned.generated_for_project_id, None);
        assert_eq!(share_url_for_project(&hand_assigned, "proj1"), None);
        assert!(!share_link_matches_project(&hand_assigned, "proj1"));
    }

    #[test]
    fn share_url_for_project_blank_project_id_is_none() {
        let mut state = ShareState::default();
        state.generate("proj1");
        for blank in ["", "   ", "///", " / "] {
            assert_eq!(
                share_url_for_project(&state, blank),
                None,
                "blank id {blank:?}"
            );
            assert!(
                !share_link_matches_project(&state, blank),
                "blank id {blank:?}"
            );
        }

        // Blank wins even when provenance would otherwise match blank.
        let mut blank_provenance = ShareState {
            link: Some("https://example.test/p/x".to_string()),
            generated_for_project_id: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(share_url_for_project(&blank_provenance, ""), None);
        assert!(!share_link_matches_project(&blank_provenance, ""));
    }

    #[test]
    fn format_unix_date_known_epochs_and_leap_years() {
        assert_eq!(format_unix_date(0), "1970-01-01");
        assert_eq!(format_unix_date(86_400), "1970-01-02");
        // Time-of-day never shifts the calendar date.
        assert_eq!(format_unix_date(1_700_000_000), "2023-11-14");
        // Leap day (same epochs pinned in crash.rs tests).
        assert_eq!(format_unix_date(1_709_208_000), "2024-02-29");
        assert_eq!(format_unix_date(951_782_400), "2000-02-29");
        assert_eq!(format_unix_date(951_868_800), "2000-03-01");
        // Gregorian century rule: 1900 is NOT a leap year, so the day
        // after 1900-02-28 is 1900-03-01.
        assert_eq!(format_unix_date(-2_203_891_200), "1900-03-01");
        assert_eq!(format_unix_date(-2_203_891_200 - 86_400), "1900-02-28");
        // Negative timestamps floor into the previous day.
        assert_eq!(format_unix_date(-1), "1969-12-31");
        assert_eq!(format_unix_date(-86_400), "1969-12-31");
        assert_eq!(format_unix_date(-86_401), "1969-12-30");
        // Last second of the epoch day still belongs to it.
        assert_eq!(format_unix_date(86_399), "1970-01-01");
    }

    // -- parsing share links (T886) ------------------------------------------
    // T999: `ParsedShareLink` gained `expires_at_unix`; the literals
    // below (in-file only) pin `None` for these legacy/no-`exp` links,
    // preserving the T663/T784/T886 expectations logically unchanged.

    #[test]
    fn parse_share_link_roundtrips_builder_links() {
        // (base, id, role, expected parsed base, expected parsed id).
        // The expected id is sanitize_project_id(id) spelled out; the
        // expected base is the canonical part before the last `/p/`
        // boundary -- the builder-trimmed base, except that a base
        // already ending in `/p` (builder reuse) loses that segment.
        // Rows include the T663 edge cases and a query-carrying base.
        let cases: &[(&str, &str, ShareRole, &str, &str)] = &[
            ("https://app.openreel.video", "abc123", ShareRole::Viewer, "https://app.openreel.video", "abc123"),
            ("https://example.test", "proj-1", ShareRole::Editor, "https://example.test", "proj-1"),
            ("https://example.test///", "abc", ShareRole::Viewer, "https://example.test", "abc"),
            ("  https://example.test/  ", "  abc  ", ShareRole::Editor, "https://example.test", "abc"),
            ("https://example.test/p", "abc", ShareRole::Viewer, "https://example.test", "abc"),
            ("https://example.test/p/", "abc", ShareRole::Editor, "https://example.test", "abc"),
            ("https://example.test/help", "abc", ShareRole::Viewer, "https://example.test/help", "abc"),
            ("https://p", "abc", ShareRole::Viewer, "https://p", "abc"),
            ("https://p", "abc", ShareRole::Editor, "https://p", "abc"),
            ("//p", "abc", ShareRole::Viewer, "//p", "abc"),
            ("https://p/p", "abc", ShareRole::Viewer, "https://p", "abc"),
            ("example.test", "abc", ShareRole::Editor, "example.test", "abc"),
            ("example.test/p", "abc", ShareRole::Viewer, "example.test", "abc"),
            ("", "abc", ShareRole::Viewer, "", "abc"),
            ("", "abc", ShareRole::Editor, "", "abc"),
            ("https://example.test", "a b/c", ShareRole::Viewer, "https://example.test", "a%20b%2Fc"),
            ("https://example.test", "a b/c", ShareRole::Editor, "https://example.test", "a%20b%2Fc"),
            ("https://example.test", "..", ShareRole::Viewer, "https://example.test", "%2E%2E"),
            ("https://example.test/p/abc", "def", ShareRole::Viewer, "https://example.test/p/abc", "def"),
            ("https://example.test:8080/app", "abc123", ShareRole::Editor, "https://example.test:8080/app", "abc123"),
            // Query-carrying base: the built link puts /p/{id} after
            // the `?x=1` (and `&role=editor` after that); the parser's
            // builder-quirk fallback inverts exactly that form.
            ("https://example.test?x=1", "abc", ShareRole::Viewer, "https://example.test?x=1", "abc"),
            ("https://example.test?x=1", "abc", ShareRole::Editor, "https://example.test?x=1", "abc"),
        ];
        for &(base, id, role, expected_base, expected_id) in cases {
            assert_eq!(
                expected_id.to_string(),
                sanitize_project_id(id),
                "table id must be the sanitized form for id={id:?}"
            );
            let link = build_share_link_with_role(base, id, role);
            assert_eq!(
                parse_share_link(&link),
                Some(ParsedShareLink {
                    base_url: expected_base.to_string(),
                    project_id: expected_id.to_string(),
                    role,
                    expires_at_unix: None,
                }),
                "roundtrip via built link {link:?} for base={base:?} id={id:?} role={role:?}"
            );
        }
        // The https://p authority case pinned explicitly (T663):
        // host `p` is not a path segment, in either direction.
        assert_eq!(build_share_link("https://p", "abc"), "https://p/p/abc");
        assert_eq!(
            parse_share_link("https://p/p/abc"),
            Some(ParsedShareLink {
                base_url: "https://p".to_string(),
                project_id: "abc".to_string(),
                role: ShareRole::Viewer,
                expires_at_unix: None,
            })
        );
        // Query-carrying base pinned explicitly: role appended with
        // `&`, and the parser still finds it (and the id).
        assert_eq!(
            build_share_link_with_role("https://example.test?x=1", "abc", ShareRole::Editor),
            "https://example.test?x=1/p/abc&role=editor"
        );
        assert_eq!(
            parse_share_link("https://example.test?x=1/p/abc&role=editor"),
            Some(ParsedShareLink {
                base_url: "https://example.test?x=1".to_string(),
                project_id: "abc".to_string(),
                role: ShareRole::Editor,
                expires_at_unix: None,
            })
        );
    }

    #[test]
    fn parse_share_link_splits_at_the_last_p_segment() {
        assert_eq!(
            parse_share_link("https://example.test/p/abc"),
            Some(ParsedShareLink {
                base_url: "https://example.test".to_string(),
                project_id: "abc".to_string(),
                role: ShareRole::Viewer,
                expires_at_unix: None,
            })
        );
        // Scheme-less relative links are accepted (the builder
        // accepts such bases too).
        assert_eq!(
            parse_share_link("example.test/p/abc"),
            Some(ParsedShareLink {
                base_url: "example.test".to_string(),
                project_id: "abc".to_string(),
                role: ShareRole::Viewer,
                expires_at_unix: None,
            })
        );
        // Root-relative: empty base.
        assert_eq!(
            parse_share_link("/p/abc"),
            Some(ParsedShareLink {
                base_url: String::new(),
                project_id: "abc".to_string(),
                role: ShareRole::Viewer,
                expires_at_unix: None,
            })
        );
        // Last boundary wins when `/p/` appears more than once.
        assert_eq!(
            parse_share_link("https://example.test/p/abc/p/def"),
            Some(ParsedShareLink {
                base_url: "https://example.test/p/abc".to_string(),
                project_id: "def".to_string(),
                role: ShareRole::Viewer,
                expires_at_unix: None,
            })
        );
        // Surrounding whitespace is trimmed.
        assert_eq!(
            parse_share_link("  https://example.test/p/abc  "),
            Some(ParsedShareLink {
                base_url: "https://example.test".to_string(),
                project_id: "abc".to_string(),
                role: ShareRole::Viewer,
                expires_at_unix: None,
            })
        );
        // A proper path `/p/` is authoritative: a `/p/` inside the
        // query value is not re-interpreted as the segment boundary.
        assert_eq!(
            parse_share_link("https://example.test/p/abc?next=/p/evil"),
            Some(ParsedShareLink {
                base_url: "https://example.test".to_string(),
                project_id: "abc".to_string(),
                role: ShareRole::Viewer,
                expires_at_unix: None,
            })
        );
    }

    #[test]
    fn parse_share_link_role_is_exact_param_with_case_insensitive_value() {
        // The builder emits lowercase `role=editor`; the parser is
        // documented to accept the value case-insensitively (via
        // ShareRole::from_str) but requires the exact `role` key.
        for link in [
            "https://example.test/p/abc?role=editor",
            "https://example.test/p/abc?x=1&role=editor",
            "https://example.test/p/abc?role=editor&x=1",
            "https://example.test/p/abc?role=EDITOR",
            "https://example.test/p/abc?role=Editor",
            "https://example.test/p/abc?role= EDITOR &x=1",
            "https://example.test/p/abc?x=1&role=editor&y=2",
            // First `role` parameter wins.
            "https://example.test/p/abc?role=editor&role=viewer",
        ] {
            assert_eq!(
                parse_share_link(link).map(|parsed| parsed.role),
                Some(ShareRole::Editor),
                "editor expected for {link:?}"
            );
        }
        for link in [
            "https://example.test/p/abc",
            "https://example.test/p/abc?role=viewer",
            "https://example.test/p/abc?role=editors",
            "https://example.test/p/abc?role=",
            "https://example.test/p/abc?role",
            // Exact key: `xrole=` is a different parameter.
            "https://example.test/p/abc?xrole=editor",
            // First `role` parameter wins.
            "https://example.test/p/abc?role=viewer&role=editor",
        ] {
            assert_eq!(
                parse_share_link(link).map(|parsed| parsed.role),
                Some(ShareRole::Viewer),
                "viewer expected for {link:?}"
            );
        }
    }

    #[test]
    fn parse_share_link_strips_fragment_before_role_and_path() {
        // Role before `#` is found; the fragment itself is ignored.
        assert_eq!(
            parse_share_link("https://example.test/p/abc?role=editor#frag"),
            Some(ParsedShareLink {
                base_url: "https://example.test".to_string(),
                project_id: "abc".to_string(),
                role: ShareRole::Editor,
                expires_at_unix: None,
            })
        );
        assert_eq!(
            parse_share_link("https://example.test/p/abc#frag"),
            Some(ParsedShareLink {
                base_url: "https://example.test".to_string(),
                project_id: "abc".to_string(),
                role: ShareRole::Viewer,
                expires_at_unix: None,
            })
        );
        // A role or `/p/` that only exists inside the fragment is
        // not seen at all.
        for (link, role) in [
            ("https://example.test/p/abc#?role=editor", ShareRole::Viewer),
            ("https://example.test/p/abc?role=editor#frag/p/evil", ShareRole::Editor),
        ] {
            assert_eq!(
                parse_share_link(link),
                Some(ParsedShareLink {
                    base_url: "https://example.test".to_string(),
                    project_id: "abc".to_string(),
                    role,
                    expires_at_unix: None,
                }),
                "fragment handling for {link:?}"
            );
        }
        // The builder's own fragment placement round-trips: the
        // role parameter is inserted before `#`, the parser reads
        // it back from before `#`.
        assert_eq!(
            parse_share_link(&append_role_query(
                "https://example.test/p/abc#frag",
                ShareRole::Editor
            )),
            Some(ParsedShareLink {
                base_url: "https://example.test".to_string(),
                project_id: "abc".to_string(),
                role: ShareRole::Editor,
                expires_at_unix: None,
            })
        );
    }

    #[test]
    fn parse_share_link_trims_trailing_slash_and_normalizes_id() {
        // Trailing slashes after the id are trimmed pre-parse,
        // including one sitting between the id and the query.
        for (link, role) in [
            ("https://example.test/p/abc/", ShareRole::Viewer),
            ("https://example.test/p/abc///", ShareRole::Viewer),
            ("https://example.test/p/abc/?role=editor", ShareRole::Editor),
            ("https://example.test?x=1/p/abc/", ShareRole::Viewer),
            ("https://example.test?x=1/p/abc/&role=editor", ShareRole::Editor),
        ] {
            let parsed =
                parse_share_link(link).unwrap_or_else(|| panic!("must parse {:?}", link));
            assert_eq!(parsed.project_id, "abc", "id for {link:?}");
            assert_eq!(parsed.role, role, "role for {link:?}");
        }
        // Builder-encoded segments round-trip to the sanitized id
        // (no double-encoding of `%`); raw unencoded ids are
        // sanitized the usual way. An encoded slash is id *content*,
        // not a further path segment.
        for (link, expected_id) in [
            ("https://example.test/p/my%20project", "my%20project"),
            ("https://example.test/p/my project", "my%20project"),
            ("https://example.test/p/%2E%2E", "%2E%2E"),
            ("https://example.test/p/a%2Fb", "a%2Fb"),
        ] {
            assert_eq!(
                parse_share_link(link).map(|parsed| parsed.project_id),
                Some(expected_id.to_string()),
                "id normalization for {link:?}"
            );
        }
    }

    #[test]
    fn parse_share_link_rejects_garbage_and_empty_ids() {
        for link in [
            "",
            "   ",
            "/",
            "#frag",
            "?role=editor",
            "https://example.test",
            "https://example.test/",
            // `/p` segment with no id after it.
            "https://example.test/p",
            "https://example.test/p/",
            "https://example.test/p//",
            "https://example.test/p?role=editor",
            // No `/p/` boundary at all (and the segment is
            // case-sensitive: the builder emits lowercase `p`).
            "https://example.test/help/abc",
            "https://example.test/P/abc",
            // A further path segment after the id.
            "https://example.test/p/abc/def",
            // Id segment that sanitizes to empty (encoded space).
            "https://example.test/p/%20",
        ] {
            assert_eq!(parse_share_link(link), None, "must reject {link:?}");
        }
        // An id that sanitizes to empty builds the bare base --
        // no `/p/{id}` to parse back.
        assert_eq!(
            parse_share_link(&build_share_link_with_role(
                "https://example.test",
                "",
                ShareRole::Editor
            )),
            None
        );
        assert_eq!(
            parse_share_link(&build_share_link("https://example.test", "  / ")),
            None
        );
    }

    // -- expiry encoding (T999, opt-in) ------------------------------------

    #[test]
    fn build_with_role_and_expiry_none_matches_existing_builders() {
        // `None` expiry: byte-identical to build_share_link_with_role
        // for every role/input, so pre-T999 outputs are unchanged.
        for (base, id) in [
            ("https://app.openreel.video", "abc123"),
            ("https://example.test", "proj-1"),
            ("https://example.test/p", "abc"),
            ("https://example.test?x=1", "abc"),
            ("", "abc"),
            ("https://example.test/", ""),
            ("https://example.test", "  / "),
            ("", ""),
        ] {
            for role in [ShareRole::Viewer, ShareRole::Editor] {
                assert_eq!(
                    build_share_link_with_role_and_expiry(base, id, role, None),
                    build_share_link_with_role(base, id, role),
                    "None expiry must match with_role for base={base:?} id={id:?} role={role:?}"
                );
            }
            assert_eq!(
                build_share_link_with_role_and_expiry(base, id, ShareRole::Viewer, None),
                build_share_link(base, id),
                "viewer+None must match the legacy link for base={base:?} id={id:?}"
            );
        }
        // Pinned pre-T999 strings, spelled out.
        assert_eq!(
            build_share_link_with_role_and_expiry(
                "https://app.openreel.video",
                "abc123",
                ShareRole::Viewer,
                None
            ),
            "https://app.openreel.video/p/abc123"
        );
        assert_eq!(
            build_share_link_with_role_and_expiry(
                "https://app.openreel.video",
                "abc123",
                ShareRole::Editor,
                None
            ),
            "https://app.openreel.video/p/abc123?role=editor"
        );
    }

    #[test]
    fn build_with_role_and_expiry_appends_exp_verbatim_in_order() {
        // Viewer+exp: sole parameter is exp (never a role param).
        let viewer = build_share_link_with_role_and_expiry(
            "https://example.test",
            "abc",
            ShareRole::Viewer,
            Some(1_700_000_000),
        );
        assert_eq!(viewer, "https://example.test/p/abc?exp=1700000000");
        assert!(!viewer.contains("role="), "viewer must not carry role=: {viewer}");
        // Editor+exp: role first, then exp (appended to the
        // with_role output, `&`-joined).
        assert_eq!(
            build_share_link_with_role_and_expiry(
                "https://example.test",
                "abc",
                ShareRole::Editor,
                Some(1_700_000_000)
            ),
            "https://example.test/p/abc?role=editor&exp=1700000000"
        );
        // Any i64 verbatim -- past, negative, zero, extremes: the
        // encoding is client-side only and does not validate/clamp.
        for (exp, suffix) in [
            (42_i64, "?exp=42"),
            (0, "?exp=0"),
            (-86_400, "?exp=-86400"),
            (i64::MIN, "?exp=-9223372036854775808"),
            (i64::MAX, "?exp=9223372036854775807"),
        ] {
            assert_eq!(
                build_share_link_with_role_and_expiry(
                    "https://example.test",
                    "abc",
                    ShareRole::Viewer,
                    Some(exp)
                ),
                format!("https://example.test/p/abc{suffix}"),
                "exp={exp} must be appended verbatim"
            );
        }
        // Empty base, reused /p segment, and encoded ids all behave
        // as the plain builder does, with exp appended after.
        assert_eq!(
            build_share_link_with_role_and_expiry("", "abc", ShareRole::Viewer, Some(7)),
            "/p/abc?exp=7"
        );
        assert_eq!(
            build_share_link_with_role_and_expiry(
                "https://example.test/p",
                "abc",
                ShareRole::Editor,
                Some(7)
            ),
            "https://example.test/p/abc?role=editor&exp=7"
        );
        assert_eq!(
            build_share_link_with_role_and_expiry(
                "https://example.test",
                "a b/c",
                ShareRole::Viewer,
                Some(7)
            ),
            "https://example.test/p/a%20b%2Fc?exp=7"
        );
        // Query-carrying base: separator is `&` for both parameters.
        assert_eq!(
            build_share_link_with_role_and_expiry(
                "https://example.test?x=1",
                "abc",
                ShareRole::Viewer,
                Some(7)
            ),
            "https://example.test?x=1/p/abc&exp=7"
        );
        assert_eq!(
            build_share_link_with_role_and_expiry(
                "https://example.test?x=1",
                "abc",
                ShareRole::Editor,
                Some(7)
            ),
            "https://example.test?x=1/p/abc&role=editor&exp=7"
        );
        // Empty (sanitized) id: trimmed base alone, no exp -- the
        // same no-target rule as the role parameter.
        for role in [ShareRole::Viewer, ShareRole::Editor] {
            assert_eq!(
                build_share_link_with_role_and_expiry("https://example.test/", "", role, Some(7)),
                "https://example.test"
            );
            assert_eq!(
                build_share_link_with_role_and_expiry("https://example.test", "  / ", role, Some(7)),
                "https://example.test"
            );
        }
        assert_eq!(
            build_share_link_with_role_and_expiry("", "", ShareRole::Viewer, Some(7)),
            ""
        );
    }

    #[test]
    fn append_expiry_query_uses_role_joining_and_fragment_rules() {
        // `?` vs `&` joining, exactly like append_role_query.
        assert_eq!(
            append_expiry_query("https://example.test/p/abc", Some(7)),
            "https://example.test/p/abc?exp=7"
        );
        assert_eq!(
            append_expiry_query("https://example.test/p/abc?x=1", Some(7)),
            "https://example.test/p/abc?x=1&exp=7"
        );
        // A fragment stays last: exp is inserted before `#` ...
        assert_eq!(
            append_expiry_query("https://example.test/p/abc#frag", Some(7)),
            "https://example.test/p/abc?exp=7#frag"
        );
        assert_eq!(
            append_expiry_query("https://example.test/p/abc?x=1#frag", Some(7)),
            "https://example.test/p/abc?x=1&exp=7#frag"
        );
        // ...including when chained after the role appender.
        assert_eq!(
            append_expiry_query(
                &append_role_query("https://example.test/p/abc#frag", ShareRole::Editor),
                Some(7)
            ),
            "https://example.test/p/abc?role=editor&exp=7#frag"
        );
        // None ("never expires") and blank links are untouched; 0 is
        // a real expiry and is appended.
        assert_eq!(
            append_expiry_query("https://example.test/p/abc#frag", None),
            "https://example.test/p/abc#frag"
        );
        assert_eq!(append_expiry_query("", Some(7)), "");
        assert_eq!(append_expiry_query("   ", Some(7)), "   ");
        assert_eq!(
            append_expiry_query("https://example.test/p/abc", Some(0)),
            "https://example.test/p/abc?exp=0"
        );
    }

    #[test]
    fn generate_link_string_is_pure_and_composes_role_and_expiry() {
        // Default state (Viewer, no expiry): the legacy bare link.
        let mut state = ShareState::default();
        assert_eq!(
            generate_link_string(&state, "https://example.test", "abc"),
            "https://example.test/p/abc"
        );
        // Editor only, then Editor+expiry (role first, exp second).
        state.set_role(ShareRole::Editor);
        assert_eq!(
            generate_link_string(&state, "https://example.test", "abc"),
            "https://example.test/p/abc?role=editor"
        );
        state.set_expires_at_unix(Some(1_700_000_000));
        assert_eq!(
            generate_link_string(&state, "https://example.test", "abc"),
            "https://example.test/p/abc?role=editor&exp=1700000000"
        );
        // Viewer+expiry: exp without any role parameter.
        let mut viewer = ShareState::default();
        viewer.set_expires_at_unix(Some(-1));
        assert_eq!(
            generate_link_string(&viewer, "https://example.test", "abc"),
            "https://example.test/p/abc?exp=-1"
        );
        // Purity: composing a link does not touch stored state. The
        // stored link (from plain generate) has the role but no exp.
        let mut stored = ShareState::default();
        stored.set_role(ShareRole::Editor);
        stored.set_expires_at_unix(Some(7));
        stored.generate("proj1");
        let before = stored.clone();
        assert_eq!(
            generate_link_string(&stored, "https://example.test", "abc"),
            "https://example.test/p/abc?role=editor&exp=7"
        );
        assert_eq!(stored, before, "generate_link_string must not touch state");
        assert_eq!(
            stored.link.as_deref(),
            Some("https://app.openreel.video/p/proj1?role=editor")
        );
        // Empty id: bare base, no parameters (builder rule).
        assert_eq!(
            generate_link_string(&stored, "https://example.test", ""),
            "https://example.test"
        );
    }

    #[test]
    fn generate_with_expiry_stores_role_then_expiry() {
        // Viewer+exp via an injected builder that already has a
        // query: exp is `&`-joined, nothing else is added.
        let mut state = ShareState::default();
        state.set_expires_at_unix(Some(1_700_000_000));
        state.copied = true;
        assert_eq!(
            state.generate_with_expiry("proj1", |id: &str| {
                format!("https://example.test/s/{id}?v=2")
            }),
            "https://example.test/s/proj1?v=2&exp=1700000000"
        );
        assert_eq!(
            state.link.as_deref(),
            Some("https://example.test/s/proj1?v=2&exp=1700000000")
        );
        assert_eq!(state.generated_for_project_id.as_deref(), Some("proj1"));
        assert!(!state.copied, "generating must clear the copied flag");

        // Editor+exp, with a fragment in the builder output: set_link
        // applies the role first, then exp -- both before `#frag`.
        // A past/negative expiry is appended verbatim.
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        state.set_expires_at_unix(Some(-1));
        assert_eq!(
            state.generate_with_expiry("proj1", &|id: &str| {
                format!("https://example.test/s/{id}#frag")
            }),
            "https://example.test/s/proj1?role=editor&exp=-1#frag"
        );

        // No expiry set: byte-identical to generate_with, both roles.
        let mut state = ShareState::default();
        assert_eq!(
            state.generate_with_expiry("proj1", &|id: &str| {
                format!("https://example.test/s/{id}?v=2")
            }),
            "https://example.test/s/proj1?v=2"
        );
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        assert_eq!(
            state.generate_with_expiry("proj1", &|id: &str| {
                format!("https://example.test/s/{id}?v=2")
            }),
            "https://example.test/s/proj1?v=2&role=editor"
        );
    }

    #[test]
    fn generate_with_expiry_empty_id_calls_nothing_and_resets() {
        // Mirrors generate_with: closure not called, state reset to
        // the default (role/expiry cleared too), "" returned.
        let seen = RefCell::new(Vec::new());
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        state.set_expires_at_unix(Some(7));
        let stored = state.generate_with_expiry(" / / ", |id: &str| {
            seen.borrow_mut().push(id.to_owned());
            "https://example.test/bare".to_string()
        });
        assert_eq!(stored, "");
        assert!(seen.borrow().is_empty(), "closure must not run for an empty id");
        assert_eq!(state, ShareState::default());
    }

    #[test]
    fn current_link_with_expiry_derives_from_the_stored_link() {
        // No stored link -> "".
        let mut state = ShareState::default();
        state.set_expires_at_unix(Some(7));
        assert_eq!(state.current_link_with_expiry(), "");

        // Plain generate (Viewer) stores the bare link; the derived
        // form gains exp, the stored link itself is unchanged.
        state.generate("proj1");
        assert_eq!(
            state.current_link_with_expiry(),
            "https://app.openreel.video/p/proj1?exp=7"
        );
        assert_eq!(
            state.link.as_deref(),
            Some("https://app.openreel.video/p/proj1"),
            "deriving must not mutate the stored link"
        );
        // No expiry set -> stored link verbatim.
        state.set_expires_at_unix(None);
        assert_eq!(
            state.current_link_with_expiry(),
            "https://app.openreel.video/p/proj1"
        );

        // Editor stored link: exp appended after role=editor.
        let mut editor = ShareState::default();
        editor.set_role(ShareRole::Editor);
        editor.generate("proj1");
        editor.set_expires_at_unix(Some(7));
        assert_eq!(
            editor.current_link_with_expiry(),
            "https://app.openreel.video/p/proj1?role=editor&exp=7"
        );

        // Hand-assigned link with a fragment: exp lands before `#`.
        let mut manual = ShareState {
            link: Some("https://example.test/p/abc#frag".to_string()),
            ..Default::default()
        };
        manual.set_expires_at_unix(Some(7));
        assert_eq!(
            manual.current_link_with_expiry(),
            "https://example.test/p/abc?exp=7#frag"
        );

        // Already-encoded stored link (generate_with_expiry): returned
        // verbatim -- no second, shadowed exp, even if the state's
        // expiry has since been changed (regenerate to re-encode).
        let mut encoded = ShareState::default();
        encoded.set_expires_at_unix(Some(7));
        encoded.generate_with_expiry("proj1", |id: &str| {
            format!("https://example.test/p/{id}")
        });
        assert_eq!(
            encoded.link.as_deref(),
            Some("https://example.test/p/proj1?exp=7")
        );
        assert_eq!(
            encoded.current_link_with_expiry(),
            "https://example.test/p/proj1?exp=7"
        );
        encoded.set_expires_at_unix(Some(8));
        assert_eq!(
            encoded.current_link_with_expiry(),
            "https://example.test/p/proj1?exp=7"
        );
    }

    #[test]
    fn parse_share_link_reads_exp_first_wins_and_invalid_is_none() {
        // Viewer+exp (exp with no role param) and Editor+exp in
        // either order; any i64 verbatim, past/negative included.
        for (link, role, exp) in [
            ("https://example.test/p/abc?exp=1700000000", ShareRole::Viewer, Some(1_700_000_000_i64)),
            ("https://example.test/p/abc?role=editor&exp=1700000000", ShareRole::Editor, Some(1_700_000_000)),
            ("https://example.test/p/abc?exp=1700000000&role=editor", ShareRole::Editor, Some(1_700_000_000)),
            ("https://example.test/p/abc?exp=-86400", ShareRole::Viewer, Some(-86_400)),
            ("https://example.test/p/abc?exp=0", ShareRole::Viewer, Some(0)),
            ("https://example.test/p/abc?exp=+7", ShareRole::Viewer, Some(7)),
            ("https://example.test/p/abc?exp= 42 &x=1", ShareRole::Viewer, Some(42)),
            // First `exp` parameter wins.
            ("https://example.test/p/abc?exp=111&exp=222", ShareRole::Viewer, Some(111)),
        ] {
            let parsed = parse_share_link(link)
                .unwrap_or_else(|| panic!("must parse {link:?}"));
            assert_eq!(parsed.role, role, "role for {link:?}");
            assert_eq!(parsed.expires_at_unix, exp, "exp for {link:?}");
        }
        // Absent/invalid `exp` -> None (legacy links included), with
        // the exact `exp` key required and first-wins even when the
        // first value is invalid.
        for link in [
            "https://example.test/p/abc",
            "https://example.test/p/abc?role=editor",
            "https://example.test/p/abc?exp=",
            "https://example.test/p/abc?exp",
            "https://example.test/p/abc?exp=soon",
            "https://example.test/p/abc?exp=1.5",
            "https://example.test/p/abc?exp=12a",
            "https://example.test/p/abc?exp=99999999999999999999999",
            "https://example.test/p/abc?exp=bad&exp=123",
            "https://example.test/p/abc?xexp=123",
            "https://example.test/p/abc?exp2=123",
        ] {
            assert_eq!(
                parse_share_link(link).map(|parsed| parsed.expires_at_unix),
                Some(None),
                "no usable exp expected for {link:?}"
            );
        }
        // An invalid exp does not lose the role.
        assert_eq!(
            parse_share_link("https://example.test/p/abc?role=editor&exp=bad")
                .map(|parsed| (parsed.role, parsed.expires_at_unix)),
            Some((ShareRole::Editor, None))
        );
        // Fragment rules mirror role: exp before `#` is found, exp
        // only inside the fragment is ignored.
        assert_eq!(
            parse_share_link("https://example.test/p/abc?exp=123#frag")
                .map(|parsed| parsed.expires_at_unix),
            Some(Some(123))
        );
        for link in [
            "https://example.test/p/abc#?exp=123",
            "https://example.test/p/abc?role=editor#exp=123",
        ] {
            assert_eq!(
                parse_share_link(link).map(|parsed| parsed.expires_at_unix),
                Some(None),
                "fragment exp must be ignored for {link:?}"
            );
        }
        // Full literal, combined role+exp+fragment.
        assert_eq!(
            parse_share_link("https://example.test/p/abc?role=editor&exp=1700000000#frag"),
            Some(ParsedShareLink {
                base_url: "https://example.test".to_string(),
                project_id: "abc".to_string(),
                role: ShareRole::Editor,
                expires_at_unix: Some(1_700_000_000),
            })
        );
    }

    #[test]
    fn parse_share_link_roundtrips_expiry_links() {
        // (base, id, role, expires, expected parsed base).
        let cases: &[(&str, &str, ShareRole, Option<i64>, &str)] = &[
            ("https://example.test", "abc", ShareRole::Viewer, Some(1_700_000_000), "https://example.test"),
            ("https://example.test", "abc", ShareRole::Editor, Some(1_700_000_000), "https://example.test"),
            ("https://example.test", "abc", ShareRole::Viewer, None, "https://example.test"),
            ("https://example.test", "abc", ShareRole::Editor, None, "https://example.test"),
            ("https://example.test", "abc", ShareRole::Viewer, Some(-1), "https://example.test"),
            ("https://example.test", "abc", ShareRole::Editor, Some(0), "https://example.test"),
            ("https://example.test/p", "abc", ShareRole::Editor, Some(7), "https://example.test"),
            ("", "abc", ShareRole::Viewer, Some(7), ""),
            ("https://example.test?x=1", "abc", ShareRole::Viewer, Some(7), "https://example.test?x=1"),
            ("https://example.test?x=1", "abc", ShareRole::Editor, Some(7), "https://example.test?x=1"),
        ];
        for &(base, id, role, exp, expected_base) in cases {
            let link = build_share_link_with_role_and_expiry(base, id, role, exp);
            assert_eq!(
                parse_share_link(&link),
                Some(ParsedShareLink {
                    base_url: expected_base.to_string(),
                    project_id: sanitize_project_id(id),
                    role,
                    expires_at_unix: exp,
                }),
                "roundtrip via built link {link:?} for base={base:?} id={id:?} role={role:?} exp={exp:?}"
            );
        }
        // Query-carrying base pinned explicitly: both parameters are
        // `&`-appended after the /p/{id} tail and both parse back.
        assert_eq!(
            build_share_link_with_role_and_expiry(
                "https://example.test?x=1",
                "abc",
                ShareRole::Editor,
                Some(7)
            ),
            "https://example.test?x=1/p/abc&role=editor&exp=7"
        );
        // Fragment placement round-trips through the appenders:
        // role then exp, both inserted before `#frag`.
        let link = append_expiry_query(
            &append_role_query("https://example.test/p/abc#frag", ShareRole::Editor),
            Some(7),
        );
        assert_eq!(link, "https://example.test/p/abc?role=editor&exp=7#frag");
        assert_eq!(
            parse_share_link(&link),
            Some(ParsedShareLink {
                base_url: "https://example.test".to_string(),
                project_id: "abc".to_string(),
                role: ShareRole::Editor,
                expires_at_unix: Some(7),
            })
        );
        // Legacy links (pre-T999 builders) parse with expires None.
        assert_eq!(
            parse_share_link(&build_share_link_with_role(
                "https://example.test",
                "abc",
                ShareRole::Editor
            ))
            .map(|parsed| parsed.expires_at_unix),
            Some(None)
        );
        // Empty id: no exp is encoded, bare base parses to None.
        assert_eq!(
            build_share_link_with_role_and_expiry(
                "https://example.test",
                "",
                ShareRole::Editor,
                Some(7)
            ),
            "https://example.test"
        );
        assert_eq!(
            parse_share_link(&build_share_link_with_role_and_expiry(
                "https://example.test",
                "",
                ShareRole::Editor,
                Some(7)
            )),
            None
        );
    }

    // -- recent-links history (T1077) --------------------------------------
    // `ShareState`/`ShareHistoryEntry`/`ShareRole` carry no serde
    // derive (checked: `#[derive(Debug, Clone, Default, PartialEq, Eq)]`),
    // so there is no serialized form and no old-JSON compat surface
    // to pin here -- adding the field cannot break deserialization.

    #[test]
    fn record_history_orders_most_recent_first_with_entry_fields() {
        assert_eq!(MAX_SHARE_HISTORY, 10);
        let mut state = ShareState::default();
        assert!(state.history().is_empty());

        state.record_history("https://example.test/p/a", "a", ShareRole::Viewer, 100);
        state.record_history("https://example.test/p/b", "b", ShareRole::Editor, 200);
        state.record_history("https://example.test/p/c", "c", ShareRole::Viewer, 300);

        let links: Vec<&str> = state.history().iter().map(|entry| entry.link.as_str()).collect();
        assert_eq!(
            links,
            vec![
                "https://example.test/p/c",
                "https://example.test/p/b",
                "https://example.test/p/a",
            ],
            "most recently recorded link must be first"
        );
        // Full entry pinned (fields stored verbatim, timestamp injected).
        assert_eq!(
            state.history()[1],
            ShareHistoryEntry {
                link: "https://example.test/p/b".to_string(),
                project_id: "b".to_string(),
                role: ShareRole::Editor,
                generated_at_unix: 200,
            }
        );
        assert_eq!(state.history()[0].generated_at_unix, 300);
    }

    #[test]
    fn record_history_dedupes_by_link_and_refreshes_the_entry() {
        let mut state = ShareState::default();
        state.record_history("https://example.test/p/a", "a", ShareRole::Viewer, 100);
        state.record_history("https://example.test/p/b", "b", ShareRole::Viewer, 200);

        // Re-recording link a (new project/role/time): one entry for
        // the link, moved to the front, refreshed to the new values.
        state.record_history("https://example.test/p/a", "a2", ShareRole::Editor, 300);
        assert_eq!(state.history().len(), 2, "no duplicate link entry");
        assert_eq!(
            state.history()[0],
            ShareHistoryEntry {
                link: "https://example.test/p/a".to_string(),
                project_id: "a2".to_string(),
                role: ShareRole::Editor,
                generated_at_unix: 300,
            }
        );
        assert_eq!(state.history()[1].link, "https://example.test/p/b");

        // A blank link records nothing.
        state.record_history("   ", "x", ShareRole::Viewer, 400);
        state.record_history("", "x", ShareRole::Viewer, 500);
        assert_eq!(state.history().len(), 2);
    }

    #[test]
    fn record_history_caps_at_max_share_history_dropping_oldest() {
        let mut state = ShareState::default();
        for i in 0..(MAX_SHARE_HISTORY as i64 + 3) {
            state.record_history(
                &format!("https://example.test/p/proj{i}"),
                &format!("proj{i}"),
                ShareRole::Viewer,
                1_000 + i,
            );
        }
        assert_eq!(state.history().len(), MAX_SHARE_HISTORY);
        // Entries proj12 (newest) .. proj3 survive; proj2..proj0 dropped.
        assert_eq!(
            state.history().first().map(|entry| entry.link.as_str()),
            Some("https://example.test/p/proj12")
        );
        assert_eq!(
            state.history().last().map(|entry| entry.link.as_str()),
            Some("https://example.test/p/proj3")
        );

        // Dedupe still applies at the cap (re-record does not grow it).
        state.record_history(
            "https://example.test/p/proj3",
            "proj3",
            ShareRole::Editor,
            9_999,
        );
        assert_eq!(state.history().len(), MAX_SHARE_HISTORY);
        assert_eq!(state.history()[0].link, "https://example.test/p/proj3");
        assert_eq!(state.history()[0].role, ShareRole::Editor);
    }

    #[test]
    fn clear_history_empties_only_the_history() {
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        state.set_expires_at_unix(Some(1_700_000_000));
        state.generate("proj1");
        state.copied = true;
        assert_eq!(state.history().len(), 1);

        state.clear_history();
        assert!(state.history().is_empty());
        assert!(state.history.is_empty());
        // Everything else survives (contrast `reset`).
        assert_eq!(
            state.link.as_deref(),
            Some("https://app.openreel.video/p/proj1?role=editor")
        );
        assert!(state.copied);
        assert_eq!(state.role, ShareRole::Editor);
        assert_eq!(state.expires_at_unix, Some(1_700_000_000));
        assert_eq!(state.generated_for_project_id.as_deref(), Some("proj1"));

        // Clearing an already-empty history is a no-op.
        state.clear_history();
        assert!(state.history().is_empty());
        assert!(state.has_link());
    }

    /// Fixture-entry builder for the T1909 dedupe/`_urls` tests:
    /// histories are assigned directly via the public `history`
    /// field, since `record_history` itself already prevents
    /// duplicates and blank links.
    fn share_history_entry(
        link: &str,
        project_id: &str,
        role: ShareRole,
        generated_at_unix: i64,
    ) -> ShareHistoryEntry {
        ShareHistoryEntry {
            link: link.to_string(),
            project_id: project_id.to_string(),
            role,
            generated_at_unix,
        }
    }

    #[test]
    fn dedupe_share_history_keeps_first_occurrence_drops_blanks_preserving_order() {
        let mut state = ShareState {
            history: vec![
                share_history_entry("https://example.test/p/a", "a", ShareRole::Viewer, 100),
                share_history_entry("", "blank", ShareRole::Viewer, 110),
                share_history_entry("https://example.test/p/b", "b", ShareRole::Editor, 200),
                // Later duplicate of `a` with different metadata: dropped
                // entirely (the first occurrence's fields win).
                share_history_entry("https://example.test/p/a", "a-later", ShareRole::Editor, 300),
                share_history_entry("   ", "blank-2", ShareRole::Viewer, 120),
                // Later duplicate of `b`: likewise dropped.
                share_history_entry("https://example.test/p/b", "b-later", ShareRole::Viewer, 400),
                share_history_entry("https://example.test/p/c", "c", ShareRole::Viewer, 500),
            ],
            ..Default::default()
        };

        // 2 later duplicates + 2 blank entries are removed.
        assert_eq!(dedupe_share_history(&mut state), 4);
        assert_eq!(
            state.history,
            vec![
                share_history_entry("https://example.test/p/a", "a", ShareRole::Viewer, 100),
                share_history_entry("https://example.test/p/b", "b", ShareRole::Editor, 200),
                share_history_entry("https://example.test/p/c", "c", ShareRole::Viewer, 500),
            ],
            "first occurrences survive in their original relative order"
        );

        // Idempotent: a second pass removes nothing.
        assert_eq!(dedupe_share_history(&mut state), 0);
        assert_eq!(state.history.len(), 3);
    }

    #[test]
    fn dedupe_share_history_noop_for_empty_or_already_unique_history() {
        let mut empty = ShareState::default();
        assert_eq!(dedupe_share_history(&mut empty), 0);
        assert!(empty.history.is_empty());

        let mut unique = ShareState {
            history: vec![
                share_history_entry("https://example.test/p/b", "b", ShareRole::Editor, 200),
                share_history_entry("https://example.test/p/a", "a", ShareRole::Viewer, 100),
            ],
            ..Default::default()
        };
        let untouched = unique.history.clone();
        assert_eq!(dedupe_share_history(&mut unique), 0);
        assert_eq!(unique.history, untouched);
    }

    #[test]
    fn share_history_urls_returns_links_in_stored_order() {
        let mut state = ShareState::default();
        assert_eq!(share_history_urls(&state), Vec::<String>::new());

        state.history = vec![
            share_history_entry("https://example.test/p/c", "c", ShareRole::Viewer, 300),
            share_history_entry("https://example.test/p/b", "b", ShareRole::Editor, 200),
            share_history_entry("https://example.test/p/a", "a", ShareRole::Viewer, 100),
        ];
        assert_eq!(
            share_history_urls(&state),
            vec![
                "https://example.test/p/c".to_string(),
                "https://example.test/p/b".to_string(),
                "https://example.test/p/a".to_string(),
            ],
            "urls follow the stored history order verbatim"
        );

        // After dedupe the projection reflects the survivors, in order.
        state.history.push(share_history_entry(
            "https://example.test/p/b",
            "b-later",
            ShareRole::Viewer,
            400,
        ));
        assert_eq!(dedupe_share_history(&mut state), 1);
        assert_eq!(
            share_history_urls(&state),
            vec![
                "https://example.test/p/c".to_string(),
                "https://example.test/p/b".to_string(),
                "https://example.test/p/a".to_string(),
            ]
        );
    }

    #[test]
    fn share_history_for_project_exact_match_preserving_order() {
        let mut state = ShareState {
            history: vec![
                share_history_entry("https://example.test/p/a1", "a", ShareRole::Viewer, 100),
                share_history_entry("https://example.test/p/b", "b", ShareRole::Editor, 200),
                share_history_entry("https://example.test/p/a2", "a", ShareRole::Editor, 300),
                // Case differs: not an exact match for `"a"`.
                share_history_entry("https://example.test/p/A", "A", ShareRole::Viewer, 400),
                // Trailing space differs: stored ids are not trimmed.
                share_history_entry("https://example.test/p/a-space", "a ", ShareRole::Viewer, 500),
                share_history_entry("https://example.test/p/c", "c", ShareRole::Viewer, 600),
                share_history_entry("https://example.test/p/a3", "a", ShareRole::Viewer, 700),
            ],
            ..Default::default()
        };

        let matches = share_history_for_project(&state, "a");
        assert_eq!(
            matches,
            vec![&state.history[0], &state.history[2], &state.history[6]],
            "only exact project_id matches, in stored order"
        );
        // The returned references are the stored entries verbatim.
        assert_eq!(matches[1].link, "https://example.test/p/a2");
        assert_eq!(matches[1].project_id, "a");
        assert_eq!(matches[1].role, ShareRole::Editor);
        assert_eq!(matches[1].generated_at_unix, 300);

        assert_eq!(
            share_history_for_project(&state, "b"),
            vec![&state.history[1]]
        );
        assert_eq!(
            share_history_for_project(&state, "a "),
            vec![&state.history[0], &state.history[2], &state.history[6]],
            "the query is trimmed to `a`; the stored `a ` entry is not \
             matched (stored ids are compared verbatim)"
        );
        assert!(share_history_for_project(&state, "missing").is_empty());
    }

    #[test]
    fn share_history_for_project_trims_query_and_blank_query_matches_nothing() {
        let mut state = ShareState {
            history: vec![
                share_history_entry("https://example.test/p/a", "a", ShareRole::Viewer, 100),
                share_history_entry("https://example.test/p/blank", "", ShareRole::Viewer, 200),
                share_history_entry(
                    "https://example.test/p/spaces",
                    "   ",
                    ShareRole::Viewer,
                    300,
                ),
                share_history_entry("https://example.test/p/b", "b", ShareRole::Editor, 400),
            ],
            ..Default::default()
        };

        // Surrounding whitespace on the query is ignored.
        assert_eq!(
            share_history_for_project(&state, "  a  "),
            vec![&state.history[0]]
        );
        assert_eq!(
            share_history_for_project(&state, "\tb\n"),
            vec![&state.history[3]]
        );

        // A blank query matches nothing -- not even the blank or
        // whitespace-only stored project ids above.
        for blank in ["", "   ", "\t\n "] {
            assert_eq!(
                share_history_for_project(&state, blank),
                Vec::<&ShareHistoryEntry>::new(),
                "blank query {blank:?} must yield no entries"
            );
        }

        let empty = ShareState::default();
        assert!(share_history_for_project(&empty, "a").is_empty());
    }

    #[test]
    fn share_history_project_ids_distinct_in_first_appearance_order() {
        let mut state = ShareState::default();
        assert_eq!(share_history_project_ids(&state), Vec::<String>::new());

        state.history = vec![
            share_history_entry("https://example.test/p/1", "b", ShareRole::Viewer, 100),
            share_history_entry("https://example.test/p/2", "a", ShareRole::Viewer, 200),
            share_history_entry("https://example.test/p/3", "b", ShareRole::Editor, 300),
            share_history_entry("https://example.test/p/4", "c", ShareRole::Viewer, 400),
            share_history_entry("https://example.test/p/5", "a", ShareRole::Viewer, 500),
            // Exact-string distinctness: neither is a duplicate of `"a"`.
            share_history_entry("https://example.test/p/6", "a ", ShareRole::Viewer, 600),
            share_history_entry("https://example.test/p/7", "A", ShareRole::Viewer, 700),
            share_history_entry("https://example.test/p/8", "c", ShareRole::Viewer, 800),
        ];
        assert_eq!(
            share_history_project_ids(&state),
            vec![
                "b".to_string(),
                "a".to_string(),
                "c".to_string(),
                "a ".to_string(),
                "A".to_string(),
            ],
            "distinct ids in first-appearance (stored) order"
        );

        // Blank ids are kept verbatim, once each (contrast the
        // blank-*query* rule of `share_history_for_project`).
        let mut blanks = ShareState {
            history: vec![
                share_history_entry("https://example.test/p/1", "", ShareRole::Viewer, 100),
                share_history_entry("https://example.test/p/2", "x", ShareRole::Viewer, 200),
                share_history_entry("https://example.test/p/3", "", ShareRole::Viewer, 300),
                share_history_entry("https://example.test/p/4", " ", ShareRole::Viewer, 400),
                share_history_entry("https://example.test/p/5", "x", ShareRole::Viewer, 500),
            ],
            ..Default::default()
        };
        assert_eq!(
            share_history_project_ids(&blanks),
            vec!["".to_string(), "x".to_string(), " ".to_string()]
        );
    }

    #[test]
    fn share_history_latest_for_project_picks_max_generated_at_not_position() {
        // Stored order deliberately disagrees with timestamp order
        // (possible via the public field / non-monotonic injected
        // timestamps): the max-timestamp `a` entry is neither the
        // first nor the last matching entry in the slice.
        let mut state = ShareState {
            history: vec![
                share_history_entry("https://example.test/p/a1", "a", ShareRole::Viewer, 100),
                // Another project's higher timestamp must not win.
                share_history_entry("https://example.test/p/b", "b", ShareRole::Editor, 9_999),
                share_history_entry("https://example.test/p/a2", "a", ShareRole::Editor, 300),
                share_history_entry("https://example.test/p/a3", "a", ShareRole::Viewer, 500),
                share_history_entry("https://example.test/p/a4", "a", ShareRole::Viewer, 400),
            ],
            ..Default::default()
        };

        let latest = share_history_latest_for_project(&state, "a");
        assert_eq!(latest, Some(&state.history[3]));
        assert_eq!(latest.expect("a matches").link, "https://example.test/p/a3");
        assert_eq!(latest.expect("a matches").generated_at_unix, 500);

        // A single matching entry is returned as-is.
        assert_eq!(
            share_history_latest_for_project(&state, "b"),
            Some(&state.history[1])
        );

        // Pure read-only projection: nothing was removed or reordered.
        assert_eq!(state.history.len(), 5);
        assert_eq!(state.history[0].link, "https://example.test/p/a1");
    }

    #[test]
    fn share_history_latest_for_project_ties_go_to_last_in_stored_order() {
        let mut state = ShareState {
            history: vec![
                share_history_entry("https://example.test/p/a1", "a", ShareRole::Viewer, 500),
                share_history_entry("https://example.test/p/b", "b", ShareRole::Viewer, 500),
                // Same maximum timestamp as `a1`, later in stored order:
                // this is the documented tie-break winner.
                share_history_entry("https://example.test/p/a2", "a", ShareRole::Editor, 500),
                share_history_entry("https://example.test/p/a3", "a", ShareRole::Viewer, 499),
            ],
            ..Default::default()
        };

        assert_eq!(
            share_history_latest_for_project(&state, "a"),
            Some(&state.history[2]),
            "equal-maximum entries: the last in stored order wins"
        );
    }

    #[test]
    fn share_history_latest_for_project_none_and_blank_query_cases() {
        let mut state = ShareState {
            history: vec![
                share_history_entry("https://example.test/p/a", "a", ShareRole::Viewer, 100),
                share_history_entry("https://example.test/p/blank", "", ShareRole::Viewer, 200),
            ],
            ..Default::default()
        };

        // No exact match (case-sensitive, as in T2028) and no history.
        assert_eq!(share_history_latest_for_project(&state, "missing"), None);
        assert_eq!(share_history_latest_for_project(&state, "A"), None);
        assert_eq!(
            share_history_latest_for_project(&ShareState::default(), "a"),
            None
        );

        // Delegated T2028 query handling: surrounding whitespace is
        // trimmed, and a blank query matches nothing -- not even the
        // stored blank project id above.
        assert_eq!(
            share_history_latest_for_project(&state, "  a  "),
            Some(&state.history[0])
        );
        for blank in ["", "   ", "\t\n "] {
            assert_eq!(
                share_history_latest_for_project(&state, blank),
                None,
                "blank query {blank:?} must yield None"
            );
        }
    }

    #[test]
    fn share_history_latest_for_project_with_record_history_built_history() {
        // `record_history` prepends, so the stored order is
        // most-recent-first and the latest `a` entry is at the front
        // of the filtered slice -- when timestamps increase, which
        // they do here.
        let mut state = ShareState::default();
        state.record_history("https://example.test/p/a1", "a", ShareRole::Viewer, 100);
        state.record_history("https://example.test/p/b", "b", ShareRole::Editor, 200);
        state.record_history("https://example.test/p/a2", "a", ShareRole::Editor, 300);
        assert_eq!(
            share_history_latest_for_project(&state, "a").map(|e| e.link.as_str()),
            Some("https://example.test/p/a2")
        );
        assert_eq!(
            share_history_latest_for_project(&state, "b"),
            Some(&state.history[1])
        );

        // The timestamp is primary even here: a later-recorded entry
        // stamped with a *smaller* `now_unix` is prepended by
        // `record_history` but does not become "latest".
        state.record_history("https://example.test/p/a0", "a", ShareRole::Viewer, 50);
        assert_eq!(
            share_history_latest_for_project(&state, "a").map(|e| e.link.as_str()),
            Some("https://example.test/p/a2"),
            "max generated_at_unix wins over stored (prepend) position"
        );
    }

    #[test]
    fn share_history_latest_picks_max_generated_at_not_position() {
        // Stored order deliberately disagrees with timestamp order
        // and spans projects: the overall max-timestamp entry is
        // neither the first nor the last entry in the slice. There
        // is no project filter, so the blank-project entry below is
        // a candidate too (it just does not hold the maximum).
        let mut state = ShareState {
            history: vec![
                share_history_entry("https://example.test/p/a1", "a", ShareRole::Viewer, 100),
                share_history_entry("https://example.test/p/blank", "", ShareRole::Viewer, 200),
                share_history_entry("https://example.test/p/b", "b", ShareRole::Editor, 300),
                share_history_entry("https://example.test/p/a3", "a", ShareRole::Viewer, 500),
                share_history_entry("https://example.test/p/b2", "b", ShareRole::Viewer, 400),
            ],
            ..Default::default()
        };

        let latest = share_history_latest(&state);
        assert_eq!(latest, Some(&state.history[3]));
        assert_eq!(latest.expect("non-empty").link, "https://example.test/p/a3");
        assert_eq!(latest.expect("non-empty").generated_at_unix, 500);

        // A single entry is returned as-is, even with a negative
        // timestamp (the scan has no zero sentinel).
        let mut single = ShareState {
            history: vec![share_history_entry(
                "https://example.test/p/neg",
                "a",
                ShareRole::Viewer,
                -42,
            )],
            ..Default::default()
        };
        assert_eq!(share_history_latest(&single), Some(&single.history[0]));

        // Pure read-only projection: nothing removed or reordered.
        assert_eq!(state.history.len(), 5);
        assert_eq!(state.history[0].link, "https://example.test/p/a1");
    }

    #[test]
    fn share_history_latest_ties_go_to_last_in_stored_order() {
        let mut state = ShareState {
            history: vec![
                share_history_entry("https://example.test/p/a1", "a", ShareRole::Viewer, 500),
                share_history_entry("https://example.test/p/b", "b", ShareRole::Editor, 499),
                // Same maximum timestamp as `a1`, later in stored
                // order and a different project: an intermediate
                // equal-maximum candidate the scan must advance past.
                share_history_entry("https://example.test/p/b2", "b", ShareRole::Viewer, 500),
                share_history_entry("https://example.test/p/a2", "a", ShareRole::Viewer, 500),
            ],
            ..Default::default()
        };

        assert_eq!(
            share_history_latest(&state),
            Some(&state.history[3]),
            "equal-maximum entries: the last in stored order wins"
        );
    }

    #[test]
    fn share_history_latest_none_when_empty_and_record_history_built_history() {
        assert_eq!(share_history_latest(&ShareState::default()), None);

        // `record_history` prepends, so the stored order is
        // most-recent-first; with increasing timestamps the latest
        // entry overall is at the front.
        let mut state = ShareState::default();
        state.record_history("https://example.test/p/a1", "a", ShareRole::Viewer, 100);
        state.record_history("https://example.test/p/b", "b", ShareRole::Editor, 200);
        state.record_history("https://example.test/p/a2", "a", ShareRole::Editor, 300);
        assert_eq!(
            share_history_latest(&state).map(|e| e.link.as_str()),
            Some("https://example.test/p/a2")
        );

        // The timestamp is primary even here: a later-recorded
        // entry stamped with a *smaller* `now_unix` is prepended
        // by `record_history` but does not become "latest".
        state.record_history("https://example.test/p/a0", "a", ShareRole::Viewer, 50);
        assert_eq!(
            share_history_latest(&state).map(|e| e.link.as_str()),
            Some("https://example.test/p/a2"),
            "max generated_at_unix wins over stored (prepend) position"
        );
    }

    #[test]
    fn share_history_total_links_counts_stored_entries_via_history_accessor() {
        // Empty history counts zero.
        assert_eq!(share_history_total_links(&ShareState::default()), 0);

        // Entries recorded via `record_history` are counted.
        let mut state = ShareState::default();
        state.record_history("https://example.test/p/a1", "a", ShareRole::Viewer, 100);
        state.record_history("https://example.test/p/b", "b", ShareRole::Editor, 200);
        state.record_history("https://example.test/p/a2", "a", ShareRole::Editor, 300);
        assert_eq!(share_history_total_links(&state), 3);
        assert_eq!(share_history_total_links(&state), state.history().len());

        // A directly assigned history is counted verbatim: no
        // deduping of the repeated link and no blank-link
        // filtering (that cleanup is `dedupe_share_history`).
        let mut raw = ShareState {
            history: vec![
                share_history_entry("https://example.test/p/a", "a", ShareRole::Viewer, 100),
                share_history_entry("https://example.test/p/a", "a", ShareRole::Viewer, 200),
                share_history_entry("", "b", ShareRole::Editor, 300),
                share_history_entry("https://example.test/p/blank", "", ShareRole::Viewer, 400),
            ],
            ..Default::default()
        };
        assert_eq!(share_history_total_links(&raw), 4);
        assert_eq!(share_history_total_links(&raw), raw.history().len());
    }

    #[test]
    fn share_history_is_empty_and_nonempty_track_recorded_and_cleared_history() {
        // T2133: a fresh state has no stored history entries.
        let mut state = ShareState::default();
        assert!(share_history_is_empty(&state));
        assert!(!share_history_is_nonempty(&state));
        assert_eq!(share_history_is_empty(&state), state.history().is_empty());
        assert_eq!(
            share_history_is_nonempty(&state),
            !share_history_is_empty(&state),
            "the two predicates must be exact negations"
        );

        // Blank links record nothing, so the history stays empty.
        state.record_history("", "x", ShareRole::Viewer, 50);
        state.record_history("   ", "x", ShareRole::Viewer, 60);
        assert!(share_history_is_empty(&state));
        assert!(!share_history_is_nonempty(&state));

        // Entries recorded via `record_history` flip both predicates
        // (regardless of the untouched current link, which stays None).
        state.record_history("https://example.test/p/a", "a", ShareRole::Viewer, 100);
        assert!(!share_history_is_empty(&state));
        assert!(share_history_is_nonempty(&state));
        state.record_history("https://example.test/p/b", "b", ShareRole::Editor, 200);
        assert!(!share_history_is_empty(&state));
        assert!(share_history_is_nonempty(&state));
        assert_eq!(share_history_is_empty(&state), state.history().is_empty());
        assert_eq!(
            share_history_is_nonempty(&state),
            !share_history_is_empty(&state),
            "the two predicates must be exact negations"
        );

        // Clearing the history flips both back to the empty verdict.
        state.clear_history();
        assert!(share_history_is_empty(&state));
        assert!(!share_history_is_nonempty(&state));
        assert_eq!(share_history_is_empty(&state), state.history().is_empty());
        assert_eq!(
            share_history_is_nonempty(&state),
            !share_history_is_empty(&state),
            "the two predicates must be exact negations"
        );
    }

    #[test]
    fn generate_records_a_history_entry_on_each_successful_path() {
        // `generate` (default builder, Viewer): bare link recorded.
        let mut state = ShareState::default();
        state.generate("proj1");
        assert_eq!(state.history().len(), 1);
        let entry = &state.history()[0];
        assert_eq!(entry.link, "https://app.openreel.video/p/proj1");
        assert_eq!(entry.project_id, "proj1");
        assert_eq!(entry.role, ShareRole::Viewer);
        assert!(
            entry.generated_at_unix > 0,
            "generate paths stamp the current system time, got {}",
            entry.generated_at_unix
        );

        // `generate_with` (injected builder, Editor): the *stored*
        // link (role applied) and the Editor role are recorded.
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        state.generate_with("proj1", &|id: &str| {
            format!("https://example.test/s/{id}?v=2")
        });
        assert_eq!(state.history().len(), 1);
        let entry = &state.history()[0];
        assert_eq!(entry.link, "https://example.test/s/proj1?v=2&role=editor");
        assert_eq!(entry.project_id, "proj1");
        assert_eq!(entry.role, ShareRole::Editor);

        // `generate_with_expiry`: the final stored link (role *and*
        // exp) is recorded, identical to the returned/stored link.
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        state.set_expires_at_unix(Some(7));
        state.generate_with_expiry("proj1", |id: &str| {
            format!("https://example.test/s/{id}")
        });
        assert_eq!(state.history().len(), 1);
        assert_eq!(
            state.history()[0].link,
            "https://example.test/s/proj1?role=editor&exp=7"
        );
        assert_eq!(
            state.history()[0].link.as_str(),
            state.link.as_deref().unwrap_or_default(),
            "history entry must be the final stored link"
        );
        assert_eq!(state.history()[0].role, ShareRole::Editor);

        // Regenerating the same link dedupes; a different link goes
        // to the front.
        state.generate_with_expiry("proj1", |id: &str| {
            format!("https://example.test/s/{id}")
        });
        assert_eq!(state.history().len(), 1, "same link must not duplicate");
        state.generate_with_expiry("proj2", |id: &str| {
            format!("https://example.test/s/{id}")
        });
        assert_eq!(state.history().len(), 2);
        assert_eq!(
            state.history()[0].link,
            "https://example.test/s/proj2?role=editor&exp=7"
        );
        assert_eq!(state.history()[0].project_id, "proj2");

        // Changing the role for the *next* link drops the current
        // link but keeps history, with the role it was made with.
        state.set_role(ShareRole::Viewer);
        assert_eq!(state.link, None);
        assert_eq!(state.history().len(), 2);
        assert_eq!(state.history()[0].role, ShareRole::Editor);
    }

    #[test]
    fn failed_generate_records_nothing_and_reset_clears_history() {
        // Empty id: builder not called, nothing recorded, and the
        // failed call's reset leaves the full default state.
        let mut state = ShareState::default();
        assert_eq!(state.generate(" / / "), "");
        assert!(state.history().is_empty());
        assert_eq!(state, ShareState::default());

        // `reset` (T1077) clears the history along with everything
        // else, so equality-with-default assertions keep holding.
        state.generate("proj1");
        state.generate("proj2");
        assert_eq!(state.history().len(), 2);
        state.reset();
        assert!(state.history().is_empty());
        assert_eq!(state, ShareState::default());
    }

    #[test]
    fn truncate_link_for_display_cuts_on_a_char_boundary() {
        // Short links pass through unchanged.
        assert_eq!(
            truncate_link_for_display("https://x.test/p/a", 48),
            "https://x.test/p/a"
        );
        // Long links are cut to max_chars + the ellipsis.
        let long = format!("https://example.test/p/{}", "a".repeat(60));
        let shown = truncate_link_for_display(&long, 48);
        assert!(shown.ends_with('…'), "cut link must end with ellipsis: {shown}");
        assert_eq!(shown.chars().count(), 49);
        assert!(long.starts_with(&shown[..shown.len() - '…'.len_utf8()]));
        // Multi-byte text is counted/sliced by char, never by byte.
        let unicode = "é".repeat(60);
        assert_eq!(truncate_link_for_display(&unicode, 10).chars().count(), 11);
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
    fn panel_renders_upload_link_without_placeholder_generate() {
        // T1988 (AUDIT-COLLAB-312): the placeholder "Generate link"
        // button (`/p/{id}` dead route) is removed from the panel
        // render. Smoke: a server link stored by the real upload
        // path (`generate_async` -> `poll_upload` ->
        // `store_server_link_for`, T1756) still renders/displays
        // unchanged, the next-upload expiry preset (the upload
        // affordance `generate_async` consumes, T1822) is kept, and
        // rendering never invokes the injected placeholder builder
        // or records a generated link. (`generate()` itself is kept
        // for tests/back-compat, deprecated-unwired.)
        let ctx = Context::default();
        let mut state = ShareState::default();
        state.store_server_link_for(
            "http://localhost:8787/#/share/uuid-1",
            "proj1",
            Some(1_700_000_000),
        );
        state.expiry_preset = Some(24);
        let before = state.clone();
        let builder_calls = RefCell::new(0usize);

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_share_panel(ui, &mut state, "proj1");
                show_share_panel_with(ui, &mut state, "proj1", &|id: &str| {
                    *builder_calls.borrow_mut() += 1;
                    format!("https://app.openreel.video/p/{id}")
                });
                state.show_panel(ui, "proj1");
            });
        });

        assert_eq!(
            *builder_calls.borrow(),
            0,
            "panel render must not invoke the placeholder builder (T1988)"
        );
        assert_eq!(state, before, "render without clicks must not mutate state");
        assert_eq!(
            state.link.as_deref(),
            Some("http://localhost:8787/#/share/uuid-1"),
            "uploaded server link still present for display/copy"
        );
        assert_eq!(
            state.expiry_preset,
            Some(24),
            "next-upload expiry preset (upload affordance) still present"
        );
        assert!(state.history.is_empty(), "rendering generated no placeholder link");
    }

    #[test]
    fn panel_keeps_expired_link_visible() {
        // T1689: rendering an expired link shows its "Expired"
        // label next to the link but must NOT auto-clear it
        // (clear_expired_link remains explicit opt-in). Expiry at
        // the epoch is expired at any system-now (>= 0), so this is
        // clock-independent. Rendering without clicks must not
        // mutate state at all (existing headless-smoke pattern).
        let ctx = Context::default();
        let mut state = ShareState {
            link: Some("https://example.test/p/proj1".to_string()),
            ..Default::default()
        };
        state.set_expires_at_unix(Some(0));
        assert_eq!(expiry_label(&state, 0), "Expired");
        assert!(state.is_expired(system_now_unix()));
        let before = state.clone();

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_share_panel(ui, &mut state, "proj1");
            });
        });
        assert_eq!(state, before, "panel render must keep the expired link");
        assert_eq!(state.link.as_deref(), Some("https://example.test/p/proj1"));
    }

    #[test]
    fn upload_pending_label_is_some_only_while_pending() {
        // T2363: the pending label mirrors `is_upload_pending`
        // exactly -- idle states label `None`, a live receiver
        // labels `"Uploading…"`, and draining the channel (here via
        // disconnect -> `poll_upload`) returns to `None`.
        let mut state = ShareState::default();
        assert_eq!(state.upload_pending_label(), None, "idle default");

        let (tx, rx) = mpsc::channel::<Result<ShareUploadSuccess, String>>();
        state.upload_rx = Some(rx);
        assert!(state.is_upload_pending());
        assert_eq!(state.upload_pending_label(), Some("Uploading…"));

        drop(tx);
        assert_eq!(state.poll_upload(), None, "disconnected worker yields no link");
        assert!(!state.is_upload_pending());
        assert_eq!(state.upload_pending_label(), None, "drained upload is idle again");
    }

    #[test]
    fn panel_renders_uploading_spinner_without_draining_or_mutating() {
        // T2363 headless smoke: with an upload in flight (receiver
        // installed, sender alive but silent) the panel renders the
        // spinner row without crashing, and rendering neither drains
        // the channel nor mutates logical state -- `poll_upload`
        // remains the only drain (app-side).
        let ctx = Context::default();
        let (tx, rx) = mpsc::channel::<Result<ShareUploadSuccess, String>>();
        let mut state = ShareState {
            upload_rx: Some(rx),
            ..Default::default()
        };
        assert_eq!(state.upload_pending_label(), Some("Uploading…"));

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_share_panel(ui, &mut state, "proj1");
            });
        });

        assert!(state.is_upload_pending(), "render must not drain the upload");
        assert_eq!(state.upload_pending_label(), Some("Uploading…"));
        assert_eq!(state.link, None, "no link appears before the worker reports");
        assert_eq!(state.last_error, None, "render reports no error en route");
        assert!(!state.copied);
        drop(tx);
    }

    // -- expiry preset picker (T1822) ----------------------------------------

    #[test]
    fn expiry_preset_options_pin_exact_values_and_labels() {
        // Exact pinned table (hours): None = field omitted ("Never"
        // leaves the request untouched), then 1h / 24h / 7d (168 h).
        assert_eq!(EXPIRY_PRESET_OPTIONS.len(), 4);
        assert_eq!(EXPIRY_PRESET_OPTIONS[0], (None, "Never"));
        assert_eq!(EXPIRY_PRESET_OPTIONS[1], (Some(1), "1 hour"));
        assert_eq!(EXPIRY_PRESET_OPTIONS[2], (Some(24), "24 hours"));
        assert_eq!(EXPIRY_PRESET_OPTIONS[3], (Some(168), "7 days"));
        // Hours semantics, verified against perform_share_upload's
        // conversion (expires_at_ms_after_hours): each Some(h) is
        // now + h hours in ms, so 168 h really is the "7 days" row.
        for (value, _) in EXPIRY_PRESET_OPTIONS {
            if let Some(hours) = *value {
                assert_eq!(
                    expires_at_ms_after_hours(0, hours),
                    Some(i64::try_from(hours).expect("hours fit i64") * 3_600_000),
                    "{hours}h must convert to {hours} hours of milliseconds"
                );
            }
        }
        assert_eq!(168, 7 * 24, "\"7 days\" is 168 hours");
    }

    #[test]
    fn expiry_preset_label_table_and_custom_fallback() {
        // Listed options label with their table label.
        for (value, label) in EXPIRY_PRESET_OPTIONS {
            assert_eq!(expiry_preset_label(*value), *label, "preset {value:?}");
        }
        assert_eq!(expiry_preset_label(None), "Never");
        assert_eq!(expiry_preset_label(Some(1)), "1 hour");
        assert_eq!(expiry_preset_label(Some(24)), "24 hours");
        assert_eq!(expiry_preset_label(Some(168)), "7 days");
        // Any unmatched value (set programmatically, or a future
        // option) is "Custom" -- a display label only; callers keep
        // the underlying preset value unchanged.
        for custom in [Some(0), Some(2), Some(72), Some(u64::MAX)] {
            assert_eq!(expiry_preset_label(custom), "Custom", "preset {custom:?}");
        }
    }

    #[test]
    fn panel_renders_expiry_preset_picker_without_click_mutating_state() {
        // T1822 headless smoke: rendering the panel (with the
        // "Expires" combo) leaves state unchanged when nothing is
        // clicked -- for the unset default, every listed preset,
        // and an unmatched custom value (which must be kept, not
        // reset to an option). A stored `expires_at_unix` rides
        // along to prove the picker render has no side effects on
        // it (picking an option likewise only sets `expiry_preset`).
        let ctx = Context::default();
        for preset in [None, Some(1), Some(24), Some(168), Some(72)] {
            let mut state = ShareState {
                expiry_preset: preset,
                expires_at_unix: Some(1_700_000_000),
                ..Default::default()
            };
            let before = state.clone();

            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show_share_panel(ui, &mut state, "proj1");
                });
            });
            assert_eq!(
                state, before,
                "preset {preset:?}: render without clicks must not mutate state"
            );
            assert_eq!(state.expiry_preset, preset, "preset {preset:?} kept verbatim");
            assert_eq!(state.expires_at_unix, Some(1_700_000_000));
        }
    }

    #[test]
    fn panel_renders_recent_links_without_mutating_state() {
        // T1077: a non-empty history renders the Recent links rows
        // (truncated link + role + date, Copy per entry, Clear
        // history); with no clicks the state is untouched.
        let ctx = Context::default();
        let mut state = ShareState::default();
        state.generate("proj1");
        state.record_history(
            "https://example.test/p/old-project-with-a-long-link",
            "old",
            ShareRole::Editor,
            1_700_000_000,
        );
        assert_eq!(state.history().len(), 2);
        let before = state.clone();

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_share_panel(ui, &mut state, "proj1");
            });
        });
        assert_eq!(state, before, "rendering history without clicks must not mutate");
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

        // T1988: no placeholder Generate button is rendered any
        // more (an empty id only shows the "No project selected"
        // hint, see `can_generate_link`); rendering must not store
        // the bare base URL or otherwise mutate state.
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

    // -- cloud upload (T1130, design SHARE-CLOUD-DESIGN P0) -------------------

    fn temp_upload_file(name: &str, bytes: &[u8]) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        // The leaf `name` comes last so the extension stays the
        // final extension (the worker derives filename MIME from it).
        let path = std::env::temp_dir().join(format!(
            "openreel-share-test-{}-{nanos}-{name}",
            std::process::id()
        ));
        std::fs::write(&path, bytes).expect("write temp upload file");
        path
    }

    /// One-shot loopback test server: accepts one connection, reads
    /// the request head + `Content-Length` body, reports
    /// `(head, body)` on the returned channel, then replies with the
    /// canned raw `response`. Returns `(port, join_handle, observed_rx)`.
    fn spawn_loopback_server(
        response: Vec<u8>,
    ) -> (u16, std::thread::JoinHandle<()>, mpsc::Receiver<(String, Vec<u8>)>) {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
        let port = listener.local_addr().expect("loopback addr").port();
        let (obs_tx, obs_rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept one upload");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("server read timeout");
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .expect("server write timeout");
            let mut raw: Vec<u8> = Vec::new();
            let mut buf = [0u8; 4096];
            let header_end = loop {
                if let Some(pos) = find_header_end(&raw) {
                    break pos;
                }
                let n = stream.read(&mut buf).expect("server reads head");
                assert!(n > 0, "client closed before sending head");
                raw.extend_from_slice(&buf[..n]);
            };
            let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
            let content_length: usize = response_header_value(&head, "content-length")
                .expect("client sends content-length")
                .parse()
                .expect("content-length parses");
            let mut body = raw[header_end + 4..].to_vec();
            while body.len() < content_length {
                let want = (content_length - body.len()).min(buf.len());
                let n = stream.read(&mut buf[..want]).expect("server reads body");
                assert!(n > 0, "client closed mid-body");
                body.extend_from_slice(&buf[..n]);
            }
            body.truncate(content_length);
            let _ = obs_tx.send((head, body));
            stream.write_all(&response).expect("server writes response");
            let _ = stream.flush();
        });
        (port, handle, obs_rx)
    }

    /// Full loopback round-trip through [`spawn_share_upload`]:
    /// returns the worker result plus the observed request head/body.
    fn loopback_exchange<F>(
        make_req: F,
        response: Vec<u8>,
    ) -> (Result<ShareUploadSuccess, String>, String, Vec<u8>)
    where
        F: FnOnce(u16) -> ShareUploadRequest,
    {
        let (port, server, obs_rx) = spawn_loopback_server(response);
        let (rx, handle) = spawn_share_upload(make_req(port));
        let result = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("upload worker result within timeout");
        handle.join().expect("upload worker thread panicked");
        let (head, body) = obs_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("server observed the request");
        server.join().expect("loopback server thread panicked");
        (result, head, body)
    }

    fn boundary_from_head(head: &str) -> String {
        head.lines()
            .find_map(|line| line.split("boundary=").nth(1))
            .expect("head carries a boundary")
            .trim()
            .to_string()
    }

    #[test]
    fn multipart_body_exact_bytes_for_fixed_boundary() {
        let body = build_multipart_upload_body(b"abc", "video.mp4", "BOUNDARY");
        let expected: &[u8] = b"--BOUNDARY\r\nContent-Disposition: form-data; name=\"file\"; filename=\"video.mp4\"\r\nContent-Type: video/mp4\r\n\r\nabc\r\n--BOUNDARY--\r\n";
        assert_eq!(body, expected);
    }

    #[test]
    fn multipart_body_preserves_binary_bytes_and_infers_mime() {
        // Binary payload (NUL/0xFF/CR/LF) passes through verbatim
        // between the blank line and the closing boundary CRLF.
        let payload: &[u8] = &[0, 255, 10, 13, b'A'];
        let body = build_multipart_upload_body(payload, "clip.bin", "B");
        let prefix: &[u8] = b"--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"clip.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n";
        let suffix: &[u8] = b"\r\n--B--\r\n";
        assert!(body.starts_with(prefix), "prefix: {:?}", body);
        assert!(body.ends_with(suffix), "suffix: {:?}", body);
        assert_eq!(
            &body[prefix.len()..body.len() - suffix.len()],
            payload,
            "file bytes must be verbatim"
        );

        // MIME inference mirrors the server map (shared-file.ts):
        // extension match is case-insensitive, unknown -> octet-stream.
        for (name, mime) in [
            ("movie.MP4", "video/mp4"),
            ("clip.webm", "video/webm"),
            ("a.mov", "video/quicktime"),
            ("a.mp3", "audio/mpeg"),
            ("a.m4a", "audio/mp4"),
            ("a.wav", "audio/wav"),
            ("a.ogg", "audio/ogg"),
            ("a.jpg", "image/jpeg"),
            ("a.jpeg", "image/jpeg"),
            ("a.png", "image/png"),
            ("a.webp", "image/webp"),
            ("a.bin", "application/octet-stream"),
            ("noext", "application/octet-stream"),
            ("archive.tar.gz", "application/octet-stream"),
        ] {
            let text =
                String::from_utf8_lossy(&build_multipart_upload_body(b"x", name, "B"))
                    .into_owned();
            assert!(
                text.contains(&format!("Content-Type: {mime}\r\n")),
                "{name} must map to {mime}: {text:?}"
            );
        }
    }

    #[test]
    fn multipart_body_sanitizes_filename_and_adds_expiry_part() {
        // Leaf only, quote/CR/LF neutralized so the header cannot break.
        let text = String::from_utf8_lossy(&build_multipart_upload_body(
            b"x",
            "dir\\evil\"name\r\n.mp4",
            "B",
        ))
        .into_owned();
        assert!(
            text.contains("filename=\"evil_name__.mp4\""),
            "sanitized filename: {text:?}"
        );
        let text = String::from_utf8_lossy(&build_multipart_upload_body(b"x", "  ", "B"))
            .into_owned();
        assert!(text.contains("filename=\"file.bin\""), "fallback name: {text:?}");

        // With-expiry exact bytes: expiresAt (ms) part after file.
        let body = build_multipart_upload_body_with_expiry(
            b"abc",
            "video.mp4",
            "BOUNDARY",
            Some(1_700_000_000_000),
        );
        let expected: &[u8] = b"--BOUNDARY\r\nContent-Disposition: form-data; name=\"file\"; filename=\"video.mp4\"\r\nContent-Type: video/mp4\r\n\r\nabc\r\n--BOUNDARY\r\nContent-Disposition: form-data; name=\"expiresAt\"\r\n\r\n1700000000000\r\n--BOUNDARY--\r\n";
        assert_eq!(body, expected);
        // None is byte-identical to the three-argument builder.
        assert_eq!(
            build_multipart_upload_body_with_expiry(b"abc", "video.mp4", "BOUNDARY", None),
            build_multipart_upload_body(b"abc", "video.mp4", "BOUNDARY")
        );
    }

    #[test]
    fn parse_share_upload_response_success_id_and_url_shapes() {
        // Design §5.1 shapes: 201 {shareId, shareUrl, expiresAt} --
        // shareUrl wins over shareId (documented priority).
        assert_eq!(
            parse_share_upload_response(
                201,
                r#"{"shareId":"uuid-1","shareUrl":"https://openreel-3pq.pages.dev/#/share/uuid-1","expiresAt":1700000000000}"#
            ),
            Ok("https://openreel-3pq.pages.dev/#/share/uuid-1".to_string())
        );
        // shareId-only shape yields the bare id (documented).
        assert_eq!(
            parse_share_upload_response(201, r#"{"shareId":"uuid-2","expiresAt":1}"#),
            Ok("uuid-2".to_string())
        );
        // Documented generic fallbacks url/id.
        assert_eq!(
            parse_share_upload_response(200, r#"{"url":"https://x.test/s/1"}"#),
            Ok("https://x.test/s/1".to_string())
        );
        assert_eq!(
            parse_share_upload_response(200, r#"{"id":"abc-3"}"#),
            Ok("abc-3".to_string())
        );
        // Empty shareUrl is skipped for the next usable field.
        assert_eq!(
            parse_share_upload_response(200, r#"{"shareUrl":"","shareId":"uuid-9"}"#),
            Ok("uuid-9".to_string())
        );
        // ShareUrl beats the generic url fallback too.
        assert_eq!(
            parse_share_upload_response(
                200,
                r#"{"url":"https://wrong.test/","shareUrl":"https://right.test/#/share/u"}"#
            ),
            Ok("https://right.test/#/share/u".to_string())
        );
        // JSON escapes are decoded (\/, \", \uXXXX).
        assert_eq!(
            parse_share_upload_response(
                200,
                r#"{"shareUrl":"https:\/\/example.test\/a\"b"}"#
            ),
            Ok("https://example.test/a\"b".to_string())
        );
        assert_eq!(
            parse_share_upload_response(200, r#"{"shareId":"caf\u00e9"}"#),
            Ok("café".to_string())
        );
    }

    #[test]
    fn parse_share_upload_response_with_expiry_carries_server_expires_at() {
        // T1756 core: numeric expiresAt (ms) -> expires_at_unix (s);
        // the URL-only shim above keeps returning the bare URL.
        assert_eq!(
            parse_share_upload_response_with_expiry(
                201,
                r#"{"shareId":"uuid-1","shareUrl":"https://x.test/#/share/uuid-1","expiresAt":1700000000000}"#
            ),
            Ok(ShareUploadSuccess {
                url: "https://x.test/#/share/uuid-1".to_string(),
                expires_at_unix: Some(1_700_000_000),
            })
        );
        // Sub-second remainder floors (Euclidean) to whole seconds.
        assert_eq!(
            parse_share_upload_response_with_expiry(
                201,
                r#"{"shareId":"u","expiresAt":1700000000999}"#
            )
            .map(|s| s.expires_at_unix),
            Ok(Some(1_700_000_000))
        );
        // Quoted integer string is accepted at face value.
        assert_eq!(
            parse_share_upload_response_with_expiry(
                201,
                r#"{"shareId":"u","expiresAt":"1700000000000"}"#
            )
            .map(|s| s.expires_at_unix),
            Ok(Some(1_700_000_000))
        );
        // Absent / non-integer / fractional expiresAt: the link still
        // succeeds with no known expiry (pre-T1756 behaviour).
        for body in [
            r#"{"shareId":"u"}"#,
            r#"{"shareId":"u","expiresAt":null}"#,
            r#"{"shareId":"u","expiresAt":1700000000000.5}"#,
            r#"{"shareId":"u","expiresAt":"soon"}"#,
        ] {
            assert_eq!(
                parse_share_upload_response_with_expiry(201, body),
                Ok(ShareUploadSuccess {
                    url: "u".to_string(),
                    expires_at_unix: None,
                }),
                "body={body:?}"
            );
        }
        // Error taxonomy is shared with the URL-only form.
        assert_eq!(
            parse_share_upload_response_with_expiry(410, r#"{"expiresAt":1}"#),
            Err(SHARE_EXPIRED_MESSAGE.to_string())
        );
        assert_eq!(
            expires_at_unix_from_ms(Some(-1)),
            Some(-1),
            "negative ms floors to the previous whole second"
        );
        assert_eq!(expires_at_unix_from_ms(None), None);
    }

    #[test]
    fn expiry_hours_from_expires_at_unix_maps_and_clamps() {
        // T1756 preset wiring helper (mirrors app.rs): None stays
        // omitted, future spans floor to whole hours, past clamps to
        // Some(0), and the i64 extremes saturate instead of overflowing.
        assert_eq!(expiry_hours_from_expires_at_unix(None, 1_000), None);
        assert_eq!(
            expiry_hours_from_expires_at_unix(Some(1_000 + 7_300), 1_000),
            Some(2)
        );
        assert_eq!(expiry_hours_from_expires_at_unix(Some(999), 1_000), Some(0));
        assert_eq!(expiry_hours_from_expires_at_unix(Some(1_000), 1_000), Some(0));
        assert!(expiry_hours_from_expires_at_unix(Some(i64::MAX), i64::MIN).is_some());
        assert_eq!(
            expiry_hours_from_expires_at_unix(Some(i64::MIN), i64::MAX),
            Some(0)
        );
    }

    #[test]
    fn parse_share_upload_response_error_taxonomy() {
        // 410 -> expired (web exact), whatever the body, checked first.
        for body in [
            r#"{"error":"Share link has expired"}"#,
            "<html>gone</html>",
            "",
        ] {
            assert_eq!(
                parse_share_upload_response(410, body),
                Err(SHARE_EXPIRED_MESSAGE.to_string()),
                "410 body={body:?}"
            );
        }
        // 400 invalid_expiry (design §3.1) -> human taxonomy message.
        assert_eq!(
            parse_share_upload_response(400, r#"{"error":"invalid_expiry"}"#),
            Err(SHARE_INVALID_EXPIRY_MESSAGE.to_string())
        );
        assert!(SHARE_INVALID_EXPIRY_MESSAGE.contains("invalid_expiry"));
        // 400 with the server's allowlisted {error} -> verbatim (§6).
        assert_eq!(
            parse_share_upload_response(400, r#"{"error":"No file provided"}"#),
            Err("No file provided".to_string())
        );
        // 400 without a usable {error} -> unavailable (no raw text).
        for body in ["plain bad request", r#"{"detail":"nope"}"#, ""] {
            assert_eq!(
                parse_share_upload_response(400, body),
                Err(SHARE_UNAVAILABLE_MESSAGE.to_string()),
                "400 body={body:?}"
            );
        }
        // HTML fallback (SPA index) -> unavailable, any status
        // (200 included: a static host answering the upload POST).
        for (status, body) in [
            (200, "<!DOCTYPE html><html><body>app</body></html>"),
            (404, "<html>not found</html>"),
            (500, "  <html>oops</html>"),
            (400, "<html>bad</html>"),
        ] {
            assert_eq!(
                parse_share_upload_response(status, body),
                Err(SHARE_UNAVAILABLE_MESSAGE.to_string()),
                "html status={status} body={body:?}"
            );
        }
        // 2xx with an {error} body -> unavailable (web parity).
        assert_eq!(
            parse_share_upload_response(200, r#"{"error":"weird"}"#),
            Err(SHARE_UNAVAILABLE_MESSAGE.to_string())
        );
        // Other non-2xx -> unavailable, even with a JSON {error}
        // (POST has no GET-style JSON-404 "not found" branch here).
        for (status, body) in [
            (404, r#"{"error":"Share not found"}"#),
            (500, r#"{"error":"Failed to upload file for sharing"}"#),
            (401, r#"{"error":"unauthorized"}"#),
        ] {
            assert_eq!(
                parse_share_upload_response(status, body),
                Err(SHARE_UNAVAILABLE_MESSAGE.to_string()),
                "status={status} body={body:?}"
            );
        }
        // Unparseable / fieldless 2xx -> unavailable.
        for body in ["hello", "", "{}", r#"{"expiresAt":123}"#, "[]"] {
            assert_eq!(
                parse_share_upload_response(200, body),
                Err(SHARE_UNAVAILABLE_MESSAGE.to_string()),
                "2xx body={body:?}"
            );
        }
    }

    #[test]
    fn share_upload_base_parsing_and_expiry_conversion() {
        let parsed = parse_share_upload_base("http://127.0.0.1:8787").expect("loopback base");
        assert_eq!(parsed.host, "127.0.0.1");
        assert_eq!(parsed.port, 8787);
        assert_eq!(parsed.path, "/shares");

        let parsed =
            parse_share_upload_base("http://example.test/prefix/").expect("prefix base");
        assert_eq!(parsed.port, 80, "default http port");
        assert_eq!(parsed.path, "/prefix/shares");

        let parsed = parse_share_upload_base("http://[::1]:9000/x").expect("ipv6 base");
        assert_eq!(parsed.host, "::1");
        assert_eq!(parsed.port, 9000);
        assert_eq!(parsed.path, "/x/shares");

        // Query/fragment on the base cannot enter the upload path.
        let parsed =
            parse_share_upload_base("http://example.test?x=1#frag").expect("query base");
        assert_eq!(parsed.path, "/shares");

        assert_eq!(
            parse_share_upload_base("https://example.test"),
            Err(SHARE_HTTPS_REQUIRES_TLS_MESSAGE.to_string())
        );
        assert_eq!(
            parse_share_upload_base("HTTPS://example.test"),
            Err(SHARE_HTTPS_REQUIRES_TLS_MESSAGE.to_string())
        );
        for bad in [
            "ftp://example.test",
            "localhost:8787",
            "example.test",
            "http://user@example.test",
            "http://example.test:bad",
            "http://example.test:99999",
            "http://",
            "",
        ] {
            assert!(
                parse_share_upload_base(bad).is_err(),
                "must reject {bad:?}: {:?}",
                parse_share_upload_base(bad).map(|p| p.path)
            );
        }

        // expires_hours -> expiresAt ms conversion (design §3.1).
        assert_eq!(expires_at_ms_after_hours(1_000, 2), Some(1_000 + 7_200_000));
        assert_eq!(expires_at_ms_after_hours(-5_000, 0), Some(-5_000));
        assert_eq!(expires_at_ms_after_hours(0, u64::MAX), None, "overflow -> None");
    }

    #[test]
    fn spawn_share_upload_posts_to_loopback_and_parses_201() {
        let file_bytes: &[u8] = b"fake-video-bytes\x00\xff";
        let path = temp_upload_file("clip.mp4", file_bytes);
        let json = r#"{"shareId":"uuid-loop","shareUrl":"https://example.test/#/share/uuid-loop","expiresAt":1700000000000}"#;
        let response = format!(
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
            json.len()
        )
        .into_bytes();
        let req_path = path.clone();
        let (result, head, body) = loopback_exchange(
            move |port| ShareUploadRequest {
                base_url: format!("http://127.0.0.1:{port}"),
                file_path: req_path,
                expires_hours: None,
            },
            response,
        );
        // T1756: the server's expiresAt (1700000000000 ms) rides along
        // as Unix seconds instead of being dropped.
        assert_eq!(
            result,
            Ok(ShareUploadSuccess {
                url: "https://example.test/#/share/uuid-loop".to_string(),
                expires_at_unix: Some(1_700_000_000),
            })
        );
        assert!(
            head.starts_with("POST /shares HTTP/1.1\r\n"),
            "request line: {head:?}"
        );
        // `head` stops before the `\r\n\r\n` terminator (see
        // `spawn_loopback_server`), and `Connection: close` is the last
        // header, so its trailing CRLF is the terminator's first half
        // and is not in `head` -- match without it.
        assert!(head.contains("\r\nConnection: close"), "head: {head:?}");
        let declared: usize = response_header_value(&head, "content-length")
            .expect("content-length present")
            .parse()
            .expect("content-length parses");
        assert_eq!(declared, body.len(), "declared length must match sent body");
        // Exact body reconstruction from the observed boundary.
        let boundary = boundary_from_head(&head);
        let expected_name = path
            .file_name()
            .expect("temp file name")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            body,
            build_multipart_upload_body(file_bytes, &expected_name, &boundary),
            "posted body must be the pure builder output for its boundary"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn spawn_share_upload_joins_path_prefix_and_sends_expiry() {
        let path = temp_upload_file("clip.webm", b"webm-bytes");
        let json = r#"{"shareId":"uuid-2","expiresAt":123}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{json}",
            json.len()
        )
        .into_bytes();
        let before_ms = current_unix_ms().expect("clock");
        let req_path = path.clone();
        let (result, head, body) = loopback_exchange(
            move |port| ShareUploadRequest {
                base_url: format!("http://127.0.0.1:{port}/prefix/"),
                file_path: req_path,
                expires_hours: Some(2),
            },
            response,
        );
        let after_ms = current_unix_ms().expect("clock");
        // shareId-only shape; expiresAt 123 ms floors to 0 s (T1756).
        assert_eq!(
            result,
            Ok(ShareUploadSuccess {
                url: "uuid-2".to_string(),
                expires_at_unix: Some(0),
            }),
            "shareId-only shape"
        );
        assert!(
            head.starts_with("POST /prefix/shares HTTP/1.1\r\n"),
            "prefix-joined path: {head:?}"
        );
        let text = String::from_utf8_lossy(&body).into_owned();
        let file_at = text.find("name=\"file\"").expect("file part first");
        let marker = "name=\"expiresAt\"\r\n\r\n";
        let expiry_at = text.find(marker).expect("expiresAt part present");
        assert!(file_at < expiry_at, "file part precedes expiresAt");
        let rest = &text[expiry_at + marker.len()..];
        let sent_ms: i64 = rest[..rest.find("\r\n").expect("expiry CRLF")]
            .parse()
            .expect("expiresAt is ms epoch");
        let expected_min = before_ms + 2 * 3_600_000;
        let expected_max = after_ms + 2 * 3_600_000;
        assert!(
            (expected_min..=expected_max).contains(&sent_ms),
            "expiresAt {sent_ms} must be now+2h within [{expected_min}, {expected_max}]"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn spawn_share_upload_rejects_chunked_response() {
        let path = temp_upload_file("chunk.mp4", b"data");
        let response: Vec<u8> =
            b"HTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n"
                .to_vec();
        let req_path = path.clone();
        let (result, head, _body) = loopback_exchange(
            move |port| ShareUploadRequest {
                base_url: format!("http://127.0.0.1:{port}"),
                file_path: req_path,
                expires_hours: None,
            },
            response,
        );
        assert!(
            head.starts_with("POST /shares"),
            "request still posted: {head:?}"
        );
        match result {
            Err(msg) => assert!(msg.contains("chunked"), "chunked error: {msg}"),
            Ok(success) => {
                panic!("chunked response must be an error, got Ok({})", success.url)
            }
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn spawn_share_upload_rejects_https_without_network() {
        // No listener anywhere: the https error must arrive purely
        // from base parsing, before any dial/file access.
        let (rx, handle) = spawn_share_upload(ShareUploadRequest {
            base_url: "https://127.0.0.1:1".to_string(),
            file_path: PathBuf::from("does-not-need-to-exist.mp4"),
            expires_hours: None,
        });
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("https rejection within timeout");
        handle.join().expect("worker thread panicked");
        assert_eq!(result, Err(SHARE_HTTPS_REQUIRES_TLS_MESSAGE.to_string()));
        assert_eq!(
            SHARE_HTTPS_REQUIRES_TLS_MESSAGE,
            "https share upload requires TLS backend"
        );
    }

    #[test]
    fn spawn_share_upload_missing_file_errors_via_channel() {
        let missing = std::env::temp_dir().join(format!(
            "openreel-share-test-missing-{}-{}.mp4",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let (rx, handle) = spawn_share_upload(ShareUploadRequest {
            base_url: "http://127.0.0.1:1".to_string(),
            file_path: missing.clone(),
            expires_hours: None,
        });
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("missing-file error within timeout");
        handle.join().expect("worker thread panicked");
        match result {
            Err(msg) => assert!(
                msg.starts_with("failed to read upload file"),
                "missing file error: {msg}"
            ),
            Ok(success) => {
                panic!("missing file must error, got Ok({})", success.url)
            }
        }
    }

    #[test]
    fn share_connect_addr_resolves_ip_literals_to_first_addr() {
        // IP literals resolve without DNS, so these are deterministic
        // on every platform (no unroutable-IP timeout test: the 30 s
        // dial bound is exercised only via its const + the refused
        // loopback path below, never by waiting out the timeout).
        assert_eq!(
            share_connect_addr("127.0.0.1", 8787),
            Some("127.0.0.1:8787".parse().expect("v4 literal"))
        );
        assert_eq!(
            share_connect_addr("::1", 80),
            Some("[::1]:80".parse().expect("v6 literal"))
        );
        // §8 P2-1 budgets: connect 30 s, per-op read/write 30 s.
        assert_eq!(SHARE_CONNECT_TIMEOUT, Duration::from_secs(30));
        assert_eq!(SHARE_IO_TIMEOUT, Duration::from_secs(30));
    }

    #[test]
    fn spawn_share_upload_refused_connect_maps_to_unavailable() {
        // Port 1 on loopback refuses immediately: the bounded dial
        // fails fast and must surface the same sanitized taxonomy
        // message as any other transport failure (design §6), with
        // no raw io text leaked.
        let path = temp_upload_file("refused.mp4", b"data");
        let (rx, handle) = spawn_share_upload(ShareUploadRequest {
            base_url: "http://127.0.0.1:1".to_string(),
            file_path: path.clone(),
            expires_hours: None,
        });
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("refused-connect error within timeout");
        handle.join().expect("worker thread panicked");
        assert_eq!(result, Err(SHARE_UNAVAILABLE_MESSAGE.to_string()));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn store_server_link_bypasses_role_funnel() {
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        state.set_expires_at_unix(Some(42));
        state.copied = true;
        state.last_error = Some("old error".to_string());
        state.link = Some("https://old.test/p/x".to_string());
        state.generated_for_project_id = Some("proj1".to_string());

        // Server URL stored verbatim: Editor must NOT add ?role=editor
        // (it would land before the # fragment and be lost, §5.2).
        state.store_server_link("https://host.test/#/share/uuid-1");
        assert_eq!(
            state.link.as_deref(),
            Some("https://host.test/#/share/uuid-1")
        );
        assert!(!state.link.as_deref().unwrap_or("").contains("role="));
        assert_eq!(state.generated_for_project_id, None, "provenance None");
        assert!(!state.copied);
        assert_eq!(state.last_error, None);
        assert_eq!(state.role, ShareRole::Editor, "role selection untouched");
        assert_eq!(state.expires_at_unix, Some(42), "expiry untouched");

        // Design-shaped variant: provenance + adopted server expiry.
        state.store_server_link_for(
            "https://host.test/#/share/uuid-2",
            "proj-9",
            Some(1_700_000_000),
        );
        assert_eq!(
            state.link.as_deref(),
            Some("https://host.test/#/share/uuid-2")
        );
        assert_eq!(state.generated_for_project_id.as_deref(), Some("proj-9"));
        assert_eq!(state.expires_at_unix, Some(1_700_000_000));
    }

    #[test]
    fn generate_async_and_poll_upload_against_loopback() {
        let path = temp_upload_file("state-clip.mp4", b"state-bytes");
        let json = r#"{"shareId":"uuid-state","shareUrl":"https://example.test/#/share/uuid-state","expiresAt":1700000000000}"#;
        let response = format!(
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
            json.len()
        )
        .into_bytes();
        let (port, server, obs_rx) = spawn_loopback_server(response);

        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        let req = ShareUploadRequest {
            base_url: format!("http://127.0.0.1:{port}"),
            file_path: path.clone(),
            expires_hours: None,
        };
        assert!(state.generate_async(req.clone()), "first start spawns");
        assert!(state.is_upload_pending());
        assert!(
            !state.generate_async(req),
            "second start while pending must refuse"
        );
        // Pre-upload (T1756 bug symptom): no expiry adopted yet.
        assert_eq!(state.expiry_label(1_700_000_000 - 90_000), "No expiry");

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut got = None;
        while std::time::Instant::now() < deadline {
            if let Some(url) = state.poll_upload() {
                got = Some(url);
                break;
            }
            assert!(state.last_error.is_none(), "no error expected en route");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(got, Some("https://example.test/#/share/uuid-state".to_string()));
        // Stored via the bypass: exact server URL, no role parameter,
        // provenance None (prompt channel shape), upload drained.
        assert_eq!(
            state.link.as_deref(),
            Some("https://example.test/#/share/uuid-state")
        );
        assert!(!state.link.as_deref().unwrap_or("").contains("role="));
        assert_eq!(state.generated_for_project_id, None);
        assert!(!state.copied);
        assert_eq!(state.last_error, None);
        assert!(!state.is_upload_pending());
        // T1756 integration: the response's expiresAt (1700000000000 ms)
        // is adopted as Unix seconds, so the T1689 label shows the real
        // remaining lifetime instead of "No expiry" for this 24 h link.
        assert_eq!(state.expires_at_unix, Some(1_700_000_000));
        assert_eq!(
            state.expiry_label(1_700_000_000 - 90_000),
            "Expires in 1d 1h"
        );
        assert_eq!(state.expiry_label(1_700_000_000), "Expired");

        let (head, body) = obs_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("server observed request");
        assert!(head.starts_with("POST /shares HTTP/1.1\r\n"), "{head:?}");
        // Preset/expiry both unset (None default): no expiresAt part
        // is sent, exactly as before T1756.
        assert!(
            !String::from_utf8_lossy(&body).contains("name=\"expiresAt\""),
            "None-expires upload must omit the expiresAt part"
        );
        server.join().expect("loopback server thread panicked");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn poll_upload_adopts_server_expiry_with_recorded_provenance() {
        // T1756: with a project provenance already recorded, the poll
        // success path goes through store_server_link_for: provenance
        // preserved, server expiry adopted verbatim (overwriting any
        // locally picked expiry), role funnel still bypassed.
        let mut state = ShareState::default();
        state.set_role(ShareRole::Editor);
        state.set_expires_at_unix(Some(42));
        state.generated_for_project_id = Some("proj-9".to_string());
        state.copied = true;
        let (tx, rx) = mpsc::channel();
        state.upload_rx = Some(rx);
        tx.send(Ok(ShareUploadSuccess {
            url: "https://host.test/#/share/uuid-5".to_string(),
            expires_at_unix: Some(1_700_000_000),
        }))
        .expect("send success");
        assert_eq!(
            state.poll_upload(),
            Some("https://host.test/#/share/uuid-5".to_string())
        );
        assert_eq!(
            state.link.as_deref(),
            Some("https://host.test/#/share/uuid-5")
        );
        assert!(!state.link.as_deref().unwrap_or("").contains("role="));
        assert_eq!(state.generated_for_project_id.as_deref(), Some("proj-9"));
        assert_eq!(state.expires_at_unix, Some(1_700_000_000));
        assert!(!state.copied);
        assert_eq!(state.last_error, None);
        assert!(!state.is_upload_pending());
    }

    #[test]
    fn generate_async_sends_expiry_preset_and_poll_adopts_server_expiry() {
        // T1756 preset wiring: expiry_preset (hours) fills an unset
        // request expires_hours, so the worker sends expiresAt; the
        // response's own expiresAt is then adopted by poll_upload.
        let path = temp_upload_file("preset-clip.mp4", b"preset-bytes");
        let json = r#"{"shareId":"uuid-preset","expiresAt":1700000000000}"#;
        let response = format!(
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
            json.len()
        )
        .into_bytes();
        let (port, server, obs_rx) = spawn_loopback_server(response);

        let mut state = ShareState {
            expiry_preset: Some(2),
            ..Default::default()
        };
        let before_ms = current_unix_ms().expect("clock");
        assert!(state.generate_async(ShareUploadRequest {
            base_url: format!("http://127.0.0.1:{port}"),
            file_path: path.clone(),
            expires_hours: None,
        }));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut got = None;
        while std::time::Instant::now() < deadline {
            if let Some(url) = state.poll_upload() {
                got = Some(url);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let after_ms = current_unix_ms().expect("clock");
        assert_eq!(got, Some("uuid-preset".to_string()));
        assert_eq!(state.expires_at_unix, Some(1_700_000_000));
        assert_eq!(
            state.expiry_label(1_700_000_000 - 90_000),
            "Expires in 1d 1h"
        );

        let (_head, body) = obs_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("server observed request");
        let text = String::from_utf8_lossy(&body).into_owned();
        let marker = "name=\"expiresAt\"\r\n\r\n";
        let expiry_at = text
            .find(marker)
            .expect("preset must put an expiresAt part on the wire");
        let rest = &text[expiry_at + marker.len()..];
        let sent_ms: i64 = rest[..rest.find("\r\n").expect("expiry CRLF")]
            .parse()
            .expect("expiresAt is ms epoch");
        assert!(
            (before_ms + 2 * 3_600_000..=after_ms + 2 * 3_600_000).contains(&sent_ms),
            "preset 2h: expiresAt {sent_ms} must be now+2h"
        );
        server.join().expect("loopback server thread panicked");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn poll_upload_surfaces_https_error_into_last_error() {
        let mut state = ShareState {
            link: Some("https://old.test/p/keep".to_string()),
            ..Default::default()
        };
        assert!(state.generate_async(ShareUploadRequest {
            base_url: "https://example.test".to_string(),
            file_path: PathBuf::from("never-read.mp4"),
            expires_hours: None,
        }));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while state.last_error.is_none() && std::time::Instant::now() < deadline {
            assert_eq!(state.poll_upload(), None, "error path returns None");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            state.last_error,
            Some(SHARE_HTTPS_REQUIRES_TLS_MESSAGE.to_string())
        );
        assert!(!state.is_upload_pending());
        assert_eq!(
            state.link.as_deref(),
            Some("https://old.test/p/keep"),
            "a non-expired upload error keeps the existing link"
        );
    }

    #[test]
    fn poll_upload_expired_clears_link_generic_error_keeps_it() {
        let mut state = ShareState::default();
        state.generate("proj1");
        state.copied = true;
        let (tx, rx) = mpsc::channel();
        tx.send(Err(SHARE_EXPIRED_MESSAGE.to_string())).expect("send");
        state.upload_rx = Some(rx);
        assert_eq!(state.poll_upload(), None);
        assert_eq!(state.link, None, "410/expired clears the stored link");
        assert!(!state.copied);
        assert_eq!(state.generated_for_project_id, None);
        assert_eq!(state.last_error, Some(SHARE_EXPIRED_MESSAGE.to_string()));
        assert!(!state.is_upload_pending());

        state.generate("proj2");
        let kept = state.link.clone();
        let (tx, rx) = mpsc::channel();
        tx.send(Err(SHARE_UNAVAILABLE_MESSAGE.to_string()))
            .expect("send");
        state.upload_rx = Some(rx);
        assert_eq!(state.poll_upload(), None);
        assert_eq!(state.link, kept, "generic error keeps the existing link");
        assert_eq!(
            state.last_error,
            Some(SHARE_UNAVAILABLE_MESSAGE.to_string())
        );
    }

    #[test]
    fn poll_upload_without_upload_is_none_and_reset_clears_upload_state() {
        let mut state = ShareState::default();
        assert_eq!(state.poll_upload(), None);
        assert_eq!(state, ShareState::default(), "idle poll mutates nothing");

        assert!(state.generate_async(ShareUploadRequest {
            base_url: "https://example.test".to_string(),
            file_path: PathBuf::from("never-read.mp4"),
            expires_hours: None,
        }));
        assert!(state.is_upload_pending());
        state.last_error = Some("stale".to_string());
        state.reset();
        assert!(!state.is_upload_pending());
        assert_eq!(state.last_error, None);
        assert_eq!(state, ShareState::default());
    }

    #[test]
    fn clone_and_equality_ignore_the_upload_receiver() {
        // Manual Clone/PartialEq (T1130): the receiver cannot be
        // cloned or compared, so a clone starts idle and compares
        // equal on logical state.
        let mut state = ShareState::default();
        assert!(state.upload_rx.is_none());
        assert_eq!(state.last_error, None);
        assert!(!state.is_upload_pending());

        state.expiry_preset = Some(5);
        let (tx, rx) = mpsc::channel::<Result<ShareUploadSuccess, String>>();
        state.upload_rx = Some(rx);
        let cloned = state.clone();
        assert_eq!(cloned.expiry_preset, Some(5), "clone carries the preset");
        assert!(cloned.upload_rx.is_none(), "a clone starts with no upload");
        assert_eq!(cloned, state, "equality ignores the receiver");
        drop(tx);
    }
}
