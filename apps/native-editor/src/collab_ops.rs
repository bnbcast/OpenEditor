//! Inbound collab op application at the typed-model level (slice 1,
//! `ci-logs/collab-ops-wire-spec.md` §3.2/§4): wire types mirroring
//! `packages/collab/src/protocol.ts`, a pure applier for
//! `clip/add|remove|move` replicating the web executor/validator
//! semantics (`action-executor.ts` clip cases, `action-validator.ts`
//! clip gates), snapshot decoding, and sequence-contiguity helpers.
//!
//! Everything here is pure over [`model::Project`]: no mirror/UI
//! state is touched (the app rebuilds mirrors after applying, per
//! spec §3.2 step 3). Action types outside the slice return `false`
//! (inapplicable no-op; the room sequence still advances — spec
//! §3.1 "per-action failure on the sequenced path is silent").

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

/// Apply one wire action to the model (spec §3.2 signature).
/// Only `clip/add|remove|move` apply in slice 1; every other type
/// is an inapplicable no-op (`false`).
pub fn apply_wire_action(project: &mut model::Project, action: &WireAction) -> bool {
    match action.action_type.as_str() {
        "clip/add" => apply_clip_add(project, action),
        "clip/remove" => apply_clip_remove(project, action),
        "clip/move" => apply_clip_move(project, action),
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
    fn unknown_action_type_is_false() {
        let mut project = fixture_project();
        let before = project.clone();
        for ty in ["clip/trim", "track/add", "project/rename", "nonsense", ""] {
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
            vec![action("clip/trim", "act-s1", json!({"clipId": "clip-1"}))],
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
}
