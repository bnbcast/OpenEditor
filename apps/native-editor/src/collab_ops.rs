//! Inbound collab op application at the typed-model level (slice 1,
//! `ci-logs/collab-ops-wire-spec.md` §3.2/§4): wire types mirroring
//! `packages/collab/src/protocol.ts`, a pure applier for
//! `clip/add|remove|move|trim|slip` and `timeline/toolEdit`
//! replicating the web executor/validator semantics
//! (`action-executor.ts` clip cases, `action-validator.ts` clip gates,
//! the registered `handlers/clip-timing.ts` slip handler and
//! `handlers/timeline-tool-edit.ts` + `editing/timeline-tool-edit.ts`
//! edit-list semantics), snapshot decoding, and sequence-contiguity
//! helpers. (`clip/trim` joined in T2975, `clip/slip` in T3122 and
//! `timeline/toolEdit` in T3123: the wire spec §1.2 lists them among
//! the action families and the server never interprets actions, so
//! they sequence like any other op.)
//!
//! Everything here is pure over [`model::Project`]: no mirror/UI
//! state is touched (the app rebuilds mirrors after applying, per
//! spec §3.2 step 3). Action types outside the slice return `false`
//! (inapplicable no-op; the room sequence still advances — spec
//! §3.1 "per-action failure on the sequenced path is silent").
//!
//! Outbound (T2817 §3b slice 1): a pure mirror-projection diff
//! ([`diff_projection`]) over [`CollabProjection`]s plus
//! advance-by-apply ([`advance_baseline`], reusing
//! [`apply_wire_op`] on a stored baseline project clone) so the
//! emitter and the slice-1 applier agree by construction and an
//! echo of our own ops diffs to nothing. Sending (op envelope
//! minting beyond the caller-supplied `op_id`/`base_seq`, pending
//! queue, ack/reject handling) stays app/session-side.
//!
//! Inbound with pending ops (T3059, spec §3.1 `client-engine`
//! `sequence()`/`rebuild()`): a foreign sequenced op advances the
//! CONFIRMED baseline only -- never the live doc in place, whose
//! state (pending effects included) would change the foreign
//! action's gates/one-sided fallbacks versus every other peer --
//! and the live doc is then rebuilt as `clone(new baseline) +
//! replay(pending)`. Pending ops replay VERBATIM (same `op_id`/
//! `base_seq`/`touches`): actions the applier now rejects are
//! dropped from the rebuilt live view only and named in
//! [`RebasedSequencedApply::inapplicable`], but the ops STAY
//! pending for the server's total-order verdict (ack splices on
//! own echo, `conflict` reject splices on `OpRejected` --
//! `room-core` `submit` is the authority; a locally pre-spliced
//! op could never be acked/resent). See
//! [`apply_sequenced_op_with_pending`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::model;

/// Slice-1 fallback duration for a constructed `clip/add` clip with
/// no `params.duration` (web executor default `5`, spec §3.2 note;
/// the web media-metadata conform is slice 2, spec D9).
pub const DEFAULT_CLIP_DURATION_SEC: f64 = 5.0;

/// One inner action: a serializable mirror of the core `Action`
/// (`protocol.ts:13-18`). `params` is untyped on the wire; the
/// per-type schemas live in `packages/core/src/types/actions.ts`.
/// Unknown fields are ignored (forward compatibility).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireAction {
    #[serde(rename = "type")]
    pub action_type: String,
    pub id: String,
    pub timestamp: i64,
    /// Untyped per-action params object (`Record<string, unknown>`).
    /// Absent parses as `null` so a param-less malformed action is a
    /// deterministic no-op at apply time rather than a parse failure
    /// of the whole op.
    #[serde(default)]
    pub params: Value,
}

impl WireAction {
    /// Construct an action (app/test convenience; wire parsing is
    /// plain serde).
    pub fn new(
        action_type: impl Into<String>,
        id: impl Into<String>,
        timestamp: i64,
        params: Value,
    ) -> Self {
        Self {
            action_type: action_type.into(),
            id: id.into(),
            timestamp,
            params,
        }
    }
}

/// One room op: one or more actions plus conflict metadata
/// (`protocol.ts:28-38`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireOp {
    pub op_id: String,
    pub base_seq: u64,
    pub actions: Vec<WireAction>,
    pub touches: Vec<String>,
    pub locks: Vec<String>,
}

/// A [`WireOp`] after server sequencing (`protocol.ts:40-45`).
/// Required fields are strict (no defaults) so an incomplete frame
/// fails to parse and the caller can fold it to its unknown path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequencedOp {
    #[serde(flatten)]
    pub op: WireOp,
    pub seq: u64,
    pub client_id: String,
    pub user_id: String,
    pub at: i64,
}

/// The `welcome.snapshot` payload (`protocol.ts:96`):
/// `{seq, project}` with `project` kept as an untruncated JSON value
/// (a bare stripped web `Project`; decode via
/// [`project_from_snapshot_value`]). Named struct instead of the
/// spec §4 tuple shorthand `(u64, Value)` — same data, readable
/// fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireSnapshot {
    pub seq: u64,
    pub project: Value,
}

/// Deterministic action-scoped id minting, replicating the web
/// remote-apply scheme exactly (executor `genId`, :431-441): while
/// applying a sequenced action, ids derive from the action id as
/// `` `${prefix}${action.id}-${counter++}` ``. The clip prefix is
/// `""`, so a `clip/add` without `params.clipId` mints
/// `` `${action.id}-0` ``. (No FNV/hash step exists in the web
/// scheme — the template above is the whole scheme, spec §1.3.)
pub fn mint_action_scoped_id(action_id: &str, counter: u64) -> String {
    format!("{action_id}-{counter}")
}

/// The id a slice-1 `clip/add` mints when `params.clipId` is absent:
/// `` `${action.id}-0` `` (executor counter starts at 0 per action;
/// slice-1 actions mint at most once).
pub fn mint_clip_id(action_id: &str) -> String {
    mint_action_scoped_id(action_id, 0)
}

/// Whether `seq` may apply on top of `confirmed` (spec §3.1: the
/// server total order is contiguous — `seq <= confirmed` is a
/// duplicate, anything past `confirmed + 1` is a gap the client must
/// resync past, and with no confirmed base yet an op cannot apply).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeqDecision {
    /// `seq == confirmed + 1`: apply, then confirmed becomes `seq`.
    Apply,
    /// `seq <= confirmed`: already applied; skip.
    Duplicate,
    /// `seq > confirmed + 1`: a predecessor is missing; do not apply.
    Gap,
    /// No confirmed base (no snapshot applied yet): cannot apply.
    NoBase,
}

/// Pure contiguity decision for one incoming sequence number.
pub fn seq_decision(confirmed: Option<u64>, seq: u64) -> SeqDecision {
    match confirmed {
        None => SeqDecision::NoBase,
        Some(confirmed) if seq <= confirmed => SeqDecision::Duplicate,
        Some(confirmed) if seq == confirmed.saturating_add(1) => SeqDecision::Apply,
        Some(_) => SeqDecision::Gap,
    }
}

/// Outcome of [`apply_sequenced_op`]: the contiguity decision, how
/// many actions returned `true`, and the confirmed seq afterwards
/// (unchanged unless the decision was `Apply` — per spec §3.1 the
/// seq advances even when every action was inapplicable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequencedApply {
    pub decision: SeqDecision,
    pub applied_actions: usize,
    pub confirmed_seq: Option<u64>,
}

/// Outcome of [`apply_ops_in_order`] (the `welcome.ops` tail): the
/// confirmed seq afterwards plus counts, and the decision that
/// stopped the run early (`Gap`/`NoBase`), if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WelcomeOpsOutcome {
    pub confirmed_seq: Option<u64>,
    pub applied_ops: usize,
    pub applied_actions: usize,
    pub stopped: Option<SeqDecision>,
}

/// Index of the track with `track_id`, if any.
pub fn find_track_index(project: &model::Project, track_id: &str) -> Option<usize> {
    project
        .timeline
        .tracks
        .iter()
        .position(|track| track.id == track_id)
}

/// `(track_index, clip_index)` of the first clip with `clip_id`
/// across all main-timeline tracks, if any. Sequence timelines are
/// out of slice-1 scope (spec D8): their clips are not found here.
pub fn find_clip_location(project: &model::Project, clip_id: &str) -> Option<(usize, usize)> {
    project.timeline.tracks.iter().enumerate().find_map(|(track_idx, track)| {
        track
            .clips
            .iter()
            .position(|clip| clip.id == clip_id)
            .map(|clip_idx| (track_idx, clip_idx))
    })
}

/// Whether any main-timeline track clip already uses `clip_id`.
pub fn clip_exists(project: &model::Project, clip_id: &str) -> bool {
    find_clip_location(project, clip_id).is_some()
}

fn params_obj(action: &WireAction) -> Option<&Map<String, Value>> {
    action.params.as_object()
}

fn param_str<'a>(params: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

fn param_f64(params: &Map<String, Value>, key: &str) -> Option<f64> {
    params.get(key).and_then(Value::as_f64)
}

/// A wire start time is valid only when present, finite and >= 0
/// (validator `startTime` gate, spec §3.2).
fn valid_start_time(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && *value >= 0.0)
}

fn finite_or(value: Option<f64>, fallback: f64) -> f64 {
    value.filter(|value| value.is_finite()).unwrap_or(fallback)
}

/// The web executor's default transform for a constructed clip
/// (executor :1095-1102) — deliberately *not*
/// `model::Transform::default()` (position 0.5/0.5, no `fitMode`).
fn web_default_transform_value() -> Value {
    json!({
        "position": {"x": 0.0, "y": 0.0},
        "scale": {"x": 1.0, "y": 1.0},
        "rotation": 0.0,
        "anchor": {"x": 0.5, "y": 0.5},
        "opacity": 1.0,
        "fitMode": "contain",
    })
}

/// `params.transform` shallow-merged over the web default
/// (executor :1120-1122). A non-object `params.transform` is
/// ignored (the merge spread would be a no-op for primitives in
/// spirit); a merged value that does not deserialize as a
/// [`model::Transform`] falls back to the pure default so clip
/// construction stays deterministic.
fn merged_transform_value(params_transform: Option<&Value>) -> Value {
    let default = web_default_transform_value();
    let merged = match params_transform {
        Some(Value::Object(overrides)) => {
            let mut obj = match default.as_object() {
                Some(obj) => obj.clone(),
                None => return default,
            };
            for (key, value) in overrides {
                obj.insert(key.clone(), value.clone());
            }
            Value::Object(obj)
        }
        _ => default.clone(),
    };
    if serde_json::from_value::<model::Transform>(merged.clone()).is_ok() {
        merged
    } else {
        default
    }
}

/// An optional clip list param (`effects`/`audioEffects`/
/// `keyframes`): the raw value when it deserializes as `Vec<T>`,
/// else the executor's `?? []` empty default.
fn vec_param_or_empty<T>(value: Option<&Value>) -> Value
where
    T: serde::de::DeserializeOwned,
{
    match value {
        Some(value) if value.is_array() => {
            match serde_json::from_value::<Vec<T>>(value.clone()) {
                Ok(_) => value.clone(),
                Err(_) => json!([]),
            }
        }
        _ => json!([]),
    }
}

/// `clip/add` (executor :1051-1139 + validator :649-706, spec
/// §3.2): append to the target track end unconditionally (no
/// overlap clamp/reject — overlapping clips are legal on the
/// converged timeline). Returns `false` without mutating when:
/// `trackId`/`mediaId`/`clipId` resolution fails, the track is
/// missing/locked, `mediaId` is not in the media library,
/// `startTime` is missing/non-finite/negative, the resolved clip id
/// already exists (spec D4 divergence: the web executor would
/// append a duplicate; native rejects because id-keyed mirror
/// mapping would be ambiguous), or a `sourceClip` does not parse
/// as a full [`model::Clip`].
fn apply_clip_add(project: &mut model::Project, action: &WireAction) -> bool {
    let Some(params) = params_obj(action) else {
        return false;
    };
    let Some(track_id) = param_str(params, "trackId") else {
        return false;
    };
    let track_id = track_id.to_string();
    let Some(start_time) = valid_start_time(param_f64(params, "startTime")) else {
        return false;
    };
    // Validator media gate: `params.mediaId` required and present
    // in the library, even on the `sourceClip` path (the executor
    // then takes the clip's own mediaId from `sourceClip`).
    let Some(media_id) = param_str(params, "mediaId") else {
        return false;
    };
    if media_id.is_empty()
        || !project
            .media_library
            .items
            .iter()
            .any(|item| item.id == media_id)
    {
        return false;
    }
    let media_id = media_id.to_string();
    // `params.clipId ?? mint(action.id, 0)` (executor :1106/:1111):
    // a present string wins verbatim; a missing/non-string clipId
    // mints action-scoped.
    let clip_id = match param_str(params, "clipId") {
        Some(clip_id) => clip_id.to_string(),
        None => mint_clip_id(&action.id),
    };
    if clip_exists(project, &clip_id) {
        return false;
    }
    let Some(track_idx) = find_track_index(project, &track_id) else {
        return false;
    };
    if project.timeline.tracks[track_idx].locked {
        return false;
    }

    let clip: model::Clip = match params.get("sourceClip") {
        // `sourceClip` present and non-null: full-clip path
        // (executor :1103-1109) — clone verbatim, override only
        // id/track/start.
        Some(source) if !source.is_null() => {
            match serde_json::from_value::<model::Clip>(source.clone()) {
                Ok(mut source_clip) => {
                    source_clip.id = clip_id;
                    source_clip.track_id = track_id.clone();
                    source_clip.start_time = start_time;
                    source_clip
                }
                Err(_) => return false,
            }
        }
        // Constructed-clip path (executor :1110-1133, simplified
        // per spec §3.2: no subclip-window/conform-speed handling —
        // slice 2, spec D9). `duration ?? 5.0`, `inPoint ?? 0`,
        // `outPoint ?? in + duration`, volume `?? 1`.
        _ => {
            let duration = finite_or(
                param_f64(params, "duration"),
                DEFAULT_CLIP_DURATION_SEC,
            );
            let in_point = finite_or(param_f64(params, "inPoint"), 0.0);
            let out_point = finite_or(param_f64(params, "outPoint"), in_point + duration);
            let mut obj = Map::new();
            obj.insert("id".to_string(), json!(clip_id));
            obj.insert("mediaId".to_string(), json!(media_id));
            obj.insert("trackId".to_string(), json!(track_id));
            obj.insert("startTime".to_string(), json!(start_time));
            obj.insert("duration".to_string(), json!(duration));
            obj.insert("inPoint".to_string(), json!(in_point));
            obj.insert("outPoint".to_string(), json!(out_point));
            obj.insert(
                "effects".to_string(),
                vec_param_or_empty::<model::Effect>(params.get("effects")),
            );
            obj.insert(
                "audioEffects".to_string(),
                vec_param_or_empty::<model::Effect>(params.get("audioEffects")),
            );
            obj.insert(
                "keyframes".to_string(),
                vec_param_or_empty::<model::Keyframe>(params.get("keyframes")),
            );
            obj.insert(
                "transform".to_string(),
                merged_transform_value(params.get("transform")),
            );
            obj.insert(
                "volume".to_string(),
                json!(finite_or(param_f64(params, "volume"), 1.0)),
            );
            // Executor-optional fields, included only when present
            // and well-typed (executor :1125-1132).
            if let Some(fade) = params.get("fade") {
                if serde_json::from_value::<model::ClipFade>(fade.clone()).is_ok() {
                    obj.insert("fade".to_string(), fade.clone());
                }
            }
            if let Some(speed) = param_f64(params, "speed").filter(|speed| speed.is_finite()) {
                obj.insert("speed".to_string(), json!(speed));
            }
            if let Some(reversed) = params.get("reversed").and_then(Value::as_bool) {
                obj.insert("reversed".to_string(), json!(reversed));
            }
            if let Some(audio_track_index) = params.get("audioTrackIndex").and_then(Value::as_i64)
            {
                obj.insert("audioTrackIndex".to_string(), json!(audio_track_index));
            }
            match serde_json::from_value::<model::Clip>(Value::Object(obj)) {
                Ok(clip) => clip,
                Err(_) => return false,
            }
        }
    };

    project.timeline.tracks[track_idx].clips.push(clip);
    true
}

/// `clip/remove` (executor :1159-1166 + validator :708-735, spec
/// §3.2): retain `id != clipId` across all tracks. `false` without
/// mutating when the clip is absent or its (containing) track is
/// locked.
fn apply_clip_remove(project: &mut model::Project, action: &WireAction) -> bool {
    let Some(params) = params_obj(action) else {
        return false;
    };
    let Some(clip_id) = param_str(params, "clipId") else {
        return false;
    };
    let clip_id = clip_id.to_string();
    let Some((track_idx, _)) = find_clip_location(project, &clip_id) else {
        return false;
    };
    if project.timeline.tracks[track_idx].locked {
        return false;
    }
    for track in &mut project.timeline.tracks {
        track.clips.retain(|clip| clip.id != clip_id);
    }
    true
}

/// `clip/move` (executor :1207-1241 + validator :837-899, spec
/// §3.2): remove the clip from its track and append it to the
/// target track (`params.trackId ?? source track`) with the new
/// `startTime`/`trackId`. No collision clamp (unlike the native
/// mirror `apply_move_clamped`). `false` without mutating when the
/// clip is absent, either track is absent/locked, a present
/// `trackId` is not a string, or `startTime` is invalid.
fn apply_clip_move(project: &mut model::Project, action: &WireAction) -> bool {
    let Some(params) = params_obj(action) else {
        return false;
    };
    let Some(clip_id) = param_str(params, "clipId") else {
        return false;
    };
    let clip_id = clip_id.to_string();
    let Some(start_time) = valid_start_time(param_f64(params, "startTime")) else {
        return false;
    };
    let Some((source_idx, clip_idx)) = find_clip_location(project, &clip_id) else {
        return false;
    };
    if project.timeline.tracks[source_idx].locked {
        return false;
    }
    let target_id: String = match params.get("trackId") {
        None => project.timeline.tracks[source_idx].id.clone(),
        Some(Value::String(track_id)) => track_id.clone(),
        Some(_) => return false,
    };
    let Some(target_idx) = find_track_index(project, &target_id) else {
        return false;
    };
    if project.timeline.tracks[target_idx].locked {
        return false;
    }
    let mut moved = project.timeline.tracks[source_idx].clips[clip_idx].clone();
    moved.start_time = start_time;
    moved.track_id = target_id;
    // Executor semantics: filter the clip out of the holding
    // track(s), then append the moved clone at the target end
    // (same-track moves therefore re-append at the end). Retain
    // across all tracks mirrors the executor map; in practice
    // only the source track holds the id.
    for track in &mut project.timeline.tracks {
        track.clips.retain(|clip| clip.id != clip_id);
    }
    project.timeline.tracks[target_idx].clips.push(moved);
    true
}

/// One present `inPoint`/`outPoint` param: finite and >= 0
/// (validator `clip/trim` gates, `action-validator.ts:928-950`).
/// Absence is handled by the caller (fall back to the clip's
/// existing point); a present-but-invalid value (including `null`
/// or a string) rejects the whole trim.
fn valid_trim_point(value: &Value) -> Option<f64> {
    value.as_f64().filter(|point| point.is_finite() && *point >= 0.0)
}

/// `clip/trim` (executor :1279-1302 + validator :901-979, spec §1.2
/// `actions.ts:209-211`; T2975): set `inPoint`/`outPoint` (each
/// falling back to the clip's existing point when absent) and
/// derive `duration = outPoint - inPoint` exactly as the web
/// executor does — `duration` is never itself a trim/move param.
/// `false` without mutating when: `clipId` is missing/not a string,
/// the clip is absent, its containing track is locked, a present
/// point is non-finite/negative/not a number, the effective window
/// is empty/inverted (`out <= in`), or a restricted media subclip
/// (`mediaTrimBounds`, `bins.ts:229-235`) would be exited by more
/// than the validator's `1e-6` tolerance. Two deliberate
/// strictness notes vs the web validator: the `out <= in` check
/// runs on the *effective* pair (web checks it only when both
/// params are present, but its executor would then derive a
/// non-positive duration from a one-sided trim — never a valid
/// converged state here), and validation is atomic across every
/// clip carrying the id (the executor maps all tracks; duplicated
/// ids are degenerate, but a reject must not half-apply).
fn apply_clip_trim(project: &mut model::Project, action: &WireAction) -> bool {
    let Some(params) = params_obj(action) else {
        return false;
    };
    let Some(clip_id) = param_str(params, "clipId") else {
        return false;
    };
    let clip_id = clip_id.to_string();
    let Some((source_idx, clip_idx)) = find_clip_location(project, &clip_id) else {
        return false;
    };
    if project.timeline.tracks[source_idx].locked {
        return false;
    }
    // Restricted-subclip bounds from the located clip's media
    // (validator :962-978): only when the media item carries a
    // subclip with `restrictTrims`.
    let located = &project.timeline.tracks[source_idx].clips[clip_idx];
    let bounds = project
        .media_library
        .items
        .iter()
        .find(|item| item.id == located.media_id)
        .and_then(|item| item.subclip.as_ref())
        .filter(|subclip| subclip.restrict_trims)
        .map(|subclip| (subclip.in_point, subclip.out_point));

    // Pass 1 (read-only): effective window per matching clip.
    let mut planned: Vec<(usize, usize, f64, f64)> = Vec::new();
    for (track_idx, track) in project.timeline.tracks.iter().enumerate() {
        for (clip_idx, clip) in track.clips.iter().enumerate() {
            if clip.id != clip_id {
                continue;
            }
            let in_point = match params.get("inPoint") {
                None => clip.in_point,
                Some(value) => match valid_trim_point(value) {
                    Some(point) => point,
                    None => return false,
                },
            };
            let out_point = match params.get("outPoint") {
                None => clip.out_point,
                Some(value) => match valid_trim_point(value) {
                    Some(point) => point,
                    None => return false,
                },
            };
            if !(out_point > in_point) {
                return false;
            }
            if let Some((min, max)) = bounds {
                if in_point < min - 1e-6 || out_point > max + 1e-6 {
                    return false;
                }
            }
            planned.push((track_idx, clip_idx, in_point, out_point));
        }
    }
    if planned.is_empty() {
        return false;
    }
    // Pass 2: mutate (executor semantics: every clip with the id,
    // `duration = out - in`).
    for (track_idx, clip_idx, in_point, out_point) in planned {
        let clip = &mut project.timeline.tracks[track_idx].clips[clip_idx];
        clip.in_point = in_point;
        clip.out_point = out_point;
        clip.duration = out_point - in_point;
    }
    true
}

/// The compound-clip source duration for `metadata`, when it names
/// a compound present in `project.compound_clips` with a numeric
/// `content.duration` (web `project.compoundClips?.find(item =>
/// item.id === clip.metadata?.compoundClipId)?.content.duration`,
/// `clip-timing.ts:84-87`).
fn compound_source_duration(project: &model::Project, metadata: Option<&Value>) -> Option<f64> {
    let compound_id = metadata?.get("compoundClipId")?.as_str()?;
    project
        .compound_clips
        .as_ref()?
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(compound_id))?
        .get("content")?
        .get("duration")?
        .as_f64()
}

/// The source duration slip/source-bounds consult: compound content
/// duration first, then the media item's metadata duration
/// (`clip-timing.ts:83-89`: `compound?.content.duration ??
/// mediaLibrary...metadata.duration`).
fn source_duration(project: &model::Project, clip: &model::Clip) -> Option<f64> {
    compound_source_duration(project, clip.metadata.as_ref()).or_else(|| {
        project
            .media_library
            .items
            .iter()
            .find(|item| item.id == clip.media_id)
            .map(|item| item.metadata.duration)
    })
}

/// `clip/slip` (handler `clip-timing.ts:74-142`): shift the clip's
/// source window by `delta`, keeping its span and timeline duration
/// (the handler patches `inPoint`/`outPoint` only; `duration` and
/// `startTime` stay). The target window is `inPoint = max(0,
/// min(maximum, inPoint + delta))`, `outPoint = inPoint + span`, where
/// `span` and `maximum` come from the FIRST clip carrying the id
/// (`findClip`) but every clip with the id is patched (`patchClip`
/// maps all tracks). `maximum` is `max(0, source - span)` when the
/// source duration is finite and positive, else unbounded. `false`
/// without mutating when the validator gates fail: `clipId`
/// missing/not a string, clip absent, containing track locked, source
/// present but `outPoint` beyond it, `delta` missing/non-finite, or
/// the clip's own `inPoint`/`outPoint` non-finite / `inPoint < 0` /
/// `outPoint < inPoint`. Also syncs a matching `nestedInstances`
/// record from the patched first clip (`patchClip`'s nested-instance
/// bookkeeping).
fn apply_clip_slip(project: &mut model::Project, action: &WireAction) -> bool {
    let Some(params) = params_obj(action) else {
        return false;
    };
    let Some(clip_id) = param_str(params, "clipId") else {
        return false;
    };
    let clip_id = clip_id.to_string();
    let Some(delta) = param_f64(params, "delta").filter(|delta| delta.is_finite()) else {
        return false;
    };
    let Some((track_idx, clip_idx)) = find_clip_location(project, &clip_id) else {
        return false;
    };
    if project.timeline.tracks[track_idx].locked {
        return false;
    }
    let located = &project.timeline.tracks[track_idx].clips[clip_idx];
    if !located.in_point.is_finite()
        || located.in_point < 0.0
        || !located.out_point.is_finite()
        || located.out_point < located.in_point
    {
        return false;
    }
    let source = source_duration(project, located);
    if source.is_some_and(|source| {
        source.is_finite() && source > 0.0 && located.out_point > source
    }) {
        return false;
    }
    let span = located.out_point - located.in_point;
    let maximum = match source {
        Some(source) if source.is_finite() && source > 0.0 => (source - span).max(0.0),
        _ => f64::INFINITY,
    };
    let in_point = (located.in_point + delta).min(maximum).max(0.0);
    let out_point = in_point + span;
    for track in &mut project.timeline.tracks {
        for clip in &mut track.clips {
            if clip.id == clip_id {
                clip.in_point = in_point;
                clip.out_point = out_point;
            }
        }
    }
    // patchClip's nested-instance sync: a record carrying the clip id
    // adopts the patched first clip's timing fields (other keys kept).
    let has_nested = project.nested_instances.as_ref().is_some_and(|instances| {
        instances
            .iter()
            .any(|instance| instance.get("id").and_then(Value::as_str) == Some(clip_id.as_str()))
    });
    if has_nested {
        let Some((first_track, first_clip)) = find_clip_location(project, &clip_id) else {
            return true;
        };
        let clip = &project.timeline.tracks[first_track].clips[first_clip];
        let (start_time, duration, in_point, out_point) =
            (clip.start_time, clip.duration, clip.in_point, clip.out_point);
        if let Some(instances) = project.nested_instances.as_mut() {
            for instance in instances.iter_mut() {
                if instance.get("id").and_then(Value::as_str) != Some(clip_id.as_str()) {
                    continue;
                }
                let Some(obj) = instance.as_object_mut() else {
                    continue;
                };
                obj.insert("startTime".to_string(), json!(start_time));
                obj.insert("duration".to_string(), json!(duration));
                obj.insert("inPoint".to_string(), json!(in_point));
                obj.insert("outPoint".to_string(), json!(out_point));
            }
        }
    }
    true
}


// ---------------------------------------------------------------------
// `timeline/toolEdit` (T3123)
// ---------------------------------------------------------------------
//
// Generic timeline edit list (`TimelineToolItemEdit[]`,
// `timeline-tool-edit.ts:41-56`): each entry replaces, removes or
// inserts one item of a named collection from `before`/`after`
// snapshots. The web validator/apply pair
// (`timeline-tool-edit.ts:676-875`) is the semantic source; this
// applier validates the whole list first and commits on success, so a
// failing gate never leaves a half-edited project. Deliberate native
// divergences, all on the lenient side:
// * `before` comparison is structural JSON equality with numbers
//   compared as f64, a null field equal to an absent one, and extra
//   fields on the current item ignored (web compares
//   `JSON.stringify` after an identity fast path native cannot have);
// * the graphic-instance reconcile and `modifiedAt` stamp of the web
//   apply stay app side (the caller rebuilds mirrors and marks dirty);
// * an unknown edit kind rejects the action instead of validating as
//   an empty collection and applying nothing.

/// Web `EPS` (`timeline-tool-edit.ts:90`).
const TOOL_EDIT_EPS: f64 = 1e-7;

/// One parsed `timeline/toolEdit` item edit
/// (`TimelineToolItemEdit`, `timeline-tool-edit.ts:41-56`).
#[derive(Debug, Clone, PartialEq)]
struct ToolEdit {
    kind: String,
    id: String,
    /// Declared target track (`""` when absent: timeline-level edits do
    /// not need one).
    track_id: String,
    index: usize,
    before: Option<Value>,
    after: Option<Value>,
}

impl ToolEdit {
    fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let kind = obj.get("kind")?.as_str()?.to_string();
        if !tool_edit_kind_known(&kind) {
            return None;
        }
        Some(Self {
            kind,
            id: obj.get("id")?.as_str()?.to_string(),
            track_id: obj
                .get("trackId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            index: obj
                .get("index")
                .and_then(Value::as_f64)
                .filter(|index| index.is_finite())
                .map(|index| index.max(0.0) as usize)
                .unwrap_or(0),
            before: obj.get("before").filter(|value| !value.is_null()).cloned(),
            after: obj.get("after").filter(|value| !value.is_null()).cloned(),
        })
    }
}

/// The `kind` union this applier understands (`TimelineItemKind` plus
/// transition/nested/mask/particle/marker/subtitle/track).
fn tool_edit_kind_known(kind: &str) -> bool {
    matches!(
        kind,
        "media"
            | "transition"
            | "track"
            | "marker"
            | "subtitle"
            | "text"
            | "shape"
            | "svg"
            | "sticker"
            | "adjustment"
            | "motion"
            | "nested"
            | "mask"
            | "particle"
    )
}

/// `kind in collections` (`timeline-tool-edit.ts:81-88`).
fn is_tool_collection_kind(kind: &str) -> bool {
    matches!(
        kind,
        "text" | "shape" | "svg" | "sticker" | "adjustment" | "motion"
    )
}

/// Serialized JSON of a typed model item (the model structs are serde
/// mirrors of the web objects).
fn value_of<T: Serialize>(item: &T) -> Value {
    serde_json::to_value(item).unwrap_or(Value::Null)
}

/// Id of an untyped collection item (`Value` objects carry `id`).
fn item_id(item: &Value) -> Option<&str> {
    item.get("id").and_then(Value::as_str)
}

/// Project-`extra` array collection (`adjustmentLayers`,
/// `particleEffects`): absent or non-array reads as empty.
fn extra_array<'a>(project: &'a model::Project, key: &str) -> &'a [Value] {
    project
        .extra
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// JS truthiness of a JSON value (web reads `clip.metadata?.motionClip`
/// as a condition).
fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number
            .as_f64()
            .is_some_and(|number| number != 0.0 && !number.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `before` snapshot comparison: structural JSON equality with numbers
/// compared as f64 (JS has one number type), object key order
/// ignored, and a key the current item lacks equal to a null in
/// `before` (native typed serialization omits absent optionals the web
/// object may carry as null). Keys present on the current item but not
/// in `before` are ignored: `before` may predate fields web dropped as
/// `undefined` on the wire.
fn json_matches(current: &Value, before: &Value) -> bool {
    match (current, before) {
        (Value::Number(current), Value::Number(before)) => {
            match (current.as_f64(), before.as_f64()) {
                (Some(current), Some(before)) => current == before,
                _ => false,
            }
        }
        (Value::Array(current), Value::Array(before)) => {
            current.len() == before.len()
                && current
                    .iter()
                    .zip(before)
                    .all(|(current, before)| json_matches(current, before))
        }
        (Value::Object(current), Value::Object(before)) => before.iter().all(|(key, before)| {
            current
                .get(key)
                .map_or(before.is_null(), |current| json_matches(current, before))
        }),
        _ => current == before,
    }
}

/// `entries(project)` owner index for mask/particle attachment
/// validation (`timeline-tool-edit.ts:682-685`): item id -> track id
/// for media clips then the collection kinds, later duplicates
/// winning.
fn tool_owner_entries(project: &model::Project) -> BTreeMap<String, String> {
    let mut owners = BTreeMap::new();
    for track in &project.timeline.tracks {
        for clip in &track.clips {
            owners.insert(clip.id.clone(), clip.track_id.clone());
        }
    }
    for clip in project.text_clips.as_deref().unwrap_or(&[]) {
        owners.insert(clip.id.clone(), clip.track_id.clone());
    }
    for clip in project.shape_clips.as_deref().unwrap_or(&[]) {
        owners.insert(clip.id.clone(), clip.track_id.clone());
    }
    for clip in project.svg_clips.as_deref().unwrap_or(&[]) {
        owners.insert(clip.id.clone(), clip.track_id.clone());
    }
    for clip in project.sticker_clips.as_deref().unwrap_or(&[]) {
        owners.insert(clip.id.clone(), clip.track_id.clone());
    }
    for item in extra_array(project, "adjustmentLayers") {
        if let (Some(id), Some(track_id)) = (item_id(item), item.get("trackId").and_then(Value::as_str))
        {
            owners.insert(id.to_string(), track_id.to_string());
        }
    }
    for item in project.motion_instances.as_deref().unwrap_or(&[]) {
        if let (Some(id), Some(track_id)) = (item_id(item), item.get("trackId").and_then(Value::as_str))
        {
            owners.insert(id.to_string(), track_id.to_string());
        }
    }
    owners
}

/// Current value of the item an edit addresses (`collection(project,
/// edit)` + first-id-wins lookup, `timeline-tool-edit.ts:657-698`),
/// `None` when absent.
fn tool_edit_current(project: &model::Project, edit: &ToolEdit) -> Option<Value> {
    let track = project
        .timeline
        .tracks
        .iter()
        .find(|track| track.id == edit.track_id);
    match edit.kind.as_str() {
        "track" => project
            .timeline
            .tracks
            .iter()
            .find(|track| track.id == edit.id)
            .map(value_of),
        "marker" => project
            .timeline
            .markers
            .iter()
            .find(|marker| marker.id == edit.id)
            .map(value_of),
        "subtitle" => project
            .timeline
            .subtitles
            .iter()
            .find(|subtitle| subtitle.id == edit.id)
            .map(value_of),
        "media" => track?
            .clips
            .iter()
            .find(|clip| clip.id == edit.id)
            .map(value_of),
        "transition" => track?
            .transitions
            .iter()
            .find(|transition| transition.id == edit.id)
            .map(value_of),
        "text" => project
            .text_clips
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .find(|clip| clip.id == edit.id)
            .map(value_of),
        "shape" => project
            .shape_clips
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .find(|clip| clip.id == edit.id)
            .map(value_of),
        "svg" => project
            .svg_clips
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .find(|clip| clip.id == edit.id)
            .map(value_of),
        "sticker" => project
            .sticker_clips
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .find(|clip| clip.id == edit.id)
            .map(value_of),
        "adjustment" => extra_array(project, "adjustmentLayers")
            .iter()
            .find(|item| item_id(item) == Some(edit.id.as_str()))
            .cloned(),
        "motion" => project
            .motion_instances
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .find(|item| item_id(item) == Some(edit.id.as_str()))
            .cloned(),
        "nested" => project
            .nested_instances
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .find(|item| item_id(item) == Some(edit.id.as_str()))
            .cloned(),
        "mask" => project
            .masks
            .iter()
            .find(|mask| mask.id == edit.id)
            .map(value_of),
        "particle" => extra_array(project, "particleEffects")
            .iter()
            .find(|item| item_id(item) == Some(edit.id.as_str()))
            .cloned(),
        _ => None,
    }
}

/// The web `validateTimelineToolEdits` gates plus the edit-list
/// envelope (`timeline-tool-edit.ts:676-771`), `true` when the whole
/// list may apply.
fn validate_tool_edits(project: &model::Project, edits: &[ToolEdit]) -> bool {
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let needs_owners = edits
        .iter()
        .any(|edit| edit.after.is_some() && (edit.kind == "mask" || edit.kind == "particle"));
    let mut owners = if needs_owners {
        Some(tool_owner_entries(project))
    } else {
        None
    };
    if let Some(owners) = owners.as_mut() {
        for edit in edits {
            if edit.kind == "media" || is_tool_collection_kind(&edit.kind) {
                match &edit.after {
                    Some(after) => {
                        if let Some(track_id) = after.get("trackId").and_then(Value::as_str) {
                            owners.insert(edit.id.clone(), track_id.to_string());
                        }
                    }
                    None => {
                        owners.remove(&edit.id);
                    }
                }
            }
        }
    }
    let mut known_tracks: Vec<(String, bool)> = project
        .timeline
        .tracks
        .iter()
        .map(|track| (track.id.clone(), track.locked))
        .collect();
    for edit in edits {
        if edit.kind == "track" && edit.before.is_none() {
            if let Some(after) = &edit.after {
                known_tracks.push((
                    after
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    after.get("locked").and_then(Value::as_bool).unwrap_or(false),
                ));
            }
        }
    }
    for edit in edits {
        if !seen.insert((edit.kind.clone(), edit.id.clone())) {
            return false;
        }
        if edit.kind == "track" {
            let exists = project
                .timeline
                .tracks
                .iter()
                .any(|track| track.id == edit.id);
            if exists != edit.before.is_some() {
                return false;
            }
            if edit.after.as_ref().is_some_and(|after| {
                after.get("id").and_then(Value::as_str) != Some(edit.id.as_str())
            }) {
                return false;
            }
            continue;
        }
        let timeline_level = edit.kind == "marker" || edit.kind == "subtitle";
        if !timeline_level
            && !known_tracks
                .iter()
                .find(|(id, _)| id == &edit.track_id)
                .is_some_and(|(_, locked)| !locked)
        {
            return false;
        }
        let current = tool_edit_current(project, edit);
        let unchanged = match (&current, &edit.before) {
            (None, None) => true,
            (Some(current), Some(before)) => json_matches(current, before),
            _ => false,
        };
        if !unchanged {
            return false;
        }
        if edit.after.as_ref().is_some_and(|after| {
            after.get("id").and_then(Value::as_str) != Some(edit.id.as_str())
        }) {
            return false;
        }
        if timeline_level {
            continue;
        }
        let Some(after) = &edit.after else {
            continue;
        };
        if edit.kind == "mask" || edit.kind == "particle" {
            let owner = after
                .get("clipId")
                .and_then(Value::as_str)
                .and_then(|clip_id| owners.as_ref()?.get(clip_id));
            if owner != Some(&edit.track_id) {
                return false;
            }
        } else if edit.kind != "transition" {
            if after.get("trackId").and_then(Value::as_str) != Some(edit.track_id.as_str()) {
                return false;
            }
            let start = after.get("startTime").and_then(Value::as_f64);
            let duration = after.get("duration").and_then(Value::as_f64);
            if !start.is_some_and(|start| start.is_finite() && start >= 0.0)
                || !duration.is_some_and(|duration| duration.is_finite() && duration > 0.0)
            {
                return false;
            }
            if edit.kind == "media" && !media_clip_edit_within_source(project, edit, after) {
                return false;
            }
        }
    }
    true
}

/// The `media` branch of the tool-edit bounds check
/// (`timeline-tool-edit.ts:748-768`): finite source window and
/// `outPoint` within the source limit (image/motion clips exempt).
fn media_clip_edit_within_source(
    project: &model::Project,
    edit: &ToolEdit,
    after: &Value,
) -> bool {
    let Ok(clip) = serde_json::from_value::<model::Clip>(after.clone()) else {
        return false;
    };
    if !clip.in_point.is_finite()
        || !clip.out_point.is_finite()
        || clip.in_point < -TOOL_EDIT_EPS
        || clip.out_point < clip.in_point
    {
        return false;
    }
    let is_image = project
        .media_library
        .items
        .iter()
        .find(|item| item.id == clip.media_id)
        .is_some_and(|item| item.media_type == model::MediaType::Image);
    let motion_clip = clip
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get("motionClip"))
        .is_some_and(js_truthy);
    if is_image || motion_clip {
        return true;
    }
    // A Replace edit swaps the footage: bound by the NEW media, but
    // keep the before clip when the media id is unchanged
    // (`timeline-tool-edit.ts:760-765`).
    let (metadata, fallback) = match &edit.before {
        Some(before)
            if before.get("mediaId").and_then(Value::as_str) == Some(clip.media_id.as_str()) =>
        {
            (
                before.get("metadata"),
                before
                    .get("outPoint")
                    .and_then(Value::as_f64)
                    .unwrap_or(f64::INFINITY),
            )
        }
        _ => (clip.metadata.as_ref(), clip.out_point),
    };
    clip.out_point
        <= source_limit_value(project, &clip.media_id, metadata, fallback) + TOOL_EDIT_EPS
}

/// The web `sourceLimit` (`timeline-tool-edit.ts:116-130`): compound
/// duration, else media metadata duration when finite and positive,
/// else `fallback` (the consulted clip's own `outPoint`, `+inf` when the
/// web value would be `undefined`).
fn source_limit_value(
    project: &model::Project,
    media_id: &str,
    metadata: Option<&Value>,
    fallback: f64,
) -> f64 {
    let source = compound_source_duration(project, metadata).or_else(|| {
        project
            .media_library
            .items
            .iter()
            .find(|item| item.id == media_id)
            .map(|item| item.metadata.duration)
    });
    match source {
        Some(duration) if duration.is_finite() && duration > 0.0 => duration,
        _ => fallback,
    }
}

/// `replace` from `timeline-tool-edit.ts:776-793` over typed items:
/// swap/remove by id (`after: null`), then insert brand-new items at
/// their `index` in ascending order. `None` when an `after` fails to
/// deserialize as `T` (the validation pass rejects such a list first,
/// so a failure here only happens on unvalidated input).
fn tool_replace<T>(
    items: &[T],
    changes: &[&ToolEdit],
    id_of: impl Fn(&T) -> &str,
) -> Option<Vec<T>>
where
    T: Clone + serde::de::DeserializeOwned,
{
    let mut by_id: BTreeMap<&str, Option<&Value>> = BTreeMap::new();
    for edit in changes {
        by_id.insert(edit.id.as_str(), edit.after.as_ref());
    }
    let mut result: Vec<T> = Vec::with_capacity(items.len() + changes.len());
    for item in items {
        match by_id.get(id_of(item)) {
            Some(Some(after)) => result.push(serde_json::from_value(Value::clone(after)).ok()?),
            Some(None) => {}
            None => result.push(item.clone()),
        }
    }
    let mut inserts: Vec<&ToolEdit> = changes
        .iter()
        .copied()
        .filter(|edit| edit.before.is_none() && edit.after.is_some())
        .collect();
    inserts.sort_by_key(|edit| edit.index);
    for edit in inserts {
        let after = edit.after.as_ref()?;
        result.insert(
            result.len().min(edit.index),
            serde_json::from_value(Value::clone(after)).ok()?,
        );
    }
    Some(result)
}

/// [`tool_replace`] for untyped collection items (`Value` objects with
/// an `id`): a re-inserted `after` is used verbatim.
fn tool_replace_values(items: &[Value], changes: &[&ToolEdit]) -> Vec<Value> {
    let mut by_id: BTreeMap<&str, Option<&Value>> = BTreeMap::new();
    for edit in changes {
        by_id.insert(edit.id.as_str(), edit.after.as_ref());
    }
    let mut result: Vec<Value> = Vec::with_capacity(items.len() + changes.len());
    for item in items {
        match item_id(item).and_then(|id| by_id.get(id)) {
            Some(Some(after)) => result.push(Value::clone(after)),
            Some(None) => {}
            None => result.push(item.clone()),
        }
    }
    let mut inserts: Vec<&ToolEdit> = changes
        .iter()
        .copied()
        .filter(|edit| edit.before.is_none() && edit.after.is_some())
        .collect();
    inserts.sort_by_key(|edit| edit.index);
    for edit in inserts {
        if let Some(after) = &edit.after {
            result.insert(result.len().min(edit.index), after.clone());
        }
    }
    result
}

/// Every edit of one `kind`, in authored order.
fn tool_changes<'a>(edits: &'a [ToolEdit], kind: &str) -> Vec<&'a ToolEdit> {
    edits.iter().filter(|edit| edit.kind == kind).collect()
}

/// Apply a tool-edit group to one optional typed collection:
/// untouched when the group is empty, otherwise the web `replace`
/// result becomes a present collection (even when it empties).
fn apply_typed_collection<T>(
    target: &mut Option<Vec<T>>,
    changes: &[&ToolEdit],
    id_of: impl Fn(&T) -> &str,
) -> bool
where
    T: Clone + serde::de::DeserializeOwned,
{
    if changes.is_empty() {
        return true;
    }
    match tool_replace(target.as_deref().unwrap_or(&[]), changes, id_of) {
        Some(replaced) => {
            *target = Some(replaced);
            true
        }
        None => false,
    }
}

/// `timedEnd` (`project-duration.ts:6-10`): finite-clamped start plus
/// duration, both floored at zero.
fn timed_end(start: f64, duration: f64) -> f64 {
    let start = if start.is_finite() { start } else { 0.0 };
    let duration = if duration.is_finite() { duration } else { 0.0 };
    start.max(0.0) + duration.max(0.0)
}

/// Live-timeline scoping of [`calculate_project_duration`]
/// (`project-duration.ts:16-23`): with several sequences the overlay and
/// nest-instance collections are shared, so only live items count.
struct DurationScope<'a> {
    scoped: bool,
    track_ids: &'a BTreeSet<&'a str>,
    clip_ids: &'a BTreeSet<&'a str>,
}

impl DurationScope<'_> {
    fn include(
        &self,
        max_end: &mut f64,
        start: f64,
        duration: f64,
        track_id: Option<&str>,
        id: Option<&str>,
        by_clip: bool,
    ) {
        if self.scoped {
            if by_clip {
                if !self.clip_ids.contains(id.unwrap_or_default()) {
                    return;
                }
            } else if let Some(track_id) = track_id {
                if !self.track_ids.contains(track_id) {
                    return;
                }
            }
        }
        *max_end = max_end.max(timed_end(start, duration));
    }

    fn include_value(&self, max_end: &mut f64, item: &Value, by_clip: bool) {
        self.include(
            max_end,
            item.get("startTime").and_then(Value::as_f64).unwrap_or(0.0),
            item.get("duration").and_then(Value::as_f64).unwrap_or(0.0),
            item.get("trackId").and_then(Value::as_str),
            item.get("id").and_then(Value::as_str),
            by_clip,
        );
    }
}

/// `calculateProjectDuration` (`project-duration.ts:14-43`): the last
/// authored frame across every timeline surface, scoped to the live
/// timeline when the project holds several sequences.
fn calculate_project_duration(project: &model::Project) -> f64 {
    let scoped = project
        .sequences
        .as_ref()
        .is_some_and(|sequences| sequences.len() > 1);
    let track_ids: BTreeSet<&str> = project
        .timeline
        .tracks
        .iter()
        .map(|track| track.id.as_str())
        .collect();
    let clip_ids: BTreeSet<&str> = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| track.clips.iter().map(|clip| clip.id.as_str()))
        .collect();
    let scope = DurationScope {
        scoped,
        track_ids: &track_ids,
        clip_ids: &clip_ids,
    };
    let mut max_end = 0.0f64;
    for track in &project.timeline.tracks {
        for clip in &track.clips {
            scope.include(
                &mut max_end,
                clip.start_time,
                clip.duration,
                Some(&clip.track_id),
                Some(&clip.id),
                false,
            );
        }
    }
    for clip in project.text_clips.as_deref().unwrap_or(&[]) {
        scope.include(
            &mut max_end,
            clip.start_time,
            clip.duration,
            Some(&clip.track_id),
            Some(&clip.id),
            false,
        );
    }
    for clip in project.shape_clips.as_deref().unwrap_or(&[]) {
        scope.include(
            &mut max_end,
            clip.start_time,
            clip.duration,
            Some(&clip.track_id),
            Some(&clip.id),
            false,
        );
    }
    for clip in project.svg_clips.as_deref().unwrap_or(&[]) {
        scope.include(
            &mut max_end,
            clip.start_time,
            clip.duration,
            Some(&clip.track_id),
            Some(&clip.id),
            false,
        );
    }
    for clip in project.sticker_clips.as_deref().unwrap_or(&[]) {
        scope.include(
            &mut max_end,
            clip.start_time,
            clip.duration,
            Some(&clip.track_id),
            Some(&clip.id),
            false,
        );
    }
    for item in extra_array(project, "adjustmentLayers") {
        scope.include_value(&mut max_end, item, false);
    }
    for item in project.nested_instances.as_deref().unwrap_or(&[]) {
        scope.include_value(&mut max_end, item, true);
    }
    for item in project.motion_instances.as_deref().unwrap_or(&[]) {
        scope.include_value(&mut max_end, item, false);
    }
    for subtitle in &project.timeline.subtitles {
        let end_time = if subtitle.end_time.is_finite() {
            subtitle.end_time
        } else {
            0.0
        };
        max_end = max_end.max(end_time.max(0.0));
    }
    max_end
}

/// Post-apply bookkeeping for nested sequences
/// (`timeline-tool-edit.ts:847-869`): instances without an explicit
/// `nested` edit adopt the timing of their media clip when that clip
/// was edited.
fn sync_nested_instances_after_tool_edit(project: &mut model::Project, edits: &[ToolEdit]) {
    let explicit: BTreeSet<&str> = edits
        .iter()
        .filter(|edit| edit.kind == "nested")
        .map(|edit| edit.id.as_str())
        .collect();
    let mut clips: BTreeMap<&str, model::Clip> = BTreeMap::new();
    for edit in edits.iter().filter(|edit| edit.kind == "media") {
        if let Some(after) = &edit.after {
            if let Ok(clip) = serde_json::from_value::<model::Clip>(after.clone()) {
                clips.insert(edit.id.as_str(), clip);
            }
        }
    }
    let Some(instances) = project.nested_instances.as_mut() else {
        return;
    };
    for instance in instances.iter_mut() {
        let Some(id) = instance
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        if explicit.contains(id.as_str()) {
            continue;
        }
        let Some(clip) = clips.get(id.as_str()) else {
            continue;
        };
        let Some(obj) = instance.as_object_mut() else {
            continue;
        };
        obj.insert("startTime".to_string(), json!(clip.start_time));
        obj.insert("duration".to_string(), json!(clip.duration));
        obj.insert("inPoint".to_string(), json!(clip.in_point));
        obj.insert("outPoint".to_string(), json!(clip.out_point));
    }
}

/// Mutating half of the web apply (`applyTimelineToolEdits`,
/// `timeline-tool-edit.ts:772-875`) on an already-validated list.
/// `false` only when an `after` fails to deserialize into its typed
/// collection (the caller runs this on a clone, so nothing commits).
fn apply_tool_edits(project: &mut model::Project, edits: &[ToolEdit]) -> bool {
    let track_edits = tool_changes(edits, "track");
    if !track_edits.is_empty() {
        match tool_replace(&project.timeline.tracks, &track_edits, |track: &model::Track| {
            track.id.as_str()
        }) {
            Some(tracks) => project.timeline.tracks = tracks,
            None => return false,
        }
    }
    let media = tool_changes(edits, "media");
    let transitions = tool_changes(edits, "transition");
    for track in &mut project.timeline.tracks {
        let targeted: Vec<&ToolEdit> = media
            .iter()
            .copied()
            .filter(|edit| edit.track_id == track.id)
            .collect();
        if !targeted.is_empty() {
            match tool_replace(&track.clips, &targeted, |clip: &model::Clip| clip.id.as_str()) {
                Some(clips) => track.clips = clips,
                None => return false,
            }
        }
        let targeted: Vec<&ToolEdit> = transitions
            .iter()
            .copied()
            .filter(|edit| edit.track_id == track.id)
            .collect();
        if !targeted.is_empty() {
            match tool_replace(
                &track.transitions,
                &targeted,
                |transition: &model::Transition| transition.id.as_str(),
            ) {
                Some(transitions) => track.transitions = transitions,
                None => return false,
            }
        }
    }
    if !apply_typed_collection(
        &mut project.text_clips,
        &tool_changes(edits, "text"),
        |clip: &model::TextClip| clip.id.as_str(),
    ) {
        return false;
    }
    if !apply_typed_collection(
        &mut project.shape_clips,
        &tool_changes(edits, "shape"),
        |clip: &model::ShapeClip| clip.id.as_str(),
    ) {
        return false;
    }
    if !apply_typed_collection(
        &mut project.svg_clips,
        &tool_changes(edits, "svg"),
        |clip: &model::SVGClip| clip.id.as_str(),
    ) {
        return false;
    }
    if !apply_typed_collection(
        &mut project.sticker_clips,
        &tool_changes(edits, "sticker"),
        |clip: &model::StickerClip| clip.id.as_str(),
    ) {
        return false;
    }
    let adjustment = tool_changes(edits, "adjustment");
    if !adjustment.is_empty() {
        let replaced = tool_replace_values(extra_array(project, "adjustmentLayers"), &adjustment);
        project
            .extra
            .insert("adjustmentLayers".to_string(), Value::Array(replaced));
    }
    let motion = tool_changes(edits, "motion");
    if !motion.is_empty() {
        let replaced =
            tool_replace_values(project.motion_instances.as_deref().unwrap_or(&[]), &motion);
        project.motion_instances = Some(replaced);
    }
    let markers = tool_changes(edits, "marker");
    if !markers.is_empty() {
        match tool_replace(&project.timeline.markers, &markers, |marker: &model::Marker| {
            marker.id.as_str()
        }) {
            Some(markers) => project.timeline.markers = markers,
            None => return false,
        }
    }
    let subtitles = tool_changes(edits, "subtitle");
    if !subtitles.is_empty() {
        match tool_replace(
            &project.timeline.subtitles,
            &subtitles,
            |subtitle: &model::Subtitle| subtitle.id.as_str(),
        ) {
            Some(subtitles) => project.timeline.subtitles = subtitles,
            None => return false,
        }
    }
    let nested = tool_changes(edits, "nested");
    if !nested.is_empty() {
        let replaced =
            tool_replace_values(project.nested_instances.as_deref().unwrap_or(&[]), &nested);
        project.nested_instances = Some(replaced);
    }
    let masks = tool_changes(edits, "mask");
    if !masks.is_empty() {
        match tool_replace(&project.masks, &masks, |mask: &model::ProjectMask| mask.id.as_str()) {
            Some(masks) => project.masks = masks,
            None => return false,
        }
    }
    let particle = tool_changes(edits, "particle");
    if !particle.is_empty() {
        let replaced = tool_replace_values(extra_array(project, "particleEffects"), &particle);
        project
            .extra
            .insert("particleEffects".to_string(), Value::Array(replaced));
    }
    sync_nested_instances_after_tool_edit(project, edits);
    project.timeline.duration = calculate_project_duration(project);
    true
}

/// Parse `params.edits` (`TimelineToolItemEdit[]`); any malformed entry
/// rejects the whole action.
fn parse_tool_edits(params: &Map<String, Value>) -> Option<Vec<ToolEdit>> {
    params
        .get("edits")?
        .as_array()?
        .iter()
        .map(ToolEdit::from_value)
        .collect()
}

/// `timeline/toolEdit` (`handlers/timeline-tool-edit.ts:8-48`):
/// validate the whole edit list against the project, then apply it.
/// The apply runs on a clone and commits only on success, so a
/// mid-list failure can never leave a half-edited project.
fn apply_timeline_tool_edit(project: &mut model::Project, action: &WireAction) -> bool {
    let Some(params) = params_obj(action) else {
        return false;
    };
    let Some(edits) = parse_tool_edits(params) else {
        return false;
    };
    if !validate_tool_edits(project, &edits) {
        return false;
    }
    let mut next = project.clone();
    if !apply_tool_edits(&mut next, &edits) {
        return false;
    }
    *project = next;
    true
}

/// Apply one wire action to the model (spec §3.2 signature).
/// Only the ported types apply (`clip/add|remove|move|trim|slip`,
/// `timeline/toolEdit`); every other type is an inapplicable no-op
/// (`false`).
pub fn apply_wire_action(project: &mut model::Project, action: &WireAction) -> bool {
    match action.action_type.as_str() {
        "clip/add" => apply_clip_add(project, action),
        "clip/remove" => apply_clip_remove(project, action),
        "clip/move" => apply_clip_move(project, action),
        "clip/trim" => apply_clip_trim(project, action),
        "clip/slip" => apply_clip_slip(project, action),
        "timeline/toolEdit" => apply_timeline_tool_edit(project, action),
        _ => false,
    }
}

/// Apply every action of one op in array order (spec §3.1: within
/// an op, actions apply in order; no transactional rollback).
/// Returns how many actions applied (`true`).
pub fn apply_wire_op(project: &mut model::Project, op: &WireOp) -> usize {
    let mut applied = 0usize;
    for action in &op.actions {
        if apply_wire_action(project, action) {
            applied += 1;
        }
    }
    applied
}

/// Apply one sequenced op under the contiguity rule: duplicates
/// and gaps are skipped without mutating; on `Apply` every action
/// is attempted (per-action `bool` ignored for sequencing) and
/// the confirmed seq advances to `op.seq` regardless of outcomes.
pub fn apply_sequenced_op(
    project: &mut model::Project,
    op: &SequencedOp,
    confirmed: Option<u64>,
) -> SequencedApply {
    let decision = seq_decision(confirmed, op.seq);
    match decision {
        SeqDecision::Apply => {
            let applied_actions = apply_wire_op(project, &op.op);
            SequencedApply {
                decision,
                applied_actions,
                confirmed_seq: Some(op.seq),
            }
        }
        _ => SequencedApply {
            decision,
            applied_actions: 0,
            confirmed_seq: confirmed,
        },
    }
}

/// Apply a `welcome.ops` tail in order (spec §3.2 step 2):
/// duplicates are skipped, the run stops at the first gap (or
/// with no base) so a later op never applies out of order. The
/// caller owns resync signalling (spec: resend `hello` — slice 1
/// surfaces it as status; reconnect hellos carry the confirmed
/// seq from the transport layer).
pub fn apply_ops_in_order(
    project: &mut model::Project,
    ops: &[SequencedOp],
    confirmed: Option<u64>,
) -> WelcomeOpsOutcome {
    let mut confirmed_seq = confirmed;
    let mut applied_ops = 0usize;
    let mut applied_actions = 0usize;
    for op in ops {
        let outcome = apply_sequenced_op(project, op, confirmed_seq);
        match outcome.decision {
            SeqDecision::Apply => {
                confirmed_seq = outcome.confirmed_seq;
                applied_ops += 1;
                applied_actions += outcome.applied_actions;
            }
            SeqDecision::Duplicate => {}
            SeqDecision::Gap | SeqDecision::NoBase => {
                return WelcomeOpsOutcome {
                    confirmed_seq,
                    applied_ops,
                    applied_actions,
                    stopped: Some(outcome.decision),
                };
            }
        }
    }
    WelcomeOpsOutcome {
        confirmed_seq,
        applied_ops,
        applied_actions,
        stopped: None,
    }
}

/// Decode a `welcome.snapshot.project` value into a typed
/// [`model::Project`]: bare-project `from_value` (web sends a bare
/// stripped `Project`, spec §1.1) followed by the same
/// [`model::sanitize_project`] load repair `project_io` applies.
/// `None` on any shape mismatch (caller leaves its project
/// untouched).
pub fn project_from_snapshot_value(value: &Value) -> Option<model::Project> {
    let mut project: model::Project = serde_json::from_value(value.clone()).ok()?;
    model::sanitize_project(&mut project);
    Some(project)
}

/// Replace `project` wholesale from a snapshot value. `false`
/// (project untouched) when the value does not decode.
pub fn apply_snapshot_value(project: &mut model::Project, value: &Value) -> bool {
    match project_from_snapshot_value(value) {
        Some(snapshot) => {
            *project = snapshot;
            true
        }
        None => false,
    }
}

// ---------------------------------------------------------------------
// Outbound mirror-projection diffing (T2817 §3b, slice 1)
//
// Two baseline representations, deliberately distinct:
//
// * [`CollabProjection`] — the diff input/output side: clip id ->
//   placement, derived from a typed project (confirmed base, base +
//   pending, or the live typed model). Pure and comparable.
// * a stored baseline `model::Project` *clone* — the advance side:
//   [`advance_baseline`] applies emitted/acked ops to it via
//   [`apply_wire_op`], and the projection re-derives from the clone.
//   Applying rather than map-patching is what guarantees
//   emitter/applier agreement (echo suppression by construction).
//
// Wire semantics mirrored exactly from the appliers above:
// * `clip/add` carries `trackId/mediaId/startTime/clipId` plus
//   finite `duration/inPoint/outPoint` when available (non-finite
//   timing fields are *omitted* so the peer applier's fallbacks —
//   duration `5.0`, in `0`, out `in + duration` — apply, instead of
//   serializing a non-finite number). The constructed-clip path is
//   used, never `sourceClip`: the projection stores no
//   effects/transform/keyframes, so a re-added clip converges to
//   the applier's constructed defaults for those fields (the
//   documented D-c fidelity bound).
// * `clip/remove` carries only `clipId`.
// * `clip/move` carries only `clipId/startTime/trackId` — the
//   applier reads nothing else and retains duration/in/out/media.
//   `clip/move` has no `duration` param on the wire
//   (`actions.ts:192-195`; the web executor ignores one), so
//   timing changes ride `clip/trim` instead (T2975, extended
//   T3113/B4): it carries `clipId/inPoint/outPoint` and every
//   applier derives `duration = outPoint - inPoint`. The diff
//   emits a trim iff `duration`, `in_point`, or `out_point`
//   changed (exact f64 inequality each), with
//   `inPoint = current.in_point` and
//   `outPoint = inPoint + current.duration` — identical to the
//   current `out_point` for a consistent projection, and a
//   consistent window otherwise. A pure slip (in/out shift with
//   duration preserved) therefore emits `clip/trim` carrying the
//   shifted window, and `clip/move` still never carries timing.
//   This relies on the caller supplying true in/out on *both*
//   sides (the app-side B6 typed join): the pure diff cannot
//   distinguish a real slip from a mirror-encoded
//   `in_point = 0, out_point = duration` current side, which
//   would phantom-trim an untouched slipped clip (baseline
//   `in=1, out=5` vs mirror `in=0, out=4`, same duration).
//   Identical slipped projections on both sides emit nothing.
//   Residual, documented: a trim whose source window exits a
//   restricted media subclip is rejected by peer appliers
//   (the diff carries no media library to pre-check, same as
//   track existence/locks — `advance_baseline`'s applied count
//   exposes it).
// * A surviving clip id whose `media_id` changed (T3113/B5)
//   emits `clip/remove` + `clip/add` — there is no set-media
//   wire op — when the current clip is addable under the same
//   gates as ordinary adds (non-empty track/media, new media
//   in `allowed_media_ids`, valid start). The add carries the
//   new media, placement, and timing (subject to the D-c
//   re-add fidelity bound above), and `clip/move`/`clip/trim`
//   are skipped for that id. When the new media/placement is
//   *not* addable the clip is left completely untouched (no
//   remove without its paired add, and no move/trim either);
//   the caller surfaces a notice for such gated-out changes.
// * `clip/add` is gated on media-library membership (C10): the
//   caller passes the *baseline* project's media ids (see
//   [`shared_media_ids`] — the confirmed library, not the live
//   local one, whose pool imports are unknown to the room).
//   Ordinary moves/removes/trims are not media-gated: they carry
//   no `mediaId` and the applier never consults the library for
//   them (a trim's restricted-subclip bound is the peer
//   applier's check). A media-*replacement* pair is gated via
//   its add half, as above.
// * Adds/moves with an empty track id or a non-finite/negative
//   start, and trims with an invalid window, are dropped (the
//   applier would reject them); the caller
//   surfaces a notice for such gated-out local changes. Track
//   existence/locks are *not* in the projection — the caller
//   validates against the baseline project, and
//   `advance_baseline`'s applied count exposes any rejection.
//
// Emission order is deterministic and independent of clip vec
// order (maps are keyed/sorted by clip id): all removes (sorted
// by id), then all adds (sorted by id — adds append at the peer
// track end in this order), then all moves (sorted by id), then
// all trims (sorted by id; after moves so a moved+trimmed clip is
// placed before its window changes — either order converges
// here, but move-then-trim matches the local gesture). One tick
// batches into a single `WireOp` with `touches` = the C7
// superset for these types (`clip:{id}` + affected
// `track:{id}`s — for a trim, its containing track, mirroring
// web `computeTouches`' generic clip->track scan,
// `touches.ts:138-141` — plus `media:{id}` on adds; `locks`
// empty — the projection carries no bin ids). Chosen rule for
// the media-replacement pair (T3113/B5): the paired remove
// additionally touches `media:{old}` (the add half already
// touches `media:{new}` and `track:{new}`), because the pair
// semantically replaces the clip's media even though the
// remove's params carry only `clipId`. Ordinary removes keep
// the existing `clip:`+`track:` touches only — the minimal
// extension, matching web's params scan (`clip/remove` names
// no media), rather than broadening every removal's conflict
// surface. An empty diff yields an empty `Vec` (no empty op
// is ever produced).

/// Placement of one clip in a [`CollabProjection`]: exactly the
/// fields the slice-1 wire ops can carry (see module section).
/// `duration/in_point/out_point` ride along so adds can emit them
/// and a change to any of them can trigger a `clip/trim` (a pure
/// slip included); a `media_id` change on a surviving id triggers
/// a `clip/remove` + `clip/add` pair (see section docs).
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectionClip {
    pub media_id: String,
    pub track_id: String,
    pub start_time: f64,
    pub duration: f64,
    pub in_point: f64,
    pub out_point: f64,
}

/// A placement snapshot keyed by clip id (sorted; iteration and
/// equality are insertion-order-insensitive). Duplicate ids in the
/// source clips keep the *first* occurrence and empty ids are
/// skipped — neither can be named by a wire op (shared-id mirror
/// clones are the app emitter's notice-and-skip case, T2817 §3b).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CollabProjection {
    pub clips: BTreeMap<String, ProjectionClip>,
}

impl CollabProjection {
    /// Placement of `clip_id`, if present.
    pub fn get(&self, clip_id: &str) -> Option<&ProjectionClip> {
        self.clips.get(clip_id)
    }

    /// Number of named clips in the projection.
    pub fn len(&self) -> usize {
        self.clips.len()
    }

    /// Whether the projection names no clips.
    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }
}

/// Insert one clip under an explicit containing-track id (first
/// occurrence of an id wins; empty ids are skipped).
fn insert_projection_clip(
    projection: &mut CollabProjection,
    clip: &model::Clip,
    containing_track_id: &str,
) {
    if clip.id.is_empty() {
        return;
    }
    projection.clips.entry(clip.id.clone()).or_insert(ProjectionClip {
        media_id: clip.media_id.clone(),
        track_id: containing_track_id.to_string(),
        start_time: clip.start_time,
        duration: clip.duration,
        in_point: clip.in_point,
        out_point: clip.out_point,
    });
}

/// Projection from a flat clip slice, taking each clip's own
/// `track_id` as its placement track. Use
/// [`projection_from_tracks`]/[`projection_from_project`] when the
/// containing track is known (preferred: the applier locates clips
/// by containment, so a stale `clip.track_id` must not float a
/// clip to a different track).
pub fn projection_from_clips(clips: &[model::Clip]) -> CollabProjection {
    let mut projection = CollabProjection::default();
    for clip in clips {
        let track_id = clip.track_id.clone();
        insert_projection_clip(&mut projection, clip, &track_id);
    }
    projection
}

/// Projection from tracks, taking each clip's *containing* track
/// id as its placement track (overriding any stale
/// `clip.track_id`, mirroring the applier's containment lookup).
pub fn projection_from_tracks(tracks: &[model::Track]) -> CollabProjection {
    let mut projection = CollabProjection::default();
    for track in tracks {
        for clip in &track.clips {
            insert_projection_clip(&mut projection, clip, &track.id);
        }
    }
    projection
}

/// Projection from a typed project: main-timeline tracks only
/// (sequence timelines are out of slice-1 scope, spec D8 — the
/// same scope as [`find_clip_location`]).
pub fn projection_from_project(project: &model::Project) -> CollabProjection {
    projection_from_tracks(&project.timeline.tracks)
}

/// The media ids a baseline project shares with the room: its
/// media-library item ids (C10). Pass this set — computed from
/// the *baseline/confirmed* project, not the live local one — as
/// `allowed_media_ids` to [`diff_projection`].
pub fn shared_media_ids(project: &model::Project) -> BTreeSet<String> {
    project
        .media_library
        .items
        .iter()
        .map(|item| item.id.clone())
        .collect()
}

/// Build the slice-1 actions for a diff, in deterministic order
/// (removes, adds, moves, trims; each sorted by clip id via the maps).
/// `next_action_id` is called once per emitted action, in
/// emission order, so gated-out clips never consume ids.
fn diff_actions_inner(
    baseline: &CollabProjection,
    current: &CollabProjection,
    allowed_media_ids: &BTreeSet<String>,
    timestamp_ms: i64,
    mut next_action_id: impl FnMut() -> String,
) -> Vec<WireAction> {
    let mut actions = Vec::new();

    // Media replacements (T3113/B5): a surviving id whose
    // `media_id` changed. `media_changed` covers every such id
    // (the move/trim passes skip all of them); `media_replaced`
    // is the addable subset that actually emits the
    // remove+add pair. A gated-out media change therefore
    // leaves the clip completely untouched — never a remove
    // without its paired add.
    let mut media_changed: BTreeSet<String> = BTreeSet::new();
    let mut media_replaced: BTreeSet<String> = BTreeSet::new();
    for (clip_id, clip) in &current.clips {
        if clip_id.is_empty() {
            continue;
        }
        let Some(previous) = baseline.clips.get(clip_id) else {
            continue;
        };
        if clip.media_id == previous.media_id {
            continue;
        }
        media_changed.insert(clip_id.clone());
        if media_replacement_addable(clip, allowed_media_ids) {
            media_replaced.insert(clip_id.clone());
        }
    }

    // Removes: in baseline, absent from current — plus the
    // remove half of an addable media-replacement pair, whose
    // id survives in `current` on the new media.
    for clip_id in baseline.clips.keys() {
        if clip_id.is_empty()
            || (current.clips.contains_key(clip_id) && !media_replaced.contains(clip_id))
        {
            continue;
        }
        actions.push(WireAction::new(
            "clip/remove",
            next_action_id(),
            timestamp_ms,
            json!({"clipId": clip_id}),
        ));
    }

    // Adds: in current, absent from baseline — plus the add
    // half of an addable media-replacement pair (carrying the
    // new media and timing). Media-gated (C10) plus
    // applier-validity gates (track/start).
    for (clip_id, clip) in &current.clips {
        if clip_id.is_empty()
            || (baseline.clips.contains_key(clip_id) && !media_replaced.contains(clip_id))
            || clip.track_id.is_empty()
            || clip.media_id.is_empty()
            || !allowed_media_ids.contains(clip.media_id.as_str())
            || valid_start_time(Some(clip.start_time)).is_none()
        {
            continue;
        }
        let mut params = Map::new();
        params.insert("trackId".to_string(), json!(clip.track_id));
        params.insert("mediaId".to_string(), json!(clip.media_id));
        params.insert("startTime".to_string(), json!(clip.start_time));
        params.insert("clipId".to_string(), json!(clip_id));
        // Non-finite timing is omitted so the peer applier's
        // fallbacks apply (see section docs); finite values —
        // even unusual ones — mirror the applier exactly.
        if clip.duration.is_finite() {
            params.insert("duration".to_string(), json!(clip.duration));
        }
        if clip.in_point.is_finite() {
            params.insert("inPoint".to_string(), json!(clip.in_point));
        }
        if clip.out_point.is_finite() {
            params.insert("outPoint".to_string(), json!(clip.out_point));
        }
        actions.push(WireAction::new(
            "clip/add",
            next_action_id(),
            timestamp_ms,
            Value::Object(params),
        ));
    }

    // Moves: same id in both, placement (track or start) changed.
    // Exact f64 equality: both sides derive from typed clips
    // (mirror f32 casts land identically), so no epsilon. A NaN
    // start compares unequal but then fails the validity gate,
    // yielding no op. Timing changes are carried by the trim
    // pass below and media changes by the remove+add pair (or,
    // when gated out, by nothing) — `clip/move` cannot carry
    // either, so media-changed ids are skipped here entirely.
    for (clip_id, clip) in &current.clips {
        let Some(previous) = baseline.clips.get(clip_id) else {
            continue;
        };
        if clip_id.is_empty() || media_changed.contains(clip_id) || clip.track_id.is_empty() {
            continue;
        }
        let track_changed = clip.track_id != previous.track_id;
        let start_changed = clip.start_time != previous.start_time;
        if !track_changed && !start_changed {
            continue;
        }
        if valid_start_time(Some(clip.start_time)).is_none() {
            continue;
        }
        actions.push(WireAction::new(
            "clip/move",
            next_action_id(),
            timestamp_ms,
            json!({
                "clipId": clip_id,
                "startTime": clip.start_time,
                "trackId": clip.track_id,
            }),
        ));
    }

    // Trims: same id in both, `duration`, `in_point`, or
    // `out_point` changed (exact f64 inequality each, same
    // rationale as moves; a NaN in any of them compares unequal
    // but fails the validity gates below). `clip/trim` carries
    // in/out only — every applier derives
    // `duration = out - in` — so `outPoint` is recomputed as
    // `inPoint + duration` rather than copied from
    // `current.out_point`: for a consistent projection the two
    // agree, and for a duration-only typed change (in/out stale,
    // duration written by mirror sync) the recomputation is what
    // makes the peer's derived duration equal the current one.
    // An in/out-only change (a pure slip, T3113/B4) emits the
    // shifted window the same way — see the section docs for
    // the caller's true-in/out precondition. Media-changed ids
    // are skipped (the pair carries the new timing, or a gated
    // change emits nothing). Invalid windows (non-finite/
    // negative in, non-positive or non-finite duration,
    // overflowing out) are dropped exactly like invalid starts
    // above: the applier would reject them.
    for (clip_id, clip) in &current.clips {
        let Some(previous) = baseline.clips.get(clip_id) else {
            continue;
        };
        if clip_id.is_empty()
            || media_changed.contains(clip_id)
            || (clip.duration == previous.duration
                && clip.in_point == previous.in_point
                && clip.out_point == previous.out_point)
        {
            continue;
        }
        if !clip.duration.is_finite() || clip.duration <= 0.0 {
            continue;
        }
        if !clip.in_point.is_finite() || clip.in_point < 0.0 {
            continue;
        }
        let out_point = clip.in_point + clip.duration;
        if !out_point.is_finite() {
            continue;
        }
        actions.push(WireAction::new(
            "clip/trim",
            next_action_id(),
            timestamp_ms,
            json!({
                "clipId": clip_id,
                "inPoint": clip.in_point,
                "outPoint": out_point,
            }),
        ));
    }

    actions
}

/// Diff a baseline projection (confirmed base + pending, as far
/// as the caller has advanced it — see [`advance_baseline`])
/// against the current projection, returning the slice-1 wire ops
/// that take the baseline to the current placement: at most one
/// batched [`WireOp`] (empty `Vec` when nothing expressible
/// changed). `op_id`/`base_seq` are the caller's session envelope
/// (C3: `opId` = `` `${clientId}:${counter}:${now36}` ``,
/// `baseSeq` = confirmed seq at emit); action ids derive from
/// `op_id` as `` `{op_id}:{index}` `` (unique because `op_id`
/// is), minted in emission order. `allowed_media_ids` gates adds
/// only (C10 — pass [`shared_media_ids`] of the baseline
/// project; a media replacement's paired add is gated the same
/// way, and a gated replacement emits nothing for that clip).
/// See the section docs for ordering, touches, and the
/// trim (duration/in/out-change, slips included) and
/// media-replacement remove+add semantics.
pub fn diff_projection(
    baseline: &CollabProjection,
    current: &CollabProjection,
    allowed_media_ids: &BTreeSet<String>,
    op_id: &str,
    base_seq: u64,
    timestamp_ms: i64,
) -> Vec<WireOp> {
    let mut counter = 0u64;
    let actions = diff_actions_inner(
        baseline,
        current,
        allowed_media_ids,
        timestamp_ms,
        || {
            let id = format!("{op_id}:{counter}");
            counter += 1;
            id
        },
    );
    if actions.is_empty() {
        return Vec::new();
    }
    // C7 touches superset for the four slice-1 types, derived
    // from the projections the actions were diffed from.
    let mut touches = BTreeSet::new();
    for action in &actions {
        let Some(clip_id) = action.params.get("clipId").and_then(Value::as_str) else {
            continue;
        };
        touches.insert(format!("clip:{clip_id}"));
        match action.action_type.as_str() {
            "clip/add" => {
                if let Some(clip) = current.clips.get(clip_id) {
                    touches.insert(format!("track:{}", clip.track_id));
                    touches.insert(format!("media:{}", clip.media_id));
                }
            }
            "clip/remove" => {
                if let Some(clip) = baseline.clips.get(clip_id) {
                    touches.insert(format!("track:{}", clip.track_id));
                    // Media-replacement pair only (T3113/B5,
                    // chosen rule in the section docs): the
                    // paired add touches `media:{new}`; this
                    // remove also touches `media:{old}` so the
                    // swap conflicts with concurrent edits to
                    // either media. Ordinary removes (clip
                    // absent from `current`) are unchanged.
                    let paired_media_change = current
                        .clips
                        .get(clip_id)
                        .is_some_and(|live| live.media_id != clip.media_id);
                    if paired_media_change && !clip.media_id.is_empty() {
                        touches.insert(format!("media:{}", clip.media_id));
                    }
                }
            }
            "clip/move" => {
                if let Some(clip) = current.clips.get(clip_id) {
                    touches.insert(format!("track:{}", clip.track_id));
                }
                if let Some(previous) = baseline.clips.get(clip_id) {
                    if previous.track_id != action.params["trackId"].as_str().unwrap_or_default()
                    {
                        touches.insert(format!("track:{}", previous.track_id));
                    }
                }
            }
            // Web `computeTouches` (`touches.ts:138-141`): a trim
            // names its clip, so it also touches the clip's
            // containing track (the current side's track; a trim
            // never changes tracks — a concurrent move in the same
            // op touches the source track via its own arm).
            "clip/trim" => {
                if let Some(clip) = current.clips.get(clip_id) {
                    touches.insert(format!("track:{}", clip.track_id));
                }
            }
            _ => {}
        }
    }
    vec![WireOp {
        op_id: op_id.to_string(),
        base_seq,
        actions,
        touches: touches.into_iter().collect(),
        locks: Vec::new(),
    }]
}

/// Whether a surviving clip's changed media can be carried as the
/// remove+add replacement pair (T3113/B5): the new media is in the
/// room's shared library (`allowed_media_ids`, C10) and the
/// placement is applier-valid (non-blank track and media, valid
/// start). Shared by [`diff_actions_inner`] (emission gate) and
/// [`gated_media_replacement_ids`] (notice gate) so the two can
/// never drift. Pure.
fn media_replacement_addable(
    clip: &ProjectionClip,
    allowed_media_ids: &BTreeSet<String>,
) -> bool {
    !clip.track_id.is_empty()
        && !clip.media_id.is_empty()
        && allowed_media_ids.contains(clip.media_id.as_str())
        && valid_start_time(Some(clip.start_time)).is_some()
}

/// Clip ids the outbound diff silently leaves alone (T3118 / collab
/// bounds B5): surviving ids present on both sides whose `media_id`
/// changed, but for which the remove+add replacement pair is NOT
/// emitted by [`diff_projection`] — the new media is not in
/// `allowed_media_ids` (not in the room's shared library, C10), or
/// the placement is invalid (blank track/media, non-finite/negative
/// start). Sorted by clip id (projection map order), so callers can
/// count deterministically and notice once on the status line instead
/// of diverging silently. Pure.
pub fn gated_media_replacement_ids(
    baseline: &CollabProjection,
    current: &CollabProjection,
    allowed_media_ids: &BTreeSet<String>,
) -> Vec<String> {
    let mut ids = Vec::new();
    for (clip_id, clip) in &current.clips {
        if clip_id.is_empty() {
            continue;
        }
        let Some(previous) = baseline.clips.get(clip_id) else {
            continue;
        };
        if clip.media_id == previous.media_id {
            continue;
        }
        if !media_replacement_addable(clip, allowed_media_ids) {
            ids.push(clip_id.clone());
        }
    }
    ids
}

/// Advance a stored baseline project clone by applying `ops` to
/// it through the slice-1 applier ([`apply_wire_op`] per op, in
/// order). Returns the number of actions that applied; the
/// caller must compare it against the total action count — a
/// shortfall means the applier rejected something (locked/missing
/// track, media absent from the *baseline* library, duplicate id)
/// and the baseline did *not* advance for that action, so the
/// next diff will re-offer it instead of silently diverging.
///
/// Echo suppression by construction: after emitting a diff and
/// advancing the baseline with it, re-diffing the advanced
/// baseline against the same current projection yields no ops for
/// every expressible change (add/remove/move/trim) — including a
/// pure slip (in/out shifted with duration preserved, carried by
/// `clip/trim`) and an addable media replacement (carried by the
/// remove+add pair), both of which now converge exactly for
/// consistent projections. A gated-out media replacement emits
/// nothing, so it likewise re-diffs empty (the caller notices it
/// separately).
pub fn advance_baseline(baseline_project: &mut model::Project, ops: &[WireOp]) -> usize {
    ops.iter()
        .map(|op| apply_wire_op(baseline_project, op))
        .sum()
}

// ---------------------------------------------------------------------
// Inbound rebase over pending ops (T3059, spec §3.1)
//
// Web `client-engine` model, stated once here because the native
// slice-1 path diverged from it: with no pending queue, applying a
// foreign op to the live doc and to the confirmed base is the same
// mutation (live == base), so slice 1's live-apply was harmless.
// WITH pending ops it is not: live carries optimistic pending
// effects, so a foreign action's validator gates and one-sided
// trim fallbacks would read pending-modified state, while every
// other peer (and the server log) applies the foreign op to the
// confirmed base at its seq -- their pending ops, if any, are
// later seqs. Convergence therefore requires re-deriving live
// exactly as web `rebuild()` does:
//
//   foreign op  -> apply to BASE clone only; confirmed seq advances
//                  (contiguity-gated; per-action failure silent,
//                  spec §3.1)
//   live        := clone(new base); replay pending FIFO, actions
//                  in order; a rejecting action is skipped in the
//                  live view and collected as inapplicable
//   pending     := the same ops, verbatim (op_id/base_seq/touches
//                  untouched): the server still judges them
//                  (`room-core` reject-on-conflict against any log
//                  entry with `seq > base_seq` and overlapping
//                  touches, sequencing otherwise). Web keeps them
//                  pending too (`rebuild` never splices; only
//                  `sequence` own-ack and `onReject` splice), and
//                  the session's `PendingOp` contract is verbatim
//                  same-id resend -- a local splice here would
//                  discard an op the server may ack, and would
//                  double-judge conflicts the server owns.
//
// Own echoes never rebuild live: the live doc already carries the
// edit optimistically, so the echo only advances the base and
// splices its pending entry (web `sequence` tracked-ack arm).
// Re-applying it live (or to an already-advanced base on a
// duplicate) is the double-apply this avoids by construction --
// duplicates change NOTHING in the base (spec §3.1 drops
// `seq <= confirmed` before sequencing).
//
// The inapplicable notice is reported on EVERY rebase that drops
// an action: web latches it once per pending op (`reported`),
// which is caller/session state this pure layer does not keep --
// the app hook must latch/dedupe by `op_id` (see the T3059 STOP
// report). Likewise this layer owns no mirror state: the caller
// assigns the returned live project (when `Some`) and rebuilds
// mirrors, exactly the caller sequence slice 1 already uses for
// plain sequenced ops.

/// The failed actions of one pending op during a replay onto a
/// (new) baseline: the op stays pending verbatim, but these
/// actions are dropped from the rebuilt live view (web `rebuild`'s
/// `failed` list, reported as an `inapplicable` notice).
#[derive(Debug, Clone, PartialEq)]
pub struct InapplicableActions {
    /// The pending op's id (`WireOp::op_id`), for the notice and
    /// for the caller's reported-once latch.
    pub op_id: String,
    /// Actions the applier rejected, in authored order.
    pub actions: Vec<WireAction>,
}

/// Outcome of [`replay_pending_ops`]: the rebuilt live project
/// (`clone(baseline)` + pending replay) plus the replay accounting.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingReplay {
    /// `clone(baseline)` with every applicable pending action
    /// applied in queue order.
    pub live: model::Project,
    /// Pending actions the applier accepted.
    pub applied_actions: usize,
    /// Per-op rejected actions (dropped from `live` only; the ops
    /// themselves stay pending -- see the section docs).
    pub inapplicable: Vec<InapplicableActions>,
}

/// Rebuild the live doc as `clone(baseline)` + replay of
/// `pending` in FIFO order, actions in authored order (web
/// `rebuild()`; the reject path reuses it too: splice the
/// rejected op, then replay the remainder onto the confirmed
/// base). Pure: the baseline and pending ops are borrowed, never
/// mutated or rewritten -- failed actions are reported in
/// [`PendingReplay::inapplicable`], not removed from their ops.
pub fn replay_pending_ops(baseline: &model::Project, pending: &[WireOp]) -> PendingReplay {
    let mut live = baseline.clone();
    let mut applied_actions = 0usize;
    let mut inapplicable = Vec::new();
    for op in pending {
        let mut failed: Vec<WireAction> = Vec::new();
        for action in &op.actions {
            if apply_wire_action(&mut live, action) {
                applied_actions += 1;
            } else {
                failed.push(action.clone());
            }
        }
        if !failed.is_empty() {
            inapplicable.push(InapplicableActions {
                op_id: op.op_id.clone(),
                actions: failed,
            });
        }
    }
    PendingReplay {
        live,
        applied_actions,
        inapplicable,
    }
}

/// Outcome of [`apply_sequenced_op_with_pending`]: the new
/// confirmed baseline and seq, the rebuilt live doc when the
/// caller must adopt one, the pending queue afterwards, and the
/// inapplicable-replay accounting.
#[derive(Debug, Clone, PartialEq)]
pub struct RebasedSequencedApply {
    /// Contiguity decision for the sequenced op (unchanged state
    /// unless `Apply`).
    pub decision: SeqDecision,
    /// Confirmed base after the op: advanced by the sequenced op
    /// on `Apply`, an unchanged clone otherwise.
    pub baseline: model::Project,
    /// Confirmed seq afterwards (unchanged unless `Apply`).
    pub confirmed_seq: Option<u64>,
    /// Rebuilt live doc (`new baseline + pending replay`) on a
    /// FOREIGN `Apply` -- the caller replaces its live project
    /// with it and rebuilds mirrors. `None` on own acks,
    /// duplicates, gaps and no-base: the caller's live doc is
    /// already correct there (an own op is in it optimistically;
    /// nothing was sequenced in the other cases), so it must be
    /// left untouched rather than re-derived or re-applied.
    pub live: Option<model::Project>,
    /// Pending ops afterwards: verbatim for foreign/gap/no-base;
    /// minus the acked entry (first `op_id` match) for own echoes.
    /// Inapplicable actions NEVER remove an op from this list --
    /// only the server's ack/reject does (see the section docs).
    pub remaining_pending: Vec<WireOp>,
    /// Pending actions dropped from the rebuilt live view, per op
    /// (foreign `Apply` only; empty otherwise).
    pub inapplicable: Vec<InapplicableActions>,
    /// Sequenced-op actions the applier accepted into the
    /// baseline (`0` unless `Apply`; per-action failure is silent
    /// for sequencing, spec §3.1).
    pub applied_actions: usize,
    /// Pending actions accepted during the live rebuild (foreign
    /// `Apply` only; `0` otherwise).
    pub replayed_pending_actions: usize,
}

/// Apply one sequenced op to the confirmed `baseline` while
/// `pending` ops are unacked, rebasing the live view onto the new
/// base (web `sequence()` + `rebuild()`, spec §3.1; T3059).
///
/// `is_own` is the caller's own-echo classification (the session's
/// sanitized `clientId` comparison -- `CollabSession::is_own_op`
/// in `collab.rs`, or the app's origin split): this pure layer
/// holds no client identity, so it takes the verdict as a flag
/// rather than re-deriving it from an unsanitized `client_id`.
///
/// Semantics per decision (contiguity first, via
/// [`seq_decision`]): `Duplicate` mutates nothing -- except that
/// an own duplicate still splices its pending entry (idempotent
/// re-ack, C1); `Gap`/`NoBase` mutate nothing and keep pending
/// verbatim (the caller flags resync, as today). On `Apply` the
/// confirmed seq advances to `op.seq` regardless of per-action
/// outcomes. A foreign op then rebuilds live from the new base +
/// verbatim pending replay (see the section docs); an own op
/// splices its pending entry (first match) and returns
/// `live: None` so the optimistic live doc is never double-applied.
pub fn apply_sequenced_op_with_pending(
    baseline: &model::Project,
    confirmed: Option<u64>,
    pending: &[WireOp],
    op: &SequencedOp,
    is_own: bool,
) -> RebasedSequencedApply {
    let decision = seq_decision(confirmed, op.seq);
    // Pending afterwards when nothing splices.
    let verbatim: Vec<WireOp> = pending.to_vec();
    // Pending minus the FIRST entry carrying `acked_op_id` (the
    // session's `splice_pending` removes one entry; `submit_op`
    // already refuses duplicate pending ids, so first == only in
    // every reachable queue).
    let spliced = |acked_op_id: &str| -> Vec<WireOp> {
        let mut remaining = Vec::with_capacity(pending.len());
        let mut removed = false;
        for entry in pending {
            if !removed && entry.op_id == acked_op_id {
                removed = true;
                continue;
            }
            remaining.push(entry.clone());
        }
        remaining
    };
    match decision {
        SeqDecision::Duplicate => RebasedSequencedApply {
            decision,
            baseline: baseline.clone(),
            confirmed_seq: confirmed,
            live: None,
            remaining_pending: if is_own {
                spliced(&op.op.op_id)
            } else {
                verbatim
            },
            inapplicable: Vec::new(),
            applied_actions: 0,
            replayed_pending_actions: 0,
        },
        SeqDecision::Gap | SeqDecision::NoBase => RebasedSequencedApply {
            decision,
            baseline: baseline.clone(),
            confirmed_seq: confirmed,
            live: None,
            remaining_pending: verbatim,
            inapplicable: Vec::new(),
            applied_actions: 0,
            replayed_pending_actions: 0,
        },
        SeqDecision::Apply => {
            let mut new_baseline = baseline.clone();
            let applied_actions = apply_wire_op(&mut new_baseline, &op.op);
            if is_own {
                RebasedSequencedApply {
                    decision,
                    baseline: new_baseline,
                    confirmed_seq: Some(op.seq),
                    live: None,
                    remaining_pending: spliced(&op.op.op_id),
                    inapplicable: Vec::new(),
                    applied_actions,
                    replayed_pending_actions: 0,
                }
            } else {
                let replay = replay_pending_ops(&new_baseline, pending);
                RebasedSequencedApply {
                    decision,
                    baseline: new_baseline,
                    confirmed_seq: Some(op.seq),
                    live: Some(replay.live),
                    remaining_pending: verbatim,
                    inapplicable: replay.inapplicable,
                    applied_actions,
                    replayed_pending_actions: replay.applied_actions,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_transform_json() -> Value {
        json!({
            "position": {"x": 0.0, "y": 0.0},
            "scale": {"x": 1.0, "y": 1.0},
            "rotation": 0.0,
            "anchor": {"x": 0.5, "y": 0.5},
            "opacity": 1.0,
            "fitMode": "contain",
        })
    }

    fn clip_json(id: &str, media_id: &str, track_id: &str, start: f64, duration: f64) -> Value {
        json!({
            "id": id,
            "mediaId": media_id,
            "trackId": track_id,
            "startTime": start,
            "duration": duration,
            "inPoint": 0.0,
            "outPoint": duration,
            "transform": default_transform_json(),
        })
    }

    /// Fixture: media-1/media-2; track-1 (video, clip-1), track-2
    /// (audio, LOCKED, clip-2), track-3 (video, empty).
    fn fixture_project() -> model::Project {
        serde_json::from_value(json!({
            "id": "p1",
            "name": "Fixture",
            "createdAt": 0,
            "modifiedAt": 0,
            "settings": {
                "width": 1920, "height": 1080, "frameRate": 30.0,
                "sampleRate": 48000, "channels": 2,
            },
            "mediaLibrary": {"items": [
                {"id": "media-1", "name": "a.mp4", "type": "video"},
                {"id": "media-2", "name": "b.mp3", "type": "audio"},
            ]},
            "timeline": {"tracks": [
                {"id": "track-1", "type": "video", "name": "V1", "clips": [
                    clip_json("clip-1", "media-1", "track-1", 0.0, 4.0),
                ]},
                {"id": "track-2", "type": "audio", "name": "A1", "locked": true, "clips": [
                    clip_json("clip-2", "media-2", "track-2", 1.0, 2.0),
                ]},
                {"id": "track-3", "type": "video", "name": "V2", "clips": []},
            ]},
        }))
        .expect("fixture project parses")
    }

    fn action(action_type: &str, id: &str, params: Value) -> WireAction {
        WireAction::new(action_type, id, 1_700_000_000_000, params)
    }

    fn sequenced_op(seq: u64, actions: Vec<WireAction>) -> SequencedOp {
        let value = json!({
            "opId": format!("c-web:{seq}:x"),
            "baseSeq": seq.saturating_sub(1),
            "actions": serde_json::to_value(&actions).expect("actions serialize"),
            "touches": ["track-1"],
            "locks": [],
            "seq": seq,
            "clientId": "c-web",
            "userId": "u-web",
            "at": 1_700_000_000_000_i64,
        });
        serde_json::from_value(value).expect("op parses")
    }

    fn track_clips<'a>(project: &'a model::Project, track_id: &str) -> &'a [model::Clip] {
        let idx = find_track_index(project, track_id).expect("track exists");
        &project.timeline.tracks[idx].clips
    }

    #[test]
    fn mint_id_golden_action_scoped() {
        // Web executor genId (action-executor.ts:438-441): prefix ""
        // + action.id + "-" + counter, counter from 0 per action.
        assert_eq!(mint_action_scoped_id("act-123", 0), "act-123-0");
        assert_eq!(mint_action_scoped_id("act-123", 1), "act-123-1");
        assert_eq!(mint_clip_id("act-123"), "act-123-0");
        assert_eq!(
            mint_action_scoped_id("c-web:7:lz", 0),
            "c-web:7:lz-0",
        );
    }

    #[test]
    fn clip_add_constructed_defaults_and_minted_id() {
        let mut project = fixture_project();
        let applied = apply_wire_action(
            &mut project,
            &action(
                "clip/add",
                "act-add-1",
                json!({"trackId": "track-3", "mediaId": "media-1", "startTime": 2.5, "duration": 3.0}),
            ),
        );
        assert!(applied);
        let clips = track_clips(&project, "track-3");
        assert_eq!(clips.len(), 1);
        let clip = &clips[0];
        assert_eq!(clip.id, "act-add-1-0", "minted from action.id");
        assert_eq!(clip.media_id, "media-1");
        assert_eq!(clip.track_id, "track-3");
        assert_eq!(clip.start_time, 2.5);
        assert_eq!(clip.duration, 3.0);
        assert_eq!(clip.in_point, 0.0);
        assert_eq!(clip.out_point, 3.0, "out = in + duration (spec §3.2)");
        assert_eq!(clip.volume, 1.0);
        assert!(clip.effects.is_empty());
        assert!(clip.keyframes.is_empty());
        // Web default transform, NOT model::Transform::default().
        assert_eq!(clip.transform.position.x, 0.0);
        assert_eq!(clip.transform.position.y, 0.0);
        assert_eq!(clip.transform.scale.x, 1.0);
        assert_eq!(clip.transform.anchor.x, 0.5);
        assert_eq!(clip.transform.opacity, 1.0);
        assert_eq!(clip.transform.fit_mode.as_deref(), Some("contain"));
    }

    #[test]
    fn clip_add_explicit_id_windows_and_transform_merge() {
        let mut project = fixture_project();
        let applied = apply_wire_action(
            &mut project,
            &action(
                "clip/add",
                "act-add-2",
                json!({
                    "trackId": "track-1", "mediaId": "media-1", "startTime": 8.0,
                    "clipId": "clip-explicit", "duration": 2.0,
                    "inPoint": 1.0, "outPoint": 3.0, "volume": 0.25,
                    "transform": {"position": {"x": 0.25, "y": 0.75}, "opacity": 0.5},
                }),
            ),
        );
        assert!(applied);
        let clips = track_clips(&project, "track-1");
        assert_eq!(clips.len(), 2, "appended at track end");
        let clip = &clips[1];
        assert_eq!(clip.id, "clip-explicit");
        assert_eq!(clip.in_point, 1.0);
        assert_eq!(clip.out_point, 3.0);
        assert_eq!(clip.volume, 0.25);
        // Partial transform shallow-merges over the web default.
        assert_eq!(clip.transform.position.x, 0.25);
        assert_eq!(clip.transform.position.y, 0.75);
        assert_eq!(clip.transform.opacity, 0.5);
        assert_eq!(clip.transform.scale.x, 1.0, "default scale kept");
        assert_eq!(clip.transform.fit_mode.as_deref(), Some("contain"));
    }

    #[test]
    fn clip_add_default_duration_five_without_params_duration() {
        let mut project = fixture_project();
        assert!(apply_wire_action(
            &mut project,
            &action(
                "clip/add",
                "act-add-3",
                json!({"trackId": "track-3", "mediaId": "media-2", "startTime": 0.0}),
            ),
        ));
        let clips = track_clips(&project, "track-3");
        assert_eq!(clips[0].duration, 5.0);
        assert_eq!(clips[0].out_point, 5.0);
    }

    #[test]
    fn clip_add_from_source_clip_overrides_id_track_start_only() {
        let mut project = fixture_project();
        let source = clip_json("clip-original", "media-1", "track-1", 0.0, 7.0);
        let applied = apply_wire_action(
            &mut project,
            &action(
                "clip/add",
                "act-add-4",
                json!({
                    "trackId": "track-3", "mediaId": "media-1", "startTime": 6.0,
                    "sourceClip": source,
                }),
            ),
        );
        assert!(applied);
        let clips = track_clips(&project, "track-3");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].id, "act-add-4-0", "minted (no params.clipId)");
        assert_eq!(clips[0].track_id, "track-3");
        assert_eq!(clips[0].start_time, 6.0);
        assert_eq!(clips[0].duration, 7.0, "sourceClip fields retained");
        assert_eq!(clips[0].media_id, "media-1");
        assert!(
            !clip_exists(&project, "clip-original"),
            "sourceClip id overridden by the minted id"
        );
        assert_eq!(track_clips(&project, "track-1").len(), 1, "source untouched");
    }

    #[test]
    fn clip_add_rejections_are_no_ops() {
        let cases: Vec<(&str, Value)> = vec![
            ("missing trackId", json!({"mediaId": "media-1", "startTime": 0.0})),
            (
                "unknown track",
                json!({"trackId": "nope", "mediaId": "media-1", "startTime": 0.0}),
            ),
            (
                "locked track",
                json!({"trackId": "track-2", "mediaId": "media-2", "startTime": 0.0}),
            ),
            (
                "unknown media",
                json!({"trackId": "track-3", "mediaId": "nope", "startTime": 0.0}),
            ),
            ("missing mediaId", json!({"trackId": "track-3", "startTime": 0.0})),
            (
                "negative start",
                json!({"trackId": "track-3", "mediaId": "media-1", "startTime": -1.0}),
            ),
            ("missing start", json!({"trackId": "track-3", "mediaId": "media-1"})),
            (
                "duplicate clipId (D4)",
                json!({"trackId": "track-3", "mediaId": "media-1", "startTime": 0.0, "clipId": "clip-1"}),
            ),
            (
                "malformed sourceClip",
                json!({"trackId": "track-3", "mediaId": "media-1", "startTime": 0.0, "sourceClip": {"id": 7}}),
            ),
        ];
        for (label, params) in cases {
            let mut project = fixture_project();
            let before = project.clone();
            let applied = apply_wire_action(&mut project, &action("clip/add", "act-x", params));
            assert!(!applied, "{label} must reject");
            assert_eq!(project, before, "{label} must not mutate");
        }
        // Non-object params never apply.
        let mut project = fixture_project();
        assert!(!apply_wire_action(
            &mut project,
            &action("clip/add", "act-x", json!(["track-3"]))
        ));
        assert!(!apply_wire_action(
            &mut project,
            &action("clip/add", "act-x", Value::Null)
        ));
    }

    #[test]
    fn clip_add_allows_overlap_no_clamp() {
        // Web add/move have no overlap check (spec §3.1): a clip
        // fully inside clip-1's span still appends.
        let mut project = fixture_project();
        assert!(apply_wire_action(
            &mut project,
            &action(
                "clip/add",
                "act-ov",
                json!({"trackId": "track-1", "mediaId": "media-1", "startTime": 1.0, "duration": 1.0, "clipId": "clip-overlap"}),
            ),
        ));
        assert_eq!(track_clips(&project, "track-1").len(), 2);
    }

    #[test]
    fn clip_remove_happy_and_missing_and_locked() {
        let mut project = fixture_project();
        assert!(apply_wire_action(
            &mut project,
            &action("clip/remove", "act-r1", json!({"clipId": "clip-1"})),
        ));
        assert!(track_clips(&project, "track-1").is_empty());
        assert_eq!(track_clips(&project, "track-2").len(), 1, "other tracks intact");

        // Missing id: deterministic no-op.
        let mut project = fixture_project();
        let before = project.clone();
        assert!(!apply_wire_action(
            &mut project,
            &action("clip/remove", "act-r2", json!({"clipId": "nope"})),
        ));
        assert_eq!(project, before);
        // Missing param.
        assert!(!apply_wire_action(
            &mut project,
            &action("clip/remove", "act-r3", json!({})),
        ));
        // Locked containing track: no-op, clip retained.
        assert!(!apply_wire_action(
            &mut project,
            &action("clip/remove", "act-r4", json!({"clipId": "clip-2"})),
        ));
        assert!(clip_exists(&project, "clip-2"));
        assert_eq!(project, before);
    }

    #[test]
    fn clip_move_same_track_reappends_at_end_with_new_start() {
        let mut project = fixture_project();
        // Seed a second clip on track-1 so end-append is observable.
        assert!(apply_wire_action(
            &mut project,
            &action(
                "clip/add",
                "act-seed",
                json!({"trackId": "track-1", "mediaId": "media-1", "startTime": 10.0, "clipId": "clip-seed"}),
            ),
        ));
        assert!(apply_wire_action(
            &mut project,
            &action(
                "clip/move",
                "act-m1",
                json!({"clipId": "clip-1", "startTime": 20.0}),
            ),
        ));
        let clips = track_clips(&project, "track-1");
        let ids: Vec<&str> = clips.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["clip-seed", "clip-1"], "moved clip appends at end");
        assert_eq!(clips[1].start_time, 20.0);
        assert_eq!(clips[1].track_id, "track-1");
    }

    #[test]
    fn clip_move_cross_track_updates_track_and_start_no_clamp() {
        let mut project = fixture_project();
        assert!(apply_wire_action(
            &mut project,
            &action(
                "clip/move",
                "act-m2",
                json!({"clipId": "clip-1", "startTime": 1.0, "trackId": "track-3"}),
            ),
        ));
        assert!(track_clips(&project, "track-1").is_empty());
        let clips = track_clips(&project, "track-3");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].id, "clip-1");
        assert_eq!(clips[0].track_id, "track-3");
        assert_eq!(clips[0].start_time, 1.0);
        assert_eq!(clips[0].duration, 4.0, "other fields retained");
    }

    #[test]
    fn clip_move_rejections_are_no_ops() {
        let cases: Vec<(&str, Value)> = vec![
            ("missing clip", json!({"clipId": "nope", "startTime": 0.0})),
            ("missing clipId", json!({"startTime": 0.0})),
            (
                "negative start",
                json!({"clipId": "clip-1", "startTime": -2.0}),
            ),
            ("missing start", json!({"clipId": "clip-1"})),
            (
                "unknown target track",
                json!({"clipId": "clip-1", "startTime": 0.0, "trackId": "nope"}),
            ),
            (
                "locked target track",
                json!({"clipId": "clip-1", "startTime": 0.0, "trackId": "track-2"}),
            ),
            (
                "locked source track",
                json!({"clipId": "clip-2", "startTime": 5.0}),
            ),
            (
                "non-string trackId",
                json!({"clipId": "clip-1", "startTime": 0.0, "trackId": 3}),
            ),
        ];
        for (label, params) in cases {
            let mut project = fixture_project();
            let before = project.clone();
            let applied = apply_wire_action(&mut project, &action("clip/move", "act-mx", params));
            assert!(!applied, "{label} must reject");
            assert_eq!(project, before, "{label} must not mutate (clip not lost)");
        }
    }

    #[test]
    fn clip_trim_both_and_partial_params_derive_duration() {
        // Both points: executor semantics verbatim — in/out set,
        // `duration = out - in` derived, placement untouched.
        let mut project = fixture_project();
        assert!(apply_wire_action(
            &mut project,
            &action("clip/trim", "act-t1", json!({"clipId": "clip-1", "inPoint": 1.0, "outPoint": 2.5})),
        ));
        let clip = &track_clips(&project, "track-1")[0];
        assert_eq!(clip.in_point, 1.0);
        assert_eq!(clip.out_point, 2.5);
        assert_eq!(clip.duration, 1.5, "duration derived as out - in");
        assert_eq!(clip.start_time, 0.0, "trim never moves the clip");
        assert_eq!(clip.track_id, "track-1");

        // Out-only: in falls back to the existing point.
        let mut project = fixture_project();
        assert!(apply_wire_action(
            &mut project,
            &action("clip/trim", "act-t2", json!({"clipId": "clip-1", "outPoint": 9.0})),
        ));
        let clip = &track_clips(&project, "track-1")[0];
        assert_eq!(clip.in_point, 0.0);
        assert_eq!(clip.out_point, 9.0);
        assert_eq!(clip.duration, 9.0);

        // In-only: out falls back to the existing point.
        let mut project = fixture_project();
        assert!(apply_wire_action(
            &mut project,
            &action("clip/trim", "act-t3", json!({"clipId": "clip-1", "inPoint": 1.0})),
        ));
        let clip = &track_clips(&project, "track-1")[0];
        assert_eq!(clip.in_point, 1.0);
        assert_eq!(clip.out_point, 4.0);
        assert_eq!(clip.duration, 3.0);

        // Neither point: applies as a no-op rewrite (web executor
        // maps the window onto itself), values unchanged.
        let mut project = fixture_project();
        assert!(apply_wire_action(
            &mut project,
            &action("clip/trim", "act-t4", json!({"clipId": "clip-1"})),
        ));
        let clip = &track_clips(&project, "track-1")[0];
        assert_eq!((clip.in_point, clip.out_point, clip.duration), (0.0, 4.0, 4.0));

        // Sequenced path: applies and counts like any clip op.
        let mut project = fixture_project();
        let op = sequenced_op(
            6,
            vec![action("clip/trim", "act-t5", json!({"clipId": "clip-1", "outPoint": 7.0}))],
        );
        let outcome = apply_sequenced_op(&mut project, &op, Some(5));
        assert_eq!(outcome.decision, SeqDecision::Apply);
        assert_eq!(outcome.applied_actions, 1);
        assert_eq!(track_clips(&project, "track-1")[0].duration, 7.0);
    }

    #[test]
    fn clip_trim_rejections_are_no_ops() {
        let cases: Vec<(&str, Value)> = vec![
            ("missing clipId", json!({"outPoint": 3.0})),
            (
                "unknown clip",
                json!({"clipId": "nope", "outPoint": 3.0}),
            ),
            (
                "locked track (clip-2)",
                json!({"clipId": "clip-2", "inPoint": 0.0, "outPoint": 9.0}),
            ),
            (
                "negative inPoint",
                json!({"clipId": "clip-1", "inPoint": -1.0}),
            ),
            (
                "negative outPoint",
                json!({"clipId": "clip-1", "outPoint": -0.5}),
            ),
            (
                "string inPoint",
                json!({"clipId": "clip-1", "inPoint": "1.0"}),
            ),
            (
                "null outPoint",
                json!({"clipId": "clip-1", "outPoint": null}),
            ),
            (
                "non-finite inPoint (serializes null)",
                json!({"clipId": "clip-1", "inPoint": f64::INFINITY}),
            ),
            (
                "out == in",
                json!({"clipId": "clip-1", "inPoint": 2.0, "outPoint": 2.0}),
            ),
            (
                "out < in",
                json!({"clipId": "clip-1", "inPoint": 3.0, "outPoint": 1.0}),
            ),
            (
                "in-only inverting existing out",
                json!({"clipId": "clip-1", "inPoint": 4.0}),
            ),
            (
                "out-only inverting existing in",
                json!({"clipId": "clip-1", "inPoint": 1.0, "outPoint": 0.5}),
            ),
        ];
        for (label, params) in cases {
            let mut project = fixture_project();
            let before = project.clone();
            let applied =
                apply_wire_action(&mut project, &action("clip/trim", "act-tx", params));
            assert!(!applied, "{label} must reject");
            assert_eq!(project, before, "{label} must not mutate");
        }
        // Non-object params never apply.
        let mut project = fixture_project();
        assert!(!apply_wire_action(
            &mut project,
            &action("clip/trim", "act-tx", Value::Null)
        ));
    }

    #[test]
    fn clip_trim_restricted_subclip_bounds() {
        // Validator subclip gate (`mediaTrimBounds`): a media
        // subclip with restrictTrims bounds the effective window
        // (1e-6 tolerance). Fixture media-1 gains [1.0, 6.0].
        fn bounded_project() -> model::Project {
            let mut project = fixture_project();
            project.media_library.items[0].subclip = Some(model::MediaSubclip {
                parent_id: "media-1".to_string(),
                in_point: 1.0,
                out_point: 6.0,
                restrict_trims: true,
                extra: Default::default(),
            });
            project
        }
        // Inside the bounds (edges inclusive): applies.
        let mut project = bounded_project();
        assert!(apply_wire_action(
            &mut project,
            &action("clip/trim", "act-b1", json!({"clipId": "clip-1", "inPoint": 1.0, "outPoint": 6.0})),
        ));
        assert_eq!(track_clips(&project, "track-1")[0].duration, 5.0);
        // Below min / above max / out-only escaping via the
        // existing in-point (0.0 < 1.0): all reject untouched.
        let cases: Vec<(&str, Value)> = vec![
            (
                "in below bounds min",
                json!({"clipId": "clip-1", "inPoint": 0.5, "outPoint": 4.0}),
            ),
            (
                "out above bounds max",
                json!({"clipId": "clip-1", "inPoint": 1.0, "outPoint": 6.5}),
            ),
            (
                "out-only, existing in below min",
                json!({"clipId": "clip-1", "outPoint": 4.0}),
            ),
        ];
        for (label, params) in cases {
            let mut project = bounded_project();
            let before = project.clone();
            assert!(
                !apply_wire_action(&mut project, &action("clip/trim", "act-bx", params)),
                "{label} must reject",
            );
            assert_eq!(project, before, "{label} must not mutate");
        }
    }

    #[test]
    fn clip_slip_shifts_source_window_keeping_span_duration_and_start() {
        let mut project = fixture_project();
        assert!(apply_wire_action(
            &mut project,
            &action("clip/slip", "act-sl1", json!({"clipId": "clip-1", "delta": 2.0})),
        ));
        let clip = &track_clips(&project, "track-1")[0];
        assert_eq!((clip.in_point, clip.out_point), (2.0, 6.0));
        assert_eq!((clip.start_time, clip.duration), (0.0, 4.0));
        // Negative delta clamps at the source head (inPoint never < 0).
        assert!(apply_wire_action(
            &mut project,
            &action("clip/slip", "act-sl2", json!({"clipId": "clip-1", "delta": -10.0})),
        ));
        let clip = &track_clips(&project, "track-1")[0];
        assert_eq!((clip.in_point, clip.out_point), (0.0, 4.0));
    }

    #[test]
    fn clip_slip_clamps_to_source_and_rejects_out_past_it() {
        let mut project = fixture_project();
        project.media_library.items[0].metadata.duration = 8.0;
        // span 4 -> maximum inPoint 4: delta 100 clamps to outPoint == source.
        assert!(apply_wire_action(
            &mut project,
            &action("clip/slip", "act-sb1", json!({"clipId": "clip-1", "delta": 100.0})),
        ));
        let clip = &track_clips(&project, "track-1")[0];
        assert_eq!((clip.in_point, clip.out_point), (4.0, 8.0));
        // Validator withinSource: outPoint past the source rejects untouched.
        project.timeline.tracks[0].clips[0].out_point = 9.0;
        let before = project.clone();
        assert!(!apply_wire_action(
            &mut project,
            &action("clip/slip", "act-sb2", json!({"clipId": "clip-1", "delta": 1.0})),
        ));
        assert_eq!(project, before);
    }

    #[test]
    fn clip_slip_compound_source_duration_wins_over_media_duration() {
        let mut project = fixture_project();
        project.media_library.items[0].metadata.duration = 100.0;
        project.compound_clips = Some(vec![json!({"id": "comp-1", "content": {"duration": 6.0}})]);
        project.timeline.tracks[0].clips[0].metadata = Some(json!({"compoundClipId": "comp-1"}));
        assert!(apply_wire_action(
            &mut project,
            &action("clip/slip", "act-sc1", json!({"clipId": "clip-1", "delta": 100.0})),
        ));
        let clip = &track_clips(&project, "track-1")[0];
        assert_eq!((clip.in_point, clip.out_point), (2.0, 6.0));
    }

    #[test]
    fn clip_slip_rejections_are_no_ops() {
        let mut project = fixture_project();
        let mut negative = project.timeline.tracks[0].clips[0].clone();
        negative.id = "clip-neg".to_string();
        negative.track_id = "track-3".to_string();
        negative.in_point = -1.0;
        project.timeline.tracks[2].clips.push(negative);
        let before = project.clone();
        let cases: Vec<(&str, Value)> = vec![
            ("missing clip", json!({"clipId": "missing", "delta": 1.0})),
            ("locked track", json!({"clipId": "clip-2", "delta": 1.0})),
            ("delta not a number", json!({"clipId": "clip-1", "delta": "1"})),
            ("delta missing", json!({"clipId": "clip-1"})),
            ("clipId not a string", json!({"clipId": 7, "delta": 1.0})),
            ("negative inPoint", json!({"clipId": "clip-neg", "delta": 1.0})),
            ("params not an object", Value::Null),
        ];
        for (label, params) in cases {
            assert!(
                !apply_wire_action(&mut project, &action("clip/slip", "act-sx", params)),
                "{label} must reject",
            );
            assert_eq!(project, before, "{label} must not mutate");
        }
    }

    #[test]
    fn clip_slip_patches_duplicate_ids_from_first_clip_and_syncs_nested() {
        let mut project = fixture_project();
        let mut duplicate = project.timeline.tracks[0].clips[0].clone();
        duplicate.track_id = "track-3".to_string();
        duplicate.in_point = 1.0;
        duplicate.out_point = 3.0; // span 2 differs from clip-1's span 4
        project.timeline.tracks[2].clips.push(duplicate);
        project.nested_instances = Some(vec![json!({
            "id": "clip-1", "startTime": 0.0, "duration": 4.0,
            "inPoint": 0.0, "outPoint": 4.0, "kept": true,
        })]);
        assert!(apply_wire_action(
            &mut project,
            &action("clip/slip", "act-sd1", json!({"clipId": "clip-1", "delta": 2.0})),
        ));
        // One inPoint/outPoint pair (the first clip's span) for every id match.
        for track_id in ["track-1", "track-3"] {
            let clip = &track_clips(&project, track_id)[0];
            assert_eq!((clip.in_point, clip.out_point), (2.0, 6.0));
            assert_eq!(clip.duration, 4.0);
        }
        let instance = &project.nested_instances.as_ref().unwrap()[0];
        assert_eq!(instance["inPoint"], 2.0);
        assert_eq!(instance["outPoint"], 6.0);
        assert_eq!(instance["duration"], 4.0);
        assert_eq!(instance["kept"], true);
    }

    #[test]
    fn tool_edit_media_replace_insert_duration_and_nested_sync() {
        let mut project = fixture_project();
        project.media_library.items[0].metadata.duration = 20.0;
        project.nested_instances = Some(vec![json!({
            "id": "clip-1", "startTime": 0.0, "duration": 4.0,
            "inPoint": 0.0, "outPoint": 4.0,
        })]);
        let before = value_of(&project.timeline.tracks[0].clips[0]);
        let mut after = before.clone();
        after["startTime"] = json!(2.0);
        after["duration"] = json!(6.0);
        after["outPoint"] = json!(6.0);
        let inserted = clip_json("clip-new", "media-1", "track-3", 10.0, 2.0);
        let action = action(
            "timeline/toolEdit",
            "act-te1",
            json!({"edits": [
                {"kind": "media", "id": "clip-1", "trackId": "track-1", "index": 0, "before": before, "after": after},
                {"kind": "media", "id": "clip-new", "trackId": "track-3", "index": 0, "before": null, "after": inserted},
            ]}),
        );
        assert!(apply_wire_action(&mut project, &action));
        let clip = &track_clips(&project, "track-1")[0];
        assert_eq!(
            (clip.start_time, clip.duration, clip.out_point),
            (2.0, 6.0, 6.0)
        );
        assert_eq!(track_clips(&project, "track-3")[0].id, "clip-new");
        // Last authored end: the inserted clip ends at 12.
        assert_eq!(project.timeline.duration, 12.0);
        let instance = &project.nested_instances.as_ref().unwrap()[0];
        assert_eq!(
            (
                instance["startTime"].as_f64(),
                instance["duration"].as_f64(),
                instance["outPoint"].as_f64()
            ),
            (Some(2.0), Some(6.0), Some(6.0))
        );
    }

    #[test]
    fn tool_edit_track_create_and_marker_update() {
        let mut project = fixture_project();
        let marker_before = json!({"id": "mk-1", "time": 1.0, "label": "a", "color": "#fff"});
        project
            .timeline
            .markers
            .push(serde_json::from_value(marker_before.clone()).expect("marker parses"));
        let marker_after = json!({"id": "mk-1", "time": 1.0, "label": "b", "color": "#fff"});
        let new_track =
            json!({"id": "track-4", "type": "video", "name": "V3", "clips": [], "transitions": []});
        let action = action(
            "timeline/toolEdit",
            "act-te2",
            json!({"edits": [
                {"kind": "track", "id": "track-4", "trackId": "", "index": 3, "before": null, "after": new_track},
                {"kind": "marker", "id": "mk-1", "trackId": "", "index": 0, "before": marker_before, "after": marker_after},
            ]}),
        );
        assert!(apply_wire_action(&mut project, &action));
        assert_eq!(project.timeline.tracks.len(), 4);
        assert_eq!(project.timeline.tracks[3].id, "track-4");
        assert_eq!(project.timeline.markers[0].label, "b");
    }

    #[test]
    fn tool_edit_validation_rejections_are_no_ops() {
        let mut project = fixture_project();
        project.media_library.items[0].metadata.duration = 20.0;
        let before = value_of(&project.timeline.tracks[0].clips[0]);
        let locked_before = value_of(&project.timeline.tracks[1].clips[0]);
        let mut stale = before.clone();
        stale["duration"] = json!(99.0);
        let mut wrong_id = before.clone();
        wrong_id["id"] = json!("other");
        let mut zero_duration = before.clone();
        zero_duration["duration"] = json!(0.0);
        let mut past_source = before.clone();
        past_source["outPoint"] = json!(30.0);
        let cases: Vec<(&str, Value)> = vec![
            (
                "before mismatch",
                json!({"edits": [{"kind": "media", "id": "clip-1", "trackId": "track-1", "index": 0, "before": stale, "after": before.clone()}]}),
            ),
            (
                "locked track",
                json!({"edits": [{"kind": "media", "id": "clip-2", "trackId": "track-2", "index": 0, "before": locked_before.clone(), "after": locked_before}]}),
            ),
            (
                "after id mismatch",
                json!({"edits": [{"kind": "media", "id": "clip-1", "trackId": "track-1", "index": 0, "before": before.clone(), "after": wrong_id}]}),
            ),
            (
                "zero duration",
                json!({"edits": [{"kind": "media", "id": "clip-1", "trackId": "track-1", "index": 0, "before": before.clone(), "after": zero_duration}]}),
            ),
            (
                "out past source",
                json!({"edits": [{"kind": "media", "id": "clip-1", "trackId": "track-1", "index": 0, "before": before.clone(), "after": past_source}]}),
            ),
            (
                "duplicate kind:id",
                json!({"edits": [
                    {"kind": "media", "id": "clip-1", "trackId": "track-1", "index": 0, "before": before.clone(), "after": before.clone()},
                    {"kind": "media", "id": "clip-1", "trackId": "track-1", "index": 0, "before": before.clone(), "after": before.clone()},
                ]}),
            ),
            (
                "unknown kind",
                json!({"edits": [{"kind": "bogus", "id": "x", "trackId": "track-1", "index": 0, "before": null, "after": null}]}),
            ),
            ("edits not an array", json!({"edits": 4})),
        ];
        for (label, params) in cases {
            let snapshot = project.clone();
            assert!(
                !apply_wire_action(&mut project, &action("timeline/toolEdit", "act-bad", params)),
                "{label} must reject",
            );
            assert_eq!(project, snapshot, "{label} must not mutate");
        }
    }

    #[test]
    fn tool_edit_before_leniency_and_apply_failure_is_atomic() {
        let mut project = fixture_project();
        // A `before` carrying a null optional or omitting a field still
        // matches the current typed item (JSON.stringify would not, but
        // native cannot have web's identity fast path).
        let mut before = value_of(&project.timeline.tracks[0].clips[0]);
        before["blendMode"] = Value::Null;
        let _ = before.as_object_mut().unwrap().remove("volume");
        let mut after = before.clone();
        after["startTime"] = json!(1.0);
        let _ = after.as_object_mut().unwrap().remove("blendMode");
        after["volume"] = json!(1.0);
        assert!(apply_wire_action(
            &mut project,
            &action(
                "timeline/toolEdit",
                "act-len",
                json!({"edits": [{"kind": "media", "id": "clip-1", "trackId": "track-1", "index": 0, "before": before, "after": after}]}),
            ),
        ));
        assert_eq!(track_clips(&project, "track-1")[0].start_time, 1.0);
        // Validation passes (bounds fields present) but the `after` is not
        // a TextClip: the clone-and-commit apply fails without mutating.
        let snapshot = project.clone();
        assert!(!apply_wire_action(
            &mut project,
            &action(
                "timeline/toolEdit",
                "act-atomic",
                json!({"edits": [{"kind": "text", "id": "text-x", "trackId": "track-1", "index": 0, "before": null, "after": {"id": "text-x", "trackId": "track-1", "startTime": 0.0, "duration": 1.0}}]}),
            ),
        ));
        assert_eq!(project, snapshot);
    }

    #[test]
    fn tool_edit_text_collection_insert_update_remove() {
        let mut project = fixture_project();
        let text = json!({"id": "text-1", "trackId": "track-1", "startTime": 0.0, "duration": 2.0, "text": "hi"});
        assert!(apply_wire_action(
            &mut project,
            &action(
                "timeline/toolEdit",
                "act-tx1",
                json!({"edits": [{"kind": "text", "id": "text-1", "trackId": "track-1", "index": 0, "before": null, "after": text}]}),
            ),
        ));
        assert_eq!(project.text_clips.as_ref().unwrap()[0].text, "hi");
        let before = value_of(&project.text_clips.as_ref().unwrap()[0]);
        let mut after = before.clone();
        after["text"] = json!("bye");
        assert!(apply_wire_action(
            &mut project,
            &action(
                "timeline/toolEdit",
                "act-tx2",
                json!({"edits": [{"kind": "text", "id": "text-1", "trackId": "track-1", "index": 0, "before": before, "after": after}]}),
            ),
        ));
        assert_eq!(project.text_clips.as_ref().unwrap()[0].text, "bye");
        let before = value_of(&project.text_clips.as_ref().unwrap()[0]);
        assert!(apply_wire_action(
            &mut project,
            &action(
                "timeline/toolEdit",
                "act-tx3",
                json!({"edits": [{"kind": "text", "id": "text-1", "trackId": "track-1", "index": 0, "before": before, "after": null}]}),
            ),
        ));
        assert!(project.text_clips.as_ref().unwrap().is_empty());
    }

    #[test]
    fn tool_edit_transition_replaces_by_id() {
        let mut project = fixture_project();
        let transition =
            json!({"id": "tr-1", "clipAId": "clip-1", "type": "crossfade", "duration": 1.0});
        project.timeline.tracks[0]
            .transitions
            .push(serde_json::from_value(transition.clone()).expect("transition parses"));
        let mut after = transition.clone();
        after["duration"] = json!(0.5);
        assert!(apply_wire_action(
            &mut project,
            &action(
                "timeline/toolEdit",
                "act-tr1",
                json!({"edits": [{"kind": "transition", "id": "tr-1", "trackId": "track-1", "index": 0, "before": transition, "after": after}]}),
            ),
        ));
        assert_eq!(project.timeline.tracks[0].transitions[0].duration, 0.5);
    }

    #[test]
    fn tool_edit_particle_owner_must_match_track_and_values_apply() {
        let mut project = fixture_project();
        let particle =
            json!({"id": "pt-1", "clipId": "clip-1", "trackId": "track-1", "startTime": 0.0, "duration": 1.0});
        assert!(apply_wire_action(
            &mut project,
            &action(
                "timeline/toolEdit",
                "act-pt1",
                json!({"edits": [{"kind": "particle", "id": "pt-1", "trackId": "track-1", "index": 0, "before": null, "after": particle}]}),
            ),
        ));
        let particles = project
            .extra
            .get("particleEffects")
            .and_then(Value::as_array)
            .expect("particleEffects written");
        assert_eq!(particles[0]["id"], "pt-1");
        // The owner clip lives on track-1, so a track-3 attachment rejects.
        let before = particles[0].clone();
        let mut after = before.clone();
        after["trackId"] = json!("track-3");
        let snapshot = project.clone();
        assert!(!apply_wire_action(
            &mut project,
            &action(
                "timeline/toolEdit",
                "act-pt2",
                json!({"edits": [{"kind": "particle", "id": "pt-1", "trackId": "track-3", "index": 0, "before": before, "after": after}]}),
            ),
        ));
        assert_eq!(project, snapshot);
    }

    #[test]
    fn unknown_action_type_is_false() {
        let mut project = fixture_project();
        let before = project.clone();
        for ty in ["clip/split", "track/add", "project/rename", "nonsense", ""] {
            assert!(!apply_wire_action(
                &mut project,
                &action(ty, "act-u", json!({"clipId": "clip-1", "startTime": 3.0}))
            ));
        }
        assert_eq!(project, before);
    }

    #[test]
    fn add_move_remove_round_trip() {
        let mut project = fixture_project();
        assert!(apply_wire_action(
            &mut project,
            &action(
                "clip/add",
                "act-rt",
                json!({"trackId": "track-1", "mediaId": "media-1", "startTime": 5.0, "clipId": "clip-rt"}),
            ),
        ));
        assert!(apply_wire_action(
            &mut project,
            &action(
                "clip/move",
                "act-rt2",
                json!({"clipId": "clip-rt", "startTime": 9.0, "trackId": "track-3"}),
            ),
        ));
        assert_eq!(find_clip_location(&project, "clip-rt"), Some((2, 0)));
        assert!(apply_wire_action(
            &mut project,
            &action("clip/remove", "act-rt3", json!({"clipId": "clip-rt"})),
        ));
        assert!(!clip_exists(&project, "clip-rt"));
    }

    #[test]
    fn snapshot_replace_and_garbage_no_op() {
        let snapshot_value = json!({
            "id": "p-remote",
            "name": "Remote",
            "createdAt": 10,
            "modifiedAt": 20,
            "settings": {
                "width": 1280, "height": 720, "frameRate": 24.0,
                "sampleRate": 48000, "channels": 2,
            },
            "mediaLibrary": {"items": [
                {"id": "media-9", "name": "r.mp4", "type": "video", "isPlaceholder": true},
            ]},
            "timeline": {"tracks": [
                {"id": "track-9", "type": "video", "name": "RV", "clips": [
                    clip_json("clip-9", "media-9", "track-9", 3.0, 6.0),
                ]},
            ]},
        });
        let mut project = fixture_project();
        assert!(apply_snapshot_value(&mut project, &snapshot_value));
        assert_eq!(project.id, "p-remote");
        assert_eq!(project.name, "Remote");
        assert_eq!(project.timeline.tracks.len(), 1);
        assert_eq!(project.timeline.tracks[0].id, "track-9");
        assert!(clip_exists(&project, "clip-9"));

        let before = project.clone();
        assert!(!apply_snapshot_value(&mut project, &json!({"title": "discarded"})));
        assert!(!apply_snapshot_value(&mut project, &Value::Null));
        assert_eq!(project, before, "garbage snapshot leaves project untouched");
        assert!(project_from_snapshot_value(&json!([1, 2, 3])).is_none());
    }

    #[test]
    fn seq_decision_contiguity() {
        assert_eq!(seq_decision(None, 1), SeqDecision::NoBase);
        assert_eq!(seq_decision(None, 0), SeqDecision::NoBase);
        assert_eq!(seq_decision(Some(5), 5), SeqDecision::Duplicate);
        assert_eq!(seq_decision(Some(5), 3), SeqDecision::Duplicate);
        assert_eq!(seq_decision(Some(5), 6), SeqDecision::Apply);
        assert_eq!(seq_decision(Some(5), 7), SeqDecision::Gap);
        assert_eq!(seq_decision(Some(0), 1), SeqDecision::Apply);
    }

    #[test]
    fn sequenced_op_advances_seq_even_when_actions_inapplicable() {
        let mut project = fixture_project();
        let op = sequenced_op(
            6,
            vec![action("clip/split", "act-s1", json!({"clipId": "clip-1", "time": 1.0}))],
        );
        let outcome = apply_sequenced_op(&mut project, &op, Some(5));
        assert_eq!(outcome.decision, SeqDecision::Apply);
        assert_eq!(outcome.applied_actions, 0);
        assert_eq!(outcome.confirmed_seq, Some(6), "seq still advances (spec §3.1)");
    }

    #[test]
    fn sequenced_op_duplicate_and_gap_do_not_apply() {
        let mut project = fixture_project();
        let add = vec![action(
            "clip/add",
            "act-s2",
            json!({"trackId": "track-3", "mediaId": "media-1", "startTime": 0.0, "clipId": "clip-s2"}),
        )];
        let op6 = sequenced_op(6, add.clone());
        let first = apply_sequenced_op(&mut project, &op6, Some(5));
        assert_eq!(first.decision, SeqDecision::Apply);
        assert_eq!(first.applied_actions, 1);
        // Replay of the same seq: duplicate, no double-add.
        let dup = apply_sequenced_op(&mut project, &op6, Some(6));
        assert_eq!(dup.decision, SeqDecision::Duplicate);
        assert_eq!(dup.confirmed_seq, Some(6));
        assert_eq!(track_clips(&project, "track-3").len(), 1);
        // Gap: seq 9 while confirmed 6 — nothing applies.
        let op9 = sequenced_op(9, add);
        let gap = apply_sequenced_op(&mut project, &op9, Some(6));
        assert_eq!(gap.decision, SeqDecision::Gap);
        assert_eq!(gap.confirmed_seq, Some(6));
        assert_eq!(track_clips(&project, "track-3").len(), 1);
        // No base: never applies.
        let nobase = apply_sequenced_op(&mut project, &op6, None);
        assert_eq!(nobase.decision, SeqDecision::NoBase);
        assert_eq!(nobase.confirmed_seq, None);
    }

    #[test]
    fn welcome_ops_apply_in_order_and_stop_at_gap() {
        let mut project = fixture_project();
        let ops = vec![
            sequenced_op(
                11,
                vec![action(
                    "clip/add",
                    "act-w1",
                    json!({"trackId": "track-3", "mediaId": "media-1", "startTime": 0.0, "clipId": "clip-w1"}),
                )],
            ),
            // Duplicate of the snapshot seq: skipped, run continues.
            sequenced_op(
                10,
                vec![action(
                    "clip/add",
                    "act-w0",
                    json!({"trackId": "track-3", "mediaId": "media-1", "startTime": 0.0, "clipId": "clip-w0"}),
                )],
            ),
            sequenced_op(
                12,
                vec![action(
                    "clip/move",
                    "act-w2",
                    json!({"clipId": "clip-w1", "startTime": 4.0}),
                )],
            ),
            // Gap (13 missing): run stops; seq 14 never applies.
            sequenced_op(
                14,
                vec![action("clip/remove", "act-w3", json!({"clipId": "clip-w1"}))],
            ),
        ];
        let outcome = apply_ops_in_order(&mut project, &ops, Some(10));
        assert_eq!(outcome.confirmed_seq, Some(12));
        assert_eq!(outcome.applied_ops, 2);
        assert_eq!(outcome.applied_actions, 2);
        assert_eq!(outcome.stopped, Some(SeqDecision::Gap));
        assert!(clip_exists(&project, "clip-w1"), "gap op must not remove it");
        assert!(!clip_exists(&project, "clip-w0"), "duplicate op skipped");
        let clips = track_clips(&project, "track-3");
        assert_eq!(clips[0].start_time, 4.0);
    }

    #[test]
    fn wire_types_parse_web_shapes() {
        let op: SequencedOp = serde_json::from_value(json!({
            "opId": "c-web:3:abc",
            "baseSeq": 2,
            "actions": [{
                "type": "clip/move",
                "id": "act-9",
                "timestamp": 1_700_000_000_123_i64,
                "params": {"clipId": "clip-1", "startTime": 5.0, "trackId": "track-3"},
            }],
            "touches": ["clip:clip-1", "track:track-3"],
            "locks": ["bin:bin-1"],
            "seq": 3,
            "clientId": "c-web",
            "userId": "u-web",
            "at": 1_700_000_000_999_i64,
        }))
        .expect("web SequencedOp parses");
        assert_eq!(op.seq, 3);
        assert_eq!(op.client_id, "c-web");
        assert_eq!(op.user_id, "u-web");
        assert_eq!(op.at, 1_700_000_000_999);
        assert_eq!(op.op.op_id, "c-web:3:abc");
        assert_eq!(op.op.base_seq, 2);
        assert_eq!(op.op.touches, vec!["clip:clip-1", "track:track-3"]);
        assert_eq!(op.op.locks, vec!["bin:bin-1"]);
        assert_eq!(op.op.actions.len(), 1);
        assert_eq!(op.op.actions[0].action_type, "clip/move");
        assert_eq!(op.op.actions[0].id, "act-9");
        assert_eq!(op.op.actions[0].timestamp, 1_700_000_000_123);
        assert_eq!(op.op.actions[0].params["clipId"], json!("clip-1"));

        // Incomplete ops fail to parse (the collab layer folds
        // these to Unknown rather than a half-typed Op).
        assert!(serde_json::from_value::<SequencedOp>(json!({"seq": 9, "clientId": "c-x"})).is_err());
        assert!(serde_json::from_value::<SequencedOp>(json!({
            "opId": "x", "baseSeq": 0, "actions": [], "touches": [], "locks": [],
            "seq": 1, "clientId": "c-x",
        }))
        .is_err(), "missing userId/at must fail");
    }

    #[test]
    fn snapshot_wire_shape_round_trips() {
        let snap: WireSnapshot = serde_json::from_value(json!({
            "seq": 42,
            "project": {"id": "p1", "anything": true},
        }))
        .expect("snapshot parses");
        assert_eq!(snap.seq, 42);
        assert_eq!(snap.project["id"], json!("p1"));
        let encoded = serde_json::to_value(&snap).expect("snapshot serializes");
        assert_eq!(encoded["seq"].as_u64(), Some(42));
        assert!(encoded.get("project").is_some());
    }

    // ---- T2817 outbound projection diff (pure) ----

    fn typed_clip(
        id: &str,
        media_id: &str,
        track_id: &str,
        start: f64,
        duration: f64,
        in_point: f64,
        out_point: f64,
    ) -> model::Clip {
        serde_json::from_value(json!({
            "id": id,
            "mediaId": media_id,
            "trackId": track_id,
            "startTime": start,
            "duration": duration,
            "inPoint": in_point,
            "outPoint": out_point,
            "transform": default_transform_json(),
        }))
        .expect("typed clip parses")
    }

    fn pclip(
        media_id: &str,
        track_id: &str,
        start: f64,
        duration: f64,
    ) -> ProjectionClip {
        ProjectionClip {
            media_id: media_id.to_string(),
            track_id: track_id.to_string(),
            start_time: start,
            duration,
            in_point: 0.0,
            out_point: duration,
        }
    }

    fn projection(entries: &[(&str, ProjectionClip)]) -> CollabProjection {
        let mut projection = CollabProjection::default();
        for (id, clip) in entries {
            projection.clips.insert((*id).to_string(), clip.clone());
        }
        projection
    }

    fn allowed_media(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn diff_ops(
        baseline: &CollabProjection,
        current: &CollabProjection,
        allowed: &BTreeSet<String>,
    ) -> Vec<WireOp> {
        diff_projection(
            baseline,
            current,
            allowed,
            "c-test:1:op",
            41,
            1_700_000_000_000,
        )
    }

    fn flat_actions(ops: &[WireOp]) -> Vec<WireAction> {
        ops.iter().flat_map(|op| op.actions.clone()).collect()
    }

    fn action_summary(actions: &[WireAction]) -> Vec<(&str, &str)> {
        actions
            .iter()
            .map(|action| {
                (
                    action.action_type.as_str(),
                    action.params["clipId"]
                        .as_str()
                        .expect("every diff action carries clipId"),
                )
            })
            .collect()
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn projection_from_clips_first_wins_skips_empty_reorder_insensitive() {
        let clips = vec![
            typed_clip("clip-b", "media-1", "track-1", 2.0, 1.0, 0.0, 1.0),
            typed_clip("clip-a", "media-1", "track-3", 0.0, 1.0, 0.0, 1.0),
            typed_clip("clip-c", "media-2", "track-1", 5.0, 2.0, 1.0, 3.0),
        ];
        let reversed: Vec<model::Clip> = clips.iter().rev().cloned().collect();
        assert_eq!(
            projection_from_clips(&clips),
            projection_from_clips(&reversed),
            "keyed by id: vec order does not matter",
        );
        let proj = projection_from_clips(&clips);
        assert_eq!(proj.len(), 3);
        assert_eq!(proj.get("clip-c").expect("clip-c").in_point, 1.0);

        // Duplicate ids: first occurrence wins. Empty ids: skipped.
        let with_dupes = vec![
            typed_clip("clip-b", "media-1", "track-1", 2.0, 1.0, 0.0, 1.0),
            typed_clip("clip-b", "media-1", "track-3", 99.0, 1.0, 0.0, 1.0),
            typed_clip("", "media-1", "track-1", 0.0, 1.0, 0.0, 1.0),
        ];
        let proj = projection_from_clips(&with_dupes);
        assert_eq!(proj.len(), 1);
        let clip_b = proj.get("clip-b").expect("clip-b present");
        assert_eq!(clip_b.start_time, 2.0, "first duplicate wins");
        assert_eq!(clip_b.track_id, "track-1");
    }

    #[test]
    fn projection_from_project_uses_containing_track_and_shared_media() {
        let mut project = fixture_project();
        // Stale clip.track_id: containment (track-1) must win.
        project.timeline.tracks[0].clips[0].track_id = "track-3".to_string();
        let proj = projection_from_project(&project);
        assert_eq!(proj.len(), 2, "clip-1 + clip-2 (locked track included)");
        assert_eq!(proj.get("clip-1").expect("clip-1").track_id, "track-1");
        assert_eq!(proj.get("clip-1").expect("clip-1").media_id, "media-1");
        assert_eq!(
            shared_media_ids(&project),
            allowed_media(&["media-1", "media-2"])
        );
    }

    #[test]
    fn diff_no_op_empty_and_identical() {
        let allowed = allowed_media(&["media-1"]);
        assert!(diff_ops(
            &CollabProjection::default(),
            &CollabProjection::default(),
            &allowed
        )
        .is_empty());
        let proj = projection(&[
            ("clip-a", pclip("media-1", "track-1", 0.0, 4.0)),
            ("clip-b", pclip("media-1", "track-3", 3.0, 2.0)),
        ]);
        assert!(diff_ops(&proj, &proj.clone(), &allowed).is_empty());
    }

    #[test]
    fn diff_add_params_envelope_and_touches() {
        let allowed = allowed_media(&["media-1"]);
        let current = projection(&[("clip-new", pclip("media-1", "track-3", 2.5, 3.0))]);
        let ops = diff_ops(&CollabProjection::default(), &current, &allowed);
        assert_eq!(ops.len(), 1, "one batched op per tick");
        let op = &ops[0];
        assert_eq!(op.op_id, "c-test:1:op");
        assert_eq!(op.base_seq, 41);
        assert!(op.locks.is_empty());
        assert_eq!(
            op.touches,
            strings(&["clip:clip-new", "media:media-1", "track:track-3"])
        );
        assert_eq!(op.actions.len(), 1);
        let action = &op.actions[0];
        assert_eq!(action.action_type, "clip/add");
        assert_eq!(action.id, "c-test:1:op:0", "action id derives from op_id");
        assert_eq!(action.timestamp, 1_700_000_000_000);
        assert_eq!(action.params["trackId"], json!("track-3"));
        assert_eq!(action.params["mediaId"], json!("media-1"));
        assert_eq!(action.params["startTime"], json!(2.5));
        assert_eq!(action.params["clipId"], json!("clip-new"));
        assert_eq!(action.params["duration"], json!(3.0));
        assert_eq!(action.params["inPoint"], json!(0.0));
        assert_eq!(action.params["outPoint"], json!(3.0));
        assert_eq!(action.params.as_object().expect("params object").len(), 7);
    }

    #[test]
    fn diff_remove_params_and_touches() {
        let allowed = allowed_media(&["media-1"]);
        let baseline = projection(&[("clip-1", pclip("media-1", "track-1", 0.0, 4.0))]);
        let ops = diff_ops(&baseline, &CollabProjection::default(), &allowed);
        assert_eq!(ops.len(), 1);
        let op = &ops[0];
        assert_eq!(
            op.touches,
            strings(&["clip:clip-1", "track:track-1"]),
            "ordinary remove touches its baseline track only \
             (`media:{{old}}` is added solely for a paired \
             media-replacement remove — see section docs)",
        );
        let actions = flat_actions(&ops);
        assert_eq!(action_summary(&actions), vec![("clip/remove", "clip-1")]);
        assert_eq!(actions[0].params, json!({"clipId": "clip-1"}));
    }

    #[test]
    fn diff_move_same_and_cross_track_carries_no_duration() {
        let allowed = allowed_media(&["media-1"]);
        let baseline = projection(&[("clip-1", pclip("media-1", "track-1", 0.0, 4.0))]);

        // Same-track start change: explicit trackId, no duration key
        // (the applier's move cannot carry duration; the peer keeps
        // its own duration verbatim).
        let same_track = projection(&[("clip-1", pclip("media-1", "track-1", 20.0, 4.0))]);
        let ops = diff_ops(&baseline, &same_track, &allowed);
        let actions = flat_actions(&ops);
        assert_eq!(action_summary(&actions), vec![("clip/move", "clip-1")]);
        assert_eq!(actions[0].params["startTime"], json!(20.0));
        assert_eq!(actions[0].params["trackId"], json!("track-1"));
        assert!(actions[0].params.get("duration").is_none());
        assert_eq!(
            ops[0].touches,
            strings(&["clip:clip-1", "track:track-1"])
        );

        // Cross-track: touches both source and target tracks.
        let cross = projection(&[("clip-1", pclip("media-1", "track-3", 1.0, 4.0))]);
        let ops = diff_ops(&baseline, &cross, &allowed);
        let actions = flat_actions(&ops);
        assert_eq!(actions[0].params["trackId"], json!("track-3"));
        assert!(actions[0].params.get("duration").is_none());
        assert_eq!(
            ops[0].touches,
            strings(&["clip:clip-1", "track:track-1", "track:track-3"])
        );
    }

    #[test]
    fn diff_mixed_order_is_removes_adds_moves_trims_sorted_by_id() {
        let allowed = allowed_media(&["media-1", "media-2"]);
        let baseline = projection(&[
            ("clip-remove-b", pclip("media-1", "track-1", 0.0, 1.0)),
            ("clip-move-b", pclip("media-1", "track-1", 0.0, 1.0)),
            ("clip-remove-a", pclip("media-1", "track-1", 0.0, 1.0)),
            ("clip-keep", pclip("media-1", "track-1", 0.0, 1.0)),
            ("clip-move-a", pclip("media-1", "track-1", 0.0, 1.0)),
            ("clip-trim-b", pclip("media-1", "track-3", 0.0, 1.0)),
            ("clip-trim-a", pclip("media-1", "track-1", 0.0, 1.0)),
        ]);
        let current = projection(&[
            ("clip-move-a", pclip("media-1", "track-3", 3.0, 1.0)),
            ("clip-add-b", pclip("media-1", "track-3", 1.0, 2.0)),
            ("clip-keep", pclip("media-1", "track-1", 0.0, 1.0)),
            ("clip-move-b", pclip("media-1", "track-1", 7.0, 1.0)),
            ("clip-add-a", pclip("media-1", "track-1", 2.0, 2.0)),
            ("clip-trim-b", pclip("media-1", "track-3", 0.0, 3.0)),
            ("clip-trim-a", pclip("media-1", "track-1", 0.0, 2.0)),
        ]);
        let ops = diff_ops(&baseline, &current, &allowed);
        assert_eq!(ops.len(), 1, "mixed tick batches into one op");
        let actions = flat_actions(&ops);
        assert_eq!(
            action_summary(&actions),
            vec![
                ("clip/remove", "clip-remove-a"),
                ("clip/remove", "clip-remove-b"),
                ("clip/add", "clip-add-a"),
                ("clip/add", "clip-add-b"),
                ("clip/move", "clip-move-a"),
                ("clip/move", "clip-move-b"),
                ("clip/trim", "clip-trim-a"),
                ("clip/trim", "clip-trim-b"),
            ],
            "deterministic regardless of source vec order",
        );
        // Action ids mint in emission order over emitted actions only.
        let ids: Vec<&str> = actions.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "c-test:1:op:0",
                "c-test:1:op:1",
                "c-test:1:op:2",
                "c-test:1:op:3",
                "c-test:1:op:4",
                "c-test:1:op:5",
                "c-test:1:op:6",
                "c-test:1:op:7",
            ]
        );
        assert_eq!(
            ops[0].touches,
            strings(&[
                "clip:clip-add-a",
                "clip:clip-add-b",
                "clip:clip-move-a",
                "clip:clip-move-b",
                "clip:clip-remove-a",
                "clip:clip-remove-b",
                "clip:clip-trim-a",
                "clip:clip-trim-b",
                "media:media-1",
                "track:track-1",
                "track:track-3",
            ])
        );
    }

    #[test]
    fn diff_media_gate_excludes_adds_only() {
        // C10: an add whose media is outside the shared set is
        // excluded (the peer applier would silently no-op it while
        // still advancing seq — emitting it would be a lie).
        let current = projection(&[
            ("clip-ok", pclip("media-1", "track-1", 0.0, 1.0)),
            ("clip-local", pclip("media-local", "track-1", 2.0, 1.0)),
        ]);
        let ops = diff_ops(
            &CollabProjection::default(),
            &current,
            &allowed_media(&["media-1"]),
        );
        let actions = flat_actions(&ops);
        assert_eq!(action_summary(&actions), vec![("clip/add", "clip-ok")]);
        assert!(diff_ops(
            &CollabProjection::default(),
            &current,
            &allowed_media(&[])
        )
        .is_empty());

        // Moves/removes carry no mediaId and are not library-gated:
        // a baseline clip whose media left the allowed set can
        // still be moved/removed.
        let baseline = projection(&[
            ("clip-x", pclip("media-local", "track-1", 0.0, 1.0)),
            ("clip-y", pclip("media-local", "track-1", 0.0, 1.0)),
        ]);
        let current = projection(&[("clip-x", pclip("media-local", "track-1", 5.0, 1.0))]);
        let ops = diff_ops(&baseline, &current, &allowed_media(&[]));
        let actions = flat_actions(&ops);
        assert_eq!(
            action_summary(&actions),
            vec![("clip/remove", "clip-y"), ("clip/move", "clip-x")]
        );
    }

    #[test]
    fn diff_slip_emits_trim_and_identical_slipped_projection_is_no_op() {
        // T3113/B4: a pure slip (in/out shift, duration preserved)
        // now emits `clip/trim` with the shifted window, like a
        // duration change. The no-phantom guard that remains at
        // this layer is identity: a slipped baseline clip against
        // an identical current side emits nothing (supplying true
        // in/out on both sides is the caller-side B6 contract —
        // see the section docs).
        let allowed = allowed_media(&["media-1", "media-2"]);

        // No phantom trim: slipped baseline vs identical current.
        let mut slipped = pclip("media-1", "track-1", 0.0, 4.0);
        slipped.in_point = 1.0;
        slipped.out_point = 5.0;
        let baseline = projection(&[("clip-1", slipped.clone())]);
        let current = projection(&[("clip-1", slipped)]);
        assert!(
            diff_ops(&baseline, &current, &allowed).is_empty(),
            "identical slipped projections must emit no phantom trim",
        );

        // Pure slip: in/out shift with duration kept.
        let baseline = projection(&[("clip-1", pclip("media-1", "track-1", 0.0, 4.0))]);
        let mut slip = pclip("media-1", "track-1", 0.0, 4.0);
        slip.in_point = 1.0;
        slip.out_point = 5.0;
        let current = projection(&[("clip-1", slip)]);
        let ops = diff_ops(&baseline, &current, &allowed);
        let actions = flat_actions(&ops);
        assert_eq!(action_summary(&actions), vec![("clip/trim", "clip-1")]);
        assert_eq!(
            actions[0].params,
            json!({"clipId": "clip-1", "inPoint": 1.0, "outPoint": 5.0}),
        );
        assert_eq!(
            ops[0].touches,
            strings(&["clip:clip-1", "track:track-1"]),
            "slip trim touches its clip + containing track",
        );

        // Changing only `in_point` (out/duration kept) still emits,
        // with `outPoint` recomputed as `in + duration`.
        let mut baseline_slip = pclip("media-1", "track-1", 0.0, 4.0);
        baseline_slip.in_point = 1.0;
        baseline_slip.out_point = 5.0;
        let baseline = projection(&[("clip-1", baseline_slip)]);
        let mut only_in = pclip("media-1", "track-1", 0.0, 4.0);
        only_in.in_point = 2.0;
        only_in.out_point = 5.0;
        let current = projection(&[("clip-1", only_in)]);
        let actions = flat_actions(&diff_ops(&baseline, &current, &allowed));
        assert_eq!(action_summary(&actions), vec![("clip/trim", "clip-1")]);
        assert_eq!(actions[0].params["inPoint"], json!(2.0));
        assert_eq!(actions[0].params["outPoint"], json!(6.0));

        // Changing only `out_point` (in/duration kept) also emits,
        // again with `outPoint` recomputed as `in + duration`.
        let baseline = projection(&[("clip-1", pclip("media-1", "track-1", 0.0, 4.0))]);
        let mut only_out = pclip("media-1", "track-1", 0.0, 4.0);
        only_out.out_point = 2.0;
        let current = projection(&[("clip-1", only_out)]);
        let actions = flat_actions(&diff_ops(&baseline, &current, &allowed));
        assert_eq!(action_summary(&actions), vec![("clip/trim", "clip-1")]);
        assert_eq!(actions[0].params["inPoint"], json!(0.0));
        assert_eq!(actions[0].params["outPoint"], json!(4.0));

        // Duration change on a slipped clip emits the slipped
        // inPoint (not 0).
        let mut base_slipped = pclip("media-1", "track-1", 0.0, 4.0);
        base_slipped.in_point = 1.0;
        base_slipped.out_point = 5.0;
        let baseline = projection(&[("clip-1", base_slipped)]);
        let mut shrunk = pclip("media-1", "track-1", 0.0, 2.0);
        shrunk.in_point = 1.0;
        shrunk.out_point = 3.0;
        let current = projection(&[("clip-1", shrunk)]);
        let actions = flat_actions(&diff_ops(&baseline, &current, &allowed));
        assert_eq!(action_summary(&actions), vec![("clip/trim", "clip-1")]);
        assert_eq!(
            actions[0].params,
            json!({"clipId": "clip-1", "inPoint": 1.0, "outPoint": 3.0}),
        );
    }

    #[test]
    fn diff_media_only_change_emits_remove_add_pair() {
        // T3113/B5: a surviving id whose media changed emits
        // `clip/remove` + `clip/add` (no set-media wire op); the
        // add carries the new media and timing, and no move/trim
        // is emitted for that id even when placement/timing also
        // changed. Touches: clip + track:{old} + media:{old} for
        // the remove, track:{new} + media:{new} for the add.
        let allowed = allowed_media(&["media-1", "media-2"]);
        let baseline = projection(&[("clip-1", pclip("media-1", "track-1", 0.0, 4.0))]);

        // Media-only change, placement/timing untouched.
        let current = projection(&[("clip-1", pclip("media-2", "track-1", 0.0, 4.0))]);
        let ops = diff_ops(&baseline, &current, &allowed);
        let actions = flat_actions(&ops);
        assert_eq!(
            action_summary(&actions),
            vec![("clip/remove", "clip-1"), ("clip/add", "clip-1")],
        );
        assert_eq!(actions[0].params, json!({"clipId": "clip-1"}));
        assert_eq!(actions[1].params["trackId"], json!("track-1"));
        assert_eq!(actions[1].params["mediaId"], json!("media-2"));
        assert_eq!(actions[1].params["startTime"], json!(0.0));
        assert_eq!(actions[1].params["duration"], json!(4.0));
        assert_eq!(actions[1].params["inPoint"], json!(0.0));
        assert_eq!(actions[1].params["outPoint"], json!(4.0));
        assert_eq!(
            ops[0].touches,
            strings(&[
                "clip:clip-1",
                "media:media-1",
                "media:media-2",
                "track:track-1",
            ]),
        );

        // Media change that also moves and retimes the clip: still
        // only the pair — no `clip/move`, no `clip/trim` — and the
        // add carries the new placement/timing.
        let mut replaced = pclip("media-2", "track-3", 2.5, 3.0);
        replaced.in_point = 0.5;
        replaced.out_point = 3.5;
        let current = projection(&[("clip-1", replaced)]);
        let ops = diff_ops(&baseline, &current, &allowed);
        let actions = flat_actions(&ops);
        assert_eq!(
            action_summary(&actions),
            vec![("clip/remove", "clip-1"), ("clip/add", "clip-1")],
            "remove+add only, in emission order",
        );
        assert_eq!(actions[1].params["trackId"], json!("track-3"));
        assert_eq!(actions[1].params["mediaId"], json!("media-2"));
        assert_eq!(actions[1].params["startTime"], json!(2.5));
        assert_eq!(actions[1].params["duration"], json!(3.0));
        assert_eq!(actions[1].params["inPoint"], json!(0.5));
        assert_eq!(actions[1].params["outPoint"], json!(3.5));
        assert_eq!(
            ops[0].touches,
            strings(&[
                "clip:clip-1",
                "media:media-1",
                "media:media-2",
                "track:track-1",
                "track:track-3",
            ]),
            "pair touches old+new track and old+new media",
        );
    }

    #[test]
    fn diff_media_change_to_gated_media_emits_nothing_for_that_clip() {
        // T3113/B5: when the new media/placement is not addable
        // (media outside the allowed set, empty media/track, or
        // invalid start), the clip is left completely untouched —
        // no remove without its paired add, and no move/trim
        // either. Every case also changes timing/track so a
        // stray move/trim would be visible.
        let baseline = projection(&[("clip-1", pclip("media-1", "track-1", 0.0, 4.0))]);
        let cases: Vec<(&str, ProjectionClip, BTreeSet<String>)> = vec![
            (
                "new media outside allowed set",
                pclip("media-local", "track-3", 5.0, 9.0),
                allowed_media(&["media-1"]),
            ),
            (
                "empty new media",
                pclip("", "track-3", 5.0, 9.0),
                allowed_media(&["media-1", "media-2"]),
            ),
            (
                "allowed media but empty track",
                pclip("media-2", "", 5.0, 9.0),
                allowed_media(&["media-1", "media-2"]),
            ),
            (
                "allowed media but NaN start",
                pclip("media-2", "track-3", f64::NAN, 9.0),
                allowed_media(&["media-1", "media-2"]),
            ),
            (
                "allowed media but negative start",
                pclip("media-2", "track-3", -1.0, 9.0),
                allowed_media(&["media-1", "media-2"]),
            ),
        ];
        for (label, current_clip, allowed) in cases {
            let current = projection(&[("clip-1", current_clip)]);
            assert!(
                diff_ops(&baseline, &current, &allowed).is_empty(),
                "{label} must emit nothing for that clip",
            );
        }

        // A gated replacement neither emits nor consumes an action
        // id: an unrelated ordinary move in the same tick is the
        // only (first) action.
        let baseline = projection(&[
            ("clip-1", pclip("media-1", "track-1", 0.0, 4.0)),
            ("clip-2", pclip("media-1", "track-1", 0.0, 1.0)),
        ]);
        let current = projection(&[
            ("clip-1", pclip("media-local", "track-3", 5.0, 9.0)),
            ("clip-2", pclip("media-1", "track-1", 5.0, 1.0)),
        ]);
        let ops = diff_ops(&baseline, &current, &allowed_media(&["media-1"]));
        let actions = flat_actions(&ops);
        assert_eq!(action_summary(&actions), vec![("clip/move", "clip-2")]);
        assert_eq!(actions[0].id, "c-test:1:op:0");
    }

    #[test]
    fn gated_media_replacement_ids_matches_the_unaddable_diff_gate() {
        // T3118 (B5): the notice helper reports exactly the surviving
        // ids whose media changed to an unaddable replacement, in
        // projection map order; unchanged/added/removed clips never
        // report, and the same cases the diff leaves silent are
        // exactly the ones reported.
        let baseline = projection(&[
            ("clip-1", pclip("media-1", "track-1", 0.0, 4.0)),
            ("clip-2", pclip("media-1", "track-1", 0.0, 4.0)),
            ("clip-3", pclip("media-1", "track-1", 0.0, 4.0)),
            ("clip-removed", pclip("media-1", "track-1", 0.0, 4.0)),
        ]);
        let current = projection(&[
            ("clip-1", pclip("media-local", "track-1", 0.0, 4.0)),
            ("clip-2", pclip("media-2", "track-1", 0.0, 4.0)),
            ("clip-3", pclip("media-1", "track-1", 5.0, 4.0)),
            ("clip-added", pclip("media-2", "track-1", 0.0, 4.0)),
        ]);
        let allowed = allowed_media(&["media-1", "media-2"]);
        assert_eq!(
            gated_media_replacement_ids(&baseline, &current, &allowed),
            vec!["clip-1".to_string()]
        );
        // The emitted ops for that diff carry only the addable swap
        // pair (clip-2), the ordinary add (clip-added) and move
        // (clip-3): the gated id appears in neither actions nor
        // touches.
        let ops = diff_ops(&baseline, &current, &allowed);
        let actions = flat_actions(&ops);
        assert_eq!(
            action_summary(&actions),
            vec![
                ("clip/remove", "clip-2"),
                ("clip/remove", "clip-removed"),
                ("clip/add", "clip-2"),
                ("clip/add", "clip-added"),
                ("clip/move", "clip-3"),
            ],
        );
        assert!(
            ops.iter()
                .all(|op| !op.touches.iter().any(|t| t == "clip:clip-1")),
            "gated clip is not touched"
        );

        // Every unaddable case from the diff gate is reported.
        let one = projection(&[("clip-1", pclip("media-1", "track-1", 0.0, 4.0))]);
        let cases: Vec<(&str, ProjectionClip, BTreeSet<String>)> = vec![
            (
                "new media outside allowed set",
                pclip("media-local", "track-3", 5.0, 9.0),
                allowed_media(&["media-1"]),
            ),
            (
                "empty new media",
                pclip("", "track-3", 5.0, 9.0),
                allowed_media(&["media-1", "media-2"]),
            ),
            (
                "allowed media but empty track",
                pclip("media-2", "", 5.0, 9.0),
                allowed_media(&["media-1", "media-2"]),
            ),
            (
                "allowed media but NaN start",
                pclip("media-2", "track-3", f64::NAN, 9.0),
                allowed_media(&["media-1", "media-2"]),
            ),
            (
                "allowed media but negative start",
                pclip("media-2", "track-3", -1.0, 9.0),
                allowed_media(&["media-1", "media-2"]),
            ),
        ];
        for (label, current_clip, allowed) in cases {
            let current = projection(&[("clip-1", current_clip)]);
            assert_eq!(
                gated_media_replacement_ids(&one, &current, &allowed),
                vec!["clip-1".to_string()],
                "{label} must be reported"
            );
            assert!(
                diff_ops(&one, &current, &allowed).is_empty(),
                "{label} must emit nothing"
            );
        }

        // Valid addable replacement: reported empty (and the diff
        // emits the pair).
        let current = projection(&[("clip-1", pclip("media-2", "track-3", 5.0, 9.0))]);
        assert!(gated_media_replacement_ids(&one, &current, &allowed).is_empty());
        assert_eq!(flat_actions(&diff_ops(&one, &current, &allowed)).len(), 2);

        // Identical projections report nothing; an empty clip id is
        // never reported.
        assert!(gated_media_replacement_ids(&one, &one, &allowed).is_empty());
        let empty_id_baseline = projection(&[("", pclip("media-1", "track-1", 0.0, 4.0))]);
        let empty_id_current = projection(&[("", pclip("media-local", "track-1", 0.0, 4.0))]);
        assert!(
            gated_media_replacement_ids(&empty_id_baseline, &empty_id_current, &allowed)
                .is_empty()
        );
    }

    #[test]
    fn diff_duration_change_emits_trim() {
        // T2975: duration diffs emit `clip/trim` carrying
        // inPoint/outPoint only (the applier derives duration);
        // `clip/move` still never carries a duration field.
        let allowed = allowed_media(&["media-1"]);
        let baseline = projection(&[("clip-1", pclip("media-1", "track-1", 0.0, 4.0))]);

        // Consistent trim: in 0, duration 9 (out 9 in the helper).
        let current = projection(&[("clip-1", pclip("media-1", "track-1", 0.0, 9.0))]);
        let ops = diff_ops(&baseline, &current, &allowed);
        let actions = flat_actions(&ops);
        assert_eq!(action_summary(&actions), vec![("clip/trim", "clip-1")]);
        assert_eq!(
            actions[0].params,
            json!({"clipId": "clip-1", "inPoint": 0.0, "outPoint": 9.0}),
        );
        assert_eq!(
            ops[0].touches,
            strings(&["clip:clip-1", "track:track-1"]),
            "trim touches its clip + containing track (touches.ts)",
        );

        // Offset window: in 1, duration 2 -> out 3.
        let mut offset = pclip("media-1", "track-1", 0.0, 2.0);
        offset.in_point = 1.0;
        offset.out_point = 3.0;
        let current = projection(&[("clip-1", offset)]);
        let actions = flat_actions(&diff_ops(&baseline, &current, &allowed));
        assert_eq!(action_summary(&actions), vec![("clip/trim", "clip-1")]);
        assert_eq!(actions[0].params["inPoint"], json!(1.0));
        assert_eq!(actions[0].params["outPoint"], json!(3.0));

        // Duration-only typed change (in/out stale at 0/4, as
        // mirror sync leaves them): outPoint is recomputed as
        // in + duration so the peer derives the new duration.
        let mut duration_only = pclip("media-1", "track-1", 0.0, 9.0);
        duration_only.out_point = 4.0;
        let current = projection(&[("clip-1", duration_only)]);
        let actions = flat_actions(&diff_ops(&baseline, &current, &allowed));
        assert_eq!(action_summary(&actions), vec![("clip/trim", "clip-1")]);
        assert_eq!(actions[0].params["inPoint"], json!(0.0));
        assert_eq!(actions[0].params["outPoint"], json!(9.0));

        // Start + duration together: move first, then trim; the
        // move still carries no duration key.
        let current = projection(&[("clip-1", pclip("media-1", "track-1", 5.0, 9.0))]);
        let actions = flat_actions(&diff_ops(&baseline, &current, &allowed));
        assert_eq!(
            action_summary(&actions),
            vec![("clip/move", "clip-1"), ("clip/trim", "clip-1")],
        );
        assert!(actions[0].params.get("duration").is_none());
        assert!(actions[1].params.get("duration").is_none());
    }

    #[test]
    fn diff_invalid_durations_excluded() {
        // Trims the applier would reject are dropped by the diff,
        // like invalid starts: NaN (compares unequal, then fails
        // the gate), infinite, zero, negative durations, and a
        // non-finite/negative in-point.
        let allowed = allowed_media(&["media-1"]);
        let baseline = projection(&[("clip-1", pclip("media-1", "track-1", 0.0, 4.0))]);
        let mut bad_in = pclip("media-1", "track-1", 0.0, 9.0);
        bad_in.in_point = f64::NAN;
        let mut neg_in = pclip("media-1", "track-1", 0.0, 9.0);
        neg_in.in_point = -1.0;
        let cases: Vec<(&str, ProjectionClip)> = vec![
            ("NaN duration", pclip("media-1", "track-1", 0.0, f64::NAN)),
            ("infinite duration", pclip("media-1", "track-1", 0.0, f64::INFINITY)),
            ("zero duration", pclip("media-1", "track-1", 0.0, 0.0)),
            ("negative duration", pclip("media-1", "track-1", 0.0, -2.0)),
            ("NaN inPoint", bad_in),
            ("negative inPoint", neg_in),
        ];
        for (label, current_clip) in cases {
            let current = projection(&[("clip-1", current_clip)]);
            assert!(
                diff_ops(&baseline, &current, &allowed).is_empty(),
                "{label} must emit no trim",
            );
        }
    }

    #[test]
    fn diff_invalid_starts_and_empty_track_excluded() {
        let allowed = allowed_media(&["media-1"]);
        // Adds the peer applier would reject (negative / NaN /
        // infinite start, empty track) are dropped by the diff.
        let current = projection(&[
            ("clip-neg", pclip("media-1", "track-1", -1.0, 1.0)),
            ("clip-nan", pclip("media-1", "track-1", f64::NAN, 1.0)),
            ("clip-inf", pclip("media-1", "track-1", f64::INFINITY, 1.0)),
            ("clip-notrack", pclip("media-1", "", 0.0, 1.0)),
        ]);
        assert!(diff_ops(&CollabProjection::default(), &current, &allowed).is_empty());
        // A move to an invalid start is likewise dropped.
        let baseline = projection(&[("clip-1", pclip("media-1", "track-1", 0.0, 1.0))]);
        let current = projection(&[("clip-1", pclip("media-1", "track-1", f64::NAN, 1.0))]);
        assert!(diff_ops(&baseline, &current, &allowed).is_empty());
    }

    #[test]
    fn diff_nonfinite_timing_omitted_from_add_params() {
        // Non-finite duration/out are omitted (not serialized — a
        // NaN would become JSON null anyway) so the peer applier
        // applies its fallbacks; finite inPoint is kept.
        let allowed = allowed_media(&["media-1"]);
        let mut clip = pclip("media-1", "track-1", 0.0, f64::NAN);
        clip.in_point = 0.5;
        let current = projection(&[("clip-x", clip)]);
        let actions = flat_actions(&diff_ops(
            &CollabProjection::default(),
            &current,
            &allowed,
        ));
        assert_eq!(action_summary(&actions), vec![("clip/add", "clip-x")]);
        let params = actions[0].params.as_object().expect("params object");
        assert!(!params.contains_key("duration"));
        assert!(!params.contains_key("outPoint"));
        assert_eq!(actions[0].params["inPoint"], json!(0.5));
    }

    #[test]
    fn echo_round_trip_advance_baseline_converges_projections() {
        // The core echo-suppression contract: diff, advance the
        // baseline project by applying the ops through the real
        // applier, and the re-diff against the same live project
        // is empty — here with full projection equality because
        // every change is slice-1 expressible.
        let mut baseline = fixture_project();
        let mut live = fixture_project();
        let clip_del = typed_clip("clip-del", "media-1", "track-1", 10.0, 1.0, 0.0, 1.0);
        baseline.timeline.tracks[0].clips.push(clip_del.clone());
        live.timeline.tracks[0].clips.push(clip_del);

        // Live edits: add clip-new (track-3), move clip-1 ->
        // track-3 @5, remove clip-del.
        live.timeline.tracks[2]
            .clips
            .push(typed_clip("clip-new", "media-1", "track-3", 2.0, 3.0, 0.5, 3.5));
        let mut moved = live.timeline.tracks[0].clips[0].clone();
        moved.start_time = 5.0;
        moved.track_id = "track-3".to_string();
        live.timeline.tracks[0].clips.remove(0);
        live.timeline.tracks[2].clips.push(moved);
        live.timeline.tracks[0]
            .clips
            .retain(|clip| clip.id != "clip-del");

        let allowed = shared_media_ids(&baseline);
        let baseline_proj = projection_from_project(&baseline);
        let live_proj = projection_from_project(&live);
        let ops = diff_projection(
            &baseline_proj,
            &live_proj,
            &allowed,
            "c-test:9:op",
            8,
            1_700_000_000_000,
        );
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].actions.len(), 3, "remove + add + move");
        let expected = ops[0].actions.len();
        assert_eq!(
            advance_baseline(&mut baseline, &ops),
            expected,
            "every emitted action applies to the baseline clone",
        );
        let advanced = projection_from_project(&baseline);
        assert_eq!(advanced, live_proj);
        assert!(
            diff_projection(
                &advanced,
                &live_proj,
                &allowed,
                "c-test:10:op",
                9,
                1_700_000_000_000,
            )
            .is_empty(),
            "echo of own ops must diff to nothing",
        );
    }

    #[test]
    fn echo_trim_round_trip_advance_baseline_converges() {
        // T2975 echo suppression for trims: a duration-only local
        // change diffs to one `clip/trim`; advancing the baseline
        // through the real applier derives the same duration, so
        // projections converge exactly and the re-diff is empty.
        let mut baseline = fixture_project();
        let mut live = fixture_project();
        {
            let clip = &mut live.timeline.tracks[0].clips[0];
            clip.duration = 9.0;
            clip.out_point = 9.0;
        }
        let allowed = shared_media_ids(&baseline);
        let live_proj = projection_from_project(&live);
        let ops = diff_projection(
            &projection_from_project(&baseline),
            &live_proj,
            &allowed,
            "c-test:11:op",
            10,
            1_700_000_000_000,
        );
        let actions = flat_actions(&ops);
        assert_eq!(action_summary(&actions), vec![("clip/trim", "clip-1")]);
        assert_eq!(advance_baseline(&mut baseline, &ops), 1);
        let advanced = projection_from_project(&baseline);
        assert_eq!(advanced, live_proj, "trim echo converges exactly");
        assert!(
            diff_projection(&advanced, &live_proj, &allowed, "c-test:12:op", 11, 0).is_empty(),
            "echo of our own trim must diff to nothing",
        );

        // Move + trim in one tick: both emit, both apply, converge.
        let mut baseline = fixture_project();
        let mut live = fixture_project();
        {
            let clip = &mut live.timeline.tracks[0].clips[0];
            clip.start_time = 6.0;
            clip.duration = 9.0;
            clip.out_point = 9.0;
        }
        let live_proj = projection_from_project(&live);
        let ops = diff_projection(
            &projection_from_project(&baseline),
            &live_proj,
            &allowed,
            "c-test:13:op",
            12,
            1_700_000_000_000,
        );
        assert_eq!(
            action_summary(&flat_actions(&ops)),
            vec![("clip/move", "clip-1"), ("clip/trim", "clip-1")],
        );
        assert_eq!(advance_baseline(&mut baseline, &ops), 2);
        let advanced = projection_from_project(&baseline);
        assert_eq!(advanced, live_proj);
        assert!(
            diff_projection(&advanced, &live_proj, &allowed, "c-test:14:op", 13, 0).is_empty(),
            "move+trim echo must diff to nothing",
        );
    }

    #[test]
    fn echo_move_plus_slip_emits_move_and_trim_and_converges_after_advance() {
        // T3113/B4 (updated T2868 echo test): move + slip together
        // now emit `clip/move` followed by `clip/trim` (the
        // duration-preserved slip window is expressible). Advancing
        // the baseline applies both (2 actions), so the rebuilt
        // projection converges on the live side and the re-diff is
        // empty because nothing diverges — no slip residual is left
        // silently unexpressed.
        let mut baseline = fixture_project();
        let mut live = fixture_project();
        {
            let clip = &mut live.timeline.tracks[0].clips[0];
            clip.start_time = 6.0;
            clip.in_point = 1.0;
            clip.out_point = 5.0;
        }
        let allowed = shared_media_ids(&baseline);
        let ops = diff_projection(
            &projection_from_project(&baseline),
            &projection_from_project(&live),
            &allowed,
            "c-test:15:op",
            14,
            1_700_000_000_000,
        );
        let actions = flat_actions(&ops);
        assert_eq!(
            action_summary(&actions),
            vec![("clip/move", "clip-1"), ("clip/trim", "clip-1")],
            "move plus the slip trim",
        );
        assert_eq!(
            actions[1].params,
            json!({"clipId": "clip-1", "inPoint": 1.0, "outPoint": 5.0}),
        );
        assert_eq!(advance_baseline(&mut baseline, &ops), 2);
        let advanced = projection_from_project(&baseline);
        let live_proj = projection_from_project(&live);
        assert_eq!(
            advanced, live_proj,
            "advanced baseline converges on the slipped live window",
        );
        assert!(
            diff_projection(&advanced, &live_proj, &allowed, "c-test:16:op", 15, 0).is_empty(),
            "converged echo must diff to nothing",
        );
    }

    #[test]
    fn advance_baseline_counts_rejections_without_mutating_them() {
        // Locked-track move/remove are rejected by the applier;
        // the applied count exposes the shortfall so the caller
        // does not mistake a rejected op for an advanced baseline.
        // (fixture track-2 is locked and holds clip-2.)
        let mut baseline = fixture_project();
        let op = WireOp {
            op_id: "c-test:rej".to_string(),
            base_seq: 0,
            actions: vec![
                action(
                    "clip/move",
                    "act-rej1",
                    json!({"clipId": "clip-1", "startTime": 1.0, "trackId": "track-2"}),
                ),
                action("clip/remove", "act-rej2", json!({"clipId": "clip-2"})),
                action(
                    "clip/add",
                    "act-rej3",
                    json!({"trackId": "track-3", "mediaId": "media-1", "startTime": 0.0, "clipId": "clip-ok"}),
                ),
                // Locked-track trim rejects like move/remove;
                // an unlocked trim applies.
                action(
                    "clip/trim",
                    "act-rej4",
                    json!({"clipId": "clip-2", "inPoint": 0.0, "outPoint": 9.0}),
                ),
                action(
                    "clip/trim",
                    "act-rej5",
                    json!({"clipId": "clip-1", "inPoint": 0.0, "outPoint": 7.0}),
                ),
            ],
            touches: vec![],
            locks: vec![],
        };
        assert_eq!(advance_baseline(&mut baseline, &[op]), 2);
        let clip1 = &track_clips(&baseline, "track-1")[0];
        assert_eq!(clip1.id, "clip-1");
        assert_eq!(clip1.start_time, 0.0, "rejected move did not mutate");
        assert_eq!(clip1.track_id, "track-1");
        assert!(clip_exists(&baseline, "clip-2"), "locked remove rejected");
        assert!(clip_exists(&baseline, "clip-ok"), "valid add applied");
        assert_eq!(
            track_clips(&baseline, "track-2")[0].duration, 2.0,
            "locked trim rejected without mutating",
        );
        assert_eq!(
            track_clips(&baseline, "track-1")[0].duration, 7.0,
            "unlocked trim applied (out - in derived)",
        );
    }

    // ---- T3059 foreign-op-with-pending rebase (pure) ----

    fn pending_wire_op(op_id: &str, base_seq: u64, actions: Vec<WireAction>) -> WireOp {
        WireOp {
            op_id: op_id.to_string(),
            base_seq,
            actions,
            touches: Vec::new(),
            locks: Vec::new(),
        }
    }

    fn rebase_sequenced(
        op_id: &str,
        seq: u64,
        client_id: &str,
        actions: Vec<WireAction>,
    ) -> SequencedOp {
        serde_json::from_value(json!({
            "opId": op_id,
            "baseSeq": seq.saturating_sub(1),
            "actions": serde_json::to_value(&actions).expect("actions serialize"),
            "touches": [],
            "locks": [],
            "seq": seq,
            "clientId": client_id,
            "userId": "u-test",
            "at": 1_700_000_000_000_i64,
        }))
        .expect("op parses")
    }

    fn clip_in<'a>(project: &'a model::Project, clip_id: &str) -> Option<(&'a str, &'a model::Clip)> {
        let (track_idx, clip_idx) = find_clip_location(project, clip_id)?;
        let track = &project.timeline.tracks[track_idx];
        Some((track.id.as_str(), &track.clips[clip_idx]))
    }

    #[test]
    fn rebase_foreign_move_pending_trim_same_clip_both_survive() {
        // Foreign move + pending trim on clip-1: the move lands on
        // the confirmed base, the trim replays onto it in the
        // rebuilt live doc -- both survive, each in its own layer.
        let baseline = fixture_project();
        let pending = vec![pending_wire_op(
            "c-me:1:a",
            5,
            vec![action(
                "clip/trim",
                "act-p1",
                json!({"clipId": "clip-1", "inPoint": 0.0, "outPoint": 2.0}),
            )],
        )];
        let foreign = rebase_sequenced(
            "c-web:6:x",
            6,
            "c-web",
            vec![action(
                "clip/move",
                "act-f1",
                json!({"clipId": "clip-1", "startTime": 20.0, "trackId": "track-3"}),
            )],
        );
        let out = apply_sequenced_op_with_pending(&baseline, Some(5), &pending, &foreign, false);
        assert_eq!(out.decision, SeqDecision::Apply);
        assert_eq!(out.confirmed_seq, Some(6));
        assert_eq!(out.applied_actions, 1);
        assert_eq!(out.replayed_pending_actions, 1);
        assert!(out.inapplicable.is_empty());
        assert_eq!(
            out.remaining_pending, pending,
            "pending kept verbatim for the server verdict (same opId/baseSeq)"
        );
        // Base: foreign move only (still untrimmed).
        let (track_id, clip) = clip_in(&out.baseline, "clip-1").expect("base clip-1");
        assert_eq!(track_id, "track-3");
        assert_eq!(clip.start_time, 20.0);
        assert_eq!(clip.duration, 4.0, "base does not carry the pending trim");
        // Live: move AND trim.
        let live = out.live.expect("foreign Apply rebuilds live");
        let (track_id, clip) = clip_in(&live, "clip-1").expect("live clip-1");
        assert_eq!(track_id, "track-3");
        assert_eq!(clip.start_time, 20.0, "foreign move survived");
        assert_eq!(clip.duration, 2.0, "pending trim survived the rebase");
        assert_eq!((clip.in_point, clip.out_point), (0.0, 2.0));
    }

    #[test]
    fn rebase_foreign_remove_pending_trim_dropped_from_live_named_stays_pending() {
        // Foreign remove + pending trim on clip-1: the trim can no
        // longer apply, so it is dropped from the rebuilt live view
        // and named -- but the op STAYS pending (web rebuild never
        // splices; the server's conflict reject is the splice).
        let baseline = fixture_project();
        let trim = action(
            "clip/trim",
            "act-p1",
            json!({"clipId": "clip-1", "inPoint": 0.0, "outPoint": 2.0}),
        );
        let pending = vec![pending_wire_op("c-me:1:a", 5, vec![trim.clone()])];
        let foreign = rebase_sequenced(
            "c-web:6:x",
            6,
            "c-web",
            vec![action(
                "clip/remove",
                "act-f1",
                json!({"clipId": "clip-1"}),
            )],
        );
        let out = apply_sequenced_op_with_pending(&baseline, Some(5), &pending, &foreign, false);
        assert_eq!(out.decision, SeqDecision::Apply);
        assert_eq!(out.applied_actions, 1);
        assert_eq!(out.replayed_pending_actions, 0);
        assert!(clip_in(&out.baseline, "clip-1").is_none(), "foreign remove in base");
        let live = out.live.expect("foreign Apply rebuilds live");
        assert!(clip_in(&live, "clip-1").is_none(), "removed clip stays removed");
        assert_eq!(
            out.inapplicable,
            vec![InapplicableActions {
                op_id: "c-me:1:a".to_string(),
                actions: vec![trim],
            }],
            "the dropped pending action is named by op id",
        );
        assert_eq!(
            out.remaining_pending, pending,
            "inapplicable != spliced: server reject (OpRejected) splices, the rebase does not",
        );
    }

    #[test]
    fn rebase_foreign_edit_different_clip_pending_untouched() {
        // Foreign trim on clip-9, pending trim on clip-1: disjoint
        // clips -- both land, pending replays untouched.
        let mut baseline = fixture_project();
        baseline.timeline.tracks[2]
            .clips
            .push(typed_clip("clip-9", "media-1", "track-3", 0.0, 1.0, 0.0, 1.0));
        let pending = vec![pending_wire_op(
            "c-me:1:a",
            5,
            vec![action(
                "clip/trim",
                "act-p1",
                json!({"clipId": "clip-1", "inPoint": 0.0, "outPoint": 2.0}),
            )],
        )];
        let foreign = rebase_sequenced(
            "c-web:6:x",
            6,
            "c-web",
            vec![action(
                "clip/trim",
                "act-f1",
                json!({"clipId": "clip-9", "inPoint": 0.0, "outPoint": 3.0}),
            )],
        );
        let out = apply_sequenced_op_with_pending(&baseline, Some(5), &pending, &foreign, false);
        assert_eq!(out.decision, SeqDecision::Apply);
        assert!(out.inapplicable.is_empty());
        assert_eq!(out.remaining_pending, pending);
        let live = out.live.expect("foreign Apply rebuilds live");
        assert_eq!(
            clip_in(&live, "clip-1").expect("live clip-1").1.duration,
            2.0,
            "pending trim replayed",
        );
        assert_eq!(
            clip_in(&live, "clip-9").expect("live clip-9").1.duration,
            3.0,
            "foreign trim applied",
        );
        assert_eq!(
            clip_in(&out.baseline, "clip-9").expect("base clip-9").1.duration,
            3.0,
        );
        assert_eq!(
            clip_in(&out.baseline, "clip-1").expect("base clip-1").1.duration,
            4.0,
            "base never carries pending",
        );
    }

    #[test]
    fn rebase_foreign_trim_gate_reads_new_baseline_not_pending_live() {
        // The divergence slice-1 live-apply got wrong: pending
        // trim in-only (in=3) + foreign trim out-only (out=2).
        // On the pending-carrying live doc the foreign trim reads
        // out<=in against the PENDING in-point and silently fails
        // live while landing on the base. Rebasing applies the
        // foreign trim to the base (in falls back to base in=0),
        // then the pending trim rejects against the new base
        // (in=3 > out=2) and is named inapplicable.
        let baseline = fixture_project();
        let pending = vec![pending_wire_op(
            "c-me:1:a",
            5,
            vec![action(
                "clip/trim",
                "act-p1",
                json!({"clipId": "clip-1", "inPoint": 3.0}),
            )],
        )];
        let foreign = rebase_sequenced(
            "c-web:6:x",
            6,
            "c-web",
            vec![action(
                "clip/trim",
                "act-f1",
                json!({"clipId": "clip-1", "outPoint": 2.0}),
            )],
        );
        let out = apply_sequenced_op_with_pending(&baseline, Some(5), &pending, &foreign, false);
        assert_eq!(out.decision, SeqDecision::Apply);
        assert_eq!(out.applied_actions, 1, "foreign trim lands on the base");
        assert_eq!(out.replayed_pending_actions, 0, "pending trim now rejects");
        let (_, base_clip) = clip_in(&out.baseline, "clip-1").expect("base clip-1");
        assert_eq!(
            (base_clip.in_point, base_clip.out_point, base_clip.duration),
            (0.0, 2.0, 2.0),
        );
        let live = out.live.expect("foreign Apply rebuilds live");
        let (_, live_clip) = clip_in(&live, "clip-1").expect("live clip-1");
        assert_eq!(
            (live_clip.in_point, live_clip.out_point, live_clip.duration),
            (0.0, 2.0, 2.0),
            "live converges to base+replay, not the stale pending window",
        );
        assert_eq!(out.inapplicable.len(), 1);
        assert_eq!(out.inapplicable[0].op_id, "c-me:1:a");
        assert_eq!(out.remaining_pending, pending);
    }

    #[test]
    fn rebase_own_echo_advances_base_splices_and_never_double_applies() {
        // Own echo (C1): base advances by the acked op, its pending
        // entry splices, later pending stays verbatim, and live is
        // None -- the caller's optimistic live doc already carries
        // the edit, so re-applying the echo would double-apply.
        let baseline = fixture_project();
        let add = action(
            "clip/add",
            "act-p1",
            json!({"trackId": "track-3", "mediaId": "media-1", "startTime": 1.0, "duration": 2.0, "clipId": "clip-new"}),
        );
        let first = pending_wire_op("c-me:1:a", 5, vec![add.clone()]);
        let second = pending_wire_op(
            "c-me:2:b",
            5,
            vec![action(
                "clip/trim",
                "act-p2",
                json!({"clipId": "clip-1", "inPoint": 0.0, "outPoint": 2.0}),
            )],
        );
        let pending = vec![first, second.clone()];
        let echo = rebase_sequenced("c-me:1:a", 6, "c-me", vec![add]);
        let out = apply_sequenced_op_with_pending(&baseline, Some(5), &pending, &echo, true);
        assert_eq!(out.decision, SeqDecision::Apply);
        assert_eq!(out.confirmed_seq, Some(6));
        assert_eq!(out.applied_actions, 1);
        assert_eq!(track_clips(&out.baseline, "track-3").len(), 1, "acked add in base once");
        assert_eq!(out.remaining_pending, vec![second], "only the acked entry splices");
        assert_eq!(
            clip_in(&out.baseline, "clip-1").expect("base clip-1").1.duration,
            4.0,
            "still-pending trim is not in the base",
        );
        assert!(out.live.is_none(), "own echo never rebuilds/re-applies live");
        assert!(out.inapplicable.is_empty());

        // Duplicate echo (seq already confirmed): base untouched,
        // no second application, pending already spliced.
        let dup = apply_sequenced_op_with_pending(
            &out.baseline,
            out.confirmed_seq,
            &out.remaining_pending,
            &echo,
            true,
        );
        assert_eq!(dup.decision, SeqDecision::Duplicate);
        assert_eq!(dup.baseline, out.baseline, "duplicate echo must not re-apply");
        assert_eq!(track_clips(&dup.baseline, "track-3").len(), 1);
        assert!(dup.live.is_none());
        assert_eq!(dup.remaining_pending, out.remaining_pending);
        assert_eq!(dup.applied_actions, 0);
    }

    #[test]
    fn rebase_gap_and_no_base_change_nothing() {
        // Contiguity gates before any state moves: a gap or a
        // missing base leaves baseline, seq and pending verbatim
        // (the caller flags resync; nothing applies out of order).
        let baseline = fixture_project();
        let pending = vec![pending_wire_op(
            "c-me:1:a",
            5,
            vec![action(
                "clip/trim",
                "act-p1",
                json!({"clipId": "clip-1", "inPoint": 0.0, "outPoint": 2.0}),
            )],
        )];
        let foreign = rebase_sequenced(
            "c-web:9:x",
            9,
            "c-web",
            vec![action("clip/remove", "act-f1", json!({"clipId": "clip-1"}))],
        );
        let gapped =
            apply_sequenced_op_with_pending(&baseline, Some(5), &pending, &foreign, false);
        assert_eq!(gapped.decision, SeqDecision::Gap);
        assert_eq!(gapped.baseline, baseline);
        assert_eq!(gapped.confirmed_seq, Some(5));
        assert_eq!(gapped.remaining_pending, pending.clone());
        assert!(gapped.live.is_none());
        assert_eq!(gapped.applied_actions, 0);

        let nobase =
            apply_sequenced_op_with_pending(&baseline, None, &pending, &foreign, false);
        assert_eq!(nobase.decision, SeqDecision::NoBase);
        assert_eq!(nobase.baseline, baseline);
        assert_eq!(nobase.confirmed_seq, None);
        assert_eq!(nobase.remaining_pending, pending);
        assert!(nobase.live.is_none());
    }
}
