//! Share panel (T564): generate a share link for the current project
//! and copy it to the clipboard.
//!
//! [`build_share_link`] is a pure function joining a base URL and a
//! project id into `{base}/p/{id}`, percent-encoding the id as a single
//! URL path segment (see [`sanitize_project_id`]). The panel's Generate
//! button calls an *injected* link-builder closure; the default,
//! [`default_share_link`], only builds the local placeholder
//! `https://app.openreel.video/p/{id}`.
//!
//! TODO(cloud sharing): the placeholder link points nowhere -- no
//! project is uploaded and nothing is registered server-side. When
//! cloud sharing lands, inject a closure that uploads/registers the
//! project (with whatever base URL and credentials it needs) and
//! returns the server-issued URL; the panel and [`ShareState`] stay
//! unchanged. Until then, treat the generated link as a UI placeholder.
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
//! automatically when the rendered `project_id` changes (and Generate
//! is disabled when the id sanitizes to empty); only a link assigned
//! to [`ShareState::link`] by hand needs a manual [`ShareState::reset`]
//! on a project change:
//!
//! ```ignore
//! // with the default placeholder link builder:
//! share::show_share_panel(ui, &mut self.share, &self.project_id);
//! // with a custom (e.g. future cloud) builder:
//! share::show_share_panel_with(ui, &mut self.share, &self.project_id,
//!                              &|id| build_share_link("https://example.test", id));
//! ```

use egui::{Button, Context, TextEdit, Ui, Window};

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

/// Panel label for `state`'s expiry at `now_unix` (T784): `"Never
/// expires"` when unset, `"Expired"` when [`is_expired_link`] holds,
/// otherwise `"Expires YYYY-MM-DD"` via [`format_unix_date`].
pub fn expiry_label(state: &ShareState, now_unix: i64) -> String {
    match state.expires_at_unix {
        None => "Never expires".to_string(),
        Some(expires_at) if now_unix >= expires_at => "Expired".to_string(),
        Some(expires_at) => format!("Expires {}", format_unix_date(expires_at)),
    }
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

// ---------------------------------------------------------------------------
// Panel state + UI
// ---------------------------------------------------------------------------

/// State for the share panel: the last generated link, if any, whether
/// it has been copied to the clipboard since, the project id it was
/// generated for, its access [`role`](Self::role), its optional
/// expiry ([`expires_at_unix`](Self::expires_at_unix), T784), and its
/// recent-links history ([`history`](Self::history), T1077).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
}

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

    /// Expiry label for the panel; see [`expiry_label`].
    pub fn expiry_label(&self, now_unix: i64) -> String {
        expiry_label(self, now_unix)
    }

    /// Generate a link with the default local placeholder builder
    /// ([`default_share_link`]). Returns the stored link.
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
        self.generated_for_project_id = None;
        self.history.clear();
    }

    /// Draw the share panel with the default placeholder link builder.
    /// See [`Self::show_panel_with`].
    pub fn show_panel(&mut self, ui: &mut Ui, project_id: &str) {
        self.show_panel_with(ui, project_id, &|id: &str| default_share_link(id));
    }

    /// Draw the share panel into `ui`: a Generate button that sets
    /// [`Self::link`] via the injected `generate` closure, the link in
    /// a text field that stays selectable for manual copying, and a
    /// Copy button that copies it via the egui context and sets
    /// [`Self::copied`]. Generating a fresh link clears `copied`.
    ///
    /// The Generate button is disabled (with a "No project selected"
    /// hint) when `project_id` sanitizes to empty, so the bare base
    /// URL is never offered as a link. A link generated for a
    /// different project is cleared before rendering (see
    /// `clear_if_generated_for_other_project`), so the previous
    /// project's link is never shown under "Share this project".
    ///
    /// T784: a Viewer/Editor role selector (via [`Self::set_role`], so
    /// changing it drops a stale link) and an [`expiry_label`] line
    /// (computed against the current system time at render) are shown
    /// above the Generate button. Picking Editor makes the next
    /// generated link carry `role=editor`; Viewer keeps the bare
    /// legacy link. Expiry itself is set programmatically
    /// ([`Self::set_expires_at_unix`]/[`Self::set_expires_at_str`]);
    /// the panel only displays it, and its Generate button still
    /// uses plain [`Self::generate_with`] (expiry encoding remains
    /// opt-in via [`Self::generate_with_expiry`] /
    /// [`Self::current_link_with_expiry`], T999).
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
        generate: &dyn Fn(&str) -> String,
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

        // Expiry display (T784): pure label logic, current time here.
        ui.label(self.expiry_label(system_now_unix()));

        let can_generate = can_generate_link(project_id);
        if ui
            .add_enabled(can_generate, Button::new("Generate link"))
            .clicked()
        {
            self.generate_with(project_id, generate);
        }
        if !can_generate {
            ui.label("No project selected");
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
                });
            }
            _ => {
                ui.label("No link generated yet.");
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

/// Draw the share panel into `ui` with the default placeholder link
/// builder ([`default_share_link`]). See [`show_share_panel_with`].
pub fn show_share_panel(ui: &mut Ui, state: &mut ShareState, project_id: &str) {
    state.show_panel(ui, project_id);
}

/// Draw the share panel into `ui`, generating links via the injected
/// `generate` closure. See [`ShareState::show_panel_with`].
pub fn show_share_panel_with(
    ui: &mut Ui,
    state: &mut ShareState,
    project_id: &str,
    generate: &dyn Fn(&str) -> String,
) {
    state.show_panel_with(ui, project_id, generate);
}

/// Show the share panel as a closable window, using the default
/// placeholder link builder. While `open` is `false` this is a no-op;
/// closing the window (close box) sets it to `false`.
pub fn show_share_window(ctx: &Context, open: &mut bool, state: &mut ShareState, project_id: &str) {
    show_share_window_with(ctx, open, state, project_id, &|id: &str| {
        default_share_link(id)
    });
}

/// [`show_share_window`] with an injected link-builder closure.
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
            generated_for_project_id: Some("old-project".to_string()),
            history: Vec::new(),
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
            generated_for_project_id: Some("abc".to_string()),
            history: Vec::new(),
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
        state.generate("proj1");
        state.reset();
        assert_eq!(state, ShareState::default());
        assert_eq!(state.role, ShareRole::Viewer);
        assert_eq!(state.expires_at_unix, None);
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
    }

    #[test]
    fn expiry_label_states() {
        let mut state = ShareState::default();
        assert_eq!(expiry_label(&state, 1_700_000_000), "Never expires");
        assert_eq!(state.expiry_label(1_700_000_000), "Never expires");

        state.set_expires_at_unix(Some(1_700_000_000)); // 2023-11-14
        assert_eq!(expiry_label(&state, 1_699_999_999), "Expires 2023-11-14");
        assert_eq!(expiry_label(&state, 1_700_000_000), "Expired");
        assert_eq!(expiry_label(&state, 1_700_000_001), "Expired");
        assert_eq!(state.expiry_label(0), "Expires 2023-11-14");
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
        let mut manual = ShareState::default();
        manual.link = Some("https://example.test/p/abc#frag".to_string());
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

        // Generate is disabled for an empty id (see
        // `can_generate_link`); rendering must not store the bare
        // base URL or otherwise mutate state.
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
}
