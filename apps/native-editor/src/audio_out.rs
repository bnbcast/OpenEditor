//! Honest v1 audio preview playback via a piped-stdin `ffplay` subprocess.
//!
//! The app already depends on ffmpeg everywhere and `ffplay` ships with
//! it, so this module spawns `ffplay` as a child process instead of
//! pulling in an audio backend. It owns exactly one preview stream:
//! one source file, one start offset, one volume.
//!
//! # ffplay arguments
//!
//! [`build_ffplay_args`] produces, in order:
//!
//! ```text
//! -hide_banner -loglevel error -ss <start> -volume <0..=100> -autoexit
//! -protocol_whitelist file <file>
//! ```
//!
//! `-protocol_whitelist file` precedes the input file (T850/F1):
//! ffplay can only open it as a local file, never a network URL from
//! a crafted project path. (`pipe` is not included: ffplay's stdin
//! here carries only the pause/quit control bytes, not media.)
//!
//! `-ss` is `start_sec` formatted with `%.6f` (six fractional digits),
//! `-volume` is the sanitized `0.0..=1.0` config volume mapped onto
//! ffplay's `0..=100` integer scale (see [`ffplay_volume_0_100`]; `100`
//! is ffplay's default and this module never emits a value above it), and
//! `-autoexit` makes ffplay quit at EOF so [`AudioPreviewHandle::is_alive`]
//! goes false when the preview finishes instead of idling at the end.
//!
//! `-nostdin` is deliberately *not* passed: it would disable ffplay's
//! interactive stdin commands, which are the only control channel this
//! module has. Instead stdin is `Stdio::piped()` and two single bytes
//! are ever written to it:
//!
//! - `b" "` (space) -- ffplay's pause/resume toggle, sent by
//!   [`AudioPreviewHandle::pause_toggle`].
//! - `b"q"` -- ffplay's quit key, sent by [`AudioPreviewHandle::stop`]
//!   before the kill-and-wait fallback.
//!
//! No other keys are used. In particular ffplay's arrow-key seeking is
//! not used: a seek is stop + respawn via
//! [`AudioPreviewHandle::restart_at`], which is simple and exact about
//! the new start position (at the cost of a brief stop/start gap).
//! Stdout and stderr are discarded (`Stdio::null()`), so ffplay's
//! on-screen status line and any diagnostics beyond `-loglevel error`
//! are not surfaced to the caller.
//!
//! # Program resolution
//!
//! [`ffplay_program`] mirrors `export::ffmpeg_program`: the
//! `OPENREEL_FFPLAY` environment variable wins when set and non-blank,
//! otherwise plain `"ffplay"` is resolved on `PATH` by the OS. There
//! is deliberately no sibling-of-ffmpeg lookup in v1 and
//! `OPENREEL_FFMPEG` is not consulted.
//!
//! # Limitations (v1, no more claimed than this)
//!
//! - **No sync with the video pump.** ffplay runs on its own clock
//!   from its own start offset. There is no sample-accurate (or even
//!   frame-accurate) synchronisation with the editor's video preview
//!   or transport clock, and no drift correction. Pause/seek only
//!   stay in step if the future app wiring drives both from the same
//!   transport actions.
//! - **Single preview stream, no mixing.** One [`AudioPreviewConfig`]
//!   names one source file at one volume. There is no per-track gain,
//!   mute/solo, or summing of several clips; whatever mixing the
//!   preview needs has to happen before this module (e.g. the caller
//!   supplies an already-mixed file) -- that choice is app wiring.
//! - **Blind pause toggle.** [`AudioPreviewHandle::pause_toggle`]
//!   sends a bare space and cannot ask ffplay whether it is paused.
//!   If a byte were ever lost or misread, the toggle would invert
//!   relative to the caller's assumption; the caller owns the
//!   intended paused/playing state.
//! - **Volume is fixed at spawn.** `-volume` is an ffplay startup
//!   argument here and ffplay's own volume keys are not used, so
//!   changing volume means stop + [`AudioPreviewHandle::start`] with a
//!   new config ([`AudioPreviewHandle::restart_at`] preserves the
//!   volume by design).
//! - **Seek is a restart.** [`AudioPreviewHandle::restart_at`] stops
//!   the old child (graceful `q`, then kill+wait fallback) and spawns
//!   a fresh one at the new offset; there is an audible gap and no
//!   sample accuracy.
//! - **No `-nodisp`.** The exact argv above has no `-nodisp`, so for a
//!   video-bearing input ffplay may open its own video window next to
//!   the editor. Audio-only inputs are unaffected.
//! - **App wiring is a follow-up.** Nothing in `app.rs` calls this
//!   module yet; it is a standalone, tested handle for the transport
//!   work to adopt.

use std::env;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Volume used when a config volume is `NaN` (see [`sanitize_volume`]).
///
/// `0.5` -- audible but not full-scale -- rather than `0.0`, so a
/// corrupted fader value degrades to a mid-level preview instead of
/// unexplained silence.
pub const DEFAULT_PREVIEW_VOLUME: f32 = 0.5;

/// How long [`AudioPreviewHandle::stop`] waits for ffplay to honour
/// the `q` quit byte before falling back to kill + wait.
const STOP_GRACE: Duration = Duration::from_millis(250);

/// Poll interval while waiting out [`STOP_GRACE`] in
/// [`AudioPreviewHandle::stop`].
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Errors from audio-preview configuration and ffplay spawn/control.
///
/// There are deliberately only two variants: configuration problems
/// detected *before* anything is spawned ([`Self::InvalidConfig`]),
/// and failures to spawn or talk to the ffplay child
/// ([`Self::Spawn`], including stdin write failures -- the child
/// session is unusable at that point). No variant is ever produced by
/// panicking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioPreviewError {
    /// ffplay could not be spawned, or its stdin could not be written.
    Spawn(String),
    /// The supplied config/program was rejected before spawning.
    InvalidConfig(String),
}

impl fmt::Display for AudioPreviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioPreviewError::Spawn(message) => {
                write!(f, "failed to start audio preview (ffplay): {message}")
            }
            AudioPreviewError::InvalidConfig(message) => {
                write!(f, "invalid audio preview config: {message}")
            }
        }
    }
}

impl Error for AudioPreviewError {}

/// Sanitize a preview start offset in seconds.
///
/// Finite values clamp to `>= 0.0`; negative, `NaN`, and both
/// infinities become `0.0` (there is no duration available to clamp
/// an upper bound against, and a non-finite `+inf` must never reach
/// the `-ss` argv where ffplay would reject the literal `"inf"`).
pub fn sanitize_start_sec(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// Sanitize a preview volume into `0.0..=1.0`.
///
/// `NaN` becomes [`DEFAULT_PREVIEW_VOLUME`] (`0.5`); `+inf` clamps to
/// `1.0` and `-inf` to `0.0` via the finite clamp; every other value
/// saturates at the nearer bound. `-0.0` normalizes to `0.0`.
pub fn sanitize_volume(value: f32) -> f32 {
    if value.is_nan() {
        DEFAULT_PREVIEW_VOLUME
    } else {
        let clamped = value.clamp(0.0, 1.0);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    }
}

/// Map a `0.0..=1.0` volume onto ffplay's `-volume` integer scale.
///
/// The value is sanitized with [`sanitize_volume`] first, multiplied
/// by `100.0` and rounded to the nearest integer, so the result is
/// always in `0..=100` (`0` = silent, `100` = ffplay's default; a
/// negative sentinel such as `-1` is never emitted).
pub fn ffplay_volume_0_100(volume: f32) -> i32 {
    (sanitize_volume(volume) * 100.0).round() as i32
}

/// Configuration for one ffplay audio-preview stream.
///
/// The fields are public, so a struct literal can hold unsanitized
/// values; [`AudioPreviewConfig::new`] sanitizes eagerly and both
/// [`build_ffplay_args`] and [`AudioPreviewHandle::start`] sanitize
/// again internally, so unsanitized literals are still safe at every
/// entry point. Sanitization covers `start_sec` ([`sanitize_start_sec`])
/// and `volume` ([`sanitize_volume`]); `source` is preserved exactly
/// (paths with spaces stay a single argv element) and only rejected
/// when empty, at spawn time.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioPreviewConfig {
    /// Media file ffplay plays (audio file, or the audio of a
    /// video-bearing container -- see the module-level `-nodisp` note).
    pub source: PathBuf,
    /// Start offset in seconds, passed as ffplay `-ss`.
    pub start_sec: f64,
    /// Linear preview volume in `0.0..=1.0`, mapped to ffplay's
    /// `0..=100` `-volume` scale.
    pub volume: f32,
}

impl AudioPreviewConfig {
    /// Build a config, sanitizing `start_sec` and `volume`.
    pub fn new(source: impl Into<PathBuf>, start_sec: f64, volume: f32) -> Self {
        let config = AudioPreviewConfig {
            source: source.into(),
            start_sec,
            volume,
        };
        config.sanitized()
    }

    /// Return a copy with `start_sec` and `volume` sanitized
    /// ([`sanitize_start_sec`] / [`sanitize_volume`]); `source` is
    /// unchanged.
    pub fn sanitized(&self) -> Self {
        AudioPreviewConfig {
            source: self.source.clone(),
            start_sec: sanitize_start_sec(self.start_sec),
            volume: sanitize_volume(self.volume),
        }
    }

    /// Return a copy starting at `new_start_sec` (sanitized), keeping
    /// the same source and volume.
    pub fn with_start_sec(&self, new_start_sec: f64) -> Self {
        let mut config = self.sanitized();
        config.start_sec = sanitize_start_sec(new_start_sec);
        config
    }

    /// Reject a config that cannot name a preview source: an empty
    /// `source` path. Everything else is handled by sanitization.
    pub fn validate(&self) -> Result<(), AudioPreviewError> {
        if self.source.as_os_str().is_empty() {
            return Err(AudioPreviewError::InvalidConfig(
                "audio preview source path is empty".to_string(),
            ));
        }
        Ok(())
    }

    /// The exact ffplay argv for this config; see [`build_ffplay_args`].
    pub fn to_ffplay_args(&self) -> Vec<OsString> {
        build_ffplay_args(self)
    }
}

/// Resolve the ffplay program to spawn: `$OPENREEL_FFPLAY` when set and
/// non-blank, else plain `"ffplay"` (found on `PATH` by the OS). This
/// mirrors `export::ffmpeg_program` minus its legacy second variable.
pub fn ffplay_program() -> OsString {
    ffplay_program_from(|key| env::var_os(key))
}

fn ffplay_program_from<F: Fn(&str) -> Option<OsString>>(get: F) -> OsString {
    if let Some(value) = get("OPENREEL_FFPLAY") {
        let blank = value.to_str().is_some_and(|s| s.trim().is_empty());
        if !value.is_empty() && !blank {
            return value;
        }
    }
    OsString::from("ffplay")
}

/// Build the exact ffplay argv for `cfg`:
///
/// ```text
/// -hide_banner -loglevel error -ss <start> -volume <0..=100> -autoexit
/// -protocol_whitelist file <file>
/// ```
///
/// `start` is the sanitized `start_sec` formatted with `%.6f`; the
/// volume goes through [`ffplay_volume_0_100`]. The config is
/// sanitized internally, so a raw struct literal is safe here. Note
/// there is intentionally no `-nostdin` (see the module docs: stdin
/// carries the pause/quit bytes) and no `-nodisp`.
pub fn build_ffplay_args(cfg: &AudioPreviewConfig) -> Vec<OsString> {
    let cfg = cfg.sanitized();
    vec![
        OsString::from("-hide_banner"),
        OsString::from("-loglevel"),
        OsString::from("error"),
        OsString::from("-ss"),
        OsString::from(format!("{:.6}", cfg.start_sec)),
        OsString::from("-volume"),
        OsString::from(ffplay_volume_0_100(cfg.volume).to_string()),
        OsString::from("-autoexit"),
        // T850/F1: local-file inputs only, before the input file
        // (ffplay's positional input; there is no `-i`).
        OsString::from("-protocol_whitelist"),
        OsString::from("file"),
        cfg.source.as_os_str().to_os_string(),
    ]
}

/// Outcome of one `try_wait` poll of the ffplay child.
#[derive(Debug)]
enum PollOutcome {
    /// Known exited (exit status cached by the poll).
    Exited,
    /// `try_wait` observed the exit in this poll (converted to
    /// [`PollOutcome::Exited`] before `poll_child` returns).
    ExitedWith(ExitStatus),
    /// Still running.
    Running,
    /// No child is held (already reaped/cleared).
    NoChild,
    /// `try_wait` itself failed.
    Failed,
}

/// Handle to a running (or finished) ffplay preview child.
///
/// `child` and `stdin` are `Option`s purely so [`Self::stop`] and
/// the exit-status cache can take/reap the child without consuming
/// the handle; `Some`/`Some` means "spawned and not yet reaped".
/// `cfg` is the sanitized config the child was spawned with and
/// `program` the ffplay program it was spawned from, retained so
/// [`Self::restart_at`] can respawn identically.
pub struct AudioPreviewHandle {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    cfg: AudioPreviewConfig,
    program: OsString,
    exit_status: Option<ExitStatus>,
}

impl fmt::Debug for AudioPreviewHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioPreviewHandle")
            .field("child_is_some", &self.child.is_some())
            .field("stdin_is_some", &self.stdin.is_some())
            .field("cfg", &self.cfg)
            .field("program", &self.program)
            .field("exit_status", &self.exit_status)
            .finish()
    }
}

impl AudioPreviewHandle {
    /// Spawn ffplay for `cfg` using [`ffplay_program`]
    /// (`$OPENREEL_FFPLAY`, else `"ffplay"` on `PATH`).
    pub fn start(cfg: AudioPreviewConfig) -> Result<Self, AudioPreviewError> {
        let program = ffplay_program();
        Self::start_with_program(cfg, &program)
    }

    /// Spawn ffplay for `cfg` using an explicit `program`, with stdin
    /// piped (for the pause/quit bytes -- see the module docs) and
    /// stdout/stderr discarded.
    ///
    /// The config is sanitized first. An empty `source` path or a
    /// blank `program` is [`AudioPreviewError::InvalidConfig`] before
    /// anything is spawned; an OS-level spawn failure (e.g. a bogus
    /// program name) is [`AudioPreviewError::Spawn`]. Never panics.
    pub fn start_with_program(
        cfg: AudioPreviewConfig,
        program: &OsStr,
    ) -> Result<Self, AudioPreviewError> {
        let cfg = cfg.sanitized();
        cfg.validate()?;
        let blank = program.to_str().is_some_and(|s| s.trim().is_empty());
        if program.is_empty() || blank {
            return Err(AudioPreviewError::InvalidConfig(
                "ffplay program is empty".to_string(),
            ));
        }
        let args = build_ffplay_args(&cfg);
        let mut child = Command::new(program)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                AudioPreviewError::Spawn(format!(
                    "failed to spawn ffplay program '{}' for '{}': {e}",
                    program.to_string_lossy(),
                    cfg.source.display()
                ))
            })?;
        // Stdio::piped() above guarantees a stdin handle; if a future
        // edit breaks that invariant, fail honestly instead of
        // panicking on unwrap/expect.
        match child.stdin.take() {
            Some(stdin) => Ok(AudioPreviewHandle {
                child: Some(child),
                stdin: Some(stdin),
                cfg,
                program: program.to_os_string(),
                exit_status: None,
            }),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                Err(AudioPreviewError::Spawn(
                    "spawned ffplay has no stdin pipe for preview commands".to_string(),
                ))
            }
        }
    }

    /// The sanitized config this handle was spawned with.
    pub fn config(&self) -> &AudioPreviewConfig {
        &self.cfg
    }

    /// The ffplay program this handle was spawned from.
    pub fn program(&self) -> &OsStr {
        &self.program
    }

    /// The cached exit status, once the child is known to have exited
    /// (via [`Self::is_alive`], [`Self::stop`], or natural EOF under
    /// `-autoexit` being polled). `None` while still running/unknown.
    pub fn exit_status(&self) -> Option<&ExitStatus> {
        self.exit_status.as_ref()
    }

    /// Whether the ffplay child is still running.
    ///
    /// Polls `try_wait` on every call and caches the exit status the
    /// first time the child is seen to have exited, so repeated calls
    /// after exit are free and [`Self::exit_status`] stays stable. A
    /// `try_wait` error is reported as "not alive" rather than
    /// panicking.
    pub fn is_alive(&mut self) -> bool {
        matches!(self.poll_child(), PollOutcome::Running)
    }

    /// Poll the child once with `try_wait`, caching the exit status
    /// (and dropping the now-reaped child/stdin) on exit. The
    /// borrow of `self.child` ends before any of those fields are
    /// assigned.
    fn poll_child(&mut self) -> PollOutcome {
        if self.exit_status.is_some() {
            return PollOutcome::Exited;
        }
        let outcome = match self.child.as_mut() {
            None => PollOutcome::NoChild,
            Some(child) => match child.try_wait() {
                Ok(Some(status)) => PollOutcome::ExitedWith(status),
                Ok(None) => PollOutcome::Running,
                Err(_) => PollOutcome::Failed,
            },
        };
        match outcome {
            PollOutcome::ExitedWith(status) => {
                self.exit_status = Some(status);
                self.child = None;
                self.stdin = None;
                PollOutcome::Exited
            }
            other => other,
        }
    }

    /// Toggle pause by writing a single space byte (`b" "`) to
    /// ffplay's stdin -- ffplay's pause/resume key. This is a blind
    /// toggle (see the module limitations): the caller tracks whether
    /// the preview is meant to be paused.
    ///
    /// Fails with [`AudioPreviewError::Spawn`] when the handle has no
    /// live stdin (already stopped) or the write fails.
    pub fn pause_toggle(&mut self) -> Result<(), AudioPreviewError> {
        self.write_command(b' ', "pause/resume (space)")
    }

    /// Stop the preview: write `b"q"` (ffplay's quit key) to stdin,
    /// poll `try_wait` for up to [`STOP_GRACE`] (250 ms) for a graceful
    /// exit, then fall back to `kill()` + `wait()` and reap the child.
    ///
    /// Idempotent: stopping an already-stopped or already-exited
    /// handle is `Ok(())`. After `stop`, [`Self::is_alive`] is false
    /// and the handle can only be reused via
    /// [`Self::restart_at`]/[`Self::start`] semantics (respawn).
    pub fn stop(&mut self) -> Result<(), AudioPreviewError> {
        if self.exit_status.is_some() && self.child.is_none() {
            return Ok(());
        }
        // Graceful path: ask ffplay to quit, then close stdin.
        let _ = self.write_command(b'q', "quit (q)");
        self.stdin = None;
        // Poll briefly for the graceful exit.
        let deadline = Instant::now() + STOP_GRACE;
        loop {
            match self.poll_child() {
                PollOutcome::Exited | PollOutcome::NoChild => return Ok(()),
                PollOutcome::Running => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(STOP_POLL_INTERVAL);
                }
                PollOutcome::Failed | PollOutcome::ExitedWith(_) => break,
            }
        }
        // Fallback: kill and reap. A kill failure on an exited child
        // is fine; wait() is what guarantees no zombie/orphan.
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            match child.wait() {
                Ok(status) => {
                    self.exit_status = Some(status);
                    Ok(())
                }
                Err(e) => Err(AudioPreviewError::Spawn(format!(
                    "failed to reap ffplay child after kill: {e}"
                ))),
            }
        } else {
            Ok(())
        }
    }

    /// Seek by restart: stop the current child and spawn a fresh
    /// ffplay at `new_start_sec`, keeping the same source, volume and
    /// program. This is the only seek v1 offers (see the module
    /// limitations: brief gap, not sample-accurate).
    ///
    /// If the respawn fails, the error is returned and `self` is left
    /// stopped (its old child was already stopped/reaped), so the
    /// caller should drop it and decide whether to `start` again.
    pub fn restart_at(&mut self, new_start_sec: f64) -> Result<(), AudioPreviewError> {
        let new_cfg = self.cfg.with_start_sec(new_start_sec);
        let program = self.program.clone();
        // Best effort: even if the graceful stop reports an error we
        // still attempt the respawn; the old child has been killed
        // and reaped by stop()'s fallback in all but catastrophic
        // cases. The respawn result is the one reported.
        let _ = self.stop();
        match Self::start_with_program(new_cfg, &program) {
            Ok(new_handle) => {
                *self = new_handle;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Write one control byte to ffplay's stdin and flush it.
    fn write_command(&mut self, byte: u8, what: &str) -> Result<(), AudioPreviewError> {
        match self.stdin.as_mut() {
            Some(stdin) => stdin
                .write_all(&[byte])
                .and_then(|()| stdin.flush())
                .map_err(|e| {
                    AudioPreviewError::Spawn(format!(
                        "failed to send {what} command to ffplay stdin: {e}"
                    ))
                }),
            None => Err(AudioPreviewError::Spawn(format!(
                "cannot send {what} command: audio preview is not running (no ffplay stdin)"
            ))),
        }
    }
}

impl Drop for AudioPreviewHandle {
    /// Best effort: never leak a running ffplay child when the handle
    /// is dropped without an explicit [`AudioPreviewHandle::stop`].
    /// No graceful `q`/poll here (dropping must not block on the
    /// 250 ms grace); just kill + wait if a child is still held.
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(source: &str, start_sec: f64, volume: f32) -> AudioPreviewConfig {
        AudioPreviewConfig {
            source: PathBuf::from(source),
            start_sec,
            volume,
        }
    }

    fn expected_args(start: &str, volume: &str, source: &str) -> Vec<OsString> {
        [
            "-hide_banner",
            "-loglevel",
            "error",
            "-ss",
            start,
            "-volume",
            volume,
            "-autoexit",
            // T850/F1: inserted whitelist pair (golden otherwise unchanged).
            "-protocol_whitelist",
            "file",
            source,
        ]
        .iter()
        .map(|s| OsString::from(*s))
        .collect()
    }

    #[test]
    fn args_are_exact_for_a_typical_config() {
        let cfg = config("clip.wav", 12.3456789, 0.25);
        // %.6f rounds 12.3456789 to 12.345679; 0.25 maps to 25.
        assert_eq!(
            build_ffplay_args(&cfg),
            expected_args("12.345679", "25", "clip.wav")
        );
        assert_eq!(cfg.to_ffplay_args(), build_ffplay_args(&cfg));
    }

    #[test]
    fn args_format_start_with_six_fractional_digits() {
        assert_eq!(
            build_ffplay_args(&config("a.wav", 1.5, 1.0)),
            expected_args("1.500000", "100", "a.wav")
        );
        assert_eq!(
            build_ffplay_args(&config("a.wav", 0.0, 0.0)),
            expected_args("0.000000", "0", "a.wav")
        );
    }

    #[test]
    fn args_sanitize_clamps_and_non_finite_values() {
        // Negative start -> 0; volume above 1 clamps to 100.
        assert_eq!(
            build_ffplay_args(&config("a.wav", -3.25, 2.0)),
            expected_args("0.000000", "100", "a.wav")
        );
        // NaN start -> 0; NaN volume -> default 0.5 -> 50.
        assert_eq!(
            build_ffplay_args(&config("a.wav", f64::NAN, f32::NAN)),
            expected_args("0.000000", "50", "a.wav")
        );
        // Infinite start -> 0 (never the literal "inf"); +inf volume -> 100.
        assert_eq!(
            build_ffplay_args(&config("a.wav", f64::INFINITY, f32::INFINITY)),
            expected_args("0.000000", "100", "a.wav")
        );
        assert_eq!(
            build_ffplay_args(&config("a.wav", f64::NEG_INFINITY, f32::NEG_INFINITY)),
            expected_args("0.000000", "0", "a.wav")
        );
    }

    #[test]
    fn args_keep_source_with_spaces_as_one_element() {
        let cfg = config("my clips/take 1.wav", 2.0, 0.5);
        let args = build_ffplay_args(&cfg);
        // 11 elements: the T850/F1 whitelist pair precedes the source.
        assert_eq!(args.len(), 11);
        assert_eq!(args[8], OsString::from("-protocol_whitelist"));
        assert_eq!(args[9], OsString::from("file"));
        assert_eq!(args[10], OsString::from("my clips/take 1.wav"));
        // The whitelist is immediately before the (positional) input.
        let wl = args
            .iter()
            .position(|a| a == "-protocol_whitelist")
            .expect("protocol whitelist present");
        assert!(wl < 10, "{args:?}");
    }

    #[test]
    fn volume_mapping_table() {
        let cases: &[(f32, i32)] = &[
            (0.0, 0),
            (0.004, 0),
            (0.25, 25),
            (0.5, 50),
            (0.999, 100),
            (1.0, 100),
            (1.5, 100),
            (-0.25, 0),
            (f32::NAN, 50),
            (f32::INFINITY, 100),
            (f32::NEG_INFINITY, 0),
        ];
        for &(volume, expected) in cases {
            assert_eq!(ffplay_volume_0_100(volume), expected, "volume {volume}");
        }
    }

    #[test]
    fn sanitize_functions_cover_the_documented_rules() {
        assert_eq!(sanitize_start_sec(3.5), 3.5);
        assert_eq!(sanitize_start_sec(0.0), 0.0);
        assert_eq!(sanitize_start_sec(-0.0), 0.0);
        assert_eq!(sanitize_start_sec(-12.0), 0.0);
        assert_eq!(sanitize_start_sec(f64::NAN), 0.0);
        assert_eq!(sanitize_start_sec(f64::INFINITY), 0.0);
        assert_eq!(sanitize_start_sec(f64::NEG_INFINITY), 0.0);

        assert_eq!(sanitize_volume(0.4), 0.4);
        assert_eq!(sanitize_volume(-0.0), 0.0);
        assert_eq!(sanitize_volume(2.0), 1.0);
        assert_eq!(sanitize_volume(-2.0), 0.0);
        assert_eq!(sanitize_volume(f32::NAN), DEFAULT_PREVIEW_VOLUME);
        assert_eq!(sanitize_volume(f32::INFINITY), 1.0);
        assert_eq!(sanitize_volume(f32::NEG_INFINITY), 0.0);
    }

    #[test]
    fn config_new_and_sanitized_agree() {
        let raw = config("a.wav", -1.0, f32::NAN);
        let sanitized = raw.sanitized();
        assert_eq!(sanitized.start_sec, 0.0);
        assert_eq!(sanitized.volume, DEFAULT_PREVIEW_VOLUME);
        assert_eq!(sanitized.source, PathBuf::from("a.wav"));

        assert_eq!(
            AudioPreviewConfig::new("a.wav", -1.0, f32::NAN),
            sanitized
        );
        // with_start_sec keeps source/volume, sanitizes the new start.
        let moved = sanitized.with_start_sec(f64::NAN);
        assert_eq!(moved.start_sec, 0.0);
        assert_eq!(moved.volume, DEFAULT_PREVIEW_VOLUME);
        assert_eq!(moved.source, PathBuf::from("a.wav"));
    }

    #[test]
    fn ffplay_program_env_precedence() {
        let from =
            |value: Option<&str>| ffplay_program_from(|_| value.map(OsString::from));

        assert_eq!(
            from(Some("/opt/ffplay-a")),
            OsString::from("/opt/ffplay-a")
        );
        assert_eq!(from(Some("")), OsString::from("ffplay"));
        assert_eq!(from(Some("   ")), OsString::from("ffplay"));
        assert_eq!(from(None), OsString::from("ffplay"));
    }

    #[test]
    fn error_display_covers_both_variants() {
        let spawn = AudioPreviewError::Spawn("no such program".to_string());
        assert_eq!(
            spawn.to_string(),
            "failed to start audio preview (ffplay): no such program"
        );
        let invalid = AudioPreviewError::InvalidConfig("empty path".to_string());
        assert_eq!(
            invalid.to_string(),
            "invalid audio preview config: empty path"
        );
        // Both are usable as std::error::Error values.
        let _: &dyn Error = &spawn;
        let _: &dyn Error = &invalid;
    }

    #[test]
    fn start_with_empty_path_is_invalid_config() {
        let cfg = config("", 0.0, 0.5);
        match AudioPreviewHandle::start_with_program(cfg.clone(), OsStr::new("ffplay")) {
            Err(AudioPreviewError::InvalidConfig(message)) => {
                assert!(message.contains("empty"), "message: {message}");
            }
            other => panic!("expected InvalidConfig, got {other:?}"),
        }
        // The resolving entry point validates before spawning too, so
        // this cannot accidentally launch a real ffplay.
        match AudioPreviewHandle::start(cfg.clone()) {
            Err(AudioPreviewError::InvalidConfig(_)) => {}
            other => panic!("expected InvalidConfig, got {other:?}"),
        }
        match cfg.validate() {
            Err(AudioPreviewError::InvalidConfig(_)) => {}
            other => panic!("expected InvalidConfig, got {other:?}"),
        }
    }

    #[test]
    fn start_with_bogus_program_is_spawn_error_not_panic() {
        let cfg = config("whatever.wav", 1.0, 0.5);
        let program = OsStr::new("openreel-t717-no-such-ffplay-program");
        match AudioPreviewHandle::start_with_program(cfg, program) {
            Err(AudioPreviewError::Spawn(message)) => {
                assert!(
                    message.contains("openreel-t717-no-such-ffplay-program"),
                    "message: {message}"
                );
            }
            other => panic!("expected Spawn error, got {other:?}"),
        }
    }

    #[test]
    fn start_with_blank_program_is_invalid_config() {
        let cfg = config("whatever.wav", 1.0, 0.5);
        match AudioPreviewHandle::start_with_program(cfg, OsStr::new("   ")) {
            Err(AudioPreviewError::InvalidConfig(_)) => {}
            other => panic!("expected InvalidConfig, got {other:?}"),
        }
    }

    #[test]
    fn validate_accepts_a_named_source() {
        assert!(config("a.wav", 0.0, 0.5).validate().is_ok());
    }
}
