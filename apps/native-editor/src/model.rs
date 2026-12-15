//! Rust model of the OpenReel project file (`.oreel` / `.openreel` JSON).
//!
//! Source of truth (TypeScript):
//! - `packages/core/src/types/project.ts` — `Project`, `ProjectSettings`,
//!   `Sequence`, `MediaLibrary`, `MediaItem`, `MediaMetadata`, bins.
//! - `packages/core/src/types/timeline.ts` — `Timeline`, `Track`, `Clip`,
//!   `Effect`, `Transform`, `Keyframe`, `Subtitle` (captions), `Transition`,
//!   `Marker`, audio racks/buses.
//! - `packages/core/src/text/types.ts` — `TextClip`, `TextStyle`.
//! - `packages/core/src/graphics/types.ts` — `ShapeClip`, `SVGClip`,
//!   `StickerClip`.
//! - `packages/core/src/storage/project-serializer.ts` — the on-disk
//!   envelope (`ProjectFile`, schema `1.2.0`): a `.oreel` file is
//!   `{version, minimumReaderVersion?, capabilities?, project}`, optionally
//!   with a `metadata` block. Media `blob`/`fileHandle` are stripped to
//!   `null` on export, which is why those fields are `Option<Value>` here.
//!
//! Mapping notes:
//! - Field names match the TS JSON exactly via
//!   `#[serde(rename_all = "camelCase")]` (with explicit renames where the
//!   camelCase rule would differ, e.g. `rotate3d`, and for the `type` key).
//! - There is no per-kind clip enum in TS: video/audio/image clips are the
//!   single unified `Clip` on a track's `clips` list (the kind comes from
//!   the referenced `MediaItem.type`); text/shape/svg/sticker clips live in
//!   separate `Project` arrays (`textClips`, `shapeClips`, ...) linked by
//!   `trackId`; captions are `Subtitle`s on the `Timeline`, not track clips.
//! - Unknown fields are preserved, not dropped: every struct carries a
//!   flattened `extra: BTreeMap<String, Value>` (mandated on `Project` and
//!   `Clip`; applied uniformly here). Deep TS subsystems that are not yet
//!   ported (stabilisation, VR/OCIO settings, motion and compound
//!   compositions, template instances, saved styles, ...) are typed as
//!   `serde_json::Value` so they round-trip verbatim until they earn a
//!   real struct. Colour grading earned its typed carrier at T2550
//!   ([`ClipColorGrading`]); only its LUT tables stay `Value` inside it.
//!   Likewise `Project.linkedCompositions` earned its typed master
//!   carrier at T2688 ([`LinkedComposition`]); only the nested
//!   `GraphicTemplate` payload (and `graphicInstances`/
//!   `compoundClips` themselves) stay verbatim `Value` until ported.
//! - Open-ended TS string unions (effect/transition/easing/blend types,
//!   labels, roles) are `String`; closed two-to-five-member unions that
//!   select behaviour (`MediaType`, `TrackType`) are enums.
//! - TS `number` maps to `f64` for times/rates/ratios and `i64` for counts,
//!   pixel dimensions and epoch milliseconds, so fixtures re-serialise with
//!   their original integral/float shape where the TS writer emitted ints.
//!   A TS `field?: T | null` becomes `Option<T>` with
//!   `skip_serializing_if = "Option::is_none"`, so an explicit JSON `null`
//!   re-serialises as an absent key (the TS readers treat the two alike).
//! - Legacy load-time normalisation in
//!   `storage/project-serializer.ts` (sequence ensuring,
//!   keyframe/easing rewrites) is NOT ported yet; this model targets
//!   the current `1.2.0` shape the fixtures use. The T2598 sequence
//!   carrier ports only the per-entry drop half of web
//!   `ensureSequences` (`timeline/sequences.ts:162-172`): malformed
//!   `sequences` entries drop at load (see
//!   `deserialize_lenient_sequences`), but creating `seq_main`,
//!   first-wins id dedupe, active/open-id repair, the active-mirror
//!   flush (`syncActiveSequence`) and the `compoundClips` nest
//!   projection are NOT ported in this module — app/editor wiring,
//!   STOP-report at T2598. Legacy compound lifting (web step 2) IS
//!   ported as the pure [`lift_legacy_compound_clips`] helper
//!   (T2687), not yet wired into the load path (STOP-report beside
//!   `ensure_sequences_lite_on_load` in `app.rs`). The evidenced text
//!   repairs ARE ported at serde level: a missing `TextClip.style`/
//!   `transform` and missing `TextStyle` fields (incl. `fontWeight`)
//!   default to `DEFAULT_TEXT_STYLE`/`DEFAULT_TEXT_TRANSFORM`
//!   (`text/types.ts:279-299`), and malformed `bins`/`smartBins`
//!   entries are dropped per-entry instead of failing the load.
//!   Key order and whitespace are not preserved (struct field order +
//!   sorted `extra`).

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::multicam::MulticamSource;

/// On-disk schema version written by
/// `packages/core/src/storage/project-serializer.ts` (`SCHEMA_VERSION`).
pub const SCHEMA_VERSION: &str = "1.2.0";

/// Minimum clip duration (seconds) applied by
/// [`sanitize_timeline_times`]: finite durations below it (including
/// `0.0` and negatives) floor up to it. Mirrors
/// `inspector::MIN_CLIP_DURATION_SEC` (`f64`) and
/// `timeline::MIN_CLIP_DURATION_SEC` (`f32`), both `0.1` s — the house
/// trim floor. Defined here rather than imported so the model layer
/// stays dependency-free.
pub const MIN_CLIP_DURATION_SEC: f64 = 0.1;

/// `mediaId` prefix of a nest clip: a timeline clip nesting the
/// sequence `<id>` carries `mediaId == "compound:<id>"` (web
/// `buildNestClip`, `timeline/sequences.ts:507-512`; design contract
/// `sequences.ts:14-20`). There is no `Clip.sequenceId` on the wire —
/// see [`Clip::nested_sequence_id`].
pub const COMPOUND_MEDIA_ID_PREFIX: &str = "compound:";

fn default_one() -> f64 {
    1.0
}

fn default_true() -> bool {
    true
}

// `TextStyle`/text defaults below mirror `DEFAULT_TEXT_STYLE`
// (`packages/core/src/text/types.ts:279-291`) exactly; they fill
// missing fields on legacy/partial styles at load (the TS repair is
// `normalizeProjectTextStyles`, `project-serializer.ts:282-298`).
fn default_text_font_family() -> String {
    "Inter".to_string()
}

fn default_text_font_size() -> f64 {
    48.0
}

/// `DEFAULT_TEXT_STYLE.fontWeight` (`text/types.ts:282`): `"bold"` is a
/// legal `FontWeight` (`text/types.ts:169-180`), unlike the `null`
/// `Value` a bare `#[serde(default)]` would produce for a missing key.
fn default_text_font_weight() -> Value {
    Value::String("bold".to_string())
}

fn default_text_font_style() -> String {
    "normal".to_string()
}

fn default_text_color() -> String {
    "#ffffff".to_string()
}

fn default_text_align() -> String {
    "center".to_string()
}

fn default_vertical_align() -> String {
    "middle".to_string()
}

fn default_text_line_height() -> f64 {
    1.2
}

fn default_text_letter_spacing() -> f64 {
    0.0
}

/// Lenient `Project.bins` deserializer (audit R2): parse entries as
/// opaque `Value`s and drop any that fail `MediaBin` validation,
/// mirroring the per-entry drop in `media/bins.ts:170-184`
/// (`normalizeBins`) instead of failing the whole project load.
fn deserialize_lenient_media_bins<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<MediaBin>>, D::Error>
where
    D: Deserializer<'de>,
{
    let values = Option::<Vec<Value>>::deserialize(deserializer)?;
    Ok(values.map(|values| {
        values
            .into_iter()
            .filter_map(|value| serde_json::from_value::<MediaBin>(value).ok())
            .collect()
    }))
}

/// Lenient `Project.smart_bins` deserializer (audit R2): same
/// per-entry drop as [`deserialize_lenient_media_bins`], mirroring
/// `media/smart-bins.ts:49-67` (`normalizeSmartBins`).
fn deserialize_lenient_smart_bins<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<SmartBin>>, D::Error>
where
    D: Deserializer<'de>,
{
    let values = Option::<Vec<Value>>::deserialize(deserializer)?;
    Ok(values.map(|values| {
        values
            .into_iter()
            .filter_map(|value| serde_json::from_value::<SmartBin>(value).ok())
            .collect()
    }))
}

/// Lenient `Project.multicam_sources` deserializer (spec §3.1): absent
/// is handled by `#[serde(default)]`; `null`/non-array yields empty
/// and malformed entries drop per-entry, mirroring
/// `multicam::multicam_sources_from_value` and the web compat posture
/// (`multicam-compat.test.ts:15-19`) instead of failing the whole load.
fn deserialize_lenient_multicam_sources<'de, D>(
    deserializer: D,
) -> Result<Vec<MulticamSource>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Array(entries)) => entries
            .into_iter()
            .filter_map(|entry| serde_json::from_value::<MulticamSource>(entry).ok())
            .collect(),
        _ => Vec::new(),
    })
}

/// Lenient `Project.sequences` deserializer (T2598): absent is
/// handled by `#[serde(default)]`; `null`/non-array yields `None`,
/// and malformed entries drop per-entry instead of failing the
/// whole load. This mirrors the drop half of web `ensureSequences`
/// (`timeline/sequences.ts:162-172`: keep entries passing
/// `isSequence`, i.e. string `id`/`name`, a `timeline` with a
/// `tracks` array, and a present `settings`) and the
/// bins/smart-bins/multicam posture above. An entry is malformed
/// here when [`Sequence`] validation fails (non-string `id`/`name`,
/// missing numeric `settings` fields, a `timeline` whose
/// tracks/clips fail their own validation, ...); a present-but-empty
/// array yields `Some(vec![])`, which the field's
/// `skip_serializing_if` omits on serialize (pre-sequences shape).
/// Web's first-wins id dedupe (`sequences.ts:171-172`) is NOT
/// ported: duplicate sequence ids stay verbatim, like duplicate
/// clip/track ids elsewhere in this model.
fn deserialize_lenient_sequences<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<Sequence>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Array(entries)) => Some(
            entries
                .into_iter()
                .filter_map(|entry| serde_json::from_value::<Sequence>(entry).ok())
                .collect(),
        ),
        _ => None,
    })
}

/// `Project.sequences` skip predicate: absent and empty both omit
/// the `sequences` key (the multicam precedent: empty reads as the
/// pre-feature shape and is not re-invented on save).
fn sequences_none_or_empty(sequences: &Option<Vec<Sequence>>) -> bool {
    match sequences {
        None => true,
        Some(entries) => entries.is_empty(),
    }
}

/// Lenient `Project.linked_compositions` deserializer (T2688):
/// absent is handled by `#[serde(default)]`; `null`/non-array yields
/// `None`, and malformed entries drop per-entry instead of failing
/// the whole load. This mirrors
/// [`deserialize_lenient_sequences`] and the multicam/masks posture
/// above (per-entry drop instead of load failure). An entry is
/// malformed here when [`LinkedComposition`] validation fails
/// (missing/wrong-typed `id`/`name`/`template`/`createdAt`/
/// `modifiedAt`/`revision` — web writers emit all six, and no web
/// load repair/normalisation for this field is evidenced); a
/// present-but-empty (or all-dropped) array yields `Some(vec![])`,
/// which the field's skip predicate omits on serialize. Duplicate
/// ids stay verbatim, like duplicate clip/sequence ids elsewhere.
fn deserialize_lenient_linked_compositions<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<LinkedComposition>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Array(entries)) => Some(
            entries
                .into_iter()
                .filter_map(|entry| serde_json::from_value::<LinkedComposition>(entry).ok())
                .collect(),
        ),
        _ => None,
    })
}

/// `Project.linked_compositions` skip predicate: absent and empty
/// both omit the `linkedCompositions` key (the sequences precedent:
/// empty reads as the pre-feature shape and is not re-invented on
/// save).
fn linked_compositions_none_or_empty(
    linked_compositions: &Option<Vec<LinkedComposition>>,
) -> bool {
    match linked_compositions {
        None => true,
        Some(entries) => entries.is_empty(),
    }
}

/// Lenient `Project.masks` deserializer (T2599 STOP A): absent is
/// handled by `#[serde(default)]`; `null`/non-array yields empty
/// and malformed entries drop per-entry, mirroring
/// [`deserialize_lenient_multicam_sources`] instead of failing the
/// whole load. An entry is malformed here when [`ProjectMask`]
/// validation fails (non-string/missing `id`/`clipId`/`type`, a
/// wrong-typed known scalar such as `feathering: "hot"`, ...).
/// Nested salvage inside a kept entry mirrors the inspector's
/// `Value` reader (`inspector::mask_entry_from_value`): malformed
/// path points, handles and keyframes drop at their own level
/// instead of taking the whole mask with them (see the
/// `deserialize_lenient_*` helpers below and [`ProjectMask`]).
fn deserialize_lenient_masks<'de, D>(deserializer: D) -> Result<Vec<ProjectMask>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Array(entries)) => entries
            .into_iter()
            .filter_map(|entry| serde_json::from_value::<ProjectMask>(entry).ok())
            .collect(),
        _ => Vec::new(),
    })
}

/// Lenient `ProjectMask.keyframes` deserializer (T2599): absent is
/// handled by `#[serde(default)]`; `null`/non-array yields empty
/// and malformed keyframes drop per-keyframe, mirroring the
/// inspector skipping non-object/non-numeric-time keyframes
/// (`inspector::mask_entry_from_value`) instead of dropping the
/// whole mask. A keyframe is kept only when it carries the
/// TS-required `id`/`time`/`path`/`easing` fields
/// (`mask-engine.ts:45-50`); web writers always emit all four.
fn deserialize_lenient_mask_keyframes<'de, D>(
    deserializer: D,
) -> Result<Vec<MaskKeyframe>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Array(entries)) => entries
            .into_iter()
            .filter_map(|entry| serde_json::from_value::<MaskKeyframe>(entry).ok())
            .collect(),
        _ => Vec::new(),
    })
}

/// Lenient `BezierPath.points` deserializer (T2599): absent is
/// handled by `#[serde(default)]`; `null`/non-array yields empty
/// and malformed points drop per-point, mirroring the inspector
/// (`points.iter().filter_map(mask_point_from_value)`,
/// `inspector::mask_entry_from_value`) instead of dropping the
/// whole mask.
fn deserialize_lenient_bezier_points<'de, D>(
    deserializer: D,
) -> Result<Vec<BezierPoint>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Array(entries)) => entries
            .into_iter()
            .filter_map(|entry| serde_json::from_value::<BezierPoint>(entry).ok())
            .collect(),
        _ => Vec::new(),
    })
}

/// Lenient `BezierPoint.handle_in`/`handle_out` deserializer
/// (T2599): absent is handled by `#[serde(default)]`;
/// `null`/non-object/malformed handles yield `None`, mirroring the
/// inspector dropping just the handle and keeping the point as a
/// corner (`inspector::mask_point_from_value`) instead of dropping
/// the point (or the mask).
fn deserialize_lenient_mask_handle<'de, D>(deserializer: D) -> Result<Option<Point>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(v @ Value::Object(_)) => serde_json::from_value::<Point>(v).ok(),
        _ => None,
    })
}

/// Lenient `BezierPath` deserializer (T2599, for `ProjectMask.path`
/// and `MaskKeyframe.path`): absent is handled by
/// `#[serde(default)]`; `null`/non-object/malformed values yield
/// the default empty closed path, mirroring the inspector reading
/// a missing path as no points + `closed: true`
/// (`inspector::mask_entry_from_value`) instead of dropping the
/// enclosing mask/keyframe.
fn deserialize_lenient_bezier_path<'de, D>(deserializer: D) -> Result<BezierPath, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(v @ Value::Object(_)) => {
            serde_json::from_value::<BezierPath>(v).unwrap_or_default()
        }
        _ => BezierPath::default(),
    })
}

/// Lenient `BezierPath.closed` deserializer (T2599):
/// `null`/non-bool yields `true`, mirroring the inspector's
/// `as_bool().unwrap_or(true)` (every web creator sets `closed`).
fn deserialize_lenient_bezier_closed<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Bool(closed)) => closed,
        _ => true,
    })
}

/// Lenient `Clip.color_grading` deserializer (T2550): absent/`null`/
/// non-object values yield `None`, and an object that fails
/// [`ClipColorGrading`] validation (e.g. a wrong-typed known field)
/// also yields `None` — the whole grade drops per-object, mirroring
/// the per-entry multicam drop above, instead of failing the whole
/// project load. A well-formed web grade is preserved typed, with
/// unknown keys in [`ClipColorGrading::extra`] (and the nested
/// structs' own `extra`s), so it round-trips.
fn deserialize_lenient_color_grading<'de, D>(
    deserializer: D,
) -> Result<Option<ClipColorGrading>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(v @ Value::Object(_)) => serde_json::from_value::<ClipColorGrading>(v).ok(),
        _ => None,
    })
}

/// The `.oreel` file envelope: `{version, project, ...}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFile {
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_reader_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
    pub project: Project,
    /// Unknown envelope keys (e.g. the optional `metadata` export block).
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Pack a dotted version (`"1.2.0"`) as `major * 1_000_000 + minor * 1_000
/// + patch`, padding missing components with `0` (mirroring
/// `compareVersions` in `packages/core/src/storage/project-serializer.ts`,
/// which pads to three components). Returns `None` for anything that is
/// not one to three dot-separated decimal components below `1000` each
/// (the packing base, so distinct versions cannot collide).
///
/// `const` and hand-rolled as a byte loop (no `str::split` / iterator /
/// `parse`, which are not usable in const contexts) so the same packing
/// can run at compile time for [`CURRENT_SCHEMA_VERSION_PACKED`]. The
/// `>= 1_000` bail during accumulation replaces the former
/// `part.parse().ok()?`: it rejects exactly the values the old check
/// rejected, and because it fires as soon as a component reaches
/// `1_000`, neither `value` (at most `999 * 10 + 9`) nor `packed`
/// (at most three components below `1_000`) can overflow `u64`.
const fn pack_dotted_version(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    let mut packed: u64 = 0;
    let mut components = 0usize;
    let mut value: u64 = 0;
    let mut part_len = 0usize;
    let mut i = 0usize;
    while i <= bytes.len() {
        if i == bytes.len() || bytes[i] == b'.' {
            if part_len == 0 || components >= 3 {
                return None;
            }
            packed = packed * 1_000 + value;
            components += 1;
            value = 0;
            part_len = 0;
        } else {
            let digit = match bytes[i] {
                b'0'..=b'9' => (bytes[i] - b'0') as u64,
                _ => return None,
            };
            value = value * 10 + digit;
            if value >= 1_000 {
                return None;
            }
            part_len += 1;
        }
        i += 1;
    }
    while components < 3 {
        packed *= 1_000;
        components += 1;
    }
    Some(packed)
}

fn schema_version_value_as_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => {
            if text.contains('.') {
                pack_dotted_version(text)
            } else {
                text.parse::<u64>().ok()
            }
        }
        _ => None,
    }
}

/// [`SCHEMA_VERSION`] packed once at compile time (see the
/// `pack_dotted_version` byte loop). A malformed edit to
/// `SCHEMA_VERSION` (a component `>= 1000`, more than three
/// components, a non-digit, ...) now fails compilation instead of
/// panicking on the first project load — deliberately no silent
/// zero fallback, which would mismatch every project file
/// (T958 item 5).
pub const CURRENT_SCHEMA_VERSION_PACKED: u64 = match pack_dotted_version(SCHEMA_VERSION) {
    Some(packed) => packed,
    None => panic!("SCHEMA_VERSION is a dotted numeric version"),
};

fn current_schema_version_packed() -> u64 {
    CURRENT_SCHEMA_VERSION_PACKED
}

/// The version as written in the document (`"1.2.0"`, `9`, ...), for use
/// in error messages. `None` when no usable version key is present.
fn schema_version_display(value: &Value) -> Option<String> {
    let object = value.as_object()?;
    for key in ["version", "schemaVersion"] {
        match object.get(key) {
            Some(Value::String(text)) => return Some(text.clone()),
            Some(Value::Number(number)) => return Some(number.to_string()),
            _ => {}
        }
    }
    None
}

/// Extract the schema version from a project-file JSON document, as a
/// packed `u64` (dotted components packed base-1000; see the helper
/// above).
///
/// The real on-disk shape (in this module and in
/// `packages/core/src/storage/project-serializer.ts`) is the
/// [`ProjectFile`] envelope: the serde name of `ProjectFile.version` is
/// `"version"` and its value is the dotted string [`SCHEMA_VERSION`]
/// (`"1.2.0"`), so an envelope yields `Some(1_002_000)`. A
/// `"schemaVersion"` key is accepted as a fallback (current writers
/// never emit one); a numeric JSON value or a plain integer string
/// under either key is returned verbatim. A bare [`Project`] document
/// normally yields `None`: `Project` has no version field, and the
/// loader (`project_io::load_project_model`) wraps bare projects in a
/// fresh envelope at [`SCHEMA_VERSION`] instead. Missing keys,
/// wrong-typed values (bool/object/array/null/negative), and
/// non-numeric strings also yield `None`.
pub fn project_schema_version(value: &Value) -> Option<u64> {
    let object = value.as_object()?;
    for key in ["version", "schemaVersion"] {
        if let Some(version) = object.get(key).and_then(schema_version_value_as_u64) {
            return Some(version);
        }
    }
    None
}

/// Bring a project-file JSON document to [`SCHEMA_VERSION`], operating
/// purely on the [`Value`] (no typed round-trip, so unknown keys and
/// key order survive untouched).
///
/// A document already at the current version is returned unchanged. Any
/// other version — older, newer, or missing/invalid — is currently an
/// error (`unsupported schema version X (current Y)`): there is nothing
/// honest to migrate *from*, because no prior schema version is
/// evidenced. Git history supports exactly one value so far:
/// `SCHEMA_VERSION` was introduced as `"1.2.0"` in `37b5473` (the unit's
/// only other commit, `ac5741e`, fixed a test raw string), and the TS
/// serializer has carried `"1.2.0"` unchanged since its initial import
/// (`6004634`/`d6bbac4`); its `migrateProject` is a version-agnostic
/// field normalisation, not a step keyed to a named prior schema. The
/// TS reader thresholds (`1.3.0`/`1.4.0`) live in
/// `minimumReaderVersion`, not in the envelope `version`, so they are
/// not treated as current here either.
///
/// Forward framework: when [`SCHEMA_VERSION`] next bumps, add one pure
/// `fn migrate_v<old>_to_v<new>(value: Value) -> Result<Value, String>`
/// per evidenced historical difference (renamed fields, ...) and chain
/// them in ascending order in the older-than-current branch below,
/// bumping the document's version key at each step, instead of widening
/// the error case. Until a prior shape is evidenced, do not invent
/// transforms.
pub fn migrate_project_value(value: Value) -> Result<Value, String> {
    let version = match project_schema_version(&value) {
        Some(version) => version,
        None => {
            return Err(format!(
                "unsupported schema version: missing or invalid version (current {SCHEMA_VERSION})"
            ));
        }
    };
    if version == current_schema_version_packed() {
        return Ok(value);
    }
    let shown = schema_version_display(&value).unwrap_or_else(|| version.to_string());
    Err(format!(
        "unsupported schema version {shown} (current {SCHEMA_VERSION})"
    ))
}

/// Alias of [`migrate_project_value`], named for the loader call site:
/// `ensure_current_schema(value)?` before deserializing a
/// [`ProjectFile`] from `value`. Not yet wired into `project_io` (see
/// the snippet in the task report); envelope documents at the current
/// version pass through unchanged, everything else is an error rather
/// than a silently reshaped or truncated load.
pub fn ensure_current_schema(value: Value) -> Result<Value, String> {
    migrate_project_value(value)
}

/// `Project` from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    /// Epoch milliseconds.
    pub created_at: i64,
    /// Epoch milliseconds.
    pub modified_at: i64,
    pub settings: ProjectSettings,
    pub media_library: MediaLibrary,
    pub timeline: Timeline,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_clips: Option<Vec<TextClip>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape_clips: Option<Vec<ShapeClip>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub svg_clips: Option<Vec<SVGClip>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker_clips: Option<Vec<StickerClip>>,
    /// All sequences, in project-panel order (`types/project.ts:152`;
    /// absent on pre-sequence projects). Each [`Sequence`] embeds its
    /// own `settings` + `timeline` — the main `timeline`/`settings`
    /// above are NOT a separate sequence slot: on the web they ARE
    /// the active sequence, mirrored live (`timeline/sequences.ts:6-13`).
    /// Lenient deserializer (T2598): `null`/non-array -> `None`,
    /// malformed entries drop per-entry, and empty is omitted on
    /// serialize. Switching the active sequence (swapping
    /// `timeline`/`settings`) is app wiring, not done here.
    #[serde(
        default,
        deserialize_with = "deserialize_lenient_sequences",
        skip_serializing_if = "sequences_none_or_empty"
    )]
    pub sequences: Option<Vec<Sequence>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_sequence_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_sequence_ids: Option<Vec<String>>,
    // Named in TS `Project` but not yet ported to structs; kept verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compound_clips: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nested_instances: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion_compositions: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion_instances: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_shaders: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphic_instances: Option<Vec<Value>>,
    // Live linked compositions (`linkedCompositions`,
    // `types/project.ts:171`; web master record in
    // `linked-comps/types.ts:16-25` — see [`LinkedComposition`]):
    // master graphic templates whose edits mirror into
    // `graphic_instances`. Lenient deserializer (T2688):
    // `null`/non-array -> `None`, malformed entries drop per-entry,
    // and empty is omitted on serialize. Option-ness is preserved
    // from the former `Option<Vec<Value>>` carrier (T2598) so absent
    // reads exactly as before and every `linked_compositions: None`
    // literal stays valid; the one byte change is a
    // present-but-empty (or fully-dropped) array collapsing to the
    // absent key on save (the sequences precedent above; web
    // `deleteLinkedComposition` likewise writes `undefined` when the
    // list empties, `linked-comps.ts:337`). This is a
    // graphic-template link, NOT a sequence nest: linked instances
    // expand to ordinary text/shape/svg clips and carry no
    // `compound:` media id (see `Clip::nested_sequence_id`). The
    // `template` payload inside each entry and `graphic_instances`
    // above stay verbatim `Value` — GraphicTemplate typing is
    // STOP-reported at T2688 (see [`LinkedComposition`]).
    #[serde(
        default,
        deserialize_with = "deserialize_lenient_linked_compositions",
        skip_serializing_if = "linked_compositions_none_or_empty"
    )]
    pub linked_compositions: Option<Vec<LinkedComposition>>,
    #[serde(
        default,
        deserialize_with = "deserialize_lenient_media_bins",
        skip_serializing_if = "Option::is_none"
    )]
    pub bins: Option<Vec<MediaBin>>,
    #[serde(
        default,
        deserialize_with = "deserialize_lenient_smart_bins",
        skip_serializing_if = "Option::is_none"
    )]
    pub smart_bins: Option<Vec<SmartBin>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_reader_version: Option<String>,
    /// Typed Premiere-style multicam sources (`multicamSources`, spec
    /// §3.1; `MulticamSource`/`MulticamAngle`/`MulticamAudioMode` shapes
    /// are owned by `crate::multicam` and reused here, not redefined).
    /// Empty on pre-multicam projects and omitted on serialize
    /// (`Vec::is_empty`), so files without the field are unchanged.
    /// Legacy `multicamGroups` is a different model (spec §2.1) and is
    /// deliberately NOT typed here; it stays verbatim in `extra`.
    #[serde(
        default,
        rename = "multicamSources",
        deserialize_with = "deserialize_lenient_multicam_sources",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub multicam_sources: Vec<MulticamSource>,
    /// Typed project-level masks (`masks`, `types/project.ts:131`
    /// `masks?: Mask[]`; web `Mask` in
    /// `packages/core/src/video/mask-engine.ts:83-125` — see
    /// [`ProjectMask`]). Empty on pre-mask projects and omitted on
    /// serialize (`Vec::is_empty`), so files without the field are
    /// unchanged. Lenient deserializer (T2599 STOP A):
    /// `null`/non-array -> empty, malformed entries drop per-entry
    /// instead of failing the whole load (the multicam posture).
    #[serde(
        default,
        rename = "masks",
        deserialize_with = "deserialize_lenient_masks",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub masks: Vec<ProjectMask>,
    /// Unknown project-level keys (e.g. `savedStyles`, `speakers`,
    /// `adjustmentLayers`, `effectPresets`, `creation`, plus
    /// legacy `multicamGroups` — a different model from
    /// `multicamSources`, deliberately untyped, spec §2.1/§3.1) are
    /// preserved here until ported.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Project {
    /// Number of items in the media library (`media_library.items`).
    pub fn total_media_count(&self) -> usize {
        self.media_library.items.len()
    }

    /// Stored sequence with `sequence_id`, in `sequences` order, or
    /// `None` when `sequences` is absent/empty or has no such id.
    ///
    /// Read-only carrier getter: unlike web `getSequence`
    /// (`timeline/sequences.ts:102-104`) it does NOT flush the active
    /// mirror first (`syncActiveSequence`, `sequences.ts:90-100` is
    /// not ported). For the *active* id the stored entry may
    /// therefore be stale relative to the live `timeline`/`settings`
    /// — the live timeline is [`Project::active_timeline`]. Pure.
    pub fn get_sequence(&self, sequence_id: &str) -> Option<&Sequence> {
        self.sequences
            .as_ref()?
            .iter()
            .find(|sequence| sequence.id == sequence_id)
    }

    /// All stored sequences in project-panel order (web
    /// `listSequences`, `timeline/sequences.ts:106-108`, minus the
    /// active-mirror flush): an empty slice when `sequences` is
    /// absent. Pure.
    pub fn list_sequences(&self) -> &[Sequence] {
        self.sequences.as_deref().unwrap_or(&[])
    }

    /// Stored entry named by `active_sequence_id`, or `None` when
    /// the id is absent or no stored sequence matches. This is the
    /// *stored* copy only; for the active sequence the live copy is
    /// `timeline`/`settings` (see [`Project::active_timeline`]).
    /// Pure.
    pub fn active_sequence(&self) -> Option<&Sequence> {
        self.get_sequence(self.active_sequence_id.as_deref()?)
    }

    /// The timeline to edit/render now: the main `timeline`, always.
    ///
    /// Native v1 keeps the main timeline canonical (sequence-tab
    /// switching is app wiring, STOP-report at T2598), so there is
    /// deliberately no lookup of the stored active entry's timeline
    /// here. Two fallbacks coincide in this one return: (a) no
    /// usable `active_sequence_id` (absent/unknown) falls back to
    /// the main timeline; (b) when the id names a stored sequence,
    /// the web invariant says this main `timeline` IS that sequence,
    /// mirrored live, while its stored copy may be stale until
    /// flushed (`timeline/sequences.ts:6-13,90-100`) — returning the
    /// stored timeline would resurrect the stale copy on web files.
    /// Pure.
    pub fn active_timeline(&self) -> &Timeline {
        &self.timeline
    }

    /// The sequence a nest `clip` points at, when it exists (web
    /// `sequenceForNestClip`, `timeline/sequences.ts:712-715`):
    /// resolves `clip`'s [`Clip::nested_sequence_id`] against the
    /// stored `sequences`. `None` for ordinary clips and for nests
    /// whose sequence is missing. Pure.
    pub fn sequence_for_nest_clip(&self, clip: &Clip) -> Option<&Sequence> {
        self.get_sequence(clip.nested_sequence_id()?)
    }

    /// Masks stored for `clip_id`, in stored order (web
    /// `MaskSection.tsx:98` reads `(project.masks ?? []).filter(
    /// mask => mask.clipId === clipId)` — exact match, no trimming
    /// or prefix semantics; combine modes are positional, so order
    /// is part of the meaning). Pure. See also the free
    /// [`masks_for_clip`] helper.
    pub fn masks_for_clip(&self, clip_id: &str) -> Vec<&ProjectMask> {
        self.masks
            .iter()
            .filter(|mask| mask.clip_id == clip_id)
            .collect()
    }

    /// Stored linked composition with `composition_id`, in stored
    /// order, or `None` when `linked_compositions` is
    /// absent/empty or has no such id (web `getLinkedComposition`,
    /// `linked-comps.ts:68-70`: exact `id` match, no trimming).
    /// Read-only carrier getter: mirroring a master edit into
    /// linked `graphic_instances` (web `editLinkedComposition` /
    /// `syncInstance`, `linked-comps.ts:274-322`) is app wiring,
    /// STOP-report at T2688 — not done here. Pure.
    pub fn get_linked_composition(
        &self,
        composition_id: &str,
    ) -> Option<&LinkedComposition> {
        self.linked_compositions
            .as_ref()?
            .iter()
            .find(|composition| composition.id == composition_id)
    }

    /// All stored linked compositions in stored order (web
    /// `listLinkedCompositions`, `linked-comps.ts:64-66`): an empty
    /// slice when `linked_compositions` is absent. Pure.
    pub fn list_linked_compositions(&self) -> &[LinkedComposition] {
        self.linked_compositions.as_deref().unwrap_or(&[])
    }
}

/// Masks stored for `clip_id` (T2599 STOP A): the free-function
/// spelling of [`Project::masks_for_clip`] — exact `clipId` match
/// (web `MaskSection.tsx:98`), in stored order. Pure.
pub fn masks_for_clip<'a>(project: &'a Project, clip_id: &str) -> Vec<&'a ProjectMask> {
    project.masks_for_clip(clip_id)
}

/// Linked composition with `composition_id` (T2688): the
/// free-function spelling of [`Project::get_linked_composition`],
/// mirroring web `getLinkedComposition(project, compositionId)`
/// (`linked-comps.ts:68-70`) — exact `id` match, `None` when absent
/// or unknown. Pure.
pub fn get_linked_composition<'a>(
    project: &'a Project,
    composition_id: &str,
) -> Option<&'a LinkedComposition> {
    project.get_linked_composition(composition_id)
}

/// Lift legacy `compoundClips` entries into stored sequences
/// (T2687): web `ensureSequences` step 2
/// (`timeline/sequences.ts:187-197`). Returns the number lifted.
/// Pure in place, no I/O. Callers wire this at load beside
/// `ensure_sequences_lite_on_load` (`app.rs`, STOP-report — not
/// wired from this module).
///
/// Per entry (`Value` carrier [`Project::compound_clips`], web
/// `CompoundClip` in `timeline/nested-sequence-engine.ts:14-23`
/// with `content.tracks: Track[]` at `:4-12`):
///
/// - `id` is preserved verbatim and required (non-empty string,
///   else skip): web keeps `compound.id` (`sequences.ts:191`, see
///   header `:21-23`) so existing nest clips (`mediaId:
///   "compound:<id>"`) resolve against the new sequence with NO
///   instance remap — `nested_instances` is untouched. No fresh
///   id is invented (web's `newId` scheme, `sequences.ts:57-59`,
///   is for brand-new sequences only).
/// - `name` is required to be a string (else skip, mirroring
///   `isSequence`'s string check, `sequences.ts:162-166`); `color`
///   is taken when a string, else `None`; `createdAt`/`modifiedAt`
///   are taken when integers, else `now_ms`.
/// - `settings` is `project.settings` cloned (web
///   `sequences.ts:192`): a compound's own optional `settings`
///   (`nested-sequence-engine.ts:21-22`, absent on legacy
///   compounds) is ignored, exactly as web step 2 ignores it.
/// - `timeline.tracks` is `content.tracks` parsed as
///   `Vec<Track>` via `serde_json::from_value`; a missing/non-array
///   `content.tracks`, or any track/clip failing [`Track`]
///   validation, skips the whole entry (native `Value` carrier
///   has no typed `content` to trust). `subtitles`/`markers` start
///   empty and every other [`Timeline`] field is empty/`None`
///   (web's literal timeline, `sequences.ts:193`; `Timeline` has
///   no `Default` impl, so fields are set explicitly). Duration
///   is computed as the max clip end ([`Timeline::max_clip_end`])
///   instead of copying `content.duration` (web
///   `sequences.ts:193`) — documented divergence: the opaque
///   carrier may omit/mangle `duration`, and every well-formed
///   web compound already has `duration == max clip end`
///   (`toCompound`, `sequences.ts:127` via
///   `sequenceContentDuration`, `:68-72`; engine creation,
///   `nested-sequence-engine.ts:78-80,109`).
///
/// Dedupe is first-wins against existing stored sequence ids and
/// ids lifted earlier in this pass (web `seen`,
/// `sequences.ts:171-172,189-190`); a malformed entry does not
/// claim its id, so a later well-formed entry with the same id
/// still lifts.
///
/// Deliberately untouched: the `compound_clips` entries
/// themselves (kept verbatim — web step 2 also keeps them and
/// step 4 recomputes the derived projection via
/// `withNestProjection`, `sequences.ts:141-155,211-212`, legacy
/// entries surviving when no sequence id matches at `:149-151`;
/// the native projection is not ported, so v1 is lift-only),
/// `active_sequence_id`/`open_sequence_ids`, and the live
/// `timeline`/`settings` mirror. Idempotent: a second call lifts
/// `0` (every lifted id now exists as a sequence).
pub fn lift_legacy_compound_clips(project: &mut Project, now_ms: i64) -> usize {
    let entries = project.compound_clips.clone().unwrap_or_default();
    if entries.is_empty() {
        return 0;
    }
    let mut seen: Vec<String> = project
        .list_sequences()
        .iter()
        .map(|sequence| sequence.id.clone())
        .collect();
    let mut lifted = 0usize;
    for entry in &entries {
        let Some(id) = entry
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if seen.iter().any(|seen_id| seen_id == id) {
            continue;
        }
        let Some(name) = entry.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(tracks_value) = entry
            .get("content")
            .and_then(|content| content.get("tracks"))
        else {
            continue;
        };
        let Ok(tracks) = serde_json::from_value::<Vec<Track>>(tracks_value.clone()) else {
            continue;
        };
        let mut timeline = Timeline {
            tracks,
            subtitles: Vec::new(),
            duration: 0.0,
            markers: Vec::new(),
            beat_markers: None,
            beat_analysis: None,
            background_fill_mode: None,
            layout_background_color: None,
            master_audio_rack: None,
            master_plugin_rack: None,
            audio_buses: None,
            mixer_snapshots: None,
            extra: BTreeMap::new(),
        };
        timeline.duration = timeline.max_clip_end();
        let timestamp = |key: &str| {
            entry
                .get(key)
                .and_then(Value::as_i64)
                .unwrap_or(now_ms)
        };
        let sequence = Sequence {
            id: id.to_string(),
            name: name.to_string(),
            settings: project.settings.clone(),
            timeline,
            in_point: None,
            out_point: None,
            color: entry
                .get("color")
                .and_then(Value::as_str)
                .map(str::to_string),
            bin_id: None,
            source_track_ids: None,
            created_at: timestamp("createdAt"),
            modified_at: timestamp("modifiedAt"),
            extra: BTreeMap::new(),
        };
        seen.push(sequence.id.clone());
        project
            .sequences
            .get_or_insert_with(Vec::new)
            .push(sequence);
        lifted += 1;
    }
    lifted
}

/// `ProjectMask`: one web `Mask` (`mask-engine.ts:83-125`), stored
/// project-level on [`Project::masks`] (`types/project.ts:131`)
/// with a `clipId` naming the clip it applies to — there is no
/// mask field on [`Clip`]. The T2599 STOP A typed carrier
/// replacing the former verbatim `extra["masks"]`; unknown keys at
/// every level (mask, path, point, handle, keyframe) round-trip
/// in the flattened `extra`s.
///
/// Defaults mirror the inspector's `Value` reader and the web
/// fresh-mask values (`createEditorMask`,
/// `apps/web/src/services/clip-masks.ts:25-26`): absent
/// `feathering`/`expansion` -> `0`, absent `opacity` -> `1`,
/// absent `inverted` -> `false`, absent `path` -> the default
/// empty closed [`BezierPath`], absent `keyframes` -> empty (see
/// [`deserialize_lenient_bezier_path`]). The optional web fields
/// (`sourceClipId`, `matteSource`, `combine`, `appliesTo`, `space`)
/// stay absent when absent — the inspector applies its semantic
/// defaults at seed time (missing `combine` reads as intersect,
/// `matteSource` as bounds, `appliesTo` as visibility), not at
/// storage time — so a web file that omits them re-serialises
/// without inventing keys. Union spellings (`type`, `matteSource`,
/// `combine`, `appliesTo`, `space`, keyframe `easing`) are kept as
/// verbatim `String`s (the `Keyframe.easing` precedent): an
/// unknown future spelling round-trips here and is interpreted —
/// unknown `type` drops, unknown `combine`/`matteSource`/
/// `appliesTo` falls back — by the inspector's `from_web_str`
/// readers. Values are stored raw: range clamping (feathering
/// `0..=100`, expansion `-100..=100`, opacity `0..=1`, path
/// fractions `0..=1`) belongs to the inspector's sanitize pass, as
/// with [`ClipColorGrading`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMask {
    pub id: String,
    /// Clip this mask applies to (`Mask.clipId`).
    pub clip_id: String,
    /// `Mask.type`: `"shape" | "drawn" | "track-matte"` on web
    /// (kept as its TS string spelling — see the struct docs).
    #[serde(rename = "type")]
    pub mask_type: String,
    /// Mask path (`Mask.path`); absent reads as the default empty
    /// closed path (see the struct docs).
    #[serde(
        default,
        deserialize_with = "deserialize_lenient_bezier_path"
    )]
    pub path: BezierPath,
    /// Feather width in px (`Mask.feathering`); `0` when absent.
    #[serde(default)]
    pub feathering: f64,
    /// Whether the matte is inverted (`Mask.inverted`); `false`
    /// when absent.
    #[serde(default)]
    pub inverted: bool,
    /// Mask expansion in px (`Mask.expansion`); `0` when absent.
    #[serde(default)]
    pub expansion: f64,
    /// Matte opacity `0..=1` (`Mask.opacity`); `1` when absent.
    #[serde(default = "default_one")]
    pub opacity: f64,
    /// Path keyframes (`Mask.keyframes`); empty when absent.
    /// Malformed keyframes drop per-keyframe (see
    /// [`deserialize_lenient_mask_keyframes`]).
    #[serde(
        default,
        deserialize_with = "deserialize_lenient_mask_keyframes"
    )]
    pub keyframes: Vec<MaskKeyframe>,
    /// Track-matte source clip id (`Mask.sourceClipId`); stored
    /// verbatim (the inspector trims and treats blank as absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_clip_id: Option<String>,
    /// Track-matte channel (`Mask.matteSource`):
    /// `"alpha" | "luminance" | "bounds"` on web; absent stays
    /// absent (the inspector reads it as `"bounds"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matte_source: Option<String>,
    /// Combine mode against previous masks (`Mask.combine`):
    /// `"add" | "subtract" | "intersect" | "difference"` on web;
    /// absent stays absent (the inspector reads it as
    /// `"intersect"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combine: Option<String>,
    /// What the matte controls (`Mask.appliesTo`):
    /// `"visibility" | "effects"` on web; absent stays absent (the
    /// inspector reads it as `"visibility"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applies_to: Option<String>,
    /// Path space (`Mask.space`): `"source"` on web when the path
    /// lives on the clip's decoded picture; absent/Unset stays
    /// absent (monitor space).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    /// Unknown mask keys (newer web writers) are preserved here.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `BezierPath` from `mask-engine.ts:11-14` (`Mask.path` and
/// `MaskKeyframe.path`): `points` in composition fractions plus
/// whether the path closes. Absent `points` -> empty, absent/
/// non-bool `closed` -> `true` (every web creator sets it),
/// mirroring the inspector's reader; malformed points drop
/// per-point (see [`deserialize_lenient_bezier_points`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BezierPath {
    #[serde(
        default,
        deserialize_with = "deserialize_lenient_bezier_points"
    )]
    pub points: Vec<BezierPoint>,
    /// `true` when absent/non-bool (see the struct docs).
    #[serde(
        default = "default_true",
        deserialize_with = "deserialize_lenient_bezier_closed"
    )]
    pub closed: bool,
    /// Unknown path keys are preserved here.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for BezierPath {
    /// The inspector's missing-path reading: no points, closed.
    fn default() -> Self {
        Self {
            points: Vec::new(),
            closed: true,
            extra: BTreeMap::new(),
        }
    }
}

/// `BezierPoint` from `mask-engine.ts:6-9`: a path point
/// (`x`/`y` composition fractions) plus optional bezier handles
/// (`handleIn`/`handleOut`, each a plain `{x, y}` [`Point`];
/// absent on corner points). A malformed handle drops just the
/// handle (see [`deserialize_lenient_mask_handle`]); a point with
/// non-numeric/missing `x`/`y` drops per-point (see
/// [`deserialize_lenient_bezier_points`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BezierPoint {
    pub x: f64,
    pub y: f64,
    #[serde(
        default,
        deserialize_with = "deserialize_lenient_mask_handle",
        skip_serializing_if = "Option::is_none"
    )]
    pub handle_in: Option<Point>,
    #[serde(
        default,
        deserialize_with = "deserialize_lenient_mask_handle",
        skip_serializing_if = "Option::is_none"
    )]
    pub handle_out: Option<Point>,
    /// Unknown point keys are preserved here.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MaskKeyframe` from `mask-engine.ts:45-50`: one animated path
/// state at `time` (seconds) — the full path travels with the
/// keyframe (web writers emit all four fields, e.g. `easing:
/// "linear"` in `object-mask/keyframes.ts:22`), unlike the
/// inspector snapshot which carries times only. Absent `path`
/// reads as the default empty closed [`BezierPath`] (see
/// [`deserialize_lenient_bezier_path`]); a keyframe missing
/// `id`/`time`/`easing` (or with them wrong-typed) drops at its
/// own level (see [`deserialize_lenient_mask_keyframes`]) — the
/// one divergence from the inspector's `Value` reader, which
/// keeps even a bare `{time}` keyframe's time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaskKeyframe {
    pub id: String,
    /// Timeline seconds.
    pub time: f64,
    #[serde(
        default,
        deserialize_with = "deserialize_lenient_bezier_path"
    )]
    pub path: BezierPath,
    /// `"linear" | "ease-in" | "ease-out" | "ease-in-out"` on web
    /// (kept as its TS string spelling).
    pub easing: String,
    /// Unknown keyframe keys are preserved here.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `LinkedComposition` from `linked-comps/types.ts:16-25`: the
/// MASTER record of a live linked composition (web Dynamic Link),
/// stored project-level on [`Project::linked_compositions`]
/// (`types/project.ts:171`). It is a distinct master record, not a
/// `{id, templateId, version}` reference: `template` carries the
/// full master `GraphicTemplate`, and linked `GraphicInstance`s
/// (web `graphic-templates/types.ts:253-270`, native
/// `graphic_instances` still untyped) carry an equal copy kept in
/// step by web `editLinkedComposition` (`linked-comps.ts:295-322`).
/// Unknown keys (and unknown keys inside the `template` payload)
/// round-trip — the former in `extra`, the latter inside the
/// verbatim payload.
///
/// `template` stays verbatim `Value` (T2688 STOP-report):
/// `GraphicTemplate` (`graphic-templates/types.ts:210-225`) is not a
/// small shape — its `GraphicLayer`s carry partial `TextStyle`/
/// `ShapeStyle` contents, svg/image payloads, pins, motion and
/// keyframes, and its `GraphicParameter`s carry union defaults
/// (`graphic-templates/types.ts:45-208`) — and no native code yet
/// interacts with the payload (the `graphic_instances` carrier is
/// still `Option<Vec<Value>>` with no reader of
/// `linkedCompositionId`). Typing the template here alone would be
/// a half-model; porting `GraphicTemplate` + `GraphicInstance`
/// together is the follow-up. Until then the payload round-trips
/// verbatim, exactly as it did under the former `Vec<Value>`
/// carrier (T2598).
///
/// All six web fields are required (no defaults invented: every web
/// writer emits all six — `makeComposition`,
/// `linked-comps.ts:102-112` sets `revision: 1` and both timestamps
/// to `Date.now()` — and no web load repair for this field is
/// evidenced), so an entry missing or mistyping any of them drops
/// per-entry at load (see
/// [`deserialize_lenient_linked_compositions`]).
/// `created_at`/`modified_at` are epoch milliseconds; `revision`
/// starts at `1` and is bumped by every master edit
/// (`linked-comps.ts:312-317`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedComposition {
    pub id: String,
    pub name: String,
    /// The master `GraphicTemplate` payload, verbatim `Value`
    /// (an object on web; see the struct docs for why it is not yet
    /// a typed struct).
    pub template: Value,
    /// Epoch milliseconds (`LinkedComposition.createdAt`).
    pub created_at: i64,
    /// Epoch milliseconds (`LinkedComposition.modifiedAt`).
    pub modified_at: i64,
    /// Master-edit counter (`LinkedComposition.revision`): `1` at
    /// creation, bumped by every template edit.
    pub revision: i64,
    /// Unknown master keys (newer web writers) are preserved here.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `Sequence` from `types/project.ts:98-112`: a named timeline + its
/// own settings. The sequence owns a full embedded `timeline`
/// (tracks live inside it, not on the sequence) and full
/// `ProjectSettings`; the project-level `timeline`/`settings` are
/// the live mirror of whichever sequence is active on the web
/// (`timeline/sequences.ts:6-13`), not an extra slot. Unknown keys
/// round-trip in `extra`. `created_at`/`modified_at` default to `0`
/// when absent: web's load filter (`isSequence`,
/// `sequences.ts:162-166`) does not require them, so a minimal
/// legacy/hand-made entry (`{id, name, settings, timeline}`) keeps
/// its timeline instead of dropping per-entry at load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sequence {
    pub id: String,
    pub name: String,
    pub settings: ProjectSettings,
    pub timeline: Timeline,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_point: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_point: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_track_ids: Option<BTreeMap<String, String>>,
    /// Epoch milliseconds; `0` when absent (see the struct docs).
    #[serde(default)]
    pub created_at: i64,
    /// Epoch milliseconds; `0` when absent (see the struct docs).
    #[serde(default)]
    pub modified_at: i64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `ProjectSettings` (composition settings) from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSettings {
    pub width: i64,
    pub height: i64,
    pub frame_rate: f64,
    pub sample_rate: i64,
    pub channels: i64,
    /// `ChannelLayout`: `"stereo" | "5.1"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_layout: Option<String>,
    /// `WorkingColorSpace`: `"rec709" | "rec2020"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_color_space: Option<String>,
    /// `"rec2100pq" | "rec2100hlg"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence_color_space: Option<String>,
    /// `ColorManagementMode`: `"display-referred" | "aces" | "ocio"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_management: Option<String>,
    /// `AcesSdrOutput`: `"srgb" | "rec709"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aces_output: Option<String>,
    /// OCIO project settings object; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocio: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphics_white_nits: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_timecode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_aspect_ratio: Option<f64>,
    /// `FieldOrder`: `"progressive" | "upper" | "lower"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_order: Option<String>,
    /// `VrProperties`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vr: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `Timeline` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Timeline {
    #[serde(default)]
    pub tracks: Vec<Track>,
    /// Caption cues (`Subtitle[]`); captions are not track clips.
    #[serde(default)]
    pub subtitles: Vec<Subtitle>,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub markers: Vec<Marker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beat_markers: Option<Vec<TimelineBeatMarker>>,
    /// `TimelineBeatAnalysis`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beat_analysis: Option<Value>,
    /// `"color" | "blur"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_fill_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_background_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_audio_rack: Option<AudioRack>,
    /// `AudioPluginRack`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_plugin_rack: Option<Value>,
    /// `AudioBus[]`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_buses: Option<Vec<Value>>,
    /// `MixerSnapshot[]`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mixer_snapshots: Option<Vec<Value>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Timeline {
    /// Latest clip end across all tracks, or `0.0` when there are no
    /// clips. Derived from clips only; the stored `duration` field is
    /// not consulted.
    pub fn max_clip_end(&self) -> f64 {
        self.tracks.iter().map(Track::duration_of_track).fold(0.0, f64::max)
    }
}

/// Sanitize a non-negative time in seconds: finite positive values are
/// kept verbatim; negative values, `-0.0`, `NaN` and both infinities
/// become `0.0`. Same rule as `markers::sanitize_sec` /
/// `captions::sanitize_sec`, and the timeline-origin fallback of
/// `inspector::clamp_start_sec`.
fn sanitize_non_negative_time(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// Sanitize a clip duration: finite values floor up to
/// [`MIN_CLIP_DURATION_SEC`] (`value.max(MIN)`, so `<= 0.0` and
/// sub-floor positives clamp up); non-finite values become the floor.
/// Deliberately differs from `inspector::clamp_duration_sec`, whose
/// non-finite fallback is the UI placeholder `1.0` s: load repair uses
/// the floor so a corrupt duration invents no more than the minimum.
fn sanitize_clip_duration(value: f64) -> f64 {
    if value.is_finite() {
        value.max(MIN_CLIP_DURATION_SEC)
    } else {
        MIN_CLIP_DURATION_SEC
    }
}

/// Sanitize a `(start, end)` time pair (subtitle cue or word): each
/// value is clamped via [`sanitize_non_negative_time`] first, then an
/// inverted pair (`end < start`) is repaired to
/// `end = start + MIN_CLIP_DURATION_SEC` (the `0.1` s house minimum,
/// also `captions::MIN_CUE_DURATION_SEC`). Zero-length pairs
/// (`end == start`) and positive pairs shorter than the minimum are
/// preserved — only inversion is corrupt, mirroring `captions` trims
/// keeping any positive-length overlap.
fn sanitize_start_end_times(start: &mut f64, end: &mut f64) {
    *start = sanitize_non_negative_time(*start);
    *end = sanitize_non_negative_time(*end);
    if *end < *start {
        *end = *start + MIN_CLIP_DURATION_SEC;
    }
}

/// Sanitize a linear gain: finite values are kept verbatim (range
/// clamping is the owning UI/mixer layer's job — see
/// [`sanitize_project`]); non-finite values become unity `1.0`
/// (`0` dB), the `Clip.volume` default and the non-finite fallback of
/// `inspector::clamp_volume`.
fn sanitize_linear_gain(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        1.0
    }
}

/// Repair corrupt timeline times in place. Already-valid timelines are
/// unchanged. Rules, per field:
///
/// - `Timeline.duration`: non-finite or negative -> `0.0`
///   ([`sanitize_non_negative_time`]).
/// - `Clip.start_time`, `Clip.in_point`, `Clip.out_point` (each
///   independently): non-finite or negative -> `0.0`. Ordering is NOT
///   enforced: `in_point == out_point` (freeze frames) stays, and no
///   upper bound is applied because the source-media length is not
///   known at this layer.
/// - `Clip.duration`: non-finite -> [`MIN_CLIP_DURATION_SEC`];
///   finite -> floored to [`MIN_CLIP_DURATION_SEC`] (see
///   `sanitize_clip_duration`).
/// - `Subtitle.start_time` / `end_time`, and each `SubtitleWord`'s
///   pair when `words` is present: each end non-finite or negative ->
///   `0.0`, then `end < start` -> `end = start + MIN_CLIP_DURATION_SEC`
///   (see `sanitize_start_end_times`).
///
/// Out of scope (untouched): id dedupe — duplicate clip/track/subtitle
/// ids are preserved verbatim; marker, transition, keyframe and
/// automation times; gain fields (see [`sanitize_project`]); and any
/// rippling/reordering of clips. Pure in-place repair, no I/O.
/// Intended call site is project load (`project_io::load_project_model`,
/// integrator wiring — not done in this module).
pub fn sanitize_timeline_times(timeline: &mut Timeline) {
    timeline.duration = sanitize_non_negative_time(timeline.duration);
    for track in &mut timeline.tracks {
        for clip in &mut track.clips {
            clip.start_time = sanitize_non_negative_time(clip.start_time);
            clip.duration = sanitize_clip_duration(clip.duration);
            clip.in_point = sanitize_non_negative_time(clip.in_point);
            clip.out_point = sanitize_non_negative_time(clip.out_point);
        }
    }
    for subtitle in &mut timeline.subtitles {
        sanitize_start_end_times(&mut subtitle.start_time, &mut subtitle.end_time);
        if let Some(words) = &mut subtitle.words {
            for word in words {
                sanitize_start_end_times(&mut word.start_time, &mut word.end_time);
            }
        }
    }
}

/// Repair a whole project in place at load: [`sanitize_timeline_times`]
/// on `project.timeline`, plus non-finite gain repair:
///
/// - `Track.audio_rack.volume`: `Some(non-finite)` -> `Some(1.0)`.
///   The field is a linear bus volume (`0..4`, `1.0` = `0` dB unity,
///   per `AudioRack/volume`), so unity — not `0.0` (silence) — is the
///   `0` dB fallback, matching `mixer::gain_db_from_model_volume`
///   (non-finite -> `0.0` dB). `None` stays `None` (absent also reads
///   as unity downstream).
/// - `Timeline.master_audio_rack.volume`: same rule.
/// - `Clip.volume`: non-finite -> `1.0` (unity/default; see
///   `sanitize_linear_gain`).
///
/// Finite gain values are preserved verbatim even outside the
/// documented/editor ranges (`0..4` rack, `0..=1` inspector clip
/// slider): those clamps belong to the mixer/inspector layers, which
/// already sanitize on read, so load repair only fixes values that
/// cannot be represented at all. Pan fields are untouched.
///
/// Out of scope (untouched): id dedupe (duplicate ids preserved),
/// `Project.sequences` timelines, and the `textClips` / `shapeClips` /
/// `svgClips` / `stickerClips` arrays — only the main
/// `project.timeline` is sanitized. Pure in-place repair, no I/O.
/// Intended call site is project load (`project_io::load_project_model`
/// on the parsed `Project`, integrator wiring — not done here, and
/// callers holding a `ProjectFile` pass `&mut file.project`).
pub fn sanitize_project(project: &mut Project) {
    sanitize_timeline_times(&mut project.timeline);
    if let Some(rack) = &mut project.timeline.master_audio_rack {
        if let Some(volume) = rack.volume {
            rack.volume = Some(sanitize_linear_gain(volume));
        }
    }
    for track in &mut project.timeline.tracks {
        if let Some(rack) = &mut track.audio_rack {
            if let Some(volume) = rack.volume {
                rack.volume = Some(sanitize_linear_gain(volume));
            }
        }
        for clip in &mut track.clips {
            clip.volume = sanitize_linear_gain(clip.volume);
        }
    }
}

/// `TimelineBeatMarker` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineBeatMarker {
    pub time: f64,
    pub strength: f64,
    pub index: i64,
    pub is_downbeat: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `Track` from `types/timeline.ts`. `type` is a legacy hint retained for
/// older readers; new code must resolve behaviour from the clips.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    #[serde(rename = "type")]
    pub track_type: TrackType,
    /// `"standard"` when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// `"general" | "captions" | "dialogue" | "music" | "effects" | "ambience"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub name: String,
    #[serde(default)]
    pub clips: Vec<Clip>,
    #[serde(default)]
    pub transitions: Vec<Transition>,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    /// Absent means ON; only an explicit `false` opts out (`syncLock`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_lock: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solo_safe: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_rack: Option<AudioRack>,
    /// `AudioPluginRack`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_rack: Option<Value>,
    /// Bus id this track outputs to; absent = master.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation: Option<TrackAutomation>,
    /// `TrackAutomationMode`: `"off" | "read" | "write" | "touch" | "latch"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation_mode: Option<String>,
    /// `AudioSend[]`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sends: Option<Vec<Value>>,
    /// `SurroundPan`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surround_pan: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Track {
    /// Number of clips on this track.
    pub fn clip_count(&self) -> usize {
        self.clips.len()
    }

    /// Latest clip end on this track, or `0.0` when it has no clips.
    /// Negative clip ends (raw negative start times) do not pull the
    /// result below `0.0`.
    pub fn duration_of_track(&self) -> f64 {
        self.clips.iter().map(Clip::end_time).fold(0.0, f64::max)
    }

    /// Display name for this track: the trimmed `name` when it is
    /// non-blank after trimming, else `Track {index + 1}`.
    ///
    /// `index` is the track's zero-based position, used only for the
    /// fallback. The fallback format mirrors `default_track_name` in
    /// `timeline.rs` exactly (`format!("Track {}", track + 1)`, so
    /// index `0` reads `"Track 1"`). A name that is empty or all
    /// whitespace falls back; surrounding whitespace on a non-blank
    /// name is trimmed (interior whitespace is preserved). Pure.
    pub fn display_name(&self, index: usize) -> String {
        let name = self.name.trim();
        if name.is_empty() {
            format!("Track {}", index + 1)
        } else {
            name.to_string()
        }
    }
}

/// `TrackType`: the `Track.type` union from `types/timeline.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackType {
    Video,
    Audio,
    Image,
    Text,
    Graphics,
}

/// `TrackAutomation` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackAutomation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<Vec<AutomationPoint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<Vec<AutomationPoint>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `AutomationPoint` from `types/timeline.ts` (timeline seconds).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationPoint {
    pub time: f64,
    pub value: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `AudioRack` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioRack {
    #[serde(default)]
    pub effects: Vec<AudioRackEffect>,
    /// Linear bus volume 0..4 (1 = 0 dB).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    /// Track pan -1..1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `AudioRackEffect` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioRackEffect {
    pub id: String,
    /// `AudioRackEffectType` (open rack-effect union, e.g. `"eq"`).
    #[serde(rename = "type")]
    pub effect_type: String,
    /// `Record<string, number | string | boolean>`.
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
    #[serde(default)]
    pub bypassed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation: Option<BTreeMap<String, Vec<AutomationPoint>>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// The unified timeline `Clip` from `types/timeline.ts` (video, audio and
/// image clips; the kind is resolved via `media_id` -> `MediaItem`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
    pub id: String,
    pub media_id: String,
    pub track_id: String,
    pub start_time: f64,
    pub duration: f64,
    pub in_point: f64,
    pub out_point: f64,
    #[serde(default)]
    pub effects: Vec<Effect>,
    #[serde(default)]
    pub audio_effects: Vec<Effect>,
    pub transform: Transform,
    /// `BlendMode` union from `video/types.ts`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_opacity: Option<f64>,
    /// `ClipColorGrading` (web wire shape; see [`ClipColorGrading`],
    /// the T2550 typed carrier). Lenient deserializer: a malformed
    /// grade drops to `None` instead of failing the load.
    #[serde(
        default,
        deserialize_with = "deserialize_lenient_color_grading",
        skip_serializing_if = "Option::is_none"
    )]
    pub color_grading: Option<ClipColorGrading>,
    #[serde(default = "default_one")]
    pub volume: f64,
    /// `SurroundPan`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surround_pan: Option<Value>,
    /// `ClipChannelMap`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_map: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade: Option<ClipFade>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation: Option<ClipAutomation>,
    #[serde(default)]
    pub keyframes: Vec<Keyframe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smooth_slow_mo: Option<bool>,
    /// `TimeInterpolation`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_interpolation: Option<Value>,
    /// `"low" | "medium" | "high"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interpolation_quality: Option<String>,
    /// Stabilisation settings object; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stabilization: Option<Value>,
    /// `EmphasisAnimation`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis_animation: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chroma_key: Option<ChromaKeySettings>,
    /// `ObjectRemovalSettings`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_removal: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_keyframes: Option<Vec<SpeedKeyframe>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freeze_frames: Option<Vec<FreezeFrame>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch_correction: Option<bool>,
    /// `FootageColorPreset`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_interpretation: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocio_input_space: Option<String>,
    /// `AudioType`: `"dialogue" | "music" | "sfx" | "ambience"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_track_index: Option<i64>,
    /// `MediaLabelId | null`; an explicit `null` re-serialises as absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Clip markers; `Marker.time` is in source-media seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markers: Option<Vec<Marker>>,
    /// `ClipMetadata` (has a TS index signature); kept verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    /// Unknown clip keys (newer writers) are preserved here.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Clip {
    /// Timeline end time in seconds (`start_time + duration`).
    ///
    /// The model layer stays raw: when the sum is finite it is
    /// returned verbatim, even if a negative `duration` makes it
    /// earlier than `start_time` (see `effective_duration` for the
    /// sanitized duration). When the sum is not finite (a NaN or
    /// infinite operand, or overflow), falls back to `start_time`
    /// if that is finite, else `0.0`.
    pub fn end_time(&self) -> f64 {
        let end = self.start_time + self.duration;
        if end.is_finite() {
            end
        } else if self.start_time.is_finite() {
            self.start_time
        } else {
            0.0
        }
    }

    /// Sanitized duration: `duration` when finite and `> 0.0`, else `0.0`.
    pub fn effective_duration(&self) -> f64 {
        if self.duration.is_finite() && self.duration > 0.0 {
            self.duration
        } else {
            0.0
        }
    }

    /// Label to show for this clip, by descending precedence:
    ///
    /// 1. This clip's own `label`, when present (`Some`) and non-blank
    ///    after trimming — returned trimmed.
    /// 2. `media_name` (the caller-resolved `MediaItem.name` for
    ///    `media_id`, or `None` when unresolved), when non-blank after
    ///    trimming — returned trimmed.
    /// 3. This clip's `id`, returned verbatim.
    ///
    /// Trimming is `str::trim` (both ends, Unicode whitespace; interior
    /// whitespace is preserved). A `None`, empty, or all-whitespace
    /// candidate is skipped and the next precedence level applies, so
    /// blank/whitespace-only labels and media names fall through
    /// instead of producing a blank display string.
    ///
    /// Ambiguity: despite the name, `Clip.label` is not a free-text
    /// title in the TS model — it is `MediaLabelId | null` (see the
    /// field doc above), a Premiere-style palette id such as `"rose"`
    /// or `"violet"`. This helper therefore surfaces that trimmed
    /// palette id first (with typical palette ids, `media_name` is
    /// only reached when the label is absent/`null`); no palette-name
    /// resolution (e.g. `"rose"` -> `"Rose"`) is performed here.
    /// Pure: reads `label`/`id` and the argument only, never mutates.
    pub fn display_label(&self, media_name: Option<&str>) -> String {
        if let Some(label) = &self.label {
            let label = label.trim();
            if !label.is_empty() {
                return label.to_string();
            }
        }
        if let Some(name) = media_name {
            let name = name.trim();
            if !name.is_empty() {
                return name.to_string();
            }
        }
        self.id.clone()
    }

    /// Id of the sequence this clip nests, when it is a nest clip,
    /// else `None`. Mirrors web `getCompoundClipId`
    /// (`timeline/timeline-items.ts:111-115`) exactly in precedence:
    ///
    /// 1. a string `metadata.compoundClipId` wins (web writers stamp
    ///    it — plus `compoundClipName`/`compoundClipColor` — on every
    ///    nest clip, `buildNestClip` in `timeline/sequences.ts:507-512`);
    /// 2. else `media_id` with the [`COMPOUND_MEDIA_ID_PREFIX`]
    ///    stripped (`mediaId: "compound:<sequenceId>"`,
    ///    `sequences.ts:14-17`).
    ///
    /// Deliberately no `sequence_id` field on `Clip`: the web `Clip`
    /// (`types/timeline.ts:401-487`) has none — a nest is an ordinary
    /// clip whose `media_id` names no media-library item (web
    /// serializers/renders special-case the prefix, they never read a
    /// sequence field). A non-string or non-object `metadata` falls
    /// through to the `media_id` rule, as web's `typeof` check does.
    /// One divergence: an *empty* resolved id (`media_id ==
    /// "compound:"`, or `compoundClipId: ""`) yields `None` here
    /// whereas web returns `""` — web callers all treat `""` as
    /// absent (`if (id)`, `sequences.ts:224-225`). Pure.
    pub fn nested_sequence_id(&self) -> Option<&str> {
        if let Some(metadata) = &self.metadata {
            if let Some(id) = metadata.get("compoundClipId").and_then(Value::as_str) {
                if !id.is_empty() {
                    return Some(id);
                }
            }
        }
        match self.media_id.strip_prefix(COMPOUND_MEDIA_ID_PREFIX) {
            Some(id) if !id.is_empty() => Some(id),
            _ => None,
        }
    }

    /// Whether this clip nests a sequence (web `isNestClip`,
    /// `timeline/sequences.ts:63-65`). Pure.
    pub fn is_nested_sequence_clip(&self) -> bool {
        self.nested_sequence_id().is_some()
    }

    // No `is_audio` helper: `Clip` carries no kind/media-type field;
    // the kind is resolved via `media_id` -> `MediaItem.media_type`
    // in the project media library, so it is not derivable from a
    // `Clip` alone (`audio_type` is a dialogue/music/... role).
}

fn default_half() -> f64 {
    0.5
}

/// `DEFAULT_CURVES` channel (`color-grading-defaults.ts:21-38`): the
/// identity diagonal `[(0, 0), (1, 1)]`.
fn default_identity_curve_points() -> Vec<CurvePoint> {
    vec![
        CurvePoint { x: 0.0, y: 0.0, extra: BTreeMap::new() },
        CurvePoint { x: 1.0, y: 1.0, extra: BTreeMap::new() },
    ]
}

/// `DEFAULT_HUE_CURVES` channel (`hue-curves.ts:68-84`): the flat
/// neutral line `[(0, 0.5), (1, 0.5)]` (0.5 is neutral there).
fn default_flat_hue_curve_points() -> Vec<CurvePoint> {
    vec![
        CurvePoint { x: 0.0, y: 0.5, extra: BTreeMap::new() },
        CurvePoint { x: 1.0, y: 0.5, extra: BTreeMap::new() },
    ]
}

/// `DEFAULT_HSL` sector array (`color-grading-defaults.ts:40-44`):
/// eight neutral zeroes (one per hue sector).
fn default_hsl_sector_zeroes() -> Vec<f64> {
    vec![0.0; 8]
}

/// `ClipColorGrading` from `video/color-grading-engine.ts:110-138`
/// (the web wire shape stored on `Clip.colorGrading`,
/// `types/timeline.ts:414`): the T2550 typed carrier replacing the
/// former opaque `Option<Value>`, so native code can read/write the
/// grade (via the `crate::color` conversions) without losing web
/// keys. Every field is optional with `skip_serializing_if`, so
/// partial web objects (e.g. `{temperature: 10}`) stay partial, and
/// unknown keys at every level land in the flattened `extra` and
/// round-trip. Missing fields inside a *present* sub-object fill
/// from the web `DEFAULT_*` values (`color-grading-defaults.ts:12-60`,
/// `hue-curves.ts:75-84`) via the sub-structs' `Default`s — the same
/// values web readers substitute (e.g. `wheels?.shadowsLift ?? 0`,
/// `color-grading-engine.ts:769-770`).
///
/// `lut`/`input_lut` stay `Option<Value>` deliberately: they are the
/// JSON-safe LUT tables (`ClipLutJson`, `color-grading-engine.ts:84-102`
/// — potentially size³ number arrays) which native code does not yet
/// interpret; verbatim `Value` is the lossless carrier for them.
/// `temperature`/`tint` are the web additive offsets in `-100..=100`
/// with neutral `0` (`color-grading-defaults.ts:201-202`,
/// `white-balance-eyedropper.ts:4,36`), NOT native kelvin/tint —
/// convert via `crate::color`, never write panel kelvin into them.
/// `pipeline_version` is the web `1 | 2` processing-order tag
/// (`color-grading-engine.ts:131-137`); kept as a plain `i64` so an
/// unknown future value round-trips instead of failing the load.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipColorGrading {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_wheels: Option<ColorWheelValues>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curves: Option<CurvesValues>,
    /// `ClipLutJson`; kept verbatim (see the struct docs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lut: Option<Value>,
    /// Input LUT (camera log to working space), applied before the
    /// grade (`color-grading-engine.ts:114-118`); kept verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_lut: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hsl: Option<HslValues>,
    /// Web temperature offset `-100..=100` (neutral `0`, absent = neutral).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    /// Web tint offset `-100..=100` (neutral `0`, absent = neutral).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint: Option<f64>,
    /// Lumetri Basic Correction; absent means neutral
    /// (`color-grading-engine.ts:122-123`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<ToneValues>,
    /// Radial vignette; absent means off
    /// (`color-grading-engine.ts:124-125`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vignette: Option<VignetteValues>,
    /// Hue-keyed curves; only rendered on `pipelineVersion` 2
    /// (`color-grading-engine.ts:126-130`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hue_curves: Option<HueCurvesValues>,
    /// Processing order tag (`1` classic / `2` Premiere-style).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline_version: Option<i64>,
    /// Unknown grading keys (newer web writers) are preserved here.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One `{r, g, b}` colour-wheel channel from `ColorWheelValues`
/// (`color-grading-engine.ts:13-15`): per-channel additive offsets.
/// Missing components default to `0.0` (web writers always emit all
/// three; the default only matters for partial/hand-edited grades).
/// Distinct from [`Rgb`] (ChromaKey `keyColor`) so those defaults do
/// not leak into chroma-key parsing.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WheelRgb {
    #[serde(default)]
    pub r: f64,
    #[serde(default)]
    pub g: f64,
    #[serde(default)]
    pub b: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `ColorWheelValues` from `color-grading-engine.ts:12-19`: per-channel
/// additive wheel offsets plus the scalar lift/gamma/gain applied
/// after them in the shader (`rgb = pow(rgb, 1/midtonesGamma)` etc.,
/// `color-grading-engine.ts:184-189`). Defaults are
/// `DEFAULT_COLOR_WHEELS` (`color-grading-defaults.ts:12-19`):
/// channels `0`, `shadowsLift` `0`, `midtonesGamma`/`highlightsGain` `1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorWheelValues {
    #[serde(default)]
    pub shadows: WheelRgb,
    #[serde(default)]
    pub midtones: WheelRgb,
    #[serde(default)]
    pub highlights: WheelRgb,
    #[serde(default)]
    pub shadows_lift: f64,
    #[serde(default = "default_one")]
    pub midtones_gamma: f64,
    #[serde(default = "default_one")]
    pub highlights_gain: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for ColorWheelValues {
    fn default() -> Self {
        Self {
            shadows: WheelRgb::default(),
            midtones: WheelRgb::default(),
            highlights: WheelRgb::default(),
            shadows_lift: 0.0,
            midtones_gamma: 1.0,
            highlights_gain: 1.0,
            extra: BTreeMap::new(),
        }
    }
}

/// `CurvesValues` from `color-grading-engine.ts:21-26`: the master
/// (`rgb`) curve applied after the per-channel `red`/`green`/`blue`
/// curves (`color-grading-engine.ts:206-211`). Defaults are
/// `DEFAULT_CURVES` (`color-grading-defaults.ts:21-38`): identity
/// diagonals on all four channels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurvesValues {
    #[serde(default = "default_identity_curve_points")]
    pub rgb: Vec<CurvePoint>,
    #[serde(default = "default_identity_curve_points")]
    pub red: Vec<CurvePoint>,
    #[serde(default = "default_identity_curve_points")]
    pub green: Vec<CurvePoint>,
    #[serde(default = "default_identity_curve_points")]
    pub blue: Vec<CurvePoint>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for CurvesValues {
    fn default() -> Self {
        Self {
            rgb: default_identity_curve_points(),
            red: default_identity_curve_points(),
            green: default_identity_curve_points(),
            blue: default_identity_curve_points(),
            extra: BTreeMap::new(),
        }
    }
}

/// `HSLValues` from `color-grading-engine.ts:28-32`: per-hue-sector
/// (8 sectors) adjustments. Stored scales (CPU reference
/// `applyHslToData`, `color-grading-engine.ts:1019-1026`): `hue` is
/// DEGREES added `/360` turns, while `saturation`/`luminance` are
/// FRACTIONS added directly to HSL s/l (the `-100..=100` values in
/// `capabilities/manifest.ts:400-402` are UI slider units, not the
/// stored scale). Defaults are `DEFAULT_HSL`
/// (`color-grading-defaults.ts:40-44`): eight zeroes per array.
/// Arrays are `Vec`, not `[f64; 8]`, so a shorter/longer stored
/// array round-trips verbatim; conversions in `crate::color` handle
/// any length.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HslValues {
    #[serde(default = "default_hsl_sector_zeroes")]
    pub hue: Vec<f64>,
    #[serde(default = "default_hsl_sector_zeroes")]
    pub saturation: Vec<f64>,
    #[serde(default = "default_hsl_sector_zeroes")]
    pub luminance: Vec<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for HslValues {
    fn default() -> Self {
        Self {
            hue: default_hsl_sector_zeroes(),
            saturation: default_hsl_sector_zeroes(),
            luminance: default_hsl_sector_zeroes(),
            extra: BTreeMap::new(),
        }
    }
}

/// `ToneValues` from `color-grading-engine.ts:38-45`: every field is
/// `-1..=1` with `0` neutral. Defaults are `DEFAULT_TONE`
/// (`color-grading-defaults.ts:46-53`): all zeroes.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToneValues {
    #[serde(default)]
    pub exposure: f64,
    #[serde(default)]
    pub contrast: f64,
    #[serde(default)]
    pub highlights: f64,
    #[serde(default)]
    pub shadows: f64,
    #[serde(default)]
    pub whites: f64,
    #[serde(default)]
    pub blacks: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `VignetteValues` from `color-grading-engine.ts:52-57`: `amount`
/// `-1..=1` (negative darkens; `0` is off regardless of shape), the
/// rest shape the falloff. Defaults are `DEFAULT_VIGNETTE`
/// (`color-grading-defaults.ts:55-60`): `amount`/`roundness` `0`,
/// `midpoint`/`feather` `0.5`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VignetteValues {
    #[serde(default)]
    pub amount: f64,
    #[serde(default = "default_half")]
    pub midpoint: f64,
    #[serde(default)]
    pub roundness: f64,
    #[serde(default = "default_half")]
    pub feather: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for VignetteValues {
    fn default() -> Self {
        Self {
            amount: 0.0,
            midpoint: 0.5,
            roundness: 0.0,
            feather: 0.5,
            extra: BTreeMap::new(),
        }
    }
}

/// `HueCurvesValues` from `hue-curves.ts:20,30`: one curve per
/// hue-curve kind (`hueVsSat`/`hueVsHue`/`hueVsLuma`/`lumaVsSat`),
/// stored as `Record<HueCurveKind, CurvePoint[]>`. Defaults are
/// `DEFAULT_HUE_CURVES` (`hue-curves.ts:75-84`): flat `0.5` lines
/// (0.5 is neutral on every hue curve, `hue-curves.ts:7-12`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HueCurvesValues {
    #[serde(default = "default_flat_hue_curve_points")]
    pub hue_vs_sat: Vec<CurvePoint>,
    #[serde(default = "default_flat_hue_curve_points")]
    pub hue_vs_hue: Vec<CurvePoint>,
    #[serde(default = "default_flat_hue_curve_points")]
    pub hue_vs_luma: Vec<CurvePoint>,
    #[serde(default = "default_flat_hue_curve_points")]
    pub luma_vs_sat: Vec<CurvePoint>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for HueCurvesValues {
    fn default() -> Self {
        Self {
            hue_vs_sat: default_flat_hue_curve_points(),
            hue_vs_hue: default_flat_hue_curve_points(),
            hue_vs_luma: default_flat_hue_curve_points(),
            luma_vs_sat: default_flat_hue_curve_points(),
            extra: BTreeMap::new(),
        }
    }
}

/// `CurvePoint` from `types/effects.ts:632-635`: `(input, output)`,
/// both `0..1` on the wire. Missing components default to `0.0` so a
/// partial point parses instead of dropping the whole grade (the
/// lenient-carrier posture). See [`Point`] on why this is not `Copy`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurvePoint {
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Inline `Clip.automation` object from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipAutomation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<Vec<AutomationPoint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<Vec<AutomationPoint>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `ClipFade` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipFade {
    pub fade_in: f64,
    pub fade_out: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ClipFadeOrigin>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `ClipFade.origin` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipFadeOrigin {
    pub offset: f64,
    pub duration: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out: Option<ClipFadeOut>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `ClipFade.origin.out` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipFadeOut {
    pub offset: f64,
    pub duration: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `ChromaKeySettings` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChromaKeySettings {
    pub enabled: bool,
    pub key_color: Rgb,
    pub tolerance: f64,
    pub edge_softness: f64,
    pub spill_suppression: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `{r, g, b}` colour from `ChromaKeySettings.keyColor`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `SpeedKeyframe` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeedKeyframe {
    pub id: String,
    pub time: f64,
    pub speed: f64,
    /// `EasingType` union; kept as its TS string spelling.
    pub easing: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `FreezeFrame` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeFrame {
    pub id: String,
    pub clip_id: String,
    pub source_time: f64,
    pub start_time: f64,
    pub duration: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `Effect` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Effect {
    pub id: String,
    /// Open effect-type union (e.g. `"brightness"`); TS spells it `type`.
    #[serde(rename = "type")]
    pub effect_type: String,
    /// `Record<string, unknown>`.
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// `EffectMetadata` (has a TS index signature); kept verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `Transform` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Transform {
    pub position: Point,
    pub scale: Point,
    pub rotation: f64,
    pub anchor: Point,
    pub opacity: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_radius: Option<f64>,
    /// `FitMode`: `"contain" | "cover" | "stretch" | "none"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit_mode: Option<String>,
    #[serde(rename = "rotate3d", default, skip_serializing_if = "Option::is_none")]
    pub rotate_3d: Option<Point3>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perspective: Option<f64>,
    /// `"flat" | "preserve-3d"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform_style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for Transform {
    /// Mirrors `DEFAULT_TEXT_TRANSFORM` (`text/types.ts:293-299`):
    /// centred, unscaled, unrotated, fully opaque. Used when a
    /// `TextClip.transform` key is absent entirely (legacy clips).
    fn default() -> Self {
        Self {
            position: Point { x: 0.5, y: 0.5, extra: BTreeMap::new() },
            scale: Point { x: 1.0, y: 1.0, extra: BTreeMap::new() },
            rotation: 0.0,
            anchor: Point { x: 0.5, y: 0.5, extra: BTreeMap::new() },
            opacity: 1.0,
            border_radius: None,
            fit_mode: None,
            rotate_3d: None,
            perspective: None,
            transform_style: None,
            crop: None,
            extra: BTreeMap::new(),
        }
    }
}

/// `{x, y}` point from `Transform` / keyframe handles. Carries a
/// flattened `extra` like every other leaf struct (`Rgb`, `ViewBox`)
/// so unknown keys written by newer web writers survive a round-trip
/// instead of being dropped; that is why this type is not `Copy`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Point {
    pub x: f64,
    pub y: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `{x, y, z}` from `Transform.rotate3d`. See `Point` on the
/// flattened `extra` (and why this type is not `Copy`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Point3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `Transform.crop` from `types/timeline.ts`. See `Point` on the
/// flattened `extra` (and why this type is not `Copy`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Crop {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `Keyframe` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Keyframe {
    pub id: String,
    pub time: f64,
    /// Property path, e.g. `"position.x"` or `"effect.nativeplugin:<id>.<key>"`.
    pub property: String,
    /// `unknown` in TS: number, colour, point, ... depending on `property`.
    pub value: Value,
    /// `EasingType` union; kept as its TS string spelling.
    pub easing: String,
    /// Bezier handles (`{in:{x,y}, out:{x,y}}`); not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bezier_handles: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roving: Option<bool>,
    /// `"auto-bezier" | "continuous-bezier"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interpolation_in: Option<String>,
    /// `"auto-bezier" | "continuous-bezier"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interpolation_out: Option<String>,
    /// `"linear" | "bezier" | "auto-bezier" | "continuous-bezier"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spatial_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spatial_in: Option<Point>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spatial_out: Option<Point>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Where a pair transition's window sits on its cut:
/// `CommonTransitionParams.alignment` from `types/effects.ts`
/// (`"start" | "center" | "end"`, kept in `Transition.params` —
/// there is no top-level alignment field on the web `Transition`,
/// see [`Transition::alignment`]). Closed union: unknown wire
/// strings fail to deserialize (no `#[serde(other)]` catch-all);
/// callers reading `params` map absent/unknown values to
/// [`Self::Center`] instead, mirroring the web engine's else-branch.
///
/// Window per alignment, for a cut at `cut` and duration `D`
/// (`TransitionEngine.getTransitionWindow` in
/// `packages/core/src/video/transition-engine.ts`): `Start` is
/// `[cut, cut + D]`, `Center` is `[cut - D / 2, cut + D / 2]`, and
/// `End` is `[cut - D, cut]`. `Center` is the default everywhere
/// in web code (an absent `params.alignment` behaves as center).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransitionAlignment {
    /// `"start"` — window after the cut: `[cut, cut + D]`.
    Start,
    /// `"center"` — window centred on the cut (the default).
    #[default]
    Center,
    /// `"end"` — window before the cut: `[cut - D, cut]`.
    End,
}

impl TransitionAlignment {
    /// Every alignment, in web radio order (`start`, `center`, `end`).
    pub const ALL: &'static [TransitionAlignment; 3] = &[Self::Start, Self::Center, Self::End];

    /// The exact web wire string: `"start"`, `"center"` or `"end"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Center => "center",
            Self::End => "end",
        }
    }

    /// Alias for [`Self::as_str`]: the core wire string.
    pub fn wire_str(self) -> &'static str {
        self.as_str()
    }

    /// Parse a web wire string back into an alignment (exact,
    /// case-sensitive; anything else is `None`).
    pub fn from_wire_str(wire: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|alignment| alignment.as_str() == wire)
    }
}

fn default_transition_alignment() -> TransitionAlignment {
    TransitionAlignment::Center
}

/// `Transition` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Transition {
    pub id: String,
    pub clip_a_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_b_id: Option<String>,
    /// `"in" | "out"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<String>,
    /// `TransitionType` union (e.g. `"crossfade"`); TS spells it `type`.
    #[serde(rename = "type")]
    pub transition_type: String,
    pub duration: f64,
    /// `Record<string, unknown>`.
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Transition {
    /// This transition's alignment: `params.alignment`
    /// ([`TransitionAlignment`], the `CommonTransitionParams` field
    /// of `types/effects.ts`). The web `Transition` has no top-level
    /// alignment field, so this accessor — not a struct field — is
    /// the parity-correct seam: the serialized shape stays exactly
    /// `{id, clipAId, clipBId?, edge?, type, duration, params}`.
    ///
    /// Absent, non-string or unknown values read as
    /// [`TransitionAlignment::Center`] (the web default: inspector
    /// `typeof params.alignment === "string" ? ... : "center"`, and
    /// the engine's else-branch), so old project JSON with no
    /// `alignment` key loads as centered.
    pub fn alignment(&self) -> TransitionAlignment {
        self.params
            .get("alignment")
            .and_then(Value::as_str)
            .and_then(TransitionAlignment::from_wire_str)
            .unwrap_or_else(default_transition_alignment)
    }

    /// Set `params.alignment` to `alignment`. Center removes the
    /// key: absent is the web-canonical spelling of center
    /// (`getDefaultTransitionParams` never injects `alignment`),
    /// so centered transitions keep empty/unchanged `params`.
    /// Start/End insert the lowercase wire string. Other params
    /// are left untouched.
    pub fn set_alignment(&mut self, alignment: TransitionAlignment) {
        if alignment == TransitionAlignment::Center {
            self.params.remove("alignment");
        } else {
            self.params.insert(
                "alignment".to_string(),
                Value::String(alignment.as_str().to_string()),
            );
        }
    }
}

/// `Marker` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Marker {
    pub id: String,
    pub time: f64,
    pub label: String,
    pub color: String,
    /// Seconds; 0 or absent = point marker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// `MarkerKind`: `"comment" | "chapter" | "segmentation" | "web"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Review fields: present on review comments only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// `ReviewStatus`: `"open" | "resolved"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replies: Option<Vec<ReviewReply>>,
    /// Epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `ReviewReply` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewReply {
    pub id: String,
    pub author: String,
    pub text: String,
    /// Epoch milliseconds.
    pub created_at: i64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `Subtitle` (caption cue) from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subtitle {
    pub id: String,
    pub text: String,
    pub start_time: f64,
    pub end_time: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<SubtitleStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Vec<SubtitleWord>>,
    /// `CaptionAnimationStyle` union.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animation_style: Option<String>,
    /// Who is speaking (shown in transcript / WebVTT voice tag).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
    /// Pre-speaker-profile style snapshot; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker_base: Option<Value>,
    /// BCP-47 language of the cue text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Caption track this cue belongs to; absent = default track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption_track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue_settings: Option<CueSettings>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `SubtitleWord` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleWord {
    pub text: String,
    pub start_time: f64,
    pub end_time: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `CueSettings` (WebVTT cue settings) from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CueSettings {
    /// Line number, or % of frame height when `snap_to_lines` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snap_to_lines: Option<bool>,
    /// `"start" | "center" | "end"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_align: Option<String>,
    /// % of frame width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<f64>,
    /// `"line-left" | "center" | "line-right"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position_align: Option<String>,
    /// % of frame width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f64>,
    /// `"start" | "center" | "end" | "left" | "right"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `SubtitleStyle` from `types/timeline.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleStyle {
    pub font_family: String,
    pub font_size: f64,
    pub color: String,
    pub background_color: String,
    /// `"top" | "center" | "bottom"`.
    pub position: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upcoming_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_blur: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_offset_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_offset_y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub box_padding_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub box_padding_y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub box_radius: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safe_margin: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MediaLibrary` from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaLibrary {
    #[serde(default)]
    pub items: Vec<MediaItem>,
    /// `IngestPreset`: `"none" | "proxies" | "copy"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingest_preset: Option<String>,
    /// `DesktopIngestConfig`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_ingest: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MediaItem` (media asset) from `types/project.ts`. The web-only
/// `fileHandle`/`blob`/`waveformData` fields are `null` in exported
/// `.oreel` JSON and are kept as opaque `Value`s (no `skip`, so an
/// explicit `null` round-trips as `null`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaItem {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub media_type: MediaType,
    #[serde(default)]
    pub file_handle: Option<Value>,
    #[serde(default)]
    pub blob: Option<Value>,
    #[serde(default)]
    pub metadata: MediaMetadata,
    #[serde(default)]
    pub thumbnail_url: Option<Value>,
    #[serde(default)]
    pub waveform_data: Option<Value>,
    /// `ChannelPreset`: `"file" | "mono" | "stereo"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_preset: Option<String>,
    /// `SourceChannelGroup[]`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_layout: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filmstrip_thumbnails: Option<Vec<FilmstripThumbnail>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_placeholder: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_source: Option<NativeSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_file: Option<SourceFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copied_from: Option<CopiedFrom>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_pending: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kieai_error: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kieai_task_id: Option<String>,
    /// Master-clip markers (source-media seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markers: Option<Vec<Marker>>,
    /// `FootageColorPreset`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_interpretation: Option<Value>,
    /// `FootageInterpretation`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interpretation: Option<Value>,
    /// `VrProperties`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vr_properties: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_pixel_aspect: Option<f64>,
    /// `RawStillInfo`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<Value>,
    /// Containing bin id; absent = project root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin_id: Option<String>,
    /// `MediaLabelId` palette id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub good_take: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reel: Option<String>,
    /// `"embedded" | "sidecar"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xmp_source: Option<String>,
    /// Epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subclip: Option<MediaSubclip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<MediaProxyRef>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MediaItem.type` union from `types/project.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaType {
    Video,
    Audio,
    Image,
}

/// `FilmstripThumbnail` from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilmstripThumbnail {
    pub timestamp: f64,
    pub url: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MediaItem.nativeSource` from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSource {
    pub path: String,
    pub codec: String,
    pub width: i64,
    pub height: i64,
    pub frame_rate: f64,
    /// Clockwise degrees from file rotation metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MediaItem.sourceFile` from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceFile {
    pub name: String,
    pub size: i64,
    pub last_modified: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Desktop: absolute path of the file on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MediaItem.copiedFrom` from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopiedFrom {
    pub path: String,
    pub sha256: String,
    pub copied_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<CopiedChecksum>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MediaItem.copiedFrom.checksum` from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopiedChecksum {
    /// `IngestChecksumAlgorithm`: `"sha256" | "md5" | "xxh64"`.
    pub algorithm: String,
    pub value: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MediaSubclip` from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaSubclip {
    pub parent_id: String,
    pub in_point: f64,
    pub out_point: f64,
    pub restrict_trims: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MediaProxyRef` from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaProxyRef {
    /// `MediaProxyStorage`: `"idb" | "path" | "opfs"`.
    pub storage: String,
    pub path: String,
    pub width: i64,
    pub height: i64,
    pub codec: String,
    pub frame_rate: f64,
    pub duration: f64,
    pub file_size: i64,
    /// `"ready" | "offline"`.
    pub status: String,
    /// `"low" | "medium" | "high"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// `DesktopProxyProfile`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_path: Option<String>,
    /// `"generated" | "attached"`.
    pub source: String,
    pub created_at: i64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MediaMetadata` from `types/project.ts`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_source: Option<StockMediaSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_library_id: Option<String>,
    /// `"screen" | "webcam" | "voiceover"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_take: Option<String>,
    /// Seconds.
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub width: i64,
    #[serde(default)]
    pub height: i64,
    #[serde(default)]
    pub frame_rate: f64,
    #[serde(default)]
    pub codec: String,
    #[serde(default)]
    pub sample_rate: i64,
    #[serde(default)]
    pub channels: i64,
    #[serde(default)]
    pub file_size: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_track_count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_stream_channels: Option<Vec<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_video: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_audio: Option<bool>,
    /// Embedded start timecode in seconds (time of day).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_timecode: Option<f64>,
    /// Same start timecode as `HH:MM:SS:FF` text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_timecode_text: Option<String>,
    /// `SourceColorSpace`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_color: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_aspect_ratio: Option<f64>,
    /// `FieldOrder`: `"progressive" | "upper" | "lower"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_order: Option<String>,
    /// `VrProperties`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vr: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `StockMediaSource` from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StockMediaSource {
    /// Currently only `"wikimedia-commons"`.
    pub provider: String,
    pub id: String,
    pub title: String,
    pub creator: String,
    pub page_url: String,
    pub license: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license_url: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `MediaBin` from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaBin {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// `MediaLabelId` palette id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `SmartBin` from `types/project.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartBin {
    pub id: String,
    pub name: String,
    pub query: String,
    /// Column the search is limited to; `"all"` matches every field.
    pub column: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `TextClip` from `text/types.ts` (text clips are a `Project` array,
/// linked to tracks by `track_id`; they carry no `media_id`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextClip {
    pub id: String,
    pub track_id: String,
    pub start_time: f64,
    pub duration: f64,
    pub text: String,
    /// Absent on legacy clips: defaults to `DEFAULT_TEXT_STYLE`
    /// via `TextStyle`'s `Default` (audit R1).
    #[serde(default)]
    pub style: TextStyle,
    /// Absent on legacy clips: defaults to `DEFAULT_TEXT_TRANSFORM`
    /// via `Transform`'s `Default` (audit R1).
    #[serde(default)]
    pub transform: Transform,
    /// `TextAnimation`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animation: Option<Value>,
    #[serde(default)]
    pub keyframes: Vec<Keyframe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects: Option<Vec<Effect>>,
    /// `BlendMode` union from `video/types.ts`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_opacity: Option<f64>,
    /// `EmphasisAnimation`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis_animation: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind_subject: Option<bool>,
    /// `ClipMetadata`; kept verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    /// `Text3DSettings`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text3d: Option<Value>,
    /// `TextScroll`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll: Option<Value>,
    /// `TextRun[]` rich-text runs; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `TextStyle` from `text/types.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextStyle {
    #[serde(default = "default_text_font_family")]
    pub font_family: String,
    #[serde(default = "default_text_font_size")]
    pub font_size: f64,
    /// `FontWeight`: `100..=900 | "normal" | "bold"` — number or string.
    /// Absent defaults to `"bold"` (legal), never `null` (audit R7).
    #[serde(default = "default_text_font_weight")]
    pub font_weight: Value,
    /// `"normal" | "italic"`.
    #[serde(default = "default_text_font_style")]
    pub font_style: String,
    #[serde(default = "default_text_color")]
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_blur: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_offset_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_offset_y: Option<f64>,
    /// `TextAlign`: `"left" | "center" | "right" | "justify"`.
    #[serde(default = "default_text_align")]
    pub text_align: String,
    /// `VerticalAlign`: `"top" | "middle" | "bottom"`.
    #[serde(default = "default_vertical_align")]
    pub vertical_align: String,
    #[serde(default = "default_text_line_height")]
    pub line_height: f64,
    #[serde(default = "default_text_letter_spacing")]
    pub letter_spacing: f64,
    /// `TextDecoration`: `"none" | "underline" | "line-through" | "overline"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_decoration: Option<String>,
    /// `TextFill` (solid/gradient); not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Value>,
    /// `TextStroke[]`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strokes: Option<Value>,
    /// `TextBackgroundBox`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_box: Option<Value>,
    /// `TextShaderStyle`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for TextStyle {
    /// Mirrors `DEFAULT_TEXT_STYLE` (`text/types.ts:279-291`) exactly,
    /// including its `strokeColor`/`strokeWidth`. Used when a
    /// `TextClip.style` key is absent entirely (legacy clips); the
    /// per-field serde defaults above fill partial styles field-by-field.
    fn default() -> Self {
        Self {
            font_family: default_text_font_family(),
            font_size: default_text_font_size(),
            font_weight: default_text_font_weight(),
            font_style: default_text_font_style(),
            color: default_text_color(),
            background_color: None,
            stroke_color: Some("#111827".to_string()),
            stroke_width: Some(2.0),
            shadow_color: None,
            shadow_blur: None,
            shadow_offset_x: None,
            shadow_offset_y: None,
            text_align: default_text_align(),
            vertical_align: default_vertical_align(),
            line_height: default_text_line_height(),
            letter_spacing: default_text_letter_spacing(),
            text_decoration: None,
            fill: None,
            strokes: None,
            background_box: None,
            shader: None,
            extra: BTreeMap::new(),
        }
    }
}

/// `ShapeClip` from `graphics/types.ts` (`GraphicClip` base fields are
/// spelled out per graphic kind; TS carries them via extension).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShapeClip {
    pub id: String,
    pub track_id: String,
    pub start_time: f64,
    pub duration: f64,
    /// Always `"shape"` (`GraphicClip.type`).
    #[serde(rename = "type")]
    pub clip_type: String,
    /// `ShapeType` union (e.g. `"rectangle"`, `"path"`, `"mesh-cube"`).
    pub shape_type: String,
    /// `ShapeStyle` (fill/stroke/shadow/...); not yet ported.
    pub style: Value,
    pub transform: Transform,
    #[serde(default)]
    pub keyframes: Vec<Keyframe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects: Option<Vec<Effect>>,
    /// `BlendMode` union from `video/types.ts`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_opacity: Option<f64>,
    /// `EmphasisAnimation`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis_animation: Option<Value>,
    /// `ClipMetadata`; kept verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    /// `Point2D[]` for polygon/path shapes; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extent: Option<Extent>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `SVGClip` from `graphics/types.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SVGClip {
    pub id: String,
    pub track_id: String,
    pub start_time: f64,
    pub duration: f64,
    /// Always `"svg"` (`GraphicClip.type`).
    #[serde(rename = "type")]
    pub clip_type: String,
    pub svg_content: String,
    pub view_box: ViewBox,
    /// `PreserveAspectRatio` union.
    pub preserve_aspect_ratio: String,
    /// `SVGColorStyle`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_style: Option<Value>,
    /// `GraphicAnimation`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_animation: Option<Value>,
    /// `GraphicAnimation`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_animation: Option<Value>,
    pub transform: Transform,
    #[serde(default)]
    pub keyframes: Vec<Keyframe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects: Option<Vec<Effect>>,
    /// `BlendMode` union from `video/types.ts`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_opacity: Option<f64>,
    /// `EmphasisAnimation`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis_animation: Option<Value>,
    /// `ClipMetadata`; kept verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `StickerClip` from `graphics/types.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StickerClip {
    pub id: String,
    pub track_id: String,
    pub start_time: f64,
    pub duration: f64,
    /// `"sticker" | "emoji"` (`GraphicClip.type`).
    #[serde(rename = "type")]
    pub clip_type: String,
    pub image_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub transform: Transform,
    #[serde(default)]
    pub keyframes: Vec<Keyframe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects: Option<Vec<Effect>>,
    /// `BlendMode` union from `video/types.ts`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_opacity: Option<f64>,
    /// `EmphasisAnimation`; not yet ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis_animation: Option<Value>,
    /// `ClipMetadata`; kept verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `ViewBox` from `graphics/types.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewBox {
    pub min_x: f64,
    pub min_y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `{width, height}` authored size from `ShapeClip.extent`. See
/// `Point` on the flattened `extra` (and why this type is not `Copy`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Extent {
    pub width: f64,
    pub height: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real compat fixture (envelope schema 1.2.0: video + audio media,
    // video/text/audio tracks, effect, transition, audio rack, text clip,
    // bins). Path is relative to this file: src/ -> crate -> apps/ -> root.
    const W5_JSON: &str =
        include_str!("../../../apps/web/src/test/fixtures/compat/w5.openreel.json");

    #[test]
    fn w5_fixture_round_trips() {
        let file: ProjectFile =
            serde_json::from_str(W5_JSON).expect("w5 fixture must parse as ProjectFile");

        // Known key fields on the first parse.
        assert_eq!(file.version, "1.2.0");
        assert_eq!(file.project.id, "7556558d-6277-4309-84d6-27ebecf175b3");
        assert_eq!(file.project.name, "Compat w5");
        assert_eq!(file.project.settings.width, 1280);
        assert_eq!(file.project.settings.height, 720);
        assert_eq!(file.project.settings.frame_rate, 30.0);
        assert_eq!(file.project.settings.sample_rate, 48000);
        assert_eq!(file.project.settings.channels, 2);

        let items = &file.project.media_library.items;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].media_type, MediaType::Video);
        assert_eq!(items[0].name, "three-scenes.mp4");
        assert_eq!(items[0].metadata.duration, 6.0);
        assert_eq!(items[0].metadata.width, 640);
        assert_eq!(items[0].source_file.as_ref().unwrap().name, "three-scenes.mp4");
        assert_eq!(items[0].bin_id.as_deref(), Some("bin-a"));
        assert_eq!(items[1].media_type, MediaType::Audio);
        assert_eq!(items[1].name, "tone-4s.wav");

        let tracks = &file.project.timeline.tracks;
        assert_eq!(tracks.len(), 5);
        let main = tracks.iter().find(|t| t.name == "Main").expect("Main track");
        assert_eq!(main.track_type, TrackType::Video);
        assert_eq!(main.clips.len(), 3);
        let clip1 = &main.clips[0];
        assert_eq!(clip1.id, "clip-1");
        assert_eq!(clip1.media_id, "media-scenes");
        assert_eq!(clip1.start_time, 0.0);
        assert_eq!(clip1.duration, 2.0);
        assert_eq!(clip1.transform.opacity, 1.0);
        let clip2 = &main.clips[1];
        assert_eq!(clip2.effects.len(), 1);
        assert_eq!(clip2.effects[0].effect_type, "brightness");
        assert!(clip2.effects[0].enabled);
        assert_eq!(
            clip2.effects[0].params.get("value").and_then(Value::as_f64),
            Some(0.1)
        );
        assert_eq!(main.clips[2].label.as_deref(), Some("rose"));
        assert_eq!(main.transitions.len(), 1);
        assert_eq!(main.transitions[0].clip_a_id, "clip-1");
        assert_eq!(main.transitions[0].transition_type, "crossfade");

        let music = tracks.iter().find(|t| t.name == "Music").expect("Music track");
        assert_eq!(music.track_type, TrackType::Audio);
        assert_eq!(music.sync_lock, Some(false));
        let rack = music.audio_rack.as_ref().expect("music audioRack");
        assert_eq!(rack.effects[0].effect_type, "eq");
        assert_eq!(rack.volume, Some(0.9));

        let text_clips = file.project.text_clips.as_ref().expect("textClips");
        assert_eq!(text_clips.len(), 1);
        assert_eq!(text_clips[0].text, "Compat title");
        assert_eq!(text_clips[0].style.font_family, "Inter");
        assert_eq!(text_clips[0].style.font_weight, Value::String("bold".to_string()));

        assert_eq!(file.project.timeline.duration, 6.0);
        assert_eq!(file.project.timeline.markers[0].label, "Marker A");
        assert_eq!(file.project.bins.as_ref().unwrap().len(), 2);
        assert_eq!(file.project.smart_bins.as_ref().unwrap().len(), 1);

        // Parse -> serialize -> parse must be equal on the typed model
        // (not byte-equal: key order/whitespace/float spelling may differ).
        let json = serde_json::to_string(&file).expect("serialize ProjectFile");
        let reparsed: ProjectFile =
            serde_json::from_str(&json).expect("re-parse serialized ProjectFile");
        assert_eq!(reparsed, file);
        assert_eq!(reparsed.project.name, "Compat w5");
        assert_eq!(reparsed.project.timeline.tracks.len(), 5);

        // The bare `Project` object (no envelope) round-trips too.
        let project_json =
            serde_json::to_string(&file.project).expect("serialize bare Project");
        let project_reparsed: Project =
            serde_json::from_str(&project_json).expect("re-parse bare Project");
        assert_eq!(project_reparsed, file.project);
    }

    #[test]
    fn transition_alignment_enum_wire_spellings_are_closed() {
        // `CommonTransitionParams.alignment` (types/effects.ts):
        // exactly "start" | "center" | "end", lowercase.
        for (alignment, wire) in [
            (TransitionAlignment::Start, "start"),
            (TransitionAlignment::Center, "center"),
            (TransitionAlignment::End, "end"),
        ] {
            assert_eq!(alignment.as_str(), wire);
            assert_eq!(alignment.wire_str(), wire);
            assert_eq!(TransitionAlignment::from_wire_str(wire), Some(alignment));
            let json = serde_json::to_string(&alignment).expect("serialize alignment");
            assert_eq!(json, format!("\"{wire}\""));
            let parsed: TransitionAlignment =
                serde_json::from_str(&json).expect("alignment round-trip");
            assert_eq!(parsed, alignment);
        }
        assert_eq!(TransitionAlignment::default(), TransitionAlignment::Center);
        // Closed enum: unknown/cased/other strings fail (no catch-all).
        for bad in ["middle", "Start", "CENTER", "", "0"] {
            assert_eq!(TransitionAlignment::from_wire_str(bad), None, "{bad:?}");
            assert!(
                serde_json::from_str::<TransitionAlignment>(&format!("\"{bad}\"")).is_err(),
                "{bad:?} must not deserialize"
            );
        }
    }

    #[test]
    fn transition_alignment_reads_params_and_old_json_defaults_center() {
        // Old JSON (no params.alignment, as in the w5 fixture's
        // `"params": {}`) loads as Center.
        let old: Transition = serde_json::from_str(
            r#"{"id":"t-old","clipAId":"a","clipBId":"b","type":"crossfade","duration":0.5,"params":{}}"#,
        )
        .expect("old transition JSON must parse");
        assert_eq!(old.alignment(), TransitionAlignment::Center);

        // The w5 fixture transition likewise reads Center.
        let file: ProjectFile =
            serde_json::from_str(W5_JSON).expect("w5 fixture must parse as ProjectFile");
        let w5_transition = &file
            .project
            .timeline
            .tracks
            .iter()
            .find(|track| track.name == "Main")
            .expect("Main track")
            .transitions[0];
        assert_eq!(w5_transition.alignment(), TransitionAlignment::Center);

        // params.alignment spellings mirror the web union exactly.
        for (wire, expected) in [
            ("start", TransitionAlignment::Start),
            ("center", TransitionAlignment::Center),
            ("end", TransitionAlignment::End),
            // Web else-branch: unknown/non-string values read center.
            ("bogus", TransitionAlignment::Center),
        ] {
            let transition: Transition = serde_json::from_str(&format!(
                r#"{{"id":"t","clipAId":"a","type":"wipe","duration":1,"params":{{"alignment":"{wire}"}}}}"#
            ))
            .expect("transition with alignment must parse");
            assert_eq!(transition.alignment(), expected, "{wire}");
        }
        let numeric: Transition = serde_json::from_str(
            r#"{"id":"t","clipAId":"a","type":"wipe","duration":1,"params":{"alignment":1}}"#,
        )
        .expect("non-string alignment must still parse");
        assert_eq!(numeric.alignment(), TransitionAlignment::Center);

        // set_alignment: Start/End write params.alignment only
        // (never a top-level key — web parity), Center removes it.
        let mut transition = old.clone();
        transition.set_alignment(TransitionAlignment::Start);
        assert_eq!(transition.alignment(), TransitionAlignment::Start);
        assert_eq!(
            transition.params.get("alignment"),
            Some(&Value::String("start".to_string()))
        );
        let json = serde_json::to_string(&transition).expect("serialize transition");
        let value: Value = serde_json::from_str(&json).expect("re-parse as Value");
        let object = value.as_object().expect("transition object");
        assert!(object.get("alignment").is_none(), "no top-level alignment: {json}");
        assert_eq!(
            object["params"]["alignment"],
            Value::String("start".to_string()),
            "{json}"
        );
        transition.set_alignment(TransitionAlignment::Center);
        assert_eq!(transition.alignment(), TransitionAlignment::Center);
        assert!(transition.params.is_empty(), "center removes the key");
        // Round-trip through JSON preserves the accessor result.
        transition.set_alignment(TransitionAlignment::End);
        let reparsed: Transition =
            serde_json::from_str(&serde_json::to_string(&transition).expect("serialize"))
                .expect("re-parse transition");
        assert_eq!(reparsed, transition);
        assert_eq!(reparsed.alignment(), TransitionAlignment::End);
    }

    #[test]
    fn inline_image_caption_and_unknown_fields_round_trip() {
        // Minimal envelope built from the TS types: an image media item +
        // image clip (fixtures carry none), a caption cue, and unknown
        // keys at envelope/project/clip level that must land in `extra`.
        let json = r##"{
          "version": "1.2.0",
          "futureEnvelopeField": "x",
          "project": {
            "id": "p-inline",
            "name": "Inline",
            "createdAt": 1700000000000,
            "modifiedAt": 1700000000001,
            "futureProjectField": {"enabled": true},
            "settings": {"width": 1920, "height": 1080, "frameRate": 25,
                         "sampleRate": 48000, "channels": 2},
            "mediaLibrary": {"items": [{
              "id": "media-img", "name": "still.png", "type": "image",
              "fileHandle": null, "blob": null, "thumbnailUrl": null,
              "waveformData": null,
              "metadata": {"duration": 0, "width": 800, "height": 600,
                           "frameRate": 0, "codec": "png", "sampleRate": 0,
                           "channels": 0, "fileSize": 12345}
            }]},
            "timeline": {
              "duration": 5, "markers": [],
              "subtitles": [{
                "id": "cap-1", "text": "Hello captions",
                "startTime": 0.5, "endTime": 2.5, "speaker": "Ada",
                "words": [{"text": "Hello", "startTime": 0.5, "endTime": 1.0}],
                "style": {"fontFamily": "Inter", "fontSize": 42,
                          "color": "#ffffff", "backgroundColor": "#000000",
                          "position": "bottom"}
              }],
              "tracks": [{
                "id": "trk-1", "name": "Stills", "type": "image",
                "clips": [{
                  "id": "clip-img", "mediaId": "media-img", "trackId": "trk-1",
                  "startTime": 0, "duration": 5, "inPoint": 0, "outPoint": 5,
                  "effects": [], "audioEffects": [],
                  "transform": {"position": {"x": 0.5, "y": 0.5},
                                "scale": {"x": 1, "y": 1}, "rotation": 0,
                                "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1},
                  "volume": 1, "keyframes": [], "futureClipField": 42
                }],
                "transitions": [], "locked": false, "hidden": false,
                "muted": false, "solo": false
              }]
            }
          }
        }"##;

        let file: ProjectFile =
            serde_json::from_str(json).expect("inline fixture must parse");
        assert_eq!(file.extra.get("futureEnvelopeField"), Some(&Value::String("x".to_string())));
        assert_eq!(
            file.project.extra.get("futureProjectField"),
            Some(&serde_json::json!({"enabled": true}))
        );
        assert_eq!(file.project.media_library.items[0].media_type, MediaType::Image);

        let track = &file.project.timeline.tracks[0];
        assert_eq!(track.track_type, TrackType::Image);
        let clip = &track.clips[0];
        assert_eq!(clip.media_id, "media-img");
        assert_eq!(clip.extra.get("futureClipField"), Some(&serde_json::json!(42)));

        let caption = &file.project.timeline.subtitles[0];
        assert_eq!(caption.text, "Hello captions");
        assert_eq!(caption.start_time, 0.5);
        assert_eq!(caption.end_time, 2.5);
        assert_eq!(caption.speaker.as_deref(), Some("Ada"));
        assert_eq!(caption.words.as_ref().unwrap()[0].text, "Hello");
        assert_eq!(caption.style.as_ref().unwrap().position, "bottom");

        let serialized = serde_json::to_string(&file).expect("serialize inline fixture");
        let reparsed: ProjectFile =
            serde_json::from_str(&serialized).expect("re-parse inline fixture");
        assert_eq!(reparsed, file);
        assert_eq!(reparsed.project.extra.get("futureProjectField").unwrap(), &serde_json::json!({"enabled": true}));
    }

    #[test]
    fn schema_version_extraction_envelope_and_fallbacks() {
        // Real envelope shape: ProjectFile.version is the dotted string
        // "1.2.0", packed as 1 * 1_000_000 + 2 * 1_000 + 0.
        let envelope = serde_json::json!({"version": "1.2.0", "project": {}});
        assert_eq!(project_schema_version(&envelope), Some(1_002_000));
        assert_eq!(
            project_schema_version(&envelope),
            Some(current_schema_version_packed())
        );
        // Missing dotted components pad with zero ("1.2" == "1.2.0"), and
        // packing preserves dotted ordering ("1.10.0" > "1.2.0").
        assert_eq!(
            project_schema_version(&serde_json::json!({"version": "1.2"})),
            Some(1_002_000)
        );
        assert!(project_schema_version(&serde_json::json!({"version": "1.10.0"})).unwrap()
            > current_schema_version_packed());

        // "schemaVersion" fallback: numeric and plain-integer-string
        // forms are returned verbatim (current writers never emit them).
        assert_eq!(
            project_schema_version(&serde_json::json!({"schemaVersion": 7})),
            Some(7)
        );
        assert_eq!(
            project_schema_version(&serde_json::json!({"schemaVersion": "7"})),
            Some(7)
        );
        // The real envelope key wins when both are present.
        assert_eq!(
            project_schema_version(
                &serde_json::json!({"version": "1.2.0", "schemaVersion": 9})
            ),
            Some(1_002_000)
        );

        // Bare Project: no version field in the model, so None; a
        // "schemaVersion" key on the bare document is still picked up.
        let bare_project = serde_json::json!({"id": "p1", "name": "Bare"});
        assert_eq!(project_schema_version(&bare_project), None);
        assert_eq!(
            project_schema_version(
                &serde_json::json!({"id": "p1", "name": "Bare", "schemaVersion": 3})
            ),
            Some(3)
        );
    }

    #[test]
    fn schema_version_extraction_missing_and_wrong_type() {
        assert_eq!(project_schema_version(&serde_json::json!({})), None);
        assert_eq!(project_schema_version(&Value::Null), None);
        assert_eq!(project_schema_version(&serde_json::json!(42)), None);
        assert_eq!(
            project_schema_version(&serde_json::json!("1.2.0")),
            None
        );
        for document in [
            serde_json::json!({"version": true}),
            serde_json::json!({"version": null}),
            serde_json::json!({"version": {"nested": true}}),
            serde_json::json!({"version": ["1.2.0"]}),
            serde_json::json!({"version": -1}),
            serde_json::json!({"version": "abc"}),
            serde_json::json!({"version": "1.x.0"}),
            serde_json::json!({"version": "1.1000.0"}),
            serde_json::json!({"version": "1.2.3.4"}),
            serde_json::json!({"version": ""}),
        ] {
            assert_eq!(
                project_schema_version(&document),
                None,
                "document {document} must yield no schema version"
            );
        }
    }

    #[test]
    fn pack_dotted_version_boundaries() {
        assert_eq!(pack_dotted_version("1"), Some(1_000_000));
        assert_eq!(pack_dotted_version("1.2"), Some(1_002_000));
        assert_eq!(pack_dotted_version("01.002.000"), Some(1_002_000));
        assert_eq!(pack_dotted_version("999.999.999"), Some(999_999_999));
        for bad in [
            "",
            "1..2",
            ".1",
            "1.",
            "1.1000.0",
            "1.2.3.4",
            "a",
            "1.x.0",
            "99999999999999999999999",
        ] {
            assert_eq!(pack_dotted_version(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn current_schema_version_packed_const_matches_runtime_packing() {
        // T958 item 5: the compile-time packed constant must agree with
        // the runtime packing of both SCHEMA_VERSION and its literal
        // "1.2.0" spelling (1 * 1_000_000 + 2 * 1_000 + 0), and with the
        // runtime accessor used by migrate_project_value.
        const RUNTIME_PACKED: Option<u64> = pack_dotted_version(SCHEMA_VERSION);
        assert_eq!(CURRENT_SCHEMA_VERSION_PACKED, 1_002_000);
        assert_eq!(RUNTIME_PACKED, Some(CURRENT_SCHEMA_VERSION_PACKED));
        assert_eq!(pack_dotted_version(SCHEMA_VERSION), Some(CURRENT_SCHEMA_VERSION_PACKED));
        assert_eq!(pack_dotted_version("1.2.0"), Some(CURRENT_SCHEMA_VERSION_PACKED));
        assert_eq!(current_schema_version_packed(), CURRENT_SCHEMA_VERSION_PACKED);
    }

    #[test]
    fn migrate_current_version_passthrough_unchanged() {
        // Envelope at the current version (with an unknown key that a
        // typed round-trip would still keep, but a Value transform must
        // not even touch): identity, via both entry points.
        let current = serde_json::json!({
            "version": SCHEMA_VERSION,
            "futureEnvelopeField": {"kept": true},
            "project": {"id": "p1", "name": "Current"},
        });
        assert_eq!(
            migrate_project_value(current.clone()).expect("current passes through"),
            current
        );
        assert_eq!(
            ensure_current_schema(current.clone()).expect("alias passes through"),
            current
        );

        // The real 1.2.0 compat fixture pins the envelope shape.
        let value: Value =
            serde_json::from_str(W5_JSON).expect("w5 fixture must parse as Value");
        assert_eq!(
            project_schema_version(&value),
            Some(current_schema_version_packed())
        );
        assert_eq!(
            migrate_project_value(value.clone()).expect("w5 is current"),
            value
        );
    }

    #[test]
    fn migrate_newer_version_is_rejected() {
        // "1.3.0" is the TS reader threshold (minimumReaderVersion), not
        // a schema version this build writes; both it and a far-future
        // version are newer than SCHEMA_VERSION and must be rejected.
        for (document, shown) in [
            (serde_json::json!({"version": "9.0.0", "project": {}}), "9.0.0"),
            (serde_json::json!({"version": "1.3.0", "project": {}}), "1.3.0"),
        ] {
            assert_eq!(
                migrate_project_value(document),
                Err(format!(
                    "unsupported schema version {shown} (current {SCHEMA_VERSION})"
                ))
            );
        }
    }

    #[test]
    fn migrate_older_unknown_version_is_rejected() {
        // No prior schema version is evidenced in git history (see
        // migrate_project_value), so older documents are rejected
        // honestly instead of being guessed at. (If a 1.1.x shape is
        // ever evidenced, this test is what flips to a migrated fixture.)
        assert_eq!(
            migrate_project_value(serde_json::json!({"version": "1.1.0", "project": {}})),
            Err(format!(
                "unsupported schema version 1.1.0 (current {SCHEMA_VERSION})"
            ))
        );
        assert_eq!(
            migrate_project_value(serde_json::json!({"schemaVersion": 1, "project": {}})),
            Err(format!(
                "unsupported schema version 1 (current {SCHEMA_VERSION})"
            ))
        );
    }

    #[test]
    fn migrate_missing_version_is_rejected() {
        let missing = format!(
            "unsupported schema version: missing or invalid version (current {SCHEMA_VERSION})"
        );
        assert_eq!(
            migrate_project_value(serde_json::json!({"project": {}})),
            Err(missing.clone())
        );
        // A bare Project has no version to migrate; the loader wraps it
        // at SCHEMA_VERSION itself (project_io::load_project_model), so
        // the Value-level migration must not silently label it current.
        assert_eq!(
            ensure_current_schema(serde_json::json!({"id": "p1", "name": "Bare"})),
            Err(missing)
        );
    }

    // Minimal JSON fixtures (mirroring the inline fixture above), with
    // the times under test patched in afterwards, since JSON cannot
    // spell NaN/infinity.
    fn test_clip(start_time: f64, duration: f64) -> Clip {
        let mut clip: Clip = serde_json::from_str(
            r#"{"id":"clip-test","mediaId":"media-test","trackId":"track-test","startTime":0,"duration":0,"inPoint":0,"outPoint":0,"transform":{"position":{"x":0.5,"y":0.5},"scale":{"x":1,"y":1},"rotation":0,"anchor":{"x":0.5,"y":0.5},"opacity":1}}"#,
        )
        .expect("minimal clip JSON must parse");
        clip.start_time = start_time;
        clip.duration = duration;
        clip
    }

    fn test_track(clips: Vec<Clip>) -> Track {
        let mut track: Track = serde_json::from_str(
            r#"{"id":"track-test","type":"video","name":"Test","clips":[],"transitions":[],"locked":false,"hidden":false,"muted":false,"solo":false}"#,
        )
        .expect("minimal track JSON must parse");
        track.clips = clips;
        track
    }

    fn test_timeline(tracks: Vec<Track>) -> Timeline {
        Timeline {
            tracks,
            subtitles: Vec::new(),
            duration: 0.0,
            markers: Vec::new(),
            beat_markers: None,
            beat_analysis: None,
            background_fill_mode: None,
            layout_background_color: None,
            master_audio_rack: None,
            master_plugin_rack: None,
            audio_buses: None,
            mixer_snapshots: None,
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn clip_end_time_finite_sum_and_fallbacks() {
        assert_eq!(test_clip(1.5, 2.5).end_time(), 4.0);
        assert_eq!(test_clip(3.0, 0.0).end_time(), 3.0);
        // Raw model layer: a finite negative duration is summed plain.
        assert_eq!(test_clip(3.0, -1.0).end_time(), 2.0);
        // Non-finite duration falls back to a finite start_time.
        assert_eq!(test_clip(3.0, f64::NAN).end_time(), 3.0);
        assert_eq!(test_clip(3.0, f64::INFINITY).end_time(), 3.0);
        // Overflow to a non-finite sum also falls back to start_time.
        assert_eq!(test_clip(1e308, 1e308).end_time(), 1e308);
        // Non-finite start_time yields 0.0.
        assert_eq!(test_clip(f64::NAN, 2.0).end_time(), 0.0);
        assert_eq!(test_clip(f64::NAN, f64::NAN).end_time(), 0.0);
        assert_eq!(test_clip(f64::INFINITY, 2.0).end_time(), 0.0);
    }

    #[test]
    fn clip_effective_duration_sanitizes() {
        assert_eq!(test_clip(1.5, 2.5).effective_duration(), 2.5);
        assert_eq!(test_clip(3.0, 0.0).effective_duration(), 0.0);
        assert_eq!(test_clip(3.0, -1.0).effective_duration(), 0.0);
        assert_eq!(test_clip(3.0, f64::NAN).effective_duration(), 0.0);
        assert_eq!(test_clip(3.0, f64::INFINITY).effective_duration(), 0.0);
        // Depends on `duration` only, regardless of `start_time`.
        assert_eq!(test_clip(f64::NAN, 2.0).effective_duration(), 2.0);
    }

    #[test]
    fn track_clip_count_and_duration_of_track() {
        let empty = test_track(Vec::new());
        assert_eq!(empty.clip_count(), 0);
        assert_eq!(empty.duration_of_track(), 0.0);

        let track = test_track(vec![
            test_clip(0.0, 2.0),
            test_clip(5.0, 1.5),
            test_clip(2.0, 2.0),
        ]);
        assert_eq!(track.clip_count(), 3);
        assert_eq!(track.duration_of_track(), 6.5);

        // A NaN-duration clip ends at its (finite) start_time.
        let nan_track = test_track(vec![test_clip(4.0, f64::NAN)]);
        assert_eq!(nan_track.clip_count(), 1);
        assert_eq!(nan_track.duration_of_track(), 4.0);

        // A wholly negative clip end does not go below 0.0.
        let negative_track = test_track(vec![test_clip(-10.0, 2.0)]);
        assert_eq!(negative_track.clip_count(), 1);
        assert_eq!(negative_track.duration_of_track(), 0.0);
    }

    #[test]
    fn timeline_max_clip_end_across_tracks() {
        assert_eq!(test_timeline(Vec::new()).max_clip_end(), 0.0);
        assert_eq!(test_timeline(vec![test_track(Vec::new())]).max_clip_end(), 0.0);

        let mut timeline = test_timeline(vec![
            test_track(Vec::new()),
            test_track(vec![test_clip(1.0, 2.0)]),
            test_track(vec![test_clip(4.0, 3.5), test_clip(0.0, 1.0)]),
        ]);
        assert_eq!(timeline.max_clip_end(), 7.5);
        // Derived from clips only, not the stored `duration` field.
        timeline.duration = 99.0;
        assert_eq!(timeline.max_clip_end(), 7.5);
    }

    #[test]
    fn project_total_media_count() {
        // The w5 fixture carries two media items (pinned above too).
        let file: ProjectFile =
            serde_json::from_str(W5_JSON).expect("w5 fixture must parse as ProjectFile");
        let mut project = file.project;
        assert_eq!(project.total_media_count(), 2);

        let item = project.media_library.items[0].clone();
        project.media_library.items.pop();
        assert_eq!(project.total_media_count(), 1);
        project.media_library.items.clear();
        assert_eq!(project.total_media_count(), 0);
        project.media_library.items.push(item);
        assert_eq!(project.total_media_count(), 1);
    }

    #[test]
    fn clip_display_label_precedence_and_trimming() {
        let mut clip = test_clip(0.0, 1.0); // id "clip-test", label None

        // Own label wins over a present media name, returned trimmed.
        // `label` is a `MediaLabelId` palette id in the TS model
        // (e.g. "rose"), surfaced verbatim after trimming.
        clip.label = Some("  rose  ".to_string());
        assert_eq!(clip.display_label(Some("three-scenes.mp4")), "rose");
        assert_eq!(clip.display_label(None), "rose");

        // No label: the media name wins, returned trimmed (ends only;
        // interior whitespace is preserved).
        clip.label = None;
        assert_eq!(
            clip.display_label(Some("  three-scenes.mp4  ")),
            "three-scenes.mp4"
        );
        assert_eq!(clip.display_label(Some("  two  words ")), "two  words");

        // Neither: the clip id is the terminal fallback.
        assert_eq!(clip.display_label(None), "clip-test");
    }

    #[test]
    fn clip_display_label_blank_fallbacks_to_id() {
        let mut clip = test_clip(0.0, 1.0);

        // Blank/whitespace-only label falls through to the media name.
        for blank in ["", "   ", "\t\n "] {
            clip.label = Some(blank.to_string());
            assert_eq!(
                clip.display_label(Some("media.mp4")),
                "media.mp4",
                "label {blank:?} must fall through to the media name"
            );
            // ...and with no usable media name either, to the clip id.
            assert_eq!(clip.display_label(None), "clip-test");
            assert_eq!(clip.display_label(Some("")), "clip-test");
            assert_eq!(clip.display_label(Some("  \t ")), "clip-test");
        }

        // Absent label + blank media name likewise yields the id.
        clip.label = None;
        assert_eq!(clip.display_label(Some("   ")), "clip-test");
        assert_eq!(clip.display_label(Some("")), "clip-test");
    }

    #[test]
    fn track_display_name_trims_and_defaults() {
        let mut track = test_track(Vec::new());

        // Non-blank name wins regardless of index, returned trimmed.
        track.name = "Main".to_string();
        assert_eq!(track.display_name(0), "Main");
        assert_eq!(track.display_name(7), "Main");
        track.name = "  Music  ".to_string();
        assert_eq!(track.display_name(5), "Music");

        // Blank/whitespace-only name falls back to `Track {index + 1}`,
        // mirroring `timeline::default_track_name`.
        for blank in ["", "   ", "\t\n"] {
            track.name = blank.to_string();
            assert_eq!(track.display_name(0), "Track 1", "name {blank:?}");
            assert_eq!(track.display_name(1), "Track 2", "name {blank:?}");
            assert_eq!(track.display_name(4), "Track 5", "name {blank:?}");
            assert_eq!(track.display_name(9), "Track 10", "name {blank:?}");
        }
    }

    // sanitize_timeline_times / sanitize_project tests. Hand-built via
    // serde JSON like test_clip / the inline fixture above; corruption
    // that JSON cannot spell (NaN/infinity) is patched in afterwards,
    // mirroring test_clip's approach.
    fn test_subtitle(start_time: f64, end_time: f64) -> Subtitle {
        let mut subtitle: Subtitle =
            serde_json::from_str(r#"{"id":"sub-test","text":"Hello","startTime":0,"endTime":0}"#)
                .expect("minimal subtitle JSON must parse");
        subtitle.start_time = start_time;
        subtitle.end_time = end_time;
        subtitle
    }

    fn test_subtitle_word(start_time: f64, end_time: f64) -> SubtitleWord {
        let mut word: SubtitleWord =
            serde_json::from_str(r#"{"text":"Hello","startTime":0,"endTime":0}"#)
                .expect("minimal subtitle word JSON must parse");
        word.start_time = start_time;
        word.end_time = end_time;
        word
    }

    fn test_project() -> Project {
        serde_json::from_str(
            r##"{
              "id": "p-test", "name": "Test project",
              "createdAt": 0, "modifiedAt": 0,
              "settings": {"width": 1920, "height": 1080, "frameRate": 30,
                           "sampleRate": 48000, "channels": 2},
              "mediaLibrary": {"items": []},
              "timeline": {
                "duration": 5, "markers": [],
                "subtitles": [{"id": "sub-1", "text": "Hi",
                               "startTime": 0, "endTime": 1}],
                "masterAudioRack": {"effects": [], "volume": 1, "pan": 0},
                "tracks": [{
                  "id": "trk-test", "name": "Audio", "type": "audio",
                  "audioRack": {"effects": [], "volume": 0.9, "pan": -0.5},
                  "clips": [{
                    "id": "clip-test", "mediaId": "media-test",
                    "trackId": "trk-test",
                    "startTime": 0, "duration": 2, "inPoint": 0, "outPoint": 2,
                    "effects": [], "audioEffects": [],
                    "transform": {"position": {"x": 0.5, "y": 0.5},
                                  "scale": {"x": 1, "y": 1}, "rotation": 0,
                                  "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1},
                    "volume": 0.75, "keyframes": []
                  }],
                  "transitions": [], "locked": false, "hidden": false,
                  "muted": false, "solo": false
                }]
              }
            }"##,
        )
        .expect("minimal project JSON must parse")
    }

    #[test]
    fn sanitize_timeline_times_repairs_corrupt_clip_times() {
        assert_eq!(MIN_CLIP_DURATION_SEC, 0.1);
        let mut nan_clip = test_clip(f64::NAN, -5.0);
        nan_clip.in_point = -1.0;
        nan_clip.out_point = f64::NAN;
        let mut inf_clip = test_clip(f64::INFINITY, f64::INFINITY);
        inf_clip.in_point = f64::INFINITY;
        inf_clip.out_point = -2.0;
        let mut tiny_clip = test_clip(1.5, 0.05);
        tiny_clip.in_point = 0.5;
        tiny_clip.out_point = 2.0;
        let nan_duration = test_clip(3.0, f64::NAN);
        let mut timeline =
            test_timeline(vec![test_track(vec![nan_clip, inf_clip, tiny_clip, nan_duration])]);
        timeline.duration = f64::NAN;

        sanitize_timeline_times(&mut timeline);

        assert_eq!(timeline.duration, 0.0);
        let clips = &timeline.tracks[0].clips;
        // Non-finite/negative start, in and out -> 0.0; bad duration -> floor.
        assert_eq!(
            (
                clips[0].start_time,
                clips[0].duration,
                clips[0].in_point,
                clips[0].out_point
            ),
            (0.0, MIN_CLIP_DURATION_SEC, 0.0, 0.0)
        );
        assert_eq!(
            (
                clips[1].start_time,
                clips[1].duration,
                clips[1].in_point,
                clips[1].out_point
            ),
            (0.0, MIN_CLIP_DURATION_SEC, 0.0, 0.0)
        );
        // Finite sub-floor duration floors up; valid times are kept.
        assert_eq!(clips[2].start_time, 1.5);
        assert_eq!(clips[2].duration, MIN_CLIP_DURATION_SEC);
        assert_eq!((clips[2].in_point, clips[2].out_point), (0.5, 2.0));
        // NaN duration floors (load repair, not the inspector's 1.0 placeholder).
        assert_eq!(clips[3].start_time, 3.0);
        assert_eq!(clips[3].duration, MIN_CLIP_DURATION_SEC);
    }

    #[test]
    fn sanitize_timeline_times_repairs_inverted_subtitles() {
        let mut inverted = test_subtitle(5.0, 2.0);
        inverted.words = Some(vec![
            test_subtitle_word(3.0, 1.0),
            test_subtitle_word(f64::NAN, f64::NEG_INFINITY),
        ]);
        let mut timeline = test_timeline(Vec::new());
        timeline.duration = 6.0;
        timeline.subtitles = vec![
            inverted,
            test_subtitle(f64::NAN, -3.0),
            test_subtitle(f64::NEG_INFINITY, f64::INFINITY),
            test_subtitle(1.0, 1.0),
            test_subtitle(2.0, 2.05),
        ];

        sanitize_timeline_times(&mut timeline);

        assert_eq!(timeline.duration, 6.0);
        let subs = &timeline.subtitles;
        // Inverted cue: end repaired to start + MIN.
        assert_eq!(subs[0].start_time, 5.0);
        assert_eq!(subs[0].end_time, 5.0 + MIN_CLIP_DURATION_SEC);
        let words = subs[0].words.as_ref().unwrap();
        assert_eq!(words[0].end_time, 3.0 + MIN_CLIP_DURATION_SEC);
        assert_eq!((words[1].start_time, words[1].end_time), (0.0, 0.0));
        // Each end independently sanitized to 0.0 when non-finite/negative.
        assert_eq!((subs[1].start_time, subs[1].end_time), (0.0, 0.0));
        assert_eq!((subs[2].start_time, subs[2].end_time), (0.0, 0.0));
        // Zero-length and positive sub-minimum spans are preserved.
        assert_eq!((subs[3].start_time, subs[3].end_time), (1.0, 1.0));
        assert_eq!((subs[4].start_time, subs[4].end_time), (2.0, 2.05));
    }

    #[test]
    fn sanitize_timeline_times_leaves_valid_timeline_unchanged() {
        let mut freeze_clip = test_clip(1.0, 2.0);
        freeze_clip.in_point = 2.0;
        freeze_clip.out_point = 2.0; // in == out (freeze) is valid, preserved
        let mut subtitle = test_subtitle(0.5, 2.5);
        subtitle.words = Some(vec![test_subtitle_word(0.5, 1.0)]);
        let mut timeline =
            test_timeline(vec![test_track(vec![freeze_clip, test_clip(4.0, 0.5)])]);
        timeline.duration = 6.0;
        timeline.subtitles = vec![subtitle, test_subtitle(3.0, 3.0)];

        let before = timeline.clone();
        sanitize_timeline_times(&mut timeline);
        assert_eq!(timeline, before);
    }

    #[test]
    fn sanitize_project_repairs_times_and_non_finite_gains() {
        let mut project = test_project();
        // Finite-gain duplicate-id clip (pins: finite gains preserved verbatim,
        // and NO id dedupe — both clips keep id "clip-test").
        let mut finite_clip = project.timeline.tracks[0].clips[0].clone();
        finite_clip.volume = 2.0;
        finite_clip.start_time = 3.0;
        finite_clip.duration = 1.0;
        project.timeline.tracks[0].clips.push(finite_clip);

        project.timeline.master_audio_rack.as_mut().unwrap().volume = Some(f64::INFINITY);
        project.timeline.subtitles[0].start_time = 4.0;
        project.timeline.subtitles[0].end_time = 2.0;
        let track = &mut project.timeline.tracks[0];
        track.audio_rack.as_mut().unwrap().volume = Some(f64::NAN);
        let clip = &mut track.clips[0];
        clip.start_time = -2.0;
        clip.duration = f64::NAN;
        clip.in_point = f64::INFINITY;
        clip.out_point = -1.0;
        clip.volume = f64::NEG_INFINITY;

        sanitize_project(&mut project);

        let track = &project.timeline.tracks[0];
        let clips = &track.clips;
        assert_eq!(
            (
                clips[0].start_time,
                clips[0].duration,
                clips[0].in_point,
                clips[0].out_point
            ),
            (0.0, MIN_CLIP_DURATION_SEC, 0.0, 0.0)
        );
        assert_eq!(clips[0].volume, 1.0);
        assert_eq!(clips[0].id, "clip-test");
        assert_eq!(clips[1].id, "clip-test", "duplicate ids are not deduped");
        assert_eq!(clips[1].volume, 2.0);
        assert_eq!((clips[1].start_time, clips[1].duration), (3.0, 1.0));
        // Linear-gain unity (0 dB) fallback, not silence.
        assert_eq!(track.audio_rack.as_ref().unwrap().volume, Some(1.0));
        assert_eq!(track.audio_rack.as_ref().unwrap().pan, Some(-0.5));
        assert_eq!(
            project.timeline.master_audio_rack.as_ref().unwrap().volume,
            Some(1.0)
        );
        let subtitle = &project.timeline.subtitles[0];
        assert_eq!(subtitle.end_time, 4.0 + MIN_CLIP_DURATION_SEC);
    }

    #[test]
    fn sanitize_project_leaves_valid_project_unchanged() {
        let mut project = test_project();
        let before = project.clone();
        sanitize_project(&mut project);
        assert_eq!(project, before);
    }

    #[test]
    fn text_clip_without_style_or_transform_gets_ts_defaults() {
        // Legacy/agent-built clip with neither `style` nor `transform`
        // (audit R1; TS repairs this in `normalizeProjectTextStyles`):
        // both default wholesale from `DEFAULT_TEXT_STYLE` /
        // `DEFAULT_TEXT_TRANSFORM` (`text/types.ts:279-299`).
        let clip: TextClip = serde_json::from_str(
            r#"{"id":"text-legacy","trackId":"trk-1","startTime":0,"duration":2,"text":"Hello"}"#,
        )
        .expect("text clip without style/transform must parse");
        assert_eq!(clip.style.font_family, "Inter");
        assert_eq!(clip.style.font_size, 48.0);
        assert_eq!(clip.style.font_weight, Value::String("bold".to_string()));
        assert_eq!(clip.style.font_style, "normal");
        assert_eq!(clip.style.color, "#ffffff");
        assert_eq!(clip.style.stroke_color.as_deref(), Some("#111827"));
        assert_eq!(clip.style.stroke_width, Some(2.0));
        assert_eq!(clip.style.text_align, "center");
        assert_eq!(clip.style.vertical_align, "middle");
        assert_eq!(clip.style.line_height, 1.2);
        assert_eq!(clip.style.letter_spacing, 0.0);
        assert_eq!(clip.transform.position, Point { x: 0.5, y: 0.5, extra: BTreeMap::new() });
        assert_eq!(clip.transform.scale, Point { x: 1.0, y: 1.0, extra: BTreeMap::new() });
        assert_eq!(clip.transform.rotation, 0.0);
        assert_eq!(clip.transform.anchor, Point { x: 0.5, y: 0.5, extra: BTreeMap::new() });
        assert_eq!(clip.transform.opacity, 1.0);
    }

    #[test]
    fn partial_text_style_fills_missing_fields_from_ts_defaults() {
        // Partial style (audit R1): present fields win, each missing
        // required field takes its `DEFAULT_TEXT_STYLE` value.
        let clip: TextClip = serde_json::from_str(
            r#"{"id":"text-partial","trackId":"trk-1","startTime":0,"duration":2,"text":"Hello","style":{"fontFamily":"Roboto","fontSize":20}}"#,
        )
        .expect("text clip with partial style must parse");
        assert_eq!(clip.style.font_family, "Roboto");
        assert_eq!(clip.style.font_size, 20.0);
        assert_eq!(clip.style.font_weight, Value::String("bold".to_string()));
        assert_eq!(clip.style.font_style, "normal");
        assert_eq!(clip.style.color, "#ffffff");
        assert_eq!(clip.style.text_align, "center");
        assert_eq!(clip.style.vertical_align, "middle");
        assert_eq!(clip.style.line_height, 1.2);
        assert_eq!(clip.style.letter_spacing, 0.0);
        // Absent transform still defaults as a whole.
        assert_eq!(clip.transform.opacity, 1.0);
        assert_eq!(clip.transform.position, Point { x: 0.5, y: 0.5, extra: BTreeMap::new() });
    }

    #[test]
    fn text_style_without_font_weight_defaults_to_bold() {
        // Audit R7: absent `fontWeight` must become the legal
        // `FontWeight` `"bold"` (`text/types.ts:282`), never `null`.
        let style: TextStyle = serde_json::from_str(
            r##"{"fontFamily":"Inter","fontSize":48,"fontStyle":"normal","color":"#ffffff","textAlign":"center","verticalAlign":"middle","lineHeight":1.2,"letterSpacing":0}"##,
        )
        .expect("text style without fontWeight must parse");
        assert_eq!(style.font_weight, Value::String("bold".to_string()));

        // A present numeric weight is preserved verbatim.
        let weighted: TextStyle = serde_json::from_str(
            r##"{"fontFamily":"Inter","fontSize":48,"fontWeight":700,"fontStyle":"normal","color":"#ffffff","textAlign":"center","verticalAlign":"middle","lineHeight":1.2,"letterSpacing":0}"##,
        )
        .expect("text style with numeric fontWeight must parse");
        assert_eq!(weighted.font_weight, serde_json::json!(700));
    }

    #[test]
    fn project_bins_drop_malformed_entries() {
        // Audit R2: one malformed entry must not fail the whole load;
        // TS `normalizeBins`/`normalizeSmartBins` drop bad entries
        // per-entry (`media/bins.ts:170-184`, `media/smart-bins.ts:49-67`).
        let project: Project = serde_json::from_str(
            r##"{
              "id": "p-legacy", "name": "Legacy bins",
              "createdAt": 0, "modifiedAt": 0,
              "settings": {"width": 1920, "height": 1080, "frameRate": 30,
                           "sampleRate": 48000, "channels": 2},
              "mediaLibrary": {"items": []},
              "timeline": {},
              "bins": [
                {"id": "bin-1", "name": "Keep"},
                {"id": "bin-bad"},
                42,
                {"id": "bin-2", "name": "Also keep", "parentId": "bin-1"}
              ],
              "smartBins": [
                {"id": "smart-1", "name": "Keep", "query": "cat", "column": "all"},
                {"id": "smart-bad", "name": "Bad"},
                "junk"
              ]
            }"##,
        )
        .expect("project with malformed bin entries must parse");

        let bins = project.bins.as_ref().expect("bins present");
        assert_eq!(bins.len(), 2);
        assert_eq!(bins[0].id, "bin-1");
        assert_eq!(bins[1].id, "bin-2");
        assert_eq!(bins[1].parent_id.as_deref(), Some("bin-1"));

        let smart_bins = project.smart_bins.as_ref().expect("smartBins present");
        assert_eq!(smart_bins.len(), 1);
        assert_eq!(smart_bins[0].id, "smart-1");
        assert_eq!(smart_bins[0].column, "all");

        // Dropped entries stay dropped on re-serialize/re-parse.
        let json = serde_json::to_string(&project).expect("serialize project");
        let reparsed: Project =
            serde_json::from_str(&json).expect("re-parse serialized project");
        assert_eq!(reparsed, project);
    }

    #[test]
    fn project_multicam_sources_typed_field_wins_over_extra() {
        // Web compat fixture shape (`multicam.rs` sources test,
        // `multicam-compat.test.ts:15-43`), plus a legacy
        // `multicamGroups` key that must stay verbatim in `extra`.
        let project: Project = serde_json::from_str(
            r##"{
              "id": "p-multi", "name": "Multicam",
              "createdAt": 0, "modifiedAt": 0,
              "settings": {"width": 1920, "height": 1080, "frameRate": 30,
                           "sampleRate": 48000, "channels": 2},
              "mediaLibrary": {"items": []},
              "timeline": {},
              "multicamSources": [
                {
                  "id": "mcsrc_1", "name": "Take", "syncMethod": "audio",
                  "audio": { "mode": "follow" }, "createdAt": 1,
                  "futureSourceField": true,
                  "angles": [
                    { "id": "a1", "name": "A", "mediaId": "media-scenes", "offset": 0, "duration": 6, "color": "#ef4444" },
                    { "id": "a2", "name": "B", "mediaId": "media-tone", "offset": 0.5, "duration": 6, "color": "#22c55e", "futureAngleField": 2 }
                  ]
                },
                { "bogus": true }
              ],
              "multicamGroups": [{ "id": "legacy-1", "activeAngleId": "a1" }]
            }"##,
        )
        .expect("project with multicamSources must parse");

        // Typed field populated (malformed `bogus` entry dropped).
        assert_eq!(project.multicam_sources.len(), 1);
        let source = &project.multicam_sources[0];
        assert_eq!(source.id, "mcsrc_1");
        assert_eq!(source.name, "Take");
        assert_eq!(source.sync_method, "audio");
        assert_eq!(source.audio.mode(), "follow");
        assert_eq!(source.created_at, 1);
        assert_eq!(
            source.extra.get("futureSourceField"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(source.angles.len(), 2);
        assert_eq!(source.angles[0].media_id, "media-scenes");
        assert_eq!(source.angles[1].media_id, "media-tone");
        assert_eq!(source.angles[1].offset, 0.5);
        assert_eq!(
            source.angles[1].extra.get("futureAngleField"),
            Some(&serde_json::json!(2))
        );

        // Named field wins over the flattened `extra`: serde consumes
        // `multicamSources` as the typed field, so `extra` must not
        // also carry it (no duplicate key on re-serialize). Legacy
        // `multicamGroups` is deliberately untyped and stays there.
        assert!(!project.extra.contains_key("multicamSources"));
        assert_eq!(
            project.extra.get("multicamGroups"),
            Some(&serde_json::json!([{ "id": "legacy-1", "activeAngleId": "a1" }]))
        );

        let json = serde_json::to_string(&project).expect("serialize project");
        assert_eq!(
            json.matches("\"multicamSources\"").count(),
            1,
            "multicamSources must serialize exactly once: {json}"
        );
        let value: Value = serde_json::from_str(&json).expect("re-parse as Value");
        assert_eq!(value["multicamSources"][0]["id"], serde_json::json!("mcsrc_1"));
        assert_eq!(value["multicamSources"][0]["angles"][1]["offset"], serde_json::json!(0.5));
        assert_eq!(
            value["multicamSources"][0]["audio"],
            serde_json::json!({ "mode": "follow" })
        );
        assert_eq!(
            value["multicamGroups"],
            serde_json::json!([{ "id": "legacy-1", "activeAngleId": "a1" }])
        );
        let reparsed: Project =
            serde_json::from_str(&json).expect("re-parse serialized project");
        assert_eq!(reparsed, project);
    }

    #[test]
    fn project_without_multicam_sources_stays_empty_and_omitted() {
        // Old JSON (no `multicamSources` key, as in `test_project()`):
        // typed field is empty and re-serialize omits the key, so
        // existing fixture bytes are unchanged.
        let project = test_project();
        assert!(project.multicam_sources.is_empty());
        let value = serde_json::to_value(&project).expect("serialize project");
        assert!(
            value.as_object().expect("project object").get("multicamSources").is_none(),
            "empty multicamSources must be omitted: {value}"
        );

        // Lenient load (spec §3.1): null / non-array / empty /
        // malformed-only values all read as empty, never fail the
        // load, never land in `extra`, and never re-invent the key.
        for bad in [
            serde_json::json!(null),
            serde_json::json!("x"),
            serde_json::json!(42),
            serde_json::json!({}),
            serde_json::json!([]),
            serde_json::json!([{ "bogus": true }]),
        ] {
            let mut document = serde_json::to_value(test_project()).expect("serialize base");
            document
                .as_object_mut()
                .expect("project object")
                .insert("multicamSources".to_string(), bad.clone());
            let parsed: Project =
                serde_json::from_value(document).expect("lenient multicamSources must parse");
            assert!(parsed.multicam_sources.is_empty(), "bad value {bad} must read empty");
            assert!(!parsed.extra.contains_key("multicamSources"), "bad value {bad}");
            let out = serde_json::to_value(&parsed).expect("serialize parsed");
            assert!(
                out.as_object().expect("project object").get("multicamSources").is_none(),
                "bad value {bad} must not re-invent the key: {out}"
            );
        }
    }

    #[test]
    fn rgb_unknown_key_round_trips() {
        // `Rgb` is a leaf struct: unknown keys must land in `extra`
        // rather than being dropped on re-serialize.
        let rgb: Rgb = serde_json::from_str(r#"{"r":0.1,"g":0.2,"b":0.3,"futureAlpha":0.5}"#)
            .expect("rgb with unknown key must parse");
        assert_eq!(rgb.extra.get("futureAlpha"), Some(&serde_json::json!(0.5)));

        let json = serde_json::to_string(&rgb).expect("serialize rgb");
        assert!(json.contains("futureAlpha"), "serialized Rgb dropped unknown key: {json}");
        let reparsed: Rgb = serde_json::from_str(&json).expect("re-parse rgb");
        assert_eq!(reparsed, rgb);

        // Known-only input (existing fixtures) still parses with an
        // empty `extra` and re-serializes without extra keys.
        let plain: Rgb =
            serde_json::from_str(r#"{"r":1,"g":0,"b":0}"#).expect("plain rgb must parse");
        assert!(plain.extra.is_empty());
        assert_eq!(
            serde_json::to_value(&plain).expect("plain rgb to value"),
            serde_json::json!({"r": 1.0, "g": 0.0, "b": 0.0})
        );
    }

    #[test]
    fn view_box_unknown_key_round_trips() {
        // `ViewBox` is a leaf struct: unknown keys must land in
        // `extra` rather than being dropped on re-serialize.
        let view_box: ViewBox = serde_json::from_str(
            r#"{"minX":0,"minY":0,"width":100,"height":50,"futureViewField":{"x":1}}"#,
        )
        .expect("view box with unknown key must parse");
        assert_eq!(
            view_box.extra.get("futureViewField"),
            Some(&serde_json::json!({"x": 1}))
        );

        let json = serde_json::to_string(&view_box).expect("serialize view box");
        assert!(
            json.contains("futureViewField"),
            "serialized ViewBox dropped unknown key: {json}"
        );
        let reparsed: ViewBox = serde_json::from_str(&json).expect("re-parse view box");
        assert_eq!(reparsed, view_box);

        // Known-only input (existing fixtures) still parses with an
        // empty `extra` and re-serializes without extra keys.
        let plain: ViewBox = serde_json::from_str(
            r#"{"minX":0,"minY":0,"width":100,"height":50}"#,
        )
        .expect("plain view box must parse");
        assert!(plain.extra.is_empty());
        assert_eq!(
            serde_json::to_value(&plain).expect("plain view box to value"),
            serde_json::json!({"minX": 0.0, "minY": 0.0, "width": 100.0, "height": 50.0})
        );
    }

    #[test]
    fn leaf_value_objects_preserve_unknown_keys() {
        // `Point`/`Point3`/`Crop`/`Extent` are leaf value objects like
        // `Rgb`/`ViewBox` above: unknown keys written by newer web
        // writers must land in `extra`, not be dropped on save. They
        // previously had no `extra` (and were `Copy`), so e.g. a future
        // key inside `transform.position` was silently lost.
        let point: Point = serde_json::from_str(r#"{"x":0.5,"y":0.25,"futurePointField":1}"#)
            .expect("point with unknown key must parse");
        assert_eq!(point.extra.get("futurePointField"), Some(&serde_json::json!(1)));
        let json = serde_json::to_string(&point).expect("serialize point");
        assert!(json.contains("futurePointField"), "serialized Point dropped unknown key: {json}");
        let reparsed: Point = serde_json::from_str(&json).expect("re-parse point");
        assert_eq!(reparsed, point);

        let point3: Point3 =
            serde_json::from_str(r#"{"x":1,"y":2,"z":3,"futurePoint3Field":true}"#)
                .expect("point3 with unknown key must parse");
        assert_eq!(point3.extra.get("futurePoint3Field"), Some(&serde_json::json!(true)));
        let json = serde_json::to_string(&point3).expect("serialize point3");
        assert!(json.contains("futurePoint3Field"), "serialized Point3 dropped unknown key: {json}");
        let reparsed: Point3 = serde_json::from_str(&json).expect("re-parse point3");
        assert_eq!(reparsed, point3);

        let crop: Crop = serde_json::from_str(
            r#"{"x":0,"y":0,"width":1,"height":1,"futureCropField":"feather"}"#,
        )
        .expect("crop with unknown key must parse");
        assert_eq!(crop.extra.get("futureCropField"), Some(&serde_json::json!("feather")));
        let json = serde_json::to_string(&crop).expect("serialize crop");
        assert!(json.contains("futureCropField"), "serialized Crop dropped unknown key: {json}");
        let reparsed: Crop = serde_json::from_str(&json).expect("re-parse crop");
        assert_eq!(reparsed, crop);

        let extent: Extent =
            serde_json::from_str(r#"{"width":640,"height":360,"futureExtentField":2}"#)
                .expect("extent with unknown key must parse");
        assert_eq!(extent.extra.get("futureExtentField"), Some(&serde_json::json!(2)));
        let json = serde_json::to_string(&extent).expect("serialize extent");
        assert!(
            json.contains("futureExtentField"),
            "serialized Extent dropped unknown key: {json}"
        );
        let reparsed: Extent = serde_json::from_str(&json).expect("re-parse extent");
        assert_eq!(reparsed, extent);

        // Nested in a real transform: unknown keys inside the inline
        // position/crop/rotate3d objects survive a Clip round-trip.
        let clip: Clip = serde_json::from_str(
            r##"{"id":"clip-test","mediaId":"media-test","trackId":"track-test","startTime":0,"duration":1,"inPoint":0,"outPoint":1,"transform":{"position":{"x":0.5,"y":0.5,"futurePointField":1},"scale":{"x":1,"y":1},"rotation":0,"anchor":{"x":0.5,"y":0.5},"opacity":1,"rotate3d":{"x":0,"y":0,"z":0,"futurePoint3Field":true},"crop":{"x":0,"y":0,"width":1,"height":1,"futureCropField":"feather"}}}"##,
        )
        .expect("clip with nested unknown leaf keys must parse");
        assert_eq!(
            clip.transform.position.extra.get("futurePointField"),
            Some(&serde_json::json!(1))
        );
        assert_eq!(
            clip.transform.rotate_3d.as_ref().unwrap().extra.get("futurePoint3Field"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            clip.transform.crop.as_ref().unwrap().extra.get("futureCropField"),
            Some(&serde_json::json!("feather"))
        );
        let json = serde_json::to_string(&clip).expect("serialize clip");
        for key in ["futurePointField", "futurePoint3Field", "futureCropField"] {
            assert!(json.contains(key), "serialized Clip dropped nested unknown key {key}: {json}");
        }
        let reparsed: Clip = serde_json::from_str(&json).expect("re-parse clip");
        assert_eq!(reparsed, clip);

        // Known-only input (existing fixtures) still parses with an
        // empty `extra`.
        let plain: Point =
            serde_json::from_str(r#"{"x":0.5,"y":0.5}"#).expect("plain point must parse");
        assert!(plain.extra.is_empty());
        assert_eq!(
            serde_json::to_value(&plain).expect("plain point to value"),
            serde_json::json!({"x": 0.5, "y": 0.5})
        );
    }

    /// Minimal clip document carrying `grading` as `colorGrading`
    /// (T2550 carrier tests).
    fn clip_json_with_color_grading(grading: Value) -> Value {
        serde_json::json!({
            "id": "clip-grade", "mediaId": "media-1", "trackId": "track-1",
            "startTime": 0, "duration": 2, "inPoint": 0, "outPoint": 2,
            "transform": {
                "position": {"x": 0.5, "y": 0.5}, "scale": {"x": 1, "y": 1},
                "rotation": 0, "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1
            },
            "colorGrading": grading
        })
    }

    #[test]
    fn clip_color_grading_web_fixture_round_trips_typed() {
        // Web fixture shape built from `DEFAULT_*`
        // (`color-grading-defaults.ts:12-60`) + engine types
        // (`color-grading-engine.ts:12-138`), made non-neutral, plus
        // unknown keys at three levels that must round-trip in `extra`.
        let grading = serde_json::json!({
            "temperature": 15, "tint": -20,
            "colorWheels": {
                "shadows": {"r": 0.1, "g": 0, "b": -0.1, "futureChannelField": 1},
                "midtones": {"r": 0, "g": 0.05, "b": 0},
                "highlights": {"r": 0, "g": 0, "b": 0.1},
                "shadowsLift": 0.05, "midtonesGamma": 1.2, "highlightsGain": 1.1,
                "futureWheelField": true
            },
            "curves": {
                "rgb": [{"x": 0, "y": 0}, {"x": 0.5, "y": 0.4}, {"x": 1, "y": 1}],
                "red": [{"x": 0, "y": 0}, {"x": 1, "y": 1}],
                "green": [{"x": 0, "y": 0.1}, {"x": 1, "y": 1}],
                "blue": [{"x": 0, "y": 0}, {"x": 1, "y": 1}]
            },
            "hsl": {
                "hue": [10, 0, 0, 0, 0, 0, 0, 0],
                "saturation": [0.1, 0, 0, 0, 0, 0, 0, 0],
                "luminance": [0, 0, 0, 0, 0, 0, 0, 0]
            },
            "tone": {"exposure": 0.1, "contrast": 0, "highlights": 0,
                     "shadows": 0, "whites": 0, "blacks": 0},
            "vignette": {"amount": -0.3, "midpoint": 0.5, "roundness": 0, "feather": 0.5},
            "hueCurves": {
                "hueVsSat": [{"x": 0, "y": 0.5}, {"x": 1, "y": 0.5}],
                "hueVsHue": [{"x": 0, "y": 0.5}, {"x": 1, "y": 0.5}],
                "hueVsLuma": [{"x": 0, "y": 0.5}, {"x": 1, "y": 0.5}],
                "lumaVsSat": [{"x": 0, "y": 0.5}, {"x": 1, "y": 0.5}]
            },
            "lut": {"data": [0, 128, 255], "size": 2, "intensity": 0.8},
            "pipelineVersion": 2,
            "futureGradingField": {"x": 1}
        });
        let clip: Clip = serde_json::from_value(clip_json_with_color_grading(grading))
            .expect("clip with web colorGrading must parse");
        let g = clip.color_grading.as_ref().expect("typed grading present");
        assert_eq!(g.temperature, Some(15.0));
        assert_eq!(g.tint, Some(-20.0));
        assert_eq!(g.pipeline_version, Some(2));
        let wheels = g.color_wheels.as_ref().expect("wheels present");
        assert!((wheels.shadows.r - 0.1).abs() < 1e-12);
        assert!((wheels.midtones_gamma - 1.2).abs() < 1e-12);
        assert!((wheels.highlights_gain - 1.1).abs() < 1e-12);
        assert_eq!(
            wheels.shadows.extra.get("futureChannelField"),
            Some(&serde_json::json!(1))
        );
        assert_eq!(
            wheels.extra.get("futureWheelField"),
            Some(&serde_json::json!(true))
        );
        let curves = g.curves.as_ref().expect("curves present");
        assert_eq!(curves.rgb.len(), 3);
        assert!((curves.rgb[1].y - 0.4).abs() < 1e-12);
        assert!((curves.green[0].y - 0.1).abs() < 1e-12);
        let hsl = g.hsl.as_ref().expect("hsl present");
        assert_eq!(hsl.hue.len(), 8);
        assert_eq!(hsl.hue[0], 10.0);
        assert!((hsl.saturation[0] - 0.1).abs() < 1e-12);
        // LUT stays verbatim `Value` (see `ClipColorGrading` docs).
        assert_eq!(
            g.lut,
            Some(serde_json::json!({"data": [0, 128, 255], "size": 2, "intensity": 0.8}))
        );
        assert_eq!(
            g.extra.get("futureGradingField"),
            Some(&serde_json::json!({"x": 1}))
        );

        let json = serde_json::to_string(&clip).expect("serialize clip");
        assert_eq!(
            json.matches("\"colorGrading\"").count(),
            1,
            "colorGrading must serialize exactly once: {json}"
        );
        let value: Value = serde_json::from_str(&json).expect("re-parse as Value");
        let cg = &value["colorGrading"];
        assert_eq!(cg["temperature"].as_f64(), Some(15.0));
        assert_eq!(cg["tint"].as_f64(), Some(-20.0));
        assert_eq!(cg["pipelineVersion"].as_i64(), Some(2));
        assert_eq!(cg["futureGradingField"]["x"], serde_json::json!(1));
        assert_eq!(cg["colorWheels"]["futureWheelField"], serde_json::json!(true));
        assert_eq!(
            cg["colorWheels"]["shadows"]["futureChannelField"],
            serde_json::json!(1)
        );
        assert_eq!(cg["lut"]["size"], serde_json::json!(2));
        let reparsed: Clip = serde_json::from_str(&json).expect("re-parse clip");
        assert_eq!(reparsed, clip);
    }

    #[test]
    fn clip_color_grading_partial_stays_partial_and_absent_omitted() {
        // Partial web object: only the written key re-serializes.
        let clip: Clip =
            serde_json::from_value(clip_json_with_color_grading(serde_json::json!({"temperature": 10})))
                .expect("partial grading must parse");
        let g = clip.color_grading.as_ref().expect("partial grading present");
        assert_eq!(g.temperature, Some(10.0));
        assert_eq!(g.tint, None);
        assert!(g.color_wheels.is_none() && g.curves.is_none() && g.hsl.is_none());
        let value = serde_json::to_value(&clip).expect("serialize clip");
        let cg = value["colorGrading"].as_object().expect("grading object");
        assert_eq!(cg.len(), 1, "partial grading grew keys: {cg:?}");
        assert_eq!(cg["temperature"].as_f64(), Some(10.0));

        // Empty object is a present-but-neutral grade.
        let clip: Clip =
            serde_json::from_value(clip_json_with_color_grading(serde_json::json!({})))
                .expect("empty grading must parse");
        assert_eq!(clip.color_grading, Some(ClipColorGrading::default()));

        // Absent key: `None`, and serialize omits the key entirely
        // (existing fixtures without a grade are byte-unchanged).
        let mut document = clip_json_with_color_grading(serde_json::json!({"temperature": 10}));
        document
            .as_object_mut()
            .expect("clip object")
            .remove("colorGrading");
        let clip: Clip =
            serde_json::from_value(document).expect("clip without grading must parse");
        assert_eq!(clip.color_grading, None);
        let value = serde_json::to_value(&clip).expect("serialize clip");
        assert!(
            value.as_object().expect("clip object").get("colorGrading").is_none(),
            "absent grading must not re-invent the key: {value}"
        );
    }

    #[test]
    fn clip_color_grading_lenient_bad_shapes_drop_not_fail() {
        // Malformed grades drop to `None` per-object (the multicam
        // lenient posture): the load never fails, nothing lands in
        // `Clip.extra`, and serialize never re-invents the key.
        for bad in [
            serde_json::json!(null),
            serde_json::json!("warm"),
            serde_json::json!(42),
            serde_json::json!([1, 2]),
            serde_json::json!({"temperature": "hot"}),
            serde_json::json!({"colorWheels": {"shadowsLift": "x"}}),
            serde_json::json!({"hsl": {"hue": "wide"}}),
        ] {
            let clip: Clip = serde_json::from_value(clip_json_with_color_grading(bad.clone()))
                .expect("lenient colorGrading must never fail the clip load");
            assert_eq!(clip.color_grading, None, "bad grading {bad} must drop");
            assert!(!clip.extra.contains_key("colorGrading"), "bad value {bad}");
            let value = serde_json::to_value(&clip).expect("serialize clip");
            assert!(
                value.as_object().expect("clip object").get("colorGrading").is_none(),
                "dropped grading {bad} must not re-invent the key: {value}"
            );
        }
    }

    #[test]
    fn clip_color_grading_subobject_defaults_fill_web_defaults() {
        // Present-but-empty sub-objects fill from the web `DEFAULT_*`
        // values (`color-grading-defaults.ts:12-60`, `hue-curves.ts:75-84`).
        let grading = serde_json::json!({
            "colorWheels": {}, "curves": {}, "hsl": {},
            "tone": {}, "vignette": {}, "hueCurves": {}
        });
        let clip: Clip = serde_json::from_value(clip_json_with_color_grading(grading))
            .expect("empty sub-objects must parse");
        let g = clip.color_grading.as_ref().expect("grading present");

        let wheels = g.color_wheels.as_ref().expect("wheels present");
        assert_eq!(wheels, &ColorWheelValues::default());
        assert_eq!(wheels.midtones_gamma, 1.0);
        assert_eq!(wheels.highlights_gain, 1.0);
        assert_eq!(wheels.shadows_lift, 0.0);

        let curves = g.curves.as_ref().expect("curves present");
        assert_eq!(curves, &CurvesValues::default());
        for channel in [&curves.rgb, &curves.red, &curves.green, &curves.blue] {
            assert_eq!(channel.len(), 2);
            assert_eq!((channel[0].x, channel[0].y), (0.0, 0.0));
            assert_eq!((channel[1].x, channel[1].y), (1.0, 1.0));
        }

        let hsl = g.hsl.as_ref().expect("hsl present");
        assert_eq!(hsl, &HslValues::default());
        assert_eq!(hsl.hue, vec![0.0; 8]);
        assert_eq!(hsl.saturation, vec![0.0; 8]);
        assert_eq!(hsl.luminance, vec![0.0; 8]);

        let tone = g.tone.as_ref().expect("tone present");
        assert_eq!(tone, &ToneValues::default());

        let vignette = g.vignette.as_ref().expect("vignette present");
        assert_eq!(vignette, &VignetteValues::default());
        assert_eq!(vignette.midpoint, 0.5);
        assert_eq!(vignette.feather, 0.5);
        assert_eq!(vignette.amount, 0.0);

        let hue_curves = g.hue_curves.as_ref().expect("hue curves present");
        assert_eq!(hue_curves, &HueCurvesValues::default());
        for curve in [
            &hue_curves.hue_vs_sat,
            &hue_curves.hue_vs_hue,
            &hue_curves.hue_vs_luma,
            &hue_curves.luma_vs_sat,
        ] {
            assert_eq!(curve.len(), 2);
            assert_eq!((curve[0].x, curve[0].y), (0.0, 0.5));
            assert_eq!((curve[1].x, curve[1].y), (1.0, 0.5));
        }
    }

    // T2598 sequence carrier tests. Web shape: `Sequence`
    // (`types/project.ts:98-112`) embedded on `Project.sequences`
    // with `activeSequenceId`/`openSequenceIds` (`project.ts:152-156`);
    // a nest is an ordinary clip with `mediaId: "compound:<id>"`
    // (`timeline/sequences.ts:507-512`), never a clip field.
    fn test_sequence(id: &str, name: &str) -> Sequence {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": name,
            "settings": {"width": 640, "height": 360, "frameRate": 25,
                         "sampleRate": 48000, "channels": 2},
            "timeline": {"tracks": [], "subtitles": [], "duration": 0, "markers": []},
            "createdAt": 10,
            "modifiedAt": 20
        }))
        .expect("minimal sequence JSON must parse")
    }

    /// Web-shaped legacy `CompoundClip` (`nested-sequence-engine.ts:
    /// 14-23`, content `:4-12`): one video track with one clip
    /// spanning `1..3`, so `content.duration` (3) equals the max
    /// clip end, as web writers emit it.
    fn legacy_compound_value(id: &str, name: &str) -> Value {
        serde_json::json!({
            "id": id, "name": name, "color": "#8b5cf6",
            "createdAt": 111, "modifiedAt": 222,
            "content": {
                "clips": [{
                    "id": "c-inner", "mediaId": "media-1", "trackId": "t-inner",
                    "startTime": 1, "duration": 2, "inPoint": 0, "outPoint": 2,
                    "effects": [], "audioEffects": [],
                    "transform": {"position": {"x": 0.5, "y": 0.5},
                                  "scale": {"x": 1, "y": 1}, "rotation": 0,
                                  "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1},
                    "volume": 1, "keyframes": []
                }],
                "tracks": [{
                    "id": "t-inner", "type": "video", "name": "Inner",
                    "clips": [{
                        "id": "c-inner", "mediaId": "media-1", "trackId": "t-inner",
                        "startTime": 1, "duration": 2, "inPoint": 0, "outPoint": 2,
                        "effects": [], "audioEffects": [],
                        "transform": {"position": {"x": 0.5, "y": 0.5},
                                      "scale": {"x": 1, "y": 1}, "rotation": 0,
                                      "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1},
                        "volume": 1, "keyframes": []
                    }]
                }],
                "duration": 3
            }
        })
    }

    #[test]
    fn project_sequences_web_shape_round_trip() {
        let project: Project = serde_json::from_str(
            r##"{
              "id": "p-seqs", "name": "Sequences",
              "createdAt": 0, "modifiedAt": 0,
              "settings": {"width": 1920, "height": 1080, "frameRate": 30,
                           "sampleRate": 48000, "channels": 2},
              "mediaLibrary": {"items": []},
              "timeline": {},
              "sequences": [
                {
                  "id": "seq_main", "name": "Sequence 1",
                  "settings": {"width": 1920, "height": 1080, "frameRate": 30,
                               "sampleRate": 48000, "channels": 2},
                  "timeline": {"tracks": [], "subtitles": [], "duration": 0, "markers": []},
                  "createdAt": 100, "modifiedAt": 200
                },
                {
                  "id": "seq-2", "name": "Nested Sequence 1",
                  "settings": {"width": 640, "height": 360, "frameRate": 25,
                               "sampleRate": 44100, "channels": 2},
                  "timeline": {
                    "tracks": [{
                      "id": "t-inner", "type": "video", "name": "Inner",
                      "clips": [{
                        "id": "c-inner", "mediaId": "media-1", "trackId": "t-inner",
                        "startTime": 0, "duration": 2, "inPoint": 0, "outPoint": 2,
                        "effects": [], "audioEffects": [],
                        "transform": {"position": {"x": 0.5, "y": 0.5},
                                      "scale": {"x": 1, "y": 1}, "rotation": 0,
                                      "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1},
                        "volume": 1, "keyframes": []
                      }]
                    }],
                    "subtitles": [], "duration": 2, "markers": []
                  },
                  "inPoint": 0, "outPoint": 2,
                  "color": "#8b5cf6", "binId": "bin-1",
                  "sourceTrackIds": {"t-inner": "t-outer"},
                  "createdAt": 300, "modifiedAt": 400,
                  "futureSeqField": true
                }
              ],
              "activeSequenceId": "seq_main",
              "openSequenceIds": ["seq_main", "seq-2"],
              "compoundClips": [{"id": "seq-2", "name": "Nested Sequence 1"}],
              "nestedInstances": [{"id": "nest-1", "compoundClipId": "seq-2"}],
              "linkedCompositions": [{
                "id": "link-1", "name": "Lower third",
                "template": {"id": "tpl-1", "futureTemplateKey": 1},
                "createdAt": 1, "modifiedAt": 2, "revision": 3
              }]
            }"##,
        )
        .expect("project with sequences must parse");

        let sequences = project.sequences.as_ref().expect("sequences present");
        assert_eq!(sequences.len(), 2);
        assert_eq!(sequences[0].id, "seq_main");
        assert_eq!(sequences[0].created_at, 100);
        let nested = &sequences[1];
        assert_eq!(nested.id, "seq-2");
        assert_eq!(nested.name, "Nested Sequence 1");
        assert_eq!(nested.settings.width, 640);
        assert_eq!(nested.settings.frame_rate, 25.0);
        assert_eq!(nested.timeline.tracks.len(), 1);
        assert_eq!(nested.timeline.tracks[0].clips[0].media_id, "media-1");
        assert_eq!(nested.in_point, Some(0.0));
        assert_eq!(nested.out_point, Some(2.0));
        assert_eq!(nested.color.as_deref(), Some("#8b5cf6"));
        assert_eq!(nested.bin_id.as_deref(), Some("bin-1"));
        assert_eq!(
            nested.source_track_ids.as_ref().map(|m| m.get("t-inner").map(String::as_str)),
            Some(Some("t-outer"))
        );
        assert_eq!(nested.extra.get("futureSeqField"), Some(&serde_json::json!(true)));

        assert_eq!(project.active_sequence_id.as_deref(), Some("seq_main"));
        assert_eq!(
            project.open_sequence_ids.as_deref(),
            Some(["seq_main".to_string(), "seq-2".to_string()].as_slice())
        );
        // Verbatim carriers: compound projection and nest instances.
        // The linked-composition master is typed since T2688 except
        // its `template` payload, which stays verbatim `Value` (the
        // minimal `{"id": ..., "futureTemplateKey": ...}` object here
        // is kept as-is — no GraphicTemplate validation at this layer).
        assert_eq!(project.compound_clips.as_ref().expect("compoundClips").len(), 1);
        assert_eq!(project.nested_instances.as_ref().expect("nestedInstances").len(), 1);
        let linked = project.linked_compositions.as_ref().expect("linkedCompositions");
        assert_eq!(linked.len(), 1);
        assert_eq!(linked[0].id, "link-1");
        assert_eq!(linked[0].name, "Lower third");
        assert_eq!(linked[0].created_at, 1);
        assert_eq!(linked[0].modified_at, 2);
        assert_eq!(linked[0].revision, 3);
        assert_eq!(linked[0].template["id"], serde_json::json!("tpl-1"));
        assert_eq!(linked[0].template["futureTemplateKey"], serde_json::json!(1));

        // Named fields win over the flattened `extra` (no duplicate
        // keys on re-serialize), and the whole project round-trips.
        for key in [
            "sequences",
            "activeSequenceId",
            "openSequenceIds",
            "compoundClips",
            "nestedInstances",
            "linkedCompositions",
        ] {
            assert!(!project.extra.contains_key(key), "extra must not carry {key}");
        }
        let json = serde_json::to_string(&project).expect("serialize project");
        for key in ["\"sequences\"", "\"activeSequenceId\"", "\"linkedCompositions\""] {
            assert_eq!(json.matches(key).count(), 1, "{key} must serialize exactly once: {json}");
        }
        let reparsed: Project =
            serde_json::from_str(&json).expect("re-parse serialized project");
        assert_eq!(reparsed, project);
    }

    #[test]
    fn project_sequences_absent_and_lenient_bad_shapes() {
        // Pre-sequence projects (`test_project` has none of the keys):
        // fields read absent and re-serialize omits every key.
        let project = test_project();
        assert_eq!(project.sequences, None);
        assert_eq!(project.active_sequence_id, None);
        assert_eq!(project.open_sequence_ids, None);
        assert_eq!(project.linked_compositions, None);
        let value = serde_json::to_value(&project).expect("serialize project");
        let object = value.as_object().expect("project object");
        for key in ["sequences", "activeSequenceId", "openSequenceIds", "linkedCompositions"] {
            assert!(!object.contains_key(key), "absent {key} must be omitted: {value}");
        }

        // Lenient load (T2598), mirroring the multicam posture: null /
        // non-array / empty / malformed-only all read as no sequences,
        // never fail the load, never land in `extra`, never re-invent
        // the key.
        for bad in [
            serde_json::json!(null),
            serde_json::json!("x"),
            serde_json::json!(42),
            serde_json::json!({}),
            serde_json::json!([]),
            serde_json::json!([{ "bogus": true }]),
        ] {
            let mut document = serde_json::to_value(test_project()).expect("serialize base");
            document
                .as_object_mut()
                .expect("project object")
                .insert("sequences".to_string(), bad.clone());
            let parsed: Project =
                serde_json::from_value(document).expect("lenient sequences must parse");
            let kept = match &parsed.sequences {
                None => 0,
                Some(entries) => entries.len(),
            };
            assert_eq!(kept, 0, "bad value {bad} must read empty");
            assert!(!parsed.extra.contains_key("sequences"), "bad value {bad}");
            let out = serde_json::to_value(&parsed).expect("serialize parsed");
            assert!(
                out.as_object().expect("project object").get("sequences").is_none(),
                "bad value {bad} must not re-invent the key: {out}"
            );
        }

        // Mixed array: entries failing `Sequence` validation drop
        // per-entry (non-string id, missing settings, bad timeline
        // tracks); a minimal entry without timestamps keeps its
        // place with `0` timestamps (web `isSequence` does not
        // require them, `sequences.ts:162-166`).
        let good_no_timestamps = serde_json::json!({
            "id": "seq-2", "name": "Minimal",
            "settings": {"width": 640, "height": 360, "frameRate": 25,
                         "sampleRate": 48000, "channels": 2},
            "timeline": {"tracks": []}
        });
        let mut document = serde_json::to_value(test_project()).expect("serialize base");
        document
            .as_object_mut()
            .expect("project object")
            .insert(
                "sequences".to_string(),
                serde_json::json!([
                    serde_json::json!({
                        "id": "seq-1", "name": "Keep",
                        "settings": {"width": 640, "height": 360, "frameRate": 25,
                                     "sampleRate": 48000, "channels": 2},
                        "timeline": {"tracks": []},
                        "createdAt": 10, "modifiedAt": 20
                    }),
                    42,
                    serde_json::json!({"id": 7, "name": "Bad id",
                                       "settings": {"width": 640, "height": 360, "frameRate": 25,
                                                    "sampleRate": 48000, "channels": 2},
                                       "timeline": {"tracks": []}}),
                    serde_json::json!({"id": "seq-no-settings", "name": "No settings",
                                       "timeline": {"tracks": []}}),
                    serde_json::json!({"id": "seq-bad-timeline", "name": "Bad timeline",
                                       "settings": {"width": 640, "height": 360, "frameRate": 25,
                                                    "sampleRate": 48000, "channels": 2},
                                       "timeline": {"tracks": "no"}}),
                    good_no_timestamps,
                ]),
            );
        let parsed: Project =
            serde_json::from_value(document).expect("mixed sequences must parse leniently");
        let sequences = parsed.sequences.as_ref().expect("kept sequences present");
        assert_eq!(sequences.len(), 2);
        assert_eq!(sequences[0].id, "seq-1");
        assert_eq!(sequences[1].id, "seq-2");
        assert_eq!(sequences[1].created_at, 0);
        assert_eq!(sequences[1].modified_at, 0);

        // Dropped entries stay dropped on re-serialize/re-parse.
        let json = serde_json::to_string(&parsed).expect("serialize project");
        let reparsed: Project =
            serde_json::from_str(&json).expect("re-parse serialized project");
        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn project_sequence_helpers_and_active_fallback() {
        let mut project = test_project();
        // Main timeline (the fallback) has one track; the stored
        // sequences below have empty timelines.
        assert_eq!(project.timeline.tracks.len(), 1);

        // No sequences at all: every lookup misses, active timeline
        // is the main timeline (pointer-identical).
        assert_eq!(project.get_sequence("seq_main"), None);
        assert_eq!(project.active_sequence(), None);
        assert!(project.list_sequences().is_empty());
        assert!(std::ptr::eq(project.active_timeline(), &project.timeline));

        project.sequences = Some(vec![
            test_sequence("seq_main", "Sequence 1"),
            test_sequence("seq-2", "Nested"),
        ]);

        // Absent active id: no active sequence, main timeline wins.
        assert_eq!(project.active_sequence(), None);
        assert!(std::ptr::eq(project.active_timeline(), &project.timeline));

        // Unknown active id: same fallback.
        project.active_sequence_id = Some("missing".to_string());
        assert_eq!(project.active_sequence(), None);
        assert_eq!(project.get_sequence("missing"), None);
        assert!(std::ptr::eq(project.active_timeline(), &project.timeline));

        // Known active id: stored entry resolves, list keeps order,
        // and a nest clip resolves its sequence.
        project.active_sequence_id = Some("seq-2".to_string());
        assert_eq!(project.active_sequence().map(|s| s.id.as_str()), Some("seq-2"));
        assert_eq!(project.get_sequence("seq-2").map(|s| s.name.as_str()), Some("Nested"));
        assert_eq!(project.list_sequences().len(), 2);
        assert_eq!(project.list_sequences()[0].id, "seq_main");
        let mut nest = test_clip(0.0, 2.0);
        nest.media_id = format!("{}seq-2", COMPOUND_MEDIA_ID_PREFIX);
        assert_eq!(
            project.sequence_for_nest_clip(&nest).map(|s| s.id.as_str()),
            Some("seq-2")
        );
        assert_eq!(project.sequence_for_nest_clip(&test_clip(0.0, 2.0)), None);
        nest.media_id = format!("{}missing", COMPOUND_MEDIA_ID_PREFIX);
        assert_eq!(project.sequence_for_nest_clip(&nest), None);

        // Active id naming a stored sequence whose stored timeline
        // is stale/empty: `active_sequence` returns the stored
        // entry, but `active_timeline` still returns the live main
        // timeline (web mirror invariant, `sequences.ts:6-13`) —
        // never the stale stored copy.
        project.active_sequence_id = Some("seq_main".to_string());
        let active = project.active_sequence().expect("stored active entry");
        assert_eq!(active.id, "seq_main");
        assert!(active.timeline.tracks.is_empty());
        assert!(std::ptr::eq(project.active_timeline(), &project.timeline));
        assert_eq!(project.active_timeline().tracks.len(), 1);
    }

    #[test]
    fn lift_legacy_compound_clips_lifts_web_shape_and_leaves_active_and_carrier_untouched() {
        // Web step 2 (`sequences.ts:187-197`) + its test
        // (`sequences.test.ts:80-98`): the legacy compound keeps
        // its id, so the existing nest clip resolves unchanged.
        let mut project = test_project();
        project.sequences = Some(vec![test_sequence("seq_main", "Sequence 1")]);
        project.active_sequence_id = Some("seq_main".to_string());
        project.open_sequence_ids = Some(vec!["seq_main".to_string()]);
        project.compound_clips = Some(vec![legacy_compound_value("compound_legacy", "Legacy")]);
        let timeline_before = project.timeline.clone();
        let compounds_before = project.compound_clips.clone();

        assert_eq!(lift_legacy_compound_clips(&mut project, 9999), 1);

        let lifted = project
            .get_sequence("compound_legacy")
            .expect("lifted sequence present");
        assert_eq!(lifted.name, "Legacy");
        assert_eq!(lifted.color.as_deref(), Some("#8b5cf6"));
        // Entry timestamps win over `now_ms` (web `:194`).
        assert_eq!((lifted.created_at, lifted.modified_at), (111, 222));
        // Settings are the project's, not the compound's (web `:192`).
        assert_eq!(lifted.settings, project.settings);
        // Tracks parse typed; duration is the max clip end (1 + 2).
        assert_eq!(lifted.timeline.tracks.len(), 1);
        assert_eq!(lifted.timeline.tracks[0].id, "t-inner");
        assert_eq!(lifted.timeline.tracks[0].track_type, TrackType::Video);
        assert_eq!(lifted.timeline.tracks[0].clips.len(), 1);
        assert_eq!(lifted.timeline.tracks[0].clips[0].media_id, "media-1");
        assert_eq!(lifted.timeline.tracks[0].clips[0].start_time, 1.0);
        assert_eq!(lifted.timeline.tracks[0].clips[0].duration, 2.0);
        assert_eq!(lifted.timeline.duration, 3.0);
        assert!(lifted.timeline.subtitles.is_empty());
        assert!(lifted.timeline.markers.is_empty());
        // No instance remap needed: a nest clip naming the kept id
        // resolves against the lifted sequence immediately.
        let mut nest = test_clip(0.0, 2.0);
        nest.media_id = format!("{}compound_legacy", COMPOUND_MEDIA_ID_PREFIX);
        assert_eq!(
            project.sequence_for_nest_clip(&nest).map(|s| s.id.as_str()),
            Some("compound_legacy")
        );

        // Active/open ids, the live mirror and the opaque carrier
        // are all untouched; the original entry stays verbatim
        // (web keeps it pending the step-4 projection).
        assert_eq!(project.active_sequence_id.as_deref(), Some("seq_main"));
        assert_eq!(
            project.open_sequence_ids.as_deref(),
            Some(["seq_main".to_string()].as_slice())
        );
        assert_eq!(project.timeline, timeline_before);
        assert_eq!(project.compound_clips, compounds_before);
        assert_eq!(
            project
                .list_sequences()
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["seq_main", "compound_legacy"]
        );

        // Idempotent: the lifted id now dedupes against itself.
        assert_eq!(lift_legacy_compound_clips(&mut project, 10000), 0);
        assert_eq!(project.list_sequences().len(), 2);
    }

    #[test]
    fn lift_legacy_compound_clips_skips_malformed_and_dedupes_by_id() {
        let mut project = test_project();
        project.sequences = Some(vec![
            test_sequence("seq_main", "Sequence 1"),
            test_sequence("compound_legacy", "Existing"),
        ]);
        project.compound_clips = Some(vec![
            // Already a stored sequence: dedupe, never overwritten.
            legacy_compound_value("compound_legacy", "Legacy"),
            // The one well-formed lift in this batch.
            legacy_compound_value("compound_a", "A"),
            // Duplicate within the same pass: first lift wins.
            legacy_compound_value("compound_a", "A again"),
            serde_json::json!({"id": "no-content", "name": "No content"}),
            serde_json::json!({"name": "No id", "content": {"tracks": []}}),
            serde_json::json!({"id": "bad-track", "name": "Bad track",
                               "content": {"tracks": [{"id": 7, "type": "video", "name": "X"}]}}),
            serde_json::json!({"id": "tracks-not-array", "name": "Bad tracks",
                               "content": {"tracks": "no"}}),
            serde_json::json!("plain"),
            serde_json::json!({"id": "no-name", "content": {"tracks": []}}),
            // Empty-but-parseable tracks still lift; missing
            // timestamps/color fall back (now_ms / None).
            serde_json::json!({"id": "compound_empty", "name": "Empty",
                               "content": {"tracks": []}}),
        ]);
        let compounds_len = project.compound_clips.as_ref().expect("carrier").len();

        assert_eq!(lift_legacy_compound_clips(&mut project, 5555), 2);
        assert_eq!(
            project
                .list_sequences()
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["seq_main", "compound_legacy", "compound_a", "compound_empty"]
        );
        // Dedupe kept the pre-existing entry, not the compound's name.
        assert_eq!(
            project.get_sequence("compound_legacy").map(|s| s.name.as_str()),
            Some("Existing")
        );
        let empty = project
            .get_sequence("compound_empty")
            .expect("empty-tracks compound lifts");
        assert_eq!((empty.created_at, empty.modified_at), (5555, 5555));
        assert_eq!(empty.color, None);
        assert_eq!(empty.timeline.duration, 0.0);
        // Malformed entries stay in the carrier, count unchanged.
        assert_eq!(
            project.compound_clips.as_ref().expect("carrier").len(),
            compounds_len
        );

        // Absent `sequences`: the lift creates the vec; active id
        // stays absent (step-3 repair is not this helper's job).
        let mut fresh = test_project();
        fresh.compound_clips = Some(vec![legacy_compound_value("compound_legacy", "Legacy")]);
        assert_eq!(lift_legacy_compound_clips(&mut fresh, 7777), 1);
        assert_eq!(fresh.list_sequences().len(), 1);
        assert_eq!(fresh.active_sequence_id, None);

        // Malformed-only carrier: nothing lifts, `sequences` stays
        // absent (no empty key is invented).
        let mut bad_only = test_project();
        bad_only.compound_clips = Some(vec![serde_json::json!({"id": "x"})]);
        assert_eq!(lift_legacy_compound_clips(&mut bad_only, 7777), 0);
        assert_eq!(bad_only.sequences, None);
    }

    #[test]
    fn clip_nested_sequence_id_precedence() {
        // Ordinary clip: not a nest.
        let mut clip = test_clip(0.0, 2.0);
        assert_eq!(clip.nested_sequence_id(), None);
        assert!(!clip.is_nested_sequence_clip());

        // `compound:<id>` media id (web `buildNestClip`).
        clip.media_id = format!("{}seq-2", COMPOUND_MEDIA_ID_PREFIX);
        assert_eq!(clip.nested_sequence_id(), Some("seq-2"));
        assert!(clip.is_nested_sequence_clip());

        // String `metadata.compoundClipId` wins over the media id
        // (`timeline-items.ts:111-115`; proxy case in
        // `timeline-items.test.ts:241-242`).
        clip.metadata = Some(serde_json::json!({
            "compoundClipId": "seq-9",
            "compoundClipName": "Nested",
            "compoundClipColor": "#8b5cf6"
        }));
        assert_eq!(clip.nested_sequence_id(), Some("seq-9"));

        // Metadata alone (plain media id) still counts (web branch 1
        // does not consult `mediaId`).
        clip.media_id = "media-test".to_string();
        assert_eq!(clip.nested_sequence_id(), Some("seq-9"));

        // Non-string `compoundClipId` falls through to the media id,
        // as web's `typeof` check does.
        clip.media_id = format!("{}seq-2", COMPOUND_MEDIA_ID_PREFIX);
        clip.metadata = Some(serde_json::json!({"compoundClipId": 42}));
        assert_eq!(clip.nested_sequence_id(), Some("seq-2"));

        // Non-object metadata likewise falls through.
        clip.metadata = Some(serde_json::json!("plain"));
        assert_eq!(clip.nested_sequence_id(), Some("seq-2"));

        // Empty resolved ids read as absent (documented divergence
        // from web's `""`; web callers treat `""` as absent too).
        clip.media_id = COMPOUND_MEDIA_ID_PREFIX.to_string();
        clip.metadata = None;
        assert_eq!(clip.nested_sequence_id(), None);
        assert!(!clip.is_nested_sequence_clip());
        clip.metadata = Some(serde_json::json!({"compoundClipId": ""}));
        assert_eq!(clip.nested_sequence_id(), None);
        clip.media_id = format!("{}seq-2", COMPOUND_MEDIA_ID_PREFIX);
        assert_eq!(clip.nested_sequence_id(), Some("seq-2"));
    }

    // T2688 linked-composition carrier tests. Web shape:
    // `LinkedComposition` (`linked-comps/types.ts:16-25`), stored
    // project-level (`types/project.ts:171`); its `template` is a
    // full `GraphicTemplate` (`graphic-templates/types.ts:210-225`)
    // kept verbatim `Value` here (STOP-report in the struct docs).
    fn project_json_with_linked_compositions(linked: Value) -> Value {
        let mut document = serde_json::to_value(test_project()).expect("serialize base");
        document
            .as_object_mut()
            .expect("project object")
            .insert("linkedCompositions".to_string(), linked);
        document
    }

    fn project_with_linked_compositions(linked: Value) -> Project {
        serde_json::from_value(project_json_with_linked_compositions(linked))
            .expect("project with linkedCompositions must parse")
    }

    /// Web-fixture linked compositions: a full master whose
    /// `template` is a complete web `GraphicTemplate` (shape + text
    /// layers, exposed parameters), plus a second master carrying an
    /// unknown key and a minimal template object (kept verbatim —
    /// the payload is not validated at this layer, T2688 STOP).
    fn web_fixture_linked_compositions() -> Value {
        serde_json::json!([
            {
                "id": "lcomp_1",
                "name": "Lower third",
                "template": {
                    "schemaVersion": 1,
                    "id": "linked-template_1",
                    "name": "Lower third",
                    "category": "lower-third",
                    "description": "Brand lower third",
                    "tags": ["brand", "title"],
                    "duration": 4,
                    "layers": [
                        {
                            "id": "bar", "name": "bar", "kind": "shape",
                            "visible": true, "x": 960, "y": 700,
                            "width": 600, "height": 20, "rotation": 0,
                            "opacity": 1,
                            "shape": {
                                "shapeType": "rectangle",
                                "style": { "fill": { "type": "solid", "color": "#14b8a6", "opacity": 1 } }
                            }
                        },
                        {
                            "id": "title", "name": "title", "kind": "text",
                            "visible": true, "x": 800, "y": 540,
                            "width": 400, "height": 100, "rotation": 0,
                            "opacity": 1,
                            "text": {
                                "text": "Hello",
                                "style": { "fontFamily": "Inter", "fontSize": 80, "fontWeight": 700, "color": "#ffffff", "textAlign": "center" }
                            }
                        }
                    ],
                    "parameters": [
                        {
                            "id": "headline", "label": "Headline", "type": "text",
                            "defaultValue": "Hello",
                            "targets": [{ "layerId": "title", "property": "text" }]
                        },
                        {
                            "id": "barOpacity", "label": "Bar opacity", "type": "slider",
                            "defaultValue": 1, "min": 0, "max": 1, "step": 0.01,
                            "targets": [{ "layerId": "bar", "property": "opacity" }]
                        }
                    ],
                    "futureTemplateField": { "x": 1 }
                },
                "createdAt": 1700000000000,
                "modifiedAt": 1700000001000,
                "revision": 3
            },
            {
                "id": "lcomp_2",
                "name": "End card",
                "template": {"id": "tpl-2"},
                "createdAt": 1700000002000,
                "modifiedAt": 1700000002000,
                "revision": 1,
                "futureLinkedField": true
            }
        ])
    }

    #[test]
    fn project_linked_compositions_web_fixture_round_trips_typed() {
        let project = project_with_linked_compositions(web_fixture_linked_compositions());

        let linked = project.linked_compositions.as_ref().expect("linkedCompositions");
        assert_eq!(linked.len(), 2);
        let first = &linked[0];
        assert_eq!(first.id, "lcomp_1");
        assert_eq!(first.name, "Lower third");
        assert_eq!(first.created_at, 1700000000000);
        assert_eq!(first.modified_at, 1700000001000);
        assert_eq!(first.revision, 3);
        assert!(first.extra.is_empty());
        // The GraphicTemplate payload travels verbatim `Value`
        // (T2688 STOP): every web key survives untouched.
        assert_eq!(first.template["schemaVersion"], serde_json::json!(1));
        assert_eq!(first.template["id"], serde_json::json!("linked-template_1"));
        assert_eq!(first.template["category"], serde_json::json!("lower-third"));
        assert_eq!(first.template["duration"], serde_json::json!(4));
        assert_eq!(first.template["layers"].as_array().expect("layers").len(), 2);
        assert_eq!(first.template["layers"][0]["kind"], serde_json::json!("shape"));
        assert_eq!(
            first.template["layers"][0]["shape"]["style"]["fill"]["color"],
            serde_json::json!("#14b8a6")
        );
        assert_eq!(first.template["layers"][1]["text"]["text"], serde_json::json!("Hello"));
        assert_eq!(
            first.template["layers"][1]["text"]["style"]["fontWeight"],
            serde_json::json!(700)
        );
        assert_eq!(first.template["parameters"].as_array().expect("parameters").len(), 2);
        assert_eq!(
            first.template["parameters"][0]["defaultValue"],
            serde_json::json!("Hello")
        );
        assert_eq!(
            first.template["parameters"][1]["targets"][0]["property"],
            serde_json::json!("opacity")
        );
        assert_eq!(first.template["futureTemplateField"], serde_json::json!({"x": 1}));

        let second = &linked[1];
        assert_eq!(second.id, "lcomp_2");
        assert_eq!(second.revision, 1);
        assert_eq!(second.template, serde_json::json!({"id": "tpl-2"}));
        assert_eq!(
            second.extra.get("futureLinkedField"),
            Some(&serde_json::json!(true))
        );

        // Helpers: method and free-function spellings agree (web
        // `getLinkedComposition`/`listLinkedCompositions`).
        assert_eq!(
            project.get_linked_composition("lcomp_1").map(|c| c.name.as_str()),
            Some("Lower third")
        );
        assert_eq!(
            get_linked_composition(&project, "lcomp_2").map(|c| c.id.as_str()),
            Some("lcomp_2")
        );
        assert_eq!(project.get_linked_composition("missing"), None);
        assert_eq!(get_linked_composition(&project, "missing"), None);
        assert_eq!(project.list_linked_compositions().len(), 2);
        assert_eq!(project.list_linked_compositions()[1].id, "lcomp_2");

        // Named field wins over the flattened `extra` (no duplicate
        // key on re-serialize), and the whole project round-trips.
        assert!(!project.extra.contains_key("linkedCompositions"));
        let json = serde_json::to_string(&project).expect("serialize project");
        assert_eq!(
            json.matches("\"linkedCompositions\"").count(),
            1,
            "linkedCompositions must serialize exactly once: {json}"
        );
        let value: Value = serde_json::from_str(&json).expect("re-parse as Value");
        assert_eq!(value["linkedCompositions"][0]["revision"], serde_json::json!(3));
        assert_eq!(value["linkedCompositions"][0]["createdAt"], serde_json::json!(1700000000000));
        assert_eq!(
            value["linkedCompositions"][1]["futureLinkedField"],
            serde_json::json!(true)
        );
        let reparsed: Project =
            serde_json::from_str(&json).expect("re-parse serialized project");
        assert_eq!(reparsed, project);
    }

    #[test]
    fn project_linked_compositions_absent_and_lenient_bad_shapes() {
        // Pre-linked-composition projects (`test_project()` has no
        // key): the field reads absent (`None`, as under the former
        // `Vec<Value>` carrier) and re-serialize omits the key, so
        // existing fixture bytes are unchanged.
        let project = test_project();
        assert_eq!(project.linked_compositions, None);
        assert!(project.list_linked_compositions().is_empty());
        assert_eq!(project.get_linked_composition("lcomp_1"), None);
        assert_eq!(get_linked_composition(&project, "lcomp_1"), None);
        let value = serde_json::to_value(&project).expect("serialize project");
        assert!(
            value
                .as_object()
                .expect("project object")
                .get("linkedCompositions")
                .is_none(),
            "absent linkedCompositions must be omitted: {value}"
        );

        // Lenient load (T2688), mirroring the sequences posture:
        // null / non-array / empty / malformed-only all read as no
        // compositions, never fail the load, never land in `extra`,
        // and never re-invent the key (a present-but-empty array
        // collapses to absent on save — the one byte change from the
        // former carrier, documented on the field).
        for bad in [
            serde_json::json!(null),
            serde_json::json!("x"),
            serde_json::json!(42),
            serde_json::json!({}),
            serde_json::json!([]),
            serde_json::json!([{ "bogus": true }]),
        ] {
            let parsed = project_with_linked_compositions(bad.clone());
            assert!(
                parsed.list_linked_compositions().is_empty(),
                "bad value {bad} must read empty"
            );
            assert!(!parsed.extra.contains_key("linkedCompositions"), "bad value {bad}");
            let out = serde_json::to_value(&parsed).expect("serialize parsed");
            assert!(
                out.as_object()
                    .expect("project object")
                    .get("linkedCompositions")
                    .is_none(),
                "bad value {bad} must not re-invent the key: {out}"
            );
        }

        // Mixed array: entries failing `LinkedComposition`
        // validation drop per-entry (non-object, missing/wrong-typed
        // `id`/`name`/`template`, missing/wrong-typed timestamps or
        // `revision`); the two well-formed entries keep their place
        // and order.
        let good = |id: &str| {
            serde_json::json!({
                "id": id, "name": "Lower third",
                "template": {"id": "tpl-1"},
                "createdAt": 10, "modifiedAt": 20, "revision": 2
            })
        };
        let parsed = project_with_linked_compositions(serde_json::json!([
            good("lcomp-1"),
            42,
            serde_json::json!({"name": "No id", "template": {},
                                "createdAt": 1, "modifiedAt": 1, "revision": 1}),
            serde_json::json!({"id": 7, "name": "Bad id", "template": {},
                                "createdAt": 1, "modifiedAt": 1, "revision": 1}),
            serde_json::json!({"id": "lcomp-no-name", "template": {},
                                "createdAt": 1, "modifiedAt": 1, "revision": 1}),
            serde_json::json!({"id": "lcomp-no-template", "name": "No template",
                                "createdAt": 1, "modifiedAt": 1, "revision": 1}),
            serde_json::json!({"id": "lcomp-no-revision", "name": "No revision",
                                "template": {},
                                "createdAt": 1, "modifiedAt": 1}),
            serde_json::json!({"id": "lcomp-bad-revision", "name": "Bad revision",
                                "template": {},
                                "createdAt": 1, "modifiedAt": 1, "revision": "3"}),
            serde_json::json!({"id": "lcomp-bad-created", "name": "Bad createdAt",
                                "template": {},
                                "createdAt": "now", "modifiedAt": 1, "revision": 1}),
            good("lcomp-2"),
        ]));
        let kept = parsed.linked_compositions.as_ref().expect("kept entries present");
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].id, "lcomp-1");
        assert_eq!(kept[0].revision, 2);
        assert_eq!(kept[1].id, "lcomp-2");
        assert_eq!(
            parsed.get_linked_composition("lcomp-2").map(|c| c.id.as_str()),
            Some("lcomp-2")
        );
        assert_eq!(parsed.get_linked_composition("lcomp-no-template"), None);

        // Dropped entries stay dropped on re-serialize/re-parse.
        let json = serde_json::to_string(&parsed).expect("serialize project");
        let reparsed: Project =
            serde_json::from_str(&json).expect("re-parse serialized project");
        assert_eq!(reparsed, parsed);
    }

    // T2599 STOP A mask carrier tests. Web shape: `Mask`
    // (`mask-engine.ts:83-125`) + `BezierPath`/`BezierPoint`
    // (`mask-engine.ts:1-14`) + `MaskKeyframe`
    // (`mask-engine.ts:45-50`), stored project-level
    // (`types/project.ts:131` `masks?: Mask[]`, read per clip by
    // `MaskSection.tsx:98`). Defaults mirror the inspector reader
    // (`inspector::mask_entry_from_value`).
    fn project_json_with_masks(masks: Value) -> Value {
        let mut document = serde_json::to_value(test_project()).expect("serialize base");
        document
            .as_object_mut()
            .expect("project object")
            .insert("masks".to_string(), masks);
        document
    }

    fn project_with_masks(masks: Value) -> Project {
        serde_json::from_value(project_json_with_masks(masks))
            .expect("project with masks must parse")
    }

    /// Web-fixture masks: a full shape mask for `clip-1` (handles,
    /// keyframe paths/easing, unknown keys at every level), a
    /// track-matte mask for `clip-1`, and one mask for `clip-2`.
    fn web_fixture_masks() -> Value {
        serde_json::json!([
            {
                "id": "mask-1",
                "clipId": "clip-1",
                "type": "shape",
                "path": {
                    "closed": true,
                    "futurePathField": "p1",
                    "points": [
                        { "x": 0.25, "y": 0.25, "futurePointField": 1 },
                        {
                            "x": 0.75, "y": 0.25,
                            "handleIn": { "x": 0.5, "y": 0.125, "futureHandleField": true },
                            "handleOut": { "x": 0.625, "y": 0.375 }
                        },
                        { "x": 0.75, "y": 0.75 }
                    ]
                },
                "feathering": 12,
                "inverted": true,
                "expansion": -5,
                "opacity": 0.75,
                "combine": "subtract",
                "appliesTo": "effects",
                "futureMaskField": { "x": 1 },
                "keyframes": [
                    {
                        "id": "k2", "time": 2.5, "easing": "ease-in-out",
                        "futureKeyframeField": 2,
                        "path": { "closed": false, "points": [{ "x": 0.5, "y": 0.5 }] }
                    },
                    {
                        "id": "k1", "time": 0.5, "easing": "linear",
                        "path": { "closed": true, "points": [] }
                    }
                ]
            },
            {
                "id": "mask-2",
                "clipId": "clip-1",
                "type": "track-matte",
                "sourceClipId": "clip-9",
                "matteSource": "alpha",
                "space": "source",
                "path": { "points": [], "closed": true },
                "feathering": 0,
                "inverted": false,
                "expansion": 0,
                "opacity": 1,
                "keyframes": []
            },
            {
                "id": "mask-other",
                "clipId": "clip-2",
                "type": "drawn",
                "path": { "points": [{ "x": 0.5, "y": 0.5 }], "closed": true },
                "feathering": 3,
                "inverted": false,
                "expansion": 0,
                "opacity": 1,
                "keyframes": []
            }
        ])
    }

    #[test]
    fn project_masks_web_fixture_round_trips_typed() {
        let project = project_with_masks(web_fixture_masks());

        assert_eq!(project.masks.len(), 3);
        let first = &project.masks[0];
        assert_eq!(first.id, "mask-1");
        assert_eq!(first.clip_id, "clip-1");
        assert_eq!(first.mask_type, "shape");
        assert!(first.path.closed);
        assert_eq!(
            first.path.extra.get("futurePathField"),
            Some(&serde_json::json!("p1"))
        );
        assert_eq!(first.path.points.len(), 3);
        assert_eq!(
            first.path.points[0].extra.get("futurePointField"),
            Some(&serde_json::json!(1))
        );
        let smooth = &first.path.points[1];
        assert_eq!((smooth.x, smooth.y), (0.75, 0.25));
        let handle_in = smooth.handle_in.as_ref().expect("handleIn present");
        assert_eq!((handle_in.x, handle_in.y), (0.5, 0.125));
        assert_eq!(
            handle_in.extra.get("futureHandleField"),
            Some(&serde_json::json!(true))
        );
        let handle_out = smooth.handle_out.as_ref().expect("handleOut present");
        assert_eq!((handle_out.x, handle_out.y), (0.625, 0.375));
        assert!(smooth.handle_in.is_some() && smooth.handle_out.is_some());
        assert!(first.path.points[0].handle_in.is_none());
        assert!(first.path.points[0].handle_out.is_none());
        assert_eq!(first.feathering, 12.0);
        assert!(first.inverted);
        assert_eq!(first.expansion, -5.0);
        assert_eq!(first.opacity, 0.75);
        assert_eq!(first.combine.as_deref(), Some("subtract"));
        assert_eq!(first.applies_to.as_deref(), Some("effects"));
        assert_eq!(first.source_clip_id, None);
        assert_eq!(first.matte_source, None);
        assert_eq!(first.space, None);
        assert_eq!(
            first.extra.get("futureMaskField"),
            Some(&serde_json::json!({"x": 1}))
        );
        // Keyframe paths/easing travel verbatim (the inspector
        // snapshot carries times only; the carrier keeps all).
        assert_eq!(first.keyframes.len(), 2);
        let kf = &first.keyframes[0];
        assert_eq!(kf.id, "k2");
        assert_eq!(kf.time, 2.5);
        assert_eq!(kf.easing, "ease-in-out");
        assert!(!kf.path.closed);
        assert_eq!(kf.path.points.len(), 1);
        assert_eq!((kf.path.points[0].x, kf.path.points[0].y), (0.5, 0.5));
        assert_eq!(
            kf.extra.get("futureKeyframeField"),
            Some(&serde_json::json!(2))
        );
        assert_eq!(first.keyframes[1].easing, "linear");

        let matte = &project.masks[1];
        assert_eq!(matte.mask_type, "track-matte");
        assert_eq!(matte.source_clip_id.as_deref(), Some("clip-9"));
        assert_eq!(matte.matte_source.as_deref(), Some("alpha"));
        assert_eq!(matte.space.as_deref(), Some("source"));
        assert_eq!(matte.combine, None);

        // Named field wins over the flattened `extra` (no
        // duplicate key on re-serialize).
        assert!(!project.extra.contains_key("masks"));
        let json = serde_json::to_string(&project).expect("serialize project");
        assert_eq!(
            json.matches("\"masks\"").count(),
            1,
            "masks must serialize exactly once: {json}"
        );
        let value: Value = serde_json::from_str(&json).expect("re-parse as Value");
        let masks = value["masks"].as_array().expect("masks array");
        assert_eq!(masks.len(), 3);
        assert_eq!(masks[0]["type"], serde_json::json!("shape"));
        assert_eq!(masks[0]["clipId"], serde_json::json!("clip-1"));
        assert_eq!(masks[0]["feathering"].as_f64(), Some(12.0));
        assert_eq!(masks[0]["expansion"].as_f64(), Some(-5.0));
        assert_eq!(masks[0]["opacity"].as_f64(), Some(0.75));
        assert_eq!(masks[0]["inverted"], serde_json::json!(true));
        assert_eq!(masks[0]["combine"], serde_json::json!("subtract"));
        assert_eq!(masks[0]["appliesTo"], serde_json::json!("effects"));
        assert_eq!(masks[0]["path"]["points"][1]["handleIn"]["x"].as_f64(), Some(0.5));
        assert_eq!(masks[0]["path"]["points"][1]["handleIn"]["y"].as_f64(), Some(0.125));
        assert_eq!(
            masks[0]["path"]["points"][1]["handleIn"]["futureHandleField"],
            serde_json::json!(true)
        );
        assert_eq!(masks[0]["path"]["points"][1]["handleOut"]["y"].as_f64(), Some(0.375));
        assert_eq!(masks[0]["keyframes"][0]["easing"], serde_json::json!("ease-in-out"));
        assert_eq!(masks[0]["keyframes"][0]["path"]["closed"], serde_json::json!(false));
        assert_eq!(masks[0]["keyframes"][0]["path"]["points"][0]["x"].as_f64(), Some(0.5));
        assert_eq!(masks[0]["futureMaskField"]["x"], serde_json::json!(1));
        assert_eq!(masks[0]["path"]["futurePathField"], serde_json::json!("p1"));
        assert_eq!(masks[1]["matteSource"], serde_json::json!("alpha"));
        assert_eq!(masks[1]["sourceClipId"], serde_json::json!("clip-9"));
        assert_eq!(masks[1]["space"], serde_json::json!("source"));
        let reparsed: Project =
            serde_json::from_str(&json).expect("re-parse serialized project");
        assert_eq!(reparsed, project);
    }

    #[test]
    fn project_without_masks_stays_empty_and_omitted() {
        // Old JSON (no `masks` key, as in `test_project()`): typed
        // field is empty and re-serialize omits the key, so
        // existing fixture bytes are unchanged.
        let project = test_project();
        assert!(project.masks.is_empty());
        let value = serde_json::to_value(&project).expect("serialize project");
        assert!(
            value.as_object().expect("project object").get("masks").is_none(),
            "empty masks must be omitted: {value}"
        );

        // Lenient load (T2599): null / non-array / empty /
        // malformed-only values all read as empty, never fail the
        // load, never land in `extra`, and never re-invent the key.
        for bad in [
            serde_json::json!(null),
            serde_json::json!("x"),
            serde_json::json!(42),
            serde_json::json!({}),
            serde_json::json!([]),
            serde_json::json!([{ "bogus": true }]),
        ] {
            let parsed = project_with_masks(bad.clone());
            assert!(parsed.masks.is_empty(), "bad value {bad} must read empty");
            assert!(!parsed.extra.contains_key("masks"), "bad value {bad}");
            let out = serde_json::to_value(&parsed).expect("serialize parsed");
            assert!(
                out.as_object().expect("project object").get("masks").is_none(),
                "bad value {bad} must not re-invent the key: {out}"
            );
        }
    }

    #[test]
    fn project_masks_lenient_bad_entries_drop_per_level() {
        // Top level: entries failing `ProjectMask` validation drop
        // per-entry (missing/wrong-typed `id`/`clipId`/`type`, a
        // wrong-typed known scalar) instead of failing the load.
        // Nested level mirrors the inspector: a malformed point,
        // handle or keyframe drops at its own level only.
        let project = project_with_masks(serde_json::json!([
            42,
            "junk",
            { "bogus": true },
            { "clipId": "clip-1", "type": "shape" },
            { "id": "no-clip", "type": "shape" },
            { "id": "no-type", "clipId": "clip-1" },
            { "id": 7, "clipId": "clip-1", "type": "shape" },
            { "id": "bad-feather", "clipId": "clip-1", "type": "shape",
              "feathering": "hot" },
            {
                "id": "keep-salvage", "clipId": "clip-1", "type": "drawn",
                "path": {
                    "closed": true,
                    "points": [
                        { "x": 0.25, "y": 0.25 },
                        { "x": "bad", "y": 0.5 },
                        { "x": 0.75, "y": 0.5, "handleIn": { "x": "bad" } }
                    ]
                },
                "keyframes": [
                    { "id": "k1", "time": 0.5, "easing": "linear",
                      "path": { "points": [], "closed": true } },
                    { "id": "bad-time", "time": "soon", "easing": "linear",
                      "path": { "points": [], "closed": true } },
                    42,
                    { "id": "k2", "time": 1.25, "easing": "ease-out",
                      "path": { "points": [{ "x": 0.5, "y": 0.5 }], "closed": true } }
                ]
            },
            { "id": "keep-minimal", "clipId": "clip-2", "type": "shape" }
        ]));

        let ids: Vec<&str> = project.masks.iter().map(|mask| mask.id.as_str()).collect();
        assert_eq!(ids, ["keep-salvage", "keep-minimal"]);
        let salvage = &project.masks[0];
        // Malformed point dropped; malformed handle dropped with
        // its point kept as a corner (inspector salvage).
        assert_eq!(salvage.path.points.len(), 2);
        assert_eq!((salvage.path.points[1].x, salvage.path.points[1].y), (0.75, 0.5));
        assert_eq!(salvage.path.points[1].handle_in, None);
        // Malformed keyframes dropped; good ones kept in order.
        let kf_ids: Vec<&str> = salvage
            .keyframes
            .iter()
            .map(|keyframe| keyframe.id.as_str())
            .collect();
        assert_eq!(kf_ids, ["k1", "k2"]);

        // Dropped entries/points/keyframes stay dropped on
        // re-serialize/re-parse.
        let json = serde_json::to_string(&project).expect("serialize project");
        let reparsed: Project =
            serde_json::from_str(&json).expect("re-parse serialized project");
        assert_eq!(reparsed, project);
    }

    #[test]
    fn project_masks_partial_defaults_mirror_inspector() {
        // Minimal mask (`id`/`clipId`/`type` only): absent fields
        // fill the inspector/web fresh-mask defaults
        // (`mask_entry_from_value` + `clip-masks.ts:25-26`).
        let project = project_with_masks(serde_json::json!([
            { "id": "m-min", "clipId": "clip-1", "type": "drawn" }
        ]));
        let mask = &project.masks[0];
        assert_eq!(mask.path, BezierPath::default());
        assert!(mask.path.points.is_empty());
        assert!(mask.path.closed);
        assert_eq!(mask.feathering, 0.0);
        assert!(!mask.inverted);
        assert_eq!(mask.expansion, 0.0);
        assert_eq!(mask.opacity, 1.0);
        assert!(mask.keyframes.is_empty());
        // Optional web fields stay absent (inspector semantic
        // defaults are seed-time, not storage-time).
        assert_eq!(mask.source_clip_id, None);
        assert_eq!(mask.matte_source, None);
        assert_eq!(mask.combine, None);
        assert_eq!(mask.applies_to, None);
        assert_eq!(mask.space, None);

        let value = serde_json::to_value(&project).expect("serialize project");
        let stored = &value["masks"][0];
        let stored = stored.as_object().expect("mask object");
        assert_eq!(stored["feathering"].as_f64(), Some(0.0));
        assert_eq!(stored["expansion"].as_f64(), Some(0.0));
        assert_eq!(stored["opacity"].as_f64(), Some(1.0));
        assert_eq!(stored["inverted"], serde_json::json!(false));
        assert_eq!(stored["path"]["closed"], serde_json::json!(true));
        assert_eq!(stored["path"]["points"], serde_json::json!([]));
        assert_eq!(stored["keyframes"], serde_json::json!([]));
        for key in ["sourceClipId", "matteSource", "combine", "appliesTo", "space"] {
            assert!(!stored.contains_key(key), "absent {key} must stay absent: {stored:?}");
        }

        // Present-but-partial path/keyframe: missing `closed`
        // fills `true`; a keyframe without `path` fills the
        // default empty closed path.
        let project = project_with_masks(serde_json::json!([{
            "id": "m-partial", "clipId": "clip-1", "type": "shape",
            "path": { "points": [{ "x": 0.5, "y": 0.25 }] },
            "keyframes": [{ "id": "k1", "time": 0.5, "easing": "linear" }]
        }]));
        let mask = &project.masks[0];
        assert!(mask.path.closed);
        assert_eq!(mask.path.points.len(), 1);
        assert_eq!(mask.keyframes[0].path, BezierPath::default());

        // Direct `BezierPath` parse: `{}` reads empty + closed.
        let path: BezierPath =
            serde_json::from_str("{}").expect("empty path object must parse");
        assert_eq!(path, BezierPath::default());
    }

    #[test]
    fn masks_for_clip_filters_exact_clip_id() {
        let project = project_with_masks(web_fixture_masks());

        // Method and free helper agree; matching is exact.
        let for_clip_1: Vec<&str> = project
            .masks_for_clip("clip-1")
            .iter()
            .map(|mask| mask.id.as_str())
            .collect();
        assert_eq!(for_clip_1, ["mask-1", "mask-2"]);
        let via_free: Vec<&str> = masks_for_clip(&project, "clip-1")
            .iter()
            .map(|mask| mask.id.as_str())
            .collect();
        assert_eq!(via_free, for_clip_1);
        let for_clip_2: Vec<&str> = project
            .masks_for_clip("clip-2")
            .iter()
            .map(|mask| mask.id.as_str())
            .collect();
        assert_eq!(for_clip_2, ["mask-other"]);
        // No prefix/substring semantics, unknown/empty ids miss.
        assert!(project.masks_for_clip("clip").is_empty());
        assert!(project.masks_for_clip("clip-1 ").is_empty());
        assert!(project.masks_for_clip("missing").is_empty());
        assert!(masks_for_clip(&project, "").is_empty());
        // No masks at all: empty, never a panic.
        assert!(test_project().masks_for_clip("clip-1").is_empty());
        assert!(masks_for_clip(&test_project(), "clip-1").is_empty());
    }
}
