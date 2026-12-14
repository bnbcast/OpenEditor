//! Transport + timeline-view state and egui keyboard shortcuts (T506).
//!
//! Pure state (no widget rendering beyond [`handle_shortcuts`]): the app
//! owns a [`TransportState`] and a [`TimelineViewState`], calls
//! `transport.tick(dt)` once per frame while playing, and calls
//! [`handle_shortcuts`] once per frame before its widgets.
//!
//! Conventions shared with `preview.rs` / `timeline.rs`:
//! - Times are `f64` seconds at this boundary (`f32` inside the timeline
//!   widget); non-finite or negative times sanitize to `0.0`.
//! - `duration_sec == 0.0` means "unknown": the playhead is then only
//!   clamped at zero and ticking is unbounded (live/streaming).
//! - Frame stepping pauses (`preview.rs` behaviour) and moves to the
//!   adjacent frame boundary, tolerating float error at exact boundaries
//!   (mirrors the web `stepEditingFrame`).
//!
//! This module is distinct from `preview::TransportState` (which predates
//! it and has no shuttle rate / looping): the integrator should pick one
//! at the crate root, not re-export both under the same name. This type is
//! the richer one (`fps`, `rate`, `loop_enabled`, `seek_clamped`).

use egui::{Context, Event, InputState, Key};

/// Frame rate used when the stored rate is invalid (mirrors the web
/// `normalizeEditingFrameRate` default).
pub const DEFAULT_FPS: f64 = 30.0;
/// Upper bound kept by fps normalization (web parity).
pub const MAX_FPS: f64 = 240.0;
/// Fastest shuttle magnitude; repeated J/L presses double up to this.
pub const MAX_SHUTTLE_RATE: f64 = 4.0;

/// Smallest zoom kept by [`TimelineViewState`], matching `timeline.rs`.
pub const MIN_PX_PER_SEC: f32 = 1.0;
/// Default zoom (px per second), matching `timeline.rs`.
pub const DEFAULT_PX_PER_SEC: f32 = 80.0;
/// Largest zoom kept by [`TimelineViewState`], matching `timeline.rs`.
pub const MAX_PX_PER_SEC: f32 = 1000.0;
/// Multiplicative step of one zoom-in/out press (web parity).
pub const ZOOM_FACTOR: f32 = 1.5;

fn sanitize_duration(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

fn normalize_fps(fps: f64) -> f64 {
    if fps.is_finite() && fps > 0.0 {
        fps.min(MAX_FPS)
    } else {
        DEFAULT_FPS
    }
}

/// Clamp `sec` to `[0.0, duration]` (upper bound only when `duration > 0`,
/// i.e. known). NaN and -inf become `0.0`; +inf becomes the duration (or
/// `0.0` when the duration is unknown).
fn clamp_time(sec: f64, duration: f64) -> f64 {
    let duration = sanitize_duration(duration);
    let clamped = if sec.is_nan() || sec == f64::NEG_INFINITY {
        0.0
    } else if sec == f64::INFINITY {
        duration
    } else {
        sec.max(0.0)
    };
    if duration > 0.0 {
        clamped.min(duration)
    } else {
        clamped
    }
}

fn sanitize_px_per_sec(px: f32) -> f32 {
    if px.is_finite() && px > 0.0 {
        px.clamp(MIN_PX_PER_SEC, MAX_PX_PER_SEC)
    } else {
        DEFAULT_PX_PER_SEC
    }
}

fn sanitize_scroll_x(x: f32) -> f32 {
    if x.is_finite() && x > 0.0 {
        x
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------
// Transport state
// ---------------------------------------------------------------------------

/// Playhead / playback state shared between preview, timeline and
/// transport controls.
///
/// `rate` is the signed shuttle speed multiplier applied by [`Self::tick`]:
/// `1.0` is normal forward play, negative values play in reverse, and
/// magnitudes double (capped at [`MAX_SHUTTLE_RATE`]) on repeated J/L
/// shuttle presses. Invariant maintained by the methods here:
/// `playing == false` after [`Self::shuttle_stop`] / [`Self::stop`], and
/// reaching either end of a known duration stops playback (unless
/// `loop_enabled`).
#[derive(Debug, Clone, PartialEq)]
pub struct TransportState {
    /// Playhead position in seconds, `>= 0` (and `<= duration_sec` when known).
    pub playhead_sec: f64,
    /// Timeline/media duration in seconds; `0.0` means unknown/unbounded.
    pub duration_sec: f64,
    pub playing: bool,
    /// Frame rate for frame stepping, in frames per second (e.g. `29.97`,
    /// or `30000.0 / 1001.0` for exact NTSC). Normalized on use.
    pub fps: f64,
    /// Signed playback-rate multiplier (see the type docs).
    pub rate: f64,
    /// When true, ticking past either end wraps to the other end instead
    /// of stopping. Has no effect while the duration is unknown.
    pub loop_enabled: bool,
}

impl Default for TransportState {
    fn default() -> Self {
        Self {
            playhead_sec: 0.0,
            duration_sec: 0.0,
            playing: false,
            fps: DEFAULT_FPS,
            rate: 1.0,
            loop_enabled: false,
        }
    }
}

impl TransportState {
    /// New stopped transport at `0.0` for a known `duration_sec` (sanitized:
    /// non-finite/negative becomes `0.0` = unknown) at `fps`
    /// (normalized: invalid becomes [`DEFAULT_FPS`], capped at [`MAX_FPS`]).
    pub fn new(duration_sec: f64, fps: f64) -> Self {
        Self {
            duration_sec: sanitize_duration(duration_sec),
            fps: normalize_fps(fps),
            ..Self::default()
        }
    }

    /// New stopped transport with a known duration at [`DEFAULT_FPS`]
    /// (the `preview::TransportState::new` shape).
    pub fn with_duration(duration_sec: f64) -> Self {
        Self::new(duration_sec, DEFAULT_FPS)
    }

    /// Set the duration (sanitized) and re-clamp the playhead into it.
    pub fn set_duration(&mut self, duration_sec: f64) {
        self.duration_sec = sanitize_duration(duration_sec);
        self.clamp_playhead();
    }

    /// Set the frame rate (normalized like [`Self::new`]).
    pub fn set_fps(&mut self, fps: f64) {
        self.fps = normalize_fps(fps);
    }

    /// Alias using the `preview.rs` / web spelling.
    pub fn set_frame_rate(&mut self, fps: f64) {
        self.set_fps(fps);
    }

    /// The effective frame rate: the stored `fps` normalized, so direct
    /// field writes of `0.0`/NaN still step by a sane amount.
    pub fn frame_rate(&self) -> f64 {
        normalize_fps(self.fps)
    }

    /// Seconds per frame at the effective frame rate (`1.0 / fps`).
    pub fn frame_seconds(&self) -> f64 {
        1.0 / self.frame_rate()
    }

    /// Frame index containing the playhead (`floor(playhead * fps)`).
    pub fn current_frame(&self) -> i64 {
        (self.playhead_sec.max(0.0) * self.frame_rate()).floor() as i64
    }

    /// Clamp the stored playhead into `[0.0, duration_sec]` (upper bound
    /// only when the duration is known) and sanitize the duration.
    pub fn clamp_playhead(&mut self) {
        self.duration_sec = sanitize_duration(self.duration_sec);
        self.playhead_sec = clamp_time(self.playhead_sec, self.duration_sec);
    }

    /// Seek to `sec`, clamped into the timeline, and return the clamped
    /// position. Does not change `playing`/`rate`: callers that want
    /// editor-style "seek pauses" (see [`handle_shortcuts`]) pause
    /// explicitly.
    pub fn seek_clamped(&mut self, sec: f64) -> f64 {
        self.duration_sec = sanitize_duration(self.duration_sec);
        self.playhead_sec = clamp_time(sec, self.duration_sec);
        self.playhead_sec
    }

    /// Alias for [`Self::seek_clamped`] with the `preview.rs` spelling
    /// (returns nothing).
    pub fn seek(&mut self, sec: f64) {
        self.seek_clamped(sec);
    }

    /// Seek by `delta_sec` (relative, clamped); a non-finite delta is a
    /// no-op. Returns the new playhead.
    pub fn seek_by(&mut self, delta_sec: f64) -> f64 {
        if delta_sec.is_finite() {
            self.seek_clamped(self.playhead_sec + delta_sec);
        }
        self.playhead_sec
    }

    /// Step by `delta_frames` frames at the effective fps (typically
    /// `+1`/`-1`): moves to the adjacent frame boundary in that direction,
    /// so stepping from a fractional-frame position lands on the next
    /// boundary rather than overshooting by a whole frame. Pauses and
    /// resets the shuttle rate to `1.0`, like editor frame-step keys.
    /// Returns the new playhead.
    pub fn step_frame(&mut self, delta_frames: i32) -> f64 {
        self.stop();
        self.clamp_playhead();
        if delta_frames == 0 {
            return self.playhead_sec;
        }
        let fps = self.frame_rate();
        // Tolerate float error when the playhead is exactly on a boundary
        // (mirrors the web stepEditingFrame epsilon).
        const EPS: f64 = 1e-7;
        let frame = self.playhead_sec * fps;
        let next = if delta_frames > 0 {
            (frame + EPS).floor() + delta_frames as f64
        } else {
            (frame - EPS).ceil() + delta_frames as f64
        };
        self.playhead_sec = clamp_time(next / fps, self.duration_sec);
        self.playhead_sec
    }

    /// Step one frame forward; see [`Self::step_frame`].
    pub fn step_forward(&mut self) -> f64 {
        self.step_frame(1)
    }

    /// Step one frame back; see [`Self::step_frame`].
    pub fn step_back(&mut self) -> f64 {
        self.step_frame(-1)
    }

    /// Play forward at normal speed: sets `rate` to `1.0` and `playing`,
    /// restarting from `0.0` when already at (or past) the end of a known
    /// duration.
    pub fn play(&mut self) {
        self.clamp_playhead();
        if self.duration_sec > 0.0 && self.playhead_sec >= self.duration_sec {
            self.playhead_sec = 0.0;
        }
        self.rate = 1.0;
        self.playing = true;
    }

    /// Pause, preserving the shuttle `rate`. Use [`Self::stop`] to also
    /// reset the rate to `1.0`.
    pub fn pause(&mut self) {
        self.playing = false;
    }

    /// Stop playback and reset the shuttle rate to `1.0`; the playhead
    /// does not move. This is the K-key / shuttle-stop action.
    pub fn stop(&mut self) {
        self.playing = false;
        self.rate = 1.0;
    }

    /// Alias for [`Self::stop`] under its shuttle name.
    pub fn shuttle_stop(&mut self) {
        self.stop();
    }

    /// Toggle full-timeline looping (`loop_enabled`) and return the new
    /// value; the `Shift+L` action (web `playback.toggleLoop`,
    /// `keyboard-shortcuts.ts:352`). Gap vs web: the web toggle can loop
    /// a marked in/out range, but this state carries no range, so native
    /// looping is full-timeline only (see [`Self::tick`]).
    pub fn toggle_loop(&mut self) -> bool {
        self.loop_enabled = !self.loop_enabled;
        self.loop_enabled
    }

    /// Toggle play/pause (the Space action): pauses when playing in
    /// either direction, otherwise plays forward at normal speed.
    pub fn toggle_playing(&mut self) {
        if self.playing {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Alias for [`Self::toggle_playing`] under its shortcut name.
    pub fn toggle_play_pause(&mut self) {
        self.toggle_playing();
    }

    /// Set an explicit shuttle rate, clamped to
    /// `[-MAX_SHUTTLE_RATE, MAX_SHUTTLE_RATE]`. A rate of `0.0` pauses;
    /// any other rate plays at that rate. Non-finite becomes `1.0`.
    pub fn set_rate(&mut self, rate: f64) {
        let rate = if rate.is_finite() {
            rate.clamp(-MAX_SHUTTLE_RATE, MAX_SHUTTLE_RATE)
        } else {
            1.0
        };
        self.rate = rate;
        self.playing = rate != 0.0;
    }

    /// J key: shuttle in reverse. From stopped/forward this starts at
    /// `-1.0`; pressing again while already reversing doubles the reverse
    /// speed up to [`MAX_SHUTTLE_RATE`].
    pub fn shuttle_reverse(&mut self) {
        self.rate = if self.playing && self.rate < 0.0 {
            -((-self.rate * 2.0).min(MAX_SHUTTLE_RATE))
        } else {
            -1.0
        };
        self.playing = true;
    }

    /// L key: shuttle forward. From stopped/reverse this starts at
    /// `1.0`; pressing again while already playing forward doubles the
    /// speed up to [`MAX_SHUTTLE_RATE`].
    pub fn shuttle_forward(&mut self) {
        self.rate = if self.playing && self.rate > 0.0 {
            (self.rate * 2.0).min(MAX_SHUTTLE_RATE)
        } else {
            1.0
        };
        self.playing = true;
    }

    /// Advance the playhead by `dt_sec * rate` seconds when playing.
    ///
    /// - Not playing, or a non-positive/non-finite `dt_sec`: no-op.
    /// - Known duration: crossing the far end either wraps
    ///   (`loop_enabled`, preserving overshoot via `rem_euclid`, still
    ///   playing) or stops exactly at the end (`playing = false`, rate
    ///   reset to `1.0`). Reverse playback stops at `0.0` the same way.
    /// - Unknown duration (`0.0`): advances unbounded above; reverse
    ///   playback stops at `0.0`.
    ///
    /// Returns the (possibly updated) playhead.
    pub fn tick(&mut self, dt_sec: f64) -> f64 {
        if !self.playing || !dt_sec.is_finite() || dt_sec <= 0.0 {
            return self.playhead_sec;
        }
        self.clamp_playhead();
        self.fps = normalize_fps(self.fps);
        let rate = if self.rate.is_finite() && self.rate != 0.0 {
            self.rate.clamp(-MAX_SHUTTLE_RATE, MAX_SHUTTLE_RATE)
        } else {
            1.0
        };
        self.rate = rate;
        let next = self.playhead_sec + dt_sec * rate;

        if self.duration_sec <= 0.0 {
            if rate < 0.0 && next <= 0.0 {
                self.playhead_sec = 0.0;
                self.stop();
            } else {
                self.playhead_sec = next.max(0.0);
            }
            return self.playhead_sec;
        }

        if next >= self.duration_sec {
            if self.loop_enabled {
                self.playhead_sec = next.rem_euclid(self.duration_sec);
            } else {
                self.playhead_sec = self.duration_sec;
                self.stop();
            }
        } else if next <= 0.0 {
            if self.loop_enabled && rate < 0.0 {
                self.playhead_sec = next.rem_euclid(self.duration_sec);
            } else {
                self.playhead_sec = 0.0;
                if rate < 0.0 {
                    self.stop();
                }
            }
        } else {
            self.playhead_sec = next;
        }
        self.playhead_sec
    }
}

// ---------------------------------------------------------------------------
// Timeline view state
// ---------------------------------------------------------------------------

/// Zoom/scroll state for a timeline viewport, owned by the caller and
/// separate from the transport (which knows time, not pixels).
///
/// `time_to_x`/`x_to_time` convert between timeline seconds and viewport
/// pixels: `x = sec * px_per_sec - scroll_x`. The `timeline.rs` widget
/// instead uses an egui `ScrollArea` and paints at
/// `origin_x + sec * px_per_sec`; an integrator using that widget can
/// mirror its scroll offset into `scroll_x` here, or use this state with a
/// manually scrolled painter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimelineViewState {
    /// Zoom in pixels per second, clamped to
    /// [`MIN_PX_PER_SEC`]..=[`MAX_PX_PER_SEC`] by the methods here.
    pub px_per_sec: f32,
    /// Horizontal scroll offset in pixels (`>= 0`): content x of the
    /// viewport's left edge.
    pub scroll_x: f32,
}

impl Default for TimelineViewState {
    fn default() -> Self {
        Self {
            px_per_sec: DEFAULT_PX_PER_SEC,
            scroll_x: 0.0,
        }
    }
}

impl TimelineViewState {
    pub fn new() -> Self {
        Self::default()
    }

    /// New view state at `px_per_sec` (sanitized like
    /// [`Self::set_px_per_sec`]) scrolled to the start.
    pub fn with_px_per_sec(px_per_sec: f32) -> Self {
        Self {
            px_per_sec: sanitize_px_per_sec(px_per_sec),
            scroll_x: 0.0,
        }
    }

    /// Re-sanitize both fields in place: zoom clamped into range
    /// (invalid becomes [`DEFAULT_PX_PER_SEC`]), scroll clamped to `>= 0`
    /// (invalid becomes `0.0`). Use after direct field writes.
    pub fn clamp(&mut self) {
        self.px_per_sec = sanitize_px_per_sec(self.px_per_sec);
        self.scroll_x = sanitize_scroll_x(self.scroll_x);
    }

    /// Set the zoom (clamped; invalid becomes [`DEFAULT_PX_PER_SEC`]) and
    /// return the stored value.
    pub fn set_px_per_sec(&mut self, px_per_sec: f32) -> f32 {
        self.px_per_sec = sanitize_px_per_sec(px_per_sec);
        self.px_per_sec
    }

    /// Multiply the zoom by `factor` (clamped; a non-positive/non-finite
    /// factor only re-sanitizes) and return the stored zoom.
    pub fn zoom_by(&mut self, factor: f32) -> f32 {
        self.clamp();
        if factor.is_finite() && factor > 0.0 {
            self.px_per_sec = (self.px_per_sec * factor).clamp(MIN_PX_PER_SEC, MAX_PX_PER_SEC);
        }
        self.px_per_sec
    }

    /// Zoom in one [`ZOOM_FACTOR`] step (clamped at [`MAX_PX_PER_SEC`]).
    pub fn zoom_in(&mut self) -> f32 {
        self.zoom_by(ZOOM_FACTOR)
    }

    /// Zoom out one [`ZOOM_FACTOR`] step (clamped at [`MIN_PX_PER_SEC`]).
    pub fn zoom_out(&mut self) -> f32 {
        self.zoom_by(1.0 / ZOOM_FACTOR)
    }

    /// Zoom so a `duration_sec` timeline plus `viewport_width_px` fit the
    /// viewport width exactly, and scroll back to the start. A
    /// non-positive/non-finite duration or width only re-sanitizes.
    /// Returns the stored zoom.
    pub fn zoom_to_fit(&mut self, duration_sec: f64, viewport_width_px: f32) -> f32 {
        if duration_sec.is_finite()
            && duration_sec > 0.0
            && viewport_width_px.is_finite()
            && viewport_width_px > 0.0
        {
            self.px_per_sec = sanitize_px_per_sec(viewport_width_px / duration_sec as f32);
            self.scroll_x = 0.0;
        } else {
            self.clamp();
        }
        self.px_per_sec
    }

    /// Reset zoom to [`DEFAULT_PX_PER_SEC`] and scroll to the start.
    pub fn reset_zoom(&mut self) {
        self.px_per_sec = DEFAULT_PX_PER_SEC;
        self.scroll_x = 0.0;
    }

    /// Set the scroll offset (clamped to `>= 0`; invalid becomes `0.0`)
    /// and return the stored value.
    pub fn set_scroll_x(&mut self, scroll_x: f32) -> f32 {
        self.scroll_x = sanitize_scroll_x(scroll_x);
        self.scroll_x
    }

    /// Scroll by `dx` pixels (clamped to `>= 0`) and return the new offset.
    pub fn scroll_by(&mut self, dx: f32) -> f32 {
        if dx.is_finite() {
            self.set_scroll_x(self.scroll_x + dx)
        } else {
            self.clamp();
            self.scroll_x
        }
    }

    /// Viewport x (pixels, relative to the viewport's left edge) for
    /// timeline time `sec`: `sec * px_per_sec - scroll_x`. Negative times
    /// sanitize to `0.0` first; an invalid stored zoom falls back via
    /// [`Self::clamp`]-equivalent sanitization without mutating.
    pub fn time_to_x(&self, sec: f64) -> f32 {
        let sec = if sec.is_finite() && sec > 0.0 {
            sec
        } else {
            0.0
        };
        sec as f32 * sanitize_px_per_sec(self.px_per_sec) - sanitize_scroll_x(self.scroll_x)
    }

    /// Timeline time (seconds, `>= 0`) at viewport x `x`:
    /// `(x + scroll_x) / px_per_sec`. Inverse of [`Self::time_to_x`]
    /// (up to the `>= 0` clamp).
    pub fn x_to_time(&self, x: f32) -> f64 {
        if !x.is_finite() {
            return 0.0;
        }
        ((x + sanitize_scroll_x(self.scroll_x)) / sanitize_px_per_sec(self.px_per_sec)).max(0.0)
            as f64
    }

    /// `(start_sec, end_sec)` visible in a viewport `viewport_width_px`
    /// wide at the current zoom/scroll. An invalid width yields the empty
    /// range at the left edge.
    pub fn visible_range(&self, viewport_width_px: f32) -> (f64, f64) {
        let start = self.x_to_time(0.0);
        let width = if viewport_width_px.is_finite() && viewport_width_px > 0.0 {
            viewport_width_px
        } else {
            0.0
        };
        (start, start + width as f64 / sanitize_px_per_sec(self.px_per_sec) as f64)
    }
}

// ---------------------------------------------------------------------------
// Keyboard shortcuts
// ---------------------------------------------------------------------------

/// Consume one key press from `input`, returning whether it was present.
///
/// Exact-modifier matching (T744 P0-1 / T748): the press must have
/// `shift == shift` (the caller picks the plain or the Shift chord) and
/// no `alt`/`ctrl`/`command`/`mac_cmd` at all. Previously Shift/Alt were
/// tolerated, so e.g. `Shift+Left` collapsed to a frame step and `Alt+L`
/// to shuttle-forward (T744 §4). `Alt`/`Ctrl`/`Cmd` combos never match
/// here and are left unconsumed for app-level handlers elsewhere.
/// Repeat events only count when `allow_repeat` (frame/second stepping
/// and zooming feel right held down; play/pause, shuttle and loop
/// toggles must not re-fire on OS key-repeat). This is the minimal
/// `consume_key`-style pattern with the repeat and modifier filters
/// `InputState::key_pressed` cannot express.
fn take_key_press(input: &mut InputState, key: Key, allow_repeat: bool, shift: bool) -> bool {
    let mut found = false;
    input.events.retain(|event| {
        let is_match = matches!(
            event,
            Event::Key {
                key: ev_key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } if *ev_key == key
                && (allow_repeat || !*repeat)
                && modifiers.shift == shift
                && !modifiers.alt
                && !modifiers.ctrl
                && !modifiers.command
                && !modifiers.mac_cmd
        );
        found |= is_match;
        !is_match
    });
    found
}

/// Apply the transport/timeline keyboard shortcuts for this frame.
///
/// Call once per frame, before the widgets that should not see these keys:
///
/// | Key               | Action                                   |
/// |-------------------|------------------------------------------|
/// | `Space`           | play/pause ([`TransportState::toggle_playing`]) |
/// | `J`               | shuttle reverse ([`TransportState::shuttle_reverse`]) |
/// | `K`               | shuttle stop ([`TransportState::shuttle_stop`]) |
/// | `L`               | shuttle forward ([`TransportState::shuttle_forward`]) |
/// | `Shift+L`         | toggle loop ([`TransportState::toggle_loop`]) |
/// | `←` / `→`         | step one frame back/forward (repeats held) |
/// | `Shift+←`/`Shift+→` | seek −1s/+1s and stop (repeats held)   |
/// | `Home`/`End`      | seek to start/end and stop           |
/// | `=` / `+` (`Shift+=`) / `-` | zoom timeline in/out (repeats held) |
///
/// Exact-modifier dispatch (T748, fixing T744 §4 modifier collapse):
/// plain chords require no Shift/Alt/Ctrl/Cmd; Shift chords require
/// Shift and nothing else. Web parity:
/// `keyboard-shortcuts.ts` plain `space`/`j`/`k`/`l`/`arrowleft`/
/// `arrowright`/`home`/`end` (L152,162,172,182,192,202,252,262),
/// `shift+arrowleft`/`shift+arrowright` = ±1s (L212,222),
/// `shift+l` = toggle loop (L352). `Shift+=` is kept as the documented
/// `+` zoom alias (the help panel lists `+/=`); `Shift+-` is a no-op.
///
/// Notes:
/// - Returns `false` without consuming anything while
///   [`Context::wants_keyboard_input`] (a text field etc. has focus).
/// - Matching presses are consumed from the input, so a focused button
///   does not also activate on `Space`.
/// - At most one action fires per call (priority in the order above):
///   `Space` beats `K` beats `J`/`L` beat loop toggle, which beat
///   stepping/±1s seeks, Home/End and zoom; held arrows/zoom keys
///   simply fire again next frame.
/// - `Alt`+anything, `Ctrl`/`Cmd`+anything, and the unbound Shift
///   chords (`Shift+Space`, `Shift+J`, `Shift+K`) are no-ops here and
///   are left unconsumed: Alt/Ctrl/Cmd combos belong to app-level
///   handlers elsewhere (web's `Alt+J`/`Alt+L` cuts, `Alt+arrows`
///   nudges and `Shift+K` add-edit have no native transport op yet,
///   so they must not fall through to the plain shuttle/step actions).
pub fn handle_shortcuts(
    ctx: &Context,
    transport: &mut TransportState,
    view: &mut TimelineViewState,
) -> bool {
    if ctx.wants_keyboard_input() {
        return false;
    }

    // Exact modifiers only (see `take_key_press`): plain = no
    // Shift/Alt/Ctrl/Cmd, Shift chords = Shift alone. Chords queried
    // nowhere below (`Shift+Space`/`Shift+J`/`Shift+K`, Alt+anything,
    // Ctrl/Cmd+anything) stay unconsumed and fire nothing here.
    let (
        space,
        shuttle_back,
        shuttle_stop,
        shuttle_forward,
        loop_toggle,
        left,
        right,
        second_back,
        second_forward,
        home,
        end,
        zoom_in,
        zoom_out,
    ) = ctx.input_mut(|input| {
        let zoom_in_plain = take_key_press(input, Key::Equals, true, false);
        let zoom_in_shift = take_key_press(input, Key::Equals, true, true);
        (
            take_key_press(input, Key::Space, false, false),
            take_key_press(input, Key::J, false, false),
            take_key_press(input, Key::K, false, false),
            take_key_press(input, Key::L, false, false),
            take_key_press(input, Key::L, false, true),
            take_key_press(input, Key::ArrowLeft, true, false),
            take_key_press(input, Key::ArrowRight, true, false),
            take_key_press(input, Key::ArrowLeft, true, true),
            take_key_press(input, Key::ArrowRight, true, true),
            take_key_press(input, Key::Home, false, false),
            take_key_press(input, Key::End, false, false),
            zoom_in_plain | zoom_in_shift,
            take_key_press(input, Key::Minus, true, false),
        )
    });

    if space {
        transport.toggle_playing();
        true
    } else if shuttle_stop {
        transport.shuttle_stop();
        true
    } else if shuttle_back {
        transport.shuttle_reverse();
        true
    } else if shuttle_forward {
        transport.shuttle_forward();
        true
    } else if loop_toggle {
        transport.toggle_loop();
        true
    } else if left {
        transport.step_frame(-1);
        true
    } else if right {
        transport.step_frame(1);
        true
    } else if second_back {
        // Web `playback.secondBack`: ±1s seek (its `seek` pauses);
        // `stop()` mirrors the frame-step/Home/End seek keys here.
        transport.seek_by(-1.0);
        transport.stop();
        true
    } else if second_forward {
        transport.seek_by(1.0);
        transport.stop();
        true
    } else if home {
        transport.seek_clamped(0.0);
        transport.stop();
        true
    } else if end {
        transport.seek_clamped(transport.duration_sec);
        transport.stop();
        true
    } else if zoom_in {
        view.zoom_in();
        true
    } else if zoom_out {
        view.zoom_out();
        true
    } else {
        false
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(actual: f64, expected: f64, tol: f64) {
        assert!(
            (actual - expected).abs() < tol,
            "expected {expected} +/- {tol}, got {actual}"
        );
    }

    // --- tick --------------------------------------------------------------

    #[test]
    fn tick_advances_only_while_playing() {
        let mut t = TransportState::new(10.0, 30.0);
        t.tick(0.5);
        assert_eq!(t.playhead_sec, 0.0, "paused tick is a no-op");
        t.play();
        t.tick(0.25);
        approx(t.playhead_sec, 0.25, 1e-9);
        assert!(t.playing);
        t.tick(0.0);
        t.tick(-1.0);
        t.tick(f64::NAN);
        approx(t.playhead_sec, 0.25, 1e-9,);
    }

    #[test]
    fn tick_stops_at_end_of_known_duration() {
        let mut t = TransportState::new(1.0, 30.0);
        t.play();
        t.tick(10.0);
        assert_eq!(t.playhead_sec, 1.0);
        assert!(!t.playing, "stops at the end");
        assert_eq!(t.rate, 1.0, "shuttle rate reset on stop");
        // ...and play() restarts from the beginning.
        t.play();
        assert_eq!(t.playhead_sec, 0.0);
        assert!(t.playing);
    }

    #[test]
    fn tick_loops_when_enabled() {
        let mut t = TransportState::new(10.0, 30.0);
        t.loop_enabled = true;
        t.seek_clamped(9.5);
        t.play();
        t.tick(1.0);
        approx(t.playhead_sec, 0.5, 1e-9);
        assert!(t.playing, "looping keeps playing");
        // Overshoot spanning several loops wraps by remainder.
        t.tick(25.0);
        approx(t.playhead_sec, 5.5, 1e-9);
        assert!(t.playing);
    }

    #[test]
    fn tick_unknown_duration_is_unbounded_above() {
        let mut t = TransportState::new(0.0, 30.0);
        t.play();
        t.tick(12345.0);
        assert_eq!(t.playhead_sec, 12345.0);
        assert!(t.playing, "no end to stop at");
    }

    #[test]
    fn shuttle_reverse_ticks_backwards_and_stops_at_zero() {
        let mut t = TransportState::new(10.0, 30.0);
        t.seek_clamped(5.0);
        t.shuttle_reverse();
        assert_eq!(t.rate, -1.0);
        assert!(t.playing);
        t.tick(1.5);
        approx(t.playhead_sec, 3.5, 1e-9);
        t.tick(100.0);
        assert_eq!(t.playhead_sec, 0.0);
        assert!(!t.playing, "reverse playback stops at zero");
    }

    #[test]
    fn shuttle_reverse_loops_to_the_end_when_enabled() {
        let mut t = TransportState::new(10.0, 30.0);
        t.loop_enabled = true;
        t.seek_clamped(0.5);
        t.shuttle_reverse();
        t.tick(1.0);
        approx(t.playhead_sec, 9.5, 1e-9);
        assert!(t.playing);
    }

    #[test]
    fn shuttle_keys_escalate_and_cap() {
        let mut t = TransportState::new(60.0, 30.0);
        t.shuttle_forward();
        assert_eq!(t.rate, 1.0, "first L from stop is 1x");
        t.shuttle_forward();
        assert_eq!(t.rate, 2.0);
        t.shuttle_forward();
        assert_eq!(t.rate, 4.0);
        t.shuttle_forward();
        assert_eq!(t.rate, MAX_SHUTTLE_RATE, "capped");
        // Switching direction restarts at 1x in the new direction.
        t.shuttle_reverse();
        assert_eq!(t.rate, -1.0);
        t.shuttle_reverse();
        assert_eq!(t.rate, -2.0);
        t.shuttle_stop();
        assert!(!t.playing);
        assert_eq!(t.rate, 1.0);
        // Rate multiplies the tick.
        t.shuttle_reverse();
        t.shuttle_reverse();
        t.seek_clamped(10.0);
        t.tick(1.0);
        approx(t.playhead_sec, 8.0, 1e-9);
    }

    #[test]
    fn set_rate_clamps_and_drives_playing() {
        let mut t = TransportState::new(60.0, 30.0);
        t.set_rate(99.0);
        assert_eq!(t.rate, MAX_SHUTTLE_RATE);
        assert!(t.playing);
        t.set_rate(-99.0);
        assert_eq!(t.rate, -MAX_SHUTTLE_RATE);
        t.set_rate(0.0);
        assert!(!t.playing);
        t.set_rate(f64::NAN);
        assert_eq!(t.rate, 1.0);
        assert!(t.playing);
    }

    // --- seeking -------------------------------------------------------------

    #[test]
    fn seek_clamped_clamps_both_ends() {
        let mut t = TransportState::new(10.0, 30.0);
        assert_eq!(t.seek_clamped(-5.0), 0.0);
        assert_eq!(t.seek_clamped(999.0), 10.0);
        assert_eq!(t.seek_clamped(4.25), 4.25);
        assert_eq!(t.seek_clamped(f64::NAN), 0.0);
        assert_eq!(t.seek_clamped(f64::NEG_INFINITY), 0.0);
        assert_eq!(t.seek_clamped(f64::INFINITY), 10.0);
    }

    #[test]
    fn seek_clamped_unknown_duration_has_no_upper_bound() {
        let mut t = TransportState::new(0.0, 30.0);
        assert_eq!(t.seek_clamped(12345.0), 12345.0);
        assert_eq!(t.seek_clamped(-3.0), 0.0);
        assert_eq!(t.seek_clamped(f64::INFINITY), 0.0);
    }

    #[test]
    fn seek_by_clamps_and_ignores_nonfinite_deltas() {
        let mut t = TransportState::new(10.0, 30.0);
        t.seek_clamped(9.0);
        assert_eq!(t.seek_by(5.0), 10.0);
        assert_eq!(t.seek_by(-50.0), 0.0);
        t.seek_clamped(5.0);
        assert_eq!(t.seek_by(f64::NAN), 5.0);
        assert_eq!(t.seek_by(f64::INFINITY), 5.0);
    }

    #[test]
    fn set_duration_reclamps_playhead() {
        let mut t = TransportState::new(10.0, 30.0);
        t.seek_clamped(9.0);
        t.set_duration(4.0);
        assert_eq!(t.playhead_sec, 4.0);
        t.set_duration(-1.0);
        assert_eq!(t.duration_sec, 0.0, "invalid duration means unknown");
        assert_eq!(t.playhead_sec, 4.0, "no upper clamp when unknown");
    }

    // --- frame stepping -------------------------------------------------------

    #[test]
    fn step_frame_at_2997_moves_one_rational_frame() {
        // 29.97 as the UI spells it: one frame is 1/29.97 s, within float
        // tolerance of the exact NTSC interval 1001/30000 s.
        let mut t = TransportState::new(200.0, 29.97);
        let one = t.step_frame(1);
        approx(one, 1.0 / 29.97, 1e-9);
        approx(one, 1001.0 / 30000.0, 1e-7);
        // 2997 of those frames make (to float tolerance) exactly 100 s.
        let mut t = TransportState::new(200.0, 29.97);
        for _ in 0..2997 {
            t.step_frame(1);
        }
        approx(t.playhead_sec, 100.0, 1e-6);
        assert!(
            (2996..=2997).contains(&t.current_frame()),
            "frame index within float tolerance of 2997, got {}",
            t.current_frame()
        );
    }

    #[test]
    fn step_frame_with_exact_ntsc_rate() {
        let mut t = TransportState::new(200.0, 30000.0 / 1001.0);
        approx(t.step_frame(1), 1001.0 / 30000.0, 1e-12);
        approx(t.step_frame(-1), 0.0, 1e-12);
    }

    #[test]
    fn step_frame_from_fractional_position_lands_on_next_boundary() {
        let mut t = TransportState::new(10.0, 30.0);
        t.seek_clamped(1.01); // frame 30.3
        approx(t.step_frame(1), 31.0 / 30.0, 1e-9);
        t.seek_clamped(1.01);
        approx(t.step_frame(-1), 1.0, 1e-9);
        // From exactly on a boundary it moves a full frame.
        t.seek_clamped(1.0); // frame 30 exactly
        approx(t.step_frame(1), 31.0 / 30.0, 1e-9);
        approx(t.step_frame(-1), 1.0, 1e-9);
    }

    #[test]
    fn step_frame_pauses_and_clamps_at_ends() {
        let mut t = TransportState::new(2.0, 25.0);
        t.play();
        t.seek_clamped(1.99);
        t.step_frame(1);
        assert_eq!(t.playhead_sec, 2.0, "clamped at duration");
        assert!(!t.playing, "stepping pauses");
        for _ in 0..100 {
            t.step_frame(-1);
        }
        assert_eq!(t.playhead_sec, 0.0, "clamped at zero");
    }

    #[test]
    fn invalid_fps_falls_back_to_default_when_stepping() {
        let mut t = TransportState::new(10.0, 30.0);
        t.fps = 0.0; // direct field write bypasses normalization
        assert_eq!(t.frame_rate(), DEFAULT_FPS);
        approx(t.step_frame(1), 1.0 / DEFAULT_FPS, 1e-9);
        assert_eq!(t.fps, 0.0, "stepping does not rewrite the stored fps");
    }

    // --- play/pause -------------------------------------------------------------

    #[test]
    fn toggle_playing_round_trips_and_play_restarts_at_end() {
        let mut t = TransportState::new(10.0, 30.0);
        t.toggle_playing();
        assert!(t.playing);
        t.toggle_playing();
        assert!(!t.playing);
        t.seek_clamped(10.0);
        t.play();
        assert_eq!(t.playhead_sec, 0.0, "play at the end restarts");
        assert!(t.playing);
    }

    // --- timeline view -----------------------------------------------------------

    #[test]
    fn zoom_in_out_steps_and_clamps() {
        let mut v = TimelineViewState::new();
        assert_eq!(v.px_per_sec, DEFAULT_PX_PER_SEC);
        assert_eq!(v.zoom_in(), DEFAULT_PX_PER_SEC * ZOOM_FACTOR);
        assert_eq!(v.zoom_out(), DEFAULT_PX_PER_SEC);
        for _ in 0..100 {
            v.zoom_in();
        }
        assert_eq!(v.px_per_sec, MAX_PX_PER_SEC);
        for _ in 0..200 {
            v.zoom_out();
        }
        assert_eq!(v.px_per_sec, MIN_PX_PER_SEC);
        assert_eq!(v.set_px_per_sec(1e9), MAX_PX_PER_SEC);
        assert_eq!(v.set_px_per_sec(0.0), DEFAULT_PX_PER_SEC);
        assert_eq!(v.set_px_per_sec(f32::NAN), DEFAULT_PX_PER_SEC);
    }

    #[test]
    fn view_clamp_sanitizes_direct_field_writes() {
        let mut v = TimelineViewState {
            px_per_sec: 999_999.0,
            scroll_x: -50.0,
        };
        v.clamp();
        assert_eq!(v.px_per_sec, MAX_PX_PER_SEC);
        assert_eq!(v.scroll_x, 0.0);
        v.px_per_sec = f32::INFINITY;
        v.scroll_x = f32::NAN;
        v.clamp();
        assert_eq!(v.px_per_sec, DEFAULT_PX_PER_SEC);
        assert_eq!(v.scroll_x, 0.0);
        assert_eq!(v.scroll_by(120.5), 120.5);
        assert_eq!(v.scroll_by(-1000.0), 0.0, "scroll never goes negative");
    }

    #[test]
    fn view_time_pixel_conversions_round_trip() {
        let mut v = TimelineViewState {
            px_per_sec: 100.0,
            scroll_x: 50.0,
        };
        assert_eq!(v.time_to_x(1.5), 100.0);
        assert_eq!(v.x_to_time(100.0), 1.5);
        assert_eq!(v.x_to_time(-1000.0), 0.0, "times clamp at zero");
        let (start, end) = v.visible_range(800.0);
        assert_eq!(start, 0.5);
        assert_eq!(end, 8.5);
        v.set_scroll_x(-10.0);
        assert_eq!(v.scroll_x, 0.0);
    }

    #[test]
    fn zoom_to_fit_uses_full_width_and_resets_scroll() {
        let mut v = TimelineViewState {
            px_per_sec: 10.0,
            scroll_x: 500.0,
        };
        assert_eq!(v.zoom_to_fit(10.0, 1000.0), 100.0);
        assert_eq!(v.scroll_x, 0.0);
        assert_eq!(v.zoom_to_fit(100_000.0, 1000.0), MIN_PX_PER_SEC, "clamped");
        let before = v.px_per_sec;
        assert_eq!(v.zoom_to_fit(0.0, 1000.0), before, "bad input is a no-op");
        v.reset_zoom();
        assert_eq!(v.px_per_sec, DEFAULT_PX_PER_SEC);
        assert_eq!(v.scroll_x, 0.0);
    }

    // --- shortcuts ----------------------------------------------------------------

    #[test]
    fn handle_shortcuts_space_arrows_home_end_and_zoom() {
        use egui::{Event, Modifiers, RawInput};

        fn key_event(key: Key, repeat: bool) -> Event {
            Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat,
                modifiers: Modifiers::NONE,
            }
        }

        let ctx = Context::default();
        let mut transport = TransportState::new(10.0, 30.0);
        let mut view = TimelineViewState::new();

        // Space toggles play, then — crucially — an OS key-repeat of
        // Space does not toggle it back.
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::Space, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        assert!(transport.playing);
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::Space, true)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(!handle_shortcuts(&ctx, &mut transport, &mut view));
        assert!(transport.playing, "repeat Space must not re-toggle");

        // L escalates the shuttle, K stops it.
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::L, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        assert_eq!(transport.rate, 2.0);
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::K, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        assert!(!transport.playing);
        assert_eq!(transport.rate, 1.0);

        // Arrow steps a frame (and repeats are allowed through).
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::ArrowRight, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        approx(transport.playhead_sec, 1.0 / 30.0, 1e-9);

        // End jumps to the duration, Home back to zero.
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::End, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        assert_eq!(transport.playhead_sec, 10.0);
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::Home, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        assert_eq!(transport.playhead_sec, 0.0);

        // `=` zooms the timeline view in.
        let zoom_before = view.px_per_sec;
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::Equals, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(handle_shortcuts(&ctx, &mut transport, &mut view));
        assert_eq!(view.px_per_sec, zoom_before * ZOOM_FACTOR);

        // An unrelated key is not handled.
        let _ = ctx.run(
            RawInput {
                events: vec![key_event(Key::A, false)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(!handle_shortcuts(&ctx, &mut transport, &mut view));
    }

    #[test]
    fn handle_shortcuts_exact_modifiers_shift_alt_ctrl() {
        use egui::{Event, Modifiers, RawInput};

        fn key_event(key: Key, repeat: bool, modifiers: Modifiers) -> Event {
            Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat,
                modifiers,
            }
        }

        fn press(
            ctx: &Context,
            transport: &mut TransportState,
            view: &mut TimelineViewState,
            event: Event,
        ) -> bool {
            let _ = ctx.run(
                RawInput {
                    events: vec![event],
                    ..Default::default()
                },
                |_| {},
            );
            handle_shortcuts(ctx, transport, view)
        }

        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        let alt = Modifiers {
            alt: true,
            ..Modifiers::NONE
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let command = Modifiers {
            command: true,
            ..Modifiers::NONE
        };

        let ctx = Context::default();
        let mut transport = TransportState::new(10.0, 30.0);
        let mut view = TimelineViewState::new();
        transport.seek_clamped(5.0);

        // Plain unchanged: ArrowRight still steps exactly one frame.
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowRight, false, Modifiers::NONE)
        ));
        approx(transport.playhead_sec, 5.0 + 1.0 / 30.0, 1e-9);

        // Shift+arrows seek ±1s (not a frame step), stop playback like
        // the other seek keys, allow repeat while held, clamp at ends.
        transport.seek_clamped(5.0);
        transport.play();
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowRight, false, shift)
        ));
        approx(transport.playhead_sec, 6.0, 1e-9);
        assert!(!transport.playing, "±1s seek stops playback");
        assert_eq!(transport.rate, 1.0);
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowRight, true, shift)
        ));
        approx(transport.playhead_sec, 7.0, 1e-9);
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowLeft, false, shift)
        ));
        approx(transport.playhead_sec, 6.0, 1e-9);
        transport.seek_clamped(0.5);
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowLeft, false, shift)
        ));
        assert_eq!(transport.playhead_sec, 0.0, "clamped at zero");

        // Shift+L toggles loop instead of shuttling forward; repeats
        // of the toggle chord do not re-fire.
        assert!(!transport.loop_enabled);
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::L, false, shift)
        ));
        assert!(transport.loop_enabled);
        assert!(!transport.playing, "loop toggle must not shuttle");
        assert_eq!(transport.rate, 1.0);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::L, true, shift)
        ));
        assert!(transport.loop_enabled, "repeat Shift+L must not re-toggle");
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::L, false, shift)
        ));
        assert!(!transport.loop_enabled);

        // Shift+Space / Shift+J / Shift+K are no-ops here (web has no
        // shift+space or shift+j default; shift+k is add-edit, for
        // which transport has no op) and must not hit the plain keys.
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::Space, false, shift)
        ));
        assert!(!transport.playing);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::J, false, shift)
        ));
        assert!(!transport.playing);
        assert_eq!(transport.rate, 1.0);
        transport.shuttle_reverse();
        transport.shuttle_reverse();
        assert_eq!(transport.rate, -2.0);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::K, false, shift)
        ));
        assert!(transport.playing, "Shift+K must not shuttle-stop");
        assert_eq!(transport.rate, -2.0);
        transport.shuttle_stop();

        // Alt+anything is a no-op, never falling through to the plain
        // actions (web Alt+J/L are J/L-cuts, Alt+arrows nudges — no
        // native ops exist for them yet).
        transport.seek_clamped(5.0);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::J, false, alt)
        ));
        assert!(!transport.playing, "Alt+J must not shuttle reverse");
        assert_eq!(transport.rate, 1.0);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::L, false, alt)
        ));
        assert!(!transport.playing, "Alt+L must not shuttle forward");
        assert_eq!(transport.rate, 1.0);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowRight, false, alt)
        ));
        approx(transport.playhead_sec, 5.0, 1e-9);

        // Ctrl/Cmd+anything is left to app-level handlers elsewhere.
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::Space, false, ctrl)
        ));
        assert!(!transport.playing, "Ctrl+Space must not toggle play");
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::Space, false, command)
        ));
        assert!(!transport.playing, "Cmd+Space must not toggle play");
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::ArrowRight, false, ctrl)
        ));
        approx(transport.playhead_sec, 5.0, 1e-9);

        // Documented zoom alias: Shift+= (the `+` key) zooms in;
        // Shift+- and Alt+= do not.
        let zoom_before = view.px_per_sec;
        assert!(press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::Equals, false, shift)
        ));
        assert_eq!(view.px_per_sec, zoom_before * ZOOM_FACTOR);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::Minus, false, shift)
        ));
        assert_eq!(view.px_per_sec, zoom_before * ZOOM_FACTOR);
        assert!(!press(
            &ctx,
            &mut transport,
            &mut view,
            key_event(Key::Equals, false, alt)
        ));
        assert_eq!(view.px_per_sec, zoom_before * ZOOM_FACTOR);
    }
}
