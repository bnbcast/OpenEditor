//! Review comments / comments panel core (T3125, MIGRATION 3.12.2):
//! pure helpers over timeline markers that carry an author/status
//! thread, plus the Frame.io-style CSV export/import. Ports web
//! `packages/core/src/review/review-comments.ts`; the marker
//! timecode rate follows
//! `packages/core/src/interchange/marker-export.ts:105-109`.
//!
//! Comments reuse [`model::Marker`] (its review fields are already
//! typed) and add no new persisted shape. Everything here is pure;
//! the panel/undo/app wiring is a separate slice.

use crate::captions::{
    drop_labels_per_minute, frames_to_seconds, frames_to_timecode, is_dropped_label,
    seconds_to_frames, CaptionFrameRate,
};
use crate::model;

/// Open comments are amber, resolved ones green: visible on the ruler
/// at a glance (`review-commands.ts:32-33`).
pub const OPEN_COMMENT_COLOR: &str = "#f59e0b";
pub const RESOLVED_COMMENT_COLOR: &str = "#22c55e";

/// `"open"` / `"resolved"` review statuses (`ReviewStatus`).
pub const STATUS_OPEN: &str = "open";
pub const STATUS_RESOLVED: &str = "resolved";

/// Frame.io-style comment export columns (`review-comments.ts:77`).
pub const REVIEW_CSV_COLUMNS: [&str; 6] = [
    "Timecode",
    "Author",
    "Comment",
    "Status",
    "Created",
    "Replies",
];

/// Matching tolerance for next/prev navigation (`review-comments.ts:11`).
const REVIEW_EPS: f64 = 1e-6;

/// Reply thread separator in the CSV (`review-comments.ts:79`).
const REPLY_SEPARATOR: &str = " | ";

// ---------------------------------------------------------------------------
// Timecode rate (marker-export semantics, not caption semantics)
// ---------------------------------------------------------------------------

/// `(timebase, ntsc)` web `resolveFrameRate` picks for `fps`
/// (`interchange/timecode.ts:44-57`): the nearest standard rate within
/// 0.012, else `max(1, round(fps))` as a non-NTSC integer rate.
fn marker_timebase(fps: f64) -> (u32, bool) {
    const STANDARD_RATES: [(f64, u32, bool); 8] = [
        (24000.0 / 1001.0, 24, true),
        (24.0, 24, false),
        (25.0, 25, false),
        (30000.0 / 1001.0, 30, true),
        (30.0, 30, false),
        (50.0, 50, false),
        (60000.0 / 1001.0, 60, true),
        (60.0, 60, false),
    ];
    // Web throws on an invalid rate; native callers pass the project
    // rate (already sanitized), so an invalid one falls back to 30.
    if !fps.is_finite() || fps <= 0.0 {
        return (30, false);
    }
    let mut best = STANDARD_RATES[0];
    let mut best_error = f64::INFINITY;
    for candidate in STANDARD_RATES {
        let error = (candidate.0 - fps).abs();
        if error < best_error {
            best = candidate;
            best_error = error;
        }
    }
    if best_error < 0.012 {
        (best.1, best.2)
    } else {
        (fps.round().max(1.0) as u32, false)
    }
}

/// `markerFrameRate` (`marker-export.ts:105-109`): the exact timecode
/// rate marker/review exports use. 29.97/59.94 count drop-frame unless
/// `drop_frame` says otherwise; the timebase is never halved (unlike
/// [`crate::captions::resolve_caption_frame_rate`]).
pub fn marker_frame_rate(fps: f64, drop_frame: Option<bool>) -> CaptionFrameRate {
    let (nominal, ntsc) = marker_timebase(fps);
    let wants_drop = drop_frame.unwrap_or(ntsc && (nominal == 30 || nominal == 60));
    let drop_frame = wants_drop && ntsc && (nominal == 30 || nominal == 60);
    let fps = if ntsc {
        nominal as f64 * 1000.0 / 1001.0
    } else {
        nominal as f64
    };
    CaptionFrameRate {
        fps,
        nominal,
        drop_frame,
    }
}

// ---------------------------------------------------------------------------
// Review-comment model helpers (`review-comments.ts:13-72`)
// ---------------------------------------------------------------------------

/// A marker is a review comment when somebody wrote it (`author`) or
/// triaged it (`status`).
pub fn is_review_comment(marker: &model::Marker) -> bool {
    marker.author.is_some() || marker.status.is_some()
}

/// `statusOf`: the marker's status, defaulting to open.
pub fn comment_status(marker: &model::Marker) -> &str {
    marker.status.as_deref().unwrap_or(STATUS_OPEN)
}

/// Every review comment, time-ordered (stable, like the JS sort).
pub fn review_comments(markers: &[model::Marker]) -> Vec<&model::Marker> {
    let mut comments: Vec<&model::Marker> = markers.iter().filter(|m| is_review_comment(m)).collect();
    comments.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    comments
}

/// `ReviewSummary` counts over all markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReviewSummary {
    pub total: usize,
    pub open: usize,
    pub resolved: usize,
    pub replies: usize,
}

pub fn review_summary(markers: &[model::Marker]) -> ReviewSummary {
    let comments: Vec<&model::Marker> = markers.iter().filter(|m| is_review_comment(m)).collect();
    let resolved = comments
        .iter()
        .filter(|m| comment_status(m) == STATUS_RESOLVED)
        .count();
    ReviewSummary {
        total: comments.len(),
        open: comments.len() - resolved,
        resolved,
        replies: comments
            .iter()
            .map(|m| m.replies.as_ref().map_or(0, Vec::len))
            .sum(),
    }
}

/// Next review comment strictly after `t`; `open_only` skips resolved
/// ones.
pub fn next_review_comment(
    markers: &[model::Marker],
    t: f64,
    open_only: bool,
) -> Option<model::Marker> {
    let mut best: Option<&model::Marker> = None;
    for marker in review_comments(markers) {
        if open_only && comment_status(marker) == STATUS_RESOLVED {
            continue;
        }
        if marker.time > t + REVIEW_EPS && best.is_none_or(|best| marker.time < best.time) {
            best = Some(marker);
        }
    }
    best.cloned()
}

/// Previous review comment strictly before `t`; `open_only` skips
/// resolved ones.
pub fn prev_review_comment(
    markers: &[model::Marker],
    t: f64,
    open_only: bool,
) -> Option<model::Marker> {
    let mut best: Option<&model::Marker> = None;
    for marker in review_comments(markers) {
        if open_only && comment_status(marker) == STATUS_RESOLVED {
            continue;
        }
        if marker.time < t - REVIEW_EPS && best.is_none_or(|best| marker.time > best.time) {
            best = Some(marker);
        }
    }
    best.cloned()
}

/// `marker`'s replies with one more appended (a new list ready for a
/// marker update; the marker itself is untouched).
pub fn append_reply(
    marker: &model::Marker,
    author: &str,
    text: &str,
    new_id: impl FnOnce() -> String,
    now: i64,
) -> Vec<model::ReviewReply> {
    let mut replies = marker.replies.clone().unwrap_or_default();
    replies.push(model::ReviewReply {
        id: new_id(),
        author: author.to_string(),
        text: text.to_string(),
        created_at: now,
        extra: Default::default(),
    });
    replies
}

/// Short marker name for a comment body: first line, trimmed, 40 chars
/// max (`review-comments.ts:292-295`). Counts chars, not UTF-16 units.
pub fn comment_title(text: &str) -> String {
    let first = text.split('\n').next().unwrap_or("");
    let line = first.strip_suffix('\r').unwrap_or(first).trim();
    if line.chars().count() > 40 {
        let mut title: String = line.chars().take(39).collect();
        title.push('\u{2026}');
        title
    } else if line.is_empty() {
        "Comment".to_string()
    } else {
        line.to_string()
    }
}

// ---------------------------------------------------------------------------
// Dates (no date crate: civil-date math only)
// ---------------------------------------------------------------------------

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm,
/// the inverse of [`civil_from_days`]).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = (i64::from(month) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `(year, month, day)` for days since 1970-01-01 (Hinnant's
/// `civil_from_days`, matching JS `Date`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (year + i64::from(month <= 2), month, day)
}

/// `new Date(ms).toISOString()`: UTC `YYYY-MM-DDTHH:MM:SS.mmmZ`.
fn iso_utc_millis(ms: i64) -> String {
    let millis = ms.rem_euclid(1000);
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        sod / 3600,
        (sod / 60) % 60,
        sod % 60
    )
}

/// `created` column: ISO date for a present timestamp, `""` else
/// (`review-comments.ts:83`).
fn iso_date(ms: Option<i64>) -> String {
    ms.map(iso_utc_millis).unwrap_or_default()
}

/// `Date.parse` subset for the `Created` column: `YYYY-MM-DD`, optional
/// `THH:MM[:SS[.mmm]]`, `Z` or `±HH:MM`. Zone-less times are read as
/// UTC (JS reads them as local time); unreadable input is `None`.
fn parse_iso_millis(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, time) = match text.split_once(|c| c == 'T' || c == ' ') {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: u32 = date_parts.next()?.parse().ok()?;
    let day: u32 = date_parts.next()?.parse().ok()?;
    if date_parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut seconds = 0i64;
    let mut millis = 0i64;
    let mut offset_secs = 0i64;
    if let Some(time) = time {
        let (clock, offset) = if let Some(stripped) = time.strip_suffix('Z') {
            (stripped, 0i64)
        } else if let Some(pos) = time.rfind(|c| c == '+' || c == '-') {
            let sign = if time.as_bytes()[pos] == b'+' { 1 } else { -1 };
            let (hours, minutes) = time[pos + 1..].split_once(':')?;
            (
                &time[..pos],
                sign * (hours.parse::<i64>().ok()? * 3600 + minutes.parse::<i64>().ok()? * 60),
            )
        } else {
            (time, 0i64)
        };
        let mut clock_parts = clock.split(':');
        let hours: i64 = clock_parts.next()?.parse().ok()?;
        let minutes: i64 = clock_parts.next()?.parse().ok()?;
        let mut secs = 0i64;
        if let Some(sec_part) = clock_parts.next() {
            let (whole, fraction) = match sec_part.split_once('.') {
                Some((whole, fraction)) => (whole, Some(fraction)),
                None => (sec_part, None),
            };
            secs = whole.parse().ok()?;
            if let Some(fraction) = fraction {
                let digits: String = fraction.chars().take(3).collect();
                millis = format!("{digits:0<3}").parse().ok()?;
            }
        }
        if clock_parts.next().is_some() {
            return None;
        }
        seconds = hours * 3600 + minutes * 60 + secs;
        offset_secs = offset;
    }
    let days = days_from_civil(year, month, day);
    Some((days * 86_400 + seconds - offset_secs) * 1000 + millis)
}

// ---------------------------------------------------------------------------
// CSV export (`review-comments.ts:81-113`)
// ---------------------------------------------------------------------------

/// One CSV field, quoted when it holds a quote, separator, CR or LF
/// (`review-comments.ts:81`).
fn csv_field(value: &str, delimiter: char) -> String {
    if value.contains('"') || value.contains('\r') || value.contains('\n') || value.contains(delimiter)
    {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// [`review_comments_csv`] options (`ReviewCsvOptions`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReviewCsvOptions {
    /// Field separator; `,` when absent (web `"," | "\t"`).
    pub delimiter: Option<char>,
    /// Force drop-frame on/off; `None` = drop for 29.97/59.94.
    pub drop_frame: Option<bool>,
    /// Include plain markers too (no author, status `open`).
    pub include_markers: bool,
}

/// Frame.io-style comment export: Timecode, Author, Comment, Status,
/// Created and the reply thread flattened to `author: text`. The
/// comment text is the marker's comment, falling back to its label.
pub fn review_comments_csv(markers: &[model::Marker], fps: f64, options: ReviewCsvOptions) -> String {
    let rate = marker_frame_rate(fps, options.drop_frame);
    let delimiter = options.delimiter.unwrap_or(',');
    let source: Vec<&model::Marker> = if options.include_markers {
        let mut all: Vec<&model::Marker> = markers.iter().collect();
        all.sort_by(|a, b| {
            a.time
                .partial_cmp(&b.time)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        all
    } else {
        review_comments(markers)
    };
    let mut rows: Vec<Vec<String>> = vec![REVIEW_CSV_COLUMNS
        .iter()
        .map(|column| column.to_string())
        .collect()];
    for marker in source {
        let frames = seconds_to_frames(marker.time, &rate).max(0);
        let comment = match &marker.comment {
            Some(comment) if !comment.trim().is_empty() => comment.clone(),
            _ => marker.label.clone(),
        };
        let replies = marker
            .replies
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|reply| format!("{}: {}", reply.author, reply.text))
            .collect::<Vec<_>>()
            .join(REPLY_SEPARATOR);
        rows.push(vec![
            frames_to_timecode(frames, &rate),
            marker.author.clone().unwrap_or_default(),
            comment,
            comment_status(marker).to_string(),
            iso_date(marker.created_at),
            replies,
        ]);
    }
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|field| csv_field(field, delimiter))
                .collect::<Vec<_>>()
                .join(&delimiter.to_string())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// CSV import (`review-comments.ts:116-289`)
// ---------------------------------------------------------------------------

/// Quote-aware delimited text to rows (escaped quotes and newlines
/// inside quotes; a leading BOM is stripped).
pub fn parse_delimited(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let source = text.strip_prefix('\u{feff}').unwrap_or(text);
    let chars: Vec<char> = source.chars().collect();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if quoted {
            if ch == '"' {
                if chars.get(i + 1) == Some(&'"') {
                    field.push('"');
                    i += 1;
                } else {
                    quoted = false;
                }
            } else {
                field.push(ch);
            }
        } else if ch == '"' && field.is_empty() {
            quoted = true;
        } else if ch == delimiter {
            row.push(std::mem::take(&mut field));
        } else if ch == '\n' || ch == '\r' {
            if ch == '\r' && chars.get(i + 1) == Some(&'\n') {
                i += 1;
            }
            row.push(std::mem::take(&mut field));
            if row.iter().any(|cell| !cell.trim().is_empty()) {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
        } else {
            field.push(ch);
        }
        i += 1;
    }
    row.push(field);
    if row.iter().any(|cell| !cell.trim().is_empty()) {
        rows.push(row);
    }
    rows
}

/// The delimiter with the most occurrences on the first line (`,` `\t`
/// `;`), `,` on a tie or no separator (`review-comments.ts:149-154`).
fn detect_delimiter(text: &str) -> char {
    let source = text.strip_prefix('\u{feff}').unwrap_or(text);
    let first_line = source
        .split('\n')
        .next()
        .unwrap_or("")
        .trim_end_matches('\r');
    let mut best = (',', 0usize);
    for delimiter in [',', '\t', ';'] {
        let count = first_line.matches(delimiter).count();
        if count > best.1 {
            best = (delimiter, count);
        }
    }
    best.0
}

/// A review CSV column the header aliases map onto
/// (`review-comments.ts:156-173`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ReviewColumn {
    Timecode,
    Author,
    Comment,
    Status,
    Created,
    Replies,
}

const HEADER_ALIASES: [(ReviewColumn, &[&str]); 6] = [
    (
        ReviewColumn::Timecode,
        &["timecode", "time code", "timecode in", "time", "in", "start", "position", "marker in"],
    ),
    (
        ReviewColumn::Author,
        &["author", "commenter", "name", "user", "created by", "owner", "reviewer"],
    ),
    (
        ReviewColumn::Comment,
        &["comment", "comments", "text", "body", "note", "notes", "description", "message", "marker name"],
    ),
    (ReviewColumn::Status, &["status", "state", "resolved", "completed"]),
    (ReviewColumn::Created, &["created", "created at", "date", "timestamp"]),
    (ReviewColumn::Replies, &["replies", "reply", "thread"]),
];

fn column_for(header: &str) -> Option<ReviewColumn> {
    let key = header.trim().to_lowercase();
    HEADER_ALIASES
        .iter()
        .find(|(_, aliases)| aliases.contains(&key.as_str()))
        .map(|(column, _)| *column)
}

fn all_ascii_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// `^\d+(?:\.\d+)?$`.
fn is_plain_seconds(text: &str) -> bool {
    match text.split_once('.') {
        Some((int, frac)) => all_ascii_digits(int) && all_ascii_digits(frac),
        None => all_ascii_digits(text),
    }
}

/// `(h, m, s, frame digits, separator)` for the loose
/// `\d+:\d{1,2}:\d{1,2}[:;.]\d+` shape (`review-comments.ts:121`).
fn timecode_like_parts(text: &str) -> Option<(i64, i64, i64, &str, char)> {
    let bytes = text.as_bytes();
    let sep_pos = bytes
        .iter()
        .rposition(|b| matches!(b, b':' | b';' | b'.'))?;
    let separator = bytes[sep_pos] as char;
    let frame = &text[sep_pos + 1..];
    if !all_ascii_digits(frame) {
        return None;
    }
    let mut head = text[..sep_pos].split(':');
    let (hours, minutes, seconds) = (head.next()?, head.next()?, head.next()?);
    if head.next().is_some() {
        return None;
    }
    if !all_ascii_digits(hours)
        || !(1..=2).contains(&minutes.len())
        || !all_ascii_digits(minutes)
        || !(1..=2).contains(&seconds.len())
        || !all_ascii_digits(seconds)
    {
        return None;
    }
    Some((
        hours.parse().ok()?,
        minutes.parse().ok()?,
        seconds.parse().ok()?,
        frame,
        separator,
    ))
}

/// Web `timecodeToFrames` (`interchange/timecode.ts:110-125`) gates for
/// already-split fields: range check, dropped drop-frame labels, then
/// the drop-frame subtraction. `None` where web throws.
fn timecode_parts_frames(
    hours: i64,
    minutes: i64,
    seconds: i64,
    frames: i64,
    rate: &CaptionFrameRate,
) -> Option<i64> {
    if minutes > 59 || seconds > 59 || frames >= i64::from(rate.nominal) {
        return None;
    }
    if is_dropped_label(minutes as u32, seconds as u32, frames as u32, rate) {
        return None;
    }
    let base = i64::from(rate.nominal);
    let mut total = ((hours * 60 + minutes) * 60 + seconds) * base + frames;
    if rate.drop_frame {
        let total_minutes = hours * 60 + minutes;
        total -= i64::from(drop_labels_per_minute(rate)) * (total_minutes - total_minutes / 10);
    }
    Some(total)
}

/// `^(?:(\d+):)?(\d{1,3}):(\d{1,2})(?:\.(\d+))?$`: `MM:SS`, `H:MM:SS`
/// with an optional fraction (`review-comments.ts:137-140`).
fn parse_clock_form(text: &str) -> Option<f64> {
    let (main, fraction) = match text.split_once('.') {
        Some((main, fraction)) => (main, Some(fraction)),
        None => (text, None),
    };
    if let Some(fraction) = fraction {
        if !all_ascii_digits(fraction) {
            return None;
        }
    }
    let parts: Vec<&str> = main.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [minutes, seconds] => (None, *minutes, *seconds),
        [hours, minutes, seconds] => (Some(*hours), *minutes, *seconds),
        _ => return None,
    };
    if let Some(hours) = hours {
        if !all_ascii_digits(hours) {
            return None;
        }
    }
    if !(1..=3).contains(&minutes.len())
        || !all_ascii_digits(minutes)
        || !(1..=2).contains(&seconds.len())
        || !all_ascii_digits(seconds)
    {
        return None;
    }
    let hours: i64 = match hours {
        Some(hours) => hours.parse().ok()?,
        None => 0,
    };
    let minutes: i64 = minutes.parse().ok()?;
    let seconds: i64 = seconds.parse().ok()?;
    let fraction: f64 = match fraction {
        Some(fraction) => format!("0.{fraction}").parse().ok()?,
        None => 0.0,
    };
    Some(hours as f64 * 3600.0 + minutes as f64 * 60.0 + seconds as f64 + fraction)
}

/// Seconds for `HH:MM:SS:FF` (also `;` or `.` before frames), `MM:SS`,
/// `H:MM:SS` or plain seconds; `None` when unreadable
/// (`review-comments.ts:176-198`).
pub fn parse_review_time(value: &str, fps: f64) -> Option<f64> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    if is_plain_seconds(text) {
        return text.parse().ok();
    }
    let rate = marker_frame_rate(fps, None);
    if let Some((hours, minutes, seconds, frame, separator)) = timecode_like_parts(text) {
        let frames: i64 = frame.parse().ok()?;
        match timecode_parts_frames(hours, minutes, seconds, frames, &rate) {
            Some(total) => return Some(frames_to_seconds(total, &rate).max(0.0)),
            None => {
                if separator == '.' {
                    // HH:MM:SS.mmm: the frame field was a millisecond fraction.
                    if let Ok(fraction) = format!("0.{frame}").parse::<f64>() {
                        return Some(
                            hours as f64 * 3600.0
                                + minutes as f64 * 60.0
                                + seconds as f64
                                + fraction,
                        );
                    }
                }
                return None;
            }
        }
    }
    parse_clock_form(text)
}

/// `ReviewStatus` from a CSV cell: resolved-ish words map to resolved,
/// everything else to open (`review-comments.ts:200-204`).
pub fn parse_review_status(value: Option<&str>) -> &'static str {
    const RESOLVED_WORDS: [&str; 9] = [
        "resolved", "done", "complete", "completed", "closed", "true", "yes", "1", "approved",
    ];
    match value {
        Some(value) if RESOLVED_WORDS.contains(&value.trim().to_lowercase().as_str()) => {
            STATUS_RESOLVED
        }
        _ => STATUS_OPEN,
    }
}

/// One reply parsed out of the flattened thread column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedReply {
    pub author: String,
    pub text: String,
}

/// One comment parsed from a review CSV (`ImportedReviewComment`).
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedReviewComment {
    pub time: f64,
    pub author: String,
    pub text: String,
    pub status: String,
    pub created_at: Option<i64>,
    pub replies: Vec<ImportedReply>,
}

/// One row the importer could not read (1-based, header row counted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedReviewRow {
    pub row: usize,
    pub reason: String,
}

/// [`parse_review_csv`] outcome (`ReviewImportResult`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReviewImportResult {
    pub comments: Vec<ImportedReviewComment>,
    pub skipped: Vec<SkippedReviewRow>,
}

fn parse_replies(value: Option<&str>) -> Vec<ImportedReply> {
    let Some(value) = value else {
        return Vec::new();
    };
    if value.trim().is_empty() {
        return Vec::new();
    }
    value
        .split(REPLY_SEPARATOR)
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| match entry.find(": ") {
            Some(colon) if colon > 0 => ImportedReply {
                author: entry[..colon].trim().to_string(),
                text: entry[colon + 2..].trim().to_string(),
            },
            _ => ImportedReply {
                author: String::new(),
                text: entry.to_string(),
            },
        })
        .collect()
}

/// Read a Frame.io-style comment CSV (Timecode, Author, Comment, plus
/// optional Status/Created/Replies). Headers are matched by common
/// names; without a header row the first three columns are Timecode,
/// Author, Comment. Comma, tab and semicolon files are accepted.
/// Unreadable rows are reported in `skipped` (1-based row numbers,
/// header included) instead of failing.
pub fn parse_review_csv(text: &str, fps: f64) -> ReviewImportResult {
    let mut result = ReviewImportResult::default();
    let rows = parse_delimited(text, detect_delimiter(text));
    if rows.is_empty() {
        return result;
    }
    let header_columns: Vec<Option<ReviewColumn>> =
        rows[0].iter().map(|header| column_for(header)).collect();
    let has_header = header_columns.iter().any(|column| {
        matches!(
            column,
            Some(ReviewColumn::Timecode) | Some(ReviewColumn::Comment)
        )
    });
    let mut index: [Option<usize>; 6] = [None; 6];
    if has_header {
        for (i, column) in header_columns.iter().enumerate() {
            if let Some(column) = column {
                if index[*column as usize].is_none() {
                    index[*column as usize] = Some(i);
                }
            }
        }
    } else {
        index[ReviewColumn::Timecode as usize] = Some(0);
        index[ReviewColumn::Author as usize] = Some(1);
        index[ReviewColumn::Comment as usize] = Some(2);
        index[ReviewColumn::Status as usize] = Some(3);
    }
    let at = |row: &[String], column: ReviewColumn| -> Option<String> {
        index[column as usize]
            .and_then(|i| row.get(i))
            .map(|cell| cell.trim().to_string())
    };
    for (row_index, row) in rows.iter().enumerate() {
        if has_header && row_index == 0 {
            continue;
        }
        let number = row_index + 1;
        let timecode = at(row, ReviewColumn::Timecode);
        let time = timecode
            .as_deref()
            .and_then(|timecode| parse_review_time(timecode, fps));
        let Some(time) = time else {
            result.skipped.push(SkippedReviewRow {
                row: number,
                reason: format!("Unreadable timecode \"{}\"", timecode.unwrap_or_default()),
            });
            continue;
        };
        let body = at(row, ReviewColumn::Comment).unwrap_or_default();
        if body.is_empty() {
            result.skipped.push(SkippedReviewRow {
                row: number,
                reason: "Empty comment".to_string(),
            });
            continue;
        }
        let created_at = at(row, ReviewColumn::Created)
            .as_deref()
            .and_then(parse_iso_millis);
        let author = match at(row, ReviewColumn::Author) {
            Some(author) if !author.is_empty() => author,
            _ => "Reviewer".to_string(),
        };
        let status = parse_review_status(at(row, ReviewColumn::Status).as_deref());
        let replies = parse_replies(at(row, ReviewColumn::Replies).as_deref());
        result.comments.push(ImportedReviewComment {
            time,
            author,
            text: body,
            status: status.to_string(),
            created_at,
            replies,
        });
    }
    result
}


// ---------------------------------------------------------------------------
// Panel commands (`review-commands.ts:58-141` apply half)
// ---------------------------------------------------------------------------

/// Current epoch milliseconds for `created_at` (the `epoch_millis_now`
/// rule in `project_io`).
fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// The author used for new comments/replies: the stored name, or web's
/// `"Me"` default when none is set (`review-commands.ts:35-52`).
pub fn author_or_default(author: &str) -> &str {
    let trimmed = author.trim();
    if trimmed.is_empty() {
        "Me"
    } else {
        trimmed
    }
}

/// Add a review-comment marker at `time` (web `addReviewComment`,
/// `review-commands.ts:63-80`): comment/author/status/createdAt review
/// fields, amber open colour and a title label. Returns the new marker
/// id, or `None` for blank text.
pub fn add_comment(
    markers: &mut Vec<model::Marker>,
    time: f64,
    text: &str,
    author: &str,
    id: impl Into<String>,
    created_at: i64,
) -> Option<String> {
    let body = text.trim();
    if body.is_empty() {
        return None;
    }
    let id = id.into();
    markers.push(model::Marker {
        id: id.clone(),
        time: time.max(0.0),
        label: comment_title(body),
        color: OPEN_COMMENT_COLOR.to_string(),
        duration: None,
        comment: Some(body.to_string()),
        kind: Some("comment".to_string()),
        author: Some(author.trim().to_string()),
        status: Some(STATUS_OPEN.to_string()),
        replies: None,
        created_at: Some(created_at),
        extra: Default::default(),
    });
    Some(id)
}

/// Append a reply to comment `id` (web `replyToComment`), `false` when
/// the comment is missing or the text is blank.
pub fn reply_to_comment(
    markers: &mut [model::Marker],
    id: &str,
    author: &str,
    text: &str,
    reply_id: impl Into<String>,
    created_at: i64,
) -> bool {
    let body = text.trim();
    if body.is_empty() {
        return false;
    }
    let Some(marker) = markers.iter_mut().find(|marker| marker.id == id) else {
        return false;
    };
    let mut replies = marker.replies.clone().unwrap_or_default();
    replies.push(model::ReviewReply {
        id: reply_id.into(),
        author: author.trim().to_string(),
        text: body.to_string(),
        created_at,
        extra: Default::default(),
    });
    marker.replies = Some(replies);
    true
}

/// Resolve or reopen comment `id` (web `setCommentStatus`): status plus
/// the ruler colour (green resolved, amber open).
pub fn set_comment_status(markers: &mut [model::Marker], id: &str, status: &str) -> bool {
    let resolved = status == STATUS_RESOLVED;
    let Some(marker) = markers.iter_mut().find(|marker| marker.id == id) else {
        return false;
    };
    marker.status = Some(if resolved {
        STATUS_RESOLVED
    } else {
        STATUS_OPEN
    }
    .to_string());
    marker.color = if resolved {
        RESOLVED_COMMENT_COLOR
    } else {
        OPEN_COMMENT_COLOR
    }
    .to_string();
    true
}

/// Replace a comment's body and title label (web `editCommentText`),
/// `false` when missing or blank.
pub fn edit_comment_text(markers: &mut [model::Marker], id: &str, text: &str) -> bool {
    let body = text.trim();
    if body.is_empty() {
        return false;
    }
    let Some(marker) = markers.iter_mut().find(|marker| marker.id == id) else {
        return false;
    };
    marker.comment = Some(body.to_string());
    marker.label = comment_title(body);
    true
}

/// Remove comment `id` (web `deleteComment`), `false` when absent.
pub fn delete_comment(markers: &mut Vec<model::Marker>, id: &str) -> bool {
    let len = markers.len();
    markers.retain(|marker| marker.id != id);
    markers.len() != len
}

/// Resolve every open review comment (web `resolveAllComments`),
/// returning how many changed; the caller records one undo step for
/// the batch.
pub fn resolve_all_comments(markers: &mut [model::Marker]) -> usize {
    let mut changed = 0;
    for marker in markers.iter_mut() {
        if !is_review_comment(marker) || comment_status(marker) == STATUS_RESOLVED {
            continue;
        }
        marker.status = Some(STATUS_RESOLVED.to_string());
        marker.color = RESOLVED_COMMENT_COLOR.to_string();
        changed += 1;
    }
    changed
}

// ---------------------------------------------------------------------------
// Panel UI (`CommentsPanel.tsx`)
// ---------------------------------------------------------------------------

/// Status filter of the panel list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CommentFilter {
    #[default]
    All,
    Open,
    Resolved,
}

impl CommentFilter {
    /// Whether `marker` passes this filter.
    pub fn accepts(self, marker: &model::Marker) -> bool {
        match self {
            CommentFilter::All => true,
            CommentFilter::Open => comment_status(marker) != STATUS_RESOLVED,
            CommentFilter::Resolved => comment_status(marker) == STATUS_RESOLVED,
        }
    }
}

/// UI state of the Comments panel. The marker list is the model; this
/// holds only drafts/filters/selection (nothing persisted).
#[derive(Debug, Clone, Default)]
pub struct CommentsPanelState {
    pub search: String,
    pub filter: CommentFilter,
    /// Marker id of the highlighted card.
    pub selected_id: Option<String>,
    /// Draft for the "add at playhead" field.
    pub comment_draft: String,
    /// Card in reply mode and its draft.
    pub replying_id: Option<String>,
    pub reply_draft: String,
    /// Card in edit mode and its draft.
    pub editing_id: Option<String>,
    pub edit_draft: String,
}

/// Outcome of one panel frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CommentsPanelOutcome {
    /// Seek the playhead here (timecode click or next/prev).
    pub seek: Option<f64>,
    /// The marker list changed this frame (the caller records one undo
    /// step by snapshot comparison).
    pub changed: bool,
}

/// Render the Comments panel body (web `CommentsPanel.tsx`): summary +
/// resolve-all, author field, search/status filter, time-ordered cards
/// with seek/reply/edit/resolve/delete, and the add-at-playhead draft.
/// Mutates `markers` in place; the caller snapshot-compares for undo.
pub fn render_comments_panel(
    ui: &mut egui::Ui,
    state: &mut CommentsPanelState,
    markers: &mut Vec<model::Marker>,
    playhead_sec: f64,
    fps: f64,
    author: &mut String,
) -> CommentsPanelOutcome {
    let mut outcome = CommentsPanelOutcome::default();
    let rate = marker_frame_rate(fps, None);
    let timecode = |time: f64| -> String {
        frames_to_timecode(seconds_to_frames(time, &rate).max(0), &rate)
    };
    let summary = review_summary(markers);
    ui.horizontal(|ui| {
        ui.strong("Comments");
        ui.label(format!(
            "{} total \u{b7} {} open \u{b7} {} resolved \u{b7} {} replies",
            summary.total, summary.open, summary.resolved, summary.replies
        ));
        if ui
            .add_enabled(summary.open > 0, egui::Button::new("Resolve all"))
            .clicked()
            && resolve_all_comments(markers) > 0
        {
            outcome.changed = true;
        }
    });
    ui.horizontal(|ui| {
        if ui.button("Previous open").clicked() {
            if let Some(marker) = prev_review_comment(markers, playhead_sec, true) {
                state.selected_id = Some(marker.id.clone());
                outcome.seek = Some(marker.time);
            }
        }
        if ui.button("Next open").clicked() {
            if let Some(marker) = next_review_comment(markers, playhead_sec, true) {
                state.selected_id = Some(marker.id.clone());
                outcome.seek = Some(marker.time);
            }
        }
        ui.separator();
        ui.label("Your name");
        ui.add(egui::TextEdit::singleline(author).desired_width(120.0));
    });
    ui.horizontal(|ui| {
        ui.label("Search");
        ui.add(egui::TextEdit::singleline(&mut state.search).desired_width(140.0));
        egui::ComboBox::from_id_salt("openeditor.comments.filter")
            .selected_text(match state.filter {
                CommentFilter::All => "All",
                CommentFilter::Open => "Open",
                CommentFilter::Resolved => "Resolved",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut state.filter, CommentFilter::All, "All");
                ui.selectable_value(&mut state.filter, CommentFilter::Open, "Open");
                ui.selectable_value(&mut state.filter, CommentFilter::Resolved, "Resolved");
            });
    });
    ui.separator();
    // Cards are addressed by id so in-card mutations never invalidate
    // the iteration order taken from the sorted review list.
    let query = state.search.trim().to_lowercase();
    let card_ids: Vec<String> = review_comments(markers)
        .into_iter()
        .filter(|marker| state.filter.accepts(marker))
        .filter(|marker| {
            query.is_empty()
                || marker.label.to_lowercase().contains(&query)
                || marker
                    .comment
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&query)
                || marker
                    .author
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&query)
        })
        .map(|marker| marker.id.clone())
        .collect();
    if card_ids.is_empty() {
        ui.weak("No comments match.");
    }
    egui::ScrollArea::vertical()
        .max_height(320.0)
        .show(ui, |ui| {
            for id in &card_ids {
                let Some(marker) = markers
                    .iter()
                    .find(|marker| &marker.id == id)
                    .cloned()
                else {
                    continue;
                };
                let selected = state.selected_id.as_deref() == Some(id.as_str());
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_label(selected, timecode(marker.time))
                            .on_hover_text("Go to this comment")
                            .clicked()
                        {
                            state.selected_id = Some(marker.id.clone());
                            outcome.seek = Some(marker.time);
                        }
                        ui.strong(marker.author.clone().unwrap_or_else(|| "Unknown".to_string()));
                        if let Some(created) = marker.created_at {
                            ui.weak(iso_utc_millis(created));
                        }
                        ui.label(if comment_status(&marker) == STATUS_RESOLVED {
                            "Resolved"
                        } else {
                            "Open"
                        });
                    });
                    if state.editing_id.as_deref() == Some(id.as_str()) {
                        ui.add(egui::TextEdit::multiline(&mut state.edit_draft).desired_rows(2));
                        ui.horizontal(|ui| {
                            if ui.button("Save").clicked() {
                                if edit_comment_text(markers, id, &state.edit_draft) {
                                    outcome.changed = true;
                                }
                                state.editing_id = None;
                                state.edit_draft.clear();
                            }
                            if ui.button("Cancel").clicked() {
                                state.editing_id = None;
                                state.edit_draft.clear();
                            }
                        });
                    } else {
                        ui.label(marker.comment.as_deref().unwrap_or(&marker.label));
                    }
                    if let Some(replies) = &marker.replies {
                        for reply in replies {
                            ui.weak(format!("{}: {}", reply.author, reply.text));
                        }
                    }
                    if state.replying_id.as_deref() == Some(id.as_str()) {
                        ui.add(egui::TextEdit::multiline(&mut state.reply_draft).desired_rows(1));
                        ui.horizontal(|ui| {
                            if ui.button("Send reply").clicked() {
                                let reply_id = crate::project_io::fresh_id("reply");
                                if reply_to_comment(
                                    markers,
                                    id,
                                    author_or_default(author.as_str()),
                                    &state.reply_draft,
                                    reply_id,
                                    now_millis(),
                                ) {
                                    outcome.changed = true;
                                }
                                state.replying_id = None;
                                state.reply_draft.clear();
                            }
                            if ui.button("Cancel").clicked() {
                                state.replying_id = None;
                                state.reply_draft.clear();
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        let resolved = comment_status(&marker) == STATUS_RESOLVED;
                        if ui.button(if resolved { "Reopen" } else { "Resolve" }).clicked()
                            && set_comment_status(
                                markers,
                                id,
                                if resolved { STATUS_OPEN } else { STATUS_RESOLVED },
                            )
                        {
                            outcome.changed = true;
                        }
                        if ui.button("Reply").clicked() {
                            state.replying_id = Some(id.clone());
                            state.reply_draft.clear();
                        }
                        if ui.button("Edit").clicked() {
                            state.editing_id = Some(id.clone());
                            state.edit_draft =
                                marker.comment.clone().unwrap_or_else(|| marker.label.clone());
                        }
                        if ui.button("Delete").clicked() && delete_comment(markers, id) {
                            outcome.changed = true;
                        }
                    });
                });
            }
        });
    ui.separator();
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.comment_draft)
                .hint_text("New comment at the playhead")
                .desired_width(260.0),
        );
        if ui.button("Add comment").clicked() {
            let id = crate::project_io::fresh_id("comment");
            if add_comment(
                markers,
                playhead_sec.max(0.0),
                &state.comment_draft,
                author_or_default(author.as_str()),
                id,
                now_millis(),
            )
            .is_some()
            {
                outcome.changed = true;
                state.comment_draft.clear();
            }
        }
    });
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn mk(time: f64, extra: Value) -> model::Marker {
        let mut value = json!({
            "id": format!("m{time}"),
            "time": time,
            "label": format!("M{time}"),
            "color": "#3b82f6",
        });
        if let (Some(obj), Value::Object(overrides)) = (value.as_object_mut(), extra) {
            for (key, override_value) in overrides {
                obj.insert(key, override_value);
            }
        }
        serde_json::from_value(value).expect("marker parses")
    }

    fn plain(time: f64) -> model::Marker {
        mk(time, Value::Null)
    }

    fn reply(id: &str, author: &str, text: &str, created_at: i64) -> model::ReviewReply {
        model::ReviewReply {
            id: id.to_string(),
            author: author.to_string(),
            text: text.to_string(),
            created_at,
            extra: Default::default(),
        }
    }

    fn review_list() -> Vec<model::Marker> {
        vec![
            mk(
                2.0,
                json!({
                    "author": "Ana",
                    "comment": "Say \"hello\",\nthen cut",
                    "status": "resolved",
                    "createdAt": 1_767_312_000_000_i64,
                }),
            ),
            mk(
                1.0,
                json!({
                    "author": "Ben",
                    "label": "Logo",
                    "replies": [{"id": "r", "author": "Ana", "text": "Will do", "createdAt": 1}],
                }),
            ),
            plain(9.0),
        ]
    }

    #[test]
    fn review_comment_model_helpers_match_web() {
        // isReviewComment: author or status only.
        assert!(!is_review_comment(&plain(1.0)));
        assert!(is_review_comment(&mk(1.0, json!({"author": "Ana"}))));
        assert!(is_review_comment(&mk(1.0, json!({"status": "resolved"}))));

        // Summary counts open/resolved/replies.
        let list = vec![
            plain(1.0),
            mk(
                2.0,
                json!({"author": "A", "replies": [{"id": "r", "author": "B", "text": "ok", "createdAt": 1}]}),
            ),
            mk(3.0, json!({"author": "A", "status": "resolved"})),
        ];
        assert_eq!(
            review_summary(&list),
            ReviewSummary {
                total: 2,
                open: 1,
                resolved: 1,
                replies: 1,
            }
        );

        // next/prev are strict and can skip resolved.
        let list = vec![
            mk(1.0, json!({"author": "A"})),
            mk(2.0, json!({"author": "A", "status": "resolved"})),
            mk(3.0, json!({"author": "A"})),
            plain(2.5),
        ];
        assert_eq!(next_review_comment(&list, 1.0, false).map(|m| m.time), Some(2.0));
        assert_eq!(next_review_comment(&list, 1.0, true).map(|m| m.time), Some(3.0));
        assert_eq!(prev_review_comment(&list, 3.0, false).map(|m| m.time), Some(2.0));
        assert_eq!(prev_review_comment(&list, 3.0, true).map(|m| m.time), Some(1.0));
        assert_eq!(next_review_comment(&list, 3.0, false), None);
    }

    #[test]
    fn append_reply_returns_a_new_thread_and_leaves_the_marker_alone() {
        let marker = mk(1.0, json!({"author": "A"}));
        let replies = append_reply(&marker, "B", "done", || "r1".to_string(), 99);
        assert_eq!(replies, vec![reply("r1", "B", "done", 99)]);
        assert!(marker.replies.is_none());
    }

    #[test]
    fn comment_title_first_line_trimmed_to_forty() {
        assert_eq!(comment_title("Fix cut"), "Fix cut");
        assert_eq!(comment_title("  first line  \nsecond"), "first line");
        assert_eq!(comment_title(""), "Comment");
        let forty = "a".repeat(40);
        assert_eq!(comment_title(&forty), forty);
        let title = comment_title(&"b".repeat(41));
        assert_eq!(title.chars().count(), 40);
        assert!(title.ends_with('\u{2026}'));
    }

    #[test]
    fn marker_frame_rate_keeps_full_timebase_and_drops_for_ntsc() {
        let rate = marker_frame_rate(29.97, None);
        assert_eq!((rate.nominal, rate.drop_frame), (30, true));
        let rate = marker_frame_rate(59.94, None);
        assert_eq!((rate.nominal, rate.drop_frame), (60, true));
        let rate = marker_frame_rate(30.0, None);
        assert_eq!((rate.nominal, rate.drop_frame), (30, false));
        let rate = marker_frame_rate(29.97, Some(false));
        assert_eq!((rate.nominal, rate.drop_frame), (30, false));
        let rate = marker_frame_rate(25.0, Some(true));
        assert_eq!((rate.nominal, rate.drop_frame), (25, false));
        // Drop-frame at one minute skips labels 00/01.
        let rate = marker_frame_rate(29.97, None);
        assert_eq!(frames_to_timecode(1800, &rate), "00:01:00;02");
    }

    #[test]
    fn iso_date_round_trips_epoch_millis() {
        assert_eq!(iso_utc_millis(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_utc_millis(1_767_312_000_000), "2026-01-02T00:00:00.000Z");
        assert_eq!(iso_date(None), "");
        assert_eq!(
            parse_iso_millis("2026-01-02T00:00:00.000Z"),
            Some(1_767_312_000_000)
        );
        assert_eq!(parse_iso_millis("2026-01-02"), Some(1_767_312_000_000));
        assert_eq!(parse_iso_millis("not a date"), None);
    }

    #[test]
    fn review_csv_exports_comments_only_ordered_with_thread_flattened() {
        let csv = review_comments_csv(&review_list(), 30.0, ReviewCsvOptions::default());
        let rows = parse_delimited(&csv, ',');
        assert_eq!(
            rows[0],
            REVIEW_CSV_COLUMNS
                .iter()
                .map(|column| column.to_string())
                .collect::<Vec<_>>()
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(
            rows[1],
            vec!["00:00:01:00", "Ben", "Logo", "open", "", "Ana: Will do"]
        );
        assert_eq!(
            rows[2][..4].iter().map(String::as_str).collect::<Vec<_>>(),
            vec!["00:00:02:00", "Ana", "Say \"hello\",\nthen cut", "resolved"]
        );
        assert_eq!(rows[2][4], "2026-01-02T00:00:00.000Z");
    }

    #[test]
    fn review_csv_includes_plain_markers_on_request() {
        let options = ReviewCsvOptions {
            include_markers: true,
            ..Default::default()
        };
        assert_eq!(
            parse_delimited(&review_comments_csv(&review_list(), 30.0, options), ',').len(),
            4
        );
    }

    #[test]
    fn review_csv_round_trips_through_the_importer() {
        let csv = review_comments_csv(&review_list(), 30.0, ReviewCsvOptions::default());
        let result = parse_review_csv(&csv, 30.0);
        assert_eq!(result.skipped, vec![]);
        assert_eq!(
            result
                .comments
                .iter()
                .map(|c| (c.time, c.author.as_str(), c.status.as_str()))
                .collect::<Vec<_>>(),
            vec![(1.0, "Ben", "open"), (2.0, "Ana", "resolved")]
        );
        assert_eq!(
            result.comments[0].replies,
            vec![ImportedReply {
                author: "Ana".to_string(),
                text: "Will do".to_string(),
            }]
        );
        assert_eq!(result.comments[1].text, "Say \"hello\",\nthen cut");
        assert_eq!(result.comments[1].created_at, Some(1_767_312_000_000));
    }

    #[test]
    fn review_csv_import_reads_header_aliases_and_delimiters() {
        let result = parse_review_csv(
            "Timecode,Author,Comment\n00:00:05:15,Jo,Tighten this\n00:01:00:00,Kim,Color pop",
            30.0,
        );
        assert_eq!(result.skipped, vec![]);
        assert_eq!(
            result
                .comments
                .iter()
                .map(|c| (c.time, c.author.as_str(), c.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(5.5, "Jo", "Tighten this"), (60.0, "Kim", "Color pop")]
        );
        let tab = parse_review_csv(
            "Comment\tTime Code\tName\tCompleted\nFix\t00:00:01:00\tJo\ttrue",
            25.0,
        );
        assert_eq!(
            tab.comments,
            vec![ImportedReviewComment {
                time: 1.0,
                author: "Jo".to_string(),
                text: "Fix".to_string(),
                status: "resolved".to_string(),
                created_at: None,
                replies: vec![],
            }]
        );
        assert_eq!(
            parse_review_csv("Timecode;Author;Comment\n00:00:02:00;Jo;Hi", 30.0).comments[0].time,
            2.0
        );
    }

    #[test]
    fn review_csv_import_without_header_reads_three_columns() {
        let result = parse_review_csv("00:00:03:00,Jo,Hello", 30.0);
        assert_eq!(
            result.comments,
            vec![ImportedReviewComment {
                time: 3.0,
                author: "Jo".to_string(),
                text: "Hello".to_string(),
                status: "open".to_string(),
                created_at: None,
                replies: vec![],
            }]
        );
    }

    #[test]
    fn review_csv_import_skips_unreadable_rows_with_one_based_numbers() {
        let result = parse_review_csv(
            "Timecode,Author,Comment\nnot-a-time,Jo,Hi\n00:00:01:00,Jo,\n00:00:02:00,,Ok",
            30.0,
        );
        assert_eq!(result.comments.len(), 1);
        assert_eq!(result.comments[0].author, "Reviewer");
        assert_eq!(
            result.skipped.iter().map(|s| s.row).collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(result.skipped[0].reason, "Unreadable timecode \"not-a-time\"");
        assert_eq!(result.skipped[1].reason, "Empty comment");
    }

    #[test]
    fn review_csv_import_strips_bom_and_handles_crlf() {
        let result = parse_review_csv(
            "\u{feff}Timecode,Author,Comment\r\n00:00:01:00,Jo,Hi\r\n",
            30.0,
        );
        assert_eq!(result.comments.len(), 1);
    }

    #[test]
    fn parse_review_time_handles_web_formats() {
        assert_eq!(parse_review_time("12.5", 30.0), Some(12.5));
        assert_eq!(parse_review_time("1:30", 30.0), Some(90.0));
        assert_eq!(parse_review_time("1:02:03", 30.0), Some(3723.0));
        let millis = parse_review_time("00:00:01.500", 30.0).expect("millisecond fraction");
        assert!((millis - 1.5).abs() < 1e-3);
        assert_eq!(parse_review_time("garbage", 30.0), None);
        assert_eq!(parse_review_time("", 30.0), None);
    }
    #[test]
    fn comment_commands_add_reply_edit_resolve_delete_and_resolve_all() {
        let mut markers: Vec<model::Marker> = Vec::new();
        assert_eq!(add_comment(&mut markers, 2.0, "   ", "Ana", "cm-1", 5), None);
        assert_eq!(
            add_comment(&mut markers, -1.0, " Fix cut ", " Ana ", "cm-1", 5),
            Some("cm-1".to_string())
        );
        let marker = &markers[0];
        assert_eq!(marker.time, 0.0);
        assert_eq!(marker.label, "Fix cut");
        assert_eq!(marker.comment.as_deref(), Some("Fix cut"));
        assert_eq!(marker.author.as_deref(), Some("Ana"));
        assert_eq!(marker.status.as_deref(), Some("open"));
        assert_eq!(marker.kind.as_deref(), Some("comment"));
        assert_eq!(marker.created_at, Some(5));
        assert_eq!(marker.color, OPEN_COMMENT_COLOR);
        assert_eq!(marker.replies, None);

        assert!(!reply_to_comment(&mut markers, "missing", "B", "x", "r0", 6));
        assert!(!reply_to_comment(&mut markers, "cm-1", "B", "  ", "r0", 6));
        assert!(reply_to_comment(&mut markers, "cm-1", "B", "done", "r0", 6));
        assert_eq!(markers[0].replies, Some(vec![reply("r0", "B", "done", 6)]));

        assert!(!edit_comment_text(&mut markers, "cm-1", " "));
        assert!(edit_comment_text(&mut markers, "cm-1", "Fix it now"));
        assert_eq!(markers[0].label, "Fix it now");

        assert!(set_comment_status(&mut markers, "cm-1", STATUS_RESOLVED));
        assert_eq!(markers[0].status.as_deref(), Some("resolved"));
        assert_eq!(markers[0].color, RESOLVED_COMMENT_COLOR);
        assert!(set_comment_status(&mut markers, "cm-1", STATUS_OPEN));
        assert_eq!(markers[0].color, OPEN_COMMENT_COLOR);

        markers.push(mk(3.0, json!({"author": "C"})));
        markers.push(mk(4.0, json!({"author": "D", "status": "resolved"})));
        assert_eq!(resolve_all_comments(&mut markers), 2);

        assert!(delete_comment(&mut markers, "cm-1"));
        assert!(!delete_comment(&mut markers, "cm-1"));
        assert_eq!(author_or_default("  "), "Me");
        assert_eq!(author_or_default(" Ada "), "Ada");
    }

    #[test]
    fn render_comments_panel_smoke() {
        let ctx = egui::Context::default();
        let mut state = CommentsPanelState::default();
        let mut markers = vec![mk(
            1.0,
            json!({"author": "Ana", "comment": "Fix", "status": "open"}),
        )];
        let mut author = "Ada".to_string();
        let mut outcome = CommentsPanelOutcome::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                outcome = render_comments_panel(ui, &mut state, &mut markers, 2.0, 30.0, &mut author);
            });
        });
        // No input: the panel renders but mutates nothing.
        assert_eq!(outcome, CommentsPanelOutcome::default());
        assert_eq!(markers.len(), 1);
    }
}
