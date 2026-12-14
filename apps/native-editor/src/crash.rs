//! Panic hook for the native editor (T629).
//!
//! [`install_crash_hook`] (called once, first thing in `main`) replaces
//! the process panic hook with one that appends a timestamped entry —
//! panic message, location and a captured backtrace — to
//! `%APPDATA%/OpenEditorNative/crashes/crash.log`, then chains the
//! previously installed hook so the default stderr report still happens.
//! Logging is strictly best-effort: creating the directory or appending
//! may fail silently (`let _ = ...`), and nothing in the hook panics, so
//! a broken/unwritable crash dir can never mask the original panic.
//!
//! Path and entry formatting are pure functions ([`crash_log_path`],
//! [`format_crash_entry`]) over caller-supplied values, so they are unit
//! testable without mutating process environment or installing a hook.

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

/// Environment variable naming the roving app-data directory on Windows.
const APPDATA_ENV: &str = "APPDATA";
/// Environment variable naming the XDG config directory (non-Windows).
const XDG_CONFIG_HOME_ENV: &str = "XDG_CONFIG_HOME";
/// Environment variable naming the user's home directory (last fallback).
const HOME_ENV: &str = "HOME";

static INSTALLED: AtomicBool = AtomicBool::new(false);

/// Install the crash-logging panic hook. Call once at startup, before
/// any work that might panic; later calls are no-ops.
///
/// The previous hook (usually the std default) is chained after the log
/// append, so panics are still reported to stderr exactly as before.
pub fn install_crash_hook() {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let previous = std::panic::take_hook();
    let path = crash_log_path(|key| std::env::var(key).ok());
    std::panic::set_hook(Box::new(move |info| {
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
        let entry = format_crash_entry(
            &format_unix_timestamp_utc(now.as_secs(), now.subsec_millis()),
            &message,
            location.as_deref(),
            &Backtrace::capture().to_string(),
        );
        // Best effort only: a failed append must never panic inside the
        // panic hook or stop the previous hook from running.
        let _ = append_crash_entry(&path, &entry);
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

/// Format one crash-log entry. Pure: the caller supplies the timestamp
/// string, panic message, optional `file:line:column` location and
/// backtrace text. The result always ends with exactly one `\n`.
///
/// - Blank `timestamp`/`message` fall back to `unknown-time` /
///   `(unknown panic message)`; surrounding whitespace is trimmed.
/// - `location` is emitted only when non-blank after trimming.
/// - `backtrace` is emitted (trimmed) only when non-blank; captures may
///   be unavailable depending on build/`RUST_BACKTRACE`, in which case
///   whatever `Backtrace` rendered is recorded verbatim.
pub fn format_crash_entry(
    timestamp: &str,
    message: &str,
    location: Option<&str>,
    backtrace: &str,
) -> String {
    let timestamp = non_blank(timestamp, "unknown-time");
    let message = non_blank(message, "(unknown panic message)");
    let mut entry = format!("--- crash {timestamp} ---\n{message}\n");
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

fn non_blank<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    }
}

/// Append `entry` to `path`, creating parent directories first.
/// Errors are returned for the caller to ignore (best effort).
fn append_crash_entry(path: &Path, entry: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(entry.as_bytes())
}

/// Format Unix epoch seconds + milliseconds as UTC
/// `YYYY-MM-DDTHH:MM:SS.mmmZ` (no chrono dependency, so this is a small
/// civil-from-days conversion). `millis` is taken modulo 1000.
fn format_unix_timestamp_utc(epoch_secs: u64, millis: u32) -> String {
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

    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z",
        millis % 1000
    )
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

    #[test]
    fn format_entry_with_location_and_backtrace() {
        assert_eq!(
            format_crash_entry(
                "2026-12-14T01:02:03.004Z",
                "boom",
                Some("src/app.rs:10:5"),
                "0: foo\n1: bar",
            ),
            "--- crash 2026-12-14T01:02:03.004Z ---\n\
             boom\n\
             location: src/app.rs:10:5\n\
             backtrace:\n\
             0: foo\n\
             1: bar\n"
        );
    }

    #[test]
    fn format_entry_omits_blank_location_and_backtrace() {
        let expected = "--- crash 2026-12-14T01:02:03.004Z ---\nboom\n";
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
        assert_eq!(
            format_crash_entry("  t  ", "  boom  ", Some("  src/main.rs:1:1  "), "  bt  "),
            "--- crash t ---\nboom\nlocation: src/main.rs:1:1\nbacktrace:\nbt\n"
        );
        assert_eq!(
            format_crash_entry("", "   ", None, ""),
            "--- crash unknown-time ---\n(unknown panic message)\n"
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
}
