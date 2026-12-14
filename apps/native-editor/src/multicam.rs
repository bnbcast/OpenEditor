//! Premiere-style multicam pure ops on clip metadata values + plain
//! data structs defined here (seam spec `ci-logs/multicam-seam.md`
//! §3.1/§3.2, T2414; web model `packages/core/src/multicam/source.ts`
//! + `fixed-audio.ts`).
//!
//! A multicam clip is an *ordinary* clip of one angle's media tagged
//! `metadata.multicam = {sourceId, angleId}` (`source.ts:11-19`). The
//! whole sync model is one number per angle: `offset` = shared-timeline
//! time at which that media's time 0 plays, so a sound at media time
//! `m` is at shared time `m + offset` on every angle
//! (`source.ts:7-9, 80-89`).
//!
//! Scope (spec §3.2 steps 1-4, adapted — see Deviations):
//! - §3.2.1 tag parse/get: [`clip_multicam_tag`],
//!   [`clip_multicam_audio_tag`], [`get_multicam_source`],
//!   [`multicam_sources_from_value`].
//! - §3.2.2 [`multicam_common_range`], [`list_multicam_clips`],
//!   [`multicam_clip_at_time`] (topmost-track-wins included).
//! - §3.2.3 [`switch_angle_media`] / [`switch_clip_to_angle`] —
//!   span-preserving `retarget` (`source.ts:373-430`), footage check,
//!   locked-track refusal.
//! - §3.2.4 [`flatten_multicam_clips`], [`delete_multicam_source`].
//! - Sync arithmetic: [`compute_angle_offsets`] (spec §3.6 S-half).
//!
//! Explicitly NOT here (spec §3.2 step 5 "Later" / §5 deferred):
//! `createMulticamSource`, `insertMulticamClip`,
//! `recordMulticamCuts`, `rebuild/reconcileMulticamAudio`, the grid
//! monitor, and retime-correct (speed/reverse/ramp) shared-time
//! mapping — [`multicam_clip_at_time`] is the linear 1x path only,
//! matching the spec's minimal first slice (§5.2). This module has
//! no `model.rs` dependency on purpose: the typed
//! `Project.multicam_sources` field lands separately (spec §3.1) and
//! the app commit path (flush mirror -> apply -> reseed) is future
//! integration work (§3.2 "Commit path").
//!
//! # Deviations from web
//!
//! - Web ops are pure `Project -> Project`; here they operate on
//!   `serde_json::Value` clip metadata plus the plain structs below
//!   ([`PlainClip`], [`MulticamSource`], [`MulticamAngle`]), because
//!   the native typed model is owned by a separate change. Errors are
//!   `Result<_, String>` carrying the web message verbatim instead of
//!   the `{ok:false, message}` union (`source.ts:223-225`).
//! - [`with_multicam_tag`] on a non-object `Value` replaces it with a
//!   fresh object (web spreads `clip.metadata`, which is always an
//!   object or `undefined` there).
//! - [`ClipMulticamTag`] here keeps unknown tag keys in a flattened
//!   `extra` (house leaf pattern) and [`with_multicam_tag`] writes
//!   them back; web `multicamTag`/`retarget` construct a fresh
//!   `{sourceId, angleId}` and drop extras. [`switch_clip_to_angle`]
//!   mirrors web by writing a fresh tag on switch.
//! - `MulticamAudioMode` is an internally-tagged enum without an
//!   `extra` payload (web writes exactly `{mode}` /
//!   `{mode, angleId}`); `sync_method` is a plain `String` like the
//!   web union's spellings rather than a closed Rust enum, except in
//!   [`compute_angle_offsets`] where [`MulticamSyncMethod`] is closed.
//! - [`AngleSyncInput`] gains an optional `angle_id`; web inputs carry
//!   only `mediaId` and [`compute_angle_offsets`] returns bare
//!   numbers, so the fallback key is `media_id` (deviation forced by
//!   the Rust [`AngleOffset`] shape). The `manual` method keeps web's
//!   bug-for-bug use of `audioOffset ?? 0` with no finite check
//!   (`source.ts:189`).
//! - [`multicam_sources_from_value`] is lenient per spec §3.1: absent,
//!   non-array, or individually malformed entries yield no/partial
//!   sources rather than failing the load (web compat posture,
//!   `multicam-compat.test.ts:15-19`).
//! - [`flatten_multicam_clips`] returning a count and
//!   [`delete_multicam_source`] taking metadata values are the
//!   plain-data stand-ins for web's whole-`Project` walks; externally
//!   observable results (atomic locked refusal, fixed-audio strip)
//!   match `source.ts:553-602`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// Web `EPS` tolerance (`source.ts:111`, `fixed-audio.ts:14`).
pub const EPS: f64 = 1e-6;

/// `MAX_MULTICAM_ANGLES` (`source.ts:65`): one angle per number key 1-9.
pub const MAX_MULTICAM_ANGLES: usize = 9;

/// `MULTICAM_ANGLE_COLORS` (`source.ts:66-76`).
pub const MULTICAM_ANGLE_COLORS: [&str; 9] = [
    "#ef4444", "#f97316", "#eab308", "#22c55e", "#06b6d4", "#3b82f6", "#8b5cf6",
    "#ec4899", "#94a3b8",
];

/// One angle's sync offset: shared-timeline time of its media time 0
/// (`source.ts:84-85`). Web [`compute_angle_offsets`] returns bare
/// numbers; this struct pairs each offset with its angle id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AngleOffset {
    pub angle_id: String,
    #[serde(alias = "offset")]
    pub offset_sec: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl AngleOffset {
    pub fn new(angle_id: impl Into<String>, offset_sec: f64) -> Self {
        Self {
            angle_id: angle_id.into(),
            offset_sec,
            extra: BTreeMap::new(),
        }
    }
}

/// `metadata.multicam` tag of a multicam clip (`source.ts:106-109`):
/// `{sourceId, angleId}` plus any future keys preserved via `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipMulticamTag {
    pub source_id: String,
    pub angle_id: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl ClipMulticamTag {
    pub fn new(source_id: impl Into<String>, angle_id: impl Into<String>) -> Self {
        Self {
            source_id: source_id.into(),
            angle_id: angle_id.into(),
            extra: BTreeMap::new(),
        }
    }
}

/// `MulticamAngle` (`source.ts:80-89`, spec §3.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MulticamAngle {
    pub id: String,
    pub name: String,
    pub media_id: String,
    /// Shared-timeline time at which this media's time 0 plays (seconds).
    pub offset: f64,
    /// Media duration (seconds).
    pub duration: f64,
    pub color: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MulticamAudioMode` (`source.ts:91-93`): audio follows the active
/// video angle, or one fixed angle supplies all sound.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum MulticamAudioMode {
    #[serde(rename = "follow")]
    Follow,
    #[serde(rename = "fixed")]
    Fixed { angle_id: String },
}

impl MulticamAudioMode {
    /// Web `mode` spelling: `"follow"` or `"fixed"`.
    pub fn mode(&self) -> &'static str {
        match self {
            Self::Follow => "follow",
            Self::Fixed { .. } => "fixed",
        }
    }

    /// The fixed audio angle id, or `None` in follow mode.
    pub fn fixed_angle_id(&self) -> Option<&str> {
        match self {
            Self::Follow => None,
            Self::Fixed { angle_id } => Some(angle_id),
        }
    }
}

/// `MulticamSource` (`source.ts:95-104`, spec §3.1). Stored by web on
/// `project.multicamSources`; natively it rides in
/// [`multicam_sources_from_value`] until the typed field lands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MulticamSource {
    pub id: String,
    pub name: String,
    pub angles: Vec<MulticamAngle>,
    /// `"audio" | "timecode" | "in-points" | "markers" | "manual"`.
    pub sync_method: String,
    /// 0..1 per angle id for audio sync; absent for other methods.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<BTreeMap<String, f64>>,
    pub audio: MulticamAudioMode,
    pub created_at: i64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MulticamSyncMethod` spellings (`source.ts:78`) for
/// [`compute_angle_offsets`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MulticamSyncMethod {
    Audio,
    Timecode,
    InPoints,
    Markers,
    Manual,
}

/// Per-angle sync input (`source.ts:146-156` `AngleSyncInput`), plus the
/// optional `angle_id` keying the returned [`AngleOffset`]s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AngleSyncInput {
    pub media_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle_id: Option<String>,
    /// Audio correlation: offset relative to the first angle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_offset: Option<f64>,
    /// Start timecode of the media in seconds (e.g. 01:00:00:00 = 3600).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timecode: Option<f64>,
    /// In point in the angle's own media time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_point: Option<f64>,
    /// A marker time in the angle's own media time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl AngleSyncInput {
    pub fn new(media_id: impl Into<String>) -> Self {
        Self {
            media_id: media_id.into(),
            angle_id: None,
            audio_offset: None,
            timecode: None,
            in_point: None,
            marker: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Shared-time range in which every angle has footage
/// (`multicamCommonRange`, `source.ts:135-140`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommonRange {
    pub start: f64,
    pub end: f64,
}

/// Plain clip stand-in carrying exactly the fields the multicam ops
/// read/mutate (`mediaId`, `inPoint`/`outPoint` span, `startTime`,
/// `duration`, `metadata`) plus track position/lock for
/// topmost-track-wins and locked refusal. The app maps this to/from
/// the typed `model::Clip` at integration time (spec §2.4/§3.2).
#[derive(Debug, Clone, PartialEq)]
pub struct PlainClip {
    pub id: String,
    pub track_id: String,
    /// Index in the track list; lower = earlier track (web
    /// `multicamClipAtTime` sorts ascending and takes the first,
    /// `source.ts:128-131`).
    pub track_index: usize,
    pub track_locked: bool,
    pub media_id: String,
    pub start_time: f64,
    pub duration: f64,
    pub in_point: f64,
    pub out_point: f64,
    pub metadata: Option<Value>,
}

/// Resolved multicam clip (`MulticamClipRef`, `fixed-audio.ts:100-105`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MulticamClipRef<'a> {
    pub clip: &'a PlainClip,
    pub source: &'a MulticamSource,
    pub angle: &'a MulticamAngle,
}

/// [`multicam_clip_at_time`] result: the winning ref plus its shared
/// time (`source.ts:123-132`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MulticamClipAtTime<'a> {
    pub clip_ref: MulticamClipRef<'a>,
    pub shared_time: f64,
}

/// Result of a span-preserving angle switch (`retarget`,
/// `source.ts:373-389`): the target angle's media id and the moved
/// in/out points.
#[derive(Debug, Clone, PartialEq)]
pub struct SwitchedMedia {
    pub media_id: String,
    pub in_point: f64,
    pub out_point: f64,
}

// ---------------------------------------------------------------------------
// Time mapping (spec §3.5; `source.ts:7-9`, `fixed-audio.ts:122-130`)
// ---------------------------------------------------------------------------

/// Shared time of a media time: `media_time + offset`
/// (`source.ts:8-9`).
pub fn shared_time_at(media_time: f64, offset: f64) -> f64 {
    media_time + offset
}

/// Media time at a shared time: `shared_time - offset`
/// (`MulticamMonitor.tsx:82`, spec §3.3 step 4).
pub fn media_time_at(shared_time: f64, offset: f64) -> f64 {
    shared_time - offset
}

/// Shared time shown by a linear (1x, forward) clip at timeline
/// `time`: `in_point + (time - start_time) + offset`
/// (`fixed-audio.ts:128` fast path). Retimed clips need the web
/// `SpeedEngine` path (`fixed-audio.ts:88-98`) — out of scope here.
pub fn shared_time_at_timeline(
    in_point: f64,
    clip_start_time: f64,
    time: f64,
    offset: f64,
) -> f64 {
    in_point + (time - clip_start_time) + offset
}

/// New in-point after switching angle: `in_point + from_offset -
/// to_offset` (`source.ts:377`). Equivalently, keep the shared time
/// `in_point + from_offset` invariant and re-express it in the
/// target angle's media time.
pub fn switch_in_point(in_point: f64, from_offset: f64, to_offset: f64) -> f64 {
    in_point + from_offset - to_offset
}

/// Span-preserving retarget of raw numbers (`source.ts:376-386`):
/// the played span `out_point - in_point` moves whole by the offset
/// delta so speed/reverse/ramps survive. Refuses when the target
/// angle lacks footage for the span; the in-point is clamped at 0
/// exactly as web's `safeIn` within `EPS`.
pub fn retarget_timespan(
    in_point: f64,
    out_point: f64,
    from_offset: f64,
    to_offset: f64,
    to_duration: f64,
) -> Result<(f64, f64), String> {
    let span = out_point - in_point;
    let moved_in = switch_in_point(in_point, from_offset, to_offset);
    if moved_in < -EPS || moved_in + span > to_duration + EPS {
        return Err("Target angle has no footage for this part of the shot.".to_string());
    }
    let safe_in = moved_in.max(0.0);
    Ok((safe_in, safe_in + span))
}

/// Web `retarget` (`source.ts:373-389`) over plain values: switch a
/// clip's media/in/out to `to_angle`, keeping the played span. The
/// error message is web's verbatim (`:379`).
pub fn switch_angle_media(
    in_point: f64,
    out_point: f64,
    from_offset: f64,
    to_angle: &MulticamAngle,
) -> Result<SwitchedMedia, String> {
    let span = out_point - in_point;
    let moved_in = switch_in_point(in_point, from_offset, to_angle.offset);
    if moved_in < -EPS || moved_in + span > to_angle.duration + EPS {
        return Err(format!(
            "{} has no footage for this part of the shot.",
            to_angle.name
        ));
    }
    let safe_in = moved_in.max(0.0);
    Ok(SwitchedMedia {
        media_id: to_angle.media_id.clone(),
        in_point: safe_in,
        out_point: safe_in + span,
    })
}

// ---------------------------------------------------------------------------
// Clip tags on metadata values (spec §3.2.1; `fixed-audio.ts:32-44`)
// ---------------------------------------------------------------------------

/// The multicam tag of a clip's metadata, or `None` for ordinary
/// clips. Defensive like web `multicamTag` (`fixed-audio.ts:33-38`):
/// `metadata.multicam.sourceId` and `.angleId` must both be strings;
/// anything else (missing, non-object, non-string) is `None`.
/// Unknown tag keys land in [`ClipMulticamTag::extra`].
pub fn clip_multicam_tag(metadata: &Value) -> Option<ClipMulticamTag> {
    let tag = metadata.get("multicam")?.as_object()?;
    let source_id = tag.get("sourceId")?.as_str()?;
    let angle_id = tag.get("angleId")?.as_str()?;
    let extra = tag
        .iter()
        .filter(|(key, _)| key.as_str() != "sourceId" && key.as_str() != "angleId")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    Some(ClipMulticamTag {
        source_id: source_id.to_string(),
        angle_id: angle_id.to_string(),
        extra,
    })
}

/// Source id of a fixed-audio clip created by multicam, or `None`
/// (`multicamAudioTag`, `fixed-audio.ts:41-44`).
pub fn clip_multicam_audio_tag(metadata: &Value) -> Option<String> {
    metadata.get("multicamAudio")?.as_str().map(str::to_string)
}

/// Insert/replace `metadata.multicam` with `tag`, preserving every
/// other metadata key (including `multicamAudio`). Web retarget
/// spreads existing metadata (`source.ts:387`). A non-object
/// `metadata` is replaced with a fresh object (see module deviations).
pub fn with_multicam_tag(metadata: &mut Value, tag: &ClipMulticamTag) {
    if !metadata.is_object() {
        *metadata = Value::Object(Map::new());
    }
    let value = serde_json::to_value(tag).unwrap_or_else(|_| {
        json!({ "sourceId": tag.source_id, "angleId": tag.angle_id })
    });
    if let Value::Object(map) = metadata {
        map.insert("multicam".to_string(), value);
    }
}

/// Insert/replace `metadata.multicamAudio = source_id` (fixed-audio
/// clips, `fixed-audio.ts:274`), preserving other keys.
pub fn with_multicam_audio_tag(metadata: &mut Value, source_id: &str) {
    if !metadata.is_object() {
        *metadata = Value::Object(Map::new());
    }
    if let Value::Object(map) = metadata {
        map.insert(
            "multicamAudio".to_string(),
            Value::String(source_id.to_string()),
        );
    }
}

fn strip_value_tags(metadata: &mut Value) -> bool {
    match metadata.as_object_mut() {
        Some(map) => {
            let removed_multicam = map.remove("multicam").is_some();
            let removed_audio = map.remove("multicamAudio").is_some();
            removed_multicam || removed_audio
        }
        None => false,
    }
}

/// Strip `multicam` + `multicamAudio` from a metadata value in place,
/// preserving all other keys (web `stripTags`, `source.ts:553-558`).
/// Returns whether anything was removed.
pub fn strip_multicam_tags(metadata: &mut Value) -> bool {
    strip_value_tags(metadata)
}

/// Metadata after flattening, as web stores it: `None` (its
/// `undefined`) when no keys remain (`source.ts:557`). Non-object
/// metadata also yields `None`.
pub fn flattened_metadata(metadata: &Value) -> Option<Value> {
    let mut next = metadata.clone();
    if !strip_value_tags(&mut next) {
        return if next.is_object() && !next.as_object().is_some_and(Map::is_empty) {
            Some(next)
        } else {
            None
        };
    }
    match &next {
        Value::Object(map) if map.is_empty() => None,
        _ => Some(next),
    }
}

// ---------------------------------------------------------------------------
// Sources (spec §3.2.1; `fixed-audio.ts:24-30`)
// ---------------------------------------------------------------------------

/// `project.multicamSources ?? []` over a plain project value
/// (`getMulticamSources`, `fixed-audio.ts:24-26`), lenient per spec
/// §3.1: absent/non-array yields none and malformed entries are
/// skipped individually instead of failing the whole load.
pub fn multicam_sources_from_value(project: &Value) -> Vec<MulticamSource> {
    let Some(array) = project.get("multicamSources").and_then(Value::as_array) else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
        .collect()
}

/// The source with `id`, or `None` (`getMulticamSource`,
/// `fixed-audio.ts:28-30`).
pub fn get_multicam_source<'a>(
    sources: &'a [MulticamSource],
    id: &str,
) -> Option<&'a MulticamSource> {
    sources.iter().find(|source| source.id == id)
}

/// Remove a source that no timeline clip uses any more
/// (`deleteMulticamSource`, `source.ts:594-602`). Usage is read from
/// clip metadata values; web additionally drops the now-empty
/// `multicamSources` project field, which the caller mirrors by
/// omitting an empty list when writing.
pub fn delete_multicam_source(
    sources: &mut Vec<MulticamSource>,
    source_id: &str,
    clip_metadatas: &[Value],
) -> Result<(), String> {
    let Some(position) = sources.iter().position(|s| s.id == source_id) else {
        return Err("That multi-camera source no longer exists.".to_string());
    };
    let used = clip_metadatas
        .iter()
        .any(|metadata| clip_multicam_tag(metadata).is_some_and(|t| t.source_id == source_id));
    if used {
        return Err("Flatten the clips that use this source first.".to_string());
    }
    sources.remove(position);
    Ok(())
}

// ---------------------------------------------------------------------------
// Range / listing / clip-at-time (spec §3.2.2)
// ---------------------------------------------------------------------------

/// Shared-time range in which every angle has footage: intersection
/// of `[offset, offset + duration]`, `None` when empty or no angles
/// (`multicamCommonRange`, `source.ts:135-140`).
pub fn multicam_common_range(angles: &[MulticamAngle]) -> Option<CommonRange> {
    if angles.is_empty() {
        return None;
    }
    let start = angles.iter().map(|a| a.offset).fold(f64::NEG_INFINITY, f64::max);
    let end = angles
        .iter()
        .map(|a| a.offset + a.duration)
        .fold(f64::INFINITY, f64::min);
    if end - start > EPS {
        Some(CommonRange { start, end })
    } else {
        None
    }
}

/// Every tagged clip whose source and angle both resolve, in timeline
/// order (sorted by `start_time`), optionally filtered to one source
/// (`listMulticamClips`, `fixed-audio.ts:108-120`).
pub fn list_multicam_clips<'a>(
    clips: &'a [PlainClip],
    sources: &'a [MulticamSource],
    source_id: Option<&str>,
) -> Vec<MulticamClipRef<'a>> {
    let mut refs: Vec<MulticamClipRef<'a>> = Vec::new();
    for clip in clips {
        let Some(metadata) = clip.metadata.as_ref() else {
            continue;
        };
        let Some(tag) = clip_multicam_tag(metadata) else {
            continue;
        };
        if source_id.is_some_and(|id| tag.source_id != id) {
            continue;
        }
        let Some(source) = get_multicam_source(sources, &tag.source_id) else {
            continue;
        };
        let Some(angle) = source.angles.iter().find(|a| a.id == tag.angle_id) else {
            continue;
        };
        refs.push(MulticamClipRef {
            clip,
            source,
            angle,
        });
    }
    refs.sort_by(|a, b| {
        a.clip
            .start_time
            .partial_cmp(&b.clip.start_time)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    refs
}

/// The multicam clip on screen at `time` — topmost (earliest) track
/// wins — with its shared time (`multicamClipAtTime`,
/// `source.ts:123-132`). Linear mapping only (see module docs).
pub fn multicam_clip_at_time<'a>(
    clips: &'a [PlainClip],
    sources: &'a [MulticamSource],
    time: f64,
) -> Option<MulticamClipAtTime<'a>> {
    let mut best: Option<MulticamClipRef<'a>> = None;
    for reference in list_multicam_clips(clips, sources, None) {
        let clip = reference.clip;
        if time >= clip.start_time - EPS && time < clip.start_time + clip.duration - EPS {
            let wins = match best {
                None => true,
                Some(current) => clip.track_index < current.clip.track_index,
            };
            if wins {
                best = Some(reference);
            }
        }
    }
    best.map(|clip_ref| MulticamClipAtTime {
        shared_time: shared_time_at_timeline(
            clip_ref.clip.in_point,
            clip_ref.clip.start_time,
            time,
            clip_ref.angle.offset,
        ),
        clip_ref,
    })
}

// ---------------------------------------------------------------------------
// Switching / flattening clips (spec §3.2.3-4)
// ---------------------------------------------------------------------------

/// Move one multicam clip to another angle, keeping every frame in
/// sync and the played span intact (`switchMulticamAngle` single-clip
/// core, `source.ts:392-430`). Check order and messages mirror web:
/// not-a-multicam-clip, locked track, missing source/angle, missing
/// target angle, same-angle no-op (`Ok(false)`, clip untouched),
/// out-of-footage refusal. On error the clip is unmodified.
pub fn switch_clip_to_angle(
    clip: &mut PlainClip,
    sources: &[MulticamSource],
    target_angle_id: &str,
) -> Result<bool, String> {
    let tag = clip
        .metadata
        .as_ref()
        .and_then(clip_multicam_tag)
        .ok_or_else(|| "That clip is not a multicam clip.".to_string())?;
    if clip.track_locked {
        return Err("Unlock the track before switching its angle.".to_string());
    }
    let source = get_multicam_source(sources, &tag.source_id)
        .ok_or_else(|| "The multicam source of this clip no longer exists.".to_string())?;
    let from = source
        .angles
        .iter()
        .find(|a| a.id == tag.angle_id)
        .ok_or_else(|| "The multicam source of this clip no longer exists.".to_string())?;
    let to = source
        .angles
        .iter()
        .find(|a| a.id == target_angle_id)
        .ok_or_else(|| "That angle is not part of the clip's multicam source.".to_string())?;
    if to.id == from.id {
        return Ok(false);
    }
    let switched = switch_angle_media(clip.in_point, clip.out_point, from.offset, to)?;
    clip.media_id = switched.media_id;
    clip.in_point = switched.in_point;
    clip.out_point = switched.out_point;
    if let Some(metadata) = clip.metadata.as_mut() {
        with_multicam_tag(
            metadata,
            &ClipMulticamTag::new(source.id.clone(), to.id.clone()),
        );
    }
    Ok(true)
}

/// Flatten one clip: strip its multicam tags, keeping every frame
/// and any other metadata; an emptied metadata becomes `None`
/// (`stripTags`, `source.ts:553-558`). Returns whether it changed.
pub fn flatten_clip(clip: &mut PlainClip) -> bool {
    let Some(metadata) = clip.metadata.as_mut() else {
        return false;
    };
    if !strip_value_tags(metadata) {
        return false;
    }
    if metadata.as_object().is_some_and(Map::is_empty) {
        clip.metadata = None;
    }
    true
}

/// Flatten multicam clips to their active angle
/// (`flattenMulticam`, `source.ts:566-591`): clips stay byte-identical
/// apart from losing tags. With `source_id`, only that source's clips;
/// otherwise every multicam clip. Locked targeted tracks refuse the
/// whole operation (unmodified), as does having nothing to flatten.
/// Fixed-audio clips of a flattened source with no multicam video
/// left are flattened too. Returns the number of clips stripped.
pub fn flatten_multicam_clips(
    clips: &mut [PlainClip],
    source_id: Option<&str>,
) -> Result<usize, String> {
    let tag_of = |clip: &PlainClip| {
        clip.metadata
            .as_ref()
            .and_then(clip_multicam_tag)
            .filter(|tag| source_id.map_or(true, |id| tag.source_id == id))
    };
    let targeted: Vec<usize> = clips
        .iter()
        .enumerate()
        .filter_map(|(index, clip)| tag_of(clip).map(|_| index))
        .collect();
    if targeted.iter().any(|&index| clips[index].track_locked) {
        return Err("Unlock the multicam track before flattening.".to_string());
    }
    if targeted.is_empty() {
        return Err("There are no multicam clips to flatten.".to_string());
    }
    let flattened_sources: BTreeSet<String> = targeted
        .iter()
        .filter_map(|&index| tag_of(&clips[index]))
        .map(|tag| tag.source_id)
        .collect();
    let mut stripped = 0usize;
    for &index in &targeted {
        if flatten_clip(&mut clips[index]) {
            stripped += 1;
        }
    }
    let remaining: BTreeSet<String> = clips
        .iter()
        .filter_map(|clip| clip.metadata.as_ref().and_then(clip_multicam_tag))
        .map(|tag| tag.source_id)
        .collect();
    for clip in clips.iter_mut() {
        let Some(metadata) = clip.metadata.as_ref() else {
            continue;
        };
        let Some(audio_of) = clip_multicam_audio_tag(metadata) else {
            continue;
        };
        if flattened_sources.contains(&audio_of) && !remaining.contains(&audio_of) {
            if flatten_clip(clip) {
                stripped += 1;
            }
        }
    }
    Ok(stripped)
}

// ---------------------------------------------------------------------------
// Sync offsets (spec §3.6 first half; `source.ts:166-198`)
// ---------------------------------------------------------------------------

fn need_offset(value: Option<f64>, what: &str, index: usize) -> Result<f64, String> {
    match value {
        Some(value) if value.is_finite() => Ok(value),
        _ => Err(format!("Angle {} has no {}.", index + 1, what)),
    }
}

/// Offsets (shared time of each media's time 0) for `method`,
/// normalised so the earliest angle starts at 0; angle 0 is the
/// reference (`computeAngleOffsets`, `source.ts:166-198`). Missing or
/// non-finite evidence explains itself in web's words, except
/// `manual` (see module deviations).
pub fn compute_angle_offsets(
    method: MulticamSyncMethod,
    inputs: &[AngleSyncInput],
) -> Result<Vec<AngleOffset>, String> {
    if inputs.is_empty() {
        return Err("Choose at least two angles.".to_string());
    }
    let mut raw: Vec<f64> = Vec::with_capacity(inputs.len());
    for (index, input) in inputs.iter().enumerate() {
        let value = match method {
            MulticamSyncMethod::Audio => {
                if index == 0 {
                    0.0
                } else {
                    need_offset(
                        input.audio_offset,
                        "audio offset (analyse the audio first)",
                        index,
                    )?
                }
            }
            MulticamSyncMethod::Timecode => {
                need_offset(input.timecode, "start timecode", index)?
                    - need_offset(inputs[0].timecode, "start timecode", 0)?
            }
            MulticamSyncMethod::InPoints => {
                need_offset(inputs[0].in_point, "in point", 0)?
                    - need_offset(input.in_point, "in point", index)?
            }
            MulticamSyncMethod::Markers => {
                need_offset(inputs[0].marker, "marker", 0)?
                    - need_offset(input.marker, "marker", index)?
            }
            MulticamSyncMethod::Manual => input.audio_offset.unwrap_or(0.0),
        };
        raw.push(value);
    }
    let min = raw.iter().copied().fold(f64::INFINITY, f64::min);
    Ok(inputs
        .iter()
        .zip(raw)
        .map(|(input, value)| {
            AngleOffset::new(
                input
                    .angle_id
                    .clone()
                    .unwrap_or_else(|| input.media_id.clone()),
                value - min,
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn angle(id: &str, media_id: &str, offset: f64, duration: f64) -> MulticamAngle {
        MulticamAngle {
            id: id.into(),
            name: format!("Angle {id}"),
            media_id: media_id.into(),
            offset,
            duration,
            color: "#ef4444".into(),
            extra: BTreeMap::new(),
        }
    }

    /// cam2 started 1.5 s after cam1, cam3 0.5 s after
    /// (`source.test.ts:41-55` fixture).
    fn take1() -> MulticamSource {
        MulticamSource {
            id: "mcsrc_1".into(),
            name: "Take 1".into(),
            angles: vec![
                MulticamAngle {
                    name: "Cam 1".into(),
                    ..angle("a1", "cam1", 0.0, 20.0)
                },
                MulticamAngle {
                    name: "Cam 2".into(),
                    ..angle("a2", "cam2", 1.5, 20.0)
                },
                MulticamAngle {
                    name: "Cam 3".into(),
                    ..angle("a3", "cam3", 0.5, 20.0)
                },
            ],
            sync_method: "audio".into(),
            confidence: None,
            audio: MulticamAudioMode::Follow,
            created_at: 1,
            extra: BTreeMap::new(),
        }
    }

    fn tagged_clip(
        id: &str,
        media_id: &str,
        angle_id: &str,
        in_point: f64,
        out_point: f64,
        start_time: f64,
    ) -> PlainClip {
        PlainClip {
            id: id.into(),
            track_id: "track1".into(),
            track_index: 0,
            track_locked: false,
            media_id: media_id.into(),
            start_time,
            duration: out_point - in_point,
            in_point,
            out_point,
            metadata: Some(json!({
                "multicam": { "sourceId": "mcsrc_1", "angleId": angle_id }
            })),
        }
    }

    fn offsets(result: &[AngleOffset]) -> Vec<f64> {
        result.iter().map(|o| o.offset_sec).collect()
    }

    // --- computeAngleOffsets, transcribed from source.test.ts:57-77 ---

    #[test]
    fn compute_offsets_audio_normalises_earliest_to_zero() {
        let mut b = AngleSyncInput::new("b");
        b.audio_offset = Some(-2.0);
        let mut c = AngleSyncInput::new("c");
        c.audio_offset = Some(1.0);
        let result = compute_angle_offsets(
            MulticamSyncMethod::Audio,
            &[AngleSyncInput::new("a"), b, c],
        )
        .unwrap();
        assert_eq!(offsets(&result), vec![2.0, 0.0, 3.0]);
        // No web angle ids on inputs: keyed by media id (deviation).
        assert_eq!(result[1].angle_id, "b");
    }

    #[test]
    fn compute_offsets_timecode_in_points_markers() {
        let mut a = AngleSyncInput::new("a");
        a.timecode = Some(3600.0);
        let mut b = AngleSyncInput::new("b");
        b.timecode = Some(3602.5);
        assert_eq!(
            offsets(&compute_angle_offsets(MulticamSyncMethod::Timecode, &[a, b]).unwrap()),
            vec![0.0, 2.5]
        );

        let mut a = AngleSyncInput::new("a");
        a.in_point = Some(1.0);
        let mut b = AngleSyncInput::new("b");
        b.in_point = Some(4.0);
        assert_eq!(
            offsets(&compute_angle_offsets(MulticamSyncMethod::InPoints, &[a, b]).unwrap()),
            vec![3.0, 0.0]
        );

        let mut a = AngleSyncInput::new("a");
        a.marker = Some(5.0);
        let mut b = AngleSyncInput::new("b");
        b.marker = Some(2.0);
        assert_eq!(
            offsets(&compute_angle_offsets(MulticamSyncMethod::Markers, &[a, b]).unwrap()),
            vec![0.0, 3.0]
        );
    }

    #[test]
    fn compute_offsets_explains_missing_evidence() {
        let mut a = AngleSyncInput::new("a");
        a.timecode = Some(1.0);
        let result = compute_angle_offsets(
            MulticamSyncMethod::Timecode,
            &[a, AngleSyncInput::new("b")],
        );
        assert_eq!(
            result.unwrap_err(),
            "Angle 2 has no start timecode.".to_string()
        );
        let mut b = AngleSyncInput::new("b");
        b.marker = Some(1.0);
        assert!(compute_angle_offsets(
            MulticamSyncMethod::Markers,
            &[AngleSyncInput::new("a"), b],
        )
        .is_err());
        assert_eq!(
            compute_angle_offsets(MulticamSyncMethod::Manual, &[]).unwrap_err(),
            "Choose at least two angles.".to_string()
        );
    }

    // --- common range, source.test.ts:87-91 ---

    #[test]
    fn common_range_is_shared_overlap() {
        assert_eq!(
            multicam_common_range(&take1().angles),
            Some(CommonRange {
                start: 1.5,
                end: 20.0
            })
        );
        assert_eq!(multicam_common_range(&[]), None);
        let disjoint = vec![angle("a1", "cam1", 0.0, 20.0), angle("a2", "cam2", 25.0, 20.0)];
        assert_eq!(multicam_common_range(&disjoint), None);
    }

    // --- time mapping primitives (source.ts:7-9, spec §3.5) ---

    #[test]
    fn shared_and_media_time_are_inverse() {
        assert_eq!(shared_time_at(3.0, 1.5), 4.5);
        assert_eq!(media_time_at(4.5, 1.5), 3.0);
        assert_eq!(shared_time_at_timeline(1.5, 2.0, 5.0, 0.0), 4.5);
        assert_eq!(switch_in_point(1.5, 0.0, 0.5), 1.0);
    }

    // --- switch preserves span, source.test.ts:109-121 ---

    #[test]
    fn switch_moves_clip_to_same_shared_moment_on_another_angle() {
        let sources = vec![take1()];
        // Placed on cam1 at timeline 2: in-point is shared 1.5.
        let mut clip = tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 2.0);
        clip.duration = 18.5;
        let duration_before = clip.duration;
        assert!(switch_clip_to_angle(&mut clip, &sources, "a3").unwrap());
        assert_eq!(clip.media_id, "cam3");
        // Shared 1.5 -> cam3 media time 1.5 - 0.5 = 1.0.
        assert!((clip.in_point - 1.0).abs() < 1e-9);
        assert_eq!(clip.start_time, 2.0);
        assert_eq!(clip.duration, duration_before);
        assert!((clip.out_point - clip.in_point - 18.5).abs() < 1e-9);
        let tag = clip_multicam_tag(clip.metadata.as_ref().unwrap()).unwrap();
        assert_eq!(tag.angle_id, "a3");
        assert_eq!(tag.source_id, "mcsrc_1");
    }

    #[test]
    fn switch_angle_media_direct_and_same_angle_noop() {
        let source = take1();
        let to = &source.angles[2];
        let switched = switch_angle_media(1.5, 20.0, 0.0, to).unwrap();
        assert_eq!(switched.media_id, "cam3");
        assert!((switched.in_point - 1.0).abs() < 1e-9);
        assert!((switched.out_point - 19.5).abs() < 1e-9);

        let mut clip = tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0);
        let before = clip.clone();
        assert!(!switch_clip_to_angle(&mut clip, &[take1()], "a1").unwrap());
        assert_eq!(clip, before);
    }

    #[test]
    fn switch_refuses_out_of_footage_and_locked_and_unknown() {
        let mut short = take1();
        short.angles[2].duration = 10.0;
        let mut clip = tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0);
        // Span 1.0..19.5 exceeds cam3's 10 s: web message (source.ts:379).
        assert_eq!(
            switch_clip_to_angle(&mut clip, &[short], "a3").unwrap_err(),
            "Cam 3 has no footage for this part of the shot.".to_string()
        );
        assert_eq!(clip.in_point, 1.5);

        let mut locked = tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0);
        locked.track_locked = true;
        assert_eq!(
            switch_clip_to_angle(&mut locked, &[take1()], "a2").unwrap_err(),
            "Unlock the track before switching its angle.".to_string()
        );

        let mut plain = tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0);
        plain.metadata = None;
        assert_eq!(
            switch_clip_to_angle(&mut plain, &[take1()], "a2").unwrap_err(),
            "That clip is not a multicam clip.".to_string()
        );
        assert_eq!(
            switch_clip_to_angle(&mut clip, &[take1()], "nope").unwrap_err(),
            "That angle is not part of the clip's multicam source.".to_string()
        );
    }

    #[test]
    fn retarget_timespan_raw_numbers() {
        assert_eq!(retarget_timespan(1.5, 20.0, 0.0, 0.5, 20.0), Ok((1.0, 19.5)));
        assert!(retarget_timespan(1.5, 20.0, 0.0, 0.5, 10.0).is_err());
        // Negative in-point beyond EPS refuses; within EPS clamps to 0.
        assert!(retarget_timespan(0.0, 5.0, 0.0, 1.0, 20.0).is_err());
        let (in_point, _) = retarget_timespan(0.0, 5.0, 0.0, 5e-7, 20.0).unwrap();
        assert_eq!(in_point, 0.0);
    }

    // --- tags: roundtrip + defensive parse (fixed-audio.ts:33-44) ---

    #[test]
    fn tag_roundtrip_preserves_other_metadata_keys() {
        let mut metadata = json!({ "other": 1, "multicamAudio": "mcsrc_1" });
        with_multicam_tag(
            &mut metadata,
            &ClipMulticamTag::new("mcsrc_1", "a1"),
        );
        assert_eq!(metadata["other"], json!(1));
        assert_eq!(metadata["multicamAudio"], json!("mcsrc_1"));
        let tag = clip_multicam_tag(&metadata).unwrap();
        assert_eq!(tag, ClipMulticamTag::new("mcsrc_1", "a1"));
        // Serde wire shape matches web {sourceId, angleId}.
        assert_eq!(
            serde_json::to_value(&tag).unwrap(),
            json!({ "sourceId": "mcsrc_1", "angleId": "a1" })
        );
        with_multicam_audio_tag(&mut metadata, "mcsrc_9");
        assert_eq!(
            clip_multicam_audio_tag(&metadata),
            Some("mcsrc_9".to_string())
        );
    }

    #[test]
    fn tag_extra_keys_survive_parse_and_write() {
        let metadata = json!({ "multicam": { "sourceId": "s", "angleId": "a", "future": true } });
        let tag = clip_multicam_tag(&metadata).unwrap();
        assert_eq!(tag.extra.get("future"), Some(&json!(true)));
        let mut out = json!({});
        with_multicam_tag(&mut out, &tag);
        assert_eq!(out["multicam"]["future"], json!(true));
    }

    #[test]
    fn invalid_metadata_yields_no_tag() {
        for metadata in [
            json!(null),
            json!({}),
            json!({ "multicam": null }),
            json!({ "multicam": "x" }),
            json!({ "multicam": { "sourceId": "s" } }),
            json!({ "multicam": { "angleId": "a" } }),
            json!({ "multicam": { "sourceId": 1, "angleId": "a" } }),
            json!({ "multicam": { "sourceId": "s", "angleId": ["a"] } }),
            json!(["multicam"]),
        ] {
            assert_eq!(clip_multicam_tag(&metadata), None, "{metadata}");
            assert_eq!(clip_multicam_audio_tag(&metadata), None, "{metadata}");
        }
        assert_eq!(
            clip_multicam_audio_tag(&json!({ "multicamAudio": 3 })),
            None
        );
    }

    // --- sources from a project value (multicam-compat.test.ts:15-43) ---

    #[test]
    fn sources_from_value_absent_malformed_and_roundtrip() {
        assert!(multicam_sources_from_value(&json!({})).is_empty());
        assert!(multicam_sources_from_value(&json!({ "multicamSources": "x" })).is_empty());
        let project = json!({
            "multicamSources": [
                {
                    "id": "mcsrc_1", "name": "Take", "syncMethod": "audio",
                    "audio": { "mode": "follow" }, "createdAt": 1,
                    "angles": [
                        { "id": "a1", "name": "A", "mediaId": "media-scenes", "offset": 0, "duration": 6, "color": "#ef4444" },
                        { "id": "a2", "name": "B", "mediaId": "media-tone", "offset": 0.5, "duration": 6, "color": "#22c55e" }
                    ]
                },
                { "bogus": true }
            ]
        });
        let sources = multicam_sources_from_value(&project);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].angles[1].offset, 0.5);
        assert_eq!(sources[0].audio.mode(), "follow");
        assert!(get_multicam_source(&sources, "mcsrc_1").is_some());
        assert!(get_multicam_source(&sources, "gone").is_none());
    }

    #[test]
    fn audio_mode_fixed_wire_shape() {
        let mode: MulticamAudioMode =
            serde_json::from_value(json!({ "mode": "fixed", "angleId": "a2" })).unwrap();
        assert_eq!(mode.fixed_angle_id(), Some("a2"));
        assert_eq!(
            serde_json::to_value(&mode).unwrap(),
            json!({ "mode": "fixed", "angleId": "a2" })
        );
    }

    #[test]
    fn delete_source_requires_flatten_first() {
        let mut sources = vec![take1()];
        let metadatas = vec![json!({ "multicam": { "sourceId": "mcsrc_1", "angleId": "a1" } })];
        assert_eq!(
            delete_multicam_source(&mut sources, "mcsrc_1", &metadatas).unwrap_err(),
            "Flatten the clips that use this source first.".to_string()
        );
        assert_eq!(
            delete_multicam_source(&mut sources, "gone", &[]).unwrap_err(),
            "That multi-camera source no longer exists.".to_string()
        );
        delete_multicam_source(&mut sources, "mcsrc_1", &[json!({})]).unwrap();
        assert!(sources.is_empty());
    }

    // --- list / clip-at-time (fixed-audio.ts:108-120, source.ts:123-132) ---

    #[test]
    fn list_resolves_only_known_source_and_angle() {
        let sources = vec![take1()];
        let clips = vec![
            tagged_clip("c2", "cam2", "a2", 0.0, 5.0, 4.0),
            tagged_clip("c1", "cam1", "a1", 1.5, 6.5, 0.0),
            tagged_clip("cx", "cam9", "zz", 0.0, 5.0, 1.0),
        ];
        let refs = list_multicam_clips(&clips, &sources, None);
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].clip.id, "c1");
        assert_eq!(refs[0].angle.media_id, "cam1");
        assert_eq!(list_multicam_clips(&clips, &sources, Some("nope")).len(), 0);
    }

    #[test]
    fn clip_at_time_topmost_track_wins_and_shared_time() {
        let sources = vec![take1()];
        let mut lower = tagged_clip("lower", "cam1", "a1", 1.5, 11.5, 0.0);
        lower.track_index = 1;
        let mut upper = tagged_clip("upper", "cam2", "a2", 0.0, 10.0, 0.0);
        upper.track_index = 0;
        let clips = vec![lower, upper];
        let hit = multicam_clip_at_time(&clips, &sources, 2.0).unwrap();
        assert_eq!(hit.clip_ref.clip.id, "upper");
        // Cam2 media 2.0 at shared 2.0 + offset 1.5.
        assert_eq!(hit.shared_time, 3.5);
        // Window is [start, start+duration): the exact end misses.
        assert!(multicam_clip_at_time(&clips, &sources, 20.0).is_none());
        assert!(multicam_clip_at_time(&clips, &sources, 0.0).is_some());
    }

    // --- flatten (source.ts:553-591, source.test.ts:185-197) ---

    #[test]
    fn flatten_strips_tags_keeps_other_metadata_and_frames() {
        let mut clip = tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0);
        clip.metadata = Some(json!({
            "multicam": { "sourceId": "mcsrc_1", "angleId": "a1" },
            "multicamAudio": "mcsrc_1",
            "other": 7
        }));
        assert!(flatten_clip(&mut clip));
        assert_eq!(clip.metadata, Some(json!({ "other": 7 })));
        assert_eq!(clip.in_point, 1.5);
        assert_eq!(clip.media_id, "cam1");

        let mut bare = tagged_clip("c2", "cam1", "a1", 1.5, 20.0, 0.0);
        assert!(flatten_clip(&mut bare));
        assert_eq!(bare.metadata, None);
        assert!(!flatten_clip(&mut bare));
    }

    #[test]
    fn flatten_clips_locked_refusal_is_atomic_and_audio_stripped() {
        let sources = vec![take1()];
        let mut audio = PlainClip {
            metadata: Some(json!({ "multicamAudio": "mcsrc_1" })),
            ..tagged_clip("au", "cam3", "a3", 1.0, 6.0, 0.0)
        };
        audio.metadata = Some(json!({ "multicamAudio": "mcsrc_1" }));
        let mut clips = vec![tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0), audio];
        assert_eq!(flatten_multicam_clips(&mut clips, None).unwrap(), 2);
        assert!(list_multicam_clips(&clips, &sources, None).is_empty());
        assert_eq!(clips[1].metadata, None);
        assert_eq!(
            flatten_multicam_clips(&mut clips, None).unwrap_err(),
            "There are no multicam clips to flatten.".to_string()
        );

        let mut locked = tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0);
        locked.track_locked = true;
        let mut clips = vec![locked];
        let before = clips.clone();
        assert_eq!(
            flatten_multicam_clips(&mut clips, None).unwrap_err(),
            "Unlock the multicam track before flattening.".to_string()
        );
        assert_eq!(clips, before);
    }
}
