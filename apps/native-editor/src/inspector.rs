//! Native inspector panel prototype (T509).
//!
//! Shows the selected clip's properties and two-way binds them to a
//! [`ClipPropsView`] passed as `&mut`: edits mutate the struct in place and
//! emit no side effects (no events, persistence, or rendering changes).
//!
//! [`ClipPropsView`] is defined locally in this module as a standalone view
//! struct (the T500 model has since landed as [`crate::model`]). The
//! `from_model_clip*` / `apply_to_model_clip` adapters on [`ClipPropsView`]
//! bind the view to [`crate::model::Clip`] without replacing the standalone
//! struct or its widgets-facing API.
//!
//! Stabilization persistence bridge (T1421): the free functions
//! [`stabilization_from_model_value`] / [`stabilization_to_model_value`] /
//! [`stabilization_state_from_model_clip`] /
//! [`apply_stabilization_to_model_clip`] persist only the legacy
//! `{enabled, strength}` subset of the opaque `model::Clip::stabilization`
//! value, preserving all unknown keys (including web `warp`/`warpAnalysis`)
//! untouched.
//!
//! Read seeding (T2048) / write-back (T2057): `from_model_clip*` seeds
//! `view.stabilization` via [`stabilization_from_model`] (T2020), so the
//! legacy `{enabled, strength}` subset of the model value is reflected
//! in the inspector (absent/non-object -> `StabilizationState::default`),
//! and `apply_to_model_clip` writes the subset back via
//! [`stabilization_to_model`], merging over the clip's existing opaque
//! value so unknown keys (`cropMode`, `warp`/`warpAnalysis`, ...) are
//! preserved. Neither `changed_fields` list reports a single
//! `stabilization` entry; both report `stabilization_enabled` /
//! `stabilization_smoothness` when the corresponding field differs
//! (see [`changed_fields`]), so a stabilization-only edit dirties the
//! view ([`has_unsynced_changes`]) until it is applied.
//! [`stabilization_to_model`] / [`stabilization_from_model`] /
//! [`stabilize_value_from_view`] / [`stabilization_view_from_value`]
//! (T2020) are the [`ClipPropsView`]-level form of that bridge: they take
//! or return `view.stabilization` directly and delegate to the T1421
//! functions above. Both bridge directions are wired into the adapters:
//! `stabilization_from_model` into `from_model_clip*` seeding and
//! `stabilization_to_model(clip, &view)` into `apply_to_model_clip`.
//! [`ClipPropsView::new`] has no clip to read, so it
//! stays at the neutral default.
//!
//! Speed-ramp summary + canvas alignment (T1665, migration 3.5.10 /
//! 3.5.3 partial): [`speed_keyframes_from_model`] /
//! [`apply_speed_keyframes_to_model`] map a model clip's
//! `speed_keyframes` onto `crate::speed::SpeedKey`s (and back), and
//! [`render_speed_ramp_section`] /
//! [`render_speed_ramp_section_with_keys`] render a summary preset
//! row + curve preview over a `crate::speed::SpeedState` — ramp
//! *editing* stays in the speed panel; this section only previews a
//! ramp and applies base-speed presets. Mounted in
//! [`render_inspector`] after Timing for Video/Audio clips (T2285).
//! The base rate is model-backed (T2335, closing the T2285 seam):
//! the view carries a seeded `speed_rate`, preset clicks edit it,
//! and [`ClipPropsView::apply_to_model_clip`] writes
//! `clip.speed = Some(rate)` on a sanitized diff (see
//! [`clip_speed_rate_from_model`]), so an inspector preset persists
//! through the app's `has_unsynced_changes` gate exactly like a
//! pan/volume edit (T2233 pattern) — the app Speed window (T2244)
//! writes the same model field, and both sides canonical-compare
//! against the same seeded-rate derivation, so neither write-back
//! churns a representation-only difference. Ramp keys stay
//! preview-only: the section never edits them and
//! `apply_to_model_clip` preserves `clip.speed_keyframes`
//! untouched. [`align_position`] /
//! [`render_alignment_row`] plus [`AlignOp`] move a clip's canvas
//! position to the conventional `0.0` / `0.5` / `1.0` stops (distinct
//! from the text `align` string).
//!
//! Transition section (T2331, migration 3.6.4):
//! [`render_transition_snapshot_section`] mounts the lib inspector
//! section (`crate::transitions::render_transition_section`, T1835)
//! in [`render_inspector`] after Speed for Video/Audio clips. The
//! lib section edits a `TransitionsState` (a per-track cuts map),
//! not a per-clip view, so the wrapper seeds a transient state from
//! the view's [`ClipPropsView::transition`] /
//! [`ClipPropsView::transition_cut_index`] snapshot, renders, and
//! copies the selected cut back — the T2285 Speed pattern.
//! `model::Clip` has no transition fields (they live on
//! `model::Track::transitions`) and `from_model_clip_with_context`
//! receives no track context, so `from_model_clip*` cannot seed the
//! snapshot (both fields start `None`); callers holding the owning
//! track seed them (see the field docs).
//! [`ClipPropsView::apply_to_model_clip`] deliberately has no
//! transition write-back (it takes a `&mut model::Clip`, which has
//! nowhere to store a transition) and the snapshot is excluded
//! from both `changed_fields` lists — but the app host seeds the
//! pair in `reconcile_inspector` and persists duration edits at
//! apply time by upserting the cut after the selected clip on its
//! track (`crate::transitions::apply_transition_cuts_to_track` via
//! the Transitions window's state/write-back, T2303/T2465), so a
//! seeded section's edits save; an unseeded view's placeholder
//! draft does not. No preset row is rendered: the lib preset fns
//! (`crate::transitions::apply_preset_to_state`) operate on a
//! caller-supplied preset list (per-user config via
//! `crate::transitions::load_presets`), and there is no built-in
//! preset list to mirror `crate::speed::SPEED_PRESETS` — the
//! inspector invents none and does no file IO in render.
//!
//! Multicam section (T2505, migration 3.5.8): [`render_multicam_section`]
//! mounts in [`render_inspector`] after Transition whenever the view
//! carries a [`ClipPropsView::multicam`] snapshot (a clip tagged
//! `metadata.multicam = {sourceId, angleId}`), listing the source's
//! angles (name, media, sync offset) and its audio mode, with editable
//! name / offsets / audio-mode controls that mutate only the view
//! snapshot (angle rename, T2537: a `TextEdit` per row, trimmed on
//! commit, blank edits reverting to the previous name — see
//! [`sanitize_multicam_angle_name`]).
//! Seam verdict (read-first, T2505): angles, offsets, and audio mode
//! live on the project-level `model::Project::multicam_sources`
//! (`crate::multicam::MulticamSource`), while `from_model_clip*` reads
//! only a `model::Clip` and [`ClipPropsView::apply_to_model_clip`] takes
//! only `&mut model::Clip` — neither can seed or apply source-level
//! data, exactly the Transition precedent (T2331/T2465). So, following
//! that precedent: `from_model_clip*` seeds a tag-only *unresolved*
//! snapshot from the clip metadata (source id + active angle id, no
//! angles); the app host seeds the resolved snapshot with
//! [`multicam_props_from_clip_and_sources`] in `reconcile_inspector`
//! and applies edits after `apply_inspector_to_model_clip` — audio via
//! the app's `set_multicam_audio_mode_for_source` (T2499, which rebuilds
//! the derived audio), offsets via
//! `crate::multicam::set_multicam_angle_offsets` (which, like web
//! `source.ts:276`, refuses while clips still use the source), and
//! angle names by mutating the stored source angle for changed ids
//! over [`multicam_angle_names`] (trimmed, non-blank only; T2537 —
//! the app-side rename block is STOP-reported pending the
//! integrator, so renames are view-only until it lands). Until
//! that host wiring lands, the section honestly shows the tag (and any
//! caller-seeded angles) and edits stay view-only; see
//! [`ClipPropsView::multicam`] and [`MULTICAM_APPLY_NOTE`]. Angle
//! *switching* is not duplicated here — it stays in the app's Multicam
//! tab/bridge (T2444/T2452).
//!
//! Crop section (T2549, migration 3.3.3): [`render_crop_section`]
//! mounts in [`render_inspector`] after Transform for visual kinds
//! whenever the view carries a [`ClipPropsView::crop`] snapshot. The
//! snapshot is the T2505 pattern shrunk to clip-local data: unlike
//! multicam sources, the crop lives directly on the clip
//! (`model::Clip::transform.crop`, a normalised-fraction
//! `{x, y, width, height}` rect), so `from_model_clip*` seeds it
//! *resolved* via [`crop_props_from_model_clip`] (absent crop ->
//! resolved identity, so a crop can be created where none existed;
//! [`ClipPropsView::new`] has no clip and stays `None`). Edits mutate
//! only the snapshot's per-edge shave fractions
//! ([`CropProps::left`] / `top` / `right` / `bottom`, the
//! `crate::crop::CropRect` spelling of the model rect).
//! [`ClipPropsView::apply_to_model_clip`] deliberately does not write
//! it back and neither `changed_fields` list reports it (the app
//! boundary owns the write, exactly like the multicam snapshot):
//! the host re-seeds with [`crop_props_from_model_clip`] in
//! `reconcile_inspector` and, on apply, diffs with
//! [`crop_props_differ_from_model`] and writes
//! [`CropProps::to_model_crop_option`] into `clip.transform.crop`
//! plus `mark_dirty` (STOP-reported app hunks — see the field docs).
//! Preview application is likewise app-owned: `preview.rs` already
//! grabs through `crop_filter_string` / `CropRect` and paints a
//! `PreviewPane::crop` UV sub-rect, but no app caller reads the model
//! crop yet.
//!
//! Loudness section (T2582, migration 3.5.11):
//! [`render_loudness_section`] mounts in [`render_inspector`] after
//! Audio (before Audio effects) for audio-carrying kinds whenever the
//! view carries a [`ClipPropsView::loudness`] snapshot, mirroring the
//! web clip inspector's loudness row
//! (`PrimaryAudioProperties.tsx`: `-14`/`-16`/`-23` LUFS presets plus
//! a custom `-40..=-5` target, and a measure/normalize action over
//! ITU-R BS.1770-4 integrated loudness). Read-only verdict (T2582):
//! `model::Clip` carries no loudness target and no measured value
//! (its `metadata`/`extra` are opaque and no writer stores loudness
//! there), and the web target is likewise transient UI state, so
//! `from_model_clip*` seeds an *unmeasured* snapshot with the default
//! `-14` LUFS target via [`loudness_props_from_model_clip`]
//! ([`ClipPropsView::new`] has no clip and stays `None`). Measured
//! readouts (integrated LUFS / true peak / loudness range — the
//! `editor_core::audio_probe::LoudnormStats` fields `input_i` /
//! `input_tp` / `input_lra`) live on the source media item
//! (`crate::media_pool::MediaItem::loudness`, filled by
//! `attach_loudness` via `measure_loudnorm_timed`), which
//! `from_model_clip*` never receives, so the app host seeds them
//! with [`LoudnessProps::from_loudnorm_stats`] in
//! `reconcile_inspector` (STOP-reported hunk). Momentary/short-term
//! are live-meter-only on web (`LoudnessPanel.tsx`) and have no
//! loudnorm-summary counterpart, so no such readout is invented
//! here. The section's Measure button only sets
//! [`LoudnessProps::measure_requested`]; decoding the clip's audio
//! and running `editor_core::audio_probe::measure_loudnorm` /
//! `measure_loudnorm_timed` (the export two-pass path in
//! `crate::export::run_loudnorm_two_pass_stage`) is app-owned
//! (STOP-reported hunk — see [`ClipPropsView::loudness`]).
//! [`ClipPropsView::apply_to_model_clip`] never writes the snapshot
//! back and neither `changed_fields` list reports it (there is no
//! model counterpart to write or diff); see
//! [`LOUDNESS_APPLY_NOTE`].
//!
//! Essential Sound tag section (T2825, migration 3.5.11 slice C-tag):
//! [`render_essential_sound_section`] mounts in [`render_inspector`]
//! after Audio (before Loudness) for audio-carrying kinds, mirroring
//! the web Essential Sound panel's type tag
//! (`EssentialSoundSection.tsx`, web `AudioType` =
//! `"dialogue" | "music" | "sfx" | "ambience"`,
//! `types/timeline.ts:267-269`). Unlike the loudness snapshot this
//! one is model-backed and inspector-internal: the model carries the
//! tag clip-locally as `model::Clip::audio_type: Option<String>`
//! (web `audioType`), so `from_model_clip*` seeds
//! [`ClipPropsView::audio_type`] resolved via
//! [`audio_type_kind_from_model_clip`] (lenient: absent/unknown
//! spellings — including the track-role spelling `"effects"`, which
//! web maps to `"sfx"` only via track-role inference — seed
//! [`AudioTypeKind::None`]), and
//! [`ClipPropsView::apply_to_model_clip`] writes it back differ-gated
//! (the T2335 speed pattern, gated to audio-carrying kinds), with
//! both `changed_fields` lists reporting `"audio_type"` on a diff.
//! Tagging only: no loudness match, repair/clarity effects, ducking
//! or meters, and `metadata.essentialSound` is neither read nor
//! written in this slice (see [`ESSENTIAL_SOUND_TAG_ONLY_NOTE`]).
//! Like Motion Tracking / HSL sectors it has no
//! [`INSPECTOR_SECTION_TITLES`] tab entry, so tab count and numbering
//! are unchanged.
//!
//! Masking section (T2599, migration 3.5.7): [`render_mask_section`]
//! mounts in [`render_inspector`] after Crop for visual kinds
//! whenever the view carries a [`ClipPropsView::masks`] snapshot,
//! mirroring the web Effects-tab "Masking" section
//! (`EffectsTab.tsx:314-318` -> `MaskSection.tsx`, with
//! `MaskPenControls.tsx` / `ObjectMaskControls.tsx` per mask).
//! Read-first verdict (T2599; typed carrier landed T2604):
//! `model::Clip` has no mask field — masks are project-level
//! (`model::Project::masks`, the typed carrier for
//! `types/project.ts:131`; web `Mask` in
//! `packages/core/src/video/mask-engine.ts:83-125`) — while
//! `from_model_clip*` receives only a clip. So, following the
//! multicam/loudness precedents: `from_model_clip*` seeds an
//! *unresolved* snapshot via [`mask_props_from_model_clip`] (the
//! section then shows an honest unavailable note);
//! [`ClipPropsView::new`] has no clip and stays `None`. The app host
//! (STOP-reported hunk) resolves it in `reconcile_inspector` with
//! [`mask_props_from_model_project`], which maps the typed carrier
//! entries for the clip (`masks_for_clip`, the web
//! `MaskSection.tsx:98` filter) through [`mask_entry_from_typed`]
//! — always `Some(resolved)` now that the carrier is an
//! always-present `Vec` (an empty carrier is resolved-empty, not
//! absent); the legacy [`mask_props_from_project_masks`] `Value`
//! reader stays for untyped callers/tests. The section is
//! READ-ONLY — a points / feather / invert / combine / target
//! readout with no editors — because no native write-back or
//! preview matte exists to honour an edit: `preview.rs` grabs
//! frames through `crop_filter_string` plus the effects chain only
//! (no mask matte, alphamerge or similar filter string),
//! `effects.rs` effect params carry no mask scoping, and
//! `Clip::object_removal` is an opaque value the export stage
//! explicitly refuses (`export.rs` extract stage).
//! [`ClipPropsView::apply_to_model_clip`] never writes the snapshot
//! back and neither `changed_fields` list reports it; the pure
//! diffs ([`mask_props_differ_from_project_masks`] over a `Value`,
//! [`mask_props_differ_from_typed_masks`] over the typed carrier)
//! are the seam a future editable slice (preview matte first)
//! would apply through.
//! Tracking audit (T2599, no UI added): `MotionTrackingSection` /
//! `PlanarTrackingSection` (web `EffectsTab.tsx:274-285`) run on
//! bridge jobs (`motion-tracking-bridge` / `planar-track-bridge`:
//! correlation / optical-flow / feature matching and four-corner
//! homography tracking) with Program-monitor overlays and a
//! quality strip — none of that exists natively (no tracking
//! engine, no ffmpeg/world homography helper, no overlay state in
//! `preview.rs`), so the native sections would be fake controls
//! and are deliberately NOT rendered; `motion-glyphs.tsx` (scroll /
//! motion-path mode diagrams for the text/motion sections) is
//! likewise audit-only here. See [`MASK_TRACKING_NOTE`].
//!
//! Green screen section (T2615, migration 3.5.6):
//! [`render_greenscreen_section`] mounts in [`render_inspector`]
//! after Masking for visual kinds whenever the view carries a
//! [`ClipPropsView::greenscreen`] snapshot, mirroring the web
//! Effects-tab "Green Screen" section (`EffectsTab.tsx:293-301` ->
//! `GreenScreenSection.tsx`, the `"chromaKey"` effect: key colour
//! plus tolerance / edge-softness / spill-suppression sliders
//! `0..=1`). Read-first verdict (T2615): `model::Clip` carries
//! *typed* chroma settings (`model::ChromaKeySettings` on
//! `Clip::chroma_key`, `types/timeline.ts:362-368`), and web keeps
//! a second spelling — the `"chromaKey"` entry in `clip.effects`
//! whose `params` the section actually edits (a newly enabled key
//! seeds its params from `clip.chromaKey` when present). So,
//! following web display precedence, `from_model_clip*` seeds the
//! snapshot via [`greenscreen_props_from_model_clip`] from the
//! first `"chromaKey"` effect when one is present, else from the
//! typed settings, else the resolved disabled defaults (green key,
//! tolerance `0.3`, edge softness `0.1`, spill `0` — the web slider
//! / engine fallbacks); [`ClipPropsView::new`] has no clip and
//! stays `None`. The section is editable view state (toggle,
//! key-colour picker, threshold sliders — editors only while
//! enabled, like web) but neither preview nor export applies a
//! key natively: `preview.rs` grabs through `crop_filter_string`
//! plus the brightness/contrast/saturation/blur effects chain only
//! (no `colorkey`/`chromakey` segment), `effects.rs` has no
//! chroma-key `EffectState` field or kind, and `export.rs`
//! rejects a clip carrying `chroma_key` settings (and any enabled
//! `"chromaKey"` effect, an unsupported kind) at its extract
//! stage. So [`ClipPropsView::apply_to_model_clip`] never writes
//! the snapshot back and neither `changed_fields` list reports
//! it; the app host (STOP-reported hunks) re-seeds with
//! [`greenscreen_props_from_model_clip`] in `reconcile_inspector`
//! and, on apply, diffs with [`greenscreen_props_differ_from_model`]
//! and writes [`GreenScreenProps::to_model_chroma_key_option`]
//! into `clip.chroma_key` plus `mark_dirty` — which export will
//! reject by name until its filter builder lands (see
//! [`GREENSCREEN_APPLY_NOTE`]). The web preview eyedropper
//! ("Pick color from preview", the `color-monitor-store` key
//! picker) has no native counterpart and is not offered; the
//! section's colour button is the ordinary egui picker. Since
//! T2726 the section also latches a one-shot Sample-background
//! request beside the picker
//! ([`GreenScreenProps::sample_bg_requested`], preserved by
//! sanitize, in no differ, never seeded); the app host consumes
//! it against the retained preview frame's corners via
//! [`median_corner_color`] / [`corners_disagree`] (STOP-reported
//! app hunk — see [`ClipPropsView::greenscreen`]).
//! UltraKey audit (T2615, no UI added): web `UltraKeyControls`
//! edits a *separate* pro effect (`"ultra-key"`):
//! key colour as `keyR`/`keyG`/`keyB` `0..255` ints plus
//! transparency/highlight/shadow/tolerance/pedestal,
//! choke/soften/contrast/midPoint, desaturate/range/spill/luma
//! and colour-correction groups and an output view — matte maths
//! (`ultra-key.ts`) with no native `EffectState` field, filter
//! mapping, preview or export path (an enabled native
//! `"ultra-key"` effect is an unsupported kind at export), so no
//! UltraKey controls are offered rather than fake ones, and the
//! chroma-key snapshot above does not seed from an `"ultra-key"`
//! effect. Behind-subject audit (T2615, no UI added): web
//! `BehindSubjectSection` toggles `TextClip.behindSubject` and
//! loads a person-segmentation engine to composite text behind
//! the subject; natively the model carrier exists
//! (`model::TextClip::behind_subject`, preserved by
//! `text_clip.rs`) but there is no segmentation engine, subject
//! mask, preview composite or export handling. PiP audit
//! (T2615, no UI added): web `PiPSection` is preset buttons plus
//! sliders over the clip's ordinary `transform`
//! (position/scale/border-radius/opacity — no PiP model field);
//! the native Transform section already edits position/scale/
//! opacity on the same fields (model-backed), and export
//! currently rejects a non-identity transform at its extract
//! stage, so no duplicate preset panel is added here.
//!
//! Blending + anchor section (T2624, migration 3.5.3 remainder):
//! [`render_blending_section`] mounts in [`render_inspector`] after
//! Green Screen for visual kinds whenever the view carries a
//! [`ClipPropsView::blend`] snapshot, mirroring the web inspector's
//! "Blending" section (`BlendingSection.tsx`: a blend-mode select
//! over the 28 `BLEND_MODES` of `packages/core/src/video/types.ts`,
//! plus a Blend Opacity `0..=100` slider shown only while the mode
//! is not `"normal"`). Read-first verdict (T2624): the model
//! carries the fields clip-locally — `model::Clip::blend_mode:
//! Option<String>` (web `blendMode`; absent == `"normal"`) and
//! `blend_opacity: Option<f64>` (web `blendOpacity`, `0..100`
//! scale, absent == `100`) — so `from_model_clip*` seeds the
//! snapshot *resolved* via [`blend_props_from_model_clip`]
//! (unknown stored spellings read as Normal, the web
//! `isBlendMode`/`resolveLayerBlendMode` fallback);
//! [`ClipPropsView::new`] has no clip and stays `None`. The
//! section is editable view state (mode combo box + blend-opacity
//! slider) but neither preview nor export composites a blend
//! natively: `preview.rs` grabs single-clip stills through
//! crop/chroma/scale/effects only (no backdrop composite, no
//! `blend_mode` read at all), and `export.rs` rejects any
//! non-`"normal"` `blend_mode` by name at its extract stage
//! (`stage 'extract': clip {id}: blend_mode {mode} is not
//! supported yet`) while its overlay fold
//! (`build_overlay_concat_export_args`) composites with a plain
//! `overlay=eof_action=pass` and the export spec carries no
//! blend fields. So [`ClipPropsView::apply_to_model_clip`] never
//! writes the snapshot back and neither `changed_fields` list
//! reports it; the app host (STOP-reported hunk — see
//! [`ClipPropsView::blend`]) diffs with
//! [`blend_props_differ_from_model`] and writes
//! [`BlendProps::to_model_blend_mode_option`] /
//! [`BlendProps::to_model_blend_opacity_option`] into
//! `clip.blend_mode` / `clip.blend_opacity` plus `mark_dirty`
//! (after `apply_to_model_clip` — see the sequencing warning on
//! the field), which export will still reject by name until its
//! `blend` filter builder lands (STOP-reported preview/export
//! hunks, exact sites on the field docs).
//! Anchor point (same slice): the Transform section gains
//! Anchor X/Y percent rows over [`ClipPropsView::anchor`],
//! mirroring web `TransformTab.tsx`'s "Anchor Point" fields
//! (model `transform.anchor` fractions; the web engines draw at
//! `position - anchor * size`, so the anchor is the clip-local
//! fraction the position/scale/rotation pivot around — see
//! [`AnchorProps`]). Seeded resolved from
//! `clip.transform.anchor` by `from_model_clip*` via
//! [`anchor_props_from_model_clip`]; the same app-boundary seam
//! as blend ([`anchor_props_differ_from_model`], never written by
//! `apply_to_model_clip`, never in either `changed_fields`
//! list). Honest render scope: preview ignores the anchor (it
//! paints the grabbed frame centred, no transform placement),
//! and export's identity gate
//! (`extractor_transform_is_identity`) accepts only a centre
//! (`0.0`/`0.5`) anchor — any other anchor is a non-identity
//! transform and rejects at extract until the overlay placement
//! math lands (STOP-reported hunk — see [`ClipPropsView::anchor`]
//! and [`ANCHOR_APPLY_NOTE`]).
//!
//! Warp Stabilizer section (T2689, migration 3.5.5 PARTIAL):
//! [`render_warp_section_with_stabilization_enabled`] mounts in
//! [`render_inspector`] after
//! Stabilization for video kinds whenever the view carries a
//! [`ClipPropsView::warp`] snapshot, mirroring the web inspector's
//! "Warp Stabilizer" section (`StabilizationSection.tsx` — the
//! heading the web stabilization section itself uses). Read-first
//! verdict (T2689): there is NO typed warp carrier and NO warp
//! mesh/grid editor on either platform. Natively,
//! `model::Clip::stabilization` is an opaque `Option<Value>`
//! (`model.rs`, "not yet ported") and the web warp keys are nested
//! inside it — `stabilization.warp` (`WarpSettings`) and
//! `stabilization.warpAnalysis` (`WarpAnalysis`), both in
//! `packages/core/src/video/stabilization/warp/types.ts` and on
//! `Clip.stabilization` in `types/timeline.ts:437-448` — not
//! top-level `Clip` keys and not `Clip::extra` keys (no native or
//! web writer stores them there; the stabilization bridge simply
//! preserves them opaquely, T1421/T2020). Web warp is also not a
//! grid of draggable mesh points: the analysis is measured
//! per-frame camera motion (`FRAME_STRIDE = 8` values per frame:
//! dx, dy, rotation, logScale, perspective x/y, shear x/y) and
//! every user setting (Result, Smoothness, Method, Framing,
//! Rolling Shutter, Crop Less / Smooth More) is *derived* from
//! that analysis in `plan.ts` — changing a setting never
//! re-analyses (`StabilizationSection.tsx`,
//! `warp-stabilizer-service.ts`). It is likewise distinct from
//! the legacy stabilization subset this file already edits
//! (`{enabled, strength, cropMode}` — native export runs the
//! ffmpeg vidstab two-pass from that subset only) and from lens
//! warp (the separate `"lens-distortion"` pro effect: radial
//! barrel/pincushion `amount`/`zoom`/`compensate`,
//! `pro-effects.ts` — a different engine, also not implemented
//! natively). So, following the masking precedent (T2599),
//! `from_model_clip*` seeds a *resolved* snapshot via
//! [`warp_props_from_model_clip`] parsed from the opaque
//! stabilization value (normalized settings plus an analysis
//! readout: validity per web `isWarpAnalysis`, frame count,
//! motion-value count — the full motion array is never copied
//! into the view); [`ClipPropsView::new`] has no clip and stays
//! `None`. The section was a labels-only readout at T2689; it is
//! editable view state since T2710 (the explicit decision the
//! T2689 STOP-report asked for: keep editing the opaque nested
//! keys, no typed carrier): Result / Method / Framing /
//! Rolling Shutter Ripple combo boxes plus Smoothness and Crop
//! Less / Smooth More `0..=100` DragValues (the web conditional
//! rows), enabled only while [`warp_editors_enabled`] holds —
//! stored settings, a valid analysis, and the legacy
//! stabilization toggle (web's `enabled`, `StabilizationSection
//! .tsx`). Still no native consumer honours an edit: neither
//! preview (no stabilization read in `preview.rs` at all) nor
//! export consumes a warp setting or analysis (`export.rs`
//! derives its vidstab spec from the legacy
//! [`StabilizationState`] only, and has no warp/remap/displace
//! filter builder), and there is no native analysis worker
//! (web `analyseWarpFootage`) — those remain the STOP-reported
//! tail (a preview warp apply and an export filter builder
//! derived from `plan.ts`; vidstab cannot express the web
//! settings) — see [`ClipPropsView::warp`] and
//! [`WARP_APPLY_NOTE`]. Persistence is the app host's apply: it
//! diffs with [`warp_props_differ_from_model`] and writes
//! [`merge_warp_into_stabilization_value`] into
//! `clip.stabilization` (STOP-reported app hunk, T2710).
//! [`ClipPropsView::apply_to_model_clip`] itself never writes
//! the snapshot back (its stabilization merge preserves the
//! stored `warp`/`warpAnalysis` keys untouched) and neither
//! `changed_fields` list reports it, so warp edits alone never
//! dirty the view — the crop/blend app-boundary seam.
//!
//! Auto-reframe section (T2749, the T2742 app job):
//! [`render_reframe_section`] mounts in [`render_inspector`] after
//! Warp Stabilizer for video kinds whenever the view carries a
//! [`ClipPropsView::reframe`] snapshot, mirroring the web AI-tab
//! `AutoReframeSection.tsx` at minimal scope (target aspect preset
//! `9:16`/`1:1`/`16:9`/`4:5`, padding, motion preset, smoothing
//! mode — web defaults `9:16` / padding `0.1` / motion `default`).
//! There is no reframe props struct or model carrier to seed from
//! (web keeps the settings in section state), so `from_model_clip*`
//! seeds the web defaults via [`reframe_props_from_model_clip`];
//! the clip's `transform.fitMode` is read later, at apply time, by
//! the app host. App-boundary seam (like
//! [`motion_tracking`](ClipPropsView::motion_tracking)): the
//! "Auto-reframe" button latches
//! [`ReframeProps::reframe_requested`], sanitize preserves it,
//! [`apply_to_model_clip`] never writes the snapshot anywhere and
//! neither `changed_fields` list reports it
//! ([`reframe_props_differ_from_model`] always `false`); the app
//! host clears the flag and runs the grab/sample/apply worker
//! (`start_reframe_for_selected_clip` in `app.rs`, the T2742 STOP
//! tail in `reframe.rs`). Detection is heuristic-only (skin-tone
//! fallback; no person matte exists natively).
//!
//! HSL-by-color sector section (T2784, migration 3.5.4):
//! [`render_hsl_sectors_section`] mounts in [`render_inspector`]
//! after Blending for visual kinds whenever the view carries a
//! [`ClipPropsView::hsl_sectors`] snapshot, hosting the lib editor
//! (`crate::color::render_hsl_sectors_section`, T2714: eight sector
//! tabs with hue / saturation / luminance sliders) inside a
//! `"Color"` collapsing section. Read-first audit (T2784): this
//! file has NO inspector colour section and NO scalar-HSL row to
//! slot the editor after — the scalar HSL controls live in the
//! app Color window (`crate::color::render_color_grade_section`
//! over `ColorGradeState`, seeded via
//! `color_grade_state_from_color_grading`, whose absent-grading
//! identity seed this snapshot mirrors). The section is therefore
//! new here, gated like the other visual-effect snapshots
//! (Crop / Green Screen / Blending: visual kind + `Some`
//! snapshot), and — like Motion Tracking / Auto-reframe — it has
//! no [`INSPECTOR_SECTION_TITLES`] tab entry, so the tab count
//! and numbering are unchanged. Seeding is clip-local and
//! resolved: `from_model_clip*` seeds via
//! [`hsl_sectors_props_from_model_clip`] from
//! `clip.color_grading` (present ->
//! `crate::color::hsl_sectors_from_color_grading`, absent ->
//! the resolved identity sectors, the scalar/crop identity-seed
//! precedent — identity stays `Some` under sanitize; the
//! identity-to-`None` "nothing to apply" resolution happens
//! downstream in preview/export, see [`ClipPropsView::hsl_sectors`]).
//! [`ClipPropsView::apply_to_model_clip`] deliberately does not
//! write the snapshot back and neither `changed_fields` list
//! reports it (the crop/blend app-boundary seam): the app host
//! (STOP-reported hunk) diffs with
//! [`hsl_sectors_differ_from_model`] and writes
//! `crate::color::with_hsl_sectors` into `clip.color_grading`.
//! Preview (T2725) and export (T2741/T2748) already consume the
//! sectors from the persisted model grading, so an applied edit
//! is live in both with no further feed wiring. Multi-clip
//! merge: [`merge_hsl_sectors`] is the unanimity helper (T2709);
//! the app host's merge call site / clear is STOP-reported (see
//! the field docs).
//!
//! Linked-group & nested-sequence sections (T1728, migration 3.5.2
//! partial): [`linked_group_info`] / [`nested_sequence_info`] extract
//! display info from a `model::Clip` — the linked group from
//! `clip.group_id`, the nested sequence from the TS compound-clip
//! convention (`metadata.compoundClipId`, else a `compound:`-prefixed
//! `media_id`; see [`nested_sequence_info`]) — and
//! [`render_linked_section`] / [`render_nested_sequence_section`]
//! render them read-only. [`ClipPropsView`] carries display snapshots
//! of both (populated by `from_model_clip*`, never written back by
//! `apply_to_model_clip`) so [`render_inspector`] can show them after
//! Transform, before Stabilization. App follow-up: `render_inspector`
//! has no project, so its nested section shows the label only;
//! callers holding `project.sequences` pass `(id, name)` pairs to
//! [`render_nested_sequence_section`] for the highlighted list.
//!
//! Audio-effects section (T1766, migration 3.5.12 partial):
//! [`render_audio_effects_section`] hosts the audio-rack panel
//! ([`crate::audio_rack::render_audio_rack_panel`], 22 known kinds,
//! state-only — no DSP) under an "Audio effects" heading, and
//! [`render_inspector`] renders it for audio-carrying kinds from the
//! [`ClipPropsView::audio_fx`] snapshot. [`model::Clip`] has no rack
//! field (the model rack lives on the track / timeline master), so
//! `from_model_clip*` starts `audio_fx` from the empty default and
//! `apply_to_model_clip` never writes it back; app follow-up: seed
//! the field with `AudioRackPanelState::from_model(track_or_master_rack)`
//! and persist with `apply_to_model` where that wiring lands.
//!
//! Text font-family picker (T2304): [`ClipPropsView::font_family`]
//! mirrors `font_size` — default `"Inter"` (the `model::TextStyle`
//! default), seeded to that default by `from_model_clip*` because
//! `model::Clip` carries no text style (it lives on
//! [`model::TextClip`]; callers with a resolved text clip overwrite
//! the field, as `app.rs` does for `font_size` — app follow-up), and
//! deliberately not written back by
//! [`ClipPropsView::apply_to_model_clip`] nor reported by
//! [`changed_fields`] (no model-clip counterpart — see the field
//! docs). It *is* reported by the baseline-view comparison
//! (`changed_fields_between_views`), so a font-family-only edit
//! counts against a seeded baseline view. The Text section renders
//! a combo box over [`crate::fonts::enumerate_fonts`] families
//! (see [`font_family_options`]); the catalog is cached lazily in
//! [`ClipPropsView::font_entries`] on first Text render —
//! `render_inspector` receives `&mut Option<ClipProps>`, so the view
//! cache works and no egui temp-data cache is needed.
//!
//! Section panic isolation (T1819, AUDIT-INSPECTOR-35):
//! [`render_inspector_section_isolated`] heads a section exactly as
//! every section in this file is headed (`CollapsingHeader`,
//! default-open — see its docs) and runs the section body under
//! `std::panic::catch_unwind`, so a panicking section renders
//! `"{title} could not be rendered"` and returns `false` instead of
//! unwinding the whole frame. [`render_inspector`] wires only the
//! Stabilization section through it (proof wiring, via the factored
//! stabilization controls); other sections keep their direct
//! rendering and can adopt the helper incrementally.
//!
//! Section anchors (T1901, future scroll-to-section):
//! [`inspector_section_slug`] derives a stable string slug (the
//! anchor) from a section title and [`inspector_section_id`] wraps
//! it as `egui::Id::new("inspector.section.{slug}")`. Wiring is a
//! follow-up: no section header passes
//! `.id(inspector_section_id(...))` yet — every `CollapsingHeader`
//! in this file still relies on egui's automatic ids, so adopting
//! these anchors later does not change today's header behaviour.
//!
//! Section tabs (T2106, pure data only):
//! [`INSPECTOR_SECTION_TITLES`] lists, verbatim and in render order,
//! the section titles [`render_inspector`] renders, and
//! [`inspector_section_tab`] / [`inspector_section_count`] map a
//! title to its index / count those titles. [`inspector_sections_for_tab`]
//! / [`inspector_tab_count`] (T2157) are the inverse pure mapping: each
//! tab names exactly one section (tab index == section index), so the
//! tab UI navigates/scrolls to that section rather than filtering to a
//! grouped subset — no tab grouping is invented here. Tab UI (T2396):
//! [`render_inspector`] renders the tab bar above its single scroll
//! column from this data — one selectable label per title, storing the
//! click in [`ClipPropsView::inspector_tab`] and scrolling the named
//! section into view; tabs for sections the current clip does not
//! render are disabled.
//!
//! Empty state (T2694): with no clip selected, [`render_inspector`]
//! renders [`render_inspector_empty_state`] instead of the tab bar —
//! web parity (`InspectorPanel.tsx` `EmptyState`: the
//! `WorkspaceTabs` bar is only rendered while a clip is selected).
//! The state is the web trio — "Nothing selected" heading, guidance
//! to select a clip on the timeline (native selection is a clip
//! only, so web's "title or transition" is not offered), and a
//! keyboard-shortcut list — plus an import step naming the Media
//! Pool's real "Import media" / "Add to timeline" buttons. It is
//! text only: `render_inspector` has no app handle, so no button
//! could fire an import, and dead buttons are not offered.
//! Wire-up in the app crate: declare `mod inspector;` and, in the update
//! closure, call [`render_inspector_panel`]:
//!
//! ```ignore
//! inspector::render_inspector_panel(ctx, &mut self.selected_clip);
//! // or, inside an existing right-hand panel:
//! egui::SidePanel::right("inspector_panel").show(ctx, |ui| {
//!     inspector::render_inspector(ui, &mut self.selected_clip);
//! });
//! ```

use crate::model;
use egui::{DragValue, Grid, ScrollArea, SidePanel, Slider, TextEdit};
use std::path::Path;

/// Minimum clip scale, in percent.
pub const MIN_SCALE_PERCENT: f32 = 10.0;
/// Maximum clip scale, in percent.
pub const MAX_SCALE_PERCENT: f32 = 400.0;
/// Neutral aspect-lock ratio (`scale_x / scale_y`): square scaling. Used
/// whenever a captured ratio is missing or invalid (see
/// [`sanitize_lock_ratio`]) and as the cleared value on unlock.
pub const DEFAULT_LOCK_RATIO: f32 = 1.0;
/// Minimum clip opacity.
pub const MIN_OPACITY: f32 = 0.0;
/// Maximum clip opacity.
pub const MAX_OPACITY: f32 = 1.0;
/// Minimum clip rotation, in degrees.
pub const MIN_ROTATION_DEGREES: f32 = -180.0;
/// Maximum clip rotation, in degrees.
pub const MAX_ROTATION_DEGREES: f32 = 180.0;
/// Minimum clip volume (linear gain).
pub const MIN_VOLUME: f32 = 0.0;
/// Maximum clip volume (linear gain).
pub const MAX_VOLUME: f32 = 1.0;
/// Minimum clip stereo pan (hard left).
pub const MIN_PAN: f32 = -1.0;
/// Maximum clip stereo pan (hard right).
pub const MAX_PAN: f32 = 1.0;
/// Default clip stereo pan (center).
pub const DEFAULT_PAN: f32 = 0.0;
/// Minimum clip duration, in seconds. Mirrors the timeline trim floor
/// `crate::timeline::MIN_CLIP_DURATION_SEC` (`0.1` s) numerically
/// (that constant is `f32`; the inspector timing fields are `f64`,
/// matching `model::Clip::duration`).
pub const MIN_CLIP_DURATION_SEC: f64 = 0.1;
/// Default clip start, in seconds (timeline origin).
pub const DEFAULT_START_SEC: f64 = 0.0;
/// Default clip duration, in seconds: a neutral one-second placeholder
/// for standalone [`ClipPropsView::new`] views; rebuilding from a model
/// clip (`from_model_clip*`) overwrites it from `model::Clip::duration`.
/// Also the non-finite fallback in [`clamp_duration_sec`].
pub const DEFAULT_DURATION_SEC: f64 = 1.0;
/// Honest semantics note shown in the Timing section: numeric start /
/// duration edits are a plain trim of this clip only — no ripple, so
/// neighbouring clips are left where they are.
pub const TIMING_PLAIN_TRIM_NOTE: &str = "Trimming does not move neighbouring clips";
/// Minimum text font size, in px (matches the web Text section's size
/// input minimum).
pub const MIN_FONT_SIZE: f32 = 8.0;
/// Maximum text font size, in px (matches the web Text section's size
/// input maximum).
pub const MAX_FONT_SIZE: f32 = 500.0;
/// Default text font size, in px (web `DEFAULT_TEXT_STYLE.fontSize` /
/// native `text_clip::DEFAULT_FONT_SIZE_PX`).
pub const DEFAULT_FONT_SIZE: f32 = 48.0;
/// Default text alignment (web `DEFAULT_TEXT_STYLE.textAlign`).
pub const DEFAULT_ALIGN: &str = "center";
/// Default text font family: the model `TextStyle` default
/// (`default_text_font_family` in `model.rs` / web
/// `DEFAULT_TEXT_STYLE.fontFamily`, `"Inter"`).
pub const DEFAULT_FONT_FAMILY: &str = "Inter";
/// Diagnostics label shown in the Text section when the system font
/// catalog is empty (see `show_font_family_picker`).
pub const NO_SYSTEM_FONTS_LABEL: &str = "No system fonts found";
/// Minimum stabilization smoothness.
pub const MIN_SMOOTHNESS: f32 = 0.0;
/// Maximum stabilization smoothness.
pub const MAX_SMOOTHNESS: f32 = 1.0;
/// Default stabilization smoothness (midpoint of `0..=1`).
pub const DEFAULT_SMOOTHNESS: f32 = 0.5;
/// Minimum legacy web stabilization `strength` (`0..100`; see
/// [`smoothness_from_legacy_strength`]).
pub const MIN_LEGACY_STRENGTH: f64 = 0.0;
/// Maximum legacy web stabilization `strength` (`0..100`; see
/// [`smoothness_from_legacy_strength`]).
pub const MAX_LEGACY_STRENGTH: f64 = 100.0;
/// Default legacy web stabilization `strength` (`50`, i.e.
/// [`DEFAULT_SMOOTHNESS`] × 100).
pub const DEFAULT_LEGACY_STRENGTH: f64 = 50.0;
/// Honest availability note shown in the stabilization section:
/// stabilization is applied at export (T2305: the export prepare
/// stage runs vidstabdetect + vidstabtransform for enabled clips),
/// so toggling or adjusting the settings below stores view/model
/// state and runs no processing in the inspector itself; export
/// requires ffmpeg vidstab filters and fails at the stabilize stage
/// if they are unavailable. The const name is retained from when
/// stabilization analysis was unavailable in the native build.
pub const STABILIZATION_UNAVAILABLE_NOTE: &str =
    "Stabilization applies at export (vidstab detect + transform) — requires ffmpeg vidstab filters; if unavailable, export fails at the stabilize stage";
/// Honest preview caveat shown under the stabilization controls
/// (see [`stabilization_stub_notice`]): preview does not apply
/// the legacy vidstab stabilization live — export does (see
/// [`STABILIZATION_UNAVAILABLE_NOTE`]); the separate Warp
/// Stabilizer analysis subset DOES preview live (T2752, see
/// [`WARP_APPLY_NOTE`]). The controls themselves are
/// view state only in this section — it applies and analyses
/// nothing and saves nothing (persistence is the adapter
/// write-back, T2057). The const name is retained from the Phase-0
/// stub notice.
pub const STABILIZATION_STUB_NOTICE: &str =
    "Preview doesn't apply stabilization — export does";
/// Honest availability note shown in the audio section: `model::Clip` has
/// no per-clip muted field (see [`ClipPropsView::muted`]), so editing
/// mute below stores view state only — it is not saved to the clip
/// model. Clip `volume` (scalar) and `pan` (the `"pan"` audio effect,
/// T2233), by contrast, are model-backed. The const name is retained
/// from when pan was also view-only; the text now covers mute only.
pub const PAN_MUTE_VIEW_ONLY_NOTE: &str =
    "Mute is view-only — not saved to the clip model yet";
/// Honest availability note shown in the transform section while the
/// aspect lock is on: `model::Transform` has no lock field (see
/// [`ClipPropsView::lock_aspect`]), so the lock (and its captured ratio)
/// is view state only. The per-axis scales the lock produces *are*
/// model-backed and written back like any other scale edit.
pub const LOCK_ASPECT_VIEW_ONLY_NOTE: &str =
    "Aspect lock is view-only — the lock itself is not saved to the clip model yet";
/// Canvas-position stop for the left/top alignment ops ([`AlignOp::Left`] /
/// [`AlignOp::Top`]): `position_x` / `position_y` are set to `0.0`.
///
/// Semantics note (T1665): in this file `position_x` / `position_y` are
/// copied verbatim from `model::Transform::position` by
/// `from_model_clip*` and have no range clamp — `sanitize` only resets
/// non-finite values to `0.0`. These three constants are therefore the
/// conventional alignment *stops* that [`align_position`] writes (left /
/// center / right and top / middle / bottom on a normalized `0..=1`
/// canvas); on a raw-coordinate canvas they are simply the sentinel
/// positions `0.0` / `0.5` / `1.0`.
pub const ALIGN_POSITION_MIN: f32 = 0.0;
/// Canvas-position stop for the center/middle alignment ops
/// ([`AlignOp::Center`] / [`AlignOp::Middle`]): `0.5`. See
/// [`ALIGN_POSITION_MIN`] for the stops' semantics.
pub const ALIGN_POSITION_CENTER: f32 = 0.5;
/// Canvas-position stop for the right/bottom alignment ops
/// ([`AlignOp::Right`] / [`AlignOp::Bottom`]): `1.0`. See
/// [`ALIGN_POSITION_MIN`] for the stops' semantics.
pub const ALIGN_POSITION_MAX: f32 = 1.0;
/// Honest scope note shown in the speed-ramp summary section (T1665):
/// this inspector section previews a ramp and applies base-speed
/// presets only — ramp *editing* lives in the speed panel
/// (`crate::speed::render_speed_panel`).
pub const SPEED_RAMP_SUMMARY_NOTE: &str =
    "Ramp preview only — edit speed ramps in the Speed panel; presets set the base speed";
/// Honest scope note shown in the Transition section (T2331;
/// persistence T2465): transitions are stored on the track
/// (`model::Track::transitions`), not on the clip — the section
/// edits the snapshot pair seeded by the app host
/// (`reconcile_inspector`), which upserts the cut after the
/// selected clip on apply via the Transitions window's
/// state/write-back (T2303; see [`ClipPropsView::transition`]).
/// The lib section edits duration only, so kind/alignment changes
/// are made in the Transitions window.
pub const TRANSITION_VIEW_ONLY_NOTE: &str =
    "Transitions live on the track — duration edits save to the cut after this clip";
/// Honest export note shown in the Transition section when the
/// selected cut is a Morph Cut (T2713, T2726): morph-cut rendering
/// needs the web's optical-flow analysis, which has no native
/// counterpart, so native export rejects the cut by name instead
/// of silently substituting a dissolve. Shown only while the
/// selected cut is a Morph Cut (see
/// [`render_transition_snapshot_section`]).
pub const MORPH_CUT_EXPORT_NOTE: &str = "Morph Cut uses web optical-flow analysis — native export rejects it instead of substituting a dissolve; change the kind to export";
/// Honest scope note shown in the Multicam section (T2505): angle
/// names (T2537), offsets, and audio mode are stored on the
/// project-level multicam source (`model::Project::multicam_sources`),
/// not on this clip, so the section's edits are view state until the
/// app host applies them at its boundary (see
/// [`ClipPropsView::multicam`]) — audio mode via the app's multicam
/// audio setter (which rebuilds the derived audio), offsets via
/// `crate::multicam::set_multicam_angle_offsets`, which refuses while
/// clips still use the source (web parity, `source.ts:276`), and
/// names by mutating the stored source angle (app-side block pending,
/// T2537).
pub const MULTICAM_APPLY_NOTE: &str =
    "Angles + audio mode live on the project multicam source, not this clip — edits save via the app's multicam apply (audio rebuilds the Multicam Audio track; offset changes refuse while clips use the source)";
/// Honest scope note shown in the Crop section (T2549): the crop is
/// stored on this clip (`model::Transform::crop`), but the inspector
/// section only edits the view snapshot — persistence is the app
/// host's apply-time write of [`CropProps::to_model_crop_option`]
/// gated by [`crop_props_differ_from_model`] (see
/// [`ClipPropsView::crop`]); `apply_to_model_clip` never writes it.
pub const CROP_APPLY_NOTE: &str =
    "Crop lives on this clip's transform — edits save via the app's inspector apply (the model adapter preserves the stored crop untouched)";
/// Minimum loudness target, in LUFS (web `MIN_LOUDNESS_TARGET_LUFS`
/// in `loudness-normalizer.ts`; the custom target slider/field range
/// in `PrimaryAudioProperties.tsx`).
pub const MIN_TARGET_LUFS: f64 = -40.0;
/// Maximum loudness target, in LUFS (web `MAX_LOUDNESS_TARGET_LUFS`).
pub const MAX_TARGET_LUFS: f64 = -5.0;
/// Default loudness target, in LUFS: the web clip inspector's
/// initial target (`-14`, streaming) and `DEFAULT_LOUDNESS_TARGET`.
pub const DEFAULT_TARGET_LUFS: f64 = -14.0;
/// Honest empty-state label shown in the Loudness section when no
/// measurement has been seeded into the snapshot.
pub const LOUDNESS_NOT_MEASURED_LABEL: &str = "Not measured";
/// Honest scope note shown in the Loudness section (T2582): the
/// target and readouts are view state only (`model::Clip` has no
/// loudness field); measuring decodes the clip's audio at the app
/// boundary (the existing loudnorm measure path) and seeds the
/// readout back into this snapshot — the section itself measures,
/// applies no gain, and saves nothing.
pub const LOUDNESS_APPLY_NOTE: &str =
    "Loudness target + readouts are view-only — not saved to the clip model; measuring decodes the clip's audio in the app (loudnorm) and seeds the readout here";
/// Honest scope note shown in the Essential Sound section (T2825,
/// migration 3.5.11 slice C-tag): this slice only tags the clip's
/// audio type (`model::Clip::audio_type`); the web panel's loudness
/// match, repair/clarity presets and ducking are later slices and
/// no meter reads the tag yet.
pub const ESSENTIAL_SOUND_TAG_ONLY_NOTE: &str =
    "Tagging only in this slice — Essential Sound loudness presets, repair/clarity effects and ducking come in later slices; this only sets the clip's audio type tag";
/// Honest scope note shown in the Masking section (T2599): masks
/// are stored at project level (the typed `Project.masks`
/// carrier — there is no mask field on `model::Clip`), and
/// neither preview nor the effects chain applies a matte natively
/// yet, so the section is a read-only readout of the seeded
/// snapshot: it edits nothing, saves nothing, and
/// `apply_to_model_clip` never writes it (see
/// [`ClipPropsView::masks`]).
pub const MASK_APPLY_NOTE: &str =
    "Masks live at project level (not on this clip) and no native preview matte applies them yet — this readout is view-only and edits save nowhere";
/// Honest empty-state label shown in the Masking section when a
/// resolved snapshot carries no mask for this clip (web
/// `MaskSection.tsx:119` verbatim).
pub const MASK_NO_MASKS_LABEL: &str = "No masks on this clip";
/// Honest scope note shown in the Masking section (T2599): mask /
/// motion / planar tracking run as bridge jobs on web
/// (`ObjectMaskControls.tsx` `MaskTrackingControls`,
/// `MotionTrackingSection.tsx`, `PlanarTrackingSection.tsx`) and
/// have no native tracking engine, homography helper, or
/// Program-monitor overlay to run them — the section offers no
/// tracking controls rather than fake ones.
pub const MASK_TRACKING_NOTE: &str =
    "Mask / motion / planar tracking unavailable in the native build — no tracking engine yet";
/// Minimum mask feathering, in px (web `Feathering` slider
/// `0..=100`, `MaskSection.tsx:87`; the save-time guard in
/// `clip-masks.ts:43-44` rejects anything outside it).
pub const MIN_FEATHERING_PX: f32 = 0.0;
/// Maximum mask feathering, in px (see [`MIN_FEATHERING_PX`]).
pub const MAX_FEATHERING_PX: f32 = 100.0;
/// Default mask feathering, in px: a newly created web mask starts
/// at `feathering: 0` (`clip-masks.ts:26`
/// `createEditorMask`), also the non-finite sanitize fallback.
pub const DEFAULT_FEATHERING_PX: f32 = 0.0;
/// Minimum mask expansion, in px (web `Expansion` slider
/// `-100..=100`, `MaskSection.tsx:88`; the
/// `clip-masks.ts:43-44` save guard rejects outside it).
pub const MIN_EXPANSION_PX: f32 = -100.0;
/// Maximum mask expansion, in px (see [`MIN_EXPANSION_PX`]).
pub const MAX_EXPANSION_PX: f32 = 100.0;
/// Default mask expansion, in px: a newly created web mask starts
/// at `expansion: 0` (`clip-masks.ts:26`), also the non-finite
/// sanitize fallback.
pub const DEFAULT_EXPANSION_PX: f32 = 0.0;
/// Default mask opacity (`0..=1`): a newly created web mask starts
/// fully opaque (`opacity: 1`, `clip-masks.ts:26`), also the
/// non-finite sanitize fallback (web rejects non-finite opacity at
/// save time, `clip-masks.ts:43-44`).
pub const DEFAULT_MASK_OPACITY: f32 = 1.0;
/// Honest scope note shown in the Green Screen section (T2615,
/// corrected after T2616/T2617): chroma keying is now applied —
/// the preview grab chain (`preview.rs` `set_chroma_key`) and
/// the export extractor (`chroma_key_filter_segment`, colorkey +
/// despill) both render the typed `chroma_key` carrier. The
/// `effects.rs` `"chromaKey"` effect kind remains unrendered by
/// the global effects chain (sole renderer is the typed-carrier
/// segment; see [`ClipPropsView::greenscreen`]).
pub const GREENSCREEN_APPLY_NOTE: &str =
    "Chroma key applies in preview and export via the typed clip settings (colorkey + despill); a legacy \"chromaKey\" effect entry is not rendered by the effects chain";
/// Minimum green-screen threshold (tolerance / edge softness /
/// spill suppression): the web sliders run `0..=1`
/// (`GreenScreenSection.tsx` `PropertySlider` min/max).
pub const MIN_GREENSCREEN_THRESHOLD: f32 = 0.0;
/// Maximum green-screen threshold (see [`MIN_GREENSCREEN_THRESHOLD`]).
pub const MAX_GREENSCREEN_THRESHOLD: f32 = 1.0;
/// Default key tolerance (`0..=1`): the web slider fallback and
/// engine read (`readEffectNumber(params.tolerance, 0.3)`), also
/// the non-finite sanitize fallback.
pub const DEFAULT_GREENSCREEN_TOLERANCE: f32 = 0.3;
/// Default edge softness (`0..=1`): the web slider fallback and
/// engine read (`edgeSoftness, 0.1`), also the non-finite
/// sanitize fallback.
pub const DEFAULT_GREENSCREEN_EDGE_SOFTNESS: f32 = 0.1;
/// Default spill suppression (`0..=1`): the web slider fallback
/// and engine read (`spillSuppression, 0`), also the non-finite
/// sanitize fallback.
pub const DEFAULT_GREENSCREEN_SPILL_SUPPRESSION: f32 = 0.0;
/// Default key colour (`[r, g, b]`, each `0..=1`): pure green —
/// the web hex fallback (`g ?? 1`, r/b `?? 0` in
/// `GreenScreenSection.tsx`) and engine default
/// (`keyColor || { r: 0, g: 1, b: 0 }`), also the per-channel
/// non-finite / missing sanitize fallbacks.
pub const DEFAULT_GREENSCREEN_KEY_COLOR: [f32; 3] = [0.0, 1.0, 0.0];
/// Corner-disagreement threshold for background sampling (T2726):
/// a sampled frame's corner colours "disagree" — the backdrop is
/// not one flat colour, so a median key would be a guess — when
/// any channel's spread across the corners exceeds this many
/// `u8` steps (of `255`). See [`corners_disagree`].
pub const GREENSCREEN_CORNER_DISAGREE_THRESHOLD: u8 = 32;
/// Minimum blend opacity, in percent (web `BlendingSection.tsx`
/// Blend Opacity slider `min=0`; stored on the model as
/// `blendOpacity` on the `0..100` scale).
pub const MIN_BLEND_OPACITY_PERCENT: f32 = 0.0;
/// Maximum blend opacity, in percent (web slider `max=100`).
pub const MAX_BLEND_OPACITY_PERCENT: f32 = 100.0;
/// Default blend opacity, in percent: an absent model
/// `blend_opacity` reads as `100` (web `clip?.blendOpacity ?? 100`;
/// the native `blend_opacity_factor` absent case likewise), also
/// the non-finite sanitize fallback.
pub const DEFAULT_BLEND_OPACITY_PERCENT: f32 = 100.0;
/// Honest scope note shown in the Blending section (T2624):
/// neither preview nor export composites a blend natively —
/// preview grabs single-clip stills (no backdrop), and the
/// export extract stage rejects a non-normal `blend_mode` by
/// name (its overlay fold is a plain `overlay=`) — so the
/// section's edits save nowhere until the app host applies them
/// (and export still rejects them by name — see
/// [`ClipPropsView::blend`]).
pub const BLEND_APPLY_NOTE: &str =
    "Blend modes are view-only — preview doesn't composite blends and export doesn't render them yet (a non-normal blend mode is rejected at export), so edits save nowhere until the app applies them";
/// Minimum anchor-point fraction: the web "Anchor Point" fields
/// are percents of the clip's own placed size (`0%` = its
/// leading edge); the stored fraction runs `0..=1`.
pub const MIN_ANCHOR_FRACTION: f32 = 0.0;
/// Maximum anchor-point fraction (see [`MIN_ANCHOR_FRACTION`]).
pub const MAX_ANCHOR_FRACTION: f32 = 1.0;
/// Default anchor-point fraction: the centred pivot every model
/// default transform carries (`anchor: {x: 0.5, y: 0.5}`), also
/// the non-finite sanitize fallback.
pub const DEFAULT_ANCHOR_FRACTION: f32 = 0.5;
/// Honest scope note shown under the Transform section's anchor
/// rows (T2624): the anchor is stored on this clip
/// (`model::Transform::anchor`), but preview paints frames
/// centred (no anchor placement) and export's identity gate
/// accepts only a centre anchor, so edits save nowhere until
/// the app host applies them (see [`ClipPropsView::anchor`]).
pub const ANCHOR_APPLY_NOTE: &str =
    "Anchor lives on this clip's transform — preview paints centred (no anchor placement) and export accepts only a centre anchor, so edits save nowhere until the app applies them";
/// Minimum warp percent (T2689): web `WarpSettings.smoothness`
/// and `cropLessSmoothMore` are `0..=100` percentages
/// (`types.ts` `clampPercent`; the `StabilizationSection.tsx`
/// sliders run `min=0 max=100`). Distinct from the legacy
/// stabilization smoothness (`0..=1`) above.
pub const MIN_WARP_PERCENT: f32 = 0.0;
/// Maximum warp percent (see [`MIN_WARP_PERCENT`]).
pub const MAX_WARP_PERCENT: f32 = 100.0;
/// Default warp percent: `DEFAULT_WARP_SETTINGS.smoothness` and
/// `.cropLessSmoothMore` are both `50` (web `types.ts`), also the
/// non-finite sanitize fallback (web `clampPercent` fallback
/// argument).
pub const DEFAULT_WARP_PERCENT: f32 = 50.0;
/// Warp analysis format version (T2689): web
/// `WARP_ANALYSIS_VERSION = 4`; `isWarpAnalysis` rejects any
/// other version.
pub const WARP_ANALYSIS_VERSION: u64 = 4;
/// Motion values stored per analysed frame (T2689): web
/// `FRAME_STRIDE = 8` (dx, dy, rotation, logScale, perspective
/// x/y, shear x/y per frame). A valid analysis therefore holds
/// `frameCount * WARP_FRAME_STRIDE` motion values.
pub const WARP_FRAME_STRIDE: usize = 8;
/// Honest scope note shown in the Warp Stabilizer section
/// (T2689, editable T2710): the warp settings and analysis are
/// stored opaquely inside the clip's stabilization value, and
/// no native analysis, preview or export path consumes them
/// (export's vidstab pass is driven by the legacy stabilization
/// subset only), so the editors below are view state whose
/// persistence is the app host's apply-time merge (see
/// [`ClipPropsView::warp`]).
pub const WARP_APPLY_NOTE: &str =
    "Warp settings live inside this clip's stabilization value - edits save via the app's inspector apply. Preview applies the translation/rotation/scale subset when a valid warp analysis is stored (no crop solve; perspective/rolling-shutter/synthesize-edges unwarped); no native analysis worker or warp export path yet (export stabilization runs vidstab from the legacy settings above)";
/// Honest disabled-editors note shown in the Warp Stabilizer
/// section when [`warp_editors_enabled`] is false (T2710): web
/// only shows the warp settings while the stabilizer is enabled
/// (`StabilizationSection.tsx`: `enabled = stabilization.enabled
/// && analysed`), so natively the editors render disabled until
/// stored warp settings, a valid analysis, and the legacy
/// Stabilization toggle above all hold.
pub const WARP_EDITORS_DISABLED_NOTE: &str =
    "Warp settings edit once this clip has stored warp settings and a valid warp analysis, with stabilization enabled above";
/// Honest empty-state label shown in the Warp Stabilizer section
/// when the clip carries no stored `warpAnalysis` (T2689).
pub const WARP_NO_ANALYSIS_LABEL: &str = "No warp analysis stored";
/// Honest warning label shown in the Warp Stabilizer section
/// when a stored `warpAnalysis` fails the web `isWarpAnalysis`
/// shape check (T2689) — the raw counts are still read out.
pub const WARP_ANALYSIS_INVALID_LABEL: &str =
    "Stored warp analysis is not a valid v4 analysis";
/// Honest scope note shown in the HSL-by-Color section (T2784):
/// the per-sector adjustments live on this clip
/// (`clip.color_grading.hsl` arrays), but this section only edits
/// the view snapshot — persistence is the app host's apply-time
/// merge via [`hsl_sectors_differ_from_model`] /
/// `crate::color::with_hsl_sectors` (see
/// [`ClipPropsView::hsl_sectors`]); `apply_to_model_clip` never
/// writes it. Once applied, preview and export already consume
/// the persisted sectors.
pub const HSL_SECTORS_APPLY_NOTE: &str =
    "Per-color HSL lives on this clip's color grading — edits save via the app's inspector apply (the model adapter preserves the stored grading untouched)";
/// Empty-state heading shown when no clip is selected (T2694): the
/// web inspector's `EmptyState` heading verbatim
/// (`InspectorPanel.tsx`: "Nothing selected").
pub const EMPTY_STATE_HEADING: &str = "Nothing selected";
/// Empty-state no-selection label (T2694): the legacy line the
/// empty state always showed; retained as the first line of the
/// rich empty state (the shortcuts-help tour and onboarding
/// coach marks quote it — see `crate::shortcuts_help` /
/// `crate::onboarding`).
pub const EMPTY_STATE_NO_SELECTION_LABEL: &str = "No clip selected.";
/// Empty-state guidance (T2694): tells the user how to populate
/// the inspector. Web's wording ("Select a clip, title or
/// transition to edit it here.", `InspectorPanel.tsx` `EmptyState`)
/// is adapted to the native selection model, which is a clip only
/// (`render_inspector` takes `&mut Option<ClipProps>` — there is no
/// title/transition selection to offer).
pub const EMPTY_STATE_GUIDANCE: &str =
    "Select a clip on the timeline to edit its properties here.";
/// Empty-state import step (T2694): for an empty timeline, names
/// the Media Pool's real buttons ("Import media" / "Add to
/// timeline", `crate::media_pool`) as text — `render_inspector`
/// has no app handle, so it cannot offer a working import button
/// and none is faked.
pub const EMPTY_STATE_IMPORT_STEP: &str = "No clips yet? Use \"Import media\" in the Media Pool panel, then \"Add to timeline\" on an item to place it on the Timeline, then select the clip.";
/// Empty-state shortcuts heading (T2694): web's `EmptyState` lists
/// a "KEYBOARD SHORTCUTS" block; the native label keeps the
/// file's title-case section style.
pub const EMPTY_STATE_SHORTCUTS_HEADING: &str = "Keyboard shortcuts";
/// Empty-state shortcut hints (T2694), as `(key, action)` rows in
/// the `crate::shortcuts_help::SHORTCUTS` convention: the subset
/// of web's `EmptyState` shortcut list that native handlers
/// actually implement (Space play/pause, J/K/L shuttle, B blade
/// toggle, Ctrl/Cmd+Z undo — see `crate::shortcuts_help` module
/// docs), plus `[`/`]` selection cycling, the native way to select
/// a clip without clicking. Web rows with no native handler are
/// not copied.
pub const EMPTY_STATE_SHORTCUT_HINTS: &[(&str, &str)] = &[
    ("Space", "Play / pause"),
    ("J K L", "Shuttle reverse / stop / forward"),
    ("[ / ]", "Select previous / next clip"),
    ("B", "Toggle Blade tool"),
    ("Ctrl/Cmd+Z", "Undo"),
];

/// One loudness target preset of the Loudness section's target
/// combo box (T2582): the web clip inspector's three presets
/// (`PrimaryAudioProperties.tsx` select items `-14` streaming /
/// `-16` podcast / `-23` broadcast; ids mirror the first three
/// `LOUDNESS_PRESETS` in `loudness-normalizer.ts`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoudnessTargetPreset {
    /// Stable preset id (`"streaming"` / `"podcast"` / `"broadcast"`).
    pub id: &'static str,
    /// Combo-box label, e.g. `"-14 LUFS · streaming"`.
    pub label: &'static str,
    /// Integrated-loudness target in LUFS.
    pub target_lufs: f64,
}

/// Loudness target presets offered by the Loudness section (T2582),
/// in web order: `-14` streaming, `-16` podcast, `-23` broadcast.
pub const LOUDNESS_TARGET_PRESETS: &[LoudnessTargetPreset] = &[
    LoudnessTargetPreset {
        id: "streaming",
        label: "-14 LUFS · streaming",
        target_lufs: -14.0,
    },
    LoudnessTargetPreset {
        id: "podcast",
        label: "-16 LUFS · podcast",
        target_lufs: -16.0,
    },
    LoudnessTargetPreset {
        id: "broadcast",
        label: "-23 LUFS · broadcast",
        target_lufs: -23.0,
    },
];

/// Media-id prefix marking a nest (compound) clip in the TS model: a
/// clip whose `media_id` is `compound:<sequenceId>` nests that
/// sequence (`packages/core/src/timeline/sequences.ts`). Mirrored by
/// [`nested_sequence_info`], which prefers the metadata form
/// (`metadata.compoundClipId`) exactly as TS `getCompoundClipId` does.
pub const COMPOUND_MEDIA_ID_PREFIX: &str = "compound:";

/// Clamp a scale percentage into `10..=400`.
///
/// Non-finite input falls back to the neutral `100%`.
pub fn clamp_scale_percent(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT)
    } else {
        100.0
    }
}

/// Sanitize an aspect-lock ratio (`scale_x / scale_y`): any finite,
/// strictly positive value is kept as-is; anything else (non-finite,
/// zero, or negative) falls back to the neutral [`DEFAULT_LOCK_RATIO`].
pub fn sanitize_lock_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() && ratio > 0.0 {
        ratio
    } else {
        DEFAULT_LOCK_RATIO
    }
}

/// Capture the aspect-lock ratio from current per-axis scale percents:
/// `scale_x_percent / scale_y_percent`, with both inputs clamped via
/// [`clamp_scale_percent`] first (so non-finite input reads as `100%`
/// and the divisor is never below [`MIN_SCALE_PERCENT`]).
pub fn capture_lock_ratio(scale_x_percent: f32, scale_y_percent: f32) -> f32 {
    let x = clamp_scale_percent(scale_x_percent);
    let y = clamp_scale_percent(scale_y_percent);
    sanitize_lock_ratio(x / y)
}

/// Compute the linked `(scale_x_percent, scale_y_percent)` pair for an
/// aspect-locked edit of one axis.
///
/// `locked_ratio` is `scale_x / scale_y` as captured when the lock was
/// toggled on (see [`capture_lock_ratio`]); it is sanitized via
/// [`sanitize_lock_ratio`]. The edited axis takes `edited_value`
/// (clamped via [`clamp_scale_percent`]); the other axis follows the
/// ratio — editing X: `y = x / ratio`, editing Y: `x = y * ratio` — and
/// is clamped to `10..=400` too, so at the bounds the exact ratio may
/// saturate (e.g. ratio `4` editing Y to `400%` yields `x = 400%`, not
/// `1600%`).
pub fn linked_scale(editing_x: bool, edited_value: f32, locked_ratio: f32) -> (f32, f32) {
    let ratio = sanitize_lock_ratio(locked_ratio);
    let edited = clamp_scale_percent(edited_value);
    if editing_x {
        (edited, clamp_scale_percent(edited / ratio))
    } else {
        (clamp_scale_percent(edited * ratio), edited)
    }
}

/// Clamp an opacity into `0..=1`.
///
/// Non-finite input falls back to fully opaque (`1.0`).
pub fn clamp_opacity(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_OPACITY, MAX_OPACITY)
    } else {
        MAX_OPACITY
    }
}

/// Multiplicative alpha factor for a clip's `blend_opacity`.
///
/// TS ground truth: `blendOpacity` is stored on a `0..100` scale and the
/// renderers apply `clamp(blendOpacity / 100, 0, 1)` on top of
/// `transform.opacity` (`packages/core/src/video/video-engine.ts`,
/// `packages/core/src/graphics/blend-opacity.ts`). An absent or
/// non-finite value is neutral (`1.0`), mirroring TS.
fn blend_opacity_factor(blend_opacity: Option<f64>) -> f64 {
    match blend_opacity {
        Some(value) if value.is_finite() => (value / 100.0).clamp(0.0, 1.0),
        _ => 1.0,
    }
}

/// Clamp a rotation in degrees into `-180..=180`.
///
/// Non-finite input falls back to `0.0`.
pub fn clamp_rotation_degrees(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_ROTATION_DEGREES, MAX_ROTATION_DEGREES)
    } else {
        0.0
    }
}

/// Clamp a linear volume into `0..=1`.
///
/// Non-finite input falls back to `1.0`.
pub fn clamp_volume(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_VOLUME, MAX_VOLUME)
    } else {
        MAX_VOLUME
    }
}

/// Clamp a clip start time (seconds) to `>= 0`.
///
/// Non-finite input falls back to the timeline origin
/// ([`DEFAULT_START_SEC`], `0.0`).
pub fn clamp_start_sec(value: f64) -> f64 {
    if value.is_finite() {
        value.max(DEFAULT_START_SEC)
    } else {
        DEFAULT_START_SEC
    }
}

/// Clamp a clip duration (seconds) to at least [`MIN_CLIP_DURATION_SEC`]
/// (`0.1` s, mirroring the timeline trim floor): finite values below
/// the floor — including `0.0` and negatives — clamp up to it.
///
/// Non-finite input falls back to [`DEFAULT_DURATION_SEC`].
pub fn clamp_duration_sec(value: f64) -> f64 {
    if value.is_finite() {
        value.max(MIN_CLIP_DURATION_SEC)
    } else {
        DEFAULT_DURATION_SEC
    }
}

/// Clamp a stereo pan into `-1..=1` (`-1` hard left, `1` hard right).
///
/// Non-finite input falls back to center ([`DEFAULT_PAN`], `0.0`).
pub fn clamp_pan(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_PAN, MAX_PAN)
    } else {
        DEFAULT_PAN
    }
}

/// Format a stereo pan for display: `"Center"` at (or rounding to) `0`,
/// otherwise `"L<percent>"` / `"R<percent>"` — e.g. `pan_label(-0.5)` is
/// `"L50"`, `pan_label(0.3)` is `"R30"`, `pan_label(0.0)` is `"Center"`.
///
/// The input is sanitized first (see [`clamp_pan`]): out-of-range values
/// saturate at `L100`/`R100` and non-finite input is `"Center"`. The
/// percent is `abs(pan) * 100` rounded to the nearest integer, so values
/// within half a percent of center also read `"Center"`.
pub fn pan_label(pan: f32) -> String {
    let pan = clamp_pan(pan);
    let percent = (pan.abs() * 100.0).round() as i64;
    if percent == 0 {
        "Center".to_string()
    } else if pan < 0.0 {
        format!("L{percent}")
    } else {
        format!("R{percent}")
    }
}

/// Read a clip's stereo pan from its `"pan"` audio effect (T2233).
///
/// The canonical per-clip pan form is an enabled clip audio effect
/// `{type: "pan", params: {value: -1..=1}}` — no scalar `pan` field
/// exists on [`model::Clip`]. The searched list mirrors the native
/// mixdown extractor (`extractor_clip_pan` in `audio_mixdown.rs`) and
/// the web engine: `audio_effects` when non-empty, else the legacy
/// `effects` list. The first `"pan"` effect decides, with web
/// inspector display semantics (`PrimaryAudioProperties.tsx`): a
/// disabled pan effect reads as center ([`DEFAULT_PAN`]); otherwise a
/// numeric `params["value"]` clamped via [`clamp_pan`] is returned,
/// and an absent/non-numeric/non-finite value reads as center.
pub fn clip_pan_from_model(clip: &model::Clip) -> f32 {
    let effects: &[model::Effect] = if clip.audio_effects.is_empty() {
        &clip.effects
    } else {
        &clip.audio_effects
    };
    for effect in effects {
        if effect.effect_type != "pan" {
            continue;
        }
        if !effect.enabled {
            return DEFAULT_PAN;
        }
        return match effect.params.get("value") {
            Some(serde_json::Value::Number(number)) => number
                .as_f64()
                .map_or(DEFAULT_PAN, |value| clamp_pan(value as f32)),
            _ => DEFAULT_PAN,
        };
    }
    DEFAULT_PAN
}

/// Upsert a clip's `"pan"` audio effect from a stereo pan (T2233).
///
/// The target list is the same choice as [`clip_pan_from_model`]
/// (`audio_effects` if non-empty, else legacy `effects`), except that
/// when both lists are empty the effect is created in
/// `audio_effects`. An existing `"pan"` effect in the target list
/// (any enabled state) is re-enabled with only `params["value"]` set
/// to the [`clamp_pan`]-sanitized pan — its `id`, other params,
/// `metadata`, and `extra` are preserved, mirroring the web
/// inspector's upsert-and-reenable
/// (`PrimaryAudioProperties.tsx` `effect()`); in particular a reset
/// to center keeps the effect at `value: 0` rather than removing it
/// (web never removes the pan effect on slider movement). When no
/// `"pan"` effect exists, one is appended with a fresh
/// `crate::project_io::fresh_id("effect")` id (the crate's canonical
/// effect-id mint, as used at the app effects write-back) — but only
/// for a non-center pan: a center pan with no existing effect stays
/// effect-free so an untouched clip gains no churn on save. The
/// other effects list, `surround_pan`, and `automation` are never
/// touched.
pub fn set_clip_pan(clip: &mut model::Clip, pan: f32) {
    let clamped = clamp_pan(pan);
    // Normalize -0.0 to 0.0 so a reset-to-center writes a plain `0`.
    let value = if clamped == 0.0 { 0.0 } else { clamped };
    let effects: &mut Vec<model::Effect> =
        if clip.audio_effects.is_empty() && !clip.effects.is_empty() {
            &mut clip.effects
        } else {
            &mut clip.audio_effects
        };
    if let Some(effect) = effects.iter_mut().find(|e| e.effect_type == "pan") {
        effect.enabled = true;
        effect
            .params
            .insert("value".to_string(), serde_json::json!(value as f64));
        return;
    }
    if value == DEFAULT_PAN {
        return;
    }
    let mut params = std::collections::BTreeMap::new();
    params.insert("value".to_string(), serde_json::json!(value as f64));
    effects.push(model::Effect {
        id: crate::project_io::fresh_id("effect"),
        effect_type: "pan".to_string(),
        params,
        enabled: true,
        metadata: None,
        extra: std::collections::BTreeMap::new(),
    });
}

/// Read a clip's base playback rate from `model::Clip::speed` (T2335).
///
/// Canonical model-side read for the inspector's model-backed
/// [`ClipPropsView::speed_rate`], mirroring the pan canonical read
/// ([`clip_pan_from_model`], T2233) and the app Speed window's seed
/// derivation (`speed_state_for_model_clip` in `app.rs`, T2244): the
/// stored rate with the `None` spelling read as
/// [`crate::speed::DEFAULT_RATE`], clamped via
/// [`crate::speed::clamp_rate`] (non-finite -> default, finite ->
/// `0.1..=4.0`) — exactly what `SpeedState::new` does with the same
/// stored value. Because both sides of every speed comparison pass
/// through this derivation (the view side via `clamp_rate` in
/// [`sanitize`](ClipPropsView::sanitize) / the compare sites), a
/// representation-only difference — a `None` model speed vs a seeded
/// `1.0` view rate, or an out-of-range stored rate vs its clamped
/// seed — compares clean and never churns a write:
/// [`ClipPropsView::apply_to_model_clip`] writes `Some(rate)` only
/// on a sanitized diff, and [`changed_fields`] reports
/// `"speed_rate"` only then. Ramp keys are not read here (they are
/// preview-only in this panel — see
/// [`ClipPropsView::speed_keyframes`]).
pub fn clip_speed_rate_from_model(clip: &model::Clip) -> f64 {
    crate::speed::clamp_rate(clip.speed.unwrap_or(crate::speed::DEFAULT_RATE))
}

/// Clamp stabilization smoothness into `0..=1`.
///
/// Non-finite input falls back to the neutral [`DEFAULT_SMOOTHNESS`].
pub fn clamp_smoothness(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_SMOOTHNESS, MAX_SMOOTHNESS)
    } else {
        DEFAULT_SMOOTHNESS
    }
}

/// Honest preview caveat for the stabilization section (exact
/// wording: [`STABILIZATION_STUB_NOTICE`]).
///
/// Shown as a small muted label under the stabilization controls:
/// preview doesn't apply stabilization — export does (see
/// [`STABILIZATION_UNAVAILABLE_NOTE`]). This section itself runs no
/// analysis or rendering and writes no model value; persisting an
/// edit is the caller's `apply_to_model_clip` write-back (see
/// [`StabilizationState`]). The fn/const names are retained from
/// the Phase-0 stub notice.
pub fn stabilization_stub_notice() -> &'static str {
    STABILIZATION_STUB_NOTICE
}

/// Convert a legacy web stabilization `strength` (`0..100`) to native
/// smoothness (`0..=1`): `smoothness = strength / 100`.
///
/// This is the exact mapping specified by `STABILIZATION-AUDIT.md`
/// §2.4/§6 Phase 0 (`smoothness=strength/100`, legacy `strength` default
/// `50` ⇔ smoothness default `0.5`) — the legacy `strength` semantic,
/// *not* web warp `smoothness` (a different, unrelated `0..100` value).
/// Finite input is clamped to `0..=100` before scaling; non-finite input
/// falls back to [`DEFAULT_SMOOTHNESS`].
///
/// Pure conversion only: this helper itself reads or writes no
/// `model::Clip::stabilization` value. The T1421 bridge
/// ([`stabilization_from_model_value`]) calls it explicitly, and the
/// read side is wired into `from_model_clip*` seeding via
/// [`stabilization_from_model`] (T2048); the write side is wired into
/// `apply_to_model_clip` via [`stabilization_to_model`] (T2057) —
/// see [`StabilizationState`].
pub fn smoothness_from_legacy_strength(strength: f64) -> f64 {
    if strength.is_finite() {
        strength.clamp(MIN_LEGACY_STRENGTH, MAX_LEGACY_STRENGTH) / 100.0
    } else {
        f64::from(DEFAULT_SMOOTHNESS)
    }
}

/// Convert native smoothness (`0..=1`) to a legacy web stabilization
/// `strength` (`0..100`): `strength = smoothness × 100`.
///
/// Inverse of [`smoothness_from_legacy_strength`] (the exact Phase-0
/// mapping in `STABILIZATION-AUDIT.md` §2.4/§6). Finite input is clamped
/// to `0..=1` before scaling; non-finite input falls back to
/// [`DEFAULT_LEGACY_STRENGTH`] (`50`).
///
/// Pure conversion only: like its counterpart, this helper itself
/// reads or writes no `model::Clip::stabilization` value. The T1421
/// bridge ([`stabilization_to_model_value`]) calls it explicitly; the
/// read side is wired into `from_model_clip*` seeding via
/// [`stabilization_from_model`] (T2048) and the write side into
/// `apply_to_model_clip` via [`stabilization_to_model`] (T2057) —
/// see [`StabilizationState`].
pub fn strength_from_smoothness(smoothness: f64) -> f64 {
    if smoothness.is_finite() {
        smoothness.clamp(f64::from(MIN_SMOOTHNESS), f64::from(MAX_SMOOTHNESS)) * 100.0
    } else {
        DEFAULT_LEGACY_STRENGTH
    }
}

/// Clamp a text font size into `8..=500` px.
///
/// Non-finite input falls back to [`DEFAULT_FONT_SIZE`] (`48.0`).
pub fn clamp_font_size(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
    } else {
        DEFAULT_FONT_SIZE
    }
}

/// Sanitize a text alignment string to one of the segmented-button values
/// `"left" | "center" | "right"`.
///
/// Surrounding whitespace and case are normalized first. Anything else —
/// including values the native three-button alignment control cannot
/// represent, such as `"justify"` (which `app.rs` maps to center when
/// loading a model text clip) — falls back to [`DEFAULT_ALIGN`].
pub fn sanitize_align(align: &str) -> String {
    match align.trim().to_ascii_lowercase().as_str() {
        "left" => "left".to_string(),
        "right" => "right".to_string(),
        _ => DEFAULT_ALIGN.to_string(),
    }
}

/// Sanitize a text font-family string (T2304): surrounding whitespace
/// is trimmed and case is preserved (catalog families keep their
/// file-name casing); an empty/whitespace-only value falls back to
/// [`DEFAULT_FONT_FAMILY`] (`"Inter"`, the model `TextStyle` default).
pub fn sanitize_font_family(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        DEFAULT_FONT_FAMILY.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Font-family picker options for `current` over a font catalog
/// (T2304): the deduped families of `entries`, sorted ascending, with
/// the sanitized current family guaranteed present.
///
/// - Pure: reads `entries` and `current` only, never touches the
///   filesystem ([`crate::fonts::FontEntry`] values are supplied by
///   the caller — see `ClipPropsView::font_entries`).
/// - Dedupe is by exact (trimmed) family string: a catalog lists one
///   entry per font file, so one family repeats across styles
///   (Regular/Bold/...), but the text model stores a plain family
///   string, so the picker offers each family once. Blank families
///   are skipped (the catalog never emits one; defensive only).
/// - Sort is ascending case-sensitive `String` order, matching
///   [`crate::fonts::enumerate_fonts_in`]'s family ordering.
/// - `current` is sanitized first (see [`sanitize_font_family`], so
///   blank reads as [`DEFAULT_FONT_FAMILY`]); when it is missing from
///   the deduped catalog (e.g. a user font since deleted) it is
///   pinned as the first option, ahead of the sorted families, so
///   the selection is always represented and never silently changes.
///   When it is present the list is purely sorted. An empty catalog
///   therefore yields exactly the sanitized current family.
pub fn font_family_options(
    current: &str,
    entries: &[crate::fonts::FontEntry],
) -> Vec<String> {
    let current = sanitize_font_family(current);
    let mut families: Vec<String> = Vec::new();
    for entry in entries {
        let family = entry.family.trim();
        if !family.is_empty() && !families.iter().any(|known| known == family) {
            families.push(family.to_string());
        }
    }
    families.sort();
    if !families.iter().any(|known| known == &current) {
        families.insert(0, current);
    }
    families
}

/// Clamp one RGBA channel into `0..=1`; non-finite input falls back to
/// `fallback` (0 for color channels, 1 for alpha — see
/// [`clamp_rgba`]).
fn clamp_color_channel(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        fallback
    }
}

/// Sanitize an RGBA color (`0..=1` per channel): every channel is clamped
/// into range, with non-finite color channels falling back to `0.0` and a
/// non-finite alpha falling back to opaque (`1.0`).
fn clamp_rgba(rgba: [f32; 4]) -> [f32; 4] {
    [
        clamp_color_channel(rgba[0], 0.0),
        clamp_color_channel(rgba[1], 0.0),
        clamp_color_channel(rgba[2], 0.0),
        clamp_color_channel(rgba[3], 1.0),
    ]
}

/// Absolute tolerance for numeric-draft dirty checks
/// ([`draft_is_dirty`]) and multi-clip merge equality
/// ([`merged_scalar`] / [`merged_volume_db`]): two values within
/// `1e-9` of each other count as equal.
pub const NUMERIC_EQUALITY_EPSILON: f64 = 1e-9;

/// Sanitize a scalar for numeric-draft use: finite values are kept
/// verbatim except `-0.0`, which is normalised to `0.0`; non-finite
/// values (`NaN`, `±inf`) fall back to `0.0`. This mirrors the web
/// draft hook (`useNumericDraft`: a non-finite current value reads as
/// `0`).
fn sanitize_numeric_draft_value(value: f64) -> f64 {
    if value.is_finite() {
        if value == 0.0 {
            0.0
        } else {
            value
        }
    } else {
        0.0
    }
}

/// Format a value for a numeric draft's text: the trimmed `Display`
/// form (`{value}`), which never emits trailing zeros or a bare
/// decimal point (`2.0` -> `"2"`, `2.5` -> `"2.5"`, `100.0` -> `"100"`)
/// and round-trips through `f64` parsing at full precision (no fixed
/// decimal-place rounding, unlike the percent/degree widget labels in
/// this file). Non-finite input and `-0.0` read as `"0"` (see
/// [`sanitize_numeric_draft_value`]).
fn format_numeric_draft_value(value: f64) -> String {
    let value = sanitize_numeric_draft_value(value);
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

/// Parse numeric-draft text: surrounding whitespace is ignored, then
/// the remainder must parse as a finite `f64` (`"NaN"`, `"inf"`, and
/// overflow such as `"1e400"` parse non-finite and are rejected).
/// Empty/whitespace-only and otherwise unparseable text yields `None`.
/// A parsed `-0.0` is normalised to `0.0`.
fn parse_numeric_draft_text(text: &str) -> Option<f64> {
    let parsed = text.trim().parse::<f64>().ok()?;
    if parsed.is_finite() {
        Some(sanitize_numeric_draft_value(parsed))
    } else {
        None
    }
}

/// In-progress numeric-field text plus its last committed value
/// (T1831), mirroring the web inspector's `useNumericDraft` draft
/// state without any egui dependency: a widget binds its text entry
/// to [`text`](Self::text), calls [`draft_commit`] when editing
/// finishes, and uses [`draft_is_dirty`] to tell whether the text
/// still differs from the current value.
#[derive(Clone, Debug, PartialEq)]
pub struct NumericDraft {
    /// The text being edited, verbatim (may be incomplete or
    /// unparseable while typing, e.g. `""`, `"-"`, `"1."`).
    pub text: String,
    /// The last committed (successfully parsed or fallback) value,
    /// sanitized via [`sanitize_numeric_draft_value`] when set through
    /// [`draft_from_value`] / [`draft_commit`].
    pub committed: f64,
}

/// Start a numeric draft from a current value: `committed` is the
/// sanitized value (non-finite -> `0.0`, `-0.0` -> `0.0`; see
/// [`sanitize_numeric_draft_value`]) and `text` is its trimmed
/// formatting (see [`format_numeric_draft_value`]), so a fresh draft
/// is never dirty against its own value (see [`draft_is_dirty`]).
pub fn draft_from_value(value: f64) -> NumericDraft {
    let committed = sanitize_numeric_draft_value(value);
    NumericDraft {
        text: format_numeric_draft_value(committed),
        committed,
    }
}

/// Commit a numeric draft's text, returning the committed value.
///
/// On success (the trimmed text parses as a finite `f64`; see
/// [`parse_numeric_draft_text`]) `committed` becomes the parsed value
/// and is returned; `text` is left exactly as typed (whitespace,
/// sign, and trailing zeros included) — reformatting the field after
/// a successful commit is the caller's choice.
///
/// On failure (empty/whitespace-only, unparseable, or non-finite text
/// such as `"NaN"`/`"inf"`/overflow) the draft resets to `fallback`:
/// `committed` becomes the sanitized fallback (a non-finite fallback
/// reads as `0.0`, `-0.0` as `0.0`), `text` is reset to the fallback's
/// trimmed formatting, and the fallback is returned. Callers thus
/// always store a finite value and never display stale invalid text.
pub fn draft_commit(draft: &mut NumericDraft, fallback: f64) -> f64 {
    if let Some(parsed) = parse_numeric_draft_text(&draft.text) {
        draft.committed = parsed;
        return parsed;
    }
    let fallback = sanitize_numeric_draft_value(fallback);
    draft.committed = fallback;
    draft.text = format_numeric_draft_value(fallback);
    fallback
}

/// Whether a numeric draft's text differs from `current`.
///
/// If the trimmed text parses as a finite `f64` (see
/// [`parse_numeric_draft_text`]), the draft is dirty when the parsed
/// value differs from `current` by more than
/// [`NUMERIC_EQUALITY_EPSILON`] (`1e-9`); a non-finite `current`
/// always counts as dirty against a finite parsed value. If the text
/// does not parse (empty, unparseable, or non-finite such as `"NaN"`),
/// the draft is dirty exactly when the trimmed text is non-empty —
/// a cleared/blank field is *not* dirty (committing it falls back via
/// [`draft_commit`]). The draft's
/// [`committed`](NumericDraft::committed) value is not consulted;
/// only `text` vs `current` decides.
pub fn draft_is_dirty(draft: &NumericDraft, current: f64) -> bool {
    match parse_numeric_draft_text(&draft.text) {
        Some(parsed) => {
            !current.is_finite() || (parsed - current).abs() > NUMERIC_EQUALITY_EPSILON
        }
        None => !draft.text.trim().is_empty(),
    }
}

/// Merge a multi-clip scalar edit (T1831, future multi-select): the
/// shared value to show/edit when every selected clip agrees, or
/// `None` for "mixed" (the caller shows a mixed/blank field).
///
/// - Empty input yields `None` (nothing selected, nothing to show).
/// - If every value is within [`NUMERIC_EQUALITY_EPSILON`] (`1e-9`) of
///   the *first* value (compared against the first, not chained
///   pairwise, so `[0, 0.9e-9, 1.8e-9]` is mixed), returns
///   `Some(first)` sanitized only by `-0.0` normalisation — never an
///   average, and with no range clamp (this is a generic scalar;
///   per-field clamps stay with the caller).
/// - Any non-finite entry (`NaN`/`±inf`, even a single value or
///   repeated infinities) yields `None`: a non-finite scalar is not a
///   usable unanimous value and is reported mixed rather than
///   propagated.
pub fn merged_scalar(values: &[f64]) -> Option<f64> {
    let first = *values.first()?;
    if !values.iter().all(|value| value.is_finite()) {
        return None;
    }
    if values
        .iter()
        .all(|value| (value - first).abs() <= NUMERIC_EQUALITY_EPSILON)
    {
        Some(sanitize_numeric_draft_value(first))
    } else {
        None
    }
}

/// Merge a multi-clip volume edit in decibels (T1831): the
/// [`merged_scalar`] rule for `f32` dB values — empty -> `None`, all
/// values within `1e-9` (as `f32`, [`NUMERIC_EQUALITY_EPSILON`]) of
/// the first -> `Some(first)` with `-0.0` normalised to `0.0`, any
/// mixed values -> `None`, and any non-finite entry -> `None`
/// (documented exactly as in [`merged_scalar`]).
///
/// No range clamp and no linear/decibel conversion are applied: the
/// caller passes dB values already sanitized for its domain (e.g. the
/// mixer's `-60..=12` stored-fader clamp), and this helper only
/// decides unanimity.
pub fn merged_volume_db(values: &[f32]) -> Option<f32> {
    let first = *values.first()?;
    if !values.iter().all(|value| value.is_finite()) {
        return None;
    }
    let tolerance = NUMERIC_EQUALITY_EPSILON as f32;
    if values.iter().all(|value| (value - first).abs() <= tolerance) {
        Some(if first == 0.0 { 0.0 } else { first })
    } else {
        None
    }
}

/// Multi-clip snapshot merges (T2709, migration 3.5.1 remainder):
/// pure unanimity helpers for the per-clip snapshot fields of
/// [`ClipPropsView`] (`transition` / `multicam` / `crop` / `loudness`
/// / `masks` / `greenscreen` / `blend` / `anchor` / `warp` /
/// `hsl_sectors` (T2784)), used by
/// the app host to build the multi-selection seed view instead of
/// blanket-clearing every snapshot to `None` (which hid unanimous
/// sections) or leaking the first clip's snapshot (which showed
/// first-clip masking / green-screen / loudness values as if they
/// were shared).
///
/// Web parity (read-first, `MultiClipInspector.tsx`): the web
/// multi inspector renders *no* crop / masking / green-screen /
/// blending / anchor / warp / loudness / transition / multicam
/// section at all — only Essential Sound + Audio Channels (when
/// any selected clip has audio), Batch Transform, Batch Text,
/// Batch Effects, Selection Actions and, for >= 2 timeline clips,
/// Compound Clip. Its mixed handling for the transform scalars it
/// does show is an *average* plus a `"Mixed"` badge
/// (`hasMixedValues`, tolerance `1e-3` against the first value),
/// never a hidden section. The native multi contract (T2540,
/// pre-existing) differs deliberately: mixed scalars clear to the
/// neutral default and a stored baseline keeps untouched cleared
/// fields from writing back. Within that contract these helpers
/// add the snapshot analogue: a snapshot section in multi mode
/// shows only a value *every* selected clip shares (the first
/// view's sanitized snapshot — never an average, the
/// [`merged_scalar`] rule); a mixed snapshot clears to `None`,
/// which hides the section and disables its tab in
/// [`render_inspector`] (crop / masking / green-screen / blending
/// are `is_visual() && is_some()`, warp is `is_video() && is_some()`,
/// loudness is `has_audio() && is_some()`, multicam is `is_some()`;
/// the Transition section is kind-gated instead, see
/// [`merge_transition`]). The single exception is masking, whose
/// mixed result is the unresolved placeholder (see
/// [`merge_mask_props`]).
///
/// Shared rules: every helper is pure (reads `views` only);
/// comparisons run on sanitized clones (each snapshot's own
/// `sanitize_*_props`); a `None` member snapshot counts as mixed
/// (presence must be unanimous too); an unresolved member
/// (`resolved == false`) counts as mixed wherever the snapshot
/// carries a `resolved` flag — an unseeded placeholder never
/// fabricates a resolved merged value (the T2505 unresolved
/// rule, as in every `*_props_differ_from_*` fn). Empty input
/// merges to `None` everywhere (masking: see its doc). The app
/// host's `merge_inspector_seed_views` call sites and the
/// doc updates they need are STOP-reported with this slice —
/// this module only provides the helpers.
fn unanimous_snapshot<T: Clone + PartialEq>(values: Vec<Option<T>>) -> Option<T> {
    let first = values.first()?.clone()?;
    if values.iter().all(|value| value.as_ref() == Some(&first)) {
        Some(first)
    } else {
        None
    }
}

/// Merge one optional measured readout (T2709, the loudness
/// helper's per-field rule): `Some(None)` when every entry is
/// `None` (unanimously unmeasured), `Some(Some(first))` when
/// every entry is `Some` and [`merged_scalar`] agrees, and
/// `None` (mixed) for empty input, mixed presence, or mixed
/// values. Pure.
fn merge_optional_scalar(values: &[Option<f64>]) -> Option<Option<f64>> {
    match values.first()? {
        None => values.iter().all(|value| value.is_none()).then_some(None),
        Some(_) => {
            let mut present = Vec::with_capacity(values.len());
            for value in values {
                present.push((*value)?);
            }
            merged_scalar(&present).map(Some)
        }
    }
}

/// Merge the Transition snapshot pair's cut (T2709): `Some` the
/// first view's per-kind-sanitized [`crate::transitions::CutTransition`]
/// when every view carries one and all sanitized cuts compare
/// equal (kind + duration + alignment + `params`, exact `==` —
/// the compare the app host's apply-time diff uses against the
/// stored cut), else `None` (any absent or mixed cut).
///
/// Gating note: unlike the other snapshots the Transition section
/// is *not* `is_some()`-gated in [`render_inspector`] (it renders
/// for Video/Audio kinds either way), so `None` here shows the
/// section's unseeded placeholder (`"No transition selected"`,
/// cut-0 draft) rather than hiding it — exactly the pre-T2709
/// multi behaviour for the mixed case. A unanimous cut shows its
/// real values at the placeholder `"Cut 1"` label unless
/// [`merge_transition_cut_index`] also kept the index: the cuts
/// after different clips are different cuts, so a mixed index
/// clears, and the section's copy-back then records the
/// placeholder cut `0`. Multi-mode apply does not persist the
/// Transition snapshot (see the app-side STOP report), so that
/// placeholder index can never write. Pure.
pub fn merge_transition(views: &[ClipPropsView]) -> Option<crate::transitions::CutTransition> {
    unanimous_snapshot(
        views
            .iter()
            .map(|view| {
                view.transition.as_ref().map(|cut| {
                    let mut clean = cut.clone();
                    clean.sanitize_per_kind();
                    clean
                })
            })
            .collect(),
    )
}

/// Merge the Transition snapshot's cut index (T2709): `Some(i)`
/// only when every view carries `Some(i)` for the same `i`, else
/// `None` (any absent or differing index). Pair with
/// [`merge_transition`]; an index kept without a unanimous cut
/// would name a cut the merged view does not show, so the app
/// host clears the index whenever the merged cut is `None`.
/// Pure.
pub fn merge_transition_cut_index(views: &[ClipPropsView]) -> Option<usize> {
    unanimous_snapshot(
        views
            .iter()
            .map(|view| view.transition_cut_index)
            .collect(),
    )
}

/// Merge the Multicam snapshot (T2709): `Some` the first view's
/// sanitized [`MulticamProps`] when every view carries one and
/// all sanitized snapshots compare equal (source id/name, active
/// angle id, angle rows including `is_active` and offsets, audio
/// mode, and `resolved` — exact `==` after
/// [`sanitize_multicam_props`], which also re-derives each row's
/// `is_active` from the active angle id), else `None`. A blank
/// (after trimming) source id counts as absent, mirroring
/// `sanitize_multicam_view`'s drop rule in
/// [`ClipPropsView::sanitize`].
///
/// Honest scope: equal snapshots require the same *active* angle,
/// so the common multi-angle selection (clips of one source at
/// different angles) merges to `None` and the section hides —
/// the merged view cannot name several active angles at once,
/// and a source-level partial merge (shared angles/audio with a
/// dropped active marker) would misrepresent the rows the
/// section edits. Unanimous *unresolved* tag-only snapshots do
/// merge (same source + same active angle, no angles seeded):
/// the section then shows its unavailable note, as single-clip
/// does. `None` hides the Multicam section and its tab. Pure.
pub fn merge_multicam_props(views: &[ClipPropsView]) -> Option<MulticamProps> {
    unanimous_snapshot(
        views
            .iter()
            .map(|view| {
                view.multicam.as_ref().and_then(|props| {
                    let mut clean = props.clone();
                    sanitize_multicam_props(&mut clean);
                    if clean.source_id.is_empty() {
                        None
                    } else {
                        Some(clean)
                    }
                })
            })
            .collect(),
    )
}

/// Merge the Crop snapshot (T2709): `Some` the first view's
/// sanitized [`CropProps`] ([`resolved`](CropProps::resolved)
/// `true`) when every view carries a resolved snapshot and all
/// sanitized rects compare equal (exact `==` on the sanitized
/// rects — the [`crop_props_differ_from_model`] compare), else
/// `None`. An identity rect is a real unanimous value here (it
/// merges to `Some`), exactly as it seeds single-clip. `None`
/// hides the Crop section and its tab. Pure.
pub fn merge_crop_props(views: &[ClipPropsView]) -> Option<CropProps> {
    unanimous_snapshot(
        views
            .iter()
            .map(|view| {
                view.crop
                    .as_ref()
                    .filter(|crop| crop.resolved)
                    .map(|crop| {
                        let mut clean = crop.clone();
                        sanitize_crop_props(&mut clean);
                        clean
                    })
            })
            .collect(),
    )
}

/// Merge the Loudness snapshot (T2709): `Some` a sanitized
/// [`LoudnessProps`] built field-wise unanimously when every
/// view carries a snapshot — target LUFS via [`merged_scalar`]
/// over the sanitized targets, `custom_target` all-equal, and
/// each measured readout ([`integrated_lufs`](LoudnessProps::integrated_lufs)
/// / true peak / loudness range) via [`merge_optional_scalar`]
/// (unanimously unmeasured stays `None`; mixed presence or
/// values clears the whole snapshot) — else `None`. The
/// one-shot `measure_requested` / `normalize_requested` flags
/// never propagate from a member view (they are per-view
/// requests, cleared in the merge like the app host's
/// speed-ramp clear), so a merged snapshot that is otherwise
/// unanimous always carries both flags `false`. `None` hides
/// the Loudness section and its tab. Pure.
pub fn merge_loudness_props(views: &[ClipPropsView]) -> Option<LoudnessProps> {
    let mut cleaned = Vec::with_capacity(views.len());
    for view in views {
        let mut props = view.loudness.as_ref()?.clone();
        sanitize_loudness_props(&mut props);
        cleaned.push(props);
    }
    let target_lufs = merged_scalar(
        &cleaned
            .iter()
            .map(|props| props.target_lufs)
            .collect::<Vec<f64>>(),
    )?;
    let custom_target = cleaned.first()?.custom_target;
    if !cleaned.iter().all(|props| props.custom_target == custom_target) {
        return None;
    }
    let integrated_lufs = merge_optional_scalar(
        &cleaned
            .iter()
            .map(|props| props.integrated_lufs)
            .collect::<Vec<Option<f64>>>(),
    )?;
    let true_peak_dbtp = merge_optional_scalar(
        &cleaned
            .iter()
            .map(|props| props.true_peak_dbtp)
            .collect::<Vec<Option<f64>>>(),
    )?;
    let loudness_range_lu = merge_optional_scalar(
        &cleaned
            .iter()
            .map(|props| props.loudness_range_lu)
            .collect::<Vec<Option<f64>>>(),
    )?;
    let mut merged = LoudnessProps {
        integrated_lufs,
        true_peak_dbtp,
        loudness_range_lu,
        target_lufs,
        custom_target,
        measure_requested: false,
        normalize_requested: false,
    };
    merged.sanitize();
    Some(merged)
}

/// Merge the Masking snapshot (T2709): masks are per-clip
/// project-level lists, so unanimity means *identical lists* —
/// `Some` the first view's sanitized [`MaskProps`] when every
/// view carries a resolved snapshot and all sanitized entry
/// lists compare equal (exact `==` on the sanitized
/// [`MaskEntryProps`] vecs, entry order included — combine modes
/// are positional; the same sanitized-list compare
/// [`mask_props_differ_from_typed_masks`] runs against the
/// stored carrier). Every other non-empty case — mixed lists,
/// mixed presence, or any unresolved member — merges to
/// `Some(`[`MaskProps::unresolved`](MaskProps::unresolved)`)`,
/// the honest placeholder the section already renders for
/// unseeded masks (unavailable note, no readout, and neither
/// mask differ ever writes it). Masking is the one
/// [`Option`] snapshot whose mixed result is `Some`: `None`
/// (returned only for empty input) would hide the section and
/// disable its tab, claiming the selection has no masking state
/// at all, where the unresolved placeholder states the true
/// fact — masks exist per clip but were not merged. Pure.
pub fn merge_mask_props(views: &[ClipPropsView]) -> Option<MaskProps> {
    if views.is_empty() {
        return None;
    }
    let cleaned: Vec<Option<MaskProps>> = views
        .iter()
        .map(|view| {
            view.masks.as_ref().map(|props| {
                let mut clean = props.clone();
                sanitize_mask_props(&mut clean);
                clean
            })
        })
        .collect();
    match unanimous_snapshot(cleaned) {
        Some(first) if first.resolved => Some(first),
        _ => Some(MaskProps::unresolved()),
    }
}

/// Merge the Green Screen snapshot (T2709): `Some` the first
/// view's sanitized [`GreenScreenProps`] when every view carries
/// a resolved snapshot and all canonical model spellings compare
/// equal — [`GreenScreenProps::to_model_chroma_key_option`]
/// equality, the [`greenscreen_props_differ_from_model`]
/// compare — else `None`. Canonical semantics carry over
/// deliberately: two *disabled* snapshots merge even when their
/// (hidden, uneditable-while-disabled) colours/thresholds
/// differ, because disabled converts to `None` on both sides and
/// the differ treats those fields as don't-care while disabled;
/// an enabled-vs-disabled pair never merges. `None` hides the
/// Green Screen section and its tab. Pure.
pub fn merge_greenscreen_props(views: &[ClipPropsView]) -> Option<GreenScreenProps> {
    let cleaned: Vec<Option<GreenScreenProps>> = views
        .iter()
        .map(|view| {
            view.greenscreen
                .as_ref()
                .filter(|props| props.resolved)
                .map(|props| {
                    let mut clean = props.clone();
                    sanitize_greenscreen_props(&mut clean);
                    clean
                })
        })
        .collect();
    let first = cleaned.first()?.clone()?;
    let canonical = first.to_model_chroma_key_option();
    if cleaned.iter().all(|props| {
        props.as_ref().map(|p| p.to_model_chroma_key_option())
            == Some(canonical.clone())
    }) {
        Some(first)
    } else {
        None
    }
}

/// Merge the Blending snapshot (T2709): `Some` the first view's
/// sanitized [`BlendProps`] when every view carries a resolved
/// snapshot and all canonical model spellings compare equal —
/// the ([`to_model_blend_mode_option`](BlendProps::to_model_blend_mode_option),
/// [`to_model_blend_opacity_option`](BlendProps::to_model_blend_opacity_option))
/// pair, the [`blend_props_differ_from_model`] compare — else
/// `None`. Canonical semantics carry over: Normal mode compares
/// through its absent spelling, so Normal-at-80 against
/// Normal-at-100 still mixes (the opacity options differ) even
/// though the slider is hidden in Normal. `None` hides the
/// Blending section and its tab. Pure.
pub fn merge_blend_props(views: &[ClipPropsView]) -> Option<BlendProps> {
    let cleaned: Vec<Option<BlendProps>> = views
        .iter()
        .map(|view| {
            view.blend
                .as_ref()
                .filter(|props| props.resolved)
                .map(|props| {
                    let mut clean = props.clone();
                    sanitize_blend_props(&mut clean);
                    clean
                })
        })
        .collect();
    let first = cleaned.first()?.clone()?;
    let canonical = (
        first.to_model_blend_mode_option(),
        first.to_model_blend_opacity_option(),
    );
    if cleaned.iter().all(|props| {
        props.as_ref().map(|p| {
            (
                p.to_model_blend_mode_option(),
                p.to_model_blend_opacity_option(),
            )
        }) == Some(canonical.clone())
    }) {
        Some(first)
    } else {
        None
    }
}

/// Merge the Anchor snapshot (T2709): `Some` an
/// [`AnchorProps`] with each fraction merged via
/// [`merged_scalar`] over the sanitized fractions (the multi
/// scalar rule the app host applies to the other transform
/// fields) and [`resolved`](AnchorProps::resolved) `true`, when
/// every view carries a resolved snapshot and both axes agree;
/// `None` when any view is absent/unresolved or either axis
/// mixes. The Anchor rows live inside the (always-rendered for
/// visual kinds) Transform section, so `None` hides the rows,
/// not the section. Pure.
pub fn merge_anchor_props(views: &[ClipPropsView]) -> Option<AnchorProps> {
    let mut cleaned = Vec::with_capacity(views.len());
    for view in views {
        let anchor = view.anchor.as_ref().filter(|anchor| anchor.resolved)?;
        let mut clean = anchor.clone();
        sanitize_anchor_props(&mut clean);
        cleaned.push(clean);
    }
    let x = merged_scalar(
        &cleaned
            .iter()
            .map(|anchor| f64::from(anchor.x))
            .collect::<Vec<f64>>(),
    )?;
    let y = merged_scalar(
        &cleaned
            .iter()
            .map(|anchor| f64::from(anchor.y))
            .collect::<Vec<f64>>(),
    )?;
    let mut merged = AnchorProps {
        x: x as f32,
        y: y as f32,
        resolved: true,
    };
    merged.sanitize();
    Some(merged)
}

/// Merge the Warp Stabilizer snapshot (T2709): `Some` the first
/// view's sanitized [`WarpProps`] when every view carries a
/// resolved snapshot and all sanitized snapshots compare equal
/// (settings enums + percents + `settings_present` + analysis
/// readout, exact `==` after [`sanitize_warp_props`] — the
/// [`warp_props_differ_from_model`] compare), else `None`. The
/// section is read-only, so a merged snapshot only ever changes
/// what the readout shows, never what would be written. `None`
/// hides the Warp Stabilizer section and its tab. Pure.
pub fn merge_warp_props(views: &[ClipPropsView]) -> Option<WarpProps> {
    unanimous_snapshot(
        views
            .iter()
            .map(|view| {
                view.warp
                    .as_ref()
                    .filter(|props| props.resolved)
                    .map(|props| {
                        let mut clean = props.clone();
                        sanitize_warp_props(&mut clean);
                        clean
                    })
            })
            .collect(),
    )
}

/// Merge the HSL-by-color sector snapshot (T2784, the T2709
/// unanimity pattern): `Some` the first view's sanitized
/// [`crate::color::HslSectors`] when every view carries a
/// snapshot and all sanitized sector arrays compare equal
/// (exact `==` after [`sanitize_hsl_sectors_props`] — the
/// [`hsl_sectors_differ_from_model`] compare), else `None`.
/// There is no `resolved` flag to gate on (every seeded
/// snapshot is resolved; see [`ClipPropsView::hsl_sectors`]),
/// so presence must simply be unanimous: a mixed presence or
/// mixed sectors clears to `None`, which hides the Color
/// section in [`render_inspector`]. An identity snapshot is a
/// real unanimous value here (it merges to `Some(identity)`),
/// exactly as it seeds single-clip. Pure.
///
/// App wiring (STOP-reported, `app.rs`
/// `merge_inspector_seed_views`): either assign
/// `merged.hsl_sectors = inspector::merge_hsl_sectors(views);`
/// beside the other `merged.*` snapshot merges (after
/// `merged.warp = ...`), or clear unconditionally with
/// `merged.hsl_sectors = None;` beside the speed-ramp clear —
/// until one of those lands, a merged multi view keeps the
/// first view's clone untouched.
pub fn merge_hsl_sectors(views: &[ClipPropsView]) -> Option<crate::color::HslSectors> {
    unanimous_snapshot(
        views
            .iter()
            .map(|view| {
                view.hsl_sectors.as_ref().map(|sectors| {
                    let mut clean = *sectors;
                    sanitize_hsl_sectors_props(&mut clean);
                    clean
                })
            })
            .collect(),
    )
}

/// Kind of clip shown in the inspector; gates the kind-specific controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipKind {
    Video,
    Audio,
    Image,
    Text,
}

impl ClipKind {
    /// Whether this kind is an audio clip (kind identity; see
    /// [`has_audio`](Self::has_audio) for the audio-section gate).
    pub fn is_audio(self) -> bool {
        matches!(self, Self::Audio)
    }

    /// Whether this kind can carry audible audio (shows the Audio
    /// section): audio clips, and video clips, whose sound rides on the
    /// same unified `model::Clip` (its `volume` field). Image and text
    /// clips carry no audio and do not show the section.
    pub fn has_audio(self) -> bool {
        matches!(self, Self::Audio | Self::Video)
    }

    /// Whether this kind is motion video (shows the stabilization section).
    pub fn is_video(self) -> bool {
        matches!(self, Self::Video)
    }

    /// Whether this kind carries editable text content.
    pub fn is_text(self) -> bool {
        matches!(self, Self::Text)
    }

    /// Whether this kind is positioned/scaled on the canvas.
    pub fn is_visual(self) -> bool {
        !self.is_audio()
    }

    /// Human-readable label for display in the panel.
    pub fn label(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Image => "Image",
            Self::Text => "Text",
        }
    }
}

/// Resolve a clip kind from the referenced media item's type
/// (`Clip.media_id` -> `MediaItem.media_type` context).
impl From<model::MediaType> for ClipKind {
    fn from(media_type: model::MediaType) -> Self {
        match media_type {
            model::MediaType::Video => Self::Video,
            model::MediaType::Audio => Self::Audio,
            model::MediaType::Image => Self::Image,
        }
    }
}

/// Resolve a clip kind from the owning track's type (track context).
///
/// `TrackType::Graphics` (shape/SVG/sticker clips) has no dedicated
/// inspector kind; it maps to [`ClipKind::Image`] as the closest visual,
/// non-text kind.
impl From<model::TrackType> for ClipKind {
    fn from(track_type: model::TrackType) -> Self {
        match track_type {
            model::TrackType::Video => Self::Video,
            model::TrackType::Audio => Self::Audio,
            model::TrackType::Image => Self::Image,
            model::TrackType::Text => Self::Text,
            model::TrackType::Graphics => Self::Image,
        }
    }
}

/// Essential Sound audio type (T2825, migration 3.5.11 slice C-tag):
/// the web `AudioType` union (`packages/core/src/types/timeline.ts:267`,
/// `AUDIO_TYPES` `:269` — `"dialogue" | "music" | "sfx" | "ambience"`),
/// plus the untagged state. Stored on the model clip as
/// `model::Clip::audio_type: Option<String>` (web `audioType`,
/// `types/timeline.ts:470`).
///
/// `"effects"` is deliberately not a variant: it is a *track role*
/// spelling (web `ROLE_TO_TYPE` maps role `"effects"` to type
/// `"sfx"`, `packages/core/src/audio/essential-sound.ts:54-59`),
/// never a clip-tag spelling, so it does not parse as a tag here
/// (track-role inference needs track context `from_model_clip*`
/// never receives and is a later slice).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioTypeKind {
    /// Untagged: the absent model spelling (`audio_type == None`).
    None,
    /// `"dialogue"`.
    Dialogue,
    /// `"music"`.
    Music,
    /// `"sfx"` (web display label `"SFX"`).
    Sfx,
    /// `"ambience"`.
    Ambience,
}

impl Default for AudioTypeKind {
    /// The untagged state.
    fn default() -> Self {
        Self::None
    }
}

impl AudioTypeKind {
    /// Every kind, untagged first, then the web `AUDIO_TYPES`
    /// declaration order (`timeline.ts:269`).
    pub const ALL: &'static [AudioTypeKind; 5] = &[
        Self::None,
        Self::Dialogue,
        Self::Music,
        Self::Sfx,
        Self::Ambience,
    ];

    /// The stored web/model spelling, or `None` for the untagged
    /// kind (the model stores an absent `audio_type` instead of a
    /// spelling for it, `skip_serializing_if = "Option::is_none"`).
    pub fn web_str(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Dialogue => Some("dialogue"),
            Self::Music => Some("music"),
            Self::Sfx => Some("sfx"),
            Self::Ambience => Some("ambience"),
        }
    }

    /// Parse a stored web spelling exactly (web `isAudioType`,
    /// `essential-sound.ts:61-62`: exact membership, no case
    /// folding or trimming); anything else — including `"effects"`,
    /// `""`, and `"Dialogue"` — is `None`.
    pub fn from_web_str(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|kind| kind.web_str() == Some(value))
    }

    /// Display label (web `AUDIO_TYPE_LABELS`,
    /// `essential-sound.ts:32-37`, verbatim; the untagged kind has
    /// no web label and reads `"None"`).
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Dialogue => "Dialogue",
            Self::Music => "Music",
            Self::Sfx => "SFX",
            Self::Ambience => "Ambience",
        }
    }

    /// The model spelling: `Some(web_str)` for a tagged kind, or
    /// `None` for [`None`](Self::None) — so callers store an absent
    /// `Clip::audio_type` for untagged. Pure conversion; callers
    /// must gate the write on [`audio_type_differs_from_model`] so
    /// an unknown stored spelling (canonicalized to untagged on
    /// both sides) is never churned by an unrelated apply.
    pub fn to_model_option(self) -> Option<String> {
        self.web_str().map(str::to_string)
    }
}

/// Sanitize an [`AudioTypeKind`] (T2825): the enum is valid by
/// construction (invalid states are unrepresentable, the blend-mode
/// precedent), so this is the identity — named so
/// [`ClipPropsView::sanitize`] has an explicit step for the field
/// like every other snapshot.
pub fn sanitize_audio_type_kind(kind: AudioTypeKind) -> AudioTypeKind {
    match kind {
        AudioTypeKind::None
        | AudioTypeKind::Dialogue
        | AudioTypeKind::Music
        | AudioTypeKind::Sfx
        | AudioTypeKind::Ambience => kind,
    }
}

/// Read a clip's Essential Sound tag from its stored model
/// spelling (T2825): a recognised web spelling maps to its
/// [`AudioTypeKind`]; `None`, `""`, or any unknown spelling
/// (including the track-role `"effects"`) reads leniently as
/// [`AudioTypeKind::None`] — web's `isAudioType` fallback without
/// the track-role inference this slice does not do. Pure.
pub fn audio_type_kind_from_model_str(value: Option<&str>) -> AudioTypeKind {
    value
        .and_then(AudioTypeKind::from_web_str)
        .unwrap_or(AudioTypeKind::None)
}

/// Essential Sound tag seeded from a model clip (T2825) — the
/// seeding entry point for `from_model_clip*`: reads only
/// `clip.audio_type` leniently (see
/// [`audio_type_kind_from_model_str`]), so an untouched seeded view
/// converts back to the canonical model spelling (absent for
/// [`AudioTypeKind::None`]). Pure.
pub fn audio_type_kind_from_model_clip(clip: &model::Clip) -> AudioTypeKind {
    audio_type_kind_from_model_str(clip.audio_type.as_deref())
}

/// Whether an Essential Sound tag differs from the model clip's
/// (T2825) — the differ gate for
/// [`ClipPropsView::apply_to_model_clip`] and both `changed_fields`
/// lists: both sides canonicalize through
/// [`AudioTypeKind::to_model_option`] (the view kind's own, and the
/// seeded kind's via [`audio_type_kind_from_model_clip`]), so a
/// representation-only difference never materializes a write — an
/// unknown stored spelling seeds untagged and compares equal to an
/// untagged view, preserving the stored bytes untouched until the
/// user picks a real tag (the T2335 speed / T2624 blend canonical
/// compare). Pure: reads both inputs only.
pub fn audio_type_differs_from_model(kind: AudioTypeKind, clip: &model::Clip) -> bool {
    sanitize_audio_type_kind(kind).to_model_option()
        != audio_type_kind_from_model_clip(clip).to_model_option()
}

/// Stabilization settings for a clip, as shown in the inspector.
///
/// View state: mutating this struct runs no analysis or rendering
/// processing itself — stabilization is applied at export when
/// enabled, not in preview (see [`STABILIZATION_UNAVAILABLE_NOTE`]
/// and [`stabilization_stub_notice`]). `model::Clip::stabilization`
/// is still an untyped `Option<Value>` ("not yet ported" in
/// `model.rs`).
///
/// Phase-0 note (updated by T1421, read-wired by T2048, write-wired
/// by T2057): the [`ClipPropsView`] adapters are wired both ways —
/// see [`ClipPropsView::from_model_clip_with_context`], which seeds
/// this state from the model via [`stabilization_from_model`], and
/// [`ClipPropsView::apply_to_model_clip`], which writes it back via
/// [`stabilization_to_model`]. Both directions go through the bridge
/// free functions ([`stabilization_from_model_value`] /
/// [`stabilization_to_model_value`] /
/// [`stabilization_state_from_model_clip`] /
/// [`apply_stabilization_to_model_clip`]), which read and write only
/// the legacy `{enabled, strength}` subset (via
/// [`smoothness_from_legacy_strength`] /
/// [`strength_from_smoothness`]) while preserving every unknown key
/// (including `warp`/`warpAnalysis`/`profile`) opaquely. Both
/// `changed_fields` lists report `stabilization_enabled` /
/// `stabilization_smoothness` when the corresponding field differs,
/// so stabilization edits alone dirty the view until applied (see
/// [`changed_fields`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StabilizationState {
    /// Whether stabilization is enabled (persisted via write-back;
    /// applied at export, not in preview or this inspector).
    pub enabled: bool,
    /// Smoothing amount, clamped to `0..=1` by [`sanitize`](Self::sanitize).
    pub smoothness: f32,
}

impl StabilizationState {
    /// Create a state, clamping `smoothness` into `0..=1`.
    pub fn new(enabled: bool, smoothness: f32) -> Self {
        let mut state = Self { enabled, smoothness };
        state.sanitize();
        state
    }

    /// Clamp `smoothness` into `0..=1` in place.
    ///
    /// Non-finite input falls back to [`DEFAULT_SMOOTHNESS`]; `enabled` is
    /// left untouched.
    pub fn sanitize(&mut self) {
        self.smoothness = clamp_smoothness(self.smoothness);
    }
}

impl Default for StabilizationState {
    fn default() -> Self {
        Self {
            enabled: false,
            smoothness: DEFAULT_SMOOTHNESS,
        }
    }
}

/// Read the legacy stabilization subset from a model
/// `Clip.stabilization` value (`model::Clip::stabilization`).
///
/// Bridge (T1421): `from_model_clip*` seeding reaches this via
/// [`stabilization_from_model`] (T2048); direct callers may also use
/// this fn explicitly. Only an object value is
/// read: `enabled` is the `enabled` bool (absent or non-bool defaults
/// to `false`) and `smoothness` is the `strength` number mapped via
/// [`smoothness_from_legacy_strength`] (absent or non-number defaults
/// to [`DEFAULT_SMOOTHNESS`]). Absent (`None`) and non-object values
/// (string, array, number, bool, `null`) yield
/// `StabilizationState::default`. Unknown keys (including web
/// `warp`/`warpAnalysis`/`profile`) are ignored here — they are only
/// preserved on write-back by [`stabilization_to_model_value`]. The
/// result is sanitized via [`StabilizationState::new`].
pub fn stabilization_from_model_value(value: Option<&serde_json::Value>) -> StabilizationState {
    let Some(object) = value.and_then(serde_json::Value::as_object) else {
        return StabilizationState::default();
    };
    let enabled = object
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let smoothness = match object.get("strength").and_then(serde_json::Value::as_f64) {
        Some(strength) => smoothness_from_legacy_strength(strength) as f32,
        None => DEFAULT_SMOOTHNESS,
    };
    StabilizationState::new(enabled, smoothness)
}

/// Write the legacy stabilization subset into a model
/// `Clip.stabilization` value, preserving unknown keys opaquely.
///
/// Opt-in bridge (T1421): if `existing` is an object it is cloned and
/// *all* of its keys are preserved — including `warp`/`warpAnalysis`
/// and any other keys this native build does not understand — with only
/// `enabled` and `strength` overwritten. `strength` is
/// [`strength_from_smoothness`] of `state.smoothness` (so a dirty or
/// non-finite smoothness is clamped/falls back exactly as that helper
/// documents). If `existing` is absent or not an object (string, array,
/// number, bool, `null`) serialization starts from an empty object
/// `{}` and nothing from the garbage value is preserved — such a value
/// carries no keys to preserve and [`stabilization_from_model_value`]
/// already reads it as the default state.
///
/// Disabled roundtrip: when `state.enabled` is `false` this still
/// writes `{"enabled": false, "strength": …}` (merging over the cloned
/// object) rather than clearing the value, so unknown keys survive a
/// disable/enable cycle; callers who want to remove stabilization
/// entirely must clear `clip.stabilization` themselves. Reading the
/// result back with [`stabilization_from_model_value`] returns the
/// (sanitized) `state` for the subset it can represent.
pub fn stabilization_to_model_value(
    state: &StabilizationState,
    existing: Option<&serde_json::Value>,
) -> serde_json::Value {
    let mut object = match existing.and_then(serde_json::Value::as_object) {
        Some(object) => object.clone(),
        None => serde_json::Map::new(),
    };
    object.insert(
        "enabled".to_string(),
        serde_json::Value::Bool(state.enabled),
    );
    let strength = strength_from_smoothness(f64::from(state.smoothness));
    object.insert("strength".to_string(), serde_json::json!(strength));
    serde_json::Value::Object(object)
}

/// Read the legacy stabilization subset from a model clip via
/// [`stabilization_from_model_value`] on `clip.stabilization`.
///
/// Bridge (T1421): reached from `from_model_clip*` seeding via
/// [`stabilization_from_model`] (T2048).
pub fn stabilization_state_from_model_clip(clip: &model::Clip) -> StabilizationState {
    stabilization_from_model_value(clip.stabilization.as_ref())
}

/// Persist `state` into `clip.stabilization` via
/// [`stabilization_to_model_value`], preserving unknown keys.
///
/// Bridge (T1421): sets
/// `clip.stabilization = Some(stabilization_to_model_value(state, clip.stabilization.as_ref()))`
/// even when `state.enabled` is `false` (see that fn for the
/// disabled-roundtrip and garbage-value semantics). The inspector
/// adapter reaches this via its view-level form
/// [`stabilization_to_model`] from
/// [`ClipPropsView::apply_to_model_clip`] (T2057); direct callers may
/// still use this state-level fn explicitly.
pub fn apply_stabilization_to_model_clip(clip: &mut model::Clip, state: &StabilizationState) {
    clip.stabilization = Some(stabilization_to_model_value(
        state,
        clip.stabilization.as_ref(),
    ));
}

/// Read the stabilization view state from a model clip for
/// [`ClipPropsView::stabilization`] (T2020).
///
/// `model::Clip` has no typed stabilization fields — only the opaque
/// `Option<Value>` at `model::Clip::stabilization` (`model.rs`, "not yet
/// ported") — so this delegates to [`stabilization_state_from_model_clip`]
/// (the T1421 bridge): the returned [`StabilizationState`] carries only
/// the legacy web subset, `enabled` (`enabled` bool) and `smoothness`
/// (top-level `strength` number `0..100` mapped via
/// [`smoothness_from_legacy_strength`]; see
/// `packages/core/src/types/timeline.ts`, `Clip.stabilization`). Every
/// other web key (`cropMode`, `analyzed`, `analysisVersion`, `profile`,
/// `warp`, `warpAnalysis`) has no view field and is ignored here (it is
/// preserved opaquely on write-back by [`stabilization_to_model`]); in
/// particular the unrelated `warp.smoothness` (`0..100` on
/// `WarpSettings`, `packages/core/src/video/stabilization/warp/types.ts`)
/// is never read as the view's `smoothness`.
///
/// Called by `ClipPropsView::from_model_clip*` seeding (T2048): every
/// model-built view starts with this state. The write side is wired
/// likewise (T2057): `apply_to_model_clip` calls
/// [`stabilization_to_model`], and both `changed_fields` lists report
/// `stabilization_enabled` / `stabilization_smoothness` against this
/// derived state, so stabilization edits dirty the view until applied
/// (see [`changed_fields`]). Absent,
/// non-object, and wrong-typed values read per-field as documented on
/// [`stabilization_from_model_value`].
pub fn stabilization_from_model(clip: &model::Clip) -> StabilizationState {
    stabilization_state_from_model_clip(clip)
}

/// Write [`ClipPropsView::stabilization`] into a model clip (T2020).
///
/// View-level form of [`apply_stabilization_to_model_clip`]: delegates
/// with `&view.stabilization`, so the view is borrowed, not mutated,
/// and a dirty `smoothness` is clamped/fallen back exactly as
/// [`strength_from_smoothness`] documents (out-of-range clamps to
/// `0..=100`, non-finite falls back to `50`). Only the legacy web subset
/// is written — `enabled` verbatim and `strength = smoothness × 100`
/// (the clear web equivalents in `Clip.stabilization`,
/// `packages/core/src/types/timeline.ts`) — merged over a clone of the
/// clip's existing opaque value, so unknown keys (`cropMode`,
/// `warp`/`warpAnalysis`, `profile`, …) survive untouched, including
/// across a disable: `enabled: false` still writes
/// `{"enabled": false, "strength": …}` rather than clearing the field
/// (see [`stabilization_to_model_value`] for the garbage-value case,
/// where serialization starts from an empty object). No stabilization
/// analysis or rendering runs.
///
/// Called by [`ClipPropsView::apply_to_model_clip`] (T2057) — the
/// adapter write side; the read side is seeded by `from_model_clip*`
/// via [`stabilization_from_model`] (T2048). The view fields map only
/// onto the legacy subset above, not 1:1 onto the whole opaque web
/// object (it also carries `cropMode` and the other keys, which have
/// no view counterparts and survive the merge untouched), and both
/// `changed_fields` lists report the two derived view fields
/// (`stabilization_enabled` / `stabilization_smoothness`) — see
/// [`changed_fields`]. Callers who only
/// need the serialized subset use [`stabilize_value_from_view`].
pub fn stabilization_to_model(clip: &mut model::Clip, view: &ClipPropsView) {
    apply_stabilization_to_model_clip(clip, &view.stabilization);
}

/// Read the stabilization view state from a standalone
/// `model::Clip::stabilization`-shaped value (T2020).
///
/// Value-level counterpart of [`stabilization_from_model`]: delegates
/// to [`stabilization_from_model_value`] with `Some(value)`, so a
/// non-object value reads as [`StabilizationState::default`] and a
/// wrong-typed/absent `enabled`/`strength` falls back per-field
/// (`false` / [`DEFAULT_SMOOTHNESS`]). Only an object's top-level
/// `enabled` and `strength` are read (the web equivalents in
/// `packages/core/src/types/timeline.ts`); unknown keys — including
/// `warp.smoothness`, a different field from the legacy top-level
/// `strength` — are ignored, never mapped into the view.
pub fn stabilization_view_from_value(value: &serde_json::Value) -> StabilizationState {
    stabilization_from_model_value(Some(value))
}

/// Serialize [`ClipPropsView::stabilization`] as a fresh
/// `model::Clip::stabilization` value (T2020).
///
/// Value-level counterpart of [`stabilization_to_model`] without a
/// clip: delegates to [`stabilization_to_model_value`] with no existing
/// value, producing exactly `{"enabled": …, "strength": …}` — the
/// legacy web subset (`enabled` verbatim, `strength = smoothness ×
/// 100` with the clamping/fallback of [`strength_from_smoothness`];
/// web shape in `packages/core/src/types/timeline.ts`). Because no
/// existing object is supplied, no unknown keys are preserved and none
/// are invented (`cropMode`, `warp`, … are absent); callers merging
/// into a clip that may already carry web-only keys must use
/// [`stabilization_to_model`] (or [`stabilization_to_model_value`] with
/// that existing value) instead. Reading the result back with
/// [`stabilization_view_from_value`] returns the sanitized view state.
pub fn stabilize_value_from_view(view: &ClipPropsView) -> serde_json::Value {
    stabilization_to_model_value(&view.stabilization, None)
}

/// Whether stabilization is enabled in the view
/// ([`ClipPropsView::stabilization`].`enabled` verbatim; no analysis runs).
pub fn stabilization_is_enabled(view: &ClipPropsView) -> bool {
    view.stabilization.enabled
}

/// Stabilization smoothness in the view, clamped into `0..=1` via
/// [`clamp_smoothness`] (non-finite falls back to [`DEFAULT_SMOOTHNESS`]).
/// Reads only: a dirty stored value is clamped for the caller, never
/// written back into the borrowed view.
pub fn stabilization_smoothness(view: &ClipPropsView) -> f32 {
    clamp_smoothness(view.stabilization.smoothness)
}

/// Apply a stabilization choice to the view: the write counterpart of
/// [`stabilization_is_enabled`] / [`stabilization_smoothness`].
///
/// `enabled` is stored verbatim; `smoothness` is stored as
/// `clamp_smoothness(smoothness)` — out-of-range input saturates to
/// `0..=1` and non-finite input falls back to [`DEFAULT_SMOOTHNESS`],
/// so the stored value is never dirty after this call. View-only: no
/// model write and no analysis run; a choice differing from the model
/// or baseline dirties the view (see [`changed_fields`]) until
/// [`ClipPropsView::apply_to_model_clip`] persists it.
pub fn apply_stabilization_choice(
    view: &mut ClipPropsView,
    enabled: bool,
    smoothness: f32,
) {
    view.stabilization.enabled = enabled;
    view.stabilization.smoothness = clamp_smoothness(smoothness);
}

/// Editable properties of the selected clip, as shown in the inspector.
///
/// Standalone view struct for the inspector widgets; bind it to the
/// landed model type with [`ClipPropsView::from_model_clip`] /
/// [`ClipPropsView::apply_to_model_clip`].
#[derive(Clone, Debug, PartialEq)]
pub struct ClipPropsView {
    /// Clip display name.
    pub name: String,
    /// Clip kind; gates the audio-section and text-content controls.
    pub kind: ClipKind,
    /// Clip start on the timeline, in seconds, clamped to `>= 0`
    /// (see [`clamp_start_sec`]). Model-backed: maps to
    /// `model::Clip::start_time`.
    ///
    /// Plain-trim semantics (the default, while
    /// [`preserve_end`](Self::preserve_end) is off): moving the start
    /// shifts this clip's end (`start_sec + duration_sec`) by the same
    /// amount and performs no ripple — neighbouring clips are untouched
    /// (see [`TIMING_PLAIN_TRIM_NOTE`]). Shown for every kind (audio clips
    /// occupy timeline time too, unlike the visual-only Transform
    /// section), as a numeric DragValue so keyboard users can trim
    /// without dragging clip edges.
    pub start_sec: f64,
    /// Clip duration, in seconds, clamped to at least
    /// [`MIN_CLIP_DURATION_SEC`] (see [`clamp_duration_sec`]).
    /// Model-backed: maps to `model::Clip::duration`.
    ///
    /// Plain-trim semantics: editing the duration moves only this
    /// clip's end; no neighbouring clip is pushed or pulled (see
    /// [`start_sec`](Self::start_sec)).
    pub duration_sec: f64,
    /// Whether Start-row edits preserve this clip's end time
    /// (`start_sec + duration_sec`) instead of plain-trim shifting it.
    ///
    /// View-only routing flag for the Timing section's Start row (see
    /// [`ClipPropsView::apply_start_edit`] /
    /// [`set_start_preserving_end`](Self::set_start_preserving_end)):
    /// `model::Clip` has no such field, so it is neither read from nor
    /// written to the model clip and resets to `false` when the view is
    /// rebuilt (like [`muted`](Self::muted)). The start/duration pair it
    /// produces *is* model-backed via
    /// [`apply_to_model_clip`](Self::apply_to_model_clip). The Duration
    /// row needs no counterpart flag:
    /// [`set_duration_sec`](Self::set_duration_sec) preserves the start
    /// by construction (it touches only the duration).
    pub preserve_end: bool,
    /// Horizontal position on the canvas.
    pub position_x: f32,
    /// Vertical position on the canvas.
    pub position_y: f32,
    /// Legacy uniform clip scale in percent, clamped to `10..=400`.
    ///
    /// Kept for source compatibility as a mirror of
    /// [`scale_x_percent`](Self::scale_x_percent): [`sanitize`](Self::sanitize)
    /// always overwrites it from the X axis, and
    /// [`apply_to_model_clip`](Self::apply_to_model_clip) ignores it.
    /// Prefer [`set_scale_x`](Self::set_scale_x) /
    /// [`set_scale_y`](Self::set_scale_y) for edits, or
    /// [`set_scale_percent`](Self::set_scale_percent) for the old
    /// uniform-scale behavior.
    pub scale_percent: f32,
    /// Horizontal clip scale in percent, clamped to `10..=400`. The
    /// authoritative X axis (mirrored into
    /// [`scale_percent`](Self::scale_percent)); maps to
    /// `model::Transform::scale.x * 100`.
    pub scale_x_percent: f32,
    /// Vertical clip scale in percent, clamped to `10..=400`. Maps to
    /// `model::Transform::scale.y * 100` (previously dropped on read
    /// and overwritten with the X scale on write-back).
    pub scale_y_percent: f32,
    /// Whether editing one scale axis is linked to the other at the
    /// ratio captured when the lock was toggled on (see
    /// [`toggle_aspect_lock`](Self::toggle_aspect_lock)).
    ///
    /// View-only: `model::Transform` has no lock/aspect field (its
    /// `fit_mode` is a contain/cover/stretch enum, not a scale-edit
    /// lock, and the flattened `extra` map is preserved untouched
    /// rather than guessed at), so this is neither read from nor
    /// written to the model clip — it resets to unlocked when the view
    /// is rebuilt. The per-axis
    /// scales it produces are model-backed and do persist.
    pub lock_aspect: bool,
    /// Captured aspect-lock ratio `scale_x / scale_y`, set by
    /// [`toggle_aspect_lock`](Self::toggle_aspect_lock) when the lock
    /// engages and cleared to [`DEFAULT_LOCK_RATIO`] on unlock.
    /// Meaningful only while [`lock_aspect`](Self::lock_aspect) is set;
    /// sanitized to a finite, positive value by
    /// [`sanitize`](Self::sanitize).
    pub lock_ratio: f32,
    /// Clip rotation in degrees, clamped to `-180..=180`.
    pub rotation_degrees: f32,
    /// Effective (rendered) clip opacity, clamped to `0..=1`: the product
    /// of `transform.opacity` and the `blend_opacity / 100` factor. See
    /// [`from_model_clip_with_context`](Self::from_model_clip_with_context)
    /// and [`apply_to_model_clip`](Self::apply_to_model_clip).
    pub opacity: f32,
    /// Clip volume (linear gain, `0..=1`); only meaningful for kinds that
    /// carry audio (see [`ClipKind::has_audio`]). Model-backed
    /// (`model::Clip::volume`); muting (below) disables this slider in the
    /// UI but never zeroes the stored value.
    pub volume: f32,
    /// Clip stereo pan, clamped to `-1..=1` (see [`clamp_pan`]); only
    /// meaningful for kinds that carry audio.
    ///
    /// Model-backed as the clip's `"pan"` audio effect
    /// `{params: {value}}` (T2233; `model::Clip` has no scalar pan
    /// field — `surround_pan` is an untyped, not-yet-ported
    /// `Option<Value>` and `automation.pan` is a time-varying lane):
    /// seeded from the model by
    /// [`from_model_clip_with_context`](Self::from_model_clip_with_context)
    /// via [`clip_pan_from_model`] (absent/disabled -> center) and
    /// written back by [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// via [`set_clip_pan`], reported by both `changed_fields` lists
    /// as `"pan"` when it differs.
    pub pan: f32,
    /// Whether the clip is muted in the inspector; only meaningful for
    /// kinds that carry audio.
    ///
    /// View-only: `model::Clip` has no muted field (`Track::muted` is
    /// track-level, not per-clip), so this is neither read from nor
    /// written to the model clip and is lost on save. While set, the
    /// volume slider is disabled but the stored `volume` is preserved
    /// untouched.
    pub muted: bool,
    /// Essential Sound audio-type tag (T2825, migration 3.5.11
    /// slice C-tag); only meaningful for kinds that carry audio
    /// (see [`ClipKind::has_audio`]) — the section, the differ and
    /// the write-back are all gated to those kinds.
    ///
    /// Model-backed: seeded from `model::Clip::audio_type` by
    /// `from_model_clip*` via [`audio_type_kind_from_model_clip`]
    /// (lenient: absent/unknown -> [`AudioTypeKind::None`]) and
    /// written back by
    /// [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// differ-gated via [`audio_type_differs_from_model`] /
    /// [`AudioTypeKind::to_model_option`] (the T2335 speed pattern),
    /// reported by both `changed_fields` lists as `"audio_type"`
    /// when it differs, so a tag-only edit dirties the view
    /// ([`has_unsynced_changes`]) until applied. Tagging only: no
    /// loudness match, repair/clarity effects or ducking read or
    /// write this tag yet, and `clip.metadata.essentialSound` is
    /// preserved untouched (see [`ESSENTIAL_SOUND_TAG_ONLY_NOTE`]).
    /// Sanitized by [`sanitize`](Self::sanitize) via
    /// [`sanitize_audio_type_kind`] (identity: enum states are
    /// valid by construction).
    pub audio_type: AudioTypeKind,
    /// Base playback-rate multiplier for the Speed section, clamped
    /// to `0.1..=4.0` by [`crate::speed::clamp_rate`] in
    /// [`sanitize`](Self::sanitize) (non-finite -> `1.0`); only shown
    /// for Video/Audio clips (see [`render_inspector`]).
    ///
    /// Seeded from `model::Clip::speed` by `from_model_clip*` via
    /// [`clip_speed_rate_from_model`] (`None` ->
    /// [`crate::speed::DEFAULT_RATE`], mirroring the app Speed
    /// window's `speed_state_for_model_clip`, T2244).
    ///
    /// Model-backed (T2335, closing the T2285 view-only seam):
    /// [`apply_to_model_clip`](Self::apply_to_model_clip) writes
    /// `clip.speed = Some(rate)` when the sanitized rate differs
    /// from [`clip_speed_rate_from_model`] (and leaves the stored
    /// spelling untouched when they compare equal), and both
    /// `changed_fields` lists report `"speed_rate"` on a diff (the
    /// entry is named for this view field, like `start_sec` /
    /// `scale_x_percent`, not for the model field `speed`), so a
    /// preset-only edit dirties the view ([`has_unsynced_changes`])
    /// until applied. The inspector preset row edits this field
    /// (via a transient [`crate::speed::SpeedState`] copied back
    /// after the section renders); the app Speed window writes the
    /// same model field with the same canonical compare, so the
    /// two surfaces agree on what "unchanged" means.
    pub speed_rate: f64,
    /// Sanitized speed-ramp keyframe snapshot for the Speed
    /// section's curve preview, seeded from
    /// `model::Clip::speed_keyframes` by `from_model_clip*` via
    /// [`speed_keyframes_from_model`] (absent -> empty, i.e. no ramp;
    /// per-key `id`/`easing`/`extra` do not survive onto
    /// [`crate::speed::SpeedKey`] — see that fn). Display-only:
    /// the section renders a preview of these keys and offers no
    /// ramp editing, and [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// never writes them back (the model's ramp is preserved
    /// untouched), nor is this snapshot reported by either
    /// `changed_fields` list — unlike [`speed_rate`](Self::speed_rate),
    /// which is model-backed since T2335. Ramp editing/writing is
    /// the speed panel's ([`apply_speed_keyframes_to_model`]).
    /// Sanitized by [`sanitize`](Self::sanitize).
    pub speed_keyframes: Vec<crate::speed::SpeedKey>,
    /// Cut-transition snapshot for the Transition section (T2331):
    /// the transition governing this clip's seeded cut, as a
    /// [`crate::transitions::CutTransition`] (kind + duration);
    /// `None` when no snapshot was seeded (the lib section then
    /// shows its weak `"No transition selected"` label). Only shown
    /// for Video/Audio clips (see [`render_inspector`]).
    ///
    /// Cannot be seeded by `from_model_clip*`: `model::Clip` has no
    /// transition fields — transitions live on
    /// `model::Track::transitions` (`model::Transition`, matched by
    /// clip ids) — and `from_model_clip_with_context` receives only
    /// the clip, kind, and name, with no track or transitions list
    /// to read. It therefore starts `None` there and in
    /// [`ClipPropsView::new`]; callers holding the owning track seed
    /// it via `crate::transitions::transition_for_clip` (for the
    /// relevant [`crate::transitions::TransitionEdge`]) or from
    /// `crate::transitions::transition_cuts_from_track`, together
    /// with [`transition_cut_index`](Self::transition_cut_index).
    /// Sanitized per-kind by [`sanitize`](Self::sanitize) via
    /// `CutTransition::sanitize_per_kind`.
    ///
    /// App-boundary seam (T2331, persistence added T2465; unlike
    /// `speed_keyframes`, but like `font_family`): the Transition
    /// section edits this field only (via a transient
    /// `TransitionsState` copied back after the section renders —
    /// see [`render_transition_snapshot_section`]), and
    /// [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// deliberately does not write it back: it takes a
    /// `&mut model::Clip`, which has no transition storage, while a
    /// real write-back must upsert a `model::Transition` on the
    /// owning track (`crate::transitions::apply_transition_cuts_to_track`,
    /// app boundary, T2303). The app host therefore seeds this pair
    /// from the stored pair transition on the cut after the
    /// selected clip (`reconcile_inspector`) and, on apply, diffs
    /// the sanitized view cut against that stored cut and upserts
    /// it through the Transitions window's state/write-back — a
    /// seeded duration edit persists; an unseeded placeholder
    /// draft (no seeded `transition_cut_index`) never writes. It
    /// is never reported by either `changed_fields` list (those
    /// compare against a `model::Clip`, which has no transition to
    /// compare against); the host diff is against the track cut.
    pub transition: Option<crate::transitions::CutTransition>,
    /// Cut index of [`transition`](Self::transition) on its owning
    /// track (cut `i` sits between clips `i` and `i + 1`), or `None`
    /// when unknown/unseeded; shown by the lib section as
    /// `"Cut {i + 1}"`. Seeded only by callers holding the owning
    /// track (e.g. from
    /// `crate::transitions::transition_cuts_from_track`) alongside
    /// [`transition`](Self::transition) — `from_model_clip*` has no
    /// track context to derive it from (see that field), so it
    /// starts `None` there and in [`ClipPropsView::new`]. When
    /// `None`, the section's transient state selects cut `0`, so a
    /// duration drag on an unseeded view records a view-only draft
    /// at cut `0` (see [`TRANSITION_VIEW_ONLY_NOTE`]); that
    /// copy-back is the only way this field becomes `Some` inside
    /// the inspector. Like [`transition`](Self::transition),
    /// `apply_to_model_clip` never writes it; the app host writes
    /// only when it still names the resolved outgoing cut (T2465),
    /// and it is never reported by either `changed_fields` list.
    /// No sanitize clamp
    /// applies (any `usize` is a valid label index; the lib section
    /// saturating-adds it).
    pub transition_cut_index: Option<usize>,
    /// Multicam source snapshot for the Multicam section (T2505,
    /// migration 3.5.8): the tagged source's angles (name, media id,
    /// sync offset), the clip's active angle, and the source's audio
    /// mode as an editable view clone; `None` for ordinary clips (no
    /// `metadata.multicam` tag). Only shown when `Some` (see
    /// [`render_inspector`]).
    ///
    /// Seeding is split exactly like the Transition snapshot, because
    /// the data lives at two levels: `from_model_clip*` can read the
    /// clip's own `metadata.multicam` tag (`{sourceId, angleId}` via
    /// [`clip_multicam_tag_from_model`]) and seeds a tag-only,
    /// *unresolved* snapshot ([`multicam_props_from_model_clip`]: no
    /// angles, [`resolved`](MulticamProps::resolved) `false`), while the
    /// angles/offsets/audio mode live on
    /// `model::Project::multicam_sources`, which `from_model_clip*`
    /// never receives. [`ClipPropsView::new`] has no clip, so it starts
    /// `None`. Callers holding the project (the app host, in
    /// `reconcile_inspector`) replace it with the resolved snapshot
    /// from [`multicam_props_from_clip_and_sources`].
    ///
    /// App-boundary seam (like [`transition`](Self::transition), unlike
    /// clip-level fields such as `speed_rate`): the Multicam section
    /// edits this snapshot's angle names (T2537) + offsets + audio
    /// mode in place, and
    /// [`apply_to_model_clip`](Self::apply_to_model_clip) deliberately
    /// does not write it back — it takes a `&mut model::Clip`, which has
    /// no angle/offset/audio-mode storage and cannot reach
    /// `project.multicam_sources`. Persistence is the app host's job at
    /// apply time: diff with [`multicam_props_differ_from_source`], then
    /// audio via its `set_multicam_audio_mode_for_source` (T2499;
    /// rebuilds derived audio), offsets via
    /// `crate::multicam::set_multicam_angle_offsets` over
    /// [`multicam_offsets`] — which refuses while clips still use the
    /// source (web `source.ts:276`), so an offset edit on an in-use
    /// clip's source surfaces that refusal rather than landing — and
    /// angle names by mutating the stored source angle for changed
    /// ids over [`multicam_angle_names`] (trimmed, non-blank only;
    /// T2537 app-side block STOP-reported, pending the integrator).
    /// Sanitized by [`sanitize`](Self::sanitize) via
    /// [`sanitize_multicam_props`] (ids/names trimmed, blank-id angles
    /// dropped, offsets finite-or-`0.0`, blank source id drops the
    /// whole snapshot to `None`). It is never reported by either
    /// `changed_fields` list (those compare against a `model::Clip`,
    /// which has no source to compare against — the host diff is
    /// against the `MulticamSource`, see
    /// [`multicam_props_differ_from_source`]).
    pub multicam: Option<MulticamProps>,
    /// Crop snapshot for the Crop section (T2549, migration 3.3.3):
    /// this clip's per-edge crop shaves as texture fractions
    /// ([`CropProps`]); `None` only on unseeded views
    /// ([`ClipPropsView::new`] — no clip to read). Only shown for
    /// visual kinds when `Some` (see [`render_inspector`], after
    /// Transform).
    ///
    /// Seeding needs no project/track context — unlike
    /// [`multicam`](Self::multicam), the crop lives on the clip
    /// itself (`model::Clip::transform.crop: Option<model::Crop>`,
    /// normalised texture fractions `{x, y, width, height}`), so
    /// `from_model_clip*` seeds it *resolved* via
    /// [`crop_props_from_model_clip`]: a stored crop maps through
    /// `CropRect::from_model_crop`, and an absent crop seeds the
    /// resolved identity rect (all edges `0.0`) so the section can
    /// create a crop where none existed. The app host re-seeds the
    /// same helper in `reconcile_inspector` (STOP-reported hunk A —
    /// idempotent with the `from_model_clip*` seed, kept so a view
    /// rebuilt by other paths still gains a snapshot).
    ///
    /// App-boundary seam (like [`multicam`](Self::multicam), unlike
    /// clip-level fields such as `speed_rate`):
    /// [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// deliberately does not write the snapshot back —
    /// `clip.transform.crop` (including any unknown `Crop::extra`
    /// keys) is preserved untouched, and the snapshot is never
    /// reported by either `changed_fields` list. Persistence is the
    /// app host's job at apply time: diff with
    /// [`crop_props_differ_from_model`], then write
    /// [`CropProps::to_model_crop_option`] (identity -> `None`) into
    /// `clip.transform.crop` and `mark_dirty` (STOP-reported hunk
    /// B). Sanitized by [`sanitize`](Self::sanitize) via
    /// [`sanitize_crop_props`] (`CropRect` invariants: edges
    /// `0.0..=0.9`, opposite pairs `<= 0.99`).
    pub crop: Option<CropProps>,
    /// Loudness snapshot for the Loudness section (T2582, migration
    /// 3.5.11): measured integrated loudness / true peak / loudness
    /// range (when seeded), the target-LUFS selector value, and the
    /// measure-request flag; `None` only on unseeded views
    /// ([`ClipPropsView::new`] — no clip to read). Only shown for
    /// audio-carrying kinds when `Some` (see [`render_inspector`],
    /// after Audio).
    ///
    /// Seeding verdict (read-first, T2582): `model::Clip` carries
    /// neither a loudness target nor a measured value — there is no
    /// typed field, and its opaque `metadata`/`extra` maps have no
    /// loudness writer on either platform (the web target in
    /// `PrimaryAudioProperties.tsx` is transient local state,
    /// defaulting to `-14`). So `from_model_clip*` seeds an
    /// *unmeasured* snapshot via [`loudness_props_from_model_clip`]
    /// (default target [`DEFAULT_TARGET_LUFS`], all readouts `None`
    /// — the section honestly shows `"Not measured"`), exactly the
    /// view-only snapshot pattern of `audio_fx`. Measured values
    /// live one level up, on the source media item
    /// (`crate::media_pool::MediaItem::loudness:
    /// Option<editor_core::audio_probe::LoudnormStats>`, filled by
    /// the import probe's `attach_loudness`); callers holding the
    /// pool (the app host, in `reconcile_inspector`) seed them with
    /// [`LoudnessProps::from_loudnorm_stats`] (STOP-reported hunk —
    /// until it lands, readouts stay `"Not measured"` and only the
    /// target selector is live). Note a source-file measurement is
    /// the whole source's loudness, not the trimmed clip range's as
    /// it sounds (web `measureClipLoudness` renders the clip);
    /// treating it as clip loudness is the app hunk's call to make
    /// explicitly.
    ///
    /// App-boundary seam (like [`crop`](Self::crop)):
    /// [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// deliberately does not write the snapshot anywhere (there is
    /// no model storage) and neither `changed_fields` list reports
    /// it, so target edits never dirty the view; `refreshed_from_model`
    /// likewise preserves it untouched. The Measure button sets
    /// [`LoudnessProps::measure_requested`]; the app host clears the
    /// flag after handling it by decoding the clip's audio and
    /// running the existing loudnorm measure path
    /// (`editor_core::audio_probe::measure_loudnorm` /
    /// `measure_loudnorm_timed`, as in
    /// `crate::export::run_loudnorm_two_pass_stage` and
    /// `crate::media_pool::attach_loudness`) on a worker, then
    /// re-seeding readouts via
    /// [`LoudnessProps::from_loudnorm_stats`] (STOP-reported hunk —
    /// applying a normalization *gain* like web
    /// `normalizeClipLoudness` is likewise app-owned and out of
    /// scope here). Sanitized by [`sanitize`](Self::sanitize) via
    /// [`sanitize_loudness_props`] (target clamped `-40..=-5` LUFS,
    /// non-finite readouts dropped to `None`).
    pub loudness: Option<LoudnessProps>,
    /// Motion-tracking snapshot (T2666; apply flag + options
    /// T2699): the Track/Apply-button request flags and the apply
    /// options (see [`MotionTrackingProps`]). The app host clears
    /// each flag after handling it — Track spawns the decode/track
    /// worker (`start_motion_tracking_for_selected_clip`), Apply
    /// materializes the stored analysis onto this clip
    /// (`apply_motion_tracking_for_selected_clip`); the stored
    /// analysis lives on the typed clip's metadata, not here.
    /// Preserved by sanitize like
    /// [`LoudnessProps::measure_requested`]; not in `changed_fields`,
    /// never written by `apply_to_model_clip`.
    pub motion_tracking: Option<MotionTrackingProps>,
    /// Planar-tracking snapshot (T2674): the anchor-quad draft
    /// (normalized frame fractions, TL TR BR BL), the fixed v1
    /// mask-only apply mode, and the Track-button request flag;
    /// `None` only on unseeded views ([`ClipPropsView::new`] — no
    /// clip to read). Only shown for visual kinds when `Some`
    /// (see [`render_inspector`], after Motion Tracking — like
    /// that section it has no tab-bar title).
    ///
    /// Seeding verdict (read-first, T2674): `model::Clip` carries
    /// no planar anchor storage (web keeps the draft in the
    /// section/overlay store, seeded from
    /// `defaultPlanarCorners`), so `from_model_clip*` seeds the
    /// inset-10% default via [`planar_props_from_model_clip`] —
    /// the fractions matching T2673's `planar_anchor_quad_default`
    /// (`0.1`/`0.9` on each axis).
    ///
    /// App-boundary seam (like
    /// [`motion_tracking`](Self::motion_tracking)):
    /// [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// deliberately does not write the snapshot anywhere and
    /// neither `changed_fields` list reports it, so corner/flag
    /// edits never dirty the view; `refreshed_from_model`
    /// likewise preserves it untouched. The Track button sets
    /// [`PlanarProps::track_requested`]; the app host clears the
    /// flag after handling it by stashing
    /// [`PlanarProps::anchor_fractions`] into its planar anchor
    /// override and calling
    /// `start_planar_tracking_for_selected_clip` (STOP-reported
    /// `app.rs` hunk — see [`planar_props_from_model_clip`]).
    /// Sanitized by [`sanitize`](Self::sanitize) via
    /// [`sanitize_planar_props`] (fractions `0..=1`).
    pub planar: Option<PlanarProps>,
    /// Mask snapshot for the Masking section (T2599, migration
    /// 3.5.7): this clip's masks as a read-only readout (kind,
    /// path points, feathering / expansion / opacity, inverted,
    /// combine mode, applies-to target, track-matte source, and
    /// path-keyframe times — see [`MaskProps`] /
    /// [`MaskEntryProps`]); `None` only on unseeded views
    /// ([`ClipPropsView::new`] — no clip to read). Only shown for
    /// visual kinds when `Some` (see [`render_inspector`], after
    /// Crop).
    ///
    /// Seeding verdict (read-first, T2599; typed carrier
    /// T2604): `model::Clip` has no mask field — web masks are
    /// project-level (`Project.masks?: Mask[]`,
    /// `types/project.ts:131`; one `Mask` per entry with a
    /// `clipId`, `packages/core/src/video/mask-engine.ts:83-125`),
    /// carried natively by the typed `model::Project::masks`
    /// carrier. `from_model_clip*` receives only a clip, so it
    /// seeds an *unresolved* snapshot via
    /// [`mask_props_from_model_clip`] (empty list,
    /// [`resolved`](MaskProps::resolved) `false` — the section
    /// honestly shows the unavailable note), exactly the multicam
    /// tag-only pattern (T2505). Callers holding the project (the
    /// app host, in `reconcile_inspector` — STOP-reported hunk)
    /// replace it with the resolved snapshot from
    /// [`mask_props_from_model_project`], which maps the typed
    /// carrier entries filtered by this clip's id — always
    /// `Some(resolved)` (an empty carrier is resolved-empty).
    ///
    /// Read-only seam (unlike [`multicam`](Self::multicam) /
    /// [`crop`](Self::crop), whose snapshots edit view state for
    /// the app to apply): the Masking section renders labels only.
    /// `apply_to_model_clip` deliberately does not write the
    /// snapshot anywhere (`model::Project::masks` — and every
    /// other mask-adjacent clip field — is preserved untouched)
    /// and neither `changed_fields` list reports it, so a seeded
    /// snapshot never dirties the view; `refreshed_from_model`
    /// likewise preserves it untouched. Editing needs first a
    /// native preview matte (see the module docs); the pure diff
    /// seams for that future apply are
    /// [`mask_props_differ_from_project_masks`] (legacy `Value`)
    /// and [`mask_props_differ_from_typed_masks`] (typed carrier).
    /// Sanitized by [`sanitize`](Self::sanitize) via
    /// [`sanitize_mask_props`] (web ranges: feathering `0..=100` px,
    /// expansion `-100..=100` px, opacity `0..=1`, path fractions
    /// `0..=1`; blank/duplicate mask ids dropped).
    pub masks: Option<MaskProps>,
    /// Green-screen (chroma-key) snapshot for the Green Screen
    /// section (T2615, migration 3.5.6): enabled flag, key colour
    /// (`0..=1` channels), tolerance / edge softness / spill
    /// suppression (see [`GreenScreenProps`]); `None` only on
    /// unseeded views ([`ClipPropsView::new`] — no clip to read).
    /// Only shown for visual kinds when `Some` (see
    /// [`render_inspector`], after Masking), mirroring the web
    /// Effects-tab "Green Screen" section.
    ///
    /// Seeding verdict (read-first, T2615): the model carries
    /// chroma keying twice over — typed settings on this clip
    /// (`clip.chroma_key: Option<model::ChromaKeySettings>`,
    /// `{enabled, keyColor{r,g,b}, tolerance, edgeSoftness,
    /// spillSuppression}`, `types/timeline.ts:362-368`) and,
    /// web-side, the `"chromaKey"` entry in `clip.effects` whose
    /// `params` `GreenScreenSection.tsx` actually edits (seeding a
    /// new effect's params from `clip.chromaKey` when present).
    /// Following that display precedence, `from_model_clip*` seeds
    /// the snapshot *resolved* via
    /// [`greenscreen_props_from_model_clip`]: the first
    /// `"chromaKey"` effect's params when present (any enabled
    /// state), else the typed settings, else the resolved
    /// disabled defaults (green key, tolerance
    /// [`DEFAULT_GREENSCREEN_TOLERANCE`], edge softness
    /// [`DEFAULT_GREENSCREEN_EDGE_SOFTNESS`], spill
    /// [`DEFAULT_GREENSCREEN_SPILL_SUPPRESSION`]) so a key can be
    /// created where none existed — the crop identity-seed
    /// pattern (T2549), the data being clip-local.
    ///
    /// App-boundary seam (like [`crop`](Self::crop)):
    /// [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// deliberately does not write the snapshot anywhere —
    /// `clip.chroma_key` (including unknown `extra` keys) and
    /// every `clip.effects` entry are preserved untouched — and
    /// neither `changed_fields` list reports it, so edits never
    /// dirty the view; `refreshed_from_model` likewise preserves
    /// it untouched. Persistence is the app host's job at apply
    /// time (STOP-reported hunks): re-seed with
    /// [`greenscreen_props_from_model_clip`] in
    /// `reconcile_inspector`, then diff with
    /// [`greenscreen_props_differ_from_model`] and write
    /// [`GreenScreenProps::to_model_chroma_key_option`] (disabled
    /// -> `None`) into `clip.chroma_key` plus `mark_dirty`. That
    /// write is honest but not yet renderable: neither
    /// `preview.rs` (crop + eq/gblur chain only) nor `export.rs`
    /// (extract rejects any `chroma_key` clip by name, and any
    /// enabled `"chromaKey"` effect as an unsupported kind)
    /// applies a key, so an applied snapshot still fails export
    /// by name until a `colorkey`/`chromakey` builder lands (see
    /// [`GREENSCREEN_APPLY_NOTE`]). Sanitize by
    /// [`sanitize`](Self::sanitize) via
    /// [`sanitize_greenscreen_props`] (all unit fields `0..=1`,
    /// non-finite -> per-field web defaults).
    ///
    /// Sample request (T2726): the section's "Sample background"
    /// button latches
    /// [`sample_bg_requested`](GreenScreenProps::sample_bg_requested)
    /// on this snapshot; the app host clears it after consuming
    /// (STOP-reported app hunk beside the chroma write-back —
    /// corner median/disagreement helpers
    /// [`median_corner_color`] / [`corners_disagree`] live here so
    /// that hunk stays thin). The flag is never seeded, is
    /// preserved by sanitize, and is in neither differ.
    pub greenscreen: Option<GreenScreenProps>,
    /// Blending snapshot for the Blending section (T2624,
    /// migration 3.5.3 remainder): this clip's blend mode (one of
    /// the 28 web `BLEND_MODES`) and blend opacity (`0..100`,
    /// model `blendOpacity`); `None` only on unseeded views
    /// ([`ClipPropsView::new`] — no clip to read). Only shown for
    /// visual kinds when `Some` (see [`render_inspector`], after
    /// Green Screen), mirroring the web inspector's "Blending"
    /// section (`BlendingSection.tsx`).
    ///
    /// Seeding verdict (read-first, T2624): the model carries
    /// both fields clip-locally — `clip.blend_mode:
    /// Option<String>` (web `blendMode`, `video/types.ts` /
    /// `core` `Clip.blendMode`; absent == `"normal"`) and
    /// `clip.blend_opacity: Option<f64>` (web `blendOpacity` on
    /// the `0..100` scale; absent == `100`) — so
    /// `from_model_clip*` seeds it *resolved* via
    /// [`blend_props_from_model_clip`]: an absent/unknown mode
    /// reads as [`BlendModeKind::Normal`] (the web
    /// `isBlendMode`/`resolveLayerBlendMode` fallback) and an
    /// absent/non-finite opacity as `100`. The data is
    /// clip-local, so no app-host resolution is needed (the crop
    /// identity-seed pattern, T2549).
    ///
    /// App-boundary seam (like [`crop`](Self::crop)):
    /// [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// deliberately does not write the snapshot anywhere —
    /// `clip.blend_mode` and `clip.blend_opacity` are preserved
    /// untouched — and neither `changed_fields` list reports it,
    /// so edits never dirty the view; `refreshed_from_model`
    /// likewise preserves it untouched. Persistence is the app
    /// host's job at apply time (STOP-reported hunk): in
    /// `apply_inspector_to_model_clip` (`app.rs`, beside the
    /// crop/greenscreen apply blocks), when
    /// [`blend_props_differ_from_model`] reports a diff, write
    /// [`BlendProps::to_model_blend_mode_option`] /
    /// [`BlendProps::to_model_blend_opacity_option`] into
    /// `clip.blend_mode` / `clip.blend_opacity` plus
    /// `mark_dirty`. Sequencing warning for that hunk: write the
    /// blend fields *after* `apply_to_model_clip`, never before
    /// — the adapter back-solves `transform.opacity` from the
    /// view's effective opacity divided by the *stored*
    /// `blend_opacity` factor, so writing a new blend opacity
    /// first would silently re-derive `transform.opacity`
    /// against it (web keeps `transform.opacity` and
    /// `blendOpacity` as independent fields; writing after
    /// keeps the Transform opacity slider's stored value and
    /// lets the blend slider change only the blend strength).
    /// That write is honest but not yet renderable: neither
    /// `preview.rs` (single-clip crop/chroma/scale/effects grab
    /// in `build_frame_args_with_crop_chroma_effects_os` — no
    /// backdrop composite exists to blend onto) nor `export.rs`
    /// (the extract stage rejects any non-normal `blend_mode`
    /// by name; `build_overlay_concat_export_args` folds with a
    /// plain `overlay=eof_action=pass` and `ExportClipSpec`
    /// carries no blend fields) composites a blend, so an
    /// applied non-normal mode still fails export by name until
    /// those builders land (STOP-reported preview/export hunks —
    /// see [`BLEND_APPLY_NOTE`]). Sanitized by
    /// [`sanitize`](Self::sanitize) via
    /// [`sanitize_blend_props`] (opacity `0..=100`, non-finite ->
    /// [`DEFAULT_BLEND_OPACITY_PERCENT`]).
    pub blend: Option<BlendProps>,
    /// Anchor-point snapshot for the Transform section's Anchor
    /// rows (T2624, migration 3.5.3 remainder): the clip-local
    /// pivot fractions (`transform.anchor`, web
    /// `TransformTab.tsx` "Anchor Point" percent fields);
    /// `None` only on unseeded views ([`ClipPropsView::new`] —
    /// no clip to read). Only shown for visual kinds when `Some`
    /// (see [`render_inspector`], inside Transform).
    ///
    /// Semantics (web read-only audit, T2624): `anchor` is a
    /// fraction of the clip's own placed size — the web engines
    /// draw at `position - anchor * size`
    /// (`video-engine.ts` / `canvas2d-fallback-renderer.ts`), so
    /// `(0.5, 0.5)` (the model default) pivots scale/rotation
    /// about the centre and `(0, 0)` about the top-left.
    /// Unlike [`blend`](Self::blend) the anchor persists
    /// nothing new — it is already written by every web/native
    /// transform writer — but natively nothing reads it back:
    /// `preview.rs` has no `transform.anchor` read (its grab is
    /// crop/chroma/scale/effects onto a centred paint), and
    /// `export.rs`'s `extractor_transform_is_identity` accepts
    /// only a centre (`0.0`/`0.5`) anchor, rejecting any other
    /// as a non-identity transform at extract.
    ///
    /// Seeding: clip-local, so `from_model_clip*` seeds it
    /// *resolved* via [`anchor_props_from_model_clip`] from
    /// `clip.transform.anchor` (clamped to the fraction range,
    /// non-finite -> [`DEFAULT_ANCHOR_FRACTION`]).
    ///
    /// App-boundary seam (like [`blend`](Self::blend)):
    /// [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// deliberately does not write the snapshot — every
    /// `clip.transform.anchor` component (and its unknown
    /// `Point::extra` keys) is preserved untouched — and neither
    /// `changed_fields` list reports it, so edits never dirty
    /// the view; `refreshed_from_model` likewise preserves it
    /// untouched. Persistence is the app host's job at apply
    /// time (STOP-reported hunk, same site as blend): when
    /// [`anchor_props_differ_from_model`] reports a diff, assign
    /// the components only,
    /// `clip.transform.anchor.x/y = props.to_model_anchor_pair()`
    /// (never replacing the `Point`, so `extra` survives), plus
    /// `mark_dirty`. Sanitized by [`sanitize`](Self::sanitize)
    /// via [`sanitize_anchor_props`] (fractions `0..=1`,
    /// non-finite -> `0.5`).
    pub anchor: Option<AnchorProps>,
    /// Warp Stabilizer snapshot for the Warp Stabilizer section
    /// (T2689, migration 3.5.5 PARTIAL): this clip's web warp
    /// settings (result / smoothness / method / framing /
    /// rolling shutter / crop-less-smooth-more) plus an analysis
    /// readout (validity, frame count, motion-value count, fps,
    /// confidence — see [`WarpProps`] / [`WarpAnalysisProps`]);
    /// `None` only on unseeded views ([`ClipPropsView::new`] — no
    /// clip to read). Only shown for video kinds when `Some`
    /// (see [`render_inspector`], after Stabilization),
    /// mirroring the web "Warp Stabilizer" heading
    /// (`StabilizationSection.tsx`).
    ///
    /// Seeding verdict (read-first, T2689): `model::Clip` has NO
    /// typed warp carrier — `clip.stabilization` is an opaque
    /// `Option<Value>` (`model.rs` "not yet ported") and web
    /// stores `warp`/`warpAnalysis` as nested keys inside it
    /// (`types/timeline.ts:437-448`;
    /// `packages/core/src/video/stabilization/warp/types.ts`),
    /// never as top-level `Clip` keys or `Clip::extra` entries.
    /// Unlike masking (project-level, T2599) the warp data is
    /// clip-local inside that opaque value, so `from_model_clip*`
    /// seeds it *resolved* via [`warp_props_from_model_clip`]:
    /// a present `warp` object normalizes per web
    /// `normalizeWarpSettings` (unknown enum -> web default,
    /// percents clamped `0..=100`, missing -> defaults, with
    /// [`settings_present`](WarpProps::settings_present) marking
    /// whether an object was stored at all); a present
    /// `warpAnalysis` object reads out leniently with its web
    /// `isWarpAnalysis` verdict attached; absent/non-object
    /// values read as the resolved defaults with no analysis.
    ///
    /// App-boundary seam (like [`blend`](Self::blend) /
    /// [`crop`](Self::crop), editable since T2710): the section
    /// editors mutate only this snapshot, gated by
    /// [`warp_editors_enabled`] (stored settings + valid
    /// analysis + the legacy stabilization toggle — web's
    /// `enabled` semantics). `apply_to_model_clip` deliberately
    /// does not write the snapshot anywhere — its stabilization
    /// merge preserves the stored `warp`/`warpAnalysis` keys
    /// (and every other unknown stabilization key) untouched —
    /// and neither `changed_fields` list reports it, so warp
    /// edits alone never dirty the view; `refreshed_from_model`
    /// likewise preserves it untouched. Persistence is the app
    /// host's apply (STOP-reported hunk, T2710): when
    /// [`warp_props_differ_from_model`] reports a diff, assign
    /// `clip.stabilization =
    /// Some(merge_warp_into_stabilization_value(
    /// clip.stabilization.as_ref(), p))` plus `mark_dirty` —
    /// the merge rewrites only the nested `warp` key, preserving
    /// the legacy subset and `warpAnalysis` verbatim. There is
    /// still no native consumer to honour an edit: `preview.rs`
    /// never reads stabilization, `export.rs` derives its
    /// vidstab spec from the legacy [`StabilizationState`] only
    /// (no warp setting or analysis is read, and there is no
    /// warp/remap/displace filter builder), and no analysis
    /// worker exists natively. Sanitized by
    /// [`sanitize`](Self::sanitize) via [`sanitize_warp_props`]
    /// (percents `0..=100` with the web `50` fallback, analysis
    /// scalars finite-or-zeroed as documented there).
    pub warp: Option<WarpProps>,
    /// Auto-reframe snapshot for the Auto-reframe section (T2749,
    /// the T2742 app job): the one-shot `reframe_requested` flag
    /// plus the target settings (aspect preset / padding / motion /
    /// smoothing — see [`ReframeProps`]); `None` only on unseeded
    /// views ([`ClipPropsView::new`] — no clip to read). Only shown
    /// for video kinds when `Some` (see [`render_inspector`], after
    /// Warp Stabilizer — like Motion Tracking it has no tab-bar
    /// title).
    ///
    /// Seeding verdict (read-first, T2749): there is NO reframe
    /// props struct or typed model carrier (web keeps the settings
    /// in `AutoReframeSection` state, defaults `9:16` / padding
    /// `0.1` / motion `default` / smoothing `0.8`), so
    /// `from_model_clip*` seeds the web defaults resolved via
    /// [`reframe_props_from_model_clip`]; the clip's
    /// `transform.fitMode` stays on the model and is read by the
    /// app host at apply time for the reframe geometry.
    ///
    /// App-boundary seam (like [`motion_tracking`](Self::motion_tracking)):
    /// [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// deliberately does not write the snapshot anywhere and
    /// neither `changed_fields` list reports it, so flag/settings
    /// edits never dirty the view
    /// ([`reframe_props_differ_from_model`] always `false`);
    /// `refreshed_from_model` likewise preserves it untouched. The
    /// section's "Auto-reframe" button sets
    /// [`ReframeProps::reframe_requested`]; the app host clears
    /// the flag after handling it by spawning the grab/sample
    /// worker (`start_reframe_for_selected_clip` — see
    /// `reframe_props_from_model_clip`). Sanitized by
    /// [`sanitize`](Self::sanitize) via [`sanitize_reframe_props`]
    /// (padding `0..=1`; the request flag is preserved).
    pub reframe: Option<ReframeProps>,
    /// HSL-by-color sector snapshot for the Color section
    /// (T2784, migration 3.5.4): this clip's per-hue-sector HSL
    /// adjustments as a [`crate::color::HslSectors`] clone (eight
    /// sectors; hue degrees, saturation / luminance fractions —
    /// the stored `HslValues` scales); `None` only on unseeded
    /// views ([`ClipPropsView::new`] — no clip to read). Only
    /// shown for visual kinds when `Some` (see
    /// [`render_inspector`], after Blending — like Motion
    /// Tracking it has no tab-bar title of its own; the
    /// `"Color"` collapsing header is not a tab entry).
    ///
    /// Seeding verdict (read-first, T2784): the data is
    /// clip-local — `clip.color_grading.hsl` arrays of
    /// `model::ClipColorGrading` — so `from_model_clip*` seeds
    /// it *resolved* via [`hsl_sectors_props_from_model_clip`]:
    /// a present grading reads through
    /// `crate::color::hsl_sectors_from_color_grading` (per
    /// sector, sanitized; absent `hsl` inside a present
    /// grading reads as identity), and an absent grading
    /// (`color_grading == None`) seeds the resolved identity
    /// sectors. That absent case mirrors the scalar-HSL seed
    /// exactly: the app Color window seeds its scalar
    /// `ColorGradeState` from `color_grade_state_from_color_grading`
    /// over `unwrap_or_default()` (absent -> identity default,
    /// still a resolved panel state), and the inspector's own
    /// clip-local snapshots do the same (crop identity, T2549;
    /// blend Normal/100, T2624), so a grade can be created
    /// where none existed.
    ///
    /// Identity resolution: [`sanitize`](Self::sanitize) keeps
    /// an identity snapshot as `Some` — the scalar/crop
    /// precedent above (identity is a meaningful resolved,
    /// editable state here), NOT the preview/export effective
    /// semantics (`preview.rs` `effective_hsl_sectors` /
    /// `export.rs` `extracted_hsl_sectors` map identity to
    /// `None` = "nothing to apply"). The two resolutions are
    /// exact inverses at their own boundaries: the view keeps
    /// `Some(identity)` so the section always shows for a
    /// seeded visual clip, while the model-fed preview/export
    /// paths read the persisted grading and apply nothing for
    /// identity. [`hsl_sectors_differ_from_model`] bridges
    /// them (identity snapshot vs absent/identity model == no
    /// diff).
    ///
    /// App-boundary seam (like [`crop`](Self::crop)):
    /// [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// deliberately does not write the snapshot anywhere —
    /// `clip.color_grading` is preserved untouched — and
    /// neither `changed_fields` list reports it, so edits
    /// never dirty the view; `refreshed_from_model` likewise
    /// preserves it untouched. Persistence is the app host's
    /// job at apply time (STOP-reported hunk, beside the
    /// scalar-HSL apply in `app.rs`): when
    /// [`hsl_sectors_differ_from_model`] reports a diff, write
    /// `clip.color_grading = Some(crate::color::with_hsl_sectors(
    /// existing_or_default, sectors))` plus the dirty tail
    /// (`mark_dirty`). Sequencing warning for that hunk (from
    /// `crate::color::with_hsl_sectors`): the scalar merge
    /// (`with_color_grade_state`) broadcasts the scalar HSL
    /// over all eight sectors, so when both merges run for one
    /// edit the sector merge must land LAST for `hsl` to
    /// preserve per-sector variation. Once persisted, no
    /// further feed wiring is needed: preview already reads
    /// the sectors from the model grading (T2725,
    /// `current_preview_hsl_sectors` in `app.rs`) and export
    /// derives its LUT stage from the same carrier
    /// (T2741/T2748). Sanitized by [`sanitize`](Self::sanitize)
    /// via [`sanitize_hsl_sectors_props`] (`HslSectors::sanitize`:
    /// hue `-180..=180`, saturation / luminance `-1..=1`,
    /// non-finite -> neutral `0`).
    pub hsl_sectors: Option<crate::color::HslSectors>,
    /// Text content; only meaningful for text clips.
    pub text_content: String,
    /// Stabilization settings; only meaningful for video clips. Seeded
    /// from the model by `from_model_clip*` via [`stabilization_from_model`]
    /// (T2048; legacy subset, absent/non-object -> default) and left at
    /// the default by [`ClipPropsView::new`] (no clip to read). Written
    /// back by [`apply_to_model_clip`](Self::apply_to_model_clip) via
    /// [`stabilization_to_model`] (T2057), merging over the model's
    /// opaque value so unknown keys survive, and reported by both
    /// `changed_fields` lists as `stabilization_enabled` /
    /// `stabilization_smoothness` when those fields differ, so edits
    /// alone dirty the view until applied (see [`StabilizationState`]);
    /// no analysis runs.
    pub stabilization: StabilizationState,
    /// Text font size in px, clamped to `8..=500`; only meaningful for
    /// text clips. Maps to `model::TextStyle::font_size` /
    /// `text_clip::TextClipStyle::font_size_px` at the app boundary.
    pub font_size: f32,
    /// Text font family; only meaningful for text clips. Maps to
    /// `model::TextStyle::font_family` at the app boundary
    /// (`model::Clip` has no text style — see
    /// [`from_model_clip_with_context`](Self::from_model_clip_with_context)),
    /// so like [`font_size`](Self::font_size) it is seeded to
    /// [`DEFAULT_FONT_FAMILY`] by `from_model_clip*` (callers with a
    /// resolved text clip overwrite it, as `app.rs` does for
    /// `font_size`), is trimmed with blank falling back to the default
    /// by [`sanitize`](Self::sanitize) (see [`sanitize_font_family`]),
    /// is not written back by
    /// [`apply_to_model_clip`](Self::apply_to_model_clip), is never
    /// reported by [`changed_fields`], and is reported by
    /// `changed_fields_between_views` against a baseline view (T2304).
    pub font_family: String,
    /// Lazily loaded system-font catalog for the font-family picker
    /// (T2304): empty until the first Text-section render fills it
    /// with `crate::fonts::enumerate_fonts()` (the render holds
    /// `&mut ClipPropsView`, so the cache lives here rather than in
    /// egui temp data). An empty catalog re-enumerates on the next
    /// render (the diagnostics-label state), so newly installed fonts
    /// are picked up without reseeding. View/cache state only: never
    /// seeded from the model clip, never written back, never reported
    /// by the changed-fields lists, and untouched by
    /// [`sanitize`](Self::sanitize).
    pub font_entries: Vec<crate::fonts::FontEntry>,
    /// Horizontal text alignment: `"left" | "center" | "right"`, sanitized
    /// by [`sanitize_align`] (anything else falls back to `"center"`); only
    /// meaningful for text clips. Maps to `model::TextStyle::text_align`.
    pub align: String,
    /// Whether a background box is shown behind the text; only meaningful
    /// for text clips. When `false`, the text has no background box
    /// (`model::TextStyle::background_color` is transparent / the native
    /// style's `bg` is `None`).
    pub show_background: bool,
    /// Background-box color as RGBA (`0..=1` per channel, straight alpha);
    /// only meaningful for text clips while `show_background` is set.
    /// Maps to `text_clip::TextClipStyle::bg`.
    pub background_color: [f32; 4],
    /// Linked-group id of this clip (snapshot from
    /// `model::Clip::group_id` by `from_model_clip*`, via
    /// [`linked_group_id`]); `None` when ungrouped. Display-only in
    /// the inspector (see [`render_linked_section`]): unlike the
    /// editable fields above it is never written back by
    /// [`apply_to_model_clip`](Self::apply_to_model_clip), so a view
    /// built with [`ClipPropsView::new`] (where this is `None`) cannot
    /// accidentally clear the model's group. Sanitized by
    /// [`sanitize`](Self::sanitize) (trimmed; blank becomes `None`).
    pub group_id: Option<String>,
    /// Nested-sequence id this clip nests, when it is a nest clip
    /// (snapshot from [`nested_sequence_info`] by `from_model_clip*`:
    /// `metadata.compoundClipId`, else a `compound:`-prefixed
    /// `media_id`); `None` for ordinary clips. Display-only, exactly
    /// like [`group_id`](Self::group_id): never written back, so
    /// `media_id`/`metadata` on the model clip are preserved
    /// untouched. Sanitized like `group_id`.
    pub nested_sequence_id: Option<String>,
    /// Display name of the nested sequence in
    /// [`nested_sequence_id`](Self::nested_sequence_id), from
    /// `metadata.compoundClipName` when present; `None` when the clip
    /// carries no name (the id is then shown instead, and callers
    /// with a project sequence list can resolve the name there — see
    /// [`render_nested_sequence_section`]). Display-only, sanitized
    /// like [`group_id`](Self::group_id).
    pub nested_sequence_name: Option<String>,
    /// Audio-rack panel state for the Audio effects section (T1766);
    /// only meaningful for kinds that carry audio (see
    /// [`ClipKind::has_audio`]). State-only view state: the hosted
    /// panel ([`crate::audio_rack::render_audio_rack_panel`]) edits
    /// effects in place and runs no DSP (see its
    /// `crate::audio_rack::STATE_ONLY_NOTE`).
    ///
    /// `model::Clip` has no rack field — the model rack lives on
    /// `model::Track::audio_rack` / `model::Timeline::master_audio_rack`
    /// — so this is neither read from nor written to the model clip:
    /// `from_model_clip*` starts it from the empty default
    /// and [`apply_to_model_clip`](Self::apply_to_model_clip) leaves it
    /// unwritten, so rebuilding the view resets it. Callers holding a
    /// track/master rack seed it explicitly via
    /// `crate::audio_rack::AudioRackPanelState::from_model` and persist
    /// with `apply_to_model` (app follow-up).
    pub audio_fx: crate::audio_rack::AudioRackPanelState,
    /// Selected section-tab index (T2396): an index into
    /// [`INSPECTOR_SECTION_TITLES`] (tab index == section index,
    /// T2106/T2157), default `0` (`"Timing"`), clamped into
    /// `0..inspector_tab_count()` by [`sanitize`](Self::sanitize)
    /// via [`clamp_inspector_tab`]. The tab bar in
    /// [`render_inspector`] renders one selectable label per title
    /// and stores clicks here; a click also scrolls the named
    /// section into view for that frame (see
    /// `pending_inspector_tab_scroll`).
    ///
    /// View-only navigation state: `model::Clip` has no tab field,
    /// so it is neither read from nor written to the model clip, is
    /// never reported by either `changed_fields` list, and resets
    /// to `0` when the view is rebuilt by `from_model_clip*`.
    pub inspector_tab: usize,
}

/// Alias matching the shorthand name used for the inspector's bound struct.
pub type ClipProps = ClipPropsView;

impl ClipPropsView {
    /// Create clip props with neutral defaults for the given kind.
    ///
    /// With no model clip to read, `stabilization` stays at
    /// `StabilizationState::default()`; use `from_model_clip*` to seed
    /// it from a model clip via [`stabilization_from_model`] (T2048).
    pub fn new(kind: ClipKind, name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind,
            start_sec: DEFAULT_START_SEC,
            duration_sec: DEFAULT_DURATION_SEC,
            preserve_end: false,
            position_x: 0.0,
            position_y: 0.0,
            scale_percent: 100.0,
            scale_x_percent: 100.0,
            scale_y_percent: 100.0,
            lock_aspect: false,
            lock_ratio: DEFAULT_LOCK_RATIO,
            rotation_degrees: 0.0,
            opacity: 1.0,
            volume: 1.0,
            pan: DEFAULT_PAN,
            muted: false,
            audio_type: AudioTypeKind::None,
            speed_rate: crate::speed::DEFAULT_RATE,
            speed_keyframes: Vec::new(),
            transition: None,
            transition_cut_index: None,
            multicam: None,
            crop: None,
            loudness: None,
            motion_tracking: None,
            planar: None,
            masks: None,
            greenscreen: None,
            blend: None,
            anchor: None,
            warp: None,
            reframe: None,
            hsl_sectors: None,
            text_content: String::new(),
            stabilization: StabilizationState::default(),
            font_size: DEFAULT_FONT_SIZE,
            font_family: DEFAULT_FONT_FAMILY.to_string(),
            font_entries: Vec::new(),
            align: DEFAULT_ALIGN.to_string(),
            show_background: false,
            background_color: [0.0, 0.0, 0.0, 1.0],
            group_id: None,
            nested_sequence_id: None,
            nested_sequence_name: None,
            audio_fx: crate::audio_rack::AudioRackPanelState::default(),
            inspector_tab: 0,
        }
    }

    /// Clamp every bounded field into its valid range in place.
    ///
    /// Non-finite positions are reset to `0.0`.
    pub fn sanitize(&mut self) {
        self.start_sec = clamp_start_sec(self.start_sec);
        self.duration_sec = clamp_duration_sec(self.duration_sec);
        if !self.position_x.is_finite() {
            self.position_x = 0.0;
        }
        if !self.position_y.is_finite() {
            self.position_y = 0.0;
        }
        self.scale_x_percent = clamp_scale_percent(self.scale_x_percent);
        self.scale_y_percent = clamp_scale_percent(self.scale_y_percent);
        // `scale_percent` is a legacy mirror of the X axis: the
        // per-axis fields (edited via `set_scale_x`/`set_scale_y` in
        // the UI) are authoritative, so direct writes to the mirror
        // are overwritten here. Use `set_scale_percent` for the old
        // uniform-scale edit.
        self.scale_percent = self.scale_x_percent;
        self.lock_ratio = sanitize_lock_ratio(self.lock_ratio);
        self.rotation_degrees = clamp_rotation_degrees(self.rotation_degrees);
        self.opacity = clamp_opacity(self.opacity);
        self.volume = clamp_volume(self.volume);
        self.pan = clamp_pan(self.pan);
        // Essential Sound tag (T2825): enum states are valid by
        // construction, so sanitize is the identity
        // (`sanitize_audio_type_kind`).
        self.audio_type = sanitize_audio_type_kind(self.audio_type);
        self.speed_rate = crate::speed::clamp_rate(self.speed_rate);
        self.speed_keyframes = crate::speed::sanitize_speed_keys(&self.speed_keyframes);
        // Transition snapshot (T2331): per-kind duration clamp
        // (nested inside the global panel range, like the lib
        // section's drag bound). `transition_cut_index` needs no
        // clamp (see its field docs).
        if let Some(cut) = self.transition.as_mut() {
            cut.sanitize_per_kind();
        }
        // Multicam snapshot (T2505): trimmed ids/names, blank-id
        // angles dropped, finite offsets (see
        // `sanitize_multicam_props`); a blank source id drops the
        // whole snapshot (it can never name a rendered section).
        sanitize_multicam_view(&mut self.multicam);
        // Crop snapshot (T2549): `CropRect` invariants via
        // `sanitize_crop_props` (edges finite-or-0, clamped
        // `0.0..=0.9`, opposite pairs scaled to `<= 0.99`). Unlike
        // multicam there is no blank-id drop rule: an identity
        // snapshot is a meaningful resolved state (no crop), so
        // `Some` stays `Some`.
        if let Some(crop) = self.crop.as_mut() {
            sanitize_crop_props(crop);
        }
        // Loudness snapshot (T2582): target clamped to the web
        // `-40..=-5` LUFS range, non-finite readouts dropped (see
        // `sanitize_loudness_props`). `measure_requested` is
        // deliberately preserved: the app host clears it after
        // handling a measure click (see `loudness`).
        if let Some(loudness) = self.loudness.as_mut() {
            sanitize_loudness_props(loudness);
        }
        // Planar-tracking snapshot (T2674): corner fractions
        // clamped to `0..=1` via `sanitize_planar_props`
        // (non-finite -> the default corner component).
        // `track_requested` is deliberately preserved: the app
        // host clears it after handling a Track click (see
        // `planar`).
        if let Some(planar) = self.planar.as_mut() {
            sanitize_planar_props(planar);
        }
        // Motion-tracking snapshot (T2699): apply offsets
        // finite-or-0 and smoothing clamped to `0..=10` via
        // `sanitize_motion_tracking_props`. Both request flags
        // are deliberately preserved: the app host clears them
        // after handling a Track/Apply click (see
        // `motion_tracking`).
        if let Some(tracking) = self.motion_tracking.as_mut() {
            sanitize_motion_tracking_props(tracking);
        }
        // Mask snapshot (T2599): web mask ranges + blank/duplicate
        // id drop via `sanitize_mask_props`. `Some` stays `Some`
        // (an unresolved/empty snapshot is a meaningful honest
        // state, unlike the multicam blank-source drop).
        if let Some(masks) = self.masks.as_mut() {
            sanitize_mask_props(masks);
        }
        // Green screen snapshot (T2615): unit fields clamped to
        // `0..=1` with per-field web fallbacks via
        // `sanitize_greenscreen_props`. `Some` stays `Some`
        // (a resolved disabled snapshot is a meaningful state,
        // like the crop identity). `sample_bg_requested` is
        // deliberately preserved: the app host clears it after
        // consuming a Sample click (see `greenscreen`).
        if let Some(greenscreen) = self.greenscreen.as_mut() {
            sanitize_greenscreen_props(greenscreen);
        }
        // Blending snapshot (T2624): blend opacity clamped to
        // `0..=100` via `sanitize_blend_props` (the mode is an
        // enum, so it needs no repair). `Some` stays `Some`
        // (Normal/100 is a meaningful resolved state, like the
        // crop identity).
        if let Some(blend) = self.blend.as_mut() {
            sanitize_blend_props(blend);
        }
        // Anchor snapshot (T2624): fractions clamped to `0..=1`
        // via `sanitize_anchor_props`. `Some` stays `Some` (the
        // centred default is a meaningful resolved state).
        if let Some(anchor) = self.anchor.as_mut() {
            sanitize_anchor_props(anchor);
        }
        // Warp snapshot (T2689): percents clamped to `0..=100`
        // via `sanitize_warp_props`. `Some` stays `Some` (a
        // resolved readout — stored settings or the web defaults
        // with no analysis — is a meaningful honest state).
        if let Some(warp) = self.warp.as_mut() {
            sanitize_warp_props(warp);
        }
        // Auto-reframe snapshot (T2749): padding clamped to
        // `0..=1` via `sanitize_reframe_props`. `Some` stays
        // `Some`. `reframe_requested` is deliberately preserved:
        // the app host clears it after handling an Auto-reframe
        // click (see `reframe`).
        if let Some(reframe) = self.reframe.as_mut() {
            sanitize_reframe_props(reframe);
        }
        // HSL-by-color sectors snapshot (T2784): sector ranges
        // via `sanitize_hsl_sectors_props` (`HslSectors::sanitize`).
        // `Some` stays `Some` even at identity — the scalar/crop
        // resolved-identity precedent (see `hsl_sectors`); the
        // preview/export identity-to-`None` resolution happens
        // on the model side, downstream of this snapshot.
        if let Some(sectors) = self.hsl_sectors.as_mut() {
            sanitize_hsl_sectors_props(sectors);
        }
        self.stabilization.sanitize();
        self.font_size = clamp_font_size(self.font_size);
        // Font family (T2304): trimmed, blank -> model default. The
        // catalog cache (`font_entries`) is deliberately untouched.
        self.font_family = sanitize_font_family(&self.font_family);
        let align = sanitize_align(&self.align);
        self.align = align;
        self.background_color = clamp_rgba(self.background_color);
        // Linked/nested display snapshots (T1728): trimmed, blank -> None.
        sanitize_optional_id(&mut self.group_id);
        sanitize_optional_id(&mut self.nested_sequence_id);
        sanitize_optional_id(&mut self.nested_sequence_name);
        // Section-tab selection (T2396): clamp into the tab range so
        // a stale/forged index can never name a non-existent tab.
        self.inspector_tab = clamp_inspector_tab(self.inspector_tab);
    }

    /// Set the horizontal scale percent.
    ///
    /// The value is clamped via [`clamp_scale_percent`]. While
    /// [`lock_aspect`](Self::lock_aspect) is on, the Y axis follows at
    /// the captured [`lock_ratio`](Self::lock_ratio) (see
    /// [`linked_scale`]); while off, Y is left untouched. Either way
    /// the legacy [`scale_percent`](Self::scale_percent) mirror is
    /// synced to the new X value. The inspector sliders call this
    /// setter instead of binding the field directly.
    pub fn set_scale_x(&mut self, value: f32) {
        if self.lock_aspect {
            let (x, y) = linked_scale(true, value, self.lock_ratio);
            self.scale_x_percent = x;
            self.scale_y_percent = y;
        } else {
            self.scale_x_percent = clamp_scale_percent(value);
        }
        self.scale_percent = self.scale_x_percent;
    }

    /// Set the vertical scale percent.
    ///
    /// The value is clamped via [`clamp_scale_percent`]. While
    /// [`lock_aspect`](Self::lock_aspect) is on, the X axis follows at
    /// the captured [`lock_ratio`](Self::lock_ratio) (see
    /// [`linked_scale`]); while off, X is left untouched. The legacy
    /// [`scale_percent`](Self::scale_percent) mirror is synced to the
    /// (possibly linked) X value.
    pub fn set_scale_y(&mut self, value: f32) {
        if self.lock_aspect {
            let (x, y) = linked_scale(false, value, self.lock_ratio);
            self.scale_x_percent = x;
            self.scale_y_percent = y;
        } else {
            self.scale_y_percent = clamp_scale_percent(value);
        }
        self.scale_percent = self.scale_x_percent;
    }

    /// Set the legacy uniform scale percent (the pre-per-axis-slider
    /// edit): both axes take `value` (clamped via
    /// [`clamp_scale_percent`]) while unlocked. While
    /// [`lock_aspect`](Self::lock_aspect) is on it behaves exactly
    /// like [`set_scale_x`](Self::set_scale_x) (X leads, Y follows at
    /// the captured ratio) instead of forcing a uniform scale.
    pub fn set_scale_percent(&mut self, value: f32) {
        if self.lock_aspect {
            self.set_scale_x(value);
        } else {
            let scale = clamp_scale_percent(value);
            self.scale_x_percent = scale;
            self.scale_y_percent = scale;
            self.scale_percent = scale;
        }
    }

    /// Set the clip start (seconds), sanitized via [`clamp_start_sec`].
    ///
    /// Plain trim: the end (`start + duration`) shifts along and no
    /// neighbouring clip moves — there is deliberately no ripple.
    /// The Timing Start row reaches this setter via
    /// [`apply_start_edit`](Self::apply_start_edit) (via a `changed()`
    /// check, like the T771 scale sliders) while
    /// [`preserve_end`](Self::preserve_end) is off, instead of binding
    /// the field directly; direct writes are still repaired by
    /// [`sanitize`](Self::sanitize) / [`apply_to_model_clip`](Self::apply_to_model_clip).
    pub fn set_start_sec(&mut self, value: f64) {
        self.start_sec = clamp_start_sec(value);
    }

    /// Set the clip duration (seconds), sanitized via
    /// [`clamp_duration_sec`] (floor [`MIN_CLIP_DURATION_SEC`]).
    ///
    /// Plain trim: only this clip's end moves; the start and every
    /// neighbouring clip are left untouched (no ripple) — i.e. this
    /// edit preserves the start by construction (it touches only the
    /// duration), so the Duration row needs no preserve-start
    /// counterpart to [`preserve_end`](Self::preserve_end). See
    /// [`set_start_sec`](Self::set_start_sec) for the UI pattern.
    pub fn set_duration_sec(&mut self, value: f64) {
        self.duration_sec = clamp_duration_sec(value);
    }

    /// Set the clip start (seconds) while preserving this clip's end
    /// time (`start_sec + duration_sec`).
    ///
    /// Pair counterpart to the plain-trim
    /// [`set_start_sec`](Self::set_start_sec): the current end is
    /// captured from the *sanitized* current fields
    /// (`clamp_start_sec(start_sec) + clamp_duration_sec(duration_sec)`,
    /// so dirty/non-finite direct writes are repaired rather than
    /// poisoning the result), the new start is sanitized via
    /// [`clamp_start_sec`] (negative/non-finite -> `0.0`), and
    /// `duration_sec` is recomputed as `end - new_start`, then run
    /// through [`clamp_duration_sec`].
    ///
    /// At/past the end the new start cannot stand (it would leave a
    /// zero/negative duration), so it is pulled back to
    /// `(end - MIN_CLIP_DURATION_SEC).max(0.0)` and the duration
    /// becomes the floor. Symmetrically, a new start within the floor
    /// of the end yields a raw duration below
    /// [`MIN_CLIP_DURATION_SEC`], which the final
    /// [`clamp_duration_sec`] bumps up to the floor — in that narrow
    /// case the end moves by less than the floor instead of being
    /// preserved exactly one-for-one (at/past the end, by contrast,
    /// the pull-back keeps the end exact). Non-finite `new_start`
    /// sanitizes to `0.0` via [`clamp_start_sec`], stretching the
    /// duration to the full end.
    ///
    /// Model/UI scope: this only mutates this view's
    /// [`start_sec`](Self::start_sec)/[`duration_sec`](Self::duration_sec)
    /// pair — the existing
    /// [`apply_to_model_clip`](Self::apply_to_model_clip) still writes
    /// them out unchanged, and reaching the model clip still goes
    /// through that call. No neighbouring clip moves (plain trim, no
    /// ripple: see [`TIMING_PLAIN_TRIM_NOTE`]). UI wiring: the Timing
    /// section's "Preserve end time" checkbox binds
    /// [`preserve_end`](Self::preserve_end), and its Start row routes
    /// through [`apply_start_edit`](Self::apply_start_edit), which
    /// calls this setter while the flag is set (plain
    /// [`set_start_sec`](Self::set_start_sec) while it is off). The
    /// symmetric preserving-start edit needs no new fn and no flag:
    /// [`set_duration_sec`](Self::set_duration_sec) already preserves
    /// the start by construction (it touches only the duration), so
    /// the Duration row is unchanged.
    pub fn set_start_preserving_end(&mut self, new_start: f64) {
        let end_sec = clamp_start_sec(self.start_sec) + clamp_duration_sec(self.duration_sec);
        let mut new_start_sec = clamp_start_sec(new_start);
        if new_start_sec >= end_sec {
            new_start_sec = (end_sec - MIN_CLIP_DURATION_SEC).max(DEFAULT_START_SEC);
        }
        self.start_sec = new_start_sec;
        self.duration_sec = clamp_duration_sec(end_sec - new_start_sec);
    }

    /// Apply a Timing Start-row edit, routing by
    /// [`preserve_end`](Self::preserve_end).
    ///
    /// While the flag is on this delegates to
    /// [`set_start_preserving_end`](Self::set_start_preserving_end)
    /// (the duration is recomputed so the end time stands); while it
    /// is off (the default) it delegates to the plain-trim
    /// [`set_start_sec`](Self::set_start_sec) (the duration is
    /// untouched and the end shifts along). Duration edits do not go
    /// through here: [`set_duration_sec`](Self::set_duration_sec)
    /// preserves the start by construction. The free helper
    /// [`apply_start_edit`](crate::inspector::apply_start_edit) is
    /// this fn in `(view, new_start)` form.
    pub fn apply_start_edit(&mut self, new_start: f64) {
        if self.preserve_end {
            self.set_start_preserving_end(new_start);
        } else {
            self.set_start_sec(new_start);
        }
    }

    /// Toggle the aspect-ratio lock.
    ///
    /// Locking captures [`lock_ratio`](Self::lock_ratio) from the
    /// current per-axis scales (`scale_x / scale_y`, after
    /// [`sanitize`](Self::sanitize) so the captured values are the
    /// clamped ones). Unlocking clears the ratio back to
    /// [`DEFAULT_LOCK_RATIO`] and leaves both scales untouched, so
    /// subsequent axis edits are independent again.
    pub fn toggle_aspect_lock(&mut self) {
        if self.lock_aspect {
            self.lock_aspect = false;
            self.lock_ratio = DEFAULT_LOCK_RATIO;
        } else {
            self.sanitize();
            self.lock_ratio =
                capture_lock_ratio(self.scale_x_percent, self.scale_y_percent);
            self.lock_aspect = true;
        }
    }

    /// Background-box color for a text clip: `Some(background_color)`
    /// (channels clamped to `0..=1`, exactly as in
    /// [`sanitize`](Self::sanitize)) while `show_background` is set, or
    /// `None` for no background box. This is the value to write into
    /// `text_clip::TextClipStyle::bg` at the app boundary.
    pub fn background_color_rgba(&self) -> Option<[f32; 4]> {
        if self.show_background {
            Some(clamp_rgba(self.background_color))
        } else {
            None
        }
    }

    /// Build a view from a model clip.
    ///
    /// [`model::Clip`] has no `name`, kind, or text field — the name and
    /// kind live on the referenced `MediaItem` (resolved via `media_id`)
    /// or its track, and text content lives on the separate
    /// [`model::TextClip`]. This convenience form therefore uses
    /// `clip.media_id` as the display name and defaults `kind` to
    /// [`ClipKind::Video`]; prefer
    /// [`from_model_clip_with_context`](Self::from_model_clip_with_context)
    /// when the caller has resolved that context.
    ///
    /// Field mapping (see [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// for write-back): `position_x`/`position_y` from
    /// `transform.position.x`/`.y`, `scale_x_percent` (and its legacy
    /// mirror `scale_percent`) from `transform.scale.x * 100` and
    /// `scale_y_percent` from `transform.scale.y * 100`,
    /// `rotation_degrees` from `transform.rotation`, `opacity` as the
    /// effective rendered opacity
    /// `transform.opacity * (blend_opacity / 100)` — `blend_opacity` is
    /// on TS's `0..100` scale, absent/non-finite counts as a factor of
    /// `1.0`, and the factor is clamped to `0..=1` — `volume` from
    /// `clip.volume`, and [`start_sec`](Self::start_sec) /
    /// [`duration_sec`](Self::duration_sec) from `clip.start_time` /
    /// `clip.duration`. `lock_aspect`/`lock_ratio` start unlocked at
    /// [`DEFAULT_LOCK_RATIO`] because `model::Transform` has no lock
    /// field to read (see [`lock_aspect`](Self::lock_aspect)), and
    /// [`preserve_end`](Self::preserve_end) likewise starts off because
    /// `model::Clip` has no such routing flag to read. `pan` is seeded
    /// from the clip's `"pan"` audio effect via [`clip_pan_from_model`]
    /// (absent/disabled -> center; see [`pan`](Self::pan)), while
    /// `muted` starts unmuted because `model::Clip` has no per-clip
    /// muted field to read (see [`muted`](Self::muted)).
    /// `stabilization` is seeded from
    /// `model::Clip::stabilization` via [`stabilization_from_model`]
    /// (T2048; legacy `{enabled, strength}` subset, absent/non-object
    /// -> `StabilizationState::default`) and written back by
    /// [`apply_to_model_clip`](Self::apply_to_model_clip) via
    /// [`stabilization_to_model`] (T2057; see [`StabilizationState`]).
    /// `speed_rate` is seeded from `clip.speed` via
    /// [`clip_speed_rate_from_model`] (`None` -> `1.0×`) and written
    /// back by [`apply_to_model_clip`](Self::apply_to_model_clip) on
    /// a sanitized diff (T2335; see [`speed_rate`](Self::speed_rate));
    /// `speed_keyframes` are seeded as a preview snapshot only.
    /// The T1728 display snapshots
    /// are read here, though: [`group_id`](Self::group_id) from
    /// `clip.group_id` (see [`linked_group_id`]) and
    /// [`nested_sequence_id`](Self::nested_sequence_id) /
    /// [`nested_sequence_name`](Self::nested_sequence_name) from
    /// [`nested_sequence_info`]. [`audio_fx`](Self::audio_fx) likewise
    /// starts from the empty default: `model::Clip` has no rack field
    /// to read (the rack lives on the track / timeline master — see
    /// the field docs). The Transition snapshot
    /// ([`transition`](Self::transition) /
    /// [`transition_cut_index`](Self::transition_cut_index), T2331)
    /// likewise starts unseeded: `model::Clip` has no transition
    /// fields and this context carries no track to read them from
    /// (see those fields). Bounded fields are clamped by
    /// [`sanitize`](Self::sanitize).
    pub fn from_model_clip(clip: &model::Clip) -> Self {
        Self::from_model_clip_with_kind(clip, ClipKind::Video)
    }

    /// Build a view from a model clip with an explicit kind context.
    ///
    /// Use this when the kind was resolved from the media item
    /// (`clip.media_id` -> `MediaItem.media_type`, see
    /// `ClipKind::from(model::MediaType)`) or from the owning track
    /// (`model::TrackType`). The name falls back to `clip.media_id`.
    pub fn from_model_clip_with_kind(clip: &model::Clip, kind: ClipKind) -> Self {
        Self::from_model_clip_with_context(clip, kind, clip.media_id.clone())
    }

    /// Build a view from a model clip with explicit kind and name context.
    ///
    /// `name` should be the referenced media item's name when the caller
    /// has resolved `clip.media_id`; `text_content` is left empty because
    /// [`model::Clip`] carries no text (see [`model::TextClip`]), and the
    /// remaining text fields (`font_size`, `font_family`, `align`,
    /// `show_background`, `background_color`) likewise start from their
    /// neutral defaults (`font_family` to [`DEFAULT_FONT_FAMILY`]); the
    /// font catalog cache (`font_entries`) likewise starts empty and is
    /// loaded lazily on first Text render (T2304).
    pub fn from_model_clip_with_context(
        clip: &model::Clip,
        kind: ClipKind,
        name: impl Into<String>,
    ) -> Self {
        // Effective rendered opacity: TS multiplies `transform.opacity`
        // by the `blend_opacity / 100` factor (see `blend_opacity_factor`).
        let opacity = clip.transform.opacity * blend_opacity_factor(clip.blend_opacity);
        // Linked/nested display snapshots (T1728): read from the model
        // clip once here; `apply_to_model_clip` never writes them back.
        let (nested_sequence_id, nested_sequence_name) = match nested_sequence_info(clip) {
            Some(info) => (Some(info.sequence_id), info.sequence_name),
            None => (None, None),
        };
        let mut view = Self {
            name: name.into(),
            kind,
            start_sec: clip.start_time,
            duration_sec: clip.duration,
            // `model::Clip` has no preserve-end routing flag to read,
            // so the Timing Start row starts in plain-trim mode —
            // like `lock_aspect` below.
            preserve_end: false,
            position_x: clip.transform.position.x as f32,
            position_y: clip.transform.position.y as f32,
            scale_percent: clip.transform.scale.x as f32 * 100.0,
            scale_x_percent: clip.transform.scale.x as f32 * 100.0,
            scale_y_percent: clip.transform.scale.y as f32 * 100.0,
            // `model::Transform` has no lock/aspect field to read
            // (`fit_mode` is a contain/cover/stretch enum; `extra` is
            // preserved untouched, never guessed at), so the lock
            // starts unlocked with the neutral ratio.
            lock_aspect: false,
            lock_ratio: DEFAULT_LOCK_RATIO,
            rotation_degrees: clip.transform.rotation as f32,
            opacity: opacity as f32,
            volume: clip.volume as f32,
            // `pan` (T2233): seeded from the clip's `"pan"` audio
            // effect (`params.value`, clamped `-1..=1`; absent or
            // disabled -> center) via `clip_pan_from_model` — the
            // canonical per-clip pan form, mirroring the web
            // inspector and the native mixdown extractor. `muted`
            // has no per-clip model field (it exists only
            // track-level, `Track::muted`), so it starts unmuted.
            // `surround_pan`/`automation.pan` are preserved untouched
            // on write-back, never guessed at.
            pan: clip_pan_from_model(clip),
            muted: false,
            // Essential Sound tag (T2825): seeded *resolved* from
            // the clip's own `audio_type` here (absent/unknown ->
            // untagged — see `audio_type_kind_from_model_clip`) —
            // clip-local data, so no app-host resolution is needed.
            // Model-backed: `apply_to_model_clip` writes it on a
            // canonical diff for audio-carrying kinds (see
            // `audio_type`).
            audio_type: audio_type_kind_from_model_clip(clip),
            // Speed snapshot (T2285 seed, T2335 write-back): base
            // rate from `clip.speed` via the canonical read
            // (`None` -> neutral `1.0×`, clamped `0.1..=4.0`, as in
            // the app Speed window's seeding) and the ramp keys
            // sanitized onto `SpeedKey`s. The rate is model-backed
            // (`apply_to_model_clip` writes it on a sanitized diff
            // — see `speed_rate`); the keys stay preview-only and
            // are never written back.
            speed_rate: clip_speed_rate_from_model(clip),
            speed_keyframes: speed_keyframes_from_model(clip),
            // `model::Clip` has no transition fields and this
            // context carries no track/transitions list, so the
            // Transition snapshot starts unseeded (`None`/`None`) —
            // callers holding the owning track seed both fields
            // (see `transition`).
            transition: None,
            transition_cut_index: None,
            // Multicam tag snapshot (T2505): seeded tag-only
            // (unresolved) from `clip.metadata` here — angles/offsets/
            // audio live on the project source, which this context
            // never receives; the app host resolves it via
            // `multicam_props_from_clip_and_sources` (see `multicam`).
            multicam: multicam_props_from_model_clip(clip),
            // Crop snapshot (T2549): seeded *resolved* from the
            // clip's own `transform.crop` here (absent -> resolved
            // identity) — the data is clip-local, so unlike multicam
            // no app-host resolution is needed (the host re-seeds
            // the same helper anyway; see `crop`).
            crop: crop_props_from_model_clip(clip),
            // Loudness snapshot (T2582): seeded unmeasured here —
            // `model::Clip` carries no loudness target or readout
            // (see `loudness`); the app host replaces the readouts
            // from the source media item's measured `LoudnormStats`.
            loudness: loudness_props_from_model_clip(clip),
            motion_tracking: motion_tracking_props_from_model_clip(clip),
            // Planar-tracking snapshot (T2674): seeded at the
            // inset-10% default here — `model::Clip` carries no
            // planar anchor storage (see `planar`).
            planar: planar_props_from_model_clip(clip),
            // Mask snapshot (T2599): seeded *unresolved* here —
            // masks are project-level data (the typed
            // `Project.masks` carrier) and this context has no
            // project to read them from; the app host resolves it
            // via `mask_props_from_model_project` (see `masks`).
            masks: mask_props_from_model_clip(clip),
            // Green screen snapshot (T2615): seeded *resolved*
            // from the clip's `"chromaKey"` effect params when
            // present, else its typed `chroma_key` settings, else
            // the disabled defaults — clip-local data, so no
            // app-host resolution is needed (see `greenscreen`).
            greenscreen: greenscreen_props_from_model_clip(clip),
            // Blending snapshot (T2624): seeded *resolved* from
            // the clip's own `blend_mode` / `blend_opacity`
            // (absent/unknown mode -> Normal, absent opacity ->
            // 100) — clip-local data, so no app-host resolution
            // is needed (see `blend`).
            blend: blend_props_from_model_clip(clip),
            // Anchor snapshot (T2624): seeded *resolved* from
            // the clip's own `transform.anchor` (clamped
            // fractions, non-finite -> 0.5 — see `anchor`).
            anchor: anchor_props_from_model_clip(clip),
            // Warp snapshot (T2689): seeded *resolved* from the
            // clip's opaque stabilization value (`warp` /
            // `warpAnalysis` nested keys — see `warp`) — the
            // data is clip-local, so no app-host resolution is
            // needed.
            warp: warp_props_from_model_clip(clip),
            // Auto-reframe snapshot (T2749): seeded at the web
            // defaults here — `model::Clip` carries no reframe
            // settings storage (see `reframe`); the clip's
            // `transform.fitMode` is read at apply time by the
            // app host, not seeded into the snapshot.
            reframe: reframe_props_from_model_clip(clip),
            // HSL-by-color sectors snapshot (T2784): seeded
            // *resolved* from the clip's own `color_grading.hsl`
            // arrays via `hsl_sectors_props_from_model_clip`
            // (present grading -> per-sector read, absent ->
            // resolved identity — the scalar/crop identity-seed
            // precedent; see `hsl_sectors`). Clip-local data, so
            // no app-host resolution is needed.
            hsl_sectors: hsl_sectors_props_from_model_clip(clip),
            text_content: String::new(),
            // Read bridge (T2048): seed from the model's legacy
            // `{enabled, strength}` subset via `stabilization_from_model`
            // (absent/non-object -> neutral default). Write-back is
            // wired in `apply_to_model_clip` via `stabilization_to_model`
            // (T2057) — see `StabilizationState` / `changed_fields`.
            stabilization: stabilization_from_model(clip),
            // `model::Clip` carries no text style either (that lives on
            // the separate `model::TextClip`), so the text fields start
            // from their neutral defaults (`48px`, centered, no
            // background) — callers with a resolved text clip overwrite
            // them, as `app.rs` does for `text_content`.
            font_size: DEFAULT_FONT_SIZE,
            font_family: DEFAULT_FONT_FAMILY.to_string(),
            font_entries: Vec::new(),
            align: DEFAULT_ALIGN.to_string(),
            show_background: false,
            background_color: [0.0, 0.0, 0.0, 1.0],
            group_id: linked_group_id(clip),
            nested_sequence_id,
            nested_sequence_name,
            // `model::Clip` has no rack field (the rack lives on the
            // track / timeline master), so the Audio effects panel
            // starts empty; callers seed it via
            // `AudioRackPanelState::from_model` (see the field docs).
            audio_fx: crate::audio_rack::AudioRackPanelState::default(),
            // Section-tab navigation (T2396) is view-only state with
            // no model counterpart, so a freshly built view starts
            // on the first tab (`"Timing"`).
            inspector_tab: 0,
        };
        view.sanitize();
        view
    }

    /// Write this view's editable fields back into a model clip.
    ///
    /// Writes `clip.volume`, the timing fields `clip.start_time` /
    /// `clip.duration` (from [`start_sec`](Self::start_sec) /
    /// [`duration_sec`](Self::duration_sec), sanitized via
    /// [`clamp_start_sec`] / [`clamp_duration_sec`] exactly as in
    /// [`sanitize`](Self::sanitize)), and the `transform` fields
    /// `position.x`/`.y`, `scale.x`/`scale.y` (the per-axis
    /// `scale_x_percent`/`scale_y_percent`, divided by 100; the legacy
    /// `scale_percent` mirror is ignored), `rotation`, and `opacity`.
    /// Values are clamped exactly as in [`sanitize`](Self::sanitize)
    /// without mutating `self`.
    ///
    /// Opacity: `clip.blend_opacity` is preserved untouched — it stays
    /// on TS's `0..100` scale (or `None`), because TS consumers render
    /// `transform.opacity * blend_opacity / 100`, so writing the view's
    /// `0..=1` opacity into both fields would double-apply it. Instead
    /// `transform.opacity = view_opacity / factor`, where `factor` is
    /// the clamped `blend_opacity / 100` (or `1.0` when absent), clamped
    /// to `0..=1`. Two consequences: if `factor < 1` and the view opacity
    /// exceeds it, `transform.opacity` saturates at `1.0` and the
    /// achievable effective opacity maxes out at `factor`; if
    /// `factor == 0` (`blend_opacity` of `0`, clamped from below) the
    /// clip renders always transparent, so `transform.opacity` is left
    /// unchanged and this slider is effectively inert until the blend
    /// opacity is raised elsewhere.
    ///
    /// The aspect lock is likewise view-only: `model::Transform` has
    /// no lock field (`fit_mode` is a contain/cover/stretch enum, not
    /// a scale-edit lock), so `lock_aspect`/`lock_ratio` are written
    /// nowhere and the model's flattened `transform.extra` map is
    /// preserved untouched rather than guessed at — rebuilding the
    /// view resets the lock to unlocked. The per-axis scales the lock
    /// produces are written like any other scale edit (above).
    ///
    /// Pan is written as the clip's `"pan"` audio effect via
    /// [`set_clip_pan`] (T2233): an existing `"pan"` effect in the
    /// target list (`audio_effects` if non-empty, else legacy
    /// `effects`) is re-enabled with `params.value` set to the clamped
    /// view pan — kept (at `0`) even when reset to center, following
    /// the web inspector's unconditional upsert
    /// (`PrimaryAudioProperties.tsx:334`); a center pan with no
    /// existing effect creates none. `model::Clip` has no scalar pan
    /// (`surround_pan` is an untyped, not-yet-ported `Option<Value>`;
    /// `automation.pan` is a lane), and both are preserved untouched.
    /// `muted`, by contrast, still has no per-clip model field
    /// (`Track::muted` is track-level), so it is view-only here — not
    /// written anywhere and lost on save. Muting never zeroes
    /// `clip.volume`: the edited volume is written as-is (the UI
    /// merely disables the volume slider while muted).
    ///
    /// `preserve_end` is likewise view-only: `model::Clip` has no such
    /// Start-row routing flag, so it is written nowhere (rebuilding the
    /// view resets it to off) — only the start/duration pair it
    /// produced is written, like any other timing edit. `name`,
    /// `kind`, and the text fields (`text_content`, `font_size`,
    /// `font_family`, `align`, `show_background`, `background_color`)
    /// have no
    /// [`model::Clip`] field to write to (name/kind come from the
    /// media/track context, text style lives on [`model::TextClip`] /
    /// its `TextStyle`), so they are view-only here.
    /// `stabilization` is written by this adapter (T2057): seeding
    /// reads it (`from_model_clip*` via [`stabilization_from_model`],
    /// T2048) and this fn calls [`stabilization_to_model`], which
    /// delegates to the bridge ([`apply_stabilization_to_model_clip`])
    /// to persist only the legacy `{enabled, strength}` subset,
    /// merged over the clip's existing opaque `Option<Value>` so
    /// unknown keys (`cropMode`, `warp`/`warpAnalysis`, ...) survive
    /// untouched — including across a disable, which still writes
    /// `{"enabled": false, "strength": …}` rather than clearing the
    /// field. This adapter itself runs no analysis — stabilization is
    /// applied at export (see [`STABILIZATION_UNAVAILABLE_NOTE`]).
    /// Both `changed_fields`
    /// lists report `stabilization_enabled` /
    /// `stabilization_smoothness` when those view fields differ from
    /// the model-derived (or baseline) state, so a
    /// stabilization-only edit dirties the view until applied. The
    /// T1728 linked/nested display
    /// snapshots ([`group_id`](Self::group_id),
    /// [`nested_sequence_id`](Self::nested_sequence_id)) are likewise
    /// not written: `clip.group_id`, `clip.media_id`, and
    /// `clip.metadata` are preserved untouched, so a default
    /// (`None`) snapshot can never clear a real link/nest.
    /// [`audio_fx`](Self::audio_fx) is likewise not written (T1766):
    /// `model::Clip` has no rack field — the rack lives on the track /
    /// timeline master — so persistence goes through
    /// `crate::audio_rack::AudioRackPanelState::apply_to_model` at the
    /// app boundary, not through this adapter.
    /// [`speed_rate`](Self::speed_rate) is written here (T2335,
    /// closing the T2285 seam; T2233 pan pattern): when the
    /// `clamp_rate`-sanitized view rate differs from the canonical
    /// model read ([`clip_speed_rate_from_model`] — the same
    /// derivation the app Speed window seeds from, T2244),
    /// `clip.speed = Some(rate)`; on a sanitized-equal compare the
    /// stored spelling is left untouched, so a seeded `1.0` never
    /// materializes a `Some(1.0)` over a model `None` (and an
    /// out-of-range stored rate is not churned to its clamped
    /// spelling) just because another field was applied. Both
    /// `changed_fields` lists report `"speed_rate"` on the same
    /// diff, so a preset-only edit passes the app write-back gate
    /// (`has_unsynced_changes`). [`speed_keyframes`](Self::speed_keyframes),
    /// by contrast, are still never written: the Speed section
    /// previews the ramp and offers no key editing, so
    /// `clip.speed_keyframes` is preserved untouched here (ramp
    /// writing is [`apply_speed_keyframes_to_model`]'s, via the
    /// speed panel). [`transition`](Self::transition) /
    /// [`transition_cut_index`](Self::transition_cut_index) are
    /// likewise not written (T2331 seam): a `model::Clip` has no
    /// transition storage and this adapter takes no track, so a cut
    /// can only be persisted by upserting a `model::Transition` on
    /// the owning track at the app boundary
    /// (`crate::transitions::apply_transition_cuts_to_track`, T2303;
    /// T2465: the app host does exactly that for a seeded snapshot
    /// pair — this adapter still does not); the model's track
    /// transitions are untouched by this adapter.
    /// [`multicam`](Self::multicam) is likewise not written (T2505
    /// seam): angles/offsets/audio mode live on the project-level
    /// `model::Project::multicam_sources`, which this adapter cannot
    /// reach (it takes only `&mut model::Clip`), and the clip's own
    /// `metadata.multicam` tag is preserved untouched — the app host
    /// applies multicam edits against the source at its boundary
    /// (see that field). [`crop`](Self::crop) is likewise not
    /// written (T2549 seam, multicam-shaped even though the crop is
    /// clip-local): `clip.transform.crop` — including unknown
    /// `Crop::extra` keys — is preserved untouched; the app host
    /// diffs with [`crop_props_differ_from_model`] and writes
    /// [`CropProps::to_model_crop_option`] at its boundary (see that
    /// field). [`masks`](Self::masks) is likewise not written
    /// (T2599 seam, read-only): masks live at project level in
    /// the typed `model::Project::masks` carrier, which this
    /// adapter cannot reach (it takes only `&mut model::Clip`) —
    /// the stored carrier is preserved untouched and the section
    /// edits nothing to apply yet (see that field).
    /// [`greenscreen`](Self::greenscreen) is likewise not written
    /// (T2615 seam, crop-shaped): `clip.chroma_key` and every
    /// `clip.effects` entry are preserved untouched; the app host
    /// diffs with [`greenscreen_props_differ_from_model`] and
    /// writes [`GreenScreenProps::to_model_chroma_key_option`] at
    /// its boundary (see that field). [`blend`](Self::blend) is
    /// likewise not written (T2624 seam, crop-shaped):
    /// `clip.blend_mode` / `clip.blend_opacity` are preserved
    /// untouched; the app host diffs with
    /// [`blend_props_differ_from_model`] and writes
    /// [`BlendProps::to_model_blend_mode_option`] /
    /// [`BlendProps::to_model_blend_opacity_option`] *after*
    /// this adapter at its boundary (see that field for the
    /// sequencing warning). [`anchor`](Self::anchor) is likewise
    /// not written (T2624 seam): every
    /// `clip.transform.anchor` component and its unknown
    /// `Point::extra` keys are preserved untouched; the app host
    /// diffs with [`anchor_props_differ_from_model`] and assigns
    /// [`AnchorProps::to_model_anchor_pair`] components at its
    /// boundary (see that field). [`hsl_sectors`](Self::hsl_sectors)
    /// is likewise not written (T2784 seam, crop-shaped):
    /// `clip.color_grading` is preserved untouched; the app host
    /// diffs with [`hsl_sectors_differ_from_model`] and writes
    /// `crate::color::with_hsl_sectors` at its boundary (see
    /// that field).
    /// [`audio_type`](Self::audio_type) *is* written here (T2825,
    /// the T2233 pan / T2335 speed pattern): for audio-carrying
    /// kinds only, when [`audio_type_differs_from_model`] reports a
    /// canonical diff, `clip.audio_type =
    /// kind.to_model_option()` (untagged -> absent); non-audio
    /// kinds and canonical-equal tags (including an unknown stored
    /// spelling seeded as untagged) leave the stored field
    /// untouched. Both `changed_fields` lists report `"audio_type"`
    /// on the same diff. `clip.metadata` (including any web
    /// `essentialSound` state) is preserved untouched — tagging
    /// only in this slice. All other
    /// model fields (identity, in/out points, other
    /// effects, ...) are left untouched.
    ///
    /// Timing is plain-trim semantics: writing `start_time`/`duration`
    /// moves this clip's end (`start_time + duration`) but never
    /// ripples — neighbouring clips and this clip's in/out points are
    /// untouched (see [`TIMING_PLAIN_TRIM_NOTE`]).
    ///
    /// App wiring note: `app.rs` `reconcile_inspector` currently
    /// rebuilds the props via [`ClipPropsView::new`] and syncs back
    /// only name/text (partial reconcile, T823), so it does not yet
    /// call `from_model_clip*` / this fn wholesale — timing written
    /// here reaches the model clip once that reconcile is completed.
    /// This fn remains the model-side contract regardless.
    pub fn apply_to_model_clip(&self, clip: &mut model::Clip) {
        let position_x = if self.position_x.is_finite() {
            self.position_x
        } else {
            0.0
        };
        let position_y = if self.position_y.is_finite() {
            self.position_y
        } else {
            0.0
        };
        let scale_x = clamp_scale_percent(self.scale_x_percent) / 100.0;
        let scale_y = clamp_scale_percent(self.scale_y_percent) / 100.0;
        let opacity = clamp_opacity(self.opacity);

        // Written even while `muted`: mute is view-only state and must
        // not destroy the stored volume (the slider is only disabled).
        clip.volume = clamp_volume(self.volume) as f64;
        // Pan write-back (T2233): upsert the `"pan"` audio effect
        // (see `set_clip_pan`): created only for a non-center pan,
        // updated/re-enabled whenever a `"pan"` effect already exists
        // in the target list — including a reset to center, which
        // keeps the effect at `value: 0` (web upsert semantics).
        set_clip_pan(clip, self.pan);
        // Speed write-back (T2335, T2233 pan pattern): write
        // `Some(rate)` only on a sanitized diff against the
        // canonical model read, so an untouched/neutral rate
        // (`None` model vs seeded `1.0` view, or an out-of-range
        // stored rate vs its clamped seed) is never churned by an
        // unrelated apply. `speed_keyframes` are deliberately not
        // written (preview-only — see the doc comment).
        let speed_rate = crate::speed::clamp_rate(self.speed_rate);
        if speed_rate != clip_speed_rate_from_model(clip) {
            clip.speed = Some(speed_rate);
        }
        // Essential Sound tag write-back (T2825, T2233/T2335
        // pattern): audio-carrying kinds only, differ-gated on the
        // canonical model spelling, so an untouched tag (or an
        // unknown stored spelling seeded as untagged) is never
        // churned by an unrelated apply, and a non-audio view can
        // never stamp a tag. Untagged writes the absent spelling.
        if self.kind.has_audio() && audio_type_differs_from_model(self.audio_type, clip) {
            clip.audio_type = self.audio_type.to_model_option();
        }
        // Timing: plain trim of this clip only — neighbouring clips
        // (and this clip's in/out points) are never moved here.
        clip.start_time = clamp_start_sec(self.start_sec);
        clip.duration = clamp_duration_sec(self.duration_sec);
        // `clip.blend_opacity` is deliberately not written: TS applies it
        // (on its 0..100 scale) on top of `transform.opacity`, so only
        // `transform.opacity` is back-solved from the view's effective
        // opacity. A zero factor renders always transparent regardless of
        // `transform.opacity`; leave it unchanged (slider inert).
        let factor = blend_opacity_factor(clip.blend_opacity);
        if factor > 0.0 {
            clip.transform.opacity = (opacity as f64 / factor).clamp(0.0, 1.0);
        }
        clip.transform.position.x = position_x as f64;
        clip.transform.position.y = position_y as f64;
        clip.transform.scale.x = scale_x as f64;
        clip.transform.scale.y = scale_y as f64;
        // `lock_aspect`/`lock_ratio` are deliberately not written:
        // `model::Transform` has no lock field to write them to (see
        // the doc comment above). `preserve_end` is likewise not
        // written: `model::Clip` has no such routing flag — only the
        // start/duration pair it produced, written above.
        clip.transform.rotation = clamp_rotation_degrees(self.rotation_degrees) as f64;
        // `speed_keyframes` are deliberately not written (preview
        // only, see the doc comment); the base `speed` was written
        // above on a sanitized diff (T2335).
        // `transition`/`transition_cut_index` are likewise
        // deliberately not written (T2331 seam, see the doc
        // comment): a model clip has no transition storage.
        // `crop` is likewise deliberately not written (T2549 seam,
        // see the doc comment): `clip.transform.crop` is preserved
        // untouched — unknown `Crop::extra` keys included — and the
        // app host writes it at apply time on a
        // `crop_props_differ_from_model` diff.
        // `masks` is likewise deliberately not written (T2599
        // seam, see the doc comment): it is read-only project-level
        // state with no `model::Clip` storage; the clip — opaque
        // `object_removal` included — is preserved untouched.
        // `blend` is likewise deliberately not written (T2624
        // seam, see the doc comment): `clip.blend_mode` /
        // `clip.blend_opacity` are preserved untouched — the app
        // host writes them *after* this adapter on a
        // `blend_props_differ_from_model` diff (writing first
        // would re-derive `transform.opacity` above against the
        // new blend factor).
        // `anchor` is likewise deliberately not written (T2624
        // seam, see the doc comment): `clip.transform.anchor`
        // (components and `Point::extra` alike) is preserved
        // untouched — the app host assigns the snapshot's pair
        // on an `anchor_props_differ_from_model` diff.
        // `hsl_sectors` is likewise deliberately not written
        // (T2784 seam, see the doc comment): `clip.color_grading`
        // is preserved untouched — the app host writes it via
        // `crate::color::with_hsl_sectors` on an
        // `hsl_sectors_differ_from_model` diff.
        // The text fields (`text_content`, `font_size`, `font_family`,
        // ...) are likewise deliberately not written: `model::Clip`
        // has no text style (it lives on `model::TextClip`), so — like
        // `font_size` — `font_family` syncs at the app boundary only.
        // Stabilization write-back (T2057): delegate to the T2020
        // view-level bridge, which merges the legacy
        // `{enabled, strength}` subset over the clip's existing opaque
        // value so unknown keys (`cropMode`, `warp`/`warpAnalysis`, ...)
        // are preserved untouched. `self` is only borrowed, so a dirty
        // smoothness is clamped/fallen back on write without mutating
        // the view (see `stabilization_to_model`).
        stabilization_to_model(clip, self);
    }
}

impl Default for ClipPropsView {
    fn default() -> Self {
        Self::new(ClipKind::Video, String::new())
    }
}

/// Apply a Timing Start-row edit to `view`, routing by
/// [`ClipPropsView::preserve_end`].
///
/// Free-helper form of
/// [`ClipPropsView::apply_start_edit`]: while `preserve_end` is set the
/// edit goes through [`ClipPropsView::set_start_preserving_end`] (the
/// end time stands, the duration is recomputed); while it is off (the
/// default) it goes through the plain-trim
/// [`ClipPropsView::set_start_sec`] (the duration is untouched). The
/// Timing section's Start row calls this helper on DragValue
/// `changed()`; the Duration row is unchanged because
/// [`ClipPropsView::set_duration_sec`] preserves the start by
/// construction.
pub fn apply_start_edit(view: &mut ClipPropsView, new_start: f64) {
    view.apply_start_edit(new_start);
}

/// Sanitize one canvas-position component as in
/// [`ClipPropsView::sanitize`] / [`ClipPropsView::apply_to_model_clip`]:
/// finite values are kept verbatim (positions have no range clamp)
/// and non-finite input falls back to `0.0`.
fn sanitize_position_value(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// Names of the model-backed view fields whose sanitized value differs
/// from the corresponding [`model::Clip`] value (dirty detection for
/// inspector sync-back, T1252; guards the T946 rebuild hazard).
///
/// Scope is exactly the fields [`ClipPropsView::apply_to_model_clip`]
/// writes, in this deterministic order: `start_sec`, `duration_sec`,
/// `position_x`, `position_y`, `scale_x_percent`, `scale_y_percent`,
/// `rotation_degrees`, `opacity`, `volume`, `pan`, `audio_type`
/// (T2825; audio-carrying kinds only), `speed_rate`
/// (T2335), `stabilization_enabled`, `stabilization_smoothness`.
/// View-only fields have no model value to compare against and are
/// never reported: `name` / `kind` (media/track context), the legacy
/// `scale_percent` mirror (ignored on write-back, derived from
/// `scale_x_percent` by [`ClipPropsView::sanitize`]),
/// `lock_aspect` / `lock_ratio`, `preserve_end` (the Timing Start-row
/// routing flag; only the start/duration pair it produces is
/// model-backed), `muted`, `speed_keyframes` (the Speed section's
/// preview-only ramp snapshot, T2285 — never edited by the section
/// and not written back by [`ClipPropsView::apply_to_model_clip`],
/// so it has no model-backed entry here; the base rate
/// `speed_rate` *is* model-backed since T2335, see below),
/// `audio_type` *is* model-backed since T2825 for audio-carrying
/// kinds (see below; never reported for image/text kinds),
/// `transition` / `transition_cut_index` (the Transition section's
/// caller-seeded view-only snapshot, T2331 — not written back by
/// [`ClipPropsView::apply_to_model_clip`], and `model::Clip` has no
/// transition field to compare against, so neither has a
/// model-backed entry here),
/// `multicam` (the Multicam section's caller-seeded source snapshot,
/// T2505 — not written back by
/// [`ClipPropsView::apply_to_model_clip`], and the source data lives
/// on `model::Project::multicam_sources`, not on the clip, so it has
/// no model-backed entry here either; the host diffs against the
/// source via [`multicam_props_differ_from_source`]),
/// `crop` (the Crop section's model-seeded snapshot, T2549 — also
/// not written back by
/// [`ClipPropsView::apply_to_model_clip`]; although the crop lives
/// on the clip at `transform.crop`, the app-boundary seam keeps it
/// out of this list exactly like `multicam`, and the host diffs it
/// against the clip via [`crop_props_differ_from_model`]),
/// `greenscreen` (the Green Screen section's snapshot, T2615 —
/// also not written back by
/// [`ClipPropsView::apply_to_model_clip`]; although the settings
/// live on the clip at `chroma_key` / in a `"chromaKey"` effect,
/// the app-boundary seam keeps it out of this list exactly like
/// `crop`, and the host diffs it against the clip via
/// [`greenscreen_props_differ_from_model`]),
/// `blend` (the Blending section's snapshot, T2624 — also
/// not written back by [`ClipPropsView::apply_to_model_clip`];
/// although the mode/opacity live on the clip at
/// `blend_mode` / `blend_opacity`, the app-boundary seam keeps
/// it out of this list exactly like `crop`, and the host diffs
/// it against the clip via [`blend_props_differ_from_model`]),
/// `anchor` (the Transform section's anchor snapshot, T2624 —
/// likewise not written back here although it lives at
/// `transform.anchor`; the host diffs it via
/// [`anchor_props_differ_from_model`]),
/// `hsl_sectors` (the Color section's sector snapshot, T2784 —
/// likewise not written back here although the sectors live at
/// `color_grading.hsl`; the host diffs it via
/// [`hsl_sectors_differ_from_model`]), and
/// `text_content` / `font_size` /
/// `font_family` / `align` / `show_background` / `background_color`
/// (plus the `font_entries` picker cache and the `inspector_tab`
/// section-tab navigation index, which are not clip state).
///
/// Both sides are sanitized with the same clamp helpers used by
/// [`ClipPropsView::sanitize`], `from_model_clip*`, and
/// `apply_to_model_clip`, then compared with exact `==` — there is
/// deliberately no epsilon tolerance (matching the file's exact-value
/// test conventions): a one-ulp difference counts as changed, while
/// values that sanitize to the same thing (e.g. a NaN view position
/// vs a model position of `0.0`, or an out-of-range view opacity of
/// `2.0` vs a model effective opacity of `1.0`) do not. The model
/// side mirrors the `from_model_clip*` derivation exactly (including
/// the `f64 -> f32` casts), so a view freshly built by
/// `from_model_clip*` always reports no changes. Opacity compares the
/// *effective* rendered opacity
/// (`transform.opacity * blend_opacity_factor(clip.blend_opacity)`),
/// with `clip.blend_opacity` itself left out of the comparison just
/// as `apply_to_model_clip` preserves it untouched.
///
/// Pan (T2233): `pan` compares the clamped view pan against
/// [`clip_pan_from_model`] (the same derivation `from_model_clip*`
/// seeds from), so a pan-only edit dirties the view
/// ([`has_unsynced_changes`] is `true`) until `apply_to_model_clip`
/// upserts the `"pan"` effect, and a freshly seeded view reports no
/// `pan` entry (absent/disabled effect == center).
///
/// Speed (T2335): `speed_rate` compares the `clamp_rate`-sanitized
/// view rate against [`clip_speed_rate_from_model`] (the same
/// canonical derivation `from_model_clip*` seeds from and the app
/// Speed window's `speed_state_for_model_clip` uses), so a
/// preset-only edit dirties the view until `apply_to_model_clip`
/// writes `clip.speed`, and a freshly seeded view reports no entry
/// (`None` model speed == seeded `1.0`; an out-of-range stored rate
/// == its clamped seed). The entry is named for the view field —
/// the list's convention (`start_sec`, `scale_x_percent`, ...) —
/// not for the model field `speed`.
///
/// Essential Sound tag (T2825): `audio_type` is reported only for
/// audio-carrying kinds ([`ClipKind::has_audio`]), comparing
/// [`AudioTypeKind::to_model_option`] of the view tag against the
/// canonical seeded spelling ([`audio_type_kind_from_model_clip`]
/// — see [`audio_type_differs_from_model`]), so a tag-only edit
/// dirties the view until `apply_to_model_clip` writes
/// `clip.audio_type`, a freshly seeded view is clean (including
/// over an unknown stored spelling, which seeds untagged and is
/// preserved), and image/text views never report it.
///
/// Stabilization (T2057): `stabilization_enabled` compares
/// `view.stabilization.enabled` verbatim against the model-derived
/// state from [`stabilization_from_model`] (the same derivation
/// `from_model_clip*` seeds from, T2048);
/// `stabilization_smoothness` compares `clamp_smoothness`-sanitized
/// smoothness on both sides. A stabilization-only edit therefore
/// dirties the view ([`has_unsynced_changes`] is `true`) until
/// `apply_to_model_clip` persists it via [`stabilization_to_model`],
/// and a freshly seeded view reports neither entry. Unknown keys of
/// the opaque model value (`cropMode`, `warp`, ...) have no view
/// counterparts and are never compared — they are preserved by the
/// write-back merge, not reported here.
///
/// Font family (T2304): `model::Clip` has no text style to compare
/// against (see [`ClipPropsView::font_family`]), so `font_family` is
/// never reported here — exactly like `font_size`. It *is* reported
/// by [`changed_fields_between_views`], where the baseline is another
/// view carrying the family.
pub fn changed_fields(view: &ClipPropsView, clip: &model::Clip) -> Vec<&'static str> {
    let mut changed = Vec::new();
    if clamp_start_sec(view.start_sec) != clamp_start_sec(clip.start_time) {
        changed.push("start_sec");
    }
    if clamp_duration_sec(view.duration_sec) != clamp_duration_sec(clip.duration) {
        changed.push("duration_sec");
    }
    if sanitize_position_value(view.position_x)
        != sanitize_position_value(clip.transform.position.x as f32)
    {
        changed.push("position_x");
    }
    if sanitize_position_value(view.position_y)
        != sanitize_position_value(clip.transform.position.y as f32)
    {
        changed.push("position_y");
    }
    if clamp_scale_percent(view.scale_x_percent)
        != clamp_scale_percent((clip.transform.scale.x as f32) * 100.0)
    {
        changed.push("scale_x_percent");
    }
    if clamp_scale_percent(view.scale_y_percent)
        != clamp_scale_percent((clip.transform.scale.y as f32) * 100.0)
    {
        changed.push("scale_y_percent");
    }
    if clamp_rotation_degrees(view.rotation_degrees)
        != clamp_rotation_degrees(clip.transform.rotation as f32)
    {
        changed.push("rotation_degrees");
    }
    // Effective rendered opacity, as in `from_model_clip_with_context`.
    let model_opacity = clamp_opacity(
        (clip.transform.opacity * blend_opacity_factor(clip.blend_opacity)) as f32,
    );
    if clamp_opacity(view.opacity) != model_opacity {
        changed.push("opacity");
    }
    if clamp_volume(view.volume) != clamp_volume(clip.volume as f32) {
        changed.push("volume");
    }
    // Pan (T2233): compare the clamped view pan against the pan
    // effect derivation `from_model_clip*` seeds from, so a pan-only
    // edit passes the app write-back gate (`has_unsynced_changes`).
    if clamp_pan(view.pan) != clip_pan_from_model(clip) {
        changed.push("pan");
    }
    // Essential Sound tag (T2825): audio-carrying kinds only,
    // canonical model-spelling compare (see
    // `audio_type_differs_from_model`), so a tag-only edit passes
    // the app write-back gate and a freshly seeded view (unknown
    // stored spelling included) is clean.
    if view.kind.has_audio() && audio_type_differs_from_model(view.audio_type, clip) {
        changed.push("audio_type");
    }
    // Speed (T2335): compare the sanitized view rate against the
    // canonical model read (the derivation `from_model_clip*` seeds
    // from), so a preset-only edit passes the app write-back gate
    // (`has_unsynced_changes`) and a freshly seeded view is clean.
    if crate::speed::clamp_rate(view.speed_rate) != clip_speed_rate_from_model(clip) {
        changed.push("speed_rate");
    }
    // Stabilization (T2057): compare the view's sanitized state against
    // the model-derived state (`stabilization_from_model`, the same
    // derivation `from_model_clip*` seeds from), so a freshly seeded
    // view reports no stabilization change. `enabled` compares verbatim;
    // `smoothness` compares after `clamp_smoothness` on the view side
    // (the model-derived side is already sanitized by that fn).
    let model_stabilization = stabilization_from_model(clip);
    if view.stabilization.enabled != model_stabilization.enabled {
        changed.push("stabilization_enabled");
    }
    if clamp_smoothness(view.stabilization.smoothness)
        != clamp_smoothness(model_stabilization.smoothness)
    {
        changed.push("stabilization_smoothness");
    }
    changed
}

/// Whether `view` holds model-backed edits that are not yet written
/// to `clip` — i.e. [`changed_fields`] is non-empty. View-only edits
/// (see [`changed_fields`]) do not count as unsynced changes.
pub fn has_unsynced_changes(view: &ClipPropsView, clip: &model::Clip) -> bool {
    !changed_fields(view, clip).is_empty()
}

/// Names of the model-backed fields whose sanitized value differs
/// between two inspector views, in the same deterministic order as
/// [`changed_fields`]. This is the shared core of
/// [`inspector_view_is_modified`] and [`count_changed_fields`]
/// (T1923): it reuses exactly the field list, clamp helpers, and
/// exact-`==` comparison of [`changed_fields`] — `start_sec`,
/// `duration_sec`, `position_x`, `position_y`, `scale_x_percent`,
/// `scale_y_percent`, `rotation_degrees`, `opacity`, `volume`, `pan`
/// (T2233), `audio_type` (T2825; audio-carrying kinds only),
/// `speed_rate` (T2335), `stabilization_enabled`,
/// `stabilization_smoothness` (T2057) —
/// with `baseline` in place of the model clip (its stabilization
/// fields in place of the model-derived state), plus one addition:
/// `font_family` (T2304), reported here (both sides sanitized via
/// [`sanitize_font_family`]) because a baseline *view* carries the
/// family even though `model::Clip` has no counterpart for
/// [`changed_fields`] to compare — so a font-family-only edit counts
/// as a modification against a seeded baseline view. Other view-only
/// fields (see [`changed_fields`], including `name`) are never
/// reported; a stabilization-only difference between views counts
/// as a change (one entry per differing stabilization field). The
/// `crop` snapshot (T2549) is likewise never reported here — it is
/// diffed against the model clip by the app host via
/// [`crop_props_differ_from_model`], not view-vs-view. The
/// `loudness` snapshot (T2582) is likewise never reported by either
/// list — it has no model counterpart to diff against at all (see
/// [`ClipPropsView::loudness`]). The `greenscreen` snapshot
/// (T2615) is likewise never reported here — it is diffed against
/// the model clip by the app host via
/// [`greenscreen_props_differ_from_model`], not view-vs-view. The
/// `blend` (T2624) and `anchor` (T2624) snapshots are likewise
/// never reported here — they are diffed against the model clip
/// by the app host via [`blend_props_differ_from_model`] /
/// [`anchor_props_differ_from_model`], not view-vs-view. The
/// `hsl_sectors` snapshot (T2784) is likewise never reported
/// here — it is diffed against the model clip by the app host
/// via [`hsl_sectors_differ_from_model`], not view-vs-view. The
/// `planar` snapshot (T2674) is likewise never reported by
/// either list — it has no model counterpart at all (its
/// Track-button flag is consumed by the app host, not diffed —
/// see [`ClipPropsView::planar`]).
fn changed_fields_between_views(
    current: &ClipPropsView,
    baseline: &ClipPropsView,
) -> Vec<&'static str> {
    let mut changed = Vec::new();
    if clamp_start_sec(current.start_sec) != clamp_start_sec(baseline.start_sec) {
        changed.push("start_sec");
    }
    if clamp_duration_sec(current.duration_sec) != clamp_duration_sec(baseline.duration_sec) {
        changed.push("duration_sec");
    }
    if sanitize_position_value(current.position_x)
        != sanitize_position_value(baseline.position_x)
    {
        changed.push("position_x");
    }
    if sanitize_position_value(current.position_y)
        != sanitize_position_value(baseline.position_y)
    {
        changed.push("position_y");
    }
    if clamp_scale_percent(current.scale_x_percent)
        != clamp_scale_percent(baseline.scale_x_percent)
    {
        changed.push("scale_x_percent");
    }
    if clamp_scale_percent(current.scale_y_percent)
        != clamp_scale_percent(baseline.scale_y_percent)
    {
        changed.push("scale_y_percent");
    }
    if clamp_rotation_degrees(current.rotation_degrees)
        != clamp_rotation_degrees(baseline.rotation_degrees)
    {
        changed.push("rotation_degrees");
    }
    if clamp_opacity(current.opacity) != clamp_opacity(baseline.opacity) {
        changed.push("opacity");
    }
    if clamp_volume(current.volume) != clamp_volume(baseline.volume) {
        changed.push("volume");
    }
    if clamp_pan(current.pan) != clamp_pan(baseline.pan) {
        changed.push("pan");
    }
    // Essential Sound tag (T2825): same entry as `changed_fields`
    // (audio-carrying kinds only), with the baseline view's tag in
    // place of the canonical model read.
    if current.kind.has_audio()
        && sanitize_audio_type_kind(current.audio_type)
            != sanitize_audio_type_kind(baseline.audio_type)
    {
        changed.push("audio_type");
    }
    // Speed (T2335): same entry as `changed_fields`, with the
    // baseline view's rate in place of the canonical model read.
    if crate::speed::clamp_rate(current.speed_rate)
        != crate::speed::clamp_rate(baseline.speed_rate)
    {
        changed.push("speed_rate");
    }
    // Stabilization (T2057): same two entries as `changed_fields`, with
    // the baseline view's stabilization in place of the model-derived
    // state. Smoothness compares after `clamp_smoothness` on both sides.
    if current.stabilization.enabled != baseline.stabilization.enabled {
        changed.push("stabilization_enabled");
    }
    if clamp_smoothness(current.stabilization.smoothness)
        != clamp_smoothness(baseline.stabilization.smoothness)
    {
        changed.push("stabilization_smoothness");
    }
    // Font family (T2304): no `model::Clip` counterpart (see
    // `changed_fields`), but a baseline view carries it, so compare
    // sanitized families here — a picker-only edit then counts as a
    // modification against that baseline.
    if sanitize_font_family(&current.font_family)
        != sanitize_font_family(&baseline.font_family)
    {
        changed.push("font_family");
    }
    changed
}

/// Whether `current` differs from `baseline` in any model-backed
/// field — i.e. [`count_changed_fields`] is non-zero (T1923).
///
/// Scope is the [`changed_fields`] field list plus `font_family`
/// (T2304; see `changed_fields_between_views`): view-only edits such
/// as a `name`-only change do not count, and both sides are sanitized
/// and compared with exact `==`, so values that sanitize to the
/// same thing are not a modification. Identical views are never
/// modified.
pub fn inspector_view_is_modified(current: &ClipPropsView, baseline: &ClipPropsView) -> bool {
    !changed_fields_between_views(current, baseline).is_empty()
}

/// Number of model-backed fields whose sanitized value differs
/// between `current` and `baseline` (T1923): the length of the
/// `changed_fields_between_views` list shared with
/// [`inspector_view_is_modified`], covering the [`changed_fields`]
/// fields plus `font_family` (T2304). View-only edits such as a
/// `name`-only change contribute `0`.
pub fn count_changed_fields(current: &ClipPropsView, baseline: &ClipPropsView) -> usize {
    changed_fields_between_views(current, baseline).len()
}

/// Refresh `view`'s model-backed fields from `clip`, but only when
/// the view has no unsynced changes (see [`has_unsynced_changes`]).
///
/// Inspector sync-back guard (T946): rebuilding the view from the
/// model unconditionally would clobber edits the user just made in
/// the inspector but has not applied yet. When the view is dirty
/// this returns `false` and leaves `view` completely untouched.
/// When it is clean this returns `true` and overwrites only the
/// model-backed fields (the [`changed_fields`] set, plus the derived
/// `scale_percent` mirror) with their freshly sanitized
/// `from_model_clip*` values — which, by construction of the guard,
/// are sanitized-equal to what the view already holds, so this
/// canonicalizes raw-but-sanitized-equal values (e.g. an out-of-range
/// or non-finite direct field write) rather than moving any value.
/// Note the guard cannot distinguish a user edit from an external
/// model change (both make view and clip differ), so it deliberately
/// never overwrites a differing value either way; picking up
/// external model changes would need baseline-snapshot tracking by
/// the caller, beyond this helper. Context and view-only
/// state (`name`, `kind`, `lock_aspect` / `lock_ratio`,
/// `preserve_end`, `muted`, text fields, the transition snapshot,
/// the greenscreen snapshot, the blend snapshot, the anchor
/// snapshot, the warp snapshot (T2689), the planar snapshot, the
/// hsl_sectors snapshot (T2784))
/// is preserved — a wholesale
/// rebuild would silently lose it. Pan (T2233, seeded from the
/// `"pan"` effect), stabilization (T2057), the base speed rate
/// (T2335, seeded via [`clip_speed_rate_from_model`]), and the
/// Essential Sound tag (T2825, audio kinds; seeded via
/// [`audio_type_kind_from_model_clip`]) are
/// model-backed, so they are canonicalized with the other
/// model-backed fields above (a differing pan/stabilization/speed/
/// tag edit makes the view dirty and blocks the refresh); the
/// preview-only `speed_keyframes` snapshot is *not* canonicalized
/// here — it is preserved like the other view-only state, since
/// the Speed section never edits it. This fn is model-to-view only:
/// `clip` is never written; writing view edits back still goes
/// through [`ClipPropsView::apply_to_model_clip`].
pub fn refreshed_from_model(view: &mut ClipPropsView, clip: &model::Clip) -> bool {
    if has_unsynced_changes(view, clip) {
        return false;
    }
    let fresh =
        ClipPropsView::from_model_clip_with_context(clip, view.kind, view.name.clone());
    view.start_sec = fresh.start_sec;
    view.duration_sec = fresh.duration_sec;
    view.position_x = fresh.position_x;
    view.position_y = fresh.position_y;
    view.scale_x_percent = fresh.scale_x_percent;
    view.scale_y_percent = fresh.scale_y_percent;
    view.scale_percent = fresh.scale_percent;
    view.rotation_degrees = fresh.rotation_degrees;
    view.opacity = fresh.opacity;
    view.volume = fresh.volume;
    // Pan is model-backed since T2233 (in the `changed_fields` set,
    // seeded from the `"pan"` effect), so a clean refresh
    // canonicalizes it like the other fields above.
    view.pan = fresh.pan;
    // Speed rate is model-backed since T2335 (in the
    // `changed_fields` set, seeded via `clip_speed_rate_from_model`),
    // so a clean refresh canonicalizes it like pan above —
    // `fresh.speed_rate` is already sanitize-clamped by
    // `from_model_clip*`. `speed_keyframes` stay preview-only and
    // are deliberately not copied (preserved, like view-only state).
    view.speed_rate = fresh.speed_rate;
    // Essential Sound tag is model-backed since T2825 (in the
    // `changed_fields` set for audio-carrying kinds, seeded via
    // `audio_type_kind_from_model_clip`), so a clean refresh
    // canonicalizes it like pan above.
    view.audio_type = fresh.audio_type;
    // Stabilization is model-backed since T2057 (in the
    // `changed_fields` set), so a clean refresh canonicalizes it like
    // the other fields above instead of preserving the raw value.
    view.stabilization = fresh.stabilization;
    true
}

/// Canvas alignment operation for [`align_position`] (T1665, migration
/// 3.5.3 partial): move a clip's horizontal or vertical canvas position
/// to a conventional stop. Distinct from the text-alignment string
/// ([`ClipPropsView::align`], sanitized by [`sanitize_align`]), which
/// controls how text inside the clip is laid out and is not touched here.
///
/// Each op moves exactly one axis and leaves the other untouched:
///
/// - [`AlignOp::Left`] / [`AlignOp::Center`] / [`AlignOp::Right`] set
///   `position_x` to `0.0` / `0.5` / `1.0` ([`ALIGN_POSITION_MIN`] /
///   [`ALIGN_POSITION_CENTER`] / [`ALIGN_POSITION_MAX`]);
/// - [`AlignOp::Top`] / [`AlignOp::Middle`] / [`AlignOp::Bottom`] set
///   `position_y` to the same three stops.
///
/// `Center` is the horizontal-center op (button `C`) and `Middle` is the
/// vertical-center op (button `M`); neither centers both axes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignOp {
    /// Left edge: `position_x = 0.0` (button `L`).
    Left,
    /// Horizontal center: `position_x = 0.5` (button `C`).
    Center,
    /// Right edge: `position_x = 1.0` (button `R`).
    Right,
    /// Top edge: `position_y = 0.0` (button `T`).
    Top,
    /// Vertical middle: `position_y = 0.5` (button `M`).
    Middle,
    /// Bottom edge: `position_y = 1.0` (button `B`).
    Bottom,
}

/// Align a clip's canvas position along one axis (T1665): set
/// `position_x` (for [`AlignOp::Left`] / [`AlignOp::Center`] /
/// [`AlignOp::Right`]) or `position_y` (for [`AlignOp::Top`] /
/// [`AlignOp::Middle`] / [`AlignOp::Bottom`]) to the op's stop —
/// `0.0` / `0.5` / `1.0` ([`ALIGN_POSITION_MIN`] /
/// [`ALIGN_POSITION_CENTER`] / [`ALIGN_POSITION_MAX`]). The other axis
/// is left untouched, as is every other field (including the text
/// `align` string).
///
/// Position semantics: `position_x` / `position_y` are the raw canvas
/// positions this file copies verbatim from / writes back to
/// `model::Transform::position` (see `from_model_clip*` /
/// [`ClipPropsView::apply_to_model_clip`]); they carry no range clamp,
/// so on a normalized `0..=1` canvas the stops above are exactly
/// left/center/right and top/middle/bottom, while on a raw-coordinate
/// canvas they are the sentinel positions `0.0` / `0.5` / `1.0` (see
/// [`ALIGN_POSITION_MIN`]).
///
/// This fn writes one finite constant and deliberately does not
/// sanitize the whole view; [`ClipPropsView::sanitize`] keeps the stops
/// (finite positions pass through) and repairs any unrelated
/// non-finite field. The aligned position reaches the model clip
/// through the usual [`ClipPropsView::apply_to_model_clip`] write-back.
pub fn align_position(view: &mut ClipPropsView, align: AlignOp) {
    match align {
        AlignOp::Left => view.position_x = ALIGN_POSITION_MIN,
        AlignOp::Center => view.position_x = ALIGN_POSITION_CENTER,
        AlignOp::Right => view.position_x = ALIGN_POSITION_MAX,
        AlignOp::Top => view.position_y = ALIGN_POSITION_MIN,
        AlignOp::Middle => view.position_y = ALIGN_POSITION_CENTER,
        AlignOp::Bottom => view.position_y = ALIGN_POSITION_MAX,
    }
}

/// Map a model clip's speed-ramp keyframes onto [`crate::speed::SpeedKey`]s
/// (T1665, migration 3.5.10 partial; pure, read-only).
///
/// Mapping per keyframe: `time_sec = kf.time`, `rate = kf.speed` (the
/// mapping `crate::speed` documents for model keyframes). The model's
/// `id`, `easing` string, and per-keyframe `extra` have no counterpart
/// on `SpeedKey` and are dropped — `crate::speed` defines ramp
/// interpolation as linear, so the easing carries no behaviour here
/// (write-back re-mints / positionally preserves it, see
/// [`apply_speed_keyframes_to_model`]).
///
/// The mapped keys are sanitized with
/// [`crate::speed::sanitize_speed_keys`], exactly like every other
/// public ramp consumer in `crate::speed`: keys with a negative or
/// non-finite time are dropped, rates are clamped to `0.1..=4.0`
/// (non-finite -> `1.0`), the ramp is sorted ascending by time, and
/// duplicate times keep the first key. `clip.speed_keyframes == None`
/// (no ramp — the clip's base `speed` applies uniformly) yields an
/// empty `Vec`. The clip is never mutated; ramp keys live on the model
/// clip, not on [`ClipPropsView`], which is why this free helper exists
/// alongside the view adapters.
pub fn speed_keyframes_from_model(clip: &model::Clip) -> Vec<crate::speed::SpeedKey> {
    let raw: Vec<crate::speed::SpeedKey> = clip
        .speed_keyframes
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|kf| crate::speed::SpeedKey {
            time_sec: kf.time,
            rate: kf.speed,
        })
        .collect();
    crate::speed::sanitize_speed_keys(&raw)
}

/// Write speed-ramp keys back onto a model clip's `speed_keyframes`
/// field (T1665; inverse of [`speed_keyframes_from_model`]).
///
/// Only `clip.speed_keyframes` is written — every other field,
/// including the clip-level `extra` map, the base `speed`, and the
/// transform, is left untouched. The input is sanitized first with
/// [`crate::speed::sanitize_speed_keys`] (invalid times dropped,
/// rates clamped to `0.1..=4.0`, sorted ascending, duplicate times
/// keep the first key); an empty sanitized ramp writes `None` (the
/// model's no-ramp spelling, base speed applies), otherwise
/// `Some(vec)` in sanitized order with `time = key.time_sec` and
/// `speed = key.rate`.
///
/// Ids / easing / per-keyframe `extra` are preserved **by index
/// match**: the key at sanitized index `i` inherits the `id`, `easing`,
/// and `extra` of the clip's current `speed_keyframes[i]` when one
/// exists (a non-empty inherited `id` / `easing` is kept verbatim).
/// This is positional, not identity tracking — `SpeedKey` carries no
/// identity, so reordering keys reassigns those fields positionally.
/// When there is no prior key at index `i` (or its `id` / `easing` is
/// empty), deterministic fallbacks are minted: `id = "speed-{i}"` and
/// `easing = "linear"` (the linear interpolation `crate::speed`
/// defines), with an empty `extra`. A model -> keys -> model round
/// trip on an already-sanitized ramp therefore preserves times, rates,
/// ids, easings, and extras exactly.
pub fn apply_speed_keyframes_to_model(
    clip: &mut model::Clip,
    keys: &[crate::speed::SpeedKey],
) {
    let sanitized = crate::speed::sanitize_speed_keys(keys);
    if sanitized.is_empty() {
        clip.speed_keyframes = None;
        return;
    }
    // Cloned up front so positional inheritance never borrows `clip`
    // across the final assignment.
    let prior: Vec<model::SpeedKeyframe> = clip.speed_keyframes.clone().unwrap_or_default();
    let mut model_keys = Vec::with_capacity(sanitized.len());
    for (i, key) in sanitized.iter().enumerate() {
        let inherited = prior.get(i);
        let id = match inherited {
            Some(kf) if !kf.id.is_empty() => kf.id.clone(),
            _ => format!("speed-{i}"),
        };
        let easing = match inherited {
            Some(kf) if !kf.easing.is_empty() => kf.easing.clone(),
            _ => "linear".to_string(),
        };
        let extra = inherited.map(|kf| kf.extra.clone()).unwrap_or_default();
        model_keys.push(model::SpeedKeyframe {
            id,
            time: key.time_sec,
            speed: key.rate,
            easing,
            extra,
        });
    }
    clip.speed_keyframes = Some(model_keys);
}

/// Render the canvas-alignment button row (T1665): `L` / `C` / `R` /
/// `T` / `M` / `B` text buttons (hover text spells the full op name)
/// applying [`align_position`] with [`AlignOp::Left`] / `Center` /
/// `Right` / `Top` / `Middle` / `Bottom` respectively — i.e. setting
/// `position_x` / `position_y` to `0.0` / `0.5` / `1.0` on one axis
/// (see [`align_position`] for the stops' semantics on this file's raw
/// canvas positions). No button is shown selected: the ops are
/// momentary snaps, not a toggled state, and the current position may
/// sit on no stop at all. The text-alignment segmented buttons in the
/// Text section are a separate control and are not touched here.
///
/// Used by the Transform section of [`render_inspector`]; also callable
/// standalone by integrators rendering their own transform UI.
pub fn render_alignment_row(ui: &mut egui::Ui, view: &mut ClipPropsView) {
    ui.horizontal(|ui| {
        ui.label("Align position");
        for (op, short, name) in [
            (AlignOp::Left, "L", "Left"),
            (AlignOp::Center, "C", "Center"),
            (AlignOp::Right, "R", "Right"),
            (AlignOp::Top, "T", "Top"),
            (AlignOp::Middle, "M", "Middle"),
            (AlignOp::Bottom, "B", "Bottom"),
        ] {
            if ui.button(short).on_hover_text(name).clicked() {
                align_position(view, op);
            }
        }
    });
}

/// Render the speed-ramp summary section into an existing `ui` (T1665,
/// migration 3.5.10 partial): a preset row over a single-rate
/// [`crate::speed::SpeedState`] plus a curve preview of `keys`.
///
/// Honest scope: ramp *editing* UI lives in the speed panel
/// ([`crate::speed::render_speed_panel`]) and ramp keys live on the
/// model clip (see [`speed_keyframes_from_model`]) — this section is a
/// summary only. It shows one button per entry of
/// [`crate::speed::SPEED_PRESETS`] (label shown, highlighted while its
/// rate is active via [`crate::speed::preset_for_rate`]); clicking a
/// preset writes the **base speed** (`state.rate`, via
/// [`crate::speed::SpeedState::set_rate`]) and leaves any ramp keys
/// untouched — the caller persists `state.rate` to `model::Clip::speed`
/// and the keys via [`apply_speed_keyframes_to_model`] as it sees fit
/// (in [`render_inspector`] the copied-back base rate persists via
/// [`ClipPropsView::apply_to_model_clip`], T2335; the keys never do).
/// When the sanitized `keys` are non-empty the ramp is drawn with
/// [`crate::speed::paint_speed_curve`] over `[0, duration_sec]` at
/// [`crate::speed::SPEED_CURVE_PREVIEW_HEIGHT`]; when they are empty
/// (no ramp) the current base rate is shown as a label instead (e.g.
/// `"1.50×"`, the speed panel's slider format). [`SPEED_RAMP_SUMMARY_NOTE`]
/// is always shown. `state` is sanitized before and after the widgets
/// run, like the speed panel.
pub fn render_speed_ramp_section_with_keys(
    ui: &mut egui::Ui,
    state: &mut crate::speed::SpeedState,
    duration_sec: f64,
    keys: &[crate::speed::SpeedKey],
) {
    state.sanitize();
    let sanitized_keys = crate::speed::sanitize_speed_keys(keys);

    let _ = egui::CollapsingHeader::new("Speed")
        .default_open(true)
        .show(ui, |ui| {
            // Preset row: same deferred-click pattern as
            // `crate::speed::render_speed_panel` (resolve the active
            // preset before the row, apply after it).
            ui.label("Presets");
            let active_label: Option<&'static str> =
                crate::speed::preset_for_rate(state.rate).map(|preset| preset.label);
            let mut clicked: Option<&'static crate::speed::SpeedPreset> = None;
            ui.horizontal_wrapped(|ui| {
                for preset in crate::speed::SPEED_PRESETS {
                    if ui
                        .selectable_label(active_label == Some(preset.label), preset.label)
                        .clicked()
                        && clicked.is_none()
                    {
                        clicked = Some(preset);
                    }
                }
            });
            if let Some(preset) = clicked {
                state.set_rate(preset.rate);
            }

            if sanitized_keys.is_empty() {
                ui.label(format!("{:.2}×", state.rate));
            } else {
                crate::speed::paint_speed_curve(
                    ui,
                    &sanitized_keys,
                    duration_sec,
                    egui::vec2(
                        ui.available_width(),
                        crate::speed::SPEED_CURVE_PREVIEW_HEIGHT,
                    ),
                );
            }
            ui.label(egui::RichText::new(SPEED_RAMP_SUMMARY_NOTE).small().weak());
        });

    state.sanitize();
}

/// Render the speed-ramp summary section for a single-rate
/// [`crate::speed::SpeedState`] (T1665): the
/// [`render_speed_ramp_section_with_keys`] preset row + preview, with
/// the preview keys derived from `state`.
///
/// `SpeedState` holds one constant rate and no ramp keys or clip
/// duration (ramp keys live on the model clip — see
/// [`speed_keyframes_from_model`]), so this form previews the current
/// rate as a one-key constant ramp at `time_sec = 0`, exactly like
/// [`crate::speed::render_speed_panel`]'s own curve preview; the
/// derived key is always sanitized non-empty, so the preview curve is
/// always painted (over `[0, duration_sec]`, passed through to
/// [`crate::speed::paint_speed_curve`] as given). For a real ramp,
/// integrators hold the model clip, derive its keys with
/// [`speed_keyframes_from_model`], and call
/// [`render_speed_ramp_section_with_keys`] instead:
///
/// ```ignore
/// let keys = inspector::speed_keyframes_from_model(&clip);
/// inspector::render_speed_ramp_section_with_keys(ui, &mut state, clip.duration, &keys);
/// ```
///
/// As with the `_with_keys` form, preset clicks write only the base
/// speed (`state.rate`); ramp editing stays in the speed panel.
pub fn render_speed_ramp_section(
    ui: &mut egui::Ui,
    state: &mut crate::speed::SpeedState,
    duration_sec: f64,
) {
    state.sanitize();
    let preview_keys = [crate::speed::SpeedKey {
        time_sec: 0.0,
        rate: state.rate,
    }];
    render_speed_ramp_section_with_keys(ui, state, duration_sec, &preview_keys);
}

/// Render the Transition section for a clip view (T2331, migration
/// 3.6.4): mounts the lib inspector section
/// ([`crate::transitions::render_transition_section`], T1835) over a
/// transient [`crate::transitions::TransitionsState`] seeded from
/// the view's transition snapshot, then copies the selected cut
/// back into the view.
///
/// The lib section edits a per-track cuts map, while this view is
/// per-clip, so the state is built fresh per render (the T2285
/// Speed mount pattern): `selected_cut` starts at
/// [`ClipPropsView::transition_cut_index`] (or `0` when unseeded)
/// and the seeded cut is [`ClipPropsView::transition`], inserted
/// via `TransitionsState::set_cut` when present (per-kind sanitized
/// on the way in). Copy-back mirrors the seeding:
/// `view.transition` becomes the transient state's selected cut
/// (`None` when none is stored there — the lib section's weak
/// `"No transition selected"` case, which inserts nothing until
/// the user drags), and `transition_cut_index` becomes
/// `Some(selected_cut)` only when a cut is present after the
/// render, so a caller-seeded index for an unstored cut is
/// preserved.
///
/// Honest scope (see [`TRANSITION_VIEW_ONLY_NOTE`], always
/// shown, plus [`MORPH_CUT_EXPORT_NOTE`] when the copied-back cut
/// is a Morph Cut — T2713/T2726): this fn only edits view state. `model::Clip` has no
/// transition storage and [`ClipPropsView::apply_to_model_clip`]
/// takes no track, so persistence is the app host's job (T2465):
/// it seeds the snapshot pair from the cut after the selected
/// clip and upserts an edited cut on the owning track at apply
/// time through the Transitions window's state/write-back
/// (T2303). The inspector still does not know which track (or cut
/// order) the clip sits on: `from_model_clip*` seeds neither field
/// (see [`ClipPropsView::transition`]), so an unseeded section's
/// `"Cut 1"` label and any duration draft it records are
/// placeholders the host will not write. No preset row: the lib preset fns
/// (`crate::transitions::apply_preset_to_state`) need a
/// caller-supplied preset list (per-user config,
/// `crate::transitions::load_presets`) and the lib has no built-in
/// list to mirror `SPEED_PRESETS` — see the module docs.
pub fn render_transition_snapshot_section(ui: &mut egui::Ui, view: &mut ClipPropsView) {
    if let Some(cut) = view.transition.as_mut() {
        cut.sanitize_per_kind();
    }
    let selected_cut = view.transition_cut_index.unwrap_or(0);
    let mut state = crate::transitions::TransitionsState {
        selected_cut,
        ..Default::default()
    };
    if let Some(cut) = view.transition.clone() {
        state.set_cut(selected_cut, cut);
    }
    crate::transitions::render_transition_section(ui, &mut state);
    let cut = state.get(state.selected_cut);
    if cut.is_some() {
        view.transition_cut_index = Some(state.selected_cut);
    }
    view.transition = cut;
    ui.label(egui::RichText::new(TRANSITION_VIEW_ONLY_NOTE).small().weak());
    // Morph Cut export honesty (T2713/T2726): checked on the
    // post-render copy-back so the note follows the kind the
    // section now holds, not the pre-render seed.
    if selected_cut_is_morph_cut(view) {
        ui.label(egui::RichText::new(MORPH_CUT_EXPORT_NOTE).small().weak());
    }
}

/// Whether the view's selected cut is a Morph Cut (T2726): the
/// gate for [`MORPH_CUT_EXPORT_NOTE`] in
/// [`render_transition_snapshot_section`]. `None` (unseeded) and
/// every other kind are `false`. Pure.
fn selected_cut_is_morph_cut(view: &ClipPropsView) -> bool {
    view.transition
        .as_ref()
        .is_some_and(|cut| cut.kind == crate::transitions::TransitionKind::MorphCut)
}

/// One angle row of a multicam source, as shown/edited by the Multicam
/// section (T2505): the angle's id, display name, and media id, its
/// sync offset (shared-timeline time at which this media's time 0
/// plays, seconds — `crate::multicam::MulticamAngle::offset`), and
/// whether it is the selected clip's active angle. Built from a
/// `crate::multicam::MulticamSource` by [`multicam_angle_rows`];
/// sanitized by [`sanitize_multicam_props`] (offset via
/// [`sanitize_multicam_offset`], `is_active` re-derived from the
/// snapshot's active angle id). The name is edited by a `TextEdit`
/// in the section (T2537) with the keep-previous blank rule of
/// [`sanitize_multicam_angle_name`] applied on commit.
#[derive(Clone, Debug, PartialEq)]
pub struct MulticamAngleRow {
    /// Angle id (`MulticamAngle::id`, the `multicam::AngleOffset` key).
    pub angle_id: String,
    /// Angle display name (`MulticamAngle::name`); edited via
    /// `TextEdit::singleline` in the Multicam section (T2537) —
    /// trimmed, with a blank edit reverting to the previous name on
    /// commit (see [`sanitize_multicam_angle_name`]). A blank name
    /// seeded from a source displays as the angle id.
    pub name: String,
    /// Angle media id (`MulticamAngle::media_id`).
    pub media_id: String,
    /// Sync offset in seconds (sanitized: finite kept, else `0.0`).
    pub offset_sec: f64,
    /// Whether this is the selected clip's active angle.
    pub is_active: bool,
}

/// Editable multicam source snapshot for the Multicam section (T2505,
/// migration 3.5.8): a view-local clone of the tagged source's angles
/// and audio mode, plus the clip's active angle id. Stored on
/// [`ClipPropsView::multicam`]; see that field for the seeding split
/// (tag-only here, resolved by the app host) and the app-boundary
/// apply seam — this struct itself writes nothing to the model.
#[derive(Clone, Debug, PartialEq)]
pub struct MulticamProps {
    /// Tagged source id (`metadata.multicam.sourceId`).
    pub source_id: String,
    /// Source display name (`MulticamSource::name`); empty while
    /// unresolved (the section then shows `source_id`).
    pub source_name: String,
    /// The selected clip's active angle id
    /// (`metadata.multicam.angleId`); may name no angle of the source
    /// (a stale tag), in which case no row is active.
    pub active_angle_id: String,
    /// Source angles in source order (empty while unresolved).
    pub angles: Vec<MulticamAngleRow>,
    /// Source audio mode (`MulticamSource::audio`): follow the active
    /// angle, or fixed to one angle. Meaningful only while
    /// [`resolved`](Self::resolved); the unresolved placeholder reads
    /// `Follow` but is never applied (see
    /// [`multicam_props_differ_from_source`]).
    pub audio_mode: crate::multicam::MulticamAudioMode,
    /// Whether `angles`/`audio_mode` were seeded from the actual
    /// `MulticamSource` (`true`) or only the clip tag was available
    /// (`false` — source not found, or `from_model_clip*` seeding,
    /// which has no project). The section shows an honest
    /// "unavailable" note and no editors while `false`.
    pub resolved: bool,
}

impl MulticamProps {
    /// Sanitize in place (see [`sanitize_multicam_props`]).
    pub fn sanitize(&mut self) {
        sanitize_multicam_props(self);
    }
}

/// Sanitize one sync offset (T2505): finite values are kept verbatim
/// except `-0.0`, which normalises to `0.0`; non-finite input falls
/// back to `0.0`. There is deliberately no range clamp — offsets are
/// shared-timeline times and may be negative (an angle whose media
/// time 0 plays before the timeline origin) or large; the
/// synced-overlap validity check is the apply-time pure op's
/// (`crate::multicam::set_multicam_angle_offsets`), not the view's.
pub fn sanitize_multicam_offset(value: f64) -> f64 {
    if value.is_finite() {
        if value == 0.0 {
            0.0
        } else {
            value
        }
    } else {
        0.0
    }
}

/// Sanitize an edited multicam angle name (T2537): the trimmed edit
/// wins when non-blank; a blank (empty or whitespace-only) edit
/// keeps `previous` (itself trimmed) — a blank rename never lands.
///
/// Web rename semantics (read-first): the web angle card commits on
/// blur/Enter with `const name = editName.trim(); if (name && name
/// !== angle.name) onRename(name)` — blank and same-name edits are
/// no-ops, Escape cancels back to the angle's name
/// (`MultiCameraPanel.tsx:184-222`); the handler double-guards
/// (`!name.trim()` / same-name return, `:887-897`) before
/// `renameAngle` sets the name verbatim (`multicam-engine.ts:473`,
/// the UI having already trimmed). Create-time defaulting is a
/// different rule — `entry.name?.trim() || media.name` sans
/// extension (`source.ts:242`; native twin
/// `crate::multicam::create_multicam_source`, `multicam.rs:1441-1447`)
/// — and is unavailable here: a [`MulticamAngleRow`] carries the
/// media *id*, not the media name, and `name: None` at creation
/// never reaches an existing angle's rename. Hence keep-previous,
/// not media-derived, for blank edits.
///
/// Callers supply `previous`: the Multicam section captures the
/// row's name before its `TextEdit` each frame and applies this on
/// lost focus; [`multicam_props_differ_from_source`] passes the
/// source angle's name, so a blank edit never counts as a rename
/// there either (and the app apply skips blank names outright).
/// When both are blank the result is blank (the section then
/// displays the angle id, its pre-T2537 fallback). Pure.
pub fn sanitize_multicam_angle_name(previous: &str, edited: &str) -> String {
    let edited = edited.trim();
    if edited.is_empty() {
        previous.trim().to_string()
    } else {
        edited.to_string()
    }
}

/// Sanitize a [`MulticamProps`] snapshot in place (T2505):
/// `source_id` / `source_name` / `active_angle_id` and every angle's
/// id/name/media id are trimmed (names trim-only here — a blank name
/// stays blank in the snapshot, since this fn knows no previous
/// name; the keep-previous revert is
/// [`sanitize_multicam_angle_name`], applied by the section on
/// lost focus and by [`multicam_props_differ_from_source`]); angles
/// with a blank id are dropped;
/// offsets go through [`sanitize_multicam_offset`]; each row's
/// `is_active` is re-derived from `active_angle_id` (the single
/// source of truth — the section never edits the active angle, angle
/// switching stays in the app's Multicam tab); a `Fixed` audio mode's
/// angle id is trimmed (a fixed id naming no angle is kept verbatim
/// for the apply-time setter to refuse, never silently downgraded).
/// [`resolved`](MulticamProps::resolved) is left untouched. Does not
/// drop a blank-`source_id` snapshot itself — that is
/// [`ClipPropsView::sanitize`]'s job (see `sanitize_multicam_view`).
pub fn sanitize_multicam_props(props: &mut MulticamProps) {
    props.source_id = props.source_id.trim().to_string();
    props.source_name = props.source_name.trim().to_string();
    props.active_angle_id = props.active_angle_id.trim().to_string();
    let active_angle_id = props.active_angle_id.clone();
    props.angles.retain(|angle| !angle.angle_id.trim().is_empty());
    for angle in &mut props.angles {
        angle.angle_id = angle.angle_id.trim().to_string();
        angle.name = angle.name.trim().to_string();
        angle.media_id = angle.media_id.trim().to_string();
        angle.offset_sec = sanitize_multicam_offset(angle.offset_sec);
        angle.is_active = angle.angle_id == active_angle_id;
    }
    if let crate::multicam::MulticamAudioMode::Fixed { angle_id } = &mut props.audio_mode {
        *angle_id = angle_id.trim().to_string();
    }
}

/// Sanitize the optional [`ClipPropsView::multicam`] snapshot:
/// [`sanitize_multicam_props`] on `Some`, then a blank source id
/// (after trimming) drops the whole snapshot to `None` — it could
/// never name a source, so the Multicam section must not render for
/// it (mirrors the `sanitize_optional_id` blank-to-`None` rule for
/// the linked/nested snapshots).
fn sanitize_multicam_view(value: &mut Option<MulticamProps>) {
    if let Some(props) = value.as_mut() {
        sanitize_multicam_props(props);
    }
    if matches!(value.as_ref(), Some(props) if props.source_id.is_empty()) {
        *value = None;
    }
}

/// The multicam tag of a model clip (`metadata.multicam =
/// {sourceId, angleId}`), or `None` for ordinary clips (T2505):
/// delegates to `crate::multicam::clip_multicam_tag` over
/// `clip.metadata` (absent metadata -> `None`; malformed tags — missing
/// or non-string `sourceId`/`angleId` — read as ordinary clips, the
/// multicam module's defensive contract).
pub fn clip_multicam_tag_from_model(
    clip: &model::Clip,
) -> Option<crate::multicam::ClipMulticamTag> {
    let metadata = clip.metadata.as_ref()?;
    crate::multicam::clip_multicam_tag(metadata)
}

/// Tag-only (unresolved) multicam snapshot from a model clip
/// (T2505): `Some` exactly when [`clip_multicam_tag_from_model`]
/// finds a tag with a non-blank source id — `source_id` +
/// `active_angle_id` from the tag, no angles, `Follow` placeholder
/// audio, [`resolved`](MulticamProps::resolved) `false`. This is all
/// `from_model_clip*` can seed (it has no project sources); the app
/// host resolves it via [`multicam_props_from_clip_and_sources`].
/// Sanitized (trimmed) before returning.
pub fn multicam_props_from_model_clip(clip: &model::Clip) -> Option<MulticamProps> {
    let tag = clip_multicam_tag_from_model(clip)?;
    let mut props = MulticamProps {
        source_id: tag.source_id,
        source_name: String::new(),
        active_angle_id: tag.angle_id,
        angles: Vec::new(),
        audio_mode: crate::multicam::MulticamAudioMode::Follow,
        resolved: false,
    };
    sanitize_multicam_props(&mut props);
    if props.source_id.is_empty() {
        None
    } else {
        Some(props)
    }
}

/// Angle rows for a multicam source table (T2505): one
/// [`MulticamAngleRow`] per source angle, in source order — id, name,
/// and media id copied verbatim, offset sanitized via
/// [`sanitize_multicam_offset`], and `is_active` set on the row whose
/// id equals `active_angle_id` (no row is active when the id matches
/// no angle, e.g. a stale tag). Pure: reads `source` only.
pub fn multicam_angle_rows(
    source: &crate::multicam::MulticamSource,
    active_angle_id: &str,
) -> Vec<MulticamAngleRow> {
    source
        .angles
        .iter()
        .map(|angle| MulticamAngleRow {
            angle_id: angle.id.clone(),
            name: angle.name.clone(),
            media_id: angle.media_id.clone(),
            offset_sec: sanitize_multicam_offset(angle.offset),
            is_active: angle.id == active_angle_id,
        })
        .collect()
}

/// Resolved multicam snapshot from a source (T2505): angles via
/// [`multicam_angle_rows`], audio mode cloned from the source,
/// [`resolved`](MulticamProps::resolved) `true`. `active_angle_id`
/// is the selected clip's tagged angle (kept verbatim even when it
/// matches no angle — see [`MulticamProps::active_angle_id`]).
/// Sanitized before returning. Pure: reads `source` only; callers
/// holding a tag + sources should prefer
/// [`multicam_props_from_clip_and_sources`].
pub fn multicam_props_from_source(
    source: &crate::multicam::MulticamSource,
    active_angle_id: &str,
) -> MulticamProps {
    let mut props = MulticamProps {
        source_id: source.id.clone(),
        source_name: source.name.clone(),
        active_angle_id: active_angle_id.to_string(),
        angles: multicam_angle_rows(source, active_angle_id),
        audio_mode: source.audio.clone(),
        resolved: true,
    };
    sanitize_multicam_props(&mut props);
    props
}

/// Multicam snapshot for a model clip against the project's sources
/// (T2505) — the app host's seeding entry point (called from
/// `reconcile_inspector`): `None` when the clip carries no multicam
/// tag; the resolved snapshot ([`multicam_props_from_source`]) when
/// the tagged source exists in `sources`; otherwise the tag-only
/// unresolved snapshot ([`multicam_props_from_model_clip`]) so the
/// section can honestly show the dangling tag instead of vanishing.
/// Pure: reads `clip` metadata and `sources` only.
pub fn multicam_props_from_clip_and_sources(
    clip: &model::Clip,
    sources: &[crate::multicam::MulticamSource],
) -> Option<MulticamProps> {
    let tag = clip_multicam_tag_from_model(clip)?;
    match crate::multicam::get_multicam_source(sources, &tag.source_id) {
        Some(source) => Some(multicam_props_from_source(source, &tag.angle_id)),
        None => multicam_props_from_model_clip(clip),
    }
}

/// Display label for a multicam audio mode (T2505): `"Follow active
/// angle"` in follow mode; `"Fixed: {angle name}"` in fixed mode,
/// resolving the name from `angles` when present (falling back to
/// the raw angle id — including a stale fixed id naming no angle).
pub fn multicam_audio_mode_label(
    mode: &crate::multicam::MulticamAudioMode,
    angles: &[MulticamAngleRow],
) -> String {
    match mode {
        crate::multicam::MulticamAudioMode::Follow => "Follow active angle".to_string(),
        crate::multicam::MulticamAudioMode::Fixed { angle_id } => {
            let name = angles
                .iter()
                .find(|angle| &angle.angle_id == angle_id)
                .map(|angle| angle.name.as_str())
                .filter(|name| !name.is_empty());
            match name {
                Some(name) => format!("Fixed: {name}"),
                None => format!("Fixed: {angle_id}"),
            }
        }
    }
}

/// Offset map for the snapshot's angles (T2505): `angle_id ->
/// sanitized offset` for every row, in `BTreeMap` (angle-id) order —
/// the exact input shape of
/// `crate::multicam::set_multicam_angle_offsets` at the app apply
/// boundary. Pure: reads `props` only; unresolved snapshots (no
/// rows) yield an empty map.
pub fn multicam_offsets(
    props: &MulticamProps,
) -> std::collections::BTreeMap<String, f64> {
    props
        .angles
        .iter()
        .map(|angle| {
            (
                angle.angle_id.clone(),
                sanitize_multicam_offset(angle.offset_sec),
            )
        })
        .collect()
}

/// Name map for the snapshot's angles (T2537), mirroring
/// [`multicam_offsets`]: `angle_id -> trimmed name` for every row,
/// in `BTreeMap` (angle-id) order — the rename input the app apply
/// diffs/mutates against the stored source (changed ids only,
/// trimmed, non-blank; see the T2537 app hunk in the task report).
/// A blank row name stays blank in the map (no previous name is
/// known here): the differ maps it back to the source name via
/// [`sanitize_multicam_angle_name`] and the apply skips it, so a
/// blank edit never renames. Pure: reads `props` only; unresolved
/// snapshots (no rows) yield an empty map.
pub fn multicam_angle_names(
    props: &MulticamProps,
) -> std::collections::BTreeMap<String, String> {
    props
        .angles
        .iter()
        .map(|angle| (angle.angle_id.clone(), angle.name.trim().to_string()))
        .collect()
}

/// Whether a multicam snapshot's editable data (angle names,
/// offsets + audio mode) differs from the stored source (T2505;
/// names added T2537) — the app host's apply-time diff (the
/// Transition snapshot's app-boundary diff, T2465, is the
/// precedent): `true` when the sanitized audio modes differ (a
/// `Fixed` angle id compares trimmed), or any source angle's
/// trimmed name differs from its snapshot row's name sanitized
/// against the source name (a blank row name keeps the source
/// name, so a blank edit never differs; rows naming no source
/// angle are ignored, and a source angle without a row cannot
/// have been renamed, so it never differs on name — unlike
/// offsets, where a missing row compares against `0.0`), or any
/// source angle's sanitized offset differs from its snapshot
/// row's (rows naming no source angle are ignored, matching
/// `set_multicam_angle_offsets`' unknown-key rule; source angles
/// without a row compare against [`sanitize_multicam_offset`] of
/// `0.0`, i.e. they differ unless already at `0.0`).
///
/// Always `false` for unresolved snapshots or a snapshot whose
/// `source_id` is not `source`'s id: there is no seeded source data
/// to persist, so an unseeded placeholder never writes (the T2465
/// unseeded-transition rule). Pure: reads both inputs only.
pub fn multicam_props_differ_from_source(
    props: &MulticamProps,
    source: &crate::multicam::MulticamSource,
) -> bool {
    if !props.resolved || props.source_id.trim() != source.id {
        return false;
    }
    let audio_differs = match (&props.audio_mode, &source.audio) {
        (
            crate::multicam::MulticamAudioMode::Follow,
            crate::multicam::MulticamAudioMode::Follow,
        ) => false,
        (
            crate::multicam::MulticamAudioMode::Fixed { angle_id: view_id },
            crate::multicam::MulticamAudioMode::Fixed { angle_id: source_id },
        ) => view_id.trim() != source_id.trim(),
        _ => true,
    };
    if audio_differs {
        return true;
    }
    let view_names = multicam_angle_names(props);
    let names_differ = source.angles.iter().any(|angle| {
        let previous = angle.name.trim();
        let edited = view_names.get(&angle.id).map(String::as_str).unwrap_or("");
        sanitize_multicam_angle_name(previous, edited) != previous
    });
    if names_differ {
        return true;
    }
    let view_offsets = multicam_offsets(props);
    source.angles.iter().any(|angle| {
        let view_offset = view_offsets
            .get(&angle.id)
            .copied()
            .unwrap_or_else(|| sanitize_multicam_offset(0.0));
        view_offset != sanitize_multicam_offset(angle.offset)
    })
}

/// Render the Multicam section (T2505, migration 3.5.8): a
/// "Multicam" collapsing section over a [`MulticamProps`] snapshot,
/// sanitized first. Shows the source name, one row per angle
/// (editable name `TextEdit` bound to the row's name — trimmed on
/// commit, blank edits reverting to the previous name, T2537 —
/// `• active` marker for the clip's angle, media id, and an
/// editable sync-offset `DragValue`), an audio-mode selector
/// (`Follow active angle` / `Fixed: {angle}` per angle), and
/// [`MULTICAM_APPLY_NOTE`].
///
/// Honest scope: this fn only edits view state — angles/offsets/audio
/// mode live on `model::Project::multicam_sources`, so persistence is
/// the app host's apply (see [`ClipPropsView::multicam`]); angle
/// *switching* is not offered here (it stays in the app's Multicam
/// tab). An unresolved snapshot (tag seeded, source not seeded/found)
/// shows the source id, the active angle id, and an unavailable note
/// with no editors. [`render_inspector`] calls this when the view
/// carries a snapshot, after Transition; also callable standalone.
pub fn render_multicam_section(ui: &mut egui::Ui, multicam: &mut MulticamProps) {
    sanitize_multicam_props(multicam);
    let _ = egui::CollapsingHeader::new("Multicam")
        .default_open(true)
        .show(ui, |ui| {
            show_multicam_controls(ui, multicam);
        });
}

/// Multicam controls without the section heading (factored out of
/// [`render_multicam_section`] like the stabilization controls, so a
/// future isolated wiring can head it without duplicating the body):
/// source/angle display rows (per-angle name `TextEdit` — T2537,
/// sanitized via [`sanitize_multicam_angle_name`] on lost focus,
/// the web card's blur/Enter commit — and offset `DragValue`s),
/// and the audio-mode selector. Sanitizes first (idempotent).
fn show_multicam_controls(ui: &mut egui::Ui, multicam: &mut MulticamProps) {
    sanitize_multicam_props(multicam);
    if multicam.source_name.is_empty() {
        ui.label(format!("Source: {}", multicam.source_id));
    } else {
        ui.label(format!("Source: {}", multicam.source_name));
    }
    if !multicam.resolved {
        ui.label(format!("Active angle: {}", multicam.active_angle_id));
        ui.label(
            egui::RichText::new("Angles unavailable — source was not seeded from the project")
                .small()
                .weak(),
        );
        ui.label(egui::RichText::new(MULTICAM_APPLY_NOTE).small().weak());
        return;
    }
    for row in &mut multicam.angles {
        ui.horizontal(|ui| {
            // Angle rename (T2537): the name is a single-line edit
            // bound straight to the row; on lost focus (the web
            // card's blur/Enter commit) it sanitizes via
            // `sanitize_multicam_angle_name` against the name
            // captured before this frame's edit — trimmed, with a
            // blank edit reverting to that previous name. No click /
            // no focus leaves the row untouched. A still-blank name
            // (previous also blank) hints the angle id, matching
            // the pre-T2537 label fallback.
            let previous_name = row.name.clone();
            let angle_id_hint = row.angle_id.clone();
            let response = ui.add(
                TextEdit::singleline(&mut row.name)
                    .hint_text(angle_id_hint)
                    .desired_width(120.0),
            );
            if response.lost_focus() {
                row.name = sanitize_multicam_angle_name(&previous_name, &row.name);
            }
            response
                .on_hover_text("Angle name — blank reverts to the previous name");
            if row.is_active {
                ui.label("• active");
            }
            ui.label(egui::RichText::new(row.media_id.clone()).small().weak());
            let response = ui.add(
                DragValue::new(&mut row.offset_sec)
                    .speed(0.1)
                    .suffix(" s"),
            );
            response.on_hover_text(
                "Sync offset: shared-timeline time at which this angle's media time 0 plays",
            );
        });
    }
    ui.label("Audio mode");
    ui.horizontal_wrapped(|ui| {
        let follow_selected =
            matches!(multicam.audio_mode, crate::multicam::MulticamAudioMode::Follow);
        if ui
            .selectable_label(follow_selected, "Follow active angle")
            .clicked()
        {
            multicam.audio_mode = crate::multicam::MulticamAudioMode::Follow;
        }
        // Clone the choices first: selecting a fixed angle mutates
        // `audio_mode` while the row list is only read here.
        let choices: Vec<(String, String)> = multicam
            .angles
            .iter()
            .map(|angle| {
                let label = if angle.name.trim().is_empty() {
                    angle.angle_id.clone()
                } else {
                    angle.name.clone()
                };
                (angle.angle_id.clone(), label)
            })
            .collect();
        for (angle_id, label) in choices {
            let selected = matches!(
                &multicam.audio_mode,
                crate::multicam::MulticamAudioMode::Fixed { angle_id: fixed }
                    if fixed == &angle_id
            );
            if ui
                .selectable_label(selected, format!("Fixed: {label}"))
                .clicked()
            {
                multicam.audio_mode =
                    crate::multicam::MulticamAudioMode::Fixed { angle_id };
            }
        }
    });
    ui.label(
        egui::RichText::new(multicam_audio_mode_label(
            &multicam.audio_mode,
            &multicam.angles,
        ))
        .small()
        .weak(),
    );
    ui.label(egui::RichText::new(MULTICAM_APPLY_NOTE).small().weak());
}

/// Editable crop snapshot for the Crop section (T2549, migration
/// 3.3.3): one clip's per-edge crop shaves as fractions of the source
/// texture dimension on that axis — the
/// [`crate::crop::CropRect`] spelling of the model rect
/// (`model::Crop`: `x = left`, `y = top`, `width = 1 - left - right`,
/// `height = 1 - top - bottom`; all normalised texture fractions,
/// `crop.rs` read-first). Stored on [`ClipPropsView::crop`]; see that
/// field for the seeding/resolution split and the app-boundary apply
/// seam — this struct itself writes nothing to the model.
#[derive(Clone, Debug, PartialEq)]
pub struct CropProps {
    /// Fraction shaved off the left edge (model `crop.x`).
    pub left: f32,
    /// Fraction shaved off the top edge (model `crop.y`).
    pub top: f32,
    /// Fraction shaved off the right edge
    /// (`1 - x - width` on the model side).
    pub right: f32,
    /// Fraction shaved off the bottom edge
    /// (`1 - y - height` on the model side).
    pub bottom: f32,
    /// Whether the edges were seeded from the actual model crop on
    /// the clip (`true` — including the resolved-identity seed for an
    /// absent crop, see [`crop_props_from_model_clip`]) or are an
    /// unseeded placeholder (`false`, the [`Default`]). The section
    /// shows an honest unavailable note and no editors while `false`,
    /// and [`crop_props_differ_from_model`] never reports a diff for
    /// one (the T2505 unresolved rule). Unlike multicam there is no
    /// second data level to resolve from, so `from_model_clip*`
    /// always seeds `true`.
    pub resolved: bool,
}

impl Default for CropProps {
    fn default() -> Self {
        Self {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            resolved: false,
        }
    }
}

impl CropProps {
    /// Sanitize in place (see [`sanitize_crop_props`]).
    pub fn sanitize(&mut self) {
        sanitize_crop_props(self);
    }

    /// The snapshot as a [`crate::crop::CropRect`] (raw edges —
    /// callers sanitize via `CropRect::sanitized` where needed; the
    /// conversion fns in this module sanitize first).
    pub fn rect(&self) -> crate::crop::CropRect {
        crate::crop::CropRect {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }

    /// Snapshot from a `CropRect`, sanitized and marked resolved
    /// (the rect is the seeded model spelling — see
    /// [`crop_props_from_model_clip`]).
    pub fn from_rect(rect: crate::crop::CropRect) -> Self {
        let clean = rect.sanitized();
        Self {
            left: clean.left,
            top: clean.top,
            right: clean.right,
            bottom: clean.bottom,
            resolved: true,
        }
    }

    /// Restore the identity crop (all edges `0.0`), keeping
    /// [`resolved`](Self::resolved) as-is — the section's Reset
    /// button. Pure view state: the model clip changes only when the
    /// app host applies a resulting diff.
    pub fn reset(&mut self) {
        self.left = 0.0;
        self.top = 0.0;
        self.right = 0.0;
        self.bottom = 0.0;
    }

    /// The model spelling of this snapshot:
    /// `Some(model::Crop)` via `CropRect::to_model_crop`
    /// (`x = left`, `y = top`, `width = 1 - left - right`,
    /// `height = 1 - top - bottom`, sanitized on a copy), or `None`
    /// for the identity rect — so callers can store an absent
    /// `Transform.crop` instead of a full-frame one. Pure conversion
    /// (reads the sanitized rect only); callers must gate the write
    /// on [`crop_props_differ_from_model`] so an unresolved
    /// placeholder never lands (and so an `extra`-carrying model
    /// crop is not churned by an unrelated apply).
    pub fn to_model_crop_option(&self) -> Option<model::Crop> {
        self.rect().to_model_crop_option()
    }
}

/// Sanitize a [`CropProps`] snapshot in place (T2549): every edge
/// goes through `CropRect::sanitize` — non-finite edges fall back to
/// `0.0`, edges clamp into `0.0..=0.9` (a fraction of the texture
/// dimension; the model `Crop` units are normalised fractions —
/// `x`/`y`/`width`/`height` of the frame — so the `0.9` cap sits
/// inside the web's `0..=1` fraction range), and each opposite pair
/// is scaled back proportionally when `left + right` / `top + bottom`
/// would exceed `0.99`, leaving at least `MIN_VISIBLE_FRACTION` of
/// the texture visible so a renderer never divides by a
/// zero/negative visible area (the `crate::crop` invariants — the
/// same clamp the model conversions apply). `-0.0` edges normalise
/// to `0.0` via the clamp. [`resolved`](CropProps::resolved) is
/// left untouched, and an identity snapshot stays `Some` (unlike
/// the multicam blank-id drop: identity is a real, resolved state).
pub fn sanitize_crop_props(props: &mut CropProps) {
    let clean = props.rect().sanitized();
    props.left = clean.left;
    props.top = clean.top;
    props.right = clean.right;
    props.bottom = clean.bottom;
}

/// Resolved crop snapshot from a model clip (T2549) — the seeding
/// entry point for `from_model_clip*` and the app host's
/// `reconcile_inspector` re-seed (STOP-reported hunk A): always
/// `Some`, [`resolved`](CropProps::resolved) `true`, because the
/// crop is clip-local data (`clip.transform.crop`) fully readable
/// here. A stored `model::Crop` maps through
/// `CropRect::from_model_crop` (`left = x`, `top = y`,
/// `right = 1 - x - width`, `bottom = 1 - y - height`, clamped to
/// the `CropRect` invariants — unrepresentable crops such as an
/// edge over `0.9` are clamped, exactly as in `crop.rs`); an absent
/// crop (`None`, the common case) seeds the resolved identity rect
/// so the Crop section can create a crop where none existed — its
/// [`to_model_crop_option`](CropProps::to_model_crop_option) still
/// converts back to `None`, and
/// [`crop_props_differ_from_model`] reports no diff against the
/// absent crop. Pure: reads `clip` only.
pub fn crop_props_from_model_clip(clip: &model::Clip) -> Option<CropProps> {
    let rect = match &clip.transform.crop {
        Some(crop) => crate::crop::CropRect::from_model_crop(crop),
        None => crate::crop::CropRect::default(),
    };
    Some(CropProps::from_rect(rect))
}

/// Whether a crop snapshot's sanitized edges differ from the model
/// clip's crop (T2549) — the app host's apply-time diff (the
/// multicam snapshot's [`multicam_props_differ_from_source`] is the
/// precedent; here the comparison target is the clip itself, since
/// the crop is clip-local): `true` when the snapshot's sanitized
/// rect differs from the rect seeded by
/// [`crop_props_from_model_clip`] (absent model crop == identity
/// rect, so an untouched identity snapshot never differs, and a
/// Reset back to identity differs exactly when the model still
/// carries a crop — writing `None` then clears it). Unknown
/// `model::Crop::extra` keys have no snapshot counterpart and are
/// never compared (they survive unless the app write replaces the
/// crop — see [`CropProps::to_model_crop_option`]). Always `false`
/// for unresolved snapshots: there is no seeded model data to
/// persist, so an unseeded placeholder never writes (the T2505
/// unresolved rule). Exact `==` on sanitized rects, matching the
/// file's no-epsilon convention. Pure: reads both inputs only.
pub fn crop_props_differ_from_model(props: &CropProps, clip: &model::Clip) -> bool {
    if !props.resolved {
        return false;
    }
    let seeded = crop_props_from_model_clip(clip).expect("crop seed is always Some");
    props.rect().sanitized() != seeded.rect().sanitized()
}

/// Render the Crop section (T2549, migration 3.3.3): a "Crop"
/// collapsing section over a [`CropProps`] snapshot, sanitized
/// first. One `DragValue` row per edge (Left / Top / Right / Bottom,
/// texture fractions `0.0..=1.0`, sanitized after each row so an
/// over-full opposite pair scales back before the next row reads
/// it — the `crate::crop::render_crop_panel` pattern, reimplemented
/// as rows because that panel heads itself with `ui.heading("Crop")`
/// and needs a source texture size for its aspect presets, neither
/// of which the inspector has), a visible-size readout, a Reset
/// button, and [`CROP_APPLY_NOTE`].
///
/// Honest scope: this fn only edits view state — persistence is the
/// app host's apply (see [`ClipPropsView::crop`]), and no preview
/// drag handles are offered here (on-preview handles stay a
/// follow-up; `crate::crop`'s handle geometry exists unwired). An
/// unresolved snapshot (placeholder — only manually built views;
/// `from_model_clip*` always seeds resolved) shows an unavailable
/// note with no editors. [`render_inspector`] calls this for visual
/// kinds carrying a snapshot, after Transform; also callable
/// standalone.
pub fn render_crop_section(ui: &mut egui::Ui, crop: &mut CropProps) {
    sanitize_crop_props(crop);
    let _ = egui::CollapsingHeader::new("Crop")
        .default_open(true)
        .show(ui, |ui| {
            show_crop_controls(ui, crop);
        });
}

/// Crop controls without the section heading (factored out of
/// [`render_crop_section`] like the multicam/stabilization
/// controls): per-edge `DragValue` rows, the visible-size readout,
/// and Reset. Sanitizes first (idempotent) and after each row.
fn show_crop_controls(ui: &mut egui::Ui, crop: &mut CropProps) {
    sanitize_crop_props(crop);
    if !crop.resolved {
        ui.label(
            egui::RichText::new("Crop unavailable — no model crop was seeded for this clip")
                .small()
                .weak(),
        );
        ui.label(egui::RichText::new(CROP_APPLY_NOTE).small().weak());
        return;
    }
    // One DragValue per edge, fraction of the texture width/height
    // on that axis (0.0..=1.0 widget range; `sanitize_crop_props`
    // then applies the CropRect cap/pair rules). Sanitize after
    // each row so a pair over-fill is scaled back immediately.
    let edge_row = |ui: &mut egui::Ui, value: &mut f32, text: &str| {
        ui.horizontal(|ui| {
            ui.label(text);
            ui.add(
                DragValue::new(value)
                    .range(0.0..=1.0)
                    .speed(0.01),
            );
        });
    };
    edge_row(ui, &mut crop.left, "Left");
    sanitize_crop_props(crop);
    edge_row(ui, &mut crop.top, "Top");
    sanitize_crop_props(crop);
    edge_row(ui, &mut crop.right, "Right");
    sanitize_crop_props(crop);
    edge_row(ui, &mut crop.bottom, "Bottom");
    sanitize_crop_props(crop);

    let rect = crop.rect().sanitized();
    ui.label(format!(
        "Visible {:.0}% × {:.0}%",
        rect.width_fraction() * 100.0,
        rect.height_fraction() * 100.0
    ));
    if ui.button("Reset").clicked() {
        crop.reset();
    }
    ui.label(egui::RichText::new(CROP_APPLY_NOTE).small().weak());
}

/// One bezier path point of a mask snapshot (T2599): composition
/// fractions `x`/`y` (`0.0..=1.0` after sanitizing — web path
/// coordinates are percentages of the composition,
/// `MaskSection.tsx:27-32,74-78`), plus the optional bezier
/// handles (`handleIn` / `handleOut` on web `BezierPoint`,
/// `mask-engine.ts:6-9`; absent on corner points). Handles are
/// carried for readout fidelity but no native renderer consumes
/// them yet (see [`ClipPropsView::masks`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaskPointProps {
    /// Horizontal composition fraction.
    pub x: f32,
    /// Vertical composition fraction.
    pub y: f32,
    /// `handleIn` as `(x, y)` fractions, when the point is smooth.
    pub handle_in: Option<(f32, f32)>,
    /// `handleOut` as `(x, y)` fractions, when the point is smooth.
    pub handle_out: Option<(f32, f32)>,
}

/// Mask kind (T2599): the web `Mask.type` union
/// (`mask-engine.ts:86` — `"shape" | "drawn" | "track-matte"`; the
/// shape sub-kinds rectangle/ellipse/polygon are already baked
/// into the stored bezier `path` by `shapeToPath`, so the saved
/// type is just `"shape"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MaskKind {
    /// `"shape"`: a baked rectangle/ellipse/polygon path.
    Shape,
    /// `"drawn"`: a free-form pen path.
    Drawn,
    /// `"track-matte"`: another clip drives the visible region.
    TrackMatte,
}

impl MaskKind {
    /// Every kind, in web `MaskSection` shape-button order
    /// (shapes first, then drawn, then track matte).
    pub const ALL: &'static [MaskKind; 3] = &[Self::Shape, Self::Drawn, Self::TrackMatte];

    /// The stored web spelling (`"shape"` / `"drawn"` /
    /// `"track-matte"`).
    pub fn web_str(self) -> &'static str {
        match self {
            Self::Shape => "shape",
            Self::Drawn => "drawn",
            Self::TrackMatte => "track-matte",
        }
    }

    /// Parse the stored web spelling; anything else is `None`
    /// (the entry then fails to seed — see
    /// [`mask_entry_from_value`]).
    pub fn from_web_str(value: &str) -> Option<Self> {
        match value {
            "shape" => Some(Self::Shape),
            "drawn" => Some(Self::Drawn),
            "track-matte" => Some(Self::TrackMatte),
            _ => None,
        }
    }

    /// Display label (web `MaskSection.tsx:59`: `"Shape Mask"` /
    /// `"Drawn Mask"` / `"Track Matte"`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Shape => "Shape Mask",
            Self::Drawn => "Drawn Mask",
            Self::TrackMatte => "Track Matte",
        }
    }
}

/// How a mask combines with the previous masks on the same clip
/// (T2599): web `MaskCombineMode` (`mask-engine.ts:57-64` —
/// `"add" | "subtract" | "intersect" | "difference"`; a missing
/// mode means `"intersect"`, the first mask ignores its mode).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MaskCombineMode {
    /// `"add"`: union with the accumulated matte.
    Add,
    /// `"subtract"`: cut out of the accumulated matte.
    Subtract,
    /// `"intersect"`: keep only the overlap (the missing-mode
    /// default).
    Intersect,
    /// `"difference"`: symmetric difference (xor).
    Difference,
}

impl MaskCombineMode {
    /// Every mode, in web `MASK_COMBINE_MODES` order
    /// (`mask-engine.ts:59-64`).
    pub const ALL: &'static [MaskCombineMode; 4] =
        &[Self::Add, Self::Subtract, Self::Intersect, Self::Difference];

    /// The stored web spelling.
    pub fn web_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Subtract => "subtract",
            Self::Intersect => "intersect",
            Self::Difference => "difference",
        }
    }

    /// Parse the stored web spelling; anything else is `None`
    /// (seeding then falls back to [`Intersect`](Self::Intersect),
    /// the web missing-mode default).
    pub fn from_web_str(value: &str) -> Option<Self> {
        match value {
            "add" => Some(Self::Add),
            "subtract" => Some(Self::Subtract),
            "intersect" => Some(Self::Intersect),
            "difference" => Some(Self::Difference),
            _ => None,
        }
    }

    /// Display label (web toggle labels are the capitalised
    /// spellings, `MaskSection.tsx:85`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Add => "Add",
            Self::Subtract => "Subtract",
            Self::Intersect => "Intersect",
            Self::Difference => "Difference",
        }
    }
}

/// What a mask controls (T2599): web `MaskTarget`
/// (`mask-engine.ts:127` — `"visibility" | "effects"`; missing
/// means `"visibility"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MaskTarget {
    /// `"visibility"`: only the matte part of the clip is visible.
    Visibility,
    /// `"effects"`: the clip stays fully visible; its effects and
    /// colour grade show only where the matte is opaque (or clear,
    /// when inverted).
    Effects,
}

impl MaskTarget {
    /// The stored web spelling.
    pub fn web_str(self) -> &'static str {
        match self {
            Self::Visibility => "visibility",
            Self::Effects => "effects",
        }
    }

    /// Parse the stored web spelling; anything else is `None`
    /// (seeding then falls back to [`Visibility`](Self::Visibility),
    /// the web missing-mode default).
    pub fn from_web_str(value: &str) -> Option<Self> {
        match value {
            "visibility" => Some(Self::Visibility),
            "effects" => Some(Self::Effects),
            _ => None,
        }
    }

    /// Display label (web `ObjectMaskControls.tsx:31-32`:
    /// `"Clip visibility"` / `"Effects only"`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Visibility => "Clip visibility",
            Self::Effects => "Effects only",
        }
    }
}

/// Which channel of the source clip drives a track-matte mask
/// (T2599): web `Mask.matteSource` (`mask-engine.ts:109` —
/// `"alpha" | "luminance" | "bounds"`; missing means `"bounds"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MaskMatteSource {
    /// `"bounds"`: the source clip's bounding box (the default).
    Bounds,
    /// `"alpha"`: the source's alpha channel.
    Alpha,
    /// `"luminance"`: the source's brightness.
    Luminance,
}

impl MaskMatteSource {
    /// The stored web spelling.
    pub fn web_str(self) -> &'static str {
        match self {
            Self::Bounds => "bounds",
            Self::Alpha => "alpha",
            Self::Luminance => "luminance",
        }
    }

    /// Parse the stored web spelling; anything else is `None`
    /// (seeding then falls back to [`Bounds`](Self::Bounds), the
    /// web missing-mode default).
    pub fn from_web_str(value: &str) -> Option<Self> {
        match value {
            "bounds" => Some(Self::Bounds),
            "alpha" => Some(Self::Alpha),
            "luminance" => Some(Self::Luminance),
            _ => None,
        }
    }

    /// Display label (web toggle labels are the capitalised
    /// spellings, `MaskSection.tsx:48-50`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Bounds => "Bounds",
            Self::Alpha => "Alpha",
            Self::Luminance => "Luminance",
        }
    }
}

/// One mask of a clip (T2599): the read-only snapshot spelling of
/// one web `Mask` (`mask-engine.ts:83-125`). Keyframe *paths* are
/// not carried — only their times ([`keyframe_times`](Self::keyframe_times)) —
/// because the snapshot is a readout; the full `MaskKeyframe`s
/// stay lossless in the typed `model::Project::masks` carrier
/// (see [`ClipPropsView::masks`]).
#[derive(Clone, Debug, PartialEq)]
pub struct MaskEntryProps {
    /// Stored mask id (`Mask.id`), trimmed; never blank after
    /// sanitizing (blank-id entries are dropped — see
    /// [`sanitize_mask_props`]).
    pub id: String,
    /// Mask kind (`Mask.type`).
    pub kind: MaskKind,
    /// Bezier path points in composition fractions
    /// (`Mask.path.points`).
    pub points: Vec<MaskPointProps>,
    /// Whether the path closes (`Mask.path.closed`; every web
    /// creator sets `true`).
    pub closed: bool,
    /// Feather width in px, `0..=100` after sanitizing
    /// (`Mask.feathering`).
    pub feathering: f32,
    /// Whether the matte is inverted (`Mask.inverted`).
    pub inverted: bool,
    /// Mask expansion in px, `-100..=100` after sanitizing
    /// (`Mask.expansion`).
    pub expansion: f32,
    /// Matte opacity, `0..=1` after sanitizing (`Mask.opacity`).
    pub opacity: f32,
    /// Path-keyframe times in seconds, ascending after sanitizing
    /// (`Mask.keyframes[].time` only — paths/easing stay stored).
    pub keyframe_times: Vec<f64>,
    /// Track-matte source clip id (`Mask.sourceClipId`), trimmed;
    /// `None` when absent/blank (and meaningless off track-matte).
    pub source_clip_id: Option<String>,
    /// Track-matte channel (`Mask.matteSource`).
    pub matte_source: MaskMatteSource,
    /// Combine mode against previous masks (`Mask.combine`).
    pub combine: MaskCombineMode,
    /// What the matte controls (`Mask.appliesTo`).
    pub applies_to: MaskTarget,
    /// Whether the path lives in source (unstabilized) space
    /// (`Mask.space == "source"`, `mask-engine.ts:119-124`).
    pub source_space: bool,
}

impl Default for MaskEntryProps {
    /// The web fresh-mask defaults (`createEditorMask`,
    /// `clip-masks.ts:25-26`): a shape mask, no feather/expansion,
    /// fully opaque, not inverted, no keyframes, intersect /
    /// visibility / bounds defaults, monitor space.
    fn default() -> Self {
        Self {
            id: String::new(),
            kind: MaskKind::Shape,
            points: Vec::new(),
            closed: true,
            feathering: DEFAULT_FEATHERING_PX,
            inverted: false,
            expansion: DEFAULT_EXPANSION_PX,
            opacity: DEFAULT_MASK_OPACITY,
            keyframe_times: Vec::new(),
            source_clip_id: None,
            matte_source: MaskMatteSource::Bounds,
            combine: MaskCombineMode::Intersect,
            applies_to: MaskTarget::Visibility,
            source_space: false,
        }
    }
}

impl MaskEntryProps {
    /// Sanitize in place (see [`sanitize_mask_entry`]).
    pub fn sanitize(&mut self) {
        sanitize_mask_entry(self);
    }
}

/// Mask snapshot for the Masking section (T2599, migration 3.5.7):
/// every mask stored for one clip. Stored on
/// [`ClipPropsView::masks`]; see that field for the seeding split
/// (unresolved from `from_model_clip*`, resolved by the app host
/// from the project) and the read-only seam — this struct writes
/// nothing to the model.
#[derive(Clone, Debug, PartialEq)]
pub struct MaskProps {
    /// This clip's masks, in stored order (empty while unresolved
    /// or when the clip has none).
    pub masks: Vec<MaskEntryProps>,
    /// Whether `masks` were seeded from the actual stored
    /// project masks (`true`) or are an unseeded placeholder
    /// (`false` — `from_model_clip*` has no project). The section
    /// shows an honest unavailable note and no readout while
    /// `false`, and neither mask differ
    /// ([`mask_props_differ_from_project_masks`] /
    /// [`mask_props_differ_from_typed_masks`]) ever reports a diff
    /// for one (the multicam unresolved rule).
    pub resolved: bool,
}

impl Default for MaskProps {
    /// The unresolved placeholder (empty, not seeded) — the
    /// [`MaskProps::unresolved`] shape.
    fn default() -> Self {
        Self::unresolved()
    }
}

impl MaskProps {
    /// The unresolved placeholder: no masks, not seeded (the
    /// `from_model_clip*` seed — see [`mask_props_from_model_clip`]).
    pub fn unresolved() -> Self {
        Self {
            masks: Vec::new(),
            resolved: false,
        }
    }

    /// Sanitize in place (see [`sanitize_mask_props`]).
    pub fn sanitize(&mut self) {
        sanitize_mask_props(self);
    }
}

/// Clamp one mask path fraction into `0.0..=1.0` (T2599): finite
/// input saturates at the web path-coordinate bounds (the web
/// point editors clamp percentages to `0..=100`,
/// `MaskSection.tsx:29`); non-finite input falls back to `0.0`
/// (the [`crate::crop::clamp_edge`] direction). `-0.0` normalises
/// to `0.0`. Pure.
pub fn clamp_mask_fraction(value: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(0.0, 1.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        0.0
    }
}

/// Clamp a mask feathering into `0..=100` px (T2599 — the web
/// slider range and the `clip-masks.ts:43-44` save guard); a
/// non-finite input falls back to [`DEFAULT_FEATHERING_PX`]
/// (`+inf` therefore reads as `0`, not the cap — the web guard
/// rejects it outright). Pure.
pub fn clamp_feathering_px(value: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(MIN_FEATHERING_PX, MAX_FEATHERING_PX);
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        DEFAULT_FEATHERING_PX
    }
}

/// Clamp a mask expansion into `-100..=100` px (T2599 — the web
/// slider range and save guard); a non-finite input falls back to
/// [`DEFAULT_EXPANSION_PX`]. Pure.
pub fn clamp_expansion_px(value: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(MIN_EXPANSION_PX, MAX_EXPANSION_PX);
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        DEFAULT_EXPANSION_PX
    }
}

/// Clamp a mask opacity into `0..=1` (T2599 — the web `0..1`
/// storage scale, `MaskSection.tsx:89` dividing the percent slider
/// by 100); a non-finite input falls back to
/// [`DEFAULT_MASK_OPACITY`] (the fresh-mask value — the web guard
/// rejects non-finite outright). Pure.
pub fn clamp_mask_opacity(value: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(0.0, 1.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        DEFAULT_MASK_OPACITY
    }
}

/// Sanitize one mask point in place (T2599): `x`/`y` and any
/// handle coordinates go through [`clamp_mask_fraction`]. Pure.
pub fn sanitize_mask_point(point: &mut MaskPointProps) {
    point.x = clamp_mask_fraction(point.x);
    point.y = clamp_mask_fraction(point.y);
    if let Some(handle) = point.handle_in.as_mut() {
        handle.0 = clamp_mask_fraction(handle.0);
        handle.1 = clamp_mask_fraction(handle.1);
    }
    if let Some(handle) = point.handle_out.as_mut() {
        handle.0 = clamp_mask_fraction(handle.0);
        handle.1 = clamp_mask_fraction(handle.1);
    }
}

/// Sanitize one keyframe time (T2599): finite non-negative values
/// are kept verbatim except `-0.0`, which normalises to `0.0`;
/// anything else (negative, `NaN`, infinities) is dropped by the
/// caller instead of folding to a cliff-edge `0.0` keyframe near
/// the clip start. Pure.
pub fn sanitize_mask_keyframe_time(value: f64) -> Option<f64> {
    if value.is_finite() && value >= 0.0 {
        Some(if value == 0.0 { 0.0 } else { value })
    } else {
        None
    }
}

/// Sanitize a [`MaskEntryProps`] in place (T2599): the id and
/// track-matte source id are trimmed (a blank source id becomes
/// `None`); feathering / expansion / opacity clamp via
/// [`clamp_feathering_px`] / [`clamp_expansion_px`] /
/// [`clamp_mask_opacity`] (the web slider + save-guard ranges);
/// every point/handle fraction clamps into `0..=1`; keyframe
/// times keep only finite non-negative values (see
/// [`sanitize_mask_keyframe_time`]) sorted ascending. Does not
/// drop a blank-id entry itself — that is
/// [`sanitize_mask_props`]' job. Pure.
pub fn sanitize_mask_entry(entry: &mut MaskEntryProps) {
    entry.id = entry.id.trim().to_string();
    entry.feathering = clamp_feathering_px(entry.feathering);
    entry.expansion = clamp_expansion_px(entry.expansion);
    entry.opacity = clamp_mask_opacity(entry.opacity);
    for point in &mut entry.points {
        sanitize_mask_point(point);
    }
    let mut times: Vec<f64> = entry
        .keyframe_times
        .iter()
        .filter_map(|&time| sanitize_mask_keyframe_time(time))
        .collect();
    times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    entry.keyframe_times = times;
    sanitize_optional_id(&mut entry.source_clip_id);
}

/// Sanitize a [`MaskProps`] snapshot in place (T2599): entries
/// with a blank id are dropped (web mask ids are unique and
/// non-blank — the `clip-masks.ts:41-45` save guard), duplicate
/// ids keep the first occurrence, and every survivor goes through
/// [`sanitize_mask_entry`]. Entry order is otherwise preserved
/// (combine modes are positional — the first mask ignores its
/// mode). [`resolved`](MaskProps::resolved) is left untouched, and
/// an empty snapshot stays `Some` at the view level (unlike the
/// multicam blank-source drop: empty/unresolved is a meaningful
/// honest state here). Pure.
pub fn sanitize_mask_props(props: &mut MaskProps) {
    let mut seen: Vec<String> = Vec::new();
    props.masks.retain(|entry| {
        let id = entry.id.trim();
        if id.is_empty() || seen.iter().any(|known| known == id) {
            false
        } else {
            seen.push(id.to_string());
            true
        }
    });
    for entry in &mut props.masks {
        sanitize_mask_entry(entry);
    }
}

/// Parse one stored mask point (`{x, y, handleIn?, handleOut?}`,
/// web `BezierPoint` `mask-engine.ts:1-9`): `None` when `x`/`y` are
/// not numbers (the point fails to seed and is dropped by the
/// caller); a malformed handle (`handleIn`/`handleOut` present but
/// not a numeric `{x, y}`) drops just the handle, keeping the
/// point as a corner. Pure (no sanitizing — the entry sanitize
/// pass in [`mask_entry_from_value`] clamps everything).
fn mask_point_from_value(value: &serde_json::Value) -> Option<MaskPointProps> {
    let point = |handle: Option<&serde_json::Value>| -> Option<(f32, f32)> {
        let handle = handle?;
        Some((
            handle.get("x")?.as_f64()? as f32,
            handle.get("y")?.as_f64()? as f32,
        ))
    };
    Some(MaskPointProps {
        x: value.get("x")?.as_f64()? as f32,
        y: value.get("y")?.as_f64()? as f32,
        handle_in: point(value.get("handleIn")),
        handle_out: point(value.get("handleOut")),
    })
}

/// Parse one stored web mask object into a sanitized
/// [`MaskEntryProps`] (T2599): `None` — the entry does not seed —
/// when the value is not an object, `id` is not a non-blank
/// string, or `type` is not one of the three web spellings (see
/// [`MaskKind::from_web_str`]). Lenient web defaults elsewhere,
/// exactly the web readers' fallbacks: missing `path.points`
/// reads as no points, missing/non-bool `path.closed` as `true`
/// (every web creator sets it), missing numbers as the fresh-mask
/// defaults (feathering/expansion `0`, opacity `1`), missing
/// `combine` as intersect, `appliesTo` as visibility,
/// `matteSource` as bounds; non-object keyframes and non-numeric
/// keyframe times are skipped. The entry is sanitized before
/// returning. Pure: reads `value` only.
pub fn mask_entry_from_value(value: &serde_json::Value) -> Option<MaskEntryProps> {
    if !value.is_object() {
        return None;
    }
    let id = value.get("id")?.as_str()?.trim().to_string();
    if id.is_empty() {
        return None;
    }
    let kind = MaskKind::from_web_str(value.get("type")?.as_str()?)?;
    let path = value.get("path");
    let points: Vec<MaskPointProps> = path
        .and_then(|path| path.get("points"))
        .and_then(|points| points.as_array())
        .map(|points| points.iter().filter_map(mask_point_from_value).collect())
        .unwrap_or_default();
    let closed = path
        .and_then(|path| path.get("closed"))
        .and_then(|value| value.as_bool())
        .unwrap_or(true);
    let number = |key: &str, fallback: f32| -> f32 {
        value
            .get(key)
            .and_then(|value| value.as_f64())
            .map(|value| value as f32)
            .unwrap_or(fallback)
    };
    let keyframe_times: Vec<f64> = value
        .get("keyframes")
        .and_then(|keyframes| keyframes.as_array())
        .map(|keyframes| {
            keyframes
                .iter()
                .filter_map(|keyframe| keyframe.get("time").and_then(|time| time.as_f64()))
                .collect()
        })
        .unwrap_or_default();
    let mut entry = MaskEntryProps {
        id,
        kind,
        points,
        closed,
        feathering: number("feathering", DEFAULT_FEATHERING_PX),
        inverted: value
            .get("inverted")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        expansion: number("expansion", DEFAULT_EXPANSION_PX),
        opacity: number("opacity", DEFAULT_MASK_OPACITY),
        keyframe_times,
        source_clip_id: value
            .get("sourceClipId")
            .and_then(|value| value.as_str())
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty()),
        matte_source: value
            .get("matteSource")
            .and_then(|value| value.as_str())
            .and_then(MaskMatteSource::from_web_str)
            .unwrap_or(MaskMatteSource::Bounds),
        combine: value
            .get("combine")
            .and_then(|value| value.as_str())
            .and_then(MaskCombineMode::from_web_str)
            .unwrap_or(MaskCombineMode::Intersect),
        applies_to: value
            .get("appliesTo")
            .and_then(|value| value.as_str())
            .and_then(MaskTarget::from_web_str)
            .unwrap_or(MaskTarget::Visibility),
        source_space: value
            .get("space")
            .and_then(|value| value.as_str())
            .map(|space| space == "source")
            .unwrap_or(false),
    };
    sanitize_mask_entry(&mut entry);
    Some(entry)
}

/// Resolved mask snapshot from stored project masks (T2599) —
/// the app host's seeding entry point (called from
/// `reconcile_inspector`): `None` when `masks_value` is `None` or
/// not an array (nothing stored to seed from — the caller then
/// keeps whatever the view carries); otherwise `Some` with
/// [`resolved`](MaskProps::resolved) `true`, holding exactly the
/// entries whose stored `clipId` equals `clip_id` (the web
/// `MaskSection.tsx:98` filter, exact match) and that parse via
/// [`mask_entry_from_value`] (malformed entries for this clip are
/// dropped, never guessed at), in stored order, sanitized. An
/// empty result is a real resolved state (the clip has no masks —
/// the section shows [`MASK_NO_MASKS_LABEL`]). Pure: reads
/// `masks_value` only.
pub fn mask_props_from_project_masks(
    masks_value: Option<&serde_json::Value>,
    clip_id: &str,
) -> Option<MaskProps> {
    let stored = masks_value?.as_array()?;
    let masks: Vec<MaskEntryProps> = stored
        .iter()
        .filter(|value| {
            value
                .get("clipId")
                .and_then(|clip| clip.as_str())
                .map(|clip| clip == clip_id)
                .unwrap_or(false)
        })
        .filter_map(mask_entry_from_value)
        .collect();
    let mut props = MaskProps {
        masks,
        resolved: true,
    };
    sanitize_mask_props(&mut props);
    Some(props)
}

/// Map one typed [`model::ProjectMask`] into a sanitized
/// [`MaskEntryProps`] (T2604) — the typed counterpart of
/// [`mask_entry_from_value`], shared by
/// [`mask_props_from_model_project`] and
/// [`mask_props_differ_from_typed_masks`]. `None` — the entry does
/// not seed — when the id is blank after trimming or `mask_type`
/// is not one of the three web spellings (see
/// [`MaskKind::from_web_str`]), exactly the `Value` reader's drop
/// rule. Every other fallback is also the `Value` reader's, applied
/// to the typed values: `combine`/`matteSource`/`appliesTo` go
/// through their `from_web_str` readers with the
/// intersect/bounds/visibility fallbacks when absent or unknown,
/// `space == "source"` sets `source_space`, the track-matte source
/// id is trimmed (blank becomes `None`), and path points map
/// `{x, y}` plus `handleIn`/`handleOut` (`model::Point`s) into
/// [`MaskPointProps`]. The typed carrier has already defaulted the
/// plain scalars at parse time (feathering/expansion `0`, opacity
/// `1`, `inverted` `false`, closed empty path, no keyframes), so
/// absent web optionals arrive here already at the fresh-mask
/// values and only the semantic optionals above need fallbacks.
/// `keyframe_times` carries only `time` values (paths/easing stay
/// in the typed carrier); the sanitize pass keeps finite
/// non-negative times and sorts ascending, dropping the rest.
/// Malformed points/handles/keyframes never reach this fn — the
/// model's lenient deserializers already dropped them per-level
/// (so a bare `{time}` keyframe, which the `Value` reader keeps,
/// is gone before seeding). Pure: reads `mask` only.
pub fn mask_entry_from_typed(mask: &model::ProjectMask) -> Option<MaskEntryProps> {
    let id = mask.id.trim().to_string();
    if id.is_empty() {
        return None;
    }
    let kind = MaskKind::from_web_str(&mask.mask_type)?;
    let points: Vec<MaskPointProps> = mask
        .path
        .points
        .iter()
        .map(|point| MaskPointProps {
            x: point.x as f32,
            y: point.y as f32,
            handle_in: point
                .handle_in
                .as_ref()
                .map(|handle| (handle.x as f32, handle.y as f32)),
            handle_out: point
                .handle_out
                .as_ref()
                .map(|handle| (handle.x as f32, handle.y as f32)),
        })
        .collect();
    let mut entry = MaskEntryProps {
        id,
        kind,
        points,
        closed: mask.path.closed,
        feathering: mask.feathering as f32,
        inverted: mask.inverted,
        expansion: mask.expansion as f32,
        opacity: mask.opacity as f32,
        keyframe_times: mask.keyframes.iter().map(|keyframe| keyframe.time).collect(),
        source_clip_id: mask
            .source_clip_id
            .as_deref()
            .map(|source| source.trim().to_string())
            .filter(|source| !source.is_empty()),
        matte_source: mask
            .matte_source
            .as_deref()
            .and_then(MaskMatteSource::from_web_str)
            .unwrap_or(MaskMatteSource::Bounds),
        combine: mask
            .combine
            .as_deref()
            .and_then(MaskCombineMode::from_web_str)
            .unwrap_or(MaskCombineMode::Intersect),
        applies_to: mask
            .applies_to
            .as_deref()
            .and_then(MaskTarget::from_web_str)
            .unwrap_or(MaskTarget::Visibility),
        source_space: mask
            .space
            .as_deref()
            .map(|space| space == "source")
            .unwrap_or(false),
    };
    sanitize_mask_entry(&mut entry);
    Some(entry)
}

/// Mask snapshot for a model clip against its project (T2599,
/// typed carrier T2604) — the app host's seeding convenience: maps
/// the typed [`model::Project::masks`] entries for `clip_id`
/// ([`model::Project::masks_for_clip`], exact `clipId` match, in
/// stored order) through [`mask_entry_from_typed`] (unknown `type`
/// entries are dropped, never guessed at) and sanitizes. The
/// legacy [`mask_props_from_project_masks`] reader over a raw
/// `Value` stays for tests/callers holding untyped JSON.
///
/// Semantic change (T2604) vs the former `project.extra["masks"]`
/// reader: that path returned `None` when the project carried no
/// stored array (or a non-array), so the caller kept whatever the
/// view carried (the unresolved placeholder from
/// `from_model_clip*`). The typed carrier is an always-present
/// `Vec` — empty on pre-mask projects — so this fn now ALWAYS
/// returns `Some` with
/// [`resolved`](MaskProps::resolved) `true`: an empty carrier (or
/// a clip with no masks) is a resolved-empty snapshot, which the
/// section shows as [`MASK_NO_MASKS_LABEL`] instead of the
/// unavailable note. The `Option` return is kept for the
/// app-seed-site shape (an `if let Some` assignment still works;
/// it just always fires when a project is at hand). Pure: reads
/// `project` only.
pub fn mask_props_from_model_project(
    project: &model::Project,
    clip_id: &str,
) -> Option<MaskProps> {
    let masks: Vec<MaskEntryProps> = project
        .masks_for_clip(clip_id)
        .into_iter()
        .filter_map(mask_entry_from_typed)
        .collect();
    let mut props = MaskProps {
        masks,
        resolved: true,
    };
    sanitize_mask_props(&mut props);
    Some(props)
}

/// Unresolved mask snapshot from a model clip (T2599): always
/// `Some` with the empty placeholder
/// ([`MaskProps::unresolved`]), because there is nothing
/// mask-shaped to read off a `model::Clip` — masks are
/// project-level data and `from_model_clip*` has no project (the
/// [`loudness_props_from_model_clip`] symmetry: the clip is
/// accepted for the seeding-site shape and future model fields).
/// The app host resolves it via [`mask_props_from_model_project`].
/// Pure: reads nothing.
pub fn mask_props_from_model_clip(_clip: &model::Clip) -> Option<MaskProps> {
    Some(MaskProps::unresolved())
}

/// Whether a mask snapshot's readout differs from the masks
/// stored for the clip (T2599) — the future apply-time diff seam
/// (the multicam snapshot's [`multicam_props_differ_from_source`]
/// is the precedent): `true` when the sanitized snapshot entries
/// differ from the sanitized entries seeded by
/// [`mask_props_from_project_masks`] for `clip_id`. A missing or
/// non-array stored value reads as no stored masks (web
/// `(project.masks ?? [])`, `MaskSection.tsx:98`), so a resolved
/// non-empty snapshot against absent storage differs, and a
/// resolved empty one does not. Always `false` for unresolved
/// snapshots: there is no seeded model data to persist, so an
/// unseeded placeholder never writes (the multicam/crop unresolved
/// rule). The section is read-only today, so no UI path makes
/// this return `true` — it is the tested contract an editable
/// slice (preview matte first) would diff against before writing;
/// the typed-carrier spelling is
/// [`mask_props_differ_from_typed_masks`]. Pure: reads both inputs
/// only.
pub fn mask_props_differ_from_project_masks(
    props: &MaskProps,
    masks_value: Option<&serde_json::Value>,
    clip_id: &str,
) -> bool {
    if !props.resolved {
        return false;
    }
    let mut view_copy = props.clone();
    sanitize_mask_props(&mut view_copy);
    let stored = mask_props_from_project_masks(masks_value, clip_id)
        .map(|seeded| seeded.masks)
        .unwrap_or_default();
    view_copy.masks != stored
}

/// Whether a mask snapshot's readout differs from the typed masks
/// stored for the clip (T2604) — the typed counterpart of
/// [`mask_props_differ_from_project_masks`], mirroring its
/// semantics over the typed carrier: `true` when the sanitized
/// snapshot entries differ from the sanitized entries mapped by
/// [`mask_entry_from_typed`] from `typed_masks`. `typed_masks` is
/// the stored set *for this clip* already (the caller passes
/// `project.masks_for_clip(clip_id)`, collected) — there is no
/// `clip_id` parameter and no filtering inside; an empty slice
/// reads as no stored masks (web `(project.masks ?? [])`), so a
/// resolved non-empty snapshot against an empty slice differs and
/// a resolved empty one does not. Always `false` for unresolved
/// snapshots (the multicam/crop unresolved rule). Pure: reads both
/// inputs only.
pub fn mask_props_differ_from_typed_masks(
    props: &MaskProps,
    typed_masks: &[model::ProjectMask],
) -> bool {
    if !props.resolved {
        return false;
    }
    let mut view_copy = props.clone();
    sanitize_mask_props(&mut view_copy);
    let mut stored = MaskProps {
        masks: typed_masks
            .iter()
            .filter_map(mask_entry_from_typed)
            .collect(),
        resolved: true,
    };
    sanitize_mask_props(&mut stored);
    view_copy.masks != stored.masks
}

/// One-line readout summary of a mask entry (T2599): point count
/// and closure, feather / expansion in px, opacity percent, the
/// inverted marker, and the path-keyframe count — the numbers the
/// Masking section shows per mask (web `MaskSection.tsx:87-90`
/// sliders rendered as text, since the native section edits
/// nothing). Pure: reads `entry` only (callers sanitize first;
/// the section does).
pub fn mask_entry_summary(entry: &MaskEntryProps) -> String {
    let point_word = if entry.points.len() == 1 {
        "point"
    } else {
        "points"
    };
    let mut summary = format!(
        "{} {} · feather {:.0}px · expansion {:.0}px · opacity {:.0}%",
        entry.points.len(),
        point_word,
        entry.feathering,
        entry.expansion,
        entry.opacity * 100.0,
    );
    if entry.closed {
        summary.push_str(" · closed");
    }
    if entry.inverted {
        summary.push_str(" · inverted");
    }
    if !entry.keyframe_times.is_empty() {
        summary.push_str(&format!(" · {} keyframes", entry.keyframe_times.len()));
    }
    summary
}

/// Render the Masking section (T2599, migration 3.5.7): a
/// "Masking" collapsing section over a [`MaskProps`] snapshot,
/// sanitized first. READ-ONLY readout (see
/// [`ClipPropsView::masks`]): one block per mask — kind label, the
/// [`mask_entry_summary`] line, the combine mode (from the second
/// mask on, where it takes effect — web `MaskSection.tsx:84`),
/// what the mask controls, the track-matte source/channel for
/// track mattes, the source-space marker, and the path-keyframe
/// times (web `MaskPenControls.tsx:152-155` summary shape) — plus
/// [`MASK_APPLY_NOTE`] and [`MASK_TRACKING_NOTE`]. An unresolved
/// snapshot shows an honest unavailable note with no readout; a
/// resolved empty snapshot shows [`MASK_NO_MASKS_LABEL`]. No
/// editors are offered: there is no native matte to preview
/// through and no write-back path, so slider/pen/object controls
/// here would be fake editing. [`render_inspector`]
/// calls this for visual kinds carrying a snapshot, after Crop;
/// also callable standalone.
pub fn render_mask_section(ui: &mut egui::Ui, masks: &mut MaskProps) {
    sanitize_mask_props(masks);
    let _ = egui::CollapsingHeader::new("Masking")
        .default_open(true)
        .show(ui, |ui| {
            show_mask_controls(ui, masks);
        });
}

/// Mask controls without the section heading (factored out of
/// [`render_mask_section`] like the multicam/crop controls):
/// the read-only per-mask readout. Sanitizes first (idempotent).
fn show_mask_controls(ui: &mut egui::Ui, masks: &mut MaskProps) {
    sanitize_mask_props(masks);
    if !masks.resolved {
        ui.label(
            egui::RichText::new(
                "Masks unavailable — masks are stored at project level and were not seeded for this clip",
            )
            .small()
            .weak(),
        );
        ui.label(egui::RichText::new(MASK_APPLY_NOTE).small().weak());
        ui.label(egui::RichText::new(MASK_TRACKING_NOTE).small().weak());
        return;
    }
    if masks.masks.is_empty() {
        ui.label(MASK_NO_MASKS_LABEL);
    } else {
        // Clone the summaries first: the readout is built from
        // immutable entry data while `masks` is borrowed mutably
        // for the sanitize above — no widget mutates entries, so
        // iterate by index over a cloned snapshot of the strings.
        let summaries: Vec<String> = masks.masks.iter().map(mask_entry_summary).collect();
        for (index, entry) in masks.masks.iter().enumerate() {
            ui.label(format!(
                "Mask {}: {}",
                index + 1,
                entry.kind.label(),
            ));
            ui.label(
                egui::RichText::new(summaries[index].clone())
                    .small()
                    .weak(),
            );
            if entry.kind == MaskKind::TrackMatte {
                match &entry.source_clip_id {
                    Some(source) => {
                        ui.label(
                            egui::RichText::new(format!(
                                "Matte source: {source} ({})",
                                entry.matte_source.label(),
                            ))
                            .small()
                            .weak(),
                        );
                    }
                    None => {
                        ui.label(egui::RichText::new("Matte source: unassigned").small().weak());
                    }
                }
            }
            // Combine mode only takes effect from the second mask
            // on (web `MaskSection.tsx:84`); the first mask's
            // stored mode is inert, so the readout omits it there.
            if index > 0 {
                ui.label(
                    egui::RichText::new(format!(
                        "Combine: {}",
                        entry.combine.label()
                    ))
                    .small()
                    .weak(),
                );
            }
            ui.label(
                egui::RichText::new(format!("Controls: {}", entry.applies_to.label()))
                    .small()
                    .weak(),
            );
            if entry.source_space {
                ui.label(
                    egui::RichText::new("Source space (unstabilized picture)")
                        .small()
                        .weak(),
                );
            }
            if !entry.keyframe_times.is_empty() {
                let times = entry
                    .keyframe_times
                    .iter()
                    .map(|time| format!("{time:.2}s"))
                    .collect::<Vec<String>>()
                    .join(", ");
                ui.label(
                    egui::RichText::new(format!(
                        "Path keyframes: {} at {times}",
                        entry.keyframe_times.len()
                    ))
                    .small()
                    .weak(),
                );
            }
        }
    }
    ui.label(egui::RichText::new(MASK_APPLY_NOTE).small().weak());
    ui.label(egui::RichText::new(MASK_TRACKING_NOTE).small().weak());
}

/// Editable green-screen (chroma-key) snapshot for the Green
/// Screen section (T2615, migration 3.5.6): one clip's key switch,
/// key colour, and matte thresholds — the unit-field spelling of
/// both model carriers (`model::ChromaKeySettings` on
/// `Clip::chroma_key` and the `"chromaKey"` effect's `params`:
/// `keyColor{r,g,b}`, `tolerance`, `edgeSoftness`,
/// `spillSuppression`; all `0..=1`, colour channels as fractions
/// — web `GreenScreenSection.tsx` stores `0..1` floats and renders
/// the sliders `0..=1` formatted as percents). Stored on
/// [`ClipPropsView::greenscreen`]; see that field for the
/// seeding precedence and the app-boundary apply seam — this
/// struct writes nothing to the model itself.
#[derive(Clone, Debug, PartialEq)]
pub struct GreenScreenProps {
    /// Whether the key is on (web effect toggle:
    /// `effect.enabled !== false`; the typed settings' `enabled`).
    pub enabled: bool,
    /// Key-colour red channel, `0..=1` (model `keyColor.r` /
    /// effect `params.keyColor.r`).
    pub key_r: f32,
    /// Key-colour green channel, `0..=1` (model `keyColor.g`).
    pub key_g: f32,
    /// Key-colour blue channel, `0..=1` (model `keyColor.b`).
    pub key_b: f32,
    /// Key tolerance (`similarity`), `0..=1` (model `tolerance` /
    /// effect `params.tolerance`; web default
    /// [`DEFAULT_GREENSCREEN_TOLERANCE`]).
    pub tolerance: f32,
    /// Edge softness (feather/blend width), `0..=1` (model
    /// `edge_softness` / effect `params.edgeSoftness`; web
    /// default [`DEFAULT_GREENSCREEN_EDGE_SOFTNESS`]).
    pub edge_softness: f32,
    /// Spill suppression, `0..=1` (model `spill_suppression` /
    /// effect `params.spillSuppression`; web default
    /// [`DEFAULT_GREENSCREEN_SPILL_SUPPRESSION`]).
    pub spill_suppression: f32,
    /// Whether the snapshot was seeded from the clip's stored
    /// key data (`true` — including the resolved disabled-default
    /// seed for a clip carrying neither spelling, see
    /// [`greenscreen_props_from_model_clip`]) or is an unseeded
    /// placeholder (`false`, the [`Default`]). The section shows
    /// an honest unavailable note and no editors while `false`,
    /// and [`greenscreen_props_differ_from_model`] never reports
    /// a diff for one (the crop unresolved rule, T2549). Unlike
    /// multicam/masking there is no second data level to resolve
    /// from, so `from_model_clip*` always seeds `true`.
    pub resolved: bool,
    /// One-shot "Sample background" request (T2726, T2691 §4): set
    /// by the Green Screen section's Sample button (beside the key
    /// colour picker); the app host clears it after consuming it
    /// — reading the corners of the retained preview frame,
    /// refusing with a status when they disagree (see
    /// [`corners_disagree`]), and otherwise writing the median
    /// corner colour ([`median_corner_color`]) into
    /// `key_r`/`key_g`/`key_b` through the existing
    /// differ-gated chroma write-back (STOP-reported app hunk —
    /// the frame lives in the app's preview pane, not here).
    /// Preserved by [`sanitize_greenscreen_props`] like
    /// `PlanarProps::track_requested` (a pending request must
    /// survive sanitizes until the app handles it); never seeded
    /// from the model (both seed paths start `false`); and
    /// deliberately absent from every differ —
    /// [`greenscreen_props_differ_from_model`] compares only via
    /// [`to_model_chroma_key_option`](Self::to_model_chroma_key_option),
    /// which ignores it, and neither `changed_fields` list reports
    /// the snapshot at all — so a latched flag alone never
    /// materializes a chroma write.
    pub sample_bg_requested: bool,
}

impl Default for GreenScreenProps {
    /// The unresolved placeholder: disabled, the green default
    /// key colour and web-default thresholds, not seeded.
    fn default() -> Self {
        Self {
            enabled: false,
            key_r: DEFAULT_GREENSCREEN_KEY_COLOR[0],
            key_g: DEFAULT_GREENSCREEN_KEY_COLOR[1],
            key_b: DEFAULT_GREENSCREEN_KEY_COLOR[2],
            tolerance: DEFAULT_GREENSCREEN_TOLERANCE,
            edge_softness: DEFAULT_GREENSCREEN_EDGE_SOFTNESS,
            spill_suppression: DEFAULT_GREENSCREEN_SPILL_SUPPRESSION,
            resolved: false,
            sample_bg_requested: false,
        }
    }
}

impl GreenScreenProps {
    /// Sanitize in place (see [`sanitize_greenscreen_props`]).
    pub fn sanitize(&mut self) {
        sanitize_greenscreen_props(self);
    }

    /// The typed model spelling of this snapshot:
    /// `Some(model::ChromaKeySettings)` (sanitized on a copy,
    /// `extra` empty) while enabled, or `None` while disabled —
    /// so callers can store an absent `Clip::chroma_key` instead
    /// of a disabled record (the export extract stage rejects
    /// *any* present `chroma_key`, enabled or not, so `None` is
    /// the only disabled spelling that stays exportable). Pure
    /// conversion (reads the sanitized copy only); callers must
    /// gate the write on [`greenscreen_props_differ_from_model`]
    /// so an unresolved placeholder never lands and an
    /// `extra`-carrying stored record is not churned by an
    /// unrelated apply. Note this is a *translation* when the
    /// snapshot was seeded from a `"chromaKey"` effect: the
    /// effect-params spelling is the web section's editing
    /// surface, the typed field the model's — syncing both at
    /// apply time is the app hunk's call (see
    /// [`ClipPropsView::greenscreen`]).
    pub fn to_model_chroma_key_option(&self) -> Option<model::ChromaKeySettings> {
        if !self.enabled {
            return None;
        }
        let mut clean = self.clone();
        clean.sanitize();
        Some(model::ChromaKeySettings {
            enabled: true,
            key_color: model::Rgb {
                r: f64::from(clean.key_r),
                g: f64::from(clean.key_g),
                b: f64::from(clean.key_b),
                extra: std::collections::BTreeMap::new(),
            },
            tolerance: f64::from(clean.tolerance),
            edge_softness: f64::from(clean.edge_softness),
            spill_suppression: f64::from(clean.spill_suppression),
            extra: std::collections::BTreeMap::new(),
        })
    }
}

/// Clamp one green-screen unit field into `0..=1` (T2615; the
/// shared range of the key-colour channels and the
/// tolerance / edge-softness / spill-suppression sliders — web
/// `GreenScreenSection.tsx` sliders are `min=0, max=1`): finite
/// input saturates at the bounds (`-0.0` normalises to `0.0`);
/// non-finite input falls back to `fallback` (callers pass the
/// field's web default — see [`sanitize_greenscreen_props`]).
/// `fallback` itself is trusted to be in range (every call site
/// passes a `DEFAULT_GREENSCREEN_*` const). Pure.
pub fn clamp_greenscreen_threshold(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(MIN_GREENSCREEN_THRESHOLD, MAX_GREENSCREEN_THRESHOLD);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    } else {
        fallback
    }
}

/// Sanitize a [`GreenScreenProps`] snapshot in place (T2615):
/// every unit field (key-colour channels, tolerance, edge
/// softness, spill suppression) goes through
/// [`clamp_greenscreen_threshold`] with its web-default fallback
/// (green channel defaults for the colour, tolerance `0.3`, edge
/// softness `0.1`, spill `0`), so out-of-range stored values
/// saturate and non-finite ones read as the defaults the web
/// engine itself falls back to. `enabled`,
/// [`resolved`](GreenScreenProps::resolved), and
/// [`sample_bg_requested`](GreenScreenProps::sample_bg_requested)
/// are left untouched (the request flag is preserved like
/// `PlanarProps::track_requested`: the app host clears it after
/// consuming a Sample click, and sanitizes must not drop a
/// pending one), and a snapshot stays `Some` at the view level (unlike the
/// multicam blank-id drop: disabled is a meaningful resolved
/// state, exactly like the crop identity). Pure.
pub fn sanitize_greenscreen_props(props: &mut GreenScreenProps) {
    props.key_r =
        clamp_greenscreen_threshold(props.key_r, DEFAULT_GREENSCREEN_KEY_COLOR[0]);
    props.key_g =
        clamp_greenscreen_threshold(props.key_g, DEFAULT_GREENSCREEN_KEY_COLOR[1]);
    props.key_b =
        clamp_greenscreen_threshold(props.key_b, DEFAULT_GREENSCREEN_KEY_COLOR[2]);
    props.tolerance = clamp_greenscreen_threshold(props.tolerance, DEFAULT_GREENSCREEN_TOLERANCE);
    props.edge_softness =
        clamp_greenscreen_threshold(props.edge_softness, DEFAULT_GREENSCREEN_EDGE_SOFTNESS);
    props.spill_suppression =
        clamp_greenscreen_threshold(props.spill_suppression, DEFAULT_GREENSCREEN_SPILL_SUPPRESSION);
}

/// Read one `f64` unit field from a stored model value (T2615):
/// finite input clamps into `0..=1` in `f64` first (so a huge
/// finite stored value saturates at the bound instead of
/// overflowing the `f32` cast to infinity) and then casts;
/// non-finite input falls back to `fallback`. `-0.0` normalises
/// to `0.0`. Pure helper for the seeding reads below.
fn greenscreen_unit_from_model_f64(value: f64, fallback: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(
            f64::from(MIN_GREENSCREEN_THRESHOLD),
            f64::from(MAX_GREENSCREEN_THRESHOLD),
        );
        let unit = clamped as f32;
        if unit == 0.0 {
            0.0
        } else {
            unit
        }
    } else {
        fallback
    }
}

/// Read one numeric effect param as `f64` (T2615): the
/// `clip_pan_from_model` read shape — a JSON number yields its
/// `f64`, anything else (absent, wrong-typed) yields `None` so
/// the caller applies its web-default fallback. Pure.
fn greenscreen_effect_number(effect: &model::Effect, key: &str) -> Option<f64> {
    match effect.params.get(key) {
        Some(serde_json::Value::Number(number)) => number.as_f64(),
        _ => None,
    }
}

/// Resolved green-screen snapshot from a model clip (T2615) —
/// the seeding entry point for `from_model_clip*` and the app
/// host's `reconcile_inspector` re-seed (STOP-reported hunk):
/// always `Some`, [`resolved`](GreenScreenProps::resolved)
/// `true`, because the key data is clip-local and fully readable
/// here. Precedence mirrors web display (`GreenScreenSection`
/// finds the effect on the clip; only a *new* effect seeds from
/// the typed settings):
///
/// 1. The first `"chromaKey"` entry in `clip.effects` (exact
///    spelling, any enabled state — `audio_effects` are never
///    searched, the key is visual): `enabled` verbatim, colour
///    from `params.keyColor.{r,g,b}` (`Value` object of `0..1`
///    floats; missing/wrong-typed/non-finite channels fall back
///    per-channel to [`DEFAULT_GREENSCREEN_KEY_COLOR`]), and
///    `tolerance` / `edgeSoftness` / `spillSuppression` from the
///    same-named numeric params with the web slider defaults
///    (`0.3` / `0.1` / `0`) for absent/wrong-typed values — the
///    web engine's `readEffectNumber` fallbacks.
/// 2. Else the typed `clip.chroma_key` settings, clamped the
///    same way.
/// 3. Else the resolved disabled defaults (so the section can
///    enable a key where none existed; its
///    [`to_model_chroma_key_option`](GreenScreenProps::to_model_chroma_key_option)
///    still converts back to `None`, and
///    [`greenscreen_props_differ_from_model`] reports no diff
///    against the absent key).
///
/// An `"ultra-key"` effect is deliberately *not* a seed source
/// (a different pro effect with different params — see the
/// module docs). The
/// [`sample_bg_requested`](GreenScreenProps::sample_bg_requested)
/// flag is never seeded (`false` on every path, including the
/// `..Default` disabled-defaults path): it is a one-shot UI
/// request, not model state. Pure: reads `clip` only.
pub fn greenscreen_props_from_model_clip(clip: &model::Clip) -> Option<GreenScreenProps> {
    if let Some(effect) = clip.effects.iter().find(|e| e.effect_type == "chromaKey") {
        let key_color = effect.params.get("keyColor");
        let channel = |name: &str, fallback: f32| -> f32 {
            match key_color.and_then(|color| color.get(name)).and_then(|v| v.as_f64()) {
                Some(value) => greenscreen_unit_from_model_f64(value, fallback),
                None => fallback,
            }
        };
        let threshold = |key: &str, fallback: f32| -> f32 {
            match greenscreen_effect_number(effect, key) {
                Some(value) => greenscreen_unit_from_model_f64(value, fallback),
                None => fallback,
            }
        };
        let mut props = GreenScreenProps {
            enabled: effect.enabled,
            key_r: channel("r", DEFAULT_GREENSCREEN_KEY_COLOR[0]),
            key_g: channel("g", DEFAULT_GREENSCREEN_KEY_COLOR[1]),
            key_b: channel("b", DEFAULT_GREENSCREEN_KEY_COLOR[2]),
            tolerance: threshold("tolerance", DEFAULT_GREENSCREEN_TOLERANCE),
            edge_softness: threshold("edgeSoftness", DEFAULT_GREENSCREEN_EDGE_SOFTNESS),
            spill_suppression: threshold("spillSuppression", DEFAULT_GREENSCREEN_SPILL_SUPPRESSION),
            resolved: true,
            sample_bg_requested: false,
        };
        props.sanitize();
        return Some(props);
    }
    if let Some(settings) = &clip.chroma_key {
        let mut props = GreenScreenProps {
            enabled: settings.enabled,
            key_r: greenscreen_unit_from_model_f64(
                settings.key_color.r,
                DEFAULT_GREENSCREEN_KEY_COLOR[0],
            ),
            key_g: greenscreen_unit_from_model_f64(
                settings.key_color.g,
                DEFAULT_GREENSCREEN_KEY_COLOR[1],
            ),
            key_b: greenscreen_unit_from_model_f64(
                settings.key_color.b,
                DEFAULT_GREENSCREEN_KEY_COLOR[2],
            ),
            tolerance: greenscreen_unit_from_model_f64(
                settings.tolerance,
                DEFAULT_GREENSCREEN_TOLERANCE,
            ),
            edge_softness: greenscreen_unit_from_model_f64(
                settings.edge_softness,
                DEFAULT_GREENSCREEN_EDGE_SOFTNESS,
            ),
            spill_suppression: greenscreen_unit_from_model_f64(
                settings.spill_suppression,
                DEFAULT_GREENSCREEN_SPILL_SUPPRESSION,
            ),
            resolved: true,
            sample_bg_requested: false,
        };
        props.sanitize();
        return Some(props);
    }
    Some(GreenScreenProps {
        resolved: true,
        ..GreenScreenProps::default()
    })
}

/// Whether a green-screen snapshot's canonical model spelling
/// differs from the model clip's (T2615) — the app host's
/// apply-time diff (the crop snapshot's
/// [`crop_props_differ_from_model`] precedent; here the
/// comparison target is the clip itself, since the key is
/// clip-local): both sides canonicalize through
/// [`GreenScreenProps::to_model_chroma_key_option`] — the
/// snapshot's own, and the seeded snapshot's (so whichever
/// spelling seeded it — `"chromaKey"` effect params or typed
/// `chroma_key` settings — an untouched snapshot never differs,
/// unknown `extra` keys never churn, and a representation-only
/// difference such as a stored `f64` that sanitizes to the
/// seeded `f32` never materializes a write). Canonical-disabled
/// semantics: a disabled snapshot converts to `None`, so turning
/// the key off differs exactly when the model still carries an
/// enabled key (applying it clears `clip.chroma_key`), and
/// colour/threshold tweaks made *while disabled* never differ
/// on their own — the section offers no editors while disabled
/// (web parity), so there is nothing to lose. Always `false`
/// for unresolved snapshots: there is no seeded model data to
/// persist, so an unseeded placeholder never writes (the crop
/// unresolved rule). Exact `==` on the converted settings,
/// matching the file's no-epsilon convention. The
/// [`sample_bg_requested`](GreenScreenProps::sample_bg_requested)
/// flag is *not* compared (it has no model spelling and
/// `to_model_chroma_key_option` ignores it): a latched Sample
/// request alone never differs — only the colour the app writes
/// after consuming it does. Pure: reads both inputs only.
pub fn greenscreen_props_differ_from_model(props: &GreenScreenProps, clip: &model::Clip) -> bool {
    if !props.resolved {
        return false;
    }
    let seeded =
        greenscreen_props_from_model_clip(clip).expect("greenscreen seed is always Some");
    props.to_model_chroma_key_option() != seeded.to_model_chroma_key_option()
}

/// Per-channel median of sampled corner colours (`[r, g, b]`
/// bytes, T2726): for each channel the values are sorted and the
/// middle value taken — for an even count (the usual four frame
/// corners) the mean of the two middle values, truncated to
/// `u8` — so one aberrant corner (a watermark, a subject touching
/// an edge) cannot swing the result the way a mean or a single
/// corner pick would. Pure helper for the app host's Sample
/// consume (STOP-reported app hunk): the app reads the four
/// corners off its retained preview frame and passes them here;
/// this fn touches no frame and no model. An empty slice yields
/// `[0, 0, 0]` (documented sentinel — callers must gate on a
/// non-empty sample before trusting the result; [`corners_disagree`]
/// on the same empty input is `false`, i.e. no evidence either
/// way, so neither helper invents a colour or a refusal).
pub fn median_corner_color(corners: &[[u8; 3]]) -> [u8; 3] {
    if corners.is_empty() {
        return [0, 0, 0];
    }
    let mut median = [0u8; 3];
    for (channel, out) in median.iter_mut().enumerate() {
        let mut values: Vec<u8> = corners.iter().map(|corner| corner[channel]).collect();
        values.sort_unstable();
        let mid = values.len() / 2;
        *out = if values.len() % 2 == 1 {
            values[mid]
        } else {
            ((u16::from(values[mid - 1]) + u16::from(values[mid])) / 2) as u8
        };
    }
    median
}

/// Whether sampled corner colours disagree enough that no single
/// key colour fits the backdrop (T2726): any channel spreads by
/// more than [`GREENSCREEN_CORNER_DISAGREE_THRESHOLD`] (`u8`
/// steps) between its darkest and brightest corner. The app host
/// refuses a Sample request with a status on `true` rather than
/// keying on a guessed median (the corners are probably not
/// backdrop at all — subject, gradient, or a lagging preview
/// frame). Empty and single-corner inputs never disagree (no
/// spread to measure). Pure.
pub fn corners_disagree(corners: &[[u8; 3]]) -> bool {
    if corners.len() < 2 {
        return false;
    }
    (0..3).any(|channel| {
        let min = corners.iter().map(|corner| corner[channel]).min();
        let max = corners.iter().map(|corner| corner[channel]).max();
        match (min, max) {
            (Some(low), Some(high)) => {
                high.saturating_sub(low) > GREENSCREEN_CORNER_DISAGREE_THRESHOLD
            }
            _ => false,
        }
    })
}

/// Render the Green Screen section (T2615, migration 3.5.6): a
/// "Green Screen" collapsing section over a [`GreenScreenProps`]
/// snapshot, sanitized first. An enable toggle labelled like
/// web's (`"Enable chroma key"`); while enabled, a key-colour
/// picker row (the ordinary egui colour button over the `0..=1`
/// channels — web's preview eyedropper has no native counterpart
/// and is not offered) with a "Sample background" button beside
/// it (T2726) that only latches
/// [`sample_bg_requested`](GreenScreenProps::sample_bg_requested)
/// for the app host to consume against the preview frame, and
/// one percent slider per threshold
/// (web `PropertySlider` shape: `0..=1`, shown as `%`), sanitized
/// after each row; while disabled, the editors are hidden (web
/// parity). Closes with [`GREENSCREEN_APPLY_NOTE`].
///
/// Honest scope: this fn only edits view state — neither
/// preview nor export applies the key natively (see the module
/// docs), and persistence is the app host's apply (see
/// [`ClipPropsView::greenscreen`]). An unresolved snapshot
/// (placeholder — only manually built views; `from_model_clip*`
/// always seeds resolved) shows an unavailable note with no
/// editors. [`render_inspector`] calls this for visual kinds
/// carrying a snapshot, after Masking; also callable standalone.
pub fn render_greenscreen_section(ui: &mut egui::Ui, props: &mut GreenScreenProps) {
    sanitize_greenscreen_props(props);
    let _ = egui::CollapsingHeader::new("Green Screen")
        .default_open(true)
        .show(ui, |ui| {
            show_greenscreen_controls(ui, props);
        });
}

/// Green-screen controls without the section heading (factored
/// out of [`render_greenscreen_section`] like the
/// multicam/crop/mask controls): the enable toggle, and — while
/// enabled — the key-colour picker and threshold sliders.
/// Sanitizes first (idempotent) and after each editor row.
fn show_greenscreen_controls(ui: &mut egui::Ui, props: &mut GreenScreenProps) {
    sanitize_greenscreen_props(props);
    if !props.resolved {
        ui.label(
            egui::RichText::new(
                "Green screen unavailable — no chroma-key settings were seeded for this clip",
            )
            .small()
            .weak(),
        );
        ui.label(egui::RichText::new(GREENSCREEN_APPLY_NOTE).small().weak());
        return;
    }
    ui.checkbox(&mut props.enabled, "Enable chroma key")
        .on_hover_text("Key out the screen colour so the clip composites over what is below it");
    if props.enabled {
        // Key-colour picker (web `ColorPicker` shape): the egui
        // colour button over the `0..=1` channels, alpha pinned
        // opaque — the same widget+conversion the Text section's
        // background colour uses. No per-pixel preview eyedropper
        // exists natively; the Sample button below latches a
        // corner-median request for the app host instead.
        ui.horizontal(|ui| {
            ui.label("Key color");
            let mut color =
                crate::text_clip::color32_from_rgba([props.key_r, props.key_g, props.key_b, 1.0]);
            let color_response = egui::widgets::color_picker::color_edit_button_srgba(
                ui,
                &mut color,
                egui::widgets::color_picker::Alpha::OnlyBlend,
            );
            // Write back only on an actual pick: the button's
            // `u8` round-trip would otherwise quantize the
            // `0..=1` channels (e.g. `0.25` -> `64/255`) on
            // every render, drifting untouched snapshots.
            if color_response.changed() {
                props.key_r = f32::from(color.r()) / 255.0;
                props.key_g = f32::from(color.g()) / 255.0;
                props.key_b = f32::from(color.b()) / 255.0;
            }
            // Sample background (T2726): one-shot request only —
            // the corners are read from the app's retained preview
            // frame at the app boundary (STOP-reported hunk), not
            // here; sanitize preserves the latched flag until the
            // app host clears it after consuming.
            if ui
                .button("Sample background")
                .on_hover_text("Use the preview frame's corner colours as the key colour")
                .clicked()
            {
                props.sample_bg_requested = true;
            }
        });
        sanitize_greenscreen_props(props);
        // One percent slider per threshold (web `PropertySlider`
        // `0..=1` formatted as `%`): sanitize after each row so
        // the stored snapshot is always in range for the next.
        let threshold_row = |ui: &mut egui::Ui, value: &mut f32, text: &str| {
            ui.add(
                Slider::new(value, MIN_GREENSCREEN_THRESHOLD..=MAX_GREENSCREEN_THRESHOLD)
                    .text(text)
                    .clamping(egui::SliderClamping::Always)
                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
            );
        };
        threshold_row(ui, &mut props.tolerance, "Tolerance");
        sanitize_greenscreen_props(props);
        threshold_row(ui, &mut props.edge_softness, "Edge softness");
        sanitize_greenscreen_props(props);
        threshold_row(ui, &mut props.spill_suppression, "Spill suppression");
        sanitize_greenscreen_props(props);
    }
    ui.label(egui::RichText::new(GREENSCREEN_APPLY_NOTE).small().weak());
}

/// Clip blend mode (T2624): the web `BlendMode` union
/// (`packages/core/src/video/types.ts` `BLEND_MODES` — every mode
/// the Blending section's select offers; storage spelling is the
/// model `blendMode` string). The list order here is the
/// `BLEND_MODES` declaration order; web displays them grouped
/// (Premiere groups in `blend-reference.ts` `BLEND_MODE_GROUPS`),
/// which the flat egui combo box does not reproduce.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlendModeKind {
    /// `"normal"`: ordinary source-over compositing (the absent
    /// model spelling).
    Normal,
    /// `"multiply"`.
    Multiply,
    /// `"screen"`.
    Screen,
    /// `"overlay"`.
    Overlay,
    /// `"darken"`.
    Darken,
    /// `"lighten"`.
    Lighten,
    /// `"color-dodge"`.
    ColorDodge,
    /// `"color-burn"`.
    ColorBurn,
    /// `"hard-light"`.
    HardLight,
    /// `"soft-light"`.
    SoftLight,
    /// `"difference"`.
    Difference,
    /// `"exclusion"`.
    Exclusion,
    /// `"hue"`.
    Hue,
    /// `"saturation"`.
    Saturation,
    /// `"color"`.
    Color,
    /// `"luminosity"`.
    Luminosity,
    /// `"add"`.
    Add,
    /// `"linear-dodge"`.
    LinearDodge,
    /// `"linear-burn"`.
    LinearBurn,
    /// `"darker-color"`.
    DarkerColor,
    /// `"lighter-color"`.
    LighterColor,
    /// `"linear-light"`.
    LinearLight,
    /// `"vivid-light"`.
    VividLight,
    /// `"pin-light"`.
    PinLight,
    /// `"hard-mix"`.
    HardMix,
    /// `"subtract"`.
    Subtract,
    /// `"divide"`.
    Divide,
    /// `"dissolve"`.
    Dissolve,
}

impl BlendModeKind {
    /// Every mode, in web `BLEND_MODES` declaration order
    /// (`types.ts`).
    pub const ALL: &'static [BlendModeKind; 28] = &[
        Self::Normal,
        Self::Multiply,
        Self::Screen,
        Self::Overlay,
        Self::Darken,
        Self::Lighten,
        Self::ColorDodge,
        Self::ColorBurn,
        Self::HardLight,
        Self::SoftLight,
        Self::Difference,
        Self::Exclusion,
        Self::Hue,
        Self::Saturation,
        Self::Color,
        Self::Luminosity,
        Self::Add,
        Self::LinearDodge,
        Self::LinearBurn,
        Self::DarkerColor,
        Self::LighterColor,
        Self::LinearLight,
        Self::VividLight,
        Self::PinLight,
        Self::HardMix,
        Self::Subtract,
        Self::Divide,
        Self::Dissolve,
    ];

    /// The stored web/model spelling (model `blendMode`).
    pub fn web_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Multiply => "multiply",
            Self::Screen => "screen",
            Self::Overlay => "overlay",
            Self::Darken => "darken",
            Self::Lighten => "lighten",
            Self::ColorDodge => "color-dodge",
            Self::ColorBurn => "color-burn",
            Self::HardLight => "hard-light",
            Self::SoftLight => "soft-light",
            Self::Difference => "difference",
            Self::Exclusion => "exclusion",
            Self::Hue => "hue",
            Self::Saturation => "saturation",
            Self::Color => "color",
            Self::Luminosity => "luminosity",
            Self::Add => "add",
            Self::LinearDodge => "linear-dodge",
            Self::LinearBurn => "linear-burn",
            Self::DarkerColor => "darker-color",
            Self::LighterColor => "lighter-color",
            Self::LinearLight => "linear-light",
            Self::VividLight => "vivid-light",
            Self::PinLight => "pin-light",
            Self::HardMix => "hard-mix",
            Self::Subtract => "subtract",
            Self::Divide => "divide",
            Self::Dissolve => "dissolve",
        }
    }

    /// Parse the stored web spelling; anything else is `None`
    /// (callers fall back to Normal — see
    /// [`blend_mode_kind_from_model_str`]).
    pub fn from_web_str(value: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|mode| mode.web_str() == value)
    }

    /// Display label (web `getBlendModeName`,
    /// `composite-engine.ts`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Multiply => "Multiply",
            Self::Screen => "Screen",
            Self::Overlay => "Overlay",
            Self::Darken => "Darken",
            Self::Lighten => "Lighten",
            Self::ColorDodge => "Color Dodge",
            Self::ColorBurn => "Color Burn",
            Self::HardLight => "Hard Light",
            Self::SoftLight => "Soft Light",
            Self::Difference => "Difference",
            Self::Exclusion => "Exclusion",
            Self::Hue => "Hue",
            Self::Saturation => "Saturation",
            Self::Color => "Color",
            Self::Luminosity => "Luminosity",
            Self::Add => "Add",
            Self::LinearDodge => "Linear Dodge",
            Self::LinearBurn => "Linear Burn",
            Self::DarkerColor => "Darker Color",
            Self::LighterColor => "Lighter Color",
            Self::LinearLight => "Linear Light",
            Self::VividLight => "Vivid Light",
            Self::PinLight => "Pin Light",
            Self::HardMix => "Hard Mix",
            Self::Subtract => "Subtract",
            Self::Divide => "Divide",
            Self::Dissolve => "Dissolve",
        }
    }

    /// Whether this is ordinary compositing (`"normal"` — the
    /// web Blending section hides the blend-opacity slider and
    /// the export extract stage accepts only this mode).
    pub fn is_normal(self) -> bool {
        self == Self::Normal
    }
}

/// Blending snapshot for the Blending section (T2624): the
/// clip's blend mode plus its blend opacity, as an editable
/// view clone. Stored on [`ClipPropsView::blend`]; see that
/// field for the seeding verdict and the app-boundary apply
/// seam — this struct writes nothing to the model itself.
///
/// Web mapping (`BlendingSection.tsx`): `mode` is the select
/// value (`clip.blendMode || "normal"`), `blend_opacity_percent`
/// is the Blend Opacity slider (`clip.blendOpacity ?? 100`, the
/// `0..100` model scale — distinct from the Transform section's
/// effective opacity, which this file derives as
/// `transform.opacity * blend_opacity / 100`; see
/// [`blend_opacity_factor`]).
#[derive(Clone, Debug, PartialEq)]
pub struct BlendProps {
    /// Blend mode (model `blendMode`).
    pub mode: BlendModeKind,
    /// Blend opacity in percent, `0..=100` (model
    /// `blendOpacity`); shown by the section only while the mode
    /// is not Normal (web parity), but carried/sanitized
    /// regardless so a stored value survives a round-trip
    /// through Normal.
    pub blend_opacity_percent: f32,
    /// Whether the snapshot was seeded from the clip's stored
    /// blend data (`true` — `from_model_clip*` always seeds
    /// `true`, see [`blend_props_from_model_clip`]) or is an
    /// unseeded placeholder (`false`, the [`Default`]). The
    /// section shows an honest unavailable note and no editors
    /// while `false`, and [`blend_props_differ_from_model`]
    /// never reports a diff for one (the crop unresolved rule,
    /// T2549). Unlike multicam/masking there is no second data
    /// level to resolve from.
    pub resolved: bool,
}

impl Default for BlendProps {
    /// The unresolved placeholder: Normal mode at full blend
    /// opacity, not seeded.
    fn default() -> Self {
        Self {
            mode: BlendModeKind::Normal,
            blend_opacity_percent: DEFAULT_BLEND_OPACITY_PERCENT,
            resolved: false,
        }
    }
}

impl BlendProps {
    /// Sanitize in place (see [`sanitize_blend_props`]).
    pub fn sanitize(&mut self) {
        sanitize_blend_props(self);
    }

    /// The model spelling of the mode: `Some(web_str)` for a
    /// non-normal mode, or `None` for Normal — so callers can
    /// store an absent `Clip::blend_mode` instead of `"normal"`
    /// (the two spellings read identically everywhere: seeding,
    /// the web `resolveBlendMode`, and the export extract gate
    /// all treat absent as normal). Pure conversion (reads the
    /// sanitized copy only); callers must gate the write on
    /// [`blend_props_differ_from_model`] so an unresolved
    /// placeholder never lands and a stored `"normal"` is not
    /// churned to `None` by an unrelated apply.
    pub fn to_model_blend_mode_option(&self) -> Option<String> {
        let mut clean = self.clone();
        clean.sanitize();
        if clean.mode.is_normal() {
            None
        } else {
            Some(clean.mode.web_str().to_string())
        }
    }

    /// The model spelling of the blend opacity:
    /// `Some(percent)` on the `0..100` scale, or `None` at
    /// [`DEFAULT_BLEND_OPACITY_PERCENT`] — so callers can store
    /// an absent `Clip::blend_opacity` instead of a redundant
    /// `100` (absent reads back as `100` on every consumer).
    /// Pure conversion (reads the sanitized copy only); same
    /// differ-gating rule as
    /// [`to_model_blend_mode_option`](Self::to_model_blend_mode_option).
    pub fn to_model_blend_opacity_option(&self) -> Option<f64> {
        let mut clean = self.clone();
        clean.sanitize();
        if clean.blend_opacity_percent == DEFAULT_BLEND_OPACITY_PERCENT {
            None
        } else {
            Some(f64::from(clean.blend_opacity_percent))
        }
    }
}

/// Clamp a blend opacity percent into `0..=100` (T2624; the web
/// slider range): finite input saturates at the bounds (`-0.0`
/// normalises to `0.0`); non-finite input falls back to
/// [`DEFAULT_BLEND_OPACITY_PERCENT`] (`100`).
pub fn clamp_blend_opacity_percent(value: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(MIN_BLEND_OPACITY_PERCENT, MAX_BLEND_OPACITY_PERCENT);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    } else {
        DEFAULT_BLEND_OPACITY_PERCENT
    }
}

/// Sanitize a [`BlendProps`] snapshot in place (T2624): the
/// blend opacity goes through [`clamp_blend_opacity_percent`];
/// the mode is an enum (always valid) and
/// [`resolved`](BlendProps::resolved) is left untouched.
pub fn sanitize_blend_props(props: &mut BlendProps) {
    props.blend_opacity_percent = clamp_blend_opacity_percent(props.blend_opacity_percent);
}

/// Read a clip's blend mode from its stored model spelling
/// (T2624): a recognised web spelling maps to its
/// [`BlendModeKind`]; `None`, an empty string, or any unknown
/// spelling reads as Normal — the web fallback
/// (`blend-reference.ts` `isBlendMode` guard +
/// `resolveLayerBlendMode`'s `?? "normal"`). Pure.
pub fn blend_mode_kind_from_model_str(value: Option<&str>) -> BlendModeKind {
    value
        .and_then(BlendModeKind::from_web_str)
        .unwrap_or(BlendModeKind::Normal)
}

/// Read a clip's blend opacity percent from its stored model
/// value (T2624): a finite `0..100` value clamps in `f64` first
/// (so a huge stored value saturates instead of overflowing the
/// `f32` cast), then casts; `None`/non-finite reads as
/// [`DEFAULT_BLEND_OPACITY_PERCENT`] (web `?? 100` /
/// `blend_opacity_factor` absent case). `-0.0` normalises to
/// `0.0`. Pure helper for the seeding read below.
fn blend_opacity_percent_from_model(value: Option<f64>) -> f32 {
    match value {
        Some(v) if v.is_finite() => {
            let clamped = v.clamp(
                f64::from(MIN_BLEND_OPACITY_PERCENT),
                f64::from(MAX_BLEND_OPACITY_PERCENT),
            );
            let percent = clamped as f32;
            if percent == 0.0 {
                0.0
            } else {
                percent
            }
        }
        _ => DEFAULT_BLEND_OPACITY_PERCENT,
    }
}

/// Resolved blending snapshot from a model clip (T2624) — the
/// seeding entry point for `from_model_clip*` (and the app
/// host's optional idempotent re-seed): always `Some`,
/// [`resolved`](BlendProps::resolved) `true`, because the blend
/// data is clip-local (`clip.blend_mode` / `clip.blend_opacity`)
/// and fully readable here. An absent/unknown mode seeds
/// Normal and an absent/non-finite opacity seeds `100`, so an
/// untouched snapshot converts back to the absent spellings
/// ([`BlendProps::to_model_blend_mode_option`] /
/// [`to_model_blend_opacity_option`](BlendProps::to_model_blend_opacity_option))
/// and [`blend_props_differ_from_model`] reports no diff
/// against an absent blend. Pure: reads `clip` only.
pub fn blend_props_from_model_clip(clip: &model::Clip) -> Option<BlendProps> {
    let mut props = BlendProps {
        mode: blend_mode_kind_from_model_str(clip.blend_mode.as_deref()),
        blend_opacity_percent: blend_opacity_percent_from_model(clip.blend_opacity),
        resolved: true,
    };
    props.sanitize();
    Some(props)
}

/// Whether a blending snapshot's canonical model spelling
/// differs from the model clip's (T2624) — the app host's
/// apply-time diff (the crop snapshot's
/// [`crop_props_differ_from_model`] precedent; here the
/// comparison target is the clip itself, since the blend is
/// clip-local): both sides canonicalize through
/// [`BlendProps::to_model_blend_mode_option`] /
/// [`BlendProps::to_model_blend_opacity_option`] — the
/// snapshot's own, and the seeded snapshot's (so representation-
/// only differences never materialize a write: a stored
/// `"normal"` vs an absent mode, a stored `100.0` opacity vs an
/// absent one, an unknown stored mode spelling that seeded as
/// Normal, and a stored `f64` opacity that sanitizes to the
/// seeded `f32` all compare equal). Always `false` for
/// unresolved snapshots: there is no seeded model data to
/// persist, so an unseeded placeholder never writes (the crop
/// unresolved rule). Exact `==` on the converted pair, matching
/// the file's no-epsilon convention. Pure: reads both inputs
/// only.
pub fn blend_props_differ_from_model(props: &BlendProps, clip: &model::Clip) -> bool {
    if !props.resolved {
        return false;
    }
    let seeded = blend_props_from_model_clip(clip).expect("blend seed is always Some");
    (
        props.to_model_blend_mode_option(),
        props.to_model_blend_opacity_option(),
    ) != (
        seeded.to_model_blend_mode_option(),
        seeded.to_model_blend_opacity_option(),
    )
}

/// Render the Blending section (T2624, migration 3.5.3
/// remainder): a "Blending" collapsing section over a
/// [`BlendProps`] snapshot, sanitized first. A blend-mode combo
/// box over every [`BlendModeKind::ALL`] entry (labelled like
/// web's `getBlendModeName`) and — only while the mode is not
/// Normal, web parity — a Blend opacity percent slider
/// (`0..=100`), sanitized after each editor. Closes with
/// [`BLEND_APPLY_NOTE`].
///
/// Honest scope: this fn only edits view state — neither
/// preview nor export composites a blend natively (see the
/// module docs), and persistence is the app host's apply (see
/// [`ClipPropsView::blend`]). An unresolved snapshot
/// (placeholder — only manually built views; `from_model_clip*`
/// always seeds resolved) shows an unavailable note with no
/// editors. [`render_inspector`] calls this for visual kinds
/// carrying a snapshot, after Green Screen; also callable
/// standalone.
pub fn render_blending_section(ui: &mut egui::Ui, props: &mut BlendProps) {
    sanitize_blend_props(props);
    let _ = egui::CollapsingHeader::new("Blending")
        .default_open(true)
        .show(ui, |ui| {
            show_blending_controls(ui, props);
        });
}

/// Blending controls without the section heading (factored out
/// of [`render_blending_section`] like the crop/greenscreen
/// controls): the mode combo box, the (non-normal only) blend
/// -opacity slider, and the apply note. Sanitizes first
/// (idempotent) and after each editor row.
fn show_blending_controls(ui: &mut egui::Ui, props: &mut BlendProps) {
    sanitize_blend_props(props);
    if !props.resolved {
        ui.label(
            egui::RichText::new(
                "Blending unavailable — no blend settings were seeded for this clip",
            )
            .small()
            .weak(),
        );
        ui.label(egui::RichText::new(BLEND_APPLY_NOTE).small().weak());
        return;
    }
    // Mode combo box (web `Select` shape): every web mode by its
    // `getBlendModeName` label; selection assigns the enum
    // directly (invalid states are unrepresentable).
    egui::ComboBox::from_label("Blend mode")
        .selected_text(props.mode.label())
        .show_ui(ui, |ui| {
            for mode in BlendModeKind::ALL {
                ui.selectable_value(&mut props.mode, *mode, mode.label());
            }
        });
    sanitize_blend_props(props);
    // Blend opacity (web parity): the model `blendOpacity`
    // `0..100` slider is offered only for a non-normal mode.
    if !props.mode.is_normal() {
        ui.add(
            Slider::new(
                &mut props.blend_opacity_percent,
                MIN_BLEND_OPACITY_PERCENT..=MAX_BLEND_OPACITY_PERCENT,
            )
            .text("Blend opacity")
            .clamping(egui::SliderClamping::Always)
            .custom_formatter(|v, _| format!("{v:.0}%")),
        );
        sanitize_blend_props(props);
    }
    ui.label(egui::RichText::new(BLEND_APPLY_NOTE).small().weak());
}

/// Anchor-point snapshot for the Transform section's Anchor rows
/// (T2624): the clip-local pivot fractions, as an editable view
/// clone. Stored on [`ClipPropsView::anchor`]; see that field
/// for the semantics, the seeding verdict and the app-boundary
/// apply seam — this struct writes nothing to the model itself.
///
/// Web mapping (`TransformTab.tsx` "Anchor Point" fields): the
/// fields edit percents (`anchor.x * 100`), so the snapshot
/// stores the `0..=1` fractions directly and the rows format
/// them as `%`.
#[derive(Clone, Debug, PartialEq)]
pub struct AnchorProps {
    /// Horizontal anchor fraction, `0..=1` (model
    /// `transform.anchor.x`): `0` pivots on the clip's left
    /// edge, `0.5` (the default) on its centre.
    pub x: f32,
    /// Vertical anchor fraction, `0..=1` (model
    /// `transform.anchor.y`): `0` pivots on the clip's top edge,
    /// `0.5` (the default) on its centre.
    pub y: f32,
    /// Whether the snapshot was seeded from the clip's stored
    /// anchor (`true` — `from_model_clip*` always seeds `true`,
    /// see [`anchor_props_from_model_clip`]) or is an unseeded
    /// placeholder (`false`, the [`Default`]). The rows show an
    /// honest unavailable note and no editors while `false`,
    /// and [`anchor_props_differ_from_model`] never reports a
    /// diff for one (the crop unresolved rule, T2549).
    pub resolved: bool,
}

impl Default for AnchorProps {
    /// The unresolved placeholder: the centred model default
    /// (`0.5, 0.5`), not seeded.
    fn default() -> Self {
        Self {
            x: DEFAULT_ANCHOR_FRACTION,
            y: DEFAULT_ANCHOR_FRACTION,
            resolved: false,
        }
    }
}

impl AnchorProps {
    /// Sanitize in place (see [`sanitize_anchor_props`]).
    pub fn sanitize(&mut self) {
        sanitize_anchor_props(self);
    }

    /// The model spelling of this snapshot: the sanitized
    /// `(x, y)` fractions as `f64`, for component-wise assignment
    /// into `clip.transform.anchor.x/y` at the app boundary
    /// (assigning components — never replacing the `Point` —
    /// preserves its unknown `extra` keys). Pure conversion
    /// (reads the sanitized copy only); callers must gate the
    /// write on [`anchor_props_differ_from_model`] so an
    /// unresolved placeholder never lands.
    pub fn to_model_anchor_pair(&self) -> (f64, f64) {
        let mut clean = self.clone();
        clean.sanitize();
        (f64::from(clean.x), f64::from(clean.y))
    }
}

/// Clamp an anchor-point fraction into `0..=1` (T2624): finite
/// input saturates at the bounds (`-0.0` normalises to `0.0`);
/// non-finite input falls back to
/// [`DEFAULT_ANCHOR_FRACTION`] (`0.5`, the centred pivot).
pub fn clamp_anchor_fraction(value: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(MIN_ANCHOR_FRACTION, MAX_ANCHOR_FRACTION);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    } else {
        DEFAULT_ANCHOR_FRACTION
    }
}

/// Sanitize an [`AnchorProps`] snapshot in place (T2624): both
/// fractions go through [`clamp_anchor_fraction`];
/// [`resolved`](AnchorProps::resolved) is left untouched.
pub fn sanitize_anchor_props(props: &mut AnchorProps) {
    props.x = clamp_anchor_fraction(props.x);
    props.y = clamp_anchor_fraction(props.y);
}

/// Read one anchor fraction from its stored model value
/// (T2624): finite input clamps into `0..=1` in `f64` first (so
/// a huge stored value saturates instead of overflowing the
/// `f32` cast), then casts; non-finite input falls back to
/// [`DEFAULT_ANCHOR_FRACTION`]. `-0.0` normalises to `0.0`.
/// Pure helper for the seeding read below.
fn anchor_fraction_from_model_f64(value: f64) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(
            f64::from(MIN_ANCHOR_FRACTION),
            f64::from(MAX_ANCHOR_FRACTION),
        );
        let fraction = clamped as f32;
        if fraction == 0.0 {
            0.0
        } else {
            fraction
        }
    } else {
        DEFAULT_ANCHOR_FRACTION
    }
}

/// Resolved anchor snapshot from a model clip (T2624) — the
/// seeding entry point for `from_model_clip*`: always `Some`,
/// [`resolved`](AnchorProps::resolved) `true`, because the
/// anchor is clip-local (`clip.transform.anchor`) and fully
/// readable here, clamped to the fraction range (non-finite
/// stored components seed as the centred `0.5`). Pure: reads
/// `clip` only.
pub fn anchor_props_from_model_clip(clip: &model::Clip) -> Option<AnchorProps> {
    let mut props = AnchorProps {
        x: anchor_fraction_from_model_f64(clip.transform.anchor.x),
        y: anchor_fraction_from_model_f64(clip.transform.anchor.y),
        resolved: true,
    };
    props.sanitize();
    Some(props)
}

/// Whether an anchor snapshot's sanitized fractions differ from
/// the model clip's (T2624) — the app host's apply-time diff
/// (the crop snapshot's [`crop_props_differ_from_model`]
/// precedent; here the comparison target is the clip itself,
/// since the anchor is clip-local): both sides compare after
/// sanitizing (the seeded side through
/// [`anchor_props_from_model_clip`]), so an untouched snapshot
/// never differs and a stored component that sanitizes to the
/// seeded fraction never materializes a write. Always `false`
/// for unresolved snapshots (the crop unresolved rule). Exact
/// `==` on the sanitized pair, matching the file's no-epsilon
/// convention. Pure: reads both inputs only.
pub fn anchor_props_differ_from_model(props: &AnchorProps, clip: &model::Clip) -> bool {
    if !props.resolved {
        return false;
    }
    let seeded = anchor_props_from_model_clip(clip).expect("anchor seed is always Some");
    props.to_model_anchor_pair() != seeded.to_model_anchor_pair()
}

/// Anchor rows without a section heading (T2624): Anchor X/Y
/// percent sliders over an [`AnchorProps`] snapshot (web
/// `TransformTab.tsx` "Anchor Point" shape), sanitized after
/// each row, then [`ANCHOR_APPLY_NOTE`]. [`render_inspector`]
/// shows these inside its Transform section for visual kinds
/// carrying a snapshot; also callable standalone. An
/// unresolved snapshot (placeholder — only manually built
/// views; `from_model_clip*` always seeds resolved) shows an
/// unavailable note with no editors.
fn show_anchor_controls(ui: &mut egui::Ui, props: &mut AnchorProps) {
    sanitize_anchor_props(props);
    if !props.resolved {
        ui.label(
            egui::RichText::new(
                "Anchor unavailable — no anchor point was seeded for this clip",
            )
            .small()
            .weak(),
        );
        ui.label(egui::RichText::new(ANCHOR_APPLY_NOTE).small().weak());
        return;
    }
    let anchor_row = |ui: &mut egui::Ui, value: &mut f32, text: &str| {
        ui.add(
            Slider::new(value, MIN_ANCHOR_FRACTION..=MAX_ANCHOR_FRACTION)
                .text(text)
                .clamping(egui::SliderClamping::Always)
                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
        );
    };
    anchor_row(ui, &mut props.x, "Anchor X");
    sanitize_anchor_props(props);
    anchor_row(ui, &mut props.y, "Anchor Y");
    sanitize_anchor_props(props);
    ui.label(egui::RichText::new(ANCHOR_APPLY_NOTE).small().weak());
}

/// Sanitize an HSL-by-color sector snapshot in place (T2784):
/// delegate to [`crate::color::HslSectors::sanitize`] — hue
/// clamped to `-180..=180` degrees, saturation / luminance to
/// `-1..=1`, non-finite entries neutral `0.0`. An identity
/// snapshot stays a valid snapshot (the scalar/crop
/// resolved-identity precedent — see
/// [`ClipPropsView::hsl_sectors`]); there is no drop-to-`None`
/// rule here, unlike the multicam blank-id drop.
pub fn sanitize_hsl_sectors_props(sectors: &mut crate::color::HslSectors) {
    sectors.sanitize();
}

/// Resolved HSL-by-color sector snapshot from a model clip
/// (T2784) — the seeding entry point for `from_model_clip*`:
/// always `Some`, because the sectors are clip-local data
/// (`clip.color_grading.hsl`) fully readable here. A present
/// grading reads per sector through
/// `crate::color::hsl_sectors_from_color_grading` (missing /
/// short carrier arrays read as neutral per sector, entries
/// past the sector count ignored, everything sanitized); an
/// absent grading — or a present grading with no `hsl` —
/// seeds the resolved identity sectors. That absent case
/// mirrors the scalar-HSL seed: the scalar panel state comes
/// from `crate::color::color_grade_state_from_color_grading`
/// over an absent grading read as the identity default (the
/// app host's `unwrap_or_default()` in `reconcile_inspector`),
/// so — exactly like the crop identity seed (T2549) — a
/// sector grade can be created where none existed, and
/// [`hsl_sectors_differ_from_model`] reports no diff for the
/// untouched identity snapshot against an absent grading.
/// Pure: reads `clip` only.
pub fn hsl_sectors_props_from_model_clip(clip: &model::Clip) -> Option<crate::color::HslSectors> {
    Some(match clip.color_grading.as_ref() {
        Some(grading) => crate::color::hsl_sectors_from_color_grading(grading),
        None => crate::color::HslSectors::default(),
    })
}

/// Whether an HSL-by-color sector snapshot differs from the
/// model clip's sectors (T2784) — the app host's apply-time
/// diff (the crop snapshot's [`crop_props_differ_from_model`]
/// precedent; here the comparison target is the clip itself,
/// since the sectors are clip-local in `color_grading.hsl`):
/// the snapshot is pushed through the carrier round-trip
/// `crate::color::with_hsl_sectors` (over the clip's existing
/// grading, or the default grading when absent) and re-read
/// with `crate::color::hsl_sectors_from_color_grading`, then
/// compared (exact `==`, the file's no-epsilon convention)
/// against the resolved seed from
/// [`hsl_sectors_props_from_model_clip`] — both sides
/// sanitized, so a snapshot that only differs by an
/// out-of-range / non-finite spelling of the stored sectors
/// (or by `-0.0`) never differs, and writing the snapshot
/// through `with_hsl_sectors` makes the differ report `false`
/// (the round-trip test). Carrier-only spelling (stored
/// arrays longer than the sector count, `HslValues::extra`,
/// every other grading field) has no snapshot counterpart
/// and is never compared. Identity semantics mirror the
/// scalar seed: an identity snapshot against an
/// absent/identity model never differs; against a
/// non-identity stored grade it does (applying it writes
/// explicit zero arrays via `with_hsl_sectors`, the
/// web-neutral shape — the reset-all path). Pure: reads both
/// inputs only, never mutates either.
pub fn hsl_sectors_differ_from_model(
    sectors: &crate::color::HslSectors,
    clip: &model::Clip,
) -> bool {
    let seeded =
        hsl_sectors_props_from_model_clip(clip).expect("hsl_sectors seed is always Some");
    let existing = clip.color_grading.clone().unwrap_or_default();
    let written = crate::color::with_hsl_sectors(&existing, sectors);
    let round_tripped = crate::color::hsl_sectors_from_color_grading(&written);
    round_tripped != seeded
}

/// Render the Color section's HSL-by-color editor (T2784,
/// migration 3.5.4): a `"Color"` collapsing section hosting the
/// lib sector editor
/// (`crate::color::render_hsl_sectors_section`, T2714 — eight
/// sector tabs, hue / saturation / luminance sliders, per-colour
/// and reset-all buttons, sanitized after the controls) over a
/// [`crate::color::HslSectors`] snapshot, plus
/// [`HSL_SECTORS_APPLY_NOTE`]. Sanitizes first (idempotent).
///
/// Honest scope: this fn only edits view state — persistence
/// is the app host's apply (see [`ClipPropsView::hsl_sectors`]).
/// Read-first audit: there is no scalar-HSL row in this file to
/// host the editor *after* (the scalar controls live in the
/// app Color window over `ColorGradeState`), so the lib label
/// `"HSL by Color"` renders as the subsection heading under
/// this section's `"Color"` header. [`render_inspector`] calls
/// this for visual kinds carrying a snapshot, after Blending
/// (no tab-bar title — the Motion Tracking precedent); also
/// callable standalone.
pub fn render_hsl_sectors_section(ui: &mut egui::Ui, sectors: &mut crate::color::HslSectors) {
    sanitize_hsl_sectors_props(sectors);
    let _ = egui::CollapsingHeader::new("Color")
        .default_open(true)
        .show(ui, |ui| {
            crate::color::render_hsl_sectors_section(ui, sectors);
            ui.label(egui::RichText::new(HSL_SECTORS_APPLY_NOTE).small().weak());
        });
    sanitize_hsl_sectors_props(sectors);
}

/// Clamp a loudness target into `-40..=-5` LUFS (T2582): finite input
/// saturates at the web custom-target bounds
/// (`MIN_LOUDNESS_TARGET_LUFS` / `MAX_LOUDNESS_TARGET_LUFS` in
/// `loudness-normalizer.ts`, also the min/max of the web custom
/// slider in `PrimaryAudioProperties.tsx`); non-finite input falls
/// back to [`DEFAULT_TARGET_LUFS`] (`-14`).
pub fn clamp_target_lufs(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(MIN_TARGET_LUFS, MAX_TARGET_LUFS)
    } else {
        DEFAULT_TARGET_LUFS
    }
}

/// Sanitize one measured loudness readout (T2582): a finite value is
/// kept verbatim except `-0.0`, which normalises to `0.0`; a
/// non-finite value drops the readout to `None` (the section then
/// shows `"Not measured"` for that row rather than a `NaN`/`∞`
/// number — seeded stats from `editor_core`'s loudnorm parser are
/// already finite-only, so this only repairs hand-built snapshots).
fn sanitize_loudness_readout(value: Option<f64>) -> Option<f64> {
    value
        .filter(|v| v.is_finite())
        .map(|v| if v == 0.0 { 0.0 } else { v })
}

/// Motion-tracking snapshot (T2666, apply options T2699): the
/// Track-button and Apply-button request flags plus the apply
/// options mirroring web `MotionTrackingApplyOptions`
/// (`motion-tracking-edit.ts:11`: `offset{x,y}`, `applyScale`,
/// `applyRotation`, `smoothing`, `mode: "follow" | "pin"`). The
/// app host clears each flag after handling it — Track spawns the
/// decode/track worker (`start_motion_tracking_for_selected_clip`),
/// Apply materializes the stored analysis onto the same clip
/// (`apply_motion_tracking_for_selected_clip`, consuming
/// [`apply_options`](Self::apply_options)); the stored analysis
/// lives on the typed clip's metadata, not here. Preserved by
/// sanitize like `LoudnessProps::measure_requested` (the options
/// are clamped per the tracking validation: finite offsets,
/// smoothing `0..=10`); not in `changed_fields`, never written by
/// `apply_to_model_clip`.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionTrackingProps {
    /// One-shot Track request set by the section's "Track motion"
    /// button; the app host clears it after spawning the worker.
    pub track_requested: bool,
    /// One-shot Apply request set by the section's "Apply
    /// tracking" button; the app host clears it after consuming
    /// [`apply_options`](Self::apply_options). Preserved by
    /// sanitize like [`track_requested`](Self::track_requested).
    pub apply_requested: bool,
    /// Apply-mode offset X in canvas pixels (web
    /// `options.offset.x`, default `0`); non-finite sanitizes to
    /// `0`.
    pub offset_x: f64,
    /// Apply-mode offset Y in canvas pixels (web
    /// `options.offset.y`, default `0`); non-finite sanitizes to
    /// `0`.
    pub offset_y: f64,
    /// Whether generated `scale.x`/`scale.y` keys are written
    /// (web `options.applyScale`, default `true`).
    pub apply_scale: bool,
    /// Whether generated `rotation` keys are written (web
    /// `options.applyRotation`, default `true`).
    pub apply_rotation: bool,
    /// Path-smoothing radius in frames (web
    /// `options.smoothing`, default `0`), clamped to `0..=10` by
    /// sanitize (the tracking validation range); non-finite
    /// sanitizes to `0`.
    pub smoothing: f64,
    /// Follow vs pin alignment (web `options.mode`, default
    /// [`Follow`](crate::tracking::MotionTrackingApplyMode::Follow)).
    pub mode: crate::tracking::MotionTrackingApplyMode,
}

impl Default for MotionTrackingProps {
    /// Web section defaults (`MotionTrackingSection.tsx`):
    /// offset `(0, 0)`, scale/rotation on, smoothing `0`, follow
    /// mode, no pending requests.
    fn default() -> Self {
        Self {
            track_requested: false,
            apply_requested: false,
            offset_x: 0.0,
            offset_y: 0.0,
            apply_scale: true,
            apply_rotation: true,
            smoothing: 0.0,
            mode: crate::tracking::MotionTrackingApplyMode::Follow,
        }
    }
}

impl MotionTrackingProps {
    /// Sanitize in place (see [`sanitize_motion_tracking_props`]).
    pub fn sanitize(&mut self) {
        sanitize_motion_tracking_props(self);
    }

    /// The apply options for the app host, sanitized (see
    /// [`sanitize_motion_tracking_props`]): a pure conversion of
    /// a sanitized copy, mirroring web
    /// `MotionTrackingApplyOptions` field for field.
    pub fn apply_options(&self) -> crate::tracking::MotionTrackingApplyOptions {
        let mut clean = self.clone();
        clean.sanitize();
        crate::tracking::MotionTrackingApplyOptions {
            offset: crate::tracking::TrackingPosition {
                x: clean.offset_x,
                y: clean.offset_y,
            },
            apply_scale: clean.apply_scale,
            apply_rotation: clean.apply_rotation,
            smoothing: clean.smoothing,
            mode: clean.mode,
        }
    }
}

/// Sanitize one apply offset (T2699): finite input kept verbatim
/// except `-0.0`, which normalises to `0.0`; non-finite input
/// falls back to the web default `0`.
fn sanitize_motion_tracking_offset(value: f64) -> f64 {
    if value.is_finite() {
        if value == 0.0 {
            0.0
        } else {
            value
        }
    } else {
        0.0
    }
}

/// Sanitize a [`MotionTrackingProps`] snapshot in place (T2699):
/// offsets finite-or-`0` via [`sanitize_motion_tracking_offset`],
/// smoothing clamped to `0..=10` (the range
/// `crate::tracking::build_tracking_application` refuses outside
/// of; non-finite falls back to the web default `0`, `-0.0`
/// normalises). [`track_requested`](MotionTrackingProps::track_requested),
/// [`apply_requested`](MotionTrackingProps::apply_requested), the
/// scale/rotation gates, and
/// [`mode`](MotionTrackingProps::mode) are left untouched (a
/// pending request must survive sanitizes until the app host
/// handles it).
pub fn sanitize_motion_tracking_props(props: &mut MotionTrackingProps) {
    props.offset_x = sanitize_motion_tracking_offset(props.offset_x);
    props.offset_y = sanitize_motion_tracking_offset(props.offset_y);
    props.smoothing = if props.smoothing.is_finite() {
        let clamped = props.smoothing.clamp(0.0, 10.0);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    } else {
        0.0
    };
}

pub fn motion_tracking_props_from_model_clip(_clip: &model::Clip) -> Option<MotionTrackingProps> {
    Some(MotionTrackingProps::default())
}

pub const MOTION_TRACKING_APPLY_NOTE: &str =
    "Tracks the centre region at 1x speed; results are stored on the clip. \
     Retimed, reversed, and freeze-frame clips are refused.";

pub fn render_motion_tracking_section(ui: &mut egui::Ui, tracking: &mut MotionTrackingProps) {
    sanitize_motion_tracking_props(tracking);
    let _ = egui::CollapsingHeader::new("Motion Tracking")
        .default_open(true)
        .show(ui, |ui| {
            if ui.button("Track motion").clicked() {
                tracking.track_requested = true;
            }
            // Apply options (T2699, compact web parity): the
            // follow/pin mode combo, the offset pair, the
            // scale/rotation channel gates, and the smoothing
            // radius. The Apply button is always enabled — the
            // inspector cannot know whether an analysis is stored
            // on the clip, so the app host refuses honestly when
            // there is none (or it is stale).
            egui::ComboBox::from_label("Apply mode")
                .selected_text(match tracking.mode {
                    crate::tracking::MotionTrackingApplyMode::Follow => "Follow",
                    crate::tracking::MotionTrackingApplyMode::Pin => "Pin",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut tracking.mode,
                        crate::tracking::MotionTrackingApplyMode::Follow,
                        "Follow",
                    );
                    ui.selectable_value(
                        &mut tracking.mode,
                        crate::tracking::MotionTrackingApplyMode::Pin,
                        "Pin",
                    );
                });
            sanitize_motion_tracking_props(tracking);
            ui.horizontal(|ui| {
                ui.label("Offset X");
                ui.add(
                    DragValue::new(&mut tracking.offset_x)
                        .speed(1.0)
                        .suffix(" px"),
                );
                ui.label("Offset Y");
                ui.add(
                    DragValue::new(&mut tracking.offset_y)
                        .speed(1.0)
                        .suffix(" px"),
                );
            });
            sanitize_motion_tracking_props(tracking);
            ui.horizontal(|ui| {
                ui.checkbox(&mut tracking.apply_scale, "Scale");
                ui.checkbox(&mut tracking.apply_rotation, "Rotation");
            });
            ui.horizontal(|ui| {
                ui.label("Smoothing");
                ui.add(
                    DragValue::new(&mut tracking.smoothing)
                        .range(0.0..=10.0)
                        .speed(0.5),
                );
            });
            sanitize_motion_tracking_props(tracking);
            if ui.button("Apply tracking").clicked() {
                tracking.apply_requested = true;
            }
            ui.label(egui::RichText::new(MOTION_TRACKING_APPLY_NOTE).small().weak());
        });
}

/// Auto-reframe target aspect preset (T2749): the four web
/// `ASPECT_RATIO_PRESETS` the minimal native section offers
/// (`auto-reframe-engine.ts:40-48` subset — `4:3`/`21:9`/`custom`
/// are not offered). Default `9:16` (web `DEFAULT_REFRAME_SETTINGS`
/// `targetAspectRatio`, `auto-reframe-engine.ts:159`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReframeAspectPreset {
    /// `"9:16"` portrait (web preset `1080x1920`).
    Portrait9x16,
    /// `"1:1"` square (web preset `1080x1080`).
    Square1x1,
    /// `"16:9"` landscape (web preset `1920x1080`).
    Landscape16x9,
    /// `"4:5"` portrait (web preset `1080x1350`).
    Portrait4x5,
}

impl Default for ReframeAspectPreset {
    fn default() -> Self {
        Self::Portrait9x16
    }
}

impl ReframeAspectPreset {
    /// Every preset offered by the section, in web order.
    pub const ALL: &'static [Self; 4] = &[
        Self::Portrait9x16,
        Self::Square1x1,
        Self::Landscape16x9,
        Self::Portrait4x5,
    ];

    /// Display label (the web preset spelling).
    pub fn label(self) -> &'static str {
        match self {
            Self::Portrait9x16 => "9:16",
            Self::Square1x1 => "1:1",
            Self::Landscape16x9 => "16:9",
            Self::Portrait4x5 => "4:5",
        }
    }

    /// Canvas aspect (w/h): `9/16`, `1`, `16/9`, `4/5`.
    pub fn ratio(self) -> f64 {
        match self {
            Self::Portrait9x16 => 9.0 / 16.0,
            Self::Square1x1 => 1.0,
            Self::Landscape16x9 => 16.0 / 9.0,
            Self::Portrait4x5 => 4.0 / 5.0,
        }
    }

    /// Web preset canvas dims (w, h) in pixels.
    pub fn canvas_dims(self) -> (f64, f64) {
        match self {
            Self::Portrait9x16 => (1080.0, 1920.0),
            Self::Square1x1 => (1080.0, 1080.0),
            Self::Landscape16x9 => (1920.0, 1080.0),
            Self::Portrait4x5 => (1080.0, 1350.0),
        }
    }

    /// Nearest preset to a stored aspect ratio (non-finite ->
    /// the `9:16` default). Kept for seeding/tests; the section
    /// itself only ever sets exact presets.
    pub fn from_ratio(value: f64) -> Self {
        if !(value.is_finite() && value > 0.0) {
            return Self::default();
        }
        Self::ALL
            .iter()
            .min_by(|a, b| {
                (a.ratio() - value)
                    .abs()
                    .partial_cmp(&(b.ratio() - value).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .copied()
            .unwrap_or_default()
    }
}

/// Auto-reframe snapshot (T2749, the T2742 app job): the
/// Auto-reframe-button request flag plus the minimal target
/// settings mirroring web `ReframeSettings`
/// (`auto-reframe-engine.ts:142-154` subset: target aspect,
/// padding, motion, smoothing — subject mode is fixed to the
/// heuristic fallback natively, tracking speed / center bias /
/// follow-subject ride the `crate::reframe::ReframeSettings`
/// defaults). The app host clears the flag after handling it —
/// it spawns the single-flight grab/sample worker
/// (`start_reframe_for_selected_clip` in `app.rs`, consuming
/// [`settings`](Self::settings) + [`canvas_dims`](Self::canvas_dims));
/// the written transform keyframes live on the typed clip, not
/// here. Preserved by sanitize like
/// `MotionTrackingProps::track_requested`; not in
/// `changed_fields`, never written by `apply_to_model_clip`, and
/// [`reframe_props_differ_from_model`] excludes it entirely (no
/// model carrier exists to differ against).
#[derive(Clone, Debug, PartialEq)]
pub struct ReframeProps {
    /// One-shot Auto-reframe request set by the section's
    /// "Auto-reframe" button; the app host clears it after
    /// spawning the worker.
    pub reframe_requested: bool,
    /// Target aspect preset (web `targetAspectRatio`, default
    /// [`Portrait9x16`](ReframeAspectPreset::Portrait9x16)).
    pub aspect: ReframeAspectPreset,
    /// Per-side subject margin as a fraction of the subject size
    /// (web `padding`, default
    /// [`crate::reframe::DEFAULT_PADDING`] `0.1`), clamped to
    /// `0..=1` by sanitize (non-finite -> the default).
    pub padding: f64,
    /// How eagerly the camera follows (web `motion`, default
    /// [`Default`](crate::reframe::ReframeMotionPreset::Default)).
    pub motion: crate::reframe::ReframeMotionPreset,
    /// Transform-series smoothing (web live path is the
    /// exponential ease; the causal box is the legacy engine's
    /// trailing moving average — see
    /// [`crate::reframe::ReframeSmoothing`]). Default
    /// [`Exponential`](crate::reframe::ReframeSmoothing::Exponential).
    pub smoothing: crate::reframe::ReframeSmoothing,
}

impl Default for ReframeProps {
    /// Web section defaults (`DEFAULT_REFRAME_SETTINGS` subset):
    /// `9:16`, padding `0.1`, motion `default`, exponential
    /// smoothing, no pending request.
    fn default() -> Self {
        Self {
            reframe_requested: false,
            aspect: ReframeAspectPreset::default(),
            padding: crate::reframe::DEFAULT_PADDING,
            motion: crate::reframe::ReframeMotionPreset::Default,
            smoothing: crate::reframe::ReframeSmoothing::Exponential,
        }
    }
}

impl ReframeProps {
    /// Sanitize in place (see [`sanitize_reframe_props`]).
    pub fn sanitize(&mut self) {
        sanitize_reframe_props(self);
    }

    /// Target canvas aspect (w/h) of the chosen preset.
    pub fn target_aspect(&self) -> f64 {
        self.aspect.ratio()
    }

    /// Web preset canvas dims (w, h) for the chosen aspect — the
    /// geometry canvas the app host builds its
    /// `crate::reframe::ReframeGeometry` with (the project canvas
    /// itself is not resized by the auto-reframe apply).
    pub fn canvas_dims(&self) -> (f64, f64) {
        self.aspect.canvas_dims()
    }

    /// The `crate::reframe::ReframeSettings` for the app host,
    /// sanitized (see [`sanitize_reframe_props`]): a pure
    /// conversion of a sanitized copy over the defaults, with
    /// `source_aspect` supplied by the caller (the clip's probed /
    /// stored source dims; an invalid value sanitizes to the
    /// reframe default inside `ReframeSettings::sanitize`).
    pub fn settings(&self, source_aspect: f64) -> crate::reframe::ReframeSettings {
        let mut clean = self.clone();
        clean.sanitize();
        let mut settings = crate::reframe::ReframeSettings::default();
        settings.target_aspect = clean.aspect.ratio();
        settings.source_aspect = source_aspect;
        settings.padding = clean.padding;
        settings.smoothing = clean.smoothing;
        settings.motion = clean.motion;
        settings.sanitize()
    }
}

/// Sanitize an [`ReframeProps`] snapshot in place (T2749):
/// padding clamped to `0..=1` (non-finite falls back to
/// [`crate::reframe::DEFAULT_PADDING`], `-0.0` normalises), a
/// zero causal-box window reseeds the legacy default window and
/// oversized windows clamp to `64` (the
/// `ReframeSettings::sanitize` bounds).
/// [`reframe_requested`](ReframeProps::reframe_requested), the
/// aspect preset, and the motion preset are left untouched (a
/// pending request must survive sanitizes until the app host
/// handles it).
pub fn sanitize_reframe_props(props: &mut ReframeProps) {
    props.padding = if props.padding.is_finite() {
        let clamped = props.padding.clamp(0.0, 1.0);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    } else {
        crate::reframe::DEFAULT_PADDING
    };
    if let crate::reframe::ReframeSmoothing::CausalBox { window } = props.smoothing {
        let window = if window == 0 {
            crate::reframe::legacy_box_window(crate::reframe::DEFAULT_LEGACY_SMOOTHING)
        } else {
            window.min(64)
        };
        props.smoothing = crate::reframe::ReframeSmoothing::CausalBox { window };
    }
}

/// Seed the auto-reframe snapshot for a clip (T2749): always the
/// web-default snapshot — `model::Clip` carries no reframe
/// settings storage to read (web keeps them in section state),
/// so there is nothing clip-specific to resolve here; the clip's
/// `transform.fitMode` is consumed by the app host at apply time
/// for the reframe geometry, never seeded into the snapshot.
pub fn reframe_props_from_model_clip(_clip: &model::Clip) -> Option<ReframeProps> {
    Some(ReframeProps::default())
}

/// Whether an [`ReframeProps`] snapshot differs from its model
/// clip (T2749): always `false` — there is no model carrier for
/// reframe settings, so the snapshot has nothing to differ
/// against (the app-boundary exclusion the motion-tracking flags
/// get via absence from both `changed_fields` lists). The app
/// host consumes [`ReframeProps::reframe_requested`] directly,
/// never through a diff. The flag and every settings field are
/// excluded by construction.
pub fn reframe_props_differ_from_model(
    _props: &ReframeProps,
    _clip: &model::Clip,
) -> bool {
    false
}

pub const REFRAME_APPLY_NOTE: &str =
    "Heuristic-only: skin-tone subject detection (no person matte). \
     Writes position/scale keyframes to this clip; native preview \
     evaluation of transform keyframes is unverified — export renders them.";

/// Render the Auto-reframe section (T2749): target-aspect preset,
/// motion, and smoothing combos plus the padding slider over the
/// snapshot, and the always-enabled "Auto-reframe" button that
/// latches [`ReframeProps::reframe_requested`] (the inspector
/// cannot know whether a subject will be found or the media can
/// be grabbed, so the app host refuses honestly when it cannot —
/// all-miss results write nothing, never a centred fallback).
pub fn render_reframe_section(ui: &mut egui::Ui, reframe: &mut ReframeProps) {
    sanitize_reframe_props(reframe);
    let _ = egui::CollapsingHeader::new("Auto-reframe")
        .default_open(true)
        .show(ui, |ui| {
            egui::ComboBox::from_label("Target aspect")
                .selected_text(reframe.aspect.label())
                .show_ui(ui, |ui| {
                    for preset in ReframeAspectPreset::ALL {
                        ui.selectable_value(&mut reframe.aspect, *preset, preset.label());
                    }
                });
            egui::ComboBox::from_label("Motion")
                .selected_text(match reframe.motion {
                    crate::reframe::ReframeMotionPreset::Slower => "Slower",
                    crate::reframe::ReframeMotionPreset::Default => "Default",
                    crate::reframe::ReframeMotionPreset::Faster => "Faster",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut reframe.motion,
                        crate::reframe::ReframeMotionPreset::Slower,
                        "Slower",
                    );
                    ui.selectable_value(
                        &mut reframe.motion,
                        crate::reframe::ReframeMotionPreset::Default,
                        "Default",
                    );
                    ui.selectable_value(
                        &mut reframe.motion,
                        crate::reframe::ReframeMotionPreset::Faster,
                        "Faster",
                    );
                });
            egui::ComboBox::from_label("Smoothing")
                .selected_text(match reframe.smoothing {
                    crate::reframe::ReframeSmoothing::Exponential => "Exponential",
                    crate::reframe::ReframeSmoothing::CausalBox { .. } => "Causal box",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut reframe.smoothing,
                        crate::reframe::ReframeSmoothing::Exponential,
                        "Exponential",
                    );
                    ui.selectable_value(
                        &mut reframe.smoothing,
                        crate::reframe::ReframeSmoothing::CausalBox {
                            window: crate::reframe::legacy_box_window(
                                crate::reframe::DEFAULT_LEGACY_SMOOTHING,
                            ),
                        },
                        "Causal box",
                    );
                });
            sanitize_reframe_props(reframe);
            ui.horizontal(|ui| {
                ui.label("Padding");
                ui.add(
                    DragValue::new(&mut reframe.padding)
                        .range(0.0..=1.0)
                        .speed(0.01),
                );
            });
            sanitize_reframe_props(reframe);
            if ui.button("Auto-reframe").clicked() {
                reframe.reframe_requested = true;
            }
            ui.label(egui::RichText::new(REFRAME_APPLY_NOTE).small().weak());
        });
}

/// Planar-tracking apply mode (T2674): web offers three modes
/// (`PlanarTrackingSection.tsx` `MODES` — `"corner-pin"`,
/// `"transform"`, `"mask"`); v1 natively applies mask mode only
/// (T2673 stores the analysis and applies a mask that follows
/// the surface), so this enum has the one variant and the
/// section displays it without a selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlanarMode {
    /// `"mask"`: a four-point mask follows the tracked surface
    /// (web "Mask Follows Surface").
    MaskOnly,
}

impl Default for PlanarMode {
    fn default() -> Self {
        Self::MaskOnly
    }
}

impl PlanarMode {
    /// Display label for the section's fixed-mode readout.
    pub fn label(self) -> &'static str {
        match self {
            Self::MaskOnly => "Mask",
        }
    }
}

/// One planar anchor corner: `(x, y)` normalized frame
/// fractions (see [`PlanarProps::anchor_corners`]).
pub type PlanarAnchorCorner = (f32, f32);

/// Default planar anchor corners (T2674): normalized frame
/// fractions inset 10% on every side, TL TR BR BL — the fraction
/// spelling of T2673's `planar_anchor_quad_default` (which
/// builds the same inset quad in analysis pixels), and the
/// per-component non-finite sanitize fallback. Web's draft
/// default is tighter (`defaultPlanarCorners`, inset 30% in
/// source pixels); the native job consumes fractions, so the
/// T2673 inset is the matching default here.
pub const DEFAULT_PLANAR_ANCHOR_CORNERS: [PlanarAnchorCorner; 4] =
    [(0.1, 0.1), (0.9, 0.1), (0.9, 0.9), (0.1, 0.9)];

/// Planar-tracking snapshot (T2674): the anchor-quad draft
/// (normalized source-frame fractions, TL TR BR BL — web
/// `PlanarTrackingSection.tsx` seeds its draft the same way,
/// from the tracked corners or `defaultPlanarCorners`, and
/// edits it by dragging corners on the Program monitor or by
/// typing them; natively only the typed percent fields exist),
/// the fixed v1 [`PlanarMode::MaskOnly`] apply mode, and the
/// Track-button request flag. Stored on
/// [`ClipPropsView::planar`]; see that field for the seeding
/// verdict and the app-boundary consume seam — this struct
/// tracks nothing and writes nothing to the model itself.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanarProps {
    /// Anchor corners as `(x, y)` fractions of the frame
    /// (`0..=1` after sanitizing), TL TR BR BL — the surface the
    /// planar runner seeds on the anchor (first) frame.
    pub anchor_corners: [PlanarAnchorCorner; 4],
    /// One-shot Track request set by the section's
    /// "Track planar (mask)" button: the app host clears it
    /// after handling the click (stash
    /// [`anchor_fractions`](Self::anchor_fractions) into its
    /// planar anchor override, then spawn via
    /// `start_planar_tracking_for_selected_clip` — STOP-reported
    /// `app.rs` hunk, see [`ClipPropsView::planar`]). Preserved
    /// by [`sanitize_planar_props`] like
    /// `LoudnessProps::measure_requested`.
    pub track_requested: bool,
    /// Apply mode: fixed [`PlanarMode::MaskOnly`] in v1,
    /// display only (no selector rendered).
    pub mode: PlanarMode,
}

impl Default for PlanarProps {
    /// The inset-10% draft ([`DEFAULT_PLANAR_ANCHOR_CORNERS`]),
    /// no pending Track request, mask-only mode. This is the
    /// `from_model_clip*` seed (see
    /// [`planar_props_from_model_clip`]).
    fn default() -> Self {
        Self {
            anchor_corners: DEFAULT_PLANAR_ANCHOR_CORNERS,
            track_requested: false,
            mode: PlanarMode::MaskOnly,
        }
    }
}

impl PlanarProps {
    /// Sanitize in place (see [`sanitize_planar_props`]).
    pub fn sanitize(&mut self) {
        sanitize_planar_props(self);
    }

    /// Reset the draft corners to
    /// [`DEFAULT_PLANAR_ANCHOR_CORNERS`] (the section's
    /// "Reset corners" button; web resets its draft the same
    /// way). The request flag and mode are untouched.
    pub fn reset_anchor_corners(&mut self) {
        self.anchor_corners = DEFAULT_PLANAR_ANCHOR_CORNERS;
    }

    /// Whether the sanitized draft may seed a planar run
    /// (convex, positive area — see
    /// [`planar_anchor_quad_is_valid`], the fraction-domain
    /// mirror of the job builder's analysis-pixel anchor rules).
    pub fn anchor_is_valid(&self) -> bool {
        let mut clean = self.clone();
        clean.sanitize();
        planar_anchor_quad_is_valid(&clean.anchor_corners)
    }

    /// The sanitized draft as the flat normalized-fractions list
    /// `[x0, y0, x1, y1, x2, y2, x3, y3]` (TL TR BR BL) the app
    /// host stashes as its planar anchor override before
    /// spawning the run (T2673: converted to analysis pixels
    /// there once the source geometry resolves). Pure
    /// conversion of a sanitized copy.
    pub fn anchor_fractions(&self) -> [f32; 8] {
        let mut clean = self.clone();
        clean.sanitize();
        [
            clean.anchor_corners[0].0,
            clean.anchor_corners[0].1,
            clean.anchor_corners[1].0,
            clean.anchor_corners[1].1,
            clean.anchor_corners[2].0,
            clean.anchor_corners[2].1,
            clean.anchor_corners[3].0,
            clean.anchor_corners[3].1,
        ]
    }
}

/// Clamp one planar corner fraction into `0..=1` (T2674):
/// finite input saturates at the bounds (`-0.0` normalises to
/// `0.0`); non-finite input falls back to the corresponding
/// [`DEFAULT_PLANAR_ANCHOR_CORNERS`] component, so a broken
/// component repairs to the inset draft instead of the centre.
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

/// Sanitize a [`PlanarProps`] snapshot in place (T2674): every
/// corner component goes through [`clamp_planar_fraction`]
/// against its default-corner counterpart;
/// [`track_requested`](PlanarProps::track_requested) and
/// [`mode`](PlanarProps::mode) are left untouched (a pending
/// Track request must survive sanitizes until the app host
/// handles it).
pub fn sanitize_planar_props(props: &mut PlanarProps) {
    for (corner, fallback) in props
        .anchor_corners
        .iter_mut()
        .zip(DEFAULT_PLANAR_ANCHOR_CORNERS.iter())
    {
        corner.0 = clamp_planar_fraction(corner.0, fallback.0);
        corner.1 = clamp_planar_fraction(corner.1, fallback.1);
    }
}

/// Whether an anchor quad in normalized frame fractions may
/// seed a planar run (T2674): every component finite, the quad
/// strictly convex (all four successive cross products share
/// one sign and clear the `1e-9` zero-cross tolerance, the
/// fraction-domain mirror of `crate::tracking::is_convex_quad`)
/// and enclosing positive area (shoelace, likewise mirroring
/// `crate::tracking::quad_area`). A self-intersecting bowtie
/// fails the consistent-sign test, a concave or collinear /
/// duplicate-corner quad fails a cross product, and a collapsed
/// quad fails the area test. Pure: reads `corners` only. (The
/// job builder additionally requires `400 px^2` at analysis
/// scale once the source geometry resolves — T2673.)
pub fn planar_anchor_quad_is_valid(corners: &[PlanarAnchorCorner; 4]) -> bool {
    if !corners
        .iter()
        .all(|corner| corner.0.is_finite() && corner.1.is_finite())
    {
        return false;
    }
    let mut twice_area = 0.0f64;
    for i in 0..4 {
        let (x1, y1) = (
            f64::from(corners[i].0),
            f64::from(corners[i].1),
        );
        let (x2, y2) = (
            f64::from(corners[(i + 1) % 4].0),
            f64::from(corners[(i + 1) % 4].1),
        );
        twice_area += x1 * y2 - x2 * y1;
    }
    if twice_area.abs() <= 0.0 {
        return false;
    }
    let mut sign = 0.0f64;
    for i in 0..4 {
        let (ax, ay) = (
            f64::from(corners[i].0),
            f64::from(corners[i].1),
        );
        let (bx, by) = (
            f64::from(corners[(i + 1) % 4].0),
            f64::from(corners[(i + 1) % 4].1),
        );
        let (cx, cy) = (
            f64::from(corners[(i + 2) % 4].0),
            f64::from(corners[(i + 2) % 4].1),
        );
        let cross = (bx - ax) * (cy - by) - (by - ay) * (cx - bx);
        if !cross.is_finite() || cross.abs() < 1e-9 {
            return false;
        }
        let turn = cross.signum();
        if sign == 0.0 {
            sign = turn;
        } else if turn != sign {
            return false;
        }
    }
    true
}

/// Planar-tracking snapshot from a model clip (T2674) — the
/// seeding entry point for `from_model_clip*`: always `Some`
/// with the [`Default`] snapshot (inset-10% corners, no pending
/// request, mask-only mode), because there is nothing
/// planar-shaped to read off the clip: `model::Clip` has no
/// anchor-quad field and no writer stores one in its opaque
/// `metadata`/`extra` (read-first verdict — see
/// [`ClipPropsView::planar`]). Pure: reads nothing (the clip is
/// accepted for symmetry with
/// [`motion_tracking_props_from_model_clip`] and future model
/// fields).
pub fn planar_props_from_model_clip(_clip: &model::Clip) -> Option<PlanarProps> {
    Some(PlanarProps::default())
}

/// Honest scope note shown in the Planar Tracking section
/// (T2674): mask-mode apply only in v1 (web's corner-pin and
/// transform modes are not offered), corners are fractions of
/// the frame (no on-preview drag handles natively yet), and
/// the anchor frame is the clip's first frame.
pub const PLANAR_TRACKING_APPLY_NOTE: &str =
    "Mask-mode apply only (v1): the track stores a mask that follows the surface on this clip. \
     Corners are fractions of the frame — no on-preview drag handles yet, type them here. \
     The anchor frame is the clip's first frame.";

/// Corner labels in anchor order (TL TR BR BL), verbatim from
/// web `PlanarTrackingSection.tsx` (`CORNERS`).
const PLANAR_CORNER_LABELS: [&str; 4] =
    ["Top left", "Top right", "Bottom right", "Bottom left"];

/// Render the Planar Tracking section (T2674): a
/// "Planar Tracking" collapsing section over a [`PlanarProps`]
/// snapshot, sanitized first. Shows the fixed mask-only mode
/// readout, one percent `DragValue` pair per anchor corner
/// (TL TR BR BL, fractions of the frame — web types source
/// pixels and also drags corners on the Program monitor; the
/// numeric percent fields are the native v1 editor), a
/// "Reset corners" button restoring
/// [`DEFAULT_PLANAR_ANCHOR_CORNERS`], a "Track planar (mask)"
/// button that sets [`track_requested`](PlanarProps::track_requested)
/// (disabled with an explanatory label while
/// [`anchor_is_valid`](PlanarProps::anchor_is_valid) fails),
/// and [`PLANAR_TRACKING_APPLY_NOTE`].
///
/// Honest scope: this fn only edits view state — it runs no
/// tracking itself; the app host consumes the flag and spawns
/// the T2673 planar worker (STOP-reported `app.rs` hunk — see
/// [`ClipPropsView::planar`]). [`render_inspector`] calls this
/// for visual kinds carrying a snapshot, after Motion
/// Tracking; also callable standalone.
pub fn render_planar_tracking_section(ui: &mut egui::Ui, planar: &mut PlanarProps) {
    sanitize_planar_props(planar);
    let _ = egui::CollapsingHeader::new("Planar Tracking")
        .default_open(true)
        .show(ui, |ui| {
            ui.label(format!("Apply: {} (v1)", planar.mode.label()));
            // One percent DragValue pair per corner: the widget
            // binds a percent temp and writes the fraction back
            // (sanitized after each row, like the crop edges).
            for (index, label) in PLANAR_CORNER_LABELS.iter().enumerate() {
                let corner_row = |ui: &mut egui::Ui, planar: &mut PlanarProps| {
                    ui.horizontal(|ui| {
                        ui.label(format!("{label} X"));
                        let mut percent_x = planar.anchor_corners[index].0 * 100.0;
                        if ui
                            .add(
                                DragValue::new(&mut percent_x)
                                    .range(0.0..=100.0)
                                    .speed(0.5)
                                    .suffix("%"),
                            )
                            .changed()
                        {
                            planar.anchor_corners[index].0 = percent_x / 100.0;
                        }
                        ui.label(format!("{label} Y"));
                        let mut percent_y = planar.anchor_corners[index].1 * 100.0;
                        if ui
                            .add(
                                DragValue::new(&mut percent_y)
                                    .range(0.0..=100.0)
                                    .speed(0.5)
                                    .suffix("%"),
                            )
                            .changed()
                        {
                            planar.anchor_corners[index].1 = percent_y / 100.0;
                        }
                    });
                };
                corner_row(ui, planar);
                sanitize_planar_props(planar);
            }
            if ui.button("Reset corners").clicked() {
                planar.reset_anchor_corners();
            }
            let valid = planar.anchor_is_valid();
            if !valid {
                ui.label(
                    egui::RichText::new(
                        "Anchor quad must be convex and enclose an area — fix the corners to track",
                    )
                    .small()
                    .weak(),
                );
            }
            if ui
                .add_enabled(valid, egui::Button::new("Track planar (mask)"))
                .clicked()
            {
                planar.track_requested = true;
            }
            ui.label(egui::RichText::new(PLANAR_TRACKING_APPLY_NOTE).small().weak());
        });
}

/// Loudness snapshot for the Loudness section (T2582, migration
/// 3.5.11): the measured readouts seeded for this clip (integrated
/// loudness, true peak, loudness range — the
/// `editor_core::audio_probe::LoudnormStats` summary fields), the
/// target-LUFS selector value, and the measure-request flag.
/// Stored on [`ClipPropsView::loudness`]; see that field for the
/// seeding split and the app-boundary measure seam — this struct
/// measures, applies no gain, and writes nothing to the model.
///
/// Web mapping (`PrimaryAudioProperties.tsx` clip loudness row +
/// `LoudnessPanel.tsx` offline analysis): `integrated_lufs` /
/// `true_peak_dbtp` / `loudness_range_lu` are the analysis readouts
/// (LUFS / dBTP / LU); momentary and short-term are live-meter-only
/// on web and have no loudnorm-summary field, so they are not
/// invented here. `target_lufs` + `custom_target` mirror the web
/// select state (`loudnessTarget` preset string + `customLufs`
/// value, custom range `-40..=-5`).
#[derive(Clone, Debug, PartialEq)]
pub struct LoudnessProps {
    /// Measured integrated loudness in LUFS
    /// (`LoudnormStats::input_i`), or `None` when unmeasured (the
    /// section shows [`LOUDNESS_NOT_MEASURED_LABEL`]).
    pub integrated_lufs: Option<f64>,
    /// Measured true peak in dBTP (`LoudnormStats::input_tp`), or
    /// `None` when unmeasured.
    pub true_peak_dbtp: Option<f64>,
    /// Measured loudness range in LU (`LoudnormStats::input_lra`),
    /// or `None` when unmeasured.
    pub loudness_range_lu: Option<f64>,
    /// Integrated-loudness target in LUFS, clamped to
    /// `-40..=-5` by [`sanitize_loudness_props`] (see
    /// [`clamp_target_lufs`]); the value the web normalize action
    /// would aim at.
    pub target_lufs: f64,
    /// Whether the target combo box is on its `"Custom…"` entry
    /// (web `loudnessTarget === "custom"`): the custom `DragValue`
    /// row is shown only while set, and a preset-scale target value
    /// (e.g. `-14`) still reads as custom while set.
    pub custom_target: bool,
    /// One-shot measure request set by the section's Measure button:
    /// the app host clears it after handling the click (decode the
    /// clip's audio, run the loudnorm measure path, re-seed the
    /// readouts — STOP-reported hunk, see
    /// [`ClipPropsView::loudness`]). Never set by the section
    /// itself beyond the button click, and preserved by
    /// [`sanitize_loudness_props`] / [`ClipPropsView::sanitize`].
    pub measure_requested: bool,
    /// One-shot normalize request set by the section's Normalize
    /// button: the app host clears it and applies the planned gain
    /// to the selected clip (T2586). Same lifecycle as
    /// [`measure_requested`](Self::measure_requested).
    pub normalize_requested: bool,
}

impl Default for LoudnessProps {
    /// Unmeasured snapshot at the default target: all readouts
    /// `None`, `target_lufs` [`DEFAULT_TARGET_LUFS`] (`-14`),
    /// preset (not custom) selection, no measure request. This is
    /// the `from_model_clip*` seed (see
    /// [`loudness_props_from_model_clip`]).
    fn default() -> Self {
        Self {
            integrated_lufs: None,
            true_peak_dbtp: None,
            loudness_range_lu: None,
            target_lufs: DEFAULT_TARGET_LUFS,
            custom_target: false,
            measure_requested: false,
            normalize_requested: false,
        }
    }
}

impl LoudnessProps {
    /// Sanitize in place (see [`sanitize_loudness_props`]).
    pub fn sanitize(&mut self) {
        sanitize_loudness_props(self);
    }

    /// Snapshot seeded from a measured loudnorm summary (T2582):
    /// the readout fields map field-for-field from
    /// `editor_core::audio_probe::LoudnormStats`
    /// (`input_i` -> integrated LUFS, `input_tp` -> true peak dBTP,
    /// `input_lra` -> loudness range LU; `input_thresh` /
    /// `target_offset` are two-pass internals with no readout
    /// counterpart and are dropped), `target_lufs` is the caller's
    /// selector value clamped via [`clamp_target_lufs`] (through
    /// the sanitize below), and the custom/measure flags start
    /// `false`. This is the app host's seeding entry point from a
    /// media item's `MediaItem::loudness` (see
    /// [`ClipPropsView::loudness`]). Pure: reads `stats` only.
    pub fn from_loudnorm_stats(
        stats: &editor_core::audio_probe::LoudnormStats,
        target_lufs: f64,
    ) -> Self {
        let mut props = Self {
            integrated_lufs: Some(stats.input_i),
            true_peak_dbtp: Some(stats.input_tp),
            loudness_range_lu: Some(stats.input_lra),
            target_lufs,
            custom_target: false,
            measure_requested: false,
            normalize_requested: false,
        };
        props.sanitize();
        props
    }

    /// Measured-vs-target delta in LU (T2582): `integrated -
    /// target` when a finite integrated readout is seeded (the web
    /// `LoudnessPanel` delta line), else `None`. The target is
    /// clamped via [`clamp_target_lufs`] for the comparison, as in
    /// [`sanitize_loudness_props`].
    pub fn delta_vs_target(&self) -> Option<f64> {
        let integrated = sanitize_loudness_readout(self.integrated_lufs)?;
        Some(integrated - clamp_target_lufs(self.target_lufs))
    }
}

/// Sanitize a [`LoudnessProps`] snapshot in place (T2582):
/// `target_lufs` clamps via [`clamp_target_lufs`] (finite ->
/// `-40..=-5` LUFS, non-finite -> [`DEFAULT_TARGET_LUFS`]), and
/// every measured readout drops to `None` when non-finite (see
/// [`sanitize_loudness_readout`]; `-0.0` readouts normalise to
/// `0.0`). `custom_target` and `measure_requested` are left
/// untouched (a pending measure request must survive sanitizes
/// until the app host handles it).
pub fn sanitize_loudness_props(props: &mut LoudnessProps) {
    props.target_lufs = clamp_target_lufs(props.target_lufs);
    props.integrated_lufs = sanitize_loudness_readout(props.integrated_lufs);
    props.true_peak_dbtp = sanitize_loudness_readout(props.true_peak_dbtp);
    props.loudness_range_lu = sanitize_loudness_readout(props.loudness_range_lu);
}

/// Unmeasured loudness snapshot from a model clip (T2582) — the
/// seeding entry point for `from_model_clip*`: always `Some` with
/// the [`Default`] snapshot (no readouts, default `-14` LUFS target,
/// preset selection), because there is nothing loudness-shaped to
/// read off the clip: `model::Clip` has no loudness target/measured
/// field and no writer stores loudness in its opaque
/// `metadata`/`extra` (read-first verdict — see
/// [`ClipPropsView::loudness`]). The default target keeps the
/// section's selector live on a freshly seeded view; measured
/// readouts arrive only when the app host re-seeds via
/// [`LoudnessProps::from_loudnorm_stats`]. Pure: reads nothing
/// (the clip is accepted for symmetry with
/// [`crop_props_from_model_clip`] and future model fields).
pub fn loudness_props_from_model_clip(_clip: &model::Clip) -> Option<LoudnessProps> {
    Some(LoudnessProps::default())
}

/// Combo-box label for a snapshot's target selection (T2582): the
/// matching preset's label ([`LOUDNESS_TARGET_PRESETS`]) while a
/// preset is selected, `"Custom…"` while
/// [`custom_target`](LoudnessProps::custom_target) is set (even at
/// a preset value, as on web), and a formatted `"{target:.1} LUFS
/// (custom)"` fallback for a hand-seeded preset-scale mismatch.
/// Matching is exact `==` on the (sanitized) target values.
pub fn loudness_target_label(props: &LoudnessProps) -> String {
    if !props.custom_target {
        if let Some(preset) = LOUDNESS_TARGET_PRESETS
            .iter()
            .find(|preset| preset.target_lufs == props.target_lufs)
        {
            return preset.label.to_string();
        }
        format!("{:.1} LUFS (custom)", props.target_lufs)
    } else {
        "Custom…".to_string()
    }
}

/// Render the Loudness section (T2582, migration 3.5.11): a
/// "Loudness" collapsing section over a [`LoudnessProps`] snapshot,
/// sanitized first. Shows the measured readouts (integrated LUFS,
/// true peak dBTP, loudness range LU, and the measured-vs-target
/// delta) or the honest [`LOUDNESS_NOT_MEASURED_LABEL`] empty
/// state, a target combo box (the `-14`/`-16`/`-23` presets plus
/// `"Custom…"`, mirroring the web clip inspector's loudness
/// select; the custom `DragValue` appears only on the custom
/// entry), a Measure button, and [`LOUDNESS_APPLY_NOTE`].
///
/// Honest scope: this fn only edits view state — it runs no
/// measurement and applies no normalization gain (web's one-shot
/// gain application in `normalizeClipLoudness` is app-owned). The
/// Measure button merely sets
/// [`LoudnessProps::measure_requested`] for the app host to handle
/// (decode clip audio, loudnorm measure, re-seed — STOP-reported
/// hunk, see [`ClipPropsView::loudness`]); the target selection
/// likewise saves nowhere (no model field). [`render_inspector`]
/// calls this for audio-carrying kinds carrying a snapshot, after
/// Audio; also callable standalone.
pub fn render_loudness_section(ui: &mut egui::Ui, loudness: &mut LoudnessProps) {
    sanitize_loudness_props(loudness);
    let _ = egui::CollapsingHeader::new("Loudness")
        .default_open(true)
        .show(ui, |ui| {
            show_loudness_controls(ui, loudness);
        });
}

/// Loudness controls without the section heading (factored out of
/// [`render_loudness_section`] like the crop/multicam controls):
/// readouts (or the not-measured label), the target combo box with
/// its custom drag row, the Measure button, and the apply note.
/// Sanitizes first (idempotent).
fn show_loudness_controls(ui: &mut egui::Ui, loudness: &mut LoudnessProps) {
    sanitize_loudness_props(loudness);
    match loudness.integrated_lufs {
        Some(integrated) => {
            ui.label(format!("Integrated {integrated:.1} LUFS"));
            if let Some(true_peak) = loudness.true_peak_dbtp {
                ui.label(format!("True peak {true_peak:.1} dBTP"));
            }
            if let Some(loudness_range) = loudness.loudness_range_lu {
                ui.label(format!("Loudness range {loudness_range:.1} LU"));
            }
            if let Some(delta) = loudness.delta_vs_target() {
                let target = clamp_target_lufs(loudness.target_lufs);
                ui.label(format!("{delta:+.1} LU vs {target:.1} LUFS target"));
            }
        }
        None => {
            ui.label(
                egui::RichText::new(LOUDNESS_NOT_MEASURED_LABEL)
                    .small()
                    .weak(),
            );
        }
    }

    // Target combo box (web `PrimaryAudioProperties` loudness
    // select): presets stage through locals so the popup closes on
    // selection (`selectable_value`); a staged target change wins
    // over a staged custom flag (picking a preset while custom
    // leaves custom mode, as on web).
    let mut staged_target = loudness.target_lufs;
    let mut staged_custom = loudness.custom_target;
    egui::ComboBox::from_label("Target")
        .selected_text(loudness_target_label(loudness))
        .show_ui(ui, |ui| {
            for preset in LOUDNESS_TARGET_PRESETS {
                ui.selectable_value(&mut staged_target, preset.target_lufs, preset.label);
            }
            ui.selectable_value(&mut staged_custom, true, "Custom…");
        });
    if staged_custom != loudness.custom_target {
        loudness.custom_target = staged_custom;
    }
    if staged_target != loudness.target_lufs {
        loudness.target_lufs = staged_target;
        loudness.custom_target = false;
    }
    sanitize_loudness_props(loudness);

    if loudness.custom_target {
        ui.horizontal(|ui| {
            ui.label("Custom target");
            ui.add(
                DragValue::new(&mut loudness.target_lufs)
                    .range(MIN_TARGET_LUFS..=MAX_TARGET_LUFS)
                    .speed(0.5)
                    .suffix(" LUFS"),
            );
        });
        sanitize_loudness_props(loudness);
    }

    if ui.button("Measure loudness").clicked() {
        loudness.measure_requested = true;
    }
    if ui.button("Normalize loudness").clicked() {
        loudness.normalize_requested = true;
    }
    ui.label(egui::RichText::new(LOUDNESS_APPLY_NOTE).small().weak());
}

/// Render the Essential Sound section (T2825, migration 3.5.11
/// slice C-tag): an "Essential Sound" collapsing section over the
/// view's [`AudioTypeKind`] tag, sanitized first. A type combo box
/// (`"None"` / Dialogue / Music / SFX / Ambience — the web
/// `AUDIO_TYPE_LABELS` spellings, `essential-sound.ts:32-37`; the
/// stored spellings are the web `AudioType` values verbatim, see
/// [`AudioTypeKind::web_str`]) and
/// [`ESSENTIAL_SOUND_TAG_ONLY_NOTE`].
///
/// Honest scope: this fn only edits the tag — no loudness match,
/// repair/clarity effects or ducking run here (later slices), and
/// the tag reaches the model through
/// [`ClipPropsView::apply_to_model_clip`] like volume/pan
/// (see [`ClipPropsView::audio_type`]). [`render_inspector`] calls
/// this for audio-carrying kinds, after Audio and before
/// Loudness; also callable standalone.
pub fn render_essential_sound_section(ui: &mut egui::Ui, audio_type: &mut AudioTypeKind) {
    *audio_type = sanitize_audio_type_kind(*audio_type);
    let _ = egui::CollapsingHeader::new("Essential Sound")
        .default_open(true)
        .show(ui, |ui| {
            show_essential_sound_controls(ui, audio_type);
        });
}

/// Essential Sound controls without the section heading (factored
/// out of [`render_essential_sound_section`] like the
/// loudness/crop controls): the type combo box and the tag-only
/// note. Sanitizes first (idempotent) and after the editor.
fn show_essential_sound_controls(ui: &mut egui::Ui, audio_type: &mut AudioTypeKind) {
    *audio_type = sanitize_audio_type_kind(*audio_type);
    // Type combo box (web `aria-label="Audio type"` radio grid,
    // `EssentialSoundSection.tsx:202`): every kind by its web
    // label; selection assigns the enum directly (invalid states
    // are unrepresentable). There is no "Effects" entry: `"sfx"`
    // is the web clip-tag spelling ("Effects" is only the hint
    // text / track-role name).
    egui::ComboBox::from_label("Audio type")
        .selected_text(audio_type.label())
        .show_ui(ui, |ui| {
            for kind in AudioTypeKind::ALL {
                ui.selectable_value(audio_type, *kind, kind.label());
            }
        });
    *audio_type = sanitize_audio_type_kind(*audio_type);
    ui.label(
        egui::RichText::new(ESSENTIAL_SOUND_TAG_ONLY_NOTE)
            .small()
            .weak(),
    );
}

/// Serialize the transform + timing subset of a [`ClipPropsView`] as
/// pretty JSON.
///
/// Exactly these snake_case keys are emitted (all numbers):
///
/// - `position_x` / `position_y` — canvas position;
/// - `scale_x_percent` / `scale_y_percent` — per-axis scale in percent
///   (the legacy `scale_percent` mirror is *not* emitted: it is derived
///   from `scale_x_percent` by [`ClipPropsView::sanitize`]);
/// - `rotation_degrees` — rotation in degrees;
/// - `opacity` — effective opacity in `0..=1`;
/// - `start_sec` / `duration_sec` — timeline timing in seconds (the
///   T902 fields; see [`props_from_json`] for accepted input aliases).
///
/// Nothing else is included — no `name`, `kind`, volume/pan/mute, text,
/// stabilization, aspect-lock, or preserve-end state.
///
/// The view is cloned and [`sanitize`](ClipPropsView::sanitize)d first
/// (the input is never mutated), so out-of-range values are clamped and
/// non-finite values become their neutral fallbacks instead of failing
/// to serialize; the result is always finite JSON numbers. A round trip
/// through [`props_from_json`] therefore preserves every emitted field
/// of a sanitized view exactly.
///
/// View-only note: a preset applies to the VIEW only. [`props_from_json`]
/// returns a [`ClipPropsView`] and neither fn writes a `model::Clip`.
/// Note `app.rs` `reconcile_inspector` does not call
/// [`apply_to_model_clip`](ClipPropsView::apply_to_model_clip) fully
/// today (partial reconcile, T823), so even a loaded preset does not
/// reach the model clip until that reconcile is completed and the
/// caller applies the view.
pub fn props_to_json(view: &ClipPropsView) -> String {
    let mut clean = view.clone();
    clean.sanitize();
    let value = serde_json::json!({
        "position_x": f64::from(clean.position_x),
        "position_y": f64::from(clean.position_y),
        "scale_x_percent": f64::from(clean.scale_x_percent),
        "scale_y_percent": f64::from(clean.scale_y_percent),
        "rotation_degrees": f64::from(clean.rotation_degrees),
        "opacity": f64::from(clean.opacity),
        "start_sec": clean.start_sec,
        "duration_sec": clean.duration_sec,
    });
    // Infallible by construction: the sanitized tree holds only finite
    // numbers, so serialization of this plain `Value` cannot fail; any
    // unexpected error degrades to an empty object.
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string())
}

/// Short name for a JSON value's type, for preset error messages.
fn preset_json_type_name(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

/// Read the optional numeric field `field` of a preset object as `f64`:
/// `Ok(None)` when the key is absent, `Err` naming `field` when it is
/// present but not a finite JSON number (wrong type, `null`, or a
/// number that overflows `f64`).
fn preset_number_field(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
) -> Result<Option<f64>, String> {
    match object.get(field) {
        None => Ok(None),
        Some(value) => {
            let number = value.as_f64().ok_or_else(|| {
                format!(
                    "preset field `{field}`: expected a finite number, found {}",
                    preset_json_type_name(value)
                )
            })?;
            if number.is_finite() {
                Ok(Some(number))
            } else {
                Err(format!(
                    "preset field `{field}`: expected a finite number, found non-finite `{number}`"
                ))
            }
        }
    }
}

/// Read the first present field of `fields` (canonical key first, then
/// aliases) via [`preset_number_field`]; `Ok(None)` when none is present.
fn preset_number_first(
    object: &serde_json::Map<String, serde_json::Value>,
    fields: &[&str],
) -> Result<Option<f64>, String> {
    for field in fields {
        if let Some(number) = preset_number_field(object, field)? {
            return Ok(Some(number));
        }
    }
    Ok(None)
}

/// Read an optional preset field as `f32`, additionally rejecting
/// finite `f64` values that overflow `f32` (naming `field`).
fn preset_f32_field(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
) -> Result<Option<f32>, String> {
    match preset_number_field(object, field)? {
        None => Ok(None),
        Some(number) => {
            let narrowed = number as f32;
            if narrowed.is_finite() {
                Ok(Some(narrowed))
            } else {
                Err(format!(
                    "preset field `{field}`: expected a finite number, found non-finite `{number}`"
                ))
            }
        }
    }
}

/// Parse a transform preset (see [`props_to_json`] for the emitted
/// format) back into a [`ClipPropsView`].
///
/// The top level must be a JSON object; malformed JSON and a
/// non-object top level are `Err`s. Parsing is partial: any of the
/// preset fields may be missing, in which case its value comes from
/// the [`ClipPropsView::new`] defaults (`ClipPropsView::new(ClipKind::Video, "")`,
/// which is also what `ClipPropsView::default()` is — so a loaded
/// preset has kind `Video` and an empty name). Present fields are
/// overlaid onto those defaults; a present field that is not a finite
/// JSON number (string, boolean, `null`, array, object, or an
/// overflowing/non-finite number) is an `Err` naming that field.
/// Unknown fields are ignored. For timing inputs the aliases `start`
/// / `start_time` (for `start_sec`) and `duration` (for
/// `duration_sec`) are also accepted when the canonical key is absent.
///
/// The result is [`sanitize`](ClipPropsView::sanitize)d before being
/// returned, so finite but out-of-range values are clamped into range
/// (e.g. `opacity: 2` -> `1`, a negative `duration_sec` -> the
/// [`MIN_CLIP_DURATION_SEC`] floor) rather than rejected, and the
/// legacy `scale_percent` mirror is synced from `scale_x_percent`.
///
/// View-only note: a preset applies to the VIEW only — this returns a
/// [`ClipPropsView`] and writes no `model::Clip`. Note `app.rs`
/// `reconcile_inspector` does not call
/// [`apply_to_model_clip`](ClipPropsView::apply_to_model_clip) fully
/// today (partial reconcile, T823), so a loaded preset does not reach
/// the model clip until that reconcile is completed and the caller
/// applies the view.
pub fn props_from_json(json: &str) -> Result<ClipPropsView, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("invalid preset JSON: {e}"))?;
    let object = value.as_object().ok_or_else(|| {
        format!(
            "invalid preset JSON: expected a top-level object, found {}",
            preset_json_type_name(&value)
        )
    })?;

    // Missing fields keep the `::new()` defaults; present fields are
    // overlaid (validated finite numbers) and sanitized below.
    let mut view = ClipPropsView::new(ClipKind::Video, String::new());
    if let Some(position_x) = preset_f32_field(object, "position_x")? {
        view.position_x = position_x;
    }
    if let Some(position_y) = preset_f32_field(object, "position_y")? {
        view.position_y = position_y;
    }
    if let Some(scale_x_percent) = preset_f32_field(object, "scale_x_percent")? {
        view.scale_x_percent = scale_x_percent;
    }
    if let Some(scale_y_percent) = preset_f32_field(object, "scale_y_percent")? {
        view.scale_y_percent = scale_y_percent;
    }
    if let Some(rotation_degrees) = preset_f32_field(object, "rotation_degrees")? {
        view.rotation_degrees = rotation_degrees;
    }
    if let Some(opacity) = preset_f32_field(object, "opacity")? {
        view.opacity = opacity;
    }
    if let Some(start_sec) = preset_number_first(object, &["start_sec", "start", "start_time"])? {
        view.start_sec = start_sec;
    }
    if let Some(duration_sec) = preset_number_first(object, &["duration_sec", "duration"])? {
        view.duration_sec = duration_sec;
    }
    view.sanitize();
    Ok(view)
}

/// Write `view`'s transform preset to `path` as pretty JSON (see
/// [`props_to_json`]).
///
/// Thin wrapper: a direct `fs::write` of exactly the
/// [`props_to_json`] output (creating/truncating the file). The parent
/// directory is NOT created — the caller owns ensuring it exists, so a
/// missing parent is an `Err` (as a `String`).
pub fn save_props_preset(path: impl AsRef<Path>, view: &ClipPropsView) -> Result<(), String> {
    let path = path.as_ref();
    let json = props_to_json(view);
    std::fs::write(path, json)
        .map_err(|e| format!("failed to write preset to {}: {e}", path.display()))
}

/// Read a transform preset previously written by [`save_props_preset`].
///
/// Thin wrapper: `fs::read_to_string` plus [`props_from_json`], so
/// read/parse failures are `Err`s (`String`s) describing `path`. A
/// missing file is an `Err`, not a default view.
///
/// The returned view is view state only (see the view-only note on
/// [`props_from_json`]): loading a preset does not apply it to any
/// `model::Clip`.
pub fn load_props_preset(path: impl AsRef<Path>) -> Result<ClipPropsView, String> {
    let path = path.as_ref();
    let json = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read preset from {}: {e}", path.display()))?;
    props_from_json(&json).map_err(|e| format!("invalid preset in {}: {e}", path.display()))
}

/// Stable string slug (anchor) for an inspector section title (T1901).
///
/// Rule, applied in order: the title is trimmed and lowercased
/// (Unicode [`char::to_lowercase`]); every character for which
/// [`char::is_alphanumeric`] is false becomes a `-`; runs of
/// separators collapse to a single `-`; and edge `-`s are dropped.
/// Unicode alphanumeric characters are kept as-is after lowercasing
/// — the check is `char::is_alphanumeric`, not ASCII-only, and there
/// is no transliteration — so `"Café Über"` slugs to `"café-über"`,
/// not `"cafe-uber"`. Digits are alphanumeric and kept.
///
/// If nothing alphanumeric remains (empty, whitespace-only, or
/// punctuation-only titles), the slug is the fixed fallback
/// `"section"`. Examples: `"Audio effects"` -> `"audio-effects"`,
/// `"  SPEED  Ramp!! "` -> `"speed-ramp"`, `""` -> `"section"`.
///
/// This `String` slug *is* the anchor (built per title at runtime,
/// so no `&'static str` anchor is possible); titles differing only
/// by case, whitespace, or punctuation slug identically and so
/// share an anchor — see [`inspector_section_id`].
pub fn inspector_section_slug(title: &str) -> String {
    let mut slug = String::new();
    for ch in title.trim().chars() {
        for lowered in ch.to_lowercase() {
            if lowered.is_alphanumeric() {
                slug.push(lowered);
            } else if !slug.is_empty() && !slug.ends_with('-') {
                slug.push('-');
            }
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "section".to_string()
    } else {
        slug
    }
}

/// Stable [`egui::Id`] for an inspector section (T1901): the anchor
/// for future scroll-to-section, delegating to
/// [`inspector_section_slug`] as
/// `egui::Id::new(format!("inspector.section.{slug}"))`.
///
/// Empty/punctuation-only titles use the slug fallback, i.e.
/// `"inspector.section.section"`. Titles that differ only by case,
/// whitespace, or punctuation map to the same id (by design: the id
/// identifies the section's displayed title, canonically), so this
/// is not a uniqueness registry for duplicate titles.
///
/// Follow-up (not wired): no `CollapsingHeader` in this file passes
/// `.id(inspector_section_id(...))` yet — the headers still rely on
/// egui's automatic ids. A scroll-to-section feature can adopt this
/// id incrementally per section.
pub fn inspector_section_id(title: &str) -> egui::Id {
    egui::Id::new(format!(
        "inspector.section.{}",
        inspector_section_slug(title)
    ))
}

/// Titles of the sections [`render_inspector`] renders, verbatim and
/// in render order (T2106): the tab order a future tabbed inspector
/// would use.
///
/// Derived by reading `render_inspector` top to bottom, following
/// the section helpers it calls:
///
/// 1. `"Timing"` — every kind.
/// 2. `"Speed"` — Video/Audio clips only, via
///    [`render_speed_ramp_section_with_keys`] (mounted T2285; a
///    preset row over the view's model-backed base rate (T2335)
///    plus a preview-only ramp snapshot — see
///    [`ClipPropsView::speed_rate`]).
/// 3. `"Transition"` — Video/Audio clips only, via
///    [`render_transition_snapshot_section`] (mounted T2331; the
///    lib section over a transient state seeded from the view's
///    transition snapshot — see [`ClipPropsView::transition`]).
/// 4. `"Multicam"` — only when the view carries a multicam snapshot
///    (a clip tagged `metadata.multicam`), via
///    [`render_multicam_section`] (mounted T2505; see
///    [`ClipPropsView::multicam`]).
/// 5. `"Transform"` — visual kinds only ([`ClipKind::is_visual`]).
/// 6. `"Crop"` — visual kinds carrying a crop snapshot, via
///    [`render_crop_section`] (mounted T2549; see
///    [`ClipPropsView::crop`]).
/// 7. `"Masking"` — visual kinds carrying a mask snapshot, via
///    [`render_mask_section`] (mounted T2599; see
///    [`ClipPropsView::masks`]).
/// 8. `"Green Screen"` — visual kinds carrying a green-screen
///    snapshot, via [`render_greenscreen_section`] (mounted
///    T2615; see [`ClipPropsView::greenscreen`]).
/// 9. `"Blending"` — visual kinds carrying a blending snapshot,
///    via [`render_blending_section`] (mounted T2624; see
///    [`ClipPropsView::blend`]). The anchor rows ride inside
///    Transform (item 5), not a section of their own.
/// 10. `"Linked"` — only when the view carries a linked-group
///     snapshot (via `show_linked_group`).
/// 11. `"Nested sequence"` — only when the view carries a nested-
///     sequence snapshot (via `show_nested_sequence`).
/// 12. `"Stabilization"` — video clips only ([`ClipKind::is_video`]),
///     via [`render_inspector_section_isolated`]; the standalone
///     [`render_stabilization_section`] uses the same title.
/// 13. `"Warp Stabilizer"` — video kinds carrying a warp
///     snapshot, via [`render_warp_section_with_stabilization_enabled`]
///     (mounted T2689, editable T2710; see [`ClipPropsView::warp`]).
/// 14. `"Audio"` — audio-carrying kinds ([`ClipKind::has_audio`]).
/// 15. `"Loudness"` — audio-carrying kinds carrying a loudness
///     snapshot, via [`render_loudness_section`] (mounted T2582;
///     see [`ClipPropsView::loudness`]).
/// 16. `"Audio effects"` — audio-carrying kinds, via
///     [`render_audio_effects_section`].
/// 17. `"Text"` — text clips only ([`ClipKind::is_text`]).
///
/// Not sections, so excluded: the top-level `"Inspector"` heading
/// and the `"Name"`/`"Kind:"` rows above Timing. Also excluded
/// (mounted in [`render_inspector`] but with no tab entry, the
/// Motion Tracking / HSL-sector precedent — tab count and
/// numbering unchanged): the `"Essential Sound"` section (T2825,
/// between `"Audio"` and `"Loudness"` above; see
/// [`ClipPropsView::audio_type`]). Conditional
/// sections keep their existing `render_inspector` gating; a given
/// clip renders only the subset in rows 1–17 that its kind/snapshots
/// qualify for, in this relative order.
///
/// Pure data (T2106), rendered as the tab bar by
/// [`render_inspector`] since T2396: one selectable label per title
/// above the inspector's single scroll column (see
/// [`ClipPropsView::inspector_tab`]).
pub const INSPECTOR_SECTION_TITLES: &[&str] = &[
    "Timing",
    "Speed",
    "Transition",
    "Multicam",
    "Transform",
    "Crop",
    "Masking",
    "Green Screen",
    "Blending",
    "Linked",
    "Nested sequence",
    "Stabilization",
    "Warp Stabilizer",
    "Audio",
    "Loudness",
    "Audio effects",
    "Text",
];

/// Index (tab) of an inspector section title in
/// [`INSPECTOR_SECTION_TITLES`] (T2106): the exact-match `position`
/// of `title` in the const, so `INSPECTOR_SECTION_TITLES[
/// inspector_section_tab(title)] == title` for every listed title.
///
/// Matching is exact — no trimming, case folding, or slug
/// normalisation (contrast [`inspector_section_slug`]), so
/// `"timing"` or `" Timing"` do not match `"Timing"`. Unknown
/// titles (including `""` and titles of non-`render_inspector`
/// sections) fall back to `0` — the first tab,
/// `"Timing"` — rather than clamping to a sentinel, so callers
/// needing to tell "unknown" apart from `"Timing"` must check
/// membership in [`INSPECTOR_SECTION_TITLES`] themselves.
pub fn inspector_section_tab(title: &str) -> usize {
    INSPECTOR_SECTION_TITLES
        .iter()
        .position(|&known| known == title)
        .unwrap_or(0)
}

/// Number of inspector section titles (tabs) in
/// [`INSPECTOR_SECTION_TITLES`] (T2106): its `len()`, exposed so tab
/// UI / callers need not spell out the slice length.
pub fn inspector_section_count() -> usize {
    INSPECTOR_SECTION_TITLES.len()
}

/// Section titles for a tab index (T2157): the single-element slice
/// `&[INSPECTOR_SECTION_TITLES[tab]]` for `tab < inspector_tab_count()`,
/// and the empty slice for any out-of-bounds `tab`.
///
/// This is the inverse of [`inspector_section_tab`] (T2106) for listed
/// titles: tab index == section index, so for every title in
/// [`INSPECTOR_SECTION_TITLES`],
/// `inspector_sections_for_tab(inspector_section_tab(title)) == [title]`
/// and `inspector_section_tab(inspector_sections_for_tab(tab)[0]) == tab`.
///
/// Single-section tab semantics (honest naming): a tab here is a
/// navigation target naming exactly one section — the tab UI in
/// [`render_inspector`] (T2396) selects tab `tab` to scroll to
/// `INSPECTOR_SECTION_TITLES[tab]` (via `ui.scroll_to_cursor` at the
/// section head; the section anchor helpers
/// [`inspector_section_slug`] / [`inspector_section_id`] remain
/// unwired) — not a filter that groups several sections under one
/// tab. No grouping of titles per tab is invented by this mapping;
/// grouping (if ever wanted) is a separate design decision.
///
/// This fn does not decide which sections are *rendered* for a given
/// clip: that gating stays in [`render_inspector`] (Timing for every
/// kind, Speed and Transition for Video/Audio clips, Multicam when
/// the view carries a multicam snapshot, Transform for
/// visual kinds, Crop, Masking and Green Screen for visual kinds
/// carrying a crop / mask / green-screen snapshot,
/// Linked / Nested sequence when the view carries
/// those snapshots,
/// Stabilization for video, Warp Stabilizer for video kinds
/// carrying a warp snapshot, Audio, Loudness (when the view carries
/// a loudness snapshot) and Audio effects for
/// audio-carrying kinds, Text for text clips). A
/// tab's title may therefore name a section the current clip does not
/// render; the tab UI in [`render_inspector`] reconciles that by
/// disabling those tabs (T2396), and a scroll request for an
/// unrendered section is a no-op there. This fn itself stays pure
/// data only.
///
/// Out-of-bounds tabs (`tab >= inspector_tab_count()`, including
/// `usize::MAX`) yield an empty slice rather than falling back to the
/// first tab: contrast [`inspector_section_tab`], whose unknown-title
/// fallback is `0`. The bounds check runs before any `tab + 1` slice
/// arithmetic, so no out-of-bounds value can overflow or panic.
pub fn inspector_sections_for_tab(tab: usize) -> &'static [&'static str] {
    if tab < INSPECTOR_SECTION_TITLES.len() {
        &INSPECTOR_SECTION_TITLES[tab..tab + 1]
    } else {
        &[]
    }
}

/// Number of tabs (T2157): [`INSPECTOR_SECTION_TITLES`]`len()`, currently
/// `17` (T2615 added `"Green Screen"`, T2689 `"Warp Stabilizer"`) —
/// one tab per section title, so
/// tab index == section index (see [`inspector_sections_for_tab`]).
///
/// Equal to [`inspector_section_count`]() by construction (both read
/// the same const's `len()`, so they cannot drift apart); this name is
/// kept for tab-UI callers that think in tabs rather than section
/// titles. For a future tab bar: valid tab indices are
/// `0..inspector_tab_count()`, and [`inspector_sections_for_tab`] maps
/// each valid index to its single section title.
pub fn inspector_tab_count() -> usize {
    INSPECTOR_SECTION_TITLES.len()
}

/// Clamp a section-tab index into `0..inspector_tab_count()` (T2396):
/// a valid index is kept verbatim, and any out-of-bounds index
/// (e.g. `inspector_tab_count()` or `usize::MAX`) clamps down to the
/// last tab, `inspector_tab_count() - 1` (currently `16`, `"Text"`).
/// Contrast [`inspector_sections_for_tab`], whose out-of-bounds tabs
/// yield an empty slice rather than a fallback tab. The
/// `saturating_sub` keeps the hypothetical empty-titles case at `0`
/// instead of underflowing (with the current non-empty const this
/// is simply `len() - 1`). Used by
/// [`ClipPropsView::sanitize`](ClipPropsView::sanitize) for
/// [`ClipPropsView::inspector_tab`].
pub fn clamp_inspector_tab(tab: usize) -> usize {
    tab.min(inspector_tab_count().saturating_sub(1))
}

/// Whether a one-shot tab-scroll request targets `title` (T2396):
/// `pending` is the tab clicked in the tab bar earlier in the same
/// [`render_inspector`] frame (`Some(tab)`), and this returns `true`
/// exactly when `tab == inspector_section_tab(title)` (T2106). The
/// section head then scrolls itself into view with
/// `ui.scroll_to_cursor(Some(egui::Align::TOP))` — the cursor is at
/// the section head at that point, so this works uniformly for
/// inline sections and for sections rendered by helpers whose
/// `CollapsingHeader` response [`render_inspector`] never sees (the
/// egui 0.29 `Response::scroll_to_me` equivalent for a not-yet-laid
/// out header). The request is frame-local, so manual scrolling is
/// never fought in later frames, and a request naming a section the
/// current clip does not render is simply never matched (no-op).
fn pending_inspector_tab_scroll(pending: Option<usize>, title: &str) -> bool {
    matches!(pending, Some(tab) if tab == inspector_section_tab(title))
}

/// Panic-message extraction for [`render_inspector_section_isolated`]:
/// `Some(message)` for the usual `panic!("literal")` (`&str`) and
/// `panic!("{}", …)` (`String`) payloads; `None` for any other payload
/// type (callers then fall back to the generic label — see
/// `inspector_section_failure_label`).
fn inspector_section_panic_message(
    payload: &Box<dyn std::any::Any + Send>,
) -> Option<String> {
    if let Some(message) = payload.downcast_ref::<&str>() {
        Some((*message).to_string())
    } else if let Some(message) = payload.downcast_ref::<String>() {
        Some(message.clone())
    } else {
        None
    }
}

/// Exact fallback label shown when an isolated section body panics:
/// `"{title} could not be rendered"`, with `": {message}"` appended
/// only when a non-empty panic message was extracted (see
/// `inspector_section_panic_message`); otherwise the generic form
/// stands alone.
fn inspector_section_failure_label(title: &str, message: Option<&str>) -> String {
    match message {
        Some(message) if !message.is_empty() => {
            format!("{title} could not be rendered: {message}")
        }
        _ => format!("{title} could not be rendered"),
    }
}

/// Render one inspector section behind a panic boundary (T1819,
/// AUDIT-INSPECTOR-35): print the section heading, run `body`, and
/// convert a panic in `body` into a fallback label instead of
/// unwinding the whole frame.
///
/// Heading style: every section in this file — the inline Timing /
/// Transform / Audio / Text blocks in [`render_inspector`] and the
/// factored Stabilization / Linked / Nested-sequence / Audio-effects
/// sections — is headed by `egui::CollapsingHeader::new(title)
/// .default_open(true)`; there is no `ui.heading`/`ui.label` section
/// heading to mirror (only the top-level "Inspector" heading). This
/// helper therefore prints `title` exactly that way, so a wired
/// section keeps its usual collapsible heading and is not headed
/// twice; `body` renders only the section's contents (no heading of
/// its own).
///
/// The body runs under
/// `std::panic::catch_unwind(AssertUnwindSafe(|| body(ui)))` — the
/// standard pattern for asserting a closure that captures `&mut Ui`
/// is unwind-safe for this purpose: the closure runs to completion
/// or unwinds straight back to the `catch_unwind` here, inside the
/// (already-painted) collapsing header, so egui's own header-widget
/// bookkeeping still finishes normally. On `Err`, the extracted
/// panic message (`&str`/`String` payloads) is shown via the
/// `"{title} could not be rendered"` label (plus `": {message}"`
/// when a non-empty message was extracted) and the helper returns
/// `false`; on `Ok` it returns `true`. If the user has collapsed the
/// section the body does not run at all and the helper returns
/// `true` (no failure to report).
///
/// Caveats: this isolates the *render* path only, not state — a
/// panicking body may already have mutated whatever it captured
/// before panicking, and any widgets it emitted before the panic
/// stand. The `ui` state after a panic is best-effort (egui
/// tolerates continuing the frame; layout for the remainder of the
/// section is skipped) — callers must not assume the section
/// rendered completely. The default panic hook still prints the
/// panic to stderr; `catch_unwind` only stops the unwind.
/// [`render_inspector`] wires only the Stabilization section through
/// this helper for now (proof wiring, T1819); other sections can
/// adopt it incrementally the same way.
pub fn render_inspector_section_isolated(
    ui: &mut egui::Ui,
    title: &str,
    body: impl FnOnce(&mut egui::Ui),
) -> bool {
    let rendered_ok = std::cell::Cell::new(true);
    let _ = egui::CollapsingHeader::new(title)
        .default_open(true)
        .show(ui, |ui| {
            if let Err(payload) =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(ui)))
            {
                rendered_ok.set(false);
                let message = inspector_section_panic_message(&payload);
                ui.label(inspector_section_failure_label(
                    title,
                    message.as_deref(),
                ));
            }
        });
    rendered_ok.get()
}

/// Render the stabilization section into an existing `ui`.
///
/// Shows the `enabled` toggle and the `smoothness` slider (in `0..=1`,
/// displayed as a percentage, inert while disabled) bound to
/// `stabilization`, which is sanitized first. This section itself
/// runs no analysis or processing: editing the controls mutates view
/// state only (persistence is the `apply_to_model_clip` write-back),
/// preview doesn't apply stabilization — export does when enabled
/// (vidstab detect + transform; see
/// [`STABILIZATION_UNAVAILABLE_NOTE`]). The section always shows
/// that note and, under the controls, the small muted
/// [`stabilization_stub_notice`] label — there is deliberately no
/// "Analyse" button, progress, or applied-result affordance here,
/// since analysis happens at export, not interactively. Nothing here
/// (the render section itself) is read from or written to
/// `model::Clip::stabilization`; this section does
/// not call the bridge — seeding happens in `from_model_clip*` via
/// [`stabilization_from_model`] (T2048) and persistence goes through
/// `apply_to_model_clip`'s [`stabilization_to_model`] write-back
/// (T2057; see [`StabilizationState`]).
///
/// The controls themselves live in `show_stabilization_controls` so
/// [`render_inspector`] can run them through
/// [`render_inspector_section_isolated`] (T1819) without a second
/// "Stabilization" heading; standalone callers keep using this fn.
pub fn render_stabilization_section(
    ui: &mut egui::Ui,
    stabilization: &mut StabilizationState,
) {
    stabilization.sanitize();

    let _ = egui::CollapsingHeader::new("Stabilization")
        .default_open(true)
        .show(ui, |ui| {
            show_stabilization_controls(ui, stabilization);
        });
}

/// Stabilization controls without the section heading (factored out
/// of [`render_stabilization_section`] for the T1819 isolated wiring
/// in [`render_inspector`], whose helper supplies the heading):
/// the `enabled` toggle, the `smoothness` slider, and the
/// preview/export notes (see [`stabilization_stub_notice`] /
/// [`STABILIZATION_UNAVAILABLE_NOTE`]). Sanitizes first (idempotent,
/// so the extra sanitize in `render_stabilization_section` above is
/// harmless).
fn show_stabilization_controls(
    ui: &mut egui::Ui,
    stabilization: &mut StabilizationState,
) {
    stabilization.sanitize();

    ui.checkbox(&mut stabilization.enabled, "Enabled");
    ui.add_enabled(
        stabilization.enabled,
        Slider::new(
            &mut stabilization.smoothness,
            MIN_SMOOTHNESS..=MAX_SMOOTHNESS,
        )
        .text("Smoothness")
        .clamping(egui::SliderClamping::Always)
        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
    );
    ui.label(egui::RichText::new(stabilization_stub_notice()).small().weak());
    ui.label(STABILIZATION_UNAVAILABLE_NOTE);
}

/// Warp Result choice (T2689): web `WarpResult`
/// (`packages/core/src/video/stabilization/warp/types.ts:8`).
/// `NoMotion` keeps the camera's intended move (the smoothness
/// slider is hidden by web in that mode).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarpResultKind {
    /// `"smoothMotion"` — Smooth Motion (web default).
    SmoothMotion,
    /// `"noMotion"` — No Motion.
    NoMotion,
}

impl Default for WarpResultKind {
    fn default() -> Self {
        Self::SmoothMotion
    }
}

impl WarpResultKind {
    /// Every result, in web `WARP_RESULTS` order (T2710: the
    /// Result combo box).
    pub const ALL: &'static [Self; 2] = &[Self::SmoothMotion, Self::NoMotion];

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

    /// The stored web spelling (`WarpSettings.result`).
    pub fn web_str(self) -> &'static str {
        match self {
            Self::SmoothMotion => "smoothMotion",
            Self::NoMotion => "noMotion",
        }
    }

    /// Display label (web `WARP_RESULT_LABELS` verbatim).
    pub fn label(self) -> &'static str {
        match self {
            Self::SmoothMotion => "Smooth Motion",
            Self::NoMotion => "No Motion",
        }
    }
}

/// Warp Method choice (T2689): web `WarpMethod`
/// (`types.ts:9`) — which components of the measured per-frame
/// motion the correction applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarpMethodKind {
    /// `"position"` — Position.
    Position,
    /// `"positionScaleRotation"` — Position, Scale, Rotation
    /// (web default).
    PositionScaleRotation,
    /// `"perspective"` — Perspective.
    Perspective,
}

impl Default for WarpMethodKind {
    fn default() -> Self {
        Self::PositionScaleRotation
    }
}

impl WarpMethodKind {
    /// Every method, in web `WARP_METHODS` order (T2710: the
    /// Method combo box).
    pub const ALL: &'static [Self; 3] = &[
        Self::Position,
        Self::PositionScaleRotation,
        Self::Perspective,
    ];

    /// Read a stored web spelling; unknown spellings are `None`.
    pub fn from_web_str(value: &str) -> Option<Self> {
        match value {
            "position" => Some(Self::Position),
            "positionScaleRotation" => Some(Self::PositionScaleRotation),
            "perspective" => Some(Self::Perspective),
            _ => None,
        }
    }

    /// The stored web spelling (`WarpSettings.method`).
    pub fn web_str(self) -> &'static str {
        match self {
            Self::Position => "position",
            Self::PositionScaleRotation => "positionScaleRotation",
            Self::Perspective => "perspective",
        }
    }

    /// Display label (web `WARP_METHOD_LABELS` verbatim).
    pub fn label(self) -> &'static str {
        match self {
            Self::Position => "Position",
            Self::PositionScaleRotation => "Position, Scale, Rotation",
            Self::Perspective => "Perspective",
        }
    }
}

/// Warp Framing choice (T2689): web `WarpFraming`
/// (`types.ts:10`) — what happens to the borders the correction
/// uncovers. The two crop framings are the ones web shows the
/// Crop Less / Smooth More slider for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarpFramingKind {
    /// `"stabilizeOnly"` — Stabilize Only.
    StabilizeOnly,
    /// `"stabilizeCrop"` — Stabilize, Crop.
    StabilizeCrop,
    /// `"stabilizeCropAutoScale"` — Stabilize, Crop,
    /// Auto-scale (web default).
    StabilizeCropAutoScale,
    /// `"synthesizeEdges"` — Stabilize, Synthesize Edges.
    SynthesizeEdges,
}

impl Default for WarpFramingKind {
    fn default() -> Self {
        Self::StabilizeCropAutoScale
    }
}

impl WarpFramingKind {
    /// Every framing, in web `WARP_FRAMINGS` order (T2710: the
    /// Framing combo box).
    pub const ALL: &'static [Self; 4] = &[
        Self::StabilizeOnly,
        Self::StabilizeCrop,
        Self::StabilizeCropAutoScale,
        Self::SynthesizeEdges,
    ];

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

    /// The stored web spelling (`WarpSettings.framing`).
    pub fn web_str(self) -> &'static str {
        match self {
            Self::StabilizeOnly => "stabilizeOnly",
            Self::StabilizeCrop => "stabilizeCrop",
            Self::StabilizeCropAutoScale => "stabilizeCropAutoScale",
            Self::SynthesizeEdges => "synthesizeEdges",
        }
    }

    /// Display label (web `WARP_FRAMING_LABELS` verbatim).
    pub fn label(self) -> &'static str {
        match self {
            Self::StabilizeOnly => "Stabilize Only",
            Self::StabilizeCrop => "Stabilize, Crop",
            Self::StabilizeCropAutoScale => "Stabilize, Crop, Auto-scale",
            Self::SynthesizeEdges => "Stabilize, Synthesize Edges",
        }
    }

    /// Whether this is a crop framing (web `cropping` in
    /// `StabilizationSection.tsx:67`): the framings for which
    /// the Crop Less / Smooth More percent applies.
    pub fn is_cropping(self) -> bool {
        matches!(self, Self::StabilizeCrop | Self::StabilizeCropAutoScale)
    }
}

/// Rolling-shutter ripple mode (T2689): web
/// `RollingShutterMode` (`types.ts:11`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RollingShutterKind {
    /// `"off"` — Off (web default).
    Off,
    /// `"automatic"` — Automatic Reduction.
    Automatic,
    /// `"enhanced"` — Enhanced Reduction.
    Enhanced,
}

impl Default for RollingShutterKind {
    fn default() -> Self {
        Self::Off
    }
}

impl RollingShutterKind {
    /// Every rolling-shutter mode, in web `ROLLING_SHUTTER_MODES`
    /// order (T2710: the Rolling Shutter Ripple combo box).
    pub const ALL: &'static [Self; 3] = &[Self::Off, Self::Automatic, Self::Enhanced];

    /// Read a stored web spelling; unknown spellings are `None`.
    pub fn from_web_str(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "automatic" => Some(Self::Automatic),
            "enhanced" => Some(Self::Enhanced),
            _ => None,
        }
    }

    /// The stored web spelling (`WarpSettings.rollingShutter`).
    pub fn web_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Automatic => "automatic",
            Self::Enhanced => "enhanced",
        }
    }

    /// Display label (web `ROLLING_SHUTTER_LABELS` verbatim).
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Automatic => "Automatic Reduction",
            Self::Enhanced => "Enhanced Reduction",
        }
    }
}

/// Warp analysis readout (T2689): the setting-independent half
/// of the web Warp Stabilizer — the measured camera motion of
/// the clip's range (`WarpAnalysis`, web `types.ts:66-79`).
/// Only counts/scalars are carried into the view; the motion
/// array itself (8 values per analysed frame) stays in the
/// opaque model value and is never copied here. Stored on
/// [`WarpProps::analysis`].
#[derive(Clone, Debug, PartialEq)]
pub struct WarpAnalysisProps {
    /// Stored analysis `version` (web-current:
    /// [`WARP_ANALYSIS_VERSION`]); `0` when absent/unreadable.
    pub version: u64,
    /// Analysed frames per second of source time; `0.0` when
    /// absent/non-finite.
    pub fps: f64,
    /// Source time of analysed frame 0 (seconds).
    pub start_time: f64,
    /// Stored `frameCount`; `0` when absent/unreadable.
    pub frame_count: u64,
    /// Analysis picture width (px the motion values are in).
    pub width: f64,
    /// Analysis picture height.
    pub height: f64,
    /// Number of values in the stored `motion` array (a valid
    /// analysis holds `frame_count * `[`WARP_FRAME_STRIDE`]).
    pub motion_value_count: usize,
    /// Mean alignment confidence `0..=1` when stored as a finite
    /// number, else `None` (never invented).
    pub confidence: Option<f64>,
    /// Web-shape verdict computed at parse time by
    /// [`warp_analysis_is_valid`] (the web `isWarpAnalysis`
    /// mirror). Sanitize deliberately does not recompute it.
    pub valid: bool,
}

impl WarpAnalysisProps {
    /// Motion points (analysed frames) implied by the stored
    /// motion array length: `motion_value_count /
    /// `[`WARP_FRAME_STRIDE`] (integer division — a ragged
    /// stored length reads down, never up).
    pub fn derived_motion_frames(&self) -> usize {
        self.motion_value_count / WARP_FRAME_STRIDE
    }

    /// Sanitize in place (see [`sanitize_warp_analysis`]).
    pub fn sanitize(&mut self) {
        sanitize_warp_analysis(self);
    }
}

/// Warp Stabilizer snapshot for the Warp Stabilizer section
/// (T2689, migration 3.5.5 PARTIAL): one clip's web warp
/// settings plus its analysis readout, an editable view clone
/// of the opaque nested keys inside `Clip.stabilization`
/// (`stabilization.warp` / `stabilization.warpAnalysis`). See
/// [`ClipPropsView::warp`] for the seeding verdict (no typed
/// carrier exists) and the app-boundary apply seam (T2710) —
/// this struct writes nothing to the model itself.
#[derive(Clone, Debug, PartialEq)]
pub struct WarpProps {
    /// Result mode (model `warp.result`).
    pub result: WarpResultKind,
    /// Smoothness percent, `0..=100` (model `warp.smoothness`;
    /// Smooth Motion only on web). NOT the legacy top-level
    /// stabilization `strength` / [`StabilizationState`]
    /// smoothness — a different, unrelated field that happens
    /// to share the word (web `types.ts:38-39`).
    pub smoothness: f32,
    /// Method (model `warp.method`).
    pub method: WarpMethodKind,
    /// Framing (model `warp.framing`).
    pub framing: WarpFramingKind,
    /// Rolling-shutter ripple mode (model
    /// `warp.rollingShutter`).
    pub rolling_shutter: RollingShutterKind,
    /// Crop Less / Smooth More percent, `0..=100` (model
    /// `warp.cropLessSmoothMore`; crop framings only on web).
    pub crop_less_smooth_more: f32,
    /// Whether a `warp` settings object was actually stored
    /// (`true`) or the settings above are the web defaults read
    /// for an absent/non-object value (`false`). The readout
    /// distinguishes the two; the differ treats them as
    /// different (absent vs an explicitly stored object).
    pub settings_present: bool,
    /// Analysis readout when a `warpAnalysis` object is stored,
    /// else `None` — never a mesh/grid: the web analysis is
    /// per-frame motion values, of which only counts are read
    /// out here.
    pub analysis: Option<WarpAnalysisProps>,
    /// Whether the snapshot was seeded from the clip's stored
    /// stabilization value (`true` — `from_model_clip*` always
    /// seeds `true`, see [`warp_props_from_model_clip`]) or is
    /// an unseeded placeholder (`false`, the [`Default`]). The
    /// section shows an honest unavailable note and no readout
    /// while `false`, and [`warp_props_differ_from_model`]
    /// never reports a diff for one (the mask/blend unresolved
    /// rule).
    pub resolved: bool,
}

impl Default for WarpProps {
    /// The unresolved placeholder: web default settings, no
    /// stored settings, no analysis, not seeded.
    fn default() -> Self {
        Self {
            result: WarpResultKind::default(),
            smoothness: DEFAULT_WARP_PERCENT,
            method: WarpMethodKind::default(),
            framing: WarpFramingKind::default(),
            rolling_shutter: RollingShutterKind::default(),
            crop_less_smooth_more: DEFAULT_WARP_PERCENT,
            settings_present: false,
            analysis: None,
            resolved: false,
        }
    }
}

impl WarpProps {
    /// Sanitize in place (see [`sanitize_warp_props`]).
    pub fn sanitize(&mut self) {
        sanitize_warp_props(self);
    }

    /// Whether the framing is a crop framing (web `cropping`):
    /// the framings for which Crop Less / Smooth More applies.
    pub fn is_cropping(&self) -> bool {
        self.framing.is_cropping()
    }

    /// The settings as a stored web `warp` value (web shape,
    /// `WarpSettings` in `types.ts:36-45`): the editable slice's
    /// write seam (T2710), gated on
    /// [`warp_props_differ_from_model`] and merged into the
    /// stored stabilization value by
    /// [`merge_warp_into_stabilization_value`] at the app
    /// boundary. Pure conversion on a sanitized copy. The
    /// analysis is NOT part of this value — web keeps it as the
    /// sibling `warpAnalysis` key, read out separately in
    /// [`WarpProps::analysis`] and preserved untouched by the
    /// merge.
    pub fn to_model_warp_value(&self) -> serde_json::Value {
        let mut clean = self.clone();
        clean.sanitize();
        serde_json::json!({
            "result": clean.result.web_str(),
            "smoothness": f64::from(clean.smoothness),
            "method": clean.method.web_str(),
            "framing": clean.framing.web_str(),
            "rollingShutter": clean.rolling_shutter.web_str(),
            "cropLessSmoothMore": f64::from(clean.crop_less_smooth_more),
        })
    }
}

/// Clamp a warp percent into `0..=100` (T2689 — the web
/// `clampPercent` slider range): finite input saturates at the
/// bounds (`-0.0` normalises to `0.0`); non-finite input falls
/// back to [`DEFAULT_WARP_PERCENT`] (the web fallback argument
/// for both smoothness and cropLessSmoothMore defaults).
pub fn clamp_warp_percent(value: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(MIN_WARP_PERCENT, MAX_WARP_PERCENT);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    } else {
        DEFAULT_WARP_PERCENT
    }
}

/// Sanitize a [`WarpAnalysisProps`] readout in place (T2689):
/// fps / start time / width / height keep finite values verbatim
/// (`-0.0` normalises to `0.0`) and zero non-finite ones;
/// confidence clamps into `0..=1` or drops to `None` when
/// non-finite. `version` / `frame_count` / `motion_value_count`
/// and the parse-time [`valid`](WarpAnalysisProps::valid)
/// verdict are left untouched. Pure.
pub fn sanitize_warp_analysis(analysis: &mut WarpAnalysisProps) {
    let scalar = |value: f64| -> f64 {
        if value.is_finite() {
            if value == 0.0 {
                0.0
            } else {
                value
            }
        } else {
            0.0
        }
    };
    analysis.fps = scalar(analysis.fps);
    analysis.start_time = scalar(analysis.start_time);
    analysis.width = scalar(analysis.width);
    analysis.height = scalar(analysis.height);
    analysis.confidence = match analysis.confidence {
        Some(value) if value.is_finite() => Some(value.clamp(0.0, 1.0)),
        _ => None,
    };
}

/// Sanitize a [`WarpProps`] snapshot in place (T2689): both
/// percents go through [`clamp_warp_percent`]; the analysis
/// readout (when present) goes through
/// [`sanitize_warp_analysis`]; the enum fields need no repair
/// and [`resolved`](WarpProps::resolved) /
/// [`settings_present`](WarpProps::settings_present) are left
/// untouched. Pure.
pub fn sanitize_warp_props(props: &mut WarpProps) {
    props.smoothness = clamp_warp_percent(props.smoothness);
    props.crop_less_smooth_more = clamp_warp_percent(props.crop_less_smooth_more);
    if let Some(analysis) = props.analysis.as_mut() {
        sanitize_warp_analysis(analysis);
    }
}

/// Whether a stored value is a structurally valid web warp
/// analysis (T2689) — a mirror of web `isWarpAnalysis`
/// (`types.ts:104-119`): an object with `version ==
/// `[`WARP_ANALYSIS_VERSION`]`, finite `fps > 0`, finite
/// `startTime`, integer `frameCount >= 1`, finite
/// `width`/`height > 0`, and a `motion` array of exactly
/// `frameCount * `[`WARP_FRAME_STRIDE`] finite numbers. Pure.
pub fn warp_analysis_is_valid(value: &serde_json::Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let finite = |key: &str| {
        object
            .get(key)
            .and_then(serde_json::Value::as_f64)
            .filter(|number| number.is_finite())
    };
    let version_ok = finite("version")
        .map(|v| v == WARP_ANALYSIS_VERSION as f64)
        .unwrap_or(false);
    let fps_ok = finite("fps").map(|v| v > 0.0).unwrap_or(false);
    let start_ok = finite("startTime").is_some();
    let frame_count = match finite("frameCount") {
        Some(v) if v.fract() == 0.0 && v >= 1.0 => v as usize,
        _ => return false,
    };
    let width_ok = finite("width").map(|v| v > 0.0).unwrap_or(false);
    let height_ok = finite("height").map(|v| v > 0.0).unwrap_or(false);
    let motion_ok = match object.get("motion").and_then(serde_json::Value::as_array) {
        Some(motion) => {
            frame_count
                .checked_mul(WARP_FRAME_STRIDE)
                .map(|expected| {
                    expected == motion.len()
                        && motion
                            .iter()
                            .all(|v| v.as_f64().map(|n| n.is_finite()).unwrap_or(false))
                })
                .unwrap_or(false)
        }
        None => false,
    };
    version_ok && fps_ok && start_ok && width_ok && height_ok && motion_ok
}

/// Read one stored warp percent leniently (T2689): a finite
/// number clamps in `f64` first (so a huge stored value
/// saturates instead of overflowing the `f32` cast), then
/// casts; absent/non-number/non-finite reads as
/// [`DEFAULT_WARP_PERCENT`] (web `clampPercent` with the
/// `DEFAULT_WARP_SETTINGS` fallback). Pure helper for the
/// seeding read below.
fn warp_percent_from_model_value(value: Option<&serde_json::Value>) -> f32 {
    match value.and_then(serde_json::Value::as_f64) {
        Some(v) if v.is_finite() => {
            let clamped = v.clamp(f64::from(MIN_WARP_PERCENT), f64::from(MAX_WARP_PERCENT));
            let percent = clamped as f32;
            if percent == 0.0 {
                0.0
            } else {
                percent
            }
        }
        _ => DEFAULT_WARP_PERCENT,
    }
}

/// Read a stored warp analysis object into a sanitized
/// [`WarpAnalysisProps`] readout (T2689): scalar fields are
/// lenient (absent/non-number reads as `0`; a fractional stored
/// count truncates for the readout), confidence keeps only a
/// finite number clamped into `0..=1`, `motion_value_count` is
/// the stored `motion` array length (`0` when absent/not an
/// array — the array contents are never copied), and `valid`
/// carries the strict web verdict from
/// [`warp_analysis_is_valid`]. Pure: reads `value` only.
pub fn warp_analysis_from_value(value: &serde_json::Value) -> WarpAnalysisProps {
    let count = |key: &str| -> u64 {
        let raw = value.get(key);
        match raw.and_then(serde_json::Value::as_u64) {
            Some(v) => v,
            None => match raw.and_then(serde_json::Value::as_f64) {
                Some(v) if v.is_finite() && v >= 0.0 => v as u64,
                _ => 0,
            },
        }
    };
    let scalar = |key: &str| -> f64 {
        value
            .get(key)
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0)
    };
    let mut analysis = WarpAnalysisProps {
        version: count("version"),
        fps: scalar("fps"),
        start_time: scalar("startTime"),
        frame_count: count("frameCount"),
        width: scalar("width"),
        height: scalar("height"),
        motion_value_count: value
            .get("motion")
            .and_then(serde_json::Value::as_array)
            .map(|motion| motion.len())
            .unwrap_or(0),
        confidence: value.get("confidence").and_then(serde_json::Value::as_f64).and_then(|v| {
            if v.is_finite() {
                Some(v.clamp(0.0, 1.0))
            } else {
                None
            }
        }),
        valid: warp_analysis_is_valid(value),
    };
    sanitize_warp_analysis(&mut analysis);
    analysis
}

/// Warp snapshot from a stored stabilization value (T2689) —
/// the value-level seeding read: `value` is the opaque
/// `Clip.stabilization` object (or `None`/anything else, which
/// reads as the resolved defaults with no stored settings and
/// no analysis). A `warp` object normalizes per web
/// `normalizeWarpSettings` (unknown/absent enum spellings ->
/// that field's web default; percents via
/// [`warp_percent_from_model_value`]) and sets
/// [`settings_present`](WarpProps::settings_present); a
/// `warpAnalysis` object reads out via
/// [`warp_analysis_from_value`] (a non-object value carries no
/// analysis readout). Always resolved. Pure: reads `value`
/// only.
pub fn warp_props_from_model_value(value: Option<&serde_json::Value>) -> WarpProps {
    let object = value.and_then(serde_json::Value::as_object);
    let stored = object.and_then(|object| object.get("warp"));
    let settings_present = stored.map(|v| v.is_object()).unwrap_or(false);
    let field = |key: &str| stored.and_then(|stored| stored.get(key));
    let enum_field = |key: &str| field(key).and_then(serde_json::Value::as_str);
    let mut props = WarpProps {
        result: enum_field("result")
            .and_then(WarpResultKind::from_web_str)
            .unwrap_or_default(),
        smoothness: warp_percent_from_model_value(field("smoothness")),
        method: enum_field("method")
            .and_then(WarpMethodKind::from_web_str)
            .unwrap_or_default(),
        framing: enum_field("framing")
            .and_then(WarpFramingKind::from_web_str)
            .unwrap_or_default(),
        rolling_shutter: enum_field("rollingShutter")
            .and_then(RollingShutterKind::from_web_str)
            .unwrap_or_default(),
        crop_less_smooth_more: warp_percent_from_model_value(field("cropLessSmoothMore")),
        settings_present,
        analysis: object
            .and_then(|object| object.get("warpAnalysis"))
            .filter(|analysis| analysis.is_object())
            .map(warp_analysis_from_value),
        resolved: true,
    };
    props.sanitize();
    props
}

/// Resolved warp snapshot from a model clip (T2689) — the
/// seeding entry point for `from_model_clip*` (and any host
/// re-seed): always `Some`, [`resolved`](WarpProps::resolved)
/// `true`, parsed from the clip's opaque stabilization value
/// via [`warp_props_from_model_value`] (the warp data is
/// clip-local there — no project/app-host resolution is
/// needed, and no typed carrier exists to read instead).
/// Pure: reads `clip` only.
pub fn warp_props_from_model_clip(clip: &model::Clip) -> Option<WarpProps> {
    Some(warp_props_from_model_value(clip.stabilization.as_ref()))
}

/// Whether a warp snapshot differs from the warp data stored
/// on the model clip (T2689) — the editable slice's apply-time
/// diff seam (the crop/blend differs are the precedents; T2710
/// editors mutate the snapshot): `true` when the sanitized
/// snapshot differs from the snapshot seeded by
/// [`warp_props_from_model_clip`] — including
/// [`settings_present`](WarpProps::settings_present), so a
/// stored settings object that happens to hold exactly the
/// web defaults still differs from an absent one (writing it
/// would materialize the object). Always `false` for
/// unresolved snapshots: there is no seeded model data to
/// persist, so an unseeded placeholder never writes. Callers
/// gate the write on this and persist a diff via
/// [`merge_warp_into_stabilization_value`]. Pure: reads both
/// inputs only.
pub fn warp_props_differ_from_model(props: &WarpProps, clip: &model::Clip) -> bool {
    if !props.resolved {
        return false;
    }
    let mut view_copy = props.clone();
    sanitize_warp_props(&mut view_copy);
    let seeded = warp_props_from_model_clip(clip).expect("warp seed is always Some");
    view_copy != seeded
}

/// Whether the Warp Stabilizer editors may be interacted with
/// (T2710) — the web enable semantics of
/// `StabilizationSection.tsx` (`enabled = Boolean(
/// stabilization?.enabled && analysed)`, where `analysed` is a
/// stored `warpAnalysis` passing `isWarpAnalysis`): `true` only
/// for a resolved snapshot with stored settings
/// ([`settings_present`](WarpProps::settings_present)), a valid
/// analysis readout ([`valid`](WarpAnalysisProps::valid)), and
/// the legacy stabilization toggle on. [`render_inspector`]
/// passes the view's `stabilization.enabled` (the same stored
/// `stabilization.enabled` key the web toggle writes); the
/// standalone [`render_warp_section`] assumes it on. Pure:
/// reads `props` only.
pub fn warp_editors_enabled(props: &WarpProps, stabilization_enabled: bool) -> bool {
    props.resolved
        && props.settings_present
        && stabilization_enabled
        && props
            .analysis
            .as_ref()
            .map(|analysis| analysis.valid)
            .unwrap_or(false)
}

/// Merge a warp snapshot's settings into a stored stabilization
/// value under its nested `warp` key (T2710), preserving every
/// other key — the legacy subset (`enabled`, `strength`,
/// `cropMode`), the sibling `warpAnalysis`, and any unknown
/// key — untouched (the [`stabilization_to_model_value`] merge
/// shape, for the nested key): an object `existing` is cloned
/// and only `warp` is overwritten with
/// [`WarpProps::to_model_warp_value`]; an absent or non-object
/// `existing` (string, array, number, bool, `null`) starts from
/// an empty object `{}`, so the result is exactly
/// `{"warp": …}` and nothing from the garbage value survives.
/// The analysis is never read or rewritten here. Callers gate
/// on [`warp_props_differ_from_model`] (an unresolved snapshot
/// never differs, so a placeholder never materializes settings
/// through this fn). Pure: `existing` is borrowed, not mutated.
pub fn merge_warp_into_stabilization_value(
    existing: Option<&serde_json::Value>,
    warp: &WarpProps,
) -> serde_json::Value {
    let mut object = match existing.and_then(serde_json::Value::as_object) {
        Some(object) => object.clone(),
        None => serde_json::Map::new(),
    };
    object.insert("warp".to_string(), warp.to_model_warp_value());
    serde_json::Value::Object(object)
}

/// One-line readout summary of a warp snapshot (T2689): the
/// normalized settings (result, smoothness — Smooth Motion
/// only, web parity — method, framing, crop-less-smooth-more
/// for crop framings, rolling shutter), whether a settings
/// object was stored, and the analysis counts — frames,
/// motion values with their implied motion points
/// (`frames × `[`WARP_FRAME_STRIDE`]), fps, and confidence, or
/// the honest no-analysis / invalid-analysis labels. Pure:
/// reads `props` only (callers sanitize first; the section
/// does).
pub fn warp_props_summary(props: &WarpProps) -> String {
    let mut summary = format!(
        "{} · {} · {}",
        props.result.label(),
        props.method.label(),
        props.framing.label(),
    );
    if props.result == WarpResultKind::SmoothMotion {
        summary.push_str(&format!(" · smoothness {:.0}%", props.smoothness));
    }
    if props.is_cropping() {
        summary.push_str(&format!(
            " · crop less / smooth more {:.0}%",
            props.crop_less_smooth_more
        ));
    }
    summary.push_str(&format!(
        " · rolling shutter {} · {}",
        props.rolling_shutter.label(),
        if props.settings_present {
            "stored settings"
        } else {
            "default settings (none stored)"
        },
    ));
    match &props.analysis {
        None => summary.push_str(&format!(" · {WARP_NO_ANALYSIS_LABEL}")),
        Some(analysis) => {
            let points = analysis.derived_motion_frames();
            let fps = if analysis.fps.fract() == 0.0 {
                format!("{:.0}", analysis.fps)
            } else {
                format!("{:.2}", analysis.fps)
            };
            if analysis.valid {
                summary.push_str(&format!(
                    " · {} frames · {} motion values ({} points) · {fps} fps",
                    analysis.frame_count, analysis.motion_value_count, points,
                ));
                if let Some(confidence) = analysis.confidence {
                    summary.push_str(&format!(" · confidence {:.0}%", confidence * 100.0));
                }
            } else {
                summary.push_str(&format!(
                    " · {WARP_ANALYSIS_INVALID_LABEL} (version {}, {} motion values)",
                    analysis.version, analysis.motion_value_count,
                ));
            }
        }
    }
    summary
}

/// Render the Warp Stabilizer section (T2689, migration 3.5.5
/// PARTIAL; editable T2710): a "Warp Stabilizer" collapsing
/// section over a [`WarpProps`] snapshot, sanitized first. The
/// web settings are editors mutating only the snapshot (see
/// [`ClipPropsView::warp`]): Result / Method / Framing /
/// Rolling Shutter Ripple combo boxes, a Smoothness
/// `DragValue` (`0..=100`, Smooth Motion only) and a Crop Less
/// / Smooth More `DragValue` (`0..=100`, crop framings only) —
/// web parity with `StabilizationSection.tsx`, whose fieldset
/// it mirrors. The stored per-frame motion stays a measurement
/// readout (analysis counts below), not an editable mesh.
/// Neither preview nor export consumes a warp setting natively,
/// and persistence is the app host's apply-time merge (see
/// [`WARP_APPLY_NOTE`]).
///
/// This standalone form has no legacy stabilization state to
/// read, so it assumes the stabilization toggle on and gates
/// the editors on stored settings + a valid analysis only (see
/// [`warp_editors_enabled`]); [`render_inspector`] calls
/// [`render_warp_section_with_stabilization_enabled`] with the
/// view's toggle for video kinds carrying a snapshot, after
/// Stabilization.
pub fn render_warp_section(ui: &mut egui::Ui, props: &mut WarpProps) {
    render_warp_section_with_stabilization_enabled(ui, props, true);
}

/// Render the Warp Stabilizer section with the clip's legacy
/// stabilization toggle (T2710): the form [`render_inspector`]
/// uses, passing the view's `stabilization.enabled` — the same
/// stored `stabilization.enabled` key web's Warp Stabilizer
/// toggle writes — so the editors enable exactly per web
/// (`stabilization.enabled && analysed`, plus stored settings;
/// see [`warp_editors_enabled`]). Sanitizes first; the section
/// body is [`show_warp_controls`].
pub fn render_warp_section_with_stabilization_enabled(
    ui: &mut egui::Ui,
    props: &mut WarpProps,
    stabilization_enabled: bool,
) {
    sanitize_warp_props(props);
    let _ = egui::CollapsingHeader::new("Warp Stabilizer")
        .default_open(true)
        .show(ui, |ui| {
            show_warp_controls(ui, props, stabilization_enabled);
        });
}

/// Warp controls without the section heading (factored out of
/// [`render_warp_section`] like the crop/blend controls): the
/// settings editors, the analysis readout, and
/// [`WARP_APPLY_NOTE`]. Sanitizes first (idempotent) and after
/// each editor row. The editors render inside an
/// enabled-scoped block: interactive only while
/// [`warp_editors_enabled`] holds for `stabilization_enabled`,
/// greyed (values still readable) otherwise, with
/// [`WARP_EDITORS_DISABLED_NOTE`] explaining the gate.
fn show_warp_controls(
    ui: &mut egui::Ui,
    props: &mut WarpProps,
    stabilization_enabled: bool,
) {
    sanitize_warp_props(props);
    if !props.resolved {
        ui.label(
            egui::RichText::new(
                "Warp Stabilizer unavailable — no warp settings were seeded for this clip",
            )
            .small()
            .weak(),
        );
        ui.label(egui::RichText::new(WARP_APPLY_NOTE).small().weak());
        return;
    }
    let editors_enabled = warp_editors_enabled(props, stabilization_enabled);
    ui.add_enabled_ui(editors_enabled, |ui| {
        // Result combo box (web `Choice` shape): every web
        // result by its label; selection assigns the enum
        // directly (invalid states are unrepresentable).
        egui::ComboBox::from_label("Result")
            .selected_text(props.result.label())
            .show_ui(ui, |ui| {
                for result in WarpResultKind::ALL {
                    ui.selectable_value(&mut props.result, *result, result.label());
                }
            });
        sanitize_warp_props(props);
        // Smoothness percent (web parity): a `0..=100`
        // DragValue offered only for Smooth Motion.
        if props.result == WarpResultKind::SmoothMotion {
            ui.horizontal(|ui| {
                ui.label("Smoothness");
                ui.add(
                    DragValue::new(&mut props.smoothness)
                        .range(MIN_WARP_PERCENT..=MAX_WARP_PERCENT)
                        .speed(1.0)
                        .suffix("%"),
                );
            });
            sanitize_warp_props(props);
        }
        egui::ComboBox::from_label("Method")
            .selected_text(props.method.label())
            .show_ui(ui, |ui| {
                for method in WarpMethodKind::ALL {
                    ui.selectable_value(&mut props.method, *method, method.label());
                }
            });
        sanitize_warp_props(props);
        egui::ComboBox::from_label("Framing")
            .selected_text(props.framing.label())
            .show_ui(ui, |ui| {
                for framing in WarpFramingKind::ALL {
                    ui.selectable_value(&mut props.framing, *framing, framing.label());
                }
            });
        sanitize_warp_props(props);
        // Crop Less / Smooth More percent (web parity): a
        // `0..=100` DragValue offered only for crop framings.
        if props.is_cropping() {
            ui.horizontal(|ui| {
                ui.label("Crop Less / Smooth More");
                ui.add(
                    DragValue::new(&mut props.crop_less_smooth_more)
                        .range(MIN_WARP_PERCENT..=MAX_WARP_PERCENT)
                        .speed(1.0)
                        .suffix("%"),
                );
            });
            sanitize_warp_props(props);
        }
        egui::ComboBox::from_label("Rolling Shutter Ripple")
            .selected_text(props.rolling_shutter.label())
            .show_ui(ui, |ui| {
                for rolling_shutter in RollingShutterKind::ALL {
                    ui.selectable_value(
                        &mut props.rolling_shutter,
                        *rolling_shutter,
                        rolling_shutter.label(),
                    );
                }
            });
        sanitize_warp_props(props);
    });
    if !editors_enabled {
        ui.label(egui::RichText::new(WARP_EDITORS_DISABLED_NOTE).small().weak());
    }
    match &props.analysis {
        None => {
            ui.label(egui::RichText::new(WARP_NO_ANALYSIS_LABEL).small().weak());
        }
        Some(analysis) => {
            if analysis.valid {
                ui.label(
                    egui::RichText::new(format!(
                        "{} analyzed frames · {} motion values ({} points) · {:.2} fps",
                        analysis.frame_count,
                        analysis.motion_value_count,
                        analysis.derived_motion_frames(),
                        analysis.fps,
                    ))
                    .small()
                    .weak(),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "Analysis picture {:.0}×{:.0} from {:.2}s",
                        analysis.width, analysis.height, analysis.start_time,
                    ))
                    .small()
                    .weak(),
                );
                if let Some(confidence) = analysis.confidence {
                    ui.label(
                        egui::RichText::new(format!(
                            "Confidence: {:.0}%",
                            confidence * 100.0
                        ))
                        .small()
                        .weak(),
                    );
                }
            } else {
                ui.label(
                    egui::RichText::new(format!(
                        "{WARP_ANALYSIS_INVALID_LABEL} (version {}, {} frames, {} motion values)",
                        analysis.version, analysis.frame_count, analysis.motion_value_count,
                    ))
                    .small()
                    .weak(),
                );
            }
        }
    }
    ui.label(egui::RichText::new(WARP_APPLY_NOTE).small().weak());
}

/// Trim an optional display id/name in place: surrounding whitespace
/// is stripped and a blank result becomes `None` (the ungrouped /
/// not-a-nest state). Used by [`ClipPropsView::sanitize`] and the
/// [`linked_group_id`] / [`nested_sequence_info`] extractors so every
/// surface agrees on what "absent" means.
fn sanitize_optional_id(value: &mut Option<String>) {
    if let Some(raw) = value.take() {
        let trimmed = raw.trim().to_string();
        *value = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
    }
}

/// Trimmed copy of `raw`, or `None` when it is empty/blank.
fn non_blank_trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// The linked-group id carried by a model clip: its
/// `model::Clip::group_id`, trimmed, or `None` when absent/blank
/// (mirroring `timeline.rs`, where an empty `group_id` stores as
/// ungrouped). Clips sharing a non-blank group id are linked partners
/// (e.g. a video clip and its audio) that select/move together.
pub fn linked_group_id(clip: &model::Clip) -> Option<String> {
    clip.group_id.as_deref().and_then(non_blank_trimmed)
}

/// Display label for a (sanitized, non-blank) linked-group id.
fn linked_group_label(group_id: &str) -> String {
    format!("Linked group: {group_id}")
}

/// Linked-group display label for a model clip: `Some("Linked group:
/// {id}")` with the trimmed `model::Clip::group_id`, or `None` when
/// the clip is ungrouped (absent/blank id — see [`linked_group_id`]).
pub fn linked_group_info(clip: &model::Clip) -> Option<String> {
    linked_group_id(clip).map(|id| linked_group_label(&id))
}

/// Nested-sequence reference extracted from a model clip (T1728):
/// the sequence a nest clip points at, plus the display name the clip
/// itself carries, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NestedSequenceInfo {
    /// Id of the nested sequence (never blank; see
    /// [`nested_sequence_info`] for the extraction precedence).
    pub sequence_id: String,
    /// Sequence display name from `metadata.compoundClipName`
    /// (trimmed), or `None` when the clip carries no (usable) name —
    /// callers with a project sequence list can resolve the name
    /// from `sequence_id` there instead.
    pub sequence_name: Option<String>,
}

/// Extract the nested-sequence reference of a model clip, if it is a
/// nest clip.
///
/// There is no typed `nested_sequence_id` on `model::Clip`: the TS
/// model encodes a nest as an ordinary clip whose compound/sequence
/// id is resolved by `getCompoundClipId`
/// (`packages/core/src/timeline/timeline-items.ts`), and this fn
/// mirrors that precedence on the fields the native model does have:
///
/// 1. `metadata.compoundClipId` when `clip.metadata` is an object and
///    the key is a string — authoritative even when blank (a blank
///    string yields `None` overall, with no media-id fallback,
///    matching TS where the empty string is falsy downstream). A
///    non-string value (number, `null`, …) does not count and falls
///    through to step 2, again as in TS.
/// 2. Otherwise `clip.media_id` with the [`COMPOUND_MEDIA_ID_PREFIX`]
///    (`"compound:"`) stripped, when present (case-sensitive, as in
///    TS `startsWith`).
///
/// The resulting id is trimmed; blank yields `None` (not a nest —
/// this covers a bare `"compound:"` media id). `sequence_name` is
/// `metadata.compoundClipName` (trimmed, blank/non-string/absent ->
/// `None`); TS nest clips carry it (`buildNestClip` in
/// `packages/core/src/timeline/sequences.ts`) and renames keep it in
/// sync, but older clips may not have it — the id alone is enough to
/// highlight the sequence in a caller-supplied list (see
/// [`render_nested_sequence_section`]).
pub fn nested_sequence_info(clip: &model::Clip) -> Option<NestedSequenceInfo> {
    let metadata = clip
        .metadata
        .as_ref()
        .and_then(serde_json::Value::as_object);
    let sequence_id = match metadata
        .and_then(|object| object.get("compoundClipId"))
        .and_then(serde_json::Value::as_str)
    {
        // Authoritative TS form: a string `compoundClipId` decides
        // alone, blank included (no media-id fallback).
        Some(raw) => non_blank_trimmed(raw)?,
        None => non_blank_trimmed(clip.media_id.strip_prefix(COMPOUND_MEDIA_ID_PREFIX)?)?,
    };
    let sequence_name = metadata
        .and_then(|object| object.get("compoundClipName"))
        .and_then(serde_json::Value::as_str)
        .and_then(non_blank_trimmed);
    Some(NestedSequenceInfo {
        sequence_id,
        sequence_name,
    })
}

/// Render the linked-group label section for `clip` (T1728, migration
/// 3.5.2 partial): a "Linked" collapsing section showing
/// [`linked_group_info`] when the clip carries a group id. An
/// ungrouped clip renders nothing at all (no empty section). Read-only
/// display — linking/unlinking clips is a timeline operation, not
/// done here.
pub fn render_linked_section(ui: &mut egui::Ui, clip: &model::Clip) {
    if let Some(label) = linked_group_info(clip) {
        show_linked_group(ui, &label);
    }
}

/// Shared linked-section body over an already-extracted label, so
/// [`render_inspector`] (which holds a [`ClipPropsView`], not a model
/// clip) renders the identical section from its snapshot field.
fn show_linked_group(ui: &mut egui::Ui, label: &str) {
    let _ = egui::CollapsingHeader::new("Linked")
        .default_open(true)
        .show(ui, |ui| {
            ui.label(label);
        });
}

/// One `(id, name)` sequence pair supplied to
/// [`render_nested_sequence_section`]: the sequence id and its
/// display name.
pub type NestedSequencePair = (String, String);

/// Render the nested-sequence section for `clip` (T1728, migration
/// 3.5.2 partial): when [`nested_sequence_info`] finds a nest
/// reference, a "Nested sequence" collapsing section showing the
/// sequence name (or id) followed by a label list of `sequences` —
/// `(id, name)` pairs the caller supplies from the project (e.g.
/// `project.sequences`, mapped to `(id.clone(), name.clone())`) —
/// with this clip's sequence highlighted (`selectable_label`
/// selected). A list entry with a blank name displays its id. The
/// highlight is display-only: rows are labels, clicks change nothing
/// (opening/flattening a nest is out of scope here). An ordinary
/// (non-nest) clip renders nothing at all; with an empty `sequences`
/// list only the clip's own label is shown.
pub fn render_nested_sequence_section(
    ui: &mut egui::Ui,
    clip: &model::Clip,
    sequences: &[NestedSequencePair],
) {
    if let Some(info) = nested_sequence_info(clip) {
        show_nested_sequence(ui, &info, sequences);
    }
}

/// Shared nested-section body over an already-extracted
/// [`NestedSequenceInfo`], so [`render_inspector`] (which holds a
/// [`ClipPropsView`], not a model clip or a sequence list) renders
/// the identical label section from its snapshot fields.
fn show_nested_sequence(
    ui: &mut egui::Ui,
    info: &NestedSequenceInfo,
    sequences: &[NestedSequencePair],
) {
    let _ = egui::CollapsingHeader::new("Nested sequence")
        .default_open(true)
        .show(ui, |ui| {
            let title = info
                .sequence_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or(&info.sequence_id);
            ui.label(format!("Nested sequence: {title}"));
            if let Some(name) = info.sequence_name.as_deref() {
                if !name.is_empty() && name != info.sequence_id.as_str() {
                    ui.label(egui::RichText::new(info.sequence_id.as_str()).small().weak());
                }
            }
            for (id, name) in sequences {
                let display = if name.trim().is_empty() { id.as_str() } else { name.as_str() };
                let _ = ui.selectable_label(id == &info.sequence_id, display);
            }
        });
}

/// Render the Audio effects inspector section (T1766, migration
/// 3.5.12 partial): an "Audio effects" collapsing section hosting the
/// audio-rack panel ([`crate::audio_rack::render_audio_rack_panel`]:
/// one row per effect slot of the 22 known kinds, stored volume/pan
/// when present, and the add-effect menu).
///
/// Pure pass-through: this fn adds only the section heading and
/// delegates every widget to the audio-rack panel, which mutates
/// `rack` in place. State only — no DSP runs and nothing is persisted
/// here (the panel shows
/// [`crate::audio_rack::STATE_ONLY_NOTE`]); seeding from a model rack
/// and applying back (`AudioRackPanelState::from_model` /
/// `apply_to_model` on the track / master rack) is app follow-up, as
/// documented on [`ClipPropsView::audio_fx`]. [`render_inspector`]
/// calls this for audio-carrying kinds (see [`ClipKind::has_audio`])
/// after the Audio section; it is also callable standalone.
pub fn render_audio_effects_section(
    ui: &mut egui::Ui,
    rack: &mut crate::audio_rack::AudioRackPanelState,
) {
    let _ = egui::CollapsingHeader::new("Audio effects")
        .default_open(true)
        .show(ui, |ui| {
            crate::audio_rack::render_audio_rack_panel(ui, rack);
        });
}

/// Render the font-family picker (T2304): an egui combo box over the
/// deduped families of `font_entries` (see [`font_family_options`]),
/// labelled with the offered-family count (`"Fonts (N)"`).
///
/// Selection assigns the family string only — the text model stores
/// a plain family string, so style variants of one family
/// (Regular/Bold/...) collapse into a single picker entry. The
/// current value is always among the options (pinned first when it
/// is missing from the catalog — e.g. a user font since deleted), so
/// rendering never silently changes a family the catalog does not
/// know.
///
/// Diagnostics: with an empty catalog there is nothing to offer, so
/// a weak [`NO_SYSTEM_FONTS_LABEL`] label is shown instead of an
/// empty combo box. This fn performs no filesystem access — loading
/// the catalog (`crate::fonts::enumerate_fonts`) is the caller's job
/// (see the Text section in [`render_inspector`]); `font_entries` is
/// the view's cache slice.
fn show_font_family_picker(
    ui: &mut egui::Ui,
    font_family: &mut String,
    font_entries: &[crate::fonts::FontEntry],
) {
    if font_entries.is_empty() {
        ui.label(egui::RichText::new(NO_SYSTEM_FONTS_LABEL).small().weak());
        return;
    }
    let options = font_family_options(font_family, font_entries);
    egui::ComboBox::from_label(format!("Fonts ({})", options.len()))
        .selected_text(font_family.clone())
        .show_ui(ui, |ui| {
            for family in &options {
                ui.selectable_value(&mut *font_family, family.clone(), family.as_str());
            }
        });
}

/// Render the inspector's no-selection empty state (T2694):
/// heading, guidance, import step, and shortcut hints — text
/// only. No buttons: this render fn has no app handle, so an
/// "Import media" button here could not fire anything (web's
/// `EmptyState` is likewise guidance/shortcuts only). The section
/// tab bar is not rendered either (see [`render_inspector`]).
fn render_inspector_empty_state(ui: &mut egui::Ui) {
    ui.heading(EMPTY_STATE_HEADING);
    ui.add_space(4.0);
    ui.label(EMPTY_STATE_NO_SELECTION_LABEL);
    ui.add_space(8.0);
    ui.label(EMPTY_STATE_GUIDANCE);
    ui.add_space(8.0);
    ui.label(egui::RichText::new(EMPTY_STATE_IMPORT_STEP).weak());
    ui.add_space(12.0);
    ui.label(egui::RichText::new(EMPTY_STATE_SHORTCUTS_HEADING).small().weak());
    ui.add_space(4.0);
    for (key, action) in EMPTY_STATE_SHORTCUT_HINTS {
        ui.horizontal(|ui| {
            ui.label(*action);
            ui.label(egui::RichText::new(*key).weak());
        });
    }
}

/// Render the inspector contents into an existing `ui`.
///
/// Intended to be called from a right-hand side panel, e.g.
/// `egui::SidePanel::right("inspector_panel").show(ctx, |ui| render_inspector(ui, selected))`.
/// Mutates `selected` in place (state only, no side effects); when `selected`
/// is `None`, the rich empty state ([`render_inspector_empty_state`]) is
/// shown instead of the tab bar and sections.
pub fn render_inspector(ui: &mut egui::Ui, selected: &mut Option<ClipProps>) {
    ui.heading("Inspector");
    ui.separator();

    let Some(clip) = selected.as_mut() else {
        // Empty state (T2694): guidance only, and the early return
        // keeps the section tab bar below unrendered — web parity:
        // `InspectorPanel.tsx` renders its `WorkspaceTabs` only
        // while a clip is selected.
        render_inspector_empty_state(ui);
        return;
    };
    clip.sanitize();

    // Section tab bar (T2396, wiring the T2106/T2157 pure mapping):
    // one selectable label per entry of `INSPECTOR_SECTION_TITLES`
    // (tab index == section index), rendered above the scroll column
    // so it stays visible while the sections scroll under it. A click
    // stores the tab in `clip.inspector_tab` and records a one-shot
    // `pending_tab_scroll` for this frame; the matching section below
    // scrolls itself into view (see `pending_inspector_tab_scroll`).
    // Tabs naming a section the current clip does not render (the
    // gates in the scroll column below) are disabled, so the
    // selection always names a rendered section.
    let mut pending_tab_scroll: Option<usize> = None;
    ui.horizontal_wrapped(|ui| {
        for (tab, title) in INSPECTOR_SECTION_TITLES.iter().enumerate() {
            let rendered = match tab {
                0 => true,
                1 | 2 => matches!(clip.kind, ClipKind::Video | ClipKind::Audio),
                3 => clip.multicam.is_some(),
                4 => clip.kind.is_visual(),
                5 => clip.kind.is_visual() && clip.crop.is_some(),
                6 => clip.kind.is_visual() && clip.masks.is_some(),
                7 => clip.kind.is_visual() && clip.greenscreen.is_some(),
                8 => clip.kind.is_visual() && clip.blend.is_some(),
                9 => clip.group_id.is_some(),
                10 => clip.nested_sequence_id.is_some(),
                11 => clip.kind.is_video(),
                12 => clip.kind.is_video() && clip.warp.is_some(),
                13 => clip.kind.has_audio(),
                14 => clip.kind.has_audio() && clip.loudness.is_some(),
                15 => clip.kind.has_audio(),
                16 => clip.kind.is_text(),
                _ => false,
            };
            let selected = clip.inspector_tab == tab;
            if ui
                .add_enabled(rendered, egui::SelectableLabel::new(selected, *title))
                .clicked()
            {
                clip.inspector_tab = tab;
                pending_tab_scroll = Some(tab);
            }
        }
    });
    ui.separator();

    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.label(format!("Kind: {}", clip.kind.label()));
            ui.add_space(4.0);

            // Name.
            ui.label("Name");
            ui.add(
                TextEdit::singleline(&mut clip.name)
                    .hint_text("Clip name")
                    .desired_width(ui.available_width()),
            );
            ui.add_space(8.0);

            // Timing (every kind: all clips occupy timeline time,
            // including audio clips, which have no canvas transform).
            // Numeric DragValues — typeable, so keyboard users can trim
            // to an exact start/duration without dragging clip edges.
            // Edits go through the setters on `changed()` (the T771
            // scale-slider pattern) so values sanitize immediately;
            // there is no upper bound here (timeline length is not
            // known to the inspector) and no ripple/refusal based on
            // neighbours: plain trim, neighbours untouched. The Start
            // row routes through `apply_start_edit`, which honours the
            // "Preserve end time" checkbox below `preserve_end`:
            // on, the end stands and the duration is recomputed; off
            // (the default), plain trim. The Duration row is unchanged
            // behind the checkbox — `set_duration_sec` preserves the
            // start by construction.
            if pending_inspector_tab_scroll(pending_tab_scroll, "Timing") {
                ui.scroll_to_cursor(Some(egui::Align::TOP));
            }
            let _ = egui::CollapsingHeader::new("Timing")
                .default_open(true)
                .show(ui, |ui| {
                    Grid::new("inspector_timing")
                        .num_columns(2)
                        .spacing([8.0, 4.0])
                        .show(ui, |ui| {
                            ui.label("Start (s)");
                            let mut start_sec = clip.start_sec;
                            let start_response =
                                ui.add(DragValue::new(&mut start_sec).speed(0.1));
                            let start_changed = start_response.changed();
                            start_response.on_hover_text(if clip.preserve_end {
                                "Preserves the end time — the duration is recomputed to match"
                            } else {
                                "Plain trim — moving the start also moves the end"
                            });
                            if start_changed {
                                // Routes by `preserve_end`: on ->
                                // `set_start_preserving_end`, off ->
                                // plain-trim `set_start_sec`.
                                apply_start_edit(clip, start_sec);
                            }
                            ui.end_row();

                            ui.label("Duration (s)");
                            let mut duration_sec = clip.duration_sec;
                            let duration_response =
                                ui.add(DragValue::new(&mut duration_sec).speed(0.1));
                            // Duration edits preserve the start by
                            // construction (only the end moves), so
                            // this row needs no preserve-start toggle.
                            let duration_changed = duration_response.changed();
                            duration_response
                                .on_hover_text("Preserves start time — only the end moves");
                            if duration_changed {
                                clip.set_duration_sec(duration_sec);
                            }
                            ui.end_row();
                        });
                    ui.checkbox(&mut clip.preserve_end, "Preserve end time")
                        .on_hover_text(
                            "When on, Start edits keep the clip's end time fixed and resize the duration instead",
                        );
                    ui.label(TIMING_PLAIN_TRIM_NOTE);
                });
            ui.add_space(8.0);

            // Speed (T2285 mount, T2335 write-back): the ramp
            // summary section, placed after Timing (its temporal
            // neighbour) and before Transform. Video/Audio only:
            // still-image and text clips carry no playback rate to
            // preview. The section fn mutates only the transient
            // `SpeedState` (preset clicks set its rate; the ramp
            // keys are an immutable preview slice), so the rate is
            // copied back into the view field it was seeded from.
            // That copy-back now persists: `speed_rate` is in the
            // `changed_fields` set, so the app's post-render
            // `has_unsynced_changes` gate writes it to
            // `clip.speed` via `apply_to_model_clip` (same model
            // field the app Speed window writes, T2244, with the
            // same canonical compare). Ramp *keys* stay
            // preview-only — editing/persisting them remains the
            // speed panel's; the section's own
            // `SPEED_RAMP_SUMMARY_NOTE` says as much in-panel.
            if matches!(clip.kind, ClipKind::Video | ClipKind::Audio) {
                if pending_inspector_tab_scroll(pending_tab_scroll, "Speed") {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
                let mut speed_state = crate::speed::SpeedState::with_rate(clip.speed_rate);
                render_speed_ramp_section_with_keys(
                    ui,
                    &mut speed_state,
                    clip.duration_sec,
                    &clip.speed_keyframes,
                );
                clip.speed_rate = speed_state.rate;
                ui.add_space(8.0);
            }

            // Transition (T2331): the lib inspector section,
            // placed after Speed (its temporal neighbour) and
            // before Transform. Video/Audio only, like Speed:
            // still-image and text clips have no cut transition to
            // show. The wrapper seeds a transient
            // `TransitionsState` from the view's snapshot pair,
            // renders the lib section, and copies the selected cut
            // back — view state here, persisted at the app
            // boundary (T2465): `apply_to_model_clip` has no
            // transition write-back (a clip has nowhere to store a
            // transition; see `transition`), so the host seeds the
            // pair and upserts the cut after this clip through the
            // Transitions window's track upsert (T2303) on apply;
            // the section's own `TRANSITION_VIEW_ONLY_NOTE` says
            // as much in-panel.
            if matches!(clip.kind, ClipKind::Video | ClipKind::Audio) {
                if pending_inspector_tab_scroll(pending_tab_scroll, "Transition") {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
                render_transition_snapshot_section(ui, clip);
                ui.add_space(8.0);
            }

            // Multicam (T2505, migration 3.5.8): placed after
            // Transition (its snapshot-seam neighbour), before
            // Transform, and shown for every kind when the view
            // carries a multicam snapshot (a clip tagged
            // `metadata.multicam`, seeded tag-only by
            // `from_model_clip*` and resolved by the app host — see
            // `ClipPropsView::multicam`). The section edits offsets +
            // audio mode in the snapshot only; persistence is the
            // app host's source-level apply, and its own
            // `MULTICAM_APPLY_NOTE` says as much in-panel. Angle
            // switching stays in the Multicam tab.
            if let Some(multicam) = clip.multicam.as_mut() {
                if pending_inspector_tab_scroll(pending_tab_scroll, "Multicam") {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
                render_multicam_section(ui, multicam);
                ui.add_space(8.0);
            }

            // Transform (visual kinds only; audio clips have no canvas transform).
            if clip.kind.is_visual() {
                if pending_inspector_tab_scroll(pending_tab_scroll, "Transform") {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
                let _ = egui::CollapsingHeader::new("Transform")
                    .default_open(true)
                    .show(ui, |ui| {
                        Grid::new("inspector_transform")
                            .num_columns(2)
                            .spacing([8.0, 4.0])
                            .show(ui, |ui| {
                                ui.label("Position X");
                                let position_x_response = ui.add(
                                    DragValue::new(&mut clip.position_x)
                                        .speed(1.0)
                                        .prefix("X "),
                                );
                                position_x_response.on_hover_text(
                                    "Raw canvas x (no range clamp); the alignment row below snaps x to 0.0 / 0.5 / 1.0",
                                );
                                ui.end_row();

                                ui.label("Position Y");
                                let position_y_response = ui.add(
                                    DragValue::new(&mut clip.position_y)
                                        .speed(1.0)
                                        .prefix("Y "),
                                );
                                position_y_response.on_hover_text(
                                    "Raw canvas y (no range clamp); the alignment row below snaps y to 0.0 / 0.5 / 1.0",
                                );
                                ui.end_row();

                                // Scale axes go through the setters
                                // (not direct field bindings) so the
                                // aspect lock can link the other axis.
                                ui.label("Scale X");
                                let mut scale_x = clip.scale_x_percent;
                                if ui
                                    .add(
                                        Slider::new(
                                            &mut scale_x,
                                            MIN_SCALE_PERCENT..=MAX_SCALE_PERCENT,
                                        )
                                        .clamping(egui::SliderClamping::Always)
                                        .custom_formatter(|v, _| format!("{v:.0}%")),
                                    )
                                    .changed()
                                {
                                    clip.set_scale_x(scale_x);
                                }
                                ui.end_row();

                                ui.label("Scale Y");
                                let mut scale_y = clip.scale_y_percent;
                                if ui
                                    .add(
                                        Slider::new(
                                            &mut scale_y,
                                            MIN_SCALE_PERCENT..=MAX_SCALE_PERCENT,
                                        )
                                        .clamping(egui::SliderClamping::Always)
                                        .custom_formatter(|v, _| format!("{v:.0}%")),
                                    )
                                    .changed()
                                {
                                    clip.set_scale_y(scale_y);
                                }
                                ui.end_row();

                                ui.label("Aspect lock");
                                if ui
                                    .selectable_label(
                                        clip.lock_aspect,
                                        if clip.lock_aspect { "Unlock" } else { "Lock" },
                                    )
                                    .on_hover_text(
                                        "Links Scale X/Y at the ratio captured when locked (the lock itself is view-only — not saved)",
                                    )
                                    .clicked()
                                {
                                    clip.toggle_aspect_lock();
                                }
                                ui.end_row();

                                ui.label("Rotation");
                                ui.add(
                                    Slider::new(
                                        &mut clip.rotation_degrees,
                                        MIN_ROTATION_DEGREES..=MAX_ROTATION_DEGREES,
                                    )
                                    .clamping(egui::SliderClamping::Always)
                                    .custom_formatter(|v, _| format!("{v:.0}°")),
                                );
                                ui.end_row();

                                ui.label("Opacity");
                                ui.add(
                                    Slider::new(
                                        &mut clip.opacity,
                                        MIN_OPACITY..=MAX_OPACITY,
                                    )
                                    .clamping(egui::SliderClamping::Always)
                                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                                );
                                ui.end_row();
                            });
                        // Canvas alignment snaps (T1665): L/C/R/T/M/B set
                        // one position axis to 0.0 / 0.5 / 1.0.
                        render_alignment_row(ui, clip);
                        // Anchor point (T2624): percent rows over the
                        // anchor snapshot (web `TransformTab.tsx`
                        // parity) — view state only until the app
                        // host applies it (see `anchor`).
                        if let Some(anchor) = clip.anchor.as_mut() {
                            show_anchor_controls(ui, anchor);
                        }
                        if clip.lock_aspect {
                            ui.label(LOCK_ASPECT_VIEW_ONLY_NOTE);
                        }
                    });
                ui.add_space(8.0);
            }

            // Crop (T2549, migration 3.3.3): placed after Transform
            // (its canvas-geometry neighbour), before Linked, and
            // shown for visual kinds when the view carries a crop
            // snapshot (seeded resolved by `from_model_clip*` —
            // identity when the clip has no crop yet — see
            // `ClipPropsView::crop`). The section edits the snapshot
            // only; persistence is the app host's apply, and its own
            // `CROP_APPLY_NOTE` says as much in-panel.
            if clip.kind.is_visual() {
                let crop_is_some = clip.crop.is_some();
                if crop_is_some {
                    if pending_inspector_tab_scroll(pending_tab_scroll, "Crop") {
                        ui.scroll_to_cursor(Some(egui::Align::TOP));
                    }
                    if let Some(crop) = clip.crop.as_mut() {
                        render_crop_section(ui, crop);
                    }
                    ui.add_space(8.0);
                }
            }

            // Masking (T2599, migration 3.5.7): placed after Crop
            // (its visual-neighbour), before Linked, and shown for
            // visual kinds when the view carries a mask snapshot
            // (seeded unresolved by `from_model_clip*`; resolved by
            // the app host from the project — see
            // `ClipPropsView::masks`). The section is a read-only
            // readout — no editors, no tracking controls — and its
            // own `MASK_APPLY_NOTE` / `MASK_TRACKING_NOTE` say as
            // much in-panel.
            if clip.kind.is_visual() {
                let masks_is_some = clip.masks.is_some();
                if masks_is_some {
                    if pending_inspector_tab_scroll(pending_tab_scroll, "Masking") {
                        ui.scroll_to_cursor(Some(egui::Align::TOP));
                    }
                    if let Some(masks) = clip.masks.as_mut() {
                        render_mask_section(ui, masks);
                    }
                    ui.add_space(8.0);
                }
            }

            // Motion Tracking (T2666): after Masking; the Track
            // button sets a one-shot flag the app host consumes to
            // spawn the decode/track worker.
            if clip.kind.is_visual() {
                if let Some(tracking) = clip.motion_tracking.as_mut() {
                    render_motion_tracking_section(ui, tracking);
                    ui.add_space(8.0);
                }
            }

            // Planar Tracking (T2674): after Motion Tracking
            // (its tracking neighbour); the Track button sets a
            // one-shot flag the app host consumes to spawn the
            // planar worker. Like Motion Tracking it has no
            // tab-bar title (sections without tab entries exist:
            // motion tracking) — no `pending_inspector_tab_scroll`
            // and no `INSPECTOR_SECTION_TITLES` entry.
            if clip.kind.is_visual() {
                if let Some(planar) = clip.planar.as_mut() {
                    render_planar_tracking_section(ui, planar);
                    ui.add_space(8.0);
                }
            }

            // Green Screen (T2615, migration 3.5.6): placed after
            // Masking (its visual-effect neighbour), before
            // Linked, and shown for visual kinds when the view
            // carries a green-screen snapshot (seeded resolved by
            // `from_model_clip*` — from the `"chromaKey"` effect
            // when present, else the typed `chroma_key` settings,
            // else the disabled defaults; see
            // `ClipPropsView::greenscreen`). The section edits
            // the snapshot only; neither preview nor export
            // applies the key yet, and its own
            // `GREENSCREEN_APPLY_NOTE` says as much in-panel.
            if clip.kind.is_visual() {
                let greenscreen_is_some = clip.greenscreen.is_some();
                if greenscreen_is_some {
                    if pending_inspector_tab_scroll(pending_tab_scroll, "Green Screen") {
                        ui.scroll_to_cursor(Some(egui::Align::TOP));
                    }
                    if let Some(greenscreen) = clip.greenscreen.as_mut() {
                        render_greenscreen_section(ui, greenscreen);
                    }
                    ui.add_space(8.0);
                }
            }

            // Blending (T2624, migration 3.5.3 remainder): placed
            // after Green Screen (its visual-effect neighbour),
            // before Linked, and shown for visual kinds when the
            // view carries a blending snapshot (seeded resolved
            // by `from_model_clip*` from `blend_mode` /
            // `blend_opacity` — absent mode reads Normal, absent
            // opacity reads 100; see `ClipPropsView::blend`). The
            // section edits the snapshot only; neither preview
            // nor export composites a blend yet, and its own
            // `BLEND_APPLY_NOTE` says as much in-panel.
            if clip.kind.is_visual() {
                let blend_is_some = clip.blend.is_some();
                if blend_is_some {
                    if pending_inspector_tab_scroll(pending_tab_scroll, "Blending") {
                        ui.scroll_to_cursor(Some(egui::Align::TOP));
                    }
                    if let Some(blend) = clip.blend.as_mut() {
                        render_blending_section(ui, blend);
                    }
                    ui.add_space(8.0);
                }
            }

            // Color / HSL by color (T2784, migration 3.5.4):
            // placed after Blending (its visual-effect
            // neighbour), before Linked, and shown for visual
            // kinds when the view carries an hsl_sectors
            // snapshot (seeded resolved by `from_model_clip*`
            // from `color_grading.hsl` — identity when the clip
            // carries no grading yet; see
            // `ClipPropsView::hsl_sectors`). There is no
            // scalar-HSL row in this file to host it after (the
            // scalar controls live in the app Color window), so
            // this is a new `"Color"` section hosting only the
            // sector editor. The section edits the snapshot
            // only; persistence is the app host's apply, and
            // its own `HSL_SECTORS_APPLY_NOTE` says as much
            // in-panel. Like Motion Tracking it has no tab-bar
            // title (no `pending_inspector_tab_scroll` and no
            // `INSPECTOR_SECTION_TITLES` entry).
            if clip.kind.is_visual() {
                let hsl_sectors_is_some = clip.hsl_sectors.is_some();
                if hsl_sectors_is_some {
                    if let Some(sectors) = clip.hsl_sectors.as_mut() {
                        render_hsl_sectors_section(ui, sectors);
                    }
                    ui.add_space(8.0);
                }
            }

            // Linked group & nested sequence (T1728, migration 3.5.2
            // partial; display-only snapshots populated by
            // `from_model_clip*` — see `group_id` /
            // `nested_sequence_id` on `ClipPropsView`): after
            // Transform, before Stabilization, and shown for every
            // kind when present (a linked partner or nest clip is not
            // kind-specific). This fn holds no model clip or project
            // sequence list, so the nested section shows its label
            // only; callers with `project.sequences` use
            // `render_nested_sequence_section` for the highlighted
            // `(id, name)` list (app follow-up).
            if let Some(group_id) = clip.group_id.clone() {
                if pending_inspector_tab_scroll(pending_tab_scroll, "Linked") {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
                show_linked_group(ui, &linked_group_label(&group_id));
                ui.add_space(8.0);
            }
            if let Some(sequence_id) = clip.nested_sequence_id.clone() {
                if pending_inspector_tab_scroll(pending_tab_scroll, "Nested sequence") {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
                let info = NestedSequenceInfo {
                    sequence_id,
                    sequence_name: clip.nested_sequence_name.clone(),
                };
                show_nested_sequence(ui, &info, &[]);
                ui.add_space(8.0);
            }

            // Stabilization (video clips only; view state here —
            // preview doesn't apply it; export does, see the section).
            // Routed through the panic-isolating helper (T1819, proof
            // wiring): the helper supplies the usual "Stabilization"
            // collapsing heading, so the body is the heading-less
            // controls; a panic there renders the fallback label and
            // returns `false` (already surfaced in the UI) instead of
            // unwinding the whole frame.
            if clip.kind.is_video() {
                if pending_inspector_tab_scroll(pending_tab_scroll, "Stabilization") {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
                render_inspector_section_isolated(ui, "Stabilization", |ui| {
                    show_stabilization_controls(ui, &mut clip.stabilization);
                });
                ui.add_space(8.0);
            }

            // Warp Stabilizer (T2689, migration 3.5.5 PARTIAL;
            // editable T2710: editors mutate only the snapshot —
            // persistence is the app host's apply-time merge, and
            // no native analysis/preview/export consumer reads the
            // settings yet, see `ClipPropsView::warp`). Placed
            // after Stabilization (its web home is the
            // stabilization section) and shown for video kinds
            // carrying a snapshot. The legacy toggle rendered
            // just above is the web `stabilization.enabled` half
            // of the editors' enable gate, so it is passed along.
            if clip.kind.is_video() {
                let warp_is_some = clip.warp.is_some();
                if warp_is_some {
                    if pending_inspector_tab_scroll(pending_tab_scroll, "Warp Stabilizer") {
                        ui.scroll_to_cursor(Some(egui::Align::TOP));
                    }
                    let warp_enabled = clip.stabilization.enabled;
                    if let Some(warp) = clip.warp.as_mut() {
                        render_warp_section_with_stabilization_enabled(ui, warp, warp_enabled);
                    }
                    ui.add_space(8.0);
                }
            }

            // Auto-reframe (T2749, the T2742 app job): after Warp
            // Stabilizer (its stabilization/AI neighbour); the
            // "Auto-reframe" button sets a one-shot flag the app
            // host consumes to spawn the grab/sample worker. Like
            // Motion Tracking it has no tab-bar title (no
            // `pending_inspector_tab_scroll` and no
            // `INSPECTOR_SECTION_TITLES` entry) — see `reframe`.
            if clip.kind.is_video() {
                if let Some(reframe) = clip.reframe.as_mut() {
                    render_reframe_section(ui, reframe);
                    ui.add_space(8.0);
                }
            }

            // Audio (audio and video clips: both can carry sound on the
            // unified model clip; image/text clips have none).
            if clip.kind.has_audio() {
                if pending_inspector_tab_scroll(pending_tab_scroll, "Audio") {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
                let _ = egui::CollapsingHeader::new("Audio")
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.checkbox(&mut clip.muted, "Mute")
                            .on_hover_text(PAN_MUTE_VIEW_ONLY_NOTE);
                        // While muted the volume slider is disabled (but
                        // its stored value is preserved, never zeroed).
                        ui.add_enabled(
                            !clip.muted,
                            Slider::new(&mut clip.volume, MIN_VOLUME..=MAX_VOLUME)
                                .text("Volume")
                                .clamping(egui::SliderClamping::Always)
                                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                        );
                        if clip.muted {
                            ui.label("Volume disabled while muted");
                        }
                        let pan_response = ui.add(
                            Slider::new(&mut clip.pan, MIN_PAN..=MAX_PAN)
                                .text("Pan")
                                .clamping(egui::SliderClamping::Always)
                                .custom_formatter(|v, _| pan_label(v as f32)),
                        );
                        pan_response.on_hover_text(
                            "L100 = hard left, Center, R100 = hard right — saved to the clip as a pan effect",
                        );
                        ui.label(PAN_MUTE_VIEW_ONLY_NOTE);
                    });
                ui.add_space(8.0);
            }

            // Essential Sound (T2825, migration 3.5.11 C-tag):
            // placed after Audio, beside Loudness (its audio
            // neighbour), before it, and shown for audio-carrying
            // kinds. The combo edits the model-backed
            // `audio_type` tag only (see `ClipPropsView::audio_type`
            // and the section's own tag-only note). Like Motion
            // Tracking it has no tab-bar title (no
            // `pending_inspector_tab_scroll` and no
            // `INSPECTOR_SECTION_TITLES` entry).
            if clip.kind.has_audio() {
                render_essential_sound_section(ui, &mut clip.audio_type);
                ui.add_space(8.0);
            }

            // Loudness (T2582, migration 3.5.11): placed after
            // Audio (its level neighbour), before Audio effects,
            // and shown for audio-carrying kinds when the view
            // carries a loudness snapshot (seeded unmeasured by
            // `from_model_clip*`; readouts are the app host's to
            // seed — see `ClipPropsView::loudness`). The section
            // edits target + the measure-request flag only; its
            // own `LOUDNESS_APPLY_NOTE` says as much in-panel.
            if clip.kind.has_audio() {
                let loudness_is_some = clip.loudness.is_some();
                if loudness_is_some {
                    if pending_inspector_tab_scroll(pending_tab_scroll, "Loudness") {
                        ui.scroll_to_cursor(Some(egui::Align::TOP));
                    }
                    if let Some(loudness) = clip.loudness.as_mut() {
                        render_loudness_section(ui, loudness);
                    }
                    ui.add_space(8.0);
                }
            }

            // Audio effects (T1766, migration 3.5.12 partial: the
            // audio-rack panel, state-only — no DSP): same
            // audio-carrying gate as the Audio section above, hosted
            // from the view's `audio_fx` snapshot (empty unless a
            // caller seeded it — see `ClipPropsView::audio_fx`).
            if clip.kind.has_audio() {
                if pending_inspector_tab_scroll(pending_tab_scroll, "Audio effects") {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
                render_audio_effects_section(ui, &mut clip.audio_fx);
                ui.add_space(8.0);
            }

            // Text (text clips only).
            if clip.kind.is_text() {
                if pending_inspector_tab_scroll(pending_tab_scroll, "Text") {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
                let _ = egui::CollapsingHeader::new("Text")
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.label("Text content");
                        ui.add(
                            TextEdit::multiline(&mut clip.text_content)
                                .hint_text("Clip text")
                                .desired_rows(3)
                                .desired_width(ui.available_width()),
                        );
                        ui.add_space(4.0);

                        // Font family (T2304): lazy-load the system
                        // font catalog into the view cache on first
                        // Text render (`render_inspector` holds `&mut`
                        // clip state, so no egui temp-data cache is
                        // needed — see `ClipPropsView::font_entries`),
                        // then offer its families in a combo box.
                        if clip.font_entries.is_empty() {
                            clip.font_entries = crate::fonts::enumerate_fonts();
                        }
                        show_font_family_picker(
                            ui,
                            &mut clip.font_family,
                            &clip.font_entries,
                        );

                        ui.add(
                            Slider::new(
                                &mut clip.font_size,
                                MIN_FONT_SIZE..=MAX_FONT_SIZE,
                            )
                            .text("Font size")
                            .clamping(egui::SliderClamping::Always)
                            .custom_formatter(|v, _| format!("{v:.0}px")),
                        );

                        // Alignment segmented buttons; `align` is stored
                        // as `"left" | "center" | "right"` (sanitized to
                        // `"center"` for anything else).
                        ui.horizontal(|ui| {
                            ui.label("Align");
                            for (value, label) in
                                [("left", "Left"), ("center", "Center"), ("right", "Right")]
                            {
                                if ui.selectable_label(clip.align == value, label).clicked() {
                                    clip.align = value.to_string();
                                }
                            }
                        });

                        ui.checkbox(&mut clip.show_background, "Background")
                            .on_hover_text("Show a background box behind the text");
                        if clip.show_background {
                            ui.horizontal(|ui| {
                                ui.label("Background color");
                                let mut bg =
                                    crate::text_clip::color32_from_rgba(clip.background_color);
                                egui::widgets::color_picker::color_edit_button_srgba(
                                    ui,
                                    &mut bg,
                                    egui::widgets::color_picker::Alpha::OnlyBlend,
                                );
                                clip.background_color = [
                                    f32::from(bg.r()) / 255.0,
                                    f32::from(bg.g()) / 255.0,
                                    f32::from(bg.b()) / 255.0,
                                    f32::from(bg.a()) / 255.0,
                                ];
                            });
                        }
                    });
                ui.add_space(8.0);
            }
        });
}

/// Show the inspector in a right-hand side panel.
///
/// Usage example:
///
/// ```ignore
/// fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
///     inspector::render_inspector_panel(ctx, &mut self.selected_clip);
/// }
/// ```
pub fn render_inspector_panel(ctx: &egui::Context, selected: &mut Option<ClipProps>) {
    SidePanel::right("inspector_panel")
        .resizable(true)
        .default_width(280.0)
        .show(ctx, |ui| {
            render_inspector(ui, selected);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_clamp_below_minimum() {
        assert_eq!(clamp_scale_percent(0.0), MIN_SCALE_PERCENT);
        assert_eq!(clamp_scale_percent(9.9), MIN_SCALE_PERCENT);
        assert_eq!(clamp_scale_percent(-50.0), MIN_SCALE_PERCENT);
    }

    #[test]
    fn scale_clamp_above_maximum() {
        assert_eq!(clamp_scale_percent(401.0), MAX_SCALE_PERCENT);
        assert_eq!(clamp_scale_percent(10_000.0), MAX_SCALE_PERCENT);
    }

    #[test]
    fn scale_clamp_within_range_unchanged() {
        assert_eq!(clamp_scale_percent(MIN_SCALE_PERCENT), MIN_SCALE_PERCENT);
        assert_eq!(clamp_scale_percent(MAX_SCALE_PERCENT), MAX_SCALE_PERCENT);
        assert_eq!(clamp_scale_percent(100.0), 100.0);
        assert_eq!(clamp_scale_percent(250.5), 250.5);
    }

    #[test]
    fn scale_clamp_non_finite_falls_back_to_neutral() {
        assert_eq!(clamp_scale_percent(f32::NAN), 100.0);
        assert_eq!(clamp_scale_percent(f32::INFINITY), 100.0);
    }

    #[test]
    fn opacity_clamp_below_zero() {
        assert_eq!(clamp_opacity(-0.1), 0.0);
        assert_eq!(clamp_opacity(-1.0), 0.0);
    }

    #[test]
    fn opacity_clamp_above_one() {
        assert_eq!(clamp_opacity(1.1), 1.0);
        assert_eq!(clamp_opacity(2.0), 1.0);
    }

    #[test]
    fn opacity_clamp_within_range_unchanged() {
        assert_eq!(clamp_opacity(0.0), 0.0);
        assert_eq!(clamp_opacity(0.5), 0.5);
        assert_eq!(clamp_opacity(1.0), 1.0);
    }

    #[test]
    fn opacity_clamp_non_finite_falls_back_to_opaque() {
        assert_eq!(clamp_opacity(f32::NAN), 1.0);
    }

    #[test]
    fn rotation_clamp_within_minus_180_to_180() {
        assert_eq!(clamp_rotation_degrees(-270.0), -180.0);
        assert_eq!(clamp_rotation_degrees(270.0), 180.0);
        assert_eq!(clamp_rotation_degrees(-45.0), -45.0);
        assert_eq!(clamp_rotation_degrees(0.0), 0.0);
    }

    #[test]
    fn volume_clamp_within_zero_to_one() {
        assert_eq!(clamp_volume(-0.5), 0.0);
        assert_eq!(clamp_volume(1.5), 1.0);
        assert_eq!(clamp_volume(0.25), 0.25);
        assert_eq!(clamp_volume(f32::NAN), 1.0);
    }

    #[test]
    fn pan_clamp_within_minus_one_to_one() {
        assert_eq!(clamp_pan(-2.0), MIN_PAN);
        assert_eq!(clamp_pan(-1.0), -1.0);
        assert_eq!(clamp_pan(-0.5), -0.5);
        assert_eq!(clamp_pan(0.0), 0.0);
        assert_eq!(clamp_pan(0.3), 0.3);
        assert_eq!(clamp_pan(1.0), MAX_PAN);
        assert_eq!(clamp_pan(2.0), MAX_PAN);
        assert_eq!(DEFAULT_PAN, 0.0);
    }

    #[test]
    fn pan_clamp_non_finite_falls_back_to_center() {
        assert_eq!(clamp_pan(f32::NAN), DEFAULT_PAN);
        assert_eq!(clamp_pan(f32::INFINITY), DEFAULT_PAN);
        assert_eq!(clamp_pan(f32::NEG_INFINITY), DEFAULT_PAN);
    }

    #[test]
    fn pan_label_formats_left_center_right() {
        // (input, expected): percent is abs(pan) * 100, rounded.
        let cases = [
            (-1.0, "L100"),
            (-0.5, "L50"),
            (-0.3, "L30"),
            (-0.01, "L1"),
            (0.0, "Center"),
            (0.01, "R1"),
            (0.3, "R30"),
            (0.456, "R46"),
            (0.5, "R50"),
            (1.0, "R100"),
        ];
        for (pan, expected) in cases {
            assert_eq!(pan_label(pan), expected, "pan = {pan}");
        }
    }

    #[test]
    fn pan_label_sanitizes_input() {
        // Out of range saturates; non-finite and near-center read Center.
        assert_eq!(pan_label(-2.0), "L100");
        assert_eq!(pan_label(2.0), "R100");
        assert_eq!(pan_label(-0.0), "Center");
        assert_eq!(pan_label(0.004), "Center");
        assert_eq!(pan_label(-0.004), "Center");
        assert_eq!(pan_label(f32::NAN), "Center");
        assert_eq!(pan_label(f32::INFINITY), "Center");
        assert_eq!(pan_label(f32::NEG_INFINITY), "Center");
    }

    #[test]
    fn pan_mute_view_only_note_is_honest() {
        // Exact wording shown by the audio section: mute is not
        // claimed to persist when the model clip has no field for it.
        // (Pan is model-backed since T2233 and no longer uses this note.)
        assert_eq!(
            PAN_MUTE_VIEW_ONLY_NOTE,
            "Mute is view-only — not saved to the clip model yet"
        );
    }

    #[test]
    fn font_size_clamp_within_8_to_500() {
        assert_eq!(clamp_font_size(0.0), MIN_FONT_SIZE);
        assert_eq!(clamp_font_size(7.9), MIN_FONT_SIZE);
        assert_eq!(clamp_font_size(-12.0), MIN_FONT_SIZE);
        assert_eq!(clamp_font_size(501.0), MAX_FONT_SIZE);
        assert_eq!(clamp_font_size(10_000.0), MAX_FONT_SIZE);
        assert_eq!(clamp_font_size(MIN_FONT_SIZE), MIN_FONT_SIZE);
        assert_eq!(clamp_font_size(MAX_FONT_SIZE), MAX_FONT_SIZE);
        assert_eq!(clamp_font_size(48.0), 48.0);
        assert_eq!(clamp_font_size(100.5), 100.5);
    }

    #[test]
    fn font_size_clamp_non_finite_falls_back_to_default() {
        assert_eq!(clamp_font_size(f32::NAN), DEFAULT_FONT_SIZE);
        assert_eq!(clamp_font_size(f32::INFINITY), DEFAULT_FONT_SIZE);
        assert_eq!(clamp_font_size(f32::NEG_INFINITY), DEFAULT_FONT_SIZE);
        assert_eq!(DEFAULT_FONT_SIZE, 48.0);
    }

    #[test]
    fn align_sanitize_keeps_valid_values() {
        assert_eq!(sanitize_align("left"), "left");
        assert_eq!(sanitize_align("center"), "center");
        assert_eq!(sanitize_align("right"), "right");
        // Case and surrounding whitespace are normalized.
        assert_eq!(sanitize_align(" LEFT "), "left");
        assert_eq!(sanitize_align("Center"), "center");
        assert_eq!(sanitize_align("RIGHT"), "right");
    }

    #[test]
    fn align_sanitize_falls_back_to_center() {
        assert_eq!(sanitize_align(""), DEFAULT_ALIGN);
        assert_eq!(sanitize_align("   "), DEFAULT_ALIGN);
        assert_eq!(sanitize_align("middle"), DEFAULT_ALIGN);
        assert_eq!(sanitize_align("centre"), DEFAULT_ALIGN);
        assert_eq!(sanitize_align("blah"), DEFAULT_ALIGN);
        // Not one of the three segmented-button values (the native
        // preview align enum has no justify), so it falls back too.
        assert_eq!(sanitize_align("justify"), DEFAULT_ALIGN);
        assert_eq!(DEFAULT_ALIGN, "center");
    }

    #[test]
    fn text_defaults_are_neutral() {
        let clip = ClipPropsView::default();
        assert_eq!(clip.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(clip.font_family, DEFAULT_FONT_FAMILY);
        assert!(clip.font_entries.is_empty());
        assert_eq!(clip.align, DEFAULT_ALIGN);
        assert!(!clip.show_background);
        assert_eq!(clip.background_color, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(clip.background_color_rgba(), None);

        let text = ClipPropsView::new(ClipKind::Text, "title");
        assert_eq!(text.font_size, 48.0);
        assert_eq!(text.align, "center");
    }

    #[test]
    fn sanitize_clamps_text_fields() {
        let mut clip = ClipPropsView::new(ClipKind::Text, "title");
        clip.font_size = 999.0;
        clip.align = "diagonal".to_string();
        clip.background_color = [2.0, -1.0, f32::NAN, 3.0];

        clip.sanitize();

        assert_eq!(clip.font_size, MAX_FONT_SIZE);
        assert_eq!(clip.align, "center");
        // Channels clamp to 0..=1; a non-finite color channel falls
        // back to 0.0.
        assert_eq!(clip.background_color, [1.0, 0.0, 0.0, 1.0]);

        clip.font_size = 1.0;
        clip.align = " Right ".to_string();
        clip.background_color = [0.25, 0.5, 0.75, f32::NAN];
        clip.sanitize();

        assert_eq!(clip.font_size, MIN_FONT_SIZE);
        assert_eq!(clip.align, "right");
        // A non-finite alpha falls back to opaque.
        assert_eq!(clip.background_color, [0.25, 0.5, 0.75, 1.0]);

        clip.font_size = f32::NAN;
        clip.sanitize();
        assert_eq!(clip.font_size, DEFAULT_FONT_SIZE);
    }

    #[test]
    fn sanitize_keeps_valid_align_values() {
        for value in ["left", "center", "right"] {
            let mut clip = ClipPropsView::new(ClipKind::Text, "title");
            clip.align = value.to_string();
            clip.sanitize();
            assert_eq!(clip.align, value);
        }
    }

    /// Synthetic catalog entry for font-picker tests (no filesystem):
    /// only `family`/`style` matter to [`font_family_options`].
    fn sample_font_entry(family: &str, style: &str) -> crate::fonts::FontEntry {
        crate::fonts::FontEntry {
            family: family.to_string(),
            path: std::path::PathBuf::from(format!("{family}-{style}.ttf")),
            style: style.to_string(),
        }
    }

    #[test]
    fn font_family_sanitize_trims_and_defaults_blank() {
        let cases = [
            ("Inter", "Inter"),
            (" Lora ", "Lora"),
            ("Arial", "Arial"),
            ("", DEFAULT_FONT_FAMILY),
            ("   ", DEFAULT_FONT_FAMILY),
        ];
        for (input, expected) in cases {
            assert_eq!(sanitize_font_family(input), expected, "input = {input:?}");
        }
        // The default mirrors the model text-style default exactly
        // (`model::TextStyle::font_family` is `"Inter"`).
        assert_eq!(DEFAULT_FONT_FAMILY, "Inter");
        assert_eq!(
            DEFAULT_FONT_FAMILY,
            crate::model::TextStyle::default().font_family
        );
    }

    #[test]
    fn font_family_options_dedupe_sort_and_pin_current() {
        // (current, catalog `(family, style)` entries, expected options):
        // deduped by family across styles, sorted ascending, current
        // pinned first only when missing from the catalog.
        let cases: [(&str, &[(&str, &str)], &[&str]); 8] = [
            // Present current: sorted, deduped across styles.
            (
                "Arial",
                &[
                    ("Roboto", "Regular"),
                    ("Arial", "Regular"),
                    ("Arial", "Bold"),
                ],
                &["Arial", "Roboto"],
            ),
            // Missing current: pinned first, rest sorted.
            (
                "Lora",
                &[("Roboto", "Regular"), ("Arial", "Regular")],
                &["Lora", "Arial", "Roboto"],
            ),
            // Present current is not moved to the front.
            (
                "Roboto",
                &[("Roboto", "Regular"), ("Arial", "Regular")],
                &["Arial", "Roboto"],
            ),
            // Blank current sanitizes to the default, pinned if absent.
            ("  ", &[("Arial", "Regular")], &["Inter", "Arial"]),
            // Empty catalog: only the (sanitized) current family.
            ("Lora", &[], &["Lora"]),
            ("", &[], &["Inter"]),
            // Families are trimmed; blank families skipped; trimmed dupes collapse.
            (
                "Arial",
                &[(" Arial ", "Regular"), ("Arial", "Bold"), ("", "Regular")],
                &["Arial"],
            ),
            // Dedupe/sort are exact and case-sensitive (catalog order).
            (
                "arial",
                &[("arial", "Regular"), ("Arial", "Regular")],
                &["Arial", "arial"],
            ),
        ];
        for (current, catalog, expected) in cases {
            let entries: Vec<_> = catalog
                .iter()
                .map(|(family, style)| sample_font_entry(family, style))
                .collect();
            let expected: Vec<String> =
                expected.iter().map(|family| family.to_string()).collect();
            assert_eq!(
                font_family_options(current, &entries),
                expected,
                "current = {current:?}, catalog = {catalog:?}"
            );
        }
    }

    #[test]
    fn font_family_defaults_and_seeding_match_model_default() {
        // `new`/`default` (no clip to read): the model default family.
        assert_eq!(ClipPropsView::default().font_family, DEFAULT_FONT_FAMILY);
        let text = ClipPropsView::new(ClipKind::Text, "title");
        assert_eq!(text.font_family, "Inter");
        assert!(text.font_entries.is_empty());

        // `from_model_clip*`: `model::Clip` carries no text style (see
        // the seeding comment), so the family starts at the same
        // default a resolved text clip would carry — and seeding
        // never scans the filesystem (the catalog cache stays empty
        // until the first Text render).
        let clip = sample_model_clip();
        let view =
            ClipPropsView::from_model_clip_with_context(&clip, ClipKind::Text, "title");
        assert_eq!(view.font_family, DEFAULT_FONT_FAMILY);
        assert_eq!(
            view.font_family,
            crate::model::TextStyle::default().font_family
        );
        assert!(view.font_entries.is_empty());
    }

    #[test]
    fn font_family_sanitize_via_view_preserves_catalog_cache() {
        let mut clip = ClipPropsView::new(ClipKind::Text, "title");
        clip.font_family = "  Lora ".to_string();
        clip.font_entries = vec![sample_font_entry("Arial", "Regular")];
        clip.sanitize();
        assert_eq!(clip.font_family, "Lora");
        // The catalog cache is render-owned, not model state:
        // sanitize leaves it untouched.
        assert_eq!(
            clip.font_entries,
            vec![sample_font_entry("Arial", "Regular")]
        );

        clip.font_family = "   ".to_string();
        clip.sanitize();
        assert_eq!(clip.font_family, DEFAULT_FONT_FAMILY);
    }

    #[test]
    fn font_family_is_not_written_to_model_clip() {
        // Mirrors `font_size`: `model::Clip` has no text style, so
        // `apply_to_model_clip` writes no font family anywhere — a
        // Lora view and a default view produce identical model clips.
        let model_clip = sample_model_clip();

        let mut view = ClipPropsView::from_model_clip(&model_clip);
        view.font_family = "Lora".to_string();
        let mut edited = model_clip.clone();
        view.apply_to_model_clip(&mut edited);

        let baseline_view = ClipPropsView::from_model_clip(&model_clip);
        let mut baseline = model_clip;
        baseline_view.apply_to_model_clip(&mut baseline);

        assert_eq!(edited, baseline);
    }

    #[test]
    fn font_family_reported_between_views_but_not_against_model_clip() {
        let clip = sample_model_clip();
        let baseline = ClipPropsView::from_model_clip(&clip);

        let mut current = baseline.clone();
        current.font_family = "Lora".to_string();
        // Model-clip list mirrors `font_size`: no `model::Clip`
        // counterpart, so a font-only edit is not an unsynced change.
        assert_eq!(changed_fields(&current, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&current, &clip));
        // Baseline-view list reports it (the app gate can compare
        // against a seeded baseline view).
        assert_eq!(
            changed_fields_between_views(&current, &baseline),
            vec!["font_family"]
        );
        assert!(inspector_view_is_modified(&current, &baseline));
        assert_eq!(count_changed_fields(&current, &baseline), 1);

        // Deterministic order: `font_family` sorts after the
        // model-backed fields in the between-views list.
        current.start_sec = 2.0;
        assert_eq!(
            changed_fields_between_views(&current, &baseline),
            vec!["start_sec", "font_family"]
        );

        // Sanitized-equal families are not a modification: blank and
        // padded spellings of the baseline default sanitize onto it.
        let mut blank = baseline.clone();
        blank.font_family = "  ".to_string();
        assert_eq!(count_changed_fields(&blank, &baseline), 0);
        let mut padded = baseline.clone();
        padded.font_family = " Inter ".to_string();
        assert_eq!(count_changed_fields(&padded, &baseline), 0);
    }

    #[test]
    fn font_family_picker_renders_combo_and_empty_catalog_without_changing_value() {
        // Non-empty synthetic catalog (current family missing from it,
        // so it is the pinned option): a headless render with no
        // interaction mutates nothing.
        let entries = vec![
            sample_font_entry("Arial", "Regular"),
            sample_font_entry("Arial", "Bold"),
        ];
        let mut family = "Lora".to_string();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_font_family_picker(ui, &mut family, &entries);
            });
        });
        assert_eq!(family, "Lora");

        // Empty catalog: the diagnostics-label branch renders and the
        // value is kept (no filesystem access in the picker itself).
        let mut family = "Inter".to_string();
        let empty: &[crate::fonts::FontEntry] = &[];
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_font_family_picker(ui, &mut family, empty);
            });
        });
        assert_eq!(family, "Inter");
        assert_eq!(NO_SYSTEM_FONTS_LABEL, "No system fonts found");
    }

    #[test]
    fn text_section_render_preserves_font_family_and_preloaded_catalog() {
        // Full-inspector smoke with a preloaded catalog: the lazy
        // load must not rescan/overwrite a non-empty cache, and the
        // (catalog-missing) current family survives rendering.
        let mut view = ClipPropsView::new(ClipKind::Text, "title");
        view.font_family = "Lora".to_string();
        view.font_entries = vec![sample_font_entry("Arial", "Regular")];
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.font_family, "Lora");
        assert_eq!(view.font_entries, vec![sample_font_entry("Arial", "Regular")]);

        // The lazy catalog load is wired into the Text section
        // (pin the call sites, as the section-title test pins headings).
        let source = include_str!("inspector.rs");
        assert!(source.contains("crate::fonts::enumerate_fonts()"));
        assert!(source.contains("show_font_family_picker("));
    }

    #[test]
    fn background_color_rgba_gated_by_show_background() {
        let mut clip = ClipPropsView::new(ClipKind::Text, "title");
        clip.background_color = [1.0, 0.5, 0.0, 0.8];
        assert_eq!(clip.background_color_rgba(), None);

        clip.show_background = true;
        assert_eq!(clip.background_color_rgba(), Some([1.0, 0.5, 0.0, 0.8]));

        // Out-of-range channels are clamped in the returned value too.
        clip.background_color = [2.0, -1.0, 0.25, f32::INFINITY];
        assert_eq!(
            clip.background_color_rgba(),
            Some([1.0, 0.0, 0.25, 1.0])
        );
    }

    #[test]
    fn smoothness_clamp_within_zero_to_one() {
        assert_eq!(clamp_smoothness(-0.1), MIN_SMOOTHNESS);
        assert_eq!(clamp_smoothness(1.1), MAX_SMOOTHNESS);
        assert_eq!(clamp_smoothness(MIN_SMOOTHNESS), 0.0);
        assert_eq!(clamp_smoothness(0.5), 0.5);
        assert_eq!(clamp_smoothness(MAX_SMOOTHNESS), 1.0);
    }

    #[test]
    fn smoothness_clamp_non_finite_falls_back_to_default() {
        assert_eq!(clamp_smoothness(f32::NAN), DEFAULT_SMOOTHNESS);
        assert_eq!(clamp_smoothness(f32::INFINITY), DEFAULT_SMOOTHNESS);
        assert_eq!(clamp_smoothness(f32::NEG_INFINITY), DEFAULT_SMOOTHNESS);
    }

    #[test]
    fn stabilization_defaults_are_disabled_and_neutral() {
        let state = StabilizationState::default();
        assert!(!state.enabled);
        assert_eq!(state.smoothness, DEFAULT_SMOOTHNESS);
        assert_eq!(DEFAULT_SMOOTHNESS, 0.5);

        // The clip view carries the same neutral default.
        let clip = ClipPropsView::default();
        assert_eq!(clip.stabilization, StabilizationState::default());
    }

    #[test]
    fn stabilization_sanitize_clamps_smoothness_and_keeps_enabled() {
        let mut high = StabilizationState {
            enabled: true,
            smoothness: 2.0,
        };
        high.sanitize();
        assert_eq!(high.smoothness, MAX_SMOOTHNESS);
        assert!(high.enabled);

        let mut low = StabilizationState {
            enabled: false,
            smoothness: -1.0,
        };
        low.sanitize();
        assert_eq!(low.smoothness, MIN_SMOOTHNESS);
        assert!(!low.enabled);

        let mut non_finite = StabilizationState::new(true, f32::NAN);
        assert_eq!(non_finite.smoothness, DEFAULT_SMOOTHNESS);
        assert!(non_finite.enabled);
        non_finite.smoothness = f32::INFINITY;
        non_finite.sanitize();
        assert_eq!(non_finite.smoothness, DEFAULT_SMOOTHNESS);

        // The constructor sanitizes too.
        assert_eq!(StabilizationState::new(false, 9.0).smoothness, MAX_SMOOTHNESS);
        assert_eq!(
            StabilizationState::new(false, -9.0).smoothness,
            MIN_SMOOTHNESS
        );
    }

    #[test]
    fn stabilization_view_accessors_read_enabled_and_clamped_smoothness() {
        // Default view: disabled at the neutral smoothness.
        let view = ClipPropsView::default();
        assert!(!stabilization_is_enabled(&view));
        assert_eq!(stabilization_smoothness(&view), DEFAULT_SMOOTHNESS);

        // In-range values pass through verbatim.
        let mut view = ClipPropsView {
            stabilization: StabilizationState::new(true, 0.25),
            ..Default::default()
        };
        assert!(stabilization_is_enabled(&view));
        assert_eq!(stabilization_smoothness(&view), 0.25);

        // Dirty stored smoothness is clamped/fallen back on read via
        // `clamp_smoothness`, without mutating the view.
        view.stabilization.smoothness = 2.0;
        assert_eq!(stabilization_smoothness(&view), MAX_SMOOTHNESS);
        assert_eq!(view.stabilization.smoothness, 2.0);
        view.stabilization.smoothness = -1.0;
        assert_eq!(stabilization_smoothness(&view), MIN_SMOOTHNESS);
        view.stabilization.smoothness = f32::NAN;
        assert_eq!(stabilization_smoothness(&view), DEFAULT_SMOOTHNESS);
        view.stabilization.smoothness = f32::INFINITY;
        assert_eq!(stabilization_smoothness(&view), DEFAULT_SMOOTHNESS);

        // `enabled` is read verbatim, independent of smoothness.
        view.stabilization.enabled = false;
        view.stabilization.smoothness = 0.75;
        assert!(!stabilization_is_enabled(&view));
        assert_eq!(stabilization_smoothness(&view), 0.75);
    }

    #[test]
    fn apply_stabilization_choice_sets_enabled_and_clamps_dirty_smoothness() {
        // Absent model stabilization derives the default state
        // (disabled, `DEFAULT_SMOOTHNESS`), so a model-seeded view
        // starts clean against both the clip and the baseline view.
        let clip = sample_model_clip();
        let baseline = ClipPropsView::from_model_clip(&clip);
        assert!(!stabilization_is_enabled(&baseline));
        assert_eq!(
            stabilization_smoothness(&baseline),
            DEFAULT_SMOOTHNESS
        );

        // Re-applying the baseline choice is a no-op: not dirty.
        let mut view = baseline.clone();
        apply_stabilization_choice(&mut view, false, DEFAULT_SMOOTHNESS);
        assert!(!view.stabilization.enabled);
        assert_eq!(view.stabilization.smoothness, DEFAULT_SMOOTHNESS);
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);

        // Enabled-only choice: stored verbatim, dirties only
        // `stabilization_enabled`.
        apply_stabilization_choice(&mut view, true, DEFAULT_SMOOTHNESS);
        assert!(view.stabilization.enabled);
        assert!(stabilization_is_enabled(&view));
        assert_eq!(view.stabilization.smoothness, DEFAULT_SMOOTHNESS);
        assert_eq!(
            changed_fields(&view, &clip),
            vec!["stabilization_enabled"]
        );
        assert!(has_unsynced_changes(&view, &clip));
        assert_eq!(count_changed_fields(&view, &baseline), 1);

        // In-range choice: both fields stored verbatim, both dirty,
        // and no other view field is touched.
        let mut view = baseline.clone();
        apply_stabilization_choice(&mut view, true, 0.25);
        assert!(view.stabilization.enabled);
        assert_eq!(view.stabilization.smoothness, 0.25);
        assert_eq!(stabilization_smoothness(&view), 0.25);
        assert_eq!(view.start_sec, baseline.start_sec);
        assert_eq!(view.volume, baseline.volume);
        assert_eq!(
            changed_fields(&view, &clip),
            vec!["stabilization_enabled", "stabilization_smoothness"]
        );
        assert!(inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 2);

        // Dirty high input is clamped on write (not merely on read):
        // the stored value is `MAX_SMOOTHNESS`, never the raw input.
        let mut view = baseline.clone();
        apply_stabilization_choice(&mut view, true, 2.0);
        assert!(view.stabilization.enabled);
        assert_eq!(view.stabilization.smoothness, MAX_SMOOTHNESS);
        assert_eq!(
            changed_fields(&view, &clip),
            vec!["stabilization_enabled", "stabilization_smoothness"]
        );

        // Dirty low input clamps to `MIN_SMOOTHNESS`; `enabled` is
        // stored verbatim, independent of the clamp.
        let mut view = baseline.clone();
        apply_stabilization_choice(&mut view, false, -1.0);
        assert!(!view.stabilization.enabled);
        assert_eq!(view.stabilization.smoothness, MIN_SMOOTHNESS);
        assert_eq!(
            changed_fields(&view, &clip),
            vec!["stabilization_smoothness"]
        );

        // Non-finite input falls back to `DEFAULT_SMOOTHNESS` on
        // write, so it adds no smoothness dirtiness; `enabled` still
        // applies verbatim in both directions.
        let mut view = baseline.clone();
        apply_stabilization_choice(&mut view, true, f32::NAN);
        assert!(view.stabilization.enabled);
        assert_eq!(view.stabilization.smoothness, DEFAULT_SMOOTHNESS);
        apply_stabilization_choice(&mut view, false, f32::INFINITY);
        assert!(!view.stabilization.enabled);
        assert_eq!(view.stabilization.smoothness, DEFAULT_SMOOTHNESS);
        apply_stabilization_choice(&mut view, true, f32::NEG_INFINITY);
        assert!(view.stabilization.enabled);
        assert_eq!(view.stabilization.smoothness, DEFAULT_SMOOTHNESS);
        assert_eq!(
            changed_fields(&view, &clip),
            vec!["stabilization_enabled"]
        );
    }

    #[test]
    fn stabilization_unavailable_note_is_honest() {
        // Exact wording shown by the render section: stabilization is
        // applied at export via vidstab, and export fails at the
        // stabilize stage if ffmpeg vidstab filters are unavailable.
        assert_eq!(
            STABILIZATION_UNAVAILABLE_NOTE,
            "Stabilization applies at export (vidstab detect + transform) — requires ffmpeg vidstab filters; if unavailable, export fails at the stabilize stage"
        );
    }

    #[test]
    fn stabilization_stub_notice_is_honest() {
        // Exact wording of the small muted label under the stabilization
        // controls: preview doesn't apply stabilization — export does.
        assert_eq!(
            stabilization_stub_notice(),
            "Preview doesn't apply stabilization — export does"
        );
        assert_eq!(STABILIZATION_STUB_NOTICE, stabilization_stub_notice());
    }

    #[test]
    fn stabilization_panel_smoke_renders_without_moving_state() {
        // Headless render of the stabilization section (with the
        // preview/export notes under the controls) — logic smoke
        // only: no interaction
        // is simulated, and rendering alone must not move any value.
        let mut state = StabilizationState {
            enabled: true,
            smoothness: 0.75,
        };
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_stabilization_section(ui, &mut state);
            });
        });
        assert!(state.enabled);
        assert_eq!(state.smoothness, 0.75);

        // The full inspector renders the same video-only section (with
        // the T1309 preserve-end Timing rows) without dropping state.
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.stabilization.enabled = true;
        view.stabilization.smoothness = 0.25;
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert!(view.stabilization.enabled);
        assert_eq!(view.stabilization.smoothness, 0.25);
    }

    #[test]
    fn legacy_strength_smoothness_mapping_clamps_and_defaults() {
        // Audit §2.4/§6 Phase 0: legacy `strength 0..100` <=>
        // `smoothness = strength / 100`, both defaulting to 50 / 0.5.
        assert_eq!(smoothness_from_legacy_strength(0.0), 0.0);
        assert_eq!(smoothness_from_legacy_strength(25.0), 0.25);
        assert_eq!(smoothness_from_legacy_strength(50.0), 0.5);
        assert_eq!(smoothness_from_legacy_strength(100.0), 1.0);
        // Out-of-range finite input clamps to the 0..=100 / 0..=1 bounds.
        assert_eq!(smoothness_from_legacy_strength(-10.0), 0.0);
        assert_eq!(smoothness_from_legacy_strength(250.0), 1.0);

        assert_eq!(strength_from_smoothness(0.0), 0.0);
        assert_eq!(strength_from_smoothness(0.25), 25.0);
        assert_eq!(strength_from_smoothness(0.5), 50.0);
        assert_eq!(strength_from_smoothness(1.0), 100.0);
        assert_eq!(strength_from_smoothness(-0.5), 0.0);
        assert_eq!(strength_from_smoothness(1.5), 100.0);

        // Non-finite input falls back to the shared neutral default.
        assert_eq!(MIN_LEGACY_STRENGTH, 0.0);
        assert_eq!(MAX_LEGACY_STRENGTH, 100.0);
        assert_eq!(DEFAULT_LEGACY_STRENGTH, 50.0);
        assert_eq!(
            smoothness_from_legacy_strength(f64::NAN),
            f64::from(DEFAULT_SMOOTHNESS)
        );
        assert_eq!(smoothness_from_legacy_strength(f64::INFINITY), 0.5);
        assert_eq!(smoothness_from_legacy_strength(f64::NEG_INFINITY), 0.5);
        assert_eq!(strength_from_smoothness(f64::NAN), DEFAULT_LEGACY_STRENGTH);
        assert_eq!(strength_from_smoothness(f64::INFINITY), 50.0);
        assert_eq!(strength_from_smoothness(f64::NEG_INFINITY), 50.0);
    }

    #[test]
    fn legacy_strength_smoothness_mapping_roundtrips() {
        for strength in [0.0, 12.5, 25.0, 50.0, 75.0, 100.0] {
            assert_eq!(
                strength_from_smoothness(smoothness_from_legacy_strength(strength)),
                strength,
                "strength = {strength}"
            );
        }
        for smoothness in [0.0, 0.125, 0.25, 0.5, 0.75, 1.0] {
            assert_eq!(
                smoothness_from_legacy_strength(strength_from_smoothness(smoothness)),
                smoothness,
                "smoothness = {smoothness}"
            );
        }
        // Non-exact decimals still round-trip within float noise.
        let strength = 33.3;
        let round_tripped =
            strength_from_smoothness(smoothness_from_legacy_strength(strength));
        assert!(
            (round_tripped - strength).abs() < 1e-9,
            "strength = {strength}, round-tripped = {round_tripped}"
        );
    }

    #[test]
    fn stabilization_is_video_only() {
        assert!(ClipKind::Video.is_video());
        assert!(!ClipKind::Audio.is_video());
        assert!(!ClipKind::Image.is_video());
        assert!(!ClipKind::Text.is_video());
    }

    #[test]
    fn clip_sanitize_clamps_stabilization_smoothness() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.stabilization.enabled = true;
        clip.stabilization.smoothness = 7.5;

        clip.sanitize();

        assert_eq!(clip.stabilization.smoothness, MAX_SMOOTHNESS);
        assert!(clip.stabilization.enabled);
    }

    #[test]
    fn model_adapter_seeds_stabilization_from_model_and_apply_writes_it_back() {
        let mut clip = sample_model_clip();
        // Existing model value: legacy subset {enabled:true, strength:50}
        // plus unknown keys seeding must ignore but apply must
        // preserve verbatim.
        let model_value = serde_json::json!({
            "enabled": true,
            "strength": 50,
            "cropMode": "auto",
            "warp": {"smoothness": 73.0},
            "warpAnalysis": {"sentinel": "T2048"}
        });
        clip.stabilization = Some(model_value.clone());

        // Read seeding (T2048): every `from_model_clip*` constructor
        // reflects {enabled:true, strength:50} as enabled / 0.5.
        for view in [
            ClipPropsView::from_model_clip(&clip),
            ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Video),
            ClipPropsView::from_model_clip_with_context(&clip, ClipKind::Video, "clip"),
        ] {
            assert!(view.stabilization.enabled);
            assert_eq!(view.stabilization.smoothness, 0.5);
            assert_eq!(
                view.stabilization,
                StabilizationState::new(true, 0.5)
            );
        }

        // `ClipPropsView::new` has no clip to read, so it stays at the
        // neutral default (documented).
        assert_eq!(
            ClipPropsView::new(ClipKind::Video, "clip").stabilization,
            StabilizationState::default()
        );

        // Absent model value seeds the default too.
        let absent = sample_model_clip();
        assert!(absent.stabilization.is_none());
        assert_eq!(
            ClipPropsView::from_model_clip(&absent).stabilization,
            StabilizationState::default()
        );

        // Write-back (T2057): seeding alone reports no stabilization
        // change; editing smoothness reports only that entry (enabled
        // is unchanged), and `apply_to_model_clip` writes the new
        // strength while preserving every unknown key verbatim.
        let mut view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));

        view.stabilization.enabled = true;
        // 0.75 (an exact binary fraction) so strength 75.0 is exact.
        view.stabilization.smoothness = 0.75;
        assert_eq!(
            changed_fields(&view, &clip),
            vec!["stabilization_smoothness"]
        );
        assert!(has_unsynced_changes(&view, &clip));

        view.apply_to_model_clip(&mut clip);
        assert_eq!(
            clip.stabilization,
            Some(serde_json::json!({
                "enabled": true,
                "strength": 75.0,
                "cropMode": "auto",
                "warp": {"smoothness": 73.0},
                "warpAnalysis": {"sentinel": "T2048"}
            }))
        );
        // The subset round-trips back into the view state, and the
        // applied view is clean again against the updated clip.
        assert_eq!(
            stabilization_from_model(&clip),
            StabilizationState::new(true, 0.75)
        );
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
    }

    // --- legacy stabilization bridge (T1421, opt-in) ---
    //
    // The `ClipPropsView` adapters are wired both ways (pinned by
    // `model_adapter_seeds_stabilization_from_model_and_apply_writes_it_back`:
    // seeding reads the model, `apply_to_model_clip` writes it back);
    // these tests cover the explicit bridge free functions directly.

    #[test]
    fn stabilization_bridge_absent_garbage_and_unknown_keys_read_as_default() {
        // Absent model value -> neutral default state.
        assert_eq!(
            stabilization_from_model_value(None),
            StabilizationState::default()
        );
        assert_eq!(
            stabilization_state_from_model_clip(&sample_model_clip()),
            StabilizationState::default()
        );

        // Non-object garbage reads as default too, as does an empty
        // object (no enabled/strength keys to read).
        for garbage in [
            serde_json::json!("garbage"),
            serde_json::json!([1, 2, 3]),
            serde_json::json!(42),
            serde_json::json!(true),
            serde_json::json!(null),
            serde_json::json!({}),
        ] {
            assert_eq!(
                stabilization_from_model_value(Some(&garbage)),
                StabilizationState::default(),
                "garbage = {garbage}"
            );
        }

        // Unknown keys are ignored on read; wrong-typed known keys
        // fall back per-field (enabled false, smoothness default).
        let unknown_only = serde_json::json!({"warpAnalysis": {"sentinel": "T1421"}});
        assert_eq!(
            stabilization_from_model_value(Some(&unknown_only)),
            StabilizationState::default()
        );
        let wrong_types = serde_json::json!({"enabled": "yes", "strength": "high"});
        assert_eq!(
            stabilization_from_model_value(Some(&wrong_types)),
            StabilizationState::default()
        );

        // Per-field defaults: enabled without strength keeps the
        // default smoothness; strength without enabled stays disabled.
        assert_eq!(
            stabilization_from_model_value(Some(&serde_json::json!({"enabled": true}))),
            StabilizationState::new(true, DEFAULT_SMOOTHNESS)
        );
        assert_eq!(
            stabilization_from_model_value(Some(&serde_json::json!({"strength": 25.0}))),
            StabilizationState::new(false, 0.25)
        );
    }

    #[test]
    fn stabilization_bridge_strength_endpoints_use_legacy_mapping() {
        for (strength, smoothness) in [(0.0, 0.0), (50.0, 0.5), (100.0, 1.0)] {
            let value = serde_json::json!({"enabled": true, "strength": strength});
            let state = stabilization_from_model_value(Some(&value));
            assert!(state.enabled, "strength = {strength}");
            assert_eq!(
                f64::from(state.smoothness),
                smoothness_from_legacy_strength(strength),
                "strength = {strength}"
            );
            assert_eq!(f64::from(state.smoothness), smoothness);

            let written = stabilization_to_model_value(&state, None);
            assert_eq!(written["enabled"], serde_json::json!(true));
            assert_eq!(
                written["strength"].as_f64(),
                Some(strength_from_smoothness(f64::from(state.smoothness)))
            );
            assert_eq!(written["strength"].as_f64(), Some(strength));
        }

        // Out-of-range legacy strength clamps via the T1387 helper.
        let high = serde_json::json!({"enabled": true, "strength": 250.0});
        assert_eq!(
            stabilization_from_model_value(Some(&high)).smoothness,
            MAX_SMOOTHNESS
        );
        let low = serde_json::json!({"enabled": true, "strength": -10.0});
        assert_eq!(
            stabilization_from_model_value(Some(&low)).smoothness,
            MIN_SMOOTHNESS
        );
    }

    #[test]
    fn stabilization_bridge_roundtrip_preserves_warp_analysis_and_unknown_keys() {
        let existing = serde_json::json!({
            "enabled": false,
            "strength": 10.0,
            "warpAnalysis": {"sentinel": "T1421-warp-analysis", "trajectories": [1, 2, 3]},
            "warp": {"smoothness": 73.0},
            "profile": "sentinel-profile",
            "futureKey": [true, null]
        });
        let existing_before = existing.clone();

        let state = StabilizationState::new(true, 0.75);
        let written = stabilization_to_model_value(&state, Some(&existing));

        // Legacy subset overwritten...
        assert_eq!(written["enabled"], serde_json::json!(true));
        assert_eq!(written["strength"], serde_json::json!(75.0));
        // ...every unknown key preserved opaquely, sentinel included.
        assert_eq!(written["warpAnalysis"], existing["warpAnalysis"]);
        assert_eq!(
            written["warpAnalysis"]["sentinel"],
            serde_json::json!("T1421-warp-analysis")
        );
        assert_eq!(written["warp"], existing["warp"]);
        assert_eq!(written["profile"], existing["profile"]);
        assert_eq!(written["futureKey"], existing["futureKey"]);
        // Input untouched (both bridge fns borrow it).
        assert_eq!(existing, existing_before);

        // Read back: the subset round-trips, unknown keys ignored.
        assert_eq!(stabilization_from_model_value(Some(&written)), state);
    }

    #[test]
    fn stabilization_bridge_disabled_still_writes_subset_and_preserves_unknowns() {
        let existing = serde_json::json!({
            "enabled": true,
            "strength": 90.0,
            "warpAnalysis": {"sentinel": "T1421-warp-analysis"}
        });
        let disabled = StabilizationState::new(false, 0.25);
        let written = stabilization_to_model_value(&disabled, Some(&existing));

        // !enabled does not clear the value: {enabled:false, strength}
        // is still written so unknowns survive a disable cycle.
        assert_eq!(
            written,
            serde_json::json!({
                "enabled": false,
                "strength": 25.0,
                "warpAnalysis": {"sentinel": "T1421-warp-analysis"}
            })
        );
        assert_eq!(stabilization_from_model_value(Some(&written)), disabled);
    }

    #[test]
    fn stabilization_bridge_garbage_existing_starts_from_empty_object() {
        // Documented scope: a non-object existing value has no keys to
        // preserve, so serialization starts from {} and only the
        // legacy subset is written. This mirrors the read side, which
        // reads garbage as the default state.
        let state = StabilizationState::new(true, 0.5);
        for garbage in [
            serde_json::json!("garbage"),
            serde_json::json!([1, 2, 3]),
            serde_json::json!(42),
            serde_json::json!(null),
        ] {
            assert_eq!(
                stabilization_to_model_value(&state, Some(&garbage)),
                serde_json::json!({"enabled": true, "strength": 50.0}),
                "garbage = {garbage}"
            );
        }
        assert_eq!(
            stabilization_to_model_value(&state, None),
            serde_json::json!({"enabled": true, "strength": 50.0})
        );
    }

    #[test]
    fn stabilization_bridge_apply_writes_some_and_preserves_unknowns() {
        let mut clip = sample_model_clip();
        assert!(clip.stabilization.is_none());

        // The bridge writes Some(...) even from an absent value. (The
        // `ClipPropsView` adapter reaches the same write via its
        // view-level wrapper `stabilization_to_model`, T2057 — pinned
        // in the T2020/T2057 tests below.)
        apply_stabilization_to_model_clip(&mut clip, &StabilizationState::new(true, 1.0));
        assert_eq!(
            clip.stabilization,
            Some(serde_json::json!({"enabled": true, "strength": 100.0}))
        );
        assert_eq!(
            stabilization_state_from_model_clip(&clip),
            StabilizationState::new(true, 1.0)
        );

        // A later apply reuses the current clip value as `existing`,
        // so web-only keys survive (sentinel included) while the
        // subset is overwritten — including when disabling.
        clip.stabilization = Some(serde_json::json!({
            "warpAnalysis": {"sentinel": "T1421-warp-analysis"}
        }));
        let disabled = StabilizationState::new(false, 0.0);
        apply_stabilization_to_model_clip(&mut clip, &disabled);

        let written = clip.stabilization.clone().expect("apply writes Some");
        assert_eq!(written["enabled"], serde_json::json!(false));
        assert_eq!(written["strength"], serde_json::json!(0.0));
        assert_eq!(
            written["warpAnalysis"],
            serde_json::json!({"sentinel": "T1421-warp-analysis"})
        );
        assert_eq!(stabilization_state_from_model_clip(&clip), disabled);
    }

    // --- ClipPropsView-level stabilization wrappers (T2020) ---
    //
    // `model::Clip` has no typed stabilization fields (only the opaque
    // `Option<Value>`), so these wrap the T1421 bridge above at the
    // `view.stabilization` level. Both wrappers are wired into the
    // adapters: the read wrapper into `from_model_clip*` seeding
    // (T2048, pinned above) and the write wrapper into
    // `apply_to_model_clip` / both `changed_fields` lists (T2057,
    // pinned below). The view fields map only onto the legacy
    // `{enabled, strength}` subset of the web object, not 1:1 onto the
    // whole opaque value — unknown keys survive the write merge.

    #[test]
    fn stabilization_view_wrappers_roundtrip_and_preserve_unknown_keys() {
        let mut clip = sample_model_clip();
        clip.stabilization = Some(serde_json::json!({
            "enabled": false,
            "strength": 25.0,
            "cropMode": "auto",
            "analyzed": true,
            "profile": "sentinel-profile",
            "warp": {"smoothness": 73.0},
            "warpAnalysis": {"sentinel": "T2020-warp-analysis"}
        }));

        // Read: only the legacy subset lands in the view fields —
        // strength 25 -> smoothness 0.25, and the unrelated
        // `warp.smoothness` (73) is never read as view smoothness.
        let read = stabilization_from_model(&clip);
        assert_eq!(read, StabilizationState::new(false, 0.25));

        // Seeding (T2048): `from_model_clip` now starts from that read
        // state instead of the neutral default; assigning it explicitly
        // is idempotent.
        let mut view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view.stabilization, read);
        view.stabilization = read;

        // Edit the view, then persist via the adapter (which calls
        // `stabilization_to_model`, T2057): subset overwritten, every
        // web-only key preserved opaquely.
        view.stabilization = StabilizationState::new(true, 0.75);
        view.apply_to_model_clip(&mut clip);
        assert_eq!(
            clip.stabilization,
            Some(serde_json::json!({
                "enabled": true,
                "strength": 75.0,
                "cropMode": "auto",
                "analyzed": true,
                "profile": "sentinel-profile",
                "warp": {"smoothness": 73.0},
                "warpAnalysis": {"sentinel": "T2020-warp-analysis"}
            }))
        );
        assert_eq!(
            stabilization_from_model(&clip),
            StabilizationState::new(true, 0.75)
        );
    }

    #[test]
    fn stabilization_to_model_absent_writes_some_and_apply_and_changed_fields_are_wired() {
        let mut clip = sample_model_clip();
        assert!(clip.stabilization.is_none());

        // T2048 seeded the read side (`from_model_clip*` seeds the
        // absent value as the default baseline below); T2057 wires
        // the write side: a view differing from the model only in
        // stabilization IS reported in both lists (one entry per
        // differing derived field) and dirties the view.
        let baseline = ClipPropsView::from_model_clip(&clip);
        let mut view = baseline.clone();
        // No difference yet: neither entry appears.
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);

        // Enabled-only difference: only `stabilization_enabled`.
        view.stabilization.enabled = true;
        assert_eq!(
            changed_fields(&view, &clip),
            vec!["stabilization_enabled"]
        );
        assert!(has_unsynced_changes(&view, &clip));
        assert!(inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 1);

        // Smoothness-only difference on top of the baseline: only
        // `stabilization_smoothness` against the model, and both
        // entries against the baseline view.
        let mut smoothness_only = baseline.clone();
        smoothness_only.stabilization.smoothness = 0.25;
        assert_eq!(
            changed_fields(&smoothness_only, &clip),
            vec!["stabilization_smoothness"]
        );

        view.stabilization = StabilizationState::new(true, 0.25);
        assert_eq!(
            changed_fields(&view, &clip),
            vec!["stabilization_enabled", "stabilization_smoothness"]
        );
        assert!(has_unsynced_changes(&view, &clip));
        assert!(inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 2);

        // Explicit wrapper: absent -> Some(...), even when disabled.
        stabilization_to_model(&mut clip, &view);
        assert_eq!(
            clip.stabilization,
            Some(serde_json::json!({"enabled": true, "strength": 25.0}))
        );
        view.stabilization = StabilizationState::new(false, 0.0);
        stabilization_to_model(&mut clip, &view);
        assert_eq!(
            clip.stabilization,
            Some(serde_json::json!({"enabled": false, "strength": 0.0}))
        );

        // The generic adapter now writes the field too (T2057): a
        // later view edit reaches the model through
        // `apply_to_model_clip`, exactly as via the explicit wrapper.
        view.stabilization = StabilizationState::new(true, 1.0);
        view.apply_to_model_clip(&mut clip);
        assert_eq!(
            clip.stabilization,
            Some(serde_json::json!({"enabled": true, "strength": 100.0}))
        );

        // Dirty (unsanitized) view smoothness clamps through the
        // bridge on write, without mutating the borrowed view.
        view.stabilization.smoothness = 2.0;
        view.apply_to_model_clip(&mut clip);
        assert_eq!(view.stabilization.smoothness, 2.0);
        assert_eq!(
            clip.stabilization,
            Some(serde_json::json!({"enabled": true, "strength": 100.0}))
        );
        view.stabilization.smoothness = f32::NAN;
        stabilization_to_model(&mut clip, &view);
        assert_eq!(
            clip.stabilization,
            Some(serde_json::json!({"enabled": true, "strength": 50.0}))
        );

        // Absent/garbage model values read as the default state.
        let mut bare = sample_model_clip();
        assert_eq!(stabilization_from_model(&bare), StabilizationState::default());
        bare.stabilization = Some(serde_json::json!("garbage"));
        assert_eq!(stabilization_from_model(&bare), StabilizationState::default());
    }

    #[test]
    fn stabilize_value_from_view_and_view_from_value_use_legacy_subset_only() {
        // Fresh value: exactly the legacy subset, nothing invented
        // (no cropMode/warp), endpoints via smoothness x 100.
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.stabilization = StabilizationState::new(true, 0.25);
        let written = stabilize_value_from_view(&view);
        assert_eq!(written, serde_json::json!({"enabled": true, "strength": 25.0}));
        assert_eq!(written.as_object().map(|object| object.len()), Some(2));
        for (smoothness, strength) in [(0.0, 0.0), (0.5, 50.0), (1.0, 100.0)] {
            view.stabilization = StabilizationState::new(false, smoothness);
            assert_eq!(
                stabilize_value_from_view(&view),
                serde_json::json!({"enabled": false, "strength": strength}),
                "smoothness = {smoothness}"
            );
        }
        // Dirty smoothness clamps/falls back; view is not mutated.
        view.stabilization.smoothness = -1.0;
        assert_eq!(
            stabilize_value_from_view(&view)["strength"],
            serde_json::json!(0.0)
        );
        view.stabilization.smoothness = f32::NAN;
        assert_eq!(
            stabilize_value_from_view(&view)["strength"],
            serde_json::json!(50.0)
        );

        // Read back: top-level strength only — `warp.smoothness` and
        // `cropMode` are ignored, never mapped into the view.
        let value = serde_json::json!({
            "enabled": true, "strength": 75.0,
            "cropMode": "none", "warp": {"smoothness": 10.0}
        });
        assert_eq!(
            stabilization_view_from_value(&value),
            StabilizationState::new(true, 0.75)
        );
        // Round-trip value -> view -> value for the subset.
        let mut round = ClipPropsView::new(ClipKind::Video, "clip");
        round.stabilization = stabilization_view_from_value(&value);
        assert_eq!(
            stabilize_value_from_view(&round),
            serde_json::json!({"enabled": true, "strength": 75.0})
        );

        // Non-object garbage reads as default; wrong-typed/absent keys
        // fall back per-field.
        for garbage in [
            serde_json::json!("garbage"),
            serde_json::json!([1, 2, 3]),
            serde_json::json!(42),
            serde_json::json!(null),
            serde_json::json!({}),
        ] {
            assert_eq!(
                stabilization_view_from_value(&garbage),
                StabilizationState::default(),
                "garbage = {garbage}"
            );
        }
        assert_eq!(
            stabilization_view_from_value(
                &serde_json::json!({"enabled": "yes", "strength": 25.0})
            ),
            StabilizationState::new(false, 0.25)
        );
        assert_eq!(
            stabilization_view_from_value(&serde_json::json!({"enabled": true})),
            StabilizationState::new(true, DEFAULT_SMOOTHNESS)
        );
    }

    /// One `"pan"` audio effect for the pan write-back tests (T2233):
    /// `{type: "pan", params: {value}, enabled}` (web/extractor shape).
    fn sample_pan_effect(
        id: &str,
        value: serde_json::Value,
        enabled: bool,
    ) -> crate::model::Effect {
        let mut params = std::collections::BTreeMap::new();
        params.insert("value".to_string(), value);
        crate::model::Effect {
            id: id.to_string(),
            effect_type: "pan".to_string(),
            params,
            enabled,
            metadata: None,
            extra: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn pan_seeds_from_effect_and_upserts_on_edit() {
        let mut clip = sample_model_clip();
        // An existing (unported) surround value must survive untouched:
        // it is never guessed into the stereo `pan`.
        clip.surround_pan =
            Some(serde_json::json!({"x": 0.25, "y": 1.0, "divergence": 0.0, "lfeSend": 0.0}));
        let surround_before = clip.surround_pan.clone();
        // Existing pan effect, with an unrelated param that must survive
        // the upsert (only `value` is rewritten).
        let mut pan_effect = sample_pan_effect("fx-pan", serde_json::json!(-0.5), true);
        pan_effect
            .params
            .insert("keep".to_string(), serde_json::json!(1));
        clip.audio_effects = vec![pan_effect];

        let mut view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
        // Seeded from the pan effect, not from `surround_pan.x` (0.25).
        assert_eq!(view.pan, -0.5);
        assert!(!view.muted);
        // A freshly seeded view is clean (no pan dirty entry).
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));

        view.pan = 0.25;
        view.muted = true;
        view.volume = 0.75;
        // Pan-only reporting: pan now dirties alongside volume.
        assert_eq!(changed_fields(&view, &clip), vec!["volume", "pan"]);
        assert!(has_unsynced_changes(&view, &clip));
        view.apply_to_model_clip(&mut clip);

        // Volume is model-backed and written even while muted.
        assert_eq!(clip.volume, 0.75);
        assert_eq!(clip.surround_pan, surround_before);
        // Existing pan effect updated in place: same id, re-enabled,
        // only `value` rewritten, no duplicate appended.
        assert_eq!(clip.audio_effects.len(), 1);
        let written = &clip.audio_effects[0];
        assert_eq!(written.id, "fx-pan");
        assert_eq!(written.effect_type, "pan");
        assert!(written.enabled);
        assert_eq!(written.params["value"], serde_json::json!(0.25));
        assert_eq!(written.params["keep"], serde_json::json!(1));
        assert!(clip.effects.is_empty());

        // Model -> view again: pan persists, mute does not.
        let view2 = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
        assert_eq!(view2.pan, 0.25);
        assert!(!view2.muted);
        assert_eq!(view2.volume, 0.75);
    }

    #[test]
    fn pan_edit_creates_effect_reset_keeps_it_and_neutral_creates_none() {
        // Pan-only edit on an effect-less clip creates exactly one
        // enabled `"pan"` effect in `audio_effects` (fresh id minted).
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
        assert_eq!(view.pan, DEFAULT_PAN);
        view.pan = -0.5;
        assert_eq!(changed_fields(&view, &clip), vec!["pan"]);
        assert!(has_unsynced_changes(&view, &clip));
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.audio_effects.len(), 1);
        assert!(clip.effects.is_empty());
        let created = &clip.audio_effects[0];
        assert_eq!(created.effect_type, "pan");
        assert!(created.enabled);
        assert!(!created.id.is_empty());
        assert_eq!(created.params["value"], serde_json::json!(-0.5));
        assert_eq!(
            ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio).pan,
            -0.5
        );

        // Reset to center: the effect is kept at `value: 0` (web upsert
        // semantics — never removed on slider movement), same id.
        let created_id = created.id.clone();
        let mut view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
        view.pan = 0.0;
        assert_eq!(changed_fields(&view, &clip), vec!["pan"]);
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.audio_effects.len(), 1);
        assert_eq!(clip.audio_effects[0].id, created_id);
        assert!(clip.audio_effects[0].enabled);
        assert_eq!(clip.audio_effects[0].params["value"], serde_json::json!(0.0));
        assert_eq!(
            ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio).pan,
            0.0
        );

        // Neutral pan with no existing effect stays effect-free: an
        // untouched clip gains no pan effect on apply (no file churn).
        let mut bare = sample_model_clip();
        let view = ClipPropsView::from_model_clip_with_kind(&bare, ClipKind::Audio);
        assert_eq!(view.pan, DEFAULT_PAN);
        view.apply_to_model_clip(&mut bare);
        assert!(bare.audio_effects.is_empty());
        assert!(bare.effects.is_empty());
    }

    #[test]
    fn mute_stays_view_only_and_leaves_model_untouched() {
        let mut clip = sample_model_clip();
        clip.surround_pan =
            Some(serde_json::json!({"x": 0.25, "y": 1.0, "divergence": 0.0, "lfeSend": 0.0}));
        let surround_before = clip.surround_pan.clone();

        let mut view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
        assert_eq!(view.pan, DEFAULT_PAN);
        assert!(!view.muted);

        view.muted = true;
        view.volume = 0.75;
        // Mute alone never dirties; only the volume edit is reported.
        assert_eq!(changed_fields(&view, &clip), vec!["volume"]);
        view.apply_to_model_clip(&mut clip);

        // Volume written as edited (muting never zeroes it); no muted
        // or pan key/effect is invented on the model clip.
        assert_eq!(clip.volume, 0.75);
        assert_eq!(clip.surround_pan, surround_before);
        assert!(clip.audio_effects.is_empty());
        assert!(clip.effects.is_empty());
        assert!(!clip.extra.contains_key("muted"));
        assert!(!clip.extra.contains_key("pan"));

        // Model -> view again loses mute (still honest non-persistence).
        let view2 = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
        assert_eq!(view2.pan, DEFAULT_PAN);
        assert!(!view2.muted);
        assert_eq!(view2.volume, 0.75);
    }

    #[test]
    fn pan_seed_handles_disabled_legacy_and_bad_values() {
        // Absent -> center.
        assert_eq!(clip_pan_from_model(&sample_model_clip()), DEFAULT_PAN);

        // Disabled pan effect reads as center (web inspector semantics).
        let mut clip = sample_model_clip();
        clip.audio_effects = vec![sample_pan_effect("fx-off", serde_json::json!(-0.5), false)];
        assert_eq!(clip_pan_from_model(&clip), DEFAULT_PAN);
        let view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
        assert_eq!(view.pan, DEFAULT_PAN);
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());

        // Legacy `effects` list is read when `audio_effects` is empty,
        // and write-back updates it there (id preserved).
        let mut clip = sample_model_clip();
        clip.effects = vec![sample_pan_effect("fx-legacy", serde_json::json!(0.4), true)];
        assert_eq!(clip_pan_from_model(&clip), 0.4);
        let mut view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
        assert_eq!(view.pan, 0.4);
        view.pan = -0.25;
        view.apply_to_model_clip(&mut clip);
        assert!(clip.audio_effects.is_empty());
        assert_eq!(clip.effects.len(), 1);
        assert_eq!(clip.effects[0].id, "fx-legacy");
        assert_eq!(clip.effects[0].params["value"], serde_json::json!(-0.25));

        // Out-of-range values clamp; non-numeric values read as center.
        let mut clip = sample_model_clip();
        clip.audio_effects = vec![sample_pan_effect("fx-hot", serde_json::json!(2.0), true)];
        assert_eq!(clip_pan_from_model(&clip), MAX_PAN);
        let mut clip = sample_model_clip();
        clip.audio_effects =
            vec![sample_pan_effect("fx-bad", serde_json::json!("left"), true)];
        assert_eq!(clip_pan_from_model(&clip), DEFAULT_PAN);
    }

    #[test]
    fn lock_ratio_sanitize_bad_values_fall_back_to_one() {
        assert_eq!(sanitize_lock_ratio(f32::NAN), 1.0);
        assert_eq!(sanitize_lock_ratio(f32::INFINITY), 1.0);
        assert_eq!(sanitize_lock_ratio(f32::NEG_INFINITY), 1.0);
        assert_eq!(sanitize_lock_ratio(0.0), 1.0);
        assert_eq!(sanitize_lock_ratio(-0.0), 1.0);
        assert_eq!(sanitize_lock_ratio(-1.5), 1.0);
        assert_eq!(DEFAULT_LOCK_RATIO, 1.0);
        // Finite positive ratios (however extreme) are kept verbatim.
        assert_eq!(sanitize_lock_ratio(2.5), 2.5);
        assert_eq!(sanitize_lock_ratio(0.025), 0.025);
        assert_eq!(sanitize_lock_ratio(40.0), 40.0);
    }

    #[test]
    fn lock_ratio_sanitize_repairs_view_and_keeps_lock_flag() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.lock_aspect = true;
        for bad in [f32::NAN, f32::INFINITY, 0.0, -3.0] {
            clip.lock_ratio = bad;
            clip.sanitize();
            assert_eq!(clip.lock_ratio, 1.0, "ratio = {bad}");
            assert!(clip.lock_aspect);
        }
        clip.lock_ratio = 2.0;
        clip.sanitize();
        assert_eq!(clip.lock_ratio, 2.0);
    }

    #[test]
    fn capture_lock_ratio_divides_clamped_axes() {
        assert_eq!(capture_lock_ratio(200.0, 100.0), 2.0);
        assert_eq!(capture_lock_ratio(100.0, 200.0), 0.5);
        assert_eq!(capture_lock_ratio(150.0, 150.0), 1.0);
        // Inputs clamp first: non-finite reads as 100%, 0% as the 10% floor.
        assert_eq!(capture_lock_ratio(f32::NAN, 100.0), 1.0);
        assert_eq!(capture_lock_ratio(100.0, 0.0), 10.0);
    }

    #[test]
    fn linked_scale_editing_x_drives_y_by_ratio() {
        // Ratio 2 (captured at x=200%, y=100%): doubling the width to
        // 400% doubles the height too; halving follows likewise.
        assert_eq!(linked_scale(true, 400.0, 2.0), (400.0, 200.0));
        assert_eq!(linked_scale(true, 100.0, 2.0), (100.0, 50.0));
        // Square ratio keeps a uniform scale uniform.
        assert_eq!(linked_scale(true, 250.0, 1.0), (250.0, 250.0));
        // Edited value clamps into 10..=400 before linking.
        assert_eq!(linked_scale(true, 999.0, 2.0), (400.0, 200.0));
        assert_eq!(linked_scale(true, 0.0, 2.0), (10.0, 10.0));
        // A bad captured ratio sanitizes to square inside the helper.
        assert_eq!(linked_scale(true, 200.0, f32::NAN), (200.0, 200.0));
        assert_eq!(linked_scale(true, 200.0, 0.0), (200.0, 200.0));
    }

    #[test]
    fn linked_scale_editing_y_drives_x_by_ratio() {
        assert_eq!(linked_scale(false, 150.0, 2.0), (300.0, 150.0));
        assert_eq!(linked_scale(false, 50.0, 2.0), (100.0, 50.0));
        assert_eq!(linked_scale(false, 200.0, 0.5), (100.0, 200.0));
        // The linked axis saturates at the 400% bound (exact ratio
        // cannot hold beyond it): y=400 with ratio 4 would need x=1600.
        assert_eq!(linked_scale(false, 400.0, 4.0), (400.0, 400.0));
    }

    #[test]
    fn toggle_aspect_lock_captures_ratio_and_unlock_clears_it() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.set_scale_x(200.0);
        clip.set_scale_y(100.0);
        assert!(!clip.lock_aspect);

        clip.toggle_aspect_lock();
        assert!(clip.lock_aspect);
        assert_eq!(clip.lock_ratio, 2.0);
        // Capturing does not move either axis.
        assert_eq!(clip.scale_x_percent, 200.0);
        assert_eq!(clip.scale_y_percent, 100.0);

        clip.toggle_aspect_lock();
        assert!(!clip.lock_aspect);
        assert_eq!(clip.lock_ratio, DEFAULT_LOCK_RATIO);
        // Unlocking leaves the scales exactly as they were.
        assert_eq!(clip.scale_x_percent, 200.0);
        assert_eq!(clip.scale_y_percent, 100.0);
    }

    #[test]
    fn locked_setters_link_the_other_axis() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.set_scale_x(200.0);
        clip.set_scale_y(100.0);
        clip.toggle_aspect_lock();

        // 2x width -> height scales by the same factor (100 -> 200).
        clip.set_scale_x(400.0);
        assert_eq!(clip.scale_x_percent, 400.0);
        assert_eq!(clip.scale_y_percent, 200.0);
        assert_eq!(clip.scale_percent, 400.0);

        // Editing Y leads X the other way: y 150 -> x 300 at ratio 2.
        clip.set_scale_y(150.0);
        assert_eq!(clip.scale_y_percent, 150.0);
        assert_eq!(clip.scale_x_percent, 300.0);
        assert_eq!(clip.scale_percent, 300.0);
    }

    #[test]
    fn unlocked_setters_leave_the_other_axis_alone() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.set_scale_x(250.0);
        assert_eq!(clip.scale_x_percent, 250.0);
        assert_eq!(clip.scale_y_percent, 100.0);
        assert_eq!(clip.scale_percent, 250.0);

        clip.set_scale_y(50.0);
        assert_eq!(clip.scale_y_percent, 50.0);
        assert_eq!(clip.scale_x_percent, 250.0);
        assert_eq!(clip.scale_percent, 250.0);
    }

    #[test]
    fn unlock_stops_linking() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.set_scale_x(200.0);
        clip.set_scale_y(100.0);
        clip.toggle_aspect_lock();
        clip.set_scale_x(400.0);
        assert_eq!(clip.scale_y_percent, 200.0);

        clip.toggle_aspect_lock();
        clip.set_scale_x(100.0);
        assert_eq!(clip.scale_x_percent, 100.0);
        // No longer linked: Y stays where the lock left it.
        assert_eq!(clip.scale_y_percent, 200.0);

        clip.set_scale_y(25.0);
        assert_eq!(clip.scale_y_percent, 25.0);
        assert_eq!(clip.scale_x_percent, 100.0);
    }

    #[test]
    fn set_scale_percent_is_uniform_unlocked_and_x_led_locked() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.set_scale_percent(200.0);
        assert_eq!(clip.scale_x_percent, 200.0);
        assert_eq!(clip.scale_y_percent, 200.0);
        assert_eq!(clip.scale_percent, 200.0);

        // Locked at ratio 2, the legacy uniform edit leads with X:
        // 300% wide -> 150% tall rather than forcing both to 300%.
        clip.set_scale_x(200.0);
        clip.set_scale_y(100.0);
        clip.toggle_aspect_lock();
        clip.set_scale_percent(300.0);
        assert_eq!(clip.scale_x_percent, 300.0);
        assert_eq!(clip.scale_y_percent, 150.0);
    }

    #[test]
    fn aspect_lock_is_view_only_and_leaves_model_untouched() {
        let mut clip = sample_model_clip();
        // Distinct per-axis scales plus a pre-existing (unrelated)
        // extra entry that must survive untouched, like pan's
        // `surround_pan`: the view never guesses a mapping from it.
        clip.transform.scale = crate::model::Point { extra: std::collections::BTreeMap::new(), x: 1.5, y: 0.75 };
        clip.transform.extra.insert(
            "lockAspect".to_string(),
            serde_json::json!(true),
        );
        let extra_before = clip.transform.extra.clone();

        let mut view = ClipPropsView::from_model_clip(&clip);
        // Per-axis scales read from the model; the lock is not read
        // from `extra` — it starts neutral (unlocked).
        assert_eq!(view.scale_x_percent, 150.0);
        assert_eq!(view.scale_y_percent, 75.0);
        assert!(!view.lock_aspect);
        assert_eq!(view.lock_ratio, DEFAULT_LOCK_RATIO);

        view.toggle_aspect_lock();
        assert_eq!(view.lock_ratio, 2.0); // 150 / 75
        view.set_scale_x(300.0);
        assert_eq!(view.scale_y_percent, 150.0);
        view.apply_to_model_clip(&mut clip);

        // The scales the lock produced are model-backed...
        assert_eq!(clip.transform.scale.x, 3.0);
        assert_eq!(clip.transform.scale.y, 1.5);
        // ...but nothing about the lock itself is written anywhere:
        // the flattened `extra` map is preserved exactly as it was.
        assert_eq!(clip.transform.extra, extra_before);

        // Model -> view again loses the lock (honest non-persistence,
        // mirroring the pan round trip) while keeping the scales.
        let view2 = ClipPropsView::from_model_clip(&clip);
        assert!(!view2.lock_aspect);
        assert_eq!(view2.lock_ratio, DEFAULT_LOCK_RATIO);
        assert_eq!(view2.scale_x_percent, 300.0);
        assert_eq!(view2.scale_y_percent, 150.0);
    }

    #[test]
    fn lock_aspect_view_only_note_is_honest() {
        // Exact wording shown in the transform section while locked:
        // the resulting scales persist, the lock itself does not.
        assert_eq!(
            LOCK_ASPECT_VIEW_ONLY_NOTE,
            "Aspect lock is view-only — the lock itself is not saved to the clip model yet"
        );
    }

    #[test]
    fn sanitize_clamps_out_of_range_fields() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.scale_x_percent = 999.0;
        clip.scale_y_percent = -5.0;
        // Legacy mirror input is overwritten from the X axis.
        clip.scale_percent = 42.0;
        clip.opacity = -1.0;
        clip.rotation_degrees = 270.0;
        clip.volume = 2.0;
        clip.pan = -2.5;
        clip.position_x = f32::NAN;

        clip.sanitize();

        assert_eq!(clip.scale_x_percent, MAX_SCALE_PERCENT);
        assert_eq!(clip.scale_y_percent, MIN_SCALE_PERCENT);
        assert_eq!(clip.scale_percent, MAX_SCALE_PERCENT);
        assert_eq!(clip.opacity, MIN_OPACITY);
        assert_eq!(clip.rotation_degrees, MAX_ROTATION_DEGREES);
        assert_eq!(clip.volume, MAX_VOLUME);
        assert_eq!(clip.pan, MIN_PAN);
        assert_eq!(clip.position_x, 0.0);

        clip.pan = f32::NAN;
        clip.sanitize();
        assert_eq!(clip.pan, DEFAULT_PAN);
    }

    #[test]
    fn defaults_are_neutral() {
        let clip = ClipPropsView::default();
        assert_eq!(clip.start_sec, DEFAULT_START_SEC);
        assert_eq!(clip.start_sec, 0.0);
        assert_eq!(clip.duration_sec, DEFAULT_DURATION_SEC);
        assert_eq!(clip.duration_sec, 1.0);
        assert!(!clip.preserve_end);
        assert_eq!(clip.scale_percent, 100.0);
        assert_eq!(clip.scale_x_percent, 100.0);
        assert_eq!(clip.scale_y_percent, 100.0);
        assert!(!clip.lock_aspect);
        assert_eq!(clip.lock_ratio, DEFAULT_LOCK_RATIO);
        assert_eq!(clip.lock_ratio, 1.0);
        assert_eq!(clip.opacity, 1.0);
        assert_eq!(clip.rotation_degrees, 0.0);
        assert_eq!(clip.volume, 1.0);
        assert_eq!(clip.pan, DEFAULT_PAN);
        assert_eq!(clip.pan, 0.0);
        assert!(!clip.muted);
        assert_eq!(clip.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(clip.font_family, DEFAULT_FONT_FAMILY);
        assert!(clip.font_entries.is_empty());
        assert_eq!(clip.align, DEFAULT_ALIGN);
        assert!(!clip.show_background);
        assert_eq!(clip.background_color, [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn start_clamp_sanitizes_matrix() {
        // Negative clamps to the timeline origin; valid kept verbatim.
        assert_eq!(clamp_start_sec(-5.0), 0.0);
        assert_eq!(clamp_start_sec(-0.5), 0.0);
        assert_eq!(clamp_start_sec(0.0), 0.0);
        assert_eq!(clamp_start_sec(0.25), 0.25);
        assert_eq!(clamp_start_sec(2.5), 2.5);
        assert_eq!(clamp_start_sec(3600.0), 3600.0);
        // Non-finite falls back to the origin.
        assert_eq!(clamp_start_sec(f64::NAN), DEFAULT_START_SEC);
        assert_eq!(clamp_start_sec(f64::INFINITY), 0.0);
        assert_eq!(clamp_start_sec(f64::NEG_INFINITY), 0.0);
        assert_eq!(DEFAULT_START_SEC, 0.0);
    }

    #[test]
    fn duration_clamp_sanitizes_matrix() {
        // Floor mirrors timeline::MIN_CLIP_DURATION_SEC (0.1 s).
        assert_eq!(MIN_CLIP_DURATION_SEC, 0.1);
        assert_eq!(clamp_duration_sec(0.0), MIN_CLIP_DURATION_SEC);
        assert_eq!(clamp_duration_sec(-3.0), MIN_CLIP_DURATION_SEC);
        assert_eq!(clamp_duration_sec(0.05), MIN_CLIP_DURATION_SEC);
        assert_eq!(clamp_duration_sec(0.1), 0.1);
        assert_eq!(clamp_duration_sec(0.5), 0.5);
        assert_eq!(clamp_duration_sec(2.5), 2.5);
        // Non-finite falls back to the neutral default duration.
        assert_eq!(clamp_duration_sec(f64::NAN), DEFAULT_DURATION_SEC);
        assert_eq!(clamp_duration_sec(f64::INFINITY), DEFAULT_DURATION_SEC);
        assert_eq!(clamp_duration_sec(f64::NEG_INFINITY), DEFAULT_DURATION_SEC);
        assert_eq!(DEFAULT_DURATION_SEC, 1.0);
    }

    #[test]
    fn timing_defaults_are_neutral() {
        let clip = ClipPropsView::default();
        assert_eq!(clip.start_sec, 0.0);
        assert_eq!(clip.duration_sec, 1.0);
        assert!(!clip.preserve_end);

        let audio = ClipPropsView::new(ClipKind::Audio, "take.wav");
        assert_eq!(audio.start_sec, DEFAULT_START_SEC);
        assert_eq!(audio.duration_sec, DEFAULT_DURATION_SEC);
        assert!(!audio.preserve_end);
    }

    #[test]
    fn sanitize_repairs_timing_fields() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");

        clip.start_sec = -2.0;
        clip.duration_sec = 0.0;
        clip.sanitize();
        assert_eq!(clip.start_sec, 0.0);
        assert_eq!(clip.duration_sec, MIN_CLIP_DURATION_SEC);

        clip.start_sec = f64::NAN;
        clip.duration_sec = f64::INFINITY;
        clip.sanitize();
        assert_eq!(clip.start_sec, DEFAULT_START_SEC);
        assert_eq!(clip.duration_sec, DEFAULT_DURATION_SEC);

        // Valid values pass through untouched.
        clip.start_sec = 3.25;
        clip.duration_sec = 7.5;
        clip.sanitize();
        assert_eq!(clip.start_sec, 3.25);
        assert_eq!(clip.duration_sec, 7.5);
    }

    #[test]
    fn timing_setters_sanitize_without_touching_each_other() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.set_start_sec(2.5);
        clip.set_duration_sec(3.25);
        assert_eq!(clip.start_sec, 2.5);
        assert_eq!(clip.duration_sec, 3.25);

        // Sanitizing setters: bad input clamps/falls back at once.
        clip.set_start_sec(-9.0);
        assert_eq!(clip.start_sec, 0.0);
        clip.set_start_sec(f64::NAN);
        assert_eq!(clip.start_sec, 0.0);
        clip.set_duration_sec(0.0);
        assert_eq!(clip.duration_sec, MIN_CLIP_DURATION_SEC);
        clip.set_duration_sec(f64::INFINITY);
        assert_eq!(clip.duration_sec, DEFAULT_DURATION_SEC);

        // Plain trim: editing one field never moves the other (no
        // end-preservation or ripple logic lives in these setters).
        clip.set_start_sec(4.0);
        assert_eq!(clip.duration_sec, DEFAULT_DURATION_SEC);
        clip.set_duration_sec(9.0);
        assert_eq!(clip.start_sec, 4.0);
    }

    #[test]
    fn set_start_preserving_end_keeps_end_time() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.set_start_sec(2.0);
        clip.set_duration_sec(4.0); // end 6.0

        clip.set_start_preserving_end(3.5);
        assert_eq!(clip.start_sec, 3.5);
        assert_eq!(clip.duration_sec, 2.5);
        assert_eq!(clip.start_sec + clip.duration_sec, 6.0);

        // Moving the start earlier stretches the duration instead.
        clip.set_start_preserving_end(1.0);
        assert_eq!(clip.start_sec, 1.0);
        assert_eq!(clip.duration_sec, 5.0);
        assert_eq!(clip.start_sec + clip.duration_sec, 6.0);
    }

    #[test]
    fn set_start_preserving_end_clamps_at_zero_and_past_end() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");

        // Below zero: sanitizes to the origin, duration stretches to
        // the full end.
        clip.set_start_sec(2.0);
        clip.set_duration_sec(4.0); // end 6.0
        clip.set_start_preserving_end(-5.0);
        assert_eq!(clip.start_sec, 0.0);
        assert_eq!(clip.duration_sec, 6.0);

        // Exactly at the end: pulled back to `end - MIN` with the
        // floor duration, so the end is still preserved.
        clip.set_start_sec(2.0);
        clip.set_duration_sec(4.0); // end 6.0
        clip.set_start_preserving_end(6.0);
        assert_eq!(clip.start_sec, 6.0 - MIN_CLIP_DURATION_SEC);
        assert_eq!(clip.duration_sec, MIN_CLIP_DURATION_SEC);
        assert!((clip.start_sec + clip.duration_sec - 6.0).abs() < 1e-9);

        // Past the end: same pull-back as at the end.
        clip.set_start_sec(2.0);
        clip.set_duration_sec(4.0); // end 6.0
        clip.set_start_preserving_end(99.0);
        assert_eq!(clip.start_sec, 6.0 - MIN_CLIP_DURATION_SEC);
        assert_eq!(clip.duration_sec, MIN_CLIP_DURATION_SEC);
        assert!((clip.start_sec + clip.duration_sec - 6.0).abs() < 1e-9);

        // Within the floor of the end: the raw duration is below the
        // floor, so the final clamp bumps it and the end moves by
        // less than the floor (the documented exception).
        clip.set_start_sec(2.0);
        clip.set_duration_sec(4.0); // end 6.0
        let near_end = 6.0 - MIN_CLIP_DURATION_SEC / 2.0;
        clip.set_start_preserving_end(near_end);
        assert_eq!(clip.start_sec, near_end);
        assert_eq!(clip.duration_sec, MIN_CLIP_DURATION_SEC);
        assert!(clip.start_sec + clip.duration_sec > 6.0);

        // Degenerate floor-length clip at the origin: a start past its
        // end pulls back to the origin and keeps the floor duration.
        let mut tiny = ClipPropsView::new(ClipKind::Video, "tiny");
        tiny.set_start_sec(0.0);
        tiny.set_duration_sec(MIN_CLIP_DURATION_SEC); // end 0.1
        tiny.set_start_preserving_end(5.0);
        assert_eq!(tiny.start_sec, 0.0);
        assert_eq!(tiny.duration_sec, MIN_CLIP_DURATION_SEC);
    }

    #[test]
    fn set_start_preserving_end_sanitizes_value_and_current_fields() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.set_start_sec(2.0);
        clip.set_duration_sec(4.0); // end 6.0

        // Non-finite new starts sanitize via `clamp_start_sec` to the
        // origin, stretching the duration to the full end.
        clip.set_start_preserving_end(f64::NAN);
        assert_eq!(clip.start_sec, 0.0);
        assert_eq!(clip.duration_sec, 6.0);
        clip.set_start_preserving_end(f64::INFINITY);
        assert_eq!(clip.start_sec, 0.0);
        assert_eq!(clip.duration_sec, 6.0);
        clip.set_start_preserving_end(f64::NEG_INFINITY);
        assert_eq!(clip.start_sec, 0.0);
        assert_eq!(clip.duration_sec, 6.0);

        // Dirty current fields are sanitized before the end is
        // captured: NaN start -> 0.0, NaN duration -> default 1.0,
        // so the preserved end is 1.0.
        clip.start_sec = f64::NAN;
        clip.duration_sec = f64::NAN;
        clip.set_start_preserving_end(0.5);
        assert_eq!(clip.start_sec, 0.5);
        assert_eq!(clip.duration_sec, 0.5);
    }

    #[test]
    fn set_start_preserving_end_round_trips_through_model_clip() {
        let mut clip = sample_model_clip(); // start 1.0, duration 4.0, end 5.0
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.set_start_preserving_end(2.5);
        assert_eq!(view.start_sec, 2.5);
        assert_eq!(view.duration_sec, 2.5);

        // The setter only mutates the view: the model clip is
        // untouched until the existing apply writes the pair out.
        assert_eq!(clip.start_time, 1.0);
        assert_eq!(clip.duration, 4.0);

        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.start_time, 2.5);
        assert_eq!(clip.duration, 2.5); // end preserved at 5.0
        // Plain trim changes nothing else about timing: in/out points
        // and identity are preserved.
        assert_eq!(clip.in_point, 0.0);
        assert_eq!(clip.out_point, 4.0);
        assert_eq!(clip.id, "clip-1");

        let view2 = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view2.start_sec, 2.5);
        assert_eq!(view2.duration_sec, 2.5);
    }

    #[test]
    fn timing_round_trips_through_model_clip() {
        let mut clip = sample_model_clip(); // start 1.0, duration 4.0
        let mut view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view.start_sec, 1.0);
        assert_eq!(view.duration_sec, 4.0);

        view.set_start_sec(2.5);
        view.set_duration_sec(3.25);
        view.apply_to_model_clip(&mut clip);

        assert_eq!(clip.start_time, 2.5);
        assert_eq!(clip.duration, 3.25);
        // Plain trim changes nothing else about timing: in/out points
        // and identity are preserved.
        assert_eq!(clip.in_point, 0.0);
        assert_eq!(clip.out_point, 4.0);
        assert_eq!(clip.id, "clip-1");

        let view2 = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view2.start_sec, 2.5);
        assert_eq!(view2.duration_sec, 3.25);
    }

    #[test]
    fn timing_apply_repairs_direct_field_writes() {
        // Even bypassing the setters, `apply_to_model_clip` sanitizes:
        // direct writes are the other fields' dominant binding style.
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);

        view.start_sec = -1.0;
        view.duration_sec = 0.0;
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.start_time, 0.0);
        assert_eq!(clip.duration, MIN_CLIP_DURATION_SEC);

        view.start_sec = f64::INFINITY;
        view.duration_sec = f64::NAN;
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.start_time, DEFAULT_START_SEC);
        assert_eq!(clip.duration, DEFAULT_DURATION_SEC);
    }

    #[test]
    fn timing_plain_trim_note_is_honest() {
        // Exact wording shown under the Timing rows: edits never
        // claim (or perform) a ripple.
        assert_eq!(
            TIMING_PLAIN_TRIM_NOTE,
            "Trimming does not move neighbouring clips"
        );
    }

    #[test]
    fn preserve_end_defaults_to_false_everywhere() {
        assert!(!ClipPropsView::default().preserve_end);
        for kind in [
            ClipKind::Video,
            ClipKind::Audio,
            ClipKind::Image,
            ClipKind::Text,
        ] {
            assert!(
                !ClipPropsView::new(kind, "clip").preserve_end,
                "kind = {:?}",
                kind
            );
        }
        // `model::Clip` has no such flag to read, so every
        // from-model constructor also starts in plain-trim mode.
        let clip = sample_model_clip();
        assert!(!ClipPropsView::from_model_clip(&clip).preserve_end);
        assert!(
            !ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio).preserve_end
        );
        assert!(
            !ClipPropsView::from_model_clip_with_context(&clip, ClipKind::Audio, "take.wav")
                .preserve_end
        );
        // Preset loading goes through `::new` defaults too.
        assert!(!props_from_json(r#"{"start_sec": 1.0}"#)
            .expect("preset parses")
            .preserve_end);
    }

    #[test]
    fn apply_start_edit_routes_by_preserve_end_flag() {
        // Flag off (default): plain trim via the free helper — the
        // start moves, the duration (and therefore the shift) is
        // untouched, so the end shifts along.
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.set_start_sec(2.0);
        clip.set_duration_sec(4.0); // end 6.0
        assert!(!clip.preserve_end);
        apply_start_edit(&mut clip, 3.5);
        assert_eq!(clip.start_sec, 3.5);
        assert_eq!(clip.duration_sec, 4.0);
        assert_eq!(clip.start_sec + clip.duration_sec, 7.5);

        // Flag on: preserve-end — the same Start edit recomputes the
        // duration so the (shifted) end stands at 6.0.
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.set_start_sec(2.0);
        clip.set_duration_sec(4.0); // end 6.0
        clip.preserve_end = true;
        apply_start_edit(&mut clip, 3.5);
        assert_eq!(clip.start_sec, 3.5);
        assert_eq!(clip.duration_sec, 2.5);
        assert_eq!(clip.start_sec + clip.duration_sec, 6.0);

        // The method form routes identically, both ways.
        clip.apply_start_edit(1.0);
        assert_eq!(clip.start_sec, 1.0);
        assert_eq!(clip.duration_sec, 5.0);
        assert_eq!(clip.start_sec + clip.duration_sec, 6.0);
        clip.preserve_end = false;
        clip.apply_start_edit(2.0);
        assert_eq!(clip.start_sec, 2.0);
        assert_eq!(clip.duration_sec, 5.0);

        // Sanitizing follows the routed setter: a negative Start
        // clamps to the origin either way, but only the
        // preserve-end route stretches the duration to the full end.
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.set_start_sec(2.0);
        clip.set_duration_sec(4.0); // end 6.0
        apply_start_edit(&mut clip, -5.0);
        assert_eq!(clip.start_sec, 0.0);
        assert_eq!(clip.duration_sec, 4.0);
        // Reset to the 2.0 + 4.0 (end 6.0) clip for the routed case:
        // the preserved end is captured from the current fields.
        clip.set_start_sec(2.0);
        clip.set_duration_sec(4.0);
        clip.preserve_end = true;
        apply_start_edit(&mut clip, -5.0);
        assert_eq!(clip.start_sec, 0.0);
        assert_eq!(clip.duration_sec, 6.0);

        // The Duration row is unchanged by the flag: it preserves
        // the start by construction (only the end moves).
        clip.set_duration_sec(9.0);
        assert_eq!(clip.start_sec, 0.0);
        assert_eq!(clip.duration_sec, 9.0);
    }

    #[test]
    fn preserve_end_is_view_only_and_refresh_preserves_it() {
        let mut clip = sample_model_clip(); // start 1.0, duration 4.0, end 5.0
        let mut view = ClipPropsView::from_model_clip(&clip);

        // The flag alone is not a model-backed change (T1252 scope):
        // `changed_fields` never reports it.
        view.preserve_end = true;
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));

        // A clean refresh canonicalizes model-backed fields but
        // preserves the view-only flag (no wholesale rebuild).
        assert!(refreshed_from_model(&mut view, &clip));
        assert!(view.preserve_end);

        // The pair the flag produces IS model-backed: write it back
        // through `apply_to_model_clip` and rebuild.
        apply_start_edit(&mut view, 2.5);
        assert_eq!(view.start_sec, 2.5);
        assert_eq!(view.duration_sec, 2.5); // end preserved at 5.0
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.start_time, 2.5);
        assert_eq!(clip.duration, 2.5);

        // Rebuilding from the model resets the flag to off (honest
        // non-persistence, like `lock_aspect`).
        let view2 = ClipPropsView::from_model_clip(&clip);
        assert!(!view2.preserve_end);
        assert_eq!(view2.start_sec, 2.5);
        assert_eq!(view2.duration_sec, 2.5);
    }

    #[test]
    fn timing_panel_smoke_renders_preserve_end_path() {
        // Headless render of the full inspector (Timing section with
        // the "Preserve end time" checkbox) — logic smoke only: no
        // interaction is simulated, and rendering alone must not move
        // any timing value or drop the selection.
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.set_start_sec(2.0);
        view.set_duration_sec(4.0);
        view.preserve_end = true;
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.start_sec, 2.0);
        assert_eq!(view.duration_sec, 4.0);
        assert!(view.preserve_end);

        // The no-selection empty state renders without panic too
        // (its guidance content is pinned by
        // `inspector_empty_state_guidance_consts` below).
        let mut none: Option<ClipProps> = None;
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut none);
            });
        });
        assert!(none.is_none());
    }

    #[test]
    fn inspector_empty_state_guidance_consts() {
        // T2694: the no-selection empty state is guidance, not the
        // old bare "No clip selected." line alone. Pin the consts
        // the headless render below paints.
        assert_eq!(EMPTY_STATE_HEADING, "Nothing selected");
        // Legacy first line retained verbatim (quoted by the
        // shortcuts-help tour / onboarding coach marks).
        assert_eq!(EMPTY_STATE_NO_SELECTION_LABEL, "No clip selected.");
        assert!(
            EMPTY_STATE_GUIDANCE.contains("Select a clip on the timeline"),
            "guidance names the selection action: {EMPTY_STATE_GUIDANCE:?}"
        );
        // Import step names the Media Pool's real buttons as text.
        assert!(
            EMPTY_STATE_IMPORT_STEP.contains("\"Import media\""),
            "import step names the real button: {EMPTY_STATE_IMPORT_STEP:?}"
        );
        assert!(
            EMPTY_STATE_IMPORT_STEP.contains("\"Add to timeline\""),
            "import step names the real button: {EMPTY_STATE_IMPORT_STEP:?}"
        );
        assert!(EMPTY_STATE_IMPORT_STEP.contains("Media Pool"));
        // Shortcut hints: exactly the verified-native subset, no
        // blank rows.
        assert!(!EMPTY_STATE_SHORTCUT_HINTS.is_empty());
        for (key, action) in EMPTY_STATE_SHORTCUT_HINTS {
            assert!(!key.trim().is_empty(), "blank key in {key:?}");
            assert!(!action.trim().is_empty(), "blank action for {key:?}");
        }
        assert!(EMPTY_STATE_SHORTCUT_HINTS.contains(&("Space", "Play / pause")));
        assert!(EMPTY_STATE_SHORTCUT_HINTS.contains(&("Ctrl/Cmd+Z", "Undo")));
        assert!(
            EMPTY_STATE_SHORTCUT_HINTS.contains(&("[ / ]", "Select previous / next clip"))
        );

        // Headless smoke: the empty view (via `render_inspector`
        // with no selection) renders without panic, creates no
        // selection, and is a pure function of the consts above.
        let mut none: Option<ClipProps> = None;
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut none);
            });
        });
        assert!(none.is_none());
    }

    #[test]
    fn inspector_empty_state_has_no_dead_buttons_or_tabs() {
        // T2694 source pin (the `include_str!` pattern of
        // `inspector_section_titles_pinned_to_render_inspector_headings`):
        // the empty-state helper paints the guidance consts, offers
        // no button (the fn has no app handle, so a button would be
        // dead), and `render_inspector`'s empty branch returns
        // before the section tab bar (web hides its tabs with no
        // selection).
        let source = include_str!("inspector.rs");
        let helper_start = source
            .find("fn render_inspector_empty_state(ui:")
            .expect("empty-state helper present");
        let helper_end = source[helper_start..]
            .find("pub fn render_inspector(ui:")
            .expect("render_inspector follows the helper")
            + helper_start;
        let helper = &source[helper_start..helper_end];
        for const_name in [
            "EMPTY_STATE_HEADING",
            "EMPTY_STATE_NO_SELECTION_LABEL",
            "EMPTY_STATE_GUIDANCE",
            "EMPTY_STATE_IMPORT_STEP",
            "EMPTY_STATE_SHORTCUTS_HEADING",
            "EMPTY_STATE_SHORTCUT_HINTS",
        ] {
            assert!(
                helper.contains(const_name),
                "empty state paints {const_name}"
            );
        }
        assert!(
            !helper.contains(".button("),
            "empty state must not fake an app action with a dead button"
        );
        assert!(
            !helper.contains("SelectableLabel"),
            "empty state renders no tab labels"
        );

        // The empty branch calls the helper and returns before the
        // tab-bar loop, so no INSPECTOR_SECTION_TITLES tab renders
        // with no selection.
        let render_start = source
            .find("pub fn render_inspector(ui:")
            .expect("render_inspector definition present");
        let empty_branch = &source[render_start..];
        let call_at = empty_branch
            .find("render_inspector_empty_state(ui);")
            .expect("empty branch renders the empty state");
        let tab_bar_at = empty_branch
            .find("INSPECTOR_SECTION_TITLES.iter()")
            .expect("tab bar loop present");
        assert!(
            call_at < tab_bar_at,
            "empty state returns before the tab bar renders"
        );
    }

    #[test]
    fn linked_group_info_table() {
        // Absent / blank group ids are ungrouped; a real id is trimmed
        // into the `Linked group: {id}` label.
        let cases: [(Option<&str>, Option<&str>, Option<&str>); 5] = [
            (None, None, None),
            (Some(""), None, None),
            (Some("   "), None, None),
            (
                Some("av-1"),
                Some("Linked group: av-1"),
                Some("av-1"),
            ),
            (
                Some("  av-1  "),
                Some("Linked group: av-1"),
                Some("av-1"),
            ),
        ];
        for (group_id, expected_label, expected_id) in cases {
            let mut clip = sample_model_clip();
            clip.group_id = group_id.map(str::to_string);
            assert_eq!(
                linked_group_info(&clip).as_deref(),
                expected_label,
                "group_id={group_id:?}"
            );
            assert_eq!(
                linked_group_id(&clip).as_deref(),
                expected_id,
                "group_id={group_id:?}"
            );
        }
    }

    #[test]
    fn nested_sequence_info_table() {
        let info = |media_id: &str, metadata: Option<serde_json::Value>| {
            let mut clip = sample_model_clip();
            clip.media_id = media_id.to_string();
            clip.metadata = metadata;
            nested_sequence_info(&clip)
        };
        let nest = |id: &str, name: Option<&str>| {
            Some(NestedSequenceInfo {
                sequence_id: id.to_string(),
                sequence_name: name.map(str::to_string),
            })
        };

        // Ordinary clip: no compound marker anywhere.
        assert_eq!(info("media-1", None), None);
        // Bare prefix and blank suffix are not nests.
        assert_eq!(info("compound:", None), None);
        assert_eq!(info("compound:   ", None), None);
        // The prefix must be exact/case-sensitive (TS `startsWith`).
        assert_eq!(info("Compound:seq-1", None), None);
        assert_eq!(info("xcompound:seq-1", None), None);
        // Media-id form (legacy): suffix trimmed, no name carried.
        assert_eq!(info("compound:seq-2", None), nest("seq-2", None));
        assert_eq!(info("compound:  seq-3 ", None), nest("seq-3", None));
        // Metadata form wins over the media id, and carries the name.
        assert_eq!(
            info(
                "media-1",
                Some(serde_json::json!({
                    "compoundClipId": "seq-9",
                    "compoundClipName": "Intro Nest"
                }))
            ),
            nest("seq-9", Some("Intro Nest"))
        );
        assert_eq!(
            info(
                "compound:seq-other",
                Some(serde_json::json!({"compoundClipId": "seq-9"}))
            ),
            nest("seq-9", None)
        );
        // Name is trimmed; blank/non-string/absent names -> None.
        assert_eq!(
            info(
                "media-1",
                Some(serde_json::json!({
                    "compoundClipId": " seq-9 ",
                    "compoundClipName": "  Intro Nest  "
                }))
            ),
            nest("seq-9", Some("Intro Nest"))
        );
        assert_eq!(
            info(
                "media-1",
                Some(serde_json::json!({
                    "compoundClipId": "seq-9",
                    "compoundClipName": "   "
                }))
            ),
            nest("seq-9", None)
        );
        assert_eq!(
            info(
                "media-1",
                Some(serde_json::json!({
                    "compoundClipId": "seq-9",
                    "compoundClipName": 42
                }))
            ),
            nest("seq-9", None)
        );
        // A string `compoundClipId` is authoritative even when blank:
        // no media-id fallback (TS returns the empty string, falsy
        // downstream).
        assert_eq!(
            info(
                "compound:seq-4",
                Some(serde_json::json!({"compoundClipId": ""}))
            ),
            None
        );
        assert_eq!(
            info(
                "compound:seq-4",
                Some(serde_json::json!({"compoundClipId": "  "}))
            ),
            None
        );
        // A non-string `compoundClipId` falls through to the media id,
        // as does non-object metadata.
        assert_eq!(
            info(
                "compound:seq-4",
                Some(serde_json::json!({"compoundClipId": 123}))
            ),
            nest("seq-4", None)
        );
        assert_eq!(
            info("compound:seq-4", Some(serde_json::json!("not-an-object"))),
            nest("seq-4", None)
        );
        assert_eq!(
            info("compound:seq-4", Some(serde_json::json!(["seq-9"]))),
            nest("seq-4", None)
        );
    }

    #[test]
    fn linked_and_nested_view_snapshots_from_model_clip() {
        // Plain clip: all three snapshots start absent.
        let clip = sample_model_clip();
        let view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view.group_id, None);
        assert_eq!(view.nested_sequence_id, None);
        assert_eq!(view.nested_sequence_name, None);

        // Linked + nested clip: snapshots read from the model clip.
        let mut clip = sample_model_clip();
        clip.group_id = Some("  av-1 ".to_string());
        clip.media_id = "compound:seq-2".to_string();
        clip.metadata = Some(serde_json::json!({
            "compoundClipName": "Intro Nest"
        }));
        let view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view.group_id.as_deref(), Some("av-1"));
        assert_eq!(view.nested_sequence_id.as_deref(), Some("seq-2"));
        assert_eq!(view.nested_sequence_name.as_deref(), Some("Intro Nest"));

        // `new` views carry no snapshots.
        let view = ClipPropsView::new(ClipKind::Video, "clip");
        assert_eq!(view.group_id, None);
        assert_eq!(view.nested_sequence_id, None);
        assert_eq!(view.nested_sequence_name, None);

        // Sanitize trims direct writes and clears blanks.
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.group_id = Some("  av-2 ".to_string());
        view.nested_sequence_id = Some("   ".to_string());
        view.nested_sequence_name = Some(" Nest ".to_string());
        view.sanitize();
        assert_eq!(view.group_id.as_deref(), Some("av-2"));
        assert_eq!(view.nested_sequence_id, None);
        assert_eq!(view.nested_sequence_name.as_deref(), Some("Nest"));
    }

    #[test]
    fn linked_and_nested_snapshots_are_never_written_back() {
        // Even a mutated snapshot must not reach the model clip:
        // `group_id`/`media_id`/`metadata` are preserved untouched.
        let mut clip = sample_model_clip();
        clip.group_id = Some("av-1".to_string());
        clip.media_id = "compound:seq-2".to_string();
        clip.metadata = Some(serde_json::json!({"compoundClipName": "Intro Nest"}));
        let metadata_before = clip.metadata.clone();

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.group_id = Some("changed".to_string());
        view.nested_sequence_id = Some("seq-other".to_string());
        view.nested_sequence_name = Some("Changed".to_string());
        view.apply_to_model_clip(&mut clip);

        assert_eq!(clip.group_id.as_deref(), Some("av-1"));
        assert_eq!(clip.media_id, "compound:seq-2");
        assert_eq!(clip.metadata, metadata_before);
    }

    #[test]
    fn linked_and_nested_sections_smoke_render() {
        // Headless render of the standalone model-clip sections —
        // logic smoke only: no interaction is simulated and rendering
        // alone must not mutate the clip or the sequence list.
        let mut clip = sample_model_clip();
        clip.group_id = Some("av-1".to_string());
        clip.media_id = "compound:seq-2".to_string();
        clip.metadata = Some(serde_json::json!({
            "compoundClipName": "Intro Nest"
        }));
        let sequences: Vec<(String, String)> = vec![
            ("seq-1".to_string(), "Sequence 1".to_string()),
            ("seq-2".to_string(), "Intro Nest".to_string()),
            ("seq-3".to_string(), String::new()),
        ];
        let sequences_before = sequences.clone();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_linked_section(ui, &clip);
                render_nested_sequence_section(ui, &clip, &sequences);
                // Empty list: label-only form renders too.
                render_nested_sequence_section(ui, &clip, &[]);
            });
        });
        assert_eq!(clip.group_id.as_deref(), Some("av-1"));
        assert_eq!(clip.media_id, "compound:seq-2");
        assert_eq!(sequences, sequences_before);

        // Ordinary clip: both sections render nothing (no panic).
        let plain = sample_model_clip();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_linked_section(ui, &plain);
                render_nested_sequence_section(ui, &plain, &sequences);
            });
        });

        // The full inspector renders the wired sections (from the
        // view snapshots) without dropping state.
        let mut selected = Some(ClipPropsView::from_model_clip(&clip));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.group_id.as_deref(), Some("av-1"));
        assert_eq!(view.nested_sequence_id.as_deref(), Some("seq-2"));
        assert_eq!(view.nested_sequence_name.as_deref(), Some("Intro Nest"));
    }

    #[test]
    fn kind_gates_match_controls() {
        assert!(ClipKind::Audio.is_audio());
        assert!(!ClipKind::Video.is_audio());
        // The Audio section (volume/pan/mute) shows for audio and video
        // clips, which both carry sound in the unified model clip.
        assert!(ClipKind::Audio.has_audio());
        assert!(ClipKind::Video.has_audio());
        assert!(!ClipKind::Image.has_audio());
        assert!(!ClipKind::Text.has_audio());
        assert!(!ClipKind::Audio.is_visual());
        assert!(ClipKind::Text.is_visual());
        assert!(ClipKind::Text.is_text());
        assert!(!ClipKind::Video.is_text());
    }

    /// Fully constructed model clip (no `Default` on `model::Clip` /
    /// `model::Transform`, so every field is spelled out).
    fn sample_model_clip() -> crate::model::Clip {
        use std::collections::BTreeMap;

        crate::model::Clip {
            id: "clip-1".to_string(),
            media_id: "media-1".to_string(),
            track_id: "track-1".to_string(),
            start_time: 1.0,
            duration: 4.0,
            in_point: 0.0,
            out_point: 4.0,
            effects: Vec::new(),
            audio_effects: Vec::new(),
            transform: crate::model::Transform {
                position: crate::model::Point { extra: std::collections::BTreeMap::new(), x: 12.5, y: -7.25 },
                scale: crate::model::Point { extra: std::collections::BTreeMap::new(), x: 1.5, y: 1.5 },
                rotation: -30.0,
                anchor: crate::model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                opacity: 0.8,
                border_radius: None,
                fit_mode: None,
                rotate_3d: None,
                perspective: None,
                transform_style: None,
                crop: None,
                extra: BTreeMap::default(),
            },
            blend_mode: None,
            // TS 0..100 scale: factor 0.5, so effective opacity is
            // transform.opacity (0.8) * 0.5 = 0.4.
            blend_opacity: Some(50.0),
            color_grading: None,
            volume: 0.6,
            surround_pan: None,
            channel_map: None,
            fade: None,
            automation: None,
            keyframes: Vec::new(),
            speed: None,
            reversed: None,
            smooth_slow_mo: None,
            time_interpolation: None,
            interpolation_quality: None,
            stabilization: None,
            emphasis_animation: None,
            chroma_key: None,
            object_removal: None,
            speed_keyframes: None,
            freeze_frames: None,
            pitch_correction: None,
            color_interpretation: None,
            ocio_input_space: None,
            audio_type: None,
            audio_track_index: None,
            label: None,
            markers: None,
            metadata: None,
            group_id: None,
            extra: BTreeMap::default(),
        }
    }

    #[test]
    fn from_model_clip_maps_model_fields() {
        let clip = sample_model_clip();

        let view = ClipPropsView::from_model_clip(&clip);
        // No name/kind on model::Clip: media_id fallback + Video default.
        assert_eq!(view.name, "media-1");
        assert_eq!(view.kind, ClipKind::Video);
        // Timing reads straight from the model clip (start 1.0, dur 4.0).
        assert_eq!(view.start_sec, 1.0);
        assert_eq!(view.duration_sec, 4.0);
        assert_eq!(view.position_x, 12.5);
        assert_eq!(view.position_y, -7.25);
        assert_eq!(view.scale_percent, 150.0); // legacy mirror of scale.x 1.5 * 100
        assert_eq!(view.scale_x_percent, 150.0); // transform.scale.x 1.5 * 100
        assert_eq!(view.scale_y_percent, 150.0); // transform.scale.y 1.5 * 100
        // No lock field on model::Transform: neutral view defaults.
        assert!(!view.lock_aspect);
        assert_eq!(view.lock_ratio, DEFAULT_LOCK_RATIO);
        assert_eq!(view.rotation_degrees, -30.0);
        // Effective opacity: transform.opacity 0.8 * (blend_opacity 50 / 100).
        assert!((view.opacity - 0.4).abs() < 1e-6, "opacity = {}", view.opacity);
        assert_eq!(view.volume, 0.6);
        // No pan effect / muted field on the sample clip: neutral defaults.
        assert_eq!(view.pan, DEFAULT_PAN);
        assert!(!view.muted);
        // No speed fields on the sample clip (T2285): neutral rate, no ramp.
        assert_eq!(view.speed_rate, crate::speed::DEFAULT_RATE);
        assert!(view.speed_keyframes.is_empty());
        assert_eq!(view.text_content, "");
        // model::Clip carries no text style: neutral text defaults.
        assert_eq!(view.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(view.align, DEFAULT_ALIGN);
        assert!(!view.show_background);
        assert_eq!(view.background_color, [0.0, 0.0, 0.0, 1.0]);

        // Caller-supplied media/track context wins over the defaults.
        let audio =
            ClipPropsView::from_model_clip_with_context(&clip, ClipKind::Audio, "take.wav");
        assert_eq!(audio.kind, ClipKind::Audio);
        assert_eq!(audio.name, "take.wav");
        assert_eq!(
            ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Image).name,
            "media-1"
        );
    }

    #[test]
    fn model_clip_round_trip_through_view() {
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Video);
        // View-only: model::Clip has no name field to write this back to.
        view.name = "Renamed".to_string();
        view.position_x = 20.0;
        view.position_y = -3.0;
        // Legacy uniform edit: both axes (unlocked).
        view.set_scale_percent(200.0);
        view.rotation_degrees = 45.0;
        view.opacity = 0.2;
        view.volume = 0.75;
        view.set_start_sec(2.0);
        view.set_duration_sec(6.0);

        view.apply_to_model_clip(&mut clip);

        assert_eq!(clip.transform.position.x, 20.0);
        assert_eq!(clip.transform.position.y, -3.0);
        assert_eq!(clip.transform.scale.x, 2.0); // 200% / 100
        assert_eq!(clip.transform.scale.y, 2.0);
        assert_eq!(clip.transform.rotation, 45.0);
        // Back-solved: view 0.2 / factor (50 / 100 = 0.5) = 0.4, with the
        // blend opacity itself preserved untouched on its 0..100 scale.
        // Tolerance is 1e-6, not tighter: the view stores opacity as f32,
        // so the widened f64 result differs from decimal 0.4 by ~6e-9.
        assert!(
            (clip.transform.opacity - 0.4).abs() < 1e-6,
            "transform.opacity = {}",
            clip.transform.opacity
        );
        assert_eq!(clip.blend_opacity, Some(50.0));
        assert_eq!(clip.volume, 0.75);
        // Identity untouched by the adapter; timing written back as
        // edited.
        assert_eq!(clip.id, "clip-1");
        assert_eq!(clip.media_id, "media-1");
        assert_eq!(clip.track_id, "track-1");
        assert_eq!(clip.start_time, 2.0);
        assert_eq!(clip.duration, 6.0);
        // Plain trim: in/out points are not moved by a timing edit.
        assert_eq!(clip.in_point, 0.0);
        assert_eq!(clip.out_point, 4.0);

        // Model -> view again yields the edited values (round trip).
        let view2 = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Video);
        assert_eq!(view2.start_sec, 2.0);
        assert_eq!(view2.duration_sec, 6.0);
        assert_eq!(view2.position_x, 20.0);
        assert_eq!(view2.position_y, -3.0);
        assert_eq!(view2.scale_percent, 200.0);
        assert_eq!(view2.scale_x_percent, 200.0);
        assert_eq!(view2.scale_y_percent, 200.0);
        assert_eq!(view2.rotation_degrees, 45.0);
        assert!((view2.opacity - 0.2).abs() < 1e-6, "opacity = {}", view2.opacity);
        assert_eq!(view2.volume, 0.75);
    }

    #[test]
    fn blend_opacity_factor_matches_ts_scale() {
        // 0..100 scale -> 0..1 factor, clamped; absent/non-finite neutral.
        assert_eq!(blend_opacity_factor(Some(50.0)), 0.5);
        assert_eq!(blend_opacity_factor(Some(100.0)), 1.0);
        assert_eq!(blend_opacity_factor(Some(0.0)), 0.0);
        assert_eq!(blend_opacity_factor(Some(250.0)), 1.0);
        assert_eq!(blend_opacity_factor(Some(-5.0)), 0.0);
        assert_eq!(blend_opacity_factor(None), 1.0);
        assert_eq!(blend_opacity_factor(Some(f64::NAN)), 1.0);
    }

    #[test]
    fn blend_opacity_none_writes_transform_opacity_directly() {
        let mut clip = sample_model_clip();
        clip.blend_opacity = None;

        let view = ClipPropsView::from_model_clip(&clip);
        // Effective opacity is transform.opacity itself (0.8).
        assert!((view.opacity - 0.8).abs() < 1e-6, "opacity = {}", view.opacity);

        let mut view = view;
        view.opacity = 0.3;
        view.apply_to_model_clip(&mut clip);

        assert_eq!(clip.blend_opacity, None);
        // 1e-6 (not 1e-9): view.opacity is f32, so `0.3` reaches the model
        // widened as 0.3000000119..., ~1.2e-8 from f64 0.3.
        assert!(
            (clip.transform.opacity - 0.3).abs() < 1e-6,
            "transform.opacity = {}",
            clip.transform.opacity
        );
    }

    #[test]
    fn blend_opacity_zero_leaves_transform_opacity_unchanged() {
        let mut clip = sample_model_clip();
        clip.blend_opacity = Some(0.0);

        let mut view = ClipPropsView::from_model_clip(&clip);
        // Rendered always transparent at a zero blend factor.
        assert_eq!(view.opacity, 0.0);

        view.opacity = 0.6;
        view.apply_to_model_clip(&mut clip);

        // Slider is inert: transform.opacity is left as it was.
        assert_eq!(clip.transform.opacity, 0.8);
        assert_eq!(clip.blend_opacity, Some(0.0));
    }

    #[test]
    fn blend_opacity_factor_below_view_clamps_transform_at_one() {
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        // View opacity 0.8 exceeds the 0.5 factor: 0.8 / 0.5 = 1.6,
        // clamped to 1.0, so the effective opacity saturates at 0.5.
        view.opacity = 0.8;
        view.apply_to_model_clip(&mut clip);

        assert_eq!(clip.transform.opacity, 1.0);
        assert_eq!(clip.blend_opacity, Some(50.0));
        let view2 = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view2.opacity, 0.5);
    }

    #[test]
    fn kind_from_media_and_track_type_context() {
        assert_eq!(
            ClipKind::from(crate::model::MediaType::Video),
            ClipKind::Video
        );
        assert_eq!(
            ClipKind::from(crate::model::MediaType::Audio),
            ClipKind::Audio
        );
        assert_eq!(
            ClipKind::from(crate::model::MediaType::Image),
            ClipKind::Image
        );
        assert_eq!(
            ClipKind::from(crate::model::TrackType::Text),
            ClipKind::Text
        );
        // No dedicated graphics kind: closest visual, non-text kind.
        assert_eq!(
            ClipKind::from(crate::model::TrackType::Graphics),
            ClipKind::Image
        );
    }

    // --- transform preset persistence (props_to_json / props_from_json) ---

    #[test]
    fn preset_roundtrip_full_view_preserves_all_fields() {
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.position_x = 12.5;
        view.position_y = -7.25;
        view.set_scale_x(150.5);
        view.set_scale_y(75.25);
        view.rotation_degrees = -30.5;
        view.opacity = 0.4;
        view.set_start_sec(2.5);
        view.set_duration_sec(3.25);
        // Fields outside the preset subset must not affect the round trip.
        view.volume = 0.25;
        view.sanitize();

        let json = props_to_json(&view);
        // Pretty JSON object with exactly the documented snake_case keys.
        let parsed: serde_json::Value =
            serde_json::from_str(&json).expect("preset is valid JSON");
        let object = parsed.as_object().expect("preset is an object");
        for key in [
            "position_x",
            "position_y",
            "scale_x_percent",
            "scale_y_percent",
            "rotation_degrees",
            "opacity",
            "start_sec",
            "duration_sec",
        ] {
            assert!(object.contains_key(key), "missing key {key} in {json}");
        }
        assert_eq!(object.len(), 8, "unexpected extra keys in {json}");

        let loaded = props_from_json(&json).expect("preset parses");
        assert_eq!(loaded.position_x, view.position_x);
        assert_eq!(loaded.position_y, view.position_y);
        assert_eq!(loaded.scale_x_percent, view.scale_x_percent);
        assert_eq!(loaded.scale_y_percent, view.scale_y_percent);
        assert_eq!(loaded.scale_percent, view.scale_x_percent);
        assert_eq!(loaded.rotation_degrees, view.rotation_degrees);
        assert_eq!(loaded.opacity, view.opacity);
        assert_eq!(loaded.start_sec, view.start_sec);
        assert_eq!(loaded.duration_sec, view.duration_sec);
    }

    #[test]
    fn preset_partial_json_fills_missing_fields_from_defaults() {
        let loaded = props_from_json(r#"{"opacity": 0.5}"#).expect("partial preset parses");

        assert_eq!(loaded.opacity, 0.5);
        // Everything not present comes from the `::new()` defaults.
        let defaults = ClipPropsView::new(ClipKind::Video, String::new());
        assert_eq!(loaded.position_x, defaults.position_x);
        assert_eq!(loaded.position_y, defaults.position_y);
        assert_eq!(loaded.scale_x_percent, defaults.scale_x_percent);
        assert_eq!(loaded.scale_y_percent, defaults.scale_y_percent);
        assert_eq!(loaded.scale_percent, defaults.scale_percent);
        assert_eq!(loaded.rotation_degrees, defaults.rotation_degrees);
        assert_eq!(loaded.start_sec, defaults.start_sec);
        assert_eq!(loaded.duration_sec, defaults.duration_sec);
        assert_eq!(loaded.duration_sec, DEFAULT_DURATION_SEC);
        assert_eq!(loaded.kind, defaults.kind);
        assert_eq!(loaded.name, defaults.name);
    }

    #[test]
    fn preset_wrong_type_is_err_naming_the_field() {
        let err = props_from_json(r#"{"opacity": "half"}"#).unwrap_err();
        assert!(err.contains("opacity"), "error should name field: {err}");

        let err = props_from_json(r#"{"position_x": true}"#).unwrap_err();
        assert!(
            err.contains("position_x"),
            "error should name field: {err}"
        );

        let err = props_from_json(r#"{"duration_sec": null}"#).unwrap_err();
        assert!(
            err.contains("duration_sec"),
            "error should name field: {err}"
        );

        // Non-finite / overflowing numbers are rejected, not sanitized.
        assert!(props_from_json(r#"{"opacity": 1e999}"#).is_err());
    }

    #[test]
    fn preset_unknown_fields_are_ignored() {
        let loaded = props_from_json(
            r#"{"opacity": 0.5, "bogus": 123, "nested": {"x": 1}, "scale_percent": 999, "name": "nope"}"#,
        )
        .expect("unknown fields do not fail parsing");

        assert_eq!(loaded.opacity, 0.5);
        // Unknown keys overlay nothing: defaults (and the derived
        // `scale_percent` mirror) are untouched.
        assert_eq!(loaded.scale_x_percent, 100.0);
        assert_eq!(loaded.scale_percent, 100.0);
        assert_eq!(loaded.position_x, 0.0);
        assert_eq!(loaded.name, "");
    }

    #[test]
    fn preset_sanitizes_out_of_range_finite_values() {
        let loaded = props_from_json(
            r#"{"opacity": 2.0, "scale_x_percent": 9999.0, "rotation_degrees": 270.0, "duration_sec": 0.0, "start_sec": -3.0}"#,
        )
        .expect("finite out-of-range values parse");
        assert_eq!(loaded.opacity, MAX_OPACITY);
        assert_eq!(loaded.scale_x_percent, MAX_SCALE_PERCENT);
        assert_eq!(loaded.rotation_degrees, MAX_ROTATION_DEGREES);
        assert_eq!(loaded.duration_sec, MIN_CLIP_DURATION_SEC);
        assert_eq!(loaded.start_sec, DEFAULT_START_SEC);
    }

    #[test]
    fn preset_timing_aliases_are_accepted_on_input() {
        let loaded = props_from_json(r#"{"start": 2.5, "duration": 3.5}"#)
            .expect("timing aliases parse");
        assert_eq!(loaded.start_sec, 2.5);
        assert_eq!(loaded.duration_sec, 3.5);

        // The canonical key wins when both are present.
        let loaded =
            props_from_json(r#"{"start_sec": 1.0, "start": 2.5}"#).expect("canonical wins");
        assert_eq!(loaded.start_sec, 1.0);
    }

    #[test]
    fn preset_file_roundtrip_and_missing_parent_is_err() {
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.position_x = 10.0;
        view.opacity = 0.25;
        view.set_duration_sec(4.5);
        view.sanitize();

        let dir = std::env::temp_dir();
        let path =
            dir.join(format!("openreel-inspector-preset-test-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);

        save_props_preset(&path, &view).expect("preset saves");
        let contents = std::fs::read_to_string(&path).expect("preset file reads");
        assert_eq!(contents, props_to_json(&view));

        let loaded = load_props_preset(&path).expect("preset loads");
        assert_eq!(loaded.position_x, view.position_x);
        assert_eq!(loaded.opacity, view.opacity);
        assert_eq!(loaded.duration_sec, view.duration_sec);
        let _ = std::fs::remove_file(&path);

        // Thin wrapper: parent directory is not created.
        let missing_parent = dir
            .join(format!("openreel-inspector-preset-no-dir-{}", std::process::id()))
            .join("preset.json");
        assert!(save_props_preset(&missing_parent, &view).is_err());
        // A missing file is an `Err`, not a default view.
        assert!(load_props_preset(&missing_parent).is_err());
    }

    // --- dirty detection / sync-back guard (changed_fields et al.) ---

    #[test]
    fn changed_fields_identical_view_has_no_changes() {
        let clip = sample_model_clip();
        let view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));

        // Name/kind context supplied by the caller is not compared
        // against the model clip, so it cannot read as dirty either.
        let contextual =
            ClipPropsView::from_model_clip_with_context(&clip, ClipKind::Audio, "take.wav");
        assert_eq!(changed_fields(&contextual, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&contextual, &clip));
    }

    #[test]
    fn changed_fields_detects_each_model_backed_field_flip() {
        let clip = sample_model_clip(); // start 1, dur 4, pos 12.5/-7.25,
                                        // scale 150/150, rot -30, eff. opacity 0.4, vol 0.6

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.start_sec = 2.0;
        assert_eq!(changed_fields(&view, &clip), vec!["start_sec"]);
        assert!(has_unsynced_changes(&view, &clip));

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.duration_sec = 5.0;
        assert_eq!(changed_fields(&view, &clip), vec!["duration_sec"]);

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.position_x = 13.5;
        assert_eq!(changed_fields(&view, &clip), vec!["position_x"]);

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.position_y = -6.25;
        assert_eq!(changed_fields(&view, &clip), vec!["position_y"]);

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.scale_x_percent = 160.0;
        assert_eq!(changed_fields(&view, &clip), vec!["scale_x_percent"]);

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.scale_y_percent = 160.0;
        assert_eq!(changed_fields(&view, &clip), vec!["scale_y_percent"]);

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.rotation_degrees = -29.0;
        assert_eq!(changed_fields(&view, &clip), vec!["rotation_degrees"]);

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.opacity = 0.5;
        assert_eq!(changed_fields(&view, &clip), vec!["opacity"]);

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.volume = 0.7;
        assert_eq!(changed_fields(&view, &clip), vec!["volume"]);

        // Pan (T2233): absent pan effect derives center, so a pan
        // flip reports only `pan`.
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.pan = -0.5;
        assert_eq!(changed_fields(&view, &clip), vec!["pan"]);
        assert!(has_unsynced_changes(&view, &clip));

        // Stabilization (T2057): absent model value derives the
        // default (disabled, 0.5), so each field reports only when it
        // itself differs.
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.stabilization.enabled = true;
        assert_eq!(
            changed_fields(&view, &clip),
            vec!["stabilization_enabled"]
        );

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.stabilization.smoothness = 0.9;
        assert_eq!(
            changed_fields(&view, &clip),
            vec!["stabilization_smoothness"]
        );

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.stabilization.enabled = true;
        view.stabilization.smoothness = 0.9;
        assert_eq!(
            changed_fields(&view, &clip),
            vec!["stabilization_enabled", "stabilization_smoothness"]
        );

        // Multiple flips report in deterministic field order,
        // regardless of the order they were edited in.
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.volume = 0.7;
        view.opacity = 0.5;
        view.start_sec = 2.0;
        view.pan = 0.5;
        assert_eq!(
            changed_fields(&view, &clip),
            vec!["start_sec", "opacity", "volume", "pan"]
        );

        // The comparison is symmetric: a model-side change (here the
        // blend factor moving the effective opacity 0.4 -> 0.8) is
        // detected against the unchanged view too.
        let mut moved = sample_model_clip();
        moved.blend_opacity = Some(100.0);
        let view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(changed_fields(&view, &moved), vec!["opacity"]);
    }

    #[test]
    fn changed_fields_ignores_view_only_fields_and_scale_mirror() {
        let clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);

        // Every view-only field flipped; none has a model counterpart.
        view.name = "Renamed".to_string();
        view.kind = ClipKind::Audio;
        view.lock_aspect = true;
        view.lock_ratio = 2.0;
        view.preserve_end = true;
        view.muted = true;
        // Section-tab navigation (T2396) is view-only too.
        view.inspector_tab = 3;
        view.text_content = "hello".to_string();
        view.font_size = 99.0;
        view.font_family = "Lora".to_string();
        view.align = "left".to_string();
        view.show_background = true;
        view.background_color = [1.0, 0.0, 0.0, 1.0];
        // `pan` (model-backed since T2233) and `stabilization`
        // (model-backed since T2057) are covered by their own tests;
        // they are deliberately not flipped here.
        // The legacy mirror is derived from scale_x_percent and
        // ignored on write-back, so a stale direct write is not dirty.
        view.scale_percent = 42.0;

        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
    }

    #[test]
    fn changed_fields_sanitized_equal_values_are_not_changes() {
        // NaN/infinite view values sanitize to the neutral fallbacks,
        // matching a model clip already holding those values.
        let mut clip = sample_model_clip();
        clip.start_time = 0.0;
        clip.transform.position = crate::model::Point { extra: std::collections::BTreeMap::new(), x: 0.0, y: 0.0 };
        clip.transform.rotation = 0.0;
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.start_sec = f64::NAN;
        view.position_x = f32::NAN;
        view.position_y = f32::INFINITY;
        view.rotation_degrees = f32::NAN;
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());

        // Non-finite duration/scale/volume/opacity on the view vs the
        // neutral model values (1 s, 100%, volume 1, opacity 1).
        let mut clip = sample_model_clip();
        clip.duration = DEFAULT_DURATION_SEC;
        clip.transform.scale = crate::model::Point { extra: std::collections::BTreeMap::new(), x: 1.0, y: 1.0 };
        clip.transform.opacity = 1.0;
        clip.blend_opacity = None;
        clip.volume = 1.0;
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.duration_sec = f64::NAN;
        view.scale_x_percent = f32::NAN;
        view.scale_y_percent = f32::INFINITY;
        view.opacity = f32::INFINITY;
        view.volume = f32::NAN;
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());

        // Out-of-range view values saturate exactly onto model values
        // already at (or sanitizing to) the same bound.
        let mut clip = sample_model_clip();
        clip.start_time = 0.0;
        clip.duration = 0.0; // sanitizes to the 0.1 floor, like the view below
        clip.transform.scale = crate::model::Point { extra: std::collections::BTreeMap::new(), x: 4.0, y: 0.05 };
        clip.transform.rotation = MAX_ROTATION_DEGREES as f64;
        clip.transform.opacity = 1.0;
        clip.blend_opacity = None;
        clip.volume = 0.0;
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.start_sec = -5.0;
        view.duration_sec = 0.0;
        view.scale_x_percent = 999.0;
        view.scale_y_percent = 0.0;
        view.rotation_degrees = 270.0;
        view.opacity = 2.0;
        view.volume = -1.0;
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));

        // Both sides sanitize: a model clip full of non-finite values
        // reads as the neutral defaults a fresh view already holds.
        let mut clip = sample_model_clip();
        clip.start_time = f64::NAN;
        clip.duration = f64::INFINITY;
        clip.transform.position = crate::model::Point { extra: std::collections::BTreeMap::new(),
            x: f64::NAN,
            y: f64::INFINITY,
        };
        clip.transform.scale = crate::model::Point { extra: std::collections::BTreeMap::new(), x: f64::NAN, y: f64::NAN };
        clip.transform.rotation = f64::INFINITY;
        clip.transform.opacity = f64::NAN;
        clip.blend_opacity = None;
        clip.volume = f64::INFINITY;
        let view = ClipPropsView::new(ClipKind::Video, "clip");
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());

        // Stabilization sanitizes the same way (T2057): a NaN view
        // smoothness falls back to the default the absent model value
        // derives, and an out-of-range smoothness saturates onto a
        // model strength already at the bound — neither is a change.
        let clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.stabilization.smoothness = f32::NAN;
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());

        let mut clip = sample_model_clip();
        clip.stabilization =
            Some(serde_json::json!({"enabled": true, "strength": 100.0}));
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.stabilization.smoothness = 2.0;
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
    }

    #[test]
    fn refreshed_from_model_blocks_dirty_view_without_touching_it() {
        let clip = sample_model_clip();
        let mut view =
            ClipPropsView::from_model_clip_with_context(&clip, ClipKind::Audio, "take.wav");
        // Mute/text are view-only edits a wholesale rebuild would
        // clobber; pan is model-backed since T2233 and also blocks.
        view.pan = -0.5;
        view.muted = true;
        view.text_content = "hello".to_string();
        // A model-backed edit not yet applied to the clip.
        view.volume = 0.9;
        // A stabilization-only edit is model-backed too (T2057), so it
        // also blocks the refresh via `has_unsynced_changes`.
        view.stabilization.smoothness = 0.9;
        // Likewise a speed-rate-only edit (model-backed since
        // T2335): it dirties the view and blocks the refresh.
        view.speed_rate = 2.5;
        let before = view.clone();

        assert!(has_unsynced_changes(&view, &clip));
        assert!(!refreshed_from_model(&mut view, &clip));
        assert_eq!(view, before);
        assert_eq!(view.volume, 0.9);
        assert_eq!(view.stabilization.smoothness, 0.9);
        assert_eq!(view.pan, -0.5);
        assert_eq!(view.speed_rate, 2.5);
    }

    #[test]
    fn refreshed_from_model_canonicalizes_clean_view_and_preserves_view_only() {
        // Model clip sitting exactly on the neutral/sanitized values.
        let mut clip = sample_model_clip();
        clip.start_time = 0.0;
        clip.duration = DEFAULT_DURATION_SEC;
        clip.transform.position = crate::model::Point { extra: std::collections::BTreeMap::new(), x: 0.0, y: 0.0 };
        clip.transform.scale = crate::model::Point { extra: std::collections::BTreeMap::new(), x: 1.0, y: 1.0 };
        clip.transform.rotation = 0.0;
        clip.transform.opacity = 1.0;
        clip.blend_opacity = None;
        clip.volume = 1.0;

        let mut view =
            ClipPropsView::from_model_clip_with_context(&clip, ClipKind::Audio, "take.wav");
        view.muted = true;
        view.text_content = "hello".to_string();
        view.lock_aspect = true;
        view.lock_ratio = 2.0;
        // Raw writes that sanitize to the model values (not dirty),
        // plus a stale legacy scale mirror.
        view.start_sec = -3.0;
        view.duration_sec = f64::NAN;
        view.position_x = f32::NAN;
        view.scale_x_percent = f32::NAN;
        view.scale_percent = 42.0;
        view.rotation_degrees = f32::NAN;
        view.opacity = 2.0;
        view.volume = f32::INFINITY;
        // Absent model stabilization derives the default smoothness,
        // so a NaN write sanitizes clean (T2057).
        view.stabilization.smoothness = f32::NAN;
        // Pan is model-backed since T2233: the model has no pan
        // effect (center), so a NaN write sanitizes clean too, and a
        // clean refresh canonicalizes it below.
        view.pan = f32::NAN;
        // Speed rate is model-backed since T2335: the model clip
        // has no `speed` (`None` -> `1.0`), so a NaN write sanitizes
        // clean too and canonicalizes below. The preview-only ramp
        // snapshot is not in the model-backed set, so it is
        // preserved untouched by the refresh.
        view.speed_rate = f64::NAN;
        view.speed_keyframes = vec![crate::speed::SpeedKey {
            time_sec: 0.0,
            rate: 0.5,
        }];
        assert!(!has_unsynced_changes(&view, &clip));

        assert!(refreshed_from_model(&mut view, &clip));

        // Model-backed fields canonicalized to the model values.
        assert_eq!(view.start_sec, 0.0);
        assert_eq!(view.duration_sec, DEFAULT_DURATION_SEC);
        assert_eq!(view.position_x, 0.0);
        assert_eq!(view.scale_x_percent, 100.0);
        assert_eq!(view.scale_percent, 100.0);
        assert_eq!(view.rotation_degrees, 0.0);
        assert_eq!(view.opacity, 1.0);
        assert_eq!(view.volume, 1.0);
        assert_eq!(view.pan, DEFAULT_PAN);
        assert_eq!(view.speed_rate, crate::speed::DEFAULT_RATE);
        assert_eq!(view.stabilization, StabilizationState::default());
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        // Preview-only ramp snapshot preserved, not canonicalized.
        assert_eq!(view.speed_keyframes.len(), 1);

        // Context / view-only state preserved, not rebuilt away.
        assert_eq!(view.name, "take.wav");
        assert_eq!(view.kind, ClipKind::Audio);
        assert!(view.muted);
        assert_eq!(view.text_content, "hello");
        assert!(view.lock_aspect);
        assert_eq!(view.lock_ratio, 2.0);

        // A perfectly identical clean view also refreshes (true) and
        // is left value-identical.
        let clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        let before = view.clone();
        assert!(refreshed_from_model(&mut view, &clip));
        assert_eq!(view, before);
    }

    #[test]
    fn inspector_view_is_modified_identical_views_are_unmodified() {
        let clip = sample_model_clip();
        let baseline = ClipPropsView::from_model_clip(&clip);
        let current = baseline.clone();
        assert!(!inspector_view_is_modified(&current, &baseline));
        assert_eq!(count_changed_fields(&current, &baseline), 0);
    }

    #[test]
    fn inspector_view_is_modified_detects_one_model_backed_field_change() {
        let clip = sample_model_clip(); // start 1, vol 0.6
        let baseline = ClipPropsView::from_model_clip(&clip);

        // `start_sec` is covered by changed_fields, so this counts.
        let mut current = baseline.clone();
        current.start_sec = 2.0;
        assert!(inspector_view_is_modified(&current, &baseline));
        assert_eq!(count_changed_fields(&current, &baseline), 1);

        current.volume = 0.7;
        assert!(inspector_view_is_modified(&current, &baseline));
        assert_eq!(count_changed_fields(&current, &baseline), 2);
    }

    #[test]
    fn inspector_view_is_modified_ignores_name_only_change() {
        // `name` is view-only and absent from the changed_fields
        // list, so a name-only change is not a modification.
        let clip = sample_model_clip();
        let baseline = ClipPropsView::from_model_clip(&clip);
        let mut current = baseline.clone();
        current.name = "Renamed".to_string();
        assert!(!inspector_view_is_modified(&current, &baseline));
        assert_eq!(count_changed_fields(&current, &baseline), 0);
    }

    // --- speed-ramp key mapping + alignment (T1665) ---

    fn sample_speed_keyframe(
        id: &str,
        time: f64,
        speed: f64,
        easing: &str,
    ) -> crate::model::SpeedKeyframe {
        crate::model::SpeedKeyframe {
            id: id.to_string(),
            time,
            speed,
            easing: easing.to_string(),
            extra: Default::default(),
        }
    }

    #[test]
    fn speed_keyframes_from_model_maps_sanitizes_and_handles_none() {
        // No ramp on the model clip: empty key list.
        let mut clip = sample_model_clip();
        assert_eq!(
            speed_keyframes_from_model(&clip),
            Vec::<crate::speed::SpeedKey>::new()
        );

        clip.speed_keyframes = Some(vec![
            sample_speed_keyframe("b", 2.0, 2.0, "linear"),
            sample_speed_keyframe("a", 0.0, 0.5, "ease-in"),
            sample_speed_keyframe("bad", -1.0, 1.0, "linear"),
            sample_speed_keyframe("hot", 3.0, 99.0, "linear"),
            sample_speed_keyframe("dup", 2.0, 0.25, "linear"),
        ]);
        // Sorted ascending, invalid time dropped, rate clamped to the
        // 4.0 maximum, duplicate time 2.0 keeps the first key (2.0x).
        // Ids/easings do not survive onto SpeedKey.
        assert_eq!(
            speed_keyframes_from_model(&clip),
            vec![
                crate::speed::SpeedKey {
                    time_sec: 0.0,
                    rate: 0.5
                },
                crate::speed::SpeedKey {
                    time_sec: 2.0,
                    rate: 2.0
                },
                crate::speed::SpeedKey {
                    time_sec: 3.0,
                    rate: 4.0
                },
            ]
        );
        // Read-only: the model clip is untouched.
        assert_eq!(clip.speed_keyframes.as_ref().expect("ramp kept").len(), 5);
    }

    #[test]
    fn speed_keyframes_roundtrip_preserves_clip_fields_and_ids_by_index() {
        let mut clip = sample_model_clip();
        clip.extra
            .insert("sentinel".to_string(), serde_json::json!({"keep": 42}));
        clip.speed_keyframes = Some(vec![
            sample_speed_keyframe("keep-a", 0.0, 0.5, "ease-in"),
            sample_speed_keyframe("keep-b", 2.0, 2.0, "linear"),
        ]);
        let before_extra = clip.extra.clone();

        let keys = speed_keyframes_from_model(&clip);
        apply_speed_keyframes_to_model(&mut clip, &keys);

        let model_keys = clip.speed_keyframes.as_ref().expect("ramp written back");
        assert_eq!(model_keys.len(), 2);
        // Times/rates round-trip; ids/easings preserved by index match.
        assert_eq!(model_keys[0].id, "keep-a");
        assert_eq!(model_keys[0].time, 0.0);
        assert_eq!(model_keys[0].speed, 0.5);
        assert_eq!(model_keys[0].easing, "ease-in");
        assert_eq!(model_keys[1].id, "keep-b");
        assert_eq!(model_keys[1].time, 2.0);
        assert_eq!(model_keys[1].speed, 2.0);
        assert_eq!(model_keys[1].easing, "linear");
        // Apply overwrites only `speed_keyframes`: the sentinel clip
        // `extra`, identity, base speed, and transform are untouched.
        assert_eq!(clip.extra, before_extra);
        assert_eq!(clip.extra["sentinel"], serde_json::json!({"keep": 42}));
        assert_eq!(clip.id, "clip-1");
        assert_eq!(clip.volume, 0.6);
        assert_eq!(clip.transform.position.x, 12.5);
        assert_eq!(clip.transform.position.y, -7.25);
        assert_eq!(clip.speed, None);
    }

    #[test]
    fn apply_speed_keyframes_mints_ids_sanitizes_and_clears_on_empty() {
        let mut clip = sample_model_clip(); // speed_keyframes: None

        apply_speed_keyframes_to_model(
            &mut clip,
            &[
                crate::speed::SpeedKey {
                    time_sec: 1.0,
                    rate: 99.0,
                },
                crate::speed::SpeedKey {
                    time_sec: -2.0,
                    rate: 1.0,
                },
                crate::speed::SpeedKey {
                    time_sec: 0.0,
                    rate: 0.5,
                },
            ],
        );
        let model_keys = clip.speed_keyframes.as_ref().expect("ramp written");
        // Sorted, invalid dropped, rate clamped; with no prior keys the
        // ids are minted deterministically as "speed-{i}" and the
        // easing as "linear".
        assert_eq!(model_keys.len(), 2);
        assert_eq!(
            (
                model_keys[0].id.as_str(),
                model_keys[0].time,
                model_keys[0].speed,
                model_keys[0].easing.as_str()
            ),
            ("speed-0", 0.0, 0.5, "linear")
        );
        assert_eq!(
            (
                model_keys[1].id.as_str(),
                model_keys[1].time,
                model_keys[1].speed,
                model_keys[1].easing.as_str()
            ),
            ("speed-1", 1.0, 4.0, "linear")
        );

        // Empty (or all-invalid) input clears the ramp to None.
        apply_speed_keyframes_to_model(&mut clip, &[]);
        assert!(clip.speed_keyframes.is_none());
        apply_speed_keyframes_to_model(
            &mut clip,
            &[crate::speed::SpeedKey {
                time_sec: f64::NAN,
                rate: 2.0,
            }],
        );
        assert!(clip.speed_keyframes.is_none());
    }

    #[test]
    fn align_position_sets_one_axis_and_survives_sanitize() {
        assert_eq!(
            (
                ALIGN_POSITION_MIN,
                ALIGN_POSITION_CENTER,
                ALIGN_POSITION_MAX
            ),
            (0.0, 0.5, 1.0)
        );

        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.position_x = 12.5;
        view.position_y = -7.25;

        align_position(&mut view, AlignOp::Left);
        assert_eq!((view.position_x, view.position_y), (0.0, -7.25));
        align_position(&mut view, AlignOp::Center);
        assert_eq!((view.position_x, view.position_y), (0.5, -7.25));
        align_position(&mut view, AlignOp::Right);
        assert_eq!((view.position_x, view.position_y), (1.0, -7.25));
        align_position(&mut view, AlignOp::Top);
        assert_eq!((view.position_x, view.position_y), (1.0, 0.0));
        align_position(&mut view, AlignOp::Middle);
        assert_eq!((view.position_x, view.position_y), (1.0, 0.5));
        align_position(&mut view, AlignOp::Bottom);
        assert_eq!((view.position_x, view.position_y), (1.0, 1.0));

        // The stops are finite positions: sanitize keeps them verbatim.
        view.sanitize();
        assert_eq!((view.position_x, view.position_y), (1.0, 1.0));

        // A non-finite untouched axis is repaired by sanitize to 0.0
        // while the aligned axis stands.
        view.position_y = f32::NAN;
        align_position(&mut view, AlignOp::Right);
        view.sanitize();
        assert_eq!((view.position_x, view.position_y), (1.0, 0.0));
    }

    #[test]
    fn align_position_applies_to_model_clip_through_view() {
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        align_position(&mut view, AlignOp::Center);
        align_position(&mut view, AlignOp::Bottom);
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.transform.position.x, 0.5);
        assert_eq!(clip.transform.position.y, 1.0);
    }

    #[test]
    fn speed_ramp_and_alignment_rows_render_headless() {
        let ctx = egui::Context::default();
        let mut state = crate::speed::SpeedState {
            rate: f64::NAN,
            ..Default::default()
        };
        let keys = [
            crate::speed::SpeedKey {
                time_sec: 0.0,
                rate: 0.5,
            },
            crate::speed::SpeedKey {
                time_sec: 2.0,
                rate: 2.0,
            },
        ];
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.position_x = 12.5;
        view.position_y = -7.25;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_speed_ramp_section(ui, &mut state, 4.0);
                render_speed_ramp_section_with_keys(ui, &mut state, 4.0, &keys);
                // Empty-keys branch (rate label) + degenerate duration.
                render_speed_ramp_section_with_keys(ui, &mut state, f64::NAN, &[]);
                render_alignment_row(ui, &mut view);
            });
        });
        // Sanitized on render; no clicks in a headless pass, so the
        // preset row and alignment buttons leave state/positions alone.
        assert_eq!(state.rate, 1.0);
        assert_eq!((view.position_x, view.position_y), (12.5, -7.25));
    }

    #[test]
    fn speed_fields_seeded_from_model_clip_and_sanitized() {
        // T2285: `from_model_clip*` seeds the Speed section snapshot:
        // base rate from `clip.speed` (clamped), ramp keys sanitized
        // via `speed_keyframes_from_model`.
        let mut clip = sample_model_clip();
        clip.speed = Some(2.5);
        clip.speed_keyframes = Some(vec![
            sample_speed_keyframe("b", 2.0, 2.0, "linear"),
            sample_speed_keyframe("a", 0.0, 0.5, "ease-in"),
            sample_speed_keyframe("bad", -1.0, 1.0, "linear"),
        ]);
        let view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view.speed_rate, 2.5);
        assert_eq!(
            view.speed_keyframes,
            vec![
                crate::speed::SpeedKey {
                    time_sec: 0.0,
                    rate: 0.5
                },
                crate::speed::SpeedKey {
                    time_sec: 2.0,
                    rate: 2.0
                },
            ]
        );

        // Out-of-range stored rate clamps; absent speed/ramp is neutral.
        clip.speed = Some(99.0);
        assert_eq!(
            ClipPropsView::from_model_clip(&clip).speed_rate,
            crate::speed::MAX_RATE
        );
        clip.speed = None;
        clip.speed_keyframes = None;
        let view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view.speed_rate, crate::speed::DEFAULT_RATE);
        assert!(view.speed_keyframes.is_empty());

        // `new`/`Default` views carry the neutral snapshot too.
        assert_eq!(
            ClipPropsView::new(ClipKind::Video, "clip").speed_rate,
            crate::speed::DEFAULT_RATE
        );
        assert!(ClipPropsView::default().speed_keyframes.is_empty());

        // Sanitize repairs a dirty view in place.
        let mut dirty = ClipPropsView::new(ClipKind::Video, "clip");
        dirty.speed_rate = f64::NAN;
        dirty.speed_keyframes = vec![crate::speed::SpeedKey {
            time_sec: -1.0,
            rate: 2.0,
        }];
        dirty.sanitize();
        assert_eq!(dirty.speed_rate, crate::speed::DEFAULT_RATE);
        assert!(dirty.speed_keyframes.is_empty());
    }

    #[test]
    fn speed_rate_edits_write_back_to_model_clip_and_dirty_until_applied() {
        // T2335 (closing the T2285 seam, T2233 pan pattern): the base
        // rate is model-backed — a preset edit dirties the view via
        // `changed_fields` (`"speed_rate"`), `apply_to_model_clip`
        // writes `clip.speed = Some(rate)`, and the view then reads
        // clean, exactly like pan. Ramp keys stay preview-only:
        // clearing the view snapshot neither writes nor reports.
        let mut clip = sample_model_clip();
        clip.speed = Some(1.5);
        clip.speed_keyframes = Some(vec![sample_speed_keyframe("a", 0.0, 0.5, "linear")]);
        let model_keys_before = clip.speed_keyframes.clone();
        let mut view = ClipPropsView::from_model_clip(&clip);
        let baseline = view.clone();
        // A freshly seeded view is clean (no speed dirty entry).
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));

        view.speed_rate = 3.0;
        view.speed_keyframes.clear();
        assert_eq!(changed_fields(&view, &clip), vec!["speed_rate"]);
        assert!(has_unsynced_changes(&view, &clip));
        // The between-views list mirrors `changed_fields` for speed.
        assert_eq!(
            changed_fields_between_views(&view, &baseline),
            vec!["speed_rate"]
        );
        assert!(inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 1);
        // Nothing reaches the model before the apply.
        assert_eq!(clip.speed, Some(1.5));

        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.speed, Some(3.0));
        // Keys are never written back, even when the view snapshot
        // was cleared.
        assert_eq!(clip.speed_keyframes, model_keys_before);
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));

        // Model -> view again: the preset persists.
        let view2 = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view2.speed_rate, 3.0);
        assert_eq!(view2.speed_keyframes.len(), 1);
    }

    #[test]
    fn speed_rate_write_back_is_canonical_and_skips_sanitized_equal() {
        // T2335 canonical compare (mirrors the app Speed window's
        // `speed_state_for_model_clip` derivation, T2244): a
        // representation-only difference never writes or dirties —
        // `None` vs the seeded `1.0`, or an out-of-range stored rate
        // vs its clamped seed — while a real diff writes the
        // sanitized rate.
        let mut clip = sample_model_clip();
        assert_eq!(clip.speed, None);
        let mut view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view.speed_rate, crate::speed::DEFAULT_RATE);
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.speed, None, "neutral rate must not churn None");

        // Non-finite view rate sanitizes onto the seeded default.
        view.speed_rate = f64::NAN;
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.speed, None);

        // Out-of-range stored rate: seed and view both clamp to the
        // max, so still clean and the raw spelling is preserved.
        clip.speed = Some(99.0);
        let view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view.speed_rate, crate::speed::MAX_RATE);
        assert_eq!(clip_speed_rate_from_model(&clip), crate::speed::MAX_RATE);
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.speed, Some(99.0));

        // A real diff writes the *sanitized* rate: out-of-range view
        // input clamps, non-finite falls back to the default.
        clip.speed = Some(1.5);
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.speed_rate = 99.0;
        assert_eq!(changed_fields(&view, &clip), vec!["speed_rate"]);
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.speed, Some(crate::speed::MAX_RATE));

        let mut view = ClipPropsView::from_model_clip(&clip);
        view.speed_rate = f64::NAN;
        assert_eq!(changed_fields(&view, &clip), vec!["speed_rate"]);
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.speed, Some(crate::speed::DEFAULT_RATE));

        // `None` model + a real preset edit materializes `Some(..)`.
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.speed_rate = 2.0;
        assert_eq!(changed_fields(&view, &clip), vec!["speed_rate"]);
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.speed, Some(2.0));
        assert_eq!(
            ClipPropsView::from_model_clip(&clip).speed_rate,
            2.0,
            "preset round-trips model -> view"
        );
    }

    #[test]
    fn render_inspector_with_speed_keyframes_clip_does_not_panic() {
        // T2285 smoke: the full panel mounts the Speed section for a
        // clip carrying a ramp (Video/Audio gate; the other kinds
        // render the rest of the panel without it). No clicks in a
        // headless pass, so the seeded snapshot survives the render.
        let mut clip = sample_model_clip();
        clip.speed = Some(2.0);
        clip.speed_keyframes = Some(vec![
            sample_speed_keyframe("a", 0.0, 0.5, "linear"),
            sample_speed_keyframe("b", 2.0, 2.0, "linear"),
        ]);
        for kind in [
            ClipKind::Video,
            ClipKind::Audio,
            ClipKind::Image,
            ClipKind::Text,
        ] {
            let view = ClipPropsView::from_model_clip_with_kind(&clip, kind);
            let mut selected = Some(view);
            let ctx = egui::Context::default();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_inspector(ui, &mut selected);
                });
            });
            let view = selected.expect("selection survives render");
            assert_eq!(view.speed_rate, 2.0, "kind = {kind:?}");
            assert_eq!(view.speed_keyframes.len(), 2, "kind = {kind:?}");
        }
    }

    #[test]
    fn transition_fields_default_unseeded_and_sanitize_per_kind() {
        // T2331: `model::Clip` has no transition fields and
        // `from_model_clip*` receives no track context, so every
        // constructor starts the Transition snapshot unseeded.
        let clip = sample_model_clip();
        let view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view.transition, None);
        assert_eq!(view.transition_cut_index, None);
        assert_eq!(
            ClipPropsView::new(ClipKind::Video, "clip").transition,
            None
        );
        assert_eq!(
            ClipPropsView::new(ClipKind::Video, "clip").transition_cut_index,
            None
        );
        assert_eq!(ClipPropsView::default().transition, None);
        assert_eq!(ClipPropsView::default().transition_cut_index, None);

        // Sanitize repairs a dirty snapshot in place with the
        // per-kind clamp (Flash caps at 1.0s; FilmBurn floors at
        // 0.25s), leaving a caller-seeded cut index untouched.
        let mut dirty = ClipPropsView::new(ClipKind::Video, "clip");
        dirty.transition = Some(crate::transitions::CutTransition {
                            params: std::collections::BTreeMap::new(),
            kind: crate::transitions::TransitionKind::Flash,
            duration_sec: 2.0,
            alignment: crate::transitions::TransitionAlignment::Center,
        });
        dirty.transition_cut_index = Some(3);
        dirty.sanitize();
        assert_eq!(
            dirty.transition,
            Some(crate::transitions::CutTransition {
                            params: std::collections::BTreeMap::new(),
                kind: crate::transitions::TransitionKind::Flash,
                duration_sec: 1.0,
                alignment: crate::transitions::TransitionAlignment::Center,
            })
        );
        assert_eq!(dirty.transition_cut_index, Some(3));

        dirty.transition = Some(crate::transitions::CutTransition {
                            params: std::collections::BTreeMap::new(),
            kind: crate::transitions::TransitionKind::FilmBurn,
            duration_sec: 0.1,
            alignment: crate::transitions::TransitionAlignment::Center,
        });
        dirty.sanitize();
        assert_eq!(dirty.transition.map(|cut| cut.duration_sec), Some(0.25));
    }

    #[test]
    fn transition_view_edits_are_not_written_back_to_model_clip() {
        // T2331 seam, pinned: inspector Transition edits are
        // view-only. `apply_to_model_clip` has no transition
        // handling — a model clip has no transition storage (cuts
        // live on the track) — so neither `changed_fields` list
        // reports the snapshot and a transition-only edit never
        // dirties the view against the model or a baseline view.
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        let baseline = view.clone();
        view.transition = Some(crate::transitions::CutTransition {
                            params: std::collections::BTreeMap::new(),
            kind: crate::transitions::TransitionKind::DipToBlack,
            duration_sec: 0.5,
            alignment: crate::transitions::TransitionAlignment::Center,
        });
        view.transition_cut_index = Some(2);
        assert!(
            !has_unsynced_changes(&view, &clip),
            "transition-only edit must not count as unsynced"
        );
        assert!(
            !inspector_view_is_modified(&view, &baseline),
            "transition-only edit must not count against a baseline view"
        );
        view.apply_to_model_clip(&mut clip);
        let changed = changed_fields(&view, &clip);
        assert!(
            !changed.contains(&"transition"),
            "changed = {changed:?}"
        );
        assert!(
            !changed.contains(&"transition_cut_index"),
            "changed = {changed:?}"
        );
    }

    #[test]
    fn render_inspector_with_transition_clip_does_not_panic() {
        // T2331 smoke: the full panel mounts the Transition section
        // for a Video/Audio clip carrying a caller-seeded snapshot
        // pair (`from_model_clip*` cannot derive one — see
        // `transition`). No clicks in a headless pass, so the seeded
        // snapshot survives the render copy-back unchanged, and an
        // unseeded view stays unseeded (the lib section inserts
        // nothing until the user drags). Image/Text clips skip the
        // section (Video/Audio gate, like Speed) but keep any seeded
        // fields untouched.
        let clip = sample_model_clip();
        let seeded = crate::transitions::CutTransition {
                            params: std::collections::BTreeMap::new(),
            kind: crate::transitions::TransitionKind::Crossfade,
            duration_sec: 1.5,
            alignment: crate::transitions::TransitionAlignment::Center,
        };
        for kind in [
            ClipKind::Video,
            ClipKind::Audio,
            ClipKind::Image,
            ClipKind::Text,
        ] {
            let mut view = ClipPropsView::from_model_clip_with_kind(&clip, kind);
            view.transition = Some(seeded.clone());
            view.transition_cut_index = Some(2);
            let mut selected = Some(view);
            let ctx = egui::Context::default();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_inspector(ui, &mut selected);
                });
            });
            let view = selected.expect("selection survives render");
            assert_eq!(view.transition, Some(seeded.clone()), "kind = {kind:?}");
            assert_eq!(view.transition_cut_index, Some(2), "kind = {kind:?}");

            let view = ClipPropsView::from_model_clip_with_kind(&clip, kind);
            let mut selected = Some(view);
            let ctx = egui::Context::default();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_inspector(ui, &mut selected);
                });
            });
            let view = selected.expect("selection survives render");
            assert_eq!(view.transition, None, "kind = {kind:?}");
            assert_eq!(view.transition_cut_index, None, "kind = {kind:?}");
        }
    }

    #[test]
    fn audio_fx_defaults_empty_in_new_and_from_model_views() {
        // `new` / `Default` views carry an empty rack panel state.
        let view = ClipPropsView::new(ClipKind::Audio, "take.wav");
        assert!(view.audio_fx.rack.is_empty());
        assert_eq!(view.audio_fx.rack.len(), 0);
        assert!(!view.audio_fx.is_add_menu_open());
        assert!(ClipPropsView::default().audio_fx.rack.is_empty());

        // `model::Clip` has no rack field, so `from_model_clip*`
        // starts empty too (see `ClipPropsView::audio_fx`).
        let mut clip = sample_model_clip();
        let view = ClipPropsView::from_model_clip(&clip);
        assert!(view.audio_fx.rack.is_empty());
        assert_eq!(view.audio_fx.rack.len(), 0);

        // Edits stay in the view: `apply_to_model_clip` neither
        // consumes nor writes the rack (persistence is app follow-up
        // via `AudioRackPanelState::apply_to_model`).
        let mut view = ClipPropsView::from_model_clip(&clip);
        assert!(view
            .audio_fx
            .add_effect(crate::audio_rack::AudioRackEffectKind::Eq)
            .is_some());
        view.apply_to_model_clip(&mut clip);
        assert_eq!(view.audio_fx.rack.len(), 1);
    }

    #[test]
    fn audio_effects_section_and_inspector_wiring_render_headless() {
        // Headless render of the standalone section over a rack
        // seeded from a model rack — logic smoke only: no
        // interaction is simulated and rendering alone must not
        // mutate the rack.
        let model_rack = crate::model::AudioRack {
            effects: vec![
                crate::model::AudioRackEffect {
                    id: "fx-eq".to_string(),
                    effect_type: "eq".to_string(),
                    params: std::collections::BTreeMap::new(),
                    bypassed: false,
                    automation: None,
                    extra: std::collections::BTreeMap::new(),
                },
                crate::model::AudioRackEffect {
                    id: "fx-comp".to_string(),
                    effect_type: "compressor".to_string(),
                    params: std::collections::BTreeMap::new(),
                    bypassed: true,
                    automation: None,
                    extra: std::collections::BTreeMap::new(),
                },
            ],
            volume: Some(1.25),
            pan: Some(-0.5),
            extra: std::collections::BTreeMap::new(),
        };
        let mut rack = crate::audio_rack::AudioRackPanelState::from_model(&model_rack);
        let rack_before = rack.clone();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_audio_effects_section(ui, &mut rack);
            });
        });
        assert_eq!(rack, rack_before);
        assert_eq!(rack.rack.len(), 2);

        // The full inspector wires the section for audio-carrying
        // kinds: rendering keeps the selection and the seeded rack.
        let mut view = ClipPropsView::new(ClipKind::Audio, "take.wav");
        view.audio_fx = rack_before.clone();
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.audio_fx, rack_before);
    }

    #[test]
    fn isolated_section_runs_body_and_returns_true() {
        // T1819: a non-panicking body runs (a warm-up frame first, so
        // the default-open collapsing section is settled) and the
        // helper reports success.
        let ctx = egui::Context::default();
        let mut ran = false;
        let mut result = None;
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    result = Some(render_inspector_section_isolated(
                        ui,
                        "Stabilization",
                        |ui| {
                            ran = true;
                            ui.label("section body");
                        },
                    ));
                });
            });
        }
        assert!(ran);
        assert_eq!(result, Some(true));
    }

    #[test]
    fn isolated_section_catches_panic_and_reports_failure() {
        // T1819: panic!("boom") must not propagate out of the helper.
        // The helper returns false (the same branch renders the
        // fallback label whose exact wording is pinned by
        // `isolated_section_failure_label_wording` below) and the
        // rest of the frame still renders after the failed section.
        let ctx = egui::Context::default();
        let mut result = None;
        let mut after_section = false;
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    result = Some(render_inspector_section_isolated(
                        ui,
                        "Stabilization",
                        |_| panic!("boom"),
                    ));
                    // Sibling content after the failed section: only
                    // reached in a frame where the panic was caught.
                    after_section = true;
                    ui.label("after the failed section");
                });
            });
        }
        assert_eq!(result, Some(false));
        assert!(after_section);
    }

    #[test]
    fn isolated_section_failure_label_wording() {
        // Exact generic wording when there is no usable panic
        // message (absent or empty)...
        assert_eq!(
            inspector_section_failure_label("Stabilization", None),
            "Stabilization could not be rendered"
        );
        assert_eq!(
            inspector_section_failure_label("Stabilization", Some("")),
            "Stabilization could not be rendered"
        );
        assert_eq!(
            inspector_section_failure_label("Audio effects", None),
            "Audio effects could not be rendered"
        );
        // ... with an extracted message appended after the exact base.
        assert_eq!(
            inspector_section_failure_label("Stabilization", Some("boom")),
            "Stabilization could not be rendered: boom"
        );

        // Payload extraction mirrors a literal panic (&str payload)
        // and a formatted panic (String payload)...
        let literal: Box<dyn std::any::Any + Send> = Box::new("boom");
        assert_eq!(
            inspector_section_panic_message(&literal).as_deref(),
            Some("boom")
        );
        let formatted: Box<dyn std::any::Any + Send> = Box::new("boom".to_string());
        assert_eq!(
            inspector_section_panic_message(&formatted).as_deref(),
            Some("boom")
        );
        // ...and any other payload type falls back to generic (None).
        let other: Box<dyn std::any::Any + Send> = Box::new(42_i32);
        assert_eq!(inspector_section_panic_message(&other), None);
    }

    // --- section anchors (T1901) ---

    #[test]
    fn inspector_section_slug_table() {
        // (title, expected slug): trim + lowercase, non-alphanumeric
        // -> '-', runs collapsed, edge '-'s dropped, empty -> "section".
        // Unicode alphanumeric chars are kept (char::is_alphanumeric,
        // no transliteration), just lowercased.
        let cases = [
            // Spaces and case.
            ("Audio effects", "audio-effects"),
            ("  Transform  ", "transform"),
            ("SPEED RAMP", "speed-ramp"),
            ("Nested sequence", "nested-sequence"),
            // Punctuation runs collapse to one separator.
            ("Audio & Video", "audio-video"),
            ("Speed--Ramp", "speed-ramp"),
            ("speed_ramp", "speed-ramp"), // '_' is non-alphanumeric
            ("Clip's volume", "clip-s-volume"),
            ("Nested sequence (2)", "nested-sequence-2"),
            ("--Audio--", "audio"), // edge separators dropped
            // Digits are alphanumeric and kept.
            ("3D transform!", "3d-transform"),
            // Empty / content-free titles fall back to "section".
            ("", "section"),
            ("   ", "section"),
            ("!!!", "section"),
            (" - ", "section"),
            // Unicode alphanumeric kept, lowercased, not transliterated.
            ("Café Über", "café-über"),
            ("naïve—approach", "naïve-approach"), // em dash separates
        ];
        for (title, expected) in cases {
            assert_eq!(
                inspector_section_slug(title),
                expected,
                "title = {title:?}"
            );
        }
    }

    #[test]
    fn inspector_section_id_delegates_to_slug() {
        // Exact construction: Id::new("inspector.section.{slug}").
        assert_eq!(
            inspector_section_id("Audio effects"),
            egui::Id::new(format!("inspector.section.{}", "audio-effects"))
        );
        assert_eq!(
            inspector_section_id(""),
            egui::Id::new(format!("inspector.section.{}", "section"))
        );
        // Canonicalisation: case/whitespace/punctuation-only
        // differences share the id; different slugs do not.
        assert_eq!(
            inspector_section_id("  AUDIO -- effects!! "),
            inspector_section_id("Audio effects")
        );
        assert_eq!(inspector_section_id(""), inspector_section_id("!!!"));
        assert_ne!(
            inspector_section_id("Audio"),
            inspector_section_id("Audio effects")
        );
    }

    // --- section tabs (T2106) ---

    #[test]
    fn inspector_section_titles_tab_mapping_and_unknown_fallback() {
        // Exact titles, verbatim and in `render_inspector` render
        // order (Timing / Speed / Transition / Multicam / Transform /
        // Crop / Masking / Green Screen / Blending / Linked /
        // Nested sequence / Stabilization / Warp Stabilizer / Audio /
        // Loudness / Audio effects / Text).
        assert_eq!(
            INSPECTOR_SECTION_TITLES,
            &[
                "Timing",
                "Speed",
                "Transition",
                "Multicam",
                "Transform",
                "Crop",
                "Masking",
                "Green Screen",
                "Blending",
                "Linked",
                "Nested sequence",
                "Stabilization",
                "Warp Stabilizer",
                "Audio",
                "Loudness",
                "Audio effects",
                "Text",
            ]
        );
        assert_eq!(inspector_section_count(), INSPECTOR_SECTION_TITLES.len());
        assert_eq!(inspector_section_count(), 17);

        // Every listed title maps to its own index, round-tripping
        // through the const.
        for (index, title) in INSPECTOR_SECTION_TITLES.iter().enumerate() {
            assert_eq!(inspector_section_tab(title), index, "title = {title:?}");
            assert_eq!(INSPECTOR_SECTION_TITLES[index], *title);
        }
        // Specific known mappings read from `render_inspector`.
        assert_eq!(inspector_section_tab("Timing"), 0);
        assert_eq!(inspector_section_tab("Speed"), 1);
        assert_eq!(inspector_section_tab("Transition"), 2);
        assert_eq!(inspector_section_tab("Multicam"), 3);
        assert_eq!(inspector_section_tab("Transform"), 4);
        assert_eq!(inspector_section_tab("Crop"), 5);
        assert_eq!(inspector_section_tab("Masking"), 6);
        assert_eq!(inspector_section_tab("Green Screen"), 7);
        assert_eq!(inspector_section_tab("Blending"), 8);
        assert_eq!(inspector_section_tab("Linked"), 9);
        assert_eq!(inspector_section_tab("Nested sequence"), 10);
        assert_eq!(inspector_section_tab("Stabilization"), 11);
        assert_eq!(inspector_section_tab("Warp Stabilizer"), 12);
        assert_eq!(inspector_section_tab("Audio"), 13);
        assert_eq!(inspector_section_tab("Loudness"), 14);
        assert_eq!(inspector_section_tab("Audio effects"), 15);
        assert_eq!(inspector_section_tab("Text"), 16);

        // Unknown titles fall back to 0 (documented): wrong case,
        // surrounding whitespace, empty, and nonsense.
        for unknown in ["", "timing", " Timing", "Timing ", "Nope", "Inspector"] {
            assert_eq!(inspector_section_tab(unknown), 0, "unknown = {unknown:?}");
        }
    }

    #[test]
    fn inspector_sections_for_tab_single_title_per_tab_and_oob_empty() {
        // Tab count (T2157): one tab per section title, both counts
        // read the same const so they agree by construction.
        assert_eq!(inspector_tab_count(), 17);
        assert_eq!(inspector_tab_count(), INSPECTOR_SECTION_TITLES.len());
        assert_eq!(inspector_tab_count(), inspector_section_count());

        // Every tab maps to exactly its one section title (tab index
        // == section index, T2106): single-element slice, and the
        // inverse round-trip through `inspector_section_tab`.
        let expected_titles = [
            "Timing",
            "Speed",
            "Transition",
            "Multicam",
            "Transform",
            "Crop",
            "Masking",
            "Green Screen",
            "Blending",
            "Linked",
            "Nested sequence",
            "Stabilization",
            "Warp Stabilizer",
            "Audio",
            "Loudness",
            "Audio effects",
            "Text",
        ];
        assert_eq!(expected_titles.len(), inspector_tab_count());
        for (tab, expected) in expected_titles.iter().enumerate() {
            let sections = inspector_sections_for_tab(tab);
            assert_eq!(sections.len(), 1, "tab = {tab}");
            assert_eq!(sections[0], *expected, "tab = {tab}");
            assert_eq!(sections[0], INSPECTOR_SECTION_TITLES[tab], "tab = {tab}");
            assert_eq!(
                sections,
                &INSPECTOR_SECTION_TITLES[tab..tab + 1],
                "tab = {tab}"
            );
            assert_eq!(inspector_section_tab(sections[0]), tab, "tab = {tab}");
            assert_eq!(
                inspector_sections_for_tab(inspector_section_tab(expected)),
                sections,
                "tab = {tab}"
            );
        }

        // Out-of-bounds tabs (including `usize::MAX`, which must not
        // overflow any `tab + 1` arithmetic) yield an empty slice —
        // no fallback to the first tab, no panic.
        for tab in [17, 18, 100, usize::MAX] {
            let sections = inspector_sections_for_tab(tab);
            assert!(sections.is_empty(), "tab = {tab}");
            assert_eq!(sections.len(), 0, "tab = {tab}");
        }
    }

    #[test]
    fn inspector_tab_clamp_sanitize_default_and_pending_scroll() {
        // Clamp table (T2396): valid indices kept verbatim,
        // out-of-bounds clamps to the last tab (16, "Text").
        assert_eq!(inspector_tab_count(), 17);
        for tab in 0..inspector_tab_count() {
            assert_eq!(clamp_inspector_tab(tab), tab, "tab = {tab}");
        }
        for tab in [17, 18, 100, usize::MAX] {
            assert_eq!(
                clamp_inspector_tab(tab),
                inspector_tab_count() - 1,
                "tab = {tab}"
            );
            assert_eq!(clamp_inspector_tab(tab), 16, "tab = {tab}");
        }

        // Constructors default to the first tab, and a freshly
        // built view names "Timing" (tab 0) via the T2106 mapping.
        let view = ClipPropsView::new(ClipKind::Video, "clip");
        assert_eq!(view.inspector_tab, 0);
        assert_eq!(inspector_sections_for_tab(view.inspector_tab)[0], "Timing");
        assert_eq!(ClipPropsView::default().inspector_tab, 0);
        assert_eq!(
            ClipPropsView::from_model_clip(&sample_model_clip()).inspector_tab,
            0
        );

        // sanitize() clamps a forged/stale index in place and
        // leaves a valid selection untouched.
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.inspector_tab = 3;
        view.sanitize();
        assert_eq!(view.inspector_tab, 3);
        for forged in [17, usize::MAX] {
            view.inspector_tab = forged;
            view.sanitize();
            assert_eq!(view.inspector_tab, 16, "forged = {forged}");
        }

        // A tab-only difference is navigation state, not clip
        // state: neither view-vs-view change list reports it.
        let mut current = ClipPropsView::new(ClipKind::Video, "clip");
        let baseline = ClipPropsView::new(ClipKind::Video, "clip");
        current.inspector_tab = 4;
        assert!(!inspector_view_is_modified(&current, &baseline));
        assert_eq!(count_changed_fields(&current, &baseline), 0);

        // One-shot pending-scroll matching (tab index == section
        // index, via `inspector_section_tab`): only the named
        // section matches, `None` matches nothing, and an
        // out-of-bounds pending tab matches nothing (no-op).
        assert!(!pending_inspector_tab_scroll(None, "Timing"));
        assert!(pending_inspector_tab_scroll(Some(0), "Timing"));
        assert!(pending_inspector_tab_scroll(Some(3), "Multicam"));
        assert!(pending_inspector_tab_scroll(Some(5), "Crop"));
        assert!(pending_inspector_tab_scroll(Some(6), "Masking"));
        assert!(pending_inspector_tab_scroll(Some(7), "Green Screen"));
        assert!(pending_inspector_tab_scroll(Some(8), "Blending"));
        assert!(pending_inspector_tab_scroll(Some(12), "Warp Stabilizer"));
        assert!(pending_inspector_tab_scroll(Some(14), "Loudness"));
        assert!(pending_inspector_tab_scroll(Some(16), "Text"));
        assert!(!pending_inspector_tab_scroll(Some(14), "Timing"));
        assert!(!pending_inspector_tab_scroll(Some(15), "Timing"));
        assert!(!pending_inspector_tab_scroll(Some(16), "Timing"));
        assert!(!pending_inspector_tab_scroll(Some(17), "Timing"));
        assert!(!pending_inspector_tab_scroll(Some(usize::MAX), "Text"));
        for (tab, title) in INSPECTOR_SECTION_TITLES.iter().enumerate() {
            assert!(
                pending_inspector_tab_scroll(Some(tab), title),
                "tab = {tab}, title = {title:?}"
            );
        }
    }

    #[test]
    fn inspector_section_titles_pinned_to_render_inspector_headings() {
        // Pin the const against the actual headings in this file:
        // slice out `render_inspector` (up to `render_inspector_panel`)
        // and require the section headings / delegating calls to
        // appear there in exactly INSPECTOR_SECTION_TITLES order.
        let source = include_str!("inspector.rs");
        let render_start = source
            .find("pub fn render_inspector(ui:")
            .expect("render_inspector definition present");
        let render_end = source
            .find("pub fn render_inspector_panel")
            .expect("render_inspector_panel definition present");
        assert!(render_start < render_end);
        let render = &source[render_start..render_end];

        let render_markers = [
            "CollapsingHeader::new(\"Timing\")",
            "render_speed_ramp_section_with_keys(",
            "render_transition_snapshot_section(ui, clip)",
            "render_multicam_section(ui, multicam)",
            "CollapsingHeader::new(\"Transform\")",
            "render_crop_section(ui, crop)",
            "render_mask_section(ui, masks)",
            "render_greenscreen_section(ui, greenscreen)",
            "render_blending_section(ui, blend)",
            "show_linked_group(ui, &linked_group_label(&group_id))",
            "show_nested_sequence(ui, &info, &[])",
            "render_inspector_section_isolated(ui, \"Stabilization\"",
            "render_warp_section_with_stabilization_enabled(ui, warp, warp_enabled)",
            "CollapsingHeader::new(\"Audio\")",
            "render_loudness_section(ui, loudness)",
            "render_audio_effects_section(ui, &mut clip.audio_fx)",
            "CollapsingHeader::new(\"Text\")",
        ];
        assert_eq!(render_markers.len(), inspector_section_count());
        let mut previous = None;
        for (marker, title) in render_markers.iter().zip(INSPECTOR_SECTION_TITLES) {
            let position = render
                .find(marker)
                .unwrap_or_else(|| panic!("render_inspector renders {title:?} via {marker:?}"));
            if let Some(previous) = previous {
                assert!(
                    previous < position,
                    "{title:?} marker {marker:?} out of render order"
                );
            }
            previous = Some(position);
        }

        // The delegated sections' literal headings live in their
        // helpers (called above in order): pin those titles too.
        for marker in [
            "CollapsingHeader::new(\"Multicam\")",
            "CollapsingHeader::new(\"Crop\")",
            "CollapsingHeader::new(\"Masking\")",
            "CollapsingHeader::new(\"Green Screen\")",
            "CollapsingHeader::new(\"Blending\")",
            "CollapsingHeader::new(\"Warp Stabilizer\")",
            "CollapsingHeader::new(\"Linked\")",
            "CollapsingHeader::new(\"Nested sequence\")",
            "CollapsingHeader::new(\"Loudness\")",
            "CollapsingHeader::new(\"Audio effects\")",
        ] {
            assert!(
                source.contains(marker),
                "helper heading missing from this file: {marker:?}"
            );
        }
        // And the const itself is defined here, listing the first
        // and last titles.
        let const_start = source
            .find("pub const INSPECTOR_SECTION_TITLES")
            .expect("INSPECTOR_SECTION_TITLES definition present");
        let definition = &source[const_start..];
        assert!(definition.contains("\"Timing\""));
        assert!(definition.contains("\"Text\""));
    }

    // --- numeric drafts + multi-clip merge (T1831) ---

    #[test]
    fn draft_from_value_formats_trimmed_and_sanitizes() {
        // (input, expected text, expected committed): trimmed Display
        // formatting — no trailing zeros, full precision kept.
        let cases = [
            (2.0, "2", 2.0),
            (2.5, "2.5", 2.5),
            (2.50, "2.5", 2.5),
            (-3.25, "-3.25", -3.25),
            (0.0, "0", 0.0),
            (-0.0, "0", 0.0),
            (100.0, "100", 100.0),
            (10.10, "10.1", 10.1),
            (0.5, "0.5", 0.5),
            (0.000001, "0.000001", 0.000001),
            (1.23456789, "1.23456789", 1.23456789),
        ];
        for (value, expected_text, expected_committed) in cases {
            let draft = draft_from_value(value);
            assert_eq!(draft.text, expected_text, "value = {value}");
            assert_eq!(draft.committed, expected_committed, "value = {value}");
            if expected_committed == 0.0 {
                assert!(draft.committed.is_sign_positive(), "value = {value}");
            }
            // A fresh draft is never dirty against its own value.
            assert!(!draft_is_dirty(&draft, value), "value = {value}");
        }

        // Non-finite input sanitizes to 0 / "0" (web draft semantics).
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let draft = draft_from_value(value);
            assert_eq!(draft.text, "0", "value = {value}");
            assert_eq!(draft.committed, 0.0, "value = {value}");
            assert!(draft.committed.is_sign_positive(), "value = {value}");
        }
    }

    #[test]
    fn draft_commit_success_table_leaves_text_as_typed() {
        // (text, fallback, expected return/committed, expected text):
        // success updates only `committed`; the text is untouched.
        let cases = [
            ("3.5", 9.0, 3.5, "3.5"),
            ("  -2.50  ", 9.0, -2.5, "  -2.50  "),
            ("+4", 0.0, 4.0, "+4"),
            (".5", 0.0, 0.5, ".5"),
            ("5.", 0.0, 5.0, "5."),
            ("1e3", 0.0, 1000.0, "1e3"),
            ("0", 9.0, 0.0, "0"),
        ];
        for (text, fallback, expected, expected_text) in cases {
            let mut draft = draft_from_value(9.0);
            draft.text = text.to_string();
            assert_eq!(draft_commit(&mut draft, fallback), expected, "text = {text:?}");
            assert_eq!(draft.committed, expected, "text = {text:?}");
            assert_eq!(draft.text, expected_text, "text = {text:?}");
        }

        // A parsed -0.0 commits as a positive 0.0.
        let mut draft = draft_from_value(9.0);
        draft.text = "-0".to_string();
        assert_eq!(draft_commit(&mut draft, 9.0), 0.0);
        assert_eq!(draft.committed, 0.0);
        assert!(draft.committed.is_sign_positive());
        assert_eq!(draft.text, "-0");
    }

    #[test]
    fn draft_commit_failure_table_resets_to_formatted_fallback() {
        // (text, fallback, expected return/committed, expected text):
        // every unparseable/non-finite text resets to the fallback.
        let cases = [
            ("", 7.25, 7.25, "7.25"),
            ("   ", 7.25, 7.25, "7.25"),
            ("abc", 7.25, 7.25, "7.25"),
            ("1a", 7.25, 7.25, "7.25"),
            ("--1", 7.25, 7.25, "7.25"),
            ("NaN", 7.25, 7.25, "7.25"),
            ("inf", 7.25, 7.25, "7.25"),
            ("-inf", 7.25, 7.25, "7.25"),
            ("1e400", 7.25, 7.25, "7.25"),
            ("1_000", 7.25, 7.25, "7.25"),
            ("-", -3.5, -3.5, "-3.5"),
            ("oops", 2.0, 2.0, "2"),
        ];
        for (text, fallback, expected, expected_text) in cases {
            let mut draft = draft_from_value(9.0);
            draft.text = text.to_string();
            assert_eq!(draft_commit(&mut draft, fallback), expected, "text = {text:?}");
            assert_eq!(draft.committed, expected, "text = {text:?}");
            assert_eq!(draft.text, expected_text, "text = {text:?}");
        }

        // A non-finite fallback is sanitized to 0 / "0" on reset.
        for fallback in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut draft = draft_from_value(9.0);
            draft.text = "abc".to_string();
            assert_eq!(draft_commit(&mut draft, fallback), 0.0, "fallback = {fallback}");
            assert_eq!(draft.committed, 0.0, "fallback = {fallback}");
            assert!(draft.committed.is_sign_positive(), "fallback = {fallback}");
            assert_eq!(draft.text, "0", "fallback = {fallback}");
        }
    }

    #[test]
    fn draft_is_dirty_table() {
        // (text, current, expected dirty). `committed` is pinned to a
        // stale 999.0 throughout: only text vs current decides.
        let cases: &[(&str, f64, bool)] = &[
            ("2.5", 2.5, false),
            ("2.50", 2.5, false),
            (" 2.5 ", 2.5, false),
            ("+2.5", 2.5, false),
            ("-0", 0.0, false),
            ("1.0000000005", 1.0, false), // within 1e-9
            ("1.000000002", 1.0, true),   // beyond 1e-9
            ("3", 2.5, true),
            ("2.5", 2.500000002, true),
            ("", 2.5, false),    // blank: unparseable but empty
            ("   ", 2.5, false), // whitespace-only counts as empty
            ("abc", 2.5, true),
            ("-", 2.5, true),
            ("NaN", 2.5, true), // parses non-finite: treated unparseable
            ("inf", 2.5, true),
            ("2.5", f64::NAN, true),
            ("2.5", f64::INFINITY, true),
        ];
        for (text, current, expected) in cases {
            let draft = NumericDraft {
                text: (*text).to_string(),
                committed: 999.0,
            };
            assert_eq!(
                draft_is_dirty(&draft, *current),
                *expected,
                "text = {text:?}, current = {current}"
            );
        }
    }

    #[test]
    fn merged_scalar_table() {
        let cases: &[(&[f64], Option<f64>)] = &[
            (&[], None),
            (&[1.5], Some(1.5)),
            (&[2.0, 2.0, 2.0], Some(2.0)),
            // Within 1e-9 of the first: the first value, not an average.
            (&[1.0, 1.0000000005], Some(1.0)),
            (&[2.0, 2.0000000005, 1.9999999995], Some(2.0)),
            (&[2.0, 2.000000002], None),
            (&[1.0, 2.0], None),
            (&[-3.25, -3.25], Some(-3.25)),
            (&[1000.0, 1000.0], Some(1000.0)), // no range clamp
            // Compared against the first, not chained pairwise.
            (&[0.0, 0.0000000009, 0.0000000018], None),
            // Any non-finite entry -> None, even unanimous infinities.
            (&[f64::NAN], None),
            (&[1.0, f64::NAN], None),
            (&[f64::INFINITY, f64::INFINITY], None),
            (&[f64::NEG_INFINITY], None),
            (&[1.0, f64::INFINITY], None),
        ];
        for (values, expected) in cases {
            assert_eq!(merged_scalar(values), *expected, "values = {values:?}");
        }

        // -0.0 merges with 0.0 and returns a positive zero.
        let merged = merged_scalar(&[-0.0, 0.0]).expect("unanimous");
        assert_eq!(merged, 0.0);
        assert!(merged.is_sign_positive());
    }

    #[test]
    fn merged_volume_db_table() {
        let cases: &[(&[f32], Option<f32>)] = &[
            (&[], None),
            (&[-6.5], Some(-6.5)),
            (&[-6.5, -6.5, -6.5], Some(-6.5)),
            (&[0.0, 0.0000000005], Some(0.0)), // within 1e-9 of the first
            (&[0.0, 0.000000002], None),       // beyond 1e-9
            (&[-12.0, 0.0], None),
            (&[3.0, 4.0], None),
            // No -60..=12 clamp and no conversion: dB passes through.
            (&[20.0, 20.0], Some(20.0)),
            (&[-70.0, -70.0], Some(-70.0)),
            // Any non-finite entry -> None, even unanimous infinities.
            (&[f32::NAN], None),
            (&[0.0, f32::NAN], None),
            (&[f32::INFINITY, f32::INFINITY], None),
            (&[f32::NEG_INFINITY], None),
            (&[-6.5, f32::INFINITY], None),
        ];
        for (values, expected) in cases {
            assert_eq!(merged_volume_db(values), *expected, "values = {values:?}");
        }

        // -0.0 merges with 0.0 and returns a positive zero.
        let merged = merged_volume_db(&[-0.0, 0.0]).expect("unanimous");
        assert_eq!(merged, 0.0);
        assert!(merged.is_sign_positive());
    }

    // --- multi-clip snapshot merges (T2709) ---

    /// Bare video view for the T2709 merge tables (every snapshot
    /// unset unless a case assigns one).
    fn merge_view() -> ClipPropsView {
        ClipPropsView::new(ClipKind::Video, "clip")
    }

    #[test]
    fn merge_crop_props_table() {
        let resolved = |left: f32, top: f32, right: f32, bottom: f32| {
            let mut view = merge_view();
            view.crop = Some(CropProps {
                left,
                top,
                right,
                bottom,
                resolved: true,
            });
            view
        };
        let expected = |left: f32, top: f32, right: f32, bottom: f32| {
            Some(CropProps {
                left,
                top,
                right,
                bottom,
                resolved: true,
            })
        };
        assert_eq!(merge_crop_props(&[]), None);
        // Unanimous rect -> Some(resolved); identity included.
        assert_eq!(
            merge_crop_props(&[
                resolved(0.1, 0.2, 0.1, 0.0),
                resolved(0.1, 0.2, 0.1, 0.0),
            ]),
            expected(0.1, 0.2, 0.1, 0.0)
        );
        assert_eq!(
            merge_crop_props(&[
                resolved(0.0, 0.0, 0.0, 0.0),
                resolved(0.0, 0.0, 0.0, 0.0),
            ]),
            expected(0.0, 0.0, 0.0, 0.0)
        );
        // Sanitized-equal edges merge (0.95 clamps to the 0.9 cap).
        assert_eq!(
            merge_crop_props(&[
                resolved(0.95, 0.0, 0.0, 0.0),
                resolved(0.9, 0.0, 0.0, 0.0),
            ]),
            expected(0.9, 0.0, 0.0, 0.0)
        );
        // Mixed rect / mixed presence / unresolved member: clear.
        assert_eq!(
            merge_crop_props(&[
                resolved(0.1, 0.0, 0.0, 0.0),
                resolved(0.2, 0.0, 0.0, 0.0),
            ]),
            None
        );
        assert_eq!(
            merge_crop_props(&[resolved(0.1, 0.0, 0.0, 0.0), merge_view()]),
            None
        );
        assert_eq!(merge_crop_props(&[merge_view(), merge_view()]), None);
        let mut unresolved = merge_view();
        unresolved.crop = Some(CropProps::default());
        assert_eq!(
            merge_crop_props(&[resolved(0.0, 0.0, 0.0, 0.0), unresolved]),
            None,
            "an unresolved member never fabricates a resolved merge"
        );
    }

    #[test]
    fn merge_blend_props_table() {
        let view = |mode: BlendModeKind, opacity: f32, resolved_flag: bool| {
            let mut view = merge_view();
            view.blend = Some(BlendProps {
                mode,
                blend_opacity_percent: opacity,
                resolved: resolved_flag,
            });
            view
        };
        let expected = |mode: BlendModeKind, opacity: f32| {
            Some(BlendProps {
                mode,
                blend_opacity_percent: opacity,
                resolved: true,
            })
        };
        assert_eq!(merge_blend_props(&[]), None);
        assert_eq!(
            merge_blend_props(&[
                view(BlendModeKind::Multiply, 50.0, true),
                view(BlendModeKind::Multiply, 50.0, true),
            ]),
            expected(BlendModeKind::Multiply, 50.0)
        );
        // Normal/100 is a meaningful resolved state and merges.
        assert_eq!(
            merge_blend_props(&[
                view(BlendModeKind::Normal, 100.0, true),
                view(BlendModeKind::Normal, 100.0, true),
            ]),
            expected(BlendModeKind::Normal, 100.0)
        );
        // Sanitized-equal opacity merges (150 clamps to 100).
        assert_eq!(
            merge_blend_props(&[
                view(BlendModeKind::Screen, 150.0, true),
                view(BlendModeKind::Screen, 100.0, true),
            ]),
            expected(BlendModeKind::Screen, 100.0)
        );
        assert_eq!(
            merge_blend_props(&[
                view(BlendModeKind::Multiply, 50.0, true),
                view(BlendModeKind::Screen, 50.0, true),
            ]),
            None
        );
        assert_eq!(
            merge_blend_props(&[
                view(BlendModeKind::Multiply, 50.0, true),
                view(BlendModeKind::Multiply, 60.0, true),
            ]),
            None
        );
        // Canonical compare: Normal opacity still distinguishes.
        assert_eq!(
            merge_blend_props(&[
                view(BlendModeKind::Normal, 80.0, true),
                view(BlendModeKind::Normal, 100.0, true),
            ]),
            None
        );
        assert_eq!(
            merge_blend_props(&[view(BlendModeKind::Normal, 100.0, true), merge_view()]),
            None
        );
        assert_eq!(
            merge_blend_props(&[
                view(BlendModeKind::Normal, 100.0, false),
                view(BlendModeKind::Normal, 100.0, false),
            ]),
            None,
            "unresolved placeholders never fabricate a resolved merge"
        );
    }

    #[test]
    fn merge_anchor_props_table() {
        let view = |x: f32, y: f32, resolved_flag: bool| {
            let mut view = merge_view();
            view.anchor = Some(AnchorProps {
                x,
                y,
                resolved: resolved_flag,
            });
            view
        };
        let expected = |x: f32, y: f32| {
            Some(AnchorProps {
                x,
                y,
                resolved: true,
            })
        };
        assert_eq!(merge_anchor_props(&[]), None);
        assert_eq!(
            merge_anchor_props(&[view(0.5, 0.25, true), view(0.5, 0.25, true)]),
            expected(0.5, 0.25)
        );
        // -0.0 sanitizes to +0.0 and merges with 0.0.
        let merged = merge_anchor_props(&[view(-0.0, 0.5, true), view(0.0, 0.5, true)])
            .expect("unanimous");
        assert_eq!(
            merged,
            AnchorProps {
                x: 0.0,
                y: 0.5,
                resolved: true,
            }
        );
        assert!(merged.x.is_sign_positive());
        assert_eq!(
            merge_anchor_props(&[view(0.5, 0.5, true), view(0.25, 0.5, true)]),
            None
        );
        assert_eq!(
            merge_anchor_props(&[view(0.5, 0.5, true), view(0.5, 0.0, true)]),
            None
        );
        assert_eq!(
            merge_anchor_props(&[view(0.5, 0.5, true), merge_view()]),
            None
        );
        assert_eq!(
            merge_anchor_props(&[view(0.5, 0.5, false), view(0.5, 0.5, false)]),
            None
        );
    }

    #[test]
    fn merge_greenscreen_props_table() {
        let key = |enabled: bool, key_g: f32, tolerance: f32, resolved_flag: bool| {
            let mut view = merge_view();
            view.greenscreen = Some(GreenScreenProps {
                enabled,
                key_r: 0.0,
                key_g,
                key_b: 0.0,
                tolerance,
                edge_softness: 0.1,
                spill_suppression: 0.0,
                resolved: resolved_flag,
                sample_bg_requested: false,
            });
            view
        };
        assert_eq!(merge_greenscreen_props(&[]), None);
        let enabled =
            merge_greenscreen_props(&[key(true, 1.0, 0.3, true), key(true, 1.0, 0.3, true)])
                .expect("unanimous enabled key");
        assert!(enabled.enabled && enabled.resolved);
        assert_eq!(enabled.tolerance, 0.3);
        // Canonical compare: disabled merges regardless of the
        // hidden colour/threshold fields (both convert to None).
        let disabled = merge_greenscreen_props(&[
            key(false, 1.0, 0.3, true),
            key(false, 0.5, 0.9, true),
        ])
        .expect("unanimous disabled key");
        assert!(!disabled.enabled && disabled.resolved);
        assert_eq!(
            merge_greenscreen_props(&[key(true, 1.0, 0.3, true), key(true, 1.0, 0.4, true)]),
            None
        );
        assert_eq!(
            merge_greenscreen_props(&[key(true, 1.0, 0.3, true), key(false, 1.0, 0.3, true)]),
            None
        );
        assert_eq!(
            merge_greenscreen_props(&[key(true, 1.0, 0.3, true), merge_view()]),
            None
        );
        assert_eq!(
            merge_greenscreen_props(&[
                key(false, 1.0, 0.3, false),
                key(false, 1.0, 0.3, false),
            ]),
            None,
            "unresolved placeholders never fabricate a resolved merge"
        );
    }

    #[test]
    fn merge_mask_props_table() {
        let entry = |id: &str| {
            let mut entry = MaskEntryProps::default();
            entry.id = id.to_string();
            entry
        };
        let view = |masks: Vec<MaskEntryProps>, resolved_flag: bool| {
            let mut view = merge_view();
            view.masks = Some(MaskProps {
                masks,
                resolved: resolved_flag,
            });
            view
        };
        // Empty selection is the only None case.
        assert_eq!(merge_mask_props(&[]), None);
        // Identical resolved lists merge, empty included.
        assert_eq!(
            merge_mask_props(&[
                view(vec![entry("m1")], true),
                view(vec![entry("m1")], true),
            ]),
            Some(MaskProps {
                masks: vec![entry("m1")],
                resolved: true,
            })
        );
        assert_eq!(
            merge_mask_props(&[view(vec![], true), view(vec![], true)]),
            Some(MaskProps {
                masks: vec![],
                resolved: true,
            })
        );
        // Everything else is the unresolved placeholder: mixed
        // lists, mixed presence, unresolved members.
        let unresolved = Some(MaskProps::unresolved());
        assert_eq!(
            merge_mask_props(&[view(vec![entry("m1")], true), view(vec![], true)]),
            unresolved
        );
        assert_eq!(
            merge_mask_props(&[
                view(vec![entry("m1")], true),
                view(vec![entry("m2")], true),
            ]),
            unresolved
        );
        assert_eq!(
            merge_mask_props(&[view(vec![entry("m1")], true), merge_view()]),
            unresolved
        );
        assert_eq!(
            merge_mask_props(&[view(vec![], false), view(vec![], false)]),
            unresolved
        );
    }

    #[test]
    fn merge_warp_props_table() {
        let view = |smoothness: f32, settings_present: bool, resolved_flag: bool| {
            let mut view = merge_view();
            view.warp = Some(WarpProps {
                smoothness,
                settings_present,
                resolved: resolved_flag,
                ..WarpProps::default()
            });
            view
        };
        assert_eq!(merge_warp_props(&[]), None);
        let merged = merge_warp_props(&[view(50.0, true, true), view(50.0, true, true)])
            .expect("unanimous warp");
        assert!(merged.resolved && merged.settings_present);
        assert_eq!(merged.smoothness, 50.0);
        assert_eq!(
            merge_warp_props(&[view(50.0, true, true), view(60.0, true, true)]),
            None
        );
        assert_eq!(
            merge_warp_props(&[view(50.0, true, true), view(50.0, false, true)]),
            None,
            "stored-vs-absent settings differ even at the same values"
        );
        assert_eq!(
            merge_warp_props(&[view(50.0, true, true), merge_view()]),
            None
        );
        assert_eq!(
            merge_warp_props(&[view(50.0, true, false), view(50.0, true, false)]),
            None
        );
    }

    #[test]
    fn merge_loudness_props_table() {
        let view = |props: LoudnessProps| {
            let mut view = merge_view();
            view.loudness = Some(props);
            view
        };
        let measured = |target_lufs: f64| LoudnessProps {
            integrated_lufs: Some(-20.0),
            true_peak_dbtp: Some(-3.0),
            loudness_range_lu: Some(8.0),
            target_lufs,
            ..LoudnessProps::default()
        };
        assert_eq!(merge_loudness_props(&[]), None);
        // Unanimously unmeasured defaults merge.
        assert_eq!(
            merge_loudness_props(&[
                view(LoudnessProps::default()),
                view(LoudnessProps::default()),
            ]),
            Some(LoudnessProps::default())
        );
        // Unanimous measured snapshot merges field-for-field.
        assert_eq!(
            merge_loudness_props(&[view(measured(-16.0)), view(measured(-16.0))]),
            Some(measured(-16.0))
        );
        // One-shot requests never propagate into the merge.
        let mut requested = measured(-16.0);
        requested.measure_requested = true;
        requested.normalize_requested = true;
        assert_eq!(
            merge_loudness_props(&[view(requested), view(measured(-16.0))]),
            Some(measured(-16.0))
        );
        // Mixed target / readout / presence / custom flag: clear.
        assert_eq!(
            merge_loudness_props(&[view(measured(-16.0)), view(measured(-14.0))]),
            None
        );
        let mut other_peak = measured(-16.0);
        other_peak.true_peak_dbtp = Some(-1.0);
        assert_eq!(
            merge_loudness_props(&[view(measured(-16.0)), view(other_peak)]),
            None
        );
        assert_eq!(
            merge_loudness_props(&[view(measured(-16.0)), view(LoudnessProps::default())]),
            None
        );
        let mut custom = LoudnessProps::default();
        custom.custom_target = true;
        assert_eq!(
            merge_loudness_props(&[
                view(LoudnessProps::default()),
                view(custom),
            ]),
            None
        );
        assert_eq!(
            merge_loudness_props(&[view(LoudnessProps::default()), merge_view()]),
            None
        );
    }

    #[test]
    fn merge_multicam_props_table() {
        let props = |active: &str, offset_b: f64, resolved_flag: bool| {
            let (active_a, active_b) = if active == "angle_a" {
                (true, false)
            } else {
                (false, true)
            };
            MulticamProps {
                source_id: "src1".to_string(),
                source_name: "Panel".to_string(),
                active_angle_id: active.to_string(),
                angles: vec![
                    MulticamAngleRow {
                        angle_id: "angle_a".to_string(),
                        name: "Cam A".to_string(),
                        media_id: "media-a".to_string(),
                        offset_sec: 0.0,
                        is_active: active_a,
                    },
                    MulticamAngleRow {
                        angle_id: "angle_b".to_string(),
                        name: "Cam B".to_string(),
                        media_id: "media-b".to_string(),
                        offset_sec: offset_b,
                        is_active: active_b,
                    },
                ],
                audio_mode: crate::multicam::MulticamAudioMode::Follow,
                resolved: resolved_flag,
            }
        };
        let view = |props: MulticamProps| {
            let mut view = merge_view();
            view.multicam = Some(props);
            view
        };
        assert_eq!(merge_multicam_props(&[]), None);
        assert_eq!(
            merge_multicam_props(&[
                view(props("angle_a", 2.5, true)),
                view(props("angle_a", 2.5, true)),
            ]),
            Some(props("angle_a", 2.5, true))
        );
        // Same source, different active angle: mixed (no single
        // active marker can represent both).
        assert_eq!(
            merge_multicam_props(&[
                view(props("angle_a", 2.5, true)),
                view(props("angle_b", 2.5, true)),
            ]),
            None
        );
        assert_eq!(
            merge_multicam_props(&[
                view(props("angle_a", 2.5, true)),
                view(props("angle_a", 3.5, true)),
            ]),
            None
        );
        assert_eq!(
            merge_multicam_props(&[view(props("angle_a", 2.5, true)), merge_view()]),
            None
        );
        // Unanimous unresolved tag-only snapshots merge.
        let unresolved = MulticamProps {
            source_id: "src1".to_string(),
            source_name: String::new(),
            active_angle_id: "angle_a".to_string(),
            angles: Vec::new(),
            audio_mode: crate::multicam::MulticamAudioMode::Follow,
            resolved: false,
        };
        assert_eq!(
            merge_multicam_props(&[view(unresolved.clone()), view(unresolved.clone())]),
            Some(unresolved)
        );
        // Blank source id counts as absent.
        let mut blank = props("angle_a", 2.5, true);
        blank.source_id = "  ".to_string();
        assert_eq!(
            merge_multicam_props(&[view(blank.clone()), view(blank)]),
            None
        );
    }

    #[test]
    fn merge_transition_props_table() {
        use crate::transitions::TransitionKind;
        let view = |kind: TransitionKind, duration_sec: f64, cut_index: Option<usize>| {
            let mut view = merge_view();
            view.transition = Some(crate::transitions::CutTransition::new(
                kind,
                duration_sec,
            ));
            view.transition_cut_index = cut_index;
            view
        };
        assert_eq!(merge_transition(&[]), None);
        // Unanimous cut merges even when the cut indices differ
        // (different clips sit after different cuts).
        assert_eq!(
            merge_transition(&[
                view(TransitionKind::Crossfade, 1.0, Some(2)),
                view(TransitionKind::Crossfade, 1.0, Some(3)),
            ]),
            Some(crate::transitions::CutTransition::new(
                TransitionKind::Crossfade,
                1.0,
            ))
        );
        assert_eq!(
            merge_transition(&[
                view(TransitionKind::Crossfade, 1.0, Some(0)),
                view(TransitionKind::Crossfade, 0.5, Some(0)),
            ]),
            None
        );
        assert_eq!(
            merge_transition(&[
                view(TransitionKind::Crossfade, 1.0, Some(0)),
                view(TransitionKind::DipToBlack, 1.0, Some(0)),
            ]),
            None
        );
        assert_eq!(
            merge_transition(&[view(TransitionKind::Crossfade, 1.0, Some(0)), merge_view()]),
            None
        );
        // Cut index merges only on unanimous Some(i).
        assert_eq!(
            merge_transition_cut_index(&[
                view(TransitionKind::Crossfade, 1.0, Some(2)),
                view(TransitionKind::Crossfade, 1.0, Some(2)),
            ]),
            Some(2)
        );
        assert_eq!(
            merge_transition_cut_index(&[
                view(TransitionKind::Crossfade, 1.0, Some(2)),
                view(TransitionKind::Crossfade, 1.0, Some(3)),
            ]),
            None
        );
        assert_eq!(
            merge_transition_cut_index(&[
                view(TransitionKind::Crossfade, 1.0, Some(2)),
                merge_view(),
            ]),
            None
        );
        assert_eq!(merge_transition_cut_index(&[]), None);
    }

    // --- multicam section (T2505) ---

    /// Synthetic two-angle multicam source for the T2505 tests (no
    /// project needed): `angle_a` at offset `0.0`, `angle_b` at
    /// `2.5`, follow audio.
    fn sample_multicam_source() -> crate::multicam::MulticamSource {
        let angle = |id: &str, name: &str, media_id: &str, offset: f64| {
            crate::multicam::MulticamAngle {
                drift_intercept_seconds: 0.0, drift_seconds_per_second: 0.0,
                id: id.to_string(),
                name: name.to_string(),
                media_id: media_id.to_string(),
                offset,
                duration: 100.0,
                color: "#ef4444".to_string(),
                extra: std::collections::BTreeMap::new(),
            }
        };
        crate::multicam::MulticamSource {
            id: "mcsrc_1".to_string(),
            name: "Panel".to_string(),
            angles: vec![
                angle("angle_a", "Cam A", "media-a", 0.0),
                angle("angle_b", "Cam B", "media-b", 2.5),
            ],
            sync_method: "manual".to_string(),
            confidence: None,
            audio: crate::multicam::MulticamAudioMode::Follow,
            created_at: 0,
            extra: std::collections::BTreeMap::new(),
        }
    }

    /// Model clip carrying the `metadata.multicam` tag of
    /// [`sample_multicam_source`] with `angle_b` active.
    fn multicam_tagged_model_clip() -> crate::model::Clip {
        let mut clip = sample_model_clip();
        clip.metadata = Some(serde_json::json!({
            "multicam": { "sourceId": "mcsrc_1", "angleId": "angle_b" }
        }));
        clip
    }

    #[test]
    fn multicam_tag_extraction_and_from_model_seeding() {
        // Ordinary clip (no metadata): no tag, no snapshot anywhere.
        let plain = sample_model_clip();
        assert_eq!(clip_multicam_tag_from_model(&plain), None);
        assert_eq!(multicam_props_from_model_clip(&plain), None);
        assert_eq!(
            multicam_props_from_clip_and_sources(&plain, &[sample_multicam_source()]),
            None
        );
        assert_eq!(ClipPropsView::new(ClipKind::Video, "c").multicam, None);
        assert_eq!(ClipPropsView::from_model_clip(&plain).multicam, None);

        // Malformed tags read as ordinary clips (defensive contract
        // of `clip_multicam_tag`): non-object metadata, missing
        // angleId, non-string sourceId.
        for metadata in [
            serde_json::json!("nope"),
            serde_json::json!({ "multicam": { "sourceId": "mcsrc_1" } }),
            serde_json::json!({ "multicam": { "sourceId": 7, "angleId": "angle_a" } }),
            serde_json::json!({ "multicam": { "sourceId": "  ", "angleId": "angle_a" } }),
        ] {
            let mut clip = sample_model_clip();
            clip.metadata = Some(metadata);
            assert_eq!(
                multicam_props_from_model_clip(&clip),
                None,
                "metadata must not seed: {:?}",
                clip.metadata
            );
        }

        // Tagged clip: `from_model_clip*` seeds the tag-only
        // unresolved snapshot (source + active angle, no angles) —
        // the source-level data is not on the clip to read.
        let clip = multicam_tagged_model_clip();
        assert_eq!(
            clip_multicam_tag_from_model(&clip),
            Some(crate::multicam::ClipMulticamTag::new("mcsrc_1", "angle_b"))
        );
        let view = ClipPropsView::from_model_clip(&clip);
        let snapshot = view.multicam.expect("tagged clip seeds a snapshot");
        assert_eq!(snapshot.source_id, "mcsrc_1");
        assert_eq!(snapshot.active_angle_id, "angle_b");
        assert!(snapshot.source_name.is_empty());
        assert!(snapshot.angles.is_empty());
        assert_eq!(
            snapshot.audio_mode,
            crate::multicam::MulticamAudioMode::Follow
        );
        assert!(!snapshot.resolved);
    }

    #[test]
    fn multicam_angle_rows_builder_active_and_sanitized() {
        let source = sample_multicam_source();
        let rows = multicam_angle_rows(&source, "angle_b");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].angle_id, "angle_a");
        assert_eq!(rows[0].name, "Cam A");
        assert_eq!(rows[0].media_id, "media-a");
        assert_eq!(rows[0].offset_sec, 0.0);
        assert!(!rows[0].is_active);
        assert_eq!(rows[1].angle_id, "angle_b");
        assert_eq!(rows[1].name, "Cam B");
        assert_eq!(rows[1].media_id, "media-b");
        assert_eq!(rows[1].offset_sec, 2.5);
        assert!(rows[1].is_active);

        // Unknown active id: no row active.
        assert!(multicam_angle_rows(&source, "gone")
            .iter()
            .all(|row| !row.is_active));

        // Offsets sanitize: non-finite -> 0.0, -0.0 -> 0.0, finite
        // (incl. negative) kept verbatim — no range clamp.
        let mut dirty = sample_multicam_source();
        dirty.angles[0].offset = f64::NAN;
        dirty.angles[1].offset = -3.25;
        let rows = multicam_angle_rows(&dirty, "angle_a");
        assert_eq!(rows[0].offset_sec, 0.0);
        assert_eq!(rows[1].offset_sec, -3.25);
        assert_eq!(sanitize_multicam_offset(-0.0), 0.0);
        assert!(sanitize_multicam_offset(-0.0).is_sign_positive());
        assert_eq!(sanitize_multicam_offset(f64::INFINITY), 0.0);
        assert_eq!(sanitize_multicam_offset(f64::NEG_INFINITY), 0.0);
        assert_eq!(sanitize_multicam_offset(12.75), 12.75);
    }

    #[test]
    fn multicam_props_from_clip_and_sources_resolves_or_dangles() {
        let clip = multicam_tagged_model_clip();
        let source = sample_multicam_source();

        // Source present: resolved snapshot with cloned angles/audio.
        let props = multicam_props_from_clip_and_sources(&clip, &[source.clone()])
            .expect("tagged clip + present source resolves");
        assert!(props.resolved);
        assert_eq!(props.source_id, "mcsrc_1");
        assert_eq!(props.source_name, "Panel");
        assert_eq!(props.active_angle_id, "angle_b");
        assert_eq!(props.angles, multicam_angle_rows(&source, "angle_b"));
        assert_eq!(props.audio_mode, source.audio);

        // Source absent: still `Some`, but unresolved/tag-only so the
        // section shows the dangling tag honestly.
        let dangling = multicam_props_from_clip_and_sources(&clip, &[])
            .expect("tagged clip keeps a tag-only snapshot");
        assert!(!dangling.resolved);
        assert_eq!(dangling.source_id, "mcsrc_1");
        assert_eq!(dangling.active_angle_id, "angle_b");
        assert!(dangling.angles.is_empty());

        // Fixed audio + stale active angle survive verbatim.
        let mut fixed = sample_multicam_source();
        fixed.audio =
            crate::multicam::MulticamAudioMode::Fixed { angle_id: "angle_a".to_string() };
        let mut stale = multicam_tagged_model_clip();
        stale.metadata = Some(serde_json::json!({
            "multicam": { "sourceId": "mcsrc_1", "angleId": "gone" }
        }));
        let props = multicam_props_from_clip_and_sources(&stale, &[fixed])
            .expect("stale active angle still resolves the source");
        assert!(props.resolved);
        assert_eq!(props.active_angle_id, "gone");
        assert!(props.angles.iter().all(|row| !row.is_active));
        assert_eq!(
            multicam_audio_mode_label(&props.audio_mode, &props.angles),
            "Fixed: Cam A"
        );
        assert_eq!(
            multicam_audio_mode_label(
                &crate::multicam::MulticamAudioMode::Follow,
                &props.angles
            ),
            "Follow active angle"
        );
        assert_eq!(
            multicam_audio_mode_label(
                &crate::multicam::MulticamAudioMode::Fixed {
                    angle_id: "gone".to_string()
                },
                &props.angles
            ),
            "Fixed: gone"
        );
    }

    #[test]
    fn multicam_offsets_map_and_differ_from_source() {
        let source = sample_multicam_source();
        let props = multicam_props_from_source(&source, "angle_b");

        // Offset map: every row, keyed by angle id.
        let offsets = multicam_offsets(&props);
        assert_eq!(offsets.len(), 2);
        assert_eq!(offsets["angle_a"], 0.0);
        assert_eq!(offsets["angle_b"], 2.5);

        // Name map (T2537): every row, keyed by angle id, trimmed.
        let names = multicam_angle_names(&props);
        assert_eq!(names.len(), 2);
        assert_eq!(names["angle_a"], "Cam A");
        assert_eq!(names["angle_b"], "Cam B");
        let mut untrimmed = props.clone();
        untrimmed.angles[0].name = "  Cam A  ".to_string();
        untrimmed.angles[1].name = "   ".to_string();
        let names = multicam_angle_names(&untrimmed);
        assert_eq!(names["angle_a"], "Cam A");
        assert_eq!(names["angle_b"], "");

        // Freshly resolved snapshot does not differ from its source.
        assert!(!multicam_props_differ_from_source(&props, &source));

        // Offset edit differs.
        let mut edited = props.clone();
        edited.angles[1].offset_sec = 3.0;
        assert!(multicam_props_differ_from_source(&edited, &source));

        // Audio-mode edit differs (both directions).
        let mut edited = props.clone();
        edited.audio_mode =
            crate::multicam::MulticamAudioMode::Fixed { angle_id: "angle_a".to_string() };
        assert!(multicam_props_differ_from_source(&edited, &source));

        // Rename-only edit differs (T2537) — offsets/audio untouched.
        let mut edited = props.clone();
        edited.angles[0].name = "Wide".to_string();
        assert!(multicam_props_differ_from_source(&edited, &source));

        // A rename that only adds surrounding whitespace does not
        // differ (both sides compare trimmed).
        let mut edited = props.clone();
        edited.angles[0].name = "  Cam A  ".to_string();
        assert!(!multicam_props_differ_from_source(&edited, &source));

        // A blank rename edit does not differ: it keeps the source
        // (previous) name per `sanitize_multicam_angle_name`, exactly
        // the web card's blank-commit no-op.
        let mut edited = props.clone();
        edited.angles[0].name = String::new();
        assert!(!multicam_props_differ_from_source(&edited, &source));
        let mut edited = props.clone();
        edited.angles[0].name = "   ".to_string();
        assert!(!multicam_props_differ_from_source(&edited, &source));

        // Unresolved snapshot never differs (nothing seeded to
        // persist), and neither does a snapshot for another source.
        let unresolved = multicam_props_from_model_clip(&multicam_tagged_model_clip())
            .expect("tag-only snapshot");
        assert!(!multicam_props_differ_from_source(&unresolved, &source));
        let mut other = source.clone();
        other.id = "mcsrc_2".to_string();
        assert!(!multicam_props_differ_from_source(&props, &other));

        // Unknown-angle rows are ignored (the pure op's knock-out
        // rule) — for offsets and names alike (T2537); a source
        // angle with no row differs unless at 0.0 (offset rule).
        let mut edited = props.clone();
        edited.angles.push(MulticamAngleRow {
            angle_id: "ghost".to_string(),
            name: "Ghost".to_string(),
            media_id: "media-x".to_string(),
            offset_sec: 9.0,
            is_active: false,
        });
        assert!(!multicam_props_differ_from_source(&edited, &source));
        edited.angles.last_mut().expect("ghost row").name = "Renamed ghost".to_string();
        assert!(!multicam_props_differ_from_source(&edited, &source));
        let mut edited = props.clone();
        edited.angles.retain(|row| row.angle_id != "angle_b");
        assert!(multicam_props_differ_from_source(&edited, &source));
    }

    #[test]
    fn multicam_angle_name_sanitize_blank_keeps_previous() {
        // Non-blank edit wins, trimmed (the web card's commit trim).
        assert_eq!(sanitize_multicam_angle_name("Cam A", "Cam B"), "Cam B");
        assert_eq!(sanitize_multicam_angle_name("Cam A", "  Cam B  "), "Cam B");
        // Blank edits (empty or whitespace-only) keep the previous
        // name (trimmed) — the web blank-commit no-op.
        assert_eq!(sanitize_multicam_angle_name("Cam A", ""), "Cam A");
        assert_eq!(sanitize_multicam_angle_name("Cam A", "   "), "Cam A");
        assert_eq!(sanitize_multicam_angle_name("  Cam A  ", ""), "Cam A");
        // Both blank stays blank (creation-time media-derived
        // defaulting is unreachable from an existing row — see the
        // helper docs); the section displays the angle id instead.
        assert_eq!(sanitize_multicam_angle_name("", ""), "");
        assert_eq!(sanitize_multicam_angle_name("", "  "), "");
        assert_eq!(sanitize_multicam_angle_name("", "Cam X"), "Cam X");
        // Interior whitespace is preserved verbatim.
        assert_eq!(
            sanitize_multicam_angle_name("Cam A", "Wide  Shot"),
            "Wide  Shot"
        );
    }

    #[test]
    fn multicam_sanitize_trims_drops_blank_and_rederives_active() {
        let mut view = ClipPropsView::new(ClipKind::Video, "c");
        view.multicam = Some(MulticamProps {
            source_id: " mcsrc_1 ".to_string(),
            source_name: " Panel ".to_string(),
            active_angle_id: " angle_b ".to_string(),
            angles: vec![
                MulticamAngleRow {
                    angle_id: " angle_a ".to_string(),
                    name: " Cam A ".to_string(),
                    media_id: " media-a ".to_string(),
                    offset_sec: f64::NAN,
                    is_active: true, // stale: active is angle_b
                },
                MulticamAngleRow {
                    angle_id: "  ".to_string(),
                    name: "Blank".to_string(),
                    media_id: "media-x".to_string(),
                    offset_sec: 1.0,
                    is_active: false,
                },
                MulticamAngleRow {
                    angle_id: "angle_b".to_string(),
                    name: String::new(),
                    media_id: "media-b".to_string(),
                    offset_sec: -0.0,
                    is_active: false, // stale: sanitize re-derives
                },
            ],
            audio_mode: crate::multicam::MulticamAudioMode::Fixed {
                angle_id: " angle_a ".to_string(),
            },
            resolved: true,
        });
        view.sanitize();
        let props = view.multicam.expect("non-blank source id survives");
        assert_eq!(props.source_id, "mcsrc_1");
        assert_eq!(props.source_name, "Panel");
        assert_eq!(props.active_angle_id, "angle_b");
        assert_eq!(props.angles.len(), 2); // blank-id row dropped
        assert_eq!(props.angles[0].angle_id, "angle_a");
        assert_eq!(props.angles[0].name, "Cam A");
        assert_eq!(props.angles[0].offset_sec, 0.0); // NaN -> 0.0
        assert!(!props.angles[0].is_active);
        assert_eq!(props.angles[1].offset_sec, 0.0); // -0.0 -> 0.0
        assert!(props.angles[1].offset_sec.is_sign_positive());
        assert!(props.angles[1].is_active);
        // Names trim-only in `sanitize_multicam_props`: a blank name
        // stays blank here (no previous known); the keep-previous
        // revert is `sanitize_multicam_angle_name`'s (tested above).
        assert_eq!(props.angles[1].name, "");
        assert_eq!(
            props.audio_mode,
            crate::multicam::MulticamAudioMode::Fixed {
                angle_id: "angle_a".to_string()
            }
        );

        // Blank source id drops the whole snapshot on sanitize.
        view.multicam = Some(MulticamProps {
            source_id: "   ".to_string(),
            source_name: String::new(),
            active_angle_id: "angle_a".to_string(),
            angles: Vec::new(),
            audio_mode: crate::multicam::MulticamAudioMode::Follow,
            resolved: false,
        });
        view.sanitize();
        assert_eq!(view.multicam, None);
    }

    #[test]
    fn multicam_snapshot_is_not_written_to_model_clip_or_changed_fields() {
        // Seam (T2505): `apply_to_model_clip` takes only a clip, so
        // multicam edits stay in the view — the clip's metadata tag
        // is preserved untouched and neither changed-fields list
        // reports the snapshot (the host diffs against the source).
        let mut clip = multicam_tagged_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        let mut edited = multicam_props_from_source(&sample_multicam_source(), "angle_b");
        edited.angles[1].offset_sec = 9.0;
        edited.audio_mode =
            crate::multicam::MulticamAudioMode::Fixed { angle_id: "angle_a".to_string() };
        view.multicam = Some(edited);
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        let baseline = ClipPropsView::from_model_clip(&clip);
        assert!(!inspector_view_is_modified(&view, &baseline));

        let metadata_before = clip.metadata.clone();
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.metadata, metadata_before);

        let mut baseline_clip = multicam_tagged_model_clip();
        ClipPropsView::from_model_clip(&multicam_tagged_model_clip())
            .apply_to_model_clip(&mut baseline_clip);
        assert_eq!(clip, baseline_clip);
    }

    #[test]
    fn multicam_section_and_inspector_wiring_render_headless() {
        // Standalone section over a resolved snapshot: rendering
        // alone (default-open after a warm-up frame) mutates nothing
        // — including the per-angle name `TextEdit` (T2537), which
        // only mutates its row on interaction/lost focus.
        let source = sample_multicam_source();
        let expected = multicam_props_from_source(&source, "angle_b");
        let mut props = expected.clone();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_multicam_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, expected);

        // Full inspector with a resolved snapshot: selection and the
        // seeded snapshot survive the render untouched.
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.multicam = Some(expected.clone());
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_inspector(ui, &mut selected);
                });
            });
        }
        let view = selected.expect("selection survives render");
        assert_eq!(view.multicam, Some(expected));

        // Tag-only (unresolved) snapshot from `from_model_clip*`
        // also renders headlessly (the honest unavailable section)
        // and is not resolved or dropped by rendering.
        let mut selected = Some(ClipPropsView::from_model_clip(
            &multicam_tagged_model_clip(),
        ));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        let snapshot = view.multicam.expect("tag-only snapshot survives");
        assert!(!snapshot.resolved);
        assert_eq!(snapshot.source_id, "mcsrc_1");
    }

    // --- crop snapshot (T2549, migration 3.3.3) ---

    /// Model clip carrying a stored crop (exact binary fractions so
    /// the f64 -> f32 -> f64 round trip is exact) plus an unknown
    /// extra key: `x=0.125, y=0.25, width=0.5, height=0.625`, i.e.
    /// per-edge shaves left=0.125, top=0.25, right=0.375,
    /// bottom=0.125.
    fn cropped_model_clip() -> crate::model::Clip {
        let mut clip = sample_model_clip();
        clip.transform.crop = Some(crate::model::Crop {
            x: 0.125,
            y: 0.25,
            width: 0.5,
            height: 0.625,
            extra: std::collections::BTreeMap::from([(
                "futureCropField".to_string(),
                serde_json::json!("feather"),
            )]),
        });
        clip
    }

    #[test]
    fn crop_props_from_model_seeding_and_roundtrip() {
        // Absent model crop: resolved identity seed (so a crop can be
        // created where none existed), in the free helper and in
        // `from_model_clip*`; `new()` (no clip) stays `None`.
        let plain = sample_model_clip();
        assert_eq!(plain.transform.crop, None);
        let seeded = crop_props_from_model_clip(&plain).expect("always seeds Some");
        assert!(seeded.resolved);
        assert_eq!(seeded.rect(), crate::crop::CropRect::default());
        assert_eq!(seeded.to_model_crop_option(), None);
        assert_eq!(
            ClipPropsView::from_model_clip(&plain).crop,
            Some(seeded.clone())
        );
        assert_eq!(ClipPropsView::new(ClipKind::Video, "c").crop, None);
        assert_eq!(CropProps::default().resolved, false);

        // Stored crop: edges map x/y/1-x-w/1-y-h exactly, resolved,
        // and convert back to the same model rect (extra keys have
        // no snapshot counterpart and drop on conversion — the
        // differ never churns them, see the differ test).
        let clip = cropped_model_clip();
        let seeded = crop_props_from_model_clip(&clip).expect("stored crop seeds");
        assert!(seeded.resolved);
        assert_eq!(seeded.left, 0.125);
        assert_eq!(seeded.top, 0.25);
        assert_eq!(seeded.right, 0.375);
        assert_eq!(seeded.bottom, 0.125);
        assert_eq!(
            ClipPropsView::from_model_clip(&clip).crop,
            Some(seeded.clone())
        );
        let model = seeded
            .to_model_crop_option()
            .expect("non-identity converts to Some");
        assert_eq!(model.x, 0.125);
        assert_eq!(model.y, 0.25);
        assert_eq!(model.width, 0.5);
        assert_eq!(model.height, 0.625);

        // Full-frame stored crop seeds the identity rect (and
        // converts back to `None`, the absent spelling).
        let mut full = sample_model_clip();
        full.transform.crop = Some(crate::model::Crop {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            extra: std::collections::BTreeMap::new(),
        });
        let seeded = crop_props_from_model_clip(&full).expect("full-frame seeds");
        assert!(seeded.resolved);
        assert_eq!(seeded.rect(), crate::crop::CropRect::default());
        assert_eq!(seeded.to_model_crop_option(), None);
    }

    #[test]
    fn crop_sanitize_clamps_edges_and_pairs() {
        // Per-edge: below 0 -> 0, above the CropRect cap -> 0.9
        // (inside the 0..=1 fraction range), non-finite -> 0.
        let mut view = ClipPropsView::new(ClipKind::Video, "c");
        view.crop = Some(CropProps {
            left: -0.5,
            top: 1.5,
            right: f32::NAN,
            bottom: f32::INFINITY,
            resolved: true,
        });
        view.sanitize();
        let props = view.crop.expect("identity-ish snapshot stays Some");
        assert_eq!(props.left, 0.0);
        assert_eq!(props.top, crate::crop::MAX_EDGE_FRACTION);
        assert!(props.top <= 1.0);
        assert_eq!(props.right, 0.0);
        assert_eq!(props.bottom, 0.0);
        assert!(props.resolved);

        // -0.0 normalises to +0.0 through the clamp.
        let mut props = CropProps {
            left: -0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            resolved: true,
        };
        sanitize_crop_props(&mut props);
        assert_eq!(props.left, 0.0);
        assert!(props.left.is_sign_positive());

        // Opposite pair over-fill scales back proportionally to the
        // 0.99 pair bound (visible sliver preserved).
        let mut props = CropProps {
            left: 0.8,
            right: 0.8,
            top: 0.0,
            bottom: 0.0,
            resolved: true,
        };
        props.sanitize();
        assert!(
            (props.left + props.right - crate::crop::MAX_EDGE_PAIR_FRACTION).abs() < 1e-5,
            "pair sum {}",
            props.left + props.right
        );
        assert!((props.left - props.right).abs() < 1e-6);

        // In-range edges are kept verbatim (idempotent sanitize).
        let mut props = CropProps {
            left: 0.125,
            top: 0.25,
            right: 0.375,
            bottom: 0.125,
            resolved: true,
        };
        let before = props.clone();
        sanitize_crop_props(&mut props);
        assert_eq!(props, before);
    }

    #[test]
    fn crop_differ_from_model_cases() {
        // Freshly seeded snapshots never differ (stored crop,
        // absent crop, and full-frame spellings alike).
        let cropped = cropped_model_clip();
        let seeded = crop_props_from_model_clip(&cropped).expect("seeded");
        assert!(!crop_props_differ_from_model(&seeded, &cropped));

        let plain = sample_model_clip();
        let identity = crop_props_from_model_clip(&plain).expect("seeded identity");
        assert!(!crop_props_differ_from_model(&identity, &plain));

        // Any edge edit differs; Reset restores the no-diff state
        // against an uncropped clip, and is itself a diff against a
        // cropped clip (applying it writes `None`, clearing).
        let mut edited = identity.clone();
        edited.left = 0.25;
        assert!(crop_props_differ_from_model(&edited, &plain));
        edited.reset();
        assert!(!crop_props_differ_from_model(&edited, &plain));

        let mut cleared = seeded.clone();
        cleared.reset();
        assert!(crop_props_differ_from_model(&cleared, &cropped));
        assert_eq!(cleared.to_model_crop_option(), None);

        // Cross-clip: the identity snapshot differs from a cropped
        // model clip, the cropped seed differs from an uncropped one.
        assert!(crop_props_differ_from_model(&identity, &cropped));
        assert!(crop_props_differ_from_model(&seeded, &plain));

        // Unresolved placeholders never differ (nothing seeded to
        // persist), whatever their edges hold.
        let placeholder = CropProps {
            left: 0.5,
            ..Default::default()
        };
        assert!(!placeholder.resolved);
        assert!(!crop_props_differ_from_model(&placeholder, &cropped));
        assert!(!crop_props_differ_from_model(&placeholder, &plain));
    }

    #[test]
    fn crop_snapshot_is_not_written_to_clip_or_changed_fields() {
        // Seam (T2549): `apply_to_model_clip` preserves
        // `transform.crop` (incl. unknown extra keys) untouched, and
        // neither changed-fields list reports the snapshot — the
        // app host diffs via `crop_props_differ_from_model`.
        let mut clip = cropped_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.crop = Some(CropProps {
            left: 0.5,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            resolved: true,
        });
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        let baseline = ClipPropsView::from_model_clip(&clip);
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);

        let crop_before = clip.transform.crop.clone();
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.transform.crop, crop_before);

        let mut baseline_clip = cropped_model_clip();
        ClipPropsView::from_model_clip(&cropped_model_clip())
            .apply_to_model_clip(&mut baseline_clip);
        assert_eq!(clip, baseline_clip);
    }

    #[test]
    fn crop_section_and_inspector_render_headless() {
        // Standalone section over a resolved, sanitized snapshot:
        // rendering alone mutates nothing.
        let expected = CropProps {
            left: 0.125,
            top: 0.25,
            right: 0.375,
            bottom: 0.125,
            resolved: true,
        };
        let mut props = expected.clone();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_crop_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, expected);

        // Unresolved placeholder also renders headlessly (the
        // honest unavailable section) and stays unresolved.
        let mut props = CropProps::default();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_crop_section(ui, &mut props);
            });
        });
        assert_eq!(props, CropProps::default());

        // Full inspector, resolved snapshot seeded by hand on a
        // `new` view: selection + snapshot survive the render.
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.crop = Some(expected.clone());
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_inspector(ui, &mut selected);
                });
            });
        }
        let view = selected.expect("selection survives render");
        assert_eq!(view.crop, Some(expected));

        // Full inspector from_model_clip* (resolved seed incl. the
        // stored-crop edges): survives render untouched.
        let clip = cropped_model_clip();
        let seeded = crop_props_from_model_clip(&clip);
        let mut selected = Some(ClipPropsView::from_model_clip(&clip));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.crop, seeded);

        // None case: an unseeded `new` view renders the inspector
        // without a Crop section and keeps `crop == None`.
        let mut selected = Some(ClipPropsView::new(ClipKind::Video, "clip"));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.crop, None);
    }

    // --- hsl-by-color sector snapshot (T2784, migration 3.5.4) ---

    /// The sectors carried by [`graded_model_clip`].
    fn graded_sectors() -> crate::color::HslSectors {
        let mut sectors = crate::color::HslSectors::default();
        sectors.hue[0] = 30.0;
        sectors.saturation[1] = 0.25;
        sectors.luminance[2] = -0.125;
        sectors.hue[7] = -45.0;
        sectors
    }

    /// Model clip carrying a stored `color_grading.hsl` grade
    /// (written through the lib carrier merge, plus an unknown
    /// top-level grading key the sector snapshot never reads).
    fn graded_model_clip() -> crate::model::Clip {
        let mut clip = sample_model_clip();
        let mut grading = crate::color::with_hsl_sectors(
            &crate::model::ClipColorGrading::default(),
            &graded_sectors(),
        );
        grading.extra.insert(
            "futureGradingField".to_string(),
            serde_json::json!("kept"),
        );
        clip.color_grading = Some(grading);
        clip
    }

    #[test]
    fn hsl_sectors_seed_from_model_and_defaults() {
        // Absent grading: resolved identity seed (the scalar /
        // crop identity-seed precedent), in the free helper and
        // in `from_model_clip*`; `new()` (no clip) stays `None`.
        let plain = sample_model_clip();
        assert_eq!(plain.color_grading, None);
        let seeded = hsl_sectors_props_from_model_clip(&plain).expect("always seeds Some");
        assert_eq!(seeded, crate::color::HslSectors::default());
        assert!(seeded.is_identity());
        assert_eq!(
            ClipPropsView::from_model_clip(&plain).hsl_sectors,
            Some(seeded.clone())
        );
        assert_eq!(ClipPropsView::new(ClipKind::Video, "c").hsl_sectors, None);

        // Present grading with no `hsl` sub-object: identity too.
        let mut no_hsl = sample_model_clip();
        no_hsl.color_grading = Some(crate::model::ClipColorGrading::default());
        assert_eq!(
            hsl_sectors_props_from_model_clip(&no_hsl),
            Some(crate::color::HslSectors::default())
        );

        // Stored grade: per-sector read through the lib carrier
        // conversion, in the free helper and in `from_model_clip*`.
        let graded = graded_model_clip();
        let expected = graded_sectors();
        assert_eq!(
            crate::color::hsl_sectors_from_color_grading(
                graded.color_grading.as_ref().expect("grading")
            ),
            expected
        );
        let seeded = hsl_sectors_props_from_model_clip(&graded).expect("stored seeds");
        assert_eq!(seeded, expected);
        assert_eq!(seeded.hue[0], 30.0);
        assert_eq!(seeded.saturation[1], 0.25);
        assert_eq!(seeded.luminance[2], -0.125);
        assert_eq!(seeded.hue[7], -45.0);
        assert!(!seeded.is_identity());
        assert_eq!(
            ClipPropsView::from_model_clip(&graded).hsl_sectors,
            Some(seeded)
        );

        // Wild stored spellings sanitize on seed: out-of-range
        // clamps, non-finite neutralizes, short arrays read as
        // neutral past their end.
        let mut wild = sample_model_clip();
        wild.color_grading = Some(crate::model::ClipColorGrading {
            hsl: Some(crate::model::HslValues {
                hue: vec![999.0, f64::NAN],
                saturation: vec![2.0],
                luminance: vec![-2.0, 0.5, 9.0],
                extra: std::collections::BTreeMap::new(),
            }),
            ..Default::default()
        });
        let seeded = hsl_sectors_props_from_model_clip(&wild).expect("wild seeds");
        assert_eq!(seeded.hue[0], 180.0);
        assert_eq!(seeded.hue[1], 0.0);
        assert_eq!(seeded.hue[2], 0.0);
        assert_eq!(seeded.saturation[0], 1.0);
        assert_eq!(seeded.saturation[1], 0.0);
        assert_eq!(seeded.luminance[0], -1.0);
        assert_eq!(seeded.luminance[1], 0.5);
        assert_eq!(seeded.luminance[2], 1.0);
    }

    #[test]
    fn hsl_sectors_sanitize_clamps_and_keeps_identity_some() {
        // Out-of-range clamps; non-finite neutralizes (hue is
        // degrees `-180..=180`, saturation/luminance `-1..=1`).
        let mut wild = crate::color::HslSectors::default();
        wild.hue[0] = 999.0;
        wild.hue[1] = -999.0;
        wild.hue[2] = f64::NAN;
        wild.saturation[0] = 2.0;
        wild.saturation[1] = -2.0;
        wild.saturation[2] = f64::INFINITY;
        wild.luminance[0] = -5.0;
        wild.luminance[1] = 5.0;
        let mut view = ClipPropsView::new(ClipKind::Video, "c");
        view.hsl_sectors = Some(wild);
        view.sanitize();
        let sectors = view.hsl_sectors.expect("snapshot stays Some");
        assert_eq!(sectors.hue[0], 180.0);
        assert_eq!(sectors.hue[1], -180.0);
        assert_eq!(sectors.hue[2], 0.0);
        assert_eq!(sectors.saturation[0], 1.0);
        assert_eq!(sectors.saturation[1], -1.0);
        assert_eq!(sectors.saturation[2], 0.0);
        assert_eq!(sectors.luminance[0], -1.0);
        assert_eq!(sectors.luminance[1], 1.0);

        // Identity stays `Some` (the documented scalar/crop
        // precedent — NOT the preview/export identity-to-`None`
        // effective resolution), and `None` stays `None`.
        let mut view = ClipPropsView::new(ClipKind::Video, "c");
        let mut neutral = crate::color::HslSectors::default();
        neutral.saturation[0] = f64::NAN;
        view.hsl_sectors = Some(neutral);
        view.sanitize();
        assert_eq!(view.hsl_sectors, Some(crate::color::HslSectors::default()));
        let mut view = ClipPropsView::new(ClipKind::Video, "c");
        view.sanitize();
        assert_eq!(view.hsl_sectors, None);

        // In-range sectors are kept verbatim (idempotent) via
        // the free helper.
        let mut clean = graded_sectors();
        let before = clean;
        sanitize_hsl_sectors_props(&mut clean);
        assert_eq!(clean, before);
    }

    #[test]
    fn hsl_sectors_differ_round_trip_through_carrier() {
        // Freshly seeded snapshots never differ (stored grade
        // and absent grading alike).
        let graded = graded_model_clip();
        let seeded = hsl_sectors_props_from_model_clip(&graded).expect("seeded");
        assert!(!hsl_sectors_differ_from_model(&seeded, &graded));

        let plain = sample_model_clip();
        let identity = hsl_sectors_props_from_model_clip(&plain).expect("seeded identity");
        assert!(!hsl_sectors_differ_from_model(&identity, &plain));

        // An edited sector differs...
        let mut edited = seeded.clone();
        edited.hue[3] = 15.0;
        edited.saturation[3] = 0.5;
        assert!(hsl_sectors_differ_from_model(&edited, &graded));
        assert!(hsl_sectors_differ_from_model(&edited, &plain));

        // ...and writing it through the carrier merge makes the
        // differ report no diff (and reseeds to the edit).
        let mut written = graded.clone();
        let existing = written.color_grading.clone().expect("grading");
        written.color_grading = Some(crate::color::with_hsl_sectors(&existing, &edited));
        assert!(!hsl_sectors_differ_from_model(&edited, &written));
        assert_eq!(hsl_sectors_props_from_model_clip(&written), Some(edited.clone()));

        // Identity against a stored grade differs (reset-all
        // writes explicit zero arrays); the stored seed against
        // an ungraded clip differs (cross-clip).
        assert!(hsl_sectors_differ_from_model(&identity, &graded));
        assert!(hsl_sectors_differ_from_model(&seeded, &plain));

        // Sanitized-equal spellings never differ: a wild hue
        // that clamps to the stored sector compares equal after
        // the carrier round-trip.
        let mut capped = seeded.clone();
        capped.hue[0] = 180.0;
        let mut capped_clip = plain.clone();
        capped_clip.color_grading = Some(crate::color::with_hsl_sectors(
            &crate::model::ClipColorGrading::default(),
            &capped,
        ));
        let mut wild_spelling = capped.clone();
        wild_spelling.hue[0] = 999.0;
        assert!(!hsl_sectors_differ_from_model(&wild_spelling, &capped_clip));
        wild_spelling.hue[0] = 179.0;
        assert!(hsl_sectors_differ_from_model(&wild_spelling, &capped_clip));

        // Pure: the differ mutates neither input.
        let clip_before = graded.clone();
        let sectors_before = edited.clone();
        let _ = hsl_sectors_differ_from_model(&edited, &graded);
        assert_eq!(graded, clip_before);
        assert_eq!(edited, sectors_before);
    }

    #[test]
    fn hsl_sectors_snapshot_is_not_written_to_clip_or_changed_fields() {
        // Seam (T2784): `apply_to_model_clip` preserves
        // `color_grading` untouched, neither changed-fields
        // list reports a sector edit, and `refreshed_from_model`
        // preserves the snapshot — the app host diffs via
        // `hsl_sectors_differ_from_model`.
        let mut clip = graded_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        let mut edited = graded_sectors();
        edited.saturation[3] = 0.5;
        edited.hue[4] = 10.0;
        view.hsl_sectors = Some(edited.clone());
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        let baseline = ClipPropsView::from_model_clip(&clip);
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);

        // A clean refresh canonicalizes the model-backed fields
        // but preserves the sector snapshot untouched.
        assert!(refreshed_from_model(&mut view, &clip));
        assert_eq!(view.hsl_sectors, Some(edited.clone()));

        let grading_before = clip.color_grading.clone();
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.color_grading, grading_before);

        let mut baseline_clip = graded_model_clip();
        ClipPropsView::from_model_clip(&graded_model_clip())
            .apply_to_model_clip(&mut baseline_clip);
        assert_eq!(clip, baseline_clip);
    }

    #[test]
    fn merge_hsl_sectors_table() {
        let with_sectors = |sectors: crate::color::HslSectors| {
            let mut view = merge_view();
            view.hsl_sectors = Some(sectors);
            view
        };
        assert_eq!(merge_hsl_sectors(&[]), None);
        // Unanimous sectors merge, identity included.
        assert_eq!(
            merge_hsl_sectors(&[
                with_sectors(graded_sectors()),
                with_sectors(graded_sectors()),
            ]),
            Some(graded_sectors())
        );
        assert_eq!(
            merge_hsl_sectors(&[
                with_sectors(crate::color::HslSectors::default()),
                with_sectors(crate::color::HslSectors::default()),
            ]),
            Some(crate::color::HslSectors::default())
        );
        // Sanitized-equal sectors merge (999 clamps to 180).
        let mut wild = graded_sectors();
        wild.hue[0] = 999.0;
        let mut capped = graded_sectors();
        capped.hue[0] = 180.0;
        assert_eq!(
            merge_hsl_sectors(&[with_sectors(wild), with_sectors(capped.clone())]),
            Some(capped)
        );
        // Mixed sectors / mixed presence: clear.
        let mut other = graded_sectors();
        other.luminance[5] = 0.25;
        assert_eq!(
            merge_hsl_sectors(&[with_sectors(graded_sectors()), with_sectors(other)]),
            None
        );
        assert_eq!(
            merge_hsl_sectors(&[with_sectors(graded_sectors()), merge_view()]),
            None
        );
        assert_eq!(merge_hsl_sectors(&[merge_view(), merge_view()]), None);
    }

    #[test]
    fn hsl_sectors_section_and_inspector_render_headless() {
        // Standalone section over a populated snapshot:
        // rendering alone mutates nothing.
        let expected = graded_sectors();
        let mut sectors = expected;
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_hsl_sectors_section(ui, &mut sectors);
                });
            });
        }
        assert_eq!(sectors, expected);

        // Full inspector, video kind carrying a snapshot
        // (seeded by hand on a `new` view): survives render.
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.hsl_sectors = Some(expected);
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_inspector(ui, &mut selected);
                });
            });
        }
        let view = selected.expect("selection survives render");
        assert_eq!(view.hsl_sectors, Some(expected));

        // Full inspector from_model_clip* (resolved seed from
        // the stored grading): survives render untouched.
        let clip = graded_model_clip();
        let seeded = hsl_sectors_props_from_model_clip(&clip);
        let mut selected = Some(ClipPropsView::from_model_clip(&clip));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.hsl_sectors, seeded);

        // Non-visual gate: an audio view carrying a snapshot
        // renders the inspector without the Color section and
        // keeps the snapshot untouched.
        let mut view = ClipPropsView::new(ClipKind::Audio, "clip");
        view.hsl_sectors = Some(expected);
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.hsl_sectors, Some(expected));

        // None case: an unseeded `new` view renders the
        // inspector without a Color section and keeps
        // `hsl_sectors == None`.
        let mut selected = Some(ClipPropsView::new(ClipKind::Video, "clip"));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.hsl_sectors, None);
    }

    // --- green screen snapshot (T2615, migration 3.5.6) ---

    /// Model clip carrying typed chroma-key settings (exact binary
    /// fractions so the f64 -> f32 -> f64 round trip is exact) plus
    /// an unknown extra key.
    fn keyed_model_clip() -> crate::model::Clip {
        let mut clip = sample_model_clip();
        clip.chroma_key = Some(crate::model::ChromaKeySettings {
            enabled: true,
            key_color: crate::model::Rgb {
                r: 0.25,
                g: 0.5,
                b: 0.75,
                extra: std::collections::BTreeMap::new(),
            },
            tolerance: 0.5,
            edge_softness: 0.25,
            spill_suppression: 0.125,
            extra: std::collections::BTreeMap::from([(
                "futureKeyField".to_string(),
                serde_json::json!("future"),
            )]),
        });
        clip
    }

    /// Model clip carrying a `"chromaKey"` effect with params
    /// (exact binary fractions).
    fn chroma_key_effect_clip() -> crate::model::Clip {
        let mut clip = sample_model_clip();
        clip.effects = vec![crate::model::Effect {
            id: "fx-key".to_string(),
            effect_type: "chromaKey".to_string(),
            params: std::collections::BTreeMap::from([
                (
                    "keyColor".to_string(),
                    serde_json::json!({"r": 0.25, "g": 0.5, "b": 0.75}),
                ),
                ("tolerance".to_string(), serde_json::json!(0.5)),
                ("edgeSoftness".to_string(), serde_json::json!(0.25)),
                ("spillSuppression".to_string(), serde_json::json!(0.125)),
            ]),
            enabled: true,
            metadata: None,
            extra: std::collections::BTreeMap::new(),
        }];
        clip
    }

    #[test]
    fn greenscreen_props_from_model_seeding_and_precedence() {
        // Absent key (neither spelling): resolved disabled defaults
        // (green key, web tolerance/edge/spill fallbacks), in the
        // free helper and in `from_model_clip*`; `new()` (no clip)
        // stays `None` and `Default` is the unresolved placeholder.
        let plain = sample_model_clip();
        let seeded = greenscreen_props_from_model_clip(&plain).expect("always seeds Some");
        assert!(seeded.resolved);
        assert!(!seeded.enabled);
        assert_eq!(seeded.key_r, DEFAULT_GREENSCREEN_KEY_COLOR[0]);
        assert_eq!(seeded.key_g, DEFAULT_GREENSCREEN_KEY_COLOR[1]);
        assert_eq!(seeded.key_b, DEFAULT_GREENSCREEN_KEY_COLOR[2]);
        assert_eq!(seeded.tolerance, DEFAULT_GREENSCREEN_TOLERANCE);
        assert_eq!(seeded.edge_softness, DEFAULT_GREENSCREEN_EDGE_SOFTNESS);
        assert_eq!(seeded.spill_suppression, DEFAULT_GREENSCREEN_SPILL_SUPPRESSION);
        assert_eq!(seeded.to_model_chroma_key_option(), None);
        assert_eq!(
            ClipPropsView::from_model_clip(&plain).greenscreen,
            Some(seeded.clone())
        );
        assert_eq!(ClipPropsView::new(ClipKind::Video, "c").greenscreen, None);
        assert_eq!(GreenScreenProps::default().resolved, false);
        assert!(!GreenScreenProps::default().enabled);

        // Typed settings: fields map exactly, resolved, and convert
        // back to the same settings (extra keys have no snapshot
        // counterpart and drop on conversion — the differ never
        // churns them, see the differ test).
        let keyed = keyed_model_clip();
        let seeded = greenscreen_props_from_model_clip(&keyed).expect("typed seeds");
        assert!(seeded.resolved);
        assert!(seeded.enabled);
        assert_eq!(seeded.key_r, 0.25);
        assert_eq!(seeded.key_g, 0.5);
        assert_eq!(seeded.key_b, 0.75);
        assert_eq!(seeded.tolerance, 0.5);
        assert_eq!(seeded.edge_softness, 0.25);
        assert_eq!(seeded.spill_suppression, 0.125);
        assert_eq!(
            ClipPropsView::from_model_clip(&keyed).greenscreen,
            Some(seeded.clone())
        );
        let model = seeded
            .to_model_chroma_key_option()
            .expect("enabled converts to Some");
        assert!(model.enabled);
        assert_eq!(model.key_color.r, 0.25);
        assert_eq!(model.key_color.g, 0.5);
        assert_eq!(model.key_color.b, 0.75);
        assert_eq!(model.tolerance, 0.5);
        assert_eq!(model.edge_softness, 0.25);
        assert_eq!(model.spill_suppression, 0.125);
        assert!(model.extra.is_empty());
        assert!(model.key_color.extra.is_empty());

        // `"chromaKey"` effect params: same values from the effect.
        let effect_clip = chroma_key_effect_clip();
        let seeded = greenscreen_props_from_model_clip(&effect_clip).expect("effect seeds");
        assert!(seeded.enabled);
        assert_eq!(seeded.key_r, 0.25);
        assert_eq!(seeded.key_g, 0.5);
        assert_eq!(seeded.key_b, 0.75);
        assert_eq!(seeded.tolerance, 0.5);
        assert_eq!(seeded.edge_softness, 0.25);
        assert_eq!(seeded.spill_suppression, 0.125);

        // Effect wins over typed settings when both are present
        // (web display precedence), in either enabled state.
        let mut both = chroma_key_effect_clip();
        both.chroma_key = keyed_model_clip().chroma_key;
        let seeded = greenscreen_props_from_model_clip(&both).expect("both seed");
        assert!(seeded.enabled);
        assert_eq!(seeded.key_r, 0.25);
        both.effects[0].enabled = false;
        let seeded = greenscreen_props_from_model_clip(&both).expect("disabled effect seeds");
        assert!(!seeded.enabled);
        assert_eq!(seeded.key_r, 0.25);

        // Empty/wrong-typed/out-of-range params fall back per field
        // to the web defaults (missing channel -> green default).
        let mut sparse = sample_model_clip();
        sparse.effects = vec![crate::model::Effect {
            id: "fx-sparse".to_string(),
            effect_type: "chromaKey".to_string(),
            params: std::collections::BTreeMap::from([
                (
                    "keyColor".to_string(),
                    serde_json::json!({"r": 2.0, "g": -1.0}),
                ),
                ("tolerance".to_string(), serde_json::json!("high")),
                ("edgeSoftness".to_string(), serde_json::json!(2.0)),
                ("spillSuppression".to_string(), serde_json::json!(-0.5)),
            ]),
            enabled: true,
            metadata: None,
            extra: std::collections::BTreeMap::new(),
        }];
        let seeded = greenscreen_props_from_model_clip(&sparse).expect("sparse seeds");
        assert!(seeded.enabled);
        assert_eq!(seeded.key_r, 1.0);
        assert_eq!(seeded.key_g, 0.0);
        assert_eq!(seeded.key_b, 0.0);
        assert_eq!(seeded.tolerance, DEFAULT_GREENSCREEN_TOLERANCE);
        assert_eq!(seeded.edge_softness, 1.0);
        assert_eq!(seeded.spill_suppression, 0.0);
    }

    #[test]
    fn greenscreen_sanitize_clamps_and_fallbacks() {
        // Out-of-range saturates; non-finite falls back per field
        // (r channel and tolerance shown here, the rest below);
        // `-0.0` normalises; the snapshot stays `Some` (disabled /
        // identity is a meaningful resolved state).
        let mut view = ClipPropsView::new(ClipKind::Video, "c");
        view.greenscreen = Some(GreenScreenProps {
            enabled: true,
            key_r: f32::NAN,
            key_g: -2.0,
            key_b: 3.0,
            tolerance: f32::INFINITY,
            edge_softness: -0.0,
            spill_suppression: 2.0,
            resolved: true,
            sample_bg_requested: false,
        });
        view.sanitize();
        let props = view.greenscreen.expect("snapshot stays Some");
        assert_eq!(props.key_r, DEFAULT_GREENSCREEN_KEY_COLOR[0]);
        assert_eq!(props.key_g, 0.0);
        assert_eq!(props.key_b, 1.0);
        assert_eq!(props.tolerance, DEFAULT_GREENSCREEN_TOLERANCE);
        assert_eq!(props.edge_softness, 0.0);
        assert!(props.edge_softness.is_sign_positive());
        assert_eq!(props.spill_suppression, 1.0);
        assert!(props.enabled);
        assert!(props.resolved);

        // Remaining non-finite fallbacks (g channel, edge, spill).
        let mut props = GreenScreenProps {
            enabled: false,
            key_r: 0.25,
            key_g: f32::NEG_INFINITY,
            key_b: 0.75,
            tolerance: 0.5,
            edge_softness: f32::NAN,
            spill_suppression: f32::INFINITY,
            resolved: true,
            sample_bg_requested: false,
        };
        props.sanitize();
        assert_eq!(props.key_g, DEFAULT_GREENSCREEN_KEY_COLOR[1]);
        assert_eq!(props.edge_softness, DEFAULT_GREENSCREEN_EDGE_SOFTNESS);
        assert_eq!(props.spill_suppression, DEFAULT_GREENSCREEN_SPILL_SUPPRESSION);
        assert_eq!(props.key_r, 0.25);
        assert_eq!(props.tolerance, 0.5);

        // In-range values are kept verbatim (idempotent sanitize).
        let mut props = GreenScreenProps {
            enabled: true,
            key_r: 0.25,
            key_g: 0.5,
            key_b: 0.75,
            tolerance: 0.5,
            edge_softness: 0.25,
            spill_suppression: 0.125,
            resolved: true,
            sample_bg_requested: false,
        };
        let before = props.clone();
        sanitize_greenscreen_props(&mut props);
        assert_eq!(props, before);
    }

    #[test]
    fn greenscreen_differ_and_to_model_cases() {
        // Freshly seeded snapshots never differ (typed settings,
        // effect params, and absent-key spellings alike).
        let keyed = keyed_model_clip();
        let seeded = greenscreen_props_from_model_clip(&keyed).expect("seeded");
        assert!(!greenscreen_props_differ_from_model(&seeded, &keyed));

        let effect_clip = chroma_key_effect_clip();
        let effect_seeded =
            greenscreen_props_from_model_clip(&effect_clip).expect("seeded");
        assert!(!greenscreen_props_differ_from_model(&effect_seeded, &effect_clip));

        let plain = sample_model_clip();
        let identity = greenscreen_props_from_model_clip(&plain).expect("seeded defaults");
        assert!(!greenscreen_props_differ_from_model(&identity, &plain));

        // Enabling with default settings differs against an absent
        // key; disabling differs against an enabled key (applying
        // writes `None`, clearing); any enabled-field edit differs.
        let mut enabled = identity.clone();
        enabled.enabled = true;
        assert!(greenscreen_props_differ_from_model(&enabled, &plain));
        assert!(enabled.to_model_chroma_key_option().is_some());

        let mut disabled = seeded.clone();
        disabled.enabled = false;
        assert!(greenscreen_props_differ_from_model(&disabled, &keyed));
        assert_eq!(disabled.to_model_chroma_key_option(), None);

        let mut edited = seeded.clone();
        edited.tolerance = 0.75;
        assert!(greenscreen_props_differ_from_model(&edited, &keyed));
        let mut recoloured = seeded.clone();
        recoloured.key_r = 0.0;
        assert!(greenscreen_props_differ_from_model(&recoloured, &keyed));

        // Canonical-disabled semantics: tweaks made while disabled
        // convert to `None` on both sides, so they never differ on
        // their own (the section offers no editors while disabled).
        let mut disabled_tweaks = identity.clone();
        disabled_tweaks.key_r = 1.0;
        disabled_tweaks.tolerance = 0.9;
        assert!(!greenscreen_props_differ_from_model(&disabled_tweaks, &plain));

        // Cross-clip: the enabled typed seed differs from an
        // unkeyed model clip.
        assert!(greenscreen_props_differ_from_model(&seeded, &plain));

        // Conversion sanitizes on a copy: out-of-range / non-finite
        // editable values land as their clamped/fallback spellings.
        let mut wild = seeded.clone();
        wild.tolerance = 2.0;
        wild.key_r = f32::NAN;
        let model = wild
            .to_model_chroma_key_option()
            .expect("enabled converts to Some");
        assert_eq!(model.tolerance, 1.0);
        assert_eq!(model.key_color.r, 0.0);

        // Unresolved placeholders never differ (nothing seeded to
        // persist), whatever their fields hold.
        let placeholder = GreenScreenProps {
            enabled: true,
            tolerance: 0.9,
            ..Default::default()
        };
        assert!(!placeholder.resolved);
        assert!(!greenscreen_props_differ_from_model(&placeholder, &keyed));
        assert!(!greenscreen_props_differ_from_model(&placeholder, &plain));
    }

    #[test]
    fn greenscreen_snapshot_is_not_written_to_clip_or_changed_fields() {
        // Seam (T2615): `apply_to_model_clip` preserves
        // `chroma_key` (incl. unknown extra keys) and the
        // `"chromaKey"` effect untouched, and neither
        // changed-fields list reports the snapshot — the app host
        // diffs via `greenscreen_props_differ_from_model`.
        let mut clip = keyed_model_clip();
        clip.effects = chroma_key_effect_clip().effects;
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.greenscreen = Some(GreenScreenProps {
            enabled: true,
            key_r: 1.0,
            key_g: 0.0,
            key_b: 0.5,
            tolerance: 0.75,
            edge_softness: 0.5,
            spill_suppression: 0.25,
            resolved: true,
            sample_bg_requested: false,
        });
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        let baseline = ClipPropsView::from_model_clip(&clip);
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);

        let chroma_before = clip.chroma_key.clone();
        let effects_before = clip.effects.clone();
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.chroma_key, chroma_before);
        assert_eq!(clip.effects, effects_before);

        let mut baseline_clip = keyed_model_clip();
        baseline_clip.effects = chroma_key_effect_clip().effects;
        ClipPropsView::from_model_clip(&baseline_clip).apply_to_model_clip(&mut baseline_clip);
        assert_eq!(clip, baseline_clip);
    }

    #[test]
    fn greenscreen_section_and_inspector_render_headless() {
        // Standalone section over a resolved, in-range snapshot:
        // rendering alone mutates nothing (enabled and disabled).
        let enabled = GreenScreenProps {
            enabled: true,
            key_r: 0.25,
            key_g: 0.5,
            key_b: 0.75,
            tolerance: 0.5,
            edge_softness: 0.25,
            spill_suppression: 0.125,
            resolved: true,
            sample_bg_requested: false,
        };
        let mut props = enabled.clone();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_greenscreen_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, enabled);

        let mut props = GreenScreenProps {
            resolved: true,
            ..GreenScreenProps::default()
        };
        let expected_disabled = props.clone();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_greenscreen_section(ui, &mut props);
            });
        });
        assert_eq!(props, expected_disabled);

        // Unresolved placeholder also renders headlessly (the
        // honest unavailable section) and stays unresolved.
        let mut props = GreenScreenProps::default();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_greenscreen_section(ui, &mut props);
            });
        });
        assert_eq!(props, GreenScreenProps::default());

        // Full inspector, resolved snapshot seeded by hand on a
        // `new` view: selection + snapshot survive the render.
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.greenscreen = Some(enabled.clone());
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_inspector(ui, &mut selected);
                });
            });
        }
        let view = selected.expect("selection survives render");
        assert_eq!(view.greenscreen, Some(enabled));

        // Full inspector from_model_clip* (resolved seed incl. the
        // stored typed settings): survives render untouched.
        let clip = keyed_model_clip();
        let seeded = greenscreen_props_from_model_clip(&clip);
        let mut selected = Some(ClipPropsView::from_model_clip(&clip));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.greenscreen, seeded);

        // None case: an unseeded `new` view renders the inspector
        // without a Green Screen section and keeps the field `None`.
        let mut selected = Some(ClipPropsView::new(ClipKind::Video, "clip"));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.greenscreen, None);
    }

    #[test]
    fn greenscreen_sample_bg_flag_sanitize_seed_and_differ() {
        // T2726: the Sample-background request flag is UI-only —
        // never seeded from the model on any path (typed settings,
        // `"chromaKey"` effect, or the disabled-defaults path).
        for clip in [sample_model_clip(), keyed_model_clip(), chroma_key_effect_clip()] {
            let seeded = greenscreen_props_from_model_clip(&clip).expect("always seeds Some");
            assert!(!seeded.sample_bg_requested);
            assert_eq!(
                ClipPropsView::from_model_clip(&clip)
                    .greenscreen
                    .expect("from_model seeds")
                    .sample_bg_requested,
                false
            );
        }
        assert!(!GreenScreenProps::default().sample_bg_requested);

        // Sanitize preserves a latched flag (the
        // `track_requested` rule), at both the props and the
        // view level, while still clamping the unit fields.
        let mut props = GreenScreenProps {
            enabled: true,
            key_r: f32::NAN,
            sample_bg_requested: true,
            ..GreenScreenProps::default()
        };
        props.sanitize();
        assert!(props.sample_bg_requested);
        assert_eq!(props.key_r, DEFAULT_GREENSCREEN_KEY_COLOR[0]);

        let keyed = keyed_model_clip();
        let seeded = greenscreen_props_from_model_clip(&keyed).expect("seeded");
        let mut view = ClipPropsView::from_model_clip(&keyed);
        let baseline = view.clone();
        view.greenscreen.as_mut().expect("seeded").sample_bg_requested = true;
        view.sanitize();
        assert!(
            view.greenscreen
                .as_ref()
                .expect("snapshot stays Some")
                .sample_bg_requested,
            "view sanitize preserves the pending request"
        );

        // Neither differ reports the flag: the model differ goes
        // through `to_model_chroma_key_option` (which ignores it),
        // and neither changed-fields list reports the snapshot.
        let mut flagged = seeded.clone();
        flagged.sample_bg_requested = true;
        assert!(!greenscreen_props_differ_from_model(&flagged, &keyed));
        assert_eq!(
            flagged.to_model_chroma_key_option(),
            seeded.to_model_chroma_key_option()
        );
        let plain = sample_model_clip();
        assert!(greenscreen_props_differ_from_model(&flagged, &plain));
        let mut flagged_plain =
            greenscreen_props_from_model_clip(&plain).expect("seeded defaults");
        flagged_plain.sample_bg_requested = true;
        assert!(!greenscreen_props_differ_from_model(&flagged_plain, &plain));
        assert_eq!(changed_fields(&view, &keyed), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &keyed));
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);

        // The flag alone writes nothing through the model adapter.
        let mut clip = keyed.clone();
        let chroma_before = clip.chroma_key.clone();
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.chroma_key, chroma_before);
    }

    #[test]
    fn greenscreen_sample_bg_button_headless_render() {
        // Headless pattern (as in the loudness/motion sections):
        // `RawInput::default()` simulates no click, so rendering
        // alone never latches the flag — and a latched flag
        // survives the section's per-render sanitizes untouched
        // (the app host clears it after consuming; that consume
        // is the STOP-reported app hunk, not exercised here).
        let mut props = GreenScreenProps {
            enabled: true,
            key_r: 0.25,
            key_g: 0.5,
            key_b: 0.75,
            tolerance: 0.5,
            edge_softness: 0.25,
            spill_suppression: 0.125,
            resolved: true,
            sample_bg_requested: false,
        };
        let expected = props.clone();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_greenscreen_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, expected);
        assert!(!props.sample_bg_requested);

        props.sample_bg_requested = true;
        let expected = props.clone();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_greenscreen_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, expected, "latched request survives render");
    }

    #[test]
    fn greenscreen_corner_helpers_table() {
        // T2726 pure helpers for the app consume: per-channel
        // median (even counts average the two middle values,
        // truncated) and spread->threshold disagreement.
        assert_eq!(median_corner_color(&[]), [0, 0, 0]);
        assert!(!corners_disagree(&[]));
        assert_eq!(median_corner_color(&[[7, 8, 9]]), [7, 8, 9]);
        assert!(!corners_disagree(&[[7, 8, 9]]));

        assert_eq!(
            median_corner_color(&[[0, 10, 20], [30, 40, 50], [60, 70, 80]]),
            [30, 40, 50]
        );
        assert_eq!(
            median_corner_color(&[[10, 20, 30], [20, 40, 50], [30, 60, 70], [44, 80, 90]]),
            [25, 50, 60]
        );
        assert_eq!(median_corner_color(&[[0, 0, 0], [10, 20, 30]]), [5, 10, 15]);
        // One aberrant corner cannot swing the median.
        let outlier = [[10, 200, 30], [12, 204, 28], [11, 202, 32], [250, 0, 250]];
        assert_eq!(median_corner_color(&outlier), [11, 201, 31]);
        assert!(corners_disagree(&outlier));

        // Disagreement is strict `>` on the threshold, any channel.
        assert!(!corners_disagree(&[[5, 5, 5], [5, 5, 5]]));
        assert!(!corners_disagree(&[[0, 0, 0], [32, 32, 32]]));
        assert!(corners_disagree(&[[0, 0, 0], [33, 32, 32]]));
        assert!(corners_disagree(&[[100, 0, 0], [100, 33, 0]]));
        assert!(!corners_disagree(&[[100, 0, 0], [100, 32, 0]]));
        assert_eq!(
            GREENSCREEN_CORNER_DISAGREE_THRESHOLD, 32,
            "threshold pinned for the app refuse gate"
        );
    }

    #[test]
    fn morph_cut_note_gate_and_headless_render() {
        // T2726 (T2713 STOP): the Morph Cut export note is gated
        // on the selected cut's kind, post-copy-back.
        assert_eq!(
            MORPH_CUT_EXPORT_NOTE,
            "Morph Cut uses web optical-flow analysis — native export rejects it instead of substituting a dissolve; change the kind to export"
        );
        let cut = |kind| crate::transitions::CutTransition {
            kind,
            duration_sec: 1.5,
            alignment: crate::transitions::TransitionAlignment::Center,
            params: std::collections::BTreeMap::new(),
        };
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        assert!(!selected_cut_is_morph_cut(&view), "unseeded: no note");
        view.transition = Some(cut(crate::transitions::TransitionKind::Crossfade));
        assert!(!selected_cut_is_morph_cut(&view), "crossfade: no note");
        view.transition = Some(cut(crate::transitions::TransitionKind::Flash));
        assert!(!selected_cut_is_morph_cut(&view), "flash: no note");
        view.transition = Some(cut(crate::transitions::TransitionKind::MorphCut));
        assert!(selected_cut_is_morph_cut(&view), "morph cut: note");

        // Headless render (existing transition pattern): the
        // Morph Cut snapshot survives the full inspector render
        // and the gate still holds afterwards.
        let clip = sample_model_clip();
        let mut view =
            ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Video);
        view.transition = Some(cut(crate::transitions::TransitionKind::MorphCut));
        view.transition_cut_index = Some(2);
        let expected = view.transition.clone();
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.transition, expected);
        assert!(selected_cut_is_morph_cut(&view));
    }

    // --- blending + anchor snapshots (T2624, migration 3.5.3 remainder) ---

    #[test]
    fn blend_mode_kind_web_spellings_labels_and_order() {
        // The 28 web `BLEND_MODES` (types.ts) in declaration
        // order, with their stored spellings round-tripping.
        let expected = [
            "normal",
            "multiply",
            "screen",
            "overlay",
            "darken",
            "lighten",
            "color-dodge",
            "color-burn",
            "hard-light",
            "soft-light",
            "difference",
            "exclusion",
            "hue",
            "saturation",
            "color",
            "luminosity",
            "add",
            "linear-dodge",
            "linear-burn",
            "darker-color",
            "lighter-color",
            "linear-light",
            "vivid-light",
            "pin-light",
            "hard-mix",
            "subtract",
            "divide",
            "dissolve",
        ];
        assert_eq!(BlendModeKind::ALL.len(), 28);
        assert_eq!(expected.len(), BlendModeKind::ALL.len());
        for (mode, spelling) in BlendModeKind::ALL.iter().zip(expected.iter()) {
            assert_eq!(mode.web_str(), *spelling, "mode = {mode:?}");
            assert_eq!(BlendModeKind::from_web_str(spelling), Some(*mode));
            assert!(mode.is_normal() == (*mode == BlendModeKind::Normal));
            assert!(!mode.label().is_empty(), "mode = {mode:?}");
        }
        // `getBlendModeName` spot checks (composite-engine.ts).
        assert_eq!(BlendModeKind::Normal.label(), "Normal");
        assert_eq!(BlendModeKind::VividLight.label(), "Vivid Light");
        assert_eq!(BlendModeKind::ColorDodge.label(), "Color Dodge");
        assert_eq!(BlendModeKind::LinearBurn.label(), "Linear Burn");
        assert_eq!(BlendModeKind::HardMix.label(), "Hard Mix");
        // Unknown spellings parse to `None` and read as Normal
        // on the model-clamp path (web `isBlendMode` fallback).
        for unknown in ["", "nonsense", "Normal", "NORMAL", "source-over"] {
            assert_eq!(BlendModeKind::from_web_str(unknown), None, "{unknown:?}");
            assert_eq!(
                blend_mode_kind_from_model_str(Some(unknown)),
                BlendModeKind::Normal
            );
        }
        assert_eq!(
            blend_mode_kind_from_model_str(None),
            BlendModeKind::Normal
        );
        assert_eq!(
            blend_mode_kind_from_model_str(Some("multiply")),
            BlendModeKind::Multiply
        );
    }

    #[test]
    fn blend_props_seeding_sanitize_and_differ() {
        // Absent mode + stored opacity 50 (the sample clip)
        // seeds resolved Normal/50 through both entry points.
        let plain = sample_model_clip();
        let seeded = blend_props_from_model_clip(&plain).expect("always seeds Some");
        assert_eq!(
            seeded,
            BlendProps {
                mode: BlendModeKind::Normal,
                blend_opacity_percent: 50.0,
                resolved: true,
            }
        );
        assert_eq!(
            ClipPropsView::from_model_clip(&plain).blend,
            Some(seeded.clone())
        );
        assert_eq!(ClipPropsView::new(ClipKind::Video, "c").blend, None);
        assert_eq!(ClipPropsView::default().blend, None);

        // Stored non-normal mode + opacity; absent opacity -> 100.
        let mut blended = sample_model_clip();
        blended.blend_mode = Some("screen".to_string());
        blended.blend_opacity = Some(40.0);
        let seeded_blended =
            blend_props_from_model_clip(&blended).expect("always seeds Some");
        assert_eq!(seeded_blended.mode, BlendModeKind::Screen);
        assert_eq!(seeded_blended.blend_opacity_percent, 40.0);
        assert_eq!(
            seeded_blended.to_model_blend_mode_option(),
            Some("screen".to_string())
        );
        assert_eq!(seeded_blended.to_model_blend_opacity_option(), Some(40.0));

        let mut absent_opacity = sample_model_clip();
        absent_opacity.blend_mode = Some("multiply".to_string());
        absent_opacity.blend_opacity = None;
        let seeded_absent =
            blend_props_from_model_clip(&absent_opacity).expect("always seeds Some");
        assert_eq!(seeded_absent.blend_opacity_percent, 100.0);
        assert_eq!(seeded_absent.to_model_blend_opacity_option(), None);

        // Unknown stored mode seeds Normal; stored "normal"
        // canonicalizes to `None` on write-back.
        let mut unknown = sample_model_clip();
        unknown.blend_mode = Some("nonsense".to_string());
        let seeded_unknown =
            blend_props_from_model_clip(&unknown).expect("always seeds Some");
        assert_eq!(seeded_unknown.mode, BlendModeKind::Normal);
        assert_eq!(seeded_unknown.to_model_blend_mode_option(), None);

        let mut explicit_normal = sample_model_clip();
        explicit_normal.blend_mode = Some("normal".to_string());
        explicit_normal.blend_opacity = Some(100.0);
        let seeded_normal =
            blend_props_from_model_clip(&explicit_normal).expect("always seeds Some");
        assert_eq!(seeded_normal.to_model_blend_mode_option(), None);
        assert_eq!(seeded_normal.to_model_blend_opacity_option(), None);
        // Representation-only differences never differ.
        assert!(!blend_props_differ_from_model(&seeded_normal, &explicit_normal));
        assert!(!blend_props_differ_from_model(&seeded, &plain));
        let mut stored_hundred = sample_model_clip();
        stored_hundred.blend_opacity = Some(100.0);
        let seeded_hundred =
            blend_props_from_model_clip(&stored_hundred).expect("always seeds Some");
        assert!(!blend_props_differ_from_model(
            &seeded_hundred,
            &stored_hundred
        ));

        // Differ: mode change, opacity change, and a blend-mode
        // edit made while staying Normal (opacity) all differ;
        // unresolved never differs.
        let mut mode_edit = seeded.clone();
        mode_edit.mode = BlendModeKind::Overlay;
        assert!(blend_props_differ_from_model(&mode_edit, &plain));
        let mut opacity_edit = seeded.clone();
        opacity_edit.blend_opacity_percent = 75.0;
        assert!(blend_props_differ_from_model(&opacity_edit, &plain));
        let unresolved = BlendProps {
            mode: BlendModeKind::Multiply,
            ..Default::default()
        };
        assert!(!blend_props_differ_from_model(&unresolved, &plain));

        // Sanitize: opacity clamps `0..=100`, non-finite ->
        // default 100, -0.0 normalises; in-range is idempotent
        // through both the free fn and the view.
        assert_eq!(clamp_blend_opacity_percent(-5.0), 0.0);
        assert_eq!(clamp_blend_opacity_percent(250.0), 100.0);
        assert_eq!(clamp_blend_opacity_percent(f64::NAN as f32), 100.0);
        assert_eq!(clamp_blend_opacity_percent(f32::INFINITY), 100.0);
        assert_eq!(clamp_blend_opacity_percent(40.0), 40.0);
        let neg_zero = clamp_blend_opacity_percent(-0.0);
        assert_eq!(neg_zero, 0.0);
        assert!(neg_zero.is_sign_positive());

        let mut dirty = BlendProps {
            mode: BlendModeKind::Screen,
            blend_opacity_percent: 250.0,
            resolved: true,
        };
        sanitize_blend_props(&mut dirty);
        assert_eq!(dirty.blend_opacity_percent, 100.0);
        assert_eq!(dirty.to_model_blend_opacity_option(), None);

        let mut view = ClipPropsView::new(ClipKind::Video, "c");
        view.blend = Some(BlendProps {
            mode: BlendModeKind::Divide,
            blend_opacity_percent: f32::NAN,
            resolved: true,
        });
        view.sanitize();
        let props = view.blend.expect("snapshot stays Some");
        assert_eq!(props.blend_opacity_percent, DEFAULT_BLEND_OPACITY_PERCENT);
        assert_eq!(props.mode, BlendModeKind::Divide);

        let mut clean = seeded_blended.clone();
        sanitize_blend_props(&mut clean);
        assert_eq!(clean, seeded_blended);
    }

    #[test]
    fn blend_snapshot_is_not_written_to_clip_or_changed_fields() {
        // Seam (T2624): `apply_to_model_clip` leaves
        // `blend_mode`/`blend_opacity` untouched (the app host
        // writes them after the adapter — STOP-reported hunk)
        // and neither changed-fields list reports the snapshot.
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.blend = Some(BlendProps {
            mode: BlendModeKind::Multiply,
            blend_opacity_percent: 25.0,
            resolved: true,
        });
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        let baseline = ClipPropsView::from_model_clip(&clip);
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);
        // The differ does see the edit (that is the app seam).
        let props = view.blend.clone().expect("snapshot present");
        assert!(blend_props_differ_from_model(&props, &clip));

        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.blend_mode, None);
        assert_eq!(clip.blend_opacity, Some(50.0));

        let mut baseline_clip = sample_model_clip();
        ClipPropsView::from_model_clip(&sample_model_clip())
            .apply_to_model_clip(&mut baseline_clip);
        assert_eq!(clip, baseline_clip);
    }

    #[test]
    fn anchor_props_seeding_sanitize_and_differ() {
        // The sample clip's centred anchor seeds resolved
        // (0.5, 0.5) through both entry points; `new()` stays
        // `None`.
        let plain = sample_model_clip();
        let seeded = anchor_props_from_model_clip(&plain).expect("always seeds Some");
        assert_eq!(
            seeded,
            AnchorProps {
                x: 0.5,
                y: 0.5,
                resolved: true,
            }
        );
        assert_eq!(
            ClipPropsView::from_model_clip(&plain).anchor,
            Some(seeded.clone())
        );
        assert_eq!(ClipPropsView::new(ClipKind::Video, "c").anchor, None);
        assert_eq!(ClipPropsView::default().anchor, None);
        assert_eq!(seeded.to_model_anchor_pair(), (0.5, 0.5));
        assert!(!anchor_props_differ_from_model(&seeded, &plain));

        // Off-centre stored anchor seeds verbatim (fractions).
        let mut off_centre = sample_model_clip();
        off_centre.transform.anchor.x = 0.25;
        off_centre.transform.anchor.y = 0.75;
        let seeded_off =
            anchor_props_from_model_clip(&off_centre).expect("always seeds Some");
        assert_eq!(seeded_off.x, 0.25);
        assert_eq!(seeded_off.y, 0.75);
        assert!(!anchor_props_differ_from_model(&seeded_off, &off_centre));

        // Differ: a moved anchor differs, per axis; unresolved
        // never differs.
        let mut moved = seeded.clone();
        moved.x = 0.0;
        assert!(anchor_props_differ_from_model(&moved, &plain));
        let mut moved_y = seeded.clone();
        moved_y.y = 1.0;
        assert!(anchor_props_differ_from_model(&moved_y, &plain));
        let unresolved = AnchorProps {
            x: 0.0,
            ..Default::default()
        };
        assert!(!anchor_props_differ_from_model(&unresolved, &plain));

        // Sanitize: fractions clamp `0..=1`, non-finite ->
        // centred 0.5, -0.0 normalises; out-of-range *stored*
        // components seed clamped the same way.
        assert_eq!(clamp_anchor_fraction(-0.25), 0.0);
        assert_eq!(clamp_anchor_fraction(2.0), 1.0);
        assert_eq!(clamp_anchor_fraction(f32::NAN), 0.5);
        assert_eq!(clamp_anchor_fraction(f32::INFINITY), 0.5);
        assert_eq!(clamp_anchor_fraction(0.25), 0.25);
        let neg_zero = clamp_anchor_fraction(-0.0);
        assert_eq!(neg_zero, 0.0);
        assert!(neg_zero.is_sign_positive());

        let mut wild = sample_model_clip();
        wild.transform.anchor.x = 2.0;
        wild.transform.anchor.y = f64::NAN;
        let seeded_wild =
            anchor_props_from_model_clip(&wild).expect("always seeds Some");
        assert_eq!(seeded_wild.x, 1.0);
        assert_eq!(seeded_wild.y, 0.5);
        // A stored value that sanitizes to the seeded fraction
        // does not differ (no churn write).
        assert!(!anchor_props_differ_from_model(&seeded_wild, &wild));

        let mut view = ClipPropsView::new(ClipKind::Video, "c");
        view.anchor = Some(AnchorProps {
            x: f32::INFINITY,
            y: -3.0,
            resolved: true,
        });
        view.sanitize();
        let props = view.anchor.expect("snapshot stays Some");
        assert_eq!(props.x, 0.5);
        assert_eq!(props.y, 0.0);

        let mut clean = seeded_off.clone();
        sanitize_anchor_props(&mut clean);
        assert_eq!(clean, seeded_off);
    }

    #[test]
    fn anchor_snapshot_is_not_written_to_clip_or_changed_fields() {
        // Seam (T2624): `apply_to_model_clip` leaves
        // `transform.anchor` (components and `extra` alike)
        // untouched (the app host assigns components after the
        // adapter — STOP-reported hunk) and neither
        // changed-fields list reports the snapshot.
        let mut clip = sample_model_clip();
        clip.transform.anchor.extra.insert(
            "futureAnchorField".to_string(),
            serde_json::json!(true),
        );
        let anchor_before = clip.transform.anchor.clone();
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.anchor = Some(AnchorProps {
            x: 0.0,
            y: 1.0,
            resolved: true,
        });
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        let baseline = ClipPropsView::from_model_clip(&clip);
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);
        let props = view.anchor.clone().expect("snapshot present");
        assert!(anchor_props_differ_from_model(&props, &clip));

        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.transform.anchor, anchor_before);
    }

    #[test]
    fn blending_section_and_inspector_render_headless() {
        // Standalone section over a resolved, in-range snapshot:
        // rendering alone mutates nothing (no click is simulated,
        // so the combo box selection stands).
        let expected = BlendProps {
            mode: BlendModeKind::Screen,
            blend_opacity_percent: 40.0,
            resolved: true,
        };
        let mut props = expected.clone();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_blending_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, expected);

        // Normal mode (opacity slider hidden) renders clean.
        let mut normal = BlendProps {
            mode: BlendModeKind::Normal,
            blend_opacity_percent: 100.0,
            resolved: true,
        };
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_blending_section(ui, &mut normal);
            });
        });
        assert_eq!(normal.mode, BlendModeKind::Normal);
        assert_eq!(normal.blend_opacity_percent, 100.0);

        // Unresolved placeholder also renders headlessly (the
        // honest unavailable section) and stays unresolved.
        let mut props = BlendProps::default();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_blending_section(ui, &mut props);
            });
        });
        assert_eq!(props, BlendProps::default());

        // Full inspector, resolved snapshot seeded by hand on a
        // `new` view: selection + snapshots (blend and the
        // Transform-section anchor rows) survive the render.
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.blend = Some(expected.clone());
        view.anchor = Some(AnchorProps {
            x: 0.25,
            y: 0.75,
            resolved: true,
        });
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_inspector(ui, &mut selected);
                });
            });
        }
        let view = selected.expect("selection survives render");
        assert_eq!(view.blend, Some(expected));
        assert_eq!(
            view.anchor,
            Some(AnchorProps {
                x: 0.25,
                y: 0.75,
                resolved: true,
            })
        );

        // Full inspector from_model_clip* (resolved seeds
        // incl. the stored blend/anchor): survives render
        // untouched.
        let mut clip = sample_model_clip();
        clip.blend_mode = Some("multiply".to_string());
        clip.blend_opacity = Some(60.0);
        clip.transform.anchor.x = 0.0;
        clip.transform.anchor.y = 1.0;
        let seeded_blend = blend_props_from_model_clip(&clip);
        let seeded_anchor = anchor_props_from_model_clip(&clip);
        let mut selected = Some(ClipPropsView::from_model_clip(&clip));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.blend, seeded_blend);
        assert_eq!(view.anchor, seeded_anchor);

        // None case: an unseeded `new` view renders the
        // inspector without a Blending section / anchor rows
        // and keeps both fields `None`.
        let mut selected = Some(ClipPropsView::new(ClipKind::Video, "clip"));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.blend, None);
        assert_eq!(view.anchor, None);
    }

    // --- loudness snapshot (T2582, migration 3.5.11) ---

    /// Measured loudnorm summary used by the loudness tests
    /// (`input_thresh` / `target_offset` are two-pass internals the
    /// snapshot drops).
    fn sample_loudnorm_stats() -> editor_core::audio_probe::LoudnormStats {
        editor_core::audio_probe::LoudnormStats {
            input_i: -20.5,
            input_tp: -3.25,
            input_lra: 7.5,
            input_thresh: -30.75,
            target_offset: 0.25,
        }
    }

    #[test]
    fn loudness_props_from_model_seeding_and_sanitize() {
        // Model seed: `model::Clip` carries no loudness field, so the
        // snapshot is unmeasured at the default `-14` LUFS target,
        // in the free helper and in `from_model_clip*`; `new()` (no
        // clip) and `Default` stay `None`.
        let plain = sample_model_clip();
        let seeded = loudness_props_from_model_clip(&plain).expect("always seeds Some");
        assert_eq!(seeded, LoudnessProps::default());
        assert_eq!(seeded.integrated_lufs, None);
        assert_eq!(seeded.true_peak_dbtp, None);
        assert_eq!(seeded.loudness_range_lu, None);
        assert_eq!(seeded.target_lufs, DEFAULT_TARGET_LUFS);
        assert_eq!(seeded.target_lufs, -14.0);
        assert!(!seeded.custom_target);
        assert!(!seeded.measure_requested);
        assert_eq!(seeded.delta_vs_target(), None);
        assert_eq!(
            ClipPropsView::from_model_clip(&plain).loudness,
            Some(seeded.clone())
        );
        assert_eq!(ClipPropsView::new(ClipKind::Video, "c").loudness, None);
        assert_eq!(ClipPropsView::default().loudness, None);

        // Target presets: web order/values, exact-match labels.
        let preset_values: Vec<f64> = LOUDNESS_TARGET_PRESETS
            .iter()
            .map(|preset| preset.target_lufs)
            .collect();
        assert_eq!(preset_values, [-14.0, -16.0, -23.0]);
        assert_eq!(LOUDNESS_TARGET_PRESETS[0].id, "streaming");
        assert_eq!(loudness_target_label(&seeded), "-14 LUFS · streaming");
        let mut custom = LoudnessProps {
            target_lufs: -18.5,
            custom_target: true,
            ..LoudnessProps::default()
        };
        assert_eq!(loudness_target_label(&custom), "Custom…");
        custom.custom_target = false;
        assert_eq!(loudness_target_label(&custom), "-18.5 LUFS (custom)");

        // Measured seed: readouts map input_i/input_tp/input_lra,
        // two-pass internals drop, flags start cleared.
        let measured =
            LoudnessProps::from_loudnorm_stats(&sample_loudnorm_stats(), -16.0);
        assert_eq!(measured.integrated_lufs, Some(-20.5));
        assert_eq!(measured.true_peak_dbtp, Some(-3.25));
        assert_eq!(measured.loudness_range_lu, Some(7.5));
        assert_eq!(measured.target_lufs, -16.0);
        assert!(!measured.custom_target);
        assert!(!measured.measure_requested);
        // Delta vs target: -20.5 - (-16) = -4.5 LU.
        assert_eq!(measured.delta_vs_target(), Some(-4.5));
        assert_eq!(loudness_target_label(&measured), "-16 LUFS · podcast");

        // Sanitize: target clamps to -40..=-5, non-finite -> default;
        // non-finite readouts drop to None (finite ones kept);
        // -0.0 readouts normalise; flags preserved.
        assert_eq!(clamp_target_lufs(0.0), MAX_TARGET_LUFS);
        assert_eq!(clamp_target_lufs(-100.0), MIN_TARGET_LUFS);
        assert_eq!(clamp_target_lufs(f64::NAN), DEFAULT_TARGET_LUFS);
        assert_eq!(clamp_target_lufs(f64::INFINITY), DEFAULT_TARGET_LUFS);
        assert_eq!(clamp_target_lufs(-23.0), -23.0);

        let mut view = ClipPropsView::new(ClipKind::Video, "c");
        view.loudness = Some(LoudnessProps {
            integrated_lufs: Some(f64::NAN),
            true_peak_dbtp: Some(f64::INFINITY),
            loudness_range_lu: Some(-0.0),
            target_lufs: 42.0,
            custom_target: true,
            measure_requested: true,
            normalize_requested: false,
        });
        view.sanitize();
        let props = view.loudness.expect("snapshot stays Some");
        assert_eq!(props.integrated_lufs, None);
        assert_eq!(props.true_peak_dbtp, None);
        assert_eq!(props.loudness_range_lu, Some(0.0));
        assert!(props
            .loudness_range_lu
            .expect("finite readout")
            .is_sign_positive());
        assert_eq!(props.target_lufs, MAX_TARGET_LUFS);
        assert!(props.custom_target);
        assert!(props.measure_requested);

        // In-range measured snapshot is idempotent under sanitize.
        let mut props = measured.clone();
        sanitize_loudness_props(&mut props);
        assert_eq!(props, measured);
    }

    #[test]
    fn loudness_snapshot_is_not_written_to_clip_or_changed_fields() {
        // Seam (T2582): no model storage exists, so
        // `apply_to_model_clip` leaves the clip untouched and
        // neither changed-fields list reports the snapshot — a
        // target/readout-only edit never dirties the view.
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.loudness = Some(LoudnessProps {
            integrated_lufs: Some(-20.5),
            true_peak_dbtp: Some(-3.25),
            loudness_range_lu: Some(7.5),
            target_lufs: -23.0,
            custom_target: false,
            measure_requested: true,
            normalize_requested: false,
        });
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        let baseline = ClipPropsView::from_model_clip(&clip);
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);

        view.apply_to_model_clip(&mut clip);

        let mut baseline_clip = sample_model_clip();
        ClipPropsView::from_model_clip(&sample_model_clip())
            .apply_to_model_clip(&mut baseline_clip);
        assert_eq!(clip, baseline_clip);
    }

    #[test]
    fn loudness_section_and_inspector_render_headless() {
        // Standalone section over a measured, sanitized snapshot:
        // rendering alone mutates nothing (no click is simulated,
        // so the measure flag stays cleared).
        let expected = LoudnessProps::from_loudnorm_stats(&sample_loudnorm_stats(), -14.0);
        let mut props = expected.clone();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_loudness_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, expected);
        assert!(!props.measure_requested);

        // Unmeasured snapshot also renders headlessly (the honest
        // "Not measured" empty state) and stays unmeasured.
        let mut props = LoudnessProps::default();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_loudness_section(ui, &mut props);
            });
        });
        assert_eq!(props, LoudnessProps::default());

        // Full inspector from_model_clip* (unmeasured seed):
        // selection + snapshot survive the render untouched.
        let clip = sample_model_clip();
        let seeded = loudness_props_from_model_clip(&clip);
        let mut selected = Some(ClipPropsView::from_model_clip(&clip));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.loudness, seeded);

        // Full inspector, measured snapshot seeded by hand on an
        // audio `new` view (the app-host seeding shape): survives.
        let mut view = ClipPropsView::new(ClipKind::Audio, "clip");
        view.loudness = Some(expected.clone());
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_inspector(ui, &mut selected);
                });
            });
        }
        let view = selected.expect("selection survives render");
        assert_eq!(view.loudness, Some(expected));

        // None case: an unseeded `new` view renders the inspector
        // without a Loudness section and keeps `loudness == None`.
        let mut selected = Some(ClipPropsView::new(ClipKind::Audio, "clip"));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.loudness, None);
    }

    // --- essential sound tag (T2825, migration 3.5.11 C-tag) ---

    #[test]
    fn audio_type_kind_seed_table_and_web_spellings() {
        // Web `AudioType` values verbatim (`types/timeline.ts:267`):
        // dialogue/music/sfx/ambience, labels per
        // `essential-sound.ts:32-37`. Absent/unknown — including the
        // track-role spelling "effects", the empty string, and a
        // case-variant — seeds leniently untagged.
        let cases: [(Option<&str>, AudioTypeKind, Option<&str>, &str); 9] = [
            (Some("dialogue"), AudioTypeKind::Dialogue, Some("dialogue"), "Dialogue"),
            (Some("music"), AudioTypeKind::Music, Some("music"), "Music"),
            (Some("sfx"), AudioTypeKind::Sfx, Some("sfx"), "SFX"),
            (Some("ambience"), AudioTypeKind::Ambience, Some("ambience"), "Ambience"),
            (None, AudioTypeKind::None, None, "None"),
            (Some("effects"), AudioTypeKind::None, None, "None"),
            (Some("bogus"), AudioTypeKind::None, None, "None"),
            (Some(""), AudioTypeKind::None, None, "None"),
            (Some("Dialogue"), AudioTypeKind::None, None, "None"),
        ];
        assert_eq!(
            *AudioTypeKind::ALL,
            [
                AudioTypeKind::None,
                AudioTypeKind::Dialogue,
                AudioTypeKind::Music,
                AudioTypeKind::Sfx,
                AudioTypeKind::Ambience,
            ]
        );
        for (stored, expected, model, label) in cases {
            let mut clip = sample_model_clip();
            clip.audio_type = stored.map(str::to_string);
            assert_eq!(
                audio_type_kind_from_model_clip(&clip),
                expected,
                "stored = {stored:?}"
            );
            assert_eq!(
                audio_type_kind_from_model_str(stored),
                expected,
                "stored = {stored:?}"
            );
            assert_eq!(expected.label(), label, "stored = {stored:?}");
            assert_eq!(
                expected.to_model_option().as_deref(),
                model,
                "stored = {stored:?}"
            );
            // Seeding through the view adapters agrees (any kind
            // seeds the tag; the section/differ gate on audio).
            assert_eq!(
                ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio).audio_type,
                expected,
                "stored = {stored:?}"
            );
            assert_eq!(
                sanitize_audio_type_kind(expected),
                expected,
                "sanitize is identity for stored = {stored:?}"
            );
        }
        // A freshly seeded view is clean for every stored spelling.
        for (stored, _, _, _) in cases {
            let mut clip = sample_model_clip();
            clip.audio_type = stored.map(str::to_string);
            let view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
            assert_eq!(
                changed_fields(&view, &clip),
                Vec::<&'static str>::new(),
                "stored = {stored:?}"
            );
        }
    }

    #[test]
    fn audio_type_edits_write_back_to_model_clip_and_dirty_until_applied() {
        // T2825 (T2233 pan / T2335 speed pattern): the tag is
        // model-backed inside `apply_to_model_clip` — a tag edit
        // dirties the view via `changed_fields` (`"audio_type"`),
        // apply writes `clip.audio_type`, and the view then reads
        // clean.
        let mut clip = sample_model_clip();
        clip.audio_type = Some("dialogue".to_string());
        let mut view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
        let baseline = view.clone();
        assert_eq!(view.audio_type, AudioTypeKind::Dialogue);
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));

        view.audio_type = AudioTypeKind::Music;
        assert_eq!(changed_fields(&view, &clip), vec!["audio_type"]);
        assert!(has_unsynced_changes(&view, &clip));
        assert_eq!(
            changed_fields_between_views(&view, &baseline),
            vec!["audio_type"]
        );
        assert!(inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 1);
        assert!(audio_type_differs_from_model(view.audio_type, &clip));
        // Nothing reaches the model before the apply.
        assert_eq!(clip.audio_type.as_deref(), Some("dialogue"));

        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.audio_type.as_deref(), Some("music"));
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        // Model -> view again: the tag persists.
        assert_eq!(
            ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio).audio_type,
            AudioTypeKind::Music
        );

        // Clearing the tag writes the absent spelling (not "" or a
        // placeholder string).
        view.audio_type = AudioTypeKind::None;
        assert_eq!(changed_fields(&view, &clip), vec!["audio_type"]);
        view.apply_to_model_clip(&mut clip);
        assert_eq!(clip.audio_type, None);
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());

        // Video clips carry audio too: same round-trip from a
        // Video-kind view.
        let mut video = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Video);
        assert_eq!(video.audio_type, AudioTypeKind::None);
        video.audio_type = AudioTypeKind::Sfx;
        assert_eq!(changed_fields(&video, &clip), vec!["audio_type"]);
        video.apply_to_model_clip(&mut clip);
        assert_eq!(clip.audio_type.as_deref(), Some("sfx"));
        assert_eq!(changed_fields(&video, &clip), Vec::<&'static str>::new());
        assert_eq!(
            ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Video).audio_type,
            AudioTypeKind::Sfx
        );
    }

    #[test]
    fn audio_type_unknown_stored_value_seeds_none_and_is_never_churned() {
        // Canonical compare (T2335 speed / T2624 blend precedent):
        // an unknown stored spelling seeds untagged, so a freshly
        // seeded view is clean and an unrelated apply preserves the
        // stored bytes verbatim; picking a real tag overwrites.
        for stored in ["bogus", "effects", "Dialogue"] {
            let mut clip = sample_model_clip();
            clip.audio_type = Some(stored.to_string());
            let mut view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
            assert_eq!(view.audio_type, AudioTypeKind::None, "stored = {stored}");
            assert!(!audio_type_differs_from_model(view.audio_type, &clip));
            assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());

            view.apply_to_model_clip(&mut clip);
            assert_eq!(
                clip.audio_type.as_deref(),
                Some(stored),
                "unrelated apply must not churn stored = {stored}"
            );

            view.audio_type = AudioTypeKind::Ambience;
            assert_eq!(changed_fields(&view, &clip), vec!["audio_type"]);
            view.apply_to_model_clip(&mut clip);
            assert_eq!(clip.audio_type.as_deref(), Some("ambience"));
        }
        // Unseeded views default untagged.
        assert_eq!(
            ClipPropsView::new(ClipKind::Audio, "clip").audio_type,
            AudioTypeKind::None
        );
        assert_eq!(
            AudioTypeKind::default(),
            AudioTypeKind::None
        );
    }

    #[test]
    fn audio_type_is_gated_to_audio_kinds_in_differs_and_apply() {
        // Image/text views seed the tag like any kind, but neither
        // differ list reports it and apply never stamps it: only
        // audio-carrying kinds (Audio/Video, `has_audio`) do.
        for kind in [ClipKind::Image, ClipKind::Text] {
            let mut clip = sample_model_clip();
            clip.audio_type = Some("music".to_string());
            let mut view = ClipPropsView::from_model_clip_with_kind(&clip, kind);
            let baseline = view.clone();
            assert_eq!(view.audio_type, AudioTypeKind::Music);

            view.audio_type = AudioTypeKind::Dialogue;
            assert_eq!(
                changed_fields(&view, &clip),
                Vec::<&'static str>::new(),
                "kind = {kind:?} must not report audio_type"
            );
            assert!(!has_unsynced_changes(&view, &clip));
            assert_eq!(count_changed_fields(&view, &baseline), 0);
            assert!(!inspector_view_is_modified(&view, &baseline));

            view.apply_to_model_clip(&mut clip);
            assert_eq!(
                clip.audio_type.as_deref(),
                Some("music"),
                "kind = {kind:?} must not stamp a tag"
            );
        }
    }

    #[test]
    fn essential_sound_section_and_inspector_render_headless_audio_only() {
        // Standalone section over a tagged kind: rendering alone
        // (no click simulated) mutates nothing.
        let mut kind = AudioTypeKind::Dialogue;
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_essential_sound_section(ui, &mut kind);
                });
            });
        }
        assert_eq!(kind, AudioTypeKind::Dialogue);

        // Full inspector, audio kind: the section mounts (beside
        // Loudness) and the seeded tag survives the render.
        let mut clip = sample_model_clip();
        clip.audio_type = Some("sfx".to_string());
        let mut selected =
            Some(ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio));
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_inspector(ui, &mut selected);
                });
            });
        }
        let view = selected.expect("selection survives render");
        assert_eq!(view.audio_type, AudioTypeKind::Sfx);

        // Non-audio gate: an image view renders the inspector
        // (no Essential Sound section) and its hand-set tag is
        // untouched by the render.
        let mut view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Image);
        view.audio_type = AudioTypeKind::Dialogue;
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.audio_type, AudioTypeKind::Dialogue);
    }

    // --- planar tracking snapshot (T2674, migration 3.5.7) ---

    #[test]
    fn planar_anchor_quad_validity_table() {
        // (name, corners TL TR BR BL, valid): convex quads in
        // either winding pass; a bowtie, a concave quad, and
        // every degenerate shape fail.
        let cases: [(&str, [PlanarAnchorCorner; 4], bool); 9] = [
            (
                "default inset",
                [(0.1, 0.1), (0.9, 0.1), (0.9, 0.9), (0.1, 0.9)],
                true,
            ),
            (
                "skewed convex",
                [(0.2, 0.2), (0.8, 0.3), (0.7, 0.8), (0.3, 0.7)],
                true,
            ),
            (
                "counter-clockwise convex",
                [(0.1, 0.1), (0.1, 0.9), (0.9, 0.9), (0.9, 0.1)],
                true,
            ),
            (
                "bowtie self-intersecting",
                [(0.1, 0.1), (0.9, 0.9), (0.9, 0.1), (0.1, 0.9)],
                false,
            ),
            (
                "concave",
                [(0.1, 0.1), (0.9, 0.1), (0.5, 0.4), (0.1, 0.9)],
                false,
            ),
            (
                "collinear degenerate",
                [(0.1, 0.1), (0.3, 0.1), (0.5, 0.1), (0.7, 0.1)],
                false,
            ),
            (
                "duplicate corner",
                [(0.1, 0.1), (0.9, 0.1), (0.9, 0.1), (0.1, 0.9)],
                false,
            ),
            (
                "single point",
                [(0.5, 0.5), (0.5, 0.5), (0.5, 0.5), (0.5, 0.5)],
                false,
            ),
            (
                "non-finite component",
                [(0.1, 0.1), (f32::NAN, 0.1), (0.9, 0.9), (0.1, 0.9)],
                false,
            ),
        ];
        for (name, corners, expected) in cases {
            assert_eq!(
                planar_anchor_quad_is_valid(&corners),
                expected,
                "{name}: {corners:?}"
            );
        }
        // The method form sanitizes a copy first: the default
        // draft is valid, the bowtie draft is not.
        assert!(PlanarProps::default().anchor_is_valid());
        let bowtie = PlanarProps {
            anchor_corners: cases[3].1,
            ..PlanarProps::default()
        };
        assert!(!bowtie.anchor_is_valid());
    }

    #[test]
    fn planar_props_seeding_sanitize_and_exclusion() {
        // Model seed: `model::Clip` carries no planar anchor, so
        // the snapshot is the inset-10% default in the free
        // helper and in `from_model_clip*`; `new()` (no clip)
        // and `Default` stay `None`.
        let plain = sample_model_clip();
        let seeded = planar_props_from_model_clip(&plain).expect("always seeds Some");
        assert_eq!(seeded, PlanarProps::default());
        assert_eq!(seeded.anchor_corners, DEFAULT_PLANAR_ANCHOR_CORNERS);
        assert_eq!(
            seeded.anchor_corners,
            [(0.1, 0.1), (0.9, 0.1), (0.9, 0.9), (0.1, 0.9)]
        );
        assert!(!seeded.track_requested);
        assert_eq!(seeded.mode, PlanarMode::MaskOnly);
        assert_eq!(seeded.mode.label(), "Mask");
        assert_eq!(
            ClipPropsView::from_model_clip(&plain).planar,
            Some(seeded.clone())
        );
        assert_eq!(
            ClipPropsView::from_model_clip_with_kind(&plain, ClipKind::Video).planar,
            Some(seeded.clone())
        );
        assert_eq!(ClipPropsView::new(ClipKind::Video, "c").planar, None);
        assert_eq!(ClipPropsView::default().planar, None);
        // Flat override list the app host stashes (TL TR BR BL).
        assert_eq!(
            seeded.anchor_fractions(),
            [0.1, 0.1, 0.9, 0.1, 0.9, 0.9, 0.1, 0.9]
        );

        // Sanitize: fractions clamp to `0..=1`, non-finite
        // components fall back to the default corner component,
        // `-0.0` normalises; the request flag is preserved.
        let mut props = PlanarProps {
            anchor_corners: [
                (-1.0, 2.0),
                (f32::NAN, 0.25),
                (0.75, f32::INFINITY),
                (-0.0, 0.5),
            ],
            track_requested: true,
            mode: PlanarMode::MaskOnly,
        };
        sanitize_planar_props(&mut props);
        assert_eq!(props.anchor_corners[0], (0.0, 1.0));
        assert_eq!(props.anchor_corners[1], (0.9, 0.25));
        assert_eq!(props.anchor_corners[2], (0.75, 0.9));
        assert_eq!(props.anchor_corners[3], (0.0, 0.5));
        assert!(props.anchor_corners[3].0.is_sign_positive());
        assert!(props.track_requested);
        assert_eq!(
            props.anchor_fractions(),
            [0.0, 1.0, 0.9, 0.25, 0.75, 0.9, 0.0, 0.5]
        );

        // Reset restores the inset draft.
        props.reset_anchor_corners();
        assert_eq!(props.anchor_corners, DEFAULT_PLANAR_ANCHOR_CORNERS);

        // Seam (T2674): like motion tracking, the snapshot has
        // no model storage, so `apply_to_model_clip` leaves the
        // clip untouched and neither changed-fields list
        // reports it — a corner/flag-only edit never dirties
        // the view.
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.planar = Some(PlanarProps {
            anchor_corners: [(0.2, 0.2), (0.8, 0.2), (0.8, 0.8), (0.2, 0.8)],
            track_requested: true,
            mode: PlanarMode::MaskOnly,
        });
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        let baseline = ClipPropsView::from_model_clip(&clip);
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);

        view.apply_to_model_clip(&mut clip);

        let mut baseline_clip = sample_model_clip();
        ClipPropsView::from_model_clip(&sample_model_clip())
            .apply_to_model_clip(&mut baseline_clip);
        assert_eq!(clip, baseline_clip);
    }

    #[test]
    fn motion_tracking_props_sanitize_seed_and_exclusion() {
        // T2699: seed is the web-default snapshot (no model
        // storage to read) in the free helper and in
        // `from_model_clip*`; `new()` (no clip) and `Default`
        // views stay `None`.
        let plain = sample_model_clip();
        let seeded =
            motion_tracking_props_from_model_clip(&plain).expect("always seeds Some");
        assert_eq!(seeded, MotionTrackingProps::default());
        assert!(!seeded.track_requested);
        assert!(!seeded.apply_requested);
        assert_eq!((seeded.offset_x, seeded.offset_y), (0.0, 0.0));
        assert!(seeded.apply_scale);
        assert!(seeded.apply_rotation);
        assert_eq!(seeded.smoothing, 0.0);
        assert_eq!(
            seeded.mode,
            crate::tracking::MotionTrackingApplyMode::Follow
        );
        assert_eq!(
            seeded.apply_options(),
            crate::tracking::MotionTrackingApplyOptions {
                offset: crate::tracking::TrackingPosition { x: 0.0, y: 0.0 },
                apply_scale: true,
                apply_rotation: true,
                smoothing: 0.0,
                mode: crate::tracking::MotionTrackingApplyMode::Follow,
            }
        );
        assert_eq!(
            ClipPropsView::from_model_clip(&plain).motion_tracking,
            Some(seeded.clone())
        );
        assert_eq!(
            ClipPropsView::from_model_clip_with_kind(&plain, ClipKind::Video)
                .motion_tracking,
            Some(seeded.clone())
        );
        assert_eq!(ClipPropsView::new(ClipKind::Video, "c").motion_tracking, None);
        assert_eq!(ClipPropsView::default().motion_tracking, None);

        // Sanitize: non-finite offsets fall back to `0`, `-0.0`
        // normalises, smoothing clamps to `0..=10` (non-finite ->
        // `0`); both request flags, the channel gates, and the
        // mode are preserved.
        let mut props = MotionTrackingProps {
            track_requested: true,
            apply_requested: true,
            offset_x: f64::NAN,
            offset_y: -0.0,
            apply_scale: false,
            apply_rotation: false,
            smoothing: 99.0,
            mode: crate::tracking::MotionTrackingApplyMode::Pin,
        };
        sanitize_motion_tracking_props(&mut props);
        assert_eq!(props.offset_x, 0.0);
        assert!(props.offset_x.is_sign_positive());
        assert_eq!(props.offset_y, 0.0);
        assert!(props.offset_y.is_sign_positive());
        assert_eq!(props.smoothing, 10.0);
        assert!(props.track_requested);
        assert!(props.apply_requested);
        assert!(!props.apply_scale);
        assert!(!props.apply_rotation);
        assert_eq!(
            props.mode,
            crate::tracking::MotionTrackingApplyMode::Pin
        );
        assert_eq!(
            props.apply_options(),
            crate::tracking::MotionTrackingApplyOptions {
                offset: crate::tracking::TrackingPosition { x: 0.0, y: 0.0 },
                apply_scale: false,
                apply_rotation: false,
                smoothing: 10.0,
                mode: crate::tracking::MotionTrackingApplyMode::Pin,
            }
        );
        props.smoothing = f64::INFINITY;
        props.offset_x = 12.5;
        sanitize_motion_tracking_props(&mut props);
        assert_eq!(props.smoothing, 0.0, "non-finite smoothing -> default");
        assert_eq!(props.offset_x, 12.5, "finite offset kept verbatim");
        props.smoothing = -3.0;
        sanitize_motion_tracking_props(&mut props);
        assert_eq!(props.smoothing, 0.0, "negative smoothing clamps to 0");

        // View-level sanitize reaches the snapshot and preserves
        // the pending Apply flag for the app-host consume.
        let mut view = ClipPropsView::from_model_clip(&plain);
        view.motion_tracking = Some(MotionTrackingProps {
            apply_requested: true,
            smoothing: 42.0,
            ..MotionTrackingProps::default()
        });
        view.sanitize();
        let sanitized = view.motion_tracking.as_ref().expect("snapshot");
        assert!(sanitized.apply_requested, "apply flag survives sanitize");
        assert_eq!(sanitized.smoothing, 10.0);

        // Seam (T2699): like the Track flag, the apply flag +
        // options have no model storage written by
        // `apply_to_model_clip`, and neither changed-fields list
        // reports them — an options/flag-only edit never dirties
        // the view.
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.motion_tracking = Some(MotionTrackingProps {
            track_requested: true,
            apply_requested: true,
            offset_x: 5.0,
            offset_y: -7.0,
            apply_scale: false,
            apply_rotation: true,
            smoothing: 3.0,
            mode: crate::tracking::MotionTrackingApplyMode::Pin,
        });
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        let baseline = ClipPropsView::from_model_clip(&clip);
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);

        view.apply_to_model_clip(&mut clip);

        let mut baseline_clip = sample_model_clip();
        ClipPropsView::from_model_clip(&sample_model_clip())
            .apply_to_model_clip(&mut baseline_clip);
        assert_eq!(clip, baseline_clip);

        // Headless section render: no click is simulated, so
        // neither flag latches and the default snapshot survives
        // untouched (sanitize is idempotent on it).
        let expected = MotionTrackingProps::default();
        let mut props = expected.clone();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_motion_tracking_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, expected);
    }

    #[test]
    fn reframe_props_sanitize_seed_and_exclusion() {
        // T2749: seed is the web-default snapshot (no model
        // storage to read) in the free helper and in
        // `from_model_clip*`; `new()` (no clip) and `Default`
        // views stay `None`.
        let plain = sample_model_clip();
        let seeded = reframe_props_from_model_clip(&plain).expect("always seeds Some");
        assert_eq!(seeded, ReframeProps::default());
        assert!(!seeded.reframe_requested);
        assert_eq!(seeded.aspect, ReframeAspectPreset::Portrait9x16);
        assert_eq!(seeded.aspect.label(), "9:16");
        assert!((seeded.target_aspect() - 9.0 / 16.0).abs() < 1e-12);
        assert_eq!(seeded.canvas_dims(), (1080.0, 1920.0));
        assert_eq!(seeded.padding, crate::reframe::DEFAULT_PADDING);
        assert_eq!(
            seeded.motion,
            crate::reframe::ReframeMotionPreset::Default
        );
        assert_eq!(
            seeded.smoothing,
            crate::reframe::ReframeSmoothing::Exponential
        );
        // Preset table (web ASPECT_RATIO_PRESETS subset).
        let table = [
            (ReframeAspectPreset::Portrait9x16, 9.0 / 16.0, (1080.0, 1920.0), "9:16"),
            (ReframeAspectPreset::Square1x1, 1.0, (1080.0, 1080.0), "1:1"),
            (ReframeAspectPreset::Landscape16x9, 16.0 / 9.0, (1920.0, 1080.0), "16:9"),
            (ReframeAspectPreset::Portrait4x5, 4.0 / 5.0, (1080.0, 1350.0), "4:5"),
        ];
        for (preset, ratio, dims, label) in table {
            let mut props = ReframeProps {
                aspect: preset,
                ..ReframeProps::default()
            };
            assert_eq!(props.aspect.label(), label);
            assert!((props.target_aspect() - ratio).abs() < 1e-12);
            assert_eq!(props.canvas_dims(), dims);
            assert_eq!(ReframeAspectPreset::from_ratio(ratio), preset);
            props.sanitize();
            let settings = props.settings(16.0 / 9.0);
            assert!((settings.target_aspect - ratio).abs() < 1e-12);
            assert!((settings.source_aspect - 16.0 / 9.0).abs() < 1e-12);
        }
        assert_eq!(
            ReframeAspectPreset::from_ratio(f64::NAN),
            ReframeAspectPreset::default()
        );
        assert_eq!(
            ClipPropsView::from_model_clip(&plain).reframe,
            Some(seeded.clone())
        );
        assert_eq!(
            ClipPropsView::from_model_clip_with_kind(&plain, ClipKind::Video).reframe,
            Some(seeded.clone())
        );
        assert_eq!(ClipPropsView::new(ClipKind::Video, "c").reframe, None);
        assert_eq!(ClipPropsView::default().reframe, None);

        // Sanitize: padding clamped to `0..=1` (non-finite ->
        // default, `-0.0` normalised), zero causal window reseeds,
        // oversized windows clamp; the request flag, aspect, and
        // motion are preserved.
        let mut props = ReframeProps {
            reframe_requested: true,
            aspect: ReframeAspectPreset::Square1x1,
            padding: f64::NAN,
            motion: crate::reframe::ReframeMotionPreset::Faster,
            smoothing: crate::reframe::ReframeSmoothing::CausalBox { window: 0 },
        };
        sanitize_reframe_props(&mut props);
        assert_eq!(props.padding, crate::reframe::DEFAULT_PADDING);
        assert_eq!(
            props.smoothing,
            crate::reframe::ReframeSmoothing::CausalBox {
                window: crate::reframe::legacy_box_window(
                    crate::reframe::DEFAULT_LEGACY_SMOOTHING
                )
            }
        );
        assert!(props.reframe_requested, "flag survives sanitize");
        assert_eq!(props.aspect, ReframeAspectPreset::Square1x1);
        assert_eq!(props.motion, crate::reframe::ReframeMotionPreset::Faster);
        props.padding = 5.0;
        props.smoothing = crate::reframe::ReframeSmoothing::CausalBox { window: 500 };
        sanitize_reframe_props(&mut props);
        assert_eq!(props.padding, 1.0);
        assert_eq!(
            props.smoothing,
            crate::reframe::ReframeSmoothing::CausalBox { window: 64 }
        );
        props.padding = -0.0;
        sanitize_reframe_props(&mut props);
        assert_eq!(props.padding, 0.0);
        assert!(props.padding.is_sign_positive());
        props.padding = f64::INFINITY;
        sanitize_reframe_props(&mut props);
        assert_eq!(props.padding, crate::reframe::DEFAULT_PADDING);

        // `settings()` conversion: sanitized copy over the
        // reframe defaults with the caller's source aspect.
        let props = ReframeProps {
            aspect: ReframeAspectPreset::Landscape16x9,
            padding: 0.25,
            motion: crate::reframe::ReframeMotionPreset::Slower,
            smoothing: crate::reframe::ReframeSmoothing::Exponential,
            ..ReframeProps::default()
        };
        let settings = props.settings(4.0 / 3.0);
        assert!((settings.target_aspect - 16.0 / 9.0).abs() < 1e-12);
        assert!((settings.source_aspect - 4.0 / 3.0).abs() < 1e-12);
        assert_eq!(settings.padding, 0.25);
        assert_eq!(settings.motion, crate::reframe::ReframeMotionPreset::Slower);
        assert_eq!(
            settings.smoothing,
            crate::reframe::ReframeSmoothing::Exponential
        );
        assert!(settings.validate().is_ok());

        // View-level sanitize reaches the snapshot and preserves
        // the pending flag for the app-host consume.
        let mut view = ClipPropsView::from_model_clip(&plain);
        view.reframe = Some(ReframeProps {
            reframe_requested: true,
            padding: 42.0,
            ..ReframeProps::default()
        });
        view.sanitize();
        let sanitized = view.reframe.as_ref().expect("snapshot");
        assert!(sanitized.reframe_requested, "flag survives view sanitize");
        assert_eq!(sanitized.padding, 1.0);

        // Seam (T2749): the flag + settings have no model storage
        // written by `apply_to_model_clip`, the differ excludes
        // them entirely, and neither changed-fields list reports
        // them — a flag/settings-only edit never dirties the view.
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.reframe = Some(ReframeProps {
            reframe_requested: true,
            aspect: ReframeAspectPreset::Landscape16x9,
            padding: 0.5,
            motion: crate::reframe::ReframeMotionPreset::Faster,
            smoothing: crate::reframe::ReframeSmoothing::CausalBox { window: 3 },
        });
        let snapshot = view.reframe.as_ref().expect("snapshot").clone();
        assert!(!reframe_props_differ_from_model(&snapshot, &clip));
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        let baseline = ClipPropsView::from_model_clip(&clip);
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);

        view.apply_to_model_clip(&mut clip);

        let mut baseline_clip = sample_model_clip();
        ClipPropsView::from_model_clip(&sample_model_clip())
            .apply_to_model_clip(&mut baseline_clip);
        assert_eq!(clip, baseline_clip);

        // Headless section render: no click is simulated, so the
        // request flag does not latch and the default snapshot
        // survives untouched (sanitize is idempotent on it) — the
        // motion-tracking headless latch pattern.
        let expected = ReframeProps::default();
        let mut props = expected.clone();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_reframe_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, expected);
        assert!(!props.reframe_requested);
    }

    #[test]
    fn planar_section_and_inspector_render_headless() {
        // Standalone section over the default draft: rendering
        // alone mutates nothing (no click is simulated, so the
        // track flag stays cleared).
        let expected = PlanarProps::default();
        let mut props = expected.clone();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_planar_tracking_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, expected);
        assert!(!props.track_requested);

        // An invalid (bowtie) draft also renders headlessly —
        // the warning shows and the Track button is disabled,
        // so no flag is latched and the corners stay put.
        let bowtie = [(0.1, 0.1), (0.9, 0.9), (0.9, 0.1), (0.1, 0.9)];
        let mut props = PlanarProps {
            anchor_corners: bowtie,
            ..PlanarProps::default()
        };
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_planar_tracking_section(ui, &mut props);
            });
        });
        assert_eq!(props.anchor_corners, bowtie);
        assert!(!props.track_requested);

        // Full inspector from_model_clip* (visual seed): the
        // snapshot survives the render untouched.
        let clip = sample_model_clip();
        let seeded = planar_props_from_model_clip(&clip);
        let mut selected = Some(ClipPropsView::from_model_clip(&clip));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.planar, seeded);

        // None case: an unseeded `new` view renders the
        // inspector without a Planar Tracking section and keeps
        // `planar == None`.
        let mut selected = Some(ClipPropsView::new(ClipKind::Video, "clip"));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.planar, None);
    }

    // --- mask snapshot (T2599, migration 3.5.7) ---

    /// Stored project-level masks in the web wire shape
    /// (`Mask`, `mask-engine.ts:83-125`): two masks for `clip-1`
    /// (a full shape mask + a minimal track matte), one drawn mask
    /// for `clip-1` exercising lenient defaults, one mask for
    /// another clip (filtered out), and one malformed entry for
    /// `clip-1` (unknown `type` — dropped, never guessed at).
    fn sample_stored_masks() -> serde_json::Value {
        serde_json::json!([
            {
                "id": "mask-1",
                "clipId": "clip-1",
                "type": "shape",
                "path": {
                    "closed": true,
                    "points": [
                        { "x": 0.25, "y": 0.25 },
                        {
                            "x": 0.75,
                            "y": 0.25,
                            "handleIn": { "x": 0.5, "y": 0.125 },
                            "handleOut": { "x": 0.625, "y": 0.375 }
                        }
                    ]
                },
                "feathering": 12,
                "inverted": true,
                "expansion": -5,
                "opacity": 0.75,
                "combine": "subtract",
                "appliesTo": "effects",
                "keyframes": [
                    { "id": "k2", "time": 2.5, "path": { "points": [], "closed": true } },
                    { "id": "k1", "time": 0.5, "path": { "points": [], "closed": true } }
                ]
            },
            {
                "id": "mask-2",
                "clipId": "clip-1",
                "type": "track-matte",
                "sourceClipId": " clip-9 ",
                "matteSource": "alpha",
                "path": { "points": [], "closed": true },
                "feathering": 0,
                "inverted": false,
                "expansion": 0,
                "opacity": 1,
                "keyframes": []
            },
            {
                "id": "mask-3",
                "clipId": "clip-1",
                "type": "drawn",
                "space": "source",
                "path": {
                    "points": [
                        { "x": 1.5, "y": -0.25, "handleIn": { "x": "bad" } }
                    ]
                },
                "keyframes": [
                    { "time": "soon" },
                    { "time": -1 },
                    { "time": 1.25 }
                ]
            },
            {
                "id": "mask-other",
                "clipId": "other-clip",
                "type": "shape",
                "path": { "points": [], "closed": true },
                "feathering": 3,
                "inverted": false,
                "expansion": 0,
                "opacity": 1,
                "keyframes": []
            },
            {
                "id": "mask-bogus",
                "clipId": "clip-1",
                "type": "bogus",
                "path": { "points": [], "closed": true },
                "feathering": 0,
                "inverted": false,
                "expansion": 0,
                "opacity": 1,
                "keyframes": []
            }
        ])
    }

    /// Typed-carrier counterpart of [`sample_stored_masks`]
    /// (T2604): the same web shape, except keyframes carry the
    /// `id`/`easing` the typed `MaskKeyframe` requires, mask-2
    /// adds `space: "source"`, and mask-3 (the lenient-defaults
    /// entry) drops its scalar/enum optionals entirely while
    /// keeping a negative-time keyframe (typed parse keeps it;
    /// the inspector sanitize filters it).
    fn sample_typed_stored_masks() -> serde_json::Value {
        serde_json::json!([
            {
                "id": "mask-1",
                "clipId": "clip-1",
                "type": "shape",
                "path": {
                    "closed": true,
                    "points": [
                        { "x": 0.25, "y": 0.25 },
                        {
                            "x": 0.75,
                            "y": 0.25,
                            "handleIn": { "x": 0.5, "y": 0.125 },
                            "handleOut": { "x": 0.625, "y": 0.375 }
                        }
                    ]
                },
                "feathering": 12,
                "inverted": true,
                "expansion": -5,
                "opacity": 0.75,
                "combine": "subtract",
                "appliesTo": "effects",
                "keyframes": [
                    { "id": "k2", "time": 2.5, "easing": "ease-in-out", "path": { "points": [], "closed": true } },
                    { "id": "k1", "time": 0.5, "easing": "linear", "path": { "points": [], "closed": true } }
                ]
            },
            {
                "id": "mask-2",
                "clipId": "clip-1",
                "type": "track-matte",
                "sourceClipId": " clip-9 ",
                "matteSource": "alpha",
                "space": "source",
                "path": { "points": [], "closed": true }
            },
            {
                "id": "mask-3",
                "clipId": "clip-1",
                "type": "drawn",
                "path": {
                    "points": [
                        { "x": 1.5, "y": -0.25, "handleIn": { "x": "bad" } }
                    ]
                },
                "keyframes": [
                    { "id": "k-neg", "time": -1, "easing": "linear", "path": { "points": [], "closed": true } },
                    { "id": "k1", "time": 1.25, "easing": "linear", "path": { "points": [], "closed": true } }
                ]
            },
            {
                "id": "mask-other",
                "clipId": "other-clip",
                "type": "shape",
                "path": { "points": [], "closed": true },
                "feathering": 3,
                "inverted": false,
                "expansion": 0,
                "opacity": 1,
                "keyframes": []
            },
            {
                "id": "mask-bogus",
                "clipId": "clip-1",
                "type": "bogus",
                "path": { "points": [], "closed": true },
                "feathering": 0,
                "inverted": false,
                "expansion": 0,
                "opacity": 1,
                "keyframes": []
            }
        ])
    }

    /// A typed [`model::Project`] parsed from the web project
    /// shape (T2604): the minimal base project (mirroring
    /// `model::test_project`) with `masks` inserted when given —
    /// `None` leaves the key absent, i.e. the empty carrier.
    fn sample_typed_mask_project(masks: Option<serde_json::Value>) -> crate::model::Project {
        let mut document: serde_json::Value = serde_json::from_str(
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
        .expect("minimal project JSON must parse");
        if let Some(masks) = masks {
            document
                .as_object_mut()
                .expect("project object")
                .insert("masks".to_string(), masks);
        }
        serde_json::from_value(document).expect("project with masks must parse")
    }

    #[test]
    fn mask_props_seed_from_stored_project_masks() {
        // Nothing stored (or a non-array) cannot seed: the caller
        // keeps whatever the view carries (no snapshot).
        assert_eq!(mask_props_from_project_masks(None, "clip-1"), None);
        assert_eq!(
            mask_props_from_project_masks(Some(&serde_json::json!({ "masks": [] })), "clip-1"),
            None
        );

        let stored = sample_stored_masks();
        let props = mask_props_from_project_masks(Some(&stored), "clip-1")
            .expect("stored array seeds a resolved snapshot");
        assert!(props.resolved);
        // Other-clip and malformed entries are out; stored order kept.
        let ids: Vec<&str> = props.masks.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, ["mask-1", "mask-2", "mask-3"]);

        // mask-1: full field read, handles kept, keyframe times
        // sanitized + sorted ascending.
        let first = &props.masks[0];
        assert_eq!(first.kind, MaskKind::Shape);
        assert_eq!(first.kind.web_str(), "shape");
        assert_eq!(first.kind.label(), "Shape Mask");
        assert!(first.closed);
        assert_eq!(first.feathering, 12.0);
        assert_eq!(first.expansion, -5.0);
        assert_eq!(first.opacity, 0.75);
        assert!(first.inverted);
        assert_eq!(first.combine, MaskCombineMode::Subtract);
        assert_eq!(first.applies_to, MaskTarget::Effects);
        assert_eq!(first.matte_source, MaskMatteSource::Bounds);
        assert_eq!(first.source_clip_id, None);
        assert!(!first.source_space);
        assert_eq!(first.keyframe_times, [0.5, 2.5]);
        assert_eq!(first.points.len(), 2);
        assert_eq!(
            first.points[0],
            MaskPointProps { x: 0.25, y: 0.25, handle_in: None, handle_out: None }
        );
        assert_eq!(first.points[1].handle_in, Some((0.5, 0.125)));
        assert_eq!(first.points[1].handle_out, Some((0.625, 0.375)));
        let summary = mask_entry_summary(first);
        assert!(summary.contains("2 points"), "summary = {summary}");
        assert!(summary.contains("feather 12px"), "summary = {summary}");
        assert!(summary.contains("inverted"), "summary = {summary}");
        assert!(summary.contains("2 keyframes"), "summary = {summary}");

        // mask-2: track matte — trimmed source, alpha channel, and
        // the web missing-mode defaults (intersect / visibility /
        // closed path).
        let matte = &props.masks[1];
        assert_eq!(matte.kind, MaskKind::TrackMatte);
        assert_eq!(matte.kind.web_str(), "track-matte");
        assert_eq!(matte.source_clip_id.as_deref(), Some("clip-9"));
        assert_eq!(matte.matte_source, MaskMatteSource::Alpha);
        assert_eq!(matte.combine, MaskCombineMode::Intersect);
        assert_eq!(matte.applies_to, MaskTarget::Visibility);
        assert_eq!(matte.opacity, DEFAULT_MASK_OPACITY);
        assert!(matte.keyframe_times.is_empty());

        // mask-3: lenient defaults — missing `closed` reads true,
        // missing numbers read the fresh-mask defaults, the
        // malformed handle drops (point kept as a corner) with its
        // coordinates clamped into 0..=1, only the one valid
        // keyframe time survives, `space: "source"` reads through.
        let drawn = &props.masks[2];
        assert_eq!(drawn.kind, MaskKind::Drawn);
        assert!(drawn.closed);
        assert_eq!(drawn.feathering, DEFAULT_FEATHERING_PX);
        assert_eq!(drawn.expansion, DEFAULT_EXPANSION_PX);
        assert_eq!(drawn.opacity, DEFAULT_MASK_OPACITY);
        assert!(drawn.source_space);
        assert_eq!(drawn.keyframe_times, [1.25]);
        assert_eq!(drawn.points.len(), 1);
        assert_eq!(drawn.points[0].x, 1.0);
        assert_eq!(drawn.points[0].y, 0.0);
        assert_eq!(drawn.points[0].handle_in, None);

        // Empty stored array (or a filter matching nothing) is a
        // resolved empty snapshot — the honest "no masks" state.
        let empty = mask_props_from_project_masks(Some(&serde_json::json!([])), "clip-1")
            .expect("empty array still seeds");
        assert!(empty.resolved);
        assert!(empty.masks.is_empty());
        let unmatched = mask_props_from_project_masks(Some(&stored), "no-such-clip")
            .expect("stored array seeds for any clip id");
        assert!(unmatched.resolved);
        assert!(unmatched.masks.is_empty());

        // Enum spellings round-trip over the full web lists.
        for (kind, spelling) in [
            (MaskKind::Shape, "shape"),
            (MaskKind::Drawn, "drawn"),
            (MaskKind::TrackMatte, "track-matte"),
        ] {
            assert_eq!(kind.web_str(), spelling);
            assert_eq!(MaskKind::from_web_str(spelling), Some(kind));
        }
        assert_eq!(MaskKind::from_web_str("ellipse"), None);
        assert_eq!(MaskCombineMode::ALL.len(), 4);
        for mode in MaskCombineMode::ALL {
            assert_eq!(MaskCombineMode::from_web_str(mode.web_str()), Some(*mode));
        }
        assert_eq!(MaskCombineMode::from_web_str("union"), None);
        assert_eq!(MaskTarget::from_web_str("effects"), Some(MaskTarget::Effects));
        assert_eq!(MaskTarget::from_web_str("bogus"), None);
        assert_eq!(
            MaskMatteSource::from_web_str("luminance"),
            Some(MaskMatteSource::Luminance)
        );
        assert_eq!(MaskMatteSource::from_web_str("bogus"), None);
    }

    #[test]
    fn mask_props_from_model_clip_seeds_unresolved_and_view_keeps_it() {
        let clip = sample_model_clip();

        // No clip-local mask data exists (masks are project-level):
        // the free helper and both `from_model_clip*` paths seed
        // the unresolved placeholder; `new()` (no clip) stays None.
        let seeded = mask_props_from_model_clip(&clip).expect("always seeds Some");
        assert_eq!(seeded, MaskProps::unresolved());
        assert!(!seeded.resolved);
        assert!(seeded.masks.is_empty());
        assert_eq!(MaskProps::default(), seeded);
        assert_eq!(ClipPropsView::from_model_clip(&clip).masks, Some(seeded.clone()));
        assert_eq!(
            ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Image).masks,
            Some(seeded)
        );
        assert_eq!(ClipPropsView::new(ClipKind::Video, "c").masks, None);

        // View sanitize preserves the unresolved snapshot (unlike
        // the multicam blank-source drop).
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.sanitize();
        assert_eq!(view.masks, Some(MaskProps::unresolved()));
    }

    #[test]
    fn mask_sanitize_clamps_drops_blank_and_duplicate_ids() {
        // Scalar clamps: finite values saturate at the web ranges,
        // non-finite values fall back to the fresh-mask defaults
        // (opacity -> 1, feather/expansion -> 0).
        assert_eq!(clamp_feathering_px(12.5), 12.5);
        assert_eq!(clamp_feathering_px(150.0), MAX_FEATHERING_PX);
        assert_eq!(clamp_feathering_px(-3.0), 0.0);
        assert_eq!(clamp_feathering_px(f32::NAN), DEFAULT_FEATHERING_PX);
        assert_eq!(clamp_feathering_px(f32::INFINITY), DEFAULT_FEATHERING_PX);
        assert_eq!(clamp_expansion_px(-999.0), MIN_EXPANSION_PX);
        assert_eq!(clamp_expansion_px(999.0), MAX_EXPANSION_PX);
        assert_eq!(clamp_expansion_px(f32::NAN), DEFAULT_EXPANSION_PX);
        assert_eq!(clamp_mask_opacity(2.0), 1.0);
        assert_eq!(clamp_mask_opacity(-1.0), 0.0);
        assert_eq!(clamp_mask_opacity(f32::NAN), DEFAULT_MASK_OPACITY);
        assert_eq!(clamp_mask_fraction(1.5), 1.0);
        assert_eq!(clamp_mask_fraction(-0.25), 0.0);
        assert_eq!(clamp_mask_fraction(f32::INFINITY), 0.0);
        assert!(clamp_mask_fraction(-0.0).is_sign_positive());

        let mut props = MaskProps {
            resolved: true,
            masks: vec![
                MaskEntryProps {
                    id: " mask-a ".to_string(),
                    feathering: 150.0,
                    expansion: -999.0,
                    opacity: 2.0,
                    points: vec![MaskPointProps {
                        x: 1.5,
                        y: f32::NAN,
                        handle_in: Some((-1.0, 0.5)),
                        handle_out: None,
                    }],
                    keyframe_times: vec![2.0, -1.0, f64::NAN, 0.5],
                    source_clip_id: Some("  ".to_string()),
                    ..MaskEntryProps::default()
                },
                // Blank id: dropped.
                MaskEntryProps { id: "  ".to_string(), ..MaskEntryProps::default() },
                // Duplicate id (after trim): dropped, first wins.
                MaskEntryProps {
                    id: "mask-a".to_string(),
                    feathering: 42.0,
                    ..MaskEntryProps::default()
                },
                MaskEntryProps {
                    id: "mask-b".to_string(),
                    feathering: f32::INFINITY,
                    opacity: f32::NAN,
                    ..MaskEntryProps::default()
                },
            ],
        };
        sanitize_mask_props(&mut props);
        assert!(props.resolved, "sanitize never touches resolved");
        assert_eq!(props.masks.len(), 2);

        let first = &props.masks[0];
        assert_eq!(first.id, "mask-a");
        assert_eq!(first.feathering, MAX_FEATHERING_PX);
        assert_eq!(first.expansion, MIN_EXPANSION_PX);
        assert_eq!(first.opacity, 1.0);
        assert_eq!(first.points[0].x, 1.0);
        assert_eq!(first.points[0].y, 0.0);
        assert_eq!(first.points[0].handle_in, Some((0.0, 0.5)));
        assert_eq!(first.keyframe_times, [0.5, 2.0]);
        assert_eq!(first.source_clip_id, None);

        let second = &props.masks[1];
        assert_eq!(second.id, "mask-b");
        assert_eq!(second.feathering, DEFAULT_FEATHERING_PX);
        assert_eq!(second.opacity, DEFAULT_MASK_OPACITY);

        // In-range snapshot is idempotent under sanitize, and the
        // view-level sanitize applies the same rules.
        let mut clean = mask_props_from_project_masks(Some(&sample_stored_masks()), "clip-1")
            .expect("seeded snapshot");
        let before = clean.clone();
        clean.sanitize();
        assert_eq!(clean, before);
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.masks = Some(props.clone());
        view.sanitize();
        assert_eq!(view.masks, Some(props));
    }

    #[test]
    fn mask_props_differ_from_project_masks_contract() {
        let stored = sample_stored_masks();
        let seeded = mask_props_from_project_masks(Some(&stored), "clip-1")
            .expect("seeded snapshot");

        // Freshly seeded snapshot does not differ from storage.
        assert!(!mask_props_differ_from_project_masks(&seeded, Some(&stored), "clip-1"));

        // Any readout edit differs (the future apply seam).
        let mut edited = seeded.clone();
        edited.masks[0].feathering = 20.0;
        assert!(mask_props_differ_from_project_masks(&edited, Some(&stored), "clip-1"));
        let mut edited = seeded.clone();
        edited.masks[0].points[0].x = 0.5;
        assert!(mask_props_differ_from_project_masks(&edited, Some(&stored), "clip-1"));
        let mut edited = seeded.clone();
        edited.masks.pop();
        assert!(mask_props_differ_from_project_masks(&edited, Some(&stored), "clip-1"));

        // A whitespace-only difference sanitizes away: no diff.
        let mut edited = seeded.clone();
        edited.masks[0].id = " mask-1 ".to_string();
        assert!(!mask_props_differ_from_project_masks(&edited, Some(&stored), "clip-1"));

        // Unresolved snapshot never differs (nothing seeded to
        // persist — the multicam/crop unresolved rule).
        assert!(!mask_props_differ_from_project_masks(
            &MaskProps::unresolved(),
            Some(&stored),
            "clip-1",
        ));

        // Absent storage reads as no stored masks (web `?? []`): a
        // resolved empty snapshot does not differ, a resolved
        // non-empty one does.
        let empty_resolved = MaskProps { masks: Vec::new(), resolved: true };
        assert!(!mask_props_differ_from_project_masks(&empty_resolved, None, "clip-1"));
        assert!(mask_props_differ_from_project_masks(&seeded, None, "clip-1"));
        assert!(!mask_props_differ_from_project_masks(
            &empty_resolved,
            Some(&serde_json::json!("nope")),
            "clip-1",
        ));
    }

    #[test]
    fn mask_props_from_model_project_seeds_typed_masks() {
        // T2604: the typed carrier landed — `masks` parses into
        // `Project::masks` and never lands in `extra` (the former
        // starved `extra["masks"]` read).
        let project = sample_typed_mask_project(Some(sample_typed_stored_masks()));
        assert!(!project.extra.contains_key("masks"));
        assert_eq!(project.masks.len(), 5);
        // Unknown `type` survives the typed carrier as a verbatim
        // string but drops at the inspector mapping (the `Value`
        // reader's drop rule).
        let bogus = project
            .masks
            .iter()
            .find(|mask| mask.id == "mask-bogus")
            .expect("bogus-type mask is in the typed carrier");
        assert_eq!(mask_entry_from_typed(bogus), None);

        let props = mask_props_from_model_project(&project, "clip-1")
            .expect("typed carrier always seeds Some");
        assert!(props.resolved);
        // Other-clip and unknown-type entries are out; stored
        // order kept.
        let ids: Vec<&str> = props.masks.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, ["mask-1", "mask-2", "mask-3"]);

        // mask-1: full field read over the typed shape (handles
        // via `Point {x, y}`, keyframe times sanitized + sorted).
        let first = &props.masks[0];
        assert_eq!(first.kind, MaskKind::Shape);
        assert!(first.closed);
        assert_eq!(first.feathering, 12.0);
        assert_eq!(first.expansion, -5.0);
        assert_eq!(first.opacity, 0.75);
        assert!(first.inverted);
        assert_eq!(first.combine, MaskCombineMode::Subtract);
        assert_eq!(first.applies_to, MaskTarget::Effects);
        assert_eq!(first.matte_source, MaskMatteSource::Bounds);
        assert_eq!(first.source_clip_id, None);
        assert!(!first.source_space);
        assert_eq!(first.keyframe_times, [0.5, 2.5]);
        assert_eq!(first.points.len(), 2);
        assert_eq!(
            first.points[0],
            MaskPointProps { x: 0.25, y: 0.25, handle_in: None, handle_out: None }
        );
        assert_eq!(first.points[1].handle_in, Some((0.5, 0.125)));
        assert_eq!(first.points[1].handle_out, Some((0.625, 0.375)));

        // mask-2: track matte — trimmed source (stored verbatim
        // in the carrier), alpha channel, `space: "source"`, and
        // the absent-optionals fallbacks (intersect / visibility,
        // typed-default scalars).
        let matte = &props.masks[1];
        assert_eq!(matte.kind, MaskKind::TrackMatte);
        assert_eq!(matte.source_clip_id.as_deref(), Some("clip-9"));
        assert_eq!(matte.matte_source, MaskMatteSource::Alpha);
        assert!(matte.source_space);
        assert_eq!(matte.combine, MaskCombineMode::Intersect);
        assert_eq!(matte.applies_to, MaskTarget::Visibility);
        assert_eq!(matte.feathering, DEFAULT_FEATHERING_PX);
        assert_eq!(matte.opacity, DEFAULT_MASK_OPACITY);
        assert!(matte.keyframe_times.is_empty());

        // mask-3: minimal entry — every optional absent, so the
        // typed defaults (feather/expansion 0, opacity 1, closed
        // path, inverted false) and the inspector's semantic
        // fallbacks (intersect / visibility / bounds, monitor
        // space) apply; the malformed handle already dropped at
        // typed parse, coordinates clamp, and the negative
        // keyframe time is filtered by sanitize.
        let drawn = &props.masks[2];
        assert_eq!(drawn.kind, MaskKind::Drawn);
        assert!(drawn.closed);
        assert_eq!(drawn.feathering, DEFAULT_FEATHERING_PX);
        assert_eq!(drawn.expansion, DEFAULT_EXPANSION_PX);
        assert_eq!(drawn.opacity, DEFAULT_MASK_OPACITY);
        assert!(!drawn.inverted);
        assert_eq!(drawn.combine, MaskCombineMode::Intersect);
        assert_eq!(drawn.applies_to, MaskTarget::Visibility);
        assert_eq!(drawn.matte_source, MaskMatteSource::Bounds);
        assert_eq!(drawn.source_clip_id, None);
        assert!(!drawn.source_space);
        assert_eq!(drawn.keyframe_times, [1.25]);
        assert_eq!(drawn.points.len(), 1);
        assert_eq!(drawn.points[0].x, 1.0);
        assert_eq!(drawn.points[0].y, 0.0);
        assert_eq!(drawn.points[0].handle_in, None);

        // The typed seed agrees with the legacy `Value` reader on
        // the same web-shaped fixture.
        assert_eq!(
            props,
            mask_props_from_project_masks(Some(&sample_typed_stored_masks()), "clip-1")
                .expect("legacy reader seeds the same fixture")
        );

        // Empty carrier (no `masks` key at all): resolved-empty
        // `Some`, NOT the former `None`-when-absent (T2604
        // semantic change). An unmatched clip on a populated
        // project resolves empty too.
        let empty_project = sample_typed_mask_project(None);
        assert!(empty_project.masks.is_empty());
        let empty = mask_props_from_model_project(&empty_project, "clip-1")
            .expect("empty carrier still seeds Some");
        assert!(empty.resolved);
        assert!(empty.masks.is_empty());
        let unmatched = mask_props_from_model_project(&project, "no-such-clip")
            .expect("typed carrier seeds for any clip id");
        assert!(unmatched.resolved);
        assert!(unmatched.masks.is_empty());
    }

    #[test]
    fn mask_props_differ_from_typed_masks_contract() {
        let project = sample_typed_mask_project(Some(sample_typed_stored_masks()));
        let seeded = mask_props_from_model_project(&project, "clip-1")
            .expect("typed carrier seeds");
        // The caller-side stored set for the clip: `masks_for_clip`
        // (includes the unknown-type entry, which the mapping
        // drops on both sides of the diff).
        let typed_for_clip: Vec<crate::model::ProjectMask> = project
            .masks_for_clip("clip-1")
            .into_iter()
            .cloned()
            .collect();
        assert_eq!(typed_for_clip.len(), 4);

        // Freshly seeded snapshot does not differ from the typed
        // carrier.
        assert!(!mask_props_differ_from_typed_masks(&seeded, &typed_for_clip));

        // Any readout edit differs (the future apply seam).
        let mut edited = seeded.clone();
        edited.masks[0].feathering = 20.0;
        assert!(mask_props_differ_from_typed_masks(&edited, &typed_for_clip));

        // A whitespace-only difference sanitizes away: no diff.
        let mut edited = seeded.clone();
        edited.masks[0].id = " mask-1 ".to_string();
        assert!(!mask_props_differ_from_typed_masks(&edited, &typed_for_clip));

        // Unresolved snapshot never differs (nothing seeded to
        // persist — the multicam/crop unresolved rule).
        assert!(!mask_props_differ_from_typed_masks(
            &MaskProps::unresolved(),
            &typed_for_clip,
        ));

        // Empty stored slice reads as no stored masks: a resolved
        // empty snapshot does not differ, a resolved non-empty
        // one does.
        let empty_resolved = MaskProps { masks: Vec::new(), resolved: true };
        assert!(!mask_props_differ_from_typed_masks(&empty_resolved, &[]));
        assert!(mask_props_differ_from_typed_masks(&seeded, &[]));
    }

    #[test]
    fn mask_snapshot_is_not_written_to_clip_or_changed_fields() {
        // Seam (T2599): the snapshot is read-only, so
        // `apply_to_model_clip` leaves the clip untouched (stored
        // project masks live outside the clip entirely, in the
        // typed `Project::masks` carrier) and neither
        // changed-fields list reports the snapshot.
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        view.masks = mask_props_from_project_masks(Some(&sample_stored_masks()), "clip-1");
        assert_eq!(changed_fields(&view, &clip), Vec::<&'static str>::new());
        assert!(!has_unsynced_changes(&view, &clip));
        let baseline = ClipPropsView::from_model_clip(&clip);
        assert!(!inspector_view_is_modified(&view, &baseline));
        assert_eq!(count_changed_fields(&view, &baseline), 0);

        let clip_before = clip.clone();
        view.apply_to_model_clip(&mut clip);
        let mut baseline_clip = sample_model_clip();
        ClipPropsView::from_model_clip(&sample_model_clip())
            .apply_to_model_clip(&mut baseline_clip);
        assert_eq!(clip, baseline_clip);
        // The opaque object-removal value is preserved untouched.
        assert_eq!(clip.object_removal, clip_before.object_removal);
    }

    // --- Warp Stabilizer snapshot (T2689, migration 3.5.5 PARTIAL) ---

    /// A stored stabilization value carrying web warp keys
    /// (nested `warp` / `warpAnalysis`, `types/timeline.ts`)
    /// plus the legacy subset, with a valid v4 analysis
    /// (2 frames × 8 motion values).
    fn sample_warp_stabilization_value() -> serde_json::Value {
        serde_json::json!({
            "enabled": true,
            "strength": 25.0,
            "cropMode": "auto",
            "warp": {
                "result": "noMotion",
                "smoothness": 73.0,
                "method": "perspective",
                "framing": "stabilizeCrop",
                "rollingShutter": "enhanced",
                "cropLessSmoothMore": 20.0
            },
            "warpAnalysis": {
                "version": 4,
                "fps": 30.0,
                "startTime": 1.5,
                "frameCount": 2,
                "width": 1920.0,
                "height": 1080.0,
                "motion": [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
                           1.0, 2.0, 0.5, 0.25, 0.0, 0.0, 0.0, 0.0],
                "confidence": 0.87
            }
        })
    }

    #[test]
    fn warp_props_seed_from_stored_value_and_model_clip() {
        let value = sample_warp_stabilization_value();
        let props = warp_props_from_model_value(Some(&value));
        assert!(props.resolved);
        assert!(props.settings_present);
        assert_eq!(props.result, WarpResultKind::NoMotion);
        // Warp smoothness (73) is its own field — never the
        // legacy top-level `strength` (25 -> 0.25 smoothness).
        assert_eq!(props.smoothness, 73.0);
        assert_eq!(props.method, WarpMethodKind::Perspective);
        assert_eq!(props.framing, WarpFramingKind::StabilizeCrop);
        assert!(props.is_cropping());
        assert_eq!(props.rolling_shutter, RollingShutterKind::Enhanced);
        assert_eq!(props.crop_less_smooth_more, 20.0);

        let analysis = props.analysis.as_ref().expect("analysis readout");
        assert!(analysis.valid);
        assert_eq!(analysis.version, WARP_ANALYSIS_VERSION);
        assert_eq!(analysis.fps, 30.0);
        assert_eq!(analysis.start_time, 1.5);
        assert_eq!(analysis.frame_count, 2);
        assert_eq!(analysis.width, 1920.0);
        assert_eq!(analysis.height, 1080.0);
        assert_eq!(analysis.motion_value_count, 16);
        assert_eq!(analysis.derived_motion_frames(), 2);
        assert_eq!(analysis.confidence, Some(0.87));

        // Model-clip seed: same snapshot; the legacy view state
        // still reads only the top-level strength.
        let mut clip = sample_model_clip();
        clip.stabilization = Some(value.clone());
        let view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view.warp.as_ref(), Some(&props));
        assert_eq!(view.stabilization.smoothness, 0.25);

        // Unseeded `new` views carry no snapshot.
        assert_eq!(ClipPropsView::new(ClipKind::Video, "clip").warp, None);
    }

    #[test]
    fn warp_props_seed_defaults_for_absent_or_malformed_values() {
        for value in [
            None,
            Some(serde_json::json!("garbage")),
            Some(serde_json::json!([1, 2, 3])),
            Some(serde_json::json!({})),
        ] {
            let props = warp_props_from_model_value(value.as_ref());
            assert!(props.resolved);
            assert!(!props.settings_present);
            assert_eq!(props.result, WarpResultKind::SmoothMotion);
            assert_eq!(props.smoothness, DEFAULT_WARP_PERCENT);
            assert_eq!(props.method, WarpMethodKind::PositionScaleRotation);
            assert_eq!(props.framing, WarpFramingKind::StabilizeCropAutoScale);
            assert_eq!(props.rolling_shutter, RollingShutterKind::Off);
            assert_eq!(props.crop_less_smooth_more, DEFAULT_WARP_PERCENT);
            assert_eq!(props.analysis, None);
        }

        // Unknown enum spellings and out-of-range percents
        // normalize per web `normalizeWarpSettings`.
        let value = serde_json::json!({
            "enabled": true,
            "warp": {
                "result": "bogus",
                "smoothness": 150.0,
                "method": "",
                "framing": "stabilizeOnly",
                "rollingShutter": 42,
                "cropLessSmoothMore": -5.0
            },
            "warpAnalysis": "not-an-object"
        });
        let props = warp_props_from_model_value(Some(&value));
        assert!(props.settings_present);
        assert_eq!(props.result, WarpResultKind::SmoothMotion);
        assert_eq!(props.smoothness, MAX_WARP_PERCENT);
        assert_eq!(props.method, WarpMethodKind::PositionScaleRotation);
        assert_eq!(props.framing, WarpFramingKind::StabilizeOnly);
        assert!(!props.is_cropping());
        assert_eq!(props.rolling_shutter, RollingShutterKind::Off);
        assert_eq!(props.crop_less_smooth_more, MIN_WARP_PERCENT);
        // A non-object warpAnalysis carries no readout.
        assert_eq!(props.analysis, None);
    }

    #[test]
    fn warp_analysis_is_valid_mirrors_web_shape_check() {
        let valid = sample_warp_stabilization_value()["warpAnalysis"].clone();
        assert!(warp_analysis_is_valid(&valid));

        let mut wrong_version = valid.clone();
        wrong_version["version"] = serde_json::json!(3);
        assert!(!warp_analysis_is_valid(&wrong_version));

        let mut short_motion = valid.clone();
        short_motion["motion"] = serde_json::json!([0.0, 1.0, 2.0]);
        assert!(!warp_analysis_is_valid(&short_motion));

        let mut zero_fps = valid.clone();
        zero_fps["fps"] = serde_json::json!(0.0);
        assert!(!warp_analysis_is_valid(&zero_fps));

        let mut fractional_frames = valid.clone();
        fractional_frames["frameCount"] = serde_json::json!(1.5);
        assert!(!warp_analysis_is_valid(&fractional_frames));

        let mut null_motion_value = valid.clone();
        null_motion_value["motion"][0] = serde_json::Value::Null;
        assert!(!warp_analysis_is_valid(&null_motion_value));

        assert!(!warp_analysis_is_valid(&serde_json::json!("nope")));
        assert!(!warp_analysis_is_valid(&serde_json::json!({})));

        // The readout still reports the raw counts of an
        // invalid stored analysis (honest readout, not a guess).
        let readout = warp_analysis_from_value(&short_motion);
        assert!(!readout.valid);
        assert_eq!(readout.frame_count, 2);
        assert_eq!(readout.motion_value_count, 3);
        assert_eq!(readout.derived_motion_frames(), 0);
    }

    #[test]
    fn warp_props_sanitize_clamps_and_drops_non_finite() {
        assert_eq!(clamp_warp_percent(f32::NAN), DEFAULT_WARP_PERCENT);
        assert_eq!(clamp_warp_percent(f32::INFINITY), DEFAULT_WARP_PERCENT);
        assert_eq!(clamp_warp_percent(150.0), MAX_WARP_PERCENT);
        assert_eq!(clamp_warp_percent(-0.0), 0.0);
        assert!(clamp_warp_percent(-0.0).is_sign_positive());

        let mut props = WarpProps {
            smoothness: f32::NAN,
            crop_less_smooth_more: 250.0,
            analysis: Some(WarpAnalysisProps {
                version: 4,
                fps: f32::INFINITY as f64,
                start_time: -0.0,
                frame_count: 2,
                width: 1920.0,
                height: 1080.0,
                motion_value_count: 16,
                confidence: Some(1.5),
                valid: true,
            }),
            ..Default::default()
        };
        props.sanitize();
        assert_eq!(props.smoothness, DEFAULT_WARP_PERCENT);
        assert_eq!(props.crop_less_smooth_more, MAX_WARP_PERCENT);
        let analysis = props.analysis.as_ref().expect("analysis kept");
        assert_eq!(analysis.fps, 0.0);
        assert_eq!(analysis.start_time, 0.0);
        assert!(analysis.start_time.is_sign_positive());
        assert_eq!(analysis.confidence, Some(1.0));
        // `valid` is the parse-time verdict; sanitize keeps it.
        assert!(analysis.valid);

        props.analysis.as_mut().expect("analysis").confidence = Some(f64::NAN);
        props.sanitize();
        assert_eq!(
            props.analysis.as_ref().expect("analysis kept").confidence,
            None
        );
    }

    #[test]
    fn warp_props_differ_and_model_value_round_trip() {
        let value = sample_warp_stabilization_value();
        let mut clip = sample_model_clip();
        clip.stabilization = Some(value.clone());
        let seeded = warp_props_from_model_value(Some(&value));
        assert!(!warp_props_differ_from_model(&seeded, &clip));

        let mut mutated = seeded.clone();
        mutated.smoothness = 74.0;
        assert!(warp_props_differ_from_model(&mutated, &clip));

        // Unresolved placeholders never differ (nothing seeded
        // to persist).
        assert!(!warp_props_differ_from_model(&WarpProps::default(), &clip));

        // Absent settings object vs an explicitly stored one
        // holding exactly the web defaults: a representation
        // difference the differ must report.
        let absent_clip = sample_model_clip();
        let absent_props = warp_props_from_model_clip(&absent_clip)
            .expect("absent clip still seeds resolved");
        assert!(!absent_props.settings_present);
        assert!(!warp_props_differ_from_model(&absent_props, &absent_clip));
        let mut stored_defaults_clip = sample_model_clip();
        stored_defaults_clip.stabilization = Some(serde_json::json!({
            "enabled": false,
            "strength": 50.0,
            "warp": absent_props.to_model_warp_value()
        }));
        assert!(warp_props_differ_from_model(
            &absent_props,
            &stored_defaults_clip
        ));

        // Serialize -> re-read round-trips the settings.
        let mut round_tripped_clip = sample_model_clip();
        round_tripped_clip.stabilization = Some(serde_json::json!({
            "warp": seeded.to_model_warp_value()
        }));
        let round_tripped =
            warp_props_from_model_clip(&round_tripped_clip).expect("seeded");
        assert!(round_tripped.settings_present);
        assert_eq!(
            round_tripped.to_model_warp_value(),
            seeded.to_model_warp_value()
        );
        assert_eq!(
            round_tripped.to_model_warp_value(),
            serde_json::json!({
                "result": "noMotion",
                "smoothness": 73.0,
                "method": "perspective",
                "framing": "stabilizeCrop",
                "rollingShutter": "enhanced",
                "cropLessSmoothMore": 20.0
            })
        );
    }

    #[test]
    fn warp_enum_spellings_round_trip_web_labels() {
        for (kind, web_str, label) in [
            (WarpResultKind::SmoothMotion, "smoothMotion", "Smooth Motion"),
            (WarpResultKind::NoMotion, "noMotion", "No Motion"),
        ] {
            assert_eq!(WarpResultKind::from_web_str(web_str), Some(kind));
            assert_eq!(kind.web_str(), web_str);
            assert_eq!(kind.label(), label);
        }
        assert_eq!(WarpResultKind::from_web_str("smooth"), None);
        for (kind, web_str, label) in [
            (WarpMethodKind::Position, "position", "Position"),
            (
                WarpMethodKind::PositionScaleRotation,
                "positionScaleRotation",
                "Position, Scale, Rotation",
            ),
            (WarpMethodKind::Perspective, "perspective", "Perspective"),
        ] {
            assert_eq!(WarpMethodKind::from_web_str(web_str), Some(kind));
            assert_eq!(kind.web_str(), web_str);
            assert_eq!(kind.label(), label);
        }
        for (kind, web_str, label, cropping) in [
            (WarpFramingKind::StabilizeOnly, "stabilizeOnly", "Stabilize Only", false),
            (WarpFramingKind::StabilizeCrop, "stabilizeCrop", "Stabilize, Crop", true),
            (
                WarpFramingKind::StabilizeCropAutoScale,
                "stabilizeCropAutoScale",
                "Stabilize, Crop, Auto-scale",
                true,
            ),
            (
                WarpFramingKind::SynthesizeEdges,
                "synthesizeEdges",
                "Stabilize, Synthesize Edges",
                false,
            ),
        ] {
            assert_eq!(WarpFramingKind::from_web_str(web_str), Some(kind));
            assert_eq!(kind.web_str(), web_str);
            assert_eq!(kind.label(), label);
            assert_eq!(kind.is_cropping(), cropping);
        }
        for (kind, web_str, label) in [
            (RollingShutterKind::Off, "off", "Off"),
            (RollingShutterKind::Automatic, "automatic", "Automatic Reduction"),
            (RollingShutterKind::Enhanced, "enhanced", "Enhanced Reduction"),
        ] {
            assert_eq!(RollingShutterKind::from_web_str(web_str), Some(kind));
            assert_eq!(kind.web_str(), web_str);
            assert_eq!(kind.label(), label);
        }
    }

    #[test]
    fn warp_props_summary_reads_settings_and_analysis_counts() {
        let value = sample_warp_stabilization_value();
        let props = warp_props_from_model_value(Some(&value));
        let summary = warp_props_summary(&props);
        // No Motion suppresses the smoothness readout (web parity).
        assert!(summary.contains("No Motion"), "summary = {summary}");
        assert!(!summary.contains("smoothness"), "summary = {summary}");
        assert!(summary.contains("crop less / smooth more 20%"), "summary = {summary}");
        assert!(summary.contains("stored settings"), "summary = {summary}");
        assert!(summary.contains("2 frames"), "summary = {summary}");
        assert!(
            summary.contains("16 motion values (2 points)"),
            "summary = {summary}"
        );
        assert!(summary.contains("30 fps"), "summary = {summary}");
        assert!(summary.contains("confidence 87%"), "summary = {summary}");

        let defaults = warp_props_from_model_value(None);
        let summary = warp_props_summary(&defaults);
        assert!(summary.contains("smoothness 50%"), "summary = {summary}");
        assert!(
            summary.contains("default settings (none stored)"),
            "summary = {summary}"
        );
        assert!(
            summary.contains(WARP_NO_ANALYSIS_LABEL),
            "summary = {summary}"
        );
    }

    #[test]
    fn warp_snapshot_never_dirties_or_writes_back() {
        let mut clip = sample_model_clip();
        clip.stabilization = Some(sample_warp_stabilization_value());
        let mut view = ClipPropsView::from_model_clip(&clip);
        // Even a directly mutated snapshot is invisible to both
        // changed-field lists (app-boundary seam, like
        // blend/crop: the app host writes it at apply time,
        // `apply_to_model_clip` never does).
        view.warp.as_mut().expect("seeded").smoothness = 1.0;
        assert!(!has_unsynced_changes(&view, &clip));
        assert!(
            !changed_fields(&view, &clip)
                .iter()
                .any(|field| field.contains("warp")),
            "changed_fields = {:?}",
            changed_fields(&view, &clip)
        );

        // apply_to_model_clip preserves the stored warp keys
        // verbatim (only the legacy subset is rewritten).
        let warp_before = clip.stabilization.as_ref().expect("stored")["warp"].clone();
        let analysis_before =
            clip.stabilization.as_ref().expect("stored")["warpAnalysis"].clone();
        let mut written = clip.clone();
        view.apply_to_model_clip(&mut written);
        let written_value = written.stabilization.expect("stabilization written");
        assert_eq!(written_value["warp"], warp_before);
        assert_eq!(written_value["warpAnalysis"], analysis_before);
    }

    #[test]
    fn warp_section_and_inspector_render_headless() {
        // Standalone section over a resolved populated snapshot:
        // rendering alone mutates nothing (the T2710 editors are
        // present but untouched snapshots survive verbatim).
        let value = sample_warp_stabilization_value();
        let expected = warp_props_from_model_value(Some(&value));
        let mut props = expected.clone();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_warp_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, expected);

        // Unresolved (unavailable note) and resolved-defaults
        // (no analysis) snapshots also render headlessly and
        // survive untouched.
        for snapshot in [
            WarpProps::default(),
            warp_props_from_model_value(None),
        ] {
            let mut props = snapshot.clone();
            let ctx = egui::Context::default();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_warp_section(ui, &mut props);
                });
            });
            assert_eq!(props, snapshot);
        }

        // Full inspector from_model_clip* (resolved seed from
        // the opaque stabilization value): selection + snapshot
        // survive the render untouched.
        let mut clip = sample_model_clip();
        clip.stabilization = Some(value);
        let seeded = warp_props_from_model_clip(&clip);
        let mut selected = Some(ClipPropsView::from_model_clip(&clip));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.warp, seeded);

        // Non-video gate: an audio view carrying a snapshot
        // renders the inspector without the Warp Stabilizer
        // section and keeps the snapshot untouched.
        let mut view = ClipPropsView::new(ClipKind::Audio, "clip");
        view.warp = Some(warp_props_from_model_value(None));
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.warp, Some(warp_props_from_model_value(None)));

        // None case: an unseeded `new` view renders the
        // inspector without a Warp Stabilizer section and
        // keeps `warp == None`.
        let mut selected = Some(ClipPropsView::new(ClipKind::Video, "clip"));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.warp, None);
    }

    #[test]
    fn warp_editors_enabled_gates_on_settings_analysis_and_toggle() {
        let value = sample_warp_stabilization_value();
        let seeded = warp_props_from_model_value(Some(&value));
        // Stored settings + valid analysis + toggle on: editable.
        assert!(warp_editors_enabled(&seeded, true));
        // Web `enabled` also needs the stabilization toggle.
        assert!(!warp_editors_enabled(&seeded, false));

        // No stored settings object (resolved defaults): locked.
        let defaults = warp_props_from_model_value(None);
        assert!(!warp_editors_enabled(&defaults, true));

        // Stored settings but no analysis at all: locked.
        let mut no_analysis = seeded.clone();
        no_analysis.analysis = None;
        assert!(!warp_editors_enabled(&no_analysis, true));

        // Stored settings but an invalid analysis: locked.
        let mut invalid = seeded.clone();
        invalid.analysis.as_mut().expect("analysis").valid = false;
        assert!(!warp_editors_enabled(&invalid, true));

        // Unresolved placeholder: locked even with settings and
        // a valid analysis filled in by hand.
        let mut placeholder = WarpProps::default();
        placeholder.settings_present = true;
        placeholder.analysis = seeded.analysis.clone();
        assert!(!warp_editors_enabled(&placeholder, true));
    }

    #[test]
    fn warp_merge_into_stabilization_preserves_legacy_and_analysis_keys() {
        let mut existing = sample_warp_stabilization_value();
        existing["profile"] = serde_json::json!({"legacy": [1, 2, 3]});
        existing["futureKey"] = serde_json::json!("kept");
        let existing_before = existing.clone();

        let mut edited = warp_props_from_model_value(Some(&existing));
        edited.result = WarpResultKind::SmoothMotion;
        edited.smoothness = 88.0;
        edited.method = WarpMethodKind::Position;
        edited.framing = WarpFramingKind::SynthesizeEdges;
        edited.rolling_shutter = RollingShutterKind::Automatic;
        edited.crop_less_smooth_more = 5.0;

        let merged = merge_warp_into_stabilization_value(Some(&existing), &edited);
        // Pure: the borrowed existing value is untouched.
        assert_eq!(existing, existing_before);
        // Only the nested `warp` key changed...
        assert_eq!(merged["warp"], edited.to_model_warp_value());
        assert_eq!(
            merged["warp"],
            serde_json::json!({
                "result": "smoothMotion",
                "smoothness": 88.0,
                "method": "position",
                "framing": "synthesizeEdges",
                "rollingShutter": "automatic",
                "cropLessSmoothMore": 5.0
            })
        );
        // ...every sibling key survives verbatim, including the
        // legacy subset and the analysis the merge never reads.
        assert_eq!(merged["warpAnalysis"], existing_before["warpAnalysis"]);
        assert_eq!(merged["enabled"], serde_json::json!(true));
        assert_eq!(merged["strength"], serde_json::json!(25.0));
        assert_eq!(merged["cropMode"], serde_json::json!("auto"));
        assert_eq!(merged["profile"], existing_before["profile"]);
        assert_eq!(merged["futureKey"], serde_json::json!("kept"));
        assert_eq!(
            merged.as_object().expect("merged object").len(),
            existing_before.as_object().expect("existing object").len()
        );

        // Absent / garbage existing values start from `{}` (the
        // `stabilization_to_model_value` garbage rule): exactly
        // `{"warp": …}` and nothing else.
        for existing in [
            None,
            Some(serde_json::json!("garbage")),
            Some(serde_json::json!([1, 2, 3])),
        ] {
            let merged = merge_warp_into_stabilization_value(existing.as_ref(), &edited);
            assert_eq!(
                merged,
                serde_json::json!({"warp": edited.to_model_warp_value()})
            );
        }
    }

    #[test]
    fn warp_edit_differs_then_merge_round_trips_back_to_no_diff() {
        let value = sample_warp_stabilization_value();
        let mut clip = sample_model_clip();
        clip.stabilization = Some(value.clone());
        let seeded = warp_props_from_model_value(Some(&value));
        // Untouched snapshot: no diff.
        assert!(!warp_props_differ_from_model(&seeded, &clip));

        // Every editable field, edited one at a time, differs
        // (seeded sample: NoMotion / 73 / Perspective /
        // StabilizeCrop / Enhanced / 20).
        let mut edited = seeded.clone();
        edited.result = WarpResultKind::SmoothMotion;
        assert!(warp_props_differ_from_model(&edited, &clip));
        let mut edited = seeded.clone();
        edited.smoothness = 74.0;
        assert!(warp_props_differ_from_model(&edited, &clip));
        let mut edited = seeded.clone();
        edited.method = WarpMethodKind::PositionScaleRotation;
        assert!(warp_props_differ_from_model(&edited, &clip));
        let mut edited = seeded.clone();
        edited.framing = WarpFramingKind::StabilizeOnly;
        assert!(warp_props_differ_from_model(&edited, &clip));
        let mut edited = seeded.clone();
        edited.rolling_shutter = RollingShutterKind::Off;
        assert!(warp_props_differ_from_model(&edited, &clip));
        let mut edited = seeded.clone();
        edited.crop_less_smooth_more = 21.0;
        assert!(warp_props_differ_from_model(&edited, &clip));

        // A combined edit merged into the clip's stabilization
        // value round-trips: no diff remains and re-seeding
        // reproduces the edited snapshot exactly, while the
        // legacy subset and `warpAnalysis` stay verbatim.
        let mut edited = seeded.clone();
        edited.result = WarpResultKind::SmoothMotion;
        edited.smoothness = 10.0;
        edited.method = WarpMethodKind::Position;
        edited.framing = WarpFramingKind::SynthesizeEdges;
        edited.rolling_shutter = RollingShutterKind::Automatic;
        edited.crop_less_smooth_more = 65.0;
        assert!(warp_props_differ_from_model(&edited, &clip));
        clip.stabilization = Some(merge_warp_into_stabilization_value(
            clip.stabilization.as_ref(),
            &edited,
        ));
        assert!(!warp_props_differ_from_model(&edited, &clip));
        let reseeded = warp_props_from_model_clip(&clip).expect("seeded");
        assert_eq!(reseeded, edited);
        let stored = clip.stabilization.as_ref().expect("stored");
        assert_eq!(stored["warpAnalysis"], value["warpAnalysis"]);
        assert_eq!(stored["enabled"], serde_json::json!(true));
        assert_eq!(stored["strength"], serde_json::json!(25.0));
        assert_eq!(stored["cropMode"], serde_json::json!("auto"));
    }

    #[test]
    fn warp_editors_render_headless_and_leave_snapshots_unchanged() {
        // The `ALL` lists are the combo-box orders (web order).
        assert_eq!(WarpResultKind::ALL.len(), 2);
        assert_eq!(WarpMethodKind::ALL.len(), 3);
        assert_eq!(WarpFramingKind::ALL.len(), 4);
        assert_eq!(RollingShutterKind::ALL.len(), 3);
        assert!(WarpResultKind::ALL.contains(&WarpResultKind::NoMotion));
        assert!(WarpMethodKind::ALL.contains(&WarpMethodKind::Perspective));
        assert!(WarpFramingKind::ALL.contains(&WarpFramingKind::SynthesizeEdges));
        assert!(RollingShutterKind::ALL.contains(&RollingShutterKind::Enhanced));

        // Enabled editors (stored settings + valid analysis):
        // the standalone section assumes the toggle on and
        // renders the combos/DragValues without mutating the
        // untouched snapshot.
        let value = sample_warp_stabilization_value();
        let expected = warp_props_from_model_value(Some(&value));
        assert!(warp_editors_enabled(&expected, true));
        let mut props = expected.clone();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_warp_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, expected);

        // Gated form with the toggle off: editors disabled, the
        // snapshot still untouched.
        let mut props = expected.clone();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_warp_section_with_stabilization_enabled(ui, &mut props, false);
            });
        });
        assert_eq!(props, expected);

        // Resolved defaults (no stored settings, no analysis):
        // editors disabled even with the toggle on, untouched.
        let defaults = warp_props_from_model_value(None);
        let mut props = defaults.clone();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_warp_section_with_stabilization_enabled(ui, &mut props, true);
            });
        });
        assert_eq!(props, defaults);
    }

    #[test]
    fn mask_section_and_inspector_render_headless() {
        // Standalone section over a resolved populated snapshot:
        // rendering alone mutates nothing (read-only readout).
        let expected = mask_props_from_project_masks(Some(&sample_stored_masks()), "clip-1")
            .expect("seeded snapshot");
        let mut props = expected.clone();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_mask_section(ui, &mut props);
                });
            });
        }
        assert_eq!(props, expected);

        // Unresolved (unavailable note) and resolved-empty ("No
        // masks on this clip") snapshots also render headlessly
        // and survive untouched.
        for snapshot in [
            MaskProps::unresolved(),
            MaskProps { masks: Vec::new(), resolved: true },
        ] {
            let mut props = snapshot.clone();
            let ctx = egui::Context::default();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_mask_section(ui, &mut props);
                });
            });
            assert_eq!(props, snapshot);
        }

        // Full inspector from_model_clip* (unresolved seed):
        // selection + snapshot survive the render untouched.
        let clip = sample_model_clip();
        let seeded = mask_props_from_model_clip(&clip);
        let mut selected = Some(ClipPropsView::from_model_clip(&clip));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.masks, seeded);

        // Full inspector, resolved snapshot seeded by hand on a
        // visual `new` view (the app-host seeding shape): survives.
        let mut view = ClipPropsView::new(ClipKind::Video, "clip");
        view.masks = Some(expected.clone());
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_inspector(ui, &mut selected);
                });
            });
        }
        let view = selected.expect("selection survives render");
        assert_eq!(view.masks, Some(expected));

        // Non-visual gate: an audio view carrying a snapshot
        // renders the inspector without the Masking section and
        // keeps the snapshot untouched.
        let mut view = ClipPropsView::new(ClipKind::Audio, "clip");
        view.masks = Some(MaskProps::unresolved());
        let mut selected = Some(view);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.masks, Some(MaskProps::unresolved()));

        // None case: an unseeded `new` view renders the inspector
        // without a Masking section and keeps `masks == None`.
        let mut selected = Some(ClipPropsView::new(ClipKind::Video, "clip"));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_inspector(ui, &mut selected);
            });
        });
        let view = selected.expect("selection survives render");
        assert_eq!(view.masks, None);
    }
}
