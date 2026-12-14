//! Panic hook for the native editor (T629).
//!
//! [`install_crash_hook`] (called once, first thing in `main`) replaces
//! the process panic hook with one that appends a timestamped entry —
//! panic message, panicking thread name, location and a forcibly
//! captured backtrace — to
//! `%APPDATA%/OpenEditorNative/crashes/crash.log`, then chains the
//! previously installed hook so the default stderr report still happens.
//! Logging is strictly best-effort: creating the directory or appending
//! may fail silently (`let _ = ...`), and the whole format+append
//! stretch runs inside `catch_unwind` (T847/H3) with the previous hook
//! invoked unconditionally afterwards, so a broken/unwritable crash
//! dir — or any panic inside the writer itself — can never mask the
//! original panic or suppress the chained report.
//!
//! Path and entry formatting are pure functions ([`crash_log_path`],
//! [`format_crash_entry`], [`format_crash_entry_with_thread`]) over
//! caller-supplied values, so they are unit testable without mutating
//! process environment or installing a hook.
//!
//! Rotation policy (T821): the log is bounded. Before each append the
//! writer stats the file; if `size + entry_len` would exceed
//! [`MAX_CRASH_LOG_BYTES`] (1 MiB), the log is renamed to
//! `crash.log.1`, replacing any previous backup (the single generation
//! counted by [`CRASH_LOG_BACKUP_COUNT`]), and the new entry starts a
//! fresh `crash.log`. Rotation is best-effort like the append itself:
//! stat/rename failures (missing file, permissions, a directory in the
//! log's place) skip rotation and the append is still attempted, so a
//! crash is never lost because rotation failed. A single entry larger
//! than the cap is written whole to the fresh log (never truncated);
//! the next append then rotates it away. Concurrent writers can race
//! the stat/rename; a lost race only degrades to appending to the
//! existing file.
//!
//! Support bundle (T893): [`export_crash_bundle`] assembles a single
//! shareable text file from the current crash log plus its `.1`
//! backup (when present), under a small header (title, generated
//! timestamp, log path and size, plus the [`system_info_lines`]
//! system-context lines added by T1006). A missing log still produces a
//! bundle carrying a `no crash log recorded` placeholder; unreadable
//! logs/backups and other IO failures are returned as `Err(String)`
//! rather than panicking, so callers can surface them in UI.

use std::backtrace::Backtrace;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Per-app directory appended to `%APPDATA%` / `$XDG_CONFIG_HOME`.
pub const APP_DIR_NAME: &str = "OpenEditorNative";

/// Directory inside [`APP_DIR_NAME`] holding crash logs.
pub const CRASH_DIR_NAME: &str = "crashes";

/// Crash log file name inside [`CRASH_DIR_NAME`].
pub const CRASH_LOG_FILE_NAME: &str = "crash.log";

/// Maximum crash-log size in bytes (1 MiB) before rotation; see the
/// rotation policy in the module docs.
pub const MAX_CRASH_LOG_BYTES: u64 = 1_048_576;

/// Number of rotated backup generations kept: exactly one, at
/// `crash.log.1`. Each new rotation replaces the previous backup.
pub const CRASH_LOG_BACKUP_COUNT: u32 = 1;

/// Suffix appended to the log file name for its single rotated backup.
const CRASH_LOG_BACKUP_SUFFIX: &str = ".1";

/// Environment variable naming the roving app-data directory on Windows.
const APPDATA_ENV: &str = "APPDATA";
/// Environment variable naming the XDG config directory (non-Windows).
const XDG_CONFIG_HOME_ENV: &str = "XDG_CONFIG_HOME";
/// Environment variable naming the user's home directory (last fallback).
const HOME_ENV: &str = "HOME";
/// Environment variable gating backtraces in panic reports.
const RUST_BACKTRACE_ENV: &str = "RUST_BACKTRACE";

static INSTALLED: AtomicBool = AtomicBool::new(false);

/// Install the crash-logging panic hook. Call once at startup, before
/// any work that might panic; later calls are no-ops.
///
/// The previous hook (usually the std default) is chained after the log
/// append, so panics are still reported to stderr exactly as before.
/// The format+append stretch is `catch_unwind`-guarded and the
/// previous hook runs unconditionally afterwards (T847/H3).
pub fn install_crash_hook() {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let previous = std::panic::take_hook();
    let path = crash_log_path(|key| std::env::var(key).ok());
    std::panic::set_hook(Box::new(move |info| {
        // T847/H3 self-guard: `catch_unwind` around the whole
        // format+append stretch (legal here: the hook runs during the
        // panicking thread's unwind, and catching inside the hook
        // stops a writer panic from double-panicking / aborting or
        // recursing into this hook). `previous(info)` below is
        // outside and unconditional, so it runs even if the writer
        // panics. Best-effort `let _ =` semantics are kept inside.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let message = if let Some(text) = info.payload().downcast_ref::<&str>() {
                (*text).to_owned()
            } else if let Some(text) = info.payload().downcast_ref::<String>() {
                text.clone()
            } else {
                // Non-string payload (e.g. `panic_any`): keep the full
                // default rendering rather than losing the message.
                info.to_string()
            };
            let location = info
                .location()
                .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()));
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            let entry = format_crash_entry_with_thread(
                &format_unix_timestamp_utc(now.as_secs(), now.subsec_millis()),
                &current_thread_name(),
                &message,
                location.as_deref(),
                // T847/H2: `force_capture()`, not `capture()` —
                // `capture()` is a no-op when neither
                // `RUST_BACKTRACE` nor `RUST_LIB_BACKTRACE` is set
                // (the normal end-user launch), while
                // `force_capture()` always captures. The cost is
                // paid only on the panic path, in a dying thread.
                &Backtrace::force_capture().to_string(),
            );
            // Best effort only: a failed append must never panic
            // inside the panic hook (and is now also caught above).
            let _ = append_crash_entry(&path, &entry);
        }));
        previous(info);
    }));
}

/// Crash log location, resolved purely from an injected environment
/// lookup (`get_env` maps a variable name to its value, e.g.
/// `|key| std::env::var(key).ok()`). Empty/whitespace values count as
/// unset. Precedence:
///
/// 1. `%APPDATA%/OpenEditorNative/crashes/crash.log`
/// 2. `$XDG_CONFIG_HOME/OpenEditorNative/crashes/crash.log`
/// 3. `$HOME/.config/OpenEditorNative/crashes/crash.log`
/// 4. `.config/OpenEditorNative/crashes/crash.log` (relative last resort)
pub fn crash_log_path<F>(get_env: F) -> PathBuf
where
    F: Fn(&str) -> Option<String>,
{
    let clean = |key: &str| {
        get_env(key)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let tail = || PathBuf::from(APP_DIR_NAME).join(CRASH_DIR_NAME).join(CRASH_LOG_FILE_NAME);
    if let Some(appdata) = clean(APPDATA_ENV) {
        return appdata.join(tail());
    }
    if let Some(xdg) = clean(XDG_CONFIG_HOME_ENV) {
        return xdg.join(tail());
    }
    if let Some(home) = clean(HOME_ENV) {
        return home.join(".config").join(tail());
    }
    PathBuf::from(".config").join(tail())
}

/// Format one crash-log entry, including the panicking thread's
/// name. Pure: the caller supplies the timestamp string, thread
/// name, panic message, optional `file:line:column` location and
/// backtrace text. The result always ends with exactly one `\n`.
///
/// Layout (T847/H1; the first two lines are unchanged from the
/// pre-thread format, so message-on-line-2 log readers still work):
///
/// ```text
/// --- crash <timestamp> ---
/// <message>
/// thread: <name>
/// location: <file:line:column>   (only when non-blank)
/// backtrace:                      (only when non-blank)
/// <backtrace>
/// ```
///
/// - Blank `timestamp`/`message` fall back to `unknown-time` /
///   `(unknown panic message)`; surrounding whitespace is trimmed.
/// - `thread_name` is sanitized to a single line (control chars —
///   including newlines — become spaces, whitespace runs collapse,
///   ends are trimmed); a blank result falls back to `<unnamed>`
///   (see `sanitize_thread_name`).
/// - `location` is emitted only when non-blank after trimming.
/// - `backtrace` is emitted (trimmed) only when non-blank. The hook
///   now passes a `Backtrace::force_capture()` rendering, so this is
///   no longer gated on `RUST_BACKTRACE`; whatever `Backtrace`
///   rendered (possibly empty on unsupported platforms) is still
///   recorded verbatim by this pure formatter.
pub fn format_crash_entry_with_thread(
    timestamp: &str,
    thread_name: &str,
    message: &str,
    location: Option<&str>,
    backtrace: &str,
) -> String {
    let timestamp = non_blank(timestamp, "unknown-time");
    let message = non_blank(message, "(unknown panic message)");
    let thread_name = sanitize_thread_name(thread_name);
    let mut entry = format!("--- crash {timestamp} ---\n{message}\n");
    entry.push_str(&format!("thread: {thread_name}\n"));
    if let Some(location) = location.map(str::trim).filter(|value| !value.is_empty()) {
        entry.push_str(&format!("location: {location}\n"));
    }
    let backtrace = backtrace.trim();
    if !backtrace.is_empty() {
        entry.push_str("backtrace:\n");
        entry.push_str(backtrace);
        entry.push('\n');
    }
    entry
}

/// Format one crash-log entry, delegating to
/// [`format_crash_entry_with_thread`] with the current thread's
/// name (`current_thread_name`).
///
/// Signature preserved verbatim (T847 additive design): grep found
/// no external callers of this function (`crash.rs` internals/tests
/// only; external users are `crash_log_path` in `about.rs` and
/// `install_crash_hook` in `main.rs`), but keeping it avoids any
/// breakage and keeps non-hook callers on the same format. Its
/// output now carries a `thread:` line naming the calling thread
/// (`<unnamed>` when the thread has no name).
pub fn format_crash_entry(
    timestamp: &str,
    message: &str,
    location: Option<&str>,
    backtrace: &str,
) -> String {
    format_crash_entry_with_thread(
        timestamp,
        &current_thread_name(),
        message,
        location,
        backtrace,
    )
}

/// Current thread's name, sanitized for single-line embedding:
/// `std::thread::current().name().unwrap_or("<unnamed>")`, then
/// `sanitize_thread_name` (blank also becomes `<unnamed>`).
fn current_thread_name() -> String {
    sanitize_thread_name(std::thread::current().name().unwrap_or("<unnamed>"))
}

/// Sanitize a thread name for the `thread:` log line: control
/// characters (including `\n`/`\r`/`\t`) become spaces, whitespace
/// runs collapse to single spaces and ends are trimmed, so the
/// result is always exactly one physical line with no log-line
/// injection. Empty/blank input becomes `<unnamed>`.
fn sanitize_thread_name(raw: &str) -> String {
    let single_line: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cleaned = single_line
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        "<unnamed>".to_owned()
    } else {
        cleaned
    }
}

fn non_blank<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    }
}

/// Path of `path`'s single rotated backup (`<path>.1`).
fn crash_log_backup_path(path: &Path) -> PathBuf {
    let mut backup = path.as_os_str().to_owned();
    backup.push(CRASH_LOG_BACKUP_SUFFIX);
    PathBuf::from(backup)
}

/// Rotate the crash log at `path` to its `crash.log.1` backup when
/// appending `incoming_len` bytes would take it past
/// [`MAX_CRASH_LOG_BYTES`]; returns `true` iff the log was renamed.
///
/// Pure-ish filesystem helper (no environment/clock access), so it is
/// testable outside the panic hook. Returns `false` without rotating
/// when the file is missing/unreadable, is not a regular file (e.g. a
/// directory sits at the log path), or the append fits under the cap
/// (`size + incoming_len <= MAX_CRASH_LOG_BYTES`, saturating). An
/// existing backup is removed first so the rename replaces it even on
/// platforms whose rename will not overwrite (Windows). All errors are
/// swallowed: this never panics, keeping it safe to call from the
/// panic hook via `append_crash_entry`.
pub fn rotate_crash_log_if_needed(path: &Path, incoming_len: u64) -> bool {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => return false,
    };
    if !metadata.is_file() {
        return false;
    }
    if metadata.len().saturating_add(incoming_len) <= MAX_CRASH_LOG_BYTES {
        return false;
    }
    let backup = crash_log_backup_path(path);
    let _ = std::fs::remove_file(&backup);
    std::fs::rename(path, &backup).is_ok()
}

/// Append `entry` to `path`, creating parent directories first and
/// rotating the existing log first when this entry would exceed
/// [`MAX_CRASH_LOG_BYTES`]. Rotation's outcome is ignored: a failed
/// rotation still attempts the append rather than losing the crash.
/// Errors are returned for the caller to ignore (best effort).
fn append_crash_entry(path: &Path, entry: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    // The caller has already formatted the entry (the hook does so
    // before calling), so its length here is the exact byte count
    // about to be written — no second formatting pass is needed.
    let _ = rotate_crash_log_if_needed(path, entry.len() as u64);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(entry.as_bytes())
}

/// Civil calendar fields `(year, month, day, hour, minute, second)`
/// for Unix epoch seconds, in UTC (no chrono dependency, so this is a
/// small civil-from-days conversion).
fn civil_from_unix_secs(epoch_secs: u64) -> (i64, u32, u32, u64, u64, u64) {
    let days = (epoch_secs / 86_400) as i64;
    let secs_of_day = epoch_secs % 86_400;
    let (hour, minute, second) = (
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    );

    // Civil-from-days (Howard Hinnant's algorithm); `days` is
    // non-negative here, so the era branch simplifies.
    let z = days + 719_468;
    let era = z / 146_097;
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

    (year, month as u32, day as u32, hour, minute, second)
}

/// Format Unix epoch seconds + milliseconds as UTC
/// `YYYY-MM-DDTHH:MM:SS.mmmZ`. `millis` is taken modulo 1000.
fn format_unix_timestamp_utc(epoch_secs: u64, millis: u32) -> String {
    let (year, month, day, hour, minute, second) = civil_from_unix_secs(epoch_secs);
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z",
        millis % 1000
    )
}

/// File name for a crash support bundle generated at `unix_secs`:
/// `openeditor-crash-YYYYMMDD-HHMMSS.txt` (UTC). Pure: derived only
/// from the civil conversion shared with `format_unix_timestamp_utc`,
/// so the name contains nothing but that fixed prefix, digits,
/// `-` separators and `.txt` — safe to embed in a path on any
/// filesystem without further sanitization.
pub fn crash_bundle_file_name(unix_secs: u64) -> String {
    let (year, month, day, hour, minute, second) = civil_from_unix_secs(unix_secs);
    format!(
        "openeditor-crash-{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}.txt"
    )
}

/// Operating-system label for [`system_info_lines`], selected by
/// `cfg!` in the same small-match style as `about.rs`'s
/// `platform_label` helpers: `windows` / `macos` / `linux`, else
/// `other`.
fn target_os_label() -> &'static str {
    match (
        cfg!(target_os = "windows"),
        cfg!(target_os = "macos"),
        cfg!(target_os = "linux"),
    ) {
        (true, _, _) => "windows",
        (_, true, _) => "macos",
        (_, _, true) => "linux",
        _ => "other",
    }
}

/// CPU-architecture label for [`system_info_lines`], selected by
/// `cfg!` (same pattern as `target_os_label`): `x86_64` /
/// `aarch64`, else `other`.
fn target_arch_label() -> &'static str {
    match (
        cfg!(target_arch = "x86_64"),
        cfg!(target_arch = "aarch64"),
    ) {
        (true, _) => "x86_64",
        (_, true) => "aarch64",
        _ => "other",
    }
}

/// Label for the `RUST_BACKTRACE` value in [`system_info_lines`]:
/// `unset` when absent, verbatim `1` / `full` for those recognized
/// values, and `other:<value>` (control chars become spaces, ends
/// trimmed, truncated to 16 chars with a trailing `...` when longer)
/// for anything else, so an arbitrary env value can neither forge
/// extra bundle lines nor bloat the header. Pure over the raw value.
fn rust_backtrace_label(raw: Option<&str>) -> String {
    match raw {
        None => "unset".to_owned(),
        Some("1") => "1".to_owned(),
        Some("full") => "full".to_owned(),
        Some(other) => {
            let cleaned: String = other
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .trim()
                .to_owned();
            let truncated: String = cleaned.chars().take(16).collect();
            if cleaned.chars().count() > 16 {
                format!("other:{truncated}...")
            } else {
                format!("other:{truncated}")
            }
        }
    }
}

/// System-info lines for the crash-bundle header (T1006): stable
/// `key: value` lines identifying the build and runtime context a
/// support bundle was generated in — app version
/// (`env!("CARGO_PKG_VERSION")`), OS/architecture (`cfg!`, same
/// small-match pattern as `about.rs`'s `platform_label`), pointer
/// width (`usize::BITS`), the `RUST_BACKTRACE` setting (see
/// `rust_backtrace_label`) and whether the crash hook is currently
/// installed (the `INSTALLED` atomic).
///
/// Pure-ish: no IO and no clock; the only runtime reads are the
/// `RUST_BACKTRACE` environment variable and the `INSTALLED` atomic,
/// so the lines are deterministic apart from those two. Each line is
/// exactly one physical line (no embedded newlines).
pub fn system_info_lines() -> Vec<String> {
    vec![
        format!("app version: {}", env!("CARGO_PKG_VERSION")),
        format!("os: {}", target_os_label()),
        format!("arch: {}", target_arch_label()),
        format!("pointer width: {}", usize::BITS),
        format!(
            "{}: {}",
            RUST_BACKTRACE_ENV,
            rust_backtrace_label(std::env::var(RUST_BACKTRACE_ENV).ok().as_deref())
        ),
        format!(
            "crash hook installed: {}",
            INSTALLED.load(Ordering::SeqCst)
        ),
    ]
}

/// Assemble a shareable crash support bundle from the log at
/// `log_path` and write it into `dest_dir` (created with
/// `create_dir_all` when missing), returning the bundle path
/// (`dest_dir` joined with [`crash_bundle_file_name`] for now).
///
/// Layout:
///
/// ```text
/// OpenEditor Native crash bundle
/// generated: <YYYY-MM-DDTHH:MM:SS.mmmZ>
/// log path: <log_path display>
/// log size: <bytes> bytes
/// app version: <CARGO_PKG_VERSION>     (system-info lines, T1006)
/// os: <windows|macos|linux|other>
/// arch: <x86_64|aarch64|other>
/// pointer width: <usize::BITS>
/// RUST_BACKTRACE: <unset|1|full|other:...>
/// crash hook installed: <true|false>
/// --- crash log ---
/// <crash log content, verbatim>
/// --- crash log backup (.1) ---     (only when a backup exists)
/// <backup content, verbatim>
/// ```
///
/// A missing log is not an error: the bundle is still written with
/// header + a `no crash log recorded` placeholder line (and
/// `log size: 0 bytes`), which is itself useful diagnostics. A
/// missing backup simply omits its section; a present backup is
/// included regardless of whether the current log exists. A log
/// section whose content does not end in `\n` gets one appended so
/// the next separator can never merge into its last line; the log
/// bytes themselves are otherwise copied verbatim (read and written
/// as bytes, so non-UTF-8 content survives).
///
/// Never panics: destination creation, an unreadable log/backup
/// (any read error other than `NotFound`), and write failures all
/// return `Err(String)` naming the path and source error. A clock
/// reading before the Unix epoch falls back to the epoch, as in the
/// panic hook.
pub fn export_crash_bundle(log_path: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dest_dir).map_err(|e| {
        format!("creating crash bundle directory {}: {e}", dest_dir.display())
    })?;

    let log_content = match std::fs::read(log_path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(format!("reading crash log {}: {e}", log_path.display()));
        }
    };

    let backup_path = crash_log_backup_path(log_path);
    let backup_content = match std::fs::read(&backup_path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(format!("reading crash log backup {}: {e}", backup_path.display()));
        }
    };

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let generated = format_unix_timestamp_utc(now.as_secs(), now.subsec_millis());
    let log_size = log_content.as_ref().map_or(0, |bytes| bytes.len());

    let mut bundle = Vec::new();
    bundle.extend_from_slice(
        format!(
            "OpenEditor Native crash bundle\n\
             generated: {generated}\n\
             log path: {}\n\
             log size: {log_size} bytes\n",
            log_path.display()
        )
        .as_bytes(),
    );
    // T1006: system-info lines sit under the existing header lines
    // and before the log section, so existing header-line assertions
    // (`generated:` / `log path:` / `log size:`) still hold verbatim.
    for line in system_info_lines() {
        bundle.extend_from_slice(line.as_bytes());
        bundle.push(b'\n');
    }
    bundle.extend_from_slice(b"--- crash log ---\n");
    match &log_content {
        Some(bytes) => {
            bundle.extend_from_slice(bytes);
            if !bytes.is_empty() && !bytes.ends_with(b"\n") {
                bundle.push(b'\n');
            }
        }
        None => bundle.extend_from_slice(b"no crash log recorded\n"),
    }
    if let Some(bytes) = &backup_content {
        bundle.extend_from_slice(b"--- crash log backup (.1) ---\n");
        bundle.extend_from_slice(bytes);
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            bundle.push(b'\n');
        }
    }

    let dest_path = dest_dir.join(crash_bundle_file_name(now.as_secs()));
    std::fs::write(&dest_path, &bundle).map_err(|e| {
        format!("writing crash bundle {}: {e}", dest_path.display())
    })?;
    Ok(dest_path)
}

// -- Toasts (T1758, AUDIT-LAYOUT-3x §3.2.3) -----------------------------------
//
// Toast core only. Per the audit, user feedback today has exactly one
// channel — the `status_line` string — and `toast` appears nowhere in
// the native editor, so this section adds the queue/render core
// without changing any existing behaviour.
//
// App-mount follow-up (not done here; this task is confined to
// `crash.rs`): `NativeEditorApp` in `app.rs` should own a
// `toasts: ToastQueue` field, push toasts from the action handlers
// that currently only set `status_line` (keeping the status line as
// the persistent text channel), supply `now_unix_secs` from
// `SystemTime::now()` at the call site, and call
// [`render_toasts`] once per frame. Until that mount lands nothing
// calls this code. `render_toasts` is pure with respect to the
// clock: the caller passes `now_unix_secs` in, so tests drive it
// with a fake `now`.

/// Maximum number of toasts a [`ToastQueue`] retains; pushing past
/// the cap drops the oldest toast.
pub const MAX_TOASTS: usize = 5;

/// Severity of a [`Toast`], driving its [`label`](ToastSeverity::label)
/// and [`color`](ToastSeverity::color) in the rendered stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastSeverity {
    Info,
    Success,
    Warning,
    Error,
}

impl ToastSeverity {
    /// Short heading shown before the toast message: `"Info"`,
    /// `"Success"`, `"Warning"` or `"Error"`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "Info",
            Self::Success => "Success",
            Self::Warning => "Warning",
            Self::Error => "Error",
        }
    }

    /// Colour of the severity label. Constructors mirror proven
    /// crate usage: `Color32::from_rgb` for Info/Success/Warning
    /// (`ai_chat.rs` `ToolCallStatus::color`, `ai_settings.rs`
    /// warning label) and `Color32::RED` for Error (`ai_chat.rs`
    /// Failed status).
    pub fn color(self) -> egui::Color32 {
        match self {
            Self::Info => egui::Color32::from_rgb(80, 140, 220),
            Self::Success => egui::Color32::from_rgb(62, 160, 84),
            Self::Warning => egui::Color32::from_rgb(0xE5, 0xB5, 0x44),
            Self::Error => egui::Color32::RED,
        }
    }
}

/// One notification: a severity, message text, creation time and
/// time-to-live, both in Unix seconds. A `ttl_secs <= 0` means the
/// toast is sticky and never expires on its own (see
/// [`is_expired`](Toast::is_expired)); it leaves the queue only via
/// dismissal, [`ToastQueue::clear`], or cap eviction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub severity: ToastSeverity,
    pub message: String,
    pub created_unix_secs: i64,
    pub ttl_secs: i64,
}

impl Toast {
    /// Whether this toast has expired at `now_unix_secs`.
    ///
    /// Sticky toasts (`ttl_secs <= 0`) never expire. Otherwise the
    /// toast expires at `created_unix_secs + ttl_secs` (saturating):
    /// exactly at that second it is already expired, one second
    /// before it is still active, and a `now` before creation
    /// (clock skew) is not expired.
    pub fn is_expired(&self, now_unix_secs: i64) -> bool {
        if self.ttl_secs <= 0 {
            return false;
        }
        now_unix_secs >= self.created_unix_secs.saturating_add(self.ttl_secs)
    }
}

/// Bounded FIFO of toasts in insertion order, capped at
/// [`MAX_TOASTS`]. The store is private: read it through
/// [`active`](ToastQueue::active), mutate it through
/// [`push`](ToastQueue::push), [`prune`](ToastQueue::prune),
/// [`dismiss_at`](ToastQueue::dismiss_at) and
/// [`clear`](ToastQueue::clear).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToastQueue {
    toasts: Vec<Toast>,
}

impl ToastQueue {
    /// An empty queue.
    pub fn new() -> Self {
        Self { toasts: Vec::new() }
    }

    /// Number of stored toasts, including any already-expired ones
    /// not yet pruned.
    pub fn len(&self) -> usize {
        self.toasts.len()
    }

    /// Whether no toasts are stored.
    pub fn is_empty(&self) -> bool {
        self.toasts.is_empty()
    }

    /// Append a toast created at `now_unix_secs` with the given
    /// `ttl_secs` (`<= 0` = sticky, never expires).
    ///
    /// The message is trimmed before storing. A message that is
    /// empty after trimming is skipped: nothing is stored and
    /// `false` is returned. When the queue already holds
    /// [`MAX_TOASTS`] toasts the oldest is dropped to make room.
    /// Returns `true` iff the toast was stored. Expired stored
    /// toasts are not pruned here; call [`prune`](Self::prune) (or
    /// render, which prunes) to reclaim them.
    pub fn push(
        &mut self,
        severity: ToastSeverity,
        message: impl Into<String>,
        now_unix_secs: i64,
        ttl_secs: i64,
    ) -> bool {
        let message = message.into();
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self.toasts.len() >= MAX_TOASTS {
            self.toasts.remove(0);
        }
        self.toasts.push(Toast {
            severity,
            message: trimmed.to_owned(),
            created_unix_secs: now_unix_secs,
            ttl_secs,
        });
        true
    }

    /// The non-expired toasts at `now_unix_secs`, in insertion
    /// order. Pure query: expired stored toasts stay stored until
    /// [`prune`](Self::prune) removes them.
    pub fn active(&self, now_unix_secs: i64) -> Vec<&Toast> {
        self.toasts
            .iter()
            .filter(|toast| !toast.is_expired(now_unix_secs))
            .collect()
    }

    /// Remove every toast expired at `now_unix_secs`; returns how
    /// many were removed.
    pub fn prune(&mut self, now_unix_secs: i64) -> usize {
        let before = self.toasts.len();
        self.toasts.retain(|toast| !toast.is_expired(now_unix_secs));
        before - self.toasts.len()
    }

    /// Remove the `visible_index`-th *visible* (active) toast.
    ///
    /// `visible_index` counts only non-expired toasts, in the order
    /// [`active`](Self::active) returns them, and is mapped back to
    /// the stored toast at that visible position — expired stored
    /// toasts sitting between visible ones are skipped (and left
    /// stored). Returns `false`, leaving the queue unchanged, when
    /// `visible_index` is out of range.
    pub fn dismiss_at(&mut self, visible_index: usize, now_unix_secs: i64) -> bool {
        let mut visible = 0usize;
        for stored_index in 0..self.toasts.len() {
            if self.toasts[stored_index].is_expired(now_unix_secs) {
                continue;
            }
            if visible == visible_index {
                self.toasts.remove(stored_index);
                return true;
            }
            visible += 1;
        }
        false
    }

    /// Drop every stored toast, visible or expired alike.
    pub fn clear(&mut self) {
        self.toasts.clear();
    }
}

/// Render the active toasts of `queue` for one frame at
/// `now_unix_secs`.
///
/// First prunes expired toasts from `queue`, then — when anything
/// remains — shows a single bottom-right-anchored
/// [`egui::Window`] (id `"openeditor.toasts"`, anchored
/// `Align2::RIGHT_BOTTOM` with a `(-8, -8)` offset, mirroring the
/// `.id()` / `.anchor()` pattern of the template-preview window in
/// `templates.rs`; no `.frame(...)` is set because no `Frame` API
/// is proven anywhere in this crate) holding one row per active
/// toast: the severity's coloured
/// [`label`](ToastSeverity::label), the message, and a `×` dismiss
/// button. Clicked dismissals are collected while rendering and
/// applied to `queue` afterwards (last-clicked first, so visible
/// indices stay valid), mapping through
/// [`ToastQueue::dismiss_at`].
///
/// When the queue has non-sticky toasts a repaint is requested for
/// the soonest expiry so they leave on time even on an otherwise
/// idle frame loop. `now_unix_secs` is caller-supplied (see the
/// app-mount follow-up in the section docs above); this function
/// reads no clock itself.
pub fn render_toasts(ui_ctx: &egui::Context, queue: &mut ToastQueue, now_unix_secs: i64) {
    queue.prune(now_unix_secs);
    if queue.is_empty() {
        return;
    }
    if let Some(remaining) = queue
        .active(now_unix_secs)
        .iter()
        .filter(|toast| toast.ttl_secs > 0)
        .map(|toast| {
            toast
                .created_unix_secs
                .saturating_add(toast.ttl_secs)
                .saturating_sub(now_unix_secs)
        })
        .min()
    {
        ui_ctx.request_repaint_after(std::time::Duration::from_secs(remaining.max(1) as u64));
    }
    // Snapshot the visible rows so rendering never holds a borrow
    // of `queue` across the window closure that collects clicks.
    let visible: Vec<(ToastSeverity, String)> = queue
        .active(now_unix_secs)
        .into_iter()
        .map(|toast| (toast.severity, toast.message.clone()))
        .collect();
    let mut dismissals: Vec<usize> = Vec::new();
    egui::Window::new("Notifications")
        .id(egui::Id::new("openeditor.toasts"))
        .anchor(egui::Align2::RIGHT_BOTTOM, egui::Vec2::new(-8.0, -8.0))
        .default_width(320.0)
        .collapsible(false)
        .resizable(false)
        .show(ui_ctx, |ui| {
            for (visible_index, (severity, message)) in visible.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.colored_label(severity.color(), severity.label());
                    ui.label(message.as_str());
                    if ui.button("×").clicked() {
                        dismissals.push(visible_index);
                    }
                });
            }
        });
    for visible_index in dismissals.iter().rev() {
        queue.dismiss_at(*visible_index, now_unix_secs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_from<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    fn expected(base: &Path) -> PathBuf {
        base.join(APP_DIR_NAME).join(CRASH_DIR_NAME).join(CRASH_LOG_FILE_NAME)
    }

    #[test]
    fn path_uses_appdata_with_openeditornative_crashes_suffix() {
        let appdata = r"C:\Users\u\AppData\Roaming";
        assert_eq!(
            crash_log_path(env_from(&[("APPDATA", appdata)])),
            expected(Path::new(appdata))
        );
        // The exact expected tail, independent of the APP_DIR_NAME const.
        assert_eq!(
            crash_log_path(env_from(&[("APPDATA", appdata)])),
            Path::new(appdata)
                .join("OpenEditorNative")
                .join("crashes")
                .join("crash.log")
        );
    }

    #[test]
    fn path_trims_values_and_prefers_appdata_over_xdg_and_home() {
        assert_eq!(
            crash_log_path(env_from(&[
                ("APPDATA", "  /appdata  "),
                ("XDG_CONFIG_HOME", "/xdg"),
                ("HOME", "/home/u"),
            ])),
            expected(Path::new("/appdata"))
        );
    }

    #[test]
    fn path_falls_back_to_xdg_then_home_then_relative_config() {
        // Blank APPDATA counts as unset.
        assert_eq!(
            crash_log_path(env_from(&[
                ("APPDATA", "   "),
                ("XDG_CONFIG_HOME", "/xdg"),
                ("HOME", "/home/u"),
            ])),
            expected(Path::new("/xdg"))
        );
        assert_eq!(
            crash_log_path(env_from(&[("HOME", "/home/u")])),
            expected(&Path::new("/home/u").join(".config"))
        );
        assert_eq!(
            crash_log_path(env_from(&[])),
            expected(Path::new(".config"))
        );
    }

    // The three `format_entry_*` tests below exercise the old
    // delegating `format_crash_entry`, whose thread name comes from
    // `current_thread_name()`. libtest names each test thread after
    // the test (e.g. `crash::tests::format_entry_...` in CI), so the
    // expected `thread:` line must be composed from
    // `current_thread_name()` dynamically rather than hardcoded to
    // `<unnamed>`; explicit-name coverage lives in the
    // `format_with_thread_*` tests that follow.
    #[test]
    fn format_entry_with_location_and_backtrace() {
        let thread_name = current_thread_name();
        assert_eq!(
            format_crash_entry(
                "2026-12-14T01:02:03.004Z",
                "boom",
                Some("src/app.rs:10:5"),
                "0: foo\n1: bar",
            ),
            format!(
                "--- crash 2026-12-14T01:02:03.004Z ---\n\
                 boom\n\
                 thread: {thread_name}\n\
                 location: src/app.rs:10:5\n\
                 backtrace:\n\
                 0: foo\n\
                 1: bar\n"
            )
        );
    }

    #[test]
    fn format_entry_omits_blank_location_and_backtrace() {
        let expected = format!(
            "--- crash 2026-12-14T01:02:03.004Z ---\nboom\nthread: {}\n",
            current_thread_name()
        );
        assert_eq!(
            format_crash_entry("2026-12-14T01:02:03.004Z", "boom", None, ""),
            expected
        );
        assert_eq!(
            format_crash_entry("2026-12-14T01:02:03.004Z", "boom", Some("  "), "   "),
            expected
        );
    }

    #[test]
    fn format_entry_trims_and_fills_blanks() {
        let thread_name = current_thread_name();
        assert_eq!(
            format_crash_entry("  t  ", "  boom  ", Some("  src/main.rs:1:1  "), "  bt  "),
            format!(
                "--- crash t ---\nboom\nthread: {thread_name}\nlocation: src/main.rs:1:1\nbacktrace:\nbt\n"
            )
        );
        assert_eq!(
            format_crash_entry("", "   ", None, ""),
            format!(
                "--- crash unknown-time ---\n(unknown panic message)\nthread: {thread_name}\n"
            )
        );
    }

    #[test]
    fn format_with_thread_records_named_thread() {
        assert_eq!(
            format_crash_entry_with_thread(
                "2026-12-14T01:02:03.004Z",
                "openreel-preview-grab",
                "boom",
                Some("src/app.rs:10:5"),
                "0: foo",
            ),
            "--- crash 2026-12-14T01:02:03.004Z ---\n\
             boom\n\
             thread: openreel-preview-grab\n\
             location: src/app.rs:10:5\n\
             backtrace:\n\
             0: foo\n"
        );
        // Explicit unnamed / blank names (incl. control-only) fall
        // back to `<unnamed>`; the line is always present.
        for blank in ["<unnamed>", "", "   ", "\n\t"] {
            assert_eq!(
                format_crash_entry_with_thread("t", blank, "boom", None, ""),
                "--- crash t ---\nboom\nthread: <unnamed>\n",
                "blank thread name {blank:?} must become <unnamed>"
            );
        }
    }

    #[test]
    fn format_with_thread_sanitizes_newlines_and_controls_to_one_line() {
        // CR/LF, tab and a stray control char must not forge extra
        // log lines or fields: they collapse to single spaces.
        assert_eq!(
            format_crash_entry_with_thread(
                "t",
                "  worker\r\ninjected\x07line\tnext\x00end  ",
                "boom",
                None,
                "",
            ),
            "--- crash t ---\nboom\nthread: worker injected line next end\n"
        );
        // The helper itself: same single-line guarantee, blank -> fallback.
        assert_eq!(sanitize_thread_name("a\n b\tc\x01d"), "a b c d");
        assert_eq!(sanitize_thread_name(""), "<unnamed>");
        assert_eq!(sanitize_thread_name(" \r\n "), "<unnamed>");
        assert_eq!(sanitize_thread_name("<unnamed>"), "<unnamed>");
    }

    #[test]
    fn format_entry_old_fn_delegates_with_current_thread_name() {
        assert_eq!(
            format_crash_entry("t", "boom", Some("src/main.rs:1:1"), "bt"),
            format_crash_entry_with_thread(
                "t",
                &current_thread_name(),
                "boom",
                Some("src/main.rs:1:1"),
                "bt",
            )
        );
        // Whatever the harness names this thread, the hook-observed
        // name must be a non-empty single line with no controls.
        let name = current_thread_name();
        assert!(!name.is_empty(), "current thread name falls back when blank");
        assert!(
            !name.chars().any(|c| c.is_control()),
            "current thread name is sanitized single-line: {name:?}"
        );
    }

    #[test]
    fn unix_timestamp_formats_epoch_and_known_dates() {
        assert_eq!(format_unix_timestamp_utc(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_unix_timestamp_utc(0, 42), "1970-01-01T00:00:00.042Z");
        // 1_700_000_000 = 2023-11-14T22:13:20Z.
        assert_eq!(
            format_unix_timestamp_utc(1_700_000_000, 123),
            "2023-11-14T22:13:20.123Z"
        );
        // 1_709_208_000 = 2024-02-29T12:00:00Z (leap day).
        assert_eq!(
            format_unix_timestamp_utc(1_709_208_000, 7),
            "2024-02-29T12:00:00.007Z"
        );
        // Millis wrap instead of overflowing into the seconds field.
        assert_eq!(format_unix_timestamp_utc(1, 1_234), "1970-01-01T00:00:01.234Z");
    }

    #[test]
    fn append_creates_parent_dirs_and_appends() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "openreel-crash-test-{}-{nanos}",
            std::process::id()
        ));
        let path = dir.join("crashes").join(CRASH_LOG_FILE_NAME);

        append_crash_entry(&path, "first\n").expect("first append creates dirs + file");
        append_crash_entry(&path, "second\n").expect("second append");
        assert_eq!(
            std::fs::read_to_string(&path).expect("crash log written"),
            "first\nsecond\n",
            "entries append rather than replace"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "openreel-crash-test-{tag}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn backup_path(path: &Path) -> PathBuf {
        let mut backup = path.as_os_str().to_owned();
        backup.push(".1");
        PathBuf::from(backup)
    }

    #[test]
    fn rotate_under_cap_leaves_file_and_creates_no_backup() {
        let dir = unique_temp_dir("under-cap");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(CRASH_LOG_FILE_NAME);
        std::fs::write(&path, "old\n").expect("seed crash log");

        // Small append fits comfortably.
        assert!(!rotate_crash_log_if_needed(&path, 1));
        // Exactly at the cap (4 + MAX - 4 == MAX) still fits: rotation
        // triggers only when the cap would be exceeded.
        assert!(!rotate_crash_log_if_needed(&path, MAX_CRASH_LOG_BYTES - 4));
        assert!(
            !backup_path(&path).exists(),
            "no .1 backup when under the cap"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("crash log remains"),
            "old\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotate_over_cap_renames_log_to_dot1_and_returns_true() {
        let dir = unique_temp_dir("over-cap");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(CRASH_LOG_FILE_NAME);
        std::fs::write(&path, "old\n").expect("seed crash log");

        // 4 + (MAX - 3) == MAX + 1: one byte over the cap.
        assert!(rotate_crash_log_if_needed(&path, MAX_CRASH_LOG_BYTES - 3));
        assert!(!path.exists(), "log moved aside until next append");
        assert_eq!(
            std::fs::read_to_string(backup_path(&path)).expect("backup written"),
            "old\n",
            "previous log content preserved in .1"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_over_cap_rotates_old_log_to_backup_and_starts_fresh() {
        let dir = unique_temp_dir("append-over-cap");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("crashes").join(CRASH_LOG_FILE_NAME);
        std::fs::create_dir_all(path.parent().expect("log parent")).expect("create dirs");
        let filler_len = (MAX_CRASH_LOG_BYTES - 4) as usize;
        std::fs::write(&path, vec![b'x'; filler_len]).expect("seed near-cap log");

        // 5-byte entry: MAX - 4 + 5 > MAX, so the append rotates first.
        append_crash_entry(&path, "new!\n").expect("append rotates then writes");
        assert_eq!(
            std::fs::read_to_string(backup_path(&path)).expect("backup written"),
            "x".repeat(filler_len),
            "old content rotated into .1"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("fresh log written"),
            "new!\n",
            "new entry lands in a fresh log"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_rotation_replaces_previous_backup() {
        let dir = unique_temp_dir("second-rotation");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("crashes").join(CRASH_LOG_FILE_NAME);
        std::fs::create_dir_all(path.parent().expect("log parent")).expect("create dirs");
        let filler_len = (MAX_CRASH_LOG_BYTES - 4) as usize;

        // First rotation: 'x' generation becomes .1.
        std::fs::write(&path, vec![b'x'; filler_len]).expect("seed first generation");
        append_crash_entry(&path, "new!\n").expect("first rotating append");

        // Second generation fills the fresh log, then rotates again.
        std::fs::write(&path, vec![b'y'; filler_len]).expect("seed second generation");
        append_crash_entry(&path, "third\n").expect("second rotating append");

        assert_eq!(
            std::fs::read_to_string(backup_path(&path)).expect("backup written"),
            "y".repeat(filler_len),
            ".1 replaced by second generation (no first-generation bytes)"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("fresh log written"),
            "third\n",
            "new entry lands in a fresh log"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotate_missing_file_is_noop_without_creating_anything() {
        let dir = unique_temp_dir("missing-file");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(CRASH_LOG_FILE_NAME);

        // Even an over-cap incoming length cannot rotate a missing file.
        assert!(!rotate_crash_log_if_needed(&path, MAX_CRASH_LOG_BYTES + 1));
        assert!(!path.exists(), "rotation creates no log");
        assert!(!backup_path(&path).exists(), "rotation creates no backup");
        // A missing parent directory likewise errors nowhere.
        let nested = dir.join("nope").join(CRASH_LOG_FILE_NAME);
        assert!(!rotate_crash_log_if_needed(&nested, MAX_CRASH_LOG_BYTES + 1));
    }

    #[test]
    fn rotate_dir_as_file_returns_false_without_panicking() {
        let dir = unique_temp_dir("dir-as-file");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(CRASH_LOG_FILE_NAME);
        std::fs::create_dir_all(&path).expect("directory in the log's place");

        // Over-cap incoming: the is-file guard, not the size check,
        // must be what keeps this from renaming the directory.
        assert!(!rotate_crash_log_if_needed(&path, MAX_CRASH_LOG_BYTES + 1));
        assert!(path.is_dir(), "directory left untouched");
        assert!(
            !backup_path(&path).exists(),
            "no backup created from a directory"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crash_bundle_file_name_formats_epoch_and_known_dates() {
        assert_eq!(
            crash_bundle_file_name(0),
            "openeditor-crash-19700101-000000.txt"
        );
        // 1_709_208_000 = 2024-02-29T12:00:00Z (leap day; same known
        // value as the `unix_timestamp_*` test above).
        assert_eq!(
            crash_bundle_file_name(1_709_208_000),
            "openeditor-crash-20240229-120000.txt"
        );
        // 1_700_000_000 = 2023-11-14T22:13:20Z.
        assert_eq!(
            crash_bundle_file_name(1_700_000_000),
            "openeditor-crash-20231114-221320.txt"
        );
    }

    #[test]
    fn system_info_lines_carry_version_os_arch_and_pointer_width() {
        let lines = system_info_lines();
        assert!(
            lines.contains(&format!("app version: {}", env!("CARGO_PKG_VERSION"))),
            "version line is env! CARGO_PKG_VERSION: {lines:?}"
        );
        // Expected OS/arch computed independently from cfg! here
        // (not via the crate's private helpers), following the
        // about.rs platform_label pattern's windows/macos/linux +
        // x86_64/aarch64 buckets (anything else is `other`).
        let expected_os = if cfg!(target_os = "windows") {
            "windows"
        } else if cfg!(target_os = "macos") {
            "macos"
        } else if cfg!(target_os = "linux") {
            "linux"
        } else {
            "other"
        };
        assert!(
            lines.contains(&format!("os: {expected_os}")),
            "os line matches cfg! on this host: {lines:?}"
        );
        let expected_arch = if cfg!(target_arch = "x86_64") {
            "x86_64"
        } else if cfg!(target_arch = "aarch64") {
            "aarch64"
        } else {
            "other"
        };
        assert!(
            lines.contains(&format!("arch: {expected_arch}")),
            "arch line matches cfg! on this host: {lines:?}"
        );
        assert!(
            lines.contains(&format!("pointer width: {}", usize::BITS)),
            "pointer width matches usize::BITS: {lines:?}"
        );
        // Single-line `key: value` shape for every entry.
        assert!(
            lines
                .iter()
                .all(|line| !line.contains('\n') && line.contains(": ")),
            "every system-info line is one `key: value` line: {lines:?}"
        );
    }

    #[test]
    fn system_info_lines_report_backtrace_env_and_hook_state() {
        let lines = system_info_lines();
        // Expected backtrace label from the same raw env read the
        // pure-ish fn makes (the test harness may or may not set
        // RUST_BACKTRACE, so this must not hardcode `unset`).
        let expected_backtrace = format!(
            "RUST_BACKTRACE: {}",
            rust_backtrace_label(std::env::var("RUST_BACKTRACE").ok().as_deref())
        );
        assert!(
            lines.contains(&expected_backtrace),
            "backtrace line reflects the RUST_BACKTRACE env read: {lines:?}"
        );
        let expected_hook = format!(
            "crash hook installed: {}",
            INSTALLED.load(Ordering::SeqCst)
        );
        assert!(
            lines.contains(&expected_hook),
            "hook line reflects the INSTALLED atomic: {lines:?}"
        );
    }

    #[test]
    fn rust_backtrace_label_maps_unset_known_and_truncates_other() {
        assert_eq!(rust_backtrace_label(None), "unset");
        assert_eq!(rust_backtrace_label(Some("1")), "1");
        assert_eq!(rust_backtrace_label(Some("full")), "full");
        assert_eq!(rust_backtrace_label(Some("0")), "other:0");
        // Long/other values are truncated to 16 chars plus `...`.
        assert_eq!(
            rust_backtrace_label(Some("abcdefghijklmnopqrstuvwxyz")),
            "other:abcdefghijklmnop..."
        );
        // Control chars (incl. newlines) cannot forge bundle header
        // lines: they become spaces and ends are trimmed.
        assert_eq!(rust_backtrace_label(Some("a\nb\x07c")), "other:a b c");
        assert_eq!(rust_backtrace_label(Some("  padded  ")), "other:padded");
    }

    #[test]
    fn export_bundle_assembles_header_log_and_backup_verbatim() {
        let dir = unique_temp_dir("bundle-full");
        let _ = std::fs::remove_dir_all(&dir);
        let log_path = dir.join("crashes").join(CRASH_LOG_FILE_NAME);
        std::fs::create_dir_all(log_path.parent().expect("log parent"))
            .expect("create log dir");
        let current = "--- crash 2024-02-29T12:00:00.000Z ---\ncurrent-marker boom\n";
        let older = "older-backup-marker\n";
        std::fs::write(&log_path, current).expect("seed current log");
        std::fs::write(backup_path(&log_path), older).expect("seed .1 backup");
        let dest_dir = dir.join("support-bundle");

        let bundle_path = export_crash_bundle(&log_path, &dest_dir).expect("bundle exported");
        assert_eq!(bundle_path.parent(), Some(dest_dir.as_path()));
        let file_name = bundle_path
            .file_name()
            .expect("bundle has a file name")
            .to_string_lossy();
        assert!(
            file_name.starts_with("openeditor-crash-") && file_name.ends_with(".txt"),
            "bundle file name follows crash_bundle_file_name: {file_name}"
        );
        assert!(bundle_path.is_file(), "bundle file written");

        let contents = std::fs::read_to_string(&bundle_path).expect("bundle readable as text");
        assert!(
            contents.starts_with("OpenEditor Native crash bundle\n"),
            "bundle starts with the header title: {contents:?}"
        );
        assert!(
            contents.contains("\ngenerated: "),
            "header carries a generated timestamp: {contents:?}"
        );
        assert!(
            contents.contains(&format!("log path: {}\n", log_path.display())),
            "header carries the log path: {contents:?}"
        );
        assert!(
            contents.contains(&format!("log size: {} bytes\n", current.len())),
            "header carries the current log size: {contents:?}"
        );
        // T1006: system-info lines are inserted under the existing
        // header lines above (existing header assertions preserved
        // verbatim) and must all appear before the log section.
        let header_end = contents
            .find("--- crash log ---\n")
            .expect("log section separator present");
        for line in system_info_lines() {
            assert!(
                contents.contains(&format!("{line}\n")),
                "bundle header carries system-info line {line:?}: {contents:?}"
            );
            let line_at = contents.find(&line).expect("system-info line present");
            assert!(
                line_at < header_end,
                "system-info line {line:?} precedes the log section: {contents:?}"
            );
        }
        assert!(
            contents.contains(current),
            "current log content verbatim: {contents:?}"
        );
        assert!(
            contents.contains("--- crash log backup (.1) ---"),
            "backup separator header present: {contents:?}"
        );
        assert!(
            contents.contains(older),
            "backup content verbatim: {contents:?}"
        );
        let current_at = contents.find(current).expect("current log present");
        let backup_sep_at = contents
            .find("--- crash log backup (.1) ---")
            .expect("backup separator present");
        let backup_at = contents.find(older).expect("backup present");
        assert!(
            current_at < backup_sep_at && backup_sep_at < backup_at,
            "order is header, log, backup separator, backup: {contents:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_bundle_missing_log_writes_placeholder_and_still_includes_backup() {
        let dir = unique_temp_dir("bundle-missing-log");
        let _ = std::fs::remove_dir_all(&dir);
        let log_path = dir.join("crashes").join(CRASH_LOG_FILE_NAME);
        std::fs::create_dir_all(log_path.parent().expect("log parent"))
            .expect("create log dir");
        // Only the rotated backup exists; the current log is missing.
        let older = "older-backup-marker without a current log\n";
        std::fs::write(backup_path(&log_path), older).expect("seed .1 backup only");
        let dest_dir = dir.join("out");

        let bundle_path = export_crash_bundle(&log_path, &dest_dir)
            .expect("missing log still produces a bundle");
        assert!(bundle_path.is_file(), "bundle file written");

        let contents = std::fs::read_to_string(&bundle_path).expect("bundle readable as text");
        assert!(
            contents.starts_with("OpenEditor Native crash bundle\n"),
            "bundle starts with the header title: {contents:?}"
        );
        assert!(
            contents.contains("no crash log recorded\n"),
            "missing log gets the placeholder note: {contents:?}"
        );
        assert!(
            contents.contains(&format!("log path: {}\n", log_path.display())),
            "header still carries the log path: {contents:?}"
        );
        assert!(
            contents.contains("log size: 0 bytes\n"),
            "missing log reports size 0: {contents:?}"
        );
        assert!(
            contents.contains(older),
            "present backup still included: {contents:?}"
        );
        let placeholder_at = contents
            .find("no crash log recorded")
            .expect("placeholder present");
        let backup_at = contents.find(older).expect("backup present");
        assert!(
            placeholder_at < backup_at,
            "placeholder precedes the backup section: {contents:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_bundle_creates_nested_dest_dir() {
        let dir = unique_temp_dir("bundle-nested-dest");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let log_path = dir.join(CRASH_LOG_FILE_NAME);
        std::fs::write(&log_path, "nested-marker\n").expect("seed crash log");
        let dest_dir = dir.join("a").join("b").join("c");
        assert!(!dest_dir.exists(), "nested dest does not exist yet");

        let bundle_path = export_crash_bundle(&log_path, &dest_dir).expect("bundle exported");
        assert!(dest_dir.is_dir(), "export created the nested dest dir");
        assert_eq!(bundle_path.parent(), Some(dest_dir.as_path()));
        assert!(bundle_path.is_file(), "bundle written inside the nested dest");
        let contents = std::fs::read_to_string(&bundle_path).expect("bundle readable as text");
        assert!(
            contents.contains("nested-marker\n"),
            "log content present in nested-dest bundle: {contents:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_bundle_unreadable_log_returns_err_without_panicking() {
        let dir = unique_temp_dir("bundle-unreadable");
        let _ = std::fs::remove_dir_all(&dir);
        // A directory in the log's place is unreadable as a log file
        // (and is not `NotFound`), so it must surface as `Err`, not
        // as the missing-log placeholder.
        let log_path = dir.join(CRASH_LOG_FILE_NAME);
        std::fs::create_dir_all(&log_path).expect("directory in the log's place");
        let dest_dir = dir.join("out");

        let err = export_crash_bundle(&log_path, &dest_dir)
            .expect_err("directory as log must be an error, not a bundle");
        assert!(
            err.contains(&log_path.display().to_string()),
            "error names the unreadable log path: {err}"
        );
        if dest_dir.is_dir() {
            assert_eq!(
                std::fs::read_dir(&dest_dir)
                    .expect("dest dir readable")
                    .count(),
                0,
                "no bundle file written on unreadable log"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- Toasts (T1758) ---------------------------------------------------

    fn toast_messages(queue: &ToastQueue, now_unix_secs: i64) -> Vec<String> {
        queue
            .active(now_unix_secs)
            .iter()
            .map(|toast| toast.message.clone())
            .collect()
    }

    #[test]
    fn toast_severity_labels_and_colors_match_proven_constructors() {
        assert_eq!(ToastSeverity::Info.label(), "Info");
        assert_eq!(ToastSeverity::Success.label(), "Success");
        assert_eq!(ToastSeverity::Warning.label(), "Warning");
        assert_eq!(ToastSeverity::Error.label(), "Error");

        assert_eq!(
            ToastSeverity::Info.color(),
            egui::Color32::from_rgb(80, 140, 220)
        );
        assert_eq!(
            ToastSeverity::Success.color(),
            egui::Color32::from_rgb(62, 160, 84)
        );
        assert_eq!(
            ToastSeverity::Warning.color(),
            egui::Color32::from_rgb(0xE5, 0xB5, 0x44)
        );
        assert_eq!(ToastSeverity::Error.color(), egui::Color32::RED);

        // Every severity reads distinctly at a glance.
        let colors = [
            ToastSeverity::Info.color(),
            ToastSeverity::Success.color(),
            ToastSeverity::Warning.color(),
            ToastSeverity::Error.color(),
        ];
        for (index, color) in colors.iter().enumerate() {
            assert!(
                !colors[..index].contains(color),
                "severity color {index} duplicates an earlier one"
            );
        }
    }

    #[test]
    fn toast_is_expired_at_created_plus_ttl_boundary_and_sticky_never_expires() {
        let toast = Toast {
            severity: ToastSeverity::Info,
            message: "m".to_owned(),
            created_unix_secs: 100,
            ttl_secs: 5,
        };
        // Before creation (clock skew) and up to the last live second.
        assert!(!toast.is_expired(99));
        assert!(!toast.is_expired(100));
        assert!(!toast.is_expired(104));
        // Exactly at created + ttl it is already expired.
        assert!(toast.is_expired(105));
        assert!(toast.is_expired(106));

        // ttl <= 0 is sticky: never expires, however far `now` runs.
        for ttl_secs in [0, -1, -10] {
            let sticky = Toast {
                severity: ToastSeverity::Warning,
                message: "sticky".to_owned(),
                created_unix_secs: 100,
                ttl_secs,
            };
            assert!(!sticky.is_expired(100), "ttl {ttl_secs} starts live");
            assert!(!sticky.is_expired(i64::MAX), "ttl {ttl_secs} never expires");
        }
    }

    #[test]
    fn toast_push_trims_message_and_stores_fields() {
        let mut queue = ToastQueue::default();
        assert!(queue.is_empty());
        assert_eq!(queue.len(), 0);

        assert!(queue.push(ToastSeverity::Success, "  saved  ", 100, 5));
        // `String` messages take the same `Into<String>` path.
        assert!(queue.push(ToastSeverity::Info, String::from("second"), 100, 0));
        assert_eq!(queue.len(), 2);

        let active = queue.active(100);
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].severity, ToastSeverity::Success);
        assert_eq!(active[0].message.as_str(), "saved");
        assert_eq!(active[0].created_unix_secs, 100);
        assert_eq!(active[0].ttl_secs, 5);
        assert_eq!(active[1].message.as_str(), "second");
    }

    #[test]
    fn toast_push_skips_blank_messages() {
        let mut queue = ToastQueue::new();
        for blank in ["", "   ", "\t\n "] {
            assert!(
                !queue.push(ToastSeverity::Error, blank, 100, 5),
                "blank message {blank:?} must be skipped"
            );
        }
        assert!(queue.is_empty(), "no blank toast is stored");
        assert_eq!(queue.prune(100), 0);
    }

    #[test]
    fn toast_push_caps_at_max_toasts_dropping_oldest() {
        assert_eq!(MAX_TOASTS, 5);
        let mut queue = ToastQueue::new();
        for index in 0..6 {
            assert!(queue.push(ToastSeverity::Info, format!("m{index}"), 100, 0));
        }
        assert_eq!(queue.len(), MAX_TOASTS);
        assert_eq!(
            toast_messages(&queue, 100),
            vec![
                "m1".to_owned(),
                "m2".to_owned(),
                "m3".to_owned(),
                "m4".to_owned(),
                "m5".to_owned()
            ],
            "oldest toast dropped past the cap, insertion order kept"
        );
    }

    #[test]
    fn toast_active_filters_expired_without_mutating_and_prune_counts() {
        let mut queue = ToastQueue::new();
        assert!(queue.push(ToastSeverity::Info, "old", 0, 1));
        assert!(queue.push(ToastSeverity::Success, "live", 10, 100));
        assert!(queue.push(ToastSeverity::Warning, "sticky", 10, 0));
        // Expires exactly at the probe time (10 + 5 == 15).
        assert!(queue.push(ToastSeverity::Error, "boundary", 10, 5));

        assert_eq!(
            toast_messages(&queue, 15),
            vec!["live".to_owned(), "sticky".to_owned()],
            "active keeps non-expired toasts in order"
        );
        assert_eq!(queue.len(), 4, "active is a pure query; nothing pruned yet");

        assert_eq!(queue.prune(15), 2, "prune reports the two expired toasts");
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.prune(15), 0, "second prune removes nothing");
        assert_eq!(
            toast_messages(&queue, 15),
            vec!["live".to_owned(), "sticky".to_owned()]
        );
    }

    #[test]
    fn toast_dismiss_at_maps_visible_index_past_expired_stored_toasts() {
        let mut queue = ToastQueue::new();
        // Stored first but already expired at now == 10.
        assert!(queue.push(ToastSeverity::Error, "expired-a", 0, 1));
        assert!(queue.push(ToastSeverity::Info, "b", 10, 0));
        assert!(queue.push(ToastSeverity::Success, "c", 10, 100));
        assert!(queue.push(ToastSeverity::Warning, "d", 10, 0));
        assert_eq!(
            toast_messages(&queue, 10),
            vec!["b".to_owned(), "c".to_owned(), "d".to_owned()]
        );

        // Out of range leaves the queue untouched.
        assert!(!queue.dismiss_at(3, 10));
        assert!(!queue.dismiss_at(99, 10));
        assert_eq!(queue.len(), 4);

        // Visible index 1 is "c", skipping the expired stored head.
        assert!(queue.dismiss_at(1, 10));
        assert_eq!(toast_messages(&queue, 10), vec!["b".to_owned(), "d".to_owned()]);
        assert_eq!(queue.len(), 3, "expired-a remains stored until pruned");

        // Visible index 0 is now "b".
        assert!(queue.dismiss_at(0, 10));
        assert_eq!(toast_messages(&queue, 10), vec!["d".to_owned()]);

        assert_eq!(queue.prune(10), 1, "prune reclaims the expired head");
        assert_eq!(toast_messages(&queue, 10), vec!["d".to_owned()]);

        queue.clear();
        assert!(queue.is_empty());
        assert!(!queue.dismiss_at(0, 10), "nothing to dismiss after clear");
    }

    #[test]
    fn toast_render_smoke_prunes_expired_with_fake_now() {
        // Headless smoke (the `Context::default` + `ctx.run` pattern
        // used by the templates.rs preview tests): no input events,
        // so no `×` is clicked, but rendering must run and prune.
        let ctx = egui::Context::default();
        let mut queue = ToastQueue::default();
        assert!(queue.push(ToastSeverity::Error, "expired", 0, 1));
        assert!(queue.push(ToastSeverity::Success, "live", 100, 60));
        assert!(queue.push(ToastSeverity::Info, "sticky", 100, 0));

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_toasts(ctx, &mut queue, 100);
        });
        assert_eq!(queue.len(), 2, "render pruned the expired toast");
        assert_eq!(
            toast_messages(&queue, 100),
            vec!["live".to_owned(), "sticky".to_owned()],
            "no click may dismiss while rendering headless"
        );

        // Boundary frame: "live" expires at 160 and is pruned.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_toasts(ctx, &mut queue, 160);
        });
        assert_eq!(queue.len(), 1);
        assert_eq!(toast_messages(&queue, 160), vec!["sticky".to_owned()]);

        // Empty queue: renders nothing, prunes nothing, never panics.
        queue.clear();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            render_toasts(ctx, &mut queue, 160);
        });
        assert!(queue.is_empty());
    }
}
