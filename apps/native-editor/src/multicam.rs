//! Premiere-style multicam pure ops on clip metadata values + plain
//! data structs defined here (seam spec `ci-logs/multicam-seam.md`
//! §3.1/§3.2, T2414; web model `packages/core/src/multicam/source.ts` +
//! `fixed-audio.ts`).
//!
//! A multicam clip is an *ordinary* clip of one angle's media tagged
//! `metadata.multicam = {sourceId, angleId}` (`source.ts:11-19`). The
//! whole sync model is one number per angle: `offset` = shared-timeline
//! time at which that media's time 0 plays, so a sound at media time
//! `m` is at shared time `m + offset` on every angle
//! (`source.ts:7-9, 80-89`).
//!
//! Scope (spec §3.2 steps 1-4 + step-5 creation, adapted — see Deviations):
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
//! - §3.2.5 creation (T2464): [`create_multicam_source`]
//!   (`source.ts:227-270`), [`set_multicam_angle_offsets`]
//!   (`:273-280`), and the clip-values core of [`insert_multicam_clip`]
//!   (`:304-367` minus track placement / fixed-audio rebuild).
//! - Live-cut recording (T2481): [`record_multicam_cuts`]
//!   (`source.ts:450-491`) — the clip-cutting core (own linear splits
//!   plus per-interval angle switches); the fixed-audio rebuild web
//!   runs at the end (`:486-489`) is a separate caller step (below).
//! - Audio mode (T2484): [`set_multicam_audio_mode`]
//!   (`source.ts:540-547`) and its pure clip core
//!   [`rebuild_multicam_audio`] (`:512-538`), with the linear
//!   fixed-audio helpers [`fixed_audio_runs`] /
//!   [`fixed_audio_clip_from_run`] / [`fixed_audio_clip_id`]
//!   (`fixed-audio.ts:162,197-280`).
//! - Executor post-action reconcile (T2495):
//!   [`reconcile_multicam_audio`] (`fixed-audio.ts:289-341`) —
//!   re-derives every fixed source from the picture clips as they
//!   are now, reusing prior derived clips by sorted index so their
//!   ids/volume/metadata survive edits (web also keeps effects
//!   there; see Deviations).
//! - Audio analysis (T2515): [`find_audio_offset`] /
//!   [`find_audio_offset_with_options`] (GCC-PHAT over decimated
//!   signals, `packages/core/src/multicam/audio-sync.ts:57-142`)
//!   and [`analyze_multicam_drift`] (per-block normalised
//!   cross-correlation fitted to a linear clock model,
//!   `packages/core/src/multicam/drift.ts:61-231`, the pure core
//!   behind `apps/web/src/workers/multicam-analysis-worker.ts`).
//!   These are the producers of the `audio_offset` values
//!   [`compute_angle_offsets`]' Audio branch consumes; nothing
//!   here decodes media (see below).
//! - Drift persistence (T2524): [`apply_drift_analysis`] stores an
//!   [`analyze_multicam_drift`] result on the target
//!   [`MulticamAngle`], and the drift-aware
//!   [`multicam_offset_at_angle`] / [`multicam_offset_at_source`] /
//!   [`media_time_at_angle`] / [`shared_time_at_angle`] /
//!   [`shared_time_at_timeline_with_angle`] mappings consume it.
//! - Drift-aware switch/insert (T2531): [`switch_clip_to_angle`]
//!   (via [`switch_angle_media_drift_aware`]), the target-angle
//!   half of [`switch_angle_media`], [`multicam_common_range`] and
//!   [`insert_multicam_clip`] re-express shared endpoints through
//!   those mappings; see the drift-storage deviations below.
//! - Drift display (T2880): [`format_drift_summary`] /
//!   [`worst_drift_angle`] / [`drift_table_rows`] format the stored
//!   drift for dialogs (ms, ms per second). No drift display existed
//!   before: storage and mappings only (T2524/T2531).
//!
//! Explicitly NOT here (spec §3.2 step 5 "Later" / §5 deferred):
//! the record/insert-time rebuild invocations
//! web makes internally (`source.ts:365,486-489`) — those stay an
//! app-side follow-up: the caller runs [`rebuild_multicam_audio`]
//! after [`record_multicam_cuts`] / [`insert_multicam_clip`] for a
//! fixed source, so [`record_multicam_cuts`] still returns a fixed
//! source's derived audio clips unchanged (`:486-489`); the
//! grid monitor; and retime-correct (speed/reverse/ramp) behaviour —
//! [`multicam_clip_at_time`] is the linear 1x path only, matching
//! the spec's minimal first slice (§5.2), and the ramp/freeze
//! refusal plus constant-speed/reverse recording in
//! [`record_multicam_cuts`] have no native trigger (see Deviations). There is no web
//! insert-angle-into-an-existing-source op to port: angles are fixed
//! at creation (2..9) and afterwards only offsets can be replaced
//! ([`set_multicam_angle_offsets`]). This module has
//! no `model.rs` dependency on purpose: the typed
//! `Project.multicam_sources` field lands separately (spec §3.1) and
//! the app commit path (flush mirror -> apply -> reseed) is future
//! integration work (§3.2 "Commit path"). Audio *decode* is also
//! app-side (T2515): the analysis fns take caller-supplied mono
//! `f32` samples — e.g. an ffmpeg decode to mono `f32le` in the
//! export/preview paths (`waveform.rs:decode_args` is the existing
//! mono-8kHz precedent) — and no sample extraction is faked here.
//! The worker message loop (`multicam-analysis-worker.ts:17-32`)
//! and the chunk-streaming variant (`findAudioOffsetStreaming`,
//! `audio-sync-stream.ts:185-230`, async `AudioChunkSource` IO with
//! an envelope coarse pass) are likewise not ported; the in-memory
//! estimator they refine/wrap is.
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
//! - Creation deviations (forced by the plain-data shape): web mints
//!   `angle_<uuid>` / `mcsrc_<uuid>` ids and `Date.now()`, reads
//!   `project.mediaLibrary.items`, and appends to
//!   `project.multicamSources` (`source.ts:233,241,261,267,269`);
//!   here the caller supplies the source/angle ids and `created_at`
//!   (no uuid/clock dep in this module), a [`PlainMedia`] slice
//!   stands in for the media library, existing sources are read only
//!   for the default `Multicam N` name (their count), and the new
//!   source is returned for the caller to append.
//! - [`insert_multicam_clip`] deviations: web resolves/creates the
//!   target track (`resolveTimelinePlacement` stack-above,
//!   `source.ts:319-344`) and, for fixed-audio sources, rebuilds the
//!   derived audio (`:365`) — both timeline/audio-layer work. The
//!   caller supplies the resolved target track; a locked one yields
//!   web's placement translation `"Unlock the target track first."`
//!   (`:336`), and the caller runs [`rebuild_multicam_audio`] after
//!   insertion for a fixed source (app-side follow-up, T2484). The
//!   returned clip carries `PlainClip` fields only (no
//!   transform/effects web stamps on the inserted clip; `volume`
//!   is web's `1`, `track_kind`/`track_name` come from the caller's
//!   resolved target track).
//! - [`record_multicam_cuts`] deviations: web is `Project -> Project`,
//!   splitting via `splitAt`/`prepareClipSplit`
//!   (`premiere-edits.ts:100-124`, `clip-fragments.ts:247-408`),
//!   switching via `switchMulticamAngle`, then rebuilding fixed
//!   audio (`source.ts:486-489`); here that final rebuild is a
//!   separate caller step ([`rebuild_multicam_audio`], T2484: the
//!   app-side follow-up owns invoking it after a recorded pass), so
//!   the op takes the clip slice +
//!   sources + cuts/end/source filter + frame rate and returns a new
//!   clip vec (the input is untouched on error too, as web discards
//!   its work project), performing linear splits itself and reusing
//!   [`switch_clip_to_angle`] per interval. Split pieces keep the
//!   left piece's id and mint right-piece ids from the caller's
//!   `id_gen` in boundary-then-slice order (web derives
//!   `split-<hash>-...` ids from its op uuid,
//!   `clip-fragments.ts:267`); pieces are stamped
//!   `splitSourceClipId` in object metadata like web
//!   (`clip-fragments.ts:209-212`), but keyframe/fade/automation/
//!   transition/mask/particle fragmentation and overlay
//!   (text/shape/...) splits on the same tracks have no `PlainClip`
//!   fields and are dropped. Co-track non-multicam clips split too,
//!   exactly as web `splitAt` splits every clip on the refs' tracks.
//!   The speed-ramp/freeze refusal (`isMulticamNonlinear`,
//!   `fixed-audio.ts:63-65`; web `source.ts:461-462`) cannot trigger:
//!   `PlainClip` carries no `speedKeyframes`/`freezeFrames` (nor
//!   `speed`/`reversed`/`pitchCorrection`), so native recording is
//!   the linear 1x subset — web's ramp/freeze refusal and its
//!   constant-speed/reverse recording (`retime.test.ts:130-163,186`)
//!   have no native equivalent until those fields exist. On an error
//!   path `id_gen` may already have minted the split ids consumed
//!   before the failure (splits precede the per-interval switches,
//!   as in web).
//! - Audio-mode deviations (T2484, forced by the plain-data shape):
//!   web's `Project -> Project` ops become in-place
//!   `&mut Vec<PlainClip>` + `&mut Vec<MulticamSource>` here, so
//!   [`set_multicam_audio_mode`] takes both vecs (web's locked-track
//!   refusal and the rebuild both walk clips, `source.ts:544`) plus
//!   the caller-minted fallback audio-track id web generates as
//!   `track_<uuid>` (`:525`; no uuid dep here, as in creation). The
//!   flat clip vec has no separate track list, so a `"Multicam
//!   Audio"` audio track is visible only through its clips:
//!   [`rebuild_multicam_audio`] captures the first
//!   `track_kind == "audio" && track_name == "Multicam Audio"`
//!   clip's track (before dropping stale derived clips, which is
//!   what keeps a second rebuild on the same track), and an empty
//!   such track is reachable only via the caller's
//!   `audio_track_id`. Derived clips are fresh values (web rebuild
//!   passes no `prior`, `source.ts:526`): deterministic
//!   `mcaudio_<source>_<index>` ids, `volume` 1, no
//!   effects/transform/keyframes (no `PlainClip` fields), and the
//!   linear 1x subset of `fixedAudioRuns` — retime merging,
//!   reversed playback and the nonlinear clamp-drop
//!   (`fixed-audio.ts:197-249`) have no native trigger until
//!   speed/reverse/ramp fields exist, so [`FixedAudioRun`] carries
//!   no `retime` and clamping always clamps. [`PlainClip`] gains
//!   `volume` + `track_kind`/`track_name` for this op (T2484);
//!   callers that only snapshot a clip for switching must still
//!   fill them (the app's switch snapshot is the one construction
//!   outside this module).
//! - Reconcile deviations (T2495, forced by the plain-data shape):
//!   web filters to Fixed sources only (`fixed-audio.ts:290,295-296`),
//!   so a Follow source is skipped entirely by
//!   [`reconcile_multicam_audio`] — stripping derived clips and
//!   restoring picture `volume` 1 on a mode switch is
//!   [`rebuild_multicam_audio`]'s job via [`set_multicam_audio_mode`]
//!   (T2484), not reconcile's; a fixed angle id that does not
//!   resolve likewise skips the source untouched. The
//!   `source_filter` parameter is the native addition (web
//!   reconciles every fixed source); `None` processes them in
//!   slice order, sequentially against the evolving clip vec as
//!   web's loop does (`:293-339`). Prior matching is web's
//!   sorted-index pairing (`existing[i]` becomes run `i`,
//!   `:325`), NOT run-start identity: a prior keeps its id, its
//!   `volume` and its whole `metadata` value, while `mediaId`,
//!   `trackId`, start/duration/in/out are overwritten from the run
//!   (`fixedAudioClipFromRun`, `:261-279`). Web additionally keeps
//!   effects/audioEffects/transform/keyframes from the prior —
//!   [`PlainClip`] has no such fields, so preservation is limited
//!   to the fields present (id/volume/metadata). Web mints a
//!   random `track_<uuid>` when no `"Multicam Audio"` track exists
//!   (`:15,324`); with no uuid dep and no caller track-id argument
//!   in this signature the fallback is the deterministic
//!   `track_multicam_audio_<sourceId>` on the next track index
//!   (an existing derived clip's track, else a clip on a named
//!   `"Multicam Audio"` audio track, wins first, `:323-324`). There
//!   is no locked-track check in web's reconcile or its executor
//!   wrapper (`action-executor.ts:561-566`): locked picture and
//!   derived clips are silenced/replaced/removed exactly like
//!   unlocked ones (the locked refusal lives only in
//!   [`set_multicam_audio_mode`], `source.ts:544-545`). On the flat
//!   vec, changed runs' clips are appended at the end in run
//!   order (as in [`rebuild_multicam_audio`]) rather than
//!   inserted and sorted inside a track's clip list (`:332-335`);
//!   unchanged runs leave prior derived clips untouched in place.
//!   The unchanged comparison also drops web's retime-key check
//!   (`:313`): native runs/clips carry no retime (T2484 subset).
//! - Analysis deviations (T2515): the radix-2 FFT is web's
//!   (`packages/core/src/audio/fft.ts:37-113`) in `f64` instead of
//!   its `f32` tables, so peaks/confidences match web to rounding
//!   rather than bit-for-bit; complexity is web's (no direct-
//!   correlation fallback was needed). The task-prescribed
//!   [`find_audio_offset`] wrapper assumes one shared sample rate
//!   (web `findAudioOffset` takes two rates — see
//!   [`find_audio_offset_with_options`]) and encodes web's refusal
//!   as `None` exactly when the detailed confidence is 0 (too
//!   short, silent, or non-finite: web returns
//!   `{offsetSeconds: 0, confidence: 0}` / a zero-confidence peak
//!   and its callers branch on `confidence > 0`,
//!   `multicam-workflow.ts:214`; stricter web gates —
//!   `sync-clips.ts` `MIN_SYNC_CONFIDENCE = 0.5`, the legacy
//!   workflow's `< 0.2` refusal at `multicam-workflow.ts:247` —
//!   stay the caller's). The two estimators' signs are NOT
//!   unified, bug-for-bug with web: GCC-PHAT returns `a - b`
//!   (reference media time minus target media time of one sound;
//!   the [`MulticamAngle::offset`] / [`AngleSyncInput::audio_offset`]
//!   convention, `audio-sync.ts:11-14`), while the drift block
//!   lag returns `b - a` (`drift.ts:119-122`; its intercept is
//!   consumed directly by the legacy `MultiCamGroup` workflow,
//!   `multicam-workflow.ts:211-215`, whose `multicamSourceTime`
//!   convention is `source_time - timeline_time`), so feeding a
//!   drift intercept into `audio_offset` requires negation.
//!   Non-positive/non-finite rates or windows, which JS turns
//!   into NaN/Infinity-length loops, yield empty/zero/`None`
//!   here instead.
//! - Drift-storage deviations (T2524): web's Premiere
//!   `MulticamSource`/`MulticamAngle` (`source.ts:80-104`) carry no
//!   drift at all; the only persisted web drift slope is legacy
//!   `CameraAngle.driftSecondsPerSecond` (`multicam-engine.ts:12-21`),
//!   per angle, set from a per-angle
//!   `Record<angleId, MulticamDriftModel>` (`MultiCameraPanel.tsx:1044-1046`;
//!   ORMA artifacts likewise carry a per-angle record, `orma.ts:30`),
//!   with its intercept folded into legacy `angle.offset`
//!   (`multicam-workflow.ts:255`). Native therefore stores drift per
//!   angle on [`MulticamAngle`] (wire `driftInterceptSeconds` /
//!   `driftSecondsPerSecond`, both omitted when zero), negated into
//!   the Premiere offset convention — but [`apply_drift_analysis`]
//!   does not fold the intercept into [`MulticamAngle::offset`] as
//!   the legacy workflow does, so the stored drift is a correction
//!   layered on `offset`: applying an analysis whose intercept was
//!   already folded into `offset` would double-count it. The slope
//!   is evaluated at shared time (web `multicamOffsetAt`'s
//!   `timelineTime`, `drift.ts:173-178`).
//! - Drift-aware switch/insert (T2531): web's Premiere angles carry
//!   no drift (`source.ts:80-89`), so web `retarget`
//!   (`:373-389`) preserves both the timeline duration (the clip
//!   spreads unchanged apart from media/in/out) and the media span
//!   `outPoint - inPoint` (`:376,386`), and web
//!   `insertMulticamClip` derives its range from the constant-offset
//!   `multicamCommonRange` (`:135-140`, used at `:307-315`) with
//!   `inPoint = a - angle.offset`, `outPoint = inPoint + duration`
//!   (`:345,353`) — it uses no `fixed-audio.ts` range helper
//!   (`sharedTimeAt` there, `:123-130`, is a clip-at-time mapping).
//!   Natively, with both angles drift-free the same numbers fall
//!   out of the constant-offset fast paths below byte-for-byte.
//!   With stored drift a span has two endpoints on two clocks:
//!   [`switch_clip_to_angle`] keeps the timeline duration untouched
//!   (mirror web's spread) but recomputes both media endpoints
//!   (`shared_time_at_angle` of the current angle's in/out, then
//!   `media_time_at_angle` of the target), so the media span
//!   rescales by `(1 - slope_B) / (1 - slope_A)` relative to the
//!   source angle's media span — the endpoint mapping above, not
//!   web's media-span preservation, is what keeps both shared
//!   moments in sync on a sloped clock. [`insert_multicam_clip`]
//!   likewise keeps web's frame-floored shared duration as the
//!   timeline duration, takes the drift-aware common range, and
//!   maps the chosen angle's in/out from the shared endpoints.
//!   Left constant-offset, deliberately: the raw-offset primitives
//!   [`switch_in_point`] / [`retarget_timespan`] (they take offsets,
//!   not angles), [`fixed_audio_runs`] (the fixed-audio rebuild
//!   site, T2484/T2495 — a separate op), and
//!   `split_plain_clip_at` (within-angle 1x timeline->media advance,
//!   the same media term [`shared_time_at_timeline_with_angle`]
//!   uses; cross-angle correction happens at the switch).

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

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

/// `MulticamAngle` (`source.ts:80-89`, spec §3.1), plus the native
/// drift extension below: web's Premiere angle carries no drift
/// (see module deviations, T2524), but its legacy counterpart
/// `CameraAngle` persists `driftSecondsPerSecond` per angle
/// (`multicam-engine.ts:20`), so the slope keeps that wire name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MulticamAngle {
    pub id: String,
    pub name: String,
    pub media_id: String,
    /// Shared-timeline time at which this media's time 0 plays (seconds).
    pub offset: f64,
    /// Drift intercept in the offset convention (`a - b`): the
    /// negated [`MulticamDriftModel::intercept_seconds`] stored by
    /// [`apply_drift_analysis`]. Layered on `offset` by
    /// [`multicam_offset_at_angle`]; omitted from JSON when zero so
    /// pre-drift fixtures stay byte-stable.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub drift_intercept_seconds: f64,
    /// Drift slope in the offset convention: additional offset
    /// seconds per shared second, the negated
    /// [`MulticamDriftModel::seconds_per_second`] (×10^6 is the
    /// negated `parts_per_million`). Wire-checked against web
    /// legacy `CameraAngle.driftSecondsPerSecond`; omitted when
    /// zero.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub drift_seconds_per_second: f64,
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
/// `duration`, `metadata`, `volume`) plus track position/lock,
/// kind and name for topmost-track-wins, locked refusal and the
/// `"Multicam Audio"` track lookup (T2484). The app maps this
/// to/from the typed `model::Clip` at integration time
/// (spec §2.4/§3.2).
#[derive(Debug, Clone, PartialEq)]
pub struct PlainClip {
    pub id: String,
    pub track_id: String,
    /// Index in the track list; lower = earlier track (web
    /// `multicamClipAtTime` sorts ascending and takes the first,
    /// `source.ts:128-131`).
    pub track_index: usize,
    pub track_locked: bool,
    /// Web `Track.type` spelling (`"video" | "audio" | ...`); the
    /// fixed-audio rebuild finds its track by `type === "audio"`
    /// (`source.ts:525`).
    pub track_kind: String,
    /// Web `Track.name`; the rebuild looks up `"Multicam Audio"`
    /// (`source.ts:525`).
    pub track_name: String,
    pub media_id: String,
    pub start_time: f64,
    pub duration: f64,
    pub in_point: f64,
    pub out_point: f64,
    /// Web clip `volume`: fixed mode silences the picture clips to
    /// 0 and follow restores 1 (`source.ts:522-523`).
    pub volume: f64,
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
/// in/out points. With stored drift on either angle the moved
/// endpoints come from the drift-aware mapping (T2531) and the
/// media span rescales; see [`switch_angle_media_drift_aware`].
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

/// Effective offset of `angle` at `shared_time`: the constant
/// `offset` plus the stored drift correction
/// (`drift_intercept + drift_slope * shared_time`, T2524),
/// mirroring web `multicamOffsetAt(model, timelineTime)`
/// (`drift.ts:173-178`) composed onto the Premiere angle offset.
/// With no stored drift both fields are zero and this falls back
/// to the constant `angle.offset` exactly.
pub fn multicam_offset_at_angle(angle: &MulticamAngle, shared_time: f64) -> f64 {
    angle.offset
        + angle.drift_intercept_seconds
        + angle.drift_seconds_per_second * shared_time
}

/// [`multicam_offset_at_angle`] by angle id within `source`
/// (web's drift model is per reference-vs-one-angle pair, so the
/// angle must be named; `None` when the source has no such angle).
pub fn multicam_offset_at_source(
    source: &MulticamSource,
    angle_id: &str,
    shared_time: f64,
) -> Option<f64> {
    let angle = source.angles.iter().find(|angle| angle.id == angle_id)?;
    Some(multicam_offset_at_angle(angle, shared_time))
}

/// Media time at a shared time under the angle's stored drift:
/// `shared_time - multicam_offset_at_angle(angle, shared_time)`.
/// The drift-aware counterpart of [`media_time_at`].
pub fn media_time_at_angle(angle: &MulticamAngle, shared_time: f64) -> f64 {
    shared_time - multicam_offset_at_angle(angle, shared_time)
}

/// Shared time of a media time under the angle's stored drift:
/// solves `shared = media + offset(shared)` for the linear model,
/// `shared = (media + offset + drift_intercept) /
/// (1 - drift_slope)`. The drift-aware counterpart of
/// [`shared_time_at`]; a slope of exactly 1 (a degenerate 2x clock
/// in lag terms) falls back to the un-scaled sum rather than
/// dividing by zero.
pub fn shared_time_at_angle(angle: &MulticamAngle, media_time: f64) -> f64 {
    let base = media_time + angle.offset + angle.drift_intercept_seconds;
    let denominator = 1.0 - angle.drift_seconds_per_second;
    if denominator == 0.0 {
        base
    } else {
        base / denominator
    }
}

/// Shared time shown by a linear (1x, forward) clip at timeline
/// `time` through `angle`'s drift-aware mapping: the clip's media
/// time at `time` (`in_point + (time - clip_start_time)`) mapped
/// by [`shared_time_at_angle`]. The drift-aware counterpart of
/// [`shared_time_at_timeline`]; identical to it when the angle
/// carries no drift.
pub fn shared_time_at_timeline_with_angle(
    angle: &MulticamAngle,
    in_point: f64,
    clip_start_time: f64,
    time: f64,
) -> f64 {
    shared_time_at_angle(angle, in_point + (time - clip_start_time))
}

/// Whether `angle` carries any stored drift (T2531 fast-path gate):
/// both fields exactly zero is the pre-T2524 shape, for which every
/// drift-aware mapping below reduces to the constant-offset one.
fn angle_has_drift(angle: &MulticamAngle) -> bool {
    angle.drift_intercept_seconds != 0.0 || angle.drift_seconds_per_second != 0.0
}

/// New in-point after switching angle: `in_point + from_offset -
/// to_offset` (`source.ts:377`). Equivalently, keep the shared time
/// `in_point + from_offset` invariant and re-express it in the
/// target angle's media time. Raw-offset primitive (T2531): it
/// takes offsets, not angles, so it cannot see stored drift and
/// stays constant-offset; drift-aware callers use
/// [`switch_angle_media_drift_aware`].
pub fn switch_in_point(in_point: f64, from_offset: f64, to_offset: f64) -> f64 {
    in_point + from_offset - to_offset
}

/// Span-preserving retarget of raw numbers (`source.ts:376-386`):
/// the played span `out_point - in_point` moves whole by the offset
/// delta so speed/reverse/ramps survive. Refuses when the target
/// angle lacks footage for the span; the in-point is clamped at 0
/// exactly as web's `safeIn` within `EPS`. Raw-offset primitive
/// (T2531, like [`switch_in_point`]): constant-offset by
/// construction; drift-aware callers use
/// [`switch_angle_media_drift_aware`].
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

/// Drift-aware endpoint retarget (T2531): both shared endpoints are
/// re-expressed in `to_angle`'s media time via
/// [`media_time_at_angle`], so each shared moment stays the same
/// sound on the target clock. The in-point clamp at 0 mirrors web's
/// `safeIn` (`source.ts:381`): within `EPS` below zero it clamps and
/// the (drift-rescaled) media span is preserved from there, exactly
/// as the constant-offset path preserves its span (`:386`).
/// Footage refusal is web's message verbatim (`:379`), checked
/// against the mapped out-point.
fn switch_media_endpoints(
    shared_start: f64,
    shared_end: f64,
    to_angle: &MulticamAngle,
) -> Result<SwitchedMedia, String> {
    let moved_in = media_time_at_angle(to_angle, shared_start);
    let moved_out = media_time_at_angle(to_angle, shared_end);
    if moved_in < -EPS || moved_out > to_angle.duration + EPS {
        return Err(format!(
            "{} has no footage for this part of the shot.",
            to_angle.name
        ));
    }
    let safe_in = moved_in.max(0.0);
    let span = moved_out - moved_in;
    Ok(SwitchedMedia {
        media_id: to_angle.media_id.clone(),
        in_point: safe_in,
        out_point: safe_in + span,
    })
}

/// Web `retarget` (`source.ts:373-389`) over plain values: switch a
/// clip's media/in/out to `to_angle`, keeping the played span. The
/// error message is web's verbatim (`:379`).
///
/// Drift (T2531): this legacy signature receives only the source
/// angle's constant `from_offset`, so the source side is treated as
/// drift-free (`shared = media + from_offset`); the target side is
/// drift-aware — when `to_angle` carries stored drift both
/// endpoints go through [`switch_media_endpoints`], otherwise the
/// constant-offset span math below runs verbatim (byte-identical to
/// the pre-T2531 results). Callers that have the source angle use
/// [`switch_angle_media_drift_aware`] instead.
pub fn switch_angle_media(
    in_point: f64,
    out_point: f64,
    from_offset: f64,
    to_angle: &MulticamAngle,
) -> Result<SwitchedMedia, String> {
    if angle_has_drift(to_angle) {
        return switch_media_endpoints(
            in_point + from_offset,
            out_point + from_offset,
            to_angle,
        );
    }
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

/// Drift-aware [`switch_angle_media`] with both angles (T2531): the
/// clip's current media in/out are mapped to shared time through
/// `from_angle` ([`shared_time_at_angle`], so the clip-start shared
/// moment is that of its current `in_point`), then re-expressed in
/// `to_angle`'s media time ([`media_time_at_angle`]). The timeline
/// duration is the caller's to keep — web's `retarget` spreads the
/// clip, changing only media/in/out (`source.ts:382-388`), and
/// [`switch_clip_to_angle`] does the same — while the media span
/// rescales by `(1 - slope_to) / (1 - slope_from)` when either
/// clock is sloped (see module deviations). When neither angle
/// carries drift the constant-offset fast path in
/// [`switch_angle_media`] runs, byte-identical to pre-T2531.
pub fn switch_angle_media_drift_aware(
    in_point: f64,
    out_point: f64,
    from_angle: &MulticamAngle,
    to_angle: &MulticamAngle,
) -> Result<SwitchedMedia, String> {
    if !angle_has_drift(from_angle) && !angle_has_drift(to_angle) {
        return switch_angle_media(in_point, out_point, from_angle.offset, to_angle);
    }
    let shared_start = shared_time_at_angle(from_angle, in_point);
    let shared_end = shared_time_at_angle(from_angle, out_point);
    switch_media_endpoints(shared_start, shared_end, to_angle)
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
///
/// Drift (T2531): an angle with stored drift covers the shared
/// interval between [`shared_time_at_angle`] of its media 0 and of
/// its media `duration` (ordered, so a degenerate reversed clock
/// still yields its span); the intersection is taken over those
/// intervals. When no angle carries drift the constant-offset fold
/// below runs verbatim, byte-identical to web's range. Callers
/// ([`create_multicam_source`], [`set_multicam_angle_offsets`],
/// [`insert_multicam_clip`]) validate/place against the same
/// drift-aware range.
pub fn multicam_common_range(angles: &[MulticamAngle]) -> Option<CommonRange> {
    if angles.is_empty() {
        return None;
    }
    if angles.iter().all(|angle| !angle_has_drift(angle)) {
        let start = angles.iter().map(|a| a.offset).fold(f64::NEG_INFINITY, f64::max);
        let end = angles
            .iter()
            .map(|a| a.offset + a.duration)
            .fold(f64::INFINITY, f64::min);
        return if end - start > EPS {
            Some(CommonRange { start, end })
        } else {
            None
        };
    }
    let mut start = f64::NEG_INFINITY;
    let mut end = f64::INFINITY;
    for angle in angles {
        let at_zero = shared_time_at_angle(angle, 0.0);
        let at_end = shared_time_at_angle(angle, angle.duration);
        let (low, high) = if at_zero <= at_end {
            (at_zero, at_end)
        } else {
            (at_end, at_zero)
        };
        start = start.max(low);
        end = end.min(high);
    }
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
        // Drift-aware (T2524): identical to the constant-offset
        // `shared_time_at_timeline` when the angle carries no drift.
        shared_time: shared_time_at_timeline_with_angle(
            clip_ref.angle,
            clip_ref.clip.in_point,
            clip_ref.clip.start_time,
            time,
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
/// out-of-footage refusal. On error the clip is unmodified. The
/// timeline `start_time`/`duration` are untouched (web spreads the
/// clip, `source.ts:382-388`); media in/out are retargeted through
/// [`switch_angle_media_drift_aware`], so with stored drift both
/// shared endpoints stay the same sounds on the target clock
/// (T2531 — see module deviations).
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
    let switched =
        switch_angle_media_drift_aware(clip.in_point, clip.out_point, from, to)?;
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
            .filter(|tag| source_id.is_none_or(|id| tag.source_id == id))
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

// ---------------------------------------------------------------------------
// Creating a source / inserting a clip (spec §3.2 step 5; `source.ts:227-367`)
// ---------------------------------------------------------------------------

/// Plain media-library stand-in carrying exactly the fields creation
/// reads (web `mediaLibrary.items` entries, `source.ts:233-238`):
/// `type === "video"` becomes `is_video`, and `metadata.duration`
/// becomes `duration`.
#[derive(Debug, Clone, PartialEq)]
pub struct PlainMedia {
    pub id: String,
    pub name: String,
    pub is_video: bool,
    /// Media duration (seconds).
    pub duration: f64,
}

/// One angle requested at creation (`NewMulticamAngle`,
/// `source.ts:204-209`), plus the caller-minted `id` web generates as
/// `angle_<uuid>` (`:241`; see module deviations).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewMulticamAngle {
    pub id: String,
    pub media_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Offset on the shared timeline (use [`compute_angle_offsets`]).
    pub offset: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Creation-time audio choice (`source.ts:220`): a fixed audio angle
/// is named by its media id because angle ids do not exist yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum NewMulticamAudioMode {
    #[serde(rename = "follow")]
    Follow,
    #[serde(rename = "fixed")]
    Fixed { media_id: String },
}

/// `CreateMulticamSourceOptions` (`source.ts:211-221`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateMulticamSourceOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub angles: Vec<NewMulticamAngle>,
    /// `"audio" | "timecode" | "in-points" | "markers" | "manual"`.
    pub sync_method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<NewMulticamAudioMode>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl CreateMulticamSourceOptions {
    pub fn new(sync_method: impl Into<String>, angles: Vec<NewMulticamAngle>) -> Self {
        Self {
            name: None,
            angles,
            sync_method: sync_method.into(),
            confidence: None,
            audio: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Media name without its extension (web
/// `media.name.replace(/\.[^.]+$/, "")`, `source.ts:242`): the last
/// dot and everything after it go, but only when at least one
/// non-dot character follows (`"cam1."` and `"clip"` stay whole).
fn media_name_without_extension(name: &str) -> String {
    match name.rfind('.') {
        Some(position) if position + 1 < name.len() => name[..position].to_string(),
        _ => name.to_string(),
    }
}

/// Build a new multicam source (`createMulticamSource`,
/// `source.ts:227-270`). Validation order and messages are web's,
/// verbatim: angle count 2..9, then per angle missing media,
/// non-video media, duplicate media, non-finite offset, unknown
/// duration, and finally the synced-overlap check. Web's generated
/// ids/clock and its append to `project.multicamSources` are the
/// caller's (see module deviations); `existing_sources` is read
/// only for the default `Multicam N` name. A requested fixed audio
/// angle whose media is not an angle falls back to the first angle,
/// exactly as web (`?? angles[0]`, `:255`).
pub fn create_multicam_source(
    media: &[PlainMedia],
    existing_sources: &[MulticamSource],
    options: &CreateMulticamSourceOptions,
    source_id: &str,
    created_at: i64,
) -> Result<MulticamSource, String> {
    if options.angles.len() < 2 {
        return Err("A multi-camera source needs at least two angles.".to_string());
    }
    if options.angles.len() > MAX_MULTICAM_ANGLES {
        return Err(format!(
            "A multi-camera source supports at most {} angles (one per number key).",
            MAX_MULTICAM_ANGLES
        ));
    }
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut angles: Vec<MulticamAngle> = Vec::with_capacity(options.angles.len());
    for (index, entry) in options.angles.iter().enumerate() {
        let Some(media) = media.iter().find(|item| item.id == entry.media_id) else {
            return Err(format!("Angle {}: its media is missing.", index + 1));
        };
        if !media.is_video {
            return Err(format!(
                "Angle {} ({}) is not a video clip.",
                index + 1,
                media.name
            ));
        }
        if seen.contains(media.id.as_str()) {
            return Err(format!("{} is used for two angles.", media.name));
        }
        if !entry.offset.is_finite() {
            return Err(format!(
                "Angle {} has an invalid sync offset.",
                index + 1
            ));
        }
        if media.duration.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return Err(format!("{} has no known duration.", media.name));
        }
        seen.insert(media.id.clone());
        let name = entry
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| media_name_without_extension(&media.name));
        angles.push(MulticamAngle {
            id: entry.id.clone(),
            name,
            media_id: media.id.clone(),
            offset: entry.offset,
            drift_intercept_seconds: 0.0,
            drift_seconds_per_second: 0.0,
            duration: media.duration,
            color: MULTICAM_ANGLE_COLORS[index % MULTICAM_ANGLE_COLORS.len()].to_string(),
            extra: BTreeMap::new(),
        });
    }
    if multicam_common_range(&angles).is_none() {
        return Err("The synced angles do not overlap in time.".to_string());
    }
    let name = options
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Multicam {}", existing_sources.len() + 1));
    let audio = match &options.audio {
        Some(NewMulticamAudioMode::Fixed { media_id }) => MulticamAudioMode::Fixed {
            angle_id: angles
                .iter()
                .find(|angle| &angle.media_id == media_id)
                .map(|angle| angle.id.clone())
                .unwrap_or_else(|| angles[0].id.clone()),
        },
        _ => MulticamAudioMode::Follow,
    };
    let confidence = options.confidence.as_ref().map(|values| {
        angles
            .iter()
            .enumerate()
            .map(|(index, angle)| (angle.id.clone(), values.get(index).copied().unwrap_or(0.0)))
            .collect::<BTreeMap<String, f64>>()
    });
    Ok(MulticamSource {
        id: source_id.to_string(),
        name,
        angles,
        sync_method: options.sync_method.clone(),
        confidence,
        audio,
        created_at,
        extra: BTreeMap::new(),
    })
}

/// Replace the stored offsets of a source (manual nudge / re-sync,
/// `setMulticamAngleOffsets`, `source.ts:273-280`). Refusals are
/// web's, in web's order: unknown source, clips still using it,
/// then the synced-overlap check on the replaced angles. Offset
/// keys that are not angle ids are ignored, angles without a key
/// keep their offset, and on error the returned source is not
/// produced (the stored one is untouched).
pub fn set_multicam_angle_offsets(
    sources: &[MulticamSource],
    source_id: &str,
    offsets: &BTreeMap<String, f64>,
    clips: &[PlainClip],
) -> Result<MulticamSource, String> {
    let source = get_multicam_source(sources, source_id)
        .ok_or_else(|| "That multi-camera source no longer exists.".to_string())?;
    if !list_multicam_clips(clips, sources, Some(source_id)).is_empty() {
        return Err(
            "Flatten or delete the clips that use this source before changing its sync."
                .to_string(),
        );
    }
    let angles: Vec<MulticamAngle> = source
        .angles
        .iter()
        .map(|angle| MulticamAngle {
            offset: offsets.get(&angle.id).copied().unwrap_or(angle.offset),
            ..angle.clone()
        })
        .collect();
    if multicam_common_range(&angles).is_none() {
        return Err("The synced angles do not overlap in time.".to_string());
    }
    Ok(MulticamSource {
        angles,
        ..source.clone()
    })
}

/// `InsertMulticamOptions` (`source.ts:288-298`).
#[derive(Debug, Clone, PartialEq)]
pub struct InsertMulticamClipOptions {
    pub source_id: String,
    pub start_time: f64,
    /// First angle shown; default the source's first angle.
    pub angle_id: Option<String>,
    /// Shared-time range to place; default the whole common range.
    pub shared_start: Option<f64>,
    pub shared_end: Option<f64>,
}

/// Caller-resolved target track for [`insert_multicam_clip`] (web's
/// `resolveTimelinePlacement` result, `source.ts:330-343`).
#[derive(Debug, Clone, PartialEq)]
pub struct InsertTargetTrack {
    pub track_id: String,
    pub track_index: usize,
    pub track_locked: bool,
    /// Web `Track.type` spelling of the resolved track; stamped
    /// onto the inserted [`PlainClip`] (T2484).
    pub track_kind: String,
    /// Web `Track.name` of the resolved track; stamped likewise.
    pub track_name: String,
}

fn snap_to_frame(value: f64, fps: f64) -> f64 {
    (value * fps).round() / fps
}

/// JS `Math.max`: a NaN operand poisons the result (Rust `f64::max`
/// would silently drop it), which the insert range math relies on.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// JS `Math.min` (see [`js_max`]).
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

/// The clip `insertMulticamClip` places (`source.ts:304-367`), as a
/// plain value: web's validation order and messages verbatim —
/// unknown source, empty common range, unknown angle, frame-floored
/// duration over the (clamped) shared range, non-finite start time —
/// then `in_point = shared_start - angle.offset`, so the clip's
/// first frame is the same shared moment on every angle. Track
/// placement and the fixed-audio rebuild are the caller's (see
/// module deviations); a locked target track yields web's
/// `"Unlock the target track first."` (`:336`).
///
/// Drift (T2531): the shared range is [`multicam_common_range`]'s
/// drift-aware intersection, clamped and frame-floored exactly as
/// web (`source.ts:312-315`) — a requested range outside the
/// drift-aware coverage clamps to it, and refuses with web's
/// message only when nothing shared remains, never merely because
/// an angle is drifted. For a drifted chosen angle, in/out are the
/// shared endpoints (`shared_start`, `shared_start + duration`)
/// mapped via [`media_time_at_angle`]; the timeline `duration`
/// stays the frame-floored shared span (web `:351`), so the media
/// span rescales by `(1 - slope)`. A drift-free chosen angle keeps
/// web's `in_point = shared_start - offset`,
/// `out_point = in_point + duration` verbatim.
pub fn insert_multicam_clip(
    sources: &[MulticamSource],
    options: &InsertMulticamClipOptions,
    frame_rate: f64,
    clip_id: &str,
    target_track: &InsertTargetTrack,
) -> Result<PlainClip, String> {
    let source = get_multicam_source(sources, &options.source_id)
        .ok_or_else(|| "That multi-camera source no longer exists.".to_string())?;
    let range = multicam_common_range(&source.angles)
        .ok_or_else(|| "The synced angles do not overlap in time.".to_string())?;
    let angle = match &options.angle_id {
        Some(angle_id) => source.angles.iter().find(|angle| &angle.id == angle_id),
        None => source.angles.first(),
    }
    .ok_or_else(|| "That angle is not part of the source.".to_string())?;
    let fps = if frame_rate > 0.0 { frame_rate } else { 30.0 };
    let shared_start = js_max(range.start, options.shared_start.unwrap_or(range.start));
    let shared_end = js_min(range.end, options.shared_end.unwrap_or(range.end));
    let duration = ((shared_end - shared_start) * fps + 1e-6).floor() / fps;
    if duration.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return Err("There is no footage shared by every angle in that range.".to_string());
    }
    if !options.start_time.is_finite() {
        return Err("The start time is not a number.".to_string());
    }
    let start_time = snap_to_frame(options.start_time, fps).max(0.0);
    if target_track.track_locked {
        return Err("Unlock the target track first.".to_string());
    }
    let (in_point, out_point) = if angle_has_drift(angle) {
        (
            media_time_at_angle(angle, shared_start),
            media_time_at_angle(angle, shared_start + duration),
        )
    } else {
        let in_point = shared_start - angle.offset;
        (in_point, in_point + duration)
    };
    let mut metadata = json!({});
    with_multicam_tag(
        &mut metadata,
        &ClipMulticamTag::new(source.id.clone(), angle.id.clone()),
    );
    Ok(PlainClip {
        id: clip_id.to_string(),
        track_id: target_track.track_id.clone(),
        track_index: target_track.track_index,
        track_locked: target_track.track_locked,
        track_kind: target_track.track_kind.clone(),
        track_name: target_track.track_name.clone(),
        media_id: angle.media_id.clone(),
        start_time,
        duration,
        in_point,
        out_point,
        // Web stamps `volume: 1` on the inserted clip (:357).
        volume: 1.0,
        metadata: Some(metadata),
    })
}

// ---------------------------------------------------------------------------
// Recording a live pass of cuts (source.ts:432-491)
// ---------------------------------------------------------------------------

/// One recorded live cut: the timeline time its angle starts showing
/// (`MulticamCut`, `source.ts:432-436`).
#[derive(Debug, Clone, PartialEq)]
pub struct MulticamCut {
    pub time: f64,
    pub angle_id: String,
}

/// `RecordCutsOptions` (`source.ts:438-443`): the recorded cuts, the
/// timeline time the pass ended, and optionally one source to record on.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordMulticamCutsOptions {
    pub cuts: Vec<MulticamCut>,
    pub end_time: f64,
    pub source_id: Option<String>,
}

/// Web `isMulticamNonlinear` (`fixed-audio.ts:63-65`): a clip whose
/// source time is not linear in timeline time because it carries a
/// speed ramp (`speedKeyframes`) or freeze frames (`freezeFrames`).
/// `PlainClip` has neither field (nor `speed`/`reversed`), so this
/// is always false natively — see the module deviations; the checks
/// below keep web's shape so adding those fields later flips the
/// refusal on in one place.
fn plain_clip_is_nonlinear(_clip: &PlainClip) -> bool {
    false
}

/// Metadata of a split piece: copies the source clip's object
/// metadata and stamps `splitSourceClipId` with the source clip's id
/// when it does not already carry a non-null one (web
/// `createClipFragment`, `clip-fragments.ts:209-212`). No metadata
/// becomes a fresh object carrying only the stamp, as web's spread
/// of `undefined` metadata (`{}`) does; non-object metadata has no
/// web equivalent and passes through unchanged.
fn split_piece_metadata(metadata: &Option<Value>, source_clip_id: &str) -> Option<Value> {
    match metadata {
        None => Some(json!({ "splitSourceClipId": source_clip_id })),
        Some(Value::Object(map)) => {
            let mut next = map.clone();
            let stamped = matches!(next.get("splitSourceClipId"), Some(value) if !value.is_null());
            if !stamped {
                next.insert(
                    "splitSourceClipId".to_string(),
                    Value::String(source_clip_id.to_string()),
                );
            }
            Some(Value::Object(next))
        }
        Some(other) => Some(other.clone()),
    }
}

/// Linear (1x forward) split of one clip at `time` (`splitAt` /
/// `prepareClipSplit` timing core, `premiere-edits.ts:100-124`,
/// `clip-fragments.ts:247-408`): the left piece keeps the source
/// clip's id, start and in-point; the right piece takes the minted
/// `right_id`, starts at `time`, and its in-point advances by the
/// timeline offset. Callers guarantee the clip straddles `time`.
fn split_plain_clip_at(
    clip: &PlainClip,
    time: f64,
    right_id: String,
) -> (PlainClip, PlainClip) {
    let offset = time - clip.start_time;
    let split_in = clip.in_point + offset;
    let metadata = split_piece_metadata(&clip.metadata, &clip.id);
    let left = PlainClip {
        duration: offset,
        out_point: split_in,
        metadata: metadata.clone(),
        ..clip.clone()
    };
    let right = PlainClip {
        id: right_id,
        start_time: time,
        duration: clip.duration - offset,
        in_point: split_in,
        metadata,
        ..clip.clone()
    };
    (left, right)
}

/// One `splitAt` pass over plain clips: every clip on one of
/// `track_ids` straddling `time` (`start < time - EPS` and
/// `end > time + EPS`, `premiere-edits.ts:112`) is replaced by its
/// two pieces, in slice order; right-piece ids are minted from
/// `id_gen` in that same order.
fn split_plain_clips_at(
    clips: &[PlainClip],
    track_ids: &BTreeSet<String>,
    time: f64,
    id_gen: &mut dyn FnMut() -> String,
) -> Vec<PlainClip> {
    let mut work = Vec::with_capacity(clips.len() + 1);
    for clip in clips {
        let straddles = track_ids.contains(&clip.track_id)
            && clip.start_time < time - EPS
            && clip.start_time + clip.duration > time + EPS;
        if straddles {
            let (left, right) = split_plain_clip_at(clip, time, id_gen());
            work.push(left);
            work.push(right);
        } else {
            work.push(clip.clone());
        }
    }
    work
}

/// One recorded interval: `(start, end, angle_id)`.
type RecordedInterval = (f64, f64, String);

/// Apply one live-recording pass (`recordMulticamCuts`,
/// `source.ts:450-491`): each cut switches the multicam clips under
/// it to its angle until the next cut (or `end_time`); splits happen
/// only where an interval boundary lands inside a clip on a
/// multicam track. Returns the new clip vec; the input slice is
/// untouched, on error too. Validation order and messages are
/// web's, verbatim: non-finite times, frame-snapped cuts, no cuts,
/// too-short pass, no multicam clip, locked track, the nonlinear
/// refusal (unreachable on `PlainClip`, see module deviations),
/// all-cuts-on-one-frame, per-interval switch refusals, and
/// no-overlap. Right-piece split ids come from `id_gen` (see module
/// deviations); the fixed-audio rebuild web runs last
/// (`:486-489`) is a separate caller step here (T2484 app-side
/// follow-up) — derived audio clips pass through unchanged, so the
/// caller runs [`rebuild_multicam_audio`] on the result for a
/// fixed source.
pub fn record_multicam_cuts(
    clips: &[PlainClip],
    sources: &[MulticamSource],
    options: &RecordMulticamCutsOptions,
    frame_rate: f64,
    id_gen: &mut dyn FnMut() -> String,
) -> Result<Vec<PlainClip>, String> {
    let fps = if frame_rate > 0.0 { frame_rate } else { 30.0 };
    if !options.end_time.is_finite()
        || options.cuts.iter().any(|cut| !cut.time.is_finite())
    {
        return Err("Every cut time and the end time must be finite numbers.".to_string());
    }
    let mut cuts: Vec<MulticamCut> = options
        .cuts
        .iter()
        .map(|cut| MulticamCut {
            time: snap_to_frame(cut.time, fps).max(0.0),
            angle_id: cut.angle_id.clone(),
        })
        .collect();
    cuts.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if cuts.is_empty() {
        return Err("No cuts were recorded.".to_string());
    }
    let end_time = snap_to_frame(options.end_time, fps);
    if end_time.partial_cmp(&cuts[0].time) != Some(std::cmp::Ordering::Greater) {
        return Err("The recording pass is too short to cut.".to_string());
    }
    let refs = list_multicam_clips(clips, sources, options.source_id.as_deref());
    if refs.is_empty() {
        return Err("Place a multicam clip on the timeline before recording cuts.".to_string());
    }
    if refs.iter().any(|clip_ref| clip_ref.clip.track_locked) {
        return Err("Unlock the multicam track before recording.".to_string());
    }
    let track_ids: BTreeSet<String> =
        refs.iter().map(|clip_ref| clip_ref.clip.track_id.clone()).collect();
    let boundary_times: Vec<f64> = cuts.iter().map(|cut| cut.time).chain([end_time]).collect();
    if refs.iter().any(|clip_ref| {
        plain_clip_is_nonlinear(clip_ref.clip)
            && boundary_times.iter().any(|&time| {
                time > clip_ref.clip.start_time + EPS
                    && time < clip_ref.clip.start_time + clip_ref.clip.duration - EPS
            })
    }) {
        return Err(
            "A cut can't land inside a multicam clip with a speed ramp or freeze frame. Cut first, then add the ramp, or switch the whole clip's angle."
                .to_string(),
        );
    }

    // (start, end, angle) per cut; zero-length intervals drop out,
    // so of duplicate cuts at one time the last one wins (`:464-466`).
    let intervals: Vec<RecordedInterval> = cuts
        .iter()
        .enumerate()
        .map(|(index, cut)| {
            let next = cuts.get(index + 1).map_or(end_time, |next| next.time);
            (cut.time, end_time.min(next), cut.angle_id.clone())
        })
        .filter(|(start, end, _)| end - start > EPS)
        .collect();
    if intervals.is_empty() {
        return Err("The recorded cuts are all on the same frame.".to_string());
    }

    let mut work: Vec<PlainClip> = clips.to_vec();
    let mut boundaries: Vec<f64> = intervals
        .iter()
        .flat_map(|(start, end, _)| [*start, *end])
        .collect();
    boundaries.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    boundaries.dedup();
    for time in boundaries {
        work = split_plain_clips_at(&work, &track_ids, time, id_gen);
    }

    let mut touched = 0usize;
    for (start, end, angle_id) in &intervals {
        let ids: Vec<String> = list_multicam_clips(&work, sources, options.source_id.as_deref())
            .into_iter()
            .filter(|clip_ref| {
                clip_ref.clip.start_time >= *start - EPS
                    && clip_ref.clip.start_time + clip_ref.clip.duration <= *end + EPS
            })
            .map(|clip_ref| clip_ref.clip.id.clone())
            .collect();
        if ids.is_empty() {
            continue;
        }
        for id in &ids {
            let Some(clip) = work.iter_mut().find(|clip| &clip.id == id) else {
                continue;
            };
            switch_clip_to_angle(clip, sources, angle_id)?;
        }
        touched += ids.len();
    }
    if touched == 0 {
        return Err("The recorded cuts do not overlap any multicam clip.".to_string());
    }
    Ok(work)
}

// ---------------------------------------------------------------------------
// Fixed-audio runs / rebuild / audio mode (source.ts:512-547,
// fixed-audio.ts:162,197-280; T2484)
// ---------------------------------------------------------------------------

/// Web name of the dedicated fixed-audio track (`source.ts:525,533`).
pub const MULTICAM_AUDIO_TRACK_NAME: &str = "Multicam Audio";

/// Deterministic derived-audio clip id (`fixedAudioClipId`,
/// `fixed-audio.ts:162`): source + position in the cut, so the same
/// picture always derives the same clips.
pub fn fixed_audio_clip_id(source_id: &str, index: usize) -> String {
    format!("mcaudio_{source_id}_{index}")
}

/// One stretch of fixed-angle audio a source's video clips imply
/// (`FixedAudioRun`, `fixed-audio.ts:164-171`), minus web's
/// `retime` (no speed/reverse/ramp fields on [`PlainClip`]; see
/// module deviations).
#[derive(Debug, Clone, PartialEq)]
pub struct FixedAudioRun {
    pub start: f64,
    pub duration: f64,
    pub in_point: f64,
    pub out_point: f64,
}

struct RawFixedAudioRun {
    start: f64,
    end: f64,
    /// Shared-time range of source footage the run plays (low..high).
    shared_low: f64,
    shared_high: f64,
}

/// The fixed-angle audio a source's video clips imply: one run per
/// stretch of video contiguous both on the timeline and in shared
/// time (a moved, slipped or re-trimmed clip breaks shared-time
/// continuity and starts a new run), clamped to the footage the
/// audio angle has (`fixedAudioRuns`, `fixed-audio.ts:197-249`).
/// This is the linear 1x-forward subset: retimed pictures keep
/// their rate on web's audio and ramped/frozen clips are dropped
/// where the audio angle lacks footage — neither can occur here,
/// so runs always clamp instead of dropping (module deviations).
/// Overlapping video on an earlier-sorted clip keeps the overlap:
/// the later clip's start/shared-low advance past the earlier
/// run's end (`:210-216`).
pub fn fixed_audio_runs(
    refs: &[MulticamClipRef],
    fixed_angle: &MulticamAngle,
) -> Vec<FixedAudioRun> {
    let mut sorted: Vec<MulticamClipRef> = refs.to_vec();
    sorted.sort_by(|a, b| {
        a.clip
            .start_time
            .partial_cmp(&b.clip.start_time)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut raw: Vec<RawFixedAudioRun> = Vec::new();
    for clip_ref in &sorted {
        let clip = clip_ref.clip;
        let end = clip.start_time + clip.duration;
        let mut start = clip.start_time;
        let mut shared_low = clip.in_point + clip_ref.angle.offset;
        let shared_high = clip.out_point + clip_ref.angle.offset;
        // Overlapping video on a higher track: the earlier run
        // keeps the overlap (`fixed-audio.ts:210-216`, rate 1).
        if let Some(last) = raw.last() {
            if start < last.end {
                let trimmed = end.min(last.end) - start;
                start += trimmed;
                shared_low += trimmed;
            }
        }
        if end - start <= EPS {
            continue;
        }
        let continuous = raw.last().is_some_and(|last| {
            (start - last.end).abs() <= EPS && (shared_low - last.shared_high).abs() <= EPS
        });
        if continuous {
            let last = raw.last_mut().expect("checked above");
            last.end = end;
            last.shared_high = shared_high;
        } else {
            raw.push(RawFixedAudioRun {
                start,
                end,
                shared_low,
                shared_high,
            });
        }
    }
    let mut runs = Vec::with_capacity(raw.len());
    for run in &raw {
        let media_low = run.shared_low - fixed_angle.offset;
        let media_high = run.shared_high - fixed_angle.offset;
        // Rate 1 forward: lost footage at the head/tail of the
        // fixed angle's media trims the run's start/duration
        // (`fixed-audio.ts:236-244`, lead/tail at rate 1).
        let lost_low = (0.0f64).max(-media_low);
        let lost_high = (0.0f64).max(media_high - fixed_angle.duration);
        let start = run.start + lost_low;
        let duration = run.end - lost_high - start;
        let in_point = media_low.max(0.0);
        let out_point = media_high.min(fixed_angle.duration);
        if duration > EPS && out_point - in_point > EPS {
            runs.push(FixedAudioRun {
                start,
                duration,
                in_point,
                out_point,
            });
        }
    }
    runs
}

/// The fresh derived audio clip a run implies
/// (`fixedAudioClipFromRun` without `prior`, `fixed-audio.ts:261-275`):
/// deterministic id, the fixed angle's media, `volume` 1, and
/// `metadata.multicamAudio = source_id`. Web's effects/transform/
/// keyframes stamps have no [`PlainClip`] fields; `track_index`
/// is the audio track's index resolved by the caller (the rebuild
/// supplies the existing `"Multicam Audio"` track's index, or the
/// next index after the last represented track for a new one).
pub fn fixed_audio_clip_from_run(
    run: &FixedAudioRun,
    fixed_angle: &MulticamAngle,
    track_id: &str,
    track_index: usize,
    source_id: &str,
    index: usize,
) -> PlainClip {
    PlainClip {
        id: fixed_audio_clip_id(source_id, index),
        track_id: track_id.to_string(),
        track_index,
        track_locked: false,
        track_kind: "audio".to_string(),
        track_name: MULTICAM_AUDIO_TRACK_NAME.to_string(),
        media_id: fixed_angle.media_id.clone(),
        start_time: run.start,
        duration: run.duration,
        in_point: run.in_point,
        out_point: run.out_point,
        volume: 1.0,
        metadata: Some(json!({ "multicamAudio": source_id })),
    }
}

/// Re-derive one source's fixed audio in place
/// (`rebuildMulticamAudio`, `source.ts:512-538`): drop the derived
/// clips this source created earlier (`multicamAudio` tag), silence
/// (`volume` 0; fixed) or restore (`volume` 1; follow — and, as in
/// web, when a fixed angle id does not resolve `fixedAngle` is
/// undefined so volume 1 wins, `:521-523`) every clip tagged with
/// the source, append one derived clip per [`fixed_audio_runs`]
/// run on the `"Multicam Audio"` audio track when fixed, and store
/// `mode` on the source. An unknown source is a no-op, web's
/// `return input` (`:514`). `audio_track_id` is the caller-minted
/// fallback track id web generates only when no audio track named
/// `"Multicam Audio"` exists (`:525`; see module deviations for
/// the flat-vec track visibility caveat). There is no locked-track
/// refusal here: web's rebuild has none (that check is
/// [`set_multicam_audio_mode`]'s, `:544-545`).
pub fn rebuild_multicam_audio(
    clips: &mut Vec<PlainClip>,
    sources: &mut Vec<MulticamSource>,
    source_id: &str,
    mode: &MulticamAudioMode,
    audio_track_id: &str,
) {
    let Some(source_index) = sources.iter().position(|source| source.id == source_id) else {
        return;
    };
    let fixed_angle = match mode {
        MulticamAudioMode::Fixed { angle_id } => sources[source_index]
            .angles
            .iter()
            .find(|angle| &angle.id == angle_id)
            .cloned(),
        MulticamAudioMode::Follow => None,
    };
    // Web finds the audio track in the full track list (which
    // survives the stale-clip drop); the flat vec only shows a
    // track through its clips, so capture it before retaining.
    let existing_audio_track = clips
        .iter()
        .find(|clip| {
            clip.track_kind == "audio" && clip.track_name == MULTICAM_AUDIO_TRACK_NAME
        })
        .map(|clip| (clip.track_id.clone(), clip.track_index));
    // Drop the fixed-audio clips this source created earlier
    // (`:516-519`).
    clips.retain(|clip| {
        clip.metadata
            .as_ref()
            .and_then(clip_multicam_audio_tag)
            .as_deref()
            != Some(source_id)
    });
    // Runs are derived from the picture clips as they are now
    // (`:520,526`); computed before the volume pass, which cannot
    // affect them.
    let runs: Vec<FixedAudioRun> = match &fixed_angle {
        Some(fixed) => {
            let refs = list_multicam_clips(clips.as_slice(), sources.as_slice(), Some(source_id));
            if refs.is_empty() {
                Vec::new()
            } else {
                fixed_audio_runs(&refs, fixed)
            }
        }
        None => Vec::new(),
    };
    let volume = if fixed_angle.is_some() { 0.0 } else { 1.0 };
    for clip in clips.iter_mut() {
        let tagged = clip
            .metadata
            .as_ref()
            .and_then(clip_multicam_tag)
            .is_some_and(|tag| tag.source_id == source_id);
        if tagged && clip.volume != volume {
            clip.volume = volume;
        }
    }
    if let Some(fixed) = &fixed_angle {
        // Web appends only when the runs derive at least one clip
        // (`:527`); runs are empty whenever there are no refs.
        if !runs.is_empty() {
            let (track_id, track_index) = match existing_audio_track {
                Some(existing) => existing,
                None => {
                    let next_index = clips
                        .iter()
                        .map(|clip| clip.track_index)
                        .max()
                        .map_or(0, |index| index + 1);
                    (audio_track_id.to_string(), next_index)
                }
            };
            let derived: Vec<PlainClip> = runs
                .iter()
                .enumerate()
                .map(|(index, run)| {
                    fixed_audio_clip_from_run(run, fixed, &track_id, track_index, source_id, index)
                })
                .collect();
            clips.extend(derived);
        }
    }
    sources[source_index].audio = (*mode).clone();
}

/// Apply an audio mode to a source's clips (`setMulticamAudioMode`,
/// `source.ts:540-547`): `"follow"` plays every multicam clip's own
/// angle audio; `"fixed"` puts one angle's sound on the dedicated
/// audio track and silences the video clips. Refusals are web's,
/// in web's order and words: unknown source, fixed angle not part
/// of the source, then any locked track holding a clip of this
/// source (multicam or derived-audio tagged). On error nothing is
/// mutated. `audio_track_id` is forwarded to
/// [`rebuild_multicam_audio`] (see module deviations for why this
/// op takes the clip vec web's `Project` carried).
pub fn set_multicam_audio_mode(
    sources: &mut Vec<MulticamSource>,
    clips: &mut Vec<PlainClip>,
    source_id: &str,
    mode: MulticamAudioMode,
    audio_track_id: &str,
) -> Result<(), String> {
    let source = get_multicam_source(sources.as_slice(), source_id)
        .ok_or_else(|| "That multi-camera source no longer exists.".to_string())?;
    if let MulticamAudioMode::Fixed { angle_id } = &mode {
        if !source.angles.iter().any(|angle| &angle.id == angle_id) {
            return Err("Choose one of the source's angles for the audio.".to_string());
        }
    }
    let locked = clips.iter().any(|clip| {
        clip.track_locked
            && (clip
                .metadata
                .as_ref()
                .and_then(clip_multicam_tag)
                .is_some_and(|tag| tag.source_id == source_id)
                || clip
                    .metadata
                    .as_ref()
                    .and_then(clip_multicam_audio_tag)
                    .as_deref()
                    == Some(source_id))
    });
    if locked {
        return Err("Unlock the multicam tracks first.".to_string());
    }
    rebuild_multicam_audio(clips, sources, source_id, &mode, audio_track_id);
    Ok(())
}

// ---------------------------------------------------------------------------
// Executor post-action reconcile (fixed-audio.ts:253-341; T2495)
// ---------------------------------------------------------------------------

/// The track a derived clip lands on, as the flat vec can express it:
/// web carries only the track id (`fixedAudioClipFromRun`'s
/// `trackId` argument, `fixed-audio.ts:256`) and the track object
/// supplies kind/name/lock; here those ride on the representative
/// clip the id was taken from (module deviations).
#[derive(Debug, Clone)]
struct DerivedAudioTrack {
    track_id: String,
    track_index: usize,
    track_locked: bool,
    track_kind: String,
    track_name: String,
}

impl DerivedAudioTrack {
    fn from_clip(clip: &PlainClip) -> Self {
        Self {
            track_id: clip.track_id.clone(),
            track_index: clip.track_index,
            track_locked: clip.track_locked,
            track_kind: clip.track_kind.clone(),
            track_name: clip.track_name.clone(),
        }
    }
}

/// The derived clip for one run, reusing `prior` when web would
/// (`fixedAudioClipFromRun` with `prior`, `fixed-audio.ts:261-279`):
/// media/track/start/duration/in/out come from the run and target
/// track, while the prior's id, `volume` and whole metadata value
/// survive. Web also keeps the prior's effects/transform/keyframes
/// there; `PlainClip` has no such fields (see module deviations).
/// Without a prior this is exactly [`fixed_audio_clip_from_run`].
fn fixed_audio_clip_from_run_with_prior(
    run: &FixedAudioRun,
    fixed_angle: &MulticamAngle,
    track: &DerivedAudioTrack,
    source_id: &str,
    index: usize,
    prior: Option<&PlainClip>,
) -> PlainClip {
    let mut clip = PlainClip {
        track_locked: track.track_locked,
        track_kind: track.track_kind.clone(),
        track_name: track.track_name.clone(),
        ..fixed_audio_clip_from_run(
            run,
            fixed_angle,
            &track.track_id,
            track.track_index,
            source_id,
            index,
        )
    };
    if let Some(prior) = prior {
        clip.id = prior.id.clone();
        clip.volume = prior.volume;
        clip.metadata = prior.metadata.clone();
    }
    clip
}

/// One reconcile target: `(source_id, fixed_angle)`.
type FixedAudioTarget = (String, MulticamAngle);

/// Re-derive every fixed-audio source's derived clips from the
/// picture clips as they are NOW (`reconcileMulticamAudio`,
/// `fixed-audio.ts:289-341`): the executor's post-action step, run
/// after every action (and undo/redo) so a moved, trimmed, slipped,
/// split, switched or recorded picture stays sample-locked.
///
/// Semantics mirror web source by source, in slice order against
/// the evolving `clips`:
///
/// - Only sources in Fixed mode are touched (the filter);
///   `source_filter = Some(id)` scopes to that one source
///   (native addition — web has no filter). A fixed angle id that
///   does not resolve skips the source untouched (`:295-296`), as
///   does a source with neither picture refs nor existing derived
///   clips (`:301`).
/// - Runs come from [`fixed_audio_runs`] over the source's
///   resolved picture clips. When the existing derived clips
///   (sorted by start time) already match the runs
///   media/start/duration/in/out within `1e-9` (`:303-315`, minus
///   web's retime key — no native retime), the derived clips are
///   left byte-identical in place; only unsilenced picture clips
///   are still silenced to `volume` 0 (`:316-322`).
/// - Otherwise prior derived clips are reused BY SORTED INDEX
///   (`existing[i]` for run `i`, `:325`): the made clip keeps the
///   prior's id, `volume` and metadata extras while its
///   media/timing/track are overwritten from the run. Priors
///   beyond the run count are stale and drop; runs beyond the
///   prior count get fresh deterministic clips
///   (`mcaudio_<source>_<index>`, volume 1). The made clips land
///   on the first prior's track, else an existing `"Multicam
///   Audio"` audio track's, else a new deterministic fallback
///   track (`:323-324`; see module deviations).
/// - There is no locked-track refusal and no error path: web's
///   reconcile and its executor wrapper
///   (`action-executor.ts:561-566`) ignore track locks (the gate
///   is [`set_multicam_audio_mode`]'s, `source.ts:544-545`), so
///   locked picture/derived clips are silenced, replaced and
///   removed exactly like unlocked ones. Follow sources are
///   likewise skipped, never stripped here (`:290`; stripping on
///   a mode switch is [`rebuild_multicam_audio`]'s job).
///
/// Idempotent: a second pass over the result changes nothing
/// clip-for-clip (the native analogue of web's same-object return
/// for an already-consistent project, `audio-lock.test.ts:152-157`).
pub fn reconcile_multicam_audio(
    clips: &mut Vec<PlainClip>,
    sources: &[MulticamSource],
    source_filter: Option<&str>,
) {
    // Fixed sources only, fixed angle resolved up front (web
    // re-checks per source from the evolving project; the stored
    // modes never change during a pass, so resolving here is the
    // same set). Unresolvable fixed angles drop out (skip, `:296`).
    let targets: Vec<FixedAudioTarget> = sources
        .iter()
        .filter(|source| source_filter.is_none_or(|id| source.id == id))
        .filter_map(|source| match &source.audio {
            MulticamAudioMode::Fixed { angle_id } => source
                .angles
                .iter()
                .find(|angle| &angle.id == angle_id)
                .map(|angle| (source.id.clone(), angle.clone())),
            MulticamAudioMode::Follow => None,
        })
        .collect();
    for (source_id, fixed_angle) in &targets {
        let prepared = {
            let refs = list_multicam_clips(clips.as_slice(), sources, Some(source_id.as_str()));
            let mut existing: Vec<PlainClip> = clips
                .iter()
                .filter(|clip| {
                    clip.metadata
                        .as_ref()
                        .and_then(clip_multicam_audio_tag)
                        .as_deref()
                        == Some(source_id.as_str())
                })
                .cloned()
                .collect();
            existing.sort_by(|a, b| {
                a.start_time
                    .partial_cmp(&b.start_time)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            if refs.is_empty() && existing.is_empty() {
                None
            } else {
                let runs = fixed_audio_runs(&refs, fixed_angle);
                let ref_ids: BTreeSet<String> =
                    refs.iter().map(|clip_ref| clip_ref.clip.id.clone()).collect();
                let silenced = refs.iter().all(|clip_ref| clip_ref.clip.volume == 0.0);
                Some((ref_ids, silenced, runs, existing))
            }
        };
        let Some((ref_ids, silenced, runs, existing)) = prepared else {
            continue;
        };
        let unchanged = existing.len() == runs.len()
            && existing.iter().zip(runs.iter()).all(|(clip, run)| {
                clip.media_id == fixed_angle.media_id
                    && (clip.start_time - run.start).abs() <= 1e-9
                    && (clip.duration - run.duration).abs() <= 1e-9
                    && (clip.in_point - run.in_point).abs() <= 1e-9
                    && (clip.out_point - run.out_point).abs() <= 1e-9
            });
        if unchanged && silenced {
            continue;
        }
        if !silenced {
            for clip in clips.iter_mut() {
                if ref_ids.contains(&clip.id) && clip.volume != 0.0 {
                    clip.volume = 0.0;
                }
            }
        }
        if unchanged {
            continue;
        }
        // Web's audio track (`:323-324`): the first existing derived
        // clip's track, else a named "Multicam Audio" audio track.
        // The flat vec shows a track only through its clips, so
        // capture it before dropping the priors (T2484 pattern).
        let track = if let Some(first) = existing.first() {
            DerivedAudioTrack::from_clip(first)
        } else if let Some(named) = clips.iter().find(|clip| {
            clip.track_kind == "audio" && clip.track_name == MULTICAM_AUDIO_TRACK_NAME
        }) {
            DerivedAudioTrack::from_clip(named)
        } else {
            DerivedAudioTrack {
                track_id: format!("track_multicam_audio_{source_id}"),
                track_index: clips
                    .iter()
                    .map(|clip| clip.track_index)
                    .max()
                    .map_or(0, |index| index + 1),
                track_locked: false,
                track_kind: "audio".to_string(),
                track_name: MULTICAM_AUDIO_TRACK_NAME.to_string(),
            }
        };
        let made: Vec<PlainClip> = runs
            .iter()
            .enumerate()
            .map(|(index, run)| {
                fixed_audio_clip_from_run_with_prior(
                    run,
                    fixed_angle,
                    &track,
                    source_id,
                    index,
                    existing.get(index),
                )
            })
            .collect();
        let drop_ids: BTreeSet<String> = existing.iter().map(|clip| clip.id.clone()).collect();
        if !drop_ids.is_empty() {
            clips.retain(|clip| !drop_ids.contains(&clip.id));
        }
        clips.extend(made);
    }
}

// ---------------------------------------------------------------------------
// Audio analysis: sync offsets + clock drift (T2515;
// `packages/core/src/multicam/audio-sync.ts`, `.../drift.ts`)
// ---------------------------------------------------------------------------
//
// Pure math on caller-supplied mono `f32` samples; no decode, no
// worker messaging, no IO (see module deviations). Web's two
// estimators and their opposite lag signs are preserved verbatim:
// [`correlate_decimated`] searches `c[d] = sum t[n + d] * r[n]` and
// returns `-(d + delta) / rate` (`audio-sync.ts:141`), while
// [`fft_block_offset`] searches the target start that contains the
// reference block and returns `lag / rate` (`drift.ts:120`).

/// `nextPow2` (`audio-sync.ts:31-35`, `drift.ts:26-30`): smallest
/// power of two `>= n` (`n <= 1` yields 1, as web).
pub fn next_pow2(n: usize) -> usize {
    let mut p = 1usize;
    while p < n {
        p *= 2;
    }
    p
}

/// JS `Math.round` (half toward +infinity), which Rust `f64::round`
/// (half away from zero) differs on for negative halves.
fn js_round(value: f64) -> f64 {
    if value.is_finite() {
        (value + 0.5).floor()
    } else {
        value
    }
}

fn bit_reversed_index(index: usize, bits: u32) -> usize {
    let mut reversed = 0usize;
    for shift in 0..bits {
        reversed = (reversed << 1) | ((index >> shift) & 1);
    }
    reversed
}

/// Radix-2 butterflies exactly as web `FFT.forward`'s inner loops
/// (`fft.ts:46-68`), on already bit-reversed inputs. `len` is a
/// power of two (callers pad to [`next_pow2`]).
fn fft_butterflies(real: &mut [f64], imag: &mut [f64]) {
    let n = real.len();
    if n <= 1 {
        return;
    }
    let half_size = n / 2;
    let mut cos_table = vec![0.0_f64; half_size];
    let mut sin_table = vec![0.0_f64; half_size];
    for (i, (cos, sin)) in cos_table.iter_mut().zip(sin_table.iter_mut()).enumerate() {
        let angle = (-2.0 * std::f64::consts::PI * i as f64) / n as f64;
        *cos = angle.cos();
        *sin = angle.sin();
    }
    let mut len = 2usize;
    while len <= n {
        let half_len = len / 2;
        let table_step = n / len;
        let mut i = 0usize;
        while i < n {
            for j in 0..half_len {
                let t_idx = j * table_step;
                let cos = cos_table[t_idx];
                let sin = sin_table[t_idx];
                let even_idx = i + j;
                let odd_idx = i + j + half_len;
                let t_real = real[odd_idx] * cos - imag[odd_idx] * sin;
                let t_imag = real[odd_idx] * sin + imag[odd_idx] * cos;
                real[odd_idx] = real[even_idx] - t_real;
                imag[odd_idx] = imag[even_idx] - t_imag;
                real[even_idx] += t_real;
                imag[even_idx] += t_imag;
            }
            i += len;
        }
        len *= 2;
    }
}

/// `(real, imag)` halves of a forward FFT.
type FftPair = (Vec<f64>, Vec<f64>);

/// Forward FFT of a power-of-two-length real input (`fft.ts:37-71`),
/// in `f64` where web uses `f32` (see module deviations).
fn fft_forward(input: &[f64]) -> FftPair {
    let n = input.len();
    let mut real = vec![0.0_f64; n];
    let mut imag = vec![0.0_f64; n];
    if n == 0 {
        return (real, imag);
    }
    let bits = n.trailing_zeros();
    for i in 0..n {
        real[bit_reversed_index(i, bits)] = input[i];
    }
    fft_butterflies(&mut real, &mut imag);
    (real, imag)
}

/// Inverse FFT (`fft.ts:73-113`): conjugate, forward-transform,
/// scale by `1 / n`; returns the real part.
fn fft_inverse(real: &[f64], imag: &[f64]) -> Vec<f64> {
    let n = real.len();
    let mut out_real = vec![0.0_f64; n];
    let mut out_imag = vec![0.0_f64; n];
    if n == 0 {
        return out_real;
    }
    let bits = n.trailing_zeros();
    for i in 0..n {
        let reversed = bit_reversed_index(i, bits);
        out_real[reversed] = real[i];
        out_imag[reversed] = -imag[i];
    }
    fft_butterflies(&mut out_real, &mut out_imag);
    for value in &mut out_real {
        *value /= n as f64;
    }
    out_real
}

/// `AudioOffsetResult` (`audio-sync.ts:25-29`): a measured offset
/// and its 0..1 confidence. Confidence 0 is web's refusal encoding
/// (silence/short/unrelated inputs can still carry a nominal
/// offset, which callers must not consume — see module docs).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOffsetResult {
    /// Shared-timeline time of the target's media time 0 (seconds).
    pub offset_seconds: f64,
    /// 0..1 peak sharpness against the rest of the correlation.
    pub confidence: f64,
}

/// `AudioOffsetOptions` (`audio-sync.ts:16-23`); `None` fields take
/// web's defaults (4000 Hz analysis rate, 120 s search, 180 s window).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOffsetOptions {
    /// Rate both signals are decimated to before correlating.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis_rate: Option<f64>,
    /// Largest |offset| searched (seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_offset_seconds: Option<f64>,
    /// Only the first this-many seconds of each signal are analysed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_seconds: Option<f64>,
}

/// Box-average decimation (anti-aliased) of the first `seconds` of
/// `samples` to `rate`, mean removed (`decimateForSync`,
/// `audio-sync.ts:38-55`). This is the windowing web's GCC-PHAT
/// path applies (no taper/Hann window is used on either analysis
/// path); `resample_at` below is the drift path's linear variant.
/// Non-positive/non-finite rates yield an empty vec.
pub fn decimate_for_sync(
    samples: &[f32],
    sample_rate: f64,
    rate: f64,
    seconds: f64,
) -> Vec<f32> {
    if !sample_rate.is_finite() || sample_rate <= 0.0 || !rate.is_finite() || rate <= 0.0 {
        return Vec::new();
    }
    let available_f = (seconds * sample_rate).floor();
    let available = if available_f.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        0usize
    } else if available_f >= samples.len() as f64 {
        samples.len()
    } else {
        available_f as usize
    };
    let out_length_f = ((available as f64 / sample_rate) * rate).floor();
    let out_length = if out_length_f.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        0usize
    } else {
        out_length_f as usize
    };
    let ratio = sample_rate / rate;
    if !ratio.is_finite() {
        return vec![0.0_f32; out_length];
    }
    let mut out = vec![0.0_f32; out_length];
    for i in 0..out_length {
        let from = (i as f64 * ratio).floor() as i64;
        let mut to = ((i + 1) as f64 * ratio).floor() as i64;
        if to > available as i64 {
            to = available as i64;
        }
        if to < from + 1 {
            to = from + 1;
        }
        let mut sum = 0.0_f64;
        let mut j = from;
        while j < to {
            sum += if j >= 0 {
                samples.get(j as usize).copied().unwrap_or(0.0) as f64
            } else {
                0.0
            };
            j += 1;
        }
        out[i] = (sum / (to - from) as f64) as f32;
    }
    if out_length > 0 {
        let mean =
            out.iter().map(|sample| *sample as f64).sum::<f64>() / out_length as f64;
        for sample in &mut out {
            *sample = (*sample as f64 - mean) as f32;
        }
    }
    out
}

/// GCC-PHAT of two signals already decimated to `rate` (mean
/// removed), searching lags within `max_lag` samples of `rate`
/// (`correlateDecimated`, `audio-sync.ts:75-142`). The returned
/// offset is `a - b`: a sound at reference media time `a` and
/// target media time `b` gives `offset_seconds = a - b`, i.e. the
/// shared time of the target's media time 0 when the reference's
/// media time 0 plays at shared time 0 — the
/// [`MulticamAngle::offset`] convention. Silence is web-faithful
/// at this layer: every correlation value is 0, the first lag
/// wins, and confidence is 0 (use [`find_audio_offset`] for the
/// refusing wrapper).
pub fn correlate_decimated(
    r: &[f32],
    t: &[f32],
    rate: f64,
    max_lag: i64,
) -> AudioOffsetResult {
    let refused = AudioOffsetResult {
        offset_seconds: 0.0,
        confidence: 0.0,
    };
    if !rate.is_finite() || rate <= 0.0 {
        return refused;
    }
    if (r.len() as f64) < rate / 10.0 || (t.len() as f64) < rate / 10.0 {
        return refused;
    }
    let size = next_pow2(r.len() + t.len());
    let mut r_padded = vec![0.0_f64; size];
    for (index, sample) in r.iter().enumerate() {
        r_padded[index] = *sample as f64;
    }
    let mut t_padded = vec![0.0_f64; size];
    for (index, sample) in t.iter().enumerate() {
        t_padded[index] = *sample as f64;
    }
    let (rs_real, rs_imag) = fft_forward(&r_padded);
    let (ts_real, ts_imag) = fft_forward(&t_padded);
    let mut real = vec![0.0_f64; size];
    let mut imag = vec![0.0_f64; size];
    let mut mags = vec![0.0_f64; size];
    let mut peak_mag = 0.0_f64;
    for i in 0..size {
        // S = T * conj(R); the inverse transform is c[d] = sum_n t[n + d] r[n].
        let re = ts_real[i] * rs_real[i] + ts_imag[i] * rs_imag[i];
        let im = ts_imag[i] * rs_real[i] - ts_real[i] * rs_imag[i];
        let mag = re.hypot(im);
        mags[i] = mag;
        if mag > peak_mag {
            peak_mag = mag;
        }
        real[i] = re;
        imag[i] = im;
    }
    // PHAT weighting, regularised so silent bins do not become noise.
    let floor = peak_mag * 1e-4 + 1e-30;
    for i in 0..size {
        let w = 1.0 / (mags[i] + floor);
        real[i] *= w;
        imag[i] *= w;
    }
    let c = fft_inverse(&real, &imag);
    let at = |d: i64| -> f64 {
        let size_i = size as i64;
        c[((d % size_i) + size_i).rem_euclid(size_i) as usize]
    };
    let lo = -max_lag.min(t.len() as i64 - 1);
    let hi = max_lag.min(r.len() as i64 - 1);
    if hi < lo {
        return refused;
    }
    let mut best_d = 0_i64;
    let mut best = f64::NEG_INFINITY;
    let mut d = lo;
    while d <= hi {
        let value = at(d);
        if value > best {
            best = value;
            best_d = d;
        }
        d += 1;
    }
    // Parabolic refinement around the peak.
    let y0 = at(best_d - 1);
    let y1 = at(best_d);
    let y2 = at(best_d + 1);
    let denom = y0 - 2.0 * y1 + y2;
    let delta = if denom < 0.0 {
        js_max(-0.5, js_min(0.5, (0.5 * (y0 - y2)) / denom))
    } else {
        0.0
    };
    // Peak-to-sidelobe ratio outside a small guard band around the peak.
    let guard = js_round(rate * 0.01) as i64;
    let stride = ((hi - lo) / 20000).max(1);
    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut count = 0_usize;
    let mut d = lo;
    while d <= hi {
        if (d - best_d).abs() > guard {
            let value = at(d);
            sum += value;
            sum_sq += value * value;
            count += 1;
        }
        d += stride;
    }
    let mean = if count > 0 {
        sum / count as f64
    } else {
        0.0
    };
    let std = if count > 0 {
        (sum_sq / count as f64 - mean * mean).max(0.0).sqrt()
    } else {
        0.0
    };
    let psr = if std > 0.0 { (best - mean) / std } else { 0.0 };
    let confidence = (psr / 14.0).clamp(0.0, 1.0);
    AudioOffsetResult {
        offset_seconds: -(best_d as f64 + delta) / rate,
        confidence,
    }
}

/// Web `findAudioOffset` (`audio-sync.ts:57-69`): decimate each
/// signal (possibly at different rates) to the analysis rate over
/// the window, then GCC-PHAT correlate. Defaults: 4000 Hz, 180 s
/// window, 120 s search. Returns web's refusal encoding
/// (confidence 0) rather than `None` — see [`find_audio_offset`].
pub fn find_audio_offset_with_options(
    reference: &[f32],
    reference_rate: f64,
    target: &[f32],
    target_rate: f64,
    options: &AudioOffsetOptions,
) -> AudioOffsetResult {
    let rate = options.analysis_rate.unwrap_or(4000.0);
    let window_seconds = options.window_seconds.unwrap_or(180.0);
    let r = decimate_for_sync(reference, reference_rate, rate, window_seconds);
    let t = decimate_for_sync(target, target_rate, rate, window_seconds);
    let max_lag = js_round(options.max_offset_seconds.unwrap_or(120.0) * rate) as i64;
    correlate_decimated(&r, &t, rate, max_lag)
}

/// Shared-rate convenience over web `findAudioOffset` (T2515
/// prescribed signature): both signals are mono samples at
/// `sample_rate`, searched within `+/-max_offset_sec`, at web's
/// default window/analysis rate. The result is the target's
/// media-0 offset (`a - b`, [`MulticamAngle::offset`] convention)
/// suitable for [`AngleSyncInput::audio_offset`] (values are
/// relative to the first angle, whose own offset is defined as 0
/// by [`compute_angle_offsets`]). Returns `None` exactly when the
/// detailed confidence is 0 — silences, sub-0.1 s analysis
/// windows, and non-finite inputs (web's confidence-0 refusal;
/// see module deviations for stricter caller-side gates).
pub fn find_audio_offset(
    reference: &[f32],
    other: &[f32],
    sample_rate: f64,
    max_offset_sec: f64,
) -> Option<f64> {
    let result = find_audio_offset_with_options(
        reference,
        sample_rate,
        other,
        sample_rate,
        &AudioOffsetOptions {
            max_offset_seconds: Some(max_offset_sec),
            ..AudioOffsetOptions::default()
        },
    );
    if result.confidence > 0.0 && result.offset_seconds.is_finite() {
        Some(result.offset_seconds)
    } else {
        None
    }
}

/// Linear-interpolation resample of one window (`resampleAt`,
/// `drift.ts:32-51`): `floor(duration * target_rate)` samples from
/// `start_time`, positions outside the signal read as 0 and the
/// final sample repeats (web `right = min(len - 1, left + 1)`).
/// Non-positive/non-finite rates yield an empty vec.
pub fn resample_at(
    samples: &[f32],
    sample_rate: f64,
    start_time: f64,
    duration: f64,
    target_rate: f64,
) -> Vec<f32> {
    if !sample_rate.is_finite()
        || sample_rate <= 0.0
        || !target_rate.is_finite()
        || target_rate <= 0.0
    {
        return Vec::new();
    }
    let length_f = (duration * target_rate).floor();
    let length = if length_f.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        0usize
    } else {
        length_f as usize
    };
    let mut result = vec![0.0_f32; length];
    if samples.is_empty() {
        return result;
    }
    for index in 0..length {
        let position = (start_time + index as f64 / target_rate) * sample_rate;
        if !position.is_finite() {
            continue;
        }
        let left_f = position.floor();
        if left_f < 0.0 || left_f >= samples.len() as f64 {
            continue;
        }
        let left = left_f as usize;
        let right = (left + 1).min(samples.len() - 1);
        let fraction = position - left_f;
        result[index] = (samples[left] as f64 * (1.0 - fraction)
            + samples[right] as f64 * fraction) as f32;
    }
    result
}

/// `removeMean` (`drift.ts:53-59`).
fn remove_mean(samples: &[f32]) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }
    let mean =
        samples.iter().map(|sample| *sample as f64).sum::<f64>() / samples.len() as f64;
    samples
        .iter()
        .map(|sample| (*sample as f64 - mean) as f32)
        .collect()
}

/// Normalised block cross-correlation via FFT convolution with the
/// reversed, mean-removed reference (`fftBlockOffset`,
/// `drift.ts:61-123`). The returned offset is the block lag in
/// seconds (`b - a` for one sound: target media time minus
/// reference media time — the opposite sign to
/// [`correlate_decimated`], preserved bug-for-bug; see module
/// deviations) and the confidence is the peak normalised score
/// clamped to 0..1 (0 for silence, where every denominator is 0).
fn fft_block_offset(
    reference: &[f32],
    target: &[f32],
    max_offset_samples: i64,
    sample_rate: f64,
) -> AudioOffsetResult {
    let refused = AudioOffsetResult {
        offset_seconds: 0.0,
        confidence: 0.0,
    };
    if reference.is_empty() || target.len() < reference.len() {
        return refused;
    }
    if !sample_rate.is_finite() || sample_rate == 0.0 {
        return refused;
    }
    let centered_reference = remove_mean(reference);
    let centered_target = remove_mean(target);
    let fft_size = next_pow2(centered_reference.len() + centered_target.len() - 1);
    let mut reversed_reference = vec![0.0_f64; fft_size];
    for index in 0..centered_reference.len() {
        reversed_reference[index] =
            centered_reference[centered_reference.len() - 1 - index] as f64;
    }
    let mut padded_target = vec![0.0_f64; fft_size];
    for (index, sample) in centered_target.iter().enumerate() {
        padded_target[index] = *sample as f64;
    }
    let (reference_real, reference_imag) = fft_forward(&reversed_reference);
    let (target_real, target_imag) = fft_forward(&padded_target);
    let mut real = vec![0.0_f64; fft_size];
    let mut imag = vec![0.0_f64; fft_size];
    for i in 0..fft_size {
        real[i] = target_real[i] * reference_real[i] - target_imag[i] * reference_imag[i];
        imag[i] = target_real[i] * reference_imag[i] + target_imag[i] * reference_real[i];
    }
    let correlation = fft_inverse(&real, &imag);
    let reference_energy: f64 = centered_reference
        .iter()
        .map(|sample| {
            let value = *sample as f64;
            value * value
        })
        .sum();
    let mut energy_prefix = vec![0.0_f64; centered_target.len() + 1];
    for (index, sample) in centered_target.iter().enumerate() {
        let value = *sample as f64;
        energy_prefix[index + 1] = energy_prefix[index] + value * value;
    }
    let mut best_lag = 0_i64;
    let mut best_score = -1.0_f64;
    let mut lag = -max_offset_samples;
    while lag <= max_offset_samples {
        let target_start = max_offset_samples + lag;
        let target_end = target_start + centered_reference.len() as i64;
        if target_start >= 0 && target_end <= centered_target.len() as i64 {
            let target_energy =
                energy_prefix[target_end as usize] - energy_prefix[target_start as usize];
            let denominator = (reference_energy * target_energy).sqrt();
            let convolution_index =
                (target_start + centered_reference.len() as i64 - 1) as usize;
            let score = if denominator > 0.0 {
                correlation[convolution_index] / denominator
            } else {
                0.0
            };
            if score > best_score {
                best_score = score;
                best_lag = lag;
            }
        }
        lag += 1;
    }
    AudioOffsetResult {
        offset_seconds: best_lag as f64 / sample_rate,
        confidence: best_score.clamp(0.0, 1.0),
    }
}

/// One block measurement (`MulticamDriftObservation`, `drift.ts:3-7`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MulticamDriftObservation {
    /// Timeline time the measurement is centred at (seconds).
    pub time_seconds: f64,
    /// Block offset at that time (web drift sign: `b - a`).
    pub offset_seconds: f64,
    /// 0..1 normalised-correlation score of the block.
    pub confidence: f64,
}

/// Linear drift model (`MulticamDriftModel`, `drift.ts:9-17`):
/// `offset(t) = intercept + seconds_per_second * t`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MulticamDriftModel {
    /// Offset at timeline time zero (seconds).
    pub intercept_seconds: f64,
    /// Additional source seconds accumulated per timeline second.
    pub seconds_per_second: f64,
    pub parts_per_million: f64,
    /// Mean confidence of the valid observations, clamped to 0..1.
    pub confidence: f64,
    /// The observations that survived the fit's validity filter.
    pub observations: Vec<MulticamDriftObservation>,
}

/// `MulticamDriftAnalysisOptions` (`drift.ts:19-24`); `None` fields
/// take web's defaults (5 s blocks every 300 s, 2 s search,
/// 400 Hz analysis rate).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MulticamDriftAnalysisOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_offset_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis_sample_rate: Option<f64>,
}

/// Confidence-weighted linear fit of observations
/// (`fitMulticamDriftModel`, `drift.ts:125-171`): non-finite or
/// zero-confidence observations are dropped; with none left the
/// model is all zeros with no observations (web's refusal shape —
/// a caller must check `confidence > 0` before consuming the
/// intercept, as `multicam-workflow.ts:214` does).
pub fn fit_multicam_drift_model(
    observations: &[MulticamDriftObservation],
) -> MulticamDriftModel {
    let valid: Vec<MulticamDriftObservation> = observations
        .iter()
        .copied()
        .filter(|entry| {
            entry.time_seconds.is_finite()
                && entry.offset_seconds.is_finite()
                && entry.confidence.is_finite()
                && entry.confidence > 0.0
        })
        .collect();
    if valid.is_empty() {
        return MulticamDriftModel {
            intercept_seconds: 0.0,
            seconds_per_second: 0.0,
            parts_per_million: 0.0,
            confidence: 0.0,
            observations: Vec::new(),
        };
    }
    let mut weight = 0.0_f64;
    let mut weighted_x = 0.0_f64;
    let mut weighted_y = 0.0_f64;
    for entry in &valid {
        weight += entry.confidence;
        weighted_x += entry.time_seconds * entry.confidence;
        weighted_y += entry.offset_seconds * entry.confidence;
    }
    let mean_x = weighted_x / weight;
    let mean_y = weighted_y / weight;
    let mut covariance = 0.0_f64;
    let mut variance = 0.0_f64;
    for entry in &valid {
        let x = entry.time_seconds - mean_x;
        covariance += entry.confidence * x * (entry.offset_seconds - mean_y);
        variance += entry.confidence * x * x;
    }
    let seconds_per_second = if variance > 0.0 {
        covariance / variance
    } else {
        0.0
    };
    let intercept_seconds = mean_y - seconds_per_second * mean_x;
    let confidence = weight / valid.len() as f64;
    MulticamDriftModel {
        intercept_seconds,
        seconds_per_second,
        parts_per_million: seconds_per_second * 1_000_000.0,
        confidence: confidence.clamp(0.0, 1.0),
        observations: valid,
    }
}

/// Model offset at a timeline time (`multicamOffsetAt`,
/// `drift.ts:173-178`).
pub fn multicam_offset_at(model: &MulticamDriftModel, timeline_time: f64) -> f64 {
    model.intercept_seconds + model.seconds_per_second * timeline_time
}

/// Source media time at a timeline time (`multicamSourceTime`,
/// `drift.ts:180-185`): `timeline_time + offset(timeline_time)`.
pub fn multicam_source_time(model: &MulticamDriftModel, timeline_time: f64) -> f64 {
    timeline_time + multicam_offset_at(model, timeline_time)
}

/// Measures block offsets with FFT cross-correlation, then fits a
/// linear clock-drift model (`analyzeMulticamDrift`,
/// `drift.ts:188-231`) — the pure core the web worker wraps
/// (`multicam-analysis-worker.ts:23`). Both signals must already
/// share `sample_rate` (web's workflow prepares them to a common
/// rate before posting to the worker,
/// `multicam-workflow.ts:170-208`; differing rates belong to
/// [`find_audio_offset_with_options`]). Option floors mirror web:
/// block `>= 1` s, interval `>= block`, search `>= 0.05` s,
/// analysis rate `>= 100` Hz. A non-positive/non-finite
/// `sample_rate` yields the zero model instead of web's
/// NaN/Infinity-duration loop (see module deviations).
pub fn analyze_multicam_drift(
    reference: &[f32],
    target: &[f32],
    sample_rate: f64,
    options: &MulticamDriftAnalysisOptions,
) -> MulticamDriftModel {
    let block_seconds = js_max(1.0, options.block_seconds.unwrap_or(5.0));
    let interval_seconds =
        js_max(block_seconds, options.interval_seconds.unwrap_or(300.0));
    let max_offset_seconds = js_max(0.05, options.max_offset_seconds.unwrap_or(2.0));
    let analysis_sample_rate = js_max(100.0, options.analysis_sample_rate.unwrap_or(400.0));
    if !sample_rate.is_finite() || sample_rate <= 0.0 {
        return fit_multicam_drift_model(&[]);
    }
    let duration = reference.len().min(target.len()) as f64 / sample_rate;
    let mut observations: Vec<MulticamDriftObservation> = Vec::new();
    let mut start_time = max_offset_seconds;
    while start_time + block_seconds + max_offset_seconds <= duration {
        let ref_block = resample_at(
            reference,
            sample_rate,
            start_time,
            block_seconds,
            analysis_sample_rate,
        );
        let target_block = resample_at(
            target,
            sample_rate,
            start_time - max_offset_seconds,
            block_seconds + max_offset_seconds * 2.0,
            analysis_sample_rate,
        );
        let measured = fft_block_offset(
            &ref_block,
            &target_block,
            js_round(max_offset_seconds * analysis_sample_rate) as i64,
            analysis_sample_rate,
        );
        observations.push(MulticamDriftObservation {
            time_seconds: start_time + block_seconds / 2.0,
            offset_seconds: measured.offset_seconds,
            confidence: measured.confidence,
        });
        start_time += interval_seconds;
    }
    fit_multicam_drift_model(&observations)
}

/// Store a drift analysis on one angle of `source` (T2524): the
/// analysis is per pair — reference angle vs the named target
/// angle, as web builds its per-angle drift record
/// (`multicam-workflow.ts:172,210`) — so `angle_id` selects the
/// angle whose clock was measured against the reference.
///
/// Sign conversion (see module deviations): the analysis lag is
/// `b - a` (target media time minus reference media time of one
/// sound, `drift.ts:119-122`), while [`MulticamAngle::offset`] is
/// `a - b`, so both stored fields are negated:
/// `drift_intercept_seconds = -intercept_seconds` and
/// `drift_seconds_per_second = -seconds_per_second` (the model's
/// `parts_per_million` is derived from the latter and not stored).
/// Afterwards [`multicam_offset_at_source`] yields the correct
/// shared->media mapping: e.g. web's fixed-lag vector (target
/// delayed 0.2 s, `drift.test.ts:37-45`) stores `-0.2`, so media
/// time at shared `t` is `t + 0.2` — the delayed angle's own clock.
///
/// `angle.offset` is left untouched: the stored drift is layered
/// on it by [`multicam_offset_at_angle`], so the caller must not
/// also fold the same intercept into `offset` (the legacy web
/// workflow does fold it, `multicam-workflow.ts:255` — see module
/// deviations). Refusals, in order: unknown angle, then an
/// analysis with non-finite intercept/slope or no usable
/// observations (`confidence <= 0`, the zero model
/// [`fit_multicam_drift_model`] returns when nothing valid was
/// measured); on refusal the source is untouched. Web has no
/// equivalent op on the Premiere source (its panel writes the
/// slope onto legacy `CameraAngle`s, `MultiCameraPanel.tsx:1044-1046`).
pub fn apply_drift_analysis(
    source: &mut MulticamSource,
    angle_id: &str,
    analysis: &MulticamDriftModel,
) -> Result<(), String> {
    let angle = source
        .angles
        .iter_mut()
        .find(|angle| angle.id == angle_id)
        .ok_or_else(|| "That angle is not part of the multicam source.".to_string())?;
    if !analysis.intercept_seconds.is_finite()
        || !analysis.seconds_per_second.is_finite()
        || !analysis.confidence.is_finite()
        || analysis.confidence <= 0.0
    {
        return Err("The drift analysis has no usable observations.".to_string());
    }
    angle.drift_intercept_seconds = -analysis.intercept_seconds;
    angle.drift_seconds_per_second = -analysis.seconds_per_second;
    Ok(())
}

// ---------------------------------------------------------------------------
// Drift display (T2880): pure formatting of the stored drift for dialogs.
// Storage and the drift-aware mappings (T2524/T2531) landed before any
// display existed; these helpers only read the stored fields.
// ---------------------------------------------------------------------------

/// One display-ready row of a drift table for a multicam dialog
/// (T2880): every numeric cell is a pre-formatted string in honest
/// units (ms / ms per second), with `—` wherever the stored value
/// (or a derived total) is non-finite. Values are the stored
/// offset-convention fields verbatim — see [`drift_table_rows`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriftTableRow {
    /// Angle display name, verbatim.
    pub angle_name: String,
    /// Stored drift intercept (`drift_intercept_seconds` × 1000).
    pub intercept_ms: String,
    /// Stored drift rate (`drift_seconds_per_second` × 1000).
    pub rate_ms_per_s: String,
    /// Stored drift correction at the end of the angle's media:
    /// `(drift_intercept_seconds +
    /// drift_seconds_per_second × duration) × 1000`.
    pub end_offset_ms: String,
}

/// Placeholder for a drift value that cannot be honestly shown
/// (non-finite stored field, non-finite duration, or a product that
/// overflowed to infinity when converted to ms): the display helpers
/// render `—` in that cell instead of `NaN`/`inf` text.
const DRIFT_UNAVAILABLE: &str = "—";

/// Format a seconds value as signed ms with one decimal, or `—`
/// when the value (or its ×1000 conversion) is non-finite. `-0.0`
/// normalises to `+0.0` (negating a zero lag in
/// [`apply_drift_analysis`] would otherwise display as `-0.0`).
fn format_drift_ms(seconds: f64) -> String {
    let ms = seconds * 1000.0;
    if !ms.is_finite() {
        return DRIFT_UNAVAILABLE.to_string();
    }
    let ms = if ms == 0.0 { 0.0 } else { ms };
    format!("{ms:+.1} ms")
}

/// [`format_drift_ms`] at ms-per-second precision: three decimals,
/// because a 50 ppm clock is 0.050 ms/s, which one decimal would
/// erase to 0.1.
fn format_drift_rate_ms_per_s(seconds_per_second: f64) -> String {
    let ms_per_s = seconds_per_second * 1000.0;
    if !ms_per_s.is_finite() {
        return DRIFT_UNAVAILABLE.to_string();
    }
    let ms_per_s = if ms_per_s == 0.0 { 0.0 } else { ms_per_s };
    format!("{ms_per_s:+.3} ms/s")
}

/// Stored drift correction at the end of `angle`'s media (seconds):
/// `drift_intercept_seconds + drift_seconds_per_second × duration`,
/// i.e. the correction [`multicam_offset_at_angle`] adds at shared
/// time `angle.duration`.
fn drift_end_seconds(angle: &MulticamAngle) -> f64 {
    angle.drift_intercept_seconds + angle.drift_seconds_per_second * angle.duration
}

/// One-line drift summary for one angle (T2880), e.g. for a 3600 s
/// angle storing intercept −0.1 s and slope −50 ppm:
/// `"Cam 2: -100.0 ms at start, -0.050 ms/s, -280.0 ms at end"`.
///
/// Sign convention: the values are the angle's *stored* fields,
/// verbatim — the offset convention (`a − b`) that
/// [`apply_drift_analysis`] stores by negating the analysis lag
/// (`b − a`, `drift.ts:119-122`; see the module deviations). No
/// second negation happens here, so a target the analysis measured
/// lagging the reference by +0.1 s growing +50 ppm (lag +0.28 s at
/// 3600 s) displays `-100.0 ms` / `-0.050 ms/s` / `-280.0 ms`: the
/// correction its effective offset carries at those shared times
/// (see [`multicam_offset_at_angle`]). "At start" is the intercept
/// (the correction at shared time 0); "at end" is
/// `intercept + slope × duration` (see `drift_end_seconds` —
/// `duration` is the angle's media duration in seconds). Each
/// component separately renders as `—` when its value is
/// non-finite (including a ×1000 conversion that overflowed, or a
/// non-finite `duration` poisoning the end total).
pub fn format_drift_summary(angle: &MulticamAngle) -> String {
    format!(
        "{}: {} at start, {}, {} at end",
        angle.name,
        format_drift_ms(angle.drift_intercept_seconds),
        format_drift_rate_ms_per_s(angle.drift_seconds_per_second),
        format_drift_ms(drift_end_seconds(angle)),
    )
}

/// The angle with the worst stored drift (T2880): the largest
/// absolute drift correction the angle reaches during its media.
/// The correction is linear in shared time, so its extremes on
/// `[0, duration]` are the endpoints — the metric is
/// `max(|intercept|, |intercept + slope × duration|)` in seconds.
/// An angle whose correction cancels by the end (large intercept,
/// opposing slope) therefore still ranks by its starting peak.
///
/// Ordering rules (pinned by tests): a strictly greater metric
/// replaces the incumbent, so ties resolve to the earliest angle
/// in the slice (an all-zero-drift slice yields its first angle —
/// callers that want no highlight there can compare the returned
/// angle's stored fields themselves); angles with a non-finite
/// intercept, slope, duration, or end total are skipped rather
/// than ranked, since no honest ordering exists for them. `None`
/// for an empty slice or when every angle is skipped.
pub fn worst_drift_angle<'a>(angles: &'a [MulticamAngle]) -> Option<&'a MulticamAngle> {
    let mut best: Option<(&MulticamAngle, f64)> = None;
    for angle in angles {
        if !angle.drift_intercept_seconds.is_finite()
            || !angle.drift_seconds_per_second.is_finite()
            || !angle.duration.is_finite()
        {
            continue;
        }
        let metric = angle
            .drift_intercept_seconds
            .abs()
            .max(drift_end_seconds(angle).abs());
        if !metric.is_finite() {
            continue;
        }
        let wins = match best {
            None => true,
            Some((_, current)) => metric > current,
        };
        if wins {
            best = Some((angle, metric));
        }
    }
    best.map(|(angle, _)| angle)
}

/// Display rows for a multicam drift table (T2880), one per angle
/// in slice order (empty slice → no rows). Sign and units follow
/// [`format_drift_summary`]: stored offset-convention values, ms
/// for the intercept and end total, ms per shared second for the
/// rate, each cell `—` when its value is non-finite.
pub fn drift_table_rows(angles: &[MulticamAngle]) -> Vec<DriftTableRow> {
    angles
        .iter()
        .map(|angle| DriftTableRow {
            angle_name: angle.name.clone(),
            intercept_ms: format_drift_ms(angle.drift_intercept_seconds),
            rate_ms_per_s: format_drift_rate_ms_per_s(angle.drift_seconds_per_second),
            end_offset_ms: format_drift_ms(drift_end_seconds(angle)),
        })
        .collect()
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
            drift_intercept_seconds: 0.0,
            drift_seconds_per_second: 0.0,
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
            track_kind: "video".into(),
            track_name: "Video 1".into(),
            media_id: media_id.into(),
            start_time,
            duration: out_point - in_point,
            in_point,
            out_point,
            volume: 1.0,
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
        let b = AngleSyncInput {
            audio_offset: Some(-2.0),
            ..AngleSyncInput::new("b")
        };
        let c = AngleSyncInput {
            audio_offset: Some(1.0),
            ..AngleSyncInput::new("c")
        };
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
        let a = AngleSyncInput {
            timecode: Some(3600.0),
            ..AngleSyncInput::new("a")
        };
        let b = AngleSyncInput {
            timecode: Some(3602.5),
            ..AngleSyncInput::new("b")
        };
        assert_eq!(
            offsets(&compute_angle_offsets(MulticamSyncMethod::Timecode, &[a, b]).unwrap()),
            vec![0.0, 2.5]
        );

        let a = AngleSyncInput {
            in_point: Some(1.0),
            ..AngleSyncInput::new("a")
        };
        let b = AngleSyncInput {
            in_point: Some(4.0),
            ..AngleSyncInput::new("b")
        };
        assert_eq!(
            offsets(&compute_angle_offsets(MulticamSyncMethod::InPoints, &[a, b]).unwrap()),
            vec![3.0, 0.0]
        );

        let a = AngleSyncInput {
            marker: Some(5.0),
            ..AngleSyncInput::new("a")
        };
        let b = AngleSyncInput {
            marker: Some(2.0),
            ..AngleSyncInput::new("b")
        };
        assert_eq!(
            offsets(&compute_angle_offsets(MulticamSyncMethod::Markers, &[a, b]).unwrap()),
            vec![0.0, 3.0]
        );
    }

    #[test]
    fn compute_offsets_explains_missing_evidence() {
        let a = AngleSyncInput {
            timecode: Some(1.0),
            ..AngleSyncInput::new("a")
        };
        let result = compute_angle_offsets(
            MulticamSyncMethod::Timecode,
            &[a, AngleSyncInput::new("b")],
        );
        assert_eq!(
            result.unwrap_err(),
            "Angle 2 has no start timecode.".to_string()
        );
        let b = AngleSyncInput {
            marker: Some(1.0),
            ..AngleSyncInput::new("b")
        };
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
        let mut clip = PlainClip {
            duration: 18.5,
            ..tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 2.0)
        };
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

        let mut locked = PlainClip {
            track_locked: true,
            ..tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0)
        };
        assert_eq!(
            switch_clip_to_angle(&mut locked, &[take1()], "a2").unwrap_err(),
            "Unlock the track before switching its angle.".to_string()
        );

        let mut plain = PlainClip {
            metadata: None,
            ..tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0)
        };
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

    // --- drift-aware switch (T2531) ---

    #[test]
    fn switch_drift_aware_sloped_target_shifts_both_endpoints() {
        // A (a1) drift-free -> B (a3) stored slope -50 ppm (web lag
        // +50 ppm negated by `apply_drift_analysis`, T2524), offset
        // 0.5. Shared 1000/1018.5 map to B media 999.55/1018.050925,
        // not the constant-offset 999.5/1018.0.
        let mut source = take1();
        source.angles[2].duration = 4000.0;
        source.angles[2].drift_seconds_per_second = -0.00005;
        let sources = vec![source];
        let expected_in = media_time_at_angle(
            &sources[0].angles[2],
            shared_time_at_angle(&sources[0].angles[0], 1000.0),
        );
        let expected_out = media_time_at_angle(
            &sources[0].angles[2],
            shared_time_at_angle(&sources[0].angles[0], 1018.5),
        );
        assert!((expected_in - 999.55).abs() < 1e-9, "got {expected_in}");
        assert!((expected_out - 1018.050925).abs() < 1e-9, "got {expected_out}");

        let mut clip = tagged_clip("c1", "cam1", "a1", 1000.0, 1018.5, 0.0);
        assert!(switch_clip_to_angle(&mut clip, &sources, "a3").unwrap());
        assert_eq!(clip.media_id, "cam3");
        assert!((clip.in_point - expected_in).abs() < 1e-9);
        assert!((clip.out_point - expected_out).abs() < 1e-9);
        assert!((clip.in_point - 999.5).abs() > 0.01);
        assert!((clip.out_point - 1018.0).abs() > 0.01);
        // Timeline duration preserved (web spreads the clip); the
        // media span rescales by (1 - slope_B) = 1.00005 here.
        assert_eq!(clip.duration, 18.5);
        assert!(((clip.out_point - clip.in_point) - 18.5 * 1.00005).abs() < 1e-9);
        // Both shared endpoints survive the round-trip to B's clock.
        let to = &sources[0].angles[2];
        assert!((shared_time_at_angle(to, clip.in_point) - 1000.0).abs() < 1e-9);
        assert!((shared_time_at_angle(to, clip.out_point) - 1018.5).abs() < 1e-9);
        let tag = clip_multicam_tag(clip.metadata.as_ref().unwrap()).unwrap();
        assert_eq!(tag.angle_id, "a3");
    }

    #[test]
    fn switch_drift_aware_sloped_source_to_clean_target() {
        // A (a1) carries the -50 ppm stored slope, B (a3) is
        // drift-free: the shared span comes from A's sloped clock,
        // so B's media span is 18.5 / 1.00005, not 18.5.
        let mut source = take1();
        source.angles[0].duration = 4000.0;
        source.angles[0].drift_seconds_per_second = -0.00005;
        source.angles[2].duration = 4000.0;
        let sources = vec![source];
        let expected_in = media_time_at_angle(
            &sources[0].angles[2],
            shared_time_at_angle(&sources[0].angles[0], 1000.0),
        );
        let expected_out = media_time_at_angle(
            &sources[0].angles[2],
            shared_time_at_angle(&sources[0].angles[0], 1018.5),
        );
        assert!((expected_in - 999.4500024998749).abs() < 1e-9, "got {expected_in}");

        let mut clip = tagged_clip("c1", "cam1", "a1", 1000.0, 1018.5, 0.0);
        assert!(switch_clip_to_angle(&mut clip, &sources, "a3").unwrap());
        assert!((clip.in_point - expected_in).abs() < 1e-9);
        assert!((clip.out_point - expected_out).abs() < 1e-9);
        assert!((clip.in_point - 999.5).abs() > 0.04);
        assert_eq!(clip.duration, 18.5);
        assert!(((clip.out_point - clip.in_point) - 18.5 / 1.00005).abs() < 1e-9);
    }

    #[test]
    fn switch_zero_drift_fast_path_matches_constant_offset_exactly() {
        // Both angles drift-free: the drift-aware fn and the legacy
        // signature both reproduce the pre-T2531 numbers exactly.
        let source = take1();
        let from = &source.angles[0];
        let to = &source.angles[2];
        let expected = SwitchedMedia {
            media_id: "cam3".to_string(),
            in_point: 1.0,
            out_point: 19.5,
        };
        assert_eq!(
            switch_angle_media_drift_aware(1.5, 20.0, from, to).unwrap(),
            expected
        );
        assert_eq!(switch_angle_media(1.5, 20.0, from.offset, to).unwrap(), expected);
        // The legacy signature's target-drift half agrees exactly
        // with the both-angles fn when the source is drift-free.
        let drifted_to = MulticamAngle {
            duration: 4000.0,
            drift_intercept_seconds: -0.1,
            drift_seconds_per_second: -0.00005,
            ..to.clone()
        };
        assert_eq!(
            switch_angle_media(1000.0, 1018.5, from.offset, &drifted_to).unwrap(),
            switch_angle_media_drift_aware(1000.0, 1018.5, from, &drifted_to).unwrap()
        );
    }

    #[test]
    fn switch_drift_aware_refuses_when_mapped_out_exceeds_footage() {
        // Constant-offset out would be 1018.0 (fits the 1018.02 s
        // target); the drift-mapped out 1018.050925 does not, so
        // web's refusal fires and the clip is untouched.
        let mut source = take1();
        source.angles[2].duration = 1018.02;
        source.angles[2].drift_seconds_per_second = -0.00005;
        let sources = vec![source];
        let mut clip = tagged_clip("c1", "cam1", "a1", 1000.0, 1018.5, 0.0);
        assert_eq!(
            switch_clip_to_angle(&mut clip, &sources, "a3").unwrap_err(),
            "Cam 3 has no footage for this part of the shot.".to_string()
        );
        assert_eq!(clip.in_point, 1000.0);
        assert_eq!(clip.out_point, 1018.5);
        assert_eq!(clip.media_id, "cam1");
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
        let lower = PlainClip {
            track_index: 1,
            ..tagged_clip("lower", "cam1", "a1", 1.5, 11.5, 0.0)
        };
        let upper = PlainClip {
            track_index: 0,
            ..tagged_clip("upper", "cam2", "a2", 0.0, 10.0, 0.0)
        };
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
        let mut clip = PlainClip {
            metadata: Some(json!({
                "multicam": { "sourceId": "mcsrc_1", "angleId": "a1" },
                "multicamAudio": "mcsrc_1",
                "other": 7
            })),
            ..tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0)
        };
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
        let audio = PlainClip {
            metadata: Some(json!({ "multicamAudio": "mcsrc_1" })),
            ..tagged_clip("au", "cam3", "a3", 1.0, 6.0, 0.0)
        };
        let mut clips = vec![tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0), audio];
        assert_eq!(flatten_multicam_clips(&mut clips, None).unwrap(), 2);
        assert!(list_multicam_clips(&clips, &sources, None).is_empty());
        assert_eq!(clips[1].metadata, None);
        assert_eq!(
            flatten_multicam_clips(&mut clips, None).unwrap_err(),
            "There are no multicam clips to flatten.".to_string()
        );

        let locked = PlainClip {
            track_locked: true,
            ..tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0)
        };
        let mut clips = vec![locked];
        let before = clips.clone();
        assert_eq!(
            flatten_multicam_clips(&mut clips, None).unwrap_err(),
            "Unlock the multicam track before flattening.".to_string()
        );
        assert_eq!(clips, before);
    }

    // --- create source (source.ts:227-270, source.test.ts:41-55,79-86) ---

    fn plain_media(id: &str, duration: f64) -> PlainMedia {
        PlainMedia {
            id: id.into(),
            name: format!("{id}.mp4"),
            is_video: true,
            duration,
        }
    }

    fn media_library() -> Vec<PlainMedia> {
        vec![plain_media("cam1", 20.0), plain_media("cam2", 20.0), plain_media("cam3", 20.0)]
    }

    fn new_angle(id: &str, media_id: &str, offset: f64) -> NewMulticamAngle {
        NewMulticamAngle {
            id: id.into(),
            media_id: media_id.into(),
            name: None,
            offset,
            extra: BTreeMap::new(),
        }
    }

    /// The `withSource` fixture (source.test.ts:42-55): cam2 started
    /// 1.5 s after cam1, cam3 0.5 s after.
    fn created_take1() -> MulticamSource {
        let options = CreateMulticamSourceOptions {
            name: Some("Take 1".to_string()),
            ..CreateMulticamSourceOptions::new(
                "audio",
                vec![
                    new_angle("a1", "cam1", 0.0),
                    new_angle("a2", "cam2", 1.5),
                    new_angle("a3", "cam3", 0.5),
                ],
            )
        };
        create_multicam_source(&media_library(), &[], &options, "mcsrc_1", 1).unwrap()
    }

    /// `(id, name, media_id, offset, duration, color)` of one angle.
    type AngleSummaryRow<'a> = (&'a str, &'a str, &'a str, f64, f64, &'a str);

    #[test]
    fn create_builds_source_like_with_source_fixture() {
        let source = created_take1();
        assert_eq!(source.id, "mcsrc_1");
        assert_eq!(source.name, "Take 1");
        assert_eq!(source.sync_method, "audio");
        assert_eq!(source.confidence, None);
        assert_eq!(source.audio, MulticamAudioMode::Follow);
        assert_eq!(source.created_at, 1);
        let summary: Vec<AngleSummaryRow> = source
            .angles
            .iter()
            .map(|a| (a.id.as_str(), a.name.as_str(), a.media_id.as_str(), a.offset, a.duration, a.color.as_str()))
            .collect();
        // Default angle names strip the media extension (source.ts:242);
        // colours cycle MULTICAM_ANGLE_COLORS by index (:246).
        assert_eq!(
            summary,
            vec![
                ("a1", "cam1", "cam1", 0.0, 20.0, "#ef4444"),
                ("a2", "cam2", "cam2", 1.5, 20.0, "#f97316"),
                ("a3", "cam3", "cam3", 0.5, 20.0, "#eab308"),
            ]
        );
    }

    #[test]
    fn create_validates_the_angle_set() {
        // source.test.ts:80-86 (asserting web's exact messages).
        let one = CreateMulticamSourceOptions::new("manual", vec![new_angle("a1", "cam1", 0.0)]);
        assert_eq!(
            create_multicam_source(&media_library(), &[], &one, "s", 0).unwrap_err(),
            "A multi-camera source needs at least two angles.".to_string()
        );
        let duplicate = CreateMulticamSourceOptions::new(
            "manual",
            vec![new_angle("a1", "cam1", 0.0), new_angle("a2", "cam1", 0.0)],
        );
        assert_eq!(
            create_multicam_source(&media_library(), &[], &duplicate, "s", 0).unwrap_err(),
            "cam1.mp4 is used for two angles.".to_string()
        );
        let missing = CreateMulticamSourceOptions::new(
            "manual",
            vec![new_angle("a1", "cam1", 0.0), new_angle("a2", "nope", 0.0)],
        );
        assert_eq!(
            create_multicam_source(&media_library(), &[], &missing, "s", 0).unwrap_err(),
            "Angle 2: its media is missing.".to_string()
        );
        // No overlap: second angle starts after the first ends.
        let disjoint = CreateMulticamSourceOptions::new(
            "manual",
            vec![new_angle("a1", "cam1", 0.0), new_angle("a2", "cam2", 25.0)],
        );
        assert_eq!(
            create_multicam_source(&media_library(), &[], &disjoint, "s", 0).unwrap_err(),
            "The synced angles do not overlap in time.".to_string()
        );
        // Remaining creation refusals (source.ts:229,235,237,238).
        let ten = CreateMulticamSourceOptions::new(
            "manual",
            (0..10).map(|i| new_angle(&format!("a{i}"), "cam1", 0.0)).collect(),
        );
        assert_eq!(
            create_multicam_source(&media_library(), &[], &ten, "s", 0).unwrap_err(),
            "A multi-camera source supports at most 9 angles (one per number key).".to_string()
        );
        let mut not_video = media_library();
        not_video[1].is_video = false;
        let pair = CreateMulticamSourceOptions::new(
            "manual",
            vec![new_angle("a1", "cam1", 0.0), new_angle("a2", "cam2", 0.0)],
        );
        assert_eq!(
            create_multicam_source(&not_video, &[], &pair, "s", 0).unwrap_err(),
            "Angle 2 (cam2.mp4) is not a video clip.".to_string()
        );
        let nan_offset = CreateMulticamSourceOptions::new(
            "manual",
            vec![new_angle("a1", "cam1", 0.0), new_angle("a2", "cam2", f64::NAN)],
        );
        assert_eq!(
            create_multicam_source(&media_library(), &[], &nan_offset, "s", 0).unwrap_err(),
            "Angle 2 has an invalid sync offset.".to_string()
        );
        let mut no_duration = media_library();
        no_duration[1].duration = 0.0;
        assert_eq!(
            create_multicam_source(&no_duration, &[], &pair, "s", 0).unwrap_err(),
            "cam2.mp4 has no known duration.".to_string()
        );
    }

    #[test]
    fn create_defaults_fixed_audio_by_media_and_confidence() {
        let angles = || {
            vec![
                new_angle("a1", "cam1", 0.0),
                new_angle("a2", "cam2", 0.0),
                new_angle("a3", "cam3", 0.0),
            ]
        };
        // Default source name counts existing sources (source.ts:251);
        // a blank name falls back the same way.
        let unnamed = CreateMulticamSourceOptions::new("manual", angles());
        let source = create_multicam_source(&media_library(), &[take1()], &unnamed, "s", 0).unwrap();
        assert_eq!(source.name, "Multicam 2");
        let blank = CreateMulticamSourceOptions {
            name: Some("  ".to_string()),
            ..unnamed.clone()
        };
        let source = create_multicam_source(&media_library(), &[], &blank, "s", 0).unwrap();
        assert_eq!(source.name, "Multicam 1");

        // Fixed audio angle is the chosen media, not always angle 1
        // (source.test.ts:160-169); explicit angle names are trimmed.
        let mut fixed = CreateMulticamSourceOptions::new("manual", angles());
        fixed.angles[1].name = Some("  Wide  ".to_string());
        fixed.audio = Some(NewMulticamAudioMode::Fixed {
            media_id: "cam3".to_string(),
        });
        fixed.confidence = Some(vec![1.0, 0.5]);
        let source = create_multicam_source(&media_library(), &[], &fixed, "s", 0).unwrap();
        assert_eq!(
            source.audio,
            MulticamAudioMode::Fixed {
                angle_id: "a3".to_string()
            }
        );
        assert_eq!(source.angles[1].name, "Wide");
        // Short confidence arrays pad with 0 (source.ts:258).
        assert_eq!(
            source.confidence,
            Some(BTreeMap::from([
                ("a1".to_string(), 1.0),
                ("a2".to_string(), 0.5),
                ("a3".to_string(), 0.0),
            ]))
        );

        // A fixed media that is not an angle falls back to angle 1
        // in web too (`?? angles[0]`, source.ts:255).
        let stray = CreateMulticamSourceOptions {
            audio: Some(NewMulticamAudioMode::Fixed {
                media_id: "nope".to_string(),
            }),
            ..fixed.clone()
        };
        let source = create_multicam_source(&media_library(), &[], &stray, "s", 0).unwrap();
        assert_eq!(
            source.audio,
            MulticamAudioMode::Fixed {
                angle_id: "a1".to_string()
            }
        );
    }

    #[test]
    fn create_from_computed_offsets_like_the_dialog() {
        // Dialog flow (MulticamSourceDialog.tsx:122,152-155):
        // computeAngleOffsets feeds the creation angles' offsets.
        let b = AngleSyncInput {
            audio_offset: Some(-2.0),
            ..AngleSyncInput::new("cam2")
        };
        let c = AngleSyncInput {
            audio_offset: Some(1.0),
            ..AngleSyncInput::new("cam3")
        };
        let computed = compute_angle_offsets(
            MulticamSyncMethod::Audio,
            &[AngleSyncInput::new("cam1"), b, c],
        )
        .unwrap();
        let angles = computed
            .iter()
            .zip(["a1", "a2", "a3"])
            .map(|(offset, id)| new_angle(id, &offset.angle_id, offset.offset_sec))
            .collect();
        let options = CreateMulticamSourceOptions {
            confidence: Some(vec![1.0, 0.9, 0.8]),
            ..CreateMulticamSourceOptions::new("audio", angles)
        };
        let source = create_multicam_source(&media_library(), &[], &options, "s", 0).unwrap();
        assert_eq!(
            source.angles.iter().map(|a| a.offset).collect::<Vec<_>>(),
            vec![2.0, 0.0, 3.0]
        );
        assert_eq!(multicam_common_range(&source.angles), Some(CommonRange { start: 3.0, end: 20.0 }));
    }

    // --- setMulticamAngleOffsets (source.ts:273-280; no web test) ---

    #[test]
    fn set_offsets_replaces_named_angles_and_guards_use() {
        let sources = vec![take1()];
        assert_eq!(
            set_multicam_angle_offsets(&sources, "gone", &BTreeMap::new(), &[]).unwrap_err(),
            "That multi-camera source no longer exists.".to_string()
        );
        let clips = vec![tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0)];
        assert_eq!(
            set_multicam_angle_offsets(&sources, "mcsrc_1", &BTreeMap::new(), &clips).unwrap_err(),
            "Flatten or delete the clips that use this source before changing its sync.".to_string()
        );
        let disjoint = BTreeMap::from([("a1".to_string(), 100.0)]);
        assert_eq!(
            set_multicam_angle_offsets(&sources, "mcsrc_1", &disjoint, &[]).unwrap_err(),
            "The synced angles do not overlap in time.".to_string()
        );
        assert_eq!(sources[0].angles[0].offset, 0.0);

        let offsets = BTreeMap::from([("a2".to_string(), 2.5), ("unknown".to_string(), 9.0)]);
        let updated = set_multicam_angle_offsets(&sources, "mcsrc_1", &offsets, &[]).unwrap();
        assert_eq!(
            updated.angles.iter().map(|a| a.offset).collect::<Vec<_>>(),
            vec![0.0, 2.5, 0.5]
        );
        assert_eq!(updated.angles.len(), 3);
        assert_eq!(updated.id, "mcsrc_1");
    }

    // --- insertMulticamClip core (source.ts:304-367, source.test.ts:95-107,175-182) ---

    fn insert_options(
        source_id: &str,
        start_time: f64,
        angle_id: Option<&str>,
    ) -> InsertMulticamClipOptions {
        InsertMulticamClipOptions {
            source_id: source_id.to_string(),
            start_time,
            angle_id: angle_id.map(str::to_string),
            shared_start: None,
            shared_end: None,
        }
    }

    fn target_track(locked: bool) -> InsertTargetTrack {
        InsertTargetTrack {
            track_id: "track1".to_string(),
            track_index: 0,
            track_locked: locked,
            track_kind: "video".to_string(),
            track_name: "Video 1".to_string(),
        }
    }

    #[test]
    fn insert_places_one_clip_whose_frames_line_up_on_every_angle() {
        let source = created_take1();
        // source.test.ts:95-107: angle 2 at shared 1.5 is its media time 0.
        let clip = insert_multicam_clip(
            &[source.clone()],
            &insert_options("mcsrc_1", 0.0, Some("a2")),
            30.0,
            "clip1",
            &target_track(false),
        )
        .unwrap();
        assert_eq!(clip.id, "clip1");
        assert_eq!(clip.media_id, "cam2");
        assert!(clip.in_point.abs() < 1e-9);
        assert_eq!(clip.duration, 18.5);
        assert_eq!(clip.out_point, 18.5);
        assert_eq!(clip.start_time, 0.0);
        assert_eq!(clip.track_id, "track1");
        let clips = [clip];
        let sources = [source];
        let refs = list_multicam_clips(&clips, &sources, None);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].angle.id, "a2");
    }

    #[test]
    fn insert_at_time_shared_range_snap_and_fps_fallback() {
        let sources = vec![created_take1()];
        // source.test.ts:111: placed at timeline 2 on angle 1, the
        // first shared moment is 1.5 so inPoint is 1.5.
        let clip = insert_multicam_clip(
            &sources,
            &insert_options("mcsrc_1", 2.0, Some("a1")),
            30.0,
            "c",
            &target_track(false),
        )
        .unwrap();
        assert_eq!(clip.in_point, 1.5);
        assert_eq!(clip.start_time, 2.0);

        // Sub-frame start times snap to the frame grid (source.ts:286,317).
        let clip = insert_multicam_clip(
            &sources,
            &insert_options("mcsrc_1", 2.004, None),
            30.0,
            "c",
            &target_track(false),
        )
        .unwrap();
        assert_eq!(clip.start_time, 2.0);
        assert_eq!(clip.media_id, "cam1");

        // Explicit shared range clamps into the common range.
        let options = InsertMulticamClipOptions {
            shared_start: Some(3.0),
            shared_end: Some(5.0),
            ..insert_options("mcsrc_1", 0.0, Some("a1"))
        };
        let clip = insert_multicam_clip(&sources, &options, 30.0, "c", &target_track(false)).unwrap();
        assert_eq!(clip.in_point, 3.0);
        assert_eq!(clip.duration, 2.0);
        assert_eq!(clip.out_point, 5.0);

        // frameRate <= 0 falls back to 30 fps (source.ts:311).
        let clip = insert_multicam_clip(
            &sources,
            &insert_options("mcsrc_1", 0.0, Some("a2")),
            0.0,
            "c",
            &target_track(false),
        )
        .unwrap();
        assert_eq!(clip.duration, 18.5);
    }

    #[test]
    fn insert_refusals_carry_web_messages() {
        let sources = vec![created_take1()];
        let track = target_track(false);
        assert_eq!(
            insert_multicam_clip(&sources, &insert_options("gone", 0.0, None), 30.0, "c", &track)
                .unwrap_err(),
            "That multi-camera source no longer exists.".to_string()
        );
        assert_eq!(
            insert_multicam_clip(&sources, &insert_options("mcsrc_1", 0.0, Some("zz")), 30.0, "c", &track)
                .unwrap_err(),
            "That angle is not part of the source.".to_string()
        );
        let beyond = InsertMulticamClipOptions {
            shared_start: Some(25.0),
            ..insert_options("mcsrc_1", 0.0, None)
        };
        assert_eq!(
            insert_multicam_clip(&sources, &beyond, 30.0, "c", &track).unwrap_err(),
            "There is no footage shared by every angle in that range.".to_string()
        );
        // source.test.ts:177-178: NaN/Infinity start times never write clips.
        for start_time in [f64::NAN, f64::INFINITY] {
            assert_eq!(
                insert_multicam_clip(&sources, &insert_options("mcsrc_1", start_time, None), 30.0, "c", &track)
                    .unwrap_err(),
                "The start time is not a number.".to_string()
            );
        }
        assert_eq!(
            insert_multicam_clip(
                &sources,
                &insert_options("mcsrc_1", 0.0, None),
                30.0,
                "c",
                &target_track(true)
            )
            .unwrap_err(),
            "Unlock the target track first.".to_string()
        );
    }

    // --- drift-aware insert (T2531) ---

    #[test]
    fn insert_zero_drift_fast_path_matches_web_formulas_exactly() {
        // No angle carries drift: web's constant-offset numbers
        // (`source.ts:312-315,345,353`) reproduced exactly.
        let sources = vec![created_take1()];
        assert_eq!(
            multicam_common_range(&sources[0].angles),
            Some(CommonRange {
                start: 1.5,
                end: 20.0
            })
        );
        let clip = insert_multicam_clip(
            &sources,
            &insert_options("mcsrc_1", 0.0, Some("a2")),
            30.0,
            "c",
            &target_track(false),
        )
        .unwrap();
        assert_eq!(clip.in_point, 1.5 - 1.5);
        assert_eq!(clip.duration, 18.5);
        assert_eq!(clip.out_point, clip.in_point + clip.duration);
    }

    #[test]
    fn insert_drift_aware_range_in_out_from_primitives() {
        // a2 carries stored intercept -0.1 / slope -50 ppm: its
        // shared coverage starts at 1.4 / 1.00005 instead of the
        // constant 1.5, moving the common-range start.
        let mut source = created_take1();
        source.angles[1].drift_intercept_seconds = -0.1;
        source.angles[1].drift_seconds_per_second = -0.00005;
        let sources = vec![source];
        let angle = &sources[0].angles[1];
        let range = multicam_common_range(&sources[0].angles).unwrap();
        assert_eq!(range.start, shared_time_at_angle(angle, 0.0));
        assert!((range.start - 1.3999300034998248).abs() < 1e-9, "got {}", range.start);
        assert!((range.start - 1.5).abs() > 0.09);
        assert_eq!(range.end, 20.0);

        let expected_duration = ((range.end - range.start) * 30.0 + 1e-6).floor() / 30.0;
        let expected_in = media_time_at_angle(angle, range.start);
        let expected_out = media_time_at_angle(angle, range.start + expected_duration);
        let clip = insert_multicam_clip(
            &sources,
            &insert_options("mcsrc_1", 0.0, Some("a2")),
            30.0,
            "c",
            &target_track(false),
        )
        .unwrap();
        assert_eq!(clip.media_id, "cam2");
        assert_eq!(clip.duration, expected_duration);
        assert!((clip.duration - 18.6).abs() < 1e-12, "got {}", clip.duration);
        assert!((clip.in_point - expected_in).abs() < 1e-9);
        assert!(clip.in_point.abs() < 1e-9);
        assert!((clip.out_point - expected_out).abs() < 1e-9);
        assert!((clip.out_point - 18.60093).abs() < 1e-9, "got {}", clip.out_point);
        // Media span rescales by (1 - slope); timeline duration
        // stays the frame-floored shared span (web `:351`).
        assert!((clip.out_point - (clip.in_point + clip.duration)).abs() > 0.0005);
    }

    #[test]
    fn insert_drifted_angle_clamps_to_drift_aware_range_then_refuses() {
        // a2's stored intercept -10 moves its shared coverage to
        // [-8.5, 11.5] (constant-offset coverage would be
        // [1.5, 21.5]); the drift-aware common range is therefore
        // [0.5, 11.5], not [1.5, 20].
        let mut source = created_take1();
        source.angles[1].drift_intercept_seconds = -10.0;
        let sources = vec![source];
        assert_eq!(
            multicam_common_range(&sources[0].angles),
            Some(CommonRange {
                start: 0.5,
                end: 11.5
            })
        );
        // Clamp, per web: requested 3..19 places 3..11.5 on a2.
        let options = InsertMulticamClipOptions {
            shared_start: Some(3.0),
            shared_end: Some(19.0),
            ..insert_options("mcsrc_1", 0.0, Some("a2"))
        };
        let clip = insert_multicam_clip(&sources, &options, 30.0, "c", &target_track(false))
            .unwrap();
        assert_eq!(clip.duration, 8.5);
        assert_eq!(clip.in_point, 11.5);
        assert_eq!(clip.out_point, 20.0);
        // A drift-free chosen angle keeps web's in/out formulas
        // over the same drift-aware range.
        let clean = InsertMulticamClipOptions {
            shared_start: Some(3.0),
            shared_end: Some(19.0),
            ..insert_options("mcsrc_1", 0.0, Some("a1"))
        };
        let clip = insert_multicam_clip(&sources, &clean, 30.0, "c", &target_track(false))
            .unwrap();
        assert_eq!(clip.in_point, 3.0);
        assert_eq!(clip.out_point, 11.5);
        assert_eq!(clip.duration, 8.5);
        // Refuse, per web: a start past the drift-aware end leaves
        // no shared footage, though the constant range would place it.
        let beyond = InsertMulticamClipOptions {
            shared_start: Some(12.0),
            shared_end: Some(19.0),
            ..insert_options("mcsrc_1", 0.0, Some("a2"))
        };
        assert_eq!(
            insert_multicam_clip(&sources, &beyond, 30.0, "c", &target_track(false))
                .unwrap_err(),
            "There is no footage shared by every angle in that range.".to_string()
        );
    }

    // --- recordMulticamCuts core (source.ts:450-491, source.test.ts:123-183) ---

    /// One angle-1 multicam clip at timeline 0 (shared 1.5, 18.5 s),
    /// as placed in `source.test.ts:124-125`.
    fn placed_take1() -> Vec<PlainClip> {
        vec![
            insert_multicam_clip(
                &[created_take1()],
                &insert_options("mcsrc_1", 0.0, Some("a1")),
                30.0,
                "c1",
                &target_track(false),
            )
            .unwrap(),
        ]
    }

    fn record_options(
        cuts: &[(f64, &str)],
        end_time: f64,
        source_id: Option<&str>,
    ) -> RecordMulticamCutsOptions {
        RecordMulticamCutsOptions {
            cuts: cuts
                .iter()
                .map(|&(time, angle_id)| MulticamCut {
                    time,
                    angle_id: angle_id.to_string(),
                })
                .collect(),
            end_time,
            source_id: source_id.map(str::to_string),
        }
    }

    fn split_id_gen() -> impl FnMut() -> String {
        let mut n = 0usize;
        move || {
            n += 1;
            format!("split{n}")
        }
    }

    fn record_multicam(
        clips: &[PlainClip],
        sources: &[MulticamSource],
        options: &RecordMulticamCutsOptions,
    ) -> Result<Vec<PlainClip>, String> {
        let mut gen = split_id_gen();
        record_multicam_cuts(clips, sources, options, 30.0, &mut gen)
    }

    fn angle_sequence(
        clips: &[PlainClip],
        sources: &[MulticamSource],
    ) -> Vec<(f64, String)> {
        list_multicam_clips(clips, sources, None)
            .iter()
            .map(|clip_ref| (clip_ref.clip.start_time, clip_ref.angle.id.clone()))
            .collect()
    }

    fn angle_at(clips: &[PlainClip], sources: &[MulticamSource], time: f64) -> String {
        multicam_clip_at_time(clips, sources, time)
            .unwrap()
            .clip_ref
            .angle
            .id
            .clone()
    }

    #[test]
    fn record_pass_splits_switches_and_keeps_total_length() {
        // source.test.ts:123-150 verbatim: cuts at 2/4/6.5/8, end 10.
        let sources = vec![created_take1()];
        let clips = placed_take1();
        let total = clips[0].duration;
        let recorded = record_multicam(
            &clips,
            &sources,
            &record_options(
                &[(2.0, "a2"), (4.0, "a3"), (6.5, "a1"), (8.0, "a2")],
                10.0,
                Some("mcsrc_1"),
            ),
        )
        .unwrap();
        assert_eq!(
            angle_sequence(&recorded, &sources),
            vec![
                (0.0, "a1".to_string()),
                (2.0, "a2".to_string()),
                (4.0, "a3".to_string()),
                (6.5, "a1".to_string()),
                (8.0, "a2".to_string()),
                (10.0, "a1".to_string()),
            ]
        );
        // Left pieces keep the source id; right pieces mint in
        // ascending-boundary order (web's split ids are hashed).
        let ids: Vec<&str> = recorded.iter().map(|clip| clip.id.as_str()).collect();
        assert_eq!(ids, vec!["c1", "split1", "split2", "split3", "split4", "split5"]);
        let summed: f64 = recorded.iter().map(|clip| clip.duration).sum();
        assert!((summed - total).abs() < 1e-9);
        // Every piece shows the shared moment its position implies.
        for clip_ref in list_multicam_clips(&recorded, &sources, None) {
            let shared = clip_ref.clip.in_point + clip_ref.angle.offset;
            assert!((shared - (1.5 + clip_ref.clip.start_time)).abs() < 1e-9);
            assert_eq!(
                clip_ref.clip.out_point - clip_ref.clip.in_point,
                clip_ref.clip.duration
            );
        }
        // Concrete in/out math per switched piece.
        assert_eq!(recorded[1].media_id, "cam2");
        assert_eq!((recorded[1].in_point, recorded[1].out_point), (2.0, 4.0));
        assert_eq!(recorded[2].media_id, "cam3");
        assert_eq!((recorded[2].in_point, recorded[2].out_point), (5.0, 7.5));
        assert_eq!((recorded[4].in_point, recorded[4].out_point), (8.0, 10.0));
        // The tail past endTime keeps the pre-pass angle and footage.
        assert_eq!(recorded[5].media_id, "cam1");
        assert_eq!((recorded[5].in_point, recorded[5].out_point), (11.5, 20.0));
        assert_eq!(angle_at(&recorded, &sources, 5.0), "a3");
    }

    #[test]
    fn record_refusals_carry_web_messages() {
        let sources = vec![created_take1()];
        let clips = placed_take1();
        // No multicam clip at all, and none for the requested source
        // (source.test.ts:154; source.ts:457-458).
        for (input, options) in [
            (&[][..], record_options(&[(1.0, "a1")], 5.0, None)),
            (
                &clips[..],
                record_options(&[(1.0, "a1")], 5.0, Some("gone")),
            ),
        ] {
            assert_eq!(
                record_multicam(input, &sources, &options).unwrap_err(),
                "Place a multicam clip on the timeline before recording cuts.".to_string()
            );
        }
        // No cuts, then a pass that ends at/before its first cut
        // (source.ts:454-456).
        assert_eq!(
            record_multicam(&clips, &sources, &record_options(&[], 5.0, None)).unwrap_err(),
            "No cuts were recorded.".to_string()
        );
        for end_time in [2.0, 1.0] {
            assert_eq!(
                record_multicam(
                    &clips,
                    &sources,
                    &record_options(&[(2.0, "a2")], end_time, Some("mcsrc_1")),
                )
                .unwrap_err(),
                "The recording pass is too short to cut.".to_string()
            );
        }
        // Non-finite times never write clips (source.test.ts:180-181).
        for options in [
            record_options(&[(1.0, "a2")], f64::INFINITY, Some("mcsrc_1")),
            record_options(&[(f64::NAN, "a2")], 5.0, Some("mcsrc_1")),
            record_options(&[(1.0, "a2")], f64::NAN, Some("mcsrc_1")),
        ] {
            assert_eq!(
                record_multicam(&clips, &sources, &options).unwrap_err(),
                "Every cut time and the end time must be finite numbers.".to_string()
            );
        }
        // Locked multicam track (source.ts:459).
        let mut locked = clips.clone();
        locked[0].track_locked = true;
        assert_eq!(
            record_multicam(
                &locked,
                &sources,
                &record_options(&[(2.0, "a2")], 6.0, Some("mcsrc_1")),
            )
            .unwrap_err(),
            "Unlock the multicam track before recording.".to_string()
        );
        // Cuts that never overlap a multicam clip (source.ts:485).
        assert_eq!(
            record_multicam(
                &clips,
                &sources,
                &record_options(&[(25.0, "a2")], 30.0, Some("mcsrc_1")),
            )
            .unwrap_err(),
            "The recorded cuts do not overlap any multicam clip.".to_string()
        );
        // An unknown angle only fails where it would actually switch
        // a clip (source.ts:480-481 via switchMulticamAngle); the
        // input slice is untouched either way.
        let before = clips.clone();
        assert_eq!(
            record_multicam(
                &clips,
                &sources,
                &record_options(&[(2.0, "zz")], 6.0, Some("mcsrc_1")),
            )
            .unwrap_err(),
            "That angle is not part of the clip's multicam source.".to_string()
        );
        assert_eq!(clips, before);
        assert_eq!(
            record_multicam(
                &clips,
                &sources,
                &record_options(&[(25.0, "zz")], 30.0, Some("mcsrc_1")),
            )
            .unwrap_err(),
            "The recorded cuts do not overlap any multicam clip.".to_string()
        );
    }

    #[test]
    fn record_all_cuts_on_same_frame_refused() {
        // At 2 Mfps the snapped end lands exactly one EPS past the
        // cut at 0, so the only interval is filtered out
        // (source.ts:464-467).
        let sources = vec![created_take1()];
        let clips = placed_take1();
        let mut gen = split_id_gen();
        let result = record_multicam_cuts(
            &clips,
            &sources,
            &record_options(&[(0.0, "a2")], 1e-6, Some("mcsrc_1")),
            2_000_000.0,
            &mut gen,
        );
        assert_eq!(
            result.unwrap_err(),
            "The recorded cuts are all on the same frame.".to_string()
        );
    }

    #[test]
    fn record_sorts_snaps_cuts_and_last_duplicate_wins() {
        let sources = vec![created_take1()];
        let clips = placed_take1();
        // Unsorted cuts sort by time; sub-frame times snap to the
        // frame grid (2.004 -> 2.0 at 30 fps, source.ts:453).
        let recorded = record_multicam(
            &clips,
            &sources,
            &record_options(&[(4.004, "a3"), (2.004, "a2")], 6.004, Some("mcsrc_1")),
        )
        .unwrap();
        assert_eq!(
            angle_sequence(&recorded, &sources),
            vec![
                (0.0, "a1".to_string()),
                (2.0, "a2".to_string()),
                (4.0, "a3".to_string()),
                (6.0, "a1".to_string()),
            ]
        );
        // Duplicate cuts at one time: the earlier interval is empty,
        // so the later cut's angle wins the boundary (source.ts:464-466).
        let recorded = record_multicam(
            &clips,
            &sources,
            &record_options(&[(2.0, "a2"), (2.0, "a3")], 6.0, Some("mcsrc_1")),
        )
        .unwrap();
        assert_eq!(
            angle_sequence(&recorded, &sources),
            vec![
                (0.0, "a1".to_string()),
                (2.0, "a3".to_string()),
                (6.0, "a1".to_string()),
            ]
        );
        assert_eq!(recorded[1].duration, 4.0);
    }

    #[test]
    fn record_tail_piece_and_out_of_footage_refusal() {
        let sources = vec![created_take1()];
        let clips = placed_take1();
        // source.test.ts:156-157: a cut near the tail switches just
        // the [17, end) piece; shared 18.5..19.5 is cam2 media 17..18.
        let recorded = record_multicam(
            &clips,
            &sources,
            &record_options(&[(17.0, "a2")], 18.0, Some("mcsrc_1")),
        )
        .unwrap();
        assert_eq!(
            angle_sequence(&recorded, &sources),
            vec![
                (0.0, "a1".to_string()),
                (17.0, "a2".to_string()),
                (18.0, "a1".to_string()),
            ]
        );
        assert_eq!((recorded[1].in_point, recorded[1].out_point), (17.0, 18.0));
        // A piece whose span the target angle has no footage for
        // propagates the switch refusal (source.ts:421-424,480-481).
        let mut short = created_take1();
        short.angles[1].duration = 10.0;
        let short_sources = vec![short];
        let long_clip = vec![tagged_clip("c1", "cam1", "a1", 1.5, 20.0, 0.0)];
        assert_eq!(
            record_multicam(
                &long_clip,
                &short_sources,
                &record_options(&[(17.0, "a2")], 18.0, Some("mcsrc_1")),
            )
            .unwrap_err(),
            "cam2 has no footage for this part of the shot.".to_string()
        );
    }

    #[test]
    fn record_splits_co_track_clips_and_stamps_pieces() {
        // Web splitAt splits every clip on the multicam refs' tracks
        // (premiere-edits.ts:100-124), not just multicam clips, and
        // stamps splitSourceClipId on the pieces
        // (clip-fragments.ts:209-212). Clips on other tracks pass
        // through untouched.
        let sources = vec![created_take1()];
        let plain = PlainClip {
            id: "broll".to_string(),
            track_id: "track1".to_string(),
            track_index: 0,
            track_locked: false,
            track_kind: "video".to_string(),
            track_name: "Video 1".to_string(),
            media_id: "broll".to_string(),
            start_time: 0.0,
            duration: 10.0,
            in_point: 0.0,
            out_point: 10.0,
            volume: 1.0,
            metadata: None,
        };
        let other = PlainClip {
            id: "other2".to_string(),
            track_id: "track2".to_string(),
            track_index: 1,
            ..plain.clone()
        };
        let mut clips = placed_take1();
        clips.push(plain);
        clips.push(other);
        let recorded = record_multicam(
            &clips,
            &sources,
            &record_options(&[(2.0, "a2")], 6.0, Some("mcsrc_1")),
        )
        .unwrap();
        assert_eq!(
            angle_sequence(&recorded, &sources),
            vec![
                (0.0, "a1".to_string()),
                (2.0, "a2".to_string()),
                (6.0, "a1".to_string()),
            ]
        );
        // Co-track plain pieces: starts 0/2/6 (ids minted boundary
        // then slice order: 2 -> broll's split2, 6 -> split4), every
        // piece stamped with the source clip id, media unchanged.
        let pieces: Vec<&PlainClip> = recorded
            .iter()
            .filter(|clip| clip.media_id == "broll" && clip.track_id == "track1")
            .collect();
        assert_eq!(pieces.len(), 3);
        assert_eq!(
            pieces.iter().map(|clip| clip.start_time).collect::<Vec<_>>(),
            vec![0.0, 2.0, 6.0]
        );
        assert_eq!(
            pieces.iter().map(|clip| clip.id.as_str()).collect::<Vec<_>>(),
            vec!["broll", "split2", "split4"]
        );
        for piece in &pieces {
            assert_eq!(
                piece.metadata.as_ref().unwrap()["splitSourceClipId"],
                json!("broll")
            );
        }
        // Multicam left piece carries its own stamp alongside the tag.
        assert_eq!(
            recorded[0].metadata.as_ref().unwrap()["splitSourceClipId"],
            json!("c1")
        );
        assert!(clip_multicam_tag(recorded[0].metadata.as_ref().unwrap()).is_some());
        // The other track's clip is byte-identical.
        let untouched = recorded.iter().find(|clip| clip.id == "other2").unwrap();
        assert_eq!(untouched, &clips[2]);
    }

    #[test]
    fn record_nonlinear_refusal_has_no_plain_clip_trigger() {
        // Web refuses an interior cut on a speed-ramp/freeze clip
        // (retime.test.ts:186; source.ts:461-462). PlainClip carries
        // no speedKeyframes/freezeFrames fields (fixed-audio.ts:63-65),
        // so the refusal cannot trigger natively; a metadata key of
        // that name is not web's top-level clip field and is ignored
        // (see module deviations).
        let sources = vec![created_take1()];
        let mut clips = placed_take1();
        clips[0]
            .metadata
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert(
                "speedKeyframes".to_string(),
                json!([{ "time": 0, "speed": 3 }]),
            );
        let recorded = record_multicam(
            &clips,
            &sources,
            &record_options(&[(2.0, "a2")], 6.0, Some("mcsrc_1")),
        )
        .unwrap();
        assert_eq!(
            angle_sequence(&recorded, &sources),
            vec![
                (0.0, "a1".to_string()),
                (2.0, "a2".to_string()),
                (6.0, "a1".to_string()),
            ]
        );
        assert_eq!(
            recorded[0].metadata.as_ref().unwrap()["speedKeyframes"],
            json!([{ "time": 0, "speed": 3 }])
        );
    }

    #[test]
    fn record_fixed_audio_rebuild_is_caller_step() {
        // Web rebuilds a fixed-audio source's derived audio after
        // recording (source.ts:486-489; source.test.ts:212-214).
        // Natively that rebuild is a separate caller step
        // (`rebuild_multicam_audio`, T2484 app-side follow-up), so
        // the recording op itself leaves the derived audio clip
        // unchanged (see module deviations).
        let source = MulticamSource {
            audio: MulticamAudioMode::Fixed {
                angle_id: "a3".to_string(),
            },
            ..created_take1()
        };
        let sources = vec![source];
        let mut clips = placed_take1();
        clips.push(PlainClip {
            id: "mcaudio_mcsrc_1_0".to_string(),
            track_id: "audio1".to_string(),
            track_index: 1,
            track_locked: false,
            track_kind: "audio".to_string(),
            track_name: "Multicam Audio".to_string(),
            media_id: "cam3".to_string(),
            start_time: 0.0,
            duration: 18.5,
            in_point: 1.0,
            out_point: 19.5,
            volume: 1.0,
            metadata: Some(json!({ "multicamAudio": "mcsrc_1" })),
        });
        let audio_before = clips[1].clone();
        let recorded = record_multicam(
            &clips,
            &sources,
            &record_options(&[(2.0, "a2")], 6.0, Some("mcsrc_1")),
        )
        .unwrap();
        assert_eq!(
            angle_sequence(&recorded, &sources),
            vec![
                (0.0, "a1".to_string()),
                (2.0, "a2".to_string()),
                (6.0, "a1".to_string()),
            ]
        );
        let audio_after = recorded
            .iter()
            .find(|clip| clip.id == "mcaudio_mcsrc_1_0")
            .unwrap();
        assert_eq!(audio_after, &audio_before);
        assert_eq!(
            sources[0].audio,
            MulticamAudioMode::Fixed {
                angle_id: "a3".to_string()
            }
        );
    }

    // --- audio mode: setMulticamAudioMode / rebuildMulticamAudio
    // --- (source.ts:512-547, source.test.ts:199-218; T2484) ---

    fn derived_audio_clips<'a>(clips: &'a [PlainClip], source_id: &str) -> Vec<&'a PlainClip> {
        clips
            .iter()
            .filter(|clip| {
                clip.metadata
                    .as_ref()
                    .and_then(clip_multicam_audio_tag)
                    .as_deref()
                    == Some(source_id)
            })
            .collect()
    }

    fn fixed_a3() -> MulticamAudioMode {
        MulticamAudioMode::Fixed {
            angle_id: "a3".to_string(),
        }
    }

    #[test]
    fn set_fixed_audio_silences_video_and_follow_restores() {
        // source.test.ts:199-218 verbatim shape: placed clip cut at
        // 2 s, then fixed to angle 3; re-recorded; back to follow.
        let mut sources = vec![created_take1()];
        let clips = placed_take1();
        let recorded = record_multicam(
            &clips,
            &sources,
            &record_options(&[(2.0, "a2")], 6.0, Some("mcsrc_1")),
        )
        .unwrap();
        let mut clips = recorded;
        set_multicam_audio_mode(&mut sources, &mut clips, "mcsrc_1", fixed_a3(), "track_mc_audio")
            .unwrap();
        assert_eq!(sources[0].audio, fixed_a3());
        let refs = list_multicam_clips(&clips, &sources, Some("mcsrc_1"));
        assert!(!refs.is_empty());
        assert!(refs.iter().all(|clip_ref| clip_ref.clip.volume == 0.0));
        let derived = derived_audio_clips(&clips, "mcsrc_1");
        assert_eq!(derived.len(), 1);
        let audio = derived[0];
        assert_eq!(audio.id, "mcaudio_mcsrc_1_0");
        assert_eq!(audio.media_id, "cam3");
        // Shared 1.5 at timeline 0; cam3 starts at shared 0.5, so
        // media time 1.0 (source.test.ts:210-211).
        assert!((audio.in_point - 1.0).abs() < 1e-9);
        assert_eq!(audio.start_time, 0.0);
        assert!((audio.duration - 18.5).abs() < 1e-9);
        assert!((audio.out_point - 19.5).abs() < 1e-9);
        assert_eq!(audio.volume, 1.0);
        // No pre-existing "Multicam Audio" track among the clips:
        // the caller-minted fallback id is used, on the next track
        // index after the video track (source.ts:525,533).
        assert_eq!(audio.track_id, "track_mc_audio");
        assert_eq!(audio.track_kind, "audio");
        assert_eq!(audio.track_name, "Multicam Audio");
        assert_eq!(audio.track_index, 1);

        // Re-recording keeps a single, correct audio clip
        // (source.test.ts:212-214). Web rebuilds inside
        // recordMulticamCuts; natively the caller runs the rebuild
        // after recording (T2484 app-side follow-up).
        let recorded = record_multicam(
            &clips,
            &sources,
            &record_options(&[(6.0, "a1")], 8.0, Some("mcsrc_1")),
        )
        .unwrap();
        let mut clips = recorded;
        rebuild_multicam_audio(
            &mut clips,
            &mut sources,
            "mcsrc_1",
            &fixed_a3(),
            "track_unused_fallback",
        );
        let derived = derived_audio_clips(&clips, "mcsrc_1");
        assert_eq!(derived.len(), 1);
        assert_eq!(derived[0].id, "mcaudio_mcsrc_1_0");
        // The pre-existing derived clip's track is captured before
        // the stale drop, so the fallback id stays unused.
        assert_eq!(derived[0].track_id, "track_mc_audio");
        assert!((derived[0].in_point - 1.0).abs() < 1e-9);
        assert!((derived[0].duration - 18.5).abs() < 1e-9);

        // Follow drops the derived clips and restores volume 1
        // (source.test.ts:215-217).
        set_multicam_audio_mode(
            &mut sources,
            &mut clips,
            "mcsrc_1",
            MulticamAudioMode::Follow,
            "track_mc_audio",
        )
        .unwrap();
        assert_eq!(sources[0].audio, MulticamAudioMode::Follow);
        assert!(derived_audio_clips(&clips, "mcsrc_1").is_empty());
        assert!(clips
            .iter()
            .all(|clip| !(clip.track_kind == "audio" && clip.track_name == "Multicam Audio")));
        let refs = list_multicam_clips(&clips, &sources, Some("mcsrc_1"));
        assert!(refs.iter().all(|clip_ref| clip_ref.clip.volume == 1.0));
    }

    #[test]
    fn set_audio_mode_refusals_carry_web_messages_and_mutate_nothing() {
        // source.ts:540-545, in web's order.
        let mut sources = vec![created_take1()];
        let mut clips = placed_take1();
        let before_clips = clips.clone();
        let before_sources = sources.clone();
        assert_eq!(
            set_multicam_audio_mode(
                &mut sources,
                &mut clips,
                "gone",
                MulticamAudioMode::Follow,
                "track_mc_audio",
            )
            .unwrap_err(),
            "That multi-camera source no longer exists.".to_string()
        );
        assert_eq!(
            set_multicam_audio_mode(
                &mut sources,
                &mut clips,
                "mcsrc_1",
                MulticamAudioMode::Fixed {
                    angle_id: "zz".to_string()
                },
                "track_mc_audio",
            )
            .unwrap_err(),
            "Choose one of the source's angles for the audio.".to_string()
        );
        assert_eq!(clips, before_clips);
        assert_eq!(sources, before_sources);

        // Locked multicam video track refuses (source.ts:544-545).
        clips[0].track_locked = true;
        let locked_clips = clips.clone();
        assert_eq!(
            set_multicam_audio_mode(&mut sources, &mut clips, "mcsrc_1", fixed_a3(), "t")
                .unwrap_err(),
            "Unlock the multicam tracks first.".to_string()
        );
        assert_eq!(clips, locked_clips);
        assert_eq!(sources, before_sources);

        // A locked derived-audio clip refuses too (the
        // multicamAudio disjunct at source.ts:544).
        let sources2 = vec![created_take1()];
        let stale = PlainClip {
            track_locked: true,
            ..fixed_audio_clip_from_run(
                &FixedAudioRun {
                    start: 0.0,
                    duration: 18.5,
                    in_point: 1.0,
                    out_point: 19.5,
                },
                &sources2[0].angles[2],
                "audio1",
                1,
                "mcsrc_1",
                0,
            )
        };
        let mut clips2 = placed_take1();
        clips2.push(stale);
        let mut sources2 = sources2;
        assert_eq!(
            set_multicam_audio_mode(
                &mut sources2,
                &mut clips2,
                "mcsrc_1",
                MulticamAudioMode::Follow,
                "t",
            )
            .unwrap_err(),
            "Unlock the multicam tracks first.".to_string()
        );

        // A locked clip of a different source does not refuse.
        let unrelated = PlainClip {
            metadata: Some(json!({
                "multicam": { "sourceId": "other_src", "angleId": "a1" }
            })),
            track_locked: true,
            ..tagged_clip("u", "cam1", "a1", 1.5, 3.5, 0.0)
        };
        let mut clips3 = placed_take1();
        clips3.push(unrelated);
        let mut sources3 = vec![created_take1()];
        set_multicam_audio_mode(&mut sources3, &mut clips3, "mcsrc_1", fixed_a3(), "t").unwrap();
        assert_eq!(sources3[0].audio, fixed_a3());
    }

    #[test]
    fn rebuild_drops_stale_reuses_audio_track_and_missing_angle_restores() {
        // Direct rebuildMulticamAudio (source.ts:512-538): stale
        // derived clips drop, an existing "Multicam Audio" track is
        // reused, fresh clips carry volume 1 (web passes no prior,
        // unlike reconcile's preserve-prior behaviour).
        let mut sources = vec![created_take1()];
        let video = PlainClip {
            volume: 0.0,
            ..placed_take1()[0].clone()
        };
        let stale = PlainClip {
            volume: 0.5,
            ..fixed_audio_clip_from_run(
                &FixedAudioRun {
                    start: 99.0,
                    duration: 1.0,
                    in_point: 0.0,
                    out_point: 1.0,
                },
                &sources[0].angles[2],
                "audio_existing",
                1,
                "mcsrc_1",
                7,
            )
        };
        let music = PlainClip {
            id: "music".to_string(),
            media_id: "music".to_string(),
            metadata: None,
            volume: 0.7,
            ..stale.clone()
        };
        let music_before = music.clone();
        let mut clips = vec![video, stale, music];
        rebuild_multicam_audio(
            &mut clips,
            &mut sources,
            "mcsrc_1",
            &fixed_a3(),
            "track_unused_fallback",
        );
        assert_eq!(sources[0].audio, fixed_a3());
        let derived = derived_audio_clips(&clips, "mcsrc_1");
        assert_eq!(derived.len(), 1);
        assert_eq!(derived[0].id, "mcaudio_mcsrc_1_0");
        assert_eq!(derived[0].track_id, "audio_existing");
        assert_eq!(derived[0].track_index, 1);
        assert_eq!(derived[0].volume, 1.0);
        assert_eq!(derived[0].start_time, 0.0);
        let refs = list_multicam_clips(&clips, &sources, Some("mcsrc_1"));
        assert!(refs.iter().all(|clip_ref| clip_ref.clip.volume == 0.0));
        // The unrelated clip on the same track is untouched.
        assert_eq!(
            clips.iter().find(|clip| clip.id == "music").unwrap(),
            &music_before
        );

        // Unknown source: web returns the input unchanged
        // (source.ts:514).
        let before = (clips.clone(), sources.clone());
        rebuild_multicam_audio(
            &mut clips,
            &mut sources,
            "gone",
            &MulticamAudioMode::Follow,
            "t",
        );
        assert_eq!(clips, before.0);
        assert_eq!(sources, before.1);

        // Fixed with an unresolvable angle, called directly (the
        // setMulticamAudioMode wrapper refuses this): fixedAngle
        // is undefined, so volume 1 wins, derived clips still
        // drop, and the mode is still stored (source.ts:521-523,
        // 537) — bug-for-bug.
        rebuild_multicam_audio(
            &mut clips,
            &mut sources,
            "mcsrc_1",
            &MulticamAudioMode::Fixed {
                angle_id: "zz".to_string(),
            },
            "t",
        );
        assert!(derived_audio_clips(&clips, "mcsrc_1").is_empty());
        let refs = list_multicam_clips(&clips, &sources, Some("mcsrc_1"));
        assert!(refs.iter().all(|clip_ref| clip_ref.clip.volume == 1.0));
        assert_eq!(
            sources[0].audio,
            MulticamAudioMode::Fixed {
                angle_id: "zz".to_string()
            }
        );
        assert_eq!(
            clips.iter().find(|clip| clip.id == "music").unwrap(),
            &music_before
        );
    }

    #[test]
    fn fixed_audio_runs_merge_break_clamp_and_trim_overlaps() {
        // fixedAudioRuns linear core (fixed-audio.ts:197-249).
        let sources = vec![created_take1()];
        let fixed = &sources[0].angles[2];
        // Timeline- and shared-contiguous pieces merge into one
        // run (shared 1.5..5.5 -> cam3 media 1.0..5.0).
        let clips = vec![
            tagged_clip("c2", "cam2", "a2", 2.0, 4.0, 2.0),
            tagged_clip("c1", "cam1", "a1", 1.5, 3.5, 0.0),
        ];
        let refs = list_multicam_clips(&clips, &sources, None);
        assert_eq!(
            fixed_audio_runs(&refs, fixed),
            vec![FixedAudioRun {
                start: 0.0,
                duration: 4.0,
                in_point: 1.0,
                out_point: 5.0,
            }]
        );
        // A timeline gap breaks the run.
        let clips = vec![
            tagged_clip("c1", "cam1", "a1", 1.5, 3.5, 0.0),
            tagged_clip("c2", "cam1", "a1", 3.0, 5.0, 3.0),
        ];
        let refs = list_multicam_clips(&clips, &sources, None);
        assert_eq!(
            fixed_audio_runs(&refs, fixed),
            vec![
                FixedAudioRun {
                    start: 0.0,
                    duration: 2.0,
                    in_point: 1.0,
                    out_point: 3.0,
                },
                FixedAudioRun {
                    start: 3.0,
                    duration: 2.0,
                    in_point: 2.5,
                    out_point: 4.5,
                },
            ]
        );
        // Timeline-contiguous but shared-discontinuous (slipped)
        // also breaks the run.
        let clips = vec![
            tagged_clip("c1", "cam1", "a1", 1.5, 3.5, 0.0),
            tagged_clip("c2", "cam1", "a1", 10.0, 12.0, 2.0),
        ];
        let refs = list_multicam_clips(&clips, &sources, None);
        let runs = fixed_audio_runs(&refs, fixed);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[1].start, 2.0);
        assert_eq!(runs[1].in_point, 9.5);
        // Overlapping video: the earlier run keeps the overlap, so
        // the pieces still derive one continuous run
        // (fixed-audio.ts:210-216).
        let clips = vec![
            tagged_clip("c1", "cam1", "a1", 1.5, 6.5, 0.0),
            tagged_clip("c2", "cam1", "a1", 4.5, 9.5, 3.0),
        ];
        let refs = list_multicam_clips(&clips, &sources, None);
        assert_eq!(
            fixed_audio_runs(&refs, fixed),
            vec![FixedAudioRun {
                start: 0.0,
                duration: 8.0,
                in_point: 1.0,
                out_point: 9.0,
            }]
        );
        // Clamped to the fixed angle's footage at both ends
        // (fixed-audio.ts:234-247): shared 0..10 against a 5 s
        // cam3 starting at shared 0.5 gives media 0..5 played
        // from timeline 0.5 for 5 s.
        let mut short = created_take1();
        short.angles[2].duration = 5.0;
        let short_sources = vec![short];
        let clips = vec![tagged_clip("c1", "cam1", "a1", 0.0, 10.0, 0.0)];
        let refs = list_multicam_clips(&clips, &short_sources, None);
        assert_eq!(
            fixed_audio_runs(&refs, &short_sources[0].angles[2]),
            vec![FixedAudioRun {
                start: 0.5,
                duration: 5.0,
                in_point: 0.0,
                out_point: 5.0,
            }]
        );
        assert_eq!(fixed_audio_clip_id("mcsrc_1", 3), "mcaudio_mcsrc_1_3");
    }

    // --- reconcileMulticamAudio (fixed-audio.ts:289-341; T2495) ---
    // Ported from audio-lock.test.ts:122-157 (moved clip drift,
    // preserve ids+user volume across edits, follow/already-locked
    // no-op) and w9-composition.test.ts:295-297 (idempotence).
    // Web asserts same-object returns; the &mut native analogue is
    // clip-for-clip Vec equality below.

    fn fixed_take1_sources() -> Vec<MulticamSource> {
        vec![MulticamSource {
            audio: fixed_a3(),
            ..created_take1()
        }]
    }

    /// Two timeline- and shared-contiguous a1 pieces (shared
    /// 1.5..9.5 over timeline 0..8): fixed a3 (offset 0.5)
    /// derives one run, start 0, duration 8, cam3 media 1.0..9.0.
    fn two_piece_picture() -> Vec<PlainClip> {
        vec![
            tagged_clip("c1", "cam1", "a1", 1.5, 5.5, 0.0),
            tagged_clip("c2", "cam1", "a1", 5.5, 9.5, 4.0),
        ]
    }

    fn derived_sorted<'a>(clips: &'a [PlainClip], source_id: &str) -> Vec<&'a PlainClip> {
        let mut derived = derived_audio_clips(clips, source_id);
        derived.sort_by(|a, b| {
            a.start_time
                .partial_cmp(&b.start_time)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        derived
    }

    #[test]
    fn reconcile_creates_missing_derived_silences_and_is_idempotent() {
        let sources = fixed_take1_sources();
        let mut clips = two_piece_picture();
        reconcile_multicam_audio(&mut clips, &sources, None);
        // Picture clips silenced for the fixed source.
        let refs = list_multicam_clips(&clips, &sources, Some("mcsrc_1"));
        assert!(refs.iter().all(|clip_ref| clip_ref.clip.volume == 0.0));
        // Missing derived clip created fresh on the fallback track
        // (web mints `track_<uuid>`; native fallback is documented).
        let derived = derived_sorted(&clips, "mcsrc_1");
        assert_eq!(derived.len(), 1);
        let audio = derived[0];
        assert_eq!(audio.id, "mcaudio_mcsrc_1_0");
        assert_eq!(audio.media_id, "cam3");
        assert_eq!(audio.start_time, 0.0);
        assert_eq!(audio.duration, 8.0);
        assert_eq!(audio.in_point, 1.0);
        assert_eq!(audio.out_point, 9.0);
        assert_eq!(audio.volume, 1.0);
        assert_eq!(audio.metadata, Some(json!({ "multicamAudio": "mcsrc_1" })));
        assert_eq!(audio.track_id, "track_multicam_audio_mcsrc_1");
        assert_eq!(audio.track_index, 1);
        assert_eq!(audio.track_kind, "audio");
        assert_eq!(audio.track_name, "Multicam Audio");
        // Idempotent clip-for-clip, filtered or not, unknown filter.
        let once = clips.clone();
        reconcile_multicam_audio(&mut clips, &sources, None);
        assert_eq!(clips, once);
        reconcile_multicam_audio(&mut clips, &sources, Some("mcsrc_1"));
        assert_eq!(clips, once);
        reconcile_multicam_audio(&mut clips, &sources, Some("gone"));
        assert_eq!(clips, once);
    }

    #[test]
    fn reconcile_preserves_prior_id_volume_metadata_by_sorted_index() {
        let sources = fixed_take1_sources();
        let mut clips = two_piece_picture();
        reconcile_multicam_audio(&mut clips, &sources, None);
        // User-customise the derived clip (audio-lock.test.ts:135).
        let prior = clips
            .iter_mut()
            .find(|clip| {
                clip.metadata
                    .as_ref()
                    .and_then(clip_multicam_audio_tag)
                    .as_deref()
                    == Some("mcsrc_1")
            })
            .unwrap();
        prior.id = "user-audio".to_string();
        prior.volume = 0.5;
        prior
            .metadata
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("userNote".to_string(), json!("keep-me"));
        let prior_before = prior.clone();

        // Unrelated edit: a plain clip elsewhere. Runs unchanged and
        // picture already silenced, so the prior is untouched in
        // place (web's unchanged fast path, fixed-audio.ts:317).
        let unrelated = PlainClip {
            metadata: None,
            volume: 0.9,
            ..tagged_clip("unrelated", "broll", "a1", 0.0, 2.0, 20.0)
        };
        let unrelated_before = unrelated.clone();
        clips.push(unrelated);
        reconcile_multicam_audio(&mut clips, &sources, None);
        assert_eq!(derived_sorted(&clips, "mcsrc_1")[0], &prior_before);
        assert_eq!(
            clips.iter().find(|clip| clip.id == "unrelated").unwrap(),
            &unrelated_before
        );
        assert_eq!(
            clips.iter().position(|clip| clip.id == "user-audio"),
            Some(2)
        );

        // An edit restores picture volume (a switch stamps 1):
        // reconcile re-silences it and still leaves the prior alone
        // (`if (unchanged) continue`, fixed-audio.ts:318-322).
        clips[0].volume = 1.0;
        clips[1].volume = 1.0;
        reconcile_multicam_audio(&mut clips, &sources, None);
        assert!(list_multicam_clips(&clips, &sources, Some("mcsrc_1"))
            .iter()
            .all(|clip_ref| clip_ref.clip.volume == 0.0));
        assert_eq!(derived_sorted(&clips, "mcsrc_1")[0], &prior_before);

        // Run-changing edit: both pieces move +10 (audio-lock
        // moved-clip drift). The run start moves 0 -> 10, yet the
        // prior is reused: pairing is by sorted index
        // (`existing[i]`, fixed-audio.ts:325), not by run start.
        clips[0].start_time = 10.0;
        clips[1].start_time = 14.0;
        reconcile_multicam_audio(&mut clips, &sources, None);
        let derived = derived_sorted(&clips, "mcsrc_1");
        assert_eq!(derived.len(), 1);
        assert_eq!(derived[0].id, "user-audio");
        assert_eq!(derived[0].volume, 0.5);
        assert_eq!(derived[0].start_time, 10.0);
        assert_eq!(derived[0].duration, 8.0);
        assert_eq!(derived[0].in_point, 1.0);
        assert_eq!(derived[0].out_point, 9.0);
        let metadata = derived[0].metadata.as_ref().unwrap();
        assert_eq!(metadata["userNote"], json!("keep-me"));
        assert_eq!(metadata["multicamAudio"], json!("mcsrc_1"));

        // A timeline gap splits the run: index 0 keeps the prior,
        // the missing second run gets a fresh deterministic clip.
        clips[1].start_time = 15.0;
        reconcile_multicam_audio(&mut clips, &sources, None);
        let derived = derived_sorted(&clips, "mcsrc_1");
        assert_eq!(derived.len(), 2);
        assert_eq!(derived[0].id, "user-audio");
        assert_eq!(derived[0].volume, 0.5);
        assert_eq!(
            (derived[0].start_time, derived[0].duration, derived[0].in_point, derived[0].out_point),
            (10.0, 4.0, 1.0, 5.0)
        );
        assert_eq!(derived[1].id, "mcaudio_mcsrc_1_1");
        assert_eq!(derived[1].volume, 1.0);
        assert_eq!(
            (derived[1].start_time, derived[1].duration, derived[1].in_point, derived[1].out_point),
            (15.0, 4.0, 5.0, 9.0)
        );
        assert_eq!(
            derived[1].metadata,
            Some(json!({ "multicamAudio": "mcsrc_1" }))
        );
        // Sample lock at timeline 16: audio heard shared time
        // 5.0 + (16-15) + cam3 offset 0.5 = 6.5, the picture's
        // shared time 5.5 + (16-15) + cam1 offset 0 = 6.5.
        assert_eq!(
            derived[1].in_point + (16.0 - derived[1].start_time) + 0.5,
            5.5 + (16.0 - clips[1].start_time)
        );
        let once = clips.clone();
        reconcile_multicam_audio(&mut clips, &sources, None);
        assert_eq!(clips, once);
    }

    #[test]
    fn reconcile_drops_stale_priors_beyond_runs_and_when_picture_gone() {
        let sources = fixed_take1_sources();
        let mut clips = two_piece_picture();
        for clip in &mut clips {
            clip.volume = 0.0;
        }
        let volumes = [0.2, 0.3, 0.4];
        let stale: Vec<PlainClip> = (0..3)
            .map(|index| PlainClip {
                id: format!("stale{index}"),
                volume: volumes[index],
                ..fixed_audio_clip_from_run(
                    &FixedAudioRun {
                        start: index as f64,
                        duration: 1.0,
                        in_point: 0.0,
                        out_point: 1.0,
                    },
                    &sources[0].angles[2],
                    "audio1",
                    1,
                    "mcsrc_1",
                    index + 7,
                )
            })
            .collect();
        clips.extend(stale);
        reconcile_multicam_audio(&mut clips, &sources, None);
        // One run: index 0's prior is reused (and retimed to the
        // run), the other two priors are stale and drop.
        let derived = derived_sorted(&clips, "mcsrc_1");
        assert_eq!(derived.len(), 1);
        assert_eq!(derived[0].id, "stale0");
        assert_eq!(derived[0].volume, 0.2);
        assert_eq!(derived[0].track_id, "audio1");
        assert_eq!(derived[0].track_index, 1);
        assert_eq!(
            (
                derived[0].start_time,
                derived[0].duration,
                derived[0].in_point,
                derived[0].out_point
            ),
            (0.0, 8.0, 1.0, 9.0)
        );
        assert_eq!(clips.len(), 3);
        // No picture refs left: existing derived clips still drop
        // (web only skips when BOTH are empty, fixed-audio.ts:301).
        clips.retain(|clip| clip.id == "stale0");
        reconcile_multicam_audio(&mut clips, &sources, None);
        assert!(clips.is_empty());
        reconcile_multicam_audio(&mut clips, &sources, None);
        assert!(clips.is_empty());
    }

    #[test]
    fn reconcile_skips_follow_and_unresolvable_fixed_like_web() {
        // Follow-mode strip + volume restore is rebuild's job via
        // setMulticamAudioMode (source.ts:516-523,544-547; T2484);
        // reconcile (fixed-only filter, fixed-audio.ts:290) then
        // no-ops (audio-lock.test.ts:152-156).
        let mut sources = fixed_take1_sources();
        let mut clips = two_piece_picture();
        reconcile_multicam_audio(&mut clips, &sources, None);
        set_multicam_audio_mode(
            &mut sources,
            &mut clips,
            "mcsrc_1",
            MulticamAudioMode::Follow,
            "track_unused",
        )
        .unwrap();
        assert!(derived_audio_clips(&clips, "mcsrc_1").is_empty());
        assert!(list_multicam_clips(&clips, &sources, Some("mcsrc_1"))
            .iter()
            .all(|clip_ref| clip_ref.clip.volume == 1.0));
        let follow_state = clips.clone();
        reconcile_multicam_audio(&mut clips, &sources, None);
        assert_eq!(clips, follow_state);
        // A stale derived clip injected after the switch is NOT
        // reconciled away in follow mode — web skips the source.
        let stale = fixed_audio_clip_from_run(
            &FixedAudioRun {
                start: 99.0,
                duration: 1.0,
                in_point: 0.0,
                out_point: 1.0,
            },
            &sources[0].angles[2],
            "audio1",
            1,
            "mcsrc_1",
            0,
        );
        clips[0].volume = 0.0;
        clips.push(stale);
        let injected = clips.clone();
        reconcile_multicam_audio(&mut clips, &sources, None);
        assert_eq!(clips, injected);

        // Fixed with an unresolvable angle: skipped untouched
        // (fixed-audio.ts:295-296) — stale prior and picture
        // volumes both preserved.
        let mut sources2 = vec![created_take1()];
        sources2[0].audio = MulticamAudioMode::Fixed {
            angle_id: "zz".to_string(),
        };
        let mut clips2 = two_piece_picture();
        let stale2 = PlainClip {
            volume: 0.5,
            ..fixed_audio_clip_from_run(
                &FixedAudioRun {
                    start: 99.0,
                    duration: 1.0,
                    in_point: 0.0,
                    out_point: 1.0,
                },
                &sources2[0].angles[2],
                "audio1",
                1,
                "mcsrc_1",
                0,
            )
        };
        clips2.push(stale2);
        let before = clips2.clone();
        reconcile_multicam_audio(&mut clips2, &sources2, None);
        assert_eq!(clips2, before);
    }

    #[test]
    fn reconcile_processes_locked_tracks_like_web() {
        // Neither fixed-audio.ts:289-341 nor the executor wrapper
        // (action-executor.ts:561-566) checks track locks; the
        // locked refusal is only in setMulticamAudioMode
        // (source.ts:544-545). Reconcile therefore silences and
        // replaces locked clips exactly like unlocked ones.
        let sources = fixed_take1_sources();
        let mut clips = two_piece_picture();
        for clip in &mut clips {
            clip.track_locked = true;
        }
        let stale = PlainClip {
            id: "locked-audio".to_string(),
            volume: 0.5,
            track_locked: true,
            ..fixed_audio_clip_from_run(
                &FixedAudioRun {
                    start: 99.0,
                    duration: 1.0,
                    in_point: 0.0,
                    out_point: 1.0,
                },
                &sources[0].angles[2],
                "audio1",
                1,
                "mcsrc_1",
                0,
            )
        };
        clips.push(stale);
        reconcile_multicam_audio(&mut clips, &sources, None);
        assert!(list_multicam_clips(&clips, &sources, Some("mcsrc_1"))
            .iter()
            .all(|clip_ref| clip_ref.clip.volume == 0.0));
        let derived = derived_sorted(&clips, "mcsrc_1");
        assert_eq!(derived.len(), 1);
        assert_eq!(derived[0].id, "locked-audio");
        assert_eq!(derived[0].volume, 0.5);
        assert_eq!(derived[0].start_time, 0.0);
        assert_eq!(derived[0].duration, 8.0);
        assert!(derived[0].track_locked);
        let once = clips.clone();
        reconcile_multicam_audio(&mut clips, &sources, None);
        assert_eq!(clips, once);
    }

    #[test]
    fn reconcile_filter_scopes_one_source_and_reuses_named_audio_track() {
        let first = MulticamSource {
            audio: fixed_a3(),
            ..created_take1()
        };
        let second = MulticamSource {
            id: "mcsrc_2".to_string(),
            ..first.clone()
        };
        let sources = vec![first, second];
        let pic2 = PlainClip {
            metadata: Some(json!({
                "multicam": { "sourceId": "mcsrc_2", "angleId": "a1" }
            })),
            track_id: "track2".to_string(),
            track_index: 1,
            track_kind: "video".to_string(),
            track_name: "Video 2".to_string(),
            ..tagged_clip("d1", "cam1", "a1", 1.5, 5.5, 0.0)
        };
        let mut clips = vec![tagged_clip("c1", "cam1", "a1", 1.5, 5.5, 0.0), pic2];

        // Scoped pass touches only mcsrc_2.
        reconcile_multicam_audio(&mut clips, &sources, Some("mcsrc_2"));
        assert_eq!(
            list_multicam_clips(&clips, &sources, Some("mcsrc_1"))[0]
                .clip
                .volume,
            1.0
        );
        assert!(derived_audio_clips(&clips, "mcsrc_1").is_empty());
        assert_eq!(
            list_multicam_clips(&clips, &sources, Some("mcsrc_2"))[0]
                .clip
                .volume,
            0.0
        );
        let derived2 = derived_sorted(&clips, "mcsrc_2");
        assert_eq!(derived2.len(), 1);
        assert_eq!(derived2[0].track_id, "track_multicam_audio_mcsrc_2");
        assert_eq!(derived2[0].track_index, 2);
        let derived2_before = derived2[0].clone();

        // Full pass: mcsrc_1 lands on the now-existing named
        // "Multicam Audio" track (fixed-audio.ts:324 second clause)
        // instead of its own fallback, and mcsrc_2 is untouched.
        reconcile_multicam_audio(&mut clips, &sources, None);
        assert_eq!(
            list_multicam_clips(&clips, &sources, Some("mcsrc_1"))[0]
                .clip
                .volume,
            0.0
        );
        let derived1 = derived_sorted(&clips, "mcsrc_1");
        assert_eq!(derived1.len(), 1);
        assert_eq!(derived1[0].track_id, derived2_before.track_id);
        assert_eq!(derived1[0].track_index, derived2_before.track_index);
        assert_eq!(derived_sorted(&clips, "mcsrc_2")[0], &derived2_before);
        let once = clips.clone();
        reconcile_multicam_audio(&mut clips, &sources, None);
        assert_eq!(clips, once);
    }

    // --- audio analysis (T2515), ported from
    // `packages/core/src/multicam/audio-sync.test.ts` and
    // `.../drift.test.ts` ---

    /// LCG noise exactly as the web test helper (`audio-sync.test.ts:4-12`).
    fn sync_test_noise(length: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        let mut out = vec![0.0_f32; length];
        for sample in &mut out {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *sample = (((state as f64 / 4294967295.0) - 0.5) * 0.2) as f32;
        }
        out
    }

    /// Click train plus room noise (`audio-sync.test.ts:15-26`): the
    /// click times are seconds on the media's own clock, and a
    /// click starting before time 0 still consumes its LCG steps
    /// while adding nothing in range (JS typed-array semantics).
    fn sync_test_clips(rate: f64, seconds: f64, clicks: &[f64], seed: u32) -> Vec<f32> {
        let mut out = sync_test_noise((seconds * rate).floor() as usize, seed);
        for (index, at) in clicks.iter().enumerate() {
            let start = (at * rate).round() as i64;
            let mut x = (index as u32)
                .wrapping_mul(2654435761)
                .wrapping_add(12345);
            for i in 0..600_i64 {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                let idx = start + i;
                if idx >= 0 && (idx as usize) < out.len() {
                    out[idx as usize] += (((x as f64 / 4294967295.0) - 0.5) * 3.0
                        * (-(i as f64) / 120.0).exp()) as f32;
                }
            }
        }
        out
    }

    fn drift_observation(
        time_seconds: f64,
        offset_seconds: f64,
        confidence: f64,
    ) -> MulticamDriftObservation {
        MulticamDriftObservation {
            time_seconds,
            offset_seconds,
            confidence,
        }
    }

    #[test]
    fn decimate_and_resample_match_web_helpers() {
        // Box average of pairs, mean removed (`audio-sync.ts:38-55`).
        assert_eq!(
            decimate_for_sync(&[1.0, 3.0, 5.0, 7.0], 4.0, 2.0, 1.0),
            vec![-2.0, 2.0]
        );
        // The window limits the input to the first `seconds`.
        assert_eq!(
            decimate_for_sync(&[1.0, 3.0, 5.0, 7.0], 4.0, 2.0, 0.5),
            vec![0.0]
        );
        // Linear interpolation; the last sample repeats at the edge
        // (`drift.ts:39-49`).
        assert_eq!(
            resample_at(&[0.0, 10.0], 1.0, 0.0, 2.0, 2.0),
            vec![0.0, 5.0, 10.0, 10.0]
        );
        assert_eq!(next_pow2(0), 1);
        assert_eq!(next_pow2(5), 8);
        assert_eq!(next_pow2(8), 8);
    }

    #[test]
    fn find_audio_offset_recovers_web_click_vectors() {
        // `audio-sync.test.ts:30-41`: clicks at 1.0/3.3/7.9 s on the
        // reference; the target started `lead` seconds after it, so
        // a sound at a - lead in the target gives offset `lead`.
        let rate = 48000.0;
        for lead in [0.8, -1.37, 2.04, -0.05] {
            let events = [1.0, 3.3, 7.9];
            let reference = sync_test_clips(rate, 10.0, &events, 1);
            let shifted: Vec<f64> = events.iter().map(|event| event - lead).collect();
            let target = sync_test_clips(rate, 10.0, &shifted, 2);
            let result = find_audio_offset_with_options(
                &reference,
                rate,
                &target,
                rate,
                &AudioOffsetOptions::default(),
            );
            assert!(
                (result.offset_seconds - lead).abs() < 1.0 / 25.0,
                "lead {lead}: got {result:?}"
            );
            assert!(result.confidence > 0.3, "lead {lead}: got {result:?}");
        }
    }

    #[test]
    fn find_audio_offset_works_across_sample_rates() {
        // `audio-sync.test.ts:43-49`.
        let events = [0.7, 2.2, 5.5];
        let reference = sync_test_clips(48000.0, 8.0, &events, 3);
        let shifted: Vec<f64> = events.iter().map(|event| event - 0.5).collect();
        let target = sync_test_clips(44100.0, 8.0, &shifted, 4);
        let result = find_audio_offset_with_options(
            &reference,
            48000.0,
            &target,
            44100.0,
            &AudioOffsetOptions::default(),
        );
        assert!(
            (result.offset_seconds - 0.5).abs() < 0.01,
            "got {result:?}"
        );
    }

    #[test]
    fn find_audio_offset_wrapper_identical_delayed_and_silence() {
        let reference = sync_test_noise(8000, 42);
        // Identical signals sync at 0.
        let identical = find_audio_offset(&reference, &reference, 8000.0, 2.0)
            .expect("identical signals must be accepted");
        assert!(identical.abs() < 0.001, "identical: {identical}");
        // Target delayed by 400 samples (0.05 s): a sound at `a` in
        // the reference is at `a + 0.05` in the target, so the
        // GCC-PHAT offset `a - b` is -0.05.
        let mut delayed = vec![0.0_f32; reference.len()];
        delayed[400..].copy_from_slice(&reference[..reference.len() - 400]);
        let offset = find_audio_offset(&reference, &delayed, 8000.0, 2.0)
            .expect("delayed copy must be accepted");
        assert!((offset + 0.05).abs() < 0.001, "delayed: {offset}");
        // Target advanced by 0.05 s gives the opposite sign.
        let mut advanced = vec![0.0_f32; reference.len()];
        advanced[..reference.len() - 400].copy_from_slice(&reference[400..]);
        let offset = find_audio_offset(&reference, &advanced, 8000.0, 2.0)
            .expect("advanced copy must be accepted");
        assert!((offset - 0.05).abs() < 0.001, "advanced: {offset}");
        // Silence refuses at both layers (web confidence-0 encoding).
        let silence = vec![0.0_f32; 48_000];
        assert_eq!(
            find_audio_offset(&silence, &silence, 48000.0, 120.0),
            None
        );
        assert_eq!(
            find_audio_offset_with_options(
                &silence,
                48000.0,
                &silence,
                48000.0,
                &AudioOffsetOptions::default(),
            )
            .confidence,
            0.0
        );
    }

    #[test]
    fn find_audio_offset_unrelated_noise_has_low_confidence() {
        // `audio-sync.test.ts:51-55`.
        let a = sync_test_noise(48000 * 4, 10);
        let b = sync_test_noise(48000 * 4, 11);
        let result = find_audio_offset_with_options(
            &a,
            48000.0,
            &b,
            48000.0,
            &AudioOffsetOptions::default(),
        );
        assert!(
            result.confidence < 0.5,
            "unrelated noise: {result:?}"
        );
    }

    #[test]
    fn fit_multicam_drift_model_matches_web_fit() {
        // `drift.test.ts:10-21`, plus the validity filter
        // (`drift.ts:128-134`): NaN time and zero confidence drop out.
        let model = fit_multicam_drift_model(&[
            drift_observation(0.0, 0.1, 1.0),
            drift_observation(1800.0, 0.19, 0.9),
            drift_observation(3600.0, 0.28, 1.0),
            drift_observation(f64::NAN, 99.0, 1.0),
            drift_observation(3600.0, 99.0, 0.0),
        ]);
        assert_eq!(model.observations.len(), 3);
        assert!((model.intercept_seconds - 0.1).abs() < 1e-5);
        assert!((model.parts_per_million - 50.0).abs() < 0.005);
        assert!((multicam_offset_at(&model, 3600.0) - 0.28).abs() < 1e-6);
        assert!((multicam_source_time(&model, 100.0) - 100.105).abs() < 1e-6);
    }

    #[test]
    fn analyze_multicam_drift_measures_fixed_offset_like_web() {
        // `drift.test.ts:23-46`: delaying the target by 0.2 s gives
        // block lag +0.2 (web drift sign `b - a`; see module docs).
        let sample_rate = 1000.0;
        let reference: Vec<f32> = (0..12_000_usize)
            .map(|index| {
                ((index as f64 * 0.071).sin() * 0.6 + (index as f64 * 0.019).sin() * 0.3) as f32
            })
            .collect();
        let mut target = vec![0.0_f32; reference.len()];
        target[200..].copy_from_slice(&reference[..reference.len() - 200]);
        let options = MulticamDriftAnalysisOptions {
            block_seconds: Some(2.0),
            interval_seconds: Some(3.0),
            max_offset_seconds: Some(0.5),
            analysis_sample_rate: Some(250.0),
        };
        let model = analyze_multicam_drift(&reference, &target, sample_rate, &options);
        assert_eq!(model.observations.len(), 4);
        assert!(
            (model.intercept_seconds - 0.2).abs() < 0.005,
            "got {model:?}"
        );
        assert!(model.confidence > 0.8, "got {model:?}");
        // Identical signals: zero intercept at high confidence.
        let identical =
            analyze_multicam_drift(&reference, &reference, sample_rate, &options);
        assert!(
            identical.intercept_seconds.abs() < 0.005,
            "got {identical:?}"
        );
        assert!(identical.confidence > 0.8, "got {identical:?}");
        // Silence: every block scores 0 and the fit drops them all,
        // leaving web's zero model with no observations.
        let silence = vec![0.0_f32; reference.len()];
        let silent = analyze_multicam_drift(&silence, &silence, sample_rate, &options);
        assert_eq!(silent.confidence, 0.0);
        assert_eq!(silent.intercept_seconds, 0.0);
        assert!(silent.observations.is_empty());
    }

    // --- Stored angle drift (T2524) ---

    #[test]
    fn drift_fields_default_when_absent_and_skip_when_zero() {
        let absent: MulticamAngle = serde_json::from_value(json!({
            "id": "a2",
            "name": "Cam 2",
            "mediaId": "cam2",
            "offset": 1.5,
            "duration": 20.0,
            "color": "#f97316"
        }))
        .unwrap();
        assert_eq!(absent.drift_intercept_seconds, 0.0);
        assert_eq!(absent.drift_seconds_per_second, 0.0);
        let value = serde_json::to_value(&absent).unwrap();
        assert!(value.get("driftInterceptSeconds").is_none());
        assert!(value.get("driftSecondsPerSecond").is_none());
        // Pre-drift source fixtures stay byte-stable at source level too.
        let source_value = serde_json::to_value(take1()).unwrap();
        assert!(source_value["angles"][0].get("driftInterceptSeconds").is_none());
        assert!(source_value["angles"][0].get("driftSecondsPerSecond").is_none());
    }

    #[test]
    fn drift_fields_round_trip_when_set() {
        let stored = MulticamAngle {
            drift_intercept_seconds: -0.1,
            drift_seconds_per_second: -0.00005,
            ..angle("a2", "cam2", 1.5, 20.0)
        };
        let value = serde_json::to_value(&stored).unwrap();
        assert_eq!(value["driftInterceptSeconds"], json!(-0.1));
        assert_eq!(value["driftSecondsPerSecond"], json!(-0.00005));
        let back: MulticamAngle = serde_json::from_value(value).unwrap();
        assert_eq!(back, stored);
    }

    #[test]
    fn drift_offset_falls_back_to_constant_angle_offset() {
        let source = take1();
        let angle = &source.angles[1];
        assert_eq!(angle.offset, 1.5);
        assert_eq!(multicam_offset_at_source(&source, "a2", 123.0), Some(1.5));
        assert_eq!(media_time_at_angle(angle, 123.0), 121.5);
        assert_eq!(shared_time_at_angle(angle, 121.5), 123.0);
        assert_eq!(shared_time_at_timeline_with_angle(angle, 0.0, 0.0, 3.0), 4.5);
        assert_eq!(multicam_offset_at_source(&source, "nope", 0.0), None);
    }

    #[test]
    fn apply_drift_analysis_negates_sloped_fit_like_web() {
        // `drift.test.ts:10-21`: intercept 0.1, 50 ppm slope;
        // multicamOffsetAt(3600) = 0.28, multicamSourceTime(100) = 100.105
        // in the lag (`b - a`) convention. Stored negated, the same
        // vectors read offset -0.28 at shared 3600 and media 100.105 at
        // shared 100 through the angle mapping.
        let model = fit_multicam_drift_model(&[
            drift_observation(0.0, 0.1, 1.0),
            drift_observation(1800.0, 0.19, 0.9),
            drift_observation(3600.0, 0.28, 1.0),
        ]);
        let mut source = take1();
        source.angles[1].offset = 0.0;
        apply_drift_analysis(&mut source, "a2", &model).unwrap();
        let angle = &source.angles[1];
        assert!((angle.drift_intercept_seconds - -0.1).abs() < 1e-6);
        assert!((angle.drift_seconds_per_second * 1_000_000.0 - -50.0).abs() < 0.01);
        assert!((multicam_offset_at_source(&source, "a2", 3600.0).unwrap() - -0.28).abs() < 1e-6);
        assert!((media_time_at_angle(angle, 100.0) - 100.105).abs() < 1e-6);
        assert!((shared_time_at_angle(angle, 100.105) - 100.0).abs() < 1e-6);
        // Applying must not rewrite the constant offset (see deviations).
        assert_eq!(angle.offset, 0.0);
    }

    #[test]
    fn apply_drift_analysis_negates_fixed_offset_like_web() {
        // `drift.test.ts:23-46` (same signals as the analyze test
        // above): a target delayed by 0.2 s fits intercept +0.2 in
        // lag terms, so the stored angle offset is -0.2 and a sound
        // at shared 5.0 sits at target media 5.2.
        let sample_rate = 1000.0;
        let reference: Vec<f32> = (0..12_000_usize)
            .map(|index| {
                ((index as f64 * 0.071).sin() * 0.6 + (index as f64 * 0.019).sin() * 0.3) as f32
            })
            .collect();
        let mut target = vec![0.0_f32; reference.len()];
        target[200..].copy_from_slice(&reference[..reference.len() - 200]);
        let options = MulticamDriftAnalysisOptions {
            block_seconds: Some(2.0),
            interval_seconds: Some(3.0),
            max_offset_seconds: Some(0.5),
            analysis_sample_rate: Some(250.0),
        };
        let model = analyze_multicam_drift(&reference, &target, sample_rate, &options);
        let mut source = take1();
        source.angles[1].offset = 0.0;
        apply_drift_analysis(&mut source, "a2", &model).unwrap();
        let angle = &source.angles[1];
        assert!(
            (angle.drift_intercept_seconds - -0.2).abs() < 0.005,
            "got {angle:?}"
        );
        assert!((multicam_offset_at_source(&source, "a2", 37.0).unwrap() - -0.2).abs() < 0.01);
        assert!((media_time_at_angle(angle, 5.0) - 5.2).abs() < 0.01);
    }

    #[test]
    fn apply_drift_analysis_refusals_leave_source_untouched() {
        let model = fit_multicam_drift_model(&[drift_observation(0.0, 0.1, 1.0)]);
        let mut source = take1();
        source.angles[1].drift_intercept_seconds = 9.0;
        assert_eq!(
            apply_drift_analysis(&mut source, "nope", &model).unwrap_err(),
            "That angle is not part of the multicam source.".to_string()
        );
        // The zero model (no valid observations) must not clear drift.
        let empty = fit_multicam_drift_model(&[]);
        assert_eq!(
            apply_drift_analysis(&mut source, "a2", &empty).unwrap_err(),
            "The drift analysis has no usable observations.".to_string()
        );
        let nan = MulticamDriftModel {
            intercept_seconds: f64::NAN,
            seconds_per_second: 0.0,
            parts_per_million: 0.0,
            confidence: 1.0,
            observations: Vec::new(),
        };
        assert_eq!(
            apply_drift_analysis(&mut source, "a2", &nan).unwrap_err(),
            "The drift analysis has no usable observations.".to_string()
        );
        assert_eq!(source.angles[1].drift_intercept_seconds, 9.0);
    }

    #[test]
    fn multicam_clip_at_time_uses_stored_drift() {
        let model = fit_multicam_drift_model(&[
            drift_observation(0.0, 0.1, 1.0),
            drift_observation(1800.0, 0.19, 0.9),
            drift_observation(3600.0, 0.28, 1.0),
        ]);
        let clips = vec![tagged_clip("c2", "cam2", "a2", 0.0, 10.0, 0.0)];
        let mut sources = vec![take1()];
        // No drift: constant-offset mapping, unchanged (0 + 5 + 1.5).
        let at = multicam_clip_at_time(&clips, &sources, 5.0).unwrap();
        assert_eq!(at.shared_time, 6.5);
        sources[0].angles[1].offset = 0.0;
        apply_drift_analysis(&mut sources[0], "a2", &model).unwrap();
        let at = multicam_clip_at_time(&clips, &sources, 5.0).unwrap();
        assert!((at.shared_time - 4.9 / 1.00005).abs() < 1e-6, "got {}", at.shared_time);
    }

    // --- Drift display (T2880) ---

    fn drift_angle(
        id: &str,
        name: &str,
        intercept: f64,
        slope: f64,
        duration: f64,
    ) -> MulticamAngle {
        MulticamAngle {
            name: name.into(),
            drift_intercept_seconds: intercept,
            drift_seconds_per_second: slope,
            ..angle(id, "cam", 0.0, duration)
        }
    }

    #[test]
    fn format_drift_summary_goldens_signed_ms_and_ms_per_s() {
        // Stored +0.25 s intercept growing +1 ms/s over 60 s:
        // end = 0.25 + 0.001 * 60 = 0.31 s.
        let cam = drift_angle("a1", "Cam 1", 0.25, 0.001, 60.0);
        assert_eq!(
            format_drift_summary(&cam),
            "Cam 1: +250.0 ms at start, +1.000 ms/s, +310.0 ms at end"
        );
        // No drift, and negated-zero fields (applying a zero-lag
        // model stores -0.0): both normalise to +0.0, never "-0.0".
        let clean = drift_angle("a1", "Cam 1", -0.0, -0.0, 20.0);
        assert_eq!(
            format_drift_summary(&clean),
            "Cam 1: +0.0 ms at start, +0.000 ms/s, +0.0 ms at end"
        );
    }

    #[test]
    fn format_drift_summary_reflects_negated_lag_b_minus_a_sign() {
        // The analysis lag is b - a (drift.ts:119-122): intercept
        // +0.1 s, +50 ppm, i.e. lag +0.28 s at 3600 s.
        // apply_drift_analysis stores the negation (a - b), and the
        // display formats the stored fields verbatim, so every
        // component carries the opposite sign to the lag.
        let model = fit_multicam_drift_model(&[
            drift_observation(0.0, 0.1, 1.0),
            drift_observation(1800.0, 0.19, 0.9),
            drift_observation(3600.0, 0.28, 1.0),
        ]);
        let mut source = take1();
        source.angles[1].duration = 3600.0;
        apply_drift_analysis(&mut source, "a2", &model).unwrap();
        assert_eq!(
            format_drift_summary(&source.angles[1]),
            "Cam 2: -100.0 ms at start, -0.050 ms/s, -280.0 ms at end"
        );
    }

    #[test]
    fn drift_table_rows_golden_in_slice_order_and_empty() {
        let angles = vec![
            drift_angle("a1", "Cam 1", 0.25, 0.001, 60.0),
            drift_angle("a2", "Cam 2", -0.1, -0.00005, 3600.0),
        ];
        let rows = drift_table_rows(&angles);
        assert_eq!(
            rows,
            vec![
                DriftTableRow {
                    angle_name: "Cam 1".to_string(),
                    intercept_ms: "+250.0 ms".to_string(),
                    rate_ms_per_s: "+1.000 ms/s".to_string(),
                    end_offset_ms: "+310.0 ms".to_string(),
                },
                DriftTableRow {
                    angle_name: "Cam 2".to_string(),
                    intercept_ms: "-100.0 ms".to_string(),
                    rate_ms_per_s: "-0.050 ms/s".to_string(),
                    end_offset_ms: "-280.0 ms".to_string(),
                },
            ]
        );
        assert!(drift_table_rows(&[]).is_empty());
    }

    #[test]
    fn drift_display_sanitizes_each_non_finite_component() {
        // NaN intercept poisons start and end; the finite rate shows.
        let nan_intercept = drift_angle("a1", "Cam 1", f64::NAN, 0.001, 60.0);
        assert_eq!(
            format_drift_summary(&nan_intercept),
            "Cam 1: — at start, +1.000 ms/s, — at end"
        );
        // Infinite slope: rate and end unavailable, start intact.
        let inf_slope = drift_angle("a1", "Cam 1", 0.1, f64::INFINITY, 60.0);
        assert_eq!(
            format_drift_summary(&inf_slope),
            "Cam 1: +100.0 ms at start, —, — at end"
        );
        // NaN duration poisons only the end total.
        let nan_duration = drift_angle("a1", "Cam 1", 0.1, 0.001, f64::NAN);
        assert_eq!(
            format_drift_summary(&nan_duration),
            "Cam 1: +100.0 ms at start, +1.000 ms/s, — at end"
        );
        // Finite seconds whose ms conversion overflows: no "+inf ms".
        let overflow = drift_angle("a1", "Cam 1", 1e308, 0.0, 1.0);
        assert_eq!(
            format_drift_summary(&overflow),
            "Cam 1: — at start, +0.000 ms/s, — at end"
        );
        // The table builder sanitises per cell the same way.
        let rows = drift_table_rows(&[nan_intercept]);
        assert_eq!(rows[0].intercept_ms, "—");
        assert_eq!(rows[0].rate_ms_per_s, "+1.000 ms/s");
        assert_eq!(rows[0].end_offset_ms, "—");
    }

    #[test]
    fn worst_drift_angle_picks_largest_reached_correction() {
        assert_eq!(worst_drift_angle(&[]), None);
        // a2 reaches 0.2 s by its end; a1 peaks at 0.01 s.
        let angles = vec![
            drift_angle("a1", "Cam 1", 0.01, 0.0, 20.0),
            drift_angle("a2", "Cam 2", 0.0, 0.002, 100.0),
        ];
        assert_eq!(
            worst_drift_angle(&angles).map(|a| a.id.as_str()),
            Some("a2")
        );
        // The metric is the endpoint peak, not the end value: a1's
        // +0.2 s start correction cancels to 0 by the end, yet it
        // still outranks a2's 0.15 s end correction.
        let cancelling = vec![
            drift_angle("a1", "Cam 1", 0.2, -0.01, 20.0),
            drift_angle("a2", "Cam 2", 0.0, 0.0075, 20.0),
        ];
        assert_eq!(
            worst_drift_angle(&cancelling).map(|a| a.id.as_str()),
            Some("a1")
        );
    }

    #[test]
    fn worst_drift_angle_ties_resolve_to_earliest() {
        let first = drift_angle("a1", "Cam 1", 0.1, 0.0, 10.0);
        let second = drift_angle("a2", "Cam 2", -0.1, 0.0, 10.0);
        let third = drift_angle("a3", "Cam 3", 0.0, 0.01, 10.0);
        // All three peak at 0.1 s (start, negated start, end).
        let angles = vec![first.clone(), second.clone(), third];
        assert_eq!(
            worst_drift_angle(&angles).map(|a| a.id.as_str()),
            Some("a1")
        );
        let reversed = vec![second, first];
        assert_eq!(
            worst_drift_angle(&reversed).map(|a| a.id.as_str()),
            Some("a2")
        );
        // All-zero drift is a tie too: the first angle wins.
        let clean = vec![
            drift_angle("a1", "Cam 1", 0.0, 0.0, 10.0),
            drift_angle("a2", "Cam 2", 0.0, 0.0, 10.0),
        ];
        assert_eq!(
            worst_drift_angle(&clean).map(|a| a.id.as_str()),
            Some("a1")
        );
    }

    #[test]
    fn worst_drift_angle_skips_non_finite_angles() {
        let small = drift_angle("a9", "Cam 9", 0.001, 0.0, 10.0);
        // NaN intercept, infinite slope, and a NaN slope over a
        // zero duration (whose end is NaN despite the finite start)
        // are all skipped in favour of the finite angle.
        let angles = vec![
            drift_angle("a1", "Cam 1", f64::NAN, 0.0, 10.0),
            drift_angle("a2", "Cam 2", 0.0, f64::INFINITY, 10.0),
            drift_angle("a3", "Cam 3", 5.0, f64::NAN, 0.0),
            small,
        ];
        assert_eq!(
            worst_drift_angle(&angles).map(|a| a.id.as_str()),
            Some("a9")
        );
        let all_bad = vec![
            drift_angle("a1", "Cam 1", f64::NAN, 0.0, 10.0),
            drift_angle("a2", "Cam 2", 0.0, 0.0, f64::NAN),
        ];
        assert_eq!(worst_drift_angle(&all_bad), None);
    }
}
