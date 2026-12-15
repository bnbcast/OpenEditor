//! Pure motion-tracking core (T2661 slice 1): grayscale frames, a
//! half-resolution pyramid, pyramidal Lucas-Kanade point tracking with
//! forward-backward checking and an NCC patch score, a robust Umeyama
//! similarity fit, a sequential iterator runner, and the web-compatible
//! `workspaceMotionTrackingAnalysis` / `workspaceMotionTrackingApplication`
//! metadata builders, plus pure apply materialization to transform
//! keyframes (T2680, [`materialize_tracking_keyframes`]).
//!
//! Web references ported (read-only):
//! - Pyramidal LK core, pyramid shape, FB tolerance (1.2 px) and mean
//!   absolute residual gate (24): `packages/core/src/video/planar-track.ts`
//!   (`lucasKanade` 4 levels, 15x15 window `WIN=7`, det gate, FB check in
//!   `PlanarTrackSession::step`).
//! - NCC patch scoring (7x7 patch, flat-patch variance refusal),
//!   `< 3 survivors => confidence 0`, score drop below 0.65, largest
//!   agreeing-displacement consensus, similarity fit with two rounds of
//!   2.5 px outlier rejection, scale gate 0.7..=1.4, median-displacement
//!   fallback, and the confidence formula
//!   `mean(score) * min(1, survivors / max(3, points*0.6))`:
//!   `packages/core/src/video/motion-frame-tracker.ts`
//!   (`pointsInRegion`/`patch`/`correlation`, `fitSimilarity`,
//!   `trackMotionFramePair`).
//! - Storage shapes and validation:
//!   `apps/web/src/services/motion-tracking-edit.ts`
//!   (`workspaceMotionTrackingAnalysis` = `{version:1, signature, data}`,
//!   `workspaceMotionTrackingApplication`, `validAnalysis`).
//! - Analysis cap `longest side <= 480` and the source signature string:
//!   `apps/web/src/services/motion-tracking-source.ts` (`analysisScale`,
//!   `motionTrackingSourceSignature`).
//!
//! Scope is deliberately the pure core only (audit T2659 option b):
//! no ffmpeg spawn and no app/inspector wiring. Apply materialization
//! is pure ([`materialize_tracking_keyframes`], T2680); committing it
//! into a clip (dirty/undo) is an app slice's job. The caller supplies
//! decoded grayscale frames.
//!
//! Planar core (T2667): normalised-DLT homography estimation and
//! seeded RANSAC ported from `planar-homography.ts:82-226`, a session
//! runner ported from `PlanarTrackSession` in `planar-track.ts:224-308`
//! (Shi-Tomasi anchor features inside the corner quad, per-step LK via
//! [`track_points_pair_with_config`], anchor->current RANSAC, direct
//! anchor-frame refinement/refit, feature replenishment, hold-last on
//! loss), the `workspacePlanarTrackAnalysis` storage shape from
//! `planar-track-edit.ts:10-20` / `planar-track.ts:313-328`, and a
//! mask-mode-only application builder mirroring
//! `maskFollow` in `planar-track-apply.ts:145-154` (builder only: it
//! returns the application envelope plus a `ProjectMask` value, it
//! does not insert anything into a project).
//!
//! Warp-analysis pure core (T2762, audit T2743 section 5): a
//! per-frame homography (prev -> curr) decomposed into the web warp
//! 8-tuple ([`decompose_homography_motion`], estimator-centre
//! convention), gap-aligned series assembly
//! ([`build_warp_motion_series`]) and the web v4 stored-value builder
//! ([`assemble_warp_analysis_value`]). Shear is 0 from decomposition
//! alone; a worker may fill it via
//! [`warp_shear_from_inlier_residuals`]. Until that path is validated
//! on rolling-shutter footage, downstream consumers must STOP-reject
//! `rollingShutter != off` for natively analysed clips (preview
//! already None-boundaries those modes) rather than silently
//! degrading to centre-row motion (audit section 5.3).
//!
//! STOP (decode wiring, deferred to app slice): a future app worker must
//! spawn ONE ffmpeg sequentially (the `waveform.rs` `decode_args` /
//! streaming pattern), decoding at the 480 px analysis cap to 8-bit
//! `gray` rawvideo on stdout (`-vf scale=W:H -pix_fmt gray -f rawvideo -`,
//! see [`tracking_decode_args`]), read exactly `W*H` bytes per frame,
//! discard `round(inPoint*fps)` frames so clip-local frame indexing is
//! exact regardless of seek behaviour, refuse non-1x-speed / reversed /
//! freeze-frame clips, and kill+reap on cancel/timeout. None of that
//! spawn/wiring lives in this module; [`GrayFrameSource`] is the seam.
//!
//! STOP (app apply wiring, deferred): materialization is pure here
//! (T2680): [`materialize_tracking_keyframes`] /
//! [`materialize_tracking_application`] port the web
//! `projectTrackedPoint` source->canvas mapping
//! (`motion-tracking-edit.ts:113-124`) and `computeApplication`
//! (`motion-tracking-edit.ts:141-201`) over explicit params (canvas and
//! source/display sizes, source/target clip timing, transforms and
//! keyframes, apply options), returning generated linear transform
//! keyframes, the merged keyframe list, and the stored application
//! envelope. Export already renders transform keyframes (T2677
//! segmentation: `position.x`/`position.y`, `scale.x`/`scale.y`,
//! `rotation`, `opacity` at clip-local times), so the former "export
//! rejects keyframed clips" stop is gone. What remains elsewhere is
//! only the app/inspector commit: an Apply action that calls the
//! materializer and writes `merged_keyframes` + the application
//! envelope into the target clip (dirty/undo follow-through).
//!
//! Signature hazard (audit §4.3): web reads a stored analysis back only
//! when its `signature` string equals the one web recomputes from
//! `{mediaId, sourceFile, metadata, frameRate, inPoint, outPoint,
//! duration, speed, reversed, speedKeyframes, freezeFrames}`, where
//! `metadata` is the whole web-shaped `media.metadata` object. This
//! module emits that exact top-level field order and embeds the
//! caller-supplied web-shaped metadata `Value` verbatim (see
//! [`TrackingSourceSignatureParts`]); it does NOT serialize the native
//! typed media metadata. If the nested metadata key order differs from
//! web's insertion order, web treats the analysis as stale and returns
//! null ("track again") rather than corrupting the project.

use crate::model::{BezierPath, BezierPoint, Keyframe, MaskKeyframe, ProjectMask, Transform};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::Path;

/// Web analysis decode cap: longest side, in pixels
/// (`motion-tracking-source.ts:43`).
pub const ANALYSIS_MAX_LONGEST_SIDE: u32 = 480;
/// Web pyramidal LK window half-width (`planar-track.ts` `WIN = 7`, a
/// 15x15 window).
pub const DEFAULT_WINDOW_HALF: usize = 7;
/// Web pyramidal LK level count for the base pyramid level
/// (`planar-track.ts` `LEVELS = 4`).
pub const DEFAULT_LEVELS: usize = 4;

/// Clip metadata key carrying the point-tracking analysis on the source
/// clip (`motion-tracking-edit.ts:8`).
pub const MOTION_TRACKING_ANALYSIS_KEY: &str = "workspaceMotionTrackingAnalysis";
/// Clip metadata key carrying a point-tracking application on a target
/// clip (`motion-tracking-edit.ts:9`).
pub const MOTION_TRACKING_APPLICATION_KEY: &str = "workspaceMotionTrackingApplication";

fn expected_len(width: u32, height: u32) -> Option<usize> {
    (width as usize).checked_mul(height as usize)
}

/// A grayscale frame with `f32` samples in the web's 0..=255 range
/// (`motion-frame-tracker.ts:19-26` converts RGBA with
/// `0.299/0.587/0.114` weights into `Float32Array`).
#[derive(Debug, Clone, PartialEq)]
pub struct GrayFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

impl GrayFrame {
    /// Validating constructor: dimensions must be non-zero, the buffer
    /// must hold exactly `width*height` finite samples.
    pub fn new(width: u32, height: u32, data: Vec<f32>) -> Result<Self, TrackingError> {
        let frame = Self { width, height, data };
        frame.validate()?;
        Ok(frame)
    }

    /// Build from 8-bit RGBA pixels using the web grayscale weights
    /// (`motion-frame-tracker.ts:23`).
    pub fn from_rgba8(width: u32, height: u32, rgba: &[u8]) -> Result<Self, TrackingError> {
        let expected = expected_len(width, height)
            .filter(|&n| n > 0)
            .ok_or_else(|| TrackingError::InvalidFrame("frame dimensions are invalid".into()))?;
        if rgba.len() != expected * 4 {
            return Err(TrackingError::InvalidFrame(format!(
                "expected {} RGBA bytes for {width}x{height}, got {}",
                expected * 4,
                rgba.len()
            )));
        }
        let mut data = Vec::with_capacity(expected);
        for px in rgba.chunks_exact(4) {
            data.push(px[0] as f32 * 0.299 + px[1] as f32 * 0.587 + px[2] as f32 * 0.114);
        }
        Self::new(width, height, data)
    }

    /// Build from 8-bit one-byte-per-pixel gray bytes (the future
    /// sequential decode shape: ffmpeg `-pix_fmt gray` rawvideo).
    pub fn from_gray_u8(width: u32, height: u32, gray: &[u8]) -> Result<Self, TrackingError> {
        let expected = expected_len(width, height)
            .filter(|&n| n > 0)
            .ok_or_else(|| TrackingError::InvalidFrame("frame dimensions are invalid".into()))?;
        if gray.len() != expected {
            return Err(TrackingError::InvalidFrame(format!(
                "expected {expected} gray bytes for {width}x{height}, got {}",
                gray.len()
            )));
        }
        Self::new(width, height, gray.iter().map(|&b| b as f32).collect())
    }

    /// Structural validity: non-zero dimensions, exact buffer length,
    /// all samples finite. The public fields can bypass the constructor,
    /// so consumers re-validate.
    pub fn validate(&self) -> Result<(), TrackingError> {
        let expected = expected_len(self.width, self.height)
            .filter(|&n| n > 0)
            .ok_or_else(|| TrackingError::InvalidFrame("frame dimensions are invalid".into()))?;
        if self.data.len() != expected {
            return Err(TrackingError::InvalidFrame(format!(
                "expected {expected} samples for {}x{}, got {}",
                self.width,
                self.height,
                self.data.len()
            )));
        }
        if !self.data.iter().all(|v| v.is_finite()) {
            return Err(TrackingError::InvalidFrame(
                "frame samples must be finite".into(),
            ));
        }
        Ok(())
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<f32> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.data.get(y as usize * self.width as usize + x as usize).copied()
    }

    /// Bilinear sample at sub-pixel coordinates; `None` outside
    /// `[0, width-1] x [0, height-1]`.
    pub fn sample_bilinear(&self, x: f32, y: f32) -> Option<f32> {
        bilinear_sample(self, x, y)
    }
}

/// Bilinear interpolation (`planar-track.ts` `bilinear`), bounds-safe.
pub fn bilinear_sample(frame: &GrayFrame, x: f32, y: f32) -> Option<f32> {
    if frame.width == 0 || frame.height == 0 || !x.is_finite() || !y.is_finite() {
        return None;
    }
    if x < 0.0 || y < 0.0 || x > (frame.width - 1) as f32 || y > (frame.height - 1) as f32 {
        return None;
    }
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    // At the exact right/bottom edge there is no x0+1 neighbour; pin to
    // the last cell with fx folded onto the edge pixel.
    let x1 = (x0 + 1).min(frame.width as usize - 1);
    let y1 = (y0 + 1).min(frame.height as usize - 1);
    let fx = if x1 == x0 { 0.0 } else { x - x0 as f32 };
    let fy = if y1 == y0 { 0.0 } else { y - y0 as f32 };
    let w = frame.width as usize;
    let tl = *frame.data.get(y0 * w + x0)?;
    let tr = *frame.data.get(y0 * w + x1)?;
    let bl = *frame.data.get(y1 * w + x0)?;
    let br = *frame.data.get(y1 * w + x1)?;
    Some((tl * (1.0 - fx) + tr * fx) * (1.0 - fy) + (bl * (1.0 - fx) + br * fx) * fy)
}

/// One 2x2 box-average halving (`motion-frame-tracker.ts` `halve`,
/// `planar-track.ts` `buildPyramid`). `None` when either halved
/// dimension would be zero.
pub fn halve_gray(frame: &GrayFrame) -> Option<GrayFrame> {
    let nw = frame.width / 2;
    let nh = frame.height / 2;
    if nw == 0 || nh == 0 || frame.data.len() != frame.width as usize * frame.height as usize {
        return None;
    }
    let w = frame.width as usize;
    let mut data = Vec::with_capacity(nw as usize * nh as usize);
    for y in 0..nh as usize {
        for x in 0..nw as usize {
            let at = (2 * y) * w + 2 * x;
            let v = (frame.data[at] + frame.data[at + 1] + frame.data[at + w] + frame.data[at + w + 1]) * 0.25;
            data.push(v);
        }
    }
    if data.iter().all(|v| v.is_finite()) {
        Some(GrayFrame { width: nw, height: nh, data })
    } else {
        None
    }
}

/// Build a half-resolution pyramid starting at `frame` (level 0 is the
/// frame itself), at most `levels` levels, stopping before a level
/// smaller than 16 px on either side (`planar-track.ts:41-54`).
/// `levels == 0` is treated as 1.
pub fn build_pyramid(frame: &GrayFrame, levels: usize) -> Vec<GrayFrame> {
    let max_levels = levels.max(1);
    let mut out = vec![frame.clone()];
    while out.len() < max_levels {
        let prev = out.last().expect("pyramid starts with the base level");
        let (nw, nh) = (prev.width / 2, prev.height / 2);
        if nw < 16 || nh < 16 {
            break;
        }
        match halve_gray(prev) {
            Some(next) => out.push(next),
            None => break,
        }
    }
    out
}

/// Web analysis scale factor: `min(1, 480 / max(width, height))`
/// (`motion-tracking-source.ts:43`).
pub fn analysis_scale(source_width: u32, source_height: u32) -> f64 {
    let longest = source_width.max(source_height) as f64;
    if longest <= 0.0 {
        return 1.0;
    }
    (ANALYSIS_MAX_LONGEST_SIDE as f64 / longest).min(1.0)
}

/// Analysis dimensions for a source size, web formula
/// (`motion-tracking-source.ts:44`): scale so the longest side is at
/// most 480 px, width rounded first, height derived from the rounded
/// width, each at least 1.
pub fn analysis_dimensions(source_width: u32, source_height: u32) -> (u32, u32) {
    if source_width == 0 || source_height == 0 {
        return (1, 1);
    }
    let scale = analysis_scale(source_width, source_height);
    let width = ((source_width as f64 * scale).round() as u32).max(1);
    let height = ((width as f64 * source_height as f64 / source_width as f64).round() as u32).max(1);
    (width, height)
}

/// Bilinearly resample `frame` down to its [`analysis_dimensions`]
/// (identity clone when already within the cap).
pub fn downscale_to_analysis(frame: &GrayFrame) -> GrayFrame {
    if frame.width == 0 || frame.height == 0 {
        return frame.clone();
    }
    let (dw, dh) = analysis_dimensions(frame.width, frame.height);
    if dw == frame.width && dh == frame.height {
        return frame.clone();
    }
    let mut data = Vec::with_capacity(dw as usize * dh as usize);
    for y in 0..dh {
        let sy = ((y as f32 + 0.5) * frame.height as f32 / dh as f32 - 0.5)
            .clamp(0.0, (frame.height - 1) as f32);
        for x in 0..dw {
            let sx = ((x as f32 + 0.5) * frame.width as f32 / dw as f32 - 0.5)
                .clamp(0.0, (frame.width - 1) as f32);
            data.push(bilinear_sample(frame, sx, sy).unwrap_or(0.0));
        }
    }
    GrayFrame { width: dw, height: dh, data }
}

/// A 2D point in frame (analysis) pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point2 {
    pub x: f32,
    pub y: f32,
}

impl Point2 {
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
    pub fn distance_to(self, other: Point2) -> f32 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// Per-point outcome of one tracking step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackPointStatus {
    /// Forward+backward LK agreed, residual and NCC passed the gates.
    Tracked,
    /// Any gate failed (ill-conditioned/flat, out of bounds, residual
    /// too large, FB disagreement, or NCC too low). `pos` still carries
    /// the forward attempt when one was produced.
    Lost,
}

impl TrackPointStatus {
    pub fn is_tracked(self) -> bool {
        matches!(self, Self::Tracked)
    }
    pub fn is_lost(self) -> bool {
        matches!(self, Self::Lost)
    }
}

/// Result for one point in [`track_points_pair`] / [`track_points`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackPointResult {
    /// Tracked position in the current frame. For a lost point this is
    /// the forward attempt when LK produced one, otherwise the input
    /// point (sequential [`track_points`] overrides lost positions with
    /// the last tracked position; see its docs).
    pub pos: Point2,
    /// NCC patch score in `0..=1` (web feature-mode match score,
    /// `motion-frame-tracker.ts:82`); 0 when either patch is flat.
    pub quality: f32,
    /// Mean absolute residual of the finest LK level
    /// (`planar-track.ts` `err`); `f32::INFINITY` when no forward track
    /// was produced.
    pub error: f32,
    /// Forward-backward round-trip error in pixels; `None` when either
    /// direction produced no track.
    pub fb_error: Option<f32>,
    pub status: TrackPointStatus,
}

impl TrackPointResult {
    pub fn is_tracked(&self) -> bool {
        self.status.is_tracked()
    }
    pub fn is_lost(&self) -> bool {
        self.status.is_lost()
    }
    /// Alias matching the web `position` naming.
    pub fn position(&self) -> Point2 {
        self.pos
    }
}

/// Tuning for the LK core, with the web defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackConfig {
    /// Window half-width (radius) in pixels of the finest level:
    /// web `WIN = 7` means a 15x15 window. At coarser pyramid levels
    /// the same pixel count covers a larger footprint.
    pub window_half: usize,
    /// Maximum pyramid levels including the base level.
    pub levels: usize,
    /// Gauss-Newton iterations per level (web: 20).
    pub max_iterations: usize,
    /// Forward-backward disagreement gate in pixels (web planar: 1.2).
    pub fb_tolerance: f32,
    /// Mean-absolute-residual gate (web planar: 24 grey levels).
    pub max_mean_abs_err: f32,
    /// Minimum NCC patch score for a tracked point (web point feature
    /// mode drops matches below 0.65).
    pub min_ncc: f32,
    /// Minimum survivors for a similarity fit / sequential run (web:
    /// fewer than 3 => confidence 0).
    pub min_points: usize,
}

impl TrackConfig {
    pub fn new(window_half: usize, levels: usize) -> Self {
        Self {
            window_half,
            levels: levels.max(1),
            max_iterations: 20,
            fb_tolerance: 1.2,
            max_mean_abs_err: 24.0,
            min_ncc: 0.65,
            min_points: 3,
        }
    }
}

impl Default for TrackConfig {
    fn default() -> Self {
        Self::new(DEFAULT_WINDOW_HALF, DEFAULT_LEVELS)
    }
}

/// One pyramidal LK result: sub-pixel position plus finest-level mean
/// absolute residual (`planar-track.ts` `lucasKanade` return).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LucasKanadeResult {
    pub pos: Point2,
    pub error: f32,
}

/// Pyramidal Lucas-Kanade for one point, ported from
/// `planar-track.ts:117-152`: iterative Gauss-Newton on the 2x2
/// structure tensor per level, coarse-to-fine, with the determinant
/// conditioning gate. Returns `None` when the point (or its current
/// guess) leaves the window-safe image area or the system is
/// ill-conditioned (flat/edge patches).
pub fn lucas_kanade_pyramidal(
    prev_levels: &[GrayFrame],
    cur_levels: &[GrayFrame],
    point: Point2,
    guess: Point2,
    window_half: usize,
    max_iterations: usize,
) -> Option<LucasKanadeResult> {
    let levels = prev_levels.len().min(cur_levels.len());
    if levels == 0 || !point.is_finite() || !guess.is_finite() {
        return None;
    }
    let win = window_half as i32;
    let win_f = window_half as f32;
    let side = (2 * window_half + 1) as usize;
    let iters = max_iterations.max(1);
    let coarsest_scale = 2f32.powi((levels - 1) as i32);
    let mut gx = guess.x / coarsest_scale;
    let mut gy = guess.y / coarsest_scale;
    let mut err = 0.0f32;

    for l in (0..levels).rev() {
        let prev = &prev_levels[l];
        let cur = &cur_levels[l];
        let scale = 2f32.powi(l as i32);
        let px = point.x / scale;
        let py = point.y / scale;
        if px < win_f + 2.0
            || py < win_f + 2.0
            || px > prev.width as f32 - win_f - 3.0
            || py > prev.height as f32 - win_f - 3.0
        {
            if l == 0 {
                return None;
            }
            gx *= 2.0;
            gy *= 2.0;
            continue;
        }

        let mut tpl = Vec::with_capacity(side * side);
        let mut dxs = Vec::with_capacity(side * side);
        let mut dys = Vec::with_capacity(side * side);
        let (mut sxx, mut sxy, mut syy) = (0.0f32, 0.0f32, 0.0f32);
        for wy in -win..=win {
            for wx in -win..=win {
                let fx = px + wx as f32;
                let fy = py + wy as f32;
                let tv = bilinear_sample(prev, fx, fy).unwrap_or(0.0);
                let dxv = (bilinear_sample(prev, fx + 1.0, fy).unwrap_or(0.0)
                    - bilinear_sample(prev, fx - 1.0, fy).unwrap_or(0.0))
                    * 0.5;
                let dyv = (bilinear_sample(prev, fx, fy + 1.0).unwrap_or(0.0)
                    - bilinear_sample(prev, fx, fy - 1.0).unwrap_or(0.0))
                    * 0.5;
                tpl.push(tv);
                dxs.push(dxv);
                dys.push(dyv);
                sxx += dxv * dxv;
                sxy += dxv * dyv;
                syy += dyv * dyv;
            }
        }
        let det = sxx * syy - sxy * sxy;
        if det < 1e-3 * (side * side) as f32 {
            return None;
        }

        for _ in 0..iters {
            let cx = px + gx;
            let cy = py + gy;
            if cx < win_f + 2.0
                || cy < win_f + 2.0
                || cx > cur.width as f32 - win_f - 3.0
                || cy > cur.height as f32 - win_f - 3.0
            {
                return None;
            }
            let (mut bx, mut by, mut e) = (0.0f32, 0.0f32, 0.0f32);
            let mut k = 0usize;
            for wy in -win..=win {
                for wx in -win..=win {
                    let diff = tpl[k] - bilinear_sample(cur, cx + wx as f32, cy + wy as f32).unwrap_or(0.0);
                    bx += diff * dxs[k];
                    by += diff * dys[k];
                    e += diff.abs();
                    k += 1;
                }
            }
            let ux = (syy * bx - sxy * by) / det;
            let uy = (sxx * by - sxy * bx) / det;
            gx += ux;
            gy += uy;
            err = e / (side * side) as f32;
            if ux * ux + uy * uy < 1e-4 {
                break;
            }
        }
        if l > 0 {
            gx *= 2.0;
            gy *= 2.0;
        }
    }

    let out = Point2::new(point.x + gx, point.y + gy);
    if out.is_finite() {
        Some(LucasKanadeResult { pos: out, error: err })
    } else {
        None
    }
}

/// Convenience single-pair LK with [`DEFAULT_WINDOW_HALF`] /
/// [`DEFAULT_LEVELS`] pyramids built from the two frames.
pub fn lucas_kanade(prev: &GrayFrame, cur: &GrayFrame, point: Point2) -> Option<LucasKanadeResult> {
    let prev_pyr = build_pyramid(prev, DEFAULT_LEVELS);
    let cur_pyr = build_pyramid(cur, DEFAULT_LEVELS);
    lucas_kanade_pyramidal(
        &prev_pyr,
        &cur_pyr,
        point,
        Point2::new(0.0, 0.0),
        DEFAULT_WINDOW_HALF,
        20,
    )
}

fn patch_values(frame: &GrayFrame, centre: Point2, radius: usize) -> Option<Vec<f32>> {
    let r = radius as i32;
    let mut out = Vec::with_capacity((2 * radius + 1) * (2 * radius + 1));
    for dy in -r..=r {
        for dx in -r..=r {
            out.push(bilinear_sample(frame, centre.x + dx as f32, centre.y + dy as f32)?);
        }
    }
    Some(out)
}

fn patch_mean_variance(values: &[f32]) -> (f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0);
    }
    let mean = values.iter().map(|&v| v as f64).sum::<f64>() / values.len() as f64;
    let var = values
        .iter()
        .map(|&v| {
            let d = v as f64 - mean;
            d * d
        })
        .sum::<f64>()
        / values.len() as f64;
    (mean, var)
}

/// Mean patch variance (web `patch`: flat when variance/len < 16).
/// `None` when the patch leaves the frame.
pub fn patch_variance(frame: &GrayFrame, centre: Point2, radius: usize) -> Option<f32> {
    let values = patch_values(frame, centre, radius)?;
    Some(patch_mean_variance(&values).1 as f32)
}

/// Zero-mean normalized cross-correlation between the patch around
/// `from` in `prev` and the patch around `to` in `cur`, sub-pixel
/// bilinear sampled, clamped to `0..=1` like the web match score
/// (`motion-frame-tracker.ts:47-57,82`). Returns 0 when either patch
/// leaves its frame or is flat (variance < 16, the web refusal at
/// `:40-41`).
pub fn ncc_patch_score(prev: &GrayFrame, cur: &GrayFrame, from: Point2, to: Point2, radius: usize) -> f32 {
    let (Some(a), Some(b)) = (patch_values(prev, from, radius), patch_values(cur, to, radius)) else {
        return 0.0;
    };
    let (ma, va) = patch_mean_variance(&a);
    let (mb, vb) = patch_mean_variance(&b);
    if va < 16.0 || vb < 16.0 || va <= 0.0 || vb <= 0.0 {
        return 0.0;
    }
    let cov: f64 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| (x as f64 - ma) * (y as f64 - mb))
        .sum::<f64>()
        / a.len() as f64;
    let score = cov / (va.sqrt() * vb.sqrt());
    if score.is_finite() {
        score.clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

fn track_points_on_pyramids(
    prev_levels: &[GrayFrame],
    cur_levels: &[GrayFrame],
    initial_points: &[Point2],
    config: &TrackConfig,
) -> Vec<TrackPointResult> {
    let mut out = Vec::with_capacity(initial_points.len());
    for &point in initial_points {
        let lost_no_track = TrackPointResult {
            pos: point,
            quality: 0.0,
            error: f32::INFINITY,
            fb_error: None,
            status: TrackPointStatus::Lost,
        };
        if !point.is_finite() {
            out.push(lost_no_track);
            continue;
        }
        let Some(fwd) = lucas_kanade_pyramidal(
            prev_levels,
            cur_levels,
            point,
            Point2::new(0.0, 0.0),
            config.window_half,
            config.max_iterations,
        ) else {
            out.push(lost_no_track);
            continue;
        };
        let back = lucas_kanade_pyramidal(
            cur_levels,
            prev_levels,
            fwd.pos,
            Point2::new(0.0, 0.0),
            config.window_half,
            config.max_iterations,
        );
        let fb_error = back.map(|b| b.pos.distance_to(point));
        let quality = ncc_patch_score(&prev_levels[0], &cur_levels[0], point, fwd.pos, 3);
        let tracked = fwd.error <= config.max_mean_abs_err
            && fb_error.map(|e| e <= config.fb_tolerance).unwrap_or(false)
            && quality >= config.min_ncc;
        out.push(TrackPointResult {
            pos: fwd.pos,
            quality,
            error: fwd.error,
            fb_error,
            status: if tracked {
                TrackPointStatus::Tracked
            } else {
                TrackPointStatus::Lost
            },
        });
    }
    out
}

/// Track `initial_points` from `prev` to `cur` with pyramidal LK +
/// forward-backward check + NCC score. `window` is the window
/// half-width (radius; web default 7 = 15x15) and `levels` the pyramid
/// depth. Dimension mismatch yields all-`Lost` rows (the sequential
/// runner refuses loudly instead).
pub fn track_points_pair(
    prev: &GrayFrame,
    cur: &GrayFrame,
    initial_points: &[Point2],
    window: usize,
    levels: usize,
) -> Vec<TrackPointResult> {
    track_points_pair_with_config(prev, cur, initial_points, &TrackConfig::new(window, levels))
}

/// [`track_points_pair`] with an explicit [`TrackConfig`].
pub fn track_points_pair_with_config(
    prev: &GrayFrame,
    cur: &GrayFrame,
    initial_points: &[Point2],
    config: &TrackConfig,
) -> Vec<TrackPointResult> {
    if prev.width != cur.width || prev.height != cur.height {
        return initial_points
            .iter()
            .map(|&p| TrackPointResult {
                pos: p,
                quality: 0.0,
                error: f32::INFINITY,
                fb_error: None,
                status: TrackPointStatus::Lost,
            })
            .collect();
    }
    let prev_pyr = build_pyramid(prev, config.levels);
    let cur_pyr = build_pyramid(cur, config.levels);
    track_points_on_pyramids(&prev_pyr, &cur_pyr, initial_points, config)
}

/// Sequentially track points through an iterator of grayscale frames:
/// row 0 is the identity on the first frame, each later row tracks
/// from the previous frame's positions. Lost points keep their last
/// tracked position in the output row (and are retried from there next
/// frame). `window` is the window half-width (web default 7) and
/// `levels` the pyramid depth. No reacquisition/prediction: a blank
/// frame poisons the next step's templates — that session behaviour is
/// explicitly slice 2 (audit §4). An empty iterator yields no rows.
pub fn track_points<I>(
    frames: I,
    initial_points: &[Point2],
    window: usize,
    levels: usize,
) -> Vec<Vec<TrackPointResult>>
where
    I: IntoIterator<Item = GrayFrame>,
{
    track_points_with_config(frames, initial_points, &TrackConfig::new(window, levels))
}

/// [`track_points`] with an explicit [`TrackConfig`].
pub fn track_points_with_config<I>(
    frames: I,
    initial_points: &[Point2],
    config: &TrackConfig,
) -> Vec<Vec<TrackPointResult>>
where
    I: IntoIterator<Item = GrayFrame>,
{
    let mut rows: Vec<Vec<TrackPointResult>> = Vec::new();
    let mut iter = frames.into_iter();
    let Some(first) = iter.next() else {
        return rows;
    };
    let mut positions: Vec<Point2> = initial_points.to_vec();
    rows.push(
        positions
            .iter()
            .map(|&p| TrackPointResult {
                pos: p,
                quality: 1.0,
                error: 0.0,
                fb_error: None,
                status: TrackPointStatus::Tracked,
            })
            .collect(),
    );
    let mut prev = first;
    for cur in iter {
        let mut results = track_points_pair_with_config(&prev, &cur, &positions, config);
        for (i, r) in results.iter_mut().enumerate() {
            if r.is_tracked() {
                positions[i] = r.pos;
            } else {
                r.pos = positions[i];
            }
        }
        rows.push(results);
        prev = cur;
    }
    rows
}

/// Umeyama similarity transform (web `fitSimilarity`,
/// `motion-frame-tracker.ts:145-164`): `target ~= R * source` centred
/// on the centroids, `R = [[a,-b],[b,a]]`, `scale = hypot(a,b)`,
/// `rotation = atan2(b,a)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimilarityTransform {
    pub a: f64,
    pub b: f64,
    pub source_centroid: TrackingPosition,
    pub target_centroid: TrackingPosition,
}

impl SimilarityTransform {
    pub fn scale(&self) -> f64 {
        self.a.hypot(self.b)
    }
    pub fn rotation_degrees(&self) -> f64 {
        self.b.atan2(self.a) * 180.0 / std::f64::consts::PI
    }
    /// `target_centroid - R * source_centroid`.
    pub fn translation(&self) -> TrackingPosition {
        TrackingPosition {
            x: self.target_centroid.x
                - (self.a * self.source_centroid.x - self.b * self.source_centroid.y),
            y: self.target_centroid.y
                - (self.b * self.source_centroid.x + self.a * self.source_centroid.y),
        }
    }
    pub fn apply(&self, point: Point2) -> Point2 {
        let dx = point.x as f64 - self.source_centroid.x;
        let dy = point.y as f64 - self.source_centroid.y;
        Point2::new(
            (self.target_centroid.x + self.a * dx - self.b * dy) as f32,
            (self.target_centroid.y + self.b * dx + self.a * dy) as f32,
        )
    }
}

/// Least-squares similarity fit over correspondences. `None` on length
/// mismatch, fewer than 2 pairs, non-finite input, or a degenerate
/// (coincident) source set.
pub fn fit_similarity_transform(source: &[Point2], target: &[Point2]) -> Option<SimilarityTransform> {
    if source.is_empty() || source.len() != target.len() || source.len() < 2 {
        return None;
    }
    if !source.iter().chain(target.iter()).all(|p| p.is_finite()) {
        return None;
    }
    let n = source.len() as f64;
    let (mut sx, mut sy, mut tx, mut ty) = (0.0, 0.0, 0.0, 0.0);
    for (s, t) in source.iter().zip(target.iter()) {
        sx += s.x as f64 / n;
        sy += s.y as f64 / n;
        tx += t.x as f64 / n;
        ty += t.y as f64 / n;
    }
    let (mut denom, mut a, mut b) = (0.0, 0.0, 0.0);
    for (s, t) in source.iter().zip(target.iter()) {
        let (x, y) = (s.x as f64 - sx, s.y as f64 - sy);
        let (u, v) = (t.x as f64 - tx, t.y as f64 - ty);
        denom += x * x + y * y;
        a += x * u + y * v;
        b += x * v - y * u;
    }
    if denom <= 1e-9 {
        return None;
    }
    Some(SimilarityTransform {
        a: a / denom,
        b: b / denom,
        source_centroid: TrackingPosition { x: sx, y: sy },
        target_centroid: TrackingPosition { x: tx, y: ty },
    })
}

fn median_f64(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f64> = values.to_vec();
    sorted.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    sorted[sorted.len() / 2]
}

/// A robust similarity fit plus the web confidence semantics.
#[derive(Debug, Clone, PartialEq)]
pub struct SimilarityFit {
    pub transform: SimilarityTransform,
    /// Web confidence: `min(1, mean_score * min(1, survivors /
    /// max(3, considered*0.6)))` (`motion-frame-tracker.ts:238-239`).
    pub confidence: f64,
    /// Mean NCC score of the final survivors.
    pub mean_score: f64,
    /// Indices (into the caller's slices) of the final survivors.
    pub inlier_indices: Vec<usize>,
    /// Fit applied to `centre` (or the median-displacement fallback
    /// when the web partly-visible condition fires).
    pub position: Point2,
    pub centre: Point2,
}

impl SimilarityFit {
    pub fn scale(&self) -> f64 {
        self.transform.scale()
    }
    pub fn rotation_degrees(&self) -> f64 {
        self.transform.rotation_degrees()
    }
    pub fn apply(&self, point: Point2) -> Point2 {
        self.transform.apply(point)
    }
}

/// Robust similarity reduction of tracked correspondences, mirroring
/// `trackMotionFramePair` (`motion-frame-tracker.ts:210-239`):
/// drop scores < 0.65, refuse fewer than 3 survivors, keep the largest
/// agreeing-displacement group (tolerance `2 + 0.04 * spread`, where
/// `spread` is the source points' bounding-box max side in place of
/// the web region size), fit, then two rounds of 2.5 px outlier
/// rejection with refit; refuse scale outside 0.7..=1.4. `centre` is
/// mapped through the fit for `position`, with the web median
/// fallback for partly-visible targets.
pub fn fit_similarity_robust(
    source: &[Point2],
    target: &[Point2],
    scores: &[f32],
    centre: Point2,
) -> Option<SimilarityFit> {
    let considered = source.len();
    if considered == 0 || target.len() != considered || scores.len() != considered || !centre.is_finite() {
        return None;
    }
    let mut survivors: Vec<usize> = (0..considered)
        .filter(|&i| scores[i].is_finite() && scores[i] >= 0.65 && target[i].is_finite() && source[i].is_finite())
        .collect();
    if survivors.len() < 3 {
        return None;
    }

    let min_x = source.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
    let max_x = source.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
    let min_y = source.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    let max_y = source.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
    let spread = ((max_x - min_x).max(max_y - min_y)).max(1.0) as f64;
    let tolerance = 2.0 + 0.04 * spread;

    let mut best: Vec<usize> = Vec::new();
    let mut best_weight = -1.0f64;
    for &seed in &survivors {
        let (sdx, sdy) = (
            target[seed].x as f64 - source[seed].x as f64,
            target[seed].y as f64 - source[seed].y as f64,
        );
        let group: Vec<usize> = survivors
            .iter()
            .copied()
            .filter(|&i| {
                let dx = (target[i].x as f64 - source[i].x as f64) - sdx;
                let dy = (target[i].y as f64 - source[i].y as f64) - sdy;
                dx.hypot(dy) <= tolerance
            })
            .collect();
        let weight: f64 = group.iter().map(|&i| scores[i] as f64).sum();
        if weight > best_weight {
            best_weight = weight;
            best = group;
        }
    }
    if best.len() < 3 {
        return None;
    }
    survivors = best;

    let gather = |idx: &[usize], pts: &[Point2]| -> Vec<Point2> { idx.iter().map(|&i| pts[i]).collect() };
    let mut fit = fit_similarity_transform(&gather(&survivors, source), &gather(&survivors, target))?;
    for _ in 0..2 {
        let filtered: Vec<usize> = survivors
            .iter()
            .copied()
            .filter(|&i| fit.apply(source[i]).distance_to(target[i]) as f64 <= 2.5)
            .collect();
        if filtered.len() < 3 {
            return None;
        }
        survivors = filtered;
        fit = fit_similarity_transform(&gather(&survivors, source), &gather(&survivors, target))?;
    }

    let scale = fit.scale();
    if scale < 0.7 || scale > 1.4 {
        return None;
    }
    let mean_score = survivors.iter().map(|&i| scores[i] as f64).sum::<f64>() / survivors.len() as f64;
    let confidence = (mean_score
        * (survivors.len() as f64 / (3.0f64).max(considered as f64 * 0.6)).min(1.0))
        .clamp(0.0, 1.0);

    let mut position = fit.apply(centre);
    if (survivors.len() as f64) < considered as f64 * 0.7 && (scale - 1.0).abs() < 0.04 {
        let dxs: Vec<f64> = survivors.iter().map(|&i| (target[i].x - source[i].x) as f64).collect();
        let dys: Vec<f64> = survivors.iter().map(|&i| (target[i].y - source[i].y) as f64).collect();
        position = Point2::new(
            centre.x + median_f64(&dxs) as f32,
            centre.y + median_f64(&dys) as f32,
        );
    }

    Some(SimilarityFit {
        transform: fit,
        confidence,
        mean_score,
        inlier_indices: survivors,
        position,
        centre,
    })
}

/// Convenience: robust-fit `source` points to a step's results
/// (targets/scores taken from `results`).
pub fn fit_similarity_update(
    source: &[Point2],
    results: &[TrackPointResult],
    centre: Point2,
) -> Option<SimilarityFit> {
    if source.len() != results.len() {
        return None;
    }
    let targets: Vec<Point2> = results.iter().map(|r| r.pos).collect();
    let scores: Vec<f32> = results.iter().map(|r| r.quality).collect();
    fit_similarity_robust(source, &targets, &scores, centre)
}

/// One per-frame transform sample produced by the sequential runner:
/// per-step similarity fits accumulated like the web point session
/// (scale multiplies, rotation adds) applied to the region centre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameTransformSample {
    /// Clip-local frame index (starts at the configured start frame).
    pub frame: u32,
    pub position: Point2,
    pub scale: f32,
    pub rotation_degrees: f32,
    pub confidence: f32,
    /// True when no robust similarity fit survived this frame; the
    /// sample then holds the previous frame's transform at
    /// confidence 0 (web lost/hold semantics).
    pub lost: bool,
    pub tracked_points: usize,
}

/// Source of grayscale frames for [`run_sequential_tracking_from_source`].
/// The app decode worker is the future implementation; tests and
/// in-memory callers supply frames directly.
pub trait GrayFrameSource {
    fn next_frame(&mut self) -> Option<Result<GrayFrame, TrackingError>>;
}

/// Adapts any `Iterator<Item = GrayFrame>` to [`GrayFrameSource`].
#[derive(Debug)]
pub struct GrayFrameSourceAdapter<I: Iterator<Item = GrayFrame>> {
    inner: I,
}

impl<I: Iterator<Item = GrayFrame>> GrayFrameSourceAdapter<I> {
    pub fn new(inner: I) -> Self {
        Self { inner }
    }
}

impl<I: Iterator<Item = GrayFrame>> GrayFrameSource for GrayFrameSourceAdapter<I> {
    fn next_frame(&mut self) -> Option<Result<GrayFrame, TrackingError>> {
        self.inner.next().map(Ok)
    }
}

/// In-memory [`GrayFrameSource`] over a collected frame vec.
#[derive(Debug)]
pub struct VecGrayFrameSource {
    frames: std::vec::IntoIter<GrayFrame>,
}

impl VecGrayFrameSource {
    pub fn new(frames: Vec<GrayFrame>) -> Self {
        Self { frames: frames.into_iter() }
    }
}

impl From<Vec<GrayFrame>> for VecGrayFrameSource {
    fn from(frames: Vec<GrayFrame>) -> Self {
        Self::new(frames)
    }
}

impl GrayFrameSource for VecGrayFrameSource {
    fn next_frame(&mut self) -> Option<Result<GrayFrame, TrackingError>> {
        self.frames.next().map(Ok)
    }
}

/// Configuration for the sequential runner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SequentialTrackingConfig {
    pub track: TrackConfig,
    /// Region centre in first-frame (analysis) pixels; defaults to the
    /// centroid of the initial points.
    pub centre: Option<Point2>,
    /// Clip-local frame index of the first frame.
    pub start_frame: u32,
}

impl Default for SequentialTrackingConfig {
    fn default() -> Self {
        Self { track: TrackConfig::default(), centre: None, start_frame: 0 }
    }
}

/// Output of a sequential run: per-frame point rows plus per-frame
/// similarity transform samples (per-step fits accumulated).
#[derive(Debug, Clone, PartialEq)]
pub struct SequentialTrackingResult {
    pub point_tracks: Vec<Vec<TrackPointResult>>,
    pub samples: Vec<FrameTransformSample>,
    pub initial_points: Vec<Point2>,
}

impl SequentialTrackingResult {
    pub fn lost_frames(&self) -> Vec<u32> {
        self.samples.iter().filter(|s| s.lost).map(|s| s.frame).collect()
    }
}

fn run_sequential_core<F>(
    mut next: F,
    initial_points: &[Point2],
    config: &SequentialTrackingConfig,
) -> Result<SequentialTrackingResult, TrackingError>
where
    F: FnMut() -> Option<Result<GrayFrame, TrackingError>>,
{
    if initial_points.len() < config.track.min_points {
        return Err(TrackingError::TooFewPoints {
            needed: config.track.min_points,
            got: initial_points.len(),
        });
    }
    if !initial_points.iter().all(|p| p.is_finite()) {
        return Err(TrackingError::InvalidPoint(
            "initial points must be finite".into(),
        ));
    }
    let centre = match config.centre {
        Some(c) => {
            if !c.is_finite() {
                return Err(TrackingError::InvalidPoint("centre must be finite".into()));
            }
            c
        }
        None => {
            let n = initial_points.len() as f32;
            Point2::new(
                initial_points.iter().map(|p| p.x).sum::<f32>() / n,
                initial_points.iter().map(|p| p.y).sum::<f32>() / n,
            )
        }
    };

    let first = next()
        .ok_or_else(|| TrackingError::NoFrames)?
        ?;
    first.validate()?;

    // Honest flat-region refusal (web session: "Choose a textured
    // region", `motion-track-session.ts:98-99`): enough initial points
    // must sit on identifiable (non-flat) patches in the first frame.
    let textured = initial_points
        .iter()
        .filter(|&&p| patch_variance(&first, p, 3).map(|v| v >= 16.0).unwrap_or(false))
        .count();
    if textured < config.track.min_points {
        return Err(TrackingError::UntexturedRegion);
    }

    let mut positions: Vec<Point2> = initial_points.to_vec();
    let mut point_tracks: Vec<Vec<TrackPointResult>> = vec![positions
        .iter()
        .map(|&p| TrackPointResult {
            pos: p,
            quality: 1.0,
            error: 0.0,
            fb_error: None,
            status: TrackPointStatus::Tracked,
        })
        .collect()];
    let mut samples: Vec<FrameTransformSample> = vec![FrameTransformSample {
        frame: config.start_frame,
        position: centre,
        scale: 1.0,
        rotation_degrees: 0.0,
        confidence: 1.0,
        lost: false,
        tracked_points: positions.len(),
    }];

    let mut prev = first;
    let mut frame_index = config.start_frame;
    while let Some(frame) = next() {
        let frame = frame?;
        frame.validate()?;
        if frame.width != prev.width || frame.height != prev.height {
            return Err(TrackingError::DimensionMismatch {
                expected: (prev.width, prev.height),
                got: (frame.width, frame.height),
            });
        }
        frame_index = frame_index.saturating_add(1);

        let step_source = positions.clone();
        let mut results = track_points_pair_with_config(&prev, &frame, &positions, &config.track);
        let tracked_count = results.iter().filter(|r| r.is_tracked()).count();
        for (i, r) in results.iter_mut().enumerate() {
            if r.is_tracked() {
                positions[i] = r.pos;
            } else {
                r.pos = positions[i];
            }
        }

        // Per-step similarity (web point session: fit prev->current,
        // map the previous centre, scale multiplies, rotation adds).
        // Drift correction against an anchor template is slice 2.
        let prev_sample = *samples.last().expect("sample 0 exists");
        let scores: Vec<f32> = results.iter().map(|r| r.quality).collect();
        let fit = fit_similarity_robust(&step_source, &positions, &scores, prev_sample.position);
        let sample = match fit {
            Some(fit) => FrameTransformSample {
                frame: frame_index,
                position: fit.position,
                scale: prev_sample.scale * fit.scale() as f32,
                rotation_degrees: prev_sample.rotation_degrees + fit.rotation_degrees() as f32,
                confidence: fit.confidence as f32,
                lost: false,
                tracked_points: tracked_count,
            },
            None => FrameTransformSample {
                frame: frame_index,
                position: prev_sample.position,
                scale: prev_sample.scale,
                rotation_degrees: prev_sample.rotation_degrees,
                confidence: 0.0,
                lost: true,
                tracked_points: tracked_count,
            },
        };
        point_tracks.push(results);
        samples.push(sample);
        prev = frame;
    }

    Ok(SequentialTrackingResult {
        point_tracks,
        samples,
        initial_points: initial_points.to_vec(),
    })
}

/// Run the sequential tracker over an iterator of decoded grayscale
/// frames (the caller supplies decode; see the module STOP note).
///
/// Refusals (all-or-nothing, no partial result): fewer than
/// `min_points` initial points, non-finite points, no frames, a frame
/// that fails validation, a dimension change mid-stream, or an
/// untextured first frame. A frame whose points all fail is a *lost
/// sample* (held transform, confidence 0), not an error.
pub fn run_sequential_tracking<I>(
    frames: I,
    initial_points: &[Point2],
    config: &SequentialTrackingConfig,
) -> Result<SequentialTrackingResult, TrackingError>
where
    I: Iterator<Item = GrayFrame>,
{
    run_sequential_tracking_from_source(GrayFrameSourceAdapter::new(frames), initial_points, config)
}

/// [`run_sequential_tracking`] over a [`GrayFrameSource`].
pub fn run_sequential_tracking_from_source<S: GrayFrameSource>(
    mut source: S,
    initial_points: &[Point2],
    config: &SequentialTrackingConfig,
) -> Result<SequentialTrackingResult, TrackingError> {
    run_sequential_core(|| source.next_frame(), initial_points, config)
}

/// Argv shape (pure builder, no spawn) for the future sequential
/// decode: one ffmpeg decoding to 8-bit `gray` rawvideo at the 480 px
/// analysis cap computed from the source dimensions, mirroring the
/// `waveform.rs` one-spawn streaming pattern. Frame-accurate indexing
/// (discarding `round(inPoint*fps)` frames) and cancel/timeout
/// kill+reap are the app worker's job — see the module STOP note.
pub fn tracking_decode_args(
    path: &Path,
    source_width: u32,
    source_height: u32,
) -> Vec<OsString> {
    let (w, h) = analysis_dimensions(source_width, source_height);
    vec![
        OsString::from("-v"),
        OsString::from("error"),
        OsString::from("-protocol_whitelist"),
        OsString::from("file,pipe"),
        OsString::from("-i"),
        path.as_os_str().to_os_string(),
        OsString::from("-vf"),
        OsString::from(format!("scale={w}:{h}")),
        OsString::from("-pix_fmt"),
        OsString::from("gray"),
        OsString::from("-f"),
        OsString::from("rawvideo"),
        OsString::from("-"),
    ]
}

/// Failures of the tracking core / builders. Messages for the runner
/// refusals mirror the web user-facing strings where one exists.
#[derive(Debug, Clone, PartialEq)]
pub enum TrackingError {
    TooFewPoints { needed: usize, got: usize },
    NoFrames,
    UntexturedRegion,
    InvalidPoint(String),
    InvalidFrame(String),
    DimensionMismatch { expected: (u32, u32), got: (u32, u32) },
    InvalidSignatureInput(String),
    InvalidAnalysis(String),
    InvalidApplication(String),
    InvalidMetadata(String),
    Source(String),
}

impl fmt::Display for TrackingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooFewPoints { needed, got } => {
                write!(f, "tracking needs at least {needed} points, got {got}")
            }
            Self::NoFrames => write!(f, "Could not decode tracking frame 0"),
            Self::UntexturedRegion => {
                write!(f, "Choose a textured region: the initial points have too little detail to track")
            }
            Self::InvalidPoint(m) | Self::InvalidFrame(m) => write!(f, "{m}"),
            Self::DimensionMismatch { expected, got } => write!(
                f,
                "tracking frames must have equal dimensions: expected {}x{}, got {}x{}",
                expected.0, expected.1, got.0, got.1
            ),
            Self::InvalidSignatureInput(m)
            | Self::InvalidAnalysis(m)
            | Self::InvalidApplication(m)
            | Self::InvalidMetadata(m)
            | Self::Source(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for TrackingError {}

/// A `{x, y}` position in stored (source-pixel) JSON, `f64` like the
/// web numbers.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TrackingPosition {
    pub x: f64,
    pub y: f64,
}

impl TrackingPosition {
    pub fn to_point2(self) -> Point2 {
        Point2::new(self.x as f32, self.y as f32)
    }
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

impl From<Point2> for TrackingPosition {
    fn from(p: Point2) -> Self {
        Self { x: p.x as f64, y: p.y as f64 }
    }
}

/// Web tracked-point keyframe
/// (`motion-tracking-engine.ts:65-70`): `{frame, position, scale?,
/// rotation?}`. The web engine always emits scale and rotation; both
/// are optional on read for older projects.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TrackingKeyframe {
    pub frame: i64,
    pub position: TrackingPosition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<f64>,
}

/// Web tracking region in source pixels
/// (`motion-tracking-engine.ts` `Rectangle`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TrackingRegion {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl TrackingRegion {
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.width.is_finite() && self.height.is_finite()
    }
}

/// Per-frame state strings (`motion-track-session.ts` `TrackStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackState {
    Tracked,
    Reacquired,
    Predicted,
}

impl TrackState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tracked => "tracked",
            Self::Reacquired => "reacquired",
            Self::Predicted => "predicted",
        }
    }
}

/// Web `TrackingStats` (`motion-tracking-engine.ts:87-94`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackingStats {
    pub frames: u64,
    pub elapsed_ms: f64,
    pub frames_per_second: f64,
    pub decode_ms: f64,
    pub track_ms: f64,
}

/// Web `TrackingData` (`motion-tracking-engine.ts:72-85`), field order
/// following the interface. `states`/`manualFrames` are omitted when
/// empty and `stats` when absent, matching older web projects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackingData {
    pub track_id: String,
    pub clip_id: String,
    pub keyframes: Vec<TrackingKeyframe>,
    pub confidence: Vec<f64>,
    pub lost_frames: Vec<i64>,
    pub region: TrackingRegion,
    pub frame_rate: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<TrackState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manual_frames: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<TrackingStats>,
}

/// Stored analysis envelope on the source clip's metadata:
/// `{version: 1, signature, data}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackingAnalysis {
    pub version: u32,
    pub signature: String,
    pub data: TrackingData,
}

/// Web apply options (`motion-tracking-edit.ts:11`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionTrackingApplyOptions {
    pub offset: TrackingPosition,
    pub apply_scale: bool,
    pub apply_rotation: bool,
    /// Smoothing radius in frames, web slider range 0..=10.
    pub smoothing: f64,
    pub mode: MotionTrackingApplyMode,
}

/// Web apply mode (`motion-tracking-edit.ts:11`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MotionTrackingApplyMode {
    Follow,
    Pin,
}

/// Stored application envelope on a target clip's metadata
/// (`motion-tracking-edit.ts:12`). `replaced_keys` are the web
/// `Keyframe` objects displaced by an application, kept as opaque
/// JSON values so a later remove/restore slice round-trips them
/// verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionTrackingApplication {
    pub version: u32,
    pub source_clip_id: String,
    pub generated_ids: Vec<String>,
    pub replaced_keys: Vec<Value>,
    pub options: MotionTrackingApplyOptions,
}

/// Inputs to the web source signature
/// (`motion-tracking-source.ts:6-10`):
/// `JSON.stringify({mediaId, sourceFile, metadata, frameRate, inPoint,
/// outPoint, duration, speed, reversed, speedKeyframes,
/// freezeFrames})`.
///
/// Field order here is the web order, and `None` optionals are omitted
/// (JSON.stringify drops `undefined`), matching web exactly when the
/// caller supplies the web-shaped values. `metadata` must be the
/// web-shaped `media.metadata` object as a JSON value — pass the
/// loaded project's media metadata object verbatim rather than a
/// reserialization of the native typed metadata (see the module
/// signature-hazard note). [`WebMediaMetadataFingerprint::to_value`]
/// builds such an object from the core fingerprint fields when the raw
/// web object is unavailable.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackingSourceSignatureParts {
    pub media_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_file: Option<Value>,
    pub metadata: Value,
    pub frame_rate: f64,
    pub in_point: f64,
    pub out_point: f64,
    pub duration: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reversed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_keyframes: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub freeze_frames: Option<Value>,
}

/// The core `media.metadata` fingerprint fields web importers always
/// write (`project.ts` `MediaMetadata:432-466`: duration, width,
/// height, frameRate, codec, sampleRate, channels, fileSize), plus any
/// extra web metadata keys preserved verbatim via `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebMediaMetadataFingerprint {
    pub duration: f64,
    pub width: f64,
    pub height: f64,
    pub frame_rate: f64,
    pub codec: String,
    pub sample_rate: f64,
    pub channels: f64,
    pub file_size: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl WebMediaMetadataFingerprint {
    pub fn new(
        duration: f64,
        width: f64,
        height: f64,
        frame_rate: f64,
        codec: &str,
        sample_rate: f64,
        channels: f64,
        file_size: f64,
    ) -> Self {
        Self {
            duration,
            width,
            height,
            frame_rate,
            codec: codec.to_string(),
            sample_rate,
            channels,
            file_size,
            extra: Map::new(),
        }
    }

    /// Serialize to the web-shaped metadata object for embedding in
    /// [`tracking_source_signature`]. Hazard: nested key order follows
    /// serde serialization (core fields in declaration order, extras
    /// in map order), which may differ from web's JS insertion order;
    /// prefer embedding the project's original web metadata value when
    /// available.
    pub fn to_value(&self) -> Result<Value, TrackingError> {
        if !(self.duration.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.frame_rate.is_finite()
            && self.sample_rate.is_finite()
            && self.channels.is_finite()
            && self.file_size.is_finite())
        {
            return Err(TrackingError::InvalidSignatureInput(
                "media metadata fingerprint fields must be finite".into(),
            ));
        }
        serde_json::to_value(self)
            .map_err(|e| TrackingError::InvalidSignatureInput(e.to_string()))
    }
}

/// Build the web source signature string from its parts, in web field
/// order. Refuses the invalid frame ranges the web source refuses
/// (`motion-tracking-source.ts:41-42`): non-positive frame rate or
/// duration, or `outPoint <= inPoint`.
pub fn tracking_source_signature(parts: &TrackingSourceSignatureParts) -> Result<String, TrackingError> {
    if parts.media_id.is_empty() {
        return Err(TrackingError::InvalidSignatureInput(
            "signature mediaId must not be empty".into(),
        ));
    }
    if !parts.metadata.is_object() {
        return Err(TrackingError::InvalidSignatureInput(
            "signature metadata must be the web-shaped media.metadata object".into(),
        ));
    }
    if let Some(sf) = &parts.source_file {
        if !sf.is_object() {
            return Err(TrackingError::InvalidSignatureInput(
                "signature sourceFile must be the web-shaped object".into(),
            ));
        }
    }
    if !(parts.frame_rate.is_finite() && parts.frame_rate > 0.0) {
        return Err(TrackingError::InvalidSignatureInput(
            "signature frameRate must be positive".into(),
        ));
    }
    if !(parts.in_point.is_finite()
        && parts.out_point.is_finite()
        && parts.out_point > parts.in_point)
    {
        return Err(TrackingError::InvalidSignatureInput(
            "signature requires outPoint > inPoint".into(),
        ));
    }
    if !(parts.duration.is_finite() && parts.duration > 0.0) {
        return Err(TrackingError::InvalidSignatureInput(
            "signature duration must be positive".into(),
        ));
    }
    if parts.speed.map(|s| !s.is_finite()).unwrap_or(false) {
        return Err(TrackingError::InvalidSignatureInput(
            "signature speed must be finite".into(),
        ));
    }
    serde_json::to_string(parts).map_err(|e| TrackingError::InvalidSignatureInput(e.to_string()))
}

/// Mirror of web `validAnalysis` (`motion-tracking-edit.ts:27-41`)
/// minus the signature equality check (that needs the caller's current
/// source parts; see [`validate_tracking_analysis_signature`]).
pub fn validate_tracking_analysis(analysis: &TrackingAnalysis) -> Result<(), TrackingError> {
    let bad = |m: &str| TrackingError::InvalidAnalysis(m.to_string());
    if analysis.version != 1 {
        return Err(bad("analysis version must be 1"));
    }
    let data = &analysis.data;
    if data.clip_id.is_empty() || data.track_id.is_empty() {
        return Err(bad("analysis trackId/clipId must not be empty"));
    }
    if !(data.frame_rate.is_finite() && data.frame_rate > 0.0) {
        return Err(bad("analysis frameRate must be positive"));
    }
    if data.keyframes.is_empty() {
        return Err(bad("analysis keyframes must not be empty"));
    }
    if data.confidence.len() != data.keyframes.len() {
        return Err(bad("analysis confidence must parallel keyframes"));
    }
    if !data.confidence.iter().all(|c| c.is_finite()) {
        return Err(bad("analysis confidence values must be finite"));
    }
    if !(data.region.x.is_finite()
        && data.region.y.is_finite()
        && data.region.width.is_finite()
        && data.region.height.is_finite())
    {
        return Err(bad("analysis region must be finite"));
    }
    for (i, key) in data.keyframes.iter().enumerate() {
        if key.frame < 0 {
            return Err(bad("analysis keyframe frames must be >= 0"));
        }
        if i > 0 && key.frame <= data.keyframes[i - 1].frame {
            return Err(bad("analysis keyframe frames must strictly increase"));
        }
        if !key.position.is_finite() {
            return Err(bad("analysis keyframe positions must be finite"));
        }
        if let Some(s) = key.scale {
            if !(s.is_finite() && s > 0.0) {
                return Err(bad("analysis keyframe scale must be positive"));
            }
        }
        if let Some(r) = key.rotation {
            if !r.is_finite() {
                return Err(bad("analysis keyframe rotation must be finite"));
            }
        }
    }
    if !data.states.is_empty() && data.states.len() != data.keyframes.len() {
        return Err(bad("analysis states must parallel keyframes"));
    }
    Ok(())
}

/// True when `analysis` is valid and its signature equals the expected
/// web signature for the clip's current source (the check web performs
/// in `readMotionTrackingAnalysis`, `motion-tracking-edit.ts:49`).
pub fn validate_tracking_analysis_signature(
    analysis: &TrackingAnalysis,
    clip_id: &str,
    expected_signature: &str,
) -> bool {
    analysis.data.clip_id == clip_id
        && analysis.signature == expected_signature
        && validate_tracking_analysis(analysis).is_ok()
}

/// Build a stored [`TrackingAnalysis`] from runner samples. Sample
/// positions are in analysis pixels and are scaled to source pixels by
/// `analysis_scale_x/y` (web divides the analysis scale back out,
/// `motion-track-session.ts:89`); `region` is already in source
/// pixels. Lost samples become `lostFrames` + `predicted` states;
/// confidences are clamped to `0..=1`.
pub fn build_tracking_analysis(
    track_id: &str,
    clip_id: &str,
    signature: &str,
    frame_rate: f64,
    region: TrackingRegion,
    samples: &[FrameTransformSample],
    analysis_scale_x: f64,
    analysis_scale_y: f64,
    stats: Option<TrackingStats>,
) -> Result<TrackingAnalysis, TrackingError> {
    let bad = |m: &str| TrackingError::InvalidAnalysis(m.to_string());
    if track_id.is_empty() || clip_id.is_empty() {
        return Err(bad("trackId/clipId must not be empty"));
    }
    if signature.is_empty() {
        return Err(bad("signature must not be empty"));
    }
    if !(frame_rate.is_finite() && frame_rate > 0.0) {
        return Err(bad("frameRate must be positive"));
    }
    if !(region.is_finite()
        && region.width > 0.0
        && region.height > 0.0)
    {
        return Err(bad("region must be finite with positive size"));
    }
    if !(analysis_scale_x.is_finite()
        && analysis_scale_x > 0.0
        && analysis_scale_y.is_finite()
        && analysis_scale_y > 0.0)
    {
        return Err(bad("analysis scales must be positive"));
    }
    if samples.is_empty() {
        return Err(bad("tracking path is empty"));
    }

    let mut keyframes = Vec::with_capacity(samples.len());
    let mut confidence = Vec::with_capacity(samples.len());
    let mut lost_frames = Vec::new();
    let mut states = Vec::with_capacity(samples.len());
    let mut prev_frame: Option<u32> = None;
    for s in samples {
        if let Some(p) = prev_frame {
            if s.frame <= p {
                return Err(bad("sample frames must strictly increase"));
            }
        }
        prev_frame = Some(s.frame);
        if !(s.position.is_finite() && s.scale.is_finite() && s.scale > 0.0 && s.rotation_degrees.is_finite() && s.confidence.is_finite()) {
            return Err(bad("sample values must be finite with positive scale"));
        }
        let pos = TrackingPosition {
            x: s.position.x as f64 * analysis_scale_x,
            y: s.position.y as f64 * analysis_scale_y,
        };
        if !pos.is_finite() {
            return Err(bad("scaled sample positions must be finite"));
        }
        keyframes.push(TrackingKeyframe {
            frame: s.frame as i64,
            position: pos,
            scale: Some(s.scale as f64),
            rotation: Some(s.rotation_degrees as f64),
        });
        confidence.push((s.confidence as f64).clamp(0.0, 1.0));
        if s.lost {
            lost_frames.push(s.frame as i64);
            states.push(TrackState::Predicted);
        } else {
            states.push(TrackState::Tracked);
        }
    }
    if let Some(st) = &stats {
        if !(st.elapsed_ms.is_finite()
            && st.frames_per_second.is_finite()
            && st.decode_ms.is_finite()
            && st.track_ms.is_finite())
        {
            return Err(bad("stats values must be finite"));
        }
    }

    let analysis = TrackingAnalysis {
        version: 1,
        signature: signature.to_string(),
        data: TrackingData {
            track_id: track_id.to_string(),
            clip_id: clip_id.to_string(),
            keyframes,
            confidence,
            lost_frames,
            region,
            frame_rate,
            states,
            manual_frames: Vec::new(),
            stats,
        },
    };
    validate_tracking_analysis(&analysis)?;
    Ok(analysis)
}

fn metadata_object_mut(metadata: &mut Value) -> Result<&mut Map<String, Value>, TrackingError> {
    if metadata.is_null() {
        *metadata = Value::Object(Map::new());
    }
    match metadata {
        Value::Object(map) => Ok(map),
        _ => Err(TrackingError::InvalidMetadata(
            "clip metadata must be a JSON object".into(),
        )),
    }
}

/// Insert `analysis` into a clip metadata value under
/// [`MOTION_TRACKING_ANALYSIS_KEY`] (a `Null` metadata becomes a fresh
/// object). Pure value op: the app commit path owns the model write.
pub fn insert_tracking_analysis(
    metadata: &mut Value,
    analysis: &TrackingAnalysis,
) -> Result<(), TrackingError> {
    validate_tracking_analysis(analysis)?;
    let value = serde_json::to_value(analysis)
        .map_err(|e| TrackingError::InvalidAnalysis(e.to_string()))?;
    metadata_object_mut(metadata)?.insert(MOTION_TRACKING_ANALYSIS_KEY.to_string(), value);
    Ok(())
}

/// Read and validate the stored analysis from a clip metadata value.
/// Signature freshness is the caller's check
/// ([`validate_tracking_analysis_signature`]).
pub fn get_tracking_analysis(metadata: &Value) -> Option<TrackingAnalysis> {
    let raw = metadata.as_object()?.get(MOTION_TRACKING_ANALYSIS_KEY)?;
    let analysis: TrackingAnalysis = serde_json::from_value(raw.clone()).ok()?;
    validate_tracking_analysis(&analysis).ok()?;
    Some(analysis)
}

/// Build a stored [`MotionTrackingApplication`] value object.
/// `generated_ids` are the ids [`materialize_tracking_application`]
/// minted for its transform keyframes, `replaced_keys` the displaced
/// web keyframe objects preserved verbatim.
pub fn build_tracking_application(
    source_clip_id: &str,
    generated_ids: Vec<String>,
    replaced_keys: Vec<Value>,
    options: MotionTrackingApplyOptions,
) -> Result<MotionTrackingApplication, TrackingError> {
    let bad = |m: &str| TrackingError::InvalidApplication(m.to_string());
    if source_clip_id.is_empty() {
        return Err(bad("sourceClipId must not be empty"));
    }
    if generated_ids.is_empty() || generated_ids.iter().any(|id| id.is_empty()) {
        return Err(bad("generatedIds must be non-empty"));
    }
    if !options.offset.is_finite() {
        return Err(bad("apply offset must be finite"));
    }
    if !(options.smoothing.is_finite() && (0.0..=10.0).contains(&options.smoothing)) {
        return Err(bad("apply smoothing must be within 0..=10"));
    }
    Ok(MotionTrackingApplication {
        version: 1,
        source_clip_id: source_clip_id.to_string(),
        generated_ids,
        replaced_keys,
        options,
    })
}

/// Insert `application` into a clip metadata value under
/// [`MOTION_TRACKING_APPLICATION_KEY`].
pub fn insert_tracking_application(
    metadata: &mut Value,
    application: &MotionTrackingApplication,
) -> Result<(), TrackingError> {
    if application.version != 1
        || application.source_clip_id.is_empty()
        || !application.generated_ids.iter().all(|id| !id.is_empty())
    {
        return Err(TrackingError::InvalidApplication(
            "application is not well-formed".into(),
        ));
    }
    let value = serde_json::to_value(application)
        .map_err(|e| TrackingError::InvalidApplication(e.to_string()))?;
    metadata_object_mut(metadata)?.insert(MOTION_TRACKING_APPLICATION_KEY.to_string(), value);
    Ok(())
}

/// Read the stored application from a clip metadata value (web
/// `readMotionTrackingApplication` shape check,
/// `motion-tracking-edit.ts:52-55`).
pub fn get_tracking_application(metadata: &Value) -> Option<MotionTrackingApplication> {
    let raw = metadata.as_object()?.get(MOTION_TRACKING_APPLICATION_KEY)?;
    let application: MotionTrackingApplication = serde_json::from_value(raw.clone()).ok()?;
    if application.version == 1 {
        Some(application)
    } else {
        None
    }
}

/// Position/confidence/state at a (possibly fractional) frame,
/// linearly interpolated between stored samples — the web
/// `trackingPointAt` semantics (`motion-track-data.ts:32-46`), minus
/// scale/rotation interpolation which web also does not do here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackingPointAt {
    pub position: TrackingPosition,
    pub confidence: f64,
    pub state: TrackState,
    pub exact: bool,
}

fn state_of(data: &TrackingData, index: usize) -> TrackState {
    if let Some(s) = data.states.get(index) {
        return *s;
    }
    let frame = data.keyframes[index].frame;
    if data.lost_frames.contains(&frame) {
        TrackState::Predicted
    } else {
        TrackState::Tracked
    }
}

/// [`TrackingPointAt`] lookup; `None` for an empty path. Frames at or
/// beyond either end clamp to the end sample (web behaviour).
pub fn tracking_point_at(data: &TrackingData, frame: f64) -> Option<TrackingPointAt> {
    if data.keyframes.is_empty() || !frame.is_finite() {
        return None;
    }
    let mut next = data
        .keyframes
        .iter()
        .position(|k| (k.frame as f64) >= frame)
        .unwrap_or(data.keyframes.len() - 1);
    let after = &data.keyframes[next];
    if after.frame as f64 == frame || next == 0 || (after.frame as f64) < frame {
        return Some(TrackingPointAt {
            position: after.position,
            confidence: data.confidence.get(next).copied().unwrap_or(1.0),
            state: state_of(data, next),
            exact: after.frame as f64 == frame,
        });
    }
    let before = &data.keyframes[next - 1];
    let t = (frame - before.frame as f64) / ((after.frame - before.frame).max(1) as f64);
    next -= 1;
    Some(TrackingPointAt {
        position: TrackingPosition {
            x: before.position.x + (after.position.x - before.position.x) * t,
            y: before.position.y + (after.position.y - before.position.y) * t,
        },
        confidence: data
            .confidence
            .get(next)
            .copied()
            .unwrap_or(1.0)
            .min(data.confidence.get(next + 1).copied().unwrap_or(1.0)),
        state: state_of(data, next),
        exact: false,
    })
}

/* ----------------- motion-tracking apply materialization -----------------
 * Pure port (T2680) of web `computeApplication`
 * (`apps/web/src/services/motion-tracking-edit.ts:141-201`),
 * `projectTrackedPoint` (`motion-tracking-edit.ts:113-124`),
 * `animatedTransform` (`motion-tracking-edit.ts:102-110`),
 * `originalKeys` (`motion-tracking-edit.ts:95-100`) and
 * `compactLinearKeys` (`motion-tracking-edit.ts:126-139`), plus
 * `resolveCanvasFitDimensions`
 * (`packages/core/src/video/canvas-fit.ts:12-58`). The web functions
 * close over the whole project/clips/media; here every input they
 * read is an explicit [`TrackingMaterializationParams`] field, so
 * the app slice can supply them from the typed model. Frame ->
 * seconds uses `data.frame_rate` (`analysis.data.frameRate`,
 * `motion-tracking-edit.ts:157-171`), never a project frame rate.
 * Generated model keyframes are clip-local on the TARGET clip
 * (`source.startTime + frame/frameRate - target.startTime`,
 * `motion-tracking-edit.ts:192`), linear-eased, with web ids
 * `tracking-{trackId}-{property}-{index}` (`:192`), property names
 * `position.x`/`position.y`/`scale.x`/`scale.y`/`rotation` — the
 * channels T2677 export renders. `model::Keyframe.value` is an
 * opaque `Value`, so each numeric channel value rides as a JSON
 * number (`Value::Number`, finite-checked like web `:190`).
 *
 * Lost frames: web `computeApplication` never reads `lostFrames` or
 * `confidence` (the only references in the file are the
 * `validAnalysis` shape checks, `:31-35`); EVERY stored keyframe —
 * including a lost sample, whose stored position the tracker held
 * from the previous frame — enters smoothing, `atTime`
 * interpolation, and selection (`:151-170`). This port does the
 * same: lost samples are interpolated through, never skipped.
 */

/// Web `resolveCanvasFitDimensions`
/// (`packages/core/src/video/canvas-fit.ts:12-58`): fitted
/// `(width, height)` for a source rect drawn into the canvas.
/// Non-finite or non-positive input of any of the four sizes falls
/// back to the (clamped-at-zero) canvas size, exactly as web;
/// an absent/`"none"`/empty fit mode reads as `"contain"`, and any
/// unknown mode takes the contain branch, as web's ternary does.
pub fn resolve_canvas_fit_dimensions(
    fit_mode: Option<&str>,
    source_width: f64,
    source_height: f64,
    canvas_width: f64,
    canvas_height: f64,
) -> (f64, f64) {
    if !source_width.is_finite()
        || !source_height.is_finite()
        || !canvas_width.is_finite()
        || !canvas_height.is_finite()
        || source_width <= 0.0
        || source_height <= 0.0
        || canvas_width <= 0.0
        || canvas_height <= 0.0
    {
        let width = if canvas_width.is_finite() { canvas_width.max(0.0) } else { 0.0 };
        let height = if canvas_height.is_finite() { canvas_height.max(0.0) } else { 0.0 };
        return (width, height);
    }
    let mode = match fit_mode {
        None | Some("") | Some("none") => "contain",
        Some(mode) => mode,
    };
    if mode == "stretch" {
        return (canvas_width, canvas_height);
    }
    let source_aspect = source_width / source_height;
    let canvas_aspect = canvas_width / canvas_height;
    let fit_by_height = if mode == "cover" {
        source_aspect > canvas_aspect
    } else {
        source_aspect <= canvas_aspect
    };
    if fit_by_height {
        (canvas_height * source_aspect, canvas_height)
    } else {
        (canvas_width, canvas_width / source_aspect)
    }
}

/// Display size for stored source pixels under a pixel aspect ratio
/// (web `displaySizeFor`, `packages/core/src/media/interpretation.ts:
/// 111-114`): the width stretched by PAR, rounded to an even number
/// (at least 2); square pixels (or a non-positive/non-finite PAR)
/// keep the stored size. Callers pass the result as the display
/// dimensions of [`TrackingMaterializationParams`] /
/// [`project_tracked_point`] — web gets them from
/// `interpretedDisplaySize(media)` (`motion-tracking-edit.ts:116`),
/// i.e. `displaySizeFor(metadata.width, metadata.height,
/// effectivePixelAspect(media))`.
pub fn tracking_display_size(width: f64, height: f64, pixel_aspect: f64) -> (f64, f64) {
    if !(pixel_aspect > 0.0) || (pixel_aspect - 1.0).abs() < 1e-9 {
        (width, height)
    } else {
        ((((width * pixel_aspect) / 2.0).round() * 2.0).max(2.0), height)
    }
}

/// Web `projectTrackedPoint` (`motion-tracking-edit.ts:113-124`):
/// a tracked point in stored source pixels, mapped through an
/// already-animated source `transform` onto canvas pixels measured
/// from the top-left. `source_width`/`source_height` are the stored
/// media size (`media.metadata.width/height`);
/// `source_display_width`/`source_display_height` are its
/// pixel-aspect display size (see [`tracking_display_size`]). The
/// y crop term deliberately uses the stored height while the x crop
/// term uses the display width — web `:119-120` verbatim. Results
/// may be non-finite for degenerate inputs (web likewise propagates
/// them and its apply refuses, `:190`); the materializer validates
/// its inputs before calling and finite-checks every emitted value.
pub fn project_tracked_point(
    canvas_width: f64,
    canvas_height: f64,
    source_width: f64,
    source_height: f64,
    source_display_width: f64,
    source_display_height: f64,
    transform: &Transform,
    position: TrackingPosition,
) -> TrackingPosition {
    let crop = transform.crop.as_ref();
    let par_x = source_display_width / source_width;
    let width = source_display_width * crop.map(|c| c.width).unwrap_or(1.0);
    let height = source_display_height * crop.map(|c| c.height).unwrap_or(1.0);
    let (fitted_width, fitted_height) = resolve_canvas_fit_dimensions(
        transform.fit_mode.as_deref(),
        width,
        height,
        canvas_width,
        canvas_height,
    );
    let x = (position.x * par_x
        - crop.map(|c| c.x).unwrap_or(0.0) * source_display_width
        - width * transform.anchor.x)
        * fitted_width
        / width
        * transform.scale.x;
    let y = (position.y
        - crop.map(|c| c.y).unwrap_or(0.0) * source_height
        - height * transform.anchor.y)
        * fitted_height
        / height
        * transform.scale.y;
    let radians = transform.rotation * std::f64::consts::PI / 180.0;
    TrackingPosition {
        x: canvas_width / 2.0 + transform.position.x + x * radians.cos() - y * radians.sin(),
        y: canvas_height / 2.0 + transform.position.y + x * radians.sin() + y * radians.cos(),
    }
}

/// Web `animatedTransform` (`motion-tracking-edit.ts:102-110`): the
/// base transform with `position.x`/`position.y`/`scale.x`/
/// `scale.y`/`rotation` re-sampled from `keyframes` at clip-local
/// `local_time` (crop/fit/anchor stay the base values, as web's
/// spread does). Sampling reuses the native lane evaluator
/// `crate::keyframes::model_lane_value_at` (web:
/// `keyframeEngine.getValueAtTime(...).value`, falling back to the
/// base field when the value is absent or non-finite); its known
/// panel lossiness (only `"linear"`/`"hold"` curves are honoured,
/// every other easing reads linear) is inherited here.
fn animated_tracking_transform(
    base: &Transform,
    keyframes: &[Keyframe],
    local_time: f64,
) -> Transform {
    let sample = |property: &str, fallback: f64| -> f64 {
        crate::keyframes::model_lane_value_at(keyframes, property, local_time)
            .filter(|value| value.is_finite())
            .unwrap_or(fallback)
    };
    let mut out = base.clone();
    out.position.x = sample("position.x", base.position.x);
    out.position.y = sample("position.y", base.position.y);
    out.scale.x = sample("scale.x", base.scale.x);
    out.scale.y = sample("scale.y", base.scale.y);
    out.rotation = sample("rotation", base.rotation);
    out
}

/// Every input web `computeApplication` reads from the project, the
/// source/target clips and the media, made explicit (T2680). For a
/// self-apply the caller passes the same clip's transform/keyframes
/// and start/duration (in seconds, timeline-absolute) for both
/// sides; `target_normalized` is `false` for regular timeline
/// clips and `true` only for the web overlay targets (text/shape/
/// svg/sticker clips, `getMotionTrackingTarget`
/// `motion-tracking-edit.ts:15-25`), whose positions are canvas
/// fractions (pin offset base 0, divisors = canvas size, `:180-185`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackingMaterializationParams<'a> {
    /// Project canvas width in pixels (`project.settings.width`).
    pub canvas_width: f64,
    /// Project canvas height in pixels (`project.settings.height`).
    pub canvas_height: f64,
    /// Stored source width in pixels (`media.metadata.width`).
    pub source_width: f64,
    /// Stored source height in pixels (`media.metadata.height`).
    pub source_height: f64,
    /// Pixel-aspect display width (`interpretedDisplaySize`, via
    /// [`tracking_display_size`]); equals `source_width` at PAR 1.
    pub source_display_width: f64,
    /// Pixel-aspect display height; equals `source_height` at PAR 1.
    pub source_display_height: f64,
    /// Source clip timeline start, seconds (`source.startTime`).
    pub source_start_time: f64,
    /// Source clip duration, seconds (`source.duration`).
    pub source_duration: f64,
    /// Source clip base transform (`source.transform`).
    pub source_transform: &'a Transform,
    /// Source clip keyframes as stored (`source.keyframes`); web
    /// samples these verbatim in `projectTrackedPoint`.
    pub source_keyframes: &'a [Keyframe],
    /// Target clip timeline start, seconds (`target.clip.startTime`).
    pub target_start_time: f64,
    /// Target clip duration, seconds (`target.clip.duration`).
    pub target_duration: f64,
    /// Target clip base transform (`target.clip.transform`).
    pub target_transform: &'a Transform,
    /// Target clip keyframes as stored (`target.clip.keyframes`);
    /// a prior application is stripped from these by
    /// `target_prior_application` before use (web `originalKeys`).
    pub target_keyframes: &'a [Keyframe],
    /// The target's stored application, if any
    /// (`readMotionTrackingApplication`): its `generatedIds` are
    /// removed from `target_keyframes` and its `replacedKeys`
    /// restored, web `originalKeys` (`motion-tracking-edit.ts:95-100`).
    pub target_prior_application: Option<&'a MotionTrackingApplication>,
    /// Overlay (normalized-fraction) target, web `target.normalized`.
    pub target_normalized: bool,
    /// Apply options (`MotionTrackingApplyOptions`): offset,
    /// apply-scale/rotation channel gates, smoothing radius, mode.
    pub options: MotionTrackingApplyOptions,
}

/// Output of [`materialize_tracking_application`] (T2680): the
/// generated keyframes, the merged target keyframe list (web
/// `computeApplication`'s return, `:199-200`: surviving originals —
/// prior generated keys stripped, displaced keys removed — followed
/// by the generated keys grouped by controlled property), and the
/// application envelope to store on the target clip. The app slice
/// sets `clip.keyframes = merged_keyframes` and inserts
/// `application` via [`insert_tracking_application`]; nothing here
/// mutates a project.
#[derive(Debug, Clone, PartialEq)]
pub struct MotionTrackingMaterialization {
    /// Generated transform keyframes after `compactLinearKeys`,
    /// grouped in controlled-property order (`position.x`,
    /// `position.y`, then `scale.x`/`scale.y`, then `rotation`).
    pub generated_keyframes: Vec<Keyframe>,
    /// `remaining ++ generated` (web `:199-200`).
    pub merged_keyframes: Vec<Keyframe>,
    /// Stored application envelope: `generatedIds` = the generated
    /// keyframe ids (post-compaction), `replacedKeys` = the original
    /// keys this application displaced (web `:197`).
    pub application: MotionTrackingApplication,
}

/// Web `originalKeys` (`motion-tracking-edit.ts:95-100`): the
/// target's keyframes with any prior application undone — generated
/// ids removed, `replacedKeys` appended back. An absent or
/// non-version-1 prior application leaves the stored keys untouched.
fn tracking_original_keys(
    target_keyframes: &[Keyframe],
    prior: Option<&MotionTrackingApplication>,
) -> Result<Vec<Keyframe>, TrackingError> {
    let Some(application) = prior.filter(|app| app.version == 1) else {
        return Ok(target_keyframes.to_vec());
    };
    let mut out: Vec<Keyframe> = target_keyframes
        .iter()
        .filter(|key| !application.generated_ids.contains(&key.id))
        .cloned()
        .collect();
    for raw in &application.replaced_keys {
        let key: Keyframe = serde_json::from_value(raw.clone()).map_err(|error| {
            TrackingError::InvalidApplication(format!(
                "stored replaced key is not a web keyframe: {error}"
            ))
        })?;
        out.push(key);
    }
    Ok(out)
}

fn tracking_key_value(key: &Keyframe) -> f64 {
    key.value.as_f64().unwrap_or(0.0)
}

/// Web `compactLinearKeys` (`motion-tracking-edit.ts:126-139`):
/// drop numerically collinear interior points (tolerance 1e-8 on
/// the value predicted by the neighbours), retaining the authored
/// sampled path otherwise. Pure.
pub fn compact_linear_keys(keys: &[Keyframe]) -> Vec<Keyframe> {
    let mut output: Vec<Keyframe> = Vec::with_capacity(keys.len());
    for key in keys {
        while output.len() > 1 {
            let a = &output[output.len() - 2];
            let b = &output[output.len() - 1];
            let predicted = tracking_key_value(a)
                + (tracking_key_value(key) - tracking_key_value(a)) * (b.time - a.time)
                    / (key.time - a.time);
            if (predicted - tracking_key_value(b)).abs() > 1e-8 {
                break;
            }
            output.pop();
        }
        output.push(key.clone());
    }
    output
}

/// One selected sample in frame space (web smoothed `samples` /
/// `atTime` results, `motion-tracking-edit.ts:151-170`): `scale`/
/// `rotation` already have web's `?? 1` / `?? 0` defaults applied,
/// which is all the value formulas at `:184-186` ever read.
#[derive(Debug, Clone, Copy)]
struct TrackingSelectedSample {
    /// Analysis frame (fractional for the overlap endpoints).
    frame: f64,
    position: TrackingPosition,
    scale: f64,
    rotation: f64,
}

/// Materialize a tracking analysis into generated transform
/// keyframes (T2680): the generated-only half of
/// [`materialize_tracking_application`]. See its docs for the full
/// contract; this exists for callers that only need the new keys
/// (e.g. previewing an apply before committing it).
pub fn materialize_tracking_keyframes(
    data: &TrackingData,
    params: &TrackingMaterializationParams,
) -> Result<Vec<Keyframe>, TrackingError> {
    Ok(materialize_tracking_application(data, params)?.generated_keyframes)
}

/// Pure port of web `computeApplication`
/// (`motion-tracking-edit.ts:141-201`): apply the stored analysis
/// `data` to the target described by `params` and return the
/// generated keyframes, the merged target keyframe list, and the
/// application envelope — without touching any project (the app
/// slice commits, see the module STOP note).
///
/// Semantics, step for step (web line refs):
/// - Smoothing (`:150-155`): radius `round(clamp(smoothing,0,10))`
///   moving average over the POSITION only, window clamped to the
///   path ends; scale/rotation are not smoothed. (Stored options
///   additionally require `0..=10`, the range
///   [`build_tracking_application`] refuses outside of.)
/// - Selection (`:156-170`): `atTime(overlapStart)` endpoint, every
///   smoothed sample strictly inside the source/target overlap,
///   and `atTime(overlapEnd)` endpoint, with `atTime` linearly
///   interpolating position/scale/rotation between neighbouring
///   samples (clamped at the ends). Lost/confidence values are
///   never consulted (see the section note above); the stored
///   sample positions — held by the tracker on loss — flow through.
/// - Anchor/base (`:171-176`): the first selected sample projected
///   through the source's animated transform is the anchor; the
///   target base transform is its animated transform at the overlap
///   start over its ORIGINAL keys (prior application undone).
/// - Values (`:178-194`), per selected sample, emitted only for
///   controlled channels (`position.x`/`position.y` always,
///   `scale.x`/`scale.y` iff `apply_scale`, `rotation` iff
///   `apply_rotation`): follow = `base.position + (point-anchor +
///   offset)/divisor`; pin = `(point - (normalized ? 0 :
///   canvasCentre) + offset)/divisor`; scale =
///   `base.scale * sampleScale/firstScale * (pointTransform.scale/
///   anchorTransform.scale)` (ratio 1 when the anchor scale is
///   `|s| < 1e-6`); rotation = `base.rotation + sampleRotation -
///   firstRotation + pointTransform.rotation -
///   anchorTransform.rotation`. Non-finite controlled values refuse
///   ("Tracking produced an invalid transform").
/// - Displaced keys (`:174-176,198-200`): original keys on
///   controlled channels inside the target-local overlap window
///   `[localStart, localEnd]` are replaced (recorded in the
///   envelope); previously replaced channels no longer controlled
///   are restored through `originalKeys`. Generated keyframes are
///   `compactLinearKeys`-compacted per property (`:196`).
///
/// Refusals carry the web user-facing strings where one exists:
/// invalid options, empty path ("The tracking path is empty"),
/// non-overlapping clips ("The source and target clips do not
/// overlap"), and non-finite produced values. `data` itself is
/// shape-checked like web `validAnalysis` (`:27-41`); signature
/// freshness (`readMotionTrackingAnalysis`, `:43-50`) stays the
/// caller's check via [`validate_tracking_analysis_signature`].
/// The envelope's `sourceClipId` is `data.clip_id` — web's
/// `validAnalysis` requires it to equal the source clip id, so the
/// two coincide for any analysis web would accept.
pub fn materialize_tracking_application(
    data: &TrackingData,
    params: &TrackingMaterializationParams,
) -> Result<MotionTrackingMaterialization, TrackingError> {
    let bad = |message: &str| TrackingError::InvalidApplication(message.to_string());
    if !params.options.offset.is_finite()
        || !(params.options.smoothing.is_finite()
            && (0.0..=10.0).contains(&params.options.smoothing))
    {
        return Err(bad("Choose valid tracking options"));
    }
    if data.track_id.is_empty() {
        return Err(bad("analysis trackId must not be empty"));
    }
    if !(data.frame_rate.is_finite() && data.frame_rate > 0.0) {
        return Err(bad("analysis frameRate must be positive"));
    }
    if data.keyframes.is_empty() {
        return Err(bad("The tracking path is empty"));
    }
    for (index, key) in data.keyframes.iter().enumerate() {
        if key.frame < 0
            || (index > 0 && key.frame <= data.keyframes[index - 1].frame)
        {
            return Err(bad(
                "analysis keyframe frames must be >= 0 and strictly increase",
            ));
        }
        if !key.position.is_finite() {
            return Err(bad("analysis keyframe positions must be finite"));
        }
        if let Some(scale) = key.scale {
            if !(scale.is_finite() && scale > 0.0) {
                return Err(bad("analysis keyframe scale must be positive"));
            }
        }
        if let Some(rotation) = key.rotation {
            if !rotation.is_finite() {
                return Err(bad("analysis keyframe rotation must be finite"));
            }
        }
    }
    if !(params.canvas_width.is_finite()
        && params.canvas_width > 0.0
        && params.canvas_height.is_finite()
        && params.canvas_height > 0.0
        && params.source_width.is_finite()
        && params.source_width > 0.0
        && params.source_height.is_finite()
        && params.source_height > 0.0
        && params.source_display_width.is_finite()
        && params.source_display_width > 0.0
        && params.source_display_height.is_finite()
        && params.source_display_height > 0.0)
    {
        return Err(bad("canvas and source dimensions must be positive"));
    }
    if !(params.source_start_time.is_finite()
        && params.target_start_time.is_finite()
        && params.source_duration.is_finite()
        && params.target_duration.is_finite())
    {
        return Err(bad("clip start times and durations must be finite"));
    }
    for transform in [params.source_transform, params.target_transform] {
        if !(transform.position.x.is_finite()
            && transform.position.y.is_finite()
            && transform.scale.x.is_finite()
            && transform.scale.y.is_finite()
            && transform.rotation.is_finite()
            && transform.anchor.x.is_finite()
            && transform.anchor.y.is_finite())
        {
            return Err(bad("clip transforms must be finite"));
        }
        if let Some(crop) = &transform.crop {
            if !(crop.x.is_finite()
                && crop.y.is_finite()
                && crop.width.is_finite()
                && crop.height.is_finite())
            {
                return Err(bad("clip transforms must be finite"));
            }
        }
    }
    let overlap_start = params.source_start_time.max(params.target_start_time);
    let overlap_end = (params.source_start_time + params.source_duration)
        .min(params.target_start_time + params.target_duration);
    if !(overlap_end > overlap_start) {
        return Err(bad("The source and target clips do not overlap"));
    }

    let fps = data.frame_rate;
    let frames = &data.keyframes;
    let radius = params.options.smoothing.round().clamp(0.0, 10.0) as i64;
    let smoothed: Vec<TrackingSelectedSample> = frames
        .iter()
        .enumerate()
        .map(|(index, key)| {
            let lo = ((index as i64 - radius).max(0)) as usize;
            let hi = ((index as i64 + radius + 1).min(frames.len() as i64)) as usize;
            let (mut sum_x, mut sum_y) = (0.0f64, 0.0f64);
            for neighbour in &frames[lo..hi] {
                sum_x += neighbour.position.x;
                sum_y += neighbour.position.y;
            }
            let count = (hi - lo) as f64;
            TrackingSelectedSample {
                frame: key.frame as f64,
                position: TrackingPosition { x: sum_x / count, y: sum_y / count },
                scale: key.scale.unwrap_or(1.0),
                rotation: key.rotation.unwrap_or(0.0),
            }
        })
        .collect();

    // Web `atTime` (`motion-tracking-edit.ts:156-166`).
    let at_time = |local_time: f64| -> TrackingSelectedSample {
        let frame = local_time * fps;
        let mut index = smoothed
            .iter()
            .position(|sample| sample.frame >= frame)
            .unwrap_or(0);
        if smoothed.last().map(|sample| sample.frame < frame).unwrap_or(false) {
            index = smoothed.len() - 1;
        }
        let next = smoothed[index];
        let previous = smoothed[index.saturating_sub(1)];
        let span = next.frame - previous.frame;
        let fraction = if span > 0.0 {
            ((frame - previous.frame) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        TrackingSelectedSample {
            frame,
            position: TrackingPosition {
                x: previous.position.x + (next.position.x - previous.position.x) * fraction,
                y: previous.position.y + (next.position.y - previous.position.y) * fraction,
            },
            scale: previous.scale + (next.scale - previous.scale) * fraction,
            rotation: previous.rotation + (next.rotation - previous.rotation) * fraction,
        }
    };

    // Web `selected` (`motion-tracking-edit.ts:167-170`).
    let mut selected = vec![at_time(overlap_start - params.source_start_time)];
    for sample in &smoothed {
        let time = params.source_start_time + sample.frame / fps;
        if time > overlap_start && time < overlap_end {
            selected.push(*sample);
        }
    }
    selected.push(at_time(overlap_end - params.source_start_time));

    // Web `controlled` (`motion-tracking-edit.ts:173`), in order.
    let mut controlled: Vec<&'static str> = vec!["position.x", "position.y"];
    if params.options.apply_scale {
        controlled.push("scale.x");
        controlled.push("scale.y");
    }
    if params.options.apply_rotation {
        controlled.push("rotation");
    }

    let project = |transform: &Transform, position: TrackingPosition| -> TrackingPosition {
        project_tracked_point(
            params.canvas_width,
            params.canvas_height,
            params.source_width,
            params.source_height,
            params.source_display_width,
            params.source_display_height,
            transform,
            position,
        )
    };

    let base_keys = tracking_original_keys(params.target_keyframes, params.target_prior_application)?;
    let base = animated_tracking_transform(
        params.target_transform,
        &base_keys,
        overlap_start - params.target_start_time,
    );
    let first = selected[0];
    let anchor_transform = animated_tracking_transform(
        params.source_transform,
        params.source_keyframes,
        first.frame / fps,
    );
    let anchor = project(&anchor_transform, first.position);

    let mut properties: Vec<(&'static str, Vec<Keyframe>)> =
        controlled.iter().map(|property| (*property, Vec::new())).collect();
    for (index, sample) in selected.iter().enumerate() {
        let point_transform = animated_tracking_transform(
            params.source_transform,
            params.source_keyframes,
            sample.frame / fps,
        );
        let point = project(&point_transform, sample.position);
        let delta_x = point.x - anchor.x;
        let delta_y = point.y - anchor.y;
        let divisor_x = if params.target_normalized { params.canvas_width } else { 1.0 };
        let divisor_y = if params.target_normalized { params.canvas_height } else { 1.0 };
        let position_x = match params.options.mode {
            MotionTrackingApplyMode::Pin => {
                (point.x
                    - if params.target_normalized { 0.0 } else { params.canvas_width / 2.0 }
                    + params.options.offset.x)
                    / divisor_x
            }
            MotionTrackingApplyMode::Follow => {
                base.position.x + (delta_x + params.options.offset.x) / divisor_x
            }
        };
        let position_y = match params.options.mode {
            MotionTrackingApplyMode::Pin => {
                (point.y
                    - if params.target_normalized { 0.0 } else { params.canvas_height / 2.0 }
                    + params.options.offset.y)
                    / divisor_y
            }
            MotionTrackingApplyMode::Follow => {
                base.position.y + (delta_y + params.options.offset.y) / divisor_y
            }
        };
        let scale_factor_x = if anchor_transform.scale.x.abs() < 0.000001 {
            1.0
        } else {
            point_transform.scale.x / anchor_transform.scale.x
        };
        let scale_factor_y = if anchor_transform.scale.y.abs() < 0.000001 {
            1.0
        } else {
            point_transform.scale.y / anchor_transform.scale.y
        };
        let scale_x = base.scale.x * sample.scale / first.scale * scale_factor_x;
        let scale_y = base.scale.y * sample.scale / first.scale * scale_factor_y;
        let rotation_value =
            base.rotation + sample.rotation - first.rotation + point_transform.rotation
                - anchor_transform.rotation;
        let time = params.source_start_time + sample.frame / fps - params.target_start_time;
        for (property_slot, list) in properties.iter_mut() {
            let property: &'static str = *property_slot;
            let value = match property {
                "position.x" => position_x,
                "position.y" => position_y,
                "scale.x" => scale_x,
                "scale.y" => scale_y,
                "rotation" => rotation_value,
                _ => f64::NAN,
            };
            if !value.is_finite() {
                return Err(bad("Tracking produced an invalid transform"));
            }
            let number = serde_json::Number::from_f64(value)
                .ok_or_else(|| bad("Tracking produced an invalid transform"))?;
            list.push(Keyframe {
                id: format!("tracking-{}-{}-{}", data.track_id, property, index),
                time,
                property: property.to_string(),
                value: Value::Number(number),
                easing: "linear".to_string(),
                bezier_handles: None,
                roving: None,
                interpolation_in: None,
                interpolation_out: None,
                spatial_mode: None,
                spatial_in: None,
                spatial_out: None,
                extra: BTreeMap::new(),
            });
        }
    }

    // Web `generated` (`motion-tracking-edit.ts:196`): compaction
    // per property, properties flattened in controlled order.
    let generated: Vec<Keyframe> = properties
        .iter()
        .flat_map(|(_, list)| compact_linear_keys(list))
        .collect();

    let local_start = overlap_start - params.target_start_time;
    let local_end = overlap_end - params.target_start_time;
    let replaces = |key: &Keyframe| -> bool {
        controlled.iter().any(|property| *property == key.property.as_str())
            && key.time >= local_start
            && key.time <= local_end
    };
    let replaced: Vec<Keyframe> = base_keys
        .iter()
        .filter(|key| replaces(key))
        .cloned()
        .collect();
    let mut merged: Vec<Keyframe> = base_keys
        .iter()
        .filter(|key| !replaces(key))
        .cloned()
        .collect();
    merged.extend(generated.iter().cloned());

    let generated_ids: Vec<String> = generated.iter().map(|key| key.id.clone()).collect();
    let replaced_keys: Vec<Value> = replaced
        .iter()
        .map(|key| {
            serde_json::to_value(key).map_err(|error| {
                TrackingError::InvalidApplication(format!(
                    "replaced key serialization failed: {error}"
                ))
            })
        })
        .collect::<Result<Vec<Value>, TrackingError>>()?;
    let application = build_tracking_application(
        &data.clip_id,
        generated_ids,
        replaced_keys,
        params.options,
    )?;
    Ok(MotionTrackingMaterialization {
        generated_keyframes: generated,
        merged_keyframes: merged,
        application,
    })
}

/* ----------------------- planar homography core -----------------------
 * Port of `packages/core/src/video/planar-homography.ts`: row-major
 * 3x3 homographies stored as 9 numbers with h[8] normalised to 1
 * where possible, Hartley-normalised DLT (`estimateHomography`
 * 82-101), Gaussian elimination with partial pivoting (`solve`
 * 54-76), quad helpers (115-148) and deterministic mulberry32-seeded
 * RANSAC (`ransacHomography` 182-226, `seededRandom` 151-160).
 */

/// Four corners, clockwise from the top left: TL, TR, BR, BL
/// (web `Quad`, `planar-homography.ts:11`).
pub type Quad = [Point2; 4];

/// A point correspondence `from -> to` (web `PointPair`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointPair {
    pub from: Point2,
    pub to: Point2,
}

/// Row-major 3x3 homography, 9 numbers, h[8] normalised to 1 where
/// possible (web `Homography`, `planar-homography.ts:4-7`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Homography(pub [f64; 9]);

impl Homography {
    pub const IDENTITY: Self = Self([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);

    pub fn new(m: [f64; 9]) -> Self {
        normalised_homography(m)
    }

    pub fn apply(&self, point: Point2) -> Point2 {
        apply_homography(self, point)
    }

    pub fn invert(&self) -> Option<Self> {
        invert_homography(self)
    }

    pub fn multiply(&self, other: &Self) -> Self {
        multiply_homography(self, other)
    }
}

fn normalised_homography(r: [f64; 9]) -> Homography {
    let s = if r[8].abs() > 1e-12 { r[8] } else { 1.0 };
    let mut out = [0.0f64; 9];
    for (i, v) in r.iter().enumerate() {
        out[i] = v / s;
    }
    Homography(out)
}

/// Apply a homography to a point (web `applyHomography:15-19`; the
/// web denominator guard maps |w| < 1e-12 to +1e-12). Result may be
/// non-finite for points on the horizon line; callers check.
pub fn apply_homography(h: &Homography, p: Point2) -> Point2 {
    let (x, y) = (p.x as f64, p.y as f64);
    let w = h.0[6] * x + h.0[7] * y + h.0[8];
    let d = if w.abs() < 1e-12 { 1e-12 } else { w };
    Point2::new(
        ((h.0[0] * x + h.0[1] * y + h.0[2]) / d) as f32,
        ((h.0[3] * x + h.0[4] * y + h.0[5]) / d) as f32,
    )
}

/// Matrix product `a * b`, renormalised (web `multiplyHomography`).
pub fn multiply_homography(a: &Homography, b: &Homography) -> Homography {
    let mut r = [0.0f64; 9];
    for i in 0..3 {
        for j in 0..3 {
            for k in 0..3 {
                r[i * 3 + j] += a.0[i * 3 + k] * b.0[k * 3 + j];
            }
        }
    }
    normalised_homography(r)
}

/// Inverse homography (web `invertHomography:32-39`); `None` when the
/// determinant vanishes (`|det| < 1e-14`, web does not threshold
/// scale otherwise).
pub fn invert_homography(h: &Homography) -> Option<Homography> {
    let [a, b, c, d, e, f, g, i, j] = h.0;
    let big_a = e * j - f * i;
    let big_b = -(d * j - f * g);
    let big_c = d * i - e * g;
    let det = a * big_a + b * big_b + c * big_c;
    if !det.is_finite() || det.abs() < 1e-14 {
        return None;
    }
    let inv = 1.0 / det;
    Some(normalised_homography([
        big_a * inv,
        (c * i - b * j) * inv,
        (b * f - c * e) * inv,
        big_b * inv,
        (a * j - c * g) * inv,
        (c * d - a * f) * inv,
        big_c * inv,
        (b * g - a * i) * inv,
        (a * e - b * d) * inv,
    ]))
}

/// Hartley normalisation (web `similarity:42-51`): translate to the
/// centroid and scale so the mean distance is sqrt(2).
fn hartley_similarity(points: &[Point2]) -> ([f64; 9], Vec<(f64, f64)>) {
    let n = points.len() as f64;
    let (mut cx, mut cy) = (0.0f64, 0.0f64);
    for p in points {
        cx += p.x as f64 / n;
        cy += p.y as f64 / n;
    }
    let mut mean = 0.0f64;
    for p in points {
        mean += ((p.x as f64 - cx).powi(2) + (p.y as f64 - cy).powi(2)).sqrt() / n;
    }
    let s = if mean > 1e-12 { std::f64::consts::SQRT_2 / mean } else { 1.0 };
    (
        [s, 0.0, -s * cx, 0.0, s, -s * cy, 0.0, 0.0, 1.0],
        points.iter().map(|p| ((p.x as f64 - cx) * s, (p.y as f64 - cy) * s)).collect(),
    )
}

/// Solve an 8x8 system by Gaussian elimination with partial pivoting
/// (web `solve:54-76`); `None` when a pivot drops below 1e-12.
fn solve_8x8(mut matrix: [[f64; 8]; 8], mut rhs: [f64; 8]) -> Option<[f64; 8]> {
    let n = 8usize;
    for col in 0..n {
        let mut pivot = col;
        for row in (col + 1)..n {
            if matrix[row][col].abs() > matrix[pivot][col].abs() {
                pivot = row;
            }
        }
        if matrix[pivot][col].abs() < 1e-12 {
            return None;
        }
        matrix.swap(col, pivot);
        rhs.swap(col, pivot);
        for row in (col + 1)..n {
            let f = matrix[row][col] / matrix[col][col];
            if f == 0.0 {
                continue;
            }
            for k in col..n {
                matrix[row][k] -= f * matrix[col][k];
            }
            rhs[row] -= f * rhs[col];
        }
    }
    let mut x = [0.0f64; 8];
    for row in (0..n).rev() {
        let mut sum = rhs[row];
        for k in (row + 1)..n {
            sum -= matrix[row][k] * x[k];
        }
        x[row] = sum / matrix[row][row];
    }
    Some(x)
}

fn accumulate_dlt_row(ata: &mut [[f64; 8]; 8], atb: &mut [f64; 8], row: [f64; 8], b: f64) {
    for i in 0..8 {
        atb[i] += row[i] * b;
        for j in 0..8 {
            ata[i][j] += row[i] * row[j];
        }
    }
}

/// Least-squares homography mapping `from` to `to` (exact for four
/// points), web `estimateHomography:82-101`: Hartley-normalised DLT
/// fixing h22 = 1 and solving the 8x8 normal equations. `None` for
/// fewer than 4 pairs, non-finite input, or degenerate (collinear /
/// repeated) point sets where the normal equations are singular.
pub fn estimate_homography(pairs: &[PointPair]) -> Option<Homography> {
    if pairs.len() < 4 {
        return None;
    }
    if !pairs.iter().all(|p| p.from.is_finite() && p.to.is_finite()) {
        return None;
    }
    let from_pts: Vec<Point2> = pairs.iter().map(|p| p.from).collect();
    let to_pts: Vec<Point2> = pairs.iter().map(|p| p.to).collect();
    let (src_t, src_points) = hartley_similarity(&from_pts);
    let (dst_t, dst_points) = hartley_similarity(&to_pts);
    let mut ata = [[0.0f64; 8]; 8];
    let mut atb = [0.0f64; 8];
    for k in 0..pairs.len() {
        let (x, y) = src_points[k];
        let (u, v) = dst_points[k];
        accumulate_dlt_row(&mut ata, &mut atb, [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y], u);
        accumulate_dlt_row(&mut ata, &mut atb, [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y], v);
    }
    let sol = solve_8x8(ata, atb)?;
    if !sol.iter().all(|v| v.is_finite()) {
        return None;
    }
    let hn = Homography([sol[0], sol[1], sol[2], sol[3], sol[4], sol[5], sol[6], sol[7], 1.0]);
    let inverse = invert_homography(&Homography(dst_t))?;
    let h = multiply_homography(&multiply_homography(&inverse, &hn), &Homography(src_t));
    if h.0.iter().all(|v| v.is_finite()) {
        Some(h)
    } else {
        None
    }
}

/// Eight-number corner list to a quad (web `cornersToQuad:31-33`):
/// `x0 y0 (TL) x1 y1 (TR) x2 y2 (BR) x3 y3 (BL)`.
pub fn corners_to_quad(c: &[f64; 8]) -> Quad {
    [
        Point2::new(c[0] as f32, c[1] as f32),
        Point2::new(c[2] as f32, c[3] as f32),
        Point2::new(c[4] as f32, c[5] as f32),
        Point2::new(c[6] as f32, c[7] as f32),
    ]
}

/// Quad to its eight-number corner list (web `quadToCorners:34`).
pub fn quad_to_corners(q: &Quad) -> [f64; 8] {
    [
        q[0].x as f64, q[0].y as f64, q[1].x as f64, q[1].y as f64, q[2].x as f64, q[2].y as f64,
        q[3].x as f64, q[3].y as f64,
    ]
}

/// Signed shoelace area (web `quadArea:120-124`).
pub fn quad_area(quad: &Quad) -> f64 {
    let mut a = 0.0f64;
    for i in 0..4 {
        let (p, q) = (quad[i], quad[(i + 1) % 4]);
        a += p.x as f64 * q.y as f64 - q.x as f64 * p.y as f64;
    }
    a / 2.0
}

/// True for a non-degenerate convex quad with consistent winding
/// (web `isConvexQuad:127-137`; zero-cross tolerance 1e-9).
pub fn is_convex_quad(quad: &Quad) -> bool {
    let mut sign = 0.0f64;
    for i in 0..4 {
        let (a, b, c) = (quad[i], quad[(i + 1) % 4], quad[(i + 2) % 4]);
        let cross = (b.x - a.x) as f64 * (c.y - b.y) as f64 - (b.y - a.y) as f64 * (c.x - b.x) as f64;
        if !cross.is_finite() || cross.abs() < 1e-9 {
            return false;
        }
        let s = cross.signum();
        if sign == 0.0 {
            sign = s;
        } else if s != sign {
            return false;
        }
    }
    true
}

/// Point-in-quad test (web `pointInQuad:139-148`).
pub fn point_in_quad(quad: &Quad, p: Point2) -> bool {
    let mut sign = 0.0f64;
    for i in 0..4 {
        let (a, b) = (quad[i], quad[(i + 1) % 4]);
        let cross = (b.x - a.x) as f64 * (p.y - a.y) as f64 - (b.y - a.y) as f64 * (p.x - a.x) as f64;
        if !cross.is_finite() {
            return false;
        }
        let s = cross.signum();
        if s != 0.0 {
            if sign == 0.0 {
                sign = s;
            } else if s != sign {
                return false;
            }
        }
    }
    true
}

/// Push a quad through a homography (web `transformQuad:115-117`).
pub fn transform_quad(h: &Homography, quad: &Quad) -> Quad {
    [
        apply_homography(h, quad[0]),
        apply_homography(h, quad[1]),
        apply_homography(h, quad[2]),
        apply_homography(h, quad[3]),
    ]
}

/// Homography taking the unit square (0,0)(1,0)(1,1)(0,1) to `quad`
/// (web `squareToQuad:104-109`).
pub fn square_to_quad(quad: &Quad) -> Option<Homography> {
    estimate_homography(&[
        PointPair { from: Point2::new(0.0, 0.0), to: quad[0] },
        PointPair { from: Point2::new(1.0, 0.0), to: quad[1] },
        PointPair { from: Point2::new(1.0, 1.0), to: quad[2] },
        PointPair { from: Point2::new(0.0, 1.0), to: quad[3] },
    ])
}

/// Homography between two quads (web `homographyBetweenQuads:111-113`).
pub fn homography_between_quads(from: &Quad, to: &Quad) -> Option<Homography> {
    let pairs: Vec<PointPair> = from.iter().zip(to.iter()).map(|(&f, &t)| PointPair { from: f, to: t }).collect();
    estimate_homography(&pairs)
}

/// Deterministic mulberry32 PRNG (web `seededRandom:151-160`), so a
/// track is identical on every run and machine. Values in `0..1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeededRandom {
    state: u32,
}

impl SeededRandom {
    pub fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    pub fn next_f64(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x6d2b79f5);
        let mut t = self.state;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        let add = (t ^ (t >> 7)).wrapping_mul(t | 61);
        t ^= t.wrapping_add(add);
        ((t ^ (t >> 14)) as f64) / 4294967296.0
    }
}

/// Web-analog constructor for [`SeededRandom`] (`seededRandom(seed)`).
pub fn seeded_random(seed: u32) -> SeededRandom {
    SeededRandom::new(seed)
}

/// RANSAC tuning (web `RansacOptions:162-168` defaults: threshold 2,
/// 200 iterations, seed 1, minInliers 6).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RansacHomographyOptions {
    /// Reprojection error (px, `to` space) under which a pair is an inlier.
    pub threshold: f64,
    pub iterations: usize,
    pub seed: u32,
    pub min_inliers: usize,
}

impl Default for RansacHomographyOptions {
    fn default() -> Self {
        Self { threshold: 2.0, iterations: 200, seed: 1, min_inliers: 6 }
    }
}

/// RANSAC outcome (web `RansacResult:169`).
#[derive(Debug, Clone, PartialEq)]
pub struct RansacHomographyResult {
    pub homography: Homography,
    pub inliers: Vec<bool>,
    pub inlier_count: usize,
    /// RMS reprojection error over the final inliers, px.
    pub rms_error: f64,
}

/// Reject near-degenerate minimal samples (web `spread:172-179`):
/// pairwise distances and consecutive triples must not collapse.
fn ransac_sample_spread(sample: &[Point2]) -> bool {
    if sample.len() != 4 {
        return false;
    }
    for i in 0..4 {
        for j in (i + 1)..4 {
            if (sample[i].distance_to(sample[j]) as f64) < 1e-3 {
                return false;
            }
        }
    }
    for i in 0..4 {
        let (a, b, c) = (sample[i], sample[(i + 1) % 4], sample[(i + 2) % 4]);
        let cross = (b.x - a.x) as f64 * (c.y - a.y) as f64 - (b.y - a.y) as f64 * (c.x - a.x) as f64;
        if cross.abs() < 1e-3 {
            return false;
        }
    }
    true
}

fn homography_inlier_flags(h: &Homography, pairs: &[PointPair], threshold_sq: f64) -> (usize, Vec<bool>) {
    let mut flags = Vec::with_capacity(pairs.len());
    let mut count = 0usize;
    for p in pairs {
        let q = apply_homography(h, p.from);
        let dx = q.x as f64 - p.to.x as f64;
        let dy = q.y as f64 - p.to.y as f64;
        let ok = dx * dx + dy * dy <= threshold_sq;
        flags.push(ok);
        if ok {
            count += 1;
        }
    }
    (count, flags)
}

/// RANSAC over point pairs with a final least-squares refit on the
/// inliers (web `ransacHomography:182-226`), deterministic for a
/// given seed. Four pairs take the exact DLT; larger sets draw
/// seeded minimal 4-subsets (spreads-checked), keep the largest
/// consensus, and keep the refit only when it does not lose inliers.
/// Iterations are bounded (capped at 2000). `None` below 4 pairs,
/// when no sample is non-degenerate, or when the best consensus is
/// under `min(min_inliers, n)`.
pub fn ransac_homography(pairs: &[PointPair], options: &RansacHomographyOptions) -> Option<RansacHomographyResult> {
    let n = pairs.len();
    if n < 4 || !options.threshold.is_finite() || options.threshold < 0.0 {
        return None;
    }
    if !pairs.iter().all(|p| p.from.is_finite() && p.to.is_finite()) {
        return None;
    }
    let threshold_sq = options.threshold * options.threshold;
    let iterations = options.iterations.min(2000);
    let mut rand = seeded_random(options.seed);
    let mut best: Option<(Homography, usize, Vec<bool>)> = None;
    if n == 4 {
        let h = estimate_homography(pairs)?;
        let (count, flags) = homography_inlier_flags(&h, pairs, threshold_sq);
        best = Some((h, count, flags));
    } else {
        for _ in 0..iterations {
            let mut picks: Vec<usize> = Vec::with_capacity(4);
            while picks.len() < 4 {
                let idx = ((rand.next_f64() * n as f64).floor() as usize).min(n - 1);
                if !picks.contains(&idx) {
                    picks.push(idx);
                }
            }
            let sample: Vec<PointPair> = picks.iter().map(|&i| pairs[i]).collect();
            let from_pts: Vec<Point2> = sample.iter().map(|p| p.from).collect();
            let to_pts: Vec<Point2> = sample.iter().map(|p| p.to).collect();
            if !ransac_sample_spread(&from_pts) || !ransac_sample_spread(&to_pts) {
                continue;
            }
            let Some(h) = estimate_homography(&sample) else { continue };
            let (count, flags) = homography_inlier_flags(&h, pairs, threshold_sq);
            if best.as_ref().map(|b| count > b.1).unwrap_or(true) {
                best = Some((h, count, flags));
            }
            if best.as_ref().map(|b| b.1).unwrap_or(0) == n {
                break;
            }
        }
    }
    let (mut h, mut count, mut flags) = best?;
    if count < options.min_inliers.min(n) {
        return None;
    }
    let inlier_pairs: Vec<PointPair> = pairs.iter().zip(flags.iter()).filter(|(_, &ok)| ok).map(|(p, _)| *p).collect();
    if let Some(refit) = estimate_homography(&inlier_pairs) {
        let (refit_count, refit_flags) = homography_inlier_flags(&refit, pairs, threshold_sq);
        if refit_count >= count {
            h = refit;
            count = refit_count;
            flags = refit_flags;
        }
    }
    let mut sum = 0.0f64;
    for (i, p) in pairs.iter().enumerate() {
        if flags[i] {
            let q = apply_homography(&h, p.from);
            sum += (q.x as f64 - p.to.x as f64).powi(2) + (q.y as f64 - p.to.y as f64).powi(2);
        }
    }
    Some(RansacHomographyResult {
        rms_error: (sum / (count.max(1) as f64)).sqrt(),
        homography: h,
        inliers: flags,
        inlier_count: count,
    })
}

/* ------------------------- planar feature layer -------------------------
 * Shi-Tomasi detection (`detectFeatures`, `planar-track.ts:67-110`),
 * direct anchor-frame refinement (`refineToReference:171-208` with
 * `jacobianAt:210-213`) and the session runner
 * (`PlanarTrackSession:224-308`). Per-step point/corner propagation
 * reuses the slice-1 pyramidal LK (`track_points_pair_with_config`:
 * FB tolerance 1.2 px, mean-residual gate 24, NCC gate). Note the web
 * model is NOT "track the 4 corners": anchor features inside the
 * quad are tracked, RANSAC fits anchor->current, and the corners are
 * the anchor quad pushed through that homography. The tracked-corner
 * homography is kept only as a fallback below.
 */

/// Minimum anchor features for a fit (web `MIN_POINTS`, planar-track.ts:219).
pub const PLANAR_MIN_POINTS: usize = 8;
/// Replenishment target (web `TARGET_POINTS:218`).
pub const PLANAR_TARGET_POINTS: usize = 100;
/// Initial detection cap (web `detectFeatures` default maxPoints 160).
pub const PLANAR_MAX_DETECT_POINTS: usize = 160;
/// First-pass RANSAC threshold in px (web `RANSAC_THRESHOLD:222`).
pub const PLANAR_RANSAC_THRESHOLD: f64 = 1.6;
/// Anchor-refit RANSAC threshold in px (web refit call: threshold 1).
pub const PLANAR_REFIT_THRESHOLD: f64 = 1.0;
/// First-pass RANSAC iterations (web: 150).
pub const PLANAR_RANSAC_ITERATIONS: usize = 150;
/// Anchor-refit RANSAC iterations (web: 120).
pub const PLANAR_REFIT_ITERATIONS: usize = 120;
/// Mean-absolute-residual gates (web `MAX_ERR = 24`, planar-track.ts:221);
/// the slice-1 TrackConfig default carries the same value.
pub const PLANAR_MAX_ERR: f32 = 24.0;

/// Shi-Tomasi features inside `quad`, at most one per grid cell so
/// they spread over the surface (web `detectFeatures:67-110`):
/// structure-tensor minimum eigenvalue over a 5x5 window, local-max
/// 3x3 peaks above `quality` of the peak score, `pointInQuad` and
/// avoid-radius filtering, best-per-cell, sorted by score desc then
/// y then x. Deterministic. Integer pixel positions.
pub fn detect_planar_features(
    gray: &GrayFrame,
    quad: &Quad,
    max_points: usize,
    quality: f64,
    avoid: &[Point2],
    avoid_radius: f32,
) -> Vec<Point2> {
    if max_points == 0 || gray.width == 0 || gray.height == 0 || !quality.is_finite() || quality < 0.0 {
        return Vec::new();
    }
    if !quad.iter().all(|p| p.is_finite()) {
        return Vec::new();
    }
    let margin = 9i64;
    let min_x = quad.iter().map(|p| p.x.floor() as i64).min().unwrap_or(0);
    let max_x = quad.iter().map(|p| p.x.ceil() as i64).max().unwrap_or(0);
    let min_y = quad.iter().map(|p| p.y.floor() as i64).min().unwrap_or(0);
    let max_y = quad.iter().map(|p| p.y.ceil() as i64).max().unwrap_or(0);
    let x0 = margin.max(min_x);
    let x1 = (gray.width as i64 - margin - 1).min(max_x);
    let y0 = margin.max(min_y);
    let y1 = (gray.height as i64 - margin - 1).min(max_y);
    if x1 - x0 < 8 || y1 - y0 < 8 {
        return Vec::new();
    }
    let bw = (x1 - x0 + 1) as usize;
    let bh = (y1 - y0 + 1) as usize;
    let Some(len) = bw.checked_mul(bh) else { return Vec::new() };
    let w = gray.width as usize;
    if gray.data.len() != w * gray.height as usize {
        return Vec::new();
    }
    let mut gx_img = vec![0.0f32; len];
    let mut gy_img = vec![0.0f32; len];
    for yy in 0..bh {
        for xx in 0..bw {
            let (px, py) = ((x0 + xx as i64) as usize, (y0 + yy as i64) as usize);
            let i = py * w + px;
            gx_img[yy * bw + xx] = (gray.data[i + 1] - gray.data[i - 1]) * 0.5;
            gy_img[yy * bw + xx] = (gray.data[i + w] - gray.data[i - w]) * 0.5;
        }
    }
    let r = 2usize;
    let mut score = vec![0.0f32; len];
    let mut top = 0.0f32;
    for yy in r..bh.saturating_sub(r) {
        for xx in r..bw.saturating_sub(r) {
            let (mut a, mut b, mut c) = (0.0f32, 0.0f32, 0.0f32);
            for dy in -2i32..=2 {
                for dx in -2i32..=2 {
                    let j = ((yy as i32 + dy) as usize) * bw + (xx as i32 + dx) as usize;
                    a += gx_img[j] * gx_img[j];
                    b += gx_img[j] * gy_img[j];
                    c += gy_img[j] * gy_img[j];
                }
            }
            let tr = a + c;
            let det = a * c - b * b;
            let min_eig = tr / 2.0 - (tr * tr / 4.0 - det).max(0.0).sqrt();
            score[yy * bw + xx] = min_eig;
            if min_eig > top {
                top = min_eig;
            }
        }
    }
    if top <= 0.0 {
        return Vec::new();
    }
    let cell_f = ((bw * bh) as f64 / max_points as f64).sqrt().round();
    let cell: i64 = if cell_f < 8.0 { 8 } else { cell_f as i64 }.max(1);
    let mut best: BTreeMap<(i64, i64), (f32, Point2)> = BTreeMap::new();
    for yy in r..bh.saturating_sub(r) {
        for xx in r..bw.saturating_sub(r) {
            let s = score[yy * bw + xx];
            if (s as f64) < top as f64 * quality {
                continue;
            }
            let mut peak = true;
            'peak: for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    if (dx == 0 && dy == 0) {
                        continue;
                    }
                    if score[((yy as i32 + dy) as usize) * bw + (xx as i32 + dx) as usize] > s {
                        peak = false;
                        break 'peak;
                    }
                }
            }
            if !peak {
                continue;
            }
            let p = Point2::new((x0 + xx as i64) as f32, (y0 + yy as i64) as f32);
            if !point_in_quad(quad, p) {
                continue;
            }
            if avoid.iter().any(|a| a.distance_to(p) < avoid_radius) {
                continue;
            }
            let key = ((yy as i64) / cell, (xx as i64) / cell);
            match best.get(&key) {
                Some(&(held, _)) if held >= s => {}
                _ => {
                    best.insert(key, (s, p));
                }
            }
        }
    }
    let mut ranked: Vec<(f32, Point2)> = best.into_values().collect();
    ranked.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.y.partial_cmp(&b.1.y).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| a.1.x.partial_cmp(&b.1.x).unwrap_or(std::cmp::Ordering::Equal))
    });
    ranked.truncate(max_points);
    ranked.into_iter().map(|(_, p)| p).collect()
}

/// Regular `columns x rows` sampling of a quad by bilinear
/// interpolation, inset 5% on each axis (keeps samples off the exact
/// border). Native fallback seed set when Shi-Tomasi detection finds
/// too few features; the web session itself has no grid stage.
pub fn planar_quad_grid_points(quad: &Quad, columns: usize, rows: usize) -> Vec<Point2> {
    if columns == 0 || rows == 0 || !quad.iter().all(|p| p.is_finite()) {
        return Vec::new();
    }
    let frac = |i: usize, n: usize| -> f32 {
        if n == 1 {
            0.5
        } else {
            0.05 + 0.9 * i as f32 / (n - 1) as f32
        }
    };
    let mut out = Vec::with_capacity(columns.saturating_mul(rows));
    for iy in 0..rows {
        let fy = frac(iy, rows);
        for ix in 0..columns {
            let fx = frac(ix, columns);
            let top_x = quad[0].x + (quad[1].x - quad[0].x) * fx;
            let top_y = quad[0].y + (quad[1].y - quad[0].y) * fx;
            let bot_x = quad[3].x + (quad[2].x - quad[3].x) * fx;
            let bot_y = quad[3].y + (quad[2].y - quad[3].y) * fx;
            out.push(Point2::new(top_x + (bot_x - top_x) * fy, top_y + (bot_y - top_y) * fy));
        }
    }
    out
}

/// Local Jacobian `[dhx/dx, dhx/dy, dhy/dx, dhy/dy]` of a homography
/// at a point (web `jacobianAt:210-213`).
pub fn homography_jacobian_at(h: &Homography, a: Point2) -> [f64; 4] {
    let (x, y) = (a.x as f64, a.y as f64);
    let w = h.0[6] * x + h.0[7] * y + h.0[8];
    let mx = (h.0[0] * x + h.0[1] * y + h.0[2]) / w;
    let my = (h.0[3] * x + h.0[4] * y + h.0[5]) / w;
    [
        (h.0[0] - mx * h.0[6]) / w,
        (h.0[1] - mx * h.0[7]) / w,
        (h.0[3] - my * h.0[6]) / w,
        (h.0[4] - my * h.0[7]) / w,
    ]
}

/// Align the anchor-frame patch around `anchor` directly to the
/// current frame starting at `guess` (web `refineToReference:171-208`):
/// 17x17 patch warped by the homography Jacobian, both patches
/// mean-subtracted, 12 Gauss-Newton iterations on the current-frame
/// gradients, rejection when the patch leaves the image, is flat
/// (`det < 1e-3 * len`) or drifts > 6 px from the guess. `error` is
/// the mean absolute residual of the last evaluated iteration.
pub fn refine_to_reference(
    reference: &GrayFrame,
    current: &GrayFrame,
    anchor: Point2,
    guess: Point2,
    jacobian: [f64; 4],
) -> Option<LucasKanadeResult> {
    const REF_HALF: f64 = 8.0;
    if !anchor.is_finite() || !guess.is_finite() || !jacobian.iter().all(|v| v.is_finite()) {
        return None;
    }
    if reference.width == 0 || current.width == 0 {
        return None;
    }
    let m = REF_HALF as f32 + 2.0;
    if anchor.x < m
        || anchor.y < m
        || anchor.x > reference.width as f32 - m - 1.0
        || anchor.y > reference.height as f32 - m - 1.0
    {
        return None;
    }
    let side = 17usize;
    let len = side * side;
    let mut tpl = vec![0.0f64; len];
    let mut tm = 0.0f64;
    let mut k = 0usize;
    for wy in -8i32..=8 {
        for wx in -8i32..=8 {
            let v = bilinear_sample(reference, anchor.x + wx as f32, anchor.y + wy as f32).unwrap_or(0.0);
            tpl[k] = v as f64;
            tm += tpl[k];
            k += 1;
        }
    }
    tm /= len as f64;
    let (j0, j1, j2, j3) = (jacobian[0], jacobian[1], jacobian[2], jacobian[3]);
    let reach_of = |px: f64, py: f64| -> bool {
        let reach = (REF_HALF + 1.0) * (j0.abs() + j1.abs() + j2.abs() + j3.abs()) + 3.0;
        px >= reach
            && py >= reach
            && px <= current.width as f64 - reach - 1.0
            && py <= current.height as f64 - reach - 1.0
    };
    let (mut px, mut py) = (guess.x as f64, guess.y as f64);
    let mut err = 0.0f64;
    let mut cv = vec![0.0f64; len];
    let mut gxs = vec![0.0f64; len];
    let mut gys = vec![0.0f64; len];
    for _ in 0..12 {
        if !reach_of(px, py) {
            return None;
        }
        let mut cm = 0.0f64;
        let mut k = 0usize;
        for wy in -8i32..=8 {
            for wx in -8i32..=8 {
                let sx = px + j0 * wx as f64 + j1 * wy as f64;
                let sy = py + j2 * wx as f64 + j3 * wy as f64;
                let at = |dx: f64, dy: f64| {
                    bilinear_sample(current, (sx + dx) as f32, (sy + dy) as f32).unwrap_or(0.0) as f64
                };
                cv[k] = at(0.0, 0.0);
                cm += cv[k];
                gxs[k] = (at(1.0, 0.0) - at(-1.0, 0.0)) * 0.5;
                gys[k] = (at(0.0, 1.0) - at(0.0, -1.0)) * 0.5;
                k += 1;
            }
        }
        cm /= len as f64;
        let (mut sxx, mut sxy, mut syy, mut bx, mut by, mut e) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for k in 0..len {
            let diff = (tpl[k] - tm) - (cv[k] - cm);
            sxx += gxs[k] * gxs[k];
            sxy += gxs[k] * gys[k];
            syy += gys[k] * gys[k];
            bx += diff * gxs[k];
            by += diff * gys[k];
            e += diff.abs();
        }
        err = e / len as f64;
        let det = sxx * syy - sxy * sxy;
        if det < 1e-3 * len as f64 {
            return None;
        }
        let ux = (syy * bx - sxy * by) / det;
        let uy = (sxx * by - sxy * bx) / det;
        px += ux;
        py += uy;
        if (px - guess.x as f64).hypot(py - guess.y as f64) > 6.0 {
            return None;
        }
        if ux * ux + uy * uy < 1e-5 {
            break;
        }
    }
    if px.is_finite() && py.is_finite() {
        Some(LucasKanadeResult { pos: Point2::new(px as f32, py as f32), error: err as f32 })
    } else {
        None
    }
}

/// Per-frame state strings (web `PlanarStatus`, planar-track.ts:15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanarStatus {
    Tracked,
    Predicted,
}

impl PlanarStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tracked => "tracked",
            Self::Predicted => "predicted",
        }
    }
}

/// Configuration for the planar runner, with the web session defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlanarTrackingConfig {
    /// Slice-1 pyramidal LK tuning (FB 1.2 px, err gate 24, NCC 0.65).
    pub track: TrackConfig,
    /// Confidence below which a step counts lost (web default 0.5).
    pub confidence_threshold: f64,
    /// RANSAC seed base; each step uses `seed + frames_emitted`
    /// (web `seed: this.seed + this.frames`, seed default 1).
    pub seed: u32,
    /// Clip-local frame index of the anchor (first) frame.
    pub start_frame: u32,
    /// Initial Shi-Tomasi cap (web 160).
    pub max_detect_points: usize,
    /// Replenishment target (web 100).
    pub target_points: usize,
    /// Minimum features for a fit (web 8).
    pub min_points: usize,
    /// Shi-Tomasi quality fraction (web 0.02).
    pub detect_quality: f64,
}

impl Default for PlanarTrackingConfig {
    fn default() -> Self {
        Self {
            track: TrackConfig::default(),
            confidence_threshold: 0.5,
            seed: 1,
            start_frame: 0,
            max_detect_points: PLANAR_MAX_DETECT_POINTS,
            target_points: PLANAR_TARGET_POINTS,
            min_points: PLANAR_MIN_POINTS,
            detect_quality: 0.02,
        }
    }
}

/// One per-frame planar sample (web `PlanarStep` plus the winning
/// homography for inspection).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlanarFrameSample {
    pub frame: u32,
    /// Corners in analysis pixels, TL TR BR BL.
    pub corners: Quad,
    pub confidence: f64,
    pub inliers: usize,
    pub status: PlanarStatus,
    /// Web lost semantics: a held predicted frame (confidence 0), or
    /// a tracked frame whose confidence fell below the threshold.
    pub lost: bool,
    /// Winning anchor->current homography; on a held frame, the last
    /// accepted homography.
    pub homography: Option<Homography>,
    /// True when the direct anchor-frame refit replaced the fit.
    pub anchor_refit: bool,
}

/// Output of a planar run.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanarTrackingResult {
    pub samples: Vec<PlanarFrameSample>,
    pub anchor_corners: Quad,
    /// Anchor-frame feature positions the run was seeded with.
    pub anchor_points: Vec<Point2>,
    pub start_frame: u32,
}

impl PlanarTrackingResult {
    pub fn lost_frames(&self) -> Vec<u32> {
        self.samples.iter().filter(|s| s.lost).map(|s| s.frame).collect()
    }
}

#[derive(Debug, Clone, Copy)]
struct PlanarTrackPoint {
    anchor: Point2,
    current: Point2,
}

fn planar_quad_acceptable(candidate: &Quad, last: &Quad) -> bool {
    if !is_convex_quad(candidate) {
        return false;
    }
    let prev_area = quad_area(last).abs();
    let area = quad_area(candidate).abs();
    // Web: reject outside [prevArea * 0.5, prevArea * 2] (planar-track.ts:275).
    area >= prev_area * 0.5 && area <= prev_area * 2.0
}

fn run_planar_core<F>(
    mut next: F,
    anchor_corners: &Quad,
    config: &PlanarTrackingConfig,
) -> Result<PlanarTrackingResult, TrackingError>
where
    F: FnMut() -> Option<Result<GrayFrame, TrackingError>>,
{
    let bad_point = |m: &str| TrackingError::InvalidPoint(m.to_string());
    if !(config.confidence_threshold.is_finite() && (0.0..=1.0).contains(&config.confidence_threshold)) {
        return Err(bad_point("planar confidence threshold must be within 0..=1"));
    }
    if config.min_points < 4 || config.target_points < config.min_points || config.max_detect_points == 0 {
        return Err(bad_point("planar point counts are invalid"));
    }
    if !anchor_corners.iter().all(|p| p.is_finite()) {
        return Err(bad_point("planar anchor corners must be finite"));
    }
    // Web anchor-frame refusals (planar-track.ts:253): convex quad of
    // at least 400 px^2 at analysis scale.
    if !is_convex_quad(anchor_corners) || quad_area(anchor_corners).abs() < 400.0 {
        return Err(bad_point("Place the four corners around a visible surface"));
    }

    let first = next().ok_or_else(|| TrackingError::NoFrames)??;
    first.validate()?;

    let mut initial_points = detect_planar_features(
        &first,
        anchor_corners,
        config.max_detect_points,
        config.detect_quality,
        &[],
        6.0,
    );
    if initial_points.len() < config.min_points {
        // Native grid fallback (web has none): textured quad samples.
        for p in planar_quad_grid_points(anchor_corners, 10, 10) {
            if initial_points.len() >= config.target_points {
                break;
            }
            let textured = patch_variance(&first, p, 3).map(|v| v >= 16.0).unwrap_or(false);
            if textured && !initial_points.iter().any(|q| q.distance_to(p) < 3.0) {
                initial_points.push(p);
            }
        }
    }
    if initial_points.len() < config.min_points {
        return Err(TrackingError::UntexturedRegion);
    }

    let anchor_points = initial_points.clone();
    let mut tracks: Vec<PlanarTrackPoint> =
        initial_points.iter().map(|&p| PlanarTrackPoint { anchor: p, current: p }).collect();
    let mut corner_positions: Vec<Point2> = anchor_corners.to_vec();
    let mut last_quad = *anchor_corners;
    let mut last_homography = Homography::IDENTITY;
    let reference = first.clone();
    let mut prev_good = first;
    let mut samples: Vec<PlanarFrameSample> = vec![PlanarFrameSample {
        frame: config.start_frame,
        corners: *anchor_corners,
        confidence: 1.0,
        inliers: initial_points.len(),
        status: PlanarStatus::Tracked,
        lost: 1.0 < config.confidence_threshold,
        homography: Some(Homography::IDENTITY),
        anchor_refit: false,
    }];

    while let Some(frame) = next() {
        let frame = frame?;
        frame.validate()?;
        if frame.width != prev_good.width || frame.height != prev_good.height {
            return Err(TrackingError::DimensionMismatch {
                expected: (prev_good.width, prev_good.height),
                got: (frame.width, frame.height),
            });
        }
        let frame_index = config.start_frame.saturating_add(samples.len() as u32);
        // Web RANSAC seed: `this.seed + this.frames`, frames = emitted count.
        let step_seed = config.seed.wrapping_add(samples.len() as u32);

        // Tracked-corner subset -> initial H (fallback candidate).
        // Corner positions are re-derived from the accepted quad each
        // frame, never chained corner-to-corner indefinitely.
        let corner_results = track_points_pair_with_config(&prev_good, &frame, &corner_positions, &config.track);
        let corner_candidate = if corner_results.iter().all(|r| r.is_tracked()) {
            let pairs: Vec<PointPair> = anchor_corners
                .iter()
                .zip(corner_results.iter())
                .map(|(&a, r)| PointPair { from: a, to: r.pos })
                .collect();
            estimate_homography(&pairs).and_then(|h| {
                let q = transform_quad(&h, anchor_corners);
                if planar_quad_acceptable(&q, &last_quad) {
                    let mean_q = corner_results.iter().map(|r| r.quality as f64).sum::<f64>() / 4.0;
                    Some((h, q, mean_q))
                } else {
                    None
                }
            })
        } else {
            None
        };

        // Sequential LK over the anchor features (prev good -> cur).
        let current_positions: Vec<Point2> = tracks.iter().map(|t| t.current).collect();
        let step_source = tracks.clone();
        let results = track_points_pair_with_config(&prev_good, &frame, &current_positions, &config.track);
        let mut next_tracks: Vec<PlanarTrackPoint> = Vec::new();
        for (t, r) in step_source.iter().zip(results.iter()) {
            if r.is_tracked() {
                next_tracks.push(PlanarTrackPoint { anchor: t.anchor, current: r.pos });
            }
        }

        let fit = if next_tracks.len() >= config.min_points {
            let pairs: Vec<PointPair> =
                next_tracks.iter().map(|t| PointPair { from: t.anchor, to: t.current }).collect();
            ransac_homography(
                &pairs,
                &RansacHomographyOptions {
                    threshold: PLANAR_RANSAC_THRESHOLD,
                    iterations: PLANAR_RANSAC_ITERATIONS,
                    seed: step_seed,
                    min_inliers: config.min_points,
                },
            )
        } else {
            None
        };

        let mut accepted = false;
        let mut corner_fallback = false;
        let mut corner_mean_quality = 0.0f64;
        let mut kept: Vec<PlanarTrackPoint> = Vec::new();
        let mut model_h = last_homography;
        let mut model_inliers = 0usize;
        let mut model_rms = 0.0f64;
        let mut ratio_numerator = fit.as_ref().map(|f| f.inlier_count).unwrap_or(0);
        let mut quad = last_quad;
        if let Some(f) = &fit {
            let q0 = transform_quad(&f.homography, anchor_corners);
            if planar_quad_acceptable(&q0, &last_quad) {
                accepted = true;
                model_h = f.homography;
                model_inliers = f.inlier_count;
                model_rms = f.rms_error;
                quad = q0;
                kept = next_tracks
                    .iter()
                    .zip(f.inliers.iter())
                    .filter(|(_, &ok)| ok)
                    .map(|(t, _)| *t)
                    .collect();
            }
        }
        if !accepted {
            if let Some((h, q, mean_q)) = corner_candidate {
                accepted = true;
                corner_fallback = true;
                corner_mean_quality = mean_q;
                model_h = h;
                model_inliers = next_tracks.len();
                ratio_numerator = next_tracks.len();
                quad = q;
                kept = next_tracks.clone();
            }
        }
        if !accepted {
            // Surface not found: hold the last good corners/frame/
            // points so the next frame can re-acquire (web :275-278).
            samples.push(PlanarFrameSample {
                frame: frame_index,
                corners: last_quad,
                confidence: 0.0,
                inliers: fit.as_ref().map(|f| f.inlier_count).unwrap_or(0),
                status: PlanarStatus::Predicted,
                lost: true,
                homography: Some(last_homography),
                anchor_refit: false,
            });
            continue;
        }

        // Anchor refit (web :281-294): re-match surviving inliers
        // directly against the ANCHOR frame, refit at threshold 1.0.
        let mut anchor_refit = false;
        if kept.len() >= config.min_points {
            let kept_before = kept.len();
            let mut direct: Vec<PlanarTrackPoint> = Vec::new();
            for t in &kept {
                let guess = apply_homography(&model_h, t.anchor);
                let jac = homography_jacobian_at(&model_h, t.anchor);
                if let Some(got) = refine_to_reference(&reference, &frame, t.anchor, guess, jac) {
                    if got.error < PLANAR_MAX_ERR {
                        direct.push(PlanarTrackPoint { anchor: t.anchor, current: got.pos });
                    }
                }
            }
            if direct.len() >= config.min_points {
                let pairs: Vec<PointPair> =
                    direct.iter().map(|t| PointPair { from: t.anchor, to: t.current }).collect();
                let refit = ransac_homography(
                    &pairs,
                    &RansacHomographyOptions {
                        threshold: PLANAR_REFIT_THRESHOLD,
                        iterations: PLANAR_REFIT_ITERATIONS,
                        seed: step_seed,
                        min_inliers: config.min_points,
                    },
                );
                if let Some(r) = refit {
                    let refit_quad = transform_quad(&r.homography, anchor_corners);
                    let needed = config.min_points.min((kept_before as f64 * 0.5).round() as usize);
                    if is_convex_quad(&refit_quad) && r.inlier_count >= needed {
                        model_h = r.homography;
                        model_inliers = r.inlier_count;
                        model_rms = r.rms_error;
                        quad = refit_quad;
                        kept = direct
                            .iter()
                            .zip(r.inliers.iter())
                            .filter(|(_, &ok)| ok)
                            .map(|(t, _)| *t)
                            .collect();
                        anchor_refit = true;
                    }
                }
            }
        }

        // Web confidence (:295-297); the corner fallback has no RANSAC
        // consensus, so it reports its mean corner NCC quality.
        let confidence = if corner_fallback && !anchor_refit {
            corner_mean_quality.clamp(0.0, 1.0)
        } else {
            let ratio = if next_tracks.is_empty() {
                0.0
            } else {
                (ratio_numerator as f64 / next_tracks.len() as f64).min(1.0)
            };
            let support = (model_inliers as f64 / 15.0).min(1.0);
            let rms_penalty = (model_rms / PLANAR_RANSAC_THRESHOLD * 0.25).min(0.5);
            (ratio * support * (1.0 - rms_penalty)).clamp(0.0, 1.0)
        };

        // Replenish thinned features (web :299-305): fresh detections
        // in the current quad, anchored through the inverse model.
        if (kept.len() as f64) < config.target_points as f64 * 0.6 {
            if let Some(inverse) = invert_homography(&model_h) {
                let avoid: Vec<Point2> = kept.iter().map(|t| t.current).collect();
                let room = config.target_points.saturating_sub(kept.len());
                if room > 0 {
                    let fresh = detect_planar_features(
                        &frame,
                        &quad,
                        room,
                        config.detect_quality,
                        &avoid,
                        6.0,
                    );
                    for p in fresh {
                        kept.push(PlanarTrackPoint { anchor: apply_homography(&inverse, p), current: p });
                    }
                }
            }
        }

        last_quad = quad;
        last_homography = model_h;
        corner_positions = quad.to_vec();
        tracks = kept;
        prev_good = frame;
        samples.push(PlanarFrameSample {
            frame: frame_index,
            corners: quad,
            confidence,
            inliers: model_inliers,
            status: PlanarStatus::Tracked,
            lost: confidence < config.confidence_threshold,
            homography: Some(model_h),
            anchor_refit,
        });
    }

    Ok(PlanarTrackingResult {
        samples,
        anchor_corners: *anchor_corners,
        anchor_points,
        start_frame: config.start_frame,
    })
}

/// Run the planar tracker over an iterator of decoded grayscale
/// frames. The first frame is the anchor frame (where
/// `anchor_corners` are defined). Refusals mirror the web session:
/// invalid/non-convex/<400px^2 anchor quad, untextured surface
/// (< `min_points` features), no frames, invalid frames, mid-stream
/// dimension changes. A vanished surface is a held predicted sample
/// (confidence 0), not an error.
pub fn run_planar_tracking<I>(
    frames: I,
    anchor_corners: &Quad,
    config: &PlanarTrackingConfig,
) -> Result<PlanarTrackingResult, TrackingError>
where
    I: Iterator<Item = GrayFrame>,
{
    run_planar_tracking_from_source(GrayFrameSourceAdapter::new(frames), anchor_corners, config)
}

/// [`run_planar_tracking`] over a [`GrayFrameSource`].
pub fn run_planar_tracking_from_source<S: GrayFrameSource>(
    mut source: S,
    anchor_corners: &Quad,
    config: &PlanarTrackingConfig,
) -> Result<PlanarTrackingResult, TrackingError> {
    run_planar_core(|| source.next_frame(), anchor_corners, config)
}

/// Web default planar track id (`planar-track.ts:379`):
/// `planar-{clipId}-{anchorFrame}-f` (or `-b` backward).
pub fn planar_track_id(clip_id: &str, anchor_frame: u32, backward: bool) -> String {
    format!("planar-{clip_id}-{anchor_frame}-{}", if backward { "b" } else { "f" })
}

/* --------------------- planar storage (web shapes) ---------------------
 * `PlanarTrackData` (`planar-track.ts:313-328`) inside the
 * `{version: 1, signature, data}` envelope stored on the source clip
 * under `workspacePlanarTrackAnalysis` (`planar-track-edit.ts:10-20`;
 * its `validAnalysis` is the validation mirrored below). The
 * signature is the same web source signature slice 1 already builds
 * ([`tracking_source_signature`]). No homography matrices are stored:
 * per-frame corners are the canonical samples.
 */

/// Clip metadata key carrying the planar analysis
/// (`workspacePlanarTrackAnalysis`, `planar-track-edit.ts:10`).
pub const PLANAR_TRACKING_ANALYSIS_KEY: &str = "workspacePlanarTrackAnalysis";
/// Clip metadata key carrying a planar application on a target clip
/// (`workspacePlanarTrackApplication`, `planar-track-apply.ts:18`).
pub const PLANAR_TRACKING_APPLICATION_KEY: &str = "workspacePlanarTrackApplication";

/// Web planar keyframe (`planar-track.ts:313`): `{frame, corners}`
/// with 8 finite source-pixel numbers (TL TR BR BL).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanarTrackKeyframe {
    pub frame: i64,
    pub corners: Vec<f64>,
}

/// Web planar stats (`planar-track.ts:327`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanarTrackStats {
    pub frames: u64,
    pub elapsed_ms: f64,
    pub frames_per_second: f64,
}

/// Web `PlanarTrackData` (`planar-track.ts:314-328`), field order as
/// the interface. `stats` omitted when absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanarTrackData {
    pub version: u32,
    pub track_id: String,
    pub clip_id: String,
    pub frame_rate: f64,
    pub anchor_frame: i64,
    pub anchor_corners: Vec<f64>,
    pub keyframes: Vec<PlanarTrackKeyframe>,
    pub confidence: Vec<f64>,
    pub lost_frames: Vec<i64>,
    pub manual_frames: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<PlanarTrackStats>,
}

/// Stored planar analysis envelope (`planar-track-edit.ts:11`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanarTrackAnalysis {
    pub version: u32,
    pub signature: String,
    pub data: PlanarTrackData,
}

/// Mirror of web planar `validAnalysis` (`planar-track-edit.ts:13-20`):
/// version 1 envelope and data, clip match, positive frame rate,
/// 8-number finite anchor corners, strictly increasing non-negative
/// integer keyframe frames with 8 finite corners each. Adds the
/// builder invariant that `confidence` parallels `keyframes`.
pub fn validate_planar_track_data(data: &PlanarTrackData) -> Result<(), TrackingError> {
    let bad = |m: &str| TrackingError::InvalidAnalysis(m.to_string());
    if data.version != 1 {
        return Err(bad("planar data version must be 1"));
    }
    if data.track_id.is_empty() || data.clip_id.is_empty() {
        return Err(bad("planar trackId/clipId must not be empty"));
    }
    if !(data.frame_rate.is_finite() && data.frame_rate > 0.0) {
        return Err(bad("planar frameRate must be positive"));
    }
    if data.anchor_frame < 0 {
        return Err(bad("planar anchorFrame must be >= 0"));
    }
    if data.anchor_corners.len() != 8 || !data.anchor_corners.iter().all(|v| v.is_finite()) {
        return Err(bad("planar anchorCorners must be 8 finite numbers"));
    }
    if data.keyframes.is_empty() {
        return Err(bad("planar keyframes must not be empty"));
    }
    if data.confidence.len() != data.keyframes.len() {
        return Err(bad("planar confidence must parallel keyframes"));
    }
    if !data.confidence.iter().all(|c| c.is_finite()) {
        return Err(bad("planar confidence values must be finite"));
    }
    if data.lost_frames.iter().any(|f| *f < 0) || data.manual_frames.iter().any(|f| *f < 0) {
        return Err(bad("planar lost/manual frames must be >= 0"));
    }
    for (i, key) in data.keyframes.iter().enumerate() {
        if key.frame < 0 {
            return Err(bad("planar keyframe frames must be >= 0"));
        }
        if i > 0 && key.frame <= data.keyframes[i - 1].frame {
            return Err(bad("planar keyframe frames must strictly increase"));
        }
        if key.corners.len() != 8 || !key.corners.iter().all(|c| c.is_finite()) {
            return Err(bad("planar keyframe corners must be 8 finite numbers"));
        }
    }
    if let Some(st) = &data.stats {
        if !(st.elapsed_ms.is_finite() && st.frames_per_second.is_finite()) {
            return Err(bad("planar stats values must be finite"));
        }
    }
    Ok(())
}

/// [`validate_planar_track_data`] plus the envelope version, as in web
/// `validAnalysis` (minus the signature equality check, which needs
/// the caller's current source parts).
pub fn validate_planar_track_analysis(analysis: &PlanarTrackAnalysis) -> Result<(), TrackingError> {
    if analysis.version != 1 {
        return Err(TrackingError::InvalidAnalysis("planar analysis version must be 1".into()));
    }
    validate_planar_track_data(&analysis.data)
}

/// True when the analysis is valid, names `clip_id`, and its signature
/// equals the expected web signature (web `readPlanarTrackAnalysis`
/// freshness check, `planar-track-edit.ts:31`).
pub fn validate_planar_track_analysis_signature(
    analysis: &PlanarTrackAnalysis,
    clip_id: &str,
    expected_signature: &str,
) -> bool {
    analysis.data.clip_id == clip_id
        && analysis.signature == expected_signature
        && validate_planar_track_analysis(analysis).is_ok()
}

/// Build a stored [`PlanarTrackAnalysis`] from runner samples.
/// Sample corners are analysis pixels scaled to source pixels by
/// `analysis_scale_x/y` (web divides the analysis scale back out in
/// `PlanarTrackSession::step` emit); lost samples become
/// `lostFrames`, confidences clamp to `0..=1`, `manualFrames` starts
/// empty.
#[allow(clippy::too_many_arguments)]
pub fn build_planar_track_analysis(
    track_id: &str,
    clip_id: &str,
    signature: &str,
    frame_rate: f64,
    anchor_frame: u32,
    anchor_corners: &Quad,
    samples: &[PlanarFrameSample],
    analysis_scale_x: f64,
    analysis_scale_y: f64,
    stats: Option<PlanarTrackStats>,
) -> Result<PlanarTrackAnalysis, TrackingError> {
    let bad = |m: &str| TrackingError::InvalidAnalysis(m.to_string());
    if track_id.is_empty() || clip_id.is_empty() {
        return Err(bad("trackId/clipId must not be empty"));
    }
    if signature.is_empty() {
        return Err(bad("signature must not be empty"));
    }
    if !(frame_rate.is_finite() && frame_rate > 0.0) {
        return Err(bad("frameRate must be positive"));
    }
    if !anchor_corners.iter().all(|p| p.is_finite()) {
        return Err(bad("anchor corners must be finite"));
    }
    if !(analysis_scale_x.is_finite() && analysis_scale_x > 0.0 && analysis_scale_y.is_finite() && analysis_scale_y > 0.0) {
        return Err(bad("analysis scales must be positive"));
    }
    if samples.is_empty() {
        return Err(bad("planar tracking path is empty"));
    }
    let scaled = |q: &Quad| -> Vec<f64> {
        quad_to_corners(q)
            .iter()
            .enumerate()
            .map(|(i, v)| v * if i % 2 == 0 { analysis_scale_x } else { analysis_scale_y })
            .collect()
    };
    let anchor_scaled = scaled(anchor_corners);
    if !anchor_scaled.iter().all(|v| v.is_finite()) {
        return Err(bad("scaled anchor corners must be finite"));
    }
    let mut keyframes = Vec::with_capacity(samples.len());
    let mut confidence = Vec::with_capacity(samples.len());
    let mut lost_frames = Vec::new();
    let mut prev_frame: Option<u32> = None;
    for s in samples {
        if let Some(p) = prev_frame {
            if s.frame <= p {
                return Err(bad("sample frames must strictly increase"));
            }
        }
        prev_frame = Some(s.frame);
        if !s.corners.iter().all(|c| c.is_finite()) || !s.confidence.is_finite() {
            return Err(bad("sample corners/confidence must be finite"));
        }
        let corners = scaled(&s.corners);
        if !corners.iter().all(|v| v.is_finite()) {
            return Err(bad("scaled sample corners must be finite"));
        }
        keyframes.push(PlanarTrackKeyframe { frame: s.frame as i64, corners });
        confidence.push(s.confidence.clamp(0.0, 1.0));
        if s.lost {
            lost_frames.push(s.frame as i64);
        }
    }
    let analysis = PlanarTrackAnalysis {
        version: 1,
        signature: signature.to_string(),
        data: PlanarTrackData {
            version: 1,
            track_id: track_id.to_string(),
            clip_id: clip_id.to_string(),
            frame_rate,
            anchor_frame: anchor_frame as i64,
            anchor_corners: anchor_scaled,
            keyframes,
            confidence,
            lost_frames,
            manual_frames: Vec::new(),
            stats,
        },
    };
    validate_planar_track_analysis(&analysis)?;
    Ok(analysis)
}

/// [`build_planar_track_analysis`] straight from a
/// [`PlanarTrackingResult`] (anchor frame/corners taken from it).
#[allow(clippy::too_many_arguments)]
pub fn build_planar_track_analysis_from_result(
    result: &PlanarTrackingResult,
    track_id: &str,
    clip_id: &str,
    signature: &str,
    frame_rate: f64,
    analysis_scale_x: f64,
    analysis_scale_y: f64,
    stats: Option<PlanarTrackStats>,
) -> Result<PlanarTrackAnalysis, TrackingError> {
    build_planar_track_analysis(
        track_id,
        clip_id,
        signature,
        frame_rate,
        result.start_frame,
        &result.anchor_corners,
        &result.samples,
        analysis_scale_x,
        analysis_scale_y,
        stats,
    )
}

/// Insert `analysis` into a clip metadata value under
/// [`PLANAR_TRACKING_ANALYSIS_KEY`] (a `Null` metadata becomes a fresh
/// object). Pure value op: the app commit path owns the model write.
pub fn insert_planar_track_analysis(
    metadata: &mut Value,
    analysis: &PlanarTrackAnalysis,
) -> Result<(), TrackingError> {
    validate_planar_track_analysis(analysis)?;
    let value = serde_json::to_value(analysis).map_err(|e| TrackingError::InvalidAnalysis(e.to_string()))?;
    metadata_object_mut(metadata)?.insert(PLANAR_TRACKING_ANALYSIS_KEY.to_string(), value);
    Ok(())
}

/// Read and validate the stored planar analysis from a clip metadata
/// value. Signature freshness is the caller's check
/// ([`validate_planar_track_analysis_signature`]).
pub fn get_planar_track_analysis(metadata: &Value) -> Option<PlanarTrackAnalysis> {
    let raw = metadata.as_object()?.get(PLANAR_TRACKING_ANALYSIS_KEY)?;
    let analysis: PlanarTrackAnalysis = serde_json::from_value(raw.clone()).ok()?;
    validate_planar_track_analysis(&analysis).ok()?;
    Some(analysis)
}

/// Corners at a (possibly fractional) frame, linearly interpolated
/// between samples — web `planarCornersAt` (`planar-track.ts:402-413`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlanarCornersAt {
    pub corners: Vec<f64>,
    pub confidence: f64,
    pub exact: bool,
    pub manual: bool,
}

/// [`PlanarCornersAt`] lookup; `None` for an empty path. Frames at or
/// beyond either end clamp to the end sample (web behaviour).
pub fn planar_corners_at(data: &PlanarTrackData, frame: f64) -> Option<PlanarCornersAt> {
    if data.keyframes.is_empty() || !frame.is_finite() {
        return None;
    }
    let mut next = data
        .keyframes
        .iter()
        .position(|k| (k.frame as f64) >= frame)
        .unwrap_or(data.keyframes.len() - 1);
    let after = &data.keyframes[next];
    let manual = data.manual_frames.contains(&after.frame);
    if after.frame as f64 == frame || next == 0 || (after.frame as f64) < frame {
        return Some(PlanarCornersAt {
            corners: after.corners.clone(),
            confidence: data.confidence.get(next).copied().unwrap_or(1.0),
            exact: after.frame as f64 == frame,
            manual: manual && after.frame as f64 == frame,
        });
    }
    let before = &data.keyframes[next - 1];
    let t = (frame - before.frame as f64) / ((after.frame - before.frame).max(1) as f64);
    let corners: Vec<f64> = before
        .corners
        .iter()
        .zip(after.corners.iter())
        .map(|(&b, &a)| b + (a - b) * t)
        .collect();
    next -= 1;
    Some(PlanarCornersAt {
        corners,
        confidence: data
            .confidence
            .get(next)
            .copied()
            .unwrap_or(1.0)
            .min(data.confidence.get(next + 1).copied().unwrap_or(1.0)),
        exact: false,
        manual: false,
    })
}

/* ------------------- planar application (mask mode) -------------------
 * Web `PlanarApplication` (`planar-track-apply.ts:19-32`) and the
 * mask builder `maskFollow` (:145-154). Scope here: mask mode only,
 * builder only. It produces the application envelope plus the
 * four-point mask (as a native `ProjectMask` value whose keyframed
 * paths are preview/export capable); it does NOT insert the mask
 * into a project, strip a previous application, or handle the
 * corner-pin/transform modes (those need the project canvas mapping
 * `projectedQuadSamples`/`projectTrackedPoint`, planar-track-apply.ts:
 * 49-76 — a future app slice). Mask keyframe ids follow web
 * `planar-mk-{trackId}-{index}`, times are absolute timeline
 * seconds (web sample time), paths are composition fractions.
 */

/// Web planar apply mode (`planar-track-apply.ts:19`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlanarApplyMode {
    CornerPin,
    Mask,
    Transform,
}

impl PlanarApplyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CornerPin => "corner-pin",
            Self::Mask => "mask",
            Self::Transform => "transform",
        }
    }
}

/// Web planar apply options (`planar-track-apply.ts:20`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanarApplyOptions {
    pub smoothing: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<PlanarApplyMode>,
}

/// Web `PlanarApplication` (`planar-track-apply.ts:21-32`), field
/// order as the interface. `mode`/`maskId`/`maskCreated`/
/// `replacedKeys` are omitted when absent, as web writers omit them;
/// a missing `mode` reads as corner-pin via
/// [`planar_application_mode`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanarApplication {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<PlanarApplyMode>,
    pub source_clip_id: String,
    pub effect_id: String,
    pub effect_created: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_created: Option<bool>,
    pub generated_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_keys: Option<Vec<Value>>,
    pub options: PlanarApplyOptions,
}

/// Web `planarEffectId` (`planar-track-apply.ts:36`).
pub fn planar_effect_id(source_id: &str) -> String {
    format!("planar-pin-{source_id}")
}

/// Web `planarMaskId` (`planar-track-apply.ts:37`).
pub fn planar_mask_id(source_id: &str, target_id: &str) -> String {
    format!("planar-mask-{source_id}-{target_id}")
}

/// Effective application mode (web `applicationMode:38`: a missing
/// mode means corner-pin for older projects).
pub fn planar_application_mode(application: &PlanarApplication) -> PlanarApplyMode {
    application.mode.unwrap_or(PlanarApplyMode::CornerPin)
}

/// One already-projected mask sample: absolute timeline time
/// (seconds) and the tracked quad in canvas pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlanarMaskSample {
    pub time: f64,
    pub corners: Quad,
}

/// Output of the mask builder: the application envelope plus the
/// mask value a future apply slice inserts into the project.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanarMaskBuilt {
    pub application: PlanarApplication,
    pub mask: ProjectMask,
}

fn planar_mask_path(corners: &Quad, canvas_width: f64, canvas_height: f64) -> BezierPath {
    BezierPath {
        points: corners
            .iter()
            .map(|p| BezierPoint {
                x: p.x as f64 / canvas_width,
                y: p.y as f64 / canvas_height,
                handle_in: None,
                handle_out: None,
                extra: BTreeMap::new(),
            })
            .collect(),
        closed: true,
        extra: BTreeMap::new(),
    }
}

/// Build a mask-mode planar application (web `maskFollow` shape).
/// `samples` must already be projected to canvas pixels (the web
/// `projectTrackedPoint` step is the app slice's job); `smoothing`
/// applies the web moving-average radius `round(clamp(smoothing,
/// 0, 10))` per corner coordinate (`projectedQuadSamples:57-61` —
/// for the affine part of projection this commutes with smoothing).
/// `mask_created` is the web `maskCreated` flag (whether this
/// feature created the mask vs reusing a pre-existing one); the
/// caller knows, the builder only records it. Web mask apps carry
/// `effectId = planar-pin-{source}`, `effectCreated = false` and an
/// empty `generatedIds` (the mask keyframes live on the mask).
pub fn build_planar_mask_application(
    source_clip_id: &str,
    target_clip_id: &str,
    track_id: &str,
    samples: &[PlanarMaskSample],
    canvas_width: f64,
    canvas_height: f64,
    smoothing: f64,
    mask_created: bool,
) -> Result<PlanarMaskBuilt, TrackingError> {
    let bad = |m: &str| TrackingError::InvalidApplication(m.to_string());
    if source_clip_id.is_empty() || target_clip_id.is_empty() || track_id.is_empty() {
        return Err(bad("source/target clip ids and trackId must not be empty"));
    }
    if !(canvas_width.is_finite() && canvas_width > 0.0 && canvas_height.is_finite() && canvas_height > 0.0) {
        return Err(bad("canvas size must be positive"));
    }
    if !smoothing.is_finite() {
        return Err(bad("smoothing must be finite"));
    }
    if samples.is_empty() {
        return Err(bad("planar mask samples must not be empty"));
    }
    let mut prev_time: Option<f64> = None;
    for s in samples {
        if !s.time.is_finite() {
            return Err(bad("mask sample times must be finite"));
        }
        if let Some(p) = prev_time {
            if s.time <= p {
                return Err(bad("mask sample times must strictly increase"));
            }
        }
        prev_time = Some(s.time);
        if !s.corners.iter().all(|c| c.is_finite()) {
            return Err(bad("mask sample corners must be finite"));
        }
    }
    let radius = smoothing.clamp(0.0, 10.0).round() as i64;
    let smoothed: Vec<Quad> = samples
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let lo = ((i as i64 - radius).max(0)) as usize;
            let hi = ((i as i64 + radius + 1).min(samples.len() as i64)) as usize;
            let mut out = [Point2::new(0.0, 0.0); 4];
            for c in 0..4 {
                let (mut sx, mut sy) = (0.0f64, 0.0f64);
                for s in &samples[lo..hi] {
                    sx += s.corners[c].x as f64;
                    sy += s.corners[c].y as f64;
                }
                let n = (hi - lo) as f64;
                out[c] = Point2::new((sx / n) as f32, (sy / n) as f32);
            }
            out
        })
        .collect();
    let keyframes: Vec<MaskKeyframe> = samples
        .iter()
        .enumerate()
        .map(|(i, s)| MaskKeyframe {
            id: format!("planar-mk-{track_id}-{i}"),
            time: s.time,
            path: planar_mask_path(&smoothed[i], canvas_width, canvas_height),
            easing: "linear".to_string(),
            extra: BTreeMap::new(),
        })
        .collect();
    let first_path = keyframes.first().map(|k| k.path.clone()).unwrap_or_default();
    let mask_id = planar_mask_id(source_clip_id, target_clip_id);
    let mask = ProjectMask {
        id: mask_id.clone(),
        clip_id: target_clip_id.to_string(),
        mask_type: "drawn".to_string(),
        path: first_path,
        feathering: 0.0,
        inverted: false,
        expansion: 0.0,
        opacity: 1.0,
        keyframes,
        source_clip_id: None,
        matte_source: None,
        combine: None,
        applies_to: None,
        space: None,
        extra: BTreeMap::new(),
    };
    let application = PlanarApplication {
        version: 1,
        mode: Some(PlanarApplyMode::Mask),
        source_clip_id: source_clip_id.to_string(),
        effect_id: planar_effect_id(source_clip_id),
        effect_created: false,
        mask_id: Some(mask_id),
        mask_created: Some(mask_created),
        generated_ids: Vec::new(),
        replaced_keys: None,
        options: PlanarApplyOptions { smoothing, mode: Some(PlanarApplyMode::Mask) },
    };
    Ok(PlanarMaskBuilt { application, mask })
}

/// [`build_planar_mask_application`] from stored track data: sample
/// times are `base_time + frame / frameRate` (pass the source clip's
/// timeline start as `base_time`, matching the web absolute mask
/// keyframe times), corners are taken as canvas pixels verbatim (the
/// source->canvas projection remains the app slice's job).
pub fn build_planar_mask_application_from_data(
    data: &PlanarTrackData,
    target_clip_id: &str,
    base_time: f64,
    canvas_width: f64,
    canvas_height: f64,
    smoothing: f64,
    mask_created: bool,
) -> Result<PlanarMaskBuilt, TrackingError> {
    validate_planar_track_data(data)?;
    if !base_time.is_finite() {
        return Err(TrackingError::InvalidApplication("base time must be finite".into()));
    }
    let samples: Vec<PlanarMaskSample> = data
        .keyframes
        .iter()
        .map(|k| {
            let mut arr = [0.0f64; 8];
            arr.copy_from_slice(&k.corners);
            PlanarMaskSample {
                time: base_time + k.frame as f64 / data.frame_rate,
                corners: corners_to_quad(&arr),
            }
        })
        .collect();
    build_planar_mask_application(
        &data.clip_id,
        target_clip_id,
        &data.track_id,
        &samples,
        canvas_width,
        canvas_height,
        smoothing,
        mask_created,
    )
}

/// Insert `application` into a clip metadata value under
/// [`PLANAR_TRACKING_APPLICATION_KEY`].
pub fn insert_planar_application(
    metadata: &mut Value,
    application: &PlanarApplication,
) -> Result<(), TrackingError> {
    let bad = |m: &str| TrackingError::InvalidApplication(m.to_string());
    if application.version != 1 || application.source_clip_id.is_empty() || application.effect_id.is_empty() {
        return Err(bad("planar application is not well-formed"));
    }
    if !application.options.smoothing.is_finite() {
        return Err(bad("planar application smoothing must be finite"));
    }
    let value = serde_json::to_value(application).map_err(|e| TrackingError::InvalidApplication(e.to_string()))?;
    metadata_object_mut(metadata)?.insert(PLANAR_TRACKING_APPLICATION_KEY.to_string(), value);
    Ok(())
}

/// Read the stored planar application from a clip metadata value
/// (web `readApplication` shape check, `planar-track-apply.ts:41-44`:
/// version 1 with an array `generatedIds`).
pub fn get_planar_application(metadata: &Value) -> Option<PlanarApplication> {
    let raw = metadata.as_object()?.get(PLANAR_TRACKING_APPLICATION_KEY)?;
    let application: PlanarApplication = serde_json::from_value(raw.clone()).ok()?;
    if application.version == 1 {
        Some(application)
    } else {
        None
    }
}

/* ----------------------- warp analysis core (T2762) -----------------------
 * Pure decomposition of per-frame prev->curr homographies into the
 * web warp stabilizer's stride-8 motion tuples, plus series and
 * stored-value assembly (audit T2743 section 5.2). No decode, no
 * feature tracking and no project wiring live here: the app worker
 * (STOP-reported in the module docs) supplies homographies from
 * `detect_planar_features` + `track_points_pair_with_config` +
 * `ransac_homography` and merges the assembled value into a clip.
 */

/// Web warp analysis format version: `WARP_ANALYSIS_VERSION = 4`
/// (`packages/core/src/video/stabilization/warp/types.ts:56`), mirrored
/// by `crate::inspector::WARP_ANALYSIS_VERSION`. Defined locally so this
/// pure core does not depend on the inspector module (the dependency
/// runs inspector -> tracking); a test pins the two constants equal.
pub const WARP_ANALYSIS_VERSION: u64 = 4;

/// Motion values per analysed frame (`FRAME_STRIDE = 8`, web
/// `types.ts:58`): `(dx, dy, rotation, logScale, perspectiveX,
/// perspectiveY, shearX, shearY)`. This is the tuple stride, not a
/// temporal stride: web stores one tuple per analysed frame
/// (`analysis.ts:29-38`).
pub const WARP_FRAME_STRIDE: usize = 8;

/// The zero-motion tuple (`ZERO_MOTION`, `motion-estimate.ts:27`):
/// frame 0 of every analysis, and the continuity fallback for a
/// missing/invalid per-frame estimate (audit section 5.2.4).
pub const WARP_ZERO_MOTION: [f64; 8] = [0.0; 8];

// Web estimator bounds (`motion-estimate.ts:245-262`): beyond these
// the estimator returns ZERO_MOTION wholesale, except px/py/shear
// which it clamps. The translation limit is 30% of the analysis
// *width* for both axes (web `limit = width * 0.3`), quirk included.
const WARP_MAX_ABS_ROTATION_RAD: f64 = 0.4;
const WARP_MAX_ABS_LOG_SCALE: f64 = 0.3;
const WARP_MAX_ABS_PERSPECTIVE: f64 = 0.3;
const WARP_MAX_TRANSLATION_FRACTION: f64 = 0.3;
const WARP_MAX_SHEAR_FRACTION: f64 = 0.1;

/// Normalise `-0.0` to `0.0` (preview's warp sanitisation does the
/// same, so spellings that differ only by signed zero compare equal).
fn warp_normalise_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

/// Round to 1e-4 like web `analyzeSequence` (`analysis.ts:18,38`:
/// `Math.round(v * 1e4) / 1e4`; Rust `.round()` is half-away-from-zero
/// where JS rounds half toward +infinity — only exact-half inputs at
/// the 5th decimal can differ). Non-finite reads as 0 (continuity).
fn warp_round_1e4(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    warp_normalise_zero((value * 1e4).round() / 1e4)
}

/// Decompose a per-frame homography into the web warp 8-tuple
/// `[dx, dy, rotation, logScale, perspectiveX, perspectiveY, shearX,
/// shearY]` stored by the web estimator (`motion-estimate.ts`). This
/// is the inverse of the estimator's `warpPoint`
/// (`motion-estimate.ts:99-107`) with shear zeroed (see below):
/// applying that point map to the returned tuple reproduces the
/// similarity-plus-perspective part of `h` exactly (up to the
/// discarding of affine anisotropy).
///
/// Conventions, fixed against the web estimator:
///
/// - Direction/sign: `h` maps a pixel in the *previous* analysed
///   frame to its pixel in the *current* frame (the LK/RANSAC pair
///   direction, audit section 5.2). The tuple is the motion of the
///   *picture* from prev to curr (web `types.ts:61-64`), the same
///   direction `warpPoint` samples prev -> cur. It is NOT camera
///   motion: a camera pan right moves the picture left, so `dx` is
///   negative — camera motion is the negation of the stored tuple.
/// - Centre: the estimator centre `Ce = (W/2 - 0.5, H/2 - 0.5)`
///   (`motion-estimate.ts:117-119`), not the plan's `(W/2, H/2)`
///   (`plan.ts:243-244`). The stored tuple lives in estimator
///   parameter space; web itself pairs the `-0.5` estimator centre
///   with the plan centre, and matching the estimator reproduces web
///   stored values from the same homography.
/// - `dx, dy` are the *centre displacement* `h(Ce) - Ce` in analysis
///   pixels (web `warp.test.ts:43-44`: rotation/scale act about the
///   centre, so dx/dy are the centre displacement). They are not the
///   raw translation column `h[2], h[5]`: that is the displacement of
///   the origin (0,0) and would report a large spurious translation
///   for a pure rotation about the centre. Algebraically `dx, dy` are
///   the translation column of the centred homography
///   `T(-Ce) * h * T(Ce)` after dividing by its `[8]` entry `wC`.
/// - Rotation/logScale come from the similarity projection of the
///   centred affine part. Writing the normalised centred coefficients
///   `m00 = (h[0] - Ce.x*h[6]) / wC`, `m01 = (h[1] - Ce.x*h[7]) / wC`,
///   `m10 = (h[3] - Ce.y*h[6]) / wC`, `m11 = (h[4] - Ce.y*h[7]) / wC`
///   (i.e. the top-left 2x2 of `T(-Ce) * h * T(Ce)` divided by `wC`,
///   the centre-normalised analogue of dividing `h`'s affine part by
///   `h[8]`): `a = (m00 + m11) / 2`, `b = (m10 - m01) / 2`,
///   `rotation = atan2(b, a)` (radians), `logScale = ln(hypot(a, b))`.
///   The anisotropic remainder of the affine part is discarded here;
///   it is not reported as shear (see next point).
/// - Perspective is per analysis half-width with `wC`
///   centre-normalisation (audit section 5.2.3):
///   `wC = h[6]*Ce.x + h[7]*Ce.y + h[8]` (the centred homography's
///   `[8]` entry; for an `h[8] = 1`-normalised homography this is
///   `h[6]*Cx + h[7]*Cy + 1`), `px = (W/2) * h[6] / wC`,
///   `py = (W/2) * h[7] / wC`, matching the estimator denominator
///   `den = 1 + (px*xc + py*yc) / halfW` (`motion-estimate.ts:103`).
///   The naive `px = h[6] * (W/2)` misses the `wC` division. All
///   formulas are invariant to the overall scale of `h`.
/// - Shear: `[0, 0]`. A single homography carries no inlier
///   residuals, and its affine anisotropy is not rolling-shutter
///   shear. A worker with inlier pairs may fill shear via
///   [`warp_shear_from_inlier_residuals`]; until validated, consumers
///   must STOP-reject `rollingShutter != off` for natively analysed
///   clips (with shear 0 the plan's readout estimate is 0 and the
///   rolling modes would silently degrade to centre-row).
///
/// Returns `None` for zero dimensions, any non-finite entry, a
/// vanishing centre denominator (`|wC| < 1e-12`, the crate's
/// homography denominator guard), a degenerate affine part
/// (`hypot(a, b) == 0`, e.g. a reflection or collapse the similarity
/// model cannot express), non-finite results, or a tuple outside the
/// web estimator bounds (`|dx|, |dy| > 0.3 * width`,
/// `|rotation| > 0.4`, `|logScale| > 0.3`; `motion-estimate.ts:
/// 246-252`). `perspectiveX/Y` beyond the web clamp `0.3` are clamped
/// like web `bounded` (`:253-262`), not rejected. Callers building a
/// series map `None` to [`WARP_ZERO_MOTION`], exactly web's
/// `ZERO_MOTION` fallback (audit section 5.2.4: one poisoned tuple
/// would offset the whole cumulative path).
pub fn decompose_homography_motion(h: [f64; 9], width: u32, height: u32) -> Option<[f64; 8]> {
    if width == 0 || height == 0 || !h.iter().all(|v| v.is_finite()) {
        return None;
    }
    let wf = width as f64;
    let hf = height as f64;
    let half_w = wf / 2.0;
    // Estimator centre (`motion-estimate.ts:118-119`).
    let cx = wf / 2.0 - 0.5;
    let cy = hf / 2.0 - 0.5;
    // Centre-normalising denominator `wC`: the `[8]` entry of the
    // centred homography `T(-Ce) * h * T(Ce)` (audit section 5.2.3,
    // written scale-free so an unnormalised `h` works too).
    let wc = h[6] * cx + h[7] * cy + h[8];
    if !wc.is_finite() || wc.abs() < 1e-12 {
        return None;
    }
    // Centre displacement: `h(Ce) - Ce`.
    let mx = (h[0] * cx + h[1] * cy + h[2]) / wc;
    let my = (h[3] * cx + h[4] * cy + h[5]) / wc;
    let dx = mx - cx;
    let dy = my - cy;
    // Centred affine coefficients (top-left 2x2 of the centred
    // homography divided by `wC`).
    let m00 = (h[0] - cx * h[6]) / wc;
    let m01 = (h[1] - cx * h[7]) / wc;
    let m10 = (h[3] - cy * h[6]) / wc;
    let m11 = (h[4] - cy * h[7]) / wc;
    // Similarity projection: `a = scale*cos(rotation)`,
    // `b = scale*sin(rotation)` in the web model.
    let a = (m00 + m11) / 2.0;
    let b = (m10 - m01) / 2.0;
    let scale = a.hypot(b);
    if !dx.is_finite() || !dy.is_finite() || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let rotation = b.atan2(a);
    let log_scale = scale.ln();
    let px = half_w * h[6] / wc;
    let py = half_w * h[7] / wc;
    if !rotation.is_finite() || !log_scale.is_finite() || !px.is_finite() || !py.is_finite() {
        return None;
    }
    // Web estimator wholesale bounds (`motion-estimate.ts:246-252`):
    // translation is bounded against the width on both axes.
    let limit = WARP_MAX_TRANSLATION_FRACTION * wf;
    if dx.abs() > limit
        || dy.abs() > limit
        || rotation.abs() > WARP_MAX_ABS_ROTATION_RAD
        || log_scale.abs() > WARP_MAX_ABS_LOG_SCALE
    {
        return None;
    }
    Some([
        warp_normalise_zero(dx),
        warp_normalise_zero(dy),
        warp_normalise_zero(rotation),
        warp_normalise_zero(log_scale),
        warp_normalise_zero(px.clamp(-WARP_MAX_ABS_PERSPECTIVE, WARP_MAX_ABS_PERSPECTIVE)),
        warp_normalise_zero(py.clamp(-WARP_MAX_ABS_PERSPECTIVE, WARP_MAX_ABS_PERSPECTIVE)),
        0.0,
        0.0,
    ])
}

/// Estimate the rolling-shutter shear components (tuple indices 6, 7)
/// by regressing inlier residuals on centred row position, per audit
/// section 5.2.3: for each inlier pair, the model point is the web
/// `warpPoint` (`motion-estimate.ts:99-107`) of `from` under
/// `motion_without_shear` (its shear inputs are ignored, i.e. forced
/// to 0), the residual is `to - model`, and
/// `shear = sum(r * u) / sum(u^2)` with `u = (yc / height) / den`.
/// The `/ den` is the exact web form (the shear term sits inside the
/// perspective numerator, `motion-estimate.ts:105-106`); the audit's
/// `yc / height` regressor is its `den ~ 1` approximation. `yc` is
/// relative to the estimator centre `(W/2 - 0.5, H/2 - 0.5)`, so shear
/// is in analysis pixels over the full height (top row to bottom
/// row, `types.ts:63-64`). The result is clamped to the web bound
/// `0.1 * width` (`motion-estimate.ts:261-262`).
///
/// Returns `[0, 0]` with fewer than 2 pairs, zero dimensions,
/// non-finite model components (first six) or a (near-)zero
/// regressor denominator (all inliers on the centre row: shear is
/// then unidentifiable against dx/dy). Non-finite pairs and pairs
/// whose model denominator vanishes are skipped.
///
/// Honest scope: this estimates only the residual shear component
/// left after `motion_without_shear`. When that model came from
/// [`decompose_homography_motion`], its similarity projection has
/// already absorbed part of any affine-anisotropic (row-linear)
/// signal, so the regression under-recovers a pure shear homography;
/// on genuine rolling-shutter pairs (not a single homography) the
/// residual is the row-dependent part the homography could not fit.
/// Validating that signal — and only then letting consumers honour
/// `rollingShutter != off` for natively analysed clips — is the app
/// worker's slice (audit section 5.3); until then shear stays 0 in
/// `decompose_homography_motion` output and rolling modes are
/// STOP-rejected downstream.
pub fn warp_shear_from_inlier_residuals(
    pairs: &[PointPair],
    motion_without_shear: [f64; 8],
    width: u32,
    height: u32,
) -> [f64; 2] {
    if pairs.len() < 2
        || width == 0
        || height == 0
        || !motion_without_shear[..6].iter().all(|v| v.is_finite())
    {
        return [0.0, 0.0];
    }
    let wf = width as f64;
    let hf = height as f64;
    let half_w = wf / 2.0;
    let cx = wf / 2.0 - 0.5;
    let cy = hf / 2.0 - 0.5;
    let scale_a = motion_without_shear[3].exp();
    if !scale_a.is_finite() {
        return [0.0, 0.0];
    }
    let c = scale_a * motion_without_shear[2].cos();
    let s = scale_a * motion_without_shear[2].sin();
    let (dx, dy, px, py) = (
        motion_without_shear[0],
        motion_without_shear[1],
        motion_without_shear[4],
        motion_without_shear[5],
    );
    let (mut suu, mut sux, mut suy) = (0.0f64, 0.0f64, 0.0f64);
    for pair in pairs {
        if !pair.from.is_finite() || !pair.to.is_finite() {
            continue;
        }
        let xc = pair.from.x as f64 - cx;
        let yc = pair.from.y as f64 - cy;
        let den = 1.0 + (px * xc + py * yc) / half_w;
        if !den.is_finite() || den == 0.0 {
            continue;
        }
        let pred_x = (c * xc - s * yc + dx) / den + cx;
        let pred_y = (s * xc + c * yc + dy) / den + cy;
        if !pred_x.is_finite() || !pred_y.is_finite() {
            continue;
        }
        let u = (yc / hf) / den;
        suu += u * u;
        sux += (pair.to.x as f64 - pred_x) * u;
        suy += (pair.to.y as f64 - pred_y) * u;
    }
    if !suu.is_finite() || !sux.is_finite() || !suy.is_finite() || suu <= 1e-12 {
        return [0.0, 0.0];
    }
    let bound = WARP_MAX_SHEAR_FRACTION * wf;
    [
        warp_normalise_zero((sux / suu).clamp(-bound, bound)),
        warp_normalise_zero((suy / suu).clamp(-bound, bound)),
    ]
}

/// Build the stored per-frame motion series (one `[f64; 8]` tuple per
/// analysed frame) from per-transition homographies, aligned to
/// analysed frames (audit section 5.2, web `analyzeSequence` in
/// `analysis.ts:29-38`).
///
/// Each entry is `(frame_index, H)` where `frame_index` is the
/// analysis-relative index (0-based, enumerated by the worker over
/// the frames it fed) of the *destination* frame — the frame the
/// tuple describes — and `H` (row-major `[f64; 9]`, e.g.
/// `ransac_homography(...).homography.0`) maps the previous analysed
/// frame to that frame. The output has one slot per analysed frame
/// from frame 0 through the largest `frame_index`:
///
/// - slot 0 is always [`WARP_ZERO_MOTION`] (web seeds frame 0 with
///   zeros, `analysis.ts:29`; an entry at index 0 is ignored);
/// - a slot with an entry is that entry's
///   [`decompose_homography_motion`] result, or
///   [`WARP_ZERO_MOTION`] when decomposition returns `None` (web's
///   `ZERO_MOTION` fallback for a rejected estimate,
///   `motion-estimate.ts:246-252`);
/// - a slot with no entry (a gap: lost features, a refused pair) is
///   [`WARP_ZERO_MOTION`]. Web has no gaps — every fed frame pushes
///   exactly one tuple, estimates and failures alike
///   (`analysis.ts:36-40`) — so the zero fill is the native
///   equivalent of web's per-frame rejection, and it preserves the
///   cumulative path's continuity (audit section 5.2.4). It is not
///   interpolation: a gap contributes no motion, like web's zero.
///
/// Entries may arrive in any order; a duplicate `frame_index` is
/// overwritten by the later entry. An empty input yields an empty
/// series (the worker must still feed/seed frame 0: web requires at
/// least two frames, `analysis.ts:46`, and an empty series assembles
/// to a value that fails the shape gate). A largest index above
/// 1,000,000 also yields an empty series as a defensive bound (web
/// fps-clamps analyses to ~9000 frames, `analysis-job.ts:14-19,42`;
/// the bound only trips on a caller bug). The tuple stride is 8
/// ([`WARP_FRAME_STRIDE`]); callers flatten the series when storing.
pub fn build_warp_motion_series(
    per_frame_homographies: &[(u32, [f64; 9])],
    width: u32,
    height: u32,
) -> Vec<[f64; 8]> {
    let Some(last) = per_frame_homographies.iter().map(|entry| entry.0).max() else {
        return Vec::new();
    };
    if last > 1_000_000 {
        return Vec::new();
    }
    let mut series = vec![WARP_ZERO_MOTION; last as usize + 1];
    for &(frame_index, h) in per_frame_homographies {
        if frame_index == 0 {
            continue;
        }
        series[frame_index as usize] =
            decompose_homography_motion(h, width, height).unwrap_or(WARP_ZERO_MOTION);
    }
    series
}

fn warp_analysis_number(value: f64) -> Value {
    serde_json::Number::from_f64(value).map(Value::Number).unwrap_or(Value::Null)
}

/// Assemble the web-shaped stored warp analysis value
/// (`WarpAnalysis`, `types.ts:66-79`; object written by
/// `analyzeSequence`, `analysis.ts:47-56`): `{version: 4, fps,
/// startTime, frameCount, width, height, motion, confidence}`, with
/// `motion` flattened to `frameCount * 8` numbers (one
/// [`WARP_FRAME_STRIDE`]-tuple per analysed frame, in series order)
/// and every motion value rounded to 1e-4 (web `analysis.ts:18,38`).
/// `frameCount` is `motion.len()` — `motion` here is the per-frame
/// series ([`build_warp_motion_series`]), which already seeds frame
/// 0 with [`WARP_ZERO_MOTION`].
///
/// Sanitisation mirrors the series builder's continuity rule:
/// non-finite motion values store as 0, `-0.0` normalises to `0.0`,
/// and `confidence` clamps to `0..=1` with non-finite reading as 0
/// (web confidence is a mean alignment weight in `0..=1`,
/// `motion-estimate.ts:24,180`; the native worker's semantic differs
/// — inlier ratio x mean NCC, audit section 5.2.5 — and the plan
/// never reads the field). `fps`/`startTime` pass through verbatim
/// (a non-finite value stores as JSON null, so the result then fails
/// the shape gate loudly instead of being silently repaired).
///
/// With finite `fps > 0`, a finite `startTime`, positive `width`/
/// `height` and at least one tuple, the result passes
/// `crate::inspector::warp_analysis_is_valid` (the native mirror of
/// web `isWarpAnalysis`, `types.ts:104-119`) — asserted in tests.
/// An empty series assembles to `frameCount: 0` and fails that gate,
/// as it should. `width`/`height` are the analysis/decode picture
/// the pixel values are in (`types.ts:73`) and must be stored
/// truthfully: the plan rescales dx/dy by them (audit section 6).
pub fn assemble_warp_analysis_value(
    motion: &[[f64; 8]],
    fps: f64,
    start_time: f64,
    width: u32,
    height: u32,
    confidence: f64,
) -> Value {
    let confidence = if confidence.is_finite() {
        warp_normalise_zero(confidence.clamp(0.0, 1.0))
    } else {
        0.0
    };
    let flat: Vec<Value> = motion
        .iter()
        .flat_map(|tuple| tuple.iter().map(|&v| warp_analysis_number(warp_round_1e4(v))))
        .collect();
    let mut object = Map::new();
    // Field order follows the web interface/write shape; serde_json
    // may reorder on storage depending on its `preserve_order`
    // feature, which no consumer depends on (the gate reads by key).
    object.insert("version".to_string(), Value::from(WARP_ANALYSIS_VERSION));
    object.insert("fps".to_string(), warp_analysis_number(fps));
    object.insert("startTime".to_string(), warp_analysis_number(start_time));
    object.insert("frameCount".to_string(), Value::from(motion.len() as u64));
    object.insert("width".to_string(), Value::from(width));
    object.insert("height".to_string(), Value::from(height));
    object.insert("motion".to_string(), Value::Array(flat));
    object.insert("confidence".to_string(), warp_analysis_number(confidence));
    Value::Object(object)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Multi-octave value noise, the same texture family as the web
    // planar accuracy fixture (`planar-track.accuracy.test.ts:13-24`):
    // aperiodic, so large-motion LK has a unique coarse-level basin.
    fn hash2(ix: i64, iy: i64, seed: u32) -> f32 {
        let mut n = (ix as u32)
            .wrapping_mul(374761393)
            .wrapping_add((iy as u32).wrapping_mul(668265263))
            .wrapping_add(seed.wrapping_mul(1442695041));
        n = (n ^ (n >> 13)).wrapping_mul(1274126177);
        ((n ^ (n >> 16)) & 0xffff) as f32 / 65535.0
    }

    fn value_noise(x: f64, y: f64, cell: f64, seed: u32) -> f64 {
        let gx = x / cell;
        let gy = y / cell;
        let x0 = gx.floor() as i64;
        let y0 = gy.floor() as i64;
        let fx = gx - x0 as f64;
        let fy = gy - y0 as f64;
        let sx = fx * fx * (3.0 - 2.0 * fx);
        let sy = fy * fy * (3.0 - 2.0 * fy);
        let a = hash2(x0, y0, seed) as f64;
        let b = hash2(x0 + 1, y0, seed) as f64;
        let c = hash2(x0, y0 + 1, seed) as f64;
        let d = hash2(x0 + 1, y0 + 1, seed) as f64;
        a + (b - a) * sx + (c - a) * sy + (a - b - c + d) * sx * sy
    }

    fn texture(x: f64, y: f64) -> f32 {
        (30.0 + 90.0 * value_noise(x, y, 3.0, 11)
            + 70.0 * value_noise(x, y, 9.0, 12)
            + 50.0 * value_noise(x, y, 24.0, 13)) as f32
    }

    const SIZE: u32 = 256;

    fn shifted_frame(dx: f64, dy: f64) -> GrayFrame {
        let mut data = Vec::with_capacity(SIZE as usize * SIZE as usize);
        for y in 0..SIZE {
            for x in 0..SIZE {
                data.push(texture(x as f64 - dx, y as f64 - dy));
            }
        }
        GrayFrame { width: SIZE, height: SIZE, data }
    }

    fn blank_frame(value: f32) -> GrayFrame {
        GrayFrame {
            width: SIZE,
            height: SIZE,
            data: vec![value; SIZE as usize * SIZE as usize],
        }
    }

    fn grid_points() -> Vec<Point2> {
        let mut pts = Vec::new();
        for &y in &[50.0f32, 85.0, 120.0, 155.0, 190.0] {
            for &x in &[50.0f32, 85.0, 120.0, 155.0, 190.0] {
                pts.push(Point2::new(x, y));
            }
        }
        pts
    }

    fn median_displacement(results: &[TrackPointResult], initial: &[Point2]) -> (f32, f32, usize) {
        let mut dxs: Vec<f32> = Vec::new();
        let mut dys: Vec<f32> = Vec::new();
        for (r, p) in results.iter().zip(initial.iter()) {
            if r.is_tracked() {
                dxs.push(r.pos.x - p.x);
                dys.push(r.pos.y - p.y);
            }
        }
        let n = dxs.len();
        (
            median_f64(&dxs.iter().map(|&v| v as f64).collect::<Vec<_>>()) as f32,
            median_f64(&dys.iter().map(|&v| v as f64).collect::<Vec<_>>()) as f32,
            n,
        )
    }

    #[test]
    fn translated_pattern_recovers_dx_dy_within_1px() {
        let prev = shifted_frame(0.0, 0.0);
        let cur = shifted_frame(3.0, -2.0);
        let pts = grid_points();
        let rows = track_points(vec![prev, cur], &pts, 7, 4);
        assert_eq!(rows.len(), 2);
        let (mdx, mdy, tracked) = median_displacement(&rows[1], &pts);
        assert!(tracked >= pts.len() / 2, "tracked {tracked}/{}", pts.len());
        assert!((mdx - 3.0).abs() <= 1.0, "median dx {mdx}");
        assert!((mdy + 2.0).abs() <= 1.0, "median dy {mdy}");
        for r in rows[1].iter().filter(|r| r.is_tracked()) {
            assert!(r.quality > 0.8, "quality {}", r.quality);
            assert!(r.fb_error.unwrap_or(99.0) <= 1.2);
        }
    }

    #[test]
    fn pyramid_large_motion_recovers() {
        let prev = shifted_frame(0.0, 0.0);
        let cur = shifted_frame(16.0, -12.0);
        let pts = grid_points();
        let results = track_points_pair(&prev, &cur, &pts, 7, 4);
        let (mdx, mdy, tracked) = median_displacement(&results, &pts);
        assert!(tracked >= pts.len() / 2, "tracked {tracked}/{}", pts.len());
        assert!((mdx - 16.0).abs() <= 1.0, "median dx {mdx}");
        assert!((mdy + 12.0).abs() <= 1.0, "median dy {mdy}");
    }

    #[test]
    fn static_frames_give_identity_similarity() {
        let f = shifted_frame(0.0, 0.0);
        let result = run_sequential_tracking(
            vec![f.clone(), f].into_iter(),
            &grid_points(),
            &SequentialTrackingConfig::default(),
        )
        .expect("static run");
        assert_eq!(result.samples.len(), 2);
        let s = result.samples[1];
        assert!(!s.lost);
        assert!((s.position.x - 120.0).abs() <= 0.5, "x {}", s.position.x);
        assert!((s.position.y - 120.0).abs() <= 0.5, "y {}", s.position.y);
        assert!((s.scale - 1.0).abs() <= 0.01, "scale {}", s.scale);
        assert!(s.rotation_degrees.abs() <= 0.5, "rot {}", s.rotation_degrees);
        assert!(result.point_tracks[1].iter().all(|r| r.is_tracked()));
    }

    #[test]
    fn occluded_point_drops_lost_others_track() {
        let prev = shifted_frame(0.0, 0.0);
        let mut cur = shifted_frame(3.0, -2.0);
        // Noise occluder over the centre point's true location.
        for y in 100..141u32 {
            for x in 100..141u32 {
                let v = hash2(x as i64 * 7 + 13, y as i64 * 17 + 5, 77) * 255.0;
                cur.data[y as usize * SIZE as usize + x as usize] = v;
            }
        }
        let pts = grid_points();
        let results = track_points_pair(&prev, &cur, &pts, 7, 4);
        let centre_idx = pts.iter().position(|p| *p == Point2::new(120.0, 120.0)).unwrap();
        let centre = &results[centre_idx];
        assert!(centre.is_lost(), "occluded point must drop: {centre:?}");
        assert!(
            centre.error > 24.0
                || centre.fb_error.map(|e| e > 1.2).unwrap_or(true)
                || centre.quality < 0.65,
            "occluded point needs a failing gate: {centre:?}"
        );
        let corner = &results[0];
        assert!(corner.is_tracked(), "unoccluded corner tracks: {corner:?}");
        assert!((corner.pos.x - 53.0).abs() <= 1.0);
        assert!((corner.pos.y - 48.0).abs() <= 1.0);
    }

    #[test]
    fn blank_frame_is_lost_sample_with_held_transform() {
        let tex = shifted_frame(0.0, 0.0);
        let result = run_sequential_tracking(
            vec![tex, blank_frame(90.0)].into_iter(),
            &grid_points(),
            &SequentialTrackingConfig::default(),
        )
        .expect("blank second frame is a lost sample, not an error");
        assert_eq!(result.samples.len(), 2);
        assert!(result.samples[1].lost);
        assert_eq!(result.samples[1].confidence, 0.0);
        assert_eq!(result.samples[1].position, result.samples[0].position);
        assert_eq!(result.lost_frames(), vec![1]);
    }

    #[test]
    fn similarity_fit_recovers_rotation_and_scale() {
        let source: Vec<Point2> = vec![
            Point2::new(0.0, 0.0),
            Point2::new(10.0, 0.0),
            Point2::new(10.0, 10.0),
            Point2::new(0.0, 10.0),
            Point2::new(5.0, 5.0),
        ];
        let (a, b) = (1.2f64 * 30f64.to_radians().cos(), 1.2f64 * 30f64.to_radians().sin());
        let target: Vec<Point2> = source
            .iter()
            .map(|p| {
                Point2::new(
                    (7.0 + a * p.x as f64 - b * p.y as f64) as f32,
                    (-3.0 + b * p.x as f64 + a * p.y as f64) as f32,
                )
            })
            .collect();
        let fit = fit_similarity_transform(&source, &target).expect("fit");
        assert!((fit.scale() - 1.2).abs() < 1e-4, "scale {}", fit.scale());
        assert!((fit.rotation_degrees() - 30.0).abs() < 1e-3, "rot {}", fit.rotation_degrees());
        let mapped = fit.apply(Point2::new(5.0, 5.0));
        assert!((mapped.x - target[4].x).abs() < 1e-3);
        assert!((mapped.y - target[4].y).abs() < 1e-3);

        // Robust wrapper (web per-pair semantics: small rotation/scale,
        // displacement consensus): one gross outlier must not move it.
        let source2: Vec<Point2> = vec![
            Point2::new(0.0, 0.0),
            Point2::new(40.0, 0.0),
            Point2::new(40.0, 40.0),
            Point2::new(0.0, 40.0),
            Point2::new(20.0, 20.0),
        ];
        let (a2, b2) = (
            1.02f64 * 2f64.to_radians().cos(),
            1.02f64 * 2f64.to_radians().sin(),
        );
        let target2: Vec<Point2> = source2
            .iter()
            .map(|p| {
                Point2::new(
                    (5.0 + a2 * p.x as f64 - b2 * p.y as f64) as f32,
                    (-2.0 + b2 * p.x as f64 + a2 * p.y as f64) as f32,
                )
            })
            .collect();
        let scores = vec![0.95f32; 5];
        let mut dirty = target2.clone();
        dirty[0] = Point2::new(dirty[0].x + 25.0, dirty[0].y - 18.0);
        let robust = fit_similarity_robust(&source2, &dirty, &scores, Point2::new(20.0, 20.0))
            .expect("robust fit");
        assert!((robust.scale() - 1.02).abs() < 0.01, "scale {}", robust.scale());
        assert!((robust.rotation_degrees() - 2.0).abs() < 0.5);
        assert!(robust.confidence > 0.0 && robust.confidence <= 1.0);
    }

    #[test]
    fn empty_and_few_points_are_refused() {
        let f = shifted_frame(0.0, 0.0);
        let cfg = SequentialTrackingConfig::default();
        assert!(matches!(
            run_sequential_tracking(vec![f.clone()].into_iter(), &[], &cfg),
            Err(TrackingError::TooFewPoints { .. })
        ));
        let two = vec![Point2::new(60.0, 60.0), Point2::new(120.0, 120.0)];
        assert!(matches!(
            run_sequential_tracking(vec![f.clone()].into_iter(), &two, &cfg),
            Err(TrackingError::TooFewPoints { .. })
        ));
        // Flat first frame: honest textured-region refusal.
        assert!(matches!(
            run_sequential_tracking(vec![blank_frame(128.0)].into_iter(), &grid_points(), &cfg),
            Err(TrackingError::UntexturedRegion)
        ));
        // Robust fit refuses < 3 correspondences.
        let pts = vec![Point2::new(0.0, 0.0), Point2::new(10.0, 0.0)];
        assert!(fit_similarity_robust(&pts, &pts, &[0.9, 0.9], Point2::new(5.0, 0.0)).is_none());
        // No frames at all.
        assert!(matches!(
            run_sequential_tracking(std::iter::empty::<GrayFrame>(), &grid_points(), &cfg),
            Err(TrackingError::NoFrames)
        ));
        // Pair tracking of nothing is an empty vec, not a panic.
        assert!(track_points_pair(&f, &f, &[], 7, 4).is_empty());
    }

    #[test]
    fn pyramid_shapes_and_analysis_cap() {
        let f = shifted_frame(0.0, 0.0);
        let pyr = build_pyramid(&f, 4);
        let dims: Vec<(u32, u32)> = pyr.iter().map(|l| (l.width, l.height)).collect();
        assert_eq!(dims, vec![(256, 256), (128, 128), (64, 64), (32, 32)]);
        // Requesting more levels stops before a <16px level.
        assert_eq!(build_pyramid(&f, 10).len(), 5);
        assert_eq!(analysis_dimensions(1920, 1080), (480, 270));
        assert_eq!(analysis_dimensions(320, 240), (320, 240));
        assert_eq!(analysis_scale(1920, 1080), 0.25);
        let small = downscale_to_analysis(&f);
        assert_eq!((small.width, small.height), (256, 256));
    }

    #[test]
    fn storage_round_trip_matches_web_shape() {
        // Web fixture shape constructed from the web types
        // (`motion-tracking-edit.ts:10`, `motion-tracking-engine.ts:65-94`).
        let fixture = r#"{
          "version": 1,
          "signature": "sig-fixture",
          "data": {
            "trackId": "track-1",
            "clipId": "clip-1",
            "keyframes": [
              {"frame": 0, "position": {"x": 66.0, "y": 70.0}, "scale": 1.0, "rotation": 0.0},
              {"frame": 1, "position": {"x": 70.0, "y": 68.0}, "scale": 1.02, "rotation": 1.5}
            ],
            "confidence": [1.0, 0.0],
            "lostFrames": [1],
            "region": {"x": 36.0, "y": 36.0, "width": 60.0, "height": 60.0},
            "frameRate": 24.0,
            "states": ["tracked", "predicted"],
            "manualFrames": [3],
            "stats": {"frames": 2, "elapsedMs": 12.0, "framesPerSecond": 166.5, "decodeMs": 5.0, "trackMs": 7.0}
          }
        }"#;
        let parsed: TrackingAnalysis = serde_json::from_str(fixture).expect("web fixture parses");
        validate_tracking_analysis(&parsed).expect("web fixture validates");
        assert_eq!(parsed.data.keyframes[1].position.x, 70.0);
        assert_eq!(parsed.data.lost_frames, vec![1]);
        assert_eq!(parsed.data.states[1], TrackState::Predicted);
        // Serialize -> reparse is stable, and the Value carries the web keys.
        let text = serde_json::to_string(&parsed).expect("serialize");
        let reparsed: TrackingAnalysis = serde_json::from_str(&text).expect("reparse");
        assert_eq!(parsed, reparsed);
        let value = serde_json::to_value(&parsed).expect("to value");
        assert_eq!(value["version"], 1);
        assert_eq!(value["signature"], "sig-fixture");
        assert_eq!(value["data"]["keyframes"][0]["position"]["y"], 70.0);
        assert_eq!(value["data"]["region"]["width"], 60.0);

        // Builder output inserts under the web key and reads back.
        let samples = vec![
            FrameTransformSample {
                frame: 0,
                position: Point2::new(33.0, 35.0),
                scale: 1.0,
                rotation_degrees: 0.0,
                confidence: 1.0,
                lost: false,
                tracked_points: 25,
            },
            FrameTransformSample {
                frame: 1,
                position: Point2::new(35.0, 34.0),
                scale: 1.0,
                rotation_degrees: 0.0,
                confidence: 0.0,
                lost: true,
                tracked_points: 0,
            },
        ];
        let built = build_tracking_analysis(
            "track-2",
            "clip-1",
            "sig-built",
            24.0,
            TrackingRegion { x: 36.0, y: 36.0, width: 60.0, height: 60.0 },
            &samples,
            2.0,
            2.0,
            None,
        )
        .expect("build");
        assert_eq!(built.data.keyframes[0].position, TrackingPosition { x: 66.0, y: 70.0 });
        assert_eq!(built.data.lost_frames, vec![1]);
        let mut metadata = Value::Null;
        insert_tracking_analysis(&mut metadata, &built).expect("insert");
        let read = get_tracking_analysis(&metadata).expect("read back");
        assert_eq!(read, built);
        assert!(validate_tracking_analysis_signature(&read, "clip-1", "sig-built"));
        assert!(!validate_tracking_analysis_signature(&read, "clip-1", "stale"));
        // Interpolator clamps/interpolates like web trackingPointAt.
        let at = tracking_point_at(&read.data, 0.5).expect("at");
        assert!(!at.exact);
        assert_eq!(at.position, TrackingPosition { x: 68.0, y: 69.0 });
        assert_eq!(at.state, TrackState::Tracked);
        let end = tracking_point_at(&read.data, 99.0).expect("end");
        assert_eq!(end.state, TrackState::Predicted);
    }

    #[test]
    fn signature_uses_web_field_order_and_embedded_metadata() {
        let fingerprint = WebMediaMetadataFingerprint::new(4.0, 640.0, 360.0, 24.0, "avc", 48000.0, 2.0, 1234.0);
        let metadata = fingerprint.to_value().expect("metadata value");
        assert_eq!(metadata["codec"], "avc");
        assert_eq!(metadata["width"], 640.0);

        let parts = TrackingSourceSignatureParts {
            media_id: "media-1".into(),
            source_file: Some(serde_json::json!({"name": "a.mp4", "size": 1234, "lastModified": 42})),
            metadata,
            frame_rate: 24.0,
            in_point: 0.5,
            out_point: 3.5,
            duration: 3.0,
            speed: Some(1.0),
            reversed: Some(false),
            speed_keyframes: Some(serde_json::json!([])),
            freeze_frames: None,
        };
        let sig = tracking_source_signature(&parts).expect("signature");
        // Top-level web order (serde struct field order), None omitted
        // like JSON.stringify(undefined).
        assert!(sig.starts_with(r#"{"mediaId":"media-1","sourceFile":"#), "{sig}");
        let idx = |needle: &str| sig.find(needle).unwrap_or_else(|| panic!("{needle} in {sig}"));
        assert!(idx(r#""sourceFile""#) < idx(r#""metadata""#));
        assert!(idx(r#""metadata""#) < idx(r#""frameRate""#));
        assert!(idx(r#""frameRate""#) < idx(r#""inPoint""#));
        assert!(idx(r#""inPoint""#) < idx(r#""outPoint""#));
        assert!(idx(r#""outPoint""#) < idx(r#""speed""#));
        assert!(idx(r#""speed""#) < idx(r#""reversed""#));
        assert!(idx(r#""reversed""#) < idx(r#""speedKeyframes""#));
        assert!(!sig.contains("freezeFrames"), "None freezeFrames omitted: {sig}");
        let parsed: Value = serde_json::from_str(&sig).expect("signature parses");
        assert_eq!(parsed["metadata"]["frameRate"], 24.0);
        assert_eq!(parsed["duration"], 3.0);

        let mut bad = parts.clone();
        bad.out_point = bad.in_point;
        assert!(tracking_source_signature(&bad).is_err());
    }

    #[test]
    fn application_builder_round_trips() {
        let app = build_tracking_application(
            "src-clip",
            vec!["tracking-track-1-position.x-0".into()],
            vec![serde_json::json!({"id": "k1", "property": "position.x", "time": 0.0, "value": 3.0, "easing": "linear"})],
            MotionTrackingApplyOptions {
                offset: TrackingPosition { x: 0.0, y: 0.0 },
                apply_scale: true,
                apply_rotation: false,
                smoothing: 2.0,
                mode: MotionTrackingApplyMode::Follow,
            },
        )
        .expect("build application");
        let mut metadata = serde_json::json!({"existing": true});
        insert_tracking_application(&mut metadata, &app).expect("insert application");
        let read = get_tracking_application(&metadata).expect("read application");
        assert_eq!(read, app);
        assert_eq!(metadata["existing"], true);
        assert_eq!(read.options.mode, MotionTrackingApplyMode::Follow);

        let bad_options = MotionTrackingApplyOptions { smoothing: 99.0, ..app.options };
        assert!(build_tracking_application("src-clip", vec!["id".into()], vec![], bad_options).is_err());
        assert!(build_tracking_application("src-clip", vec![], vec![], app.options).is_err());
    }

    #[test]
    fn decode_args_are_the_sequential_gray_shape() {
        let args = tracking_decode_args(Path::new("clip.mp4"), 1920, 1080);
        let joined: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            joined,
            vec![
                "-v", "error", "-protocol_whitelist", "file,pipe", "-i", "clip.mp4", "-vf",
                "scale=480:270", "-pix_fmt", "gray", "-f", "rawvideo", "-",
            ]
        );
        // Source dims already under the cap pass through unchanged.
        let args = tracking_decode_args(Path::new("clip.mp4"), 320, 240);
        assert!(args.iter().any(|a| a == "scale=320:240"));
    }

    #[test]
    fn gray_frame_constructors_validate() {
        assert!(GrayFrame::new(2, 2, vec![1.0, 2.0]).is_err());
        assert!(GrayFrame::from_rgba8(1, 1, &[255, 0, 0]).is_err());
        let red = GrayFrame::from_rgba8(1, 1, &[255, 0, 0, 255]).expect("red");
        assert!((red.data[0] - 76.245).abs() < 0.01);
        let gray = GrayFrame::from_gray_u8(2, 1, &[10, 20]).expect("gray");
        assert_eq!(gray.data, vec![10.0, 20.0]);
        assert_eq!(gray.sample_bilinear(0.5, 0.0), Some(15.0));
        assert_eq!(gray.sample_bilinear(2.0, 0.0), None);
    }

    #[test]
    fn sequential_runner_matches_translated_centre() {
        let prev = shifted_frame(0.0, 0.0);
        let cur = shifted_frame(3.0, -2.0);
        let result = run_sequential_tracking(
            vec![prev, cur].into_iter(),
            &grid_points(),
            &SequentialTrackingConfig::default(),
        )
        .expect("run");
        let s = result.samples[1];
        assert!(!s.lost);
        assert!((s.position.x - 123.0).abs() <= 1.0, "x {}", s.position.x);
        assert!((s.position.y - 118.0).abs() <= 1.0, "y {}", s.position.y);
        assert!((s.scale - 1.0).abs() <= 0.02);
        assert!(s.rotation_degrees.abs() <= 1.0);
        assert!(s.confidence > 0.7, "confidence {}", s.confidence);
    }

    /* ------------------- planar (T2667) test fixtures ------------------- */

    // Web planar-homography fixture truth (`planar-homography.test.ts:7`).
    const PLANAR_TRUTH: Homography = Homography([1.1, 0.12, 14.0, -0.08, 0.95, -6.0, 0.0004, -0.0002, 1.0]);

    fn planar_grid_points(n: usize) -> Vec<Point2> {
        let mut pts = Vec::new();
        for iy in 0..n {
            for ix in 0..n {
                pts.push(Point2::new(20.0 + ix as f32 * 31.0, 15.0 + iy as f32 * 27.0));
            }
        }
        pts
    }

    /// Warp a gray frame by a known homography via bilinear inverse
    /// mapping (dst pixel -> inverse-H -> src sample), background 25.
    fn warped_frame_by_homography(base: &GrayFrame, h: &Homography) -> GrayFrame {
        let inv = invert_homography(h).expect("pose inverts");
        let mut data = Vec::with_capacity(base.width as usize * base.height as usize);
        for y in 0..base.height {
            for x in 0..base.width {
                let src = apply_homography(&inv, Point2::new(x as f32, y as f32));
                data.push(bilinear_sample(base, src.x, src.y).unwrap_or(25.0));
            }
        }
        GrayFrame { width: base.width, height: base.height, data }
    }

    fn planar_max_corner_error(actual: &Quad, expected: &Quad) -> f32 {
        actual.iter().zip(expected.iter()).map(|(a, e)| a.distance_to(*e)).fold(0.0f32, f32::max)
    }

    #[test]
    fn planar_homography_recovers_truth_and_refuses_degenerate() {
        let grid = planar_grid_points(6);
        // Exact from 4 points.
        let four = [
            Point2::new(0.0, 0.0),
            Point2::new(100.0, 0.0),
            Point2::new(100.0, 80.0),
            Point2::new(0.0, 80.0),
        ];
        let pairs4: Vec<PointPair> =
            four.iter().map(|&p| PointPair { from: p, to: apply_homography(&PLANAR_TRUTH, p) }).collect();
        let h4 = estimate_homography(&pairs4).expect("exact 4-point fit");
        for &p in &grid {
            let (a, b) = (apply_homography(&h4, p), apply_homography(&PLANAR_TRUTH, p));
            assert!(a.distance_to(b) <= 0.01, "{p:?}: {a:?} vs {b:?}");
        }
        // Least squares over deterministically noisy points.
        let noisy: Vec<PointPair> = planar_grid_points(8)
            .iter()
            .enumerate()
            .map(|(i, &p)| {
                let q = apply_homography(&PLANAR_TRUTH, p);
                let off = ((i % 5) as f32 - 2.0) * 0.1;
                PointPair { from: p, to: Point2::new(q.x + off, q.y - off) }
            })
            .collect();
        let hls = estimate_homography(&noisy).expect("least-squares fit");
        for &p in &planar_grid_points(5) {
            let (a, b) = (apply_homography(&hls, p), apply_homography(&PLANAR_TRUTH, p));
            assert!(a.distance_to(b) <= 0.6, "{p:?}: {a:?} vs {b:?}");
        }
        // Inverse composes to identity; singular matrix refuses.
        let inv = invert_homography(&PLANAR_TRUTH).expect("invert truth");
        let id = multiply_homography(&PLANAR_TRUTH, &inv);
        for &p in &planar_grid_points(4) {
            assert!(apply_homography(&id, p).distance_to(p) <= 0.01);
        }
        assert!(invert_homography(&Homography([1.0, 2.0, 3.0, 2.0, 4.0, 6.0, 0.0, 0.0, 1.0])).is_none());
        // Degenerate: collinear, repeated and too-few inputs.
        let collinear: Vec<PointPair> = (0..5)
            .map(|i| PointPair {
                from: Point2::new(i as f32 * 10.0, i as f32 * 10.0),
                to: Point2::new(i as f32 * 20.0, i as f32 * 20.0),
            })
            .collect();
        assert!(estimate_homography(&collinear).is_none(), "collinear must refuse");
        let repeated: Vec<PointPair> =
            (0..6).map(|_| PointPair { from: Point2::new(5.0, 5.0), to: Point2::new(9.0, 9.0) }).collect();
        assert!(estimate_homography(&repeated).is_none(), "repeated must refuse");
        assert!(estimate_homography(&pairs4[..3]).is_none());
        // Quad helpers round-trip.
        let quad = [Point2::new(10.0, 10.0), Point2::new(50.0, 10.0), Point2::new(50.0, 40.0), Point2::new(10.0, 40.0)];
        assert_eq!(quad_area(&quad), 1200.0);
        assert!(is_convex_quad(&quad));
        assert!(!is_convex_quad(&[quad[0], quad[2], quad[1], quad[3]]));
        assert!(point_in_quad(&quad, Point2::new(25.0, 20.0)));
        assert!(!point_in_quad(&quad, Point2::new(90.0, 20.0)));
        let hq = homography_between_quads(&quad, &transform_quad(&PLANAR_TRUTH, &quad)).expect("quad H");
        assert!(apply_homography(&hq, quad[2]).distance_to(apply_homography(&PLANAR_TRUTH, quad[2])) <= 0.01);
        let sq = square_to_quad(&quad).expect("square to quad");
        assert!(apply_homography(&sq, Point2::new(1.0, 1.0)).distance_to(quad[2]) <= 0.01);
        assert_eq!(corners_to_quad(&quad_to_corners(&quad)), quad);
    }

    #[test]
    fn planar_ransac_rejects_outliers_deterministically() {
        let grid = planar_grid_points(9);
        let pairs: Vec<PointPair> = grid
            .iter()
            .enumerate()
            .map(|(i, &p)| {
                if i % 4 == 0 {
                    PointPair {
                        from: p,
                        to: Point2::new(((i * 37) % 400) as f32, ((i * 53) % 300) as f32),
                    }
                } else {
                    PointPair { from: p, to: apply_homography(&PLANAR_TRUTH, p) }
                }
            })
            .collect();
        let options = RansacHomographyOptions { threshold: 1.0, seed: 5, ..Default::default() };
        let r = ransac_homography(&pairs, &options).expect("ransac fit");
        // 21 of 81 are gross outliers; consensus must keep the rest.
        assert!(r.inlier_count >= 59, "inliers {}", r.inlier_count);
        assert!(r.rms_error < 0.05, "rms {}", r.rms_error);
        for &p in &planar_grid_points(5) {
            let (a, b) = (apply_homography(&r.homography, p), apply_homography(&PLANAR_TRUTH, p));
            assert!(a.distance_to(b) <= 0.05, "{p:?}: {a:?} vs {b:?}");
        }
        // Every flagged outlier really is far from the model.
        for (pair, &ok) in pairs.iter().zip(r.inliers.iter()) {
            let err = apply_homography(&r.homography, pair.from).distance_to(pair.to);
            assert_eq!(ok, err <= 1.0, "flag mismatch err {err}");
        }
        // Seeded determinism: identical inputs + seed, identical result.
        let again = ransac_homography(&pairs, &options).expect("second ransac");
        assert_eq!(r, again);
        // Seeded RNG sanity: in-range and seed-dependent.
        let mut a = seeded_random(7);
        let mut b = seeded_random(8);
        let (va, vb): (Vec<f64>, Vec<f64>) =
            ((0..8).map(|_| a.next_f64()).collect(), (0..8).map(|_| b.next_f64()).collect());
        assert!(va.iter().all(|v| *v >= 0.0 && *v < 1.0));
        assert_ne!(va, vb);
        // Too few / no consensus refuse.
        assert!(ransac_homography(&pairs[..3], &options).is_none());
        let noise_options = RansacHomographyOptions { threshold: 0.5, min_inliers: 61, ..options };
        assert!(ransac_homography(&pairs, &noise_options).is_none());
    }

    #[test]
    fn planar_runner_recovers_translation_and_perspective_warps() {
        let base = shifted_frame(0.0, 0.0);
        let anchor: Quad =
            [Point2::new(50.0, 50.0), Point2::new(205.0, 50.0), Point2::new(205.0, 190.0), Point2::new(50.0, 190.0)];
        let h1 = Homography([1.0, 0.0, 3.0, 0.0, 1.0, -2.0, 0.0002, -0.0001, 1.0]);
        let h2 = Homography([1.02, -0.02, 7.0, 0.03, 0.98, -4.0, 0.00035, -0.0002, 1.0]);
        let frames = vec![base.clone(), warped_frame_by_homography(&base, &h1), warped_frame_by_homography(&base, &h2)];
        let result = run_planar_tracking(frames.into_iter(), &anchor, &PlanarTrackingConfig::default())
            .expect("planar run over warped frames");
        assert_eq!(result.samples.len(), 3);
        assert_eq!(result.samples[0].corners, anchor);
        assert!(result.anchor_points.len() >= PLANAR_MIN_POINTS);
        for (sample, h) in result.samples.iter().zip([Homography::IDENTITY, h1, h2].iter()) {
            let truth = transform_quad(h, &anchor);
            let err = planar_max_corner_error(&sample.corners, &truth);
            assert!(err <= 2.0, "frame {} corner err {err}", sample.frame);
            assert!(!sample.lost, "frame {} must not be lost (conf {})", sample.frame, sample.confidence);
            assert!(sample.confidence > 0.5, "frame {} confidence {}", sample.frame, sample.confidence);
            // Winner homography reproduces the emitted corners.
            let via_h = transform_quad(&sample.homography.expect("H"), &anchor);
            assert!(planar_max_corner_error(&via_h, &sample.corners) <= 0.01);
        }
        // Degenerate anchor quads refuse before tracking.
        let collinear: Quad =
            [Point2::new(10.0, 10.0), Point2::new(60.0, 10.0), Point2::new(110.0, 10.0), Point2::new(160.0, 10.0)];
        assert!(run_planar_tracking(vec![base.clone()].into_iter(), &collinear, &PlanarTrackingConfig::default()).is_err());
        // Textureless surface refuses honestly.
        assert!(matches!(
            run_planar_tracking(vec![blank_frame(128.0)].into_iter(), &anchor, &PlanarTrackingConfig::default()),
            Err(TrackingError::UntexturedRegion)
        ));
    }

    #[test]
    fn planar_runner_holds_last_corners_when_surface_vanishes() {
        let base = shifted_frame(0.0, 0.0);
        let anchor: Quad =
            [Point2::new(50.0, 50.0), Point2::new(205.0, 50.0), Point2::new(205.0, 190.0), Point2::new(50.0, 190.0)];
        let h1 = Homography([1.0, 0.0, 3.0, 0.0, 1.0, -2.0, 0.0002, -0.0001, 1.0]);
        let h2 = Homography([1.0, 0.005, 6.0, -0.005, 1.0, -3.5, 0.00025, -0.00015, 1.0]);
        let frames = vec![
            base.clone(),
            warped_frame_by_homography(&base, &h1),
            blank_frame(90.0),
            warped_frame_by_homography(&base, &h2),
        ];
        let result = run_planar_tracking(frames.into_iter(), &anchor, &PlanarTrackingConfig::default())
            .expect("blank frame is a held sample, not an error");
        assert_eq!(result.samples.len(), 4);
        let (before, gone, back) = (result.samples[1], result.samples[2], result.samples[3]);
        assert!(!before.lost);
        assert!(gone.lost);
        assert_eq!(gone.status, PlanarStatus::Predicted);
        assert_eq!(gone.confidence, 0.0);
        assert_eq!(gone.corners, before.corners, "held corners equal last good");
        assert_eq!(result.lost_frames(), vec![2]);
        assert!(!back.lost, "re-acquires after the blank frame");
        let truth = transform_quad(&h2, &anchor);
        assert!(planar_max_corner_error(&back.corners, &truth) <= 2.5);
    }

    #[test]
    fn planar_storage_round_trips_web_shape() {
        // Web fixture shape from `PlanarTrackData` (planar-track.ts:314-328)
        // inside the envelope of planar-track-edit.ts:11.
        let fixture = r#"{
          "version": 1,
          "signature": "sig-planar",
          "data": {
            "version": 1,
            "trackId": "planar-clip-1-0-f",
            "clipId": "clip-1",
            "frameRate": 24.0,
            "anchorFrame": 0,
            "anchorCorners": [36.0, 36.0, 96.0, 36.0, 96.0, 96.0, 36.0, 96.0],
            "keyframes": [
              {"frame": 0, "corners": [36.0, 36.0, 96.0, 36.0, 96.0, 96.0, 36.0, 96.0]},
              {"frame": 2, "corners": [44.0, 32.0, 104.0, 32.0, 104.0, 92.0, 44.0, 92.0]}
            ],
            "confidence": [1.0, 0.0],
            "lostFrames": [2],
            "manualFrames": [],
            "stats": {"frames": 2, "elapsedMs": 12.0, "framesPerSecond": 166.5}
          }
        }"#;
        let parsed: PlanarTrackAnalysis = serde_json::from_str(fixture).expect("web fixture parses");
        validate_planar_track_analysis(&parsed).expect("web fixture validates");
        assert_eq!(parsed.data.anchor_corners[4], 96.0);
        assert_eq!(parsed.data.lost_frames, vec![2]);
        let text = serde_json::to_string(&parsed).expect("serialize");
        let reparsed: PlanarTrackAnalysis = serde_json::from_str(&text).expect("reparse");
        assert_eq!(parsed, reparsed);
        let value = serde_json::to_value(&parsed).expect("to value");
        assert_eq!(value["version"], 1);
        assert_eq!(value["data"]["keyframes"][1]["corners"][0], 44.0);
        assert_eq!(value["data"]["anchorFrame"], 0);
        // Interpolator matches web planarCornersAt (midpoint of 36->44, 36->32).
        let at = planar_corners_at(&parsed.data, 1.0).expect("at");
        assert!(!at.exact);
        assert_eq!(at.corners[0], 40.0);
        assert_eq!(at.corners[1], 34.0);
        assert_eq!(at.confidence, 0.0);
        assert!(planar_corners_at(&parsed.data, 2.0).expect("exact").exact);

        // Builder: analysis samples scaled x2 to source pixels, stored
        // under the web key and read back; signature gate works.
        let samples = vec![
            PlanarFrameSample {
                frame: 0,
                corners: [Point2::new(18.0, 18.0), Point2::new(48.0, 18.0), Point2::new(48.0, 48.0), Point2::new(18.0, 48.0)],
                confidence: 1.0,
                inliers: 100,
                status: PlanarStatus::Tracked,
                lost: false,
                homography: Some(Homography::IDENTITY),
                anchor_refit: false,
            },
            PlanarFrameSample {
                frame: 1,
                corners: [Point2::new(20.0, 17.0), Point2::new(50.0, 17.0), Point2::new(50.0, 47.0), Point2::new(20.0, 47.0)],
                confidence: 0.0,
                inliers: 0,
                status: PlanarStatus::Predicted,
                lost: true,
                homography: Some(Homography::IDENTITY),
                anchor_refit: false,
            },
        ];
        let built = build_planar_track_analysis(
            "planar-clip-1-0-f",
            "clip-1",
            "sig-built",
            24.0,
            0,
            &samples[0].corners,
            &samples,
            2.0,
            2.0,
            None,
        )
        .expect("build planar analysis");
        assert_eq!(built.data.keyframes[0].corners[2], 96.0);
        assert_eq!(built.data.keyframes[1].corners[0], 40.0);
        assert_eq!(built.data.lost_frames, vec![1]);
        assert_eq!(built.data.manual_frames, Vec::<i64>::new());
        let mut metadata = Value::Null;
        insert_planar_track_analysis(&mut metadata, &built).expect("insert");
        assert!(metadata[PLANAR_TRACKING_ANALYSIS_KEY].is_object());
        let read = get_planar_track_analysis(&metadata).expect("read back");
        assert_eq!(read, built);
        assert!(validate_planar_track_analysis_signature(&read, "clip-1", "sig-built"));
        assert!(!validate_planar_track_analysis_signature(&read, "clip-1", "stale"));
        assert!(!validate_planar_track_analysis_signature(&read, "other", "sig-built"));
    }

    #[test]
    fn planar_mask_application_builder_matches_web_mask_follow() {
        let samples = vec![
            PlanarMaskSample {
                time: 10.0,
                corners: [Point2::new(50.0, 25.0), Point2::new(150.0, 25.0), Point2::new(150.0, 75.0), Point2::new(50.0, 75.0)],
            },
            PlanarMaskSample {
                time: 10.5,
                corners: [Point2::new(60.0, 20.0), Point2::new(160.0, 20.0), Point2::new(160.0, 70.0), Point2::new(60.0, 70.0)],
            },
        ];
        let built = build_planar_mask_application("src-clip", "target-clip", "track-9", &samples, 200.0, 100.0, 1.0, false)
            .expect("mask application");
        let app = &built.application;
        assert_eq!(app.version, 1);
        assert_eq!(app.mode, Some(PlanarApplyMode::Mask));
        assert_eq!(planar_application_mode(app), PlanarApplyMode::Mask);
        assert_eq!(app.source_clip_id, "src-clip");
        assert_eq!(app.effect_id, "planar-pin-src-clip");
        assert!(!app.effect_created);
        assert_eq!(app.mask_id.as_deref(), Some("planar-mask-src-clip-target-clip"));
        assert_eq!(app.mask_created, Some(false));
        assert!(app.generated_ids.is_empty(), "web mask apps carry no generated keyframe ids");
        assert_eq!(app.replaced_keys, None);
        assert_eq!(app.options, PlanarApplyOptions { smoothing: 1.0, mode: Some(PlanarApplyMode::Mask) });
        // Mask value: drawn, target clip, linear keyframed quad paths
        // in composition fractions; smoothing radius 1 averages the
        // first sample with the second (50->60 gives 55 => 0.275).
        let mask = &built.mask;
        assert_eq!(mask.id, "planar-mask-src-clip-target-clip");
        assert_eq!(mask.clip_id, "target-clip");
        assert_eq!(mask.mask_type, "drawn");
        assert_eq!(mask.opacity, 1.0);
        assert!(!mask.inverted);
        assert_eq!(mask.keyframes.len(), 2);
        assert_eq!(mask.keyframes[0].id, "planar-mk-track-9-0");
        assert_eq!(mask.keyframes[0].time, 10.0);
        assert_eq!(mask.keyframes[0].easing, "linear");
        assert!(mask.keyframes[0].path.closed);
        assert_eq!(mask.keyframes[0].path.points.len(), 4);
        assert_eq!(mask.keyframes[0].path.points[0].x, 0.275);
        assert_eq!(mask.keyframes[0].path.points[0].y, 0.225);
        assert_eq!(mask.keyframes[0].path.points[2].x, 0.775);
        assert_eq!(mask.path, mask.keyframes[0].path);
        // Envelope round-trips through clip metadata (builder only:
        // nothing was inserted into any project/mask list).
        let mut metadata = serde_json::json!({"keep": true});
        insert_planar_application(&mut metadata, app).expect("insert application");
        let read = get_planar_application(&metadata).expect("read application");
        assert_eq!(read, *app);
        assert_eq!(metadata["workspacePlanarTrackApplication"]["mode"], serde_json::json!("mask"));
        assert_eq!(metadata["keep"], true);
        // Old-style application without mode defaults to corner-pin.
        let mut legacy = app.clone();
        legacy.mode = None;
        assert_eq!(planar_application_mode(&legacy), PlanarApplyMode::CornerPin);

        // From-data builder: times are base + frame/frameRate.
        let data_samples = vec![PlanarFrameSample {
            frame: 12,
            corners: [Point2::new(50.0, 25.0), Point2::new(150.0, 25.0), Point2::new(150.0, 75.0), Point2::new(50.0, 75.0)],
            confidence: 1.0,
            inliers: 10,
            status: PlanarStatus::Tracked,
            lost: false,
            homography: Some(Homography::IDENTITY),
            anchor_refit: false,
        }];
        let anchor = data_samples[0].corners;
        let analysis = build_planar_track_analysis("t-1", "src-clip", "sig", 24.0, 12, &anchor, &data_samples, 1.0, 1.0, None)
            .expect("analysis");
        let from_data = build_planar_mask_application_from_data(&analysis.data, "target-clip", 5.0, 200.0, 100.0, 0.0, true)
            .expect("mask from data");
        assert_eq!(from_data.mask.keyframes[0].time, 5.5);
        assert_eq!(from_data.application.mask_created, Some(true));
        assert_eq!(from_data.mask.keyframes[0].path.points[2].y, 0.75);
        // Refusals.
        assert!(build_planar_mask_application("", "t", "tr", &samples, 200.0, 100.0, 0.0, false).is_err());
        assert!(build_planar_mask_application("s", "t", "tr", &[], 200.0, 100.0, 0.0, false).is_err());
        assert!(build_planar_mask_application("s", "t", "tr", &samples, 0.0, 100.0, 0.0, false).is_err());
    }

    // --- T2680 apply materialization fixtures ---
    // Canvas 1000x1000, source/display 100x100, anchor (0.5, 0.5),
    // contain fit => fitted 1000x1000, so a source point (x, y) with
    // an identity source transform projects to canvas
    // (500 + (x-50)*10, 500 + (y-50)*10) on the 10 fps fixtures.

    fn tracking_mat_transform(
        position_x: f64,
        position_y: f64,
        scale_x: f64,
        scale_y: f64,
        rotation: f64,
    ) -> Transform {
        let mut transform = Transform::default();
        transform.position.x = position_x;
        transform.position.y = position_y;
        transform.scale.x = scale_x;
        transform.scale.y = scale_y;
        transform.rotation = rotation;
        transform
    }

    fn tracking_mat_keyframe(id: &str, time: f64, property: &str, value: f64) -> Keyframe {
        Keyframe {
            id: id.to_string(),
            time,
            property: property.to_string(),
            value: serde_json::json!(value),
            easing: "linear".to_string(),
            bezier_handles: None,
            roving: None,
            interpolation_in: None,
            interpolation_out: None,
            spatial_mode: None,
            spatial_in: None,
            spatial_out: None,
            extra: BTreeMap::new(),
        }
    }

    fn tracking_mat_tk(frame: i64, x: f64, y: f64) -> TrackingKeyframe {
        TrackingKeyframe {
            frame,
            position: TrackingPosition { x, y },
            scale: None,
            rotation: None,
        }
    }

    fn tracking_mat_tk_sr(frame: i64, x: f64, y: f64, scale: f64, rotation: f64) -> TrackingKeyframe {
        let mut key = tracking_mat_tk(frame, x, y);
        key.scale = Some(scale);
        key.rotation = Some(rotation);
        key
    }

    fn tracking_mat_data(keyframes: Vec<TrackingKeyframe>, lost_frames: Vec<i64>) -> TrackingData {
        let count = keyframes.len();
        TrackingData {
            track_id: "track-1".to_string(),
            clip_id: "src-1".to_string(),
            keyframes,
            confidence: vec![1.0; count],
            lost_frames,
            region: TrackingRegion { x: 0.0, y: 0.0, width: 10.0, height: 10.0 },
            frame_rate: 10.0,
            states: Vec::new(),
            manual_frames: Vec::new(),
            stats: None,
        }
    }

    fn tracking_mat_options(
        mode: MotionTrackingApplyMode,
        apply_scale: bool,
        apply_rotation: bool,
        smoothing: f64,
    ) -> MotionTrackingApplyOptions {
        MotionTrackingApplyOptions {
            offset: TrackingPosition { x: 0.0, y: 0.0 },
            apply_scale,
            apply_rotation,
            smoothing,
            mode,
        }
    }

    fn tracking_mat_params<'a>(
        source_transform: &'a Transform,
        source_keyframes: &'a [Keyframe],
        target_transform: &'a Transform,
        target_keyframes: &'a [Keyframe],
        options: MotionTrackingApplyOptions,
    ) -> TrackingMaterializationParams<'a> {
        TrackingMaterializationParams {
            canvas_width: 1000.0,
            canvas_height: 1000.0,
            source_width: 100.0,
            source_height: 100.0,
            source_display_width: 100.0,
            source_display_height: 100.0,
            source_start_time: 0.0,
            source_duration: 10.0,
            source_transform,
            source_keyframes,
            target_start_time: 0.0,
            target_duration: 10.0,
            target_transform,
            target_keyframes,
            target_prior_application: None,
            target_normalized: false,
            options,
        }
    }

    fn tracking_mat_values(keys: &[Keyframe], property: &str) -> Vec<(f64, f64)> {
        keys.iter()
            .filter(|key| key.property == property)
            .map(|key| (key.time, key.value.as_f64().expect("numeric channel value")))
            .collect()
    }

    fn tracking_mat_assert_close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-9, "expected {expected}, got {actual}");
    }

    #[test]
    fn materialize_tracking_translation_follow_and_pin_exact() {
        let source = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 0.0);
        // Non-zero target base: follow must add it, pin must ignore it.
        let target = tracking_mat_transform(5.0, -3.0, 1.0, 1.0, 0.0);
        let data = tracking_mat_data(
            vec![
                tracking_mat_tk(0, 60.0, 50.0),
                tracking_mat_tk(10, 70.0, 60.0),
                tracking_mat_tk(20, 80.0, 50.0),
            ],
            vec![],
        );
        let params = tracking_mat_params(
            &source,
            &[],
            &target,
            &[],
            tracking_mat_options(MotionTrackingApplyMode::Follow, false, false, 0.0),
        );
        let keys = materialize_tracking_keyframes(&data, &params).expect("follow materialize");
        assert!(keys
            .iter()
            .all(|key| key.property == "position.x" || key.property == "position.y"));
        assert!(keys.iter().all(|key| key.easing == "linear"));
        // Anchor (60,50) -> canvas (600,500). Deltas: (0,0), (100,100),
        // (200,0), and the overlap-end endpoint repeats the last point
        // at t=10. position.x is time-linear, so compaction drops the
        // t=1 key (web compactLinearKeys); position.y is not collinear.
        assert_eq!(
            tracking_mat_values(&keys, "position.x"),
            vec![(0.0, 5.0), (2.0, 205.0), (10.0, 205.0)]
        );
        assert_eq!(
            tracking_mat_values(&keys, "position.y"),
            vec![(0.0, -3.0), (1.0, 97.0), (2.0, -3.0), (10.0, -3.0)]
        );

        let mut pin_options =
            tracking_mat_options(MotionTrackingApplyMode::Pin, false, false, 0.0);
        pin_options.offset = TrackingPosition { x: 10.0, y: 20.0 };
        let pin_params = tracking_mat_params(&source, &[], &target, &[], pin_options);
        let pin_keys = materialize_tracking_keyframes(&data, &pin_params).expect("pin materialize");
        // Pin: point - canvasCentre + offset, base transform ignored:
        // (600,500)->(110,20), (700,600)->(210,120), (800,500)->(310,20).
        assert_eq!(
            tracking_mat_values(&pin_keys, "position.x"),
            vec![(0.0, 110.0), (2.0, 310.0), (10.0, 310.0)]
        );
        assert_eq!(
            tracking_mat_values(&pin_keys, "position.y"),
            vec![(0.0, 20.0), (1.0, 120.0), (2.0, 20.0), (10.0, 20.0)]
        );
    }

    #[test]
    fn materialize_tracking_scale_rotation_gating_and_source_scale_ratio() {
        let source = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 0.0);
        let target = tracking_mat_transform(5.0, -3.0, 2.0, 3.0, 5.0);
        // Source animated scale.x 1 -> 2 over [0,2]s: the web ratio
        // pointTransform.scale.x / anchorTransform.scale.x is 1.5 at
        // t=1 and 2 at t=2 (anchor at t=0 is 1).
        let source_keys = vec![
            tracking_mat_keyframe("src-scale-0", 0.0, "scale.x", 1.0),
            tracking_mat_keyframe("src-scale-2", 2.0, "scale.x", 2.0),
        ];
        let data = tracking_mat_data(
            vec![
                tracking_mat_tk_sr(0, 60.0, 50.0, 1.0, 0.0),
                tracking_mat_tk_sr(10, 70.0, 60.0, 1.0, 10.0),
                tracking_mat_tk_sr(20, 80.0, 50.0, 2.0, 30.0),
            ],
            vec![],
        );

        let scale_params = tracking_mat_params(
            &source,
            &source_keys,
            &target,
            &[],
            tracking_mat_options(MotionTrackingApplyMode::Follow, true, false, 0.0),
        );
        let scale_keys =
            materialize_tracking_keyframes(&data, &scale_params).expect("scale materialize");
        // scale.x = base 2 * (sample/first) * sourceRatio:
        // t0: 2*1*1=2, t1: 2*1*1.5=3, t2: 2*2*2=8, endpoint t10: 8.
        assert_eq!(
            tracking_mat_values(&scale_keys, "scale.x"),
            vec![(0.0, 2.0), (1.0, 3.0), (2.0, 8.0), (10.0, 8.0)]
        );
        // scale.y has no source animation (ratio 1): 3 * sampleScale.
        assert_eq!(
            tracking_mat_values(&scale_keys, "scale.y"),
            vec![(0.0, 3.0), (1.0, 3.0), (2.0, 6.0), (10.0, 6.0)]
        );
        assert!(tracking_mat_values(&scale_keys, "rotation").is_empty());

        let rotation_params = tracking_mat_params(
            &source,
            &source_keys,
            &target,
            &[],
            tracking_mat_options(MotionTrackingApplyMode::Follow, false, true, 0.0),
        );
        let rotation_keys =
            materialize_tracking_keyframes(&data, &rotation_params).expect("rotation materialize");
        // rotation = base 5 + (sampleRotation - firstRotation 0), the
        // static source rotation contributing no delta.
        assert_eq!(
            tracking_mat_values(&rotation_keys, "rotation"),
            vec![(0.0, 5.0), (1.0, 15.0), (2.0, 35.0), (10.0, 35.0)]
        );
        assert!(tracking_mat_values(&rotation_keys, "scale.x").is_empty());
        assert!(tracking_mat_values(&rotation_keys, "scale.y").is_empty());
    }

    #[test]
    fn materialize_tracking_smoothing_radius_averages_positions() {
        let source = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 0.0);
        let target = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 0.0);
        let data = tracking_mat_data(
            vec![
                tracking_mat_tk(0, 50.0, 50.0),
                tracking_mat_tk(1, 60.0, 50.0),
                tracking_mat_tk(2, 90.0, 50.0),
            ],
            vec![],
        );
        let mut params = tracking_mat_params(
            &source,
            &[],
            &target,
            &[],
            tracking_mat_options(MotionTrackingApplyMode::Follow, false, false, 1.0),
        );
        params.source_duration = 0.2;
        params.target_duration = 0.2;
        let keys = materialize_tracking_keyframes(&data, &params).expect("smoothing materialize");
        // Radius-1 windows: x = (50+60)/2=55, (50+60+90)/3, (60+90)/2=75.
        // Follow deltas from the smoothed anchor (55 -> canvas 550):
        // 0, (200/3 - 55)*10 = 350/3, (75-55)*10 = 200. Without
        // smoothing they would be 0, 100, 400.
        let xs = tracking_mat_values(&keys, "position.x");
        assert_eq!(xs.len(), 3);
        tracking_mat_assert_close(xs[0].0, 0.0);
        tracking_mat_assert_close(xs[0].1, 0.0);
        tracking_mat_assert_close(xs[1].0, 0.1);
        tracking_mat_assert_close(xs[1].1, 350.0 / 3.0);
        tracking_mat_assert_close(xs[2].0, 0.2);
        tracking_mat_assert_close(xs[2].1, 200.0);
    }

    #[test]
    fn materialize_tracking_lost_frames_interpolated_through_per_web() {
        // Web computeApplication never reads lostFrames/confidence
        // (motion-tracking-edit.ts:31-35 shape checks only): the
        // stored (held) sample at a lost frame flows through
        // smoothing/interpolation/selection like any other sample.
        let source = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 0.0);
        let target = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 0.0);
        let data = tracking_mat_data(
            vec![
                tracking_mat_tk(0, 50.0, 50.0),
                tracking_mat_tk(1, 60.0, 60.0),
                tracking_mat_tk(2, 80.0, 50.0),
            ],
            vec![1],
        );
        let mut params = tracking_mat_params(
            &source,
            &[],
            &target,
            &[],
            tracking_mat_options(MotionTrackingApplyMode::Follow, false, false, 0.0),
        );
        params.source_duration = 0.2;
        params.target_duration = 0.2;
        let keys = materialize_tracking_keyframes(&data, &params).expect("lost materialize");
        let ys = tracking_mat_values(&keys, "position.y");
        assert_eq!(ys.len(), 3, "lost-frame sample must not be skipped: {ys:?}");
        tracking_mat_assert_close(ys[1].0, 0.1);
        tracking_mat_assert_close(ys[1].1, 100.0);
        let xs = tracking_mat_values(&keys, "position.x");
        tracking_mat_assert_close(xs[2].0, 0.2);
        tracking_mat_assert_close(xs[2].1, 300.0);
    }

    #[test]
    fn materialize_tracking_partial_overlap_endpoints_and_target_local_times() {
        let source = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 0.0);
        let target = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 0.0);
        let data = tracking_mat_data(
            vec![
                tracking_mat_tk(0, 50.0, 50.0),
                tracking_mat_tk(50, 60.0, 50.0),
                tracking_mat_tk(75, 60.0, 60.0),
                tracking_mat_tk(100, 80.0, 50.0),
            ],
            vec![],
        );
        let mut params = tracking_mat_params(
            &source,
            &[],
            &target,
            &[],
            tracking_mat_options(MotionTrackingApplyMode::Follow, false, false, 0.0),
        );
        params.source_start_time = 10.0;
        params.source_duration = 10.0;
        params.target_start_time = 15.0;
        params.target_duration = 10.0;
        let keys = materialize_tracking_keyframes(&data, &params).expect("overlap materialize");
        // Overlap [15,20]: endpoints atTime(5s/10s source-local) land
        // exactly on frames 50/100; frame 75 is the only interior
        // sample. Generated times are target-local: 0, 2.5, 5.
        assert_eq!(
            tracking_mat_values(&keys, "position.x"),
            vec![(0.0, 0.0), (2.5, 0.0), (5.0, 200.0)]
        );
        assert_eq!(
            tracking_mat_values(&keys, "position.y"),
            vec![(0.0, 0.0), (2.5, 100.0), (5.0, 0.0)]
        );
    }

    #[test]
    fn materialize_tracking_application_replaced_keys_and_merged() {
        let source = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 0.0);
        let target = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 0.0);
        let target_keys = vec![
            tracking_mat_keyframe("tracking-track-1-position.x-0", 0.7, "position.x", 555.0),
            tracking_mat_keyframe("authored-pos", 0.5, "position.x", 999.0),
            tracking_mat_keyframe("authored-pos-out", 20.0, "position.x", 7.0),
            tracking_mat_keyframe("authored-rot", 0.5, "rotation", 45.0),
            tracking_mat_keyframe("authored-opacity", 0.5, "opacity", 0.5),
        ];
        let old = tracking_mat_keyframe("authored-old", 0.25, "position.x", 111.0);
        let prior = MotionTrackingApplication {
            version: 1,
            source_clip_id: "src-1".to_string(),
            generated_ids: vec!["tracking-track-1-position.x-0".to_string()],
            replaced_keys: vec![serde_json::to_value(&old).expect("old key json")],
            options: tracking_mat_options(MotionTrackingApplyMode::Follow, false, false, 0.0),
        };
        let data = tracking_mat_data(
            vec![tracking_mat_tk(0, 60.0, 50.0), tracking_mat_tk(10, 70.0, 50.0)],
            vec![],
        );
        let mut params = tracking_mat_params(
            &source,
            &[],
            &target,
            &target_keys,
            tracking_mat_options(MotionTrackingApplyMode::Follow, false, false, 0.0),
        );
        params.target_prior_application = Some(&prior);
        let built = materialize_tracking_application(&data, &params).expect("materialize application");
        // originalKeys strips the prior generated key (555) and
        // restores authored-old; the in-window controlled keys among
        // the originals (authored-pos, authored-old) are replaced.
        let replaced_ids: Vec<&str> = built
            .application
            .replaced_keys
            .iter()
            .map(|value| value["id"].as_str().expect("replaced id"))
            .collect();
        assert_eq!(replaced_ids, vec!["authored-pos", "authored-old"]);
        assert_eq!(built.application.source_clip_id, "src-1");
        let generated_ids: Vec<String> =
            built.generated_keyframes.iter().map(|key| key.id.clone()).collect();
        assert_eq!(built.application.generated_ids, generated_ids);
        // Merged = surviving originals (out-of-window / uncontrolled)
        // followed by the generated keys (web :199-200).
        let merged_ids: Vec<&str> =
            built.merged_keyframes.iter().map(|key| key.id.as_str()).collect();
        assert_eq!(merged_ids[..3], ["authored-pos-out", "authored-rot", "authored-opacity"][..]);
        let generated_id_refs: Vec<&str> =
            built.generated_keyframes.iter().map(|key| key.id.as_str()).collect();
        assert_eq!(merged_ids[3..], generated_id_refs[..]);
        for gone in ["authored-pos", "authored-old"] {
            assert!(!merged_ids.contains(&gone), "{gone} must not survive the merge");
        }
        // The first generated id legitimately reappears: generated
        // keys remint deterministically (`tracking-{track}-{prop}-{i}`),
        // so id-string survival is not replacement failure — the old
        // generated VALUE/TIME must be gone instead (asserted via the
        // merged_ids[3..] == generated equality above plus value checks
        // in the materialization goldens).
        assert!(merged_ids.contains(&"tracking-track-1-position.x-0"));
    }

    #[test]
    fn project_tracked_point_rotation_and_canvas_fit_match_web() {
        let rotated = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 90.0);
        let point = project_tracked_point(
            1000.0,
            1000.0,
            100.0,
            100.0,
            100.0,
            100.0,
            &rotated,
            TrackingPosition { x: 60.0, y: 50.0 },
        );
        // Local (100, 0) rotated +90deg (web clockwise degrees):
        // canvas (500, 600).
        tracking_mat_assert_close(point.x, 500.0);
        tracking_mat_assert_close(point.y, 600.0);
        assert_eq!(resolve_canvas_fit_dimensions(Some("stretch"), 100.0, 100.0, 1000.0, 800.0), (1000.0, 800.0));
        assert_eq!(resolve_canvas_fit_dimensions(None, 100.0, 200.0, 1000.0, 1000.0), (500.0, 1000.0));
        assert_eq!(resolve_canvas_fit_dimensions(Some("cover"), 100.0, 200.0, 1000.0, 1000.0), (1000.0, 2000.0));
        assert_eq!(resolve_canvas_fit_dimensions(Some("none"), 0.0, 200.0, 1000.0, 800.0), (1000.0, 800.0));
        assert_eq!(tracking_display_size(720.0, 480.0, 40.0 / 33.0), (872.0, 480.0));
        assert_eq!(tracking_display_size(720.0, 480.0, 1.0), (720.0, 480.0));
    }

    #[test]
    fn materialize_tracking_refusals() {
        let source = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 0.0);
        let target = tracking_mat_transform(0.0, 0.0, 1.0, 1.0, 0.0);
        let params = tracking_mat_params(
            &source,
            &[],
            &target,
            &[],
            tracking_mat_options(MotionTrackingApplyMode::Follow, false, false, 0.0),
        );
        let empty = tracking_mat_data(vec![], vec![]);
        let error = materialize_tracking_keyframes(&empty, &params).expect_err("empty path");
        assert!(error.to_string().contains("empty"), "{error}");

        let data = tracking_mat_data(vec![tracking_mat_tk(0, 50.0, 50.0)], vec![]);
        let mut bad_smoothing = tracking_mat_params(
            &source,
            &[],
            &target,
            &[],
            tracking_mat_options(MotionTrackingApplyMode::Follow, false, false, 0.0),
        );
        bad_smoothing.options.smoothing = 99.0;
        let error = materialize_tracking_keyframes(&data, &bad_smoothing).expect_err("smoothing range");
        assert!(error.to_string().contains("valid tracking options"), "{error}");

        let mut disjoint = tracking_mat_params(
            &source,
            &[],
            &target,
            &[],
            tracking_mat_options(MotionTrackingApplyMode::Follow, false, false, 0.0),
        );
        disjoint.target_start_time = 100.0;
        let error = materialize_tracking_keyframes(&data, &disjoint).expect_err("no overlap");
        assert!(error.to_string().contains("do not overlap"), "{error}");
    }

    // --- T2762 warp analysis fixtures ---
    // W=384 (web analysis width, `analysis-job.ts:13`) x H=270.
    // Helpers rebuild homographies / points from tuples via the web
    // estimator's own `warpPoint` model (`motion-estimate.ts:99-107`,
    // centre `W/2-0.5, H/2-0.5`), so recovery assertions are golden
    // against that model, not against the decomposition's algebra.

    fn warp_test_homography_from_tuple(tuple: [f64; 8], width: u32, height: u32) -> [f64; 9] {
        let wf = width as f64;
        let hf = height as f64;
        let half_w = wf / 2.0;
        let cx = wf / 2.0 - 0.5;
        let cy = hf / 2.0 - 0.5;
        let scale = tuple[3].exp();
        let c = scale * tuple[2].cos();
        let s = scale * tuple[2].sin();
        // Centred homography: shear enters the affine numerator
        // (`motion-estimate.ts:105-106`), i.e. -s + shearX/H and
        // c + shearY/H; perspective row is px/halfW, py/halfW.
        let hc = Homography([
            c,
            -s + tuple[6] / hf,
            tuple[0],
            s,
            c + tuple[7] / hf,
            tuple[1],
            tuple[4] / half_w,
            tuple[5] / half_w,
            1.0,
        ]);
        let to_centre = Homography([1.0, 0.0, cx, 0.0, 1.0, cy, 0.0, 0.0, 1.0]);
        let from_centre = Homography([1.0, 0.0, -cx, 0.0, 1.0, -cy, 0.0, 0.0, 1.0]);
        multiply_homography(&to_centre, &multiply_homography(&hc, &from_centre)).0
    }

    fn warp_test_apply_tuple(tuple: [f64; 8], x: f64, y: f64, width: u32, height: u32) -> (f64, f64) {
        let wf = width as f64;
        let hf = height as f64;
        let half_w = wf / 2.0;
        let cx = wf / 2.0 - 0.5;
        let cy = hf / 2.0 - 0.5;
        let a = tuple[3].exp();
        let c = a * tuple[2].cos();
        let s = a * tuple[2].sin();
        let xc = x - cx;
        let yc = y - cy;
        let den = 1.0 + (tuple[4] * xc + tuple[5] * yc) / half_w;
        (
            (c * xc - s * yc + tuple[0] + tuple[6] * yc / hf) / den + cx,
            (s * xc + c * yc + tuple[1] + tuple[7] * yc / hf) / den + cy,
        )
    }

    fn warp_test_assert_tuple_close(actual: [f64; 8], expected: [f64; 8], tol: f64) {
        for i in 0..8 {
            assert!(
                (actual[i] - expected[i]).abs() <= tol,
                "component {i}: expected {}, got {} (tol {tol})",
                expected[i],
                actual[i]
            );
        }
    }

    #[test]
    fn warp_decompose_identity_is_zero_tuple() {
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        assert_eq!(
            decompose_homography_motion(identity, 384, 270),
            Some(WARP_ZERO_MOTION)
        );
        // Overall homography scale must not matter.
        let scaled = [2.5, 0.0, 0.0, 0.0, 2.5, 0.0, 0.0, 0.0, 2.5];
        assert_eq!(
            decompose_homography_motion(scaled, 384, 270),
            Some(WARP_ZERO_MOTION)
        );
    }

    #[test]
    fn warp_decompose_pure_translation_is_picture_motion() {
        // H maps prev -> curr: the picture moves (+3, -2), so the
        // stored tuple is (+3, -2) (camera motion would be negated).
        let h = [1.0, 0.0, 3.0, 0.0, 1.0, -2.0, 0.0, 0.0, 1.0];
        let tuple = decompose_homography_motion(h, 384, 270).expect("translation decomposes");
        warp_test_assert_tuple_close(tuple, [3.0, -2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 1e-9);
    }

    #[test]
    fn warp_decompose_small_rotation_and_scale_about_centre() {
        // Rotation/scale about the estimator centre: dx/dy stay 0
        // (centre displacement), where the raw translation column
        // h[2], h[5] would report a large spurious translation.
        let rotation = warp_test_homography_from_tuple(
            [0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 0.0, 0.0],
            384,
            270,
        );
        let tuple = decompose_homography_motion(rotation, 384, 270).expect("rotation decomposes");
        warp_test_assert_tuple_close(tuple, [0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 0.0, 0.0], 1e-9);

        let scale = warp_test_homography_from_tuple(
            [1.0, -1.0, 0.0, -0.07, 0.0, 0.0, 0.0, 0.0],
            384,
            270,
        );
        let tuple = decompose_homography_motion(scale, 384, 270).expect("scale decomposes");
        warp_test_assert_tuple_close(tuple, [1.0, -1.0, 0.0, -0.07, 0.0, 0.0, 0.0, 0.0], 1e-9);
    }

    #[test]
    fn warp_decompose_rotation_90deg_exceeds_web_bound() {
        // 90deg = 1.57 rad is far outside the web estimator's
        // |rotation| <= 0.4 acceptance (`motion-estimate.ts:249`):
        // the estimator rejects such a fit wholesale (ZERO_MOTION),
        // so decomposition returns None (series maps it to zero).
        let quarter_turn = warp_test_homography_from_tuple(
            [0.0, 0.0, std::f64::consts::FRAC_PI_2, 0.0, 0.0, 0.0, 0.0, 0.0],
            384,
            270,
        );
        assert_eq!(decompose_homography_motion(quarter_turn, 384, 270), None);
    }

    #[test]
    fn warp_perspective_decomposition_round_trips() {
        let truth = [3.4, -2.2, 0.02, 0.015, 0.05, -0.03, 0.0, 0.0];
        let h = warp_test_homography_from_tuple(truth, 384, 270);
        let recovered = decompose_homography_motion(h, 384, 270).expect("perspective decomposes");
        warp_test_assert_tuple_close(recovered, truth, 1e-9);

        // An unnormalised (scaled) copy of the same homography
        // decomposes identically (the wC normalisation is
        // scale-free).
        let mut scaled = [0.0f64; 9];
        for i in 0..9 {
            scaled[i] = h[i] * 2.5;
        }
        let recovered_scaled =
            decompose_homography_motion(scaled, 384, 270).expect("scaled perspective decomposes");
        warp_test_assert_tuple_close(recovered_scaled, truth, 1e-7);

        // Recompose: the tuple's web point map and the homography
        // agree on sample points (corners + centre + interior).
        let homography = Homography(h);
        for &(x, y) in &[
            (0.0, 0.0),
            (191.5, 134.5),
            (383.0, 269.0),
            (50.0, 200.0),
            (300.0, 40.0),
        ] {
            let via_h = apply_homography(&homography, Point2::new(x as f32, y as f32));
            let via_tuple = warp_test_apply_tuple(recovered, x, y, 384, 270);
            let err = (via_h.x as f64 - via_tuple.0).hypot(via_h.y as f64 - via_tuple.1);
            assert!(err < 1e-3, "point ({x}, {y}): recompose error {err}");
        }
    }

    #[test]
    fn warp_decompose_rejects_out_of_bounds_and_degenerate() {
        // |dx| beyond 0.3 * width (115.2 at 384): web rejects.
        let big_dx = [1.0, 0.0, 116.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        assert_eq!(decompose_homography_motion(big_dx, 384, 270), None);
        // dy is bounded against the width too (web `limit`, both
        // axes): dy = 100 is inside the width bound (115.2) but
        // outside a height bound (81), pinning the web quirk.
        let dy_100 = [1.0, 0.0, 0.0, 0.0, 1.0, 100.0, 0.0, 0.0, 1.0];
        let tuple = decompose_homography_motion(dy_100, 384, 270).expect("dy uses width limit");
        assert!((tuple[1] - 100.0).abs() <= 1e-9, "dy {}", tuple[1]);

        // |logScale| beyond 0.3: web rejects.
        let big_scale = warp_test_homography_from_tuple(
            [0.0, 0.0, 0.0, 0.31, 0.0, 0.0, 0.0, 0.0],
            384,
            270,
        );
        assert_eq!(decompose_homography_motion(big_scale, 384, 270), None);

        // Non-finite entry, zero dimensions, zero homography.
        let mut nan_h = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        nan_h[0] = f64::NAN;
        assert_eq!(decompose_homography_motion(nan_h, 384, 270), None);
        assert_eq!(
            decompose_homography_motion([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], 0, 270),
            None
        );
        assert_eq!(decompose_homography_motion([0.0; 9], 384, 270), None);
    }

    #[test]
    fn warp_shear_regression_recovers_residual_shear() {
        let truth = [2.0, -1.0, 0.01, 0.005, 0.02, -0.01, 4.0, -3.0];
        let mut model = truth;
        model[6] = 0.0;
        model[7] = 0.0;
        let pairs_for = |tuple: [f64; 8]| -> Vec<PointPair> {
            let mut pairs = Vec::new();
            for &y in &[15.0f64, 80.0, 150.0, 250.0] {
                for &x in &[20.0f64, 100.0, 200.0, 340.0] {
                    let q = warp_test_apply_tuple(tuple, x, y, 384, 270);
                    pairs.push(PointPair {
                        from: Point2::new(x as f32, y as f32),
                        to: Point2::new(q.0 as f32, q.1 as f32),
                    });
                }
            }
            pairs
        };
        let shear = warp_shear_from_inlier_residuals(&pairs_for(truth), model, 384, 270);
        assert!((shear[0] - 4.0).abs() < 1e-3, "shearX {}", shear[0]);
        assert!((shear[1] + 3.0).abs() < 1e-3, "shearY {}", shear[1]);

        // Web clamp: 0.1 * width = 38.4.
        let extreme = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 100.0, -100.0];
        let mut extreme_model = extreme;
        extreme_model[6] = 0.0;
        extreme_model[7] = 0.0;
        let clamped = warp_shear_from_inlier_residuals(&pairs_for(extreme), extreme_model, 384, 270);
        assert!((clamped[0] - 38.4).abs() < 1e-3, "clamped shearX {}", clamped[0]);
        assert!((clamped[1] + 38.4).abs() < 1e-3, "clamped shearY {}", clamped[1]);

        // Degenerate inputs read as no shear.
        assert_eq!(warp_shear_from_inlier_residuals(&[], model, 384, 270), [0.0, 0.0]);
        let one = pairs_for(truth);
        assert_eq!(
            warp_shear_from_inlier_residuals(&one[..1], model, 384, 270),
            [0.0, 0.0]
        );
    }

    #[test]
    fn warp_series_aligns_to_analysed_frames_with_zero_gaps() {
        let h_trans = |dx: f64, dy: f64| [1.0, 0.0, dx, 0.0, 1.0, dy, 0.0, 0.0, 1.0];
        let mut bad = h_trans(0.0, 0.0);
        bad[0] = f64::NAN;
        // Out of order, a duplicate (later wins), a gap at frame 3,
        // an invalid entry at frame 5, and a frame-0 entry (ignored:
        // frame 0 is always the zero seed).
        let entries: Vec<(u32, [f64; 9])> = vec![
            (4, h_trans(5.0, 0.0)),
            (0, h_trans(7.0, 7.0)),
            (1, h_trans(3.0, -2.0)),
            (2, h_trans(-1.0, 2.0)),
            (2, h_trans(9.0, 9.0)),
            (5, bad),
        ];
        let series = build_warp_motion_series(&entries, 384, 270);
        assert_eq!(series.len(), 6);
        assert_eq!(series[0], WARP_ZERO_MOTION);
        warp_test_assert_tuple_close(series[1], [3.0, -2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 1e-9);
        warp_test_assert_tuple_close(series[2], [9.0, 9.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 1e-9);
        assert_eq!(series[3], WARP_ZERO_MOTION, "gap at frame 3 must zero-fill");
        warp_test_assert_tuple_close(series[4], [5.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 1e-9);
        assert_eq!(series[5], WARP_ZERO_MOTION, "invalid entry must zero-fill");
        assert_eq!(series.len() * WARP_FRAME_STRIDE, 48);

        assert!(build_warp_motion_series(&[], 384, 270).is_empty());
    }

    #[test]
    fn warp_assembled_value_passes_inspector_gate() {
        let motion = vec![
            WARP_ZERO_MOTION,
            [1.234567, -2.0, 0.02, 0.015, 0.05, -0.03, 0.0, 0.0],
        ];
        let value = assemble_warp_analysis_value(&motion, 30.0, 1.5, 384, 270, 0.75);
        // Cross-module gate: inspector -> tracking is the existing
        // dependency direction, so this test-only back-reference
        // pins the two mirrors of the web shape together.
        assert_eq!(WARP_ANALYSIS_VERSION, crate::inspector::WARP_ANALYSIS_VERSION);
        assert!(crate::inspector::warp_analysis_is_valid(&value), "value: {value}");
        assert_eq!(value["version"].as_u64(), Some(4));
        assert_eq!(value["fps"].as_f64(), Some(30.0));
        assert_eq!(value["startTime"].as_f64(), Some(1.5));
        assert_eq!(value["frameCount"].as_u64(), Some(2));
        assert_eq!(value["width"].as_u64(), Some(384));
        assert_eq!(value["height"].as_u64(), Some(270));
        assert_eq!(value["confidence"].as_f64(), Some(0.75));
        let flat = value["motion"].as_array().expect("motion array");
        assert_eq!(flat.len(), 2 * WARP_FRAME_STRIDE);
        // Web rounding to 1e-4 at store time.
        let first_dx = flat[WARP_FRAME_STRIDE].as_f64().expect("numeric motion");
        assert!((first_dx - 1.2346).abs() < 1e-12, "rounded dx {first_dx}");

        // Confidence clamps into 0..=1; empty series fails the gate
        // (frameCount 0), matching web's at-least-one-frame shape.
        let clamped = assemble_warp_analysis_value(&motion, 30.0, 0.0, 384, 270, 2.0);
        assert_eq!(clamped["confidence"].as_f64(), Some(1.0));
        let empty = assemble_warp_analysis_value(&[], 30.0, 0.0, 384, 270, 1.0);
        assert_eq!(empty["frameCount"].as_u64(), Some(0));
        assert!(!crate::inspector::warp_analysis_is_valid(&empty));
    }

    /* ------------------- T2783 golden warp chain (T2762 STOP5) -------------------
     * Full LK -> RANSAC -> decompose chain on synthetic frames with
     * known motion, mirroring the app warp worker's per-pair estimate
     * (`warp_pair_estimate` in app.rs, T2768 — private to that module,
     * so the gate order and constants are mirrored here, not called):
     * Shi-Tomasi detection over the whole previous frame
     * (`PlanarTrackingConfig::default()`, avoid radius 6), pyramidal LK
     * survivors, survivors >= `min_points` (8), quadrant coverage
     * (>= 3 of 4 quadrants with >= 2 points each, app
     * `WARP_COVERAGE_MIN_QUADRANTS`/`_PER_QUADRANT`), seeded RANSAC at
     * the planar first-pass tuning, coverage again on the inliers,
     * then `decompose_homography_motion`.
     *
     * Asserted tolerances (bounds the tests enforce, chosen from the
     * chain's own gates: per-point FB tolerance 1.2 px and RANSAC
     * threshold 1.6 px, averaged over >= 20 inlier correspondences):
     * centre displacement dx/dy within 1.5 px of truth, rotation and
     * logScale within 0.01 (rad / natural-log units, i.e. ~0.57 deg
     * and ~1% scale), perspective components within 0.01, and fitted
     * homography reprojection within 2.0 px on an interior grid.
     */

    const WARP_GOLDEN_SEED: u32 = 2_783;

    /// Seeded LCG (Numerical Recipes constants) driving the synthetic
    /// dot texture deterministically: same seed, identical frame.
    struct WarpGoldenLcg(u32);

    impl WarpGoldenLcg {
        fn next_u32(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            self.0
        }

        fn next_f64(&mut self) -> f64 {
            f64::from(self.next_u32()) / 4_294_967_296.0
        }
    }

    /// Synthetic luma frame for the golden chain: the existing
    /// multi-octave value-noise `texture` (cells 3/9/24, aperiodic so
    /// coarse pyramid levels keep a unique LK basin) overlaid with
    /// 320 seeded-LCG discs (radius 2-3 px, bright or dark) kept
    /// 14 px from the border. The dots give Shi-Tomasi detection
    /// strong corners; the smooth base keeps pyramidal LK honest.
    fn warp_golden_textured_frame(width: u32, height: u32, seed: u32) -> GrayFrame {
        let w = width as usize;
        let mut data = Vec::with_capacity(w * height as usize);
        for y in 0..height {
            for x in 0..width {
                data.push(texture(x as f64, y as f64));
            }
        }
        let mut lcg = WarpGoldenLcg(seed);
        for _ in 0..320u32 {
            let cx = 14i64 + (lcg.next_f64() * f64::from(width.saturating_sub(28))).floor() as i64;
            let cy = 14i64 + (lcg.next_f64() * f64::from(height.saturating_sub(28))).floor() as i64;
            let radius: i64 = 2 + (lcg.next_f64() * 2.0).floor() as i64;
            let value = if lcg.next_f64() < 0.5 {
                205.0 + 50.0 * lcg.next_f64()
            } else {
                15.0 + 40.0 * lcg.next_f64()
            };
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if dx * dx + dy * dy > radius * radius {
                        continue;
                    }
                    let (px, py) = (cx + dx, cy + dy);
                    if px >= 0 && py >= 0 && px < width as i64 && py < height as i64 {
                        data[py as usize * w + px as usize] = value as f32;
                    }
                }
            }
        }
        GrayFrame { width, height, data }
    }

    /// Per-quadrant counts `[TL, TR, BL, BR]` split at the frame
    /// centre; mirrors app `warp_quadrant_counts`.
    fn warp_golden_quadrant_counts(points: &[Point2], width: u32, height: u32) -> [usize; 4] {
        let mut counts = [0usize; 4];
        if width == 0 || height == 0 {
            return counts;
        }
        let half_x = width as f32 / 2.0;
        let half_y = height as f32 / 2.0;
        for point in points {
            if !point.is_finite() {
                continue;
            }
            let column = usize::from(point.x >= half_x);
            let row = usize::from(point.y >= half_y);
            counts[row * 2 + column] += 1;
        }
        counts
    }

    /// Coverage gate shape from app `warp_coverage_ok`: at least 3
    /// quadrants carrying at least 2 points each.
    fn warp_golden_coverage_ok(counts: &[usize; 4]) -> bool {
        counts.iter().filter(|&&count| count >= 2).count() >= 3
    }

    #[derive(Debug, Clone, PartialEq)]
    struct WarpGoldenChainEstimate {
        tuple: [f64; 8],
        homography: [f64; 9],
        inliers: usize,
        inlier_quadrants: [usize; 4],
        mean_ncc: f64,
    }

    /// Gate-by-gate outcome of the mirrored worker chain, so tests
    /// can assert the refusal shape (detected / survivors / coverage)
    /// and not just the final `estimate`.
    #[derive(Debug, Clone, PartialEq)]
    struct WarpGoldenChainOutcome {
        detected: usize,
        survivors: usize,
        survivor_quadrants: [usize; 4],
        survivor_coverage_ok: bool,
        estimate: Option<WarpGoldenChainEstimate>,
    }

    /// Test mirror of app `warp_pair_estimate` (see section header):
    /// every app early-return maps to `estimate: None` here, with the
    /// counts recorded up to that gate.
    fn warp_golden_chain(prev: &GrayFrame, curr: &GrayFrame, dest_index: u32) -> WarpGoldenChainOutcome {
        let mut outcome = WarpGoldenChainOutcome {
            detected: 0,
            survivors: 0,
            survivor_quadrants: [0; 4],
            survivor_coverage_ok: false,
            estimate: None,
        };
        if prev.width == 0
            || prev.height == 0
            || prev.width != curr.width
            || prev.height != curr.height
        {
            return outcome;
        }
        let planar = PlanarTrackingConfig::default();
        let quad: Quad = [
            Point2::new(0.0, 0.0),
            Point2::new(prev.width as f32, 0.0),
            Point2::new(prev.width as f32, prev.height as f32),
            Point2::new(0.0, prev.height as f32),
        ];
        let points = detect_planar_features(
            prev,
            &quad,
            planar.max_detect_points,
            planar.detect_quality,
            &[],
            6.0,
        );
        outcome.detected = points.len();
        let results = track_points_pair_with_config(prev, curr, &points, &planar.track);
        let mut pairs: Vec<PointPair> = Vec::new();
        let mut qualities: Vec<f32> = Vec::new();
        for (point, result) in points.iter().zip(results.iter()) {
            if result.is_tracked() {
                pairs.push(PointPair { from: *point, to: result.pos });
                qualities.push(result.quality);
            }
        }
        outcome.survivors = pairs.len();
        let survivor_points: Vec<Point2> = pairs.iter().map(|pair| pair.from).collect();
        outcome.survivor_quadrants =
            warp_golden_quadrant_counts(&survivor_points, prev.width, prev.height);
        outcome.survivor_coverage_ok = warp_golden_coverage_ok(&outcome.survivor_quadrants);
        if pairs.len() < planar.min_points || !outcome.survivor_coverage_ok {
            return outcome;
        }
        let Some(fit) = ransac_homography(
            &pairs,
            &RansacHomographyOptions {
                threshold: PLANAR_RANSAC_THRESHOLD,
                iterations: PLANAR_RANSAC_ITERATIONS,
                seed: planar.seed.wrapping_add(dest_index),
                min_inliers: planar.min_points,
            },
        ) else {
            return outcome;
        };
        let inlier_points: Vec<Point2> = pairs
            .iter()
            .zip(fit.inliers.iter())
            .filter(|(_, &ok)| ok)
            .map(|(pair, _)| pair.from)
            .collect();
        let inlier_quadrants = warp_golden_quadrant_counts(&inlier_points, prev.width, prev.height);
        if !warp_golden_coverage_ok(&inlier_quadrants) {
            return outcome;
        }
        let Some(tuple) = decompose_homography_motion(fit.homography.0, prev.width, prev.height) else {
            return outcome;
        };
        let mean_ncc = qualities
            .iter()
            .zip(fit.inliers.iter())
            .filter(|(_, &ok)| ok)
            .map(|(&quality, _)| f64::from(quality))
            .sum::<f64>()
            / inlier_points.len().max(1) as f64;
        outcome.estimate = Some(WarpGoldenChainEstimate {
            tuple,
            homography: fit.homography.0,
            inliers: fit.inlier_count,
            inlier_quadrants,
            mean_ncc,
        });
        outcome
    }

    /// Common support assertions for a successful golden chain:
    /// detection/survivor counts comfortably above the worker gates
    /// (>= 20 survivors vs the min-points gate of 8), coverage on
    /// both survivors and inliers, inliers at least half the
    /// survivors, mean inlier NCC at the per-point LK gate (0.65),
    /// and zero shear (decomposition alone never invents shear).
    fn warp_golden_assert_estimate(outcome: &WarpGoldenChainOutcome) -> WarpGoldenChainEstimate {
        assert!(outcome.detected >= 20, "detected {} features", outcome.detected);
        assert!(
            outcome.survivors >= 20,
            "survivors {} of detected {}",
            outcome.survivors,
            outcome.detected
        );
        assert!(outcome.survivor_coverage_ok, "survivor quadrants {:?}", outcome.survivor_quadrants);
        let estimate = outcome
            .estimate
            .clone()
            .expect("golden chain must yield an estimate");
        assert!(
            estimate.inliers >= PLANAR_MIN_POINTS && estimate.inliers * 2 >= outcome.survivors,
            "inliers {} of survivors {}",
            estimate.inliers,
            outcome.survivors
        );
        assert!(
            warp_golden_coverage_ok(&estimate.inlier_quadrants),
            "inlier quadrants {:?}",
            estimate.inlier_quadrants
        );
        assert!(estimate.mean_ncc >= 0.64, "mean inlier NCC {}", estimate.mean_ncc);
        assert_eq!([estimate.tuple[6], estimate.tuple[7]], [0.0, 0.0], "shear stays zero");
        estimate
    }

    /// Max reprojection gap between the fitted and truth homographies
    /// on an interior grid (kept off the borders the warp fills with
    /// background).
    fn warp_golden_max_point_error(fitted: &[f64; 9], truth: &Homography) -> f32 {
        let fitted_h = Homography(*fitted);
        let mut max_err = 0.0f32;
        for &y in &[48.0f32, 96.0, 144.0, 192.0] {
            for &x in &[48.0f32, 96.0, 144.0, 192.0] {
                let p = Point2::new(x, y);
                let err = apply_homography(&fitted_h, p).distance_to(apply_homography(truth, p));
                max_err = max_err.max(err);
            }
        }
        max_err
    }

    #[test]
    fn warp_golden_chain_recovers_pure_translation_motion() {
        let base = warp_golden_textured_frame(SIZE, SIZE, WARP_GOLDEN_SEED);
        // Seeded generator: identical seed regenerates the frame,
        // a different seed draws different dots.
        assert_eq!(warp_golden_textured_frame(SIZE, SIZE, WARP_GOLDEN_SEED), base);
        assert_ne!(warp_golden_textured_frame(SIZE, SIZE, WARP_GOLDEN_SEED + 1), base);

        // Known motion: pure picture translation (+2, -1) px, prev ->
        // curr by inverse bilinear resampling of the base frame.
        let truth_h = Homography([1.0, 0.0, 2.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0]);
        let curr = warped_frame_by_homography(&base, &truth_h);
        let outcome = warp_golden_chain(&base, &curr, 1);
        let estimate = warp_golden_assert_estimate(&outcome);
        let tuple = estimate.tuple;
        // dx/dy are centre displacements; for a pure translation they
        // equal the (+2, -1) shift. Bounds: see section header.
        assert!((tuple[0] - 2.0).abs() <= 1.5, "dx {} (tuple {tuple:?})", tuple[0]);
        assert!((tuple[1] + 1.0).abs() <= 1.5, "dy {} (tuple {tuple:?})", tuple[1]);
        assert!(tuple[2].abs() <= 0.01, "rotation {} rad", tuple[2]);
        assert!(tuple[3].abs() <= 0.01, "logScale {}", tuple[3]);
        assert!(tuple[4].abs() <= 0.01, "perspectiveX {}", tuple[4]);
        assert!(tuple[5].abs() <= 0.01, "perspectiveY {}", tuple[5]);
        let point_err = warp_golden_max_point_error(&estimate.homography, &truth_h);
        assert!(point_err <= 2.0, "homography point error {point_err}px");
    }

    #[test]
    fn warp_golden_chain_recovers_small_rotation_scale_motion() {
        let base = warp_golden_textured_frame(SIZE, SIZE, WARP_GOLDEN_SEED);
        // Known similarity about the estimator centre: centre
        // displacement (+1.5, -0.5), rotation 0.03 rad, logScale 0.02
        // (~2% scale-up). The truth homography is built with the web
        // estimator's own point model, and decomposition of the
        // truth itself is pinned first so the golden expectation is
        // the tuple, not the decomposition's algebra.
        let truth_tuple = [1.5, -0.5, 0.03, 0.02, 0.0, 0.0, 0.0, 0.0];
        let truth_h = Homography(warp_test_homography_from_tuple(truth_tuple, SIZE, SIZE));
        let expected =
            decompose_homography_motion(truth_h.0, SIZE, SIZE).expect("truth decomposes");
        warp_test_assert_tuple_close(expected, truth_tuple, 1e-9);

        let curr = warped_frame_by_homography(&base, &truth_h);
        let outcome = warp_golden_chain(&base, &curr, 1);
        let estimate = warp_golden_assert_estimate(&outcome);
        let tuple = estimate.tuple;
        assert!((tuple[0] - 1.5).abs() <= 1.5, "dx {} (tuple {tuple:?})", tuple[0]);
        assert!((tuple[1] + 0.5).abs() <= 1.5, "dy {} (tuple {tuple:?})", tuple[1]);
        assert!(
            (tuple[2] - 0.03).abs() <= 0.01,
            "rotation {} rad, expected 0.03 (tuple {tuple:?})",
            tuple[2]
        );
        assert!(
            (tuple[3] - 0.02).abs() <= 0.01,
            "logScale {}, expected 0.02 (tuple {tuple:?})",
            tuple[3]
        );
        assert!(tuple[4].abs() <= 0.01, "perspectiveX {}", tuple[4]);
        assert!(tuple[5].abs() <= 0.01, "perspectiveY {}", tuple[5]);
        let point_err = warp_golden_max_point_error(&estimate.homography, &truth_h);
        assert!(point_err <= 2.0, "homography point error {point_err}px");
    }

    #[test]
    fn warp_golden_chain_no_texture_yields_no_estimate() {
        // Shape of the worker refusal (app `warp_pair_estimate`):
        // detection/survivors fall under `min_points` (8) and the
        // survivor coverage gate fails, so the pair is omitted
        // (`None`) before RANSAC ever runs.
        let blank = blank_frame(128.0);
        let outcome = warp_golden_chain(&blank, &blank, 1);
        assert_eq!(outcome.detected, 0, "flat frame has no Shi-Tomasi peaks");
        assert!(
            outcome.survivors < PLANAR_MIN_POINTS,
            "survivors {} below min-points gate {}",
            outcome.survivors, PLANAR_MIN_POINTS
        );
        assert_eq!(outcome.survivor_quadrants, [0; 4]);
        assert!(!outcome.survivor_coverage_ok, "no quadrant reaches 2 points");
        assert!(outcome.estimate.is_none(), "no estimate from a flat pair");

        // Textured prev -> blank curr: detection succeeds, but every
        // LK point fails the NCC gate against the flat patch (score
        // 0), so survivors stay under the gate and the chain still
        // yields no estimate.
        let textured = warp_golden_textured_frame(SIZE, SIZE, WARP_GOLDEN_SEED);
        let outcome = warp_golden_chain(&textured, &blank_frame(90.0), 1);
        assert!(
            outcome.detected >= PLANAR_MIN_POINTS,
            "detection on the textured frame: {} features",
            outcome.detected
        );
        assert!(
            outcome.survivors < PLANAR_MIN_POINTS,
            "survivors {} below min-points gate {}",
            outcome.survivors, PLANAR_MIN_POINTS
        );
        assert!(outcome.estimate.is_none(), "no estimate into a blank frame");

        // Worker-path consequence of an omitted pair: with no series
        // entry for a destination frame, `build_warp_motion_series`
        // zero-fills that slot (the continuity rule), while a later
        // accepted entry still lands in its own slot.
        let series = build_warp_motion_series(&[(2, [1.0, 0.0, 2.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0])], SIZE, SIZE);
        assert_eq!(series.len(), 3);
        assert_eq!(series[0], WARP_ZERO_MOTION);
        assert_eq!(series[1], WARP_ZERO_MOTION, "omitted pair must zero-fill");
        warp_test_assert_tuple_close(series[2], [2.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 1e-9);
    }
}
