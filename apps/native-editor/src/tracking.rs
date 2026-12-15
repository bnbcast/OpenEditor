//! Pure motion-tracking core (T2661 slice 1): grayscale frames, a
//! half-resolution pyramid, pyramidal Lucas-Kanade point tracking with
//! forward-backward checking and an NCC patch score, a robust Umeyama
//! similarity fit, a sequential iterator runner, and the web-compatible
//! `workspaceMotionTrackingAnalysis` / `workspaceMotionTrackingApplication`
//! metadata builders.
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
//! no ffmpeg spawn, no app/inspector wiring, no apply/materialization.
//! The caller supplies decoded grayscale frames.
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
//! STOP (apply, deferred): writing tracking as transform keyframes needs
//! the web `projectTrackedPoint` source->canvas mapping
//! (`motion-tracking-edit.ts:113-124`), which needs the whole project,
//! and native export currently rejects keyframed clips. Slice 1 ships
//! only the metadata builders ([`build_tracking_application`]).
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

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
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
        let quality = ncc_patch_score(prev_levels[0], cur_levels[0], point, fwd.pos, 3);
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

/// Build a stored [`MotionTrackingApplication`] value object (builder
/// only — slice 1 does not materialize keyframes; see the module STOP
/// note). `generated_ids` are the ids a future apply slice minted for
/// its transform keyframes, `replaced_keys` the displaced web keyframe
/// objects preserved verbatim.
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
            vec![f.clone(), f],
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
            vec![tex, blank_frame(90.0)],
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
            run_sequential_tracking(vec![f.clone()], &[], &cfg),
            Err(TrackingError::TooFewPoints { .. })
        ));
        let two = vec![Point2::new(60.0, 60.0), Point2::new(120.0, 120.0)];
        assert!(matches!(
            run_sequential_tracking(vec![f.clone()], &two, &cfg),
            Err(TrackingError::TooFewPoints { .. })
        ));
        // Flat first frame: honest textured-region refusal.
        assert!(matches!(
            run_sequential_tracking(vec![blank_frame(128.0)], &grid_points(), &cfg),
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
        assert_eq!(at.position, TrackingPosition { x: 68.0, y: 68.0 });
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
            vec![prev, cur],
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
}
