//! Preview pane spike (T502): decode one video frame with ffmpeg and show
//! it in egui, with transport controls.
//!
//! How it works:
//! - [`PreviewPane::set_source`] / [`PreviewPane::load_source`] take a media
//!   path plus the probed dimensions (probing itself is out of scope here).
//! - Whenever the playhead crosses into a new frame (transport buttons,
//!   seek slider, playback tick, or an external [`TransportState`] mutation
//!   such as a timeline scrub), [`PreviewPane::ui`] spawns a `std::thread`
//!   that runs ffmpeg blocking, reads one raw RGBA frame from its stdout
//!   pipe, and sends an
//!   [`egui::ColorImage`] back over an mpsc channel.
//! - `ui` polls that channel every frame and uploads the image as an
//!   [`egui::TextureHandle`] with `Context::load_texture`.
//!
//! Reuse notes (from `apps/desktop-tauri/src-tauri/src/commands/media_ops.rs`
//! `media_native_frame` / `decode_one_frame`, read for this spike): the
//! one-shot shape is the same — spawn ffmpeg per requested frame, require a
//! full `width * height * 4` bytes on stdout (extra bytes truncated), and
//! surface a collapsed ffmpeg-stderr tail on failure. A grab whose
//! dimensions are zero or exceed [`MAX_GRAB_DIMENSION`], or whose
//! `width * height * 4` exceeds [`MAX_GRAB_BYTES`], is rejected before
//! any ffmpeg spawn (T970; see [`grab_frame_too_large`]). Deliberate minimal
//! divergences: seek directly by time (`-ss` before `-i`) instead of by
//! frame index, a plain `scale=<probe w>:<probe h>` filter; the free
//! grab functions can optionally precede it with a `crop=...` filter
//! built from [`crate::crop::CropRect`] (see [`crop_filter_string`]),
//! and the effects-aware free grab ([`grab_frame_rgba_with_effects`])
//! appends the [`crate::effects::ffmpeg_filter_chain`] after the
//! `scale=...` segment in the same single `-vf` argument (mirroring
//! export's T762 composition; [`PreviewPane`] does the same for its
//! grabbed stills when [`PreviewPane::effects`] yield a chain — see
//! [`PreviewPane::set_effects`]), while [`PreviewPane`] itself also
//! consumes its crop ([`PreviewPane::crop`] /
//! [`PreviewPane::set_crop`], T2564): the grab and the decode pump put
//! the [`crop_filter_string`] crop before the `scale=...` to the
//! *cropped* dimensions ([`cropped_grab_dims`]), so the texture and
//! the retained [`PreviewPane::frame_rgba`] hold cropped pixels at
//! cropped dims — scopes therefore measure the cropped program output
//! (mirroring web, whose scopes read the composited program canvas
//! *after* the renderer's crop) — and [`PreviewPane::ui`] paints the
//! texture at full UV ([`PreviewPane::paint_uv_rect`]; applying
//! [`crop_uv_rect`] there would double-crop). The pane likewise
//! consumes an optional [`crate::model::ChromaKeySettings`]
//! ([`PreviewPane::chroma_key`] / [`PreviewPane::set_chroma_key`],
//! T2617): grab and pump splice [`chroma_filter_segment`] after the
//! crop and before the `scale=...` (export order
//! crop→chroma→scale), with disabled/malformed settings leaving the
//! byte-identical baseline argv. The pane likewise consumes
//! visibility masks ([`PreviewPane::masks`] /
//! [`PreviewPane::set_masks`], T2621) — but matte is CPU work, not
//! an ffmpeg filter: there is no second input to `alphamerge` here,
//! so the grabbed RGBA is matted on the grab worker thread after
//! the grab and before conversion (see [`rasterize_mask_alpha`] /
//! [`apply_masks_to_rgba`]), and pumped frames are matted in
//! `poll_pump` from their CPU `rgba` buffer (the pump decodes to
//! CPU bytes, so live playback CAN be matted — at a per-applied-
//! frame rasterize cost, no cache in v1; T2711: pumped frames
//! wider than [`MASK_PUMP_RASTER_MAX_WIDTH`] rasterise their
//! matte at half res instead, with the alpha plane nearest-
//! upscaled — see [`rasterize_mask_alpha_bounded`] — while
//! grabbed stills keep the exact full-res matte). Only
//! `appliesTo=visibility` masks cut the picture in preview v1;
//! `appliesTo=effects` masks and track-matte masks (whose source
//! clip pixels the single-clip pane does not have) are skipped by
//! the rasterizer. The pane likewise consumes per-hue-sector HSL
//! ([`PreviewPane::hsl_sectors`] / [`PreviewPane::set_hsl_sectors`],
//! T2725) — also CPU work, like the matte: there is no ffmpeg
//! per-sector filter, so grabbed RGBA has the sectors applied on
//! the grab worker thread after the grab (exact per-pixel
//! [`crate::color::apply_hsl_sectors_rgba`] via
//! [`apply_preview_hsl_stage`], whose scalar-HSL zeroing prevents
//! double-applying the grade's scalar HSL stage, T2714) and pumped
//! frames are sector-graded in `poll_pump` from their CPU `rgba`
//! buffer (exact at or below
//! [`HSL_SECTORS_PUMP_EXACT_MAX_WIDTH`], generated-LUT trilinear
//! above it — see [`apply_preview_hsl_stage_bounded`]). The pane
//! carries no `ColorGradeState` of its own (the app's T2577
//! WB->grade->LUT post-retain block owns the scalar grade), so the
//! pane paths run the stage with an identity grade: sectors only.
//! The pane likewise consumes a stored warp-stabilization analysis
//! ([`PreviewPane::warp_analysis`] / [`PreviewPane::set_warp_analysis`],
//! T2752) — also CPU work, like the matte and the sector stage: there
//! is no per-frame ffmpeg argv for it, so grabbed RGBA is warped on
//! the grab worker thread after the grab (after matte and sectors)
//! and pumped frames are warped in `poll_pump` from their CPU `rgba`
//! buffer, with the pure plan subset in [`warp_preview_transform`]
//! (cumulative motion, `smoothMotion` Gaussian / `noMotion` midrange
//! target, translation+rotation+scale affine — `stabilizeOnly` at
//! zoom 1, crop framings with a crop-budget solve (auto-scale
//! zoom in the affine; `stabilizeCrop` zoom-1 affine plus the
//! `cropFraction` clear, T2875), no
//! perspective, no rolling-shutter rows, no synthesized edges; see
//! that function's subset boundary and deviations). The pane's
//! effective analysis carries the T2831 plan-global solve (one
//! constant `(strength, zoom)` for the whole analysis, as web —
//! [`warp_plan_global_solve`]) and
//! [`WarpAnalysisData::transform_at`] plans through
//! [`warp_preview_transform_global`] when it is present, so the
//! preview zoom never pulses; the bare per-frame
//! [`warp_preview_transform`] (T2795 solve on one frame's delta) is
//! retained verbatim for direct callers/tests.
//! applied by
//! [`apply_affine_warp_rgba`]. Pumped frames wider than
//! [`WARP_PUMP_MAX_WIDTH`] are delivered unwarped (grabbed stills
//! stay exact at any size), and an active pane crop also leaves
//! frames unwarped (the grab chain has already discarded the
//! full-frame pixels the warp sampler needs — see
//! [`WarpAnalysisData`]'s pane docs). The app feed that parses a
//! clip's stored `warpAnalysis` into a [`WarpAnalysisData`] beside
//! `set_masks` is a documented follow-up in `app.rs` (see
//! [`PreviewPane::set_warp_analysis`]).
//! [`crop_uv_rect`] remains
//! the pure UV mapping for uncropped full-frame textures (no rotation or
//! colour-matrix handling), 8-bit `rgba` only (no
//! `rgba64le`), no frame cache and no past-end bisection. Paused/still
//! display is paced by ffmpeg spawns; continuous playing display uses
//! the decode pump described below.
//!
//! Playback loop (T526): [`PreviewPane::ui`] derives `dt` from the diff of
//! egui input time (`InputState::time`) between frames (the previous frame's
//! time is stored in the pane; the first frame and non-monotonic/non-finite
//! clocks yield `dt == 0`, and the anchor is updated every frame — even
//! while paused — so resuming does not jump). It then calls
//! [`PreviewPane::tick`], which advances the transport and requests a grab
//! only when the playhead crosses into a new frame (see [`should_grab`] /
//! [`frame_index`]), reusing the one-grab-in-flight machinery.
//!
//! Continuous playback (T716): while playing with a valid file source the
//! pane instead keeps one long-lived [`crate::playback::FramePump`]
//! running (started at the playhead; see `sync_pump`/`pump_config_for`)
//! and uploads its newest frame each frame via `poll_latest`, reusing the
//! texture handle (`set`) exactly like the grab path. The pump is built
//! effects-aware ([`pump_config_for_with_effects`]): when the pane's
//! [`PreviewPane::effects`] yield a chain, it threads through
//! [`crate::playback::FramePumpConfig::with_vf_chain`] so pumped frames
//! are effected exactly like grabbed stills, and `sync_pump` restarts a
//! running pump when the wanted config (source/size/fps/`vf_chain`
//! fingerprint) no longer matches the running one. Pausing stops the
//! pump and keeps the last texture; a seek/step (detected as a playhead
//! jump beyond the expected tick advance, see [`pump_seek_detected`])
//! stops and restarts it at the new time; pump start failure/EOF-end
//! falls back to the one-frame grab path above, which still supplies
//! every paused/seek still. Pump frames are paced against the playhead
//! clock (T760): each frame's timeline pts (the pump's start playhead
//! plus its `pts_sec`) is compared with the current transport playhead
//! by [`pump_frame_timing`] — a frame more than 1.5 frames ahead is held
//! in a single pending-frame buffer until the playhead catches up, a
//! frame more than 4 frames behind is dropped (on top of `poll_latest`
//! already dropping stale channel frames), and anything within those
//! tolerances is uploaded; there is still no audio.
//!
//! External-playing mirror (T860): an embedder that owns the canonical
//! transport (and therefore advances/copies the playhead itself, keeping
//! `transport.playing == false` in the pane so its 1x tick cannot
//! double-advance) can call [`PreviewPane::set_external_playing`] with
//! the canonical playing state. The mirror then counts as "playing" for
//! pump purposes only — [`PreviewPane::effective_playing`] drives
//! `sync_pump` lifecycle and every `should_use_pump` gate — while
//! playhead advancement remains caller-driven: [`PreviewPane::tick`]
//! still advances `transport` only when `transport.playing` (pane-owned
//! playback), never from the mirror, and the transport bar is unchanged.
//!
//! Pump throughput status (T1403): [`PreviewPane::pump_frames_per_second`]
//! rates the pumped frames `poll_pump` actually applied over a trailing
//! [`PUMP_FPS_WINDOW`] (see [`fps_from_samples`]), falling back briefly to
//! the pump's own emitted-frame stats at startup;
//! [`PreviewPane::pump_is_active`] requires a live pump whose latest
//! applied frame is fresh, and [`PreviewPane::pump_status_text`] renders
//! exactly `Pump N.N fps` while active and `Grab` otherwise, for the
//! app status display / manual verification in the PUMP-MIRROR-SPEC
//! V-steps (the `app.rs` wiring is a follow-up; see that method's docs).
//!
//! Retained frame RGBA (T1653): besides the texture, the pane keeps the
//! latest successfully applied frame's raw RGBA buffer (see
//! [`PreviewPane::frame_rgba`]) for consumers such as colour scopes,
//! which need sample access the texture handle cannot give back. The
//! grab path retains every applied still (the paused/grading case
//! scopes are used in); the pump path retains at most every
//! [`FRAME_RGBA_PUMP_RETAIN_INTERVAL`] so a 4K frame is not cloned on
//! every playback frame. Exactly one frame is kept, at full size and
//! as-is (no downscale): ~33MB at 4K, cleared on source load/clear.
//!
//! Pool thumbnail upload (T1828): [`upload_thumbnail_rgba`] uploads a
//! caller-supplied raw RGBA thumbnail into the pane's separate
//! [`PreviewPane::thumb_texture()`] slot, reusing the program frame's
//! [`rgba_to_color_image`] conversion and `TextureOptions::LINEAR`
//! load/`set` machinery (see `upload_color_image`) without touching
//! the program frame texture. The app-shell pool wiring (filling the
//! slot from the media-pool thumbnail cache) is a follow-up; this is
//! the texture-upload seam only.
//!
//! Preview frame label (T1917): [`preview_frame_label`] renders the
//! retained program frame's dimensions from [`PreviewPane::frame_rgba`]
//! as exactly `{width}x{height}`, or exactly `No frame` when no frame
//! is retained. It is dims-only: the pane has no retained-frame
//! counter field to stamp with a frame number (see that function's
//! docs).
//!
//! Frame LUT (T1971): [`apply_lut_picker_to_frame`] clones raw RGBA
//! and grades the clone through
//! [`crate::color::apply_lut_with_intensity`] when the
//! [`crate::color::LutPickerState`] is active
//! ([`crate::color::LutPickerState::is_active`]);
//! [`preview_frame_with_lut`] is the same over the retained frame
//! from [`PreviewPane::frame_rgba`]. Both return `None` when the
//! picker is inactive (and the latter also when no frame is
//! retained).
//!
//! Program frame upload (T1974): [`PreviewPane::set_program_frame_rgba`]
//! (also callable as the free `set_program_frame_rgba` wrapper, mirroring
//! [`upload_thumbnail_rgba`]'s free-function seam) installs
//! caller-supplied raw RGBA — e.g. a LUT-graded clone from
//! [`preview_frame_with_lut`] / [`apply_lut_picker_to_frame`] — into the
//! program texture slot and the retained [`PreviewPane::frame_rgba`]
//! buffer, so the supplied pixels are both shown and read back by
//! scopes. Validation failures leave the pane untouched (see that
//! method).
//!
//! Frame fingerprint (T2016): [`frame_fingerprint`] is a pure
//! FNV-1a 64-bit fingerprint over a frame's dimensions (as
//! little-endian bytes) and every RGBA byte, and [`frames_match`] is
//! fingerprint equality over two frames — a change-detection guard
//! (e.g. skipping a redundant LUT re-grade or re-upload when the
//! retained frame is unchanged) whose `true` is collision-accepting
//! by design. Hashing is full-frame and therefore O(n) per call, so
//! callers should fingerprint on frame-replacement events (a newly
//! grabbed/retained frame), not per repaint. Pure helpers only: no
//! pane state or call site changes here.
//!
//! Colour scopes panel (T1738; MIGRATION 3.3.8 mount): [`paint_scopes`]
//! (alias [`render_scopes_panel`]) builds the histogram, waveform, and
//! vectorscope data from that retained frame via the landed builders in
//! `crate::color` / `crate::waveform` (over a frame centre-sampled to
//! [`SCOPES_MAX_DIMENSION`] when larger, T2268 — the builders take no
//! stride) and paints each enabled scope,
//! gated by [`ScopesPanelState`]. [`PreviewPane::ui`] does not call it
//! yet — the app mount (beside/below the pane, fed by
//! [`PreviewPane::frame_rgba`]) is a documented follow-up on
//! [`paint_scopes`], so the existing pane layout is unchanged.
//!
//! Preview zoom (T2301): [`PreviewPane::zoom_percent`] (default
//! [`PREVIEW_ZOOM_DEFAULT_PERCENT`] = 100) scales the letterboxed
//! program texture painted by [`PreviewPane::ui`]: 100 fits exactly
//! (the pre-zoom behaviour), below 100 shrinks it centred, above 100
//! magnifies it centred and clipped to the picture rect. Paint-only:
//! it never re-grabs or restarts the pump, placeholder text stays
//! unscaled, and source load/clear preserve it. The app header zoom
//! dropdown is a follow-up feeding
//! [`PreviewPane::set_zoom_percent`].
//!
//! Preview guide overlays (T2634): [`PreviewPane::guides`] (a
//! [`GuidesState`], all-off by default — see its docs for the audit)
//! is painted by [`PreviewPane::ui`] over the fitted program rect,
//! after the frame image and before the transport bar, via the pure
//! [`guide_line_segments`] geometry and [`paint_guides`]: the centre
//! cross, the rule-of-thirds grid, and the title-safe
//! ([`GUIDE_TITLE_SAFE_INSET_FRACTION`]) / action-safe
//! ([`GUIDE_ACTION_SAFE_INSET_FRACTION`]) inset rects. Paint-only and
//! decorative (no allocation, no click sense), and cropping is
//! already in the fitted rect's aspect because the grab/pump crop
//! (T2564) — so guides always sit inside the painted picture. The
//! app header's single `Guides` checkbox still paints thirds+centre
//! app-side (T2291); rewiring it to feed [`PreviewPane::set_guides`]
//! (and dropping that app-side paint so the two do not double up) is
//! the documented `app.rs` follow-up.
//!
//! Planar anchor quad overlay (T2682): [`PreviewPane::planar_quad`]
//! (a flat `[f32; 8]` of normalized *source-frame* fractions,
//! TL TR BR BL — the `planar_anchor_override` spelling the app
//! inspector feeds numerically, T2674) is painted by
//! [`PreviewPane::ui`] over the fitted (zoomed, when zoomed) program
//! rect, after the guides: the quad outline, four corner handles
//! labelled TL/TR/BR/BL, and pointer drag on the handle rects
//! (web drags the same corners on its Program monitor). Because
//! the grab/pump-cropped texture paints at full UV (T2564), a
//! source fraction is mapped into the fitted rect through
//! [`crop_uv_rect`] of the pane crop (the identity when uncropped)
//! and clamped to the fitted rect at paint, so handles always sit
//! on the painted picture. Paint/drag only: setting or dragging
//! the quad never re-grabs a frame or restarts the pump. A drag
//! mutates the pane field in place and sets
//! [`PreviewPane::planar_quad_edited`]; [`PreviewPane::ui`] still
//! returns `()`, so the embedder syncs the result back (inspector
//! props + its planar anchor override) after `ui` — that `app.rs`
//! feeding/sync wiring is the documented follow-up (see
//! [`PreviewPane::set_planar_quad`]).
//!
//! Caption cue overlay (T3040): [`PreviewPane::captions`] (model
//! subtitles fed by the embedder) is painted by [`PreviewPane::ui`]
//! over the fitted program rect, after the planar quad and before
//! the transport bar, via [`paint_preview_captions`]: the cues
//! active at the playhead (hidden cues skipped, T2983 burn-in
//! parity) render with their model's font size / text colour /
//! vertical position (the fields burn-in's
//! `crate::export::ass_style_from_subtitle` consumes), their
//! horizontal alignment from `cue_settings.align` (read by no
//! burn-in consumer — `CaptionCueView` carries no cue settings),
//! and a background box when `style.background_color` is present
//! and not transparent. Paint-only: feeding cues never re-grabs a
//! frame or restarts the pump. The app feed from
//! `project.timeline.subtitles` is a documented follow-up in
//! `app.rs` (see [`PreviewPane::set_captions`]); until it lands a
//! default pane paints byte-identically to before.
//!
//! Pane loop range (T2441): [`TransportState`] carries `loop_enabled` /
//! `loop_in_sec` / `loop_out_sec` (defaults off/unset, cleared on
//! source load/clear), mirroring canonical `transport::TransportState`
//! loop semantics in miniature; [`TransportState::tick`] wraps via
//! [`advance_playhead_with_loop`], and the transport bar paints
//! In/Out/Loop buttons plus a loop indicator. This module handles no
//! keyboard shortcuts, so those buttons carry no key claims.
//!
//! ffmpeg lookup: delegated to [`crate::export::ffmpeg_program`]
//! (T1574, mirroring T1510) — `OPENREEL_FFMPEG`, then
//! `OPENREEL_FFMPEG_PATH` / `OPENEDITOR_FFMPEG_PATH`, then a `PATH`
//! search, else bare `"ffmpeg"` (see [`ffmpeg_path`]).

use egui::{
    Align2, Button, Color32, ColorImage, Context, CursorIcon, FontId, Id, Label, Painter, Pos2,
    Rect, Sense, Shape, Slider, Stroke, TextureHandle, TextureOptions, Ui, Vec2,
};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::crop::{CropRect, MIN_VISIBLE_FRACTION};
use crate::playback::{
    FramePump, FramePumpConfig, PumpedFrame, MAX_DIMENSION as PUMP_MAX_DIMENSION,
    MAX_FRAME_BYTES as PUMP_MAX_FRAME_BYTES,
};

// ---------------------------------------------------------------------------
// Transport state
// ---------------------------------------------------------------------------

/// Playhead/playback state shared between the preview pane and (later) a
/// timeline. `duration_sec == 0.0` means "unknown": the playhead is then
/// only clamped at zero.
#[derive(Debug, Clone, PartialEq)]
pub struct TransportState {
    pub playhead_sec: f64,
    pub playing: bool,
    pub duration_sec: f64,
    /// Used by frame stepping; defaults to 30 fps until a probe provides
    /// the real rate.
    pub frame_rate: f64,
    /// Marked-range wrap master switch (T2441), mirroring canonical
    /// `transport::TransportState::loop_enabled`: while true a valid
    /// marked range bounds [`Self::tick`] wrapping, and with no valid
    /// range a known duration wraps full-timeline instead of stopping.
    /// Defaults to `false`; cleared on source load/clear (the transport
    /// is rebuilt there).
    pub loop_enabled: bool,
    /// Marked loop-range start in seconds (`>= 0.0` when set via
    /// [`Self::set_loop_in`]); `None` when unset (the default, and after
    /// a source load/clear).
    pub loop_in_sec: Option<f64>,
    /// Marked loop-range end in seconds (`> loop_in_sec` when both are
    /// set via the setters); `None` when unset. Only bounds tick
    /// wrapping while [`Self::loop_enabled`] is true and the range is
    /// valid for the current duration (see [`Self::effective_loop_range`]).
    pub loop_out_sec: Option<f64>,
}

fn sanitize_sec(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

/// Effective frame rate: the stored value when finite and within a sane
/// band (`0.1..=1000.0` fps), otherwise the 30 fps default used across
/// this module. Probe garbage such as `1e-300` or `1e308` fps falls back
/// rather than producing huge seeks / saturated frame indices.
fn effective_fps(fps: f64) -> f64 {
    if fps.is_finite() && (0.1..=1000.0).contains(&fps) {
        fps
    } else {
        30.0
    }
}

impl TransportState {
    pub fn new(duration_sec: f64) -> Self {
        Self {
            playhead_sec: 0.0,
            playing: false,
            duration_sec: sanitize_sec(duration_sec),
            frame_rate: 30.0,
            loop_enabled: false,
            loop_in_sec: None,
            loop_out_sec: None,
        }
    }

    /// Restart-from-zero for Play pressed at (or past) the end of a known
    /// duration, like most editors: without it Play at end-of-media is
    /// dead, because the next tick would immediately clamp + pause.
    fn restart_playhead_if_at_end(&mut self) {
        let duration = sanitize_sec(self.duration_sec);
        if duration > 0.0 && sanitize_sec(self.playhead_sec) >= duration {
            self.playhead_sec = 0.0;
        }
    }

    pub fn play(&mut self) {
        self.restart_playhead_if_at_end();
        self.playing = true;
    }

    pub fn pause(&mut self) {
        self.playing = false;
    }

    pub fn toggle_playing(&mut self) {
        if !self.playing {
            self.restart_playhead_if_at_end();
        }
        self.playing = !self.playing;
    }

    pub fn seek(&mut self, sec: f64) {
        self.playhead_sec = sanitize_sec(sec);
        self.clamp_playhead();
    }

    /// Step by `delta_frames` frames (at [`Self::frame_rate`]); pauses, like
    /// most editors' frame-step keys.
    pub fn step_frame(&mut self, delta_frames: i32) {
        self.pause();
        self.playhead_sec += delta_frames as f64 / effective_fps(self.frame_rate);
        self.clamp_playhead();
    }

    pub fn step_forward(&mut self) {
        self.step_frame(1);
    }

    pub fn step_back(&mut self) {
        self.step_frame(-1);
    }

    /// Toggle looping (`loop_enabled`, the master switch) and return the
    /// new value (T2441), mirroring canonical
    /// `transport::TransportState::toggle_loop`. The marked range (if
    /// any) is left untouched.
    pub fn toggle_loop(&mut self) -> bool {
        self.loop_enabled = !self.loop_enabled;
        self.loop_enabled
    }

    /// Mark the loop-range start at `sec`, returning whether it was
    /// stored (T2441). `sec` must be finite and `>= 0.0`; when an out
    /// point is already stored, `sec` must also be `< loop_out_sec`.
    /// Any rejection leaves the state unchanged. Mirrors canonical
    /// `transport::TransportState::set_loop_in`.
    pub fn set_loop_in(&mut self, sec: f64) -> bool {
        if !sec.is_finite() || sec < 0.0 {
            return false;
        }
        if let Some(out) = self.loop_out_sec {
            if sec.partial_cmp(&out) != Some(std::cmp::Ordering::Less) {
                return false;
            }
        }
        // Normalize `-0.0` to `0.0`.
        self.loop_in_sec = Some(if sec == 0.0 { 0.0 } else { sec });
        true
    }

    /// Mark the loop-range end at `sec`, returning whether it was
    /// stored (T2441). Mirror of [`Self::set_loop_in`]: `sec` must be
    /// finite and `>= 0.0` and, when an in point is already stored,
    /// `> loop_in_sec`; any rejection leaves the state unchanged.
    pub fn set_loop_out(&mut self, sec: f64) -> bool {
        if !sec.is_finite() || sec < 0.0 {
            return false;
        }
        if let Some(inn) = self.loop_in_sec {
            if sec.partial_cmp(&inn) != Some(std::cmp::Ordering::Greater) {
                return false;
            }
        }
        self.loop_out_sec = Some(if sec == 0.0 { 0.0 } else { sec });
        true
    }

    /// Mark the loop in point at the (sanitised, not duration-clamped)
    /// playhead, returning whether it was stored (T2441). When a valid
    /// out point is stored the candidate is clamped to at most
    /// `out - MIN_LOOP_SEC` (floored at `0.0`) instead of rejecting a
    /// playhead at/past the out point; an invalid stored out point
    /// provides no clamp bound. Durations/points are otherwise as in
    /// [`Self::set_loop_in`]. `loop_enabled` is untouched.
    pub fn set_loop_in_at_playhead(&mut self) -> bool {
        let playhead = sanitize_sec(self.playhead_sec);
        let candidate = match self.loop_out_sec.and_then(valid_loop_endpoint) {
            Some(out) => playhead.min((out - crate::transport::MIN_LOOP_SEC).max(0.0)),
            None => playhead,
        };
        self.set_loop_in(candidate)
    }

    /// Mark the loop out point at the playhead (T2441), the mirror of
    /// [`Self::set_loop_in_at_playhead`]: the candidate is clamped to
    /// at least `in + MIN_LOOP_SEC` when a valid in point is stored.
    pub fn set_loop_out_at_playhead(&mut self) -> bool {
        let playhead = sanitize_sec(self.playhead_sec);
        let candidate = match self.loop_in_sec.and_then(valid_loop_endpoint) {
            Some(inn) => playhead.max(inn + crate::transport::MIN_LOOP_SEC),
            None => playhead,
        };
        self.set_loop_out(candidate)
    }

    /// Clear both marked loop-range endpoints (T2441). `loop_enabled`
    /// and the playhead are untouched, so with looping on the next
    /// [`Self::tick`] wrap is full-timeline again.
    pub fn clear_loop_range(&mut self) {
        self.loop_in_sec = None;
        self.loop_out_sec = None;
    }

    /// The marked `(in, out)` range, iff both endpoints are set and
    /// valid (finite, `>= 0.0`, `in < out`) (T2441). Ignores the
    /// duration and `loop_enabled`; use [`Self::effective_loop_range`]
    /// for the range that bounds [`Self::tick`] wrapping.
    pub fn loop_range(&self) -> Option<(f64, f64)> {
        let inn = self.loop_in_sec?;
        let out = self.loop_out_sec?;
        if inn.is_finite() && out.is_finite() && inn >= 0.0 && out > inn {
            Some((inn, out))
        } else {
            None
        }
    }

    /// The loop range that bounds [`Self::tick`] wrapping at the
    /// stored duration (T2441), purely. Unknown duration yields the
    /// raw [`Self::loop_range`]; for a known duration the out point is
    /// clamped to it, and a range wholly at/past the end yields `None`.
    /// `loop_enabled` is not consulted.
    pub fn effective_loop_range(&self) -> Option<(f64, f64)> {
        let (inn, out) = self.loop_range()?;
        let duration = sanitize_sec(self.duration_sec);
        if duration <= 0.0 {
            return Some((inn, out));
        }
        let effective_out = out.min(duration);
        if inn < effective_out {
            Some((inn, effective_out))
        } else {
            None
        }
    }

    /// Advance the playhead by `dt_sec` when playing (T2441: loop wrap
    /// via [`advance_playhead_with_loop`]). Without looping it stops
    /// (and pauses) at the end of a known duration, and a playhead
    /// *already* at/past the end when a tick arrives (e.g. `playing`
    /// was set directly, or a seek landed on the end while playing)
    /// restarts from `0.0` and then advances by `dt_sec` — the same
    /// restart [`Self::play`] applies. With looping on, an effective
    /// marked range wraps within the range (overflow preserved), and
    /// with no valid range a known duration wraps full-timeline.
    pub fn tick(&mut self, dt_sec: f64) {
        if !self.playing || !dt_sec.is_finite() || dt_sec <= 0.0 {
            return;
        }
        let loop_range = if self.loop_enabled {
            self.effective_loop_range()
        } else {
            None
        };
        let (next, ended) = advance_playhead_with_loop(
            self.playhead_sec,
            dt_sec,
            self.loop_enabled,
            loop_range,
            self.duration_sec,
        );
        self.playhead_sec = next;
        if ended {
            self.playing = false;
        }
    }

    pub fn clamp_playhead(&mut self) {
        self.playhead_sec = sanitize_sec(self.playhead_sec);
        let duration = sanitize_sec(self.duration_sec);
        if duration > 0.0 && self.playhead_sec > duration {
            self.playhead_sec = duration;
        }
    }
}

impl Default for TransportState {
    fn default() -> Self {
        Self::new(0.0)
    }
}

/// A stored loop endpoint usable as itself (T2441): finite and
/// `>= 0.0`, with `-0.0` normalized to `0.0`. `None` for a
/// non-finite/negative endpoint (only reachable by direct field
/// writes); used for the *other* endpoint's at-playhead clamp bound,
/// mirroring canonical `transport::valid_loop_endpoint`.
fn valid_loop_endpoint(sec: f64) -> Option<f64> {
    if sec.is_finite() && sec >= 0.0 {
        Some(if sec == 0.0 { 0.0 } else { sec })
    } else {
        None
    }
}

/// One forward tick of the pane playhead (T2441), factored out of
/// [`TransportState::tick`] so the wrap table is unit-testable purely.
/// Returns `(new_playhead_sec, ended)`: `ended` is true only when
/// looping is off and the advance reaches/passes the end of a known
/// duration (the playhead then sits exactly at the duration and the
/// caller pauses). Playhead/duration are sanitised like the rest of
/// this module (`0.0` duration = unknown); a non-finite or
/// non-positive `dt_sec` is a no-op returning the sanitised playhead.
///
/// With `loop_enabled`, a valid `loop_range` (callers pass
/// [`TransportState::effective_loop_range`], so its out point is
/// already clamped to a known duration) wraps modulo its length with
/// the overflow past the out point preserved; with no valid range a
/// known duration wraps full-timeline instead of ending. Looping off
/// preserves the historic restart-at-end: a playhead already at/past
/// a known duration restarts from `0.0` before advancing. Pure.
pub fn advance_playhead_with_loop(
    playhead_sec: f64,
    dt_sec: f64,
    loop_enabled: bool,
    loop_range: Option<(f64, f64)>,
    duration_sec: f64,
) -> (f64, bool) {
    let duration = sanitize_sec(duration_sec);
    let mut playhead = sanitize_sec(playhead_sec);
    if !dt_sec.is_finite() || dt_sec <= 0.0 {
        return (playhead, false);
    }
    let loop_range = if loop_enabled {
        loop_range.filter(|&(inn, out)| {
            inn.is_finite() && out.is_finite() && inn >= 0.0 && out > inn
        })
    } else {
        None
    };
    if !loop_enabled && duration > 0.0 && playhead >= duration {
        playhead = 0.0;
    }
    let next = playhead + dt_sec;
    if let Some((inn, out)) = loop_range {
        if next >= out {
            return (inn + (next - inn).rem_euclid(out - inn), false);
        }
        return (next, false);
    }
    if duration > 0.0 && next >= duration {
        if loop_enabled {
            return (next.rem_euclid(duration), false);
        }
        return (duration, true);
    }
    (next, false)
}

// ---------------------------------------------------------------------------
// Source (probe results passed in by the caller)
// ---------------------------------------------------------------------------

/// A media file to preview, with the dimensions a probe reported. The frame
/// grab asks ffmpeg for exactly this size, so the dims must be the decoded
/// frame size (after any rotation the probe applied).
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewSource {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub duration_sec: f64,
    pub frame_rate: f64,
}

impl PreviewSource {
    pub fn new(path: impl Into<PathBuf>, width: u32, height: u32) -> Self {
        Self {
            path: path.into(),
            width,
            height,
            duration_sec: 0.0,
            frame_rate: 30.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested below)
// ---------------------------------------------------------------------------

/// Exact byte count of one 8-bit RGBA frame, or `None` for zero/overflowing
/// dimensions.
pub fn expected_rgba_bytes(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

/// Largest width or height (in pixels) a one-shot frame grab will spawn
/// ffmpeg for. Mirrors the pump's per-side cap
/// ([`crate::playback::MAX_DIMENSION`], reused here so the grab and pump
/// caps cannot drift apart); the pump clamps to this cap while the
/// grab path rejects above it before spawning (T970).
pub const MAX_GRAB_DIMENSION: u32 = PUMP_MAX_DIMENSION;

/// Upper bound on one grabbed RGBA frame's byte size (512 MiB). Mirrors
/// the pump's cap ([`crate::playback::MAX_FRAME_BYTES`]); a grab whose
/// `width * height * 4` exceeds this is rejected before spawning (T970).
pub const MAX_GRAB_BYTES: u64 = PUMP_MAX_FRAME_BYTES as u64;

/// Whether a one-shot grab at `width`x`height` exceeds the grab caps
/// ([`MAX_GRAB_DIMENSION`] per side or [`MAX_GRAB_BYTES`] total) and so
/// must be rejected before spawning ffmpeg (T970). Checked `u64`
/// arithmetic throughout: dimensions near `u32::MAX`, whose byte count
/// would overflow, are reported as too large, never wrapped to a small
/// size. Zero dimensions are *invalid*, not oversized, and return
/// `false` here — callers reject them separately with an
/// "invalid frame size" error (see
/// `PreviewPane::request_frame_if_needed`). Boundary: `8192x8192` is
/// allowed (256 MiB, within both caps).
pub fn grab_frame_too_large(width: u32, height: u32) -> bool {
    if width > MAX_GRAB_DIMENSION || height > MAX_GRAB_DIMENSION {
        return true;
    }
    match (width as u64)
        .checked_mul(height as u64)
        .and_then(|pixels| pixels.checked_mul(4))
    {
        Some(bytes) => bytes > MAX_GRAB_BYTES,
        None => true,
    }
}

/// Validate raw ffmpeg `rgba` output against the expected frame size and
/// convert it to an [`egui::ColorImage`].
///
/// Mirrors desktop-tauri's `decode_one_frame`: a buffer *shorter* than
/// `width * height * 4` is an error, extra trailing bytes are truncated.
pub fn rgba_to_color_image(rgba: &[u8], width: u32, height: u32) -> Result<ColorImage, String> {
    let expected = expected_rgba_bytes(width, height).ok_or_else(|| {
        format!("invalid frame dimensions {width}x{height} (zero or overflowing size)")
    })?;
    if rgba.len() < expected {
        return Err(format!(
            "raw RGBA buffer too short for {width}x{height} frame: got {} bytes, \
             expected at least {expected}",
            rgba.len()
        ));
    }
    // egui 0.29: `ColorImage::new(size, color)` is a single-fill ctor;
    // `from_rgba_unmultiplied` is the bulk RGBA ctor (same per-pixel
    // `Color32::from_rgba_unmultiplied` conversion internally; its
    // `w*h*4 == rgba.len()` assert is guaranteed by the check above).
    Ok(ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        &rgba[..expected],
    ))
}

/// ffmpeg binary to run, by delegating to [`crate::export::ffmpeg_program`]
/// (T1574, mirroring export's T1510 delegation to
/// `editor_core::audio_probe::resolve_ffmpeg_program`).
///
/// Env diff (preview's old chain vs. the delegated editor-core chain):
/// both read, in the same order, `OPENREEL_FFMPEG` ->
/// `OPENREEL_FFMPEG_PATH` -> `OPENEDITOR_FFMPEG_PATH`, skipping
/// empty/whitespace-only values — preview's chain is a strict subset,
/// so there are no preview-only env vars to pre-check ahead of the
/// delegation. Behaviour changes inherited from the delegation (the
/// same ones T1510 accepted for export): a configured-but-missing
/// env value no longer reaches the spawn verbatim — editor-core
/// returns `Err` with no `PATH` fall-through inside the resolver and
/// export degrades that to bare `"ffmpeg"` for the OS `PATH` lookup;
/// with no env value set, an explicit `PATH` hit (on Windows also
/// `ffmpeg.exe` per `PATHEXT`) is returned instead of bare
/// `"ffmpeg"`; and a non-UTF-8 env value, previously dropped by
/// `std::env::var`, is now honoured verbatim (via `var_os`) when it
/// names an existing file. The result stays infallible and never
/// empty.
pub fn ffmpeg_path() -> PathBuf {
    ffmpeg_path_from(crate::export::ffmpeg_program)
}

/// Pure core of [`ffmpeg_path`], with the export resolution injected
/// so tests pin the `OsString` -> [`PathBuf`] conversion without
/// reading or mutating the process environment or filesystem: the
/// resolved program (an env winner, an explicit `PATH` hit, or the
/// bare-`"ffmpeg"` fallback) passes through verbatim.
fn ffmpeg_path_from<F: FnOnce() -> OsString>(resolve: F) -> PathBuf {
    PathBuf::from(resolve())
}

/// ffmpeg `crop` filter for `crop`, or `None` when there is nothing to
/// crop (no rect, or a full-frame/identity rect after sanitising).
/// Pure. The expression keeps ffmpeg's `iw`/`ih` (input size) symbols so
/// it resolves against the decoded frame, whatever size was probed:
/// `crop=iw*(1-l-r):ih*(1-t-b):iw*l:ih*t` for per-edge shaves
/// `l`/`t`/`r`/`b`, taken from the sanitised rect
/// ([`CropRect::sanitized`]) — so non-finite edges fall back to `0.0` and
/// over-full edge pairs are scaled back to leave a visible sliver instead
/// of producing a non-positive crop size.
pub fn crop_filter_string(crop: Option<&CropRect>) -> Option<String> {
    let crop = crop?.sanitized();
    if crop == CropRect::default() {
        return None;
    }
    Some(format!(
        "crop=iw*(1-{left}-{right}):ih*(1-{top}-{bottom}):iw*{left}:ih*{top}",
        left = crop.left,
        right = crop.right,
        top = crop.top,
        bottom = crop.bottom,
    ))
}

/// Clamp one chroma-key unit field into `0..=1` (T2617), or `None`
/// when the value is non-finite (a malformed stored setting, see
/// [`effective_chroma_key`]). `-0.0` normalises to `0.0`. Pure.
fn clamp_chroma_unit(value: f64) -> Option<f64> {
    if !value.is_finite() {
        return None;
    }
    let clamped = value.clamp(0.0, 1.0);
    Some(if clamped == 0.0 { 0.0 } else { clamped })
}

/// One `0..=1` key-colour channel as a `0..=255` byte (nearest,
/// halves away from zero via `f64::round`). Assumes the sanitised
/// range from [`clamp_chroma_unit`]. Pure.
fn chroma_channel_u8(value: f64) -> u32 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u32
}

/// ffmpeg chroma-key segment for `settings` (T2617):
/// `colorkey=0xRRGGBB:<similarity>:<blend>` — the `0..=1` key colour
/// as `0xRRGGBB`, `tolerance` as ffmpeg's `similarity`, and
/// `edge_softness` as its `blend` — plus a `despill=type=...:mix=...`
/// segment (joined with `,`) when `spill_suppression > 0`, typed by
/// the dominant spill channel (`blue` when the key's blue channel
/// dominates green, otherwise `green` — ffmpeg's `despill` has no
/// red type, so a red-dominant key falls back to `green`). `None`
/// when the settings are disabled or malformed (any non-finite
/// field; see [`effective_chroma_key`], whose sanitising this
/// applies first), so identity/disabled leaves grab/pump argv
/// byte-identical to the baseline. Pure.
///
/// Delegates to the export mapping
/// (`crate::export::chroma_key_filter_segment`, T2616) — the
/// single source of truth, so preview and export segments can
/// never diverge.
pub fn chroma_filter_segment(settings: &crate::model::ChromaKeySettings) -> Option<String> {
    // T2616 dedupe: the export mapping is the single source of
    // truth (similarity/blend ramp math + despill); preview
    // delegates so grab/pump/export can never diverge.
    crate::export::chroma_key_filter_segment(settings)
}

/// argv for a one-frame raw-RGBA grab at `time_sec` (negative/non-finite
/// times clamp to 0). Input seeking (`-ss` before `-i`) keeps the spawn
/// fast; ffmpeg decodes-and-discards to the requested time.
/// `-protocol_whitelist file,pipe` precedes the input (T850/F1): a
/// crafted project path must never make ffmpeg fetch a network URL.
///
/// When `crop` yields a filter (see [`crop_filter_string`]), it is
/// inserted in the `-vf` chain immediately before `scale=...`, so it
/// operates on the decoded (input-sized) frame and the cropped region
/// is then scaled to `width`x`height`. A `None`/full-frame crop leaves
/// the chain as a plain `scale=...`.
pub fn build_frame_args(
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
    crop: Option<&CropRect>,
) -> Vec<String> {
    // Backwards-compatible lossy spelling; the grab path uses
    // `build_frame_args_os` so non-UTF-8 paths reach ffmpeg intact.
    build_frame_args_os(path, time_sec, width, height, crop)
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

/// Like [`build_frame_args`] but preserving `path` as an [`OsString`]
/// (passed to ffmpeg via `Command::args`), so a non-UTF-8 file path is
/// not silently mangled into replacement characters.
pub fn build_frame_args_os(
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
    crop: Option<&CropRect>,
) -> Vec<OsString> {
    build_frame_args_with_effects_os(path, time_sec, width, height, crop, &[])
}

/// Like [`build_frame_args_os`], but appending the effects chain from
/// [`crate::effects::ffmpeg_filter_chain`] to the `-vf` filter when
/// `effects` yields one (T1055). Pure.
///
/// Composition (mirroring export's T762 `scale=...,<chain>`): a crop
/// filter, when present, stays immediately before `scale=...`, and the
/// effects chain is appended after the `scale=...` segment inside the
/// same single `-vf` argv element (`[crop=...,]scale=W:H,<chain>`), so
/// commas inside the chain stay within that one element and there is
/// never a second `-vf`. An empty slice — or a slice whose states are
/// all disabled/neutral, for which the chain is `None` — yields exactly
/// the [`build_frame_args_os`] argv.
pub(crate) fn build_frame_args_with_effects_os(
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
    crop: Option<&CropRect>,
    effects: &[crate::effects::EffectState],
) -> Vec<OsString> {
    build_frame_args_with_crop_chroma_effects_os(path, time_sec, width, height, crop, None, effects)
}

/// Like [`build_frame_args_with_effects_os`], but also splicing the
/// chroma-key segment from [`chroma_filter_segment`] (T2617) into
/// the `-vf` chain after the crop filter and before `scale=...` —
/// export's crop→chroma→scale order — so keyed stills match what
/// export renders. `None`/disabled/malformed `chroma` (no segment)
/// yields exactly the [`build_frame_args_with_effects_os`] argv.
/// Pure.
pub(crate) fn build_frame_args_with_crop_chroma_effects_os(
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
    crop: Option<&CropRect>,
    chroma: Option<&crate::model::ChromaKeySettings>,
    effects: &[crate::effects::EffectState],
) -> Vec<OsString> {
    let scale = format!("scale={width}:{height}");
    let mut pre_scale: Vec<String> = Vec::new();
    if let Some(filter) = crop_filter_string(crop) {
        pre_scale.push(filter);
    }
    if let Some(segment) = chroma.and_then(chroma_filter_segment) {
        pre_scale.push(segment);
    }
    let base = if pre_scale.is_empty() {
        scale
    } else {
        format!("{},{}", pre_scale.join(","), scale)
    };
    let vf = match crate::effects::ffmpeg_filter_chain(effects) {
        Some(chain) => format!("{base},{chain}"),
        None => base,
    };
    let s = |v: &str| OsString::from(v);
    vec![
        s("-hide_banner"),
        s("-loglevel"),
        s("error"),
        s("-nostdin"),
        // T850/F1: input-only protocols, before `-i` (and before `-ss`,
        // the other input option): local files (and pipes) only, so a
        // URL-shaped project path cannot trigger a network fetch.
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-ss"),
        OsString::from(format!("{:.6}", sanitize_sec(time_sec))),
        s("-i"),
        path.as_os_str().to_os_string(),
        s("-map"),
        s("0:v:0"),
        s("-an"),
        s("-sn"),
        s("-dn"),
        s("-vf"),
        OsString::from(vf),
        s("-pix_fmt"),
        s("rgba"),
        s("-frames:v"),
        s("1"),
        s("-f"),
        s("rawvideo"),
        s("-"),
    ]
}

/// UV sub-rect of a full-frame texture that a display crop shows:
/// `left .. 1-right` by `top .. 1-bottom` of [`CropRect::sanitized`].
/// `None`, `None`-equivalent, and identity/invalid crops yield the full
/// `0..=1` UV rect. Pure. For an *uncropped* full-frame texture (the
/// free grab functions without a crop, or a caller-supplied frame).
/// The pane's own program texture is no longer painted through this
/// rect (T2564): its grab/pump already crop the pixels, so
/// [`PreviewPane::ui`] paints full UV via
/// [`PreviewPane::paint_uv_rect`] (which is `crop_uv_rect(None)`) —
/// painting `crop_uv_rect(pane.crop)` there would double-crop.
pub fn crop_uv_rect(crop: Option<&CropRect>) -> Rect {
    let full = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    let Some(crop) = crop else {
        return full;
    };
    let clean = crop.sanitized();
    if clean == CropRect::default() {
        return full;
    }
    Rect::from_min_max(
        Pos2::new(clean.left, clean.top),
        Pos2::new(1.0 - clean.right, 1.0 - clean.bottom),
    )
}

/// The effective grab/pump crop (T2564): `crop` sanitised
/// ([`CropRect::sanitized`]), with the identity rect normalised to
/// `None`. `None`/identity therefore means "no crop filter, source
/// dimensions" and yields byte-identical grab/pump argv to the
/// pre-crop baseline. Pure.
pub(crate) fn effective_crop(crop: Option<CropRect>) -> Option<CropRect> {
    crop.map(|c| c.sanitized())
        .filter(|c| *c != CropRect::default())
}

/// The effective grab/pump chroma key (T2617): `chroma` with every
/// `0..=1` field clamped (see [`clamp_chroma_unit`]), or `None`
/// when there is nothing to key — absent, `enabled == false`, or
/// malformed (any key-colour channel, `tolerance`, `edge_softness`,
/// or `spill_suppression` non-finite). `None` therefore means "no
/// `colorkey` segment" and yields byte-identical grab/pump argv to
/// the baseline. The stored `extra` maps are preserved (only the
/// renderable fields are sanitised; change detection compares the
/// rendered segment via [`chroma_fingerprint_local`]). Pure.
pub(crate) fn effective_chroma_key(
    chroma: Option<crate::model::ChromaKeySettings>,
) -> Option<crate::model::ChromaKeySettings> {
    let mut clean = chroma?;
    if !clean.enabled {
        return None;
    }
    clean.key_color.r = clamp_chroma_unit(clean.key_color.r)?;
    clean.key_color.g = clamp_chroma_unit(clean.key_color.g)?;
    clean.key_color.b = clamp_chroma_unit(clean.key_color.b)?;
    clean.tolerance = clamp_chroma_unit(clean.tolerance)?;
    clean.edge_softness = clamp_chroma_unit(clean.edge_softness)?;
    clean.spill_suppression = clamp_chroma_unit(clean.spill_suppression)?;
    Some(clean)
}

// ---------------------------------------------------------------------------
// Visibility-mask matte rasterizer (T2621)
//
// CPU alpha plane for the pane's visibility masks, mirroring the web
// engine (`packages/core/src/video/mask-engine.ts`): `renderMatte`
// (650-670) sequential combines — first mask `source-over` ignoring
// its mode, then per-mask `maskCombineCompositeOp` (67-81): add =
// source-over, subtract = destination-out, intersect (the missing/
// unknown-mode default, 57-64) = destination-in, difference = xor —
// with `globalAlpha = mask.opacity` scaling each source. Per mask
// the web order is generate (760-778: white fill, inverted =
// destination-out path) -> feather `blur(Npx)` canvas filter
// (948-957) -> expansion (959-1005: disc radius |expansion|, neighbours
// past alpha 128 force 255/0). Keyframe paths come from
// `maskPathAtTime` (299-322): held before first/after last, eased
// interpolation (`applyEasing` 276-292 — prev keyframe's easing:
// linear t / ease-in t*t / ease-out 1-(1-t)^2 / ease-in-out piecewise)
// between the surrounding keyframes, `interpolatePaths` (232-274)
// wrapping points modulo the shorter path and falling back to a
// point itself for a missing handle. Documented v1 divergences:
// even-odd scanline fill at pixel centres (no canvas antialiasing,
// canvas uses nonzero winding), separable Gaussian for canvas
// blur (sigma = feather/2, radius capped — see
// [`blur_mask_plane`]), and square-window expansion via summed-area
// tables (web uses a disc — see [`apply_expansion_plane`]).
// `appliesTo=effects` masks are skipped (they scope effects, web
// `composeEffectMasks` 698-719 — preview v1 cuts visibility only);
// track-matte masks are skipped (their source-clip alpha/luminance/
// bounds pixels, `Mask.sourceClipId`/`matteSource` 93-109, are
// resolved by the web renderer at composite time — the single-clip
// pane has no source frame); unknown `type` spellings are skipped
// (the inspector drops them too, `mask_entry_from_typed`).
// ---------------------------------------------------------------------------

/// Sanitise one mask path coordinate (T2621): finite values pass
/// verbatim — including out-of-frame fractions, which web draws
/// unclamped into canvas coordinates (mask-engine.ts:787-811) — and
/// non-finite values collapse to `0.0` (the inspector's
/// `clamp_mask_fraction` direction). `-0.0` normalises to `0.0`. Pure.
fn mask_coord(value: f64) -> f64 {
    if value.is_finite() && value != 0.0 {
        value
    } else {
        0.0
    }
}

/// Sanitise a mask feather width (T2621): finite values clamp to the
/// web slider range `0..=100` px (mask-engine.ts:501-509, inspector
/// `clamp_feathering_px`); non-finite falls back to `0`. Pure.
fn mask_feather_px(value: f64) -> f64 {
    if value.is_finite() {
        let clamped = value.clamp(0.0, 100.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        0.0
    }
}

/// Sanitise a mask expansion (T2621): finite values clamp to
/// `-100..=100` px (mask-engine.ts:518-526, inspector
/// `clamp_expansion_px`); non-finite falls back to `0`. Pure.
fn mask_expansion_px(value: f64) -> f64 {
    if value.is_finite() {
        let clamped = value.clamp(-100.0, 100.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        0.0
    }
}

/// Sanitise a mask opacity (T2621): finite values clamp to `0..=1`
/// (mask-engine.ts:528-536, inspector `clamp_mask_opacity`);
/// non-finite falls back to `1` (fully opaque, the fresh-mask
/// default). Pure.
fn mask_opacity_unit(value: f64) -> f64 {
    if value.is_finite() {
        let clamped = value.clamp(0.0, 1.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        1.0
    }
}

/// Sanitised keyframe time (T2621): [`sanitize_sec`] (negative/
/// non-finite -> `0.0`). The inspector drops such times from its
/// snapshot; the rasterizer keeps the keyframe at `0.0` instead of
/// dropping path data the model carried. Pure.
fn mask_keyframe_time(keyframe: &crate::model::MaskKeyframe) -> f64 {
    sanitize_sec(keyframe.time)
}

/// Whether `mask` controls clip visibility (T2621): everything but
/// an exact `appliesTo == "effects"` (web `isEffectMask`,
/// mask-engine.ts:129). Absent/unknown spellings read as visibility
/// (the inspector's `MaskTarget::from_web_str` fallback). Pure.
fn mask_controls_visibility(mask: &crate::model::ProjectMask) -> bool {
    mask.applies_to.as_deref() != Some("effects")
}

/// Whether the v1 rasterizer mats `mask` at all (T2621): a
/// visibility `shape`/`drawn` mask. Track-matte masks are skipped
/// (no source-clip pixels in the pane — see the section docs) and
/// unknown `type` spellings are skipped (the inspector drops them).
/// Pure.
fn mask_rasterizable(mask: &crate::model::ProjectMask) -> bool {
    mask_controls_visibility(mask)
        && matches!(mask.mask_type.as_str(), "shape" | "drawn")
}

/// Resolved combine mode (T2621): web `MaskCombineMode`
/// (mask-engine.ts:57-64); absent/unknown reads as `Intersect` (the
/// web missing-mode default). Pure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MaskCombine {
    Add,
    Subtract,
    Intersect,
    Difference,
}

impl MaskCombine {
    fn web_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Subtract => "subtract",
            Self::Intersect => "intersect",
            Self::Difference => "difference",
        }
    }
}

fn resolve_mask_combine(mask: &crate::model::ProjectMask) -> MaskCombine {
    match mask.combine.as_deref() {
        Some("add") => MaskCombine::Add,
        Some("subtract") => MaskCombine::Subtract,
        Some("difference") => MaskCombine::Difference,
        _ => MaskCombine::Intersect,
    }
}

/// Web keyframe easing (`applyEasing`, mask-engine.ts:276-292) at
/// raw `t` (clamped to `0..=1`; non-finite -> `0`): linear `t`,
/// ease-in `t*t`, ease-out `1-(1-t)^2`, ease-in-out piecewise
/// quadratic; unknown spellings are linear (the web default). Pure.
fn mask_ease(t: f64, easing: &str) -> f64 {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    match easing {
        "ease-in" => t * t,
        "ease-out" => 1.0 - (1.0 - t) * (1.0 - t),
        "ease-in-out" => {
            if t < 0.5 {
                2.0 * t * t
            } else {
                1.0 - (-2.0 * t + 2.0).powi(2) / 2.0
            }
        }
        _ => t,
    }
}

fn lerp_mask_coord(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Lerp two paths point-by-point (T2621), mirroring web
/// `interpolatePaths` (mask-engine.ts:232-274): `t` clamps to
/// `0..=1`, point `i` wraps modulo each path's length, a handle
/// present on only one side lerps from that side's point itself,
/// and `closed` is `a.closed || b.closed`. Guard divergence: web
/// would index modulo zero on an empty side; here an empty side
/// yields the other path verbatim. Pure.
pub(crate) fn interpolate_mask_paths(
    a: &crate::model::BezierPath,
    b: &crate::model::BezierPath,
    t: f64,
) -> crate::model::BezierPath {
    if a.points.is_empty() {
        return b.clone();
    }
    if b.points.is_empty() {
        return a.clone();
    }
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    let max_points = a.points.len().max(b.points.len());
    let mut points = Vec::with_capacity(max_points);
    for i in 0..max_points {
        let pa = &a.points[i % a.points.len()];
        let pb = &b.points[i % b.points.len()];
        let lerp_handle = |ha: Option<&crate::model::Point>,
                           hb: Option<&crate::model::Point>,
                           own_a: &crate::model::BezierPoint,
                           own_b: &crate::model::BezierPoint|
         -> Option<crate::model::Point> {
            if ha.is_none() && hb.is_none() {
                return None;
            }
            Some(crate::model::Point {
                x: lerp_mask_coord(ha.map_or(own_a.x, |p| p.x), hb.map_or(own_b.x, |p| p.x), t),
                y: lerp_mask_coord(ha.map_or(own_a.y, |p| p.y), hb.map_or(own_b.y, |p| p.y), t),
                extra: Default::default(),
            })
        };
        points.push(crate::model::BezierPoint {
            x: lerp_mask_coord(pa.x, pb.x, t),
            y: lerp_mask_coord(pa.y, pb.y, t),
            handle_in: lerp_handle(pa.handle_in.as_ref(), pb.handle_in.as_ref(), pa, pb),
            handle_out: lerp_handle(pa.handle_out.as_ref(), pb.handle_out.as_ref(), pa, pb),
            extra: Default::default(),
        });
    }
    crate::model::BezierPath {
        points,
        closed: a.closed || b.closed,
        extra: Default::default(),
    }
}

/// The path `mask` shows at `time_sec` (T2621), mirroring web
/// `maskPathAtTime` (mask-engine.ts:299-322): the static path with
/// no keyframes, the sole keyframe's path with one, otherwise the
/// eased ([`mask_ease`] with the *previous* keyframe's easing)
/// interpolation between the surrounding keyframes, held before
/// the first and after the last. `time_sec` and keyframe times are
/// sanitised via [`sanitize_sec`]; keyframes are taken in ascending
/// sanitised-time order (web iterates stored order, which its
/// writers keep sorted — sorting is this rasterizer's guard for
/// hand-edited files). Pure.
pub fn mask_path_at_time(
    mask: &crate::model::ProjectMask,
    time_sec: f64,
) -> crate::model::BezierPath {
    let mut keyframes: Vec<&crate::model::MaskKeyframe> = mask.keyframes.iter().collect();
    keyframes.sort_by(|a, b| {
        mask_keyframe_time(a)
            .partial_cmp(&mask_keyframe_time(b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if keyframes.is_empty() {
        return mask.path.clone();
    }
    if keyframes.len() == 1 {
        return keyframes[0].path.clone();
    }
    let time = sanitize_sec(time_sec);
    let mut prev: Option<&crate::model::MaskKeyframe> = None;
    let mut next: Option<&crate::model::MaskKeyframe> = None;
    for keyframe in &keyframes {
        if mask_keyframe_time(keyframe) <= time {
            prev = Some(keyframe);
        } else {
            next = Some(keyframe);
            break;
        }
    }
    match (prev, next) {
        (None, _) => keyframes[0].path.clone(),
        (Some(prev), None) => prev.path.clone(),
        (Some(prev), Some(next)) => {
            let duration = mask_keyframe_time(next) - mask_keyframe_time(prev);
            let elapsed = time - mask_keyframe_time(prev);
            let raw = if duration > 0.0 { elapsed / duration } else { 0.0 };
            interpolate_mask_paths(&prev.path, &next.path, mask_ease(raw, &prev.easing))
        }
    }
}

/// Flatten a bezier path to a pixel-space polygon (T2621),
/// mirroring web `drawBezierPath` (mask-engine.ts:780-813): fewer
/// than 2 points draws nothing; each segment is the cubic from the
/// current point to the next (wrapping), with `handleOut` /
/// `handleIn` control points or the web `0.3` straight-line
/// fallback when a handle is absent; an open path skips its last
/// segment (the caller-facing fill still closes last->first,
/// mirroring web's unconditional `closePath()` before `fill()`).
/// Flattening samples each cubic at a fixed per-segment step count
/// derived from its control-polygon length (4..=64 samples,
/// deterministic). Coordinates are sanitised via [`mask_coord`]
/// and scaled by `width`/`height`. Pure.
fn flatten_mask_path(
    path: &crate::model::BezierPath,
    width: f64,
    height: f64,
) -> Vec<(f64, f64)> {
    use crate::model::{BezierPoint, Point};
    if path.points.len() < 2 {
        return Vec::new();
    }
    let point_px = |p: &BezierPoint| (mask_coord(p.x) * width, mask_coord(p.y) * height);
    let handle_px = |p: &Point| (mask_coord(p.x) * width, mask_coord(p.y) * height);
    let mut out = vec![point_px(&path.points[0])];
    let n = path.points.len();
    let segments = if path.closed { n } else { n - 1 };
    for i in 0..segments {
        let cur = &path.points[i];
        let nxt = &path.points[(i + 1) % n];
        let c = point_px(cur);
        let e = point_px(nxt);
        let cp1 = cur
            .handle_out
            .as_ref()
            .map(handle_px)
            .unwrap_or((c.0 + (e.0 - c.0) * 0.3, c.1 + (e.1 - c.1) * 0.3));
        let cp2 = nxt
            .handle_in
            .as_ref()
            .map(handle_px)
            .unwrap_or((e.0 - (e.0 - c.0) * 0.3, e.1 - (e.1 - c.1) * 0.3));
        let dist = |a: (f64, f64), b: (f64, f64)| {
            ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()
        };
        let est = dist(c, cp1) + dist(cp1, cp2) + dist(cp2, e);
        let steps = ((est / 2.0).ceil() as i64).clamp(4, 64) as usize;
        for s in 1..=steps {
            let t = s as f64 / steps as f64;
            let mt = 1.0 - t;
            out.push((
                mt.powi(3) * c.0 + 3.0 * mt.powi(2) * t * cp1.0 + 3.0 * mt * t.powi(2) * cp2.0
                    + t.powi(3) * e.0,
                mt.powi(3) * c.1 + 3.0 * mt.powi(2) * t * cp1.1 + 3.0 * mt * t.powi(2) * cp2.1
                    + t.powi(3) * e.1,
            ));
        }
    }
    out
}

/// Even-odd scanline fill of `polygon` into an alpha plane (T2621):
/// per row, intersect the pixel-centre scanline with every edge
/// (the closing last->first edge included, mirroring web's
/// `closePath()`), sort crossings, and fill pixel centres in
/// `[crossing[2i], crossing[2i+1])` spans (left-inclusive). A
/// polygon with fewer than 3 points fills nothing. Pure.
fn fill_polygon_plane(polygon: &[(f64, f64)], width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let mut plane = vec![0u8; w * height as usize];
    if polygon.len() < 3 || width == 0 || height == 0 {
        return plane;
    }
    for y in 0..height {
        let yc = y as f64 + 0.5;
        let mut xs: Vec<f64> = Vec::new();
        for i in 0..polygon.len() {
            let a = polygon[i];
            let b = polygon[(i + 1) % polygon.len()];
            if (a.1 > yc) != (b.1 > yc) {
                xs.push(a.0 + (yc - a.1) * (b.0 - a.0) / (b.1 - a.1));
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mut i = 0;
        while i + 1 < xs.len() {
            let start = ((xs[i] - 0.5).ceil() as i64).clamp(0, width as i64);
            let stop = ((xs[i + 1] - 0.5).ceil() as i64).clamp(0, width as i64);
            for x in start..stop {
                plane[y as usize * w + x as usize] = 255;
            }
            i += 2;
        }
    }
    plane
}

/// Separable Gaussian blur of an alpha plane (T2621) approximating
/// web's canvas `blur(feathering px)` filter (mask-engine.ts:
/// 948-957): sigma is `feather_px / 2` (the usual radius-to-sigma
/// halving; canvas implementations differ in the exact constant,
/// so this is a documented approximation, monotone at any feather),
/// kernel radius `ceil(2*sigma)` capped at 64 taps each way, edges
/// replicated. `feather_px` is the already-sanitised
/// [`mask_feather_px`] value's half — callers pass the sanitised
/// feather and this fn derives sigma. Pure.
fn blur_mask_plane(plane: &[u8], width: u32, height: u32, feather_px: f64) -> Vec<u8> {
    if width == 0 || height == 0 || plane.len() != width as usize * height as usize {
        return plane.to_vec();
    }
    let sigma = feather_px * 0.5;
    if !(sigma > 0.0) {
        return plane.to_vec();
    }
    let radius = ((sigma * 2.0).ceil() as i64).clamp(1, 64) as i32;
    let mut weights: Vec<f32> = Vec::with_capacity((2 * radius + 1) as usize);
    let mut sum = 0.0f32;
    for d in -radius..=radius {
        let wgt = (-(d as f32 * d as f32) / (2.0 * sigma as f32 * sigma as f32)).exp();
        weights.push(wgt);
        sum += wgt;
    }
    for wgt in &mut weights {
        *wgt /= sum;
    }
    let (w, h) = (width as i32, height as i32);
    let mut tmp = vec![0.0f32; plane.len()];
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0f32;
            for (i, &wgt) in weights.iter().enumerate() {
                let sx = (x + i as i32 - radius).clamp(0, w - 1) as usize;
                acc += wgt * plane[y as usize * width as usize + sx] as f32;
            }
            tmp[y as usize * width as usize + x as usize] = acc;
        }
    }
    let mut out = vec![0u8; plane.len()];
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0f32;
            for (i, &wgt) in weights.iter().enumerate() {
                let sy = (y + i as i32 - radius).clamp(0, h - 1) as usize;
                acc += wgt * tmp[sy * width as usize + x as usize];
            }
            out[y as usize * width as usize + x as usize] =
                acc.round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// Summed-area table of a per-pixel predicate over `plane` (T2621),
/// `(width+1) x (height+1)` `i32` counts for O(1) clipped-window
/// queries in [`apply_expansion_plane`]. Pure.
fn alpha_plane_sat(plane: &[u8], width: u32, height: u32, pred: fn(u8) -> bool) -> Vec<i32> {
    let sw = width as usize + 1;
    let mut sat = vec![0i32; sw * (height as usize + 1)];
    for y in 0..height as usize {
        let mut row_sum = 0i32;
        for x in 0..width as usize {
            if pred(plane[y * width as usize + x]) {
                row_sum += 1;
            }
            sat[(y + 1) * sw + (x + 1)] = sat[y * sw + (x + 1)] + row_sum;
        }
    }
    sat
}

/// Expansion applied to an alpha plane (T2621), approximating web
/// `applyExpansion` (mask-engine.ts:959-1005): radius is
/// `round(|expansion|)`, positive expands (any neighbour past alpha
/// 128 within the window forces 255), negative contracts (any
/// neighbour below 128 forces 0); untouched pixels keep their
/// alpha, and out-of-frame neighbours are ignored (web's bounds
/// check) — here the window is clipped to the plane. Documented
/// approximation: the structuring element is the square window
/// (summed-area dilation/erosion) where web uses a disc, so corners
/// expand up to ~41% further diagonally at large radii. Pure.
fn apply_expansion_plane(plane: &[u8], width: u32, height: u32, expansion_px: f64) -> Vec<u8> {
    let radius = expansion_px.abs().round() as i64;
    if radius == 0 || width == 0 || height == 0 || plane.len() != width as usize * height as usize
    {
        return plane.to_vec();
    }
    let expand = expansion_px > 0.0;
    let sat = if expand {
        alpha_plane_sat(plane, width, height, |a| a > 128)
    } else {
        alpha_plane_sat(plane, width, height, |a| a < 128)
    };
    let sw = width as usize + 1;
    let query = |x0: usize, y0: usize, x1: usize, y1: usize| -> i32 {
        sat[y1 * sw + x1] - sat[y0 * sw + x1] - sat[y1 * sw + x0] + sat[y0 * sw + x0]
    };
    let mut out = plane.to_vec();
    for y in 0..height as i64 {
        let y0 = (y - radius).max(0) as usize;
        let y1 = (y + radius + 1).min(height as i64) as usize;
        for x in 0..width as i64 {
            let x0 = (x - radius).max(0) as usize;
            let x1 = (x + radius + 1).min(width as i64) as usize;
            if query(x0, y0, x1, y1) > 0 {
                let idx = y as usize * width as usize + x as usize;
                out[idx] = if expand { 255 } else { 0 };
            }
        }
    }
    out
}

/// One mask's own alpha plane (T2621), in web's per-mask order
/// (mask-engine.ts:658-661): fill the path at `time_sec`
/// ([`mask_path_at_time`] + [`flatten_mask_path`] +
/// [`fill_polygon_plane`]), invert (`255 - fill`, web's
/// fill-white-then-destination-out), feather blur, expansion.
/// Feather/expansion/opacity ranges are sanitised here (opacity is
/// applied by the combiner, not here). Pure.
fn rasterize_single_mask_plane(
    mask: &crate::model::ProjectMask,
    width: u32,
    height: u32,
    time_sec: f64,
) -> Vec<u8> {
    let path = mask_path_at_time(mask, time_sec);
    let polygon = flatten_mask_path(&path, width as f64, height as f64);
    let mut plane = fill_polygon_plane(&polygon, width, height);
    if mask.inverted {
        for value in &mut plane {
            *value = 255 - *value;
        }
    }
    let feather = mask_feather_px(mask.feathering);
    if feather > 0.0 {
        plane = blur_mask_plane(&plane, width, height, feather);
    }
    let expansion = mask_expansion_px(mask.expansion);
    if expansion != 0.0 {
        plane = apply_expansion_plane(&plane, width, height, expansion);
    }
    plane
}

/// Rasterise the combined visibility matte for `masks` at
/// `time_sec` into a `width * height` alpha plane (T2621), or
/// `None` when there is nothing to matte — zero dimensions, or no
/// rasterizable mask (empty input, only `appliesTo=effects` masks,
/// only track-matte masks, or only unknown-`type` masks; see
/// [`mask_rasterizable`]). Callers treat `None` as "leave the frame
/// untouched" (identity). Combine semantics mirror web
/// `renderMatte` (mask-engine.ts:650-670) in `0..=1` alpha with the
/// per-mask opacity (`globalAlpha`) scaling the source first:
/// first effective mask `source-over` ignoring its mode, then
/// add `s + d*(1-s)`, subtract `d*(1-s)`, intersect `d*s`,
/// difference `s*(1-d) + d*(1-s)`; the accumulator rounds to `u8`
/// after each mask (web's matte canvas is 8-bit). Path fractions
/// map onto the supplied plane — under a pane crop the caller
/// remaps first (see [`remap_masks_for_crop`]). Pure.
pub fn rasterize_mask_alpha(
    masks: &[crate::model::ProjectMask],
    width: u32,
    height: u32,
    time_sec: f64,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let effective: Vec<&crate::model::ProjectMask> =
        masks.iter().filter(|mask| mask_rasterizable(mask)).collect();
    if effective.is_empty() {
        return None;
    }
    let mut acc = vec![0u8; width as usize * height as usize];
    for (index, mask) in effective.iter().enumerate() {
        let plane = rasterize_single_mask_plane(mask, width, height, time_sec);
        let opacity = mask_opacity_unit(mask.opacity);
        let combine = resolve_mask_combine(mask);
        for (dst, &src_byte) in acc.iter_mut().zip(plane.iter()) {
            let s = src_byte as f64 / 255.0 * opacity;
            let d = *dst as f64 / 255.0;
            let a = if index == 0 {
                s
            } else {
                match combine {
                    MaskCombine::Add => s + d * (1.0 - s),
                    MaskCombine::Subtract => d * (1.0 - s),
                    MaskCombine::Intersect => d * s,
                    MaskCombine::Difference => s * (1.0 - d) + d * (1.0 - s),
                }
            };
            *dst = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    Some(acc)
}

/// Multiply `rgba`'s alpha channel by the matte `alpha` (T2621;
/// web `destination-in` of the matte over the picture,
/// mask-engine.ts:682-683): colour channels are untouched, each
/// alpha byte becomes `round(a * matte / 255)`. Returns `false`
/// (leaving `rgba` untouched) when the dims are zero/overflowing,
/// `alpha` is not exactly `width * height`, or `rgba` is shorter
/// than `width * height * 4`. An all-255 `alpha` is the exact
/// identity. Pure.
pub fn apply_masks_to_rgba(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    alpha: &[u8],
) -> bool {
    let Some(expected) = expected_rgba_bytes(width, height) else {
        return false;
    };
    let pixels = (width as usize).checked_mul(height as usize);
    if pixels != Some(alpha.len()) || rgba.len() < expected {
        return false;
    }
    for (pixel, &matte) in rgba[..expected].chunks_exact_mut(4).zip(alpha.iter()) {
        let a = pixel[3] as u32;
        pixel[3] = ((a * matte as u32 + 127) / 255) as u8;
    }
    true
}

/// Width above which the *pump-path* matte rasterises at half res
/// (T2711): live playback matted every applied frame at full
/// frame size with no bound (fill + feather blur + expansion over
/// up to the pump's 8192px/512MiB caps, per frame). Frames wider
/// than this many pixels get a half-resolution alpha plane
/// (feather/expansion scaled by the same factor, so their
/// relative softness/spread is preserved) nearest-upscaled back
/// to full size — a quarter of the raster pixels, at the cost of
/// a blockier matte edge (each alpha texel covers ~2x2 frame
/// pixels). Grabbed stills are one-off work and keep the exact
/// full-res [`rasterize_mask_alpha`] path; only
/// `apply_pane_masks_at` (the `poll_pump` seam) uses the bound.
pub(crate) const MASK_PUMP_RASTER_MAX_WIDTH: u32 = 960;

/// Raster dims for a pumped frame's matte (T2711): `(width,
/// height)` unchanged at or below [`MASK_PUMP_RASTER_MAX_WIDTH`],
/// half res (each axis ceiling-halved, so odd sizes keep full
/// coverage) above it. Zero dimensions pass through (the caller
/// treats them as "nothing to matte"). Pure.
fn mask_pump_raster_dims(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 || width <= MASK_PUMP_RASTER_MAX_WIDTH {
        return (width, height);
    }
    ((width + 1) / 2, (height + 1) / 2)
}

/// Nearest-neighbour upscale of an `rw`x`rh` alpha plane to
/// `width`x`height` (T2711): destination pixel `(x, y)` samples
/// source `(x * rw / width, y * rh / height)` (integer floor; the
/// result is always in range for `x < width`, `y < height`).
/// Returns `None` for zero dims or a source plane that is not
/// exactly `rw * rh`. Pure.
fn upscale_mask_alpha_nearest(
    alpha: &[u8],
    rw: u32,
    rh: u32,
    width: u32,
    height: u32,
) -> Option<Vec<u8>> {
    if rw == 0 || rh == 0 || width == 0 || height == 0 {
        return None;
    }
    if alpha.len() != (rw as usize).checked_mul(rh as usize)? {
        return None;
    }
    let mut out = vec![0u8; (width as usize).checked_mul(height as usize)?];
    for y in 0..height as usize {
        let sy = (y as u64 * rh as u64 / height as u64) as usize;
        let src_row = &alpha[sy * rw as usize..(sy + 1) * rw as usize];
        let dst_row = &mut out[y * width as usize..(y + 1) * width as usize];
        for (x, dst) in dst_row.iter_mut().enumerate() {
            let sx = (x as u64 * rw as u64 / width as u64) as usize;
            *dst = src_row[sx.min(rw as usize - 1)];
        }
    }
    Some(out)
}

/// [`rasterize_mask_alpha`] with the pump-path size bound (T2711):
/// frames wider than [`MASK_PUMP_RASTER_MAX_WIDTH`] rasterise at
/// half res (see [`mask_pump_raster_dims`]; feather and expansion
/// scaled by `rw / width` on a clone so they keep their relative
/// effect, path fractions unchanged) and the alpha plane is
/// nearest-upscaled to `width`x`height`, so callers apply it
/// exactly like the full-res plane. At or below the bound — and
/// for the `None` cases (zero dims, no rasterizable mask) — this
/// is exactly [`rasterize_mask_alpha`]. Pure.
pub(crate) fn rasterize_mask_alpha_bounded(
    masks: &[crate::model::ProjectMask],
    width: u32,
    height: u32,
    time_sec: f64,
) -> Option<Vec<u8>> {
    let (rw, rh) = mask_pump_raster_dims(width, height);
    if (rw, rh) == (width, height) {
        return rasterize_mask_alpha(masks, width, height, time_sec);
    }
    let scale = rw as f64 / width as f64;
    let scaled: Vec<crate::model::ProjectMask> = masks
        .iter()
        .map(|mask| {
            let mut scaled = mask.clone();
            scaled.feathering *= scale;
            scaled.expansion *= scale;
            scaled
        })
        .collect();
    let small = rasterize_mask_alpha(&scaled, rw, rh, time_sec)?;
    upscale_mask_alpha_nearest(&small, rw, rh, width, height)
}

fn mask_path_fingerprint_text(path: &crate::model::BezierPath, out: &mut String) {
    out.push_str(if path.closed { "closed;" } else { "open;" });
    for point in &path.points {
        out.push_str(&format!(
            "{:.17e},{:.17e}",
            mask_coord(point.x),
            mask_coord(point.y)
        ));
        for handle in [&point.handle_in, &point.handle_out] {
            match handle {
                Some(handle) => out.push_str(&format!(
                    ";{:.17e},{:.17e}",
                    mask_coord(handle.x),
                    mask_coord(handle.y)
                )),
                None => out.push_str(";-"),
            }
        }
        out.push(';');
    }
}

/// Local fingerprint of the effective visibility masks (T2621):
/// FNV-1a over a canonical rendering of every rasterizable mask's
/// pixel-relevant fields (sanitised feather/expansion/opacity like
/// [`rasterize_mask_alpha`] reads them, resolved combine mode,
/// inverted, static path and sanitised-time-sorted keyframe paths
/// with easing spellings), or `0` when no mask rasterizes (empty,
/// effects-only, track-matte-only) — exactly the cases that leave
/// the frame untouched. Deliberately local like
/// [`crop_fingerprint_local`]: two spellings that rasterize
/// identically (clamped ranges, non-finite -> fallback) share a
/// fingerprint. Pure.
pub(crate) fn masks_fingerprint_local(masks: &[crate::model::ProjectMask]) -> u64 {
    let mut sorted: Vec<&crate::model::MaskKeyframe> = Vec::new();
    let mut text = String::new();
    for mask in masks.iter().filter(|mask| mask_rasterizable(mask)) {
        text.push_str(&format!(
            "{};{:.17e};{};{:.17e};{:.17e};",
            resolve_mask_combine(mask).web_str(),
            mask_feather_px(mask.feathering),
            if mask.inverted { 1 } else { 0 },
            mask_expansion_px(mask.expansion),
            mask_opacity_unit(mask.opacity),
        ));
        mask_path_fingerprint_text(&mask.path, &mut text);
        sorted.clear();
        sorted.extend(mask.keyframes.iter());
        sorted.sort_by(|a, b| {
            mask_keyframe_time(a)
                .partial_cmp(&mask_keyframe_time(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for keyframe in &sorted {
            text.push_str(&format!(
                "kf{:.17e};{};",
                mask_keyframe_time(keyframe),
                keyframe.easing
            ));
            mask_path_fingerprint_text(&keyframe.path, &mut text);
        }
    }
    if text.is_empty() {
        0
    } else {
        fingerprint_filter_chain(&text)
    }
}

fn remap_mask_point_for_crop(
    point: &mut crate::model::Point,
    crop: (u32, u32, u32, u32),
    src_w: u32,
    src_h: u32,
) {
    let (x, y, cw, ch) = crop;
    point.x = (mask_coord(point.x) * src_w as f64 - x as f64) / cw as f64;
    point.y = (mask_coord(point.y) * src_h as f64 - y as f64) / ch as f64;
}

fn remap_mask_path_for_crop(
    path: &mut crate::model::BezierPath,
    crop: (u32, u32, u32, u32),
    src_w: u32,
    src_h: u32,
) {
    let (x, y, cw, ch) = crop;
    for point in &mut path.points {
        point.x = (mask_coord(point.x) * src_w as f64 - x as f64) / cw as f64;
        point.y = (mask_coord(point.y) * src_h as f64 - y as f64) / ch as f64;
        if let Some(handle) = point.handle_in.as_mut() {
            remap_mask_point_for_crop(handle, crop, src_w, src_h);
        }
        if let Some(handle) = point.handle_out.as_mut() {
            remap_mask_point_for_crop(handle, crop, src_w, src_h);
        }
    }
}

/// Clone `masks` with every path point remapped from full-frame
/// composition fractions into the fractions of the cropped region
/// (T2621): grabbed/pumped pixels under a pane crop (T2564) are the
/// cropped region at cropped dims, while mask paths live on the
/// full frame, so rasterising the raw fractions onto the cropped
/// plane would misplace the matte. The crop rect is the effective
/// one ([`effective_crop`]); its source-pixel rect comes from
/// [`CropRect::apply_to_source_px`] — the same mapping
/// [`cropped_grab_dims`] sizes the grab from, so dims and remap
/// agree. No effective crop (or a crop collapsing on the source)
/// returns the masks unremapped. Pure.
pub(crate) fn remap_masks_for_crop(
    masks: &[crate::model::ProjectMask],
    crop: Option<&CropRect>,
    src_w: u32,
    src_h: u32,
) -> Vec<crate::model::ProjectMask> {
    let mut out = masks.to_vec();
    let Some(crop) = crop.and_then(|c| effective_crop(Some(*c))) else {
        return out;
    };
    let Some(rect) = crop.apply_to_source_px(src_w, src_h) else {
        return out;
    };
    if rect.2 == 0 || rect.3 == 0 {
        return out;
    }
    for mask in &mut out {
        remap_mask_path_for_crop(&mut mask.path, rect, src_w, src_h);
        for keyframe in &mut mask.keyframes {
            remap_mask_path_for_crop(&mut keyframe.path, rect, src_w, src_h);
        }
    }
    out
}

/// Grab/pump geometry for `crop` on a `src_w`x`src_h` source (T2564):
/// `(effective_crop, grab_width, grab_height)`. A non-identity crop
/// that maps to a non-empty source-pixel rect (see
/// [`CropRect::apply_to_source_px`]) yields that crop and the cropped
/// pixel dims, so the ffmpeg `crop=...` filter scales the cropped
/// region to exactly those dims (no aspect distortion, retained
/// frame at cropped dims). `None`/identity crops — and crops whose
/// rounded rect collapses to zero size on a tiny source, where no
/// cropped grab is representable — fall back to `(None, src_w,
/// src_h)`: the exact baseline full-frame grab. Pure.
pub(crate) fn cropped_grab_dims(
    crop: Option<&CropRect>,
    src_w: u32,
    src_h: u32,
) -> (Option<CropRect>, u32, u32) {
    let Some(eff) = crop.and_then(|c| effective_crop(Some(*c))) else {
        return (None, src_w, src_h);
    };
    match eff.apply_to_source_px(src_w, src_h) {
        Some((_, _, w, h)) if w > 0 && h > 0 => (Some(eff), w, h),
        _ => (None, src_w, src_h),
    }
}

// ---------------------------------------------------------------------------
// Per-hue-sector HSL preview apply (T2725)
// ---------------------------------------------------------------------------
//
// CPU stage mirroring the visibility matte (T2621): sectors have no
// ffmpeg filter (the scalar `hue`/`eq` chain in
// `crate::color::hsl_filter_chain` is global-only), so grabbed and
// pumped RGBA is sector-graded on CPU — on the grab worker thread
// for stills, in `poll_pump` for live frames. The exact per-pixel
// math is `crate::color::apply_hsl_sectors_rgba` (web hard-sector
// semantics, no LUT quantization or trilinear boundary blending);
// export instead serializes [`crate::color::hsl_sectors_to_lut3d`]
// to a `.cube` for ffmpeg `lut3d` (the documented approximation in
// `color.rs`, T2714).
//
// Double-apply hazard (T2714): a `ColorGradeState` also carries a
// scalar HSL stage, and the carrier conversion collapses sectors
// to that scalar by per-array mean — applying both the scalar
// stage and the sector stage would grade HSL twice and match
// neither web nor export. [`apply_preview_hsl_stage`] therefore
// replaces (never supplements) the scalar stage whenever the
// sectors are non-identity: it clones the grade, resets its `hsl`
// to [`crate::color::HslAdjustment::default()`] — the identity
// adjustment, all zeroes (hue offset `0` degrees, saturation
// offset `0.0` i.e. an `eq` multiplier of `1 + 0`, lightness
// offset `0.0`; *not* saturation/lightness `1.0`, which would be
// a maximally saturated/bright grade) — applies
// [`crate::color::apply_color_grade_rgba`] with the copy (wheels
// and curves still apply), then applies the sectors. Identity
// sectors leave the grade byte-for-byte the plain scalar path.
//
// The pane itself carries no grade (see the module docs: the
// app-side T2577 block owns WB->grade->LUT over the retained
// frame), so the grab/pump paths pass an identity grade and the
// zeroing is vacuous there; the contract protects any caller that
// does supply a grade. The app hunk that feeds
// [`PreviewPane::set_hsl_sectors`] must likewise suppress the
// scalar HSL in its own grade block while sectors are active —
// see the T2725 STOP-report in the pane setter docs.

/// Width at/below which the *pump-path* sector apply is exact
/// (T2725): pumped frames wider than this many pixels take the
/// generated-LUT path in [`apply_preview_hsl_stage_bounded`]
/// instead of the exact per-pixel sector apply. Mirrors the
/// matte's pump bound ([`MASK_PUMP_RASTER_MAX_WIDTH`], also 960):
/// live playback applies the stage to every displayed frame, so
/// its per-pixel cost is display-rate work, while grabbed stills
/// are one-off and always exact.
pub(crate) const HSL_SECTORS_PUMP_EXACT_MAX_WIDTH: u32 = 960;

/// The effective pane HSL sectors (T2725): `sectors` sanitised
/// ([`crate::color::HslSectors::sanitize`] — finite values clamped
/// to the sector ranges, non-finite to neutral `0.0`), or `None`
/// when there is nothing to apply — absent, or identity after
/// sanitising. `None` therefore means the exact baseline (no
/// sector stage), mirroring [`effective_chroma_key`] /
/// [`effective_crop`]. Pure.
pub(crate) fn effective_hsl_sectors(
    sectors: Option<crate::color::HslSectors>,
) -> Option<crate::color::HslSectors> {
    let mut clean = sectors?;
    clean.sanitize();
    if clean.is_identity() {
        None
    } else {
        Some(clean)
    }
}

/// Local fingerprint of the effective HSL sectors (T2725):
/// FNV-1a over a canonical rendering of the sanitised sector
/// values (hue/saturation/luminance per sector, `-0.0` normalised
/// to `0.0`), or `0` when there is nothing to apply (`None` or
/// identity after sanitising) — exactly the cases that leave the
/// frame untouched. Deliberately local like
/// [`masks_fingerprint_local`]: two spellings that sanitise to the
/// same sectors (clamped ranges, non-finite -> neutral) share a
/// fingerprint. Pure.
pub(crate) fn hsl_sectors_fingerprint_local(sectors: Option<&crate::color::HslSectors>) -> u64 {
    let Some(clean) = effective_hsl_sectors(sectors.copied()) else {
        return 0;
    };
    let mut text = String::new();
    for value in clean
        .hue
        .iter()
        .chain(clean.saturation.iter())
        .chain(clean.luminance.iter())
    {
        let value = if *value == 0.0 { 0.0 } else { *value };
        text.push_str(&format!("{value:.17e};"));
    }
    fingerprint_filter_chain(&text)
}

/// Shared core of [`apply_preview_hsl_stage`] /
/// [`apply_preview_hsl_stage_bounded`] (T2725): `use_lut` selects
/// the sector apply (generated [`crate::color::Lut3d`] trilinear
/// vs the exact per-pixel apply); see those functions for the
/// contract. Validation runs in the grade call first, so a bad
/// frame returns `false` untouched before any sector work.
fn apply_preview_hsl_stage_inner(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    grade: &crate::color::ColorGradeState,
    sectors: Option<&crate::color::HslSectors>,
    use_lut: bool,
) -> bool {
    let Some(sectors) = effective_hsl_sectors(sectors.copied()) else {
        return crate::color::apply_color_grade_rgba(rgba, width, height, grade);
    };
    let mut zeroed = grade.clone();
    zeroed.hsl = crate::color::HslAdjustment::default();
    if !crate::color::apply_color_grade_rgba(rgba, width, height, &zeroed) {
        return false;
    }
    if use_lut {
        match crate::color::hsl_sectors_to_lut3d(&sectors) {
            Ok(lut) => {
                lut.apply(rgba);
                true
            }
            // The generated lattice is size 17 (always in range),
            // so this is unreachable in practice; fall back to the
            // exact apply rather than dropping the grade.
            Err(_) => crate::color::apply_hsl_sectors_rgba(rgba, width, height, &sectors),
        }
    } else {
        crate::color::apply_hsl_sectors_rgba(rgba, width, height, &sectors)
    }
}

/// The preview HSL stage (T2725): apply `grade`, then — when
/// `sectors` are non-identity — the per-hue-sector adjustments,
/// with the grade's scalar HSL stage *replaced* by the sectors,
/// never applied in addition (see the section docs for the
/// double-apply hazard and the identity semantics). Exact
/// per-pixel sector math ([`crate::color::apply_hsl_sectors_rgba`]);
/// alpha is untouched by both stages. Pure.
///
/// Contract mirrors [`crate::color::apply_color_grade_rgba`]:
/// returns `false` — without mutating any byte — when `width` or
/// `height` is `0`, when `width * height * 4` overflows, or when
/// `rgba.len()` is not exactly `width * height * 4` (validation
/// runs first, so even an identity grade + identity sectors
/// return `false` there); returns `true` on success, including
/// the exact-identity case (identity grade, absent/identity
/// sectors), where the buffer is left byte-for-byte untouched.
/// `grade` and `sectors` are sanitised on copies by the callees,
/// never mutated.
pub fn apply_preview_hsl_stage(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    grade: &crate::color::ColorGradeState,
    sectors: Option<&crate::color::HslSectors>,
) -> bool {
    apply_preview_hsl_stage_inner(rgba, width, height, grade, sectors, false)
}

/// [`apply_preview_hsl_stage`] with the pump-path size bound
/// (T2725): frames wider than
/// [`HSL_SECTORS_PUMP_EXACT_MAX_WIDTH`] apply the sectors through
/// the generated LUT ([`crate::color::hsl_sectors_to_lut3d`] +
/// [`crate::color::Lut3d::apply`]) instead of the exact per-pixel
/// apply; at/under the bound this is exactly
/// [`apply_preview_hsl_stage`]. Pure.
///
/// Choice, by [`crate::color::Lut3d::apply`]'s cost: its per-pixel
/// `sample` is three axis computations (one divide by 255 and a
/// floor each), eight lattice-corner fetches and a 24-term
/// trilinear blend — fixed arithmetic, no per-pixel divisions
/// beyond that, no hue/sector branching. The exact apply instead
/// runs RGB->HSL (max/min, a division by the channel delta and by
/// `max + min` / `2 - max - min`, a hue branch) plus HSL->RGB
/// (three `hue2rgb` evaluations with their own branches) per
/// pixel. Trilinear is therefore the cheaper *per-pixel* path at
/// display rate, at the documented cost of the LUT approximation
/// (8-bit lattice quantization, blending across hard sector
/// boundaries — see `color.rs` T2714) — acceptable for live
/// pumped frames (the [`MASK_PUMP_RASTER_MAX_WIDTH`] precedent:
/// bounded pump, exact stills), never for grabbed stills, which
/// keep [`apply_preview_hsl_stage`] exact like export's exact
/// preview counterpart (export itself uses the LUT file). The
/// lattice is regenerated per applied frame (17^3 = 4913 sector
/// evaluations — under 1% of the pixels of any frame over the
/// bound at normal aspects, and a trivial absolute cost even at
/// 961x1); callers with a hot loop could cache it keyed by
/// [`hsl_sectors_fingerprint_local`], but no cache is kept here.
pub(crate) fn apply_preview_hsl_stage_bounded(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    grade: &crate::color::ColorGradeState,
    sectors: Option<&crate::color::HslSectors>,
) -> bool {
    let use_lut = width > HSL_SECTORS_PUMP_EXACT_MAX_WIDTH;
    apply_preview_hsl_stage_inner(rgba, width, height, grade, sectors, use_lut)
}

// ---------------------------------------------------------------------------
// Warp-stabilization preview apply (T2752)
//
// CPU stage mirroring the matte (T2621) and the sector stage
// (T2725): the web warp plan (audit T2743 §1, `plan.ts`) is a
// per-frame/per-row family of homographies, and there is no ffmpeg
// argv for it in the grab/pump chains (a per-frame matrix cannot be
// a static pump string), so grabbed and pumped RGBA is warped on
// CPU — on the grab worker thread for stills, in `poll_pump` for
// live frames. This ports only the plan's single-affine subset
// (audit §4 Slice B): cumulative motion -> `smoothMotion` Gaussian
// or `noMotion` midrange target -> centre-row delta -> one affine
// (`stabilizeOnly`: `strength = 1`, `zoom = 1`, byte-identical to
// the T2752 path; crop framings: a crop-budget solve for
// strength/zoom, realised as web `withCrop` does (`plan.ts:181-185`)
// — auto-scale folds the zoom into the matrix, `stabilizeCrop`
// keeps the zoom-`1` matrix and carries `cropFraction = 1/zoom`
// on the affine for the post-warp clear in
// [`apply_affine_warp_rgba`] (T2875) — plan-global (one constant
// pair for the whole analysis) on the pane's effective path since
// T2831, per-frame in the bare [`warp_preview_transform`] — see
// that function's and
// [`warp_plan_global_solve`]'s docs for the exact subset boundary
// and deviations from the web plan),
// rasterised by [`apply_affine_warp_rgba`] with an inverse map and
// bilinear sampling (the web CPU reference rasterizer's sampling,
// audit §1.4). Pixels landing outside the source are transparent
// black (`[0, 0, 0, 0]`), as on web canvas.
//
// Order hazard (audit §3, masks): visibility masks are
// source-space. The grab/pump order here is matte -> sectors ->
// warp: the matte is rasterised and multiplied into the
// source-space pixels first, and the warp then resamples that
// already-matted result, so the cut-out travels with the picture
// through the same resample that moves the pixels. (The audit
// sketched the web order — warp, then forward-mapped mask paths
// (`mask-space.ts`) rasterised on the warped frame — or a
// STOP-reject when source-space masks are present; the resample
// order above needs no path forward-map because the matte is
// carried as alpha in the pixels being resampled. The one
// divergence is cosmetic: web rasterises a crisp/feathered matte
// after warping, here the matte edge is resampled once by the
// warp.) Sectors are position-independent colour work, so running
// them before the (last) warp changes nothing but which side of
// the bilinear blend a sector boundary falls on.
// ---------------------------------------------------------------------------

/// One analysed frame's measured camera motion (T2752): the web
/// stride-8 tuple (`FRAME_STRIDE = 8`, `types.ts:56-79`) —
/// `(dx, dy, rotation, logScale, perspectiveX, perspectiveY,
/// shearX, shearY)`, motion from the previous analysed frame to
/// this one in analysis pixels/radians/log-scale (frame 0 is all
/// zeros in a well-formed analysis). Pure data alias; the plan
/// subset cumulates only the first four components.
pub type WarpMotionSample = (f64, f64, f64, f64, f64, f64, f64, f64);

/// Forward 2D affine (T2752): shown = `a*x + b*y + tx`,
/// `c*x + d*y + ty` for a source point `(x, y)`, in pixels of the
/// picture it is applied to. The web plan's centre-row matrix
/// (`rowMatrix` with perspective `0` and zoom `1` for
/// `stabilizeOnly`, the T2795 solved zoom for crop framings,
/// audit §1.3) written out: zooming/rotating/scaling about the
/// centre and translating by the (zoom-magnified) correction
/// delta. Keep local/simple — no dependency on
/// `tracking.rs` homography types (read-only reference only; the
/// 3x3/perspective machinery is the part this subset drops).
///
/// `crop_fraction` (T2875) is the web `WarpPlan.cropFraction`
/// channel (`plan.ts:39-40`): it does not enter the geometry
/// above (`apply_forward`/`inverse` ignore it) — it is a
/// rasterisation mask [`apply_affine_warp_rgba`] applies after
/// warping, clearing everything outside the centred crop rect
/// (web `render-canvas.ts:129-136` after the draw, and the CPU
/// reference skip in `render-cpu.ts:58-67`). `1.0` is "no crop"
/// (the identity/default, and every framing except
/// `stabilizeCrop`, whose plan stores `cropFraction = 1/zoom`
/// with the matrix zoom kept at `1`, `plan.ts:181-185`).
/// Values `> 1` also clear nothing (web's
/// `half = cropFraction < 1 ? cropFraction : 1`,
/// `render-cpu.ts:58`); a hand-built value `< 1` is honoured
/// as written (`<= 0` clears the whole frame — not producible
/// by the plan fns, whose solved zoom is floored at `1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WarpAffine2d {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
    /// Centred visible-rect fraction (`1.0` = no crop); see the
    /// struct docs. Set by the plan fns from the framing/solve.
    pub crop_fraction: f64,
}

impl WarpAffine2d {
    /// The identity affine: every pixel maps onto itself, with
    /// `crop_fraction = 1.0` (no clear), so applying it is a
    /// byte-identical no-op.
    pub fn identity() -> Self {
        Self { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 0.0, ty: 0.0, crop_fraction: 1.0 }
    }

    /// Exact identity (field-for-field, `crop_fraction` included
    /// — an identity matrix with `crop_fraction < 1` is *not*
    /// identity, since applying it still clears; `-0.0` fields
    /// compare equal to `0.0`, which is fine — they map identically).
    pub fn is_identity(&self) -> bool {
        *self == Self::identity()
    }

    /// Whether every field is finite (including `crop_fraction`).
    pub fn is_finite(&self) -> bool {
        [self.a, self.b, self.c, self.d, self.tx, self.ty, self.crop_fraction]
            .iter()
            .all(|v| v.is_finite())
    }

    /// Forward-map one source point `(x, y)` to its shown position.
    pub fn apply_forward(&self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.b * y + self.tx, self.c * x + self.d * y + self.ty)
    }

    /// Determinant `a*d - b*c` (signed area scale of the map).
    pub fn determinant(&self) -> f64 {
        self.a * self.d - self.b * self.c
    }

    /// The inverse affine (shown -> source), or `None` when the map
    /// is singular/non-finite. The singularity threshold mirrors
    /// web `invert3` (`plan.ts:228-237`, `|det| < 1e-14`), applied
    /// to the 2x2 determinant. This is the *geometric* inverse
    /// only: the returned affine carries `crop_fraction = 1.0`,
    /// because the crop mask lives in the forward warp's shown
    /// picture and does not transfer to the inverse map (whose
    /// "shown" side is the source).
    pub fn inverse(&self) -> Option<Self> {
        if !self.is_finite() {
            return None;
        }
        let det = self.determinant();
        if !det.is_finite() || det.abs() < 1e-14 {
            return None;
        }
        let k = 1.0 / det;
        Some(Self {
            a: self.d * k,
            b: -self.b * k,
            c: -self.c * k,
            d: self.a * k,
            tx: (self.b * self.ty - self.d * self.tx) * k,
            ty: (self.c * self.tx - self.a * self.ty) * k,
            crop_fraction: 1.0,
        })
    }
}

/// Warp Result choice for the preview subset (T2752): web
/// `WarpResult` (`types.ts:8`). Mirrored locally (not the
/// inspector's `WarpResultKind`) so the pane seam stays decoupled
/// from the inspector carrier the app feed must extend — see
/// [`PreviewPane::set_warp_analysis`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarpPreviewResult {
    /// `"smoothMotion"` — Smooth Motion (web default).
    SmoothMotion,
    /// `"noMotion"` — No Motion.
    NoMotion,
}

impl Default for WarpPreviewResult {
    fn default() -> Self {
        Self::SmoothMotion
    }
}

impl WarpPreviewResult {
    /// The stored web spelling (`WarpSettings.result`).
    pub fn web_str(self) -> &'static str {
        match self {
            Self::SmoothMotion => "smoothMotion",
            Self::NoMotion => "noMotion",
        }
    }

    /// Read a stored web spelling; unknown spellings are `None`
    /// (callers fall back to the web default, as
    /// `normalizeWarpSettings` does).
    pub fn from_web_str(value: &str) -> Option<Self> {
        match value {
            "smoothMotion" => Some(Self::SmoothMotion),
            "noMotion" => Some(Self::NoMotion),
            _ => None,
        }
    }
}

/// Warp Method choice for the preview subset (T2752): web
/// `WarpMethod` (`types.ts:9`) — which cumulative components the
/// correction applies. [`WarpPreviewMethod::Position`] keeps only
/// dx/dy; [`WarpPreviewMethod::PositionScaleRotation`] adds
/// rotation + logScale. [`WarpPreviewMethod::Perspective`] needs
/// the per-row homography mesh and is outside the single-affine
/// subset ([`warp_preview_transform`] returns `None` for it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarpPreviewMethod {
    /// `"position"` — Position.
    Position,
    /// `"positionScaleRotation"` — Position, Scale, Rotation
    /// (web default).
    PositionScaleRotation,
    /// `"perspective"` — Perspective (subset boundary: `None`).
    Perspective,
}

impl Default for WarpPreviewMethod {
    fn default() -> Self {
        Self::PositionScaleRotation
    }
}

impl WarpPreviewMethod {
    /// The stored web spelling (`WarpSettings.method`).
    pub fn web_str(self) -> &'static str {
        match self {
            Self::Position => "position",
            Self::PositionScaleRotation => "positionScaleRotation",
            Self::Perspective => "perspective",
        }
    }

    /// Read a stored web spelling; unknown spellings are `None`.
    pub fn from_web_str(value: &str) -> Option<Self> {
        match value {
            "position" => Some(Self::Position),
            "positionScaleRotation" => Some(Self::PositionScaleRotation),
            "perspective" => Some(Self::Perspective),
            _ => None,
        }
    }
}

/// Warp Framing choice for the preview subset (T2752, crop
/// solve T2795): web `WarpFraming` (`types.ts:10`).
/// `stabilizeOnly` draws at `strength = 1`, `zoom = 1` (uncovered
/// borders transparent). The crop framings run the crop-budget
/// solve (audit §1.2 step 5; see [`warp_preview_transform`] /
/// [`warp_plan_global_solve`] for the faithful web budget math).
/// Realisation follows web `withCrop` (`plan.ts:181-185`):
/// auto-scale applies the solved zoom in the matrix with
/// `cropFraction = 1`; `stabilizeCrop` applies the
/// strength-scaled zoom-`1` matrix and carries
/// `cropFraction = 1/zoom` on [`WarpAffine2d`], cleared to
/// transparent outside the centred rect by
/// [`apply_affine_warp_rgba`] (T2875 — this replaces the T2795
/// "zoom-approximated in the affine for both crop framings"
/// preview deviation).
/// The bare [`warp_preview_transform`] solves per frame (T2795,
/// retained verbatim); the pane's effective path solves once
/// plan-globally (T2831) — one constant `(strength, zoom)` sampled
/// over every analysed frame, as web.
/// [`WarpPreviewFraming::SynthesizeEdges`] needs neighbouring
/// frames and is outside the subset (`None`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarpPreviewFraming {
    /// `"stabilizeOnly"` — Stabilize Only.
    StabilizeOnly,
    /// `"stabilizeCrop"` — Stabilize, Crop (T2875: zoom-`1`
    /// strength-scaled matrix + `crop_fraction = 1/zoom` clear —
    /// see the enum docs).
    StabilizeCrop,
    /// `"stabilizeCropAutoScale"` — Stabilize, Crop, Auto-scale
    /// (web default; solved budget zoom in the affine,
    /// `crop_fraction = 1`, as web).
    StabilizeCropAutoScale,
    /// `"synthesizeEdges"` — Synthesize Edges (subset boundary:
    /// `None`).
    SynthesizeEdges,
}

impl Default for WarpPreviewFraming {
    fn default() -> Self {
        Self::StabilizeCropAutoScale
    }
}

impl WarpPreviewFraming {
    /// The stored web spelling (`WarpSettings.framing`).
    pub fn web_str(self) -> &'static str {
        match self {
            Self::StabilizeOnly => "stabilizeOnly",
            Self::StabilizeCrop => "stabilizeCrop",
            Self::StabilizeCropAutoScale => "stabilizeCropAutoScale",
            Self::SynthesizeEdges => "synthesizeEdges",
        }
    }

    /// Read a stored web spelling; unknown spellings are `None`.
    pub fn from_web_str(value: &str) -> Option<Self> {
        match value {
            "stabilizeOnly" => Some(Self::StabilizeOnly),
            "stabilizeCrop" => Some(Self::StabilizeCrop),
            "stabilizeCropAutoScale" => Some(Self::StabilizeCropAutoScale),
            "synthesizeEdges" => Some(Self::SynthesizeEdges),
            _ => None,
        }
    }
}

/// Rolling-shutter ripple mode for the preview subset (T2752):
/// web `RollingShutterMode` (`types.ts:11`). Anything but
/// [`WarpPreviewRollingShutter::Off`] needs per-row matrices
/// (the shear-estimated readout, audit §1.2 step 4) and is
/// outside the single-affine subset (`None`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarpPreviewRollingShutter {
    /// `"off"` — Off (web default).
    Off,
    /// `"automatic"` — Automatic Reduction (subset boundary).
    Automatic,
    /// `"enhanced"` — Enhanced Reduction (subset boundary).
    Enhanced,
}

impl Default for WarpPreviewRollingShutter {
    fn default() -> Self {
        Self::Off
    }
}

impl WarpPreviewRollingShutter {
    /// The stored web spelling (`WarpSettings.rollingShutter`).
    pub fn web_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Automatic => "automatic",
            Self::Enhanced => "enhanced",
        }
    }

    /// Read a stored web spelling; unknown spellings are `None`.
    pub fn from_web_str(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "automatic" => Some(Self::Automatic),
            "enhanced" => Some(Self::Enhanced),
            _ => None,
        }
    }
}

/// Sanitise a warp smoothness percent (T2752): finite input clamps
/// to `0..=100` (`-0.0` normalises to `0.0`); non-finite falls back
/// to the web default `50` (web `clampPercent` with the
/// `DEFAULT_WARP_SETTINGS` fallback, `types.ts:81-83,47-54`). Pure.
fn warp_smoothness_percent(value: f64) -> f64 {
    if value.is_finite() {
        let clamped = value.clamp(0.0, 100.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        50.0
    }
}

/// Sanitise a warp Crop Less / Smooth More percent (T2795):
/// finite input clamps to `0..=100` (`-0.0` normalises to `0.0`);
/// non-finite falls back to the web default `50` (web
/// `clampPercent` with the `DEFAULT_WARP_SETTINGS` fallback,
/// `types.ts:81-83,97,47-54`). Pure.
fn warp_crop_less_smooth_more_percent(value: f64) -> f64 {
    if value.is_finite() {
        let clamped = value.clamp(0.0, 100.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        50.0
    }
}

/// The warp settings the preview plan subset reads (T2752;
/// `cropLessSmoothMore` added by T2795): the web `WarpSettings`
/// fields that decide the single-affine plan — `result` +
/// `smoothness` (the target path), `cropLessSmoothMore` (the
/// crop-budget size, crop framings only as web), and the
/// subset-boundary enums (`method`/`framing`/`rollingShutter`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WarpPreviewSettings {
    /// Result mode (Smooth Motion Gaussian vs No Motion midrange).
    pub result: WarpPreviewResult,
    /// Smoothness percent `0..=100` (Smooth Motion only, as web).
    pub smoothness: f64,
    /// Method (which components are corrected).
    pub method: WarpPreviewMethod,
    /// Framing (see the enum docs for the crop-solve subset).
    pub framing: WarpPreviewFraming,
    /// Rolling-shutter mode (`Off` only inside the subset).
    pub rolling_shutter: WarpPreviewRollingShutter,
    /// Crop Less / Smooth More percent `0..=100` (crop framings
    /// only, as web `cropLessSmoothMore`, `types.ts:43-44`):
    /// sizes the crop budget in the crop solves
    /// ([`warp_preview_transform`]'s per-frame solve and
    /// [`warp_plan_global_solve`]'s plan-global one;
    /// `0` = crop less, smoothing gives way; `100` = smooth
    /// more, crop as much as the budget allows). Sanitised on
    /// read (`warp_crop_less_smooth_more_percent`); ignored
    /// by the solve under `stabilizeOnly`, as web.
    pub crop_less_smooth_more: f64,
}

impl Default for WarpPreviewSettings {
    /// The web defaults (`DEFAULT_WARP_SETTINGS`, `types.ts:47-54`).
    fn default() -> Self {
        Self {
            result: WarpPreviewResult::default(),
            smoothness: 50.0,
            method: WarpPreviewMethod::default(),
            framing: WarpPreviewFraming::default(),
            rolling_shutter: WarpPreviewRollingShutter::default(),
            crop_less_smooth_more: 50.0,
        }
    }
}

impl WarpPreviewSettings {
    /// Whether these settings lie inside the single-affine preview
    /// subset (T2752; audit §4 Slice B): method is `position` or
    /// `positionScaleRotation` (not `perspective`), rolling
    /// shutter is `off` (not the shear-readout modes), framing is
    /// not `synthesizeEdges` (which needs neighbouring frames).
    /// Crop framings pass and draw with the T2795 crop-budget
    /// zoom solve (see [`WarpPreviewFraming`] / [`warp_preview_transform`]).
    /// Pure.
    pub fn is_subset_supported(&self) -> bool {
        self.method != WarpPreviewMethod::Perspective
            && self.rolling_shutter == WarpPreviewRollingShutter::Off
            && self.framing != WarpPreviewFraming::SynthesizeEdges
    }
}

/// The plan-global crop-budget solve (T2831): web's one constant
/// `(strength, zoom)` for a whole plan (`buildPlan`,
/// `plan.ts:165-185` — `requiredZoom` is the max over every analysed
/// frame, `plan.ts:321-327`, "so the picture never pulses").
/// `strength` scales every frame's centre-row delta before the
/// affine is built; `zoom` is the solved constant. Produced by [`warp_plan_global_solve`] (binary search over
/// strength against the crop-less/smooth-more budget, as web) and
/// carried on [`WarpAnalysisData::solved`] by
/// [`effective_warp_analysis`]. Pure value type; validity
/// (finite fields, `strength >= 0`; `zoom` floored at 1) is
/// enforced by [`warp_preview_transform_global`] on use. See
/// that solve fn for
/// the infinity/strength-to-zero semantics and deviations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WarpPlanGlobal {
    /// Correction fraction `0..=1` the plan applies (web
    /// `WarpPlan.strength`).
    pub strength: f64,
    /// The solved zoom `z >= 1` of web's `withCrop` argument
    /// (`plan.ts:181-185`): for `stabilizeCropAutoScale` it is
    /// web `WarpPlan.zoom` and is applied in the affine; for
    /// `stabilizeCrop` web instead keeps `zoom = 1` and stores
    /// `cropFraction = 1/z` — [`warp_preview_transform_global`]
    /// applies that split (T2875), so this field always holds
    /// the pre-split solved `z`, never `1/z`.
    pub zoom: f64,
}

impl WarpPlanGlobal {
    /// Whether both fields are finite (the plan fn's first check).
    pub fn is_finite(&self) -> bool {
        self.strength.is_finite() && self.zoom.is_finite()
    }
}

/// Stored warp analysis fed to the preview pane (T2752): the
/// setting-independent half of the web Warp Stabilizer
/// (`WarpAnalysis`, `types.ts:66-79`) parsed once at the app
/// boundary from the clip's `stabilization.warpAnalysis` (the
/// inspector view carries only counts — see the STOP-report in
/// [`PreviewPane::set_warp_analysis`]). `motion` holds one
/// [`WarpMotionSample`] per analysed frame;
/// `motion.len() == frame_count` is part of validity (see
/// [`effective_warp_analysis`]). `start_time`/`width`/`height`
/// (source time of analysed frame 0, and the analysis picture the
/// pixel values are in) and `settings` ride along because the
/// plan needs them (`frameAt` and the analysis->source pixel
/// rescale, audit §1.2/§1.3); `confidence` is not carried (the
/// web plan never reads it). Caller-owned like the pane's other
/// feeds: `load_source`/`clear_source` do not reset it.
///
/// `solved` (T2831) is the derived plan-global crop solve for this
/// exact motion/settings (see the field docs): [`Self::new`] leaves
/// it `None` (unsolved — [`Self::transform_at`] then falls back to
/// the per-frame T2795 solve in [`warp_preview_transform`]), and
/// [`effective_warp_analysis`] always recomputes and stores it.
/// Integration note: struct-literal construction outside this
/// module (the `app.rs` preview feed) must spell `solved: None` —
/// [`effective_warp_analysis`] overwrites it on the way in.
#[derive(Clone, Debug, PartialEq)]
pub struct WarpAnalysisData {
    /// Stride-8 motion tuples, one per analysed frame.
    pub motion: Vec<WarpMotionSample>,
    /// Analysed frames per second of source time.
    pub fps: f64,
    /// Stored analysed frame count (`motion.len()` when valid).
    pub frame_count: usize,
    /// Source time of analysed frame 0 (seconds) — the same clock
    /// the pane's grab/pump frame times are in (see
    /// [`PreviewPane::set_warp_analysis`]).
    pub start_time: f64,
    /// Analysis picture width (px the dx/dy values are in).
    pub width: f64,
    /// Analysis picture height.
    pub height: f64,
    /// The settings subset the plan reads.
    pub settings: WarpPreviewSettings,
    /// The plan-global crop solve for this data (T2831,
    /// [`warp_plan_global_solve`]), or `None` when unsolved
    /// ([`Self::new`] / a struct literal). `Some` is (re)written by
    /// [`effective_warp_analysis`], which recomputes it from the
    /// sanitised motion/settings on every call (an incoming value is
    /// never trusted, so a direct field write cannot leave a stale
    /// solve behind — the next effective/grab gate overwrites it).
    /// It is solved in the *analysis* picture (source = analysis
    /// dims, exactly web `frameZoom`'s `plan.width`/`plan.height`
    /// evaluation, `plan.ts:298-299`), so it depends only on fields
    /// [`warp_analysis_fingerprint_local`] already hashes — it is a
    /// deterministic cache, never an independent input, and is
    /// deliberately excluded from that fingerprint (see its docs).
    /// `transform_at` uses it via [`warp_preview_transform_global`]
    /// when present and falls back to the per-frame solve when
    /// `None`; a hand-written `Some` that does not match this data
    /// is a caller error the plan fn cannot detect (it validates
    /// finiteness/sign only).
    pub solved: Option<WarpPlanGlobal>,
}

impl WarpAnalysisData {
    /// Build from parsed parts; `frame_count` is taken from
    /// `motion.len()` and `solved` starts `None` (unsolved). No
    /// validity claim — [`effective_warp_analysis`] (applied by
    /// [`PreviewPane::set_warp_analysis`]) is the gate, and it is
    /// what computes `solved` (T2831).
    pub fn new(
        motion: Vec<WarpMotionSample>,
        fps: f64,
        start_time: f64,
        width: f64,
        height: f64,
        settings: WarpPreviewSettings,
    ) -> Self {
        let frame_count = motion.len();
        Self { motion, fps, frame_count, start_time, width, height, settings, solved: None }
    }

    /// The single-affine plan transform for this analysis at
    /// `frame_time` (source/clip-media seconds, the clock
    /// `start_time` is in) on a `source_width`x`source_height`
    /// picture. When `solved` is present (the pane's effective
    /// path, T2831) this plans through
    /// [`warp_preview_transform_global`] with that one constant
    /// `(strength, zoom)` — the preview zoom cannot pulse between
    /// frames, as web. When `solved` is `None` (freshly
    /// [`new`](Self::new) data that never went through
    /// [`effective_warp_analysis`]) it falls back to
    /// [`warp_preview_transform`]'s per-frame T2795 solve over this
    /// data's fields. `None` when the data is inconsistent
    /// (`motion.len() != frame_count`) or the plan subset declines
    /// (see those functions). Does not re-validate finiteness
    /// beyond the plan fn's own checks.
    pub fn transform_at(
        &self,
        source_width: u32,
        source_height: u32,
        frame_time: f64,
    ) -> Option<WarpAffine2d> {
        if self.motion.len() != self.frame_count {
            return None;
        }
        match self.solved {
            Some(solved) => warp_preview_transform_global(
                &self.motion,
                &self.settings,
                self.fps,
                self.start_time,
                self.width,
                self.height,
                source_width,
                source_height,
                frame_time,
                solved,
            ),
            None => warp_preview_transform(
                &self.motion,
                &self.settings,
                self.fps,
                self.start_time,
                self.width,
                self.height,
                source_width,
                source_height,
                frame_time,
            ),
        }
    }
}

/// The effective pane warp analysis (T2752): `analysis` sanitised,
/// or `None` when there is nothing to warp with — absent, settings
/// outside the plan subset (see
/// [`WarpPreviewSettings::is_subset_supported`]), or malformed
/// (mirroring web `isWarpAnalysis`, `types.ts:104-119`, and the
/// audit §4.6 rule that a malformed stored analysis is "no
/// analysis", never a partial warp): non-finite/non-positive
/// `fps` (the subset also caps it at `1000`, the module's sane
/// band — an unbounded fps would make the Gaussian kernel
/// radius unbounded), non-finite `start_time`, non-positive or
/// non-finite analysis size, `frame_count < 1`,
/// `motion.len() != frame_count`, or any non-finite motion
/// component. On success `-0.0` components/scalars normalise to
/// `0.0`, smoothness goes through [`warp_smoothness_percent`]
/// and cropLessSmoothMore through
/// [`warp_crop_less_smooth_more_percent`] (T2795), so spellings
/// that sanitize alike compare (and fingerprint) alike, and
/// `solved` is recomputed from the sanitised data (T2831, see the
/// fn-body note). `None` therefore means the
/// exact unwarped baseline, mirroring [`effective_hsl_sectors`] /
/// [`effective_chroma_key`]. Pure.
/// Borrowed validity gate behind [`effective_warp_analysis`] /
/// [`warp_analysis_fingerprint_local`] (T2752): the subset +
/// shape/finiteness rules documented there, checked in place so
/// the per-pumped-frame fingerprint never clones the motion vec.
/// Pure.
fn warp_analysis_is_valid(analysis: &WarpAnalysisData) -> bool {
    analysis.settings.is_subset_supported()
        && analysis.fps.is_finite()
        && analysis.fps > 0.0
        && analysis.fps <= 1000.0
        && analysis.start_time.is_finite()
        && analysis.width.is_finite()
        && analysis.width > 0.0
        && analysis.height.is_finite()
        && analysis.height > 0.0
        && analysis.frame_count >= 1
        && analysis.motion.len() == analysis.frame_count
        && analysis.motion.iter().all(|m| {
            [m.0, m.1, m.2, m.3, m.4, m.5, m.6, m.7]
                .iter()
                .all(|v| v.is_finite())
        })
}

/// T2831: on success this also (re)computes the plan-global crop
/// solve [`WarpAnalysisData::solved`] from the sanitised
/// motion/settings — always, never trusting an incoming value — in
/// the analysis picture (shown dims = analysis dims, web
/// `frameZoom`'s evaluation picture), via
/// `warp_plan_global_solve_f64`. Cost, documented and accepted:
/// the solve is O(frames × delta-cost) once plus 9 × O(frames)
/// closed-form required-zoom probes (delta-cost is the Gaussian
/// kernel per component under `smoothMotion`, an O(frames) midrange
/// scan per component under `noMotion` — at web analysis densities
/// (≤30 fps, typically a few hundred frames) this is ~10⁵–10⁶ ops
/// per call). This fn already clones+sanitises per call and the app
/// feed re-mirrors the analysis every frame (`set_warp_analysis`
/// fingerprints only after this call), so the solve is paid per
/// feed; grabbed stills pay it again in `grab_warp_analysis`, while
/// pumped frames reuse the stored solve in `transform_at` for free.
/// Fingerprint note: `solved` is a deterministic function of the
/// already-hashed inputs (motion, fps, analysis size, settings —
/// `start_time` does not enter the solve), so
/// [`warp_analysis_fingerprint_local`] needs no new hash input.
pub(crate) fn effective_warp_analysis(
    analysis: Option<WarpAnalysisData>,
) -> Option<WarpAnalysisData> {
    let mut clean = analysis?;
    if !warp_analysis_is_valid(&clean) {
        return None;
    }
    let zero = |value: f64| if value == 0.0 { 0.0 } else { value };
    clean.start_time = zero(clean.start_time);
    for sample in &mut clean.motion {
        if ![sample.0, sample.1, sample.2, sample.3, sample.4, sample.5, sample.6, sample.7]
            .iter()
            .any(|v| !v.is_finite())
        {
            sample.0 = zero(sample.0);
            sample.1 = zero(sample.1);
            sample.2 = zero(sample.2);
            sample.3 = zero(sample.3);
            sample.4 = zero(sample.4);
            sample.5 = zero(sample.5);
            sample.6 = zero(sample.6);
            sample.7 = zero(sample.7);
        } else {
            return None;
        }
    }
    clean.settings.smoothness = warp_smoothness_percent(clean.settings.smoothness);
    clean.settings.crop_less_smooth_more =
        warp_crop_less_smooth_more_percent(clean.settings.crop_less_smooth_more);
    // T2831: recompute the plan-global solve from the sanitised
    // data (never trust an incoming `solved` — see the fn docs for
    // the cost/fingerprint reasoning). Solved in the analysis
    // picture, as web `frameZoom` evaluates at plan.width/height;
    // validity above guarantees this is `Some` (crop framings solve,
    // stabilizeOnly is the unit plan), and a hypothetical `None`
    // would simply leave the per-frame fallback in `transform_at`.
    let solved = warp_plan_global_solve_f64(
        &clean.motion,
        &clean.settings,
        clean.fps,
        clean.start_time,
        clean.width,
        clean.height,
        clean.width,
        clean.height,
    );
    clean.solved = solved;
    Some(clean)
}

/// Local fingerprint of the effective warp analysis (T2752;
/// T2795 adds the sanitised cropLessSmoothMore bits — every
/// [`WarpPreviewSettings`] field now feeds the hash):
/// FNV-1a 64-bit over the sanitised analysis (fps/start/size bits,
/// frame count, settings spellings + sanitised smoothness and
/// crop-less percent, and every motion component's bits), or `0` when
/// [`effective_warp_analysis`] yields nothing (absent, malformed,
/// or subset-unsupported) — exactly the cases that leave the frame
/// untouched. Deliberately local like
/// [`hsl_sectors_fingerprint_local`]: two spellings that sanitise
/// to the same analysis (clamped smoothness, `-0.0` motion) share
/// a fingerprint. Cost is O(motion) per call with no allocation —
/// the app feeder re-mirroring the analysis every frame pays one
/// pass over the tuples per frame, like the masks fingerprint.
/// Pure.
///
/// T2831: [`WarpAnalysisData::solved`] is deliberately NOT hashed.
/// It is a deterministic cache recomputed by
/// [`effective_warp_analysis`] from exactly the inputs hashed here
/// (motion bits, fps, analysis size, sanitised settings — the
/// solve is done in the analysis picture, so no shown-size input
/// exists to miss; `start_time` is hashed but does not enter the
/// solve). Equal fingerprints therefore imply equal solved plans
/// for effective data, and a stale/hand-written `solved` cannot
/// fork the fingerprint — `set_warp_analysis` dedupes on this hash
/// before the stored clone's solve is ever consulted.
///
/// T2875: the derived `crop_fraction` needs no new hash input
/// either — on the pane's effective (plan-global) path it is a
/// deterministic function of the same hashed inputs (framing +
/// sanitised `cropLessSmoothMore` + motion/fps/analysis size via
/// the solved zoom: `1` except `stabilizeCrop`, where it is
/// `1/z` of that solve).
pub(crate) fn warp_analysis_fingerprint_local(analysis: Option<&WarpAnalysisData>) -> u64 {
    let Some(analysis) = analysis else {
        return 0;
    };
    if !warp_analysis_is_valid(analysis) {
        return 0;
    }
    // Hash the sanitised spellings without cloning the motion vec:
    // `-0.0` reads as `0.0` and smoothness/crop-less are clamped,
    // exactly as [`effective_warp_analysis`] stores them.
    let zero = |value: f64| if value == 0.0 { 0.0 } else { value };
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix(&analysis.fps.to_bits().to_le_bytes());
    mix(&zero(analysis.start_time).to_bits().to_le_bytes());
    mix(&analysis.width.to_bits().to_le_bytes());
    mix(&analysis.height.to_bits().to_le_bytes());
    mix(&(analysis.frame_count as u64).to_le_bytes());
    mix(analysis.settings.result.web_str().as_bytes());
    mix(&warp_smoothness_percent(analysis.settings.smoothness).to_bits().to_le_bytes());
    mix(
        &warp_crop_less_smooth_more_percent(analysis.settings.crop_less_smooth_more)
            .to_bits()
            .to_le_bytes(),
    );
    mix(analysis.settings.method.web_str().as_bytes());
    mix(analysis.settings.framing.web_str().as_bytes());
    mix(analysis.settings.rolling_shutter.web_str().as_bytes());
    for sample in &analysis.motion {
        for value in [sample.0, sample.1, sample.2, sample.3, sample.4, sample.5, sample.6, sample.7] {
            mix(&zero(value).to_bits().to_le_bytes());
        }
    }
    if hash == 0 {
        1
    } else {
        hash
    }
}

/// Linear interpolation of cumulative component `c` (0..4 = dx,
/// dy, rotation, logScale) of `raw` at fractional frame `f`:
/// web `interpolate` (`plan.ts:95-102`), clamped at both ends.
/// Pure.
fn warp_interp_raw(raw: &[[f64; 4]], f: f64, component: usize) -> f64 {
    let n = raw.len();
    if n == 0 {
        return 0.0;
    }
    if f <= 0.0 {
        return raw[0][component];
    }
    if f >= (n - 1) as f64 {
        return raw[n - 1][component];
    }
    let i = f.floor() as usize;
    let t = f - i as f64;
    raw[i][component] * (1.0 - t) + raw[i + 1][component] * t
}

/// Gaussian-smoothed value of cumulative component `c` at integer
/// frame `index` (T2752): web `smoothPathGaussian` (`plan.ts:64-93`)
/// evaluated at one index — same kernel
/// (`exp(-k^2 / (2 sigma^2))`, radius `max(1, ceil(3 sigma))`) and
/// the same odd-reflection edge extension (`2*end - mirrored`), so
/// a constant-velocity path is reproduced where the kernel fits
/// inside the path (web's reflection cap bends very short paths at
/// the ends — preserved verbatim) and the ends do not pull inward.
/// Evaluating at the (one or two) indices the
/// caller interpolates between is the whole smoothing cost; the
/// full smoothed path is never materialised. Pure.
fn warp_gaussian_value_at(raw: &[[f64; 4]], index: usize, component: usize, sigma: f64) -> f64 {
    let n = raw.len();
    if n < 2 || sigma <= 0.05 {
        return raw[index][component];
    }
    let radius = ((sigma * 3.0).ceil() as i64).max(1);
    let mut kernel: Vec<f64> = Vec::with_capacity((radius * 2 + 1) as usize);
    let mut total = 0.0;
    for k in -radius..=radius {
        let kf = k as f64;
        let w = (-(kf * kf) / (2.0 * sigma * sigma)).exp();
        kernel.push(w);
        total += w;
    }
    let at = |idx: i64| -> f64 {
        if idx < 0 {
            let mirror = (-idx).min((n - 1) as i64) as usize;
            2.0 * raw[0][component] - raw[mirror][component]
        } else if idx > (n - 1) as i64 {
            let mirror = (2 * (n - 1) as i64 - idx).max(0) as usize;
            2.0 * raw[n - 1][component] - raw[mirror][component]
        } else {
            raw[idx as usize][component]
        }
    };
    let mut sum = 0.0;
    for (offset, &weight) in kernel.iter().enumerate() {
        sum += at(index as i64 + offset as i64 - radius) * weight;
    }
    sum / total
}

/// Raw cumulative path, components 0..4 (dx, dy, rotation,
/// logScale), factored out of [`warp_preview_transform`] for the
/// global solve (T2831) — same values, same order: frame 0 stays
/// zero (web seeds it that way and cumulates from tuple 1);
/// components 4..8 never accumulate. Pure.
fn warp_raw_path(analysis_motion: &[WarpMotionSample]) -> Vec<[f64; 4]> {
    let n = analysis_motion.len();
    let mut raw: Vec<[f64; 4]> = Vec::with_capacity(n);
    if n == 0 {
        return raw;
    }
    raw.push([0.0; 4]);
    for i in 1..n {
        let prev = raw[i - 1];
        let m = &analysis_motion[i];
        raw.push([prev[0] + m.0, prev[1] + m.1, prev[2] + m.2, prev[3] + m.3]);
    }
    raw
}

/// Centre-row correction delta (`target - raw`, method-masked) at
/// fractional analysed frame `f` (T2831 factor-out of the delta
/// loop in [`warp_preview_transform`], behaviour-identical — same
/// operations in the same order): the `noMotion` midrange
/// `(lo+hi)/2` per active component, or the `smoothMotion`
/// Gaussian target (`sigma = max(0.5, smoothness/100 * 30 *
/// (fps/30))`, interpolated between the two surrounding integer
/// evaluations exactly as the per-frame fn did). Contract: `raw`
/// is a [`warp_raw_path`] and `f` is clamped into `0..n-1` here
/// (callers already clamp; the clamp is idempotent for them, and
/// an empty path deltas to zero). Pure.
fn warp_delta_at(raw: &[[f64; 4]], settings: &WarpPreviewSettings, fps: f64, f: f64) -> [f64; 4] {
    let n = raw.len();
    if n == 0 {
        return [0.0; 4];
    }
    let f = f.clamp(0.0, (n - 1) as f64);
    let rot_scale_active = settings.method == WarpPreviewMethod::PositionScaleRotation;
    let active = [true, true, rot_scale_active, rot_scale_active];
    let smoothness = warp_smoothness_percent(settings.smoothness);
    let sigma = (smoothness / 100.0 * 30.0 * (fps / 30.0)).max(0.5);
    let lo_index = f.floor() as usize;
    let mut delta = [0.0f64; 4];
    for component in 0..4 {
        if !active[component] {
            continue;
        }
        let target = match settings.result {
            WarpPreviewResult::NoMotion => {
                let mut lo = f64::INFINITY;
                let mut hi = f64::NEG_INFINITY;
                for point in raw {
                    lo = lo.min(point[component]);
                    hi = hi.max(point[component]);
                }
                (lo + hi) / 2.0
            }
            WarpPreviewResult::SmoothMotion => {
                let at_lo = warp_gaussian_value_at(raw, lo_index, component, sigma);
                if lo_index + 1 < n && f > lo_index as f64 {
                    let at_hi = warp_gaussian_value_at(raw, lo_index + 1, component, sigma);
                    let t = f - lo_index as f64;
                    at_lo * (1.0 - t) + at_hi * t
                } else {
                    at_lo
                }
            }
        };
        delta[component] = target - warp_interp_raw(raw, f, component);
    }
    delta
}

/// Minimal centre zoom covering the whole shown frame for one
/// strength-scaled centre-row delta (T2795): the closed-form
/// equivalent of web `frameZoom` (`plan.ts:296-319`) for this
/// subset's single affine (readout `0`, perspective `0`).
///
/// Web's forward map (`rowMatrix`, `plan.ts:240-257`) is
/// `shown_rel = zoom * (exp(logScale)*R(rotation)*src_rel + d)`
/// in centre-relative pixels, with `d` the correction translation
/// in shown pixels — note the Back translation carries
/// `zoom * d`, so the correction magnifies with the zoom. The
/// inverse is `src_rel = exp(-logScale)*R(-rotation)*(shown_rel/zoom - d)`.
/// For a shown corner `(+/-half_w, +/-half_h)` the worst-case
/// source component is the corner range plus the rotated
/// translation offset, giving the coverage conditions
/// `(|cos|*half_w + |sin|*half_h)/zoom + |cos*dx + sin*dy| <=
/// exp(logScale)*half_w` (likewise for y with
/// `-sin*dx + cos*dy`); solving each for `zoom` and taking the
/// max (floored at `1`) is exact here because an affine's
/// extrema over the shown rect are attained at its corners, so
/// web's edge-midpoint probes add nothing. Returns
/// `f64::INFINITY` when no finite zoom covers (the rotated
/// translation offset alone past the scaled half-extent, or a
/// non-finite/zero exp scale) — the budget search in
/// [`warp_crop_solve`] then trades strength for coverage, as
/// web does. Pure.
fn warp_required_zoom(
    dx_px: f64,
    dy_px: f64,
    rotation: f64,
    log_scale: f64,
    width: f64,
    height: f64,
) -> f64 {
    if !dx_px.is_finite()
        || !dy_px.is_finite()
        || !rotation.is_finite()
        || !width.is_finite()
        || width <= 0.0
        || !height.is_finite()
        || height <= 0.0
    {
        return f64::INFINITY;
    }
    let half_w = width / 2.0;
    let half_h = height / 2.0;
    let scale = log_scale.exp();
    if !scale.is_finite() || scale <= 0.0 {
        return f64::INFINITY;
    }
    let (sin, cos) = rotation.sin_cos();
    let offset_x = cos * dx_px + sin * dy_px;
    let offset_y = -sin * dx_px + cos * dy_px;
    let denom_x = scale * half_w - offset_x.abs();
    let denom_y = scale * half_h - offset_y.abs();
    if denom_x <= 0.0 || denom_y <= 0.0 {
        return f64::INFINITY;
    }
    let zoom_x = (cos.abs() * half_w + sin.abs() * half_h) / denom_x;
    let zoom_y = (sin.abs() * half_w + cos.abs() * half_h) / denom_y;
    zoom_x.max(zoom_y).max(1.0)
}

/// Crop-budget solve for one frame's delta (T2795): web
/// `buildPlan`'s crop solve (`plan.ts:165-185`) adapted to this
/// pure per-frame subset function, returning `(strength, zoom)`.
/// Retained verbatim for the bare [`warp_preview_transform`]; the
/// plan-global counterpart is [`warp_plan_global_solve`] (T2831),
/// which maxes this same required-zoom closed form over all
/// frames and binary-searches strength identically.
///
/// Budget `budget = 1.05 + 0.45 * cropLessSmoothMore/100`
/// (`plan.ts:168`; the percent is sanitised by
/// [`warp_crop_less_smooth_more_percent`]). If the full-strength
/// required zoom ([`warp_required_zoom`] on the unscaled delta)
/// fits the budget, strength stays `1` and zoom is that required
/// zoom. Otherwise the largest strength in `[0, 1]` whose
/// required zoom fits the budget is binary-searched with web's
/// 9 iterations (`plan.ts:171-177`), and zoom is
/// `min(budget, required_zoom(strength))` floored at `1`
/// (`plan.ts:178,181-185`): crop-less settings hold the zoom to
/// the budget by giving smoothing up; smooth-more settings let
/// both rise. `dx`/`dy` arrive in analysis pixels and are
/// rescaled by `sx`/`sy` (shown/analysis, as `rowMatrix`
/// `plan.ts:241-242`); rotation/logScale are dimensionless.
/// Pure.
fn warp_crop_solve(
    delta: [f64; 4],
    crop_less_smooth_more: f64,
    sx: f64,
    sy: f64,
    source_width: u32,
    source_height: u32,
) -> (f64, f64) {
    let budget =
        1.05 + 0.45 * (warp_crop_less_smooth_more_percent(crop_less_smooth_more) / 100.0);
    let width = source_width as f64;
    let height = source_height as f64;
    let required = |strength: f64| {
        warp_required_zoom(
            delta[0] * strength * sx,
            delta[1] * strength * sy,
            delta[2] * strength,
            delta[3] * strength,
            width,
            height,
        )
    };
    let full = required(1.0);
    if full <= budget {
        return (1.0, full);
    }
    let mut lo = 0.0;
    let mut hi = 1.0;
    for _ in 0..9 {
        let mid = (lo + hi) / 2.0;
        if required(mid) <= budget {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (lo, required(lo).min(budget).max(1.0))
}

/// The plan-global crop-budget solve (T2831): web `buildPlan`'s
/// solve (`plan.ts:165-185`) globalised over every analysed frame —
/// one constant [`WarpPlanGlobal`] for the whole analysis, so the
/// preview picture never pulses.
///
/// Algorithm (faithful to web, deltas via [`warp_delta_at`] at every
/// integer analysed frame `0..n-1` — web `rowDelta(shown=captured=f)`
/// at integer `f`, `plan.ts:199-215`):
/// budget `1.05 + 0.45 * cropLessSmoothMore/100` (percent sanitised
/// by [`warp_crop_less_smooth_more_percent`]). Define
/// `required(strength) = max` over all frames of
/// [`warp_required_zoom`] on that frame's strength-scaled delta
/// (dx/dy rescaled analysis->shown by `sx`/`sy`, rotation/logScale
/// dimensionless — the same scaling [`warp_crop_solve`] uses; web
/// `requiredZoom`, `plan.ts:321-327`, is this max over frames of
/// `frameZoom`). If `required(1) <= budget`: `(1, required(1))`.
/// Otherwise binary-search the largest strength in `[0, 1]` with
/// `required(strength) <= budget` (web's 9 iterations,
/// `plan.ts:171-177`) and return `(lo, min(budget,
/// required(lo)).max(1))` (`plan.ts:178,181-185`).
///
/// Infinity/strength-to-zero semantics (read off web, NOT a `None`
/// path): a frame whose delta alone exceeds the half-extent has
/// required zoom `f64::INFINITY` in the closed form (no finite zoom
/// covers it — the zoom-magnified Back translation cancels the
/// picture zoom, see [`warp_required_zoom`]). Web's probe form caps
/// `frameZoom` at its search hi `4` (`plan.ts:311-312`) instead of
/// infinity, but every budget is `<= 1.5 < 4`, so the cap never
/// changes a `required <= budget` decision and the binary search
/// lands identically. When even the smallest probed strengths
/// overflow, web's `lo` stays `0`, `requiredZoom(0) = 1` (zero
/// delta covers at zoom 1) and the plan is `(strength 0, zoom 1)` —
/// no correction, no zoom. This fn mirrors that exactly: infinite
/// required zoom at strength 1 searches strength down (possibly to
/// `0`), it does not decline.
///
/// `stabilizeOnly` short-circuits to the unit plan `(1, 1)` after
/// validation (web returns its base plan untouched,
/// `plan.ts:166`). `None` is reserved for malformed inputs and the
/// subset boundary, mirroring [`warp_preview_transform`]'s gates:
/// empty motion, any non-finite motion component, `fps`
/// non-finite/outside `(0, 1000]`, non-finite `start_time`
/// (validated for clock parity although the indexed solve does not
/// consume it), non-positive/non-finite analysis or shown sizes,
/// zero shown dims (u32 wrapper), or settings outside the subset
/// (`perspective` / rolling shutter on / `synthesizeEdges`).
///
/// Deviations from web, named:
/// - *Every* frame is sampled (above), where web `requiredZoom`
///   strides `ceil(frameCount/3000)` past 3000 frames
///   (`plan.ts:323`). For `> 3000` analysed frames the native max
///   is a superset of web's sampled max, so native strength can be
///   at most web's and zoom at most the budget either way —
///   conservative, never under-covering a sampled frame.
/// - The required zoom is the closed-form [`warp_required_zoom`]
///   (exact for this affine subset) instead of web's 8-probe
///   `covers` binary search at the analysis size — the same
///   substitution the per-frame T2795 solve already made, now
///   max-ed plan-globally. [`effective_warp_analysis`] solves at
///   `source = analysis` dims, matching web's evaluation picture;
///   this public fn's shown dims usually differ only by a uniform
///   scale, under which the required zoom is invariant.
///
/// Export parity (STOP-report, T2831 — not done here, confined to
/// this file): segmented warp export still samples the *per-frame*
/// plan per piece — `segment_warp_specs` (`export.rs:5151`) calls
/// [`warp_preview_transform`] at each piece midpoint
/// (`export.rs:5232-5242`), so export zoom can still step piece to
/// piece where preview/web hold one constant. Parity needs an
/// export-side globalised solve *per clip* there: solve once with
/// this fn at the spec's target canvas (`spec.width`/`spec.height`
/// at that call site) and bake each piece through
/// [`warp_preview_transform_global`] with that pair.
///
/// Cost: deltas are computed once (O(n × delta-cost), see
/// [`effective_warp_analysis`]), then 10 × O(n) closed-form probes
/// (full-strength + 9 binary steps). Pure.
#[allow(clippy::too_many_arguments)]
pub fn warp_plan_global_solve(
    analysis_motion: &[WarpMotionSample],
    settings: &WarpPreviewSettings,
    fps: f64,
    start_time: f64,
    analysis_width: f64,
    analysis_height: f64,
    source_width: u32,
    source_height: u32,
) -> Option<WarpPlanGlobal> {
    if source_width == 0 || source_height == 0 {
        return None;
    }
    warp_plan_global_solve_f64(
        analysis_motion,
        settings,
        fps,
        start_time,
        analysis_width,
        analysis_height,
        source_width as f64,
        source_height as f64,
    )
}

/// [`warp_plan_global_solve`] with the shown picture spelled in
/// `f64` pixels — the form [`effective_warp_analysis`] uses with
/// `source = analysis` dims (web's evaluation picture), which a
/// `u32` wrapper cannot spell exactly for a fractional analysis
/// size. See that fn for the algorithm and gates.
#[allow(clippy::too_many_arguments)]
fn warp_plan_global_solve_f64(
    analysis_motion: &[WarpMotionSample],
    settings: &WarpPreviewSettings,
    fps: f64,
    start_time: f64,
    analysis_width: f64,
    analysis_height: f64,
    source_width: f64,
    source_height: f64,
) -> Option<WarpPlanGlobal> {
    if analysis_motion.is_empty()
        || !fps.is_finite()
        || fps <= 0.0
        || fps > 1000.0
        || !start_time.is_finite()
        || !analysis_width.is_finite()
        || analysis_width <= 0.0
        || !analysis_height.is_finite()
        || analysis_height <= 0.0
        || !source_width.is_finite()
        || source_width <= 0.0
        || !source_height.is_finite()
        || source_height <= 0.0
    {
        return None;
    }
    if !settings.is_subset_supported() {
        return None;
    }
    if analysis_motion
        .iter()
        .any(|m| [m.0, m.1, m.2, m.3, m.4, m.5, m.6, m.7].iter().any(|v| !v.is_finite()))
    {
        return None;
    }
    // stabilizeOnly: web's untouched base plan (plan.ts:166).
    if settings.framing == WarpPreviewFraming::StabilizeOnly {
        return Some(WarpPlanGlobal { strength: 1.0, zoom: 1.0 });
    }
    let raw = warp_raw_path(analysis_motion);
    let deltas: Vec<[f64; 4]> = (0..raw.len())
        .map(|i| warp_delta_at(&raw, settings, fps, i as f64))
        .collect();
    let sx = source_width / analysis_width;
    let sy = source_height / analysis_height;
    let budget =
        1.05 + 0.45 * (warp_crop_less_smooth_more_percent(settings.crop_less_smooth_more) / 100.0);
    let required = |strength: f64| {
        deltas
            .iter()
            .map(|delta| {
                warp_required_zoom(
                    delta[0] * strength * sx,
                    delta[1] * strength * sy,
                    delta[2] * strength,
                    delta[3] * strength,
                    source_width,
                    source_height,
                )
            })
            .fold(1.0, f64::max)
    };
    let full = required(1.0);
    if full <= budget {
        return Some(WarpPlanGlobal { strength: 1.0, zoom: full.max(1.0) });
    }
    let mut lo = 0.0;
    let mut hi = 1.0;
    for _ in 0..9 {
        let mid = (lo + hi) / 2.0;
        if required(mid) <= budget {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(WarpPlanGlobal {
        strength: lo,
        zoom: required(lo).min(budget).max(1.0),
    })
}

/// The preview warp plan transform (T2752): the single-affine
/// subset of the web plan (audit §1.2-§1.3) for one frame.
///
/// Inputs are the analysis motion tuples (one [`WarpMotionSample`]
/// per analysed frame), the settings subset, the analysis timing
/// (`fps`, `start_time` = source time of analysed frame 0) and
/// picture size (`analysis_width`/`analysis_height`, the pixels
/// the motion values are in), the shown picture size
/// (`source_width`x`source_height` — the grabbed/pumped frame the
/// affine will be applied to), and `frame_time` in the same clock
/// as `start_time` (source/clip-media seconds).
///
/// Math, mirroring `plan.ts`: cumulate components 0..4 into the
/// raw path (frame 0 stays zero, as web seeds it — tuple 0's
/// values are not added); the target path is the `noMotion`
/// midrange `(lo+hi)/2` per active component, or the
/// `smoothMotion` Gaussian smoothing with
/// `sigma = max(0.5, smoothness/100 * 30 * (fps/30))` frames
/// (odd-reflection edges); `delta = target - raw` at the
/// fractional analysed frame
/// `f = clamp((frame_time - start_time) * fps, 0, n-1)`
/// (`frameAt`, `plan.ts:188-192`), times `strength` (below).
/// Active components follow the web method mask: dx/dy always;
/// rotation/logScale only for `positionScaleRotation`.
///
/// Strength/zoom (T2795), mirroring web `buildPlan`
/// (`plan.ts:165-185`, audit §1.2 step 5): `stabilizeOnly` is
/// `strength = 1`, `zoom = 1` — the exact T2752 path. The crop
/// framings run [`warp_crop_solve`] on this frame's delta,
/// giving a solved `(strength, z)`: budget
/// `1.05 + 0.45*cropLessSmoothMore/100`; full strength
/// when the closed-form required zoom ([`warp_required_zoom`],
/// the analytic form of web `frameZoom`/`requiredZoom`,
/// `plan.ts:296-327`) fits the budget, else 9-step binary search
/// for the largest fitting strength and zoom clamped to the
/// budget. Web's `cropLessSmoothMore` is that budget cap — it
/// is *not* a multiplier on the solved zoom: past the budget,
/// smoothing (strength) gives way, never an over-zoom. This bare
/// fn deliberately keeps that per-frame solve (T2795 goldens pin
/// it); the pane's effective path instead carries the T2831
/// plan-global pair from [`warp_plan_global_solve`] and plans
/// through [`warp_preview_transform_global`] (see
/// [`WarpAnalysisData::transform_at`]).
///
/// How the solved `z` is realised is web `withCrop`
/// (`plan.ts:181-185`, quoted in [`WarpPlanGlobal`]'s `zoom`
/// docs): `stabilizeCropAutoScale` applies it in the matrix
/// (`zoom = z`, `crop_fraction = 1`); `stabilizeCrop` keeps the
/// matrix at `zoom = 1` and carries `cropFraction = 1/z` on the
/// returned affine (T2875), so the picture is strength-scaled
/// but unmagnified, and [`apply_affine_warp_rgba`] clears
/// outside the centred crop rect afterwards — exactly web's
/// draw-then-clear (`render-canvas.ts:124-136`: the row matrices
/// are built with `plan.zoom`, which is `1` for this framing,
/// `render-canvas.ts:19-20`, then the border is cleared).
///
/// The forward affine is then `rowMatrix` (`plan.ts:240-257`)
/// with perspective 0 and the framing's matrix zoom above:
/// `Back . Zoom . RotScale . ToCentre`
/// expanded about the centre `(source_width/2,
/// source_height/2)` — linear part
/// `zoom * exp(strength*delta.logScale) * R(strength*delta.rotation)`
/// (a uniform zoom commutes with the rotation) and translation
/// `centre + zoom * (strength*delta)` with `dx`/`dy` rescaled
/// from analysis pixels (`delta.dx * source_width/
/// analysis_width`, likewise y), exactly web's
/// zoom-magnified Back translation (`plan.ts:254-255`). At
/// `strength = zoom = 1` this is the T2752 affine verbatim.
///
/// Subset boundary — `None` (the caller leaves the frame
/// unwarped; never a silent substitution):
/// - settings outside the subset: `method == perspective`
///   (needs the homography mesh), `rollingShutter != off` (needs
///   per-row readout matrices from the shear components —
///   indices 6/7 are otherwise ignored exactly as web ignores
///   them when readout is off, and perspective components 4/5
///   are ignored exactly as web's active mask ignores them for
///   the two supported methods), or
///   `framing == synthesizeEdges` (needs neighbouring frames).
///   Crop framings plan with the T2795 budget solve above.
///
/// Deviations from the web plan (named, not silent — the rest is
/// the T2752 subset boundary above):
/// - *Per-frame solve in this bare fn; plan-global on the pane
///   path.* Web solves one constant `(strength, zoom,
///   cropFraction)` for the whole clip — `requiredZoom` is the
///   max over every analysed frame (`plan.ts:321-327`) "so the
///   picture never pulses". This pure function receives one
///   `frame_time` and no plan cache (T2752 shape), so it solves
///   on this frame's delta only: strength/zoom can drift
///   frame-to-frame where web's are constant. Since T2831 the
///   pane path globalises exactly this math:
///   [`effective_warp_analysis`] stores
///   [`warp_plan_global_solve`]'s constant pair on
///   [`WarpAnalysisData::solved`] and `transform_at` plans via
///   [`warp_preview_transform_global`] — same delta, same affine,
///   only the `(strength, zoom)` source differs.
/// - *`stabilizeCrop` crop clear (T2875, faithful).* The T2795
///   preview deviation — solved zoom applied in the matrix for
///   both crop framings because there was no crop-rect channel —
///   is gone: crop now plans the strength-scaled zoom-`1`
///   matrix with `crop_fraction = 1/z` (`plan.ts:181-185`) and
///   [`apply_affine_warp_rgba`] hard-clears outside the centred
///   rect after warping, following the CPU reference's
///   pixel-centre rule (`render-cpu.ts:58-67`, the file that
///   "defines the framing semantics", `render-cpu.ts:4-7`)
///   rather than the canvas renderer's continuous-coordinate
///   `clearRect`s (`render-canvas.ts:129-136`) — the two agree
///   on the rect, and the pixel-centre form is the raster rule
///   here (no feather either way). Auto-scale is unchanged
///   (`crop_fraction = 1`, zoom in the matrix).
/// - `frame_time` more than 1.5 analysed frames outside the
///   analysed range (`frameAt` null): unwarped, as web — never
///   clamped-into-coverage. Within 1.5 frames the index clamps
///   to the end frames, again as web.
/// - malformed inputs: empty motion, any non-finite component,
///   `fps` non-finite/outside `(0, 1000]`, non-finite times,
///   non-positive analysis size, zero source dims, or a
///   non-finite resulting affine (e.g. `exp(logScale)` overflow).
///
/// Pure: reads its inputs only, allocates the cumulative path.
pub fn warp_preview_transform(
    analysis_motion: &[WarpMotionSample],
    settings: &WarpPreviewSettings,
    fps: f64,
    start_time: f64,
    analysis_width: f64,
    analysis_height: f64,
    source_width: u32,
    source_height: u32,
    frame_time: f64,
) -> Option<WarpAffine2d> {
    warp_preview_transform_inner(
        analysis_motion,
        settings,
        fps,
        start_time,
        analysis_width,
        analysis_height,
        source_width,
        source_height,
        frame_time,
        None,
    )
}

/// The plan-global sibling of [`warp_preview_transform`] (T2831):
/// identical inputs, delta and affine math, but the crop framings
/// draw at the caller-supplied constant [`WarpPlanGlobal`] (one
/// `(strength, zoom)` for every frame — no pulse) instead of
/// solving on this frame's delta. The pair's `zoom` is the solved
/// `z` of web `withCrop` (`plan.ts:181-185`): auto-scale applies
/// it in the matrix, `stabilizeCrop` converts it to
/// `crop_fraction = 1/z` on a zoom-`1` matrix (T2875, same split
/// as the per-frame fn). `stabilizeOnly` ignores the pair
/// and draws at `(1, 1)` exactly as the per-frame fn (web's base
/// plan); its affine is therefore byte-identical to
/// [`warp_preview_transform`]'s on the same inputs. All subset,
/// coverage (`frameAt`) and malformed-input gates are the
/// per-frame fn's.
///
/// `solved` contract: it must be the [`warp_plan_global_solve`]
/// result for this motion/settings (the pane stores
/// [`WarpAnalysisData::solved`] from [`effective_warp_analysis`],
/// solved in the analysis picture — a uniform shown-picture scale
/// keeps the same zoom, a non-uniform aspect change keeps web's
/// constant anyway). A mismatched pair cannot be detected here;
/// only its validity is checked: non-finite fields or a negative
/// strength decline (`None`), and `zoom` is floored at `1` as web
/// `withCrop` does (`plan.ts:182`). Pure.
#[allow(clippy::too_many_arguments)]
pub fn warp_preview_transform_global(
    analysis_motion: &[WarpMotionSample],
    settings: &WarpPreviewSettings,
    fps: f64,
    start_time: f64,
    analysis_width: f64,
    analysis_height: f64,
    source_width: u32,
    source_height: u32,
    frame_time: f64,
    solved: WarpPlanGlobal,
) -> Option<WarpAffine2d> {
    warp_preview_transform_inner(
        analysis_motion,
        settings,
        fps,
        start_time,
        analysis_width,
        analysis_height,
        source_width,
        source_height,
        frame_time,
        Some(solved),
    )
}

/// Shared core behind [`warp_preview_transform`] (`global: None` —
/// per-frame T2795 solve) and [`warp_preview_transform_global`]
/// (`Some` — constant pair for the crop framings). One validation,
/// delta and affine code path, so the two fns can never drift
/// except in where `(strength, zoom)` comes from.
#[allow(clippy::too_many_arguments)]
fn warp_preview_transform_inner(
    analysis_motion: &[WarpMotionSample],
    settings: &WarpPreviewSettings,
    fps: f64,
    start_time: f64,
    analysis_width: f64,
    analysis_height: f64,
    source_width: u32,
    source_height: u32,
    frame_time: f64,
    global: Option<WarpPlanGlobal>,
) -> Option<WarpAffine2d> {
    if let Some(solved) = global {
        if !solved.is_finite() || solved.strength < 0.0 {
            return None;
        }
    }
    if analysis_motion.is_empty() || source_width == 0 || source_height == 0 {
        return None;
    }
    if !fps.is_finite()
        || fps <= 0.0
        || fps > 1000.0
        || !start_time.is_finite()
        || !frame_time.is_finite()
        || !analysis_width.is_finite()
        || analysis_width <= 0.0
        || !analysis_height.is_finite()
        || analysis_height <= 0.0
    {
        return None;
    }
    if !settings.is_subset_supported() {
        return None;
    }
    if analysis_motion
        .iter()
        .any(|m| [m.0, m.1, m.2, m.3, m.4, m.5, m.6, m.7].iter().any(|v| !v.is_finite()))
    {
        return None;
    }
    let n = analysis_motion.len();
    let f_raw = (frame_time - start_time) * fps;
    if !f_raw.is_finite() || f_raw < -1.5 || f_raw > (n - 1) as f64 + 1.5 {
        return None;
    }
    let f = f_raw.clamp(0.0, (n - 1) as f64);

    // Raw cumulative path + this frame's delta via the T2831
    // factored helpers — identical values/operations to the
    // inline T2752/T2795 computation (see `warp_delta_at`).
    let raw = warp_raw_path(analysis_motion);
    let delta = warp_delta_at(&raw, settings, fps, f);

    let sx = source_width as f64 / analysis_width;
    let sy = source_height as f64 / analysis_height;
    let cx = source_width as f64 / 2.0;
    let cy = source_height as f64 / 2.0;
    // Strength/zoom source (crop framings only; stabilizeOnly
    // keeps strength = zoom = 1 and the verbatim T2752 affine):
    // the T2795 per-frame solve (`global: None`, the bare fn), or
    // the caller's T2831 plan-global pair (zoom floored at 1 as
    // web `withCrop`, plan.ts:182). The solved zoom `z` is then
    // split exactly as web `withCrop` (`plan.ts:181-185`):
    // auto-scale applies `z` in the matrix with no crop;
    // `stabilizeCrop` keeps the matrix at zoom 1 (strength still
    // scales the delta — web `rowDelta` multiplies by
    // `plan.strength` for every framing, `plan.ts:206`) and
    // carries `crop_fraction = 1/z` for the post-warp clear
    // (T2875). Both sources already floor `z` at 1
    // (`warp_crop_solve` via `warp_required_zoom`'s `.max(1.0)`
    // and its own `.max(1.0)`; the global pair via `.max(1.0)`
    // above), so `1/z <= 1` here.
    let (strength, zoom, crop_fraction) = match settings.framing {
        WarpPreviewFraming::StabilizeCrop | WarpPreviewFraming::StabilizeCropAutoScale => {
            let (strength, solved_zoom) = match global {
                Some(solved) => (solved.strength, solved.zoom.max(1.0)),
                None => warp_crop_solve(
                    delta,
                    settings.crop_less_smooth_more,
                    sx,
                    sy,
                    source_width,
                    source_height,
                ),
            };
            if settings.framing == WarpPreviewFraming::StabilizeCropAutoScale {
                (strength, solved_zoom, 1.0)
            } else {
                (strength, 1.0, 1.0 / solved_zoom)
            }
        }
        _ => (1.0, 1.0, 1.0),
    };
    let affine = if strength == 1.0 && zoom == 1.0 {
        let scale = delta[3].exp();
        let cos = scale * delta[2].cos();
        let sin = scale * delta[2].sin();
        // Back * RotScale * ToCentre (zoom 1, perspective 0), expanded:
        // tx = cx + dx*sx - (cos*cx - sin*cy), ty likewise.
        WarpAffine2d {
            a: cos,
            b: -sin,
            c: sin,
            d: cos,
            tx: cx + delta[0] * sx - (cos * cx - sin * cy),
            ty: cy + delta[1] * sy - (sin * cx + cos * cy),
            crop_fraction,
        }
    } else {
        // Back * Zoom * RotScale * ToCentre (perspective 0),
        // expanded: the linear part carries the zoom and the
        // Back translation is zoom-magnified, as web
        // (`plan.ts:248-256`). `cos`/`sin` here are the zoomed
        // linear coefficients (zoom * exp(logScale) * R).
        let scale = (delta[3] * strength).exp();
        let cos = zoom * scale * (delta[2] * strength).cos();
        let sin = zoom * scale * (delta[2] * strength).sin();
        WarpAffine2d {
            a: cos,
            b: -sin,
            c: sin,
            d: cos,
            tx: cx + zoom * (delta[0] * strength) * sx - (cos * cx - sin * cy),
            ty: cy + zoom * (delta[1] * strength) * sy - (sin * cx + cos * cy),
            crop_fraction,
        }
    };
    if affine.is_finite() {
        Some(affine)
    } else {
        None
    }
}

/// Centred crop-rect edges `(x0, x1, y0, y1)` for
/// `crop_fraction` on a `width`x`height` picture (T2875): the
/// visible rect is the centred `crop_fraction` of each axis —
/// `x0 = w*(1-half)/2`, `x1 = w - x0`, likewise y — with
/// `half = crop_fraction` when `< 1` else `1` (web
/// `render-cpu.ts:58-62`; the canvas spellings
/// `render-canvas.ts:130-131` are the same rect). Edges are in
/// the pixel-centre coordinate space of [`warp_crop_keeps_pixel`]
/// (pixel `(x, y)` is tested at `(x + 0.5, y + 0.5)`, exactly
/// web CPU's `px`/`py`, `render-cpu.ts:65-67`). Pure.
fn warp_crop_rect_edges(width: u32, height: u32, crop_fraction: f64) -> (f64, f64, f64, f64) {
    let half = if crop_fraction < 1.0 { crop_fraction } else { 1.0 };
    let w = width as f64;
    let h = height as f64;
    let x0 = w * (1.0 - half) / 2.0;
    let y0 = h * (1.0 - half) / 2.0;
    (x0, w - x0, y0, h - y0)
}

/// Whether destination pixel `(x, y)` survives the centred crop
/// clear of `crop_fraction` on a `width`x`height` picture
/// (T2875): kept iff its centre `(x + 0.5, y + 0.5)` lies within
/// [`warp_crop_rect_edges`] (edges inclusive), cleared iff
/// `px < x0 || px > x1 || py < y0 || py > y1` — web CPU's exact
/// skip rule (`render-cpu.ts:67`), and the pixel form of the
/// canvas renderer's four border `clearRect`s
/// (`render-canvas.ts:132-135`). No feather: the clear is hard.
/// A `crop_fraction >= 1` keeps everything. Pure.
fn warp_crop_keeps_pixel(x: u32, y: u32, width: u32, height: u32, crop_fraction: f64) -> bool {
    if crop_fraction >= 1.0 {
        return true;
    }
    let (x0, x1, y0, y1) = warp_crop_rect_edges(width, height, crop_fraction);
    let px = x as f64 + 0.5;
    let py = y as f64 + 0.5;
    px >= x0 && px <= x1 && py >= y0 && py <= y1
}

/// Apply a forward affine warp to an 8-bit RGBA frame in place
/// (T2752): every destination pixel inverse-maps through
/// `affine` and bilinear-samples the source snapshot at the
/// continuous source position (pixel `(0, 0)` sits at `(0, 0)`,
/// matching the plan's `W/2` centre convention). Bilinear taps
/// outside the source contribute transparent black (`[0,0,0,0]`),
/// so uncovered borders are transparent — over the pane
/// background in preview, and documented divergence from web
/// canvas only in that partially-covered edge pixels blend
/// toward transparent black rather than being discarded whole.
///
/// Crop clear (T2875): after the warp, when
/// `affine.crop_fraction < 1`, every pixel outside the centred
/// crop rect (see [`warp_crop_keeps_pixel`]) is zeroed to
/// transparent black `[0,0,0,0]` — the hard clear web does
/// after drawing (`render-canvas.ts:129-136`, `clearRect` to
/// transparent; `render-cpu.ts:58-67`, skipped pixels stay at
/// the zero-initialised output). Web clears to the canvas
/// background, which in this preview composite is the pane's
/// dark background showing through alpha `0` — so transparent,
/// not an opaque fill, is the faithful spelling here. No edge
/// feather (web has none). The clear is a separate post-pass
/// over the warped output, so it composes exactly as
/// `crop(warp(frame))` regardless of the warp's own border
/// blending.
///
/// Contract mirrors [`apply_preview_hsl_stage`]: returns `false`
/// — without mutating any byte — when `width`/`height` is `0`,
/// the byte count overflows, `rgba.len()` is not exactly
/// `width * height * 4`, or `affine` is non-finite/singular (see
/// [`WarpAffine2d::inverse`]); returns `true` on success. An
/// exact identity affine (identity matrix *and*
/// `crop_fraction = 1`) is the fast path: `true` with the buffer
/// byte-for-byte untouched (no snapshot taken) — an identity
/// matrix with `crop_fraction < 1` is not identity (see
/// [`WarpAffine2d::is_identity`]) and takes the full path so
/// the clear still happens. Otherwise the
/// source is snapshotted first (one full-frame clone per apply —
/// the per-applied-frame cost the pump width bound in
/// [`WARP_PUMP_MAX_WIDTH`] exists to cap at display rate; grabbed
/// stills pay it once). Pure.
pub fn apply_affine_warp_rgba(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    affine: &WarpAffine2d,
) -> bool {
    let Some(expected) = expected_rgba_bytes(width, height) else {
        return false;
    };
    if rgba.len() != expected {
        return false;
    }
    if affine.is_identity() {
        return true;
    }
    let Some(inv) = affine.inverse() else {
        return false;
    };
    let src = rgba.to_vec();
    let mut out = vec![0u8; expected];
    let src_w = width as i64;
    let src_h = height as i64;
    for y in 0..height {
        for x in 0..width {
            let sx = inv.a * x as f64 + inv.b * y as f64 + inv.tx;
            let sy = inv.c * x as f64 + inv.d * y as f64 + inv.ty;
            if !sx.is_finite() || !sy.is_finite() {
                continue;
            }
            let x0 = sx.floor();
            let y0 = sy.floor();
            let fx = sx - x0;
            let fy = sy - y0;
            let xi = x0 as i64;
            let yi = y0 as i64;
            let taps = [
                (xi, yi, (1.0 - fx) * (1.0 - fy)),
                (xi + 1, yi, fx * (1.0 - fy)),
                (xi, yi + 1, (1.0 - fx) * fy),
                (xi + 1, yi + 1, fx * fy),
            ];
            let dst = (y as usize * width as usize + x as usize) * 4;
            for channel in 0..4 {
                let mut acc = 0.0f64;
                for &(tap_x, tap_y, weight) in &taps {
                    if weight == 0.0 || tap_x < 0 || tap_y < 0 || tap_x >= src_w || tap_y >= src_h {
                        continue;
                    }
                    let src_index = (tap_y as usize * width as usize + tap_x as usize) * 4 + channel;
                    acc += src[src_index] as f64 * weight;
                }
                out[dst + channel] = acc.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    // T2875 crop clear: hard-zero everything outside the centred
    // crop rect to transparent black, after warping (web
    // draw-then-clearRect, `render-canvas.ts:129-136`). Pixels
    // the warp left uncovered are already `[0,0,0,0]`, so this
    // only bites where covered picture sits outside the rect.
    if affine.crop_fraction < 1.0 {
        for y in 0..height {
            for x in 0..width {
                if !warp_crop_keeps_pixel(x, y, width, height, affine.crop_fraction) {
                    let dst = (y as usize * width as usize + x as usize) * 4;
                    out[dst..dst + 4].fill(0);
                }
            }
        }
    }
    rgba.copy_from_slice(&out);
    true
}

/// Width above which the *pump-path* warp is skipped (T2752):
/// pumped frames wider than this many pixels are delivered
/// unwarped (the delivered-fingerprint stamp reports `0`, so a
/// following pause re-grabs an exactly warped still — see
/// `PreviewPane::apply_pane_warp_at`). The warp is a full-frame
/// snapshot + per-pixel inverse-map/bilinear resample at display
/// rate with no cheaper approximation in the subset (unlike the
/// sector stage's LUT), so the honest pump bound is a skip, not
/// a degrade; `1920` keeps 1080p playback warped while bounding
/// the per-frame clone+resample. Grabbed stills are one-off work
/// and always warp exactly, at any width.
pub(crate) const WARP_PUMP_MAX_WIDTH: u32 = 1920;

// ---------------------------------------------------------------------------
// Crop source-pixel geometry (T1693; MIGRATION 3.3.3 partial)
//
// The canonical crop type is [`crate::crop::CropRect`] (per-edge insets,
// reused here, not duplicated): [`CropRect::sanitize`] /
// [`CropRect::sanitized`] clamp each inset to `0.0..=0.9` (non-finite
// -> `0.0`) and scale an over-full opposite pair back to `0.99`, so the
// visible range `left .. 1-right` x `top .. 1-bottom` always has
// positive size -- at least [`MIN_VISIBLE_FRACTION`] (0.01) per axis --
// which is the inset spelling of the `x1 < x2` / `y1 < y2` invariant
// for an `x/y/w/h` rect (`sanitized` is the by-value `self -> Self`
// form of that clamp; `CropRect` is `Copy`). The inherent impl below
// adds the preview/export geometry that type did not have: source-pixel
// mapping, an even-aligned variant for `yuv420` crop filters, the
// concrete `crop=w:h:x:y` filter string, normalised point/area
// queries, plus the free width-only [`clamp_crop_to_aspect`]. All pure.
// ---------------------------------------------------------------------------

/// `(x, y, x2, y2)` source-pixel edges of `crop` on a `src_w`x`src_h`
/// source: each sanitised fraction edge rounded to nearest (halves
/// away from zero, via `f64::round`). `None` for a zero source
/// dimension or when rounding collapses the rect to zero width/height
/// (possible for the minimum-visible sliver on a tiny source). Edges
/// are rounded (rather than `left` and the width independently), so
/// `x + w <= src_w` and `y + h <= src_h` stay invariant.
fn crop_source_px_edges(
    crop: &CropRect,
    src_w: u32,
    src_h: u32,
) -> Option<(u32, u32, u32, u32)> {
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let clean = crop.sanitized();
    let round_edge = |frac: f64, dim: u32| -> u32 {
        (frac * dim as f64).round().clamp(0.0, dim as f64) as u32
    };
    let x = round_edge(clean.left as f64, src_w);
    let y = round_edge(clean.top as f64, src_h);
    let x2 = round_edge(1.0 - clean.right as f64, src_w);
    let y2 = round_edge(1.0 - clean.bottom as f64, src_h);
    if x2 <= x || y2 <= y {
        return None;
    }
    Some((x, y, x2, y2))
}

impl CropRect {
    /// Map this crop onto a `src_w`x`src_h` source in pixels, as
    /// `(x, y, w, h)`: each edge of the sanitised visible rect rounded
    /// to the nearest pixel (halves away from zero) -- see
    /// `crop_source_px_edges`. `None` for a zero source dimension or
    /// when the rounded rect collapses to zero width/height. Pure.
    pub fn apply_to_source_px(&self, src_w: u32, src_h: u32) -> Option<(u32, u32, u32, u32)> {
        let (x, y, x2, y2) = crop_source_px_edges(self, src_w, src_h)?;
        Some((x, y, x2 - x, y2 - y))
    }

    /// Like [`apply_to_source_px`](Self::apply_to_source_px), but with
    /// both edges of each axis floored to an even pixel, so `x`, `y`,
    /// `w` and `h` are all even -- the alignment ffmpeg's `crop`
    /// filter needs on subsampled (`yuv420p`) input, where odd origins
    /// or sizes are rejected or shifted. Flooring the edges (rather
    /// than the origin and size separately) keeps the largest
    /// even-aligned rect inside the rounded one, so `x + w <= src_w`
    /// still holds. `None` for a zero source dimension or when the
    /// even-aligned rect collapses to zero width/height (below the
    /// smallest representable `2`px even size). Pure.
    pub fn aligned_even(&self, src_w: u32, src_h: u32) -> Option<(u32, u32, u32, u32)> {
        let (x, y, x2, y2) = crop_source_px_edges(self, src_w, src_h)?;
        let (x, y, x2, y2) = (x & !1, y & !1, x2 & !1, y2 & !1);
        if x2 <= x || y2 <= y {
            return None;
        }
        Some((x, y, x2 - x, y2 - y))
    }

    /// Alias of [`aligned_even`](Self::aligned_even) under the
    /// `apply_to_source_px` spelling. Pure.
    pub fn apply_to_source_px_aligned_even(
        &self,
        src_w: u32,
        src_h: u32,
    ) -> Option<(u32, u32, u32, u32)> {
        self.aligned_even(src_w, src_h)
    }

    /// Concrete ffmpeg `crop=w:h:x:y` filter for this crop on a
    /// `src_w`x`src_h` source, in exactly that field order. Uses the
    /// [`aligned_even`](Self::aligned_even) mapping, so the string is
    /// safe for `yuv420p` filter chains. `None` when there is nothing
    /// to crop -- the identity rect after sanitising, matching
    /// [`crop_filter_string`] -- or when the even-aligned rect does not
    /// exist (zero source, or a sliver that collapses below `2`px).
    /// Contrast [`crop_filter_string`], the resolution-independent
    /// `iw`/`ih` expression form for callers that do not know the
    /// decoded size; this form is for callers that do. Pure.
    pub fn ffmpeg_crop_filter(&self, src_w: u32, src_h: u32) -> Option<String> {
        if self.sanitized() == CropRect::default() {
            return None;
        }
        let (x, y, w, h) = self.aligned_even(src_w, src_h)?;
        Some(format!("crop={w}:{h}:{x}:{y}"))
    }

    /// Whether the normalised texture point (`x`, `y`) lies in this
    /// crop's visible rect (`left ..= 1-right` by `top ..= 1-bottom`
    /// of the sanitised rect; edges inclusive). A non-finite point is
    /// never contained. Pure.
    pub fn contains_point(&self, x: f32, y: f32) -> bool {
        if !x.is_finite() || !y.is_finite() {
            return false;
        }
        let clean = self.sanitized();
        x >= clean.left
            && x <= 1.0 - clean.right
            && y >= clean.top
            && y <= 1.0 - clean.bottom
    }

    /// Visible area as a fraction of the whole frame:
    /// `width_fraction * height_fraction` of the sanitised rect, in
    /// `MIN_VISIBLE_FRACTION^2..=1` (`1.0` for the identity). Pure.
    pub fn area_fraction(&self) -> f32 {
        self.width_fraction() * self.height_fraction()
    }
}

/// Adjust `crop`'s visible **width only**, around its horizontal
/// centre, so the visible width/height ratio reaches `aspect`; `top`
/// and `bottom` are unchanged and the result is sanitised (see
/// [`CropRect::sanitized`]).
///
/// `aspect` is the target ratio of visible width fraction to visible
/// height fraction (`width_fraction / height_fraction`, both in
/// `0..1` texture fractions) -- normalised, so it needs no source
/// size (for a pixel aspect on a `src_w`x`src_h` source, pass
/// `pixel_aspect * src_h / src_w`). The new width fraction is
/// `height_fraction * aspect`, clamped to
/// [`MIN_VISIBLE_FRACTION`]..=`1` and to the widest rect that fits
/// around the current centre inside the frame; it may grow or shrink
/// the width. The aspect is exact when the clamped width and the
/// resulting insets survive the `0.9` per-edge sanitize cap, and the
/// sanitised compromise otherwise (e.g. a tall crop already slivered
/// against an edge). A non-finite or non-positive `aspect` is a no-op
/// returning the sanitised crop, so a bad UI value never wipes an
/// existing crop. Pure.
pub fn clamp_crop_to_aspect(crop: CropRect, aspect: f64) -> CropRect {
    let clean = crop.sanitized();
    if !aspect.is_finite() || aspect <= 0.0 {
        return clean;
    }
    let min_width = MIN_VISIBLE_FRACTION as f64;
    let center = clean.center_x() as f64;
    // Widest rect around this centre that still fits in `0..1`;
    // `<= 1.0` since the centre itself is inside the frame.
    let max_width = (2.0 * center.min(1.0 - center)).max(min_width);
    let width = (clean.height_fraction() as f64 * aspect)
        .min(max_width)
        .max(min_width);
    let left = center - width * 0.5;
    let mut out = CropRect {
        left: left as f32,
        top: clean.top,
        right: (1.0 - (left + width)) as f32,
        bottom: clean.bottom,
    };
    out.sanitize();
    out
}

/// Largest size with `src`'s aspect ratio that fits inside `avail`
/// (letterboxed; upscaling allowed). Zero for invalid inputs: any
/// component non-finite (NaN/Inf — note `NaN <= 0.0` is false, so a
/// finiteness check is required) or non-positive. The result never
/// exceeds `avail`; extreme-but-finite aspect ratios are computed in
/// `f64` and clamped instead of overflowing to Inf/NaN in `f32`.
pub fn fit_size(src: Vec2, avail: Vec2) -> Vec2 {
    let valid = |v: f32| v.is_finite() && v > 0.0;
    if !valid(src.x) || !valid(src.y) || !valid(avail.x) || !valid(avail.y) {
        return Vec2::ZERO;
    }
    let scale = (avail.x as f64 / src.x as f64).min(avail.y as f64 / src.y as f64);
    let x = src.x as f64 * scale;
    let y = src.y as f64 * scale;
    if !x.is_finite() || !y.is_finite() {
        return Vec2::ZERO;
    }
    Vec2::new((x as f32).min(avail.x), (y as f32).min(avail.y))
}

/// Smallest preview zoom percent [`PreviewPane::set_zoom_percent`]
/// accepts (T2301): the painted picture shrinks to 10% of its
/// fit-to-area size, still centred.
pub const PREVIEW_ZOOM_MIN_PERCENT: f32 = 10.0;
/// Largest preview zoom percent [`PreviewPane::set_zoom_percent`]
/// accepts (T2301): the painted picture magnifies to 400% of its
/// fit-to-area size, centred and clipped to the picture rect.
pub const PREVIEW_ZOOM_MAX_PERCENT: f32 = 400.0;
/// Default preview zoom percent (T2301): exactly fit-to-area — the
/// pre-zoom paint behaviour, byte-identical at this value.
pub const PREVIEW_ZOOM_DEFAULT_PERCENT: f32 = 100.0;

/// Sanitise a preview zoom percent (T2301): finite values clamp to
/// [`PREVIEW_ZOOM_MIN_PERCENT`]..=[`PREVIEW_ZOOM_MAX_PERCENT`];
/// non-finite values (NaN/±Inf) fall back to
/// [`PREVIEW_ZOOM_DEFAULT_PERCENT`] (fit). Pure; applied by
/// [`PreviewPane::set_zoom_percent`], by [`PreviewPane::zoom_percent`]
/// on read, and inside [`zoomed_size`], so a direct field write of
/// garbage still paints sanely.
pub fn sanitize_zoom_percent(pct: f32) -> f32 {
    if pct.is_finite() {
        pct.clamp(PREVIEW_ZOOM_MIN_PERCENT, PREVIEW_ZOOM_MAX_PERCENT)
    } else {
        PREVIEW_ZOOM_DEFAULT_PERCENT
    }
}

/// `fit` scaled by a preview zoom percent (T2301): `fit` is the
/// fit-to-area size from [`fit_size`], and the percent is sanitised
/// first (see [`sanitize_zoom_percent`]), so at 100 — and for any
/// non-finite percent — the result is `fit` exactly; below 100 the
/// picture shrinks (centring is the caller's rect), above 100 it
/// magnifies beyond the fit area (the caller clips). The scale is
/// computed in `f64` and each axis clamped to `f32::MAX`, mirroring
/// [`fill_rect`], so extreme-but-finite fits stay finite. An invalid
/// `fit` (either axis non-finite or negative) yields [`Vec2::ZERO`],
/// like [`fit_size`]; a zero fit stays zero. Pure.
pub fn zoomed_size(fit: Vec2, pct: f32) -> Vec2 {
    if !fit.x.is_finite() || !fit.y.is_finite() || fit.x < 0.0 || fit.y < 0.0 {
        return Vec2::ZERO;
    }
    let pct = sanitize_zoom_percent(pct);
    if pct == PREVIEW_ZOOM_DEFAULT_PERCENT {
        return fit;
    }
    let scale = pct as f64 / 100.0;
    Vec2::new(
        (fit.x as f64 * scale).clamp(0.0, f32::MAX as f64) as f32,
        (fit.y as f64 * scale).clamp(0.0, f32::MAX as f64) as f32,
    )
}

/// Whether `box_rect` can host a fitted/covered content rect: all
/// edges and the centre finite, with a strictly positive size. This
/// is the invalid-box test shared by [`fit_rect`]/[`fill_rect`] (and,
/// via a box anchored at the origin, [`content_offset_px`]): zero-size,
/// inverted (`max < min`), and non-finite boxes are invalid. The
/// centre is checked too, because an extreme-but-finite box (both
/// edges near `f32::MAX`) can overflow it to infinity.
fn fit_box_is_valid(box_rect: Rect) -> bool {
    let size = box_rect.size();
    box_rect.min.x.is_finite()
        && box_rect.min.y.is_finite()
        && box_rect.max.x.is_finite()
        && box_rect.max.y.is_finite()
        && size.x.is_finite()
        && size.y.is_finite()
        && size.x > 0.0
        && size.y > 0.0
        && box_rect.center().x.is_finite()
        && box_rect.center().y.is_finite()
}

/// Whether a content extent pair can be fitted/covered: both extents
/// finite and strictly positive (note `NaN <= 0.0` is false, so the
/// finiteness check is required).
fn fit_content_is_valid(content_w: f32, content_h: f32) -> bool {
    content_w.is_finite() && content_h.is_finite() && content_w > 0.0 && content_h > 0.0
}

/// Centred letterbox rect for `content_w`x`content_h` content inside
/// `box_rect`: the largest rect with the content's aspect ratio that
/// fits inside the box (upscaling allowed, via [`fit_size`]), centred
/// on the box centre so any slack is split evenly on opposite sides.
/// For valid inputs the result is inside `box_rect`. Pure.
///
/// Degenerate inputs are defined, not clamped to a guess: an invalid
/// box (see `fit_box_is_valid`: non-finite edge/centre, or
/// non-positive/inverted size) is returned as-is, whatever the
/// content; with a valid box, invalid content (either extent
/// non-finite or `<= 0.0`) yields the centred zero-size rect at the
/// box centre. The invalid-box rule wins when both are invalid.
pub fn fit_rect(content_w: f32, content_h: f32, box_rect: egui::Rect) -> egui::Rect {
    if !fit_box_is_valid(box_rect) {
        return box_rect;
    }
    let center = box_rect.center();
    if !fit_content_is_valid(content_w, content_h) {
        return Rect::from_center_size(center, Vec2::ZERO);
    }
    let size = fit_size(Vec2::new(content_w, content_h), box_rect.size());
    Rect::from_center_size(center, size)
}

/// Centred cover rect for `content_w`x`content_h` content inside
/// `box_rect`: the smallest rect with the content's aspect ratio
/// that covers the box entirely (scale
/// `max(box_w / content_w, box_h / content_h)`, computed in `f64`
/// like [`fit_size`]), centred on the box centre. One axis matches
/// the box exactly; the other meets or exceeds it. Pure.
///
/// Overflow is allowed and intended: on the exceeding axis the rect
/// extends outside `box_rect`, equally on both sides, so callers
/// must clip (e.g. via the painter/sub-rect) if paint has to stay
/// inside the box -- use [`fit_rect`] for containment instead. Each
/// size axis is clamped to `f32::MAX` after the `f64` computation, so
/// extreme-but-finite ratios stay finite instead of overflowing to
/// infinity on the cast back to `f32`.
///
/// Degenerate inputs follow [`fit_rect`] exactly: an invalid box is
/// returned as-is, and invalid content in a valid box yields the
/// centred zero-size rect at the box centre.
pub fn fill_rect(content_w: f32, content_h: f32, box_rect: egui::Rect) -> egui::Rect {
    if !fit_box_is_valid(box_rect) {
        return box_rect;
    }
    let center = box_rect.center();
    if !fit_content_is_valid(content_w, content_h) {
        return Rect::from_center_size(center, Vec2::ZERO);
    }
    let box_size = box_rect.size();
    let scale =
        (box_size.x as f64 / content_w as f64).max(box_size.y as f64 / content_h as f64);
    let width = (content_w as f64 * scale).clamp(0.0, f32::MAX as f64) as f32;
    let height = (content_h as f64 * scale).clamp(0.0, f32::MAX as f64) as f32;
    Rect::from_center_size(center, Vec2::new(width, height))
}

/// `(offset, size)` of the [`fit_rect`] letterboxed content for a
/// `src_w`x`src_h` source inside a `box_w`x`box_h` box anchored at
/// the origin: `offset` is the fitted rect's top-left corner
/// relative to the box origin, `size` its extent. The "px" units are
/// the same egui points as `box_w`/`box_h` (no DPI scaling), and the
/// source dimensions are converted `u32 as f32` into [`fit_rect`].
/// Pure; delegates to [`fit_rect`].
///
/// Degenerates: a zero source dimension (the only invalid content a
/// `u32` pair can express) in a valid box yields
/// `(box centre, Vec2::ZERO)`; an invalid box (either extent
/// non-finite or `<= 0.0`) yields `(Vec2::ZERO, Vec2::ZERO)`, there
/// being no box to offset within.
pub fn content_offset_px(
    src_w: u32,
    src_h: u32,
    box_w: f32,
    box_h: f32,
) -> (egui::Vec2, egui::Vec2) {
    let box_rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(box_w, box_h));
    if !fit_box_is_valid(box_rect) {
        return (Vec2::ZERO, Vec2::ZERO);
    }
    let fitted = fit_rect(src_w as f32, src_h as f32, box_rect);
    (fitted.min.to_vec2(), fitted.size())
}

/// `mm:ss.s` label for a time in seconds (minutes may exceed 59).
/// Total tenths are rounded as an integer first (saturating for huge
/// inputs), so the seconds field can never render as `60.0` at a
/// rounding boundary (e.g. 59.95s) nor go negative for very large times.
pub fn format_timecode(sec: f64) -> String {
    let sec = sanitize_sec(sec);
    let tenths_f = (sec * 10.0).round();
    let total_tenths: u64 = if tenths_f >= u64::MAX as f64 {
        u64::MAX
    } else {
        tenths_f as u64
    };
    let minutes = total_tenths / 600;
    let rem_tenths = total_tenths % 600;
    format!("{minutes:02}:{:02}.{}", rem_tenths / 10, rem_tenths % 10)
}

/// `HH:MM:SS:FF` program-monitor timecode for a time in seconds at
/// `fps`: the frame-accurate companion to [`format_timecode`]'s
/// `mm:ss.s` transport label.
///
/// Non-drop-frame only: no frame numbers are skipped at minute
/// boundaries for NTSC rates. The frame field is
/// `floor(frac * fps)` clamped to `ceil(fps) - 1` (so a fractional
/// rate such as 29.97 labels frames `00..=29`), taken against
/// wall-clock seconds — it labels the current instant rather than
/// counting elapsed frames (cf. [`frame_index`]).
///
/// Sanitization: negative/non-finite `sec` becomes 0 (via
/// `sanitize_sec`); non-finite or `<= 0` `fps` falls back to the
/// 30 fps default used across this module. Hours are unbounded
/// (minimum two digits, widening past 99); minutes, seconds, and
/// frames are zero-padded to two digits.
pub fn format_program_timecode(sec: f64, fps: f64) -> String {
    let sec = sanitize_sec(sec);
    let fps = if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        30.0
    };
    let whole_sec = sec.floor();
    let hours = (whole_sec / 3600.0).floor();
    let minutes = (whole_sec / 60.0) % 60.0;
    let seconds = whole_sec % 60.0;
    let frac = sec - whole_sec;
    let max_frame = (fps.ceil() - 1.0).max(0.0);
    let frames_f = (frac * fps).floor();
    let frames_f = if frames_f.is_finite() && frames_f <= max_frame {
        frames_f
    } else {
        max_frame
    };
    format!(
        "{:02}:{:02}:{:02}:{:02}",
        hours as u64, minutes as u64, seconds as u64, frames_f as u64
    )
}

/// Index of the frame containing `playhead_sec` at `fps`:
/// `floor(sanitized_playhead * effective_fps)`. Negative/non-finite
/// playheads sanitize to frame 0; an invalid `fps` falls back to 30 (see
/// `effective_fps`). This assumes a constant frame rate — for VFR
/// sources it is an approximation, like [`TransportState::step_frame`].
pub fn frame_index(playhead_sec: f64, fps: f64) -> i64 {
    (sanitize_sec(playhead_sec) * effective_fps(fps)).floor() as i64
}

/// Frame-boundary grab decision: a grab is needed when no frame has been
/// requested yet ([`None`]) or when the playhead has crossed into a
/// different frame than `last_frame` — forwards *or* backwards (e.g. a
/// scrub/seek), not only forwards. Pure; the caller handles the
/// one-grab-in-flight limit.
pub fn should_grab(playhead_sec: f64, last_frame: Option<i64>, fps: f64) -> bool {
    match last_frame {
        None => true,
        Some(last) => frame_index(playhead_sec, fps) != last,
    }
}

/// Whether continuous playback should take frames from the decode pump
/// this frame instead of spawning a one-frame grab: only while playing,
/// with a (valid) source present, and a pump still alive. When the pump
/// is not alive (not started yet, start failed, or it hit EOF) the
/// caller falls back to the grab path. Pure. Callers pass the combined
/// playing state ([`effective_playing`]: pane-owned `transport.playing`
/// or the T860 external mirror), so an externally-driven pane pumps
/// coherently while its transport stays paused (see
/// [`PreviewPane::effective_playing`]).
pub fn should_use_pump(playing: bool, has_source: bool, pump_alive: bool) -> bool {
    playing && has_source && pump_alive
}

/// Combined playing state for pump purposes (T860): the pane's own
/// transport flag OR the embedder's external-playing mirror (see
/// [`PreviewPane::set_external_playing`]). This OR is the *only* effect
/// of the mirror: it never advances the playhead (that stays with
/// `transport.playing`/the caller). Pure.
pub(crate) fn effective_playing(transport_playing: bool, external_playing: bool) -> bool {
    transport_playing || external_playing
}

/// Whether `playhead_sec` jumped from `prev_playhead_sec` by more than
/// the expected advance (the `dt` a tick is about to apply, or `0.0` for
/// a between-frames controls/external change) plus a tolerance of
/// 0.75 frame durations (capped at 0.25s; invalid `fps` falls back to
/// 30 via [`effective_fps`]). A jump this large is a seek/step/scrub —
/// or a transport restart-at-end — never a normal tick (whose advance
/// is subtracted via `expected_advance_sec`, however large the hitch),
/// so the pump must restart at the new time. `None` previous playhead
/// (no frame observed yet) is never a jump. Playheads are sanitised;
/// a non-finite expected advance counts as `0.0`. Pure.
pub fn pump_seek_detected(
    prev_playhead_sec: Option<f64>,
    playhead_sec: f64,
    expected_advance_sec: f64,
    fps: f64,
) -> bool {
    let Some(prev) = prev_playhead_sec else {
        return false;
    };
    let tolerance = (0.75 / effective_fps(fps)).min(0.25);
    let expected = if expected_advance_sec.is_finite() && expected_advance_sec > 0.0 {
        expected_advance_sec
    } else {
        0.0
    };
    (sanitize_sec(playhead_sec) - sanitize_sec(prev) - expected).abs() > tolerance
}

/// Pump-restart-on-seek state logic: a running pump present must be
/// stopped and restarted at the playhead iff a seek/step jump (see
/// [`pump_seek_detected`]) was just observed. With no pump present
/// there is nothing to restart (the caller simply starts one when
/// playing). Pure.
pub fn pump_needs_restart(
    pump_present: bool,
    prev_playhead_sec: Option<f64>,
    playhead_sec: f64,
    expected_advance_sec: f64,
    fps: f64,
) -> bool {
    pump_present
        && pump_seek_detected(
            prev_playhead_sec,
            playhead_sec,
            expected_advance_sec,
            fps,
        )
}

/// How far ahead of the playhead (in frames) a pumped frame may be
/// before it is held instead of uploaded (see [`pump_frame_timing`]).
pub const PUMP_FRAME_AHEAD_HOLD_FRAMES: f64 = 1.5;
/// How far behind the playhead (in frames) a pumped frame may be before
/// it is dropped as stale (see [`pump_frame_timing`]).
pub const PUMP_FRAME_BEHIND_DROP_FRAMES: f64 = 4.0;

/// Pacing decision for one pumped frame (T760): [`Upload`](PumpFrameAction::Upload)
/// it now, [`Hold`](PumpFrameAction::Hold) it in the pane's single
/// pending-frame buffer until the playhead catches up, or
/// [`Drop`](PumpFrameAction::Drop) it as stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PumpFrameAction {
    /// Show the frame now.
    Upload,
    /// Frame is ahead of the playhead: buffer it (one pending frame) and
    /// show it once the playhead is within tolerance.
    Hold,
    /// Frame is behind the playhead: discard it (and any older held
    /// frame); the pump's next frame is closer to realtime.
    Drop,
}

/// Pace one pumped frame against the transport playhead clock (T760):
/// `frame_pts_sec` is the frame's *timeline* pts in seconds — the pump's
/// start playhead (`config.start_sec`) plus the frame's pump-relative
/// `pts_sec` — and `playhead_sec` is the current transport playhead.
/// The signed distance in frames,
/// `(frame_pts_sec - playhead_sec) * effective_fps(fps)`, decides:
/// more than [`PUMP_FRAME_AHEAD_HOLD_FRAMES`] frames ahead is
/// [`Hold`](PumpFrameAction::Hold), more than
/// [`PUMP_FRAME_BEHIND_DROP_FRAMES`] frames behind is
/// [`Drop`](PumpFrameAction::Drop), and anything within tolerance
/// (boundaries inclusive) is [`Upload`](PumpFrameAction::Upload). Both
/// times are sanitised (negative/non-finite become `0.0`, like
/// [`frame_index`]) and an invalid `fps` falls back to 30 via
/// [`effective_fps`]. Pure.
pub fn pump_frame_timing(frame_pts_sec: f64, playhead_sec: f64, fps: f64) -> PumpFrameAction {
    let delta_frames =
        (sanitize_sec(frame_pts_sec) - sanitize_sec(playhead_sec)) * effective_fps(fps);
    if delta_frames > PUMP_FRAME_AHEAD_HOLD_FRAMES {
        PumpFrameAction::Hold
    } else if delta_frames < -PUMP_FRAME_BEHIND_DROP_FRAMES {
        PumpFrameAction::Drop
    } else {
        PumpFrameAction::Upload
    }
}

/// Trailing wall-clock window over which applied pumped frames are
/// rated for the throughput status (T1403): samples at least this old
/// (age `>=` the window) no longer count, so a stalled pump's rate
/// decays to `0.0` within one window instead of lingering.
pub const PUMP_FPS_WINDOW: Duration = Duration::from_secs(2);

/// How fresh the latest applied pumped frame must be for the pump to
/// count as active (T1403): age `<` this bound (the same 2s as
/// [`PUMP_FPS_WINDOW`]).
pub const PUMP_FRAME_FRESH: Duration = Duration::from_secs(2);

/// Minimum wall-clock interval between retaining pumped frames' RGBA
/// for [`PreviewPane::frame_rgba`] (T1653): a pumped frame is retained
/// only when at least this long has elapsed since the last pumped
/// retain, so continuous playback clones a (potentially 4K, ~33MB)
/// buffer at most ~4 times a second instead of once per applied
/// frame. Grab-path stills are retained unconditionally (they arrive
/// one grab at a time, while paused/stepping — exactly when scopes
/// are read). The retained pumped frame therefore lags the texture
/// by at most this interval while playing, and is exact once paused
/// on a grab still.
pub const FRAME_RGBA_PUMP_RETAIN_INTERVAL: Duration = Duration::from_millis(250);

/// Whether an applied pumped frame should now be retained as the
/// [`PreviewPane::frame_rgba`] buffer (T1653): yes when nothing has
/// been retained from the pump yet (`last_retain == None` — first
/// frame of a pump stream, after a pause/restart reset the stamp) or
/// when at least [`FRAME_RGBA_PUMP_RETAIN_INTERVAL`] has elapsed
/// since `last_retain` (boundary inclusive). A `last_retain` in the
/// future relative to `now` never retains. Pure; `now` is injected
/// so tests can drive exact tables without sleeping.
pub(crate) fn should_retain_pumped_frame(last_retain: Option<Instant>, now: Instant) -> bool {
    match last_retain {
        None => true,
        Some(last) => last <= now && now.duration_since(last) >= FRAME_RGBA_PUMP_RETAIN_INTERVAL,
    }
}

/// Frames-per-second estimate from applied-frame wall-clock stamps
/// (T1403). Pure; `now` is injected so tests can drive exact tables
/// without sleeping, and the stamps need not be sorted.
///
/// Only stamps in the trailing [`PUMP_FPS_WINDOW`] before `now`
/// (age `<` the window, and not in the future) count. With fewer than
/// two such stamps — or a zero span between the earliest and latest —
/// the rate is undefined and `0.0` is returned (never a division by
/// zero). Otherwise the estimate is `(count - 1) / span`, i.e. one
/// counted interval per stamp after the first, over the span between
/// the earliest and latest in-window stamps: 25 stamps one 1/24s
/// interval apart rate exactly 24 fps, and a long-stale burst ages
/// out whole instead of diluting the fresh rate.
pub fn fps_from_samples(timestamps: &[Instant], now: Instant) -> f64 {
    let mut count = 0usize;
    let mut first: Option<Instant> = None;
    let mut last: Option<Instant> = None;
    for &t in timestamps {
        // Future stamps are ignored; the age check then only runs
        // with `t <= now`, so `duration_since` cannot panic.
        if t > now || now.duration_since(t) >= PUMP_FPS_WINDOW {
            continue;
        }
        count += 1;
        first = Some(first.map_or(t, |f| f.min(t)));
        last = Some(last.map_or(t, |l| l.max(t)));
    }
    let (Some(first), Some(last)) = (first, last) else {
        return 0.0;
    };
    if count < 2 {
        return 0.0;
    }
    let span_sec = last.duration_since(first).as_secs_f64();
    if span_sec <= 0.0 || !span_sec.is_finite() {
        return 0.0;
    }
    (count - 1) as f64 / span_sec
}

/// Whether a pump counts as *active* for status display (T1403): a
/// pump is present *and* its latest applied frame is fresh — at most
/// `now`, with age `<` [`PUMP_FRAME_FRESH`] (2s). Future-only stamps
/// never count as fresh. Pure; [`PreviewPane::pump_is_active`] passes
/// the pane's pump presence, applied-frame stamps, and `Instant::now()`.
pub(crate) fn pump_active_from_samples(
    pump_present: bool,
    timestamps: &[Instant],
    now: Instant,
) -> bool {
    if !pump_present {
        return false;
    }
    let latest = timestamps.iter().copied().filter(|t| *t <= now).max();
    latest.is_some_and(|last| now.duration_since(last) < PUMP_FRAME_FRESH)
}

/// Exact status text for the pump throughput readout (T1403):
/// `Pump N.N fps` (one decimal) while the pump is
/// [`active`](pump_active_from_samples), otherwise exactly `Grab`
/// (the pane is showing one-frame grabs / a kept still, not a live
/// pump — including when paused, when no pump runs). A non-finite or
/// negative `fps` while active renders as `0.0`. Pure.
pub(crate) fn pump_status_text_for(active: bool, fps: f64) -> String {
    if !active {
        return "Grab".to_string();
    }
    let fps = if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        0.0
    };
    format!("Pump {fps:.1} fps")
}

/// [`FramePumpConfig`] for pumping `source` from `playhead_sec` at
/// `fps` (the caller passes the transport frame rate): source path as
/// probed, dimensions capped to the pump's per-side cap
/// ([`crate::playback::MAX_DIMENSION`]; the pump sanitises `0` up to
/// `1` internally, and callers gate on non-zero dims before starting),
/// frame rate through [`effective_fps`] (absurd rates fall back to
/// 30), and a sanitised (finite, non-negative) start. Pure.
///
/// This is the plain (no-effects) builder, preserved with its original
/// signature for existing callers: it delegates to
/// [`pump_config_for_with_effects`] with an empty effects slice, so it
/// always yields `vf_chain: None` (the baseline decode argv).
pub fn pump_config_for(source: &PreviewSource, playhead_sec: f64, fps: f64) -> FramePumpConfig {
    pump_config_for_with_effects(source, playhead_sec, fps, &[])
}

/// Like [`pump_config_for`], but threading the effects chain from
/// [`crate::effects::ffmpeg_filter_chain`] into the pump config
/// (T1301, on top of T1222's `FramePumpConfig::vf_chain`): when the
/// chain is `Some`, the plain config is passed through
/// [`FramePumpConfig::with_vf_chain`] so `build_decode_args` appends
/// it after the `scale=...` segment in the single `-vf` element —
/// exactly the composition the grabbed-still path uses — and pumped
/// frames are effected like grabbed stills. An empty slice, or one
/// whose states are all disabled/neutral (`None` chain), returns the
/// plain [`pump_config_for`] config unchanged (`vf_chain: None`).
/// Pure. Note the `Some` path goes through `with_vf_chain`'s
/// sanitised copy, so its other fields are playback-sanitised (e.g.
/// an `fps` above the pump's 240 cap falls back to 30 there, while the
/// plain path keeps [`effective_fps`]'s wider band — the pump
/// sanitises again at start either way; see
/// [`pump_config_needs_restart`]).
pub fn pump_config_for_with_effects(
    source: &PreviewSource,
    playhead_sec: f64,
    fps: f64,
    effects: &[crate::effects::EffectState],
) -> FramePumpConfig {
    pump_config_for_with_crop_and_effects(source, playhead_sec, fps, None, effects)
}

/// Like [`pump_config_for_with_effects`], but also consuming the
/// pane's crop (T2564) so pumped frames are cropped exactly like
/// grabbed stills: the config dims become the *cropped* dims (see
/// [`cropped_grab_dims`] over the capped source dims) and the
/// `vf_chain` carries `<crop_filter>,scale=<cropped W>:<cropped H>`
/// ahead of any effects chain. `crate::playback::build_decode_args`
/// appends that chain after its own leading `scale=Wc:Hc`, giving
/// `-vf scale=Wc:Hc,crop=iw*...:...,scale=Wc:Hc[,<effects>]` in the
/// single `-vf` element: the leading scale lands the decoded frame
/// at the cropped size (where the `iw`/`ih` crop fractions mean the
/// same fractions of the source), the crop cuts the visible region,
/// and the second scale restores exactly `Wc`x`Hc` decoded bytes —
/// preceded by the effects chain position (after the final scale,
/// mirroring the grab path's `crop,scale,<chain>` composition), so
/// pumped and grabbed frames agree pixel-region for pixel-region.
///
/// `None`/identity crops (and collapse fallbacks, see
/// [`cropped_grab_dims`]) yield exactly the
/// [`pump_config_for_with_effects`] config — dims and `vf_chain`
/// included — so this builder is a strict extension. Pure; the
/// `Some`-chain path goes through `with_vf_chain`'s sanitised copy
/// exactly as documented on [`pump_config_for_with_effects`].
pub fn pump_config_for_with_crop_and_effects(
    source: &PreviewSource,
    playhead_sec: f64,
    fps: f64,
    crop: Option<&CropRect>,
    effects: &[crate::effects::EffectState],
) -> FramePumpConfig {
    pump_config_for_with_crop_chroma_and_effects(source, playhead_sec, fps, crop, None, effects)
}

/// Like [`pump_config_for_with_crop_and_effects`], but also
/// consuming the pane's chroma key (T2617) so pumped frames are
/// keyed exactly like grabbed stills: the `vf_chain` carries
/// `[<crop_filter>,]<chroma segment>,scale=<W>:<H>` ahead of any
/// effects chain (grab/export order crop→chroma→scale; playback's
/// leading `scale=W:H` still lands first, so the single `-vf`
/// element is `scale=W:H,[crop=...,]colorkey=...[,despill=...],scale=W:H[,<effects>]`).
/// `None`/disabled/malformed `chroma` yields exactly the
/// [`pump_config_for_with_crop_and_effects`] config. Pure.
pub fn pump_config_for_with_crop_chroma_and_effects(
    source: &PreviewSource,
    playhead_sec: f64,
    fps: f64,
    crop: Option<&CropRect>,
    chroma: Option<&crate::model::ChromaKeySettings>,
    effects: &[crate::effects::EffectState],
) -> FramePumpConfig {
    let src_w = source.width.min(PUMP_MAX_DIMENSION);
    let src_h = source.height.min(PUMP_MAX_DIMENSION);
    let (eff_crop, width, height) = cropped_grab_dims(crop, src_w, src_h);
    let plain = FramePumpConfig {
        source: source.path.clone(),
        width,
        height,
        fps: effective_fps(fps),
        start_sec: sanitize_sec(playhead_sec),
        loop_mode: crate::playback::PumpLoopMode::Off,
        vf_chain: None,
    };
    let mut pre_scale: Vec<String> = Vec::new();
    if let Some(filter) = eff_crop
        .as_ref()
        .and_then(|c| crop_filter_string(Some(c)))
    {
        pre_scale.push(filter);
    }
    if let Some(segment) = chroma.and_then(chroma_filter_segment) {
        pre_scale.push(segment);
    }
    let crop_chain = if pre_scale.is_empty() {
        None
    } else {
        Some(format!("{},scale={width}:{height}", pre_scale.join(",")))
    };
    let chain = match (crop_chain, crate::effects::ffmpeg_filter_chain(effects)) {
        (Some(crop_chain), Some(effects_chain)) => Some(format!("{crop_chain},{effects_chain}")),
        (Some(crop_chain), None) => Some(crop_chain),
        (None, effects_chain) => effects_chain,
    };
    match chain {
        Some(chain) => plain.with_vf_chain(chain),
        None => plain,
    }
}

/// Whether a running pump must be restarted (stopped and started
/// fresh) because the *wanted* config `want` no longer matches the
/// *running* config `cur` (T1301). Compares, on sanitised copies of
/// both (so a raw want built by [`pump_config_for`] — e.g. an `fps`
/// in the pane's wider band, or a blank `vf_chain` — compares equal
/// to the pump's stored sanitised config instead of restarting every
/// frame): source path, width, height, fps, loop mode, and the
/// effects fingerprint
/// ([`FramePumpConfig::vf_chain_fingerprint`]). Any difference —
/// notably a fingerprint change after [`PreviewPane::set_effects`] —
/// needs a restart; identical configs (including equal fingerprints)
/// do not.
///
/// `start_sec` is deliberately *excluded*: the wanted config is built
/// at the current playhead on every sync, so it differs from the
/// running pump's start on essentially every tick. Start-position
/// (seek/step) restarts remain the separate job of the existing
/// seek-based [`pump_needs_restart`]; `sync_pump` combines both. Pure.
///
/// Named distinctly from that existing pub seek helper
/// ([`pump_needs_restart`]) — Rust has no overloading, and its
/// signature is preserved for existing callers.
pub(crate) fn pump_config_needs_restart(want: &FramePumpConfig, cur: &FramePumpConfig) -> bool {
    let want = want.sanitized();
    let cur = cur.sanitized();
    want.source != cur.source
        || want.width != cur.width
        || want.height != cur.height
        || want.fps != cur.fps
        || want.loop_mode != cur.loop_mode
        || want.vf_chain_fingerprint() != cur.vf_chain_fingerprint()
}

/// Whether the transport bar in [`PreviewPane::ui`] changed the
/// pump-relevant transport state between the frame's `tick` pump
/// synchronisation and the end of the pane (T2268, perf audit #3):
/// the pane-owned `playing` flag flipped (Play/Pause button) or the
/// sanitised playhead moved (Step −/+, seek slider). Snapshots are
/// taken immediately after `tick` and compared after the bar;
/// playheads are sanitised first, so NaN/negative spellings of the
/// same position compare equal. When this is `false` the post-bar
/// `sync_pump` would only rebuild the identical wanted config
/// (source/path/dims/fps/effects cannot change during `ui` — the
/// app sets them before calling it, and the bar touches only
/// `transport` plus the grab trackers) and re-poll the pump against
/// the same playhead, so `ui` skips it; when `true` the post-bar
/// sync runs exactly as before. Pure.
fn pump_sync_needed_after_transport_bar(
    before_playing: bool,
    before_playhead_sec: f64,
    after_playing: bool,
    after_playhead_sec: f64,
) -> bool {
    before_playing != after_playing
        || sanitize_sec(before_playhead_sec) != sanitize_sec(after_playhead_sec)
}

/// Delay (in playhead seconds) before a failed/dead pump is retried at
/// a later playhead, so a missing ffmpeg/file cannot spawn a pump
/// attempt every single frame; a seek or a pause/play cycle re-arms it
/// immediately.
const PUMP_RETRY_SEC: f64 = 1.0;

/// Delta between successive egui input-clock samples (`InputState.time`
/// values, in seconds). The first sample, a backwards jump, and
/// non-finite inputs all yield `0.0` rather than a negative/huge step, so
/// playback never jumps on a clock hiccup. Callers re-anchor to the
/// latest finite sample every frame.
fn input_time_dt(prev: Option<f64>, now_sec: f64) -> f64 {
    match prev {
        Some(prev) if prev.is_finite() && now_sec.is_finite() && now_sec >= prev => {
            now_sec - prev
        }
        _ => 0.0,
    }
}

// ---------------------------------------------------------------------------
// Corner pin (MIGRATION 3.3.3 partial: transform/crop core geometry)
// ---------------------------------------------------------------------------

/// Corner-pin quad for a perspective (homography) warp of the preview
/// frame: four points in TL, TR, BR, BL order, normalized to the frame
/// (`0.0..=1.0` by convention; the follow-up overlay UI clamps handles
/// into that range). Pure data only — no handles UI lives here yet.
///
/// Stored as plain `(f32, f32)` tuples so the model stays egui-free and
/// serializable; [`quad_from_corners`] converts a valid pin to an egui
/// `[Pos2; 4]` for painting. Because the fields are public (pins may be
/// built straight from project data), every consumer re-validates via
/// [`is_convex_quad`] / [`quad_from_corners`]: non-finite coordinates,
/// duplicate or collinear points, and concave/bow-tie quads are invalid
/// pins. Finite points outside `0.0..=1.0` are *not* rejected by these
/// geometry helpers (a handle dragged slightly off-frame still warps
/// sanely); range clamping is the overlay UI's job.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CornerPin {
    /// TL, TR, BR, BL corners, normalized to the frame.
    pub points: [(f32, f32); 4],
}

impl CornerPin {
    /// Full-frame pin: the unit square, i.e. no warp.
    pub const IDENTITY: Self = Self {
        points: [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)],
    };

    /// A pin from raw points, or `None` unless they form a finite,
    /// strictly convex quad (see [`is_convex_quad`]).
    pub fn new(points: [(f32, f32); 4]) -> Option<Self> {
        quad_from_corners(points)?;
        Some(Self { points })
    }

    /// egui quad for painting the handles/outline, or `None` when this
    /// pin is invalid (see [`quad_from_corners`]).
    pub fn quad(&self) -> Option<[Pos2; 4]> {
        quad_from_corners(self.points)
    }

    /// Whether the points form a finite, strictly convex quad.
    pub fn is_convex(&self) -> bool {
        is_convex_quad(self.points)
    }

    /// Homography from the unit square onto this pin (see
    /// [`perspective_matrix`]), or `None` when invalid/singular.
    pub fn perspective_matrix(&self) -> Option<[f64; 8]> {
        perspective_matrix(self.points)
    }

    /// Whether `p` (normalized like the points) lies inside this pin,
    /// boundary included (see [`quad_contains_point`]).
    pub fn contains_point(&self, p: (f32, f32)) -> bool {
        quad_contains_point(self.points, p)
    }
}

impl Default for CornerPin {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// Cross-product magnitude at/below which a corner counts as collinear
/// (hence degenerate) rather than convex. Coordinates are normalized
/// to ~`1.0`, so genuine pin crosses are many orders larger.
const QUAD_CONVEX_EPS: f64 = 1e-12;
/// Pivot magnitude at/below which `solve_8x8` calls its matrix singular.
const SOLVE_8X8_PIVOT_EPS: f64 = 1e-12;
/// Homogeneous `w` magnitude at/below which a mapped point is treated
/// as at infinity by [`map_point_checked`].
const PERSPECTIVE_W_EPS: f64 = 1e-12;

fn corners_finite(corners: [(f32, f32); 4]) -> bool {
    corners.iter().all(|&(x, y)| x.is_finite() && y.is_finite())
}

/// Whether `corners` (TL, TR, BR, BL) form a finite, strictly convex
/// quad: every turn's cross product `(b-a) x (c-b)` (computed in `f64`
/// from the exact `f32` inputs) is nonzero and all four share one sign.
/// Either winding passes. Non-finite coordinates, zero-area turns
/// (duplicate/collinear points), concave quads, and bow-ties fail.
pub fn is_convex_quad(corners: [(f32, f32); 4]) -> bool {
    if !corners_finite(corners) {
        return false;
    }
    let turns = [
        (corners[3], corners[0], corners[1]),
        (corners[0], corners[1], corners[2]),
        (corners[1], corners[2], corners[3]),
        (corners[2], corners[3], corners[0]),
    ];
    let mut positive = false;
    let mut negative = false;
    for (a, b, c) in turns {
        let cross = (b.0 as f64 - a.0 as f64) * (c.1 as f64 - b.1 as f64)
            - (b.1 as f64 - a.1 as f64) * (c.0 as f64 - b.0 as f64);
        if cross.abs() <= QUAD_CONVEX_EPS {
            return false;
        }
        if cross > 0.0 {
            positive = true;
        } else {
            negative = true;
        }
        if positive && negative {
            return false;
        }
    }
    true
}

/// Validated egui quad for `corners` (TL, TR, BR, BL): `Some` only for a
/// finite, strictly convex quad (see [`is_convex_quad`]), otherwise
/// `None`.
pub fn quad_from_corners(corners: [(f32, f32); 4]) -> Option<[Pos2; 4]> {
    if !is_convex_quad(corners) {
        return None;
    }
    Some(corners.map(|(x, y)| Pos2::new(x, y)))
}

/// Solve the `8x8` linear system `coeffs * x == rhs` by Gauss-Jordan
/// elimination with partial pivoting. `None` when any input is
/// non-finite or a pivot column's best candidate is at/below
/// [`SOLVE_8X8_PIVOT_EPS`] (singular). Pure; exists solely for
/// [`perspective_matrix`]'s eight-unknown homography solve.
fn solve_8x8(coeffs: &[[f64; 8]; 8], rhs: &[f64; 8]) -> Option<[f64; 8]> {
    let mut a = [[0.0_f64; 9]; 8];
    for (a_row, coeff_row) in a.iter_mut().zip(coeffs.iter()) {
        for (a_value, coeff) in a_row.iter_mut().zip(coeff_row.iter()) {
            if !coeff.is_finite() {
                return None;
            }
            *a_value = *coeff;
        }
    }
    for (a_row, value) in a.iter_mut().zip(rhs.iter()) {
        if !value.is_finite() {
            return None;
        }
        a_row[8] = *value;
    }
    for col in 0..8 {
        let mut pivot = col;
        let mut best = a[col][col].abs();
        for (row, values) in a.iter().enumerate().skip(col + 1) {
            let candidate = values[col].abs();
            if candidate > best {
                best = candidate;
                pivot = row;
            }
        }
        if best <= SOLVE_8X8_PIVOT_EPS {
            return None;
        }
        if pivot != col {
            a.swap(pivot, col);
        }
        let divisor = a[col][col];
        for value in &mut a[col] {
            *value /= divisor;
        }
        let pivot_row = a[col];
        for (row, values) in a.iter_mut().enumerate() {
            if row == col {
                continue;
            }
            let factor = values[col];
            if factor != 0.0 {
                for (target, pivot_value) in values.iter_mut().zip(pivot_row.iter()) {
                    *target -= factor * pivot_value;
                }
            }
        }
    }
    let mut x = [0.0_f64; 8];
    for (solution, row) in x.iter_mut().zip(a.iter()) {
        if !row[8].is_finite() {
            return None;
        }
        *solution = row[8];
    }
    Some(x)
}

/// Homography taking the unit square `(0,0), (1,0), (1,1), (0,1)`
/// (TL, TR, BR, BL) onto `corners`, as `[a, b, c, d, e, f, g, h]` with
/// `X = (a*x + b*y + c) / (g*x + h*y + 1)` and
/// `Y = (d*x + e*y + f) / (g*x + h*y + 1)`. The eight coefficients come
/// from the eight rearranged corner equations, solved by `solve_8x8`.
/// Pure.
///
/// `None` unless `corners` is a finite, strictly convex quad (see
/// [`is_convex_quad`]), the system is nonsingular, and every source
/// corner round-trips onto its destination corner. The convexity gate
/// matters beyond tidiness: three collinear destination corners can
/// satisfy the linear system with `w == 0` at the fourth source corner
/// (a singular "homography"), which only the gate / round-trip rejects.
pub fn perspective_matrix(corners: [(f32, f32); 4]) -> Option<[f64; 8]> {
    if !is_convex_quad(corners) {
        return None;
    }
    const SOURCE: [(f32, f32); 4] = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
    let mut coeffs = [[0.0_f64; 8]; 8];
    let mut rhs = [0.0_f64; 8];
    for (i, (&(x, y), &(u, v))) in SOURCE.iter().zip(corners.iter()).enumerate() {
        let (x, y) = (x as f64, y as f64);
        let (u, v) = (u as f64, v as f64);
        coeffs[2 * i] = [x, y, 1.0, 0.0, 0.0, 0.0, -x * u, -y * u];
        rhs[2 * i] = u;
        coeffs[2 * i + 1] = [0.0, 0.0, 0.0, x, y, 1.0, -x * v, -y * v];
        rhs[2 * i + 1] = v;
    }
    let m = solve_8x8(&coeffs, &rhs)?;
    let scale = corners
        .iter()
        .flat_map(|&(x, y)| [(x as f64).abs(), (y as f64).abs()])
        .fold(1.0_f64, f64::max);
    let tol = 1e-6 * scale;
    for (&source, &dest) in SOURCE.iter().zip(corners.iter()) {
        let (mx, my) = map_point_checked(&m, source)?;
        if (mx as f64 - dest.0 as f64).abs() > tol
            || (my as f64 - dest.1 as f64).abs() > tol
        {
            return None;
        }
    }
    Some(m)
}

/// Map `p` through the homography `m` (see [`perspective_matrix`]),
/// with projective divide in `f64`. `None` when `m` or `p` is
/// non-finite, when `w = g*x + h*y + 1` is non-finite or at/below
/// [`PERSPECTIVE_W_EPS`] in magnitude (point at infinity), or when the
/// result is not a finite `f32`.
pub fn map_point_checked(m: &[f64; 8], p: (f32, f32)) -> Option<(f32, f32)> {
    if !p.0.is_finite()
        || !p.1.is_finite()
        || m.iter().any(|value| !value.is_finite())
    {
        return None;
    }
    let (x, y) = (p.0 as f64, p.1 as f64);
    let w = m[6] * x + m[7] * y + 1.0;
    if !w.is_finite() || w.abs() <= PERSPECTIVE_W_EPS {
        return None;
    }
    let u = (m[0] * x + m[1] * y + m[2]) / w;
    let v = (m[3] * x + m[4] * y + m[5]) / w;
    if !u.is_finite() || !v.is_finite() {
        return None;
    }
    let (u, v) = (u as f32, v as f32);
    if !u.is_finite() || !v.is_finite() {
        return None;
    }
    Some((u, v))
}

/// Infallible convenience wrapper over [`map_point_checked`]: the mapped
/// point, or `(NaN, NaN)` exactly where the checked form returns `None`.
/// Prefer the checked form in new code.
pub fn map_point(m: &[f64; 8], p: (f32, f32)) -> (f32, f32) {
    map_point_checked(m, p).unwrap_or((f32::NAN, f32::NAN))
}

fn point_on_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> bool {
    let cross = (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
    if cross.abs() > 1e-9 {
        return false;
    }
    p.0 >= a.0.min(b.0) - 1e-9
        && p.0 <= a.0.max(b.0) + 1e-9
        && p.1 >= a.1.min(b.1) - 1e-9
        && p.1 <= a.1.max(b.1) + 1e-9
}

/// Whether `p` lies inside the convex quad `corners` (TL, TR, BR, BL),
/// boundary included. Even-odd ray casting along `+x`, preceded by an
/// explicit on-edge check (ray casting alone is ambiguous for points
/// exactly on corners/edges). Non-finite inputs and invalid
/// (non-convex) quads are `false`. Pure.
pub fn quad_contains_point(corners: [(f32, f32); 4], p: (f32, f32)) -> bool {
    if !p.0.is_finite() || !p.1.is_finite() || !is_convex_quad(corners) {
        return false;
    }
    let point = (p.0 as f64, p.1 as f64);
    let pts = corners.map(|(x, y)| (x as f64, y as f64));
    let edges = [(pts[0], pts[1]), (pts[1], pts[2]), (pts[2], pts[3]), (pts[3], pts[0])];
    if edges
        .iter()
        .any(|&(a, b)| point_on_segment(point, a, b))
    {
        return true;
    }
    let mut inside = false;
    for &(a, b) in &edges {
        if (a.1 > point.1) != (b.1 > point.1) {
            let x_cross = a.0 + (point.1 - a.1) * (b.0 - a.0) / (b.1 - a.1);
            if x_cross > point.0 {
                inside = !inside;
            }
        }
    }
    inside
}

// ---------------------------------------------------------------------------
// Blocking frame grab (runs on the worker thread)
// ---------------------------------------------------------------------------

/// Last ~1600 chars of ffmpeg stderr, whitespace-collapsed for one-line
/// errors (mirrors `media_ops::stderr_tail`).
fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let mut start = text.len().saturating_sub(1600);
    // `start` is a byte index: advance past any multi-byte char it lands
    // inside. (The previous `get(start..).unwrap_or(text)` fallback
    // silently returned the *entire* stderr in that case.)
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    let tail = &text[start..];
    tail.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Upper bound for one blocking ffmpeg frame grab. A hung ffmpeg must
/// not wedge the pane's one-grab-in-flight slot forever.
const FFMPEG_GRAB_TIMEOUT: Duration = Duration::from_secs(10);
/// Poll interval when waiting on the ffmpeg child (see
/// `grab_frame_rgba_with_crop_timed`).
const FFMPEG_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Run ffmpeg at `ffmpeg` and read one raw RGBA frame for `path` at
/// `time_sec`, at `width`x`height`. Blocking: call on a worker thread.
/// Returns exactly `width * height * 4` bytes (extra stdout truncated).
pub fn grab_frame_rgba_with(
    ffmpeg: &Path,
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, String> {
    grab_frame_rgba_with_crop(ffmpeg, path, time_sec, width, height, None)
}

/// Like [`grab_frame_rgba_with`], but applying `crop` (see
/// [`crop_filter_string`]) to the decoded frame before it is scaled to
/// `width`x`height`. Blocking: call on a worker thread.
pub fn grab_frame_rgba_with_crop(
    ffmpeg: &Path,
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
    crop: Option<&CropRect>,
) -> Result<Vec<u8>, String> {
    grab_frame_rgba_with_crop_timed(
        ffmpeg,
        path,
        time_sec,
        width,
        height,
        crop,
        None,
        FFMPEG_GRAB_TIMEOUT,
        None,
    )
}

/// Like [`grab_frame_rgba_with`], but applying `effects` to the frame:
/// the chain from [`crate::effects::ffmpeg_filter_chain`] is appended
/// after the `scale=...` segment inside the single `-vf` argument
/// (`scale=W:H,<chain>`; see `build_frame_args_with_effects_os`),
/// mirroring export's T762 composition. Empty, disabled-only, or
/// fully-neutral `effects` yield exactly the plain grab's argv.
/// Blocking: call on a worker thread.
///
/// Zero or oversized dimensions (see [`grab_frame_too_large`]) are
/// rejected before any ffmpeg spawn (T970), via the internal timed
/// grab this delegates to.
///
/// [`PreviewPane`] reaches this same timed implementation for its
/// grabbed stills when its `effects` yield a chain (see `spawn_grab`
/// there), so an app holding a [`crate::effects::EffectState`] only
/// needs to mirror it into the pane via
/// [`PreviewPane::set_effects`] for stills to show it before export.
/// The continuous decode pump applies the same chain too (T1301, on
/// top of T1222's `FramePumpConfig::vf_chain`): the pane starts it
/// via [`pump_config_for_with_effects`], whose `with_vf_chain` config
/// makes the pump append the chain after its `scale=...` segment.
///
/// [`crate::effects::EffectState`]: crate::effects::EffectState
pub fn grab_frame_rgba_with_effects(
    program: &Path,
    source: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
    effects: &[crate::effects::EffectState],
) -> Result<Vec<u8>, String> {
    grab_frame_rgba_with_effects_timed(
        program,
        source,
        time_sec,
        width,
        height,
        None,
        None,
        effects,
        FFMPEG_GRAB_TIMEOUT,
        None,
    )
}

/// [`grab_frame_rgba_with_crop`] with an explicit timeout and optional
/// cancellation flag. Zero or oversized dimensions (see
/// [`grab_frame_too_large`]) are rejected before argv is built or any
/// child is spawned (T970). The child is waited on with `try_wait` polling
/// (stdout/stderr drained concurrently by reader threads, so a frame
/// larger than the pipe buffer cannot deadlock); on timeout or when
/// `cancel` is set the child is killed and reaped and an `Err` is
/// returned promptly. Std-only: no new dependencies. Blocking: call on
/// a worker thread.
fn grab_frame_rgba_with_crop_timed(
    ffmpeg: &Path,
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
    crop: Option<&CropRect>,
    chroma: Option<&crate::model::ChromaKeySettings>,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    grab_frame_rgba_with_effects_timed(
        ffmpeg,
        path,
        time_sec,
        width,
        height,
        crop,
        chroma,
        &[],
        timeout,
        cancel,
    )
}

/// [`grab_frame_rgba_with_crop_timed`] plus an effects chain: when
/// [`crate::effects::ffmpeg_filter_chain`] yields a chain for
/// `effects`, argv is built by [`build_frame_args_with_effects_os`]
/// (chain appended after `scale=...` in the single `-vf` element);
/// an empty/disabled/neutral slice delegates to exactly the baseline
/// argv. The T970 dimension guard below runs before argv is built or
/// any child is spawned, whichever variant called in.
#[allow(clippy::too_many_arguments)]
fn grab_frame_rgba_with_effects_timed(
    ffmpeg: &Path,
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
    crop: Option<&CropRect>,
    chroma: Option<&crate::model::ChromaKeySettings>,
    effects: &[crate::effects::EffectState],
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    if let Some(flag) = cancel {
        if flag.load(Ordering::SeqCst) {
            return Err("frame grab cancelled".to_string());
        }
    }
    // T970: reject oversized grabs before building argv / spawning
    // ffmpeg, so a huge probed/composition size cannot make ffmpeg
    // allocate and stream an unbounded frame into `read_to_end` below.
    // (Checked first so overflowing huge dims report oversized; zero
    // dims are not "too large" and fall through to the invalid check.)
    if grab_frame_too_large(width, height) {
        return Err(grab_frame_oversized_error(width, height));
    }
    let expected = expected_rgba_bytes(width, height).ok_or_else(|| {
        format!("invalid frame size {width}x{height} (zero or overflowing dimensions)")
    })?;
    if !time_sec.is_finite() {
        return Err(format!("frame time must be finite, got {time_sec}"));
    }
    let args =
        build_frame_args_with_crop_chroma_effects_os(path, time_sec, width, height, crop, chroma, effects);
    let mut child = Command::new(ffmpeg)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!(
                "could not run ffmpeg at {}: {e} (set OPENREEL_FFMPEG)",
                ffmpeg.display()
            )
        })?;
    // Drain both pipes concurrently; otherwise a stdout frame bigger
    // than the pipe buffer would block ffmpeg while we wait for exit.
    let stdout_thread = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_thread = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(flag) = cancel {
            if flag.load(Ordering::SeqCst) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("frame grab cancelled".to_string());
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "ffmpeg timed out after {}s while grabbing a frame \
                         (killed the ffmpeg process)",
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(FFMPEG_POLL_INTERVAL);
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("waiting for ffmpeg failed: {e}"));
            }
        }
    };
    let stdout = stdout_thread
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_thread
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if !status.success() {
        let code = status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "killed by signal".to_string());
        let tail = stderr_tail(&stderr);
        return Err(if tail.is_empty() {
            format!("ffmpeg exited with code {code}")
        } else {
            format!("ffmpeg exited with code {code}: {tail}")
        });
    }
    if stdout.len() < expected {
        return Err(format!(
            "ffmpeg produced {} bytes of raw video, expected at least {expected} \
             for a {width}x{height} RGBA frame",
            stdout.len()
        ));
    }
    Ok(stdout[..expected].to_vec())
}

/// Blocking one-frame grab + decode to [`egui::ColorImage`], using
/// [`ffmpeg_path`]. Runs on the caller's thread (spawn it yourself, or use
/// [`PreviewPane`] which does).
pub fn grab_frame(
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
) -> Result<ColorImage, String> {
    grab_frame_with_crop(path, time_sec, width, height, None)
}

/// Like [`grab_frame`], but applying `crop` (see [`crop_filter_string`])
/// to the decoded frame before it is scaled to `width`x`height`.
pub fn grab_frame_with_crop(
    path: &Path,
    time_sec: f64,
    width: u32,
    height: u32,
    crop: Option<&CropRect>,
) -> Result<ColorImage, String> {
    let rgba = grab_frame_rgba_with_crop(&ffmpeg_path(), path, time_sec, width, height, crop)?;
    rgba_to_color_image(&rgba, width, height)
}

// ---------------------------------------------------------------------------
// Preview pane
// ---------------------------------------------------------------------------

struct FrameMessage {
    seq: u64,
    result: Result<ColorImage, String>,
    /// The grabbed frame's raw RGBA buffer (T1653), exactly
    /// `width * height * 4` bytes, carried alongside its
    /// [`ColorImage`] so `poll` can retain it for
    /// [`PreviewPane::frame_rgba`] (colour scopes) instead of
    /// dropping it after conversion. `Some` only on a successful
    /// grab + conversion; `None` on every error path.
    rgba: Option<Vec<u8>>,
}

/// Dedupe key for "the frame at the current playhead was already
/// requested": `(path, frame_index, width, height,
/// effects_fingerprint, crop_fingerprint, chroma_fingerprint,
/// masks_fingerprint, hsl_sectors_fingerprint,
/// warp_analysis_fingerprint)`.
/// Keying on the frame index (not rounded
/// milliseconds) keeps dedupe correct above 1000 fps, where two
/// distinct frames can share a millisecond; the effects fingerprint
/// (see [`effects_fingerprint_local`]) keeps a frame grabbed under one
/// effects chain from deduping a re-grab under a different one, and
/// the crop fingerprint (see [`crop_fingerprint_local`], T2564) does
/// the same across crops — a crop change re-grabs the cropped pixels
/// instead of deduping against the uncropped still. The chroma
/// fingerprint (see [`chroma_fingerprint_local`], T2617) does the
/// same across chroma keys, and the masks fingerprint (see
/// [`masks_fingerprint_local`], T2621) does the same across
/// visibility mattes — the matte is applied post-grab on CPU, so a
/// mask change must re-grab (paused) rather than dedupe against the
/// unmatted still. The HSL-sectors fingerprint (see
/// [`hsl_sectors_fingerprint_local`], T2725) does the same across
/// sector grades — the sectors are also applied post-grab on CPU,
/// so a sector change must re-grab (paused) rather than dedupe
/// against the ungraded still. The warp-analysis fingerprint (see
/// [`warp_analysis_fingerprint_local`], T2752) does the same across
/// warp analyses — the warp is applied post-grab on CPU, so an
/// analysis change must re-grab (paused) rather than dedupe against
/// the unwarped still.
type RequestKey = (PathBuf, i64, u32, u32, u64, u64, u64, u64, u64, u64);

/// Local fingerprint of the visible effects chain for `effects`
/// (T1223): FNV-1a (64-bit) over the bytes of
/// [`crate::effects::ffmpeg_filter_chain`]'s string, or `0` when there
/// is no chain (`None` — empty, all-disabled, or all-neutral effects).
/// Deliberately local to this module (no dependency on any shared
/// helper): parameter changes that alter the chain string change the
/// fingerprint, while raw states that render identically (e.g. a
/// disabled state vs no state) share fingerprint `0`. Pure.
pub(crate) fn effects_fingerprint_local(effects: &[crate::effects::EffectState]) -> u64 {
    let Some(chain) = crate::effects::ffmpeg_filter_chain(effects) else {
        return 0;
    };
    fingerprint_filter_chain(&chain)
}

/// FNV-1a 64-bit fingerprint of one ffmpeg filter-chain string (the
/// shared core of [`effects_fingerprint_local`] and
/// [`crop_fingerprint_local`]): offset basis `14695981039346656037`,
/// prime `1099511628211`. Pure.
fn fingerprint_filter_chain(chain: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in chain.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Local fingerprint of the effective grab crop (T2564): FNV-1a over
/// the bytes of [`crop_filter_string`]'s `crop=...` expression, or
/// `0` when the crop yields no filter (`None`, identity, or invalid
/// after sanitising) — exactly the cases that grab the full frame.
/// Deliberately local like [`effects_fingerprint_local`]: two crops
/// that sanitize to the same filter string (e.g. an out-of-band edge
/// vs its clamped spelling) share a fingerprint, and a crop change
/// that alters the filter string always changes it. Pure.
pub(crate) fn crop_fingerprint_local(crop: Option<&CropRect>) -> u64 {
    match crop_filter_string(crop) {
        Some(chain) => fingerprint_filter_chain(&chain),
        None => 0,
    }
}

/// Local fingerprint of the effective chroma key (T2617): FNV-1a
/// over the bytes of [`chroma_filter_segment`]'s segment, or `0`
/// when the key yields no segment (`None`, disabled, or malformed)
/// — exactly the cases that grab unkeyed pixels. Deliberately local
/// like [`crop_fingerprint_local`]: two settings that render
/// identically (clamped spellings, differing `extra`) share a
/// fingerprint, and a change that alters the segment always changes
/// it. Pure.
pub(crate) fn chroma_fingerprint_local(chroma: Option<&crate::model::ChromaKeySettings>) -> u64 {
    match chroma.and_then(chroma_filter_segment) {
        Some(chain) => fingerprint_filter_chain(&chain),
        None => 0,
    }
}

/// The effects fingerprint a pumped frame may honestly be stamped
/// with (T1301; expected-fingerprint form T2564): `Some(effects_fp)`
/// only when the running pump's own vf fingerprint
/// ([`FramePumpConfig::vf_chain_fingerprint`] of the config the pump
/// was started with) equals `expected_vf_fingerprint` — the
/// fingerprint of the *full* wanted pump chain for the pane's
/// current crop+effects+dims (see
/// [`pump_config_for_with_crop_and_effects`], built by the caller).
/// With no crop the wanted chain is exactly the effects chain, so
/// the expected fingerprint is [`effects_fingerprint_local`] (or `0`
/// for no chain) and this reduces to the T1301 check: an uneffected
/// pump with uneffected pane effects honestly stamps `Some(0)`. With
/// a crop the wanted chain additionally carries the
/// `<crop>,scale=...` segment, so a pump started uncropped (or under
/// a stale crop) no longer matches. On any mismatch — effects or
/// crop changed underneath a running pump, or the kept texture
/// across a pause predates the change — returns `None`: the pumped
/// texture is *not* a frame under the current crop+effects and must
/// not be stamped as one, or the grab dedupe would suppress the
/// re-grab it still needs. Pure.
pub(crate) fn honest_pumped_effects_fingerprint(
    pump_vf_fingerprint: u64,
    expected_vf_fingerprint: u64,
    effects: &[crate::effects::EffectState],
) -> Option<u64> {
    (pump_vf_fingerprint == expected_vf_fingerprint)
        .then(|| effects_fingerprint_local(effects))
}

fn request_key(
    source: &PreviewSource,
    playhead_sec: f64,
    fps: f64,
    effects_fingerprint: u64,
    crop_fingerprint: u64,
    chroma_fingerprint: u64,
    masks_fingerprint: u64,
    hsl_sectors_fingerprint: u64,
    warp_analysis_fingerprint: u64,
) -> RequestKey {
    (
        source.path.clone(),
        frame_index(playhead_sec, fps),
        source.width,
        source.height,
        effects_fingerprint,
        crop_fingerprint,
        chroma_fingerprint,
        masks_fingerprint,
        hsl_sectors_fingerprint,
        warp_analysis_fingerprint,
    )
}

/// Rejection reason for a decoded frame that egui would refuse (its
/// `load_texture`/`debug_assert`s on `max_texture_side`), or `None` when
/// the frame fits. Pure; `max_side == 0` rejects everything.
fn oversized_frame_error(width: usize, height: usize, max_side: usize) -> Option<String> {
    if max_side == 0 || width > max_side || height > max_side {
        Some(format!(
            "frame {width}x{height} exceeds the maximum texture size ({max_side}px per side)"
        ))
    } else {
        None
    }
}

/// Rejection reason for a grab exceeding [`MAX_GRAB_DIMENSION`] or
/// [`MAX_GRAB_BYTES`] (T970), used pre-spawn by both the pane request
/// path and the blocking grab worker. Reuses [`oversized_frame_error`]
/// for the per-side cap (same message style as the poll-time texture
/// check); a frame over the byte cap reports that cap instead.
fn grab_frame_oversized_error(width: u32, height: u32) -> String {
    if let Some(bytes) = (width as u64)
        .checked_mul(height as u64)
        .and_then(|pixels| pixels.checked_mul(4))
    {
        if bytes > MAX_GRAB_BYTES {
            return format!(
                "frame {width}x{height} ({bytes} bytes) exceeds the maximum grab size \
                 ({MAX_GRAB_BYTES} bytes)"
            );
        }
    }
    if let Some(err) =
        oversized_frame_error(width as usize, height as usize, MAX_GRAB_DIMENSION as usize)
    {
        return err;
    }
    format!("frame {width}x{height} exceeds the maximum grab size ({MAX_GRAB_BYTES} bytes)")
}

/// Stateful preview pane: current frame texture, transport, and the
/// worker-thread/channel plumbing. Drive it with [`Self::ui`] each frame;
/// it polls the frame channel and requests a new frame whenever the
/// playhead crosses a frame boundary (or the source changes), and while
/// playing with a source it streams frames from a decode pump instead
/// (see the module docs).
pub struct PreviewPane {
    pub transport: TransportState,
    /// Pixel crop consumed by the ffmpeg grab and the decode pump
    /// (T2564): both put [`crop_filter_string`] before their
    /// `scale=...` to the cropped dims (see [`cropped_grab_dims`]),
    /// so the texture and the retained [`Self::frame_rgba`] hold
    /// cropped pixels and scopes measure the cropped program output
    /// (as web's program-canvas scopes do). `None` (the default) is
    /// the uncropped full frame. Set it via [`Self::set_crop`] (a
    /// direct write bypasses sanitising/invalidation, but every
    /// consumer re-sanitises on read). Changing it forces a re-grab
    /// (see [`Self::set_crop`]); the painted UV is always full (see
    /// [`Self::paint_uv_rect`]) — this field is *not* a paint UV.
    /// Caller-owned: `load_source`/`clear_source` do not reset it.
    pub crop: Option<CropRect>,
    /// Chroma key consumed by the ffmpeg grab and the decode pump
    /// (T2617): both splice [`chroma_filter_segment`] after the
    /// crop and before their `scale=...` (export order
    /// crop→chroma→scale), so grabbed/pumped pixels are keyed like
    /// export renders them. `None` (the default), a disabled
    /// record, or a malformed record is the unkeyed full-frame
    /// baseline. Set it via [`Self::set_chroma_key`] (a direct
    /// write bypasses sanitising/invalidation, but every consumer
    /// re-sanitises on read). Changing it forces a re-grab (see
    /// [`Self::set_chroma_key`]). Caller-owned like `crop`:
    /// `load_source`/`clear_source` do not reset it.
    pub chroma_key: Option<crate::model::ChromaKeySettings>,
    /// Visibility masks consumed by the preview matte (T2621): the
    /// selected clip's [`crate::model::ProjectMask`]s (app-fed from
    /// `Project::masks_for_clip` — that wiring is a follow-up in
    /// `app.rs`, not done here). Unlike crop/chroma the matte is not
    /// an ffmpeg filter: grabbed stills are matted with
    /// [`rasterize_mask_alpha`] + [`apply_masks_to_rgba`] on the grab
    /// worker thread (spawn-time snapshot, at the grabbed time),
    /// and pumped frames are matted in `poll_pump` from their CPU
    /// `rgba` at each frame's timeline pts — the pump decodes to
    /// CPU bytes (`PumpedFrame::rgba`), so live playback is matted
    /// too, at a per-applied-frame rasterize cost (no cache in
    /// v1; T2711: pumped frames wider than
    /// [`MASK_PUMP_RASTER_MAX_WIDTH`] rasterise the matte at half
    /// res, nearest-upscaled — see
    /// [`rasterize_mask_alpha_bounded`]). A *separate* pane
    /// instance is only as matted as its own feed: the app feeds
    /// masks to the main pane only, so non-active multicam tile
    /// panes (separate instances; the active tile *is* the main
    /// pane) stay raw — by design, since fed keyframe times are
    /// remapped to the active clip's media clock (T2654), which
    /// does not describe another angle's media.
    /// Only `appliesTo=visibility` `shape`/`drawn` masks cut the
    /// picture; `appliesTo=effects` masks and track-matte masks are
    /// skipped by the rasterizer (see [`mask_rasterizable`]). Empty
    /// (the default) is the unmatted baseline. Set it via
    /// [`Self::set_masks`] (a direct write bypasses invalidation,
    /// but every consumer re-sanitises on read). Changing the
    /// effective masks forces a re-grab (see [`Self::set_masks`]);
    /// no pump restart is needed — masks are not in the pump's vf
    /// chain, and the next pumped frame is matted under the new
    /// masks. Caller-owned like `crop`: `load_source`/`clear_source`
    /// do not reset it. Caller-supplied frames
    /// ([`Self::set_program_frame_rgba`]) are NOT matted — the matte
    /// applies to the grab/pump decode paths only.
    pub masks: Vec<crate::model::ProjectMask>,
    /// Per-hue-sector HSL adjustments consumed by the preview
    /// sector stage (T2725; see [`apply_preview_hsl_stage`]):
    /// grabbed stills are sector-graded with the exact per-pixel
    /// apply on the grab worker thread (spawn-time snapshot, after
    /// the matte, before conversion), and pumped frames are
    /// sector-graded in `poll_pump` from their CPU `rgba` (exact
    /// at/under [`HSL_SECTORS_PUMP_EXACT_MAX_WIDTH`], generated-LUT
    /// above it — see [`apply_preview_hsl_stage_bounded`]). `None`
    /// (the default) and identity sectors are the ungraded
    /// baseline — byte-identical frames. The app feeds the current
    /// clip's carrier sectors here beside `set_chroma_key` /
    /// `set_masks` (that wiring is a follow-up in `app.rs`, not
    /// done here; see [`Self::set_hsl_sectors`]). Set it via
    /// [`Self::set_hsl_sectors`] (a direct write bypasses
    /// sanitising/invalidation, but every consumer re-sanitises on
    /// read). Changing the effective sectors forces a re-grab
    /// (see [`Self::set_hsl_sectors`]); no pump restart is needed
    /// — the sectors are CPU post-processing in `poll_pump`, not
    /// part of the pump's vf chain, and the next pumped frame is
    /// graded under the new sectors. Caller-owned like `crop`:
    /// `load_source`/`clear_source` do not reset it.
    /// Caller-supplied frames ([`Self::set_program_frame_rgba`])
    /// are NOT sector-graded — the stage applies to the grab/pump
    /// decode paths only (the app's post-retain WB/grade/LUT
    /// composition over a retained, already-sector-graded frame
    /// is the app's own stage, T2577).
    pub hsl_sectors: Option<crate::color::HslSectors>,
    /// Warp-stabilization analysis consumed by the preview warp
    /// stage (T2752; see [`effective_warp_analysis`] /
    /// [`warp_preview_transform`]): grabbed stills are warped with
    /// the exact single-affine plan on the grab worker thread
    /// (spawn-time snapshot, after matte and sectors, before
    /// conversion), and pumped frames are warped in `poll_pump`
    /// from their CPU `rgba` at each frame's timeline pts (exact
    /// at/under [`WARP_PUMP_MAX_WIDTH`]; wider pumped frames are
    /// delivered unwarped — see [`apply_affine_warp_rgba`]'s pump
    /// bound docs). `None` (the default), a malformed analysis, or
    /// subset-unsupported settings (`perspective`, rolling shutter
    /// on, `synthesizeEdges`) are the unwarped baseline —
    /// byte-identical frames. An active pane [`crop`](Self::crop)
    /// also delivers unwarped frames on both paths (the crop is
    /// applied in ffmpeg before the warp could sample the
    /// full-frame source — audit §3). Set it via
    /// [`Self::set_warp_analysis`] (a direct write bypasses
    /// sanitising/invalidation, but every consumer re-sanitises on
    /// read). Changing the effective analysis forces a re-grab
    /// (see [`Self::set_warp_analysis`]); no pump restart is needed
    /// — the warp is CPU post-processing in `poll_pump`, not part
    /// of the pump's vf chain, and the next pumped frame is warped
    /// under the new analysis. Caller-owned like `crop`:
    /// `load_source`/`clear_source` do not reset it.
    /// Caller-supplied frames ([`Self::set_program_frame_rgba`])
    /// are NOT warped — the stage applies to the grab/pump decode
    /// paths only.
    pub warp_analysis: Option<WarpAnalysisData>,
    /// Display zoom percent for the painted program texture (T2301):
    /// [`PREVIEW_ZOOM_DEFAULT_PERCENT`] (100.0, the default) fits the
    /// frame to the picture area exactly as before zoom existed;
    /// below 100 shrinks the centred picture, above 100 magnifies it
    /// centred, clipped to the picture rect in [`Self::ui`] (see
    /// [`zoomed_size`]). Paint-only: changing it never re-grabs a
    /// frame or restarts the pump, and the placeholder branches are
    /// unscaled. Set it via [`Self::set_zoom_percent`], which clamps
    /// to [`PREVIEW_ZOOM_MIN_PERCENT`]..=[`PREVIEW_ZOOM_MAX_PERCENT`]
    /// (non-finite -> 100.0); a direct write bypasses that clamp, but
    /// `ui` and [`Self::zoom_percent`] sanitise on read. Caller-owned
    /// like `crop`: `load_source`/`clear_source` do not reset it.
    pub zoom_percent: f32,
    /// Guide overlays painted over the program frame in [`Self::ui`]
    /// (T2634; see [`GuidesState`]): which of the centre cross,
    /// rule-of-thirds grid, and title-safe / action-safe inset rects
    /// [`paint_guides`] draws over the fitted picture rect, after the
    /// frame image and before the transport bar. Paint-only and
    /// decorative: changing it never re-grabs a frame or restarts the
    /// pump, and the guides take no clicks (the picture allocation
    /// above them is `Sense::hover` and stays so). Defaults to
    /// all-off ([`GuidesState::default`], mirroring
    /// [`ScopesPanelState`]) so constructing a pane changes no
    /// layout or paint until an embedder opts in — in particular the
    /// app header's T2291 thirds+centre paint is not doubled.
    /// Caller-owned like `crop`/`zoom_percent`: `load_source` /
    /// `clear_source` do not reset it. Set it via
    /// [`Self::set_guides`].
    pub guides: GuidesState,
    /// Planar anchor quad overlay painted over the program frame in
    /// [`Self::ui`] (T2682; see [`paint_planar_quad`]): the anchor
    /// corners as a flat `[x0, y0, x1, y1, x2, y2, x3, y3]` of
    /// normalized *source-frame* fractions in TL TR BR BL order —
    /// exactly the app inspector's planar draft spelling
    /// (`PlanarProps::anchor_fractions`, T2674) and the app's
    /// `planar_anchor_override`. `None` (the default) paints no
    /// quad and takes no handle drags, so a default pane is
    /// byte-identical to the pre-T2682 paint. Paint-only: changing
    /// it never re-grabs a frame or restarts the pump (unlike
    /// [`crop`](Self::crop)). Caller-owned like `crop`/`guides`:
    /// `load_source`/`clear_source` do not reset it. Set it via
    /// [`Self::set_planar_quad`]; a drag in [`Self::ui`] mutates
    /// this field in place (and sets
    /// [`planar_quad_edited`](Self::planar_quad_edited)) for the
    /// embedder to read back after `ui`.
    pub planar_quad: Option<[f32; 8]>,
    /// Whether a corner-handle drag in [`Self::ui`] changed
    /// [`planar_quad`](Self::planar_quad) since the last consume
    /// (T2682): set only by the drag (never by
    /// [`Self::set_planar_quad`], which clears it), so the
    /// embedder can tell its own per-frame feed from a user drag.
    /// Read it (or call [`Self::take_planar_quad_edit`]) *after*
    /// `ui`, then sync the quad into the inspector props and the
    /// planar anchor override before feeding
    /// [`Self::set_planar_quad`] again on the next frame — feeding
    /// first would clear an unconsumed edit.
    pub planar_quad_edited: bool,
    /// Caption cues painted over the program frame in [`Self::ui`]
    /// (T3040; see [`paint_preview_captions`]): the embedder-fed
    /// [`crate::model::Subtitle`]s whose `[start_time, end_time)`
    /// window contains the playhead render with their style and
    /// `cue_settings` (hidden cues always skipped — T2983 burn-in
    /// parity). Empty (the default) paints no captions, so a default
    /// pane is byte-identical to the pre-T3040 paint. Paint-only:
    /// changing it never re-grabs a frame or restarts the pump (unlike
    /// [`crop`](Self::crop)). Caller-owned like
    /// `crop`/`guides`/`planar_quad`: `load_source`/`clear_source` do
    /// not reset it. Set it via [`Self::set_captions`]; the app feed
    /// from `project.timeline.subtitles` beside its `set_masks` sync
    /// is a documented follow-up in `app.rs` (see that setter).
    pub captions: Vec<crate::model::Subtitle>,
    /// Effects applied to grabbed preview stills and pumped frames
    /// (T1223; pump threading T1301): when
    /// [`crate::effects::ffmpeg_filter_chain`] yields a chain for this
    /// slice, `spawn_grab` grabs through the effects-aware path
    /// ([`grab_frame_rgba_with_effects`]'s timed implementation) and
    /// the continuous decode pump is started with the same chain via
    /// [`pump_config_for_with_effects`] (`FramePumpConfig::with_vf_chain`);
    /// empty / disabled-only / fully-neutral effects yield no chain
    /// and take the exact pre-effects grab/pump paths. Defaults to
    /// empty. Set it via [`Self::set_effects`] (not by writing this
    /// field directly) so a visible-chain change also invalidates the
    /// current grab. Caller-owned like `crop`: `load_source` /
    /// `clear_source` do not reset it. A running pump keeps the chain
    /// it was started with until `sync_pump` notices the wanted
    /// config's fingerprint differs and restarts it (see
    /// [`pump_config_needs_restart`]).
    pub effects: Vec<crate::effects::EffectState>,
    /// External-playing mirror (T860): the embedder's canonical
    /// playing state, mirrored in via [`Self::set_external_playing`]
    /// when the embedder owns (and advances) the playhead and keeps
    /// `transport.playing == false` in the pane. Defaults to `false`
    /// and is caller-owned: `load_source`/`clear_source` do not reset
    /// it (like `crop`), so the embedder re-sets it whenever the
    /// canonical state changes. It is consulted only through
    /// [`Self::effective_playing`] for pump lifecycle/`should_use_pump`
    /// gating; it never advances `transport.playhead_sec`.
    external_playing: bool,
    /// Cancellation flag for the in-flight grab worker: set by
    /// `load_source`/`clear_source` so an orphaned worker kills its
    /// ffmpeg child promptly instead of running to completion.
    grab_cancel: Option<Arc<AtomicBool>>,
    source: Option<PreviewSource>,
    texture: Option<TextureHandle>,
    texture_size: [u32; 2],
    /// Pool-thumbnail texture slot (T1828): a second, independent
    /// texture slot beside the program-frame `texture` above, so a
    /// pool thumbnail upload never replaces or clears the on-screen
    /// preview frame (and vice versa). Written only by
    /// [`upload_thumbnail_rgba`], read via
    /// [`Self::thumb_texture()`], and dropped via
    /// [`Self::clear_thumbnail_texture`]. Caller-owned like `crop`:
    /// `load_source`/`clear_source` do not clear it — the embedder
    /// owns the pool thumbnail's lifetime.
    pub thumb_texture: Option<TextureHandle>,
    /// Raw RGBA of the latest successfully applied (uploaded) frame
    /// — `(buffer, width, height)`, buffer exactly `width*height*4`
    /// bytes — retained for [`Self::frame_rgba`] consumers (colour
    /// scopes) that need sample access the texture cannot give back
    /// (T1653; see the module docs). Grab-path stills retain
    /// unconditionally on application; pumped frames retain at most
    /// every [`FRAME_RGBA_PUMP_RETAIN_INTERVAL`] (see
    /// `last_pump_retain`). Exactly one frame is ever held, at full
    /// size as-is (no downscale): ~33MB at 4K, accepted/deliberate —
    /// scopes consume the flat buffer at any size. Kept across a
    /// pause-stop like the texture (so scopes stay live on the
    /// paused frame); cleared wherever the texture is cleared:
    /// source load/clear, a failed grab, a disconnected grab worker,
    /// an oversized-frame rejection, and a grab-thread spawn failure.
    last_frame_rgba: Option<(Vec<u8>, u32, u32)>,
    /// Wall-clock stamp of the last *pump-path* retain (T1653; the
    /// throttle clock for [`should_retain_pumped_frame`]). `None`
    /// until a pumped frame is retained; reset with the pacing state
    /// on every pump stop/restart (see `clear_pump_pacing_state`)
    /// and on a fresh `start_pump`, so the first pumped frame of a
    /// stream retains immediately. Grab-path retains do not touch
    /// it (the paths are mutually exclusive per frame anyway).
    last_pump_retain: Option<Instant>,
    /// Masks fingerprint the last delivered pumped frame was matted
    /// with (T2621): recorded by `poll_pump` on every applied frame
    /// so the pause-branch tracker alignment can stamp the
    /// *delivered* fingerprint, not the current masks (see
    /// [`Self::align_grab_trackers_to_current`]). `None` until a
    /// pumped frame is delivered; cleared with the pacing state on
    /// every pump stop/restart (see `clear_pump_pacing_state`).
    last_pumped_masks_fingerprint: Option<u64>,
    /// HSL-sectors fingerprint the last delivered pumped frame was
    /// sector-graded with (T2725): recorded by `poll_pump` on
    /// every applied frame so the pause-branch tracker alignment
    /// can stamp the *delivered* fingerprint, not the current
    /// sectors (see [`Self::align_grab_trackers_to_current`]).
    /// `None` until a pumped frame is delivered; cleared with the
    /// pacing state on every pump stop/restart (see
    /// `clear_pump_pacing_state`).
    last_pumped_hsl_sectors_fingerprint: Option<u64>,
    /// Warp-analysis fingerprint the last delivered pumped frame
    /// was warped with (T2752): recorded by `poll_pump` on every
    /// applied frame so the pause-branch tracker alignment can
    /// stamp the *delivered* fingerprint, not the current analysis
    /// (see [`Self::align_grab_trackers_to_current`]). `None` until
    /// a pumped frame is delivered; cleared with the pacing state
    /// on every pump stop/restart (see `clear_pump_pacing_state`).
    last_pumped_warp_fingerprint: Option<u64>,
    rx: Option<Receiver<FrameMessage>>,
    in_flight: bool,
    pending_seq: Option<u64>,
    next_seq: u64,
    last_attempted_key: Option<RequestKey>,
    last_error: Option<String>,
    /// Frame index of the most recently *spawned* grab (set in
    /// `spawn_grab`, whether or not that grab later succeeds — a failing
    /// frame is not retried until the playhead crosses a boundary or a
    /// forced retry clears it). Compared via [`should_grab`].
    last_grabbed_frame: Option<i64>,
    /// Previous frame's egui input-clock sample (`InputState.time`, secs),
    /// for deriving the playback `dt` in [`Self::ui`]. Updated every
    /// `ui` call, playing or not; `None` until the first finite sample.
    prev_input_time: Option<f64>,
    /// Running continuous-decode pump (T716); `Some` only while playing
    /// with a valid source. Stopped (and dropped) on pause, source
    /// change, seek-restart, EOF/death, or oversized/bad frames; the
    /// last uploaded texture is kept across a pause-stop.
    pump: Option<FramePump>,
    /// Playhead observed at the last pump synchronisation (`sync_pump`),
    /// for detecting seek/step jumps between frames. Updated every
    /// synchronisation, playing or not.
    last_seen_playhead: Option<f64>,
    /// Playhead until which a failed/dead pump must not be retried
    /// (playhead seconds; see `PUMP_RETRY_SEC`). Cleared on pause, on a
    /// seek jump, and on source load/clear.
    pump_suppress_until_sec: Option<f64>,
    /// The one pumped frame held back by pacing (T760): a frame more
    /// than `PUMP_FRAME_AHEAD_HOLD_FRAMES` ahead of the playhead (see
    /// [`pump_frame_timing`]) is buffered here instead of uploaded, and
    /// uploaded by a later `poll_pump` once the playhead catches up.
    /// Single slot: a newer held-behind frame replaces/discards it per
    /// the rules in `poll_pump`. Cleared on pause, seek, source change,
    /// and any pump stop (see `stop_pump`/`clear_pump_pacing_state`).
    pending_pumped_frame: Option<PumpedFrame>,
    /// Timeline origin of the current pump (T760): the playhead the pump
    /// was started at, i.e. its config's `start_sec`. A pumped frame's
    /// timeline pts is this plus `frame.pts_sec`. Set by a successful
    /// `start_pump`, cleared with the pump.
    pump_start_playhead_sec: Option<f64>,
    /// Wall-clock instant the current pump was started (T760), recorded
    /// alongside [`Self::pump_start_playhead_sec`] at `start_pump` time
    /// (see `PreviewPane::pump_elapsed`). The pacing decision itself
    /// compares against the transport playhead, which `tick` advances
    /// from the egui input (wall) clock. Cleared with the pump.
    pump_started_at: Option<Instant>,
    /// Wall-clock stamps of pumped frames `poll_pump` actually
    /// *applied* (successfully uploaded), oldest first, pruned to the
    /// trailing [`PUMP_FPS_WINDOW`] on every record (T1403). Held or
    /// dropped frames are not stamped — only uploads are — so
    /// [`Self::pump_frames_per_second`] rates displayed throughput,
    /// unlike the pump reader's emitted count
    /// (`FramePump::stats().frames_emitted`, which also counts frames
    /// `poll_latest` later drains as stale). Cleared with the pacing
    /// state on every pump stop/restart (see
    /// `clear_pump_pacing_state`) and on a fresh `start_pump`, so a
    /// restarted pump's rate never blends samples from the old stream.
    pump_frame_times: Vec<Instant>,
}

impl Default for PreviewPane {
    fn default() -> Self {
        Self {
            transport: TransportState::default(),
            crop: None,
            chroma_key: None,
            masks: Vec::new(),
            hsl_sectors: None,
            warp_analysis: None,
            // Manual (not derived) so the zoom default is fit (100.0),
            // not f32's 0.0 (T2301); every other field takes its
            // derived-default value.
            zoom_percent: PREVIEW_ZOOM_DEFAULT_PERCENT,
            // All-off by default (T2634), like `ScopesPanelState`:
            // opting in is the embedder's explicit act, so default
            // panes paint byte-identically to the pre-guides path.
            guides: GuidesState::default(),
            // Hidden by default (T2682), like the all-off guides:
            // a default pane paints byte-identically to before.
            planar_quad: None,
            planar_quad_edited: false,
            // Empty by default (T3040), like the hidden planar quad:
            // a default pane paints byte-identically to before.
            captions: Vec::new(),
            effects: Vec::new(),
            external_playing: false,
            grab_cancel: None,
            source: None,
            texture: None,
            texture_size: [0, 0],
            thumb_texture: None,
            last_frame_rgba: None,
            last_pump_retain: None,
            last_pumped_masks_fingerprint: None,
            last_pumped_hsl_sectors_fingerprint: None,
            last_pumped_warp_fingerprint: None,
            rx: None,
            in_flight: false,
            pending_seq: None,
            next_seq: 0,
            last_attempted_key: None,
            last_error: None,
            last_grabbed_frame: None,
            prev_input_time: None,
            pump: None,
            last_seen_playhead: None,
            pump_suppress_until_sec: None,
            pending_pumped_frame: None,
            pump_start_playhead_sec: None,
            pump_started_at: None,
            pump_frame_times: Vec::new(),
        }
    }
}

/// Upload a pool thumbnail from raw 8-bit RGBA into `pane`'s separate
/// thumbnail slot ([`PreviewPane::thumb_texture()`]) (T1828).
///
/// This reuses the program frame's exact upload machinery
/// (`PreviewPane::upload_color_image`): conversion via
/// [`rgba_to_color_image`], the same backend oversize guard
/// ([`oversized_frame_error`] against `max_texture_side`), the same
/// `TextureOptions::LINEAR` options, and the same load/`set` pattern
/// — an existing thumbnail handle is reused via
/// `TextureHandle::set` (so `texture_name` is only consulted when the
/// handle is first allocated, mirroring the program frame's fixed
/// `"openreel-preview-frame"` name), otherwise the thumbnail is
/// allocated with `ctx.load_texture(texture_name, …)`.
///
/// Validation happens before any mutation: zero or overflowing
/// dimensions (checked `width * height * 4`, via
/// [`expected_rgba_bytes`]), a buffer shorter than that count, or a
/// frame over the backend's per-side texture limit all return
/// `false` with `pane` — the thumbnail slot, the program frame
/// texture, and the error state alike — left exactly as it was. A
/// buffer longer than `width * height * 4` is accepted and truncated
/// to one frame, exactly as [`rgba_to_color_image`] treats the grab
/// path's output. On success the thumbnail is stored (never the
/// program frame texture, which is untouched either way) and `true`
/// is returned. Drop the slot with
/// [`PreviewPane::clear_thumbnail_texture`].
pub fn upload_thumbnail_rgba(
    pane: &mut PreviewPane,
    ctx: &Context,
    rgba: &[u8],
    width: u32,
    height: u32,
    texture_name: &str,
) -> bool {
    // Validate first, mutate never on failure: checked
    // `width * height * 4` (zero/overflowing dims have no expected
    // size) and a short buffer are both rejected before any handle
    // is touched, so a previous thumbnail survives a bad upload.
    let Some(expected) = expected_rgba_bytes(width, height) else {
        return false;
    };
    if rgba.len() < expected {
        return false;
    }
    // Same conversion as the grab/pump paths (it re-validates the
    // length above and truncates any trailing bytes).
    let image = match rgba_to_color_image(rgba, width, height) {
        Ok(image) => image,
        Err(_) => return false,
    };
    // Same real oversize guard as `upload_color_image`: never hand
    // egui a texture above the backend's per-side limit.
    let max_side = ctx.input(|i| i.max_texture_side);
    if oversized_frame_error(image.size[0], image.size[1], max_side).is_some() {
        return false;
    }
    // Same load/`set` pattern (and `TextureOptions::LINEAR`) as
    // `upload_color_image`: reuse the managed handle when one
    // exists, allocate with the caller's name only when it does not.
    if let Some(handle) = pane.thumb_texture.as_mut() {
        handle.set(image, TextureOptions::LINEAR);
    } else {
        pane.thumb_texture = Some(ctx.load_texture(
            texture_name,
            image,
            TextureOptions::LINEAR,
        ));
    }
    true
}

/// Free-wrapper form of [`PreviewPane::set_program_frame_rgba`] (T1974),
/// mirroring [`upload_thumbnail_rgba`]'s free-function seam: delegates
/// verbatim to the pane method, which owns the validation, program-slot
/// install, and retained-frame update semantics.
pub fn set_program_frame_rgba(
    pane: &mut PreviewPane,
    ctx: &Context,
    rgba: &[u8],
    width: u32,
    height: u32,
) -> bool {
    pane.set_program_frame_rgba(ctx, rgba, width, height)
}

/// Exact label for `pane`'s retained program frame (T1917), for a
/// status readout: exactly `No frame` when no frame is retained
/// ([`PreviewPane::frame_rgba`] is `None` — nothing applied yet, or
/// the retain was cleared with the texture on source load/clear or a
/// failed/oversized grab), and exactly `{width}x{height}` (for
/// example `2x2`) when one is retained, using the retained buffer's
/// own dimensions.
///
/// Dims only — no frame number is invented: `PreviewPane` has no
/// retained-frame counter field. Its `next_seq` is a grab sequence
/// number and `last_grabbed_frame` is the index of the most recently
/// *spawned* grab (stamped at spawn/reject time, whether or not that
/// grab later applies); neither stamps the frame
/// [`PreviewPane::frame_rgba`] actually retains, and pumped frames
/// retain without either one being set for them, so neither could be
/// labelled as the retained frame's number honestly. The separate
/// pool-thumbnail slot ([`upload_thumbnail_rgba`]) likewise does not
/// affect this label: it describes the retained program frame only.
pub fn preview_frame_label(pane: &PreviewPane) -> String {
    match pane.frame_rgba() {
        Some((_, width, height)) => format!("{width}x{height}"),
        None => "No frame".to_string(),
    }
}

/// Clone `rgba` graded by the LUT picker's loaded LUT (T1971):
/// `Some(graded_clone)` when `state` is active
/// ([`crate::color::LutPickerState::is_active`] — a LUT is loaded
/// and its sanitized intensity is above `0.0`), and `None` when it
/// is not. The input slice is never mutated; grading is delegated
/// verbatim to [`crate::color::apply_lut_with_intensity`], so the
/// sanitized-intensity blend, untouched alpha and untouched
/// trailing incomplete pixel documented there apply unchanged.
pub fn apply_lut_picker_to_frame(
    rgba: &[u8],
    state: &crate::color::LutPickerState,
) -> Option<Vec<u8>> {
    if !state.is_active() {
        return None;
    }
    let mut cloned = rgba.to_vec();
    crate::color::apply_lut_with_intensity(state, &mut cloned);
    Some(cloned)
}

/// The pane's retained frame ([`PreviewPane::frame_rgba`]) graded by
/// the LUT picker (T1971), via [`apply_lut_picker_to_frame`].
/// Returns `None` when no frame is retained — and also when the
/// picker is inactive; the two cases are deliberately
/// indistinguishable in this `Option<Vec<u8>>` shape (callers that
/// need to tell them apart can check `pane.frame_rgba().is_some()`
/// and `state.is_active()` themselves).
pub fn preview_frame_with_lut(
    pane: &PreviewPane,
    state: &crate::color::LutPickerState,
) -> Option<Vec<u8>> {
    let (rgba, _, _) = pane.frame_rgba()?;
    apply_lut_picker_to_frame(rgba, state)
}

/// Pure FNV-1a 64-bit fingerprint of a frame (T2016): over
/// `width`'s and `height`'s little-endian bytes (the length/dims
/// prefix, width first), followed by every byte of `rgba` in order.
/// The usual FNV-1a constants apply (offset basis
/// `0xcbf2_9ce4_8422_2325`, prime `0x0000_0100_0000_01b3`, as in
/// [`effects_fingerprint_local`]). No validation is done:
/// `rgba.len()` is not checked against `width * height * 4`, so the
/// slice is hashed exactly as given, whatever the claimed dims —
/// well-formed `width`/`height` are the caller's responsibility.
/// An empty `rgba` hashes the dims prefix alone; it is still
/// deterministic (empty frames at the same dims fingerprint equal,
/// at different dims differently — hash collisions aside).
///
/// Cost: O(n) in `rgba.len()` (+ 8 prefix bytes), single pass, O(1)
/// extra memory, no allocation — but that is a full-frame hash, so
/// at 4K (tens of MB of RGBA) each call walks every byte and is
/// expensive next to a repaint. Call-cadence guidance for the app:
/// fingerprint only when frame identity is actually in question —
/// once per newly grabbed/retained frame (on a frame-replacement
/// event), store the `u64` beside that frame, and compare against
/// it later to guard a downstream cost such as a LUT re-grade
/// ([`apply_lut_picker_to_frame`]) or a texture re-upload. Do not
/// call this per repaint/UI tick or per pumped playback frame:
/// there, a dirty flag or sequence counter the caller already owns
/// is the cheaper change signal, and re-hashing the whole frame at
/// display rate would cost more than much of the work it guards.
/// Compare with [`frames_match`] when neither side's fingerprint
/// has been stored.
pub fn frame_fingerprint(rgba: &[u8], width: u32, height: u32) -> u64 {
    // FNV-1a 64-bit: offset basis 14695981039346656037, prime 1099511628211.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in width.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for byte in height.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for &byte in rgba {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Whether two frames fingerprint identically (T2016): exactly
/// `frame_fingerprint(a, aw, ah) == frame_fingerprint(b, bw, bh)`
/// — fingerprint equality, collision-accepting by design. `false`
/// is conclusive (the input tuples differ: a deterministic hash
/// maps equal inputs to equal outputs), but `true` is not proof of
/// byte/dims identity: this is a non-cryptographic 64-bit
/// fingerprint, so distinct inputs can collide onto the same
/// `u64`. That profile is deliberate for change detection (e.g.
/// "did the retained frame change since the LUT grade?" — a false
/// match would only skip a redundant re-grade of an honestly
/// unchanged-looking frame, never corrupt pixels), and it is the
/// wrong tool where byte identity must be proven. Cost: two
/// full-frame O(n) hashes per call (see [`frame_fingerprint`] for
/// the call-cadence guidance); a caller that already stored one
/// side's fingerprint should compare hashes directly instead of
/// paying to re-hash both frames here.
pub fn frames_match(a: &[u8], aw: u32, ah: u32, b: &[u8], bw: u32, bh: u32) -> bool {
    frame_fingerprint(a, aw, ah) == frame_fingerprint(b, bw, bh)
}

/// Fingerprint of `pane`'s retained program frame (T2046): exactly
/// `Some(frame_fingerprint(rgba, width, height))` over
/// [`PreviewPane::frame_rgba`] when a frame is retained, and `None`
/// when none is (nothing applied yet, or the retain was cleared with
/// the texture on source load/clear or a failed/oversized grab).
/// The T2016 caveats apply unchanged — a non-cryptographic 64-bit
/// fingerprint (equality is collision-accepting) and a full-frame
/// O(n) hash per call, so fingerprint on frame-replacement events,
/// not per repaint (see [`frame_fingerprint`]).
pub fn retained_frame_fingerprint(pane: &PreviewPane) -> Option<u64> {
    pane.frame_rgba()
        .map(|(rgba, width, height)| frame_fingerprint(rgba, width, height))
}

/// Whether `pane`'s retained program frame has changed since the
/// fingerprint `last_fingerprint` was stored (T2046): `true` exactly
/// when a frame is retained ([`retained_frame_fingerprint`] is
/// `Some(fp)`) and `fp != last_fingerprint`. As with
/// [`frames_match`], `true` is conclusive (the retained frame
/// differs) while `false` is collision-accepting.
///
/// With no frame retained this is deliberately `false` for every
/// `last_fingerprint`: there is nothing new to apply downstream, so
/// a caller guarding e.g. a LUT re-grade must not act. Callers that
/// need to distinguish "no frame" from "unchanged frame" can check
/// [`retained_frame_fingerprint`] (or [`PreviewPane::frame_rgba`])
/// themselves. Full-frame O(n) hash per call with a frame retained
/// (see [`frame_fingerprint`] for call-cadence guidance).
pub fn preview_frame_changed_since(pane: &PreviewPane, last_fingerprint: u64) -> bool {
    retained_frame_fingerprint(pane).is_some_and(|fp| fp != last_fingerprint)
}

/// Empty-preview guidance (T2248): `Some((main, guidance))` only when
/// `has_frame` is `false` — the caller passes `true` when a program
/// frame was drawn or a source is loaded, so the decoding / error /
/// no-frame-yet placeholders keep their own single-line text — and
/// `None` otherwise. The guidance names the real flow: the Media
/// Pool's "Import media" button (`crate::media_pool`), its per-item
/// "Add to timeline" button, then selecting the timeline clip (which
/// loads the preview source in the app). Pure, paint-only: the glyph
/// painted with it is decorative, not a button. [`PreviewPane::ui`]
/// has no click callback (its picture allocation is `Sense::hover`
/// and it returns `()`), so no click is handled here.
pub fn preview_empty_guidance(has_frame: bool) -> Option<(&'static str, &'static str)> {
    if has_frame {
        None
    } else {
        Some((
            "Open a media file to preview",
            "Import media from the Media Pool, add it to the timeline, then select a clip",
        ))
    }
}

impl PreviewPane {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the pixel crop consumed by the grab/pump (T2564; see the
    /// [`crop`] field). The rect is sanitised; an identity crop
    /// normalises to `None` (full frame, byte-identical baseline
    /// grab/pump argv). Unlike the pre-T2564 UV-only setter this
    /// *does* change the grabbed pixels, so when the effective crop
    /// actually changes it invalidates the current grab (clears
    /// `last_attempted_key` / `last_grabbed_frame`, the same
    /// mechanism [`Self::set_effects`] uses) so the next
    /// [`Self::request_frame_if_needed`] re-grabs even at the same
    /// paused frame index, now cropped; re-setting the same
    /// effective crop (e.g. an embedder mirroring the selected
    /// clip's crop every frame) invalidates nothing. The crop
    /// fingerprint is also folded into every [`RequestKey`], so a
    /// stale key can never dedupe a grab for the new crop. A running
    /// pump keeps the crop it was started with until `sync_pump`
    /// notices the wanted config changed and restarts it (see
    /// [`pump_config_for_with_crop_and_effects`]). Paint is
    /// unaffected directly: the texture pixels themselves are now
    /// cropped, so [`Self::ui`] paints full UV
    /// ([`Self::paint_uv_rect`]).
    ///
    /// [`crop`]: PreviewPane::crop
    pub fn set_crop(&mut self, crop: Option<CropRect>) {
        let next = effective_crop(crop);
        let changed = effective_crop(self.crop) != next;
        self.crop = next;
        if changed {
            self.last_attempted_key = None;
            self.last_grabbed_frame = None;
        }
    }

    /// The effective grab/pump crop (T2564): the [`crop`] field
    /// sanitised with identity normalised to `None` (see
    /// [`effective_crop`]), so a direct field write of garbage still
    /// grabs sanely. `None` grabs the full frame.
    ///
    /// [`crop`]: PreviewPane::crop
    fn grab_crop(&self) -> Option<CropRect> {
        effective_crop(self.crop)
    }

    /// Set the chroma key consumed by the grab/pump (T2617; see the
    /// [`chroma_key`] field). The settings are sanitised
    /// ([`effective_chroma_key`]); a disabled or malformed record
    /// normalises to `None` (unkeyed, byte-identical baseline
    /// grab/pump argv). Unlike a paint-only setting this *does*
    /// change the grabbed pixels, so when the rendered segment
    /// actually changes ([`chroma_fingerprint_local`] differs) it
    /// invalidates the current grab (clears `last_attempted_key` /
    /// `last_grabbed_frame`, the same mechanism [`Self::set_crop`]
    /// and [`Self::set_effects`] use) so the next
    /// [`Self::request_frame_if_needed`] re-grabs even at the same
    /// paused frame index, now keyed; re-setting an equivalently
    /// rendering key (e.g. an embedder mirroring the selected
    /// clip's key every frame) invalidates nothing. The chroma
    /// fingerprint is also folded into every [`RequestKey`], so a
    /// stale key can never dedupe a grab for the new key. A running
    /// pump keeps the key it was started with until `sync_pump`
    /// notices the wanted config changed and restarts it (see
    /// [`pump_config_for_with_crop_chroma_and_effects`]).
    ///
    /// [`chroma_key`]: PreviewPane::chroma_key
    pub fn set_chroma_key(&mut self, chroma: Option<crate::model::ChromaKeySettings>) {
        let next = effective_chroma_key(chroma);
        let changed = chroma_fingerprint_local(self.chroma_key.as_ref())
            != chroma_fingerprint_local(next.as_ref());
        self.chroma_key = next;
        if changed {
            self.last_attempted_key = None;
            self.last_grabbed_frame = None;
        }
    }

    /// The effective grab/pump chroma key (T2617): the
    /// [`chroma_key`] field sanitised (see
    /// [`effective_chroma_key`]), so a direct field write of
    /// garbage still grabs sanely. `None` grabs unkeyed pixels.
    ///
    /// [`chroma_key`]: PreviewPane::chroma_key
    fn grab_chroma_key(&self) -> Option<crate::model::ChromaKeySettings> {
        effective_chroma_key(self.chroma_key.clone())
    }

    /// Set the visibility masks consumed by the preview matte
    /// (T2621; see the [`masks`](PreviewPane::masks) field). Stores
    /// the slice verbatim (the rasterizer sanitises on read, like
    /// [`Self::set_effects`] stores raw states) and — when the
    /// effective matte changes ([`masks_fingerprint_local`] differs)
    /// — invalidates the current grab (clears `last_attempted_key` /
    /// `last_grabbed_frame`, the same mechanism [`Self::set_crop`]
    /// and [`Self::set_chroma_key`] use) so the next
    /// [`Self::request_frame_if_needed`] re-grabs even at the same
    /// paused frame index, now matted; re-setting equivalently
    /// rasterizing masks (e.g. an embedder mirroring the selected
    /// clip's masks every frame) invalidates nothing. The masks
    /// fingerprint is also folded into every [`RequestKey`], so a
    /// stale key can never dedupe a grab for the new matte. No pump
    /// restart is needed or done: masks are CPU post-processing in
    /// `poll_pump`, not part of the pump's vf chain, so a running
    /// pump keeps decoding and its next applied frame is matted
    /// under the new masks (the on-screen texture keeps the old
    /// matte until then; tracker alignment stamps the *delivered*
    /// fingerprint — see [`Self::align_grab_trackers_to_current`]).
    /// An in-flight grab is not cancelled: it may land one
    /// stale-matte frame, which the cleared trackers then supersede
    /// with a fresh grab (the [`Self::set_effects`] caveat).
    ///
    /// App feeding is a follow-up in `app.rs` (not done here): mirror
    /// the selected clip's masks beside `set_crop`/`set_chroma_key`,
    /// e.g. `pane.set_masks(project.masks_for_clip(clip_id).into_iter().cloned().collect())`.
    /// Note the rasterizer evaluates keyframes at the supplied time
    /// (grab time / pumped frame pts, in the pane playhead's media
    /// clock): mapping timeline keyframe times into that clock when
    /// the clip is offset on the timeline is the app feeder's job.
    pub fn set_masks(&mut self, masks: Vec<crate::model::ProjectMask>) {
        let changed = masks_fingerprint_local(&masks) != masks_fingerprint_local(&self.masks);
        self.masks = masks;
        if changed {
            self.last_attempted_key = None;
            self.last_grabbed_frame = None;
        }
    }

    /// Set the per-hue-sector HSL adjustments consumed by the
    /// preview sector stage (T2725; see the
    /// [`hsl_sectors`](PreviewPane::hsl_sectors) field). The
    /// sectors are sanitised ([`effective_hsl_sectors`]); absent
    /// or identity-after-sanitising normalises to `None` (the
    /// ungraded, byte-identical baseline). When the effective
    /// sectors actually change ([`hsl_sectors_fingerprint_local`]
    /// differs) it invalidates the current grab (clears
    /// `last_attempted_key` / `last_grabbed_frame`, the same
    /// mechanism [`Self::set_masks`] uses) so the next
    /// [`Self::request_frame_if_needed`] re-grabs even at the same
    /// paused frame index, now sector-graded; re-setting
    /// equivalently sanitising sectors (e.g. an embedder mirroring
    /// the selected clip's sectors every frame) invalidates
    /// nothing. The sectors fingerprint is also folded into every
    /// [`RequestKey`], so a stale key can never dedupe a grab for
    /// the new sectors. No pump restart is needed or done: the
    /// sectors are CPU post-processing in `poll_pump`, not part of
    /// the pump's vf chain, so a running pump keeps decoding and
    /// its next applied frame is graded under the new sectors
    /// (the on-screen texture keeps the old grade until then;
    /// tracker alignment stamps the *delivered* fingerprint — see
    /// [`Self::align_grab_trackers_to_current`]). An in-flight
    /// grab is not cancelled: it may land one stale-sector frame,
    /// which the cleared trackers then supersede with a fresh
    /// grab (the [`Self::set_masks`] caveat).
    ///
    /// App feeding is a follow-up in `app.rs` (not done here):
    /// mirror the current clip's carrier sectors beside
    /// `set_chroma_key`/`set_masks` in `central_preview_ui`, e.g.
    /// `pane.set_hsl_sectors(Some(
    /// crate::color::hsl_sectors_from_color_grading(&grading)))`
    /// over the playhead-else-selected clip's `color_grading`
    /// (the `current_preview_chroma` resolution) — and, because
    /// the retained frame this pane hands back is then already
    /// sector-graded, extend the app-side grade fingerprint
    /// snapshot (`grade_applied_params` /
    /// `color_grade_params`) so the app's own T2577 grade block
    /// suppresses its scalar HSL stage while the sectors are
    /// non-identity (the same replacement
    /// [`apply_preview_hsl_stage`] performs here), or the scalar
    /// mean HSL would double-apply over the sector grade.
    pub fn set_hsl_sectors(&mut self, sectors: Option<crate::color::HslSectors>) {
        let next = effective_hsl_sectors(sectors);
        let changed = hsl_sectors_fingerprint_local(self.hsl_sectors.as_ref())
            != hsl_sectors_fingerprint_local(next.as_ref());
        self.hsl_sectors = next;
        if changed {
            self.last_attempted_key = None;
            self.last_grabbed_frame = None;
        }
    }

    /// The effective pane HSL sectors (T2725): the
    /// [`hsl_sectors`](PreviewPane::hsl_sectors) field sanitised
    /// (see [`effective_hsl_sectors`]), so a direct field write of
    /// garbage still grades sanely. `None` applies no stage.
    fn grab_hsl_sectors(&self) -> Option<crate::color::HslSectors> {
        effective_hsl_sectors(self.hsl_sectors)
    }

    /// Sector stage for one pumped frame (T2725): run
    /// [`apply_preview_hsl_stage_bounded`] over `rgba` with the
    /// pane's effective sectors (and an identity grade — the pane
    /// carries no `ColorGradeState`, see the module docs),
    /// returning the sectors fingerprint the frame was graded
    /// with (`0` when no sectors apply and the frame is left
    /// untouched). Per-applied-frame CPU cost, bounded above
    /// [`HSL_SECTORS_PUMP_EXACT_MAX_WIDTH`] via the generated LUT.
    fn apply_pane_hsl_sectors_bounded(&self, rgba: &mut [u8], width: u32, height: u32) -> u64 {
        let sectors = self.grab_hsl_sectors();
        let fingerprint = hsl_sectors_fingerprint_local(sectors.as_ref());
        if fingerprint == 0 {
            return 0;
        }
        apply_preview_hsl_stage_bounded(
            rgba,
            width,
            height,
            &crate::color::ColorGradeState::default(),
            sectors.as_ref(),
        );
        fingerprint
    }

    /// Set the warp-stabilization analysis consumed by the preview
    /// warp stage (T2752; see the
    /// [`warp_analysis`](PreviewPane::warp_analysis) field). The
    /// analysis is sanitised ([`effective_warp_analysis`]); absent,
    /// malformed, or subset-unsupported settings (perspective
    /// method, rolling shutter on, `synthesizeEdges`) normalise to
    /// `None` (the unwarped, byte-identical baseline — a STOP-reject
    /// at this seam, never a silent approximation). When the
    /// effective analysis actually changes
    /// ([`warp_analysis_fingerprint_local`] differs) it invalidates
    /// the current grab (clears `last_attempted_key` /
    /// `last_grabbed_frame`, the same mechanism
    /// [`Self::set_hsl_sectors`] uses) so the next
    /// [`Self::request_frame_if_needed`] re-grabs even at the same
    /// paused frame index, now warped; re-setting an equivalently
    /// sanitising analysis (e.g. an embedder mirroring the selected
    /// clip's analysis every frame) invalidates nothing. The warp
    /// fingerprint is also folded into every [`RequestKey`], so a
    /// stale key can never dedupe a grab for the new analysis. No
    /// pump restart is needed or done: the warp is CPU
    /// post-processing in `poll_pump`, not part of the pump's vf
    /// chain, so a running pump keeps decoding and its next applied
    /// frame is warped under the new analysis (the on-screen texture
    /// keeps the old warp until then; tracker alignment stamps the
    /// *delivered* fingerprint — see
    /// [`Self::align_grab_trackers_to_current`]). An in-flight grab
    /// is not cancelled: it may land one stale-warp frame, which the
    /// cleared trackers then supersede with a fresh grab (the
    /// [`Self::set_hsl_sectors`] caveat).
    ///
    /// App feeding is a follow-up in `app.rs` (not done here; the
    /// T2752 STOP-report): mirror the current clip's stored warp
    /// analysis beside `set_masks`/`set_hsl_sectors` in
    /// `central_preview_ui`, parsing `clip.stabilization`'s
    /// `warpAnalysis` object once (the inspector view carries only
    /// counts — `WarpAnalysisProps` drops the motion array) into a
    /// [`WarpAnalysisData`] (stride-8 tuples chunked from the flat
    /// `motion` array, plus `fps`/`startTime`/`width`/`height` and
    /// the `warp` settings mapped onto [`WarpPreviewSettings`]),
    /// and feed `None` unless the clip's stabilization is `enabled`
    /// with a valid analysis (web `clipHasWarp`). `start_time` must
    /// be in the clock the pane playhead runs in (grab time is
    /// `transport.playhead_sec`; pumped frame times are pump-origin
    /// + pts on that same clock): a stored web `startTime` is
    /// source time of analysed frame 0, so a feeder whose playhead
    /// clock is already media time passes it verbatim, and any
    /// feeder with a different clock offset adapts `start_time`
    /// rather than the tuples.
    pub fn set_warp_analysis(&mut self, analysis: Option<WarpAnalysisData>) {
        let next = effective_warp_analysis(analysis);
        let changed = warp_analysis_fingerprint_local(self.warp_analysis.as_ref())
            != warp_analysis_fingerprint_local(next.as_ref());
        self.warp_analysis = next;
        if changed {
            self.last_attempted_key = None;
            self.last_grabbed_frame = None;
        }
    }

    /// The effective pane warp analysis (T2752): the
    /// [`warp_analysis`](PreviewPane::warp_analysis) field sanitised
    /// (see [`effective_warp_analysis`]), so a direct field write of
    /// garbage still warps sanely. `None` applies no warp.
    fn grab_warp_analysis(&self) -> Option<WarpAnalysisData> {
        effective_warp_analysis(self.warp_analysis.clone())
    }

    /// Warp stage for one pumped frame (T2752): plan
    /// ([`WarpAnalysisData::transform_at`]) and apply
    /// ([`apply_affine_warp_rgba`]) the pane's effective warp
    /// analysis over `rgba` at `time_sec` (the frame's timeline
    /// pts, the same clock `poll_pump` mattes at), returning the
    /// warp fingerprint the frame was warped under (`0` when no
    /// warp applies and the frame is left untouched — including
    /// the over-[`WARP_PUMP_MAX_WIDTH`] pump skip, which reports
    /// `0` so tracker alignment cannot stamp an unwarped pumped
    /// frame as warped; a following pause then re-grabs an exactly
    /// warped still). Runs after the matte and the sector stage
    /// (see the section docs for the order rationale). An active
    /// pane crop skips the warp on purpose (audit §3: the crop
    /// discarded the full-frame source pixels) but still reports
    /// the fingerprint, because the grab path skips identically
    /// and the stamp stays honest. A frame time outside the
    /// analysis coverage plans to `None` and is delivered
    /// unwarped under the same fingerprint, exactly as the grab
    /// path plans it. Per-applied-frame CPU cost, bounded by the
    /// width skip above; the plan itself recomputes the cumulative
    /// path + this frame's delta per call (no delta cache in v1,
    /// like the matte rasterize), but the T2831 plan-global solve
    /// is NOT repeated here — it rides on the stored effective
    /// analysis's `solved` (paid in `set_warp_analysis` /
    /// `effective_warp_analysis`, see its cost note).
    fn apply_pane_warp_at(&self, rgba: &mut [u8], width: u32, height: u32, time_sec: f64) -> u64 {
        let fingerprint = warp_analysis_fingerprint_local(self.warp_analysis.as_ref());
        if fingerprint == 0 {
            return 0;
        }
        if width > WARP_PUMP_MAX_WIDTH {
            return 0;
        }
        if self.grab_crop().is_some() {
            return fingerprint;
        }
        // Borrowed, not snapshot-cloned: this is the per-pumped-frame
        // hot path, the fingerprint above already validated the
        // analysis, and `transform_at` re-validates via the plan fn.
        let Some(analysis) = self.warp_analysis.as_ref() else {
            return 0;
        };
        if let Some(affine) = analysis.transform_at(width, height, time_sec) {
            apply_affine_warp_rgba(rgba, width, height, &affine);
        }
        fingerprint
    }

    /// Matting for one pumped frame (T2621): rasterise the pane's
    /// visibility masks (remapped for the pane crop — see
    /// [`remap_masks_for_crop`]) onto `width`x`height` at
    /// `time_sec` and multiply them into `rgba` via
    /// [`apply_masks_to_rgba`], returning the masks fingerprint the
    /// frame was matted with (`0` when no mask rasterizes and the
    /// frame is left untouched). Per-applied-frame CPU cost, no
    /// caching in v1.
    ///
    /// Crop remap mirrors the pump config exactly (T2711 audit):
    /// the frame's pixels were cropped by
    /// [`pump_config_for_with_crop_chroma_and_effects`] over the
    /// source dims *capped* at [`PUMP_MAX_DIMENSION`], so the
    /// remap here uses those same capped source dims (falling
    /// back to the frame dims when no source is loaded) and the
    /// same collapse-aware effective crop
    /// ([`cropped_grab_dims`] — a crop that collapses on the
    /// source was never applied to the pixels, so its masks stay
    /// unremapped, exactly as on the grab path). `sync_pump`
    /// restarts (and clears held frames) whenever the wanted
    /// crop changes, so the current crop here is the crop the
    /// running pump produced these pixels with. Frames wider
    /// than [`MASK_PUMP_RASTER_MAX_WIDTH`] rasterise at half res
    /// via [`rasterize_mask_alpha_bounded`]; grabbed stills keep
    /// the exact full-res matte.
    fn apply_pane_masks_at(&self, rgba: &mut [u8], width: u32, height: u32, time_sec: f64) -> u64 {
        let fingerprint = masks_fingerprint_local(&self.masks);
        if fingerprint == 0 {
            return 0;
        }
        let (src_w, src_h) = self
            .source
            .as_ref()
            .map(|source| {
                (
                    source.width.min(PUMP_MAX_DIMENSION),
                    source.height.min(PUMP_MAX_DIMENSION),
                )
            })
            .unwrap_or((width, height));
        let pane_crop = self.grab_crop();
        let (eff_crop, _, _) = cropped_grab_dims(pane_crop.as_ref(), src_w, src_h);
        let remapped = remap_masks_for_crop(&self.masks, eff_crop.as_ref(), src_w, src_h);
        if let Some(alpha) = rasterize_mask_alpha_bounded(&remapped, width, height, time_sec) {
            apply_masks_to_rgba(rgba, width, height, &alpha);
        }
        fingerprint
    }

    /// UV rect the program texture is painted through in [`Self::ui`]
    /// (T2564): always the full `0..=1` rect, because the grab/pump
    /// already cropped the texture's pixels to the cropped dims —
    /// painting a [`crop_uv_rect`] sub-rect would crop twice. (This
    /// is `crop_uv_rect(None)`.) Embedders painting the pane texture
    /// manually (e.g. a multicam tile snapshot) must use this rect,
    /// *not* `crop_uv_rect(pane.crop)`.
    pub fn paint_uv_rect(&self) -> Rect {
        crop_uv_rect(None)
    }

    /// Set the display zoom percent painted in [`Self::ui`] (T2301;
    /// see the [`zoom_percent`](PreviewPane::zoom_percent) field):
    /// sanitised via [`sanitize_zoom_percent`] — finite values clamp
    /// to [`PREVIEW_ZOOM_MIN_PERCENT`]..=[`PREVIEW_ZOOM_MAX_PERCENT`]
    /// (10..=400), non-finite values fall back to
    /// [`PREVIEW_ZOOM_DEFAULT_PERCENT`] (100 = fit). This setter is
    /// the seam a follow-up app header zoom dropdown should feed:
    /// call e.g. `pane.set_zoom_percent(150.0)` on selection and read
    /// back with [`Self::zoom_percent`] to display the clamped value.
    /// Paint-only: no re-grab, no pump restart, and
    /// `load_source`/`clear_source` preserve the value (caller-owned,
    /// like [`crop`](PreviewPane::crop)).
    pub fn set_zoom_percent(&mut self, pct: f32) {
        self.zoom_percent = sanitize_zoom_percent(pct);
    }

    /// The display zoom percent (T2301): the stored
    /// [`zoom_percent`](PreviewPane::zoom_percent) field sanitised on
    /// read (see [`sanitize_zoom_percent`]), so even a direct field
    /// write of an out-of-range/non-finite value reads back as the
    /// value `ui` will actually paint with. Default 100.0 (fit).
    pub fn zoom_percent(&self) -> f32 {
        sanitize_zoom_percent(self.zoom_percent)
    }

    /// Set the guide overlays painted over the program frame in
    /// [`Self::ui`] (T2634; see the [`guides`](PreviewPane::guides)
    /// field): stored verbatim (the flags are plain bools, so there
    /// is nothing to sanitise). Paint-only: no re-grab, no pump
    /// restart, and `load_source`/`clear_source` preserve the value
    /// (caller-owned, like [`crop`](PreviewPane::crop)). This setter
    /// is the seam the app header follow-up feeds: call e.g.
    /// `pane.set_guides(GuidesState { show_thirds_grid: true,
    /// ..Default::default() })` from its per-guide checkboxes and
    /// read back with [`Self::guides_state`].
    pub fn set_guides(&mut self, guides: GuidesState) {
        self.guides = guides;
    }

    /// The guide overlays stored in
    /// [`guides`](PreviewPane::guides) (T2634): exactly what
    /// [`Self::ui`] will paint over the next program frame.
    pub fn guides_state(&self) -> &GuidesState {
        &self.guides
    }

    /// Set the planar anchor quad overlay painted (and dragged) in
    /// [`Self::ui`] (T2682; see the [`planar_quad`](Self::planar_quad)
    /// field): stored sanitised ([`sanitized_planar_quad`] — every
    /// component clamped to `0..=1` of the source frame, non-finite
    /// falling back to the inset-10% default component), so the
    /// field always reads back as what `ui` paints. Unlike
    /// [`Self::set_crop`] this is paint-only: the quad changes no
    /// grabbed pixels, enters no `RequestKey` fingerprint or pump
    /// config, so it invalidates *nothing* (no re-grab, no pump
    /// restart) and `load_source`/`clear_source` preserve it
    /// (caller-owned, like [`crop`](Self::crop)). It also clears
    /// [`planar_quad_edited`](Self::planar_quad_edited): this feed
    /// is the embedder's own value, not a drag edit — consume a
    /// pending drag edit (see [`Self::take_planar_quad_edit`])
    /// after `ui` and *before* the next feed, or the feed discards
    /// it. This setter is the seam the app follow-up feeds: call
    /// e.g. `pane.set_planar_quad(props.planar.as_ref().map(|p|
    /// p.anchor_fractions()))` before `ui` when the planar section
    /// is shown for the selected clip, `set_planar_quad(None)`
    /// otherwise.
    pub fn set_planar_quad(&mut self, quad: Option<[f32; 8]>) {
        self.planar_quad = quad.map(sanitized_planar_quad);
        self.planar_quad_edited = false;
    }

    /// The planar anchor quad stored in
    /// [`planar_quad`](Self::planar_quad) (T2682): sanitised on
    /// read (see [`sanitized_planar_quad`]), so a direct field
    /// write of garbage still reads back as the value `ui` will
    /// paint with (the [`guides_state`](Self::guides_state) /
    /// `zoom_percent` read pattern). `None` paints no overlay.
    pub fn planar_quad_state(&self) -> Option<[f32; 8]> {
        self.planar_quad.map(sanitized_planar_quad)
    }

    /// Consume a pending corner-drag edit (T2682): `Some(quad)`
    /// (sanitised) iff a [`Self::ui`] handle drag changed the quad
    /// since the last consume/feed, clearing
    /// [`planar_quad_edited`](Self::planar_quad_edited) either way;
    /// `None` when nothing was dragged (the common per-frame
    /// case). This is the read-back half of the drag design —
    /// `ui` returns `()`, so a drag cannot call out: it writes the
    /// pane field and sets the flag, and the embedder calls this
    /// after `ui` to sync the inspector props + planar anchor
    /// override (the STOP-reported `app.rs` hunk; see
    /// [`Self::set_planar_quad`] for the feed half and the
    /// feed/consume ordering).
    pub fn take_planar_quad_edit(&mut self) -> Option<[f32; 8]> {
        if !self.planar_quad_edited {
            return None;
        }
        self.planar_quad_edited = false;
        self.planar_quad_state()
    }

    /// Set the caption cues painted over the program frame in
    /// [`Self::ui`] (T3040; see the [`captions`](Self::captions)
    /// field): stored verbatim (every consumer re-resolves style,
    /// alignment, visibility and active-at-playhead on read, so a
    /// direct field write paints identically). Paint-only: the cues
    /// change no grabbed pixels, enter no `RequestKey` fingerprint
    /// or pump config, so feeding them invalidates *nothing* (no
    /// re-grab, no pump restart) and `load_source`/`clear_source`
    /// preserve them (caller-owned, like [`crop`](Self::crop)). This
    /// setter is the seam the app follow-up feeds: call e.g.
    /// `pane.set_captions(project.timeline.subtitles.clone())` beside
    /// its `set_masks` sync (that `app.rs` wiring is a documented
    /// follow-up, not done here — until it lands no host feeds cues
    /// and the pane paints none). Feeding is a clone: feed on change,
    /// not per frame.
    pub fn set_captions(&mut self, captions: Vec<crate::model::Subtitle>) {
        self.captions = captions;
    }

    /// The caption cues stored in [`captions`](Self::captions)
    /// (T3040): exactly what [`Self::ui`] will consider for the next
    /// program frame (the [`guides_state`](Self::guides_state)
    /// read-back pattern). Empty paints no overlay.
    pub fn captions_state(&self) -> &[crate::model::Subtitle] {
        &self.captions
    }

    /// Corner-handle drag interaction for the planar quad overlay
    /// (T2682): one `Sense::drag` interact rect per corner over
    /// `frame_rect` (the zoomed fitted paint rect), clipped to
    /// `visible_rect` (the picture rect, so a handle magnified
    /// off-picture by >100% zoom cannot be grabbed invisibly). A
    /// drag moves that corner by the per-frame `drag_delta`
    /// through [`planar_quad_corner_after_drag`] (converted from
    /// painted pixels into source-frame fractions against the
    /// pane crop, clamped inside the fitted rect), writing the
    /// result back into [`planar_quad`](Self::planar_quad) and
    /// setting [`planar_quad_edited`](Self::planar_quad_edited)
    /// — the only write-back path, since `ui` returns `()` (see
    /// [`Self::take_planar_quad_edit`]). No-op when no quad is set
    /// or the frame rect is invalid.
    fn interact_planar_quad(&mut self, ui: &mut Ui, frame_rect: Rect, visible_rect: Rect) {
        let Some(mut quad) = self.planar_quad_state() else {
            return;
        };
        let Some(positions) =
            planar_quad_screen_positions(frame_rect, self.crop.as_ref(), quad)
        else {
            return;
        };
        for (index, center) in positions.iter().enumerate() {
            let visible = planar_handle_rect(*center).intersect(visible_rect);
            if !visible.is_finite() || visible.width() <= 0.0 || visible.height() <= 0.0 {
                continue;
            }
            let response = ui.interact(
                visible,
                Id::new(("preview.planar_corner", index)),
                Sense::drag(),
            );
            if response.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                let next = planar_quad_corner_after_drag(
                    quad,
                    index,
                    response.drag_delta(),
                    frame_rect,
                    self.crop.as_ref(),
                );
                if let Some(next) = next {
                    if next != quad {
                        self.planar_quad = Some(next);
                        self.planar_quad_edited = true;
                        quad = next;
                    }
                }
            } else if response.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
        }
    }

    /// Set the effects applied to grabbed preview stills (T1223; see
    /// the [`effects`](PreviewPane::effects) field). Stores the slice
    /// and — when the visible chain actually changes
    /// ([`effects_fingerprint_local`] differs) — invalidates the
    /// current grab by clearing both grab trackers
    /// (`last_attempted_key` / `last_grabbed_frame`, the same
    /// mechanism [`Self::request_frame_now`] and the Retry button
    /// use), so the next [`Self::request_frame_if_needed`] re-grabs
    /// even at the same paused frame index, now under the new chain.
    /// The fingerprint is also folded into every [`RequestKey`] the
    /// pane builds, so a stale key from the previous chain can never
    /// dedupe a grab for the new one. Re-setting effects with the
    /// same fingerprint (e.g. an embedder mirroring the selected
    /// clip's effects every frame) invalidates nothing. An in-flight
    /// grab is not cancelled: it may land one stale-effects frame,
    /// which the cleared trackers then supersede with a fresh grab.
    /// Does not itself restart the decode pump — this setter has no
    /// egui `Context`, which `sync_pump` needs — but none is needed
    /// here: `sync_pump` is called on every [`Self::tick`] (and,
    /// per T2268, once more after [`Self::ui`]'s transport bar only
    /// when the bar changed `playing`/the playhead; embedders set
    /// effects before `ui`, so `tick`'s sync already sees them), so
    /// the next one compares the wanted config (built with the new
    /// effects) against the running pump's and restarts it when the
    /// vf fingerprint changed (see [`pump_config_needs_restart`]);
    /// while paused, the cleared trackers let the effected still
    /// grab instead.
    pub fn set_effects(&mut self, effects: Vec<crate::effects::EffectState>) {
        let changed = effects_fingerprint_local(&effects)
            != effects_fingerprint_local(&self.effects);
        self.effects = effects;
        if changed {
            self.last_attempted_key = None;
            self.last_grabbed_frame = None;
        }
    }

    /// Mirror the embedder's canonical playing state into the pane
    /// (T860). An embedder that owns the transport keeps
    /// `transport.playing == false` here (so the pane's 1x tick cannot
    /// double-advance the playhead it already advanced/copied in) and
    /// instead mirrors its canonical `playing` through this setter,
    /// typically once per frame before [`Self::ui`]:
    ///
    /// ```ignore
    /// // app-side embedder (canonical transport is authoritative):
    /// self.preview.transport.playhead_sec = self.transport.playhead_sec;
    /// self.preview.transport.duration_sec = self.transport.duration_sec;
    /// self.preview.transport.frame_rate = self.transport.frame_rate();
    /// self.preview.transport.playing = false; // pane must not advance it
    /// self.preview.set_external_playing(self.transport.playing);
    /// self.preview.ui(ui);
    /// ```
    ///
    /// While the mirror is `true` the pane treats itself as playing
    /// for pump purposes only (see [`Self::effective_playing`]):
    /// `sync_pump` starts/keeps/restarts the decode pump and gated
    /// `should_use_pump` checks pass, exactly as for pane-owned
    /// playback. The mirror never mutates `transport.playing` and the
    /// pane never advances the playhead from it — in external mode the
    /// caller advances and copies in the playhead (advancement stays
    /// caller-driven; shuttle/loop/rate semantics remain the caller's).
    /// Forced grabs are unchanged: [`Self::request_frame_now`] still
    /// stops the pump and suppresses its restart briefly, so a forced
    /// still is not superseded by pumped frames. Panes used standalone
    /// never set this and keep the default `false`.
    pub fn set_external_playing(&mut self, playing: bool) {
        self.external_playing = playing;
    }

    /// The embedder-mirrored canonical playing state set via
    /// [`Self::set_external_playing`] (default `false`). Distinct from
    /// `transport.playing`: setting it does not change the pane-owned
    /// transport flag.
    pub fn external_playing(&self) -> bool {
        self.external_playing
    }

    /// Playing state for pump purposes (T860): pane-owned
    /// `transport.playing` OR the external mirror. This is the single
    /// predicate `sync_pump` and every `should_use_pump` call site in
    /// the pane gate on, so external playback pumps coherently while
    /// `transport.tick` advancement remains gated on
    /// `transport.playing` alone.
    pub(crate) fn effective_playing(&self) -> bool {
        effective_playing(self.transport.playing, self.external_playing)
    }

    /// Signal any in-flight grab worker to kill its ffmpeg child and
    /// exit (used when the source changes so orphan ffmpeg processes do
    /// not accumulate).
    fn cancel_pending_grab(&mut self) {
        if let Some(flag) = self.grab_cancel.take() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// A source the pump/grab paths can actually decode: present,
    /// non-zero dimensions, non-empty path (the pump rejects an empty
    /// path before spawning).
    fn has_valid_source(&self) -> bool {
        self.source.as_ref().is_some_and(|s| {
            s.width > 0 && s.height > 0 && !s.path.as_os_str().is_empty()
        })
    }

    fn pump_alive(&self) -> bool {
        self.pump.as_ref().is_some_and(|pump| pump.is_alive())
    }

    /// Clear the T760 pacing state (held frame + pump start tracking +
    /// T1403 throughput stamps + the T1653 pump-retain throttle stamp).
    /// Called on every pump stop and at the pause/seek lifecycle points
    /// in `sync_pump`, so a held frame can never be uploaded against a
    /// different transport position or source than it was paced for.
    /// The retained frame buffer itself (`last_frame_rgba`) is *not*
    /// cleared here: like the texture, it survives a pause-stop so the
    /// paused frame (and scopes on it) stays on screen; it is cleared
    /// only with the texture on source load/clear and frame failures.
    fn clear_pump_pacing_state(&mut self) {
        self.pending_pumped_frame = None;
        self.pump_start_playhead_sec = None;
        self.pump_started_at = None;
        // Throughput samples belong to the pump stream that produced
        // them (T1403): a stopped/restarted pump starts its rate (and
        // freshness) from zero rather than inheriting the old stream's.
        self.pump_frame_times.clear();
        // Likewise the T1653 retain throttle (a fresh stream's first
        // pumped frame retains immediately instead of waiting out the
        // previous stream's interval).
        self.last_pump_retain = None;
        // Likewise the T2621 delivered-matte fingerprint (a fresh
        // stream has delivered nothing yet; the pause branch captures
        // it *before* `stop_pump` reaches here).
        self.last_pumped_masks_fingerprint = None;
        // Likewise the T2725 delivered-sectors fingerprint.
        self.last_pumped_hsl_sectors_fingerprint = None;
        // Likewise the T2752 delivered-warp fingerprint.
        self.last_pumped_warp_fingerprint = None;
    }

    /// Stop (kill ffmpeg + join its threads) and drop the pump, if any.
    /// The current texture is untouched, so a pause-stop keeps the last
    /// pumped frame on screen. Also clears the pacing state (held frame
    /// and start tracking), which is what makes pause/seek-restart/
    /// source-change/stop paths drop a held frame.
    fn stop_pump(&mut self) {
        if let Some(mut pump) = self.pump.take() {
            pump.stop();
        }
        self.clear_pump_pacing_state();
    }

    /// Suppress pump (re)starts until the playhead advances past
    /// `PUMP_RETRY_SEC` from now (see the field docs).
    fn suppress_pump_retry(&mut self) {
        self.pump_suppress_until_sec =
            Some(sanitize_sec(self.transport.playhead_sec) + PUMP_RETRY_SEC);
    }

    fn pump_suppressed(&self) -> bool {
        self.pump_suppress_until_sec
            .is_some_and(|until| sanitize_sec(self.transport.playhead_sec) < until)
    }

    /// Mark the on-screen texture as the frame at the current playhead,
    /// so the grab dedupe (`should_grab`/`last_attempted_key`) does not
    /// immediately re-grab (and potentially replace/clear) a frame the
    /// pump just supplied at this playhead — e.g. the texture kept
    /// across a pause.
    ///
    /// Honesty (T1301; crop-aware T2564): `pumped_vf_fingerprint` is
    /// the vf fingerprint of the config the texture's pump was
    /// started with (callers capture it from `pump.config()` — in
    /// the pause branch, before `stop_pump` drops the pump). The
    /// trackers are stamped with the current effects + crop
    /// fingerprints *only* when
    /// [`honest_pumped_effects_fingerprint`] confirms that
    /// fingerprint equals the wanted full-chain fingerprint for the
    /// pane's current crop+effects+dims (built here via
    /// [`pump_config_for_with_crop_and_effects`]; since T1301 a pump
    /// started under the current chain really was rendered under it
    /// via its vf chain, so the stamp is true). On a mismatch the
    /// texture is not a frame under the current crop+effects: both
    /// trackers are cleared instead of stamped, so the next grab
    /// re-grabs the still under the current chain/crop rather than
    /// being deduped against a stale pumped frame. (Previously this
    /// stamped the current effects fingerprint unconditionally, which
    /// claimed uneffected/old-chain pumped frames were current —
    /// the T1223 dishonesty bug T1301 fixes.)
    ///
    /// Masks honesty (T2621): the stamp's masks fingerprint is
    /// `delivered_masks_fingerprint` — the fingerprint of the masks
    /// the delivered pumped frame was actually matted with (captured
    /// by `poll_pump` at delivery, or recorded in
    /// [`Self::last_pumped_masks_fingerprint`] for the pause branch,
    /// captured before `stop_pump` clears it) — falling back to the
    /// current masks only when no delivery was recorded (`None`).
    /// If masks changed after that delivery, the stamped key differs
    /// from the wanted key, so the next grab re-grabs matted under
    /// the new masks instead of deduping against the stale-matted
    /// texture. (The matte is CPU work in `poll_pump`, not part of
    /// the pump's vf chain, so the T1301 fingerprint check above
    /// cannot see it — hence the separate delivered fingerprint.)
    ///
    /// Sectors honesty (T2725): the same separate-delivered rule
    /// for the stamp's HSL-sectors fingerprint —
    /// `delivered_hsl_sectors_fingerprint` (captured by
    /// `poll_pump` at delivery, or recorded in
    /// [`Self::last_pumped_hsl_sectors_fingerprint`] for the pause
    /// branch), falling back to the current sectors only when no
    /// delivery was recorded (`None`). If sectors changed after
    /// that delivery, the stamped key differs from the wanted
    /// key, so the next grab re-grabs sector-graded under the new
    /// sectors instead of deduping against the stale-graded
    /// texture. (The sector stage is CPU work in `poll_pump`
    /// like the matte, so the vf check cannot see it either.)
    ///
    /// Warp honesty (T2752): the same separate-delivered rule for
    /// the stamp's warp-analysis fingerprint —
    /// `delivered_warp_fingerprint` (captured by `poll_pump` at
    /// delivery, or recorded in
    /// [`Self::last_pumped_warp_fingerprint`] for the pause branch),
    /// falling back to the current analysis only when no delivery
    /// was recorded (`None`). If the analysis changed after that
    /// delivery — or the pumped frame was delivered unwarped by
    /// the [`WARP_PUMP_MAX_WIDTH`] skip, which reports `0` — the
    /// stamped key differs from the wanted key, so the next grab
    /// re-grabs warped under the new analysis instead of deduping
    /// against the stale/unwarped texture. (The warp is CPU work
    /// in `poll_pump` like the matte, so the vf check cannot see
    /// it either.)
    fn align_grab_trackers_to_current(
        &mut self,
        pumped_vf_fingerprint: u64,
        delivered_masks_fingerprint: Option<u64>,
        delivered_hsl_sectors_fingerprint: Option<u64>,
        delivered_warp_fingerprint: Option<u64>,
    ) {
        let grab_crop = self.grab_crop();
        let grab_chroma = self.grab_chroma_key();
        let expected_vf_fingerprint = self.source.as_ref().map(|source| {
            pump_config_for_with_crop_chroma_and_effects(
                source,
                self.transport.playhead_sec,
                self.transport.frame_rate,
                grab_crop.as_ref(),
                grab_chroma.as_ref(),
                &self.effects,
            )
            .vf_chain_fingerprint()
        });
        let honest = expected_vf_fingerprint.and_then(|expected| {
            honest_pumped_effects_fingerprint(pumped_vf_fingerprint, expected, &self.effects)
        });
        match honest {
            Some(effects_fingerprint) => {
                if let Some(source) = self.source.clone() {
                    self.last_grabbed_frame = Some(frame_index(
                        self.transport.playhead_sec,
                        self.transport.frame_rate,
                    ));
                    self.last_attempted_key = Some(request_key(
                        &source,
                        self.transport.playhead_sec,
                        self.transport.frame_rate,
                        effects_fingerprint,
                        crop_fingerprint_local(grab_crop.as_ref()),
                        chroma_fingerprint_local(grab_chroma.as_ref()),
                        delivered_masks_fingerprint
                            .unwrap_or_else(|| masks_fingerprint_local(&self.masks)),
                        delivered_hsl_sectors_fingerprint.unwrap_or_else(|| {
                            hsl_sectors_fingerprint_local(self.grab_hsl_sectors().as_ref())
                        }),
                        delivered_warp_fingerprint.unwrap_or_else(|| {
                            warp_analysis_fingerprint_local(self.warp_analysis.as_ref())
                        }),
                    ));
                }
            }
            None => {
                self.last_grabbed_frame = None;
                self.last_attempted_key = None;
            }
        }
    }

    /// Load a media file with caller-probed dimensions (duration/frame-rate
    /// stay at their current transport values — set them via
    /// `pane.transport`, or use [`Self::load_source`]).
    pub fn set_source(&mut self, path: impl Into<PathBuf>, width: u32, height: u32) {
        let frame_rate = self.transport.frame_rate;
        let duration_sec = self.transport.duration_sec;
        let mut source = PreviewSource::new(path, width, height);
        source.frame_rate = frame_rate;
        source.duration_sec = duration_sec;
        self.load_source(source);
    }

    /// Load a fully probed [`PreviewSource`]: resets the playhead,
    /// playback, and any loop range (T2441), drops any in-flight grab
    /// and the current texture.
    pub fn load_source(&mut self, source: PreviewSource) {
        self.transport = TransportState {
            playhead_sec: 0.0,
            playing: false,
            duration_sec: sanitize_sec(source.duration_sec),
            frame_rate: effective_fps(source.frame_rate),
            loop_enabled: false,
            loop_in_sec: None,
            loop_out_sec: None,
        };
        self.source = Some(source);
        self.texture = None;
        self.texture_size = [0, 0];
        // The previous source's retained RGBA must not outlive it
        // (T1653, mirroring the texture clear above).
        self.last_frame_rgba = None;
        self.last_pump_retain = None;
        // Stop any pump for the previous source (kills its ffmpeg);
        // its frames must not land on the new source.
        self.stop_pump();
        self.pump_suppress_until_sec = None;
        self.last_seen_playhead = None;
        // Cancelling kills the in-flight worker's ffmpeg promptly, and
        // dropping the receiver makes its (already-cancelled) send fail
        // quietly; its result must not land on the new source.
        self.cancel_pending_grab();
        self.rx = None;
        self.in_flight = false;
        self.pending_seq = None;
        self.last_attempted_key = None;
        self.last_error = None;
        self.last_grabbed_frame = None;
    }

    /// Load a fully probed [`PreviewSource`] like [`Self::load_source`]
    /// but preserve the pane playhead and playing flag across the load
    /// (T2444 multicam angle-switch slice, seam §3.3 steps 3-4):
    /// `load_source` resets the transport to `0.0`/paused, so the
    /// playhead + playing are captured first and restored in the same
    /// call — `play()` before `seek(..)` so `play`'s restart-at-end
    /// wrap cannot move a preserved end-of-media playhead (the seek
    /// then clamps to the new duration itself). Everything else
    /// `load_source` resets stays reset: texture, retained frame,
    /// pump/grab, and the loop range are dropped, and the
    /// caller-owned external-playing mirror is untouched by
    /// `load_source`, so it survives untouched too. The preserved
    /// playhead is in the *pane's* clock verbatim — mapping a shared
    /// timeline time into a new angle's media time (`mediaTime =
    /// sharedTime - offset`, seam §3.3 step 4) is the caller's job
    /// before this call, not this loader's.
    pub fn load_source_preserving_playhead(&mut self, source: PreviewSource) {
        let playhead_sec = self.transport.playhead_sec;
        let playing = self.transport.playing;
        self.load_source(source);
        if playing {
            self.transport.play();
        }
        self.transport.seek(playhead_sec);
    }

    pub fn clear_source(&mut self) {
        self.source = None;
        self.texture = None;
        self.texture_size = [0, 0];
        // Retained RGBA mirrors the texture clear (T1653).
        self.last_frame_rgba = None;
        self.last_pump_retain = None;
        self.stop_pump();
        self.pump_suppress_until_sec = None;
        self.last_seen_playhead = None;
        // Reset transport too: a playing/clock-advancing transport with
        // no source (stale playhead/duration) must not persist.
        self.transport = TransportState::default();
        self.cancel_pending_grab();
        self.rx = None;
        self.in_flight = false;
        self.pending_seq = None;
        self.last_attempted_key = None;
        self.last_error = None;
        self.last_grabbed_frame = None;
    }

    pub fn source(&self) -> Option<&PreviewSource> {
        self.source.as_ref()
    }

    /// Path of the loaded source, if any (convenience over [`Self::source`]).
    pub fn source_path(&self) -> Option<&Path> {
        self.source.as_ref().map(|s| s.path.as_path())
    }

    /// Probed `(width, height)` of the loaded source, if any.
    pub fn source_dimensions(&self) -> Option<(u32, u32)> {
        self.source.as_ref().map(|s| (s.width, s.height))
    }

    /// Whether a decode pump is currently running (started, ffmpeg not
    /// yet exited). Always `false` while effectively paused (neither
    /// transport nor external mirror playing) or with no valid source.
    pub fn is_pump_running(&self) -> bool {
        self.pump_alive()
    }

    /// Whether pacing (T760) is currently holding one pumped frame back
    /// from upload until the playhead catches up to it.
    pub fn has_pending_pumped_frame(&self) -> bool {
        self.pending_pumped_frame.is_some()
    }

    /// Wall-clock time since the current pump started (T760 start
    /// tracking), or `None` when no pump start is being tracked.
    pub fn pump_elapsed(&self) -> Option<Duration> {
        self.pump_started_at.map(|started| started.elapsed())
    }

    /// Current pump throughput in frames per second, for status
    /// display / manual verification (T1403, PUMP-MIRROR-SPEC V-steps).
    ///
    /// `0.0` when no pump is running (paused, no/invalid source, pump
    /// start failed or died) — the pane is then on the one-frame grab
    /// path, see [`Self::pump_status_text`]. While a pump runs, the
    /// primary metric is the rate of frames `poll_pump` *applied*
    /// (successfully uploaded) over the trailing [`PUMP_FPS_WINDOW`],
    /// via [`fps_from_samples`] on the stamps recorded in `poll_pump`:
    /// that is the throughput the user actually sees, whereas the pump
    /// reader's own counters ([`crate::playback::PumpStats`], via
    /// `FramePump::stats()`) count frames *emitted* into the channel —
    /// including ones `poll_latest` later drains as stale — averaged
    /// over the pump's whole lifetime. The stats are still consulted
    /// for one bridge case: in the first [`PUMP_FPS_WINDOW`] after a
    /// pump starts, before two frames have been applied (so the
    /// window rate is undefined), the emitted count over the pane's
    /// monotonic `pump_started_at` elapsed stands in, so the readout
    /// does not sit at `0.0` while the first frames are held/queued.
    /// After that window a pump that applies nothing rates `0.0`.
    pub fn pump_frames_per_second(&self) -> f64 {
        let Some(pump) = self.pump.as_ref() else {
            return 0.0;
        };
        let sampled = fps_from_samples(&self.pump_frame_times, Instant::now());
        if sampled > 0.0 {
            return sampled;
        }
        if let Some(elapsed) = self.pump_elapsed() {
            let elapsed_sec = elapsed.as_secs_f64();
            if elapsed < PUMP_FPS_WINDOW && elapsed_sec > 0.0 {
                return pump.stats().frames_emitted as f64 / elapsed_sec;
            }
        }
        0.0
    }

    /// Whether the pump is *active* for status purposes (T1403): a
    /// pump is present and its latest *applied* frame is fresh
    /// (age `<` [`PUMP_FRAME_FRESH`], 2s; see
    /// [`pump_active_from_samples`]). Distinct from
    /// [`Self::is_pump_running`], which only reports that a pump
    /// process is alive: a live pump that has applied no frame yet —
    /// or none recently (stalled, or every frame still held ahead of
    /// the playhead) — is running but not active, and the status
    /// falls back to `Grab`.
    pub fn pump_is_active(&self) -> bool {
        pump_active_from_samples(
            self.pump.is_some(),
            &self.pump_frame_times,
            Instant::now(),
        )
    }

    /// Status text for the pump readout (T1403): exactly
    /// `Pump N.N fps` (one decimal, from
    /// [`Self::pump_frames_per_second`]) while [`Self::pump_is_active`],
    /// otherwise exactly `Grab` — the grabbed-still mode the pane is
    /// in whenever no pump is actively supplying frames (paused,
    /// grab fallback after pump failure/EOF, or no source).
    ///
    /// App wiring is a follow-up in `app.rs` (not done here): render
    /// it as its own label next to the status line, e.g. beside
    /// `ui.label(self.status_line.as_str())` in the bottom panel,
    /// `ui.label(self.preview.pump_status_text());` — a separate
    /// label rather than overwriting `status_line`, which carries
    /// transient action messages.
    pub fn pump_status_text(&self) -> String {
        pump_status_text_for(self.pump_is_active(), self.pump_frames_per_second())
    }

    /// Stamp one *applied* pumped frame at `now` (T1403) and prune
    /// stamps that have aged out of [`PUMP_FPS_WINDOW`] relative to
    /// it, keeping the vector bounded by roughly one window of frames.
    fn record_pump_frame_applied_at(&mut self, now: Instant) {
        self.pump_frame_times.push(now);
        self.prune_pump_frame_times(now);
    }

    fn prune_pump_frame_times(&mut self, now: Instant) {
        // Future stamps (none in the real flow, where stamps are
        // `Instant::now()` at upload) are kept; the age check only
        // runs for `t <= now`, so `duration_since` cannot panic.
        self.pump_frame_times
            .retain(|t| *t > now || now.duration_since(*t) < PUMP_FPS_WINDOW);
    }

    pub fn texture(&self) -> Option<&TextureHandle> {
        self.texture.as_ref()
    }

    pub fn texture_size(&self) -> Vec2 {
        Vec2::new(self.texture_size[0] as f32, self.texture_size[1] as f32)
    }

    /// The pool thumbnail texture uploaded by
    /// [`upload_thumbnail_rgba`], if any (T1828). Independent of the
    /// program frame texture ([`Self::texture`]): uploading or
    /// clearing one never touches the other.
    pub fn thumb_texture(&self) -> Option<&TextureHandle> {
        self.thumb_texture.as_ref()
    }

    /// Drop the pool thumbnail texture (T1828), leaving the program
    /// frame texture untouched. Safe to call when no thumbnail is
    /// uploaded.
    pub fn clear_thumbnail_texture(&mut self) {
        self.thumb_texture = None;
    }

    /// Raw RGBA of the latest successfully applied frame, for
    /// consumers that need pixel samples — colour scopes above all
    /// (T1653): `Some((pixels, width, height))` with
    /// `pixels.len() == width * height * 4` (8-bit RGBA, as grabbed/
    /// pumped, at the grabbed dims — the *cropped* dims when a crop
    /// is set (T2564), so scopes measure the cropped program output
    /// — no downscale), or `None` when no frame has
    /// been applied yet, after a source load/clear, or after the
    /// current texture was cleared by a failed/oversized frame (the
    /// retained buffer always describes the frame the texture is
    /// showing). Grab-path stills update it on every application;
    /// while the pump is playing it updates at most every
    /// [`FRAME_RGBA_PUMP_RETAIN_INTERVAL`] (see
    /// [`should_retain_pumped_frame`]), so it can lag the texture
    /// slightly during playback and is exact again on the next
    /// paused grab still. Exactly one frame is retained (~33MB at
    /// 4K); the slice is only valid until the next retained frame.
    pub fn frame_rgba(&self) -> Option<(&[u8], u32, u32)> {
        self.last_frame_rgba
            .as_ref()
            .map(|(rgba, width, height)| (rgba.as_slice(), *width, *height))
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn is_decoding(&self) -> bool {
        self.in_flight || self.pump_alive()
    }

    /// Frame index of the most recently spawned grab, if any (see the
    /// field docs; cleared by a source load/clear or a forced retry).
    pub fn last_grabbed_frame(&self) -> Option<i64> {
        self.last_grabbed_frame
    }

    /// Retain `rgba` (at `width`x`height`) as the
    /// [`Self::frame_rgba`] buffer (T1653): clones exactly the first
    /// `width*height*4` bytes (extra trailing bytes, which
    /// [`rgba_to_color_image`] truncates, are dropped so the flat
    /// buffer always matches its dims for scopes). Callers invoke
    /// this only after the frame was successfully applied (grab
    /// `poll` upload / pumped `poll_pump` upload), so the retained
    /// buffer never describes a frame that is not on screen; a
    /// buffer too short for the dims (unreachable after a successful
    /// conversion, which already validated it) leaves the previous
    /// retain untouched.
    fn retain_frame_rgba(&mut self, rgba: &[u8], width: u32, height: u32) {
        if let Some(expected) = expected_rgba_bytes(width, height) {
            if rgba.len() >= expected {
                self.last_frame_rgba = Some((rgba[..expected].to_vec(), width, height));
            }
        }
    }

    /// Pump-path retain, throttled (T1653): retain `rgba` and stamp
    /// `last_pump_retain` only when
    /// [`should_retain_pumped_frame`] says the
    /// [`FRAME_RGBA_PUMP_RETAIN_INTERVAL`] has elapsed — cloning a
    /// potentially ~33MB 4K buffer on every applied playback frame
    /// would be pure waste for a scopes readout. `now` is injected
    /// (the same stamp `poll_pump` records for throughput) so tests
    /// can drive the throttle without sleeping.
    fn retain_pumped_frame_rgba_at(
        &mut self,
        rgba: &[u8],
        width: u32,
        height: u32,
        now: Instant,
    ) {
        if should_retain_pumped_frame(self.last_pump_retain, now) {
            self.retain_frame_rgba(rgba, width, height);
            self.last_pump_retain = Some(now);
        }
    }

    /// Upload `image` as the current frame texture: the shared
    /// oversize guard + handle-reuse path used by both the grab worker
    /// results ([`Self::poll`]) and pumped frames (`poll_pump`), so the
    /// T665 guards apply identically to either source. Returns `true`
    /// on success (texture set/reused, error cleared); on an oversized
    /// frame drops the texture and records the error, returning
    /// `false`.
    fn upload_color_image(&mut self, ctx: &Context, image: ColorImage) -> bool {
        // Real guard (not egui's debug-only assert): never upload a
        // texture above the backend's per-side limit; surface it as an
        // error and drop any stale frame instead.
        let max_side = ctx.input(|i| i.max_texture_side);
        if let Some(err) = oversized_frame_error(image.size[0], image.size[1], max_side) {
            self.texture = None;
            self.texture_size = [0, 0];
            // Retained RGBA mirrors the texture clear (T1653): a
            // rejected frame was never applied, and the previously
            // retained frame is no longer on screen either.
            self.last_frame_rgba = None;
            self.last_error = Some(err);
            return false;
        }
        self.texture_size = [image.size[0] as u32, image.size[1] as u32];
        // Reuse the managed handle when one exists (`set`) instead of
        // allocating a new texture id every frame; load only first.
        if let Some(handle) = self.texture.as_mut() {
            handle.set(image, TextureOptions::LINEAR);
        } else {
            self.texture = Some(ctx.load_texture(
                "openreel-preview-frame",
                image,
                TextureOptions::LINEAR,
            ));
        }
        self.last_error = None;
        true
    }

    /// Install caller-supplied raw 8-bit RGBA as the program frame
    /// (T1974) — e.g. a LUT-graded clone from
    /// [`preview_frame_with_lut`], so the graded pixels are both shown
    /// and retained for [`Self::frame_rgba`] consumers. This is the
    /// program-slot counterpart of [`upload_thumbnail_rgba`] (T1828),
    /// reusing the program frame's own machinery
    /// ([`Self::upload_color_image`]): conversion via
    /// [`rgba_to_color_image`], the same backend oversize guard
    /// ([`oversized_frame_error`] against `max_texture_side`), the same
    /// `TextureOptions::LINEAR` load/`set` pattern, and the same fixed
    /// `"openreel-preview-frame"` texture name when the handle is first
    /// allocated.
    ///
    /// Validation happens before any mutation: zero or overflowing
    /// dimensions (checked `width * height * 4`, via
    /// [`expected_rgba_bytes`]), a buffer shorter than that count, or a
    /// frame over the backend's per-side texture limit all return
    /// `false` with `self` — the program texture, `texture_size`, the
    /// retained frame, the thumbnail slot, and the error state alike —
    /// left exactly as it was (unlike `upload_color_image`'s oversize
    /// path, which clears the texture and records the error; here the
    /// guard is checked up front, before the install, so a rejected
    /// caller-supplied frame never disturbs the frame on screen). A
    /// buffer longer than `width * height * 4` is accepted and
    /// truncated to one frame, exactly as [`rgba_to_color_image`] and
    /// [`upload_thumbnail_rgba`] treat extra trailing bytes. On success
    /// the existing handle is reused via `TextureHandle::set` (or
    /// allocated with `ctx.load_texture`), `texture_size` and the
    /// error state are updated like an applied grab/pump frame
    /// (`last_error` cleared), and the supplied pixels are retained via
    /// [`Self::retain_frame_rgba`] exactly as the grab path in
    /// [`Self::poll`] retains an applied still, so
    /// [`Self::frame_rgba`] returns this frame's bytes and dims. The
    /// free `set_program_frame_rgba` wrapper mirrors
    /// [`upload_thumbnail_rgba`]'s free-function seam.
    pub fn set_program_frame_rgba(
        &mut self,
        ctx: &egui::Context,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> bool {
        // Validate first, mutate never on failure (mirroring
        // `upload_thumbnail_rgba`): checked `width * height * 4`
        // (zero/overflowing dims have no expected size) and a short
        // buffer are both rejected before any handle is touched, so
        // the program frame on screen (and its retain) survives.
        let Some(expected) = expected_rgba_bytes(width, height) else {
            return false;
        };
        if rgba.len() < expected {
            return false;
        }
        // Same conversion as the grab/pump paths (it re-validates the
        // length above and truncates any trailing bytes).
        let image = match rgba_to_color_image(rgba, width, height) {
            Ok(image) => image,
            Err(_) => return false,
        };
        // Same real oversize guard as `upload_color_image`, checked
        // before the install (and before touching any state): never
        // hand egui a texture above the backend's per-side limit.
        let max_side = ctx.input(|i| i.max_texture_side);
        if oversized_frame_error(image.size[0], image.size[1], max_side).is_some() {
            return false;
        }
        self.texture_size = [image.size[0] as u32, image.size[1] as u32];
        // Same load/`set` pattern (name and `TextureOptions::LINEAR`)
        // as `upload_color_image`: reuse the managed handle when one
        // exists, allocate with the program frame's fixed name only
        // when it does not. The thumbnail slot is untouched.
        if let Some(handle) = self.texture.as_mut() {
            handle.set(image, TextureOptions::LINEAR);
        } else {
            self.texture = Some(ctx.load_texture(
                "openreel-preview-frame",
                image,
                TextureOptions::LINEAR,
            ));
        }
        // An applied program frame clears the error state, exactly as
        // `upload_color_image` does for grab/pump frames.
        self.last_error = None;
        // Retain exactly as the grab path in `poll` does after a
        // successful `upload_color_image` (one clone, trailing bytes
        // dropped), so `frame_rgba()` reflects the pixels just shown.
        self.retain_frame_rgba(rgba, width, height);
        true
    }

    /// Drain the frame channel (called internally by [`Self::ui`]; safe to
    /// call separately first): consume every queued message, applying the
    /// sequence check per message. While a grab is outstanding and nothing
    /// has arrived yet this schedules a repaint in 16 ms so the result
    /// lands promptly without busy-spinning.
    pub fn poll(&mut self, ctx: &Context) {
        let Some(rx) = self.rx.take() else {
            return;
        };
        let mut keep_rx = true;
        let mut received_any = false;
        loop {
            match rx.try_recv() {
                Ok(msg) => {
                    received_any = true;
                    keep_rx = false;
                    self.in_flight = false;
                    self.grab_cancel = None;
                    let FrameMessage { seq, result, rgba } = msg;
                    let expected = self.pending_seq.take();
                    if expected == Some(seq) {
                        match result {
                            Ok(image) => {
                                // Oversize guard + handle reuse live in
                                // `upload_color_image` (shared with the
                                // pump path); its return is already
                                // reflected in texture/error state.
                                let (width, height) =
                                    (image.size[0] as u32, image.size[1] as u32);
                                let applied = self.upload_color_image(ctx, image);
                                // Grab-path retain (T1653): every
                                // successfully applied still's RGBA is
                                // kept for `frame_rgba`/scopes — the
                                // paused case scopes are read in. One
                                // clone per grab is acceptable (grabs
                                // are one-off ffmpeg spawns, not a
                                // per-frame playback clone); a rejected
                                // (oversized) upload retains nothing
                                // and `upload_color_image` already
                                // cleared any previous retain.
                                if applied {
                                    match rgba {
                                        Some(rgba) => {
                                            self.retain_frame_rgba(&rgba, width, height)
                                        }
                                        // A buffer-less application (only
                                        // possible for a hand-built
                                        // message; the worker always
                                        // sends one) cannot be retained
                                        // faithfully, so drop the stale
                                        // retain rather than mismatch it
                                        // against the new texture.
                                        None => self.last_frame_rgba = None,
                                    }
                                }
                            }
                            Err(e) => {
                                // Clear the previous texture so a stale frame
                                // is not shown as if it were the frame at the
                                // current (failed) playhead; the placeholder
                                // ("Frame unavailable") takes its place.
                                // The retained RGBA mirrors the clear (T1653).
                                self.texture = None;
                                self.texture_size = [0, 0];
                                self.last_frame_rgba = None;
                                self.last_error = Some(e);
                            }
                        }
                    }
                    // Drain any further queued messages (normally none:
                    // one send per spawn); a later message's seq will not
                    // match `pending_seq` (already taken) and is ignored.
                }
                Err(TryRecvError::Empty) => {
                    if !received_any {
                        ctx.request_repaint_after(Duration::from_millis(16));
                    }
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    keep_rx = false;
                    self.in_flight = false;
                    self.grab_cancel = None;
                    if self.pending_seq.take().is_some() {
                        self.texture = None;
                        self.texture_size = [0, 0];
                        // Retained RGBA mirrors the texture clear (T1653).
                        self.last_frame_rgba = None;
                        self.last_error = Some(
                            "preview frame grab thread ended without a result".to_string(),
                        );
                    }
                    break;
                }
            }
        }
        if keep_rx {
            self.rx = Some(rx);
        }
    }

    /// Playback `dt` from the newest egui input-clock sample: diff against
    /// the previous frame's sample (stored in the pane) and re-anchor.
    /// Called once per [`Self::ui`] frame, playing or not — anchoring
    /// while paused is what keeps the first `dt` after pressing Play
    /// small instead of spanning the whole pause.
    fn delta_from_input_time(&mut self, now_sec: f64) -> f64 {
        let dt = input_time_dt(self.prev_input_time, now_sec);
        self.prev_input_time = if now_sec.is_finite() {
            Some(now_sec)
        } else {
            None
        };
        dt
    }

    /// Start a pump for the current source at the current playhead
    /// (config from [`pump_config_for_with_crop_and_effects`] over
    /// the pane's current crop ([`Self::grab_crop`]) and
    /// [`Self::effects`]: source path, cropped dims capped, `fps` =
    /// transport frame rate, start at the playhead, and the
    /// crop+effects `vf_chain` when they yield one, so pumped frames
    /// are cropped/effected like grabbed stills),
    /// using [`ffmpeg_path`]. On success records the pacing start
    /// tracking (start playhead + wall-clock instant, T760) and clears
    /// any held frame; on failure records the error and
    /// suppresses retries for `PUMP_RETRY_SEC` of playhead time, so the
    /// caller falls back to the grab path. Returns whether a pump is
    /// now running.
    fn start_pump(&mut self) -> bool {
        let Some(source) = self.source.clone() else {
            return false;
        };
        if source.width == 0 || source.height == 0 || source.path.as_os_str().is_empty() {
            return false;
        }
        let grab_crop = self.grab_crop();
        let grab_chroma = self.grab_chroma_key();
        let config = pump_config_for_with_crop_chroma_and_effects(
            &source,
            self.transport.playhead_sec,
            self.transport.frame_rate,
            grab_crop.as_ref(),
            grab_chroma.as_ref(),
            &self.effects,
        );
        // Timeline origin for pacing (T760): frames from this pump get
        // timeline pts = this start playhead + frame.pts_sec.
        let pump_start_sec = sanitize_sec(config.start_sec);
        let ffmpeg = ffmpeg_path();
        match FramePump::start(config, ffmpeg.as_os_str()) {
            Ok(pump) => {
                self.pump = Some(pump);
                self.pump_start_playhead_sec = Some(pump_start_sec);
                self.pump_started_at = Some(Instant::now());
                self.pending_pumped_frame = None;
                // Fresh stream, fresh throughput samples (T1403).
                self.pump_frame_times.clear();
                // Fresh stream, fresh retain throttle (T1653): the
                // first pumped frame retains immediately.
                self.last_pump_retain = None;
                // Fresh stream, fresh delivered-matte fingerprint
                // (T2621).
                self.last_pumped_masks_fingerprint = None;
                // Fresh stream, fresh delivered-sectors fingerprint
                // (T2725).
                self.last_pumped_hsl_sectors_fingerprint = None;
                // Fresh stream, fresh delivered-warp fingerprint
                // (T2752).
                self.last_pumped_warp_fingerprint = None;
                self.pump_suppress_until_sec = None;
                true
            }
            Err(e) => {
                self.clear_pump_pacing_state();
                self.last_error = Some(format!("playback pump failed to start: {e}"));
                self.suppress_pump_retry();
                false
            }
        }
    }

    /// Drain the pump's newest frame (if any), pace it against the
    /// transport playhead (T760), and upload it if due via
    /// [`Self::upload_color_image`]. A frame's timeline pts is the
    /// tracked pump start playhead (`pump_start_playhead_sec`, falling
    /// back to the pump config's `start_sec`) plus `frame.pts_sec`;
    /// [`pump_frame_timing`] then decides (tolerances in frames):
    ///
    /// - `Upload` (within +1.5/-4 frames of the playhead): upload now,
    ///   superseding any older held frame.
    /// - `Hold` (ahead by >1.5 frames): buffer the frame in the single
    ///   `pending_pumped_frame` slot and upload nothing for it yet (the
    ///   previous texture stays on screen). If an older held frame has
    ///   just become due, upload that instead and hold the new frame; if
    ///   the older held frame is still ahead it is kept (it is due
    ///   sooner) and the newer ahead frame is dropped; if the older
    ///   held frame is stale, the new frame replaces it.
    /// - `Drop` (behind by >4 frames): discard the frame and any older
    ///   held frame with it (`poll_latest` has already dropped stale
    ///   channel frames, so this only fires when decode fell behind).
    ///
    /// With no fresh frame, a held frame is re-evaluated against the
    /// current playhead: uploaded when due, kept while ahead, discarded
    /// when stale. Returns `true` when the pump path is in use this
    /// frame (pump still alive afterwards — including "just started, no
    /// frame yet" and held/dropped frames, which suppress a competing
    /// grab); `false` when there is no pump or it died/failed this poll,
    /// in which case the caller falls back to the grab path for the
    /// still at the current playhead. A delivered frame aligns the grab
    /// trackers to the current playhead, so a pump that dies right after
    /// delivering does not trigger a redundant grab that could clear
    /// its frame — but only honestly (T1301): the alignment stamps the
    /// current effects fingerprint only when this pump's vf
    /// fingerprint matches it (see
    /// [`PreviewPane::align_grab_trackers_to_current`]), and clears the
    /// trackers on a mismatch so an effected re-grab can still fire.
    /// Death (EOF/error) reaps the pump, clears the pacing
    /// state, suppresses restarts briefly, and surfaces ffmpeg's stderr
    /// tail when no frame arrived to show.
    fn poll_pump(&mut self, ctx: &Context) -> bool {
        let (fresh_frame, alive, width, height, config_start_sec, pump_vf_fingerprint) = {
            let Some(pump) = self.pump.as_mut() else {
                return false;
            };
            let frame = pump.poll_latest();
            let alive = pump.is_alive();
            let config = pump.config();
            (
                frame,
                alive,
                config.width,
                config.height,
                config.start_sec,
                config.vf_chain_fingerprint(),
            )
        };
        let had_frame = fresh_frame.is_some();
        let playhead_sec = sanitize_sec(self.transport.playhead_sec);
        let origin_sec = self
            .pump_start_playhead_sec
            .unwrap_or_else(|| sanitize_sec(config_start_sec));
        let timeline_pts = |frame: &PumpedFrame| origin_sec + sanitize_sec(frame.pts_sec);
        let fps = self.transport.frame_rate;

        // Pacing (T760): choose at most one frame to upload this poll and
        // maintain the single held-frame slot.
        let pending = self.pending_pumped_frame.take();
        let mut candidate: Option<PumpedFrame> = None;
        match fresh_frame {
            Some(frame) => {
                match pump_frame_timing(timeline_pts(&frame), playhead_sec, fps) {
                    PumpFrameAction::Upload => {
                        // Newest due frame wins; a held older frame is
                        // superseded (already taken, not restored).
                        candidate = Some(frame);
                    }
                    PumpFrameAction::Hold => match pending {
                        Some(held) => {
                            match pump_frame_timing(timeline_pts(&held), playhead_sec, fps) {
                                PumpFrameAction::Upload => {
                                    // The held frame is due now: show it,
                                    // and hold the newer ahead frame.
                                    candidate = Some(held);
                                    self.pending_pumped_frame = Some(frame);
                                }
                                PumpFrameAction::Hold => {
                                    // Both ahead: the held frame is closer
                                    // to the playhead (due sooner), so keep
                                    // it and drop the newer ahead frame.
                                    self.pending_pumped_frame = Some(held);
                                }
                                PumpFrameAction::Drop => {
                                    // Held frame went stale while the new
                                    // one raced ahead: replace it.
                                    self.pending_pumped_frame = Some(frame);
                                }
                            }
                        }
                        None => {
                            self.pending_pumped_frame = Some(frame);
                        }
                    },
                    PumpFrameAction::Drop => {
                        // Behind the playhead by >4 frames: drop the fresh
                        // frame and the older held frame with it.
                    }
                }
            }
            None => {
                if let Some(held) = pending {
                    match pump_frame_timing(timeline_pts(&held), playhead_sec, fps) {
                        PumpFrameAction::Upload => {
                            candidate = Some(held);
                        }
                        PumpFrameAction::Hold => {
                            self.pending_pumped_frame = Some(held);
                        }
                        PumpFrameAction::Drop => {}
                    }
                }
            }
        }

        let mut delivered = false;
        let mut upload_failed = false;
        if let Some(mut frame) = candidate {
            // Visibility matte (T2621): pumped frames carry their
            // CPU `rgba` (`PumpedFrame::rgba`), so live playback is
            // matted here — rasterised at this frame's timeline pts
            // (pump origin + `pts_sec`, the same clock as pacing)
            // and multiplied in before conversion, retain, and
            // upload alike, exactly as grabbed stills are matted on
            // the grab worker. No masks -> fingerprint 0, untouched.
            let frame_time_sec = timeline_pts(&frame);
            let masks_fingerprint_used =
                self.apply_pane_masks_at(&mut frame.rgba, width, height, frame_time_sec);
            // Per-hue-sector HSL (T2725): pumped frames are
            // sector-graded here from their CPU `rgba`, after the
            // matte (disjoint channels — alpha vs colour — so the
            // order is the grab worker's masks-then-sectors order)
            // and before conversion, retain, and upload alike,
            // exactly as grabbed stills are sector-graded on the
            // grab worker. No sectors -> fingerprint 0, untouched.
            // Above [`HSL_SECTORS_PUMP_EXACT_MAX_WIDTH`] the stage
            // is the generated-LUT bound (see
            // [`apply_preview_hsl_stage_bounded`]).
            let hsl_sectors_fingerprint_used =
                self.apply_pane_hsl_sectors_bounded(&mut frame.rgba, width, height);
            // Warp stabilization (T2752): pumped frames are warped
            // here from their CPU `rgba`, after the matte and the
            // sector grade (matte first in source space, warp last
            // as the output-space resample — see the warp section
            // docs) and before conversion, retain, and upload
            // alike, exactly as grabbed stills are warped on the
            // grab worker. No analysis -> fingerprint 0, untouched.
            // Above [`WARP_PUMP_MAX_WIDTH`] the warp is skipped
            // (fingerprint 0, so the pause still re-grabs warped).
            let warp_fingerprint_used =
                self.apply_pane_warp_at(&mut frame.rgba, width, height, frame_time_sec);
            match rgba_to_color_image(&frame.rgba, width, height) {
                Ok(image) => {
                    delivered = self.upload_color_image(ctx, image);
                    upload_failed = !delivered;
                }
                Err(e) => {
                    self.last_error = Some(e);
                    upload_failed = true;
                }
            }
            if delivered {
                // Throughput bookkeeping (T1403): stamp the frame at
                // upload time — held/dropped frames never reach here,
                // and a held frame stamps when it is finally applied.
                let now = Instant::now();
                self.record_pump_frame_applied_at(now);
                // Pump-path retain (T1653), throttled: cloning the
                // frame's RGBA (potentially ~33MB at 4K) for
                // `frame_rgba`/scopes on *every* applied playback
                // frame would hurt the playback hot path, while
                // scopes only need a recent frame — so retain at
                // most every `FRAME_RGBA_PUMP_RETAIN_INTERVAL`
                // (the grab path retains the exact paused still).
                self.retain_pumped_frame_rgba_at(&frame.rgba, width, height, now);
                // Record the matte this frame was delivered with
                // (T2621) before aligning, so a later pause-branch
                // alignment stamps the delivered fingerprint.
                self.last_pumped_masks_fingerprint = Some(masks_fingerprint_used);
                // Record the sector grade this frame was delivered
                // with (T2725) before aligning, likewise.
                self.last_pumped_hsl_sectors_fingerprint = Some(hsl_sectors_fingerprint_used);
                // Record the warp this frame was delivered with
                // (T2752) before aligning, likewise.
                self.last_pumped_warp_fingerprint = Some(warp_fingerprint_used);
                self.align_grab_trackers_to_current(
                    pump_vf_fingerprint,
                    Some(masks_fingerprint_used),
                    Some(hsl_sectors_fingerprint_used),
                    Some(warp_fingerprint_used),
                );
            }
        }
        if !alive {
            // EOF or decode error: reap it so no zombie twice-decides,
            // suppress an immediate respawn, and (when nothing was
            // delivered) surface why before the grab fallback runs.
            let tail = match self.pump.take() {
                Some(mut pump) => {
                    pump.stop();
                    pump.stderr_tail()
                }
                None => String::new(),
            };
            self.clear_pump_pacing_state();
            self.suppress_pump_retry();
            if !delivered && !had_frame && !tail.is_empty() {
                self.last_error = Some(format!("playback pump ended: {tail}"));
            }
            return false;
        }
        if upload_failed {
            // A frame the pane can never display (bad size / oversized
            // for this backend): stop rather than rejecting every
            // pumped frame, and let the grab path report the still.
            // (`stop_pump` also clears the pacing state.)
            self.stop_pump();
            self.suppress_pump_retry();
            return false;
        }
        should_use_pump(
            self.effective_playing(),
            self.has_valid_source(),
            self.pump_alive(),
        )
    }

    /// Synchronise pump lifecycle with the transport — the single
    /// decision point used by [`Self::tick`] (with the tick's `dt` as
    /// `expected_advance_sec`) and, when the transport bar changed
    /// `playing`/the playhead (T2268), by [`Self::ui`] after its
    /// transport bar (with `0.0`); an unchanged bar needs no second
    /// sync because effects/source cannot change mid-`ui`. Returns
    /// `true` if the pump path supplies this frame (caller must not
    /// also spawn a grab); `false` to fall back to the grab path.
    ///
    /// - Effectively paused (neither `transport.playing` nor the T860
    ///   external mirror; see [`Self::effective_playing`]) / no valid
    ///   source: stop the pump, keeping the last
    ///   texture, and clear any pacing-held frame (T760). Unless the
    ///   playhead jumped (step/scrub while
    ///   pausing), the grab trackers are aligned to the playhead so
    ///   the paused still-grab does not replace the kept frame; after
    ///   a jump they stay stale and the grab fires at the new time.
    ///   The alignment is honest (T1301): it stamps the current
    ///   effects fingerprint only when the stopped pump's vf
    ///   fingerprint matches it, and clears the trackers (grab fires
    ///   under the current chain) on a mismatch.
    /// - Playing with a pump and a seek/step jump: stop + restart at
    ///   the new playhead (also re-arms a suppressed/dead pump), clearing
    ///   any pacing-held frame for the old position (T760).
    /// - Playing with a pump whose running config no longer matches
    ///   the wanted config — source path, size, fps, loop mode, or the
    ///   effects `vf_chain` fingerprint (T1301; see
    ///   [`pump_config_needs_restart`], e.g. after
    ///   [`PreviewPane::set_effects`] changed the visible chain):
    ///   stop + restart at the playhead under the new config (also
    ///   re-arms a suppressed pump, like a seek). Source *replacement*
    ///   itself is already handled by `load_source`/`clear_source`
    ///   stopping the pump; this covers in-place drift of the wanted
    ///   config while a pump is running. `start_sec` is excluded from
    ///   the comparison, so normal playhead advance never restarts.
    /// - Playing without a (live) pump: start one at the playhead,
    ///   unless retry-suppressed (see `PUMP_RETRY_SEC`).
    fn sync_pump(&mut self, ctx: &Context, expected_advance_sec: f64) -> bool {
        let playhead = sanitize_sec(self.transport.playhead_sec);
        let fps = self.transport.frame_rate;
        let seek_detected = pump_seek_detected(
            self.last_seen_playhead,
            playhead,
            expected_advance_sec,
            fps,
        );

        if !self.effective_playing() || !self.has_valid_source() {
            // Capture the kept texture's pump fingerprint *before*
            // stopping it: `stop_pump` drops the config, and the
            // alignment below may only stamp the current effects
            // fingerprint when this pump really ran under it (T1301).
            let pumped_vf_fingerprint = self
                .pump
                .as_ref()
                .map(|pump| pump.config().vf_chain_fingerprint());
            if let Some(pumped_vf_fingerprint) = pumped_vf_fingerprint {
                // Capture the delivered matte fingerprint *before*
                // `stop_pump` clears it with the pacing state (T2621):
                // the kept texture was matted under those masks, not
                // necessarily the current ones.
                let delivered_masks_fingerprint = self.last_pumped_masks_fingerprint;
                // Likewise the delivered sector grade (T2725).
                let delivered_hsl_sectors_fingerprint =
                    self.last_pumped_hsl_sectors_fingerprint;
                // Likewise the delivered warp (T2752).
                let delivered_warp_fingerprint = self.last_pumped_warp_fingerprint;
                self.stop_pump();
                if !seek_detected {
                    self.align_grab_trackers_to_current(
                        pumped_vf_fingerprint,
                        delivered_masks_fingerprint,
                        delivered_hsl_sectors_fingerprint,
                        delivered_warp_fingerprint,
                    );
                }
            }
            // Pause (or losing the source) drops any pacing-held frame.
            self.clear_pump_pacing_state();
            self.pump_suppress_until_sec = None;
            self.last_seen_playhead = Some(playhead);
            return false;
        }

        // T1301: a running pump whose config no longer matches the
        // wanted one (built at the current playhead with the pane's
        // current effects) must restart too — most importantly when
        // `set_effects` changed the visible chain, which changes the
        // wanted `vf_chain_fingerprint` vs the running pump's, while
        // `start_sec` (excluded in `pump_config_needs_restart`) keeps
        // normal playhead advance from restarting every tick.
        let grab_crop = self.grab_crop();
        let grab_chroma = self.grab_chroma_key();
        let config_changed = self.pump.as_ref().is_some_and(|pump| {
            self.source.as_ref().is_some_and(|source| {
                let want = pump_config_for_with_crop_chroma_and_effects(
                    source,
                    playhead,
                    fps,
                    grab_crop.as_ref(),
                    grab_chroma.as_ref(),
                    &self.effects,
                );
                pump_config_needs_restart(&want, pump.config())
            })
        });
        if pump_needs_restart(
            self.pump.is_some(),
            self.last_seen_playhead,
            playhead,
            expected_advance_sec,
            fps,
        ) || config_changed
        {
            self.stop_pump();
        }
        if seek_detected || config_changed {
            // A fresh position (or a fresh wanted config, T1301)
            // re-arms even a suppressed pump, and drops any
            // pacing-held frame timed for the old position/config
            // (T760); `start_pump` below re-tracks pacing for the new
            // pump. (`stop_pump` above already cleared pacing when it
            // ran; this also covers a seek with no pump present.)
            self.clear_pump_pacing_state();
            self.pump_suppress_until_sec = None;
        }

        if self.pump.is_none() {
            if self.pump_suppressed() {
                self.last_seen_playhead = Some(playhead);
                return false;
            }
            if !self.start_pump() {
                self.last_seen_playhead = Some(playhead);
                return false;
            }
        }

        let used = self.poll_pump(ctx);
        self.last_seen_playhead = Some(sanitize_sec(self.transport.playhead_sec));
        used
    }

    /// Advance playback by `dt_sec` (drive this once per frame while
    /// playing; [`Self::ui`] does so from the input-clock diff — see
    /// `delta_from_input_time`). `ctx` is threaded through to the
    /// texture-upload path, the one-in-flight grab machinery (repaint
    /// requests), and pump synchronisation.
    ///
    /// When paused the playhead does not move, but the pump is still
    /// synchronised (an external pause/step/seek stops it; see
    /// `sync_pump`). With only the T860 external mirror playing
    /// (`transport.playing == false`), the playhead likewise does not
    /// move here — advancement is caller-driven (the embedder copies
    /// its canonical playhead in) — but the pump is synchronised as
    /// playing (with `dt_sec` as the expected advance), so it
    /// starts/keeps/restarts and supplies frames. When pane-owned
    /// playing it delegates to
    /// [`TransportState::tick`] (which pauses at the end of a known
    /// duration), then synchronises the pump at the new playhead:
    /// while a pump is alive this frame's display comes from
    /// `poll_latest` and no grab is spawned; otherwise it requests a
    /// grab only if the playhead crossed into a new frame since the
    /// last spawned grab ([`should_grab`], pump fallback), still
    /// respecting the one-in-flight limit so frames are coalesced —
    /// never queued — while a grab is outstanding. On the tick that
    /// pauses at the end the pump is stopped and the end-of-media
    /// playhead remains eligible for a final grab (subject to that
    /// same in-flight limit). While still playing (with a valid
    /// source) a repaint is requested so the loop keeps running in
    /// reactive (eframe) mode.
    pub fn tick(&mut self, dt_sec: f64, ctx: &Context) {
        if !self.transport.playing {
            // Pane-owned playback is off, so the pane must not advance
            // the playhead here. In external-only mode (T860 mirror set,
            // transport paused) the caller has already advanced/copied
            // the playhead over this tick's wall interval, so that
            // interval (`dt_sec`, the egui-clock diff when driven via
            // `ui`) is the expected advance for pump seek detection —
            // a caller seek/loop/rate jump beyond tolerance still
            // restarts the pump at the new playhead. Fully paused
            // keeps the historic expected advance of `0.0`.
            let expected_advance_sec = if self.external_playing {
                dt_sec
            } else {
                0.0
            };
            self.sync_pump(ctx, expected_advance_sec);
            return;
        }
        self.transport.tick(dt_sec);
        if !self.transport.playing {
            // End of a known duration reached this tick: stop the
            // pump (keeping its last texture) and fall back to the
            // grab path for the exact end still below.
            self.stop_pump();
            self.pump_suppress_until_sec = None;
            self.last_seen_playhead = Some(sanitize_sec(self.transport.playhead_sec));
            if should_grab(
                self.transport.playhead_sec,
                self.last_grabbed_frame,
                self.transport.frame_rate,
            ) {
                self.request_frame_if_needed(ctx);
            }
            return;
        }
        let pump_used = self.sync_pump(ctx, dt_sec);
        if !pump_used
            && should_grab(
                self.transport.playhead_sec,
                self.last_grabbed_frame,
                self.transport.frame_rate,
            )
        {
            self.request_frame_if_needed(ctx);
        }
        if self.transport.playing
            && self
                .source
                .as_ref()
                .is_some_and(|s| s.width > 0 && s.height > 0)
        {
            ctx.request_repaint();
        }
    }

    /// Pre-spawn dimension guard for one-shot grabs (T970): returns
    /// `true` when the grab must not spawn — zero dimensions record an
    /// "invalid frame size" error, dimensions/bytes over
    /// [`MAX_GRAB_DIMENSION`]/[`MAX_GRAB_BYTES`] (see
    /// [`grab_frame_too_large`]) record the oversized error
    /// ([`grab_frame_oversized_error`]). On rejection the attempted-key
    /// and grabbed-frame trackers are set exactly as `spawn_grab` sets
    /// them, so a failing size is not re-evaluated (or re-reported)
    /// every frame until the playhead crosses a frame boundary or a
    /// forced retry clears the trackers.
    fn reject_unusable_grab_dims(
        &mut self,
        width: u32,
        height: u32,
        key: &RequestKey,
    ) -> bool {
        let error = if width == 0 || height == 0 {
            Some(format!("invalid frame size {width}x{height}"))
        } else if grab_frame_too_large(width, height) {
            Some(grab_frame_oversized_error(width, height))
        } else {
            None
        };
        let Some(error) = error else {
            return false;
        };
        self.last_attempted_key = Some(key.clone());
        self.last_grabbed_frame = Some(frame_index(
            self.transport.playhead_sec,
            self.transport.frame_rate,
        ));
        self.last_error = Some(error);
        true
    }

    /// Spawn a grab for the current playhead if the source is valid, no grab
    /// is in flight, the playhead is in a different frame than the last
    /// spawned grab ([`should_grab`] — this also covers paused scrub/step
    /// moves), and this exact frame was not already attempted. (Both checks
    /// are on the *attempted* frame, so a failing ffmpeg is not retried
    /// every frame — cross a frame boundary or call
    /// [`Self::request_frame_now`] to retry.) While the pump path is
    /// supplying this frame ([`should_use_pump`]) no grab is spawned;
    /// this is also the fallback used when the pump is absent/dead.
    /// Zero/oversized source dimensions are rejected pre-spawn via
    /// `reject_unusable_grab_dims` (T970) and record `last_error`
    /// instead of spawning.
    pub fn request_frame_if_needed(&mut self, ctx: &Context) {
        if should_use_pump(
            self.effective_playing(),
            self.has_valid_source(),
            self.pump_alive(),
        ) {
            return;
        }
        if self.in_flight {
            return;
        }
        // Cheap checks first, on borrowed state: only clone the fields the
        // spawn actually needs once a grab is warranted.
        if !should_grab(
            self.transport.playhead_sec,
            self.last_grabbed_frame,
            self.transport.frame_rate,
        ) {
            return;
        }
        let Some(source) = self.source.as_ref() else {
            return;
        };
        let key = request_key(
            source,
            self.transport.playhead_sec,
            self.transport.frame_rate,
            effects_fingerprint_local(&self.effects),
            crop_fingerprint_local(self.grab_crop().as_ref()),
            chroma_fingerprint_local(self.grab_chroma_key().as_ref()),
            masks_fingerprint_local(&self.masks),
            hsl_sectors_fingerprint_local(self.grab_hsl_sectors().as_ref()),
            warp_analysis_fingerprint_local(self.warp_analysis.as_ref()),
        );
        if self.last_attempted_key.as_ref() == Some(&key) {
            return;
        }
        let (path, width, height) = (source.path.clone(), source.width, source.height);
        // T970: pre-spawn guard — zero dims are invalid and dims/bytes
        // over the grab caps are oversized; neither may spawn a grab
        // thread or ffmpeg (recorded in `last_error` + trackers).
        if self.reject_unusable_grab_dims(width, height, &key) {
            return;
        }
        self.spawn_grab(ctx, path, width, height, key);
    }

    /// Force a fresh grab at the current playhead (e.g. a Retry button):
    /// clears both the attempted-position key and the grabbed-frame
    /// tracker so neither dedupe blocks the retry. (If a grab is already
    /// in flight the request is dropped by the one-in-flight check, and
    /// the cleared tracker simply re-grabs once it lands.) A running
    /// pump is stopped first (and its restart briefly suppressed) so
    /// the forced grab is not immediately superseded by pumped frames.
    pub fn request_frame_now(&mut self, ctx: &Context) {
        self.last_attempted_key = None;
        self.last_grabbed_frame = None;
        if self.pump.is_some() {
            self.stop_pump();
            self.suppress_pump_retry();
        }
        self.request_frame_if_needed(ctx);
    }

    fn spawn_grab(
        &mut self,
        ctx: &Context,
        path: PathBuf,
        width: u32,
        height: u32,
        key: RequestKey,
    ) {
        // T970: belt-and-braces pre-spawn guard (the request path above
        // already checks): never spawn the worker thread — and so never
        // ffmpeg — for zero/oversized dimensions, whatever the caller.
        if self.reject_unusable_grab_dims(width, height, &key) {
            return;
        }
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        let (tx, rx): (Sender<FrameMessage>, Receiver<FrameMessage>) = channel();
        self.rx = Some(rx);
        let cancel = Arc::new(AtomicBool::new(false));
        self.grab_cancel = Some(cancel.clone());
        self.in_flight = true;
        self.pending_seq = Some(seq);
        self.last_attempted_key = Some(key);
        self.last_error = None;
        self.last_grabbed_frame = Some(frame_index(
            self.transport.playhead_sec,
            self.transport.frame_rate,
        ));

        let time_sec = self.transport.playhead_sec;
        // T1223: effects-aware still grab. When the pane's effects
        // yield a visible chain, clone them for the worker and grab
        // through the timed effects implementation (the one behind
        // [`grab_frame_rgba_with_effects`], keeping this path's
        // timeout + cancellation); empty/invisible effects keep the
        // exact existing crop-timed path (and its baseline argv).
        let grab_effects: Vec<crate::effects::EffectState> =
            if crate::effects::ffmpeg_filter_chain(&self.effects).is_some() {
                self.effects.clone()
            } else {
                Vec::new()
            };
        // T2564: the pane crop is consumed here (was hardcoded `None`,
        // UV-paint-only): the timed grabs crop before scaling to the
        // *cropped* dims (see `cropped_grab_dims`), so the texture and
        // the retained RGBA/scopes are cropped pixels at cropped dims.
        // No/identity crop yields `(None, width, height)` — exactly the
        // pre-T2564 baseline argv. The worker converts at the grabbed
        // dims; `poll` retains at the image's own size.
        let (grab_crop, grab_width, grab_height) =
            cropped_grab_dims(self.crop.as_ref(), width, height);
        // T2617: the pane chroma key is consumed here too, spliced
        // after the crop and before the scale (see
        // `build_frame_args_with_crop_chroma_effects_os`); no
        // key/disabled/malformed yields the baseline argv.
        let grab_chroma = self.grab_chroma_key();
        // T2621: the pane visibility masks are consumed here too —
        // not as an ffmpeg filter (the matte is CPU alpha work with
        // no second input to merge) but post-grab on the worker
        // thread, mirroring the effects/chroma spawn-time snapshots
        // above: clone the masks (remapped from full-frame fractions
        // onto the grabbed/crop plane, see `remap_masks_for_crop`)
        // for the worker, which rasterises them at `time_sec` and
        // multiplies the matte into the grabbed RGBA before
        // conversion — so the texture `poll` uploads and the RGBA it
        // retains are matted identically, at the grabbed frame's
        // time even if the playhead moves while the grab is in
        // flight. No rasterizable masks (fingerprint 0) clone
        // nothing and the worker takes the exact baseline path.
        let grab_masks = if masks_fingerprint_local(&self.masks) == 0 {
            Vec::new()
        } else {
            remap_masks_for_crop(&self.masks, grab_crop.as_ref(), width, height)
        };
        // T2725: the pane HSL sectors are consumed here too —
        // also CPU work post-grab on the worker thread (no ffmpeg
        // per-sector filter), mirroring the masks spawn-time
        // snapshot above: clone the effective sectors for the
        // worker, which sector-grades the grabbed RGBA after the
        // matte and before conversion — so the texture `poll`
        // uploads and the RGBA it retains are graded identically,
        // under the sectors at spawn time even if they change
        // while the grab is in flight (the cleared trackers then
        // supersede with a fresh grab). No sectors (fingerprint
        // 0) snapshot nothing and the worker takes the exact
        // baseline path. The stage runs with an identity grade:
        // the pane carries no `ColorGradeState` (the app's T2577
        // block owns the scalar grade over the retained frame),
        // so this is sectors-only — see [`apply_preview_hsl_stage`]
        // for the scalar-zeroing contract a graded caller gets.
        let grab_hsl_sectors = self.grab_hsl_sectors();
        // T2752: the pane warp analysis is consumed here too —
        // also CPU work post-grab on the worker thread (no per-frame
        // ffmpeg argv), mirroring the sectors spawn-time snapshot
        // above: clone the effective analysis for the worker, which
        // plans ([`WarpAnalysisData::transform_at`] at this grab's
        // `time_sec`, on the grabbed dims) and applies the warp
        // after the matte and the sector grade, before conversion —
        // so the texture `poll` uploads and the RGBA it retains are
        // the same warped pixels, under the analysis at spawn time
        // even if it changes while the grab is in flight (the
        // cleared trackers then supersede with a fresh grab). No
        // effective analysis (fingerprint 0) snapshots nothing and
        // the worker takes the exact baseline path. An active crop
        // (`grab_crop` present) skips the warp even with an
        // analysis: the grabbed pixels are already the cropped
        // plane and the full-frame source the sampler needs was
        // discarded by the crop filter (audit §3 STOP-reject).
        let grab_warp_analysis = self.grab_warp_analysis();
        // `Builder::spawn` (not `thread::spawn`) so an OS refusal to start
        // the thread is a recoverable error below instead of a panic that
        // would leave the pane stuck `in_flight` with no consumer.
        let spawn_result = std::thread::Builder::new()
            .name("openreel-preview-grab".to_string())
            .spawn(move || {
                let grabbed = if grab_effects.is_empty() {
                    grab_frame_rgba_with_crop_timed(
                        &ffmpeg_path(),
                        &path,
                        time_sec,
                        grab_width,
                        grab_height,
                        grab_crop.as_ref(),
                        grab_chroma.as_ref(),
                        FFMPEG_GRAB_TIMEOUT,
                        Some(&cancel),
                    )
                } else {
                    grab_frame_rgba_with_effects_timed(
                        &ffmpeg_path(),
                        &path,
                        time_sec,
                        grab_width,
                        grab_height,
                        grab_crop.as_ref(),
                        grab_chroma.as_ref(),
                        &grab_effects,
                        FFMPEG_GRAB_TIMEOUT,
                        Some(&cancel),
                    )
                }
                // Keep the raw RGBA buffer alongside the converted
                // image (T1653): this is the grab path's one seam
                // where the buffer exists, and `poll` retains it for
                // `frame_rgba`/scopes on successful application
                // instead of it being dropped here after conversion.
                // The buffer is *moved* through the channel (no extra
                // copy on this thread); `poll`'s retain clones it
                // once, one-off per grab.
                .map(|mut rgba| {
                    // Visibility matte (T2621): multiply the
                    // rasterised masks (at this grab's `time_sec`)
                    // into the raw RGBA before conversion, so the
                    // `ColorImage` and the retained buffer `poll`
                    // keeps are the same matted pixels. Empty
                    // `grab_masks` (no rasterizable masks) skips this
                    // entirely — byte-identical baseline.
                    if !grab_masks.is_empty() {
                        if let Some(alpha) =
                            rasterize_mask_alpha(&grab_masks, grab_width, grab_height, time_sec)
                        {
                            apply_masks_to_rgba(&mut rgba, grab_width, grab_height, &alpha);
                        }
                    }
                    // Per-hue-sector HSL (T2725): sector-grade
                    // the raw RGBA after the matte (disjoint
                    // channels) and before conversion, so the
                    // `ColorImage` and the retained buffer `poll`
                    // keeps are the same graded pixels. `None`
                    // (no/identity sectors) skips this entirely —
                    // byte-identical baseline. Exact per-pixel
                    // apply via the stage, never the pump's LUT
                    // bound: stills are one-off work.
                    if let Some(sectors) = grab_hsl_sectors.as_ref() {
                        apply_preview_hsl_stage(
                            &mut rgba,
                            grab_width,
                            grab_height,
                            &crate::color::ColorGradeState::default(),
                            Some(sectors),
                        );
                    }
                    // Warp stabilization (T2752): warp the raw RGBA
                    // after the matte (source-space, applied above)
                    // and the sector grade, and before conversion,
                    // so the `ColorImage` and the retained buffer
                    // `poll` keeps are the same warped pixels.
                    // `None` (no effective analysis) or an active
                    // crop skips this entirely — byte-identical
                    // baseline. Exact plan+apply at any width:
                    // stills are one-off work, never the pump width
                    // skip. A grab time outside the analysis
                    // coverage plans to `None` and stays unwarped,
                    // as web.
                    if let Some(warp) = grab_warp_analysis.as_ref() {
                        if grab_crop.is_none() {
                            if let Some(affine) =
                                warp.transform_at(grab_width, grab_height, time_sec)
                            {
                                apply_affine_warp_rgba(
                                    &mut rgba,
                                    grab_width,
                                    grab_height,
                                    &affine,
                                );
                            }
                        }
                    }
                    (rgba_to_color_image(&rgba, grab_width, grab_height), Some(rgba))
                });
                let (result, rgba) = match grabbed {
                    Ok((Ok(image), rgba)) => (Ok(image), rgba),
                    Ok((Err(e), _)) => (Err(e), None),
                    Err(e) => (Err(e), None),
                };
                let _ = tx.send(FrameMessage { seq, result, rgba });
            });
        match spawn_result {
            Ok(_) => ctx.request_repaint(),
            Err(e) => {
                self.in_flight = false;
                self.pending_seq = None;
                self.rx = None;
                self.grab_cancel = None;
                self.texture = None;
                self.texture_size = [0, 0];
                // Retained RGBA mirrors the texture clear (T1653).
                self.last_frame_rgba = None;
                self.last_error =
                    Some(format!("could not spawn preview frame grab thread: {e}"));
            }
        }
    }

    fn placeholder_text(&self) -> String {
        match &self.source {
            None => "Open a media file to preview".to_string(),
            Some(src) if src.width == 0 || src.height == 0 => {
                "Source dimensions unavailable".to_string()
            }
            Some(_) if self.is_decoding() => "Decoding frame...".to_string(),
            Some(_) if self.last_error.is_some() => "Frame unavailable".to_string(),
            Some(_) => "No frame decoded yet".to_string(),
        }
    }

    /// Draw the pane (letterboxed frame or placeholder) plus the transport
    /// bar (play/pause, step-back, step-forward, loop In/Out/toggle,
    /// seek slider, timecode, loop indicator).
    /// Advances playback, polls the frame/pump channels, synchronises
    /// the decode pump with any transport-bar changes, and requests a
    /// grab still if the pump is not supplying the frame. Call once
    /// per egui frame.
    pub fn ui(&mut self, ui: &mut Ui) {
        self.poll(ui.ctx());
        // Playback dt from the egui input clock (`InputState.time`), diffed
        // against the previous frame's sample stored in the pane — not
        // `predicted_dt`, which is an estimate of the *next* frame. The
        // anchor updates every frame (see `delta_from_input_time`), and
        // `tick` does not move the playhead while paused, so the Play
        // button below starts advancing from the next frame with a
        // normal-sized dt.
        let now = ui.input(|i| i.time);
        let dt = self.delta_from_input_time(now);
        self.tick(dt, ui.ctx());
        // Post-`tick` pump-relevant snapshot (T2268): `tick` already
        // synchronised the pump once this frame. The only `ui`
        // mutation of pump-relevant state after this point is the
        // transport bar below (Play/Pause toggle, Step, seek), so
        // the post-bar re-sync at the end of `ui` runs only when
        // this snapshot changed (see
        // `pump_sync_needed_after_transport_bar`) instead of
        // rebuilding the wanted pump config / re-polling twice per
        // frame.
        let bar_before_playing = self.transport.playing;
        let bar_before_playhead_sec = sanitize_sec(self.transport.playhead_sec);

        let has_source = self.source.is_some();
        // Duration comes from a pub field that callers write directly every
        // frame, so sanitise here rather than trusting it (Inf/NaN would
        // otherwise build a broken slider range).
        let duration = sanitize_sec(self.transport.duration_sec);

        ui.vertical(|ui| {
            // --- picture area -------------------------------------------------
            let avail = ui.available_size();
            let avail_y = if avail.y.is_finite() && avail.y > 0.0 {
                avail.y
            } else {
                0.0
            };
            // Reserve room for the (wrapped) error label below the picture
            // when one is shown, so picture + label + transport bar are
            // less likely to exceed the allocated height and clip. The
            // picture is also clamped to the available height.
            let error_reserve = if self.last_error.is_some() { 36.0 } else { 0.0 };
            let pane_height = (avail_y - 42.0 - error_reserve).max(48.0).min(avail_y);
            let (rect, _response) =
                ui.allocate_exact_size(Vec2::new(avail.x, pane_height), Sense::hover());
            {
                let painter = ui.painter();
                painter.rect_filled(rect, 4.0, Color32::from_gray(22));
            }

            let mut drew_texture = false;
            // Copy the (Copy) texture id out so the planar-handle
            // drag below can take `&mut self` without holding a
            // borrow of the texture slot across the paint.
            if let Some(texture_id) = self.texture.as_ref().map(|texture| texture.id()) {
                // Fit the texture's own aspect and paint full UV
                // (T2564): the grab/pump already cropped the pixels to
                // the cropped dims, so the cropped aspect *is* the
                // texture aspect — a `crop_uv_rect(self.crop)` sub-rect
                // here would double-crop.
                let uv = self.paint_uv_rect();
                let tex_size = self.texture_size();
                let effective = Vec2::new(tex_size.x * uv.width(), tex_size.y * uv.height());
                let fitted = fit_size(effective, rect.size());
                // Preview zoom (T2301): scale the fit-to-area size
                // (identity at 100, so the fit paint below is
                // byte-identical to the pre-zoom path). Above 100 the
                // centred target exceeds the picture rect, so clip to
                // it (mirroring the empty-state clip below); at/below
                // 100 the target already lies inside, so paint
                // unclipped exactly as before. Texture only: the
                // placeholder branches stay centred and unscaled.
                let zoom_pct = sanitize_zoom_percent(self.zoom_percent);
                let target = zoomed_size(fitted, zoom_pct);
                if target.x > 0.0 && target.y > 0.0 {
                    let paint_rect = Rect::from_center_size(rect.center(), target);
                    // Planar anchor handles (T2682) over the *painted*
                    // (zoomed) frame rect, interacted before the paint
                    // below so a drag moves the handle on the frame it
                    // is dragged on (not one frame later); the paint
                    // itself follows the guides in both branches.
                    // No-op without a quad; clipped to the picture
                    // rect so a magnified-off-picture handle cannot be
                    // grabbed invisibly (see `interact_planar_quad`).
                    self.interact_planar_quad(ui, paint_rect, rect);
                    // Re-acquire after the `&mut Ui` interact above
                    // (the background painter borrow ended earlier).
                    let painter = ui.painter();
                    if zoom_pct > PREVIEW_ZOOM_DEFAULT_PERCENT {
                        let clipped = painter.with_clip_rect(rect);
                        clipped.image(texture_id, paint_rect, uv, Color32::WHITE);
                        // Guide overlays (T2634) over the *painted*
                        // (zoomed) frame rect, after the image and
                        // before the transport bar below; clipped to
                        // the picture rect exactly like the magnified
                        // image above it, so an over-100% guide never
                        // paints outside the visible picture.
                        // Decorative only: `paint_guides` allocates
                        // nothing and takes no sense, so it cannot
                        // capture clicks from the picture allocation.
                        paint_guides(&clipped, paint_rect, &self.guides);
                        // T2682 planar quad, clipped exactly like the
                        // magnified image/guides above it.
                        if let Some(quad) = self.planar_quad_state() {
                            paint_planar_quad(&clipped, paint_rect, self.crop.as_ref(), quad);
                        }
                        // T3040 caption cues over the planar quad,
                        // clipped exactly like the magnified
                        // image/guides/quad above it. Paint-only and
                        // decorative (no sense), so it cannot capture
                        // clicks from the picture allocation.
                        paint_preview_captions(
                            &clipped,
                            paint_rect,
                            &self.captions,
                            self.transport.playhead_sec,
                        );
                    } else {
                        painter.image(texture_id, paint_rect, uv, Color32::WHITE);
                        // T2634 guides, unclipped path: at/below fit
                        // the painted rect already lies inside the
                        // picture rect.
                        paint_guides(painter, paint_rect, &self.guides);
                        // T2682 planar quad, unclipped path (painted
                        // rect already inside the picture rect).
                        if let Some(quad) = self.planar_quad_state() {
                            paint_planar_quad(painter, paint_rect, self.crop.as_ref(), quad);
                        }
                        // T3040 caption cues, unclipped path (painted
                        // rect already inside the picture rect; the
                        // layout itself clamps every block inside it
                        // whenever the block fits).
                        paint_preview_captions(
                            painter,
                            paint_rect,
                            &self.captions,
                            self.transport.playhead_sec,
                        );
                    }
                    drew_texture = true;
                }
            }
            if !drew_texture {
                let painter = ui.painter();
                // T2248: the enriched empty state (muted play glyph +
                // main line + weaker guidance line, clipped to the
                // letterboxed rect) applies only when no frame at all
                // was drawn AND no source is loaded — `!drew_texture`
                // excludes a drawn program frame, the source check
                // excludes the decoding/error/no-frame-yet
                // placeholders, which keep the single line below.
                // Decorative only: this paint has no click callback
                // (`ui` returns `()`, allocation above is
                // `Sense::hover`), so no button affordance is painted.
                match preview_empty_guidance(drew_texture || self.source.is_some()) {
                    Some((main_line, guidance_line))
                        if rect.is_finite() && rect.width() > 0.0 && rect.height() > 0.0 =>
                    {
                        let clipped = painter.with_clip_rect(rect);
                        let center = rect.center();
                        // Skip the glyph on tiny rects so the two text
                        // lines stay inside the rect.
                        let show_glyph = rect.width() >= 120.0 && rect.height() >= 96.0;
                        let glyph_radius = if show_glyph {
                            (rect.height() * 0.11)
                                .clamp(14.0, 28.0)
                                .min((rect.height() - 45.0) * 0.5)
                        } else {
                            0.0
                        };
                        let glyph_height = 2.0 * glyph_radius;
                        let glyph_gap = if show_glyph { 12.0 } else { 0.0 };
                        // Stack: glyph + gap + 15pt main + 6pt gap +
                        // 12pt guidance, centred in the rect.
                        let stack_height = glyph_height + glyph_gap + 15.0 + 6.0 + 12.0;
                        let stack_top = center.y - stack_height * 0.5;
                        if show_glyph {
                            let glyph_center =
                                Pos2::new(center.x, stack_top + glyph_radius);
                            clipped.circle(
                                glyph_center,
                                glyph_radius,
                                Color32::TRANSPARENT,
                                Stroke::new(1.5_f32, Color32::from_gray(120)),
                            );
                            let triangle = vec![
                                Pos2::new(
                                    glyph_center.x - glyph_radius * 0.35,
                                    glyph_center.y - glyph_radius * 0.55,
                                ),
                                Pos2::new(
                                    glyph_center.x - glyph_radius * 0.35,
                                    glyph_center.y + glyph_radius * 0.55,
                                ),
                                Pos2::new(
                                    glyph_center.x + glyph_radius * 0.65,
                                    glyph_center.y,
                                ),
                            ];
                            clipped.add(Shape::convex_polygon(
                                triangle,
                                Color32::from_gray(130),
                                Stroke::NONE,
                            ));
                        }
                        let main_y = stack_top + glyph_height + glyph_gap + 7.5;
                        clipped.text(
                            Pos2::new(center.x, main_y),
                            Align2::CENTER_CENTER,
                            main_line,
                            FontId::proportional(15.0),
                            Color32::from_gray(160),
                        );
                        clipped.text(
                            Pos2::new(center.x, main_y + 19.5),
                            Align2::CENTER_CENTER,
                            guidance_line,
                            FontId::proportional(12.0),
                            Color32::from_gray(120),
                        );
                    }
                    _ => {
                        painter.text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            self.placeholder_text(),
                            FontId::proportional(15.0),
                            Color32::from_gray(160),
                        );
                    }
                }
            }

            if let Some(err) = self.last_error.clone() {
                ui.add(Label::new(err).wrap());
            }

            // --- transport bar ------------------------------------------------
            ui.horizontal(|ui| {
                let can_seek_start_end = has_source && duration > 0.0;
                if ui
                    .add_enabled(can_seek_start_end, Button::new("Start"))
                    .on_hover_text("Go to start (Home)")
                    .clicked()
                {
                    self.transport.seek(0.0);
                }
                let play_label = if self.transport.playing {
                    "Pause"
                } else {
                    "Play"
                };
                if ui
                    .add_enabled(has_source, Button::new(play_label))
                    .clicked()
                {
                    self.transport.toggle_playing();
                }
                if ui
                    .add_enabled(can_seek_start_end, Button::new("End"))
                    .on_hover_text("Go to end (End)")
                    .clicked()
                {
                    self.transport.seek(duration);
                }
                if ui
                    .add_enabled(has_source, Button::new("Step -"))
                    .clicked()
                {
                    self.transport.step_frame(-1);
                }
                if ui
                    .add_enabled(has_source, Button::new("Step +"))
                    .clicked()
                {
                    self.transport.step_frame(1);
                }
                if ui
                    .add_enabled(has_source, Button::new("In"))
                    .on_hover_text("Set loop in at playhead")
                    .clicked()
                {
                    self.transport.set_loop_in_at_playhead();
                }
                if ui
                    .add_enabled(has_source, Button::new("Out"))
                    .on_hover_text("Set loop out at playhead")
                    .clicked()
                {
                    self.transport.set_loop_out_at_playhead();
                }
                let loop_label = if self.transport.loop_enabled {
                    "Loop on"
                } else {
                    "Loop"
                };
                if ui
                    .add_enabled(has_source, Button::new(loop_label))
                    .on_hover_text("Toggle loop playback")
                    .clicked()
                {
                    self.transport.toggle_loop();
                }
                if has_source && duration > 0.0 {
                    let mut playhead = sanitize_sec(self.transport.playhead_sec);
                    let response = ui.add_enabled(
                        has_source && duration > 0.0,
                        Slider::new(&mut playhead, 0.0..=duration).show_value(false),
                    );
                    if response.changed() {
                        self.transport.seek(playhead);
                    }
                }
                ui.label(format!(
                    "{} / {}",
                    format_timecode(self.transport.playhead_sec),
                    format_timecode(self.transport.duration_sec)
                ));
                match (
                    self.transport
                        .loop_in_sec
                        .filter(|v| v.is_finite() && *v >= 0.0),
                    self.transport
                        .loop_out_sec
                        .filter(|v| v.is_finite() && *v >= 0.0),
                ) {
                    (Some(inn), Some(out)) if inn < out => {
                        ui.label(format!(
                            "Loop {} / {}",
                            format_timecode(inn),
                            format_timecode(out)
                        ));
                    }
                    (Some(inn), None) => {
                        ui.label(format!("In {}", format_timecode(inn)));
                    }
                    (None, Some(out)) => {
                        ui.label(format!("Out {}", format_timecode(out)));
                    }
                    _ => {}
                }
                if self.last_error.is_some() && ui.button("Retry").clicked() {
                    self.last_attempted_key = None;
                    self.last_grabbed_frame = None;
                }
            });
        });

        // Re-synchronise the pump only when the transport bar above
        // toggled play/pause, stepped, or seeked (T2268): when it
        // did, this second sync (expected advance 0: `tick` already
        // updated the observed playhead this frame) starts/pauses/
        // seek-restarts the pump here to prime the next frame, and
        // the grab fallback covers every case the pump is not
        // supplying (paused stills, pump failure/EOF). When the bar
        // changed nothing pump-relevant, `tick`'s sync earlier this
        // frame already applied — rebuild + re-poll would be a pure
        // duplicate (same wanted config, same playhead) — so only
        // the grab fallback runs, which re-checks `should_use_pump`
        // / `should_grab` / in-flight internally and therefore
        // covers the paused/external branch (whose `tick` path
        // returns right after syncing, without requesting) exactly
        // as the old second sync's fallback did. A pump frame that
        // lands during painting is picked up by the next frame's
        // poll instead of this duplicate one.
        if pump_sync_needed_after_transport_bar(
            bar_before_playing,
            bar_before_playhead_sec,
            self.transport.playing,
            self.transport.playhead_sec,
        ) {
            let pump_used = self.sync_pump(ui.ctx(), 0.0);
            if !pump_used {
                self.request_frame_if_needed(ui.ctx());
            }
        } else {
            self.request_frame_if_needed(ui.ctx());
        }
    }
}

// ---------------------------------------------------------------------------
// Preview guide overlays (T2634)
//
// Audit (what painted before this section):
// - This module painted no guides at all: grepping `guide` here found
//   no paint path, state, or geometry — the pane drew the frame and
//   the transport bar only.
// - `app.rs` painted the only native guides (T2291): a single
//   `preview_guides: bool` checkbox in the preview header, and when on,
//   rule-of-thirds lines plus a centre cross in 1pt gray-170 over a
//   fitted rect the app reconstructed app-side from the pane rect,
//   `texture()`/`texture_size()` and [`fit_size`] (no safe-area rects,
//   and that reconstruction ignores T2301 zoom).
// - Web (`apps/web/src/components/editor/Preview.tsx`, read-only
//   evidence): the "Preview options" dropdown carries two guide
//   checkboxes — `showSafeMargins` ("Title and action safe margins",
//   one combined toggle) and `showCompositionGrid` ("Composition
//   grid"). The composition grid is thirds lines only (at 1/3 and 2/3
//   of each axis, white/45 with a dark shadow, `pointer-events-none`,
//   suppressed in crop mode). The safe margins are two inset rects
//   over the canvas: 5% inset dashed (action safe) and 10% inset solid
//   (title safe), plus a small "Title safe" label at the 10% corner.
//   Web has no centre cross; that one native line-set (T2291) is kept
//   here as its own flag rather than dropped.
//
// Ownership: mirroring [`ScopesPanelState`] (a plain flags struct in
// this module whose `toggle_*` methods are the pure flips, with an
// all-off `Default`), but stored as a caller-owned
// [`PreviewPane::guides`] field like `crop`/`zoom_percent` — because
// the paint site is inside [`PreviewPane::ui`] (after the frame
// image, before the transport bar), the pane itself must own the
// flags the way it owns the zoom percent it paints with. The
// app-owned alternative remains available through [`paint_guides`] /
// [`guide_line_segments`], which take any `&GuidesState` and a fitted
// rect (the `crop_uv_rect` precedent: pure geometry over a rect the
// caller supplies). Default is all-off so a default pane is
// byte-identical to the pre-T2634 paint and the app's T2291 paint is
// not doubled; the `app.rs` wiring follow-up (header dropdown →
// per-guide checkboxes feeding [`PreviewPane::set_guides`], replacing
// its inline thirds+centre paint) is noted on [`PreviewPane::guides`].
// ---------------------------------------------------------------------------

/// Inset (fraction of the frame width/height, per axis) of the
/// title-safe rect (T2634): web's solid 10% safe-margin rect
/// (`Preview.tsx` `inset-[10%]`).
pub const GUIDE_TITLE_SAFE_INSET_FRACTION: f32 = 0.10;

/// Inset (fraction of the frame width/height, per axis) of the
/// action-safe rect (T2634): web's dashed 5% safe-margin rect
/// (`Preview.tsx` `inset-[5%]`).
pub const GUIDE_ACTION_SAFE_INSET_FRACTION: f32 = 0.05;

/// Which guide overlays [`paint_guides`] paints, as plain opt-in
/// flags (checkboxes bind the fields directly; the `toggle_*`
/// methods are the pure, [`Ui`]-free flips for menus/keyboard/app
/// logic), mirroring [`ScopesPanelState`].
///
/// [`Default`] is all-`false` — deliberately *not* the T2291
/// thirds+centre set the app header paints today: the pane must
/// paint nothing extra for existing hosts until the app follow-up
/// feeds [`PreviewPane::set_guides`], and doubling the app-side
/// paint would be a visible regression. An embedder that wants the
/// current native set on open presets it explicitly, e.g.
/// `GuidesState::thirds_and_center()`; the web combined safe-margins
/// checkbox maps to [`set_safe_margins`](Self::set_safe_margins).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuidesState {
    /// Paint the centre cross: one vertical and one horizontal line
    /// through the frame centre (the T2291 native line; web paints
    /// no centre cross).
    pub show_center_lines: bool,
    /// Paint the rule-of-thirds grid: lines at 1/3 and 2/3 of each
    /// axis (web's "Composition grid", `showCompositionGrid`).
    pub show_thirds_grid: bool,
    /// Paint the title-safe rect: the frame inset by
    /// [`GUIDE_TITLE_SAFE_INSET_FRACTION`] on every side.
    pub show_title_safe: bool,
    /// Paint the action-safe rect: the frame inset by
    /// [`GUIDE_ACTION_SAFE_INSET_FRACTION`] on every side.
    pub show_action_safe: bool,
}

impl GuidesState {
    /// All guides off (see the struct docs for why this is the
    /// default).
    pub fn new() -> Self {
        Self {
            show_center_lines: false,
            show_thirds_grid: false,
            show_title_safe: false,
            show_action_safe: false,
        }
    }

    /// The exact set the app header's single T2291 `Guides` checkbox
    /// paints today (thirds + centre cross, no safe rects): the
    /// preset an embedder migrating that checkbox to the pane field
    /// reaches for, so the migrated paint is identical.
    pub fn thirds_and_center() -> Self {
        Self {
            show_center_lines: true,
            show_thirds_grid: true,
            show_title_safe: false,
            show_action_safe: false,
        }
    }

    /// Flip [`show_center_lines`](Self::show_center_lines) only.
    /// Pure.
    pub fn toggle_center_lines(&mut self) {
        self.show_center_lines = !self.show_center_lines;
    }

    /// Flip [`show_thirds_grid`](Self::show_thirds_grid) only. Pure.
    pub fn toggle_thirds_grid(&mut self) {
        self.show_thirds_grid = !self.show_thirds_grid;
    }

    /// Flip [`show_title_safe`](Self::show_title_safe) only. Pure.
    pub fn toggle_title_safe(&mut self) {
        self.show_title_safe = !self.show_title_safe;
    }

    /// Flip [`show_action_safe`](Self::show_action_safe) only. Pure.
    pub fn toggle_action_safe(&mut self) {
        self.show_action_safe = !self.show_action_safe;
    }

    /// Whether either safe rect is on
    /// ([`show_title_safe`](Self::show_title_safe) or
    /// [`show_action_safe`](Self::show_action_safe)): the state of
    /// web's single combined "Title and action safe margins"
    /// checkbox ([`Self::set_safe_margins`] is its setter, so that
    /// checkbox round-trips through one flag pair).
    pub fn safe_margins_enabled(&self) -> bool {
        self.show_title_safe || self.show_action_safe
    }

    /// Set both safe rects together (web's combined "Title and
    /// action safe margins" checkbox, T2634): `true` enables
    /// [`show_title_safe`](Self::show_title_safe) and
    /// [`show_action_safe`](Self::show_action_safe), `false`
    /// disables both. The centre/thirds flags are untouched. Pure.
    pub fn set_safe_margins(&mut self, enabled: bool) {
        self.show_title_safe = enabled;
        self.show_action_safe = enabled;
    }

    /// Whether any guide is enabled: the single gate
    /// [`PreviewPane::ui`] / [`paint_guides`] check before doing any
    /// geometry or paint work.
    pub fn any_enabled(&self) -> bool {
        self.show_center_lines
            || self.show_thirds_grid
            || self.show_title_safe
            || self.show_action_safe
    }
}

impl Default for GuidesState {
    fn default() -> Self {
        Self::new()
    }
}

/// `frame_rect` inset by `inset_fraction` of its own width/height on
/// every side (T2634): the pure geometry behind both safe rects —
/// `left + w*f` .. `right - w*f` by `top + h*f` .. `bottom - h*f`.
/// Returns `None` for an invalid frame rect (zero/inverted/
/// non-finite, see `fit_box_is_valid`) or an inset that is
/// non-finite, negative, or `>= 0.5` (which would leave a
/// zero/negative-size rect); inset `0.0` yields the frame rect
/// itself. Pure.
pub fn guide_inset_rect(frame_rect: Rect, inset_fraction: f32) -> Option<Rect> {
    if !fit_box_is_valid(frame_rect) {
        return None;
    }
    if !inset_fraction.is_finite() || inset_fraction < 0.0 || inset_fraction >= 0.5 {
        return None;
    }
    let inset_x = frame_rect.width() * inset_fraction;
    let inset_y = frame_rect.height() * inset_fraction;
    let rect = Rect::from_min_max(
        Pos2::new(frame_rect.left() + inset_x, frame_rect.top() + inset_y),
        Pos2::new(frame_rect.right() - inset_x, frame_rect.bottom() - inset_y),
    );
    // `inset < 0.5` on a valid rect already guarantees a positive
    // size; the re-check keeps f32 rounding on extreme-but-finite
    // rects from ever yielding an inverted/degenerate guide.
    if rect.width() > 0.0 && rect.height() > 0.0 && fit_box_is_valid(rect) {
        Some(rect)
    } else {
        None
    }
}

/// The title-safe rect inside `frame_rect` (T2634): [`guide_inset_rect`]
/// at [`GUIDE_TITLE_SAFE_INSET_FRACTION`] (web's solid 10% margin).
/// `None` exactly when [`guide_inset_rect`] rejects the frame. Pure.
pub fn title_safe_rect(frame_rect: Rect) -> Option<Rect> {
    guide_inset_rect(frame_rect, GUIDE_TITLE_SAFE_INSET_FRACTION)
}

/// The action-safe rect inside `frame_rect` (T2634):
/// [`guide_inset_rect`] at [`GUIDE_ACTION_SAFE_INSET_FRACTION`]
/// (web's dashed 5% margin). `None` exactly when
/// [`guide_inset_rect`] rejects the frame. Pure.
pub fn action_safe_rect(frame_rect: Rect) -> Option<Rect> {
    guide_inset_rect(frame_rect, GUIDE_ACTION_SAFE_INSET_FRACTION)
}

/// The enabled safe rects inside `frame_rect`, in paint order
/// (title-safe then action-safe) (T2634): empty when neither safe
/// flag is on or the frame rect is invalid (see
/// [`guide_inset_rect`]). Pure.
pub fn guide_safe_rects(frame_rect: Rect, state: &GuidesState) -> Vec<Rect> {
    let mut rects = Vec::new();
    if state.show_title_safe {
        if let Some(rect) = title_safe_rect(frame_rect) {
            rects.push(rect);
        }
    }
    if state.show_action_safe {
        if let Some(rect) = action_safe_rect(frame_rect) {
            rects.push(rect);
        }
    }
    rects
}

/// The four perimeter segments of `rect` (top, right, bottom, left),
/// the stroke form a safe rect is painted in. Pure helper for
/// [`guide_line_segments`].
fn rect_perimeter_segments(rect: Rect) -> [(Pos2, Pos2); 4] {
    let (left, right, top, bottom) = (rect.left(), rect.right(), rect.top(), rect.bottom());
    [
        (Pos2::new(left, top), Pos2::new(right, top)),
        (Pos2::new(right, top), Pos2::new(right, bottom)),
        (Pos2::new(right, bottom), Pos2::new(left, bottom)),
        (Pos2::new(left, bottom), Pos2::new(left, top)),
    ]
}

/// Every guide line segment for `state` inside `frame_rect`, in
/// paint order (T2634): centre cross (vertical, horizontal), thirds
/// grid (per fraction 1/3 then 2/3: vertical, horizontal), then the
/// title-safe and action-safe rect perimeters (see
/// [`rect_perimeter_segments`]). At most 14 segments (2 + 4 + 4 + 4).
///
/// `frame_rect` is the fitted program rect — the same rect
/// [`PreviewPane::ui`] paints the frame image into (the zoomed
/// target when zoomed), *not* the source aspect or the whole
/// picture area — so with a crop applied (T2564: the texture is
/// already cropped pixels at cropped dims) the guides follow the
/// cropped aspect and always lie within the painted picture. Every
/// endpoint lies inside `frame_rect` (edges inclusive).
///
/// Empty when no flag is enabled or the frame rect is invalid
/// (zero/inverted/non-finite, see `fit_box_is_valid`). Pure: this is
/// the geometry [`paint_guides`] draws and the tables the unit tests
/// pin.
pub fn guide_line_segments(frame_rect: Rect, state: &GuidesState) -> Vec<(Pos2, Pos2)> {
    if !state.any_enabled() || !fit_box_is_valid(frame_rect) {
        return Vec::new();
    }
    let mut segments = Vec::new();
    if state.show_center_lines {
        let center = frame_rect.center();
        segments.push((
            Pos2::new(center.x, frame_rect.top()),
            Pos2::new(center.x, frame_rect.bottom()),
        ));
        segments.push((
            Pos2::new(frame_rect.left(), center.y),
            Pos2::new(frame_rect.right(), center.y),
        ));
    }
    if state.show_thirds_grid {
        for fraction in [1.0f32 / 3.0, 2.0 / 3.0] {
            segments.push((
                Pos2::new(
                    frame_rect.left() + frame_rect.width() * fraction,
                    frame_rect.top(),
                ),
                Pos2::new(
                    frame_rect.left() + frame_rect.width() * fraction,
                    frame_rect.bottom(),
                ),
            ));
            segments.push((
                Pos2::new(
                    frame_rect.left(),
                    frame_rect.top() + frame_rect.height() * fraction,
                ),
                Pos2::new(
                    frame_rect.right(),
                    frame_rect.top() + frame_rect.height() * fraction,
                ),
            ));
        }
    }
    for rect in guide_safe_rects(frame_rect, state) {
        segments.extend(rect_perimeter_segments(rect));
    }
    segments
}

/// Paints [`state`]'s guide overlays over `frame_rect` with
/// `painter` (T2634): the segments from [`guide_line_segments`] in
/// 1pt gray-170 — the same stroke the app's T2291 thirds+centre paint
/// uses, kept so migrating that paint into the pane changes no
/// pixels for those two sets. (Deliberate divergences from web's
/// rendering: the action-safe rect is solid here rather than dashed,
/// there is no "Title safe" text label, and no colour shadows the
/// lines — egui segments carry none of that, and the native
/// precedent is plain lines.)
///
/// Paint-only and decorative: allocates no [`Ui`] space and takes
/// no sense, so guides can never capture a click; the caller owns
/// clipping ([`PreviewPane::ui`] clips to the picture rect when
/// zoomed past 100, exactly like the frame image). An all-off state
/// or an invalid `frame_rect` paints nothing. The
/// [`PreviewPane::ui`] call site paints after the frame image and
/// before the transport bar; an embedder painting the pane texture
/// manually may call this with the rect it painted into.
pub fn paint_guides(painter: &Painter, frame_rect: Rect, state: &GuidesState) {
    if !state.any_enabled() {
        return;
    }
    let stroke = Stroke::new(1.0_f32, Color32::from_gray(170));
    for (from, to) in guide_line_segments(frame_rect, state) {
        painter.line_segment([from, to], stroke);
    }
}

// ---------------------------------------------------------------------------
// Planar anchor quad overlay (T2682)
//
// Audit (what existed before this section):
// - The inspector already edits the anchor quad numerically
//   (T2674, per-corner percent fields; its `PlanarProps` docs note
//   "no on-preview drag handles natively yet"), and web drags the
//   same corners on its Program monitor (`PlanarTrackingSection`).
// - This module painted no quad at all: grepping `planar` here
//   found no paint path, state, or geometry — the pane drew the
//   frame, the guides (T2634), and the transport bar only.
// - Fraction semantics (app/inspector contract): normalized
//   fractions of the *source* frame, TL TR BR BL, flat
//   `[x0, y0, x1, y1, x2, y2, x3, y3]` (`planar_anchor_override`
//   in app.rs; `PlanarProps::anchor_fractions` in inspector.rs).
//
// Ownership: a caller-owned [`PreviewPane::planar_quad`] field
// like `crop`/`guides` (the paint site is inside
// [`PreviewPane::ui`], so the pane must own the quad it paints and
// drags), with the pure geometry below taking the fitted paint
// rect + the pane crop the way [`crop_uv_rect`] takes a crop —
// the app-owned alternative remains available through
// [`paint_planar_quad`] / [`planar_quad_screen_positions`], which
// take any fitted rect and quad (the [`paint_guides`] precedent).
// Default `None` (hidden) so a default pane paints — and senses —
// byte-identically to the pre-T2682 path until an embedder feeds
// [`PreviewPane::set_planar_quad`].
//
// Coordinate mapping: the painted texture is already the cropped
// pixels at full UV (T2564), and the fitted rect in `ui` is that
// cropped texture's rect (zoomed when zoomed, exactly as for the
// guides). A source fraction therefore maps into the fitted rect
// through [`crop_uv_rect`] of the pane crop — painted fraction
// `(src - uv.min) / uv.size` per axis, identity for an uncropped
// pane — clamped to `0..=1` of the fitted rect at paint (web
// clamps its corners inside the monitor too), so a corner the
// crop cut away pins to the corresponding fitted edge instead of
// painting outside the picture. Drags invert the same mapping
// (per-frame `drag_delta` converted to painted-fraction delta,
// clamped to the fitted rect, then back to a source fraction),
// so a round trip through a crop lands inside the crop's source
// window, never in the cropped-away margin.
// ---------------------------------------------------------------------------

/// Inset-10% default planar anchor fractions (T2682): the flat
/// `[x0, y0, x1, y1, x2, y2, x3, y3]` spelling (TL TR BR BL) of the
/// inspector's `DEFAULT_PLANAR_ANCHOR_CORNERS` (T2674) — also the
/// per-component fallback [`sanitized_planar_quad`] repairs a
/// non-finite component to, mirroring the inspector's sanitising
/// exactly.
pub const PLANAR_QUAD_DEFAULT_FRACTIONS: [f32; 8] =
    [0.1, 0.1, 0.9, 0.1, 0.9, 0.9, 0.1, 0.9];

/// Corner labels in anchor order (T2682): `TL TR BR BL`, painted
/// beside each handle by [`paint_planar_quad`].
pub const PLANAR_QUAD_CORNER_LABELS: [&str; 4] = ["TL", "TR", "BR", "BL"];

/// Painted radius of a planar corner handle circle (T2682), in
/// points. The larger hit box is
/// [`PLANAR_QUAD_HANDLE_HIT_HALF_SIZE`].
pub const PLANAR_QUAD_HANDLE_RADIUS: f32 = 6.0;

/// Half-size of a planar corner handle's hit rect (T2682), in
/// points: an 18x18pt grab box centred on the painted corner
/// (see [`planar_handle_rect`]).
pub const PLANAR_QUAD_HANDLE_HIT_HALF_SIZE: f32 = 9.0;

/// Clamp one planar corner fraction into `0..=1` (T2682): finite
/// input saturates at the bounds (`-0.0` normalises to `0.0`);
/// non-finite input falls back to `fallback` (the matching
/// [`PLANAR_QUAD_DEFAULT_FRACTIONS`] component, mirroring the
/// inspector's `clamp_planar_fraction`, T2674). Pure.
fn clamp_planar_fraction(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(0.0, 1.0);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    } else {
        fallback
    }
}

/// Sanitise a planar anchor quad (T2682): every component clamped
/// to `0..=1` of the source frame, non-finite components repaired
/// to the [`PLANAR_QUAD_DEFAULT_FRACTIONS`] counterpart — the flat
/// spelling of the inspector's `sanitize_planar_props` (T2674).
/// Pure; applied by [`PreviewPane::set_planar_quad`] on store and
/// by every geometry/pain consumer on read, so direct field
/// writes of garbage still paint sanely.
pub fn sanitized_planar_quad(quad: [f32; 8]) -> [f32; 8] {
    let mut clean = [0.0f32; 8];
    for (value, (out, fallback)) in quad
        .iter()
        .zip(clean.iter_mut().zip(PLANAR_QUAD_DEFAULT_FRACTIONS.iter()))
    {
        *out = clamp_planar_fraction(*value, *fallback);
    }
    clean
}

/// The source window the painted (cropped) texture shows, as
/// `(uv_min_x, uv_min_y, uv_width, uv_height)` (T2682): the
/// [`crop_uv_rect`] of `crop` decomposed per axis. Identity
/// `(0, 0, 1, 1)` for no/identity crop; a sanitised crop always
/// leaves a positive-size window (see [`CropRect::sanitized`]),
/// and the fallback keeps even a hypothetical degenerate window
/// from dividing by zero. Pure helper for the mappings below.
fn planar_uv_axes(crop: Option<&CropRect>) -> (f32, f32, f32, f32) {
    let uv = crop_uv_rect(crop);
    let (width, height) = (uv.width(), uv.height());
    if width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 {
        (uv.min.x, uv.min.y, width, height)
    } else {
        (0.0, 0.0, 1.0, 1.0)
    }
}

/// Painted-rect fraction of one source-frame fraction (T2682):
/// `(src - uv.min) / uv.size` per axis through
/// [`planar_uv_axes`], clamped to `0..=1` — a source corner in
/// the cropped-away margin pins to the fitted edge (web clamps
/// inside its monitor the same way). Pure.
fn planar_painted_fraction(source: (f32, f32), crop: Option<&CropRect>) -> (f32, f32) {
    let (min_x, min_y, width, height) = planar_uv_axes(crop);
    let clamp_unit = |value: f32| {
        let clamped = value.clamp(0.0, 1.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    };
    (
        clamp_unit((source.0 - min_x) / width),
        clamp_unit((source.1 - min_y) / height),
    )
}

/// Source-frame fraction of one painted-rect fraction (T2682):
/// the inverse of [`planar_painted_fraction`] (without the
/// clamp — callers clamp the painted fraction first, so the
/// result lands inside the crop's source window). Pure.
fn planar_source_fraction(painted: (f32, f32), crop: Option<&CropRect>) -> (f32, f32) {
    let (min_x, min_y, width, height) = planar_uv_axes(crop);
    let normalize = |value: f32| if value == 0.0 { 0.0 } else { value };
    (
        normalize(min_x + painted.0 * width),
        normalize(min_y + painted.1 * height),
    )
}

/// Screen positions of `quad`'s four corners (TL TR BR BL)
/// inside `frame_rect` (T2682): each sanitised source-frame
/// fraction mapped through the pane crop (see the section docs)
/// and clamped inside `frame_rect` (edges inclusive).
///
/// `frame_rect` is the fitted program rect — the same rect
/// [`PreviewPane::ui`] paints the frame image into (the zoomed
/// target when zoomed) — *not* the source aspect or the whole
/// picture area, so with a crop applied (T2564) the quad follows
/// the cropped picture the texture actually shows. `None` for an
/// invalid frame rect (zero/inverted/non-finite, see
/// `fit_box_is_valid`). Pure: the geometry [`paint_planar_quad`]
/// draws and the tables the unit tests pin.
pub fn planar_quad_screen_positions(
    frame_rect: Rect,
    crop: Option<&CropRect>,
    quad: [f32; 8],
) -> Option<[Pos2; 4]> {
    if !fit_box_is_valid(frame_rect) {
        return None;
    }
    let clean = sanitized_planar_quad(quad);
    let mut positions = [Pos2::ZERO; 4];
    for (index, position) in positions.iter_mut().enumerate() {
        let source = (clean[2 * index], clean[2 * index + 1]);
        let painted = planar_painted_fraction(source, crop);
        *position = Pos2::new(
            frame_rect.left() + painted.0 * frame_rect.width(),
            frame_rect.top() + painted.1 * frame_rect.height(),
        );
    }
    Some(positions)
}

/// Source-frame fraction under screen position `pos` inside
/// `frame_rect` (T2682): the inverse mapping of
/// [`planar_quad_screen_positions`] — the painted fraction
/// `(pos - min) / size` clamped to `0..=1` of the fitted rect,
/// converted back through the crop window to a source fraction
/// (so a position past the fitted edge clamps to the crop
/// window's edge fraction, and a hit inside a cropped picture
/// never yields a cropped-away source fraction). `None` for an
/// invalid frame rect or a non-finite `pos`. Pure.
pub fn planar_fraction_from_screen_pos(
    frame_rect: Rect,
    crop: Option<&CropRect>,
    pos: Pos2,
) -> Option<(f32, f32)> {
    if !fit_box_is_valid(frame_rect) || !pos.x.is_finite() || !pos.y.is_finite() {
        return None;
    }
    let clamp_unit = |value: f32| {
        let clamped = value.clamp(0.0, 1.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    };
    let painted = (
        clamp_unit((pos.x - frame_rect.left()) / frame_rect.width()),
        clamp_unit((pos.y - frame_rect.top()) / frame_rect.height()),
    );
    Some(planar_source_fraction(painted, crop))
}

/// The hit rect of one planar corner handle centred at `center`
/// (T2682): a [`PLANAR_QUAD_HANDLE_HIT_HALF_SIZE`] half-size box
/// (18x18pt) around the painted corner. Pure.
pub fn planar_handle_rect(center: Pos2) -> Rect {
    Rect::from_center_size(
        center,
        Vec2::splat(2.0 * PLANAR_QUAD_HANDLE_HIT_HALF_SIZE),
    )
}

/// Hit rects of `quad`'s four handles (TL TR BR BL) inside
/// `frame_rect` (T2682): [`planar_handle_rect`] over each
/// [`planar_quad_screen_positions`] corner. `None` exactly when
/// the positions are `None` (invalid frame rect). Pure.
pub fn planar_quad_handle_rects(
    frame_rect: Rect,
    crop: Option<&CropRect>,
    quad: [f32; 8],
) -> Option<[Rect; 4]> {
    let positions = planar_quad_screen_positions(frame_rect, crop, quad)?;
    Some(positions.map(planar_handle_rect))
}

/// Which planar corner handle (if any) owns screen position
/// `pos` (T2682): `Some(index)` — TL=0, TR=1, BR=2, BL=3 — for
/// the first handle rect (in TL TR BR BL order) containing
/// `pos` (egui `Rect::contains`: min edge inclusive, max edge
/// exclusive), else `None`. First-match wins when handles
/// overlap on a tiny frame or a collapsed quad, so the result is
/// deterministic (TL first); the `ui` drag itself goes through
/// egui's per-handle interact rects. `None` for an invalid frame
/// rect or non-finite `pos`. Pure.
pub fn planar_quad_handle_at(
    frame_rect: Rect,
    crop: Option<&CropRect>,
    quad: [f32; 8],
    pos: Pos2,
) -> Option<usize> {
    if !pos.x.is_finite() || !pos.y.is_finite() {
        return None;
    }
    let rects = planar_quad_handle_rects(frame_rect, crop, quad)?;
    (0..4).find(|&index| rects[index].contains(pos))
}

/// `quad` after dragging corner `corner` by `drag_delta` painted
/// pixels (T2682): the corner's painted fraction (through the
/// crop window, see the section docs) advances by
/// `delta / frame_rect.size()` — egui's per-frame
/// `Response::drag_delta` shape, so the grab offset inside the
/// hit rect is preserved instead of snapping the centre to the
/// pointer — clamped to `0..=1` of the fitted rect, then
/// converted back to a source-frame fraction. Non-finite delta
/// components count as `0.0`. The other corners, and the
/// sanitised quad as a whole, are preserved. `None` for a corner
/// index `>= 4` or an invalid `frame_rect`. Pure: the drag math
/// [`PreviewPane::ui`] applies and the unit tests pin.
pub fn planar_quad_corner_after_drag(
    quad: [f32; 8],
    corner: usize,
    drag_delta: Vec2,
    frame_rect: Rect,
    crop: Option<&CropRect>,
) -> Option<[f32; 8]> {
    if corner >= 4 || !fit_box_is_valid(frame_rect) {
        return None;
    }
    let mut next = sanitized_planar_quad(quad);
    let source = (next[2 * corner], next[2 * corner + 1]);
    let painted = planar_painted_fraction(source, crop);
    let delta = Vec2::new(
        if drag_delta.x.is_finite() {
            drag_delta.x
        } else {
            0.0
        },
        if drag_delta.y.is_finite() {
            drag_delta.y
        } else {
            0.0
        },
    );
    let clamp_unit = |value: f32| {
        let clamped = value.clamp(0.0, 1.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    };
    let moved = (
        clamp_unit(painted.0 + delta.x / frame_rect.width()),
        clamp_unit(painted.1 + delta.y / frame_rect.height()),
    );
    let (x, y) = planar_source_fraction(moved, crop);
    next[2 * corner] = x;
    next[2 * corner + 1] = y;
    Some(sanitized_planar_quad(next))
}

/// Paints the planar anchor quad `quad` (source-frame fractions,
/// TL TR BR BL) over `frame_rect` with `painter` (T2682): the
/// outline segments (TL-TR-BR-BL-TL) in amber, a filled handle
/// circle per corner, and the corner's
/// [`PLANAR_QUAD_CORNER_LABELS`] label diagonally inward of the
/// handle (white over a dark offset shadow, so it reads over any
/// picture). Corners are clamped inside `frame_rect` (see
/// [`planar_quad_screen_positions`]).
///
/// Paint-only (the drag sense lives in `PreviewPane::ui`, which
/// paints this after the guides and before the transport bar,
/// clipped to the picture rect when zoomed past 100 exactly like
/// the frame image and guides); an embedder painting the pane
/// texture manually may call this with the rect it painted into
/// plus the pane crop. An invalid `frame_rect` paints nothing.
pub fn paint_planar_quad(
    painter: &Painter,
    frame_rect: Rect,
    crop: Option<&CropRect>,
    quad: [f32; 8],
) {
    let Some(positions) = planar_quad_screen_positions(frame_rect, crop, quad) else {
        return;
    };
    let stroke = Stroke::new(1.5_f32, Color32::from_rgb(255, 176, 0));
    for index in 0..4 {
        painter.line_segment([positions[index], positions[(index + 1) % 4]], stroke);
    }
    let center = frame_rect.center();
    let label_offset = PLANAR_QUAD_HANDLE_RADIUS + 8.0;
    for (index, pos) in positions.iter().enumerate() {
        painter.circle(
            *pos,
            PLANAR_QUAD_HANDLE_RADIUS,
            Color32::from_gray(24),
            stroke,
        );
        let inward_x = if pos.x <= center.x { 1.0 } else { -1.0 };
        let inward_y = if pos.y <= center.y { 1.0 } else { -1.0 };
        let label_pos = Pos2::new(
            pos.x + inward_x * label_offset,
            pos.y + inward_y * label_offset,
        );
        painter.text(
            label_pos + Vec2::splat(1.0),
            Align2::CENTER_CENTER,
            PLANAR_QUAD_CORNER_LABELS[index],
            FontId::proportional(10.0),
            Color32::from_gray(16),
        );
        painter.text(
            label_pos,
            Align2::CENTER_CENTER,
            PLANAR_QUAD_CORNER_LABELS[index],
            FontId::proportional(10.0),
            Color32::WHITE,
        );
    }
}

// ---------------------------------------------------------------------------
// Caption cue overlay (T3040)
//
// Audit (what existed before this section — consumed-before table):
// this module painted NO caption cues at all: grepping
// `caption`/`subtitle`/`cue` here found no paint path, state, or
// geometry — the pane drew the frame, the guides (T2634), the planar
// quad (T2682), and placeholders only. So preview consumed NONE of
// the cue style fields. The burn-in path it must mirror
// (`crate::captions::build_ass_with_style` +
// `crate::export::ass_style_from_subtitle`) consumes, per cue:
// `font_family` -> ASS Fontname, `font_size` (rounded, clamped
// `12..=200`, non-finite -> 48), `color` (hex -> opaque primary,
// unparseable -> opaque white), `stroke_width` -> outline, and
// `position` -> ASS alignment (`top` 8 / `center` 5 / `bottom` 2,
// always horizontally centred); it skips hidden cues (T2983), blank
// cues, and cues whose sanitized end is not after their start. It
// does NOT consume `cue_settings.align` (burn-in's carrier
// `CaptionCueView` has no cue-settings field at all) or
// `background_color` (the ASS builder emits fixed opaque-black
// BackColour/OutlineColour with BorderStyle 1 — no filled box), and
// the T3034 inspector edits both of those on the model cue.
//
// After (this section): preview consumes the same model carrier
// burn-in reads (`model::Subtitle::style` semantics above, plus the
// sibling `cue_settings.align` that only the model carrier has) —
// font size (PlayRes-clamped as burn-in, then scaled by
// `frame_height / ASS_PLAY_RES_Y` exactly as an ASS player scales
// PlayRes coordinates to the video), text colour, vertical
// position, horizontal alignment, background box (+ colour), and
// the hidden/blank/degenerate/active-window selection (hidden
// parity pinned by test — before T3040 there was no preview cue
// paint to show a hidden cue with). Deliberate divergences, all
// preview-only: `font_family` is not honoured (egui's proportional
// font has no family selection here, so every cue paints in the
// pane font); `stroke_width`/`stroke_color`/shadow/box fields stay
// unconsumed (burn-in renders stroke as an ASS outline; egui text
// carries no outline here); a fully transparent text colour reads
// as burn-in's white fallback instead of painting invisible text;
// and the background-box padding/margins are the fixed fractions
// below (burn-in has no filled box to take them from).
// ---------------------------------------------------------------------------

/// Frame fraction inset on every side for a caption block's
/// position anchor (T3040): the block's top/center/bottom and
/// start/center/end edges sit this far inside the painted frame
/// rect (per axis). Preview-only — burn-in ASS uses fixed 10-unit
/// margins on a 1920x1080 PlayRes, which egui points cannot take
/// literally at preview sizes.
pub const CAPTION_MARGIN_FRACTION: f32 = 0.04;

/// Background-box padding per side, as a fraction of the cue font
/// size (T3040): x (`0.30`) and y (`0.15`) components of the padding
/// [`paint_preview_captions`] expands the measured text block by
/// when the cue's background colour is present. Preview-only (no
/// burn-in filled box exists to mirror).
pub const CAPTION_BACKGROUND_PADDING_X_FRACTION: f32 = 0.30;
/// See [`CAPTION_BACKGROUND_PADDING_X_FRACTION`].
pub const CAPTION_BACKGROUND_PADDING_Y_FRACTION: f32 = 0.15;

/// Vertical placement of a caption cue block (T3040): the model's
/// `style.position` spellings, mapped exactly as burn-in maps them
/// ([`caption_position_from_str`] mirrors
/// `ass_style_from_subtitle`'s position -> ASS alignment table,
/// minus the horizontal component, which burn-in always centres).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptionPosition {
    /// `"top"` — ASS alignment 8's row.
    Top,
    /// `"center"` — ASS alignment 5's row.
    Center,
    /// `"bottom"` — ASS alignment 2's row; also the fallback for
    /// absent/unknown spellings (burn-in's builder-default fallback)
    /// and the [`Default`].
    #[default]
    Bottom,
}

/// Horizontal alignment of a caption cue block (T3040): the model's
/// `cue_settings.align` spellings (`"start" | "center" | "end"`,
/// with `"left"`/`"right"` as the model's documented aliases).
/// No burn-in consumer reads this field (its `CaptionCueView`
/// carrier has no cue settings); preview is its first native
/// consumer, following the inspector's T3034 read (absent/unknown
/// reads as Center, the web `cue.align ?? "center"` default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptionAlign {
    /// `"start"` / `"left"` — block at the frame's left margin,
    /// each line left-aligned inside it.
    Start,
    /// `"center"` — and the [`Default`] for absent/unknown
    /// spellings.
    #[default]
    Center,
    /// `"end"` / `"right"` — block at the frame's right margin,
    /// each line right-aligned inside it.
    End,
}

/// Read a stored `style.position` spelling (T3040): trimmed,
/// case-insensitive `"top"`/`"center"`; anything else (including
/// empty) reads as [`CaptionPosition::Bottom`] — burn-in's
/// fallback. Pure.
pub fn caption_position_from_str(value: &str) -> CaptionPosition {
    match value.trim().to_ascii_lowercase().as_str() {
        "top" => CaptionPosition::Top,
        "center" => CaptionPosition::Center,
        _ => CaptionPosition::Bottom,
    }
}

/// Read a stored `cue_settings.align` spelling (T3040): trimmed,
/// case-insensitive `"start"`/`"left"` -> Start, `"end"`/`"right"`
/// -> End, anything else (including `None`) -> Center. Pure.
pub fn caption_align_from_str(value: Option<&str>) -> CaptionAlign {
    match value
        .map(|value| value.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("start") | Some("left") => CaptionAlign::Start,
        Some("end") | Some("right") => CaptionAlign::End,
        _ => CaptionAlign::Center,
    }
}

/// Indices of the cues [`paint_preview_captions`] draws at
/// `playhead_sec` (T3040), sorted by (sanitized) start then end —
/// burn-in's `exportable_cues` order, so overlapping cues paint in
/// the same sequence burn-in emits them. Selection mirrors burn-in
/// exactly, plus the active window:
///
/// * hidden cues (`hidden == Some(true)`) are skipped (T2983:
///   `build_ass_with_style`'s `!cue.hidden` filter — before T3040
///   preview painted no cues at all, so this pins the parity the
///   new paint path must keep);
/// * blank-text cues and cues whose sanitized end is not strictly
///   after their sanitized start are skipped (times sanitized like
///   `sanitize_sec`: non-finite/negative -> `0.0`);
/// * the cue must be active at the sanitized playhead:
///   `start <= playhead < end` (the ASS Dialogue `[start, end)`
///   window).
///
/// Pure: reads `subtitles` only.
pub fn active_caption_cue_indices(
    subtitles: &[crate::model::Subtitle],
    playhead_sec: f64,
) -> Vec<usize> {
    let playhead = sanitize_sec(playhead_sec);
    let mut indices: Vec<usize> = subtitles
        .iter()
        .enumerate()
        .filter(|(_, cue)| {
            !cue.hidden.unwrap_or(false)
                && !cue.text.trim().is_empty()
                && sanitize_sec(cue.end_time) > sanitize_sec(cue.start_time)
                && sanitize_sec(cue.start_time) <= playhead
                && playhead < sanitize_sec(cue.end_time)
        })
        .map(|(index, _)| index)
        .collect();
    indices.sort_by(|&a, &b| {
        sanitize_sec(subtitles[a].start_time)
            .partial_cmp(&sanitize_sec(subtitles[b].start_time))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                sanitize_sec(subtitles[a].end_time)
                    .partial_cmp(&sanitize_sec(subtitles[b].end_time))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.cmp(&b))
    });
    indices
}

/// Parse a CSS colour string into a straight-alpha [`Color32`]
/// (T3040), mirroring the inspector's T3034 picker parser
/// (`parse_css_color_rgba`, private there): `#RGB`, `#RRGGBB` and
/// `#RRGGBBAA` hex (case-insensitive), `rgb()`/`rgba()` with numeric
/// (non-percentage) channels clamped to range, and the keyword
/// `transparent` (transparent black). Anything else — colour names,
/// percentages, other digit counts — returns `None`; callers
/// substitute their documented fallback. Pure.
fn parse_caption_css_color(value: &str) -> Option<Color32> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("transparent") {
        return Some(Color32::TRANSPARENT);
    }
    if let Some(hex) = value.strip_prefix('#') {
        if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |digits: &str| -> Option<u8> { u8::from_str_radix(digits, 16).ok() };
        return match hex.len() {
            3 => {
                let nibble = |index: usize| -> Option<u8> {
                    let digit = u8::from_str_radix(&hex[index..index + 1], 16).ok()?;
                    Some(digit * 17)
                };
                Some(Color32::from_rgba_unmultiplied(
                    nibble(0)?,
                    nibble(1)?,
                    nibble(2)?,
                    255,
                ))
            }
            6 => Some(Color32::from_rgba_unmultiplied(
                byte(&hex[0..2])?,
                byte(&hex[2..4])?,
                byte(&hex[4..6])?,
                255,
            )),
            8 => Some(Color32::from_rgba_unmultiplied(
                byte(&hex[0..2])?,
                byte(&hex[2..4])?,
                byte(&hex[4..6])?,
                byte(&hex[6..8])?,
            )),
            _ => None,
        };
    }
    let lower = value.to_ascii_lowercase();
    let inner = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))?;
    let inner = inner.strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let channel = |text: &str| -> Option<u8> {
        let number: f64 = text.parse().ok()?;
        Some(number.clamp(0.0, 255.0).round() as u8)
    };
    let alpha = if parts.len() == 4 {
        let number: f64 = parts[3].parse().ok()?;
        (number.clamp(0.0, 1.0) * 255.0).round() as u8
    } else {
        255
    };
    Some(Color32::from_rgba_unmultiplied(
        channel(parts[0])?,
        channel(parts[1])?,
        channel(parts[2])?,
        alpha,
    ))
}

/// Alpha byte for the web-fallback background box below: `179`,
/// i.e. `round(0.7 * 255)` = `round(178.5)` under round-half-
/// away-from-zero — the same convention that maps
/// `round(0.5 * 255)` to `128` elsewhere in this file. Single
/// source for the fallback alpha, so it agrees with
/// [`parse_caption_css_color`]'s computed alpha for a parsed
/// `rgba(0, 0, 0, 0.7)`.
const CAPTION_BACKGROUND_FALLBACK_ALPHA: u8 = 179;

/// The web-fallback background box colour (T3040): straight
/// `rgba(0, 0, 0, 0.7)` — the inspector's unparseable-background
/// fallback (`SubtitleCueProps::from_model_subtitle`, web
/// `backgroundChannels`), alpha byte
/// [`CAPTION_BACKGROUND_FALLBACK_ALPHA`] (`round(0.7 * 255)`).
fn caption_background_fallback_color() -> Color32 {
    Color32::from_rgba_unmultiplied(0, 0, 0, CAPTION_BACKGROUND_FALLBACK_ALPHA)
}

/// The text colour [`paint_preview_captions`] paints a cue with
/// (T3040): the model's `style.color` parsed as CSS (see
/// `parse_caption_css_color`), falling back to opaque white —
/// burn-in's fallback for an unparseable colour
/// (`ass_style_from_subtitle`). An absent style, an unparseable
/// colour, and a fully transparent colour all read as that white:
/// burn-in's hex parser rejects `transparent` to white too, and
/// preview must never paint a cue invisible where burn-in shows
/// it. (Divergence: a parseable `rgba(...)` text colour keeps its
/// alpha here, where burn-in's alpha-less primary drops it.) Pure.
pub fn caption_text_color(style: Option<&crate::model::SubtitleStyle>) -> Color32 {
    let Some(style) = style else {
        return Color32::WHITE;
    };
    parse_caption_css_color(&style.color)
        .filter(|color| color.a() > 0)
        .unwrap_or(Color32::WHITE)
}

/// The background-box colour for a cue (T3040), or `None` when no
/// box paints: an absent style (unstyled cues carry no box — the
/// inspector's seeded default), the keyword `transparent` (the
/// model's "no box" spelling, T3034), and any colour whose alpha
/// byte is `0` paint nothing. A present, non-transparent but
/// unparseable `background_color` paints the web fallback
/// `rgba(0, 0, 0, 0.7)` (mirroring the inspector's seed of a
/// stored-but-unparseable background: box shown at the fallback).
/// Burn-in consumes none of this (fixed opaque-black BackColour);
/// preview is its first native consumer. Pure.
pub fn caption_background_color(
    style: Option<&crate::model::SubtitleStyle>,
) -> Option<Color32> {
    let style = style?;
    if style
        .background_color
        .trim()
        .eq_ignore_ascii_case("transparent")
    {
        return None;
    }
    let color = parse_caption_css_color(&style.background_color)
        .unwrap_or_else(caption_background_fallback_color);
    if color.a() == 0 {
        None
    } else {
        Some(color)
    }
}

/// The egui font size (points) [`paint_preview_captions`] paints a
/// cue at (T3040): the model's `font_size` clamped to the ASS
/// sanitized range `12..=200` (non-finite/absent -> the `48`
/// default — burn-in's `ass_style_from_subtitle` rounding aside,
/// kept fractional here since egui sizes are fractional), scaled
/// from the burn-in PlayRes height to the painted frame height
/// (`base * frame_height / ASS_PLAY_RES_Y`, exactly as an ASS
/// player scales PlayRes coordinates: a `48` cue is `48`pt on a
/// 1080-tall painted frame, `24`pt on a 540-tall one). A
/// non-finite/non-positive `frame_height` yields the unscaled
/// base. Pure.
pub fn caption_font_size_points(font_size: Option<f64>, frame_height: f32) -> f32 {
    let base = match font_size {
        Some(value) if value.is_finite() => {
            value.clamp(
                crate::inspector::MIN_SUBTITLE_FONT_SIZE,
                crate::inspector::MAX_SUBTITLE_FONT_SIZE,
            ) as f32
        }
        _ => crate::inspector::DEFAULT_SUBTITLE_FONT_SIZE as f32,
    };
    if !frame_height.is_finite() || frame_height <= 0.0 {
        return base;
    }
    let scaled = base * frame_height / crate::captions::ASS_PLAY_RES_Y as f32;
    if scaled.is_finite() && scaled > 0.0 {
        scaled
    } else {
        base
    }
}

/// The resolved paint geometry of one caption cue block (T3040):
/// where its text lines anchor, and the rect its background box
/// fills when the cue carries one. Produced by
/// [`caption_cue_layout`]; consumed by [`paint_preview_captions`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptionCueLayout {
    /// The background-box rect (the whole block incl. padding) when
    /// the cue carries a background colour, or `None` — the
    /// present/absent half of the layout. Equal to the block rect
    /// exactly when present.
    pub background_rect: Option<Rect>,
    /// The background colour [`background_rect`](Self::background_rect)
    /// fills with (`None` exactly when the rect is `None`).
    pub background_color: Option<Color32>,
    /// The text area inside the padding: lines anchor horizontally
    /// per the cue's alignment and stack from its top.
    pub text_rect: Rect,
    /// Anchor point for `painter.text`: x is the text rect's left
    /// (Start), centre (Center) or right (End); y is its top.
    pub anchor: Pos2,
    /// The `Align2` pairing with [`anchor`](Self::anchor):
    /// `LEFT_TOP`/`CENTER_TOP`/`RIGHT_TOP` per alignment.
    pub align2: Align2,
}

/// Resolve one cue block's layout inside `frame_rect` (T3040): the
/// pure geometry [`paint_preview_captions`] draws and the tables
/// the unit tests pin.
///
/// The block measures `text_size + 2 * padding`. Its x follows
/// `align` at [`CAPTION_MARGIN_FRACTION`] of the frame width inside
/// the frame (left edge / centred / right edge), its y follows
/// `position` at the same fraction of the frame height (top /
/// centred / bottom). A block that fits is then clamped fully
/// inside `frame_rect`; an oversize block starts at the frame's
/// left/top edge. `background_rect` is the block rect when
/// `background` is a non-transparent colour, else `None` (a
/// zero-alpha colour counts as absent); `text_rect` is the block
/// inset by `padding`.
///
/// `None` for an invalid `frame_rect` (see `fit_box_is_valid`), a
/// non-finite or non-positive `text_size`, or a non-finite/negative
/// `padding`. Pure.
pub fn caption_cue_layout(
    frame_rect: Rect,
    position: CaptionPosition,
    align: CaptionAlign,
    text_size: Vec2,
    padding: Vec2,
    background: Option<Color32>,
) -> Option<CaptionCueLayout> {
    if !fit_box_is_valid(frame_rect) {
        return None;
    }
    if !text_size.x.is_finite()
        || !text_size.y.is_finite()
        || text_size.x <= 0.0
        || text_size.y <= 0.0
    {
        return None;
    }
    if !padding.x.is_finite() || !padding.y.is_finite() || padding.x < 0.0 || padding.y < 0.0 {
        return None;
    }
    let block_size = text_size + 2.0 * padding;
    let margin_x = frame_rect.width() * CAPTION_MARGIN_FRACTION;
    let margin_y = frame_rect.height() * CAPTION_MARGIN_FRACTION;
    let mut x = match align {
        CaptionAlign::Start => frame_rect.left() + margin_x,
        CaptionAlign::Center => frame_rect.center().x - block_size.x * 0.5,
        CaptionAlign::End => frame_rect.right() - margin_x - block_size.x,
    };
    if block_size.x <= frame_rect.width() {
        x = x.clamp(frame_rect.left(), frame_rect.right() - block_size.x);
    } else {
        x = frame_rect.left();
    }
    let mut y = match position {
        CaptionPosition::Top => frame_rect.top() + margin_y,
        CaptionPosition::Center => frame_rect.center().y - block_size.y * 0.5,
        CaptionPosition::Bottom => frame_rect.bottom() - margin_y - block_size.y,
    };
    if block_size.y <= frame_rect.height() {
        y = y.clamp(frame_rect.top(), frame_rect.bottom() - block_size.y);
    } else {
        y = frame_rect.top();
    }
    let block_rect = Rect::from_min_size(Pos2::new(x, y), block_size);
    let text_rect = Rect::from_min_max(
        Pos2::new(block_rect.left() + padding.x, block_rect.top() + padding.y),
        Pos2::new(block_rect.right() - padding.x, block_rect.bottom() - padding.y),
    );
    let background_color = background.filter(|color| color.a() > 0);
    let (anchor_x, align2) = match align {
        CaptionAlign::Start => (text_rect.left(), Align2::LEFT_TOP),
        CaptionAlign::Center => (text_rect.center().x, Align2::CENTER_TOP),
        CaptionAlign::End => (text_rect.right(), Align2::RIGHT_TOP),
    };
    Some(CaptionCueLayout {
        background_rect: background_color.map(|_| block_rect),
        background_color,
        text_rect,
        anchor: Pos2::new(anchor_x, text_rect.top()),
        align2,
    })
}

/// The painted lines of one cue (T3040): the text's lines with
/// CR/LF normalized and leading/trailing blank lines dropped
/// (burn-in's `escape_ass_text` trim), interior blank lines kept,
/// and a non-blank speaker prefixed to the first line as
/// `Speaker: ` (burn-in's Dialogue body; the speaker is trimmed
/// with CR/LF -> space). Pure.
fn caption_cue_lines(cue: &crate::model::Subtitle) -> Vec<String> {
    let normalized = cue.text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = normalized.lines().collect();
    while matches!(lines.first(), Some(line) if line.trim().is_empty()) {
        lines.remove(0);
    }
    while matches!(lines.last(), Some(line) if line.trim().is_empty()) {
        lines.pop();
    }
    let mut owned: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
    if let Some(speaker) = cue.speaker.as_deref() {
        if !speaker.trim().is_empty() {
            if let Some(first) = owned.first_mut() {
                let speaker = speaker.trim().replace(['\r', '\n'], " ");
                *first = format!("{speaker}: {first}");
            }
        }
    }
    owned
}

/// Paints the caption cues active at `playhead_sec` over
/// `frame_rect` with `painter` (T3040): selection via
/// [`active_caption_cue_indices`] (hidden cues skipped — T2983
/// burn-in parity), then per cue the background box (when
/// [`caption_background_color`] yields one), and its lines laid out
/// by [`caption_cue_layout`] from the resolved font size
/// ([`caption_font_size_points`]), text colour
/// ([`caption_text_color`]), vertical position
/// (`style.position`), and horizontal alignment
/// (`cue_settings.align`). Lines are measured with
/// `layout_no_wrap`; the block is the widest line by the summed
/// line heights, expanded by
/// [`CAPTION_BACKGROUND_PADDING_X_FRACTION`]/
/// [`CAPTION_BACKGROUND_PADDING_Y_FRACTION`] of the font size.
///
/// Paint-only and decorative: allocates no [`Ui`] space and takes
/// no sense, so captions can never capture a click; the caller owns
/// clipping ([`PreviewPane::ui`] clips to the picture rect when
/// zoomed past 100, exactly like the frame image, guides and
/// planar quad). An empty `subtitles`, no active cue, or an
/// invalid `frame_rect` paints nothing. The [`PreviewPane::ui`]
/// call sites paint after the planar quad and before the transport
/// bar; an embedder painting the pane texture manually may call
/// this with the rect it painted into.
pub fn paint_preview_captions(
    painter: &Painter,
    frame_rect: Rect,
    subtitles: &[crate::model::Subtitle],
    playhead_sec: f64,
) {
    if subtitles.is_empty() || !fit_box_is_valid(frame_rect) {
        return;
    }
    for index in active_caption_cue_indices(subtitles, playhead_sec) {
        let cue = &subtitles[index];
        let style = cue.style.as_ref();
        let font_size = caption_font_size_points(
            style.map(|style| style.font_size),
            frame_rect.height(),
        );
        let font_id = FontId::proportional(font_size);
        let text_color = caption_text_color(style);
        let background = caption_background_color(style);
        let lines = caption_cue_lines(cue);
        if lines.is_empty() {
            continue;
        }
        let mut text_width = 0.0f32;
        let mut line_height = 0.0f32;
        for line in &lines {
            let galley = painter.layout_no_wrap(line.clone(), font_id.clone(), text_color);
            text_width = text_width.max(galley.size().x);
            line_height = line_height.max(galley.size().y);
        }
        if !text_width.is_finite()
            || !line_height.is_finite()
            || text_width <= 0.0
            || line_height <= 0.0
        {
            continue;
        }
        let text_size = Vec2::new(text_width, line_height * lines.len() as f32);
        let padding = Vec2::new(
            font_size * CAPTION_BACKGROUND_PADDING_X_FRACTION,
            font_size * CAPTION_BACKGROUND_PADDING_Y_FRACTION,
        );
        let position = style
            .map(|style| caption_position_from_str(&style.position))
            .unwrap_or_default();
        let align = caption_align_from_str(
            cue.cue_settings
                .as_ref()
                .and_then(|settings| settings.align.as_deref()),
        );
        let Some(layout) = caption_cue_layout(
            frame_rect,
            position,
            align,
            text_size,
            padding,
            background,
        ) else {
            continue;
        };
        if let (Some(rect), Some(color)) = (layout.background_rect, layout.background_color) {
            painter.rect_filled(rect, 2.0, color);
        }
        let mut y = layout.anchor.y;
        for line in &lines {
            if !line.trim().is_empty() {
                painter.text(
                    Pos2::new(layout.anchor.x, y),
                    layout.align2,
                    line.as_str(),
                    font_id.clone(),
                    text_color,
                );
            }
            y += line_height;
        }
    }
}

// ---------------------------------------------------------------------------
// Colour scopes panel (T1738; MIGRATION 3.3.8 mount)
//
// Mounts the landed scope helpers on the preview pane's retained frame
// ([`PreviewPane::frame_rgba`]): histogram and vectorscope from
// `crate::color`, waveform scope from `crate::waveform`. Before T1738
// this module painted no scopes at all — grepping `scope` here only
// found the retained-RGBA docs (T1653) that anticipated them, plus the
// builders' own painters, which had no preview-pane caller.
// ---------------------------------------------------------------------------

/// Horizontal (x) bin count of the waveform scope built by
/// [`paint_scopes`]: frames wider than this fold several columns per
/// bin in [`crate::waveform::waveform_scope_from_rgba`]. Fixed at
/// panel-build time (not tied to the painted [`Ui`] size), so the data
/// grid is stable across resizes; well under the builder's
/// 512-per-axis cap.
pub const SCOPES_WAVEFORM_BIN_WIDTH: u32 = 128;
/// Vertical (luma) bin count of the waveform scope built by
/// [`paint_scopes`] (see [`SCOPES_WAVEFORM_BIN_WIDTH`]).
pub const SCOPES_WAVEFORM_BIN_HEIGHT: u32 = 96;
/// Height (points) painted for the waveform scope by [`paint_scopes`]:
/// the histogram paints at [`crate::color::HISTOGRAM_HEIGHT`] and the
/// vectorscope at [`crate::color::VECTORSCOPE_HEIGHT`], so the waveform
/// gets the same 96pt track as the histogram rather than the taller
/// vectorscope's 160pt.
pub const SCOPES_WAVEFORM_HEIGHT: f32 = 96.0;

/// Largest frame dimension (either axis, pixels) fed to the scope
/// builders by [`paint_scopes`] (T2268, perf audit #1): frames with
/// either axis above this are centre-sampled down to fit before any
/// builder runs, so 1080p/4K retained frames cost a ~320px scan per
/// enabled scope instead of a full-resolution one.
///
/// API evidence for downscaling here rather than striding inside the
/// builders: none of the three builders accepts a stride/step/sample
/// parameter — `crate::color::histogram_from_rgba(rgba, width,
/// height)`, `crate::color::vectorscope_from_rgba(rgba, width,
/// height, grid)` and
/// `crate::waveform::waveform_scope_from_rgba(rgba, width, height,
/// scope_width, scope_height)` each scan every one of `width *
/// height` pixels (the waveform builder folds columns into its bin
/// grid only *after* visiting each pixel). There is also no existing
/// RGBA downscale/resize helper in this crate to reuse (the preview's
/// thumbnail upload takes caller-sized bytes as-is), so
/// [`scopes_downscale_nearest`] is the one small pure downscaler.
/// Frames already within this cap are passed to the builders
/// borrowed, byte-for-byte, so small frames keep exact counts.
pub const SCOPES_MAX_DIMENSION: u32 = 320;

/// Which scopes [`paint_scopes`] paints, as plain opt-in flags the
/// app owns (checkboxes bind the fields directly; the `toggle_*`
/// methods are the pure, [`Ui`]-free flips for menus/keyboard/app
/// logic).
///
/// [`Default`] is all-`false` — deliberately *not* "waveform on": the
/// panel must allocate nothing for existing preview-pane hosts until
/// the app follow-up mounts it, and a changed default layout would be
/// a surprise. An app that wants a scope visible on open presets it
/// explicitly, e.g. `ScopesPanelState { show_waveform: true,
/// ..Default::default() }`. (The `crate::color` combined scopes
/// section instead defaults its scopes on via collapsible headers;
/// this panel's flags have no header, so all-off is its neutral
/// state.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScopesPanelState {
    /// Paint the histogram scope (labelled exactly `"Histogram"`).
    pub show_histogram: bool,
    /// Paint the waveform scope (labelled exactly `"Waveform"`).
    pub show_waveform: bool,
    /// Paint the vectorscope (labelled exactly `"Vectorscope"`).
    pub show_vectorscope: bool,
}

impl ScopesPanelState {
    /// All scopes off (see the struct docs for why this is the
    /// default).
    pub fn new() -> Self {
        Self {
            show_histogram: false,
            show_waveform: false,
            show_vectorscope: false,
        }
    }

    /// Flip [`show_histogram`](Self::show_histogram) only. Pure.
    pub fn toggle_histogram(&mut self) {
        self.show_histogram = !self.show_histogram;
    }

    /// Flip [`show_waveform`](Self::show_waveform) only. Pure.
    pub fn toggle_waveform(&mut self) {
        self.show_waveform = !self.show_waveform;
    }

    /// Flip [`show_vectorscope`](Self::show_vectorscope) only. Pure.
    pub fn toggle_vectorscope(&mut self) {
        self.show_vectorscope = !self.show_vectorscope;
    }
}

impl Default for ScopesPanelState {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `rgba` holds a complete `width` x `height` packed frame
/// for [`paint_scopes`]: both dimensions nonzero (and not overflowing
/// `width * height * 4`) and at least that many bytes present (extra
/// trailing bytes are fine — the builders ignore them). Pure; the
/// single degenerate-input gate shared by the tests and the paint
/// path, so the two can never drift apart.
fn scopes_input_usable(rgba: &[u8], width: u32, height: u32) -> bool {
    match expected_rgba_bytes(width, height) {
        Some(expected) => rgba.len() >= expected,
        None => false,
    }
}

/// Downscaled dimensions for a `width` x `height` frame capped so
/// neither axis exceeds `max_dimension`, preserving aspect ratio
/// (integer floor per axis, each axis at least 1 for a nonzero
/// input axis): `1920x1080` at cap 320 is `320x180`. A frame already
/// within the cap — or a zero dimension, or a zero cap — is returned
/// unchanged. Pure.
fn scopes_downscaled_dimensions(width: u32, height: u32, max_dimension: u32) -> (u32, u32) {
    if width == 0 || height == 0 || max_dimension == 0 {
        return (width, height);
    }
    if width <= max_dimension && height <= max_dimension {
        return (width, height);
    }
    let longest = u64::from(width.max(height));
    let cap = u64::from(max_dimension);
    let scaled = |axis: u32| -> u32 {
        ((u64::from(axis) * cap) / longest).max(1) as u32
    };
    (scaled(width), scaled(height))
}

/// Centre-sampled nearest-neighbour downscale of the `width` x
/// `height` packed RGBA frame in `rgba` to
/// [`scopes_downscaled_dimensions`] at `max_dimension` (T2268):
/// output pixel `(dx, dy)` copies the source pixel nearest its cell
/// centre, `src = ((2*d + 1) * src_dim) / (2 * dst_dim)` per axis
/// (clamped to the last source pixel), so only one source pixel per
/// output pixel is read — the cost is O(dst pixels), not O(src
/// pixels), unlike a box average which must visit every source
/// pixel. Colour values are copied verbatim (alpha byte included,
/// though the scope builders ignore it); the result is exactly
/// `dst_width * dst_height * 4` bytes (trailing input bytes beyond
/// one frame are dropped, matching the builders).
///
/// Returns `None` when the input is not [`scopes_input_usable`],
/// when `max_dimension` is `0`, or when the output byte count
/// overflows. A frame already within the cap returns an owned copy
/// at its original dimensions (callers that want the zero-copy path
/// use [`scope_compute_frame`]). Pure.
fn scopes_downscale_nearest(
    rgba: &[u8],
    width: u32,
    height: u32,
    max_dimension: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    if max_dimension == 0 || !scopes_input_usable(rgba, width, height) {
        return None;
    }
    let (dst_width, dst_height) = scopes_downscaled_dimensions(width, height, max_dimension);
    let byte_len = expected_rgba_bytes(dst_width, dst_height)?;
    let mut out = vec![0u8; byte_len];
    for dy in 0..dst_height {
        let src_y = (((2 * u64::from(dy) + 1) * u64::from(height)) / (2 * u64::from(dst_height)))
            .min(u64::from(height - 1)) as u32;
        for dx in 0..dst_width {
            let src_x =
                (((2 * u64::from(dx) + 1) * u64::from(width)) / (2 * u64::from(dst_width)))
                    .min(u64::from(width - 1)) as u32;
            let src = (u64::from(src_y) * u64::from(width) + u64::from(src_x)) as usize * 4;
            let dst = (dy as usize * dst_width as usize + dx as usize) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    Some((out, dst_width, dst_height))
}

/// The frame [`paint_scopes`] actually feeds the scope builders:
/// the caller's own bytes borrowed when the frame fits
/// [`SCOPES_MAX_DIMENSION`] (exact, zero-copy), otherwise one shared
/// [`scopes_downscale_nearest`] copy reused by every enabled scope
/// (one sampled pass, not one per scope). See [`ScopeComputeFrame`].
enum ScopeComputeFrame<'a> {
    /// Original frame, within the cap: borrowed, truncated to
    /// exactly `width * height * 4` bytes.
    Borrowed(&'a [u8], u32, u32),
    /// Downscaled copy above the cap.
    Owned(Vec<u8>, u32, u32),
}

impl ScopeComputeFrame<'_> {
    fn rgba(&self) -> &[u8] {
        match self {
            ScopeComputeFrame::Borrowed(rgba, ..) => rgba,
            ScopeComputeFrame::Owned(rgba, ..) => rgba,
        }
    }

    fn width(&self) -> u32 {
        match self {
            ScopeComputeFrame::Borrowed(_, width, _) => *width,
            ScopeComputeFrame::Owned(_, width, _) => *width,
        }
    }

    fn height(&self) -> u32 {
        match self {
            ScopeComputeFrame::Borrowed(_, _, height) => *height,
            ScopeComputeFrame::Owned(_, _, height) => *height,
        }
    }
}

/// Builds the [`ScopeComputeFrame`] for `paint_scopes` from the
/// `width` x `height` packed RGBA frame in `rgba`, or `None` for
/// the same degenerate inputs [`paint_scopes`] already rejects
/// (see [`scopes_input_usable`]). Pure apart from the one downscale
/// allocation above the cap.
fn scope_compute_frame(rgba: &[u8], width: u32, height: u32) -> Option<ScopeComputeFrame<'_>> {
    let expected = expected_rgba_bytes(width, height)?;
    if rgba.len() < expected {
        return None;
    }
    let (dst_width, dst_height) =
        scopes_downscaled_dimensions(width, height, SCOPES_MAX_DIMENSION);
    if dst_width == width && dst_height == height {
        Some(ScopeComputeFrame::Borrowed(
            &rgba[..expected],
            width,
            height,
        ))
    } else {
        scopes_downscale_nearest(rgba, width, height, SCOPES_MAX_DIMENSION)
            .map(|(bytes, w, h)| ScopeComputeFrame::Owned(bytes, w, h))
    }
}

/// Paints each enabled scope of `state` from the `width` x `height`
/// packed RGBA frame in `rgba` (stride 4, byte order R, G, B, A;
/// alpha ignored), stacked vertically in histogram, waveform,
/// vectorscope order, each under its exact small label (`"Histogram"`,
/// `"Waveform"`, `"Vectorscope"` — plain labels, not the collapsible
/// headers `crate::color`'s sections use). The data is built fresh on
/// every call, only for the enabled scopes, via the landed builders:
///
/// - histogram: [`crate::color::histogram_from_rgba`], painted by
///   [`crate::color::paint_histogram`] at
///   [`crate::color::HISTOGRAM_HEIGHT`] points tall;
/// - waveform: [`crate::waveform::waveform_scope_from_rgba`] at the
///   fixed [`SCOPES_WAVEFORM_BIN_WIDTH`] x
///   [`SCOPES_WAVEFORM_BIN_HEIGHT`] bin grid (128x96), painted by
///   [`crate::waveform::paint_waveform_scope`] at
///   [`SCOPES_WAVEFORM_HEIGHT`] points tall;
/// - vectorscope: [`crate::color::vectorscope_from_rgba`] at
///   [`crate::color::SCOPES_VECTORSCOPE_GRID`], painted by
///   [`crate::color::paint_vectorscope`] at
///   [`crate::color::VECTORSCOPE_HEIGHT`] points tall.
///
/// Scope-compute input is downscaled first (T2268): none of the
/// three builders takes a stride/step, and each scans every input
/// pixel, so a frame with either axis above
/// [`SCOPES_MAX_DIMENSION`] (320) is centre-sampled down to fit
/// ([`scopes_downscale_nearest`]) once and the one shared copy feeds
/// every enabled builder; frames within the cap are borrowed
/// byte-for-byte (exact counts). Only builder *totals* / bin counts
/// scale with the sample count — every scope painter normalises by
/// its own maximum, so shapes are unaffected. Painter rect counts
/// are already bounded by the builders' grids, which the downscale
/// does not change: the vectorscope builds at grid 64 (4,096 bins,
/// and `paint_vectorscope` in `crate::color` stride-caps any finer
/// grid's painted blocks at 128x128) and the waveform at 128x96
/// bins (at most three channel rects per nonzero bin).
///
/// Every scope paints at the full available width (0 when the
/// available width is non-finite/non-positive, which the paint
/// helpers turn into a no-op for that scope). If a builder returns
/// `None` for an enabled scope, that scope (label included) is
/// skipped.
///
/// Degenerate input — zero dimensions, an empty/short buffer,
/// `width * height * 4` overflowing, or no scope enabled in `state`
/// — paints nothing, allocates zero space
/// (`ui.allocate_exact_size(Vec2::ZERO, ..)`), and returns without
/// building any scope data, so a missing/stale frame never shows as
/// live scopes and the all-off default costs no layout. (Unlike
/// `crate::color::render_scopes_section_with_dimensions`, which
/// paints a placeholder label, this panel owns no placeholder text:
/// the mounting app decides what an empty scopes area says.)
///
/// App mount follow-up (not wired here; [`PreviewPane::ui`] is
/// unchanged): the app keeps a [`ScopesPanelState`] field, feeds it
/// from its own toggles/checkboxes, and calls this beside or below
/// the pane with the retained frame's bytes and dimensions:
///
/// ```text
/// if let Some((rgba, width, height)) = pane.frame_rgba() {
///     paint_scopes(ui, rgba, width, height, &scopes_state);
/// }
/// ```
pub fn paint_scopes(
    ui: &mut Ui,
    rgba: &[u8],
    width: u32,
    height: u32,
    state: &ScopesPanelState,
) {
    let any_enabled = state.show_histogram || state.show_waveform || state.show_vectorscope;
    if !any_enabled || !scopes_input_usable(rgba, width, height) {
        let _ = ui.allocate_exact_size(Vec2::ZERO, Sense::hover());
        return;
    }
    // One compute frame for every enabled scope (T2268): borrowed
    // exact bytes within `SCOPES_MAX_DIMENSION`, else a single
    // shared centre-sampled downscale — never a full-resolution
    // scan per scope, and never a copy per scope.
    let Some(frame) = scope_compute_frame(rgba, width, height) else {
        let _ = ui.allocate_exact_size(Vec2::ZERO, Sense::hover());
        return;
    };
    let (rgba, width, height) = (frame.rgba(), frame.width(), frame.height());
    let width_points = {
        let available = ui.available_width();
        if available.is_finite() && available > 0.0 {
            available
        } else {
            0.0
        }
    };
    if state.show_histogram {
        if let Some(hist) = crate::color::histogram_from_rgba(rgba, width, height) {
            ui.label("Histogram");
            crate::color::paint_histogram(
                ui,
                &hist,
                Vec2::new(width_points, crate::color::HISTOGRAM_HEIGHT),
            );
        }
    }
    if state.show_waveform {
        if let Some(data) = crate::waveform::waveform_scope_from_rgba(
            rgba,
            width,
            height,
            SCOPES_WAVEFORM_BIN_WIDTH,
            SCOPES_WAVEFORM_BIN_HEIGHT,
        ) {
            ui.label("Waveform");
            crate::waveform::paint_waveform_scope(
                ui,
                &data,
                Vec2::new(width_points, SCOPES_WAVEFORM_HEIGHT),
            );
        }
    }
    if state.show_vectorscope {
        if let Some(data) = crate::color::vectorscope_from_rgba(
            rgba,
            width,
            height,
            crate::color::SCOPES_VECTORSCOPE_GRID,
        ) {
            ui.label("Vectorscope");
            crate::color::paint_vectorscope(
                ui,
                &data,
                Vec2::new(width_points, crate::color::VECTORSCOPE_HEIGHT),
            );
        }
    }
}

/// [`paint_scopes`] under the `render_*_panel` naming the other
/// panels in this crate use (cf. `crate::color::render_color_panel`):
/// the name an app mounting the preview scopes area reaches for. Pure
/// delegation — same degenerate-input rule (paint nothing, allocate
/// zero, return), same labels and order.
pub fn render_scopes_panel(
    ui: &mut Ui,
    rgba: &[u8],
    width: u32,
    height: u32,
    state: &ScopesPanelState,
) {
    paint_scopes(ui, rgba, width, height, state);
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // --- raw RGBA -> ColorImage validation ---------------------------------

    #[test]
    fn rgba_to_color_image_exact_pixels() {
        let rgba = [
            255, 0, 0, 255, // red
            0, 255, 0, 128, // translucent green
            0, 0, 255, 255, // blue
            10, 20, 30, 40, // arbitrary
        ];
        let image = rgba_to_color_image(&rgba, 2, 2).expect("2x2 RGBA");
        assert_eq!(image.size, [2, 2]);
        assert_eq!(image.pixels.len(), 4);
        assert_eq!(image.pixels[0], Color32::from_rgba_unmultiplied(255, 0, 0, 255));
        assert_eq!(image.pixels[1], Color32::from_rgba_unmultiplied(0, 255, 0, 128));
        assert_eq!(image.pixels[3], Color32::from_rgba_unmultiplied(10, 20, 30, 40));
    }

    #[test]
    fn rgba_to_color_image_truncates_extra_bytes() {
        // desktop-tauri semantics: stdout may carry more than one frame's
        // worth of bytes; only the first frame is used.
        let mut rgba = vec![7u8; 4 * 3 * 2]; // 3x2 frame + a second frame's worth
        rgba[0] = 99;
        let image = rgba_to_color_image(&rgba, 3, 2).expect("truncated to one frame");
        assert_eq!(image.pixels.len(), 6);
        assert_eq!(image.pixels[0], Color32::from_rgba_unmultiplied(99, 7, 7, 7));
    }

    #[test]
    fn rgba_to_color_image_rejects_short_buffer() {
        let err = rgba_to_color_image(&[0u8; 15], 2, 2).expect_err("15 < 2*2*4");
        assert!(err.contains("too short"), "{err}");
        let err = rgba_to_color_image(&[], 1, 1).expect_err("empty buffer");
        assert!(err.contains("too short"), "{err}");
    }

    #[test]
    fn rgba_to_color_image_rejects_zero_and_overflowing_dims() {
        for (w, h) in [(0, 10), (10, 0), (0, 0)] {
            let err = rgba_to_color_image(&[0u8; 64], w, h).expect_err("zero dimension");
            assert!(err.contains("invalid frame dimensions"), "{err}");
        }
        let err =
            rgba_to_color_image(&[0u8; 16], u32::MAX, u32::MAX).expect_err("overflowing dims");
        assert!(err.contains("invalid frame dimensions"), "{err}");
        assert_eq!(expected_rgba_bytes(0, 5), None);
        assert_eq!(expected_rgba_bytes(2, 2), Some(16));
        assert_eq!(expected_rgba_bytes(u32::MAX, u32::MAX), None);
    }

    // --- ffmpeg lookup (T1574) ----------------------------------------------

    #[test]
    fn ffmpeg_path_delegates_to_export_program() {
        // T1574: env precedence (`OPENREEL_FFMPEG` ->
        // `OPENREEL_FFMPEG_PATH` -> `OPENEDITOR_FFMPEG_PATH`, blank
        // counts as unset) and the `PATH` search now live behind
        // `crate::export::ffmpeg_program` (editor-core
        // `resolve_ffmpeg_program`, pinned by its and export's own
        // tests); preview's old chain was a strict subset of that
        // chain, so there is no preview-only env var left to pin
        // here. This test pins only the preview wrapper's contract
        // on top of delegation: the resolved `OsString` converts to
        // a `PathBuf` verbatim, including the bare-`"ffmpeg"`
        // fallback export degrades resolution failures to.
        assert_eq!(
            ffmpeg_path_from(|| OsString::from("/opt/ffmpeg-a")),
            PathBuf::from("/opt/ffmpeg-a")
        );
        assert_eq!(
            ffmpeg_path_from(|| OsString::from("/opt/bin/ffmpeg.exe")),
            PathBuf::from("/opt/bin/ffmpeg.exe")
        );
        assert_eq!(
            ffmpeg_path_from(|| OsString::from("ffmpeg")),
            PathBuf::from("ffmpeg")
        );

        // The real delegation is infallible and never empty,
        // whatever the host environment/`PATH` hold.
        assert!(!ffmpeg_path().as_os_str().is_empty());
    }

    // --- ffmpeg argv --------------------------------------------------------

    #[test]
    fn frame_args_seek_and_rawvideo_pipe() {
        let args = build_frame_args(Path::new("in.mov"), 1.5, 1280, 720, None);
        let j = args.join(" ");
        assert!(j.contains("-ss 1.500000 -i in.mov"), "{j}");
        assert!(j.contains("-map 0:v:0 -an -sn -dn"), "{j}");
        assert!(j.contains("-vf scale=1280:720 -pix_fmt rgba -frames:v 1 -f rawvideo -"), "{j}");
        // Seek is input seeking: -ss must come before -i.
        let ss = args.iter().position(|a| a == "-ss").unwrap();
        let i = args.iter().position(|a| a == "-i").unwrap();
        assert!(ss < i, "{j}");
        // T850/F1: `-protocol_whitelist file,pipe` (inserted pair, golden
        // otherwise unchanged) must precede -ss/-i so ffmpeg can only
        // open local-file/pipe inputs, never a crafted URL.
        let wl = args
            .iter()
            .position(|a| a == "-protocol_whitelist")
            .expect("protocol whitelist present");
        assert_eq!(args[wl + 1], "file,pipe", "{j}");
        assert!(wl < ss && ss < i, "{j}");
    }

    #[test]
    fn frame_args_clamp_bad_times_to_zero() {
        for t in [-5.0, f64::NAN, f64::INFINITY] {
            let args = build_frame_args(Path::new("in.mov"), t, 640, 360, None);
            assert!(args.join(" ").contains("-ss 0.000000"), "{t}");
        }
    }

    // --- crop filter (T604) -------------------------------------------------

    #[test]
    fn crop_filter_string_full_frame_is_none() {
        assert_eq!(crop_filter_string(None), None);
        assert_eq!(crop_filter_string(Some(&CropRect::default())), None);
        let zero = CropRect {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        };
        assert_eq!(crop_filter_string(Some(&zero)), None);
    }

    #[test]
    fn crop_filter_string_uses_input_size_expression() {
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        assert_eq!(
            crop_filter_string(Some(&crop)).as_deref(),
            Some("crop=iw*(1-0.1-0.3):ih*(1-0.2-0.05):iw*0.1:ih*0.2")
        );
    }

    #[test]
    fn crop_filter_string_keeps_zero_edges_and_sanitizes() {
        let left_only = CropRect::new(0.25, 0.0, 0.0, 0.0);
        assert_eq!(
            crop_filter_string(Some(&left_only)).as_deref(),
            Some("crop=iw*(1-0.25-0):ih*(1-0-0):iw*0.25:ih*0")
        );
        // Sanitising: non-finite / negative edges collapse to identity.
        let bad = CropRect {
            left: f32::NAN,
            top: -1.0,
            right: 0.0,
            bottom: 0.0,
        };
        assert_eq!(crop_filter_string(Some(&bad)), None);
        // ... and an over-range edge clamps to the 0.9 maximum.
        let clamped = CropRect::new(2.0, 0.0, 0.0, 0.0);
        assert_eq!(
            crop_filter_string(Some(&clamped)).as_deref(),
            Some("crop=iw*(1-0.9-0):ih*(1-0-0):iw*0.9:ih*0")
        );
    }

    // --- crop source-pixel geometry (T1693) --------------------------------

    #[test]
    fn crop_sanitize_tables_via_sanitized_copy() {
        // The existing `sanitized()` is the by-value (`self -> Self`)
        // sanitize: in-range rects pass through unchanged ...
        let rect = CropRect {
            left: 0.1,
            top: 0.2,
            right: 0.3,
            bottom: 0.05,
        };
        assert_eq!(rect.sanitized(), rect);
        // ... each dirty edge clamps (`<0` -> 0, `>0.9` -> 0.9,
        // non-finite -> 0) and the copy does not mutate the input.
        let dirty = CropRect {
            left: -0.5,
            top: 2.0,
            right: f32::NAN,
            bottom: f32::INFINITY,
        };
        assert_eq!(
            dirty.sanitized(),
            CropRect {
                left: 0.0,
                top: 0.9,
                right: 0.0,
                bottom: 0.0
            }
        );
        assert_eq!(dirty.left, -0.5, "sanitized() must not mutate");
        // ... and an over-full opposite pair scales proportionally so
        // exactly the minimum visible fraction (0.01) survives the
        // `left < 1 - right` invariant, keeping the pair's ratio.
        let pair = CropRect {
            left: 0.8,
            top: 0.9,
            right: 0.8,
            bottom: 0.3,
        }
        .sanitized();
        assert!((pair.left - 0.495).abs() < 1e-6, "{pair:?}");
        assert!((pair.right - 0.495).abs() < 1e-6, "{pair:?}");
        assert!((pair.top - 0.7425).abs() < 1e-5, "{pair:?}");
        assert!((pair.bottom - 0.2475).abs() < 1e-5, "{pair:?}");
        assert!(
            (pair.width_fraction() - crate::crop::MIN_VISIBLE_FRACTION).abs() < 1e-5,
            "{pair:?}"
        );
        assert!(pair.left < 1.0 - pair.right && pair.top < 1.0 - pair.bottom);
    }

    #[test]
    fn crop_apply_to_source_px_rounds_each_edge() {
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        // x=100, y=100, x2=700, y2=475 on 1000x500.
        assert_eq!(crop.apply_to_source_px(1000, 500), Some((100, 100, 600, 375)));
        assert_eq!(
            CropRect::default().apply_to_source_px(1920, 1080),
            Some((0, 0, 1920, 1080))
        );
        // Halves round away from zero per edge (binary-exact quarters):
        // 2.5 -> 3 and 7.5 -> 8, so the width is 5, not 6.
        let quarters = CropRect::new(0.25, 0.25, 0.25, 0.25);
        assert_eq!(quarters.apply_to_source_px(10, 10), Some((3, 3, 5, 5)));
        // A dirty rect is sanitised first (NaN -> 0, 2.0 -> 0.9).
        let dirty = CropRect {
            left: f32::NAN,
            top: 2.0,
            right: 0.0,
            bottom: 0.0,
        };
        assert_eq!(dirty.apply_to_source_px(100, 100), Some((0, 90, 100, 10)));
    }

    #[test]
    fn crop_apply_to_source_px_none_for_zero_or_collapsed() {
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        assert_eq!(crop.apply_to_source_px(0, 500), None);
        assert_eq!(crop.apply_to_source_px(1000, 0), None);
        // Minimum-visible sliver (0.01 wide) on a 4px source: both
        // rounded edges land on pixel 2, so the width collapses to 0.
        let sliver = CropRect::new(0.495, 0.0, 0.495, 0.0);
        assert_eq!(sliver.apply_to_source_px(4, 4), None);
        assert_eq!(sliver.aligned_even(4, 4), None);
    }

    #[test]
    fn crop_aligned_even_floors_both_edges() {
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        // Plain mapping is (100, 100, 600, 375); the odd bottom edge
        // (475) floors to 474, giving an even height of 374.
        assert_eq!(crop.aligned_even(1000, 500), Some((100, 100, 600, 374)));
        assert_eq!(
            crop.apply_to_source_px_aligned_even(1000, 500),
            crop.aligned_even(1000, 500)
        );
        // An odd origin floors down too: edges 101/900 -> 100/900.
        let odd = CropRect::new(0.101, 0.101, 0.1, 0.1);
        assert_eq!(odd.apply_to_source_px(1000, 1000), Some((101, 101, 799, 799)));
        assert_eq!(odd.aligned_even(1000, 1000), Some((100, 100, 800, 800)));
        for v in [crop.aligned_even(1000, 500), odd.aligned_even(1000, 1000)] {
            let (x, y, w, h) = v.expect("even-aligned rect");
            assert_eq!((x % 2, y % 2, w % 2, h % 2), (0, 0, 0, 0));
            assert!(x + w <= 1000 && y + h <= 1000);
        }
        assert_eq!(crop.aligned_even(0, 500), None);
    }

    #[test]
    fn crop_ffmpeg_crop_filter_exact_string_and_none_cases() {
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        // Exact `crop=w:h:x:y` order, even-aligned (375 -> 374).
        assert_eq!(
            crop.ffmpeg_crop_filter(1000, 500).as_deref(),
            Some("crop=600:374:100:100")
        );
        // Identity, zero source and collapsed slivers yield no filter.
        assert_eq!(CropRect::default().ffmpeg_crop_filter(1920, 1080), None);
        assert_eq!(crop.ffmpeg_crop_filter(0, 500), None);
        let sliver = CropRect::new(0.495, 0.0, 0.495, 0.0);
        assert_eq!(sliver.ffmpeg_crop_filter(4, 4), None);
        // Dirty edges sanitise before mapping (NaN -> 0, 2.0 -> 0.9).
        let dirty = CropRect {
            left: f32::NAN,
            top: 2.0,
            right: 0.0,
            bottom: 0.0,
        };
        assert_eq!(
            dirty.ffmpeg_crop_filter(100, 100).as_deref(),
            Some("crop=100:10:0:90")
        );
    }

    #[test]
    fn crop_contains_point_and_area_fraction() {
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05); // visible .1..~.7 x .2..~.95
        assert!(crop.contains_point(0.1, 0.2), "min corner inclusive");
        assert!(crop.contains_point(0.69, 0.94));
        assert!(crop.contains_point(0.4, 0.5));
        assert!(!crop.contains_point(0.09, 0.5));
        assert!(!crop.contains_point(0.4, 0.19));
        assert!(!crop.contains_point(f32::NAN, 0.5));
        assert!(!crop.contains_point(0.4, f32::INFINITY));
        // Inclusive far corner, with binary-exact quarters.
        let quarters = CropRect::new(0.25, 0.25, 0.25, 0.25);
        assert!(quarters.contains_point(0.25, 0.25));
        assert!(quarters.contains_point(0.75, 0.75));
        assert!(!quarters.contains_point(0.76, 0.5));
        assert!(CropRect::default().contains_point(0.0, 0.0));
        assert!(CropRect::default().contains_point(1.0, 1.0));
        assert!(!CropRect::default().contains_point(1.01, 0.5));

        assert!((crop.area_fraction() - 0.45).abs() < 1e-6, "{}", crop.area_fraction());
        assert_eq!(CropRect::default().area_fraction(), 1.0);
        assert_eq!(quarters.area_fraction(), 0.25);
    }

    #[test]
    fn clamp_crop_to_aspect_adjusts_width_around_centre() {
        // Identity at aspect 1 is unchanged; at 0.5 the width halves
        // around centre 0.5.
        assert_eq!(
            clamp_crop_to_aspect(CropRect::default(), 1.0),
            CropRect::default()
        );
        assert_eq!(
            clamp_crop_to_aspect(CropRect::default(), 0.5),
            CropRect {
                left: 0.25,
                top: 0.0,
                right: 0.25,
                bottom: 0.0
            }
        );
        // Width 0.6 x height 0.75 (centre x 0.4): aspect 1 grows the
        // width to 0.75 around the same centre; top/bottom untouched.
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        let squared = clamp_crop_to_aspect(crop, 1.0);
        assert_eq!((squared.top, squared.bottom), (crop.top, crop.bottom));
        assert!((squared.center_x() - crop.center_x()).abs() < 1e-5, "{squared:?}");
        assert!((squared.left - 0.025).abs() < 1e-5, "{squared:?}");
        assert!((squared.right - 0.225).abs() < 1e-5, "{squared:?}");
        let ratio = squared.width_fraction() / squared.height_fraction();
        assert!((ratio - 1.0).abs() < 1e-5, "ratio {ratio}");
        // Aspect 0.4 shrinks the width to 0.3 around the same centre.
        let shrunk = clamp_crop_to_aspect(crop, 0.4);
        assert!((shrunk.width_fraction() - 0.3).abs() < 1e-5, "{shrunk:?}");
        assert!((shrunk.left - 0.25).abs() < 1e-5, "{shrunk:?}");
        assert!((shrunk.right - 0.45).abs() < 1e-5, "{shrunk:?}");
        assert_eq!((shrunk.top, shrunk.bottom), (crop.top, crop.bottom));
    }

    #[test]
    fn clamp_crop_to_aspect_clamps_and_ignores_invalid_aspect() {
        // Tiny aspect stops at the minimum visible width fraction.
        let tiny = clamp_crop_to_aspect(CropRect::default(), 0.001);
        assert!(
            (tiny.width_fraction() - crate::crop::MIN_VISIBLE_FRACTION).abs() < 1e-5,
            "{tiny:?}"
        );
        assert!((tiny.left - 0.495).abs() < 1e-5, "{tiny:?}");
        assert!((tiny.right - 0.495).abs() < 1e-5, "{tiny:?}");
        // An unattainable wide aspect clamps to the full frame around
        // the centre rather than overflowing the edges.
        assert_eq!(
            clamp_crop_to_aspect(CropRect::default(), 2.0),
            CropRect::default()
        );
        assert_eq!(
            clamp_crop_to_aspect(CropRect::default(), f64::MAX),
            CropRect::default()
        );
        // Invalid aspects are a no-op on the sanitised crop.
        let dirty = CropRect {
            left: -1.0,
            top: 2.0,
            right: 0.0,
            bottom: 0.0,
        };
        for aspect in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                clamp_crop_to_aspect(dirty, aspect),
                dirty.sanitized(),
                "{aspect}"
            );
        }
    }

    #[test]
    fn frame_args_insert_crop_before_scale() {
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        let args = build_frame_args(Path::new("in.mov"), 1.5, 1280, 720, Some(&crop));
        let j = args.join(" ");
        assert!(
            j.contains(
                "-vf crop=iw*(1-0.1-0.3):ih*(1-0.2-0.05):iw*0.1:ih*0.2,scale=1280:720 \
                 -pix_fmt rgba"
            ),
            "{j}"
        );
        let vf = args.iter().position(|a| a == "-vf").unwrap();
        let chain = &args[vf + 1];
        assert!(
            chain.find("crop=").unwrap() < chain.find("scale=").unwrap(),
            "{chain}"
        );
    }

    #[test]
    fn frame_args_full_frame_crop_omits_crop_filter() {
        let full = CropRect::default();
        for crop in [None, Some(&full)] {
            let args = build_frame_args(Path::new("in.mov"), 0.0, 640, 360, crop);
            let vf = args.iter().position(|a| a == "-vf").unwrap();
            assert_eq!(args[vf + 1], "scale=640:360", "{args:?}");
        }
    }

    #[test]
    fn grab_with_crop_missing_ffmpeg_is_an_error_not_a_panic() {
        let crop = CropRect::new(0.1, 0.1, 0.1, 0.1);
        let err = grab_frame_rgba_with_crop(
            Path::new("openreel-no-such-ffmpeg-binary-xyz"),
            Path::new("in.mov"),
            0.0,
            4,
            4,
            Some(&crop),
        )
        .expect_err("spawn must fail");
        assert!(err.contains("could not run ffmpeg"), "{err}");
    }

    #[test]
    fn grab_with_missing_ffmpeg_is_an_error_not_a_panic() {
        let err = grab_frame_rgba_with(
            Path::new("openreel-no-such-ffmpeg-binary-xyz"),
            Path::new("in.mov"),
            0.0,
            4,
            4,
        )
        .expect_err("spawn must fail");
        assert!(err.contains("could not run ffmpeg"), "{err}");
    }

    #[test]
    fn grab_rejects_bad_dims_and_nonfinite_time_without_spawning() {
        let ffmpeg = Path::new("ffmpeg");
        assert!(grab_frame_rgba_with(ffmpeg, Path::new("in.mov"), 0.0, 0, 4).is_err());
        assert!(grab_frame_rgba_with(ffmpeg, Path::new("in.mov"), f64::NAN, 4, 4).is_err());
    }

    // --- effects-aware grab (T1055) ------------------------------------------

    #[test]
    fn frame_args_with_effects_appends_chain_after_scale() {
        let effects = [crate::effects::EffectState {
            brightness: 25.0,
            contrast: 20.0,
            saturation: -30.0,
            blur_px: 4.0,
            enabled: true,
        }];
        let args = build_frame_args_with_effects_os(
            Path::new("in.mov"),
            1.5,
            1280,
            720,
            None,
            &effects,
        );
        let vf = args
            .iter()
            .position(|a| a.to_str() == Some("-vf"))
            .expect("-vf present");
        // `scale=...,<chain>` in the single `-vf` element (T762
        // composition): the chain's commas stay inside that element,
        // the next argv entry is `-pix_fmt`, and there is no second `-vf`.
        assert_eq!(
            args[vf + 1].to_str(),
            Some("scale=1280:720,eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4"),
            "{args:?}"
        );
        assert_eq!(args[vf + 2].to_str(), Some("-pix_fmt"), "{args:?}");
        assert_eq!(args.iter().filter(|a| a.to_str() == Some("-vf")).count(), 1);
        let chain = args[vf + 1].to_string_lossy();
        assert!(chain.contains("eq=brightness=0.25"), "{chain}");
        assert!(chain.find("scale=").unwrap() < chain.find("eq=").unwrap(), "{chain}");
    }

    #[test]
    fn frame_args_with_effects_keeps_crop_before_scale_before_chain() {
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        let effects = [crate::effects::EffectState {
            brightness: 0.0,
            contrast: 0.0,
            saturation: 50.0,
            blur_px: 0.0,
            enabled: true,
        }];
        let args = build_frame_args_with_effects_os(
            Path::new("in.mov"),
            1.5,
            1280,
            720,
            Some(&crop),
            &effects,
        );
        let vf = args
            .iter()
            .position(|a| a.to_str() == Some("-vf"))
            .expect("-vf present");
        let chain = args[vf + 1].to_string_lossy().into_owned();
        assert_eq!(
            chain,
            "crop=iw*(1-0.1-0.3):ih*(1-0.2-0.05):iw*0.1:ih*0.2,\
             scale=1280:720,eq=saturation=1.5",
            "{args:?}"
        );
        assert!(
            chain.find("crop=").unwrap() < chain.find("scale=").unwrap()
                && chain.find("scale=").unwrap() < chain.find("eq=").unwrap(),
            "{chain}"
        );
    }

    #[test]
    fn frame_args_with_empty_effects_matches_baseline() {
        let baseline = build_frame_args_os(Path::new("in.mov"), 1.5, 1280, 720, None);
        assert_eq!(
            build_frame_args_with_effects_os(Path::new("in.mov"), 1.5, 1280, 720, None, &[]),
            baseline
        );
        // Fully-neutral and disabled-only slices yield no chain, so
        // they are the baseline argv too.
        let neutral = [crate::effects::EffectState::default()];
        assert_eq!(
            build_frame_args_with_effects_os(
                Path::new("in.mov"),
                1.5,
                1280,
                720,
                None,
                &neutral
            ),
            baseline
        );
        let disabled = crate::effects::EffectState {
            brightness: 50.0,
            enabled: false,
            ..Default::default()
        };
        assert_eq!(
            build_frame_args_with_effects_os(
                Path::new("in.mov"),
                1.5,
                1280,
                720,
                None,
                &[disabled]
            ),
            baseline
        );
        // Empty effects with a crop also match the cropped baseline.
        let crop = CropRect::new(0.1, 0.1, 0.1, 0.1);
        assert_eq!(
            build_frame_args_with_effects_os(
                Path::new("in.mov"),
                0.0,
                640,
                360,
                Some(&crop),
                &[]
            ),
            build_frame_args_os(Path::new("in.mov"), 0.0, 640, 360, Some(&crop))
        );
    }

    #[test]
    fn grab_with_effects_missing_ffmpeg_is_an_error_not_a_panic() {
        let effects = [crate::effects::EffectState {
            brightness: 25.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        }];
        let err = grab_frame_rgba_with_effects(
            Path::new("openreel-no-such-ffmpeg-binary-xyz"),
            Path::new("in.mov"),
            0.0,
            4,
            4,
            &effects,
        )
        .expect_err("spawn must fail");
        assert!(err.contains("could not run ffmpeg"), "{err}");
    }

    #[test]
    fn grab_with_effects_rejects_oversized_and_zero_before_spawning() {
        // A nonexistent ffmpeg path: any spawn attempt would fail with
        // "could not run ffmpeg", so a different error proves the T970
        // guard fired before `Command::spawn`.
        let missing = Path::new("openreel-no-such-ffmpeg-binary-xyz");
        let effects = [crate::effects::EffectState {
            brightness: 25.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        }];
        let err = grab_frame_rgba_with_effects(
            missing,
            Path::new("in.mov"),
            0.0,
            16384,
            16384,
            &effects,
        )
        .expect_err("oversized grab rejected");
        assert!(err.contains("exceeds"), "{err}");
        assert!(!err.contains("could not run ffmpeg"), "pre-spawn: {err}");
        let err =
            grab_frame_rgba_with_effects(missing, Path::new("in.mov"), 0.0, 0, 360, &effects)
                .expect_err("zero-width grab rejected");
        assert!(err.contains("invalid frame size"), "{err}");
        assert!(!err.contains("could not run ffmpeg"), "pre-spawn: {err}");
    }

    // --- transport ----------------------------------------------------------

    #[test]
    fn transport_step_frame_uses_frame_rate_and_clamps() {
        let mut t = TransportState::new(2.0);
        t.frame_rate = 25.0;
        t.seek(1.0);
        t.step_frame(1);
        assert!((t.playhead_sec - 1.04).abs() < 1e-9, "{}", t.playhead_sec);
        assert!(!t.playing, "stepping pauses");
        t.step_frame(-3);
        assert!((t.playhead_sec - (1.04 - 0.12)).abs() < 1e-9);
        t.seek(1.99);
        t.step_forward();
        t.step_forward();
        assert_eq!(t.playhead_sec, 2.0, "clamped at duration");
        t.step_back();
        for _ in 0..100 {
            t.step_back();
        }
        assert_eq!(t.playhead_sec, 0.0, "clamped at zero");
    }

    #[test]
    fn transport_tick_advances_only_while_playing_and_stops_at_end() {
        let mut t = TransportState::new(1.0);
        t.tick(0.5);
        assert_eq!(t.playhead_sec, 0.0, "paused tick is a no-op");
        t.play();
        t.tick(0.25);
        assert!((t.playhead_sec - 0.25).abs() < 1e-9);
        t.tick(10.0);
        assert_eq!(t.playhead_sec, 1.0);
        assert!(!t.playing, "pause at end of known duration");
        t.toggle_playing();
        assert!(t.playing);
        t.pause();
        assert!(!t.playing);
    }

    #[test]
    fn transport_unknown_duration_never_clamps_above() {
        let mut t = TransportState::default();
        assert_eq!(t.duration_sec, 0.0);
        t.seek(12345.0);
        assert_eq!(t.playhead_sec, 12345.0);
        t.seek(-3.0);
        assert_eq!(t.playhead_sec, 0.0);
        t.seek(f64::NAN);
        assert_eq!(t.playhead_sec, 0.0);
    }

    // --- frame-boundary grab decision (T526) --------------------------------

    #[test]
    fn frame_index_floors_at_fps_boundaries() {
        // 10 fps: frame N spans [N/10, (N+1)/10).
        assert_eq!(frame_index(0.0, 10.0), 0);
        assert_eq!(frame_index(0.09, 10.0), 0);
        assert_eq!(frame_index(0.1, 10.0), 1);
        assert_eq!(frame_index(0.19, 10.0), 1);
        assert_eq!(frame_index(0.25, 10.0), 2);
        assert_eq!(frame_index(1.05, 10.0), 10);
    }

    #[test]
    fn should_grab_never_grabbed_always_grabs() {
        assert!(should_grab(0.0, None, 30.0));
        assert!(should_grab(5.0, None, 30.0));
        assert!(should_grab(f64::NAN, None, 30.0));
    }

    #[test]
    fn should_grab_only_on_frame_crossing() {
        // Same frame as the last grab: no new grab (10 fps).
        assert!(!should_grab(0.0, Some(0), 10.0));
        assert!(!should_grab(0.09, Some(0), 10.0));
        assert!(!should_grab(0.19, Some(1), 10.0));
        assert!(!should_grab(0.25, Some(2), 10.0));
        // Crossing forward (by one or several frames): grab.
        assert!(should_grab(0.1, Some(0), 10.0));
        assert!(should_grab(0.25, Some(1), 10.0));
        assert!(should_grab(1.05, Some(0), 10.0));
        // Crossing backwards (scrub/seek/step back): also grab.
        assert!(should_grab(0.0, Some(1), 10.0));
        assert!(should_grab(0.05, Some(9), 10.0));
    }

    #[test]
    fn should_grab_invalid_fps_falls_back_to_30() {
        // Fallback 30 fps: frame 0 spans [0, 1/30), frame 1 starts ~0.0333.
        for fps in [0.0, -24.0, f64::NAN, f64::INFINITY] {
            assert!(!should_grab(0.03, Some(0), fps), "fps={fps}");
            assert!(should_grab(0.04, Some(0), fps), "fps={fps}");
            assert_eq!(frame_index(0.04, fps), 1, "fps={fps}");
        }
    }

    #[test]
    fn should_grab_fractional_fps_and_bad_playheads() {
        // 29.97 fps: frame 0 ends at ~0.03337s (margins chosen off-boundary).
        assert!(!should_grab(0.033, Some(0), 29.97));
        assert!(should_grab(0.034, Some(0), 29.97));
        // Negative/non-finite playheads sanitize to frame 0.
        for t in [-5.0, f64::NAN, f64::INFINITY] {
            assert_eq!(frame_index(t, 30.0), 0, "t={t}");
            assert!(!should_grab(t, Some(0), 30.0), "t={t}");
            assert!(should_grab(t, Some(3), 30.0), "t={t}");
        }
    }

    #[test]
    fn input_time_dt_first_backwards_and_bad_samples_are_zero() {
        assert_eq!(input_time_dt(None, 10.0), 0.0);
        assert_eq!(input_time_dt(Some(10.0), 10.0), 0.0);
        assert!((input_time_dt(Some(10.0), 10.016) - 0.016).abs() < 1e-12);
        assert_eq!(input_time_dt(Some(10.0), 9.0), 0.0, "backwards clock");
        assert_eq!(input_time_dt(Some(10.0), f64::NAN), 0.0);
        assert_eq!(input_time_dt(Some(f64::NAN), 10.0), 0.0);
        assert_eq!(input_time_dt(Some(10.0), f64::INFINITY), 0.0);
    }

    #[test]
    fn pane_input_clock_anchors_every_frame_and_reanchors_on_jumps() {
        let mut pane = PreviewPane::default();
        // First finite sample only anchors; then plain diffs.
        assert_eq!(pane.delta_from_input_time(100.0), 0.0);
        assert!((pane.delta_from_input_time(100.25) - 0.25).abs() < 1e-12);
        // Backwards jump: dt 0 and the anchor follows the new sample, so
        // paused wall time never leaks into a later dt.
        assert_eq!(pane.delta_from_input_time(50.0), 0.0);
        assert!((pane.delta_from_input_time(50.5) - 0.5).abs() < 1e-12);
        // Non-finite sample clears the anchor; next finite one re-anchors.
        assert_eq!(pane.delta_from_input_time(f64::NAN), 0.0);
        assert_eq!(pane.delta_from_input_time(1000.0), 0.0);
        assert!((pane.delta_from_input_time(1000.016) - 0.016).abs() < 1e-9);
    }

    #[test]
    fn pane_tick_advances_only_while_playing_and_stops_at_end() {
        let ctx = Context::default();
        let mut pane = PreviewPane {
            transport: TransportState::new(1.0),
            ..Default::default()
        };
        pane.tick(0.5, &ctx);
        assert_eq!(pane.transport.playhead_sec, 0.0, "paused tick is a no-op");
        pane.transport.play();
        pane.tick(0.25, &ctx);
        assert!((pane.transport.playhead_sec - 0.25).abs() < 1e-9);
        pane.tick(f64::NAN, &ctx);
        assert!((pane.transport.playhead_sec - 0.25).abs() < 1e-9, "bad dt ignored");
        pane.tick(10.0, &ctx);
        assert_eq!(pane.transport.playhead_sec, 1.0);
        assert!(!pane.transport.playing, "tick pauses at end of duration");
        pane.tick(0.5, &ctx);
        assert_eq!(pane.transport.playhead_sec, 1.0);
        // No source loaded: tick never spawns a grab.
        assert!(!pane.is_decoding());
        assert_eq!(pane.last_grabbed_frame(), None);
    }

    #[test]
    fn request_frame_now_clears_frame_tracker_so_retry_can_refire() {
        let ctx = Context::default();
        let mut pane = PreviewPane {
            last_grabbed_frame: Some(7),
            last_attempted_key: Some((PathBuf::from("clip.mov"), 250, 4, 4, 0, 0, 0, 0, 0, 0)),
            ..Default::default()
        };
        pane.request_frame_now(&ctx);
        assert_eq!(pane.last_grabbed_frame(), None);
        assert!(pane.last_attempted_key.is_none());
    }

    // --- pane effects (T1223) -------------------------------------------------

    #[test]
    fn effects_fingerprint_local_none_is_zero_and_param_change_changes_it() {
        // No visible chain -> fingerprint 0 (empty, neutral, disabled).
        assert_eq!(effects_fingerprint_local(&[]), 0);
        assert_eq!(
            effects_fingerprint_local(&[crate::effects::EffectState::default()]),
            0
        );
        let disabled = crate::effects::EffectState {
            brightness: 50.0,
            enabled: false,
            ..Default::default()
        };
        assert_eq!(
            effects_fingerprint_local(&[disabled]),
            0,
            "invisible effects hash as no chain"
        );

        let base = crate::effects::EffectState {
            brightness: 25.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        };
        let fp = effects_fingerprint_local(&[base.clone()]);
        assert_ne!(fp, 0, "a visible chain fingerprints non-zero");
        assert_eq!(
            fp,
            effects_fingerprint_local(&[base.clone()]),
            "same chain, same fingerprint"
        );

        let mut brighter = base.clone();
        brighter.brightness = 26.0;
        assert_ne!(
            fp,
            effects_fingerprint_local(&[brighter]),
            "a parameter change changes the fingerprint"
        );
        let mut blurred = base;
        blurred.blur_px = 4.0;
        assert_ne!(fp, effects_fingerprint_local(&[blurred]));
    }

    #[test]
    fn pane_set_effects_stores_and_invalidates_current_grab_on_fingerprint_change() {
        let mut pane = PreviewPane::default();
        assert!(pane.effects.is_empty(), "effects default to empty");

        let visible = vec![crate::effects::EffectState {
            brightness: 25.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        }];
        // Same tracker setup as
        // `request_frame_now_clears_frame_tracker_so_retry_can_refire`.
        pane.last_grabbed_frame = Some(7);
        pane.last_attempted_key = Some((PathBuf::from("clip.mov"), 250, 4, 4, 0, 0, 0, 0, 0, 0));
        pane.set_effects(visible.clone());
        assert_eq!(pane.effects, visible, "effects are stored");
        assert_eq!(
            pane.last_grabbed_frame(),
            None,
            "fingerprint change clears the grabbed-frame tracker"
        );
        assert!(
            pane.last_attempted_key.is_none(),
            "fingerprint change clears the attempted key"
        );

        // Re-mirroring the same visible effects (an embedder does this
        // every frame) must not invalidate again.
        pane.last_grabbed_frame = Some(7);
        pane.last_attempted_key = Some((
            PathBuf::from("clip.mov"),
            250,
            4,
            4,
            effects_fingerprint_local(&visible),
            crop_fingerprint_local(None),
            0,
            0,
            0,
            0,
        ));
        pane.set_effects(visible.clone());
        assert_eq!(
            pane.last_grabbed_frame(),
            Some(7),
            "same fingerprint does not invalidate"
        );
        assert!(pane.last_attempted_key.is_some());

        // Clearing back to no chain changes the fingerprint (to 0) and
        // invalidates again; empty -> empty does not.
        pane.set_effects(Vec::new());
        assert!(pane.effects.is_empty());
        assert_eq!(pane.last_grabbed_frame(), None);
        assert!(pane.last_attempted_key.is_none());
        pane.last_grabbed_frame = Some(3);
        pane.set_effects(Vec::new());
        assert_eq!(pane.last_grabbed_frame(), Some(3), "0 -> 0 is no change");
    }

    #[test]
    fn request_key_includes_effects_fingerprint() {
        let source = PreviewSource::new("clip.mov", 640, 360);
        let visible = vec![crate::effects::EffectState {
            brightness: 25.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        }];
        let fp = effects_fingerprint_local(&visible);
        let plain = request_key(&source, 0.0, 30.0, 0, 0, 0, 0, 0, 0);
        let effected = request_key(&source, 0.0, 30.0, fp, 0, 0, 0, 0, 0);
        assert_ne!(plain, effected, "same frame, different chain: different key");
        assert_eq!(plain.4, 0);
        assert_eq!(effected.4, fp);
    }

    #[test]
    fn pane_empty_effects_match_baseline_argv_and_visible_effects_append_chain() {
        // Spawn-path argument without ffmpeg: `spawn_grab` branches on
        // `ffmpeg_filter_chain(&pane.effects)`, and the timed effects
        // grab builds argv via `build_frame_args_with_effects_os` — so
        // an empty pane must produce exactly the baseline argv (the
        // old spawn path), and a visible pane the appended chain.
        let mut pane = PreviewPane::default();
        let baseline = build_frame_args_os(Path::new("in.mov"), 1.5, 1280, 720, None);
        assert_eq!(
            crate::effects::ffmpeg_filter_chain(&pane.effects),
            None,
            "default pane effects are invisible"
        );
        assert_eq!(
            build_frame_args_with_effects_os(
                Path::new("in.mov"),
                1.5,
                1280,
                720,
                None,
                &pane.effects
            ),
            baseline,
            "empty pane effects take the old spawn path's argv"
        );

        pane.set_effects(vec![crate::effects::EffectState {
            brightness: 25.0,
            contrast: 20.0,
            saturation: -30.0,
            blur_px: 4.0,
            enabled: true,
        }]);
        let args = build_frame_args_with_effects_os(
            Path::new("in.mov"),
            1.5,
            1280,
            720,
            None,
            &pane.effects,
        );
        let vf = args
            .iter()
            .position(|a| a.to_str() == Some("-vf"))
            .expect("-vf present");
        assert_eq!(
            args[vf + 1].to_str(),
            Some("scale=1280:720,eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4"),
            "{args:?}"
        );
    }

    // --- layout / labels ----------------------------------------------------

    #[test]
    fn fit_size_letterboxes_and_rejects_invalid() {
        let fitted = fit_size(Vec2::new(1920.0, 1080.0), Vec2::new(100.0, 100.0));
        assert!((fitted.x - 100.0).abs() < 1e-4, "{fitted}");
        assert!((fitted.y - 56.25).abs() < 1e-4, "{fitted}");
        let portrait = fit_size(Vec2::new(1080.0, 1920.0), Vec2::new(100.0, 100.0));
        assert!((portrait.x - 56.25).abs() < 1e-4, "{portrait}");
        assert!((portrait.y - 100.0).abs() < 1e-4, "{portrait}");
        // Upscaling to fill the pane is allowed.
        let up = fit_size(Vec2::new(10.0, 10.0), Vec2::new(50.0, 50.0));
        assert_eq!(up, Vec2::new(50.0, 50.0));
        assert_eq!(fit_size(Vec2::ZERO, Vec2::new(50.0, 50.0)), Vec2::ZERO);
        assert_eq!(fit_size(Vec2::new(10.0, 10.0), Vec2::ZERO), Vec2::ZERO);
    }

    #[test]
    fn preview_empty_guidance_only_when_no_frame() {
        // (has_frame, expected): guidance only for the true empty
        // state (no drawn frame / no loaded source at the paint site).
        let cases: [(bool, Option<(&str, &str)>); 2] = [
            (
                false,
                Some((
                    "Open a media file to preview",
                    "Import media from the Media Pool, add it to the timeline, then select a clip",
                )),
            ),
            (true, None),
        ];
        for (has_frame, expected) in cases {
            assert_eq!(
                preview_empty_guidance(has_frame),
                expected,
                "has_frame={has_frame}"
            );
        }
        // The enriched main line stays in sync with the no-source
        // placeholder text it replaces at the paint site.
        let pane = PreviewPane::default();
        assert_eq!(
            pane.placeholder_text(),
            preview_empty_guidance(false).expect("empty guidance").0
        );
    }

    #[test]
    fn fit_size_rejects_nonfinite_and_clamps_extremes() {
        let good = Vec2::new(100.0, 100.0);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 0.0] {
            assert_eq!(
                fit_size(Vec2::new(bad, 10.0), good),
                Vec2::ZERO,
                "src.x={bad}"
            );
            assert_eq!(
                fit_size(Vec2::new(10.0, bad), good),
                Vec2::ZERO,
                "src.y={bad}"
            );
            assert_eq!(
                fit_size(good, Vec2::new(bad, 10.0)),
                Vec2::ZERO,
                "avail.x={bad}"
            );
            assert_eq!(
                fit_size(good, Vec2::new(10.0, bad)),
                Vec2::ZERO,
                "avail.y={bad}"
            );
        }
        // Extreme-but-finite ratios fit inside `avail` instead of Inf/NaN.
        let fitted = fit_size(Vec2::new(1e30, 1e30), Vec2::new(100.0, 50.0));
        assert!(fitted.x.is_finite() && fitted.y.is_finite(), "{fitted}");
        assert!(fitted.x <= 100.0 && fitted.y <= 50.0, "{fitted}");
        let up = fit_size(Vec2::new(1e-30, 1e-30), Vec2::new(80.0, 40.0));
        assert!(up.x.is_finite() && up.y.is_finite(), "{up}");
        assert!(up.x <= 80.0 && up.y <= 40.0, "{up}");
    }

    #[test]
    fn zoom_percent_sanitize_table_default_and_setter() {
        // (input, expected): non-finite falls back to fit (100),
        // finite clamps to 10..=400, in-range passes through.
        let cases: [(f32, f32); 13] = [
            (f32::NAN, 100.0),
            (f32::INFINITY, 100.0),
            (f32::NEG_INFINITY, 100.0),
            (0.0, 10.0),
            (-50.0, 10.0),
            (5.0, 10.0),
            (10.0, 10.0),
            (50.0, 50.0),
            (100.0, 100.0),
            (250.0, 250.0),
            (400.0, 400.0),
            (401.0, 400.0),
            (10_000.0, 400.0),
        ];
        let mut pane = PreviewPane::default();
        assert_eq!(pane.zoom_percent, 100.0, "field defaults to fit");
        assert_eq!(pane.zoom_percent(), 100.0, "getter defaults to fit");
        assert_eq!(PreviewPane::new().zoom_percent(), 100.0);
        for (input, expected) in cases {
            assert_eq!(
                sanitize_zoom_percent(input),
                expected,
                "sanitize: input={input}"
            );
            pane.set_zoom_percent(input);
            assert_eq!(pane.zoom_percent, expected, "field: input={input}");
            assert_eq!(pane.zoom_percent(), expected, "getter: input={input}");
        }
        // Direct field writes bypass the setter clamp, but the getter
        // (and therefore `ui`) sanitises on read.
        pane.zoom_percent = f32::NAN;
        assert_eq!(pane.zoom_percent(), 100.0, "getter sanitises a raw write");
        pane.zoom_percent = 999.0;
        assert_eq!(pane.zoom_percent(), 400.0, "getter clamps a raw write");
        // Caller-owned like `crop`: source load/clear preserve it.
        pane.set_zoom_percent(150.0);
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        assert_eq!(pane.zoom_percent(), 150.0, "load_source preserves zoom");
        pane.clear_source();
        assert_eq!(pane.zoom_percent(), 150.0, "clear_source preserves zoom");
    }

    #[test]
    fn zoomed_size_identity_at_100_and_scales_otherwise() {
        let fit = Vec2::new(200.0, 100.0);
        let assert_size = |actual: Vec2, x: f32, y: f32, pct: f32| {
            assert!(
                (actual.x - x).abs() < 1e-4 && (actual.y - y).abs() < 1e-4,
                "pct={pct}: {actual} != ({x}, {y})"
            );
        };
        // 100 (fit) is exact identity — the pre-zoom paint size.
        assert_eq!(zoomed_size(fit, 100.0), fit);
        // Non-finite sanitises to 100, hence also identity.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(zoomed_size(fit, bad), fit, "pct={bad}");
        }
        assert_size(zoomed_size(fit, 50.0), 100.0, 50.0, 50.0);
        assert_size(zoomed_size(fit, 10.0), 20.0, 10.0, 10.0);
        assert_size(zoomed_size(fit, 200.0), 400.0, 200.0, 200.0);
        assert_size(zoomed_size(fit, 400.0), 800.0, 400.0, 400.0);
        // Out-of-range percents sanitise before scaling.
        assert_size(zoomed_size(fit, 0.0), 20.0, 10.0, 0.0);
        assert_size(zoomed_size(fit, 999.0), 800.0, 400.0, 999.0);
        // Zero fit stays zero; an invalid fit (non-finite/negative
        // axis) is defined as zero, like `fit_size`.
        assert_eq!(zoomed_size(Vec2::ZERO, 400.0), Vec2::ZERO);
        for bad_fit in [
            Vec2::new(f32::NAN, 10.0),
            Vec2::new(10.0, f32::INFINITY),
            Vec2::new(-1.0, 10.0),
            Vec2::new(10.0, -1.0),
        ] {
            assert_eq!(zoomed_size(bad_fit, 100.0), Vec2::ZERO, "fit={bad_fit}");
            assert_eq!(zoomed_size(bad_fit, 200.0), Vec2::ZERO, "fit={bad_fit}");
        }
    }

    #[test]
    fn fit_rect_centers_letterboxed_content() {
        let assert_rect = |actual: Rect, min: Pos2, max: Pos2| {
            assert!((actual.min.x - min.x).abs() < 1e-4, "{actual:?} min != {min:?}");
            assert!((actual.min.y - min.y).abs() < 1e-4, "{actual:?} min != {min:?}");
            assert!((actual.max.x - max.x).abs() < 1e-4, "{actual:?} max != {max:?}");
            assert!((actual.max.y - max.y).abs() < 1e-4, "{actual:?} max != {max:?}");
        };
        // 16:9 in a square box (offset from the origin): full width,
        // 56.25 tall, slack split evenly above/below.
        let square = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(100.0, 100.0));
        assert_rect(
            fit_rect(1920.0, 1080.0, square),
            Pos2::new(10.0, 41.875),
            Pos2::new(110.0, 98.125),
        );
        // Tall content in a wide box: full height, 56.25 wide.
        let wide = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0));
        assert_rect(
            fit_rect(1080.0, 1920.0, wide),
            Pos2::new(71.875, 0.0),
            Pos2::new(128.125, 100.0),
        );
        // Exact fit (same size, and same aspect scaled up) is the box.
        let exact_box = Rect::from_min_size(Pos2::new(5.0, 5.0), Vec2::new(200.0, 100.0));
        assert_eq!(fit_rect(200.0, 100.0, exact_box), exact_box);
        assert_eq!(fit_rect(20.0, 10.0, exact_box), exact_box);
        // Extreme-but-finite square content fits inside the wide box.
        assert_rect(
            fit_rect(1e30, 1e30, wide),
            Pos2::new(50.0, 0.0),
            Pos2::new(150.0, 100.0),
        );
    }

    #[test]
    fn fill_rect_covers_with_overflow_and_matches_exact_fit() {
        let assert_rect = |actual: Rect, min: Pos2, max: Pos2| {
            assert!((actual.min.x - min.x).abs() < 1e-3, "{actual:?} min != {min:?}");
            assert!((actual.min.y - min.y).abs() < 1e-3, "{actual:?} min != {min:?}");
            assert!((actual.max.x - max.x).abs() < 1e-3, "{actual:?} max != {max:?}");
            assert!((actual.max.y - max.y).abs() < 1e-3, "{actual:?} max != {max:?}");
        };
        // 16:9 covering a square box: height matches, width overflows
        // equally on both sides (177.77.. wide, centred on 50).
        let square = Rect::from_min_size(Pos2::ZERO, Vec2::new(100.0, 100.0));
        let covered = fill_rect(1920.0, 1080.0, square);
        assert_rect(
            covered,
            Pos2::new(-38.8889, 0.0),
            Pos2::new(138.8889, 100.0),
        );
        assert!(covered.width() > square.width(), "{covered:?}");
        // Tall content covering a wide box: width matches, height overflows.
        let wide = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0));
        let covered = fill_rect(1080.0, 1920.0, wide);
        assert_rect(
            covered,
            Pos2::new(0.0, -127.7778),
            Pos2::new(200.0, 227.7778),
        );
        assert!(covered.height() > wide.height(), "{covered:?}");
        // Exact fit (same size, and same aspect scaled up) is the box.
        let exact_box = Rect::from_min_size(Pos2::new(5.0, 5.0), Vec2::new(200.0, 100.0));
        assert_eq!(fill_rect(200.0, 100.0, exact_box), exact_box);
        assert_eq!(fill_rect(20.0, 10.0, exact_box), exact_box);
        // Extreme-but-finite ratio: cover stays finite and overflows.
        let covered = fill_rect(1.0, 1e-30, square);
        assert!(covered.width().is_finite() && covered.width() > 1e31, "{covered:?}");
        assert!((covered.height() - 100.0).abs() < 1e-3, "{covered:?}");
        assert!(covered.min.x < square.min.x, "{covered:?}");
    }

    #[test]
    fn fit_and_fill_rect_degenerate_tables() {
        let fns: [fn(f32, f32, Rect) -> Rect; 2] = [fit_rect, fill_rect];
        let box_rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(100.0, 50.0));
        let center = Pos2::new(60.0, 45.0);
        // Invalid content in a valid box: centred zero-size rect.
        for bad in [
            (0.0, 10.0),
            (10.0, 0.0),
            (-1.0, 10.0),
            (10.0, -1.0),
            (f32::NAN, 10.0),
            (10.0, f32::NAN),
            (f32::INFINITY, 10.0),
            (10.0, f32::NEG_INFINITY),
        ] {
            for f in fns {
                let out = f(bad.0, bad.1, box_rect);
                assert_eq!(out.min, center, "content={bad:?}");
                assert_eq!(out.max, center, "content={bad:?}");
            }
        }
        // Invalid finite boxes are returned as-is -- with valid
        // content, and also when the content is invalid too (the
        // invalid-box rule wins).
        let bad_boxes = [
            Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(10.0, 70.0)),
            Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 20.0)),
            Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(10.0, 20.0)),
            Rect::from_min_max(Pos2::new(110.0, 20.0), Pos2::new(10.0, 70.0)),
            Rect::from_min_max(Pos2::new(10.0, 70.0), Pos2::new(110.0, 20.0)),
            Rect::from_min_max(Pos2::new(110.0, 70.0), Pos2::new(10.0, 20.0)),
        ];
        for bad_box in bad_boxes {
            for f in fns {
                assert_eq!(f(100.0, 100.0, bad_box), bad_box);
                assert_eq!(f(0.0, 0.0, bad_box), bad_box);
                assert_eq!(f(f32::NAN, f32::NAN, bad_box), bad_box);
            }
        }
        // Non-finite boxes are returned as-is componentwise (NaN != NaN,
        // so compare with a NaN-aware equality).
        let same = |a: f32, b: f32| a == b || (a.is_nan() && b.is_nan());
        let nonfinite_boxes = [
            Rect::from_min_max(Pos2::new(f32::NAN, 20.0), Pos2::new(110.0, 70.0)),
            Rect::from_min_max(Pos2::new(10.0, f32::NAN), Pos2::new(110.0, 70.0)),
            Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(f32::INFINITY, 70.0)),
            Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, f32::NEG_INFINITY)),
        ];
        for bad_box in nonfinite_boxes {
            for f in fns {
                let out = f(1920.0, 1080.0, bad_box);
                assert!(
                    same(out.min.x, bad_box.min.x)
                        && same(out.min.y, bad_box.min.y)
                        && same(out.max.x, bad_box.max.x)
                        && same(out.max.y, bad_box.max.y),
                    "{out:?} != {bad_box:?}"
                );
            }
        }
    }

    #[test]
    fn content_offset_px_delegates_to_fit_rect() {
        let assert_pair = |actual: (Vec2, Vec2), offset: Vec2, size: Vec2| {
            assert!((actual.0.x - offset.x).abs() < 1e-4, "{actual:?} offset != {offset}");
            assert!((actual.0.y - offset.y).abs() < 1e-4, "{actual:?} offset != {offset}");
            assert!((actual.1.x - size.x).abs() < 1e-4, "{actual:?} size != {size}");
            assert!((actual.1.y - size.y).abs() < 1e-4, "{actual:?} size != {size}");
        };
        // 16:9 in a square box, tall in a wide box, and exact fit.
        assert_pair(
            content_offset_px(1920, 1080, 100.0, 100.0),
            Vec2::new(0.0, 21.875),
            Vec2::new(100.0, 56.25),
        );
        assert_pair(
            content_offset_px(1080, 1920, 200.0, 100.0),
            Vec2::new(71.875, 0.0),
            Vec2::new(56.25, 100.0),
        );
        assert_eq!(
            content_offset_px(640, 480, 640.0, 480.0),
            (Vec2::ZERO, Vec2::new(640.0, 480.0))
        );
        // Upscaling to fill the box is allowed.
        assert_eq!(
            content_offset_px(10, 10, 50.0, 50.0),
            (Vec2::ZERO, Vec2::new(50.0, 50.0))
        );
        // Delegation: for valid boxes the pair is fit_rect's min/size
        // (including the invalid-content centred zero-size case).
        for (sw, sh, bw, bh) in [
            (1920, 1080, 100.0, 100.0),
            (1080, 1920, 200.0, 100.0),
            (0, 1080, 100.0, 100.0),
            (1920, 0, 100.0, 50.0),
        ] {
            let expected = fit_rect(
                sw as f32,
                sh as f32,
                Rect::from_min_size(Pos2::ZERO, Vec2::new(bw, bh)),
            );
            let (offset, size) = content_offset_px(sw, sh, bw, bh);
            assert_eq!(offset, expected.min.to_vec2(), "{sw}x{sh} in {bw}x{bh}");
            assert_eq!(size, expected.size(), "{sw}x{sh} in {bw}x{bh}");
        }
        // Invalid content (zero source dimension): centred, zero size.
        for src in [(0, 1080), (1920, 0), (0, 0)] {
            assert_eq!(
                content_offset_px(src.0, src.1, 100.0, 100.0),
                (Vec2::new(50.0, 50.0), Vec2::ZERO),
                "src={src:?}"
            );
        }
        // Invalid box: no box to offset within.
        for bad_box in [
            (0.0, 100.0),
            (100.0, 0.0),
            (-10.0, 100.0),
            (100.0, -10.0),
            (f32::NAN, 100.0),
            (100.0, f32::INFINITY),
        ] {
            assert_eq!(
                content_offset_px(1920, 1080, bad_box.0, bad_box.1),
                (Vec2::ZERO, Vec2::ZERO),
                "box={bad_box:?}"
            );
        }
    }

    #[test]
    fn timecode_format() {
        assert_eq!(format_timecode(0.0), "00:00.0");
        assert_eq!(format_timecode(65.5), "01:05.5");
        assert_eq!(format_timecode(600.0), "10:00.0");
        assert_eq!(format_timecode(-2.0), "00:00.0");
        assert_eq!(format_timecode(f64::NAN), "00:00.0");
        assert_eq!(format_timecode(f64::INFINITY), "00:00.0");
    }

    #[test]
    fn program_timecode_format() {
        assert_eq!(format_program_timecode(0.0, 30.0), "00:00:00:00");
        // floor(0.999 * 30) = 29: the frame field never reaches `fps`.
        assert_eq!(format_program_timecode(59.999, 30.0), "00:00:59:29");
        assert_eq!(format_program_timecode(61.999999, 30.0), "00:01:01:29");
        // floor(0.5 * 29.97) = floor(14.985) = 14.
        assert_eq!(format_program_timecode(3661.5, 29.97), "01:01:01:14");
        // Fractional rates label frames up to ceil(fps) - 1 (= 29 at 29.97).
        assert_eq!(format_program_timecode(0.999, 29.97), "00:00:00:29");
        // Hours are unbounded past two digits.
        assert_eq!(format_program_timecode(360_000.0, 30.0), "100:00:00:00");
        // Invalid fps falls back to 30: floor(0.5 * 30) = 15.
        for bad_fps in [0.0, -24.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                format_program_timecode(1.5, bad_fps),
                "00:00:01:15",
                "fps={bad_fps}"
            );
        }
        // Negative/non-finite sec sanitizes to zero.
        for bad_sec in [-5.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                format_program_timecode(bad_sec, 30.0),
                "00:00:00:00",
                "sec={bad_sec}"
            );
        }
    }

    #[test]
    fn timecode_rounding_never_renders_60_seconds_or_negative() {
        // Rounding boundaries carry into the minutes instead of ":60.0".
        assert_eq!(format_timecode(59.99), "01:00.0");
        assert_eq!(format_timecode(59.94), "00:59.9");
        assert!(!format_timecode(59.95).contains(":60."), "{}", format_timecode(59.95));
        // Huge finite times saturate instead of going negative/garbage.
        let huge = format_timecode(1e21);
        assert!(!huge.contains('-'), "{huge}");
        let secs: f64 = huge
            .split(':')
            .nth(1)
            .expect("mm:ss.s shape")
            .parse()
            .expect("seconds field parses");
        assert!((0.0..60.0).contains(&secs), "{huge}");
    }

    #[test]
    fn stderr_tail_truncates_at_a_char_boundary() {
        // Short input: unchanged apart from whitespace collapsing.
        assert_eq!(stderr_tail(b"  hello \n world  "), "hello world");
        assert_eq!(stderr_tail(b""), "");
        // Byte length 2004 -> naive cut at 404 lands inside the 'é' at
        // bytes 403..405; the tail must start at the next boundary
        // (byte 405) and be ~1600 bytes, NOT the whole 2004-byte text.
        let mut text = String::from("a");
        for _ in 0..1000 {
            text.push('é');
        }
        text.push_str("zzz");
        assert_eq!(text.len(), 2004);
        let tail = stderr_tail(text.as_bytes());
        assert!(tail.len() <= 1600, "tail len {}", tail.len());
        assert!(tail.starts_with('é'), "tail start: {:?}", &tail[..tail.len().min(8)]);
        assert_ne!(tail.len(), text.len(), "whole text must not be returned");
    }

    #[test]
    fn crop_uv_rect_maps_edges_and_defaults_to_full() {
        let full = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        assert_eq!(crop_uv_rect(None), full);
        assert_eq!(crop_uv_rect(Some(&CropRect::default())), full);
        // Non-finite raw edges sanitise to identity -> full frame.
        let bad = CropRect {
            left: f32::NAN,
            top: f32::INFINITY,
            right: -1.0,
            bottom: 0.0,
        };
        assert_eq!(crop_uv_rect(Some(&bad)), full);

        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        let uv = crop_uv_rect(Some(&crop));
        assert!((uv.min.x - 0.1).abs() < 1e-6, "{uv:?}");
        assert!((uv.min.y - 0.2).abs() < 1e-6, "{uv:?}");
        assert!((uv.max.x - 0.7).abs() < 1e-6, "{uv:?}");
        assert!((uv.max.y - 0.95).abs() < 1e-6, "{uv:?}");
        // Visible fractions drive the fitted (cropped) aspect in `ui`.
        assert!((uv.width() - 0.6).abs() < 1e-6, "{uv:?}");
        assert!((uv.height() - 0.75).abs() < 1e-6, "{uv:?}");
    }

    #[test]
    fn pane_set_crop_sanitizes_and_normalizes_identity_to_none() {
        let mut pane = PreviewPane::default();
        assert_eq!(pane.crop, None);
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        pane.set_crop(Some(crop));
        assert_eq!(pane.crop, Some(crop));
        pane.set_crop(Some(CropRect::default()));
        assert_eq!(pane.crop, None, "identity crop is no crop");
        pane.set_crop(Some(CropRect {
            left: 2.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        }));
        assert_eq!(pane.crop.map(|c| c.left), Some(0.9), "edges sanitised");
        pane.set_crop(None);
        assert_eq!(pane.crop, None);
    }

    #[test]
    fn cropped_grab_dims_identity_and_collapse_fall_back_to_full_frame() {
        // No crop / identity crop: baseline full-frame geometry.
        assert_eq!(cropped_grab_dims(None, 1280, 720), (None, 1280, 720));
        assert_eq!(
            cropped_grab_dims(Some(&CropRect::default()), 1280, 720),
            (None, 1280, 720)
        );
        // Non-identity crop: cropped pixel dims (edges rounded to
        // nearest: 1280x720, l/t/r/b = .1/.2/.3/.05 ->
        // x=128, y=144, x2=896, y2=684 -> 768x540).
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        assert_eq!(
            cropped_grab_dims(Some(&crop), 1280, 720),
            (Some(crop.sanitized()), 768, 540)
        );
        // A sliver crop on a tiny source rounds to zero size: no
        // cropped grab is representable, so fall back to the full
        // frame uncropped rather than grabbing 0xN.
        let sliver = CropRect::new(0.45, 0.45, 0.45, 0.45);
        assert_eq!(cropped_grab_dims(Some(&sliver), 2, 2), (None, 2, 2));
        // Zero source dims fall back too (callers reject pre-spawn).
        assert_eq!(cropped_grab_dims(Some(&crop), 0, 720), (None, 0, 720));
    }

    #[test]
    fn pane_grab_args_identity_is_baseline_and_crop_is_golden_at_cropped_dims() {
        // The exact argv the spawn path builds (both timed branches
        // share `build_frame_args_with_effects_os`): identity/no crop
        // must be byte-identical to the pre-T2564 baseline, in both
        // the plain and effected branches.
        let baseline = build_frame_args_os(Path::new("in.mov"), 1.5, 1280, 720, None);
        for crop in [None, Some(&CropRect::default())] {
            let (eff, w, h) = cropped_grab_dims(crop, 1280, 720);
            assert_eq!(
                build_frame_args_with_effects_os(
                    Path::new("in.mov"),
                    1.5,
                    w,
                    h,
                    eff.as_ref(),
                    &[]
                ),
                baseline,
                "identity crop {crop:?} takes the baseline argv"
            );
        }
        let visible = [crate::effects::EffectState {
            brightness: 25.0,
            contrast: 20.0,
            saturation: -30.0,
            blur_px: 4.0,
            enabled: true,
        }];
        let (eff, w, h) = cropped_grab_dims(Some(&CropRect::default()), 1280, 720);
        assert_eq!(
            build_frame_args_with_effects_os(Path::new("in.mov"), 1.5, w, h, eff.as_ref(), &visible),
            build_frame_args_with_effects_os(Path::new("in.mov"), 1.5, 1280, 720, None, &visible),
            "identity crop leaves the effected argv untouched too"
        );

        // A real crop: filter before scale to the *cropped* dims, in
        // the plain branch and (chain after scale) the effected one.
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        let (eff, w, h) = cropped_grab_dims(Some(&crop), 1280, 720);
        assert_eq!((w, h), (768, 540));
        let args = build_frame_args_with_effects_os(Path::new("in.mov"), 1.5, w, h, eff.as_ref(), &[]);
        let vf = args.iter().position(|a| a.to_str() == Some("-vf")).expect("-vf present");
        assert_eq!(
            args[vf + 1].to_str(),
            Some("crop=iw*(1-0.1-0.3):ih*(1-0.2-0.05):iw*0.1:ih*0.2,scale=768:540"),
            "{args:?}"
        );
        let args = build_frame_args_with_effects_os(
            Path::new("in.mov"),
            1.5,
            w,
            h,
            eff.as_ref(),
            &visible,
        );
        let vf = args.iter().position(|a| a.to_str() == Some("-vf")).expect("-vf present");
        assert_eq!(
            args[vf + 1].to_str(),
            Some(
                "crop=iw*(1-0.1-0.3):ih*(1-0.2-0.05):iw*0.1:ih*0.2,scale=768:540,\
                 eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4"
            ),
            "{args:?}"
        );
    }

    #[test]
    fn pane_set_crop_change_invalidates_grab_trackers_same_value_keeps() {
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);

        // None -> crop at a paused frame: trackers cleared so the
        // cropped still re-grabs (the crop fingerprint in the key
        // alone cannot, `should_grab` gates on the frame tracker).
        pane.last_grabbed_frame = Some(7);
        pane.last_attempted_key = Some(request_key(
            &PreviewSource::new("clip.mov", 640, 360),
            0.0,
            30.0,
            0,
            0,
            0,
            0,
            0,
            0,
        ));
        pane.set_crop(Some(crop));
        assert_eq!(pane.crop, Some(crop.sanitized()));
        assert_eq!(pane.last_grabbed_frame(), None, "crop change invalidates");
        assert!(pane.last_attempted_key.is_none(), "crop change invalidates");

        // Re-setting the same effective crop (every-frame mirror):
        // nothing invalidated.
        pane.last_grabbed_frame = Some(7);
        pane.last_attempted_key = Some(request_key(
            &PreviewSource::new("clip.mov", 640, 360),
            0.0,
            30.0,
            0,
            crop_fingerprint_local(Some(&crop)),
            0,
            0,
            0,
            0,
        ));
        pane.set_crop(Some(crop));
        assert_eq!(pane.last_grabbed_frame(), Some(7), "same crop keeps trackers");
        assert!(pane.last_attempted_key.is_some());

        // A different crop invalidates again; clearing to identity
        // (None) is also a change from a real crop.
        pane.set_crop(Some(CropRect::new(0.2, 0.2, 0.3, 0.05)));
        assert_eq!(pane.last_grabbed_frame(), None, "different crop invalidates");
        pane.last_grabbed_frame = Some(7);
        pane.set_crop(Some(CropRect::default()));
        assert_eq!(pane.crop, None, "identity normalises to None");
        assert_eq!(pane.last_grabbed_frame(), None, "crop -> identity invalidates");

        // Identity -> identity (None spelled either way): no change.
        pane.last_grabbed_frame = Some(7);
        pane.set_crop(None);
        pane.set_crop(Some(CropRect::default()));
        assert_eq!(pane.last_grabbed_frame(), Some(7), "identity -> identity keeps");
    }

    #[test]
    fn pane_paint_uv_rect_is_always_full_even_with_a_crop() {
        // T2564: the grab/pump crop the pixels, so paint UV is full;
        // `crop_uv_rect(pane.crop)` would double-crop. The pure
        // helper itself is unchanged (still maps a full-frame crop).
        let full = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        let mut pane = PreviewPane::default();
        assert_eq!(pane.paint_uv_rect(), full);
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        pane.set_crop(Some(crop));
        assert_eq!(pane.paint_uv_rect(), full, "cropped pixels paint full UV");
        assert_eq!(pane.paint_uv_rect(), crop_uv_rect(None));
        assert_ne!(
            crop_uv_rect(pane.crop.as_ref()),
            full,
            "the old UV-subrect paint would double-crop (regression guard)"
        );
    }

    #[test]
    fn request_key_includes_crop_fingerprint() {
        let source = PreviewSource::new("clip.mov", 640, 360);
        let crop = CropRect::new(0.1, 0.1, 0.1, 0.1);
        let crop_fp = crop_fingerprint_local(Some(&crop));
        assert_ne!(crop_fp, 0);
        assert_eq!(crop_fingerprint_local(None), 0);
        assert_eq!(crop_fingerprint_local(Some(&CropRect::default())), 0);
        // Raw spellings that sanitize to the same filter share it.
        let raw = CropRect {
            left: 0.1,
            top: 0.1,
            right: 0.1,
            bottom: 0.1,
        };
        assert_eq!(crop_fingerprint_local(Some(&raw)), crop_fp);

        let plain = request_key(&source, 0.0, 30.0, 0, 0, 0, 0, 0, 0);
        let cropped = request_key(&source, 0.0, 30.0, 0, crop_fp, 0, 0, 0, 0);
        assert_ne!(plain, cropped, "same frame, different crop: different key");
        assert_eq!(plain.5, 0);
        assert_eq!(cropped.5, crop_fp);
    }

    // --- pane chroma key (T2617) -------------------------------------------

    fn test_chroma(
        enabled: bool,
        r: f64,
        g: f64,
        b: f64,
        tolerance: f64,
        edge_softness: f64,
        spill_suppression: f64,
    ) -> crate::model::ChromaKeySettings {
        crate::model::ChromaKeySettings {
            enabled,
            key_color: crate::model::Rgb {
                r,
                g,
                b,
                extra: Default::default(),
            },
            tolerance,
            edge_softness,
            spill_suppression,
            extra: Default::default(),
        }
    }

    #[test]
    fn chroma_filter_segment_goldens_disabled_and_malformed() {
        // Green default, no spill: colorkey only.
        let green = test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.0);
        assert_eq!(
            chroma_filter_segment(&green),
            Some("colorkey=0x00FF00:similarity=0.2:blend=0.2".to_string())
        );
        // Spill > 0 appends despill (green-dominant key).
        let green_spill = test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.5);
        assert_eq!(
            chroma_filter_segment(&green_spill),
            Some("colorkey=0x00FF00:similarity=0.2:blend=0.2,despill=type=green:mix=0.5".to_string())
        );
        // Blue-dominant key despills blue; custom colour rounds to bytes.
        let blue = test_chroma(true, 0.0, 0.0, 1.0, 0.2, 0.25, 1.0);
        assert_eq!(
            chroma_filter_segment(&blue),
            Some("colorkey=0x0000FF:similarity=0.00001:blend=0.45,despill=type=blue:mix=1".to_string())
        );
        let custom = test_chroma(true, 1.0, 0.5, 0.0, 0.0, 0.0, 0.0);
        assert_eq!(
            chroma_filter_segment(&custom),
            Some("colorkey=0xFF8000:similarity=0.00001:blend=0".to_string())
        );
        // Out-of-range spellings clamp into the segment.
        let clamped = test_chroma(true, 2.0, 1.0, -1.0, 2.0, -1.0, 4.0);
        assert_eq!(
            chroma_filter_segment(&clamped),
            Some("colorkey=0xFFFF00:similarity=1:blend=0,despill=type=green:mix=1".to_string())
        );
        // Disabled and malformed keys yield no segment.
        let disabled = test_chroma(false, 0.0, 1.0, 0.0, 0.3, 0.1, 0.5);
        assert_eq!(chroma_filter_segment(&disabled), None);
        let malformed = test_chroma(true, 0.0, f64::NAN, 0.0, 0.3, 0.1, 0.0);
        assert_eq!(chroma_filter_segment(&malformed), None);
        let malformed_tol = test_chroma(true, 0.0, 1.0, 0.0, f64::INFINITY, 0.1, 0.0);
        assert_eq!(chroma_filter_segment(&malformed_tol), None);
    }

    #[test]
    fn pane_grab_args_chroma_identity_is_baseline_and_orders_crop_chroma_scale() {
        let baseline = build_frame_args_os(Path::new("in.mov"), 1.5, 1280, 720, None);
        let disabled = test_chroma(false, 0.0, 1.0, 0.0, 0.3, 0.1, 0.5);
        let malformed = test_chroma(true, 0.0, 1.0, 0.0, f64::NAN, 0.1, 0.0);
        for chroma in [None, Some(&disabled), Some(&malformed)] {
            assert_eq!(
                build_frame_args_with_crop_chroma_effects_os(
                    Path::new("in.mov"),
                    1.5,
                    1280,
                    720,
                    None,
                    chroma,
                    &[]
                ),
                baseline,
                "identity chroma {chroma:?} takes the baseline argv"
            );
        }
        let green = test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.0);
        let args = build_frame_args_with_crop_chroma_effects_os(
            Path::new("in.mov"),
            1.5,
            1280,
            720,
            None,
            Some(&green),
            &[],
        );
        let vf = args.iter().position(|a| a.to_str() == Some("-vf")).expect("-vf present");
        assert_eq!(
            args[vf + 1].to_str(),
            Some("colorkey=0x00FF00:similarity=0.2:blend=0.2,scale=1280:720"),
            "{args:?}"
        );
        // Crop -> chroma -> scale -> effects, mirroring export.
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        let (eff, w, h) = cropped_grab_dims(Some(&crop), 1280, 720);
        let visible = [crate::effects::EffectState {
            brightness: 25.0,
            contrast: 20.0,
            saturation: -30.0,
            blur_px: 4.0,
            enabled: true,
        }];
        let args = build_frame_args_with_crop_chroma_effects_os(
            Path::new("in.mov"),
            1.5,
            w,
            h,
            eff.as_ref(),
            Some(&green),
            &visible,
        );
        let vf = args.iter().position(|a| a.to_str() == Some("-vf")).expect("-vf present");
        assert_eq!(
            args[vf + 1].to_str(),
            Some(
                "crop=iw*(1-0.1-0.3):ih*(1-0.2-0.05):iw*0.1:ih*0.2,\
                 colorkey=0x00FF00:similarity=0.2:blend=0.2,scale=768:540,\
                 eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4"
            ),
            "{args:?}"
        );
    }

    #[test]
    fn pane_set_chroma_key_sanitizes_and_invalidates_on_effective_change() {
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        assert_eq!(pane.chroma_key, None);
        let green = test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.0);
        let green_fp = chroma_fingerprint_local(Some(&green));
        assert_ne!(green_fp, 0);

        // None -> key at a paused frame: trackers cleared.
        pane.last_grabbed_frame = Some(7);
        pane.last_attempted_key = Some(request_key(
            &PreviewSource::new("clip.mov", 640, 360),
            0.0,
            30.0,
            0,
            0,
            0,
            0,
            0,
            0,
        ));
        pane.set_chroma_key(Some(green.clone()));
        assert_eq!(pane.chroma_key, Some(green.clone()));
        assert_eq!(pane.last_grabbed_frame(), None, "chroma change invalidates");
        assert!(pane.last_attempted_key.is_none(), "chroma change invalidates");

        // Re-setting the same effective key (every-frame mirror, even
        // under a clamped out-of-range spelling): nothing invalidated.
        pane.last_grabbed_frame = Some(7);
        pane.last_attempted_key = Some(request_key(
            &PreviewSource::new("clip.mov", 640, 360),
            0.0,
            30.0,
            0,
            0,
            green_fp,
            0,
            0,
            0,
        ));
        pane.set_chroma_key(Some(green.clone()));
        assert_eq!(pane.last_grabbed_frame(), Some(7), "same key keeps trackers");
        assert!(pane.last_attempted_key.is_some());

        // A different key invalidates; clearing via a disabled record
        // is also a change from a real key.
        pane.set_chroma_key(Some(test_chroma(true, 0.0, 0.0, 1.0, 0.3, 0.1, 0.0)));
        assert_eq!(pane.last_grabbed_frame(), None, "different key invalidates");
        pane.last_grabbed_frame = Some(7);
        pane.set_chroma_key(Some(test_chroma(false, 0.0, 0.0, 1.0, 0.3, 0.1, 0.0)));
        assert_eq!(pane.chroma_key, None, "disabled normalises to None");
        assert_eq!(pane.last_grabbed_frame(), None, "key -> disabled invalidates");

        // Identity -> identity (None/disabled/malformed): no change.
        pane.last_grabbed_frame = Some(7);
        pane.set_chroma_key(None);
        pane.set_chroma_key(Some(test_chroma(false, 0.0, 1.0, 0.0, 0.3, 0.1, 0.0)));
        pane.set_chroma_key(Some(test_chroma(true, 0.0, 1.0, 0.0, f64::NAN, 0.1, 0.0)));
        assert_eq!(pane.chroma_key, None, "malformed normalises to None");
        assert_eq!(pane.last_grabbed_frame(), Some(7), "identity -> identity keeps");

        // Sanitising clamps finite out-of-range fields on store.
        pane.set_chroma_key(Some(test_chroma(true, 2.0, 1.0, -1.0, 2.0, -1.0, 4.0)));
        let stored = pane.chroma_key.clone().expect("enabled key stored");
        assert_eq!(stored.tolerance, 1.0);
        assert_eq!(stored.edge_softness, 0.0);
        assert_eq!(stored.spill_suppression, 1.0);
        assert_eq!(stored.key_color.r, 1.0);
        assert_eq!(stored.key_color.b, 0.0);
    }

    #[test]
    fn request_key_includes_chroma_fingerprint() {
        let source = PreviewSource::new("clip.mov", 640, 360);
        let green = test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.0);
        let chroma_fp = chroma_fingerprint_local(Some(&green));
        assert_ne!(chroma_fp, 0);
        assert_eq!(chroma_fingerprint_local(None), 0);
        let disabled = test_chroma(false, 0.0, 1.0, 0.0, 0.3, 0.1, 0.0);
        assert_eq!(chroma_fingerprint_local(Some(&disabled)), 0);
        // Clamped spellings that render identically share it.
        let clamped = test_chroma(true, -1.0, 2.0, 0.0, 0.3, 0.1, 0.0);
        assert_eq!(chroma_fingerprint_local(Some(&clamped)), chroma_fp);

        let plain = request_key(&source, 0.0, 30.0, 0, 0, 0, 0, 0, 0);
        let keyed = request_key(&source, 0.0, 30.0, 0, 0, chroma_fp, 0, 0, 0);
        assert_ne!(plain, keyed, "same frame, different chroma: different key");
        assert_eq!(plain.6, 0);
        assert_eq!(keyed.6, chroma_fp);
    }

    // --- visibility-mask matte rasterizer (T2621) --------------------------

    fn test_mask_point(x: f64, y: f64) -> crate::model::BezierPoint {
        crate::model::BezierPoint {
            x,
            y,
            handle_in: None,
            handle_out: None,
            extra: Default::default(),
        }
    }

    fn test_mask_path(points: &[(f64, f64)], closed: bool) -> crate::model::BezierPath {
        crate::model::BezierPath {
            points: points.iter().map(|&(x, y)| test_mask_point(x, y)).collect(),
            closed,
            extra: Default::default(),
        }
    }

    fn test_mask(points: &[(f64, f64)]) -> crate::model::ProjectMask {
        crate::model::ProjectMask {
            id: "mask-1".to_string(),
            clip_id: "clip-1".to_string(),
            mask_type: "drawn".to_string(),
            path: test_mask_path(points, true),
            feathering: 0.0,
            inverted: false,
            expansion: 0.0,
            opacity: 1.0,
            keyframes: Vec::new(),
            source_clip_id: None,
            matte_source: None,
            combine: None,
            applies_to: None,
            space: None,
            extra: Default::default(),
        }
    }

    fn test_mask_keyframe(
        time: f64,
        points: &[(f64, f64)],
        easing: &str,
    ) -> crate::model::MaskKeyframe {
        crate::model::MaskKeyframe {
            id: format!("kf-{time}"),
            time,
            path: test_mask_path(points, true),
            easing: easing.to_string(),
            extra: Default::default(),
        }
    }

    fn test_alpha_at(plane: &[u8], width: u32, x: u32, y: u32) -> u8 {
        plane[y as usize * width as usize + x as usize]
    }

    /// Left half of the frame (cols 0..2 on a 4-wide plane).
    const LEFT_HALF: &[(f64, f64)] = &[(0.0, 0.0), (0.5, 0.0), (0.5, 1.0), (0.0, 1.0)];
    /// Right half of the frame (cols 2..4 on a 4-wide plane).
    const RIGHT_HALF: &[(f64, f64)] = &[(0.5, 0.0), (1.0, 0.0), (1.0, 1.0), (0.5, 1.0)];

    #[test]
    fn rasterize_triangle_mask_fills_expected_rows() {
        // Handle-less points take web's 0.3 fallback controls, which
        // are collinear here, so the curves are the straight edges.
        let mask = test_mask(&[(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)]);
        let plane = rasterize_mask_alpha(&[mask], 4, 4, 0.0).expect("triangle matte");
        assert_eq!(plane.len(), 16);
        let row_counts: Vec<usize> = (0..4)
            .map(|y| (0..4).filter(|&x| test_alpha_at(&plane, 4, x, y) == 255).count())
            .collect();
        assert_eq!(row_counts, vec![3, 2, 1, 0], "rows shrink to the hypotenuse");
        assert_eq!(test_alpha_at(&plane, 4, 0, 0), 255);
        assert_eq!(test_alpha_at(&plane, 4, 3, 0), 0, "on/beyond the hypotenuse");
        assert_eq!(test_alpha_at(&plane, 4, 0, 3), 0);
    }

    #[test]
    fn rasterize_inverted_triangle_is_the_complement() {
        let mut mask = test_mask(&[(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)]);
        let plain = rasterize_mask_alpha(std::slice::from_ref(&mask), 4, 4, 0.0).unwrap();
        mask.inverted = true;
        let inverted = rasterize_mask_alpha(&[mask], 4, 4, 0.0).expect("inverted matte");
        for (inv, base) in inverted.iter().zip(plain.iter()) {
            assert_eq!(*inv, 255 - *base);
        }
        assert_eq!(test_alpha_at(&inverted, 4, 0, 0), 0);
        assert_eq!(test_alpha_at(&inverted, 4, 3, 3), 255);
    }

    #[test]
    fn rasterize_none_for_empty_effects_trackmatte_and_unknown_masks() {
        assert_eq!(rasterize_mask_alpha(&[], 4, 4, 0.0), None);
        let mut effects_only = test_mask(LEFT_HALF);
        effects_only.applies_to = Some("effects".to_string());
        assert_eq!(
            rasterize_mask_alpha(&[effects_only], 4, 4, 0.0),
            None,
            "appliesTo=effects is skipped in preview v1 (identity)"
        );
        let mut track_matte = test_mask(LEFT_HALF);
        track_matte.mask_type = "track-matte".to_string();
        track_matte.source_clip_id = Some("other-clip".to_string());
        assert_eq!(
            rasterize_mask_alpha(&[track_matte], 4, 4, 0.0),
            None,
            "track-matte source pixels are not available in the pane"
        );
        let mut unknown = test_mask(LEFT_HALF);
        unknown.mask_type = "future-type".to_string();
        assert_eq!(rasterize_mask_alpha(&[unknown], 4, 4, 0.0), None);
        assert_eq!(
            rasterize_mask_alpha(&[test_mask(LEFT_HALF)], 0, 4, 0.0),
            None,
            "zero width rasterizes nothing"
        );
    }

    #[test]
    fn rasterize_combine_ops_first_mask_ignores_mode() {
        // Intersect (the default): left half x top half = top-left quadrant.
        let top_half: &[(f64, f64)] = &[(0.0, 0.0), (1.0, 0.0), (1.0, 0.5), (0.0, 0.5)];
        let plane = rasterize_mask_alpha(
            &[test_mask(LEFT_HALF), test_mask(top_half)],
            4,
            4,
            0.0,
        )
        .expect("intersect matte");
        assert_eq!(test_alpha_at(&plane, 4, 0, 0), 255);
        assert_eq!(test_alpha_at(&plane, 4, 1, 1), 255);
        assert_eq!(test_alpha_at(&plane, 4, 2, 0), 0, "outside the left half");
        assert_eq!(test_alpha_at(&plane, 4, 0, 2), 0, "outside the top half");

        // First mask ignores its mode: a lone 'subtract' still sources over.
        let mut lone = test_mask(LEFT_HALF);
        lone.combine = Some("subtract".to_string());
        let plane = rasterize_mask_alpha(&[lone], 4, 4, 0.0).expect("lone matte");
        assert_eq!(test_alpha_at(&plane, 4, 0, 0), 255);
        assert_eq!(test_alpha_at(&plane, 4, 3, 0), 0);

        // Add = union; subtract cuts; difference = symmetric difference.
        let mut add = test_mask(RIGHT_HALF);
        add.combine = Some("add".to_string());
        let plane = rasterize_mask_alpha(&[test_mask(LEFT_HALF), add], 4, 4, 0.0).unwrap();
        assert!(plane.iter().all(|&a| a == 255), "add of the two halves covers all");

        let mut sub = test_mask(RIGHT_HALF);
        sub.combine = Some("subtract".to_string());
        let plane = rasterize_mask_alpha(&[test_mask(LEFT_HALF), sub], 4, 4, 0.0).unwrap();
        assert_eq!(test_alpha_at(&plane, 4, 0, 0), 255);
        assert_eq!(test_alpha_at(&plane, 4, 3, 0), 0);

        let mut diff = test_mask(RIGHT_HALF);
        diff.combine = Some("difference".to_string());
        let plane = rasterize_mask_alpha(&[test_mask(LEFT_HALF), diff], 4, 4, 0.0).unwrap();
        assert!(plane.iter().all(|&a| a == 255), "xor of disjoint halves covers all");
    }

    #[test]
    fn rasterize_opacity_scales_inside_alpha() {
        let mut mask = test_mask(LEFT_HALF);
        mask.opacity = 0.5;
        let plane = rasterize_mask_alpha(&[mask], 4, 4, 0.0).expect("half-opacity matte");
        assert_eq!(test_alpha_at(&plane, 4, 0, 0), 128, "round(0.5 * 255)");
        assert_eq!(test_alpha_at(&plane, 4, 3, 0), 0);
    }

    #[test]
    fn rasterize_feather_is_a_monotone_ramp_across_the_edge() {
        let mut mask = test_mask(LEFT_HALF);
        mask.feathering = 4.0;
        let plane = rasterize_mask_alpha(&[mask], 8, 4, 0.0).expect("feathered matte");
        let row: Vec<u8> = (0..8).map(|x| test_alpha_at(&plane, 8, x, 1)).collect();
        for pair in row.windows(2) {
            assert!(pair[0] >= pair[1], "non-increasing across the edge: {row:?}");
        }
        assert!(row[0] > 240, "deep inside stays near-opaque (only the edge tap is lost): {row:?}");
        assert!(row[3] > row[4], "inside edge pixel beats outside: {row:?}");
        assert!(row[4] > 0, "blur bleeds past the geometric edge: {row:?}");
        assert!(row[7] < row[4], "far outside decays toward clear: {row:?}");
    }

    #[test]
    fn rasterize_expansion_dilates_and_erodes_by_a_square_window() {
        let center: &[(f64, f64)] = &[
            (0.375, 0.375),
            (0.625, 0.375),
            (0.625, 0.625),
            (0.375, 0.625),
        ];
        let base = rasterize_mask_alpha(&[test_mask(center)], 8, 8, 0.0).unwrap();
        assert_eq!(test_alpha_at(&base, 8, 3, 3), 255);
        assert_eq!(test_alpha_at(&base, 8, 2, 2), 0);

        let mut dilated_mask = test_mask(center);
        dilated_mask.expansion = 1.0;
        let dilated = rasterize_mask_alpha(&[dilated_mask], 8, 8, 0.0).unwrap();
        assert_eq!(test_alpha_at(&dilated, 8, 2, 2), 255, "square dilation corner");
        assert_eq!(test_alpha_at(&dilated, 8, 5, 5), 255);
        assert_eq!(test_alpha_at(&dilated, 8, 1, 3), 0, "beyond radius 1");
        assert_eq!(test_alpha_at(&dilated, 8, 6, 3), 0);

        let mut eroded_mask = test_mask(center);
        eroded_mask.expansion = -1.0;
        let eroded = rasterize_mask_alpha(&[eroded_mask], 8, 8, 0.0).unwrap();
        assert!(
            eroded.iter().all(|&a| a == 0),
            "a 2x2 rect eroded by radius 1 (square window) vanishes"
        );
    }

    #[test]
    fn rasterize_keyframe_paths_interpolate_and_hold() {
        let mut mask = test_mask(LEFT_HALF);
        mask.keyframes = vec![
            test_mask_keyframe(2.0, LEFT_HALF, "linear"),
            test_mask_keyframe(12.0, RIGHT_HALF, "linear"),
        ];
        let row_at = |time: f64| -> Vec<u8> {
            let plane = rasterize_mask_alpha(&[mask.clone()], 4, 4, time).unwrap();
            (0..4).map(|x| test_alpha_at(&plane, 4, x, 0)).collect()
        };
        assert_eq!(row_at(0.0), vec![255, 255, 0, 0], "held before the first keyframe");
        assert_eq!(row_at(7.0), vec![0, 255, 255, 0], "linear midpoint at t=7");
        assert_eq!(row_at(20.0), vec![0, 0, 255, 255], "held after the last keyframe");

        // Web easing is honoured: ease-in at raw t=0.5 eases to 0.25,
        // keeping the span over the left two columns.
        mask.keyframes[0].easing = "ease-in".to_string();
        let plane = rasterize_mask_alpha(&[mask], 4, 4, 7.0).unwrap();
        let row: Vec<u8> = (0..4).map(|x| test_alpha_at(&plane, 4, x, 0)).collect();
        assert_eq!(row, vec![255, 255, 0, 0], "ease-in midpoint differs from linear");
    }

    #[test]
    fn apply_masks_to_rgba_scales_alpha_only_and_validates() {
        let mut rgba = vec![10, 20, 30, 200, 40, 50, 60, 255];
        assert!(apply_masks_to_rgba(&mut rgba, 2, 1, &[128, 255]));
        assert_eq!(rgba, vec![10, 20, 30, 100, 40, 50, 60, 255]);

        let mut short = vec![10, 20, 30, 200, 40, 50, 60, 255];
        assert!(!apply_masks_to_rgba(&mut short, 2, 1, &[128]), "short alpha rejected");
        assert_eq!(short, vec![10, 20, 30, 200, 40, 50, 60, 255], "untouched on rejection");
        assert!(!apply_masks_to_rgba(&mut short, 0, 1, &[]), "zero dims rejected");
    }

    #[test]
    fn masks_fingerprint_zero_for_untouched_and_sanitised_equivalences() {
        assert_eq!(masks_fingerprint_local(&[]), 0);
        let mut effects_only = test_mask(LEFT_HALF);
        effects_only.applies_to = Some("effects".to_string());
        assert_eq!(masks_fingerprint_local(&[effects_only]), 0);

        let base = test_mask(LEFT_HALF);
        let fp = masks_fingerprint_local(&[base.clone()]);
        assert_ne!(fp, 0);
        assert_eq!(masks_fingerprint_local(&[base.clone()]), fp);

        // Clamped spellings that rasterize identically share it.
        let mut feather_over = test_mask(LEFT_HALF);
        feather_over.feathering = 150.0;
        let mut feather_cap = test_mask(LEFT_HALF);
        feather_cap.feathering = 100.0;
        assert_eq!(
            masks_fingerprint_local(&[feather_over]),
            masks_fingerprint_local(&[feather_cap])
        );
        let mut opacity_nan = test_mask(LEFT_HALF);
        opacity_nan.opacity = f64::NAN;
        assert_eq!(masks_fingerprint_local(&[opacity_nan]), fp, "NaN opacity reads as 1");

        // A moved point changes the fingerprint.
        let mut moved = base;
        moved.path.points[1].x = 0.25;
        assert_ne!(masks_fingerprint_local(&[moved]), fp);
    }

    #[test]
    fn pane_set_masks_invalidates_on_effective_change_and_fingerprints_key() {
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        assert!(pane.masks.is_empty(), "masks default to empty");
        let rect = test_mask(LEFT_HALF);
        let masks_fp = masks_fingerprint_local(&[rect.clone()]);
        assert_ne!(masks_fp, 0);

        pane.last_grabbed_frame = Some(7);
        pane.set_masks(vec![rect.clone()]);
        assert_eq!(pane.masks.len(), 1, "masks are stored verbatim");
        assert_eq!(pane.last_grabbed_frame(), None, "mask change invalidates");
        assert!(pane.last_attempted_key.is_none());

        // Re-mirroring the same masks every frame invalidates nothing.
        pane.last_grabbed_frame = Some(7);
        pane.set_masks(vec![rect.clone()]);
        assert_eq!(pane.last_grabbed_frame(), Some(7), "same masks keep trackers");
        assert!(pane.last_attempted_key.is_none(), "same masks keep the attempted key too");

        // Clearing to no masks is a change; empty -> empty is not.
        pane.set_masks(Vec::new());
        assert_eq!(pane.last_grabbed_frame(), None, "masks -> empty invalidates");
        pane.last_grabbed_frame = Some(7);
        pane.set_masks(Vec::new());
        assert_eq!(pane.last_grabbed_frame(), Some(7), "empty -> empty keeps");

        // An effects-only mask rasterizes nothing: no invalidation from empty.
        let mut effects_only = test_mask(LEFT_HALF);
        effects_only.applies_to = Some("effects".to_string());
        pane.set_masks(vec![effects_only]);
        assert_eq!(pane.last_grabbed_frame(), Some(7), "effects-only keeps (fp 0)");

        // RequestKey carries the masks fingerprint in slot 7.
        let source = PreviewSource::new("clip.mov", 640, 360);
        let plain = request_key(&source, 0.0, 30.0, 0, 0, 0, 0, 0, 0);
        let matted = request_key(&source, 0.0, 30.0, 0, 0, 0, masks_fp, 0, 0);
        assert_ne!(plain, matted, "same frame, different matte: different key");
        assert_eq!(plain.7, 0);
        assert_eq!(matted.7, masks_fp);
    }

    #[test]
    fn remap_masks_for_crop_shifts_fractions_onto_the_cropped_plane() {
        let crop = CropRect::new(0.5, 0.0, 0.0, 0.0); // visible right half of an 8x8 source
        let remapped = remap_masks_for_crop(&[test_mask(LEFT_HALF)], Some(&crop), 8, 8);
        assert_eq!(remapped.len(), 1);
        let xs: Vec<f64> = remapped[0].path.points.iter().map(|p| p.x).collect();
        assert_eq!(xs, vec![-1.0, 0.0, 0.0, -1.0], "source-left-half maps off-plane left");
        let plane = rasterize_mask_alpha(&remapped, 4, 8, 0.0).expect("remapped matte");
        assert!(plane.iter().all(|&a| a == 0), "nothing of the left half is in the right crop");

        // No crop: fractions pass through unchanged.
        let plain = remap_masks_for_crop(&[test_mask(LEFT_HALF)], None, 8, 8);
        let plain_xs: Vec<f64> = plain[0].path.points.iter().map(|p| p.x).collect();
        assert_eq!(plain_xs, vec![0.0, 0.5, 0.5, 0.0]);
    }

    #[test]
    fn pane_apply_pane_masks_at_mattes_and_reports_fingerprint() {
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource::new("clip.mov", 4, 4));
        let mut rgba = vec![200u8, 100, 50, 255].repeat(16);
        assert_eq!(pane.apply_pane_masks_at(&mut rgba, 4, 4, 0.0), 0, "no masks: untouched");
        assert!(rgba.iter().step_by(4).all(|&r| r == 200));

        pane.set_masks(vec![test_mask(&[(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)])]);
        let fp = pane.apply_pane_masks_at(&mut rgba, 4, 4, 0.0);
        assert_ne!(fp, 0);
        assert_eq!(rgba[3], 255, "inside the triangle the alpha survives");
        assert_eq!(rgba[15], 0, "outside the triangle it is cut (row 3, col 0 alpha)");
        assert_eq!(rgba[0], 200, "colour channels untouched");
    }

    // --- per-hue-sector HSL preview apply (T2725) --------------------------

    fn test_sectors_red_hue_120() -> crate::color::HslSectors {
        let mut sectors = crate::color::HslSectors::default();
        sectors.hue[0] = 120.0; // reds sector: pure red -> pure green
        sectors
    }

    #[test]
    fn hsl_sectors_fingerprint_zero_for_none_and_identity_and_sanitised_equivalences() {
        assert_eq!(hsl_sectors_fingerprint_local(None), 0);
        assert_eq!(
            hsl_sectors_fingerprint_local(Some(&crate::color::HslSectors::default())),
            0,
            "identity sectors fingerprint 0"
        );
        let reds = test_sectors_red_hue_120();
        let fp = hsl_sectors_fingerprint_local(Some(&reds));
        assert_ne!(fp, 0);
        // A different sector / kind changes the fingerprint.
        let mut oranges = crate::color::HslSectors::default();
        oranges.hue[1] = 120.0;
        assert_ne!(hsl_sectors_fingerprint_local(Some(&oranges)), fp);
        let mut sat = crate::color::HslSectors::default();
        sat.saturation[0] = 0.5;
        assert_ne!(hsl_sectors_fingerprint_local(Some(&sat)), fp);
        // Non-finite sanitises to neutral: all-NaN is identity.
        let mut nan = crate::color::HslSectors::default();
        nan.hue[0] = f64::NAN;
        assert_eq!(hsl_sectors_fingerprint_local(Some(&nan)), 0);
        // Clamped spellings that sanitise identically share it.
        let mut clamped = crate::color::HslSectors::default();
        clamped.hue[0] = 999.0;
        let mut at_cap = crate::color::HslSectors::default();
        at_cap.hue[0] = crate::color::HSL_HUE_MAX_DEG;
        assert_eq!(
            hsl_sectors_fingerprint_local(Some(&clamped)),
            hsl_sectors_fingerprint_local(Some(&at_cap))
        );
        // -0.0 normalises to 0.0.
        let mut neg_zero = crate::color::HslSectors::default();
        neg_zero.hue[0] = -0.0;
        neg_zero.saturation[0] = 0.5;
        let mut pos_zero = crate::color::HslSectors::default();
        pos_zero.saturation[0] = 0.5;
        assert_eq!(
            hsl_sectors_fingerprint_local(Some(&neg_zero)),
            hsl_sectors_fingerprint_local(Some(&pos_zero))
        );
        assert_eq!(effective_hsl_sectors(Some(nan)), None);
        assert_eq!(
            effective_hsl_sectors(Some(reds)),
            Some(reds),
            "in-range sectors pass through sanitised"
        );
    }

    #[test]
    fn pane_set_hsl_sectors_invalidates_on_effective_change_and_fingerprints_key() {
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        assert_eq!(pane.hsl_sectors, None, "sectors default to None");
        let reds = test_sectors_red_hue_120();
        let sectors_fp = hsl_sectors_fingerprint_local(Some(&reds));
        assert_ne!(sectors_fp, 0);

        pane.last_grabbed_frame = Some(7);
        pane.set_hsl_sectors(Some(reds));
        assert_eq!(pane.hsl_sectors, Some(reds), "sectors stored sanitised");
        assert_eq!(pane.last_grabbed_frame(), None, "sector change invalidates");
        assert!(pane.last_attempted_key.is_none());

        // Re-mirroring the same sectors every frame invalidates nothing.
        pane.last_grabbed_frame = Some(7);
        pane.set_hsl_sectors(Some(reds));
        assert_eq!(pane.last_grabbed_frame(), Some(7), "same sectors keep trackers");

        // Clearing to None is a change; None/identity -> None is not.
        pane.set_hsl_sectors(None);
        assert_eq!(pane.hsl_sectors, None);
        assert_eq!(pane.last_grabbed_frame(), None, "sectors -> None invalidates");
        pane.last_grabbed_frame = Some(7);
        pane.set_hsl_sectors(Some(crate::color::HslSectors::default()));
        assert_eq!(pane.hsl_sectors, None, "identity normalises to None");
        assert_eq!(pane.last_grabbed_frame(), Some(7), "identity -> None keeps");
        let mut nan = crate::color::HslSectors::default();
        nan.saturation[3] = f64::NAN;
        pane.set_hsl_sectors(Some(nan));
        assert_eq!(pane.hsl_sectors, None, "all-neutral-after-sanitise is None");
        assert_eq!(pane.last_grabbed_frame(), Some(7), "neutral -> None keeps");

        // RequestKey carries the sectors fingerprint in slot 8.
        let source = PreviewSource::new("clip.mov", 640, 360);
        let plain = request_key(&source, 0.0, 30.0, 0, 0, 0, 0, 0, 0);
        let graded = request_key(&source, 0.0, 30.0, 0, 0, 0, 0, sectors_fp, 0);
        assert_ne!(plain, graded, "same frame, different sectors: different key");
        assert_eq!(plain.8, 0);
        assert_eq!(graded.8, sectors_fp);
    }

    #[test]
    fn apply_preview_hsl_stage_identity_is_byte_identical_and_bad_dims_untouched() {
        let original: Vec<u8> = vec![255, 0, 0, 255, 0, 255, 0, 128];
        let mut frame = original.clone();
        assert!(apply_preview_hsl_stage(
            &mut frame,
            2,
            1,
            &crate::color::ColorGradeState::default(),
            None,
        ));
        assert_eq!(frame, original, "identity grade + no sectors: untouched");
        assert!(apply_preview_hsl_stage(
            &mut frame,
            2,
            1,
            &crate::color::ColorGradeState::default(),
            Some(&crate::color::HslSectors::default()),
        ));
        assert_eq!(frame, original, "identity sectors: untouched");

        // Bad dims validate first: false, byte-for-byte untouched,
        // even with non-identity grade + sectors in play.
        let mut grade = crate::color::ColorGradeState::default();
        grade.hsl.saturation = -1.0;
        let sectors = test_sectors_red_hue_120();
        assert!(!apply_preview_hsl_stage(&mut frame, 3, 1, &grade, Some(&sectors)));
        assert_eq!(frame, original, "bad dims: untouched");
        assert!(!apply_preview_hsl_stage(&mut frame, 0, 1, &grade, Some(&sectors)));
        assert_eq!(frame, original, "zero dims: untouched");
    }

    #[test]
    fn apply_preview_hsl_stage_sectors_change_only_their_sector_hues() {
        // Pure red is sector 0 (hue 0); pure green is sector 2
        // (hue 120 degrees). A reds-only +120 hue shift turns the
        // red pixel green and leaves the green pixel (and both
        // alphas) exactly alone.
        let mut frame: Vec<u8> = vec![255, 0, 0, 255, 0, 255, 0, 200];
        let sectors = test_sectors_red_hue_120();
        assert!(apply_preview_hsl_stage(
            &mut frame,
            2,
            1,
            &crate::color::ColorGradeState::default(),
            Some(&sectors),
        ));
        assert_eq!(&frame[0..4], &[0, 255, 0, 255], "reds sector hue-rotated red -> green");
        assert_eq!(&frame[4..8], &[0, 255, 0, 200], "other sector + alpha untouched");
    }

    #[test]
    fn apply_preview_hsl_stage_zeroes_scalar_hsl_when_sectors_active() {
        // Double-apply guard (T2714): with non-identity sectors the
        // grade's scalar HSL is replaced (reset to the all-zero
        // identity adjustment), not applied on top. A scalar
        // saturation of -1 (greyscale factor 0) must therefore NOT
        // grey the pixel when sectors are active — the reds hue
        // shift still lands it on pure green — while the same
        // grade with identity sectors greys exactly as before.
        let mut grey_grade = crate::color::ColorGradeState::default();
        grey_grade.hsl.saturation = -1.0;
        let sectors = test_sectors_red_hue_120();

        let mut staged = vec![255u8, 0, 0, 255];
        assert!(apply_preview_hsl_stage(&mut staged, 1, 1, &grey_grade, Some(&sectors)));
        assert_eq!(staged, vec![0, 255, 0, 255], "scalar HSL zeroed: sectors replace it");

        let mut scalar_only = vec![255u8, 0, 0, 255];
        assert!(apply_preview_hsl_stage(&mut scalar_only, 1, 1, &grey_grade, None));
        assert_eq!(
            scalar_only,
            vec![54, 54, 54, 255],
            "identity sectors keep the scalar path (Rec.709 luma of red)"
        );
        assert_ne!(staged, scalar_only);
    }

    #[test]
    fn apply_preview_hsl_stage_bounded_lut_path_above_exact_width() {
        assert_eq!(HSL_SECTORS_PUMP_EXACT_MAX_WIDTH, 960);
        // Pure red is a lattice corner, so the trilinear LUT path
        // reproduces the exact +120 hue shift exactly there.
        let sectors = test_sectors_red_hue_120();
        let mut wide: Vec<u8> = vec![255, 0, 0, 255].repeat(961);
        assert!(apply_preview_hsl_stage_bounded(
            &mut wide,
            961,
            1,
            &crate::color::ColorGradeState::default(),
            Some(&sectors),
        ));
        assert!(
            wide.chunks_exact(4).all(|px| px == [0, 255, 0, 255].as_slice()),
            "over the bound the LUT path grades every pixel (corner-exact)"
        );
        // At the bound the exact path grades identically.
        let mut at_bound: Vec<u8> = vec![255, 0, 0, 255].repeat(960);
        assert!(apply_preview_hsl_stage_bounded(
            &mut at_bound,
            960,
            1,
            &crate::color::ColorGradeState::default(),
            Some(&sectors),
        ));
        assert!(at_bound.chunks_exact(4).all(|px| px == [0, 255, 0, 255].as_slice()));
        // No sectors: bounded is the identity on an over-wide frame.
        let mut plain: Vec<u8> = vec![255, 0, 0, 255].repeat(961);
        assert!(apply_preview_hsl_stage_bounded(
            &mut plain,
            961,
            1,
            &crate::color::ColorGradeState::default(),
            None,
        ));
        assert!(plain.chunks_exact(4).all(|px| px == [255, 0, 0, 255].as_slice()));
    }

    #[test]
    fn pane_apply_pane_hsl_sectors_bounded_grades_and_reports_fingerprint() {
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource::new("clip.mov", 2, 1));
        let mut rgba: Vec<u8> = vec![255, 0, 0, 255, 0, 255, 0, 200];
        let original = rgba.clone();
        assert_eq!(pane.apply_pane_hsl_sectors_bounded(&mut rgba, 2, 1), 0, "no sectors: untouched");
        assert_eq!(rgba, original);

        pane.set_hsl_sectors(Some(test_sectors_red_hue_120()));
        let fp = pane.apply_pane_hsl_sectors_bounded(&mut rgba, 2, 1);
        assert_eq!(fp, hsl_sectors_fingerprint_local(pane.hsl_sectors.as_ref()));
        assert_ne!(fp, 0);
        assert_eq!(&rgba[0..4], &[0, 255, 0, 255]);
        assert_eq!(&rgba[4..8], &[0, 255, 0, 200]);
    }

    // --- warp-stabilization preview apply (T2752) --------------------------

    fn test_warp_zero_motion(n: usize) -> Vec<WarpMotionSample> {
        vec![(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0); n]
    }

    /// Constant-velocity stream: frame 0 zero (web seeding), then
    /// `dx = 2` per analysed frame. Raw x path over 5 frames is
    /// `[0, 2, 4, 6, 8]`.
    fn test_warp_constant_dx_motion() -> Vec<WarpMotionSample> {
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.0 = 2.0;
        }
        motion
    }

    fn test_warp_analysis(
        motion: Vec<WarpMotionSample>,
        settings: WarpPreviewSettings,
    ) -> WarpAnalysisData {
        WarpAnalysisData::new(motion, 30.0, 0.0, 100.0, 100.0, settings)
    }

    fn assert_warp_affine_approx(actual: &WarpAffine2d, expected: &WarpAffine2d, eps: f64) {
        for (name, got, want) in [
            ("a", actual.a, expected.a),
            ("b", actual.b, expected.b),
            ("c", actual.c, expected.c),
            ("d", actual.d, expected.d),
            ("tx", actual.tx, expected.tx),
            ("ty", actual.ty, expected.ty),
            // T2875: the crop channel is part of every golden.
            ("crop_fraction", actual.crop_fraction, expected.crop_fraction),
        ] {
            assert!(
                (got - want).abs() < eps,
                "{name}: got {got}, want {want} (affine {actual:?})"
            );
        }
    }

    /// T2795 coverage check: every shown canvas corner (and edge
    /// midpoint) inverse-maps inside the source rect through
    /// `affine`, i.e. the forward-mapped source quad covers the
    /// whole canvas — no transparent borders. Returns the
    /// inverse-mapped points for exactness (boundary) asserts.
    fn assert_warp_affine_covers_canvas(affine: &WarpAffine2d, width: f64, height: f64) -> Vec<(f64, f64)> {
        let inv = affine.inverse().expect("planned affine is invertible");
        let probes = [
            (0.0, 0.0),
            (width / 2.0, 0.0),
            (width, 0.0),
            (width, height / 2.0),
            (width, height),
            (width / 2.0, height),
            (0.0, height),
            (0.0, height / 2.0),
        ];
        let mapped: Vec<(f64, f64)> = probes
            .iter()
            .map(|&(x, y)| inv.apply_forward(x, y))
            .collect();
        for (sx, sy) in &mapped {
            assert!(
                *sx >= -1e-6 && *sx <= width + 1e-6 && *sy >= -1e-6 && *sy <= height + 1e-6,
                "shown corner inverse-maps outside the source: {mapped:?} (affine {affine:?})"
            );
        }
        mapped
    }

    #[test]
    fn warp_preview_transform_static_motion_is_identity_for_both_results() {
        let motion = test_warp_zero_motion(5);
        for result in [WarpPreviewResult::SmoothMotion, WarpPreviewResult::NoMotion] {
            let settings = WarpPreviewSettings { result, ..Default::default() };
            let affine = warp_preview_transform(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 2.0 / 30.0)
                .expect("static motion plans an identity");
            assert_warp_affine_approx(&affine, &WarpAffine2d::identity(), 1e-9);
        }
        // T2795: identity stays zoom 1 under every framing (and at
        // both cropLessSmoothMore extremes) — no delta, no zoom.
        for framing in [
            WarpPreviewFraming::StabilizeOnly,
            WarpPreviewFraming::StabilizeCrop,
            WarpPreviewFraming::StabilizeCropAutoScale,
        ] {
            for crop_less_smooth_more in [0.0, 50.0, 100.0] {
                let settings = WarpPreviewSettings {
                    framing,
                    crop_less_smooth_more,
                    ..Default::default()
                };
                let affine = warp_preview_transform(
                    &motion,
                    &settings,
                    30.0,
                    0.0,
                    100.0,
                    100.0,
                    100,
                    100,
                    2.0 / 30.0,
                )
                .expect("static motion plans an identity under every framing");
                assert_warp_affine_approx(&affine, &WarpAffine2d::identity(), 1e-9);
            }
        }
        // A single analysed frame is static by definition.
        let settings = WarpPreviewSettings::default();
        let affine = warp_preview_transform(&test_warp_zero_motion(1), &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 0.0)
            .expect("one frame plans");
        assert_warp_affine_approx(&affine, &WarpAffine2d::identity(), 1e-9);
    }

    #[test]
    fn warp_preview_transform_constant_dx_no_motion_is_translation_and_smooth_tracks_ramp() {
        // T2795: the goldens in this test pin the stabilizeOnly
        // path (strength = zoom = 1), byte-identical to T2752;
        // the crop-framing values for the same streams are pinned
        // in the crop-solve tests below.
        let motion = test_warp_constant_dx_motion();
        let no_motion = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            framing: WarpPreviewFraming::StabilizeOnly,
            ..Default::default()
        };
        // noMotion target = midrange (0+8)/2 = 4 (analysis px = source
        // px here). At the last frame delta = 4 - 8 = -4; at frame 0
        // delta = 4 - 0 = +4. Pure translations.
        let last = warp_preview_transform(&motion, &no_motion, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0)
            .expect("last frame plans");
        assert_warp_affine_approx(
            &last,
            &WarpAffine2d { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: -4.0, ty: 0.0, crop_fraction: 1.0 },
            1e-9,
        );
        let first = warp_preview_transform(&motion, &no_motion, 30.0, 0.0, 100.0, 100.0, 100, 100, 0.0)
            .expect("first frame plans");
        assert_warp_affine_approx(
            &first,
            &WarpAffine2d { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 4.0, ty: 0.0, crop_fraction: 1.0 },
            1e-9,
        );
        // dx is rescaled from analysis pixels to shown pixels: a
        // 50px-wide analysis shown at 100px doubles the translation.
        let scaled = warp_preview_transform(&motion, &no_motion, 30.0, 0.0, 50.0, 50.0, 100, 100, 4.0 / 30.0)
            .expect("scaled frame plans");
        assert!((scaled.tx - (-8.0)).abs() < 1e-9, "tx scaled x2: {scaled:?}");
        // smoothMotion on a constant-velocity ramp: where the
        // kernel fits inside the path, the Gaussian target
        // (odd-reflection edges) reproduces the linear raw path,
        // so the delta is ~0 — identity, not a translation. (On the
        // short 5-frame stream above the radius-45 kernel reaches
        // past both ends and web's reflection cap bends the ends:
        // delta at the last frame is -2.756674, centre exactly 0 —
        // pinned below so the edge rule cannot drift silently.)
        let smooth = WarpPreviewSettings {
            framing: WarpPreviewFraming::StabilizeOnly,
            ..Default::default()
        };
        let short_last = warp_preview_transform(&motion, &smooth, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0)
            .expect("short smooth frame plans");
        assert!(
            (short_last.tx - (-2.756_674)).abs() < 1e-4,
            "short-path reflection-cap delta pinned: {short_last:?}"
        );
        let mut long_motion = test_warp_zero_motion(200);
        for sample in long_motion.iter_mut().skip(1) {
            sample.0 = 2.0;
        }
        for f in [0.0, 100.0, 199.0] {
            let affine = warp_preview_transform(&long_motion, &smooth, 30.0, 0.0, 100.0, 100.0, 100, 100, f / 30.0)
                .expect("smooth frame plans");
            assert_warp_affine_approx(&affine, &WarpAffine2d::identity(), 1e-6);
        }
    }

    #[test]
    fn warp_preview_transform_smooth_step_delta_is_translation() {
        // One dx impulse at frame 1, then still: raw x is a step
        // [0, 10, 10, 10, 10]. At smoothness 0 (sigma = 0.5) the
        // Gaussian target at frame 1 is ~8.93 (kernel weights
        // 1 / e^-2 / e^-8 with odd reflection at the left edge), so
        // delta ~ -1.07: a pure translation.
        let mut motion = test_warp_zero_motion(5);
        motion[1].0 = 10.0;
        // StabilizeOnly pins the T2752 pure-translation golden
        // (T2795 crop solve is covered separately below).
        let settings = WarpPreviewSettings {
            smoothness: 0.0,
            framing: WarpPreviewFraming::StabilizeOnly,
            ..Default::default()
        };
        let affine = warp_preview_transform(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 1.0 / 30.0)
            .expect("step frame plans");
        assert!((affine.a - 1.0).abs() < 1e-9 && affine.b.abs() < 1e-9, "{affine:?}");
        assert!(
            affine.tx > -1.2 && affine.tx < -0.9,
            "smoothed step delta tx ~ -1.07, got {}",
            affine.tx
        );
        assert!(affine.ty.abs() < 1e-9, "{affine:?}");
    }

    #[test]
    fn warp_preview_transform_rotation_golden_and_position_method_ignores_it() {
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.2 = 0.1;
        }
        // StabilizeOnly pins the T2752 rotation golden verbatim
        // (T2795's zoomed crop value for this stream is pinned in
        // the crop-solve tests below).
        let settings = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            framing: WarpPreviewFraming::StabilizeOnly,
            ..Default::default()
        };
        // Raw rotation [0, .1, .2, .3, .4], noMotion target .2; at the
        // last frame delta rotation = -.2 about the (50, 50) centre.
        let affine = warp_preview_transform(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0)
            .expect("rotation frame plans");
        assert_warp_affine_approx(
            &affine,
            &WarpAffine2d {
                a: 0.980_066_578,
                b: 0.198_669_331,
                c: -0.198_669_331,
                d: 0.980_066_578,
                tx: -8.936_795_5,
                ty: 10.930_137_6,
                crop_fraction: 1.0,
            },
            1e-4,
        );
        // Method `position` inactivates rotation/logScale (web mask):
        // the same stream plans the identity.
        let position = WarpPreviewSettings { method: WarpPreviewMethod::Position, ..settings };
        let affine = warp_preview_transform(&motion, &position, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0)
            .expect("position frame plans");
        assert_warp_affine_approx(&affine, &WarpAffine2d::identity(), 1e-9);
    }

    #[test]
    fn warp_preview_transform_crop_pure_translation_zoom_solves_coverage_exactly() {
        // Raw x [0, 2.5, 5, 7.5, 10]; noMotion target 5, so the
        // last frame's delta is dx = -5 (analysis px = source px
        // on this 100x100 frame). The web-magnified required zoom
        // is half_w/(half_w-|dx|) = 50/45 = 10/9, inside the
        // default budget 1.275, so strength stays 1.
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.0 = 2.5;
        }
        assert!(
            (warp_required_zoom(-5.0, 0.0, 0.0, 0.0, 100.0, 100.0) - 10.0 / 9.0).abs() < 1e-12,
            "closed-form required zoom for dx=-5"
        );
        for framing in [
            WarpPreviewFraming::StabilizeCrop,
            WarpPreviewFraming::StabilizeCropAutoScale,
        ] {
            let settings = WarpPreviewSettings {
                result: WarpPreviewResult::NoMotion,
                framing,
                ..Default::default()
            };
            let affine = warp_preview_transform(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0)
                .expect("crop translation frame plans");
            match framing {
                WarpPreviewFraming::StabilizeCropAutoScale => {
                    // Zoomed affine: a = zoom, centre + zoom*delta - zoom*centre.
                    assert_warp_affine_approx(
                        &affine,
                        &WarpAffine2d {
                            a: 10.0 / 9.0,
                            b: 0.0,
                            c: 0.0,
                            d: 10.0 / 9.0,
                            tx: -100.0 / 9.0,
                            ty: -50.0 / 9.0,
                            crop_fraction: 1.0,
                        },
                        1e-9,
                    );
                    let mapped = assert_warp_affine_covers_canvas(&affine, 100.0, 100.0);
                    // Exact, not over-zoomed: a shown corner lands exactly
                    // on the source boundary (src x = 100).
                    let max_src_x = mapped.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
                    assert!((max_src_x - 100.0).abs() < 1e-9, "minimal zoom touches the border: {max_src_x}");
                }
                WarpPreviewFraming::StabilizeCrop => {
                    // T2875 (web `withCrop`, plan.ts:181-185): the
                    // matrix stays at zoom 1 (tx = dx = -5, as
                    // stabilizeOnly) and the solved zoom 10/9 is
                    // carried inverted as cropFraction = 9/10.
                    assert_warp_affine_approx(
                        &affine,
                        &WarpAffine2d {
                            a: 1.0,
                            b: 0.0,
                            c: 0.0,
                            d: 1.0,
                            tx: -5.0,
                            ty: 0.0,
                            crop_fraction: 0.9,
                        },
                        1e-9,
                    );
                    // The full canvas is *not* covered (the right
                    // strip inverse-maps past src x = 100) — that
                    // strip is exactly what the clear removes.
                    // The centred crop rect (5..95, 5..95) is
                    // covered exactly: its right edge lands on
                    // the source boundary.
                    let inv = affine.inverse().expect("invertible");
                    let corners = [(5.0, 5.0), (95.0, 5.0), (95.0, 95.0), (5.0, 95.0)];
                    let mut max_src_x = f64::NEG_INFINITY;
                    for &(cx, cy) in &corners {
                        let (sx, sy) = inv.apply_forward(cx, cy);
                        assert!(
                            sx >= -1e-9 && sx <= 100.0 + 1e-9 && sy >= -1e-9 && sy <= 100.0 + 1e-9,
                            "crop-rect corner ({cx}, {cy}) inverse-maps outside the source: ({sx}, {sy})"
                        );
                        max_src_x = max_src_x.max(sx);
                    }
                    assert!((max_src_x - 100.0).abs() < 1e-9, "crop rect touches the border exactly: {max_src_x}");
                    let (past_x, _) = inv.apply_forward(100.0, 50.0);
                    assert!(past_x > 100.0, "outside the crop rect the source is past the border: {past_x}");
                }
                _ => unreachable!("loop spells both crop framings"),
            }
        }
        // Contrast: stabilizeOnly on the same stream keeps the
        // T2752 golden (tx = -5) and does NOT cover (src x = 105).
        let only = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            framing: WarpPreviewFraming::StabilizeOnly,
            ..Default::default()
        };
        let affine = warp_preview_transform(&motion, &only, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0)
            .expect("stabilizeOnly frame plans");
        assert_warp_affine_approx(
            &affine,
            &WarpAffine2d { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: -5.0, ty: 0.0, crop_fraction: 1.0 },
            1e-9,
        );
        let inv = affine.inverse().expect("invertible");
        let (src_x, _) = inv.apply_forward(100.0, 0.0);
        assert!(src_x > 100.0, "stabilizeOnly leaves the right border uncovered: src x {src_x}");
    }

    #[test]
    fn warp_preview_transform_crop_rotation_zoom_above_one_and_covers() {
        // Same stream as the T2752 rotation golden: raw rotation
        // [0, .1, .2, .3, .4], noMotion target .2, last-frame
        // delta rotation = -.2. For a square frame the required
        // zoom is |cos| + |sin| at .2 rad.
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.2 = 0.1;
        }
        let settings = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            framing: WarpPreviewFraming::StabilizeCropAutoScale,
            ..Default::default()
        };
        let affine = warp_preview_transform(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0)
            .expect("crop rotation frame plans");
        let zoom = affine.a.hypot(affine.c);
        let expected_zoom = 0.2_f64.cos() + 0.2_f64.sin();
        assert!(zoom > 1.0, "rotation needs a zoom above 1: {zoom}");
        assert!((zoom - expected_zoom).abs() < 1e-9, "zoom {zoom} vs closed form {expected_zoom}");
        assert_warp_affine_approx(
            &affine,
            &WarpAffine2d {
                a: 1.155_240,
                b: 0.234_179,
                c: -0.234_179,
                d: 1.155_240,
                tx: -19.470_917,
                ty: 3.946_950,
                crop_fraction: 1.0,
            },
            1e-4,
        );
        assert_warp_affine_covers_canvas(&affine, 100.0, 100.0);
        // T2875 (web `withCrop`, plan.ts:181-185): stabilizeCrop
        // plans the *same* delta at matrix zoom 1 — the T2752
        // rotation golden verbatim — with the solved zoom carried
        // inverted as crop_fraction, instead of the T2795
        // identical-zoomed-affine deviation.
        let crop_settings = WarpPreviewSettings {
            framing: WarpPreviewFraming::StabilizeCrop,
            ..settings
        };
        let crop_affine = warp_preview_transform(&motion, &crop_settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0)
            .expect("stabilizeCrop rotation frame plans");
        assert_warp_affine_approx(
            &crop_affine,
            &WarpAffine2d {
                a: 0.980_066_578,
                b: 0.198_669_331,
                c: -0.198_669_331,
                d: 0.980_066_578,
                tx: -8.936_795_5,
                ty: 10.930_137_6,
                crop_fraction: 1.0 / expected_zoom,
            },
            1e-4,
        );
        assert_ne!(crop_affine, affine, "crop framings must differ post-T2875: zoom vs crop-mask");
        let crop_scale = crop_affine.a.hypot(crop_affine.c);
        assert!((crop_scale - 1.0).abs() < 1e-12, "stabilizeCrop matrix zoom is 1: {crop_scale}");
        assert!(
            (crop_affine.crop_fraction * expected_zoom - 1.0).abs() < 1e-12,
            "crop_fraction is 1/zoom: {} * {expected_zoom}",
            crop_affine.crop_fraction
        );
    }

    #[test]
    fn warp_preview_transform_crop_less_smooth_more_extremes_monotonic() {
        // Raw x [0, 5, 10, 15, 20]; noMotion target 10, last-frame
        // delta dx = -10. Full-strength required zoom 50/40 = 1.25:
        // over the crop-less budget (1.05) but inside the
        // smooth-more budget (1.5).
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.0 = 5.0;
        }
        // Sanitiser: web clampPercent semantics with the 50 fallback.
        assert_eq!(warp_crop_less_smooth_more_percent(150.0), 100.0);
        assert_eq!(warp_crop_less_smooth_more_percent(-5.0), 0.0);
        assert_eq!(warp_crop_less_smooth_more_percent(f64::NAN), 50.0);
        assert_eq!(warp_crop_less_smooth_more_percent(-0.0), 0.0);
        // No finite zoom covers a translation past the half-extent.
        assert!(warp_required_zoom(-60.0, 0.0, 0.0, 0.0, 100.0, 100.0).is_infinite());

        for framing in [
            WarpPreviewFraming::StabilizeCrop,
            WarpPreviewFraming::StabilizeCropAutoScale,
        ] {
            let base = WarpPreviewSettings {
                result: WarpPreviewResult::NoMotion,
                framing,
                ..Default::default()
            };
            let less = WarpPreviewSettings { crop_less_smooth_more: 0.0, ..base };
            let more = WarpPreviewSettings { crop_less_smooth_more: 100.0, ..base };
            let affine_less = warp_preview_transform(&motion, &less, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0)
                .expect("crop-less frame plans");
            let affine_more = warp_preview_transform(&motion, &more, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0)
                .expect("smooth-more frame plans");
            // The centre displacement is the applied correction
            // magnitude: smaller at crop-less (smoothing traded
            // away), full at smooth-more.
            let disp_less = (affine_less.apply_forward(50.0, 50.0).0 - 50.0).abs();
            let disp_more = (affine_more.apply_forward(50.0, 50.0).0 - 50.0).abs();
            assert!(disp_less > 0.0 && disp_less < disp_more, "correction monotonic: {disp_less} < {disp_more}");
            match framing {
                WarpPreviewFraming::StabilizeCropAutoScale => {
                    // Pure translation: a == zoom. Crop-less is held to
                    // its 1.05 budget (strength gives way); smooth-more
                    // takes the full required 1.25 at strength 1.
                    assert!(affine_less.a > 1.0 && affine_less.a <= 1.05 + 1e-12, "crop-less zoom held to budget: {affine_less:?}");
                    assert!((affine_more.a - 1.25).abs() < 1e-9, "smooth-more zoom is the required 1.25: {affine_more:?}");
                    assert!(affine_less.a < affine_more.a, "zoom monotonic in cropLessSmoothMore");
                    assert_eq!(affine_less.crop_fraction, 1.0, "auto-scale never crops: {affine_less:?}");
                    assert_eq!(affine_more.crop_fraction, 1.0, "auto-scale never crops: {affine_more:?}");
                    // Displacement is zoom*strength*dx: 12.5 at smooth-more.
                    assert!((disp_more - 12.5).abs() < 1e-9, "smooth-more displacement is zoom*dx = 12.5: {disp_more}");
                    // Both still cover the canvas (reduced strength at
                    // crop-less is exactly what makes its zoom fit).
                    assert_warp_affine_covers_canvas(&affine_less, 100.0, 100.0);
                    assert_warp_affine_covers_canvas(&affine_more, 100.0, 100.0);
                }
                WarpPreviewFraming::StabilizeCrop => {
                    // T2875: the matrix stays at zoom 1 for both
                    // extremes (a == 1); the same solved zooms are
                    // carried inverted. Crop-less lands on the
                    // same dyadic strength as the plan-global
                    // golden (lo = 0.236328125, zoom
                    // 1.049610496104961), so its rect is the wider
                    // one; smooth-more crops to 0.8 = 1/1.25.
                    assert_eq!(affine_less.a, 1.0, "crop matrix zoom is 1: {affine_less:?}");
                    assert_eq!(affine_more.a, 1.0, "crop matrix zoom is 1: {affine_more:?}");
                    assert!(
                        (affine_less.crop_fraction - 1.0 / 1.049_610_496_104_961).abs() < 1e-12,
                        "crop-less cropFraction = 1/zoom_at_lo: {affine_less:?}"
                    );
                    assert!((affine_more.crop_fraction - 0.8).abs() < 1e-12, "smooth-more cropFraction = 1/1.25: {affine_more:?}");
                    assert!(affine_less.crop_fraction > affine_more.crop_fraction, "cropLessSmoothMore monotonic (inverted)");
                    // Displacement is strength*dx at zoom 1: full 10
                    // at smooth-more, traded down at crop-less.
                    assert!((disp_less - 2.363_281_25).abs() < 1e-12, "crop-less displacement is strength*dx: {disp_less}");
                    assert!((disp_more - 10.0).abs() < 1e-9, "smooth-more displacement is dx = 10: {disp_more}");
                    // The full canvas is not covered; the centred
                    // crop rect is (reduced strength + the rect
                    // are exactly what make it fit).
                    for affine in [&affine_less, &affine_more] {
                        let inv = affine.inverse().expect("invertible");
                        let (x0, x1, y0, y1) = warp_crop_rect_edges(100, 100, affine.crop_fraction);
                        for &(cx, cy) in &[(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
                            let (sx, sy) = inv.apply_forward(cx, cy);
                            assert!(
                                sx >= -1e-9 && sx <= 100.0 + 1e-9 && sy >= -1e-9 && sy <= 100.0 + 1e-9,
                                "crop-rect corner ({cx}, {cy}) inverse-maps outside the source: ({sx}, {sy}) ({affine:?})"
                            );
                        }
                    }
                }
                _ => unreachable!("loop spells both crop framings"),
            }
            // Out-of-range stored percents sanitize on read:
            // 150 plans identically to 100.
            let over = WarpPreviewSettings { crop_less_smooth_more: 150.0, ..base };
            let affine_over = warp_preview_transform(&motion, &over, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0)
                .expect("over-range frame plans");
            assert_eq!(affine_over, affine_more, "150 sanitizes to 100");
        }
    }

    #[test]
    fn warp_plan_global_solve_constant_dx_golden_and_scale_invariance() {
        // T2831: raw x [0, 2.5, 5, 7.5, 10], noMotion target 5, so
        // integer-frame deltas are [5, 2.5, 0, -2.5, -5].
        // required(s) = 50/(50-5s); at s=1 that is 10/9 <= the
        // default budget 1.275, so the global plan is (1, 10/9) —
        // the max over frames web takes (plan.ts:321-327).
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.0 = 2.5;
        }
        for framing in [
            WarpPreviewFraming::StabilizeCrop,
            WarpPreviewFraming::StabilizeCropAutoScale,
        ] {
            let settings = WarpPreviewSettings {
                result: WarpPreviewResult::NoMotion,
                framing,
                ..Default::default()
            };
            let solved = warp_plan_global_solve(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100)
                .expect("constant-dx analysis solves globally");
            assert_eq!(solved.strength, 1.0, "{framing:?} keeps full strength inside budget");
            assert!((solved.zoom - 10.0 / 9.0).abs() < 1e-12, "global zoom 10/9: {solved:?}");
            // Uniform shown-picture rescales are invariant when
            // motion is expressed in the same picture units: the
            // rescaled delta and the half-extent scale together
            // (200px shown of a 100px analysis keeps 10/9). The
            // same numeric motion over a HALVED analysis picture
            // is relatively twice as large, so zoom doubles its
            // excess: 50/(50-10) = 1.25 (delta*sx semantics).
            for (aw, ah, sw, sh, want_zoom) in [
                (100.0, 100.0, 200u32, 200u32, 10.0 / 9.0),
                (50.0, 50.0, 100, 100, 1.25),
            ] {
                let scaled = warp_plan_global_solve(&motion, &settings, 30.0, 0.0, aw, ah, sw, sh)
                    .expect("rescaled analysis solves globally");
                assert_eq!(scaled.strength, 1.0);
                assert!((scaled.zoom - want_zoom).abs() < 1e-12, "zoom {want_zoom}: {scaled:?}");
            }
        }
    }

    #[test]
    fn warp_preview_transform_global_is_pulse_free_with_golden_affines() {
        // T2831: same stream as the T2795 per-frame golden. The
        // global plan holds zoom 10/9 on EVERY frame (web: "so the
        // picture never pulses"); deltas [5, 2.5, 0, -2.5, -5] give
        // tx = zoom*dx - (zoom-1)*cx = zoom*dx - 50/9 =
        // [0, -25, -50, -75, -100]/9 (centre term included, as in
        // the T2795 golden tx=-100/9 at dx=-5) and the constant
        // ty = 50 - zoom*50 = -50/9.
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.0 = 2.5;
        }
        let settings = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            framing: WarpPreviewFraming::StabilizeCropAutoScale,
            ..Default::default()
        };
        let solved = warp_plan_global_solve(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100)
            .expect("global solve");
        let expected_tx = [0.0, -25.0 / 9.0, -50.0 / 9.0, -75.0 / 9.0, -100.0 / 9.0];
        for (i, &tx) in expected_tx.iter().enumerate() {
            let affine = warp_preview_transform_global(
                &motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, i as f64 / 30.0, solved,
            )
            .expect("global frame plans");
            assert_warp_affine_approx(
                &affine,
                &WarpAffine2d { a: 10.0 / 9.0, b: 0.0, c: 0.0, d: 10.0 / 9.0, tx, ty: -50.0 / 9.0, crop_fraction: 1.0 },
                1e-9,
            );
            assert_warp_affine_covers_canvas(&affine, 100.0, 100.0);
        }
        // Contrast: the retained per-frame fn still pulses on this
        // stream — identity at the middle frame (delta 0), zoomed
        // 10/9 at the ends. That behaviour is pinned by the T2795
        // tests and deliberately unchanged; the pane path no
        // longer uses it once `solved` is present.
        let mid = warp_preview_transform(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 2.0 / 30.0)
            .expect("per-frame middle plans");
        assert_warp_affine_approx(&mid, &WarpAffine2d::identity(), 1e-9);
        let first = warp_preview_transform(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 0.0)
            .expect("per-frame first plans");
        assert!((first.a - 10.0 / 9.0).abs() < 1e-9, "per-frame end zoom: {first:?}");
    }

    #[test]
    fn warp_plan_global_solve_budget_cap_binary_search_golden() {
        // T2831: raw x [0, 5, 10, 15, 20], noMotion target 10,
        // integer deltas [10, 5, 0, -5, -10]; required(s) =
        // 50/(50-10s), so required(1) = 1.25 (the T2795 fixture).
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.0 = 5.0;
        }
        assert!((warp_required_zoom(-10.0, 0.0, 0.0, 0.0, 100.0, 100.0) - 1.25).abs() < 1e-12);
        let base = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            framing: WarpPreviewFraming::StabilizeCropAutoScale,
            ..Default::default()
        };
        // Crop-less budget 1.05: required(1) = 1.25 overflows, so
        // web's 9-step search (plan.ts:171-177) lands on the dyadic
        // lo = 0.236328125 (mids .5/.25 too big, .125 fits, then
        // .1875/.21875/.234375 fit, .2421875/.23828125 too big,
        // .236328125 fits) with zoom 50/(50-10*lo) <= 1.05.
        let less = WarpPreviewSettings { crop_less_smooth_more: 0.0, ..base };
        let solved_less = warp_plan_global_solve(&motion, &less, 30.0, 0.0, 100.0, 100.0, 100, 100)
            .expect("crop-less global solve");
        assert_eq!(solved_less.strength, 0.236_328_125, "9-step binary-search lo: {solved_less:?}");
        assert!(
            (solved_less.zoom - 1.049_610_496_104_961).abs() < 1e-12,
            "zoom at lo held to the 1.05 budget: {solved_less:?}"
        );
        assert!(solved_less.zoom <= 1.05);
        // Pulse-free AND covering under the cap: every frame draws
        // at the same zoom (a == zoom for this pure translation),
        // which is >= each frame's own required zoom at the
        // solved strength (tight exactly at the extreme frames).
        for i in 0..5 {
            let affine = warp_preview_transform_global(
                &motion, &less, 30.0, 0.0, 100.0, 100.0, 100, 100, i as f64 / 30.0, solved_less,
            )
            .expect("crop-less global frame plans");
            assert!((affine.a - solved_less.zoom).abs() < 1e-12, "constant zoom frame {i}: {affine:?}");
            assert_warp_affine_covers_canvas(&affine, 100.0, 100.0);
        }
        // Smooth-more budget 1.5 and the default 1.275 both fit
        // the full required 1.25 at strength 1.
        for crop_less_smooth_more in [50.0, 100.0] {
            let settings = WarpPreviewSettings { crop_less_smooth_more, ..base };
            let solved = warp_plan_global_solve(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100)
                .expect("smooth-more global solve");
            assert_eq!(solved.strength, 1.0, "cropLessSmoothMore {crop_less_smooth_more}");
            assert!((solved.zoom - 1.25).abs() < 1e-12, "full required zoom: {solved:?}");
        }
    }

    #[test]
    fn warp_plan_global_solve_infinite_required_searches_strength_down_per_web() {
        // T2831 infinity semantics, read off web (plan.ts:296-327):
        // a delta past the half-extent has NO finite covering zoom
        // (closed form INFINITY; web `frameZoom` caps its probe
        // search at hi=4, which never binds under a <=1.5 budget),
        // so `buildPlan` binary-searches strength down instead of
        // declining. Global None is reserved for malformed/subset
        // inputs (next test), exactly as the per-frame T2795 solve.
        //
        // dx 60/step: raw [0, 60, 120, 180, 240], noMotion target
        // 120, deltas [120, 60, 0, -60, -120]. required(1) is
        // infinite; required(s) = 50/(50-120s) once finite. The
        // 9-step search against the default budget 1.275 lands on
        // lo = 0.08984375 (mids .5/.25/.125 too big, .0625 fits,
        // .09375 too big, .078125/.0859375 fit, .08984375 fits,
        // .091796875 too big; zoom 50/(50-120*lo)).
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.0 = 60.0;
        }
        assert!(warp_required_zoom(-120.0, 0.0, 0.0, 0.0, 100.0, 100.0).is_infinite());
        let settings = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            framing: WarpPreviewFraming::StabilizeCropAutoScale,
            ..Default::default()
        };
        let solved = warp_plan_global_solve(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100)
            .expect("infinite-at-strength-1 still solves (web semantics)");
        assert_eq!(solved.strength, 0.089_843_75, "binary-search lo: {solved:?}");
        assert!(
            (solved.zoom - 1.274_900_398_406_374_5).abs() < 1e-12,
            "zoom at lo: {solved:?}"
        );
        assert!(solved.zoom <= 1.275, "held to the default budget");
        // Astronomical deltas (100000/step, max |delta| 200000):
        // even the smallest probed strength 1/512 leaves
        // 200000/512 = 390.625px past the 50px half-extent, so lo
        // never leaves 0 and web's requiredZoom(0) = 1 gives the
        // (0, 1) plan — strength to zero, not None.
        let mut huge = test_warp_zero_motion(5);
        for sample in huge.iter_mut().skip(1) {
            sample.0 = 100_000.0;
        }
        let solved_huge = warp_plan_global_solve(&huge, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100)
            .expect("astronomical deltas solve to strength 0 per web");
        assert_eq!(solved_huge, WarpPlanGlobal { strength: 0.0, zoom: 1.0 });
        for i in 0..5 {
            let affine = warp_preview_transform_global(
                &huge, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, i as f64 / 30.0, solved_huge,
            )
            .expect("strength-0 global frame plans");
            assert_warp_affine_approx(&affine, &WarpAffine2d::identity(), 1e-9);
        }
    }

    #[test]
    fn warp_plan_global_solve_stabilize_only_unit_and_transform_byte_identical() {
        // T2831: stabilizeOnly is web's untouched base plan
        // (strength 1, zoom 1) and its global affine is
        // byte-identical to the per-frame fn's — the T2752 goldens
        // above (which call the per-frame fn directly) are
        // unchanged by construction, pinned here frame-by-frame on
        // the rotation stream of the T2752 golden.
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.2 = 0.1;
        }
        let settings = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            framing: WarpPreviewFraming::StabilizeOnly,
            ..Default::default()
        };
        let solved = warp_plan_global_solve(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100)
            .expect("stabilizeOnly unit plan");
        assert_eq!(solved, WarpPlanGlobal { strength: 1.0, zoom: 1.0 });
        for i in 0..5 {
            let t = i as f64 / 30.0;
            let per_frame = warp_preview_transform(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, t);
            let global = warp_preview_transform_global(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, t, solved);
            assert_eq!(global, per_frame, "stabilizeOnly frame {i} byte-identical");
        }
    }

    #[test]
    fn warp_analysis_effective_solve_wiring_transform_at_and_fallback() {
        // T2831 wiring: `new` leaves `solved` None (per-frame
        // fallback in transform_at); `effective_warp_analysis`
        // stores the global solve and transform_at then plans
        // globally (middle frame zoomed, where the per-frame fn
        // pulses to identity on this stream).
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.0 = 2.5;
        }
        let settings = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            framing: WarpPreviewFraming::StabilizeCropAutoScale,
            ..Default::default()
        };
        let data = test_warp_analysis(motion, settings);
        assert_eq!(data.solved, None, "new() leaves the solve unset");
        let unsolved_mid = data.transform_at(100, 100, 2.0 / 30.0).expect("unsolved plans per-frame");
        assert_warp_affine_approx(&unsolved_mid, &WarpAffine2d::identity(), 1e-9);

        let effective = effective_warp_analysis(Some(data.clone())).expect("valid analysis");
        let solved = effective.solved.expect("effective stores the global solve");
        assert_eq!(solved.strength, 1.0);
        assert!((solved.zoom - 10.0 / 9.0).abs() < 1e-12, "stored solve: {solved:?}");
        let global_mid = effective.transform_at(100, 100, 2.0 / 30.0).expect("solved plans globally");
        assert!((global_mid.a - 10.0 / 9.0).abs() < 1e-12, "global zoom at mid frame: {global_mid:?}");

        // Fingerprint: `solved` is a deterministic cache of the
        // hashed inputs, so it adds no hash input — solved and
        // unsolved spellings of the same analysis fingerprint alike.
        assert_eq!(
            warp_analysis_fingerprint_local(Some(&effective)),
            warp_analysis_fingerprint_local(Some(&data)),
            "solved excluded from the fingerprint"
        );
        // A stale/hand-written solve is never trusted: effective
        // always recomputes from the sanitised motion/settings.
        let mut poisoned = effective.clone();
        poisoned.solved = Some(WarpPlanGlobal { strength: 0.123, zoom: 1.4 });
        let recomputed = effective_warp_analysis(Some(poisoned)).expect("valid analysis");
        let recomputed_solved = recomputed.solved.expect("recomputed solve");
        assert_eq!(recomputed_solved.strength, 1.0, "stale solve overwritten: {recomputed_solved:?}");
        assert!((recomputed_solved.zoom - 10.0 / 9.0).abs() < 1e-12);
        assert_eq!(recomputed, effective, "recompute is deterministic");
    }

    #[test]
    fn warp_plan_global_solve_and_global_transform_none_cases() {
        // T2831: None is for malformed inputs / the subset boundary
        // only (infinite required zoom searches strength down —
        // previous test). The global transform additionally
        // declines a malformed caller-supplied pair.
        let motion = test_warp_constant_dx_motion();
        let base = WarpPreviewSettings::default();
        assert_eq!(warp_plan_global_solve(&[], &base, 30.0, 0.0, 100.0, 100.0, 100, 100), None, "empty motion");
        for settings in [
            WarpPreviewSettings { method: WarpPreviewMethod::Perspective, ..base },
            WarpPreviewSettings { rolling_shutter: WarpPreviewRollingShutter::Automatic, ..base },
            WarpPreviewSettings { rolling_shutter: WarpPreviewRollingShutter::Enhanced, ..base },
            WarpPreviewSettings { framing: WarpPreviewFraming::SynthesizeEdges, ..base },
        ] {
            assert_eq!(
                warp_plan_global_solve(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100),
                None,
                "{settings:?} is outside the subset"
            );
        }
        let mut nan_motion = test_warp_constant_dx_motion();
        nan_motion[2].4 = f64::NAN;
        assert_eq!(
            warp_plan_global_solve(&nan_motion, &base, 30.0, 0.0, 100.0, 100.0, 100, 100),
            None,
            "non-finite component"
        );
        for fps in [0.0, -30.0, f64::NAN, f64::INFINITY, 1001.0] {
            assert_eq!(
                warp_plan_global_solve(&motion, &base, fps, 0.0, 100.0, 100.0, 100, 100),
                None,
                "fps {fps}"
            );
        }
        assert_eq!(warp_plan_global_solve(&motion, &base, 30.0, 0.0, 0.0, 100.0, 100, 100), None, "zero analysis width");
        assert_eq!(warp_plan_global_solve(&motion, &base, 30.0, 0.0, 100.0, 100.0, 0, 100), None, "zero shown width");
        assert_eq!(warp_plan_global_solve(&motion, &base, 30.0, f64::NAN, 100.0, 100.0, 100, 100), None, "non-finite start_time");
        // Malformed caller-supplied pairs decline in the transform;
        // a sub-1 zoom floors to 1 (web `withCrop`) instead.
        let crop_settings = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            framing: WarpPreviewFraming::StabilizeCropAutoScale,
            ..base
        };
        for solved in [
            WarpPlanGlobal { strength: f64::NAN, zoom: 1.0 },
            WarpPlanGlobal { strength: 1.0, zoom: f64::INFINITY },
            WarpPlanGlobal { strength: -0.5, zoom: 1.0 },
        ] {
            assert_eq!(
                warp_preview_transform_global(&motion, &crop_settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0, solved),
                None,
                "malformed solved {solved:?}"
            );
        }
        let floored = warp_preview_transform_global(
            &motion, &crop_settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0,
            WarpPlanGlobal { strength: 1.0, zoom: 0.5 },
        );
        let unit = warp_preview_transform_global(
            &motion, &crop_settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0,
            WarpPlanGlobal { strength: 1.0, zoom: 1.0 },
        );
        assert_eq!(floored, unit, "zoom < 1 floors to 1 (web withCrop)");
        assert!(floored.is_some());
    }

    #[test]
    fn warp_preview_transform_subset_boundary_none_cases() {
        let motion = test_warp_constant_dx_motion();
        let base = WarpPreviewSettings::default();
        let plan = |settings: &WarpPreviewSettings, motion: &[WarpMotionSample]| {
            warp_preview_transform(motion, settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 2.0 / 30.0)
        };
        // Settings-driven boundary: perspective method, rolling
        // shutter readout (shear rows), synthesize-edges framing.
        for settings in [
            WarpPreviewSettings { method: WarpPreviewMethod::Perspective, ..base },
            WarpPreviewSettings { rolling_shutter: WarpPreviewRollingShutter::Automatic, ..base },
            WarpPreviewSettings { rolling_shutter: WarpPreviewRollingShutter::Enhanced, ..base },
            WarpPreviewSettings { framing: WarpPreviewFraming::SynthesizeEdges, ..base },
        ] {
            assert_eq!(plan(&settings, &motion), None, "{settings:?} is outside the subset");
        }
        // Crop framings pass the gate and plan with the T2795
        // crop-budget solve: a transform still plans.
        for framing in [
            WarpPreviewFraming::StabilizeOnly,
            WarpPreviewFraming::StabilizeCrop,
            WarpPreviewFraming::StabilizeCropAutoScale,
        ] {
            let settings = WarpPreviewSettings { framing, ..base };
            assert!(plan(&settings, &motion).is_some(), "{framing:?} plans (crop solve)");
        }
        // Coverage: more than 1.5 analysed frames outside -> None,
        // within 1.5 frames -> clamped to the end frames (web frameAt).
        assert_eq!(
            warp_preview_transform(&motion, &base, 30.0, 0.0, 100.0, 100.0, 100, 100, 6.0 / 30.0),
            None,
            "f=6 is >1.5 frames past the last (f=4)"
        );
        assert_eq!(
            warp_preview_transform(&motion, &base, 30.0, 0.0, 100.0, 100.0, 100, 100, -2.0 / 30.0),
            None,
            "f=-2 is >1.5 frames before the first"
        );
        assert!(
            warp_preview_transform(&test_warp_zero_motion(5), &base, 30.0, 0.0, 100.0, 100.0, 100, 100, -1.0 / 30.0).is_some(),
            "f=-1 clamps to frame 0"
        );
        assert!(
            warp_preview_transform(&test_warp_zero_motion(5), &base, 30.0, 0.0, 100.0, 100.0, 100, 100, 5.0 / 30.0).is_some(),
            "f=5 (n-1+1) clamps to the last frame"
        );
        // Malformed inputs.
        assert_eq!(plan(&base, &[]), None, "empty motion");
        let mut nan_motion = test_warp_constant_dx_motion();
        nan_motion[2].4 = f64::NAN; // perspective component: still malformed
        assert_eq!(plan(&base, &nan_motion), None, "non-finite component");
        for fps in [0.0, -30.0, f64::NAN, f64::INFINITY, 1001.0] {
            assert_eq!(
                warp_preview_transform(&motion, &base, fps, 0.0, 100.0, 100.0, 100, 100, 0.0),
                None,
                "fps {fps}"
            );
        }
        assert_eq!(
            warp_preview_transform(&motion, &base, 30.0, 0.0, 100.0, 100.0, 0, 100, 0.0),
            None,
            "zero source width"
        );
        assert_eq!(
            warp_preview_transform(&motion, &base, 30.0, 0.0, 0.0, 100.0, 100, 100, 0.0),
            None,
            "zero analysis width"
        );
        assert_eq!(
            warp_preview_transform(&motion, &base, 30.0, f64::NAN, 100.0, 100.0, 100, 100, 0.0),
            None,
            "non-finite start_time"
        );
        // Inconsistent carrier: frame_count must match the tuples.
        let mut inconsistent = test_warp_analysis(motion.clone(), base);
        inconsistent.frame_count += 1;
        assert_eq!(inconsistent.transform_at(100, 100, 0.0), None);
    }

    #[test]
    fn warp_analysis_fingerprint_and_effective_sanitising() {
        let analysis = test_warp_analysis(test_warp_constant_dx_motion(), WarpPreviewSettings::default());
        let fp = warp_analysis_fingerprint_local(Some(&analysis));
        assert_ne!(fp, 0, "valid analysis fingerprints nonzero");
        assert_eq!(warp_analysis_fingerprint_local(None), 0);
        // T2831: effective now also stores the plan-global solve
        // (recomputed from the sanitised data, in the analysis
        // picture) — the expected value differs from the raw input
        // clone exactly by `solved`. The solve's own constants are
        // pinned in the global-solve tests above; here it is the
        // sanitising/equality contract that is pinned.
        let mut expected_effective = analysis.clone();
        expected_effective.solved = warp_plan_global_solve(
            &analysis.motion,
            &analysis.settings,
            analysis.fps,
            analysis.start_time,
            analysis.width,
            analysis.height,
            100,
            100,
        );
        assert!(expected_effective.solved.is_some());
        assert_eq!(
            effective_warp_analysis(Some(analysis.clone())),
            Some(expected_effective)
        );

        // Malformed: frame_count disagrees with the tuples.
        let mut bad = analysis.clone();
        bad.frame_count = 99;
        assert_eq!(effective_warp_analysis(Some(bad.clone())), None);
        assert_eq!(warp_analysis_fingerprint_local(Some(&bad)), 0);
        // Subset-unsupported settings sanitise away entirely.
        let mut persp = analysis.clone();
        persp.settings.method = WarpPreviewMethod::Perspective;
        assert_eq!(effective_warp_analysis(Some(persp.clone())), None);
        assert_eq!(warp_analysis_fingerprint_local(Some(&persp)), 0);
        // Non-finite motion component.
        let mut nan_motion = test_warp_constant_dx_motion();
        nan_motion[1].6 = f64::INFINITY; // shear component
        let nan_data = test_warp_analysis(nan_motion, WarpPreviewSettings::default());
        assert_eq!(effective_warp_analysis(Some(nan_data)), None);

        // Sanitised equivalences share the fingerprint: clamped
        // smoothness spellings, NaN smoothness (web fallback 50),
        // and -0.0 motion components.
        let mut clamped = analysis.clone();
        clamped.settings.smoothness = 150.0;
        let mut at_cap = analysis.clone();
        at_cap.settings.smoothness = 100.0;
        assert_eq!(
            warp_analysis_fingerprint_local(Some(&clamped)),
            warp_analysis_fingerprint_local(Some(&at_cap))
        );
        let mut nan_smooth = analysis.clone();
        nan_smooth.settings.smoothness = f64::NAN;
        let mut default_smooth = analysis.clone();
        default_smooth.settings.smoothness = 50.0;
        assert_eq!(
            warp_analysis_fingerprint_local(Some(&nan_smooth)),
            warp_analysis_fingerprint_local(Some(&default_smooth))
        );
        let mut neg_zero = analysis.clone();
        neg_zero.motion[0].0 = -0.0;
        assert_eq!(
            warp_analysis_fingerprint_local(Some(&neg_zero)),
            warp_analysis_fingerprint_local(Some(&analysis))
        );
        // T2795: cropLessSmoothMore feeds the fingerprint through
        // the same sanitiser — clamped/NaN spellings share it, a
        // different in-range value does not, and the effective
        // analysis stores the sanitised percent.
        let mut clamped_crop = analysis.clone();
        clamped_crop.settings.crop_less_smooth_more = 150.0;
        let mut at_crop_cap = analysis.clone();
        at_crop_cap.settings.crop_less_smooth_more = 100.0;
        assert_eq!(
            warp_analysis_fingerprint_local(Some(&clamped_crop)),
            warp_analysis_fingerprint_local(Some(&at_crop_cap))
        );
        assert_eq!(
            effective_warp_analysis(Some(clamped_crop)).expect("valid analysis").settings.crop_less_smooth_more,
            100.0
        );
        let mut nan_crop = analysis.clone();
        nan_crop.settings.crop_less_smooth_more = f64::NAN;
        assert_eq!(
            warp_analysis_fingerprint_local(Some(&nan_crop)),
            warp_analysis_fingerprint_local(Some(&default_smooth))
        );
        let mut other_crop = analysis.clone();
        other_crop.settings.crop_less_smooth_more = 20.0;
        assert_ne!(warp_analysis_fingerprint_local(Some(&other_crop)), fp);
        // A different motion stream fingerprints differently.
        let mut moved = analysis.clone();
        moved.motion[3].0 = 3.0;
        assert_ne!(warp_analysis_fingerprint_local(Some(&moved)), fp);
    }

    #[test]
    fn apply_affine_warp_rgba_identity_is_byte_identical_and_bad_inputs_untouched() {
        let original: Vec<u8> = (0u8..24).collect();
        let mut frame = original.clone();
        assert!(apply_affine_warp_rgba(&mut frame, 3, 2, &WarpAffine2d::identity()));
        assert_eq!(frame, original, "identity warp is byte-identical");

        let shift = WarpAffine2d { tx: 1.0, ..WarpAffine2d::identity() };
        let mut short = vec![9u8; 4];
        assert!(!apply_affine_warp_rgba(&mut short, 2, 1, &shift), "short buffer rejected");
        assert_eq!(short, vec![9u8; 4], "rejected warp mutates nothing");
        let mut frame = original.clone();
        assert!(!apply_affine_warp_rgba(&mut frame, 0, 2, &shift), "zero width rejected");
        assert_eq!(frame, original);
        let singular = WarpAffine2d { a: 0.0, b: 0.0, c: 0.0, d: 0.0, tx: 0.0, ty: 0.0, crop_fraction: 1.0 };
        assert!(!apply_affine_warp_rgba(&mut frame, 3, 2, &singular), "singular rejected");
        assert_eq!(frame, original);
        let nan_affine = WarpAffine2d { tx: f64::NAN, ..WarpAffine2d::identity() };
        assert!(!apply_affine_warp_rgba(&mut frame, 3, 2, &nan_affine), "non-finite rejected");
        assert_eq!(frame, original);
        // The plan's identity (static motion) also applies byte-identically.
        let planned = test_warp_analysis(test_warp_zero_motion(3), WarpPreviewSettings::default())
            .transform_at(3, 2, 1.0 / 30.0)
            .expect("static plans");
        assert!(apply_affine_warp_rgba(&mut frame, 3, 2, &planned));
        assert_eq!(frame, original);
    }

    #[test]
    fn apply_affine_warp_rgba_translation_shifts_and_clears_to_transparent() {
        let px = |r: u8| [r, 0, 0, 255];
        let src: Vec<u8> = [px(10), px(20), px(30), px(40)].concat();
        // Forward +1x: shown pixel x samples source x-1; x=0 uncovers.
        let mut frame = src.clone();
        let right = WarpAffine2d { tx: 1.0, ..WarpAffine2d::identity() };
        assert!(apply_affine_warp_rgba(&mut frame, 4, 1, &right));
        let expected: Vec<u8> = [[0, 0, 0, 0], px(10), px(20), px(30)].concat();
        assert_eq!(frame, expected, "shift right by one, left edge transparent");
        // Forward -1x: samples source x+1; the right edge uncovers.
        let mut frame = src.clone();
        let left = WarpAffine2d { tx: -1.0, ..WarpAffine2d::identity() };
        assert!(apply_affine_warp_rgba(&mut frame, 4, 1, &left));
        let expected: Vec<u8> = [px(20), px(30), px(40), [0, 0, 0, 0]].concat();
        assert_eq!(frame, expected, "shift left by one, right edge transparent");
        // Fractional translation bilinear-blends (halfway between px10/px20).
        let mut frame = src.clone();
        let half = WarpAffine2d { tx: 0.5, ..WarpAffine2d::identity() };
        assert!(apply_affine_warp_rgba(&mut frame, 4, 1, &half));
        assert_eq!(&frame[4..8], &px(15)[..], "dst x=1 blends src 0/1 fifty-fifty");
        // dst x=0 samples src x=-0.5: only the src-0 tap (weight 1/2)
        // lands; the outside tap contributes transparent black, so
        // the pixel is the src-0 colour/alpha halved.
        assert_eq!(&frame[0..4], &[5, 0, 0, 128], "dst x=0 half-covered edge pixel");
    }

    #[test]
    fn apply_affine_warp_rgba_quarter_turn_rotation_fixture() {
        // 90-degree rotation about the 2x2 centre (pixel coords):
        // forward (x, y) -> (y, 1 - x). Source [[A, B], [C, D]]
        // shows as [[B, D], [A, C]].
        let px = |r: u8| [r, 0, 0, 255];
        let src: Vec<u8> = [px(10), px(20), px(30), px(40)].concat();
        let affine = WarpAffine2d { a: 0.0, b: 1.0, c: -1.0, d: 0.0, tx: 0.0, ty: 1.0, crop_fraction: 1.0 };
        let mut frame = src.clone();
        assert!(apply_affine_warp_rgba(&mut frame, 2, 2, &affine));
        let expected: Vec<u8> = [px(20), px(40), px(10), px(30)].concat();
        assert_eq!(frame, expected, "quarter turn rearranges the fixture exactly");
    }

    #[test]
    fn warp_crop_rect_geometry_table() {
        // T2875: centred rect edges `(x0, x1, y0, y1)` and the kept
        // pixel ranges under the pixel-centre rule (web CPU
        // `render-cpu.ts:58-67`: keep iff `x0 <= x+0.5 <= x1` and
        // `y0 <= y+0.5 <= y1`, edges inclusive). Ranges are first
        // ..= last kept index on a mid-frame row/column, with the
        // kept *count* pinned too (contiguity).
        struct Case {
            width: u32,
            height: u32,
            crop: f64,
            edges: (f64, f64, f64, f64),
            kept_x: Option<(u32, u32)>,
            kept_y: Option<(u32, u32)>,
        }
        let cases = [
            // No crop (and the >1 clamp web CPU applies): full rect.
            Case { width: 100, height: 100, crop: 1.0, edges: (0.0, 100.0, 0.0, 100.0), kept_x: Some((0, 99)), kept_y: Some((0, 99)) },
            Case { width: 100, height: 100, crop: 2.0, edges: (0.0, 100.0, 0.0, 100.0), kept_x: Some((0, 99)), kept_y: Some((0, 99)) },
            // 0.9 of 100: edges at whole pixels; centres 5.5..94.5 kept (90 px).
            Case { width: 100, height: 100, crop: 0.9, edges: (5.0, 95.0, 5.0, 95.0), kept_x: Some((5, 94)), kept_y: Some((5, 94)) },
            // Anisotropic: y edges land exactly on pixel centres
            // (12.5 / 37.5) — inclusive, so rows 12 and 37 survive.
            Case { width: 100, height: 50, crop: 0.5, edges: (25.0, 75.0, 12.5, 37.5), kept_x: Some((25, 74)), kept_y: Some((12, 37)) },
            // Sub-pixel margins: every centre (0.5..9.5) lies inside
            // [0.5, 9.5] (its own edge centres included) — nothing clears.
            Case { width: 10, height: 10, crop: 0.9, edges: (0.5, 9.5, 0.5, 9.5), kept_x: Some((0, 9)), kept_y: Some((0, 9)) },
            // Half of 4x4: centres 1.5/2.5 kept, 0.5/3.5 cleared (2 px).
            Case { width: 4, height: 4, crop: 0.5, edges: (1.0, 3.0, 1.0, 3.0), kept_x: Some((1, 2)), kept_y: Some((1, 2)) },
            // Zero fraction (not plan-producible): the rect collapses
            // to the single point 50 and no half-integer centre hits it.
            Case { width: 100, height: 100, crop: 0.0, edges: (50.0, 50.0, 50.0, 50.0), kept_x: None, kept_y: None },
        ];
        for case in &cases {
            let got = warp_crop_rect_edges(case.width, case.height, case.crop);
            for (name, g, want) in [
                ("x0", got.0, case.edges.0),
                ("x1", got.1, case.edges.1),
                ("y0", got.2, case.edges.2),
                ("y1", got.3, case.edges.3),
            ] {
                assert!((g - want).abs() < 1e-12, "{name}: got {g}, want {want} ({}x{} crop {})", case.width, case.height, case.crop);
            }
            let kept_xs: Vec<u32> = (0..case.width)
                .filter(|&x| warp_crop_keeps_pixel(x, case.height / 2, case.width, case.height, case.crop))
                .collect();
            let kept_ys: Vec<u32> = (0..case.height)
                .filter(|&y| warp_crop_keeps_pixel(case.width / 2, y, case.width, case.height, case.crop))
                .collect();
            for (axis, kept, want) in [
                ("x", &kept_xs, case.kept_x),
                ("y", &kept_ys, case.kept_y),
            ] {
                match want {
                    Some((first, last)) => {
                        assert_eq!(kept.first().copied(), Some(first), "{axis} first kept ({}x{} crop {})", case.width, case.height, case.crop);
                        assert_eq!(kept.last().copied(), Some(last), "{axis} last kept ({}x{} crop {})", case.width, case.height, case.crop);
                        assert_eq!(kept.len() as u32, last - first + 1, "{axis} kept count contiguous ({}x{} crop {})", case.width, case.height, case.crop);
                    }
                    None => assert!(kept.is_empty(), "{axis} keeps nothing ({}x{} crop {})", case.width, case.height, case.crop),
                }
            }
        }
    }

    #[test]
    fn warp_stabilize_crop_identity_motion_crop_fraction_one_and_byte_identical() {
        // T2875: zero motion -> required zoom 1 -> cropFraction
        // 1/1 = 1 (web `withCrop` floors z at 1, `plan.ts:182-184`),
        // so a stabilizeCrop identity is the plain identity affine
        // and applying it touches no byte — on both the per-frame
        // and plan-global paths, at every budget extreme.
        let motion = test_warp_zero_motion(5);
        let mut planned = None;
        for crop_less_smooth_more in [0.0, 50.0, 100.0] {
            let settings = WarpPreviewSettings {
                result: WarpPreviewResult::NoMotion,
                framing: WarpPreviewFraming::StabilizeCrop,
                crop_less_smooth_more,
                ..Default::default()
            };
            let affine = warp_preview_transform(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 2.0 / 30.0)
                .expect("static stabilizeCrop frame plans");
            assert_eq!(affine.crop_fraction, 1.0, "identity motion: no crop at budget {crop_less_smooth_more}");
            assert!(affine.is_identity(), "identity motion plans the identity: {affine:?}");
            assert_warp_affine_approx(&affine, &WarpAffine2d::identity(), 1e-9);
            let solved = warp_plan_global_solve(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100)
                .expect("static stabilizeCrop solves globally");
            assert_eq!(solved, WarpPlanGlobal { strength: 1.0, zoom: 1.0 });
            let global = warp_preview_transform_global(
                &motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 2.0 / 30.0, solved,
            )
            .expect("static stabilizeCrop global frame plans");
            assert_eq!(global.crop_fraction, 1.0, "global identity motion: no crop");
            assert_warp_affine_approx(&global, &WarpAffine2d::identity(), 1e-9);
            planned = Some(affine);
        }
        let original: Vec<u8> = (0u8..24).collect();
        let mut frame = original.clone();
        assert!(apply_affine_warp_rgba(&mut frame, 3, 2, &planned.expect("planned above")));
        assert_eq!(frame, original, "stabilizeCrop identity applies byte-identically (no clear)");
    }

    #[test]
    fn warp_stabilize_crop_translation_golden_clears_outside_rect_centre_preserved() {
        // T2875 golden: raw x [0, 2.5, 5, 7.5, 10], noMotion target
        // 5, last-frame delta dx = -5 on 100x100. Solved zoom 10/9
        // is realised web-style (`plan.ts:181-185`): zoom-1 matrix
        // (tx = -5, exactly the stabilizeOnly translation) plus
        // crop_fraction = 9/10 — then the raster clear removes
        // everything outside the centred rect (5..95 both axes).
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.0 = 2.5;
        }
        let settings = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            framing: WarpPreviewFraming::StabilizeCrop,
            ..Default::default()
        };
        let affine = warp_preview_transform(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0)
            .expect("stabilizeCrop translation plans");
        assert_warp_affine_approx(
            &affine,
            &WarpAffine2d { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: -5.0, ty: 0.0, crop_fraction: 0.9 },
            1e-9,
        );
        // The geometric inverse drops the crop channel (the mask
        // lives in the forward shown picture).
        assert_eq!(affine.inverse().expect("invertible").crop_fraction, 1.0, "inverse is geometry-only");

        // Source pixel (x, y) = [x, y, 128, 255]; the tx=-5 warp
        // samples source (x+5, y) exactly (integer taps), so every
        // kept pixel below is an exact source colour.
        let mut frame: Vec<u8> = Vec::with_capacity(100 * 100 * 4);
        for y in 0..100u8 {
            for x in 0..100u8 {
                frame.extend([x, y, 128, 255]);
            }
        }
        assert!(apply_affine_warp_rgba(&mut frame, 100, 100, &affine));
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let o = (y * 100 + x) * 4;
            [frame[o], frame[o + 1], frame[o + 2], frame[o + 3]]
        };
        let clear = [0, 0, 0, 0];
        // Corners and the strips just outside the rect: hard-clear.
        for &(x, y) in &[(0usize, 0usize), (99, 0), (0, 99), (99, 99), (4, 50), (95, 50), (50, 4), (50, 95)] {
            assert_eq!(pixel(x, y), clear, "pixel ({x}, {y}) outside the crop rect clears to transparent");
        }
        // Just inside each edge, and the centre: warped values survive.
        assert_eq!(pixel(5, 50), [10, 50, 128, 255], "left crop edge kept (samples src x=10)");
        assert_eq!(pixel(94, 50), [99, 50, 128, 255], "right crop edge kept (samples src x=99)");
        assert_eq!(pixel(50, 5), [55, 5, 128, 255], "top crop edge kept");
        assert_eq!(pixel(50, 94), [55, 94, 128, 255], "bottom crop edge kept");
        assert_eq!(pixel(50, 50), [55, 50, 128, 255], "centre preserved (samples src x=55)");
    }

    #[test]
    fn warp_preview_transform_global_stabilize_crop_zoom_one_matrix_constant_crop_fraction() {
        // T2875 on the pane's plan-global path: the solved pair is
        // (strength 1, z = 10/9) for every frame (T2831), and the
        // crop split turns it into a zoom-1 matrix with a constant
        // crop_fraction 0.9 — tx tracks the raw delta [5 .. -5]
        // unmagnified. (The auto-scale sibling of this golden,
        // zoom 10/9 in the matrix, is pinned by
        // `warp_preview_transform_global_is_pulse_free_with_golden_affines`.)
        let mut motion = test_warp_zero_motion(5);
        for sample in motion.iter_mut().skip(1) {
            sample.0 = 2.5;
        }
        let settings = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            framing: WarpPreviewFraming::StabilizeCrop,
            ..Default::default()
        };
        let solved = warp_plan_global_solve(&motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100)
            .expect("constant-dx stabilizeCrop solves globally");
        assert_eq!(solved.strength, 1.0);
        assert!((solved.zoom - 10.0 / 9.0).abs() < 1e-12, "solved z stays the pre-split zoom: {solved:?}");
        let expected_tx = [5.0, 2.5, 0.0, -2.5, -5.0];
        for (i, &tx) in expected_tx.iter().enumerate() {
            let affine = warp_preview_transform_global(
                &motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, i as f64 / 30.0, solved,
            )
            .expect("global stabilizeCrop frame plans");
            assert_warp_affine_approx(
                &affine,
                &WarpAffine2d { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx, ty: 0.0, crop_fraction: 0.9 },
                1e-9,
            );
        }
        // A sub-1 caller-supplied zoom floors to 1 before the
        // split (web `withCrop`, `plan.ts:182`): crop_fraction 1.
        let floored = warp_preview_transform_global(
            &motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0,
            WarpPlanGlobal { strength: 1.0, zoom: 0.5 },
        )
        .expect("floored zoom plans");
        let unit = warp_preview_transform_global(
            &motion, &settings, 30.0, 0.0, 100.0, 100.0, 100, 100, 4.0 / 30.0,
            WarpPlanGlobal { strength: 1.0, zoom: 1.0 },
        )
        .expect("unit zoom plans");
        assert_eq!(floored, unit, "zoom < 1 floors to 1 before the crop split");
        assert_eq!(floored.crop_fraction, 1.0, "floored z crops nothing");
    }

    #[test]
    fn apply_affine_warp_rgba_identity_matrix_with_crop_fraction_still_clears() {
        // T2875: the identity fast path requires crop_fraction 1
        // (`is_identity` is field-for-field) — an identity matrix
        // carrying a crop still runs the warp + clear.
        let solid: Vec<u8> = [10, 20, 30, 255].repeat(16);
        let cropped = WarpAffine2d { crop_fraction: 0.5, ..WarpAffine2d::identity() };
        assert!(!cropped.is_identity(), "identity matrix + crop is not identity");
        let mut frame = solid.clone();
        assert!(apply_affine_warp_rgba(&mut frame, 4, 4, &cropped));
        // Geometry table: 0.5 of 4x4 keeps only the centre 2x2.
        let mut expected: Vec<u8> = Vec::with_capacity(64);
        for y in 0..4 {
            for x in 0..4 {
                if (1..=2).contains(&x) && (1..=2).contains(&y) {
                    expected.extend([10, 20, 30, 255]);
                } else {
                    expected.extend([0, 0, 0, 0]);
                }
            }
        }
        assert_eq!(frame, expected, "identity warp + crop clear keeps only the centre 2x2");
        // crop_fraction > 1 clears nothing (web CPU clamp,
        // `render-cpu.ts:58`): the identity-geometry warp is a copy.
        let over = WarpAffine2d { crop_fraction: 1.5, ..WarpAffine2d::identity() };
        let mut frame = solid.clone();
        assert!(apply_affine_warp_rgba(&mut frame, 4, 4, &over));
        assert_eq!(frame, solid, "crop_fraction > 1 is no clear");
        // Non-finite crop_fraction rejects without mutation.
        let nan_crop = WarpAffine2d { crop_fraction: f64::NAN, ..WarpAffine2d::identity() };
        let mut frame = solid.clone();
        assert!(!apply_affine_warp_rgba(&mut frame, 4, 4, &nan_crop), "non-finite crop_fraction rejected");
        assert_eq!(frame, solid, "rejected warp mutates nothing");
    }

    #[test]
    fn pane_set_warp_analysis_invalidates_on_effective_change_and_fingerprints_key() {
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        assert_eq!(pane.warp_analysis, None, "warp analysis defaults to None");
        let analysis = test_warp_analysis(test_warp_constant_dx_motion(), WarpPreviewSettings::default());
        let warp_fp = warp_analysis_fingerprint_local(Some(&analysis));
        assert_ne!(warp_fp, 0);

        pane.last_grabbed_frame = Some(7);
        pane.set_warp_analysis(Some(analysis.clone()));
        // T2831: the pane stores the effective analysis, which now
        // carries the recomputed plan-global solve — expected is
        // exactly `effective_warp_analysis(input)`, differing from
        // the raw clone only by `solved`.
        assert_eq!(
            pane.warp_analysis,
            effective_warp_analysis(Some(analysis.clone())),
            "analysis stored sanitised (incl. T2831 solved plan)"
        );
        assert_eq!(pane.last_grabbed_frame(), None, "warp change invalidates");
        assert!(pane.last_attempted_key.is_none());

        // Re-mirroring the same analysis every frame invalidates nothing.
        pane.last_grabbed_frame = Some(7);
        pane.set_warp_analysis(Some(analysis.clone()));
        assert_eq!(pane.last_grabbed_frame(), Some(7), "same analysis keeps trackers");

        // Clearing to None is a change; None -> None is not.
        pane.set_warp_analysis(None);
        assert_eq!(pane.warp_analysis, None);
        assert_eq!(pane.last_grabbed_frame(), None, "analysis -> None invalidates");
        pane.last_grabbed_frame = Some(7);
        pane.set_warp_analysis(None);
        assert_eq!(pane.last_grabbed_frame(), Some(7), "None -> None keeps");

        // Malformed / subset-unsupported analyses normalise to None:
        // no invalidation from the empty baseline.
        let mut bad = analysis.clone();
        bad.frame_count = 99;
        pane.set_warp_analysis(Some(bad));
        assert_eq!(pane.warp_analysis, None, "malformed normalises to None");
        assert_eq!(pane.last_grabbed_frame(), Some(7), "malformed -> None keeps (fp 0)");
        let mut persp = analysis.clone();
        persp.settings.method = WarpPreviewMethod::Perspective;
        pane.set_warp_analysis(Some(persp));
        assert_eq!(pane.warp_analysis, None, "perspective normalises to None (subset boundary)");
        assert_eq!(pane.last_grabbed_frame(), Some(7), "unsupported -> None keeps (fp 0)");

        // RequestKey carries the warp fingerprint in slot 9.
        let source = PreviewSource::new("clip.mov", 640, 360);
        let plain = request_key(&source, 0.0, 30.0, 0, 0, 0, 0, 0, 0);
        let warped = request_key(&source, 0.0, 30.0, 0, 0, 0, 0, 0, warp_fp);
        assert_ne!(plain, warped, "same frame, different warp: different key");
        assert_eq!(plain.9, 0);
        assert_eq!(warped.9, warp_fp);
    }

    #[test]
    fn pane_apply_pane_warp_at_translates_skips_wide_and_cropped() {
        // 8x1 analysis/source, noMotion constant-dx stream: at the
        // last analysed frame the forward translation is tx = -4.
        let settings = WarpPreviewSettings {
            result: WarpPreviewResult::NoMotion,
            method: WarpPreviewMethod::Position,
            framing: WarpPreviewFraming::StabilizeOnly,
            ..Default::default()
        };
        let analysis = WarpAnalysisData::new(
            test_warp_constant_dx_motion(),
            30.0,
            0.0,
            8.0,
            1.0,
            settings,
        );
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource::new("clip.mov", 8, 1));
        let mut rgba: Vec<u8> = (0..8u32).flat_map(|i| [(i as u8 + 1) * 10, 0, 0, 255]).collect();
        let original = rgba.clone();
        assert_eq!(pane.apply_pane_warp_at(&mut rgba, 8, 1, 4.0 / 30.0), 0, "no analysis: untouched");
        assert_eq!(rgba, original);

        pane.set_warp_analysis(Some(analysis));
        let fp = pane.apply_pane_warp_at(&mut rgba, 8, 1, 4.0 / 30.0);
        assert_ne!(fp, 0);
        let mut expected: Vec<u8> = Vec::new();
        for i in 4..8u32 {
            expected.extend([(i as u8 + 1) * 10, 0, 0, 255]);
        }
        expected.extend([0u8; 16]);
        assert_eq!(rgba, expected, "tx=-4: left half shows source right half, right edge transparent");

        // Outside analysis coverage: delivered unwarped (web frameAt),
        // still reporting the analysis fingerprint.
        let mut rgba = original.clone();
        assert_ne!(pane.apply_pane_warp_at(&mut rgba, 8, 1, 100.0), 0);
        assert_eq!(rgba, original, "out of coverage stays unwarped");

        // Pump bound: wider than WARP_PUMP_MAX_WIDTH is skipped whole
        // and reports 0 (so pause alignment re-grabs an exact still).
        assert_eq!(WARP_PUMP_MAX_WIDTH, 1920);
        let mut wide: Vec<u8> = vec![255, 0, 0, 255].repeat(1921);
        let wide_original = wide.clone();
        assert_eq!(pane.apply_pane_warp_at(&mut wide, 1921, 1, 4.0 / 30.0), 0, "over pump bound: skipped");
        assert_eq!(wide, wide_original);

        // Active pane crop: warp skipped (full-frame source discarded),
        // fingerprint still reported (grab path skips identically).
        pane.set_crop(Some(CropRect::new(0.1, 0.0, 0.1, 0.0)));
        let mut rgba = original.clone();
        assert_ne!(pane.apply_pane_warp_at(&mut rgba, 8, 1, 4.0 / 30.0), 0);
        assert_eq!(rgba, original, "cropped plane stays unwarped");
    }

    #[test]
    fn mask_pump_raster_dims_and_upscale_nearest_table() {
        // T2711: at/under the cap the raster is exact; above it,
        // half res (ceiling per axis, so odd sizes keep coverage).
        assert_eq!(mask_pump_raster_dims(960, 540), (960, 540));
        assert_eq!(mask_pump_raster_dims(961, 540), (481, 270));
        assert_eq!(mask_pump_raster_dims(1920, 1080), (960, 540));
        assert_eq!(mask_pump_raster_dims(1921, 3), (961, 2));
        assert_eq!(mask_pump_raster_dims(1, 1), (1, 1));
        assert_eq!(mask_pump_raster_dims(0, 100), (0, 100), "zero passes through");
        assert_eq!(mask_pump_raster_dims(100, 0), (100, 0), "zero passes through");

        // Nearest upscale: each source texel covers a 2x2 block.
        let up = upscale_mask_alpha_nearest(&[10, 20, 30, 40], 2, 2, 4, 4)
            .expect("2x2 upscales to 4x4");
        assert_eq!(
            up,
            vec![
                10, 10, 20, 20, //
                10, 10, 20, 20, //
                30, 30, 40, 40, //
                30, 30, 40, 40,
            ]
        );
        // Degenerate inputs are rejected, never wrapped.
        assert!(upscale_mask_alpha_nearest(&[10, 20], 2, 2, 4, 4).is_none(), "short source");
        assert!(upscale_mask_alpha_nearest(&[10], 0, 1, 4, 4).is_none(), "zero source width");
        assert!(upscale_mask_alpha_nearest(&[10], 1, 1, 0, 4).is_none(), "zero dst width");
        assert!(upscale_mask_alpha_nearest(&[10], 1, 1, 4, 0).is_none(), "zero dst height");
    }

    #[test]
    fn rasterize_mask_alpha_bounded_half_res_above_cap_exact_below() {
        // Below the cap the bounded raster is the exact raster.
        let exact = rasterize_mask_alpha(&[test_mask(LEFT_HALF)], 4, 4, 0.0)
            .expect("exact matte");
        let bounded = rasterize_mask_alpha_bounded(&[test_mask(LEFT_HALF)], 4, 4, 0.0)
            .expect("bounded matte");
        assert_eq!(bounded, exact, "at/under the cap: byte-identical");

        // Nothing to matte stays nothing, wide or narrow.
        assert!(rasterize_mask_alpha_bounded(&[], 1920, 4, 0.0).is_none());
        assert!(rasterize_mask_alpha_bounded(&[test_mask(LEFT_HALF)], 0, 4, 0.0).is_none());

        // Above the cap (964 wide -> 482 raster): full-size plane
        // back, left half kept, right half cut, edge at the same
        // fraction (dst x=481 samples raster x=240, inside;
        // x=482 samples raster x=241, outside).
        let plane = rasterize_mask_alpha_bounded(&[test_mask(LEFT_HALF)], 964, 4, 0.0)
            .expect("half-res matte upscaled");
        assert_eq!(plane.len(), 964 * 4);
        assert_eq!(test_alpha_at(&plane, 964, 481, 0), 255);
        assert_eq!(test_alpha_at(&plane, 964, 482, 0), 0);
        assert_eq!(test_alpha_at(&plane, 964, 0, 3), 255);
        assert_eq!(test_alpha_at(&plane, 964, 963, 3), 0);

        // Feather survives the half-res pass (scaled, not
        // dropped): the edge is soft somewhere along the row.
        let mut feathered = test_mask(LEFT_HALF);
        feathered.feathering = 20.0;
        let soft = rasterize_mask_alpha_bounded(&[feathered], 964, 4, 0.0)
            .expect("feathered half-res matte");
        assert!(
            soft.iter().any(|&a| (1..255).contains(&a)),
            "feathered edge has intermediate alpha"
        );
    }

    #[test]
    fn pane_apply_pane_masks_at_remaps_for_cropped_pump_frame() {
        // T2711 audit (c): the pump path must remap masks onto
        // the cropped plane at the *cropped* frame dims, exactly
        // as the grab path does — a full-frame left-half mask
        // mattes nothing of a right-half crop, and a full-frame
        // right-half mask mattes all of it.
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource::new("clip.mov", 8, 8));
        pane.set_crop(Some(CropRect::new(0.5, 0.0, 0.0, 0.0)));
        let (_, cw, ch) = cropped_grab_dims(pane.grab_crop().as_ref(), 8, 8);
        assert_eq!((cw, ch), (4, 8), "pump config dims for the right-half crop");

        pane.set_masks(vec![test_mask(LEFT_HALF)]);
        let mut rgba = vec![200u8, 100, 50, 255].repeat((cw * ch) as usize);
        assert_ne!(pane.apply_pane_masks_at(&mut rgba, cw, ch, 0.0), 0);
        assert!(
            rgba.chunks_exact(4).all(|px| px[3] == 0),
            "left-half mask is entirely outside the right-half crop"
        );

        pane.set_masks(vec![test_mask(&[
            (0.5, 0.0),
            (1.0, 0.0),
            (1.0, 1.0),
            (0.5, 1.0),
        ])]);
        let mut rgba = vec![200u8, 100, 50, 255].repeat((cw * ch) as usize);
        assert_ne!(pane.apply_pane_masks_at(&mut rgba, cw, ch, 0.0), 0);
        assert!(
            rgba.chunks_exact(4).all(|px| px[3] == 255),
            "right-half mask covers the whole right-half crop"
        );
    }

    #[test]
    fn pump_config_with_chroma_threads_chain_and_defaults_to_baseline() {
        let source = PreviewSource::new("clip.mov", 1280, 720);
        let green = test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.0);
        let disabled = test_chroma(false, 0.0, 1.0, 0.0, 0.3, 0.1, 0.0);
        let baseline = pump_config_for_with_crop_and_effects(&source, 2.5, 24.0, None, &[]);
        for chroma in [None, Some(&disabled)] {
            let config = pump_config_for_with_crop_chroma_and_effects(
                &source,
                2.5,
                24.0,
                None,
                chroma,
                &[],
            );
            assert_eq!(config, baseline, "identity chroma {chroma:?} is the baseline");
        }
        assert_eq!(baseline, pump_config_for(&source, 2.5, 24.0));

        // Chroma only: key segment ahead of the re-scale.
        let config = pump_config_for_with_crop_chroma_and_effects(
            &source,
            2.5,
            24.0,
            None,
            Some(&green),
            &[],
        );
        assert_eq!((config.width, config.height), (1280, 720));
        assert_eq!(
            config.vf_chain.as_deref(),
            Some("colorkey=0x00FF00:similarity=0.2:blend=0.2,scale=1280:720")
        );
        let args = crate::playback::build_decode_args(&config);
        let vf = args.iter().position(|a| a.to_str() == Some("-vf")).expect("-vf present");
        assert_eq!(args.iter().filter(|a| a.to_str() == Some("-vf")).count(), 1);
        assert_eq!(
            args[vf + 1].to_str(),
            Some("scale=1280:720,colorkey=0x00FF00:similarity=0.2:blend=0.2,scale=1280:720"),
            "{args:?}"
        );

        // Crop -> chroma -> scale -> effects, at cropped dims.
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        let visible = [crate::effects::EffectState {
            brightness: 25.0,
            contrast: 20.0,
            saturation: -30.0,
            blur_px: 4.0,
            enabled: true,
        }];
        let config = pump_config_for_with_crop_chroma_and_effects(
            &source,
            2.5,
            24.0,
            Some(&crop),
            Some(&green),
            &visible,
        );
        assert_eq!((config.width, config.height), (768, 540));
        assert_eq!(
            config.vf_chain.as_deref(),
            Some(
                "crop=iw*(1-0.1-0.3):ih*(1-0.2-0.05):iw*0.1:ih*0.2,\
                 colorkey=0x00FF00:similarity=0.2:blend=0.2,scale=768:540,\
                 eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4"
            )
        );
        assert!(pump_config_needs_restart(&config, &baseline), "chroma picks up on next sync");
        assert!(pump_config_needs_restart(&baseline, &config), "and back");
    }

    #[test]
    fn play_at_end_restarts_from_zero() {
        let mut t = TransportState::new(2.0);
        t.seek(2.0);
        assert_eq!(t.playhead_sec, 2.0);
        t.play();
        assert!(t.playing);
        assert_eq!(t.playhead_sec, 0.0, "Play at end restarts");

        // Toggle-to-play at the end restarts too; toggle-to-pause does not.
        let mut t = TransportState::new(2.0);
        t.seek(2.0);
        t.toggle_playing();
        assert!(t.playing);
        assert_eq!(t.playhead_sec, 0.0);
        t.seek(2.0);
        t.toggle_playing();
        assert!(!t.playing);
        assert_eq!(t.playhead_sec, 2.0, "pausing leaves the playhead");

        // Not at the end: Play does not move the playhead.
        let mut t = TransportState::new(2.0);
        t.seek(0.5);
        t.play();
        assert_eq!(t.playhead_sec, 0.5);

        // Unknown duration: never restart.
        let mut t = TransportState::default();
        t.seek(10.0);
        t.play();
        assert_eq!(t.playhead_sec, 10.0);
    }

    #[test]
    fn tick_while_playing_at_end_restarts_then_advances() {
        // `playing` set directly (pub field) at the end: the tick that
        // would previously clamp+pause instead restarts from 0.
        let mut t = TransportState::new(2.0);
        t.seek(2.0);
        t.playing = true;
        t.tick(0.25);
        assert!((t.playhead_sec - 0.25).abs() < 1e-9, "{}", t.playhead_sec);
        assert!(t.playing, "still playing after restart");

        // Crossing the end *during* a tick still pauses at the end.
        let mut t = TransportState::new(2.0);
        t.seek(1.75);
        t.play();
        t.tick(1.0);
        assert_eq!(t.playhead_sec, 2.0);
        assert!(!t.playing);
    }

    #[test]
    fn advance_playhead_with_loop_table() {
        // No loop: plain advance; crossing the end stops at the end.
        assert_eq!(
            advance_playhead_with_loop(0.5, 0.25, false, None, 2.0),
            (0.75, false)
        );
        assert_eq!(
            advance_playhead_with_loop(1.75, 1.0, false, None, 2.0),
            (2.0, true)
        );
        // No loop, at end: restart from 0 then advance (existing rule).
        assert_eq!(
            advance_playhead_with_loop(2.0, 0.25, false, None, 2.0),
            (0.25, false)
        );
        // Loop range: advance inside it, wrap at out keeping the overflow.
        let range = Some((1.0, 2.0));
        assert_eq!(
            advance_playhead_with_loop(1.5, 0.25, true, range, 10.0),
            (1.75, false)
        );
        assert_eq!(
            advance_playhead_with_loop(1.75, 0.5, true, range, 10.0),
            (1.25, false)
        );
        // A huge dt wraps modulo the range length.
        assert_eq!(
            advance_playhead_with_loop(1.0, 5.5, true, range, 10.0),
            (1.5, false)
        );
        // Before the range: plain advance, no wrap until out is passed.
        assert_eq!(
            advance_playhead_with_loop(0.0, 0.5, true, range, 10.0),
            (0.5, false)
        );
        // Loop on, no valid range: full-timeline wrap at the duration.
        assert_eq!(
            advance_playhead_with_loop(1.75, 0.5, true, None, 2.0),
            (0.25, false)
        );
        // An invalid range is ignored: full-timeline wrap when looping
        // on, end-stop when looping off (a stored range alone is inert).
        assert_eq!(
            advance_playhead_with_loop(1.75, 0.5, true, Some((2.0, 1.0)), 2.0),
            (0.25, false)
        );
        assert_eq!(
            advance_playhead_with_loop(1.75, 0.5, false, range, 2.0),
            (2.0, true)
        );
        // Unknown duration: a marked range still wraps; no range never ends.
        assert_eq!(
            advance_playhead_with_loop(1.75, 0.5, true, range, 0.0),
            (1.25, false)
        );
        assert_eq!(
            advance_playhead_with_loop(9.0, 5.0, true, None, 0.0),
            (14.0, false)
        );
        // Invalid dt is a no-op returning the sanitised playhead.
        assert_eq!(
            advance_playhead_with_loop(1.0, 0.0, true, range, 10.0),
            (1.0, false)
        );
        assert_eq!(
            advance_playhead_with_loop(-3.0, f64::NAN, false, None, 2.0),
            (0.0, false)
        );
    }

    #[test]
    fn transport_loop_setters_at_playhead_and_tick_wrap() {
        let mut t = TransportState::new(10.0);
        assert!(!t.loop_enabled);
        assert_eq!(t.loop_in_sec, None);
        assert_eq!(t.loop_out_sec, None);
        assert_eq!(t.loop_range(), None);
        // Mark in/out at the playheads.
        t.seek(1.0);
        assert!(t.set_loop_in_at_playhead());
        t.seek(3.0);
        assert!(t.set_loop_out_at_playhead());
        assert_eq!(t.loop_range(), Some((1.0, 3.0)));
        assert_eq!(t.effective_loop_range(), Some((1.0, 3.0)));
        // Plain setters reject out-of-order/non-finite points, unchanged.
        assert!(!t.set_loop_in(3.0));
        assert!(!t.set_loop_out(1.0));
        assert!(!t.set_loop_in(f64::NAN));
        assert_eq!(t.loop_range(), Some((1.0, 3.0)));
        // Disabled: ticking past out does not wrap.
        t.seek(2.75);
        t.play();
        t.tick(0.5);
        assert_eq!(t.playhead_sec, 3.25);
        assert!(t.playing);
        // Enabled: crossing out wraps to in, preserving the overflow.
        assert!(t.toggle_loop());
        t.seek(2.75);
        t.tick(0.5);
        assert_eq!(t.playhead_sec, 1.25);
        assert!(t.playing);
        // At-playhead setters clamp instead of rejecting past the other end.
        t.seek(9.0);
        assert!(t.set_loop_in_at_playhead());
        let clamped_in = 3.0 - crate::transport::MIN_LOOP_SEC;
        assert!(
            (t.loop_in_sec.unwrap() - clamped_in).abs() < 1e-9,
            "in clamped to out - MIN_LOOP_SEC: {:?}",
            t.loop_in_sec
        );
        t.seek(0.0);
        assert!(t.set_loop_out_at_playhead());
        assert!(
            (t.loop_out_sec.unwrap() - (clamped_in + crate::transport::MIN_LOOP_SEC)).abs()
                < 1e-9,
            "out clamped to in + MIN_LOOP_SEC: {:?}",
            t.loop_out_sec
        );
        // Clear, then a duration shrink clamps/drops the effective range.
        t.clear_loop_range();
        assert_eq!(t.loop_range(), None);
        assert!(t.set_loop_in(8.0));
        assert!(t.set_loop_out(12.0));
        assert_eq!(t.effective_loop_range(), Some((8.0, 10.0)));
        t.duration_sec = 5.0;
        assert_eq!(t.effective_loop_range(), None);
    }

    #[test]
    fn load_and_clear_source_clear_loop_range() {
        let mut pane = PreviewPane::default();
        pane.transport.seek(1.0);
        assert!(pane.transport.set_loop_in_at_playhead());
        pane.transport.seek(2.0);
        assert!(pane.transport.set_loop_out_at_playhead());
        assert!(pane.transport.toggle_loop());
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        assert!(!pane.transport.loop_enabled, "load_source clears loop");
        assert_eq!(pane.transport.loop_in_sec, None);
        assert_eq!(pane.transport.loop_out_sec, None);
        assert!(pane.transport.set_loop_in(1.0));
        assert!(pane.transport.set_loop_out(2.0));
        assert!(pane.transport.toggle_loop());
        pane.clear_source();
        assert!(!pane.transport.loop_enabled, "clear_source clears loop");
        assert_eq!(pane.transport.loop_range(), None);
    }

    #[test]
    fn load_source_preserving_playhead_keeps_position_and_playing() {
        // T2444: the multicam reload-on-switch seam — `load_source`
        // alone resets to 0/paused; the preserving variant lands on
        // the same frame still playing, with the new source loaded
        // and no loop range carried over.
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource {
            path: PathBuf::from("cam1.mov"),
            width: 640,
            height: 360,
            duration_sec: 20.0,
            frame_rate: 30.0,
        });
        pane.transport.seek(7.5);
        pane.transport.play();
        assert!(pane.transport.set_loop_in(1.0));
        pane.load_source_preserving_playhead(PreviewSource {
            path: PathBuf::from("cam2.mov"),
            width: 640,
            height: 360,
            duration_sec: 20.0,
            frame_rate: 30.0,
        });
        assert_eq!(pane.source_path(), Some(Path::new("cam2.mov")));
        assert_eq!(pane.transport.playhead_sec, 7.5);
        assert!(pane.transport.playing);
        assert!(!pane.transport.loop_enabled, "loop range is not preserved");
        assert_eq!(pane.transport.loop_range(), None);
        // Paused stays paused, at the same playhead.
        pane.transport.pause();
        pane.load_source_preserving_playhead(PreviewSource::new("cam3.mov", 320, 180));
        assert_eq!(pane.transport.playhead_sec, 7.5);
        assert!(!pane.transport.playing);
        // A playhead past the new duration clamps (seek semantics)
        // instead of wrapping via `play()`'s end-restart.
        pane.transport.play();
        let mut short = PreviewSource::new("cam4.mov", 320, 180);
        short.duration_sec = 5.0;
        pane.load_source_preserving_playhead(short);
        assert_eq!(pane.transport.playhead_sec, 5.0);
        assert!(pane.transport.playing);
    }

    #[test]
    fn effective_fps_rejects_absurd_rates() {
        // Absurd-but-finite rates fall back to 30 fps (frame 1 at >= 1/30s).
        for fps in [0.0001, 1e-300, 1e308, 2000.0] {
            assert_eq!(frame_index(0.04, fps), 1, "fps={fps}");
            assert_eq!(frame_index(0.0, fps), 0, "fps={fps}");
        }
        // In-band rates are honoured, including the 1000 fps boundary.
        assert_eq!(frame_index(0.0015, 1000.0), 1);
        assert_eq!(frame_index(0.2, 0.1), 0);
    }

    #[test]
    fn request_key_uses_frame_index_not_milliseconds() {
        let source = PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 640,
            height: 360,
            duration_sec: 10.0,
            frame_rate: 30.0,
        };
        // 1000 fps: t=0.0009 (frame 0) and t=0.0011 (frame 1) round to the
        // same millisecond (1) but are different frames -> different keys.
        let k0 = request_key(&source, 0.0009, 1000.0, 0, 0, 0, 0, 0, 0);
        let k1 = request_key(&source, 0.0011, 1000.0, 0, 0, 0, 0, 0, 0);
        assert_ne!(k0, k1, "{k0:?} vs {k1:?}");
        assert_eq!(k0.1, 0);
        assert_eq!(k1.1, 1);
    }

    #[test]
    fn frame_args_os_carries_the_path_unchanged() {
        let args = build_frame_args_os(Path::new("in.mov"), 1.5, 1280, 720, None);
        let i = args
            .iter()
            .position(|a| a.to_str() == Some("-i"))
            .expect("-i present");
        assert_eq!(args[i + 1], OsString::from("in.mov"));
        // T850/F1: the OsString builder carries the same whitelist pair
        // before -i.
        let wl = args
            .iter()
            .position(|a| a.to_str() == Some("-protocol_whitelist"))
            .expect("protocol whitelist present");
        assert_eq!(args[wl + 1], OsString::from("file,pipe"));
        assert!(wl < i);
        // The lossy legacy spelling agrees for ordinary UTF-8 paths.
        let lossy = build_frame_args(Path::new("in.mov"), 1.5, 1280, 720, None);
        let j = lossy.iter().position(|a| a == "-i").expect("-i present");
        assert_eq!(lossy[j + 1], "in.mov");
    }

    #[test]
    fn cancelled_grab_returns_cancelled_without_spawning() {
        let flag = AtomicBool::new(true);
        let err = grab_frame_rgba_with_crop_timed(
            Path::new("openreel-no-such-ffmpeg-binary-xyz"),
            Path::new("in.mov"),
            0.0,
            4,
            4,
            None,
            None,
            Duration::from_secs(1),
            Some(&flag),
        )
        .expect_err("pre-cancelled grab");
        assert!(err.contains("cancelled"), "{err}");
    }

    #[test]
    fn oversized_frame_error_helper() {
        assert!(oversized_frame_error(1920, 1080, 2048).is_none());
        assert!(oversized_frame_error(2048, 2048, 2048).is_none());
        let err = oversized_frame_error(4096, 16, 2048).expect("too wide");
        assert!(err.contains("exceeds the maximum texture size"), "{err}");
        assert!(oversized_frame_error(16, 4096, 2048).is_some());
        assert!(oversized_frame_error(16, 16, 0).is_some(), "zero limit rejects all");
    }

    // --- grab size caps (T970) ------------------------------------------------

    #[test]
    fn grab_caps_mirror_the_pump_caps() {
        assert_eq!(MAX_GRAB_DIMENSION, 8192);
        assert_eq!(MAX_GRAB_DIMENSION, crate::playback::MAX_DIMENSION);
        assert_eq!(MAX_GRAB_BYTES, 512 * 1024 * 1024);
        assert_eq!(MAX_GRAB_BYTES, crate::playback::MAX_FRAME_BYTES as u64);
    }

    #[test]
    fn grab_frame_too_large_boundary_zero_and_overflow() {
        // Allowed: ordinary sizes and the exact 8192x8192 boundary
        // (per-side caps inclusive; 8192*8192*4 = 256 MiB <= byte cap).
        assert!(!grab_frame_too_large(1, 1));
        assert!(!grab_frame_too_large(1920, 1080));
        assert!(!grab_frame_too_large(MAX_GRAB_DIMENSION, MAX_GRAB_DIMENSION));
        assert!(!grab_frame_too_large(8192, 1));
        assert!(!grab_frame_too_large(1, 8192));
        // Per-side cap exceeded (the grabs `composition_dims` can produce).
        assert!(grab_frame_too_large(8193, 8192));
        assert!(grab_frame_too_large(8192, 8193));
        assert!(grab_frame_too_large(8193, 8193));
        // Dimension cap isolated from the byte cap: 16384x8192 is
        // exactly 512 MiB, so the byte check alone would pass it
        // (not `>`), and only the per-side cap rejects it.
        assert!(grab_frame_too_large(16384, 8192));
        assert!(grab_frame_too_large(8192, 16384));
        // Byte cap exceeded (necessarily also over the per-side cap at
        // these limits: the largest in-cap frame is 256 MiB).
        assert!(grab_frame_too_large(16384, 16384), "1 GiB");
        assert!(grab_frame_too_large(32768, 32768), "4 GiB");
        // Zero dims are invalid, not oversized: the helper returns
        // `false` and callers reject them with "invalid frame size"
        // (covered by the pane/worker tests below).
        assert!(!grab_frame_too_large(0, 0));
        assert!(!grab_frame_too_large(0, 8192));
        assert!(!grab_frame_too_large(8192, 0));
        // Overflow near `u32::MAX` must report too large, never wrap
        // around to a small (allowed) byte count.
        assert!(grab_frame_too_large(u32::MAX, u32::MAX));
        assert!(grab_frame_too_large(u32::MAX, 1));
        assert!(grab_frame_too_large(1, u32::MAX));
        assert!(grab_frame_too_large(u32::MAX / 2, u32::MAX / 2));
    }

    #[test]
    fn grab_oversized_error_covers_byte_and_dimension_caps() {
        // Over the byte cap: reports the byte cap (pump `FrameTooLarge`
        // message style, with the actual size).
        let byte_err = grab_frame_oversized_error(16384, 16384);
        assert!(byte_err.contains("exceeds the maximum grab size"), "{byte_err}");
        assert!(byte_err.contains(&MAX_GRAB_BYTES.to_string()), "{byte_err}");
        assert!(byte_err.contains("16384x16384"), "{byte_err}");
        // Over only the per-side cap: reuses the T665 texture-size
        // helper's message, at the grab dimension cap.
        let dim_err = grab_frame_oversized_error(16384, 8);
        assert!(dim_err.contains("exceeds the maximum texture size"), "{dim_err}");
        assert!(dim_err.contains("8192px per side"), "{dim_err}");
        // Overflowing dims still produce an oversized message.
        assert!(grab_frame_oversized_error(u32::MAX, u32::MAX).contains("exceeds"));
    }

    #[test]
    fn grab_worker_rejects_oversized_and_zero_dims_before_spawning() {
        // A nonexistent ffmpeg path: any spawn attempt would fail with
        // "could not run ffmpeg", so a different error proves the grab
        // was rejected before `Command::spawn`.
        let missing = Path::new("openreel-no-such-ffmpeg-binary-xyz");
        let err = grab_frame_rgba_with(missing, Path::new("in.mov"), 0.0, 16384, 16384)
            .expect_err("oversized grab rejected");
        assert!(err.contains("exceeds"), "{err}");
        assert!(!err.contains("could not run ffmpeg"), "pre-spawn: {err}");
        let err = grab_frame_rgba_with(missing, Path::new("in.mov"), 0.0, 0, 360)
            .expect_err("zero-width grab rejected");
        assert!(err.contains("invalid frame size"), "{err}");
        assert!(!err.contains("could not run ffmpeg"), "pre-spawn: {err}");
    }

    #[test]
    fn pane_request_rejects_oversized_and_zero_dims_without_spawning() {
        let ctx = Context::default();
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 16384,
            height: 16384,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });
        pane.request_frame_if_needed(&ctx);
        assert!(!pane.is_decoding(), "oversized grab must not spawn");
        assert!(pane.texture().is_none());
        assert_eq!(pane.last_grabbed_frame(), Some(0), "marked attempted");
        let err = pane.last_error().expect("oversize surfaces as an error");
        assert!(err.contains("exceeds"), "{err}");
        // A forced retry re-runs the guard and still spawns nothing.
        pane.request_frame_now(&ctx);
        assert!(!pane.is_decoding(), "forced oversized grab must not spawn");
        let err = pane.last_error().expect("oversize surfaces as an error");
        assert!(err.contains("exceeds"), "{err}");

        // Zero dims: "invalid frame size", likewise without spawning.
        pane.load_source(PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 0,
            height: 360,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });
        pane.request_frame_if_needed(&ctx);
        assert!(!pane.is_decoding(), "zero-dim grab must not spawn");
        let err = pane.last_error().expect("invalid size surfaces as an error");
        assert!(err.contains("invalid frame size"), "{err}");
    }

    #[test]
    fn load_source_resets_transport_and_texture_state() {
        let mut pane = PreviewPane::default();
        pane.transport.play();
        pane.transport.seek(5.0);
        pane.last_grabbed_frame = Some(42);
        pane.load_source(PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 640,
            height: 360,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });
        assert_eq!(pane.transport.playhead_sec, 0.0);
        assert!(!pane.transport.playing);
        assert_eq!(pane.transport.duration_sec, 12.0);
        assert_eq!(pane.transport.frame_rate, 24.0);
        assert!(pane.texture().is_none());
        assert!(pane.last_error().is_none());
        assert!(!pane.is_decoding());
        assert_eq!(pane.last_grabbed_frame(), None, "frame tracker resets per source");
        assert_eq!(pane.placeholder_text(), "No frame decoded yet");
    }

    // --- poll: stale-frame clearing, oversize guard, texture reuse -----------

    /// Queue one frame message as the worker would (fresh channel, matching
    /// pending seq, in-flight set), ready for [`PreviewPane::poll`].
    /// Carries no retained RGBA (`rgba: None`), as a bare
    /// `ColorImage`-only message would.
    fn queue_frame_message(
        pane: &mut PreviewPane,
        seq: u64,
        result: Result<ColorImage, String>,
    ) {
        let (tx, rx) = channel();
        tx.send(FrameMessage {
            seq,
            result,
            rgba: None,
        })
        .expect("test channel send");
        pane.rx = Some(rx);
        pane.pending_seq = Some(seq);
        pane.in_flight = true;
    }

    /// Queue one *successful grab* message exactly as the `spawn_grab`
    /// worker sends it (T1653): the `ColorImage` converted from `rgba`
    /// plus the raw buffer itself alongside, ready for
    /// [`PreviewPane::poll`] to apply and retain.
    fn queue_frame_message_with_rgba(
        pane: &mut PreviewPane,
        seq: u64,
        rgba: Vec<u8>,
        width: u32,
        height: u32,
    ) {
        let image = rgba_to_color_image(&rgba, width, height).expect("test frame converts");
        let (tx, rx) = channel();
        tx.send(FrameMessage {
            seq,
            result: Ok(image),
            rgba: Some(rgba),
        })
        .expect("test channel send");
        pane.rx = Some(rx);
        pane.pending_seq = Some(seq);
        pane.in_flight = true;
    }

    fn small_frame(w: usize, h: usize) -> ColorImage {
        ColorImage::new([w, h], Color32::WHITE)
    }

    #[test]
    fn poll_error_clears_stale_texture() {
        let ctx = Context::default();
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 640,
            height: 360,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });
        pane.texture = Some(ctx.load_texture(
            "openreel-preview-frame",
            small_frame(2, 2),
            TextureOptions::LINEAR,
        ));
        pane.texture_size = [2, 2];

        queue_frame_message(&mut pane, 7, Err("boom".to_string()));
        pane.poll(&ctx);

        assert!(pane.texture().is_none(), "stale frame must not stay on screen");
        assert_eq!(pane.texture_size(), Vec2::ZERO);
        assert_eq!(pane.last_error(), Some("boom"));
        assert!(!pane.is_decoding());
        assert_eq!(pane.placeholder_text(), "Frame unavailable");
    }

    #[test]
    fn poll_rejects_oversized_frame_instead_of_uploading() {
        let ctx = Context::default();
        let max_side = ctx.input(|i| i.max_texture_side);
        let mut pane = PreviewPane::default();
        queue_frame_message(&mut pane, 3, Ok(small_frame(max_side + 1, 2)));
        pane.poll(&ctx);
        assert!(pane.texture().is_none(), "oversized frame must not upload");
        assert_eq!(pane.texture_size(), Vec2::ZERO);
        let err = pane.last_error().expect("oversize surfaces as an error");
        assert!(err.contains("exceeds the maximum texture size"), "{err}");
    }

    #[test]
    fn poll_reuses_existing_texture_handle() {
        let ctx = Context::default();
        let mut pane = PreviewPane::default();

        queue_frame_message(&mut pane, 1, Ok(small_frame(2, 2)));
        pane.poll(&ctx);
        let first_id = pane.texture().expect("first frame uploads").id();
        assert_eq!(pane.texture_size(), Vec2::new(2.0, 2.0));
        assert!(pane.last_error().is_none());

        queue_frame_message(&mut pane, 2, Ok(small_frame(4, 1)));
        pane.poll(&ctx);
        let second_id = pane.texture().expect("texture retained").id();
        assert_eq!(first_id, second_id, "handle.set reuses the managed texture");
        assert_eq!(pane.texture_size(), Vec2::new(4.0, 1.0));
    }

    // --- pool thumbnail upload (T1828) ---------------------------------------

    #[test]
    fn upload_thumbnail_rgba_rejects_bad_dims_and_short_buffers_without_mutation() {
        let ctx = Context::default();
        let max_side = ctx.input(|i| i.max_texture_side);
        let mut pane = PreviewPane::default();
        assert!(pane.thumb_texture().is_none(), "no thumbnail initially");

        // (rgba, width, height, why): every row must be rejected
        // before any handle is touched — zero dims, a short buffer,
        // checked-multiply overflow, and (mirroring
        // `upload_color_image`'s guard) a frame over the backend's
        // per-side texture limit.
        let cases: Vec<(Vec<u8>, u32, u32, &str)> = vec![
            (vec![], 0, 1, "zero width"),
            (vec![0u8; 4], 0, 0, "zero dims"),
            (vec![0u8; 8], 2, 0, "zero height"),
            (vec![], 1, 1, "empty buffer"),
            (vec![0u8; 15], 2, 2, "one byte short of 2x2"),
            (vec![0u8; 16], u32::MAX, u32::MAX, "overflowing dims"),
            (vec![0u8; 16], u32::MAX, 1, "huge width, short buffer"),
            (
                vec![0u8; (max_side + 1) * 4],
                (max_side + 1) as u32,
                1,
                "over the maximum texture side",
            ),
        ];

        // On a fresh pane the slot (and the program frame) stay empty.
        for (rgba, width, height, why) in &cases {
            assert!(
                !upload_thumbnail_rgba(&mut pane, &ctx, rgba, *width, *height, "pool-thumb-bad"),
                "{why}"
            );
            assert!(pane.thumb_texture().is_none(), "{why}: slot untouched");
            assert!(pane.texture().is_none(), "{why}: program texture untouched");
        }

        // Preload a valid thumbnail (and a program frame) and prove
        // the same rejections leave both — and the error state —
        // exactly as they were.
        assert!(
            upload_thumbnail_rgba(&mut pane, &ctx, &[0u8; 16], 2, 2, "pool-thumb"),
            "setup: valid thumbnail uploads"
        );
        let thumb_id = pane.thumb_texture().expect("setup uploads").id();
        pane.texture = Some(ctx.load_texture(
            "openreel-preview-frame",
            small_frame(2, 2),
            TextureOptions::LINEAR,
        ));
        pane.texture_size = [2, 2];
        let frame_id = pane.texture().expect("setup frame uploads").id();
        pane.last_error = Some("keep".to_string());

        for (rgba, width, height, why) in &cases {
            assert!(
                !upload_thumbnail_rgba(&mut pane, &ctx, rgba, *width, *height, "pool-thumb-bad"),
                "{why}"
            );
            assert_eq!(
                pane.thumb_texture().expect("previous thumbnail survives").id(),
                thumb_id,
                "{why}: thumbnail untouched"
            );
            assert_eq!(
                pane.texture().expect("program frame survives").id(),
                frame_id,
                "{why}: program texture untouched"
            );
            assert_eq!(pane.texture_size(), Vec2::new(2.0, 2.0), "{why}");
            assert_eq!(pane.last_error(), Some("keep"), "{why}: no mutation");
        }
    }

    #[test]
    fn upload_thumbnail_rgba_uploads_valid_tiny_rgba_reuses_handle_and_clears() {
        // Headless `Context::default()` texture creation works
        // exactly as in `poll_reuses_existing_texture_handle` above,
        // so this exercises the real load/`set` path.
        let ctx = Context::default();
        let mut pane = PreviewPane::default();
        assert!(pane.thumb_texture().is_none());
        assert!(pane.thumb_texture.is_none(), "field starts empty");

        let rgba_2x2: Vec<u8> = (0..16).collect();
        assert!(upload_thumbnail_rgba(
            &mut pane,
            &ctx,
            &rgba_2x2,
            2,
            2,
            "pool-thumb-a"
        ));
        let first_id = pane.thumb_texture().expect("thumbnail uploads").id();
        assert!(pane.texture().is_none(), "program frame untouched");
        assert_eq!(pane.texture_size(), Vec2::ZERO);

        // A second upload (new dims, new name) reuses the managed
        // handle via `set`, like the program frame path.
        assert!(upload_thumbnail_rgba(
            &mut pane,
            &ctx,
            &[9u8, 8, 7, 255],
            1,
            1,
            "pool-thumb-b"
        ));
        assert_eq!(
            pane.thumb_texture().expect("thumbnail retained").id(),
            first_id,
            "handle.set reuses the managed thumbnail texture"
        );

        // Extra trailing bytes are truncated to one frame, exactly
        // as `rgba_to_color_image` treats grab output.
        assert!(upload_thumbnail_rgba(
            &mut pane,
            &ctx,
            &[1u8, 2, 3, 255, 99, 99],
            1,
            1,
            "pool-thumb-a"
        ));
        assert_eq!(
            pane.thumb_texture().expect("thumbnail retained").id(),
            first_id,
            "truncated upload still reuses the handle"
        );
        assert!(pane.texture().is_none(), "program frame still untouched");

        // Clearing drops only the thumbnail; clearing again is a
        // no-op, and an upload after clearing allocates afresh.
        pane.clear_thumbnail_texture();
        assert!(pane.thumb_texture().is_none(), "accessor sees the clear");
        assert!(pane.thumb_texture.is_none(), "field cleared too");
        assert!(pane.texture().is_none(), "program frame untouched by clear");
        pane.clear_thumbnail_texture();
        assert!(pane.thumb_texture().is_none(), "second clear is a no-op");
        assert!(upload_thumbnail_rgba(
            &mut pane,
            &ctx,
            &[5u8, 6, 7, 255],
            1,
            1,
            "pool-thumb-c"
        ));
        assert!(pane.thumb_texture().is_some(), "upload after clear uploads");
    }

    // --- program frame upload (T1974) ----------------------------------------

    #[test]
    fn set_program_frame_rgba_rejects_bad_dims_and_short_buffers_without_mutation() {
        let ctx = Context::default();
        let max_side = ctx.input(|i| i.max_texture_side);
        let mut pane = PreviewPane::default();
        assert!(pane.texture().is_none(), "no program frame initially");
        assert_eq!(pane.frame_rgba(), None, "nothing retained initially");

        // Mirrors the T1828 thumbnail cases: every row must be
        // rejected before any handle is touched — zero dims, a short
        // buffer, checked-multiply overflow, and (mirroring
        // `upload_color_image`'s guard, checked up front here) a frame
        // over the backend's per-side texture limit.
        let cases: Vec<(Vec<u8>, u32, u32, &str)> = vec![
            (vec![], 0, 1, "zero width"),
            (vec![0u8; 4], 0, 0, "zero dims"),
            (vec![0u8; 8], 2, 0, "zero height"),
            (vec![], 1, 1, "empty buffer"),
            (vec![0u8; 15], 2, 2, "one byte short of 2x2"),
            (vec![0u8; 16], u32::MAX, u32::MAX, "overflowing dims"),
            (vec![0u8; 16], u32::MAX, 1, "huge width, short buffer"),
            (
                vec![0u8; (max_side + 1) * 4],
                (max_side + 1) as u32,
                1,
                "over the maximum texture side",
            ),
        ];

        // On a fresh pane the program slot, the retained frame, and
        // the error state all stay empty.
        for (rgba, width, height, why) in &cases {
            assert!(
                !pane.set_program_frame_rgba(&ctx, rgba, *width, *height),
                "{why}"
            );
            assert!(pane.texture().is_none(), "{why}: program slot untouched");
            assert_eq!(pane.texture_size(), Vec2::ZERO, "{why}");
            assert_eq!(pane.frame_rgba(), None, "{why}: retained frame untouched");
            assert_eq!(pane.last_error(), None, "{why}: error state untouched");
        }

        // Preload a valid program frame (and a thumbnail, which the
        // program setter must never touch) and prove the same
        // rejections leave the texture, the retain, the thumbnail,
        // and the error state exactly as they were.
        let valid_rgba: Vec<u8> = (0..16).collect();
        assert!(
            pane.set_program_frame_rgba(&ctx, &valid_rgba, 2, 2),
            "setup: valid program frame installs"
        );
        let frame_id = pane.texture().expect("setup uploads").id();
        assert_eq!(
            pane.frame_rgba(),
            Some((valid_rgba.as_slice(), 2, 2)),
            "setup: program frame retained"
        );
        assert!(
            upload_thumbnail_rgba(&mut pane, &ctx, &[3u8; 4], 1, 1, "pool-thumb-keep"),
            "setup: thumbnail uploads"
        );
        let thumb_id = pane.thumb_texture().expect("setup thumbnail").id();
        pane.last_error = Some("keep".to_string());

        for (rgba, width, height, why) in &cases {
            assert!(
                !pane.set_program_frame_rgba(&ctx, rgba, *width, *height),
                "{why}"
            );
            assert_eq!(
                pane.texture().expect("previous frame survives").id(),
                frame_id,
                "{why}: program texture untouched"
            );
            assert_eq!(pane.texture_size(), Vec2::new(2.0, 2.0), "{why}");
            assert_eq!(
                pane.frame_rgba(),
                Some((valid_rgba.as_slice(), 2, 2)),
                "{why}: retained frame untouched"
            );
            assert_eq!(
                pane.thumb_texture().expect("thumbnail survives").id(),
                thumb_id,
                "{why}: thumbnail untouched"
            );
            assert_eq!(pane.last_error(), Some("keep"), "{why}: no mutation");
        }
    }

    #[test]
    fn set_program_frame_rgba_uploads_valid_tiny_rgba_reuses_handle_and_retains_frame() {
        // Headless `Context::default()` texture creation works
        // exactly as in the T1828/`poll_reuses_existing_texture_handle`
        // tests above, so this exercises the real load/`set` path.
        let ctx = Context::default();
        let mut pane = PreviewPane::default();
        assert!(pane.texture().is_none());
        assert_eq!(pane.frame_rgba(), None);

        let rgba_2x2: Vec<u8> = (0..16).collect();
        assert!(pane.set_program_frame_rgba(&ctx, &rgba_2x2, 2, 2));
        let first_id = pane.texture().expect("program frame installs").id();
        assert_eq!(pane.texture_size(), Vec2::new(2.0, 2.0));
        assert_eq!(
            pane.frame_rgba(),
            Some((rgba_2x2.as_slice(), 2, 2)),
            "retained frame reflects the installed pixels and dims"
        );
        assert!(pane.thumb_texture().is_none(), "thumbnail slot untouched");

        // A second upload (new dims) reuses the managed handle via
        // `set`, like the grab/pump paths, and replaces the retain.
        let rgba_1x1 = vec![9u8, 8, 7, 255];
        assert!(pane.set_program_frame_rgba(&ctx, &rgba_1x1, 1, 1));
        assert_eq!(
            pane.texture().expect("frame retained").id(),
            first_id,
            "handle.set reuses the managed program texture"
        );
        assert_eq!(pane.texture_size(), Vec2::new(1.0, 1.0));
        assert_eq!(pane.frame_rgba(), Some((rgba_1x1.as_slice(), 1, 1)));

        // Extra trailing bytes are truncated to one frame — in the
        // texture and in the retain alike — exactly as
        // `rgba_to_color_image`/the poll retain treat grab output,
        // and a successful install clears the error state like an
        // applied grab frame.
        pane.last_error = Some("keep".to_string());
        let one_pixel = vec![1u8, 2, 3, 255];
        assert!(pane.set_program_frame_rgba(&ctx, &[1u8, 2, 3, 255, 99, 99], 1, 1));
        assert_eq!(
            pane.texture().expect("frame retained").id(),
            first_id,
            "truncated upload still reuses the handle"
        );
        assert_eq!(
            pane.frame_rgba(),
            Some((one_pixel.as_slice(), 1, 1)),
            "retain holds exactly one frame (trailing bytes dropped)"
        );
        assert_eq!(pane.last_error(), None, "applied frame clears the error");

        // The free wrapper delegates to the same method.
        let last = vec![5u8, 6, 7, 255];
        assert!(set_program_frame_rgba(&mut pane, &ctx, &last, 1, 1));
        assert_eq!(pane.texture().expect("frame retained").id(), first_id);
        assert_eq!(pane.frame_rgba(), Some((last.as_slice(), 1, 1)));
        assert!(pane.thumb_texture().is_none(), "thumbnail slot still untouched");
    }

    // --- preview frame label (T1917) -----------------------------------------

    #[test]
    fn preview_frame_label_no_frame_then_dims_after_uploaded_tiny_frame() {
        // Headless `Context::default()` upload style mirrors the T1828
        // tests above; the frame goes through the applied-grab seam
        // (`queue_frame_message_with_rgba` + `poll`, as in the T1653
        // retained-frame test below) because that is the path that
        // retains a program frame for `frame_rgba()` — a thumbnail
        // upload alone only fills the separate thumb slot.
        let ctx = Context::default();
        let mut pane = PreviewPane::default();
        assert_eq!(pane.frame_rgba(), None, "setup: nothing retained");
        assert_eq!(
            preview_frame_label(&pane),
            "No frame",
            "exact label when no frame is retained"
        );

        let rgba_2x2: Vec<u8> = (0..16).collect();
        queue_frame_message_with_rgba(&mut pane, 1, rgba_2x2.clone(), 2, 2);
        pane.poll(&ctx);
        assert_eq!(
            pane.frame_rgba(),
            Some((rgba_2x2.as_slice(), 2, 2)),
            "setup: tiny frame uploaded and retained"
        );
        assert_eq!(
            preview_frame_label(&pane),
            "2x2",
            "exact dims-only label for the retained tiny frame"
        );

        // A later applied frame replaces the retain and the label.
        let rgba_1x1 = vec![9u8, 8, 7, 255];
        queue_frame_message_with_rgba(&mut pane, 2, rgba_1x1.clone(), 1, 1);
        pane.poll(&ctx);
        assert_eq!(preview_frame_label(&pane), "1x1");
    }

    // --- frame LUT (T1971) -----------------------------------------------------

    /// Pink-tint size-2 LUT mirrored from `crate::color`'s test-only
    /// `lut3d_pink()` (not pub) through the pub
    /// [`crate::color::Lut3d::new`] constructor: black and yellow
    /// grade to the hand-computed bytes asserted below.
    fn lut3d_pink() -> crate::color::Lut3d {
        crate::color::Lut3d::new(
            2,
            vec![
                32, 0, 32, // (0,0,0)
                255, 0, 32, // (1,0,0)
                32, 128, 32, // (0,1,0)
                255, 128, 32, // (1,1,0)
                32, 0, 255, // (0,0,1)
                255, 0, 255, // (1,0,1)
                32, 128, 255, // (0,1,1)
                255, 128, 255, // (1,1,1)
            ],
        )
        .expect("valid pink LUT")
    }

    #[test]
    fn apply_lut_picker_to_frame_inactive_none_active_grades_clone() {
        let source: Vec<u8> = vec![
            0, 0, 0, 255, // black
            255, 255, 0, 200, // yellow, alpha 200
            10, 20, 30, // trailing incomplete pixel
        ];

        // Inactive: no LUT loaded (default), and LUT loaded at
        // intensity 0.0 — both are `!is_active()`, so both are None.
        let inactive = crate::color::LutPickerState::default();
        assert!(!inactive.is_active(), "setup: default picker is inactive");
        assert_eq!(apply_lut_picker_to_frame(&source, &inactive), None);
        let zero = crate::color::LutPickerState {
            lut: Some(lut3d_pink()),
            intensity: 0.0,
            ..crate::color::LutPickerState::default()
        };
        assert!(!zero.is_active(), "setup: intensity 0.0 is inactive");
        assert_eq!(apply_lut_picker_to_frame(&source, &zero), None);

        // Active at full strength: the pink expectations from
        // `crate::color`'s `lut_picker_apply_intensity_*` test
        // (alpha and the trailing incomplete pixel untouched).
        let full_state = crate::color::LutPickerState {
            lut: Some(lut3d_pink()),
            intensity: 1.0,
            ..crate::color::LutPickerState::default()
        };
        assert!(full_state.is_active(), "setup: loaded LUT at 1.0 is active");
        assert_eq!(
            apply_lut_picker_to_frame(&source, &full_state),
            Some(vec![32, 0, 32, 255, 255, 128, 32, 200, 10, 20, 30])
        );
        // Half strength blends per channel: black -> (16, 0, 16);
        // yellow green (255 + 128) / 2 = 191.5 -> 192.
        let half_state = crate::color::LutPickerState {
            lut: Some(lut3d_pink()),
            intensity: 0.5,
            ..crate::color::LutPickerState::default()
        };
        assert_eq!(
            apply_lut_picker_to_frame(&source, &half_state),
            Some(vec![16, 0, 16, 255, 255, 192, 16, 200, 10, 20, 30])
        );
        // An identity LUT at positive intensity is still active
        // (`is_active` reports the selection), grading to the input.
        let identity_state = crate::color::LutPickerState {
            lut: Some(crate::color::Lut3d::identity(2)),
            intensity: 1.0,
            ..crate::color::LutPickerState::default()
        };
        assert_eq!(
            apply_lut_picker_to_frame(&source, &identity_state),
            Some(source.clone())
        );
        // Active over an empty slice grades the (empty) clone.
        assert_eq!(
            apply_lut_picker_to_frame(&[], &full_state),
            Some(Vec::<u8>::new())
        );
        assert_eq!(
            source,
            vec![0, 0, 0, 255, 255, 255, 0, 200, 10, 20, 30],
            "input slice is never mutated (grading happens on the clone)"
        );
    }

    #[test]
    fn preview_frame_with_lut_none_without_frame_or_inactive_grades_retained() {
        let ctx = Context::default();
        let mut pane = PreviewPane::default();
        let active = crate::color::LutPickerState {
            lut: Some(lut3d_pink()),
            intensity: 1.0,
            ..crate::color::LutPickerState::default()
        };
        let inactive = crate::color::LutPickerState::default();

        // No retained frame: None whether or not the picker is
        // active (the documented ambiguity).
        assert_eq!(pane.frame_rgba(), None, "setup: nothing retained");
        assert_eq!(preview_frame_with_lut(&pane, &active), None);
        assert_eq!(preview_frame_with_lut(&pane, &inactive), None);

        // Retain a tiny 2x1 frame through the applied-grab seam
        // the T1917 test above uses.
        let rgba: Vec<u8> = vec![0, 0, 0, 255, 255, 255, 0, 200];
        queue_frame_message_with_rgba(&mut pane, 1, rgba.clone(), 2, 1);
        pane.poll(&ctx);
        assert_eq!(
            pane.frame_rgba(),
            Some((rgba.as_slice(), 2, 1)),
            "setup: tiny frame retained"
        );

        // Inactive pickers (default, and loaded at intensity 0.0)
        // grade nothing even with a frame retained.
        assert_eq!(preview_frame_with_lut(&pane, &inactive), None);
        let zero = crate::color::LutPickerState {
            lut: Some(lut3d_pink()),
            intensity: 0.0,
            ..crate::color::LutPickerState::default()
        };
        assert_eq!(preview_frame_with_lut(&pane, &zero), None);

        // Active: the retained frame graded on a clone — full
        // strength pink, then the half-strength blend — while the
        // retained original stays byte-identical.
        assert_eq!(
            preview_frame_with_lut(&pane, &active),
            Some(vec![32, 0, 32, 255, 255, 128, 32, 200])
        );
        let half = crate::color::LutPickerState {
            intensity: 0.5,
            ..active
        };
        assert_eq!(
            preview_frame_with_lut(&pane, &half),
            Some(vec![16, 0, 16, 255, 255, 192, 16, 200])
        );
        assert_eq!(
            pane.frame_rgba(),
            Some((rgba.as_slice(), 2, 1)),
            "retained frame is cloned, not graded in place"
        );
    }

    // --- frame fingerprint (T2016) -------------------------------------------

    #[test]
    fn frame_fingerprint_same_bytes_equal_and_one_byte_diff_unequal() {
        let base: Vec<u8> = vec![10, 20, 30, 255, 40, 50, 60, 255];
        // Identical bytes at identical dims fingerprint identically,
        // and match — also across a borrowed copy of the same bytes.
        assert_eq!(
            frame_fingerprint(&base, 2, 1),
            frame_fingerprint(&base.clone(), 2, 1),
            "same bytes, same dims: same fingerprint"
        );
        assert!(frames_match(&base, 2, 1, &base.clone(), 2, 1));

        // A single changed byte (second pixel's green channel) at
        // the same dims changes the fingerprint and breaks the match.
        let mut diff = base.clone();
        diff[5] = 51;
        assert_ne!(
            frame_fingerprint(&base, 2, 1),
            frame_fingerprint(&diff, 2, 1),
            "one-byte difference changes the fingerprint"
        );
        assert!(!frames_match(&base, 2, 1, &diff, 2, 1));
    }

    #[test]
    fn frame_fingerprint_dims_diff_unequal_even_with_same_bytes() {
        let bytes: Vec<u8> = vec![10, 20, 30, 255, 40, 50, 60, 255];
        // The dims prefix is hashed, so identical bytes claimed at
        // different dims fingerprint differently and do not match.
        assert_ne!(
            frame_fingerprint(&bytes, 2, 1),
            frame_fingerprint(&bytes, 1, 1),
            "width is part of the fingerprint"
        );
        assert_ne!(
            frame_fingerprint(&bytes, 2, 1),
            frame_fingerprint(&bytes, 2, 2),
            "height is part of the fingerprint"
        );
        assert!(!frames_match(&bytes, 2, 1, &bytes, 1, 1));
        assert!(!frames_match(&bytes, 2, 1, &bytes, 2, 2));
        // Swapped dims are different dims, not the same frame.
        assert!(!frames_match(&bytes, 1, 2, &bytes, 2, 1));
    }

    #[test]
    fn frame_fingerprint_empty_is_dims_only_hash_and_deterministic() {
        // Empty rgba hashes the dims prefix alone: deterministic at
        // fixed dims (equal fingerprints, matching frames)...
        assert_eq!(
            frame_fingerprint(&[], 2, 2),
            frame_fingerprint(&[], 2, 2),
            "empty at the same dims: same fingerprint every call"
        );
        assert!(frames_match(&[], 2, 2, &[], 2, 2));

        // ...but different dims fingerprint differently even with
        // no bytes at all, including swapped width/height.
        assert_ne!(
            frame_fingerprint(&[], 2, 2),
            frame_fingerprint(&[], 2, 3),
            "empty frames at different dims differ"
        );
        assert_ne!(
            frame_fingerprint(&[], 2, 3),
            frame_fingerprint(&[], 3, 2),
            "swapped dims differ even when empty"
        );
        assert!(!frames_match(&[], 2, 2, &[], 3, 2));

        // An empty slice is not a zero-filled frame at the same dims.
        assert_ne!(
            frame_fingerprint(&[], 2, 2),
            frame_fingerprint(&[0, 0, 0, 0], 2, 2),
            "the hashed bytes themselves count, not just the dims"
        );
        assert!(!frames_match(&[], 2, 2, &[0, 0, 0, 0], 2, 2));
        // Zero dims over empty bytes: still a deterministic value.
        assert_eq!(
            frame_fingerprint(&[], 0, 0),
            frame_fingerprint(&[], 0, 0),
            "0x0 empty is deterministic too"
        );
    }

    // --- retained frame fingerprint (T2046) ----------------------------------

    #[test]
    fn retained_frame_fingerprint_none_then_some_after_uploaded_tiny_frame() {
        // T1917 fixture: the applied-grab seam (`queue_frame_message_with_rgba`
        // + `poll`) retains a tiny program frame for `frame_rgba()`.
        let ctx = Context::default();
        let mut pane = PreviewPane::default();
        assert_eq!(pane.frame_rgba(), None, "setup: nothing retained");
        assert_eq!(
            retained_frame_fingerprint(&pane),
            None,
            "no retained frame: no fingerprint"
        );

        let rgba_2x2: Vec<u8> = (0..16).collect();
        queue_frame_message_with_rgba(&mut pane, 1, rgba_2x2.clone(), 2, 2);
        pane.poll(&ctx);
        assert_eq!(
            pane.frame_rgba(),
            Some((rgba_2x2.as_slice(), 2, 2)),
            "setup: tiny frame uploaded and retained"
        );
        assert_eq!(
            retained_frame_fingerprint(&pane),
            Some(frame_fingerprint(&rgba_2x2, 2, 2)),
            "retained fingerprint is frame_fingerprint over the retained frame"
        );

        // A later applied frame replaces the retain and its fingerprint.
        let rgba_1x1 = vec![9u8, 8, 7, 255];
        queue_frame_message_with_rgba(&mut pane, 2, rgba_1x1.clone(), 1, 1);
        pane.poll(&ctx);
        assert_eq!(
            retained_frame_fingerprint(&pane),
            Some(frame_fingerprint(&rgba_1x1, 1, 1)),
            "replacement frame's fingerprint follows the new retain"
        );
    }

    #[test]
    fn preview_frame_changed_since_false_without_frame_and_tracks_retained_replacement() {
        // T1974 seam: `set_program_frame_rgba` installs and retains a
        // tiny program frame directly.
        let ctx = Context::default();
        let mut pane = PreviewPane::default();

        // No retained frame: never "changed", whatever fingerprint was
        // stored — there is nothing to apply.
        assert_eq!(pane.frame_rgba(), None, "setup: nothing retained");
        assert!(!preview_frame_changed_since(&pane, 0));
        assert!(!preview_frame_changed_since(&pane, u64::MAX));

        // T2016 base frame at 2x1, uploaded through the setter seam.
        let base: Vec<u8> = vec![10, 20, 30, 255, 40, 50, 60, 255];
        assert!(pane.set_program_frame_rgba(&ctx, &base, 2, 1));
        let base_fp = retained_frame_fingerprint(&pane).expect("setup: frame retained");
        assert_eq!(base_fp, frame_fingerprint(&base, 2, 1));
        assert!(
            !preview_frame_changed_since(&pane, base_fp),
            "unchanged since its own fingerprint"
        );
        assert!(
            preview_frame_changed_since(&pane, frame_fingerprint(&[0u8; 8], 2, 1)),
            "a different stored fingerprint reports a change"
        );

        // One changed byte at the same dims (T2016): the retained
        // frame has changed since the base fingerprint, and not
        // since its own new fingerprint.
        let mut diff = base.clone();
        diff[5] = 51;
        assert!(pane.set_program_frame_rgba(&ctx, &diff, 2, 1));
        assert_eq!(
            retained_frame_fingerprint(&pane),
            Some(frame_fingerprint(&diff, 2, 1))
        );
        assert!(
            preview_frame_changed_since(&pane, base_fp),
            "one-byte replacement changed the retained frame"
        );
        assert!(
            !preview_frame_changed_since(&pane, frame_fingerprint(&diff, 2, 1)),
            "unchanged since the replacement's own fingerprint"
        );
    }

    // --- retained frame RGBA (T1653) -----------------------------------------

    #[test]
    fn frame_rgba_none_initially_and_retained_after_applied_grab() {
        let ctx = Context::default();
        let mut pane = PreviewPane::default();
        assert_eq!(pane.frame_rgba(), None, "nothing retained before a frame applies");

        // Drive the real grab seam: worker-shaped message -> poll.
        let rgba_2x2: Vec<u8> = (0..16).collect();
        queue_frame_message_with_rgba(&mut pane, 1, rgba_2x2.clone(), 2, 2);
        pane.poll(&ctx);
        assert!(pane.texture().is_some(), "grab applied");
        assert_eq!(
            pane.frame_rgba(),
            Some((rgba_2x2.as_slice(), 2, 2)),
            "applied grab's RGBA retained verbatim at its dims"
        );

        // A later applied grab replaces the retain (latest frame wins).
        let rgba_1x1 = vec![9u8, 8, 7, 255];
        queue_frame_message_with_rgba(&mut pane, 2, rgba_1x1.clone(), 1, 1);
        pane.poll(&ctx);
        assert_eq!(pane.frame_rgba(), Some((rgba_1x1.as_slice(), 1, 1)));
    }

    #[test]
    fn frame_rgba_cleared_on_unload_grab_error_and_oversize_reject() {
        let ctx = Context::default();
        let max_side = ctx.input(|i| i.max_texture_side);
        let mut pane = PreviewPane::default();
        let retain_small = |pane: &mut PreviewPane, seq: u64| {
            queue_frame_message_with_rgba(pane, seq, vec![1, 2, 3, 255], 1, 1);
            pane.poll(&ctx);
            assert!(pane.frame_rgba().is_some(), "setup: frame retained");
        };

        // Source load clears it (mirrors the texture clear).
        retain_small(&mut pane, 1);
        pane.load_source(PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 640,
            height: 360,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });
        assert_eq!(pane.frame_rgba(), None, "load_source clears retained RGBA");

        // Source clear clears it.
        retain_small(&mut pane, 2);
        pane.clear_source();
        assert_eq!(pane.frame_rgba(), None, "clear_source clears retained RGBA");

        // A failed grab clears it with the texture (no stale scopes).
        retain_small(&mut pane, 3);
        queue_frame_message(&mut pane, 4, Err("boom".to_string()));
        pane.poll(&ctx);
        assert!(pane.texture().is_none());
        assert_eq!(pane.frame_rgba(), None, "grab error clears retained RGBA");

        // An oversized (rejected) grab retains nothing and clears
        // the previous retain with the dropped texture.
        retain_small(&mut pane, 5);
        let wide = (max_side + 1) as u32;
        let oversized_rgba = vec![7u8; (wide * 2 * 4) as usize];
        queue_frame_message_with_rgba(&mut pane, 6, oversized_rgba, wide, 2);
        pane.poll(&ctx);
        assert!(pane.texture().is_none(), "oversized frame must not upload");
        assert_eq!(
            pane.frame_rgba(),
            None,
            "oversize rejection retains nothing (and clears the old retain)"
        );
    }

    #[test]
    fn pumped_frame_retain_throttled_to_interval() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        assert_eq!(
            FRAME_RGBA_PUMP_RETAIN_INTERVAL,
            Duration::from_millis(250),
            "pump retain interval is 250ms"
        );
        // Pure decision table.
        assert!(should_retain_pumped_frame(None, t0), "first frame retains");
        assert!(!should_retain_pumped_frame(Some(t0), t0));
        assert!(!should_retain_pumped_frame(Some(t0), at(249)));
        assert!(
            should_retain_pumped_frame(Some(t0), at(250)),
            "boundary inclusive: 250ms elapsed retains"
        );
        assert!(should_retain_pumped_frame(Some(t0), at(1_000)));
        assert!(
            !should_retain_pumped_frame(Some(at(1_000)), t0),
            "a future stamp never retains"
        );

        // Behaviour through the pump-path retain seam poll_pump uses.
        let mut pane = PreviewPane::default();
        let a = vec![1u8, 2, 3, 255];
        let b = vec![9u8, 9, 9, 255];
        pane.retain_pumped_frame_rgba_at(&a, 1, 1, t0);
        assert_eq!(pane.frame_rgba(), Some((a.as_slice(), 1, 1)));
        assert_eq!(pane.last_pump_retain, Some(t0));

        pane.retain_pumped_frame_rgba_at(&b, 1, 1, at(100));
        assert_eq!(
            pane.frame_rgba(),
            Some((a.as_slice(), 1, 1)),
            "inside the interval the earlier retain stands (no 33MB clone)"
        );
        assert_eq!(pane.last_pump_retain, Some(t0), "throttled call does not re-stamp");

        pane.retain_pumped_frame_rgba_at(&b, 1, 1, at(250));
        assert_eq!(pane.frame_rgba(), Some((b.as_slice(), 1, 1)), "interval elapsed: retains");
        assert_eq!(pane.last_pump_retain, Some(at(250)));

        // A pacing reset (pause/stop/restart) re-arms the throttle:
        // the next pumped frame retains immediately, while the
        // retained buffer itself survives the reset.
        pane.clear_pump_pacing_state();
        assert_eq!(pane.last_pump_retain, None);
        assert_eq!(
            pane.frame_rgba(),
            Some((b.as_slice(), 1, 1)),
            "pacing reset does not drop the retained frame (kept across pause)"
        );
        pane.retain_pumped_frame_rgba_at(&a, 1, 1, at(260));
        assert_eq!(pane.frame_rgba(), Some((a.as_slice(), 1, 1)));
    }

    #[test]
    fn clear_source_resets_transport() {
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 640,
            height: 360,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });
        pane.transport.play();
        pane.transport.seek(5.0);
        pane.clear_source();
        assert_eq!(pane.transport, TransportState::default());
        assert!(pane.source().is_none());
        assert!(pane.texture().is_none());
        assert!(!pane.is_decoding());
    }

    // --- pump wiring decision logic (T716) ----------------------------------

    #[test]
    fn should_use_pump_only_when_playing_with_source_and_alive_pump() {
        for playing in [false, true] {
            for has_source in [false, true] {
                for pump_alive in [false, true] {
                    assert_eq!(
                        should_use_pump(playing, has_source, pump_alive),
                        playing && has_source && pump_alive,
                        "playing={playing} has_source={has_source} pump_alive={pump_alive}"
                    );
                }
            }
        }
    }

    // --- external-playing mirror (T860) -------------------------------------

    #[test]
    fn external_playing_defaults_false_and_set_get_roundtrip() {
        let mut pane = PreviewPane::default();
        assert!(!pane.external_playing(), "mirror defaults to false");
        assert!(!pane.transport.playing);
        assert!(!pane.effective_playing());

        pane.set_external_playing(true);
        assert!(pane.external_playing());
        assert!(
            !pane.transport.playing,
            "the mirror must not mutate pane-owned transport.playing"
        );
        assert!(pane.effective_playing());

        pane.set_external_playing(false);
        assert!(!pane.external_playing());
        assert!(!pane.effective_playing());

        // Caller-owned mirror (like `crop`): a source load/clear resets
        // the pane transport but not the embedder's mirror; the
        // embedder re-sets it when its canonical state changes.
        pane.set_external_playing(true);
        pane.load_source(PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 640,
            height: 360,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });
        assert!(pane.external_playing(), "load_source preserves the mirror");
        assert!(!pane.transport.playing, "load_source still resets transport");
        pane.clear_source();
        assert!(pane.external_playing(), "clear_source preserves the mirror");
    }

    #[test]
    fn effective_playing_truth_table_all_four_combos() {
        for transport_playing in [false, true] {
            for external_playing in [false, true] {
                let expected = transport_playing || external_playing;
                assert_eq!(
                    effective_playing(transport_playing, external_playing),
                    expected,
                    "pure helper: transport={transport_playing} external={external_playing}"
                );
                let mut pane = PreviewPane {
                    transport: TransportState {
                        playing: transport_playing,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                pane.set_external_playing(external_playing);
                assert_eq!(
                    pane.effective_playing(),
                    expected,
                    "pane method: transport={transport_playing} external={external_playing}"
                );
                // Pump gate integration: effective playing alone is not
                // enough — a source and a live pump are still required.
                assert_eq!(
                    should_use_pump(pane.effective_playing(), true, true),
                    expected,
                    "pump gate with source+alive pump"
                );
                assert!(!should_use_pump(pane.effective_playing(), false, true));
                assert!(!should_use_pump(pane.effective_playing(), true, false));
            }
        }
    }

    #[test]
    fn pane_tick_external_only_never_advances_transport() {
        let ctx = Context::default();
        let mut pane = PreviewPane::default();
        pane.transport.seek(2.0);
        pane.set_external_playing(true);
        // External-only: advancement is caller-driven, so the pane tick
        // leaves the (copied-in) playhead and transport flag untouched
        // (it only synchronises the pump, which needs a source here).
        pane.tick(0.5, &ctx);
        assert_eq!(pane.transport.playhead_sec, 2.0, "mirror never advances");
        assert!(!pane.transport.playing, "mirror does not set transport.playing");
        assert!(pane.external_playing());
        assert!(!pane.is_pump_running(), "no source: no pump");

        // Contrast: pane-owned playing still advances by dt as before.
        pane.transport.play();
        pane.tick(0.5, &ctx);
        assert!((pane.transport.playhead_sec - 2.5).abs() < 1e-9);
    }

    #[test]
    fn pump_sync_needed_after_transport_bar_only_on_playing_or_playhead_change() {
        // No bar interaction (steady playback sheet-by-sheet, paused
        // stills): the post-bar sync is a pure duplicate of tick's.
        assert!(!pump_sync_needed_after_transport_bar(true, 2.0, true, 2.0));
        assert!(!pump_sync_needed_after_transport_bar(false, 2.0, false, 2.0));
        // Sanitised spellings of the same position are not a change.
        assert!(!pump_sync_needed_after_transport_bar(false, f64::NAN, false, 0.0));
        assert!(!pump_sync_needed_after_transport_bar(false, -3.0, false, 0.0));
        // Play/Pause toggle, a frame step, and a slider seek each
        // re-arm the post-bar sync exactly as before (T2268).
        assert!(pump_sync_needed_after_transport_bar(true, 2.0, false, 2.0));
        assert!(pump_sync_needed_after_transport_bar(false, 2.0, true, 2.0));
        assert!(pump_sync_needed_after_transport_bar(true, 2.0, true, 2.0 + 1.0 / 30.0));
        assert!(pump_sync_needed_after_transport_bar(false, 2.0, false, 9.5));
        assert!(pump_sync_needed_after_transport_bar(false, 2.0, false, 1.0));
    }

    #[test]
    fn pump_seek_detected_only_beyond_expected_advance_plus_tolerance() {
        // 30 fps tolerance is 0.75 frame = 0.025s.
        assert!(!pump_seek_detected(None, 100.0, 0.0, 30.0), "no previous");
        assert!(!pump_seek_detected(Some(1.0), 1.0, 0.0, 30.0));
        assert!(!pump_seek_detected(Some(1.0), 1.01, 0.0, 30.0), "sub-tolerance");
        // One frame-step at 30 fps (0.0333s) exceeds the tolerance.
        assert!(pump_seek_detected(Some(1.0), 1.0 + 1.0 / 30.0, 0.0, 30.0), "step +1");
        assert!(pump_seek_detected(Some(1.0), 1.0 - 1.0 / 30.0, 0.0, 30.0), "step -1");
        assert!(pump_seek_detected(Some(1.0), 5.0, 0.0, 30.0), "forward seek");
        assert!(pump_seek_detected(Some(5.0), 1.0, 0.0, 30.0), "backward seek");
        // The expected tick advance is subtracted: a normal advance,
        // however large the clock hitch, is not a seek.
        assert!(!pump_seek_detected(Some(1.0), 1.016, 0.016, 30.0));
        assert!(!pump_seek_detected(Some(1.0), 1.25, 0.25, 30.0), "hitch");
        assert!(pump_seek_detected(Some(1.0), 2.0, 0.016, 30.0), "seek + tick");
        // Bad inputs: expected advance sanitises to 0, playheads to 0,
        // fps falls back to 30 (tolerance 0.025s).
        assert!(!pump_seek_detected(Some(1.0), 1.016, f64::NAN, 30.0));
        assert!(!pump_seek_detected(Some(0.0), f64::NAN, 0.0, 30.0));
        assert!(pump_seek_detected(Some(0.0), 0.04, 0.0, f64::NAN), "fps fallback");
    }

    #[test]
    fn pump_needs_restart_requires_a_present_pump_and_a_seek_jump() {
        // No pump present: nothing to restart (caller starts one fresh).
        assert!(!pump_needs_restart(false, Some(0.0), 10.0, 0.0, 30.0));
        assert!(!pump_needs_restart(false, None, 10.0, 0.0, 30.0));
        // Pump present, no jump: keep streaming.
        assert!(!pump_needs_restart(true, Some(1.0), 1.016, 0.016, 30.0));
        assert!(!pump_needs_restart(true, Some(1.0), 1.01, 0.0, 30.0));
        // Pump present with a seek/step jump: restart at the new time.
        assert!(pump_needs_restart(true, Some(1.0), 5.0, 0.0, 30.0));
        assert!(pump_needs_restart(true, Some(5.0), 1.0, 0.0, 30.0));
        // Restart-at-end inside a tick: playhead wrapped 2.0 -> 0.25
        // with expected advance 0.25 still reads as a jump.
        assert!(pump_needs_restart(true, Some(2.0), 0.25, 0.25, 30.0));
    }

    #[test]
    fn pump_config_for_caps_dims_sanitizes_fps_and_start() {
        let source = PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 10_000,
            height: 9_000,
            duration_sec: 12.0,
            frame_rate: 24.0,
        };
        let config = pump_config_for(&source, 2.5, 24.0);
        assert_eq!(config.source, PathBuf::from("clip.mov"));
        assert_eq!(config.width, PUMP_MAX_DIMENSION, "width capped");
        assert_eq!(config.height, PUMP_MAX_DIMENSION, "height capped");
        assert_eq!(config.fps, 24.0, "transport fps passes through");
        assert_eq!(config.start_sec, 2.5, "starts at the playhead");
        assert_eq!(config.vf_chain, None, "plain delegate carries no chain");
        assert_eq!(config.vf_chain_fingerprint(), 0);

        let small = PreviewSource::new("a.mp4", 640, 360);
        let config = pump_config_for(&small, -3.0, f64::NAN);
        assert_eq!((config.width, config.height), (640, 360));
        assert_eq!(config.fps, 30.0, "invalid fps falls back to 30");
        assert_eq!(config.start_sec, 0.0, "negative start clamps to 0");

        let config = pump_config_for(&small, f64::INFINITY, 2000.0);
        assert_eq!(config.start_sec, 0.0, "non-finite start clamps to 0");
        assert_eq!(config.fps, 30.0, "absurd fps falls back to 30");
    }

    // --- pump effects threading (T1301) ------------------------------------

    #[test]
    fn pump_config_for_with_effects_threads_exact_chain_and_plain_delegate_matches_baseline() {
        let source = PreviewSource::new("clip.mov", 640, 360);
        let visible = [crate::effects::EffectState {
            brightness: 25.0,
            contrast: 20.0,
            saturation: -30.0,
            blur_px: 4.0,
            enabled: true,
        }];
        // The exact chain for this visible state (same value the
        // grabbed-still path asserts for it in
        // `pane_empty_effects_match_baseline_argv_and_visible_effects_append_chain`).
        let chain = "eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4";

        let config = pump_config_for_with_effects(&source, 2.5, 24.0, &visible);
        assert_eq!(config.vf_chain.as_deref(), Some(chain), "exact chain threaded");
        assert_eq!(
            config.vf_chain_fingerprint(),
            effects_fingerprint_local(&visible),
            "pump vf fingerprint matches the local effects fingerprint"
        );
        assert_ne!(config.vf_chain_fingerprint(), 0);
        // Every other plain field is preserved through `with_vf_chain`.
        assert_eq!(config.source, PathBuf::from("clip.mov"));
        assert_eq!((config.width, config.height), (640, 360));
        assert_eq!(config.fps, 24.0);
        assert_eq!(config.start_sec, 2.5);
        assert_eq!(config.loop_mode, crate::playback::PumpLoopMode::Off);

        // The chain reaches the pump's decode argv as the single
        // `-vf` element `scale=W:H,<chain>` (playback's T1222
        // composition), never a second `-vf`.
        let args = crate::playback::build_decode_args(&config);
        let vf_positions: Vec<usize> = args
            .iter()
            .enumerate()
            .filter(|(_, a)| a.to_str() == Some("-vf"))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(vf_positions.len(), 1, "exactly one -vf in {args:?}");
        assert_eq!(
            args[vf_positions[0] + 1].to_str(),
            Some("scale=640:360,eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4"),
            "{args:?}"
        );

        // Old delegate baseline: the preserved-signature
        // `pump_config_for` is exactly the effects-aware builder over
        // `&[]` — no chain, fingerprint 0, baseline decode argv.
        let baseline = pump_config_for(&source, 2.5, 24.0);
        assert_eq!(baseline.vf_chain, None);
        assert_eq!(baseline.vf_chain_fingerprint(), 0);
        assert_eq!(
            baseline,
            pump_config_for_with_effects(&source, 2.5, 24.0, &[]),
            "plain delegate == with_effects(&[])"
        );
        assert_eq!(
            crate::playback::build_decode_args(&baseline),
            crate::playback::build_decode_args(&config.with_vf_chain("")),
            "baseline argv is the plain scale=... argv"
        );

        // No-chain slices (neutral default, disabled-but-visible
        // params) also take the exact plain path.
        let disabled = crate::effects::EffectState {
            brightness: 50.0,
            enabled: false,
            ..Default::default()
        };
        let neutral = [crate::effects::EffectState::default()];
        let disabled_slice = [disabled];
        for effects in [&neutral[..], &disabled_slice[..]] {
            let config = pump_config_for_with_effects(&source, 2.5, 24.0, effects);
            assert_eq!(config, baseline, "no visible chain takes the plain path");
        }
    }

    #[test]
    fn pump_config_with_crop_threads_crop_chain_at_cropped_dims_and_defaults_to_baseline() {
        let source = PreviewSource::new("clip.mov", 1280, 720);
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        let visible = [crate::effects::EffectState {
            brightness: 25.0,
            contrast: 20.0,
            saturation: -30.0,
            blur_px: 4.0,
            enabled: true,
        }];

        // No crop (None and identity spellings): exactly the
        // pre-T2564 effects builder — same dims, same chain, same
        // fingerprint, same decode argv.
        let baseline = pump_config_for_with_effects(&source, 2.5, 24.0, &visible);
        for none_crop in [None, Some(&CropRect::default())] {
            let config =
                pump_config_for_with_crop_and_effects(&source, 2.5, 24.0, none_crop, &visible);
            assert_eq!(config, baseline, "crop {none_crop:?} is the baseline config");
            assert_eq!(
                crate::playback::build_decode_args(&config),
                crate::playback::build_decode_args(&baseline)
            );
        }
        assert_eq!(
            pump_config_for_with_crop_and_effects(&source, 2.5, 24.0, None, &[]),
            pump_config_for(&source, 2.5, 24.0),
            "no crop, no effects: the plain baseline"
        );

        // Real crop, no effects: cropped dims + crop/re-scale chain.
        // Playback appends the chain after its own leading scale, so
        // the single -vf element crops the visible region between
        // two scales to the cropped dims (see builder docs).
        let config = pump_config_for_with_crop_and_effects(&source, 2.5, 24.0, Some(&crop), &[]);
        assert_eq!((config.width, config.height), (768, 540), "cropped dims");
        assert_eq!(
            config.vf_chain.as_deref(),
            Some("crop=iw*(1-0.1-0.3):ih*(1-0.2-0.05):iw*0.1:ih*0.2,scale=768:540")
        );
        assert_ne!(config.vf_chain_fingerprint(), 0);
        let args = crate::playback::build_decode_args(&config);
        let vf = args.iter().position(|a| a.to_str() == Some("-vf")).expect("-vf present");
        assert_eq!(args.iter().filter(|a| a.to_str() == Some("-vf")).count(), 1);
        assert_eq!(
            args[vf + 1].to_str(),
            Some(
                "scale=768:540,crop=iw*(1-0.1-0.3):ih*(1-0.2-0.05):iw*0.1:ih*0.2,\
                 scale=768:540"
            ),
            "{args:?}"
        );

        // Real crop + effects: effects chain after the re-scale,
        // mirroring the grab path's crop,scale,<chain> composition.
        let config =
            pump_config_for_with_crop_and_effects(&source, 2.5, 24.0, Some(&crop), &visible);
        assert_eq!((config.width, config.height), (768, 540));
        assert_eq!(
            config.vf_chain.as_deref(),
            Some(
                "crop=iw*(1-0.1-0.3):ih*(1-0.2-0.05):iw*0.1:ih*0.2,scale=768:540,\
                 eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4"
            )
        );
        assert_ne!(
            config.vf_chain_fingerprint(),
            effects_fingerprint_local(&visible),
            "the wanted fingerprint covers crop+effects, not effects alone"
        );

        // A crop change is a config change: `sync_pump` restarts the
        // running pump onto the cropped chain (dims + fingerprint).
        let plain = pump_config_for(&source, 0.0, 30.0);
        assert!(pump_config_needs_restart(&config, &plain), "crop picks up on next sync");
        assert!(pump_config_needs_restart(&plain, &config), "and back");
    }

    #[test]
    fn pump_config_needs_restart_on_fingerprint_and_config_change_not_on_start_advance() {
        let source = PreviewSource::new("clip.mov", 640, 360);
        let visible = [crate::effects::EffectState {
            brightness: 25.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        }];
        let plain = pump_config_for(&source, 0.0, 30.0);
        let effected = pump_config_for_with_effects(&source, 0.0, 30.0, &visible);

        // Identical configs (and independently rebuilt equal ones):
        // keep streaming.
        assert!(!pump_config_needs_restart(&plain, &plain.clone()));
        assert!(!pump_config_needs_restart(&effected, &effected.clone()));

        // `start_sec` excluded: the wanted config is rebuilt at the
        // advancing playhead every sync, which alone never restarts
        // (seek restarts are the existing `pump_needs_restart`'s job).
        let advanced = pump_config_for_with_effects(&source, 12.5, 30.0, &visible);
        assert!(!pump_config_needs_restart(&advanced, &effected));
        assert!(!pump_config_needs_restart(&effected, &advanced));

        // Fingerprint change in either direction restarts — this is
        // what picks up `set_effects` on the next `sync_pump`.
        assert!(pump_config_needs_restart(&effected, &plain));
        assert!(pump_config_needs_restart(&plain, &effected));
        let mut brighter = visible[0].clone();
        brighter.brightness = 26.0;
        let other_chain =
            pump_config_for_with_effects(&source, 0.0, 30.0, &[brighter]);
        assert!(pump_config_needs_restart(&other_chain, &effected));

        // Source/size/fps/loop-mode drift restarts too.
        let mut want = plain.clone();
        want.source = PathBuf::from("other.mov");
        assert!(pump_config_needs_restart(&want, &plain), "source changed");
        let mut want = plain.clone();
        want.width += 1;
        assert!(pump_config_needs_restart(&want, &plain), "width changed");
        let mut want = plain.clone();
        want.height += 1;
        assert!(pump_config_needs_restart(&want, &plain), "height changed");
        let mut want = plain.clone();
        want.fps = 24.0;
        assert!(pump_config_needs_restart(&want, &plain), "fps changed");
        let mut want = plain.clone();
        want.loop_mode = crate::playback::PumpLoopMode::Repeat;
        assert!(pump_config_needs_restart(&want, &plain), "loop mode changed");

        // Sanitised equivalence (no perpetual restart against the
        // pump's stored sanitised config): a want at pane-band fps
        // 300 and a running fps 30 both sanitise to 30; a blank raw
        // vf chain sanitises to `None` like the plain config.
        let wide_band = pump_config_for(&source, 0.0, 300.0);
        let mut sanitised_running = plain.clone();
        sanitised_running.fps = 30.0;
        assert!(
            !pump_config_needs_restart(&wide_band, &sanitised_running),
            "300 and 30 both sanitise to 30"
        );
        let mut blank_chain = plain.clone();
        blank_chain.vf_chain = Some("  \n".to_string());
        assert!(
            !pump_config_needs_restart(&blank_chain, &plain),
            "blank chain sanitises to no chain"
        );
    }

    #[test]
    fn honest_pumped_effects_fingerprint_stamps_only_on_match() {
        let visible = [crate::effects::EffectState {
            brightness: 25.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        }];
        let fp = effects_fingerprint_local(&visible);
        assert_ne!(fp, 0);
        // With no crop the expected fingerprint *is* the effects
        // fingerprint (0 when no chain), per the T2564 form.
        let expected = |effects: &[crate::effects::EffectState]| {
            effects_fingerprint_local(effects)
        };

        // Match (pump ran under the current effects): stamp it.
        assert_eq!(
            honest_pumped_effects_fingerprint(fp, expected(&visible), &visible),
            Some(fp)
        );
        // Uneffected pump under visible effects: no stamp.
        assert_eq!(
            honest_pumped_effects_fingerprint(0, expected(&visible), &visible),
            None
        );
        // Effected pump whose effects were since removed: no stamp.
        assert_eq!(honest_pumped_effects_fingerprint(fp, expected(&[]), &[]), None);
        assert_eq!(
            honest_pumped_effects_fingerprint(
                fp,
                expected(&[crate::effects::EffectState::default()]),
                &[crate::effects::EffectState::default()]
            ),
            None
        );
        // A different chain's fingerprint: no stamp.
        let mut other = visible[0].clone();
        other.blur_px = 4.0;
        assert_eq!(
            honest_pumped_effects_fingerprint(
                effects_fingerprint_local(std::slice::from_ref(&other)),
                expected(&visible),
                &visible
            ),
            None
        );
        // Neither side effected: honestly stamps 0 (baseline).
        assert_eq!(honest_pumped_effects_fingerprint(0, expected(&[]), &[]), Some(0));
        assert_eq!(
            honest_pumped_effects_fingerprint(
                0,
                expected(&[crate::effects::EffectState::default()]),
                &[crate::effects::EffectState::default()]
            ),
            Some(0)
        );

        // Crop form (T2564): the wanted chain carries the crop
        // segment, so its fingerprint differs from the effects-only
        // one. A pump that ran under the full wanted chain stamps;
        // the same effects chain *without* the crop segment (an
        // uncropped pump under a cropped pane) does not.
        let source = PreviewSource::new("clip.mov", 1280, 720);
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        let cropped = pump_config_for_with_crop_and_effects(
            &source,
            0.0,
            30.0,
            Some(&crop),
            &visible,
        );
        let cropped_fp = cropped.vf_chain_fingerprint();
        assert_ne!(cropped_fp, fp, "crop segment changes the wanted fingerprint");
        assert_eq!(
            honest_pumped_effects_fingerprint(cropped_fp, cropped_fp, &visible),
            Some(fp),
            "pump under the full crop+effects chain stamps the effects fingerprint"
        );
        assert_eq!(
            honest_pumped_effects_fingerprint(fp, cropped_fp, &visible),
            None,
            "uncropped pump under a cropped pane: no stamp"
        );
    }

    #[test]
    fn align_grab_trackers_stamps_matching_pumped_frame_and_clears_on_mismatch() {
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        pane.transport.playhead_sec = 1.0; // frame 30 at the default 30 fps
        let visible = vec![crate::effects::EffectState {
            brightness: 25.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        }];
        pane.set_effects(visible.clone());
        let fp = effects_fingerprint_local(&visible);

        // Pump ran under the current effects: stamped, so the grab
        // dedupe does not immediately re-grab this frame.
        pane.last_grabbed_frame = Some(7);
        pane.last_attempted_key = Some((PathBuf::from("stale.mov"), 7, 1, 1, 99, 99, 99, 99, 99, 99));
        pane.align_grab_trackers_to_current(fp, None, None, None);
        assert_eq!(pane.last_grabbed_frame(), Some(30));
        let key = pane.last_attempted_key.clone().expect("stamped key");
        assert_eq!(key.0, PathBuf::from("clip.mov"));
        assert_eq!(key.1, 30);
        assert_eq!(key.4, fp, "stamp carries the honest effects fingerprint");

        // Pump ran uneffected (fingerprint 0) under visible effects:
        // both trackers cleared, never stamped as current-effects, so
        // the effected still grab can still fire at this frame.
        pane.last_grabbed_frame = Some(30);
        pane.last_attempted_key = Some(key.clone());
        pane.align_grab_trackers_to_current(0, None, None, None);
        assert_eq!(pane.last_grabbed_frame(), None, "mismatch clears grabbed tracker");
        assert!(pane.last_attempted_key.is_none(), "mismatch clears attempted key");

        // No effects anywhere: baseline stamp with fingerprint 0.
        pane.set_effects(Vec::new());
        pane.align_grab_trackers_to_current(0, None, None, None);
        assert_eq!(pane.last_grabbed_frame(), Some(30));
        assert_eq!(pane.last_attempted_key.as_ref().map(|k| k.4), Some(0));
    }

    #[test]
    fn align_grab_trackers_stamps_cropped_pump_and_clears_uncropped_one() {
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource::new("clip.mov", 1280, 720));
        pane.transport.playhead_sec = 1.0; // frame 30 at the default 30 fps
        let crop = CropRect::new(0.1, 0.2, 0.3, 0.05);
        pane.set_crop(Some(crop));
        let source = PreviewSource::new("clip.mov", 1280, 720);
        let wanted = pump_config_for_with_crop_and_effects(
            &source,
            1.0,
            30.0,
            Some(&crop),
            &[],
        );
        let wanted_fp = wanted.vf_chain_fingerprint();
        assert_ne!(wanted_fp, 0, "cropped pump chain fingerprint");

        // Pump ran under the wanted crop chain: stamped with both
        // fingerprints, so the grab dedupe does not re-grab (the
        // cropped texture is already the frame at this playhead).
        pane.last_grabbed_frame = Some(7);
        pane.align_grab_trackers_to_current(wanted_fp, None, None, None);
        assert_eq!(pane.last_grabbed_frame(), Some(30));
        let key = pane.last_attempted_key.clone().expect("stamped key");
        assert_eq!(key.4, 0, "no effects chain");
        assert_eq!(key.5, crop_fingerprint_local(Some(&crop)), "stamp carries the crop");

        // Pump ran uncropped (baseline fingerprint 0) under a
        // cropped pane: cleared, so the cropped still grab fires.
        pane.last_grabbed_frame = Some(30);
        pane.last_attempted_key = Some(key);
        pane.align_grab_trackers_to_current(0, None, None, None);
        assert_eq!(pane.last_grabbed_frame(), None, "uncropped pump clears grabbed tracker");
        assert!(pane.last_attempted_key.is_none(), "uncropped pump clears attempted key");
    }

    #[test]
    fn pane_source_accessors_and_paused_tick_never_start_a_pump() {
        let ctx = Context::default();
        let mut pane = PreviewPane::default();
        assert_eq!(pane.source_path(), None);
        assert_eq!(pane.source_dimensions(), None);
        assert!(!pane.is_pump_running());

        pane.load_source(PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 640,
            height: 360,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });
        assert_eq!(pane.source_path(), Some(Path::new("clip.mov")));
        assert_eq!(pane.source_dimensions(), Some((640, 360)));
        assert!(!pane.is_pump_running());

        // Paused tick: playhead frozen, no pump started, not decoding.
        pane.transport.play();
        pane.transport.pause();
        pane.tick(0.5, &ctx);
        assert_eq!(pane.transport.playhead_sec, 0.0);
        assert!(!pane.is_pump_running(), "paused tick starts no pump");
        assert!(!pane.is_decoding());

        pane.clear_source();
        assert_eq!(pane.source_path(), None);
        assert_eq!(pane.source_dimensions(), None);
        assert!(!pane.is_pump_running());
    }

    // --- pump frame pacing (T760) -------------------------------------------

    #[test]
    fn pump_frame_timing_uploads_within_tolerances() {
        // 30 fps: at the playhead, +1 frame ahead, and -3 frames behind
        // are all within the +1.5/-4 frame tolerances.
        assert_eq!(pump_frame_timing(1.0, 1.0, 30.0), PumpFrameAction::Upload);
        assert_eq!(
            pump_frame_timing(1.0 + 1.0 / 30.0, 1.0, 30.0),
            PumpFrameAction::Upload,
            "+1 frame ahead"
        );
        assert_eq!(
            pump_frame_timing(1.0 - 3.0 / 30.0, 1.0, 30.0),
            PumpFrameAction::Upload,
            "-3 frames behind"
        );
        // Exact boundaries upload (4 fps: 1.5 frames = 0.375s and 4
        // frames = 1.0s are exact in binary floating point).
        assert_eq!(
            pump_frame_timing(1.375, 1.0, 4.0),
            PumpFrameAction::Upload,
            "exactly +1.5 frames ahead"
        );
        assert_eq!(
            pump_frame_timing(0.0, 1.0, 4.0),
            PumpFrameAction::Upload,
            "exactly -4 frames behind"
        );
    }

    #[test]
    fn pump_frame_timing_holds_beyond_1p5_frames_ahead() {
        // +2 frames at 30 fps, and far ahead: hold for the playhead.
        assert_eq!(
            pump_frame_timing(1.0 + 2.0 / 30.0, 1.0, 30.0),
            PumpFrameAction::Hold,
            "+2 frames ahead"
        );
        assert_eq!(
            pump_frame_timing(5.0, 1.0, 30.0),
            PumpFrameAction::Hold,
            "far ahead"
        );
        // Just past the boundary at 4 fps: 0.376s = 1.504 frames.
        assert_eq!(
            pump_frame_timing(1.376, 1.0, 4.0),
            PumpFrameAction::Hold,
            "just over +1.5 frames"
        );
        assert_eq!(
            pump_frame_timing(2.0, 1.0, 4.0),
            PumpFrameAction::Hold,
            "+4 frames at 4 fps"
        );
    }

    #[test]
    fn pump_frame_timing_drops_beyond_4_frames_behind() {
        // -5 frames at 30 fps, and far behind: stale, drop it.
        assert_eq!(
            pump_frame_timing(1.0 - 5.0 / 30.0, 1.0, 30.0),
            PumpFrameAction::Drop,
            "-5 frames behind"
        );
        assert_eq!(
            pump_frame_timing(0.0, 10.0, 30.0),
            PumpFrameAction::Drop,
            "far behind"
        );
        // Just past the boundary at 4 fps: -1.01s = -4.04 frames, and
        // exactly -5 frames (1.25s at 4 fps from a 2.0s playhead).
        assert_eq!(
            pump_frame_timing(0.99, 2.0, 4.0),
            PumpFrameAction::Drop,
            "just over -4 frames"
        );
        assert_eq!(
            pump_frame_timing(0.75, 2.0, 4.0),
            PumpFrameAction::Drop,
            "-5 frames at 4 fps"
        );
    }

    #[test]
    fn pump_frame_timing_invalid_fps_falls_back_to_effective_30() {
        // Every absurd fps falls back to 30 via effective_fps, so the
        // same +1/+2/-5 frame offsets decide identically.
        for fps in [f64::NAN, f64::INFINITY, 0.0, -24.0, 2000.0, 1e308, 0.0001] {
            assert_eq!(
                pump_frame_timing(1.0 + 1.0 / 30.0, 1.0, fps),
                PumpFrameAction::Upload,
                "fps={fps} +1 frame"
            );
            assert_eq!(
                pump_frame_timing(1.0 + 2.0 / 30.0, 1.0, fps),
                PumpFrameAction::Hold,
                "fps={fps} +2 frames"
            );
            assert_eq!(
                pump_frame_timing(1.0 - 5.0 / 30.0, 1.0, fps),
                PumpFrameAction::Drop,
                "fps={fps} -5 frames"
            );
        }
        // In-band rates are honoured: -0.15s is -1.5 frames at 10 fps
        // (upload) but -4.5 frames at 30 fps (drop).
        assert_eq!(
            pump_frame_timing(0.85, 1.0, 10.0),
            PumpFrameAction::Upload,
            "10 fps honoured"
        );
        assert_eq!(
            pump_frame_timing(0.85, 1.0, 30.0),
            PumpFrameAction::Drop,
            "30 fps honoured"
        );
    }

    #[test]
    fn pump_frame_timing_sanitizes_nonfinite_times_to_zero() {
        // Both times bad: both sanitize to 0, delta 0 -> upload.
        assert_eq!(
            pump_frame_timing(f64::NAN, f64::NAN, 30.0),
            PumpFrameAction::Upload
        );
        // Bad playhead sanitizes to 0: a frame at 1.0s is 30 frames
        // ahead of it -> hold. Bad frame pts sanitizes to 0: 30 frames
        // behind a 1.0s playhead -> drop.
        assert_eq!(
            pump_frame_timing(1.0, f64::NAN, 30.0),
            PumpFrameAction::Hold
        );
        assert_eq!(
            pump_frame_timing(f64::NAN, 1.0, 30.0),
            PumpFrameAction::Drop
        );
        assert_eq!(
            pump_frame_timing(f64::INFINITY, f64::INFINITY, 30.0),
            PumpFrameAction::Upload
        );
    }

    #[test]
    fn pump_pacing_state_cleared_on_pause_and_source_change() {
        let ctx = Context::default();
        let frame = || PumpedFrame {
            index: 3,
            pts_sec: 0.1,
            rgba: vec![0u8; 16],
            start_sec: 0.0,
        };
        let mut pane = PreviewPane::default();
        pane.load_source(PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 640,
            height: 360,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });

        // Paused sync_pump (the pause lifecycle point) clears the held
        // frame and the start tracking.
        pane.pending_pumped_frame = Some(frame());
        pane.pump_start_playhead_sec = Some(0.0);
        pane.pump_started_at = Some(Instant::now());
        assert!(pane.has_pending_pumped_frame());
        assert!(pane.pump_elapsed().is_some());
        assert!(!pane.sync_pump(&ctx, 0.0), "paused: no pump supplies");
        assert!(!pane.has_pending_pumped_frame(), "pause clears held frame");
        assert_eq!(pane.pump_start_playhead_sec, None);
        assert_eq!(pane.pump_started_at, None);
        assert_eq!(pane.pump_elapsed(), None);

        // Source load clears it (via stop_pump).
        pane.pending_pumped_frame = Some(frame());
        pane.pump_start_playhead_sec = Some(0.0);
        pane.pump_started_at = Some(Instant::now());
        pane.load_source(PreviewSource {
            path: PathBuf::from("other.mov"),
            width: 640,
            height: 360,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });
        assert!(!pane.has_pending_pumped_frame(), "source load clears held frame");
        assert_eq!(pane.pump_start_playhead_sec, None);
        assert_eq!(pane.pump_started_at, None);

        // Source clear clears it too.
        pane.pending_pumped_frame = Some(frame());
        pane.pump_start_playhead_sec = Some(0.0);
        pane.pump_started_at = Some(Instant::now());
        pane.clear_source();
        assert!(!pane.has_pending_pumped_frame(), "source clear clears held frame");
        assert_eq!(pane.pump_start_playhead_sec, None);
        assert_eq!(pane.pump_started_at, None);
    }

    #[test]
    fn fps_from_samples_window_math_table() {
        let t0 = Instant::now();
        let at = |sec: f64| t0 + Duration::from_secs_f64(sec);
        // No stamp / one stamp cannot yield a rate.
        assert_eq!(fps_from_samples(&[], t0), 0.0);
        assert_eq!(fps_from_samples(&[t0], t0), 0.0);
        // Identical stamps: zero span, guarded (never inf/NaN).
        assert_eq!(fps_from_samples(&[t0, t0], t0), 0.0);
        // Two stamps half a second apart: one interval -> 2 fps.
        assert!((fps_from_samples(&[at(0.0), at(0.5)], at(0.5)) - 2.0).abs() < 1e-6);
        // 25 stamps 1/24s apart: 24 intervals over 1s -> ~24 fps.
        let samples24: Vec<Instant> = (0..25).map(|i| at(i as f64 / 24.0)).collect();
        let fps24 = fps_from_samples(&samples24, at(1.0));
        assert!((fps24 - 24.0).abs() < 0.1, "24 fps table: {fps24}");
        // 11 stamps 0.1s apart: 10 intervals over 1s -> ~10 fps.
        let samples10: Vec<Instant> = (0..11).map(|i| at(i as f64 * 0.1)).collect();
        let fps10 = fps_from_samples(&samples10, at(1.0));
        assert!((fps10 - 10.0).abs() < 0.1, "10 fps table: {fps10}");
        // Fully stale (every stamp >2s old) -> 0.0.
        assert_eq!(fps_from_samples(&samples10, at(4.0)), 0.0);
        // Boundary: a stamp exactly one window (2s) old is outside
        // the window, leaving two stamps 0.1s apart -> ~10 fps.
        let boundary = fps_from_samples(&[at(0.0), at(1.9), at(2.0)], at(2.0));
        assert!((boundary - 10.0).abs() < 0.1, "boundary table: {boundary}");
        // A stale outlier does not dilute the fresh burst: stamps at
        // 0s and 3.0..=4.0s (0.1s steps), now=4s -> ~10 fps.
        let mut burst = vec![at(0.0)];
        burst.extend((30..=40).map(|i| at(i as f64 * 0.1)));
        let burst_fps = fps_from_samples(&burst, at(4.0));
        assert!((burst_fps - 10.0).abs() < 0.1, "burst table: {burst_fps}");
        // Future stamps are ignored, not counted.
        let future = fps_from_samples(&[at(0.0), at(0.1), at(10.0)], at(0.1));
        assert!((future - 10.0).abs() < 0.1, "future table: {future}");
    }

    #[test]
    fn pump_active_from_samples_requires_present_and_fresh() {
        let t0 = Instant::now();
        let at = |sec: f64| t0 + Duration::from_secs_f64(sec);
        // No pump present: fresh stamps alone never activate.
        assert!(!pump_active_from_samples(false, &[at(0.0)], at(0.0)));
        // Present but nothing applied yet.
        assert!(!pump_active_from_samples(true, &[], t0));
        // Fresh: just applied, and just inside the 2s freshness bound.
        assert!(pump_active_from_samples(true, &[at(0.0)], t0));
        assert!(pump_active_from_samples(true, &[at(0.0)], at(1.999)));
        // Exactly one window old is no longer fresh (< 2s required),
        // and neither is anything older.
        assert!(!pump_active_from_samples(true, &[at(0.0)], at(2.0)));
        assert!(!pump_active_from_samples(
            true,
            &[at(0.0), at(0.5)],
            at(3.0)
        ));
        // Future-only stamps are not fresh.
        assert!(!pump_active_from_samples(true, &[at(10.0)], t0));
    }

    #[test]
    fn pump_status_text_for_exact_formats() {
        assert_eq!(pump_status_text_for(true, 24.0), "Pump 24.0 fps");
        assert_eq!(pump_status_text_for(true, 23.96), "Pump 24.0 fps");
        assert_eq!(pump_status_text_for(true, 0.0), "Pump 0.0 fps");
        assert_eq!(pump_status_text_for(true, f64::NAN), "Pump 0.0 fps");
        assert_eq!(pump_status_text_for(false, 24.0), "Grab");
        assert_eq!(pump_status_text_for(false, 0.0), "Grab");
    }

    #[test]
    fn pane_without_pump_reports_zero_fps_and_grab_status() {
        let mut pane = PreviewPane::default();
        assert_eq!(pane.pump_frames_per_second(), 0.0);
        assert!(!pane.pump_is_active());
        assert_eq!(pane.pump_status_text(), "Grab");

        // Even stamps with no live pump behind them (not reachable in
        // the real flow — stops clear them — but injected here): the
        // no-pump guard still reports 0.0 / Grab.
        pane.pump_frame_times = vec![Instant::now(), Instant::now()];
        assert_eq!(pane.pump_frames_per_second(), 0.0);
        assert!(!pane.pump_is_active());
        assert_eq!(pane.pump_status_text(), "Grab");

        // Loading a source alone does not start a pump.
        pane.load_source(PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 640,
            height: 360,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });
        assert_eq!(pane.pump_frames_per_second(), 0.0);
        assert!(!pane.pump_is_active());
        assert_eq!(pane.pump_status_text(), "Grab");
    }

    #[test]
    fn pump_frame_times_record_prune_and_clear() {
        let ctx = Context::default();
        let t0 = Instant::now();
        let mut pane = PreviewPane::default();
        pane.record_pump_frame_applied_at(t0);
        pane.record_pump_frame_applied_at(t0 + Duration::from_millis(100));
        assert_eq!(pane.pump_frame_times.len(), 2);
        // Recording 3s later prunes both earlier stamps (window 2s).
        pane.record_pump_frame_applied_at(t0 + Duration::from_secs(3));
        assert_eq!(
            pane.pump_frame_times,
            vec![t0 + Duration::from_secs(3)],
            "stamps pruned to the trailing window"
        );

        // Paused sync_pump clears the stamps with the pacing state.
        assert!(!pane.sync_pump(&ctx, 0.0), "paused: no pump supplies");
        assert!(pane.pump_frame_times.is_empty(), "pause clears stamps");
        assert_eq!(pane.pump_frames_per_second(), 0.0);
        assert_eq!(pane.pump_status_text(), "Grab");

        // Source load clears them too (via stop_pump -> pacing clear).
        pane.record_pump_frame_applied_at(Instant::now());
        pane.load_source(PreviewSource {
            path: PathBuf::from("other.mov"),
            width: 640,
            height: 360,
            duration_sec: 12.0,
            frame_rate: 24.0,
        });
        assert!(pane.pump_frame_times.is_empty(), "source load clears stamps");
    }

    // --- corner pin (MIGRATION 3.3.3 partial) --------------------------------

    #[test]
    fn corner_pin_identity_quad_and_matrix() {
        let pin = CornerPin::IDENTITY;
        assert_eq!(pin, CornerPin::default());
        assert_eq!(
            pin.points,
            [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
        );
        assert!(pin.is_convex());
        assert_eq!(CornerPin::new(pin.points), Some(pin));

        let quad = quad_from_corners(pin.points).expect("unit square is a valid quad");
        assert_eq!(
            quad,
            [
                Pos2::new(0.0, 0.0),
                Pos2::new(1.0, 0.0),
                Pos2::new(1.0, 1.0),
                Pos2::new(0.0, 1.0),
            ]
        );
        assert_eq!(pin.quad(), Some(quad));

        let m = perspective_matrix(pin.points).expect("identity homography");
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
        for (got, want) in m.iter().zip(identity) {
            assert!((got - want).abs() < 1e-9, "matrix {m:?}");
        }
        let pin_m = pin.perspective_matrix().expect("pin homography");
        for (got, want) in pin_m.iter().zip(m) {
            assert!((got - want).abs() < 1e-12, "pin matrix {pin_m:?}");
        }

        let mapped = map_point_checked(&m, (0.25, 0.75)).expect("identity maps");
        assert!((mapped.0 - 0.25).abs() < 1e-6, "{mapped:?}");
        assert!((mapped.1 - 0.75).abs() < 1e-6, "{mapped:?}");
        let plain = map_point(&m, (0.25, 0.75));
        assert!((plain.0 - 0.25).abs() < 1e-6, "{plain:?}");
        assert!((plain.1 - 0.75).abs() < 1e-6, "{plain:?}");
    }

    #[test]
    fn corner_pin_trapezoid_matrix_maps_unit_square_to_quad() {
        // Narrow-bottom trapezoid whose homography is exact:
        // X = (x + 0.5y) / (y + 1), Y = 2y / (y + 1).
        let corners = [(0.0, 0.0), (1.0, 0.0), (0.75, 1.0), (0.25, 1.0)];
        assert!(is_convex_quad(corners));
        let m = perspective_matrix(corners).expect("valid trapezoid");
        let want = [1.0, 0.5, 0.0, 0.0, 2.0, 0.0, 0.0, 1.0];
        for (got, want) in m.iter().zip(want) {
            assert!((got - want).abs() < 1e-9, "matrix {m:?}");
        }

        let source = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        for (src, dst) in source.iter().zip(corners.iter()) {
            let mapped = map_point_checked(&m, *src).expect("corner maps");
            assert!(
                (mapped.0 - dst.0).abs() < 1e-6 && (mapped.1 - dst.1).abs() < 1e-6,
                "{src:?} -> {mapped:?}, want {dst:?}"
            );
        }
        // Center: ((0.5 + 0.25) / 1.5, 1 / 1.5) = (0.5, 2/3).
        let center = map_point_checked(&m, (0.5, 0.5)).expect("center maps");
        assert!((center.0 - 0.5).abs() < 1e-6, "{center:?}");
        assert!((center.1 - (2.0 / 3.0)).abs() < 1e-6, "{center:?}");

        let pin = CornerPin::new(corners).expect("valid pin");
        let pin_m = pin.perspective_matrix().expect("pin matrix");
        for (got, want) in pin_m.iter().zip(m) {
            assert!((got - want).abs() < 1e-12, "pin matrix {pin_m:?}");
        }
        assert_eq!(
            pin.quad(),
            Some([
                Pos2::new(0.0, 0.0),
                Pos2::new(1.0, 0.0),
                Pos2::new(0.75, 1.0),
                Pos2::new(0.25, 1.0),
            ])
        );
    }

    #[test]
    fn solve_8x8_recovers_known_solution_and_rejects_singular() {
        // Row-scaled reversed permutation: forces pivot row swaps, and
        // the solution is known by construction (rhs = coeffs * x).
        let mut coeffs = [[0.0_f64; 8]; 8];
        for (i, row) in coeffs.iter_mut().enumerate() {
            row[7 - i] = i as f64 + 1.0;
        }
        let x = [1.0, -2.0, 3.0, -4.0, 5.0, -6.0, 7.0, -8.0];
        let mut rhs = [0.0_f64; 8];
        for (i, value) in rhs.iter_mut().enumerate() {
            *value = (0..8).map(|j| coeffs[i][j] * x[j]).sum();
        }
        let got = solve_8x8(&coeffs, &rhs).expect("permutation system solves");
        for (got, want) in got.iter().zip(x) {
            assert!((got - want).abs() < 1e-9, "solution {got:?}");
        }

        assert_eq!(solve_8x8(&[[0.0; 8]; 8], &[1.0; 8]), None, "zero matrix");
        let mut dup = [[0.0_f64; 8]; 8];
        for (i, row) in dup.iter_mut().enumerate() {
            row[i] = 1.0;
        }
        dup[7] = dup[0];
        assert_eq!(solve_8x8(&dup, &[1.0; 8]), None, "duplicated rows");

        let mut bad_coeffs = coeffs;
        bad_coeffs[0][0] = f64::NAN;
        assert_eq!(solve_8x8(&bad_coeffs, &rhs), None, "non-finite coeffs");
        let mut bad_rhs = rhs;
        bad_rhs[3] = f64::INFINITY;
        assert_eq!(solve_8x8(&coeffs, &bad_rhs), None, "non-finite rhs");
    }

    #[test]
    fn corner_pin_rejects_collinear_concave_bowtie_and_nonfinite() {
        for corners in [
            // Three collinear corners (degenerate triangle).
            [(0.0, 0.0), (0.5, 0.0), (1.0, 0.0), (0.0, 1.0)],
            // All four collinear.
            [(0.0, 0.0), (0.33, 0.0), (0.66, 0.0), (1.0, 0.0)],
            // Duplicate corner.
            [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (1.0, 1.0)],
            // Concave (dented BR).
            [(0.0, 0.0), (1.0, 0.0), (0.5, 0.25), (0.0, 1.0)],
            // Bow-tie (crossed TL-BR edges).
            [(0.0, 0.0), (1.0, 1.0), (1.0, 0.0), (0.0, 1.0)],
        ] {
            assert!(!is_convex_quad(corners), "{corners:?}");
            assert_eq!(quad_from_corners(corners), None, "{corners:?}");
            assert_eq!(perspective_matrix(corners), None, "{corners:?}");
            assert_eq!(CornerPin::new(corners), None, "{corners:?}");
            assert!(!quad_contains_point(corners, (0.5, 0.5)), "{corners:?}");
        }
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, bad), (0.0, 1.0)];
            assert!(!is_convex_quad(corners), "{corners:?}");
            assert_eq!(quad_from_corners(corners), None, "{corners:?}");
            assert_eq!(perspective_matrix(corners), None, "{corners:?}");
        }
        assert!(!quad_contains_point(
            CornerPin::IDENTITY.points,
            (f32::NAN, 0.5)
        ));
        assert!(!quad_contains_point(
            CornerPin::IDENTITY.points,
            (0.5, f32::INFINITY)
        ));
    }

    #[test]
    fn corner_pin_contains_center_corner_edge_and_outside() {
        let trap = [(0.0, 0.0), (1.0, 0.0), (0.75, 1.0), (0.25, 1.0)];
        for p in [
            (0.0, 0.0),
            (0.5, 0.0),
            (1.0, 0.0),
            (0.75, 1.0),
            (0.25, 1.0),
            (0.5, 0.5),
            (0.5, 0.9),
        ] {
            assert!(quad_contains_point(trap, p), "{p:?} inside");
        }
        for p in [
            (0.1, 0.9),
            (0.9, 0.9),
            (-0.1, 0.5),
            (1.1, 0.5),
            (0.5, -0.1),
            (0.5, 1.1),
        ] {
            assert!(!quad_contains_point(trap, p), "{p:?} outside");
        }

        let square = CornerPin::IDENTITY;
        assert!(square.contains_point((0.5, 0.5)));
        assert!(square.contains_point((1.0, 1.0)), "corner counts as inside");
        assert!(!square.contains_point((1.5, 0.5)));
    }

    #[test]
    fn map_point_checked_rejects_vanishing_w_and_nonfinite() {
        // w = 1 - x: vanishes at x == 1.
        let m = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0];
        assert_eq!(map_point_checked(&m, (1.0, 0.5)), None);
        assert_eq!(map_point_checked(&m, (0.0, 0.5)), Some((0.0, 0.5)));
        let fallen = map_point(&m, (1.0, 0.5));
        assert!(fallen.0.is_nan() && fallen.1.is_nan(), "{fallen:?}");

        assert_eq!(map_point_checked(&m, (f32::NAN, 0.0)), None);
        let mut bad = m;
        bad[0] = f64::INFINITY;
        assert_eq!(map_point_checked(&bad, (0.0, 0.0)), None);
    }

    // --- colour scopes panel (T1738; MIGRATION 3.3.8 mount) ------------------

    #[test]
    fn scopes_panel_state_defaults_all_false() {
        // Documented choice: opt-in panel, so the default allocates
        // nothing and changes no existing host's layout. An app may
        // preset a scope (e.g. waveform) explicitly instead.
        let state = ScopesPanelState::default();
        assert!(!state.show_histogram);
        assert!(!state.show_waveform);
        assert!(!state.show_vectorscope);
        assert_eq!(state, ScopesPanelState::new());
        let preset = ScopesPanelState {
            show_waveform: true,
            ..Default::default()
        };
        assert!(preset.show_waveform && !preset.show_histogram && !preset.show_vectorscope);
    }

    #[test]
    fn scopes_panel_state_toggles_flip_independently() {
        let mut state = ScopesPanelState::default();
        state.toggle_histogram();
        assert_eq!(
            state,
            ScopesPanelState {
                show_histogram: true,
                show_waveform: false,
                show_vectorscope: false,
            }
        );
        state.toggle_waveform();
        state.toggle_vectorscope();
        assert_eq!(
            state,
            ScopesPanelState {
                show_histogram: true,
                show_waveform: true,
                show_vectorscope: true,
            }
        );
        // Each toggle flips only its own flag; a double toggle is a
        // round-trip back to the pre-toggle state.
        state.toggle_waveform();
        assert!(state.show_histogram && !state.show_waveform && state.show_vectorscope);
        state.toggle_waveform();
        state.toggle_histogram();
        state.toggle_histogram();
        state.toggle_vectorscope();
        state.toggle_vectorscope();
        assert_eq!(
            state,
            ScopesPanelState {
                show_histogram: true,
                show_waveform: true,
                show_vectorscope: true,
            }
        );
        state.toggle_histogram();
        state.toggle_waveform();
        state.toggle_vectorscope();
        assert_eq!(state, ScopesPanelState::default());
    }

    #[test]
    fn scopes_panel_constants_pinned() {
        // Waveform bin grid is the fixed 128x96 the panel builds at,
        // inside the builder's 512-per-axis cap.
        assert_eq!(SCOPES_WAVEFORM_BIN_WIDTH, 128);
        assert_eq!(SCOPES_WAVEFORM_BIN_HEIGHT, 96);
        assert!(SCOPES_WAVEFORM_BIN_WIDTH <= crate::waveform::WAVEFORM_SCOPE_MAX_DIM);
        assert!(SCOPES_WAVEFORM_BIN_HEIGHT <= crate::waveform::WAVEFORM_SCOPE_MAX_DIM);
        // The waveform builder really stores those clamped dims.
        let data = crate::waveform::waveform_scope_from_rgba(
            &[255, 255, 255, 255],
            1,
            1,
            SCOPES_WAVEFORM_BIN_WIDTH,
            SCOPES_WAVEFORM_BIN_HEIGHT,
        )
        .expect("1x1 frame builds at the panel bin grid");
        assert_eq!(data.width, 128);
        assert_eq!(data.height, 96);
        // Painted heights are positive/finite; histogram and
        // vectorscope reuse the color module's section heights, and
        // the vectorscope grid is that module's pinned 64.
        assert!(SCOPES_WAVEFORM_HEIGHT.is_finite() && SCOPES_WAVEFORM_HEIGHT > 0.0);
        assert!(crate::color::HISTOGRAM_HEIGHT > 0.0);
        assert!(crate::color::VECTORSCOPE_HEIGHT > 0.0);
        assert_eq!(crate::color::SCOPES_VECTORSCOPE_GRID, 64);
    }

    #[test]
    fn scopes_input_usable_degenerate_table() {
        let frame_2x2 = [0u8; 16];
        assert!(scopes_input_usable(&frame_2x2, 2, 2), "exact frame");
        assert!(scopes_input_usable(&[0u8; 20], 2, 2), "trailing extra bytes");
        assert!(!scopes_input_usable(&[], 2, 2), "empty buffer");
        assert!(!scopes_input_usable(&frame_2x2, 0, 2), "zero width");
        assert!(!scopes_input_usable(&frame_2x2, 2, 0), "zero height");
        assert!(!scopes_input_usable(&frame_2x2, 0, 0), "zero both");
        assert!(!scopes_input_usable(&[0u8; 15], 2, 2), "short buffer");
        assert!(
            !scopes_input_usable(&frame_2x2, u32::MAX, u32::MAX),
            "overflowing dims"
        );
        assert!(!scopes_input_usable(&[], 0, 0), "empty and zero");
    }

    #[test]
    fn scopes_downscaled_dimensions_table() {
        // Within the cap (including exactly at it) and degenerate
        // axes/caps pass through unchanged.
        assert_eq!(scopes_downscaled_dimensions(320, 180, 320), (320, 180));
        assert_eq!(scopes_downscaled_dimensions(100, 50, 320), (100, 50));
        assert_eq!(scopes_downscaled_dimensions(0, 100, 320), (0, 100));
        assert_eq!(scopes_downscaled_dimensions(100, 0, 320), (100, 0));
        assert_eq!(scopes_downscaled_dimensions(1920, 1080, 0), (1920, 1080));
        // Aspect-preserving shrink to the cap on the longest axis.
        assert_eq!(scopes_downscaled_dimensions(1920, 1080, 320), (320, 180));
        assert_eq!(scopes_downscaled_dimensions(1080, 1920, 320), (180, 320));
        assert_eq!(scopes_downscaled_dimensions(3840, 2160, 320), (320, 180));
        assert_eq!(scopes_downscaled_dimensions(321, 100, 320), (320, 99));
        // Extreme aspect: the short axis floors to 0 and clamps to 1.
        assert_eq!(scopes_downscaled_dimensions(1, 10000, 320), (1, 320));
        assert_eq!(scopes_downscaled_dimensions(10000, 1, 320), (320, 1));
        assert_eq!(SCOPES_MAX_DIMENSION, 320);
    }

    #[test]
    fn scopes_downscale_nearest_centre_samples_and_copies_verbatim() {
        // 4x4 frame whose R channel encodes the source pixel index.
        let mut rgba = vec![0u8; 4 * 4 * 4];
        for i in 0..16 {
            rgba[i * 4] = i as u8;
            rgba[i * 4 + 3] = 255;
        }
        // Cap 2 -> 2x2; cell centres pick source (1,1),(3,1),(1,3),(3,3).
        let (out, w, h) = scopes_downscale_nearest(&rgba, 4, 4, 2).expect("4x4 downscales");
        assert_eq!((w, h), (2, 2));
        let picked: Vec<u8> = out.iter().skip(3).step_by(4).copied().collect();
        assert_eq!(picked, vec![255, 255, 255, 255], "alpha copied verbatim");
        let reds: Vec<u8> = out.iter().step_by(4).copied().collect();
        assert_eq!(reds, vec![5, 7, 13, 15]);
        // 4x1 to cap 2 -> 2x1 picking source x=1 and x=3.
        let (out, w, h) = scopes_downscale_nearest(&rgba[..16], 4, 1, 2).expect("4x1 downscales");
        assert_eq!((w, h), (2, 1));
        assert_eq!(out, vec![1, 0, 0, 255, 3, 0, 0, 255]);
        // Already within the cap: identity content at original dims,
        // trailing bytes beyond one frame dropped.
        let mut with_tail = rgba.clone();
        with_tail.extend_from_slice(&[9, 9, 9, 9]);
        let (out, w, h) = scopes_downscale_nearest(&with_tail, 4, 4, 320).expect("identity");
        assert_eq!((w, h), (4, 4));
        assert_eq!(out, rgba);
    }

    #[test]
    fn scopes_downscale_nearest_rejects_degenerate_inputs() {
        assert!(scopes_downscale_nearest(&[], 0, 0, 320).is_none());
        assert!(scopes_downscale_nearest(&[0u8; 16], 0, 2, 320).is_none());
        assert!(scopes_downscale_nearest(&[0u8; 15], 2, 2, 320).is_none(), "short buffer");
        assert!(scopes_downscale_nearest(&[0u8; 16], 2, 2, 0).is_none(), "zero cap");
        assert!(
            scopes_downscale_nearest(&[0u8; 16], u32::MAX, u32::MAX, 320).is_none(),
            "overflowing dims"
        );
    }

    #[test]
    fn scope_compute_frame_borrows_small_frames_and_downscales_large_ones() {
        // Within the cap: borrowed, exact bytes/dims (exact counts
        // for the builders, zero copy).
        let small = [7u8; 16];
        let frame = scope_compute_frame(&small, 2, 2).expect("small frame usable");
        assert!(matches!(frame, ScopeComputeFrame::Borrowed(..)));
        assert_eq!(frame.rgba(), &small);
        assert_eq!((frame.width(), frame.height()), (2, 2));

        // Above the cap: one owned downscale to 320x240, shared by
        // every enabled scope instead of three full-frame scans.
        let big = vec![200u8; 640 * 480 * 4];
        let frame = scope_compute_frame(&big, 640, 480).expect("large frame usable");
        assert!(matches!(frame, ScopeComputeFrame::Owned(..)));
        assert_eq!((frame.width(), frame.height()), (320, 240));
        assert_eq!(frame.rgba().len(), 320 * 240 * 4);
        // The builders now scan the sampled frame: histogram totals
        // count sampled pixels, not source pixels (painters
        // normalise by each channel's max, so shapes are unaffected).
        let hist =
            crate::color::histogram_from_rgba(frame.rgba(), frame.width(), frame.height())
                .expect("sampled frame builds a histogram");
        assert_eq!(hist.total_pixels, 320 * 240);
        assert_eq!(hist.red[200], 320 * 240);

        // Degenerate inputs stay `None` (paint_scopes' existing gate).
        assert!(scope_compute_frame(&[], 0, 0).is_none());
        assert!(scope_compute_frame(&small[..15], 2, 2).is_none());
        assert!(scope_compute_frame(&small, u32::MAX, u32::MAX).is_none());
    }

    #[test]
    fn paint_scopes_smoke_headless_tiny_frame() {
        // 2x2 frame: red, green, blue, white (alpha opaque).
        let rgba: [u8; 16] = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let all_on = ScopesPanelState {
            show_histogram: true,
            show_waveform: true,
            show_vectorscope: true,
        };
        let ctx = Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // All scopes on, through both entry points, and each
                // single-scope state: painting must never panic.
                paint_scopes(ui, &rgba, 2, 2, &all_on);
                render_scopes_panel(ui, &rgba, 2, 2, &all_on);
                paint_scopes(
                    ui,
                    &rgba,
                    2,
                    2,
                    &ScopesPanelState {
                        show_histogram: true,
                        ..Default::default()
                    },
                );
                paint_scopes(
                    ui,
                    &rgba,
                    2,
                    2,
                    &ScopesPanelState {
                        show_waveform: true,
                        ..Default::default()
                    },
                );
                paint_scopes(
                    ui,
                    &rgba,
                    2,
                    2,
                    &ScopesPanelState {
                        show_vectorscope: true,
                        ..Default::default()
                    },
                );
                // All-off paints nothing (zero allocation) even with
                // a usable frame, and a 1x1 frame builds every scope.
                paint_scopes(ui, &rgba, 2, 2, &ScopesPanelState::default());
                paint_scopes(ui, &rgba[..4], 1, 1, &all_on);
            });
        });
    }

    #[test]
    fn paint_scopes_headless_frame_above_scope_cap() {
        // 640x360 (> SCOPES_MAX_DIMENSION): exercises the shared
        // downscaled compute frame through all three painters.
        let rgba = vec![128u8; 640 * 360 * 4];
        let all_on = ScopesPanelState {
            show_histogram: true,
            show_waveform: true,
            show_vectorscope: true,
        };
        let ctx = Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                paint_scopes(ui, &rgba, 640, 360, &all_on);
            });
        });
    }

    #[test]
    fn paint_scopes_degenerate_inputs_no_panic_headless() {
        let rgba: [u8; 16] = [128u8; 16];
        let all_on = ScopesPanelState {
            show_histogram: true,
            show_waveform: true,
            show_vectorscope: true,
        };
        let all_off = ScopesPanelState::default();
        let ctx = Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for state in [&all_on, &all_off] {
                    paint_scopes(ui, &[], 0, 0, state);
                    paint_scopes(ui, &[], 2, 2, state);
                    paint_scopes(ui, &rgba, 0, 2, state);
                    paint_scopes(ui, &rgba, 2, 0, state);
                    paint_scopes(ui, &rgba[..15], 2, 2, state);
                    paint_scopes(ui, &rgba, u32::MAX, u32::MAX, state);
                    render_scopes_panel(ui, &[], 0, 0, state);
                }
            });
        });
    }

    // --- preview guide overlays (T2634) ------------------------------------

    #[test]
    fn guides_state_defaults_toggles_presets_and_pane_ownership() {
        // All-off default, mirroring `ScopesPanelState` (see the
        // struct docs): a default pane/guide state paints nothing.
        let default = GuidesState::default();
        assert_eq!(default, GuidesState::new());
        assert_eq!(
            default,
            GuidesState {
                show_center_lines: false,
                show_thirds_grid: false,
                show_title_safe: false,
                show_action_safe: false,
            }
        );
        assert!(!default.any_enabled());
        assert!(!default.safe_margins_enabled());

        // The T2291 preset is exactly thirds + centre, no safe rects.
        assert_eq!(
            GuidesState::thirds_and_center(),
            GuidesState {
                show_center_lines: true,
                show_thirds_grid: true,
                show_title_safe: false,
                show_action_safe: false,
            }
        );

        // Each toggle flips only its own flag.
        let mut only_center = GuidesState::default();
        only_center.toggle_center_lines();
        assert_eq!(
            only_center,
            GuidesState {
                show_center_lines: true,
                ..Default::default()
            }
        );
        only_center.toggle_center_lines();
        assert_eq!(only_center, GuidesState::default(), "toggle is its own inverse");

        let mut state = GuidesState::default();
        state.toggle_thirds_grid();
        assert!(state.show_thirds_grid && !state.show_center_lines && state.any_enabled());
        state.toggle_title_safe();
        assert!(state.show_title_safe && !state.show_action_safe);
        state.toggle_action_safe();
        assert!(state.show_action_safe);
        assert!(state.any_enabled());
        assert!(state.safe_margins_enabled());

        // Web's combined safe-margins checkbox: both rects together,
        // centre/thirds untouched.
        let mut margins = GuidesState::thirds_and_center();
        margins.set_safe_margins(true);
        assert_eq!(
            margins,
            GuidesState {
                show_center_lines: true,
                show_thirds_grid: true,
                show_title_safe: true,
                show_action_safe: true,
            }
        );
        margins.set_safe_margins(false);
        assert_eq!(margins, GuidesState::thirds_and_center());
        assert!(!margins.safe_margins_enabled());

        // Pane ownership (caller-owned like `crop`/`zoom_percent`):
        // default pane is all-off, the setter stores verbatim, and
        // source load/clear preserve the value.
        let mut pane = PreviewPane::default();
        assert_eq!(pane.guides, GuidesState::default());
        assert_eq!(pane.guides_state(), &GuidesState::default());
        let wanted = GuidesState {
            show_title_safe: true,
            ..GuidesState::thirds_and_center()
        };
        pane.set_guides(wanted);
        assert_eq!(pane.guides, wanted);
        assert_eq!(pane.guides_state(), &wanted);
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        assert_eq!(pane.guides_state(), &wanted, "load_source preserves guides");
        pane.clear_source();
        assert_eq!(pane.guides_state(), &wanted, "clear_source preserves guides");
    }

    #[test]
    fn guide_inset_rect_table_odd_sizes_and_degenerates() {
        assert_eq!(GUIDE_TITLE_SAFE_INSET_FRACTION, 0.10);
        assert_eq!(GUIDE_ACTION_SAFE_INSET_FRACTION, 0.05);

        let assert_rect = |actual: Rect, min: Pos2, max: Pos2| {
            let eps = 1e-3;
            assert!((actual.min.x - min.x).abs() < eps, "{actual:?} min != {min:?}");
            assert!((actual.min.y - min.y).abs() < eps, "{actual:?} min != {min:?}");
            assert!((actual.max.x - max.x).abs() < eps, "{actual:?} max != {max:?}");
            assert!((actual.max.y - max.y).abs() < eps, "{actual:?} max != {max:?}");
        };

        // Clean frame: (10,20)..(110,70), 100x50.
        let frame = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 70.0));
        assert_eq!(guide_inset_rect(frame, 0.0), Some(frame), "zero inset is identity");
        assert_rect(
            title_safe_rect(frame).expect("title-safe rect"),
            Pos2::new(20.0, 25.0),
            Pos2::new(100.0, 65.0),
        );
        assert_rect(
            action_safe_rect(frame).expect("action-safe rect"),
            Pos2::new(15.0, 22.5),
            Pos2::new(105.0, 67.5),
        );
        // The wrappers are exactly the generic inset at the constants.
        assert_eq!(
            title_safe_rect(frame),
            guide_inset_rect(frame, GUIDE_TITLE_SAFE_INSET_FRACTION)
        );
        assert_eq!(
            action_safe_rect(frame),
            guide_inset_rect(frame, GUIDE_ACTION_SAFE_INSET_FRACTION)
        );

        // Odd offset/size: (3,5)..(102,54), 99x49 — insets are
        // fractions of each axis, so x and y insets differ.
        let odd = Rect::from_min_size(Pos2::new(3.0, 5.0), Vec2::new(99.0, 49.0));
        assert_rect(
            title_safe_rect(odd).expect("title-safe rect"),
            Pos2::new(12.9, 9.9),
            Pos2::new(92.1, 49.1),
        );
        assert_rect(
            action_safe_rect(odd).expect("action-safe rect"),
            Pos2::new(7.95, 7.45),
            Pos2::new(97.05, 51.55),
        );

        // Safe-rect selection + order (title then action).
        let all_safe = GuidesState {
            show_title_safe: true,
            show_action_safe: true,
            ..Default::default()
        };
        let rects = guide_safe_rects(frame, &all_safe);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0], title_safe_rect(frame).expect("title-safe"));
        assert_eq!(rects[1], action_safe_rect(frame).expect("action-safe"));
        assert_eq!(
            guide_safe_rects(
                frame,
                &GuidesState {
                    show_action_safe: true,
                    ..Default::default()
                },
            ),
            vec![action_safe_rect(frame).expect("action-safe")]
        );
        assert!(guide_safe_rects(frame, &GuidesState::default()).is_empty());

        // Degenerate frames: no rect, whatever the inset/flags.
        let bad_frames = [
            Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(0.0, 10.0)),
            Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(10.0, 0.0)),
            Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(5.0, 20.0)),
            Rect::from_min_max(Pos2::new(f32::NAN, 0.0), Pos2::new(10.0, 10.0)),
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(f32::INFINITY, 10.0)),
        ];
        for bad in bad_frames {
            assert_eq!(guide_inset_rect(bad, 0.1), None, "{bad:?}");
            assert_eq!(title_safe_rect(bad), None, "{bad:?}");
            assert_eq!(action_safe_rect(bad), None, "{bad:?}");
            assert!(guide_safe_rects(bad, &all_safe).is_empty(), "{bad:?}");
        }

        // Degenerate insets on a valid frame.
        for bad_inset in [-0.1f32, 0.5, 0.75, 1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(guide_inset_rect(frame, bad_inset), None, "inset={bad_inset}");
        }
    }

    #[test]
    fn guide_line_segments_geometry_table_and_flag_counts() {
        let frame = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 70.0));
        let all_on = GuidesState {
            show_center_lines: true,
            show_thirds_grid: true,
            show_title_safe: true,
            show_action_safe: true,
        };
        // Exact paint order: centre V/H, thirds (1/3 V/H, 2/3 V/H),
        // title-safe perimeter (top/right/bottom/left), action-safe
        // perimeter.
        let expected: [((f32, f32), (f32, f32)); 14] = [
            ((60.0, 20.0), (60.0, 70.0)),
            ((10.0, 45.0), (110.0, 45.0)),
            ((43.3333, 20.0), (43.3333, 70.0)),
            ((10.0, 36.6667), (110.0, 36.6667)),
            ((76.6667, 20.0), (76.6667, 70.0)),
            ((10.0, 53.3333), (110.0, 53.3333)),
            ((20.0, 25.0), (100.0, 25.0)),
            ((100.0, 25.0), (100.0, 65.0)),
            ((100.0, 65.0), (20.0, 65.0)),
            ((20.0, 65.0), (20.0, 25.0)),
            ((15.0, 22.5), (105.0, 22.5)),
            ((105.0, 22.5), (105.0, 67.5)),
            ((105.0, 67.5), (15.0, 67.5)),
            ((15.0, 67.5), (15.0, 22.5)),
        ];
        let segments = guide_line_segments(frame, &all_on);
        assert_eq!(segments.len(), expected.len());
        for (actual, ((ax, ay), (bx, by))) in segments.iter().zip(expected) {
            let eps = 1e-3;
            assert!((actual.0.x - ax).abs() < eps, "{actual:?} from.x != {ax}");
            assert!((actual.0.y - ay).abs() < eps, "{actual:?} from.y != {ay}");
            assert!((actual.1.x - bx).abs() < eps, "{actual:?} to.x != {bx}");
            assert!((actual.1.y - by).abs() < eps, "{actual:?} to.y != {by}");
        }

        // Per-flag segment counts.
        let count = |state: &GuidesState| guide_line_segments(frame, state).len();
        assert_eq!(count(&GuidesState::default()), 0);
        assert_eq!(
            count(&GuidesState {
                show_center_lines: true,
                ..Default::default()
            }),
            2
        );
        assert_eq!(
            count(&GuidesState {
                show_thirds_grid: true,
                ..Default::default()
            }),
            4
        );
        assert_eq!(
            count(&GuidesState {
                show_title_safe: true,
                ..Default::default()
            }),
            4
        );
        assert_eq!(
            count(&GuidesState {
                show_action_safe: true,
                ..Default::default()
            }),
            4
        );
        assert_eq!(count(&GuidesState::thirds_and_center()), 6);
        let mut margins_only = GuidesState::default();
        margins_only.set_safe_margins(true);
        assert_eq!(count(&margins_only), 8);

        // Invalid frames yield no segments even with every flag on.
        for bad in [
            Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::ZERO),
            Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(5.0, 20.0)),
            Rect::from_min_max(Pos2::new(0.0, f32::NAN), Pos2::new(10.0, 10.0)),
        ] {
            assert!(guide_line_segments(bad, &all_on).is_empty(), "{bad:?}");
        }

        // Odd-size frame: every endpoint stays inside the frame
        // (edges inclusive) and the centre is the frame centre.
        let odd = Rect::from_min_size(Pos2::new(3.0, 5.0), Vec2::new(99.0, 49.0));
        let odd_segments = guide_line_segments(odd, &all_on);
        assert_eq!(odd_segments.len(), 14);
        for segment in &odd_segments {
            for point in [segment.0, segment.1] {
                assert!(
                    point.x >= odd.left() - 1e-4
                        && point.x <= odd.right() + 1e-4
                        && point.y >= odd.top() - 1e-4
                        && point.y <= odd.bottom() + 1e-4,
                    "{point:?} outside {odd:?}"
                );
            }
        }
        assert!((odd_segments[0].0.x - 52.5).abs() < 1e-3, "centre x: {:?}", odd_segments[0]);
        assert!((odd_segments[1].0.y - 29.5).abs() < 1e-3, "centre y: {:?}", odd_segments[1]);
    }

    #[test]
    fn guides_follow_the_cropped_fitted_rect() {
        // T2564 interplay: the grab/pump crop the pixels to cropped
        // dims, `ui` fits *that* aspect, and the guides are computed
        // over the fitted rect — so a horizontal crop of a 2:1 source
        // to square must move the guides to the square fitted rect,
        // not the uncropped letterbox.
        let crop = CropRect::new(0.25, 0.0, 0.25, 0.0);
        let (effective, grab_w, grab_h) = cropped_grab_dims(Some(&crop), 1000, 500);
        assert!(effective.is_some());
        assert_eq!((grab_w, grab_h), (500, 500));

        let picture = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0));
        let fitted = fit_rect(grab_w as f32, grab_h as f32, picture);
        let eps = 1e-3;
        assert!((fitted.min.x - 50.0).abs() < eps, "fitted min: {:?}", fitted.min);
        assert!((fitted.min.y - 0.0).abs() < eps, "fitted min: {:?}", fitted.min);
        assert!((fitted.max.x - 150.0).abs() < eps, "fitted max: {:?}", fitted.max);
        assert!((fitted.max.y - 100.0).abs() < eps, "fitted max: {:?}", fitted.max);

        let all_on = GuidesState {
            show_center_lines: true,
            show_thirds_grid: true,
            show_title_safe: true,
            show_action_safe: true,
        };
        let segments = guide_line_segments(fitted, &all_on);
        assert_eq!(segments.len(), 14);
        for segment in &segments {
            for point in [segment.0, segment.1] {
                assert!(
                    point.x >= fitted.left() - eps && point.x <= fitted.right() + eps,
                    "{point:?} x outside cropped fitted rect {fitted:?}"
                );
                assert!(
                    point.y >= fitted.top() - eps && point.y <= fitted.bottom() + eps,
                    "{point:?} y outside cropped fitted rect {fitted:?}"
                );
            }
        }
        // Centre cross of the square fitted rect, and its title-safe
        // rect (10% of 100x100 inside (50,0)..(150,100)).
        assert!((segments[0].0.x - 100.0).abs() < eps, "centre x: {:?}", segments[0]);
        assert!((segments[0].0.y - 0.0).abs() < eps, "centre top: {:?}", segments[0]);
        assert!((segments[0].1.x - 100.0).abs() < eps, "centre x: {:?}", segments[0]);
        assert!((segments[0].1.y - 100.0).abs() < eps, "centre bottom: {:?}", segments[0]);
        let title = title_safe_rect(fitted).expect("title-safe rect");
        assert!((title.min.x - 60.0).abs() < eps, "title min: {:?}", title.min);
        assert!((title.min.y - 10.0).abs() < eps, "title min: {:?}", title.min);
        assert!((title.max.x - 140.0).abs() < eps, "title max: {:?}", title.max);
        assert!((title.max.y - 90.0).abs() < eps, "title max: {:?}", title.max);
        // The uncropped 2:1 fit would fill the whole picture and put
        // its title-safe rect elsewhere — guides must not use it.
        let uncropped = fit_rect(1000.0, 500.0, picture);
        assert_ne!(title_safe_rect(fitted), title_safe_rect(uncropped));
    }

    #[test]
    fn paint_guides_smoke_headless_and_degenerate() {
        let frame = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 70.0));
        let all_on = GuidesState {
            show_center_lines: true,
            show_thirds_grid: true,
            show_title_safe: true,
            show_action_safe: true,
        };
        let singles = [
            GuidesState {
                show_center_lines: true,
                ..Default::default()
            },
            GuidesState {
                show_thirds_grid: true,
                ..Default::default()
            },
            GuidesState {
                show_title_safe: true,
                ..Default::default()
            },
            GuidesState {
                show_action_safe: true,
                ..Default::default()
            },
        ];
        let ctx = Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let painter = ui.painter();
                let legacy = GuidesState::thirds_and_center();
                for state in [&all_on, &legacy] {
                    paint_guides(painter, frame, state);
                }
                for state in &singles {
                    paint_guides(painter, frame, state);
                }
                // All-off and degenerate rects paint nothing (and
                // must not panic); the clipped painter mirrors the
                // zoomed-past-100 `ui` path.
                paint_guides(painter, frame, &GuidesState::default());
                for bad in [
                    Rect::from_min_size(Pos2::ZERO, Vec2::ZERO),
                    Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(5.0, 20.0)),
                    Rect::from_min_max(Pos2::new(f32::NAN, 0.0), Pos2::new(10.0, 10.0)),
                ] {
                    paint_guides(painter, bad, &all_on);
                }
                let clipped = painter.with_clip_rect(frame);
                paint_guides(&clipped, frame, &all_on);

                // The integrated `ui` paint path (no texture: the
                // placeholder + transport bar still draw) with
                // guides enabled must not panic.
                let mut pane = PreviewPane::default();
                pane.set_guides(all_on);
                pane.ui(ui);
            });
        });
    }

    // --- planar anchor quad overlay (T2682) --------------------------------

    #[test]
    fn pane_set_planar_quad_sanitizes_clears_edited_and_never_invalidates_grab() {
        let mut pane = PreviewPane::default();
        // Hidden by default: nothing painted, nothing to consume.
        assert_eq!(pane.planar_quad, None);
        assert_eq!(pane.planar_quad_state(), None);
        assert!(!pane.planar_quad_edited);
        assert_eq!(pane.take_planar_quad_edit(), None);

        // Sanitising mirrors the inspector (T2674): finite values
        // clamp to `0..=1` (`-0.0` normalised), non-finite values
        // fall back to the inset-10% default component.
        pane.set_planar_quad(Some([
            -0.5, 2.0, f32::NAN, 0.25, -0.0, 1.0, 0.5, f32::INFINITY,
        ]));
        let expected = [0.0, 1.0, 0.9, 0.25, 0.0, 1.0, 0.5, 0.9];
        assert_eq!(pane.planar_quad, Some(expected));
        assert_eq!(pane.planar_quad_state(), Some(expected));
        assert!(expected[4].is_sign_positive(), "-0.0 normalised to 0.0");
        assert!(!pane.planar_quad_edited, "the feed is not a drag edit");

        // Paint-only: unlike `set_crop`, a quad change (or clear)
        // invalidates NOTHING — both grab trackers survive, at the
        // same paused frame and with a new value.
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        pane.last_grabbed_frame = Some(7);
        pane.last_attempted_key = Some(request_key(
            &PreviewSource::new("clip.mov", 640, 360),
            0.0,
            30.0,
            0,
            0,
            0,
            0,
            0,
            0,
        ));
        pane.set_planar_quad(Some(PLANAR_QUAD_DEFAULT_FRACTIONS));
        assert_eq!(pane.last_grabbed_frame(), Some(7), "quad set keeps grab tracker");
        assert!(pane.last_attempted_key.is_some(), "quad set keeps grab key");
        pane.set_planar_quad(None);
        assert_eq!(pane.planar_quad, None);
        assert_eq!(pane.last_grabbed_frame(), Some(7), "quad clear keeps grab tracker");
        assert!(pane.last_attempted_key.is_some(), "quad clear keeps grab key");

        // Caller-owned like `crop`/`guides`: source load/clear
        // preserve the quad.
        pane.set_planar_quad(Some(PLANAR_QUAD_DEFAULT_FRACTIONS));
        pane.clear_source();
        assert_eq!(pane.planar_quad_state(), Some(PLANAR_QUAD_DEFAULT_FRACTIONS));
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        assert_eq!(pane.planar_quad_state(), Some(PLANAR_QUAD_DEFAULT_FRACTIONS));

        // Edited-flag lifecycle (the drag write-back contract): a
        // simulated drag edit is consumed exactly once by
        // `take_planar_quad_edit`, and a fresh feed clears a
        // pending edit without reporting it.
        pane.planar_quad_edited = true;
        assert_eq!(
            pane.take_planar_quad_edit(),
            Some(PLANAR_QUAD_DEFAULT_FRACTIONS)
        );
        assert!(!pane.planar_quad_edited, "take clears the flag");
        assert_eq!(pane.take_planar_quad_edit(), None, "consumed once");
        pane.planar_quad_edited = true;
        pane.set_planar_quad(Some(PLANAR_QUAD_DEFAULT_FRACTIONS));
        assert!(!pane.planar_quad_edited, "feed clears a pending edit");
        assert_eq!(pane.take_planar_quad_edit(), None);
    }

    #[test]
    fn planar_quad_screen_positions_table_odd_rects_clamping_and_crop() {
        let assert_pos = |actual: Pos2, expected: (f32, f32)| {
            let eps = 1e-3;
            assert!((actual.x - expected.0).abs() < eps, "{actual:?} x != {:?}", expected.0);
            assert!((actual.y - expected.1).abs() < eps, "{actual:?} y != {:?}", expected.1);
        };

        // Odd offset/size, no crop (identity mapping): 99x49 at
        // (3, 5) — insets are fractions of each axis, so x and y
        // land differently.
        let odd = Rect::from_min_size(Pos2::new(3.0, 5.0), Vec2::new(99.0, 49.0));
        let positions =
            planar_quad_screen_positions(odd, None, PLANAR_QUAD_DEFAULT_FRACTIONS)
                .expect("odd frame positions");
        assert_pos(positions[0], (12.9, 9.9));
        assert_pos(positions[1], (92.1, 9.9));
        assert_pos(positions[2], (92.1, 49.1));
        assert_pos(positions[3], (12.9, 49.1));
        assert_eq!(PLANAR_QUAD_DEFAULT_FRACTIONS, [0.1, 0.1, 0.9, 0.1, 0.9, 0.9, 0.1, 0.9]);
        assert_eq!(PLANAR_QUAD_CORNER_LABELS, ["TL", "TR", "BR", "BL"]);

        // Full-frame corners land exactly on the fitted edges;
        // out-of-range / non-finite fractions clamp (or repair)
        // to the fitted rect — every painted corner inside, edges
        // inclusive.
        let frame = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 70.0));
        let edges = planar_quad_screen_positions(frame, None, [0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0])
            .expect("edge positions");
        assert_pos(edges[0], (10.0, 20.0));
        assert_pos(edges[1], (110.0, 20.0));
        assert_pos(edges[2], (110.0, 70.0));
        assert_pos(edges[3], (10.0, 20.0 + 50.0));
        let wild = planar_quad_screen_positions(
            frame,
            None,
            [-0.5, 2.0, 1.5, -1.0, f32::NAN, f32::INFINITY, 0.5, 0.5],
        )
        .expect("wild positions");
        // Sanitised to [(0,1), (1,0), (0.9,0.9), (0.5,0.5)].
        assert_pos(wild[0], (10.0, 70.0));
        assert_pos(wild[1], (110.0, 20.0));
        assert_pos(wild[2], (100.0, 65.0));
        assert_pos(wild[3], (60.0, 45.0));
        for pos in wild {
            assert!(
                pos.x >= frame.left() && pos.x <= frame.right()
                    && pos.y >= frame.top() && pos.y <= frame.bottom(),
                "{pos:?} outside {frame:?}"
            );
        }

        // Crop remap (T2564 interplay, T2682): the texture shows
        // source x `0.25..=0.75`, so source fractions map through
        // that window into the fitted rect; a corner in the
        // cropped-away margin clamps to the fitted edge.
        let crop = CropRect::new(0.25, 0.0, 0.25, 0.0);
        let cropped = planar_quad_screen_positions(
            frame,
            Some(&crop),
            [0.25, 0.0, 0.75, 0.0, 0.75, 1.0, 0.25, 1.0],
        )
        .expect("cropped positions");
        assert_pos(cropped[0], (10.0, 20.0));
        assert_pos(cropped[1], (110.0, 20.0));
        assert_pos(cropped[2], (110.0, 70.0));
        assert_pos(cropped[3], (10.0, 70.0));
        let clamped = planar_quad_screen_positions(
            frame,
            Some(&crop),
            [0.0, 0.5, 0.5, 0.5, 1.0, 0.5, 1.0, 0.5],
        )
        .expect("clamped cropped positions");
        assert_pos(clamped[0], (10.0, 45.0));
        assert_pos(clamped[1], (60.0, 45.0));
        assert_pos(clamped[2], (110.0, 45.0));

        // Invalid frames yield no positions, whatever the quad.
        for bad in [
            Rect::from_min_size(Pos2::ZERO, Vec2::ZERO),
            Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(5.0, 20.0)),
            Rect::from_min_max(Pos2::new(f32::NAN, 0.0), Pos2::new(10.0, 10.0)),
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(f32::INFINITY, 10.0)),
        ] {
            assert_eq!(
                planar_quad_screen_positions(bad, None, PLANAR_QUAD_DEFAULT_FRACTIONS),
                None,
                "{bad:?}"
            );
        }

        // Inverse mapping: a painted position reads back as the
        // source fraction, clamped at the fitted edges — and
        // through a crop, at the crop window's edge fractions.
        let frac = planar_fraction_from_screen_pos(frame, None, Pos2::new(60.0, 45.0))
            .expect("centre fraction");
        assert!((frac.0 - 0.5).abs() < 1e-6 && (frac.1 - 0.5).abs() < 1e-6, "{frac:?}");
        let frac = planar_fraction_from_screen_pos(frame, None, Pos2::new(-100.0, 999.0))
            .expect("outside fraction clamps");
        assert_eq!(frac, (0.0, 1.0));
        let frac = planar_fraction_from_screen_pos(frame, Some(&crop), Pos2::new(60.0, 45.0))
            .expect("cropped centre fraction");
        assert!((frac.0 - 0.5).abs() < 1e-6 && (frac.1 - 0.5).abs() < 1e-6, "{frac:?}");
        let frac = planar_fraction_from_screen_pos(frame, Some(&crop), Pos2::new(10.0, 20.0))
            .expect("cropped corner fraction");
        assert!((frac.0 - 0.25).abs() < 1e-6 && frac.1.abs() < 1e-6, "{frac:?}");
        assert_eq!(
            planar_fraction_from_screen_pos(
                Rect::from_min_size(Pos2::ZERO, Vec2::ZERO),
                None,
                Pos2::ZERO
            ),
            None
        );
        assert_eq!(
            planar_fraction_from_screen_pos(frame, None, Pos2::new(f32::NAN, 0.0)),
            None
        );
    }

    #[test]
    fn planar_handle_hit_test_and_dragged_corner_math() {
        let frame = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 70.0));
        let quad = PLANAR_QUAD_DEFAULT_FRACTIONS;
        let positions = planar_quad_screen_positions(frame, None, quad).expect("positions");
        let rects = planar_quad_handle_rects(frame, None, quad).expect("handle rects");
        for (index, (pos, rect)) in positions.iter().zip(rects.iter()).enumerate() {
            let center = rect.center();
            assert!(
                (center.x - pos.x).abs() < 1e-4 && (center.y - pos.y).abs() < 1e-4,
                "handle {index} centred on its corner: {center:?} vs {pos:?}"
            );
            assert!(
                (rect.width() - 2.0 * PLANAR_QUAD_HANDLE_HIT_HALF_SIZE).abs() < 1e-6
                    && (rect.height() - 2.0 * PLANAR_QUAD_HANDLE_HIT_HALF_SIZE).abs() < 1e-6,
                "handle {index} is the 18pt grab box: {rect:?}"
            );
            // Centre and just-inside hit; just-outside misses.
            assert_eq!(planar_quad_handle_at(frame, None, quad, *pos), Some(index));
            let inside = Pos2::new(
                pos.x + PLANAR_QUAD_HANDLE_HIT_HALF_SIZE - 0.5,
                pos.y,
            );
            assert_eq!(planar_quad_handle_at(frame, None, quad, inside), Some(index), "{index}");
        }
        // Far away / between handles: no owner.
        assert_eq!(planar_quad_handle_at(frame, None, quad, frame.center()), None);
        assert_eq!(planar_quad_handle_at(frame, None, quad, Pos2::new(0.0, 0.0)), None);
        assert_eq!(
            planar_quad_handle_at(frame, None, quad, Pos2::new(f32::NAN, 45.0)),
            None
        );
        // Collapsed quad: every handle overlaps; first-match
        // (TL) wins deterministically.
        let collapsed = [0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5];
        assert_eq!(
            planar_quad_handle_at(frame, None, collapsed, frame.center()),
            Some(0)
        );
        // Invalid frame: no handle anywhere.
        assert_eq!(
            planar_quad_handle_at(
                Rect::from_min_size(Pos2::ZERO, Vec2::ZERO),
                None,
                quad,
                Pos2::ZERO
            ),
            None
        );

        // Drag math, uncropped: TL (0.1, 0.1) by (+10, +5)px on a
        // 100x50 frame -> (0.2, 0.2); other corners untouched.
        let moved = planar_quad_corner_after_drag(quad, 0, Vec2::new(10.0, 5.0), frame, None)
            .expect("dragged quad");
        assert!((moved[0] - 0.2).abs() < 1e-6 && (moved[1] - 0.2).abs() < 1e-6, "{moved:?}");
        assert_eq!(&moved[2..], &quad[2..], "only the dragged corner moves");
        // Clamped inside the fitted rect (and so the source):
        // a huge drag pins to the opposite corner fraction.
        let pinned = planar_quad_corner_after_drag(
            quad, 0, Vec2::new(-1000.0, 1000.0), frame, None,
        )
        .expect("pinned quad");
        assert_eq!((pinned[0], pinned[1]), (0.0, 1.0));
        // Non-finite delta components count as zero.
        let still = planar_quad_corner_after_drag(
            quad,
            2,
            Vec2::new(f32::NAN, f32::INFINITY),
            frame,
            None,
        )
        .expect("still quad");
        assert_eq!(still, quad);
        // Out-of-range corner / invalid frame: no move.
        assert_eq!(
            planar_quad_corner_after_drag(quad, 4, Vec2::new(1.0, 1.0), frame, None),
            None
        );
        assert_eq!(
            planar_quad_corner_after_drag(
                quad,
                0,
                Vec2::new(1.0, 1.0),
                Rect::from_min_size(Pos2::ZERO, Vec2::ZERO),
                None,
            ),
            None
        );

        // Drag math through a crop: BR source (0.75, 0.9) is
        // painted (1.0, 0.9) of the crop window `x 0.25..=0.75`;
        // -50px x (half the 100px frame) -> painted 0.5 -> source
        // 0.5, and +5px y clamps painted y to 1.0 -> source 1.0.
        let crop = CropRect::new(0.25, 0.0, 0.25, 0.0);
        let cropped_quad = [0.25, 0.1, 0.75, 0.1, 0.75, 0.9, 0.25, 0.9];
        let moved = planar_quad_corner_after_drag(
            cropped_quad, 2, Vec2::new(-50.0, 5.0), frame, Some(&crop),
        )
        .expect("cropped dragged quad");
        assert!((moved[4] - 0.5).abs() < 1e-6 && (moved[5] - 1.0).abs() < 1e-6, "{moved:?}");
        assert_eq!(&moved[0..4], &cropped_quad[0..4]);
        assert_eq!(&moved[6..8], &cropped_quad[6..8]);
    }

    #[test]
    fn paint_planar_quad_smoke_headless_and_pane_ui_with_quad() {
        let frame = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 70.0));
        let crop = CropRect::new(0.25, 0.0, 0.25, 0.0);
        let ctx = Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let painter = ui.painter();
                // Direct paint: plain, cropped, clamped-garbage
                // quad, clipped painter (the zoomed `ui` path),
                // and degenerate rects (paint nothing, no panic).
                paint_planar_quad(painter, frame, None, PLANAR_QUAD_DEFAULT_FRACTIONS);
                paint_planar_quad(painter, frame, Some(&crop), PLANAR_QUAD_DEFAULT_FRACTIONS);
                paint_planar_quad(
                    painter,
                    frame,
                    None,
                    [-1.0, 2.0, f32::NAN, 0.0, 1.0, 1.0, 0.5, f32::INFINITY],
                );
                let clipped = painter.with_clip_rect(frame);
                paint_planar_quad(&clipped, frame, None, PLANAR_QUAD_DEFAULT_FRACTIONS);
                for bad in [
                    Rect::from_min_size(Pos2::ZERO, Vec2::ZERO),
                    Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(5.0, 20.0)),
                    Rect::from_min_max(Pos2::new(f32::NAN, 0.0), Pos2::new(10.0, 10.0)),
                ] {
                    paint_planar_quad(painter, bad, None, PLANAR_QUAD_DEFAULT_FRACTIONS);
                }

                // The integrated `ui` path: with a quad fed, the
                // pane (no texture here: placeholder + transport
                // bar, so no handles are interacted) must not
                // panic and must not report a drag edit.
                let mut pane = PreviewPane::default();
                pane.set_planar_quad(Some(PLANAR_QUAD_DEFAULT_FRACTIONS));
                pane.ui(ui);
                assert!(!pane.planar_quad_edited);
                assert_eq!(pane.take_planar_quad_edit(), None);
                // And with no quad at all (the default path).
                let mut bare = PreviewPane::default();
                bare.ui(ui);
            });
        });
        // Handling rects follow the same invalid-frame rule.
        assert_eq!(
            planar_quad_handle_rects(
                Rect::from_min_size(Pos2::ZERO, Vec2::ZERO),
                None,
                PLANAR_QUAD_DEFAULT_FRACTIONS
            ),
            None
        );
    }

    // --- caption cue overlay (T3040) ---------------------------------------

    fn test_caption_subtitle(
        text: &str,
        start_time: f64,
        end_time: f64,
    ) -> crate::model::Subtitle {
        crate::model::Subtitle {
            id: "cue-1".to_string(),
            text: text.to_string(),
            start_time,
            end_time,
            style: None,
            words: None,
            animation_style: None,
            speaker: None,
            speaker_base: None,
            language: None,
            caption_track_id: None,
            hidden: None,
            cue_settings: None,
            extra: Default::default(),
        }
    }

    fn test_caption_style(
        color: &str,
        background_color: &str,
        font_size: f64,
        position: &str,
    ) -> crate::model::SubtitleStyle {
        crate::model::SubtitleStyle {
            font_family: "Arial".to_string(),
            font_size,
            color: color.to_string(),
            background_color: background_color.to_string(),
            position: position.to_string(),
            highlight_color: None,
            upcoming_color: None,
            stroke_color: None,
            stroke_width: None,
            shadow_color: None,
            shadow_blur: None,
            shadow_offset_x: None,
            shadow_offset_y: None,
            box_padding_x: None,
            box_padding_y: None,
            box_radius: None,
            safe_margin: None,
            extra: Default::default(),
        }
    }

    #[test]
    fn active_caption_cue_indices_window_hidden_blank_and_sort() {
        // Index map: 0 visible [1,3), 1 hidden, 2 blank, 3 degenerate
        // (end == start), 4 reversed, 5 visible [0,2), 6 visible
        // [3,5), 7 explicitly-visible [0,10).
        let mut cues = vec![
            test_caption_subtitle("a", 1.0, 3.0),
            test_caption_subtitle("hidden", 1.0, 3.0),
            test_caption_subtitle("  ", 1.0, 3.0),
            test_caption_subtitle("flat", 2.0, 2.0),
            test_caption_subtitle("reversed", 4.0, 2.0),
            test_caption_subtitle("early", 0.0, 2.0),
            test_caption_subtitle("late", 3.0, 5.0),
            test_caption_subtitle("shown", 0.0, 10.0),
        ];
        cues[1].hidden = Some(true);
        cues[7].hidden = Some(false);

        // T2983 parity: the hidden cue (1) is skipped at every
        // playhead where burn-in would skip it — and so are the
        // blank (2), flat (3) and reversed (4) cues.
        assert_eq!(active_caption_cue_indices(&cues, 0.5), vec![5, 7]);
        assert_eq!(active_caption_cue_indices(&cues, 1.0), vec![5, 7, 0]);
        assert_eq!(active_caption_cue_indices(&cues, 2.5), vec![7, 0]);
        // Boundaries: [start, end) — at t == end the cue is gone, at
        // t == start it is present.
        assert_eq!(active_caption_cue_indices(&cues, 2.0), vec![7, 0]);
        assert_eq!(active_caption_cue_indices(&cues, 3.0), vec![7, 6]);
        assert_eq!(active_caption_cue_indices(&cues, 5.0), vec![7]);
        assert_eq!(active_caption_cue_indices(&cues, 10.0), Vec::<usize>::new());
        assert_eq!(active_caption_cue_indices(&cues, -1.0), vec![5, 7]);
        assert_eq!(active_caption_cue_indices(&cues, f64::NAN), vec![5, 7]);
        assert_eq!(active_caption_cue_indices(&[], 1.0), Vec::<usize>::new());
        // Sorting is by (start, end), not input order: at 1.0 the
        // [0,2) cue (5) precedes [0,10) (7) precedes [1,3) (0).
    }

    #[test]
    fn caption_align_and_position_reads_table() {
        for (stored, expected) in [
            (Some("start"), CaptionAlign::Start),
            (Some(" Start "), CaptionAlign::Start),
            (Some("left"), CaptionAlign::Start),
            (Some("LEFT"), CaptionAlign::Start),
            (Some("end"), CaptionAlign::End),
            (Some("right"), CaptionAlign::End),
            (Some(" End"), CaptionAlign::End),
            (Some("center"), CaptionAlign::Center),
            (Some(""), CaptionAlign::Center),
            (Some("banana"), CaptionAlign::Center),
            (None, CaptionAlign::Center),
        ] {
            assert_eq!(
                caption_align_from_str(stored),
                expected,
                "align {stored:?}"
            );
        }
        assert_eq!(CaptionAlign::default(), CaptionAlign::Center);

        for (stored, expected) in [
            ("top", CaptionPosition::Top),
            (" Top ", CaptionPosition::Top),
            ("center", CaptionPosition::Center),
            ("CENTER", CaptionPosition::Center),
            ("bottom", CaptionPosition::Bottom),
            ("", CaptionPosition::Bottom),
            ("banana", CaptionPosition::Bottom),
        ] {
            assert_eq!(
                caption_position_from_str(stored),
                expected,
                "position {stored:?}"
            );
        }
        assert_eq!(CaptionPosition::default(), CaptionPosition::Bottom);
    }

    #[test]
    fn caption_cue_layout_align_position_offsets_table() {
        // 200x100 frame at the origin, zero padding, 40x20 text:
        // margins are 4% per axis (8 x, 4 y).
        let frame = Rect::from_min_max(Pos2::ZERO, Pos2::new(200.0, 100.0));
        let text_size = Vec2::new(40.0, 20.0);
        let layout = |position, align| {
            caption_cue_layout(frame, position, align, text_size, Vec2::ZERO, None)
                .expect("layout")
        };

        // Start/Bottom: left margin 8, bottom margin 4.
        let start_bottom = layout(CaptionPosition::Bottom, CaptionAlign::Start);
        assert_eq!(start_bottom.text_rect.min, Pos2::new(8.0, 76.0));
        assert_eq!(start_bottom.anchor, Pos2::new(8.0, 76.0));
        assert_eq!(start_bottom.align2, Align2::LEFT_TOP);
        assert_eq!(start_bottom.background_rect, None);

        // Center/Center: block centred on the frame.
        let center = layout(CaptionPosition::Center, CaptionAlign::Center);
        assert_eq!(center.text_rect.min, Pos2::new(80.0, 40.0));
        assert_eq!(center.anchor, Pos2::new(100.0, 40.0));
        assert_eq!(center.align2, Align2::CENTER_TOP);

        // End/Top: right margin 8, top margin 4.
        let end_top = layout(CaptionPosition::Top, CaptionAlign::End);
        assert_eq!(end_top.text_rect.min, Pos2::new(152.0, 4.0));
        assert_eq!(end_top.anchor, Pos2::new(192.0, 4.0));
        assert_eq!(end_top.align2, Align2::RIGHT_TOP);

        // Padding expands the block (and the text inset) without
        // moving the anchored edges: Start/Bottom with 5x2 padding
        // -> block 50x24 at (8, 72), text at (13, 74).
        let padded = caption_cue_layout(
            frame,
            CaptionPosition::Bottom,
            CaptionAlign::Start,
            text_size,
            Vec2::new(5.0, 2.0),
            Some(Color32::from_rgba_unmultiplied(0, 0, 0, CAPTION_BACKGROUND_FALLBACK_ALPHA)),
        )
        .expect("padded layout");
        assert_eq!(
            padded.background_rect,
            Some(Rect::from_min_max(Pos2::new(8.0, 72.0), Pos2::new(58.0, 96.0)))
        );
        assert_eq!(padded.text_rect.min, Pos2::new(13.0, 74.0));
        assert_eq!(padded.anchor, Pos2::new(13.0, 74.0));

        // Oversize block: starts at the frame edge whatever the
        // alignment (never a negative/clipped-away origin).
        let oversize = caption_cue_layout(
            frame,
            CaptionPosition::Bottom,
            CaptionAlign::End,
            Vec2::new(300.0, 20.0),
            Vec2::ZERO,
            None,
        )
        .expect("oversize layout");
        assert_eq!(oversize.text_rect.min.x, 0.0);

        // Degenerates reject: zero/NaN text size, negative or NaN
        // padding, invalid frame.
        for (bad_text, bad_padding, bad_frame) in [
            (Vec2::ZERO, Vec2::ZERO, frame),
            (Vec2::new(f32::NAN, 20.0), Vec2::ZERO, frame),
            (text_size, Vec2::new(-1.0, 0.0), frame),
            (text_size, Vec2::new(0.0, f32::NAN), frame),
            (
                text_size,
                Vec2::ZERO,
                Rect::from_min_size(Pos2::ZERO, Vec2::ZERO),
            ),
        ] {
            assert_eq!(
                caption_cue_layout(
                    bad_frame,
                    CaptionPosition::Bottom,
                    CaptionAlign::Center,
                    bad_text,
                    bad_padding,
                    None,
                ),
                None
            );
        }
    }

    #[test]
    fn caption_background_and_text_color_resolution_table() {
        let bg = |background: &str| {
            caption_background_color(Some(&test_caption_style(
                "#ffffff",
                background,
                48.0,
                "bottom",
            )))
        };
        // Absent style / transparent spellings / zero alpha: no box.
        assert_eq!(caption_background_color(None), None);
        assert_eq!(bg("transparent"), None);
        assert_eq!(bg(" Transparent "), None);
        assert_eq!(bg("rgba(255, 0, 0, 0)"), None);
        assert_eq!(bg("#00000000"), None);
        // Present colours paint the box with exactly that colour.
        assert_eq!(
            bg("#f5d547"),
            Some(Color32::from_rgb(0xf5, 0xd5, 0x47))
        );
        assert_eq!(
            bg("rgba(0, 0, 0, 0.8)"),
            Some(Color32::from_rgba_unmultiplied(0, 0, 0, 204))
        );
        assert_eq!(
            bg("rgba(0, 0, 0, 0.7)"),
            Some(Color32::from_rgba_unmultiplied(0, 0, 0, 179))
        );
        assert_eq!(
            bg("#12345678"),
            Some(Color32::from_rgba_unmultiplied(0x12, 0x34, 0x56, 0x78))
        );
        // Present but unparseable: the web fallback box (alpha 179,
        // as for the parsed `rgba(0, 0, 0, 0.7)` above).
        assert_eq!(
            bg("banana"),
            Some(Color32::from_rgba_unmultiplied(0, 0, 0, 179))
        );

        let text = |color: &str| {
            caption_text_color(Some(&test_caption_style(color, "transparent", 48.0, "bottom")))
        };
        assert_eq!(caption_text_color(None), Color32::WHITE);
        assert_eq!(text("#ffff00"), Color32::from_rgb(255, 255, 0));
        assert_eq!(text("#fff"), Color32::WHITE);
        assert_eq!(
            text("rgba(255, 0, 0, 0.5)"),
            Color32::from_rgba_unmultiplied(255, 0, 0, 128)
        );
        // Burn-in fallbacks preserved: unparseable and transparent
        // text colours read as opaque white, never invisible.
        assert_eq!(text("banana"), Color32::WHITE);
        assert_eq!(text("transparent"), Color32::WHITE);
        assert_eq!(text("rgba(255, 0, 0, 0)"), Color32::WHITE);
    }

    #[test]
    fn caption_font_size_points_clamp_scale_and_fallbacks() {
        let size = caption_font_size_points;
        // Unscaled at the PlayRes height; halved at half height.
        assert_eq!(size(None, 1080.0), 48.0);
        assert_eq!(size(Some(48.0), 1080.0), 48.0);
        assert_eq!(size(Some(48.0), 540.0), 24.0);
        assert_eq!(size(Some(32.0), 1080.0), 32.0);
        // ASS sanitized clamp 12..=200 (burn-in parity).
        assert_eq!(size(Some(1.0), 1080.0), 12.0);
        assert_eq!(size(Some(1000.0), 1080.0), 200.0);
        assert_eq!(size(Some(12.0), 1080.0), 12.0);
        assert_eq!(size(Some(200.0), 1080.0), 200.0);
        // Non-finite model size and invalid frame heights fall back
        // to the unscaled default/base.
        assert_eq!(size(Some(f64::NAN), 1080.0), 48.0);
        assert_eq!(size(Some(f64::INFINITY), 1080.0), 48.0);
        assert_eq!(size(Some(48.0), 0.0), 48.0);
        assert_eq!(size(Some(48.0), f32::NAN), 48.0);
    }

    #[test]
    fn pane_set_captions_paint_only_and_preserved_across_source() {
        let mut pane = PreviewPane::default();
        // Empty by default: nothing painted, byte-identical baseline.
        assert!(pane.captions.is_empty());
        assert!(pane.captions_state().is_empty());

        let mut visible = test_caption_subtitle("Hello", 1.0, 3.0);
        visible.style = Some(test_caption_style("#ffffff", "#000000", 48.0, "bottom"));
        visible.cue_settings = Some(crate::model::CueSettings {
            line: None,
            snap_to_lines: None,
            line_align: None,
            position: None,
            position_align: None,
            size: None,
            align: Some("end".to_string()),
            extra: Default::default(),
        });
        pane.set_captions(vec![visible.clone()]);
        assert_eq!(pane.captions_state().len(), 1);
        assert_eq!(pane.captions_state()[0], visible);

        // Paint-only: unlike `set_crop`, feeding cues invalidates
        // NOTHING — both grab trackers survive (the planar-quad
        // precedent).
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        pane.last_grabbed_frame = Some(7);
        pane.last_attempted_key = Some(request_key(
            &PreviewSource::new("clip.mov", 640, 360),
            0.0,
            30.0,
            0,
            0,
            0,
            0,
            0,
            0,
        ));
        pane.set_captions(vec![test_caption_subtitle("Next", 5.0, 6.0)]);
        assert_eq!(pane.last_grabbed_frame(), Some(7), "cue feed keeps grab tracker");
        assert!(pane.last_attempted_key.is_some(), "cue feed keeps grab key");

        // Caller-owned like `crop`/`guides`: source load/clear
        // preserve the fed cues; an empty feed clears them.
        pane.clear_source();
        assert_eq!(pane.captions_state().len(), 1);
        pane.load_source(PreviewSource::new("clip.mov", 640, 360));
        assert_eq!(pane.captions_state().len(), 1);
        pane.set_captions(Vec::new());
        assert!(pane.captions_state().is_empty());
    }

    #[test]
    fn paint_preview_captions_smoke_headless_and_degenerate() {
        let frame = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 70.0));
        let mut styled = test_caption_subtitle("Bottom start\nsecond line", 1.0, 3.0);
        styled.style = Some(test_caption_style(
            "#ffff00",
            "rgba(0, 0, 0, 0.7)",
            48.0,
            "bottom",
        ));
        styled.cue_settings = Some(crate::model::CueSettings {
            line: None,
            snap_to_lines: None,
            line_align: None,
            position: None,
            position_align: None,
            size: None,
            align: Some("start".to_string()),
            extra: Default::default(),
        });
        let mut hidden = test_caption_subtitle("Never shown", 1.0, 3.0);
        hidden.hidden = Some(true);
        let mut top_end = test_caption_subtitle("Top end", 1.0, 3.0);
        top_end.speaker = Some("Ada".to_string());
        top_end.style = Some(test_caption_style("#ffffff", "transparent", 22.0, "top"));
        top_end.cue_settings = Some(crate::model::CueSettings {
            line: None,
            snap_to_lines: None,
            line_align: None,
            position: None,
            position_align: None,
            size: None,
            align: Some("end".to_string()),
            extra: Default::default(),
        });
        let unstyled = test_caption_subtitle("Plain centre", 1.0, 3.0);
        let cues = vec![styled, hidden, top_end, unstyled];

        let ctx = Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let painter = ui.painter();
                // Active styled/unstyled cues (hidden skipped),
                // inactive playhead, and clipped painter (the
                // zoomed `ui` path).
                paint_preview_captions(painter, frame, &cues, 2.0);
                paint_preview_captions(painter, frame, &cues, 9.0);
                let clipped = painter.with_clip_rect(frame);
                paint_preview_captions(&clipped, frame, &cues, 2.0);
                // Empty input and degenerate rects paint nothing
                // (and must not panic).
                paint_preview_captions(painter, frame, &[], 2.0);
                for bad in [
                    Rect::from_min_size(Pos2::ZERO, Vec2::ZERO),
                    Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(5.0, 20.0)),
                    Rect::from_min_max(Pos2::new(f32::NAN, 0.0), Pos2::new(10.0, 10.0)),
                ] {
                    paint_preview_captions(painter, bad, &cues, 2.0);
                }

                // The integrated `ui` paint path (no texture: the
                // placeholder + transport bar still draw, captions
                // paint only over a drawn frame) with cues fed must
                // not panic and must keep the feed.
                let mut pane = PreviewPane::default();
                pane.set_captions(cues.clone());
                pane.ui(ui);
                assert_eq!(pane.captions_state(), cues.as_slice());
                // And with no cues at all (the default path).
                let mut bare = PreviewPane::default();
                bare.ui(ui);
            });
        });
    }
}
